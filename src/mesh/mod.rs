//! 多电脑：几台电脑上的智能体互相留言、派活。设计见
//! `docs/superpowers/specs/2026-09-28-dct-multi-machine-design.md`。
//!
//! - `login`：跟网关换中转令牌、到期前续期；
//! - `store`：钥匙、电脑名、组名单落盘；
//! - `net`：往外发（`Net` trait，真的 `LinkNet` 和测试用的 `FakeHub`）；
//! - `group`：登录建组、看现状、移除这几个要跟别的电脑说话的流程；
//! - `invite`：用 6 位邀请码加电脑（老电脑出码、新电脑 `dct join <码>`）；
//! - `deliver`：留言——`dct peers` 的详情、`dct send`、送进会话、忙时排队；
//! - `cli`：`dct login` / `dct invite` / `dct join` / `dct peers` / `dct send`；
//! - 这里：`Mesh`，守护进程里这台电脑在组里的全部状态，以及电脑信封唯一的
//!   入口 `Mesh::on_envelope`。
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use base64::{engine::general_purpose::STANDARD, Engine as _};
use dct_link::Envelope;
use dct_mesh::roster::{self, Member, SignedRoster};
use dct_mesh::seal::{self, Kind, Message, Sealed};
use dct_mesh::wire::{self, Payload};
use dct_mesh::{id, MachineKeys};

use crate::journal::Journal;
use crate::link::Handler;

pub mod cli;
pub mod deliver;
pub mod group;
pub mod invite;
pub mod login;
pub mod net;
pub mod remote;
pub mod remote_host;
pub mod store;
pub mod task;
pub mod task_cli;

/// 中转的默认地址。`~/.dct/config.toml` 里 `[mesh] relay = "…"` 可以改。
///
/// 上线之前这个地址还连不上：连接线程会按退避一直重试，不刷屏、不报错，
/// 见 `link::Link::run`。
pub const DEFAULT_RELAY: &str = "https://dataclue.cn/dct-relay";

/// 电脑端点的前缀（`id::endpoint_for` 算出来的都长这样）。`Link` 收到的
/// 信封按它分流：电脑走 `Mesh`，别的走 proto 那一路。
pub const COMPUTER_PREFIX: &str = "c-";

/// 一条留言的 `sent_at` 跟我这边的时钟差多少以内才收。
///
/// `seal::open` 不防重放（见它的文档），这一层防：按 `(from, id)` 去重，
/// 再卡这个窗口。去重表是有界的，窗口保证一条被挤出表的旧 id 也回放不进来
/// ——只要表在窗口时间里装得下所有收到过的 id。
pub const SENT_AT_WINDOW_SECS: u64 = 10 * 60;

/// 去重表记多少条。
const SEEN_CAP: usize = 1024;

/// 远程调用那张去重表记多少条。远程调用比留言密得多（看着一个会话就是每秒
/// 一两条），跟留言挤一张表，留言的 id 会被挤出窗口；另起一张、记得多一些：
/// 十分钟窗口里每秒五条也装得下。挤出去了也执行不了第二次——下面还有按
/// `seq` 的一层（`remote_host`）。
const REMOTE_SEEN_CAP: usize = 4096;

/// 新电脑 `dct join` 时最多探问几台同账号在线的电脑（中转报的在线列表去重
/// 之后）。中转能在「谁在线」里列出任意多台假电脑；超过这个数就一台都不问
/// （`MeshProblem::TooManyAnswered`）——自己的电脑同时在线不会有这么多。
pub const MAX_JOIN_ASK: usize = 16;

/// 一条等着投进会话的留言。
#[derive(Debug, Clone)]
pub struct QueuedMsg {
    pub msg: Message,
    /// 要敲进去的整段文字（标记加正文），收到时就算好。
    pub text: String,
    pub received_at: Instant,
}

/// 最近见过的 `(from, id)`，带着它的 `sent_at`。
///
/// 两种方式往外挤：按年龄（`sent_at` 已经落到窗口外面的，反正回放进来也会
/// 被窗口挡掉，不用再记），和按条数（`SEEN_CAP`，兜底，防一个发件人刷爆
/// 内存）。
struct Seen {
    order: VecDeque<(String, String, u64)>,
    set: HashSet<(String, String)>,
    cap: usize,
}

impl Default for Seen {
    fn default() -> Seen {
        Seen::with_cap(SEEN_CAP)
    }
}

impl Seen {
    fn with_cap(cap: usize) -> Seen {
        Seen {
            order: VecDeque::new(),
            set: HashSet::new(),
            cap,
        }
    }

    /// 第一次见返回 `true` 并记下；见过返回 `false`。
    fn first_time(&mut self, from: &str, id: &str, sent_at: u64, now: u64) -> bool {
        self.evict_older_than(now.saturating_sub(SENT_AT_WINDOW_SECS));
        let key = (from.to_string(), id.to_string());
        if self.set.contains(&key) {
            return false;
        }
        if self.order.len() >= self.cap {
            if let Some((f, i, _)) = self.order.pop_front() {
                self.set.remove(&(f, i));
            }
        }
        self.order
            .push_back((key.0.clone(), key.1.clone(), sent_at));
        self.set.insert(key);
        true
    }

    /// 扔掉 `sent_at` 早于 `cutoff` 的。`order` 按收到的顺序排，不按
    /// `sent_at` 排，所以要扫一遍而不是只看队头——一条未来时间的留言排在
    /// 前面，不该挡住后面已经过期的。
    fn evict_older_than(&mut self, cutoff: u64) {
        let set = &mut self.set;
        self.order.retain(|(f, i, t)| {
            let keep = *t >= cutoff;
            if !keep {
                set.remove(&(f.clone(), i.clone()));
            }
            keep
        });
    }
}

type Clock = Box<dyn Fn() -> u64 + Send>;
type Rand = Box<dyn Fn() -> [u8; 32] + Send>;

