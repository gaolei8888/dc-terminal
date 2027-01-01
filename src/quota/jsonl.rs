//! 从 codex 自己的会话记录里读额度。
//!
//! 一份记录能有几百 MB，所以只看最近改过的几个文件、只读尾巴。
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use super::{percent, Window};

/// 看几个最近改过的文件：刚开的会话还没写过额度，得往后多看几个。
const FILES: usize = 8;
/// 每个文件读多长的尾巴。实测最后一条额度离文件尾多在 1 KB 以内，最远 94 KB。
const TAIL: u64 = 512 * 1024;

/// 会话记录的目录。`env` 先问 profile 自己的 env 再问进程环境，由调用方接好。
pub fn dir_of(
    root: &str,
    root_env: Option<&str>,
    dir: &str,
    env: &dyn Fn(&str) -> Option<String>,
    home: Option<&Path>,
) -> Option<PathBuf> {
    let root = match root_env.and_then(env).filter(|v| !v.is_empty()) {
        Some(v) => PathBuf::from(v),
        None => match root.strip_prefix("~/") {
            Some(rest) => home?.join(rest),
            None => PathBuf::from(root),
        },
    };
    Some(root.join(dir))
}

/// 这个目录底下最新的一份读数；没有就是空的。
pub fn read(dir: &Path, limit_id: Option<&str>) -> Vec<Window> {
    let mut files = Vec::new();
    collect(dir, 0, &mut files);
    files.sort_by(|a, b| b.cmp(a));
    files
        .iter()
        .take(FILES)
        .filter_map(|(_, p)| last_reading(&tail(p)?, limit_id))
        .max_by_key(|w| w.iter().map(|w| w.read_at).max())
        .unwrap_or_default()
}

/// `sessions/年/月/日/*.jsonl`。接着聊的旧会话写回它原来那天的文件里，所以
/// 不能只看最近几天的目录。不跟软链接目录，也限深度，免得绕圈。
fn collect(dir: &Path, depth: u32, out: &mut Vec<(SystemTime, PathBuf)>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let Ok(kind) = e.file_type() else { continue };
        let path = e.path();
        if kind.is_dir() && depth < 5 {
            collect(&path, depth + 1, out);
        } else if kind.is_file() && path.extension().is_some_and(|x| x == "jsonl") {
            if let Ok(m) = e.metadata().and_then(|m| m.modified()) {
                out.push((m, path));
            }
        }
    }
}

fn tail(path: &Path) -> Option<String> {
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    f.seek(SeekFrom::Start(len.saturating_sub(TAIL))).ok()?;
    let mut buf = Vec::new();
    f.take(TAIL).read_to_end(&mut buf).ok()?;
    // 头一行可能是半截的（连汉字都可能切开），解不出来自然就跳过了。
    Some(String::from_utf8_lossy(&buf).into_owned())
}

fn last_reading(text: &str, limit_id: Option<&str>) -> Option<Vec<Window>> {
    text.lines()
        .rev()
        // 先按字面筛一遍，别把每一行对话都当 JSON 解。
        .filter(|l| l.contains("\"rate_limits\""))
        .find_map(|l| reading(l, limit_id))
}

