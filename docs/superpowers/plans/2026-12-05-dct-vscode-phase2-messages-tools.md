# dct VS Code 插件第二期 · 第一份计划：留言 + dco/dcv 命令

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 在 VS Code 插件里加「给会话留言」和 dco / dcv 命令面板项（含「先看正文再批准」的 dcv 草稿批准），不改守护进程、不升协议。

**Architecture:** 全部在 `vscode/` 里。留言直接走 socket 发 `MeshStatus` / `List` / `MeshPeers` / `MeshSend`，慢请求用一次性新连接，不占看板连接；本机目标用 `DaemonConnection.expectInstance` 钉住选目标时的守护进程实例。dco / dcv 命令由纯函数拼出参数数组，转义后在新开的集成终端里 `sendText`；批准草稿先 `execFile dcv show --json` 拿正文和哈希，只读标签给人看，确认后带 `--sha` 跑。

**Tech Stack:** TypeScript、VS Code API 1.95、vitest（`vscode` 走 `test/vscode-stub.ts` 桩）、esbuild。

**Spec:** `docs/superpowers/specs/2026-12-05-dct-vscode-extension-phase2-design.md`（第 1、2 节）。第 3 节（协议 29）、第 4 节（远程会话）各自另写计划。

## Global Constraints

- 协议号不变，仍是 28；本计划不碰 `src/*.rs`。
- 留言地址一律 `电脑名/#编号`；`from_session` 恒为 `null`。
- 本机目标发送前必须核对实例：跟选目标时那份 `List` 的实例不一样就作废、提示重新选，绝不发出。
- `SendOutcome`（Delivered / Queued / Offline / NoSuchMachine / NoSuchSession / SessionStopped / Refused / NoAnswer）和 `MeshProblem` 全部翻成中文一句话（英文界面同样一句英文）。
- 发送带 VS Code 进度提示，不卡界面、不占看板那条连接。
- dco / dcv / dct 命令**每条开一个新的集成终端**，标题写命令名（「dct do」「dcv approve」…），不复用。
- 参数进命令行前按 shell 规则转义：单引号包，内部 `'` 写成 `'\''`；不拼裸字符串。
- `dco` / `dcv` 找不到时提示「没找到 dco，先装」（dcv 同理），不跑。
- 批准草稿：插件跑 `dcv show <库:名字> --json` → 正文在只读标签里打开 → 模态框「批准这一版」→ 新终端跑 `dcv approve <库:名字> --sha <body_sha256>`（有 `workflow.sha256` 时再加 `--workflow-sha <它>`）。插件不替用户答任何提问。
- 所有用户可见文案进 `src/i18n.ts`，中英两份都要有。
- 提交信息不加 Co-Authored-By。

## Review Focus

1. 选好本机目标之后、发送之前守护进程重启了 → 不发，提示重新选（Task 2 测试 `send to local target refuses when instance changed`）。
2. 参数里带 `'`、`"`、`$`、反引号、空格 → 终端里的命令行原样传给程序，不被 shell 解释；带换行的输入在输入框里就拒（Task 3 `shellQuote` 测试 + `validateArg` 测试）。
3. `dcv drafts` 输出认不出（空、格式变了）→ 退回手填 `库:名字`，手填的要过格式检查（Task 4 `parseDrafts` / `isEntryName` 测试）。
4. 留言没登录（`MeshStatus.logged_in=false`）或组里别的电脑不在线 → 一句中文告诉用户怎么办，不是 JSON（Task 1 `meshProblemText` / Task 2 `notLoggedIn` 测试）。
5. 远程目标同名会话不止一个 → `NoSuchSession(候选)` 让用户从候选里再选一次，按 `#编号` 重发（Task 2 测试 `ambiguous remote name offers candidates`）。

---

## File Structure

