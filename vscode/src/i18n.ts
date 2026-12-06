import * as vscode from "vscode";

// 所有用户可见文案放这一处。中文为主，`vscode.env.language` 不以 zh 开头时用英文。
// `{0}` 是 `t()` 的参数占位。
const zh = {
  daemonDown: "dct 守护进程没有运行。点这里启动它。",
  versionMismatch: "dct 守护进程的协议版本和插件对不上。点这里重启它（会先问你）。",
  dctNotFound: "找不到 dct。点这里在设置里填 dct.path。",
  extensionTooOld: "dct 守护进程（协议 {0}）比插件（协议 {1}）新。请更新 dct 插件。",
  restartGaveUp: "等了 60 秒，dct 守护进程还没换好。看一下「dct restart」那个终端；换好之后看板会自己接上。",
  daemonUnresponsive: "dct 没有回应。它还在运行但卡住了；等一会儿，或者在终端里用 dct 查看。",
  windowsUnsupported: "暂不支持 Windows",
  restartWarning: "重启 dct 守护进程会打断所有会话，之后再把它们接回来。继续吗？",
  restartConfirm: "重启",
  startFailed: "dct 守护进程没能启动：{0}",
  asking: "{0} 在等你回答",
  open: "打开",
  noSessions: "还没有会话",
  noSessionsHere: "这个项目还没有会话（别的项目有 {0} 个）。点这里看全部。",
  askingCount: "{0} 个在等你",
  pickAsking: "打开哪个会话？",
  connecting: "正在连接 dct…",
  sessionEnded: "会话已结束",
  scrolledUp: "↑ 已往上翻 {0} 行 · 点这里回到底部",
  scrollNewBelow: "↓ 下面还有 {0} 行新内容 · 点这里回到底部",
  daemonRestarted: "dct 守护进程重启过，打开着的会话页已关掉。",
  pasteTooBig: "要粘贴的内容太大，没有送进会话。",
  pasteImageFailed: "图片没存下来，没有送进会话：{0}",
  fileNotFound: "找不到文件：{0}",
  dropPathUnsafe: "有文件名里带换行、控制字符或双引号，这些路径没有送进会话。",
  daemonRestartedRetry: "dct 守护进程重启过，这一行已经过时，什么都没做。看板已刷新，请在新的一行上再试一次。",
  daemonNoAnswer: "dct 守护进程没有回应，这次操作可能没有完成。",
  nothingToUndo: "还没有检查点，没有可撤销的。",
  notAnAgentSession: "这是命令行会话，没有可撤销或比较的记录。",
  noChanges: "没有改动",
  actionDone: "完成",
  genericError: "操作失败：",
  kill: "结束",
  killConfirm: "结束会话「{0}」？里面正在跑的程序会被强行停掉。",
  pickProject: "在哪个项目里开新会话？",
  chooseFolder: "选择文件夹…",
  pickProfile: "用哪个 agent？",
  finishSetupInTerminal: "请在终端版 dct 里完成设置",
  profileNeedsSecret: "还没填密钥",
  profileNeedsDependency: "要先装 {0}",
  profileNotInstalled: "没装：{0}",
  profileNeedsSetup: "还没设置好",
  errNoSuchProfile: "没有这个 agent：{0}",
  errDirNotFound: "目录不存在：{0}",
  errNotAGitRepo: "{0} 不是 git 仓库，无法开 agent 会话",
  errNoSuchSession: "没有这个会话：{0}",
  errNeedsRemoteLogin: "这个 agent 还没登录，而这台机器上开不了浏览器。在终端里运行：{0}",
  errGit: "git 操作失败：{0}",
  errCannotStart: "启动不了 {0}，它可能装坏了",
  errSessionEnded: "会话 {0} 已结束",
  errSessionStopped: "会话 {0} 已结束（你停掉的）",
  errSessionKilled: "会话 {0} 已结束（被强行停掉）",
  errSessionExited: "会话 {0} 已结束（agent 自己退出了）",
  msgDelivered: "已送到 {0}",
  msgQueued: "{0} 正忙，排上队了，空下来就送",
  msgOffline: "对方电脑不在线，没送出去",
  msgNoSuchMachine: "组里没有这台电脑",
  msgNoSuchMachineNamed: "组里没有「{0}」这台电脑",
  msgNoSuchSession: "没找到 {0} 这个会话",
  msgSessionStopped: "对方会话已经停了",
  msgRefused: "对方收到了但没收下（排队满了、不是 agent 会话或太长）",
  msgNoAnswer: "投出去了，但没等到回执，不确定送到没有",
  msgNotLoggedIn: "留言要先在终端里跑一次 dct login",
  msgTooLong: "留言太长（最多 8000 字）",
  msgBadAddress: "地址不对：{0}",
  msgPeersUnavailable: "没问到组里别的电脑，只列出本机的会话",
  msgNoTargets: "没有可以留言的会话",
  msgPickTarget: "给哪个会话留言？",
  msgPickCandidate: "{0} 不止一个，选哪一个？",
  msgWriteTo: "写给 {0} 的话",
  msgSending: "正在送给 {0}…",
  toolMissing: "没找到 {0}，先装",
  argBadChars: "不能含换行或控制字符",
  required: "不能为空",
  approvePick: "批准哪一条草稿？",
  approveTypeIt: "手填 库:名字…",
  approveConfirm: "批准「{0}」刚打开的这一版？批准后它才生效。",
  approveThisVersion: "批准这一版",
  approveNoSha: "dcv 没给出这一版的哈希，没有批准。",
  dcvFailed: "dcv 出错：{0}",
  positiveInt: "要一个正整数（空 = 用默认）",
  digitsOnly: "只能是数字",
  entryBad: "要写成 库:名字",
  doTarget: "要做什么（目标）",
  doPlatform: "发到哪个平台？",
  otherPlatform: "其他…",
  doPlatformInput: "平台名",
  doCampaign: "活动名",
  previewOnly: "只试跑",
  forReal: "真的做",
  dryRunAsk: "只试跑，还是真的做？",
  gameSteps: "走几步？（空 = 用默认）",
  demoPick: "哪个演示命令？",
  demoId: "要删的示范编号",
  searchTerm: "搜什么？",
  entryName: "库:名字",
  stateWorking: "忙",
  stateAsking: "等你回答",
  stateIdle: "闲",
  stateStopped: "已停止",
  stateFailed: "出错了",
  stateUnknown: "不清楚",
} as const;

