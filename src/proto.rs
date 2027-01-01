use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use crate::git::FileStat;
use crate::profile::ProfileStatus;
use crate::pty::ScreenSpan;
use crate::mesh::task::choose::{Need, Offer, Why};
use crate::sys::load::MachineLoad;
use crate::session::{ScrollBy, ScrollState, SessionInfo, SessionState};

/// 界面和守护进程之间的线上契约版本。**改了协议就要加一。**
///
/// 这两个东西是分开升级的：守护进程一活就是好几天（它活得久正是这个产品
/// 存在的理由），用户装了新版本 dct 之后，跟他说话的还是几天前那个进程。
/// 协议一改，新界面发的请求旧守护进程就解不出来——2026-08-05 的现场是
/// `Profiles` 加了 `lang` 字段之后，按 n 只弹一句「拿不到 agent 列表」，
/// 没有任何线索指向真正的原因。
///
/// `the_request_shape_is_pinned_to_the_protocol_version` 和
/// `the_session_info_shape_is_pinned_too` 会在形状变了而这个数字没变时变红。
///
/// 2 = `SessionInfo` 多了 `is_agent`：底栏要按「这是不是 agent 会话」决定
/// 写不写 `u 回滚` / `d 改动`，旧守护进程回的 JSON 里没有这个字段，新界面
/// 解不出来。
///
/// 3 = 多了 `Kill` / `Prune` 两条请求。这两条旧守护进程根本不认，发过去
/// 只会得到一句解析失败。
///
/// 4 = 多了 `Explanation` 请求 / `Response::Explanation`——问一个 `Failed`
/// 会话「出了什么事」。旧守护进程不认识这条请求，界面发过去只会得到一句
/// 解析失败；老实说这条不至于让界面整个用不了（不问就是了），但协议形状
/// 变了就要加一，理由同上面两条。
///
/// 5 = 多了 `Request::Scroll` / `Request::Mouse` / `Response::Scrolled`，
/// `Response::Screen` 加了 `scroll`（带 `#[serde(default)]`，旧 JSON 照样能解）。
///
/// 6 = `LastProfile` 从没有字段的单例变体换成了带 `dir` 的——记忆是按项目
/// 分的，一个全局值会让你在 A 项目按 `n` 开出 B 项目上次用的那个 agent。
/// 同时多了 `Request::PinProject` / `Request::UnpinProject`，
/// `Response::Projects` 从 `Vec<String>` 换成了带 `recent` / `pinned`
/// 两个具名字段的结构体。
///
/// 6（事后追加，没有加一）= `SessionInfo` 又多了 `tag`（会话的稳定名字，
/// 空串表示还没起出来）。没有跟着把版本号加一，是因为这个字段带
/// `#[serde(default)]` 且纯只读，没有新增或改动任何 `Request` 变体——
/// 旧守护进程不需要「懂」它，只是答复里多了一段旧进程从不读的文本。
/// 具体的允许条件和「这不能当先例」的警告见
/// `the_session_info_shape_is_pinned_too` 测试上的注释。
///
/// 7 = 手机通知。多了 `Request::PhoneStatus` / `PhoneSetToken` / `PhoneUnpair`
/// / `PhoneDisable` 四条，`Response::Phone(PhoneStatus)`。旧守护进程完全不
/// 认识这几条请求，界面发过去只会得到一句解析失败——跟 `Kill`/`Prune` 那次
/// 加一是同一个理由。
///
/// 7（事后追加，没有加一）= `Response::Screen` 多了 `cursor_hidden`（agent
/// 自己把光标关掉了没有）。走的是 `SessionInfo.tag` 那次例外的同一条口子，
/// 两个条件同样都满足：字段带 `#[serde(default)]`（旧守护进程不发它，新界面
/// 补成 `false`，正是「照今天这样一直画着光标」的老行为），且没有新增或
/// 改动任何 `Request` 变体——旧守护进程完全不需要「懂」这个字段。允许条件
/// 和「这不能当先例」的警告见 `the_session_info_shape_is_pinned_too` 上的注释。
/// 8 = 局域网手机端。多了 `Request::WebStatus` / `WebEnable` / `WebDisable`
/// 三条，`Response::Web(WebInfo)`。**加一，没有例外可讲**：新增 `Request`
/// 变体那条规矩没得商量——旧守护进程收到 `WebEnable` 只会回一句解析失败，
/// 而用户看到的是「按了开关什么都没发生」。同 `Kill`/`Prune`、同手机通知那次。
///
/// 9 = 手机网页的文案改走协议。多了 `Request::WebStrings { lang }` 和
/// `Response::Strings`。以前那张表是 `web::routes` 直接从 i18n 里取了就发的，
/// **绕过了 dispatch**——局域网模式下没问题，但经中转看家里电脑的时候，
/// 中转手上只有一个不透明的信封，它既不认识 i18n 也不该认识（spec 决定一）。
/// 文案要么走协议，要么在中转上再抄一份 i18n 表；后者会让「决定用户看到
/// 什么字的地方只有一个」这条当场作废，所以只能走协议。
///
/// 10 = 虚拟键行按下去的那一下也改走协议：多了 `Request::Key { id, name }`。
/// 跟版本 9 是同一件事的第二半——键名翻成字节原来在 `web::routes` 里做
/// （`web::keys::bytes_for`），那同样是中转做不了的翻译。**凡是路由层
/// 「顺手算一下」的东西，经中转那一期都要还这笔债**，这是最后一处。
///
/// 11 = 配对。多了 `Request::PairStart` / `PairPoll` / `PairCancel`，
/// `Response::PairStarted` / `PairTick`。旧守护进程完全不认识这三条请求，
/// 界面发过去只会得到一句解析失败——跟 `Kill`/`Prune` 那次加一是同一个理由。
///
/// 12 = 配对屏上那个 `[llm]` 勾选框真的能按了。`PairPoll` 多了一个
/// `opt_in_llm` 字段：学生是在 `PairStart` 已经发出去之后才看见那行文案的，
/// 改主意得有一条路送到 daemon，而每 500ms 就要发一次的 `PairPoll` 正是
/// 那条路（理由见 `ui::pair_view::pair_poll_request`）。旧守护进程解不出
/// 多了一个字段的 `PairPoll`——形状变了就得加一，这条规矩没有例外。
///
/// 13 = 成功屏改成陈述事实。`PairTick::Done` 多了一个 `llm_written`：
/// 那一屏上「报错时的 AI 解释：已经替你打开了」以前是从界面自己那个勾选
/// 框渲染的，也就是界面在陈述它的意图，而 `[llm]` 到底写没写只有
/// `pair_apply::apply` 知道（勾了也可能一个字都没写，见
/// `pair_apply::Ready::llm_written`）。这一次变的是**响应**的形状而不是
/// 请求的：旧界面解不出多了一个字段的 `Done`，一条成功的配对会在最后
/// 一刻变成一句解析失败——形状变了就得加一，这条规矩对哪一侧都一样。
///
/// 14 = 直播观众链接。多了 `Request::LiveStart` / `LiveStop` / `LiveStatus`
/// 和 `Response::Live(LiveInfo)`。**加一，没有例外可讲**：新增 `Request`
/// 变体那条规矩没得商量——旧守护进程收到 `LiveStart` 只会回一句解析失败，
/// 而用户看到的是「按了开关什么都没发生」。同 `WebEnable` 那次。
///
/// 15 = `LiveInfo` 多了 `readiness` 字段：中转认没认得这场直播（老师拿到
/// 链接那一刻，中转很可能还没被推帧线程告知这场直播存在）。旧界面解不出
/// 多了一个必填字段的 `LiveInfo`——形状变了就得加一，跟 13 那次是同一条
/// 规矩。
///
/// 16 = 多了 `Request::LiveRestage`：改上架名单而**不换链接**。在这之前
/// 界面改勾选走的是 `LiveStart`，每按一次空格就换一把新 token，已经发给
/// 全班的链接当场作废、学生一起掉线。新增 `Request` 变体那条规矩同 14。
///
/// 17 = 直播这一侧的失败原因从「已经成文的句子」换成错误码：
/// `LiveReadiness::Failed(LiveFailure)`、`ErrorCode::LiveStagingRejected`。
/// 两处都是**响应**的形状变了（旧界面解不出 `Failed` 里那个对象），照 13
/// 那次的规矩加一。
///
/// 18 = 多了 `ErrorCode::LiveRelayNotConfigured`：dct 不再带内置中转地址，
/// 没设 `DCT_RELAY` 时开播会被拒绝。**响应**里多了一个旧界面解不出的变体，
/// 照 13 那次的规矩加一。
///
/// 19 = 公开直播列表：多了 `Request::LivePublish`/`LiveUnpublish`/`LivePublishGrant`、
/// `Response::LiveGrant`、`ErrorCode::LivePublishKeyMissing`，`LiveInfo` 多了 `public`。
/// 新增 `Request` 变体那条规矩同 14。
///
/// 20 = 多电脑：多了 `Request::MeshStatus` / `MeshLogin` / `MeshJoin` /
/// `MeshApprove` / `MeshRemove`、`Response::Mesh(MeshView)`、
/// `ErrorCode::Mesh(MeshProblem)`。新增 `Request` 变体那条规矩同 14。
///
/// 21 = 加入要两边的人都认过数字：多了 `Request::MeshConfirmInviter`（新电脑
/// 上认定是哪一台），`MeshApprove` 多了 `code`（批准的必须就是屏幕上显示的
/// 那一条），`MeshProblem` 多了 `NoSuchInviter` / `CodeMismatch`。
///
/// 22 = 留言：多了 `Request::MeshPeers` / `MeshSend`、`Response::MeshPeers` /
/// `MeshSent`，`MeshProblem` 多了 `TooLong` / `BadAddress`。新增 `Request`
/// 变体那条规矩同 14。
///
/// 23 = 看板上的「我的电脑」：`MeshView` 多了 `messages`（这次守护进程运行
/// 期间，别的电脑送进每个会话的留言条数）。**响应**的形状变了，照 13 那次
/// 的规矩加一。
///
/// 24 = 用 6 位邀请码加电脑（dct-invite-v1），**旧的核对 + 批准整个删掉**：
/// 多了 `Request::MeshInvite` / `MeshInviteCancel`、`Response::MeshInvite(InviteView)`，
/// `MeshJoin` 多了 `code`，`MeshView` 多了 `invite` / `invite_note`、少了
/// `pending` / `joining`，删掉 `MeshApprove` / `MeshConfirmInviter`；
/// `MeshProblem` 多了 `BadInviteCode` / `WrongInviteCode` / `NoInvite` /
/// `InviteRosterRefused`，删掉 `NoOneAnswered` / `NoSuchRequest` / `Ambiguous` /
/// `NameTaken` / `NoSuchInviter` / `CodeMismatch`。24 在一个分支里定了两回
/// （先加后删），中间没有发过版，所以只加一次号。
///
/// 25 = 平稳重启（Drain/DrainStatus/DrainCancel）：多了 `Request::Drain` /
/// `DrainStatus` / `DrainCancel`、`Response::DrainProgress`。同一个分支里
/// 先加的 `Request::Submit`（语音的「写字 + 回车」）也算在这一号里。
///
/// 26 = 会话一停就从名册上消失，问一个刚结束的会话不再只说「没有这个会话」：
/// 多了 `ErrorCode::SessionEnded { id, how }`。**响应**里多了一个旧界面解不出
/// 的变体，照 18 那次的规矩加一。
///
/// 27 = 常驻会话（`[[keep]]`）：`WarningCode` 多了 `KeepEntryInvalid` /
/// `KeptSessionProblem`。警告走响应，旧界面解不出新变体，照 26 的规矩加一。
///
/// 28 = 远程操作：多了 `Request::RemoteCall` / `RemoteControl`、
/// `Response::RemoteControl`、`ErrorCode::RemoteControlOff` /
/// `RemoteUnavailable` / `RemoteForbidden`。
///
/// 29 = 电脑改名：多了 `Request::MeshRename`、`MeshProblem::NameTaken`。
/// 30 = 电脑报负载：`PeerView` 多了 `load`。（派活那条分支也用过 30，没发过版。）
/// 31 = 各家额度：多了 `Request::Quota`、`Response::Quota(QuotaView)`。
///
/// 32 = 派活：多了 `Request::TaskSend` / `TaskList` / `TaskCancel` / `TaskDone`、
/// `Response::TaskSent` / `Task` / `Tasks`，`MeshProblem` 多了 `NoSuchTask` /
/// `TaskNotYours` / `TaskNotStarted` / `TaskClosed` / `TooManyTasks` / `EmptyText`。
/// 自动挑电脑：`TaskNew` / `TaskNews` / `TaskProbe`、`Response::TaskNews` /
/// `TaskOffer`、`PeerLoad.age_s`。
pub const PROTOCOL_VERSION: u32 = 32;

/// 对面那个守护进程能不能用。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DaemonStatus {
    /// 同一份协议，正常用。
    Same,
    /// 号对不上，或者老到连 `Hello` 都不认识。
    Stale,
}

/// `None` = 连 `Hello` 都答不上来，那是比握手本身还老的守护进程。
pub fn daemon_status(protocol: Option<u32>) -> DaemonStatus {
    match protocol {
        Some(v) if v == PROTOCOL_VERSION => DaemonStatus::Same,
        _ => DaemonStatus::Stale,
    }
}

/// 需要密钥时，UI 画输入界面要用的东西。
///
/// 只带**已经取好语言**的字符串，不把 `LocalizedText` 送过线：组句发生在哪
/// 一侧必须一致——如果协议里同时存在「原始多语言表」和「已选定语言的字符串」，
/// 迟早会有一条路径读错表，界面上冒出一句英文夹在中文里。daemon 端已经知道
/// 用户语言（目前只有 `Lang::Zh`），选定的动作只在那一侧发生一次。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SecretPrompt {
    pub hint: String,
    pub url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstallPrompt {
    pub command: Vec<String>,
    pub note: String,
}

/// 「这个 agent 还没登录，而这台机器开不了浏览器」时，要敲进命令行会话的
/// 那条命令。
///
/// **它是 Some 就等于「需要登录」**——守护进程只在确实需要时才填它（见
/// `daemon.rs` 里算这个字段那一段），界面不用再判断一遍。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoginPrompt {
    pub command: Vec<String>,
}

/// 手机通知的状态。**只有四种，每一种都要给用户一条能做的下一步**——
/// `Paired` 除外，那是终点，不需要下一步（见 `ui::phone::next_step`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PhoneState {
    /// 还没填令牌
    Off,
    /// 填了、验过了，在等用户给 bot 发第一条消息
    WaitingForPairing,
    Paired,
    /// 连不上。**装的是人话**，不是原始错误文本——守护进程是唯一决定
    /// 用户看到什么文字的地方（本文件顶上那条已有的约定）。
    ///
    /// 这个字段的内容**从不**直接显示给用户（见 `ui::phone::status_line`
    /// 和 `ui::phone::next_step`）：万一某处写这个值的代码手滑塞进了原始
    /// 错误甚至令牌本身，界面上显示的仍然是一句固定的人话，不是这里装的
    /// 原文——`the_token_never_appears_in_any_status_text` 钉的就是这一条。
    Broken(String),
}

