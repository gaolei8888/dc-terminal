# dct 的 VS Code 插件

把 [dct](../README.zh-CN.md) 的看板和会话放进 VS Code：侧栏看所有会话，点一个就在编辑器标签里打开，
像在 dct 终端里一样打字、粘贴、回滚。插件**不另起一套**：它跟本机的 dct 守护进程说话，会话照旧由守护进程养着，
关掉 VS Code 不会停。

*English, short:* a VS Code extension that shows the dct board in the side bar and opens each local
session in an editor tab (xterm.js). It talks to the same daemon the terminal UI uses. Phase 1: this
machine's sessions only, macOS first (Linux best effort), no Windows.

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
- **状态栏**：有会话在等你回答时，左下角出现「? N 个在等你」（不分项目）；点它打开那个会话，不止一个就先挑。
- **会话页**：点一行（或行上的图标）在编辑器标签里打开；跟随编辑器字体，随标签大小改终端大小。
  滚轮滚的是 dct 自己的历史；agent 开了鼠标模式（vim、htop）时滚轮交给它。
- **新建会话**：看板标题栏的「+」：选项目 → 选 agent。
- **右键一行**：停止、回滚到检查点（Undo）、看改动（点文件打开）、结束（会二次确认）。
- **点路径**：会话里出现的 `src/main.rs:42`、绝对路径、`~/` 路径、图片路径，按住 **Cmd（macOS）/ Ctrl（其他系统）点击**就打开
  （有行号就跳到那一行），同 VS Code 集成终端；普通点击只做选择。想恢复一点就开，把 `dct.openPathOn` 设成 `click`。
  相对路径按该会话的项目目录算。
- **回车**：跟 TUI 一样，回车会让守护进程拍「撤销」检查点并把状态翻成「干活中」。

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

终端里 agent 要用大量 Ctrl 组合键，所以：

| 平台 | 归 VS Code | 归 agent（会话） |
|---|---|---|
| macOS | 带 Cmd 的键（Cmd+P、Cmd+Shift+P、Cmd+W、Cmd+C/V 等） | 带 Ctrl 的键（Ctrl+C 就是打断 agent）和其余所有键 |
| Linux | Ctrl+Shift+ 开头的键 | 其余所有键，包括单独的 Ctrl+ |

复制：选中后 Cmd+C（Linux：Ctrl+Shift+C）。没选中时什么都不发，**不会**变成 Ctrl+C。

## 粘贴和拖拽

- **粘贴文字**：整段一次送进去，原样，不会逐行回车。
- **粘贴图片**（截图、浏览器里「复制图片」）：存成 `<系统临时目录>/dct-pastes/vscode-<进程号>-<序号>.png`，
  权限 0600（目录 0700），然后把这个路径打进会话输入框，agent 自己去读。不覆盖已有文件。
- **拖文件**：从 Finder 或 VS Code 资源管理器拖到会话页上，**要按住 Shift**（VS Code 对 webview 的约定，
  不按 Shift 编辑器区会自己接走）。放下后路径打进输入框；路径里含换行等控制字符的会被拒绝并提示。

## 设置

两项。`dct.path`：dct 可执行文件的路径。留空就依次找 `~/.local/bin/dct`、`~/.cargo/bin/dct`、`PATH`。
它是**机器级设置，只读用户设置**：工作区设置里写了也不生效（防止打开别人的仓库时被指到一个恶意可执行文件）。
命令面板里的「dct: Open dct.path Setting」会直接打开它。

`dct.openPathOn`：`cmdClick`（默认）或 `click`，决定点会话页里的路径要不要按 Cmd/Ctrl。改了立即对已打开的会话页生效。

## 还没做的

- 组里**别的电脑的会话**（终端版的 Router 要在插件里重做一遍）。
- **Windows**（守护进程用带路径的 AF_UNIX socket，Node 的 `net` 在 Windows 上连不了）；Windows 上侧栏只显示一行说明。
- 设置页、配对、手机、直播、Telegram。
- Remote-SSH / WSL / 开发容器：插件是 `ui` 类型，只管本机。

## 已知局限

- 路径折行后被拆在两行里的，不会被认成一条链接（守护进程送来的屏幕没有折行标记）。
- 只认固定的一批扩展名；没见过的扩展名要写成 `./foo.xyz` 才认。`/help` 这类斜杠命令不当路径。
- Linux 没实机测过：单独的 Ctrl+C / Ctrl+V 在 webview 里可能同时触发复制/粘贴事件，Ctrl+Shift+C/V 可能被 VS Code 自己的绑定抢走。
- 看改动的文件行不一定自动展开；展不开时手动点一下三角。
- 粘贴的图片一律存成 `.png`，不管剪贴板里是什么格式。
- 结束提示条出现后终端会少一行；两个界面（TUI 和 VS Code）同时看同一个会话会抢尺寸。
- 守护进程重启后，插件会关掉所有会话页（旧 id 可能属于新会话），重新点开即可。
- 滚轮的灵敏度阈值是估的，没在真 webview 里调过。

