// 会话页里跑的代码：一个 xterm.js，画主进程送来的 ANSI，把按键字节和滚轮送回去。
// 尽量薄：要判断的事（发什么请求、会话结束没）都在主进程 src/sessionPanel.ts 里。
//
// ⛔ 字节只来自 xterm `onData`，这里没有按键翻译表。
// ⛔ xterm 的高度必须等于守护进程的屏幕行数：渲染按绝对行号摆每一行，多出的行会盖掉最后一行。
//    所以 FitAddon 一算出新行列就告诉主进程（主进程发 `Resize`）。
// ⛔ 复制 / 粘贴 / 拖放都在 document 的捕获阶段截下来、preventDefault + stopImmediatePropagation：
//    xterm 自己在 textarea 上也听 paste/copy，放过去的话它会按自己（错的）括号粘贴状态再贴一遍。
//    这里只把原始内容交给主进程，送不送、怎么送由主进程（`sessionPanel.ts`）判断。

import "@xterm/xterm/css/xterm.css";
import { FitAddon } from "@xterm/addon-fit";
import { Terminal } from "@xterm/xterm";
import { MAX_IMAGE_BYTES, MAX_PASTE_CHARS, pickPaste } from "./clipboard";
import { keyGoesToVSCode } from "./keys";
import { buildLineMap, findPaths, shouldOpenPath, type OpenPathOn } from "./links";
import type { ToHost, ToWebview } from "./messages";
import { WheelAccumulator } from "./wheel";

declare function acquireVsCodeApi(): { postMessage(message: unknown): void };

const vscodeApi = acquireVsCodeApi();
const post = (m: ToHost): void => vscodeApi.postMessage(m);

const body = document.body;
const host = document.getElementById("term") as HTMLElement;
const banner = document.getElementById("banner") as HTMLElement;
const scrollbar = document.getElementById("scrollbar") as HTMLElement;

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

// 键分配：归 VS Code 的键 xterm 不碰（返回 false 时 xterm 不处理也不 preventDefault），
// 由 VS Code 处理；Cmd+C / Cmd+V 经 VS Code 回到本页，变成下面的 copy / paste 事件。
const platform = body.dataset.platform === "darwin" ? "darwin" : "linux";
term.attachCustomKeyEventHandler((ev) => !keyGoesToVSCode(ev, platform));

// 复制：有选中才复制，交给主进程写进 VS Code 剪贴板；没选中什么都不做。
document.addEventListener(
  "copy",
  (ev) => {
    ev.preventDefault();
    ev.stopImmediatePropagation();
    const text = term.getSelection();
    if (text !== "") post({ type: "copy", text });
  },
  true,
);

// 粘贴：有图以图为准，否则整段文字一次送。
document.addEventListener(
  "paste",
  (ev) => {
    ev.preventDefault();
    ev.stopImmediatePropagation();
    const data = ev.clipboardData;
    if (data === null) return;
    const items = [...data.items];
    const pick = pickPaste(items);
    if (pick.kind === "image") {
      const file = items[pick.index]?.getAsFile();
      if (file) {
        if (file.size > MAX_IMAGE_BYTES) return post({ type: "pasteTooBig" });
        void file.arrayBuffer().then(
          (buf) => post({ type: "pasteImage", bytes: new Uint8Array(buf) }),
          () => undefined,
        );
        return;
      }
    }
    const text = data.getData("text/plain");
    if (text === "") return;
    if (text.length > MAX_PASTE_CHARS) return post({ type: "pasteTooBig" });
    post({ type: "pasteText", text });
  },
  true,
);

// 拖文件进来：只认拖放数据里的 file URI（页面拿不到 File 的本机路径），主进程转路径。
// VS Code 里往 webview 里拖要按住 Shift，否则拖放被编辑器区接走。
const uriListOf = (data: DataTransfer | null): string =>
  data === null ? "" : data.getData("text/uri-list") || data.getData("application/vnd.code.uri-list");
document.addEventListener(
  "dragover",
  (ev) => {
    ev.preventDefault();
    if (ev.dataTransfer) ev.dataTransfer.dropEffect = "copy";
  },
  true,
);
document.addEventListener(
  "drop",
  (ev) => {
    ev.preventDefault();
    ev.stopImmediatePropagation();
    const uriList = uriListOf(ev.dataTransfer);
    if (uriList !== "") post({ type: "drop", uriList });
    term.focus();
  },
  true,
);

// 点屏幕上的路径：按格子（不是字符串下标）算链接范围，宽字符才对得上。
// 只把原文交给主进程，解析、核实存在、打开都在那边。
// 默认 cmdClick（同 VS Code 终端）；主进程在 `ready` 后和设置改变时发 `config` 来更新。
let openPathOn: OpenPathOn = "cmdClick";
const isMac = /Mac/i.test(navigator.platform);
term.registerLinkProvider({
  provideLinks(y, callback) {
    const bufLine = term.buffer.active.getLine(y - 1);
    if (bufLine === undefined) return callback(undefined);
    const cells = [];
    for (let x = 0; x < bufLine.length; x++) {
      const cell = bufLine.getCell(x);
      cells.push({ chars: cell?.getChars() ?? "", width: cell?.getWidth() ?? 1 });
    }
    const map = buildLineMap(cells);
    const links = findPaths(map.text).map((hit) => ({
      text: map.text.slice(hit.start, hit.end),
      range: {
        start: { x: (map.startCol[hit.start] ?? 0) + 1, y },
        end: { x: (map.endCol[hit.end - 1] ?? 0) + 1, y },
      },
      activate: (ev: MouseEvent) => {
        if (shouldOpenPath(openPathOn, ev, isMac)) post({ type: "openPath", path: hit.path, line: hit.line, col: hit.col });
      },
    }));
    callback(links.length > 0 ? links : undefined);
  },
});

window.addEventListener("message", (event: MessageEvent<ToWebview>) => {
  const m = event.data;
  if (m.type === "screen") {
    term.write(m.ansi);
  } else if (m.type === "ended") {
    banner.textContent = m.text;
    banner.style.display = "block";
  } else if (m.type === "config") {
    openPathOn = m.openPathOn === "click" ? "click" : "cmdClick";
  } else if (m.type === "scroll") {
    // 提示条出现 / 收起会改变终端区高度：ResizeObserver 会重新算行列并告诉主进程。
    scrollbar.textContent = m.text ?? "";
    scrollbar.style.display = m.text === undefined ? "none" : "block";
  }
});

// 点「已往上翻」那一条（或在它上面按回车 / 空格）→ 回到底部。
const toBottom = (): void => {
  post({ type: "scrollBottom" });
  term.focus();
};
scrollbar.addEventListener("click", toBottom);
scrollbar.addEventListener("keydown", (ev) => {
  if (ev.key === "Enter" || ev.key === " ") {
    ev.preventDefault();
    toBottom();
  }
});

term.focus();
