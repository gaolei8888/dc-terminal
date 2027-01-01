//! 自动派活：挑一台电脑，让它**新开**一个会话去做。规则见
//! `docs/superpowers/specs/2026-12-29-dct-global-dispatch-design.md`。
//!
//! 送活、回报、取消走的还是 `task` 那条先落盘再说的路，这里只多三样：
//! - 派活那头：问一圈（`RemoteCall` 里的 `TaskProbe`，只读）、挑、送 `Wire::Open`；
//! - 做活那头：收下、开会话、把座位（编号 + 目录）填上，之后跟指名派的一样；
//! - 两头都有的「此刻怎么样」，和给用户的消息。
use std::collections::HashSet;
use std::sync::Mutex;

use super::choose::{choose, Answer, Candidate, Choice, Need, Offer, Why, DEFAULT_AGENT};
use super::*;
use crate::proto::{ErrorCode, Request, Response, TaskNow, TaskPlace};

/// 排队的多久再挑一次；做着活的电脑多久问一声还在不在。
const EVERY_SECS: u64 = 60;
/// 会话开了这么久还没等到输入框，就当它停在要人点的画面上。
const OPEN_SECS: u64 = 60;
/// 连着几次没回音算联系不上。
pub(super) const LOST_AFTER: u32 = 3;
const MAX_NEWS: usize = 50;
/// 记得住多少个回绝过的编号。
const MAX_REFUSED: usize = 256;
const MAX_PROJECT_CHARS: usize = 255;

/// 派出去的一件里，自动派才有的那几项。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Auto {
    pub project: String,
    pub need: Need,
    pub agent: String,
    pub free_percent: Option<u8>,
    pub why: Vec<(String, Why)>,
    pub checked_at: u64,
    /// 第几次送出去。对方回绝过的那一次，晚到的重复信封不能再算数。
    pub attempt: u32,
    /// 已经告诉过用户的。
    pub told: Vec<Moment>,
}

/// 收到的一件里，要新开会话的才有。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Opened {
    pub agent: String,
    /// 项目名。文件夹开的时候才找：要看磁盘。
    #[serde(default)]
    pub project: String,
    /// 会话开好的时刻；0 = 还没开。
    pub at: u64,
}

/// 各告诉用户一次的那几件事。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Moment {
    Sent,
    Done,
    Failed,
    NeedsYou,
    Quiet,
    Lost,
}

/// 回绝过的：`(派活的电脑, 编号, 第几次, 为什么)`。只在内存里：重启之前的
/// 信封本来就会被丢掉。
pub(crate) type Refused = (String, String, u32, TaskRefusal);

/// 会话身上带的 key：哪台电脑派的哪一件。
pub(super) fn key(from: &str, id: &str) -> String {
    format!("{from}/{id}")
}

/// 文件夹最后一段。两种斜杠都认：项目可能在 Windows 上。
pub fn project_of(dir: &str) -> &str {
    dir.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or("")
}

impl Received {
    pub(super) fn not_opened(&mut self, why: &str) {
        self.result = Some(deliver::clean_text(why, 300));
        self.become_state(TaskState::Failed(TaskFail::NotOpened));
    }

    /// 该开会话、还没开。
    fn to_open(&self) -> bool {
        self.state == TaskState::Queued && self.open.as_ref().is_some_and(|o| o.at == 0)
    }
}

// ---------- 做活那头 ----------

impl Mesh {
    pub(super) fn refused(&self, from: &str, id: &str, attempt: u32) -> Option<TaskRefusal> {
        let hit = |r: &&Refused| r.0 == from && r.1 == id && attempt <= r.2;
        self.refused_tasks.iter().find(hit).map(|r| r.3.clone())
    }

    pub(super) fn refuse(&mut self, from: &str, id: &str, attempt: u32, why: TaskRefusal) -> Ack {
        if self.refused_tasks.len() >= MAX_REFUSED {
            self.refused_tasks.pop_front();
        }
        let r = (from.to_string(), id.to_string(), attempt, why.clone());
        self.refused_tasks.push_back(r);
        Ack::Refused { why }
    }

