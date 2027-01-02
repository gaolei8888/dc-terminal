<div align="center">

# dct

### 分布式智能体集成平台

把 Claude、Codex、千问等编程智能体接进同一个终端，把你的几台电脑连成一组。
智能体在哪台电脑上干活都行，你在一个看板上看着它们。

![Rust 1.80+](https://img.shields.io/badge/rust-1.80%2B-b7410e?style=flat-square)
![macOS · Linux · Windows](https://img.shields.io/badge/macOS%20·%20Linux%20·%20Windows-005f87?style=flat-square)
![version 0.2.26](https://img.shields.io/badge/version-0.2.26-444?style=flat-square)

[English](README.md) · [全部文档](#文档)

</div>

```
dct sessions────────────────────────────────────────────────────────
  ┃ 1 ▾ ai-mania          ~/work            claude×1
▶ ┃    3  idle    rewrite the cra…
    2 ▾ dc-terminal       ~/work/dc         claude×1 codex×1
       1  working fix the login b…
       2  idle    port the picker…

────────────────────────────────────────────────────────────────────
q quit         ai-mania         Enter open  n new  Tab project  ? …
```

## 它能做什么

- **一个入口，很多智能体。** Claude、Codex、Antigravity、OpenCode、Qwen Code、Kimi、GLM、DeepSeek 等，
  没装的帮你装，密钥放在一处。[Agent](docs/guide/zh/agents.md)
- **几台电脑连成一组。** 不同电脑上的智能体可以互相留言；你也能在这台的看板上操作另一台的会话。
  内容在你的电脑上加密，中转服务器读不到。[多电脑](docs/guide/zh/computers.md)
- **不用守着点「允许」。** 每轮对话前自动给项目拍一张隐藏快照，改坏了按 `u` 退回去。
  [撤销](docs/guide/zh/sessions.md#它从来不问这样可以吗)
- **谁在忙、谁在等你，一眼看得出。** 看板和九宫格都写着每个会话的状态。[看板](docs/guide/zh/board.md)
- **关掉终端照样跑。** 重启以后，Claude 这类能续上的接着原来的对话，不能续上的先写好交接。
  [重启不丢活](docs/guide/zh/sessions.md#重启不丢活)
- **人不在电脑前也行。** 同一个 WiFi 下用手机网页看和打字；干完了、出错了，Telegram 告诉你；
  上课时发一条只读链接给全班。[手机和直播](docs/guide/zh/phone-and-live.md)

## 装上它

**macOS · Linux**

```sh
curl -fsSL https://raw.githubusercontent.com/gaolei8888/dc-terminal/main/scripts/install.sh | sh
```

**Windows 10 / 11**，在 PowerShell 里，不用 WSL：

```
irm https://raw.githubusercontent.com/gaolei8888/dc-terminal/main/scripts/install.ps1 | iex
```

装完新开一个终端窗口，进到你的项目文件夹，敲 `dct`。

电脑要有 8 GB 内存，想同时开很多个就要 16 GB，一个智能体大约占 320 MB。
系统版本要求、连不上 GitHub 时怎么装、从源码编译，都在[安装](docs/guide/zh/install.md)里。

## 头五分钟

1. 敲 `dct`，按 `p` 选一个项目，再选一个智能体。没装的，dct 会帮你装。
2. 告诉它你要做什么。
3. 按 `F2` 回到看板，按 `n` 再开一个。
4. 不满意，在看板上选中那个会话，按 `u` 退回上一轮之前。
5. 按 `q` 离开。会话接着跑，下次敲 `dct` 就回来了。

| 看板上 | |
|---|---|
| `Enter` / `F2` | 进会话 / 回看板 |
| `n` / `N` | 新建会话 / 新建时自己选智能体 |
| `p` | 换一个项目开工 |
| `1`…`9` | 直达最近用过的九个项目 |
| `g` | 九宫格，所有会话一屏看 |
| `u` / `d` | 撤销上一轮 / 看改了哪些文件 |
| `?` | 全部按键 |

## 连上你的其他电脑

```sh
dct login                       # 第一台电脑：用 DC 账号登录
dct invite                      # 第一台电脑：出一个 6 位邀请码
dct join 482913                 # 新电脑：用这个码加入
dct peers                       # 看组里有哪几台、各开着什么会话
dct send Mac/#3 "跑一下测试"      # 给 Mac 上的 3 号会话留言
dct task "修好登录页" -p my-app   # 让 dct 挑一台电脑去做
dct tasks                       # 每件活在哪台、做到哪一步
```

先在每台电脑的 dct 里按 `c`，用同一个 DC 账号配对。

想在一台电脑上操作另一台，要在**被操作的那台**上打开开关：按 `l`，选「允许我的其他电脑远程操作」。
它默认是关的，别的电脑也替它开不了。

`dct task` 会挑一台有这个项目、又空着的电脑，新开一个会话去做，做完或者要你回答时告诉你。
[它怎么挑](docs/guide/zh/computers.md#让-dct-挑电脑)

## 新东西

- `dct task "<要做的事>" -p <项目>`：dct 挑一台电脑，开个会话去做，跟到有结果。
- `dct peers` 会写出每台电脑有多闲：几核、空闲内存、负载、显卡。两边都要是新版本（0.2.26 之后）。
- **额度一行看到**：看板顶上写着 Claude、Codex 等各家用了多少、几点重置，快用完时提醒你。
  [额度](docs/guide/zh/board.md#额度)
- 给组里的电脑改名：`dct peers rename <电脑名> <新名字>`。
- 数字键 `1`…`9` 直达最近用过的项目，不再按字母顺序。
- **能用 Google Antigravity 了**，状态、派活、额度都支持。
- **agent 干活时翻历史不再卡**，往上翻也不会再把正忙的 Codex 认成空闲。
- Codex 重启后会接回那个文件夹里最近的一段对话。
- [VS Code 插件](vscode/README.md)：在编辑器里看看板、开会话。
- `dct attach <会话号>` 只打开一个会话，不经过看板。
- Linux ARM64 安装包，从下一版开始提供。

## 用之前要知道

- **智能体的权限是全自动答应的。** 项目文件夹里的改动能撤销，**文件夹外面的撤不回来**。
- 同一个项目里同时开两个智能体，它们会抢同一批文件。不同项目没事。
- Kimi、GLM、DeepSeek、Qwen API 的地址是照官方文档填的，还没有用真账号完整试过。

其余的在[会踩到的坑](docs/guide/zh/pitfalls.md)里。

## 文档

| | |
|---|---|
| [安装](docs/guide/zh/install.md) | 电脑要求、镜像、编译 |
| [看板](docs/guide/zh/board.md) | 按键、选项目、九宫格 |
| [会话](docs/guide/zh/sessions.md) | 撤销、重启、常驻会话、自动起名 |
| [Agent 和配色](docs/guide/zh/agents.md) | 每一家怎么配、加自己的 |
| [多电脑](docs/guide/zh/computers.md) | 加入、留言、远程操作、自己部署中转 |
| [手机、Telegram 和直播](docs/guide/zh/phone-and-live.md) | |
| [浏览器和 VS Code](docs/guide/zh/browser-and-vscode.md) | |
| [玩游戏和发内容](docs/guide/zh/automation.md) | 只有 Mac，早期 |
| [全部命令](docs/guide/zh/commands.md) | |
| [会踩到的坑](docs/guide/zh/pitfalls.md) | 也有写代码的规矩 |

改这个仓库的代码，先读 [`docs/HANDOFF.md`](docs/HANDOFF.md)；设计记录在
[`docs/superpowers/specs/`](docs/superpowers/specs/)。

## 许可

[MIT](LICENSE)
