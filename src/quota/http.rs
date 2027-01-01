//! 带这一家自己的密钥去问余额 / 用量。
//!
//! 密钥只发给它自己的域名（`host_ok`），只走 https，**任何跳转都不跟**，
//! 出错时只留一个状态码——`ureq` 的错误文字里会带网址，一律不往外传。
use std::time::Duration;

use serde_json::Value;

use super::rule::{HttpBalance, HttpWindow};
use super::{percent, Balance, QuotaProblem, Window};
use crate::profile::Profile;

const TIMEOUT: Duration = Duration::from_secs(10);

/// 一次查询拿到的东西。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Reading {
    pub windows: Vec<Window>,
    pub balances: Vec<Balance>,
}

/// 没问到：连不上、超时、读到一半断了。**不带原因**，原因里会有网址。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoAnswer;

/// 发一次请求：(网址, 密钥) → (状态码, 正文)。测试塞假的。
pub type Send<'a> = &'a dyn Fn(&str, &str) -> Result<(u16, String), NoAnswer>;

fn agent(https_only: bool) -> ureq::Agent {
    crate::sys::tls::agent_builder()
        .timeout(TIMEOUT)
        .timeout_connect(TIMEOUT)
        .https_only(https_only)
        .redirects(0)
        .build()
}

/// 真的那个。
pub fn send(url: &str, key: &str) -> Result<(u16, String), NoAnswer> {
    send_with(&agent(true), url, key)
}

fn send_with(agent: &ureq::Agent, url: &str, key: &str) -> Result<(u16, String), NoAnswer> {
    let r = agent
        .get(url)
        .set("accept", "application/json")
        .set("authorization", &format!("Bearer {key}"))
        .call();
    match r {
        Ok(r) => Ok((r.status(), r.into_string().map_err(|_| NoAnswer)?)),
        // ureq 把 4xx/5xx 也当 Err；正文不要。
        Err(ureq::Error::Status(code, _)) => Ok((code, String::new())),
        Err(_) => Err(NoAnswer),
    }
}

/// `https://` 网址里的主机（带端口）。写着账号的（`user@host`）和看着不像的不认。
fn https_host(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://")?;
    let host = rest.split(['/', '?', '#']).next()?;
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':');
    (!host.is_empty() && host.chars().all(plain)).then(|| host.to_ascii_lowercase())
}

/// 要问的网址必须跟这个 profile 本来就在用这把密钥的地方同一个主机。
/// 自己写的 profile 抄错一行，密钥也不会被送到别处去。
pub fn host_ok(p: &Profile, url: &str) -> bool {
    let Some(host) = https_host(url) else {
        return false;
    };
    let api = p.api.as_ref().map(|a| a.base_url.as_str());
    let verify = p
        .secret
        .as_ref()
        .and_then(|s| s.verify.as_ref())
        .map(|v| v.url.as_str());
    [api, verify]
        .into_iter()
        .flatten()
        .any(|u| https_host(u).as_deref() == Some(host.as_str()))
}

/// 问一次并读出来。
pub fn fetch(
    url: &str,
    windows: &[HttpWindow],
    balance: &[HttpBalance],
    key: &str,
    now: u64,
    send: Send,
) -> Result<Reading, QuotaProblem> {
    let (status, body) = send(url, key).map_err(|NoAnswer| QuotaProblem::Unreachable)?;
    match status {
        200..=299 => {}
        401 => return Err(QuotaProblem::KeyRefused),
        other => return Err(QuotaProblem::Status(other)),
    }
    let v: Value = serde_json::from_str(&body).map_err(|_| QuotaProblem::NothingInAnswer)?;
    let r = Reading {
        windows: windows.iter().filter_map(|w| window(&v, w, now)).collect(),
        balances: balance
            .iter()
            .map(|b| balances(&v, b, now))
            .find(|b| !b.is_empty())
            .unwrap_or_default(),
    };
    if r == Reading::default() {
        return Err(QuotaProblem::NothingInAnswer);
    }
    Ok(r)
}