    /// 「在项目 X 里新开一个会话做这件事」。在 `Mesh` 锁里：只查、只记，
    /// 会话由投递线程去开（`open_tick`）。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn take_open(
        &mut self,
        from: &str,
        id: String,
        attempt: u32,
        project: &str,
        agent: &str,
        label: &str,
        body: &str,
    ) -> Option<Ack> {
        if let Some(r) = self.tasks.received.iter().find(|r| r.id == id && r.from == from) {
            return Some(Ack::Accepted { report: r.report() });
        }
        if let Some(why) = self.refused(from, &id, attempt) {
            return Some(Ack::Refused { why });
        }
        let inbox = self.inbox.clone()?;
        if inbox.settling() || inbox.draining() {
            return Some(Ack::Later);
        }
        let body = deliver::clean_body(body).ok().filter(|b| !b.trim().is_empty());
        let (Some(body), true) = (body, valid_id(&id)) else {
            return Some(self.refuse(from, &id, attempt, TaskRefusal::BadText));
        };
        if let Err(w) = self.may_open(from, project, inbox.as_ref()) {
            return Some(self.refuse(from, &id, attempt, TaskRefusal::Cannot(w)));
        }
        let r = Received {
            id: id.clone(),
            from: from.to_string(),
            from_label: deliver::clean_label(label),
            seat: Seat { id: 0, dir: String::new() },
            body,
            received_at: (self.clock)(),
            delivered_at: 0,
            state: TaskState::Queued,
            typing: false,
            unsure: false,
            seq: 1,
            acked: 1,
            result: None,
            nudged: false,
            tell_cancel: false,
            open: Some(Opened {
                agent: deliver::clean_label(agent),
                project: project.to_string(),
                at: 0,
            }),
            now: None,
        };
        self.journal.mesh(&format!("task_open_in from={from} id={id}"));
        let report = r.report();
        match self.commit_tasks(|b| b.received.push(r)) {
            Ok(()) => Some(Ack::Accepted { report }),
            Err(_) => Some(self.refuse(from, &id, attempt, TaskRefusal::NotSaved)),
        }
    }

    /// 还在组里，而且本机的开关开着。自己派给自己的不看开关：它管的是**别的**
    /// 电脑，坐在这台前面的人本来就能在这里开会话。
    pub(super) fn lets_in(&self, from: &str) -> bool {
        from == self.me.endpoint
            || (self.is_member(from) && self.store.as_ref().is_some_and(|s| s.remote_control()))
    }

    /// 开关、项目、这个项目里有没有人在干活。在锁里：不碰项目所在的磁盘。
    fn may_open(&self, from: &str, project: &str, inbox: &dyn deliver::Inbox) -> Result<(), Why> {
        if !self.lets_in(from) {
            return Err(Why::SwitchOff);
        }
        if !inbox.knows_project(project) {
            return Err(Why::NoProject);
        }
        // 派来的还没完：哪怕会话此刻停着等人，也占着这个项目。
        let held = |r: &Received| {
            !r.state.is_final() && r.open.as_ref().is_some_and(|o| o.project == project)
        };
        if busy_in(&inbox.sessions(), project) || self.tasks.received.iter().any(held) {
            return Err(Why::ProjectBusy);
        }
        Ok(())
    }
}

/// 这个项目里有没有正在干活（或者干到一半在等人）的会话。项目认的是名字。
pub fn busy_in(sessions: &[SessionInfo], project: &str) -> bool {
    sessions.iter().any(|s| {
        project_of(&s.dir) == project
            && matches!(s.state, SessionState::Working | SessionState::Asking)
    })
}

