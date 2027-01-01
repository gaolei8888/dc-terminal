//! 多电脑的本机端到端：一个真的中转、两个互不相干的守护进程，走完
//! A login → A invite（出 6 位邀请码）→ B join <码>（自动登录）→ peers → send。
//!
//! 默认不跑（`#[ignore]`），手动跑：
//!
//! ```text
//! cargo test --test mesh_e2e -- --ignored --nocapture
//! ```
//!
//! # 用到的真东西和替身
//!
//! - **中转是真的**：`dct-srv <127.0.0.1:0> --with-link --relay-keys <tmp>/issuer.pub`，
//!   子进程，跑的是工作区里此刻这份源码（先 `cargo build -p dct-srv`）。同
//!   `live_end_to_end.rs`：不把 `dct_srv` 链进这个测试二进制，免得 `dct` 这边
//!   的依赖树里长出 tokio。
//! - **守护进程是真的**：跟生产同一份 `dct::daemon::run`，各自一个临时 home
//!   （socket、secrets、profiles、`mesh/`、`config.toml` 全都跟着 socket 走，
//!   两台「电脑」之间什么都不共享）。
//! - **网关是替身**：一个手写在 `TcpListener` 上的 `/admin/api/relay/token`，
//!   收到请求就调 `dct-srv token mint` 用测试自己的 issuer 钥匙签一张令牌。
//!   dct 这边走的是真的 `dct login` 那条路（`http_transport`），只是网关换了人。
//! - **智能体是替身**：一个 `is_agent = true` 的 profile，命令是
//!   `sh -c 'echo E2E-READY; exec cat'`——打一行就绪标记，然后把敲进来的字
//!   原样吐回去。Windows 上的 `sh`/`cat` 借 Git for Windows 自带的那一套
//!   （`common::posix_tool`），跟别的集成测试一样。
//!
//! # 断言
//!
//! 1. B 用 A 的邀请码进了 A 的组，A 那边记下「电脑B 已加入」、码作废；
//! 2. B 的智能体会话里出现 `[来自 电脑A/终端 的留言 #xxxx]` 和正文；
//! 3. A 派一件活给 B：敲进 B 的会话，B 交活，结果敲回 A 派活的那个会话；
//! 4. 中转进程的全部输出里找不到留言、任务、结果的正文。

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::sleep;
use std::time::{Duration, Instant};

use dct::client::Client;
use dct::proto::{MeshView, Request, Response, SendOutcome, TaskReach, TaskState};

mod common;

/// 两台电脑拿到的令牌都属于这个账号——中转只让同一账号的端点互相看见。
const ACCOUNT: &str = "acct-e2e";

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// `target/<profile>/`：这个测试二进制在 `target/<profile>/deps/` 里。
fn target_profile_dir() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    exe.parent()
        .and_then(Path::parent)
        .expect("测试二进制不在 target/<profile>/deps 下面")
        .to_path_buf()
}

