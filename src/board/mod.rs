//! 看板（board.metaclue.net）上有人点名这台电脑的会话，就把那条留言送进去。
//!
//! 需求和安全规则在 dc-chatboard 的
//! `docs/handoff/2026-12-15-dct-board-wake.md`，决定逻辑抄自那边的
//! `src/bridge/`（同样的测试也搬过来了）。这里只做第 1–8 条，广播（第 9 条）
//! 和分组还没做。
//!
//! - **只认 `mentions`**，从不在正文里找 `@`；只管这台电脑的地址。
//! - **不叫醒作者自己**，作者用别名写的也算。
//! - **跳数上限**：线程最近 8 条全是 dct 会话发的，谁也不叫。
//! - **频率限制**：每个会话 10 分钟最多 6 次。
//! - **先存着，不丢**：会话不在、在忙、在等用户回答，都先存着（落盘），等它
//!   空下来再送；存满 7 天作废。一个会话一拍只送一条，送完它就在忙了。
//! - **不重放**：第一次起来从最新一条开始；每送一条、每收一条都落盘。
//! - **令牌**只在守护进程里（密钥仓 `__board__`），不进日志、不进命令行、
//!   不进任何发给界面的响应。没有令牌这条线程什么都不做。
//!
//! 送进会话走的是留言那一路已经在用的 `Inbox::type_into`（敲字 + 回车），
//! 只送进智能体会话。

pub mod cli;
pub mod client;
pub mod policy;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::mesh::deliver::{project_name, ready, Inbox};
use crate::secrets::{SecretStore, BOARD_TOKEN_KEY};
use crate::session::{recover, SessionInfo, SessionState};

/// 没写 `[board] url` 时用的看板。
pub const DEFAULT_URL: &str = "https://board.metaclue.net";
/// 存着的叫醒最多留几天。
pub const PENDING_TTL_SECS: u64 = 7 * 24 * 3600;
/// 多久看一次存着的叫醒（会话空下来没有事件，要自己看）。
const TICK: Duration = Duration::from_secs(1);
/// 没令牌、没电脑名的时候多久再看一眼。
const IDLE_RECHECK: Duration = Duration::from_secs(10);
const BACKOFF_MAX: Duration = Duration::from_secs(60);

/// 看板上的一条消息（只取叫醒要用的字段）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub id: i64,
    pub channel: String,
    pub author: String,
    pub body: String,
    #[serde(default)]
    pub reply_to: Option<i64>,
    pub thread_id: i64,
    #[serde(default)]
    pub mentions: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pending {
    pub msg_id: i64,
    pub address: String,
    /// 第一次看到的时间（Unix 秒）。
    pub first_seen: u64,
}

/// 落盘的状态：读到哪一条、还有哪些没送，外加给 `dct board status` 看的一句话。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ledger {
    pub cursor: i64,
    #[serde(default)]
    pub pending: Vec<Pending>,
    #[serde(default)]
    pub status: Status,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    /// 连着没有。
    #[serde(default)]
    pub connected: bool,
    /// 最近一次出的错（人话，不含令牌）。
    #[serde(default)]
    pub last_error: Option<String>,
    /// 最近一次送进会话：`(Unix 秒, 消息编号, 会话地址)`。
    #[serde(default)]
    pub last_wake: Option<(u64, i64, String)>,
    #[serde(default)]
    pub updated: u64,
    /// 守护进程眼下用的电脑名。`dct board post` 照它写发帖人，两边说同一个名字。
    #[serde(default)]
    pub computer: Option<String>,
}

