use anyhow::{Context, Result};
use serde::Deserialize;
use std::collections::BTreeMap;

pub use crate::i18n::Lang;
use crate::proto::{IoReason, WarningCode};

/// 一段可翻译的文案。TOML 里写成子表：`[label]` 下面 `zh = "..."`。
///
/// profile 是**用户可编辑的数据文件**，进不了 i18n 的词条表——所以它的多语言
/// 走这条独立的路，而不是 `i18n::Key`。用户自己写的 profile 只写母语是常态。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct LocalizedText {
    #[serde(default)]
    pub zh: Option<String>,
    #[serde(default)]
    pub en: Option<String>,
}

impl LocalizedText {
    /// 取不到就是 `None`，**不跨语言回落**。回落到另一种语言的话，英文界面里
    /// 会冒出一句中文，用户既看不懂也不知道那是哪来的；回落成什么由调用方
    /// 决定（`display_label` 回落到 profile 名，`display_note` 回落到空串），
    /// 那是它们各自知道、这里不知道的事。
    pub fn get(&self, lang: Lang) -> Option<&str> {
        match lang {
            Lang::Zh => self.zh.as_deref(),
            Lang::En => self.en.as_deref(),
        }
    }
}

/// 这个 profile 需要用户提供一份密钥。
#[derive(Debug, Clone, Deserialize)]
pub struct SecretSpec {
    /// 密钥注到哪个环境变量
    pub env: String,
    #[serde(default)]
    pub hint: LocalizedText,
    /// 申领页面，密钥界面上 Ctrl+O 打开
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub verify: Option<VerifySpec>,
}

/// 存盘前拿这个端点探一下，确认密钥不是明显错的。
#[derive(Debug, Clone, Deserialize)]
pub struct VerifySpec {
    pub url: String,
}

/// 这个 agent 没装时怎么装。
#[derive(Debug, Clone, Deserialize)]
pub struct InstallSpec {
    pub command: Vec<String>,
    #[serde(default)]
    pub note: LocalizedText,
}

/// 这个 agent 怎么判断「登录了吗」，以及在开不了浏览器的机器上怎么登。
///
/// 只给**登录会走本地回环重定向**的 agent 写。那种 agent 在 dc-workspace
/// 里必然登不上：回环监听在容器里，浏览器在学生自己机器上，两个 localhost
/// 不是同一台机器。`remote` 是官方给的另一条路（通常是设备码）。
///
/// 不写这一节的 agent 什么都不会变。Claude Code 就不需要——它本来就是
/// 「网页给一段 code，粘回终端」，跨机器天然成立。
#[derive(Debug, Clone, Deserialize)]
pub struct LoginSpec {
    /// 问「登录了吗」。**退出码 0 = 已登录**，不解析输出——输出的措辞会
    /// 随版本改，退出码不会。
    pub status: Vec<String>,
    /// 这台机器开不了浏览器时该跑哪条登录命令。
    pub remote: Vec<String>,
}

/// 怎么把这个 profile 用**无界面**方式跑一次（dct 自己要用模型时走这条）。
///
/// 命令后面会追加提示词，stdout 就是回答。
/// **只给实测过的 profile 写**——编一个出来等于造一条用户按了就报错的路。
#[derive(Debug, Clone, Deserialize)]
pub struct HeadlessSpec {
    pub command: Vec<String>,
    /// 只在这次调用带图片时才追加的参数（claude：放开 Read 工具去读图片文件）。
    #[serde(default)]
    pub image_args: Vec<String>,
}

/// HTTP 端点说的是哪种话。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Wire {
    Openai,
    Anthropic,
}

/// 这个 profile 背后的 HTTP 端点，给 dct 自己直连用。
///
/// 和 `[env] ANTHROPIC_BASE_URL` 值相同但**不合并**：那个是给子进程的，
/// 这个是给 dct 的，将来会分叉（dc_llm 只有 `[api]`，没有 `[env]`）。
#[derive(Debug, Clone, Deserialize)]
pub struct ApiSpec {
    pub base_url: String,
    pub wire: Wire,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Profile {
    pub name: String,
    pub command: Vec<String>,
    #[serde(default)]
    pub is_agent: bool,
    /// 这个 profile 的密钥能不能靠配对拿到（`View::Pair`），而不是让用户粘贴。
    ///
    /// **不按名字判。** 曾经是 `if name == "dc"`，而 `qwen` 用的是同一把钥匙、
    /// 同一个网关，于是先点 Qwen Code 的学生照样撞上粘贴框——那正是配对要
    /// 消灭的那一屏。判据要长在 profile 上，因为「能不能配对」是这个端点的
    /// 性质，不是某个名字的性质。
    #[serde(default)]
    pub pairable: bool,
    #[serde(default)]
    pub idle_pattern: Option<String>,
    /// agent 干活时屏幕上一定有的串（比如 codex 的 `esc to interrupt`）。
    /// 比 `idle_pattern` 可靠：空闲时的输入框占位符用户一打字就没了。
    #[serde(default)]
    pub busy_pattern: Option<String>,
    /// agent 失败时屏幕上一定会出现的串（比如 Claude Code 的 `API Error`）。
    ///
    /// **只给见过真实错误文案的 profile 写。** 凭想象编正则会造出误报，
    /// 而误报比不报更糟：一个好端端的会话被标成失败，用户跑去看一个根本
    /// 没出事的东西，然后就不再相信这个标记了。没写 = 这个功能对它关着。
    #[serde(default)]
    pub error_pattern: Option<String>,
    /// agent 弹框等人时屏幕上一定有的串（比如 Claude 确认框最后一行的
    /// `Enter to confirm · Esc to cancel`）。命中 = 「等你回答」，压过
    /// `busy_pattern`。跟 `error_pattern` 同一条规矩：**只给见过真实弹框的
    /// profile 写**，而且要锚定到弹框独有的形状上——agent 的回答里引用这句话
    /// 不能把会话判成等人。没写 = 这个功能对它关着。
    #[serde(default)]
    pub ask_pattern: Option<String>,
    /// 一个**刚开、还没说过话**的会话，输入框出来时屏幕上一定有的串。派来的
    /// 任务只在看见它之后才送进去：登录、信任文件夹、选颜色那些画面上没有它，
    /// 字就不会被打进去。没写 = 这个 agent 不能自动派活。只写实测过的。
    #[serde(default)]
    pub ready_pattern: Option<String>,
    /// 问「登录了吗」的命令，退出码 0 = 登录了。跟 `login` 分开：写了
    /// `login` 就会在没有浏览器的机器上拦住开会话，那是另一件事。
    /// 没写就用 `login.status`；两个都没有 = 不知道。
    #[serde(default)]
    pub login_check: Vec<String>,
    /// agent 自己底栏上的「噪音」：每一行都一样、说明不了它此刻在干什么的那几段
    /// （claude 的 `bypass permissions on`、`? for shortcuts`、`← 4 agents`……）。
    ///
    /// 看板那一列 activity 原样取屏幕最后一行，而那一行十有八九就是这条底栏——
    /// 22 个会话的看板上于是满屏同一句话，真在干活的那几行反倒淹没了。守护进程
    /// 把最后一行按 ` · `（和三个以上的连续空格）切成几段，**整段**匹上这里任何
    /// 一条的就丢掉（见 `session::clean_activity`），剩下的才是「它在干什么」。
    ///
    /// 整段匹配而不是查找：`esc to interrupt` 写成查找的话，一句恰好提到它的
    /// 正经输出也会被吃掉。每条正则自动套 `^(?:…)$`，不用自己写锚点。
    ///
    /// **跟 `error_pattern` 一样只写实测见过的文案**：编出来的正则吃掉的是
    /// 用户本来该看到的东西。没写 = 原样显示（旧行为）。
    #[serde(default)]
    pub activity_noise: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub secret: Option<SecretSpec>,
    /// 这个 profile 只做 dct 自己的 LLM 后端，**不是一个能开会话的 agent**。
    ///
    /// 起因是 dc_llm 这类东西：它是一个 HTTP 端点，压根没有命令行。可
    /// `Profile` 又要求写 `command`，于是硬塞一个不存在的命令，选择器上
    /// 就多出一条永远灰着的「未安装」——而它永远装不上，因为根本没有那个
    /// 东西可装。这正是仓库那条「屏幕上不写按不动的键」要挡的情况。
    ///
    /// 打了这个标记的 profile：
    /// - **不进** agent 选择器（见 `view::agent_rows`）
    /// - **仍然进**密钥页——那儿正是用户要填这个端点令牌的地方
    /// - 仍然能被 `[llm].provider` 指名（`resolve` 走的是另一条查找路径）
    #[serde(default)]
    pub backend_only: bool,
    #[serde(default)]
    pub install: Option<InstallSpec>,
    /// 见 `LoginSpec`。只有登录走本地回环的 agent 需要填。
    #[serde(default)]
    pub login: Option<LoginSpec>,
    #[serde(default)]
    pub headless: Option<HeadlessSpec>,
    #[serde(default)]
    pub api: Option<ApiSpec>,
    #[serde(default)]
    pub label: LocalizedText,
    #[serde(default)]
    pub note: LocalizedText,
    /// 恢复会话时追加到 `command` 后面的参数（比如 `claude` 的
    /// `--continue`）。**只给实测过「这个参数确实是恢复上一次对话」的
    /// profile 写**——凭空编一个会造出「看着在恢复、其实开了个新对话」
    /// 的假象，比老老实实开一个新会话更糟：用户会带着错的上下文继续干活。
    ///
    /// 恢复时该不该真的把这些参数接上去，不是这个字段自己决定的——见
    /// `last_sessions::group_for_resume` 的文档：同一个目录下的多个
    /// 会话如果都在跑同一个 profile，`claude --continue` 只会捡回**最新**
    /// 那一份对话，所以一组里只有最近活跃的那一个才会真的带上这些参数。
    #[serde(default)]
    pub resume_args: Vec<String>,
    /// 开会话时交给 agent 的「用这个对话 id」参数，`{id}` 由 dct 换成它
    /// 生成的 UUID。**只给实测过的 profile 写**，理由同 `resume_args`。
    /// 声明了它，dct 才记得住这个会话是哪一段对话，重启后才能各接各的——
    /// 不再靠 `--continue` 按目录去猜（同目录多个会话时只接得回一个）。
    #[serde(default)]
    pub session_id_args: Vec<String>,
    /// 重启后按 id 接回那段对话的参数，`{id}` 同上。
    #[serde(default)]
    pub resume_id_args: Vec<String>,
    /// agent 自己为每个在跑的进程写的那份小文件，里面记着它此刻的对话 id。
    /// 开头的 `~/` 是家目录，`{pid}` 换成 agent 的进程号（claude 是
    /// `~/.claude/sessions/{pid}.json`）。dct 每次写 `last-sessions.toml`
    /// 时去读一下，记住 agent 此刻真正在用的那段对话：走 `--continue` 接回的
    /// 会话由此也有了 id，在 agent 里换了对话（`/clear`、`/resume`）也跟得上。
    ///
    /// 这类文件多半不是公开约定，读不到、对不上就照旧用手上的 id，见
    /// `conversation_id::read_from_file`。**只给实测过的 profile 写**。
    #[serde(default)]
    pub conversation_file: String,
    /// 上面那份文件里装对话 id 的 JSON 键（claude 是 `sessionId`）。
    /// 跟 `conversation_file` 两个都写了才读，见 `learns_conversation_from_file`。
    #[serde(default)]
    pub conversation_file_key: String,
    /// 开会话时交给 agent 的「附加说明」参数，`{note}` 由 dct 换成那段说明
    /// （见 `session::peer_note`：告诉它怎么用 `dct send` 给别的会话留言）。
    /// 不管是新开、按 id 接回还是 `--continue` 接回都带上——说明是 dct 给的，
    /// 不在对话里，接回的对话也要重新告诉一遍。
    ///
    /// **只给实测过「agent 真的读到了这段话」的 profile 写**：编一个出来，
    /// 轻则 agent 不认这个参数、整个会话起不来，重则把说明当成用户的第一句话。
    /// 这台电脑没登录多电脑（`dct send` 会答「没登录」）时什么都不加。
    #[serde(default)]
    pub note_args: Vec<String>,
    /// 这一家的额度从哪儿读，见 `quota::rule`。没写 = 看板上没有它。
    /// 写坏了也不影响 profile 别的部分，由 `dct quota` 说出来。
    #[serde(default)]
    pub quota: Option<crate::quota::rule::QuotaSpec>,
}

/// 把参数里的 `{id}` 换成真正的 id。
pub fn fill_id(args: &[String], id: &str) -> Vec<String> {
    args.iter().map(|a| a.replace("{id}", id)).collect()
}

/// 把参数里的 `{note}` 换成那段说明，同 `fill_id`。
pub fn fill_note(args: &[String], note: &str) -> Vec<String> {
    args.iter().map(|a| a.replace("{note}", note)).collect()
}

impl Profile {
    /// 两个都声明了才算「能按 id 接回」：只会指定不会接回，或者反过来，
    /// 都接不回同一段对话。
    pub fn resumes_by_id(&self) -> bool {
        !self.session_id_args.is_empty() && !self.resume_id_args.is_empty()
    }

