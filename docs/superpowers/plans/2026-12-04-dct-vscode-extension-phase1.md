# dct VS Code 插件（第一步）Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 一个本机装的 VS Code 插件，让用户在 VS Code 里看 dct 看板、进会话打字、复制粘贴（含贴图）、点路径开文件、在「等你回答」时收到提示——不再需要终端版看板。

**Architecture:** `dc-terminal/vscode/` 下一个 TypeScript 插件，直接说守护进程 `~/.dct/daemon.sock` 上的 JSON 行协议（协议 28，不改守护进程）。侧栏 TreeView 当看板（每秒 `List`），每个会话一个 WebviewPanel，里面 xterm.js 画 `Screen` 回来的带样式片段（~60ms 轮询），按键由 xterm.js `onData` 产生字节走 `Input`。

**Tech Stack:** TypeScript 5、Node 内置 `net`、VS Code API ^1.95、`@xterm/xterm` 5.5.0、esbuild、vitest、`@vscode/vsce`。

**Spec:** `docs/superpowers/specs/2026-12-04-dct-vscode-extension-design.md`

## Global Constraints

- 不改任何 Rust 代码，不改 `PROTOCOL_VERSION`（28）。
- 插件只在 macOS 上保证（Linux 顺带）；Windows 启动时显示「暂不支持 Windows」并不连。
- `extensionKind: ["ui"]`；用户直接打开本机文件夹。
- 插件里**不许**有「按键名 → 字节」翻译表；字节只来自 xterm.js `onData`。
- 绝不自动起守护进程、绝不自动重启；重启走用户在 VS Code 终端里执行的 `dct restart`（它自己会问）。
- 守护进程实例变了（`Instance` 的 `id` 不同）→ 关掉所有会话页、刷新看板，绝不把字发到旧会话号。
- 贴图存到 `<os.tmpdir()>/dct-pastes/vscode-<pid>-<n>.png`；送进会话的文字 = 路径 + 空格，路径含空格时用双引号包住（同 `src/ui/attach.rs::path_as_input`）。
- 只显示本机会话：`SessionInfo.machine` 非空的行丢掉。
- 界面文字中文为主、英文随 `vscode.env.language` 切换；所有用户可见文案放在 `src/i18n.ts` 一处。
- dct 提交不加 Co-Authored-By。
- `Diff` 会在用户项目里跑 `git add -N .`：**只在用户点「看改动」时调一次，绝不轮询**（dc_desktop 2026-11-19 计划核实过）。
- 任何一次请求读超时 → 丢掉这条连接、下次重连；不能在同一条连接上继续读，否则后面的回答会串位。
- 参考实现（只读参考，不依赖）：`/Users/lei/Documents/work/dc/dc_desktop/apps/desktop/src/dct/client.ts` 与 `fake-daemon.ts`——同协议的 TS 客户端和假守护进程；用户 2026-12-04 定：插件放在 dct 仓库自己写一份，不跟 dc_desktop 共用包。
- `dct` 可执行文件路径：设置 `dct.path`；空则依次试 `~/.local/bin/dct`、`~/.cargo/bin/dct`、`PATH` 里的 `dct`。

## 协议速查（从 `src/proto.rs`、`src/session.rs`、`src/pty.rs` 抄来，serde 外部标签）

