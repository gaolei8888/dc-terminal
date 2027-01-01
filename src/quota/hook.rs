//! `dct quota-hook <profile> <dct 家目录>`：claude 每次刷新底栏都跑它一遍。
//!
//! 做两件事：把 stdin 里的 `rate_limits` 记下来，然后**变成**用户自己的
//! statusLine 命令（`exec`，同一份 stdin，输出和退出码天然就是它的）。
//! 任何一步记不成都不许影响第二件事。用户的设置文件只读不写。
//!
//! 它跑得很勤，新的一次来了 claude 会把上一次杀掉，所以：不等锁、不落盘同步、
//! 不留第二个进程。Windows 上先不接（命令要过一层 shell，没测过）。
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

#[cfg(unix)]
use super::merge;
#[cfg(any(unix, test))]
use super::percent;
use super::Window;

/// 跑用户那条命令时带上。看见它就说明绕回自己了，立刻收手。
#[cfg(unix)]
const GUARD: &str = "DCT_QUOTA_HOOK";

/// claude 的窗口叫什么、多长。
#[cfg(any(unix, test))]
const WINDOWS: [(&str, u32); 2] = [("five_hour", 300), ("seven_day", 7 * 24 * 60)];

/// 这一家的读数存哪儿。名字要当文件名用，不像样的不接。
pub fn file_for(home: &Path, profile: &str) -> Option<PathBuf> {
    let ok = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
    (!profile.is_empty() && !profile.starts_with('.') && profile.chars().all(ok))
        .then(|| home.join("quota-hook").join(format!("{profile}.json")))
}

/// 守护进程那头读它。没有、读不懂都是空的。
pub fn load(path: &Path) -> Vec<Window> {
    std::fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

// ---------- 开会话时加的参数 ----------

/// 开会话时该追加的参数。加不了（名字不像样、命令里已经有这个参数了——用户
/// 自己写的那份比额度要紧）就是空的。
///
/// 把用户自己 statusLine 里的别的设置（`padding`、`refreshInterval`……）一起
/// 抄进去：`--settings` 盖掉的是整个 statusLine，不抄他的底栏就变样了。
pub fn session_args(
    args: &[String],
    command: &[String],
    profile: &str,
    exe: &Path,
    home: &Path,
    user: Option<Map<String, Value>>,
) -> Vec<String> {
    let taken = |flag: &String| {
        command
            .iter()
            .any(|c| c == flag || c.strip_prefix(flag.as_str()).is_some_and(|r| r.starts_with('=')))
    };
    let flags = args.iter().filter(|a| a.starts_with('-'));
    let (Some(_), Some(exe), Some(dir)) = (file_for(home, profile), exe.to_str(), home.to_str())
    else {
        return Vec::new();
    };
    if flags.into_iter().any(taken) {
        return Vec::new();
    }
    let mut line = user.unwrap_or_default();
    line.insert("type".into(), "command".into());
    line.insert(
        "command".into(),
        format!("{} quota-hook {} {}", quote(exe), quote(profile), quote(dir)).into(),
    );
    let settings = serde_json::json!({ "statusLine": line }).to_string();
    args.iter().map(|a| a.replace("{settings}", &settings)).collect()
}

/// 套进单引号，给 `/bin/sh -c` 用。
fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

// ---------- 用户自己的 statusLine ----------

/// 用户自己配的 statusLine，按 claude 的优先级从低到高叠：用户、项目、项目本地。
/// （再往上是 `--settings`，就是我们自己；公司统一下发的比它还高，那时候根本
/// 轮不到我们跑。）没配、配的不是命令，是 `None`。
pub fn user_statusline(
    config_dir: Option<&Path>,
    project: &Path,
    user_home: Option<&Path>,
) -> Option<Map<String, Value>> {
    let mut files = Vec::new();
    files.extend(config_dir.map(|d| d.join("settings.json")));
    let here = project.join(".claude");
    files.push(here.join("settings.json"));
    // 本地那份在仓库根上；以前版本留在启动目录里的那份 claude 也还读，让着根上的。
    files.push(here.join("settings.local.json"));
    if let Some(root) = local_root(project, user_home) {
        files.push(root.join(".claude").join("settings.local.json"));
    }
    let mut line = Map::new();
    for f in files {
        let Ok(text) = std::fs::read_to_string(&f) else {
            continue;
        };
        let Ok(mut v) = serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}')) else {
            continue;
        };
        if let Some(Value::Object(m)) = v.get_mut("statusLine").map(Value::take) {
            line.extend(m);
        }
    }
    command_of(&line).is_some().then_some(line)
}

