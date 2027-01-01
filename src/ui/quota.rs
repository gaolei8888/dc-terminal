//! 看板最上面那一行额度：`额度  Claude 82% 14:30重置 · Codex 4% 1/7重置 · …`。
//!
//! 数是守护进程后台读好的，这里隔几秒拿一份现成的；画的时候不发请求，也不
//! 判断是哪一家。
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use ratatui::prelude::*;

use super::app::App;
use super::computers::{spawn_call, Reply};
use super::view::View;
use super::widgets::display_width;
use super::{danger, dim, theme_now};
use crate::i18n::{msg, Lang};
use crate::proto::{Request, Response};
use crate::quota::{QuotaItem, QuotaView, ALARM_AT, STALE_SECS, WARN_AT};
use crate::sys::time::ToLocal;

const POLL_EVERY: Duration = Duration::from_secs(5);
/// 刚打开界面时，多久以内的提醒还值得说一句。
const RECENT_SECS: u64 = 10 * 60;
const SEP: &str = " · ";

#[derive(Default)]
pub(crate) struct QuotaPanel {
    pub view: QuotaView,
    rx: Option<Receiver<Reply>>,
    last_fetch: Option<Instant>,
    /// 说过的最后一条提醒。`None` = 这个界面还没看过一眼。
    told: Option<u64>,
}

