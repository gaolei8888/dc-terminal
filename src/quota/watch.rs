//! 守护进程里管额度的那一份：后台线程读，手上留一份现成的，谁来问都立刻答。
//!
//! 读文件和打网络时都不攥锁。两条线程：读本机文件的每 5 秒一圈；带密钥去问的
//! 单独一条——一家网站不回话，不该让别家的数字跟着停。
use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::rule::{QuotaRule, QuotaSpec};
use super::{command, due, hook, http, jsonl, merge};
use super::{Balance, Fired, QuotaItem, QuotaNotice, QuotaProblem, QuotaView, Window};
use crate::channel::{Event, EventKind};
use crate::i18n::Lang;
use crate::profile::{all_profiles, Profile};
use crate::session::recover;
use crate::secrets::SecretStore;

const TICK: Duration = Duration::from_secs(5);
/// codex 的记录多久翻一次：要扫一遍目录，不用跟着每一拍跑。
const JSONL_EVERY: u64 = 30;
/// 一家网站多久问一次；失败一次翻一倍，到顶为止。
pub const HTTP_EVERY: u64 = 600;
/// 问 agent「登录了吗」最多等多久。
const SIGNED_IN_TIMEOUT: Duration = Duration::from_secs(10);
const HTTP_MAX: u64 = 2 * 3600;
/// 留最近几条提醒给界面：刚打开的界面也看得到刚刚发生的。
const KEEP_NOTICES: usize = 10;

/// 一家手上的数。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Held {
    windows: Vec<Window>,
    balances: Vec<Balance>,
    /// 不落盘：重启之后重新问出来的才算数。
    #[serde(skip)]
    problem: Option<QuotaProblem>,
}

/// `~/.dct/quota.json` 的样子，也是内存里的那一份。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct State {
    items: BTreeMap<String, Held>,
    fired: Vec<Fired>,
    notices: Vec<QuotaNotice>,
}

/// 一家网站问到哪一步了。只在内存里。
#[derive(Default)]
struct Turn {
    /// 上次用的是哪把密钥。只留一个散列，不多存一份密钥。
    key: u64,
    due: u64,
    failures: u32,
    /// 密钥不被接受：换了才再问。
    refused: bool,
}

pub struct Center {
    path: PathBuf,
    home: PathBuf,
    profiles_dir: PathBuf,
    secrets: Arc<Mutex<SecretStore>>,
    state: Mutex<State>,
    /// 存盘要排队，不然旧的一份可能后写进去。
    saving: Mutex<()>,
    turns: Mutex<BTreeMap<String, Turn>>,
    jsonl_due: Mutex<u64>,
    command_due: Mutex<BTreeMap<String, u64>>,
    events: Mutex<Option<Sender<Event>>>,
}

impl Center {
    pub fn new(
        home: &Path,
        profiles_dir: PathBuf,
        secrets: Arc<Mutex<SecretStore>>,
        events: Option<Sender<Event>>,
    ) -> Center {
        let path = home.join("quota.json");
        // 读不懂就从头来：丢的只是一份缓存。
        let state = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        Center {
            path,
            home: home.to_path_buf(),
            profiles_dir,
            secrets,
            state: Mutex::new(state),
            saving: Mutex::new(()),
            turns: Mutex::default(),
            jsonl_due: Mutex::new(0),
            command_due: Mutex::default(),
            events: Mutex::new(events),
        }
    }

    /// 起后台线程。只有真正的守护进程才起（见 `daemon`）：测试不该去读这台
    /// 电脑上真实的 `~/.codex`，更不该拿假密钥去打真网站。
    pub fn spawn(self: &Arc<Self>) {
        let c = self.clone();
        let local = move || loop {
            c.guarded(|| c.read_local(crate::sys::time::now(), crate::sys::home().as_deref()));
            std::thread::sleep(TICK);
        };
        let c = self.clone();
        let remote = move || loop {
            c.guarded(|| c.read_http(crate::sys::time::now(), &http::send));
            std::thread::sleep(TICK);
        };
        let c = self.clone();
        let commands = move || loop {
            c.guarded(|| {
                c.read_command(crate::sys::time::now(), &command::run, &|cmd| {
                    crate::sys::load::exit_ok(cmd, SIGNED_IN_TIMEOUT)
                })
            });
            std::thread::sleep(TICK);
        };
        // 起不了线程就没有额度，别的照常。
        let _ = std::thread::Builder::new().name("quota-local".into()).spawn(local);
        let _ = std::thread::Builder::new().name("quota-http".into()).spawn(remote);
        let _ = std::thread::Builder::new().name("quota-command".into()).spawn(commands);
    }