/// 先编一遍 `dct-srv`（跑的必须是此刻的源码），返回二进制的路径。
fn build_srv() -> PathBuf {
    let status = Command::new(env!("CARGO"))
        .args(["build", "--quiet", "-p", "dct-srv"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .status()
        .expect("跑不了 cargo build -p dct-srv");
    assert!(status.success(), "cargo build -p dct-srv 失败");
    let bin = target_profile_dir().join(format!("dct-srv{}", std::env::consts::EXE_SUFFIX));
    assert!(bin.is_file(), "编完了却找不到 {}", bin.display());
    bin
}

fn srv_ok(srv: &Path, args: &[&str]) -> String {
    let out = Command::new(srv).args(args).output().unwrap();
    assert!(
        out.status.success(),
        "dct-srv {args:?} 失败：{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

/// 起中转，返回（守卫，`http://127.0.0.1:PORT`，这个进程的全部输出）。
fn start_relay(srv: &Path, relay_keys: &Path) -> (ChildGuard, String, Arc<Mutex<String>>) {
    let mut child = Command::new(srv)
        .arg("127.0.0.1:0")
        .arg("--with-link")
        .arg("--relay-keys")
        .arg(relay_keys)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("起不来 dct-srv");
    let log = Arc::new(Mutex::new(String::new()));

    let stderr = child.stderr.take().unwrap();
    {
        let log = log.clone();
        std::thread::spawn(move || {
            let mut r = BufReader::new(stderr);
            let mut line = String::new();
            while r.read_line(&mut line).unwrap_or(0) > 0 {
                log.lock().unwrap().push_str(&line);
                line.clear();
            }
        });
    }

    let mut out = BufReader::new(child.stdout.take().unwrap());
    let mut first = String::new();
    out.read_line(&mut first).unwrap();
    log.lock().unwrap().push_str(&first);
    let addr = first
        .split_whitespace()
        .find(|t| t.starts_with("http://"))
        .unwrap_or_else(|| panic!("中转没报出地址：{first:?}；stderr：{}", log.lock().unwrap()))
        // 打印的是 `http://127.0.0.1:PORT` 后面紧跟中文逗号
        .split('，')
        .next()
        .unwrap()
        .to_string();
    {
        let log = log.clone();
        std::thread::spawn(move || {
            let mut line = String::new();
            while out.read_line(&mut line).unwrap_or(0) > 0 {
                log.lock().unwrap().push_str(&line);
                line.clear();
            }
        });
    }
    (ChildGuard(child), addr, log)
}

/// 网关替身收到过的请求：(Bearer, endpoint)。
type Seen = Arc<Mutex<Vec<(String, String)>>>;

/// 读一条 HTTP 请求：请求行、`Authorization`、body（按 `Content-Length` 读干净，
/// 理由见 `common::read_request_path`）。
fn read_request(stream: &mut TcpStream) -> Option<(String, String, String)> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 1024];
    let header_end = loop {
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break p + 4;
        }
    };
    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let header = |name: &str| {
        head.lines().find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim()
                .eq_ignore_ascii_case(name)
                .then(|| v.trim().to_string())
        })
    };
    let len: usize = header("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let mut body = buf[header_end..].to_vec();
    while body.len() < len {
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    let path = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .unwrap_or("")
        .to_string();
    Some((
        path,
        header("authorization").unwrap_or_default(),
        String::from_utf8_lossy(&body).to_string(),
    ))
}

/// 网关替身：只认 `POST /admin/api/relay/token`，拿 `dct-srv token mint` 签。
fn start_gateway(srv: PathBuf, issuer_key: PathBuf) -> (String, Seen) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    let seen: Seen = Arc::default();
    let s = seen.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let Some((path, auth, body)) = read_request(&mut stream) else {
                continue;
            };
            let (status, resp) = if path != "/admin/api/relay/token" {
                ("404 Not Found", "{}".to_string())
            } else {
                let endpoint = serde_json::from_str::<serde_json::Value>(&body)
                    .ok()
                    .and_then(|v| v.get("endpoint")?.as_str().map(str::to_string))
                    .unwrap_or_default();
                s.lock().unwrap().push((auth, endpoint.clone()));
                // 跟网关一样签 7 天（dc_llm `routes_relay.TOKEN_TTL_SECONDS`）。
                // 签得比 1 天短的话，dct 每次轮询前都会认为「该续期了」
                // （`login::needs_renewal`），一登录就连着敲网关。
                let ttl = 7 * 24 * 3600u64;
                let token = srv_ok(
                    &srv,
                    &[
                        "token",
                        "mint",
                        "--key",
                        &issuer_key.display().to_string(),
                        "--account",
                        ACCOUNT,
                        "--endpoint",
                        &endpoint,
                        "--ttl",
                        &ttl.to_string(),
                    ],
                );
                let exp = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_secs()
                    + ttl;
                (
                    "200 OK",
                    serde_json::json!({ "token": token.trim(), "exp": exp }).to_string(),
                )
            };
            let _ = write!(
                stream,
                "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{resp}",
                resp.len()
            );
            let _ = stream.flush();
            let _ = stream.shutdown(std::net::Shutdown::Write);
        }
    });
    (origin, seen)
}

