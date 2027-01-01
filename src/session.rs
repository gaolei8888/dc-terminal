use crate::proto::{coded, EndedHow, ErrorCode, Operation};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use crate::channel::{debounce, Event, EventKind, DEBOUNCE_WINDOW};
use crate::git::{self, FileStat};
use crate::profile::Profile;
use crate::pty::{PtySession, ScreenSpan};

/// 一屏文字 + 光标 + 滚动状态 + 会话状态：`screen()` 的返回值，行的集合按
/// (行, 列) 排布 span，光标是 (行, 列)。
///
/// 状态挤在这里而不是让界面另发一次 `List`：贴在会话里时界面只调 `Screen`
/// （`List` 要逐个锁所有会话、取每个的最后一行，16ms 一轮太贵），所以进程
/// 死了它一无所知——会永远画那张空缓冲，底栏还写着「其余按键都发给 agent」。
/// 状态是这条 16ms 通路上唯一能捎回来的存活信号，而这里本来就已经持着锁了。
pub struct ScreenSnapshot {
    pub lines: Vec<Vec<ScreenSpan>>,
    pub cursor: (u16, u16),
    /// agent 自己把光标关掉了（`?25l`）。界面要跟着关，理由见
    /// `PtySession::cursor_hidden`。
    pub cursor_hidden: bool,
    pub scroll: ScrollState,
    pub state: SessionState,
}

/// 界面画底栏要用的全部滚动事实。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScrollState {
    #[serde(default)]
    pub agent_owns: bool,
    #[serde(default)]
    pub alt_screen: bool,
    #[serde(default)]
    pub max: usize,
    #[serde(default)]
    pub offset: usize,
    #[serde(default)]
    pub new_lines: usize,
}

/// `SessionManager::scroll` 的入参：相对滚几行，或者干脆回到底部。
/// 派生 `Serialize`/`Deserialize`：`proto::Request::Scroll` 直接把它嵌进
/// 线上请求，协议层不重新定义一份平行的滚动语义。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScrollBy {
    Rows(i32),
    Bottom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SessionState {
    Working,
    /// 由后续的 Bridge 在 agent 调用 ask_human 时设置；本计划内不会出现
    Asking,
    Idle,
    Stopped,
    /// agent 报错了（`error_pattern` 命中）。会话还活着、进程还在，
    /// 但屏幕上摆着一句失败——这跟「空闲」是两回事。
    Failed,
    /// profile 没给任何 pattern，我们不知道它在干什么。
    /// 显示「—」而不是猜一个——`shell` 以前就是被猜成「干活中」的。
    Unknown,
}

/// 一屏文字 → 状态。返回 `None` 表示「这屏说明不了任何事」，调用方
/// 保持原状态不动。
///
/// 抽成纯函数是为了能拿真实截屏当输入直接测。判定顺序有讲究：
///
/// - **错误压过一切。** 出错时屏幕上同时有错误和输入框提示，`idle_pattern`
///   一样匹得上；顺序反过来的话，最要紧的那个事实会被一句「空闲」盖掉——
///   用户以为 agent 在等他，其实那一轮已经废了。
/// - **busy 优先于 idle。** agent 干活时的「按 esc 中断」提示是稳定的，
///   而空闲时的输入框占位符用户一打字就没了。
///
/// # 两条都声明时，「都没匹配上」不再算空闲
///
/// 原来这里是「`busy_re` 一旦存在就不看 `idle_re`」：匹上是干活中，匹不上
/// 是空闲。那个推断只在 agent 的界面还活着的时候成立——而它卡死的时候，
/// 那行忙碌标记是因为**相反的原因**消失的。
///
/// 真出过一次：一个会话的 API 流在收到 8k token 之后半途断了，对端不再发
/// 字节也没关连接，claude 阻塞在那个读上，CPU 0%、六秒零读写、界面一帧都
/// 不再画。屏幕上没有忙碌标记，于是看板把它报成**「空闲」**——所有答案里
/// 最误导的那一个，它等于在对用户说「它在等你输入」。
///
/// 所以：两条都声明的 profile，「忙没匹上、闲也没匹上」得到的是 `None`
/// ——不表态，保持原状态。看板宁可继续写「干活中」（它确实还没干完），
/// 也不许谎称在等人。**只声明一条的 profile 行为一个字都没变**：那时候
/// 我们没有第二个标记，分不清「不忙」和「说不清」，只能沿用旧推断。
///
/// # 弹框等人：error > ask > busy > idle
///
/// 2026-11-19 本机 11 个「干活中」的会话，实际全停在 Claude 启动时的
/// 「信任这个文件夹吗」弹框上：弹框里既没有 `esc to interrupt` 也没有
/// 顶格的 `❯`，于是走了上面「不表态」那条路，状态永远停在建会话时的
/// Working——用户要找的「谁在等我」恰恰被藏进了「干活中」。
///
/// ask 压过 busy：弹框是 agent 停下来等人的确证，而 busy 串可能还留在
/// 弹框上方的旧画面里。错误仍然压过一切，理由同上。ask 的正则由 profile
/// 负责锚定成弹框独有的形状（claude 系是整行锚定），这里不替它防误报。
fn classify(
    text: &str,
    error_re: Option<&regex::Regex>,
    ask_re: Option<&regex::Regex>,
    busy_re: Option<&regex::Regex>,
    idle_re: Option<&regex::Regex>,
) -> Option<SessionState> {
    if error_re.is_some_and(|re| re.is_match(text)) {
        return Some(SessionState::Failed);
    }
    if ask_re.is_some_and(|re| re.is_match(text)) {
        return Some(SessionState::Asking);
    }
    match (busy_re, idle_re) {
        // 唯一分得清「不忙」和「说不清」的组合，见上面那段。
        (Some(busy), Some(idle)) => {
            if busy.is_match(text) {
                Some(SessionState::Working)
            } else if idle.is_match(text) {
                Some(SessionState::Idle)
            } else {
                None
            }
        }
        (Some(busy), None) => Some(if busy.is_match(text) {
            SessionState::Working
        } else {
            SessionState::Idle
        }),
        (None, Some(idle)) => Some(if idle.is_match(text) {
            SessionState::Idle
        } else {
            SessionState::Working
        }),
        (None, None) => None,
    }
}

/// 看板上那一列「它在干什么」：把屏幕最后一行里 agent 自己的底栏噪音去掉。
///
/// 最后一行十有八九是 agent 的底栏（`⏵⏵ bypass permissions on · ← 4 agents`），
/// 每个会话都一样，于是看板上那一列满屏同一句话。这里按 ` · `（codex 的 ` • `、
/// 以及三个以上的连续空格——agent 用它们把底栏排成左右两块）切成几段，**整段**
/// 匹上 `noise` 的丢掉，剩下的重新用 ` · ` 接起来。
///
/// 每段比两次：原样一次，去掉开头的箭头/方块/盲文点这类符号再一次——
/// `⏵⏵ bypass permissions on` 和 `bypass permissions on` 是同一句话，
/// 正则不必各写一遍。只剩符号的段（截断留下的 `…`、一个孤零零的 `○`）也丢。
/// 整句开头的符号去掉，中间连续的空白收成一个。
///
/// 切的时候可能把一对括号劈开（`Working (12s • esc to interrupt)` 丢掉后半段
/// 剩 `Working (12s`），缺的右括号补回去。
///
/// 纯函数，拿真实截屏的那一行直接测。`noise` 为空时只做空白整理，内容不动。
pub(crate) fn clean_activity(line: &str, noise: &[regex::Regex]) -> String {
    let is_noise = |seg: &str| noise.iter().any(|re| re.is_match(seg));
    let mut kept: Vec<String> = Vec::new();
    for seg in split_segments(line) {
        let raw = seg.trim();
        let bare = raw.trim_start_matches(is_glyph).trim();
        if bare.is_empty() || bare.chars().all(is_glyph) {
            continue;
        }
        if !noise.is_empty() && (is_noise(raw) || is_noise(bare)) {
            continue;
        }
        // 段尾截断留下的 ` …`（前面是空格，不是 `Thinking…` 这种字里的省略号）
        let seg = raw.strip_suffix(" …").unwrap_or(raw).trim_end();
        kept.push(seg.split_whitespace().collect::<Vec<_>>().join(" "));
    }
    let mut out = kept.join(" · ");
    out = out.trim_start_matches(is_glyph).to_string();
    let open = out.matches('(').count();
    let close = out.matches(')').count();
    for _ in close..open {
        out.push(')');
    }
    out
}

/// 按 ` · `、` • ` 和三个以上的连续空格切段。
fn split_segments(line: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let b = line.as_bytes();
    let mut i = 0;
    while i < line.len() {
        let rest = &line[i..];
        let sep = if rest.starts_with(" · ") {
            " · ".len()
        } else if rest.starts_with(" • ") {
            " • ".len()
        } else if rest.starts_with("   ") {
            rest.len() - rest.trim_start_matches(' ').len()
        } else {
            0
        };
        if sep > 0 {
            out.push(&line[start..i]);
            i += sep;
            start = i;
            continue;
        }
        // 前进一个完整的字符，不能切在 UTF-8 中间
        i += 1;
        while i < line.len() && (b[i] & 0xC0) == 0x80 {
            i += 1;
        }
    }
    out.push(&line[start..]);
    out
}

/// 底栏上那些「不是字」的符号：箭头、方块圆点、技术符号（`⏵`）、
/// 装饰符号（`✻` `⚠`）、盲文点（转圈的那个）、省略号和中点。
fn is_glyph(c: char) -> bool {
    matches!(c,
        ' ' | '…' | '·' | '•' | '‣' | '*'
        | '\u{2190}'..='\u{21FF}'
        | '\u{2300}'..='\u{23FF}'
        | '\u{2500}'..='\u{27BF}'
        | '\u{2800}'..='\u{28FF}'
        | '\u{2B00}'..='\u{2BFF}')
}

/// 该不该为这个会话叫醒用户的手机？三道门，全 AND。
///
/// - `is_agent`：命令行会话（shell）从来不该推送——用户自己在敲的东西，
///   没有「停下来了」这个概念。
/// - `!first_input_empty`（这里传入的是 `first_input_empty` 本身）：**这道
///   是关键。** 只声明了 `busy_pattern` 的 profile（codex，以及用户自己
///   写的），`classify()` 在 busy 串不在屏幕上时就判 Idle——而刚创建、
///   还停在启动画面上的会话正是这样。没有这道门，**每开一个会话手机就
///   响一次**。跟 `tick()` 里起名字用的是同一个判据、同一个理由，见那边
///   的长注释。
///
///   claude 系现在两条 pattern 都声明了（见 `classify` 的文档），启动画面
///   两条都匹不上，得到的是「不表态」而不是 Idle——那条路上这道门已经
///   用不着了。**但它不能删**：codex 和用户自己写的 profile 还是老形状，
///   而这道门的代价只是一个空串判断。
/// - `has_channel`：没配手机通知（`SessionManager::set_event_sink` 没被
///   调过，或者被 `clear_event_sink` 收回过）就没有地方可推，试都不用试。
///   **修复 1（最终整分支 review）之前这道门是摆设**：`daemon.rs` 不管
///   有没有配过手机通知都会调用 `set_event_sink`，这里传进来的
///   `has_channel` 因此对谁都恒真。现在 `set_event_sink` 只在启动时密钥
///   仓已有令牌、或者 `PhoneSetToken` 成功时才被调用，`PhoneDisable` 会
///   调 `clear_event_sink` 收回——这道门从这次修复起才是真的在把关。
pub fn should_notify(is_agent: bool, first_input_empty: bool, has_channel: bool) -> bool {
    is_agent && !first_input_empty && has_channel
}

/// 让模型把一屏失败翻译成一句人话。
///
/// **只送屏幕末尾**：整屏可能几千字，而错误一定在末尾。整屏送过去既慢又贵，
/// 还容易让模型抓错重点。
pub fn explain_prompt(screen: &str) -> crate::llm::Prompt {
    const TAIL: usize = 2000;
    let tail: String = {
        let chars: Vec<char> = screen.chars().collect();
        let start = chars.len().saturating_sub(TAIL);
        chars[start..].iter().collect()
    };
    crate::llm::Prompt {
        system: "你在帮一个完全不懂编程的人。用中文，一到两句话说清楚刚才那个\
                 命令行工具出了什么事、他现在该做什么。不要出现英文报错原文、\
                 不要栈追踪、不要术语、不要代码。"
            .into(),
        user: format!("这是屏幕上的最后一段内容：\n\n{tail}"),
        max_tokens: 200,
        image_png_base64: None, image_mime: None,
    }
}

/// 名字最多留这么多字符。**按字符数、不按显示宽度**：守护进程存的是
/// 一段文字，画多宽是界面那一侧按各自的位置算的（见 `widgets::truncate`）。
/// 24 是**字符数**上限，是给不听话的模型留的兜底余量——prompt 里要的是
/// 不超过 12 个字，24 给英文答案（字母比汉字窄得多，字符数天然要多留
/// 一截）留出呼吸空间。这不是排版决定，真正按显示宽度做裁剪的是界面
/// 各处自己的事，跟这个常数无关。
const NAME_MAX_CHARS: usize = 24;

/// `tick()` 里 Working → Idle/Asking 触发的清单落盘专用的防抖窗口——
/// 见 `Session::last_persisted` 的文档：不跟手机通知共用 30 秒那个数字，
/// 这里只是为了压住一次全屏重绘造成的状态抖动，窗口要短得多。2 秒足够
/// 盖掉一次绘制抖动，又远小于真实的「一轮工作」通常花的时间，不会把
/// 磁盘上的时间戳拖到影响恢复判定准确性的地步。
const ROUND_PERSIST_DEBOUNCE: Duration = Duration::from_secs(2);

/// 把模型回的东西洗成一个能直接画在标题上的名字。
///
/// 模型很少老老实实只给名字：会加引号、会加句号、会多写一句解释。
/// 洗不干净的话屏幕上就会出现「「修登录白屏」。」。洗完是空串表示
/// 这次没拿到可用的答案，调用方走兜底。
pub(crate) fn clean_name(raw: &str) -> String {
    const QUOTES: [char; 12] = [
        '"', '\'', '「', '」', '『', '』', '“', '”', '‘', '’', '《', '》',
    ];
    const TAIL: [char; 12] = [
        '。', '．', '.', '，', ',', '！', '!', '？', '?', '；', ';', '、',
    ];

    let line = raw
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    // 前后两端剥的字符集**不对称**，这是故意的：
    // - 开头只剥引号和空白，不剥 TAIL 标点——名字本来就可能拿标点开头
    //   （`.NET 迁移`、`.env 权限` 都是这个工具的域里说得通的会话名），
    //   把开头的 `.` 当噪音铲掉会把真实名字铲坏。
    // - 结尾把引号、TAIL 标点、空白放进同一个字符集里一次性剥：模型常把
    //   整句话包在引号里、句末再补一个句号，比如「修登录白屏」。如果结尾
    //   也分两轮、各管一种字符集，剥标点那一轮会在够到句号后停在引号上、
    //   剥引号那一轮又认不得标点，两轮各退半步，谁都剥不干净，会留下
    //   「修登录白屏」这种带着里层引号的残留。合成一个字符集一次性从
    //   结尾向里扫，才能把「引号叠标点」这种情况一次剥到底。
    let line = line.trim_start_matches(|c: char| QUOTES.contains(&c) || c.is_whitespace());
    let line = line
        .trim_end_matches(|c: char| QUOTES.contains(&c) || TAIL.contains(&c) || c.is_whitespace());
    line.chars().take(NAME_MAX_CHARS).collect()
}

/// 退格类按键：真实效果是撤销上一个字符，不是产出一个要显示的符号。
/// `\x7f`（DEL）是现在大多数终端 Backspace 键实际发送的字节，`\x08`（BS）
/// 是老式终端的写法——两个都可能出现，都按同一个语义处理。
fn is_backspace(ch: char) -> bool {
    ch == '\x7f' || ch == '\x08'
}

/// 把 `text` 里的按键效果应用到 `out` 上，`cap` 是 `out` 允许的最大字符数
/// （`None` = 不限）。这是 `sanitize` 和 `append_capped` 共用的核心：前者
/// 一次性洗一整段（模型答案），后者跨多次调用增量地攒（附着视图逐键转发，
/// `out` 是持续存在的 `first_input` 缓冲区）——退格要能弹掉**上一次调用**
/// 追加的字符，所以这段逻辑必须直接对着持久化的 `out` 操作，不能先在
/// `text` 内部独立处理一遍再拼接。
///
/// 三类字符分开处理：
/// - 退格（`\x7f`/`\x08`）弹出 `out` 的最后一个字符，不是简单丢弃——
///   用户按退格是真心想删掉上一个字，`out` 里留下的得是他最终想表达的
///   那句话，不是键入序列的字面重放。
/// - **完整的 CSI 转义序列**（ESC `[` 参数字节* 终止字节）整段丢弃，不是
///   只丢 ESC 本身。方向键、Home/End/PageUp/PageDown/Delete/Insert
///   （`ui/mod.rs::key_to_input`）全都是这个形状，比如上箭头是
///   `\x1b[A`——序列后半截的 `[` 和 `A` 单独看都是普通可打印 ASCII 字符，
///   `char::is_control()` 认不出它们，只丢 ESC 会让 `[A` 原样漏进 `out`。
///   终止字节是 ASCII `0x40..=0x7E`（字母、`~`），前面允许任意多个参数/
///   中间字节（`\x1b[5~` 翻页键就带一个参数字节 `5`）。裸 `Esc`（后面
///   不跟 `[`，agent 拿它取消/清空/关弹窗）不产出任何字符，但也不用
///   往下吃字符——它本来就是单字节序列。
/// - 其余控制字符（Ctrl+字母等）直接丢弃，不占字符预算。
fn apply_keystrokes(out: &mut String, text: &str, cap: Option<usize>) {
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if is_backspace(ch) {
            out.pop();
        } else if ch == '\x1b' {
            if chars.peek() == Some(&'[') {
                chars.next(); // 吃掉 CSI 的引导字符 '['
                for next in chars.by_ref() {
                    if ('\x40'..='\x7e').contains(&next) {
                        break; // 终止字节，序列到此结束
                    }
                    // 否则是参数/中间字节，继续吃，直到吃到终止字节
                    // 或者这段文本本身就在这里用完。
                }
            }
            // 裸 Esc：什么都不产出，也没有后续字节要吃。
        } else if !ch.is_control() {
            let room = match cap {
                Some(n) => out.chars().count() < n,
                None => true,
            };
            if room {
                out.push(ch);
            }
        }
    }
}

/// 把一段可能夹着控制字符/转义序列的文本洗成干净的、能安全画在标题上的
/// 文本。
///
/// 两个调用方喂给它的字符串，最终都会存进 `name_slot`、再顺着看板列表项/
/// 九宫格标题/附着视图块标题一路走 `Line` → `Span::render_ref` 画到用户
/// 终端上——这条渲染路径不像 `Buffer::set_stringn`/`Paragraph` 那样过滤
/// 控制字符，零宽的控制字符会原样穿过 `truncate`，再原样写进终端（细节见
/// fix-1-brief）。两条调用路各自的“脏”字符来源完全不同：`request_name`
/// 里的兜底源头是用户在附着视图里逐键敲出来的原始按键字节（方向键、Esc、
/// Ctrl+字母这些 README 明确记录“每一次按键都转发给 agent”的东西，虽然
/// `append_capped` 已经在收集阶段处理过一轮，这里再洗一次是防御性的，
/// 不依赖调用方记得先洗）；模型答的名字源头是 `clean_name`，它只管引号
/// 和标点、不管控制字符——一段被操纵过的屏幕内容可以诱导模型把控制字符
/// 原样吐回来。两条路落地前必须过同一道过滤，漏一条就是漏一条到用户
/// 终端的注入路径。
pub(crate) fn sanitize(text: &str) -> String {
    let mut out = String::new();
    apply_keystrokes(&mut out, text, None);
    out
}

/// 把「已经封存的第一句话」变成一个能存进 `name_slot` 的兜底名字。
///
/// 抽成自由函数，跟 `collect_first_input` 同一个理由：这是一条能测的
/// 纯逻辑（截断 → 洗 → 判空），跟 `request_name` 里那圈锁、线程、模型
/// 调用无关，不该混在一起只能靠跑一整个 `SessionManager` 才测得到。
///
/// **不能假设 `first_input` 已经干净**：正常路径下它确实已经被
/// `append_capped` 洗过一轮（`collect_first_input` 是它唯一的写入口），
/// 但 `name_slot` 落地前的这道关卡不该依赖调用方记得先洗——`sanitize`
/// 在这里是防御性的最后一道，不是对上游的信任。
///
/// 洗完再 `trim()` 一次，重新判断是否为空：如果什么都不剩（比如用户
/// 只敲了个空格就回车），返回 `None`——调用方据此把 `name_slot` 留成
/// `None`，不写一个看不见的空字符串（`Some("")` 在 `session_label` 里
/// 跟真的没起出名字长得一模一样，`list()` 对两者做的都是
/// `unwrap_or_default()`）。
///
/// **`None` 不等于「还没试过」**：「问过没有」单独用
/// `Session::name_attempted` 记，不能再靠这个函数的返回值是不是 `None`
/// 来判断——细节和为什么不能靠 `name_slot`，见 `name_attempted` 自己的
/// 文档。
fn fallback_name(first_input: &str) -> Option<String> {
    let capped: String = first_input.chars().take(NAME_MAX_CHARS).collect();
    let cleaned = sanitize(&capped);
    let cleaned = cleaned.trim();
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned.to_string())
    }
}

/// 把模型答的名字变成一个能存进 `name_slot` 的名字。
///
/// `clean_name` 只管引号和标点（见它自己的文档），不管控制字符——一段
/// 被操纵过的屏幕内容能诱导模型把控制字符原样吐回来，这里补上 `sanitize`
/// 那一道，跟 `fallback_name` 走的是同一份判空逻辑：洗完/去空白之后
/// 什么都不剩，返回 `None`，调用方不写、不覆盖已经在槽里的兜底。
///
/// 借用的是同一个 `sanitize`，所以模型答案里如果恰好带上 `\x7f`/`\x08`，
/// 也会被读成「退格，弹掉上一个字符」——`sanitize` 那套弹出语义原本是
/// 为**按键流**设计的（用户改错字），模型答案不是按键流，这里是把一个
/// 键盘领域的语义借到了文本领域。无害：退格类字节混进模型答案本来就
/// 极其罕见（那是屏幕内容被操纵之后模型复述出来的控制字节，不是正常
/// 语言输出的一部分），就算真的出现，按「弹出」还是按「丢弃」处理，
/// 结果都是「这个字节不会以原样留在名字里」——两种读法在这里要保的
/// 安全性质上没有区别，选「弹出」只是为了让 `sanitize` 保持单一实现、
/// 不用为两个调用方各写一套控制字符处理。
fn model_name(raw: &str) -> Option<String> {
    let cleaned = sanitize(&clean_name(raw));
    let cleaned = cleaned.trim();
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned.to_string())
    }
}

/// 让模型给这个会话起个名字。
///
/// **只送屏幕末尾**，理由同 `explain_prompt`：整屏几千字，又慢又贵，
/// 还容易让模型抓错重点。
///
/// **语言写进 prompt，不做参数**：名字由守护进程生成并钉死，而界面语言
/// 用户随时能切（`l` 键，不重启 daemon）。跟着用户输入的语言走，切界面
/// 语言之后也不会留下一堆对不上的名字。
pub fn name_prompt(first_input: &str, screen: &str) -> crate::llm::Prompt {
    const TAIL: usize = 2000;
    let tail: String = {
        let chars: Vec<char> = screen.chars().collect();
        let start = chars.len().saturating_sub(TAIL);
        chars[start..].iter().collect()
    };
    crate::llm::Prompt {
        system: "给下面这个编程会话起一个名字，好让人在一屏几个会话里认出它。\
                 只回名字本身，不超过 12 个字。说的是这个会话在做的**任务**，\
                 不是它此刻的动作。不要引号、不要标点、不要「任务」「会话」\
                 这类没有信息的词。**用与用户那句话相同的语言。**"
            .into(),
        user: format!("用户说的第一句话：\n{first_input}\n\n屏幕上的最后一段内容：\n\n{tail}"),
        max_tokens: 64,
        image_png_base64: None, image_mime: None,
    }
}

/// 第一句输入最多留这么多字符。粘一大段需求时前 200 字足够喂模型，
/// 把几千字留在内存里没有意义。
const FIRST_INPUT_MAX: usize = 200;

/// 攒「用户对这个会话说的第一句话」。
///
/// 抽成自由函数是因为两个客户端送输入的形状完全不同（会话视图逐键、
/// 九宫格整段 + 一次空 `Input`），而这条规则必须对两条路给出同一个答案 ——
/// 那是能测的，`send_input` 里那一圈锁和 PTY 写入不是。
///
/// `text` 为空 = 按回车（见 `send_input` 的文档）。
pub(crate) fn collect_first_input(buf: &mut String, sealed: &mut bool, text: &str) {
    if *sealed {
        return;
    }
    if text.is_empty() {
        *sealed = true;
        return;
    }
    // `find` 给的是字节下标，而 `\r`/`\n` 都是 ASCII，切在这里一定是
    // 合法的字符边界。
    match text.find(['\r', '\n']) {
        Some(i) => {
            append_capped(buf, &text[..i]);
            *sealed = true;
        }
        None => append_capped(buf, text),
    }
}

/// 按**字符数**封顶追加，同时把退格、转义序列按真实按键语义处理（见
/// `apply_keystrokes`）。这里不按显示宽度算：这段字是喂给模型的原料，
/// 不是画在屏幕上的东西，宽度是界面那一侧的事。
///
/// 直接对 `buf` 操作、不能先在 `text` 内部独立处理一遍再拼接：附着视图
/// 是一个键一次 `send_input`（见 `collect_first_input` 的文档），退格键
/// 单独送过来的时候，`text` 里除了它自己什么都没有，要弹的字符在**上一次
/// 调用**追加进去的 `buf` 里。
fn append_capped(buf: &mut String, text: &str) {
    apply_keystrokes(buf, text, Some(FIRST_INPUT_MAX));
}

/// 每个会话的子进程都带着这个环境变量，值是会话编号。
pub const SESSION_ID_ENV: &str = "DCT_SESSION_ID";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionInfo {
    pub id: u32,
    pub profile: String,
    /// agent 干活的目录，就是用户指定的真实项目目录。
    pub dir: String,
    pub state: SessionState,
    /// 这个 agent 此刻在干什么（屏幕最后一行有内容的文字）。
    /// 看板靠它做"扫一眼全局"，不需要打开每个会话。
    pub activity: String,
    /// 是 agent 会话还是普通命令行。
    ///
    /// 界面**必须**知道这件事：`u 回滚` / `d 改动` 只对 agent 会话有效
    /// （`checkpoint_base` 对命令行会话直接返回 `NotAnAgentSession`），
    /// 底栏不能对着一个 shell 会话写这两个键——屏幕上写着做不到的操作
    /// 比不写更糟。
    ///
    /// 从守护进程侧的 `Session::is_agent` 原样带上来，不在界面侧靠 profile
    /// 名字猜：那是 profile.toml 里的一个声明（`profile.rs` 的 `is_agent`），
    /// 只有守护进程读得到，猜的迟早会跟真值分叉。
    pub is_agent: bool,
    /// 这个会话的稳定名字，守护进程在它第一次干完活时起一次，之后不变——
    /// 「只起一次」由守护进程侧的 `Session::name_attempted` 保证，不是靠
    /// 这个字段本身是不是空串（一个第一句话只有空白的会话也会被判定为
    /// 「已经问过」，即使问出来的结果是空）。
    ///
    /// 空串 = 还没起出来（刚建、没配 LLM、不是 agent 会话，或者对面是
    /// 认不得这个字段的旧守护进程）。**界面遇到空串一律退回 `profile`。**
    ///
    /// `#[serde(default)]` 是本版不升 `PROTOCOL_VERSION` 的依据：加纯读
    /// 字段时旧 JSON 补默认值，而 serde 反序列化本来就忽略不认识的字段，
    /// 所以新旧界面/守护进程怎么搭配都不会炸，只是没有名字。
    #[serde(default)]
    pub tag: String,
    /// 这个会话上次真的被用过的时刻（毫秒，Unix 时间），就是 `Session::last_active`。
    /// 纯读字段：刷新规则一个字没动；`#[serde(default)]` 理由同 `tag`。0 = 不知道（旧守护进程）。
    #[serde(default)]
    pub last_active_ms: u64,
    /// 这个会话在哪台电脑上：`None` = 本机，`Some(电脑名)` = 组里别的电脑。
    ///
    /// **只由界面填**（`ui::remote::Router` 合并远程列表时），守护进程永远
    /// 发 `None`——守护进程不知道、也不该知道看板把谁的会话摆在一起。
    /// `#[serde(default)]` 理由同 `tag`；`None` 不上线
    /// （`skip_serializing_if`）——守护进程发出的形状一个字节都不变，
    /// `the_session_info_shape_is_pinned_too` 照旧钉着。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
}

impl Session {
    /// 去 agent 自己为这个进程写的小文件里读它此刻的对话 id（见
    /// `Profile::conversation_file`），读到像样的就换上。只在写
    /// `last-sessions.toml` 时调：那份清单只在会话集合变了、或者一轮活干完时
    /// 才写，每个会话一次小文件读，不在按键、`tick()` 这类热路径上。
    ///
    /// profile 没声明、进程不在了、文件读不到或对不上，都什么都不做，悄悄
    /// 留着手上的 id——这份文件不是公开约定，不能让它坏了今天的行为。
    fn learn_conversation_from_file(&mut self) {
        if !self.profile.learns_conversation_from_file() || !self.pty.is_alive() {
            return;
        }
        let Some(pid) = self.pty.process_id() else {
            return;
        };
        let home = crate::sys::home();
        let Some(path) =
            crate::conversation_id::file_path(&self.profile.conversation_file, pid, home.as_deref())
        else {
            return;
        };
        if let Some(id) = crate::conversation_id::read_from_file(
            &path,
            &self.profile.conversation_file_key,
            &self.dir,
            pid,
        ) {
            self.conversation_id = Some(id);
        }
    }
}

struct Session {
    id: u32,
    profile: Profile,
    /// agent 自己的对话 id：dct 开会话时定下（或恢复时带回来）的那个，
    /// 写进 `last-sessions.toml`，重启后按它接回同一段对话。profile 没声明
    /// `session_id_args`/`resume_id_args`，或者这一回走的是 `--continue`，
    /// 起来时就是 `None`。profile 声明了 `conversation_file` 的，每次写清单时
    /// 都从 agent 自己的文件里读一遍、换成它此刻真正在用的那个（`/clear`、
    /// `/resume` 之后也跟得上），见 `learn_conversation_from_file`。
    conversation_id: Option<String>,
    /// 这个会话有没有真的提交过一句话（`send_input` 收到过回车）。
    ///
    /// 没提交过的话 agent 那边根本没有这段对话的记录——claude 只在收到
    /// 第一条消息时才建对话文件，这时去 `--resume <id>` 只会报「找不到
    /// 对话」然后退出。所以落盘时只有提交过的会话才记 `conversation_id`，
    /// 没提交过的记 `None`，重启后老老实实新开（反正本来也没东西可接）。
    /// 按 id 接回来的会话一出生就是 `true`：它的对话早就有了。profile 能按 id
    /// 接回、这回却走 `--continue` 接回的也一样（id 落盘时从 agent 自己的文件
    /// 里读，见 `learn_conversation_from_file`）。
    submitted: bool,
    /// 是不是被叫停的、怎么叫停的：`stop()` 置 `StoppedByUser`，`kill()`/
    /// `kill_all_now()` 置 `Killed`；`None` = 没人叫停。恢复后的看守线程靠它
    /// 分清「接回失败、自己退出了」和「刚接回就被人停掉了」，后者不该被当成
    /// 接回失败再重开一个；`prune()` 抹掉会话时按它记下是怎么结束的。
    requested_end: Option<EndedHow>,
    dir: PathBuf,
    is_agent: bool,
    checkpoints: Vec<String>,
    /// 回车那一处的快照还在后台拍着。同一时刻只拍一张：两张抢同一个临时
    /// 索引会撞锁，而 `git::checkpoint` 撞锁时会删锁重来——那就把正在拍
    /// 的那张也搅坏了。见 `send_input` 里 `ENTER_CHECKPOINT_WAIT` 那段。
    checkpoint_busy: bool,
    state: SessionState,
    idle_re: Option<regex::Regex>,
    /// 干活时屏幕上一定有的串，tick() 里判定状态用。跟 idle_re 一起在
    /// 构造时编译好，profile 的正则错误在起会话这一刻就暴露，不拖到 tick。
    busy_re: Option<regex::Regex>,
    /// 出错时屏幕上一定有的串。跟上面两个一起在 `create()` 里编译一次，
    /// 不在 tick 里每轮重编——tick 每秒跑 5 次。
    error_re: Option<regex::Regex>,
    /// 弹框等人时屏幕上一定有的串（profile 的 `ask_pattern`），见 `classify`。
    ask_re: Option<regex::Regex>,
    /// 新会话的输入框出来了（profile 的 `ready_pattern`），见 `at_input`。
    ready_re: Option<regex::Regex>,
    /// 这个会话是哪个派来的任务开的。带着它的会话不能再派任务，所以跟着
    /// `last-sessions.toml` 走，重启接回来还在。
    task: Option<String>,
    /// 任务还没完（或者完了、用户还没接着用）：平常的通知不发，见 `maybe_notify`。
    muted: bool,
    /// 任务结束了：用户再说一句话就不再静音。
    task_over: bool,
    /// 输入框从什么时候起一直看得见（只给派来的任务记），见 `at_input`。
    box_since: Option<Instant>,
    /// profile 的 `activity_noise`，同上在 `create()` 里编译一次。`list()`
    /// 拿它洗掉看板 activity 那一列里的底栏噪音（`clean_activity`）。
    noise_re: Vec<regex::Regex>,
    pty: PtySession,
    /// 出错原因的人话解释，由后台线程写回（见 `SessionManager::request_explanation`）。
    /// **必须是 `Arc<Mutex<_>>`**：那个线程拿不到 `Session` 的锁——`tick()`
    /// 正持着它。裸 `Option<String>` 编不过。
    explanation_slot: Arc<Mutex<Option<String>>>,
    /// 会话起名用的槽。跟 `explanation_slot` 平级、同一套用法。
    ///
    /// **`None` 不等于「还没触发过起名」**：`fallback_name` 允许兜底
    /// 本身就是 `None`（第一句话洗完/去空白之后什么都不剩，见它的
    /// 文档），这种会话被问过之后 `name_slot` 也是 `None`。「问没问过」
    /// 单独用 `name_attempted` 记，不能再靠这个字段是不是 `None` 判断。
    name_slot: Arc<Mutex<Option<String>>>,
    /// 用户对这个会话说的第一句话，起名用。只在 agent 会话上攒。
    first_input: String,
    /// 第一句攒完了没有。见 `collect_first_input`。
    first_input_sealed: bool,
    /// 起名有没有被**真正尝试过一次**——这是「只问一次」唯一的门槛。
    ///
    /// 不能拿 `name_slot.is_none()` 当门槛：`fallback_name` 允许兜底
    /// 本身就是 `None`，如果继续靠 `name_slot` 判断「问过没有」，一个
    /// 第一句话只有空白的会话会在**每一次** Working → Idle 都重新触发
    /// `request_name`——白白多打一次模型（`request_explanation` 的文档
    /// 里要躲的是同一种坑：一个失败会话能把额度烧光），而且会有两个
    /// 后台起名线程同时在飞：后触发的那次 `request_name` 会同步把
    /// `name_slot` 写回 `None`，把前一个线程已经写进去的真名字覆盖
    /// 掉——一次丢失更新。`request_name` 一进门就把这里设成 `true`，
    /// 之后这个会话再也不会被 `tick()` 认为该起名。
    name_attempted: bool,
    /// 第几次问过解释了。每次**进入** Failed 都自增，连同当时的号码一起
    /// 交给那一轮的后台线程——线程算完之后先比一遍号码还对不对，不对就
    /// 说明中途又失败过一次、有更新的问题在问，这份迟到的旧答案就不写了。
    /// 没有这道防线的话，一个卡了很久的旧回答有可能在新一轮的新回答
    /// 写回去**之后**才姗姗来迟，把新答案覆盖成旧的。
    explanation_gen: Arc<AtomicU64>,
    /// 用户上次**主动**滚动时的偏移。`new_lines` 靠它算：vt100 会在新行
    /// 推入时自动把偏移 +1（grid.rs:556-558，画面因此不动），所以
    /// 「偏移 - 这个标记」就正好是用户没看过的行数。
    ///
    /// 边界：偏移增长被历史总行数封顶，缓冲满 2000 行之后 new_lines 会
    /// 少算，画面也会开始往上飘（最老的行被挤掉了）。这是环形缓冲的
    /// 固有代价。
    scroll_mark: usize,
    /// 这个会话上次真的把事件送进手机通知队列的时刻，`debounce()` 的
    /// `last` 参数。相对 `SessionManager::started`，不是挂钟时间——
    /// 见那个字段的文档，理由跟 `channel::debounce` 用 `Duration` 而不是
    /// `Instant` 一样：这里是唯一需要拿它做减法的地方。
    last_notified: Option<Duration>,
    /// 这个会话真的被用过的最后一刻，写进 `last-sessions.toml` 的
    /// `last_active`。创建时打一次底，之后两处会刷新它：
    ///
    /// - `send_input`：用户敲了字符或者按了回车，只更新内存。
    /// - `tick()` 里 Working → Idle 那一跳：agent 干完了一轮活。
    ///
    /// **这两处都不是「建得晚」的同义词。** 早上 9 点建的会话被聊了一
    /// 上午，11 点建的会话开完就晾在那——`group_for_resume` 要认的是
    /// 前者，`--continue` 恢复的也是 claude 自己最后写过的那份对话，
    /// 不是「哪个窗口更年轻」。只按创建时间盖章会把 `--continue` 接到
    /// 用错的那个会话上，正是「一组里只让一个继续」这条规矩想避免的
    /// 事故本身，只是换了个更隐蔽的位置犯。
    last_active: std::time::SystemTime,
    /// 上次因为「干完一轮活」（Working → Idle/Asking）而真的把清单落盘的
    /// 时刻，`debounce()` 的 `last` 参数，跟 `last_notified` 同一套用法
    /// （相对 `SessionManager::started`）。
    ///
    /// **这是唯一给这条落盘路径设的节流阀。** 一次全屏重绘能在没有任何
    /// 真实工作发生的情况下把「esc to interrupt」那一行盖住一轮 tick，
    /// 让状态在 Working/Idle 之间来回抖一下——`classify()` 本身分不清
    /// 「真的空闲了」和「画面被重绘吞了一帧」，`tick()` 每秒跑 5 次，
    /// 抖起来最坏能到每秒 5 次落盘。没有这道节流，这条本该「每轮活一次」
    /// 的稀疏写入会退化成事实上的逐 tick 写入，正是这个模块从设计第一天
    /// 起就要挡住的东西（见 `last_sessions` 模块文档「绝不能从 tick()
    /// 写」那段）。
    ///
    /// **窗口用的是专门给这条路径开的短常数（`ROUND_PERSIST_DEBOUNCE`），
    /// 不跟 `last_notified` 共用 `channel::DEBOUNCE_WINDOW`（30 秒）**：
    /// 那个数字是为了不拿手机通知骚扰用户拍出来的，套在这里的话，30 秒内
    /// 真的又干完一轮活的正常使用也会被一起挡住，磁盘上的时间戳能滞后到
    /// 影响「谁更该继续」判断准确性的地步——这条防抖只是为了压住毫无
    /// 实际工作的抖动帧，窗口要短得多。
    last_persisted: Option<Duration>,
    /// 会话起来的时刻。dct 替用户打字（重启前后那几句话）至少要等它起来
    /// 这么久，见 `SessionManager::ready_for_keys`。
    spawned_at: Instant,
    /// `tick()` 每一轮开头看到的状态，和它从什么时候起一直是这个状态。
    /// 「连续空闲了多久」靠它算。
    seen_state: SessionState,
    state_since: Instant,
    /// 状态说不清（`Unknown`）的会话：屏幕上次变化的时刻和那一屏的指纹。
    /// 屏幕一段时间没动，才当它停下来了。
    quiet_since: Instant,
    screen_hash: u64,
}

