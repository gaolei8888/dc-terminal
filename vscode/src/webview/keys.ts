// 会话页里一个键归谁：VS Code 还是会话里的 agent。
//
// ⛔ 这里只决定「谁来处理」，不翻译字节。留给 agent 的键，字节照样来自 xterm `onData`。
//
// 用法：`term.attachCustomKeyEventHandler((e) => !keyGoesToVSCode(e, platform))`——
// 返回 false 时 xterm 不处理也不 preventDefault，键冒泡出去由 VS Code 处理
// （Cmd+P 开快速打开、Cmd+C/Cmd+V 走 VS Code 的复制/粘贴，再回到页面变成 copy/paste 事件）。

export interface KeyLike {
  key: string;
  metaKey: boolean;
  ctrlKey: boolean;
  shiftKey: boolean;
  altKey: boolean;
}

/**
 * macOS：带 Cmd 的都给 VS Code（Ctrl 组合是终端里的控制键，留给 agent）。
 * Linux：Ctrl+Shift 组合给 VS Code（同 VS Code 自带终端的习惯），其余留给 agent。
 */
export function keyGoesToVSCode(e: KeyLike, platform: "darwin" | "linux"): boolean {
  if (platform === "darwin") return e.metaKey;
  return e.ctrlKey && e.shiftKey;
}