impl Ledger {
    /// 文件不在是 `Ok(None)`（第一次起来）；坏了是错，不当成空的——当成空的
    /// 就会从最新一条重来，悄悄丢掉存着的叫醒。
    pub fn load(path: &Path) -> Result<Option<Ledger>> {
        match std::fs::read_to_string(path) {
            Ok(t) => serde_json::from_str(&t)
                .map(Some)
                .with_context(|| format!("看板状态文件坏了：{}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e).with_context(|| format!("读不了 {}", path.display())),
        }
    }

    /// 先写临时文件再改名，写到一半断电也不会留下半个文件。
    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    /// 同一条消息、同一个地址只存一次。
    fn enqueue(&mut self, msg_id: i64, address: &str, now: u64) -> bool {
        if self
            .pending
            .iter()
            .any(|p| p.msg_id == msg_id && p.address == address)
        {
            return false;
        }
        self.pending.push(Pending {
            msg_id,
            address: address.to_string(),
            first_seen: now,
        });
        true
    }
}

/// `~/.dct/board.json`，跟着 socket 走（测试自动隔离）。
pub fn state_path_for_socket(socket: &Path) -> PathBuf {
    match socket.parent() {
        Some(d) => d.join("board.json"),
        None => PathBuf::from("board.json"),
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// 地址落到这台电脑哪个会话上。`电脑/#N` 是编号；`电脑/文件夹` 是项目文件夹
/// 名，好几个会话在同一个文件夹就取编号最小的。只算还活着的智能体会话。
pub fn resolve(addr: &str, computer: &str, sessions: &[SessionInfo]) -> Option<u32> {
    let rest = addr.strip_prefix(computer)?.strip_prefix('/')?;
    let live = sessions
        .iter()
        .filter(|s| s.is_agent && !matches!(s.state, SessionState::Stopped | SessionState::Failed));
    if let Some(n) = rest.strip_prefix('#') {
        let n: u32 = n.parse().ok()?;
        return live.map(|s| s.id).find(|&id| id == n);
    }
    if rest.is_empty() {
        return None;
    }
    live.filter(|s| project_name(&s.dir) == rest)
        .map(|s| s.id)
        .min()
}

/// 决定谁该被叫醒。网络和会话都在外面：消息从 [`Board::handle_event`] 进来，
/// 线程从 [`Board::tick`] 的 `thread_of` 拿。
pub struct Board {
    ledger: Ledger,
    path: PathBuf,
    limiter: policy::RateLimiter,
}

impl Board {
    pub fn new(ledger: Ledger, path: PathBuf) -> Board {
        Board {
            ledger,
            path,
            limiter: policy::RateLimiter::default(),
        }
    }

    pub fn cursor(&self) -> i64 {
        self.ledger.cursor
    }

    pub fn pending(&self) -> &[Pending] {
        &self.ledger.pending
    }

    pub fn save(&self) -> Result<()> {
        self.ledger.save(&self.path)
    }

    pub fn set_computer(&mut self, computer: &str) {
        if self.ledger.status.computer.as_deref() != Some(computer) {
            self.ledger.status.computer = Some(computer.to_string());
        }
    }

    pub fn set_status(&mut self, connected: bool, last_error: Option<String>) {
        self.ledger.status.connected = connected;
        if last_error.is_some() || connected {
            self.ledger.status.last_error = last_error;
        }
        self.ledger.status.updated = unix_now();
    }

    /// 一条新消息：点名这台电脑、又不是作者自己的地址，就存一个叫醒。读到
    /// 的位置往前挪，落盘。已经读过的（重连时重放的）不管。
    pub fn handle_event(&mut self, m: &Message, computer: &str, now: u64) -> Result<()> {
        if m.id <= self.ledger.cursor {
            return Ok(());
        }
        let prefix = format!("{computer}/");
        for addr in &m.mentions {
            if addr.starts_with(&prefix) && *addr != m.author {
                self.ledger.enqueue(m.id, addr, now);
            }
        }
        self.ledger.cursor = m.id;
        self.save()
    }

    /// 把存着的叫醒过一遍：过期、找会话、等它空下来、跳数上限、作者自己、
    /// 频率限制，然后送。每送一条就落盘一次，崩在两次送之间也不会重送。
    pub fn tick(
        &mut self,
        computer: &str,
        now: u64,
        mono: Instant,
        inbox: &dyn Inbox,
        mut thread_of: impl FnMut(i64) -> Result<Vec<Message>>,
    ) -> Result<()> {
        if self.ledger.pending.is_empty() {
            return Ok(());
        }
        let sessions = inbox.sessions();
        let draining = inbox.draining();
        let mut threads: HashMap<i64, Vec<Message>> = HashMap::new();
        // 同一条消息对同一个会话只叫一次（两个别名指向同一个会话）。
        let mut woken: HashSet<(i64, u32)> = HashSet::new();
        // 这一拍已经送过的会话：送完它就在忙，下一条等下一拍。
        let mut busy: HashSet<u32> = HashSet::new();
        let mut todo: std::collections::VecDeque<Pending> =
            std::mem::take(&mut self.ledger.pending).into();
        let mut keep = Vec::new();
        while let Some(p) = todo.pop_front() {
            if now.saturating_sub(p.first_seen) > PENDING_TTL_SECS {
                log(&format!(
                    "board drop msg={} to={} why=expired",
                    p.msg_id, p.address
                ));
                continue;
            }
            let Some(num) = resolve(&p.address, computer, &sessions) else {
                keep.push(p);
                continue;
            };
            let state = sessions.iter().find(|s| s.id == num).map(|s| s.state);
            if draining || busy.contains(&num) || !state.is_some_and(ready) {
                keep.push(p);
                continue;
            }
            if let std::collections::hash_map::Entry::Vacant(slot) = threads.entry(p.msg_id) {
                match thread_of(p.msg_id) {
                    Ok(t) => {
                        slot.insert(t);
                    }
                    Err(e) => {
                        log(&format!(
                            "board thread_lookup_failed msg={} err={e:#}",
                            p.msg_id
                        ));
                        keep.push(p);
                        continue;
                    }
                }
            }
            let thread = &threads[&p.msg_id];
            let Some(m) = thread.iter().find(|m| m.id == p.msg_id) else {
                log(&format!("board drop msg={} why=not_in_thread", p.msg_id));
                continue;
            };
            if policy::hop_capped(thread, policy::HOP_CAP) {
                log(&format!(
                    "board drop msg={} to={} why=hop_cap",
                    p.msg_id, p.address
                ));
                continue;
            }
            if !woken.insert((p.msg_id, num)) {
                continue;
            }
            let target = format!("{computer}/#{num}");
            if target == m.author || resolve(&m.author, computer, &sessions) == Some(num) {
                log(&format!(
                    "board drop msg={} to={target} why=author",
                    p.msg_id
                ));
                continue;
            }
            if !self.limiter.allow(&target, mono) {
                log(&format!(
                    "board drop msg={} to={target} why=rate_limit",
                    p.msg_id
                ));
                continue;
            }
            match inbox.type_into(num, &policy::wake_text(m, &target)) {
                Ok(_) => {
                    log(&format!(
                        "board woke msg={} to={target} via={}",
                        p.msg_id, p.address
                    ));
                    busy.insert(num);
                    // 同一条消息用别的写法点了同一个会话的，也算送过了：会话在忙
                    // 时它们都被留了下来，下一拍不能再送一遍。
                    let same = |q: &Pending| {
                        q.msg_id == p.msg_id
                            && resolve(&q.address, computer, &sessions) == Some(num)
                    };
                    keep.retain(|q| !same(q));
                    todo.retain(|q| !same(q));
                    self.ledger.status.last_wake = Some((now, p.msg_id, target));
                    self.ledger.pending = keep.iter().chain(todo.iter()).cloned().collect();
                    self.save()?;
                }
                Err(e) => {
                    log(&format!(
                        "board type_failed msg={} to={target} err={e}",
                        p.msg_id
                    ));
                    woken.remove(&(p.msg_id, num));
                    keep.push(p);
                }
            }
        }
        self.ledger.pending = keep;
        self.save()
    }
}

/// 守护进程的日志（stderr）。只记编号、地址、原因，不记正文、不记令牌。
fn log(line: &str) {
    eprintln!("{line}");
}

/// 这台电脑在看板上叫什么：`[board] computer`，没写就用组里的名字。
pub fn computer_name(cfg: &crate::config::BoardConfig, mgr_name: Option<String>) -> Option<String> {
    cfg.computer
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or(mgr_name)
        .filter(|s| !s.is_empty())
}

/// 连看板要的三样：地址、令牌、电脑名。缺一样就是 `None`。
pub struct Conn {
    pub url: String,
    pub token: String,
    pub computer: String,
}

/// 现读现用：令牌和配置随时可能被改，每次用之前读一遍。
pub fn conn(
    socket: &Path,
    secrets: &Mutex<SecretStore>,
    mgr: &crate::session::SessionManager,
) -> Option<Conn> {
    let token = recover(secrets.lock()).get(BOARD_TOKEN_KEY)?.to_string();
    let cfg = crate::config::Config::load(&crate::config::config_path_for_socket(socket)).board;
    let computer = computer_name(&cfg, mgr.machine_name())?;
    Some(Conn {
        url: cfg.url(),
        token,
        computer,
    })
}

/// 起两条线：一条连着看板收消息，一条每秒看一眼存着的叫醒。没有令牌就
/// 空转（每 10 秒看一眼），`dct board login` 之后自己接上，不用重启。
pub fn spawn(
    socket: PathBuf,
    mgr: Arc<crate::session::SessionManager>,
    secrets: Arc<Mutex<SecretStore>>,
) {
    let state = state_path_for_socket(&socket);
    let board: Arc<Mutex<Option<Board>>> = Arc::new(Mutex::new(None));
    {
        let (socket, mgr, secrets, board, state) = (
            socket.clone(),
            mgr.clone(),
            secrets.clone(),
            board.clone(),
            state.clone(),
        );
        std::thread::spawn(move || loop {
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                reader_loop(&socket, &mgr, &secrets, &board, &state)
            }));
            if r.is_err() {
                log("board panic where=reader");
            }
            std::thread::sleep(IDLE_RECHECK);
        });
    }
    std::thread::spawn(move || {
        let inbox = crate::mesh::deliver::LocalInbox::new(mgr.clone());
        loop {
            std::thread::sleep(TICK);
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let Some(c) = conn(&socket, &secrets, &mgr) else {
                    return;
                };
                let mut slot = recover(board.lock());
                let Some(b) = slot.as_mut() else {
                    return;
                };
                let client = client::Client::new(&c.url, &c.token);
                if let Err(e) = b.tick(&c.computer, unix_now(), Instant::now(), &inbox, |id| {
                    client.thread(id)
                }) {
                    log(&format!("board save_failed err={e:#}"));
                }
            }));
            if r.is_err() {
                log("board panic where=tick");
            }
        }
    });
}