/// 投递线程的一拍，排在 `tick` 前面：该开的开、该停的停。找文件夹、起进程、
/// 拍快照都慢，所以在锁外做。
pub fn open_tick(mesh: &Mutex<Mesh>) {
    let Some(inbox) = lock(mesh).inbox.clone() else { return };
    if inbox.draining() || inbox.settling() {
        return;
    }
    let tagged = inbox.task_sessions();
    let (jobs, halts, over) = {
        let mut m = lock(mesh);
        m.settle_opened(inbox.as_ref());
        m.reseat(&tagged, &inbox.sessions());
        let all = &m.tasks.received;
        let jobs: Vec<Received> = all
            .iter()
            .filter(|r| r.to_open() && m.is_member(&r.from))
            // 开过了、只是还没存下：绝不再开一个。
            .filter(|r| !m.opened_tasks.contains_key(&(r.from.clone(), r.id.clone())))
            .cloned()
            .collect();
        let halts: Vec<Received> =
            all.iter().filter(|r| r.open.is_some() && r.tell_cancel).cloned().collect();
        let live: HashSet<String> =
            all.iter().filter(|r| !r.state.is_final()).map(|r| key(&r.from, &r.id)).collect();
        let over: Vec<u32> =
            tagged.iter().filter(|(_, k)| !live.contains(k)).map(|(id, _)| *id).collect();
        (jobs, halts, over)
    };
    over.into_iter().for_each(|id| inbox.task_over(id));
    for r in halts {
        // 先记上再停：停过一次就不再碰它，用户之后可能拿它接着用。
        let saved = lock(mesh).commit_tasks(|b| {
            for x in b.received.iter_mut().filter(|x| x.id == r.id && x.from == r.from) {
                x.tell_cancel = false;
            }
        });
        // 编号会换人：身上带着这件任务的 key 才是它。
        if saved.is_ok() && tagged.contains(&(r.seat.id, key(&r.from, &r.id))) {
            inbox.stop_session(r.seat.id);
        }
    }
    for r in jobs {
        let opening = r.open.as_ref().expect("to_open 看过了");
        let why = |w: Why| crate::i18n::msg::task_why(inbox.lang(), &w);
        let dir = inbox.find_project(&opening.project);
        // 收下之后开关可能又关了：开之前再看一眼。
        let allowed = lock(mesh).lets_in(&r.from);
        let opened = match dir {
            _ if !allowed => Err(why(Why::SwitchOff)),
            None => Err(why(Why::NoProject)),
            Some(d) => inbox.open_session(&d, &opening.agent, &key(&r.from, &r.id)),
        };
        let mut m = lock(mesh);
        m.journal.mesh(&format!("task_opened id={} ok={}", r.id, opened.is_ok()));
        // 先记在内存里再存盘：存不下也不会再开第二个。
        m.opened_tasks.insert((r.from.clone(), r.id.clone()), opened);
        m.settle_opened(inbox.as_ref());
    }
}

impl Received {
    fn sit(&mut self, id: u32, sessions: &[SessionInfo], now: u64) {
        self.seat.id = id;
        if let Some(s) = sessions.iter().find(|s| s.id == id) {
            self.seat.dir = s.dir.clone();
        }
        if let Some(o) = self.open.as_mut().filter(|o| o.at == 0) {
            o.at = now;
        }
        if self.state.is_final() {
            // 开到一半被取消了：开出来的这个要停掉。
            self.tell_cancel = true;
        } else {
            // 让派活那头知道是几号会话。
            self.seq += 1;
        }
    }
}

impl Mesh {
    /// 把开会话的结果记进任务记录。存不下就留在内存里，下一拍再记。
    fn settle_opened(&mut self, inbox: &dyn deliver::Inbox) {
        if self.opened_tasks.is_empty() {
            return;
        }
        let (now, sessions) = ((self.clock)(), inbox.sessions());
        let opened = self.opened_tasks.clone();
        let saved = self.commit_tasks(|b| {
            for ((from, id), r) in opened {
                let x = b.received.iter_mut().find(|x| x.id == id && x.from == from);
                let Some(x) = x.filter(|x| x.seat.id == 0) else { continue };
                match r {
                    Ok(n) => x.sit(n, &sessions, now),
                    Err(e) if !x.state.is_final() => x.not_opened(&e),
                    Err(_) => {}
                }
            }
        });
        if saved.is_ok() {
            self.opened_tasks.clear();
        }
    }

    /// 按会话身上的 key 认座位：开完没来得及记的，和重启后换了编号的。
    fn reseat(&mut self, tagged: &[(u32, String)], sessions: &[SessionInfo]) {
        let now = (self.clock)();
        let _ = self.commit_tasks(|b| {
            for r in b.received.iter_mut().filter(|r| r.open.is_some() && !r.state.is_final()) {
                let k = key(&r.from, &r.id);
                if tagged.iter().any(|(id, t)| *t == k && *id == r.seat.id) {
                    continue;
                }
                if let Some((id, _)) = tagged.iter().find(|(_, t)| *t == k) {
                    r.sit(*id, sessions, now);
                }
            }
        });
    }
}

