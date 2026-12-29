//! 同一个 socket 上只能有一个守护进程。
//!
//! 以前第二个 `dct daemon` 起来时会先把 socket 文件删掉再 bind：老的那个
//! 照样活着、会话照样跑，可界面、命令行、VS Code 谁也连不上它了。
//!
//! 只在 Unix 上成立：Windows 那边没有这把锁，第二个守护进程照旧会接管
//! socket（见 `src/sys/ipc.rs` 里 Windows 的 `claim`）。在那边跑，等第二个
//! 进程自己退出的那条会永远等下去。
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

use dct::client::Client;
use dct::proto::{Request, Response};

/// 复制成独一无二的名字，收尾时不会误伤开发机上真正在跑的 dct。
fn unique_binary(dir: &Path) -> PathBuf {
    let src = PathBuf::from(env!("CARGO_BIN_EXE_dct"));
    let dst = dir.join(format!("dct-single-probe-{}", std::process::id()));
    std::fs::copy(&src, &dst).unwrap();
    dst
}

fn wait_for(mut cond: impl FnMut() -> bool, secs: u64) -> bool {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < deadline {
        if cond() {
            return true;
        }
        sleep(Duration::from_millis(50));
    }
    false
}

#[test]
fn a_second_daemon_refuses_and_leaves_the_first_reachable() {
    let home = tempfile::tempdir().unwrap();
    let bin = unique_binary(home.path());
    let sock = home.path().join(".dct").join("daemon.sock");

    let mut first = Command::new(&bin)
        .arg("daemon")
        .arg(&sock)
        .env("HOME", home.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    assert!(
        wait_for(|| Client::connect(&sock).is_ok(), 10),
        "第一个守护进程没起来"
    );
    let first_pid = first.id();

    // 第二个：必须自己退出、非零、说清楚原因。给它 10 秒，挂着不走也算错。
    let mut second = Command::new(&bin)
        .arg("daemon")
        .arg(&sock)
        .env("HOME", home.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut status = None;
    wait_for(
        || {
            status = second.try_wait().unwrap();
            status.is_some()
        },
        10,
    );
    let Some(status) = status else {
        let _ = second.kill();
        let _ = second.wait();
        let _ = first.kill();
        let _ = first.wait();
        panic!("第二个守护进程没有退出——它把 socket 抢走了");
    };
    let mut err = String::new();
    std::io::Read::read_to_string(&mut second.stderr.take().unwrap(), &mut err).unwrap();
    assert!(!status.success(), "第二个守护进程必须以非零退出");
    assert!(err.contains("已经在运行"), "错误要说清楚：{err}");

    // 第一个还连得上、还能服务，而且确实是它。
    let mut c = Client::connect(&sock).expect("第一个守护进程连不上了");
    assert!(matches!(
        c.call(Request::List).unwrap(),
        Response::Sessions(_)
    ));
    let c = Client::connect(&sock).unwrap();
    assert_eq!(c.peer_pid(), Some(first_pid));

    let _ = first.kill();
    let _ = first.wait();
}

/// 自动拉起的守护进程 stderr 是丢掉的（`client::spawn_daemon`）。起不来的
/// 原因必须落在 `daemon.log` 里，否则用户无从查起。
#[test]
fn a_refused_daemon_leaves_the_reason_in_daemon_log() {
    let home = tempfile::tempdir().unwrap();
    let bin = unique_binary(home.path());
    let sock = home.path().join(".dct").join("daemon.sock");

    let mut first = Command::new(&bin)
        .arg("daemon")
        .arg(&sock)
        .env("HOME", home.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    assert!(wait_for(|| Client::connect(&sock).is_ok(), 10));

    let status = Command::new(&bin)
        .arg("daemon")
        .arg(&sock)
        .env("HOME", home.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    let _ = first.kill();
    let _ = first.wait();
    assert!(!status.success());

    let log = std::fs::read_to_string(home.path().join(".dct").join("daemon.log"))
        .expect("daemon.log 该在");
    let line = log
        .lines()
        .find(|l| l.contains("已经在运行"))
        .unwrap_or_else(|| panic!("daemon.log 里没有原因：{log}"));
    assert!(
        line.starts_with('['),
        "要带时间戳，跟平稳重启失败那行一个样：{line}"
    );
}

/// 杀不死的进程在这条测试结束时一定要收掉，哪怕断言半路失败。
struct KillOnDrop(Vec<u32>);
impl Drop for KillOnDrop {
    fn drop(&mut self) {
        for &pid in &self.0 {
            dct::sys::proc::hard_kill(pid);
        }
    }
}

/// 重启时会话里有个不理 SIGHUP 的子进程：老守护进程退了它还活着。它不能
/// 把老守护进程的 socket 或那把锁带着一起活下去——否则新的守护进程会以为
/// 「已经在运行」而拒绝，重启就卡死了。
#[test]
fn restart_succeeds_while_a_session_child_ignores_sighup() {
    let home = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let bin = unique_binary(home.path());
    let sock = home.path().join(".dct").join("daemon.sock");

    let mut old = Command::new(&bin)
        .arg("daemon")
        .arg(&sock)
        .env("HOME", home.path())
        .env_remove("DCT_SESSION_ID")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut guard = KillOnDrop(vec![old.id()]);
    assert!(wait_for(|| Client::connect(&sock).is_ok(), 10));

    let mut c = Client::connect(&sock).unwrap();
    let id = match c
        .call(Request::Create {
            dir: work.path().display().to_string(),
            profile: "shell".into(),
            remember: false,
        })
        .unwrap()
    {
        Response::Created { id } => id,
        other => panic!("预期 Created，实际 {other:?}"),
    };
    let pidfile = work.path().join("stray.pid");
    c.call(Request::Input {
        id,
        text: format!(
            "sh -c 'echo $$ > {}; trap \"\" HUP; exec sleep 60'\n",
            pidfile.display()
        ),
    })
    .unwrap();
    assert!(
        wait_for(
            || std::fs::read_to_string(&pidfile).is_ok_and(|s| s.trim().parse::<u32>().is_ok()),
            10
        ),
        "会话里的子进程没起来"
    );
    let stray: u32 = std::fs::read_to_string(&pidfile)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    guard.0.push(stray);

    let old_pid = Client::connect(&sock).unwrap().peer_pid().unwrap();
    assert_eq!(old_pid, old.id());
    drop(c);

    dct::client::restart_daemon(&sock, &bin).expect("有不理 SIGHUP 的子进程时重启失败");
    let _ = old.wait();
    // 前提：它真的熬过了老守护进程——不然这条测试什么也没验。
    assert!(dct::sys::proc::alive(stray), "不理 SIGHUP 的子进程该还活着");

    let mut c = Client::connect(&sock).expect("重启之后连不上");
    assert!(matches!(
        c.call(Request::List).unwrap(),
        Response::Sessions(_)
    ));
    let new_pid = c.peer_pid().expect("拿不到新守护进程的 pid");
    guard.0.push(new_pid);
    assert_ne!(new_pid, old_pid, "根本没换人");
}