/// 局域网手机端的状态。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebInfo {
    /// 正在监听吗。
    pub on: bool,
    /// 手机上要打开的完整地址，**含令牌**（放在 fragment 里）。
    ///
    /// **只走本机 socket**（见 `Request::WebStatus`）。关着的时候是 `None`——
    /// 不是空串：空串会被界面当成「有地址但没算出来」，而那是另一回事，
    /// 见 `address_unknown`。
    pub url: Option<String>,
    /// 口子开着，但算不出局域网地址（没连网、只有回环）。界面那时候要说
    /// 人话——手机跟这台电脑连同一个 WiFi、然后访问这个端口——而不是
    /// 摆一个连不上的地址装作一切正常。
    pub address_unknown: bool,
}

/// 手机通知这一整套的状态：连没连、是谁的手机、bot 叫什么名字。
///
/// **不带 chat id / token**——那两个是密钥级别的东西，`chat_id` 归
/// `bridge.rs`（Ruling 8：渠道层和 bridge 都不该把它泄到这一层），
/// `token` 只活在 `SecretStore` 里（见 `secrets::PHONE_TOKEN_KEY`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhoneStatus {
    pub state: PhoneState,
    /// bot 用户名，`getMe` 拿的。等配对那句话要用它——不带名字的
    /// 「去给它发条消息」是一句没法执行的话。
    pub bot: Option<String>,
    /// 配上的主人，显示用（比如「已连上 · lei」）。
    pub owner: Option<String>,
}

/// 菜单上一行的完整信息：UI 拿到它就能画出「名字 + 说明 + 能不能用 +
/// 需要的话怎么补」，不用再回头去问 daemon 第二遍。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProfileEntry {
    pub name: String,
    pub label: String,
    pub note: String,
    pub status: ProfileStatus,
    pub secret: Option<SecretPrompt>,
    pub install: Option<InstallPrompt>,
    /// 见 `LoginPrompt`。`Some` = 装好了、密钥齐了，只差登录，而且这台机器
    /// 上没有浏览器可开。
    #[serde(default)]
    pub login: Option<LoginPrompt>,
    /// 密钥仓里现在是不是真有这个 profile 的密钥。跟 `status` 分开存是因为
    /// `status_of` 里「装没装排在密钥前面」（见 profile.rs），一个 CLI 没装的
    /// profile 不管密钥填没填都会报 `NeedsDependency`/`NotInstalled`——从
    /// `status` 反推不出真实的密钥状态。密钥设置页要的是这个事实本身，
    /// 不是「现在能不能开会话」，两者在这种情况下会给出不同答案。
    pub has_secret: bool,
    /// 这个 profile 只做 dct 自己的 LLM 后端，不是能开会话的 agent。
    /// 界面靠它把这类条目从 agent 选择器里摘掉，同时留在密钥页上——
    /// 理由写在 `profile::Profile::backend_only` 上。
    #[serde(default)]
    pub backend_only: bool,
    /// 这个 profile 的密钥能不能靠配对拿到，而不是让用户粘贴——照抄自
    /// `profile::Profile::pairable`，理由写在那儿。UI 手上只有
    /// `ProfileEntry`，拿不到 `Profile`，所以这个 bool 必须跟着一起过桥，
    /// 不能让选择器/密钥页回去按名字特判（那正是这个字段要消灭的写法）。
    #[serde(default)]
    pub pairable: bool,
}

/// 九宫格一格的内容。跟 `Response::Screen` 不同，不带光标——
/// 只读的格子画光标只会误导人去打字。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScreenEntry {
    pub id: u32,
    pub lines: Vec<Vec<ScreenSpan>>,
}

/// 界面转发的一次鼠标事件，agent 当前的编码方式（哪种协议、SGR 与否）由
/// daemon 那一侧的 PTY 状态决定——界面只管「用户在哪个格子上做了什么」，
/// 不掺和编码。列/行 0 起算，跟 `Response::Screen` 的 `cursor` 一致。
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct MouseForward {
    pub col: u16,
    pub row: u16,
    pub kind: MouseForwardKind,
    pub shift: bool,
    pub alt: bool,
    pub ctrl: bool,
}

/// 鼠标事件的种类。按下/松开带按钮号而不是分成三个变体各配一份——
/// 编码那一侧（Task 9）反正要按数字拼 SGR 序列，分开只会多一层 match。
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub enum MouseForwardKind {
    WheelUp,
    WheelDown,
    /// 0 = 左键，1 = 中键，2 = 右键
    Press(u8),
    Release(u8),
}

#[derive(Serialize, Deserialize)]
pub enum Request {
    /// 「你是几号协议？」界面连上之后问的第一句。放在最前面，且
    /// **永远不许改形状**——它是唯一一条必须让任何年纪的守护进程都能
    /// 解出来的请求（老到答不上来也没关系，答不上来本身就是答案）。
    Hello,
    List,
    Create {
        dir: String,
        profile: String,
        /// 这次开的会话算不算「用户选的 agent」。「帮你装 CLI」那条路径开的是一个
        /// 跑安装命令的 shell 会话，绝不能被记成上次用的 agent——否则用户下次
        /// 按 `n` 会直接掉进一个命令行，而不是回到他真正想用的那个 agent。
        remember: bool,
    },
    Input {
        id: u32,
        text: String,
    },
    /// 自动来源（语音）要敲的字：跟 `Input` 的区别是守护进程一次做完
    /// 「写字 + 按回车」（`bridge::submit`），并且在准备重启时拒绝
    /// （`ErrorCode::RestartPending`）。用户自己在界面上敲的字走 `Input`，
    /// 不受影响。
    Submit {
        id: u32,
        text: String,
    },
    Screen {
        id: u32,
    },
    /// 一次取多个会话的屏幕。九宫格九个格子要是一个个问，
    /// 一问一答的串行连接上就是九个来回。
    Screens {
        ids: Vec<u32>,
    },
    Resize {
        id: u32,
        rows: u16,
        cols: u16,
    },
    Stop {
        id: u32,
    },
    /// 强杀：不给那 200ms 宽限期。
    ///
    /// 跟 `Stop` 的差别真实但很窄——`Stop` 走的是 portable-pty 的
    /// SIGHUP → 约 200ms → SIGKILL，这里直接 SIGKILL。留着两条命令是因为
    /// 「敲了 stop 它还在」这件事必须有下一步可走，而那一步不能是让用户
    /// 自己去 `ps` 里认进程号。
    Kill {
        id: u32,
    },
    /// 把已经停掉的会话从名册上抹掉。
    ///
    /// 会话一停（`Stop`/`Kill`/agent 自己退出）就当场从名册上抹掉，所以这条
    /// 通常什么都找不到；留着是因为老脚本会调 `dct prune`。「刚才那个会话
    /// 去哪了」由最近结束的记录回答（`ErrorCode::SessionEnded`）。
    Prune,
    Undo {
        id: u32,
    },
    Diff {
        id: u32,
    },
    /// 带上界面当前的语言。守护进程不知道、也不该知道谁在用什么语言——
    /// 它是常驻的、可能同时服务多个界面的进程，把「当前语言」存成它的状态
    /// 就等于假设只有一个客户端。取哪一份文案由请求方说了算。
    Profiles {
        lang: crate::i18n::Lang,
    },
    Projects,
    /// 这个项目上次用的 agent。**必须带目录**：记忆是按项目分的，
    /// 一个全局值会让你在 A 项目按 `n` 开出 B 项目上次用的那个 agent。
    LastProfile {
        dir: String,
    },
    /// 把一个项目摆上看板（哪怕它一个会话都没有）。
    PinProject {
        dir: String,
    },
    /// 从看板上拿掉一个项目。只对没有会话的项目有意义，
    /// 「有没有会话」由界面判断，daemon 不管——它不知道界面正在显示什么。
    UnpinProject {
        dir: String,
    },
    SetSecret {
        profile: String,
        value: String,
    },
    DeleteSecret {
        profile: String,
    },
    VerifySecret {
        profile: String,
        value: String,
    },
    /// 起一条配对：daemon 打 `/admin/api/pair/start`，成功就在自己内存里
    /// 开一个轮询线程。**`device_code` 不在响应里**，它一次也不过 socket。
    PairStart {
        profile: String,
        /// 学生在配对屏上勾没勾「报错看不懂时让 AI 解释」。**必须跟着这条请求走**：
        /// 落盘发生在 daemon 的后台线程里，那时候界面早已经不在这条调用栈上了。
        /// `config.rs` 开头那段说 `[llm]` 缺席是隐私边界而不是缺省值——这个 bool
        /// 就是那个边界上唯一一次人的点头，把它丢在界面里等于把边界拆了。
        opt_in_llm: bool,
    },
    /// 读一次配对的当前状态。非阻塞——真正的轮询在 daemon 的后台线程里跑，
    /// 因为它要跑 15 分钟，而界面这条连接 5 秒就超时（`client.rs:11`）。
    PairPoll {
        profile: String,
        /// 勾选框的**当前**值，每一轮捎带一次。
        ///
        /// `PairStart` 带的那一份是起步那一刻的，而学生是在那之后才看见
        /// 「会把终端上的报错原文发给训练营网关」这句话的——他取消勾选
        /// 时，起步请求早飞走了。捎在这条本来就要发的请求上，而不是新加
        /// 一条「改主意了」：捎带是幂等的，丢一次下一轮自己补上；一条
        /// 单发的通知丢了就再没有人会发现。daemon 一直读到批准落地为止。
        opt_in_llm: bool,
    },
    /// 取消。**必须真的停线程并丢掉 `device_code`**：不停的话，用户退出去了，
    /// 后台还在替他领钥匙，领到了写进 secrets，而他以为自己取消了。
    PairCancel {
        profile: String,
    },
    /// 「这个 `Failed` 会话到底出了什么事」，人话版。答案可能还没算出来
    /// （问模型是异步的，见 `session.rs::request_explanation`），也可能
    /// 压根没配 LLM——两种情况都回 `Response::Explanation(None)`，界面
    /// 该显示今天就有的那句失败提示。
    Explanation {
        id: u32,
    },
    /// 用户主动滚动：相对滚几行，或者直接回到底部。类型是
    /// `session::ScrollBy`——协议层不重新定义一份平行的滚动语义。
    Scroll {
        id: u32,
        by: ScrollBy,
    },
    /// 界面转发的鼠标事件（滚轮、点击、拖拽结束的松开）。是否真的转发给
    /// agent 由 daemon 按当前是不是在看历史（`ScrollState::alt_screen` /
    /// `offset`）决定，界面不用先猜。
    Mouse {
        id: u32,
        event: MouseForward,
    },
    /// 手机通知眼下是什么状态。答案来自守护进程一份共享的状态槽——
    /// 配对本身是异步的（守护进程一直轮询，直到用户在 Telegram 里给 bot
    /// 发第一条消息），这条请求就是界面用来看那份状态槽此刻写着什么的。
    PhoneStatus,
    /// 填一个新令牌。守护进程拿它去打一次 Telegram 的 `getMe`（顺便验证令牌、
    /// 拿到 bot 用户名），通过就存进密钥仓、状态槽写成 `WaitingForPairing`；
    /// 不通过就把状态槽写成 `Broken`，令牌不落盘。这条请求会打真网络，
    /// 界面必须像 `VerifySecret` 一样丢给后台线程，不能堵在按键循环里。
    PhoneSetToken {
        token: String,
    },
    /// 解除当前配对（清空 `owner`），状态槽退回 `WaitingForPairing`——
    /// 令牌还在，等下一个人发消息重新配对。用在「换一台手机」的场景。
    PhoneUnpair,
    /// 整个关掉：删掉令牌，状态槽退回 `Off`。
    PhoneDisable,
    /// 局域网手机端现在开着没有、地址是什么。
    ///
    /// **这三条只从本机的 unix socket 上答，永远不从 HTTP 上答**（见
    /// `daemon::handle` 的 `web` 参数）：手机自己不该能开关这个监听口，
    /// 更不该能问出那条带令牌的地址——那等于把钥匙挂在门上。
    /// 虚拟键行上按了哪个键。**送的是名字不是字节**。
    ///
    /// 翻译由守护进程做（`web::keys::bytes_for` → `ui::key_to_input`，
    /// 桌面端每一次按键走的就是那个函数）。让网页自己翻的话，仓库里就有了
    /// 第二张映射表，而两份表漂了的症状是「手机上按方向键，agent 收到别的
    /// 东西」——桌面端永远看不见，手机上也不报错。
    ///
    /// 名字不在白名单里就回一句 `BadRequest`：按了一个键什么都没发生，
    /// 用户只会以为是网卡了，然后再按一次。
    Key {
        id: u32,
        name: String,
    },
    /// 手机网页要那张文案表。
    ///
    /// `lang` 是**浏览器原样报的那个标记**（`navigator.language`），不是解析
    /// 好的 `Lang`：解析要么在网页里做（那就等于网页开始自己决定语言），
    /// 要么在路由层做（中转没有路由层）。所以由守护进程解析，认不出来退回
    /// 英文，见 `web::strings::bundle_for`。
    WebStrings {
        lang: String,
    },
    WebStatus,
    WebEnable,
    WebDisable,
    /// 开一场直播：把 `ids` 指到的会话上架，配上 `names` 给学生看的名字。
    ///
    /// **`names` 跟 `ids` 必须一一对应**——名字的条数跟会话数对不上，
    /// 学生看到的第 2 路可能其实是第 3 个会话（见
    /// `staging_carries_one_name_per_session`）。
    LiveStart {
        ids: Vec<u32>,
        names: Vec<String>,
    },
    /// 改上架名单，**链接一个字都不变**：同一个 id、同一把学生 token、
    /// 同一把 push_secret，只换 lanes。
    ///
    /// **跟 `LiveStart` 分开是这条协议存在的全部理由。** 老师上架「后端」
    /// 把链接发给全班之后想再加一路「前端」，按的是同一个空格键；走
    /// `LiveStart` 的话每次都换新 id、新 token，200 个学生当场一起掉线，
    /// 而老师屏幕上没有任何提示。`LiveStart`（以及界面上的 `r` 键）留给
    /// 「换一条新链接、旧的作废」——那才是它该有的唯一语义。
    ///
    /// 字段的约定跟 `LiveStart` 一样：`names` 与 `ids` 一一对应。
    LiveRestage {
        ids: Vec<u32>,
        names: Vec<String>,
    },
    /// 停播。
    LiveStop,
    /// 现在有没有在播、播的是什么。
    LiveStatus,
    /// 公开这场直播。守护进程用自己存的发布密钥（`secrets::LIVE_PUBLISH_KEY`），
    /// 密钥**不在这条请求里**。标题超过 `MAX_PUBLIC_TITLE_CHARS` 由守护进程截断。
    LivePublish { title: String },
    LiveUnpublish,
    /// 给管理台一张只能切换公开状态的凭证。没在播回 `LiveStagingRejected(NotLive)`。
    LivePublishGrant,
    /// 多电脑：这台电脑登录了没有、叫什么、组里有谁、发着的邀请码。
    ///
    /// **`Mesh*` 这几条只从本机 socket 上答**（同 `Web*`）：出邀请码、加一台
    /// 电脑进组是这台机器主人的决定，不能从局域网手机页上点；现状里还带着码。
    MeshStatus,
    /// 拿 DC 账号的 `api_key` 跟网关换中转令牌、连上中转；还没有组就自己
    /// 建一个。会打网络（网关），界面要放后台线程。
    MeshLogin,
    /// 在新电脑上用老电脑给的邀请码加入（`dct join <码>`）。还没登录就先
    /// 登录（要已配对同一个 DC 账号）。`name` 非空就用这个名字进组。
    ///
    /// **`code` 不进 `Debug`**：10 分钟里它就是进组的钥匙。
    MeshJoin {
        code: String,
        name: String,
    },
    /// 出一个新的邀请码（`dct invite`、看板上按 `a`）。旧的作废。回
    /// `Response::MeshInvite`。
    MeshInvite,
    /// 收回手上的邀请码（`dct invite` 被 Ctrl-C）。
    MeshInviteCancel,
    /// 把一台电脑移出组。不能是自己。
    MeshRemove {
        name: String,
    },
    /// 给组里一台电脑改名（`dct peers rename`），可以是自己。`name` 是电脑名
    /// 或端点。
    MeshRename {
        name: String,
        new_name: String,
    },
    /// 组里每台电脑的详情：在不在线、什么系统、开着哪些会话、接了哪些触手。
    /// 会问每台在线的电脑，最多等 3 秒，界面要放后台线程。
    MeshPeers,
    /// 给 `to`（`电脑名/会话名`，会话名也可以写 `#编号`）留一句话。
    /// `from_session` 是发件的会话编号（`dct send` 从 `DCT_SESSION_ID` 读），
    /// 不在 dct 会话里发就是 `None`。会打网络，界面要放后台线程。
    MeshSend {
        to: String,
        text: String,
        from_session: Option<u32>,
    },
    /// 把一件事派给 `to`（地址同 `MeshSend`），记下来跟到有结果为止。
    TaskSend {
        to: String,
        text: String,
        timeout_s: u64,
        from_session: Option<u32>,
    },
    /// 说一句要做什么，dct 挑一台电脑、新开一个会话去做。
    TaskNew {
        text: String,
        /// 项目名（文件夹最后一段）。
        project: String,
        need: Need,
        timeout_s: u64,
        from_session: Option<u32>,
    },
    /// 看板底栏要说的话；拿走就不再给。
    TaskNews,
    /// 派活的电脑问这一台「这个项目你现在能接吗」，经 `RemoteCall` 来。
    TaskProbe {
        project: String,
    },
    /// 这台电脑派出去的、收到的活。
    TaskList,
    /// 只有派活的那个会话、或者会话外的终端能取消。
    TaskCancel {
        id: String,
        from_session: Option<u32>,
    },
    /// 交活。只认接活的那个会话。
    TaskDone {
        id: String,
        text: String,
        failed: bool,
        from_session: Option<u32>,
    },
    /// `dct restart`：进入「准备重启」，等会话停下、到点催一句，然后记下
    /// 状态、交给脱离的小进程重启。已经在排空时再发一次只回当前进度，
    /// 不重新开始。`initiator` 是敲 `dct restart` 的那个会话（不等它）。
    /// 只从本机 socket 上答。
    Drain {
        wait_s: u64,
        nudge_wait_s: u64,
        initiator: Option<u32>,
        /// `--now`：不等、不请写交接、不催，直接记状态重启。
        #[serde(default)]
        now: bool,
        /// 敲 `dct restart` 的那个二进制。新后台用它起——用户要的是「换成
        /// 我手上这个」，不是旧后台当初从哪儿起的（那个文件可能已经被新版
        /// 本替换掉了）。不给就用旧后台自己的路径。
        #[serde(default)]
        exe: Option<String>,
    },
    /// 问排空进度。`renew = true` 只有发起重启的 CLI 发（续租约）；界面画
    /// 横幅时发 `false`，不续。超过 10 秒没收到 `renew: true` 就取消。
    DrainStatus {
        renew: bool,
    },
    /// 取消排空，回到正常。已经开始落盘之后取消不了。
    DrainCancel,
    /// 「你是这次开机起来的哪一个后台？」答一个每次启动都不同的数。界面
    /// 重连上之后拿它判断后台是不是换过了——换过的话，手里的会话编号
    /// 指的已经不是原来那些会话了。
    Instance,
    /// 把 `req` 交给组里另一台电脑（`peer` 是电脑名）去执行，答复原样带回。
    /// 能不能做由**对方**按白名单判（`mesh::remote::allowed`），这里不预判。
    /// 会打网络，界面要放后台线程。
    RemoteCall {
        peer: String,
        req: Box<Request>,
    },
    /// 看或改「允许我的其他电脑远程操作」这个开关：`None` = 只看，
    /// `Some(b)` = 设成 `b`。只从本机答——不在远程白名单里，别的电脑
    /// 不能替这台电脑把门打开。
    RemoteControl {
        set: Option<bool>,
    },
    /// 各家额度手上现成的那一份（守护进程在后台读，这里不等）。显示名按
    /// `lang` 选。只从本机 socket 上答：这一版不给别的电脑和手机页看。
    Quota {
        lang: crate::i18n::Lang,
    },
}