/// 新会话的输入框要连着看见这么久，才把派来的任务送进去。codex 先画输入框，
/// 一秒多之后才换成信任文件夹的画面（0.180 实测），慢的电脑上隔得更久。
const BOX_STEADY: Duration = Duration::from_secs(5);

/// 刚起来的会话，至少等这么久才替用户往里打字。
const TYPE_AFTER_SPAWN: Duration = Duration::from_secs(5);
/// 空闲至少连续这么久，才算真的停下来等人。
const TYPE_AFTER_IDLE: Duration = Duration::from_secs(3);
/// 状态说不清的会话：屏幕至少这么久没动，才当它停下来了。
const TYPE_AFTER_QUIET: Duration = Duration::from_secs(5);

/// `SessionManager` 内部可变——所有方法都是 `&self`，好让它以 `Arc<SessionManager>`
/// 的形式在多个连接线程之间共享，而不需要一把包住整个 manager 的外层大锁。
///
/// 关键设计：`create()` 里唯一的共享状态改动是最后把新 `Session` 插进 `sessions`
/// 这个 `HashMap`；开 worktree、跑 checkpoint、起 PTY 这些可能很慢的操作全部在
/// 拿到锁之前做完。这样一个客户端在建慢会话（比如仓库文件很多，`git worktree add`
/// 要跑上大半秒）的时候，其它客户端的 `list`/`screen`/`tick` 不会被一起拖住——
/// 它们最多等一次 `HashMap` 插入/查找的时间，跟文件数量无关。
///
/// 每个会话又单独包一层 `Mutex`，所以不同会话之间的操作（比如两个会话各自的
/// `send_input`）也互不阻塞；只有同一个会话的并发操作会互相排队，这本来就是
/// 应该的。
pub struct SessionManager {
    next_id: AtomicU32,
    sessions: Mutex<HashMap<u32, Arc<Mutex<Session>>>>,
    extra_profiles: Mutex<HashMap<String, Profile>>,
    /// 会话的生死记在这里。默认不落盘（见 `journal::Journal`），
    /// 只有 `daemon::run()` 会给它一个真实路径。
    pub journal: crate::journal::Journal,
    /// 出错解释要用的后端。`None` = 没配 LLM，功能安静下线（见
    /// `request_explanation`）。守护进程启动时 resolve 一次填进来。
    backend: Mutex<Option<Arc<dyn crate::llm::Backend>>>,
    /// `last-sessions.toml` 该落在哪。`None` = 不落盘（默认；单元测试
    /// 拿到的就是这种），只有 `daemon.rs::run_with_manager` 会给它一个
    /// 真实路径——同 `journal` 的模式，绝不能让测试写到用户真实的
    /// `~/.dct/last-sessions.toml`。
    last_sessions_path: Mutex<Option<PathBuf>>,
    /// 「这台机器开不开得了浏览器」的覆盖值，**只给测试用**。`None` = 去问
    /// 真实环境（生产上永远是这个）。
    ///
    /// 有它是因为这个问题的答案取决于跑测试的机器：开发机是 Windows，
    /// `has_local_browser()` 恒为真，于是「没登录的 agent 该被拦住」那条
    /// 测试在开发机上永远是绿的 —— 而它要管用的地方恰恰是没有浏览器的
    /// 容器。不注进来的话，那条测试等于没写。
    has_browser_for_test: Mutex<Option<bool>>,
    /// dct 自带的那份运行时（`~/.dct/runtime`）在哪。`None` = 不知道，
    /// 也就不去挂它（默认；单元测试拿到的就是这种）。只有
    /// `daemon.rs::run_with_manager` 会给它一个真实路径——同 `journal` 和
    /// `last_sessions_path` 的模式。
    ///
    /// 存起来是因为**守护进程启动时挂过一次还不够**：那个学生的机器上
    /// 启动那一刻可能根本没有 git，是后来 `dct install git` 装进这个目录的。
    /// 建 agent 会话之前要拍第一张快照，那时候必须再挂一遍才找得到它。
    runtime_dir: Mutex<Option<PathBuf>>,
    /// dct 的家目录（`socket.parent()`），配对写下的 `pair-models.toml`
    /// 就锚在这下面。`None` = 不知道（默认；单元测试拿到的就是这种），
    /// `create_inner` 这种情况下不去读那个文件，效果等同于「这个 profile
    /// 没配过对」——同 `runtime_dir`/`last_sessions_path` 的模式，只有
    /// `daemon.rs::run_with_manager` 会给它一个真实路径。
    pair_models_home: Mutex<Option<PathBuf>>,
    /// 上面那次 resolve 为什么失败。**只有用户确实写了 `[llm]` 却接不上时
    /// 才是 `Some`**——没写 `[llm]` 是绝大多数人的正常状态，不是问题，
    /// 那种情况这里始终是 `None`。存下来是因为守护进程的 stderr 被丢弃了
    /// （见 `proto::WarningCode::LlmUnavailable`），这是这条原因唯一能走到
    /// 用户眼前的路。
    llm_problem: Mutex<Option<crate::llm::resolve::ResolveError>>,
    /// 上次守护进程重启时，`last-sessions.toml` 里有哪几条没能接回来。
    /// 跟 `llm_problem` 一模一样的道理：守护进程的 stderr 到不了用户
    /// 眼前，这是唯一能让「跳过了哪条、为什么」走到界面上的路，见
    /// `proto::WarningCode::SessionResumeSkipped`。启动时最多写一次
    /// （`daemon::run_with_manager` 里恢复流程跑完之后），此后不再变，
    /// 一直留到下次真正重启——不像 `llm_problem` 会随 `PhoneSetToken`
    /// 之类的请求被重新 resolve，这份清单描述的是「上一次重启发生过
    /// 什么」，本来就该是这次进程生命周期里的一份定论。
    resume_skips: Mutex<Vec<crate::proto::WarningCode>>,
    /// `tick()` 往手机通知队列投事件用的出口。**unbounded**——Ruling 4：
    /// `tick()` 绝不能因为投递这件事阻塞，一个 `mpsc::Sender` 的
    /// `send()` 本来就不会阻塞（它只会让底层队列变长），有界的那一半
    /// 由 `bridge.rs` 在消费端做，见那边的 `QUEUE_CAP`。`None` = 没配
    /// 手机通知——`set_event_sink` 从没被调过，或者被 `clear_event_sink`
    /// 收回过（`Request::PhoneDisable`）——这时候 `should_notify` 的
    /// 第三道门（`has_channel`）直接判假，tick() 连 `send()` 都不会试。
    /// **修复 1（最终整分支 review）之前，`daemon.rs` 无条件调用
    /// `set_event_sink`，这个字段实际上永远是 `Some`**，`has_channel`
    /// 因此对所有人都恒真——不是数据泄露（消费端在 `bridge` 槽是 `None`
    /// 时会把事件悄悄丢掉），但这段文档曾经描述的是一个从没被满足过的
    /// 承诺。现在装/收都跟着「手机通知这个功能是不是真的配置过」走，
    /// 见 `set_event_sink`/`clear_event_sink` 各自的调用点。
    event_tx: Mutex<Option<mpsc::Sender<Event>>>,
    /// `Session::last_notified` 记的时刻的起点。用相对时长而不是挂钟
    /// 时间是为了配合 `channel::debounce`（`Instant` 造不出「10 秒前」，
    /// 测试需要确定的时间点）；这里只需要一个单调、进程存活期内不变的
    /// 参照系，`Instant` 正合适。
    started: Instant,
    /// dct 正在准备重启（排空）。开着的时候，手机、语音这些自动来源不许往
    /// 会话里打字（见 `bridge::submit`），多电脑留言留在队列里不送。
    /// 用户自己在界面上敲的字不受影响（走 `send_input`，不看这个）。
    draining: AtomicBool,
    /// 平稳重启最后一步写完 `last-sessions.toml` 之后为 `true`：从那一刻到
    /// 进程退出，谁都不许再重写这份清单——会话在退出时被挂断、`tick` 看到它
    /// 停了照常落盘的话，会把刚记下的 `interrupted` 冲掉。用 `Mutex` 而不是
    /// 原子量：普通落盘要**拿着这把锁写完**，最后一次落盘才不会被一次早一步
    /// 开始、晚一步写完的普通落盘盖掉。
    last_sessions_frozen: Mutex<bool>,
    /// 替用户打字前要等的那三段时间（起来多久、连续空闲多久、屏幕多久没动），
    /// 见 `ready_for_keys`。只有测试会改它。
    type_waits: Mutex<(Duration, Duration, Duration)>,
    /// 「输入框连着看见了多久」用的钟；测试换成自己拨的。
    box_clock: Mutex<Arc<dyn Fn() -> Instant + Send + Sync>>,
    /// 这一次开机的编号，每次启动都不同（`Request::Instance`）。
    instance: u64,
    /// 刚重启、还在后台一个个接回上次的会话。这期间不接受再一次重启。
    restoring: AtomicBool,
    /// 接回之后还在盯「按 id 接回的会不会马上退出」（`watch_resumed_by_id`）。
    /// 那段时间里它会拿掉死格子、再开一个顶上；常驻会话的看守这时也开，
    /// 就会多出一个同名会话。
    resume_watching: AtomicBool,
    /// 最近结束、已经从名册上抹掉的会话，见 `ended` 模块。只在内存里。
    recently_ended: Mutex<crate::ended::RecentlyEnded>,
    /// 这台电脑在多电脑组里的名字——`dct send "<名字>/#3"` 认的那个。`None` =
    /// 没登录（`dct send` 会答「没登录」），开会话时就不交那段留言说明
    /// （`peer_note`）：说明不能许一个做不到的诺。
    ///
    /// 由守护进程填（`daemon.rs`，起来时一次、之后每拍一次），**开会话这条路
    /// 绝不去锁多电脑那边**：那边的代码会反过来调进会话（敲留言），两头互相
    /// 等就是死锁。
    machine_name: Mutex<Option<String>>,
    /// 那段说明用哪种语言（`drain::agent_lang`），同样由守护进程填。
    agent_lang: Mutex<crate::i18n::Lang>,
}

/// 见 `SessionManager::liveness`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Liveness {
    /// 名册上有、进程活着。
    Running,
    /// 结束了，怎么结束的。
    Ended(EndedHow),
    /// 没听说过：从没有过、早就过期了，或者被 `discard()` 拿掉了。
    Unknown,
}

/// 每次启动都不同的一个数。拿不到系统随机数就退回「时间 × pid」，
/// 同样足以分清前后两个后台。
fn new_instance_id() -> u64 {
    let mut b = [0u8; 8];
    if getrandom::getrandom(&mut b).is_ok() {
        return u64::from_le_bytes(b);
    }
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    t ^ ((std::process::id() as u64) << 32)
}

/// 平稳重启最后一次落盘要带上的标记。普通落盘全是空的。
#[derive(Debug, Default)]
pub struct RestartMarks {
    /// 被打断的会话。
    pub interrupted: HashSet<u32>,
    /// 写了交接文件的会话 → 文件。
    pub handoffs: HashMap<u32, PathBuf>,
    /// 敲 `dct restart` 的那个会话。
    pub initiator: Option<u32>,
    /// 还没送进去的多电脑留言，按会话。
    pub held: HashMap<u32, Vec<String>>,
}

