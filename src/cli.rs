//! `dct ps` / `dct stop`：不开界面，直接从普通终端看会话、停会话。
//!
//! 为什么需要它：守护进程活得比界面久（那正是它存在的理由），所以「有东西
//! 在后台跑着」和「我现在能看见它」是两回事。在这之前，想知道有哪些 agent
//! 还活着、想把它们停掉，只能靠 `ps` 加 `pkill` 去认进程——而那条路认的是
//! **进程**不是**会话**，`pkill -f "dct daemon"` 会把所有会话一起带走，用户
//! 分不出自己杀掉的是哪一个。
//!
//! 两条命令都**不会**顺手拉起守护进程。`dct` 开界面时拉是对的（用户就是要
//! 用它），但「问问有没有东西在跑」不该把「没有」变成「现在有了」。
//!
//! 渲染和参数解析都抽成纯函数，跟 socket 无关，所以能直接测——`dct stop`
//! 是不可撤销的，「哪些参数意味着停掉全部」这件事必须在没有守护进程的
//! 情况下也测得到。

use std::path::Path;

use anyhow::Result;

use crate::client::Client;
use crate::i18n::{text, Key, Lang};
use crate::proto::{Request, Response};
use crate::session::{SessionInfo, SessionState};

/// `dct stop` / `dct kill` 的参数解析结果。两条命令的参数形状一模一样，
/// 规矩也一模一样——**要哪个必须明写**——所以共用一份解析。
#[derive(Debug, PartialEq, Eq)]
pub enum Target {
    /// 这几个会话
    Ids(Vec<u32>),
    /// 全部
    All,
    /// 参数不对，把该说的话说清楚
    Usage(String),
}

/// 解析 `dct stop` / `dct kill` 后面的参数。
///
/// **不给参数不等于「全部」。** 这两条命令都不可撤销，而它们又都是最容易被
/// 手滑敲出来的形式——默认成全部的话，用户想停一个却停光了所有 agent，
/// 正在跑的活全断。要全部必须明写 `--all`。
///
/// `cmd` 只影响用法提示里印的是 `dct stop 3` 还是 `dct kill 3`：用户敲的是
/// 哪条命令，回话里就得是哪条。印错了等于让他去解一个他没问的问题。
pub fn parse_target_args(args: &[String], lang: Lang, cmd: &str) -> Target {
    if args.is_empty() {
        return Target::Usage(crate::i18n::msg::needs_a_target(lang, cmd));
    }
    if args.iter().any(|a| a == "--all") {
        // `--all` 跟具体 id 混着给，说明用户自己也没想清楚要停什么。
        // 与其猜一个，不如让他重敲一遍——这条命令撤不回来。
        if args.len() > 1 {
            return Target::Usage(crate::i18n::msg::all_takes_no_ids(lang, cmd));
        }
        return Target::All;
    }
    let mut ids = Vec::new();
    for a in args {
        match a.parse::<u32>() {
            Ok(n) => ids.push(n),
            Err(_) => return Target::Usage(crate::i18n::msg::not_a_session_id(lang, a)),
        }
    }
    Target::Ids(ids)
}

fn status_word(s: SessionState, lang: Lang) -> &'static str {
    text(
        match s {
            SessionState::Working => Key::StatusWorking,
            SessionState::Asking => Key::StatusAsking,
            SessionState::Idle => Key::StatusIdle,
            SessionState::Stopped => Key::StatusStopped,
            SessionState::Failed => Key::StatusFailed,
            SessionState::Unknown => Key::StatusUnknown,
        },
        lang,
    )
}

