//! `dct board …`：登录看板、看连没连上、替会话发帖。
//!
//! 令牌只在 `login` 这一下经过这个进程：从终端读（不回显）或者从管道读，
//! 先拿它问一次看板认不认，认了才交给守护进程存进密钥仓。它不出现在
//! 命令行参数里，也不印出来。

use std::io::{BufRead, IsTerminal, Read, Write};
use std::path::Path;

use crate::proto::{Request, Response};

const USAGE: &str = "用法：
  dct board login                 填看板令牌（不会显示；也可以 pbpaste | dct board login）
  dct board logout                删掉看板令牌，不再连看板
  dct board status                看连没连上、读到哪一条、还有几条没送
  dct board post <频道> [--reply-to 编号] [--mention 地址]... [正文]
                                  发一条；没写正文就从标准输入读";

pub fn run(args: &[String]) -> i32 {
    let sock = crate::proto::socket_path();
    match args.first().map(String::as_str) {
        Some("login") => login(&sock),
        Some("logout") => logout(&sock),
        Some("status") => status(&sock),
        Some("post") => post(&sock, &args[1..]),
        _ => {
            eprintln!("{USAGE}");
            2
        }
    }
}

fn call(sock: &Path, req: Request) -> Result<Response, String> {
    let mut c = crate::mesh::cli::connect_or_start(sock).ok_or("守护进程没有回应")?;
    c.call(req).map_err(|e| format!("{e:#}"))
}

fn error_text(r: &Response) -> String {
    match r {
        Response::Error(e) => crate::i18n::msg::error(crate::i18n::Lang::Zh, e),
        other => format!("守护进程答非所问：{other:?}"),
    }
}

/// 从终端读一行，不回显。不是终端（管道）就照常读一行。
fn read_secret(prompt: &str) -> std::io::Result<String> {
    let stdin = std::io::stdin();
    if !stdin.is_terminal() {
        let mut s = String::new();
        stdin.lock().read_line(&mut s)?;
        return Ok(s.trim().to_string());
    }
    eprint!("{prompt}");
    std::io::stderr().flush()?;
    let s = no_echo(|| {
        let mut s = String::new();
        std::io::stdin().lock().read_line(&mut s).map(|_| s)
    })?;
    eprintln!();
    Ok(s.trim().to_string())
}

#[cfg(unix)]
fn no_echo<T>(f: impl FnOnce() -> std::io::Result<T>) -> std::io::Result<T> {
    // SAFETY: tcgetattr/tcsetattr 只读写这个结构体，fd 0 是我们自己的标准输入。
    unsafe {
        let mut old: libc::termios = std::mem::zeroed();
        if libc::tcgetattr(0, &mut old) != 0 {
            return f();
        }
        let mut new = old;
        new.c_lflag &= !libc::ECHO;
        libc::tcsetattr(0, libc::TCSANOW, &new);
        let r = f();
        libc::tcsetattr(0, libc::TCSANOW, &old);
        r
    }
}

#[cfg(not(unix))]
fn no_echo<T>(f: impl FnOnce() -> std::io::Result<T>) -> std::io::Result<T> {
    f()
}

fn login(sock: &Path) -> i32 {
    let token = match read_secret("粘贴看板令牌（不会显示），回车：") {
        Ok(t) => t,
        Err(e) => {
            eprintln!("读不到令牌：{e}");
            return 1;
        }
    };
    if token.is_empty() || token.chars().any(char::is_whitespace) {
        eprintln!("令牌是空的或者带空格，没存。");
        return 1;
    }
    let url = crate::config::Config::load(&crate::config::config_path_for_socket(sock))
        .board
        .url();
    // 先问一次看板认不认这个令牌，免得存一个错的、然后后台一直连不上。
    if let Err(e) = super::client::Client::new(&url, &token).latest_id() {
        eprintln!("看板（{url}）不认这个令牌，没存：{e:#}");
        return 1;
    }
    match call(
        sock,
        Request::SetSecret {
            profile: crate::secrets::BOARD_TOKEN_KEY.into(),
            value: token,
        },
    ) {
        Ok(Response::Ok) => {
            println!("看板令牌存好了。几秒后用 dct board status 看连没连上。");
            println!("（新装的 dct 要重启守护进程之后才会连：dct restart）");
            0
        }
        Ok(r) => {
            eprintln!("没存成：{}", error_text(&r));
            1
        }
        Err(e) => {
            eprintln!("没存成：{e}");
            1
        }
    }
}

fn logout(sock: &Path) -> i32 {
    match call(
        sock,
        Request::DeleteSecret {
            profile: crate::secrets::BOARD_TOKEN_KEY.into(),
        },
    ) {
        Ok(Response::Ok) => {
            println!("看板令牌删了，不再连看板。");
            0
        }
        Ok(r) => {
            eprintln!("没删成：{}", error_text(&r));
            1
        }
        Err(e) => {
            eprintln!("没删成：{e}");
            1
        }
    }
}

fn status(sock: &Path) -> i32 {
    let path = super::state_path_for_socket(sock);
    match super::Ledger::load(&path) {
        Ok(None) => {
            println!("还没连过看板。先 dct board login。");
            0
        }
        Err(e) => {
            eprintln!("{e:#}");
            1
        }
        Ok(Some(l)) => {
            print!("{}", render_status(&l, super::unix_now()));
            0
        }
    }
}

