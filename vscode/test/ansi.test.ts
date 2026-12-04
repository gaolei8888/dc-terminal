import { screenToAnsi } from "../src/webview/ansi";
import type { ScreenSpan, ScreenStyle } from "../src/protocol";

const plain: ScreenStyle = {
  fg: "Default",
  bg: "Default",
  bold: false,
  italic: false,
  underline: false,
  inverse: false,
};
const span = (text: string, style: Partial<ScreenStyle> = {}): ScreenSpan => ({
  text,
  style: { ...plain, ...style },
});
const render = (lines: ScreenSpan[][], cursor: [number, number] = [0, 0], hidden = false, rows = 24) =>
  screenToAnsi({ lines, cursor, cursor_hidden: hidden }, rows);

describe("screenToAnsi", () => {
  it("emits plain text with a bare reset and no color codes", () => {
    const out = render([[span("hi")]]);
    expect(out).toContain("\x1b[1;1H\x1b[0m\x1b[2K\x1b[0mhi");
    expect(out).not.toContain("38;");
    expect(out).not.toContain("48;");
  });

  it("maps Idx fg and bg", () => {
    expect(render([[span("a", { fg: { Idx: 1 } })]])).toContain("\x1b[0;38;5;1ma");
    expect(render([[span("a", { bg: { Idx: 200 } })]])).toContain("\x1b[0;48;5;200ma");
  });

  it("maps Rgb fg and bg", () => {
    expect(render([[span("a", { bg: { Rgb: [1, 2, 3] } })]])).toContain("\x1b[0;48;2;1;2;3ma");
    expect(render([[span("a", { fg: { Rgb: [4, 5, 6] } })]])).toContain("\x1b[0;38;2;4;5;6ma");
  });

  it("maps attributes", () => {
    expect(render([[span("a", { bold: true })]])).toContain("\x1b[0;1ma");
    expect(render([[span("a", { italic: true })]])).toContain("\x1b[0;3ma");
    expect(render([[span("a", { underline: true })]])).toContain("\x1b[0;4ma");
    expect(render([[span("a", { inverse: true })]])).toContain("\x1b[0;7ma");
  });

  it("combines everything in one sequence", () => {
    const out = render([[span("a", { bold: true, fg: { Idx: 1 }, bg: { Rgb: [1, 2, 3] }, inverse: true })]]);
    expect(out).toContain("\x1b[0;1;7;38;5;1;48;2;1;2;3ma");
  });

  it("resets before every span", () => {
    const out = render([[span("a", { bold: true }), span("b")]]);
    expect(out).toContain("\x1b[0;1ma\x1b[0mb");
  });

  it("positions each row itself and never uses CRLF or clear-screen", () => {
    const out = render([[span("one")], [span("two")], [span("three")]]);
    expect(out).toContain("\x1b[1;1H");
    expect(out).toContain("\x1b[2;1H");
    expect(out).toContain("\x1b[3;1H");
    expect(out).not.toContain("\r\n");
    expect(out).not.toContain("\x1b[2J");
    expect(out).not.toContain("\x1b[K");
  });

  it("renders a full-width line and the next line at their own positions", () => {
    const full = "x".repeat(80);
    const out = render([[span(full)], [span("next")]]);
    expect(out).toContain(`\x1b[1;1H\x1b[0m\x1b[2K\x1b[0m${full}\x1b[2;1H\x1b[0m\x1b[2K\x1b[0mnext`);
  });

  it("clears leftover rows after the last line", () => {
    const out = render([[span("a")], [span("b")]], [0, 0]);
    expect(out).toContain("b\x1b[3;1H\x1b[0m\x1b[J");
  });

  it("a screen as tall as the terminal emits no trailing erase (it would wipe the last row)", () => {
    const out = render([[span("a")], [span("b")]], [0, 0], false, 2);
    expect(out).not.toContain("\x1b[J");
    expect(out).not.toContain("\x1b[3;1H");
  });

  it("empty lines still clears below and places cursor", () => {
    expect(render([], [0, 0], false)).toBe("\x1b[1;1H\x1b[0m\x1b[J\x1b[1;1H\x1b[?25h");
  });

  it("places a zero-based cursor one-based, hidden or shown", () => {
    expect(render([[span("a")]], [4, 7], true).endsWith("\x1b[5;8H\x1b[?25l")).toBe(true);
    expect(render([[span("a")]], [4, 7], false).endsWith("\x1b[5;8H\x1b[?25h")).toBe(true);
  });
});

describe("screenToAnsi through a real (headless) xterm", () => {
  const feed = async (rows: number, ansi: string, before = ""): Promise<string[]> => {
    const { Terminal } = await import("@xterm/headless");
    const term = new Terminal({ rows, cols: 10, allowProposedApi: true, scrollback: 0 });
    await new Promise<void>((r) => term.write(before + ansi, r));
    const buf = term.buffer.active;
    const out: string[] = [];
    for (let y = 0; y < rows; y++) out.push(buf.getLine(y)?.translateToString(true) ?? "");
    term.dispose();
    return out;
  };

  it("keeps the bottom row when the screen fills the terminal", async () => {
    const out = await feed(3, screenToAnsi({ lines: [[span("one")], [span("two")], [span("three")]], cursor: [0, 0] }, 3));
    expect(out).toEqual(["one", "two", "three"]);
  });

  it("still clears leftover rows below a shorter screen", async () => {
    const out = await feed(3, screenToAnsi({ lines: [[span("a")]], cursor: [0, 0] }, 3), "x\r\ny\r\nz");
    expect(out).toEqual(["a", "", ""]);
  });
});