- 请求：`"Hello"`、`"List"`、`"Instance"`、`"Projects"`、`{"Profiles":{"lang":"Zh"|"En"}}`、`{"Create":{"dir":s,"profile":s,"remember":true}}`、`{"Input":{"id":n,"text":s}}`、`{"Screen":{"id":n}}`、`{"Resize":{"id":n,"rows":n,"cols":n}}`、`{"Stop":{"id":n}}`、`{"Kill":{"id":n}}`、`{"Undo":{"id":n}}`、`{"Diff":{"id":n}}`、`{"Scroll":{"id":n,"by":{"Rows":i}|"Bottom"}}`、`{"Mouse":{"id":n,"event":{"col","row","kind":"WheelUp"|"WheelDown"|{"Press":b}|{"Release":b},"shift","alt","ctrl"}}}`。
- 回答：`{"Hello":{"protocol":n}}`、`{"Sessions":[SessionInfo]}`、`{"Instance":{"id":n}}`、`{"Created":{"id":n}}`、`{"Screen":{"lines":[[{"text","style":{"fg","bg","bold","italic","underline","inverse"}}]],"cursor":[row,col],"cursor_hidden":b,"state":State,"scroll":{...}}}`、`{"Diff":[{"path","added","removed"}]}`、`{"Projects":{"recent":[s],"pinned":[s]}}`、`{"Profiles":{"entries":[{"name","label","note","status",...}],"warnings":[]}}`、`"Ok"`、`{"Error":ErrorCode}`。
- 颜色：`"Default"` | `{"Idx":n}` | `{"Rgb":[r,g,b]}`。状态：`Working|Asking|Idle|Stopped|Failed|Unknown`。
- `SessionInfo`：`id, profile, dir, state, activity, is_agent, tag, last_active_ms, machine?`（名字字段是 `tag`，空串退回 `profile`）。
- `cursor` 的元组顺序：实现者先在 `src/ui/attach.rs` 里看终端版怎么用 `cursor` 再定，写进 `protocol.ts` 的注释。

## Review Focus

1. 守护进程中途重启（`dct restart`）：打开着的会话页不能把字发进新守护进程里同号的别的会话。
2. 守护进程没在跑 / socket 文件在但没人听：看板显示「dct 没在运行」，不报一串堆栈，不疯狂重连（退避到 ≥2s）。
3. 粘贴一大段多行文字：一次 `Input` 发完，不拆、不丢换行。
4. 剪贴板里既有图又有文字（从浏览器复制图片常见）：以图片为准。
5. 会话在会话页开着时退出（`state` 变 `Stopped` 或 `Error.SessionEnded`）：页面顶上写「会话已结束」，停止轮询，不弹错误框。

---

### Task 1: 插件骨架 + 协议类型

**Files:**
- Create: `vscode/package.json`, `vscode/tsconfig.json`, `vscode/esbuild.mjs`, `vscode/vitest.config.ts`, `vscode/.vscodeignore`, `vscode/src/extension.ts`, `vscode/src/protocol.ts`, `vscode/src/i18n.ts`
- Test: `vscode/test/protocol.test.ts`
- Modify: `.gitignore`（加 `vscode/node_modules/`、`vscode/dist/`、`vscode/*.vsix`）

**Interfaces:**
- Produces: `PROTOCOL_VERSION = 28`；类型 `SessionInfo`, `SessionState`, `ScreenSpan`, `ScreenStyle`, `ScreenColor`, `ScreenResp`, `FileStat`, `Request`, `Response`；`encodeRequest(r: Request): string`（不带换行）；`decodeResponse(line: string): Response`；`t(key: MsgKey): string`。

- [ ] **Step 1: 写失败的测试**

```ts
import { readFileSync } from "node:fs";
import { PROTOCOL_VERSION, encodeRequest, decodeResponse } from "../src/protocol";
test("protocol version matches the daemon", () => {
  const src = readFileSync(`${__dirname}/../../src/proto.rs`, "utf8");
  const m = src.match(/pub const PROTOCOL_VERSION: u32 = (\d+);/);
  expect(Number(m![1])).toBe(PROTOCOL_VERSION);
});
test("unit requests encode as bare strings", () => {
  expect(encodeRequest("Hello")).toBe('"Hello"');
  expect(encodeRequest({ Input: { id: 1, text: "t" } })).toBe('{"Input":{"id":1,"text":"t"}}');
});
test("screen response decodes", () => {
  const r = decodeResponse('{"Screen":{"lines":[[{"text":"a","style":{"fg":{"Idx":1},"bg":"Default","bold":false,"italic":false,"underline":false,"inverse":false}}]],"cursor":[0,1],"cursor_hidden":false,"state":"Idle","scroll":{}}}');
  expect("Screen" in (r as object)).toBe(true);
});
```

