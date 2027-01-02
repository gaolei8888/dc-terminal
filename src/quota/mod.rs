//! 各家的额度还剩多少：看板顶上那一行和 `dct quota`。
//!
//! 数从四种地方来（[`rule::QuotaRule`]），规则写在 profile 的 TOML 里：
//! - [`hook`]：claude 刷新底栏时顺手交过来的；
//! - [`jsonl`]：codex 自己的会话记录；
//! - [`http`]：带这一家自己的密钥去问；
//! - [`command`]：跑 agent 自己的「查额度」命令。
//!
//! [`watch`] 在守护进程的后台线程里读，界面和命令行只读它手上现成的那一份。
//! 绝不读 agent 的登录凭据，绝不为了查额度去问模型。
pub mod cli;
pub mod command;
pub mod hook;
pub mod http;
pub mod jsonl;
pub mod rule;
pub mod watch;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 两次读到的重置时间差在这以内就是同一个窗口：codex 每次现算，会差出几秒。
pub const SAME_RESET_SECS: u64 = 600;
/// 到这两档各提醒一次；看板上从这两档起变黄、变红。
pub const WARN_AT: u32 = 80;
pub const ALARM_AT: u32 = 95;
/// 数字多久没更新就变灰。
pub const STALE_SECS: u64 = 30 * 60;

/// 一个额度窗口的一次读数。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Window {
    /// 来源自己的叫法（`five_hour`、`primary`……），只用来认「是不是同一个」。
    pub id: String,
    /// 窗口多长（分钟）；来源没说就是 `None`。
    #[serde(default)]
    pub minutes: Option<u32>,
    /// 已经用掉的百分比，去掉小数（79.6 写 79：还没到 80）。
    pub used: u32,
    /// 什么时候重置，unix 秒；来源没给就是 `None`，不猜。
    #[serde(default)]
    pub resets_at: Option<u64>,
    /// 这个数是什么时候的，unix 秒。
    pub read_at: u64,
}

impl Window {
    /// 重置时间已经过了：手上这个百分比作废。
    pub fn expired(&self, now: u64) -> bool {
        self.resets_at.is_some_and(|r| r <= now)
    }
}

/// 一份余额。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Balance {
    /// 百万分之一块：协议里不放浮点。
    pub micros: i64,
    /// `CNY`、`USD`……
    pub currency: String,
    pub read_at: u64,
}

impl Balance {
    /// `¥36`。看板上 `short`：十块以上去掉零头；别处写到分。往小里截，不四舍
    /// 五入——36.99 写成 37 是多报了。
    pub fn amount(&self, short: bool) -> String {
        let sign = if self.micros < 0 { "-" } else { "" };
        let cents = self.micros.unsigned_abs() / 10_000;
        let symbol = match self.currency.as_str() {
            "CNY" => "¥".to_string(),
            "USD" => "$".to_string(),
            other => format!("{other} "),
        };
        if cents == 0 && self.micros == 0 {
            format!("{symbol}0")
        } else if short && cents >= 1000 {
            format!("{sign}{symbol}{}", cents / 100)
        } else {
            format!("{sign}{symbol}{}.{:02}", cents / 100, cents % 100)
        }
    }
}

/// 为什么没有数（或者为什么数停在那儿不动了）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum QuotaProblem {
    /// 这一家没有公开的查法。
    NotOffered,
    /// 这种读法在 Windows 上还没做。
    NotOnWindows,
    /// 还没配密钥。
    NoKey,
    /// 密钥不被接受（401）。换了密钥才会再查。
    KeyRefused,
    Unreachable,
    Status(u16),
    /// 回来了，但里面没有额度数字（多半是没设上限）。
    NothingInAnswer,
    /// 还没读到过：这个 agent 在 dct 里答过一句话之后才有。
    NotYet,
    /// `[quota]` 这一段写坏了。
    BadRule(String),
}

/// 一家的额度，给界面和命令行看的。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuotaItem {
    /// 在哪台电脑上。`None` = 本机；这一版只有本机。
    #[serde(default)]
    pub machine: Option<String>,
    pub profile: String,
    /// 显示名，守护进程按请求里的语言选好。
    pub label: String,
    pub windows: Vec<Window>,
    pub balances: Vec<Balance>,
    pub problem: Option<QuotaProblem>,
}

impl QuotaItem {
    /// 看板上该写哪个窗口：没过重置时间的里面用得最多的那个；一样多就取更晚
    /// 重置的（两个都满了，得等后一个）。全都过了重置时间就随便给一个过了的，
    /// 由画的那边写「已重置」。
    pub fn tightest(&self, now: u64) -> Option<&Window> {
        self.windows
            .iter()
            .max_by_key(|w| (!w.expired(now), w.used, w.resets_at))
    }

    /// 余额写哪一份：第一份不是零的；都是零就第一份。
    pub fn main_balance(&self) -> Option<&Balance> {
        self.balances
            .iter()
            .find(|b| b.micros != 0)
            .or(self.balances.first())
    }