/// 一行一个会话。空列表给一句话，不是一张空表。
///
/// 不对齐成表格：状态词是中文（双宽），项目路径长短差得远，按字符数补空格
/// 在终端里反而歪得更厉害。这是给人一眼扫的，不是给 `awk` 切的——真要切的
/// 话字段之间的双空格也够用。
pub fn render_ps(sessions: &[SessionInfo], lang: Lang) -> String {
    if sessions.is_empty() {
        return text(Key::NoSessionsRunning, lang).into();
    }
    sessions
        .iter()
        .map(|s| {
            let line = format!(
                "{}  {}  {}  {}",
                s.id,
                s.profile,
                status_word(s.state, lang),
                s.dir
            );
            // 「在干什么」可能是空的（比如刚起来、或者已经停了），空的就不拖
            // 一条尾巴出来
            if s.activity.trim().is_empty() {
                line
            } else {
                format!("{line}  {}", s.activity.trim())
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// `dct status` 看到的守护进程。
pub enum Probe {
    /// 连不上
    Down,
    /// 连上了。`protocol` 是握手的答案（`None` = 连 `Hello` 都答不上）；
    /// `sessions` 只有协议对得上才去取，否则是空的。
    Reached {
        protocol: Option<u32>,
        sessions: Vec<SessionInfo>,
        /// 此刻正在远程操作这台电脑的电脑名（`Request::RemoteControl`）。
        /// 问不到（开关读不了、还没登录）就是空的。
        remote_viewers: Vec<String>,
    },
}

/// 协议对不对先看握手，`stale` 的判断只在这一处，JSON 和人话共用。
fn probe_kind(probe: &Probe) -> Option<&[SessionInfo]> {
    match probe {
        Probe::Reached {
            protocol, sessions, ..
        } if crate::proto::daemon_status(*protocol) == crate::proto::DaemonStatus::Same => {
            Some(sessions)
        }
        _ => None,
    }
}

/// `dct status --json` 的内容。纯函数，不碰 socket，所以三种形状都测得到。
///
/// 缺席的字段（paused / queue / attention …）是「这一版还不支持」，跟 0 或空
/// 数组不是一个意思——菜单栏据此区分「没有」和「不知道」，所以连 `null` 也
/// 不放。`stale` 不报会话数：那份数据出自一个我们读不懂的守护进程。
pub fn status_value(probe: &Probe) -> serde_json::Value {
    use serde_json::json;
    let ours = env!("CARGO_PKG_VERSION");
    match (probe, probe_kind(probe)) {
        (Probe::Down, _) => json!({"schema_version": 1, "daemon": "down"}),
        (_, None) => json!({"schema_version": 1, "daemon": "stale", "dct_version": ours}),
        (_, Some(sessions)) => {
            let count = |st: SessionState| sessions.iter().filter(|x| x.state == st).count();
            // total 是所有没停的：Asking / Failed / Unknown 只进这里，
            // 所以 busy + idle 可以小于 total。
            let total = sessions
                .iter()
                .filter(|x| x.state != SessionState::Stopped)
                .count();
            let viewers = match probe {
                Probe::Reached { remote_viewers, .. } => remote_viewers.clone(),
                Probe::Down => Vec::new(),
            };
            json!({
                "schema_version": 1,
                "daemon": "up",
                "dct_version": ours,
                "sessions": {
                    "busy": count(SessionState::Working),
                    "idle": count(SessionState::Idle),
                    "total": total,
                },
                // 谁正在远程操作这台电脑（10 秒内真在用的，设计第 3 节）。
                // 没人就是空数组——这一版支持这个字段，空就是「没有」。
                "remote_viewers": viewers,
            })
        }
    }
}

/// 不带 `--json` 时的一句话，给不写代码的人看，所以没有「守护进程」「协议」。
pub fn status_sentence(probe: &Probe, lang: Lang) -> String {
    match (probe, probe_kind(probe)) {
        (Probe::Down, _) => crate::i18n::msg::status_down(lang),
        (_, None) => crate::i18n::msg::status_stale(lang),
        (_, Some(sessions)) => {
            let busy = sessions
                .iter()
                .filter(|x| x.state == SessionState::Working)
                .count();
            let total = sessions
                .iter()
                .filter(|x| x.state != SessionState::Stopped)
                .count();
            crate::i18n::msg::status_up(lang, total, busy)
        }
    }
}

/// 先握手再决定要不要问会话：旧守护进程不认识新请求，硬发 `List` 只会
/// 得到一句原始报错（`ps` / `stop` 现在就是这样）。任何一步出错都按
/// 「读不到」处理成 down（连不上）或 stale（连上了但读不懂）——这条命令永远退 0、永远不吐原始错误。
pub fn run_status(sock: &Path, lang: Lang, json: bool) -> Result<()> {
    let probe = probe_daemon(sock).unwrap_or(Probe::Down);
    if json {
        println!("{}", status_value(&probe));
    } else {
        println!("{}", status_sentence(&probe, lang));
    }
    Ok(())
}

fn probe_daemon(sock: &Path) -> Option<Probe> {
    let mut c = connect(sock)?;
    let protocol = c.protocol();
    if crate::proto::daemon_status(protocol) != crate::proto::DaemonStatus::Same {
        return Some(Probe::Reached {
            protocol,
            sessions: vec![],
            remote_viewers: vec![],
        });
    }
    match c.call(Request::List) {
        Ok(Response::Sessions(sessions)) => {
            // 问不到谁在远程操作（开关文件读不了之类）不影响其余几项：报空。
            let remote_viewers = match c.call(Request::RemoteControl { set: None }) {
                Ok(Response::RemoteControl { viewers, .. }) => viewers,
                _ => vec![],
            };
            Some(Probe::Reached {
                protocol,
                sessions,
                remote_viewers,
            })
        }
        // 握手对得上、会话列表却读不出来：它明明在跑，说 down 会让菜单栏给出
        // 「启动 dct」。按「在跑但读不了」报，协议填 None 就是 stale。
        _ => Some(Probe::Reached {
            protocol: None,
            sessions: vec![],
            remote_viewers: vec![],
        }),
    }
}

/// 连上已经在跑的守护进程。**连不上就是连不上**，不拉起新的——见模块注释。
fn connect(sock: &Path) -> Option<Client> {
    Client::connect(sock).ok()
}

pub fn run_ps(sock: &Path, lang: Lang) -> Result<()> {
    let Some(mut c) = connect(sock) else {
        println!("{}", text(Key::NoDaemonRunning, lang));
        return Ok(());
    };
    match c.call(Request::List)? {
        Response::Sessions(v) => {
            println!("{}", render_ps(&v, lang));
            Ok(())
        }
        other => anyhow::bail!("守护进程答非所问：{other:?}"),
    }
}

/// 返回值是进程退出码：有任何一个会话没停成就是非零。
///
/// 逐个停而不是遇错就停手：用户敲 `dct stop 3 4 5` 的意思是这三个都别跑了，
/// 3 号已经没了不该连累 4、5 还留着。
pub fn run_stop(sock: &Path, lang: Lang, target: Target) -> Result<i32> {
    run_on_targets(sock, lang, target, Force::No)
}

/// 跟 `run_stop` 走同一条路，只把请求换成 `Kill`。
///
/// 共用而不是抄一份：两条命令唯一的差别是发给守护进程的那一个请求，
/// 而**周围那一圈**（`--all` 要先问一遍谁还活着、逐个发不中途放弃、
/// 有一个失败就退非零）全都一样。抄一份的话，将来改退出码只会改对一半。
pub fn run_kill(sock: &Path, lang: Lang, target: Target) -> Result<i32> {
    run_on_targets(sock, lang, target, Force::Yes)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Force {
    No,
    Yes,
}

fn run_on_targets(sock: &Path, lang: Lang, target: Target, force: Force) -> Result<i32> {
    let target = match target {
        Target::Usage(msg) => {
            eprintln!("{msg}");
            return Ok(2);
        }
        t => t,
    };

    let Some(mut c) = connect(sock) else {
        println!("{}", text(Key::NoDaemonRunning, lang));
        return Ok(0);
    };

    let ids = match target {
        // 「全部」= 所有还没停的。已经停了的不必再停一次，也不该因为
        // 它们而让退出码变成非零。
        Target::All => match c.call(Request::List)? {
            Response::Sessions(v) => v
                .iter()
                .filter(|s| s.state != SessionState::Stopped)
                .map(|s| s.id)
                .collect(),
            other => anyhow::bail!("守护进程答非所问：{other:?}"),
        },
        Target::Ids(v) => v,
        Target::Usage(_) => unreachable!("上面已经处理过了"),
    };

    if ids.is_empty() {
        println!("{}", text(Key::NoSessionsRunning, lang));
        return Ok(0);
    }

    let mut bad = 0;
    for id in ids {
        let req = match force {
            Force::No => Request::Stop { id },
            Force::Yes => Request::Kill { id },
        };
        match c.call(req) {
            Ok(Response::Ok) => println!(
                "{}",
                match force {
                    Force::No => crate::i18n::msg::stopped_session(lang, id),
                    Force::Yes => crate::i18n::msg::killed_session(lang, id),
                }
            ),
            Ok(Response::Error(ref e)) => {
                bad += 1;
                eprintln!("{}", crate::i18n::msg::error(lang, e));
            }
            Ok(other) => {
                bad += 1;
                eprintln!("守护进程答非所问：{other:?}");
            }
            Err(e) => {
                bad += 1;
                eprintln!("{e}");
            }
        }
    }
    Ok(if bad > 0 { 1 } else { 0 })
}

/// `dct restart` 默认先等会话停下多久：15 分钟。
pub const DEFAULT_WAIT_S: u64 = 15 * 60;
/// 到点还在忙的会话，催过之后再等多久：3 分钟。
pub const DEFAULT_NUDGE_WAIT_S: u64 = 3 * 60;
/// 从这一号协议起后台认得 `Request::Drain`。
pub const DRAIN_PROTOCOL: u32 = 25;

/// `dct restart` 的参数解析结果。
#[derive(Debug, PartialEq, Eq)]
pub enum Restart {
    Run {
        /// 先问一句再动手（`-y` 免问）
        ask: bool,
        /// `--now`：不等会话停下，直接记状态、重启
        now: bool,
        /// 等会话停下最多多少秒（`--wait <分钟>`）
        wait_s: u64,
        /// 催过之后再等多少秒（`--nudge-wait <分钟>`）
        nudge_wait_s: u64,
    },
    /// `--cancel`：取消正在准备的重启
    Cancel,
    /// 参数不对
    Usage(String),
}

/// 解析 `dct restart` 后面的参数：`-y` / `--yes`、`--now`、`--wait <分钟>`、
/// `--nudge-wait <分钟>`。`--now` 时两段等待一律归零，不管写没写 `--wait`。
///
/// 不认识的参数一律是用法错误，**不是「当没看见」**——理由写在
/// `i18n::msg::restart_bad_arg` 上。
pub fn parse_restart_args(args: &[String], lang: Lang) -> Restart {
    let mut ask = true;
    let mut now = false;
    let mut wait_s = DEFAULT_WAIT_S;
    let mut nudge_wait_s = DEFAULT_NUDGE_WAIT_S;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "-y" | "--yes" => ask = false,
            "--now" => now = true,
            // 只认单独一个 `--cancel`：跟别的参数混着写说明没想清楚要干什么。
            "--cancel" if args.len() == 1 => return Restart::Cancel,
            flag @ ("--wait" | "--nudge-wait") => {
                let secs = it
                    .next()
                    .and_then(|v| v.trim().parse::<u64>().ok())
                    .and_then(|m| m.checked_mul(60));
                let Some(secs) = secs else {
                    return Restart::Usage(crate::i18n::msg::restart_needs_minutes(lang, flag));
                };
                if flag == "--wait" {
                    wait_s = secs;
                } else {
                    nudge_wait_s = secs;
                }
            }
            other => return Restart::Usage(crate::i18n::msg::restart_bad_arg(lang, other)),
        }
    }
    if now {
        wait_s = 0;
        nudge_wait_s = 0;
    }
    Restart::Run {
        ask,
        now,
        wait_s,
        nudge_wait_s,
    }
}

/// 这一次怎么重启。
#[derive(Debug, PartialEq, Eq)]
pub enum Plan {
    /// 后台认得 `Drain`：先等会话停下、记下状态，再交给小进程换。
    Graceful,
    /// 后台太旧（或者连 `Hello` 都答不上）：走原来那条直接重启的路。
    Plain,
}

/// 按后台的协议号挑重启的走法。`protocol` 是 `Client::protocol()` 的答案。
pub fn plan_for(protocol: Option<u32>) -> Plan {
    match protocol {
        Some(v) if v >= DRAIN_PROTOCOL => Plan::Graceful,
        _ => Plan::Plain,
    }
}

/// `DCT_SESSION_ID` 的值 → 敲命令的那个会话。认不出来就当不在会话里。
pub fn initiator_from(env: Option<String>) -> Option<u32> {
    env.and_then(|v| v.trim().parse().ok())
}

/// 排空进度那一行，例如「还在等 2 个会话（dc-octo、9 号），剩 9 分 12 秒」。
/// `names` 是会话编号 → 名字；没有名字的用编号。
pub fn progress_line(
    p: &crate::drain::Progress,
    names: &std::collections::HashMap<u32, String>,
    lang: Lang,
) -> String {
    if p.waiting.is_empty() {
        return text(Key::RestartDrainFinishing, lang).to_string();
    }
    let who: Vec<String> = p
        .waiting
        .iter()
        .map(|id| match names.get(id) {
            Some(n) if !n.trim().is_empty() => n.trim().to_string(),
            _ => crate::i18n::msg::session_number(lang, *id),
        })
        .collect();
    crate::i18n::msg::drain_waiting(lang, &who, p.remaining_s, p.nudged)
}

/// 把进度印出来。终端上原地刷同一行；不是终端（管道、日志）时只在要等的
/// 会话或阶段变了时另起一行——秒数每秒都在变，按字面比较会一秒一行。
pub struct ProgressOut<W: std::io::Write> {
    out: W,
    tty: bool,
    /// 终端上：当前这一行占了多宽（下次刷新要用空格盖掉多出来的部分）。
    /// `None` = 这一行还没开始。
    shown_width: Option<usize>,
    /// 不是终端时：上一次印出来的那一行对应的状态。
    last_key: Option<(Vec<u32>, bool)>,
}

impl<W: std::io::Write> ProgressOut<W> {
    pub fn new(out: W, tty: bool) -> Self {
        ProgressOut {
            out,
            tty,
            shown_width: None,
            last_key: None,
        }
    }

    pub fn show(
        &mut self,
        p: &crate::drain::Progress,
        names: &std::collections::HashMap<u32, String>,
        lang: Lang,
    ) {
        use unicode_width::UnicodeWidthStr;
        let line = progress_line(p, names, lang);
        if self.tty {
            // 宽过终端的话会折到下一行，`\r` 就只能回到最后那一截，旧字残留。
            // 所以截到终端宽度以内。不用「清行」的转义序列：Windows 老控制台
            // 不一定认，用空格盖住旧字到处都一样。
            let cols = crossterm::terminal::size()
                .map(|(c, _)| c as usize)
                .unwrap_or(80);
            let line = clip_to_width(&line, cols.saturating_sub(1).max(10));
            let w = line.width();
            let pad = self.shown_width.unwrap_or(0).saturating_sub(w);
            let _ = write!(self.out, "\r{line}{}", " ".repeat(pad));
            let _ = self.out.flush();
            self.shown_width = Some(w);
        } else {
            let key = (p.waiting.clone(), p.nudged);
            if self.last_key.as_ref() != Some(&key) {
                let _ = writeln!(self.out, "{line}");
                let _ = self.out.flush();
                self.last_key = Some(key);
            }
        }
    }

    /// 进度告一段落：终端上补一个换行，后面的话不接在进度后头。可以多调。
    pub fn finish(&mut self) {
        if self.shown_width.take().is_some() {
            let _ = writeln!(self.out);
            let _ = self.out.flush();
        }
    }

    pub fn into_inner(self) -> W {
        self.out
    }
}

/// 截到 `max` 列以内，截掉了就在末尾补「…」。
fn clip_to_width(s: &str, max: usize) -> String {
    use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};
    if s.width() <= max {
        return s.to_string();
    }
    let mut out = String::new();
    let mut w = 0;
    for ch in s.chars() {
        let cw = ch.width().unwrap_or(0);
        if w + cw + 1 > max {
            break;
        }
        out.push(ch);
        w += cw;
    }
    out.push('…');
    out
}

/// `run_restart` 干完之后，还剩什么要 `main` 接着做。
#[derive(Debug, PartialEq, Eq)]
pub enum Restarted {
    /// 事情办完了（或者压根没往下走），按这个退出码退出。
    Exit(i32),
    /// 后台本来就空着，没有「旧的」可换。剩下的活是**启动**，而启动要开
    /// 界面、要问「接不接回上次的会话」——那些都长在 `main::run_ui` 上，
    /// 这里只把球传回去。
    StartFresh,
}

/// `dct restart`：把守护进程换成当前这个二进制，不开界面。
///
/// 为什么要有它：换掉守护进程这条路本来只有一个入口——界面启动时撞上旧版本
/// 弹的那句问话（`main::offer_to_restart_stale_daemon`）。而「我刚 `cargo
/// build` 完，想让后台跑上新的」跟「版本号对不上」是两件事：前者版本可能一样
/// （同一个 commit 改了个字符串又编了一遍），根本触发不了那句问话，用户只剩
/// `pkill -f "dct daemon"` 可用——而那条路认的是进程不是会话，跟本模块开头
/// 说的是同一个问题。
///
/// **后台空着的时候它会起一个**，跟 `ps`/`stop` 那条「绝不顺手拉起」的规矩
/// 不一样，这是故意的：`ps` 问的是「有没有东西在跑」，把「没有」变成「有」
/// 是答非所问；而 `restart` 是一句祈使句——用户要的是「敲完这行，后台跑着
/// 新的」，后台此刻空不空是过程细节，不是他要的答案。拿这个当「重启不是
/// 启动」拦下来，用户只会照着提示再敲一次 `dct`，那一步不给他任何东西。
///
/// 返回 `StartFresh` 的时候**这里一句话都还没干**：连守护进程都没拉，因为
/// 拉起之前还有一句「要不要接回上次的会话」要问（`main::run_ui`）。
pub fn run_restart(sock: &Path, exe: &Path, lang: Lang, args: Restart) -> Result<Restarted> {
    let (ask, now, wait_s, nudge_wait_s) = match args {
        Restart::Usage(msg) => {
            eprintln!("{msg}");
            return Ok(Restarted::Exit(2));
        }
        Restart::Cancel => return Ok(Restarted::Exit(cancel_restart(sock, lang))),
        Restart::Run {
            ask,
            now,
            wait_s,
            nudge_wait_s,
        } => (ask, now, wait_s, nudge_wait_s),
    };

    let Some(mut c) = connect(sock) else {
        // 没有旧的可换，也就没有「会断掉正在跑的会话」这个代价——所以这条
        // 路**不问 y/n**，`-y` 在这里没有意义：要问的那句话（接不接回上次
        // 的会话）在 `run_ui` 里，那是另一个问题。
        println!("{}", text(Key::RestartNothingToRestart, lang));
        return Ok(Restarted::StartFresh);
    };

    // 先问协议号：太旧的后台不认识 `Drain`，发过去只会换来一句解析失败。
    let plan = plan_for(c.protocol());
    if plan == Plan::Plain {
        println!("{}", text(Key::RestartOldDaemonPlain, lang));
    }

    let live: Vec<SessionInfo> = match c.call(Request::List) {
        Ok(Response::Sessions(v)) => v
            .into_iter()
            .filter(|s| s.state != SessionState::Stopped)
            .collect(),
        _ => Vec::new(),
    };

    if ask {
        // 先把要被断掉的东西摆出来再问。「会断掉正在跑的会话」是一句抽象的
        // 话，而「3 号 claude 正在 ~/proj 里干活」是用户真正要衡量的代价。
        if !live.is_empty() {
            println!("{}", render_ps(&live, lang));
        }
        if plan == Plan::Graceful && !now {
            let minutes = (wait_s + nudge_wait_s).div_ceil(60);
            println!(
                "{}",
                crate::i18n::msg::restart_graceful_explain(lang, minutes)
            );
        } else {
            println!("{}", text(Key::RestartExplain, lang));
        }
        print!("{} ", text(Key::RestartAsk, lang));
        let _ = std::io::Write::flush(&mut std::io::stdout());

        // stdin 读不到（脚本、cron、`< /dev/null`）就当没答应。这条命令会
        // 换掉整个后台，没人在场的时候**默认不动**才是对的——无人值守要
        // 重启，请明写 `-y`。
        let mut answer = String::new();
        let said_yes = std::io::BufRead::read_line(&mut std::io::stdin().lock(), &mut answer)
            .is_ok()
            && answer.trim().eq_ignore_ascii_case("y");
        if !said_yes {
            println!("{}", text(Key::RestartCancelled, lang));
            return Ok(Restarted::Exit(0));
        }
    }

    if plan == Plan::Plain {
        // 手里这条连接连着的正是马上要被杀掉的那个进程，先丢掉。
        drop(c);
        println!("{}", text(Key::StaleDaemonRestarting, lang));
        return match crate::client::restart_daemon(sock, exe) {
            Ok(()) => {
                println!("{}", text(Key::RestartDone, lang));
                Ok(Restarted::Exit(0))
            }
            Err(_) => {
                eprintln!("{}", text(Key::RestartFailed, lang));
                Ok(Restarted::Exit(1))
            }
        };
    }

    let names = session_names(&live);
    // 只认这个后台里真有的会话：从别处带进来的 `DCT_SESSION_ID`（比如在会话
    // 里开的编辑器、另一个家目录的测试）不算发起者。
    let initiator = initiator_from(std::env::var(crate::session::SESSION_ID_ENV).ok())
        .filter(|me| live.iter().any(|s| s.id == *me));
    let drain = Request::Drain {
        wait_s,
        nudge_wait_s,
        initiator,
        now,
        exe: Some(exe.display().to_string()),
    };
    if let Some(me) = initiator {
        // 在会话里敲的：这个会话的对话要是接不回来，现在就说一声，让它先自己
        // 写交接。只看 profile 声明的能力，不认名字。
        match initiator_resume(sock, &live, me) {
            InitiatorResume::Lost => {
                println!("{}", text(Key::RestartInitiatorUnresumable, lang))
            }
            InitiatorResume::Maybe => {
                println!("{}", text(Key::RestartInitiatorMaybeResumed, lang))
            }
            InitiatorResume::ById => {}
        }
        return Ok(Restarted::Exit(hand_off(c, lang, drain, wait_s + nudge_wait_s)));
    }
    Ok(Restarted::Exit(drain_and_swap(c, sock, lang, drain, &names, now)))
}

/// 会话编号 → 名字（起过名字的）。进度和取消的话里用它称呼会话。
fn session_names(live: &[SessionInfo]) -> std::collections::HashMap<u32, String> {
    live.iter()
        .filter(|s| !s.tag.trim().is_empty())
        .map(|s| (s.id, s.tag.clone()))
        .collect()
}

/// 敲命令的会话（`me`）重启后它的对话回不回得来。
#[derive(Debug, PartialEq, Eq)]
enum InitiatorResume {
    /// 按对话 id 接回，或者认不出来（不吓人）。
    ById,
    /// 只能按目录接回最近那段（`resume_args`，比如 codex），不保证。
    Maybe,
    /// 什么都接不回。
    Lost,
}

/// 只看 profile 声明的能力，不认名字。
fn initiator_resume(sock: &Path, live: &[SessionInfo], me: u32) -> InitiatorResume {
    let Some(profile) = live.iter().find(|s| s.id == me).map(|s| s.profile.clone()) else {
        return InitiatorResume::ById;
    };
    let (all, _) = crate::profile::all_profiles(&crate::profile::profiles_dir_for_socket(sock));
    let builtin = crate::profile::Profile::builtin(&profile);
    match all.iter().find(|p| p.name == profile).or(builtin.as_ref()) {
        Some(p) if p.is_agent && !p.resumes_by_id() => {
            if p.resume_args.is_empty() {
                InitiatorResume::Lost
            } else {
                InitiatorResume::Maybe
            }
        }
        _ => InitiatorResume::ById,
    }
}

/// 在会话里敲的 `dct restart`：把重启交给后台就走，不在这里等。
///
/// 这个命令多半是 agent 替用户跑的，而 agent 跑命令有时限（常见是 2 分钟）：
/// 守在这里等别的会话停下，时限一到 CLI 被掐掉。后台对带着发起者的重启
/// 不看租约（`DrainCtl::drive`），所以 CLI 走了重启照样进行，重启完这个会话会
/// 收到一句「重启已经完成了」。
fn hand_off(mut c: Client, lang: Lang, drain: Request, wait_s: u64) -> i32 {
    match c.call(drain) {
        Ok(Response::DrainProgress { active: true, .. }) => {
            println!(
                "{}",
                crate::i18n::msg::restart_handed_off(lang, wait_s.div_ceil(60))
            );
            0
        }
        Ok(Response::Error(e)) => {
            eprintln!("{}", crate::i18n::msg::error(lang, &e));
            1
        }
        _ => {
            eprintln!("{}", text(Key::RestartDrainAborted, lang));
            1
        }
    }
}

/// `dct restart --cancel`：取消正在准备的重启。返回退出码。
fn cancel_restart(sock: &Path, lang: Lang) -> i32 {
    let Some(mut c) = connect(sock) else {
        println!("{}", text(Key::RestartNothingToCancel, lang));
        return 0;
    };
    if plan_for(c.protocol()) == Plan::Plain {
        println!("{}", text(Key::RestartNothingToCancel, lang));
        return 0;
    }
    match c.call(Request::DrainStatus { renew: false }) {
        Ok(Response::DrainProgress { active: true, .. }) => {}
        _ => {
            println!("{}", text(Key::RestartNothingToCancel, lang));
            return 0;
        }
    }
    let live: Vec<SessionInfo> = match c.call(Request::List) {
        Ok(Response::Sessions(v)) => v,
        _ => Vec::new(),
    };
    match c.call(Request::DrainCancel) {
        Ok(Response::DrainCancelled { told }) => {
            println!("{}", cancelled_line(&told, &session_names(&live), lang));
            0
        }
        Ok(Response::DrainProgress { .. }) => {
            println!("{}", text(Key::RestartCancelTooLate, lang));
            1
        }
        _ => {
            eprintln!("{}", text(Key::RequestFailed, lang));
            1
        }
    }
}

/// 「已取消」那一句，点名已经被请去停下或写交接的会话。
fn cancelled_line(
    told: &[u32],
    names: &std::collections::HashMap<u32, String>,
    lang: Lang,
) -> String {
    let who: Vec<String> = told
        .iter()
        .map(|id| match names.get(id) {
            Some(n) if !n.trim().is_empty() => n.trim().to_string(),
            _ => crate::i18n::msg::session_number(lang, *id),
        })
        .collect();
    crate::i18n::msg::restart_cancelled_told(lang, &who)
}

/// 新后台最多等多久：小进程自己最多等旧后台 10 秒（再加 2 秒硬杀），等新
/// 后台应答 30 秒（`client::NEW_DAEMON_HELLO_WAIT`）。新后台一起来就应答，
/// 会话在它后台慢慢接回，所以这个数跟会话多少无关。
const NEW_DAEMON_WAIT: std::time::Duration = std::time::Duration::from_secs(45);
/// 等新后台时多久问一次。每问一次要连两回 socket，不用问得太勤。
const SWAP_POLL: std::time::Duration = std::time::Duration::from_millis(250);
/// 后台连着几次答不上话（又确认它还活着），就不再干等。
const MAX_SILENT_POLLS: u32 = 3;

/// 等会话停下那一段是怎么结束的。
#[derive(Debug, PartialEq, Eq)]
enum DrainEnd {
    /// 后台已经交给小进程（或者已经换掉了），该等新后台了。
    Swapping,
    /// 用户按了 Ctrl+C，后台已经回到正常。
    Cancelled,
    /// 没进行下去，话已经说过了。
    Failed,
}

/// 等会话停下那一段的本体：发 `Drain`，每隔 `tick` 续一次约、印进度，
/// `cancel` 被置上就发 `DrainCancel`。跟 socket、信号、真时钟都无关，
/// 所以能拿假的后台测。
///
/// `old_gone`：能确认旧后台已经退出时为 `true`。认不出 pid 的平台上传
/// 「恒为 `true`」——连不上的时候也只能当它换掉了。
///
/// `quiet`（`--now`）：不印进度——什么都不等，「还在等 N 个会话，剩 0 秒」
/// 只会让人以为它在等。
#[allow(clippy::too_many_arguments)]
fn drain_loop<W: std::io::Write>(
    call: &mut dyn FnMut(Request) -> Result<Response>,
    drain: Request,
    cancel: &std::sync::atomic::AtomicBool,
    old_gone: &dyn Fn() -> bool,
    tick: std::time::Duration,
    out: &mut ProgressOut<W>,
    names: &std::collections::HashMap<u32, String>,
    lang: Lang,
    quiet: bool,
) -> DrainEnd {
    use std::sync::atomic::Ordering;

    let mut resp = call(drain);
    let mut silent = 0;
    loop {
        match resp {
            Ok(Response::DrainProgress { done: true, .. }) => return DrainEnd::Swapping,
            Ok(Response::DrainProgress {
                progress,
                active: true,
                ..
            }) => {
                silent = 0;
                if !quiet {
                    out.show(&progress, names, lang);
                }
            }
            // 不在排空了，却不是我们取消的：要么旧后台已经换掉（错过了
            // `done` 那一下，答话的是新后台），要么后台自己撤了（租约过期、
            // 小进程起不来）。
            Ok(Response::DrainProgress { active: false, .. }) => {
                if old_gone() {
                    return DrainEnd::Swapping;
                }
                out.finish();
                eprintln!("{}", text(Key::RestartDrainAborted, lang));
                return DrainEnd::Failed;
            }
            Ok(Response::Error(ref e)) => {
                out.finish();
                eprintln!("{}", crate::i18n::msg::error(lang, e));
                return DrainEnd::Failed;
            }
            Ok(other) => {
                out.finish();
                eprintln!("守护进程答非所问：{other:?}");
                return DrainEnd::Failed;
            }
            Err(_) => {
                // 连不上 / 答不上：后台多半已经退出去换新的了。
                if old_gone() {
                    return DrainEnd::Swapping;
                }
                silent += 1;
                if silent >= MAX_SILENT_POLLS {
                    out.finish();
                    eprintln!("{}", text(Key::RestartDrainAborted, lang));
                    return DrainEnd::Failed;
                }
            }
        }

        // 按拍问一次，但 Ctrl+C 要立刻有反应，所以切成小段睡。
        let slice = tick / 10;
        for _ in 0..10 {
            if cancel.load(Ordering::SeqCst) {
                break;
            }
            std::thread::sleep(slice);
        }
        if cancel.swap(false, Ordering::SeqCst) {
            match call(Request::DrainCancel) {
                Ok(Response::DrainCancelled { told }) => {
                    out.finish();
                    println!("{}", cancelled_line(&told, names, lang));
                    return DrainEnd::Cancelled;
                }
                // 已经开始落盘，取消不了：说一声，接着等它换完。
                Ok(r @ Response::DrainProgress { .. }) => {
                    out.finish();
                    println!("{}", text(Key::RestartCancelTooLate, lang));
                    resp = Ok(r);
                }
                other => resp = other,
            }
            continue;
        }
        resp = call(Request::DrainStatus { renew: true });
    }
}

/// 平稳重启的后半截：等会话停下（`drain_loop`），然后等新后台起来。
/// 返回退出码。
fn drain_and_swap(
    mut c: Client,
    sock: &Path,
    lang: Lang,
    drain: Request,
    names: &std::collections::HashMap<u32, String>,
    quiet: bool,
) -> i32 {
    // 认出「答话的已经是新后台了」：旧后台在退出前还会留两秒，那时它答
    // `Hello` 的协议号也对得上。认法见 `OldDaemon::gone`。
    let old = OldDaemon {
        pid: c.peer_pid(),
        instance: instance_of(&mut c),
    };
    let old_gone = || old.gone(sock);
    let ctrl_c = crate::sys::signal::catch_ctrl_c();
    let tty = std::io::IsTerminal::is_terminal(&std::io::stdout());
    let mut out = ProgressOut::new(std::io::stdout(), tty);

    let end = drain_loop(
        &mut |req| c.call(req),
        drain,
        ctrl_c,
        &old_gone,
        std::time::Duration::from_secs(1),
        &mut out,
        names,
        lang,
        quiet,
    );
    out.finish();
    match end {
        DrainEnd::Cancelled => return 0,
        DrainEnd::Failed => return 1,
        DrainEnd::Swapping => {}
    }
    drop(c);
    println!("{}", text(Key::RestartSwapping, lang));
    // 这时候已经取消不了：按 Ctrl+C 说一声（只说一次），接着等。
    let mut told_too_late = false;
    let up = crate::client::wait_up_to_every(NEW_DAEMON_WAIT, SWAP_POLL, || {
        if ctrl_c.swap(false, std::sync::atomic::Ordering::SeqCst) && !told_too_late {
            told_too_late = true;
            println!("{}", text(Key::RestartCancelTooLate, lang));
        }
        old_gone()
            && Client::connect(sock)
                .ok()
                .and_then(|mut c| c.protocol())
                .is_some_and(|v| v == crate::proto::PROTOCOL_VERSION)
    });
    if up {
        println!("{}", text(Key::RestartDone, lang));
        0
    } else {
        eprintln!("{}", text(Key::RestartNewDaemonNotUp, lang));
        1
    }
}

/// 后台这次开机的编号（`Request::Instance`）。答不上就是 `None`。
fn instance_of(c: &mut Client) -> Option<u64> {
    match c.call(Request::Instance) {
        Ok(Response::Instance { id }) => Some(id),
        _ => None,
    }
}

/// 要被换掉的那个旧后台。
struct OldDaemon {
    pid: Option<u32>,
    instance: Option<u64>,
}

impl OldDaemon {
    /// 旧后台走了没有。
    ///
    /// - 认得出 pid：进程没了，或者 socket 那头已经换成了别的 pid（旧进程可能
    ///   还没被回收，探活会一直说它在）。
    /// - 认不出 pid（有的平台问不到）：只认「答话的那个开机编号变了」。以前
    ///   这里一律当「已经走了」，旧后台退出前那两秒还在答 `Hello`，CLI 就会
    ///   抢先说「已重启」。
    /// - 两样都认不出：只能当它走了。
    fn gone(&self, sock: &Path) -> bool {
        if let Some(p) = self.pid {
            return !crate::sys::proc::alive(p)
                || Client::connect(sock)
                    .ok()
                    .and_then(|c| c.peer_pid())
                    .is_some_and(|now| now != p);
        }
        let Some(old) = self.instance else {
            return true;
        };
        Client::connect(sock)
            .ok()
            .and_then(|mut c| instance_of(&mut c))
            .is_some_and(|now| now != old)
    }
}

/// `dct prune`：把已经停掉的会话从名册上抹掉。
///
/// 不接参数、也没有 `--all`：这条命令本来就只对「已经停了的」下手，
/// 而那批东西不可能被误伤——它们已经不跑了。
pub fn run_prune(sock: &Path, lang: Lang) -> Result<()> {
    let Some(mut c) = connect(sock) else {
        println!("{}", text(Key::NoDaemonRunning, lang));
        return Ok(());
    };
    match c.call(Request::Prune)? {
        // 一个都没清跟清了几个是两句话：印「清掉 0 个」会让人以为
        // 命令没生效，而事实是本来就没有可清的。
        Response::Pruned(0) => println!("{}", text(Key::NothingToPrune, lang)),
        Response::Pruned(n) => println!("{}", crate::i18n::msg::pruned(lang, n)),
        other => anyhow::bail!("守护进程答非所问：{other:?}"),
    }
    Ok(())
}

/// 一个 provider 只能拿到**它自己厂商**的 OAuth，绝不能拿别家的。
///
/// CRITICAL（见 review）：这里曾经把 kimi / glm / deepseek / qwen-api 也映射
/// 到 `read_claude_oauth()`，而 `send_real`（`src/llm/http.rs`）会把凭据
/// 塞进 `Authorization: Bearer` 头直接打给这些 profile 自己的 `[api].base_url`
/// （api.moonshot.cn / open.bigmodel.cn / api.deepseek.com /
/// dashscope.aliyuncs.com）——等于把用户的 Anthropic 登录态发给了四家
/// 跟 Anthropic 毫无关系的第三方服务器。claude 本身又没有 `[api]` 块
/// （它走官方端点，靠 CLI 自己登录），所以那个分支唯一能真正走到的效果
/// 就是把 token 发给别家。
///
/// 规则钉死：**一个 CLI 的 OAuth 只能给它自己的端点用。** kimi/glm/
/// deepseek/qwen-api 跟用户没有任何 OAuth 关系，只能走用户自己填的 key
/// （`resolve::resolve` 里 key 优先于 OAuth 那条顺序保证了这一点）。
/// 不要再把它们加回 claude 或 codex 的分支。
///
/// **按名字挑只是第一道关。** 名字是用户可以手写的（
/// `~/.dct/profiles/claude.toml` 里塞一个 `[api]`、设置文件里写一行
/// `base_url`），所以每份凭据都带着**出处**（`BorrowedFrom`）一起返回，
/// 由 `resolve::select_credential` 拿它去比对**目的地主机**——那才是凭据
/// 真正会去的地方。两道关一起才关得住这一类问题。
///
/// `claude`/`codex` 两个闭包注入是为了测试不用碰真实 Keychain / `auth.json`。
fn oauth_lookup(
    name: &str,
    claude: &dyn Fn() -> Option<crate::llm::creds::Borrowed>,
    codex: &dyn Fn() -> Option<crate::llm::creds::Borrowed>,
) -> Option<crate::llm::creds::Borrowed> {
    match name {
        "claude" => claude(),
        "codex" => codex(),
        _ => None,
    }
}

/// `dct llm check`：把配置里那条 LLM 连接真的跑一次。
///
/// 这条命令**就是**「配置写完还要真打端点验过」那条验收标准的载体。
///
/// `lang` 跟 `ps`/`stop`/`prune` 同一条路（`main::cli_lang()`）：这条命令印的
/// 也是给人看的话，跟界面说两种语言会很怪。
pub struct LoadedLlm {
    pub backend: std::sync::Arc<dyn crate::llm::Backend>,
    pub model: String,
    /// `[llm].provider` 没有默认值（见 `config.rs`）；能走到 `Ok` 说明写了，
    /// 但留成 `Option` 跟配置同形，不在这里替谁补一个。
    pub provider: Option<String>,
    pub http: bool,
}

pub enum LoadLlmError {
    /// 没写 `[llm]`：正常状态。带着真正读的那个配置文件路径。
    NotEnabled(std::path::PathBuf),
    Problem {
        error: crate::llm::resolve::ResolveError,
        /// 没写 provider 时是 `None`，`error` 就是 `NoProvider`。
        provider: Option<String>,
        http: bool,
    },
}

/// Claude Code 的无界面后端（本机登录态，不用密钥）。用户自定义的 `claude` profile 优先。
/// 没有 `[headless]` 就是 `None`。
pub fn load_claude_backend() -> Option<std::sync::Arc<dyn crate::llm::Backend>> {
    let socket = crate::proto::socket_path();
    let (custom, _) = crate::profile::all_profiles(&crate::profile::profiles_dir_for_socket(&socket));
    let p = custom.into_iter().find(|p| p.name == "claude").or_else(|| crate::profile::Profile::builtin("claude"))?;
    let h = p.headless?;
    Some(std::sync::Arc::new(crate::llm::cli::CliBackend::new(h.command, Default::default()).with_image_args(h.image_args)))
}

/// 读配置、建连接。`llm check` 和 `game play --ask-model` 共用；这里不打印任何东西。
pub fn load_llm_backend() -> Result<LoadedLlm, LoadLlmError> {
    let socket = crate::proto::socket_path();
    let config_path = crate::config::config_path_for_socket(&socket);
    let cfg = crate::config::Config::load(&config_path);
    let secrets =
        crate::secrets::SecretStore::load(&crate::secrets::secrets_path_for_socket(&socket));
    let profiles_dir = crate::profile::profiles_dir_for_socket(&socket);
    let (custom, _) = crate::profile::all_profiles(&profiles_dir);
    let lookup = |n: &str| {
        custom
            .iter()
            .find(|p| p.name == n)
            .cloned()
            .or_else(|| crate::profile::Profile::builtin(n))
    };
    let oauth = |n: &str| {
        use crate::llm::creds::{BorrowedFrom, Credential};
        oauth_lookup(
            n,
            &|| {
                crate::llm::creds::read_claude_oauth()
                    .map(|t| (BorrowedFrom::ClaudeCli, Credential::Bearer(t)))
            },
            &|| crate::llm::creds::read_codex_auth().map(|c| (BorrowedFrom::CodexCli, c)),
        )
    };

    // 没写 `[llm]` 就是没开——这是绝大多数用户的正常状态，不是「配置不对」。
    // 见 `config.rs` 头注释：出错解释会把终端里的原始内容送给模型，必须是
    // 用户自己主动写下 `[llm]` 才算数，这里不能替他去猜一份默认配置来验。
    let Some(llm) = &cfg.llm else {
        return Err(LoadLlmError::NotEnabled(config_path));
    };
    let http = llm.transport == crate::config::Transport::Http;
    match crate::llm::resolve::resolve(llm, &lookup, &secrets, &oauth) {
        Ok(backend) => Ok(LoadedLlm {
            backend,
            model: llm.model.clone().or_else(|| llm.provider.clone()).unwrap_or_default(),
            provider: llm.provider.clone(),
            http,
        }),
        Err(error) => Err(LoadLlmError::Problem { error, provider: llm.provider.clone(), http }),
    }
}

pub fn llm_check(lang: Lang) -> i32 {
    let loaded = match load_llm_backend() {
        Ok(l) => l,
        Err(LoadLlmError::NotEnabled(config_path)) => {
            // 路径是真的从 socket 推出来的那一个，不是一句「设置文件」——
            // 零编程经验的用户没法对「设置文件」这四个字采取任何行动。
            println!("{}", crate::i18n::msg::llm_not_enabled(lang, &config_path));
            return 1;
        }
        Err(LoadLlmError::Problem { error, provider, http }) => {
            // 没写 provider 就没有「用的是谁」可说：直接落到下面 NoProvider 的提示。
            if let Some(provider) = &provider {
                println!("{}", crate::i18n::msg::llm_using(lang, provider, http));
            }
            println!(
                "{}",
                crate::i18n::msg::llm_cannot_connect(lang, &crate::i18n::msg::llm_problem(lang, &error))
            );
            return 1;
        }
    };
    if let Some(provider) = &loaded.provider {
        println!("{}", crate::i18n::msg::llm_using(lang, provider, loaded.http));
    }
    let backend = loaded.backend;

    let p = crate::llm::Prompt {
        system: "你是一个只回答一个词的助手。".into(),
        user: "回答「好」这一个字，不要别的。".into(),
        max_tokens: 16,
        image_png_base64: None, image_mime: None,
    };
    match crate::llm::complete_with_timeout(backend, p, std::time::Duration::from_secs(60)) {
        Ok(answer) => {
            println!("{}", crate::i18n::msg::llm_works(lang, &answer));
            0
        }
        Err(e) => {
            println!("{}", crate::i18n::msg::llm_call_failed(lang, e));
            1
        }
    }
}

/// 把下载进度印在终端上。**百分比压在同一行**：这条命令是在一个 PTY
/// 会话里跑给学生看的，一行一个百分比会把几十屏刷过去，而他真正要看的
/// 是这一行之前和之后的那两句话。
#[derive(Default)]
struct TermProgress {
    /// 上一次印出去的百分比。
    ///
    /// 不记这个的话，每收一块（64 KB）就印一次——50 MB 就是八百多次。
    /// 在终端里靠 `\r` 盖掉还看得过去，但这条命令的输出会被重定向
    /// （日志、抓屏工具、`dct install claude > out.txt`），那时候 `\r`
    /// 不再是「回到行首」，八百个百分比会原样堆成几十 KB。只在整数
    /// 百分比真的变了的时候印，上限一百次。
    last: std::cell::Cell<u64>,
}

impl crate::runtime::Progress for TermProgress {
    fn line(&self, text: &str) {
        println!("{text}");
        let _ = std::io::Write::flush(&mut std::io::stdout());
    }

    fn percent(&self, done: u64, total: Option<u64>) {
        // 对面没给 Content-Length 时不要编一个百分比出来，改报已下多少。
        // 编一个假的进度条比承认不知道更糟——那条永远走不到头的进度条
        // 会让人一直等下去。
        let (step, unit) = match total {
            Some(t) if t > 0 => (done * 100 / t, "%"),
            // 对面没给 Content-Length 时按 MB 报，每涨一 MB 说一次。
            _ => (done / (1024 * 1024), " MB"),
        };
        if step == self.last.get() {
            return;
        }
        self.last.set(step);
        print!("\r  {step}{unit}   ");
        let _ = std::io::Write::flush(&mut std::io::stdout());
    }

    fn done(&self) {
        println!();
    }
}

/// 把 `FetchError` 翻成一句给人看的话。
///
/// 网络类的失败后面补一句镜像提示：那是这类失败里唯一一条学生自己走得通
/// 的路，而它需要两个他不可能猜到的地址。校验和对不上和磁盘写不进不补，
/// 换镜像对那两种情况没有帮助，多印一段只会让人往错的方向使劲。
/// `dct install git`：把那份便携 git 装到能用为止。
///
/// 跟 `run_install` 装 agent 那条路一样，**最后真的再查一遍**：
/// 「解压说成功了」和「敲得出 git 了」不是同一件事。
fn run_install_git(runtime: &std::path::Path, lang: Lang) -> i32 {
    // 先把自带的运行时挂上再问「装没装」——顺序反了的话，上一次装好的
    // 那份 git 会被报成没装，它就在 `~/.dct/runtime/git` 里。
    crate::runtime::activate(runtime);

    if crate::git::available() {
        println!("{}", crate::i18n::msg::git_already_installed(lang));
        return 0;
    }

    if let Err(e) = crate::runtime::ensure_git(runtime, lang, &TermProgress::default()) {
        eprintln!("{}", git_fetch_problem(lang, &e));
        return 1;
    }

    if crate::git::available() {
        println!("{}", crate::i18n::msg::git_ready(lang));
        0
    } else {
        // 装完了却还是跑不起来。极少见，但不能报成成功——那会让下一步
        // 失败在一句跟原因对不上的话上。
        eprintln!(
            "{}",
            crate::i18n::msg::install_finished_but_missing(lang, "git")
        );
        1
    }
}

/// 同 `fetch_problem`，但「这个平台没有现成的包」那一支说的是 git 的事。
///
/// 不复用那一支：它印的是「自己装一份 Node」，而走到这里的用户缺的是
/// git，照着那句话做解决不了他的问题。
fn git_fetch_problem(lang: Lang, e: &crate::runtime::FetchError) -> String {
    use crate::runtime::FetchError as F;
    match e {
        F::NoAssetForPlatform => crate::i18n::msg::git_missing_install_it_yourself(lang),
        // 下不到时给的镜像变量也得是 git 那个，不是 Node 那两个。
        F::Unreachable { url } => format!(
            "{}\n\n{}",
            crate::i18n::msg::download_unreachable(lang, url),
            crate::i18n::msg::git_mirror_hint(lang)
        ),
        other => fetch_problem(lang, other),
    }
}

fn fetch_problem(lang: Lang, e: &crate::runtime::FetchError) -> String {
    use crate::runtime::FetchError as F;
    let hint = || {
        crate::i18n::msg::mirror_hint(
            lang,
            crate::runtime::CN_NODE_BASE,
            crate::runtime::CN_NPM_REGISTRY,
        )
    };
    match e {
        F::Unreachable { url } => format!(
            "{}

{}",
            crate::i18n::msg::download_unreachable(lang, url),
            hint()
        ),
        F::Corrupt => crate::i18n::msg::download_corrupt(lang),
        F::NoAssetForPlatform => crate::i18n::msg::no_node_for_platform(lang),
        F::CannotUnpack => crate::i18n::msg::cannot_unpack(lang),
        F::CannotWrite => crate::i18n::msg::cannot_write_runtime(lang, "~/.dct"),
    }
}

/// npm 该去哪个仓库拿包。国内课堂设 `DCT_NPM_REGISTRY`，别处不设就是官方。
///
/// 跟 `DCT_NODE_BASE` 分成两个变量而不是一个「中国模式」开关：这两件事
/// 会分别失效（镜像站可能只镜像了其中一样），而一个开关同时管两样的话，
/// 出问题时没法只换一半。
fn npm_registry() -> Option<String> {
    std::env::var("DCT_NPM_REGISTRY")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// `dct install <agent>`：把一个 agent 装到能用为止。
///
/// **这条命令存在的理由，是把「学生看到的第一句英文报错」换掉。** 在它
/// 之前，选中一个没装的 agent 会在一个 shell 会话里跑 `npm i -g …`，
/// 而一台只装了 dct 的电脑上没有 npm，于是学生得到的是
/// 「npm 不是内部或外部命令」——一句操作系统的原话，既不说缺什么，
/// 也不说下一步该干嘛。
///
/// 现在这一行由 dct 自己走完：缺运行时就先下一份自带的，再装 agent，
/// **最后真的再查一遍那个命令是不是找得到了**。最后这一步不能省：
/// 「npm 说成功了」和「敲得出这个命令了」不是同一件事——npm 装到别的
/// prefix 去、或者包本身没带 bin，都会长成「成功但没有」。
pub fn run_install(name: &str, lang: Lang) -> i32 {
    let socket = crate::proto::socket_path();
    let runtime = crate::runtime::runtime_dir_for_socket(&socket);

    // `dct install git` 走的是另一条路：git 不是 agent，没有 profile，
    // 也不经过 npm。放在这里而不是另开一个子命令，是因为用户要问的问题
    // 是同一个——「帮我把缺的那样东西装上」——而多一个子命令就多一个
    // 得先知道它存在才用得上的东西。
    if name == "git" {
        return run_install_git(&runtime, lang);
    }

    let profiles_dir = crate::profile::profiles_dir_for_socket(&socket);
    let (custom, _) = crate::profile::all_profiles(&profiles_dir);

    let Some(p) = custom
        .iter()
        .find(|p| p.name == name)
        .cloned()
        .or_else(|| crate::profile::Profile::builtin(name))
    else {
        eprintln!("{}", crate::i18n::msg::unknown_agent(lang, name));
        return 2;
    };

    // 先把自带的运行时挂上，再问任何「装没装」的问题。顺序反了的话，
    // 上一次装好的 agent 会被报成没装——它就在自带运行时那个目录里。
    crate::runtime::activate(&runtime);

    let label = p.display_label(lang);
    let Some(cmd0) = p.command.first().cloned() else {
        eprintln!("{}", crate::i18n::msg::agent_has_no_installer(lang, &label));
        return 1;
    };

    if crate::profile::command_exists(&cmd0) {
        println!(
            "{}",
            crate::i18n::msg::agent_already_installed(lang, &label)
        );
        return 0;
    }

    let Some(spec) = p.install.clone() else {
        eprintln!("{}", crate::i18n::msg::agent_has_no_installer(lang, &label));
        return 1;
    };

    let mut argv = spec.command.clone();
    if argv.is_empty() {
        eprintln!("{}", crate::i18n::msg::agent_has_no_installer(lang, &label));
        return 1;
    }

    // 只有 npm 那条路要运行时。将来有人写一个 `[install]` 跑别的东西
    // （brew、pip、winget），不该被拖去下一份 Node。
    let uses_npm = argv[0] == "npm" || argv[0] == "npx";
    if uses_npm && !crate::profile::command_exists("npm") {
        if let Err(e) = crate::runtime::ensure_node(&runtime, lang, &TermProgress::default()) {
            eprintln!("{}", fetch_problem(lang, &e));
            return 1;
        }
        println!("{}", crate::i18n::msg::node_ready(lang));
    }

    if uses_npm {
        if let Some(reg) = npm_registry() {
            argv.push("--registry".into());
            argv.push(reg);
        }
    }

    println!("{}", crate::i18n::msg::installing_agent(lang, &label));

    // Windows 上 npm 装出来的是 `.cmd`，而 CreateProcess 只启动真正的
    // 可执行映像——`launch_argv` 就是为这件事存在的（见 `sys::shell`）。
    let argv = crate::sys::shell::launch_argv(&argv);
    let ran = std::process::Command::new(&argv[0])
        .args(&argv[1..])
        .status();

    match ran {
        Ok(st) if st.success() => {}
        _ => {
            eprintln!("{}", crate::i18n::msg::install_failed(lang, &label));
            return 1;
        }
    }

    // 装完再查一遍。见函数头注释：这一步是这条命令跟直接敲 npm 的全部差别。
    if crate::profile::command_exists(&cmd0) {
        println!("{}", crate::i18n::msg::install_succeeded(lang, &label));
        0
    } else {
        eprintln!(
            "{}",
            crate::i18n::msg::install_finished_but_missing(lang, &cmd0)
        );
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    /// `dct restart` 的参数：`-y` / `--now` / `--wait <分钟>` / `--nudge-wait <分钟>`，
    /// 别的一律用法错误。
    ///
    /// 钉死「不认识的参数不等于没参数」：`dct restart --all` 要是被当成裸
    /// `dct restart` 跑，用户以为自己限定了范围，实际连所有会话一起换掉。
    #[test]
    fn parse_restart_args_reads_flags_and_minutes() {
        let lang = Lang::Zh;
        let run = |ask, now, wait_s, nudge_wait_s| Restart::Run {
            ask,
            now,
            wait_s,
            nudge_wait_s,
        };
        assert_eq!(
            parse_restart_args(&args(&[]), lang),
            run(true, false, 900, 180)
        );
        assert_eq!(
            parse_restart_args(&args(&["-y"]), lang),
            run(false, false, 900, 180)
        );
        assert_eq!(
            parse_restart_args(&args(&["--yes"]), lang),
            run(false, false, 900, 180)
        );
        assert_eq!(
            parse_restart_args(&args(&["-y", "--wait", "5"]), lang),
            run(false, false, 300, 180)
        );
        assert_eq!(
            parse_restart_args(&args(&["--nudge-wait", "1", "--wait", "0"]), lang),
            run(true, false, 0, 60)
        );
        // `--now` 不等：两段等待一律归零，跟写在它前后的 `--wait` 无关。
        assert_eq!(
            parse_restart_args(&args(&["--now"]), lang),
            run(true, true, 0, 0)
        );
        assert_eq!(
            parse_restart_args(&args(&["--wait", "5", "--now", "-y"]), lang),
            run(false, true, 0, 0)
        );
        for bad in [
            &["--wait", "abc"][..],
            &["--wait"],
            &["--nudge-wait", "-1"],
            &["--wait", "99999999999999999999"],
            &["--all"],
            &["3"],
            // `-y` 混着不认识的参数也是用法错误：不许因为看见了 `-y` 就把
            // 后面那个看不懂的东西忽略掉。
            &["-y", "--all"],
        ] {
            assert!(
                matches!(parse_restart_args(&args(bad), lang), Restart::Usage(_)),
                "{bad:?} 应该是用法错误"
            );
        }
    }

    /// 进度那一行：名字从 `List` 里取，取不到用编号；时间写成「几分几秒」。
    #[test]
    fn progress_line_names_sessions_and_time() {
        use crate::drain::Progress;
        use std::collections::HashMap;
        let names = HashMap::from([(2, "dc-octo".to_string())]);
        let p = Progress {
            waiting: vec![2, 9],
            remaining_s: 552,
            nudged: false,
        };
        assert_eq!(
            progress_line(&p, &names, Lang::Zh),
            "还在等 2 个会话（dc-octo、9 号），剩 9 分 12 秒"
        );
        assert_eq!(
            progress_line(&p, &names, Lang::En),
            "Waiting for 2 sessions (dc-octo, #9), 9m 12s left"
        );
        let nudged = Progress {
            waiting: vec![9],
            remaining_s: 160,
            nudged: true,
        };
        assert_eq!(
            progress_line(&nudged, &names, Lang::Zh),
            "还在等 1 个会话（9 号），已请它们停下，最多再等 2 分 40 秒"
        );
        let short = Progress {
            waiting: vec![2],
            remaining_s: 40,
            nudged: false,
        };
        assert_eq!(
            progress_line(&short, &names, Lang::Zh),
            "还在等 1 个会话（dc-octo），剩 40 秒"
        );
        // 收尾那一段：没有要等的了，但还没换完。
        let finishing = Progress {
            waiting: vec![],
            remaining_s: 0,
            nudged: false,
        };
        assert_eq!(
            progress_line(&finishing, &names, Lang::Zh),
            text(Key::RestartDrainFinishing, Lang::Zh)
        );
    }

    /// 后台老到不认识 `Drain`（协议 < 25，或者连 `Hello` 都答不上）就走原来
    /// 那条直接重启的路——给它发 `Drain` 只会换来一句解析失败。
    #[test]
    fn old_daemon_falls_back_to_plain_restart() {
        assert_eq!(plan_for(None), Plan::Plain);
        assert_eq!(plan_for(Some(1)), Plan::Plain);
        assert_eq!(plan_for(Some(24)), Plan::Plain);
        assert_eq!(plan_for(Some(25)), Plan::Graceful);
        assert_eq!(
            plan_for(Some(crate::proto::PROTOCOL_VERSION)),
            Plan::Graceful
        );
    }

    /// 敲命令的那个会话：`DCT_SESSION_ID` 认得出就带上，认不出就当不在会话里。
    #[test]
    fn initiator_comes_from_the_session_env() {
        assert_eq!(initiator_from(Some("7".into())), Some(7));
        assert_eq!(initiator_from(Some(" 12 ".into())), Some(12));
        assert_eq!(initiator_from(Some("abc".into())), None);
        assert_eq!(initiator_from(None), None);
    }

    /// 不是终端（管道、日志）时不能用 `\r` 刷同一行：那只会变成一堆粘在一起
    /// 的字。只在要等的会话或阶段变了时才另起一行——秒数每秒都在变，按
    /// 字面比较的话日志里会一秒一行。
    #[test]
    fn progress_out_without_a_terminal_prints_a_line_only_on_change() {
        use crate::drain::Progress;
        use std::collections::HashMap;
        let names = HashMap::new();
        let mut out = ProgressOut::new(Vec::new(), false);
        let p = |waiting: Vec<u32>, remaining_s, nudged| Progress {
            waiting,
            remaining_s,
            nudged,
        };
        out.show(&p(vec![1, 2], 100, false), &names, Lang::Zh);
        out.show(&p(vec![1, 2], 99, false), &names, Lang::Zh);
        out.show(&p(vec![2], 98, false), &names, Lang::Zh);
        out.show(&p(vec![2], 60, true), &names, Lang::Zh);
        out.finish();
        let s = String::from_utf8(out.into_inner()).unwrap();
        assert_eq!(
            s,
            "还在等 2 个会话（1 号、2 号），剩 1 分 40 秒\n\
             还在等 1 个会话（2 号），剩 1 分 38 秒\n\
             还在等 1 个会话（2 号），已请它们停下，最多再等 1 分钟\n"
        );
    }

    /// 终端上同一行原地刷新；收尾时补一个换行，后面的话不会接在进度后头。
    #[test]
    fn progress_out_on_a_terminal_rewrites_one_line() {
        use crate::drain::Progress;
        use std::collections::HashMap;
        let names = HashMap::new();
        let mut out = ProgressOut::new(Vec::new(), true);
        let p = |remaining_s| Progress {
            waiting: vec![3],
            remaining_s,
            nudged: false,
        };
        out.show(&p(5), &names, Lang::Zh);
        out.show(&p(4), &names, Lang::Zh);
        out.finish();
        out.finish();
        let s = String::from_utf8(out.into_inner()).unwrap();
        assert_eq!(s.matches('\r').count(), 2, "{s:?}");
        assert!(s.ends_with("剩 4 秒\n"), "{s:?}");
        assert_eq!(s.matches('\n').count(), 1, "finish 两次只该换一次行：{s:?}");
    }

    /// 假后台：按顺序吐 `replies`，记下收到的请求名。
    fn run_drain_loop(
        replies: Vec<Result<Response>>,
        cancel_before: &[usize],
        old_gone: bool,
    ) -> (DrainEnd, Vec<String>, String) {
        use std::sync::atomic::{AtomicBool, Ordering};
        let cancel = AtomicBool::new(false);
        let mut replies = replies.into_iter();
        let mut seen: Vec<String> = Vec::new();
        let mut out = ProgressOut::new(Vec::new(), false);
        let names = std::collections::HashMap::from([(2, "dc-octo".to_string())]);
        let end = {
            let mut call = |req: Request| {
                seen.push(
                    format!("{req:?}")
                        .split([' ', '{'])
                        .next()
                        .unwrap()
                        .to_string(),
                );
                // 第 n 个请求发出之后按下 Ctrl+C。
                if cancel_before.contains(&seen.len()) {
                    cancel.store(true, Ordering::SeqCst);
                }
                replies.next().expect("假后台没话可答了")
            };
            drain_loop(
                &mut call,
                Request::Drain {
                    wait_s: 900,
                    nudge_wait_s: 180,
                    initiator: Some(4),
                    now: false,
                    exe: None,
                },
                &cancel,
                &|| old_gone,
                std::time::Duration::from_millis(10),
                &mut out,
                &names,
                Lang::Zh,
                false,
            )
        };
        out.finish();
        (end, seen, String::from_utf8(out.into_inner()).unwrap())
    }

    fn progress(waiting: Vec<u32>, done: bool, active: bool) -> Result<Response> {
        Ok(Response::DrainProgress {
            progress: crate::drain::Progress {
                waiting,
                remaining_s: 60,
                nudged: false,
            },
            done,
            active,
        })
    }

    /// 正常走完：每拍续一次约，进度印出来，`done` 之后去等新后台。
    #[test]
    fn drain_loop_renews_until_done() {
        let (end, seen, out) = run_drain_loop(
            vec![
                progress(vec![2], false, true),
                progress(vec![], false, true),
                progress(vec![], true, true),
            ],
            &[],
            false,
        );
        assert_eq!(end, DrainEnd::Swapping);
        assert_eq!(seen, ["Drain", "DrainStatus", "DrainStatus"]);
        assert_eq!(
            out,
            "还在等 1 个会话（dc-octo），剩 1 分钟\n会话都停好了，正在记下各会话的状态……\n"
        );
    }

    /// Ctrl+C：发 `DrainCancel`，后台答「取消了」就收手。
    #[test]
    fn drain_loop_ctrl_c_cancels() {
        let (end, seen, _) = run_drain_loop(
            vec![
                progress(vec![2], false, true),
                Ok(Response::DrainCancelled { told: vec![2] }),
            ],
            &[1],
            false,
        );
        assert_eq!(end, DrainEnd::Cancelled);
        assert_eq!(seen, ["Drain", "DrainCancel"]);
    }

    /// M1：取消时点名已经被请去停下或写交接的会话——它们正停在那儿等，
    /// dct 会告诉它们接着做。
    #[test]
    fn the_cancel_line_names_sessions_that_were_already_asked() {
        let names = std::collections::HashMap::from([(2, "dc-octo".to_string())]);
        let line = cancelled_line(&[2, 5], &names, Lang::Zh);
        assert!(line.contains("dc-octo") && line.contains("5 号"), "{line}");
        assert_eq!(
            cancelled_line(&[], &names, Lang::Zh),
            text(Key::RestartDrainCancelled, Lang::Zh)
        );
    }

    /// `--now`：什么都不等，不印「还在等 N 个会话，剩 0 秒」。
    #[test]
    fn drain_loop_quiet_prints_no_progress() {
        use std::sync::atomic::AtomicBool;
        let cancel = AtomicBool::new(false);
        let mut replies = vec![progress(vec![2], false, true), progress(vec![], true, true)].into_iter();
        let mut out = ProgressOut::new(Vec::new(), false);
        let end = drain_loop(
            &mut |_req| replies.next().unwrap(),
            Request::DrainCancel,
            &cancel,
            &|| false,
            std::time::Duration::from_millis(10),
            &mut out,
            &std::collections::HashMap::new(),
            Lang::Zh,
            true,
        );
        assert_eq!(end, DrainEnd::Swapping);
        assert_eq!(String::from_utf8(out.into_inner()).unwrap(), "");
    }

    /// M6：敲 `dct restart` 的会话，profile 声明不了按 id 接回，就提醒它先写交接；
    /// 能按目录接回的（codex）说「不一定接得回」，什么都接不回的（opencode）说
    /// 「接不回来」。认不出的会话、能按 id 接回的 profile 都不吓人。
    #[test]
    fn initiator_resume_reads_the_profile_capability() {
        let home = tempfile::tempdir().unwrap();
        let sock = home.path().join("d.sock");
        let info = |id: u32, profile: &str| SessionInfo {
            id,
            profile: profile.into(),
            dir: "/x".into(),
            state: SessionState::Working,
            activity: String::new(),
            is_agent: true,
            tag: String::new(),
            last_active_ms: 0,
            machine: None,
        };
        let live = vec![info(3, "codex"), info(4, "claude"), info(5, "opencode")];
        assert_eq!(initiator_resume(&sock, &live, 3), InitiatorResume::Maybe);
        assert_eq!(initiator_resume(&sock, &live, 4), InitiatorResume::ById);
        assert_eq!(initiator_resume(&sock, &live, 5), InitiatorResume::Lost);
        assert_eq!(initiator_resume(&sock, &live, 9), InitiatorResume::ById);
    }

    /// 认不出旧后台 pid 的平台上，「旧后台走了」只认开机编号变了——以前
    /// 一律当「走了」，旧后台退出前那两秒还在答 `Hello`，CLI 抢先说「已重启」。
    #[test]
    #[cfg(unix)]
    fn without_a_pid_the_old_daemon_is_gone_only_when_the_instance_changes() {
        let home = tempfile::tempdir().unwrap();
        let sock = home.path().join("d.sock");
        let s = sock.clone();
        std::thread::spawn(move || {
            let _ = crate::daemon::run_with_manager(
                &s,
                std::sync::Arc::new(crate::session::SessionManager::new()),
            );
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut c = loop {
            if let Ok(c) = Client::connect(&sock) {
                break c;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(20));
        };
        let now = instance_of(&mut c).expect("新后台答得上开机编号");
        let same = OldDaemon {
            pid: None,
            instance: Some(now),
        };
        assert!(!same.gone(&sock), "还是同一个后台，不能当它走了");
        let other = OldDaemon {
            pid: None,
            instance: Some(now.wrapping_add(1)),
        };
        assert!(other.gone(&sock));
    }

    /// `--cancel` 只能单独用。
    #[test]
    fn parse_restart_cancel() {
        assert_eq!(
            parse_restart_args(&args(&["--cancel"]), Lang::Zh),
            Restart::Cancel
        );
        assert!(matches!(
            parse_restart_args(&args(&["--cancel", "-y"]), Lang::Zh),
            Restart::Usage(_)
        ));
    }

    /// 已经在落盘时按 Ctrl+C：后台回进度、不取消，接着等到 `done`。
    #[test]
    fn drain_loop_cancel_too_late_keeps_waiting() {
        let (end, seen, _) = run_drain_loop(
            vec![
                progress(vec![], false, true),
                progress(vec![], false, true),
                progress(vec![], true, true),
            ],
            &[1],
            false,
        );
        assert_eq!(end, DrainEnd::Swapping);
        assert_eq!(seen, ["Drain", "DrainCancel", "DrainStatus"]);
    }

    /// 后台说「没在排空」：旧后台还活着 = 被撤了；旧后台已经走了 = 错过了
    /// `done`，答话的是新后台，照样去等新后台。
    #[test]
    fn drain_loop_inactive_means_aborted_unless_the_old_daemon_is_gone() {
        let replies = || {
            vec![
                progress(vec![2], false, true),
                progress(vec![], false, false),
            ]
        };
        assert_eq!(run_drain_loop(replies(), &[], false).0, DrainEnd::Failed);
        assert_eq!(run_drain_loop(replies(), &[], true).0, DrainEnd::Swapping);
    }

    /// 连不上：旧后台已经走了就去等新的；还活着却连着答不上，就别干等。
    #[test]
    fn drain_loop_connection_loss() {
        let lost = || Err(anyhow::anyhow!("gone"));
        assert_eq!(
            run_drain_loop(vec![progress(vec![2], false, true), lost()], &[], true).0,
            DrainEnd::Swapping
        );
        let (end, seen, _) = run_drain_loop(
            vec![progress(vec![2], false, true), lost(), lost(), lost()],
            &[],
            false,
        );
        assert_eq!(end, DrainEnd::Failed);
        assert_eq!(seen.len(), 4);
    }

    /// CRITICAL fix pin: `oauth_lookup` 曾经把 kimi/glm/deepseek/qwen-api
    /// 也映射到 claude 的 OAuth，等于把用户的 Anthropic 登录态发给了四家
    /// 毫不相关的第三方服务器（见 `oauth_lookup` 上的注释）。这里钉死
    /// 只有 claude 拿得到 claude 自己的 token、codex 拿得到 codex 自己的
    /// token，其余名字一律 `None`——不管注入的 `claude`/`codex` 闭包
    /// 返回什么。两个闭包都是假的，测试不碰真实 Keychain / `auth.json`。
    #[test]
    fn oauth_lookup_never_offers_one_vendors_token_to_another() {
        use crate::llm::creds::{BorrowedFrom, Credential};

        let claude = || {
            Some((
                BorrowedFrom::ClaudeCli,
                Credential::Bearer("claude-token".into()),
            ))
        };
        let codex = || {
            Some((
                BorrowedFrom::CodexCli,
                Credential::Bearer("codex-token".into()),
            ))
        };

        assert_eq!(
            oauth_lookup("claude", &claude, &codex),
            Some((
                BorrowedFrom::ClaudeCli,
                Credential::Bearer("claude-token".into())
            ))
        );
        assert_eq!(
            oauth_lookup("codex", &claude, &codex),
            Some((
                BorrowedFrom::CodexCli,
                Credential::Bearer("codex-token".into())
            ))
        );
        for vendor in ["kimi", "glm", "deepseek", "qwen-api"] {
            assert_eq!(
                oauth_lookup(vendor, &claude, &codex),
                None,
                "{vendor} 没有自己的 OAuth 关系，不该拿到别家的凭据"
            );
        }
    }

    /// **不给参数不能等于全停。** `dct stop` 是最容易手滑敲出来的形式，
    /// 而停会话撤不回来——默认全停的话，用户想停一个会把所有 agent 停光。
    #[test]
    fn a_bare_stop_asks_what_to_stop_instead_of_stopping_everything() {
        match parse_target_args(&args(&[]), Lang::Zh, "stop") {
            Target::Usage(m) => assert!(!m.trim().is_empty(), "得说清该怎么用"),
            other => panic!("空参数必须是用法提示，实际 {other:?}"),
        }
    }

    /// `kill` 更凶（不给收尾时间），同一条规矩更要成立。
    #[test]
    fn a_bare_kill_asks_what_to_kill_instead_of_killing_everything() {
        match parse_target_args(&args(&[]), Lang::Zh, "kill") {
            Target::Usage(m) => assert!(!m.trim().is_empty(), "得说清该怎么用"),
            other => panic!("空参数必须是用法提示，实际 {other:?}"),
        }
    }

    /// 用户敲的是哪条命令，用法提示里就得印哪条。印着 `dct stop 3` 去回答
    /// 一个敲了 `dct kill` 的人，等于把他推去解一个他没问的问题。
    #[test]
    fn the_usage_hint_names_the_command_you_actually_typed() {
        for (cmd, other) in [("kill", "stop"), ("stop", "kill")] {
            for bad in [args(&[]), args(&["--all", "3"])] {
                match parse_target_args(&bad, Lang::Zh, cmd) {
                    Target::Usage(m) => {
                        assert!(m.contains(&format!("dct {cmd}")), "提示里该印 {cmd}：{m}");
                        assert!(!m.contains(&format!("dct {other}")), "不该印 {other}：{m}");
                    }
                    other => panic!("该是用法提示，实际 {other:?}"),
                }
            }
        }
    }

    #[test]
    fn ids_are_parsed_in_the_order_given() {
        assert_eq!(
            parse_target_args(&args(&["3", "4", "5"]), Lang::Zh, "stop"),
            Target::Ids(vec![3, 4, 5])
        );
    }

    #[test]
    fn all_means_all() {
        assert_eq!(
            parse_target_args(&args(&["--all"]), Lang::Zh, "stop"),
            Target::All
        );
    }

    /// `--all` 和具体 id 混着给，说明用户自己也没想清楚。猜一个的代价是
    /// 停掉了他没打算停的东西。
    #[test]
    fn all_mixed_with_ids_is_refused_rather_than_guessed() {
        match parse_target_args(&args(&["--all", "3"]), Lang::Zh, "stop") {
            Target::Usage(_) => {}
            other => panic!("混着给必须拒绝，实际 {other:?}"),
        }
    }

    #[test]
    fn kill_all_takes_no_ids() {
        match parse_target_args(&args(&["--all", "3"]), Lang::Zh, "kill") {
            Target::Usage(m) => assert!(m.contains("kill"), "{m}"),
            other => panic!("混着给必须拒绝，实际 {other:?}"),
        }
    }

    #[test]
    fn a_non_number_says_so_instead_of_being_skipped() {
        match parse_target_args(&args(&["claude"]), Lang::Zh, "stop") {
            Target::Usage(m) => assert!(m.contains("claude"), "得点名是哪个参数不对：{m}"),
            other => panic!("非数字必须报错，实际 {other:?}"),
        }
    }

    fn s(id: u32, state: SessionState, activity: &str) -> SessionInfo {
        SessionInfo {
            id,
            profile: "claude".into(),
            dir: "/w/dc-terminal".into(),
            state,
            activity: activity.into(),
            is_agent: true,
            tag: String::new(),
            last_active_ms: 0,
            machine: None,
        }
    }

    fn keys(v: &serde_json::Value) -> Vec<String> {
        let mut k: Vec<String> = v.as_object().unwrap().keys().cloned().collect();
        k.sort();
        k
    }

    fn up(sessions: Vec<SessionInfo>) -> Probe {
        Probe::Reached {
            protocol: Some(crate::proto::PROTOCOL_VERSION),
            sessions,
            remote_viewers: vec![],
        }
    }

    /// busy 只数 Working，idle 只数 Idle，total 是所有没停的——所以
    /// busy + idle 可以小于 total（Asking / Failed / Unknown 只进 total）。
    /// Stopped 哪个都不进：停掉的会话一般当场就离开名册了，但守护进程平稳
    /// 重启的最后一步（`kill_all_now`）会留下一瞬间的 Stopped，它没在跑。
    #[test]
    fn status_counts_busy_idle_and_total_from_mixed_states() {
        let v = status_value(&up(vec![
            s(1, SessionState::Working, ""),
            s(2, SessionState::Working, ""),
            s(3, SessionState::Idle, ""),
            s(4, SessionState::Asking, ""),
            s(5, SessionState::Failed, ""),
            s(6, SessionState::Unknown, ""),
            s(7, SessionState::Stopped, ""),
        ]));
        assert_eq!(v["daemon"], "up");
        assert_eq!(v["sessions"]["busy"], 2);
        assert_eq!(v["sessions"]["idle"], 1);
        assert_eq!(v["sessions"]["total"], 6);
    }

    /// 精确钉住键集：缺席的字段（paused / queue / attention …）表示「这版还
    /// 不支持」，跟 0 / 空数组是两回事，哪怕以 null 形式混进来也不行。
    #[test]
    fn status_up_has_exactly_the_agreed_keys() {
        let v = status_value(&up(vec![]));
        assert_eq!(
            keys(&v),
            ["daemon", "dct_version", "remote_viewers", "schema_version", "sessions"]
        );
        assert_eq!(v["remote_viewers"], serde_json::json!([]));
        assert_eq!(keys(&v["sessions"]), ["busy", "idle", "total"]);
        assert_eq!(v["schema_version"], 1);
        assert_eq!(v["dct_version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(v["sessions"]["total"], 0);
    }

    /// 谁正在远程操作这台电脑，原样列出来（菜单栏、dco 拿它提醒人）。
    #[test]
    fn status_json_lists_remote_viewers() {
        let v = status_value(&Probe::Reached {
            protocol: Some(crate::proto::PROTOCOL_VERSION),
            sessions: vec![],
            remote_viewers: vec!["Mac".into(), "办公室".into()],
        });
        assert_eq!(v["remote_viewers"], serde_json::json!(["Mac", "办公室"]));
    }

    #[test]
    fn status_down_is_only_the_schema_and_down() {
        let v = status_value(&Probe::Down);
        assert_eq!(
            v,
            serde_json::json!({"schema_version": 1, "daemon": "down"})
        );
    }

    /// 协议对不上、或老到连握手都答不上，都是 stale：不报会话数（那份
    /// 数据来自一个我们读不懂的守护进程），但带上我们自己的版本。
    #[test]
    fn status_stale_has_no_sessions_for_either_kind_of_old_daemon() {
        for protocol in [Some(crate::proto::PROTOCOL_VERSION + 1), Some(1), None] {
            let v = status_value(&Probe::Reached {
                protocol,
                // 就算调用方塞进来了会话，stale 也不许把它们报出去
                sessions: vec![s(1, SessionState::Working, "")],
                remote_viewers: vec!["Mac".into()],
            });
            assert_eq!(v["daemon"], "stale", "protocol {protocol:?}");
            assert_eq!(keys(&v), ["daemon", "dct_version", "schema_version"]);
            assert_eq!(v["dct_version"], env!("CARGO_PKG_VERSION"));
        }
    }

    #[test]
    fn status_sentence_is_plain_chinese_without_jargon() {
        let up3 = status_sentence(
            &up(vec![
                s(1, SessionState::Working, ""),
                s(2, SessionState::Idle, ""),
                s(3, SessionState::Idle, ""),
            ]),
            Lang::Zh,
        );
        assert_eq!(up3, "dct 在运行：3 个会话，1 个在忙。");
        let down = status_sentence(&Probe::Down, Lang::Zh);
        assert_eq!(down, "dct 没在运行。");
        let stale = status_sentence(
            &Probe::Reached {
                protocol: None,
                sessions: vec![],
                remote_viewers: vec![],
            },
            Lang::Zh,
        );
        assert_eq!(
            stale,
            "dct 在运行，但版本比这次装的旧，需要重启一下才能更新。"
        );
        for t in [&up3, &down, &stale] {
            for w in ["socket", "daemon", "protocol", "守护进程", "协议"] {
                assert!(!t.contains(w), "{t} 里有黑话 {w}");
            }
        }
    }

    #[test]
    fn ps_lists_one_session_per_line_with_its_state() {
        let out = render_ps(
            &[
                s(1, SessionState::Working, "正在读 src/main.rs"),
                s(2, SessionState::Stopped, ""),
            ],
            Lang::Zh,
        );
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), 2, "一行一个会话：{out}");
        assert!(lines[0].contains('1') && lines[0].contains("干活中"));
        assert!(lines[0].contains("正在读 src/main.rs"));
        assert!(lines[1].contains("已停止"));
    }

    /// 没有会话时给一句话。打印一张只有表头的空表，用户会以为命令坏了。
    #[test]
    fn ps_with_nothing_running_says_so_in_words() {
        let out = render_ps(&[], Lang::Zh);
        assert!(!out.trim().is_empty());
        assert!(!out.contains('\n'), "一句话就够：{out}");
    }

    /// 「在干什么」是空的时候不要拖一条空尾巴——行尾多出来的空格在终端里
    /// 看不见，复制粘贴时才发现。
    #[test]
    fn an_empty_activity_does_not_leave_trailing_space() {
        let out = render_ps(&[s(1, SessionState::Stopped, "")], Lang::Zh);
        assert_eq!(out, out.trim_end(), "行尾不该有空格：{out:?}");
    }
}
