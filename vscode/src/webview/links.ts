// 会话页里「点路径打开文件」：从一行文字里找出路径（纯函数，页面和测试共用），
// 以及把「字符串下标」换成 xterm 的「格子列」（宽字符一个占两格）。
// 不认 URL（`http://`、`https://` 归 xterm 的 web-links）。

export interface PathHit {
  /** 在行文字里的 UTF-16 下标，`end` 不含。 */
  start: number;
  end: number;
  path: string;
  line?: number;
  col?: number;
}

const EXTENSIONS = new Set(
  (
    "ts tsx js jsx mjs cjs json jsonc md mdx rs py go java kt kts swift c h cc cpp hpp cs rb php sh zsh bash fish " +
    "toml yaml yml txt html htm css scss less vue svelte lock sql xml ini cfg conf env log csv " +
    "png jpg jpeg gif webp svg bmp ico pdf"
  ).split(" "),
);

// 一段「像路径的字」：不含空白、引号、括号、分隔符和中日文标点。
const TOKEN = /[^\s"'`<>()[\]{}|,;，。；：！？、（）「」『』【】《》“”‘’]+/g;
const TRAILING_PUNCT = /[.,:;!?]+$/;
const LEADING_NON_ASCII = /^[^\x00-\x7f]+/;
const WORD = /\S+/g;

function hasKnownExtension(path: string): boolean {
  const base = path.slice(path.lastIndexOf("/") + 1);
  const dot = base.lastIndexOf(".");
  return (dot > 0 || (dot === 0 && base.length > 1 && path.includes("/"))) && EXTENSIONS.has(base.slice(dot + 1).toLowerCase());
}

function looksLikePath(path: string): boolean {
  if (path.startsWith("/")) {
    // `/help`、`/clear` 这类斜杠命令不算：要有第二段，或者带已知扩展名。
    if (path.length < 2 || path.startsWith("//")) return false;
    return path.indexOf("/", 1) > 0 || hasKnownExtension(path);
  }
  if (path.startsWith("~/")) return path.length > 2;
  if (path.startsWith("./") || path.startsWith("../")) return path.replace(/^(\.\.?\/)+/, "") !== "";
  return path.includes("/") && hasKnownExtension(path);
}

/** 一行里所有认得出的路径，按出现顺序。 */
export function findPaths(line: string): PathHit[] {
  // 先按空白切词：词里带 `://` 的整词都不看（URL 被逗号等切开的后半截也是 URL 的一部分）。
  const urlSpans: [number, number][] = [];
  for (const w of line.matchAll(WORD)) {
    if (w[0].includes("://")) urlSpans.push([w.index, w.index + w[0].length]);
  }
  const hits: PathHit[] = [];
  for (const m of line.matchAll(TOKEN)) {
    let start = m.index;
    if (urlSpans.some(([a, b]) => start >= a && start < b)) continue;
    let text = m[0];
    const lead = LEADING_NON_ASCII.exec(text);
    if (lead !== null) {
      start += lead[0].length;
      text = text.slice(lead[0].length);
    }
    text = text.replace(TRAILING_PUNCT, "");
    let lineNo: number | undefined;
    let colNo: number | undefined;
    const pos = /^(.*?):(\d{1,7})(?::(\d{1,7}))?$/.exec(text);
    if (pos !== null) {
      text = pos[1]!;
      lineNo = Number(pos[2]);
      colNo = pos[3] === undefined ? undefined : Number(pos[3]);
    }
    if (!looksLikePath(text)) continue;
    const hit: PathHit = { start, end: 0, path: text };
    hit.end = start + text.length + (pos === null ? 0 : pos[0].length - pos[1]!.length);
    if (lineNo !== undefined && lineNo > 0) {
      hit.line = lineNo;
      if (colNo !== undefined && colNo > 0) hit.col = colNo;
    }
    hits.push(hit);
  }
  return hits;
}

export interface CellInfo {
  chars: string;
  width: number;
}

export interface LineMap {
  text: string;
  /** 字符串下标 → 该字符所在格子的起始列（0 起算）。 */
  startCol: number[];
  /** 字符串下标 → 该字符占的最后一格的列（0 起算，含）。 */
  endCol: number[];
}

/**
 * xterm 一行的格子 → 文字 + 下标到列的映射。宽字符占两格：第二格 `width` 为 0、不出字；
 * 空格子（`chars` 为空）按一个空格算；代理对字符的两个 UTF-16 单元指向同一格。
 */
export function buildLineMap(cells: readonly CellInfo[]): LineMap {
  let text = "";
  const startCol: number[] = [];
  const endCol: number[] = [];
  cells.forEach((cell, col) => {
    if (cell.width === 0) return;
    const chars = cell.chars === "" ? " " : cell.chars;
    for (let i = 0; i < chars.length; i++) {
      startCol.push(col);
      endCol.push(col + cell.width - 1);
    }
    text += chars;
  });
  return { text, startCol, endCol };
}

export type OpenPathOn = "cmdClick" | "click";

/** 点路径要不要打开：`click` 随便点；`cmdClick` 要按住 Cmd（macOS）/ Ctrl（其他），同 VS Code 终端。 */
export function shouldOpenPath(mode: OpenPathOn, ev: { metaKey: boolean; ctrlKey: boolean }, isMac: boolean): boolean {
  return mode === "click" || (isMac ? ev.metaKey : ev.ctrlKey);
}