/// 主循环每轮调一次：收结果，到点了再要一份。
pub(crate) fn poll(app: &mut App, now: Instant) {
    if let Some(rx) = &app.quota.rx {
        match rx.try_recv() {
            Ok(r) => {
                app.quota.rx = None;
                // 问不到就留着手里那份，它自己会变灰。
                if let Ok(Response::Quota(v)) = r {
                    app.quota.view = v;
                    announce(app, crate::sys::time::now(), &crate::sys::time::local);
                }
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => app.quota.rx = None,
        }
    }
    let due = app
        .quota
        .last_fetch
        .is_none_or(|t| now.saturating_duration_since(t) >= POLL_EVERY);
    if due
        && app.connected
        && matches!(app.view, View::Board | View::Grid { .. })
        && app.quota.rx.is_none()
    {
        app.quota.last_fetch = Some(now);
        app.quota.rx = Some(spawn_call(
            app.socket.clone(),
            Request::Quota { lang: app.lang },
            crate::client::READ_TIMEOUT,
        ));
    }
}

/// 有没说过的提醒就在底栏说一句。人在会话里时先不说、也不算说过：那条底栏是
/// 给 agent 那一屏用的，等他回到看板再说。底栏上还有话也等：盖掉的可能是只说一次的。
fn announce(app: &mut App, now: u64, local: ToLocal) {
    if matches!(app.view, View::Attached(_)) || !app.message.text.is_empty() {
        return;
    }
    let told = app.quota.told;
    let fresh: Vec<String> = app
        .quota
        .view
        .notices
        .iter()
        .filter(|n| match told {
            Some(t) => n.id > t,
            None => now.saturating_sub(n.at) <= RECENT_SECS,
        })
        .map(|n| msg::quota_notice(app.lang, &n.label, &n.window, now, local))
        .collect();
    let last = app.quota.view.notices.iter().map(|n| n.id).max();
    app.quota.told = Some(last.unwrap_or(0).max(told.unwrap_or(0)));
    if !fresh.is_empty() {
        app.message = fresh.join(SEP).into();
    }
}

/// 一家写成什么样、多紧张。
struct Entry {
    spans: Vec<Span<'static>>,
    width: usize,
    urgency: u32,
}

fn entry(i: &QuotaItem, lang: Lang, now: u64, local: ToLocal) -> Option<Entry> {
    let stale = |at: u64| now.saturating_sub(at) > STALE_SECS;
    let (body, style, old, urgency) = if let Some(w) = i.tightest(now) {
        if w.expired(now) {
            let done = msg::quota_reset(lang, 0, now, local).unwrap_or_default();
            (done, Style::default(), stale(w.read_at), 0)
        } else {
            let style = match w.used {
                u if u >= ALARM_AT => danger(),
                u if u >= WARN_AT => theme_now().asking(),
                _ => Style::default(),
            };
            let reset = w
                .resets_at
                .and_then(|r| msg::quota_reset(lang, r, now, local))
                .map(|r| format!(" {r}"))
                .unwrap_or_default();
            (format!("{}%{reset}", w.used), style, stale(w.read_at), w.used + 1)
        }
    } else {
        let b = i.main_balance()?;
        // 余额没有上限可比，只有见底了才算紧张。
        let urgency = if b.micros <= 0 { 100 } else { 0 };
        (b.amount(true), Style::default(), stale(b.read_at), urgency)
    };
    // 显示名来自用户能改的文件：控制字符不许上屏。
    let label: String = i.label.chars().filter(|c| !c.is_control()).collect();
    let text = format!("{label} {body}");
    Some(Entry {
        width: display_width(&text),
        spans: vec![Span::styled(text, if old { dim() } else { style })],
        urgency,
    })
}

/// 那一行。一家都没有、或者窄得连「还有几家」都写不下，是 `None`，不占高度。
///
/// 放不下时按紧张程度留，整家整家地收，收掉几家写成 `+2`；留下的照原来的
/// 顺序排，不因为谁涨了就跳来跳去。
pub(crate) fn line(
    view: &QuotaView,
    lang: Lang,
    width: usize,
    now: u64,
    local: ToLocal,
) -> Option<Line<'static>> {
    let entries: Vec<Entry> = view
        .items
        .iter()
        .filter_map(|i| entry(i, lang, now, local))
        .collect();
    if entries.is_empty() {
        return None;
    }
    let title = format!("{}  ", msg::quota_title(lang));
    let mut order: Vec<usize> = (0..entries.len()).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(entries[i].urgency));
    let room = width.checked_sub(display_width(&title))?;
    let (kept, more) = (0..=entries.len()).rev().find_map(|n| {
        let mut kept = order[..n].to_vec();
        kept.sort_unstable();
        let hidden = entries.len() - n;
        let more = match (hidden, n) {
            (0, _) => String::new(),
            (h, 0) => format!("+{h}"),
            (h, _) => format!(" +{h}"),
        };
        let used = kept.iter().map(|&i| entries[i].width).sum::<usize>()
            + n.saturating_sub(1) * display_width(SEP)
            + display_width(&more);
        (used <= room).then_some((kept, more))
    })?;
    let mut spans = vec![Span::styled(title, dim())];
    for (k, &i) in kept.iter().enumerate() {
        if k > 0 {
            spans.push(Span::styled(SEP, dim()));
        }
        spans.extend(entries[i].spans.iter().cloned());
    }
    if !more.is_empty() {
        spans.push(Span::styled(more, dim()));
    }
    Some(Line::from(spans))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quota::tests::{win, NOW};
    use crate::quota::{Balance, QuotaNotice, Window};
    use crate::sys::time::Local;

    /// NOW = 2027-01-01 10:40 UTC；测试里的人在东八区，是 18:40。
    fn cn(t: u64) -> Option<Local> {
        Local::at_offset(t, 8 * 3600)
    }

    fn of(label: &str, windows: Vec<Window>) -> QuotaItem {
        QuotaItem {
            machine: None,
            profile: label.to_lowercase(),
            label: label.into(),
            windows,
            balances: vec![],
            problem: None,
        }
    }

    fn cash(label: &str, yuan: i64) -> QuotaItem {
        let mut i = of(label, vec![]);
        i.balances.push(Balance {
            micros: yuan * 1_000_000,
            currency: "CNY".into(),
            read_at: NOW,
        });
        i
    }

    fn sample() -> QuotaView {
        let items = vec![
            of(
                "Claude",
                vec![
                    win("5h", 82, Some(NOW + 3 * 3600), NOW),
                    win("week", 41, Some(NOW + 5 * 86_400), NOW),
                ],
            ),
            of("Codex", vec![win("primary", 4, Some(NOW + 6 * 86_400), NOW)]),
            of("DC", vec![win("budget", 12, Some(NOW + 86_400), NOW)]),
            cash("DeepSeek", 36),
            of("GLM", vec![]),
        ];
        QuotaView { items, notices: vec![] }
    }

    fn text(l: &Line) -> String {
        l.spans.iter().map(|s| s.content.as_ref()).collect()
    }

    fn at(v: &QuotaView, lang: Lang, width: usize) -> Option<String> {
        line(v, lang, width, NOW, &cn).map(|l| text(&l))
    }

    #[test]
    fn the_approved_line() {
        assert_eq!(
            at(&sample(), Lang::Zh, 120).unwrap(),
            "额度  Claude 82% 21:40重置 · Codex 4% 1/7重置 · DC 12% 明天重置 · DeepSeek ¥36"
        );
        assert_eq!(
            at(&sample(), Lang::En, 120).unwrap(),
            "Quota  Claude 82% resets 21:40 · Codex 4% resets Jan 7 · DC 12% resets tomorrow · DeepSeek ¥36"
        );
    }

    /// 「明天」按当地日历算，不按 24 小时算。
    #[test]
    fn tomorrow_follows_the_local_calendar() {
        let one = |secs, tz: ToLocal| {
            let v = QuotaView { items: vec![of("A", vec![win("w", 1, Some(NOW + secs), NOW)])], notices: vec![] };
            text(&line(&v, Lang::Zh, 80, NOW, tz).unwrap())
        };
        let utc = |t| Local::at_offset(t, 0);
        assert!(one(6 * 3600, &cn).ends_with("明天重置"), "东八区已经过了零点");
        assert!(one(6 * 3600, &utc).ends_with("16:40重置"));
        assert!(one(10, &|_| None).ends_with("A 1%"), "算不出本地时间就不写");
    }

    #[test]
    fn narrow_screens_keep_the_tightest_and_count_the_rest() {
        let v = sample();
        assert_eq!(at(&v, Lang::Zh, 70).unwrap(), "额度  Claude 82% 21:40重置 · Codex 4% 1/7重置 · DC 12% 明天重置 +1");
        assert_eq!(at(&v, Lang::Zh, 50).unwrap(), "额度  Claude 82% 21:40重置 · DC 12% 明天重置 +2");
        assert_eq!(at(&v, Lang::Zh, 30).unwrap(), "额度  Claude 82% 21:40重置 +3");
        assert_eq!(at(&v, Lang::Zh, 10).unwrap(), "额度  +4");
        assert_eq!(at(&v, Lang::Zh, 7), None);
        for lang in [Lang::Zh, Lang::En] {
            for w in 0..130 {
                if let Some(s) = at(&v, lang, w) {
                    assert!(display_width(&s) <= w, "{w} 列里写了 {s:?}");
                }
            }
        }
    }

    #[test]
    fn nobody_configured_means_no_line() {
        assert_eq!(at(&QuotaView::default(), Lang::Zh, 120), None);
        let v = QuotaView { items: vec![of("GLM", vec![])], notices: vec![] };
        assert_eq!(at(&v, Lang::Zh, 120), None);
    }

    fn style_of(used: u32, resets_at: u64, read_at: u64) -> (String, Style) {
        let v = QuotaView { items: vec![of("A", vec![win("w", used, Some(resets_at), read_at)])], notices: vec![] };
        let l = line(&v, Lang::Zh, 80, NOW, &cn).unwrap();
        (l.spans[1].content.to_string(), l.spans[1].style)
    }

    #[test]
    fn colours_follow_the_level_and_grey_wins() {
        let r = NOW + 3600;
        assert_eq!(style_of(79, r, NOW).1, Style::default());
        assert_eq!(style_of(80, r, NOW).1, theme_now().asking());
        assert_eq!(style_of(94, r, NOW).1, theme_now().asking());
        assert_eq!(style_of(95, r, NOW).1, danger());
        assert_eq!(style_of(95, r, NOW - STALE_SECS).1, danger(), "正好 30 分钟还不算旧");
        assert_eq!(style_of(95, r, NOW - STALE_SECS - 1).1, dim());
    }

    #[test]
    fn a_window_past_its_reset_shows_no_old_percentage() {
        assert_eq!(style_of(97, NOW - 5, NOW - 60).0, "A 已重置");
    }

    #[test]
    fn an_empty_balance_is_kept_before_a_small_percentage() {
        let v = QuotaView { items: vec![of("A", vec![win("w", 4, None, NOW)]), cash("B", 0)], notices: vec![] };
        assert_eq!(at(&v, Lang::Zh, 14).unwrap(), "额度  B ¥0 +1");
    }

    fn notice(id: u64, at: u64) -> QuotaNotice {
        QuotaNotice {
            id,
            at,
            profile: "a".into(),
            label: "A".into(),
            window: win("w", 82, Some(NOW + 3 * 3600), at),
        }
    }

    #[test]
    fn a_reminder_is_said_once_and_waits_while_the_user_is_in_a_session() {
        let (mut app, _d) = App::test_app();
        app.lang = Lang::Zh;
        // 几小时前的旧提醒：刚打开的界面不翻旧账。
        app.quota.view.notices = vec![notice(1, NOW - 7200)];
        announce(&mut app, NOW, &cn);
        assert_eq!(app.message.text, "");
        // 人在会话里：先不说。
        app.quota.view.notices.push(notice(2, NOW));
        let board = std::mem::replace(&mut app.view, View::Attached(1));
        announce(&mut app, NOW, &cn);
        assert_eq!(app.message.text, "");
        app.view = board;
        // 底栏上还有别的话：不盖掉它。
        app.message = "任务 #a1b2c3 完成".into();
        announce(&mut app, NOW, &cn);
        assert_eq!(app.message.text, "任务 #a1b2c3 完成");
        app.message = "".into();
        announce(&mut app, NOW, &cn);
        assert_eq!(app.message.text, "A 的额度（用量）已经用了 82%，21:40重置");
        app.message = "".into();
        announce(&mut app, NOW, &cn);
        assert_eq!(app.message.text, "", "同一条说了两遍");
    }
}
