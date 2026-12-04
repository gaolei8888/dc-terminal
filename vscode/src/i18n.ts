import * as vscode from "vscode";

// 所有用户可见文案放这一处。中文为主，`vscode.env.language` 不以 zh 开头时用英文。
const zh = {
  daemonDown: "dct 守护进程没有运行。在终端里执行 dct 启动它。",
  versionMismatch: "dct 守护进程的协议版本和插件对不上。在终端里执行 dct restart。",
} as const;

export type MsgKey = keyof typeof zh;

const en: Record<MsgKey, string> = {
  daemonDown: "The dct daemon is not running. Run dct in a terminal to start it.",
  versionMismatch: "The dct daemon speaks a different protocol version than this extension. Run dct restart in a terminal.",
};

export function t(key: MsgKey): string {
  return (vscode.env.language.toLowerCase().startsWith("zh") ? zh : en)[key];
}