/// 手写 `Debug`，不能靠 `derive`——`SetSecret`/`VerifySecret` 两个变体的
/// `value` 是用户的明文密钥。今天没有任何地方真的 `{req:?}` 打印一个
/// `Request`（已核实），但 `serve()` 解析失败那条分支离
/// `eprintln!("bad request: {req:?}")` 只有一行距离——一旦有人图省事加了
/// 这行调试日志，密钥就会写进守护进程的 stderr（很可能重定向进一个存活
/// 比进程本身久得多的日志文件）。这里把 `value` 换成占位符，`profile`
/// 这种不敏感的字段照常打印，排查问题时还能看出是哪个 profile 出的请求。
impl std::fmt::Debug for Request {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Request::Hello => write!(f, "Hello"),
            Request::List => write!(f, "List"),
            Request::Create {
                dir,
                profile,
                remember,
            } => f
                .debug_struct("Create")
                .field("dir", dir)
                .field("profile", profile)
                .field("remember", remember)
                .finish(),
            Request::Input { id, text } => f
                .debug_struct("Input")
                .field("id", id)
                .field("text", text)
                .finish(),
            Request::Submit { id, text } => f
                .debug_struct("Submit")
                .field("id", id)
                .field("text", text)
                .finish(),
            Request::Screen { id } => f.debug_struct("Screen").field("id", id).finish(),
            Request::Screens { ids } => f.debug_struct("Screens").field("ids", ids).finish(),
            Request::Resize { id, rows, cols } => f
                .debug_struct("Resize")
                .field("id", id)
                .field("rows", rows)
                .field("cols", cols)
                .finish(),
            Request::Stop { id } => f.debug_struct("Stop").field("id", id).finish(),
            Request::Kill { id } => f.debug_struct("Kill").field("id", id).finish(),
            Request::Prune => write!(f, "Prune"),
            Request::Undo { id } => f.debug_struct("Undo").field("id", id).finish(),
            Request::Diff { id } => f.debug_struct("Diff").field("id", id).finish(),
            Request::Profiles { lang } => f.debug_struct("Profiles").field("lang", lang).finish(),
            Request::Projects => write!(f, "Projects"),
            Request::LastProfile { dir } => write!(f, "LastProfile {dir}"),
            Request::PinProject { dir } => write!(f, "PinProject {dir}"),
            Request::UnpinProject { dir } => write!(f, "UnpinProject {dir}"),
            Request::SetSecret { profile, .. } => f
                .debug_struct("SetSecret")
                .field("profile", profile)
                .field("value", &"<redacted>")
                .finish(),
            Request::DeleteSecret { profile } => f
                .debug_struct("DeleteSecret")
                .field("profile", profile)
                .finish(),
            Request::VerifySecret { profile, .. } => f
                .debug_struct("VerifySecret")
                .field("profile", profile)
                .field("value", &"<redacted>")
                .finish(),
            // 没有密钥可脱敏——`device_code` 从不出现在 `Request` 里，
            // 它只活在 daemon 自己的内存中（见 `PairStart` 上的注释）。
            Request::PairStart {
                profile,
                opt_in_llm,
            } => f
                .debug_struct("PairStart")
                .field("profile", profile)
                .field("opt_in_llm", opt_in_llm)
                .finish(),
            Request::PairPoll {
                profile,
                opt_in_llm,
            } => f
                .debug_struct("PairPoll")
                .field("profile", profile)
                .field("opt_in_llm", opt_in_llm)
                .finish(),
            Request::PairCancel { profile } => f
                .debug_struct("PairCancel")
                .field("profile", profile)
                .finish(),
            Request::Explanation { id } => f.debug_struct("Explanation").field("id", id).finish(),
            Request::Scroll { id, by } => f
                .debug_struct("Scroll")
                .field("id", id)
                .field("by", by)
                .finish(),
            // 没有密钥、没有用户输入的自由文本，坐标和按键状态照常打印。
            Request::Mouse { id, event } => f
                .debug_struct("Mouse")
                .field("id", id)
                .field("event", event)
                .finish(),
            Request::PhoneStatus => write!(f, "PhoneStatus"),
            // `token` 是密钥，同 `SetSecret`/`VerifySecret` 的道理，脱敏。
            Request::PhoneSetToken { .. } => f
                .debug_struct("PhoneSetToken")
                .field("token", &"<redacted>")
                .finish(),
            Request::PhoneUnpair => write!(f, "PhoneUnpair"),
            Request::PhoneDisable => write!(f, "PhoneDisable"),
            Request::Key { id, name } => write!(f, "Key({id}, {name})"),
            Request::WebStrings { lang } => write!(f, "WebStrings({lang:?})"),
            Request::WebStatus => write!(f, "WebStatus"),
            Request::WebEnable => write!(f, "WebEnable"),
            Request::WebDisable => write!(f, "WebDisable"),
            // ids/names 都不是密钥，照常打印排查用。
            Request::LiveStart { ids, names } => f
                .debug_struct("LiveStart")
                .field("ids", ids)
                .field("names", names)
                .finish(),
            Request::LiveRestage { ids, names } => f
                .debug_struct("LiveRestage")
                .field("ids", ids)
                .field("names", names)
                .finish(),
            Request::LiveStop => write!(f, "LiveStop"),
            Request::LiveStatus => write!(f, "LiveStatus"),
            // 标题不是密钥，照常打印。
            Request::LivePublish { title } => {
                f.debug_struct("LivePublish").field("title", title).finish()
            }
            Request::LiveUnpublish => write!(f, "LiveUnpublish"),
            Request::LivePublishGrant => write!(f, "LivePublishGrant"),
            // 电脑名、端点都不是密钥。
            Request::MeshStatus => write!(f, "MeshStatus"),
            Request::MeshLogin => write!(f, "MeshLogin"),
            // 邀请码是 10 分钟有效的口令，只报有没有。
            Request::MeshJoin { code, name } => f
                .debug_struct("MeshJoin")
                .field("code", &if code.is_empty() { "" } else { "******" })
                .field("name", name)
                .finish(),
            Request::MeshInvite => write!(f, "MeshInvite"),
            Request::MeshInviteCancel => write!(f, "MeshInviteCancel"),
            Request::MeshRemove { name } => {
                f.debug_struct("MeshRemove").field("name", name).finish()
            }
            Request::MeshRename { name, new_name } => f
                .debug_struct("MeshRename")
                .field("name", name)
                .field("new_name", new_name)
                .finish(),
            Request::MeshPeers => write!(f, "MeshPeers"),
            // 留言正文只报长度：它可能是任何东西，不该原样进日志。
            Request::MeshSend {
                to,
                text,
                from_session,
            } => f
                .debug_struct("MeshSend")
                .field("to", to)
                .field("text_chars", &text.chars().count())
                .field("from_session", from_session)
                .finish(),
            Request::TaskSend {
                to,
                text,
                timeout_s,
                from_session,
            } => f
                .debug_struct("TaskSend")
                .field("to", to)
                .field("text_chars", &text.chars().count())
                .field("timeout_s", timeout_s)
                .field("from_session", from_session)
                .finish(),
            Request::TaskNew {
                text,
                project,
                need,
                timeout_s,
                from_session,
            } => f
                .debug_struct("TaskNew")
                .field("text_chars", &text.chars().count())
                .field("project", project)
                .field("need", need)
                .field("timeout_s", timeout_s)
                .field("from_session", from_session)
                .finish(),
            Request::TaskNews => write!(f, "TaskNews"),
            Request::TaskProbe { project } => f
                .debug_struct("TaskProbe")
                .field("project", project)
                .finish(),
            Request::TaskList => write!(f, "TaskList"),
            Request::TaskCancel { id, from_session } => f
                .debug_struct("TaskCancel")
                .field("id", id)
                .field("from_session", from_session)
                .finish(),
            Request::TaskDone {
                id,
                text,
                failed,
                from_session,
            } => f
                .debug_struct("TaskDone")
                .field("id", id)
                .field("text_chars", &text.chars().count())
                .field("failed", failed)
                .field("from_session", from_session)
                .finish(),
            Request::Drain {
                wait_s,
                nudge_wait_s,
                initiator,
                now,
                exe,
            } => f
                .debug_struct("Drain")
                .field("wait_s", wait_s)
                .field("nudge_wait_s", nudge_wait_s)
                .field("initiator", initiator)
                .field("now", now)
                .field("exe", exe)
                .finish(),
            Request::DrainStatus { renew } => {
                f.debug_struct("DrainStatus").field("renew", renew).finish()
            }
            Request::DrainCancel => write!(f, "DrainCancel"),
            Request::Instance => write!(f, "Instance"),
            Request::RemoteCall { peer, req } => f
                .debug_struct("RemoteCall")
                .field("peer", peer)
                .field("req", req)
                .finish(),
            Request::RemoteControl { set } => {
                f.debug_struct("RemoteControl").field("set", set).finish()
            }
            Request::Quota { lang } => f.debug_struct("Quota").field("lang", lang).finish(),
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Response {
    /// 对 [`Request::Hello`] 的回答。同样不许改形状。
    Hello {
        protocol: u32,
    },
    Sessions(Vec<SessionInfo>),
    Created {
        id: u32,
    },
    Screen {
        lines: Vec<Vec<ScreenSpan>>,
        cursor: (u16, u16),
        /// agent 自己把光标藏起来了（`?25l`）。**界面必须跟着藏**——
        /// 干活中的 agent 差不多都藏着光标（Claude Code 画转圈的时候就是），
        /// 而 `cursor` 那个坐标仍然跟着它每一次重绘满屏乱跑；不问这件事就
        /// 每帧把真实终端的光标按上去，屏幕上多出来的是一个到处蹦的方块。
        ///
        /// `#[serde(default)]`：旧守护进程不发这个字段，补 `false` 正好是
        /// 「一直画着光标」的老行为，不会被误读成别的。
        #[serde(default)]
        cursor_hidden: bool,
        /// 贴在会话里时界面只调 `Screen`（`List` 太贵，见 `ui::run` 里的注释），
        /// 所以进程死了它只能从这里知道。少了它界面会永远画那张空缓冲——
        /// agent 退出时恢复主屏，主屏从来没被写过，所以「屏是空的」是正常的，
        /// 判断死活只能靠状态。
        state: SessionState,
        /// 底栏画滚动提示要用的全部事实。`#[serde(default)]`：往后再加字段
        /// 不用再动 `PROTOCOL_VERSION`——旧 JSON 没有这个字段时补一个
        /// `ScrollState::default()`（没在滚、没有未读行），跟真没滚动过的
        /// 会话是同一个状态，不会被误读成别的。
        #[serde(default)]
        scroll: ScrollState,
    },
    Screens {
        screens: Vec<ScreenEntry>,
    },
    Diff(Vec<FileStat>),
    Profiles {
        entries: Vec<ProfileEntry>,
        /// 密钥文件读不了、自定义 profile 写错了之类。UI 顶部红字。
        /// 报码不报句子——理由同 `ErrorCode`。
        warnings: Vec<WarningCode>,
    },
    Projects {
        recent: Vec<String>,
        pinned: Vec<String>,
    },
    /// 抹掉了几个。报数字而不是 `Ok`：用户敲 `dct prune` 想知道的正是
    /// 「清掉了多少」，而「一个都没有」和「清掉了 5 个」要说两句不同的话。
    Pruned(u32),
    LastProfile(Option<String>),
    Verify(crate::verify::VerifyOutcome),
    Ok,
    Error(ErrorCode),
    /// 对 [`Request::Explanation`] 的回答。`None` = 没有（还没算出来、
    /// 没配 LLM、或者算失败了——界面不用区分，统一显示今天就有的那句
    /// 失败提示）。
    Explanation(Option<String>),
    /// 对 [`Request::Scroll`] 的回答：滚完之后的状态。**目前没有任何调用点
    /// 读它**——界面所有发 `Request::Scroll` 的地方都用 `let _ = ...` 扔掉
    /// 返回值，底栏刷新靠的是下一轮 16ms 一次的 `Screen` 轮询自然带回来的
    /// `scroll` 字段，不是这个字段直接驱动的。留着 `Scrolled` 而不是改成
    /// `Ok`：它仍然是描述这次滚动的正确形状，往后要是哪个调用点想抄近路
    /// 立刻拿到滚完的状态（不等下一轮 `Screen`），数据已经现成。
    Scrolled(ScrollState),
    /// 对 `Request::PhoneStatus` / `PhoneSetToken` / `PhoneUnpair` /
    /// `PhoneDisable` 四条的共同回答：手机通知眼下是什么状态。
    Phone(PhoneStatus),
    /// `WebStatus` / `WebEnable` / `WebDisable` 三条的共同回答。
    Web(WebInfo),
    /// 对 [`Request::WebStrings`] 的回答：网页要显示的每一句话。
    ///
    /// `BTreeMap` 不是 `HashMap`：序列化出来的顺序要稳定，否则那条钉住线上
    /// 形状的测试每次跑都可能换个顺序。
    Strings(std::collections::BTreeMap<String, String>),
    /// 对 [`Request::PairStart`] 的回答。`Err` 是一句已经本地化过的原因
    /// （网关关着、连不上）。
    PairStarted(Result<PairStartedInfo, String>),
    /// 对 [`Request::PairPoll`] 的回答。
    PairTick(PairTick),
    /// `LiveStart` / `LiveStop` / `LiveStatus` 三条的共同回答。
    ///
    /// **停播也答这个，不答 `Response::Ok`**——答的是「停完之后的状态」，
    /// 也就是 `LiveState::info()` 那份空形状。界面只认 `Response::Live`，
    /// 拿它把 `App::live` 清掉；答 `Ok` 就会落进界面的 `_ =>` 分支，直播
    /// 真停了而屏幕继续常驻「正在直播」。见 `daemon.rs` 里 `LiveStop` 那
    /// 一支上的注释。
    Live(LiveInfo),
    /// 对 [`Request::LivePublishGrant`] 的回答：一张只能切换公开状态的凭证。
    LiveGrant(LiveGrantToken),
    /// `Mesh*` 几条请求的共同回答：做完之后的样子。
    Mesh(MeshView),
    /// 对 [`Request::MeshInvite`] 的回答：新出的码。
    MeshInvite(InviteView),
    /// 对 [`Request::MeshPeers`] 的回答，按名单顺序，这台电脑自己也在里面。
    MeshPeers(Vec<PeerView>),
    /// 对 [`Request::MeshSend`] 的回答。
    MeshSent(SendOutcome),
    /// 对 [`Request::TaskSend`] 的回答：活已经记下了，`reach` 说对方收到没有。
    TaskSent { task: TaskView, reach: TaskReach },
    TaskNews(Vec<String>),
    TaskOffer(Offer),
    /// 对 [`Request::TaskCancel`] / [`Request::TaskDone`] 的回答。
    Task(TaskView),
    /// 对 [`Request::TaskList`] 的回答。`damaged` = 任务记录坏了、被挪到了
    /// 这个文件，这份清单是从空的重新开始的。
    Tasks {
        tasks: Vec<TaskView>,
        damaged: Option<String>,
    },
    /// 对 [`Request::Drain`] / [`Request::DrainStatus`] 的回答。
    /// `active` = 有一场排空在进行（包括没有会话可等、正在落盘交接的那一段）；
    /// `false` = 没在排空 / 已被取消，CLI 据此知道被取消了——**不能**拿
    /// 「`waiting` 为空」来判断，收尾那一段它也是空的。`done: true` = 已经
    /// 落盘、小进程已起，后台马上退出。
    DrainProgress {
        progress: crate::drain::Progress,
        done: bool,
        active: bool,
    },
    /// 对 [`Request::DrainCancel`] 的回答：取消了。`told` 是已经被请去写交接
    /// 或者催过停下的会话，dct 会再告诉它们「不重启了，接着做」。
    DrainCancelled {
        told: Vec<u32>,
    },
    /// 对 [`Request::RemoteControl`] 的回答：开关现在的值，以及眼下
    /// 正在远程操作这台电脑的电脑名。
    RemoteControl {
        on: bool,
        viewers: Vec<String>,
    },
    /// 对 [`Request::Instance`] 的回答。
    Instance {
        id: u64,
    },
    /// 对 [`Request::Quota`] 的回答。
    Quota(crate::quota::QuotaView),
}

/// `dct peers` 里的一台电脑。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerView {
    pub name: String,
    /// 这一次问到了它（这台电脑自己恒为 `true`）。没回话的也算不在线。
    pub online: bool,
    /// `std::env::consts::OS` 的值；不在线是空串。
    pub os: String,
    pub sessions: Vec<SessionBrief>,
    /// 从那台电脑的 `~/.dco/endpoint.json` 读的触手。读不到就是空。
    pub tentacles: Vec<String>,
    /// 那台电脑有多忙。`None` = 它的 dct 旧，或者它还没读到过。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub load: Option<PeerLoad>,
}