/// 守护进程里这台电脑在组里的状态。放在 `Arc<Mutex<..>>` 里共享。
pub struct Mesh {
    pub keys: MachineKeys,
    pub me: Member,
    pub roster: Option<SignedRoster>,
    /// 按会话 id 排队的留言（`deliver`）。
    pub queues: HashMap<u32, VecDeque<QueuedMsg>>,
    /// 会话清单和敲字的那一头。没有（测试、还没接上）就不收留言。
    inbox: Option<Arc<dyn deliver::Inbox>>,
    /// 此刻正在（锁外）往里敲字的会话。标着的会话，新来的留言排到队里、
    /// 投递线程也不再给它送——一次只送一条，先来的先送。
    in_flight: HashSet<u32>,
    /// 这次运行期间送进每个会话的留言条数（`MeshView::messages`，看板上的
    /// 「✉ N」）。
    delivered: BTreeMap<u32, u32>,
    store: Option<store::Store>,
    /// 名字是 dct 起的（用户没用 `--name` 起过）。加入时跟组里撞了名，
    /// 就替他改成「Mac 2」这样，不让他为一个名字卡住。
    pub(crate) auto_name: bool,
    journal: Arc<Journal>,
    seen: Seen,
    /// 远程调用（`RemoteCall`/`RemoteReply`）的信封去重，不挤留言那张。
    remote_seen: Seen,
    /// 远程调用的被操作一方（`remote_host::attach` 接上）。没有就一律当开关关着。
    remote: Option<Arc<remote_host::RemoteHost>>,
    /// 操作方这一侧：每台被操作电脑（按 endpoint）下一条 `RemoteCall` 用的
    /// `seq`（`next_remote_seq`）。
    remote_seq: HashMap<String, u64>,
    /// 这个进程从什么时候开始收（unix 秒）。`sent_at` 早于它的留言一律不收：
    /// 去重表只活在内存里，重启就空了，没有这一条，重启前收过的留言在窗口
    /// 之内可以原样再回放一遍。第一步没有离线留言，合法的东西不会因此丢。
    started_at: u64,
    clock: Clock,
    rand: Rand,
    /// 这台电脑此刻发着的邀请码（`invite` 模块）。只在内存里：守护进程一重启
    /// 就没了，要重新按 `a`。
    pub(crate) invite: Option<invite::Invite>,
    /// 最近一个结束了的邀请码怎么结束的（看板、`dct invite` 拿它说话）。
    pub(crate) invite_note: Option<crate::proto::InviteNote>,
    /// 发过几个邀请码（`InviteView::id`）。
    invite_seq: u64,
    /// 攥着锁的时候定下来、放了锁再发的名单广播（接收方, payload）。
    /// `invite::flush_outbox` 发；守护进程的投递线程每拍调一次。
    pub(crate) outbox: Vec<(Vec<String>, Vec<u8>)>,
    /// 这台电脑当新电脑时已经送出过 `InviteJoin` 的码（存的是口令字节的
    /// SHA-256，不存码本身）。同一个码只送一次：再敲就直接说已作废，中转
    /// 冒充发邀请的那台，每个码也只换得到一次猜的机会。只在内存里。
    pub(crate) spent_codes: Vec<[u8; 32]>,
    /// 派出去的、收到的活（`task` 模块）。改它一律走 `commit_tasks`：先落盘再换。
    tasks: task::Book,
    /// 任务记录坏了，被挪到了这里。
    tasks_damaged: Option<std::path::PathBuf>,
    /// 任务记录读不了（更新的 dct 写的，或者磁盘出错）：派活先停用，别的照常。
    tasks_locked: Option<std::path::PathBuf>,
    /// 回绝过的任务，见 `task::auto::Refused`。
    refused_tasks: std::collections::VecDeque<task::auto::Refused>,
    /// 为任务开过会话（或者没开起来）、还没存下的，见 `task::auto::open_tick`。
    opened_tasks: HashMap<(String, String), Result<u32, String>>,
    /// 正在挑电脑的任务编号。
    placing: std::collections::HashSet<String>,
    /// 做着活的电脑连着几次没回音。
    missed: HashMap<String, u32>,
    /// 会话从什么时候起一直闲着（unix 秒），催活用。
    idle_since: HashMap<u32, u64>,
}

impl Mesh {
    /// 排着队、还没送进去的留言（整句，带来源标记），按会话。平稳重启最后
    /// 一次落盘时抄一份记下来，重启后照常送。
    pub fn held_texts(&self) -> HashMap<u32, Vec<String>> {
        self.queues
            .iter()
            .filter(|(_, q)| !q.is_empty())
            .map(|(id, q)| (*id, q.iter().map(|m| m.text.clone()).collect()))
            .collect()
    }

    /// `name` 是这台电脑想叫的名字；名单里已经有我，就以名单里那条记录为准
    /// （`added_at` 之类的字段是签进名单里的，自己另编一份就对不上了）。
    pub fn new(keys: MachineKeys, name: String, roster: Option<SignedRoster>) -> Mesh {
        let endpoint = id::endpoint_for(&keys.sign_pub());
        let me = roster
            .as_ref()
            .and_then(|r| r.roster.member(&endpoint).cloned())
            .unwrap_or_else(|| Member {
                name,
                endpoint,
                sign_pub: STANDARD.encode(keys.sign_pub()),
                kx_pub: STANDARD.encode(keys.kx_pub()),
                added_at: unix_now(),
            });
        Mesh {
            keys,
            me,
            roster,
            queues: HashMap::new(),
            inbox: None,
            in_flight: HashSet::new(),
            delivered: BTreeMap::new(),
            store: None,
            auto_name: false,
            journal: Arc::new(Journal::new()),
            seen: Seen::default(),
            remote_seen: Seen::with_cap(REMOTE_SEEN_CAP),
            remote: None,
            remote_seq: HashMap::new(),
            started_at: unix_now(),
            clock: Box::new(unix_now),
            rand: Box::new(os_rand),
            invite: None,
            invite_note: None,
            invite_seq: 0,
            outbox: Vec::new(),
            spent_codes: Vec::new(),
            tasks: Default::default(),
            tasks_damaged: None,
            tasks_locked: None,
            refused_tasks: Default::default(),
            opened_tasks: HashMap::new(),
            placing: Default::default(),
            missed: HashMap::new(),
            idle_since: HashMap::new(),
        }
    }

    /// 从磁盘读出（第一次就生成）钥匙、名字、名单。
    pub fn load(store: store::Store) -> anyhow::Result<Mesh> {
        let keys = store.load_or_create_keys(&os_rand)?;
        let name = store.name()?;
        let roster = store.roster()?;
        // 读不了只停派活这一样：留言、远程操作不该跟着一起没了。
        let (tasks, damaged, locked) = match store.load_tasks() {
            Ok((t, d)) => (t, d, None),
            Err(_) => (Default::default(), None, Some(store.tasks_path())),
        };
        let mut m = Mesh::new(keys, name, roster);
        (m.tasks, m.tasks_damaged, m.tasks_locked) = (tasks, damaged, locked);
        m.auto_name = !store.has_chosen_name();
        Ok(m.with_store(store))
    }

    /// 名单变了就存到这里。没有 store（测试）就只改内存。
    pub fn with_store(mut self, s: store::Store) -> Mesh {
        self.store = Some(s);
        self
    }

    pub fn with_journal(mut self, j: Arc<Journal>) -> Mesh {
        self.journal = j;
        self
    }

    /// 换时钟。进程起点跟着换成这个时钟的「现在」——见 `started_at`。
    pub fn with_clock(mut self, c: impl Fn() -> u64 + Send + 'static) -> Mesh {
        self.started_at = c();
        self.clock = Box::new(c);
        self
    }