export type MsgKey = keyof typeof zh;

const en: Record<MsgKey, string> = {
  daemonDown: "The dct daemon is not running. Click here to start it.",
  versionMismatch: "The dct daemon speaks a different protocol version than this extension. Click here to restart it (you will be asked first).",
  dctNotFound: "dct was not found. Click here to set dct.path in Settings.",
  extensionTooOld: "The dct daemon (protocol {0}) is newer than this extension (protocol {1}). Please update the dct extension.",
  restartGaveUp: "After 60 seconds the dct daemon has still not come back. Check the “dct restart” terminal; the board reconnects by itself once it is up.",
  daemonUnresponsive: "dct is not responding. It is still running but stuck; wait a moment, or check it with dct in a terminal.",
  windowsUnsupported: "Windows is not supported yet",
  restartWarning: "Restarting the dct daemon interrupts all sessions and then reconnects them. Continue?",
  restartConfirm: "Restart",
  startFailed: "The dct daemon could not be started: {0}",
  asking: "{0} is waiting for your answer",
  open: "Open",
  noSessions: "No sessions yet",
  noSessionsHere: "No sessions in this project ({0} in other projects). Click here to show all.",
  askingCount: "{0} waiting for you",
  pickAsking: "Open which session?",
  connecting: "Connecting to dct…",
  sessionEnded: "Session ended",
  scrolledUp: "↑ Scrolled up {0} · click here to go back down",
  scrollNewBelow: "↓ {0} new below · click here to go back down",
  daemonRestarted: "The dct daemon restarted; open session panels were closed.",
  pasteTooBig: "The pasted content is too large; nothing was sent to the session.",
  pasteImageFailed: "Could not save the pasted image; nothing was sent to the session: {0}",
  fileNotFound: "File not found: {0}",
  dropPathUnsafe: "Some file names contain a line break, control character or double quote; those paths were not sent to the session.",
  daemonRestartedRetry: "The dct daemon restarted, so this row is out of date; nothing was done. The board has been refreshed; try again on the new row.",
  daemonNoAnswer: "The dct daemon did not answer; the action may not have completed.",
  nothingToUndo: "There is no checkpoint yet; nothing to undo.",
  notAnAgentSession: "This is a shell session; it has no history to undo or compare.",
  noChanges: "No changes",
  actionDone: "Done",
  genericError: "Failed:",
  kill: "End",
  killConfirm: "End session \u201c{0}\u201d? Whatever is running in it will be killed.",
  pickProject: "Which project should the new session work in?",
  chooseFolder: "Choose folder…",
  pickProfile: "Which agent?",
  finishSetupInTerminal: "Please finish setting it up in terminal dct",
  profileNeedsSecret: "API key not set yet",
  profileNeedsDependency: "Needs {0} installed first",
  profileNotInstalled: "Not installed: {0}",
  profileNeedsSetup: "Not set up yet",
  errNoSuchProfile: "There is no agent called {0}",
  errDirNotFound: "{0} does not exist",
  errNotAGitRepo: "{0} is not a git project, so an agent cannot work there",
  errNoSuchSession: "Session {0} no longer exists",
  errNeedsRemoteLogin: "This agent is not signed in yet, and this machine has no browser to open. Run in a terminal: {0}",
  errGit: "git failed: {0}",
  errCannotStart: "{0} would not start — it may be installed incorrectly",
  errSessionEnded: "Session {0} has ended",
  errSessionStopped: "Session {0} has ended (you stopped it)",
  errSessionKilled: "Session {0} has ended (it was killed)",
  errSessionExited: "Session {0} has ended (the agent exited)",
  msgDelivered: "Delivered to {0}",
  msgQueued: "{0} is busy; the message is queued and will be typed in when it is free",
  msgOffline: "That computer is offline; nothing was sent",
  msgNoSuchMachine: "There is no such computer in the group",
  msgNoSuchMachineNamed: "There is no computer called \u201c{0}\u201d in the group",
  msgNoSuchSession: "Session {0} was not found",
  msgSessionStopped: "That session has stopped",
  msgRefused: "The other side received it but did not take it (queue full, not an agent session, or too long)",
  msgNoAnswer: "Sent, but no receipt came back; it may or may not have arrived",
  msgNotLoggedIn: "Run dct login in a terminal once before sending messages",
  msgTooLong: "The message is too long (at most 8000 characters)",
  msgBadAddress: "Bad address: {0}",
  msgPeersUnavailable: "Could not reach the other computers in the group; only this computer's sessions are listed",
  msgNoTargets: "There is no session to send a message to",
  msgPickTarget: "Which session should get the message?",
  msgPickCandidate: "There is more than one {0}; which one?",
  msgWriteTo: "Message for {0}",
  msgSending: "Sending to {0}…",
  toolMissing: "{0} was not found; install it first",
  argBadChars: "No line breaks or control characters",
  required: "Required",
  approvePick: "Which draft should be approved?",
  approveTypeIt: "Type vault:name…",
  approveConfirm: "Approve the version of \u201c{0}\u201d you just opened? It takes effect only after approval.",
  approveThisVersion: "Approve this version",
  approveNoSha: "dcv did not give this version's hash; nothing was approved.",
  dcvFailed: "dcv failed: {0}",
  positiveInt: "A positive whole number (empty = default)",
  digitsOnly: "Digits only",
  entryBad: "Write it as vault:name",
  doTarget: "What should it do (the goal)?",
  doPlatform: "Which platform?",
  otherPlatform: "Other…",
  doPlatformInput: "Platform name",
  doCampaign: "Campaign name",
  previewOnly: "Dry run only",
  forReal: "For real",
  dryRunAsk: "Dry run, or for real?",
  gameSteps: "How many moves? (empty = default)",
  demoPick: "Which demo command?",
  demoId: "Number of the demo to delete",
  searchTerm: "Search for what?",
  entryName: "vault:name",
  stateWorking: "busy",
  stateAsking: "waiting for you",
  stateIdle: "idle",
  stateStopped: "stopped",
  stateFailed: "failed",
  stateUnknown: "unknown",
};

