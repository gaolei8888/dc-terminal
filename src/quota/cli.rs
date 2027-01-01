//! `dct quota`：把守护进程手上的额度全部打出来。**只问，不拉起守护进程。**
use std::path::Path;

use super::{QuotaItem, QuotaView};
use crate::i18n::{msg, text, Key, Lang};
use crate::proto::{daemon_status, DaemonStatus, Request, Response};
use crate::sys::time::ToLocal;
use crate::ui::widgets::{display_width, pad_to};

/// 返回退出码。没在运行也退 0：那是答案，不是错误（同 `dct ps`）。
pub fn run(sock: &Path, lang: Lang, args: &[String]) -> i32 {
    let json = match args {
        [] => false,
        [f] if f == "--json" => true,
        _ => {
            eprintln!("用法：dct quota [--json]");
            return 2;
        }
    };
    let Ok(mut c) = crate::client::Client::connect(sock) else {
        if json {
            println!("{}", as_json("down", None));
        } else {
            println!("{}", text(Key::NoDaemonRunning, lang));
        }
        return 0;
    };
    if daemon_status(c.protocol()) == DaemonStatus::Stale {
        if json {
            println!("{}", as_json("stale", None));
        } else {
            println!("{}", msg::status_stale(lang));
        }
        return 0;
    }
    match c.call(Request::Quota { lang }) {
        Ok(Response::Quota(v)) if json => println!("{}", as_json("up", Some(&v))),
        Ok(Response::Quota(v)) => {
            print!("{}", render(&v, lang, crate::sys::time::now(), &crate::sys::time::local))
        }
        _ => {
            eprintln!("{}", text(Key::RequestFailed, lang));
            return 1;
        }
    }
    0
}

fn as_json(daemon: &str, v: Option<&QuotaView>) -> serde_json::Value {
    let items = v.map(|v| v.items.as_slice()).unwrap_or_default();
    serde_json::json!({ "daemon": daemon, "items": items })
}

pub fn render(v: &QuotaView, lang: Lang, now: u64, local: ToLocal) -> String {
    let mut out = String::new();
    for i in &v.items {
        out.push_str(&i.label);
        out.push('\n');
        for l in lines(i, lang, now, local) {
            out.push_str("  ");
            out.push_str(l.trim_end());
            out.push('\n');
        }
    }
    out
}

fn lines(i: &QuotaItem, lang: Lang, now: u64, local: ToLocal) -> Vec<String> {
    let names: Vec<String> = i.windows.iter().map(|w| msg::quota_window(lang, w.minutes)).collect();
    let wide = names.iter().map(|n| display_width(n)).max().unwrap_or(0);
    let age = |at: u64| msg::quota_age(lang, now.saturating_sub(at));
    let mut out: Vec<String> = i
        .windows
        .iter()
        .zip(&names)
        .map(|(w, name)| {
            let used = if w.expired(now) { String::new() } else { format!("{}%", w.used) };
            let reset = w
                .resets_at
                .and_then(|r| msg::quota_reset(lang, r, now, local))
                .unwrap_or_default();
            format!("{}  {used:>4}  {}  {}", pad_to(name, wide), pad_to(&reset, 15), age(w.read_at))
        })
        .collect();
    for b in &i.balances {
        out.push(format!("{}  {}", msg::quota_balance(lang, &b.amount(false)), age(b.read_at)));
    }
    if let Some(p) = &i.problem {
        out.push(msg::quota_problem(lang, p));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quota::tests::{item, win, NOW};
    use crate::quota::{Balance, QuotaProblem};
    use crate::sys::time::Local;

    #[test]
    fn every_window_its_reset_its_age_and_the_reason_are_printed() {
        // NOW = 2027-01-01 10:40 UTC，当作东八区 18:40。
        let local = |t| Local::at_offset(t, 8 * 3600);
        let mut five = win("five_hour", 82, Some(NOW + 3 * 3600), NOW - 180);
        five.minutes = Some(300);
        let mut week = win("seven_day", 41, Some(NOW + 6 * 86_400), NOW - 7200);
        week.minutes = Some(10_080);
        let mut gone = win("x", 99, Some(NOW - 1), NOW - 90_000);
        gone.minutes = Some(1440);
        let mut paid = item(vec![]);
        paid.balances.push(Balance { micros: 36_200_000, currency: "CNY".into(), read_at: NOW });
        paid.problem = Some(QuotaProblem::Unreachable);
        let v = QuotaView { items: vec![item(vec![five, week, gone]), paid], notices: vec![] };
        assert_eq!(
            render(&v, Lang::Zh, NOW, &local),
            "P\n  5 小时   82%  21:40重置        3 分钟前\n  本周     41%  1/7重置          2 小时前\n  1 天          已重置           1 天前\nP\n  余额 ¥36.20  刚刚\n  连不上这一家，过一会儿再试\n"
        );
        let en = render(&v, Lang::En, NOW, &local);
        assert!(en.contains("resets Jan 7") && en.contains("balance ¥36.20"), "{en}");
        assert!(en.is_ascii() || !en.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)), "{en}");
    }

    #[test]
    fn json_says_whether_anything_was_there_to_ask() {
        assert_eq!(as_json("down", None).to_string(), r#"{"daemon":"down","items":[]}"#);
        let v = QuotaView { items: vec![item(vec![win("w", 5, None, 7)])], notices: vec![] };
        let j = as_json("up", Some(&v));
        assert_eq!(j["items"][0]["windows"][0]["used"], 5);
    }
}