/// 一台电脑报的负载，和派活要看的另外两样。跨电脑传，所以每一项都可缺。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PeerLoad {
    pub machine: MachineLoad,
    /// 跟 `Request::Projects` 回的是同一份字符串（最近的和钉住的合在一起）。
    pub projects: Vec<String>,
    /// 装好了、现在就能开会话的 agent 的 profile 名。
    pub agents: Vec<String>,
    /// 上面那些数字是几秒前读的。`None` = 那台的 dct 旧，没说。
    pub age_s: Option<u32>,
}

/// 一台电脑上的一个会话。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionBrief {
    /// 看板上的名字（`ui::widgets::session_label`）。
    pub name: String,
    /// 给人看的状态：忙 / 闲 / 等你回答 / 已停止（另有 出错了 / 不清楚）。
    pub state: String,
    pub dir: String,
}

/// 一件活做到哪一步。`Done` / `Failed` / `Cancelled` 是终点，到了就不再变。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaskState {
    /// 记下了，对方电脑还没确认收到。
    Pending,
    /// 对方电脑收下了，等会话空下来。
    Queued,
    /// 已经敲进会话。
    Delivered,
    Done,
    Failed(TaskFail),
    Cancelled,
    /// 还没有合适的电脑，排着队。
    Waiting,
}

/// 做活的会话此刻的样子。「停下了」不是「完成」。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaskNow {
    Working,
    NeedsYou,
    /// 提醒过了还是闲着，没有交。
    Quiet,
}

impl TaskState {
    pub fn is_final(&self) -> bool {
        matches!(
            self,
            TaskState::Done | TaskState::Failed(_) | TaskState::Cancelled
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaskFail {
    /// 做活的会话自己说没做成，原因在结果里。
    Reported,
    /// 对方电脑没收下。
    Refused(TaskRefusal),
    /// 没交活，会话就关了。
    SessionClosed,
    /// 往会话里敲字没敲成。
    TypeFailed,
    /// 好几天都没送到对方电脑。
    Expired,
    /// 那台电脑已经不在组里。
    PeerRemoved,
    /// 没有一台电脑合适，原因在 `TaskView::why`。
    NoComputer,
    /// 会话没开起来。
    NotOpened,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaskRefusal {
    /// 没有这个会话；同名的不止一个时带着候选。
    NoSuchSession(Vec<String>),
    SessionStopped,
    NotAgent,
    Full,
    NotSaved,
    BadText,
    /// 不能在那台上新开会话。
    Cannot(Why),
}

/// 派活那一刻对方电脑收到没有。没收到的，活已经记下，后台会接着送。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaskReach {
    Yes,
    Offline,
    NoAnswer,
}

/// 给命令行看的一件活。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskView {
    pub id: String,
    /// `true` = 这台派出去的，`false` = 收到的。
    pub sent: bool,
    /// 对面的地址，比如 `Mac 2/#39`。
    pub peer: String,
    /// 本机这一头是几号会话；从终端派的没有。
    pub session: Option<u32>,
    pub state: TaskState,
    pub body: String,
    pub result: Option<String>,
    /// unix 秒。
    pub created_at: u64,
    pub overdue: bool,
    #[serde(default)]
    pub now: Option<TaskNow>,
    /// 做活的那台电脑联系不上。
    #[serde(default)]
    pub lost: bool,
    /// dct 自己挑电脑的才有。
    #[serde(default)]
    pub auto: Option<Box<TaskPlace>>,
}

/// 自动派的活：哪个项目、挑中了谁、没挑中的为什么。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TaskPlace {
    pub project: String,
    /// 挑中的电脑；还在排队是空的。
    pub computer: Option<String>,
    pub free_percent: Option<u8>,
    pub why: Vec<(String, Why)>,
}

/// 正文和结果只报长度，理由同 `MeshSend`。
impl std::fmt::Debug for TaskView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TaskView")
            .field("id", &self.id)
            .field("sent", &self.sent)
            .field("peer", &self.peer)
            .field("state", &self.state)
            .field("body_chars", &self.body.chars().count())
            .field(
                "result_chars",
                &self.result.as_ref().map(|r| r.chars().count()),
            )
            .finish()
    }
}

/// 一条留言的下场。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SendOutcome {
    /// 已经敲进对方会话。
    Delivered,
    /// 对方会话正忙，排上队了，等它空下来就送。
    Queued,
    /// 对方电脑不在线，没送出去（第一步没有离线留言）。
    Offline,
    NoSuchMachine,
    /// 没有这个会话；同名的不止一个时带着候选（`#编号 名字`）。
    NoSuchSession(Vec<String>),
    /// 会话已经停了或者出错了。
    SessionStopped,
    /// 对方收到了但没收下：排队满了、不是智能体会话、太长。
    Refused,
    /// 投到了，但在时限内没等到回执：不知道送进去没有。
    NoAnswer,
}

/// 多电脑眼下的样子。**不带任何钥匙或令牌**——只有公开的名字、端点、数字。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeshView {
    /// 有没有中转令牌（`dct login` 过）。
    pub logged_in: bool,
    pub name: String,
    /// 这台电脑的端点。还没生成过钥匙时是空串。
    pub endpoint: String,
    /// 有没有一份名单（登录之后至少是只有自己的那一份）。
    pub in_group: bool,
    pub members: Vec<MemberView>,
    /// 会话 id → 这次守护进程运行期间送进这个会话的留言条数（看板上的
    /// 「✉ N」）。只记真的敲进去了的，排着队的不算。
    pub messages: std::collections::BTreeMap<u32, u32>,
    /// 这台电脑此刻发着的邀请码。没有就是 `None`。
    pub invite: Option<InviteView>,
    /// 最近一个结束了的邀请码怎么结束的。
    pub invite_note: Option<InviteNote>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberView {
    pub name: String,
    pub endpoint: String,
    pub online: bool,
    pub is_me: bool,
}


/// 这台电脑此刻发着的邀请码（`dct invite` / 看板上按 `a`）。
///
/// **`Debug` 不打出码**：码在 10 分钟里就是进组的钥匙，不该进任何日志。
/// 线上照常带着（只在本机 socket 上走，见 `Request::MeshStatus`）。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InviteView {
    /// 这台电脑上第几个邀请（守护进程这次运行期间从 1 数起）。结果（`InviteNote`）
    /// 按它对上是哪一个。
    pub id: u64,
    /// 6 位数字，不带空格。
    pub code: String,
    /// 到这一刻（unix 秒）就作废。
    pub expires_at: u64,
}

impl std::fmt::Debug for InviteView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InviteView")
            .field("id", &self.id)
            .field("code", &"******")
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

/// 一个邀请码怎么结束的。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum InviteOutcome {
    /// 有一台用它进了组，名单上叫 `name`（撞名时已经编过号）。
    Joined { name: String },
    /// 有人拿它试过一次、没对上（或者试到一半不见了）：作废了。
    Burned,
    /// 10 分钟到了，没人用。
    Expired,
}

/// 最近一个结束了的邀请码。`id` 同 `InviteView::id`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InviteNote {
    pub id: u64,
    pub outcome: InviteOutcome,
}