    /// 测试用：直接指定进程起点。
    #[cfg(test)]
    fn with_started_at(mut self, t: u64) -> Mesh {
        self.started_at = t;
        self
    }

    pub fn with_rand(mut self, r: impl Fn() -> [u8; 32] + Send + 'static) -> Mesh {
        self.rand = Box::new(r);
        self
    }

    pub fn endpoint(&self) -> &str {
        &self.me.endpoint
    }

    /// 别人（和这台电脑自己的会话）`dct send "<名字>/#3"` 时写的那个名字：
    /// 名单上这台电脑那一条的名字，而且 `by_name` 拿它找回来的确实是这台
    /// （跟 `deliver::send` 一样的查法）。没有名单、名单上没有自己、或者
    /// 名字撞了别的电脑——都是 `None`，开会话时就不交留言说明。
    pub fn address_name(&self) -> Option<String> {
        let roster = &self.roster.as_ref()?.roster;
        let name = &roster.member(&self.me.endpoint)?.name;
        (roster.by_name(name)?.endpoint == self.me.endpoint).then(|| name.clone())
    }

    /// 电脑信封的唯一入口。返回值是要回给发件方的 payload；`None` = 不回。
    ///
    /// **任何验证失败都是沉默**：丢掉、记一行 journal、不回任何东西。回一句
    /// 「签名不对」「你不在名单里」，就是在教伪造者下一次怎么改。
    ///
    /// 这是**攥着 `&mut self` 一口气做完**的版本（测试、没有别人抢锁的地方
    /// 用）。守护进程和 `FakeHub` 走的是 [`handle`]：往会话里敲字（里面有
    /// git 快照，能花好几秒）在放开 `Mesh` 锁之后才做。
    pub fn on_envelope(&mut self, env: &Envelope) -> Option<Vec<u8>> {
        match self.step(env) {
            Step::Done(r) => r,
            Step::Remote(call) => {
                if let Some(h) = self.remote.clone() {
                    h.submit(call);
                }
                None
            }
            Step::Type(t) => {
                let r = match &self.inbox {
                    Some(i) => i.type_into(t.session, &t.text),
                    None => Err("no inbox".into()),
                };
                self.finish_incoming(&t, r)
            }
        }
    }

    /// 第一步，攥着锁做：验、去重、决定。要往会话里敲字的，只把「敲什么、
    /// 敲给谁」带出来（并把那个会话标成正在敲），不在这里敲。
    fn step(&mut self, env: &Envelope) -> Step {
        let payload = match wire::decode(&env.payload) {
            Ok(p) => p,
            Err(_) => return Step::Done(self.drop(env, "undecodable")),
        };
        match payload {
            Payload::Roster(r) => Step::Done(self.take_roster(env, r)),
            Payload::Sealed(s) => self.take_sealed(env, &s),
            Payload::InviteProbe => Step::Done(self.take_probe(env)),
            Payload::InviteJoin { member, sig, spake } => {
                Step::Done(self.take_invite_join(env, member, &sig, &spake))
            }
            Payload::InviteFinish { confirm } => Step::Done(self.take_invite_finish(env, &confirm)),
            // 这几种只该作为 `ask` 的答复回来（`invite::join` 在那里读），不该
            // 从轮询里进来。
            Payload::InviteOpen { .. }
            | Payload::NoInvite
            | Payload::InviteKey { .. }
            | Payload::InviteDone { .. }
            | Payload::InviteFailed => Step::Done(self.drop(env, "unasked_invite_reply")),
        }
    }

    /// 敲完之后（锁又拿回来了）：清掉「正在敲」，回回执。
    /// 看板上「✉ N」的底数。
    pub fn delivered_counts(&self) -> BTreeMap<u32, u32> {
        self.delivered.clone()
    }

    fn finish_incoming(
        &mut self,
        t: &deliver::Typing,
        r: Result<deliver::Typed, String>,
    ) -> Option<Vec<u8>> {
        let receipt = self.finish_typing(t, r);
        let body = serde_json::to_string(&receipt).unwrap_or_default();
        self.reply(&t.msg, Kind::Receipt, body)
    }

    /// 这台电脑还不跟任何别的电脑同组：没有名单，或者名单上只有自己
    /// （`dct login` 建的那一份）。只有这时候才能 `dct join` 别人的组。
    pub fn is_alone(&self) -> bool {
        match &self.roster {
            None => true,
            Some(r) => r.roster.members.iter().all(|m| m.endpoint == self.me.endpoint),
        }
    }

    /// 还没有名单就建一个只有自己的组（`dct login` 之后）。返回有没有新建。
    pub fn ensure_group(&mut self) -> anyhow::Result<bool> {
        if self.roster.is_some() {
            return Ok(false);
        }
        let g = roster::genesis(
            self.me.clone(),
            format!("mine-{}", self.me.endpoint),
            &self.keys,
        );
        self.commit(g)?;
        self.journal.mesh("group_created");
        Ok(true)
    }

    /// 改这台电脑的名字。名单上只有自己时，那份名单也按新名字重签一遍——
    /// 不然重启之后 `Mesh::new` 又会从名单里读回旧名字。已经跟别人同组时
    /// 不改：名单上的名字是别人签进去的。
    pub fn rename(&mut self, name: &str) -> Result<(), crate::proto::MeshProblem> {
        let name = name.trim();
        if !valid_name(name) {
            return Err(crate::proto::MeshProblem::BadName);
        }
        if !self.is_alone() {
            return Err(crate::proto::MeshProblem::AlreadyInGroup);
        }
        if let Some(s) = &self.store {
            s.set_name(name)
                .map_err(|_| crate::proto::MeshProblem::NotSaved)?;
        }
        self.me.name = name.to_string();
        self.auto_name = false;
        if let Some(r) = &self.roster {
            let g = roster::genesis(self.me.clone(), r.roster.group.clone(), &self.keys);
            self.commit(g)
                .map_err(|_| crate::proto::MeshProblem::NotSaved)?;
        }
        Ok(())
    }

    /// 32 字节新鲜随机数（SPAKE2 的种子）。
    pub(crate) fn fresh_nonce(&self) -> [u8; 32] {
        (self.rand)()
    }

    /// 换上一份已经验过的名单：先落盘，再换内存。存不下就不换（理由见
    /// `take_roster`）。
    fn commit(&mut self, r: SignedRoster) -> anyhow::Result<()> {
        if let Some(s) = &self.store {
            s.save_roster(&r)?;
        }
        if let Some(mine) = r.roster.member(&self.me.endpoint) {
            self.me = mine.clone();
        }
        self.roster = Some(r);
        // 被移出组的电脑，它排着队的留言也一起作废。
        self.purge_non_members();
        Ok(())
    }