export function t(key: MsgKey, ...args: string[]): string {
  const text = (vscode.env.language.toLowerCase().startsWith("zh") ? zh : en)[key];
  return text.replace(/\{(\d+)\}/g, (m, i: string) => args[Number(i)] ?? m);
}

/**
 * 守护进程的 `ErrorCode` → 一句给人看的话（措辞照 `src/i18n.rs::msg::error`）。
 * 认不出的码显示 `genericError` + JSON；什么值进来都不抛。
 */
export function errorText(code: unknown): string {
  if (code === "NoCheckpoint") return t("nothingToUndo");
  if (code === "NotAnAgentSession") return t("notAnAgentSession");
  if (typeof code === "object" && code !== null && !Array.isArray(code)) {
    const entries = Object.entries(code as Record<string, unknown>);
    if (entries.length === 1) {
      const [variant, v] = entries[0]!;
      const str = typeof v === "string" ? v : undefined;
      switch (variant) {
        case "NoSuchProfile":
          if (str !== undefined) return t("errNoSuchProfile", str);
          break;
        case "DirNotFound":
          if (str !== undefined) return t("errDirNotFound", str);
          break;
        case "NotAGitRepo":
          if (str !== undefined) return t("errNotAGitRepo", str);
          break;
        case "NoSuchSession":
          if (typeof v === "number") return t("errNoSuchSession", String(v));
          break;
        case "Git":
          // git 自己的 stderr 照抄（同 `src/i18n.rs`：只翻外面那半句）。
          if (str !== undefined) return t("errGit", str);
          break;
        case "CannotStart":
          if (str !== undefined) return t("errCannotStart", str);
          break;
        case "NeedsRemoteLogin": {
          const cmd = (v as { command?: unknown } | null)?.command;
          if (Array.isArray(cmd) && cmd.every((c) => typeof c === "string")) return t("errNeedsRemoteLogin", cmd.join(" "));
          break;
        }
        case "Mesh":
          return meshProblemText(v);
        case "SessionEnded": {
          const e = v as { id?: unknown; how?: unknown } | null;
          if (typeof e === "object" && e !== null && typeof e.id === "number") {
            const id = String(e.id);
            if (e.how === "StoppedByUser") return t("errSessionStopped", id);
            if (e.how === "Killed") return t("errSessionKilled", id);
            if (e.how === "ExitedOnItsOwn") return t("errSessionExited", id);
            return t("errSessionEnded", id);
          }
          break;
        }
      }
    }
  }
  return `${t("genericError")} ${safeJson(code)}`;
}

/** `MeshProblem`（`src/proto.rs`）翻成一句话；认不出的照 `errorText` 退回「操作失败：JSON」。 */
export function meshProblemText(p: unknown): string {
  if (p === "NotLoggedIn") return t("msgNotLoggedIn");
  if (p === "TooLong") return t("msgTooLong");
  if (typeof p === "object" && p !== null && !Array.isArray(p)) {
    const entries = Object.entries(p as Record<string, unknown>);
    if (entries.length === 1) {
      const [variant, v] = entries[0]!;
      if (variant === "BadAddress" && typeof v === "string") return t("msgBadAddress", v);
      if (variant === "NoSuchMachine" && typeof v === "string") return t("msgNoSuchMachineNamed", v);
    }
  }
  return `${t("genericError")} ${safeJson(p)}`;
}

function safeJson(v: unknown): string {
  try {
    return JSON.stringify(v) ?? String(v);
  } catch {
    try {
      return String(v);
    } catch {
      return "?";
    }
  }
}