/// 一行记录里的额度。只认 `payload.rate_limits` 这个位置：对话正文里提到
/// 这个词的是字符串，走不到这儿。
fn reading(line: &str, limit_id: Option<&str>) -> Option<Vec<Window>> {
    let v: serde_json::Value = serde_json::from_str(line).ok()?;
    let read_at = crate::sys::time::parse_utc(v.get("timestamp")?.as_str()?)?;
    let limits = v.get("payload")?.get("rate_limits")?.as_object()?;
    if let (Some(want), Some(got)) = (limit_id, limits.get("limit_id").and_then(|i| i.as_str())) {
        if want != got {
            return None;
        }
    }
    let windows: Vec<Window> = ["primary", "secondary"]
        .iter()
        .filter_map(|id| {
            let w = limits.get(*id)?.as_object()?;
            Some(Window {
                id: id.to_string(),
                minutes: w
                    .get("window_minutes")
                    .and_then(|m| m.as_u64())
                    .and_then(|m| u32::try_from(m).ok()),
                used: percent(w.get("used_percent")?.as_f64()?)?,
                resets_at: w.get("resets_at").and_then(|r| r.as_u64()),
                read_at,
            })
        })
        .collect();
    (!windows.is_empty()).then_some(windows)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(ts: &str, id: &str, primary: &str, secondary: &str) -> String {
        format!(
            r#"{{"timestamp":"{ts}","ordinal":1,"type":"event_msg","payload":{{"type":"token_count","info":null,"rate_limits":{{"limit_id":"{id}","limit_name":null,"primary":{primary},"secondary":{secondary},"credits":{{"has_credits":false}},"plan_type":"prolite"}}}}}}"#
        )
    }

    const WEEK: &str = r#"{"used_percent":25.0,"window_minutes":10080,"resets_at":1794234282}"#;

    #[test]
    fn the_last_usable_line_wins_and_keeps_its_own_time() {
        let text = [
            line("2026-11-03T17:50:55.448Z", "codex", r#"{"used_percent":1.0}"#, "null"),
            line("2026-11-03T17:51:55.448Z", "codex", WEEK, "null"),
            // 别的额度、两个窗口都是空的、正文里提到这个词、写了一半的行。
            line("2026-11-03T17:52:55.448Z", "premium", "null", "null"),
            line("2026-11-03T17:52:55.448Z", "other_model", WEEK, "null"),
            r#"{"timestamp":"2026-11-03T17:53:55Z","payload":{"text":"\"rate_limits\" 是什么"}}"#.into(),
            r#"{"timestamp":"2026-11-03T17:54:55Z","payload":{"rate_limits":{"prim"#.into(),
        ]
        .join("\n");
        assert_eq!(
            last_reading(&text, Some("codex")).unwrap(),
            [Window {
                id: "primary".into(),
                minutes: Some(10_080),
                used: 25,
                resets_at: Some(1_794_234_282),
                read_at: 1_793_728_315,
            }]
        );
        assert!(last_reading("", None).is_none());
    }

    #[test]
    fn both_windows_are_read() {
        let l = line("2026-11-03T17:50:55Z", "codex", r#"{"used_percent":4,"window_minutes":300,"resets_at":9}"#, WEEK);
        let got = reading(&l, None).unwrap();
        assert_eq!(got.iter().map(|w| w.used).collect::<Vec<_>>(), [4, 25]);
    }

    /// 取的是**读数**最新的，不是文件改得最晚的；大文件只读尾巴；接着聊的旧
    /// 会话在老日期目录里也找得到。
    #[test]
    fn the_newest_reading_across_files_is_found_from_the_tails() {
        let tmp = tempfile::tempdir().unwrap();
        let (a, b) = (tmp.path().join("2026/11/01"), tmp.path().join("2026/12/31"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let mut big = "额".repeat(TAIL as usize / 2);
        big.push('\n');
        big.push_str(&line("2026-12-31T10:00:00Z", "codex", r#"{"used_percent":60}"#, "null"));
        std::fs::write(a.join("resumed.jsonl"), big).unwrap();
        std::fs::write(
            b.join("new.jsonl"),
            line("2026-12-31T09:00:00Z", "codex", r#"{"used_percent":50}"#, "null"),
        )
        .unwrap();
        std::fs::write(b.join("notes.txt"), line("2027-12-31T09:00:00Z", "codex", WEEK, "null")).unwrap();
        let got = read(tmp.path(), Some("codex"));
        assert_eq!(got[0].used, 60);
        assert!(read(&tmp.path().join("nope"), None).is_empty());
    }

    #[test]
    fn the_folder_honours_the_environment_variable() {
        let home = Path::new("/h");
        let none = |_: &str| None;
        let set = |k: &str| (k == "CODEX_HOME").then(|| "/elsewhere".to_string());
        let empty = |_: &str| Some(String::new());
        let at = |env: &dyn Fn(&str) -> Option<String>, home| {
            dir_of("~/.codex", Some("CODEX_HOME"), "sessions", env, home)
        };
        assert_eq!(at(&none, Some(home)), Some("/h/.codex/sessions".into()));
        assert_eq!(at(&empty, Some(home)), Some("/h/.codex/sessions".into()));
        assert_eq!(at(&set, None), Some("/elsewhere/sessions".into()));
        assert_eq!(at(&none, None), None);
    }
}