fn command_of(line: &Map<String, Value>) -> Option<&str> {
    let text = |k| line.get(k).and_then(Value::as_str);
    (text("type") == Some("command"))
        .then(|| text("command"))?
        .filter(|c| !c.trim().is_empty())
}

/// 用户设置放哪儿：`CLAUDE_CONFIG_DIR`，没设就是 `~/.claude`。
pub fn config_dir(env: Option<String>, user_home: Option<&Path>) -> Option<PathBuf> {
    match env.filter(|d| !d.is_empty()) {
        Some(d) => Some(PathBuf::from(d)),
        None => user_home.map(|h| h.join(".claude")),
    }
}

/// `settings.local.json` 所在的仓库根（工作树算主仓库的根）。照 claude 文档：
/// 不在仓库里、根就是家目录、根或它的 `.git` / `.claude` 不归自己时不算。
#[cfg(unix)]
fn local_root(project: &Path, user_home: Option<&Path>) -> Option<PathBuf> {
    use std::os::unix::fs::MetadataExt;
    let top = project.ancestors().find(|d| d.join(".git").exists())?;
    let dot = top.join(".git");
    let root = match std::fs::read_to_string(&dot) {
        // `.git` 是文件：工作树写着 `gitdir: <主仓库>/.git/worktrees/<名字>`。
        // 子模块也是文件，但它自己就是根。
        Ok(s) => s
            .trim()
            .strip_prefix("gitdir:")
            .map(|p| top.join(p.trim()))
            .and_then(|p| {
                let trees = p.parent()?;
                let git = trees.parent()?;
                (trees.ends_with("worktrees") && git.ends_with(".git")).then(|| git.parent())?
                    .map(Path::to_path_buf)
            })
            .unwrap_or_else(|| top.to_path_buf()),
        Err(_) => top.to_path_buf(),
    };
    // SAFETY: 只问自己的用户号，没有参数。
    let me = unsafe { libc::geteuid() };
    let mine = |p: &Path| std::fs::metadata(p).is_ok_and(|m| m.uid() == me);
    let claude = root.join(".claude");
    let ok = user_home != Some(root.as_path())
        && mine(&root)
        && mine(&root.join(".git"))
        && (!claude.exists() || mine(&claude));
    ok.then_some(root)
}

#[cfg(not(unix))]
fn local_root(_project: &Path, _user_home: Option<&Path>) -> Option<PathBuf> {
    None
}

// ---------- 读数 ----------

/// 从 claude 给的 JSON 里取额度。第二个值：`read_at` 是不是数字本身的时间。
///
/// 好几个会话各交各的，闲着的那个刷新底栏时交的是它上次回答时的老数字，而
/// JSON 里没有直说「这是什么时候的」。`prompt_cache` 能推出来：缓存到期时间减去
/// 缓存寿命，就是上次回答的时刻。推不出来就当「刚交过来」，由 `merge` 去把关。
#[cfg(any(unix, test))]
fn reading(v: &Value, now: u64) -> (Vec<Window>, bool) {
    let answered = v.get("prompt_cache").and_then(|c| {
        let ttl = match c.get("ttl")?.as_str()? {
            "5m" => 300,
            "1h" => 3600,
            _ => return None,
        };
        c.get("expires_at")?.as_u64()?.checked_sub(ttl)
    });
    // 比现在还晚的不信（缓存被后来的请求续过、两边钟不齐）。
    let read_at = answered.unwrap_or(now).min(now);
    let windows = WINDOWS
        .iter()
        .filter_map(|(id, minutes)| {
            let w = v.get("rate_limits")?.get(*id)?;
            Some(Window {
                id: id.to_string(),
                minutes: Some(*minutes),
                used: percent(w.get("used_percentage")?.as_f64()?)?,
                resets_at: w.get("resets_at").and_then(Value::as_u64),
                read_at,
            })
        })
        .filter(|w| !w.expired(now))
        .collect();
    (windows, answered.is_some())
}