/// 连着看板收消息，断了按退避重连，从断开前最后一条接着收。只在拿不到
/// 令牌或电脑名时返回（外面隔一会儿再来）。
fn reader_loop(
    socket: &Path,
    mgr: &crate::session::SessionManager,
    secrets: &Mutex<SecretStore>,
    board: &Mutex<Option<Board>>,
    state: &Path,
) {
    let mut backoff = Duration::from_secs(1);
    loop {
        let Some(c) = conn(socket, secrets, mgr) else {
            if let Some(b) = recover(board.lock()).as_mut() {
                b.set_status(false, None);
                let _ = b.save();
            }
            return;
        };
        let client = client::Client::new(&c.url, &c.token);
        if let Some(b) = recover(board.lock()).as_mut() {
            b.set_computer(&c.computer);
        }
        // 第一次起来（没有状态文件）从最新一条开始，旧的点名不叫任何人。
        if recover(board.lock()).is_none() {
            let ledger = match Ledger::load(state) {
                Ok(Some(l)) => l,
                Ok(None) => match client.latest_id() {
                    Ok(cursor) => {
                        log(&format!("board start cursor={cursor} why=first_run"));
                        Ledger {
                            cursor,
                            ..Ledger::default()
                        }
                    }
                    Err(e) => {
                        log(&format!("board latest_failed err={e:#}"));
                        std::thread::sleep(backoff);
                        backoff = (backoff * 2).min(BACKOFF_MAX);
                        continue;
                    }
                },
                Err(e) => {
                    // 状态文件坏了：不重来（会丢掉存着的叫醒），等人去看。
                    log(&format!("board state_broken err={e:#}"));
                    return;
                }
            };
            let mut b = Board::new(ledger, state.to_path_buf());
            b.set_computer(&c.computer);
            let _ = b.save();
            *recover(board.lock()) = Some(b);
        }
        let cursor = recover(board.lock()).as_ref().map_or(0, Board::cursor);
        let events = match client.events(cursor) {
            Ok(ev) => ev,
            Err(e) => {
                note_error(board, &format!("{e:#}"));
                std::thread::sleep(backoff);
                backoff = (backoff * 2).min(BACKOFF_MAX);
                continue;
            }
        };
        if let Some(b) = recover(board.lock()).as_mut() {
            b.set_status(true, None);
            let _ = b.save();
        }
        log(&format!("board connected cursor={cursor}"));
        for ev in events {
            match ev {
                Ok(m) => {
                    backoff = Duration::from_secs(1);
                    if let Some(b) = recover(board.lock()).as_mut() {
                        if let Err(e) = b.handle_event(&m, &c.computer, unix_now()) {
                            log(&format!("board save_failed err={e:#}"));
                        }
                    }
                }
                Err(e) => {
                    note_error(board, &format!("{e:#}"));
                    break;
                }
            }
        }
        log("board disconnected");
        if let Some(b) = recover(board.lock()).as_mut() {
            b.set_status(false, None);
            let _ = b.save();
        }
        std::thread::sleep(backoff);
        backoff = (backoff * 2).min(BACKOFF_MAX);
    }
}

