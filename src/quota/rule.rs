//! profile 里 `[quota]` 那一段：这一家的额度从哪儿读。
//!
//! **规则全在 TOML 里，代码只认「来源」这一种区别，不看 profile 叫什么。**
use serde::{Deserialize, Deserializer};

/// `[quota]` 写成什么样。
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "source", rename_all = "lowercase", deny_unknown_fields)]
pub enum QuotaRule {
    /// agent 每次刷新底栏都会把额度交给 statusLine 命令。开会话时加上 `args`，
    /// `{settings}` 由 dct 换成一段指向 `dct quota-hook` 的设置 JSON。
    Statusline { args: Vec<String> },
    /// agent 自己写的 jsonl 会话记录里带着额度。目录是
    /// `<$root_env 的值，没有就 root>/<dir>`，`root` 开头的 `~/` 是家目录。
    Jsonl {
        root: String,
        #[serde(default)]
        root_env: Option<String>,
        dir: String,
        /// 只认这个 `limit_id` 的（同一份记录里还会混进别的模型单独的额度）；
        /// 记录里没写 `limit_id` 的也认。
        #[serde(default)]
        limit_id: Option<String>,
    },
    /// 带这一家自己的密钥发一次 GET，按路径从回答里取数。
    Http {
        url: String,
        #[serde(default)]
        windows: Vec<HttpWindow>,
        #[serde(default)]
        balance: Vec<HttpBalance>,
    },
    /// 跑 agent 自己的命令，从它印的 JSON 里取「还剩几成」。登录了才跑。
    Command {
        command: Vec<String>,
        /// 一个个额度窗口在哪儿（路径写法同 `HttpBalance::path`），下面三个从它往里找。
        list: String,
        id: String,
        /// 还剩多少，0～1。
        left: String,
        /// 写成 `2027-01-07T02:16:54Z` 的时间。
        resets_at: String,
        /// 要哪几个窗口、各多长（分钟）。没写在这里的不要。
        minutes: std::collections::BTreeMap<String, u32>,
    },
    /// 这一家没有公开的查法。写出来是为了 `dct quota` 里能说清楚。
    Unavailable,
}

/// 有上限的用量：`used` / `limit`。两个都取得到、上限大于零才算数。
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HttpWindow {
    pub id: String,
    pub used: String,
    pub limit: String,
}

/// 一处余额。按顺序试，取到第一处就停。
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HttpBalance {
    /// JSON 路径，点号分段；`*` 是数组里的每一个。
    pub path: String,
    /// 币种写死（`CNY`），或者用 `currency_path` 从回答里取。
    #[serde(default)]
    pub currency: Option<String>,
    #[serde(default)]
    pub currency_path: Option<String>,
    /// 回答里几个单位是一块钱（微元写 1000000）。
    #[serde(default = "one")]
    pub per_unit: f64,
    /// 是零就当没有：有些字段不启用时恒为零，写「¥0」会吓人。
    #[serde(default)]
    pub skip_zero: bool,
}

fn one() -> f64 {
    1.0
}

/// 读出来的结果。写坏的 `[quota]` 留在这里，由 `dct quota` 说出来——
/// 查不到额度事小，为它让整个 profile 从菜单上消失事大。
#[derive(Debug, Clone, PartialEq)]
pub enum QuotaSpec {
    Rule(QuotaRule),
    Bad(String),
}

impl<'de> Deserialize<'de> for QuotaSpec {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        // 先收下任意合法的 TOML 值，再试着读成规则：第二步失败不往外抛。
        let v = toml::Value::deserialize(d)?;
        Ok(match QuotaRule::deserialize(v) {
            Ok(r) => QuotaSpec::Rule(r),
            Err(e) => QuotaSpec::Bad(
                e.message()
                    .lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .collect::<Vec<_>>()
                    .join("；"),
            ),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::Profile;

    fn profile(quota: &str) -> Profile {
        Profile::from_toml(&format!("name = \"x\"\ncommand = [\"x\"]\n{quota}")).unwrap()
    }

    #[test]
    fn a_profile_without_the_section_has_no_rule() {
        assert_eq!(profile("").quota, None);
    }

    /// 写坏的段落只坏它自己：名字、命令照样读得出来。
    #[test]
    fn a_malformed_section_does_not_break_the_profile() {
        for bad in [
            "quota = 5",
            "[quota]",
            "[quota]\nsource = \"magic\"",
            "[quota]\nsource = \"http\"",
            "[quota]\nsource = \"http\"\nurl = 3",
            "[quota]\nsource = \"statusline\"\nargs = \"--settings\"",
        ] {
            let p = profile(bad);
            assert_eq!(p.name, "x");
            match p.quota {
                Some(QuotaSpec::Bad(why)) => {
                    assert!(!why.is_empty() && !why.contains('\n'), "{bad:?}: {why:?}")
                }
                other => panic!("{bad:?} 读成了 {other:?}"),
            }
        }
    }

    /// 哪个内置 profile 从哪儿读，逐个钉死。跑 claude 程序但不是本家的那几个
    /// 不能用 `statusline`：那里没有它们的额度。
    #[test]
    fn builtins_declare_only_the_sources_that_were_checked() {
        let kind = |name: &str| match Profile::builtin(name).unwrap().quota {
            None => "-",
            Some(QuotaSpec::Bad(e)) => panic!("{name} 的 [quota] 写坏了：{e}"),
            Some(QuotaSpec::Rule(r)) => match r {
                QuotaRule::Statusline { .. } => "statusline",
                QuotaRule::Jsonl { .. } => "jsonl",
                QuotaRule::Http { .. } => "http",
                QuotaRule::Command { .. } => "command",
                QuotaRule::Unavailable => "unavailable",
            },
        };
        let got: Vec<_> = Profile::builtin_names().iter().map(|n| (*n, kind(n))).collect();
        assert_eq!(
            got,
            vec![
                ("dc", "http"),
                ("claude", "statusline"),
                ("codex", "jsonl"),
                ("antigravity", "command"),
                ("opencode", "-"),
                // 跟 dc 是同一把钥匙、同一份额度，写两遍只占地方。
                ("qwen", "-"),
                ("kimi", "http"),
                ("glm", "unavailable"),
                ("deepseek", "http"),
                ("qwen-api", "-"),
                ("shell", "-"),
            ]
        );
    }
}
