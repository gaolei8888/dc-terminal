//! 真的起 `dct quota-hook`，看它是不是「存完数就变成用户自己那条命令」。
//! 家目录、设置目录全在临时目录里。
#![cfg(unix)]
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

const PAYLOAD: &str = r#"{"session_name":"私密的名字","cwd":"/private/path","rate_limits":{"five_hour":{"used_percentage":82,"resets_at":4102444800},"seven_day":{"used_percentage":41,"resets_at":4102444800}},"prompt_cache":{"ttl":"1h","expires_at":1798797336}}"#;

struct Home(tempfile::TempDir);

impl Home {
    fn new(command: Option<&str>) -> Home {
        let t = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(t.path().join("cfg")).unwrap();
        std::fs::create_dir_all(t.path().join("prj")).unwrap();
        if let Some(c) = command {
            let s = serde_json::json!({"statusLine": {"type": "command", "command": c}});
            std::fs::write(t.path().join("cfg/settings.json"), s.to_string()).unwrap();
        }
        Home(t)
    }

    fn path(&self) -> &Path {
        self.0.path()
    }

    fn command(&self) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_dct"));
        c.arg("quota-hook")
            .arg("claude")
            .arg(self.path().join(".dct"))
            .env("HOME", self.path())
            .env("CLAUDE_CONFIG_DIR", self.path().join("cfg"))
            .env_remove("CLAUDE_PROJECT_DIR")
            .env_remove("DCT_QUOTA_HOOK")
            .current_dir(self.path().join("prj"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        c
    }

    fn run(&self, input: &str) -> Output {
        feed(self.command(), input)
    }

    fn saved(&self) -> Option<String> {
        std::fs::read_to_string(self.path().join(".dct/quota-hook/claude.json")).ok()
    }
}

fn feed(mut c: Command, input: &str) -> Output {
    let mut child = c.spawn().unwrap();
    // 对面不读就退了也没关系。
    let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
    child.wait_with_output().unwrap()
}

#[test]
fn the_users_own_line_comes_through_untouched() {
    let h = Home::new(Some("cat; printf 'err' >&2; printf \"$COLUMNS\"; pwd; exit 7"));
    let mut c = h.command();
    c.env("COLUMNS", "99");
    let out = feed(c, PAYLOAD);
    assert_eq!(out.status.code(), Some(7));
    assert_eq!(out.stderr, b"err");
    let text = String::from_utf8(out.stdout).unwrap();
    let rest = text.strip_prefix(PAYLOAD).expect("stdin 要原样到它手里");
    assert!(rest.starts_with("99") && rest.trim_end().ends_with("/prj"), "{rest}");

    // 只存额度，别的一个字都不留。
    let saved = h.saved().unwrap();
    assert!(saved.contains("\"used\":82") && saved.contains("1798793736"), "{saved}");
    assert!(!saved.contains("私密") && !saved.contains("private"), "{saved}");
}

#[test]
fn without_a_line_of_their_own_nothing_is_printed() {
    let h = Home::new(None);
    let out = h.run(PAYLOAD);
    assert_eq!((out.status.code(), out.stdout.len(), out.stderr.len()), (Some(0), 0, 0));
    assert!(h.saved().is_some());
}

/// 存不下来、读不懂、没有额度：用户的底栏照样出来。
#[test]
fn a_failed_save_does_not_touch_the_line() {
    let h = Home::new(Some("echo mine"));
    std::fs::write(h.path().join(".dct"), "这里本该是目录").unwrap();
    for input in [PAYLOAD, "", "not json", "{}"] {
        assert_eq!(h.run(input).stdout, b"mine\n", "{input:?}");
    }
    assert!(h.saved().is_none());
}

/// 塞不进 socket 缓冲区的大输入也一个字节不差。
#[test]
fn a_huge_input_arrives_whole() {
    let h = Home::new(Some("wc -c"));
    let out = h.run(&"x".repeat(3_000_000));
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "3000000");
}

/// 用户的命令绕回 `quota-hook` 自己：停在第二层，不会没完没了。
#[test]
fn it_never_calls_itself() {
    let exe = env!("CARGO_BIN_EXE_dct");
    let h = Home::new(Some(&format!("echo one; '{exe}' quota-hook claude /nowhere")));
    let out = h.run(PAYLOAD);
    assert_eq!((out.status.code(), out.stdout.as_slice()), (Some(0), b"one\n".as_slice()));
}
