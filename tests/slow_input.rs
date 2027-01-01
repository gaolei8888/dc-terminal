//! 一个会话的慢操作不能卡住整个看板。
//!
//! `list()` 要逐个锁会话取状态，所以 `send_input` 里那次可能很慢的快照
//! 如果持着会话锁做，大仓库上按一次回车就会让所有客户端的 `List` 一起等。

use std::path::Path;
use std::sync::Arc;
use std::thread::sleep;
use std::time::{Duration, Instant};

use dct::profile::Profile;
use dct::secrets::SecretStore;
use dct::session::SessionManager;

mod common;

/// 造一个快照慢到能测出来的仓库（慢从哪来见函数末尾）
fn big_repo(files: usize) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path();
    let run = |args: &[&str]| {
        std::process::Command::new("git")
            .args(args)
            .current_dir(p)
            .output()
            .unwrap();
    };
    run(&["init", "-q"]);
    run(&["config", "user.email", "t@example.com"]);
    run(&["config", "user.name", "t"]);
    for i in 0..files {
        let sub = p.join(format!("d{}", i % 50));
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join(format!("f{i}.txt")), format!("内容 {i}\n")).unwrap();
    }
    run(&["add", "-A"]);
    run(&["commit", "-q", "-m", "init"]);
    // **慢靠 git 的 clean filter，不靠文件多。** 以前 6000 个文件只在 macOS 的
    // APFS 上够慢，Linux 上快照几十毫秒就做完，测试报「没测到并发」。filter
    // 装在初始提交之后：造仓库不慢，而快照要重新哈希被改过的文件，每个都得
    // 过一遍 filter——走的仍是真实的 git 路径，只是每个文件多花 50ms。
    std::fs::write(p.join(".gitattributes"), "d*/* filter=dct-slow\n").unwrap();
    run(&["config", "filter.dct-slow.clean", "sleep 0.05; cat"]);
    dir
}

fn fake_agent() -> Profile {
    Profile {
        ready_pattern: None,
        login_check: vec![],
        name: "fake".into(),
        command: vec![common::posix_tool("cat")],
        is_agent: true,
        idle_pattern: None,
        busy_pattern: None,
        error_pattern: None,
        ask_pattern: None,
        activity_noise: Vec::new(),
        env: Default::default(),
        secret: None,
        install: None,
        login: None,
        headless: None,
        api: None,
        label: Default::default(),
        note: Default::default(),
        resume_args: Default::default(),
        session_id_args: Default::default(),
        resume_id_args: Default::default(),
        conversation_file: Default::default(),
        conversation_file_key: Default::default(),
        note_args: Default::default(),
        quota: None,
        pairable: false,
        backend_only: false,
    }
}

fn dirty_everything(p: &Path, files: usize) {
    for i in 0..files {
        let sub = p.join(format!("d{}", i % 50));
        std::fs::write(
            sub.join(format!("f{i}.txt")),
            format!("被 agent 改过 {i} {}\n", std::process::id()),
        )
        .unwrap();
    }
}

fn checkpoint_cost(dir: &Path) -> Duration {
    let t = Instant::now();
    dct::git::checkpoint(dir, 999, 0).unwrap();
    t.elapsed()
}

#[test]
fn slow_checkpoint_does_not_block_the_board() {
    let repo = big_repo(20);

    let m = Arc::new(SessionManager::new());
    m.register_profile(fake_agent());
    let secrets_dir = tempfile::tempdir().unwrap();
    let secrets = SecretStore::load(&secrets_dir.path().join("secrets.toml"));
    let id = m
        .create(repo.path(), "fake", secrets.get("fake"), &[])
        .unwrap();

    // 模拟 agent 干了一大堆活：快照必须重新哈希这些文件，才会真的慢。
    // 不这么做的话 git 的索引缓存会让第二次快照快到测不出东西。
    dirty_everything(repo.path(), 20);

    // 确认这个场景下的快照确实够慢，否则这个测试证明不了任何事
    let cost = checkpoint_cost(repo.path());
    assert!(
        cost > Duration::from_millis(150),
        "快照只花了 {cost:?}，测不出持锁的影响"
    );

    // 开会话时的那张快照可能还在后台拍，这时按回车不会另起一张，立刻就回来
    // ——忙的机器上量到的就是这个。等它拍完、真的碰上一次慢回车再比。
    let deadline = Instant::now() + Duration::from_secs(30);
    let (sessions, list_cost, slow_cost) = loop {
        dirty_everything(repo.path(), 20);
        // 后台线程发一次回车，触发慢快照
        let m2 = m.clone();
        let slow = std::thread::spawn(move || {
            let t = Instant::now();
            m2.send_input(id, "").unwrap();
            t.elapsed()
        });

        // 等它真的进到慢操作里
        sleep(Duration::from_millis(30));

        let t = Instant::now();
        let sessions = m.list();
        let list_cost = t.elapsed();

        let slow_cost = slow.join().unwrap();
        if slow_cost > Duration::from_millis(100) || Instant::now() > deadline {
            break (sessions, list_cost, slow_cost);
        }
        sleep(Duration::from_millis(100));
    };

    assert_eq!(sessions.len(), 1);
    assert!(
        slow_cost > Duration::from_millis(100),
        "回车本身应该是慢的（{slow_cost:?}），否则没测到并发"
    );
    assert!(
        list_cost < Duration::from_millis(100),
        "看板不能被一个会话的慢快照卡住：list 花了 {list_cost:?}，同期回车花了 {slow_cost:?}"
    );
}
