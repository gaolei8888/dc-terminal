// 会话页（webview）和插件主进程之间的消息。两边都只认 `type` 字段区分。
// 这个文件只放类型，两边打包时都不带运行时代码。

/** 页面 → 主进程。 */
export type ToHost =
  /** 页面（重新）加载好了，xterm 已按页面大小算出行列。每次页面从隐藏变可见都会重发。 */
  | { type: "ready"; rows: number; cols: number }
  /** FitAddon 算出的行列变了。 */
  | { type: "resize"; rows: number; cols: number }
  /** xterm `onData` 给的字节，原样送进会话。 */
  | { type: "input"; data: string }
  /** 滚轮一格；`col`/`row` 是鼠标所在格，0 起算（同终端版 `handle_mouse`）。 */
  | { type: "wheel"; up: boolean; col: number; row: number; shift: boolean; alt: boolean; ctrl: boolean };

/** 主进程 → 页面。 */
export type ToWebview =
  /** 整屏重画用的 ANSI（`screenToAnsi` 的输出）。 */
  | { type: "screen"; ansi: string }
  /** 会话结束：页面顶上显示 `text`。 */
  | { type: "ended"; text: string };
