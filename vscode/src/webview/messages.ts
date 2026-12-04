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
  | { type: "wheel"; up: boolean; col: number; row: number; shift: boolean; alt: boolean; ctrl: boolean }
  /** 复制：xterm 里选中的文字，主进程写进 VS Code 剪贴板。 */
  | { type: "copy"; text: string }
  /** 粘贴文字：剪贴板里的整段 `text/plain`，一次送进会话，不拆。 */
  | { type: "pasteText"; text: string }
  /** 粘贴图片：剪贴板里那张图的字节；主进程存成文件、把路径送进会话。 */
  | { type: "pasteImage"; bytes: Uint8Array }
  /** 页面那边就已经超过上限的粘贴（图太大不读、字太长不发）：主进程只负责告诉用户。 */
  | { type: "pasteTooBig" }
  /** 拖进来的文件：拖放数据里的 `text/uri-list` 原文，主进程转成本机路径。 */
  | { type: "drop"; uriList: string }
  /** 点了「已往上翻」那一条：回到底部。 */
  | { type: "scrollBottom" }
  /** 点了屏幕上的一个路径：`path` 是屏幕上的原文（可相对、可带 `~`），主进程解析、核实存在后才打开。 */
  | { type: "openPath"; path: string; line?: number; col?: number };

/** 主进程 → 页面。 */
export type ToWebview =
  /** 整屏重画用的 ANSI（`screenToAnsi` 的输出）。 */
  | { type: "screen"; ansi: string }
  /** 会话结束：页面顶上显示 `text`。 */
  | { type: "ended"; text: string }
  /** 在看历史：显示 `text`（点了回到底部）；没有 `text` = 已在底部，收起。 */
  | { type: "scroll"; text?: string }
  /** 设置 `dct.openPathOn`：页面每次加载（`ready` 之后）和设置改变时各发一次。 */
  | { type: "config"; openPathOn: "cmdClick" | "click" };