- `vscode/src/protocol.ts`（改）：加 `MeshStatus` / `MeshPeers` / `MeshSend` 的请求与答复类型。
- `vscode/src/i18n.ts`（改）：留言、dco/dcv 文案；`errorText` 认 `Mesh`。
- `vscode/src/mesh.ts`（新）：纯函数 `sendOutcomeText`、`meshProblemText`、`messageTargets`。
- `vscode/src/message.ts`（新）：`sendMessage` 流程（选目标 → 输入 → 发 → 结果）。
- `vscode/src/tools.ts`（新）：`shellQuote`、`validateArg`、`resolveTool`、`toolCommands`（各命令的参数数组）、`runInTerminal`。
- `vscode/src/dcvApprove.ts`（新）：`parseDrafts`、`isEntryName`、`approveArgs`、`approveDraft` 流程、只读内容提供器。
- `vscode/src/extension.ts`、`vscode/package.json`（改）：注册命令和菜单。
- `vscode/README.md`（改）：新命令一节。
- 测试：`vscode/test/mesh.test.ts`、`message.test.ts`、`tools.test.ts`、`dcvApprove.test.ts`；`test/vscode-stub.ts` 按需补 `showQuickPick` / `showInputBox` / `withProgress` / `createTerminal` / `workspace.registerTextDocumentContentProvider` / `openTextDocument` / `showTextDocument` / `ProgressLocation`。

---

### Task 1: 留言的协议类型和中文翻译

**Files:**
- Modify: `vscode/src/protocol.ts`、`vscode/src/i18n.ts`
- Create: `vscode/src/mesh.ts`
- Test: `vscode/test/mesh.test.ts`

**Interfaces:**
- Produces（`protocol.ts`）：
  - `Request` 加 `"MeshStatus" | "MeshPeers" | { MeshSend: { to: string; text: string; from_session: number | null } }`
  - `interface SessionBrief { name: string; state: string; dir: string }`
  - `interface PeerView { name: string; online: boolean; os: string; sessions: SessionBrief[]; tentacles: string[] }`
  - `type SendOutcome = "Delivered" | "Queued" | "Offline" | "NoSuchMachine" | { NoSuchSession: string[] } | "SessionStopped" | "Refused" | "NoAnswer"`
  - `interface MeshView { logged_in: boolean; name: string; in_group: boolean; [extra: string]: unknown }`
  - `Response` 加 `{ Mesh: MeshView } | { MeshPeers: PeerView[] } | { MeshSent: SendOutcome }`（`MeshStatus` 答 `Mesh`，已核对 `src/proto.rs:904`）
- Produces（`mesh.ts`）：
  - `sendOutcomeText(o: SendOutcome, to: string): { text: string; ok: boolean }`（Delivered/Queued 为 ok）
  - `meshProblemText(p: unknown): string`
  - `interface MessageTarget { address: string; label: string; description: string; local: boolean; online: boolean }`
  - `messageTargets(local: SessionInfo[], localName: string, peers: PeerView[]): MessageTarget[]`

- [ ] **Step 1: 写失败的测试 `vscode/test/mesh.test.ts`**

```ts
it("translates every SendOutcome", () => {
  expect(sendOutcomeText("Delivered", "A/#3")).toEqual({ text: t("msgDelivered", "A/#3"), ok: true });
  expect(sendOutcomeText("Queued", "A/#3").ok).toBe(true);
  for (const o of ["Offline", "NoSuchMachine", "SessionStopped", "Refused", "NoAnswer"] as const)
    expect(sendOutcomeText(o, "A/#3").ok).toBe(false);
  expect(sendOutcomeText({ NoSuchSession: [] }, "A/#3").text).toBe(t("msgNoSuchSession", "A/#3"));
});
it("translates MeshProblem without JSON", () => {
  expect(meshProblemText("NotLoggedIn")).toBe(t("msgNotLoggedIn"));
  expect(meshProblemText("TooLong")).toBe(t("msgTooLong"));
  expect(meshProblemText({ BadAddress: "x" })).toBe(t("msgBadAddress", "x"));
  expect(meshProblemText({ NoSuchMachine: "B" })).toBe(t("msgNoSuchMachineNamed", "B"));
  expect(meshProblemText("SomethingNew")).toContain(t("genericError"));
});
it("errorText understands Mesh", () => {
  expect(errorText({ Mesh: "TooLong" })).toBe(t("msgTooLong"));
});
it("builds targets: local by #id, peers by name, self excluded from peers, remote rows dropped from List", () => {
  const local = [s(3, "/p", { tag: "dc-terminal" }), s(9, "/q", { machine: "B" })];
  const peers: PeerView[] = [
    { name: "Mac 2", online: true, os: "macos", sessions: [{ name: "dup", state: "闲", dir: "/x" }], tentacles: [] },
    { name: "B", online: true, os: "macos", sessions: [{ name: "web", state: "忙", dir: "/w" }], tentacles: [] },
    { name: "C", online: false, os: "", sessions: [], tentacles: [] },
  ];
  const ts = messageTargets(local, "Mac 2", peers);
  expect(ts.map((x) => x.address)).toEqual(["Mac 2/#3", "B/web"]);
  expect(ts[0]!.local).toBe(true);
  expect(ts[1]!.local).toBe(false);
});
```

