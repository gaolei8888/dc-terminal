//! 挑电脑。纯函数：同样的情况永远挑出同一台。规则见 spec「怎么挑电脑」。
use std::cmp::Reverse;

use serde::{Deserialize, Serialize};

use crate::sys::load::MachineLoad;

/// 没指定、也没有上次用的，就用它（spec「用起来的样子」）。
pub const DEFAULT_AGENT: &str = "claude";

/// `--on` / `--gpu` / `--os` / `--agent`。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Need {
    pub on: Option<String>,
    pub gpu: bool,
    /// `std::env::consts::OS` 的写法：macos / linux / windows。
    pub os: Option<String>,
    pub agent: Option<String>,
}

/// 一台电脑上一个能自动派活的 agent。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentOffer {
    pub name: String,
    /// `None` = 问不出来（没有查登录的命令，或者命令没跑成）。
    pub signed_in: Option<bool>,
}

/// 一台电脑对「这个项目你现在能接吗」的回答。数字都是刚读的。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Offer {
    pub os: String,
    pub machine: MachineLoad,
    pub agents: Vec<AgentOffer>,
    /// 这台在这个项目里上次用的 agent；没用过就是 `None`（**不**拿全局的凑）。
    pub last_agent: Option<String>,
    pub has_project: bool,
    pub project_busy: bool,
    /// 整台电脑上正在干活的会话数。
    pub working: u32,
    pub restarting: bool,
}

/// 一台电脑为什么没选上。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Why {
    NoSuchComputer,
    Offline,
    SwitchOff,
    NeedsUpdate,
    NoProject,
    NoGpu,
    WrongOs,
    NoAgent(String),
    NotSignedIn(String),
    Restarting,
    ProjectBusy,
    LowMemory(u8),
}

impl Why {
    /// 等一等就会好：排队，不算失败。
    pub fn waits(&self) -> bool {
        matches!(self, Why::Restarting | Why::ProjectBusy | Why::LowMemory(_))
    }
}