    fn take_roster(&mut self, env: &Envelope, incoming: SignedRoster) -> Option<Vec<u8>> {
        // **不从网上接一份名单当自己的第一份**：`accept(None, ..)` 只查「是一份
        // 自签的创世名单」，同账号里谁都造得出一份；只有自己一台的电脑手上那
        // 份创世名单，组 id 跟别人的也对不上（`accept` 拒掉）。加入别人的组只
        // 有一条路：`invite::join`，名单跟着 `InviteDone` 回来，签名者就是
        // SPAKE2 里绑定的那台。
        let Some(current) = self.roster.as_ref() else {
            return self.drop(env, "roster_without_group");
        };
        if let Err(e) = roster::accept(Some(current), &incoming) {
            return self.drop(env, &format!("roster_{e:?}"));
        }
        if let Err(e) = self.commit(incoming) {
            // 存不下就不换：内存跟磁盘各说一套的话，重启之后会退回旧名单，
            // 而那时候谁也不记得发生过什么。对方下一次广播会再送来。
            self.journal
                .mesh(&format!("roster_not_saved from={} err={e}", env.from));
        }
        None
    }

    fn take_sealed(&mut self, env: &Envelope, s: &Sealed) -> Step {
        let Some(current) = self.roster.as_ref() else {
            return Step::Done(self.drop(env, "sealed_without_group"));
        };
        let m = match seal::open(s, &self.keys, &current.roster, env.from.as_str()) {
            Ok(m) => m,
            Err(e) => return Step::Done(self.drop(env, &format!("sealed_{e:?}"))),
        };
        let now = (self.clock)();
        if now.abs_diff(m.sent_at) > SENT_AT_WINDOW_SECS {
            return Step::Done(self.drop(env, "stale"));
        }
        if m.sent_at < self.started_at {
            return Step::Done(self.drop(env, "before_start"));
        }
        // 远程调用另有一张表：一秒一两条的画面请求不能把留言的 id 挤出窗口。
        let seen = match m.kind {
            Kind::RemoteCall | Kind::RemoteReply => &mut self.remote_seen,
            _ => &mut self.seen,
        };
        if !seen.first_time(&m.from, &m.id, m.sent_at, now) {
            return Step::Done(self.drop(env, "replay"));
        }
        match m.kind {
            // 上面的名单、签名、时间窗、去重全都过了，才走到这里：同一条
            // 留言再来一次在 `seen` 那里就停了，不会被敲进会话两次。
            Kind::Msg => match self.decide(&m) {
                deliver::Decision::Answer(r) => {
                    let body = serde_json::to_string(&r).unwrap_or_default();
                    Step::Done(self.reply(&m, Kind::Receipt, body))
                }
                deliver::Decision::TypeNow(t) => Step::Type(t),
            },
            Kind::StatusRequest => {
                let body = serde_json::to_string(&self.local_status()).unwrap_or_default();
                Step::Done(self.reply(&m, Kind::Status, body))
            }
            // 回执和状态只该作为 `ask` 的答复回来，不该从轮询里进来；进来了
            // 也不回——回的话两台电脑能互相回到天荒地老。
            Kind::Receipt | Kind::Status => Step::Done(None),
            Kind::RemoteCall => self.take_remote_call(env, &m),
            // 答复只该作为 `ask` 的回信回来；从轮询里进来的是对方超时之后才
            // 到的那一封，丢掉、不回（同 `Receipt`）。
            Kind::RemoteReply => Step::Done(None),
            // 收活只是记下来，敲进会话由投递线程做，所以当场就能答。
            Kind::Task => Step::Done(self.take_task_message(&m)),
            Kind::TaskReply => Step::Done(None),
        }
    }

    /// 给 `to_what` 的发件人回一条加密的 `kind`。`id` 跟原消息一样，对方靠它配对。
    fn reply(&self, to_what: &Message, kind: Kind, body: String) -> Option<Vec<u8>> {
        let roster = self.roster.as_ref()?;
        let peer = roster.roster.member(&to_what.from)?;
        let kx: [u8; 32] = STANDARD.decode(&peer.kx_pub).ok()?.try_into().ok()?;
        let m = Message {
            id: to_what.id.clone(),
            kind,
            from: self.me.endpoint.clone(),
            from_session: to_what.to_session.clone(),
            to: to_what.from.clone(),
            to_session: to_what.from_session.clone(),
            body,
            sent_at: (self.clock)(),
        };
        let sealed = seal::seal(&m, &self.keys, &kx, (self.rand)());
        Some(wire::encode(&Payload::Sealed(sealed)))
    }

    fn drop(&self, env: &Envelope, why: &str) -> Option<Vec<u8>> {
        self.drop_from(env.from.as_str(), why);
        None
    }

    fn drop_from(&self, from: &str, why: &str) {
        self.journal.mesh(&format!("dropped from={from} why={why}"));
    }
}

/// 守护进程办一条 `Mesh*` 请求最坏要多久（不是这类请求就是 `None`）。
///
/// 每一次打中转都有上限：`peers`/`send` 是 `net::CALL_TIMEOUT`，`ask` 是各自
/// 给的超时，换令牌是 `login::GATEWAY_TIMEOUT`；一次发给好几台（广播名单、
/// 探问）是并排发的，只算一次。命令行等的比这个长（`cli::wait_for`）。
///
/// 发给**这台电脑自己**的会话（`dct send 本机/…`）不经过中转，但要在本机
/// 敲字，敲字前的 git 快照没有上限；那一条不算在这里。
pub fn worst_case(req: &crate::proto::Request) -> Option<std::time::Duration> {
    use crate::proto::Request as R;
    let call = net::CALL_TIMEOUT;
    Some(match req {
        R::MeshStatus => call,
        R::MeshLogin => login::GATEWAY_TIMEOUT + call,
        R::MeshInvite | R::MeshInviteCancel => call,
        // 可能先登录（换令牌）；问谁在线、并排探问；最多试
        // `MAX_INVITERS_TRIED` 台、每台两次 ask；再看一眼现状。
        R::MeshJoin { .. } => {
            login::GATEWAY_TIMEOUT
                + call
                + call
                + invite::INVITE_ASK_TIMEOUT
                + invite::INVITE_ASK_TIMEOUT * 2 * invite::MAX_INVITERS_TRIED as u32
                + call
        }
        // 并排广播新名单，再看一眼现状。
        R::MeshRemove { .. } | R::MeshRename { .. } => call + call,
        // 有人报的数字旧就再问一轮。
        R::MeshPeers => (call + deliver::STATUS_ASK_TIMEOUT) * 2 + deliver::REASK_AFTER,
        // 中转回 `Busy` 时换个 id 再问一次。
        R::MeshSend { .. } => deliver::SEND_ASK_TIMEOUT * 2,
        R::TaskSend { .. } => deliver::SEND_ASK_TIMEOUT,
        // 并排探问一轮，再送出去。被抢先换下一台的话会更长，少见。
        R::TaskNew { .. } => {
            call * REMOTE_CALL_ATTEMPTS as u32
                + std::time::Duration::from_secs(2)
                + deliver::SEND_ASK_TIMEOUT
        }
        R::TaskNews | R::TaskList | R::TaskCancel { .. } | R::TaskDone { .. } => call,
        // 最多问 `REMOTE_CALL_ATTEMPTS` 次，每次 `CALL_TIMEOUT`；封信、拆信
        // 只在本机做，留一点余量。看板那边等 30 秒（`Client::call_within`），
        // 必须比这个长。
        R::RemoteCall { .. } => {
            call * REMOTE_CALL_ATTEMPTS as u32 + std::time::Duration::from_secs(2)
        }
        _ => return None,
    })
}