- [ ] **Step 2: 跑 `cd vscode && npx vitest run test/mesh.test.ts`** — Expected: FAIL（`mesh.ts` 不存在）。

- [ ] **Step 3: 实现** 类型、`mesh.ts`、i18n 键（中英都加）：`msgDelivered`「已送到 {0}」、`msgQueued`「{0} 正忙，排上队了，空下来就送」、`msgOffline`「对方电脑不在线，没送出去」、`msgNoSuchMachine`「组里没有这台电脑」、`msgNoSuchMachineNamed`「组里没有「{0}」这台电脑」、`msgNoSuchSession`「没找到 {0} 这个会话」、`msgSessionStopped`「对方会话已经停了」、`msgRefused`「对方收到了但没收下（排队满了、不是 agent 会话或太长）」、`msgNoAnswer`「投出去了，但没等到回执，不确定送到没有」、`msgNotLoggedIn`「留言要先在终端里跑一次 dct login」、`msgTooLong`「留言太长（最多 8000 字）」、`msgBadAddress`「地址不对：{0}」。`meshProblemText` 认不出的退回 `errorText` 同样的「操作失败：JSON」。`messageTargets`：本机 = `List` 里 `machine` 为空的行，地址 `${localName}/#${id}`，标签 `localName / 会话名（#id）`，说明写状态和 activity；组里别的电脑 = `peers` 里 `name !== localName` 的在线电脑的每个会话，地址 `${peer}/${session.name}`（`MeshPeers` 不给会话号，只能用名字）；不在线的电脑不出目标。

- [ ] **Step 4: 再跑** — Expected: PASS；`npm run typecheck` 干净。

- [ ] **Step 5: Commit** `feat(vscode): mesh message types and Chinese outcome texts`

---

### Task 2: 「给会话留言」命令

**Files:**
- Create: `vscode/src/message.ts`
- Modify: `vscode/src/extension.ts`、`vscode/package.json`、`vscode/test/vscode-stub.ts`
- Test: `vscode/test/message.test.ts`

**Interfaces:**
- Consumes: Task 1 的 `messageTargets`、`sendOutcomeText`、`meshProblemText`；`commands.ts` 的 `sessionRow(arg)`、`CommandBoard.connection()`；`DaemonConnection.expectInstance`。
- Produces:
  - `interface MessageEnv { board: CommandBoard; createConnection(): DaemonConnection }`
  - `sendMessage(env: MessageEnv, arg?: unknown): Promise<void>` — `arg` 是看板会话行（右键）时目标直接定好。
  - 命令 `dct.message`（`package.json` 标题 `dct: Message a Session`，命令面板可见），菜单 `view/item/context` 里 `viewItem =~ /^session\\./`，group `2_message@1`。

