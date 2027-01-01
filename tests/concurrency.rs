use std::path::{Path, PathBuf};
use std::thread::sleep;
use std::time::{Duration, Instant};

use dct::client::Client;
use dct::profile::Profile;
use dct::proto::{Request, Response};
use dct::session::SessionManager;

mod common;

// 用 cat 冒充 agent：不依赖任何外部 CLI（不能用内置的 "claude" profile，那会真的把本机的
// claude 可执行文件拉起来），能收输入、不会自己退出。
fn fake_agent() -> Profile {
    Profile {
        ready_pattern: None,
        login_check: vec![],
        name: "concurrency-fake".into(),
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

/// 造一个首次 checkpoint 很慢的仓库，复现审查者报告里"create_worktree 里的 git 操作
/// 因为仓库大而变慢"的场景。慢从哪来见函数末尾那段。
fn init_big_repo(path: &Path, n: usize) {
    let run = |args: &[&str]| {
        std::process::Command::new("git")
            .args(args)
            .current_dir(path)
            .output()
            .unwrap();
    };
    run(&["init", "-q"]);
    run(&["config", "user.email", "t@example.com"]);
    run(&["config", "user.name", "t"]);
    std::fs::create_dir_all(path.join("files")).unwrap();
    for i in 0..n {
        std::fs::write(
            path.join("files").join(format!("f{i}.txt")),
            format!("{i}\n"),
        )
        .unwrap();
    }
    run(&["add", "-A"]);
    run(&["commit", "-q", "-m", "init"]);
    // **慢是靠 git 自己的 clean filter 造出来的，不是靠文件多。** 以前这里
    // 靠 8000 个文件把首次 checkpoint 拖过 300ms——那只在 macOS 的 APFS 上
    // 成立，Linux 上同样的 `git add -A` 47ms 就做完，测试直接报「场景失真」。
    // filter 装在初始提交**之后**，所以造仓库本身不慢；而 checkpoint 用的是
    // 一份全新的临时索引，每个文件都得重新过一遍 filter，走的仍然是真实的
    // `git add` 那条路，只是每个文件多花 50ms，哪台机器上都一样。
    std::fs::write(path.join(".gitattributes"), "files/* filter=dct-slow\n").unwrap();
    run(&["config", "filter.dct-slow.clean", "sleep 0.05; cat"]);
}

#[test]
fn list_is_not_blocked_by_slow_create() {
    let dir = tempfile::tempdir().unwrap();
    let sock: PathBuf = dir.path().join("slow.sock");

    let repo = tempfile::tempdir().unwrap();
    init_big_repo(repo.path(), 20);

    let mgr = std::sync::Arc::new(SessionManager::new());
    mgr.register_profile(fake_agent());

    let s = sock.clone();
    let mgr_for_daemon = mgr.clone();
    std::thread::spawn(move || {
        dct::daemon::run_with_manager(&s, mgr_for_daemon).unwrap();
    });

    for _ in 0..50 {
        if sock.exists() {
            break;
        }
        sleep(Duration::from_millis(50));
    }

    let repo_path = repo.path().display().to_string();
    let sock_for_create = sock.clone();
    let create_handle = std::thread::spawn(move || {
        let mut c = Client::connect(&sock_for_create).unwrap();
        let start = Instant::now();
        let resp = c
            .call(Request::Create {
                dir: repo_path,
                profile: "concurrency-fake".into(),
                remember: true,
            })
            .unwrap();
        (start.elapsed(), resp)
    });

    // 让 Create 那个线程先跑起来，再发 List。
    sleep(Duration::from_millis(5));

    let mut list_client = Client::connect(&sock).unwrap();
    let list_start = Instant::now();
    let list_resp = list_client.call(Request::List).unwrap();
    let list_elapsed = list_start.elapsed();

    let (create_elapsed, create_resp) = create_handle.join().unwrap();

    eprintln!("create_elapsed={create_elapsed:?} list_elapsed={list_elapsed:?}");

    assert!(
        matches!(list_resp, Response::Sessions(_)),
        "List 应该正常返回，实际 {list_resp:?}"
    );
    // 这个仓库大到「同步拍快照」一定超过 300ms——原来的写法正是靠这一点
    // 造出慢 Create。2026-09-26 之后快照挪进了后台线程，这里反过来钉：
    // **Create 就是不许慢**。慢了的后果不是「等久一点」，是界面 5 秒超时
    // （`client::READ_TIMEOUT`）之后停在选择器上报「建不起来」，而守护进程
    // 那边会话照样建出来了——用户看到「选了没反应」，再选一次，攒出一串
    // 重复会话。
    assert!(
        create_elapsed < Duration::from_millis(300),
        "Create 又开始等慢活了：{create_elapsed:?}"
    );
    // 真被卡住的话要陪着等完那张快照：20 个文件 × 50ms，至少 1 秒。上限取
    // 一半，忙的 CI 机器（实测 113ms）不会误报，真卡住了也一定抓得到。
    assert!(
        list_elapsed < Duration::from_millis(500),
        "List 被慢 Create 卡住了：耗时 {list_elapsed:?}（要求 < 500ms）"
    );
    assert!(
        matches!(create_resp, Response::Created { .. }),
        "Create 应该最终成功，实际 {create_resp:?}"
    );
}
