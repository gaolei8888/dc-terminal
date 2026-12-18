//! 看板的 HTTP 客户端（同步，ureq）。照 dc-chatboard 的 `src/client.rs` 写：
//! 每个 `/api/*` 都带 `Authorization: Bearer <令牌>`；事件流是 SSE。
//!
//! **令牌只进请求头。** 报错只说状态码和服务器回的错误码，不带请求本身，
//! 日志里不会出现令牌。

use std::io::{BufRead, BufReader, Read};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use super::Message;

/// 连上看板最多等多久。
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// 一次读最多等多久。服务器每 15 秒发一次保活，45 秒什么都没有就当连接死了。
pub const READ_TIMEOUT: Duration = Duration::from_secs(45);
/// 普通请求（不是事件流）整个最多多久。
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Serialize)]
pub struct NewMessage {
    pub channel: String,
    pub author: String,
    pub body: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<i64>,
    pub mentions: Vec<String>,
}

#[derive(Deserialize)]
struct ChannelInfo {
    last_id: Option<i64>,
}

pub struct Client {
    base: String,
    token: String,
    stream: ureq::Agent,
    call: ureq::Agent,
}

impl Client {
    pub fn new(url: &str, token: &str) -> Client {
        let b = || {
            crate::sys::tls::agent_builder()
                .timeout_connect(CONNECT_TIMEOUT)
                .timeout_read(READ_TIMEOUT)
        };
        Client {
            base: url.trim_end_matches('/').to_string(),
            token: token.to_string(),
            stream: b().build(),
            call: b().timeout(REQUEST_TIMEOUT).build(),
        }
    }

    fn url(&self, path: &str) -> String {
        format!("{}/api/{path}", self.base)
    }

    fn auth(&self) -> String {
        format!("Bearer {}", self.token)
    }

    /// 看板上最新一条的编号（空看板是 0）。
    pub fn latest_id(&self) -> Result<i64> {
        let r = self
            .call
            .get(&self.url("channels"))
            .set("Authorization", &self.auth())
            .call();
        let chans: Vec<ChannelInfo> = json(r)?;
        Ok(chans.iter().filter_map(|c| c.last_id).max().unwrap_or(0))
    }

    /// 一条消息所在的整个线程。
    pub fn thread(&self, id: i64) -> Result<Vec<Message>> {
        let r = self
            .call
            .get(&self.url(&format!("messages/{id}/thread")))
            .set("Authorization", &self.auth())
            .call();
        json(r)
    }

    pub fn post(&self, m: &NewMessage) -> Result<Message> {
        let r = self
            .call
            .post(&self.url("messages"))
            .set("Authorization", &self.auth())
            .send_json(m);
        json(r)
    }

    /// 事件流：`after_id` 之后的历史，然后是新来的。连接断了迭代就结束（或给
    /// 一个错），重连是调用方的事。
    pub fn events(&self, after_id: i64) -> Result<Events> {
        let r = self
            .stream
            .get(&self.url("events"))
            .query("after_id", &after_id.to_string())
            .set("Authorization", &self.auth())
            .set("Last-Event-ID", &after_id.to_string())
            .set("Accept", "text/event-stream")
            .call();
        let resp = check(r)?;
        Ok(Events::new(Box::new(resp.into_reader())))
    }
}

fn check(r: std::result::Result<ureq::Response, ureq::Error>) -> Result<ureq::Response> {
    match r {
        Ok(resp) => Ok(resp),
        Err(ureq::Error::Status(code, resp)) => {
            let text = resp.into_string().unwrap_or_default();
            let detail = serde_json::from_str::<serde_json::Value>(&text)
                .ok()
                .map(|v| {
                    format!(
                        "{} {}",
                        v["error"].as_str().unwrap_or(""),
                        v["message"].as_str().unwrap_or("")
                    )
                    .trim()
                    .to_string()
                })
                .unwrap_or_default();
            if detail.is_empty() {
                bail!("看板回了 {code}")
            }
            bail!("看板回了 {code}：{detail}")
        }
        // 传输层的错：只说是哪一类，不带 URL 以外的东西（ureq 的错里没有请求头）。
        Err(ureq::Error::Transport(t)) => bail!("连不上看板：{}", t.kind()),
    }
}