流程（实现照此）：
1. 看板连接问 `MeshStatus`：`logged_in=false` → `msgNotLoggedIn`，结束。记下 `name`。
2. 有 `arg`：用 `sessionRow(arg)` 得到 `{id, instance}`，目标 = `${name}/#${id}`，跳到 4。
3. 没 `arg`：看板连接 `List`（记下此刻 `currentInstance()`），**新连接**问 `MeshPeers`（超时 10s，失败就只列本机并提示「组里别的电脑没问到」）；`showQuickPick(messageTargets(...))`。
4. `showInputBox`（提示「写给 {目标} 的话」），空 / 取消 → 结束。
5. 新连接；本机目标先 `conn.expectInstance(选目标时的实例)`，然后在 `withProgress({location: Notification, title: "正在送给 …"})` 里 `call({MeshSend:{to, text, from_session:null}}, 30_000)`；最后 `conn.close()`。
6. `InstanceChangedError` → `daemonRestartedRetry` 并刷新看板；`DaemonError` 码是 `{Mesh:…}` → `meshProblemText`；`MeshSent` → `sendOutcomeText`，ok 用 info，否则 warning。
7. 远程目标得到 `{NoSuchSession: [候选…]}` 且候选非空：QuickPick 候选（形如 `#3 名字（项目）`），取 `#编号` 拼 `电脑名/#编号` 用同一段文字重发一次。

- [ ] **Step 1: 写失败的测试**（假连接沿用 `test/commands.test.ts` 的 `FakeConn` 写法，`createConnection` 返回一个记录 `expectInstance` 和 `call` 的假连接）

```ts
it("send to local row uses #id address and pins instance", async () => {
  // MeshStatus → {name:"Mac 2", logged_in:true}; 输入框回 "hi"; MeshSent → "Delivered"
  await sendMessage(env, { kind: "session", session: s(3, "/p"), instance: 7 });
  expect(sendConn.expected).toEqual([7]);
  expect(sendConn.calls).toEqual([{ MeshSend: { to: "Mac 2/#3", text: "hi", from_session: null } }]);
  expect(infoShown).toContain(t("msgDelivered", "Mac 2/#3"));
  expect(sendConn.closed).toBe(true);
});
it("send to local target refuses when instance changed", async () => {
  // sendConn.call 抛 InstanceChangedError
  await sendMessage(env, { kind: "session", session: s(3, "/p"), instance: 7 });
  expect(warned).toContain(t("daemonRestartedRetry"));
  expect(board.refreshed).toBe(1);
});
it("notLoggedIn stops before asking anything", async () => {
  // MeshStatus logged_in:false
  await sendMessage(env);
  expect(quickPicks).toBe(0);
  expect(infoShown.concat(warned)).toContain(t("msgNotLoggedIn"));
});
it("ambiguous remote name offers candidates and resends by #id", async () => {
  // 第一次 MeshSent {NoSuchSession:["#4 web（/w）","#5 web（/v）"]}，候选选第二个，第二次 Delivered
  expect(sendCalls.map((c) => c.MeshSend.to)).toEqual(["B/web", "B/#5"]);
});
it("empty text sends nothing", async () => { /* 输入框回 "" → sendConn 没有 call */ });
it("MeshProblem error is translated", async () => { /* call 抛 DaemonError({Mesh:"TooLong"}) → 提示 msgTooLong */ });
```

- [ ] **Step 2: 跑 `npx vitest run test/message.test.ts`** — Expected: FAIL。
- [ ] **Step 3: 实现 `message.ts`，在 `extension.ts` 里注册（`createConnection: create`），`package.json` 加命令、右键菜单项；补桩。**
- [ ] **Step 4: 跑全部 `npm test && npm run typecheck`** — Expected: 全绿。
- [ ] **Step 5: Commit** `feat(vscode): message a session from the board or command palette`

---

### Task 3: dco / dct / dcv 命令在新终端里跑

**Files:**
- Create: `vscode/src/tools.ts`
- Modify: `vscode/src/extension.ts`、`vscode/package.json`、`vscode/src/i18n.ts`、`vscode/test/vscode-stub.ts`
- Test: `vscode/test/tools.test.ts`

