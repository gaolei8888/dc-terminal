import type { ScreenColor, ScreenSpan } from "../protocol";

/** 守护进程的行是满宽的（空格补齐），所以每行自己用 CUP 定位，不发 CRLF / EL，避免待换行状态吃掉末字符。 */
export interface ScreenLike {
  lines: ScreenSpan[][];
  cursor: [number, number];
  cursor_hidden?: boolean;
}

const ESC = "\x1b[";

function color(c: ScreenColor, base: 38 | 48): string | null {
  if (c === "Default") return null;
  if ("Idx" in c) return `${base};5;${c.Idx}`;
  return `${base};2;${c.Rgb[0]};${c.Rgb[1]};${c.Rgb[2]}`;
}

function sgr(span: ScreenSpan): string {
  const s = span.style;
  const parts = ["0"];
  if (s.bold) parts.push("1");
  if (s.italic) parts.push("3");
  if (s.underline) parts.push("4");
  if (s.inverse) parts.push("7");
  const fg = color(s.fg, 38);
  if (fg) parts.push(fg);
  const bg = color(s.bg, 48);
  if (bg) parts.push(bg);
  return `${ESC}${parts.join(";")}m`;
}

/**
 * `rows` = xterm 现在的行数。⛔ 每一行自己已经 2K 清过；只有画的行数比终端少时才在下面补 CUP + ED。
 * 行数相等时 CUP 到 rows+1 会被 xterm 夹到最后一行，ED 就把刚画好的最后一行擦掉。
 */
export function screenToAnsi(s: ScreenLike, rows: number): string {
  let out = "";
  s.lines.forEach((line, r) => {
    out += `${ESC}${r + 1};1H${ESC}0m${ESC}2K`;
    for (const span of line) out += sgr(span) + span.text;
  });
  if (s.lines.length < rows) out += `${ESC}${s.lines.length + 1};1H${ESC}0m${ESC}J`;
  out += `${ESC}${s.cursor[0] + 1};${s.cursor[1] + 1}H`;
  out += s.cursor_hidden ? `${ESC}?25l` : `${ESC}?25h`;
  return out;
}