/// TOML 基本字符串。Windows 路径里的反斜杠要转义。
fn toml_str(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// 一台「电脑」：一个守护进程，加上它 home 里预先写好的东西。
struct Machine {
    h: common::DaemonHandle,
    c: Client,
}

impl Machine {
    fn new(name: &str, gateway: &str, relay: &str, api_key: &str) -> Machine {
        let h = common::start_daemon();
        let home = h.sock.parent().unwrap().to_path_buf();
        let profiles = home.join("profiles");
        std::fs::create_dir_all(&profiles).unwrap();
        // 换令牌用的 DC 账号：`[api].base_url` 的 origin 就是网关。
        std::fs::write(
            profiles.join("dc.toml"),
            format!(
                "name = \"dc\"\ncommand = [\"echo\"]\npairable = true\n\n[api]\nbase_url = {}\nwire = \"anthropic\"\n",
                toml_str(&format!("{gateway}/v1"))
            ),
        )
        .unwrap();
        // 智能体替身。
        let sh = common::posix_tool("sh");
        // 写全路径：Windows 上直接起的 `sh` 不一定有 `/usr/bin` 在 PATH 里，找不到
        // `cat` 会话就当场退出了。
        let cat = common::posix_tool("cat").replace('\\', "/");
        std::fs::write(
            profiles.join("e2e-agent.toml"),
            format!(
                "name = \"e2e-agent\"\ncommand = [{}, \"-c\", {}]\nis_agent = true\nidle_pattern = \"E2E-READY\"\n",
                toml_str(&sh),
                toml_str(&format!("echo E2E-READY; exec '{cat}'"))
            ),
        )
        .unwrap();
        std::fs::write(
            home.join("config.toml"),
            format!("[mesh]\nrelay = {}\n", toml_str(relay)),
        )
        .unwrap();
        std::fs::create_dir_all(home.join("mesh")).unwrap();
        std::fs::write(home.join("mesh").join("name"), name).unwrap();

        let mut c = h.client();
        let r = c
            .call(Request::SetSecret {
                profile: "dc".into(),
                value: api_key.into(),
            })
            .unwrap();
        assert!(matches!(r, Response::Ok), "SetSecret：{r:?}");
        Machine { h, c }
    }

    fn call(&mut self, req: Request) -> Response {
        self.c.call(req).unwrap()
    }

    fn view(&mut self, req: Request) -> MeshView {
        match self.call(req) {
            Response::Mesh(v) => v,
            other => panic!("预期 Mesh，实际 {other:?}"),
        }
    }

    fn screen(&mut self, id: u32) -> String {
        match self.call(Request::Screen { id }) {
            Response::Screen { lines, .. } => lines
                .iter()
                .map(|l| l.iter().map(|s| s.text.as_str()).collect::<String>())
                .map(|l| l.trim_end().to_string())
                .collect::<Vec<_>>()
                .join("\n"),
            other => panic!("预期 Screen，实际 {other:?}"),
        }
    }
}

/// 一直问，直到 `f` 给出 `Some`。
fn wait_until<T>(what: &str, timeout: Duration, mut f: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(Instant::now() < deadline, "{timeout:?} 内没等到：{what}");
        sleep(Duration::from_millis(200));
    }
}

