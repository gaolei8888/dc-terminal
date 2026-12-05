//! 同一个 socket 只能有一个守护进程：`sys::ipc::bind_private` 的拒绝与接手。
//!
//! **放在独立的测试二进制里，不放进 lib 的单元测试**：放在 lib 里时，跟
//! 两千多条并行测试一起跑会偶发地红（「老的已经关了」却仍看到有人在听、
//! 或者 8 个同时起的全输），单独跑从不红。最可能的原因：那边不少测试在
//! fork 子进程，而 macOS 上 socket 的 close-on-exec 不是原子设上的，恰好
//! 在那一瞬 fork 出去的子进程会把这里刚建的 listener（或刚放掉的锁）一起
//! 带走。这个文件里没有别的测试在 fork。
#![cfg(unix)]

use std::io;

use dct::sys::ipc::{bind_private, Listener, PrivateListener, Stream};

/// 同一个 socket 上已经有人在听：第二次 bind 必须拒绝，而且**不能把
/// 那个文件删掉**——删了，老守护进程还活着，但谁也连不上它了。
#[test]
fn refuses_to_bind_over_a_live_listener() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("daemon.sock");
    let first = bind_private(&sock).unwrap();

    let err = bind_private(&sock).expect_err("活着的 socket 不能被抢走");
    assert_eq!(err.kind(), io::ErrorKind::AddrInUse);
    assert!(
        err.to_string().contains("已经在运行"),
        "要说清楚是守护进程已经在跑：{err}"
    );

    // 老的那个还连得上。
    let _c = Stream::connect(&sock).expect("老守护进程的 socket 被删了");
    first.set_nonblocking(true).unwrap();
    assert!(first.accept().is_ok(), "socket 文件背后已经不是老的那个了");
}

/// 对面是个不认锁的老版本守护进程（直接 bind、没拿锁）：锁拿得到，
/// 但 socket 还连得上——一样拒绝，一样不删。
#[test]
fn refuses_to_bind_over_a_lockless_old_daemon() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("daemon.sock");
    let old = Listener::bind(&sock).unwrap();

    let err = bind_private(&sock).expect_err("老版本的 socket 也不能抢");
    assert_eq!(err.kind(), io::ErrorKind::AddrInUse);

    let _c = Stream::connect(&sock).expect("老守护进程的 socket 被删了");
    old.set_nonblocking(true).unwrap();
    assert!(old.accept().is_ok());

    // 拒绝之后锁要放掉：老的一走，下一个必须起得来。
    drop(old);
    drop(bind_private(&sock).expect("老的走了以后应当能接手"));
}

/// 上一个守护进程死了、文件还摆着：照旧删掉重建。
#[test]
fn replaces_a_stale_socket() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("daemon.sock");
    drop(bind_private(&sock).unwrap());
    assert!(sock.exists(), "前提：listener 关了文件还在");

    let l = bind_private(&sock).expect("陈旧的 socket 应当被替换");
    drop(Stream::connect(&sock).unwrap());
    drop(l);
}

/// 那个路径上摆的根本不是 socket：不删，拒绝。
#[test]
fn refuses_and_keeps_a_non_socket_file() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("daemon.sock");
    std::fs::write(&sock, b"not a socket").unwrap();

    let err = bind_private(&sock).expect_err("不是 socket 的文件不能删");
    assert_ne!(err.kind(), io::ErrorKind::AddrInUse);
    assert_eq!(std::fs::read(&sock).unwrap(), b"not a socket");
}

/// 两个守护进程同时起：只能有一个 bind 上，而且赢的那个必须连得上
/// （不能是 A bind 完被 B 删文件重建、A 变成孤儿）。
#[test]
fn simultaneous_binds_leave_exactly_one_reachable_listener() {
    for _ in 0..30 {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("daemon.sock");
        // 一个陈旧的 socket 摆在那，让每一方都走「删掉再 bind」那条路。
        drop(Listener::bind(&sock).unwrap());

        let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
        let handles: Vec<_> = (0..8)
            .map(|_| {
                let s = sock.clone();
                let b = barrier.clone();
                std::thread::spawn(move || {
                    b.wait();
                    bind_private(&s).ok()
                })
            })
            .collect();
        let winners: Vec<PrivateListener> = handles
            .into_iter()
            .filter_map(|h| h.join().unwrap())
            .collect();
        assert_eq!(winners.len(), 1, "同时起的守护进程只能活一个");
        winners[0].set_nonblocking(true).unwrap();
        let _c = Stream::connect(&sock).unwrap();
        assert!(
            winners[0].accept().is_ok(),
            "赢的那个必须就是 socket 文件背后的那个"
        );
    }
}

/// 锁文件开不了（比如被 root 建成了 root 的）：报错里要有那个路径和
/// 该怎么办，不能只是一句光秃秃的「Permission denied」。
#[test]
fn an_unopenable_lock_file_is_named_in_the_error() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("daemon.sock");
    let lock = dir.path().join("daemon.sock.lock");
    std::fs::write(&lock, b"").unwrap();
    std::fs::set_permissions(&lock, std::fs::Permissions::from_mode(0o000)).unwrap();

    let err = bind_private(&sock).expect_err("锁文件开不了就不能起");
    let msg = err.to_string();
    assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
    assert!(
        msg.contains(&lock.display().to_string()),
        "要点名锁文件：{msg}"
    );
    assert!(msg.contains("删掉"), "要告诉用户怎么办：{msg}");
    assert!(!sock.exists());
}

/// 锁文件是个符号链接：不跟过去（不在别处建文件、不锁别人的文件），拒绝。
#[test]
fn a_symlinked_lock_file_is_not_followed() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("daemon.sock");
    let target = dir.path().join("elsewhere");
    std::os::unix::fs::symlink(&target, dir.path().join("daemon.sock.lock")).unwrap();

    let err = bind_private(&sock).expect_err("符号链接的锁文件不能跟");
    assert!(!target.exists(), "跟着符号链接在别处建了文件");
    assert!(
        err.to_string().contains("daemon.sock.lock"),
        "要点名锁文件：{err}"
    );
}