**Interfaces:**
- Consumes: `lifecycle.ts` 的 `resolveDctPath`（dct 自己的路径照旧用它）。
- Produces:
  - `shellQuote(arg: string): string` — 只含 `[A-Za-z0-9_./:=@%+,-]` 且非空的原样返回，否则单引号包。
  - `validateArg(v: string): string | undefined` — 含 `\n`、`\r` 或其它控制字符返回错误文案（给 `showInputBox.validateInput` 用），否则 `undefined`。
  - `resolveTool(name: "dco" | "dcv", exists: (p: string) => boolean, home: string, pathEnv: string): string | undefined` — 依次 `~/.local/bin/<name>`、`~/.cargo/bin/<name>`、`PATH`。
  - `type ToolId = "dctDo" | "gamePlay" | "dcoStatus" | "dcoDemo" | "dcvDrafts" | "dcvSearch" | "dcvShow" | "dcvStatus"`
  - `runInTerminal(title: string, exe: string, args: string[]): void` — `createTerminal({ name: title })`、`show()`、`sendText([exe, ...args].map(shellQuote).join(" "))`。每次新建，不复用。
  - `runTool(id: ToolId): Promise<void>` — 收参数（下表）后调 `runInTerminal`；找不到程序 → `toolMissing`「没找到 {0}，先装」，不跑。
  - 命令 id：`dct.tool.dctDo`、`dct.tool.gamePlay`、`dct.tool.dcoStatus`、`dct.tool.dcoDemo`、`dct.tool.dcvDrafts`、`dct.tool.dcvSearch`、`dct.tool.dcvShow`、`dct.tool.dcvStatus`。

| 命令面板标题 | 终端标题 | 参数数组 | 收参数 |
| --- | --- | --- | --- |
| dct: 发到平台 | dct do | `["do", 目标, "--platform", 平台, "--campaign", 活动名]` + 试跑时 `"--preview"` | 目标（InputBox）、平台（QuickPick：x、tiktok、youtube、facebook、instagram、xiaohongshu、weibo、bilibili、zhihu、zhihu_article、douyin、kuaishou、wechat_channels、toutiao、wechat_mp、baijiahao，外加「其他…」手填）、活动名（InputBox）、是否只试跑（QuickPick 是/否） |
| dct: 玩三消 | dct game play | `["game", "play"]` + 步数非空时 `"--steps", N` + 试跑时 `"--dry-run"` | 步数（InputBox，空 = 用默认，只认正整数）、是否试跑 |
| dco: 状态 | dco status | `["status"]` | 无 |
| dco: 演示 | dco demo | `["demo", "list"]` / `["demo", "start"]` / `["demo", "stop"]` / `["demo", "delete", 编号]` | 子命令（QuickPick）；delete 再收编号（InputBox，只认数字） |
| dcv: 待确认的草稿 | dcv drafts | `["drafts"]` | 无 |
| dcv: 搜记忆 | dcv search | `["search", 词]` | 搜索词 |
| dcv: 看一条 | dcv show | `["show", 库:名字]` | 库:名字（InputBox，用 Task 4 的 `isEntryName` 校验） |
| dcv: 状态 | dcv status | `["status"]` | 无 |

所有 InputBox 都挂 `validateInput: validateArg`（再加各自的格式检查）。任何一步取消就什么都不跑。

- [ ] **Step 1: 写失败的测试**