- [ ] **Step 2:** `cd vscode && npm install && npx vitest run test/protocol.test.ts` → FAIL（模块不存在）。
- [ ] **Step 3:** 写 `package.json`（`name: "dct"`, `publisher: "dataclue"`, `engines.vscode: "^1.95.0"`, `extensionKind: ["ui"]`, `main: "dist/extension.js"`, 脚本 `build`/`test`/`package`；`contributes` 先只放 `viewsContainers.activitybar` 的 dct 图标和 `views.dct: [{id:"dct.board"}]`），esbuild 两个入口：`src/extension.ts`（node, cjs, external vscode）和 `src/webview/main.ts`（browser, iife）→ `dist/`。写 `protocol.ts`、`i18n.ts`（`t()` 按 `vscode.env.language` 是否以 `zh` 开头选中/英；测试里 mock 成中文）。`extension.ts` 只有空的 `activate`/`deactivate`。
- [ ] **Step 4:** `npx vitest run` → PASS；`npm run build` 出 `dist/extension.js` 与 `dist/webview.js`。
- [ ] **Step 5:** `git add vscode .gitignore && git commit -m "feat(vscode): extension skeleton and protocol types"`

### Task 2: 守护进程连接

**Files:**
- Create: `vscode/src/daemon.ts`, `vscode/test/fakeDaemon.ts`
- Test: `vscode/test/daemon.test.ts`

**Interfaces:**
- Consumes: Task 1 的 `encodeRequest`/`decodeResponse`/`PROTOCOL_VERSION`。
- Produces:
  - `class DaemonConnection { constructor(socketPath: string); call(req: Request, timeoutMs?: number): Promise<Response>; close(): void; onInstanceChanged: vscode-free EventEmitter<void> }`
  - `type ConnState = { kind: "ok" } | { kind: "down" } | { kind: "mismatch"; daemon: number }`
  - `DaemonConnection.state(): ConnState`
  - `defaultSocketPath(): string` = `~/.dct/daemon.sock`。

  行为：懒连接；连上先 `Hello`（不等于 28 → `mismatch`，之后所有 `call` 立即 reject `MismatchError`）、再 `Instance` 记下 id。一问一答串行（内部队列）。断线后下一次 `call` 重连并重问 `Instance`；与记下的不同 → 发 `onInstanceChanged`，本次 reject `InstanceChangedError`，记下新 id。连不上 → `down`，reject `DaemonDownError`，重连退避 250ms 起翻倍到 2s 封顶。`{"Error":...}` 回答 reject `DaemonError(code)`。默认超时 5s；超时后销毁 socket，pending 全部 reject，下一次 `call` 重连（不在旧连接上继续读）。

- [ ] **Step 1: 写失败的测试**（`fakeDaemon.ts` 在临时目录起一个 unix socket 服务，按脚本回答；可以中途关掉、换实例号重开）

```ts
test("hello mismatch blocks every call", async () => { /* fake answers {"Hello":{"protocol":27}} → call("List") rejects MismatchError, state().kind==="mismatch" */ });
test("calls are serialized in order", async () => { /* 3 concurrent calls get their own answers */ });
test("instance change after reconnect is reported and the call is refused", async () => { /* restart fake with Instance id 8 → onInstanceChanged fires once, call rejects InstanceChangedError, next call ok */ });
test("down daemon rejects with DaemonDownError and backs off", async () => {});
test("Error responses reject with the code", async () => {});
test("a timed-out call drops the connection so the late answer is never read as the next reply", async () => { /* fake delays answer to call A past timeout, then answers; call B must get its own answer */ });
```

- [ ] **Step 2:** `npx vitest run test/daemon.test.ts` → FAIL。
- [ ] **Step 3:** 实现 `daemon.ts`（`net.createConnection(path)`，按 `\n` 切行；一个连接一个 pending）。
- [ ] **Step 4:** `npx vitest run` → PASS。
- [ ] **Step 5:** commit `feat(vscode): daemon connection with version and instance guards`