/// 一场直播眼下的样子。
///
/// **老师那把推帧/停播用的钥匙（`push_secret`）不在这个类型里。**
/// `LiveInfo` 是要经过协议线的形状——它会被序列化发给手机网页，将来还可能
/// 经中转那条信封路转一趟。`LiveState` 和推帧线程活在同一个进程里，取
/// `push_secret` 根本不需要绕道协议；一旦它上了这条线，任何一个能读到
/// `Response::Live` 的人都会拿到那把本该只有老师能用的钥匙——见
/// `a_live_response_never_carries_the_push_secret_to_the_wire`。
///
/// `token` 是学生那把，只读，**它会出现在发给一屋子人的链接里**。
///
/// 手写 `Debug`：`token` 不许原样出现在任何 `{info:?}` 里，见
/// `live_info_debug_redacts_the_viewer_token`。
#[derive(Clone, Serialize, Deserialize)]
pub struct LiveInfo {
    pub id: String,
    /// 学生那把钥匙，只读。**它会出现在发给一屋子人的链接里。**
    pub token: String,
    pub url: String,
    pub staged: Vec<(u32, String)>,
    /// 在看的人数。**这是一个偏低的近似值，不是名册。**
    ///
    /// 它数的是「此刻正挂在中转长轮询上的人」——中转那边就是这么数的
    /// （`dct-srv::Live::viewers` 数 `watch` 订阅数）。学生页拿到一帧之后
    /// 到发起下一次长轮询之间有一小段空隙，那段时间里这个学生不挂在任何
    /// 订阅上，就数不进来；讲课时画面一直在变，每一帧都把全班从长轮询里
    /// 放出来一次，所以**多数时刻反而是大部分人都不挂着**，这个数会明显
    /// 低于真实在看人数。老师安静不动的时候它最准。
    ///
    /// 所以它回答的是「有没有人、大概多少人」，不是「谁在、到底几个人」。
    /// 界面上不能拿它当点名册用，也不该据此说「没人在看」。
    ///
    /// 另外它是推帧线程搭着保活那一拍（`KEEPALIVE`）读回来的，最多会旧
    /// 上那么一拍。
    pub viewers: u32,
    /// 中转认没认得这场直播。
    ///
    /// `LiveState::start()` 是同步的，一返回就有完整的学生链接；而真正
    /// 告诉中转「这场直播存在」（`POST /live/start`）是推帧线程按
    /// `PUSH_INTERVAL` 异步去做的。没有这个字段，老师点完「开始直播」的
    /// 那一瞬就会拿着一条链接去发给全班，而那时中转很可能还不知道这场
    /// 直播——界面无从分辨「链接已经能用」和「刚生成、还在等中转答应」。
    pub readiness: LiveReadiness,
    /// 公开列表上的状态，见 [`LivePublic`]。旧 JSON 没有这个字段时读成 `Private`。
    #[serde(default)]
    pub public: LivePublic,
}

/// 见 [`LiveInfo::readiness`]。
///
/// **`Failed` 带的是错误码，不是句子。** 这跟 `ErrorCode` 是同一条规矩
/// （见它上面那段「守护进程报码，不组句」）：拼这句话的地方是推帧线程，
/// 它手上根本没有 `Lang`——早先那一版在那里直接拼中文，于是英文界面会显示
/// 「Failed to go live: 连不上中转，稍后会自动重试」。仓库里那条「英文文案
/// 里不许有汉字」的守卫（`has_han`）钉的是 `Key` 那张表，一句带参数拼出来
/// 的话从它旁边绕了过去。
///
/// 组句在界面那一侧：`i18n::msg::live_failure`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum LiveReadiness {
    /// 本地已经生成好链接，但还没成功告诉过中转——这时候把链接发出去，
    /// 学生打开大概率是打不开的。
    Pending,
    /// 中转已经收下这场直播，链接现在真的能用。
    Ready,
    /// 上一次尝试告诉中转失败了。
    Failed(LiveFailure),
}

/// 告诉中转「这场直播存在」为什么没成功。**只报码，不组句**，理由见
/// [`LiveReadiness`]。
///
/// **绝不携带原始错误文本，更不携带 `push_secret`**——这个类型要经手协议
/// 线（见 `LiveInfo` 上的文档注释）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum LiveFailure {
    /// 连不上中转（DNS、网络、中转没起来）。会自动重试。
    Unreachable,
    /// 连上了，但中转拒绝了这场直播。带 HTTP 状态码：429/413 这类码本身
    /// 就是给人看的线索，而它不是自由文本，翻译得动。
    Refused(u16),
}

/// 这场直播在公开列表上的状态。**以中转为准**：推帧线程每次保活时从
/// `GET /live/{id}/lanes` 的 `public` 字段读回来（包括管理台代为公开的情况）。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum LivePublic {
    #[default]
    Private,
    /// 本机请求了公开，中转还没答应。
    Pending { title: String },
    Listed { title: String },
    /// 本机请求的公开被拒了。原因是码，组句在界面（`msg::live_publish_failed`）。
    Failed { title: String, reason: LiveFailure },
}

/// 守护进程签发给管理台的公开凭证（见 `dct_link::live::publish_grant`）。
/// 手写 `Debug`：它能拿去公开这场直播，不许原样进日志。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct LiveGrantToken(pub String);

impl std::fmt::Debug for LiveGrantToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("LiveGrantToken(<redacted>)")
    }
}

/// 一份上架名单为什么不能用。同样**只报码，不组句**——拼这句话的是守护
/// 进程（`daemon.rs::validated_staging`），它不知道界面用的是哪种语言。
///
/// 早先这几条走的是 `ErrorCode::BadRequest(String)`，而那个 `String` 里
/// 直接写着中文：英文界面上会显示 "dct could not understand that request:
/// LiveStart：会话 [7] 不存在，没法上架"。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum LiveStagingProblem {
    /// `ids` 跟 `names` 的条数对不上。
    NamesMismatch,
    /// 一路都没上架——见 `daemon.rs::validated_staging` 里那段「0 路的直播
    /// 是个死循环」。
    Empty,
    /// 超过一场直播能有的路数上限。
    TooMany { max: usize, got: usize },
    /// 这几个会话 id 守护进程不认识。**不静默丢弃**：老师上架了三路、屏幕
    /// 上却只显示两路，他不会知道第三路去哪了。
    UnknownSessions(Vec<u32>),
    /// 现在没在播，没有上架名单可改（只有 `LiveRestage` 会撞上）。
    ///
    /// 界面本来就只在 `is_live` 为真时才发那条请求，走到这儿说明两侧对
    /// 「在不在播」的判断岔了。**要说出来，不能悄悄开一场新的直播**——
    /// 那正是 `LiveRestage` 这条协议要避免的事。
    NotLive,
}

impl std::fmt::Debug for LiveInfo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveInfo")
            .field("id", &self.id)
            .field("token", &"<redacted>")
            .field("url", &"<redacted>")
            .field("staged", &self.staged)
            .field("viewers", &self.viewers)
            .field("readiness", &self.readiness)
            .field("public", &self.public)
            .finish()
    }
}

/// `pair::Started` 给界面看的那一面。**故意不是 `Started` 本身**：那个类型里有
/// `device_code`，而它是这条流程的凭据——界面要的只是画屏用的三样东西。
/// 同 `PairTick` 之于 `Tick`：少一个能装凭据的类型，就少一处它能漏出去的地方。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairStartedInfo {
    /// 大字印在屏幕上，学生照着念或照着敲。
    pub user_code: String,
    /// 路径，不是完整 URL——origin 由 dct 自己拼，见 spec 里那段钓鱼面的分析。
    pub verify_path: String,
    /// 倒计时用。
    pub expires_in: u64,
}

/// `pair::Tick` 给界面看的那一面。**故意不是 `Tick` 本身**：`Tick::Done`
/// 里装着 `api_key`，而界面一个字节都不需要它——钥匙落盘在 daemon 那边
/// 已经做完了。少一个能装钥匙的类型，就少一处它能漏出去的地方。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum PairTick {
    Waiting,
    Done {
        /// 有没有拿到 Anthropic 那一组模型。免费账号是 false，
        /// 成功屏要据此换一句话说。
        anthropic_ready: bool,
        openai_ready: bool,
        /// 这次配对**真的**往 `~/.dct/config.toml` 里写了一段 `[llm]`
        /// 没有。不是「学生勾了没有」——界面拿自己那个勾选框的值去渲染
        /// 「已经替你打开了」，等于让它陈述一个意图；勾着却什么都没写
        /// 的路有好几条（见 `pair_apply::Ready::llm_written`）。成功屏
        /// 上宣布一个其实关着的隐私功能已经打开，比不说话坏得多。
        llm_written: bool,
    },
    Expired {
        retryable: bool,
        message: String,
    },
    Failed(String),
}

/// 守护进程报「哪一类错 + 参数」，**不组句**。
///
/// 组句一律发生在界面进程：daemon 是常驻的、可能同时服务多个界面的进程，
/// 它不知道也不该知道谁在用什么语言。报码的另一个好处是切语言立刻生效，
/// 不用重启 daemon——它存下来的东西里没有任何一句是某种语言的。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum ErrorCode {
    NoSuchProfile(String),
    DirNotFound(String),
    NotAGitRepo(String),
    NoSuchSession(u32),
    /// 这个会话刚结束（守护进程还记得它是怎么结束的，见
    /// `ended::RecentlyEnded`）。停了的会话当场就从名册上抹掉，所以「没有
    /// 这个会话」对刚停掉的那个说不清——用户会以为编号敲错了。
    SessionEnded { id: u32, how: EndedHow },
    NoCheckpoint,
    /// 「这个会话没有检查点」和「没有改动记录」成因其实是同一个：不是 agent
    /// 会话。措辞交给界面——它知道用户刚按的是 `u` 还是 `d`，比守护进程更有
    /// 资格决定这句话怎么说。
    NotAnAgentSession,
    /// 请求解析失败，带上原始错误供排查
    BadRequest(String),
    /// 上架名单不能用。**独立一条，不走 `BadRequest(String)`**：那条的
    /// 参数是自由文本，而自由文本只能由守护进程写死成某一种语言——见
    /// [`LiveStagingProblem`] 上那段。
    LiveStagingRejected(LiveStagingProblem),
    /// 没配直播中转（`DCT_RELAY` 没设），所以不开播。dct 不带任何内置中转
    /// 地址——中转在哪儿是部署方的决定，见 `live.rs` 模块头。
    LiveRelayNotConfigured,
    /// 要公开直播，但本机还没填公开直播密钥。
    LivePublishKeyMissing,
    /// git 自己的 stderr。**刻意留的兜底**：那是 git 按它自己的 `LANG` 输出的，
    /// dct 翻不动也不该翻。界面显示成「操作失败：<原文>」——外面那半句是
    /// 翻译过的，里面照抄。
    Git(String),
    /// agent 的命令跑不起来。带上命令名——用户至少知道该去修哪个。
    CannotStart(String),
    /// 这个 agent 还没登录，而**它要跑的那台机器**开不了浏览器，所以它自己
    /// 那条「跳到 localhost」的登录路走不通（见 `profile::LoginSpec`）。
    ///
    /// 带上该跑的那条登录命令：界面拿它开一个命令行会话，让用户看着设备码
    /// 印出来。跟 `NotAGitRepo` 一样是「先问、被拒了再办」——**判断归守护
    /// 进程**，因为登录状态和「有没有浏览器」都是 agent 那台机器的属性。
    NeedsRemoteLogin {
        command: Vec<String>,
    },
    /// 守护进程那边没反应了（连不上、超时、连接被关）。三种情况用户能做的
    /// 是同一件事，所以不分。
    DaemonNotResponding,
    /// 密钥文件坏了，所以拒绝写入——当空覆盖的话，用户手改坏的文件
    /// （也许只是少个引号，完全能救回来）会被内存里那份残缺数据彻底盖掉。
    SecretsFileBroken {
        path: String,
    },
    /// 某个具体操作失败了。这些都是罕见的文件系统 / git 故障，用户能做的
    /// 只有「再试一次」或者「知道自己的工作区可能停在半路」——所以按**操作**
    /// 分类就够，不必把底层 io 错误也搬上界面。
    OperationFailed(Operation),
    /// 还没归类的内部错误，同样照抄原文。有它才能一步步迁移，而不是等到
    /// 每一条都归好类才敢合并。
    Internal(String),
    /// 多电脑那一路为什么没办成。
    Mesh(MeshProblem),
    /// dct 刚重启、还在接回会话，这会儿还不能再重启。
    StillRestoring,
    /// dct 正在准备重启，手机、语音这些自动来源这会儿不往会话里打字。
    /// 对方当场就该知道「稍后再发」，而不是悄悄被吞掉。
    RestartPending,
    /// 对方电脑没开「允许远程操作」（或者根本没把我们列进授权）。
    RemoteControlOff,
    /// 对方电脑这会儿够不着（不在线、超时、答复解不出来）。
    RemoteUnavailable { peer: String },
    /// 对方开了远程操作，但这件事远程不让做（不在白名单、或没有对应能力）。
    RemoteForbidden,
}

/// 见 [`ErrorCode::Mesh`]。句子在 `i18n::msg::error` 里组。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum MeshProblem {
    /// 还没 `dct login`。
    NotLoggedIn,
    /// 没有 DC 账号的 `api_key`（或者找不到网关地址）：先配对 DC。
    NoDcAccount,
    /// 跟网关换令牌没换成。参数是 `mesh::login::fetch_token` 给的原因
    /// （那一层的契约就是返回给人看的中文，见它的文档）。
    LoginFailed(String),
    /// 已经跟别的电脑在一个组里了，不用再加入。
    AlreadyInGroup,
    /// 中转报上来的同账号在线电脑多得不像话（超过 `mesh::MAX_JOIN_ASK` 台）：
    /// 一台都不问。自己的电脑同时在线不会有这么多。
    TooManyAnswered,
    /// 电脑名不合规（空、带 `/`、太长）。
    BadName,
    /// 组里没有这台电脑。
    NoSuchMachine(String),
    /// 不能移除这台电脑自己。
    CannotRemoveSelf,
    /// 改名改成的名字，组里已经有别的电脑在用了。
    NameTaken(String),
    /// 名单存不下。
    NotSaved,
    /// 留言洗过之后还是超过 `mesh::deliver::MAX_BODY_CHARS`。
    TooLong,
    /// 地址不是 `电脑名/会话名`。
    BadAddress(String),
    /// 没有这个编号的活。
    NoSuchTask(String),
    /// 这件活不归敲命令的会话管。
    TaskNotYours,
    /// 还没送进会话，谈不上交。
    TaskNotStarted,
    /// 已经有结果或者取消了。
    TaskClosed,
    /// 派出来的会话不能再派。
    FromTaskSession,
    /// 任务记录读不了（更新的 dct 写的，或者磁盘出错），先不动它。
    TasksLocked(String),
    /// 这个会话派出去还没结束的活太多了。
    TooManyTasks,
    EmptyText,
    /// `dct join` 后面敲的不是 6 位数字（空格、`-` 已经去掉了）。
    BadInviteCode,
    /// 码不对、已过期或已被用掉：发邀请的那台已经把它作废了。
    WrongInviteCode,
    /// 同账号在线的电脑里没有一台发着邀请码。其中 `unanswered` 台连话都没回
    /// ——多半是 dct 太旧，不认识 `InviteProbe`。
    NoInvite { unanswered: u32 },
    /// 老电脑已经把这台签进了名单，但发来的那份名单这边验不过（签名、组、
    /// 我的钥匙对不上），没进组。
    InviteRosterRefused,
    /// 同账号在线的电脑里有 `n` 台（≥2）都在发邀请码：一台都没试——试一台就
    /// 是给中转一次猜码的机会，而其中哪台是真的，这边分不出。
    SeveralInviters { n: u32 },
}

/// 一个会话是怎么结束的。见 [`ErrorCode::SessionEnded`]。
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum EndedHow {
    /// `stop`（界面上的 `x`、`dct stop`）。
    StoppedByUser,
    /// `kill`（`dct kill`）。
    Killed,
    /// agent 自己退出了（`/exit`、崩溃、shell 里 `exit`）。
    ExitedOnItsOwn,
}

/// 把一个 `ErrorCode` 塞进 `anyhow::Error` 里带出去。
///
/// 不把各模块的错误类型整个换成 `ErrorCode`：它们内部到处在 `?` io/git
/// 错误，全换要动的地方远多于收益；而 daemon 边界那一处 `downcast` 就能把
/// 码取回来（见 `daemon.rs` 的 `to_code`）。取不回来的就是还没归类的内部
/// 错误，照抄原文。
pub fn coded(c: ErrorCode) -> anyhow::Error {
    anyhow::Error::new(CodedError(c))
}

