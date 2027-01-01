//! `dct task` / `dct done`：把话说给人听，事情在守护进程里做（同 `cli`）。
use std::io::{IsTerminal, Read, Write};

use super::cli::{say_error, Call};
use crate::i18n::{msg, Lang};
use crate::proto::{ErrorCode, Request, Response, TaskState, TaskView};

const DEFAULT_TIMEOUT_SECS: u64 = 2 * 3600;
/// 从管道最多读这么多：正文上限 8000 字，多读只是为了让守护进程说「太长」。
const MAX_PIPED: u64 = 256 * 1024;

/// 正文没写在命令行上，就从管道读。是终端就不等：没有内容。
pub(super) fn read_piped(mut from: impl Read + IsTerminal) -> String {
    if from.is_terminal() {
        return String::new();
    }
    let mut b = Vec::new();
    let _ = from.by_ref().take(MAX_PIPED).read_to_end(&mut b);
    String::from_utf8_lossy(&b).into_owned()
}

/// `90m`、`2h`、`1d`。
fn parse_span(s: &str) -> Option<u64> {
    let (n, unit) = s.split_at(s.len().checked_sub(1).filter(|i| s.is_char_boundary(*i))?);
    let unit = match unit {
        "m" => 60,
        "h" => 3600,
        "d" => 86400,
        _ => return None,
    };
    n.parse::<u64>().ok()?.checked_mul(unit).filter(|s| *s > 0)
}

/// 取出 `--timeout`（`--timeout=2h` 也行），剩下的是正文。`None` = 写错了。
fn split_timeout(args: &[String]) -> Option<(u64, String)> {
    let (mut secs, mut words) = (DEFAULT_TIMEOUT_SECS, Vec::new());
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == "--timeout" {
            secs = parse_span(it.next()?)?;
        } else if let Some(v) = a.strip_prefix("--timeout=") {
            secs = parse_span(v)?;
        } else {
            words.push(a.as_str());
        }
    }
    Some((secs, words.join(" ")))
}

/// 问一句。守护进程报的错印出来，回 `None`。
fn ask(call: Call, req: Request, err: &mut dyn Write, lang: Lang) -> Option<Response> {
    let code = match call(req) {
        Ok(Response::Error(e)) => e,
        Ok(r) => return Some(r),
        Err(e) => match e.downcast::<crate::proto::CodedError>() {
            Ok(c) => c.0,
            Err(e) => ErrorCode::Internal(e.to_string()),
        },
    };
    say_error(err, lang, &code);
    None
}

fn unexpected(r: Response, err: &mut dyn Write, lang: Lang) -> i32 {
    say_error(err, lang, &ErrorCode::Internal(format!("{r:?}")));
    1
}

#[allow(clippy::too_many_arguments)]
pub(super) fn task(
    call: Call,
    out: &mut dyn Write,
    err: &mut dyn Write,
    lang: Lang,
    args: &[String],
    from_session: Option<u32>,
    piped: &dyn Fn() -> String,
    now: u64,
) -> i32 {
    let usage = |err: &mut dyn Write| {
        let _ = writeln!(err, "{}", msg::task_usage(lang));
        2
    };
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["list"] => match ask(call, Request::TaskList, err, lang) {
            Some(Response::Tasks { tasks, damaged }) => {
                list(out, err, lang, &tasks, damaged, now);
                0
            }
            Some(r) => unexpected(r, err, lang),
            None => 1,
        },
        ["show", id] => match ask(call, Request::TaskList, err, lang) {
            Some(Response::Tasks { tasks, .. }) => show(out, err, lang, &tasks, id, now),
            Some(r) => unexpected(r, err, lang),
            None => 1,
        },
        ["cancel", id] => {
            let id = id.to_string();
            match ask(call, Request::TaskCancel { id, from_session }, err, lang) {
                Some(Response::Task(t)) => {
                    let _ = writeln!(out, "{}", msg::task_cancelled(lang, &t.id));
                    0
                }
                Some(r) => unexpected(r, err, lang),
                None => 1,
            }
        }
        // 地址里一定有 `/`；`list`、`cancel` 少了参数之类的都落到用法上。
        [to, ..] if to.contains('/') => {
            let Some((timeout_s, mut text)) = split_timeout(&args[1..]) else {
                return usage(err);
            };
            if text.trim().is_empty() {
                text = piped();
            }
            if text.trim().is_empty() {
                return usage(err);
            }
            let req = Request::TaskSend {
                to: to.trim().to_string(),
                text,
                timeout_s,
                from_session,
            };
            match ask(call, req, err, lang) {
                Some(Response::TaskSent { task, reach }) => {
                    if let TaskState::Failed(why) = &task.state {
                        let _ = writeln!(err, "{}  {}", task.peer, msg::task_fail(lang, why));
                        return 1;
                    }
                    let back = task.session.is_some();
                    let s = msg::task_sent(lang, &task.id, &task.peer, reach, back);
                    let _ = writeln!(out, "{s}");
                    0
                }
                Some(r) => unexpected(r, err, lang),
                None => 1,
            }
        }
        _ => usage(err),
    }
}