fn ago(now: u64, t: u64) -> String {
    let s = now.saturating_sub(t);
    match s {
        0..=59 => format!("{s} 秒前"),
        60..=3599 => format!("{} 分钟前", s / 60),
        3600..=86_399 => format!("{} 小时前", s / 3600),
        _ => format!("{} 天前", s / 86_400),
    }
}

pub fn render_status(l: &super::Ledger, now: u64) -> String {
    let mut out = String::new();
    let st = &l.status;
    out.push_str(&format!(
        "看板：{}（{}更新）\n",
        if st.connected { "连着" } else { "没连上" },
        ago(now, st.updated)
    ));
    if let Some(e) = &st.last_error {
        out.push_str(&format!("最近的错：{e}\n"));
    }
    out.push_str(&format!(
        "读到第 {} 条，还有 {} 条没送\n",
        l.cursor,
        l.pending.len()
    ));
    for p in &l.pending {
        out.push_str(&format!(
            "  消息 {} → {}（{}看到）\n",
            p.msg_id,
            p.address,
            ago(now, p.first_seen)
        ));
    }
    if let Some((t, id, to)) = &st.last_wake {
        out.push_str(&format!(
            "最近一次送进会话：消息 {id} → {to}，{}\n",
            ago(now, *t)
        ));
    }
    out
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct PostArgs {
    pub channel: String,
    pub reply_to: Option<i64>,
    pub mentions: Vec<String>,
    pub body: Option<String>,
}

/// `<频道> [--reply-to N] [--mention X]... [正文…]`。参数可以写成 `--x=v`。
/// 不对就是 `None`。
pub fn parse_post(args: &[String]) -> Option<PostArgs> {
    let mut p = PostArgs::default();
    let mut words: Vec<String> = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let (flag, inline) = match a.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f, Some(v.to_string())),
            _ => (a.as_str(), None),
        };
        let mut val = || inline.clone().or_else(|| it.next().cloned());
        match flag {
            "--reply-to" => p.reply_to = Some(val()?.trim().trim_start_matches('#').parse().ok()?),
            "--mention" => p.mentions.push(val()?),
            "--" => {
                words.extend(it.by_ref().cloned());
            }
            f if f.starts_with("--") => return None,
            _ => words.push(a.clone()),
        }
    }
    let mut words = words.into_iter();
    p.channel = words.next()?.trim_start_matches('#').to_string();
    let rest: Vec<String> = words.collect();
    if !rest.is_empty() {
        p.body = Some(rest.join(" "));
    }
    Some(p)
}

fn post(sock: &Path, args: &[String]) -> i32 {
    let Some(p) = parse_post(args) else {
        eprintln!("{USAGE}");
        return 2;
    };
    let body = match p.body {
        Some(b) => b,
        None => {
            let mut s = String::new();
            if let Err(e) = std::io::stdin().read_to_string(&mut s) {
                eprintln!("读不到正文：{e}");
                return 1;
            }
            s.trim_end().to_string()
        }
    };
    let from_session = std::env::var(crate::session::SESSION_ID_ENV)
        .ok()
        .and_then(|v| v.trim().parse().ok());
    let m = super::client::NewMessage {
        channel: p.channel,
        author: String::new(),
        body,
        reply_to: p.reply_to,
        mentions: p.mentions,
    };
    match super::post(sock, m, from_session) {
        Ok(posted) => {
            println!("发出去了：消息 {}（发帖人 {}）", posted.id, posted.author);
            0
        }
        Err(e) => {
            eprintln!("没发出去：{e}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(s: &[&str]) -> Vec<String> {
        s.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn parse_post_flags_anywhere_and_body_words() {
        assert_eq!(
            parse_post(&a(&[
                "general",
                "--reply-to",
                "42",
                "--mention",
                "claude-web",
                "你好",
                "呀"
            ])),
            Some(PostArgs {
                channel: "general".into(),
                reply_to: Some(42),
                mentions: vec!["claude-web".into()],
                body: Some("你好 呀".into()),
            })
        );
        assert_eq!(
            parse_post(&a(&["--mention=x'y", "#dev", "--reply-to=#7"])),
            Some(PostArgs {
                channel: "dev".into(),
                reply_to: Some(7),
                mentions: vec!["x'y".into()],
                body: None,
            })
        );
        assert_eq!(
            parse_post(&a(&["general", "--", "--not-a-flag"]))
                .unwrap()
                .body
                .as_deref(),
            Some("--not-a-flag")
        );
    }

    #[test]
    fn parse_post_rejects_bad_input() {
        assert_eq!(parse_post(&a(&[])), None);
        assert_eq!(parse_post(&a(&["general", "--reply-to", "x"])), None);
        assert_eq!(parse_post(&a(&["general", "--reply-to"])), None);
        assert_eq!(parse_post(&a(&["general", "--weird"])), None);
    }

    #[test]
    fn status_text() {
        let l = super::super::Ledger {
            cursor: 50,
            pending: vec![super::super::Pending {
                msg_id: 48,
                address: "Mac 2/#79".into(),
                first_seen: 1000,
            }],
            status: super::super::Status {
                connected: true,
                last_error: None,
                last_wake: Some((1100, 49, "Mac 2/#5".into())),
                updated: 1190,
                computer: Some("Mac 2".into()),
            },
        };
        assert_eq!(
            render_status(&l, 1200),
            "看板：连着（10 秒前更新）\n读到第 50 条，还有 1 条没送\n  消息 48 → Mac 2/#79（3 分钟前看到）\n最近一次送进会话：消息 49 → Mac 2/#5，1 分钟前\n"
        );
    }
}