/// 一条 `RemoteCall` 最多问几次（第一次加两次重试）。
pub const REMOTE_CALL_ATTEMPTS: usize = 3;

impl Mesh {
    /// 发给 `peer`（endpoint）的下一条 `RemoteCall` 的 `seq`。攥着 `Mesh` 锁
    /// 取号，几条看板连接同时调同一台也不会拿到同一个号；取完就放锁。
    ///
    /// 第一次跟这台说话时从**此刻的 unix 毫秒**数起：这台守护进程重启之后
    /// 不会再用到对方还记得的旧号（对方按 `seq` 去重，见 `remote_host`）——
    /// 上一个进程一毫秒发不出一条，号永远落后于时钟。
    fn next_remote_seq(&mut self, peer: &str) -> u64 {
        let next = self
            .remote_seq
            .entry(peer.to_string())
            .or_insert_with(unix_millis);
        let seq = *next;
        *next += 1;
        seq
    }
}

/// 操作方：经中转让 `peer_name`（名单上的电脑名）那台电脑执行 `req`，把它
/// 的 `Response` 原样拿回来（它的错误码也原样，比如 `RemoteControlOff`）。
///
/// - 取号、封信、拆答复时短暂拿 `Mesh` 锁；**`ask` 在锁外**——一次最多
///   `CALL_TIMEOUT`，攥着锁等的话留言、状态查询、别的远程调用全得排队。
/// - 超时、对方不在线、中转忙、答复拆不开：换**新信封、同一个 `seq`** 再问，
///   最多 `REMOTE_CALL_ATTEMPTS` 次。超时不等于对方没执行（`Create` 要先拍
///   git 快照，可能超过 8 秒）；同一个 `seq` 对方只执行一次，重试拿到的是它
///   记下的那份答复。新信封绕开对方的信封去重表。
/// - 名单上没有这台、是这台自己、还没登录、试满了还没答复：
///   `RemoteUnavailable { peer }`。
pub fn call_remote(
    mesh: &Mutex<Mesh>,
    net: &dyn net::Net,
    peer_name: &str,
    req: crate::proto::Request,
) -> crate::proto::Response {
    use crate::link::LinkError;
    use crate::proto::{ErrorCode, Response};
    use dct_link::LinkError as Relay;

    let unavailable = || {
        Response::Error(ErrorCode::RemoteUnavailable {
            peer: peer_name.to_string(),
        })
    };
    let lock = || mesh.lock().unwrap_or_else(|e| e.into_inner());
    let (target, seq, body) = {
        let mut m = lock();
        let Some(roster) = m.roster.as_ref() else {
            return unavailable();
        };
        let Some(target) = roster.roster.by_name(peer_name).cloned() else {
            return unavailable();
        };
        if target.endpoint == m.me.endpoint {
            return unavailable();
        }
        let seq = m.next_remote_seq(&target.endpoint);
        let body = remote::CallBody { seq, req };
        let Ok(body) = serde_json::to_string(&body) else {
            return unavailable();
        };
        (target, seq, body)
    };
    let mut why = "";
    for _ in 0..REMOTE_CALL_ATTEMPTS {
        // 每次一个新信封（新的消息 id、新的 `sent_at`），`seq` 不变。
        let (id, payload) = {
            let m = lock();
            let msg = m.new_message(Kind::RemoteCall, &target.endpoint, "", "", &body);
            let Some(p) = m.seal_for(&target, &msg) else {
                return unavailable();
            };
            (msg.id, p)
        };
        why = match net.ask(&target.endpoint, payload, net::CALL_TIMEOUT) {
            Ok(reply) => {
                let m = lock();
                let answer = m
                    .open_answer(&reply, &target.endpoint, Kind::RemoteReply, &id)
                    .and_then(|a| serde_json::from_str::<remote::ReplyBody>(&a.body).ok());
                match answer {
                    Some(r) if r.seq == seq => return r.resp,
                    // 拆不开、或者答的不是这一号：当没答，再问一次。
                    _ => "bad_reply",
                }
            }
            Err(LinkError::Relay(Relay::NoAnswer)) => "no_answer",
            Err(LinkError::Relay(Relay::Offline)) => "offline",
            Err(LinkError::Relay(Relay::Busy)) => "busy",
            Err(LinkError::Unreachable) => "unreachable",
            // 令牌失效、额度用完、地址不对……再问也一样。
            Err(e) => {
                lock().journal.mesh(&format!(
                    "remote_call_failed to={} seq={seq} err={e}",
                    target.endpoint
                ));
                return unavailable();
            }
        };
    }
    // 只记最后一行：对方离线时看板每几秒问一次，每次重试都记会刷满日志。
    lock().journal.mesh(&format!(
        "remote_call_unavailable to={} seq={seq} why={why}",
        target.endpoint
    ));
    unavailable()
}

fn unix_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(1)
}

/// 名单接受的名字（同 `roster` 里的规则、同 `store::set_name`）。
pub(crate) fn valid_name(n: &str) -> bool {
    roster::valid_name(n)
}

fn valid_kx_pub(b64: &str) -> bool {
    STANDARD.decode(b64).map(|b| b.len() == 32).unwrap_or(false)
}

/// `on_envelope` 的第一步出来的东西：直接回的答复，或者一件要放了锁再做
/// 的事——「往会话里敲字」，或者交给工作线程的一条远程调用。
enum Step {
    Done(Option<Vec<u8>>),
    Type(deliver::Typing),
    /// 交给 `remote_host`，收件线程不等它执行、也不当场答。
    Remote(remote_host::Call),
}

