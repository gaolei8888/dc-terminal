//! 跑 agent 自己的「查额度」命令，从它印的 JSON 里取数。
//!
//! **没登录就不跑**（见 `watch`）：有的命令没登录时会自己打开浏览器，后台线程
//! 不能干这种事。
use std::collections::BTreeMap;
use std::time::Duration;

use serde_json::Value;

use super::{at, percent, QuotaProblem, Window};

const TIMEOUT: Duration = Duration::from_secs(20);

/// 跑命令，回标准输出；没装、超时、退出码不是 0 都是 `None`。测试塞假的。
pub type Run<'a> = &'a dyn Fn(&[String]) -> Option<String>;

/// 真的那个。
pub fn run(cmd: &[String]) -> Option<String> {
    crate::sys::load::output(cmd, TIMEOUT)
}

/// `[quota] source = "command"` 里说怎么取数的那几项。
pub struct Shape<'a> {
    pub list: &'a str,
    pub id: &'a str,
    pub left: &'a str,
    pub resets_at: &'a str,
    pub minutes: &'a BTreeMap<String, u32>,
}

pub fn parse(out: &str, s: &Shape, now: u64) -> Result<Vec<Window>, QuotaProblem> {
    let v: Value = serde_json::from_str(out).map_err(|_| QuotaProblem::NothingInAnswer)?;
    let windows: Vec<Window> = at(&v, s.list)
        .into_iter()
        .filter_map(|w| {
            let id = at(w, s.id).first()?.as_str()?;
            let left = at(w, s.left).first()?.as_f64()?;
            Some(Window {
                id: id.to_string(),
                minutes: Some(*s.minutes.get(id)?),
                used: percent((1.0 - left) * 100.0)?,
                resets_at: at(w, s.resets_at)
                    .first()
                    .and_then(|t| crate::sys::time::parse_utc(t.as_str()?)),
                read_at: now,
            })
        })
        .collect();
    if windows.is_empty() {
        return Err(QuotaProblem::NothingInAnswer);
    }
    Ok(windows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::Profile;
    use crate::quota::rule::{QuotaRule, QuotaSpec};

    const NOW: u64 = 1_798_800_000;
    /// agy 1.6.4 真的印出来的（2027-01-01），去掉了说明文字。
    const AGY: &str = r#"{"status":"SUCCESS","response":"…","command":{"name":"usage","data":{"groups":[
        {"name":"Gemini Models","buckets":[
          {"id":"gemini-weekly","window":"weekly","remaining_fraction":0.9859840273857117,"reset_time":"2027-01-07T02:16:54Z"},
          {"id":"gemini-5h","window":"5h","remaining_fraction":1,"reset_time":"2027-01-02T03:47:59Z"}]},
        {"name":"Claude and GPT models","buckets":[
          {"id":"3p-weekly","window":"weekly","remaining_fraction":1},
          {"id":"3p-5h","window":"5h","remaining_fraction":1}]}]}}}"#;

    fn read(out: &str) -> Result<Vec<Window>, QuotaProblem> {
        let p = Profile::builtin("antigravity").unwrap();
        let Some(QuotaSpec::Rule(QuotaRule::Command { list, id, left, resets_at, minutes, .. })) =
            &p.quota
        else {
            panic!("antigravity 该用 command");
        };
        parse(out, &Shape { list, id, left, resets_at, minutes }, NOW)
    }

    #[test]
    fn what_is_left_becomes_what_is_used_with_its_reset_time() {
        let got = read(AGY).unwrap();
        let brief: Vec<_> =
            got.iter().map(|w| (w.id.as_str(), w.minutes, w.used, w.resets_at)).collect();
        assert_eq!(
            brief,
            [
                ("gemini-weekly", Some(10_080), 1, Some(1_799_288_214)),
                ("gemini-5h", Some(300), 0, Some(1_798_861_679)),
            ]
        );
    }

    #[test]
    fn an_answer_without_numbers_is_said_so() {
        for bad in ["", "not json", "{}", r#"{"command":{"data":{"groups":[]}}}"#] {
            assert_eq!(read(bad), Err(QuotaProblem::NothingInAnswer), "{bad}");
        }
        // 缺剩余量的那一条跳过；缺重置时间的照收，不猜。
        let one = r#"{"command":{"data":{"groups":[{"buckets":[{"id":"gemini-5h"},
            {"id":"gemini-weekly","remaining_fraction":0.2}]}]}}}"#;
        let got = read(one).unwrap();
        assert_eq!((got.len(), got[0].used, got[0].resets_at), (1, 80, None));
    }
}
