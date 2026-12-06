# dct 的 VS Code 插件

把 [dct](../README.zh-CN.md) 的看板和会话放进 VS Code：右侧边栏看会话，点一个就在底部开一个终端标签，里面跑
`dct attach <会话号>`——跟在终端里用 dct 一模一样（F2–F6 都在）。插件**不另起一套**：会话照旧由本机的 dct 守护进程养着，
关掉终端标签、关掉 VS Code 都不会停。

*English, short:* a VS Code extension that shows the dct board in the secondary side bar and opens each
local session in a terminal tab running `dct attach <id>`. Local sessions only, macOS first (Linux best
effort), no Windows.

## 装

需要 VS Code 1.95 以上，本机已经装了 dct（`~/.local/bin/dct`、`~/.cargo/bin/dct` 或 `PATH` 里有）。

```bash
cd vscode
npm ci
npm run package                      # 出 dct-<版本>.vsix，版本号跟仓库 Cargo.toml 走
code --install-extension dct-0.2.24.vsix
```

装完右侧边栏（`Cmd+Option+B`）多一个 dct 看板，左边照旧是文件树；想放回左边就把图标拖过去。守护进程没开时，看板里有一行「点这里启动它」——**只有你点了才会启动**，插件不会自己起。
守护进程版本和插件不一致时，另一行会问你要不要重启（重启会杀掉所有会话，所以也要你点）。

## 能干什么

- **看板**：默认只列当前打开的项目（项目目录在工作区文件夹里）的会话，一秒刷新一次；标题栏的漏斗按钮切到「全部项目」再切回来
  （设置项 `dct.boardScope`）。没打开文件夹的窗口总是列全部。agent 在等你回答时弹通知，点通知直接打开那个会话。
- **状态栏**：左下角常驻「dct」，点它打开右侧的会话列表（右侧边栏关着时也点得到；命令面板「dct: Show Session List」同效）。
  有会话在等你回答时变成「? N 个在等你」（不分项目），点它打开那个会话，不止一个就先挑。
- **会话**：点一行（或行上的图标）在**底部面板**开一个终端标签跑 `dct attach <会话号>`；同一个会话再点就切过去，不开第二个。
  标签里就是 dct 自己：**F2 关掉这个标签**（会话不停），F4 复制模式、F5 粘图、F6 配色照旧；F3/F8 不换会话（一个标签一个会话，
  换会话在列表里点）。守护进程重启后旧标签自己退出，重新点开即可。想跟代码并排，把终端拖到编辑区。
- **新建会话**：看板标题栏的「+」：选项目 → 选 agent。
- **右键一行**：停止、回滚到检查点（Undo）、看改动（点文件打开）、结束（会二次确认）。
- **点路径**：VS Code 终端自带——会话里的 `src/main.rs:42`、绝对路径按 Cmd（macOS）/ Ctrl 点击就打开。

## 留言

- 命令面板「dct: Message a Session」，或看板上右键一个会话 →「dct: Message a Session」（目标直接定好）。
- 目标：本机会话写成 `电脑名/#编号`；组里别的电脑上的会话只能写成 `电脑名/会话名`（`dct peers` 不给会话号）。
  名字重了，dct 会列出候选让你再选一次，按 `#编号` 重发。
- 本机目标发之前会核对 dct 有没有重启过：重启过就不发，提示你重新选（会话号可能已经换人）。
- 要先在终端里跑过一次 `dct login`；没登录时插件直接这样提示你，不往下问。
- 送到 / 排上队 / 不在线 / 没找到……都显示成一句话。

## dco / dcv

命令面板里搜 `dco:`、`dcv:`、`dct:`。**每条命令开一个新的终端**（标题就是命令名），不复用：往一个正停在提问上的终端里塞字会答错问题。
参数在输入框里收，进命令行前按 shell 规则转义；输入框不收换行。中途要确认的，在那个终端里自己答。

| 命令面板 | 跑什么 |
| --- | --- |
| dct: Publish to Platform (dct do) | `dct do "<目标>" --platform <平台> --campaign <活动名> [--preview]` |
| dct: Play Match-3 (dct game play) | `dct game play [--steps N] [--dry-run]` |
| dco: Status | `dco status` |
| dco: Demo | `dco demo list / start / stop / delete <编号>` |
| dcv: Drafts Waiting for You | `dcv drafts` |
| dcv: Search Memory | `dcv search <词>` |
| dcv: Show Entry | `dcv show <库:名字>` |
| dcv: Status | `dcv status` |
| dcv: Approve Draft | 见下 |

**批准草稿**：从 `dcv drafts` 的列表里选一条（认不出就手填 `库:名字`）→ 插件跑 `dcv show <库:名字> --json`，正文在一个只读标签里打开 →
点「批准这一版」→ 新终端里跑 `dcv approve <库:名字> --sha <这一版的哈希>`（引用了工作流的再加 `--workflow-sha`）。
中途草稿被改过，dcv 会拒绝，所以批的一定是你刚看到的那一版。`dcv approve` 自己要问的，在那个终端里答。

`dco` / `dcv` 依次在 `~/.local/bin`、`~/.cargo/bin`、`PATH` 里找；找不到就提示「没找到 dco，先装」，什么都不跑。

## 键怎么分