/// 一个电脑信封，锁分两段拿：验、决定在锁里（`Mesh::step`）；**往会话里敲字
/// 在锁外**——`type_into` 里有 git 快照，能花好几秒，那段时间里别的请求
/// （`dct peers`、投递线程、下一个信封）不该跟着等；敲完再拿锁回回执。
pub fn handle(mesh: &Mutex<Mesh>, env: &Envelope) -> Option<Vec<u8>> {
    let lock = || mesh.lock().unwrap_or_else(|e| e.into_inner());
    let (step, inbox, remote) = {
        let mut m = lock();
        (m.step(env), m.inbox.clone(), m.remote.clone())
    };
    match step {
        Step::Done(r) => r,
        // 远程调用：交出去就回去收下一封，答复由工作线程经 `Net::reply` 发。
        Step::Remote(call) => {
            if let Some(h) = remote {
                h.submit(call);
            }
            None
        }
        Step::Type(t) => {
            // 敲字半路 panic 也得把「正在敲」清掉，见 `deliver::InFlight`。
            let guard = deliver::InFlight::new(mesh, t.session);
            let r = match &inbox {
                Some(i) => i.type_into(t.session, &t.text),
                None => Err("no inbox".into()),
            };
            guard.finish(|m| m.finish_incoming(&t, r))
        }
    }
}

/// `Link` 收到的信封怎么分：`c-` 开头的是电脑，交给 `Mesh`；别的交给
/// `proto`（手机那一路）。`proto` 是 `None` 就不回——这一步手机那一路还没
/// 接到中转上，但路留着。
pub fn route(mesh: Arc<Mutex<Mesh>>, proto: Option<Handler>) -> Handler {
    Arc::new(move |env: &Envelope| {
        if env.from.as_str().starts_with(COMPUTER_PREFIX) {
            // 一封信封处理到一半 panic（比如敲字那一下）不能把整条连接线
            // 带走：`link::spawn` 的 `catch_unwind` 包的是整个 `run`，线
            // 就停了，这台电脑从此收不到任何东西。这一封不回就是了。
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| handle(&mesh, env)))
                .unwrap_or_else(|_| {
                    let m = mesh.lock().unwrap_or_else(|e| e.into_inner());
                    m.journal
                        .mesh(&format!("mesh_panic where=route from={}", env.from.as_str()));
                    None
                })
        } else {
            proto.as_ref().and_then(|h| h(env))
        }
    })
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// 操作系统的 CSPRNG。拿不到就没法造钥匙、没法加密，继续下去只会更糟。
pub fn os_rand() -> [u8; 32] {
    let mut b = [0u8; 32];
    getrandom::getrandom(&mut b).expect("系统随机数不可用");
    b
}

#[cfg(test)]
mod tests {
    use super::net::testing::FakeHub;
    use super::net::Net;
    use super::*;
    use dct_link::EndpointId;
    use std::time::Duration;

    const NOW: u64 = 1_800_000_000;

    /// 看板等一条 `RemoteCall` 30 秒（`Client::call_within`）：守护进程这边
    /// 三次 ask 的最坏情况必须在那之前结束，否则看板放弃了、对方其实办成了。
    #[test]
    fn a_remote_call_worst_case_fits_in_the_boards_wait() {
        let req = crate::proto::Request::RemoteCall {
            peer: "Mac".into(),
            req: Box::new(crate::proto::Request::List),
        };
        let worst = worst_case(&req).expect("RemoteCall 要打网络");
        assert!(worst >= net::CALL_TIMEOUT * REMOTE_CALL_ATTEMPTS as u32, "{worst:?}");
        assert!(worst < Duration::from_secs(30), "{worst:?}");
    }

    fn keys(b: u8) -> MachineKeys {
        MachineKeys::from_seeds([b; 32], [b.wrapping_add(100); 32]).unwrap()
    }

    fn member(k: &MachineKeys, name: &str) -> Member {
        Member {
            name: name.into(),
            endpoint: id::endpoint_for(&k.sign_pub()),
            sign_pub: STANDARD.encode(k.sign_pub()),
            kx_pub: STANDARD.encode(k.kx_pub()),
            added_at: 1,
        }
    }

    /// A 建组、把 B 签进去（version 2）。返回两台都拿着 v2 名单的 `Mesh`。
    fn pair_ab() -> (Mesh, Mesh, SignedRoster) {
        let (ka, kb) = (keys(1), keys(2));
        let (ma, mb) = (member(&ka, "A"), member(&kb, "B"));
        let g = roster::genesis(ma.clone(), "mine".into(), &ka);
        let mut r2 = g.roster.clone();
        r2.version = 2;
        r2.members.push(mb);
        let v2 = roster::sign(r2, &ma, &ka);
        // 进程起点放在窗口之前，窗口那几条测试才测得到窗口本身。
        let a = Mesh::new(ka, "A".into(), Some(v2.clone()))
            .with_clock(|| NOW)
            .with_started_at(NOW - 2 * SENT_AT_WINDOW_SECS);
        // B 上有一个在忙的智能体会话 #7：留言进来就排队（`deliver` 的规矩），
        // 这里的测试看的是排没排进去、排了几次。
        let inbox = deliver::testing::FakeInbox::new();
        inbox.add(7, "", "/w/proj", crate::session::SessionState::Working, true);
        let b = Mesh::new(kb, "B".into(), Some(v2.clone()))
            .with_clock(|| NOW)
            .with_started_at(NOW - 2 * SENT_AT_WINDOW_SECS)
            .with_inbox(inbox);
        (a, b, v2)
    }

    #[test]
    fn address_name_is_the_roster_name_that_send_resolves() {
        let (a, b, _) = pair_ab();
        assert_eq!(a.address_name().as_deref(), Some("A"));
        assert_eq!(b.address_name().as_deref(), Some("B"));
        // 没有名单 = 没进组，`dct send` 认不出任何名字。
        let lone = Mesh::new(keys(3), "C".into(), None);
        assert_eq!(lone.address_name(), None);
        // 名单上没有自己。
        let (_, _, v2) = pair_ab();
        let outsider = Mesh::new(keys(3), "C".into(), Some(v2));
        assert_eq!(outsider.address_name(), None);
    }

    fn env(from: &str, to: &str, payload: Vec<u8>) -> Envelope {
        Envelope {
            from: EndpointId::new(from).unwrap(),
            to: EndpointId::new(to).unwrap(),
            seq: 1,
            payload,
            recipients: vec![],
        }
    }

    fn msg(from: &Mesh, to: &Mesh, kind: Kind, id: &str, sent_at: u64) -> Message {
        Message {
            id: id.into(),
            kind,
            from: from.endpoint().into(),
            from_session: "#3".into(),
            to: to.endpoint().into(),
            to_session: "#7".into(),
            body: "hi".into(),
            sent_at,
        }
    }

    fn sealed_env(from: &Mesh, to: &Mesh, m: &Message) -> Envelope {
        let s = seal::seal(m, &from.keys, &to.keys.kx_pub(), [42; 32]);
        env(
            from.endpoint(),
            to.endpoint(),
            wire::encode(&Payload::Sealed(s)),
        )
    }