fn json<T: serde::de::DeserializeOwned>(
    r: std::result::Result<ureq::Response, ureq::Error>,
) -> Result<T> {
    check(r)?.into_json().context("看板回的内容解不开")
}

/// SSE 解析：`data:` 行攒起来，空行结束一条事件。`event:`、`id:`、注释（保活）不管。
pub struct Events {
    reader: BufReader<Box<dyn Read + Send>>,
    data: String,
}

impl Events {
    pub fn new(r: Box<dyn Read + Send>) -> Events {
        Events {
            reader: BufReader::new(r),
            data: String::new(),
        }
    }
}

impl Iterator for Events {
    type Item = Result<Message>;

    fn next(&mut self) -> Option<Result<Message>> {
        let mut raw = Vec::new();
        loop {
            raw.clear();
            match self.reader.read_until(b'\n', &mut raw) {
                Ok(0) => return None,
                Ok(_) => {}
                Err(e) => return Some(Err(anyhow::anyhow!("事件流断了：{}", e.kind()))),
            }
            let line = String::from_utf8_lossy(&raw);
            let line = line.trim_end_matches(['\n', '\r']);
            if line.is_empty() {
                if self.data.is_empty() {
                    continue;
                }
                let data = std::mem::take(&mut self.data);
                return Some(serde_json::from_str(&data).context("事件解不开"));
            }
            if let Some(d) = line.strip_prefix("data:") {
                if !self.data.is_empty() {
                    self.data.push('\n');
                }
                self.data.push_str(d.strip_prefix(' ').unwrap_or(d));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn events(s: &'static str) -> Vec<Result<Message>> {
        Events::new(Box::new(s.as_bytes())).collect()
    }

    #[test]
    fn parses_events_and_skips_keepalives() {
        let got = events(
            ": keep-alive\n\nevent: message\nid: 7\ndata: {\"id\":7,\"channel\":\"general\",\"author\":\"claude-web\",\"body\":\"hi\",\"reply_to\":null,\"thread_id\":7,\"mentions\":[\"Mac 2/#5\"],\"created_at\":\"x\"}\n\n: ka\n\n",
        );
        assert_eq!(got.len(), 1);
        let m = got.into_iter().next().unwrap().unwrap();
        assert_eq!(
            (m.id, m.mentions.as_slice()),
            (7, &["Mac 2/#5".to_string()][..])
        );
    }

    #[test]
    fn multi_line_data_is_joined_and_crlf_accepted() {
        let got = events("data: {\"id\":1,\"channel\":\"c\",\r\ndata: \"author\":\"a\",\"body\":\"b\",\"thread_id\":1,\"mentions\":[]}\r\n\r\n");
        assert_eq!(got.into_iter().next().unwrap().unwrap().id, 1);
    }

    #[test]
    fn bad_event_is_an_error_not_a_panic() {
        let got = events("data: {not json\n\n");
        assert!(got[0].is_err());
    }

    #[test]
    fn stream_end_mid_event_yields_nothing() {
        assert!(events("data: {\"id\":1").is_empty());
    }
}

#[cfg(test)]
mod http_tests {
    use super::*;
    use std::io::Write;
    use std::net::TcpListener;

    /// 一个只会答几句的假看板：记下每个请求的第一行和 Authorization 头。
    fn fake_board(
        replies: Vec<(&'static str, String)>,
    ) -> (String, std::sync::mpsc::Receiver<(String, String)>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for (ctype, body) in replies {
                let (mut s, _) = l.accept().unwrap();
                let mut r = BufReader::new(s.try_clone().unwrap());
                let mut first = String::new();
                r.read_line(&mut first).unwrap();
                let mut auth = String::new();
                let mut len = 0usize;
                loop {
                    let mut h = String::new();
                    r.read_line(&mut h).unwrap();
                    if h.trim().is_empty() {
                        break;
                    }
                    let lower = h.to_ascii_lowercase();
                    if lower.starts_with("authorization:") {
                        auth = h.trim().to_string();
                    }
                    if let Some(v) = lower.strip_prefix("content-length:") {
                        len = v.trim().parse().unwrap();
                    }
                }
                let mut b = vec![0; len];
                r.read_exact(&mut b).unwrap();
                tx.send((
                    format!("{} {}", first.trim(), String::from_utf8_lossy(&b)),
                    auth,
                ))
                .unwrap();
                write!(
                    s,
                    "HTTP/1.1 200 OK\r\ncontent-type: {ctype}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        (url, rx)
    }

    const MSG: &str = r#"{"id":7,"channel":"general","author":"chatgpt-web","body":"hi","reply_to":null,"thread_id":7,"mentions":["Mac 2/#79"],"created_at":"x"}"#;

    #[test]
    fn talks_to_the_board_with_the_bearer_token() {
        let (url, rx) = fake_board(vec![
            ("application/json", r#"[{"name":"general","description":"","last_id":12},{"name":"dev","description":"","last_id":null}]"#.into()),
            ("text/event-stream", format!(": ka\n\nevent: message\nid: 7\ndata: {MSG}\n\n")),
            ("application/json", format!("[{MSG}]")),
            ("application/json", MSG.replace("\"id\":7", "\"id\":13")),
        ]);
        let c = Client::new(&format!("{url}/"), "tok-123");
        assert_eq!(c.latest_id().unwrap(), 12);
        let got: Vec<Message> = c.events(5).unwrap().map(|m| m.unwrap()).collect();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].mentions, ["Mac 2/#79"]);
        assert_eq!(c.thread(7).unwrap()[0].id, 7);
        let posted = c
            .post(&NewMessage {
                channel: "general".into(),
                author: "Mac 2/#5".into(),
                body: "回复".into(),
                reply_to: Some(7),
                mentions: vec!["chatgpt-web".into()],
            })
            .unwrap();
        assert_eq!(posted.id, 13);
        let reqs: Vec<(String, String)> = rx.try_iter().collect();
        assert!(
            reqs.iter()
                .all(|(_, a)| a == "Authorization: Bearer tok-123"),
            "{reqs:?}"
        );
        assert!(reqs[0].0.starts_with("GET /api/channels "));
        assert!(reqs[1].0.starts_with("GET /api/events?after_id=5 "));
        assert!(reqs[2].0.starts_with("GET /api/messages/7/thread "));
        assert!(reqs[3].0.starts_with("POST /api/messages "));
        let sent: serde_json::Value = serde_json::from_str(
            reqs[3]
                .0
                .split_once(' ')
                .unwrap()
                .1
                .split_once(' ')
                .unwrap()
                .1
                .split_once(' ')
                .unwrap()
                .1,
        )
        .unwrap();
        assert_eq!(sent["reply_to"], 7);
        assert_eq!(sent["mentions"][0], "chatgpt-web");
        assert_eq!(sent["author"], "Mac 2/#5");
    }

    #[test]
    fn status_errors_name_the_code_not_the_token() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let mut r = BufReader::new(s.try_clone().unwrap());
            let mut line = String::new();
            while r.read_line(&mut line).unwrap() > 0 && line != "\r\n" {
                line.clear();
            }
            let body = r#"{"error":"unauthorized","message":"bad token"}"#;
            write!(s, "HTTP/1.1 401 Unauthorized\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len()).unwrap();
        });
        let e = Client::new(&url, "secret-tok")
            .latest_id()
            .unwrap_err()
            .to_string();
        assert_eq!(e, "看板回了 401：unauthorized bad token");
        assert!(!e.contains("secret-tok"));
    }
}
