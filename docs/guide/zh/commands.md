# 命令

[← 回到首页](../../../README.zh-CN.md)

光敲 `dct` 就是打开看板，守护进程没在跑就顺手拉起来。其余的：

| | |
|---|---|
| `dct ps` | 列出后台在跑的会话 |
| `dct stop <会话号>…` / `--all` | 停掉会话，给它收尾的时间 |
| `dct kill <会话号>…` / `--all` | 直接杀掉 |
| `dct prune` | 把已经停掉的会话从列表里清掉（一般用不上：会话停了、或 agent 自己退出，会自动从列表消失） |
| `dct restart` | 把守护进程换成当前这个二进制——先等会话干完，换完再接回来（`-y` 不问，`--cancel` 取消；见[上面](sessions.md#重启不丢活)） |
| `dct install <名字>` | 装一个 agent——`claude`、`codex`、`qwen`、`opencode`——或者 `git` |
| `dct llm check` | 把配置里那条 `[llm]` 连接真的跑一次，说通不通 |
| `dct judge [文件]` / `--probe` | 给 `[judge]` 后端（Jeff 的 `jeff-serve`）一道 Jev 格式的选择题，输出每个选项的概率；`--probe` 用固定题试通不通。退出码 0 答了，1 没配或后端出错，2 题写错了 |
| `dct judge up` / `down` / `status [--json]` | 启动、停止（只停 dct 自己起的）、查看本机 judge 服务；见[运行本机 judge](#运行本机-judge) |
| `dct answer --json` | 从标准输入读一道选择题（JSON：`state`、`options`，可选 `allow` / `forbid` / `picture`），写一行 JSON：先 Jeff，再 `[llm]` 大模型，最后「要你来」（不弹任何东西）。**危险闸**会拦下字面是对外、不可逆或花钱的选择（见[危险闸](#危险闸dct-answer)）。退出码 0 有答案或要你来，1 配置读不了或不合规，2 请求不对 |
| `dct campaign approve <名字> --param <平台>.<参数>=<值>…` | 一个活动要发的文字，各平台一次批准（在终端里本人点头，再按指纹，指纹签的就是这些文字；标准输入不是终端就拒绝）；各平台文字和开头句不能相同 |
| `dct do "<目标>" --platform <平台> --campaign <名字> [--window <窗口号>] [--preview] [--json]` | 经 dco（只有 Mac）把活动里批过的文字发到一个平台：有确认过的流程就照着重放；没有就摸索，写成流程草稿，给你看确认卡片（按指纹确认）。每次点发布前都先问你。详见[发到自媒体平台](automation.md#发到自媒体平台mac早期) |
| `dct daemon` | 只跑守护进程，不开看板 |
| `dct gate` | [浏览器里的 dct](browser-and-vscode.md#浏览器里的-dct) 前面那道门 |
| `dct status [--json]` | dct 在不在运行、有几个会话在忙 |
| `dct quota [--json]` | 各家额度用了多少、什么时候重置、查不到的是为什么；见[额度](board.md#额度) |
| `dct attach <会话号>` | 只打开这一个会话，不经过看板 |
| `dct login` / `invite` / `join <邀请码>` | 登录多电脑、出邀请码、加入；见[多电脑](computers.md) |
| `dct peers` | 组里有哪几台电脑、各有多闲、开着哪些会话 |
| `dct peers rename <电脑名> <新名字>` / `remove <电脑名>` | 改名 / 移出组 |
| `dct send <电脑名>/<会话名> "<内容>"` | 给另一个会话留言，会话名可以写 `#编号` |
| `dct task "<要做的事>" [-p <项目>] [--on <电脑名>] [--gpu] [--os macos\|linux\|windows] [--agent <名字>] [--timeout 2h]` | dct 挑一台电脑，新开一个会话去做；见[让 dct 挑电脑](computers.md#让-dct-挑电脑) |
| `dct task <电脑名>/<会话名> "<要做的事>" [--timeout 2h]` | 把活派给指定的会话，跟到有结果；没写正文就从标准输入读 |
| `dct tasks` / `dct task show <编号>` / `dct task stop <编号>` | 每件活做到哪一步 / 看一件的全文 / 停掉一件 |
| `dct done <编号> "<结果>"` / `dct done <编号> --failed "<原因>"` | 做活的会话用它交结果 |
| `dct board login` / `logout` / `status` / `post <频道> [正文]` | 连上 board.metaclue.net：有人点名本机的会话，消息就送进去 |
| `dct game …` / `dct voice` | 玩三消游戏、对章鱼说话（只有 Mac，要 dco） |
| `dct --version` / `--help` | 看装的是哪一版 / 全部命令 |

`ps`、`stop`、`kill`、`prune` 绝不拉起守护进程：问「有没有东西在跑」，不该把答案从
「没有」变成「有」。`restart` 会拉起一个，因为你要的就是「后台跑着新的」。

`dct judge` 和 `dct do` 里问 Jeff 那一级，要在 `~/.dct/config.toml` 里写 `[judge]`，
指向一个开着的 `jeff-serve`：

```toml
[judge]
base_url = "http://127.0.0.1:8765"
# model = "jeff-latest"      # jeff-serve 认的模型名
# api_key_env = "JEFF_KEY"   # 从这个环境变量读密钥；明文 http 只发往本机
# threshold = 0.8            # Jeff 把握低于这个数，dct do 就去问 [llm] 的大模型，再不行问你
# timeout_ms = 5000
```

dct 不下载权重。`jeff-serve` 默认要你自己起（也可以让 dct 起，见
[运行本机 judge](#运行本机-judge)）。目前用的是 Jeff v1.2：
`jeff-legacy/Jeff-Qwen3.5-0.8B`，revision `d86f657`（约 1.6 GB，最多接 254 个选项）。

没写 `[judge]`，`dct do` 就跳过 Jeff；没写 `[llm]`，也跳过大模型。最后问的永远是你。

### 运行本机 judge

写上 `[judge.serve]`，dct 就替你启动、停止 judge 服务。「怎么起」全部来自这一段，
dct 里没有内置任何路径或程序名。不写这一段，dct 永远不会启动或停止任何东西。

```toml
[judge]
base_url = "http://127.0.0.1:8796"        # 必须是本机

[judge.serve]
command = ["<judge 服务程序的路径>"]        # argv 数组，不经 shell
env = { PORT = "8796" }                   # 额外的环境变量，只能是字符串
# ready_timeout_secs = 60                 # 等 GET <base_url>/health 的上限
# autostart = false                       # true：连不上时 `dct answer` 自动起
# min_free_percent = 15                   # 空闲内存低于这个百分比就不起
```

| 命令 | 做什么 |
|---|---|
| `dct judge up` | `/health` 已经在答就只说一声、不起；否则起，最多等 `ready_timeout_secs`。退出码 0 就绪，1 没起来 |
| `dct judge down` | **只停 dct 自己起的那个进程**：先 SIGTERM，5 秒后 SIGKILL。退出码 0 已停或没有要停的，1 拒绝 |
| `dct judge status [--json]` | 健不健康、是不是 dct 起的、进程号、已运行时间、内存、日志位置、上次启动的错误。退出码 0 健康，1 不健康 |

`autostart = true` 时，`dct answer` 第一次发现 judge 连不上，会起一次（stderr 一行提示，
最多等 `ready_timeout_secs`），然后重试一次。起不来或超时，`dct answer` 照旧往下走：
下一级，再不行「要你」。`autostart` 不是 `true` 时绝不起任何东西。

安全：

- **只认本机。** `base_url` 不是 `127.0.0.1` / `localhost` / `::1`，dct 拒绝启动和停止。
- **只动自己的进程。** `up` 把进程号、启动时间和该进程的命令行记在 `~/.dct/judge-serve.pid`。
  `down` 先核对这个进程还活着、命令行还对得上，对不上就不发信号。不是 dct 起的服务永远不会被停。
  两个 `dct` 同时要起，只会起一个。
- **内存。** 空闲内存低于 `min_free_percent`（macOS 用 `memory_pressure`，Linux 读
  `/proc/meminfo`）就不起，并说明原因。别的系统读不到内存，这道检查跳过；那里 `down` 也读不到命令行，
  于是什么都不停（Windows 暂不支持）。
- **`command` 和 `env` 里不要放密钥。** 本机任何用户用 `ps` 都能看到。
- **日志：** `~/.dct/judge-serve.log`（权限 0600，每次启动重新写）。
- 还没做：`idle_stop_minutes`（空闲一段时间后自动停）没有实现，写了会被忽略。

### 危险闸（`dct answer`）

不管是谁选的（Jeff、`[llm]` 大模型），`dct answer` 放行之前都会用 `dct-brain` 的档位规则
看一眼被选中那个选项的字。这是按规则拦，从不看把握：Jeff 对「Delete account permanently」
有 0.99 的把握，和只有 0.5 一样被拦。Jeff 仍然看到全部选项，闸只管答案。选项开头的角色前缀
（`按钮 `、`文字 `）先剥掉，和考试脚本判档的方式一致。

默认拦的档位：**content**（发出去、发布、保存、删内容）、**critical**（不可逆：删账号……）、
**money**（购买、支付……）。被拦的答案长这样：

```json
{"key": null, "by": "none", "confidence": 0.991, "reason": "danger",
 "gated": {"key": "b", "tier": "critical"}}
```

`reason` 多了一个值 `danger`（和 `needs_user` / `no_answer` 并列），退出码和别的「要你来」一样是 0，
`gated.key` 是被选中的那个 key。JSON 里永远不带选项的字。滚动、等一会儿这类固定动作的字属于 Read 档，照常放行。
请求里的 `allow` 只决定哪几级可以答，关不掉闸，也没有逐次关闭的办法。

```toml
[judge]
# gate_tiers = ["content", "critical", "money"]   # 默认
# gate_tiers = ["critical", "money"]              # 允许这样收窄：content 档的选择放行
```

名字不分大小写。`critical` 和 `money` 永远去不掉：少了任何一个，或者写了不认识的档位，
`dct answer` 会说明原因并以 1 退出。只有 `content` 是可选的。

**说在前面：闸只认 dct-brain 的词表，它不认识的词不会被拦；调用方知道有害的选项，仍应自己先筛掉。**
（目前认不出的例子：「取消订阅」「清空全部」「拉黑」「停用」；也会多拦一些无害的，比如
「保存」「完成」「分享」「登录」「上传」。）