/// 发帖人：从会话里发就是 `电脑名/#编号`，不在会话里发是 `电脑名/终端`。
/// 由守护进程写，会话自己说了不算。
pub fn author_for(computer: &str, from_session: Option<u32>) -> String {
    match from_session {
        Some(n) => format!("{computer}/#{n}"),
        None => format!("{computer}/{}", crate::mesh::deliver::FROM_TERMINAL),
    }
}

/// `dct board post`：在命令行进程里直接发。令牌从密钥仓读（同一个用户、
/// 0600 的文件），只进请求头；电脑名用守护进程记在状态文件里的那个，没有
/// 就看 `[board] computer`。不经过守护进程，所以不用改协议。
pub fn post(
    socket: &Path,
    mut m: client::NewMessage,
    from_session: Option<u32>,
) -> std::result::Result<Message, String> {
    let secrets = SecretStore::load(&crate::secrets::secrets_path_for_socket(socket));
    let Some(token) = secrets.get(BOARD_TOKEN_KEY) else {
        return Err("还没登录看板：先在终端里运行 dct board login".into());
    };
    let cfg = crate::config::Config::load(&crate::config::config_path_for_socket(socket)).board;
    let from_state = Ledger::load(&state_path_for_socket(socket))
        .ok()
        .flatten()
        .and_then(|l| l.status.computer);
    let Some(computer) = computer_name(&cfg, from_state) else {
        return Err(
            "不知道这台电脑叫什么：等守护进程连上看板（dct board status），或者在 config.toml 的 [board] 里写 computer".into(),
        );
    };
    if m.channel.trim().is_empty() || m.body.trim().is_empty() {
        return Err("频道和正文都不能是空的".into());
    }
    m.author = author_for(&computer, from_session);
    client::Client::new(&cfg.url(), token)
        .post(&m)
        .map_err(|e| format!("{e:#}"))
}