#[test]
#[ignore]
fn two_computers_join_and_leave_a_message_over_a_real_relay() {
    let srv = build_srv();
    let keys = tempfile::tempdir().unwrap();
    srv_ok(
        &srv,
        &[
            "token",
            "keygen",
            "--out",
            &keys.path().display().to_string(),
        ],
    );
    let (_relay_guard, relay, relay_log) = start_relay(&srv, &keys.path().join("issuer.pub"));
    let (gateway, gateway_seen) = start_gateway(srv.clone(), keys.path().join("issuer.key"));

    let mut a = Machine::new("电脑A", &gateway, &relay, "sk-e2e-a");
    let mut b = Machine::new("电脑B", &gateway, &relay, "sk-e2e-b");

    // ---- A 登录、出邀请码 ----
    let va = a.view(Request::MeshLogin);
    assert!(
        va.logged_in && va.in_group,
        "A 登录后该有一个只有自己的组：{va:?}"
    );
    assert_eq!(va.name, "电脑A");
    let invite = match a.call(Request::MeshInvite) {
        Response::MeshInvite(v) => v,
        other => panic!("预期 MeshInvite，实际 {other:?}"),
    };
    assert_eq!(invite.code.len(), 6);

    // ---- B：dct join <码>，没登录过，自动登录 ----
    // 两条连接刚起，中转那边未必已经把 A 登记上：B 问不到发邀请的电脑就再问
    // （只探问不消耗码）；别的失败都是真失败。码里故意带个空格，同人敲的。
    let typed = format!("{} {}", &invite.code[..3], &invite.code[3..]);
    let vb = wait_until("B 用邀请码进了组", Duration::from_secs(30), || {
        match b.call(Request::MeshJoin {
            code: typed.clone(),
            name: String::new(),
        }) {
            Response::Mesh(v) => Some(v),
            Response::Error(dct::proto::ErrorCode::Mesh(
                dct::proto::MeshProblem::NoInvite { .. },
            )) => None,
            other => panic!("B 加入失败：{other:?}"),
        }
    });
    assert!(vb.logged_in, "{vb:?}");
    assert!(
        vb.members.iter().any(|m| m.endpoint == va.endpoint),
        "B 的名单上有 A：{vb:?}"
    );
    {
        let seen = gateway_seen.lock().unwrap();
        assert_eq!(
            *seen,
            vec![
                ("Bearer sk-e2e-a".to_string(), va.endpoint.clone()),
                ("Bearer sk-e2e-b".to_string(), vb.endpoint.clone()),
            ],
            "api_key 只走 Bearer，端点是各自的；B 的登录是 join 顺手做的"
        );
    }
    let after = a.view(Request::MeshStatus);
    assert!(after.members.iter().any(|m| m.endpoint == vb.endpoint));
    assert!(after.invite.is_none(), "码用过就作废");
    assert_eq!(
        after.invite_note.map(|n| n.outcome),
        Some(dct::proto::InviteOutcome::Joined {
            name: "电脑B".into()
        })
    );

    // ---- B 开一个智能体会话 ----
    let repo = b.h.git_repo("proj");
    let sid = match b.call(Request::Create {
        dir: repo.display().to_string(),
        profile: "e2e-agent".into(),
        remember: false,
    }) {
        Response::Created { id } => id,
        other => panic!("预期 Created，实际 {other:?}"),
    };
    // 宽一点，标记行不折行。
    let _ = b.call(Request::Resize {
        id: sid,
        rows: 30,
        cols: 160,
    });
    wait_until("B 的智能体就绪", Duration::from_secs(15), || {
        b.screen(sid).contains("E2E-READY").then_some(())
    });

    // ---- peers：A 看得到 B 在线、开着这个会话 ----
    let list = match a.call(Request::MeshPeers) {
        Response::MeshPeers(l) => l,
        other => panic!("预期 MeshPeers，实际 {other:?}"),
    };
    let pb = list
        .iter()
        .find(|p| p.name == "电脑B")
        .unwrap_or_else(|| panic!("peers 里没有电脑B：{list:?}"));
    assert!(pb.online, "{pb:?}");
    assert_eq!(pb.sessions.len(), 1, "{pb:?}");

    // ---- send ----
    let body = format!(
        "e2e-canary-{:x} 跑一下测试",
        std::process::id() as u64 * 7919 + 17
    );
    let out = match a.call(Request::MeshSend {
        to: format!("电脑B/#{sid}"),
        text: body.clone(),
        from_session: None,
    }) {
        Response::MeshSent(o) => o,
        other => panic!("预期 MeshSent，实际 {other:?}"),
    };
    assert!(
        matches!(out, SendOutcome::Delivered | SendOutcome::Queued),
        "{out:?}"
    );

    let screen = wait_until(
        "留言出现在 B 的会话里",
        Duration::from_secs(15),
        || {
            let s = b.screen(sid);
            (s.contains("[来自 电脑A/终端 的留言 #") && s.contains(&body)).then_some(s)
        },
    );
    // 标记行本身：`[来自 电脑A/终端 的留言 #xxxx]`，# 后面是 4 位短编号。
    let line = screen
        .lines()
        .find(|l| l.contains("[来自 电脑A/终端 的留言 #"))
        .unwrap();
    let tail = line.split("的留言 #").nth(1).unwrap();
    let (short, _) = tail.split_once(']').expect("标记没有收口");
    assert_eq!(short.chars().count(), 4, "短编号：{line:?}");

    println!("B 的会话屏幕：\n{screen}");

    // 计数在整段敲完（连同回车）之后才记，比屏幕上出字晚一点。
    wait_until(
        "B 的看板记上一条留言",
        Duration::from_secs(10),
        || {
            let v = b.view(Request::MeshStatus);
            (v.messages.get(&sid) == Some(&1)).then_some(())
        },
    );

    // ---- 派活：A 的会话派给 B 的会话，结果送回来 ----
    let repo_a = a.h.git_repo("asker");
    let asker = match a.call(Request::Create {
        dir: repo_a.display().to_string(),
        profile: "e2e-agent".into(),
        remember: false,
    }) {
        Response::Created { id } => id,
        other => panic!("预期 Created，实际 {other:?}"),
    };
    let _ = a.call(Request::Resize {
        id: asker,
        rows: 30,
        cols: 160,
    });
    wait_until("A 的智能体就绪", Duration::from_secs(15), || {
        a.screen(asker).contains("E2E-READY").then_some(())
    });
    let task = match a.call(Request::TaskSend {
        to: format!("电脑B/#{sid}"),
        text: "e2e-canary-task 数一下文件".into(),
        timeout_s: 600,
        from_session: Some(asker),
    }) {
        Response::TaskSent { task, reach } => {
            assert_eq!(reach, TaskReach::Yes, "{task:?}");
            task
        }
        other => panic!("预期 TaskSent，实际 {other:?}"),
    };
    let head = format!("[来自 电脑A/#{asker} 的任务 #{}]", task.id);
    wait_until("任务出现在 B 的会话里", Duration::from_secs(30), || {
        let s = b.screen(sid);
        (s.contains(&head) && s.contains("e2e-canary-task")).then_some(())
    });
    // 交得比「已送达」记账早一步会被挡，跟真智能体一样再交一次。
    wait_until("B 交活", Duration::from_secs(10), || {
        match b.call(Request::TaskDone {
            id: task.id.clone(),
            text: "e2e-canary-result 一共 3 个".into(),
            failed: false,
            from_session: Some(sid),
        }) {
            Response::Task(t) => {
                assert_eq!(t.state, TaskState::Done);
                Some(())
            }
            Response::Error(dct::proto::ErrorCode::Mesh(
                dct::proto::MeshProblem::TaskNotStarted,
            )) => None,
            other => panic!("交活失败：{other:?}"),
        }
    });
    let back = format!("[来自 电脑B/#{sid} 的任务结果 #{}", task.id);
    wait_until("结果回到 A 的会话", Duration::from_secs(30), || {
        let s = a.screen(asker);
        (s.contains(&back) && s.contains("e2e-canary-result")).then_some(())
    });
    match a.call(Request::TaskList) {
        Response::Tasks { tasks, .. } => {
            assert_eq!(tasks.len(), 1);
            assert_eq!(tasks[0].state, TaskState::Done);
        }
        other => panic!("预期 Tasks，实际 {other:?}"),
    }
    println!("A 的会话屏幕：\n{}", a.screen(asker));
    let _ = a.call(Request::Kill { id: asker });

    // ---- 中转看不到原文 ----
    sleep(Duration::from_millis(300));
    let log = relay_log.lock().unwrap().clone();
    assert!(!log.contains(&body), "中转的输出里出现了留言原文：\n{log}");
    assert!(
        !log.contains("e2e-canary"),
        "中转的输出里出现了留言原文：\n{log}"
    );
    println!("中转输出（{} 字节）：\n{log}", log.len());

    let _ = b.call(Request::Kill { id: sid });
}