/// 并进存着的那份。好几个会话会同时来：拿不到锁就再试几下，还不行就算了
/// （下一次刷新马上又来），绝不让底栏等着。
#[cfg(unix)]
fn save(path: &Path, new: &[Window], timed: bool) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::fd::AsRawFd;
    let dir = path.parent().unwrap_or(Path::new("."));
    if !dir.is_dir() {
        std::fs::create_dir_all(dir)?;
        crate::sys::fs::restrict_dir_to_owner(dir)?;
    }
    let lock = crate::sys::fs::create_private(&path.with_extension("lock"))?;
    let mut tries = 0;
    // SAFETY: fd 在 `lock` 活着的时候一直有效；进程没了锁自己就放开。
    while unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        tries += 1;
        if tries > 10 {
            return Err(std::io::ErrorKind::WouldBlock.into());
        }
        std::thread::sleep(std::time::Duration::from_millis(3));
    }
    let old = load(path);
    let merged = merge(&old, new, timed);
    if merged == old {
        return Ok(());
    }
    // 锁着，临时文件名不会撞。不 fsync：断电丢一次读数不要紧，底栏卡一下要紧。
    let tmp = path.with_extension("tmp");
    crate::sys::fs::create_private(&tmp)?.write_all(&serde_json::to_vec(&merged)?)?;
    std::fs::rename(&tmp, path)
}

// ---------- 命令本体 ----------

/// `dct quota-hook`。用户有自己的命令时不返回（变成它了）。
#[cfg(unix)]
pub fn run(args: &[String]) -> i32 {
    use std::io::Read;
    if std::env::var_os(GUARD).is_some() {
        return 0;
    }
    let mut input = Vec::new();
    let _ = std::io::stdin().lock().read_to_end(&mut input);
    let v: Value = serde_json::from_slice(&input).unwrap_or(Value::Null);

    if let [profile, home] = args {
        if let Some(path) = file_for(Path::new(home), profile) {
            let (windows, timed) = reading(&v, crate::sys::time::now());
            if !windows.is_empty() {
                let _ = save(&path, &windows, timed);
            }
        }
    }

    let home = crate::sys::home();
    let config = config_dir(std::env::var("CLAUDE_CONFIG_DIR").ok(), home.as_deref());
    let project = v
        .pointer("/workspace/project_dir")
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("CLAUDE_PROJECT_DIR").map(PathBuf::from))
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_default();
    match user_statusline(config.as_deref(), &project, home.as_deref()) {
        Some(line) => become_command(command_of(&line).unwrap_or_default(), &input),
        // 没配过：什么都不打印，claude 就照没有底栏画。
        None => 0,
    }
}

#[cfg(not(unix))]
pub fn run(_args: &[String]) -> i32 {
    0
}

/// 变成用户那条命令。跟 claude 一样：`/bin/sh -c`，stdin 是一个 socket
/// （2026-12 用 2.1.358 实测），别的（目录、环境、stdout、stderr）原样继承。
#[cfg(unix)]
fn become_command(command: &str, input: &[u8]) -> i32 {
    use std::os::unix::process::CommandExt;
    let stdin = match stdin_with(input) {
        Ok(s) => s,
        Err(_) => std::process::Stdio::null(),
    };
    let e = std::process::Command::new("/bin/sh")
        .arg("-c")
        .arg(command)
        .env(GUARD, "1")
        .stdin(stdin)
        .exec();
    eprintln!("dct quota-hook: {e}");
    126
}