会话标签是 VS Code 的集成终端，按它的规矩：带 Cmd 的键归 VS Code，其余（Ctrl 组合、Esc、方向键）进 dct / agent。
F2、F3、F4、F5、F6、F8 在 dct 会话标签里由插件原样转给 dct（`workbench.action.terminal.sendSequence`），
不让 VS Code 抢走（比如 F5 默认是「开始调试」）；别的终端标签里这几个键照旧归 VS Code。

## 粘贴

- **粘贴文字**：VS Code 终端的 Cmd+V，跟在终端里一样。
- **粘贴图片**：按 **F5**（dct 自己读剪贴板里的图）。VS Code 终端的 Cmd+V 只贴文字。

## 设置

`dct.path`：dct 可执行文件的路径。留空就依次找 `~/.local/bin/dct`、`~/.cargo/bin/dct`、`PATH`。
它是**机器级设置，只读用户设置**：工作区设置里写了也不生效（防止打开别人的仓库时被指到一个恶意可执行文件）。
命令面板里的「dct: Open dct.path Setting」会直接打开它。

`dct.boardScope`：`project`（默认，只列当前项目的会话）或 `all`。看板标题栏的漏斗按钮就是切它。

## 还没做的

- 组里**别的电脑的会话**（终端版的 Router 要在插件里重做一遍）。
- **Windows**（守护进程用带路径的 AF_UNIX socket，Node 的 `net` 在 Windows 上连不了）；Windows 上侧栏只显示一行说明。
- 设置页、配对、手机、直播、Telegram。
- Remote-SSH / WSL / 开发容器：插件是 `ui` 类型，只管本机。

## 已知局限

- 看改动的文件行不一定自动展开；展不开时手动点一下三角。
- 同一个会话同时在 dct 终端和 VS Code 里开着：一个会话只有一个尺寸，**谁在打字按谁的**——在哪边一打字，agent 就按那边的窗口重排一次；
  只看不打字的那一边可能铺不满或被截掉。只差宽度、高度相同时认不出来（快照里没有列数）。

## 验收清单

**已验证：一部分。** 2026-12-06 用户在 VS Code 1.149 里试过第 3 步（点会话在底部终端打开），其余各步还只有单元测试和类型检查覆盖。
走完后在这里写一行：日期 + VS Code 版本 + dct 版本 + 哪几步有问题。

准备：装上 `.vsix`，本机守护进程开着，用 dct 开一个 claude 会话。

1. **启动**：先把守护进程关掉（`dct restart` 会重启它；要关停就结束 `dct daemon` 进程）→ 看板出现「点这里启动它」→ 点 → 一两秒后会话出现；关掉再打开 VS Code，守护进程还活着。
2. **版本不一致**：用旧版守护进程 → 看板行 → 点 → 弹确认 → 终端里跑 `dct restart` → 约 2 秒内看板重连。
3. **打开会话**：点看板里的会话 → 底部出现终端标签（名字是「会话名 #号」），标题写「F2 关闭」；再点同一行切到这个标签，不开第二个。
4. **打字**：字、回车、方向键、Ctrl+C、Esc 都到 agent。**回车后**回滚（Undo）有检查点，看板显示「干活中」。
5. **F 键**：F4 复制模式、F5 粘图、F6 配色都起作用；F3 只出一句提示不换会话；F2 关掉标签，会话还在看板上；F5 没有开始调试。
6. **改大小**：拖面板、把终端拖到编辑区，agent 按新宽高重排。
7. **键分配**：Cmd+P 开 Quick Open；Ctrl+C 仍然打断 agent。
8. **点路径**：让 agent 打印 `src/main.rs:42`，Cmd+单击跳到第 42 行。
9. **新建**：看板「+」→ 项目列表 → agent 列表（没就绪的灰着并说明原因）→ 底部开出新会话的标签、看板出现新行。
10. **右键**：agent 行有停止/回滚/看改动/结束；shell 行只有停止/结束；结束弹模态确认；没有检查点时回滚提示「还没有检查点…」。
11. **看改动**：出现文件子行（`+a −r`），点一个打开文件；折叠再展开，守护进程日志里没有第二次 Diff。
12. **等你回答**：让 agent 停在需要你选择的地方 → 弹通知、状态栏出现「? 1 个在等你」→ 点任一个打开该会话。
13. **会话结束**：`dct stop <id>` 或让 agent 退出 → 标签里 dct 显示结束，F2 关掉。
14. **重启守护进程**：开着标签时跑 `dct restart` → 旧标签自己退出，看板刷新；重新点开连的是新会话。
15. **旧行**：看板右键菜单开着时 `dct restart`，等 1 秒再点「停止」→ 出现「守护进程重启过」提示，什么都没发。
16. **本机留言**：命令面板「dct: Message a Session」→ 选本机一个会话 → 写一句 → 提示「已送到 …/#编号」，那个会话里出现这句话。
17. **组里留言**（有第二台在线时）：目标列表里有那台电脑的会话；重名时出现候选，选一个后送到。
18. **dct do 试跑**：「dct: Publish to Platform」→ 选「只试跑」→ 新终端标题「dct do」，命令行末尾带 `--preview`；目标里带单引号也原样到 dct。
19. **批准草稿**：「dcv: Approve Draft」→ 选一条 → 正文在只读标签里打开 → 点「批准这一版」→ 新终端里的命令带 `--sha sha256:…`。
20. **找不到 dco**：把 `~/.local/bin/dco` 暂时改名 → 「dco: Status」→ 提示「没找到 dco，先装」，没有开终端。