### Task 3: 屏幕片段 → ANSI

**Files:**
- Create: `vscode/src/webview/ansi.ts`
- Test: `vscode/test/ansi.test.ts`

**Interfaces:**
- Produces: `screenToAnsi(s: { lines: ScreenSpan[][]; cursor: [number, number]; cursor_hidden: boolean }): string`。输出：`\x1b[H` 起，逐行 SGR + 文字，每行末尾 `\x1b[K` 擦掉旧尾巴，行间 `\r\n`，末尾再 `\x1b[J`，最后按 cursor 摆 `\x1b[<row+1>;<col+1>H` 并 `\x1b[?25l`/`\x1b[?25h`。不清屏（不发 `\x1b[2J`）。

- [ ] **Step 1: 写失败的测试**：`Default` 不发颜色码；`{"Idx":1}` 前景 → `38;5;1`；`{"Rgb":[1,2,3]}` 背景 → `48;2;1;2;3`；bold/italic/underline/inverse → `1/3/4/7`；每个片段前先 `0` 复位；`cursor_hidden:true` 结尾含 `\x1b[?25l`；输出不含 `\x1b[2J`。
- [ ] **Step 2:** 跑 → FAIL。
- [ ] **Step 3:** 实现。
- [ ] **Step 4:** 跑 → PASS。
- [ ] **Step 5:** commit `feat(vscode): render daemon screens as ANSI`

### Task 4: 看板（侧栏 TreeView）+ 等你回答提示

**Files:**
- Create: `vscode/src/board.ts`, `vscode/src/asking.ts`
- Modify: `vscode/src/extension.ts`, `vscode/package.json`（`contributes.commands`、`menus.view/item/context`、`menus.view/title`）
- Test: `vscode/test/board.test.ts`, `vscode/test/asking.test.ts`

**Interfaces:**
- Consumes: `DaemonConnection`（看板用自己的一条）。
- Produces:
  - `groupSessions(list: SessionInfo[]): { dir: string; sessions: SessionInfo[] }[]` —— 丢掉 `machine` 非空；按 `dir` 分组；组按组内最大 `last_active_ms` 降序，组内按 `id` 升序。
  - `sessionLabel(s: SessionInfo): string` —— `tag` 非空用 `tag`，否则 `profile`。
  - `stateIcon(s: SessionState): string` —— codicon 名：Working `sync~spin`、Asking `question`、Idle `circle-outline`、Failed `error`、Stopped `debug-stop`、Unknown `dash`。
  - `class AskingNotifier { update(list: SessionInfo[]): number[] }` —— 返回这次**新进入** Asking 的会话 id；离开 Asking 后再进来会再报一次。
  - `class BoardProvider implements vscode.TreeDataProvider<Node>`，每秒 `List`；`state()` 为 down/mismatch 时树里只显示一行说明 + 按钮（Task 9 接上）。
  - 命令 id：`dct.open`（参数 session id）、`dct.refresh`。
  - 树节点 `contextValue`：`session.agent` / `session.shell`；项目组节点 `project`。

- [ ] **Step 1: 写失败的测试**：分组/排序/丢远程；空 `tag` 退回 `profile`；`AskingNotifier`：`[Asking]`→报、再 `[Asking]`→不报、`[Idle]`→不报、`[Asking]`→再报；同时两个会话进 Asking 都报。
- [ ] **Step 2:** 跑 → FAIL。
- [ ] **Step 3:** 实现；新进 Asking 的会话 `vscode.window.showInformationMessage(t("asking", label), t("open"))`，点「打开」执行 `dct.open`。行描述（`description`）用 `activity`。
- [ ] **Step 4:** 跑 → PASS；`npm run build` 通过。
- [ ] **Step 5:** commit `feat(vscode): board tree and asking notifications`

### Task 5: 会话页（webview + xterm.js）

**Files:**
- Create: `vscode/src/sessionPanel.ts`, `vscode/src/webview/main.ts`, `vscode/src/webview/messages.ts`
- Modify: `vscode/src/extension.ts`
- Test: `vscode/test/sessionPanel.test.ts`