fn note_error(board: &Mutex<Option<Board>>, e: &str) {
    log(&format!("board error err={e}"));
    if let Some(b) = recover(board.lock()).as_mut() {
        b.set_status(false, Some(e.to_string()));
        let _ = b.save();
    }
}

#[cfg(test)]
mod tests {
    use super::policy::tests::msg;
    use super::policy::wake_text;
    use super::*;
    use crate::mesh::deliver::testing::FakeInbox;

    struct Fixture {
        _dir: tempfile::TempDir,
        path: PathBuf,
        board: Board,
        inbox: Arc<FakeInbox>,
        posted: Vec<Message>,
        now: u64,
        mono: Instant,
    }

    impl Fixture {
        fn new() -> Fixture {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("board.json");
            let inbox = FakeInbox::new();
            inbox.add(4, "", "/w/dc-nba", SessionState::Idle, true);
            inbox.add(9, "", "/w/dc-x", SessionState::Idle, true);
            Fixture {
                board: Board::new(Ledger::default(), path.clone()),
                path,
                _dir: dir,
                inbox,
                posted: vec![],
                now: 1_000_000,
                mono: Instant::now(),
            }
        }

        fn post(&mut self, author: &str, mentions: &[&str], reply_to: Option<i64>) -> Message {
            let id = self.posted.len() as i64 + 1;
            let mut m = msg(id, author, &format!("body {id}"), mentions);
            if let Some(r) = reply_to {
                m.reply_to = Some(r);
                m.thread_id = self.posted.iter().find(|x| x.id == r).unwrap().thread_id;
            }
            self.posted.push(m.clone());
            self.board.handle_event(&m, "Mac 2", self.now).unwrap();
            m
        }

