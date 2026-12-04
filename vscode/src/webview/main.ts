// 会话页里跑的代码：一个 xterm.js，画主进程送来的 ANSI，把按键字节和滚轮送回去。
// 尽量薄：要判断的事（发什么请求、会话结束没）都在主进程 src/sessionPanel.ts 里。
//
// ⛔ 字节只来自 xterm `onData`，这里没有按键翻译表。
// ⛔ xterm 的高度必须等于守护进程的屏幕行数：渲染按绝对行号摆每一行，多出的行会盖掉最后一行。
//    所以 FitAddon 一算出新行列就告诉主进程（主进程发 `Resize`）。
// 键分配 / 复制 / 粘贴是 Task 6 的事；`attachCustomKeyEventHandler` 留给它。

import "@xterm/xterm/css/xterm.css";
import { FitAddon } from "@xterm/addon-fit";
import { Terminal } from "@xterm/xterm";
import type { ToHost, ToWebview } from "./messages";
import { WheelAccumulator } from "./wheel";

declare function acquireVsCodeApi(): { postMessage(message: unknown): void };

const vscodeApi = acquireVsCodeApi();
const post = (m: ToHost): void => vscodeApi.postMessage(m);

const body = document.body;
const host = document.getElementById("term") as HTMLElement;
const banner = document.getElementById("banner") as HTMLElement;

const css = getComputedStyle(body);
const cssVar = (name: string): string | undefined => css.getPropertyValue(name).trim() || undefined;

const term = new Terminal({
  allowProposedApi: false,
  // 历史归守护进程管（滚轮走 `Scroll`），xterm 自己不留。
  scrollback: 0,
  fontFamily: body.dataset.fontFamily || "monospace",
  fontSize: Number(body.dataset.fontSize) || 14,
  cursorBlink: false,
  theme: {
    background: cssVar("--vscode-terminal-background") ?? cssVar("--vscode-editor-background"),
    foreground: cssVar("--vscode-terminal-foreground") ?? cssVar("--vscode-editor-foreground"),
    cursor: cssVar("--vscode-terminalCursor-foreground"),
    selectionBackground: cssVar("--vscode-terminal-selectionBackground"),
  },
});
const fit = new FitAddon();
term.loadAddon(fit);
term.open(host);
fit.fit();

post({ type: "ready", rows: term.rows, cols: term.cols });
term.onResize(({ rows, cols }) => post({ type: "resize", rows, cols }));
// 字体可能在第一次 fit 之后才加载好：格子大小变了但容器没变，ResizeObserver 不会触发。
// 加载完再算一次；行列变了 onResize 会告诉主进程。
void document.fonts.ready.then(() => fit.fit());
term.onData((data) => post({ type: "input", data }));

// 页面大小变了 → 重新算行列（一帧里只算一次）。
let fitQueued = false;
new ResizeObserver(() => {
  if (fitQueued) return;
  fitQueued = true;
  requestAnimationFrame(() => {
    fitQueued = false;
    fit.fit();
  });
}).observe(host);

// 滚轮：xterm 自己不滚（返回 false），按格数告诉主进程，带上鼠标所在格（0 起算）。
const wheel = new WheelAccumulator();
term.attachCustomWheelEventHandler((ev) => {
  const screen = host.querySelector(".xterm-screen");
  if (!(screen instanceof HTMLElement) || term.rows === 0 || term.cols === 0) return false;
  const rect = screen.getBoundingClientRect();
  const rowPx = rect.height / term.rows;
  const colPx = rect.width / term.cols;
  const notches = wheel.push(ev.deltaY, ev.deltaMode, rowPx, term.rows);
  if (notches === 0) return false;
  const clamp = (v: number, max: number): number => Math.min(Math.max(v, 0), max);
  const col = clamp(Math.floor((ev.clientX - rect.left) / colPx), term.cols - 1);
  const row = clamp(Math.floor((ev.clientY - rect.top) / rowPx), term.rows - 1);
  // 一次事件最多算 5 格，免得一甩把队列塞满。
  for (let i = 0; i < Math.min(Math.abs(notches), 5); i++) {
    post({ type: "wheel", up: notches < 0, col, row, shift: ev.shiftKey, alt: ev.altKey, ctrl: ev.ctrlKey });
  }
  return false;
});

window.addEventListener("message", (event: MessageEvent<ToWebview>) => {
  const m = event.data;
  if (m.type === "screen") {
    term.write(m.ansi);
  } else if (m.type === "ended") {
    banner.textContent = m.text;
    banner.style.display = "block";
  }
});

term.focus();