pub(super) fn done(
    call: Call,
    out: &mut dyn Write,
    err: &mut dyn Write,
    lang: Lang,
    args: &[String],
    from_session: Option<u32>,
    piped: &dyn Fn() -> String,
) -> i32 {
    let failed = args.iter().skip(1).any(|a| a == "--failed");
    let words: Vec<&str> = args
        .iter()
        .skip(1)
        .filter(|a| *a != "--failed")
        .map(String::as_str)
        .collect();
    let mut text = words.join(" ");
    if !args.is_empty() && text.trim().is_empty() {
        text = piped();
    }
    let Some(id) = args
        .first()
        .filter(|a| !a.starts_with('-') && !text.trim().is_empty())
    else {
        let _ = writeln!(err, "{}", msg::done_usage(lang));
        return 2;
    };
    let req = Request::TaskDone {
        id: id.clone(),
        text,
        failed,
        from_session,
    };
    match ask(call, req, err, lang) {
        Some(Response::Task(t)) => {
            let _ = writeln!(out, "{}", msg::task_handed_in(lang, &t.id, &t.peer));
            0
        }
        Some(r) => unexpected(r, err, lang),
        None => 1,
    }
}

fn line(lang: Lang, t: &TaskView, now: u64) -> String {
    let first: String = t
        .body
        .lines()
        .next()
        .unwrap_or("")
        .chars()
        .take(40)
        .collect();
    let here = t.session.map(|n| format!("  [{n}]")).unwrap_or_default();
    format!(
        "#{}  {}{here}  {}  {}\n    {first}",
        t.id,
        t.peer,
        msg::task_state(lang, &t.state, t.overdue),
        msg::task_ago(lang, now.saturating_sub(t.created_at)),
    )
}

fn list(
    out: &mut dyn Write,
    err: &mut dyn Write,
    lang: Lang,
    tasks: &[TaskView],
    damaged: Option<String>,
    now: u64,
) {
    if let Some(p) = damaged {
        let _ = writeln!(err, "{}", msg::task_damaged(lang, &p));
    }
    if tasks.is_empty() {
        let _ = writeln!(out, "{}", msg::task_none(lang));
        return;
    }
    for (sent, title) in [
        (true, msg::task_sent_title(lang)),
        (false, msg::task_received_title(lang)),
    ] {
        let mut some = tasks.iter().filter(|t| t.sent == sent).peekable();
        if some.peek().is_some() {
            let _ = writeln!(out, "{title}");
        }
        for t in some {
            let _ = writeln!(out, "{}", line(lang, t, now));
        }
    }
}