        fn tick(&mut self) {
            let posted = self.posted.clone();
            self.board
                .tick("Mac 2", self.now, self.mono, self.inbox.as_ref(), |id| {
                    let tid = posted
                        .iter()
                        .find(|m| m.id == id)
                        .context("none")?
                        .thread_id;
                    Ok(posted
                        .iter()
                        .filter(|m| m.thread_id == tid)
                        .cloned()
                        .collect())
                })
                .unwrap();
        }

        /// 送完一条，会话被假收件箱推成「在忙」；测试里把它们都放回空闲。
        fn settle(&self) {
            for id in [4, 9, 12] {
                self.inbox.set_state(id, SessionState::Idle);
            }
        }

        fn sent_to(&self) -> Vec<u32> {
            self.inbox.typed().into_iter().map(|(id, _)| id).collect()
        }
    }

    #[test]
    fn resolve_number_alias_lowest_and_only_live_agents() {
        let inbox = FakeInbox::new();
        inbox.add(9, "", "/w/dc-x", SessionState::Idle, true);
        inbox.add(4, "", "/w/dc-nba", SessionState::Working, true);
        inbox.add(3, "", "/other/dc-x", SessionState::Idle, true);
        inbox.add(5, "", "/w/sh", SessionState::Idle, false);
        inbox.add(6, "", "/w/dead", SessionState::Stopped, true);
        let s = inbox.sessions();
        assert_eq!(resolve("Mac 2/#4", "Mac 2", &s), Some(4));
        assert_eq!(resolve("Mac 2/#7", "Mac 2", &s), None);
        assert_eq!(resolve("Mac 2/dc-nba", "Mac 2", &s), Some(4));
        assert_eq!(resolve("Mac 2/dc-x", "Mac 2", &s), Some(3), "lowest wins");
        assert_eq!(
            resolve("Mac 2/#5", "Mac 2", &s),
            None,
            "shell sessions never"
        );
        assert_eq!(
            resolve("Mac 2/#6", "Mac 2", &s),
            None,
            "stopped is not live"
        );
        assert_eq!(resolve("Mac 2/", "Mac 2", &s), None);
        assert_eq!(resolve("Mac 1/#4", "Mac 2", &s), None);
        assert_eq!(resolve("Mac 2x/#4", "Mac 2", &s), None);
        assert_eq!(resolve("claude-web", "Mac 2", &s), None);
    }

    #[test]
    fn delivers_wake_text_to_the_mentioned_session() {
        let mut f = Fixture::new();
        let m = f.post("claude-web", &["Mac 2/#4", "Mac 1/#9", "claude-web"], None);
        f.tick();
        assert_eq!(f.inbox.typed(), vec![(4, wake_text(&m, "Mac 2/#4"))]);
        assert!(f.board.pending().is_empty());
        let saved = Ledger::load(&f.path).unwrap().unwrap();
        assert_eq!(saved.cursor, m.id);
        assert_eq!(saved.status.last_wake.map(|w| w.2), Some("Mac 2/#4".into()));
    }

    #[test]
    fn body_mention_text_is_ignored() {
        let mut f = Fixture::new();
        f.posted.push(msg(1, "claude-web", "@Mac 2/#4 看一下", &[]));
        let m = f.posted[0].clone();
        f.board.handle_event(&m, "Mac 2", f.now).unwrap();
        f.tick();
        assert!(f.inbox.typed().is_empty());
    }