    /// 要不要去 agent 自己的文件里读对话 id：`conversation_file` 和
    /// `conversation_file_key` 都写了，而且能按 id 接回——接不回的话读回来
    /// 也没处用。
    pub fn learns_conversation_from_file(&self) -> bool {
        self.resumes_by_id()
            && !self.conversation_file.is_empty()
            && !self.conversation_file_key.is_empty()
    }
}

const DC: &str = include_str!("../profiles/dc.toml");
const CLAUDE: &str = include_str!("../profiles/claude.toml");
const CODEX: &str = include_str!("../profiles/codex.toml");
const ANTIGRAVITY: &str = include_str!("../profiles/antigravity.toml");
const OPENCODE: &str = include_str!("../profiles/opencode.toml");
const QWEN: &str = include_str!("../profiles/qwen.toml");
const KIMI: &str = include_str!("../profiles/kimi.toml");
const GLM: &str = include_str!("../profiles/glm.toml");
const DEEPSEEK: &str = include_str!("../profiles/deepseek.toml");
const QWEN_API: &str = include_str!("../profiles/qwen-api.toml");
const SHELL: &str = include_str!("../profiles/shell.toml");

impl Profile {
    pub fn from_toml(s: &str) -> Result<Profile> {
        toml::from_str(s).context("profile TOML 解析失败")
    }

    pub fn builtin(name: &str) -> Option<Profile> {
        let src = match name {
            "dc" => DC,
            "claude" => CLAUDE,
            "codex" => CODEX,
            "antigravity" => ANTIGRAVITY,
            "opencode" => OPENCODE,
            "qwen" => QWEN,
            "kimi" => KIMI,
            "glm" => GLM,
            "deepseek" => DEEPSEEK,
            "qwen-api" => QWEN_API,
            "shell" => SHELL,
            _ => return None,
        };
        let mut p = Profile::from_toml(src).expect("内置 profile 必须能解析");
        // `shell` 要跑哪个 shell 编译期定不下来：TOML 里写死任何一个都会在
        // 某类机器上落空（macOS 有 /bin/zsh，Ubuntu 默认没有），而落空的后果
        // 不是「换一个 shell 跑」，是「命令行」整行被标成没安装、按下去只剩
        // 一句找不到。它偏偏是唯一 `is_agent = false` 的内置 profile——在不是
        // git 仓库的目录里，别的九项全被 `NotAGitRepo` 挡住，它是仅剩的那一项。
        if p.name == "shell" {
            p.command = vec![login_shell()];
        }
        Some(p)
    }

    /// 返回顺序就是菜单顺序：训练营那一项排头，然后独立 CLI，再 API 形态，
    /// 命令行垫底。命令行放最后是因为它对目标用户价值最低——非程序员不需要
    /// 裸终端。
    ///
    /// **`dc` 排第一不是偏心，是那一项是唯一一个新学生按下去就能跑的。**
    /// 第一位在这里是有实际后果的：一个从没开过会话的项目，`n` 弹出选择器
    /// 且光标落在第一项上（`quick_start_target` 只在「上次那个仍然 Ready」
    /// 时才直开），而学生第一次选的那个会被记成这个项目的 last_profile，
    /// 从此 `n` 一直开它。第一位放 `claude`，中国学生的第一下就落在一个
    /// 要外币订阅才起得来的东西上。
    pub fn builtin_names() -> Vec<&'static str> {
        vec![
            "dc", "claude", "codex", "antigravity", "opencode", "qwen", "kimi", "glm", "deepseek",
            "qwen-api", "shell",
        ]
    }

    pub fn builtins() -> Vec<Profile> {
        Profile::builtin_names()
            .into_iter()
            .filter_map(Profile::builtin)
            .collect()
    }

    pub fn idle_regex(&self) -> Result<Option<regex::Regex>> {
        match &self.idle_pattern {
            None => Ok(None),
            Some(p) => {
                Ok(Some(regex::Regex::new(p).with_context(|| {
                    format!("idle_pattern 不是合法正则: {p}")
                })?))
            }
        }
    }

    pub fn busy_regex(&self) -> Result<Option<regex::Regex>> {
        match &self.busy_pattern {
            None => Ok(None),
            Some(p) => {
                Ok(Some(regex::Regex::new(p).with_context(|| {
                    format!("busy_pattern 不是合法正则: {p}")
                })?))
            }
        }
    }

    pub fn ready_regex(&self) -> Result<Option<regex::Regex>> {
        self.ready_pattern
            .as_deref()
            .map(|p| {
                regex::Regex::new(p).with_context(|| format!("ready_pattern 不是合法正则: {p}"))
            })
            .transpose()
    }

    /// 登录了没有；`None` = 没有命令可问。
    pub fn signed_in(&self, run: &dyn Fn(&[String]) -> Option<bool>) -> Option<bool> {
        let cmd = if self.login_check.is_empty() {
            self.login.as_ref().map(|l| l.status.as_slice()).unwrap_or_default()
        } else {
            &self.login_check
        };
        if cmd.is_empty() { None } else { run(cmd) }
    }

    pub fn ask_regex(&self) -> Result<Option<regex::Regex>> {
        match &self.ask_pattern {
            None => Ok(None),
            Some(p) => {
                Ok(Some(regex::Regex::new(p).with_context(|| {
                    format!("ask_pattern 不是合法正则: {p}")
                })?))
            }
        }
    }

    pub fn error_regex(&self) -> Result<Option<regex::Regex>> {
        match &self.error_pattern {
            None => Ok(None),
            Some(p) => {
                Ok(Some(regex::Regex::new(p).with_context(|| {
                    format!("error_pattern 不是合法正则: {p}")
                })?))
            }
        }
    }

    /// `activity_noise` 编好的正则，每条套上整段匹配的锚点。一条编不过就整个
    /// 报错——跟另外三个 pattern 一样在起会话那一刻暴露，不拖到每次列会话。
    pub fn activity_noise_regexes(&self) -> Result<Vec<regex::Regex>> {
        self.activity_noise
            .iter()
            .map(|p| {
                regex::Regex::new(&format!("^(?:{p})$"))
                    .with_context(|| format!("activity_noise 不是合法正则: {p}"))
            })
            .collect()
    }

    /// 菜单上显示的名字。没写 label 就回落到 profile 名——那至少是个能认的词。
    pub fn display_label(&self, lang: Lang) -> String {
        self.label.get(lang).unwrap_or(&self.name).to_string()
    }

    /// 菜单上的一行说明。没写就回落到**空串**，不回落到 name——
    /// 说明栏里再显示一遍命令名是噪音，不是信息。
    pub fn display_note(&self, lang: Lang) -> String {
        self.note.get(lang).unwrap_or("").to_string()
    }
}

use std::path::{Path, PathBuf};

/// 自定义 profile 目录，跟着 socket 走——测试把 socket 放临时目录就自动隔离，
/// 不会去读用户真实的 ~/.dct/profiles/（同 `projects::store_path_for_socket`）。
pub fn profiles_dir_for_socket(socket: &Path) -> PathBuf {
    match socket.parent() {
        Some(d) => d.join("profiles"),
        None => PathBuf::from("profiles"),
    }
}

/// `io::Error` 的 `Display` 是系统原话（英文，常年带 `os error N` 这种
/// 只有程序员看得懂的后缀），直接甩给零编程经验的用户就是一份变相栈追踪。
/// 这里按 `ErrorKind` 挑几种用户分得清、也做得了什么的说法；分不清的
/// 归到一句笼统的「读取失败」——原始详情不丢，调用方负责写到 stderr，
/// 不冒泡到界面上。
pub(crate) fn io_reason(e: &std::io::Error) -> IoReason {
    match e.kind() {
        std::io::ErrorKind::PermissionDenied => IoReason::PermissionDenied,
        std::io::ErrorKind::NotADirectory => IoReason::NotADirectory,
        _ => IoReason::Other,
    }
}

