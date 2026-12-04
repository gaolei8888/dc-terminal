import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import * as vscode from "vscode";
import { DaemonDownError, DaemonError, Emitter } from "../src/daemon";
import type { Request, Response, ScreenResp, ScrollState } from "../src/protocol";
import { ScreenPoller, SessionPanel, isSessionGone, wheelRequest, type PanelConnection } from "../src/sessionPanel";
import { WheelAccumulator } from "../src/webview/wheel";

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
  screen: ScreenResp = screen();
  async call(req: Request): Promise<Response> {
    this.calls.push(req);
    if (typeof req === "object" && "Screen" in req) return { Screen: this.screen };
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
    SessionPanel.open(3, "claude");
    SessionPanel.open(3, "claude");
    expect(stub.createdPanels).toHaveLength(1);
    expect(stub.createdPanels[0]!.reveals).toBe(1);
    SessionPanel.open(4, "codex");
    expect(stub.createdPanels).toHaveLength(2);
  });

  it("only allows its own script via a nonce in the CSP", () => {
    SessionPanel.open(3, "claude");
    const html = stub.createdPanels[0]!.webview.html;
    const nonce = /script-src 'nonce-([A-Za-z0-9]+)'/.exec(html)?.[1];
    expect(nonce).toBeTruthy();
    expect(html).toContain(`<script nonce="${nonce}" src="stub:/ext/dist/webview.js">`);
    expect(html).toContain("default-src 'none'");
  });

  it("on ready: sends Resize first, then polls Screen and posts ANSI", async () => {
    SessionPanel.open(3, "claude");
    ready(0, 30, 100);
    await vi.advanceTimersByTimeAsync(0);
    expect(conn.calls[0]).toEqual({ Resize: { id: 3, rows: 30, cols: 100 } });
    expect(conn.calls[1]).toEqual({ Screen: { id: 3 } });
    expect(stub.createdPanels[0]!.webview.posted).toContainEqual(expect.objectContaining({ type: "screen" }));
  });

  it("passes input bytes verbatim and resizes only on change", async () => {
    SessionPanel.open(3, "claude");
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
    SessionPanel.open(3, "claude");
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
    SessionPanel.open(3, "claude");
    SessionPanel.open(4, "codex");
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
    SessionPanel.open(3, "claude");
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
    SessionPanel.open(3, "claude");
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
    SessionPanel.open(3, "claude");
    ready();
    await vi.advanceTimersByTimeAsync(0);
    stub.createdPanels[0]!.webview.send({ type: "wheel", up: true, col: 1, row: 2, shift: false, alt: false, ctrl: false });
    await flush();
    expect(conn.calls).toContainEqual({ Scroll: { id: 3, by: { Rows: 3 } } });
  });
});