/// 一个读出来就是 `input` 的 stdin。exec 之后没有人能接着往里写，所以得一次
/// 塞进去；塞不下（缓冲区几 KB，平时那份不到 2 KB）就改用一个已经删掉名字的
/// 临时文件。
#[cfg(unix)]
fn stdin_with(input: &[u8]) -> std::io::Result<std::process::Stdio> {
    use std::io::{Seek, Write};
    let (mut tx, rx) = std::os::unix::net::UnixStream::pair()?;
    tx.set_nonblocking(true)?;
    if tx.write_all(input).is_ok() {
        return Ok(std::os::fd::OwnedFd::from(rx).into());
    }
    let mut name = [0u8; 8];
    getrandom::getrandom(&mut name).map_err(|_| std::io::ErrorKind::Other)?;
    let path = std::env::temp_dir().join(format!("dct-hook-{:x}", u64::from_le_bytes(name)));
    let mut f = {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)?
    };
    std::fs::remove_file(&path)?;
    f.write_all(input)?;
    f.rewind()?;
    Ok(f.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(path: &Path, body: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
    }

    fn line(cmd: &str) -> String {
        format!(r#"{{"model":"x","statusLine":{{"type":"command","command":"{cmd}"}}}}"#)
    }

    fn cmd(config: &Path, project: &Path) -> Option<String> {
        user_statusline(Some(config), project, None)
            .and_then(|l| command_of(&l).map(str::to_string))
    }

    #[test]
    fn local_beats_project_beats_user() {
        let tmp = tempfile::tempdir().unwrap();
        let (cfg, prj) = (tmp.path().join("cfg"), tmp.path().join("prj"));
        assert_eq!(cmd(&cfg, &prj), None);
        put(&cfg.join("settings.json"), r#"{"statusLine":{"type":"command","command":"user","padding":2}}"#);
        assert_eq!(cmd(&cfg, &prj).as_deref(), Some("user"));
        put(&prj.join(".claude/settings.json"), &line("project"));
        assert_eq!(cmd(&cfg, &prj).as_deref(), Some("project"));
        put(&prj.join(".claude/settings.local.json"), &line("local"));
        assert_eq!(cmd(&cfg, &prj).as_deref(), Some("local"));
        // 读坏的那份跳过，不影响别的。
        put(&prj.join(".claude/settings.local.json"), "{ 写了一半");
        assert_eq!(cmd(&cfg, &prj).as_deref(), Some("project"));
        let merged = user_statusline(Some(&cfg), &prj, None).unwrap();
        assert_eq!(merged["padding"], 2);
        // 不是命令的不跑。
        put(&prj.join(".claude/settings.json"), r#"{"statusLine":{"type":"static"}}"#);
        assert_eq!(cmd(&cfg, &prj), None);
    }

    /// 在仓库的子目录、工作树里开的会话，本地设置在主仓库的根上。
    #[cfg(unix)]
    #[test]
    fn the_local_file_lives_at_the_main_checkouts_root() {
        let tmp = tempfile::tempdir().unwrap();
        let (cfg, main) = (tmp.path().join("cfg"), tmp.path().join("main"));
        let sub = main.join("a/b");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::create_dir_all(main.join(".git/worktrees/w")).unwrap();
        put(&main.join(".claude/settings.local.json"), &line("root"));
        assert_eq!(cmd(&cfg, &sub).as_deref(), Some("root"));
        let tree = tmp.path().join("w");
        put(&tree.join(".git"), &format!("gitdir: {}\n", main.join(".git/worktrees/w").display()));
        assert_eq!(cmd(&cfg, &tree).as_deref(), Some("root"));
        // 启动目录里留着的旧文件让着根上的。
        put(&sub.join(".claude/settings.local.json"), &line("old"));
        assert_eq!(cmd(&cfg, &sub).as_deref(), Some("root"));
        // 家目录自己是仓库时不算。
        assert_eq!(local_root(&sub, Some(&main)), None);
    }

    #[test]
    fn the_config_folder_follows_the_environment() {
        let h = Path::new("/h");
        assert_eq!(config_dir(None, Some(h)), Some("/h/.claude".into()));
        assert_eq!(config_dir(Some(String::new()), Some(h)), Some("/h/.claude".into()));
        assert_eq!(config_dir(Some("/c".into()), Some(h)), Some("/c".into()));
    }

    #[test]
    fn the_session_argument_points_at_the_hook_and_keeps_the_users_padding() {
        let args = ["--settings".to_string(), "{settings}".to_string()];
        let user = serde_json::json!({"type":"command","command":"mine","padding":3});
        let got = session_args(
            &args,
            &["claude".into()],
            "claude",
            Path::new("/Users/o'neil/dct"),
            Path::new("/h/.dct"),
            user.as_object().cloned(),
        );
        assert_eq!(got[0], "--settings");
        let v: Value = serde_json::from_str(&got[1]).unwrap();
        assert_eq!(v["statusLine"]["padding"], 3);
        assert_eq!(v["statusLine"]["type"], "command");
        assert_eq!(
            v["statusLine"]["command"],
            r"'/Users/o'\''neil/dct' quota-hook 'claude' '/h/.dct'"
        );
    }

    #[test]
    fn nothing_is_added_over_the_users_own_flag_or_for_an_odd_name() {
        let args = ["--settings".to_string(), "{settings}".to_string()];
        let go = |cmd: &[&str], name| {
            let cmd: Vec<String> = cmd.iter().map(|s| s.to_string()).collect();
            session_args(&args, &cmd, name, Path::new("/d"), Path::new("/h"), None).len()
        };
        assert_eq!(go(&["claude"], "claude"), 2);
        assert_eq!(go(&["claude", "--settings", "x"], "claude"), 0);
        assert_eq!(go(&["claude", "--settings={}"], "claude"), 0);
        assert_eq!(go(&["claude"], "../x"), 0);
        assert_eq!(go(&["claude"], ""), 0);
    }

    const NOW: u64 = 1_798_793_800;

    fn payload(five: &str, cache: &str) -> Value {
        serde_json::from_str(&format!(
            r#"{{"session_name":"secret name","cwd":"/secret","rate_limits":{{{five}"seven_day":{{"used_percentage":41,"resets_at":1798876800}}}}{cache}}}"#
        ))
        .unwrap()
    }

    #[test]
    fn the_reading_carries_the_time_of_the_answer() {
        let five = r#""five_hour":{"used_percentage":4.9,"resets_at":1798810200},"#;
        let (w, timed) = reading(&payload(five, r#","prompt_cache":{"ttl":"1h","expires_at":1798797336}"#), NOW);
        assert!(timed);
        assert_eq!(
            w.iter().map(|w| (w.id.as_str(), w.used, w.read_at)).collect::<Vec<_>>(),
            [("five_hour", 4, 1_798_793_736), ("seven_day", 41, 1_798_793_736)]
        );
        // 缺一个窗口、没有缓存信息：剩下的照读，时间当作此刻。
        let (w, timed) = reading(&payload("", r#","prompt_cache":{"ttl":"1h","expires_at":null}"#), NOW);
        assert_eq!((w.len(), w[0].read_at, timed), (1, NOW, false));
        // 已经过了重置时间的窗口不记。
        assert!(reading(&payload(five, ""), 1_798_900_000).0.is_empty());
        for junk in ["null", "[]", r#"{"rate_limits":null}"#, r#"{"rate_limits":{"five_hour":{}}}"#] {
            assert!(reading(&serde_json::from_str(junk).unwrap(), NOW).0.is_empty(), "{junk}");
        }
    }

    /// 很多会话同时交读数：最后留下的是最新的那份，文件也始终是完整的。
    #[cfg(unix)]
    #[test]
    fn many_sessions_writing_at_once_leave_the_newest_reading() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let path = file_for(tmp.path(), "claude").unwrap();
        let w = |used, read_at| Window {
            id: "five_hour".into(),
            minutes: Some(300),
            used,
            resets_at: Some(NOW + 9000),
            read_at,
        };
        std::thread::scope(|s| {
            for t in 0..8u32 {
                let (path, w) = (&path, &w);
                s.spawn(move || {
                    for i in 0..25u32 {
                        let n = i * 8 + t;
                        // 拿不到锁会放弃；这里重试到存上为止，要看的是谁赢。
                        while save(path, &[w(n % 90, u64::from(n))], true).is_err() {}
                    }
                });
            }
        });
        assert_eq!(load(&path), [w(199 % 90, 199)]);
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}