```ts
it("shellQuote leaves plain words and quotes the rest", () => {
  expect(shellQuote("--platform")).toBe("--platform");
  expect(shellQuote("video:cr-x")).toBe("video:cr-x");
  expect(shellQuote("a b")).toBe("'a b'");
  expect(shellQuote("it's $HOME `x` \"q\"")).toBe("'it'\\''s $HOME `x` \"q\"'");
  expect(shellQuote("")).toBe("''");
});
it("validateArg rejects newlines and control chars", () => {
  expect(validateArg("ok 文字")).toBeUndefined();
  expect(validateArg("a\nb")).toBeDefined();
  expect(validateArg("a\u0007")).toBeDefined();
});
it("resolveTool prefers ~/.local/bin then PATH", () => {
  const has = (p: string) => p === "/h/.local/bin/dcv" || p === "/usr/bin/dcv";
  expect(resolveTool("dcv", has, "/h", "/usr/bin")).toBe("/h/.local/bin/dcv");
  expect(resolveTool("dco", () => false, "/h", "/usr/bin")).toBeUndefined();
});
it("dct do builds the exact command line in a new terminal", async () => {
  // 输入：目标 "发一条 'hi'"，平台 x，活动名 c1，试跑 是
  await runTool("dctDo");
  expect(terminals.at(-1)!.name).toBe("dct do");
  expect(terminals.at(-1)!.sent).toEqual([`/h/.local/bin/dct do '发一条 '\\''hi'\\''' --platform x --campaign c1 --preview`]);
});
it("each run opens its own terminal", async () => {
  await runTool("dcoStatus"); await runTool("dcoStatus");
  expect(terminals.length).toBe(2);
});
it("missing dco shows a message and runs nothing", async () => { /* exists → false；terminals 为空；提示 t("toolMissing","dco") */ });
it("cancel at any prompt runs nothing", async () => { /* 平台 QuickPick 回 undefined → terminals 为空 */ });
```

- [ ] **Step 2: 跑 `npx vitest run test/tools.test.ts`** — Expected: FAIL。
- [ ] **Step 3: 实现 `tools.ts`、注册 8 条命令。`package.json` 标题跟现有命令一样用英文（`dct: Publish to Platform`、`dct: Play Match-3`、`dco: Status`、`dco: Demo`、`dcv: Drafts`、`dcv: Search Memory`、`dcv: Show Entry`、`dcv: Status`），运行时提示走 i18n。**
- [ ] **Step 4: 跑 `npm test && npm run typecheck`** — Expected: 全绿。
- [ ] **Step 5: Commit** `feat(vscode): run dco/dcv/dct tool commands in fresh terminals`

---

### Task 4: dcv 批准草稿（先看正文，再带 --sha 批）

**Files:**
- Create: `vscode/src/dcvApprove.ts`
- Modify: `vscode/src/extension.ts`、`vscode/package.json`、`vscode/src/i18n.ts`、`vscode/test/vscode-stub.ts`
- Test: `vscode/test/dcvApprove.test.ts`

**Interfaces:**
- Consumes: Task 3 的 `resolveTool`、`runInTerminal`、`validateArg`。
- Produces:
  - `isEntryName(s: string): boolean` — `^[^\s:]+:[^\s]+$`。
  - `interface DraftEntry { entry: string; kind: string; summary: string }`（`entry` = `库:名字`）
  - `parseDrafts(stdout: string): DraftEntry[]` — 库标题行 `^「([^」]+)」`；条目行 `^\s+(\S+) ([^\s（]+)（[^）]*）：(.*)$` → `entry = 库:第二段`，`kind` = 第一段，`summary` = 冒号后到「——」之前。认不出的行跳过。
  - `interface ShownEntry { body: string; body_sha256: string; workflow?: { sha256?: string } | null }`
  - `approveArgs(entry: string, shown: ShownEntry): string[]` — `["approve", entry, "--sha", body_sha256]`，`workflow?.sha256` 是字符串时再加 `"--workflow-sha", 它`。
  - `approveDraft(deps?: { exec(exe: string, args: string[]): Promise<string> }): Promise<void>`，命令 `dct.tool.dcvApprove`（标题 `dcv: Approve Draft`）。
  - 只读内容提供器 scheme `dct-dcv`，URI `dct-dcv:/<库:名字>.md?<body_sha256>`，内容 = `body`。

流程：`resolveTool("dcv")` 找不到 → `toolMissing`。`exec(dcv, ["drafts"])`（超时 20s）→ `parseDrafts`；非空就 QuickPick（label=`entry`，description=`kind`，detail=`summary`），外加最后一项「手填…」；空或选「手填」→ InputBox（校验 `isEntryName` + `validateArg`）。`exec(dcv, ["show", entry, "--json"])` → JSON 解析，缺 `body_sha256` 或不是 `sha256:` 开头 → 提示「dcv 没给出这一版的哈希，没批」，结束。打开只读标签（`showTextDocument(..., { preview: false })`）。模态框 `showWarningMessage(t("approveConfirm", entry), { modal: true }, t("approveThisVersion"))`，点「批准这一版」才 `runInTerminal("dcv approve", dcv, approveArgs(entry, shown))`。exec 失败 → 提示 stderr 第一行。