/// 做活的会话此刻怎么样。变了就加一号，走回报那条路告诉派活的电脑。
pub(super) fn watch(
    r: &mut Received,
    sessions: &[SessionInfo],
    idle: &HashMap<u32, u64>,
    now: u64,
) {
    let Some(s) = r.seat.find(sessions) else { return };
    let waits = matches!(s.state, SessionState::Asking | SessionState::Failed);
    let next = match r.state {
        TaskState::Queued => {
            let late = |o: &Opened| o.at != 0 && now.saturating_sub(o.at) >= OPEN_SECS;
            let stuck = r.open.as_ref().is_some_and(|o| waits || late(o));
            stuck.then_some(TaskNow::NeedsYou)
        }
        TaskState::Delivered if waits => Some(TaskNow::NeedsYou),
        TaskState::Delivered => {
            let quiet = idle.get(&s.id).is_some_and(|t| {
                now.saturating_sub((*t).max(r.delivered_at)) >= NUDGE_SECS
            });
            if s.state == SessionState::Working {
                Some(TaskNow::Working)
            } else if r.nudged && quiet {
                Some(TaskNow::Quiet)
            } else if r.now == Some(TaskNow::NeedsYou) {
                // 问题答完了，还没动起来。
                Some(TaskNow::Working)
            } else {
                r.now
            }
        }
        _ => None,
    };
    if next != r.now {
        r.now = next;
        r.seq += 1;
    }
}

// ---------- 派活那头 ----------

/// `dct task "要做什么" -p 项目`：先记下来，再挑。
#[allow(clippy::too_many_arguments)]
pub fn create(
    mesh: &Mutex<Mesh>,
    net: &dyn Net,
    text: &str,
    project: &str,
    need: Need,
    timeout_s: u64,
    from_session: Option<u32>,
) -> Result<(TaskView, TaskReach), MeshProblem> {
    let project = deliver::clean_text(project_of(project), MAX_PROJECT_CHARS);
    if project.is_empty() {
        return Err(MeshProblem::EmptyText);
    }
    let id = {
        let mut m = lock(mesh);
        if m.roster.is_none() {
            return Err(MeshProblem::NotLoggedIn);
        }
        let auto = Auto { project, need, ..Auto::default() };
        m.new_sent("", "", text, timeout_s, from_session, Some(auto))?.id
    };
    let reach = place(mesh, net, &id, false);
    let m = lock(mesh);
    let s = m.tasks.sent.iter().find(|s| s.id == id);
    s.map(|s| (m.view_sent(s), reach)).ok_or(MeshProblem::NoSuchTask(id))
}

/// 正在挑的那一件。命令行和后台都会来挑，同一件不能同时挑两台。
struct Placing<'a>(&'a Mutex<Mesh>, String);

impl Drop for Placing<'_> {
    fn drop(&mut self) {
        lock(self.0).placing.remove(&self.1);
    }
}

fn place(mesh: &Mutex<Mesh>, net: &dyn Net, id: &str, tell: bool) -> TaskReach {
    let (auto, members, me) = {
        let mut m = lock(mesh);
        let s = m.tasks.sent.iter().find(|s| s.id == id && s.state == TaskState::Waiting);
        let Some(auto) = s.and_then(|s| s.auto.clone()) else { return TaskReach::NoAnswer };
        let Some(r) = &m.roster else { return TaskReach::NoAnswer };
        let members: Vec<(String, String)> =
            r.roster.members.iter().map(|x| (x.name.clone(), x.endpoint.clone())).collect();
        if !m.placing.insert(id.to_string()) {
            return TaskReach::NoAnswer;
        }
        (auto, members, m.me.endpoint.clone())
    };
    let _one = Placing(mesh, id.to_string());
    let mut all = ask_all(mesh, net, &auto, &members, &me);
    loop {
        let (why, fail) = match choose(&all, &auto.need, DEFAULT_AGENT) {
            Choice::Go(p) => {
                let to = members[p.index].1.clone();
                let wire = lock(mesh).commit_tasks(|b| {
                    let s = b.sent.iter_mut().find(|s| s.id == id)?;
                    if s.state != TaskState::Waiting {
                        return None;
                    }
                    let a = s.auto.as_mut()?;
                    a.agent = p.agent.clone();
                    a.free_percent = p.free_percent;
                    a.attempt += 1;
                    a.why.clear();
                    s.to = to.clone();
                    // 先存下「派给了谁」再送：回信丢了只会再找同一台。
                    s.state = TaskState::Pending;
                    Some(assign_wire(s))
                });
                let Ok(Some(wire)) = wire else { return TaskReach::NoAnswer };
                let reach = exchange(mesh, net, &to, &wire, tell).err();
                // 那台明说眼下不行（别人抢先了一步）：换下一台。
                let back = lock(mesh).waiting_why(id);
                match back {
                    Some(w) => {
                        all[p.index].answer = Answer::No(w);
                        continue;
                    }
                    None => return reach.unwrap_or(TaskReach::Yes),
                }
            }
            Choice::Wait(w) => (w, false),
            // 已经在排队的，不因为某台恰好断了一下网就算失败。
            Choice::No(w) => {
                let blink = auto.checked_at != 0 && w.iter().any(|(_, w)| *w == Why::Offline);
                (w, !blink)
            }
        };
        let mut m = lock(mesh);
        let now = (m.clock)();
        let _ = m.commit_tasks(|b| {
            let Some(s) = b.sent.iter_mut().find(|s| s.id == id) else { return };
            if s.state != TaskState::Waiting {
                return;
            }
            if let Some(a) = s.auto.as_mut() {
                a.why = why;
                a.checked_at = now;
            }
            if fail {
                s.state = TaskState::Failed(TaskFail::NoComputer);
                s.tell_overdue = false;
                s.tell_result = tell && s.from.is_some();
            }
        });
        return TaskReach::Yes;
    }
}