/// 读一个目录下所有 `*.toml`。第二个返回值是每个读不了的文件的人话错误——
/// **不能静默跳过**：用户自己写的 profile 没出现在菜单里，他需要知道为什么。
pub fn load_dir(dir: &Path) -> (Vec<Profile>, Vec<WarningCode>) {
    let mut found = Vec::new();
    let mut errs = Vec::new();

    // 目录不存在是绝大多数用户的正常状态（没建过自定义 profile），不该报错；
    // 但权限之类的其它读取失败不能悄悄吞掉——那和这个函数「不能静默跳过」的
    // 初衷正好相反，只是从「文件」这一层挪到了「目录」这一层。
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (found, errs),
        Err(e) => {
            let name = dir.to_string_lossy();
            // 原始系统错误写到 stderr 留个诊断痕迹，界面上只给人话——
            // 见 describe_io_error 的注释。
            eprintln!("{name} 打不开：{e}");
            errs.push(WarningCode::ProfileDirUnreadable {
                name: name.to_string(),
                reason: io_reason(&e),
            });
            return (found, errs);
        }
    };

    // read_dir 的顺序由文件系统决定，不排序的话菜单每次启动都可能换序
    let mut paths: Vec<PathBuf> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "toml"))
        .collect();
    paths.sort();

    for path in paths {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        match std::fs::read_to_string(&path) {
            Err(e) => {
                eprintln!("{name} 读不了：{e}");
                errs.push(WarningCode::ProfileUnreadable {
                    name: name.to_string(),
                    reason: io_reason(&e),
                });
            }
            Ok(src) => match Profile::from_toml(&src) {
                // `Profile::from_toml` 用 `.context()` 包了一层，anyhow 的
                // Display 对 context 错误只吐 context 那句话，底层
                // toml::de::Error 的行号和具体原因（缺字段/写错类型……）都被吞了。
                // 把它挖出来才对用户有用；root_cause() 拿到的还是同一个
                // toml::de::Error，span/message 都在，只是不走它自带的多行
                // ASCII 图 Display（那是给等宽终端排版看的，不是人话）。
                Err(e) => {
                    let (line, reason) = e
                        .root_cause()
                        .downcast_ref::<toml::de::Error>()
                        .map(|te| describe_toml_error(te, &src))
                        .unwrap_or((None, e.to_string()));
                    errs.push(WarningCode::ProfileMalformed {
                        name: name.to_string(),
                        line,
                        reason,
                    });
                }
                Ok(p) => found.push(p),
            },
        }
    }
    (found, errs)
}

/// 把 `toml::de::Error` 拍成人话的一行：保留它的原因（缺字段、类型不对……）
/// 和大致的行号，丢掉它自带的 `TOML parse error at line X, column Y\n  |\n...`
/// 那套多行图形化 Display——那是给等宽终端排版看的，直接甩给用户就是一份栈追踪。
///
/// `err.message()` 本身看着像纯文字，但不保证不含换行：底层 winnow 在错误里同时
/// 带了「标签」和「期望是什么」两条上下文时，会用换行把两句拼在一起（比如
/// 写错转义符会得到 `"invalid escape sequence\nexpected \`b\`, \`f\`, ..."`）。
/// 这行菜单状态栏只能放一行字，两行糊在一起在等宽终端上会错位换行，看着又是
/// 一份变相的栈追踪。这里把内部换行拍平成中文顿号式的分隔符——两句话都留着，
/// 「expected ...」那半句是真正告诉用户该怎么改的部分，直接丢掉可惜。
pub(crate) fn describe_toml_error(err: &toml::de::Error, src: &str) -> (Option<usize>, String) {
    let reason = err
        .message()
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect::<Vec<_>>()
        .join("；");
    match err.span() {
        Some(span) => (
            Some(src[..span.start.min(src.len())].matches('\n').count() + 1),
            reason,
        ),
        None => (None, reason),
    }
}

/// 内置 + 磁盘。同名以磁盘为准（用户改了就是要改），新名字追加在后面。
pub fn all_profiles(dir: &Path) -> (Vec<Profile>, Vec<WarningCode>) {
    let (disk, errs) = load_dir(dir);
    let mut out = Profile::builtins();
    for p in disk {
        match out.iter_mut().find(|b| b.name == p.name) {
            Some(slot) => *slot = p,
            None => out.push(p),
        }
    }
    (out, errs)
}

/// 按 `[menu] agents` 把菜单裁短，顺序照那份清单写的来。
///
/// 谁需要这个：给一个班、一个团队统一发机器的人。十项摆在零基础的人面前，
/// 其中八项要么他这辈子不会用，要么要他自己去某个网站注册充值——而那正是
/// 发机器的人替他免掉的那一步。
///
/// **空清单 = 不裁。** 绝大多数用户没写这一段，他们要看到全部。
///
/// **裁到一个不剩时也不裁。** 清单里的名字全写错了（改了自定义 profile 的
/// 名字、删了一个 toml），照裁的话用户会打开一个空菜单——一个什么都开不了、
/// 也不解释为什么的界面，比多几项没用的东西糟得多。宁可多显示，不可无路可走。
///
/// **必须在 `status_of` 之后调用，不能先裁 profile 再算状态。** 状态里的
/// `NeedsDependency` 要回头在全量清单里找「这条命令归谁」（`dc` 跑的是
/// `claude` 那个二进制），先裁掉 `claude` 的话，这一步就找不到那个用来
/// 显示的名字了。
pub fn trim_menu(
    entries: Vec<crate::proto::ProfileEntry>,
    only: &[String],
) -> Vec<crate::proto::ProfileEntry> {
    if only.is_empty() {
        return entries;
    }
    let kept: Vec<_> = only
        .iter()
        .filter_map(|name| entries.iter().find(|e| &e.name == name).cloned())
        .collect();
    if kept.is_empty() {
        return entries;
    }
    kept
}

/// 这个 profile 现在能不能用，不能的话卡在哪。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ProfileStatus {
    Ready,
    /// 声明了 secret 但密钥仓里没有
    NeedsSecret,
    /// 跑的是别的 profile 的命令，而那个命令没装。`label` 是那个 profile 的显示名。
    NeedsDependency {
        label: String,
    },
    /// `command[0]` 在 PATH 上找不到，而且这个命令就是它自己
    NotInstalled {
        command: String,
    },
}

/// 内置 `shell` profile 真正要跑的那个 shell。按平台分（`sys::shell`）：
/// Unix 上是 `$SHELL` 或 bash/zsh/sh，Windows 上是 PowerShell 或 cmd.exe。
fn login_shell() -> String {
    crate::sys::shell::login_shell()
}

/// `cmd` 能不能执行。带斜杠当路径查，否则遍历 PATH。
///
/// **这个判断必须和实际 spawn 用同一个环境**，所以只能在守护进程里调用——
/// 界面进程的 PATH 可能不一样，那会导致「菜单说能用，一开就失败」。
/// 真正的实现按平台分在 `sys::fs`——「能执行」这件事两个系统的说法差得远：
/// Unix 看权限位，Windows 看扩展名，而且用户敲的 `claude` 和磁盘上的
/// `claude.cmd` 根本不是同一个字符串。这个名字留在这里不动，是因为
/// `status_of` 和一串测试都按它的形状写的。
/// 这个 profile 现在是不是「差一次登录，而且这台机器开不了浏览器」。
///
/// 返回该跑的那条命令，`None` = 不需要（没声明 `[login]`、这台机器有浏览器
/// 可开、或者已经登录了）。
///
/// **在守护进程这一侧算，不在界面那一侧算。** 登录状态和「有没有浏览器」
/// 是 agent 要跑的那台机器的属性，而界面将来可能跑在别的机器上（本地 TUI
/// 直连远程守护进程，见 `gate.rs` 模块头提到的第二期）。放在界面那边算，
/// 到那天答的就是另一台机器的情况了。
/// `has_browser` 由调用方查好传进来，**不在这里自己查**。理由跟
/// `status_of` 把 `command_exists` 当参数注进去是同一条：不注的话，这个函数
/// 的答案就取决于跑测试的那台机器有没有装桌面环境——开发机上（Windows）
/// 它恒为真，于是「没登录该被拦住」这条测试**在开发机上永远是绿的，而
/// 在真正要它管用的容器里从没被验过**。
pub fn needs_remote_login(spec: Option<&LoginSpec>, has_browser: bool) -> Option<Vec<String>> {
    let spec = spec?;
    // 有浏览器就什么都不用管：回环那条路在本机是通的，agent 自己会办。
    if has_browser {
        return None;
    }
    let (cmd, args) = spec.status.split_first()?;
    let ok = std::process::Command::new(cmd)
        .args(args)
        // 问一句状态而已，别把它的输出漏到守护进程的日志里。
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .stdin(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        // 命令跑不起来时**当成不需要登录**：真实原因更可能是「这个 CLI
        // 没装」，而那件事由 `ProfileStatus` 去说，说得比这里准。报成
        // 「需要登录」会把用户推向一条跑不起来的命令。
        .unwrap_or(true);
    if ok {
        return None;
    }
    Some(spec.remote.clone())
}
/// 这台机器上有没有能开网页的东西。
///
/// 判断的是**运行 agent 的那台机器**，不是学生眼前那台。两者不同正是
/// `[login].remote` 存在的全部理由：agent 在容器里，它起的回环监听也在容器
/// 里，而浏览器在学生自己机器上——回环那条路跨不过去。
///
/// Windows 和 macOS 上一律算有：那两个系统上「打开默认浏览器」是系统能力，
/// 不是某个可执行文件在不在 PATH 上。Linux 上看 `xdg-open`/`open`——桌面
/// 环境都会带 `xdg-open`，而 debian-slim 这类容器基础镜像不带。
///
/// **只查在不在，不真的去开。** `ui::open_url` 那个是真去开（用户按了键在
/// 等页面弹出来），这里是在回答一个问题，不能有副作用。
pub fn has_local_browser() -> bool {
    if cfg!(any(windows, target_os = "macos")) {
        return true;
    }
    ["xdg-open", "open"].iter().any(|c| command_exists(c))
}

pub fn command_exists(cmd: &str) -> bool {
    crate::sys::fs::command_exists(cmd)
}

/// `command[0]` 这个命令「归谁所有」——名字和命令名相同的那个 profile。
///
/// kimi/glm/deepseek/qwen-api 的 command[0] 都是 `claude`，归 `claude` 这个
/// profile 所有；`claude` 自己的名字就是 `claude`，所以它是自己的 owner。
/// 靠这个区分「我没装」和「我依赖的东西没装」。
fn dependency_owner<'a>(all: &'a [Profile], cmd: &str) -> Option<&'a Profile> {
    let base = Path::new(cmd)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| cmd.to_string());
    all.iter().find(|p| p.name == base)
}