**Interfaces:**
- Consumes: `DaemonConnection`（所有会话页共用一条「快」连接）、`screenToAnsi`、`t`。
- Produces:
  - `messages.ts` 里 webview ↔ 主进程的消息联合类型（格式由实现者定，见 spec「留给实现者」）。
  - `class SessionPanel { static open(id: number, label: string): SessionPanel; dispose(): void }` —— 同一个 id 已开就 `reveal`，不开第二个。
  - `SessionPanel.closeAll()` —— 实例变了时调用。
  - 轮询器 `class ScreenPoller { constructor(fetch: () => Promise<ScreenResp>, draw: (s: ScreenResp) => void, intervalMs = 60); start(); stop(); }` —— 上一次没回来不发下一次；面板不可见时 `stop`、可见时 `start`；`state === "Stopped"` 或拒绝原因是 `SessionEnded`/`NoSuchSession` → 停下并让页面显示 `t("sessionEnded")`。

  页面：xterm.js（`allowProposedApi: false`, 字体跟随 `editor.fontFamily`/`terminal.integrated.fontSize`），`onData` → 主进程 → `Input`；`FitAddon` 算行列，变化时 `Resize`；滚轮 → `Mouse` 的 `WheelUp/WheelDown`（行列取鼠标所在格）。webview CSP 只允许自己的 `dist/webview.js` 和 xterm css。

- [ ] **Step 1: 写失败的测试**（只测 `ScreenPoller`，用假 fetch 和假定时器）：不重叠；stop 后不再 fetch；`Stopped` 状态停下并调用 ended 回调；fetch 拒绝 `SessionEnded` 同样处理；其他错误不停、下一拍重试。
- [ ] **Step 2:** 跑 → FAIL。
- [ ] **Step 3:** 实现面板与页面；`extension.ts` 把 `dct.open` 接到 `SessionPanel.open`，`onInstanceChanged` 接到 `SessionPanel.closeAll()` + 看板刷新 + 提示 `t("daemonRestarted")`。
- [ ] **Step 4:** 跑 → PASS；`npm run build`；在 Extension Development Host（F5）里开一个真会话：能看到屏幕、能打字、改窗口大小后 agent 重排。
- [ ] **Step 5:** commit `feat(vscode): session panel with xterm rendering and input`

### Task 6: 键分配、复制、粘贴文字和图片

**Files:**
- Create: `vscode/src/webview/keys.ts`, `vscode/src/paste.ts`
- Modify: `vscode/src/webview/main.ts`, `vscode/src/sessionPanel.ts`
- Test: `vscode/test/keys.test.ts`, `vscode/test/paste.test.ts`

**Interfaces:**
- Produces:
  - `keyGoesToVSCode(e: { key: string; metaKey: boolean; ctrlKey: boolean; shiftKey: boolean; altKey: boolean }, platform: "darwin" | "linux"): boolean` —— darwin：`metaKey` 为真 → true；linux：`ctrlKey && shiftKey` → true；其余 false。用在 `term.attachCustomKeyEventHandler` 里返回 false 让 VS Code 处理。
  - `pathAsInput(p: string): string` —— 同 Rust `path_as_input`。
  - `savePastedImage(bytes: Uint8Array, dir = path.join(os.tmpdir(), "dct-pastes")): Promise<string>` —— 建目录，写 `vscode-<process.pid>-<n>.png`，n 进程内递增，返回绝对路径。
  - 页面行为：
    - `Cmd+C`（linux `Ctrl+Shift+C`）且 xterm 有选中 → 选中文字交给主进程写 `vscode.env.clipboard`；没选中不做事。
    - `paste` 事件：`clipboardData.items` 里有 `image/*` → 读成字节交主进程 `savePastedImage` → `Input(pathAsInput(p))`；否则取 `text/plain` 整段一次 `Input`。`preventDefault` 防止 xterm 再贴一次。
    - 拖文件进页面：每个文件路径 `pathAsInput` 拼起来一次 `Input`（拖进来的是已有文件，不复制）。
  - 远程会话本步不出现（Task 4 已丢弃），不需要拒绝逻辑；在 `paste.ts` 注释里写明第二步加远程时要补。