    /// 一圈里 panic 了，下一圈照跑。
    fn guarded(&self, f: impl FnOnce()) {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
    }

    fn rules(&self) -> Vec<(Profile, QuotaSpec)> {
        all_profiles(&self.profiles_dir)
            .0
            .into_iter()
            .filter_map(|p| p.quota.clone().map(|q| (p, q)))
            .collect()
    }

    /// 读本机文件的那两种来源。
    fn read_local(&self, now: u64, user_home: Option<&Path>) {
        let jsonl_now = {
            let mut due = recover(self.jsonl_due.lock());
            let yes = now >= *due;
            if yes {
                *due = now + JSONL_EVERY;
            }
            yes
        };
        for (p, spec) in self.rules() {
            let windows = match &spec {
                QuotaSpec::Rule(QuotaRule::Statusline { .. }) => hook::file_for(&self.home, &p.name)
                    .map(|f| hook::load(&f))
                    .unwrap_or_default(),
                QuotaSpec::Rule(QuotaRule::Jsonl { root, root_env, dir, limit_id }) if jsonl_now => {
                    let env = |k: &str| p.env.get(k).cloned().or_else(|| std::env::var(k).ok());
                    jsonl::dir_of(root, root_env.as_deref(), dir, &env, user_home)
                        .map(|d| jsonl::read(&d, limit_id.as_deref()))
                        .unwrap_or_default()
                }
                _ => continue,
            };
            if !windows.is_empty() {
                self.update(&p, now, |h| {
                    h.windows = merge(&h.windows, &windows, true);
                    h.problem = None;
                });
            }
        }
    }

    /// 到点的网站各问一次。
    fn read_http(&self, now: u64, send: http::Send) {
        for (p, spec) in self.rules() {
            let QuotaSpec::Rule(QuotaRule::Http { url, windows, balance }) = &spec else {
                continue;
            };
            let key = recover(self.secrets.lock()).get(&p.name).map(str::to_string);
            let Some(key) = key.filter(|k| !k.is_empty()) else {
                // 密钥删了：那些数字是别人的账了。
                recover(self.turns.lock()).remove(&p.name);
                self.clear(&p, now, None);
                continue;
            };
            if !http::host_ok(&p, url) {
                let why = "url 必须是 https，而且跟 [api] 或 [secret.verify] 里的是同一个主机";
                self.clear(&p, now, Some(QuotaProblem::BadRule(why.into())));
                continue;
            }
            let id = fingerprint(&key);
            let changed = {
                let mut turns = recover(self.turns.lock());
                let known = turns.contains_key(&p.name);
                let t = turns.entry(p.name.clone()).or_default();
                let changed = known && t.key != id;
                if !known || changed {
                    *t = Turn { key: id, ..Turn::default() };
                }
                if t.refused || now < t.due {
                    continue;
                }
                changed
            };
            if changed {
                self.clear(&p, now, None);
            }
            // 这里没攥任何锁。
            let got = http::fetch(url, windows, balance, &key, now, send);
            {
                let mut turns = recover(self.turns.lock());
                let t = turns.entry(p.name.clone()).or_default();
                // 回答来了（哪怕里面没有数字）就不算失败。
                let ok = matches!(got, Ok(_) | Err(QuotaProblem::NothingInAnswer));
                t.failures = if ok { 0 } else { t.failures.saturating_add(1) };
                t.refused = got == Err(QuotaProblem::KeyRefused);
                t.due = now + (HTTP_EVERY << t.failures.min(10)).min(HTTP_MAX);
            }
            self.update(&p, now, |h| match got {
                Ok(r) => {
                    h.windows = r.windows;
                    h.balances = r.balances;
                    h.problem = None;
                }
                Err(why) => {
                    // 网断了：旧数字留着，自己会变灰。答了「没有」或者密钥废了：
                    // 旧数字不再是真的。
                    if matches!(why, QuotaProblem::NothingInAnswer | QuotaProblem::KeyRefused) {
                        h.windows.clear();
                        h.balances.clear();
                    }
                    h.problem = Some(why);
                }
            });
        }
    }