    /// 有没有东西可写在那一行上。
    pub fn has_reading(&self) -> bool {
        !self.windows.is_empty() || !self.balances.is_empty()
    }
}

/// 到档提醒。`id` 只增不减（重启守护进程也是），界面靠它认「说过没有」。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuotaNotice {
    pub id: u64,
    pub at: u64,
    pub profile: String,
    pub label: String,
    pub window: Window,
}

/// [`crate::proto::Request::Quota`] 的回答。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuotaView {
    pub items: Vec<QuotaItem>,
    /// 最近几条到档提醒，旧的在前。
    pub notices: Vec<QuotaNotice>,
}

/// 点号分段取值；`*` 展开数组。
pub(crate) fn at<'a>(v: &'a Value, path: &str) -> Vec<&'a Value> {
    path.split('.').fold(vec![v], |found, seg| {
        found
            .into_iter()
            .flat_map(|v| match (seg, v) {
                ("*", Value::Array(a)) => a.iter().collect(),
                _ => v.get(seg).into_iter().collect::<Vec<_>>(),
            })
            .collect()
    })
}

/// 百分比去掉小数。负数、不是数的不要；大得离谱的封在 999。
/// 加的那一点是补浮点误差：82.0 存成 81.9999999 的时候别变成 81。
pub(crate) fn percent(v: f64) -> Option<u32> {
    (v.is_finite() && v >= 0.0).then(|| (v + 1e-6).floor().min(999.0) as u32)
}

fn same_reset(a: Option<u64>, b: Option<u64>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a.abs_diff(b) <= SAME_RESET_SECS,
        (None, None) => true,
        _ => false,
    }
}

/// 把新读数并进旧的，**旧读数绝不盖掉新的**。好几个会话会同时交读数，其中
/// 闲着的那个交的是它上次回答时的老数字。
///
/// `timed`：新读数的 `read_at` 是数字本身的时间。不是的话（只知道「刚交过来」），
/// 同一个窗口里用量只涨不跌，涨了才算新的。
pub fn merge(old: &[Window], new: &[Window], timed: bool) -> Vec<Window> {
    let newest = new.iter().map(|w| w.read_at).max().unwrap_or(0);
    // 新读数里没有的窗口先留着，除非它到新读数那一刻已经重置过了。
    let mut out: Vec<Window> = old
        .iter()
        .filter(|o| new.iter().all(|n| n.id != o.id) && !o.expired(newest))
        .cloned()
        .collect();
    for n in new {
        let keep_old = old.iter().find(|o| o.id == n.id).filter(|o| {
            if timed && o.read_at != n.read_at {
                return o.read_at > n.read_at;
            }
            if same_reset(o.resets_at, n.resets_at) {
                return o.used >= n.used;
            }
            o.resets_at > n.resets_at
        });
        out.push(keep_old.unwrap_or(n).clone());
    }
    out.sort_by(|a, b| (a.minutes, &a.id).cmp(&(b.minutes, &b.id)));
    out
}

/// 已经提醒过的：同一家、同一个窗口、同一次重置。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fired {
    pub profile: String,
    pub window: String,
    #[serde(default)]
    pub resets_at: Option<u64>,
    pub level: u32,
}

