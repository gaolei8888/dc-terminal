# 会踩到的坑

[← 回到首页](../../../README.zh-CN.md)

**最要紧的一条：那四家的端点地址是照公开文档抄的，从来没拿真账号试过。** 密钥有可能验证
通过、会话照样起不来。在有人拿真凭据跑通之前，Kimi、GLM、DeepSeek、Qwen API 这四个就当
没验证过。

**DC 在看板上没有状态，也没有「继续」。** 它跑的是 Qwen Code，而那个 TUI 的屏幕特征和
恢复参数都还没人实测过——没实测就不填是这个仓库的规矩，所以 DC 那一格状态永远显示
「—」，会话关掉再开也是全新的一个（界面会明说是重开的）。地址本身是通的，钥匙也拿得
到，缺的只是这两样便利；实测一次就能同时补上。

**权限是全自动接受的，所以 agent 有可能写到项目目录外面去。** 那部分改动不在快照范围内，
撤销撤不回来。

同一个项目里开两个 agent，它们会抢同一批文件。跨项目就没事。

`opencode` 和 `qwen` 在列表里，但这两个一次都没真跑过，所以没给它们配屏幕匹配，
会话状态一直是 `—`。

给会话起名字要靠 `~/.dct/config.toml` 里配好的 `[llm]`，多数人根本没配——这是正常状态，
不是毛病。没配、或者模型答得慢到超时、或者答非所问，起名这件事会自己安静地退下去：
名字退回你说的第一句话，截短了用。全程不报错、不打断会话。

号码只发给最近用过的九个项目，其余的没有号码，用 `Tab` 翻过去。

<details>
<summary>鼠标、复制，以及粘贴图片</summary>

<br>

在会话里 `dct` 会接管鼠标，让滚轮总能翻东西。Claude Code 自己要鼠标（它用鼠标滚它那一屏），
滚轮就交给它；codex 和普通命令行里，滚轮翻的是整页历史，跟 `PageUp`/`PageDown` 一样，`End`
回到底部。只有不用鼠标的全屏程序（`less`、`vim`）不接管：终端照常把滚轮变成上下方向键给它们。

屏幕一行内完整显示的 `http://`、`https://` 地址会标为终端超链接，使用终端自己的
打开链接手势（通常是 Cmd+点击或 Ctrl+点击）。agent 占用鼠标时先按 `F4`。
支持 OSC 8 的浏览器终端也能使用。目前的文字快照无法还原藏在标签后的地址或跨行网址。

在会话里想复制，按 `F4` 进复制模式：鼠标临时还给终端，底栏会写着现在是这个
状态，复制完再按一次 `F4` 回去。也可以用终端自己的修饰键（iTerm2 是按住 Option），不用退出
会话。`dct` 自己没有复制功能——复制用的是你终端本来那一套。

粘贴图片是反过来的一件事，而且得有自己的键：`F5`。终端这根管子只过字节，图片过不去——
你按终端自己的粘贴键，它去读剪贴板，发现里面是图不是字，于是**一个字节都不发**。dct 连
「你按过粘贴」都不知道，所以这个键不可能是 `Ctrl+V`。`F5` 是让 dct 自己去读剪贴板：
把图片存成临时目录里的一个文件，然后把**那条路径**当成你敲进去的字送给 agent。截图
（Win+Shift+S、Cmd+Ctrl+Shift+4）能用，在资源管理器/访达里拷一个图片文件也能用——后者直接
送它原来的位置，不再复制一份。剪贴板里是文字、或者是空的？底栏说一句，什么都不发。
目前只有 Windows 和 macOS 支持。

</details>

界面有中文和英文两种。按 `l` 切，也可以用 `DCT_LANG=en` 临时压过一次；不设就跟着系统 locale 走。

---

<details>
<summary><b>方向</b> —— 还没写的那些</summary>

<br>

放在这儿是为了说清楚上面那些东西是冲着什么去的。

真正想要的不是「在任何地方看终端」，而是**人不在，开发照样往前走**。你只管三件事：
提目标、拍板、验收。中间的理解、写、测、修，不该需要你盯着。

- **agent 主动找你，而不是停在那儿等。** 一个 `ask_human` 工具，agent 一调就阻塞，
  问题送到手机上，你的回答作为工具返回值送回去，它接着干。
