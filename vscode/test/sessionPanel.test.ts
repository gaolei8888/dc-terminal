import { mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import * as vscode from "vscode";
import { DaemonConnection, DaemonDownError, DaemonError, Emitter } from "../src/daemon";
import { startFakeDaemon } from "./fakeDaemon";
import type { Request, Response, ScreenResp, ScrollState } from "../src/protocol";
import { ScreenPoller, SessionPanel, isSessionGone, wheelRequest, type PanelConnection } from "../src/sessionPanel";
import { WheelAccumulator } from "../src/webview/wheel";
import { pathAsInput } from "../src/paste";
import { MAX_IMAGE_BYTES, MAX_PASTE_CHARS } from "../src/webview/clipboard";

// 测试桩里的会话页替身（见 test/vscode-stub.ts）。
const stub = vscode as unknown as {
  createdPanels: {
    title: string;
    visible: boolean;
    disposed: boolean;
    reveals: number;
    webview: { html: string; posted: unknown[]; send(m: unknown): void };
    dispose(): void;
    setVisible(v: boolean): void;
  }[];
  Uri: { file(p: string): vscode.Uri };
};

const screen = (state: ScreenResp["state"] = "Idle", extra: Partial<ScreenResp> = {}): ScreenResp => ({
  lines: [[{ text: "hi", style: { fg: "Default", bg: "Default", bold: false, italic: false, underline: false, inverse: false } }]],
  cursor: [0, 2],
  state,
  ...extra,
});

const flush = async () => {
  for (let i = 0; i < 10; i++) await Promise.resolve();
};

/** 可控的 fetch：每次调用返回一个由测试决定何时结束的 promise。 */
function controlledFetch() {
  const pending: { resolve(s: ScreenResp): void; reject(e: unknown): void }[] = [];
  const fetch = vi.fn(
    () =>
      new Promise<ScreenResp>((resolve, reject) => {
        pending.push({ resolve, reject });
      }),
  );
  return { fetch, pending };
}

describe("ScreenPoller", () => {
  beforeEach(() => vi.useFakeTimers());
  afterEach(() => vi.useRealTimers());

  it("fetches right away, then every 60ms after the previous one came back", async () => {
    const { fetch, pending } = controlledFetch();
    const draw = vi.fn();
    const p = new ScreenPoller(fetch, draw);
    p.start();
    await vi.advanceTimersByTimeAsync(0);
    expect(fetch).toHaveBeenCalledTimes(1);
    pending[0]!.resolve(screen());
    await flush();
    expect(draw).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(59);
    expect(fetch).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(1);
    expect(fetch).toHaveBeenCalledTimes(2);
    p.stop();
  });

  it("never overlaps: no second fetch while the first is still out", async () => {
    const { fetch, pending } = controlledFetch();
    const p = new ScreenPoller(fetch, vi.fn());
    p.start();
    await vi.advanceTimersByTimeAsync(1000);
    expect(fetch).toHaveBeenCalledTimes(1);
    // 停了又开（面板藏起又露出）时第一次还没回来：也不能多发一个。
    p.stop();
    p.start();
    await vi.advanceTimersByTimeAsync(1000);
    expect(fetch).toHaveBeenCalledTimes(1);
    pending[0]!.resolve(screen());
    await flush();
    await vi.advanceTimersByTimeAsync(60);
    expect(fetch).toHaveBeenCalledTimes(2);
    p.stop();
  });

  it("stops fetching after stop(), and does not draw a late answer", async () => {
    const { fetch, pending } = controlledFetch();
    const draw = vi.fn();
    const p = new ScreenPoller(fetch, draw);
    p.start();
    await vi.advanceTimersByTimeAsync(0);
    p.stop();
    pending[0]!.resolve(screen());
    await flush();
    await vi.advanceTimersByTimeAsync(1000);
    expect(fetch).toHaveBeenCalledTimes(1);
    expect(draw).not.toHaveBeenCalled();
  });

  it("draws the last screen and ends when state is Stopped", async () => {
    const fetch = vi.fn(async () => screen("Stopped"));
    const draw = vi.fn();
    const ended = vi.fn();
    const p = new ScreenPoller(fetch, draw, 60, ended);
    p.start();
    await vi.advanceTimersByTimeAsync(0);
    expect(draw).toHaveBeenCalledTimes(1);
    expect(ended).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(1000);
    expect(fetch).toHaveBeenCalledTimes(1);
    // 结束之后 start 也不再起来。
    p.start();
    await vi.advanceTimersByTimeAsync(1000);
    expect(fetch).toHaveBeenCalledTimes(1);
    expect(ended).toHaveBeenCalledTimes(1);
  });

  it.each([
    ["SessionEnded object", { SessionEnded: { id: 3 } }],
    ["NoSuchSession object", { NoSuchSession: 3 }],
    ["SessionEnded bare", "SessionEnded"],
  ])("ends when the fetch is refused with %s", async (_name, code) => {
    const fetch = vi.fn(async (): Promise<ScreenResp> => {
      throw new DaemonError(code);
    });
    const draw = vi.fn();
    const ended = vi.fn();
    const p = new ScreenPoller(fetch, draw, 60, ended);
    p.start();
    await vi.advanceTimersByTimeAsync(1000);
    expect(fetch).toHaveBeenCalledTimes(1);
    expect(ended).toHaveBeenCalledTimes(1);
    expect(draw).not.toHaveBeenCalled();
  });

  it("keeps going on other errors and retries next tick", async () => {
    let n = 0;
    const fetch = vi.fn(async (): Promise<ScreenResp> => {
      n += 1;
      if (n === 1) throw new DaemonDownError();
      if (n === 2) throw new DaemonError({ Busy: null });
      return screen();
    });
    const draw = vi.fn();
    const ended = vi.fn();
    const p = new ScreenPoller(fetch, draw, 60, ended);
    p.start();
    await vi.advanceTimersByTimeAsync(0);
    await vi.advanceTimersByTimeAsync(60);
    await vi.advanceTimersByTimeAsync(60);
    expect(fetch).toHaveBeenCalledTimes(3);
    expect(draw).toHaveBeenCalledTimes(1);
    expect(ended).not.toHaveBeenCalled();
    p.stop();
  });
});

describe("isSessionGone", () => {
  it("only matches SessionEnded / NoSuchSession daemon errors", () => {
    expect(isSessionGone(new DaemonError({ SessionEnded: {} }))).toBe(true);
    expect(isSessionGone(new DaemonError({ NoSuchSession: 1 }))).toBe(true);
    expect(isSessionGone(new DaemonError("NoSuchSession"))).toBe(true);
    expect(isSessionGone(new DaemonError({ Other: 1 }))).toBe(false);
    expect(isSessionGone(new DaemonDownError())).toBe(false);
  });
});

describe("wheelRequest (port of src/ui/attach.rs wheel_action)", () => {
  const w = { up: true, col: 4, row: 7, shift: false, alt: true, ctrl: false };
  it("forwards to the agent as Mouse when the agent owns the mouse", () => {
    expect(wheelRequest(5, { agent_owns: true, max: 100 }, w)).toEqual({
      Mouse: { id: 5, event: { col: 4, row: 7, kind: "WheelUp", shift: false, alt: true, ctrl: false } },
    });
    expect(wheelRequest(5, { agent_owns: true }, { ...w, up: false })).toMatchObject({
      Mouse: { event: { kind: "WheelDown" } },
    });
  });
  it("scrolls dct's own history 3 rows when there is history", () => {
    expect(wheelRequest(5, { agent_owns: false, max: 10 }, w)).toEqual({ Scroll: { id: 5, by: { Rows: 3 } } });
    expect(wheelRequest(5, { max: 10 }, { ...w, up: false })).toEqual({ Scroll: { id: 5, by: { Rows: -3 } } });
  });
  it("does nothing when there is no history and the agent does not own the mouse", () => {
    expect(wheelRequest(5, { agent_owns: false, max: 0 }, w)).toBeUndefined();
    expect(wheelRequest(5, undefined as ScrollState | undefined, w)).toBeUndefined();
  });
});

describe("WheelAccumulator", () => {
  it("turns pixel deltas into notches of 3 rows, keeping the remainder", () => {
    const a = new WheelAccumulator();
    // 行高 10px：30px = 一格（3 行）。
    expect(a.push(-20, 0, 10, 24)).toBe(0);
    expect(a.push(-20, 0, 10, 24)).toBe(-1);
    expect(a.push(-20, 0, 10, 24)).toBe(-1);
  });
  it("treats line mode as rows and resets when direction flips", () => {
    const a = new WheelAccumulator();
    expect(a.push(3, 1, 10, 24)).toBe(1);
    expect(a.push(-25, 0, 10, 24)).toBe(0);
    expect(a.push(20, 0, 10, 24)).toBe(0); // 反向：之前攒的 -25 作废
    expect(a.push(10, 0, 10, 24)).toBe(1);
  });
});

class FakeConn implements PanelConnection {
  onInstanceChanged = new Emitter<void>();
  calls: Request[] = [];
  known: number | null | undefined = 7;
  expected: (number | null)[] = [];
  currentInstance() {
    return this.known;
  }
  expectInstance(id: number | null) {
    this.expected.push(id);
    this.known = id;
  }
  screen: ScreenResp = screen();
  scrolled: ScrollState | undefined;
  async call(req: Request): Promise<Response> {
    this.calls.push(req);
    if (typeof req === "object" && "Screen" in req) return { Screen: this.screen };
    if (typeof req === "object" && "Scroll" in req && this.scrolled !== undefined) return { Scrolled: this.scrolled };
    return "Ok";
  }
}

describe("SessionPanel", () => {
  let conn: FakeConn;
  const restarted = vi.fn();

  beforeEach(() => {
    vi.useFakeTimers();
    stub.createdPanels.length = 0;
    restarted.mockReset();
    conn = new FakeConn();
    SessionPanel.setup(stub.Uri.file("/ext"), restarted);
    SessionPanel.useConnection(conn);
  });
  afterEach(() => {
    SessionPanel.closeAll();
    vi.useRealTimers();
  });

  const ready = (i = 0, rows = 24, cols = 80) => stub.createdPanels[i]!.webview.send({ type: "ready", rows, cols });

  it("opens one panel per id and reveals it on a second open", () => {
    SessionPanel.open({ id: 3, label: "claude", instance: 7 });
    SessionPanel.open({ id: 3, label: "claude", instance: 7 });
    expect(stub.createdPanels).toHaveLength(1);
    expect(stub.createdPanels[0]!.reveals).toBe(1);
    SessionPanel.open({ id: 4, label: "codex", instance: 7 });
    expect(stub.createdPanels).toHaveLength(2);
  });

  it("only allows its own script via a nonce in the CSP", () => {
    SessionPanel.open({ id: 3, label: "claude", instance: 7 });
    const html = stub.createdPanels[0]!.webview.html;
    const nonce = /script-src 'nonce-([A-Za-z0-9]+)'/.exec(html)?.[1];
    expect(nonce).toBeTruthy();
    expect(html).toContain(`<script nonce="${nonce}" src="stub:/ext/dist/webview.js">`);
    expect(html).toContain("default-src 'none'");
  });

  it("the CSP nonce comes from a CSPRNG, not Math.random", () => {
    const spy = vi.spyOn(Math, "random").mockReturnValue(0);
    try {
      SessionPanel.open({ id: 3, label: "a", instance: 7 });
      SessionPanel.open({ id: 4, label: "b", instance: 7 });
    } finally {
      spy.mockRestore();
    }
    const nonceOf = (i: number) => /script-src 'nonce-([A-Za-z0-9+/=_-]+)'/.exec(stub.createdPanels[i]!.webview.html)?.[1];
    expect(nonceOf(0)).toBeTruthy();
    expect(nonceOf(0)!.length).toBeGreaterThanOrEqual(22);
    expect(nonceOf(0)).not.toBe(nonceOf(1));
  });

  it("on ready: sends Resize first, then polls Screen and posts ANSI", async () => {
    SessionPanel.open({ id: 3, label: "claude", instance: 7 });
    ready(0, 30, 100);
    await vi.advanceTimersByTimeAsync(0);
    expect(conn.calls[0]).toEqual({ Resize: { id: 3, rows: 30, cols: 100 } });
    expect(conn.calls[1]).toEqual({ Screen: { id: 3 } });
    expect(stub.createdPanels[0]!.webview.posted).toContainEqual(expect.objectContaining({ type: "screen" }));
  });

  it("passes input bytes verbatim and resizes only on change", async () => {
    SessionPanel.open({ id: 3, label: "claude", instance: 7 });
    ready();
    const web = stub.createdPanels[0]!.webview;
    web.send({ type: "input", data: "a\r\x1b[A" });
    web.send({ type: "resize", rows: 24, cols: 80 });
    web.send({ type: "resize", rows: 25, cols: 80 });
    await flush();
    expect(conn.calls.filter((c) => typeof c === "object" && "Input" in c)).toEqual([{ Input: { id: 3, text: "a\r\x1b[A" } }]);
    expect(conn.calls.filter((c) => typeof c === "object" && "Resize" in c)).toEqual([
      { Resize: { id: 3, rows: 24, cols: 80 } },
      { Resize: { id: 3, rows: 25, cols: 80 } },
    ]);
  });

  it("stops polling while hidden and resumes on the next ready", async () => {
    SessionPanel.open({ id: 3, label: "claude", instance: 7 });
    ready();
    await vi.advanceTimersByTimeAsync(0);
    const panel = stub.createdPanels[0]!;
    panel.setVisible(false);
    const before = conn.calls.length;
    await vi.advanceTimersByTimeAsync(1000);
    expect(conn.calls.length).toBe(before);
    panel.setVisible(true);
    ready();
    await vi.advanceTimersByTimeAsync(0);
    expect(conn.calls.length).toBeGreaterThan(before);
  });

  it("instance change: synchronously closes every panel, nothing more is sent, follow-up deferred", async () => {
    SessionPanel.open({ id: 3, label: "claude", instance: 7 });
    SessionPanel.open({ id: 4, label: "codex", instance: 7 });
    ready(0);
    ready(1);
    await vi.advanceTimersByTimeAsync(0);
    const before = conn.calls.length;

    conn.onInstanceChanged.fire();
    // 同步：监听器一返回，页面都已关掉。
    expect(stub.createdPanels.every((p) => p.disposed)).toBe(true);
    expect(restarted).not.toHaveBeenCalled();

    // 关掉的页面再发来的消息一概不送。
    stub.createdPanels[0]!.webview.send({ type: "input", data: "x" });
    await vi.advanceTimersByTimeAsync(1000);
    expect(conn.calls.length).toBe(before);
    expect(restarted).toHaveBeenCalledTimes(1);
    expect(restarted).toHaveBeenCalledWith(2);

    // 幂等；同一个 id 能重新开一个新页面。
    SessionPanel.closeAll();
    SessionPanel.open({ id: 3, label: "claude", instance: 7 });
    expect(stub.createdPanels).toHaveLength(3);
  });

  it("still runs the deferred follow-up when no panel was open, telling it none were closed", async () => {
    conn.onInstanceChanged.fire();
    await vi.advanceTimersByTimeAsync(10);
    expect(restarted).toHaveBeenCalledTimes(1);
    expect(restarted).toHaveBeenCalledWith(0);
  });

  it("shows the ended banner and stops when the session stopped; drops input afterwards", async () => {
    conn.screen = screen("Stopped");
    SessionPanel.open({ id: 3, label: "claude", instance: 7 });
    ready();
    await vi.advanceTimersByTimeAsync(1000);
    const web = stub.createdPanels[0]!.webview;
    expect(web.posted).toContainEqual({ type: "ended", text: expect.any(String) });
    const screens = conn.calls.filter((c) => typeof c === "object" && "Screen" in c);
    expect(screens).toHaveLength(1);
    web.send({ type: "input", data: "x" });
    await flush();
    expect(conn.calls.some((c) => typeof c === "object" && "Input" in c)).toBe(false);
  });

  it("routes wheel through the last screen's scroll state", async () => {
    conn.screen = screen("Idle", { scroll: { agent_owns: false, max: 50 } });
    SessionPanel.open({ id: 3, label: "claude", instance: 7 });
    ready();
    await vi.advanceTimersByTimeAsync(0);
    stub.createdPanels[0]!.webview.send({ type: "wheel", up: true, col: 1, row: 2, shift: false, alt: false, ctrl: false });
    await flush();
    expect(conn.calls).toContainEqual({ Scroll: { id: 3, by: { Rows: 3 } } });
  });

  it("scrolled back: shows a banner with how far, and clears it at the bottom", async () => {
    conn.screen = screen("Idle", { scroll: { agent_owns: false, max: 50, offset: 6 } });
    SessionPanel.open({ id: 3, label: "claude", instance: 7 });
    ready();
    await vi.advanceTimersByTimeAsync(0);
    const posted = stub.createdPanels[0]!.webview.posted;
    expect(posted).toContainEqual({ type: "scroll", text: expect.stringMatching(/6/) });
    conn.screen = screen("Idle", { scroll: { agent_owns: false, max: 50, offset: 6, new_lines: 4 } });
    await vi.advanceTimersByTimeAsync(60);
    expect(posted.at(-1)).toEqual({ type: "scroll", text: expect.stringMatching(/4/) });
    conn.screen = screen("Idle", { scroll: { agent_owns: false, max: 50, offset: 0 } });
    await vi.advanceTimersByTimeAsync(60);
    expect(posted.filter((m) => (m as { type: string }).type === "scroll").at(-1)).toEqual({ type: "scroll" });
  });

  it("clicking the banner sends Scroll Bottom and uses the Scrolled reply right away", async () => {
    conn.screen = screen("Idle", { scroll: { agent_owns: false, max: 50, offset: 6 } });
    SessionPanel.open({ id: 3, label: "claude", instance: 7 });
    ready();
    await vi.advanceTimersByTimeAsync(0);
    const web = stub.createdPanels[0]!.webview;
    conn.scrolled = { agent_owns: false, max: 50, offset: 0 };
    web.send({ type: "scrollBottom" });
    await flush();
    expect(conn.calls).toContainEqual({ Scroll: { id: 3, by: "Bottom" } });
    expect(web.posted.at(-1)).toEqual({ type: "scroll" });
  });

  it("typing while scrolled back goes to the bottom first, once", async () => {
    conn.screen = screen("Idle", { scroll: { agent_owns: false, max: 50, offset: 6 } });
    SessionPanel.open({ id: 3, label: "claude", instance: 7 });
    ready();
    await vi.advanceTimersByTimeAsync(0);
    const web = stub.createdPanels[0]!.webview;
    web.send({ type: "input", data: "a" });
    web.send({ type: "input", data: "b" });
    await flush();
    const sent = conn.calls.filter((c) => typeof c === "object" && ("Input" in c || "Scroll" in c));
    expect(sent).toEqual([
      { Scroll: { id: 3, by: "Bottom" } },
      { Input: { id: 3, text: "a" } },
      { Input: { id: 3, text: "b" } },
    ]);
  });

  it("a stale ready while hidden does not start polling", async () => {
    SessionPanel.open({ id: 3, label: "claude", instance: 7 });
    const panel = stub.createdPanels[0]!;
    panel.setVisible(false);
    ready();
    await vi.advanceTimersByTimeAsync(1000);
    expect(conn.calls.some((c) => typeof c === "object" && "Screen" in c)).toBe(false);
  });

  it("seeds a fresh connection with the instance the id came from", () => {
    conn.known = undefined;
    SessionPanel.open({ id: 3, label: "claude", instance: 9 });
    expect(conn.expected).toEqual([9]);
  });

  it("refuses to open when panels are bound to another instance, and probes the connection", async () => {
    SessionPanel.open({ id: 3, label: "claude", instance: 7 });
    conn.expected.length = 0;
    const before = conn.calls.length;
    expect(SessionPanel.open({ id: 4, label: "codex", instance: 8 })).toBeUndefined();
    // 同号不同实例：不能把旧页面当成它拿到前面。
    expect(SessionPanel.open({ id: 3, label: "claude", instance: 8 })).toBeUndefined();
    expect(stub.createdPanels).toHaveLength(1);
    expect(stub.createdPanels[0]!.reveals).toBe(0);
    expect(conn.expected).toEqual([]);
    await flush();
    // 探一下这条连接（不带会话号），让它自己发现实例变了。
    expect(conn.calls.slice(before).every((c) => c === "Hello")).toBe(true);
    expect(conn.calls.length).toBeGreaterThan(before);
  });

  it("re-seeds when no panel is open even if the connection knew another instance", () => {
    conn.known = 7;
    expect(SessionPanel.open({ id: 3, label: "claude", instance: 8 })).toBeDefined();
    expect(conn.expected).toEqual([8]);
  });

  it("a restart seen only by another connection (the board's) also closes every panel", async () => {
    const boardConn = new Emitter<void>();
    const sub = SessionPanel.watchRestarts({ onInstanceChanged: boardConn });
    SessionPanel.open({ id: 3, label: "claude", instance: 7 });
    boardConn.fire();
    expect(stub.createdPanels[0]!.disposed).toBe(true);
    await vi.advanceTimersByTimeAsync(10);
    expect(restarted).toHaveBeenCalledWith(1);
    sub.dispose();
  });
});

describe("SessionPanel dct.openPathOn", () => {
  const settings = (vscode as unknown as { settings: Record<string, unknown> }).settings;
  const fire = (vscode as unknown as { fireConfigChange(...s: string[]): void }).fireConfigChange;
  const configs = () => stub.createdPanels[0]!.webview.posted.filter((m) => (m as { type: string }).type === "config");
  beforeEach(() => {
    stub.createdPanels.length = 0;
    delete settings["dct.openPathOn"];
    SessionPanel.setup(stub.Uri.file("/ext"), vi.fn());
    SessionPanel.useConnection(new FakeConn());
    SessionPanel.open({ id: 3, label: "claude", instance: 7 });
  });
  afterEach(() => {
    SessionPanel.closeAll();
    delete settings["dct.openPathOn"];
  });

  it("tells the page the setting on every ready, defaulting to cmdClick", () => {
    stub.createdPanels[0]!.webview.send({ type: "ready", rows: 24, cols: 80 });
    expect(configs()).toEqual([{ type: "config", openPathOn: "cmdClick" }]);
    settings["dct.openPathOn"] = "click";
    stub.createdPanels[0]!.webview.send({ type: "ready", rows: 24, cols: 80 });
    expect(configs().at(-1)).toEqual({ type: "config", openPathOn: "click" });
  });

  it("an invalid value falls back to cmdClick", () => {
    settings["dct.openPathOn"] = "doubleClick";
    stub.createdPanels[0]!.webview.send({ type: "ready", rows: 24, cols: 80 });
    expect(configs()).toEqual([{ type: "config", openPathOn: "cmdClick" }]);
  });

  it("pushes the new value when the setting changes, ignores other settings", () => {
    settings["dct.openPathOn"] = "click";
    fire("dct.openPathOn");
    expect(configs()).toEqual([{ type: "config", openPathOn: "click" }]);
    fire("editor.fontSize");
    expect(configs()).toHaveLength(1);
  });

  it("stops listening once the panel is closed", () => {
    const panel = stub.createdPanels[0]!;
    panel.dispose();
    fire("dct.openPathOn");
    expect(panel.webview.posted.filter((m) => (m as { type: string }).type === "config")).toEqual([]);
  });
});

describe("SessionPanel copy / paste / drop", () => {
  let conn: FakeConn;
  const warnings: unknown[][] = [];
  const copied: string[] = [];
  const env = vscode.env as unknown as { clipboard: { writeText(t: string): Thenable<void> } };
  const win = vscode.window as unknown as { showWarningMessage: (...a: unknown[]) => Thenable<unknown> };

  beforeEach(async () => {
    stub.createdPanels.length = 0;
    warnings.length = 0;
    copied.length = 0;
    win.showWarningMessage = (...a: unknown[]) => {
      warnings.push(a);
      return Promise.resolve(undefined);
    };
    env.clipboard.writeText = (t: string) => {
      copied.push(t);
      return Promise.resolve();
    };
    conn = new FakeConn();
    SessionPanel.setup(stub.Uri.file("/ext"), vi.fn());
    SessionPanel.useConnection(conn);
    SessionPanel.open({ id: 3, label: "claude", instance: 7 });
    stub.createdPanels[0]!.webview.send({ type: "ready", rows: 24, cols: 80 });
  });
  afterEach(() => {
    SessionPanel.closeAll();
  });

  const web = () => stub.createdPanels[0]!.webview;
  const inputs = () => conn.calls.filter((c) => typeof c === "object" && "Input" in c);
  const settle = async (ms = 300) => {
    const deadline = Date.now() + ms;
    while (Date.now() < deadline) await new Promise((r) => setTimeout(r, 5));
  };

  it("a big multi-line paste goes in one Input, unsplit, newlines kept", async () => {
    const text = Array.from({ length: 5000 }, (_, i) => `line ${i}\twith 中文`).join("\n") + "\r\nend\n";
    web().send({ type: "pasteText", text });
    await flush();
    expect(inputs()).toEqual([{ Input: { id: 3, text } }]);
  });

  it("refuses absurd text with a warning instead of sending it; ignores bad shapes", async () => {
    web().send({ type: "pasteText", text: "x".repeat(MAX_PASTE_CHARS + 1) });
    web().send({ type: "pasteText", text: 42 });
    web().send({ type: "pasteText", text: "" });
    await flush();
    expect(inputs()).toEqual([]);
    expect(warnings).toHaveLength(1);
  });

  it("an image is saved privately and its path goes in as one Input", async () => {
    web().send({ type: "pasteImage", bytes: new Uint8Array([137, 80, 78, 71]) });
    await settle();
    const sent = inputs();
    expect(sent).toHaveLength(1);
    const text = (sent[0] as { Input: { text: string } }).Input.text;
    expect(text.endsWith(" ")).toBe(true);
    const p = text.replace(/^"|"? $/g, "");
    try {
      expect(path.dirname(p)).toBe(path.join(os.tmpdir(), "dct-pastes"));
      expect([...(await readFile(p))]).toEqual([137, 80, 78, 71]);
      expect(text).toBe(pathAsInput(p));
    } finally {
      await rm(p, { force: true });
    }
  });

  it("refuses images over 20 MB and ignores non-bytes", async () => {
    web().send({ type: "pasteImage", bytes: new Uint8Array(MAX_IMAGE_BYTES + 1) });
    web().send({ type: "pasteImage", bytes: [1, 2, 3] });
    web().send({ type: "pasteImage", bytes: "abc" });
    await settle(100);
    expect(inputs()).toEqual([]);
    expect(warnings).toHaveLength(1);
  });

  it("the daemon restarting while the image is being saved: the path is not sent", async () => {
    web().send({ type: "pasteImage", bytes: new Uint8Array([1]) });
    conn.known = 8;
    await settle();
    expect(inputs()).toEqual([]);
  });

  it("copy writes the selection to the VS Code clipboard; empty selection does nothing", async () => {
    web().send({ type: "copy", text: "line 1\nline 2" });
    web().send({ type: "copy", text: "" });
    web().send({ type: "copy", text: 5 });
    await flush();
    expect(copied).toEqual(["line 1\nline 2"]);
    expect(conn.calls.some((c) => typeof c === "object" && "Input" in c)).toBe(false);
  });

  it("dropped files: every file path in one Input; what cannot be resolved is ignored", async () => {
    web().send({ type: "drop", uriList: "file:///tmp/a%20b.png\nhttps://x.y/z\nfile:///tmp/c.txt\n" });
    await flush();
    expect(inputs()).toEqual([{ Input: { id: 3, text: '"/tmp/a b.png" /tmp/c.txt ' } }]);
    web().send({ type: "drop", uriList: "https://x.y/z" });
    web().send({ type: "drop", uriList: 7 });
    await flush();
    expect(inputs()).toHaveLength(1);
  });

  it("dropped paths with a line break or other control char, or a quote, are skipped with a warning", async () => {
    web().send({
      type: "drop",
      uriList: "file:///tmp/a%0Drm%20-rf%20~.png\nfile:///tmp/b%0Aecho.png\nfile:///tmp/q%22x.png\nfile:///tmp/t%09.png\nfile:///tmp/ok.png\n",
    });
    await flush();
    expect(inputs()).toEqual([{ Input: { id: 3, text: "/tmp/ok.png " } }]);
    expect(warnings).toHaveLength(1);
    web().send({ type: "drop", uriList: "file:///tmp/a%0D.png" });
    await flush();
    expect(inputs()).toHaveLength(1);
    expect(warnings).toHaveLength(2);
  });

  it("Enter from xterm goes in as an empty Input (the daemon's Enter: checkpoint + Working)", async () => {
    web().send({ type: "input", data: "\r" });
    web().send({ type: "input", data: "a\r" });
    web().send({ type: "input", data: "\x1b\r" });
    web().send({ type: "input", data: "" });
    await flush();
    expect(inputs()).toEqual([
      { Input: { id: 3, text: "" } },
      { Input: { id: 3, text: "a\r" } },
      { Input: { id: 3, text: "\x1b\r" } },
    ]);
  });

  it("after the session ended nothing is pasted or dropped", async () => {
    conn.screen = screen("Stopped");
    await settle(150);
    web().send({ type: "pasteText", text: "hi" });
    web().send({ type: "pasteImage", bytes: new Uint8Array([1]) });
    web().send({ type: "drop", uriList: "file:///tmp/a.png" });
    await settle(100);
    expect(inputs()).toEqual([]);
  });
});

describe("SessionPanel against a restarted daemon (real connection)", () => {
  it("an id from the old instance never reaches the new daemon on a fresh panel connection", async () => {
    stub.createdPanels.length = 0;
    const daemon = await startFakeDaemon({
      instance: 8,
      // Hello / Instance 走假守护进程的默认回答；带会话号的请求才答。
      reply: (r) => (typeof r !== "object" || r === null ? undefined : "Screen" in r ? { Screen: screen() } : "Ok"),
    });
    const conn = new DaemonConnection(daemon.socketPath);
    const restarted = vi.fn();
    try {
      SessionPanel.setup(stub.Uri.file("/ext"), restarted);
      SessionPanel.useConnection(conn);
      // 看板最后一次 List 是在实例 7 上拿到的会话 3；守护进程此后重启成了 8。
      SessionPanel.open({ id: 3, label: "claude", instance: 7 });
      const web = stub.createdPanels[0]!.webview;
      web.send({ type: "ready", rows: 24, cols: 80 });
      web.send({ type: "input", data: "rm -rf build\r" });
      const deadline = Date.now() + 2000;
      while (!stub.createdPanels[0]!.disposed && Date.now() < deadline) await new Promise((r) => setTimeout(r, 5));
      web.send({ type: "input", data: "y\r" });
      await new Promise((r) => setTimeout(r, 100));
      expect(stub.createdPanels[0]!.disposed).toBe(true);
      const withId = daemon.received.filter((r) => typeof r === "object" && r !== null);
      expect(withId).toEqual([]);
      expect(restarted).toHaveBeenCalledWith(1);
    } finally {
      SessionPanel.closeAll();
      conn.close();
      await daemon.dispose();
    }
  });
});

describe("SessionPanel open path", () => {
  let conn: FakeConn;
  let dir: string;
  const opened: unknown[][] = [];
  const warnings: unknown[][] = [];
  const cmds = vscode.commands as unknown as { executeCommand: (...a: unknown[]) => Thenable<unknown> };
  const win = vscode.window as unknown as { showWarningMessage: (...a: unknown[]) => Thenable<unknown> };

  beforeEach(async () => {
    stub.createdPanels.length = 0;
    opened.length = 0;
    warnings.length = 0;
    cmds.executeCommand = (...a: unknown[]) => {
      opened.push(a);
      return Promise.resolve(undefined);
    };
    win.showWarningMessage = (...a: unknown[]) => {
      warnings.push(a);
      return Promise.resolve(undefined);
    };
    dir = await mkdtemp(path.join(os.tmpdir(), "dct-open-"));
    await mkdir(path.join(dir, "src"));
    await writeFile(path.join(dir, "src", "main.rs"), "fn main() {}\n");
    await writeFile(path.join(dir, "shot.png"), "x");
    conn = new FakeConn();
    SessionPanel.setup(stub.Uri.file("/ext"), vi.fn());
    SessionPanel.useConnection(conn);
    SessionPanel.open({ id: 3, label: "claude", instance: 7, dir });
    stub.createdPanels[0]!.webview.send({ type: "ready", rows: 24, cols: 80 });
  });
  afterEach(async () => {
    SessionPanel.closeAll();
    await rm(dir, { recursive: true, force: true });
  });

  const web = () => stub.createdPanels[0]!.webview;
  const settle = async (ms = 100) => {
    const deadline = Date.now() + ms;
    while (Date.now() < deadline) await new Promise((r) => setTimeout(r, 5));
  };

  it("a relative path resolves against the session dir; line/col become a selection", async () => {
    web().send({ type: "openPath", path: "src/main.rs", line: 42, col: 5 });
    await settle();
    expect(opened).toHaveLength(1);
    const [cmd, uri, opts] = opened[0] as [string, { path: string }, { selection: { start: { line: number; character: number }; end: { line: number; character: number } } }];
    expect(cmd).toBe("vscode.open");
    expect(uri.path).toBe(path.join(dir, "src", "main.rs"));
    expect(opts.selection.start).toEqual({ line: 41, character: 4 });
    expect(opts.selection.end).toEqual({ line: 41, character: 4 });
  });

  it("no line: opens without a selection; images open plainly even with a line", async () => {
    web().send({ type: "openPath", path: "src/main.rs" });
    web().send({ type: "openPath", path: "shot.png", line: 3 });
    await settle();
    expect(opened).toHaveLength(2);
    expect(opened[0]!.length).toBe(2);
    expect(opened[1]!.length).toBe(2);
  });

  it("a missing file or a directory is not opened; the user is told", async () => {
    web().send({ type: "openPath", path: "src/nope.rs" });
    web().send({ type: "openPath", path: "src" });
    await settle();
    expect(opened).toEqual([]);
    expect(warnings).toHaveLength(2);
  });

  it("an absolute path outside the project opens; malformed messages are dropped", async () => {
    web().send({ type: "openPath", path: path.join(dir, "shot.png") });
    web().send({ type: "openPath", path: 42 });
    web().send({ type: "openPath", path: "" });
    web().send({ type: "openPath", path: "src/main.rs", line: -1 });
    web().send({ type: "openPath", path: "src/main.rs", line: 1.5 });
    web().send({ type: "openPath", path: "src/main.rs", col: "x" });
    web().send({ type: "openPath", path: "x".repeat(5000) });
    await settle();
    expect(opened).toHaveLength(1);
    expect(warnings).toEqual([]);
  });
});