- [ ] **Step 1: 写失败的测试**：`keyGoesToVSCode` 的表（`Cmd+P`→true，`Ctrl+C` darwin→false，`Ctrl+Shift+C` linux→true，`Ctrl+C` linux→false）；`pathAsInput("/a b/c.png")` → `"\"/a b/c.png\" "`、`pathAsInput("/a/c.png")` → `"/a/c.png "`；连存两张路径不同、都在 `dct-pastes` 下、文件内容等于输入字节。
- [ ] **Step 2:** 跑 → FAIL。
- [ ] **Step 3:** 实现。
- [ ] **Step 4:** 跑 → PASS；F5 手试：选中→`Cmd+C`→别处能贴；贴多行文字一次到；截图到剪贴板 `Cmd+V` → claude 输入框出现路径；从浏览器复制图片（同时带文字）→ 以图为准。
- [ ] **Step 5:** commit `feat(vscode): copy, paste text and images, key routing`

### Task 7: 点路径开文件

**Files:**
- Create: `vscode/src/webview/links.ts`
- Modify: `vscode/src/webview/main.ts`, `vscode/src/sessionPanel.ts`
- Test: `vscode/test/links.test.ts`

**Interfaces:**
- Produces: `findPaths(line: string): { start: number; end: number; path: string; line?: number; col?: number }[]` —— 认：绝对路径 `/…`、`~/…`、相对路径（含 `/` 且以已知扩展名结尾，或以 `./`、`../` 开头），可带 `:行` 或 `:行:列`；不认 URL（`http://`、`https://` 交给 xterm 的 web-links）。页面注册 `term.registerLinkProvider`，点击发给主进程；主进程按会话 `dir` 解析相对路径，文件存在才 `vscode.commands.executeCommand("vscode.open", uri, { selection })`，不存在提示 `t("fileNotFound")`。图片扩展名同样 `vscode.open`（VS Code 自带图片预览）。

- [ ] **Step 1: 写失败的测试**：`"Edited src/main.rs:42"` → path `src/main.rs` line 42；`"see /tmp/a.png."` → 去掉尾句号；`"https://x.com/a.ts"` → 空；`"~/x/y.md:3:5"` → line 3 col 5；一行两个路径都认。
- [ ] **Step 2:** 跑 → FAIL。
- [ ] **Step 3:** 实现。
- [ ] **Step 4:** 跑 → PASS；F5 手试点一个代码路径跳到行、点一个 png 打开预览。
- [ ] **Step 5:** commit `feat(vscode): open paths shown in a session`

### Task 8: 会话操作命令

**Files:**
- Create: `vscode/src/commands.ts`
- Modify: `vscode/src/extension.ts`, `vscode/package.json`, `vscode/src/board.ts`
- Test: `vscode/test/commands.test.ts`

**Interfaces:**
- Consumes: `DaemonConnection`, `BoardProvider`。
- Produces（命令 id，都接受树节点或 session id）：
  - `dct.newSession`：QuickPick 列 `Projects` 的 `pinned`+`recent`（去重，pinned 在前）+ 「选择文件夹…」（`showOpenDialog`）+ 当前工作区文件夹；再 QuickPick `Profiles` 里 `status === "Ready"` 的 entries（label + note）；`Create{remember:true}` → 打开会话页。非 Ready 的列在后面、带说明、选中时提示「请在终端版 dct 里完成设置」。
  - `dct.stop` → `Stop`；`dct.kill` → 先 `showWarningMessage(..., {modal:true})` 确认 → `Kill`；`dct.undo`（仅 `session.agent`）→ `Undo`，`NoCheckpoint` 提示 `t("nothingToUndo")`。
  - `dct.diff`（仅 `session.agent`）→ `Diff` → 在树里该会话下展开文件子节点 `path  +a −r`，点子节点在编辑器打开 `dir/path`。
  - 纯函数 `projectChoices(p: {recent: string[]; pinned: string[]}, workspace: string[]): string[]` 可单测。
  - 错误码 → 文案映射 `errorText(code: unknown): string` 放 `i18n.ts`，至少覆盖 `NoSuchProfile`、`DirNotFound`、`NotAGitRepo`、`NoSuchSession`、`SessionEnded`、`NoCheckpoint`、`NotAnAgentSession`，其余显示 `t("genericError")` + JSON。