pub fn status_of(
    p: &Profile,
    all: &[Profile],
    has_secret: bool,
    installed: &dyn Fn(&str) -> bool,
    lang: Lang,
) -> ProfileStatus {
    let Some(cmd) = p.command.first() else {
        // 解析层允许空 command（TOML 里写了 `command = []`），这里兜住，
        // 免得 spawn 的时候 panic
        return ProfileStatus::NotInstalled {
            command: String::new(),
        };
    };

    // 顺序不能换：装没装排在密钥前面。见测试
    // `dependency_is_reported_before_secret` 的注释。
    if !installed(cmd) {
        return match dependency_owner(all, cmd) {
            Some(owner) if owner.name != p.name => ProfileStatus::NeedsDependency {
                label: owner.display_label(lang),
            },
            _ => ProfileStatus::NotInstalled {
                command: cmd.clone(),
            },
        };
    }

    if p.secret.is_some() && !has_secret {
        return ProfileStatus::NeedsSecret;
    }

    ProfileStatus::Ready
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status_fixture() -> Vec<Profile> {
        Profile::builtins()
    }

    #[test]
    fn ready_when_installed_and_secret_present() {
        let all = status_fixture();
        let kimi = all.iter().find(|p| p.name == "kimi").unwrap();
        let st = status_of(kimi, &all, true, &|_| true, Lang::Zh);
        assert!(matches!(st, ProfileStatus::Ready));
    }

    #[test]
    fn needs_secret_when_installed_but_no_key() {
        let all = status_fixture();
        let kimi = all.iter().find(|p| p.name == "kimi").unwrap();
        let st = status_of(kimi, &all, false, &|_| true, Lang::Zh);
        assert!(matches!(st, ProfileStatus::NeedsSecret));
    }

    #[test]
    fn not_installed_when_the_command_owns_its_name() {
        let all = status_fixture();
        let codex = all.iter().find(|p| p.name == "codex").unwrap();
        let st = status_of(codex, &all, false, &|_| false, Lang::Zh);
        match st {
            ProfileStatus::NotInstalled { command } => assert_eq!(command, "codex"),
            other => panic!("codex 自己就是那个命令，应当报未安装，得到 {other:?}"),
        }
    }

    #[test]
    fn dependency_is_reported_before_secret() {
        // 这条顺序是整个判定里最要紧的：kimi 跑的是 claude。claude 没装时
        // 如果先报「未填密钥」，用户会去填 key，填完还是起不来，
        // 然后以为是 key 的问题——被送进死胡同。
        let all = status_fixture();
        let kimi = all.iter().find(|p| p.name == "kimi").unwrap();
        let st = status_of(kimi, &all, false, &|_| false, Lang::Zh);
        match st {
            ProfileStatus::NeedsDependency { label } => assert_eq!(label, "Claude"),
            other => panic!("claude 没装时 kimi 要报依赖，不是密钥，得到 {other:?}"),
        }
    }

    #[test]
    fn dependency_uses_the_owner_profiles_label_not_the_raw_command() {
        let all = status_fixture();
        let glm = all.iter().find(|p| p.name == "glm").unwrap();
        let st = status_of(glm, &all, true, &|c| c != "claude", Lang::Zh);
        match st {
            ProfileStatus::NeedsDependency { label } => {
                assert_eq!(label, "Claude", "给用户看 label，不是二进制名");
            }
            other => panic!("得到 {other:?}"),
        }
    }

    #[test]
    fn profile_without_secret_is_ready_when_installed() {
        let all = status_fixture();
        let shell = all.iter().find(|p| p.name == "shell").unwrap();
        assert!(matches!(
            status_of(shell, &all, false, &|_| true, Lang::Zh),
            ProfileStatus::Ready
        ));
    }

    /// `[login]` 那一节要能被解出来。**这是 codex 在浏览器里能不能登录的
    /// 唯一开关**——解不出来的话，`needs_remote_login` 永远拿到 `None`，
    /// 学生又会掉回那个 `ERR_CONNECTION_REFUSED`，而且一点提示都没有。
    #[test]
    fn the_codex_profile_declares_how_to_sign_in_without_a_browser() {
        let p = Profile::builtin("codex").expect("内置 codex profile");
        let l = p.login.as_ref().expect("codex 必须声明 [login]");
        assert_eq!(l.status, vec!["codex", "login", "status"]);
        assert!(
            l.remote.iter().any(|a| a == "--device-auth"),
            "远程登录那条必须走设备码，不然又回到本地回环：{:?}",
            l.remote
        );
    }

    /// Claude 不需要这一节：它的登录本来就是「网页给一段 code、粘回终端」，
    /// 跨机器天然成立。钉住它**没有**被顺手加上——加了就等于在一条本来
    /// 好用的路上插一道多余的门。
    #[test]
    fn claude_needs_no_special_sign_in_path() {
        let p = Profile::builtin("claude").expect("内置 claude profile");
        assert!(p.login.is_none(), "claude 不该声明 [login]");
    }

    /// 这台开发机上有没有浏览器不好断言（CI 上是 Linux 无桌面，
    /// 开发机是 Windows），但**它必须不 panic、而且答案稳定**——
    /// 它是「要不要走设备码」的唯一依据，抖一下就会让同一台机器上
    /// 一会儿需要登录一会儿不需要。
    #[test]
    fn asking_whether_this_machine_has_a_browser_is_stable() {
        let a = has_local_browser();
        let b = has_local_browser();
        assert_eq!(a, b);
        if cfg!(any(windows, target_os = "macos")) {
            assert!(a, "Windows/macOS 上「能开浏览器」是系统能力，恒为真");
        }
    }

    #[test]
    fn command_exists_finds_a_real_command_and_not_a_made_up_name() {
        // 不写死 `sh`：Windows 上没有它。当前测试二进制一定在 PATH 之外，
        // 所以这里问的是「本机的登录 shell」——那是两个平台上都一定存在、
        // 而且一定叫得出名字的东西。
        let shell = crate::sys::shell::login_shell();
        assert!(command_exists(&shell), "本机的登录 shell 该找得到：{shell}");
        assert!(!command_exists("dct-绝对没有这个命令-x9"));
    }

    #[test]
    fn command_exists_handles_absolute_paths() {
        // 当前测试二进制：绝对路径、一定存在、一定可执行，两个平台通用。
        let me = std::env::current_exe().unwrap();
        assert!(command_exists(&me.to_string_lossy()));
        assert!(!command_exists(
            &me.with_file_name("根本没有这个").to_string_lossy()
        ));
    }

    #[test]
    fn parses_toml() {
        let p = Profile::from_toml(
            r#"
            name = "demo"
            command = ["echo", "hi"]
            is_agent = true
            idle_pattern = "\\$ $"
            "#,
        )
        .unwrap();
        assert_eq!(p.name, "demo");
        assert_eq!(p.command, vec!["echo", "hi"]);
        assert!(p.is_agent);
    }

    #[test]
    fn builtin_claude_uses_bypass_flag() {
        let p = Profile::builtin("claude").unwrap();
        assert!(p
            .command
            .contains(&"--dangerously-skip-permissions".to_string()));
        assert!(p.is_agent);
    }

    #[test]
    fn builtin_shell_is_not_agent() {
        let p = Profile::builtin("shell").unwrap();
        assert!(!p.is_agent);
        assert!(p.idle_pattern.is_none());
    }

    /// 「命令行」这一项必须指着本机真的能起来的那个 shell。写死 `/bin/zsh`
    /// 的那一版在 Ubuntu 上整行是灰的（Windows 走 WSL 之后这就是默认发行版），
    /// 而它是唯一 `is_agent = false` 的内置项——它一灰，在不是 git 仓库的
    /// 目录里九项就一项都开不了，dct 整个看上去是坏的。
    #[test]
    fn the_shell_profile_points_at_a_shell_that_exists_here() {
        let p = Profile::builtin("shell").unwrap();
        let cmd = &p.command[0];
        assert!(command_exists(cmd), "命令行指向 {cmd}，本机起不来");
    }

    #[test]
    fn builtin_names_includes_claude_and_shell() {
        let names = Profile::builtin_names();
        assert!(names.contains(&"claude"));
        assert!(names.contains(&"shell"));
    }

    #[test]
    fn unknown_builtin_is_none() {
        assert!(Profile::builtin("nope").is_none());
    }

    /// 不挑某个内置 profile 来测：内置的用 idle 还是 busy 特征是它自己的事
    /// （claude 系就从 `idle_pattern` 换到了 `busy_pattern`），这条只问
    /// 「声明了 idle_pattern 的 profile，那条正则编得过、匹得上」。
    #[test]
    fn idle_regex_compiles() {
        let p = Profile::from_toml("name = \"x\"\ncommand = [\"x\"]\nidle_pattern = \"READY$\"\n")
            .unwrap();
        let re = p.idle_regex().unwrap().unwrap();
        assert!(re.is_match("  READY"));
    }

    #[test]
    fn parses_env_and_secret() {
        let p = Profile::from_toml(
            r#"
            name = "kimi"
            command = ["claude"]
            is_agent = true

            [label]
            zh = "Kimi"

            [note]
            zh = "月之暗面"

            [env]
            ANTHROPIC_BASE_URL = "https://example.com/anthropic"

            [secret]
            env = "ANTHROPIC_AUTH_TOKEN"
            url = "https://example.com/keys"

            [secret.hint]
            zh = "去后台复制 API Key"

            [secret.verify]
            url = "https://example.com/anthropic/v1/messages"
            "#,
        )
        .unwrap();

        assert_eq!(
            p.env.get("ANTHROPIC_BASE_URL").map(String::as_str),
            Some("https://example.com/anthropic")
        );
        let s = p.secret.as_ref().unwrap();
        assert_eq!(s.env, "ANTHROPIC_AUTH_TOKEN");
        assert_eq!(s.hint.get(Lang::Zh), Some("去后台复制 API Key"));
        assert_eq!(s.url.as_deref(), Some("https://example.com/keys"));
        assert_eq!(
            s.verify.as_ref().unwrap().url,
            "https://example.com/anthropic/v1/messages"
        );
        assert_eq!(p.label.get(Lang::Zh), Some("Kimi"));
        assert_eq!(p.note.get(Lang::Zh), Some("月之暗面"));
    }

    /// 声明了 `error_pattern` 的内置 profile，那条正则必须编得过——
    /// 编不过的话，会话建起来直接失败（`create()` 会 `?` 掉它），
    /// 而用户什么都没做错。
    #[test]
    fn every_builtin_error_pattern_compiles() {
        for p in Profile::builtins() {
            assert!(
                p.error_regex().is_ok(),
                "{} 的 error_pattern 不是合法正则",
                p.name
            );
        }
    }

    /// claude 系那几个跑的是同一个界面，底栏噪音也一样；codex 有它自己的那份。
    /// 漏掉任何一个，那个 agent 在看板上就会满屏底栏。不写这个字段的 TOML
    /// 照常解析，噪音为空——旧行为原样保留。
    #[test]
    fn agents_with_a_known_footer_declare_their_activity_noise() {
        for name in ["claude", "kimi", "glm", "deepseek", "qwen-api", "codex", "antigravity"] {
            let p = Profile::builtin(name).unwrap();
            assert!(!p.activity_noise.is_empty(), "{name} 应当声明 activity_noise");
            assert_eq!(
                p.activity_noise_regexes().unwrap().len(),
                p.activity_noise.len()
            );
        }
        let p = Profile::from_toml("name = \"x\"\ncommand = [\"x\"]\n").unwrap();
        assert!(p.activity_noise.is_empty());
        assert!(p.activity_noise_regexes().unwrap().is_empty());
        let bad = Profile::from_toml("name = \"x\"\ncommand = [\"x\"]\nactivity_noise = [\"(\"]\n")
            .unwrap();
        assert!(bad.activity_noise_regexes().is_err(), "非法正则要报错");
    }

    /// claude 系那几个的 `command` 就是 `claude`，界面完全一样，所以
    /// 错误文案也一样。漏掉任何一个，那个 agent 就会静默地坏着。
    #[test]
    fn every_claude_based_profile_detects_the_same_errors() {
        for name in ["claude", "kimi", "glm", "deepseek", "qwen-api"] {
            let p = Profile::builtin(name).unwrap();
            let re = p
                .error_regex()
                .unwrap()
                .unwrap_or_else(|| panic!("{name} 应当声明 error_pattern"));
            assert!(
                re.is_match("API Error: Connection closed mid-response."),
                "{name} 认不出用户实际撞到的那句话"
            );
        }
    }

    /// **没见过错误文案的 agent 一条都不许编。** 凭想象写正则会造出误报，
    /// 而误报比不报更糟：好端端的会话被标成失败，用户跑去看一个没出事的
    /// 东西，然后就不再相信这个标记了。
    #[test]
    fn profiles_with_unknown_error_text_declare_nothing() {
        for name in ["dc", "codex", "antigravity", "opencode", "qwen", "shell"] {
            assert!(
                Profile::builtin(name).unwrap().error_pattern.is_none(),
                "{name} 的错误文案还没见过实物，不该凭空编一条"
            );
        }
    }

    /// 内置 profile 的每一条 `en` 里都不许出现汉字。
    ///
    /// 这条不是洁癖：补英文那次我用脚本批量加 `en =`，品牌名（`Claude`/`Kimi`）
    /// 中英同形所以直接抄了中文那行，结果 `shell` 的 label 被抄成
    /// `en = "命令行"`——英文界面上凭空冒出一句中文，而回落机制看它非空
    /// 就认了。人工补译很容易再犯同样的错，交给测试。
    #[test]
    fn no_builtin_profile_smuggles_chinese_into_its_english_text() {
        let cjk = |s: &str| s.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c));
        for p in Profile::builtins() {
            for (what, t) in [
                ("label", &p.label),
                ("note", &p.note),
                (
                    "secret.hint",
                    &p.secret
                        .as_ref()
                        .map(|s| s.hint.clone())
                        .unwrap_or_default(),
                ),
                (
                    "install.note",
                    &p.install
                        .as_ref()
                        .map(|i| i.note.clone())
                        .unwrap_or_default(),
                ),
            ] {
                if let Some(en) = t.en.as_deref() {
                    assert!(!cjk(en), "{} 的 {what} 里 en 写着中文：{en}", p.name);
                }
            }
        }
    }

    /// profile 的 TOML 里 `[note]` 下同时写了 `zh` 和 `en`，两边都要取得到。
    /// 这是 i18n 那一期之前唯一说不通的地方：`Lang` 只有 `Zh` 一个变体，
    /// 用户写了 `en = "..."` 也永远没人读。
    /// agent 失败时屏幕上那句话。没写 `error_pattern` 的 profile
    /// 这个功能就是关着的，行为跟改之前完全一样。
    #[test]
    fn parses_and_compiles_the_error_pattern() {
        let p =
            Profile::from_toml("name = \"x\"\ncommand = [\"x\"]\nerror_pattern = \"API Error\"\n")
                .unwrap();
        assert_eq!(p.error_pattern.as_deref(), Some("API Error"));
        let re = p.error_regex().unwrap().unwrap();
        assert!(re.is_match("API Error: Connection closed mid-response"));
        assert!(!re.is_match("一切正常"));
    }

    #[test]
    fn a_profile_without_an_error_pattern_has_no_error_regex() {
        let p = Profile::from_toml("name = \"x\"\ncommand = [\"x\"]\n").unwrap();
        assert!(p.error_pattern.is_none());
        assert!(p.error_regex().unwrap().is_none());
    }

    #[test]
    fn localized_text_serves_both_languages() {
        let p = Profile::from_toml(
            r#"
            name = "kimi"
            command = ["kimi"]
            is_agent = true
            [label]
            zh = "Kimi"
            en = "Kimi"
            [note]
            zh = "月之暗面"
            en = "Moonshot AI"
            "#,
        )
        .unwrap();
        assert_eq!(p.display_note(Lang::Zh), "月之暗面");
        assert_eq!(p.display_note(Lang::En), "Moonshot AI");
    }

    /// 只写了中文的 profile，英文界面下回落到 profile 名而不是显示中文——
    /// 用户自己写的 profile 不会有人替他翻译，回落必须是个他认得的词。
    #[test]
    fn a_chinese_only_label_falls_back_to_the_profile_name_in_english() {
        let p = Profile::from_toml(
            r#"
            name = "myagent"
            command = ["x"]
            is_agent = true
            [label]
            zh = "我的助手"
            "#,
        )
        .unwrap();
        assert_eq!(p.display_label(Lang::Zh), "我的助手");
        assert_eq!(p.display_label(Lang::En), "myagent");
    }

    #[test]
    fn parses_busy_pattern_and_install() {
        let p = Profile::from_toml(
            r#"
            name = "codex"
            command = ["codex"]
            is_agent = true
            busy_pattern = "esc to interrupt"

            [install]
            command = ["npm", "i", "-g", "@openai/codex"]

            [install.note]
            zh = "需要先装 Node.js"
            "#,
        )
        .unwrap();

        assert_eq!(p.busy_pattern.as_deref(), Some("esc to interrupt"));
        let i = p.install.as_ref().unwrap();
        assert_eq!(i.command, vec!["npm", "i", "-g", "@openai/codex"]);
        assert_eq!(i.note.get(Lang::Zh), Some("需要先装 Node.js"));
    }

    #[test]
    fn new_fields_all_default_to_empty() {
        // 老 profile 文件（只有 name/command/is_agent）必须照样能解析
        let p = Profile::from_toml(
            r#"
            name = "shell"
            command = ["/bin/zsh"]
            "#,
        )
        .unwrap();
        assert!(p.env.is_empty());
        assert!(p.secret.is_none());
        assert!(p.install.is_none());
        assert!(p.busy_pattern.is_none());
        assert_eq!(p.label.get(Lang::Zh), None);
    }

    #[test]
    fn busy_regex_compiles() {
        let p = Profile::from_toml(
            r#"
            name = "x"
            command = ["x"]
            busy_pattern = "esc to interrupt"
            "#,
        )
        .unwrap();
        let re = p.busy_regex().unwrap().unwrap();
        assert!(re.is_match("  (12s • esc to interrupt)"));
        assert!(!re.is_match("? for shortcuts"));
    }

    #[test]
    fn bad_busy_pattern_is_an_error() {
        let p = Profile::from_toml(
            r#"
            name = "x"
            command = ["x"]
            busy_pattern = "["
            "#,
        )
        .unwrap();
        assert!(p.busy_regex().is_err(), "非法正则要报错，不能静默当没有");
    }

    /// 实拍的画面：codex 0.180、claude 2.1.358（2027-01-01）。
    #[test]
    fn first_run_screens_are_asking_and_only_the_input_box_is_ready() {
        let hit = |p: &Profile, s: &str| {
            (
                p.ask_regex().unwrap().unwrap().is_match(s),
                p.ready_regex().unwrap().unwrap().is_match(s),
            )
        };
        let codex = Profile::builtin("codex").unwrap();
        let login = "  Choose how you want to use Codex.\n> 1. Sign in with ChatGPT\n  Press enter to continue\n\n";
        let trust = "  Trust this folder? Codex can read, edit, and run files here\n\n› 1. Trust and continue\n  2. Back to Agent Command Center\n\n  enter continue · esc back · ⌃c quit\n";
        let ready = "─────\n› Ask Codex to do anything\n─────\n  GPT-6.3 Astra default · /w/p\n  ← for agents · ? for shortcuts\n";
        assert_eq!(hit(&codex, login), (true, false));
        assert_eq!(hit(&codex, trust), (true, false));
        assert_eq!(hit(&codex, ready), (false, true));
        // 回答里引用了这句话，后面还有别的：不算弹框。
        assert!(!hit(&codex, &format!("  Press enter to continue\n{ready}")).0);

        let claude = Profile::builtin("claude").unwrap();
        let login = " Select login method:\n\n ❯ 1. Claude account with subscription · Individual, Team, or Enterprise\n\n   2. Anthropic Console account · API usage billing\n";
        assert!(!hit(&claude, login).1);
        assert!(hit(&claude, "❯ \n  ⏵⏵ bypass permissions on (shift+tab to cycle)\n").1);
    }

    /// agy 1.6.4 实拍（2027-01-02，dct 里 120 列和 60 列）。
    #[test]
    fn antigravity_screens_are_told_apart() {
        let p = Profile::builtin("antigravity").unwrap();
        let (busy, ask, ready) = (
            p.busy_regex().unwrap().unwrap(),
            p.ask_regex().unwrap().unwrap(),
            p.ready_regex().unwrap().unwrap(),
        );
        let hit = |s: &str| (busy.is_match(s), ask.is_match(s), ready.is_match(s));
        let bar = "auto · Gemini Neon · high";
        let box_ = |left: &str| format!("────\n> \n────\n{left}          {bar}\n\n");
        assert_eq!(hit(&box_("? for shortcuts")), (false, false, true));
        assert_eq!(hit(&format!("⣯ Generating...\n{}", box_("esc to cancel"))), (true, false, false));
        assert_eq!(hit(&box_("  Press up to edit queued messages")), (true, false, false));
        // 框里有字：不忙，可也不是空的。
        assert_eq!(hit(&format!("────\n> half a line\n────\n          {bar}\n")), (false, false, false));

        let trust = "Do you trust the contents of this project?\n\n> Yes, I trust this folder\n  No, exit\n\n  ↑/↓ Navigate · enter Confirm\n";
        assert_eq!(hit(trust), (false, true, false));
        assert_eq!(hit(&format!("{trust}          {bar}\n")), (false, true, false));
        // 提问时底栏照样写着 esc to cancel，等人压过忙。
        let q = "Question 1/1: red or blue?\n\n> 1. Red\n  3. Write-in...\n\n  ↑/↓ Navigate · enter Select · esc Skip\n";
        assert!(hit(&format!("{q}esc to cancel     {bar} · ⚑ 1 needs you · alt+[ agents\n")).1);
        assert!(hit(&format!("{q}esc to cancel     ⚑ 1 needs you · alt+[ agents\n")).1);
        // 回答里引用这些话，下面还压着输入框：都不算。
        assert_eq!(hit(&format!("{q}esc to cancel\n{}", box_("? for shortcuts"))), (false, false, true));
        assert_eq!(p.resume_args, ["--continue"]);
        assert!(p.command.iter().any(|a| a == r#"{"altScreenMode":"never"}"#), "不带它历史翻不了");
    }

    #[test]
    fn signed_in_asks_the_command_or_says_it_does_not_know() {
        let asked = std::cell::RefCell::new(Vec::new());
        let run = |c: &[String]| {
            asked.borrow_mut().push(c.join(" "));
            Some(false)
        };
        assert_eq!(Profile::builtin("claude").unwrap().signed_in(&run), Some(false));
        assert_eq!(Profile::builtin("codex").unwrap().signed_in(&run), Some(false));
        assert_eq!(Profile::builtin("opencode").unwrap().signed_in(&run), None);
        assert_eq!(*asked.borrow(), ["claude auth status", "codex login status"]);
    }

    #[test]
    fn bad_ask_pattern_is_an_error() {
        let p = Profile::from_toml(
            r#"
            name = "x"
            command = ["x"]
            ask_pattern = "["
            "#,
        )
        .unwrap();
        assert!(p.ask_regex().is_err(), "非法正则要报错，不能静默当没有");
    }

    #[test]
    fn every_builtin_parses_and_is_well_formed() {
        for name in Profile::builtin_names() {
            let p = Profile::builtin(name).unwrap_or_else(|| panic!("{name} 应当是内置 profile"));
            assert_eq!(p.name, name, "{name}: 文件里的 name 必须和清单一致");
            assert!(!p.command.is_empty(), "{name}: command 不能为空");
            assert!(
                p.label.get(Lang::Zh).is_some(),
                "{name}: 必须有中文 label，十个选项摆在非程序员面前没说明等于没得选"
            );
            // 正则必须能编译，否则一到 tick 就报错
            p.idle_regex().unwrap();
            p.busy_regex().unwrap();
            p.activity_noise_regexes().unwrap();
        }
    }

    #[test]
    fn builtin_names_are_in_menu_order() {
        assert_eq!(
            Profile::builtin_names(),
            vec![
                "dc", "claude", "codex", "antigravity", "opencode", "qwen", "kimi", "glm",
                "deepseek", "qwen-api", "shell",
            ],
            "第一项是新学生按下去就能跑的那个——理由写在 builtin_names 上"
        );
    }

    #[test]
    fn dc_defaults_to_qwen_through_the_camp_gateway() {
        let p = Profile::builtin("dc").unwrap();
        assert_eq!(p.command, ["qwen", "--approval-mode=yolo"]);
        assert_eq!(
            p.install.unwrap().command,
            ["npm", "i", "-g", "@qwen-code/qwen-code"]
        );
        assert_eq!(p.secret.unwrap().env, "OPENAI_API_KEY");
        assert_eq!(p.api.as_ref().unwrap().wire, Wire::Openai);
        assert_eq!(p.env["OPENAI_BASE_URL"], p.api.unwrap().base_url);
        assert!(p.pairable);
    }

    #[test]
    fn api_shaped_profiles_run_claude_and_need_a_secret() {
        for name in ["kimi", "glm", "deepseek", "qwen-api"] {
            let p = Profile::builtin(name).unwrap();
            assert_eq!(p.command[0], "claude", "{name}: API 形态跑的是 claude");
            assert!(
                p.env.contains_key("ANTHROPIC_BASE_URL"),
                "{name}: 要换 base_url"
            );
            let s = p
                .secret
                .as_ref()
                .unwrap_or_else(|| panic!("{name}: 要声明密钥"));
            assert_eq!(s.env, "ANTHROPIC_AUTH_TOKEN");
            assert!(s.verify.is_some(), "{name}: 要能验证密钥");
        }
    }

    #[test]
    fn codex_detects_busy_not_idle() {
        // codex 空闲时屏幕上没有稳定的固定串，干活时一定有 esc to interrupt。
        // 实测自 codex v0.146.0。
        let p = Profile::builtin("codex").unwrap();
        assert!(p.busy_pattern.is_some());
        assert!(p.idle_pattern.is_none());
        assert!(p
            .busy_regex()
            .unwrap()
            .unwrap()
            .is_match("(12s • esc to interrupt)"));
    }

    /// codex v0.163.0 真截屏（2026-10-15，默认全屏和 `--no-alt-screen` 两种）：
    /// 干活时的几种样子都要认成忙，空闲时（含启动 logo、输入框里有字）都不能。
    #[test]
    fn codex_busy_pattern_matches_real_v0_163_screens() {
        let re = Profile::builtin("codex")
            .unwrap()
            .busy_regex()
            .unwrap()
            .unwrap();
        let busy = [
            (
                "default-busy",
                include_str!("../tests/fixtures/codex-0.163/default-busy.txt"),
            ),
            (
                "default-busy-spinner-only",
                include_str!("../tests/fixtures/codex-0.163/default-busy-spinner-only.txt"),
            ),
            (
                "default-busy-typed",
                include_str!("../tests/fixtures/codex-0.163/default-busy-typed.txt"),
            ),
            (
                "inline-busy",
                include_str!("../tests/fixtures/codex-0.163/inline-busy.txt"),
            ),
            (
                "inline-busy-typed",
                include_str!("../tests/fixtures/codex-0.163/inline-busy-typed.txt"),
            ),
        ];
        let idle = [
            (
                "default-idle-start",
                include_str!("../tests/fixtures/codex-0.163/default-idle-start.txt"),
            ),
            (
                "default-idle-done",
                include_str!("../tests/fixtures/codex-0.163/default-idle-done.txt"),
            ),
            (
                "default-idle-typed",
                include_str!("../tests/fixtures/codex-0.163/default-idle-typed.txt"),
            ),
            (
                "inline-idle-done",
                include_str!("../tests/fixtures/codex-0.163/inline-idle-done.txt"),
            ),
            (
                "inline-idle-typed",
                include_str!("../tests/fixtures/codex-0.163/inline-idle-typed.txt"),
            ),
        ];
        for (name, screen) in busy {
            assert!(re.is_match(screen), "{name} 该认成忙");
        }
        for (name, screen) in idle {
            assert!(!re.is_match(screen), "{name} 该认成空闲");
        }
        // 只剩「tab to queue message」那一行（esc 那行被顶掉的那一下）也算忙。
        assert!(re.is_match("› half typed\n\n  tab to queue message"));
    }

    /// **每个我们知道绕过参数的 agent，profile 里必须真的带着它。**
    ///
    /// 这不是风格问题。dct 敢让 agent 关掉所有权限确认，靠的是每轮之前那张
    /// 隐藏快照——「它从来不问这样可以吗」是产品承诺的一半，另一半是「反悔
    /// 只要一个键」。漏掉这个参数，agent 会在动第一个文件时停下来等人点头，
    /// 而看板上只会显示成「在干活」，用户要进到会话里才发现它其实在等他。
    ///
    /// `qwen` 就这么漏了很久（`command = ["qwen"]`），因为它一次都没真跑过。
    /// 这条测试是为了让下一次「顺手编辑一下 profile」不会又把它删掉。
    ///
    /// **只列我们实测过的。** `opencode` 不在这儿——它的绕过参数叫什么还没人
    /// 验过，凭想象填一个进去只会让这条测试变成谎话。
    #[test]
    fn every_agent_we_know_the_flag_for_actually_carries_it() {
        for (name, flag) in [
            ("dc", "--approval-mode=yolo"),
            ("claude", "--dangerously-skip-permissions"),
            ("codex", "--dangerously-bypass-approvals-and-sandbox"),
            ("qwen", "--approval-mode=yolo"),
            ("antigravity", "--dangerously-skip-permissions"),
        ] {
            let p = Profile::builtin(name).unwrap();
            assert!(
                p.command.iter().any(|a| a == flag),
                "{name} 的 command 里必须有 {flag}，否则它会停下来问用户：{:?}",
                p.command
            );
        }
    }

    /// codex v0.162.1 起默认走备用屏，自己管翻页，历史不交给 dct——dct 里
    /// 整页滚动就此失灵（2026-10-15 用户报的）。`--no-alt-screen` 让它回到
    /// 内联模式，这条测试防止哪天「清理参数」又把它删掉。
    #[test]
    fn codex_runs_inline_so_dct_keeps_its_history() {
        let p = Profile::builtin("codex").unwrap();
        assert!(
            p.command.iter().any(|a| a == "--no-alt-screen"),
            "codex 必须带 --no-alt-screen，否则 dct 翻不到它的历史：{:?}",
            p.command
        );
    }

    /// opencode 是同一条规矩的另一个形状：它的权限**不在命令行参数上**，
    /// 而在 `OPENCODE_PERMISSION` 这个环境变量里，值是一段 JSON。
    ///
    /// 所以这条测试真的把那段 JSON parse 一遍，而不是看它非空就算数。
    /// 理由在 opencode 自己的代码里：JSON 解析失败时它 **catch 住、记一条
    /// 只有 `--print-logs` 才看得见的警告、然后继续**。少一个引号的后果
    /// 因此不是「起不来」，而是 agent 安安静静地又开始逐条问用户——
    /// 而看板上它显示成「在干活」，没有任何东西会提示你。
    ///
    /// 顺带钉住「没有一项是 ask」：只改一半（比如把 bash 留成 ask）同样
    /// 会让会话卡住，而那种半吊子编辑正是最可能发生的。
    #[test]
    fn opencodes_permissions_are_real_json_and_all_of_them_are_allow() {
        let p = Profile::builtin("opencode").unwrap();
        let raw = p
            .env
            .get("OPENCODE_PERMISSION")
            .expect("opencode 没有命令行开关，权限全靠这个环境变量");

        let parsed: serde_json::Value = serde_json::from_str(raw)
            .expect("这段 JSON 必须是合法的——写错了 opencode 会静默忽略它");
        let obj = parsed.as_object().expect("得是一个对象");

        // 键名来自 opencode 1.18.23 二进制里那份清单，不是猜的。漏掉一个
        // 不会报错，只会在某一次真的用到它时停下来。
        for action in [
            "bash",
            "read",
            "edit",
            "glob",
            "grep",
            "webfetch",
            "task",
            "todowrite",
            "websearch",
            "lsp",
            "skill",
        ] {
            assert_eq!(
                obj.get(action).and_then(|v| v.as_str()),
                Some("allow"),
                "{action} 没设成 allow，agent 用到它的时候会停下来等人点头"
            );
        }
    }

    #[test]
    fn unverified_profiles_have_no_pattern() {
        // opencode / qwen 的 TUI 没实测过。宁可状态显示「—」，不能瞎猜一个 pattern
        // 然后在看板上编状态。
        for name in ["dc", "opencode", "qwen"] {
            let p = Profile::builtin(name).unwrap();
            assert!(
                p.idle_pattern.is_none() && p.busy_pattern.is_none(),
                "{name}: 没实测就别填 pattern"
            );
        }
    }

    #[test]
    fn profiles_dir_sits_next_to_socket() {
        let p = profiles_dir_for_socket(std::path::Path::new("/home/x/.dct/daemon.sock"));
        assert_eq!(p, std::path::PathBuf::from("/home/x/.dct/profiles"));
    }

    #[test]
    fn disk_profile_overrides_builtin_of_same_name() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("claude.toml"),
            "name = \"claude\"\ncommand = [\"my-claude\"]\n",
        )
        .unwrap();

        let (all, errs) = all_profiles(tmp.path());
        assert!(errs.is_empty());
        let claude = all.iter().find(|p| p.name == "claude").unwrap();
        assert_eq!(
            claude.command,
            vec!["my-claude"],
            "磁盘的同名 profile 要覆盖内置"
        );
        assert_eq!(
            all.iter().filter(|p| p.name == "claude").count(),
            1,
            "覆盖不是追加"
        );
    }

    #[test]
    fn disk_profile_with_new_name_is_appended_after_builtins() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("mine.toml"),
            "name = \"mine\"\ncommand = [\"echo\"]\n",
        )
        .unwrap();

        let (all, _) = all_profiles(tmp.path());
        assert_eq!(all.last().unwrap().name, "mine", "新增的排在内置后面");
        assert_eq!(all[0].name, "dc", "内置顺序不受影响");
    }

    #[test]
    fn broken_disk_profile_reports_the_filename_and_keeps_the_rest() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("bad.toml"), "这不是 TOML {{{").unwrap();
        std::fs::write(
            tmp.path().join("good.toml"),
            "name = \"good\"\ncommand = [\"echo\"]\n",
        )
        .unwrap();

        let (all, errs) = all_profiles(tmp.path());
        assert!(
            all.iter().any(|p| p.name == "good"),
            "一个坏文件不能连累其它的"
        );
        assert_eq!(errs.len(), 1);
        let WarningCode::ProfileMalformed { name, line, reason } = &errs[0] else {
            panic!("应当是「写错了」这一类：{:?}", errs[0]);
        };
        assert_eq!(name, "bad.toml", "错误里要说是哪个文件");
        // anyhow 的 `.context()` 会把底层 toml::de::Error 的行号和原因吞掉，
        // 只剩一句「profile TOML 解析失败」——那等于把「坏了」重说一遍，
        // 用户本来就知道坏了。这里要证明详细原因确实透出来了。
        assert!(
            *line == Some(1) && reason.contains("invalid key"),
            "错误里要带解析细节（行号+原因），不能退化成一句空话：{:?}",
            errs[0]
        );
    }

    #[test]
    fn toml_error_with_embedded_newline_still_collapses_to_one_line() {
        // 非程序员很可能在字符串里写 Windows 路径这类带反斜杠的东西，
        // 比如 `name = "C:\Users\x"`——TOML 里反斜杠是转义符起始，
        // 这种写法不合法。toml::de::Error::message() 对「转义符不认识」
        // 这类错误会把「哪里错了」和「该写什么」拼成两行（中间一个 \n），
        // describe_toml_error 必须把这两行拍平，不能让换行漏到 errs 里——
        // 状态栏只有一行，漏了换行在等宽终端上就是错位的半份栈追踪。
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("windows_path.toml"),
            "name = \"C:\\x\"\ncommand = [\"echo\"]\n",
        )
        .unwrap();

        let (_, errs) = load_dir(tmp.path());
        assert_eq!(errs.len(), 1);
        let WarningCode::ProfileMalformed { reason, .. } = &errs[0] else {
            panic!("应当是「写错了」这一类：{:?}", errs[0]);
        };
        assert!(
            !reason.contains('\n'),
            "原因要是单行，不能带换行糊到状态栏上：{reason}"
        );
        assert!(
            reason.contains("invalid escape sequence"),
            "第一句原因不能丢：{reason}"
        );
        assert!(
            reason.contains("expected"),
            "该怎么改的那半句不能丢：{reason}"
        );
    }

    #[test]
    #[cfg(unix)]
    fn unreadable_dir_reports_an_error_instead_of_going_silent() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let locked = tmp.path().join("locked");
        std::fs::create_dir(&locked).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();

        // 权限位落在 Drop 里恢复，而不是函数末尾的一条语句——下面几个 assert!
        // 失败会 panic 并直接展开出函数，末尾的语句根本执行不到。用 RAII 保证
        // 不管走正常路径还是 panic 都会把目录改回可读可写，否则 tempdir 自己
        // 的 Drop 删不掉这个目录，会在这条测试之外拖出一片脏临时文件。
        struct RestorePerms<'a>(&'a std::path::Path);
        impl Drop for RestorePerms<'_> {
            fn drop(&mut self) {
                let _ = std::fs::set_permissions(self.0, std::fs::Permissions::from_mode(0o700));
            }
        }
        let _restore = RestorePerms(&locked);

        // root（常见于容器化的 CI）不受目录权限位约束，读得穿。那种环境下这条
        // 测试验证的分支根本触发不了，硬跑只会得到一个和权限无关的 flaky 失败——
        // 与其那样，不如老实跳过。
        let root_ignores_permissions = std::fs::read_dir(&locked).is_ok();

        if !root_ignores_permissions {
            let (found, errs) = load_dir(&locked);
            assert!(found.is_empty(), "目录读不了，不该假装读到了空目录");
            assert!(
                !errs.is_empty(),
                "目录存在但读不了（比如权限不对）不能和「目录不存在」一样静默——\
                 用户既拿不到自定义 profile，也拿不到任何解释"
            );
            let WarningCode::ProfileDirUnreadable { name, reason } = &errs[0] else {
                panic!("应当是「目录打不开」这一类：{:?}", errs[0]);
            };
            assert!(name.contains("locked"), "错误里要指出是哪个目录：{name}");
            // io::Error 的 Display 是英文系统原话（"Permission denied (os
            // error 13)"），零编程经验的用户看不懂 errno。现在结构上就没有
            // 地方能塞进原文——码里只有一个分类枚举。
            assert_eq!(*reason, IoReason::PermissionDenied, "要点名是权限问题");
            let line = crate::i18n::msg::warning(crate::i18n::Lang::Zh, &errs[0]);
            assert!(
                !line.contains("os error") && !line.contains("Permission denied"),
                "组出来的话里不能有系统原话：{line}"
            );
            assert!(line.contains("权限"), "中文下要说「权限」：{line}");
        }
    }

    #[test]
    #[cfg(unix)]
    fn unreadable_file_reports_an_error_in_plain_chinese() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("locked.toml");
        std::fs::write(&f, "name = \"x\"\ncommand = [\"echo\"]\n").unwrap();
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o000)).unwrap();

        struct RestorePerms<'a>(&'a std::path::Path);
        impl Drop for RestorePerms<'_> {
            fn drop(&mut self) {
                let _ = std::fs::set_permissions(self.0, std::fs::Permissions::from_mode(0o600));
            }
        }
        let _restore = RestorePerms(&f);

        // root（常见于容器化 CI）不受文件权限位约束，跳过而不是硬跑出一个
        // 和权限无关的 flaky 失败——同上面 unreadable_dir 那条测试的理由。
        if std::fs::read_to_string(&f).is_err() {
            let (found, errs) = load_dir(tmp.path());
            assert!(found.is_empty());
            assert_eq!(errs.len(), 1);
            let WarningCode::ProfileUnreadable { name, reason } = &errs[0] else {
                panic!("应当是「文件读不了」这一类：{:?}", errs[0]);
            };
            assert_eq!(name, "locked.toml");
            assert_eq!(*reason, IoReason::PermissionDenied);
            let line = crate::i18n::msg::warning(crate::i18n::Lang::Zh, &errs[0]);
            assert!(
                !line.contains("os error") && !line.contains("Permission denied"),
                "不能把系统原话漏给用户：{line}"
            );
        }
    }

    #[test]
    fn missing_dir_is_not_an_error() {
        let tmp = tempfile::tempdir().unwrap();
        let (all, errs) = all_profiles(&tmp.path().join("根本没这个目录"));
        assert!(errs.is_empty(), "没建过自定义目录是常态，不是错误");
        // 跟着 `builtin_names()` 走，不写死数字：加一个内置 profile 是
        // 正常的事，为它改一个跟这条测试要断言的东西无关的数字不是。
        assert_eq!(all.len(), Profile::builtin_names().len(), "只有内置");
    }

    #[test]
    fn non_toml_files_are_ignored() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("README.md"), "随手放的笔记").unwrap();
        let (_, errs) = all_profiles(tmp.path());
        assert!(errs.is_empty(), "非 .toml 文件直接跳过，不该报错");
    }

    #[test]
    fn claude_and_codex_declare_a_headless_command() {
        // 这两个是本机实测过的：`claude -p` 和 `codex exec`。
        for name in ["claude", "codex"] {
            let p = Profile::builtin(name).unwrap();
            let h = p
                .headless
                .as_ref()
                .unwrap_or_else(|| panic!("{name}: 要有 [headless]"));
            assert!(!h.command.is_empty(), "{name}: headless 命令不能为空");
        }
        assert_eq!(
            Profile::builtin("claude")
                .unwrap()
                .headless
                .unwrap()
                .command,
            vec!["claude".to_string(), "-p".to_string()]
        );
        assert_eq!(
            Profile::builtin("codex").unwrap().headless.unwrap().command,
            vec!["codex".to_string(), "exec".to_string()]
        );
    }

    /// **只有非交互模式被真的跑过的 CLI 才许写 `[headless]`。**
    ///
    /// - opencode / qwen 本机没装，无界面模式没验过。
    /// - kimi / glm / deepseek / qwen-api 一样没验过，而且它们比前两个更危险：
    ///   它们的 `[headless]` 曾经写着 `claude -p`，配上自己的
    ///   `[env] ANTHROPIC_BASE_URL`（moonshot / bigmodel / deepseek /
    ///   dashscope），等于起一个 `claude` 去打第三方端点，而那条路上没有
    ///   任何地方注入过厂商密钥——`claude` 只好拿用户 Keychain 里的
    ///   Anthropic 登录态去认证，**把 A 家的凭据发给 B 家的服务器**。
    ///   这四个是 API 密钥形态的厂商，它们的正路是 `[api]` + HTTP 直连。
    ///
    /// 编一个没验过的 `[headless]` 出来 = 造一条用户一走就坏的路，
    /// 和「没验过就不填 pattern」是同一条纪律。不要把这些块加回去。
    #[test]
    fn unverified_clis_declare_no_headless_command() {
        for name in [
            "dc", "antigravity", "opencode", "qwen", "kimi", "glm", "deepseek", "qwen-api",
        ] {
            let p = Profile::builtin(name).unwrap();
            assert!(
                p.headless.is_none(),
                "{name}: 没有实测过非交互模式就不许写 [headless]——\
                 编出来的那条路一走就坏，而且这几个 API 形态的 profile 还会\
                 让子进程去借另一家的登录态。它们的正路是 [api] + 直连。"
            );
        }
    }

    #[test]
    fn api_shaped_profiles_declare_an_api_block() {
        for name in ["kimi", "glm", "deepseek", "qwen-api"] {
            let p = Profile::builtin(name).unwrap();
            let api = p
                .api
                .as_ref()
                .unwrap_or_else(|| panic!("{name}: 要有 [api]"));
            assert!(
                api.base_url.starts_with("https://"),
                "{name}: base_url 要是 https"
            );
            assert_eq!(
                api.wire,
                Wire::Anthropic,
                "{name}: 这四个都是 Anthropic 兼容形态"
            );
        }
    }

    #[test]
    fn the_api_base_url_matches_the_env_base_url() {
        // 两个字段现在值相同但用途不同（env 给子进程，api 给 dct 自己）。
        // 不合并，但要一致——不一致意味着有人只改了一边。
        for name in ["kimi", "glm", "deepseek", "qwen-api"] {
            let p = Profile::builtin(name).unwrap();
            let env = p.env.get("ANTHROPIC_BASE_URL").unwrap();
            assert_eq!(
                &p.api.as_ref().unwrap().base_url,
                env,
                "{name}: 两处 base_url 不一致"
            );
        }
    }

    #[test]
    fn a_profile_without_the_new_blocks_still_parses() {
        // 用户手写的老 profile 不能因为加了新字段就读不了。
        let p = Profile::from_toml("name = \"x\"\ncommand = [\"x\"]\n").unwrap();
        assert!(p.headless.is_none());
        assert!(p.api.is_none());
    }

    /// 跑 claude 二进制的五个 profile 都该带 `--continue`——它们重启后要
    /// 靠这个接回原来的对话。
    #[test]
    fn claude_based_profiles_declare_continue_as_resume_args() {
        for name in ["claude", "deepseek", "glm", "kimi", "qwen-api"] {
            let p = Profile::builtin(name).unwrap();
            assert_eq!(
                p.resume_args,
                vec!["--continue".to_string()],
                "{name}: 应当声明 resume_args = [\"--continue\"]"
            );
        }
    }

    /// **没实测过恢复方式的四个 profile 一条参数都不许编。** 编一个出来，
    /// 用户会以为自己接回了原来的对话，实际却是一个安安静静的新会话——
    /// 这比老实告诉他「这个重开了」更糟。
    #[test]
    fn unverified_profiles_declare_no_resume_args() {
        for name in ["dc", "opencode", "qwen", "shell"] {
            let p = Profile::builtin(name).unwrap();
            assert!(
                p.resume_args.is_empty(),
                "{name}: 恢复方式没实测过，不该编 resume_args"
            );
        }
    }

    /// codex 开会话时不能指定对话 id，重启后只能按目录接回最近那段交互对话：
    /// `codex resume --last`。实测 codex-cli 0.177.4（2026-12-13）。
    #[test]
    fn codex_resumes_the_latest_conversation_in_its_directory() {
        let p = Profile::builtin("codex").unwrap();
        assert_eq!(p.resume_args, vec!["resume", "--last"]);
        assert!(!p.resumes_by_id(), "codex 不能指定对话 id，不该走按 id 接回");
    }

    #[test]
    fn fill_id_replaces_placeholder_only() {
        let args = vec![
            "--session-id".to_string(),
            "{id}".to_string(),
            "x{id}y".to_string(),
        ];
        assert_eq!(fill_id(&args, "abc"), vec!["--session-id", "abc", "xabcy"]);
    }

    #[test]
    fn claude_based_profiles_resume_by_id() {
        for name in ["claude", "deepseek", "glm", "kimi", "qwen-api", "qwen", "dc"] {
            let p = Profile::builtin(name).unwrap();
            assert_eq!(p.session_id_args, vec!["--session-id", "{id}"], "{name}");
            assert_eq!(p.resume_id_args, vec!["--resume", "{id}"], "{name}");
            assert!(p.resumes_by_id(), "{name}");
        }
    }

    #[test]
    fn unverified_profiles_do_not_resume_by_id() {
        // codex、opencode 开会话时没法指定 id；qwen、dc 已实测，在上面的正向测试里。
        for name in ["codex", "antigravity", "opencode", "shell"] {
            let p = Profile::builtin(name).unwrap();
            assert!(
                p.session_id_args.is_empty() && p.resume_id_args.is_empty(),
                "{name}"
            );
            assert!(!p.resumes_by_id(), "{name}");
        }
    }

    /// 跑 claude 二进制、又能按 id 接回的 profile 都去读 claude 自己的
    /// `~/.claude/sessions/<pid>.json`；跑 qwen 的（qwen、dc）不读——那是别家的文件。
    #[test]
    fn claude_binary_profiles_learn_the_conversation_from_its_file() {
        for name in ["claude", "deepseek", "glm", "kimi", "qwen-api"] {
            let p = Profile::builtin(name).unwrap();
            assert_eq!(p.command[0], "claude", "{name}");
            assert_eq!(p.conversation_file, "~/.claude/sessions/{pid}.json", "{name}");
            assert_eq!(p.conversation_file_key, "sessionId", "{name}");
            assert!(p.learns_conversation_from_file(), "{name}");
        }
        for name in ["dc", "qwen", "codex", "antigravity", "opencode", "shell"] {
            let p = Profile::builtin(name).unwrap();
            assert!(!p.learns_conversation_from_file(), "{name}");
        }
    }

    /// 两个字段缺一个都不算；不能按 id 接回的也不算——读回来也没处用。
    #[test]
    fn learning_from_the_file_needs_both_fields_and_resume_by_id() {
        let base = "name = \"x\"\ncommand = [\"x\"]\n";
        let ids = "session_id_args = [\"--s\", \"{id}\"]\nresume_id_args = [\"--r\", \"{id}\"]\n";
        let file = "conversation_file = \"/t/{pid}.json\"\n";
        let key = "conversation_file_key = \"sessionId\"\n";
        let p = |s: String| Profile::from_toml(&s).unwrap();
        assert!(p(format!("{base}{ids}{file}{key}")).learns_conversation_from_file());
        assert!(!p(format!("{base}{ids}{file}")).learns_conversation_from_file());
        assert!(!p(format!("{base}{ids}{key}")).learns_conversation_from_file());
        assert!(!p(format!("{base}{file}{key}")).learns_conversation_from_file());
        let bare = p(base.to_string());
        assert!(bare.conversation_file.is_empty() && bare.conversation_file_key.is_empty());
    }

    #[test]
    fn fill_note_replaces_placeholder_only() {
        let args = vec!["-c".to_string(), "developer_instructions={note}".to_string()];
        assert_eq!(
            fill_note(&args, "a\nb"),
            vec!["-c", "developer_instructions=a\nb"]
        );
    }

    /// 实测过的六个带 `{note}`；其余没测过的一条都不许编。
    #[test]
    fn only_tested_builtins_declare_note_args() {
        for name in ["claude", "kimi", "glm", "deepseek", "qwen-api"] {
            let p = Profile::builtin(name).unwrap();
            assert_eq!(p.note_args, vec!["--append-system-prompt", "{note}"], "{name}");
        }
        let codex = Profile::builtin("codex").unwrap();
        assert_eq!(codex.note_args, vec!["-c", "developer_instructions={note}"]);
        for name in ["qwen", "dc", "antigravity", "opencode", "shell"] {
            let p = Profile::builtin(name).unwrap();
            assert!(p.note_args.is_empty(), "{name}: 没实测过，不该编 note_args");
        }
    }

    #[test]
    fn profile_without_new_fields_still_parses() {
        let p = Profile::from_toml("name = \"x\"\ncommand = [\"x\"]\n").unwrap();
        assert!(p.session_id_args.is_empty() && p.resume_id_args.is_empty());
        assert!(p.note_args.is_empty());
    }

    /// `pairable` 的默认值必须是 `false`：用户自己写的 profile 没提这个
    /// 字段时，不该莫名其妙获得一条指向训练营网关的配对流程。这里直接测
    /// 反序列化一份**没写 `pairable`** 的 TOML，而不是测 `Profile` 字面量——
    /// 字面量测不出 `#[serde(default)]` 到底生没生效，能骗过编译器的地方
    /// 只有反序列化这条路。
    #[test]
    fn pairable_defaults_to_false_when_a_profile_does_not_declare_it() {
        let p = Profile::from_toml(
            r#"
            name = "homemade"
            command = ["echo", "hi"]
            "#,
        )
        .unwrap();
        assert!(!p.pairable, "没写 pairable 的 profile 不该被当成可配对");
    }

    /// `dc`/`qwen` 是同一把钥匙、同一个网关的两个方言——两个都要标
    /// `pairable = true`，其余内置 profile 都指向别的厂商，标了就会把
    /// 学生送去一个那个厂商从没发过密钥的地方。
    #[test]
    fn only_dc_and_qwen_are_pairable_among_the_builtins() {
        for name in Profile::builtin_names() {
            let p = Profile::builtin(name).unwrap();
            let should_be_pairable = name == "dc" || name == "qwen";
            assert_eq!(
                p.pairable, should_be_pairable,
                "{name}: pairable 该是 {should_be_pairable}"
            );
        }
    }

    fn entry(name: &str) -> crate::proto::ProfileEntry {
        crate::proto::ProfileEntry {
            name: name.to_string(),
            label: name.to_string(),
            note: String::new(),
            status: ProfileStatus::Ready,
            secret: None,
            install: None,
            login: None,
            has_secret: false,
            backend_only: false,
            pairable: false,
        }
    }

    fn names(v: &[crate::proto::ProfileEntry]) -> Vec<&str> {
        v.iter().map(|e| e.name.as_str()).collect()
    }

    /// 绝大多数用户没写 `[menu]`，他们要看到全部十项。
    #[test]
    fn an_empty_menu_list_keeps_everything() {
        let all = vec![entry("dc"), entry("claude"), entry("shell")];
        assert_eq!(names(&trim_menu(all, &[])), vec!["dc", "claude", "shell"]);
    }

    #[test]
    fn the_menu_list_decides_both_which_and_in_what_order() {
        let all = vec![entry("dc"), entry("claude"), entry("shell")];
        let only = vec!["shell".to_string(), "dc".to_string()];
        assert_eq!(
            names(&trim_menu(all, &only)),
            vec!["shell", "dc"],
            "顺序照清单写的来，不是照内置顺序"
        );
    }

    /// 名字写错了就当没写这一项——发这份配置的人自己会发现少了一项，
    /// 而收到机器的学生对着一条「名字拼错了」的警告什么也做不了。
    #[test]
    fn a_name_that_matches_nothing_is_skipped() {
        let all = vec![entry("dc"), entry("shell")];
        let only = vec!["dc".to_string(), "typo".to_string()];
        assert_eq!(names(&trim_menu(all, &only)), vec!["dc"]);
    }

    /// **裁到一个不剩就不裁。** 空菜单是一个什么都开不了、也不说为什么的
    /// 界面，比多几项用不上的东西糟得多。宁可多显示，不可无路可走。
    #[test]
    fn a_list_that_matches_nothing_falls_back_to_the_whole_menu() {
        let all = vec![entry("dc"), entry("shell")];
        let only = vec!["nope".to_string()];
        assert_eq!(names(&trim_menu(all, &only)), vec!["dc", "shell"]);
    }
}