fn show(
    out: &mut dyn Write,
    err: &mut dyn Write,
    lang: Lang,
    tasks: &[TaskView],
    id: &str,
    now: u64,
) -> i32 {
    let id = id.trim().trim_start_matches('#').to_ascii_lowercase();
    let mut hit = false;
    // 派给本机会话的，派出和收到两份都有，都给看。
    for t in tasks.iter().filter(|t| t.id == id) {
        hit = true;
        let title = match t.sent {
            true => msg::task_sent_title(lang),
            false => msg::task_received_title(lang),
        };
        let _ = writeln!(
            out,
            "{title}\n#{}  {}  {}  {}\n\n{}",
            t.id,
            t.peer,
            msg::task_state(lang, &t.state, t.overdue),
            msg::task_ago(lang, now.saturating_sub(t.created_at)),
            t.body
        );
        if let Some(r) = &t.result {
            let _ = writeln!(out, "\n{}\n{r}", msg::task_result_title(lang));
        }
    }
    if hit {
        return 0;
    }
    say_error(
        err,
        lang,
        &ErrorCode::Mesh(crate::proto::MeshProblem::NoSuchTask(id)),
    );
    1
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::{MeshProblem, TaskFail, TaskReach, TaskRefusal};

    fn view(state: TaskState) -> TaskView {
        TaskView {
            now: None,
            lost: false,
            auto: None,
            id: "a1b2c3".into(),
            sent: true,
            peer: "Mac 2/#39".into(),
            session: Some(1),
            state,
            body: "跑测试\n第二行".into(),
            result: None,
            created_at: 1000,
            overdue: false,
        }
    }

    /// 跑一条命令，回 `(退出码, 标准输出, 标准错误, 发出去的请求)`。
    fn run(cmd: &str, args: &[&str], piped: &str, r: Response) -> (i32, String, String, String) {
        let (mut out, mut err, mut seen) = (vec![], vec![], String::new());
        let mut answer = Some(r);
        let mut call = |req: Request| {
            seen = serde_json::to_string(&req).unwrap();
            Ok(answer.take().expect("只该问一次"))
        };
        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let p = || piped.to_string();
        let (o, e) = (&mut out, &mut err);
        let code = match cmd {
            "task" => task(&mut call, o, e, Lang::Zh, &args, Some(1), &p, 8200),
            _ => done(&mut call, o, e, Lang::Zh, &args, Some(1), &p),
        };
        let s = |b: Vec<u8>| String::from_utf8(b).unwrap();
        (code, s(out), s(err), seen)
    }

    fn sent(state: TaskState, reach: TaskReach) -> Response {
        Response::TaskSent {
            task: view(state),
            reach,
        }
    }

    #[test]
    fn sending_says_whether_it_arrived_and_exits_0_unless_refused() {
        let to = ["Mac 2/#39", "跑测试"];
        let (c, out, _, seen) = run("task", &to, "", sent(TaskState::Queued, TaskReach::Yes));
        assert!(c == 0 && out.contains("#a1b2c3 已交给 Mac 2/#39"), "{out}");
        assert!(seen.contains(r#""timeout_s":7200"#), "{seen}");
        let (c, out, _, _) = run(
            "task",
            &to,
            "",
            sent(TaskState::Pending, TaskReach::Offline),
        );
        assert!(c == 0 && out.contains("不在线"), "{out}");
        let (c, out, _, _) = run(
            "task",
            &to,
            "",
            sent(TaskState::Pending, TaskReach::NoAnswer),
        );
        assert!(c == 0 && out.contains("太旧"), "{out}");
        let no = TaskState::Failed(TaskFail::Refused(TaskRefusal::NotAgent));
        let (c, out, err, _) = run("task", &to, "", sent(no, TaskReach::Yes));
        assert!(
            c == 1 && out.is_empty() && err.contains("不是智能体会话"),
            "{err}"
        );
    }

    #[test]
    fn timeout_can_sit_anywhere_and_text_can_come_from_a_pipe() {
        let ok = || sent(TaskState::Queued, TaskReach::Yes);
        let (_, _, _, seen) = run("task", &["A/b", "--timeout", "30m", "做事"], "", ok());
        assert!(
            seen.contains(r#""timeout_s":1800"#) && seen.contains(r#""text":"做事""#),
            "{seen}"
        );
        let (_, _, _, seen) = run("task", &["A/b", "--timeout=1d"], "管道来的\n", ok());
        assert!(
            seen.contains("管道来的") && seen.contains("86400"),
            "{seen}"
        );
    }

    #[test]
    fn bad_arguments_print_usage_and_ask_nothing() {
        for a in [
            &[][..],
            &["show"],
            &["cancel"],
            &["whatever"],
            &["A/b"],
            &["A/b", "x", "--timeout"],
            &["A/b", "x", "--timeout", "2小时"],
            &["A/b", "x", "--timeout", "0h"],
        ] {
            let (c, _, err, seen) = run("task", a, "", Response::Ok);
            assert!(
                c == 2 && err.contains("用法") && seen.is_empty(),
                "{a:?} {err}"
            );
        }
        for a in [
            &[][..],
            &["a1b2c3"],
            &["a1b2c3", "--failed"],
            &["--failed", "x"],
        ] {
            let (c, _, err, seen) = run("done", a, "", Response::Ok);
            assert!(
                c == 2 && err.contains("用法") && seen.is_empty(),
                "{a:?} {err}"
            );
        }
    }

    #[test]
    fn done_carries_the_result_and_the_failed_flag() {
        let r = || Response::Task(view(TaskState::Done));
        let (c, out, _, seen) = run("done", &["a1b2c3", "全绿"], "", r());
        assert!(
            c == 0 && out.contains("已交") && seen.contains(r#""failed":false"#),
            "{seen}"
        );
        let (_, _, _, seen) = run("done", &["a1b2c3", "--failed", "没权限"], "", r());
        assert!(
            seen.contains(r#""failed":true"#) && seen.contains(r#""text":"没权限""#),
            "{seen}"
        );
        let e = Response::Error(ErrorCode::Mesh(MeshProblem::TaskClosed));
        let (c, _, err, _) = run("done", &["a1b2c3", "x"], "", e);
        assert!(c == 1 && err.contains("已经有结果"), "{err}");
    }

    #[test]
    fn list_and_show_read_the_same_records() {
        let mut t = view(TaskState::Delivered);
        t.overdue = true;
        t.result = Some("半截".into());
        let r = || Response::Tasks {
            tasks: vec![t.clone()],
            damaged: Some("/x/tasks.json.bad-1".into()),
        };
        let (c, out, err, _) = run("task", &["list"], "", r());
        assert!(c == 0 && out.contains("已送达，已超时  2 小时前"), "{out}");
        assert!(
            !out.contains("第二行") && err.contains("tasks.json.bad-1"),
            "{out}{err}"
        );
        let (c, out, _, _) = run("task", &["show", "#A1B2C3"], "", r());
        assert!(
            c == 0 && out.contains("第二行") && out.contains("半截"),
            "{out}"
        );
        let (c, _, err, _) = run("task", &["show", "ffffff"], "", r());
        assert!(c == 1 && err.contains("没有编号"), "{err}");
    }
}