/// 统一处理锁中毒：某个持锁线程如果 panic 过一次，我们选择拿到里面的数据继续跑，
/// 而不是让后续所有请求都跟着报错卡死（守护进程没有 supervisor 帮忙重启，
/// 中毒了就是永久瘫痪，必须能自愈）。
pub(crate) fn recover<T>(r: std::sync::LockResult<T>) -> T {
    r.unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 开会话时交给 agent 的那段说明：它是电脑 `machine` 上的 `id` 号会话，
/// 怎么用 `dct send` 给别的会话留言。文案在 `i18n::msg::peer_note`。
pub fn peer_note(machine: &str, id: u32, lang: crate::i18n::Lang) -> String {
    crate::i18n::msg::peer_note(lang, machine, id)
}

impl Default for SessionManager {
    fn default() -> Self {
        Self::new()
    }
}

/// 回车最多为一张快照等这么久，见 `send_input`。平常改几个文本文件的
/// 快照在这之内拍完，行为跟以前一样；刚冒出几百 MB 媒体文件的那一轮才会
/// 先发回车、快照在后台补上。
const ENTER_CHECKPOINT_WAIT: Duration = Duration::from_millis(300);

impl Session {
    /// 此刻屏幕上是输入框：没有弹框，也没在忙、没报错。
    fn box_shown(&self) -> bool {
        let Some(ready) = &self.ready_re else { return false };
        let text = self.pty.screen_text();
        let state = classify(
            &text,
            self.error_re.as_ref(),
            self.ask_re.as_ref(),
            self.busy_re.as_ref(),
            self.idle_re.as_ref(),
        );
        ready.is_match(&text) && matches!(state, None | Some(SessionState::Idle))
    }
}

impl SessionManager {
    /// 开/关「准备重启」状态，见 `draining` 字段。
    pub fn set_draining(&self, on: bool) {
        self.draining.store(on, Ordering::SeqCst);
    }

    pub fn is_draining(&self) -> bool {
        self.draining.load(Ordering::SeqCst)
    }

    /// 这一次开机的编号，见 `instance` 字段。
    pub fn instance_id(&self) -> u64 {
        self.instance
    }

    /// 开/关「还在接回上次的会话」，见 `restoring` 字段。
    pub fn set_restoring(&self, on: bool) {
        self.restoring.store(on, Ordering::SeqCst);
    }

    pub fn is_restoring(&self) -> bool {
        self.restoring.load(Ordering::SeqCst)
    }

    /// 开/关「还在盯按 id 接回的会话」，见 `resume_watching` 字段。
    pub fn set_resume_watching(&self, on: bool) {
        self.resume_watching.store(on, Ordering::SeqCst);
    }

    pub fn is_resume_watching(&self) -> bool {
        self.resume_watching.load(Ordering::SeqCst)
    }

    /// 记下这台电脑在组里的名字，见 `machine_name` 字段。
    pub fn set_machine_name(&self, name: Option<String>) {
        *recover(self.machine_name.lock()) = name;
    }

    pub fn machine_name(&self) -> Option<String> {
        recover(self.machine_name.lock()).clone()
    }

    /// dct 说给 agent 的话用哪种语言。
    pub fn agent_lang(&self) -> crate::i18n::Lang {
        *recover(self.agent_lang.lock())
    }

    /// 那段说明用哪种语言，见 `agent_lang` 字段。
    pub fn set_agent_lang(&self, lang: crate::i18n::Lang) {
        *recover(self.agent_lang.lock()) = lang;
    }

    /// 测试用：把 `ready_for_keys` 要等的三段时间改短，不用每条测试干等五秒。
    #[cfg(test)]
    pub fn set_type_waits_for_test(&self, spawn: Duration, idle: Duration, quiet: Duration) {
        *recover(self.type_waits.lock()) = (spawn, idle, quiet);
    }

    #[cfg(test)]
    pub fn set_box_clock_for_test(&self, c: Arc<dyn Fn() -> Instant + Send + Sync>) {
        *recover(self.box_clock.lock()) = c;
    }

    fn box_now(&self) -> Instant {
        let c = recover(self.box_clock.lock()).clone();
        c()
    }

    pub fn new() -> Self {
        SessionManager {
            next_id: AtomicU32::new(1),
            draining: AtomicBool::new(false),
            last_sessions_frozen: Mutex::new(false),
            type_waits: Mutex::new((TYPE_AFTER_SPAWN, TYPE_AFTER_IDLE, TYPE_AFTER_QUIET)),
            box_clock: Mutex::new(Arc::new(Instant::now)),
            instance: new_instance_id(),
            restoring: AtomicBool::new(false),
            resume_watching: AtomicBool::new(false),
            recently_ended: Mutex::new(crate::ended::RecentlyEnded::default()),
            machine_name: Mutex::new(None),
            agent_lang: Mutex::new(crate::i18n::Lang::Zh),
            sessions: Mutex::new(HashMap::new()),
            extra_profiles: Mutex::new(HashMap::new()),
            journal: crate::journal::Journal::new(),
            last_sessions_path: Mutex::new(None),
            runtime_dir: Mutex::new(None),
            has_browser_for_test: Mutex::new(None),
            pair_models_home: Mutex::new(None),
            backend: Mutex::new(None),
            llm_problem: Mutex::new(None),
            resume_skips: Mutex::new(Vec::new()),
            event_tx: Mutex::new(None),
            started: Instant::now(),
        }
    }

    /// 接上手机通知队列的入口。**只在手机通知这个功能真的被配置过时才该
    /// 调用**（最终整分支 review 的修复 1）——`daemon.rs::run_with_manager`
    /// 只在启动时密钥仓里已经有令牌的那条路径上调它一次，`PhoneSetToken`
    /// 成功时重新调一次（用户第一次从 `Off` 填令牌走的正是这条路径）。
    /// 测试直接建一对 `mpsc::channel()` 传进来，不用起真的 bridge。
    /// 不调用这个方法的话，`should_notify` 的第三道门永远判假——没配
    /// 手机通知的人，`tick()` 不会试着往哪里发任何东西。
    pub fn set_event_sink(&self, tx: mpsc::Sender<Event>) {
        *recover(self.event_tx.lock()) = Some(tx);
    }

    /// `set_event_sink` 的反操作，`Request::PhoneDisable` 落地的地方。
    /// 手机通知关掉之后，`should_notify` 的第三道门也该跟着退回判假——
    /// 不这样做的话，`tick()` 会继续为每个会话截屏、往一条已经没有任何
    /// 消费者会理睬的队列里投事件，功能表面上关了，代价却一分没少。
    pub fn clear_event_sink(&self) {
        *recover(self.event_tx.lock()) = None;
    }

    /// 装上（或摘掉）出错解释要用的后端。守护进程启动时 resolve 一次调用，
    /// resolve 失败就传 `None`——功能安静下线，不影响会话本身跑不跑得起来。
    pub fn set_backend(&self, b: Option<Arc<dyn crate::llm::Backend>>) {
        *recover(self.backend.lock()) = b;
    }

    /// 记下（或清掉）「用户开了出错解释，但连不上」的原因。
    /// `Request::Profiles` 会把它当成一条警告顶到界面上——守护进程的
    /// stderr 是被丢弃的，不记下来就等于没说过。
    pub fn set_llm_problem(&self, p: Option<crate::llm::resolve::ResolveError>) {
        *recover(self.llm_problem.lock()) = p;
    }

    pub fn llm_problem(&self) -> Option<crate::llm::resolve::ResolveError> {
        recover(self.llm_problem.lock()).clone()
    }

    /// 记下这次启动恢复上次会话时，哪几条被跳过了。`daemon::run_with_manager`
    /// 在 `restore_last_sessions` 跑完之后调用一次；没恢复过（清单本来就
    /// 是空的）就不调用，`resume_skips()` 保持默认的空 `Vec`——跟
    /// `llm_problem` 用 `None` 表示「没这回事」是同一个道理，只是这里
    /// 用空列表。
    pub fn set_resume_skips(&self, skips: Vec<crate::proto::WarningCode>) {
        *recover(self.resume_skips.lock()) = skips;
    }

    /// `Request::Profiles` 会把这些当成警告顶到界面上——守护进程的
    /// stderr 是被丢弃的，不这样做的话，用户按 y 同意恢复之后，少掉的
    /// 那个格子就是一片沉默，没有任何地方告诉他是目录没了还是 profile
    /// 被卸载了。
    pub fn resume_skips(&self) -> Vec<crate::proto::WarningCode> {
        recover(self.resume_skips.lock()).clone()
    }

    /// 读一个会话此刻的出错解释。没有后端、还没问完、或者问失败了，
    /// 都是 `None`——调用方（daemon/界面）不用区分这三种情况，
    /// 统一当作「暂时没有」处理。
    pub fn explanation(&self, id: u32) -> Option<String> {
        self.with_session(id, |s| Ok(recover(s.explanation_slot.lock()).clone()))
            .unwrap_or(None)
    }

    /// 只给测试用：不暴露真正的后端（没有理由把它 clone 出去），只答
    /// 「装没装上」这一个布尔值。`daemon.rs` 的启动测试要钉的正是「没写
    /// `[llm]` 时压根不该装」，这个问题不该靠一次真实网络调用去间接猜。
    #[cfg(test)]
    pub(crate) fn backend_is_set(&self) -> bool {
        recover(self.backend.lock()).is_some()
    }

    /// 这次进程 resolve 出来的后端，**跟出错解释共用同一份**——`bridge.rs`
    /// 猜「agent 是不是在等一个选择」（`options_prompt`）、猜「这条回复该
    /// 敲给哪个候选会话」（`narrow`）用的都是这一个，不用户单独为手机通道
    /// 再配一遍。`None` 就是没配 `[llm]`（或者配了但连不上），调用方
    /// （`daemon.rs`）据此决定要不要给 `Bridge` 也装上；`Bridge` 拿到
    /// `None` 时这两个功能安静下线，回复照旧原样敲进去，见它们各自的
    /// 文档。
    pub fn backend(&self) -> Option<Arc<dyn crate::llm::Backend>> {
        recover(self.backend.lock()).clone()
    }

    /// 假装这台机器有/没有浏览器。**只给测试用**，见字段上那段。
    pub fn set_has_browser_for_test(&self, v: bool) {
        *recover(self.has_browser_for_test.lock()) = Some(v);
    }

    /// 注册内置之外的 profile（测试用，也是将来从磁盘加载自定义 profile 的入口）
    pub fn register_profile(&self, p: Profile) {
        recover(self.extra_profiles.lock()).insert(p.name.clone(), p);
    }

    /// 装上 `last-sessions.toml` 该落在哪。只有 `daemon.rs::run_with_manager`
    /// 会调用——同 `journal.set_path` 的模式。装上之后，`create`/`stop`/
    /// `kill`/`prune` 才会真的往磁盘写；不调用就是默认状态（不落盘），
    /// 单元测试因此不会碰到真实的 `~/.dct/last-sessions.toml`。
    pub fn set_last_sessions_path(&self, path: PathBuf) {
        *recover(self.last_sessions_path.lock()) = Some(path);
    }

    /// 装上自带运行时的位置。只有 `daemon.rs::run_with_manager` 会调用。
    pub fn set_runtime_dir(&self, path: PathBuf) {
        *recover(self.runtime_dir.lock()) = Some(path);
    }

    /// 装上 dct 的家目录，`create_inner` 据此去读配对写下的
    /// `pair-models.toml`。只有 `daemon.rs::run_with_manager` 会调用——
    /// 同上面几个 setter 的模式，单元测试不装就是「没有任何配对模型名」。
    pub fn set_pair_models_home(&self, path: PathBuf) {
        *recover(self.pair_models_home.lock()) = Some(path);
    }

    /// dct 的家目录；没装过（单元测试默认）就是 `None`。
    pub fn dct_home(&self) -> Option<PathBuf> {
        recover(self.pair_models_home.lock()).clone()
    }

    /// 让这个会话的 agent 顺手把额度交过来的参数，见 `quota::hook`。profile 没
    /// 声明、不知道 dct 家目录（单元测试）、在 Windows 上（命令要过一层 shell，
    /// 没测过）都是空的。
    fn quota_args(
        &self,
        profile: &Profile,
        command: &[String],
        env: &std::collections::BTreeMap<String, String>,
        dir: &Path,
    ) -> Vec<String> {
        use crate::quota::{hook, rule::{QuotaRule, QuotaSpec}};
        let Some(QuotaSpec::Rule(QuotaRule::Statusline { args })) = &profile.quota else {
            return Vec::new();
        };
        let (Some(home), Ok(exe)) = (self.dct_home(), crate::daemon::own_exe()) else {
            return Vec::new();
        };
        if cfg!(windows) {
            return Vec::new();
        }
        let user_home = crate::sys::home();
        let config = env
            .get("CLAUDE_CONFIG_DIR")
            .cloned()
            .or_else(|| std::env::var("CLAUDE_CONFIG_DIR").ok());
        let config = hook::config_dir(config, user_home.as_deref());
        let user = hook::user_statusline(config.as_deref(), dir, user_home.as_deref());
        hook::session_args(args, command, &profile.name, &exe, &home, user)
    }

    /// 把自带运行时重新挂一遍守护进程的 PATH。
    ///
    /// **建 agent 会话之前必须调一次。** 守护进程启动时已经挂过，但那一刻
    /// 机器上可能还没有 git——它是用户后来在 dct 里选 agent 时才被
    /// `dct install git` 装进 `~/.dct/runtime/git` 的。不重挂的话，第一张
    /// 快照会失败在「git 跑不起来」上，而用户刚刚亲眼看着它装完，屏幕上
    /// 那句话会显得莫名其妙。
    ///
    /// 幂等且便宜（几个 stat，`prepend_path` 认得出已经在 PATH 里的目录）。
    fn reactivate_runtime(&self) {
        let dir = recover(self.runtime_dir.lock()).clone();
        if let Some(d) = dir {
            crate::runtime::activate(&d);
        }
    }

    /// 把此刻还活着（非 `Stopped`）的会话整份重写进 `last-sessions.toml`。
    ///
    /// **只从 `create`/`stop`/`kill`/`prune` 调用，绝不能从 `tick()` 调**——
    /// 见 `last_sessions` 模块文档开头那段。落盘失败只吞掉、写 stderr：
    /// 跟 `journal` 一样，这是一份可以随时重建的状态缓存，不是用户数据，
    /// 没必要因为一次写盘失败就让 `create`/`stop` 这些请求本身也报错。
    pub(crate) fn persist_last_sessions(&self) {
        self.persist_last_sessions_with(&RestartMarks::default());
    }

    /// 同 `persist_last_sessions`，多带平稳重启才有的标记（见 `RestartMarks`）。
    /// 不在标记里的会话照常记，标记为空。清单冻着（见 `last_sessions_frozen`）
    /// 时什么都不做。
    pub fn persist_last_sessions_with(&self, marks: &RestartMarks) {
        let frozen = recover(self.last_sessions_frozen.lock());
        if *frozen {
            return;
        }
        self.write_last_sessions(marks);
    }

    /// 平稳重启的最后一次落盘：写完就把清单冻住，直到进程退出（或交接
    /// 失败、`unfreeze_last_sessions` 解冻）。
    pub fn persist_final_last_sessions(&self, marks: &RestartMarks) {
        let mut frozen = recover(self.last_sessions_frozen.lock());
        self.write_last_sessions(marks);
        *frozen = true;
    }

    /// 平稳重启最后一步：清单写完之后，把还活着的会话一个个立刻停掉，
    /// 再让旧后台退出。不靠进程退出时的挂断信号：新后台会按**同一个对话
    /// id** 接回，侥幸没死的旧 agent（或者它起的子进程）会跟新的一起往同一
    /// 份对话里写。清单已经冻住，这里停掉的会话不会再改写它。
    pub fn kill_all_now(&self) {
        let snapshot: Vec<Arc<Mutex<Session>>> =
            recover(self.sessions.lock()).values().cloned().collect();
        for arc in snapshot {
            let mut s = recover(arc.lock());
            if s.state != SessionState::Stopped {
                s.requested_end = Some(EndedHow::Killed);
                let _ = s.pty.kill_now();
                s.state = SessionState::Stopped;
            }
        }
    }

    /// 恢复会话之前先把记下来的编号都让出来：恢复期间用户新开的会话从
    /// `max + 1` 往上发号，不跟马上要接回来的会话撞号。
    pub fn reserve_ids_up_to(&self, max: u32) {
        self.next_id
            .fetch_max(max.saturating_add(1), Ordering::SeqCst);
    }

    /// 准备重启时，这个会话算不算「重启后能接回自己的对话」——算的不用写交接。
    ///
    /// - 一句话都没提交过：算，不管 profile 能不能按 id 接回。没有对话可丢，
    ///   请它写交接是白打扰（一个开着没用过的 codex 也一样）。
    /// - profile 不能按 id 接回：不算（codex、opencode……）。
    /// - 有对话 id：算。
    /// - 没 id（上次是靠 `--continue` 按目录接回来的）：只有同一个目录、同一个
    ///   profile 里没有带 id 的兄弟时才算——有的话重启后它从空白开始（见
    ///   `last_sessions::continue_flags`），所以要请它写交接。
    pub fn drain_resumable(&self, id: u32) -> bool {
        let Ok((by_id, submitted, has_id, dir, profile)) = self.with_session(id, |s| {
            Ok((
                s.profile.resumes_by_id(),
                s.submitted,
                s.conversation_id.is_some(),
                s.dir.clone(),
                s.profile.name.clone(),
            ))
        }) else {
            return false;
        };
        if !submitted {
            return true;
        }
        if !by_id {
            return false;
        }
        if has_id {
            return true;
        }
        let snapshot: Vec<Arc<Mutex<Session>>> =
            recover(self.sessions.lock()).values().cloned().collect();
        !snapshot.iter().any(|arc| {
            let o = recover(arc.lock());
            o.id != id
                && o.state != SessionState::Stopped
                && o.dir == dir
                && o.profile.name == profile
                && o.submitted
                && o.conversation_id.is_some()
        })
    }

    /// 重启没交出去、照常运行下去：清单恢复正常落盘。
    pub fn unfreeze_last_sessions(&self) {
        *recover(self.last_sessions_frozen.lock()) = false;
    }

    /// 现在能不能替用户往这个会话里打字（重启前后 dct 自己要说的那几句）。
    ///
    /// agent 刚起来的那几秒，屏幕可能已经像在等人了，键盘却还没被它接管：
    /// 这时打进去的字和回车会被终端攒着、变样，或者被 agent 启动时清掉
    /// （codex 上实测过：字躺在输入框里没发出去，或者干脆没了）。所以要同时满足：
    /// - 起来至少 5 秒；
    /// - 终端已经交给 agent 了（`PtySession::accepts_keys`）；
    /// - 空闲的，要连续空闲至少 3 秒；状态说不清的，要屏幕至少 5 秒没动。
    ///   在忙的不看这一条——催它停下那句本来就是打给在忙的会话的。
    /// - 停在弹框上等人的（Asking）一律「不能」。
    ///
    /// 会话不在了答「不能」。
    pub fn ready_for_keys(&self, id: u32) -> bool {
        let (after_spawn, after_idle, after_quiet) = *recover(self.type_waits.lock());
        self.with_session(id, |s| {
            let now = Instant::now();
            if now.saturating_duration_since(s.spawned_at) < after_spawn || !s.pty.accepts_keys() {
                return Ok(false);
            }
            Ok(match s.state {
                SessionState::Idle => {
                    s.seen_state == SessionState::Idle
                        && now.saturating_duration_since(s.state_since) >= after_idle
                }
                SessionState::Unknown => {
                    now.saturating_duration_since(s.quiet_since) >= after_quiet
                }
                // 弹框上的一个回车就是替用户做了选择（Claude 信任框默认选中
                // 「No, exit」）。dct 自己要说的那几句，一句都不往弹框里打。
                SessionState::Asking => false,
                _ => true,
            })
        })
        .unwrap_or(false)
    }

    /// 这个会话的 profile 能不能按对话 id 接回（`Profile::resumes_by_id`）。
    /// 会话不在了算不能。
    pub fn resumes_by_id(&self, id: u32) -> bool {
        self.with_session(id, |s| Ok(s.profile.resumes_by_id()))
            .unwrap_or(false)
    }

    /// 这个会话的 profile 能不能按目录接回最近那段对话（声明了 `resume_args`）。
    /// 会话不在了算不能。
    pub fn continues_by_dir(&self, id: u32) -> bool {
        self.with_session(id, |s| Ok(!s.profile.resume_args.is_empty()))
            .unwrap_or(false)
    }

    fn write_last_sessions(&self, marks: &RestartMarks) {
        let Some(path) = recover(self.last_sessions_path.lock()).clone() else {
            return;
        };
        // 按编号排好：文件里的顺序就是重启后发号的兜底顺序，不能跟着
        // HashMap 的桶序乱跳。
        let mut snapshot: Vec<(u32, Arc<Mutex<Session>>)> = recover(self.sessions.lock())
            .iter()
            .map(|(id, a)| (*id, a.clone()))
            .collect();
        snapshot.sort_by_key(|(id, _)| *id);
        let records: Vec<crate::last_sessions::RecordedSession> = snapshot
            .iter()
            .filter_map(|(_, arc)| {
                let mut s = recover(arc.lock());
                if s.state == SessionState::Stopped {
                    return None;
                }
                s.learn_conversation_from_file();
                let tag = recover(s.name_slot.lock()).clone().unwrap_or_default();
                Some(crate::last_sessions::RecordedSession {
                    dir: s.dir.clone(),
                    profile: s.profile.name.clone(),
                    tag,
                    // 毫秒不是秒——理由见 `RecordedSession::last_active` 的文档：
                    // 按秒算的话，同一秒内先后被用过的两个会话会看着一样新。
                    last_active: s
                        .last_active
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_millis() as u64,
                    // 没提交过一句话的会话，agent 那边没有这段对话，记了
                    // 也接不回——见 `Session::submitted`。
                    conversation_id: if s.submitted {
                        s.conversation_id.clone()
                    } else {
                        None
                    },
                    interrupted: marks.interrupted.contains(&s.id),
                    handoff: marks.handoffs.get(&s.id).cloned(),
                    id: Some(s.id),
                    restart_initiator: marks.initiator == Some(s.id),
                    held_messages: marks.held.get(&s.id).cloned().unwrap_or_default(),
                    unused: !s.submitted,
                    task: s.task.clone(),
                })
            })
            .collect();
        if let Err(e) = crate::last_sessions::save(&path, &records) {
            eprintln!("上次会话清单写入失败（{}）：{e}", path.display());
        }
    }

    /// `profiles` 是调用方（daemon）已经算好的「内置 + 磁盘」全集（见
    /// `profile::all_profiles`），排在最前面查——用户在磁盘上新建或覆盖的
    /// profile 必须能被 `create()` 找到，不然「UI 说这个 agent 能用」和
    /// 「create() 说没这个 profile」就对不上。`extra_profiles` 仍然保留在
    /// 它后面：那是测试专用的注册入口（见 `register_profile` 的注释），
    /// 不该因为这次改动而失效。最后才落到编译进二进制的内置表，
    /// 兜住 `profiles` 传空切片的调用方（比如本文件里一大堆不关心磁盘
    /// profile 的单元测试）。
    fn resolve_profile(&self, name: &str, profiles: &[Profile]) -> Result<Profile> {
        if let Some(p) = profiles.iter().find(|p| p.name == name) {
            return Ok(p.clone());
        }
        if let Some(p) = recover(self.extra_profiles.lock()).get(name) {
            return Ok(p.clone());
        }
        Profile::builtin(name).ok_or_else(|| coded(ErrorCode::NoSuchProfile(name.to_string())))
    }

    /// `secret` 是调用方已经查好的那一条密钥（如果这个 profile 需要密钥、且用户填过的话），
    /// 不是整个密钥仓。`create()` 本身只用得上这一条，让它捧着整仓密钥走完这段慢流程，
    /// 是在放大暴露面而不是缩小它；调用方（`daemon.rs`）在查这一条的时候也只需要
    /// 极短暂地持锁，不必在 PTY 起进程、git checkpoint 这些慢操作期间攥着锁不放
    /// （原则见下面「以下全是慢操作」那段注释，和调用方 `daemon.rs::handle` 的注释）。
    pub fn create(
        &self,
        dir: &Path,
        profile_name: &str,
        secret: Option<&str>,
        profiles: &[Profile],
    ) -> Result<u32> {
        self.create_inner(dir, profile_name, secret, profiles, false, None, None, None, None)
    }

    /// `create()` 的姐妹方法：多一个 `resume` 开关，守护进程重启后恢复
    /// 上次的会话时用。
    ///
    /// **不是给 `create()` 加一个新参数**：这个仓库里 `create()` 的调用点
    /// 遍布正常的「用户按 n 开一个新会话」路径（`daemon.rs::handle`、
    /// 一大批测试），那条路上根本不存在「要不要接上恢复参数」这个问题——
    /// 硬塞一个恒为 `false` 的参数进每一个调用点，是在让所有跟恢复无关的
    /// 调用方替一个只有守护进程启动那一刻才用得上的功能背默认值。加一个
    /// 姐妹方法，正常路径原封不动，恢复路径（目前只有 `daemon.rs` 启动时
    /// 读 `last-sessions.toml` 那一段）单独走这条。
    ///
    /// `resume = true` 时把 `profile.resume_args` 接到 `profile.command`
    /// 后面（`opencode`/`qwen`/`codex`/`shell` 这类没声明 `resume_args`
    /// 的 profile，接的是一个空切片，等于什么都没变——调用方不用先检查
    /// 「这个 profile 支不支持恢复」再决定要不要传 `true`）。判定「这一条
    /// 该不该真的传 `true`」是 `last_sessions::continue_flags` 的事，
    /// 不是这里。
    ///
    /// `restore_tag`：从 `last-sessions.toml` 里记下来的名字（`None` 或者
    /// 空串 = 那条记录当时还没起出名字，恢复出来的会话就照旧走一遍正常的
    /// 起名流程，不用特殊处理）。**review 之后补上**：用户在开局提示里
    /// 已经被明确告知「这个会话会叫这个名字」，`create_resuming` 之前没有
    /// 把这个名字真的接回去，会话建出来是一个没名字的空槽——提示里的话
    /// 立刻穿帮。带了名字的话，这里同时把 `name_attempted` 标成
    /// `true`：这个名字是恢复出来的、不是这一轮新对话起的，`tick()`
    /// 不该在它干完第一轮活的时候又去问模型要一个新名字、把刚恢复回来的
    /// 名字覆盖掉。
    ///
    /// `conversation`：记录里存的 agent 对话 id。profile 能按 id 接回
    /// （`Profile::resumes_by_id`）时，带着它就用 `resume_id_args` 接回
    /// 那一段对话，`resume` 不再起作用；profile 不支持就当没传。
    #[allow(clippy::too_many_arguments)]
    pub fn create_resuming(
        &self,
        dir: &Path,
        profile_name: &str,
        secret: Option<&str>,
        profiles: &[Profile],
        resume: bool,
        restore_tag: Option<&str>,
        conversation: Option<&str>,
    ) -> Result<u32> {
        self.create_inner(
            dir,
            profile_name,
            secret,
            profiles,
            resume,
            restore_tag,
            conversation,
            None,
            None,
        )
    }

    /// 给派来的任务开一个新会话。key 在会话出现在名册上的同一刻就带着。
    pub fn create_for_task(
        &self,
        dir: &Path,
        profile_name: &str,
        secret: Option<&str>,
        profiles: &[Profile],
        task: &str,
    ) -> Result<u32> {
        self.create_inner(
            dir, profile_name, secret, profiles, false, None, None, None, Some(task),
        )
    }

    /// 这个会话是哪个派来的任务开的（任务的 key）。
    pub fn task_of(&self, id: u32) -> Option<String> {
        self.with_session(id, |s| Ok(s.task.clone())).ok().flatten()
    }

    /// 新会话的输入框连着看见了 [`BOX_STEADY`]，此刻还在，而且现在能替人打字。
    /// 没写 `ready_pattern` 的 agent 永远是「不」。
    pub fn at_input(&self, id: u32) -> bool {
        let now = self.box_now();
        let steady = self
            .with_session(id, |s| {
                // 画面现看，不信上一拍的：可能刚换成信任文件夹的画面。
                if !s.box_shown() {
                    s.box_since = None;
                }
                Ok(s.box_since.is_some_and(|t| now.saturating_duration_since(t) >= BOX_STEADY))
            })
            .unwrap_or(false);
        steady && self.ready_for_keys(id)
    }

    /// 派来的任务结束了。用户再跟这个会话说话，它就是个平常的会话，通知照发。
    pub fn task_over(&self, id: u32) {
        let _ = self.with_session(id, |s| {
            s.task_over = true;
            Ok(())
        });
    }

    /// 同 `create_resuming`，另外尽量沿用记下来的会话编号 `want_id`（重启前
    /// 的「3 号」重启后还是 3 号）。号已经被占了、或者是 0，就照常发新号。
    /// 调用方先用 `reserve_ids_up_to` 把记下来的号都让出来，恢复期间新开的
    /// 会话才不会抢走它们。
    #[allow(clippy::too_many_arguments)]
    pub fn restore(
        &self,
        dir: &Path,
        profile_name: &str,
        secret: Option<&str>,
        profiles: &[Profile],
        resume: bool,
        restore_tag: Option<&str>,
        conversation: Option<&str>,
        want_id: Option<u32>,
    ) -> Result<u32> {
        self.restore_tasked(
            dir, profile_name, secret, profiles, resume, restore_tag, conversation, want_id, None,
        )
    }

    /// 同 `restore`，另外把派来的任务的 key 带回去。
    #[allow(clippy::too_many_arguments)]
    pub fn restore_tasked(
        &self,
        dir: &Path,
        profile_name: &str,
        secret: Option<&str>,
        profiles: &[Profile],
        resume: bool,
        restore_tag: Option<&str>,
        conversation: Option<&str>,
        want_id: Option<u32>,
        task: Option<&str>,
    ) -> Result<u32> {
        self.create_inner(
            dir,
            profile_name,
            secret,
            profiles,
            resume,
            restore_tag,
            conversation,
            want_id,
            task,
        )
    }

    /// 这个会话此刻记着的 agent 对话 id（没有就是 `None`）。
    pub fn conversation_of(&self, id: u32) -> Option<String> {
        self.with_session(id, |s| Ok(s.conversation_id.clone()))
            .ok()
            .flatten()
    }

    /// 会话此刻是死是活、死了是怎么死的。先看名册，名册上没有再看最近
    /// 结束的记录（会话一停就从名册上抹掉，见 `prune()`）。只看不改：状态
    /// 翻成 `Stopped`、回收子进程、抹掉仍归 `tick()` 管——所以名册上还在、
    /// 进程却已经没了的，同样算「自己退出了」。
    pub fn liveness(&self, id: u32) -> Liveness {
        let here = self.with_session(id, |s| {
            Ok(match s.requested_end {
                Some(how) => Liveness::Ended(how),
                None if s.state == SessionState::Stopped || !s.pty.is_alive() => {
                    Liveness::Ended(EndedHow::ExitedOnItsOwn)
                }
                None => Liveness::Running,
            })
        });
        match here {
            Ok(l) => l,
            Err(_) => self
                .ended_how(id)
                .map_or(Liveness::Unknown, Liveness::Ended),
        }
    }

    /// 最近结束的会话里有没有这个编号，有就说是怎么结束的。
    fn ended_how(&self, id: u32) -> Option<EndedHow> {
        recover(self.recently_ended.lock())
            .get(id, Instant::now())
            .map(|e| e.how)
    }

    /// 把一个会话彻底从名册上拿掉（先杀进程），清单跟着重写。恢复时
    /// 「接回失败、换一个新开的顶上」用：留着那个死格子只会让用户以为
    /// 有两个会话。不存在就什么都不做。
    ///
    /// **不记进最近结束的会话**：这不是用户眼里的一次「结束」，是看守线程
    /// 拿新开的会话顶替一次失败的接回，用户看到的是同一个格子换了个编号。
    /// 记成「agent 自己退出了」反倒会让旧编号对外报一句容易误读的话；它要是
    /// 先被 `tick()` 抹掉过，那时已经如实记成 `ExitedOnItsOwn` 了。
    pub fn discard(&self, id: u32) {
        let removed = recover(self.sessions.lock()).remove(&id);
        if let Some(arc) = removed {
            let _ = recover(arc.lock()).pty.kill();
            self.persist_last_sessions();
        }
    }

    /// 往 `resume_skips` 后面再追加一条。恢复后台线程晚到的警告用——
    /// `set_resume_skips` 是整份覆盖，会把启动时那批冲掉。
    pub fn push_resume_skip(&self, w: crate::proto::WarningCode) {
        recover(self.resume_skips.lock()).push(w);
    }

    /// 同 `push_resume_skip`，但名单上已经有一模一样的一句就不再追加。
    /// 常驻会话的问题会来来去去（撞名的会话走了又来、坏配置修好又写坏），
    /// 名单在后台活着时从不清空，每来一次追加一句，选择器里就越堆越多。
    pub fn push_resume_skip_once(&self, w: crate::proto::WarningCode) {
        let mut list = recover(self.resume_skips.lock());
        if !list.contains(&w) {
            list.push(w);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn create_inner(
        &self,
        dir: &Path,
        profile_name: &str,
        secret: Option<&str>,
        profiles: &[Profile],
        resume: bool,
        restore_tag: Option<&str>,
        conversation: Option<&str>,
        want_id: Option<u32>,
        task: Option<&str>,
    ) -> Result<u32> {
        let profile = self.resolve_profile(profile_name, profiles)?;

        // 这里是路径交给外部程序的最后一道关口——往下就是 git 的工作目录和
        // pty 的 cwd，而 Windows 上带 `\\?\` 前缀的路径两者都不认（git 报
        // 「Invalid argument」，cmd.exe 说「UNC paths are not supported」，
        // 全文见 `sys::fs::spawnable`）。
        //
        // 上游已经不会再产生那个形状了（`ui::view::canon`、`projects::key_of`
        // 都走了同一个函数），但**已经存下来的状态还带着它**：老的
        // `projects.json` 和 `last-sessions.toml` 里就是那么写的，而恢复会话
        // 正是从那里读路径。在这儿再拦一次，老状态才不会一直发作下去。
        // Unix 上这一行是恒等变换。
        let dir = &crate::sys::fs::spawnable(dir.to_path_buf());

        if !dir.is_dir() {
            return Err(coded(ErrorCode::DirNotFound(dir.display().to_string())));
        }

        // 原子分配 id：即便后面的慢操作失败，这个 id 也不会被复用给另一次并发的
        // create() ——避免两个同时进行的 create() 撞到同一个 worktree 分支名。
        //
        // 恢复时想沿用旧编号：号没被占才用，并且把 `next_id` 推到它后面，
        // 以后发的新号不会再撞上它。
        let id = match want_id {
            Some(w) if w > 0 && !recover(self.sessions.lock()).contains_key(&w) => {
                self.next_id.fetch_max(w.saturating_add(1), Ordering::SeqCst);
                w
            }
            _ => self.next_id.fetch_add(1, Ordering::SeqCst),
        };

        // 以下全是慢操作（可能牵扯好几个 git 子进程），刻意不持有任何锁：
        // 这个新会话在插入 `sessions` 之前，对其它请求完全不可见，
        // 没有并发正确性需要靠锁来保护。
        // agent 直接在用户的真实项目里干活。检查点是隐藏快照，不动分支和历史，
        // 所以仍然要求是 git 仓库——没有 git 就没有撤销。
        // 自带运行时重挂一遍再问 git 的事。理由见 `reactivate_runtime`：
        // 守护进程启动那一刻机器上可能还没有 git，它是用户刚刚在界面里
        // 装进 `~/.dct/runtime/git` 的。
        if profile.is_agent {
            self.reactivate_runtime();
        }
        if profile.is_agent && !git::is_repo(dir) {
            return Err(coded(ErrorCode::NotAGitRepo(dir.display().to_string())));
        }

        // **登录也归这里管，跟上面那条 git 检查同一个理由。**
        //
        // 界面上有三条建会话的路：选择器、`n`/`N` 快速新建、密钥验证通过后。
        // 2026-09-10 的教训是只在选择器那条上判断了——而快速新建用的是记住的
        // profile，根本不经过选择器，于是 codex 照样被直接拉起来、跑它那条
        // 学生连不上的回环登录，屏幕上还是那个 ERR_CONNECTION_REFUSED。
        //
        // 收在这一处，三条路一次盖住，以后新加的第四条也自动被盖住。
        //
        // 只管 agent：开一个普通命令行不该被登录状态挡住，用户可能正是要进去
        // 手动登录。
        if profile.is_agent {
            if let Some(command) = crate::profile::needs_remote_login(
                profile.login.as_ref(),
                recover(self.has_browser_for_test.lock())
                    .unwrap_or_else(crate::profile::has_local_browser),
            ) {
                return Err(coded(ErrorCode::NeedsRemoteLogin { command }));
            }
        }

        let idle_re = profile.idle_regex()?;
        let busy_re = profile.busy_regex()?;
        let error_re = profile.error_regex()?;
        let ask_re = profile.ask_regex()?;
        let ready_re = profile.ready_regex()?;
        let noise_re = profile.activity_noise_regexes()?;
        let is_agent = profile.is_agent;

        // 有 pattern 才敢说「干活中」：agent 刚起来确实在初始化。
        // 没 pattern 就一直是 Unknown，tick 也不会改它。
        let state = if idle_re.is_some() || busy_re.is_some() {
            SessionState::Working
        } else {
            SessionState::Unknown
        };

        // profile 的静态 env 打底，密钥覆盖上去。密钥不在 profile 文件里，
        // 只在这一步才和命令合到一起——profile 文件因此可以随便拷贝分享。
        //
        // 密钥缺失在这里**不报错**：能不能用是可用性/UI 层的事（后续任务），
        // create() 拦一遍会让「先装上 CLI 试试能不能跑」这种路径莫名其妙失败。
        let mut env = profile.env.clone();
        if let Some(spec) = &profile.secret {
            if let Some(key) = secret {
                env.insert(spec.env.clone(), key.to_string());
            }
        }

        // 配对给这个 profile 存的模型名（`pair_apply::env_for`），密钥之后
        // 合进来——同一个理由：profile 文件本身不该带运行时的东西，这份
        // 东西也不在 profile 文件里，是配对单独写在 `pair-models.toml` 里
        // 的。没装家目录（单元测试的默认状态）或者这个 profile 没配过对，
        // 都退化成什么都不加，不拦会话起来。
        if let Some(home) = recover(self.pair_models_home.lock()).clone() {
            env.extend(crate::pair_apply::env_for(&home, profile_name));
        }

        // 会话里的 agent 跑 `dct send` 时靠它说出「我是哪个会话」，对方收到的
        // 标记里才写得出发件会话的名字。最后插，谁也盖不掉它。
        env.insert(SESSION_ID_ENV.to_string(), id.to_string());

        // 对话 id：恢复时带着旧的就按 id 接回；否则 profile 声明了就新起一个。
        // 都没有才退回 `resume_args`（`--continue` 按目录猜）。
        //
        // 走 `--continue` 的那一条**不能**再加 `--session-id`（claude 不让
        // 两个一起给），所以那一条起来时没有 id；profile 声明了
        // `conversation_file` 的，落盘时从 agent 自己的文件里读回来，没声明
        // 或读不到的，下次重启照旧按目录猜。没声明 `resume_args` 的 profile 接的
        // 是空切片，等于没走 `--continue`，照常新起一个 id。
        let mut command = profile.command.clone();
        // 接回的是一段早就有的对话：按 id 接回的，或者按 id 记得住、这回走
        // `--continue` 接回的（id 等落盘时从 agent 自己的文件里读，见
        // `Session::learn_conversation_from_file`）。都不用等用户再提交一句。
        let continuing = resume && !profile.resume_args.is_empty();
        let existing_conversation =
            profile.resumes_by_id() && (conversation.is_some() || continuing);
        let conversation_id = match conversation {
            Some(c) if profile.resumes_by_id() => {
                command.extend(crate::profile::fill_id(&profile.resume_id_args, c));
                Some(c.to_string())
            }
            _ => {
                if continuing {
                    command.extend(profile.resume_args.iter().cloned());
                }
                if profile.resumes_by_id() && !continuing {
                    let c = crate::conversation_id::new();
                    command.extend(crate::profile::fill_id(&profile.session_id_args, &c));
                    Some(c)
                } else {
                    None
                }
            }
        };

        // 告诉 agent 怎么给别的会话留言。接回的也带：说明不在对话里。
        // 没登录（不知道名字）就不说——`dct send` 那时只会答「没登录」。
        if !profile.note_args.is_empty()
            && crate::sys::shell::args_reach_program_intact(&command)
        {
            if let Some(machine) = self.machine_name() {
                let lang = *recover(self.agent_lang.lock());
                let note = peer_note(&machine, id, lang);
                command.extend(crate::profile::fill_note(&profile.note_args, &note));
            }
        }

        command.extend(self.quota_args(&profile, &command, &env, dir));

        let pty = PtySession::spawn(&command, &env, dir, 40, 120)?;

        // **第一次快照不在这条路上拍。** 它挪到了下面——会话插进 map
        // 之后，丢给一个后台线程。理由见
        // `creating_a_session_is_not_held_up_by_the_first_checkpoint`：
        // 拍快照的耗时跟工作树大小走，22GB 的项目实测 43.77 秒，而界面
        // 那条连接只等 5 秒（`client::READ_TIMEOUT`）。同步拍的结果不是
        // 「慢一点」，是**界面超时、守护进程却照样把会话建出来了**——
        // 用户看到「选了没反应」，再选一次，攒出一串重复会话。
        //
        // 空的 `checkpoints` 不是新状态：`checkpoint_base` 本来就有
        // `NoCheckpoint` 这条路（用户在快照到位之前按 `u` 会得到一句
        // 明确的话），不需要为「还没拍好」新造一种错误。
        let checkpoints = Vec::new();

        // 恢复出来的名字（有的话）。空串等同于「没有」——那条记录当时
        // 就没起出名字，跟从没恢复过没有区别，让它照旧走一遍正常流程。
        let restored_name = restore_tag
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_string);
        // 带了名字就算「已经问过」，见 `create_resuming` 上 `restore_tag`
        // 那段文档：这个名字是恢复出来的，不该被 `tick()` 干完第一轮活
        // 之后又问模型要一个新的盖掉。
        let name_attempted = restored_name.is_some();

        let session = Session {
            id,
            profile,
            conversation_id,
            // 走 `--continue` 接回来的也算用过：接得回来就说明那边有对话，下次
            // 重启照样该接（profile 不按 id 接回时，这是它唯一的标记）。
            submitted: existing_conversation || continuing,
            requested_end: None,
            dir: dir.to_path_buf(),
            is_agent,
            checkpoints,
            // 是 agent 就马上有一张在拍（下面建完会话丢给后台的第一张），
            // 先占住，免得刚建好就按的回车跟它抢同一个临时索引。
            checkpoint_busy: is_agent,
            state,
            idle_re,
            busy_re,
            error_re,
            ask_re,
            ready_re,
            task: task.map(str::to_string),
            muted: task.is_some(),
            task_over: false,
            box_since: None,
            noise_re,
            pty,
            explanation_slot: Arc::new(Mutex::new(None)),
            name_slot: Arc::new(Mutex::new(restored_name)),
            first_input: String::new(),
            first_input_sealed: false,
            name_attempted,
            explanation_gen: Arc::new(AtomicU64::new(0)),
            scroll_mark: 0,
            last_notified: None,
            last_active: std::time::SystemTime::now(),
            last_persisted: None,
            spawned_at: Instant::now(),
            seen_state: state,
            state_since: Instant::now(),
            quiet_since: Instant::now(),
            screen_hash: 0,
        };

        // 出生也记一笔：只有死亡记录的话，日志里满是「某某没了」却看不出
        // 它是什么时候、在哪个项目起来的，对不上「我刚才按了什么」。
        self.journal
            .born(id, &session.profile.name, dir, session.pty.process_id());

        // 唯一需要锁的地方，而且只做一次 HashMap 插入，跟慢操作耗时无关。
        let arc = Arc::new(Mutex::new(session));
        recover(self.sessions.lock()).insert(id, arc.clone());

        // 第一次快照：拍不上就算了，拍得慢也不耽误人开始干活。
        //
        // `is_empty()` 那道闸是给 `tick()` 让路的——它也会往
        // `checkpoints` 里推（见那边的代码）。这个线程慢到那之后才回来
        // 时，推进去的是一个**更旧**的 sha，`checkpoint_base` 取
        // `last()` 就会回滚到错误的位置。先到先得，后到的丢掉。
        if is_agent {
            let dir = dir.to_path_buf();
            std::thread::spawn(move || {
                let taken = git::checkpoint(&dir, id, 0);
                let mut s = recover(arc.lock());
                if let Ok(sha) = taken {
                    if s.checkpoints.is_empty() {
                        s.checkpoints.push(sha);
                    }
                }
                s.checkpoint_busy = false;
            });
        }
        // 会话集合变了，把清单重写一份——`create`/`stop`/`kill`/`prune`
        // 四处之一，绝不能从 `tick()` 调，见 `persist_last_sessions` 文档。
        self.persist_last_sessions();
        Ok(id)
    }

    /// 测试专用：已经记下的快照张数。
    #[cfg(test)]
    pub fn checkpoint_count_for_test(&self, id: u32) -> usize {
        self.with_session(id, |s| Ok(s.checkpoints.len())).unwrap_or(0)
    }

    /// 测试专用：回车那张快照是不是还在后台拍。
    #[cfg(test)]
    pub fn checkpoint_busy_for_test(&self, id: u32) -> bool {
        self.with_session(id, |s| Ok(s.checkpoint_busy)).unwrap_or(false)
    }

    /// 测试专用：会话 agent 的进程号。
    #[cfg(test)]
    pub fn pid_for_test(&self, id: u32) -> Option<u32> {
        self.with_session(id, |s| Ok(s.pty.process_id())).ok().flatten()
    }

    /// 测试专用：直接读一个会话此刻的整屏文本。不走协议、不用等 `screen()`
    /// 的样式分段，省得每条断言都要自己拼 spans。
    #[cfg(test)]
    pub fn screen_text_for_test(&self, id: u32) -> String {
        self.with_session(id, |s| Ok(s.pty.screen_text()))
            .unwrap_or_default()
    }

    fn get_arc(&self, id: u32) -> Result<Arc<Mutex<Session>>> {
        let found = recover(self.sessions.lock()).get(&id).cloned();
        found.ok_or_else(|| {
            // 刚结束的会话不说「没有」：用户会以为编号敲错了。
            coded(match self.ended_how(id) {
                Some(how) => ErrorCode::SessionEnded { id, how },
                None => ErrorCode::NoSuchSession(id),
            })
        })
    }

    /// 找到会话、拿到它自己的锁、跑 `f`——`sessions` 这个总表的锁只用来查一次
    /// `Arc`，不会在 `f`（可能是慢的 git 操作）执行期间被一直占着。
    fn with_session<R>(&self, id: u32, f: impl FnOnce(&mut Session) -> Result<R>) -> Result<R> {
        let arc = self.get_arc(id)?;
        let mut guard = recover(arc.lock());
        f(&mut guard)
    }

    pub fn list(&self) -> Vec<SessionInfo> {
        let snapshot: Vec<Arc<Mutex<Session>>> =
            recover(self.sessions.lock()).values().cloned().collect();

        let mut v: Vec<SessionInfo> = snapshot
            .iter()
            .map(|s| {
                let s = recover(s.lock());
                let tag = recover(s.name_slot.lock()).clone().unwrap_or_default();
                SessionInfo {
                    id: s.id,
                    profile: s.profile.name.clone(),
                    dir: s.dir.display().to_string(),
                    state: s.state,
                    activity: clean_activity(&s.pty.last_line(), &s.noise_re),
                    is_agent: s.is_agent,
                    tag,
                    last_active_ms: s
                        .last_active
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_millis() as u64,
                    machine: None,
                }
            })
            .collect();
        v.sort_by_key(|s| s.id);
        v
    }

    /// 送内容给 agent。`text` 为空表示回车，也就是一轮的开始。
    /// **只有回车才打检查点**——逐字符输入不能每敲一下就拍一次快照。
    ///
    /// 拍快照可能很慢（大仓库要跑好几个 git 子进程），所以**全程不持会话锁**：
    /// 先拿到需要的信息就放锁，慢活做完再回来把结果写进去。持锁做慢活会让
    /// 这个会话卡住整个看板——`list()` 要逐个锁会话取状态。
    pub fn send_input(&self, id: u32, text: &str) -> Result<()> {
        let arc = self.get_arc(id)?;

        {
            // 攒第一句。**在所有分支之前**——下面空串那一支会提早 return，
            // 挂在它后面就永远收不到回车。
            let mut guard = recover(arc.lock());
            let s = &mut *guard;
            if s.is_agent {
                collect_first_input(&mut s.first_input, &mut s.first_input_sealed, text);
            }
            // 用户真的在跟这个会话互动——不管是敲一个字符还是按回车提交。
            // **只更新内存，不落盘**：这个方法在正常使用下每一次按键都会
            // 被调用一次，`last_sessions::save` 的磁盘 IO 绝不能挂在这条
            // 路径上（跟 `tick()` 不能写盘是同一条纪律，只是触发频率更高）。
            // 落盘只在会话集合变化（create/stop/kill/prune）或者下面
            // `tick()` 里 Working → Idle 那一刻发生——见那两处的注释。
            s.last_active = std::time::SystemTime::now();
        }

        if text.is_empty() {
            let (dir, sid, seq, is_agent) = {
                let mut s = recover(arc.lock());
                // 回车 = 真的提交了一句话，agent 那边从此有这段对话了。
                s.submitted = true;
                if s.task_over {
                    s.muted = false;
                }
                (s.dir.clone(), s.id, s.checkpoints.len(), s.is_agent)
            };

            // **快照拍不上也一定要把回车发出去。** 这里曾经是 `?` 早退：
            // `git::checkpoint` 一失败就 return，下面写回车那句永远走不到——
            // 而别的键走的是本函数最后那条不碰 git 的路，照发不误。现场表现
            // 是「字打得进去，回车按了没反应，而且再也不会有反应」：会话目录
            // 被搬走或删掉（`rev-parse --git-dir` 直接 fatal）、机器上没有
            // git、上一次 git 被硬杀留下 `.git/dct-index-N.lock`——这几种都是
            // **一旦发生就永远失败**，于是那个会话的回车就此死掉，而用户没有
            // 任何办法看出为什么。
            //
            // 快照是 dct 给用户的便利，回车是用户自己的意图；便利拿不到，
            // 不能反过来把意图扣下。所以失败只记一笔，末尾照样发回车，再把
            // 错误码报给界面当**告警**（`ui::attach` 画在底栏）——那句话本来
            // 就写着「这一步的改动可能没法撤销」，正是实情。
            //
            // 拍快照仍然排在写回车**前面**，不是后面：快照要的是「agent 动手
            // 之前的样子」，先把回车放出去再拍，拍到的可能已经掺了 agent 刚
            // 改的东西。失败那条路本来就快（第一句 `rev-parse` 就报错），
            // 不会让回车明显变慢。
            //
            // **但只等一小会儿。** 快照的耗时跟「上一轮以来新冒出来多少字节」
            // 走：agent 刚渲染出几百 MB 的视频、音频，下一次回车就得先把它们
            // 全部哈希、压缩进 `.git`，实测一次 2～6 秒，机器在换页时更久。
            // 那几秒里回车一直扣在这儿，人看到的就是「回车按了半天才动」。
            // 所以快照丢到后台拍，最多等 `ENTER_CHECKPOINT_WAIT`：拍完了照旧
            // 先拍后发；没拍完就先把回车放出去，快照拍完自己补进
            // `checkpoints`。代价是这一张可能掺进 agent 刚开头的几处改动——
            // agent 从收到回车到真正动文件本来就要好几秒，这个窗口很小；
            // 用户的回车不再被一张快照扣住几秒，这笔账划算。
            //
            // 上一张还没拍完（`checkpoint_busy`）就不另起一张：那张拍到的
            // 本来就是这一轮之前的样子，撤销照样有落脚点。
            let mut checkpoint_failed = false;
            if is_agent {
                let begun = {
                    let mut s = recover(arc.lock());
                    !std::mem::replace(&mut s.checkpoint_busy, true)
                };
                if begun {
                    let (tx, rx) = mpsc::channel();
                    let arc2 = arc.clone();
                    std::thread::spawn(move || {
                        let taken = git::checkpoint(&dir, sid, seq);
                        let ok = taken.is_ok();
                        {
                            let mut s = recover(arc2.lock());
                            if let Ok(sha) = taken {
                                if s.checkpoints.last() != Some(&sha) {
                                    s.checkpoints.push(sha);
                                }
                            }
                            s.checkpoint_busy = false;
                        }
                        // 回车那边可能早就不等了，收不到也无所谓。
                        let _ = tx.send(ok);
                    });
                    // 等不到 = 还在拍，回车先走；拍不上只在等到了的时候报。
                    if let Ok(ok) = rx.recv_timeout(ENTER_CHECKPOINT_WAIT) {
                        checkpoint_failed = !ok;
                    }
                }
            }
            {
                // 有忙/闲标记的才翻成「干活中」，之后由 `tick()` 按屏幕翻回来。
                // 没有标记的会话（qwen 这种）`tick()` 永远不碰它的状态——在这里
                // 翻成 Working 就再也翻不回来了，看板会一直说它在忙，平稳重启
                // 也会把它当成在忙的会话干等、再催一句。它该一直是 Unknown。
                let mut g = recover(arc.lock());
                if g.idle_re.is_some() || g.busy_re.is_some() {
                    g.state = SessionState::Working;
                }
            }

            {
                let mut g = recover(arc.lock());
                // 一敲键就回到底部。滚上去的时候打字，字会落在看不见的地方，
                // 用户会以为键盘坏了。归零之后字符照常送出去，不吞。
                g.pty.scroll_to_bottom();
                g.scroll_mark = 0;
                g.pty.write(b"\r")?;
            }

            // 回车已经发出去了才报这个错。**它是告警不是失败**——界面靠这条
            // 消息把「这一轮没快照」说出来，别把它当成「这次输入没送到」
            // （约定钉在 `ui::attach` 那一侧）。
            if checkpoint_failed {
                return Err(coded(ErrorCode::OperationFailed(Operation::Checkpoint)));
            }
            return Ok(());
        }

        let mut g = recover(arc.lock());
        // 一敲键就回到底部。滚上去的时候打字，字会落在看不见的地方，
        // 用户会以为键盘坏了。归零之后字符照常送出去，不吞。
        g.pty.scroll_to_bottom();
        g.scroll_mark = 0;
        g.pty.write(text.as_bytes())
    }

    /// 返回 agent 屏幕文本、光标位置 (行, 列)、滚动状态、会话状态。光标必须
    /// 跟文本一起取，否则界面只是一张死截图，用户看不出自己打的字落在哪。
    pub fn screen(&self, id: u32) -> Result<ScreenSnapshot> {
        self.with_session(id, |s| {
            let v = s.pty.scroll_state();
            Ok(ScreenSnapshot {
                lines: s.pty.screen_spans(),
                cursor: s.pty.cursor(),
                cursor_hidden: s.pty.cursor_hidden(),
                scroll: state_of(v, s.scroll_mark),
                state: s.state,
            })
        })
    }

    /// 用户主动滚动：相对滚几行，或者直接回到底部。
    pub fn scroll(&self, id: u32, by: ScrollBy) -> Result<ScrollState> {
        self.with_session(id, |s| {
            let v = match by {
                ScrollBy::Rows(n) => s.pty.scroll_by(n),
                ScrollBy::Bottom => s.pty.scroll_to_bottom(),
            };
            // 用户主动滚过了，「没看过的行数」从这一刻重新算
            s.scroll_mark = v.offset;
            Ok(state_of(v, s.scroll_mark))
        })
    }

    /// 把界面转发过来的鼠标事件按 agent 当前的编码写进 PTY。
    /// 编不编、编成什么样，全由 `PtySession::write_mouse` 按 agent 当前
    /// 订阅的协议/编码决定——这里只是把线路接通。
    pub fn forward_mouse(&self, id: u32, ev: crate::proto::MouseForward) -> Result<()> {
        self.with_session(id, |s| s.pty.write_mouse(ev))
    }

    /// 一次取多个会话的屏幕，九宫格用。锁的纪律跟 `list()` 一致：
    /// 逐个短暂拿锁，不跨会话持有任何东西。不存在的 id 跳过——
    /// 会话可能在两次轮询之间被停掉，这不是错误。
    pub fn screens(&self, ids: &[u32]) -> Vec<crate::proto::ScreenEntry> {
        ids.iter()
            .filter_map(|id| {
                let arc = self.get_arc(*id).ok()?;
                let s = recover(arc.lock());
                Some(crate::proto::ScreenEntry {
                    id: *id,
                    lines: s.pty.screen_spans(),
                })
            })
            .collect()
    }

    /// 改会话的显示尺寸。界面尺寸变了就要跟着调，否则 agent 按错的宽度排版。
    pub fn resize(&self, id: u32, rows: u16, cols: u16) -> Result<()> {
        self.with_session(id, |s| {
            s.pty.resize(rows, cols)?;
            // vt100 会按新宽度重排，偏移指向的行跟改之前不是同一行了。
            // 与其显示一个错位的画面，不如老老实实回到底部。
            s.pty.scroll_to_bottom();
            s.scroll_mark = 0;
            Ok(())
        })
    }

    pub fn stop(&self, id: u32) -> Result<()> {
        let r = self.with_session(id, |s| {
            // pid 要在 kill 之前取：杀完再问就已经被回收了。
            let pid = s.pty.process_id();
            s.pty.kill()?;
            s.state = SessionState::Stopped;
            s.requested_end = Some(EndedHow::StoppedByUser);
            // `requested` 和 `tick()` 里那条 `vanished` 是这本日志唯一
            // 分得开的两件事——见 `journal` 的模块注释。
            self.journal.died(id, crate::journal::Death::Requested, pid);
            Ok(())
        });
        // **停了就从名册上抹掉，不留墓碑。** 已停止的会话没有进程、不能
        // 再用（对话在 agent 自己那边，要接着聊是新开一个会话去 resume），
        // 留在看板上只会越积越多。`prune()` 顺带重写清单。
        //
        // **必须在 `with_session` 返回之后调用**：`prune` 会重新去锁这同一个
        // 会话的 `Mutex`，锁是非重入的，挂在上面那个闭包里面调会死锁——
        // `with_session` 这一刻还攥着它。
        if r.is_ok() {
            self.prune();
        }
        r
    }

    /// 强杀：跟 `stop` 同一个落点（`state` 置 `Stopped`），只是不给那 200ms。
    ///
    /// 状态必须跟 `stop` 一致，不能另立一个「被强杀的」状态：对用户来说
    /// 这两条命令的结果是同一件事——这个会话不跑了。多一个状态就要在看板、
    /// 九宫格、`dct ps` 三处各给它一种画法，而它们要表达的话是同一句。
    pub fn kill(&self, id: u32) -> Result<()> {
        let r = self.with_session(id, |s| {
            s.pty.kill_now()?;
            s.state = SessionState::Stopped;
            s.requested_end = Some(EndedHow::Killed);
            Ok(())
        });
        // 理由同 `stop()`：停了就抹掉；不能在 `with_session` 的闭包里调，
        // 会跟它手上那把还没放开的会话锁死锁。
        if r.is_ok() {
            self.prune();
        }
        r
    }

    /// 把已经停掉的会话从名册上抹掉，返回抹掉了几个。
    ///
    /// **两趟，跟 `list()` 同一套锁纪律**：先逐个短暂拿会话锁挑出该删的 id，
    /// 再拿 map 锁删。倒过来（持 map 锁去逐个锁会话）会让整个看板卡在
    /// 一个正在做慢活的会话上——`list()` 每 150ms 就要走一遍同一批锁。
    ///
    /// 被删的 `Session` 在这里落地析构，`PtySession::Drop` 会兜底再回收一次
    /// 子进程。那是空操作（这些会话已经停了），但不能省：判成 `Stopped` 的
    /// 路径不止 `stop()` 一条，`tick()` 里那条「进程自己没了」也算。
    pub fn prune(&self) -> u32 {
        // 第一趟：拿 map 锁只做一次浅拷贝就放手，之后逐个锁会话——跟
        // `list()` 一字不差的顺序。反过来（攥着 map 锁去锁会话）会让整个
        // 看板卡在某个正在做慢活的会话上。
        let snapshot: Vec<Arc<Mutex<Session>>> =
            recover(self.sessions.lock()).values().cloned().collect();
        let now = Instant::now();
        let dead: Vec<(u32, crate::ended::Ended)> = snapshot
            .iter()
            .filter_map(|arc| {
                let s = recover(arc.lock());
                (s.state == SessionState::Stopped).then(|| {
                    let e = crate::ended::Ended {
                        dir: s.dir.clone(),
                        profile: s.profile.name.clone(),
                        how: s.requested_end.unwrap_or(EndedHow::ExitedOnItsOwn),
                        ended_at: now,
                    };
                    (s.id, e)
                })
            })
            .collect();

        // 第二趟：只做 HashMap 删除，不碰任何会话锁。
        // 用 `remove().is_some()` 数，不用 `dead.len()`：两趟之间没有锁，
        // 中途可能有别人删了同一个 id，报一个虚高的数字等于骗用户。
        // 抹掉的同一刻记进最近结束的会话：先记后删的话，中间有一瞬间
        // 名册上和记录里都有它，无害；反过来就会有一瞬间两边都没有，问到它
        // 的人会听到一句「没有这个会话」。所以记录跟删除在同一把 map 锁下做。
        let removed = {
            let mut map = recover(self.sessions.lock());
            let mut ended = recover(self.recently_ended.lock());
            let mut n = 0;
            for (id, e) in dead {
                if map.remove(&id).is_some() {
                    ended.record(id, e);
                    n += 1;
                }
            }
            n
        };
        // 真删掉了才重写清单。`stop()`/`kill()`/`tick()` 的 vanished
        // 分支都靠这一步落盘：它们把会话标成 Stopped 后立刻调这里。
        if removed > 0 {
            self.persist_last_sessions();
        }
        removed
    }

    /// 恢复到最后一张快照。git 操作同样不持会话锁，理由见 `send_input`。
    pub fn undo(&self, id: u32) -> Result<()> {
        let (dir, sha) = self.checkpoint_base(id)?;
        // 失败时给中文上下文，理由同 create() 里那处——见那边的注释。
        git::restore(&dir, &sha).map_err(|_| coded(ErrorCode::OperationFailed(Operation::Undo)))
    }

    /// 相对最后一张快照改了哪些文件。git 操作不持会话锁。
    pub fn diff(&self, id: u32) -> Result<Vec<FileStat>> {
        let (dir, base) = self.checkpoint_base(id)?;
        // 失败时给中文上下文，理由同 create() 里那处——见那边的注释。
        git::diff_stat(&dir, &base).map_err(|_| coded(ErrorCode::OperationFailed(Operation::Diff)))
    }

    /// 取出做 git 操作需要的信息后立刻放锁。
    fn checkpoint_base(&self, id: u32) -> Result<(PathBuf, String)> {
        let arc = self.get_arc(id)?;
        let s = recover(arc.lock());
        if !s.is_agent {
            return Err(coded(ErrorCode::NotAnAgentSession));
        }
        let sha = s
            .checkpoints
            .last()
            .cloned()
            .ok_or_else(|| coded(ErrorCode::NoCheckpoint))?;
        Ok((s.dir.clone(), sha))
    }

    /// 扫一遍所有会话，更新状态。由守护进程定时调用。
    ///
    /// 判定本身在 [`classify`]，不在这里：那是一个「一屏文字 → 状态」的
    /// 纯函数，能拿真实截屏直接测，不用先支一个活着的 pty。
    pub fn tick(&self) {
        let snapshot: Vec<Arc<Mutex<Session>>> =
            recover(self.sessions.lock()).values().cloned().collect();

        for s in snapshot {
            let mut s = recover(s.lock());
            if s.state == SessionState::Stopped {
                continue;
            }
            // 上一轮定下的状态在这里记一笔：状态只在 `tick()` 里变，所以每轮
            // 开头看一眼就不会漏掉任何一次变化（最多晚 200ms，只会让「连续
            // 空闲多久」算得更保守）。
            let now = Instant::now();
            if s.state != s.seen_state {
                s.seen_state = s.state;
                s.state_since = now;
            }
            if s.state == SessionState::Unknown {
                use std::hash::{Hash, Hasher};
                let mut h = std::collections::hash_map::DefaultHasher::new();
                s.pty.screen_text().hash(&mut h);
                let h = h.finish();
                if h != s.screen_hash {
                    s.screen_hash = h;
                    s.quiet_since = now;
                }
            }
            if !s.pty.is_alive() {
                // **这一轮是回收子进程的最后机会。** 下一轮 tick 会在上面那个
                // `Stopped` 分支直接跳过它，`Session` 又一直留在 map 里、`Drop`
                // 不会跑——错过这里就再也没人管了。
                //
                // 自己退出的 agent（`/exit`、崩溃、shell 里 `exit`）没有任何
                // 一处 wait 过它：读线程读到 EOF 只是置了个 `alive` 标志
                // （见 `pty.rs` 里那段），而 `is_alive()` 一看标志就短路返回，
                // 里面的 `try_wait()` 根本走不到。于是子进程变成僵尸，一直挂到
                // 守护进程重启——而守护进程一活就是好几天，这正是它存在的理由。
                // 按 `s` 停止那条路没这个问题，`stop()` 走的是 `pty.kill()`。
                //
                // 用 `kill()` 而不是补一次 `try_wait()`：还有一种情况是子进程
                // 关掉了 PTY 却还活着，那时 `try_wait` 回收不到任何东西，而
                // 这个会话已经被判成停止、不会再被看第二眼了。`kill()` 先杀
                // 再等，两种情况一起收干净。
                let pid = s.pty.process_id();
                let _ = s.pty.kill();
                s.state = SessionState::Stopped;
                self.journal
                    .died(s.id, crate::journal::Death::Vanished, pid);
                self.maybe_notify(&mut s, EventKind::Vanished);
                // **修复（review 之后补上）**：这也是会话集合变化的一种——
                // 一个崩溃/自己退出的会话从「活着」变成「停了」，跟 `stop()`/
                // `kill()` 落的是同一个 `Stopped`。不在这里重写清单的话，
                // 它会带着崩溃前最后一刻的 `last_active` 继续留在磁盘上，
                // 直到下一次 create/stop/kill/prune 才被冲掉——这段窗口里
                // 如果同一个目录+profile 下还有另一个真正活着、最近被用过
                // 的会话，`group_for_resume` 会去比一个死会话的旧时间戳，
                // 死的那个反而可能赢，daemon 重启时把 `--continue` 接给一个
                // 已经不存在的会话，活着的那个倒要重新开始——这正是分组
                // 规则本来要防的事故，只是换了个入口。
                //
                // 在这里调用是安全的：`s` 是这个会话自己的锁，`drop(s)` 先
                // 松开、`persist_last_sessions` 再重新逐个上锁，跟
                // Working → Idle 那条路径是同一套顺序。
                //
                // 自己退出的会话同样不留墓碑，理由见 `stop()`：`prune()` 把它
                // 从名册上抹掉，并顺带重写清单。
                drop(s);
                self.prune();
                continue;
            }
            // busy 优先：agent 干活时的「按 esc 中断」提示是稳定的，
            // 而空闲时的输入框占位符用户一打字就没了。
            // screen_text() 只取一次，三个分支共用——它要扫一遍整屏文字，
            // 每个会话每秒被 tick 5 次，没必要算三遍。
            //
            // `just_finished_a_round`：Working → Idle/Asking 那一跳发生了没有。
            // 用来决定这轮 tick 处理完这一个会话之后，要不要把 `last_active`
            // 的新值落盘——**不能在还攥着 `s` 这把锁的时候调
            // `persist_last_sessions`**，那会再去锁同一个会话而死锁，所以
            // 只在这里记一个标记，真正的落盘挪到下面松开锁之后。
            let mut just_finished_a_round = false;
            if s.busy_re.is_some()
                || s.idle_re.is_some()
                || s.error_re.is_some()
                || s.ask_re.is_some()
            {
                let text = s.pty.screen_text();
                let next = classify(
                    &text,
                    s.error_re.as_ref(),
                    s.ask_re.as_ref(),
                    s.busy_re.as_ref(),
                    s.idle_re.as_ref(),
                );
                if let Some(next) = next {
                    let was = s.state;
                    s.state = next;
                    // 只在**进入** Failed 的那一刻问一次。条件写成「原来不是
                    // Failed」而不是「现在是 Failed」——后者会每 200ms 打一次
                    // 模型，一个失败会话能把额度烧光。
                    if next == SessionState::Failed && was != SessionState::Failed {
                        self.request_explanation(&mut s);
                        self.maybe_notify(&mut s, EventKind::Failed);
                    }
                    // 起名的时机是「干完一轮 **且用户已经说过话**」，两个条件
                    // 缺一不可。不在第一句输入送出去时起：那一刻信息最少，
                    // 正是「继续」「帮我看看」出现的地方；干完一轮之后屏幕上
                    // 才有它到底在做什么的实证。
                    //
                    // `!s.first_input.is_empty()` 这一半不是锦上添花，是必需的：
                    // 只声明了 `busy_pattern` 的 profile（codex，以及用户自己写的）
                    // ——`classify()` 在只有这一条时，busy 串**不在**屏幕上就判
                    // Idle，而刚创建、还停在启动画面上的会话正是这样。claude 系
                    // 两条都声明之后走的是「不表态」那条路（见 `classify` 的文档），
                    // 这道判断在那条路上已经用不着，但老形状的 profile 还在，
                    // 而它的代价只是一个空串判断。没有这道判断，
                    // `create()` 之后的第一个 tick 就会把 `was == Working`（创建时
                    // 因为有 pattern 而置的初始状态）→ `next == Idle`（启动画面）
                    // 读成「干完一轮活」，用空的 `first_input` 把名字永久钉成空串。
                    // 注意这里特意用 `first_input`、不用 `first_input_sealed`：
                    // 用户粘一大段需求、还没敲回车封存，agent 却已经抢先干完一轮
                    // 活，这种情况下也该拿这段还没封存的话去起名，不该因为没封存
                    // 就被这道判断拦下。
                    //
                    // 「只起一次」的门槛是 `name_attempted`，**不是**
                    // `name_slot.is_none()`：`fallback_name` 允许兜底本身
                    // 就是 `None`（第一句话洗完/去空白之后什么都不剩），
                    // 如果拿 `name_slot` 当门槛，这种会话会在每一轮
                    // Working → Idle 都被重新读成「还没起过」，白白多打
                    // 一次模型，还可能让两个后台起名线程同时在飞——后
                    // 触发的那次会把先完成的线程刚写进去的真名字同步
                    // 覆盖回 `None`，一次丢失更新（细节见 `name_attempted`
                    // 自己的文档）。
                    if was == SessionState::Working
                        && matches!(next, SessionState::Idle | SessionState::Asking)
                    {
                        // 起名只问一次（`name_attempted` 那道门），但「停下来了」
                        // 这件事该发生几次就通知几次——一个 agent 干完第二轮活
                        // 一样值得让手机响一次，不能因为名字早就起过了就把这次
                        // 也拦下。所以通知跟起名分成两个独立的 if，共用同一个
                        // `was`/`next` 判断，但各自的门槛互不影响。
                        if s.is_agent && !s.first_input.is_empty() && !s.name_attempted {
                            self.request_name(&mut s);
                        }
                        self.maybe_notify(&mut s, EventKind::Stopped);

                        // 干完一轮活，也是「这个会话真的被用过」的证据——
                        // 跟 `send_input` 那一半共同撑起 `last_sessions::
                        // group_for_resume` 需要的「最近活跃」，不是「最近
                        // 建的」。只更新内存；落盘挪到下面，等这把锁松开。
                        s.last_active = std::time::SystemTime::now();

                        // review 之后补上的节流：一次全屏重绘能在没有任何
                        // 真实工作发生的情况下把状态判定抖一下，
                        // Working → Idle → Working 在几个 tick 之内来回跳，
                        // 每一跳都会走到这里——不挡住的话，这条本该「一轮
                        // 活一次」的落盘会退化成事实上贴着 tick() 节奏的
                        // 磁盘 IO，正是这个模块从第一天起就要避免的东西。
                        // 见 `Session::last_persisted` 的文档。
                        let now = self.started.elapsed();
                        if debounce(s.last_persisted, now, ROUND_PERSIST_DEBOUNCE) {
                            s.last_persisted = Some(now);
                            just_finished_a_round = true;
                        }
                    }
                }
            }
            // 两个都没有：状态不动，保持 Unknown

            if s.task.is_some() {
                let since = s.box_since;
                s.box_since = s.box_shown().then(|| since.unwrap_or_else(|| self.box_now()));
            }

            // **必须在这里、锁已经松开之后**：`persist_last_sessions` 会
            // 重新遍历 `sessions` 逐个上锁，如果 `s`（这个会话自己的锁）
            // 还没释放就调用，会跟它自己死锁。这也是为什么不能挪到上面
            // `just_finished_a_round = true` 那一行紧接着调用。
            //
            // 这是 `last_sessions.toml` 唯一一处**不是**因为会话集合变化
            // （create/stop/kill/prune）而落盘的写入点，且只在 Working →
            // Idle/Asking 这种「一轮活干完了」的稀疏事件上触发，不是
            // `tick()` 每 200ms 都会碰到的路径——跟 `maybe_notify` 判断
            // 手机要不要响是同一个触发点、同一个频率量级，不违反「`tick()`
            // 不做磁盘 IO」这条纪律：那条纪律要挡的是每一轮 tick 都要担的
            // 磁盘开销，不是「干完一轮活才发生一次」的开销。
            if just_finished_a_round {
                drop(s);
                self.persist_last_sessions();
            }
        }
    }

    /// 三道门 + 防抖，`Stopped`/`Failed`/`Vanished` 共用的唯一出口。
    ///
    /// **绝不阻塞。** `event_tx` 是 unbounded 的 `mpsc::Sender`——`send()`
    /// 只会让底层队列变长，不会等任何人来收；唯一可能的失败是接收端已经
    /// 掉了（没配手机通知，或者 bridge 那边的消费线程还没起来），这时候
    /// 安静丢掉，不是 tick() 该操心的事。有界、drop-oldest 那一半在
    /// `bridge.rs` 的消费端，见那边 `QUEUE_CAP` 的文档。
    fn maybe_notify(&self, s: &mut Session, kind: EventKind) {
        // 派来的任务由发起的那台说「完成 / 要你回答」，这里再说一遍就重了。
        // 任务结束、用户接着用了，就跟平常的会话一样。
        if s.muted {
            return;
        }
        let tx = recover(self.event_tx.lock()).clone();
        if !should_notify(s.is_agent, s.first_input.is_empty(), tx.is_some()) {
            return;
        }
        let tx = tx.expect("should_notify 的第三道门刚判过 has_channel 为真");

        let now = self.started.elapsed();
        if !debounce(s.last_notified, now, DEBOUNCE_WINDOW) {
            return;
        }
        s.last_notified = Some(now);

        let name = recover(s.name_slot.lock()).clone().unwrap_or_default();
        // **隐私边界的回归修复。** `file_name()` 在根目录（`/`）或者以
        // `..` 结尾的路径上返回 `None`——这两种都是边缘情况，但退化成
        // `s.dir.display()` 会把整条本地文件系统路径原样送到手机上，
        // 正是 CLAUDE.md 那条「手机上的字绝不能带路径」要挡住的东西。
        // 这里不编一个假名字，也不泄露路径，退回一个诚实的占位词——
        // 跟 `fallback_name`/`event_label` 同一条「宁可平淡也不能露底」
        // 的规矩。
        let project = s
            .dir
            .file_name()
            .map(|f| f.to_string_lossy().into_owned())
            .unwrap_or_else(|| "未命名项目".to_string());
        // 发不出去（接收端掉了）就丢：跟没配手机通知没有区别，tick() 不该
        // 因为这件事而报错或者重试。
        //
        // `screen` 只在这一刻现取一次——跟 `explain_prompt`/`name_prompt`
        // 同一条理由，事件是"这一刻发生的事"，屏幕再往后翻就不是这条事件
        // 该配的那一份了。`bridge.rs` 拿它去问模型"是不是在等一个选择"
        // （`options_prompt`），从不会把它原样转发到手机上。
        let screen = s.pty.screen_text();
        let _ = tx.send(Event {
            session: s.id,
            kind,
            name,
            project,
            screen,
        });
    }

    /// **绝不在 tick 里同步等模型。** tick 每 200ms 一轮，一次同步调用就能
    /// 让整个守护进程卡住，而卡住的 dct 和死掉的 agent 长得一模一样。
    fn request_explanation(&self, s: &mut Session) {
        // 先清空、先占号，**在起线程之前**、也不管有没有后端：这一刻起
        // 「上一次失败」的解释就不再是关于*这次*失败的了，界面不该继续
        // 顶着一句过期的话，直到（如果有的话）新答案自己写进来。
        *recover(s.explanation_slot.lock()) = None;
        let my_gen = s.explanation_gen.fetch_add(1, Ordering::SeqCst) + 1;

        let Some(b) = recover(self.backend.lock()).clone() else {
            return; // 没配后端：功能安静下线，会话照跑
        };
        let p = explain_prompt(&s.pty.screen_text());
        let slot = s.explanation_slot.clone(); // Arc<Mutex<Option<String>>>
        let gen = s.explanation_gen.clone();
        std::thread::spawn(move || {
            if let Ok(text) =
                crate::llm::complete_with_timeout(b, p, std::time::Duration::from_secs(30))
            {
                // 只有这次问的还是「最新一次失败」才写回——一个卡了很久的
                // 旧线程，如果在更新的一轮已经问过之后才答完，这份迟到的
                // 旧答案就不写了，免得把新答案盖成旧的。
                if gen.load(Ordering::SeqCst) == my_gen {
                    if let Ok(mut g) = slot.lock() {
                        *g = Some(text);
                    }
                }
            }
            // 失败就什么都不做——界面显示今天就有的那句失败提示
        });
    }

    /// 给这个会话起个名字。**只在它第一次干完活时调用一次**——门槛是
    /// `Session::name_attempted`，`tick()` 在调用这里之前已经检查过
    /// （不是 `name_slot` 是否为 `None`：`fallback_name` 允许兜底本身
    /// 就是 `None`，拿 `name_slot` 当门槛会让这类会话每一轮都被重新
    /// 触发，细节见 `name_attempted` 的文档）。
    ///
    /// 跟 `request_explanation` 是同一条路，但**不需要 generation 计数器**：
    /// 失败会反复发生、迟到的旧解释会盖掉新解释，而这里的门槛在函数
    /// 一进门就同步立起来（见下面第一行），全程只有一个线程可能写
    /// `name_slot`，没有「迟到的旧答案盖掉新答案」这种事要防。
    fn request_name(&self, s: &mut Session) {
        // 先立门槛，**在做任何别的事之前**：不管兜底洗不洗得出东西、
        // 不管有没有配后端，「这个会话已经问过一次名字」从这一刻起就是
        // 定局，`tick()` 不会再为它调用这个函数第二次。放在最前面是为
        // 了不留窗口——换成先写兜底、后立门槛，两步之间那一刻门槛还
        // 没立起来。
        s.name_attempted = true;

        // 再把兜底同步写进去：模型答得出就覆盖，答不出就把第一句留在
        // 这儿。`fallback_name` 可能给 `None`（洗完/去空白之后什么都
        // 不剩），这种情况下 `name_slot` 就该留成 `None`，不能钉死一个
        // 看不见的空 tag——见它自己的文档。
        *recover(s.name_slot.lock()) = fallback_name(&s.first_input);

        let Some(b) = recover(self.backend.lock()).clone() else {
            return; // 没配后端：功能安静下线，兜底那句留着
        };
        let p = name_prompt(&s.first_input, &s.pty.screen_text());
        let slot = s.name_slot.clone();
        std::thread::spawn(move || {
            // 15 秒，比 `explanation` 的 30 秒短：那个是用户正等着看解释，
            // 这个是后台起名，没人等，等太久只是白占一个线程。
            if let Ok(text) =
                crate::llm::complete_with_timeout(b, p, std::time::Duration::from_secs(15))
            {
                if let Some(name) = model_name(&text) {
                    if let Ok(mut g) = slot.lock() {
                        *g = Some(name);
                    }
                }
            }
            // 失败就什么都不做——兜底那句已经在槽里了
        });
    }
}

fn state_of(v: crate::pty::ScrollView, mark: usize) -> ScrollState {
    ScrollState {
        agent_owns: v.agent_owns,
        alt_screen: v.alt_screen,
        max: v.max,
        offset: v.offset,
        new_lines: v.offset.saturating_sub(mark),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::SecretStore;
    use std::fs;
    use std::process::Command;
    use std::thread::sleep;
    use std::time::{Duration, Instant};

    /// 内置 profile 的 `activity_noise` 编好的正则。
    fn noise_of(name: &str) -> Vec<regex::Regex> {
        crate::profile::Profile::builtin(name)
            .unwrap()
            .activity_noise_regexes()
            .unwrap()
    }

    /// 2026-11-26 本机看板上抄下来的几行（22 个会话那一屏），逐条对答案。
    /// 空闲的 claude / codex 洗完一个字都不剩——它们整行都是底栏。
    #[test]
    fn idle_footers_clean_down_to_nothing() {
        let claude = noise_of("claude");
        for line in [
            "⏵⏵ bypass permissions on (shift+tab to cycle) · ← 4 agents",
            "⏵⏵ bypass permissions on",
            "? for shortcuts",
            "⏵⏵ don't ask on (shift+tab to cycle) · ⚠ 2 warnings · f2 to view",
        ] {
            assert_eq!(clean_activity(line, &claude), "", "{line:?}");
        }
        assert_eq!(
            clean_activity("← for agents · ? for shortcuts", &noise_of("codex")),
            ""
        );
        // 2026-11-26 重启后三个 codex 会话的真实末行：右边多了一段警告提示。
        assert_eq!(
            clean_activity(
                "← for agents · ? for shortcuts                ⚠ 1 warning · f2 to view",
                &noise_of("codex")
            ),
            ""
        );
    }

    /// 干活中的那几行：底栏洗掉，夹在中间的那段留下。dc-thesis 那行
    /// 只剩 `1 shell`；#47 留下它正在跑的那条命令，末尾截断的 `…` 不留。
    #[test]
    fn busy_footers_keep_what_the_session_is_doing() {
        let claude = noise_of("claude");
        assert_eq!(
            clean_activity(
                "⏵⏵ bypass permissions on · 1 shell · esc to interrupt · ← 4 agents · ↓ to manage",
                &claude
            ),
            "1 shell"
        );
        let got = clean_activity(
            "○ general-purpose  Running gradle assembleDebug build   …",
            &claude,
        );
        assert!(got.contains("Running gradle assembleDebug build"), "{got:?}");
        assert!(!got.contains('…') && !got.starts_with('○'), "{got:?}");
        // 被劈开的括号补回去，只剩半句的 `esc to interrupt)` 不留
        assert_eq!(
            clean_activity("Working (12s • esc to interrupt)", &noise_of("codex")),
            "Working (12s)"
        );
    }

    /// 没声明噪音的 profile（shell、qwen……）内容原样保留，只整理空白。
    /// 整段匹配：一句碰巧**提到** `esc to interrupt` 的正经输出不能被吃掉。
    #[test]
    fn cleaning_never_eats_real_output() {
        assert_eq!(clean_activity("  $ cargo test  ", &[]), "$ cargo test");
        assert_eq!(
            clean_activity("press esc to interrupt the build", &noise_of("claude")),
            "press esc to interrupt the build"
        );
        assert_eq!(clean_activity("✻ Thinking…", &noise_of("claude")), "Thinking…");
    }

    /// 一台真机上 Claude Code **停在提示符等人** 时的屏幕底部，照抄。
    ///
    /// 关键在最后一行：用 `--dangerously-skip-permissions` 起的 Claude Code
    /// 底栏常驻「bypass permissions on」，把 `? for shortcuts` 顶掉了。
    /// 常驻会话的警告来来去去（撞名的会话走了又来、坏配置修好又写坏）：
    /// 名单上已经有一模一样的那句就不再追加，不然选择器里同一句越堆越多。
    #[test]
    fn push_resume_skip_once_does_not_repeat_an_equal_warning() {
        use crate::proto::{KeptSessionReason, WarningCode};
        let mgr = SessionManager::new();
        let w = |name: &str| WarningCode::KeptSessionProblem {
            name: name.into(),
            reason: KeptSessionReason::NameClash,
        };
        mgr.push_resume_skip_once(w("家教"));
        mgr.push_resume_skip_once(w("家教"));
        mgr.push_resume_skip_once(w("别的"));
        assert_eq!(mgr.resume_skips(), vec![w("家教"), w("别的")]);
        // 老的那个照旧每次都追加：接回线程的警告各是各的事
        mgr.push_resume_skip(w("家教"));
        assert_eq!(mgr.resume_skips().len(), 3);
    }

    #[test]
    fn the_resume_watch_flag_starts_off_and_follows_set() {
        let mgr = SessionManager::new();
        assert!(!mgr.is_resume_watching());
        mgr.set_resume_watching(true);
        assert!(mgr.is_resume_watching());
        mgr.set_resume_watching(false);
        assert!(!mgr.is_resume_watching());
    }

    const CLAUDE_WAITING_FOR_YOU: &str = "\
● 362 个测试全绿，clippy 干净，已提交并重装到 ~/.local/bin/dct。

  用起来再有别扭的地方告诉我。

✳ Brewed for 9m 52s
                                        new task? /clear to save 612.1k tokens
❯
⚠ Transcript saving is off — inherited CLAUDE_CODE_CHILD_SESSION marker
~/work/dc/dc-terminal  main | \"实现项目选择的目录浏览器\" | Opus 5 | ctx:61%
▶▶ bypass permissions on (shift+tab to cycle)
";

    /// 同一台机器上，同一个 agent **正在干活**。
    const CLAUDE_WORKING: &str = "\
● 我来查一下这个。

✳ Brewing… (5s · ↓ 1.2k tokens · esc to interrupt)
❯
▶▶ bypass permissions on (shift+tab to cycle)
";

    /// claude 系的 profile 全都带 `--dangerously-skip-permissions` 起 agent，
    /// 于是它们用自己的启动参数保证了自己的 `idle_pattern` 永远不出现：
    /// 会话明明停在提示符上等人，格子标题却一直写着「干活中」。
    ///
    /// 这条测试钉的是结论，不是某一条正则：不管 profile 用什么 pattern，
    /// 「等人的屏幕」不许判成 Working。
    #[test]
    fn a_claude_family_session_waiting_at_the_prompt_is_idle() {
        for name in ["claude", "deepseek", "glm", "kimi", "qwen-api"] {
            let p = crate::profile::Profile::builtin(name).unwrap();
            let state = classify(
                CLAUDE_WAITING_FOR_YOU,
                p.error_regex().unwrap().as_ref(),
                p.ask_regex().unwrap().as_ref(),
                p.busy_regex().unwrap().as_ref(),
                p.idle_regex().unwrap().as_ref(),
            );
            assert_eq!(
                state,
                Some(SessionState::Idle),
                "{name}：停在提示符等人的屏幕被判成了 {state:?}"
            );
        }
    }

    /// 上一条的守门人。少了它，把 pattern 全删光也能让上一条变绿——
    /// 那是把「永远说干活中」换成「永远说空闲」，一样错。
    #[test]
    fn a_claude_family_session_mid_turn_is_working() {
        for name in ["claude", "deepseek", "glm", "kimi", "qwen-api"] {
            let p = crate::profile::Profile::builtin(name).unwrap();
            let state = classify(
                CLAUDE_WORKING,
                p.error_regex().unwrap().as_ref(),
                p.ask_regex().unwrap().as_ref(),
                p.busy_regex().unwrap().as_ref(),
                p.idle_regex().unwrap().as_ref(),
            );
            assert_eq!(
                state,
                Some(SessionState::Working),
                "{name}：正在干活的屏幕被判成了 {state:?}"
            );
        }
    }

    /// Claude 启动时的「信任这个文件夹吗」弹框。逐行抄自 2026-11-19 本机
    /// 11 个真实会话（全是这一屏），每行前导一个空格是原样——`❯ No, exit`
    /// 前面那个空格正是 `idle_pattern` 的 `^❯` 匹不上它的原因。
    const CLAUDE_TRUST_DIALOG: &str = "\
────────────────────────────────────────────────────────────────────────
 Accessing workspace:
 /Users/lei/Documents/work/dc/dcd-comfy
 Quick safety check: Is this a project you created or one you trust? (Like your own code, a well-known open source
 project, or work from your team). If not, take a moment to review what's in this folder first.
 Claude Code'll be able to read, edit, and execute files here.
 Security guide
 ❯ No, exit
   Yes, I trust this folder
 Enter to confirm · Esc to cancel
";

    /// Claude 问你选一项的框（AskUserQuestion）。最后四行抄自 2026-11 一次
    /// dco 截图（`Chat about this` 那一项和最后一行原样），上面的问题和前几项
    /// 是补的——判定只看最后一行。
    const CLAUDE_SELECT_DIALOG: &str = "\
 要先做哪一项？
 ❯ 1. 七队分解
   2. 球队页文案
   3. 发到 issue
   4. Type something.
────────────────────────────────────────────────────────────────────────
   5. Chat about this

 Enter to select · ↑/↓ to navigate · Esc to cancel
";

    /// 同一类框的另一种底栏：2026-11-26 `dct ps` 在 dc-nba 会话上抓到的最后
    /// 一行（`activity` 就是整屏最后一行）。上面几行是补的。
    const CLAUDE_SELECT_GO_BACK: &str = "\
 ❯ 1. 做第 1、2 项
   2. 做第 6 项
 Enter to select · Esc to go back
";

    /// 首次启动选配色的框。选项和最后一行抄自 2026-12-26 本机用空配置起的
    /// claude 2.1.358；中间那段代码预览省掉了——判定只看最后一行。
    const CLAUDE_THEME_PICKER: &str = "\
 Choose the text style that looks best with your terminal
 To change this later, run /theme

 ❯ ✔ Auto (match terminal)
   Dark mode
   Light mode

 ↑/↓ to navigate · enter to continue · ctrl+t to disable highlighting
";

    fn classify_with(name: &str, text: &str) -> Option<SessionState> {
        let p = crate::profile::Profile::builtin(name).unwrap();
        classify(
            text,
            p.error_regex().unwrap().as_ref(),
            p.ask_regex().unwrap().as_ref(),
            p.busy_regex().unwrap().as_ref(),
            p.idle_regex().unwrap().as_ref(),
        )
    }

    /// 停在弹框上等人的会话以前一直被报成「干活中」：两条标记都不在屏幕上，
    /// `classify` 不表态，状态停在建会话时的 Working。
    #[test]
    fn a_claude_family_trust_dialog_is_asking() {
        for name in ["claude", "deepseek", "glm", "kimi", "qwen-api"] {
            assert_eq!(
                classify_with(name, CLAUDE_TRUST_DIALOG),
                Some(SessionState::Asking),
                "{name}：停在信任弹框上的会话不是在干活，是在等人"
            );
        }
    }

    /// 新版的底栏改成了小写（2027-01-01，claude 2.1.358 实拍）。两种都认，
    /// 锚在最后一行的规矩不变。
    #[test]
    fn the_lower_case_trust_dialog_is_asking_too() {
        let now = CLAUDE_TRUST_DIALOG
            .replace("Enter to confirm · Esc to cancel", "enter to confirm · esc to cancel");
        assert_ne!(now, CLAUDE_TRUST_DIALOG);
        for name in ["claude", "deepseek", "glm", "kimi", "qwen-api"] {
            assert_eq!(classify_with(name, &now), Some(SessionState::Asking), "{name}");
        }
        let quoted = format!(" enter to confirm · esc to cancel\n{CLAUDE_WAITING_FOR_YOU}");
        assert_eq!(classify_with("claude", &quoted), Some(SessionState::Idle));
    }

    /// agent 的回答里引用了弹框那句话（比如它在讲这个功能），屏幕底下是正常的
    /// 空闲提示符——不能判成等人。这就是 `ask_pattern` 要整行锚定的原因。
    #[test]
    fn quoting_the_dialog_footer_inside_prose_is_not_asking() {
        let text =
            format!("● 最后一行写着 `Enter to confirm · Esc to cancel`。\n{CLAUDE_WAITING_FOR_YOU}");
        assert_eq!(classify_with("claude", &text), Some(SessionState::Idle));
    }

    /// 同上，但那句话**独占一行**——agent 在代码块里引用它、或者把本仓库的
    /// spec / 这个测试文件显示在屏幕上。真弹框里这句是整屏最后一行非空行；
    /// 活着的会话里，引用下面一定还压着输入框和底栏。
    #[test]
    fn the_dialog_footer_alone_on_a_line_above_a_live_prompt_is_not_asking() {
        let quoted = "```\n Enter to confirm · Esc to cancel\n```\n";
        assert_eq!(
            classify_with("claude", &format!("{quoted}{CLAUDE_WAITING_FOR_YOU}")),
            Some(SessionState::Idle)
        );
        assert_eq!(
            classify_with("claude", &format!("{quoted}{CLAUDE_WORKING}")),
            Some(SessionState::Working)
        );
    }

    /// 「选一项」的框也是在等你：两种底栏都认，claude 系五个 profile 都认。
    #[test]
    fn a_claude_family_select_dialog_is_asking() {
        for name in ["claude", "deepseek", "glm", "kimi", "qwen-api"] {
            for screen in [CLAUDE_SELECT_DIALOG, CLAUDE_SELECT_GO_BACK] {
                assert_eq!(
                    classify_with(name, screen),
                    Some(SessionState::Asking),
                    "{name}：停在选择框上的会话是在等人：{screen:?}"
                );
            }
        }
    }

    /// 选配色的框也是在等你。后半句（`ctrl+t …`）不一定有，两种都认。
    #[test]
    fn a_claude_family_theme_picker_is_asking() {
        let short = CLAUDE_THEME_PICKER.replace(" · ctrl+t to disable highlighting", "");
        assert_ne!(short, CLAUDE_THEME_PICKER);
        for name in ["claude", "deepseek", "glm", "kimi", "qwen-api"] {
            for screen in [CLAUDE_THEME_PICKER, short.as_str()] {
                assert_eq!(
                    classify_with(name, screen),
                    Some(SessionState::Asking),
                    "{name}：停在选配色框上的会话是在等人：{screen:?}"
                );
            }
        }
    }

    /// 选择框的底栏被 agent 引用（独占一行也一样），下面压着活的输入框：不是等人。
    #[test]
    fn the_select_footer_quoted_above_a_live_prompt_is_not_asking() {
        for footer in [
            "Enter to select · ↑/↓ to navigate · Esc to cancel",
            "Enter to select · Esc to go back",
            "↑/↓ to navigate · enter to continue · ctrl+t to disable highlighting",
        ] {
            let quoted = format!("● 底栏写着：\n {footer}\n");
            assert_eq!(
                classify_with("claude", &format!("{quoted}{CLAUDE_WAITING_FOR_YOU}")),
                Some(SessionState::Idle),
                "{footer}"
            );
        }
    }

    /// 真弹框底下还可能有几行空白（屏幕没铺满）——仍然是等人。
    #[test]
    fn the_trust_dialog_with_blank_rows_below_is_still_asking() {
        let text = format!("{CLAUDE_TRUST_DIALOG}\n   \n\n");
        assert_eq!(classify_with("claude", &text), Some(SessionState::Asking));
    }

    #[test]
    fn an_error_beats_a_dialog() {
        let text = format!("API Error: 529 overloaded\n{CLAUDE_TRUST_DIALOG}");
        assert_eq!(classify_with("claude", &text), Some(SessionState::Failed));
    }

    #[test]
    fn a_dialog_beats_the_busy_marker() {
        let ask = regex::Regex::new("ASK").unwrap();
        let busy = regex::Regex::new("BUSY").unwrap();
        let idle = regex::Regex::new("IDLE").unwrap();
        assert_eq!(
            classify("BUSY\nASK", None, Some(&ask), Some(&busy), Some(&idle)),
            Some(SessionState::Asking)
        );
    }

    /// 同一台机器上，同一个 agent **卡死了**。
    ///
    /// 逐字抄自一次真实故障的截屏：那个会话的 API 流在收到 8k token 之后
    /// 半途断了——对端不再发字节，也没关连接，claude 阻塞在那个读上，
    /// CPU 0%、六秒零读写、界面一帧都不再画。
    ///
    /// 要点全在**没有什么**上：没有 `esc to interrupt`（连转圈那一行都
    /// 丢了它的后半句），没有输入框那一行，没有底栏。屏幕上剩下的只是
    /// 冻住的那一刻的对话正文。
    const CLAUDE_WEDGED: &str = "\
● node --check 通过（eslint 没装，devDependencies 里只有 vscode，我

  Ran 3 shell commands

● 一处隐患：clearTimeout(giveUp) 在 giveUp 声明之前的闭包里（实际

● Running 1 shell command…
  └ $ cd \"C:/Users/gaole/Documents/work/dc/dc-grails-vs\" && py

✳ Perambulating… (1m 55s · ↓ 8.0k tokens)

  连片段级的补全都没有：snippets/grails-snippets.json 里那 3 个（

  ---
";

    /// **卡死的会话不许被报成「在等你输入」。**
    ///
    /// 这是这条修复的全部理由。原来的判定是「`busy_pattern` 匹不上就是
    /// 空闲」——那个推断只在 agent 的界面还活着的时候成立，而它卡死的
    /// 时候，那行忙碌标记是因为**相反的原因**消失的。于是看板对着一个
    /// 一动不动的会话说「它在等你输入」，是所有答案里最误导的那一个：
    /// 用户会去敲字，而那边没有任何东西在读。
    ///
    /// 断言写成「不是 Idle」而不是「等于某个具体状态」：这条要钉死的是
    /// **不许撒这个谎**，至于是保持原状态（`None`）还是将来多一档
    /// 「没反应了」，那是上层的事，改了不该惊动这条。
    #[test]
    fn a_wedged_claude_is_never_reported_as_waiting_for_you() {
        for name in ["claude", "deepseek", "glm", "kimi", "qwen-api"] {
            let p = crate::profile::Profile::builtin(name).unwrap();
            let state = classify(
                CLAUDE_WEDGED,
                p.error_regex().unwrap().as_ref(),
                p.ask_regex().unwrap().as_ref(),
                p.busy_regex().unwrap().as_ref(),
                p.idle_regex().unwrap().as_ref(),
            );
            assert_ne!(
                state,
                Some(SessionState::Idle),
                "{name}：卡死的屏幕被报成了「空闲」——看板会告诉用户去敲字，而那边没人在读"
            );
            assert_eq!(
                state, None,
                "{name}：两条标记都不在屏幕上，就该不表态、保持原状态"
            );
        }
    }

    /// 上一条要成立，claude 系的 profile 就必须**两条 pattern 都声明**——
    /// 只有一条的时候 `classify` 分不清「不忙」和「说不清」，只能沿用
    /// 旧推断。谁把 `idle_pattern` 删了，这条先红。
    ///
    /// 不查具体正则长什么样（那是 profile 自己的事，claude 换了皮就得改），
    /// 只查「两条都在」这个前提还在不在。
    #[test]
    fn the_claude_family_declares_both_markers_not_just_the_busy_one() {
        for name in ["claude", "deepseek", "glm", "kimi", "qwen-api"] {
            let p = crate::profile::Profile::builtin(name).unwrap();
            assert!(
                p.busy_regex().unwrap().is_some() && p.idle_regex().unwrap().is_some(),
                "{name}：少了任何一条，卡死的会话就会重新被报成「空闲」"
            );
        }
    }

    /// `classify` 的分支表，四种组合一次说清。
    ///
    /// **只声明一条的 profile 行为一个字都没变**是这次改动的承诺：用户
    /// 自己写的 profile、以及 codex（它的 TUI 没实测过，按仓库的规矩不许
    /// 瞎填空闲标记）都还只有一条 pattern，那时候我们没有第二个标记，
    /// 分不清「不忙」和「说不清」，只能沿用旧推断。这条把承诺钉住。
    #[test]
    fn only_a_profile_with_both_markers_can_say_i_dont_know() {
        let busy = regex::Regex::new("BUSY").unwrap();
        let idle = regex::Regex::new("READY").unwrap();
        let call = |text, b, i| classify(text, None, None, b, i);

        // 两条都有：这是唯一分得清「不忙」和「说不清」的组合
        let both = (Some(&busy), Some(&idle));
        assert_eq!(call("BUSY", both.0, both.1), Some(SessionState::Working));
        assert_eq!(call("READY", both.0, both.1), Some(SessionState::Idle));
        assert_eq!(
            call("什么都没有", both.0, both.1),
            None,
            "两条都没匹上就不表态"
        );
        assert_eq!(
            call("BUSY READY", both.0, both.1),
            Some(SessionState::Working),
            "两条同时在屏幕上时忙优先——干活时输入框也一直画着"
        );

        // 只有 busy：旧行为，不忙就当空闲
        assert_eq!(call("BUSY", Some(&busy), None), Some(SessionState::Working));
        assert_eq!(
            call("什么都没有", Some(&busy), None),
            Some(SessionState::Idle),
            "只有一条标记时没得选，只能沿用旧推断"
        );

        // 只有 idle：旧行为，不闲就当在干活
        assert_eq!(call("READY", None, Some(&idle)), Some(SessionState::Idle));
        assert_eq!(
            call("什么都没有", None, Some(&idle)),
            Some(SessionState::Working)
        );

        // 一条都没有：本来就说明不了任何事
        assert_eq!(call("随便什么", None, None), None);
    }

    /// 等第一次快照落地。
    ///
    /// 它现在是后台拍的（见
    /// `creating_a_session_is_not_held_up_by_the_first_checkpoint`），
    /// 所以任何要测 `undo`/`diff` 的用例都得先等这个**前提**到位——
    /// 等的不是被测行为本身。`diff` 是只读的，拿它当就绪信号最省事。
    fn wait_for_first_checkpoint(m: &SessionManager, id: u32) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while m.diff(id).is_err() {
            assert!(Instant::now() < deadline, "第一次快照一直没拍好");
            sleep(Duration::from_millis(20));
        }
    }

    fn init_repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path();
        let run = |args: &[&str]| {
            Command::new("git")
                .args(args)
                .current_dir(p)
                .output()
                .unwrap();
        };
        run(&["init", "-q"]);
        run(&["config", "user.email", "t@example.com"]);
        run(&["config", "user.name", "t"]);
        fs::write(p.join("a.txt"), "hello\n").unwrap();
        run(&["add", "-A"]);
        run(&["commit", "-q", "-m", "init"]);
        dir
    }

    /// 大多数测试不关心密钥，只是要满足 `create()` 新增的形参。
    fn empty_secrets() -> Option<&'static str> {
        None
    }

    /// 测试专用：查一个会话此刻的状态。跟 `screen_text_for_test` 一样，
    /// 省得每条断言都重新拼一遍 `list().iter().find(...)`。
    fn state_of(mgr: &SessionManager, id: u32) -> SessionState {
        mgr.list().into_iter().find(|s| s.id == id).unwrap().state
    }

    /// 会话停了就从名册上消失（不留墓碑），「停了」在名册上的样子就是「没了」。
    fn is_gone(mgr: &SessionManager, id: u32) -> bool {
        !mgr.list().iter().any(|s| s.id == id)
    }

    /// 名册上没了，问到它时报的是「已结束、怎么结束的」，不是「没有这个会话」。
    fn ended_as(mgr: &SessionManager, id: u32) -> Option<EndedHow> {
        let err = mgr.screen(id).err()?;
        match err.downcast::<crate::proto::CodedError>().ok()?.0 {
            ErrorCode::SessionEnded { id: got, how } if got == id => Some(how),
            _ => None,
        }
    }

    // 用 cat 冒充 agent：能收输入、不会自己退出
    fn fake_agent() -> Profile {
        Profile {
            ready_pattern: None,
            login_check: vec![],
            name: "fake".into(),
            command: vec![crate::sys::testing::tool("cat")],
            is_agent: true,
            idle_pattern: Some("READY".into()),
            busy_pattern: None,
            error_pattern: None,
            ask_pattern: None,
            activity_noise: Vec::new(),
            env: Default::default(),
            secret: None,
            install: None,
            login: None,
            headless: None,
            api: None,
            label: Default::default(),
            note: Default::default(),
            resume_args: Default::default(),
            session_id_args: Default::default(),
            resume_id_args: Default::default(),
            conversation_file: Default::default(),
            conversation_file_key: Default::default(),
            note_args: Default::default(),
            quota: None,
            pairable: false,
            backend_only: false,
        }
    }

    /// 现场：Windows 上按 1 开 Claude，底栏红字「这个会话没法安全撤销」；
    /// 按 9 开命令行，会话生死簿里两秒之后就是 `why=vanished`。两个症状，
    /// 一个原因——传进来的目录是 `std::fs::canonicalize` 的产物，带着
    /// `\\?\` 前缀，而 git 建不了那个前缀下的索引锁，cmd.exe 干脆说
    /// 「UNC paths are not supported」然后落到 Windows 目录里去。
    ///
    /// 上游已经不产生这个形状了（`ui::view::canon`、`projects::key_of`），
    /// 但**存下来的老状态还带着它**，恢复会话时会原样读回来。所以
    /// `create_inner` 在把路径交给 git 和 pty 之前还要再拦一次，这条测试
    /// 钉的就是那一拦。
    ///
    /// 用 `is_agent = true` 的 profile：只有它才会走检查点，也就是当时
    /// 第一个失败的地方。
    #[test]
    #[cfg(windows)]
    fn a_session_starts_even_when_the_dir_comes_back_with_a_verbatim_prefix() {
        let repo = init_repo();
        let verbatim = std::fs::canonicalize(repo.path()).unwrap();
        assert!(
            verbatim.to_string_lossy().starts_with(r"\\?\"),
            "前提：标准库在 Windows 上就是这么给的"
        );

        let m = SessionManager::new();
        m.register_profile(fake_agent());
        let id = m
            .create(&verbatim, "fake", empty_secrets(), &[])
            .expect("带前缀的路径也要能开起来——这正是当初失败的那一步");

        // 真的活着，而不是「建出来了但两秒后自己没了」
        std::thread::sleep(std::time::Duration::from_millis(300));
        m.tick();
        assert_ne!(
            state_of(&m, id),
            SessionState::Stopped,
            "会话不能起来就没——那说明 pty 的 cwd 还是没落对"
        );

        // 会话记下来的目录也不该再带前缀，否则下一轮又会把它写回状态文件
        let dir = m.list().into_iter().find(|s| s.id == id).unwrap().dir;
        assert!(!dir.starts_with(r"\\?\"), "会话记下的目录还带着前缀：{dir}");
    }

    // 冒充一个会报错的 agent：跟 fake_agent 一样是常驻进程（先 echo BOOM 再
    // sleep），不然一次性输出完就退出，state 会被 tick() 判成 Stopped，
    // 抢在 Failed 前面。
    fn failing_agent() -> Profile {
        Profile {
            ready_pattern: None,
            login_check: vec![],
            name: "failing".into(),
            command: crate::sys::testing::sh_c("echo BOOM; sleep 5"),
            is_agent: true,
            idle_pattern: None,
            busy_pattern: None,
            error_pattern: Some("BOOM".into()),
            ask_pattern: None,
            activity_noise: Vec::new(),
            env: Default::default(),
            secret: None,
            install: None,
            login: None,
            headless: None,
            api: None,
            label: Default::default(),
            note: Default::default(),
            resume_args: Default::default(),
            session_id_args: Default::default(),
            resume_id_args: Default::default(),
            conversation_file: Default::default(),
            conversation_file_key: Default::default(),
            note_args: Default::default(),
            quota: None,
            pairable: false,
            backend_only: false,
        }
    }

    // `fake_agent`（cat）的 idle_pattern 靠**回显用户敲的字**去命中——那对
    // `tick_marks_idle_when_pattern_matches` 这种直接打 "READY" 的测试没问题，
    // 但起名测试要送的是真实的第一句话（"修一下登录白屏"），screen 上永远不会
    // 出现 "READY"，Working → Idle 这一跳就永远不会发生，`request_name` 也就
    // 永远不会被触发到。所以起名测试需要一个不看输入内容、自己按时间线走到
    // Idle 的假 agent：开局先是 Working（`send_input` 直接置位），过一小会儿
    // 自己吐 "READY"，跟用户敲了什么无关。
    fn finishing_agent() -> Profile {
        Profile {
            ready_pattern: None,
            login_check: vec![],
            name: "finishing".into(),
            command: crate::sys::testing::sh_c("sleep 0.2; echo READY; sleep 30"),
            is_agent: true,
            idle_pattern: Some("READY".into()),
            busy_pattern: None,
            error_pattern: None,
            ask_pattern: None,
            activity_noise: Vec::new(),
            env: Default::default(),
            secret: None,
            install: None,
            login: None,
            headless: None,
            api: None,
            label: Default::default(),
            note: Default::default(),
            resume_args: Default::default(),
            session_id_args: Default::default(),
            resume_id_args: Default::default(),
            conversation_file: Default::default(),
            conversation_file_key: Default::default(),
            note_args: Default::default(),
            quota: None,
            pairable: false,
            backend_only: false,
        }
    }

    // 只声明 `busy_pattern`（比如「esc to interrupt」）的那种形状：codex 现在
    // 就是这样（它的 TUI 没实测过，按仓库的规矩不许瞎填空闲标记），用户自己
    // 写的 profile 也多半是。`classify()` 在只有这一条时，busy 串**不在**屏幕
    // 上就判 Idle：刚创建、还停在启动画面上的会话，第一个 tick 就是这个读法。
    //
    // claude 系已经两条都声明了，走的是「两条都匹不上就不表态」那条路
    // （见 `classify` 的文档）——所以这个 fixture 现在钉的是**老形状**，
    // 而老形状还真实存在，那道 `!first_input.is_empty()` 的门就还得留着。
    fn busy_only_agent() -> Profile {
        Profile {
            ready_pattern: None,
            login_check: vec![],
            name: "busy-only".into(),
            command: vec![crate::sys::testing::tool("cat")],
            is_agent: true,
            idle_pattern: None,
            busy_pattern: Some("esc to interrupt".into()),
            error_pattern: None,
            ask_pattern: None,
            activity_noise: Vec::new(),
            env: Default::default(),
            secret: None,
            install: None,
            login: None,
            headless: None,
            api: None,
            label: Default::default(),
            note: Default::default(),
            resume_args: Default::default(),
            session_id_args: Default::default(),
            resume_id_args: Default::default(),
            conversation_file: Default::default(),
            conversation_file_key: Default::default(),
            note_args: Default::default(),
            quota: None,
            pairable: false,
            backend_only: false,
        }
    }

    #[test]
    fn the_explain_prompt_carries_the_tail_of_the_screen() {
        let long = "x".repeat(5000) + "API Error: Connection closed mid-response.";
        let p = explain_prompt(&long);
        assert!(p.user.contains("API Error"), "错误在末尾，必须送到");
        assert!(p.user.chars().count() < 2500, "整屏太长，要截尾");
        assert!(p.system.contains("中文"), "用户默认中文");
    }

    #[test]
    fn the_explain_prompt_asks_for_plain_language() {
        let p = explain_prompt("API Error: Connection closed mid-response.");
        // 目标用户零编程经验：不要栈追踪、不要术语。
        assert!(p.system.contains("不要"), "要明确禁止术语/栈追踪");
        assert!(p.max_tokens <= 200, "一句话就够，别让它写小作文");
    }

    /// 逐键送和整段送必须封存出同一句话 —— 会话视图是一个键一次
    /// `Input`，九宫格 `i` 是整段 + 一次空 `Input`。
    #[test]
    fn both_input_paths_seal_the_same_first_line() {
        let mut a = (String::new(), false);
        for k in ["h", "i", "\r"] {
            collect_first_input(&mut a.0, &mut a.1, k);
        }

        let mut b = (String::new(), false);
        collect_first_input(&mut b.0, &mut b.1, "hi");
        collect_first_input(&mut b.0, &mut b.1, "");

        assert_eq!(a.0, "hi");
        assert_eq!(b.0, "hi");
        assert!(a.1 && b.1, "两条路都要封存");
    }

    /// 封存之后再送字，第一句不再变 —— 它是「第一句」，不是「最近一句」。
    #[test]
    fn sealed_first_input_never_changes_again() {
        let mut buf = String::new();
        let mut sealed = false;
        collect_first_input(&mut buf, &mut sealed, "hi");
        collect_first_input(&mut buf, &mut sealed, "");
        collect_first_input(&mut buf, &mut sealed, "and more");
        assert_eq!(buf, "hi");
    }

    /// 粘一大段需求进来：只留前 200 个字符，剩下的不进内存。
    #[test]
    fn a_pasted_wall_of_text_is_capped() {
        let mut buf = String::new();
        let mut sealed = false;
        collect_first_input(&mut buf, &mut sealed, &"x".repeat(300));
        assert_eq!(buf.chars().count(), FIRST_INPUT_MAX);
        assert!(!sealed, "没按回车就不算封存");
    }

    /// 一次送进来的字里就带着回车（粘贴多行）：回车之前的算第一句，
    /// 回车本身封存。
    #[test]
    fn a_newline_inside_one_chunk_seals_at_the_newline() {
        let mut buf = String::new();
        let mut sealed = false;
        collect_first_input(&mut buf, &mut sealed, "fix login\nand also");
        assert_eq!(buf, "fix login");
        assert!(sealed);
    }

    /// 粘贴的中文句子后面跟一个换行：`find` 拿到的是字节下标，多字节字符的
    /// 字节永远不会跟 ASCII 的 `\n` 撞在一起，切在这里不会崩在字符中间。
    #[test]
    fn a_multibyte_utf8_sentence_before_the_newline_does_not_panic() {
        let mut buf = String::new();
        let mut sealed = false;
        collect_first_input(&mut buf, &mut sealed, "修复登录问题\n还有别的");
        assert_eq!(buf, "修复登录问题");
        assert!(sealed);
    }

    /// 附着视图是逐键转发（`ui/attach.rs` 每按一次键就一次 `send_input`），
    /// 真实 Backspace 键发的字节是 `\x7f`，不是删除键。改错字产出的字节流
    /// 是「打错的字 + 退格 + 改对的字」，记下来的 `first_input` 必须是用户
    /// 最终想说的那句话，不是这串字节的字面重放——这是 fix-1-brief 明确
    /// 要求的退格语义，也是本条修复要过的第一道测试。
    #[test]
    fn collect_first_input_applies_backspace_as_the_user_intended() {
        let mut buf = String::new();
        let mut sealed = false;
        collect_first_input(&mut buf, &mut sealed, "fix teh\x7f\x7f\x7fthe");
        assert_eq!(buf, "fix the");
    }

    /// 逐键转发场景下，退格弹的是**上一次调用**追加进 `buf` 的字符，
    /// 不是同一次调用里的字符——附着视图一个键一次 `send_input`，退格
    /// 键单独送过来的时候，`buf` 里除了它自己什么都没有，弹出必须能
    /// 够到 `buf` 本身，跨调用生效。
    #[test]
    fn collect_first_input_backspace_reaches_across_calls() {
        let mut buf = String::new();
        let mut sealed = false;
        for k in [
            "f", "i", "x", " ", "t", "e", "h", "\x7f", "\x7f", "\x7f", "t", "h", "e",
        ] {
            collect_first_input(&mut buf, &mut sealed, k);
        }
        assert_eq!(buf, "fix the");
    }

    /// README 表里那几种附着视图会原样转发的转义序列——上下左右、Esc、
    /// Ctrl+字母：它们是控制信号，不是文字，一个都不该进 `first_input`。
    /// 这条直接照抄 fix-1-brief 的按键表，覆盖「打字前先按了上箭头调
    /// 历史」这种真实会发生的场景。
    #[test]
    fn collect_first_input_drops_escape_sequences_and_control_codes() {
        let mut buf = String::new();
        let mut sealed = false;
        for k in ["\x1b[A", "\x1b[D", "\x1b", "\x01", "\x1a", "hi"] {
            collect_first_input(&mut buf, &mut sealed, k);
        }
        assert_eq!(buf, "hi");
    }

    /// 第一个键就是退格：没有上一个字符可弹，不能 panic，也不能把
    /// 后面正常敲的字弄丢。
    #[test]
    fn collect_first_input_backspace_on_an_empty_buffer_does_nothing_bad() {
        let mut buf = String::new();
        let mut sealed = false;
        collect_first_input(&mut buf, &mut sealed, "\x7f\x7fhi");
        assert_eq!(buf, "hi");
    }

    /// 模型多半会回一句带标点、带引号的话，不会老老实实只给名字。
    /// 洗不干净的话，格子标题上会出现「「修登录白屏」。」这种东西。
    #[test]
    fn clean_name_strips_quotes_punctuation_and_extra_lines() {
        assert_eq!(clean_name("「修登录白屏」。"), "修登录白屏");
        assert_eq!(clean_name("\"fix login blank\""), "fix login blank");
        assert_eq!(clean_name("修登录白屏\n（这个会话在修登录）"), "修登录白屏");
        assert_eq!(clean_name("  修登录白屏  "), "修登录白屏");
    }

    /// 洗完是空的就当模型没答上来，调用方走兜底。
    #[test]
    fn clean_name_returns_empty_when_there_is_nothing_left() {
        assert_eq!(clean_name(""), "");
        assert_eq!(clean_name("   \n  "), "");
        assert_eq!(clean_name("。。。"), "");
    }

    /// 模型不听话给了一长串：按字符数封顶，别让它撑爆标题。
    #[test]
    fn clean_name_caps_a_runaway_answer() {
        let long = "修".repeat(100);
        assert_eq!(clean_name(&long).chars().count(), NAME_MAX_CHARS);
    }

    /// 引号叠标点（引号包住整句、句末再补句号）必须在同一次 trim 里一起
    /// 剥掉，分两轮剥（先剥引号、再剥标点）会在两者交替出现时半途而废，
    /// 剥出「修登录白屏」这种带着里层引号的残留。这是 Step 3 最初实现的
    /// 真实 bug，被这条断言直接抓住，所以单独钉一下这个场景。
    #[test]
    fn clean_name_strips_a_quote_stacked_with_trailing_punctuation() {
        assert_eq!(clean_name("「修登录白屏」。"), "修登录白屏");
    }

    /// 名字中间原本就带引号（不在首尾）：trim 只从两端往里剥，中间的
    /// 引号不是「多余包装」，不该被当成噪音铲掉。
    #[test]
    fn clean_name_keeps_a_quote_that_sits_in_the_middle() {
        assert_eq!(clean_name("修复 \"login\" 白屏"), "修复 \"login\" 白屏");
    }

    /// 开头的标点不是包装、是名字的一部分：这个工具的域里 `.NET`、`.env`
    /// 这种以句点开头的名字说得通，掐头去尾的剥法不能把它们当噪音铲掉。
    /// 这是把结尾用的字符集错误地套到开头去会踩中的回归。
    #[test]
    fn clean_name_keeps_a_leading_tail_punctuation_character() {
        assert_eq!(clean_name(".NET 迁移"), ".NET 迁移");
        assert_eq!(clean_name(".env 权限"), ".env 权限");
    }

    /// 恰好等于上限字符数的名字必须原样保留，不多不少——`chars().take(n)`
    /// 按字符切，不按字节，不会在多字节字符中间切出半个字来，也不会因为
    /// “大于等于”之类的边界写错而多切/少切一个字符。
    #[test]
    fn clean_name_keeps_a_name_exactly_at_the_cap_intact() {
        let exact = "修".repeat(NAME_MAX_CHARS);
        let cleaned = clean_name(&exact);
        assert_eq!(cleaned, exact);
        assert_eq!(cleaned.chars().count(), NAME_MAX_CHARS);
    }

    /// `sanitize` 是 `request_name` 两处写入共用的最后一道过滤——README
    /// 表里那几种真实会被转发的转义序列，一个都不能留下来。这条覆盖
    /// 「非退格」的控制字符：方向键、Esc、Ctrl+字母。
    #[test]
    fn sanitize_strips_escape_sequences_and_ctrl_codes() {
        assert_eq!(sanitize("\x1b[A"), "");
        assert_eq!(sanitize("\x1b[D"), "");
        assert_eq!(sanitize("\x1b"), "");
        assert_eq!(sanitize("\x01"), ""); // Ctrl+a
        assert_eq!(sanitize("\x1a"), ""); // Ctrl+z
    }

    /// 退格（`\x7f`/`\x08`）按「弹出上一个字符」处理，不是简单丢弃——
    /// 这是 fix-1-brief 采纳的读法，记下来的文本要跟用户真正想打的话
    /// 一致。
    #[test]
    fn sanitize_pops_the_previous_character_on_backspace() {
        assert_eq!(sanitize("fix teh\x7f\x7f\x7fthe"), "fix the");
        assert_eq!(sanitize("a\x08b"), "b"); // 老式退格同样按弹出处理
    }

    /// 第一个字符就是退格：没有上一个字符可弹，不能 panic，后面的正常
    /// 字符照常保留。
    #[test]
    fn sanitize_backspace_on_an_empty_buffer_does_nothing() {
        assert_eq!(sanitize("\x7fhi"), "hi");
    }

    /// 没有控制字符的普通文本（含中文）原样穿过，`sanitize` 不该动它。
    #[test]
    fn sanitize_keeps_ordinary_text_untouched() {
        assert_eq!(sanitize("fix login bug"), "fix login bug");
        assert_eq!(sanitize("修复登录问题"), "修复登录问题");
    }

    /// `fallback_name` 是 `name_slot` 落地前的最后一道关卡，**不能假设
    /// `first_input` 已经干净**——正常路径下它确实已经被 `append_capped`
    /// 洗过一轮，但这条测试故意绕开那条路径，直接构造一个「万一没洗
    /// 干净」的输入，钉死这道关卡自己也会挡，不是单纯依赖上游。这也是
    /// 唯一能把 `request_name` 里 `sanitize(&fallback)` 这一步单独测出来
    /// 的地方：走完整的 `SessionManager` 全流程时，`first_input` 在到
    /// 这里之前早就是干净的，那条调用会被测试悄悄放过。
    #[test]
    fn fallback_name_strips_control_bytes_even_if_first_input_somehow_carries_them() {
        assert_eq!(
            fallback_name("fix\x1b[A the bug"),
            Some("fix the bug".to_string())
        );
    }

    /// 只有空白：洗完/去空白之后什么都不剩，必须是 `None`，不是
    /// `Some("")`——两者在 `list()` 里看起来一样（都读成空串），但只有
    /// `None` 才能让 `request_name` 的「只起一次」门槛重新打开。
    #[test]
    fn fallback_name_is_none_for_whitespace_only_input() {
        assert_eq!(fallback_name(" "), None);
        assert_eq!(fallback_name("   "), None);
        assert_eq!(fallback_name(""), None);
    }

    /// 普通情况：截到上限、去掉首尾空白。
    #[test]
    fn fallback_name_caps_and_trims() {
        assert_eq!(fallback_name("  hi  "), Some("hi".to_string()));
        let long = "x".repeat(NAME_MAX_CHARS + 10);
        assert_eq!(
            fallback_name(&long).unwrap().chars().count(),
            NAME_MAX_CHARS
        );
    }

    /// `model_name` 要把 `clean_name`（剥引号/标点）和 `sanitize`（洗
    /// 控制字符/转义序列）串起来——`clean_name` 自己不管控制字符（见它
    /// 的文档），漏了这一步，被操纵过的屏幕内容诱导模型吐回来的控制
    /// 字符就会原样进 `name_slot`。
    #[test]
    fn model_name_strips_control_bytes_after_clean_name() {
        assert_eq!(
            model_name("「修\x1b登录\x7f白屏」。"),
            Some("修登白屏".to_string())
        );
    }

    /// 模型答案洗完是空的（比如整句就是标点和控制字符）：`None`，不是
    /// 一个看不见的空字符串。
    #[test]
    fn model_name_is_none_when_nothing_survives_the_wash() {
        assert_eq!(model_name("。。。"), None);
        assert_eq!(model_name("\x1b\x01"), None);
    }

    /// prompt 必须带上第一句输入和屏幕末尾两样，缺一样模型就只能猜。
    #[test]
    fn name_prompt_carries_both_the_first_line_and_the_screen() {
        let p = name_prompt("修一下登录白屏", "…… 正在改 auth.ts ……");
        assert!(p.user.contains("修一下登录白屏"));
        assert!(p.user.contains("auth.ts"));
        assert!(p.max_tokens <= 64, "起个名字不需要长回答");
    }

    struct FixedBackend(String);
    impl crate::llm::Backend for FixedBackend {
        fn complete(&self, _p: &crate::llm::Prompt) -> Result<String, crate::llm::LlmError> {
            Ok(self.0.clone())
        }
    }

    struct DeadBackend;
    impl crate::llm::Backend for DeadBackend {
        fn complete(&self, _p: &crate::llm::Prompt) -> Result<String, crate::llm::LlmError> {
            Err(crate::llm::LlmError::Unavailable)
        }
    }

    /// 跟 `FixedBackend` 一样答得出名字，多做一件事：`complete()` 被调用
    /// 的那一刻往 channel 里发一个信号。`complete_with_timeout`
    /// （`llm/mod.rs`）会在**它自己另开的一个线程**里同步调用
    /// `Backend::complete`，所以收到这个信号就是「`request_name` 真的
    /// 走到了模型这一步」唯一站得住脚的证据——不是靠猜多久之后 `tag`
    /// 应该变了没变。
    struct SignalingBackend {
        name: String,
        called: std::sync::mpsc::Sender<()>,
    }
    impl crate::llm::Backend for SignalingBackend {
        fn complete(&self, _p: &crate::llm::Prompt) -> Result<String, crate::llm::LlmError> {
            let _ = self.called.send(());
            Ok(self.name.clone())
        }
    }

    /// 起名的正路：干完一轮活，名字就出来了。
    #[test]
    fn a_session_gets_named_after_its_first_round_of_work() {
        let repo = init_repo();
        let m = SessionManager::new();
        m.register_profile(finishing_agent());
        m.set_backend(Some(Arc::new(FixedBackend("「修登录白屏」。".into()))));
        let id = m
            .create(repo.path(), "finishing", empty_secrets(), &[])
            .unwrap();

        m.send_input(id, "修一下登录白屏").unwrap();
        m.send_input(id, "").unwrap(); // 空字符串 = 回车，状态进 Working

        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            m.tick();
            let tag = m.list().iter().find(|s| s.id == id).unwrap().tag.clone();
            if tag == "修登录白屏" {
                break;
            }
            assert!(Instant::now() < deadline, "一直没起出名字，最后是 {tag:?}");
            sleep(Duration::from_millis(50));
        }
    }

    /// **钉死**：再干一轮，名字不变。这是「只起一次」唯一测得到的地方。
    #[test]
    fn a_name_is_pinned_and_never_asked_for_twice() {
        let repo = init_repo();
        let m = SessionManager::new();
        m.register_profile(finishing_agent());
        m.set_backend(Some(Arc::new(FixedBackend("第一个名字".into()))));
        let id = m
            .create(repo.path(), "finishing", empty_secrets(), &[])
            .unwrap();

        m.send_input(id, "干活").unwrap();
        m.send_input(id, "").unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            m.tick();
            if m.list().iter().find(|s| s.id == id).unwrap().tag == "第一个名字" {
                break;
            }
            assert!(Instant::now() < deadline, "第一次就没起出来");
            sleep(Duration::from_millis(50));
        }

        // 换一个会给别的答案的后端，再走一轮 Working → Idle
        m.set_backend(Some(Arc::new(FixedBackend("第二个名字".into()))));
        m.send_input(id, "再干一轮").unwrap();
        m.send_input(id, "").unwrap();
        for _ in 0..20 {
            m.tick();
            sleep(Duration::from_millis(50));
        }

        assert_eq!(
            m.list().iter().find(|s| s.id == id).unwrap().tag,
            "第一个名字",
            "名字是钉死的，第二轮不该重起"
        );
    }

    /// 模型答不上来（或者压根没配后端）时，名字停在第一句输入上，
    /// 不是空着。
    #[test]
    fn a_dead_model_leaves_the_first_line_as_the_name() {
        let repo = init_repo();
        let m = SessionManager::new();
        m.register_profile(finishing_agent());
        m.set_backend(Some(Arc::new(DeadBackend)));
        let id = m
            .create(repo.path(), "finishing", empty_secrets(), &[])
            .unwrap();

        m.send_input(id, "修一下登录白屏").unwrap();
        m.send_input(id, "").unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            m.tick();
            let tag = m.list().iter().find(|s| s.id == id).unwrap().tag.clone();
            if tag == "修一下登录白屏" {
                break;
            }
            assert!(Instant::now() < deadline, "兜底没生效，最后是 {tag:?}");
            sleep(Duration::from_millis(50));
        }
    }

    /// **钉死这个仓库真正会踩的坑**：只声明 `busy_pattern` 的 profile
    /// （codex，以及用户自己写的）在 `classify()` 里，busy 串**不在**
    /// 屏幕上就判 Idle——刚创建、还停在启动画面上的会话，第一个 tick
    /// 就是这个读法：`was == Working`（创建时因为有 pattern 而置的初始
    /// 状态）→ `next == Idle`（启动画面，还没人跟它说过话）。没有
    /// `!s.first_input.is_empty()` 这道判断，这一跳会被当成「干完一轮活」，
    /// 用空的 first_input 把名字永久钉成空串。
    #[test]
    fn a_freshly_created_busy_pattern_agent_is_not_named_off_its_splash_screen() {
        // 跟 `recovering_from_a_failure_after_real_input_still_does_not_count`
        // 同一个理由：名字跟着 prompt 里有没有真实的第一句话走，这样才能
        // 把「是哪一次触发定下了这个名字」测出来，不受线程调度影响。
        struct ByPrompt;
        impl crate::llm::Backend for ByPrompt {
            fn complete(&self, p: &crate::llm::Prompt) -> Result<String, crate::llm::LlmError> {
                if p.user.contains("修一下登录白屏") {
                    Ok("真实名字".into())
                } else {
                    Ok("启动画面误触发".into())
                }
            }
        }

        let repo = init_repo();
        let m = SessionManager::new();
        m.register_profile(busy_only_agent());
        m.set_backend(Some(Arc::new(ByPrompt)));
        let id = m
            .create(repo.path(), "busy-only", empty_secrets(), &[])
            .unwrap();

        // 没送过任何输入：`cat` 的屏幕是空的，busy 串自然不在上面，
        // `classify()` 一上来就会把这读成 Idle。多 tick 几轮，确认名字
        // 一直是空的，也没有被偷偷钉死（后面真正干活那一段会把「偷偷
        // 钉死」这件事测出来——钉死了的话，真名字永远出不来）。
        for _ in 0..5 {
            m.tick();
            assert_eq!(
                m.list().iter().find(|s| s.id == id).unwrap().tag,
                "",
                "没人跟它说过话，不该有名字"
            );
            sleep(Duration::from_millis(20));
        }

        // 现在才是真正干活：送真实输入，走一轮 Working → Idle。
        m.send_input(id, "修一下登录白屏").unwrap();
        m.send_input(id, "").unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            m.tick();
            let tag = m.list().iter().find(|s| s.id == id).unwrap().tag.clone();
            if tag == "真实名字" {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "真正干完一轮活之后应该起出真实名字，最后是 {tag:?}"
            );
            sleep(Duration::from_millis(50));
        }
    }

    /// **核心回归测试**（fix-1-brief）：附着视图逐键转发时，用户先按了
    /// 上箭头调历史，再打字、中途用退格改错字。这一串字节混进
    /// `first_input`，最终变成 `SessionInfo.tag`——那正是看板列表项、
    /// 九宫格标题、附着视图块标题渲染时读的字段，走的是 `Line` →
    /// `Span::render_ref` 那条不过滤控制字符的路（`ratatui` 只有
    /// `Buffer::set_stringn`/`Paragraph` 过滤，这几处都不走那两条）。
    /// 这条测试钉死：不管起名最后走的是兜底还是模型，落进 `tag` 的字符串
    /// 绝不含控制字符，从源头掐断这条到用户终端的注入路径，也钉死退格
    /// 的弹出语义——`"fix teh\x7f\x7f\x7fthe"` 最终应该读作 `"fix the"`，
    /// 是用户真正想说的话，不是按键序列的字面重放。
    #[test]
    fn a_tag_born_from_control_bytes_never_carries_them_into_the_render_path() {
        let repo = init_repo();
        let m = SessionManager::new();
        m.register_profile(finishing_agent());
        m.set_backend(Some(Arc::new(DeadBackend)));
        let id = m
            .create(repo.path(), "finishing", empty_secrets(), &[])
            .unwrap();

        for k in [
            "\x1b[A", "f", "i", "x", " ", "t", "e", "h", "\x7f", "\x7f", "\x7f", "t", "h", "e",
        ] {
            m.send_input(id, k).unwrap();
        }
        m.send_input(id, "").unwrap(); // 回车

        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            m.tick();
            let tag = m.list().iter().find(|s| s.id == id).unwrap().tag.clone();
            assert!(
                !tag.chars().any(|c| c.is_control()),
                "控制字符漏进了 tag：{tag:?}"
            );
            if tag == "fix the" {
                break;
            }
            assert!(Instant::now() < deadline, "兜底没生效，最后是 {tag:?}");
            sleep(Duration::from_millis(50));
        }
    }

    /// 同一道过滤也得覆盖模型那条路：屏幕内容可能来自仓库或网络，被
    /// 操纵过的屏幕可以诱导模型把控制字符原样吐回来，而 `clean_name`
    /// 只管引号和标点、不管控制字符（见它自己的文档）。这条测试直接让
    /// 模型答案里带上 Esc 和退格，钉死 `sanitize` 在 `request_name` 的
    /// 第二处写入（模型答案）也生效，不只是兜底那一处。
    #[test]
    fn the_model_named_path_is_sanitized_too() {
        let repo = init_repo();
        let m = SessionManager::new();
        m.register_profile(finishing_agent());
        m.set_backend(Some(Arc::new(FixedBackend("修\x1b登录\x7f白屏".into()))));
        let id = m
            .create(repo.path(), "finishing", empty_secrets(), &[])
            .unwrap();

        m.send_input(id, "修一下登录白屏").unwrap();
        m.send_input(id, "").unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            m.tick();
            let tag = m.list().iter().find(|s| s.id == id).unwrap().tag.clone();
            if tag == "修登白屏" {
                break;
            }
            assert!(
                !tag.chars().any(|c| c.is_control()),
                "模型答案里的控制字符没被洗掉：{tag:?}"
            );
            assert!(Instant::now() < deadline, "一直没起出名字，最后是 {tag:?}");
            sleep(Duration::from_millis(50));
        }
    }

    /// 只送空白（一个空格加回车）：洗完/去空白之后兜底是空的，`name_slot`
    /// 必须留 `None`，不能钉死一个看不见的空 tag——**但「问过没有」这件
    /// 事本身必须只成立一次**，不能因为 `name_slot` 还是 `None` 就被
    /// `tick()` 读成「还没问过」而反复重新触发。反复触发的代价是真实的：
    /// 每一轮 Working → Idle 都会再打一次模型（跟 `request_explanation`
    /// 的文档里要躲的是同一种坑——一个答不上来的会话能把额度烧光），
    /// 而且会有两个后台起名线程同时在飞——后触发的那次 `request_name`
    /// 会同步把 `name_slot` 写回 `None`，把前一个线程刚写进去的真名字
    /// 覆盖掉，一次丢失更新（`Session::name_attempted` 的文档记的是
    /// 同一件事）。
    ///
    /// 所以这条测试反过来验证：第一轮空白兜底问过之后，就算换一个真的
    /// 答得出名字的后端、再逼出一次 Working → Idle，也不该再起出
    /// 名字——`name_attempted` 得挡住第二次 `request_name`。
    #[test]
    fn whitespace_only_input_is_asked_about_exactly_once_not_forever() {
        let repo = init_repo();
        let m = SessionManager::new();
        // `fake_agent`（cat，只声明 idle_pattern）能按需要反复把 "READY"
        // 打上屏幕，从而反复触发状态判定——`finishing_agent` 的脚本打完
        // 一次 READY 就 `sleep 30` 不再吭声，逼不出第二次 Working → Idle。
        m.register_profile(fake_agent());
        m.set_backend(Some(Arc::new(DeadBackend)));
        let id = m.create(repo.path(), "fake", empty_secrets(), &[]).unwrap();

        // 第一句话只有空白——封存的 first_input 就是 " "。
        m.send_input(id, " ").unwrap();
        m.send_input(id, "").unwrap();

        // 手动把 "READY" 打上屏幕，触发第一次 Working → Idle。
        m.send_input(id, "READY").unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            m.tick();
            if state_of(&m, id) == SessionState::Idle {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "一直没进入 Idle，没法验证起名逻辑"
            );
            sleep(Duration::from_millis(50));
        }
        // 这一轮的兜底是空白，`request_name` 是在这次 tick 里同步写的
        // （见它自己的文档），所以状态一到 Idle 就已经有答案：`tag`
        // 应该还是看不见的空串。
        assert_eq!(
            m.list().iter().find(|s| s.id == id).unwrap().tag,
            "",
            "空白兜底不该产出一个看不见但非空的 tag"
        );

        // 换一个答得出名字、但会在被真正调用时发信号的后端，再逼一次
        // Working → Idle：`send_input` 的空串分支会无条件把状态同步置回
        // Working（不管屏幕内容），"READY" 还留在屏幕上，下一次 tick 就
        // 会再判一次 Idle。
        let (called_tx, called_rx) = std::sync::mpsc::channel();
        m.set_backend(Some(Arc::new(SignalingBackend {
            name: "真实名字".into(),
            called: called_tx,
        })));
        m.send_input(id, "").unwrap();

        // 触发（如果 `name_attempted` 没挡住的话）第二次 Working → Idle。
        // 这几次 `tick()` 全是同步调用——`request_name` 会不会被**触发**
        // 在 `tick()` 内部就已经决定好了，不需要真实时间流逝，用不着
        // sleep。
        for _ in 0..5 {
            m.tick();
        }

        // 用 channel 而不是「等一会儿再看 tag 变没变」判定：旧版本的这条
        // 测试是十次 `tick()` + 30ms sleep 各自断言 `tag == ""`，负载重的
        // 时候后台线程可能没能在这固定 ~300ms 的预算里落地，测试因为
        // 错误的原因侥幸通过——那正是这一整个分支被打回的病根（真正
        // 「判别力强」的测试要能稳定地红，不能只是偶尔红）。
        //
        // `recv_timeout` 反过来用：`complete()` 一旦真被调用，
        // `SignalingBackend` 会几乎瞬间发信号（纯内存操作，没有网络
        // 延迟），5 秒给的是巨大的余量——如果 bug 真的在，信号早就该到了；
        // 如果 `name_attempted` 生效，信号**永远不会来**，超时本身就是
        // 这条测试要的证据，不是「等的时间不够长」。跟其余测试等一个
        // *会*发生的事件时用的 5 秒 deadline 是同一个量级，这里等的是
        // 「确认它不发生」。
        match called_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(()) => panic!(
                "name_attempted 没有挡住第二次 request_name：\
                 后端的 complete() 被再次调用了"
            ),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(e) => panic!("channel 出了意外：{e:?}"),
        }

        assert_eq!(
            m.list().iter().find(|s| s.id == id).unwrap().tag,
            "",
            "既然没有第二次 request_name，tag 也不该变"
        );
    }

    /// **钉死** `was == SessionState::Working` 这道判断：用户已经说过话
    /// （`first_input` 非空，`!s.first_input.is_empty()` 那道判断已经放行）
    /// 之后，agent 却报错又恢复——五个内置 profile 有 `error_pattern`
    /// （只有 codex.toml 没有），用户说完话之后 agent 报错、错误文案又从
    /// 屏幕上滚走，`classify()` 会把这读成 Idle。这不是「干完一轮活」，
    /// 不该拿它起名，起了就会把一辈子只有一次的 `name_attempted` 提前
    /// 烧掉，真正干完活也翻不了身。
    ///
    /// `!s.first_input.is_empty()` 那一半单独由
    /// `a_freshly_created_busy_pattern_agent_is_not_named_off_its_splash_screen`
    /// 钉住（刚创建、first_input 全程为空的场景）；这条测的是它放行之后
    /// 剩下那一半。曾经还有第三条测试，想在「first_input 全程为空」的
    /// 恢复场景里同时钉两道判断——删掉了：那个场景里两道判断本来就都能
    /// 单独拦住误触发，而测试断言的是最终状态、不是误触发那一刻的槽值，
    /// 结果两道判断分别单独删掉都测不出来，只有两个一起删才勉强测出来
    /// （用 mutation 验证过）。这两个「一起删」需要的分量，现在被这条和
    /// `a_freshly_created_busy_pattern_agent_is_not_named_off_its_splash_screen`
    /// 分别独立覆盖了，留着那第三条纯属重复，删掉不损失任何判别力。
    ///
    /// 区分「误触发」和「真起名」不能靠 `first_input`——两次触发时它都
    /// 非空、内容还一样，天生分不出谁是谁。只能靠 prompt 里屏幕尾巴那
    /// 一段：`cat` 要等脚本走完 BOOM → 清屏 → READY 才会真正开始读、
    /// 回显用户排在队列里的那句话，所以恢复那一刻的屏幕尾巴里还没有它，
    /// 真正干完一轮活之后的屏幕尾巴里才有。
    ///
    /// **Windows 上摆不出这个现场，而原因值得记下来。** 实测（ConPTY，
    /// 状态序列打点）拿到的是 `Working → Failed → Working → Idle`：中间
    /// 多出来的那个 `Working` 是清屏造成的。上面那句「清屏和打 READY 要在
    /// 同一次 write 里」在 Unix 上够用——字节流原样到达，一次 tick 看到的
    /// 是清完屏且 READY 已经在屏上的样子；ConPTY 不转发字节，它自己解释、
    /// 自己重绘，清屏和随后的 READY 落在两次渲染里，中间那一瞬两个 pattern
    /// 都不匹配，于是状态回到 `Working`，`was == Working` 这道闸就被顶开了。
    ///
    /// 也就是说这道闸在 Windows 上确实更松：崩过一次又恢复的会话，可能被
    /// 按恢复画面起名（拿到「READY」这种没信息的名字），而不是按真正干完的
    /// 那一轮。后果只到名字为止，不丢任何东西。
    ///
    /// 要真治，得把判据从「上一个状态」换成「自上次输入以来有没有失败过」，
    /// 那是改起名的行为，不属于这次移植——而且同一个洞在 Unix 上也不是不能
    /// 发作：真实 agent 的清屏和后续输出本来就没有「同一次 write」的保证。
    #[test]
    #[cfg(unix)]
    fn recovering_from_a_failure_after_real_input_still_does_not_count() {
        struct ByScreenTail;
        impl crate::llm::Backend for ByScreenTail {
            fn complete(&self, p: &crate::llm::Prompt) -> Result<String, crate::llm::LlmError> {
                // `p.user` 里 first_input 是原样嵌进去的，不管屏幕上有没有
                // 这句话都会出现——不能拿整个 `p.user` 去 `contains`，那样
                // 两次触发永远都命中。真正能分出「误触发」和「真起名」的，
                // 是「屏幕上的最后一段内容：」这个分隔符**之后**那一段。
                let tail = p
                    .user
                    .split("屏幕上的最后一段内容：\n\n")
                    .nth(1)
                    .unwrap_or("");
                if tail.contains("修一下登录白屏") {
                    Ok("真实名字".into())
                } else {
                    Ok("恢复期间误触发".into())
                }
            }
        }

        let repo = init_repo();
        let m = SessionManager::new();
        m.register_profile(Profile {
            ready_pattern: None,
            login_check: vec![],
            backend_only: false,
            name: "flaky-name-2".into(),
            // 清屏和打 READY 仍然要在同一次 write 里（理由同上一条测试）。
            //
            // 两处 sleep 都是故意留宽的安全边际，不是随手抄的数字：
            // - BOOM 停留 1 秒才清屏：这条测试的第一段轮询要能至少抓到
            //   一次 `Failed` 才有意义——`was` 记的是「上一次 tick() 看到
            //   的状态」，如果轮询碰巧一次都没抓到 `Failed`（比如系统繁忙、
            //   调度抖动让这次 tick() 迟迟排不上号），`was` 就会停在创建
            //   时的初始值 `Working` 上，跳过 `Failed` 直接读到 `Idle`——
            //   这时候即使生产代码完全正确，`was == Working` 也会误判为真，
            //   测试就会因为轮询granularity 不够而假红/假绿，测的不是
            //   生产代码。1 秒相对 20ms 的轮询间隔留了大约 50 倍余量。
            // - READY 上屏和 `cat` 起来之间垫 0.5 秒：`cat` fork/exec 完去
            //   读那句排队的输入，中间的间隔本来全凭系统调度，窄到跟
            //   tick() 轮询的间隔可能落进同一个窗口——那样恢复那一刻的
            //   屏幕说不定已经带着回显了，这条测试用来分辨「误触发」和
            //   「真起名」的判据就被冲没了。
            // 两处都是同一个思路：给状态转换留出一个测得准的窗口，
            // 不靠运气——跟上一条测试解决 split-write 那个 flake 一样。
            command: crate::sys::testing::sh_c(
                "echo BOOM; sleep 1; printf '\\033[2J\\033[HREADY\\n'; sleep 0.5; cat",
            ),
            is_agent: true,
            idle_pattern: Some("READY".into()),
            busy_pattern: None,
            error_pattern: Some("BOOM".into()),
            ask_pattern: None,
            activity_noise: Vec::new(),
            env: Default::default(),
            secret: None,
            install: None,
            login: None,
            headless: None,
            api: None,
            label: Default::default(),
            note: Default::default(),
            resume_args: Default::default(),
            session_id_args: Default::default(),
            resume_id_args: Default::default(),
            conversation_file: Default::default(),
            conversation_file_key: Default::default(),
            note_args: Default::default(),
            quota: None,
            pairable: false,
        });
        m.set_backend(Some(Arc::new(ByScreenTail)));
        let id = m
            .create(repo.path(), "flaky-name-2", empty_secrets(), &[])
            .unwrap();

        // 用户先说话：`first_input` 在恢复发生之前就已经封存、非空，
        // `!s.first_input.is_empty()` 那道判断在恢复那一刻已经放行，
        // 剩下单独扛住误判的只有 `was == SessionState::Working`。
        m.send_input(id, "修一下登录白屏").unwrap();
        m.send_input(id, "").unwrap();

        // BOOM → 清屏 + READY 的恢复走完。
        let deadline = Instant::now() + Duration::from_secs(5);
        while state_of(&m, id) != SessionState::Idle {
            m.tick();
            assert!(Instant::now() < deadline, "该从 BOOM 恢复成 Idle");
            sleep(Duration::from_millis(20));
        }
        // 多 tick 几轮，把「本不该发生的误触发」的窗口喂饱，给它足够
        // 机会真的发生并把答案写回槽里。
        for _ in 0..10 {
            m.tick();
            sleep(Duration::from_millis(20));
        }

        // 等 `cat` 真把排队的那句话读出来、回显到屏幕上——只有这之后，
        // 屏幕尾巴里才会出现它，标志着「真正干完一轮活」的证据到位了。
        let deadline = Instant::now() + Duration::from_secs(5);
        while !m.screen_text_for_test(id).contains("修一下登录白屏") {
            m.tick();
            assert!(Instant::now() < deadline, "cat 该把排队的输入回显出来");
            sleep(Duration::from_millis(20));
        }

        // 现在才是真正的下一轮：会话已经在 Idle，重新逼一次 Working，
        // 让它在屏幕尾巴已经带着用户那句话的情况下再走一次
        // Working → Idle。
        m.send_input(id, "").unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            m.tick();
            let tag = m.list().iter().find(|s| s.id == id).unwrap().tag.clone();
            if tag == "真实名字" {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "真正干完一轮活之后应该起出真实名字，最后是 {tag:?}"
            );
            sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn with_no_backend_the_explanation_stays_empty_and_nothing_breaks() {
        // 这是「非 LLM 退路」的回归点：没配后端时 dct 表现得和今天一模一样。
        let repo = init_repo();
        let m = SessionManager::new();
        m.register_profile(fake_agent());
        let id = m.create(repo.path(), "fake", empty_secrets(), &[]).unwrap();
        m.set_backend(None);
        m.tick();
        assert_eq!(m.explanation(id), None);
    }

    #[test]
    fn entering_failed_asks_the_backend_once_not_every_tick() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        struct Counting(Arc<AtomicUsize>);
        impl crate::llm::Backend for Counting {
            fn complete(&self, _p: &crate::llm::Prompt) -> Result<String, crate::llm::LlmError> {
                self.0.fetch_add(1, Ordering::SeqCst);
                Ok("网络断了，重开一次就行。".into())
            }
        }
        let calls = Arc::new(AtomicUsize::new(0));
        let repo = init_repo();
        let m = SessionManager::new();
        m.register_profile(failing_agent()); // error_pattern 命中的假 agent
        let id = m
            .create(repo.path(), "failing", empty_secrets(), &[])
            .unwrap();
        m.set_backend(Some(Arc::new(Counting(calls.clone()))));

        let deadline = Instant::now() + Duration::from_secs(5);
        while m.explanation(id).is_none() && Instant::now() < deadline {
            m.tick();
            sleep(Duration::from_millis(50));
        }
        assert_eq!(
            m.explanation(id).as_deref(),
            Some("网络断了，重开一次就行。")
        );

        // 再 tick 若干轮：还是 Failed，但**不许**再问模型。
        for _ in 0..10 {
            m.tick();
        }
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "只在进入 Failed 那一刻问一次"
        );
    }

    /// **Important (b) 回归测试.** 第二次失败之后，界面不该继续顶着第一次
    /// 失败时那句解释；哪怕算第一次那句的线程运气不好、比第二次还慢，晚了
    /// 才答完，也不能让它把第二次的新答案覆盖回旧的（last-writer-wins 的
    /// 那种覆盖，赢的必须是「最新一次失败」，不是「最后答完的那个」）。
    #[test]
    fn a_second_failure_does_not_show_the_first_failures_stale_explanation() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct Sequenced(Arc<AtomicUsize>);
        impl crate::llm::Backend for Sequenced {
            fn complete(&self, _p: &crate::llm::Prompt) -> Result<String, crate::llm::LlmError> {
                let n = self.0.fetch_add(1, Ordering::SeqCst) + 1;
                if n == 1 {
                    // 第一次失败问得慢，且是「旧」答案——故意让它比第二次的
                    // 新答案更晚才答完，用来验证它写不进去。
                    sleep(Duration::from_millis(700));
                    Ok("旧的解释，不该被看到。".into())
                } else {
                    Ok("新的解释。".into())
                }
            }
        }

        let tmp = tempfile::tempdir().unwrap();
        let proj = tmp.path().join("proj");
        std::fs::create_dir(&proj).unwrap();
        let mgr = SessionManager::new();
        // 先 BOOM（第一次失败），清屏再打 READY（恢复成 Idle——手法同
        // `busy_pattern_marks_working_then_idle`：清屏把 BOOM 从可见屏幕
        // 上抹掉，error_re 才会真的不再匹配），再 BOOM 一次（第二次失败）。
        //
        // 清屏直接写 `ESC[H ESC[2J`，**不调 `clear`**：`clear` 要查 `TERM`
        // 才知道该发什么，而 CI 的 runner 上没有 `TERM`，它只会在 stderr
        // 上说一句 "TERM environment variable not set"，屏幕纹丝不动。
        mgr.register_profile(
            Profile::from_toml(&crate::sys::testing::toml_with_sh(r#"
                name = "flaky"
                command = ["/bin/sh", "-c", "echo BOOM; sleep 0.3; printf '\\033[H\\033[2J'; echo READY; sleep 0.3; echo BOOM; sleep 5"]
                is_agent = false
                idle_pattern = "READY"
                error_pattern = "BOOM"
                "#),
            )
            .unwrap(),
        );
        let calls = Arc::new(AtomicUsize::new(0));
        let id = mgr.create(&proj, "flaky", empty_secrets(), &[]).unwrap();
        mgr.set_backend(Some(Arc::new(Sequenced(calls))));

        // 第一次失败
        let deadline = Instant::now() + Duration::from_secs(5);
        while state_of(&mgr, id) != SessionState::Failed {
            mgr.tick();
            assert!(Instant::now() < deadline, "第一次 BOOM 该判成 Failed");
            sleep(Duration::from_millis(50));
        }

        // clear + READY 之后恢复成 Idle
        let deadline = Instant::now() + Duration::from_secs(5);
        while state_of(&mgr, id) != SessionState::Idle {
            mgr.tick();
            assert!(
                Instant::now() < deadline,
                "clear 之后 BOOM 该从屏幕上消失，判成 Idle"
            );
            sleep(Duration::from_millis(50));
        }

        // 第二次失败
        let deadline = Instant::now() + Duration::from_secs(5);
        while state_of(&mgr, id) != SessionState::Failed {
            mgr.tick();
            assert!(Instant::now() < deadline, "第二次 BOOM 该再次判成 Failed");
            sleep(Duration::from_millis(50));
        }

        // 第二次（快）的答案落地
        let deadline = Instant::now() + Duration::from_secs(5);
        while mgr.explanation(id).is_none() {
            mgr.tick();
            assert!(Instant::now() < deadline, "第二次失败的解释迟迟没有出现");
            sleep(Duration::from_millis(50));
        }
        assert_eq!(mgr.explanation(id).as_deref(), Some("新的解释。"));

        // 给第一次那个慢线程留足时间答完——它的答案不许把上面这份新的盖掉。
        sleep(Duration::from_millis(900));
        assert_eq!(
            mgr.explanation(id).as_deref(),
            Some("新的解释。"),
            "第一次失败的旧答案迟到了，不该覆盖第二次的新答案"
        );
    }

    /// 停掉的会话不能再用（进程没了，对话在 agent 自己那边），留着只是
    /// 墓碑：守护进程活得很久，看板会越积越多。所以 `stop()` 当场就抹掉，
    /// 而且**只抹它停掉的那个**：还在跑的会话被顺手删掉，用户就再也够不着
    /// 它了（pty 还在守护进程里活着，但名册上没有它，停都停不掉）。
    #[test]
    fn stop_removes_the_session_and_leaves_the_rest() {
        let plain = tempfile::tempdir().unwrap();
        let m = SessionManager::new();
        let dead = m
            .create(plain.path(), "shell", empty_secrets(), &[])
            .unwrap();
        let alive = m
            .create(plain.path(), "shell", empty_secrets(), &[])
            .unwrap();
        m.stop(dead).unwrap();

        let left: Vec<u32> = m.list().iter().map(|s| s.id).collect();
        assert_eq!(left, vec![alive], "停掉的当场就该没了，还在跑的必须留着");

        // `dct prune` 还在（老脚本会调），但已经没有墓碑可抹了
        assert_eq!(m.prune(), 0);
    }

    #[test]
    fn prune_on_a_clean_manager_removes_nothing() {
        let m = SessionManager::new();
        assert_eq!(m.prune(), 0);
    }

    /// `kill()` 跟 `stop()` 落在同一个状态上。对用户来说这两条命令的结果
    /// 是同一件事——这个会话不跑了；多一个「被强杀的」状态，就要在看板、
    /// 九宫格、`dct ps` 三处各给它一种画法，而它们要说的是同一句话。
    #[test]
    fn kill_stops_the_session_just_like_stop_does() {
        let plain = tempfile::tempdir().unwrap();
        let m = SessionManager::new();
        let id = m
            .create(plain.path(), "shell", empty_secrets(), &[])
            .unwrap();

        m.kill(id).unwrap();

        // 跟 stop 一视同仁：杀完当场从名册上抹掉，不留墓碑
        assert!(is_gone(&m, id), "杀掉的会话不该还挂在名册上");
        assert_eq!(m.prune(), 0);
        assert_eq!(ended_as(&m, id), Some(EndedHow::Killed));
        assert_eq!(m.liveness(id), Liveness::Ended(EndedHow::Killed));
    }

    #[test]
    fn agent_session_runs_in_the_real_project_dir() {
        // agent 就在用户的真项目里干活，不再是某个副本——不然干完的活
        // 躺在一条分支上，用户拿不回来。
        let repo = init_repo();
        let m = SessionManager::new();
        m.register_profile(fake_agent());
        let id = m.create(repo.path(), "fake", empty_secrets(), &[]).unwrap();

        let dir = m.list().iter().find(|s| s.id == id).unwrap().dir.clone();
        let want = repo.path().canonicalize().unwrap();
        assert_eq!(
            std::path::PathBuf::from(&dir).canonicalize().unwrap(),
            want,
            "会话目录必须就是用户给的项目目录，实际是 {dir}"
        );
        assert!(!dir.contains("dct-worktrees"), "不该再建副本了：{dir}");
    }

    /// **建会话不许被第一次快照挡住，也不许等它。**
    ///
    /// 现场：`video-projs/leining-2` 的工作树 22GB，拍一次快照实测 43.77 秒，
    /// 而界面那条连接只等 5 秒（`client::READ_TIMEOUT`）。同步拍的后果是
    /// 守护进程照样把会话建出来了，界面却超时、停在选择器上报一句
    /// 「建不起来」——用户看到的是「选了没反应」，于是再选一次，同一个
    /// 项目里攒出一串一模一样的会话（实测一次攒了六个）。
    ///
    /// 快照的用途是「能回滚」，不是「会话必须先有快照才能开」。拍不上、
    /// 拍得慢，都不该拦着人开始干活——`checkpoint_base` 本来就有
    /// `NoCheckpoint` 这条路，用户按 `u` 时会得到一句明确的话。
    #[test]
    fn creating_a_session_is_not_held_up_by_the_first_checkpoint() {
        let repo = init_repo();
        // `.git` 只读：`is_repo` 是只读操作照样为真，但快照要往
        // `.git/dct-index-<id>` 写，必然失败。这是「拍不上」最省事的模拟；
        // 「拍得慢」没法在单测里可靠地造出来，而两者走的是同一条路。
        let git_dir = repo.path().join(".git");
        let mut perm = fs::metadata(&git_dir).unwrap().permissions();
        perm.set_readonly(true);
        fs::set_permissions(&git_dir, perm).unwrap();

        let m = SessionManager::new();
        m.register_profile(fake_agent());
        let made = m.create(repo.path(), "fake", empty_secrets(), &[]);

        // 先把权限放回去，否则 TempDir 清理不掉，失败信息会被一堆
        // 「删不掉」淹没。
        let mut perm = fs::metadata(&git_dir).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        perm.set_readonly(false);
        fs::set_permissions(&git_dir, perm).unwrap();

        assert!(
            made.is_ok(),
            "第一次快照拍不上不该挡住建会话：{:?}",
            made.err()
        );
    }

    /// **回车不许被快照吃掉。**
    ///
    /// 现场：项目目录被搬走（会话的 cwd 还在，`.git` 没了），从那一刻起
    /// `git::checkpoint` 每次都在第一句 `rev-parse --git-dir` 上 fatal。
    /// 旧写法在那儿 `?` 早退，写回车那句永远走不到——而别的键不碰 git，
    /// 照发不误。于是那个会话「字打得进去，回车按了没反应，而且再也不会
    /// 有反应」，屏幕上一个字的解释都没有。
    ///
    /// 这条钉两件事：回车照样进 pty（`cat` 会把整行回显出来），以及失败
    /// 要**报出来**（告警码，不是静默成功）。
    #[test]
    fn enter_still_reaches_the_agent_when_the_checkpoint_fails() {
        let repo = init_repo();
        let m = SessionManager::new();
        m.register_profile(fake_agent());
        let id = m.create(repo.path(), "fake", empty_secrets(), &[]).unwrap();

        // 先确认这个会话本来是好的：打字能上屏。
        m.send_input(id, "PING").unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !m.screen_text_for_test(id).contains("PING") {
            assert!(Instant::now() < deadline, "会话没起来，字都没上屏");
            sleep(Duration::from_millis(20));
        }

        // 等建会话那张快照拍完再动 `.git`：它还在拍的话，回车不另起一张，
        // 也就测不到「拍不上要报出来」。
        let deadline = Instant::now() + Duration::from_secs(30);
        while m.checkpoint_busy_for_test(id) {
            assert!(Instant::now() < deadline, "第一张快照一直没拍完");
            sleep(Duration::from_millis(20));
        }

        // 把项目变回「不是 git 仓库」——现场那一例的样子。
        fs::remove_dir_all(repo.path().join(".git")).unwrap();

        let err = m
            .send_input(id, "")
            .expect_err("快照拍不上就得报出来，不能静默成功");
        let code = err
            .downcast::<crate::proto::CodedError>()
            .expect("要带上错误码")
            .0;
        assert!(
            matches!(
                code,
                ErrorCode::OperationFailed(crate::proto::Operation::Checkpoint)
            ),
            "实际错误: {code:?}"
        );

        // 报了错，但回车确实送到了：`cat` 收到整行之后会把它再吐一遍，
        // 屏幕上于是有两个 PING（一个是回显，一个是 cat 吐的）。
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if m.screen_text_for_test(id).matches("PING").count() >= 2 {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "回车被吞了——屏幕上只有回显那一个 PING：{}",
                m.screen_text_for_test(id)
            );
            sleep(Duration::from_millis(20));
        }
    }

    /// **回车不等慢快照。**
    ///
    /// 现场（2026-12-13，codex #65）：agent 在项目里渲染了几百 MB 的视频，
    /// 下一次回车先得把它们哈希进 `.git`，回车被扣住 2～6 秒，人只觉得
    /// 「回车按了半天才动」。
    ///
    /// 「拍得慢」在单测里造法：工作区里放一个随机内容的大文件（随机数据
    /// 压不动，`git add` 必然要老老实实读写一遍）。钉三件事：回车远早于
    /// 快照拍完就进了 pty；快照拍完以后照样记进 `checkpoints`；拍着的时候
    /// 再按回车不另起一张。
    #[test]
    fn enter_does_not_wait_for_a_slow_checkpoint() {
        use std::io::Write;
        let repo = init_repo();
        let m = SessionManager::new();
        m.register_profile(fake_agent());
        let id = m.create(repo.path(), "fake", empty_secrets(), &[]).unwrap();
        // 等建会话那张快照落地，免得它跟下面那张抢同一个临时索引。
        let deadline = Instant::now() + Duration::from_secs(30);
        while m.checkpoint_count_for_test(id) == 0 {
            assert!(Instant::now() < deadline, "第一张快照一直没拍上");
            sleep(Duration::from_millis(20));
        }

        // 够慢的一张：随机数据压不动。
        let mut big = fs::File::create(repo.path().join("render.bin")).unwrap();
        let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut buf = vec![0u8; 1 << 20];
        for _ in 0..200 {
            for b in buf.iter_mut() {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                *b = seed as u8;
            }
            big.write_all(&buf).unwrap();
        }
        drop(big);

        m.send_input(id, "PING").unwrap();
        let t = Instant::now();
        m.send_input(id, "").unwrap();
        let enter_took = t.elapsed();
        assert!(
            enter_took < ENTER_CHECKPOINT_WAIT + Duration::from_millis(200),
            "回车被快照扣住了 {enter_took:?}"
        );
        assert!(
            m.checkpoint_busy_for_test(id),
            "这张快照应该还在后台拍——拍得太快，这条测试没测到慢的那条路"
        );

        // 拍着的时候再按一次回车：不另起一张，也不报错。
        m.send_input(id, "").unwrap();

        let deadline = Instant::now() + Duration::from_secs(60);
        while m.checkpoint_busy_for_test(id) {
            assert!(Instant::now() < deadline, "后台快照一直没拍完");
            sleep(Duration::from_millis(50));
        }
        assert_eq!(
            m.checkpoint_count_for_test(id),
            2,
            "后台拍完的那张要补进 checkpoints，拍着时按的第二次回车不另拍"
        );
    }

    /// **还没登录的 agent 不许被开起来 —— 不管是从哪条路来的。**
    ///
    /// 2026-09-10 真出过：判断只写在选择器里，而用户按的是 `n`（用记住的
    /// profile 快速新建），那条路根本不经过选择器。codex 于是被直接拉起来、
    /// 跑它那条本地回环登录，学生的浏览器跳到 `localhost:1455` 然后
    /// `ERR_CONNECTION_REFUSED`，屏幕上没有任何解释。
    ///
    /// 收在 `create_inner` 里，三条路一次盖住。这条测试钉的就是「收在这里」。
    #[test]
    fn an_agent_that_is_not_signed_in_is_refused_before_it_can_start() {
        let dir = init_repo();
        let m = SessionManager::new();
        let mut p = fake_agent();
        p.name = "needs-login".into();
        // 一条必然失败的「问状态」命令 = 没登录；`remote` 是该给用户的那条。
        p.login = Some(crate::profile::LoginSpec {
            status: vec![crate::sys::testing::tool("false")],
            remote: vec!["some-agent".into(), "login".into(), "--device-auth".into()],
        });
        m.register_profile(p);
        m.set_has_browser_for_test(false); // 容器里就是这样

        let err = m
            .create(dir.path(), "needs-login", empty_secrets(), &[])
            .expect_err("没登录就不该开出会话");
        let code = err
            .downcast::<crate::proto::CodedError>()
            .expect("要带上错误码")
            .0;

        match code {
            ErrorCode::NeedsRemoteLogin { command } => assert_eq!(
                command.last().map(String::as_str),
                Some("--device-auth"),
                "要把该跑的那条登录命令带给界面，不然它只能干瞪眼"
            ),
            other => panic!("该报「需要登录」，报的是 {other:?}"),
        }
    }

    /// 普通命令行不受这条挡。用户可能正是要开一个 shell 进去手动登录——
    /// 把他也挡住就成了一个出不去的圈。
    #[test]
    fn a_plain_shell_is_never_blocked_by_a_missing_sign_in() {
        let dir = init_repo();
        let m = SessionManager::new();
        let mut p = fake_agent();
        p.name = "plain".into();
        p.is_agent = false;
        p.login = Some(crate::profile::LoginSpec {
            status: vec![crate::sys::testing::tool("false")],
            remote: vec!["never".into(), "runs".into()],
        });
        m.register_profile(p);
        m.set_has_browser_for_test(false);

        assert!(
            m.create(dir.path(), "plain", empty_secrets(), &[]).is_ok(),
            "命令行会话不该被登录状态挡住"
        );
    }

    #[test]
    fn rejects_agent_session_outside_repo() {
        let plain = tempfile::tempdir().unwrap();
        let m = SessionManager::new();
        m.register_profile(fake_agent());
        // 断言的是**码**，不是句子——句子是界面的事，而且会随语言变。
        let err = m
            .create(plain.path(), "fake", empty_secrets(), &[])
            .unwrap_err();
        let code = err
            .downcast::<crate::proto::CodedError>()
            .expect("要带上错误码")
            .0;
        assert!(
            matches!(code, ErrorCode::NotAGitRepo(_)),
            "实际错误: {code:?}"
        );
    }

    #[test]
    fn shell_session_runs_in_place() {
        let plain = tempfile::tempdir().unwrap();
        let m = SessionManager::new();
        let id = m
            .create(plain.path(), "shell", empty_secrets(), &[])
            .unwrap();
        let dir = m.list().iter().find(|s| s.id == id).unwrap().dir.clone();
        assert!(!dir.contains("dct-worktrees"));
    }

    #[test]
    fn rejects_shell_session_with_missing_dir() {
        let m = SessionManager::new();
        let missing = std::path::PathBuf::from("/definitely/does/not/exist/dct-test-dir");
        let err = m
            .create(&missing, "shell", empty_secrets(), &[])
            .unwrap_err();
        let code = err
            .downcast::<crate::proto::CodedError>()
            .expect("要带上错误码")
            .0;
        assert!(
            matches!(code, ErrorCode::DirNotFound(_)),
            "实际错误: {code:?}"
        );
    }

    /// 构造性验证：故意让持有 `sessions` 锁的线程 panic，把锁弄"中毒"。
    /// 没有 `recover()` 的话，接下来所有请求都会 `.unwrap()` 到那个 `PoisonError`
    /// 上一起 panic/失败，而且这个守护进程没有 supervisor，中毒了就永久瘫痪。
    /// 期望：中毒之后 `SessionManager` 依然可以正常创建、列出会话。
    #[test]
    fn recovers_from_poisoned_sessions_lock() {
        let m = SessionManager::new();

        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = m.sessions.lock().unwrap();
            panic!("模拟持锁期间的 panic，用来验证锁中毒后还能恢复");
        }));
        assert!(result.is_err(), "上面这次 panic 应该被 catch_unwind 接住");

        let plain = tempfile::tempdir().unwrap();
        let id = m
            .create(plain.path(), "shell", empty_secrets(), &[])
            .expect("锁中毒之后 create() 应该还能正常工作，而不是永远失败");
        assert_eq!(m.list().iter().find(|s| s.id == id).unwrap().id, id);
    }

    /// **出错时屏幕上同时有错误和输入框提示**——`idle_pattern` 一样匹得上。
    /// 判定顺序把 `Failed` 排在前面，否则最要紧的那个事实会被一句「空闲」
    /// 盖掉，而那正是用户实际撞到的 bug：以为 agent 在等他，其实那一轮废了。
    #[test]
    fn an_error_on_screen_wins_over_the_idle_prompt() {
        let tmp = tempfile::tempdir().unwrap();
        let proj = tmp.path().join("proj");
        std::fs::create_dir(&proj).unwrap();
        let mgr = SessionManager::new();
        // 先只打 READY（空闲），一秒后追加错误行，两句同时留在屏幕上。
        // 先等出一次 Idle 是为了逼 tick() 真正算过一次——否则这条测试
        // 可能只是撞上了某个默认值（同 busy_pattern_wins_over_idle_pattern）。
        mgr.register_profile(
            Profile::from_toml(&crate::sys::testing::toml_with_sh(r#"
                name = "boom"
                command = ["/bin/sh", "-c", "echo READY; sleep 1; echo 'API Error: closed'; sleep 5"]
                is_agent = false
                idle_pattern = "READY"
                error_pattern = "API Error"
                "#),
            )
            .unwrap(),
        );
        let secrets = SecretStore::load(&tmp.path().join("secrets.toml"));
        let id = mgr.create(&proj, "boom", secrets.get("boom"), &[]).unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            mgr.tick();
            if state_of(&mgr, id) == SessionState::Idle {
                break;
            }
            assert!(Instant::now() < deadline, "只有 READY 时应当是 Idle");
            sleep(Duration::from_millis(50));
        }

        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            mgr.tick();
            if state_of(&mgr, id) == SessionState::Failed {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "错误和空闲提示同屏时，error_pattern 必须压过 idle_pattern"
            );
            sleep(Duration::from_millis(50));
        }
    }

    /// 没写 `error_pattern` 的 profile 行为完全不变——功能对它是关着的。
    /// 这条保证给别的 agent 补文案之前，它们一点都不会被误伤。
    #[test]
    fn a_profile_without_an_error_pattern_never_reports_failure() {
        let tmp = tempfile::tempdir().unwrap();
        let proj = tmp.path().join("proj");
        std::fs::create_dir(&proj).unwrap();
        let mgr = SessionManager::new();
        mgr.register_profile(
            Profile::from_toml(&crate::sys::testing::toml_with_sh(
                r#"
                name = "quiet"
                command = ["/bin/sh", "-c", "echo 'API Error: closed'; echo READY; sleep 5"]
                is_agent = false
                idle_pattern = "READY"
                "#,
            ))
            .unwrap(),
        );
        let secrets = SecretStore::load(&tmp.path().join("secrets.toml"));
        let id = mgr
            .create(&proj, "quiet", secrets.get("quiet"), &[])
            .unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            mgr.tick();
            if state_of(&mgr, id) == SessionState::Idle {
                break;
            }
            assert!(Instant::now() < deadline, "该判成 Idle");
            sleep(Duration::from_millis(50));
        }
        assert_ne!(
            state_of(&mgr, id),
            SessionState::Failed,
            "没声明错误文案的 agent 不该被判失败"
        );
    }

    #[test]
    fn a_stopped_session_is_not_reclassified_as_failed() {
        let repo = init_repo();
        let m = SessionManager::new();
        let mut p = fake_agent();
        p.error_pattern = Some("API Error".into());
        m.register_profile(p);
        let id = m.create(repo.path(), "fake", empty_secrets(), &[]).unwrap();
        m.send_input(id, "API Error").unwrap();
        m.send_input(id, "").unwrap();
        m.stop(id).unwrap();
        m.tick();

        // 停掉就没了；tick() 也不能把它以 Failed 之类的状态捡回名册
        assert!(is_gone(&m, id));
    }

    #[test]
    fn tick_marks_idle_when_pattern_matches() {
        let repo = init_repo();
        let m = SessionManager::new();
        m.register_profile(fake_agent());
        let id = m.create(repo.path(), "fake", empty_secrets(), &[]).unwrap();

        m.send_input(id, "READY").unwrap();
        m.send_input(id, "").unwrap(); // 空字符串 = 回车

        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            m.tick();
            let st = m.list().iter().find(|s| s.id == id).unwrap().state;
            if st == SessionState::Idle || Instant::now() > deadline {
                assert_eq!(st, SessionState::Idle);
                break;
            }
            sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn undo_restores_last_checkpoint() {
        let repo = init_repo();
        let m = SessionManager::new();
        m.register_profile(fake_agent());
        let id = m.create(repo.path(), "fake", empty_secrets(), &[]).unwrap();

        let wt_dir: std::path::PathBuf = m
            .list()
            .iter()
            .find(|s| s.id == id)
            .unwrap()
            .dir
            .clone()
            .into();

        wait_for_first_checkpoint(&m, id);

        // 模拟 agent 干活：改文件
        fs::write(wt_dir.join("a.txt"), "agent wrote this\n").unwrap();
        m.undo(id).unwrap();

        assert_eq!(fs::read_to_string(wt_dir.join("a.txt")).unwrap(), "hello\n");
    }

    #[test]
    fn diff_reports_agent_changes() {
        let repo = init_repo();
        let m = SessionManager::new();
        m.register_profile(fake_agent());
        let id = m.create(repo.path(), "fake", empty_secrets(), &[]).unwrap();
        let wt_dir: std::path::PathBuf = m
            .list()
            .iter()
            .find(|s| s.id == id)
            .unwrap()
            .dir
            .clone()
            .into();

        wait_for_first_checkpoint(&m, id);

        fs::write(wt_dir.join("a.txt"), "hello\nmore\n").unwrap();
        let stats = m.diff(id).unwrap();
        assert_eq!(stats.len(), 1);
        assert_eq!(stats[0].added, 1);
    }

    #[test]
    fn resize_changes_the_screen_size() {
        // agent 必须按界面的真实宽度排版，否则窗口再宽也只用得到左边一块
        let dir = tempfile::tempdir().unwrap();
        let m = SessionManager::new();
        let id = m.create(dir.path(), "shell", empty_secrets(), &[]).unwrap();

        m.resize(id, 30, 200).unwrap();

        let snap = m.screen(id).unwrap();
        assert_eq!(snap.lines.len(), 30, "行数应当跟着改");

        let width: usize = snap.lines[0].iter().map(|sp| sp.text.chars().count()).sum();
        assert_eq!(width, 200, "列数应当跟着改，实际 {width}");
    }

    /// agent 自己退出（用户在 Claude Code 里敲 /exit、或 shell 里敲 exit）之后，
    /// 会话要从名册上消失，`screen()` 报「没有这个会话」。界面贴在会话里时只调
    /// `Screen`，这是它唯一能知道进程已经没了的途径（界面收到这个错就回看板）；
    /// 一直给一张空缓冲的话，用户会被晾在一张死页上。
    ///
    /// 空缓冲本身是正常的：agent 在 alternate screen 里画，退出时恢复主屏，
    /// 而主屏从来没被写过。所以「屏是空的」不能用来判断会话死活。
    #[test]
    fn a_session_whose_process_exits_leaves_the_roster() {
        let repo = init_repo();
        let m = SessionManager::new();
        let mut exits = fake_agent();
        // 立刻退出的命令：模拟 agent 自己结束，而不是被 stop() 杀掉
        exits.command = vec![crate::sys::testing::tool("true")];
        exits.idle_pattern = None;
        m.register_profile(exits);
        let id = m.create(repo.path(), "fake", empty_secrets(), &[]).unwrap();

        // 进程退出要一点时间，tick() 是发现 is_alive() 为假、把它抹掉的那一步
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            m.tick();
            let Ok(screen) = m.screen(id) else {
                assert!(is_gone(&m, id));
                assert_eq!(ended_as(&m, id), Some(EndedHow::ExitedOnItsOwn));
                assert_eq!(m.liveness(id), Liveness::Ended(EndedHow::ExitedOnItsOwn));
                break;
            };
            assert_ne!(screen.state, SessionState::Stopped, "停了就不该还查得到");
            assert!(
                std::time::Instant::now() < deadline,
                "进程早该退出了，screen() 却一直报 {:?}",
                screen.state
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// 活着的会话不能被误报成 Stopped——否则界面会把用户从一个好端端的
    /// 会话里踢回看板。
    #[test]
    fn screen_reports_a_live_session_as_not_stopped() {
        let repo = init_repo();
        let m = SessionManager::new();
        m.register_profile(fake_agent());
        let id = m.create(repo.path(), "fake", empty_secrets(), &[]).unwrap();
        m.tick();
        let state = m.screen(id).unwrap().state;
        assert_ne!(state, SessionState::Stopped, "cat 还在跑，不该报 Stopped");
    }

    #[test]
    fn stop_removes_the_session() {
        let repo = init_repo();
        let m = SessionManager::new();
        m.register_profile(fake_agent());
        let id = m.create(repo.path(), "fake", empty_secrets(), &[]).unwrap();
        m.stop(id).unwrap();
        assert!(is_gone(&m, id));
        assert_eq!(ended_as(&m, id), Some(EndedHow::StoppedByUser));
        assert_eq!(m.liveness(id), Liveness::Ended(EndedHow::StoppedByUser));
        // 再停一次（`dct stop 3` 敲了两遍）：说它已经结束了，不说「没有」。
        let again = m.stop(id).unwrap_err();
        assert!(matches!(
            again.downcast::<crate::proto::CodedError>().unwrap().0,
            ErrorCode::SessionEnded {
                how: EndedHow::StoppedByUser,
                ..
            }
        ));
    }

    /// 从没有过的编号照旧报「没有这个会话」。
    #[test]
    fn an_id_that_never_existed_is_still_no_such_session() {
        let m = SessionManager::new();
        let Err(err) = m.screen(4242) else {
            panic!("4242 号从没有过");
        };
        assert_eq!(
            err.downcast::<crate::proto::CodedError>().unwrap().0,
            ErrorCode::NoSuchSession(4242)
        );
        assert_eq!(m.liveness(4242), Liveness::Unknown);
    }

    /// `discard()`（看守线程拿新会话顶替一次失败的接回）不记成「结束」，
    /// 理由见它的文档。
    #[test]
    fn a_discarded_session_is_not_recorded_as_ended() {
        let repo = init_repo();
        let m = SessionManager::new();
        m.register_profile(fake_agent());
        let id = m.create(repo.path(), "fake", empty_secrets(), &[]).unwrap();
        m.discard(id);
        assert!(is_gone(&m, id));
        assert_eq!(m.liveness(id), Liveness::Unknown);
    }

    /// 守护进程常常是从某个 agent 自己的会话里被拉起来的——用户在 Claude Code
    /// 里敲 `dct`，dct 发现没有 daemon 就 `setsid` 拉起一个。那个 daemon 一活
    /// 就是好几天，于是启动它的那个会话留在环境里的「我是子会话」标记，会被
    /// 原样传给它之后开的**每一个** agent。表现是每个新会话顶上都挂着一句
    /// 「Transcript saving is off」，聊天记录一条都不存，而用户完全不知道
    /// 这跟他几天前在哪敲的那一下有关系。
    ///
    /// 环境是「只加不减」的——PATH、HOME、各家 CLI 的登录态都得留着——
    /// 但这类标记必须摘掉。
    #[test]
    fn agent_sessions_do_not_inherit_the_launching_agents_markers() {
        // 进程级的改动，但这个变量全仓库没有别处读，不会干扰并行跑的其他测试。
        std::env::set_var("CLAUDE_CODE_CHILD_SESSION", "contaminated");

        let tmp = tempfile::tempdir().unwrap();
        let proj = tmp.path().join("proj");
        std::fs::create_dir(&proj).unwrap();

        let mgr = SessionManager::new();
        mgr.register_profile(
            Profile::from_toml(&crate::sys::testing::toml_with_sh(r#"
            name = "fake-agent"
            command = ["/bin/sh", "-c", "echo MARK=[$CLAUDE_CODE_CHILD_SESSION] HOME=[$HOME]; sleep 5"]
            is_agent = false
            "#),
            )
            .unwrap(),
        );

        let id = mgr.create(&proj, "fake-agent", None, &[]).unwrap();

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let text = loop {
            let text = mgr.screen_text_for_test(id);
            if text.contains("MARK=") {
                break text;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "会话没打印出东西来：{text}"
            );
            sleep(Duration::from_millis(50));
        };

        assert!(
            text.contains("MARK=[]"),
            "启动 dct 的那个 agent 的会话标记漏给了新会话：{text}"
        );
        // 同一屏里验一下没有把环境清空——只减这一类标记，别的照传。
        assert!(text.contains("HOME=[/"), "把继承来的环境清过头了：{text}");

        std::env::remove_var("CLAUDE_CODE_CHILD_SESSION");
    }

    /// 会话里的 agent 跑 `dct send` 时，要从环境里读出自己是几号会话。
    #[test]
    fn a_session_child_sees_its_own_session_id() {
        let tmp = tempfile::tempdir().unwrap();
        let proj = tmp.path().join("proj");
        std::fs::create_dir(&proj).unwrap();

        let mgr = SessionManager::new();
        mgr.register_profile(
            Profile::from_toml(&crate::sys::testing::toml_with_sh(r#"
            name = "fake-agent"
            command = ["/bin/sh", "-c", "echo SID=[$DCT_SESSION_ID]; sleep 5"]
            is_agent = false
            "#),
            )
            .unwrap(),
        );

        // 两个会话，各看见各的编号。
        let first = mgr.create(&proj, "fake-agent", None, &[]).unwrap();
        let second = mgr.create(&proj, "fake-agent", None, &[]).unwrap();
        assert_ne!(first, second);
        for id in [first, second] {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            let text = loop {
                let text = mgr.screen_text_for_test(id);
                if text.contains("SID=[") {
                    break text;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "会话没打印出东西来：{text}"
                );
                sleep(Duration::from_millis(50));
            };
            assert!(text.contains(&format!("SID=[{id}]")), "{id} 号会话看见的是：{text}");
        }
    }

    #[test]
    fn create_injects_the_secret_into_env() {
        let tmp = tempfile::tempdir().unwrap();
        let proj = tmp.path().join("proj");
        std::fs::create_dir(&proj).unwrap();

        let mgr = SessionManager::new();
        mgr.register_profile(
            Profile::from_toml(&crate::sys::testing::toml_with_sh(
                r#"
            name = "fake-api"
            command = ["/bin/sh", "-c", "echo TOKEN=$MY_TOKEN BASE=$MY_BASE; sleep 5"]
            is_agent = false

            [env]
            MY_BASE = "https://example.com"

            [secret]
            env = "MY_TOKEN"
            "#,
            ))
            .unwrap(),
        );

        let mut secrets = SecretStore::load(&tmp.path().join("secrets.toml"));
        secrets.set("fake-api", "sk-xyz").unwrap();

        let id = mgr
            .create(&proj, "fake-api", secrets.get("fake-api"), &[])
            .unwrap();

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let text = mgr.screen_text_for_test(id);
            if text.contains("TOKEN=sk-xyz") && text.contains("BASE=https://example.com") {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "没看到注入的环境变量：{text}"
            );
            sleep(Duration::from_millis(50));
        }
    }

    /// 配对写的模型名要真的进到子进程 env 里——这是这整条线路里唯一
    /// 「接没接上」看不出来的地方：`pair_apply::apply` 写文件的测试钉不住
    /// 这件事，因为它不经过 `session.rs`。这里从 `set_pair_models_home`
    /// 开始，走真正的 `create`，在屏幕上看到模型名，才算这条线是通的。
    #[test]
    fn a_paired_model_name_reaches_the_child_env() {
        let tmp = tempfile::tempdir().unwrap();
        let proj = tmp.path().join("proj");
        std::fs::create_dir(&proj).unwrap();

        std::fs::write(
            tmp.path().join("pair-models.toml"),
            "# 由 dct 配对写入\n\n[fake-paired]\nANTHROPIC_MODEL = \"claude-paired\"\n",
        )
        .unwrap();

        let mgr = SessionManager::new();
        mgr.set_pair_models_home(tmp.path().to_path_buf());
        mgr.register_profile(
            Profile::from_toml(&crate::sys::testing::toml_with_sh(
                r#"
            name = "fake-paired"
            command = ["/bin/sh", "-c", "echo MODEL=$ANTHROPIC_MODEL; sleep 5"]
            is_agent = false
            "#,
            ))
            .unwrap(),
        );

        let id = mgr.create(&proj, "fake-paired", None, &[]).unwrap();

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let text = mgr.screen_text_for_test(id);
            if text.contains("MODEL=claude-paired") {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "配对写的模型名没有进到子进程 env 里：{text}"
            );
            sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn create_without_the_secret_still_starts() {
        // 没填密钥不该在 create 这一层拦住——可用性判定是 UI 的事，
        // create 拦一遍会让「装完 CLI 想先跑起来看看」这种路径莫名其妙失败。
        let tmp = tempfile::tempdir().unwrap();
        let proj = tmp.path().join("proj");
        std::fs::create_dir(&proj).unwrap();

        let mgr = SessionManager::new();
        mgr.register_profile(
            Profile::from_toml(&crate::sys::testing::toml_with_sh(
                r#"
            name = "fake-api"
            command = ["/bin/sh", "-c", "sleep 5"]
            is_agent = false

            [secret]
            env = "MY_TOKEN"
            "#,
            ))
            .unwrap(),
        );

        let secrets = SecretStore::load(&tmp.path().join("secrets.toml"));
        assert!(mgr
            .create(&proj, "fake-api", secrets.get("fake-api"), &[])
            .is_ok());
    }

    /// `create_resuming(resume = true)` 真的把 `resume_args` 接到了
    /// `command` 后面——不是接到了别的地方，也不是原样漏掉。
    ///
    /// 用 `sh -c '... "$@"' --` 当探针：命令行最后追加的参数会变成 `$@`，
    /// 原样打到屏幕上。`resume = false` 时不该多出这一截。
    fn resume_probe_profile() -> Profile {
        Profile::from_toml(&crate::sys::testing::toml_with_sh(
            r#"
            name = "resume-probe"
            command = ["/bin/sh", "-c", "printf 'ARGS=[%s]\n' \"$*\"; sleep 5", "--"]
            is_agent = false
            resume_args = ["marker-arg"]
            "#,
        ))
        .unwrap()
    }

    #[test]
    fn create_resuming_with_resume_true_appends_resume_args() {
        let tmp = tempfile::tempdir().unwrap();
        let mgr = SessionManager::new();
        mgr.register_profile(resume_probe_profile());

        let id = mgr
            .create_resuming(tmp.path(), "resume-probe", None, &[], true, None, None)
            .unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let text = mgr.screen_text_for_test(id);
            if text.contains("ARGS=[marker-arg]") {
                break;
            }
            assert!(Instant::now() < deadline, "没看到追加的恢复参数：{text}");
            sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn create_resuming_with_resume_false_appends_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let mgr = SessionManager::new();
        mgr.register_profile(resume_probe_profile());

        let id = mgr
            .create_resuming(tmp.path(), "resume-probe", None, &[], false, None, None)
            .unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let text = mgr.screen_text_for_test(id);
            if text.contains("ARGS=[]") {
                break;
            }
            assert!(
                !text.contains("marker-arg"),
                "resume = false 不该带上恢复参数：{text}"
            );
            assert!(Instant::now() < deadline, "没看到探针输出：{text}");
            sleep(Duration::from_millis(50));
        }
    }

    /// 回显参数的探针 profile，同时声明了按 id 指定和按 id 接回两组参数，
    /// 外加一组 `--continue` 式的 `resume_args`——好在屏幕上看清到底接了哪一组。
    fn echo_id_profile() -> Profile {
        Profile::from_toml(&crate::sys::testing::toml_with_sh(
            r#"
            name = "echo-id"
            command = ["/bin/sh", "-c", "echo \"ARGS $*\"; sleep 30", "sh"]
            is_agent = false
            resume_args = ["--continue"]
            session_id_args = ["--session-id", "{id}"]
            resume_id_args = ["--resume", "{id}"]
            "#,
        ))
        .unwrap()
    }

    #[test]
    fn new_session_gets_a_conversation_id_and_passes_it() {
        let tmp = tempfile::tempdir().unwrap();
        let mgr = SessionManager::new();
        mgr.register_profile(echo_id_profile());

        let id = mgr.create(tmp.path(), "echo-id", None, &[]).unwrap();
        let conv = mgr.conversation_of(id).expect("应当分配 id");
        assert_eq!(conv.len(), 36, "该是一个 UUID：{conv}");
        wait_for_screen(&mgr, id, &format!("ARGS --session-id {conv}"));
    }

    #[test]
    fn resuming_with_a_conversation_uses_resume_id_args_and_keeps_the_id() {
        let tmp = tempfile::tempdir().unwrap();
        let mgr = SessionManager::new();
        mgr.register_profile(echo_id_profile());

        let id = mgr
            .create_resuming(tmp.path(), "echo-id", None, &[], false, None, Some("abc"))
            .unwrap();
        wait_for_screen(&mgr, id, "ARGS --resume abc");
        assert_eq!(mgr.conversation_of(id).as_deref(), Some("abc"));
        let text = mgr.screen_text_for_test(id);
        assert!(
            !text.contains("--session-id"),
            "接回时不该再新起 id：{text}"
        );
        assert!(!text.contains("--continue"), "有 id 就不该按目录猜：{text}");
    }

    /// 没记下 id 的旧会话走 `--continue`：这一条**不能**同时带
    /// `--session-id`（claude 不让两个一起给），所以它这回没有 id。
    #[test]
    fn resuming_without_a_conversation_continues_and_has_no_id() {
        let tmp = tempfile::tempdir().unwrap();
        let mgr = SessionManager::new();
        mgr.register_profile(echo_id_profile());

        let id = mgr
            .create_resuming(tmp.path(), "echo-id", None, &[], true, None, None)
            .unwrap();
        wait_for_screen(&mgr, id, "ARGS --continue");
        assert_eq!(mgr.conversation_of(id), None);
        let text = mgr.screen_text_for_test(id);
        assert!(!text.contains("--session-id"), "{text}");
    }

    #[test]
    fn profile_without_id_args_has_no_conversation() {
        let tmp = tempfile::tempdir().unwrap();
        let mgr = SessionManager::new();
        mgr.register_profile(resume_probe_profile());

        let id = mgr.create(tmp.path(), "resume-probe", None, &[]).unwrap();
        assert_eq!(mgr.conversation_of(id), None);
        // 不声明 id 参数的 profile，就算硬塞一个 id 也不接——没处放。
        let id2 = mgr
            .create_resuming(
                tmp.path(),
                "resume-probe",
                None,
                &[],
                false,
                None,
                Some("abc"),
            )
            .unwrap();
        assert_eq!(mgr.conversation_of(id2), None);
        wait_for_screen(&mgr, id2, "ARGS=[]");
    }

    #[test]
    fn persisted_record_carries_conversation_and_flags() {
        let tmp = tempfile::tempdir().unwrap();
        let sock = tmp.path().join("daemon.sock");
        let record_path = crate::last_sessions::last_sessions_path_for_socket(&sock);

        let mgr = SessionManager::new();
        mgr.set_last_sessions_path(record_path.clone());
        mgr.register_profile(echo_id_profile());

        let proj = tempfile::tempdir().unwrap();
        let id = mgr.create(proj.path(), "echo-id", None, &[]).unwrap();
        let conv = mgr.conversation_of(id).unwrap();
        // 提交过一句话才记 id（见 `unsubmitted_session_records_no_conversation_id`）。
        mgr.send_input(id, "").unwrap();
        mgr.persist_last_sessions_with(&RestartMarks::default());

        // 普通落盘：带 id，不带标记。
        let recs = crate::last_sessions::load(&record_path);
        assert_eq!(recs.len(), 1);
        assert_eq!(recs[0].conversation_id.as_deref(), Some(conv.as_str()));
        assert!(!recs[0].interrupted);
        assert_eq!(recs[0].handoff, None);

        let marks = RestartMarks {
            interrupted: [id].into_iter().collect(),
            handoffs: [(id, PathBuf::from("/tmp/h.md"))].into_iter().collect(),
            ..Default::default()
        };
        mgr.persist_last_sessions_with(&marks);

        let recs = crate::last_sessions::load(&record_path);
        assert_eq!(recs.len(), 1);
        assert_eq!(recs[0].conversation_id.as_deref(), Some(conv.as_str()));
        assert!(recs[0].interrupted);
        assert_eq!(recs[0].handoff, Some(PathBuf::from("/tmp/h.md")));
    }

    /// 开了会话却一句话都没提交过：agent 那边没有这段对话，记下 id 重启后
    /// `--resume` 只会扑空。所以没提交过的记 `None`，按过回车之后才记。
    #[test]
    fn unsubmitted_session_records_no_conversation_id() {
        let tmp = tempfile::tempdir().unwrap();
        let sock = tmp.path().join("daemon.sock");
        let record_path = crate::last_sessions::last_sessions_path_for_socket(&sock);

        let mgr = SessionManager::new();
        mgr.set_last_sessions_path(record_path.clone());
        mgr.register_profile(echo_id_profile());

        let proj = tempfile::tempdir().unwrap();
        let id = mgr.create(proj.path(), "echo-id", None, &[]).unwrap();
        let conv = mgr.conversation_of(id).unwrap();

        // 只打字不回车也不算提交。
        mgr.send_input(id, "hello").unwrap();
        mgr.persist_last_sessions_with(&RestartMarks::default());
        let recs = crate::last_sessions::load(&record_path);
        assert_eq!(recs[0].conversation_id, None, "没提交过不该记 id");

        mgr.send_input(id, "").unwrap();
        mgr.persist_last_sessions_with(&RestartMarks::default());
        let recs = crate::last_sessions::load(&record_path);
        assert_eq!(recs[0].conversation_id.as_deref(), Some(conv.as_str()));
    }

    /// 按 id 接回的会话，对话本来就有：不用再提交一句，id 照记不误——
    /// 不然接回来没碰过的会话，下次重启就接不回了。
    #[test]
    fn a_session_resumed_by_id_records_its_id_without_new_input() {
        let tmp = tempfile::tempdir().unwrap();
        let sock = tmp.path().join("daemon.sock");
        let record_path = crate::last_sessions::last_sessions_path_for_socket(&sock);

        let mgr = SessionManager::new();
        mgr.set_last_sessions_path(record_path.clone());
        mgr.register_profile(echo_id_profile());

        let proj = tempfile::tempdir().unwrap();
        mgr.create_resuming(proj.path(), "echo-id", None, &[], false, None, Some("abc"))
            .unwrap();
        let recs = crate::last_sessions::load(&record_path);
        assert_eq!(recs[0].conversation_id.as_deref(), Some("abc"));
    }

    /// 同 `echo_id_profile`，另外声明了 agent 自己的对话文件，放在 `files` 下。
    fn echo_id_file_profile(files: &Path) -> Profile {
        let tmpl = files.join("{pid}.json");
        let toml = format!(
            r#"
            name = "echo-id-file"
            command = ["/bin/sh", "-c", "echo \"ARGS $*\"; sleep 30", "sh"]
            is_agent = false
            resume_args = ["--continue"]
            session_id_args = ["--session-id", "{{id}}"]
            resume_id_args = ["--resume", "{{id}}"]
            conversation_file = '{}'
            conversation_file_key = "sessionId"
            "#,
            tmpl.display()
        );
        Profile::from_toml(&crate::sys::testing::toml_with_sh(&toml)).unwrap()
    }

    /// 替 agent 写它那份对话文件。
    fn write_agent_file(mgr: &SessionManager, id: u32, files: &Path, dir: &Path, conv: &str) {
        let pid = mgr.pid_for_test(id).expect("要有进程号");
        let body = serde_json::json!({
            "pid": pid,
            "sessionId": conv,
            "cwd": dir.display().to_string(),
            "kind": "interactive",
        });
        std::fs::write(files.join(format!("{pid}.json")), body.to_string()).unwrap();
    }

    /// `--continue` 接回来的会话，dct 起它时不知道 id；agent 自己的文件里有，
    /// 落盘时就该读回来、记下——下次重启才能按 id 接回，不再按目录猜。
    /// 它接的是一段早就有的对话，不用等用户再提交一句。
    #[test]
    fn a_continued_session_records_the_id_learned_from_the_agent_file() {
        let tmp = tempfile::tempdir().unwrap();
        let files = tempfile::tempdir().unwrap();
        let record_path =
            crate::last_sessions::last_sessions_path_for_socket(&tmp.path().join("daemon.sock"));
        let mgr = SessionManager::new();
        mgr.set_last_sessions_path(record_path.clone());
        mgr.register_profile(echo_id_file_profile(files.path()));

        let proj = tempfile::tempdir().unwrap();
        let id = mgr
            .create_resuming(proj.path(), "echo-id-file", None, &[], true, None, None)
            .unwrap();
        wait_for_screen(&mgr, id, "ARGS --continue");
        assert_eq!(mgr.conversation_of(id), None);

        // 文件还没写：照旧没有 id，也不报错。
        mgr.persist_last_sessions_with(&RestartMarks::default());
        assert_eq!(crate::last_sessions::load(&record_path)[0].conversation_id, None);

        write_agent_file(&mgr, id, files.path(), proj.path(), "learned-1");
        mgr.persist_last_sessions_with(&RestartMarks::default());
        let recs = crate::last_sessions::load(&record_path);
        assert_eq!(recs[0].conversation_id.as_deref(), Some("learned-1"));
        assert_eq!(mgr.conversation_of(id).as_deref(), Some("learned-1"));
    }

    /// 在 agent 里换了对话（`/clear`、`/resume`），它的文件跟着变；下一次落盘
    /// 要换成新的 id，不能还抱着 dct 起会话时给的那个。
    #[test]
    fn an_id_change_in_the_agent_file_replaces_the_old_one() {
        let tmp = tempfile::tempdir().unwrap();
        let files = tempfile::tempdir().unwrap();
        let record_path =
            crate::last_sessions::last_sessions_path_for_socket(&tmp.path().join("daemon.sock"));
        let mgr = SessionManager::new();
        mgr.set_last_sessions_path(record_path.clone());
        mgr.register_profile(echo_id_file_profile(files.path()));

        let proj = tempfile::tempdir().unwrap();
        let id = mgr.create(proj.path(), "echo-id-file", None, &[]).unwrap();
        let first = mgr.conversation_of(id).unwrap();
        wait_for_screen(&mgr, id, &format!("ARGS --session-id {first}"));
        mgr.send_input(id, "").unwrap();
        write_agent_file(&mgr, id, files.path(), proj.path(), &first);
        mgr.persist_last_sessions_with(&RestartMarks::default());
        assert_eq!(
            crate::last_sessions::load(&record_path)[0].conversation_id.as_deref(),
            Some(first.as_str())
        );

        write_agent_file(&mgr, id, files.path(), proj.path(), "after-clear");
        mgr.persist_last_sessions_with(&RestartMarks::default());
        assert_eq!(
            crate::last_sessions::load(&record_path)[0].conversation_id.as_deref(),
            Some("after-clear")
        );
    }

    /// 文件对不上（别的目录的窗口）就不信它，手上的 id 照旧。
    #[test]
    fn an_agent_file_for_another_directory_is_ignored() {
        let tmp = tempfile::tempdir().unwrap();
        let files = tempfile::tempdir().unwrap();
        let record_path =
            crate::last_sessions::last_sessions_path_for_socket(&tmp.path().join("daemon.sock"));
        let mgr = SessionManager::new();
        mgr.set_last_sessions_path(record_path.clone());
        mgr.register_profile(echo_id_file_profile(files.path()));

        let proj = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let id = mgr.create(proj.path(), "echo-id-file", None, &[]).unwrap();
        let first = mgr.conversation_of(id).unwrap();
        wait_for_screen(&mgr, id, &format!("ARGS --session-id {first}"));
        mgr.send_input(id, "").unwrap();
        write_agent_file(&mgr, id, files.path(), elsewhere.path(), "not-mine");
        mgr.persist_last_sessions_with(&RestartMarks::default());
        assert_eq!(
            crate::last_sessions::load(&record_path)[0].conversation_id.as_deref(),
            Some(first.as_str())
        );
    }

    /// `--continue` 接不回（claude 拒绝、马上退出）：进程已经不在了，就算
    /// 留着一份它的文件也不读——不能把一个死掉的进程的 id 记成可以接回的。
    /// 万一进程活着那一瞬间写下了一个接不回的 id，重启时按 id 接回会马上
    /// 退出，由 `daemon::tests::a_session_whose_conversation_is_gone_is_restarted_fresh_and_reported`
    /// 那条路换成新开的会话。
    #[test]
    fn a_failed_continue_learns_nothing_from_a_leftover_file() {
        let tmp = tempfile::tempdir().unwrap();
        let files = tempfile::tempdir().unwrap();
        let record_path =
            crate::last_sessions::last_sessions_path_for_socket(&tmp.path().join("daemon.sock"));
        let mgr = SessionManager::new();
        mgr.set_last_sessions_path(record_path.clone());
        let tmpl = files.path().join("{pid}.json");
        let toml = format!(
            r#"
            name = "continue-fails"
            command = ["/bin/sh", "-c", "echo refused; exit 1", "sh"]
            is_agent = false
            resume_args = ["--continue"]
            session_id_args = ["--session-id", "{{id}}"]
            resume_id_args = ["--resume", "{{id}}"]
            conversation_file = '{}'
            conversation_file_key = "sessionId"
            "#,
            tmpl.display()
        );
        mgr.register_profile(Profile::from_toml(&crate::sys::testing::toml_with_sh(&toml)).unwrap());

        let proj = tempfile::tempdir().unwrap();
        let id = mgr
            .create_resuming(proj.path(), "continue-fails", None, &[], true, None, None)
            .unwrap();
        write_agent_file(&mgr, id, files.path(), proj.path(), "dead-one");
        let deadline = Instant::now() + Duration::from_secs(5);
        while mgr.liveness(id) != Liveness::Ended(EndedHow::ExitedOnItsOwn) {
            assert!(Instant::now() < deadline, "探针没退出");
            sleep(Duration::from_millis(20));
        }
        mgr.persist_last_sessions_with(&RestartMarks::default());
        assert_eq!(mgr.conversation_of(id), None);
        for r in crate::last_sessions::load(&record_path) {
            assert_eq!(r.conversation_id, None);
        }
    }

    /// 能按 id 接回、却没声明对话文件的 profile：`--continue` 接回的会话
    /// 照旧没 id（以前就是这样），不受影响。
    #[test]
    fn a_continued_session_without_an_agent_file_still_has_no_id() {
        let tmp = tempfile::tempdir().unwrap();
        let record_path =
            crate::last_sessions::last_sessions_path_for_socket(&tmp.path().join("daemon.sock"));
        let mgr = SessionManager::new();
        mgr.set_last_sessions_path(record_path.clone());
        mgr.register_profile(echo_id_profile());

        let proj = tempfile::tempdir().unwrap();
        let id = mgr
            .create_resuming(proj.path(), "echo-id", None, &[], true, None, None)
            .unwrap();
        wait_for_screen(&mgr, id, "ARGS --continue");
        mgr.persist_last_sessions_with(&RestartMarks::default());
        assert_eq!(crate::last_sessions::load(&record_path)[0].conversation_id, None);
    }

    /// 一个没声明 `resume_args` 的 profile，`resume = true` 也不该凭空
    /// 长出参数来——`create()`（走的是 `resume = false`）和这条路唯一的
    /// 差别只在于「这个 profile 自己声明过什么」。
    #[test]
    fn a_profile_without_resume_args_is_unaffected_by_the_resume_flag() {
        let proj = init_repo();
        let mgr = SessionManager::new();
        mgr.register_profile(fake_agent());

        let id = mgr
            .create_resuming(proj.path(), "fake", None, &[], true, None, None)
            .unwrap();
        // `fake_agent()` 的 command 就是 `["cat"]`：如果 resume_args 被
        // 凭空加上了什么，`cat` 会因为收到一个不存在的文件名参数而报错
        // 退出，会话活不过这次探测。
        sleep(Duration::from_millis(200));
        assert_eq!(state_of(&mgr, id), SessionState::Working);
    }

    /// `create`/`stop`/`prune` 改变会话集合时，`last-sessions.toml` 要
    /// 跟着更新；`tick()` 不写这份文件（见 `persist_last_sessions` 的
    /// 文档），所以这里全程不调用 `tick()`。
    #[test]
    fn creating_and_stopping_rewrites_the_last_sessions_record() {
        let tmp = tempfile::tempdir().unwrap();
        let sock = tmp.path().join("daemon.sock");
        let record_path = crate::last_sessions::last_sessions_path_for_socket(&sock);

        let mgr = SessionManager::new();
        mgr.set_last_sessions_path(record_path.clone());
        mgr.register_profile(fake_agent());

        let proj = init_repo();
        let id = mgr
            .create(proj.path(), "fake", empty_secrets(), &[])
            .unwrap();

        let recs = crate::last_sessions::load(&record_path);
        assert_eq!(recs.len(), 1, "建完一个会话，清单里该有一条");
        assert_eq!(recs[0].profile, "fake");
        assert_eq!(recs[0].dir, proj.path());

        mgr.stop(id).unwrap();
        let recs = crate::last_sessions::load(&record_path);
        assert!(recs.is_empty(), "停掉之后不该再出现在活着的清单里");
    }

    /// **钉住这次修复本身**：`last_active` 必须跟着真的使用走，不是跟着
    /// 「谁建得晚」走。
    ///
    /// 场景：同一个目录 + profile 下，A 先建，B 后建；但 A 之后被真的用过
    /// （`send_input`），B 建完就晾在那没人碰。`--continue` 接的是 claude
    /// 自己最后写过的那份对话——也就是 A 的——所以恢复时该继续的是 A，
    /// 不是「看起来更年轻」的 B。
    ///
    /// 只按创建时间盖章的旧实现会让这条测试失败：那种写法下 B 的
    /// `last_active` 永远比 A 晚（它确实建得更晚），`group_for_resume`
    /// 会错误地选中 B。
    #[test]
    fn a_session_used_more_recently_outranks_a_newer_but_idle_one() {
        let tmp = tempfile::tempdir().unwrap();
        let sock = tmp.path().join("daemon.sock");
        let record_path = crate::last_sessions::last_sessions_path_for_socket(&sock);

        let mgr = SessionManager::new();
        mgr.set_last_sessions_path(record_path.clone());
        mgr.register_profile(fake_agent());

        let proj = init_repo();
        // A：先建。
        let id_a = mgr
            .create(proj.path(), "fake", empty_secrets(), &[])
            .unwrap();
        sleep(Duration::from_millis(20));
        // B：后建。这一刻起，如果什么都不发生，B 就是「更晚被用过」的那个
        // ——这条测试要证明的正是：只要 A 之后被真的用过，这个默认就会
        // 被推翻。
        let id_b = mgr
            .create(proj.path(), "fake", empty_secrets(), &[])
            .unwrap();
        let after_b_created = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        sleep(Duration::from_millis(20));

        // A 之后被真的用过：这一下应该把它的 `last_active` 刷新到
        // `after_b_created` 之后。**但只更新内存**——`send_input` 不落盘
        // （这正是这次修复要守住的纪律），所以磁盘上的清单这一刻还是
        // `create(id_b)` 那次留下的旧快照。
        mgr.send_input(id_a, "继续").unwrap();

        // 逼一次真正的落盘：随便在别的目录建一个第三方会话——`create()`
        // 会把此刻所有活着的会话（含 A 已经刷新过的 `last_active`）整份
        // 重写进清单。选一个跟 A/B 完全不搭界的目录，不去干扰要测的那个
        // `(dir, profile)` 分组。
        let other_proj = init_repo();
        mgr.create(other_proj.path(), "fake", empty_secrets(), &[])
            .unwrap();

        let recs: Vec<_> = crate::last_sessions::load(&record_path)
            .into_iter()
            .filter(|r| r.dir == proj.path())
            .collect();
        assert_eq!(recs.len(), 2);
        assert!(
            recs.iter()
                .all(|r| r.profile == "fake" && r.dir == proj.path()),
            "两条记录该是同一个 (dir, profile) 分组：{recs:?}"
        );

        // 不靠 id（清单里根本不记 id）分辨谁是谁，靠「谁的 last_active
        // 晚于 B 刚建完那一刻」——只有真的被 `send_input` 碰过的那条
        // （也就是 A）该晚于这个时间戳。
        let touched: Vec<_> = recs
            .iter()
            .filter(|r| r.last_active > after_b_created)
            .collect();
        assert_eq!(
            touched.len(),
            1,
            "该只有一条（A）比 B 建完那一刻更新：{recs:?}"
        );

        let resume_flags = crate::last_sessions::group_for_resume(&recs);
        let winner = recs
            .iter()
            .zip(resume_flags.iter())
            .filter(|(_, &r)| r)
            .count();
        assert_eq!(winner, 1, "一组里只能有一条继续");
        let winning_record = recs
            .iter()
            .zip(resume_flags.iter())
            .find(|(_, &r)| r)
            .map(|(r, _)| r)
            .unwrap();
        assert!(
            winning_record.last_active > after_b_created,
            "被真的用过的那一条（A）才该继续，不是建得更晚但没人碰的那一条（B）：\
             记录={recs:?}，恢复判定={resume_flags:?}"
        );

        // 避免「id 分配了但没用上」的 clippy 警告，同时留一个交叉检查：
        // 两个 id 确实不同，测的是两个不同的会话。
        assert_ne!(id_a, id_b);
    }

    /// `tick()` 里 Working → Idle 那一跳要把刷新过的 `last_active` 真的
    /// 落盘——不然「干完一轮活」这个信号只活在内存里，daemon 万一在这之后、
    /// 下一次 create/stop/kill/prune 之前被重启，磁盘上的清单还是这个
    /// 会话建号那一刻的旧时间戳，`group_for_resume` 就看不到它真的被用
    /// 过。这条测试全程不调用 `create`/`stop`/`kill`/`prune`——只有
    /// `create()` 建号那一次写过盘，之后能让清单里的时间戳往前走的，
    /// 只能是 `tick()` 自己。
    #[test]
    fn tick_persists_the_refreshed_last_active_on_working_to_idle() {
        let tmp = tempfile::tempdir().unwrap();
        let sock = tmp.path().join("daemon.sock");
        let record_path = crate::last_sessions::last_sessions_path_for_socket(&sock);

        let repo = init_repo();
        let m = SessionManager::new();
        m.set_last_sessions_path(record_path.clone());
        m.register_profile(finishing_agent());
        let id = m
            .create(repo.path(), "finishing", empty_secrets(), &[])
            .unwrap();

        let after_create = crate::last_sessions::load(&record_path)[0].last_active;

        // `finishing_agent` 自己按时间线走到 Idle（见它的文档），不需要
        // 真的送一句话——这条测试只关心 Working → Idle 这一跳本身，
        // 不关心起名。
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            m.tick();
            if state_of(&m, id) == SessionState::Idle {
                break;
            }
            assert!(Instant::now() < deadline, "一直没进 Idle");
            sleep(Duration::from_millis(20));
        }

        let after_idle = crate::last_sessions::load(&record_path)[0].last_active;
        assert!(
            after_idle > after_create,
            "Working → Idle 之后，落盘的 last_active 该比建号时新：{after_create} → {after_idle}"
        );
    }

    /// **钉住 review 之后补上的节流**：一次全屏重绘能让状态在
    /// Working/Idle 之间来回抖，`classify()` 分不清「真的空闲了」和
    /// 「画面被重绘吞了一帧」。没有防抖的话，这种抖动会让 `tick()`
    /// 每检测到一次 Working → Idle 就落一次盘，最坏能到每秒 5 次——
    /// 正是这个模块从第一天起就要避免的「贴着 tick() 节奏做磁盘 IO」。
    ///
    /// 用一个不停在 `WORK`/`READY` 之间自己来回切换的 profile（不需要
    /// 任何用户输入，纯靠屏幕内容驱动 `classify()`）制造这种抖动，在
    /// 防抖窗口内反复 `tick()`，落盘的时间戳必须原地不动；窗口过了之后
    /// 再抖一次，才允许它往前走一格。
    #[test]
    fn a_flickering_screen_does_not_flood_the_disk_with_writes() {
        let tmp = tempfile::tempdir().unwrap();
        let sock = tmp.path().join("daemon.sock");
        let record_path = crate::last_sessions::last_sessions_path_for_socket(&sock);

        let flickering = Profile::from_toml(&crate::sys::testing::toml_with_sh(r#"
            name = "flickering"
            command = ["/bin/sh", "-c", 'while true; do printf "\033[2J\033[HWORK\n"; sleep 0.05; printf "\033[2J\033[HREADY\n"; sleep 0.05; done']
            is_agent = true
            idle_pattern = "READY"
            "#),
        )
        .unwrap();

        let repo = init_repo();
        let m = SessionManager::new();
        m.set_last_sessions_path(record_path.clone());
        let id = m
            .create(repo.path(), "flickering", empty_secrets(), &[flickering])
            .unwrap();

        // 等它第一次真的翻到 Idle 过一次——这一下必然落盘（第一次没有
        // 「上次」可比），之后的抖动才是这条测试真正要验的部分。
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            m.tick();
            if state_of(&m, id) == SessionState::Idle {
                break;
            }
            assert!(Instant::now() < deadline, "一直没进 Idle");
            sleep(Duration::from_millis(10));
        }
        let first = crate::last_sessions::load(&record_path)[0].last_active;

        // 接下来 1 秒之内疯狂 tick()——屏幕在这期间会在 WORK/READY 之间
        // 来回抖好几十次，每一次「翻到 Idle」按旧实现都会触发一次落盘。
        // 防抖窗口是 2 秒，这 1 秒之内落盘的时间戳必须纹丝不动。
        let keep_ticking_until = Instant::now() + Duration::from_millis(1000);
        while Instant::now() < keep_ticking_until {
            m.tick();
            sleep(Duration::from_millis(10));
        }
        let after_flicker = crate::last_sessions::load(&record_path)[0].last_active;
        assert_eq!(
            after_flicker, first,
            "防抖窗口内的抖动不该产生新的落盘：{first} → {after_flicker}"
        );

        // 窗口过了（防抖是 2 秒，上面已经过了 1 秒，再等够）之后再抖一次，
        // 时间戳才允许往前走——证明这不是「永远冻结」，只是节流。
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            m.tick();
            let now = crate::last_sessions::load(&record_path)[0].last_active;
            if now > first {
                break;
            }
            assert!(Instant::now() < deadline, "窗口过了之后应该能再落一次盘");
            sleep(Duration::from_millis(10));
        }
    }

    /// **钉住 review 之后补上的修复**：一个自己崩掉的会话（tick() 的
    /// `vanished` 分支，不是 `stop()`/`kill()`）不落盘的话，会带着崩溃前
    /// 最后一刻的 `last_active` 继续赖在清单里，直到下一次
    /// create/stop/kill/prune 才被冲掉。同一个 `(dir, profile)` 下如果
    /// 还有一个真正活着、但没那么晚才动过的会话，`group_for_resume` 会去
    /// 比一个死会话的旧时间戳——死的那个反而可能赢，daemon 重启时把
    /// `--continue` 接给一个已经不存在的会话，活着的那个倒要重新开始。
    ///
    /// 场景：A 先建（一直活着），B 后建（记录下来的时间天然比 A 晚），
    /// 然后 B 自己崩了（进程退出，不是被 `stop`/`kill`）。`tick()` 必须
    /// 在检测到这次崩溃的同一刻把清单重写掉，让 B 从「活着的会话」里
    /// 彻底消失——而不是留着一个比 A 更新、却已经不存在的条目。
    #[test]
    fn a_session_that_crashes_later_does_not_outrank_a_live_one() {
        let tmp = tempfile::tempdir().unwrap();
        let sock = tmp.path().join("daemon.sock");
        let record_path = crate::last_sessions::last_sessions_path_for_socket(&sock);

        let mgr = SessionManager::new();
        mgr.set_last_sessions_path(record_path.clone());
        let proj = init_repo();

        // A：一直活着的会话（cat，不会自己退出）。
        let id_a = mgr
            .create(proj.path(), "fake", None, &[fake_agent()])
            .unwrap();
        sleep(Duration::from_millis(30));

        // B：跟 A 同一个 (dir, profile)，但命令会自己很快退出——模拟
        // 「用到 11 点，然后崩了」。**故意用同一个 profile 名字「fake」**：
        // `resolve_profile` 先查调用方传进来的 `profiles` 切片，同一个
        // manager 上两次 `create` 各自带一份不同的 `Profile` 定义，记录
        // 下来的 `profile` 字符串照样相同——这正是 `group_for_resume`
        // 要按 `(dir, profile)` 分组、认成"同一组"的场景。
        let crashing = Profile::from_toml(&crate::sys::testing::toml_with_sh(
            r#"
            name = "fake"
            command = ["/bin/sh", "-c", "exit 1"]
            is_agent = true
            "#,
        ))
        .unwrap();
        let id_b = mgr.create(proj.path(), "fake", None, &[crashing]).unwrap();

        // 崩之前，B 确实是刚被建出来、比 A 新——这一步的落盘（`create()`
        // 触发的那次）如实反映了「B 此刻是更新的那个」，这本身没有错。
        let before_crash = crate::last_sessions::load(&record_path);
        assert_eq!(before_crash.len(), 2, "B 崩溃之前，两条都该在清单里");

        // 等 B 自己退出（`/bin/sh -c "exit 1"` 几乎立刻结束），然后跑
        // tick() 去发现它——这是 `vanished` 分支，不是 `stop`/`kill`。
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            mgr.tick();
            if is_gone(&mgr, id_b) {
                break;
            }
            assert!(Instant::now() < deadline, "B 应该已经自己退出了");
            sleep(Duration::from_millis(20));
        }

        // 崩溃这一刻必须已经把清单重写过：B 不该再出现，A 还活着、还在。
        let after_crash = crate::last_sessions::load(&record_path);
        assert_eq!(
            after_crash.len(),
            1,
            "B 崩溃之后，清单里不该再留着它的旧时间戳：{after_crash:?}"
        );
        assert_eq!(after_crash[0].dir, proj.path());
        assert_eq!(after_crash[0].profile, "fake");

        // 分组判定：清单里只剩 A 了，它自然拿到「继续」——不存在跟一个
        // 已经死掉、却还留着更新时间戳的 B 抢的问题。
        let flags = crate::last_sessions::group_for_resume(&after_crash);
        assert_eq!(flags, vec![true]);

        assert_ne!(id_a, id_b);
        assert_eq!(state_of(&mgr, id_a), SessionState::Working, "A 应该还活着");
    }

    /// 没装过路径（`SessionManager::new()` 默认状态）的话，`create`/
    /// `stop` 都不该去碰任何文件——单元测试绝大多数都不设这个路径，
    /// 一旦哪天不小心变成默认写盘，会到处冒出意外的 `last-sessions.toml`。
    #[test]
    fn without_a_configured_path_nothing_is_written_to_disk() {
        let mgr = SessionManager::new();
        mgr.register_profile(fake_agent());
        let proj = init_repo();
        let id = mgr
            .create(proj.path(), "fake", empty_secrets(), &[])
            .unwrap();
        mgr.stop(id).unwrap();
        // 没有路径就没有文件可读——这条测试的价值在于上面两步都没有 panic
        // 也没有把任何东西写到进程当前目录下。
    }

    // 下面两个测试踩的是同一块地雷：只要 profile 配了任意 pattern，create() 就把初始状态
    // 直接定成 Working（见 create() 里「有 pattern 才敢说干活中」那段注释）。所以「刚建完号
    // 就轮询等 Working」这个动作本身证明不了 tick() 的判定逻辑真的跑对了——它完全可能是撞上
    // 构造函数给的默认值退出循环的，tick() 一次都没被断言检验过。想让测试真的验到 tick()，
    // 断言目标得选 Idle、Unknown，或者「状态没被 tick 动过」这类够不到默认值的东西。
    // 这两个循环的 deadline 是 30 秒，不是 5 秒，而**这个数不是在断言速度**：
    // 它只防死等。5 秒那一版在全量并行跑里大约每三次红一次——93 个 session
    // 测试同时起真的 `/bin/sh` 子进程，子进程连被调度到执行 `clear` 的机会
    // 都排不上，而 `--test-threads=1` 跑四遍全绿。放宽是因为超时值本来就不是
    // 这条测试要验的性质；真卡住了 30 秒照样会红，只是慢一点知道。
    #[test]
    fn busy_pattern_marks_working_then_idle() {
        let tmp = tempfile::tempdir().unwrap();
        let proj = tmp.path().join("proj");
        std::fs::create_dir(&proj).unwrap();

        let mgr = SessionManager::new();
        mgr.register_profile(
            Profile::from_toml(&crate::sys::testing::toml_with_sh(r#"
                name = "busy-demo"
                command = ["/bin/sh", "-c", "echo esc to interrupt; sleep 1; printf '\\033[H\\033[2J'; echo done; sleep 5"]
                is_agent = false
                busy_pattern = "esc to interrupt"
                "#),
            )
            .unwrap(),
        );
        let secrets = SecretStore::load(&tmp.path().join("secrets.toml"));
        let id = mgr
            .create(&proj, "busy-demo", secrets.get("busy-demo"), &[])
            .unwrap();

        // 屏幕上有 busy 串 → 干活中
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            mgr.tick();
            if state_of(&mgr, id) == SessionState::Working {
                break;
            }
            assert!(Instant::now() < deadline, "busy 串在屏上就该是 Working");
            sleep(Duration::from_millis(50));
        }

        // 串消失 → 空闲
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            mgr.tick();
            if state_of(&mgr, id) == SessionState::Idle {
                break;
            }
            assert!(Instant::now() < deadline, "busy 串没了就该是 Idle");
            sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn busy_pattern_wins_over_idle_pattern() {
        let tmp = tempfile::tempdir().unwrap();
        let proj = tmp.path().join("proj");
        std::fs::create_dir(&proj).unwrap();

        let mgr = SessionManager::new();
        // 先只打出 IDLE，等一秒再把 BUSY 追加上去（不清屏，两个串同时留在屏幕上）。
        // 不能一开始就把 BUSY 和 IDLE 一起打出来：那样的话 create() 的默认初始状态
        // 已经是 Working（见上面那条注释），下面等 Working 的循环第一轮就会命中，
        // 根本没逼 tick() 真正算过一次——busy 优先于 idle 这条规则完全没被验证。
        // 先等出一次 Idle，就是先逼一次相对默认值的真实翻转，证明 tick() 确实跑过；
        // 然后 BUSY 追加上去必须翻回 Working，只有「busy_re 先判定」才会翻回去，
        // 如果实现改成先看 idle_re，屏上 IDLE 还在，状态会一直卡在 Idle 直到超时。
        mgr.register_profile(
            Profile::from_toml(&crate::sys::testing::toml_with_sh(
                r#"
                name = "both"
                command = ["/bin/sh", "-c", "echo IDLE; sleep 1; echo BUSY; sleep 5"]
                is_agent = false
                busy_pattern = "BUSY"
                idle_pattern = "IDLE"
                "#,
            ))
            .unwrap(),
        );
        let secrets = SecretStore::load(&tmp.path().join("secrets.toml"));
        let id = mgr.create(&proj, "both", secrets.get("both"), &[]).unwrap();

        // 只有 IDLE 在屏上 → Idle。这一步是相对 create() 默认值 Working 的真实翻转。
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            mgr.tick();
            if state_of(&mgr, id) == SessionState::Idle {
                break;
            }
            assert!(Instant::now() < deadline, "只有 IDLE 串时应该是 Idle");
            sleep(Duration::from_millis(50));
        }

        // BUSY 追加上去，IDLE 仍在屏上（两个串同时可见）→ 必须翻回 Working。
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            mgr.tick();
            if state_of(&mgr, id) == SessionState::Working {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "busy_pattern 必须压过 idle_pattern"
            );
            sleep(Duration::from_millis(50));
        }
    }

    /// 用户答完弹框，agent 接着干活——状态必须从「等你回答」翻回「干活中」。
    /// 以前 `tick()` 见到 Asking 就跳过整轮判定（那是给 Bridge 的 `ask_human`
    /// 留的口子），Asking 一旦进去就再也出不来。
    #[test]
    fn asking_flips_back_to_working_once_answered() {
        let tmp = tempfile::tempdir().unwrap();
        let proj = tmp.path().join("proj");
        std::fs::create_dir(&proj).unwrap();

        let mgr = SessionManager::new();
        mgr.register_profile(
            Profile::from_toml(&crate::sys::testing::toml_with_sh(
                r#"
                name = "asks"
                command = ["/bin/sh", "-c", 'echo ASK; sleep 1; printf "\033[2J\033[HBUSY"; sleep 5']
                is_agent = false
                ask_pattern = "ASK"
                busy_pattern = "BUSY"
                idle_pattern = "IDLE"
                "#,
            ))
            .unwrap(),
        );
        let secrets = SecretStore::load(&tmp.path().join("secrets.toml"));
        let id = mgr.create(&proj, "asks", secrets.get("asks"), &[]).unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            mgr.tick();
            if state_of(&mgr, id) == SessionState::Asking {
                break;
            }
            assert!(Instant::now() < deadline, "弹框屏应判 Asking");
            sleep(Duration::from_millis(50));
        }

        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            mgr.tick();
            if state_of(&mgr, id) == SessionState::Working {
                break;
            }
            assert!(Instant::now() < deadline, "答完弹框必须翻回 Working");
            sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn no_pattern_stays_unknown() {
        // shell 就是这种。以前它永远显示「干活中」，是明确的假信息。
        let tmp = tempfile::tempdir().unwrap();
        let proj = tmp.path().join("proj");
        std::fs::create_dir(&proj).unwrap();

        let mgr = SessionManager::new();
        mgr.register_profile(
            Profile::from_toml(&crate::sys::testing::toml_with_sh(
                r#"
                name = "quiet"
                command = ["/bin/sh", "-c", "sleep 5"]
                is_agent = false
                "#,
            ))
            .unwrap(),
        );
        let secrets = SecretStore::load(&tmp.path().join("secrets.toml"));
        let id = mgr
            .create(&proj, "quiet", secrets.get("quiet"), &[])
            .unwrap();

        assert_eq!(
            state_of(&mgr, id),
            SessionState::Unknown,
            "没 pattern 就别编状态"
        );
        for _ in 0..5 {
            mgr.tick();
            sleep(Duration::from_millis(20));
        }
        assert_eq!(
            state_of(&mgr, id),
            SessionState::Unknown,
            "tick 也不该把它改成 Working"
        );
    }

    #[test]
    fn screens_returns_entries_for_known_ids_and_skips_unknown() {
        let dir1 = tempfile::tempdir().unwrap();
        let dir2 = tempfile::tempdir().unwrap();
        let mgr = SessionManager::new();
        let id1 = mgr
            .create(dir1.path(), "shell", empty_secrets(), &[])
            .unwrap();
        let id2 = mgr
            .create(dir2.path(), "shell", empty_secrets(), &[])
            .unwrap();

        let entries = mgr.screens(&[id1, id2, 9999]);

        assert_eq!(entries.len(), 2, "9999 不存在，应该被跳过而不是报错");
        assert_eq!(entries[0].id, id1);
        assert_eq!(entries[1].id, id2);
        // 屏幕是 40 行的 vt100 缓冲，行数应该等于会话的行数
        assert_eq!(entries[0].lines.len(), 40);
    }

    #[test]
    fn spawn_failure_says_what_to_do_not_enoent() {
        let tmp = tempfile::tempdir().unwrap();
        let proj = tmp.path().join("proj");
        std::fs::create_dir(&proj).unwrap();

        let mgr = SessionManager::new();
        mgr.register_profile(
            Profile::from_toml("name = \"gone\"\ncommand = [\"/绝对不存在/x9\"]\n").unwrap(),
        );
        let secrets = SecretStore::load(&tmp.path().join("secrets.toml"));
        let err = mgr
            .create(&proj, "gone", secrets.get("gone"), &[])
            .unwrap_err();
        let code = err
            .downcast::<crate::proto::CodedError>()
            .expect("要带上错误码")
            .0;
        // 码里只有命令名，**结构上就没有地方**能塞进 ENOENT——
        // 这比原来靠断言字符串不含 "enoent" 强，那种断言只能拦住已知的写法。
        let ErrorCode::CannotStart(ref cmd) = code else {
            panic!("应当是「启动不了」这一类：{code:?}");
        };
        assert_eq!(cmd, "/绝对不存在/x9", "要点名是哪个命令");
        let line = crate::i18n::msg::error(crate::i18n::Lang::Zh, &code);
        assert!(line.contains("启动不了"), "要说人话：{line}");
        assert!(
            !line.to_lowercase().contains("enoent"),
            "别把系统错误码甩给用户：{line}"
        );
    }

    /// 造一个吐 N 行然后挂着的 shell 会话
    fn scrolling_session(mgr: &SessionManager, dir: &Path, n: usize) -> u32 {
        let mut p = fake_agent();
        p.is_agent = false;
        p.command = crate::sys::testing::sh_c(&format!(
            "i=1; while [ $i -le {n} ]; do echo line-$i; i=$((i+1)); done; sleep 30"
        ));
        mgr.register_profile(p.clone());
        mgr.create(dir, &p.name, empty_secrets(), &[]).unwrap()
    }

    /// 把收到的参数一行一个写进工作目录下的 `args.txt`，写完印一句 `DONE`。
    /// 不看屏幕：那段说明又长又是双宽字，在 120 列里会折行。
    fn note_probe_profile(note_args: &str) -> Profile {
        Profile::from_toml(&crate::sys::testing::toml_with_sh(&format!(
            r#"
            name = "note-probe"
            command = ["/bin/sh", "-c", "printf '[%s]\n' \"$@\" > args.txt; echo DONE; sleep 5", "sh"]
            is_agent = false
            session_id_args = ["--session-id", "{{id}}"]
            resume_id_args = ["--resume", "{{id}}"]
            {note_args}
            "#
        )))
        .unwrap()
    }

    fn probe_args(mgr: &SessionManager, id: u32, dir: &Path) -> String {
        wait_for_screen(mgr, id, "DONE");
        std::fs::read_to_string(dir.join("args.txt")).unwrap()
    }

    #[test]
    fn spawn_passes_the_peer_note_when_the_machine_name_is_known() {
        let tmp = tempfile::tempdir().unwrap();
        let mgr = SessionManager::new();
        mgr.set_machine_name(Some("Mac 2".into()));
        mgr.register_profile(note_probe_profile(r#"note_args = ["--note", "{note}"]"#));

        let id = mgr.create(tmp.path(), "note-probe", None, &[]).unwrap();
        let args = probe_args(&mgr, id, tmp.path());
        assert!(args.contains("[--note]"), "{args}");
        assert!(args.contains(&format!("是电脑「Mac 2」上的 {id} 号会话")), "{args}");
        assert!(args.contains("dct send \"Mac 2/#编号\""), "{args}");
        assert!(args.contains(&peer_note("Mac 2", id, crate::i18n::Lang::Zh)), "{args}");
    }

    #[test]
    fn spawn_passes_no_note_when_not_logged_in() {
        let tmp = tempfile::tempdir().unwrap();
        let mgr = SessionManager::new();
        mgr.register_profile(note_probe_profile(r#"note_args = ["--note", "{note}"]"#));

        let id = mgr.create(tmp.path(), "note-probe", None, &[]).unwrap();
        let args = probe_args(&mgr, id, tmp.path());
        assert!(!args.contains("--note"), "没登录不该交说明：{args}");
        assert!(!args.contains("dct send"), "{args}");
    }

    #[test]
    fn spawn_passes_no_note_for_a_profile_without_note_args() {
        let tmp = tempfile::tempdir().unwrap();
        let mgr = SessionManager::new();
        mgr.set_machine_name(Some("Mac 2".into()));
        mgr.register_profile(note_probe_profile(""));

        let id = mgr.create(tmp.path(), "note-probe", None, &[]).unwrap();
        let args = probe_args(&mgr, id, tmp.path());
        assert!(args.contains("[--session-id]"), "{args}");
        assert!(!args.contains("dct send"), "{args}");
    }

    #[test]
    fn a_resumed_session_also_gets_the_peer_note() {
        let tmp = tempfile::tempdir().unwrap();
        let mgr = SessionManager::new();
        mgr.set_machine_name(Some("Mac 2".into()));
        mgr.register_profile(note_probe_profile(r#"note_args = ["--note", "{note}"]"#));

        let id = mgr
            .create_resuming(tmp.path(), "note-probe", None, &[], false, None, Some("abc"))
            .unwrap();
        let args = probe_args(&mgr, id, tmp.path());
        assert!(args.contains("[--resume]\n[abc]\n[--note]"), "{args}");
        assert!(args.contains(&format!("是电脑「Mac 2」上的 {id} 号会话")), "{args}");
    }

    /// 声明了 `[quota] source = "statusline"` 的会话带上指向 `dct quota-hook` 的
    /// 设置；没声明的一个字都不多。
    #[cfg(unix)]
    #[test]
    fn spawn_adds_the_quota_hook_only_for_profiles_that_declare_it() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let mgr = SessionManager::new();
        mgr.set_pair_models_home(home.path().to_path_buf());
        mgr.register_profile(note_probe_profile(
            "[quota]\nsource = \"statusline\"\nargs = [\"--settings\", \"{settings}\"]",
        ));
        let id = mgr.create(tmp.path(), "note-probe", None, &[]).unwrap();
        let args = probe_args(&mgr, id, tmp.path());
        assert!(args.contains("[--settings]\n[{\"statusLine\":"), "{args}");
        assert!(args.contains("quota-hook 'note-probe'"), "{args}");
        assert!(args.contains(home.path().to_str().unwrap()), "{args}");

        mgr.register_profile(note_probe_profile(""));
        let other = tempfile::tempdir().unwrap();
        let id = mgr.create(other.path(), "note-probe", None, &[]).unwrap();
        let args = probe_args(&mgr, id, other.path());
        assert!(!args.contains("settings") && !args.contains("quota"), "{args}");
    }

    #[test]
    fn peer_note_names_the_machine_the_address_and_the_session() {
        use crate::i18n::Lang;
        let zh = peer_note("Mac 2", 7, Lang::Zh);
        let en = peer_note("Mac 2", 7, Lang::En);
        assert!(zh.contains("「Mac 2」上的 7 号会话"), "{zh}");
        assert!(zh.contains("dct send \"Mac 2/#编号\" \"内容\""), "{zh}");
        assert!(zh.contains("dct ps") && zh.contains("dct peers"), "{zh}");
        assert!(zh.contains("「[来自 …」"), "{zh}");
        assert!(zh.contains("dct task \"Mac 2/#编号\"") && zh.contains("dct done"), "{zh}");
        assert_eq!(zh.lines().count(), 7, "{zh}");
        assert!(en.contains("session 7") && en.contains("\"Mac 2\""), "{en}");
        assert!(en.contains("dct send \"Mac 2/#<number>\""), "{en}");
        assert!(en.contains("[来自 …"), "留言标记两种语言都一样：{en}");
        assert!(en.contains("dct task \"Mac 2/#<number>\"") && en.contains("dct done"), "{en}");
        assert_eq!(en.lines().count(), 7, "{en}");
        assert_ne!(zh, en);
    }

    fn wait_for_screen(mgr: &SessionManager, id: u32, needle: &str) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if mgr.screen_text_for_test(id).contains(needle) {
                return;
            }
            sleep(Duration::from_millis(50));
        }
        panic!("等不到 {needle}");
    }

    /// 等到画面不再变。
    ///
    /// `wait_for_screen` 看的是**文字**，而一行要等换行符到了才算一行。
    /// "line-60" 这几个字进屏幕和它后面那个换行符进屏幕，很可能是两次
    /// 不同的 pty 读——中间那一瞬间去取基准，基准就少数了一行，后面
    /// 所有"从基准到现在新增了几行"的判断全部偏一。整套测试一起跑、
    /// 机器忙的时候这个缝隙会被拉开，症状是 `new_lines` 多出恰好 1。
    fn wait_for_quiet(mgr: &SessionManager, id: u32) {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut last = mgr.screen_text_for_test(id);
        while Instant::now() < deadline {
            sleep(Duration::from_millis(100));
            let now = mgr.screen_text_for_test(id);
            if now == last {
                return;
            }
            last = now;
        }
        panic!("画面一直在变，等不到它安静下来");
    }

    #[test]
    fn typing_jumps_back_to_the_bottom() {
        let dir = init_repo();
        let mgr = SessionManager::new();
        let id = scrolling_session(&mgr, dir.path(), 100);
        wait_for_screen(&mgr, id, "line-100");

        mgr.scroll(id, ScrollBy::Rows(30)).unwrap();
        assert!(mgr.screen(id).unwrap().scroll.offset > 0);

        mgr.send_input(id, "x").unwrap();
        assert_eq!(
            mgr.screen(id).unwrap().scroll.offset,
            0,
            "一敲键就该回到底部，否则用户看不见自己打的字"
        );
    }

    #[test]
    fn resizing_jumps_back_to_the_bottom() {
        let dir = init_repo();
        let mgr = SessionManager::new();
        let id = scrolling_session(&mgr, dir.path(), 100);
        wait_for_screen(&mgr, id, "line-100");

        mgr.scroll(id, ScrollBy::Rows(30)).unwrap();
        mgr.resize(id, 40, 100).unwrap();
        assert_eq!(
            mgr.screen(id).unwrap().scroll.offset,
            0,
            "重排之后偏移的含义就失效了，只能回底"
        );
    }

    #[test]
    fn scroll_to_bottom_works() {
        let dir = init_repo();
        let mgr = SessionManager::new();
        let id = scrolling_session(&mgr, dir.path(), 100);
        wait_for_screen(&mgr, id, "line-100");

        mgr.scroll(id, ScrollBy::Rows(30)).unwrap();
        let st = mgr.scroll(id, ScrollBy::Bottom).unwrap();
        assert_eq!(st.offset, 0);
    }

    #[test]
    fn new_lines_counts_only_what_arrived_since_the_user_last_scrolled() {
        let dir = init_repo();
        let mgr = SessionManager::new();
        let mut p = fake_agent();
        p.is_agent = false;
        p.command = crate::sys::testing::sh_c(
            "i=1; while [ $i -le 60 ]; do echo line-$i; i=$((i+1)); done; \
             sleep 1; i=1; while [ $i -le 5 ]; do echo new-$i; i=$((i+1)); done; sleep 30",
        );
        mgr.register_profile(p.clone());
        let id = mgr
            .create(dir.path(), &p.name, empty_secrets(), &[])
            .unwrap();
        wait_for_screen(&mgr, id, "line-60");
        // 取基准之前必须让画面先停下来，理由见 `wait_for_quiet`。脚本在这
        // 60 行之后特意 `sleep 1`，那一秒就是留给这件事的。
        wait_for_quiet(&mgr, id);

        // 刚滚完，底下没有新东西
        let st = mgr.scroll(id, ScrollBy::Rows(20)).unwrap();
        assert_eq!(st.new_lines, 0);

        // 滚上去之后新行不会出现在当前视口里——vt100 会自动把偏移往上顶，
        // 让画面看起来"没动"（这正是 new_lines 存在的理由：界面得靠这个
        // 数字告诉用户"底下有你还没看过的东西"，屏幕内容本身根本不会变）。
        // 所以这里不能像别处那样等屏幕文字出现，只能等 scroll.new_lines
        // 本身涨到 5。
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let st = mgr.screen(id).unwrap().scroll;
            if st.new_lines == 5 {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "5 行新内容进来了，得数得出来，实际 new_lines={}",
                st.new_lines
            );
            sleep(Duration::from_millis(50));
        }

        // 用户再滚一次，计数重新归零
        let st = mgr.scroll(id, ScrollBy::Rows(1)).unwrap();
        assert_eq!(st.new_lines, 0);
    }

    #[test]
    fn scrolling_a_session_that_does_not_exist_says_so() {
        let mgr = SessionManager::new();
        assert!(mgr.scroll(999, ScrollBy::Rows(1)).is_err());
    }

    /// 旧守护进程发来的 JSON 没有 `tag` 这个字段。必须补成空串而不是
    /// 反序列化失败 —— 这正是本版**不升协议号**的全部依据（同 `scroll`
    /// 字段当初的做法，见 `proto.rs` 里那条注释）。
    #[test]
    fn session_info_without_a_tag_field_still_parses() {
        let old = r#"{"id":3,"profile":"claude","dir":"/w/a",
                      "state":"Idle","activity":"","is_agent":true}"#;
        let s: SessionInfo = serde_json::from_str(old).expect("旧 JSON 必须还能读");
        assert_eq!(s.tag, "", "缺字段补空串");
        assert_eq!(s.id, 3);
    }

    // ---- should_notify：三道门，全 AND ----

    /// 是 agent、有渠道，但用户还没说过话——刚创建、还停在启动画面上的
    /// 会话正是这样。这是三道门里唯一真会被踩到的坑，见 `should_notify`
    /// 自己的文档。
    #[test]
    fn a_brand_new_session_does_not_page_you() {
        assert!(!should_notify(true, true, true));
    }

    #[test]
    fn a_plain_shell_never_pages_you() {
        assert!(!should_notify(false, false, true));
    }

    #[test]
    fn no_channel_means_no_page() {
        assert!(!should_notify(true, false, false));
    }

    #[test]
    fn an_agent_you_have_talked_to_pages_you() {
        assert!(should_notify(true, false, true));
    }

    // ---- tick()：完整走一遍，钉住「刚开会话不该震手机」这件事 ----

    /// `create()` 之后立刻 `tick()`：假 profile 只声明 `busy_pattern`
    /// （真实 profile 的形状），没人跟它说过话，屏幕自然读成 Idle。
    /// 没有 `should_notify` 那道 `first_input` 门，这一跳会被误判成
    /// 「干完一轮活」，事件队列里会多出一条 `Stopped`——这正是
    /// 「每开一个会话手机就响一次」那个 bug 的样子。多 tick 几轮，
    /// 确认这件事不是运气好躲过了一次，而是稳定地不会发生。
    #[test]
    fn a_brand_new_session_does_not_wake_your_phone() {
        let repo = init_repo();
        let m = SessionManager::new();
        m.register_profile(busy_only_agent());
        let (tx, rx) = mpsc::channel();
        m.set_event_sink(tx);

        let id = m
            .create(repo.path(), "busy-only", empty_secrets(), &[])
            .unwrap();

        for _ in 0..5 {
            m.tick();
            assert!(
                rx.try_recv().is_err(),
                "会话 {id} 还没人说过话，队列里不该有任何事件"
            );
            sleep(Duration::from_millis(20));
        }
    }

    /// 用户真的说过话、agent 干完一轮活之后，`Stopped` 事件必须真的
    /// 送到队列里——上一条测试钉住「不该响」的那一半，这条钉住
    /// 「该响的时候真的响」的那一半，免得把三道门全改成恒假也能让
    /// 上一条测试通过。
    #[test]
    fn an_agent_that_finishes_a_real_turn_wakes_your_phone() {
        let repo = init_repo();
        let m = SessionManager::new();
        m.register_profile(finishing_agent());
        let (tx, rx) = mpsc::channel();
        m.set_event_sink(tx);

        let id = m
            .create(repo.path(), "finishing", empty_secrets(), &[])
            .unwrap();
        m.send_input(id, "修一下登录白屏").unwrap();
        m.send_input(id, "").unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            m.tick();
            if let Ok(ev) = rx.try_recv() {
                assert_eq!(ev.session, id);
                assert_eq!(ev.kind, EventKind::Stopped);
                break;
            }
            assert!(Instant::now() < deadline, "真正干完一轮活该震一次手机");
            sleep(Duration::from_millis(20));
        }
    }

    /// 派来的任务由派活的电脑说话，这里不响；任务结束之后用户接着用，就照常响。
    #[test]
    fn a_task_session_wakes_your_phone_only_once_you_take_it_over() {
        let repo = init_repo();
        let m = SessionManager::new();
        m.register_profile(finishing_agent());
        let (tx, rx) = mpsc::channel();
        m.set_event_sink(tx);
        let id = m.create_for_task(repo.path(), "finishing", empty_secrets(), &[], "k").unwrap();
        let round = |want: bool| {
            m.with_session(id, |s| {
                s.state = SessionState::Working;
                s.last_notified = None;
                Ok(())
            })
            .unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                m.tick();
                if m.list()[0].state == SessionState::Idle {
                    break;
                }
                assert!(Instant::now() < deadline);
                sleep(Duration::from_millis(20));
            }
            assert_eq!(rx.try_recv().is_ok(), want);
        };
        m.send_input(id, "做这件任务").unwrap();
        m.send_input(id, "").unwrap();
        round(false);
        m.task_over(id);
        round(false); // 交活的那一轮自己收尾，不算
        m.send_input(id, "再改一下").unwrap();
        m.send_input(id, "").unwrap();
        m.task_over(id);
        round(true);
    }

    /// I1：dct 替用户打字之前，会话要起来够久、终端已经交给 agent（不在行
    /// 模式）、并且连续空闲够久。codex 刚起来时屏幕看着空闲、键盘却还没被它
    /// 接管，那时打进去的回车会变成「换行」或者被吞掉。
    #[test]
    #[cfg(unix)]
    fn ready_for_keys_waits_for_settle_raw_mode_and_steady_idle() {
        let mk = |name: &str, script: &str| {
            Profile::from_toml(&crate::sys::testing::toml_with_sh(&format!(
                r#"
                name = "{name}"
                command = ["/bin/sh", "-c", '{script}', "sh"]
                is_agent = false
                idle_pattern = "IDLE"
                "#
            )))
            .unwrap()
        };
        let mgr = SessionManager::new();
        mgr.set_type_waits_for_test(
            Duration::from_millis(400),
            Duration::from_millis(400),
            Duration::from_millis(400),
        );
        mgr.register_profile(mk("raw-idle", "stty -icanon; printf IDLE; cat"));
        mgr.register_profile(mk("line-idle", "printf IDLE; cat"));
        let dir = tempfile::tempdir().unwrap();
        let raw = mgr.create(dir.path(), "raw-idle", None, &[]).unwrap();
        let line = mgr.create(dir.path(), "line-idle", None, &[]).unwrap();

        // 刚起来：谁都不行。
        mgr.tick();
        assert!(!mgr.ready_for_keys(raw));
        assert!(!mgr.ready_for_keys(line));

        let deadline = Instant::now() + Duration::from_secs(5);
        while !mgr.ready_for_keys(raw) {
            assert!(Instant::now() < deadline, "切成按键模式、空闲够久之后该能打字");
            mgr.tick();
            sleep(Duration::from_millis(50));
        }
        assert_eq!(state_of(&mgr, raw), SessionState::Idle);
        assert_eq!(state_of(&mgr, line), SessionState::Idle);
        assert!(
            !mgr.ready_for_keys(line),
            "一直停在行模式的终端，屏幕再像空闲也不能打"
        );

        // 忙起来又停下：空闲要重新攒够。
        mgr.with_session(raw, |s| {
            s.state = SessionState::Working;
            Ok(())
        })
        .unwrap();
        mgr.tick();
        mgr.with_session(raw, |s| {
            s.state = SessionState::Idle;
            Ok(())
        })
        .unwrap();
        mgr.tick();
        assert!(!mgr.ready_for_keys(raw), "刚从忙变闲，还不够久");
    }

    /// 派来的任务只在输入框真的出来之后才送：屏幕看着空闲、却停在登录或信任
    /// 文件夹上的，一个字都不能打。没写 `ready_pattern` 的永远不行。
    #[test]
    #[cfg(unix)]
    fn at_input_needs_to_see_the_input_box() {
        let mk = |name: &str, script: &str, ready: &str| {
            Profile::from_toml(&crate::sys::testing::toml_with_sh(&format!(
                r#"
                name = "{name}"
                command = ["/bin/sh", "-c", '{script}', "sh"]
                is_agent = false
                busy_pattern = "BUSY"
                {ready}
                "#
            )))
            .unwrap()
        };
        let mgr = SessionManager::new();
        mgr.set_type_waits_for_test(Duration::ZERO, Duration::ZERO, Duration::ZERO);
        let clock = fast_clock(&mgr);
        let ready = r#"ready_pattern = "BOX""#;
        mgr.register_profile(mk("login", "stty -icanon; printf LOGIN; cat", ready));
        mgr.register_profile(mk("plain", "stty -icanon; printf BOX; cat", ""));
        mgr.register_profile(mk("box", "stty -icanon; printf BOX; cat", ready));
        let dir = tempfile::tempdir().unwrap();
        let open = |p: &str| mgr.create_for_task(dir.path(), p, None, &[], p).unwrap();
        let (login, plain, boxed) = (open("login"), open("plain"), open("box"));
        let deadline = Instant::now() + Duration::from_secs(5);
        while !(mgr.at_input(boxed) && mgr.ready_for_keys(login) && mgr.ready_for_keys(plain)) {
            assert!(Instant::now() < deadline);
            *clock.lock().unwrap() += Duration::from_secs(1);
            mgr.tick();
            sleep(Duration::from_millis(50));
        }
        assert!(!mgr.at_input(login));
        assert!(!mgr.at_input(plain));
    }

    /// 测试自己拨的钟，只管「输入框连着看见了多久」。
    #[cfg(unix)]
    fn fast_clock(mgr: &SessionManager) -> Arc<Mutex<Instant>> {
        let now = Arc::new(Mutex::new(Instant::now()));
        let n = now.clone();
        mgr.set_box_clock_for_test(Arc::new(move || *n.lock().unwrap()));
        now
    }

    /// codex 先画输入框，一秒多之后才换成信任文件夹的画面（2027-01-01，0.180
    /// 实测）。要连着看见 5 秒；中间被盖住过，从头算。
    #[test]
    #[cfg(unix)]
    fn the_input_box_must_stay_for_a_while_without_a_break() {
        let mgr = SessionManager::new();
        mgr.set_type_waits_for_test(Duration::ZERO, Duration::ZERO, Duration::ZERO);
        let clock = fast_clock(&mgr);
        let script = r"stty -icanon -echo; printf BOX; read -r a; printf '\\033[2J\\033[HTRUST'; read -r a; printf '\\033[2J\\033[HBOX'; cat";
        let p = format!(
            "name = \"late\"\ncommand = [\"/bin/sh\", \"-c\", \"\"\"{script}\"\"\"]\nready_pattern = \"BOX\"\nidle_pattern = \"BOX\"\nask_pattern = \"TRUST\"\n"
        );
        mgr.register_profile(Profile::from_toml(&p).unwrap());
        let dir = tempfile::tempdir().unwrap();
        let id = mgr.create_for_task(dir.path(), "late", None, &[], "k").unwrap();
        let shows = |want: &str| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while !mgr.with_session(id, |s| Ok(s.pty.screen_text())).unwrap().contains(want) {
                assert!(Instant::now() < deadline, "没等到 {want}");
                sleep(Duration::from_millis(20));
            }
        };
        let pass = |secs| {
            for _ in 0..secs {
                *clock.lock().unwrap() += Duration::from_secs(1);
                mgr.tick();
            }
        };
        let answer = || {
            mgr.with_session(id, |s| s.pty.write(b"\n")).unwrap();
        };
        shows("BOX");
        mgr.tick();
        pass(4);
        assert!(!mgr.at_input(id), "才 4 秒");
        answer();
        shows("TRUST");
        *clock.lock().unwrap() += Duration::from_secs(10);
        assert!(!mgr.at_input(id), "还没轮到 tick，也要当场看出来已经换了画面");
        pass(1);
        answer();
        shows("BOX");
        pass(4);
        assert!(!mgr.at_input(id), "被盖住过，从头算");
        pass(3);
        assert!(mgr.at_input(id));
    }

    /// 任务的 key 跟着清单走：重启接回来还认得出「这是派出来干活的」。
    #[test]
    fn a_task_key_is_written_to_the_list_and_comes_back() {
        let list = tempfile::tempdir().unwrap().keep().join("last-sessions.toml");
        let mgr = SessionManager::new();
        mgr.set_last_sessions_path(list.clone());
        mgr.register_profile(fake_agent());
        let repo = init_repo();
        let id = mgr.create_for_task(repo.path(), "fake", None, &[], "k1").unwrap();
        assert_eq!(mgr.task_of(id).as_deref(), Some("k1"));
        let rec = crate::last_sessions::load(&list).remove(0);
        assert_eq!(rec.task.as_deref(), Some("k1"));

        let again = SessionManager::new();
        again.register_profile(fake_agent());
        let back = again
            .restore_tasked(
                &rec.dir, &rec.profile, None, &[], false, None, None, rec.id, rec.task.as_deref(),
            )
            .unwrap();
        assert_eq!((back, again.task_of(back).as_deref()), (id, Some("k1")));
    }

    /// 停在弹框上等人的会话，dct 永远不替用户往里打字（交接、催停、留言都
    /// 一样）：弹框里一个回车就是替用户做了选择——Claude 信任框默认选中的是
    /// 「No, exit」。
    #[test]
    #[cfg(unix)]
    fn ready_for_keys_never_types_into_a_dialog() {
        let mgr = SessionManager::new();
        mgr.set_type_waits_for_test(
            Duration::from_millis(200),
            Duration::from_millis(200),
            Duration::from_millis(200),
        );
        mgr.register_profile(
            Profile::from_toml(&crate::sys::testing::toml_with_sh(
                r#"
                name = "dialog"
                command = ["/bin/sh", "-c", 'stty -icanon; printf ASK; cat', "sh"]
                is_agent = false
                ask_pattern = "ASK"
                busy_pattern = "BUSY"
                idle_pattern = "IDLE"
                "#,
            ))
            .unwrap(),
        );
        let dir = tempfile::tempdir().unwrap();
        let id = mgr.create(dir.path(), "dialog", None, &[]).unwrap();

        // 远超三段等待时间，一直在弹框上。
        let until = Instant::now() + Duration::from_millis(1500);
        while Instant::now() < until {
            mgr.tick();
            sleep(Duration::from_millis(50));
        }
        assert_eq!(state_of(&mgr, id), SessionState::Asking);
        assert!(!mgr.ready_for_keys(id), "弹框上不许替用户按键");
    }

    /// 没有忙/闲标记的会话按回车之后还是「说不清」，不会被永远钉在「干活中」。
    #[test]
    fn enter_keeps_a_pattern_less_session_unknown() {
        let mgr = SessionManager::new();
        let mut p = fake_agent();
        p.name = "plain".into();
        p.idle_pattern = None;
        mgr.register_profile(p);
        let dir = init_repo();
        let id = mgr.create(dir.path(), "plain", None, &[]).unwrap();
        assert_eq!(state_of(&mgr, id), SessionState::Unknown);
        mgr.send_input(id, "hi").unwrap();
        let _ = mgr.send_input(id, "");
        assert_eq!(state_of(&mgr, id), SessionState::Unknown);
    }

    /// I2：上次靠 `--continue` 接回来、没有 id 的会话，同目录里有带 id 的兄弟
    /// 时，重启后会从空白开始——准备重启时要请它写交接。
    #[test]
    fn drain_resumable_follows_what_the_next_restart_can_bring_back() {
        let mgr = SessionManager::new();
        mgr.register_profile(echo_id_profile());
        let proj = tempfile::tempdir().unwrap();
        // A：靠 --continue 接回来的，没有 id
        let a = mgr
            .create_resuming(proj.path(), "echo-id", None, &[], true, None, None)
            .unwrap();
        assert_eq!(mgr.conversation_of(a), None);
        // 没提交过：没东西可丢
        assert!(mgr.drain_resumable(a));
        mgr.send_input(a, "").unwrap();
        // 用过、没兄弟：下次照样 --continue
        assert!(mgr.drain_resumable(a));
        // B：同目录、有 id、用过
        let b = mgr.create(proj.path(), "echo-id", None, &[]).unwrap();
        assert!(mgr.drain_resumable(b), "没提交过的 B 本身没东西可丢");
        assert!(mgr.drain_resumable(a), "B 还没提交过，不记 id，不挡 A");
        mgr.send_input(b, "").unwrap();
        assert!(mgr.drain_resumable(b));
        assert!(!mgr.drain_resumable(a), "有带 id 的兄弟，A 重启后从空白开始");
    }

    /// N4：接不回对话的 profile（codex 这种）开着、一句话都没提交过：没有
    /// 对话可丢，准备重启时不该请它写交接。提交过了才要。
    #[test]
    fn an_unused_session_of_an_unresumable_profile_needs_no_handoff() {
        let mgr = SessionManager::new();
        mgr.register_profile(
            Profile::from_toml(&crate::sys::testing::toml_with_sh(
                r#"
                name = "no-resume"
                command = ["/bin/sh", "-c", "sleep 30"]
                is_agent = true
                "#,
            ))
            .unwrap(),
        );
        let proj = init_repo();
        let id = mgr.create(proj.path(), "no-resume", None, &[]).unwrap();
        assert!(!mgr.resumes_by_id(id));
        assert!(mgr.drain_resumable(id), "没提交过：不用写交接");
        mgr.send_input(id, "").unwrap();
        assert!(!mgr.drain_resumable(id), "提交过：接不回，要写交接");
    }

    /// C1：恢复时沿用记下来的编号；号被占了就发新号，之后新开的会话不会撞上。
    #[test]
    fn restore_reuses_saved_ids_and_falls_back_on_collision() {
        let mgr = SessionManager::new();
        mgr.register_profile(echo_id_profile());
        let proj = tempfile::tempdir().unwrap();
        mgr.reserve_ids_up_to(7);
        let a = mgr
            .restore(proj.path(), "echo-id", None, &[], false, None, None, Some(7))
            .unwrap();
        assert_eq!(a, 7);
        let b = mgr
            .restore(proj.path(), "echo-id", None, &[], false, None, None, Some(3))
            .unwrap();
        assert_eq!(b, 3);
        let c = mgr
            .restore(proj.path(), "echo-id", None, &[], false, None, None, Some(7))
            .unwrap();
        assert_eq!(c, 8, "7 号已经有了：发新号");
        let d = mgr.create(proj.path(), "echo-id", None, &[]).unwrap();
        assert_eq!(d, 9);

        // 恢复期间用户新开的会话：从让出来的号后面发，不抢马上要接回来的号。
        let mgr = SessionManager::new();
        mgr.register_profile(echo_id_profile());
        mgr.reserve_ids_up_to(3);
        let user = mgr.create(proj.path(), "echo-id", None, &[]).unwrap();
        assert_eq!(user, 4);
        let back = mgr
            .restore(proj.path(), "echo-id", None, &[], false, None, None, Some(1))
            .unwrap();
        assert_eq!(back, 1);
    }

    /// C1：落盘按编号排好、带着编号；同一个后台里落两次，顺序不变。
    #[test]
    fn persisted_records_carry_ids_in_order() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("last-sessions.toml");
        let mgr = SessionManager::new();
        mgr.set_last_sessions_path(path.clone());
        mgr.register_profile(echo_id_profile());
        let proj = tempfile::tempdir().unwrap();
        for _ in 0..5 {
            mgr.create(proj.path(), "echo-id", None, &[]).unwrap();
        }
        let ids: Vec<Option<u32>> = crate::last_sessions::load(&path)
            .iter()
            .map(|r| r.id)
            .collect();
        assert_eq!(ids, vec![Some(1), Some(2), Some(3), Some(4), Some(5)]);
    }

    /// M4：最后一步把所有会话立刻停掉。
    #[test]
    fn kill_all_now_stops_every_session() {
        let mgr = SessionManager::new();
        mgr.register_profile(fake_agent());
        let dir = init_repo();
        let a = mgr.create(dir.path(), "fake", None, &[]).unwrap();
        let b = mgr.create(dir.path(), "fake", None, &[]).unwrap();
        mgr.kill_all_now();
        assert_eq!(state_of(&mgr, a), SessionState::Stopped);
        assert_eq!(state_of(&mgr, b), SessionState::Stopped);
        assert_eq!(mgr.liveness(a), Liveness::Ended(EndedHow::Killed));
    }
}