fn window(v: &Value, w: &HttpWindow, now: u64) -> Option<Window> {
    let used = number(at(v, &w.used).first()?)?;
    let limit = number(at(v, &w.limit).first()?)?;
    Some(Window {
        id: w.id.clone(),
        minutes: None,
        used: (limit > 0.0).then(|| percent(used * 100.0 / limit))??,
        resets_at: None,
        read_at: now,
    })
}

fn balances(v: &Value, b: &HttpBalance, now: u64) -> Vec<Balance> {
    let amounts = at(v, &b.path);
    let currencies = b.currency_path.as_deref().map(|p| at(v, p)).unwrap_or_default();
    amounts
        .iter()
        .enumerate()
        .filter_map(|(i, a)| {
            let currency = match currencies.get(i) {
                Some(c) => c.as_str()?.to_string(),
                None => b.currency.clone()?,
            };
            // 要印到终端上的字：只收币种代码的样子。
            if currency.is_empty() || currency.len() > 8 || !currency.bytes().all(|c| c.is_ascii_alphanumeric()) {
                return None;
            }
            let micros = number(a)? / b.per_unit * 1e6;
            (micros.is_finite() && micros.abs() < 1e18).then(|| Balance {
                micros: micros.round() as i64,
                currency,
                read_at: now,
            })
        })
        .filter(|x| !(b.skip_zero && x.micros == 0))
        .collect()
}

/// 数字，或者写成字符串的数字（DeepSeek 的余额就是 `"110.00"`）。
fn number(v: &Value) -> Option<f64> {
    v.as_f64()
        .or_else(|| v.as_str()?.trim().parse().ok())
        .filter(|n| n.is_finite())
}