/// `anyhow` 要求负载实现 `std::error::Error`，包一层。
///
/// **刻意不给 `ErrorCode` 实现 `Display`**：实现了就会有人顺手拿它当界面
/// 文案，而那正是这套机制要根除的事——句子只能由 `i18n::msg::error` 组。
#[derive(Debug)]
pub struct CodedError(pub ErrorCode);

impl std::fmt::Display for CodedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // 这句只会进 stderr 日志，不上界面——界面拿的是码。
        write!(f, "{:?}", self.0)
    }
}

impl std::error::Error for CodedError {}

/// 哪个操作失败了。措辞的分寸各不相同——「撤销失败」必须提醒用户工作区
/// 可能停在改到一半的状态（这是他必须知道的后果），而「算不出改了哪些文件」
/// 只要说再试一次就够。
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum Operation {
    /// 建会话时拍第一个检查点
    FirstCheckpoint,
    /// 每一步之后拍检查点
    Checkpoint,
    /// 撤销（git restore）
    Undo,
    /// 算改动（git diff）
    Diff,
    /// 写密钥文件
    SaveSecret,
    /// 写设置文件
    SaveSettings,
    /// 起 PTY 子进程
    SpawnPty,
    /// 读剪贴板
    ReadClipboard,
}

/// 读文件失败的类别。只留用户**分得清、也做得了什么**的那几种；
/// 其余归到笼统的一条——`io::Error` 的 `Display` 是系统原话，
/// 常年带 `os error N` 这种只有程序员看得懂的后缀。
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum IoReason {
    PermissionDenied,
    NotADirectory,
    Other,
}

/// 顶到界面上的**警告**（不是错误：dct 照常能用，只是有东西没读进来）。
/// 跟 `ErrorCode` 同样的道理——守护进程报码，界面组句。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum WarningCode {
    /// 自定义 profile 目录打不开
    ProfileDirUnreadable { name: String, reason: IoReason },
    /// 某个 profile 文件读不了
    ProfileUnreadable { name: String, reason: IoReason },
    /// 某个 profile 文件写错了。`line` 是行号（有的话），`reason` 是 toml 库
    /// 自己的说法——那半句可能是英文，但用户本来就在手改这份 TOML，
    /// 「expected ...」比吞掉更有用（同 `ErrorCode::Git` 的道理）。
    ProfileMalformed {
        name: String,
        line: Option<usize>,
        reason: String,
    },
    /// 密钥文件读不了
    SecretsUnreadable { path: String, reason: IoReason },
    /// 用户写了 `[llm]`（一次主动的「我要开」），但那条连接接不上。
    ///
    /// 守护进程启动时 resolve 一次，失败就把原因**记下来**而不是只往 stderr
    /// 打一行：界面进程拉起守护进程时把它的 stderr 接到了 `/dev/null`
    /// （`client::spawn_daemon`——不然每一行都会糊在 TUI 上），所以那一行
    /// 谁都看不见，用户开了功能却只会得到一片沉默。带的是
    /// `ResolveError` 这个**码**，不是句子，理由同本枚举其余各条。
    LlmUnavailable(crate::llm::resolve::ResolveError),
    /// 密钥文件坏了。**不给行号也不给 toml 的原文**：README 明说密钥不该手改，
    /// 而且这时候所有写入都被拒，照着行号去抠语法是把用户往错路上支。
    /// 唯一有效的下一步是删掉它重新粘贴一遍。
    SecretsCorrupt { path: String },
    /// 守护进程重启时，`last-sessions.toml` 里记的某一条没能接回来。
    ///
    /// **这条曾经只往 stderr 打一行**——而真正被 TUI 拉起来的那个守护进程，
    /// stdio 全被接到 `/dev/null`（`client::spawn_daemon`），用户按了 y
    /// 同意恢复，一个格子却悄无声息地没出现，没有任何地方告诉他是目录没了
    /// 还是 profile 被卸载了。跟 `LlmUnavailable` 同一个理由：守护进程的
    /// stderr 到不了用户眼前，唯一能到的路是这里，经 `Request::Profiles`
    /// 顶成一条警告。
    SessionResumeSkipped {
        dir: String,
        profile: String,
        reason: SessionResumeSkipReason,
    },
    /// 平稳重启后要对某个会话说的话（「继续」或「先读交接」），等了 2 分钟它
    /// 都没进入空闲，没打。只带目录：用户要的是「去哪个会话手动说一声」。
    ResumeNoteDropped { dir: String },
    /// 准备重启期间别的电脑发来的留言，重启后没送进去：那个会话等了很久
    /// 都没准备好，或者根本没接回来。
    HeldMessageDropped { dir: String },
    /// 取消重启之后要告诉会话「dct 不重启了」，等了 2 分钟它都没准备好，没打。
    /// 跟 `ResumeNoteDropped` 分开：这时候根本没重启。
    CancelNoteDropped { dir: String },
    /// 这个会话被打断了、对话接不回来，又没写成交接（没请成、请了没写，或者
    /// 交接文件到期限都没出现）。重启后它是一段新对话，得用户告诉它之前在
    /// 做什么。
    HandoffMissing { dir: String },
    /// `config.toml` 里第 `index` 条（从 1 数）`[[keep]]` 写坏了，跳过。
    KeepEntryInvalid {
        index: usize,
        reason: KeepEntryProblem,
    },
    /// 常驻会话（`[[keep]]`）出了问题。`name` 是用户在配置里起的名字。
    KeptSessionProblem {
        name: String,
        reason: KeptSessionReason,
    },
}

/// `[[keep]]` 的某一条为什么被跳过。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum KeepEntryProblem {
    /// 缺了某个字段（带字段名：`name` / `profile` / `dir`），或者类型不对
    MissingField(String),
    /// 名字是空的（或只有空格）
    EmptyName,
    /// 名字和前面某一条重复，保留先写的那条
    DuplicateName(String),
    /// 这一条根本不是一张表（比如 `keep = [1, 2]` 里的 `1`）
    NotATable,
    /// `dir` 既不是完整路径也不是 `~` / `~/…` 开头。相对路径会按后台自己
    /// 所在的文件夹去找，用户想的从来不是那里。
    DirNotAbsolute,
    /// `keep` 本身不是数组（比如 `keep = 3`）。这时没有「第几条」，`index` 填 0，
    /// 渲染时不提序号。
    KeepNotAnArray,
}

/// 常驻会话为什么没能起来、或者为什么一直在停。
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum KeptSessionReason {
    /// 配置里的目录不存在了
    DirGone,
    /// 配置里的 agent（profile）不认识了
    ProfileGone,
    /// 启动失败
    StartFailed,
    /// 开起来又很快停了，连着好几次。看守照样会重开，只是每次等得更久
    /// （最多 5 分钟一次），并不放弃
    CrashLooping,
    /// 名字和另一个会话撞了
    NameClash,
}

/// 恢复上次会话时，某一条为什么被跳过。
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum SessionResumeSkipReason {
    /// 记录的目录已经不存在了
    DirGone,
    /// 记录的 profile 已经不认识了（被删掉、改了名……）
    ProfileGone,
    /// 目录和 profile 都还在，但重新起这个会话本身失败了
    StartFailed,
    /// 按对话 id 接回时 agent 马上退出了（对话找不到了），已经在原处
    /// 新开了一个——会话还在，只是原来的对话没接上
    ConversationGone,
}

pub fn socket_path() -> PathBuf {
    // 问不出家目录就退到临时目录。这不是一个能用的长期位置（临时目录会被
    // 清理），但它保证 dct 还能起来——而问不出家目录本身已经是这台机器
    // 出了别的问题。
    let home = crate::sys::home().unwrap_or_else(std::env::temp_dir);
    home.join(".dct").join("daemon.sock")
}