    fn open_reply(me: &Mesh, from: &Mesh, payload: &[u8]) -> Message {
        let Payload::Sealed(s) = wire::decode(payload).unwrap() else {
            panic!("回的该是密封的");
        };
        seal::open(
            &s,
            &me.keys,
            &me.roster.as_ref().unwrap().roster,
            from.endpoint(),
        )
        .unwrap()
    }

    fn journal() -> (tempfile::TempDir, Arc<Journal>, std::path::PathBuf) {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("sessions.log");
        let j = Journal::new();
        j.set_path(p.clone());
        (t, Arc::new(j), p)
    }

    #[test]
    fn a_message_from_a_member_is_queued_and_answered_with_a_sealed_receipt() {
        let (a, mut b, _) = pair_ab();
        let m = msg(&a, &b, Kind::Msg, "m1", NOW);
        let reply = b.on_envelope(&sealed_env(&a, &b, &m)).expect("该回回执");
        let r = open_reply(&a, &b, &reply);
        assert_eq!(r.kind, Kind::Receipt);
        assert_eq!(r.id, "m1");
        assert_eq!(r.to_session, "#3");
        let q = &b.queues[&7];
        assert_eq!(q.len(), 1);
        assert_eq!(q[0].msg, m);
    }

    /// I8：平稳重启最后一次落盘时抄一份排着的留言（整句、按会话），
    /// 队列本身不动——重启没交出去的话还得照常送。
    #[test]
    fn held_texts_copies_the_queues_without_taking_them() {
        let (a, mut b, _) = pair_ab();
        b.on_envelope(&sealed_env(&a, &b, &msg(&a, &b, Kind::Msg, "m1", NOW)))
            .unwrap();
        let held = b.held_texts();
        assert_eq!(held.len(), 1);
        assert_eq!(held[&7], vec![b.queues[&7][0].text.clone()]);
        assert_eq!(b.queues[&7].len(), 1, "只抄不取");
    }

    #[test]
    fn a_status_request_is_answered_with_an_encrypted_status() {
        let (a, mut b, _) = pair_ab();
        let m = msg(&a, &b, Kind::StatusRequest, "s1", NOW);
        let reply = b.on_envelope(&sealed_env(&a, &b, &m)).unwrap();
        let r = open_reply(&a, &b, &reply);
        assert_eq!(r.kind, Kind::Status);
        assert!(r.body.contains(std::env::consts::OS));
        assert!(b.queues.is_empty(), "状态查询不进排队");
    }

    #[test]
    fn a_sealed_message_from_a_machine_not_in_the_roster_is_dropped_without_reply() {
        let (_a, mut b, _) = pair_ab();
        let (t, j, path) = journal();
        b = b.with_journal(j);
        // 一台不在名单里的电脑：它自己的钥匙签、用 B 的真公钥加密——密码学上
        // 一切都对，只是名单里没有它。
        let stranger = Mesh::new(keys(9), "X".into(), None).with_clock(|| NOW);
        let m = msg(&stranger, &b, Kind::Msg, "x1", NOW);
        assert_eq!(b.on_envelope(&sealed_env(&stranger, &b, &m)), None);
        assert!(b.queues.is_empty());
        let log = std::fs::read_to_string(&path).unwrap();
        assert_eq!(log.lines().count(), 1, "丢掉要留一行痕迹：{log}");
        assert!(log.contains("dropped") && log.contains(stranger.endpoint()));
        drop(t);
    }

    #[test]
    fn a_replayed_message_is_dropped_the_second_time() {
        let (a, mut b, _) = pair_ab();
        let e = sealed_env(&a, &b, &msg(&a, &b, Kind::Msg, "m1", NOW));
        assert!(b.on_envelope(&e).is_some());
        assert_eq!(b.on_envelope(&e), None, "同一条再来一次该被丢掉");
        assert_eq!(b.queues[&7].len(), 1, "也不能排两次");
    }

    #[test]
    fn a_message_outside_the_time_window_is_dropped() {
        let (a, mut b, _) = pair_ab();
        let old = msg(&a, &b, Kind::Msg, "old", NOW - SENT_AT_WINDOW_SECS - 1);
        assert_eq!(b.on_envelope(&sealed_env(&a, &b, &old)), None);
        let future = msg(&a, &b, Kind::Msg, "fut", NOW + SENT_AT_WINDOW_SECS + 1);
        assert_eq!(b.on_envelope(&sealed_env(&a, &b, &future)), None);
        let edge = msg(&a, &b, Kind::Msg, "edge", NOW - SENT_AT_WINDOW_SECS);
        assert!(
            b.on_envelope(&sealed_env(&a, &b, &edge)).is_some(),
            "窗口边上还该收"
        );
    }

    #[test]
    fn the_seen_set_is_bounded() {
        let mut s = Seen::default();
        for i in 0..SEEN_CAP + 10 {
            assert!(s.first_time("c-a", &i.to_string(), NOW, NOW));
        }
        assert_eq!(s.order.len(), SEEN_CAP);
        assert_eq!(s.set.len(), SEEN_CAP);
        assert!(!s.first_time("c-a", &(SEEN_CAP + 9).to_string(), NOW, NOW));
        assert!(s.first_time("c-a", "0", NOW, NOW), "最老的已经被挤出去了");
        assert!(s.first_time("c-b", "5", NOW, NOW), "去重键里有 from");
    }

    /// 按年龄挤：`sent_at` 落到窗口外的条目被清掉，窗口内的留着。
    #[test]
    fn the_seen_set_forgets_entries_older_than_the_window() {
        let mut s = Seen::default();
        assert!(s.first_time("c-a", "old", NOW, NOW));
        // 一条未来时间的排在中间，不该挡住后面过期条目的清理。
        assert!(s.first_time("c-a", "future", NOW + 500, NOW));
        assert!(s.first_time("c-a", "young", NOW + 100, NOW + 100));
        let later = NOW + SENT_AT_WINDOW_SECS + 1;
        assert!(s.first_time("c-a", "x", later, later));
        let ids: Vec<&str> = s.order.iter().map(|(_, i, _)| i.as_str()).collect();
        assert_eq!(ids, ["future", "young", "x"]);
        assert_eq!(s.set.len(), 3);
    }

    /// 重启之后，去重表是空的——窗口之内的旧留言靠「早于进程起点」挡住。
    #[test]
    fn a_message_accepted_before_a_restart_is_refused_after_it() {
        let (a, mut b, v2) = pair_ab();
        let e = sealed_env(&a, &b, &msg(&a, &b, Kind::Msg, "m1", NOW));
        assert!(b.on_envelope(&e).is_some());

        // 「重启」：同一把钥匙、同一份名单，一个新的 Mesh，起点在 NOW 之后。
        let restarted_keys = keys(2);
        let mut b2 = Mesh::new(restarted_keys, "B".into(), Some(v2)).with_clock(|| NOW + 30);
        assert_eq!(b2.endpoint(), b.endpoint());
        assert_eq!(b2.on_envelope(&e), None, "重启前收过的不该再收一次");
        assert!(b2.queues.is_empty());

        // 重启之后新发的照收。
        let fresh = sealed_env(&a, &b2, &msg(&a, &b2, Kind::Msg, "m2", NOW + 30));
        assert!(b2.on_envelope(&fresh).is_some());
    }