/// 点号分段取值；`*` 展开数组。
fn at<'a>(v: &'a Value, path: &str) -> Vec<&'a Value> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quota::rule::{QuotaRule, QuotaSpec};

    /// 拿内置 profile 真写着的规则去读一段回答。
    fn ask(name: &str, status: u16, body: &str) -> Result<Reading, QuotaProblem> {
        let p = Profile::builtin(name).unwrap();
        let Some(QuotaSpec::Rule(QuotaRule::Http { url, windows, balance })) = &p.quota else {
            panic!("{name} 不是 http");
        };
        assert!(host_ok(&p, url), "{name}");
        fetch(url, windows, balance, "k", 7, &|u, k| {
            assert_eq!((u, k), (url.as_str(), "k"));
            Ok((status, body.into()))
        })
    }

    fn money(r: &Reading) -> Vec<(i64, &str)> {
        r.balances.iter().map(|b| (b.micros, b.currency.as_str())).collect()
    }

    /// 官方文档里的示例回答，原样抄来。
    #[test]
    fn deepseek_answer_from_its_docs() {
        let one = ask("deepseek", 200, r#"{"is_available":true,"balance_infos":[{"currency":"CNY","total_balance":"110.00","granted_balance":"10.00","topped_up_balance":"100.00"}]}"#).unwrap();
        assert_eq!(money(&one), [(110_000_000, "CNY")]);
        let two = ask("deepseek", 200, r#"{"balance_infos":[{"currency":"CNY","total_balance":"0.00"},{"currency":"USD","total_balance":"5.50"}]}"#).unwrap();
        assert_eq!(money(&two), [(0, "CNY"), (5_500_000, "USD")]);
    }

    #[test]
    fn kimi_answer_from_its_docs() {
        let r = ask("kimi", 200, r#"{"code":0,"data":{"available_balance":49.58894,"voucher_balance":46.58893,"cash_balance":3.00001},"scode":"0x0","status":true}"#).unwrap();
        assert_eq!(money(&r), [(49_588_940, "CNY")]);
    }

    #[test]
    fn dc_gateway_answers() {
        let used = |r: &Reading| r.windows.iter().map(|w| w.used).collect::<Vec<_>>();
        let r = ask("dc", 200, r#"{"credit_balance":0,"budget":{"budget_tokens":1000,"used_tokens":129,"remaining":871,"period":"daily"}}"#).unwrap();
        assert_eq!((used(&r), money(&r)), (vec![12], vec![]));
        assert_eq!(r.windows[0].resets_at, None, "网关没给重置时间，不猜");
        // 没有上限：不写百分比。
        let r = ask("dc", 200, r#"{"credit_balance":2500000,"budget":null}"#).unwrap();
        assert_eq!((used(&r), money(&r)), (vec![], vec![(2_500_000, "CNY")]));
        // 按钱包扣费：零就是真没钱了。
        let r = ask("dc", 200, r#"{"credit_balance":9,"budget":null,"wallet_enforced":true,"wallet_balance":0}"#).unwrap();
        assert_eq!(money(&r), [(0, "CNY")]);
        for nothing in [r#"{"credit_balance":0,"budget":null}"#, r#"{"budget":{"budget_tokens":0,"used_tokens":0}}"#] {
            assert_eq!(ask("dc", 200, nothing), Err(QuotaProblem::NothingInAnswer));
        }
    }

    #[test]
    fn bad_answers_become_a_plain_reason() {
        assert_eq!(ask("kimi", 401, ""), Err(QuotaProblem::KeyRefused));
        assert_eq!(ask("kimi", 302, ""), Err(QuotaProblem::Status(302)));
        assert_eq!(ask("kimi", 500, ""), Err(QuotaProblem::Status(500)));
        for junk in ["", "<html>", "[]", r#"{"data":{"available_balance":"NaN"}}"#, r#"{"data":[1]}"#] {
            assert_eq!(ask("kimi", 200, junk), Err(QuotaProblem::NothingInAnswer), "{junk:?}");
        }
        let hostile = r#"{"balance_infos":[{"currency":"\u001b[2J","total_balance":"1"}]}"#;
        assert_eq!(ask("deepseek", 200, hostile), Err(QuotaProblem::NothingInAnswer));
    }

    #[test]
    fn the_key_only_goes_to_its_own_host_over_https() {
        let p = Profile::builtin("deepseek").unwrap();
        assert!(host_ok(&p, "https://API.deepseek.com/user/balance"));
        for bad in [
            "http://api.deepseek.com/user/balance",
            "https://evil.example/user/balance",
            "https://api.deepseek.com.evil.example/",
            "https://api.deepseek.com@evil.example/",
            "https://evil.example\\@api.deepseek.com/",
            "https://api.deepseek.com:8443/",
            "https://",
            "",
        ] {
            assert!(!host_ok(&p, bad), "{bad}");
        }
        let bare = Profile::from_toml("name=\"x\"\ncommand=[\"x\"]").unwrap();
        assert!(!host_ok(&bare, "https://api.deepseek.com/"), "不知道它自己的域名是哪个");
    }

    #[test]
    fn plain_http_is_refused_by_the_real_sender() {
        assert_eq!(send("http://127.0.0.1:9/x", "k"), Err(NoAnswer));
    }

    /// 真发一次（本机回环）：带的是 Bearer，遇到跳转停在 302，不跟过去。
    #[test]
    fn redirects_are_not_followed() {
        use std::io::{Read, Write};
        let target = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        target.set_nonblocking(true).unwrap();
        let to = target.local_addr().unwrap();
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/x", l.local_addr().unwrap());
        let srv = std::thread::spawn(move || {
            let (mut c, _) = l.accept().unwrap();
            let mut buf = [0u8; 4096];
            let n = c.read(&mut buf).unwrap();
            let answer = format!("HTTP/1.1 302 Found\r\nLocation: http://{to}/y\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            c.write_all(answer.as_bytes()).unwrap();
            String::from_utf8_lossy(&buf[..n]).to_lowercase()
        });
        assert_eq!(send_with(&agent(false), &url, "k-test"), Ok((302, String::new())));
        assert!(srv.join().unwrap().contains("authorization: bearer k-test"));
        assert!(target.accept().is_err(), "跟着跳转过去了");
    }
}