    /// 到点的命令各跑一次。没装的不跑；没说登录了的也不跑，旧数字清掉。
    fn read_command(
        &self,
        now: u64,
        run: command::Run,
        signed_in: &dyn Fn(&[String]) -> Option<bool>,
    ) {
        for (p, spec) in self.rules() {
            let QuotaSpec::Rule(QuotaRule::Command { command, list, id, left, resets_at, minutes }) =
                &spec
            else {
                continue;
            };
            {
                let mut due = recover(self.command_due.lock());
                let t = due.entry(p.name.clone()).or_default();
                if now < *t {
                    continue;
                }
                *t = now + HTTP_EVERY;
            }
            match p.signed_in(signed_in) {
                Some(true) => {}
                Some(false) => {
                    self.clear(&p, now, None);
                    continue;
                }
                // 没装、没等到：旧数字留着，自己会变灰。
                None => continue,
            }
            let shape = command::Shape { list, id, left, resets_at, minutes };
            let got = run(command)
                .ok_or(QuotaProblem::Unreachable)
                .and_then(|out| command::parse(&out, &shape, now));
            self.update(&p, now, |h| match got {
                Ok(w) => {
                    h.windows = w;
                    h.problem = None;
                }
                Err(why) => {
                    if why == QuotaProblem::NothingInAnswer {
                        h.windows.clear();
                    }
                    h.problem = Some(why);
                }
            });
        }
    }

    fn clear(&self, p: &Profile, now: u64, problem: Option<QuotaProblem>) {
        self.update(p, now, |h| *h = Held { problem, ..Held::default() });
    }

    /// 改一家的数；真变了才存盘，到档了就提醒。**先存盘再发提醒**：宁可漏一条，
    /// 不在每次重启后重发。
    fn update(&self, p: &Profile, now: u64, change: impl FnOnce(&mut Held)) {
        let _order = recover(self.saving.lock());
        let (bytes, notices) = {
            let mut st = recover(self.state.lock());
            let st = &mut *st;
            let held = st.items.entry(p.name.clone()).or_default();
            let before = (held.windows.clone(), held.balances.clone());
            change(held);
            let moved = before != (held.windows.clone(), held.balances.clone());
            let hit = due(&mut st.fired, &p.name, &held.windows, now);
            let first = st.notices.last().map_or(0, |n| n.id + 1).max(now * 1000);
            let fresh: Vec<QuotaNotice> = hit
                .into_iter()
                .zip(first..)
                .map(|(window, id)| QuotaNotice {
                    id,
                    at: now,
                    profile: p.name.clone(),
                    label: p.display_label(Lang::Zh),
                    window,
                })
                .collect();
            st.notices.extend(fresh.iter().cloned());
            let extra = st.notices.len().saturating_sub(KEEP_NOTICES);
            st.notices.drain(..extra);
            if !moved && fresh.is_empty() {
                return;
            }
            (serde_json::to_vec(st).unwrap_or_default(), fresh)
        };
        if let Err(e) = crate::mesh::store::write_atomic(&self.path, &bytes) {
            eprintln!("额度没存下来：{e}");
        }
        let events = recover(self.events.lock());
        let Some(tx) = events.as_ref() else { return };
        for n in &notices {
            // 手机上的字只有中文这一种，跟 `bridge::merge` 一样。
            let text = crate::i18n::msg::quota_notice(
                Lang::Zh,
                &n.label,
                &n.window,
                now,
                &crate::sys::time::local,
            );
            let _ = tx.send(Event {
                session: 0,
                kind: EventKind::Notice,
                name: text,
                project: String::new(),
                screen: String::new(),
            });
        }
    }