// ---------- 派活 ----------

#[cfg(unix)]
use dct::{
    mesh::task::choose::{Need, Why},
    proto::{TaskFail, TaskNow, TaskView},
};

/// 一台能被杀掉、再起来的「电脑」：守护进程是子进程，家目录是临时的。
#[cfg(unix)]
struct Pc {
    home: tempfile::TempDir,
    child: Option<ChildGuard>,
}

/// 干活的替身：等到整段话，按正文第一行演一种结局。
#[cfg(unix)]
const WORKER: &str = r#"stty -icanon -echo min 1
printf 'WORKER-BOX\n'
all=
while IFS= read -r l; do
  all="$all$l "
  case "$l" in *"dct done "*) n=${l#*dct done }; n=${n%% *};; *"照样先问用户"*) break;; esac
done
printf '\033[2J\033[HBUSY\n'
case "$all" in
  *FINISH*) "$DCT_BIN" done "$n" "测试都过了" ;;
  *NESTED*) "$DCT_BIN" task "再派一个" -p proj > "$HOME/nested.txt" 2>&1; "$DCT_BIN" done "$n" "试过了" ;;
  *LATER*) while [ ! -e "$HOME/go" ]; do sleep 0.2; done; "$DCT_BIN" done "$n" "晚到的结果" ;;
  *ASK*) printf '\033[2J\033[HASKING\n'; exec cat ;;