- [ ] **Step 1: 写失败的测试**

```ts
const SAMPLE = [
  "「video」（视频制作经验）：",
  "  经验卡 cr-contact-shots（import:community-radar）：接触、交接类镜头：锁接触关键帧——这是草稿（来源 import:community-radar）：要你确认（dcv approve）后才生效",
  "「me」（我）：",
  "  流程 post-x（demo:12）：发一条——这是草稿：要你确认（dcv approve）后才生效",
  "看不懂的一行",
].join("\n");
it("parseDrafts reads vault and name", () => {
  expect(parseDrafts(SAMPLE).map((d) => d.entry)).toEqual(["video:cr-contact-shots", "me:post-x"]);
  expect(parseDrafts(SAMPLE)[0]!.kind).toBe("经验卡");
  expect(parseDrafts("")).toEqual([]);
});
it("isEntryName", () => {
  expect(isEntryName("video:cr-x")).toBe(true);
  expect(isEntryName("cr-x")).toBe(false);
  expect(isEntryName("a b:c")).toBe(false);
});
it("approveArgs pins the shown version", () => {
  expect(approveArgs("v:n", { body: "", body_sha256: "sha256:ab" })).toEqual(["approve", "v:n", "--sha", "sha256:ab"]);
  expect(approveArgs("v:n", { body: "", body_sha256: "sha256:ab", workflow: { sha256: "sha256:cd" } }))
    .toEqual(["approve", "v:n", "--sha", "sha256:ab", "--workflow-sha", "sha256:cd"]);
});
it("approve flow: shows body, confirms, runs approve with --sha in a new terminal", async () => {
  // exec drafts → SAMPLE；QuickPick 选第一个；exec show → {"body":"正文","body_sha256":"sha256:ab"}；模态框点「批准这一版」
  expect(openedDocs[0]!.getText()).toBe("正文");
  expect(terminals.at(-1)!.name).toBe("dcv approve");
  expect(terminals.at(-1)!.sent).toEqual(["/h/.local/bin/dcv approve video:cr-contact-shots --sha sha256:ab"]);
});
it("declining the modal runs nothing", async () => { /* 模态框回 undefined → terminals 为空 */ });
it("missing body_sha256 refuses", async () => { /* show 回 {"body":"x"} → 提示，terminals 为空 */ });
it("unparseable drafts falls back to typing", async () => { /* drafts → "" → 走 InputBox */ });
```

- [ ] **Step 2: 跑 `npx vitest run test/dcvApprove.test.ts`** — Expected: FAIL。
- [ ] **Step 3: 实现 `dcvApprove.ts`（`exec` 默认用 `child_process.execFile`，不经 shell），注册命令和内容提供器。**
- [ ] **Step 4: 跑 `npm test && npm run typecheck`** — Expected: 全绿。
- [ ] **Step 5: Commit** `feat(vscode): approve a dcv draft after viewing the exact version`

---

### Task 5: README、打包

**Files:**
- Modify: `vscode/README.md`

- [ ] **Step 1: README 加「留言」「dco / dcv」两节**：命令清单（同 Task 3 表 + 批准草稿）、每条开新终端的原因、批准草稿的四步、留言地址形式和「组里别的电脑只能按会话名，重名会让你再选」、没登录时怎么办；验证清单加 5 条：本机留言、组里留言（若有第二台在线）、dct do 试跑、dcv 批准一条草稿（看到正文、终端里命令带 `--sha`）、dco 不在 PATH 时的提示。
- [ ] **Step 2: 跑 `cd vscode && npm test && npm run typecheck && npm run build && npm run package`** — Expected: 全绿，生成 `dct-<版本>.vsix`。
- [ ] **Step 3: Commit** `docs(vscode): messages and dco/dcv commands`（`.vsix` 不提交，同第一期）