/// 会话生死簿的位置，跟着 socket 走（同 `store_path_for_socket`），
/// 测试把 socket 放临时目录就自动隔离。
pub fn journal_path_for_socket(socket: &Path) -> PathBuf {
    match socket.parent() {
        Some(d) => d.join("sessions.log"),
        None => PathBuf::from("sessions.log"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_redacts_the_secret_on_set_secret() {
        let req = Request::SetSecret {
            profile: "kimi".into(),
            value: "sk-super-secret-value".into(),
        };
        let s = format!("{req:?}");
        assert!(
            !s.contains("sk-super-secret-value"),
            "密钥不能出现在 Debug 输出里：{s}"
        );
        assert!(s.contains("kimi"), "profile 名字留着帮排查：{s}");
    }

    #[test]
    fn debug_redacts_the_secret_on_verify_secret() {
        let req = Request::VerifySecret {
            profile: "glm".into(),
            value: "sk-another-secret-value".into(),
        };
        let s = format!("{req:?}");
        assert!(
            !s.contains("sk-another-secret-value"),
            "密钥不能出现在 Debug 输出里：{s}"
        );
        assert!(s.contains("glm"), "profile 名字留着帮排查：{s}");
    }

    /// 同 `debug_redacts_the_secret_on_set_secret`：手机令牌也是密钥，
    /// 不能出现在 Debug 输出里。
    #[test]
    fn debug_redacts_the_token_on_phone_set_token() {
        let req = Request::PhoneSetToken {
            token: "123456:AAH-super-secret-token".into(),
        };
        let s = format!("{req:?}");
        assert!(
            !s.contains("123456:AAH-super-secret-token"),
            "手机令牌不能出现在 Debug 输出里：{s}"
        );
    }

    #[test]
    fn screens_request_round_trips() {
        let req = Request::Screens { ids: vec![1, 3, 7] };
        let s = serde_json::to_string(&req).unwrap();
        let back: Request = serde_json::from_str(&s).unwrap();
        match back {
            Request::Screens { ids } => assert_eq!(ids, vec![1, 3, 7]),
            other => panic!("解回来不是 Screens：{other:?}"),
        }
    }

    /// 答不上「你是几号协议」的守护进程，就是老到连这个问题都不认识的那种。
    /// 现场那个 daemon 正是如此：它比 `Hello` 还老。
    #[test]
    fn a_daemon_that_cannot_answer_is_stale() {
        assert_eq!(daemon_status(None), DaemonStatus::Stale);
    }

    /// 答得上但号对不上，一样不能用——两边编译自不同的源码。
    #[test]
    fn a_daemon_on_another_protocol_is_stale() {
        assert_eq!(
            daemon_status(Some(PROTOCOL_VERSION + 1)),
            DaemonStatus::Stale
        );
        assert_eq!(
            daemon_status(Some(PROTOCOL_VERSION.wrapping_sub(1))),
            DaemonStatus::Stale
        );
    }

    #[test]
    fn a_daemon_on_the_same_protocol_is_usable() {
        assert_eq!(daemon_status(Some(PROTOCOL_VERSION)), DaemonStatus::Same);
    }

    /// 协议的线上形状，钉死在 `PROTOCOL_VERSION` 上。
    ///
    /// 改了任何一个变体的名字或字段，这条会红。红了就**必须**把
    /// `PROTOCOL_VERSION` 一起加一——否则新界面又会去跟一个解不出它请求的
    /// 旧守护进程说话，而用户看到的只有一句「拿不到 agent 列表」，
    /// 没有任何线索指向真正的原因。这正是 2026-08-05 那次现场事故。
    ///
    /// 只钉请求：请求是**新界面发给旧 daemon** 的那一半，也就是会炸的那一半。
    #[test]
    fn the_request_shape_is_pinned_to_the_protocol_version() {
        // 每个变体都要在这里出现一次。漏一个不会被这条测试发现，但会被
        // `impl Debug for Request` 那个穷举 match 拦下来——加变体必须
        // 同时改那里。
        let all = vec![
            Request::Hello,
            Request::List,
            Request::Create {
                dir: "d".into(),
                profile: "p".into(),
                remember: true,
            },
            Request::Input {
                id: 1,
                text: "t".into(),
            },
            Request::Submit {
                id: 1,
                text: "t".into(),
            },
            Request::Screen { id: 1 },
            Request::Screens { ids: vec![1] },
            Request::Resize {
                id: 1,
                rows: 2,
                cols: 3,
            },
            Request::Stop { id: 1 },
            Request::Kill { id: 1 },
            Request::Prune,
            Request::Undo { id: 1 },
            Request::Diff { id: 1 },
            Request::Profiles {
                lang: crate::i18n::Lang::Zh,
            },
            Request::Projects,
            Request::SetSecret {
                profile: "p".into(),
                value: "v".into(),
            },
            Request::DeleteSecret {
                profile: "p".into(),
            },
            Request::LastProfile { dir: "d".into() },
            Request::PinProject { dir: "d".into() },
            Request::UnpinProject { dir: "d".into() },
            Request::VerifySecret {
                profile: "p".into(),
                value: "v".into(),
            },
            Request::PairStart {
                profile: "p".into(),
                opt_in_llm: true,
            },
            Request::PairPoll {
                profile: "p".into(),
                opt_in_llm: true,
            },
            Request::PairCancel {
                profile: "p".into(),
            },
            Request::Explanation { id: 1 },
            Request::Scroll {
                id: 1,
                by: ScrollBy::Rows(3),
            },
            Request::Mouse {
                id: 1,
                event: MouseForward {
                    col: 10,
                    row: 20,
                    kind: MouseForwardKind::Press(0),
                    shift: false,
                    alt: false,
                    ctrl: false,
                },
            },
            Request::PhoneStatus,
            Request::PhoneSetToken { token: "t".into() },
            Request::PhoneUnpair,
            Request::PhoneDisable,
            Request::Key {
                id: 1,
                name: "Up".into(),
            },
            Request::WebStrings {
                lang: "zh-CN".into(),
            },
            Request::WebStatus,
            Request::WebEnable,
            Request::WebDisable,
            Request::LiveStart {
                ids: vec![1],
                names: vec!["n".into()],
            },
            Request::LiveRestage {
                ids: vec![1],
                names: vec!["n".into()],
            },
            Request::LiveStop,
            Request::LiveStatus,
            Request::LivePublish { title: "t".into() },
            Request::LiveUnpublish,
            Request::LivePublishGrant,
            Request::MeshStatus,
            Request::MeshLogin,
            Request::MeshJoin {
                code: "482913".into(),
                name: "n".into(),
            },
            Request::MeshInvite,
            Request::MeshInviteCancel,
            Request::MeshRemove { name: "n".into() },
            Request::MeshRename {
                name: "n".into(),
                new_name: "m".into(),
            },
            Request::MeshPeers,
            Request::MeshSend {
                to: "pc/s".into(),
                text: "t".into(),
                from_session: Some(1),
            },
            Request::TaskSend {
                to: "pc/s".into(),
                text: "t".into(),
                timeout_s: 60,
                from_session: Some(1),
            },
            Request::TaskNew {
                text: "t".into(),
                project: "p".into(),
                need: Need::default(),
                timeout_s: 60,
                from_session: Some(1),
            },
            Request::TaskNews,
            Request::TaskProbe { project: "p".into() },
            Request::TaskList,
            Request::TaskCancel {
                id: "a1b2c3".into(),
                from_session: None,
            },
            Request::TaskDone {
                id: "a1b2c3".into(),
                text: "t".into(),
                failed: false,
                from_session: Some(1),
            },
            Request::Drain {
                wait_s: 1,
                nudge_wait_s: 2,
                initiator: Some(3),
                now: true,
                exe: Some("/x/dct".into()),
            },
            Request::DrainStatus { renew: true },
            Request::DrainCancel,
            Request::Instance,
            Request::RemoteCall {
                peer: "p".into(),
                req: Box::new(Request::List),
            },
            Request::RemoteControl { set: Some(true) },
            Request::Quota {
                lang: crate::i18n::Lang::Zh,
            },
        ];

        let shape = serde_json::to_string(&all).unwrap();
        assert_eq!(
            (PROTOCOL_VERSION, shape.as_str()),
            (
                32,
                r#"["Hello","List",{"Create":{"dir":"d","profile":"p","remember":true}},{"Input":{"id":1,"text":"t"}},{"Submit":{"id":1,"text":"t"}},{"Screen":{"id":1}},{"Screens":{"ids":[1]}},{"Resize":{"id":1,"rows":2,"cols":3}},{"Stop":{"id":1}},{"Kill":{"id":1}},"Prune",{"Undo":{"id":1}},{"Diff":{"id":1}},{"Profiles":{"lang":"Zh"}},"Projects",{"SetSecret":{"profile":"p","value":"v"}},{"DeleteSecret":{"profile":"p"}},{"LastProfile":{"dir":"d"}},{"PinProject":{"dir":"d"}},{"UnpinProject":{"dir":"d"}},{"VerifySecret":{"profile":"p","value":"v"}},{"PairStart":{"profile":"p","opt_in_llm":true}},{"PairPoll":{"profile":"p","opt_in_llm":true}},{"PairCancel":{"profile":"p"}},{"Explanation":{"id":1}},{"Scroll":{"id":1,"by":{"Rows":3}}},{"Mouse":{"id":1,"event":{"col":10,"row":20,"kind":{"Press":0},"shift":false,"alt":false,"ctrl":false}}},"PhoneStatus",{"PhoneSetToken":{"token":"t"}},"PhoneUnpair","PhoneDisable",{"Key":{"id":1,"name":"Up"}},{"WebStrings":{"lang":"zh-CN"}},"WebStatus","WebEnable","WebDisable",{"LiveStart":{"ids":[1],"names":["n"]}},{"LiveRestage":{"ids":[1],"names":["n"]}},"LiveStop","LiveStatus",{"LivePublish":{"title":"t"}},"LiveUnpublish","LivePublishGrant","MeshStatus","MeshLogin",{"MeshJoin":{"code":"482913","name":"n"}},"MeshInvite","MeshInviteCancel",{"MeshRemove":{"name":"n"}},{"MeshRename":{"name":"n","new_name":"m"}},"MeshPeers",{"MeshSend":{"to":"pc/s","text":"t","from_session":1}},{"TaskSend":{"to":"pc/s","text":"t","timeout_s":60,"from_session":1}},{"TaskNew":{"text":"t","project":"p","need":{"on":null,"gpu":false,"os":null,"agent":null},"timeout_s":60,"from_session":1}},"TaskNews",{"TaskProbe":{"project":"p"}},"TaskList",{"TaskCancel":{"id":"a1b2c3","from_session":null}},{"TaskDone":{"id":"a1b2c3","text":"t","failed":false,"from_session":1}},{"Drain":{"wait_s":1,"nudge_wait_s":2,"initiator":3,"now":true,"exe":"/x/dct"}},{"DrainStatus":{"renew":true}},"DrainCancel","Instance",{"RemoteCall":{"peer":"p","req":"List"}},{"RemoteControl":{"set":true}},{"Quota":{"lang":"Zh"}}]"#
            ),
            "协议的线上形状变了。把 PROTOCOL_VERSION 加一，再把这里的期望值更新成新的形状。"
        );
    }

    /// 取消排空的回答、后台开机号的回答，线上形状同样钉死。
    #[test]
    fn the_drain_cancelled_and_instance_shapes_are_pinned() {
        let r = [
            Response::DrainCancelled { told: vec![2, 5] },
            Response::Instance { id: 7 },
        ];
        assert_eq!(
            (PROTOCOL_VERSION, serde_json::to_string(&r).unwrap().as_str()),
            (
                32,
                r#"[{"DrainCancelled":{"told":[2,5]}},{"Instance":{"id":7}}]"#
            ),
            "协议的线上形状变了。把 PROTOCOL_VERSION 加一，再把这里的期望值更新成新的形状。"
        );
    }

    /// 早一点的 CLI 发的 `Drain` 没有 `now` / `exe`：照样认，按「不是 --now、
    /// 用后台自己的路径」处理。
    #[test]
    fn drain_without_new_fields_still_parses() {
        let r: Request =
            serde_json::from_str(r#"{"Drain":{"wait_s":1,"nudge_wait_s":2,"initiator":null}}"#)
                .unwrap();
        assert!(matches!(
            r,
            Request::Drain {
                now: false,
                exe: None,
                ..
            }
        ));
    }

    /// 排空进度的线上形状。CLI（`dct restart`）靠 `active` 分辨「被取消了」
    /// 和「已经没有会话可等、正在收尾」，改了它就得一起加协议号。
    #[test]
    fn the_drain_progress_shape_is_pinned() {
        let r = Response::DrainProgress {
            progress: crate::drain::Progress {
                waiting: vec![2],
                remaining_s: 9,
                nudged: true,
            },
            done: false,
            active: true,
        };
        assert_eq!(
            (PROTOCOL_VERSION, serde_json::to_string(&r).unwrap().as_str()),
            (
                32,
                r#"{"DrainProgress":{"progress":{"waiting":[2],"remaining_s":9,"nudged":true},"done":false,"active":true}}"#
            ),
            "协议的线上形状变了。把 PROTOCOL_VERSION 加一，再把这里的期望值更新成新的形状。"
        );
    }

    /// **配对的响应里绝不许出现钥匙。** UI 不需要它——落盘在 daemon 那边做完了。
    /// 一旦它过一次 socket，它就会出现在任何一个手滑加上的 `{resp:?}` 里。
    #[test]
    fn a_pair_tick_never_carries_the_key() {
        let t = PairTick::Done {
            anthropic_ready: true,
            openai_ready: true,
            llm_written: true,
        };
        let json = serde_json::to_string(&t).unwrap();
        assert!(!json.contains("api_key"), "{json}");
        assert!(!json.contains("sk-"), "{json}");
        // 请求那一侧的形状由 `the_request_shape_is_pinned_to_the_protocol_version`
        // 钉着，`Done` 是响应，落在那张网外面——而版本 13 变的正是它。
        // 把它一起钉住，下一次给它加字段的人才会被同一句话拦下来。
        assert_eq!(
            (PROTOCOL_VERSION, json.as_str()),
            (
                32,
                r#"{"Done":{"anthropic_ready":true,"openai_ready":true,"llm_written":true}}"#
            ),
            "PairTick 的线上形状变了。把 PROTOCOL_VERSION 加一，再把这里的期望值更新成新的形状。"
        );
    }

    /// **`PairStarted` 的响应里绝不许出现 `device_code`。** 它是这条流程的
    /// 凭据，spec 说它只活在 daemon 里、一次也不许过 socket——`PairStartedInfo`
    /// 存在正是为了让这条 socket 上的类型物理上装不下它。
    #[test]
    fn a_pair_started_response_never_carries_the_device_code() {
        let r = Response::PairStarted(Ok(PairStartedInfo {
            user_code: "HJ4K-9QTZ".into(),
            verify_path: "/pair".into(),
            expires_in: 900,
        }));
        let json = serde_json::to_string(&r).unwrap();
        assert!(!json.contains("device_code"), "{json}");
    }

    /// `device_code` 是凭据，跟密钥一个待遇：手写的 Debug 要把它挡住。
    ///
    /// **这条测试要断言的是"没有"，不是"有"。** 它原来只查了
    /// `s.contains("dc")`——那句话证明的是 profile 名照常打印，跟脱敏
    /// 半点关系没有，一个把凭据原样打出来的 `Debug` 也照样能让它变绿。
    /// 一条只断言正面的脱敏测试比没有测试更坏：它让人以为这件事有人守着。
    #[test]
    fn pair_requests_do_not_print_anything_sensitive() {
        // 配对这三条请求里**装不下**凭据——`device_code` 只活在 daemon
        // 自己的内存里，`Request` 的类型本身就没有这个字段。所以这里能
        // 断言的负面是：任何一条配对请求的 `Debug` 输出里都不许出现
        // 密钥形状的东西，而 `SetSecret`/`VerifySecret` 这两条真装着密钥的
        // 请求必须把它盖掉。三条一起测，是因为脱敏这件事一旦漏，
        // 漏的一定是新加的那一条。
        for r in [
            Request::PairStart {
                profile: "dc".into(),
                opt_in_llm: true,
            },
            Request::PairPoll {
                profile: "dc".into(),
                opt_in_llm: true,
            },
            Request::PairCancel {
                profile: "dc".into(),
            },
        ] {
            let s = format!("{r:?}");
            assert!(s.contains("dc"), "profile 该照常打印，排查问题要用：{s}");
            assert!(!s.contains("device_code"), "凭据的字段名都不该出现：{s}");
            assert!(!s.contains("sk-"), "{s}");
        }

        let s = format!(
            "{:?}",
            Request::SetSecret {
                profile: "dc".into(),
                value: "sk-live-secret".into(),
            }
        );
        assert!(!s.contains("sk-live-secret"), "密钥漏进了 Debug：{s}");
        let s = format!(
            "{:?}",
            Request::VerifySecret {
                profile: "dc".into(),
                value: "sk-live-secret".into(),
            }
        );
        assert!(!s.contains("sk-live-secret"), "密钥漏进了 Debug：{s}");
    }

    /// 请求那条 pin 只钉了**发出去**的形状，回来的没人管——而 2026-08-06
    /// 给 `SessionInfo` 加 `is_agent` 正是改在回程上：旧守护进程回的 JSON
    /// 里没这个字段，新界面 `from_str` 直接失败，症状是看板一个会话都没有。
    /// 回程的形状同样是契约，同样要钉。
    ///
    /// **2026-08-09 的例外，写清楚不然会被误读成先例**：这条测试的期望字符串
    /// 尾部多了 `,"tag":""`，`PROTOCOL_VERSION` 却没跟着加一。这不是「顺手
    /// 把期望值改掉就让测试重新变绿」——2026-08-05 那次事故（见本文件顶部
    /// 的版本变更记录）正是这个动作本身，这条测试存在的全部目的就是让那个
    /// 动作红。允许这次例外只因为同时满足两个条件：
    ///
    /// 1. `SessionInfo.tag` 带 `#[serde(default)]`——旧界面解新守护进程的
    ///    JSON，多出来的字段被 serde 直接忽略；新界面解旧守护进程的 JSON，
    ///    缺的字段补成空串。两边都不会解析失败。
    /// 2. 这次没有新增或改动任何 `Request` 变体——旧守护进程完全不需要
    ///    「懂」这个新字段，它甚至不知道对面在问它，`tag` 只是它答复里顺带
    ///    多出来的一段旧进程从不读的文本。
    ///
    /// **2026-10-04 又用了一次同一条口子**：尾部多了 `,"last_active_ms":0`（会话
    /// 上次被用过的毫秒时刻，`dct voice` 要它选「最近用的那个会话」）。两个条件
    /// 同样都满足：`#[serde(default)]`，且没有新增或改动任何 `Request` 变体；
    /// `last_active` 的刷新规则一个字没动，只是读出来。旧守护进程不发它时补成 0。
    ///
    /// 这条规则**不能推广**：只要对面必须**理解**一个新字段或新变体才能
    /// 正常应答（而不是可以安全无视），版本号就要加一，不管那个字段本身
    /// 带不带 `#[serde(default)]`。下次想跳过版本号，先证明满足上面两条，
    /// 不是从一个空字符串开始编故事。
    #[test]
    fn the_session_info_shape_is_pinned_too() {
        let info = SessionInfo {
            id: 1,
            profile: "claude".into(),
            dir: "/d".into(),
            state: SessionState::Idle,
            activity: "a".into(),
            is_agent: true,
            tag: String::new(),
            last_active_ms: 0,
            machine: None,
        };
        let shape = serde_json::to_string(&info).unwrap();
        assert_eq!(
            (PROTOCOL_VERSION, shape.as_str()),
            (
                32,
                r#"{"id":1,"profile":"claude","dir":"/d","state":"Idle","activity":"a","is_agent":true,"tag":"","last_active_ms":0}"#
            ),
            "会话信息的线上形状变了。把 PROTOCOL_VERSION 加一，再把这里的期望值更新成新的形状。"
        );
    }

    #[test]
    fn screens_response_round_trips() {
        use crate::pty::{ScreenSpan, ScreenStyle};
        let resp = Response::Screens {
            screens: vec![ScreenEntry {
                id: 4,
                lines: vec![vec![ScreenSpan {
                    text: "干活中".into(),
                    style: ScreenStyle::default(),
                }]],
            }],
        };
        let s = serde_json::to_string(&resp).unwrap();
        let back: Response = serde_json::from_str(&s).unwrap();
        match back {
            Response::Screens { screens } => {
                assert_eq!(screens.len(), 1);
                assert_eq!(screens[0].id, 4);
                assert_eq!(screens[0].lines[0][0].text, "干活中");
            }
            other => panic!("解回来不是 Screens：{other:?}"),
        }
    }

    /// 新加的滚动字段必须能从「没有这个字段」的旧 JSON 里解出来。
    /// 这是 `#[serde(default)]` 的意义所在：往后再加字段就不用再动版本号。
    ///
    /// `state` 带上而不是照抄 brief 原样的 `{"lines":[],"cursor":[0,0]}}`：
    /// 那是 3 版之前的形状，`state` 早就是这个变体里不带默认值的必填字段
    /// （见它自己的文档注释——少了它界面就没法判断进程死活）。这里只测
    /// `scroll` 这一个新字段的向后兼容，不重新测已经钉在别处的旧字段。
    #[test]
    fn a_screen_response_without_scroll_still_parses() {
        let old = r#"{"Screen":{"lines":[],"cursor":[0,0],"state":"Idle"}}"#;
        let r: Response = serde_json::from_str(old).unwrap();
        match r {
            Response::Screen { scroll, .. } => {
                assert_eq!(scroll, crate::session::ScrollState::default());
            }
            _ => panic!("解成了别的变体"),
        }
    }

    /// 同上，换 `cursor_hidden` 这个后加的字段：旧守护进程回的 JSON 里
    /// 没有它，新界面必须解得出来，而且补出来的 `false` 就是「照旧一直
    /// 画着光标」——跟旧守护进程的真实行为对得上。
    #[test]
    fn a_screen_response_without_cursor_hidden_still_parses() {
        let old = r#"{"Screen":{"lines":[],"cursor":[0,0],"state":"Idle"}}"#;
        let r: Response = serde_json::from_str(old).unwrap();
        match r {
            Response::Screen { cursor_hidden, .. } => {
                assert!(!cursor_hidden, "缺字段要补成「没藏」，也就是照旧画光标");
            }
            _ => panic!("解成了别的变体"),
        }
    }

    #[test]
    fn scroll_requests_survive_a_round_trip() {
        for by in [ScrollBy::Rows(3), ScrollBy::Rows(-3), ScrollBy::Bottom] {
            let req = Request::Scroll { id: 7, by };
            let s = serde_json::to_string(&req).unwrap();
            let back: Request = serde_json::from_str(&s).unwrap();
            assert!(matches!(back, Request::Scroll { id: 7, .. }));
        }
    }

    /// 手写的 Debug 漏一条 arm 会编译不过，但漏了密钥脱敏不会。
    /// 顺手确认新变体没有把什么敏感东西带进 Debug。
    #[test]
    fn mouse_debug_has_no_surprises() {
        let req = Request::Mouse {
            id: 1,
            event: MouseForward {
                col: 10,
                row: 20,
                kind: MouseForwardKind::WheelUp,
                shift: false,
                alt: false,
                ctrl: false,
            },
        };
        let s = format!("{req:?}");
        assert!(s.contains("Mouse"));
    }

    /// 「没配直播中转」这个错误码的线上形状是**跨语言**的契约：课堂管理台
    /// （`container/classroom/server.mjs` 的 `liveRpc`）按字面 `"LiveRelayNotConfigured"`
    /// 认它，而单元变体在 serde 里是一个裸字符串、不是 `{码: 参数}` 对象。
    /// 谁把它改成带参数的变体，那边就会把整个对象当成未知错误——钉在这里。
    #[test]
    fn the_no_relay_error_is_a_bare_string_on_the_wire() {
        let r = Response::Error(ErrorCode::LiveRelayNotConfigured);
        assert_eq!(
            (PROTOCOL_VERSION, serde_json::to_string(&r).unwrap().as_str()),
            (32, r#"{"Error":"LiveRelayNotConfigured"}"#),
            "协议的线上形状变了。把 PROTOCOL_VERSION 加一，再把这里和 server.mjs 一起更新。"
        );
    }

    /// 「会话已结束」的线上形状。网页端和旧脚本按字面认 `NoSuchSession`，
    /// 这一条是 26 新加的，形状钉住，免得有人改了字段却不加版本号。
    #[test]
    fn the_session_ended_error_shape_is_pinned() {
        let r = Response::Error(ErrorCode::SessionEnded {
            id: 3,
            how: EndedHow::ExitedOnItsOwn,
        });
        assert_eq!(
            (PROTOCOL_VERSION, serde_json::to_string(&r).unwrap().as_str()),
            (
                32,
                r#"{"Error":{"SessionEnded":{"id":3,"how":"ExitedOnItsOwn"}}}"#
            ),
            "协议的线上形状变了。把 PROTOCOL_VERSION 加一，再把这里的期望值更新成新的形状。"
        );
    }

    /// `Projects` 的回程形状同样是契约：`pinned` 是这一版新加的字段，旧守护
    /// 进程回的 JSON 里没有它。跟上面两条一样钉在 `PROTOCOL_VERSION` 上——
    /// 光钉一个裸字符串的话，谁把这个变体改了形状、只顺手更新这里的期望值，
    /// 就能一路绿灯地把版本号留在原地，而那正是 2026-08-05 那次事故的形状。
    #[test]
    fn projects_response_carries_both_lists() {
        let r = Response::Projects {
            recent: vec!["/a".into()],
            pinned: vec!["/b".into()],
        };
        let s = serde_json::to_string(&r).unwrap();
        assert_eq!(
            (PROTOCOL_VERSION, s.as_str()),
            (32, r#"{"Projects":{"recent":["/a"],"pinned":["/b"]}}"#),
            "协议的线上形状变了。把 PROTOCOL_VERSION 加一，再把这里的期望值更新成新的形状。"
        );
    }

    /// 上架的每一路都要有名字，而且名字的条数必须跟会话数对得上——
    /// 对不上就会出现「学生看到的第 2 路其实是第 3 个会话」。
    #[test]
    fn staging_carries_one_name_per_session() {
        let req = Request::LiveStart {
            ids: vec![3, 5],
            names: vec!["前端调试".into(), "后端接口".into()],
        };
        let json = serde_json::to_string(&req).unwrap();
        let back: Request = serde_json::from_str(&json).unwrap();
        match back {
            Request::LiveStart { ids, names } => {
                assert_eq!(ids.len(), names.len());
                assert_eq!(names[1], "后端接口");
            }
            other => panic!("解出来的不是 LiveStart：{other:?}"),
        }
    }

    /// `token` 会经手机屏幕/聊天软件转发，绝不能原样出现在任何 `{info:?}`
    /// 里。**`url` 里拼进了 `token`（放在 fragment 里），一旦原样打印就等于
    /// 把 token 也漏了**——两个字段都要断言看不见。
    #[test]
    fn live_info_debug_redacts_the_viewer_token() {
        let info = LiveInfo {
            id: "7f3a2c91".into(),
            token: "student-secret-token".into(),
            url: "http://x/live/7f3a2c91#t=student-secret-token".into(),
            staged: vec![(1, "前端".into())],
            viewers: 2,
            readiness: LiveReadiness::Pending,
            public: LivePublic::Private,
        };
        let s = format!("{info:?}");
        assert!(s.contains("7f3a2c91"), "id 不敏感，该照常打印：{s}");
        assert!(!s.contains("student-secret-token"), "token 泄露了：{s}");
    }

    /// **`Response::Live` 序列化出来的 JSON 里不许出现老师那把推帧/停播用
    /// 的钥匙。** `LiveInfo` 类型上已经没有 `push_secret` 这个字段了，这条
    /// 测试钉住的是这件事本身不会被以后哪次改动悄悄加回来——`push_secret`
    /// 只活在 `LiveState` 内部，取用口是 `pub(crate)` 的，物理上不会被
    /// 序列化进任何一条协议响应。
    #[test]
    fn a_live_response_never_carries_the_push_secret_to_the_wire() {
        let r = Response::Live(LiveInfo {
            id: "7f3a2c91".into(),
            token: "student-secret-token".into(),
            url: "http://x/live/7f3a2c91#t=student-secret-token".into(),
            staged: vec![(1, "前端".into())],
            viewers: 2,
            readiness: LiveReadiness::Ready,
            public: LivePublic::Private,
        });
        let json = serde_json::to_string(&r).unwrap();
        assert!(
            !json.contains("push_secret"),
            "老师那把推帧/停播用的钥匙不该出现在任何一条能发到网页上的答复里：{json}"
        );
    }

    /// `LiveInfo` 的公开状态上线形状，以及旧 JSON（没有这个字段）读成 `Private`。
    #[test]
    fn the_live_public_shape_is_pinned() {
        let shape = |p: &LivePublic| serde_json::to_string(p).unwrap();
        assert_eq!(
            (
                PROTOCOL_VERSION,
                shape(&LivePublic::Private),
                shape(&LivePublic::Listed { title: "课".into() })
            ),
            (
                32,
                r#""Private""#.to_string(),
                r#"{"Listed":{"title":"课"}}"#.to_string()
            )
        );
        assert_eq!(
            shape(&LivePublic::Failed {
                title: "课".into(),
                reason: LiveFailure::Refused(401)
            }),
            r#"{"Failed":{"title":"课","reason":{"Refused":401}}}"#
        );
    }

    /// 留言那两条答复的线上形状。
    #[test]
    fn the_mesh_send_and_peers_answers_are_pinned() {
        let sent = [
            SendOutcome::Delivered,
            SendOutcome::NoSuchSession(vec!["#3 a（b）".into()]),
        ]
        .map(|o| serde_json::to_string(&Response::MeshSent(o)).unwrap());
        let peers = serde_json::to_string(&Response::MeshPeers(vec![PeerView {
            name: "A".into(),
            online: true,
            os: "macos".into(),
            sessions: vec![SessionBrief {
                name: "s".into(),
                state: "闲".into(),
                dir: "/d".into(),
            }],
            tentacles: vec!["cam".into()],
            load: Some(PeerLoad {
                machine: MachineLoad {
                    arch: "aarch64".into(),
                    cores: Some(20),
                    mem_total_mb: Some(100),
                    mem_free_percent: Some(68),
                    load_percent: None,
                    gpu: Some(crate::sys::load::Gpu {
                        name: "g".into(),
                        busy_percent: None,
                    }),
                },
                projects: vec!["/d".into()],
                agents: vec!["claude".into()],
                age_s: Some(4),
            }),
        }]))
        .unwrap();
        assert_eq!(
            (PROTOCOL_VERSION, sent[0].as_str(), sent[1].as_str(), peers.as_str()),
            (
                32,
                r#"{"MeshSent":"Delivered"}"#,
                r##"{"MeshSent":{"NoSuchSession":["#3 a（b）"]}}"##,
                r#"{"MeshPeers":[{"name":"A","online":true,"os":"macos","sessions":[{"name":"s","state":"闲","dir":"/d"}],"tentacles":["cam"],"load":{"machine":{"arch":"aarch64","cores":20,"mem_total_mb":100,"mem_free_percent":68,"load_percent":null,"gpu":{"name":"g","busy_percent":null}},"projects":["/d"],"agents":["claude"],"age_s":4}}]}"#
            ),
            "协议的线上形状变了。把 PROTOCOL_VERSION 加一，再把这里的期望值更新成新的形状。"
        );
    }

    #[test]
    fn the_task_shapes_are_pinned() {
        let view = TaskView {
            id: "a1b2c3".into(),
            sent: true,
            peer: "A/#1".into(),
            session: Some(2),
            state: TaskState::Failed(TaskFail::Refused(TaskRefusal::Full)),
            body: "b".into(),
            result: None,
            created_at: 5,
            overdue: false,
            now: None,
            lost: false,
            auto: None,
        };
        let v = r#"{"id":"a1b2c3","sent":true,"peer":"A/#1","session":2,"state":{"Failed":{"Refused":"Full"}},"body":"b","result":null,"created_at":5,"overdue":false,"now":null,"lost":false,"auto":null}"#;
        let got = [
            Response::TaskSent {
                task: view.clone(),
                reach: TaskReach::Offline,
            },
            Response::Task(view.clone()),
            Response::Tasks {
                tasks: vec![view],
                damaged: None,
            },
        ]
        .map(|r| serde_json::to_string(&r).unwrap());
        assert_eq!(
            (PROTOCOL_VERSION, got),
            (
                32,
                [
                    format!(r#"{{"TaskSent":{{"task":{v},"reach":"Offline"}}}}"#),
                    format!(r#"{{"Task":{v}}}"#),
                    format!(r#"{{"Tasks":{{"tasks":[{v}],"damaged":null}}}}"#),
                ]
            ),
            "协议的线上形状变了。把 PROTOCOL_VERSION 加一，再把这里的期望值更新成新的形状。"
        );
    }

    /// 多电脑现状的线上形状（看板每 5 秒拉一次）。
    #[test]
    fn the_mesh_view_shape_is_pinned() {
        let v = Response::Mesh(MeshView {
            logged_in: true,
            name: "A".into(),
            endpoint: "c-a".into(),
            in_group: true,
            members: vec![MemberView {
                name: "A".into(),
                endpoint: "c-a".into(),
                online: true,
                is_me: true,
            }],
            messages: [(7, 2)].into_iter().collect(),
            invite: Some(InviteView {
                id: 3,
                code: "012345".into(),
                expires_at: 1_800_000_600,
            }),
            invite_note: Some(InviteNote {
                id: 2,
                outcome: InviteOutcome::Joined {
                    name: "公司电脑".into(),
                },
            }),
        });
        assert_eq!(
            (PROTOCOL_VERSION, serde_json::to_string(&v).unwrap().as_str()),
            (
                32,
                r#"{"Mesh":{"logged_in":true,"name":"A","endpoint":"c-a","in_group":true,"members":[{"name":"A","endpoint":"c-a","online":true,"is_me":true}],"messages":{"7":2},"invite":{"id":3,"code":"012345","expires_at":1800000600},"invite_note":{"id":2,"outcome":{"Joined":{"name":"公司电脑"}}}}}"#
            ),
            "协议的线上形状变了。把 PROTOCOL_VERSION 加一，再把这里的期望值更新成新的形状。"
        );
        let (Response::Mesh(back), Response::Mesh(sent)) = (
            serde_json::from_str::<Response>(&serde_json::to_string(&v).unwrap()).unwrap(),
            v,
        ) else {
            unreachable!()
        };
        assert_eq!(back, sent);
    }

    /// 邀请码不进 `Debug`：`MeshJoin` 只报有没有码，`InviteView` 打星号。
    #[test]
    fn invite_codes_never_show_up_in_debug() {
        let r = Request::MeshJoin {
            code: "482913".into(),
            name: "公司电脑".into(),
        };
        let d = format!("{r:?}");
        assert!(!d.contains("482913") && d.contains("公司电脑"), "{d}");
        let v = Response::MeshInvite(InviteView {
            id: 1,
            code: "482913".into(),
            expires_at: 9,
        });
        let d = format!("{v:?}");
        assert!(!d.contains("482913") && d.contains("expires_at: 9"), "{d}");
        assert_eq!(
            serde_json::to_string(&v).unwrap(),
            r#"{"MeshInvite":{"id":1,"code":"482913","expires_at":9}}"#,
            "线上照常带着码"
        );
    }

    /// 留言正文不进 `Debug`：只报长度。
    #[test]
    fn a_mesh_send_request_does_not_print_its_text() {
        let r = Request::MeshSend {
            to: "A/b".into(),
            text: "机密内容".into(),
            from_session: None,
        };
        let d = format!("{r:?}");
        assert!(!d.contains("机密") && d.contains("text_chars: 4"), "{d}");
    }

    #[test]
    fn task_requests_and_views_do_not_print_their_text() {
        let view = TaskView {
            now: None,
            lost: false,
            auto: None,
            id: "a1b2c3".into(),
            sent: true,
            peer: "A/#1".into(),
            session: None,
            state: TaskState::Done,
            body: "机密内容".into(),
            result: Some("机密结果".into()),
            created_at: 0,
            overdue: false,
        };
        for d in [
            format!(
                "{:?}",
                Request::TaskSend {
                    to: "A/b".into(),
                    text: "机密内容".into(),
                    timeout_s: 60,
                    from_session: None,
                }
            ),
            format!(
                "{:?}",
                Request::TaskDone {
                    id: "a1b2c3".into(),
                    text: "机密内容".into(),
                    failed: false,
                    from_session: None,
                }
            ),
            format!("{view:?}"),
        ] {
            assert!(!d.contains("机密") && d.contains("_chars: 4"), "{d}");
        }
    }

    /// 凭证能当一次公开，不许在任何日志里原样出现。
    #[test]
    fn a_live_grant_is_redacted_in_debug() {
        let r = Response::LiveGrant(LiveGrantToken("deadbeef".repeat(8)));
        assert!(!format!("{r:?}").contains("deadbeef"));
        assert_eq!(
            serde_json::to_string(&r).unwrap(),
            format!(r#"{{"LiveGrant":"{}"}}"#, "deadbeef".repeat(8))
        );
    }
}