    #[test]
    fn offline_then_busy_stays_pending_and_survives_restart() {
        let mut f = Fixture::new();
        let m = f.post("claude-web", &["Mac 2/dc-later"], None);
        f.tick();
        assert!(f.inbox.typed().is_empty());
        assert_eq!(f.board.pending().len(), 1);
        // 重启：从磁盘读回来。
        let l = Ledger::load(&f.path).unwrap().unwrap();
        assert_eq!((l.cursor, l.pending.len()), (m.id, 1));
        f.board = Board::new(l, f.path.clone());
        // 会话出现了，但在忙：照样存着。
        f.inbox
            .add(12, "", "/w/dc-later", SessionState::Working, true);
        f.tick();
        assert!(f.inbox.typed().is_empty());
        f.inbox.set_state(12, SessionState::Asking);
        f.tick();
        assert!(f.inbox.typed().is_empty(), "asking the user: don't type");
        f.inbox.set_state(12, SessionState::Idle);
        f.now += 6 * 24 * 3600;
        f.tick();
        assert_eq!(f.inbox.typed(), vec![(12, wake_text(&m, "Mac 2/#12"))]);
        assert!(Ledger::load(&f.path).unwrap().unwrap().pending.is_empty());
    }

    #[test]
    fn expired_after_7_days() {
        let mut f = Fixture::new();
        f.post("claude-web", &["Mac 2/dc-later"], None);
        f.now += PENDING_TTL_SECS + 1;
        f.inbox.add(12, "", "/w/dc-later", SessionState::Idle, true);
        f.tick();
        assert!(f.inbox.typed().is_empty());
        assert!(f.board.pending().is_empty());
    }

    #[test]
    fn never_wakes_author_even_through_alias() {
        let mut f = Fixture::new();
        f.post("Mac 2/#4", &["Mac 2/#4"], None);
        assert!(f.board.pending().is_empty(), "literal self is not queued");
        f.post("Mac 2/#4", &["Mac 2/dc-nba"], None);
        f.post("Mac 2/dc-nba", &["Mac 2/#4"], None);
        f.tick();
        assert!(f.inbox.typed().is_empty());
        assert!(f.board.pending().is_empty(), "self-wakes are dropped");
        f.post("Mac 2/dc-nba", &["Mac 2/dc-x"], None);
        f.tick();
        assert_eq!(f.sent_to(), vec![9]);
    }

    #[test]
    fn hop_cap_blocks_agent_ping_pong_and_web_message_resets() {
        let mut f = Fixture::new();
        let root = f.post("claude-web", &["Mac 2/#4"], None);
        f.tick();
        f.settle();
        for i in 0..7 {
            let (from, to) = if i % 2 == 0 {
                ("Mac 2/#4", "Mac 2/#9")
            } else {
                ("Mac 2/#9", "Mac 2/#4")
            };
            f.post(from, &[to], Some(root.id));
            f.tick();
            f.settle();
        }
        assert_eq!(f.inbox.typed().len(), 8);
        f.post("Mac 2/#4", &["Mac 2/#9"], Some(root.id));
        f.tick();
        assert_eq!(f.inbox.typed().len(), 8, "capped");
        assert!(f.board.pending().is_empty(), "capped wake is dropped");
        f.post("chatgpt-web", &["Mac 2/#4"], Some(root.id));
        f.tick();
        assert_eq!(f.inbox.typed().len(), 9);
    }

    #[test]
    fn rate_limit_seventh_in_ten_minutes_dropped() {
        let mut f = Fixture::new();
        for _ in 0..7 {
            f.post("claude-web", &["Mac 2/#4"], None);
            f.tick();
            f.settle();
            f.mono += Duration::from_secs(60);
        }
        assert_eq!(f.inbox.typed().len(), 6);
        assert!(f.board.pending().is_empty());
        f.post("claude-web", &["Mac 2/#9"], None);
        f.tick();
        assert_eq!(f.inbox.typed().len(), 7, "other session unaffected");
        f.settle();
        f.mono += Duration::from_secs(600);
        f.post("claude-web", &["Mac 2/#4"], None);
        f.tick();
        assert_eq!(f.inbox.typed().len(), 8);
    }