## 验收清单

**已验证：尚未。** 以下每一步都只有单元测试和类型检查覆盖，**还没有人在真的 VS Code 里走过**。
走完后在这里写一行：日期 + VS Code 版本 + dct 版本 + 哪几步有问题。

准备：装上 `.vsix`，本机守护进程开着，用 dct 开一个 claude 会话。

1. **启动**：先把守护进程关掉（`dct restart` 会重启它；要关停就结束 `dct daemon` 进程）→ 看板出现「点这里启动它」→ 点 → 一两秒后会话出现；关掉再打开 VS Code，守护进程还活着。
2. **版本不一致**：用旧版守护进程 → 看板行 → 点 → 弹确认 → 终端里跑 `dct restart` → 约 2 秒内看板重连。
3. **打开会话**：点看板里的会话 → 标签名是会话名，有颜色、光标位置对；字体跟 `editor.fontFamily` 一致；webview 开发者工具里没有 CSP 报错。
4. **打字**：字、回车、方向键、Ctrl+C、Esc 都到 agent。**回车后**回滚（Undo）有检查点，看板显示「干活中」。
5. **改大小**：拖编辑器、分栏，agent 按新宽高重排，底行不重叠。
6. **滚轮**：在长 Claude Code 记录里用滚轮和触控板滚——滚的是 dct 的历史；一格慢滚有反应、触控板甩一下不会飞出去；在 `vim`（`set mouse=a`）或 `htop` 里滚轮归它们。
7. **隐藏/显示**：把会话标签盖到后面再切回来，画面回来；没有任何标签可见时不发 `Screen` 请求。
8. **复制**：鼠标选一段，Cmd+C，到别处粘贴能收到；没选中时 Cmd+C 什么都不发。
9. **粘文字**：贴 50 行以上，一次到齐、顺序对；留意 agent 是不是在第一个换行就提交了。
10. **粘图**：Cmd+Ctrl+Shift+4 截图到剪贴板，Cmd+V → 输入框出现 `…/dct-pastes/vscode-<pid>-0.png `，`ls -l` 看是 `-rw-------`；浏览器里「复制图片」再 Cmd+V 也是路径，不是 HTML。
11. **拖文件**：按住 **Shift** 把 Finder 或资源管理器里的文件拖上来，路径出现。
12. **键分配**：Cmd+P 开 Quick Open；Ctrl+C 仍然打断 agent。
13. **点路径**：让 agent 打印 `src/main.rs:42` 和一个 `.png` 路径，**Cmd/Ctrl+单击**（普通单击不该打开；设成 `click` 后单击才打开）——代码跳到第 42 行，图片在预览里打开；中文后面跟路径的那一行，下划线正好落在路径上；`/help` 之类不该有下划线。
14. **新建**：看板「+」→ 项目列表（置顶的在前）→ agent 列表（没就绪的灰着并说明原因）→ 新会话页打开、看板出现新行。
15. **右键**：agent 行有停止/回滚/看改动/结束；shell 行只有停止/结束；结束弹模态确认；没有检查点时回滚提示「还没有检查点…」。
16. **看改动**：出现文件子行（`+a −r`），点一个打开文件；折叠再展开，守护进程日志里没有第二次 Diff。
17. **等你回答**：让 agent 停在需要你选择的地方 → 弹通知 → 点通知打开该会话。
18. **会话结束**：`dct stop <id>` 或让 agent 退出 → 标签里出现「会话已结束」条，没有报错框，打字没反应。
19. **重启守护进程**：开着标签时跑 `dct restart` → 所有标签立刻关闭，出现提示，看板刷新，之前打的字不会落进新守护进程的任何会话。
20. **旧行**：看板右键菜单开着时 `dct restart`，等 1 秒再点「停止」→ 出现「守护进程重启过」提示，什么都没发。
21. **本机留言**：命令面板「dct: Message a Session」→ 选本机一个会话 → 写一句 → 提示「已送到 …/#编号」，那个会话里出现这句话。
22. **组里留言**（有第二台在线时）：目标列表里有那台电脑的会话；重名时出现候选，选一个后送到。
23. **dct do 试跑**：「dct: Publish to Platform」→ 选「只试跑」→ 新终端标题「dct do」，命令行末尾带 `--preview`；目标里带单引号也原样到 dct。
24. **批准草稿**：「dcv: Approve Draft」→ 选一条 → 正文在只读标签里打开 → 点「批准这一版」→ 新终端里的命令带 `--sha sha256:…`。
25. **找不到 dco**：把 `~/.local/bin/dco` 暂时改名 → 「dco: Status」→ 提示「没找到 dco，先装」，没有开终端。