/// 空闲内存低于这个数就不接新活。
pub const MIN_FREE_PERCENT: u8 = 15;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    Offer(Offer),
    /// 没问到，原因是 `Offline` / `SwitchOff` / `NeedsUpdate`。
    No(Why),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub name: String,
    pub is_me: bool,
    pub answer: Answer,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pick {
    /// 在 `candidates` 里的下标。
    pub index: usize,
    pub agent: String,
    pub free_percent: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choice {
    Go(Pick),
    /// 有电脑只是眼下忙：排队。
    Wait(Vec<(String, Why)>),
    No(Vec<(String, Why)>),
}

/// 这台上该用哪个 agent。上次用的那个不能自动派活（没有就绪标记）就不算数。
fn agent_for(offer: &Offer, need: &Need, default_agent: &str) -> String {
    need.agent
        .clone()
        .or_else(|| {
            offer
                .last_agent
                .clone()
                .filter(|a| offer.agents.iter().any(|o| o.name == *a))
        })
        .unwrap_or_else(|| default_agent.to_string())
}

/// 一台电脑行不行。检查的顺序就是 spec 里的顺序，报的是第一条不满足的。
fn check(c: &Candidate, need: &Need, default_agent: &str) -> Result<String, Why> {
    let o = match &c.answer {
        Answer::No(w) => return Err(w.clone()),
        Answer::Offer(o) => o,
    };
    if !o.has_project {
        return Err(Why::NoProject);
    }
    if need.gpu && o.machine.gpu.is_none() {
        return Err(Why::NoGpu);
    }
    if need.os.as_ref().is_some_and(|os| *os != o.os) {
        return Err(Why::WrongOs);
    }
    let agent = agent_for(o, need, default_agent);
    match o.agents.iter().find(|a| a.name == agent) {
        None => return Err(Why::NoAgent(agent)),
        // 问不出来（`None`）不拦：拦了就是拿「不知道」当「没登录」。
        Some(a) if a.signed_in == Some(false) => return Err(Why::NotSignedIn(agent)),
        Some(_) => {}
    }
    if o.restarting {
        return Err(Why::Restarting);
    }
    if o.project_busy {
        return Err(Why::ProjectBusy);
    }
    match o.machine.mem_free_percent {
        Some(f) if f < MIN_FREE_PERCENT => Err(Why::LowMemory(f)),
        _ => Ok(agent),
    }
}

pub fn choose(candidates: &[Candidate], need: &Need, default_agent: &str) -> Choice {
    if let Some(on) = &need.on {
        if !candidates.iter().any(|c| c.name == *on) {
            return Choice::No(vec![(on.clone(), Why::NoSuchComputer)]);
        }
    }
    let mut fit = Vec::new();
    let mut out = Vec::new();
    for (index, c) in candidates.iter().enumerate() {
        if need.on.as_ref().is_some_and(|on| *on != c.name) {
            continue;
        }
        match (check(c, need, default_agent), &c.answer) {
            (Ok(agent), Answer::Offer(o)) => {
                // 读不到的内存、负载排在读得到的后面。名字只为了让平局也有定数。
                let rank = (
                    o.working,
                    Reverse(o.machine.mem_free_percent),
                    o.machine.load_percent.unwrap_or(u32::MAX),
                    !c.is_me,
                    c.name.clone(),
                );
                let pick = Pick { index, agent, free_percent: o.machine.mem_free_percent };
                fit.push((rank, pick));
            }
            (Ok(_), Answer::No(w)) => out.push((c.name.clone(), w.clone())),
            (Err(w), _) => out.push((c.name.clone(), w)),
        }
    }
    if let Some((_, pick)) = fit.into_iter().min_by(|a, b| a.0.cmp(&b.0)) {
        return Choice::Go(pick);
    }
    if out.iter().any(|(_, w)| w.waits()) {
        Choice::Wait(out)
    } else {
        Choice::No(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sys::load::Gpu;

    fn offer() -> Offer {
        Offer {
            os: "linux".into(),
            machine: MachineLoad {
                mem_free_percent: Some(50),
                load_percent: Some(50),
                ..MachineLoad::default()
            },
            agents: vec![
                AgentOffer { name: "claude".into(), signed_in: Some(true) },
                AgentOffer { name: "codex".into(), signed_in: None },
            ],
            last_agent: None,
            has_project: true,
            project_busy: false,
            working: 1,
            restarting: false,
        }
    }

    fn pc(name: &str, f: impl FnOnce(&mut Offer)) -> Candidate {
        let mut o = offer();
        f(&mut o);
        Candidate { name: name.into(), is_me: name == "me", answer: Answer::Offer(o) }
    }

    fn no(name: &str, w: Why) -> Candidate {
        Candidate { name: name.into(), is_me: false, answer: Answer::No(w) }
    }

    fn picked(c: &[Candidate], need: &Need) -> (String, String) {
        match choose(c, need, "claude") {
            Choice::Go(p) => (c[p.index].name.clone(), p.agent),
            other => panic!("该挑得出来：{other:?}"),
        }
    }

    #[test]
    fn every_reason_to_leave_a_computer_out() {
        let any = Need::default();
        let gpu = Need { gpu: true, ..Need::default() };
        let mac = Need { os: Some("macos".into()), ..Need::default() };
        let kimi = Need { agent: Some("kimi".into()), ..Need::default() };
        let cases: Vec<(Candidate, &Need, Why)> = vec![
            (no("a", Why::Offline), &any, Why::Offline),
            (no("a", Why::SwitchOff), &any, Why::SwitchOff),
            (no("a", Why::NeedsUpdate), &any, Why::NeedsUpdate),
            (pc("a", |o| o.has_project = false), &any, Why::NoProject),
            (pc("a", |_| {}), &gpu, Why::NoGpu),
            (pc("a", |_| {}), &mac, Why::WrongOs),
            (pc("a", |_| {}), &kimi, Why::NoAgent("kimi".into())),
            (
                pc("a", |o| o.agents[0].signed_in = Some(false)),
                &any,
                Why::NotSignedIn("claude".into()),
            ),
            (pc("a", |o| o.restarting = true), &any, Why::Restarting),
            (pc("a", |o| o.project_busy = true), &any, Why::ProjectBusy),
            (pc("a", |o| o.machine.mem_free_percent = Some(14)), &any, Why::LowMemory(14)),
        ];
        for (c, need, why) in cases {
            let want = vec![("a".to_string(), why.clone())];
            let got = choose(&[c], need, "claude");
            let want = if why.waits() { Choice::Wait(want) } else { Choice::No(want) };
            assert_eq!(got, want);
        }
    }

    #[test]
    fn the_first_unmet_rule_is_the_one_reported() {
        let c = pc("a", |o| {
            o.has_project = false;
            o.project_busy = true;
        });
        assert_eq!(
            choose(&[c], &Need::default(), "claude"),
            Choice::No(vec![("a".into(), Why::NoProject)])
        );
    }

    #[test]
    fn each_ranking_level_decides_when_the_ones_above_tie() {
        let any = Need::default();
        // 会话少的赢，哪怕内存少、负载高。
        let c = [
            pc("me", |o| o.machine.mem_free_percent = Some(90)),
            pc("b", |o| {
                o.working = 0;
                o.machine.mem_free_percent = Some(20);
                o.machine.load_percent = Some(300);
            }),
        ];
        assert_eq!(picked(&c, &any).0, "b");
        // 会话一样：内存多的赢，哪怕负载高。
        let c = [
            pc("me", |_| {}),
            pc("b", |o| {
                o.machine.mem_free_percent = Some(51);
                o.machine.load_percent = Some(300);
            }),
        ];
        assert_eq!(picked(&c, &any).0, "b");
        // 内存也一样：负载低的赢。
        let c = [pc("me", |_| {}), pc("b", |o| o.machine.load_percent = Some(49))];
        assert_eq!(picked(&c, &any).0, "b");
        // 全一样：本机。
        let c = [pc("b", |_| {}), pc("me", |_| {})];
        assert_eq!(picked(&c, &any).0, "me");
        // 都不是本机：按名字，顺序换了结果不变。
        let (x, y) = (pc("x", |_| {}), pc("y", |_| {}));
        assert_eq!(picked(&[x.clone(), y.clone()], &any).0, "x");
        assert_eq!(picked(&[y, x], &any).0, "x");
    }

    #[test]
    fn unknown_numbers_do_not_exclude_but_rank_last() {
        let c = [
            pc("me", |o| o.machine = MachineLoad::default()),
            pc("b", |o| o.machine.mem_free_percent = Some(15)),
        ];
        assert_eq!(picked(&c, &Need::default()).0, "b");
        assert_eq!(picked(&c[..1], &Need::default()).0, "me");
    }

    #[test]
    fn the_agent_is_asked_for_then_last_used_then_the_default() {
        let any = Need::default();
        let codex = Need { agent: Some("codex".into()), ..Need::default() };
        assert_eq!(picked(&[pc("a", |_| {})], &any).1, "claude");
        assert_eq!(picked(&[pc("a", |o| o.last_agent = Some("codex".into()))], &any).1, "codex");
        // 上次用的不能自动派活：退回默认的，不拿它拦这台。
        assert_eq!(picked(&[pc("a", |o| o.last_agent = Some("shell".into()))], &any).1, "claude");
        assert_eq!(picked(&[pc("a", |_| {})], &codex).1, "codex");
    }

    #[test]
    fn on_looks_at_that_computer_only_by_the_same_rules() {
        let on = |n: &str| Need { on: Some(n.into()), ..Need::default() };
        let c = [pc("me", |o| o.working = 0), pc("b", |o| o.project_busy = true)];
        assert_eq!(
            choose(&c, &on("b"), "claude"),
            Choice::Wait(vec![("b".into(), Why::ProjectBusy)])
        );
        assert_eq!(
            choose(&c, &on("nope"), "claude"),
            Choice::No(vec![("nope".into(), Why::NoSuchComputer)])
        );
    }

    /// 一台关机、一台在忙：等忙的那台，不因为关机那台就整个失败。
    #[test]
    fn one_busy_computer_is_enough_to_wait() {
        let c = [no("off", Why::Offline), pc("b", |o| o.project_busy = true)];
        assert!(matches!(choose(&c, &Need::default(), "claude"), Choice::Wait(w) if w.len() == 2));
    }

    #[test]
    fn a_gpu_satisfies_gpu() {
        let c = [pc("a", |o| o.machine.gpu = Some(Gpu::default()))];
        let gpu = Need { gpu: true, os: Some("linux".into()), ..Need::default() };
        assert_eq!(picked(&c, &gpu).0, "a");
    }
}