    /// 手上现成的那一份。
    pub fn view(&self, lang: Lang) -> QuotaView {
        let mut rules = self.rules();
        // 靠它自己的命令查的，没装就不提：那不是「还没读到」。
        rules.retain(|(_, s)| match s {
            QuotaSpec::Rule(QuotaRule::Command { command, .. }) => {
                command.first().is_some_and(|c| crate::sys::fs::find_command(c).is_some())
            }
            _ => true,
        });
        // 订阅的排前面，按余额算的排后面，同一种按菜单顺序。
        rules.sort_by_key(|(_, s)| match s {
            QuotaSpec::Rule(QuotaRule::Statusline { .. }) => 0,
            QuotaSpec::Rule(QuotaRule::Jsonl { .. } | QuotaRule::Command { .. }) => 1,
            QuotaSpec::Rule(QuotaRule::Http { .. }) => 2,
            QuotaSpec::Rule(QuotaRule::Unavailable) | QuotaSpec::Bad(_) => 3,
        });
        let keyed: Vec<bool> = {
            let sec = recover(self.secrets.lock());
            rules.iter().map(|(p, _)| sec.get(&p.name).is_some()).collect()
        };
        let st = recover(self.state.lock()).clone();
        let label_of = |name: &str| {
            rules
                .iter()
                .find(|(p, _)| p.name == name)
                .map(|(p, _)| p.display_label(lang))
        };
        let notices = st
            .notices
            .iter()
            .filter_map(|n| {
                Some(QuotaNotice {
                    label: label_of(&n.profile)?,
                    ..n.clone()
                })
            })
            .collect();
        let items = rules
            .iter()
            .zip(keyed)
            .map(|((p, spec), has_key)| {
                let held = st.items.get(&p.name).cloned().unwrap_or_default();
                let empty = held.windows.is_empty() && held.balances.is_empty();
                let problem = match spec {
                    QuotaSpec::Bad(why) => Some(QuotaProblem::BadRule(why.clone())),
                    QuotaSpec::Rule(QuotaRule::Unavailable) => Some(QuotaProblem::NotOffered),
                    QuotaSpec::Rule(QuotaRule::Http { .. }) if !has_key => Some(QuotaProblem::NoKey),
                    QuotaSpec::Rule(QuotaRule::Statusline { .. }) if cfg!(windows) => {
                        Some(QuotaProblem::NotOnWindows)
                    }
                    _ => held.problem.or(empty.then_some(QuotaProblem::NotYet)),
                };
                // 规则没了、写坏了，就别再拿旧数字说话。
                let gone = matches!(
                    problem,
                    Some(QuotaProblem::BadRule(_) | QuotaProblem::NotOffered | QuotaProblem::NoKey)
                );
                QuotaItem {
                    machine: None,
                    profile: p.name.clone(),
                    label: p.display_label(lang),
                    windows: if gone { vec![] } else { held.windows },
                    balances: if gone { vec![] } else { held.balances },
                    problem,
                }
            })
            .collect();
        QuotaView { items, notices }
    }
}