/// 这一家此刻该提醒哪几个窗口，并记进 `fired`。一次跳过两档只报一次。
pub fn due(fired: &mut Vec<Fired>, profile: &str, windows: &[Window], now: u64) -> Vec<Window> {
    // 早就重置了的记录没用了。
    fired.retain(|f| f.resets_at.is_none_or(|r| r + 86_400 > now));
    let mut out = Vec::new();
    for w in windows.iter().filter(|w| !w.expired(now)) {
        let seen = fired.iter().position(|f| {
            f.profile == profile && f.window == w.id && same_reset(f.resets_at, w.resets_at)
        });
        let level = match w.used {
            u if u >= ALARM_AT => ALARM_AT,
            u if u >= WARN_AT => WARN_AT,
            _ => {
                // 没有重置时间的窗口只能靠「掉回 80% 以下」认出新的一轮。
                if let (Some(i), None) = (seen, w.resets_at) {
                    fired.remove(i);
                }
                continue;
            }
        };
        match seen {
            Some(i) if fired[i].level >= level => continue,
            Some(i) => fired[i].level = level,
            None => fired.push(Fired {
                profile: profile.into(),
                window: w.id.clone(),
                resets_at: w.resets_at,
                level,
            }),
        }
        out.push(w.clone());
    }
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) const NOW: u64 = 1_798_800_000;

    pub(crate) fn win(id: &str, used: u32, resets_at: Option<u64>, read_at: u64) -> Window {
        Window {
            id: id.into(),
            minutes: None,
            used,
            resets_at,
            read_at,
        }
    }

    pub(crate) fn item(windows: Vec<Window>) -> QuotaItem {
        QuotaItem {
            machine: None,
            profile: "p".into(),
            label: "P".into(),
            windows,
            balances: vec![],
            problem: None,
        }
    }

    #[test]
    fn amounts_are_cut_not_rounded() {
        let a = |micros, currency: &str, short| {
            Balance { micros, currency: currency.into(), read_at: 0 }.amount(short)
        };
        assert_eq!(a(36_990_000, "CNY", true), "¥36");
        assert_eq!(a(36_990_000, "CNY", false), "¥36.99");
        assert_eq!(a(3_500_000, "USD", true), "$3.50");
        assert_eq!(a(0, "CNY", true), "¥0");
        assert_eq!(a(-1_250_000, "EUR", true), "-EUR 1.25");
        assert_eq!(a(i64::MIN, "CNY", true), "-¥9223372036854");
    }

    #[test]
    fn percents_are_floored_and_junk_is_refused() {
        assert_eq!(percent(79.6), Some(79));
        assert_eq!(percent(82.0), Some(82));
        assert_eq!(percent(81.999_999_9), Some(82));
        assert_eq!(percent(1e300), Some(999));
        for bad in [-1.0, f64::NAN, f64::INFINITY] {
            assert_eq!(percent(bad), None);
        }
    }

    #[test]
    fn an_older_reading_never_replaces_a_newer_one() {
        let r = Some(NOW + 1000);
        let old = [win("a", 50, r, 200)];
        // 更早的读数，数字再大也不要。
        assert_eq!(merge(&old, &[win("a", 90, r, 100)], true), old);
        // 更晚的读数，哪怕变小了也是真的。
        let new = [win("a", 10, r, 300)];
        assert_eq!(merge(&old, &new, true), new);
        // 同一刻：取大的。
        assert_eq!(merge(&old, &[win("a", 40, r, 200)], true), old);
    }

    /// 不知道数字本身的时间：只有涨了、或者换了更晚的窗口才算新的。
    #[test]
    fn an_undated_reading_counts_only_when_it_moved_forward() {
        let r = NOW + 1000;
        let old = [win("a", 50, Some(r), 200)];
        assert_eq!(merge(&old, &[win("a", 50, Some(r), 900)], false), old);
        assert_eq!(merge(&old, &[win("a", 49, Some(r + 3), 900)], false), old);
        assert_eq!(merge(&old, &[win("a", 99, Some(r - 18_000), 900)], false), old);
        let up = [win("a", 51, Some(r), 900)];
        assert_eq!(merge(&old, &up, false), up);
        let next = [win("a", 1, Some(r + 18_000), 900)];
        assert_eq!(merge(&old, &next, false), next);
    }

    #[test]
    fn a_missing_window_is_kept_until_it_has_reset() {
        let old = [win("a", 50, Some(1000), 200), win("b", 5, Some(9000), 200)];
        let got = merge(&old, &[win("b", 6, Some(9000), 500)], true);
        assert_eq!(got.len(), 2, "还没重置，留着：{got:?}");
        let got = merge(&old, &[win("b", 6, Some(9000), 1500)], true);
        assert_eq!(got, [win("b", 6, Some(9000), 1500)], "重置过了，不留旧百分比");
    }

    #[test]
    fn the_tightest_live_window_is_the_one_shown() {
        let i = item(vec![
            win("5h", 90, Some(NOW - 1), 0),
            win("week", 41, Some(NOW + 99), 0),
        ]);
        assert_eq!(i.tightest(NOW).unwrap().id, "week", "过了重置的不算");
        let i = item(vec![
            win("5h", 100, Some(NOW + 9), 0),
            win("week", 100, Some(NOW + 99), 0),
        ]);
        assert_eq!(i.tightest(NOW).unwrap().id, "week", "都满了，得等后一个");
    }

    #[test]
    fn each_level_fires_once_per_window_and_reset() {
        let mut f = vec![];
        let r = Some(NOW + 5000);
        let mut fire = |used, reset, now| {
            due(&mut f, "p", &[win("w", used, reset, now)], now)
                .iter()
                .map(|w| w.used)
                .collect::<Vec<_>>()
        };
        assert_eq!(fire(79, r, NOW), Vec::<u32>::new());
        assert_eq!(fire(80, r, NOW), [80]);
        // 重置时间差几秒还是同一个窗口。
        assert_eq!(fire(85, Some(NOW + 5007), NOW), Vec::<u32>::new());
        assert_eq!(fire(96, r, NOW), [96]);
        assert_eq!(fire(99, r, NOW), Vec::<u32>::new());
        // 下一个窗口一次跳过两档：只报一次。
        let next = Some(NOW + 90_000);
        assert_eq!(fire(97, next, NOW), [97]);
        assert_eq!(fire(97, next, NOW), Vec::<u32>::new());
        // 重置时间已经过了的旧读数不提醒。
        assert_eq!(fire(97, Some(NOW - 90_000), NOW), Vec::<u32>::new());
    }

    /// 没有重置时间的窗口：掉回 80% 以下再涨上来，算新的一轮。
    #[test]
    fn a_window_without_a_reset_time_rearms_when_it_drops() {
        let mut f = vec![];
        let mut n = |used| due(&mut f, "p", &[win("w", used, None, NOW)], NOW).len();
        assert_eq!([n(81), n(82), n(10), n(81)], [1, 0, 0, 1]);
    }
}