impl Mesh {
    fn waiting_why(&self, id: &str) -> Option<Why> {
        let s = self.tasks.sent.iter().find(|s| s.id == id)?;
        if s.state != TaskState::Waiting {
            return None;
        }
        s.auto.as_ref()?.why.first().map(|(_, w)| w.clone())
    }
}

/// 别的电脑的回话要存下、要显示：先洗干净、截短。
fn clean_offer(mut o: Offer) -> Offer {
    o.os = deliver::clean_agent(&o.os);
    deliver::clean_machine(&mut o.machine);
    o.agents.truncate(deliver::MAX_LOAD_LIST);
    for a in &mut o.agents {
        a.name = deliver::clean_agent(&a.name);
    }
    o.last_agent = o.last_agent.map(|a| deliver::clean_agent(&a));
    o
}

/// 每台都问一句，并排问，不攥着锁。顺序跟 `members` 一样。
fn ask_all(
    mesh: &Mutex<Mesh>,
    net: &dyn Net,
    auto: &Auto,
    members: &[(String, String)],
    me: &str,
) -> Vec<Candidate> {
    let inbox = lock(mesh).inbox.clone();
    let ask = |name: &str, ep: &str| {
        // 指名了别的电脑就不用问这台。
        if auto.need.on.as_ref().is_some_and(|on| on != name) {
            return Answer::No(Why::NoSuchComputer);
        }
        if ep == me {
            return match &inbox {
                Some(i) => Answer::Offer(i.offer(&auto.project)),
                None => Answer::No(Why::Restarting),
            };
        }
        let req = Request::TaskProbe { project: auto.project.clone() };
        match crate::mesh::call_remote(mesh, net, name, req) {
            Response::TaskOffer(o) => Answer::Offer(clean_offer(o)),
            Response::Error(ErrorCode::RemoteControlOff) => Answer::No(Why::SwitchOff),
            // 旧版读不出这条请求，答的是「不许」（`take_remote_call`）。
            Response::Error(ErrorCode::RemoteForbidden) => Answer::No(Why::NeedsUpdate),
            _ => Answer::No(Why::Offline),
        }
    };
    std::thread::scope(|s| {
        let hs: Vec<_> = members
            .iter()
            .map(|(name, ep)| {
                let ask = &ask;
                let h = s.spawn(move || ask(name, ep));
                (name, ep, h)
            })
            .collect();
        hs.into_iter()
            .map(|(name, ep, h)| Candidate {
                name: name.clone(),
                is_me: ep == me,
                answer: h.join().unwrap_or(Answer::No(Why::Offline)),
            })
            .collect()
    })
}