fn fingerprint(key: &str) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    key.hash(&mut h);
    h.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::sync::mpsc::{channel, Receiver};

    const NOW: u64 = 1_798_800_000;

    struct Bench {
        home: tempfile::TempDir,
        secrets: Arc<Mutex<SecretStore>>,
        center: Center,
        events: Receiver<Event>,
    }

    fn center(home: &Path, secrets: &Arc<Mutex<SecretStore>>) -> (Center, Receiver<Event>) {
        let (tx, rx) = channel();
        (Center::new(home, home.join("profiles"), secrets.clone(), Some(tx)), rx)
    }

    fn bench() -> Bench {
        let home = tempfile::tempdir().unwrap();
        let secrets = Arc::new(Mutex::new(SecretStore::load(&home.path().join("secrets.toml"))));
        let (center, events) = center(home.path(), &secrets);
        Bench { home, secrets, center, events }
    }

    impl Bench {
        /// 摆一份 hook 存下来的读数，再读一圈。
        fn claude(&self, used: u32, resets_at: u64, now: u64) {
            let w = vec![Window {
                id: "seven_day".into(),
                minutes: Some(10_080),
                used,
                resets_at: Some(resets_at),
                read_at: now,
            }];
            let f = hook::file_for(self.home.path(), "claude").unwrap();
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, serde_json::to_vec(&w).unwrap()).unwrap();
            self.center.read_local(now, Some(self.home.path()));
        }

        fn key(&self, profile: &str, key: &str) {
            recover(self.secrets.lock()).set(profile, key).unwrap();
        }

        fn item(&self, name: &str) -> QuotaItem {
            let v = self.center.view(Lang::Zh);
            v.items.into_iter().find(|i| i.profile == name).unwrap()
        }

        fn heard(&self) -> Vec<String> {
            self.events.try_iter().map(|e| e.name).collect()
        }
    }

    /// 用一个本机一定有的命令顶替 agy，问答都是假的。
    #[test]
    fn a_command_is_asked_only_when_signed_in_and_only_when_due() {
        let b = bench();
        let dir = b.home.path().join("profiles");
        std::fs::create_dir_all(&dir).unwrap();
        let exe = std::env::current_exe().unwrap();
        let put = |exe: &str| {
            let t = format!(
                "name = \"cmdq\"\ncommand = ['x']\nlogin_check = ['x', 'who']\n[quota]\nsource = \"command\"\n\
                 command = ['{exe}', 'usage']\nlist = \"b.*\"\nid = \"id\"\nleft = \"left\"\n\
                 resets_at = \"at\"\nminutes = {{ w = 300 }}\n"
            );
            std::fs::write(dir.join("cmdq.toml"), t).unwrap();
        };
        put(exe.to_str().unwrap());
        let ran = RefCell::new(0);
        let ask = |now: u64, signed: Option<bool>, out: Option<&str>| {
            let run = |c: &[String]| {
                // 内置的 antigravity 也走这条路，这里只看自己那一家。
                if c.last().unwrap() != "usage" {
                    return None;
                }
                *ran.borrow_mut() += 1;
                out.map(str::to_string)
            };
            b.center.read_command(now, &run, &|_| signed);
        };
        let good = r#"{"b":[{"id":"w","left":0.4,"at":"2027-01-02T03:47:59Z"},{"id":"z","left":0.1}]}"#;

        ask(NOW, Some(false), Some(good));
        assert_eq!(*ran.borrow(), 0, "没登录不许跑：它可能会打开浏览器");
        ask(NOW + HTTP_EVERY, Some(true), Some(good));
        let i = b.item("cmdq");
        assert_eq!((i.windows.len(), i.windows[0].used, i.problem), (1, 60, None));
        ask(NOW + HTTP_EVERY + 5, Some(true), Some(good));
        assert_eq!(*ran.borrow(), 1, "没到点不再问");
        // 这次没跑成：旧数字留着，说明为什么。
        ask(NOW + 2 * HTTP_EVERY, Some(true), None);
        let i = b.item("cmdq");
        assert_eq!((i.windows.len(), i.problem), (1, Some(QuotaProblem::Unreachable)));
        // 退出登录了：那是别人的账了。
        ask(NOW + 3 * HTTP_EVERY, Some(false), None);
        assert!(b.item("cmdq").windows.is_empty());
        // 没装就不提。
        put("no-such-program-anywhere");
        assert!(!b.center.view(Lang::Zh).items.iter().any(|i| i.profile == "cmdq"));
    }

    #[test]
    fn with_nothing_configured_nobody_has_a_reading_and_each_says_why() {
        let b = bench();
        b.center.read_local(NOW, Some(b.home.path()));
        b.center.read_http(NOW, &|_, _| panic!("没有密钥不该发请求"));
        let v = b.center.view(Lang::Zh);
        // 装没装 agy 看这台电脑，它另有测试。
        let got: Vec<_> = v
            .items
            .iter()
            .filter(|i| i.profile != "antigravity")
            .map(|i| (i.label.as_str(), i.problem.clone().unwrap()))
            .collect();
        use QuotaProblem::*;
        assert_eq!(
            got,
            [
                ("Claude", if cfg!(windows) { NotOnWindows } else { NotYet }),
                ("Codex", NotYet),
                ("DC", NoKey),
                ("Kimi", NoKey),
                ("DeepSeek", NoKey),
                ("GLM", NotOffered),
            ]
        );
        assert!(v.items.iter().all(|i| !i.has_reading() && i.machine.is_none()));
        assert!(!b.home.path().join("quota.json").exists(), "没东西可存就不建文件");
    }

    #[test]
    fn a_restart_shows_the_old_numbers_and_does_not_repeat_the_reminder() {
        let b = bench();
        b.claude(82, NOW + 9000, NOW);
        let said = b.heard();
        assert_eq!(said.len(), 1);
        assert!(said[0].contains("Claude") && said[0].contains("82%"), "{said:?}");

        let (again, events) = center(b.home.path(), &b.secrets);
        let v = again.view(Lang::Zh);
        assert_eq!((v.items[0].windows[0].used, v.items[0].windows[0].read_at), (82, NOW));
        assert_eq!(v.notices.len(), 1);
        again.read_local(NOW + 60, Some(b.home.path()));
        assert!(events.try_recv().is_err(), "重启后又提醒了一遍");

        // 接着涨到 95：再提醒一次，编号比上一条大。
        let b = Bench { center: again, events, ..b };
        b.claude(96, NOW + 9000, NOW + 90);
        assert_eq!(b.heard().len(), 1);
        let ids: Vec<_> = b.center.view(Lang::Zh).notices.iter().map(|n| n.id).collect();
        assert!(ids.len() == 2 && ids[0] < ids[1], "{ids:?}");
    }

    #[cfg(unix)]
    #[test]
    fn the_saved_file_is_private_and_a_broken_one_is_ignored() {
        use std::os::unix::fs::PermissionsExt;
        let b = bench();
        b.claude(10, NOW + 9000, NOW);
        let f = b.home.path().join("quota.json");
        assert_eq!(std::fs::metadata(&f).unwrap().permissions().mode() & 0o777, 0o600);
        std::fs::write(&f, "{\"items\":").unwrap();
        let (c, _rx) = center(b.home.path(), &b.secrets);
        assert!(!c.view(Lang::Zh).items[0].has_reading());
    }

    #[test]
    fn codex_is_read_from_its_own_folder() {
        let b = bench();
        // 测试进程自己设了 CODEX_HOME 的话就会读到别处去，用 profile 里的 env 钉住。
        let root = b.home.path().join("cx");
        let day = root.join("sessions/2026/12/31");
        std::fs::create_dir_all(&day).unwrap();
        std::fs::write(
            day.join("a.jsonl"),
            r#"{"timestamp":"2026-12-31T20:20:47Z","payload":{"rate_limits":{"limit_id":"codex","primary":{"used_percent":4.0,"window_minutes":10080,"resets_at":1799372467},"secondary":null}}}"#,
        )
        .unwrap();
        let dir = b.home.path().join("profiles");
        std::fs::create_dir_all(&dir).unwrap();
        let quota = "[quota]\nsource=\"jsonl\"\nroot=\"~/.codex\"\nroot_env=\"CODEX_HOME\"\ndir=\"sessions\"";
        std::fs::write(
            dir.join("codex.toml"),
            format!("name=\"codex\"\ncommand=[\"codex\"]\n[env]\nCODEX_HOME={:?}\n{quota}", root.display().to_string()),
        )
        .unwrap();
        b.center.read_local(NOW, Some(b.home.path()));
        let w = &b.item("codex").windows[0];
        assert_eq!((w.used, w.minutes, w.resets_at), (4, Some(10_080), Some(1_799_372_467)));
    }

    /// 记下问了谁、带的哪把钥匙；回答由 `reply` 定。
    fn asked<'a>(
        log: &'a RefCell<Vec<String>>,
        reply: Result<(u16, &'static str), http::NoAnswer>,
    ) -> impl Fn(&str, &str) -> Result<(u16, String), http::NoAnswer> + 'a {
        move |_, k| {
            log.borrow_mut().push(k.to_string());
            reply.map(|(c, b)| (c, b.to_string()))
        }
    }

    const KIMI: &str = r#"{"data":{"available_balance":36.2}}"#;

    #[test]
    fn a_site_is_asked_every_ten_minutes_and_less_often_after_failures() {
        let b = bench();
        b.key("kimi", "k1");
        let log = RefCell::new(vec![]);
        let times = |from: u64, to: u64, reply| {
            log.borrow_mut().clear();
            for t in (from..to).step_by(60) {
                b.center.read_http(NOW + t, &asked(&log, reply));
            }
            log.borrow().len()
        };
        assert_eq!(times(0, 1800, Ok((200, KIMI))), 3);
        assert_eq!(b.item("kimi").balances[0].micros, 36_200_000);
        // 断网：1800 问一次，然后等 20 分钟、40 分钟。
        assert_eq!(times(1800, 1800 + 3600, Err(http::NoAnswer)), 2);
        let i = b.item("kimi");
        assert_eq!(i.problem, Some(QuotaProblem::Unreachable));
        assert_eq!(i.balances[0].micros, 36_200_000, "旧数字留着，自己会变灰");
        // 一直断着，最多等两小时。
        assert!((11..=14).contains(&times(5400, 5400 + 24 * 3600, Err(http::NoAnswer))));
    }

    #[test]
    fn a_refused_key_is_not_tried_again_until_it_changes() {
        let b = bench();
        b.key("kimi", "bad");
        let log = RefCell::new(vec![]);
        for t in (0..86_400).step_by(600) {
            b.center.read_http(NOW + t, &asked(&log, Ok((401, ""))));
        }
        assert_eq!(*log.borrow(), ["bad"]);
        assert_eq!(b.item("kimi").problem, Some(QuotaProblem::KeyRefused));
        b.key("kimi", "good");
        b.center.read_http(NOW + 86_401, &asked(&log, Ok((200, KIMI))));
        assert_eq!(*log.borrow(), ["bad", "good"]);
        assert_eq!(b.item("kimi").problem, None);
        // 密钥删了：数字跟着走，不再发请求。
        recover(b.secrets.lock()).remove("kimi").unwrap();
        b.center.read_http(NOW + 90_000, &|_, _| panic!("没密钥了"));
        assert!(!b.item("kimi").has_reading());
    }

    /// 自己写的 profile 把网址写到别的主机上：密钥不出门，原因写出来。
    #[test]
    fn a_foreign_url_never_sees_the_key() {
        let b = bench();
        let dir = b.home.path().join("profiles");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("mine.toml"),
            "name=\"mine\"\ncommand=[\"x\"]\n[api]\nbase_url=\"https://a.example/v1\"\nwire=\"openai\"\n[quota]\nsource=\"http\"\nurl=\"https://b.example/balance\"",
        )
        .unwrap();
        b.key("mine", "k");
        b.center.read_http(NOW, &|_, _| panic!("发出去了"));
        assert!(matches!(b.item("mine").problem, Some(QuotaProblem::BadRule(_))));
    }

    /// 密钥不进存盘的文件，也不进给界面的答复。
    #[test]
    fn the_key_is_never_stored_or_answered() {
        let b = bench();
        b.key("kimi", "sk-very-secret");
        b.center.read_http(NOW, &|_, _| Ok((200, KIMI.into())));
        let file = std::fs::read_to_string(b.home.path().join("quota.json")).unwrap();
        let view = serde_json::to_string(&b.center.view(Lang::En)).unwrap();
        assert!(!file.contains("secret") && !view.contains("secret"));
    }
}
