import * as vscode from "vscode";

// 所有用户可见文案放这一处。中文为主，`vscode.env.language` 不以 zh 开头时用英文。
// `{0}` 是 `t()` 的参数占位。
const zh = {
  daemonDown: "dct 守护进程没有运行。在终端里执行 dct 启动它。",
  versionMismatch: "dct 守护进程的协议版本和插件对不上。在终端里执行 dct restart。",
  asking: "{0} 在等你回答",
  open: "打开",
  noSessions: "还没有会话",
  connecting: "正在连接 dct…",
  sessionEnded: "会话已结束",
  daemonRestarted: "dct 守护进程重启过，打开着的会话页已关掉。",
  pasteTooBig: "要粘贴的内容太大，没有送进会话。",
  pasteImageFailed: "图片没存下来，没有送进会话：{0}",
  fileNotFound: "找不到文件：{0}",
  dropPathUnsafe: "有文件名里带换行、控制字符或双引号，这些路径没有送进会话。",
} as const;

export type MsgKey = keyof typeof zh;

const en: Record<MsgKey, string> = {
  daemonDown: "The dct daemon is not running. Run dct in a terminal to start it.",
  versionMismatch: "The dct daemon speaks a different protocol version than this extension. Run dct restart in a terminal.",
  asking: "{0} is waiting for your answer",
  open: "Open",
  noSessions: "No sessions yet",
  connecting: "Connecting to dct…",
  sessionEnded: "Session ended",
  daemonRestarted: "The dct daemon restarted; open session panels were closed.",
  pasteTooBig: "The pasted content is too large; nothing was sent to the session.",
  pasteImageFailed: "Could not save the pasted image; nothing was sent to the session: {0}",
  fileNotFound: "File not found: {0}",
  dropPathUnsafe: "Some file names contain a line break, control character or double quote; those paths were not sent to the session.",
};

export function t(key: MsgKey, ...args: string[]): string {
  const text = (vscode.env.language.toLowerCase().startsWith("zh") ? zh : en)[key];
  return text.replace(/\{(\d+)\}/g, (m, i: string) => args[Number(i)] ?? m);
}