/// 派活那条慢线程的一拍：排队的再挑一遍，做着活的电脑问一声还在不在。
pub fn place_tick(mesh: &Mutex<Mesh>, net: &dyn Net, asked_at: &mut u64) {
    let (waiting, peers) = {
        let m = lock(mesh);
        if m.inbox.as_ref().is_none_or(|i| i.draining() || i.settling()) {
            return;
        }
        let now = (m.clock)();
        let due = |s: &&Sent| {
            s.state == TaskState::Waiting
                && s.auto.as_ref().is_some_and(|a| now >= a.checked_at + EVERY_SECS)
        };
        let waiting: Vec<String> =
            m.tasks.sent.iter().filter(due).map(|s| s.id.clone()).collect();
        let mut peers = HashSet::new();
        if now >= *asked_at + EVERY_SECS {
            *asked_at = now;
            let open = m.tasks.sent.iter().filter(|s| !s.state.is_final());
            peers.extend(open.map(|s| s.to.clone()));
            peers.retain(|p| !p.is_empty() && *p != m.me.endpoint);
        }
        (waiting, peers)
    };
    std::thread::scope(|s| {
        for to in peers {
            s.spawn(move || {
                let ok = exchange(mesh, net, &to, &Wire::Ping, false).is_ok();
                let mut m = lock(mesh);
                if ok {
                    m.missed.remove(&to);
                } else {
                    *m.missed.entry(to).or_default() += 1;
                }
            });
        }
    });
    for id in waiting {
        place(mesh, net, &id, true);
    }
}

// ---------- 告诉用户 ----------

impl Mesh {
    pub(super) fn place_of(&self, s: &Sent) -> Option<Box<TaskPlace>> {
        let a = s.auto.as_ref()?;
        Some(Box::new(TaskPlace {
            project: a.project.clone(),
            computer: (!s.to.is_empty()).then(|| self.peer_name(&s.to)),
            free_percent: a.free_percent,
            why: a.why.clone(),
        }))
    }

    /// 自动派的活有了新情况，该说的话。**先记「说过了」再说**：宁可漏一句，
    /// 不说两遍。底栏那一份一起存下，等看板来取；返回的这一份发手机。
    pub fn task_news(&mut self) -> Vec<String> {
        let Some(lang) = self.inbox.as_ref().map(|i| i.lang()) else { return Vec::new() };
        let mut new: Vec<(String, Vec<Moment>, Vec<String>)> = Vec::new();
        for s in &self.tasks.sent {
            let Some(a) = &s.auto else { continue };
            let v = self.view_sent(s);
            let fresh: Vec<Moment> =
                moments(&v).into_iter().filter(|m| !a.told.contains(m)).collect();
            if !fresh.is_empty() {
                let texts = fresh.iter().map(|m| crate::i18n::msg::task_news(lang, &v, *m));
                new.push((s.id.clone(), fresh.clone(), texts.collect()));
            }
        }
        if new.is_empty() {
            return Vec::new();
        }
        let saved = self.commit_tasks(|b| {
            for (id, fresh, texts) in &new {
                let s = b.sent.iter_mut().find(|s| s.id == *id);
                if let Some(a) = s.and_then(|s| s.auto.as_mut()) {
                    a.told.extend(fresh);
                }
                b.news.extend(texts.iter().cloned());
            }
            let extra = b.news.len().saturating_sub(MAX_NEWS);
            b.news.drain(..extra);
        });
        match saved {
            Ok(()) => new.into_iter().flat_map(|(_, _, t)| t).collect(),
            Err(_) => Vec::new(),
        }
    }

    /// 看板来取底栏要说的话，拿走就没有了。
    pub fn take_task_news(&mut self) -> Vec<String> {
        if self.tasks.news.is_empty() {
            return Vec::new();
        }
        self.commit_tasks(|b| std::mem::take(&mut b.news)).unwrap_or_default()
    }
}

fn moments(v: &TaskView) -> Vec<Moment> {
    match v.state {
        TaskState::Done => vec![Moment::Done],
        TaskState::Failed(_) => vec![Moment::Failed],
        TaskState::Cancelled | TaskState::Waiting => vec![],
        _ if v.lost => vec![Moment::Lost],
        TaskState::Pending => vec![],
        TaskState::Queued | TaskState::Delivered => {
            let mut m = vec![Moment::Sent];
            m.extend(match v.now {
                Some(TaskNow::NeedsYou) => Some(Moment::NeedsYou),
                Some(TaskNow::Quiet) => Some(Moment::Quiet),
                _ => None,
            });
            m
        }
    }
}

pub fn open_tick_catching(mesh: &Mutex<Mesh>) {
    catching(mesh, "task_open", || open_tick(mesh));
}

pub fn place_tick_catching(mesh: &Mutex<Mesh>, net: &dyn Net, asked_at: &mut u64) {
    catching(mesh, "task_place", || place_tick(mesh, net, asked_at));
}

#[cfg(test)]
mod tests;