esac
printf '\033[2J\033[HRESTING\n'
exec cat
"#;

#[cfg(unix)]
impl Pc {
    fn new(name: &str, gateway: &str, relay: &str) -> Pc {
        let home = tempfile::tempdir().unwrap();
        let d = home.path().join(".dct");
        std::fs::create_dir_all(d.join("profiles")).unwrap();
        std::fs::create_dir_all(d.join("mesh")).unwrap();
        std::fs::write(d.join("mesh").join("name"), name).unwrap();
        std::fs::write(
            d.join("profiles").join("dc.toml"),
            format!("name = \"dc\"\ncommand = [\"echo\"]\npairable = true\n\n[api]\nbase_url = \"{gateway}/v1\"\nwire = \"anthropic\"\n"),
        )
        .unwrap();
        let script = home.path().join("worker.sh");
        std::fs::write(&script, WORKER).unwrap();
        // 再用它盖掉内置的 claude：命令行不写 `--agent` 时默认派给 claude，测试里
        // 不能真的去开它。
        for name in ["worker", "claude"] {
            std::fs::write(
                d.join("profiles").join(format!("{name}.toml")),
                format!(
                    "name = \"{name}\"\ncommand = [\"/bin/sh\", \"{}\"]\nis_agent = true\nready_pattern = \"WORKER-BOX\"\nidle_pattern = \"WORKER-BOX|RESTING\"\nbusy_pattern = \"BUSY\"\nask_pattern = \"ASKING\"\n",
                    script.display()
                ),
            )
            .unwrap();
        }
        std::fs::write(d.join("config.toml"), format!("[mesh]\nrelay = \"{relay}\"\n")).unwrap();
        let mut pc = Pc { home, child: None };
        pc.start();
        pc
    }

    fn sock(&self) -> PathBuf {
        self.home.path().join(".dct").join("daemon.sock")
    }

    fn start(&mut self) {
        let bin = env!("CARGO_BIN_EXE_dct");
        let child = Command::new(bin)
            .arg("daemon")
            .env("HOME", self.home.path())
            .env("DCT_BIN", bin)
            .env_remove("DCT_SESSION_ID")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        self.child = Some(ChildGuard(child));
        wait_until("后台起来", Duration::from_secs(10), || Client::connect(&self.sock()).ok());
    }

    /// 硬杀：最坏的一种重启。
    fn kill(&mut self) {
        self.child = None;
    }

    fn call(&self, req: Request) -> Response {
        let mut c = Client::connect(&self.sock()).unwrap();
        c.call_within(req, Duration::from_secs(60)).unwrap()
    }

    fn task(&self, text: &str) -> TaskView {
        let need = Need { agent: Some("worker".into()), ..Default::default() };
        match self.call(Request::TaskNew {
            text: text.into(),
            project: "proj".into(),
            need,
            timeout_s: 7200,
            from_session: None,
        }) {
            Response::TaskSent { task, .. } => task,
            other => panic!("{other:?}"),
        }
    }

    fn until(&self, what: &str, id: &str, ok: impl Fn(&TaskView) -> bool) -> TaskView {
        // 断线、没回报都按分钟算，所以等得久。
        let deadline = Instant::now() + Duration::from_secs(900);
        let mut last = None;
        while Instant::now() < deadline {
            if let Response::Tasks { tasks, .. } = self.call(Request::TaskList) {
                let v = tasks.into_iter().find(|t| t.id == id && t.sent).unwrap();
                if ok(&v) {
                    println!("{what}");
                    return v;
                }
                last = Some(v);
            }
            sleep(Duration::from_millis(200));
        }
        panic!("没等到「{what}」：{:?}", last.map(|v| (v.state, v.now, v.lost, v.auto)));
    }