- **国内能用的手机通道。** [Telegram 已经做完了](phone-and-live.md#telegram-会告诉你干完了)，但国内连不上，
  短信在监管上做不成客户端，所以要走一个自己的中转服务（端到端加密，只服务
  dc_classroom 上注册的用户），手机网页当客户端。这部分还没做完，见
  `docs/superpowers/specs/2026-08-23-dc-terminal-srv-design.md`。
- **只有一套消息格式。** 出站永远是一句话加编号带标签的选项，入站永远是自由文本。
  这套约束来自语音场景：问题要能被念出来，回答是「就第二个吧」而不是 `2`。
- **任务取代会话成为主角。** 你说「修复移动端登录后白屏」，而不是先选 PTY、选 agent、选目录。
- **`dc_llm` 常驻干便宜的活**：判断状态、压缩上下文、归类你的回复、把技术细节写成手机上
  能读的决策卡片。贵的前沿模型只在真正写代码的时候才叫。
- **跑完测试才算完成。** 自动识别技术栈和测试命令，自动跑，失败了让 agent 在限定轮次内
  自己修，通过了才推给你验收。

</details>

<details>
<summary><b>给改代码的人</b></summary>

<br>

两个进程，走 `~/.dct/daemon.sock`（只有属主能访问）收发按行分隔的 JSON。

```
src/ui/mod.rs      事件循环、终端生命周期、按键与渲染的分发
src/ui/view.rs     View 枚举和它的纯函数
src/ui/app.rs      循环的状态，收在一个结构里
src/ui/board.rs    会话列表
src/ui/grid.rs     九宫格：布局数学、裁剪、渲染
src/ui/attach.rs   单个会话，整屏
src/ui/pick.rs     选 agent、选项目
src/ui/secret.rs   密钥相关的几个页面
src/ui/widgets.rs  补空格、截断、状态配色
src/theme.rs       终端背景是深是浅，以及据此选出的弱化文字样式
src/settings.rs    语言、看板画法、配色，存盘
src/client.rs      单条连接，5 秒读超时，一出错就重连
src/daemon.rs      请求分发，一个连接一个线程
src/session.rs     会话生命周期，200ms 一次 tick 从屏幕上读状态
src/pty.rs         PTY 加一个 vt100 屏幕缓冲
src/profile.rs     profile 结构、内置清单、磁盘加载、可用性判定
src/secrets.rs     ~/.dct/secrets.toml
src/verify.rs      密钥探测
src/git.rs         隐藏快照
src/projects.rs    最近项目、上次用的 agent
src/last_sessions.rs  上次开着哪些会话，好让重启后的守护进程问要不要接回来
src/journal.rs     每个会话怎么起来的、又是怎么没的（被叫停，还是自己消失）
src/proto.rs       线上契约
src/config.rs      ~/.dct/config.toml；[llm] 不写就是关着
src/llm/           [llm] 那条连接：走 CLI 还是 HTTP，哪份凭据能发到哪儿
src/judge/         dct judge：用 HTTP 给 jeff-serve 发 Jev 选择题；把握由 dct 自己重算
src/campaign.rs    dct campaign approve：各平台的文字一次批准
src/explore_cli*   dct do：选窗口、重放或摸索、草稿、卡片、退出码、--json
src/explore_model.rs  dct do 里「大模型」那一级：从清单里挑一个 key，或者改 dcv 不收的草稿
src/learn.rs       草稿以 import:agent 写进 dcv、确认卡片、指纹绑在正文上
src/runtime.rs     dct 自带的 Node 和 git，放在 ~/.dct/runtime
src/pair*.rs       DC 配对：状态机、它的 HTTP、把结果写下来
src/channel/       手机通道；目前只有 Telegram。不认识会话
src/bridge.rs      会话 <-> 通道：谁是主人、哪条回复该进哪个会话
src/live.rs        把上架的画面推给中转（DCT_RELAY）
src/gate.rs        dct gate，浏览器版前面验钥匙的那道门
src/web/           局域网手机端：一个极小的 HTTP 服务和那一页网页
src/link.rs        主动出网连中转、长轮询（还没接上开关，见下）
src/sys/           Unix 和 Windows 不一样的地方全在这儿
crates/dct-dco/    dco 客户端（unix socket 上的 MCP），dct game 和 dct do 共用
crates/dct-explore/  手、平台表、停下的规矩、选项、Jeff → 大模型 → 你、摸索、轨迹和训练题、草稿、重放
crates/dct-link/   守护进程和中转共用的信封，不含 Request/Response
crates/dct-page/   仅有的两页网页：手机端那一页，和直播观众那一页
crates/dct-srv/    中转服务。默认只挂 /live/* 和公开列表页 /（--with-link 才加上没有鉴权的配对路由，只给本机开发用；
                   --publish-keys 才开放公开直播）。
                   第一期没有鉴权也没有加密，只许绑本机地址
```

动代码之前有三个决定值得先知道。

**可用性判定放在守护进程里算，不放界面。** 因为守护进程的 `PATH` 才是子进程真正会拿到的
那个。在别处问这个问题，你可能兴高采烈地报「可用」，然后一开就失败。

**`create()` 期间不持有任何锁。** 开会话要起 PTY、还要 shell 出去跑 git，握着共享锁干这些，
别的客户端就全在等你。`src/session.rs` 里有长注释，还有一个测试专门量这件事。

**协议上传的字符串已经是用户那门语言了。** `ProfileEntry.label` 是 `String`，
不是 `LocalizedText`。用户可见的文案在哪儿组句，答案只有一个地方，就是守护进程。

### 这儿的规矩

注释解释为什么，不解释是什么。这个仓库的注释密度是刻意的，也确实救过我们不止一次，照着写。

用户看得见的每一句话，都是写给从没编过程的人的。不用黑话，不给栈追踪，不露操作系统的原始
报错。一句没说清下一步该干嘛的错误提示，不算写完。

屏幕上不写按不动的键，按得动的键也不许不写。

不用 emoji 当图标。

按键分支里永远不要 `continue`。它会跳过循环末尾，而那儿正是清理陈旧状态消息的地方。
这个坑我们已经踩过一次：`e0ba1ec`，一句再普通不过的「已切到 X」，把屏幕上唯一告诉用户
怎么退出的那行给盖掉了。

</details>