- [ ] **Step 1: 写失败的测试**：`projectChoices` 去重与顺序；`errorText` 对 `{"DirNotFound":"/x"}` 含 `/x`；未知码不抛。
- [ ] **Step 2:** 跑 → FAIL。
- [ ] **Step 3:** 实现并在 `package.json` 里挂到 `view/title`（新开）和 `view/item/context`（其余，按 `contextValue` 限定）。
- [ ] **Step 4:** 跑 → PASS；F5 手试新开、停止、撤销、看改动、结束（确认框出现）。
- [ ] **Step 5:** commit `feat(vscode): session commands (new, stop, undo, diff, kill)`

### Task 9: 守护进程没开 / 版本不配

**Files:**
- Create: `vscode/src/lifecycle.ts`
- Modify: `vscode/src/board.ts`, `vscode/package.json`（设置 `dct.path`）
- Test: `vscode/test/lifecycle.test.ts`

**Interfaces:**
- Produces:
  - `resolveDctPath(setting: string, exists: (p: string) => boolean, home: string, pathEnv: string): string | undefined`。
  - `startDaemon(dct: string, socket: string): void` —— `child_process.spawn(dct, ["daemon", socket], { detached: true, stdio: "ignore" }).unref()`（Node 的 `detached` 在 Unix 上就是 `setsid`，同 `client.rs::spawn_daemon`）。
  - 命令 `dct.startDaemon`（看板 down 时那一行的按钮）；`dct.restartDaemon`（mismatch 时那一行的按钮）：先 modal 确认 `t("restartWarning")`（写明会打断所有会话再接回），确认后开一个 VS Code 终端执行 `"<dct>" restart`，不加 `-y`。
  - 平台不是 darwin/linux：看板只显示 `t("windowsUnsupported")`，不连。

- [ ] **Step 1: 写失败的测试**：设置优先；设置空时 `~/.local/bin/dct` 优先于 `PATH`；都没有 → undefined（看板显示「找不到 dct」）。
- [ ] **Step 2:** 跑 → FAIL。
- [ ] **Step 3:** 实现。
- [ ] **Step 4:** 跑 → PASS；F5 手试：`dct` 没在跑时看板那一行 → 按启动 → 1–2 秒后会话出现；关掉 VS Code 再开，守护进程仍在。
- [ ] **Step 5:** commit `feat(vscode): start or restart the daemon only on the user's say`

### Task 10: 打包、README、真机验收

**Files:**
- Create: `vscode/README.md`
- Modify: `README.zh-CN.md`, `README.md`（各加一节「VS Code 里的 dct」，指向 `vscode/README.md`）

- [ ] **Step 1:** `cd vscode && npm test && npm run package` → 出 `dct-<版本>.vsix`，版本号 = 仓库 `Cargo.toml` 的 `version`（`package` 脚本里读）。
- [ ] **Step 2:** `vscode/README.md` 写：怎么装（`code --install-extension`）、键分配表（Task 6）、贴图存哪、第一步不做什么（远程会话、Windows、设置/配对/手机/直播）。
- [ ] **Step 3:** 用户在自己的 VS Code 里装，按 spec「测试」一节的清单走一遍；结果记进 `vscode/README.md` 的「已验证」一行（日期 + VS Code 版本 + dct 版本）。**这一步需要用户在场，不能由 agent 代签。**
- [ ] **Step 4:** commit `docs(vscode): install and usage`