    /// 像用户那样在这台上敲一条命令，回它打印的字。
    fn cli(&self, args: &[&str]) -> String {
        let o = Command::new(env!("CARGO_BIN_EXE_dct"))
            .args(args)
            .env("HOME", self.home.path())
            .env("LC_ALL", "zh_CN.UTF-8")
            .env_remove("DCT_SESSION_ID")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let (out, err) = (String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        println!("$ dct {args:?}\n{out}{err}");
        assert!(o.status.success(), "{args:?}: {out}{err}");
        out.into_owned()
    }

    fn cancel(&self, id: &str) {
        let r = self.call(Request::TaskCancel { id: id.into(), from_session: None });
        assert!(matches!(r, Response::Task(_)), "{r:?}");
    }

    fn sessions(&self) -> usize {
        match self.call(Request::List) {
            Response::Sessions(s) => s.len(),
            other => panic!("{other:?}"),
        }
    }

    fn live_sessions(&self) -> usize {
        match self.call(Request::List) {
            Response::Sessions(s) => {
                s.iter().filter(|s| s.state != dct::session::SessionState::Stopped).count()
            }
            other => panic!("{other:?}"),
        }
    }

    fn news(&self) -> Vec<String> {
        match self.call(Request::TaskNews) {
            Response::TaskNews(v) => v,
            other => panic!("{other:?}"),
        }
    }
}

/// 两台进了同一组的电脑，项目 `proj` 只在 B 上有。B 的开关还关着。
#[cfg(unix)]
struct Two {
    a: Pc,
    b: Pc,
    log: Arc<Mutex<String>>,
    _relay: ChildGuard,
    _keys: tempfile::TempDir,
}

#[cfg(unix)]
fn two_pcs() -> Two {
    let srv = build_srv();
    let keys = tempfile::tempdir().unwrap();
    srv_ok(&srv, &["token", "keygen", "--out", &keys.path().display().to_string()]);
    let (relay_guard, relay, relay_log) = start_relay(&srv, &keys.path().join("issuer.pub"));
    let (gateway, _) = start_gateway(srv.clone(), keys.path().join("issuer.key"));
    let a = Pc::new("电脑A", &gateway, &relay);
    let b = Pc::new("电脑B", &gateway, &relay);
    for pc in [&a, &b] {
        pc.call(Request::SetSecret { profile: "dc".into(), value: "sk-e2e".into() });
    }
    a.call(Request::MeshLogin);
    let Response::MeshInvite(invite) = a.call(Request::MeshInvite) else { panic!() };
    wait_until("B 进组", Duration::from_secs(30), || {
        let r = b.call(Request::MeshJoin { code: invite.code.clone(), name: String::new() });
        matches!(r, Response::Mesh(_)).then_some(())
    });

    // 项目只在 B 上有。
    let repo = b.home.path().join("proj");
    std::fs::create_dir(&repo).unwrap();
    for args in [
        &["init", "-q"][..],
        &[
            "-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-q",
            "--allow-empty", "-m", "x",
        ],
    ] {
        assert!(Command::new("git").args(args).current_dir(&repo).status().unwrap().success());
    }
    b.call(Request::PinProject { dir: repo.display().to_string() });
    Two { a, b, log: relay_log, _relay: relay_guard, _keys: keys }
}

/// 停下来却不交：提醒一次，还是没动静就说「停下了没回报」，不当成完成。真的要
/// 等十分钟（闲五分钟、提醒、再闲五分钟）。
#[test]
#[ignore]
#[cfg(unix)]
fn a_session_that_stops_without_handing_in_is_reported_as_such() {
    let Two { a, b, log: _log, _relay, _keys } = two_pcs();
    b.call(Request::RemoteControl { set: Some(true) });
    let t = a.task("QUIET");
    let v = a.until("停下了没回报", &t.id, |t| t.now == Some(TaskNow::Quiet));
    assert_eq!(v.state, TaskState::Delivered);
    sleep(Duration::from_secs(2));
    let news = a.news();
    assert!(news.iter().any(|n| n.contains(&t.id) && !n.contains("派给了")), "{news:?}");
}

/// 自动派活的全程：开关关着不派 → 完成 → 要你回答、同项目排队 → 派出来的会话
/// 不能再派 → 派活的关着时交活 → 做活的掉线又回来。要跑好几分钟：一分钟看一次
/// 的那几样没有为了测试另开快档。「停下了没回报」要闲十分钟，单独一条测。
#[test]
#[ignore]
#[cfg(unix)]
fn a_task_finds_a_computer_and_survives_both_sides_going_away() {
    let Two { mut a, mut b, log: relay_log, _relay, _keys } = two_pcs();

    // 开关默认关着：不绕过。
    let v = a.task("FINISH");
    assert_eq!(v.state, TaskState::Failed(TaskFail::NoComputer));
    let why = v.auto.unwrap().why;
    assert!(why.contains(&("电脑B".into(), Why::SwitchOff)), "{why:?}");
    assert!(why.contains(&("电脑A".into(), Why::NoProject)), "{why:?}");
    assert_eq!(b.sessions(), 0);
    b.call(Request::RemoteControl { set: Some(true) });
    sleep(Duration::from_secs(2));
    a.news();

    // 完成。
    let v = a.task("FINISH canary-4711");
    assert_eq!(v.state, TaskState::Queued, "{:?}", v.auto);
    let v = a.until("完成", &v.id, |t| t.state == TaskState::Done);
    assert_eq!(v.result.as_deref(), Some("测试都过了"));
    sleep(Duration::from_secs(2));
    let news = a.news();
    let about = |s: &str| news.iter().filter(|t| t.contains(&v.id) && t.contains(s)).count();
    assert_eq!((about("派给了"), about("测试都过了")), (1, 1), "{news:?}");
    assert!(a.news().is_empty());

    // 命令行走一遍：不写 `--agent` 就是 claude（这里是替身）。
    let said = a.cli(&["task", "把登录页的报错改成中文，跑完测试 FINISH", "-p", "proj"]);
    assert!(said.contains("派给了 电脑B") && said.contains("没有别的会话在动这个项目"), "{said}");
    let id = said.split('#').nth(1).unwrap()[..6].to_string();
    a.until("命令行派的也完成了", &id, |t| t.state == TaskState::Done);
    let all = a.cli(&["tasks"]);
    assert!(all.contains(&id) && all.contains("proj → 电脑B/#"), "{all}");
    assert!(a.cli(&["task", "show", &id]).contains("测试都过了"));

    // 要你回答；同一个项目的下一个排队，停掉前一个就轮到它。它想再派，派不了。
    let ask = a.task("ASK");
    a.until("要你回答", &ask.id, |t| t.now == Some(TaskNow::NeedsYou));
    let nested = a.task("NESTED");
    assert_eq!(nested.state, TaskState::Waiting, "{:?}", nested.auto);
    a.cancel(&ask.id);
    a.until("排队的轮到了", &nested.id, |t| t.state == TaskState::Done);
    let said = std::fs::read_to_string(b.home.path().join("nested.txt")).unwrap();
    let no = ["不能再派任务", "cannot send out more tasks"];
    assert!(no.iter().any(|n| said.contains(n)), "{said}");

    // A 关着的时候 B 做完了：A 回来照样收得到，只说一次。
    let before = b.sessions();
    let later = a.task("LATER");
    a.until("在做", &later.id, |t| t.now == Some(TaskNow::Working));
    sleep(Duration::from_secs(2));
    a.news();
    a.kill();
    std::fs::write(b.home.path().join("go"), "").unwrap();
    sleep(Duration::from_secs(3));
    a.start();
    let v = a.until("重启后收到结果", &later.id, |t| t.state == TaskState::Done);
    assert_eq!(v.result.as_deref(), Some("晚到的结果"));
    sleep(Duration::from_secs(2));
    assert_eq!(a.news().len(), 1);
    assert_eq!(b.sessions(), before + 1, "没有开第二个会话");

    // B 掉线：只标出来；回来之后接着跟，不多开一个。
    std::fs::remove_file(b.home.path().join("go")).unwrap();
    let lost = a.task("LATER");
    a.until("又在做", &lost.id, |t| t.now == Some(TaskNow::Working));
    let before = b.live_sessions();
    b.kill();
    a.until("联系不上", &lost.id, |t| t.lost);
    b.start();
    a.until("又联系上了", &lost.id, |t| !t.lost);
    wait_until("B 的会话接回来", Duration::from_secs(60), || {
        (b.live_sessions() >= before).then_some(())
    });
    assert_eq!(b.live_sessions(), before);

    let log = relay_log.lock().unwrap().clone();
    assert!(!log.contains("canary-4711"), "中转看不到正文：{log}");
}