    #[test]
    fn one_message_per_session_per_tick() {
        let mut f = Fixture::new();
        f.post("claude-web", &["Mac 2/#4"], None);
        f.post("chatgpt-web", &["Mac 2/#4"], None);
        f.inbox.set_state(4, SessionState::Working);
        f.tick();
        f.inbox.set_state(4, SessionState::Idle);
        f.tick();
        assert_eq!(f.sent_to(), vec![4]);
        assert_eq!(f.board.pending().len(), 1, "second waits for the next tick");
        f.settle();
        f.tick();
        assert_eq!(f.sent_to(), vec![4, 4]);
    }

    #[test]
    fn replay_and_aliases_wake_once() {
        let mut f = Fixture::new();
        let m = f.post(
            "claude-web",
            &["Mac 2/#4", "Mac 2/#4", "Mac 2/dc-nba"],
            None,
        );
        f.inbox.set_state(4, SessionState::Working);
        f.tick();
        assert_eq!(f.board.pending().len(), 2, "busy: both spellings kept");
        f.settle();
        f.tick();
        assert_eq!(f.sent_to(), vec![4]);
        assert!(
            f.board.pending().is_empty(),
            "the other spelling is gone too"
        );
        f.board.handle_event(&m, "Mac 2", f.now).unwrap();
        f.settle();
        f.tick();
        assert_eq!(f.sent_to(), vec![4], "replayed event ignored");
        let mut again = Board::new(Ledger::load(&f.path).unwrap().unwrap(), f.path.clone());
        again.handle_event(&m, "Mac 2", f.now).unwrap();
        assert!(again.pending().is_empty(), "restart + replay");
    }

    #[test]
    fn failed_type_or_thread_lookup_stays_pending() {
        let mut f = Fixture::new();
        f.post("claude-web", &["Mac 2/#4"], None);
        f.board
            .tick("Mac 2", f.now, f.mono, f.inbox.as_ref(), |_| {
                anyhow::bail!("down")
            })
            .unwrap();
        assert_eq!(f.board.pending().len(), 1);
        *f.inbox.fail.lock().unwrap() = Some(Err("pty gone".into()));
        f.tick();
        assert_eq!(f.board.pending().len(), 1);
        *f.inbox.fail.lock().unwrap() = None;
        f.tick();
        assert_eq!(f.sent_to(), vec![4]);
        assert!(f.board.pending().is_empty());
    }

    #[test]
    fn draining_holds_everything() {
        let mut f = Fixture::new();
        f.post("claude-web", &["Mac 2/#4"], None);
        f.inbox
            .draining
            .store(true, std::sync::atomic::Ordering::SeqCst);
        f.tick();
        assert!(f.inbox.typed().is_empty());
        assert_eq!(f.board.pending().len(), 1);
    }

    #[test]
    fn corrupt_state_is_an_error_not_a_reset() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("board.json");
        assert_eq!(Ledger::load(&p).unwrap(), None);
        std::fs::write(&p, "{not json").unwrap();
        assert!(Ledger::load(&p).is_err());
    }

    #[test]
    fn author_is_written_by_the_daemon() {
        assert_eq!(author_for("Mac 2", Some(5)), "Mac 2/#5");
        assert_eq!(author_for("Mac 2", None), "Mac 2/终端");
        assert!(
            policy::is_dct_address(&author_for("Mac 2", None)),
            "counts for the hop cap"
        );
    }

    #[test]
    fn computer_name_prefers_config_then_group_name() {
        let mut cfg = crate::config::BoardConfig::default();
        assert_eq!(computer_name(&cfg, None), None);
        assert_eq!(
            computer_name(&cfg, Some("Mac 2".into())).as_deref(),
            Some("Mac 2")
        );
        cfg.computer = Some(" Mac 9 ".into());
        assert_eq!(
            computer_name(&cfg, Some("Mac 2".into())).as_deref(),
            Some("Mac 9")
        );
    }
}