    #[test]
    fn a_roster_with_a_bad_signature_is_dropped_and_the_old_one_kept() {
        let (a, mut b, v2) = pair_ab();
        let mut r3 = v2.roster.clone();
        r3.version = 3;
        r3.members.retain(|m| m.name != "B");
        let mut forged = roster::sign(r3, &a.me, &a.keys);
        // 签名换成另一把钥匙签的：形状完全合法，只是验不过。
        forged.sig = roster::sign(forged.roster.clone(), &a.me, &keys(9)).sig;
        let e = env(
            a.endpoint(),
            b.endpoint(),
            wire::encode(&Payload::Roster(forged)),
        );
        assert_eq!(b.on_envelope(&e), None);
        assert_eq!(b.roster, Some(v2));
    }

    #[test]
    fn a_valid_newer_roster_is_taken_and_saved() {
        let (a, b, v2) = pair_ab();
        let t = tempfile::tempdir().unwrap();
        let st = store::Store::at(t.path().join("mesh"));
        st.save_roster(&v2).unwrap();
        let mut b = b.with_store(store::Store::at(t.path().join("mesh")));
        let mut r3 = v2.roster.clone();
        r3.version = 3;
        r3.members.push(member(&keys(3), "C"));
        let v3 = roster::sign(r3, &a.me, &a.keys);
        let e = env(
            a.endpoint(),
            b.endpoint(),
            wire::encode(&Payload::Roster(v3.clone())),
        );
        assert_eq!(b.on_envelope(&e), None);
        assert_eq!(b.roster, Some(v3.clone()));
        assert_eq!(st.roster().unwrap(), Some(v3));
    }

    /// 没在组里的电脑不从网上接第一份名单——哪怕它是一份合法的创世名单。
    #[test]
    fn a_machine_with_no_group_does_not_take_a_roster_off_the_wire() {
        let stranger_keys = keys(9);
        let g = roster::genesis(member(&stranger_keys, "X"), "evil".into(), &stranger_keys);
        let mut lone = Mesh::new(keys(4), "L".into(), None);
        let e = env(
            &g.signer,
            lone.endpoint(),
            wire::encode(&Payload::Roster(g.clone())),
        );
        assert_eq!(lone.on_envelope(&e), None);
        assert_eq!(lone.roster, None);
    }

    #[test]
    fn garbage_is_dropped_silently() {
        let (a, mut b, _) = pair_ab();
        assert_eq!(
            b.on_envelope(&env(a.endpoint(), b.endpoint(), b"{nope".to_vec())),
            None
        );
    }

    #[test]
    fn computer_envelopes_go_to_the_mesh_and_others_to_proto() {
        let (a, b, _) = pair_ab();
        let a_ep = a.endpoint().to_string();
        let b_ep = b.endpoint().to_string();
        let b = Arc::new(Mutex::new(b));
        let proto_calls = Arc::new(Mutex::new(Vec::<String>::new()));
        let pc = proto_calls.clone();
        let h = route(
            b.clone(),
            Some(Arc::new(move |e: &Envelope| {
                pc.lock().unwrap().push(e.from.to_string());
                Some(b"proto".to_vec())
            })),
        );

        // 电脑来的：Mesh 回了一个密封回执，proto 没被碰。
        let m = msg(&a, &b.lock().unwrap(), Kind::Msg, "m1", NOW);
        let e = sealed_env(&a, &b.lock().unwrap(), &m);
        let out = h(&e).unwrap();
        assert!(matches!(wire::decode(&out), Ok(Payload::Sealed(_))));
        assert!(proto_calls.lock().unwrap().is_empty());
        assert_eq!(b.lock().unwrap().queues[&7].len(), 1);

        // 手机来的：走 proto。
        assert_eq!(
            h(&env("phone:1", &b_ep, b"{}".to_vec())),
            Some(b"proto".to_vec())
        );
        assert_eq!(
            proto_calls.lock().unwrap().as_slice(),
            &["phone:1".to_string()]
        );

        // 没有 proto：不回，也不交给 Mesh。
        let h2 = route(b.clone(), None);
        assert_eq!(h2(&env("phone:1", &b_ep, b"{}".to_vec())), None);
        let _ = a_ep;
    }

    /// `FakeHub` 本身：两台内存里的电脑隔着它 `ask`，拿回对方的回执；
    /// `peers` 只列别人；下线的收不到。
    #[test]
    fn two_meshes_talk_through_the_fake_hub() {
        let (a, b, _) = pair_ab();
        let a_ep = a.endpoint().to_string();
        let b_ep = b.endpoint().to_string();
        let m = msg(&a, &b, Kind::Msg, "m1", NOW);
        let sealed = seal::seal(&m, &a.keys, &b.keys.kx_pub(), [5; 32]);
        let a = Arc::new(Mutex::new(a));
        let b = Arc::new(Mutex::new(b));
        let hub = FakeHub::new();
        hub.register(a.clone());
        hub.register(b.clone());
        let net = hub.net_for(&a_ep);

        assert_eq!(net.peers().unwrap(), vec![b_ep.clone()]);

        let reply = net
            .ask(
                &b_ep,
                wire::encode(&Payload::Sealed(sealed)),
                Duration::from_secs(3),
            )
            .unwrap();
        let r = open_reply(&a.lock().unwrap(), &b.lock().unwrap(), &reply);
        assert_eq!(r.kind, Kind::Receipt);

        hub.set_online(&b_ep, false);
        assert!(net.peers().unwrap().is_empty());
        assert_eq!(
            net.send(&b_ep, vec![]),
            Err(crate::link::LinkError::Relay(dct_link::LinkError::Offline))
        );
    }

    #[test]
    fn a_new_mesh_takes_its_own_record_from_the_roster_when_it_is_in_one() {
        let (a, _b, v2) = pair_ab();
        let again = Mesh::new(keys(1), "改了名但名单里还是 A".into(), Some(v2));
        assert_eq!(again.me, a.me);
    }

    #[test]
    fn load_creates_keys_once_and_keeps_the_endpoint() {
        let t = tempfile::tempdir().unwrap();
        let first = Mesh::load(store::Store::at(t.path().join("mesh"))).unwrap();
        let second = Mesh::load(store::Store::at(t.path().join("mesh"))).unwrap();
        assert_eq!(first.endpoint(), second.endpoint());
        assert!(first.endpoint().starts_with(COMPUTER_PREFIX));
    }
}
