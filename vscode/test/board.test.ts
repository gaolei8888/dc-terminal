import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { BoardProvider, groupSessions, sessionLabel, stateIcon } from "../src/board";
import { DaemonDownError, DaemonError, Emitter, InstanceChangedError, MismatchError, TimeoutError, type ConnState, type DaemonConnection } from "../src/daemon";
import * as vscode from "vscode";
import { PROTOCOL_VERSION, type Request, type Response, type SessionInfo, type SessionState } from "../src/protocol";

const s = (id: number, dir: string, last: number, extra: Partial<SessionInfo> = {}): SessionInfo => ({
  id, profile: "claude", dir, state: "Idle", activity: "", is_agent: true, last_active_ms: last, ...extra,
});

describe("groupSessions", () => {
  it("drops remote, groups by dir, sorts groups by newest desc and sessions by id", () => {
    const g = groupSessions([
      s(3, "/a", 10), s(1, "/a", 5), s(2, "/b", 20), s(9, "/c", 99, { machine: "mac2" }), s(4, "/c", 1, { machine: "" }),
    ]);
    expect(g.map((x) => x.dir)).toEqual(["/b", "/a", "/c"]);
    expect(g[1]!.sessions.map((x) => x.id)).toEqual([1, 3]);
    expect(g[2]!.sessions.map((x) => x.id)).toEqual([4]);
  });
});

describe("sessionLabel / stateIcon", () => {
  it("falls back to profile on empty tag", () => {
    expect(sessionLabel(s(1, "/a", 0, { tag: "x" }))).toBe("x");
    expect(sessionLabel(s(1, "/a", 0, { tag: "" }))).toBe("claude");
    expect(sessionLabel(s(1, "/a", 0))).toBe("claude");
  });
  it("maps icons", () => {
    const m: Record<SessionState, string> = {
      Working: "sync~spin", Asking: "question", Idle: "circle-outline", Failed: "error", Stopped: "debug-stop", Unknown: "dash",
    };
    for (const [k, v] of Object.entries(m)) expect(stateIcon(k as SessionState)).toBe(v);
  });
});

class FakeConn {
  onInstanceChanged = new Emitter<void>();
  st: ConnState = { kind: "ok" };
  list: SessionInfo[] = [];
  fail = false;
  failWith: Error | undefined;
  hang = false;
  reply: Response | undefined;
  calls: Request[] = [];
  inst: number | null | undefined = 7;
  state() { return this.st; }
  currentInstance() { return this.inst; }
  async call(req: Request): Promise<Response> {
    this.calls.push(req);
    if (this.hang) return new Promise<Response>(() => undefined);
    if (this.failWith) throw this.failWith;
    if (this.fail) throw new DaemonDownError(undefined, "ECONNREFUSED");
    if (this.reply) return this.reply;
    return { Sessions: this.list };
  }
}
const asConn = (c: FakeConn) => c as unknown as DaemonConnection;
const flush = async () => { for (let i = 0; i < 5; i++) await Promise.resolve(); };

describe("BoardProvider", () => {
  beforeEach(() => vi.useFakeTimers());
  afterEach(() => vi.useRealTimers());

  it("polls List each second and stops on dispose", async () => {
    const c = new FakeConn();
    const b = new BoardProvider(asConn(c));
    b.start();
    await flush();
    expect(c.calls).toEqual(["List"]);
    await vi.advanceTimersByTimeAsync(3000);
    expect(c.calls.length).toBe(4);
    b.dispose();
    await vi.advanceTimersByTimeAsync(5000);
    expect(c.calls.length).toBe(4);
    expect(vi.getTimerCount()).toBe(0);
  });

  it("builds project and session nodes with contextValue and description", async () => {
    const c = new FakeConn();
    c.list = [s(1, "/w/app", 5, { activity: "editing", tag: "t" }), s(2, "/w/app", 5, { is_agent: false })];
    const b = new BoardProvider(asConn(c));
    b.start();
    await flush();
    const [proj] = b.getChildren();
    expect(b.getTreeItem(proj!).contextValue).toBe("project");
    const kids = b.getChildren(proj);
    const i0 = b.getTreeItem(kids[0]!);
    expect(i0.contextValue).toBe("session.agent");
    expect(i0.description).toBe("editing");
    expect(i0.label).toBe("t");
    expect(b.getTreeItem(kids[1]!).contextValue).toBe("session.shell");
    // 打开命令带上这份列表来自哪个守护进程实例。
    expect(i0.command?.arguments).toEqual([{ id: 1, label: "t", instance: 7, dir: "/w/app" }]);
    expect(kids[0]).toMatchObject({ kind: "session", instance: 7 });
    b.dispose();
  });

  it("shows only this project's sessions, with a way out when it has none", async () => {
    const c = new FakeConn();
    c.list = [s(1, "/w/app", 5), s(2, "/w/other", 9)];
    let view: { scope: "project" | "all"; folders: string[] } = { scope: "project", folders: ["/w/app"] };
    const b = new BoardProvider(asConn(c), { scope: () => view });
    b.start();
    await flush();
    expect(b.getChildren().map((n) => (n.kind === "project" ? n.dir : n.kind))).toEqual(["/w/app"]);
    view = { scope: "project", folders: ["/w/empty"] };
    const [row] = b.getChildren();
    expect(row).toMatchObject({ kind: "info", command: "dct.showAllProjects" });
    view = { scope: "all", folders: ["/w/empty"] };
    expect(b.getChildren().map((n) => (n.kind === "project" ? n.dir : n.kind))).toEqual(["/w/other", "/w/app"]);
    b.dispose();
  });

  it("hands every list (unfiltered) and every clear to onSessions", async () => {
    const c = new FakeConn();
    c.list = [s(1, "/w/app", 5, { state: "Asking" }), s(2, "/w/other", 9)];
    const seen: [number, number | null][] = [];
    const b = new BoardProvider(asConn(c), {
      scope: () => ({ scope: "project", folders: ["/w/app"] }),
      onSessions: (list, inst) => seen.push([list.length, inst]),
    });
    b.start();
    await flush();
    expect(seen.at(-1)).toEqual([2, 7]);
    c.onInstanceChanged.fire();
    expect(seen.at(-1)).toEqual([0, null]);
    b.dispose();
  });

  it("rows keep the instance of the list their project node came from", async () => {
    const c = new FakeConn();
    c.list = [s(1, "/w/app", 5)];
    const b = new BoardProvider(asConn(c));
    b.start();
    await flush();
    const [oldProj] = b.getChildren(); // 实例 7 的列表
    c.inst = 8;
    c.list = [s(1, "/w/app", 6, { tag: "other" })];
    await vi.advanceTimersByTimeAsync(1000); // 下一次 List 来自实例 8
    // VS Code 这时才展开旧的项目节点：它的行必须还是实例 7。
    const rows = b.getChildren(oldProj);
    expect(rows[0]).toMatchObject({ kind: "session", instance: 7 });
    expect(b.getTreeItem(rows[0]!).command?.arguments).toEqual([{ id: 1, label: "claude", instance: 7, dir: "/w/app" }]);
    // 新建的顶层用新实例。
    const [newProj] = b.getChildren();
    expect(b.getChildren(newProj)[0]).toMatchObject({ instance: 8 });
    b.dispose();
  });

  it("shows a single info row when down or mismatched", async () => {
    const c = new FakeConn();
    c.fail = true;
    const b = new BoardProvider(asConn(c));
    b.start();
    await flush();
    let rows = b.getChildren();
    expect(rows).toHaveLength(1);
    expect(b.getTreeItem(rows[0]!).label).toContain("dct");
    expect(b.getTreeItem(rows[0]!).command?.command).toBe("dct.startDaemon");
    c.st = { kind: "mismatch", daemon: 1 };
    await vi.advanceTimersByTimeAsync(1000);
    rows = b.getChildren();
    expect(rows).toHaveLength(1);
    expect(b.getTreeItem(rows[0]!).command?.command).toBe("dct.restartDaemon");
    b.dispose();
  });

  it("down row says dct not found and opens settings when dct is missing", async () => {
    const c = new FakeConn();
    c.fail = true;
    const b = new BoardProvider(asConn(c), { hasDct: () => false });
    b.start();
    await flush();
    const item = b.getTreeItem(b.getChildren()[0]!);
    expect(item.label).toMatch(/找不到 dct/);
    expect(item.command?.command).toBe("dct.openSettings");
    b.dispose();
  });

  it("mismatch: probes a fresh connection every few seconds and asks for a rebuild once it is ok", async () => {
    const c = new FakeConn();
    c.failWith = new MismatchError(27);
    c.st = { kind: "mismatch", daemon: 27 };
    let answer: "mismatch" | "alive" = "mismatch";
    const probe = vi.fn(async () => answer);
    const onRecovered = vi.fn();
    const b = new BoardProvider(asConn(c), { probe, onRecovered });
    b.start();
    await flush();
    expect(b.getTreeItem(b.getChildren()[0]!).command?.command).toBe("dct.restartDaemon");
    await vi.advanceTimersByTimeAsync(6000);
    expect(probe.mock.calls.length).toBeGreaterThanOrEqual(1);
    expect(probe.mock.calls.length).toBeLessThanOrEqual(3);
    expect(onRecovered).not.toHaveBeenCalled();
    answer = "alive"; // 用户自己在终端里 dct restart 了
    await vi.advanceTimersByTimeAsync(5000);
    expect(onRecovered).toHaveBeenCalledTimes(1);
    b.dispose();
  });

  it("a daemon newer than the extension: row says update the extension, no restart action", async () => {
    const c = new FakeConn();
    c.failWith = new MismatchError(PROTOCOL_VERSION + 1);
    c.st = { kind: "mismatch", daemon: PROTOCOL_VERSION + 1 };
    const b = new BoardProvider(asConn(c));
    b.start();
    await flush();
    const item = b.getTreeItem(b.getChildren()[0]!);
    expect(String(item.label)).toContain(String(PROTOCOL_VERSION + 1));
    expect(String(item.label)).toMatch(/更新|update/i);
    expect(item.command).toBeUndefined();
    b.dispose();
  });

  it("instance change: clears synchronously, re-fetches deferred, idempotent", async () => {
    const c = new FakeConn();
    c.list = [s(1, "/a", 1)];
    const b = new BoardProvider(asConn(c));
    b.start();
    await flush();
    expect(b.getChildren()).toHaveLength(1);
    const before = c.calls.length;
    c.onInstanceChanged.fire();
    c.onInstanceChanged.fire();
    expect(c.calls.length).toBe(before); // no call inside listener
    expect(b.getChildren().map((n) => n.kind)).toEqual(["info"]); // connecting
    await vi.advanceTimersByTimeAsync(0); // runs the deferred (fake) setImmediate
    await flush();
    expect(c.calls.length).toBe(before + 1);
    b.dispose();
  });

  it("setConnection swaps the connection", async () => {
    const c1 = new FakeConn();
    const c2 = new FakeConn();
    c2.list = [s(5, "/z", 1)];
    const b = new BoardProvider(asConn(c1));
    b.start();
    await flush();
    b.setConnection(asConn(c2));
    await flush();
    expect(c2.calls).toEqual(["List"]);
    expect(b.getChildren()).toHaveLength(1);
    b.dispose();
  });

  it("InstanceChangedError leaves status alone (no false down row)", async () => {
    const c = new FakeConn();
    c.list = [s(1, "/a", 1)];
    const b = new BoardProvider(asConn(c));
    b.start();
    await flush();
    c.failWith = new InstanceChangedError(1, 2);
    await vi.advanceTimersByTimeAsync(1000);
    const rows = b.getChildren();
    expect(rows[0]!.kind).toBe("project");
    expect(rows).toHaveLength(1);
    b.dispose();
  });

  it("one TimeoutError keeps sessions; two in a row show down", async () => {
    const c = new FakeConn();
    c.list = [s(1, "/a", 1)];
    const b = new BoardProvider(asConn(c));
    b.start();
    await flush();
    c.failWith = new TimeoutError(5000);
    await vi.advanceTimersByTimeAsync(1000);
    expect(b.getChildren()[0]!.kind).toBe("project");
    await vi.advanceTimersByTimeAsync(1000);
    const rows = b.getChildren();
    expect(rows).toHaveLength(1);
    expect(rows[0]!.kind).toBe("info");
    b.dispose();
  });

  it("a daemon that keeps timing out shows 'not responding' with no start action", async () => {
    const c = new FakeConn();
    c.failWith = new TimeoutError(5000);
    const b = new BoardProvider(asConn(c));
    b.start();
    await flush();
    await vi.advanceTimersByTimeAsync(1000);
    const rows = b.getChildren();
    expect(rows).toHaveLength(1);
    const item = b.getTreeItem(rows[0]!);
    expect(String(item.label)).toMatch(/没有回应|not responding/);
    expect(item.command).toBeUndefined();
    b.dispose();
  });

  it("a lost connection without a connect error is soft; twice -> not responding, never 'click to start'", async () => {
    const c = new FakeConn();
    c.list = [s(1, "/a", 1)];
    const b = new BoardProvider(asConn(c));
    b.start();
    await flush();
    c.failWith = new DaemonDownError("dct connection lost");
    await vi.advanceTimersByTimeAsync(1000);
    expect(b.getChildren()[0]!.kind).toBe("project");
    await vi.advanceTimersByTimeAsync(1000);
    expect(b.getTreeItem(b.getChildren()[0]!).command).toBeUndefined();
    // 下一次连不上（socket 被拒）：这才是「没在跑」。
    c.failWith = new DaemonDownError(undefined, "ECONNREFUSED");
    await vi.advanceTimersByTimeAsync(1000);
    expect(b.getTreeItem(b.getChildren()[0]!).command?.command).toBe("dct.startDaemon");
    b.dispose();
  });

  it("a DaemonError reply to List is a soft failure (daemon is answering): down only on the second", async () => {
    const c = new FakeConn();
    c.list = [s(1, "/a", 1)];
    const b = new BoardProvider(asConn(c));
    b.start();
    await flush();
    c.failWith = new DaemonError("NoCheckpoint");
    await vi.advanceTimersByTimeAsync(1000);
    expect(b.getChildren()[0]!.kind).toBe("project");
    await vi.advanceTimersByTimeAsync(1000);
    expect(b.getChildren()[0]!.kind).toBe("info");
    b.dispose();
  });

  it("DaemonDownError is down immediately; MismatchError is mismatch", async () => {
    const c = new FakeConn();
    c.list = [s(1, "/a", 1)];
    const b = new BoardProvider(asConn(c));
    b.start();
    await flush();
    c.failWith = new DaemonDownError(undefined, "ENOENT");
    await vi.advanceTimersByTimeAsync(1000);
    expect(b.getChildren()[0]!.kind).toBe("info");
    c.failWith = new MismatchError(1);
    c.st = { kind: "mismatch", daemon: 1 };
    await vi.advanceTimersByTimeAsync(1000);
    expect(b.getTreeItem(b.getChildren()[0]!).command?.command).toBe("dct.restartDaemon");
    b.dispose();
  });

  it("shows a connecting row while status is unknown", async () => {
    const c = new FakeConn();
    c.hang = true;
    const b = new BoardProvider(asConn(c));
    b.start();
    await flush();
    const rows = b.getChildren();
    expect(rows).toHaveLength(1);
    expect(b.getTreeItem(rows[0]!).label).toBe("正在连接 dct…");
    b.dispose();
  });

  it("non-Sessions reply counts as a failed poll (keeps last once, down on second)", async () => {
    const c = new FakeConn();
    c.list = [s(1, "/a", 1)];
    const b = new BoardProvider(asConn(c));
    b.start();
    await flush();
    c.reply = "Ok";
    await vi.advanceTimersByTimeAsync(1000);
    expect(b.getChildren()[0]!.kind).toBe("project");
    await vi.advanceTimersByTimeAsync(1000);
    expect(b.getChildren()[0]!.kind).toBe("info");
    b.dispose();
  });

  it("setConnection polls the new connection immediately even if the old call hangs", async () => {
    const c1 = new FakeConn();
    c1.hang = true;
    const c2 = new FakeConn();
    const b = new BoardProvider(asConn(c1));
    b.start();
    await flush();
    b.setConnection(asConn(c2));
    expect(c2.calls).toEqual(["List"]);
    b.dispose();
  });

  it("asking notifier is reset on instance change", async () => {
    const orig = vscode.window.showInformationMessage;
    const info = vi.fn(async () => undefined);
    vscode.window.showInformationMessage = info as unknown as typeof orig;
    try {
      const c = new FakeConn();
      c.list = [s(1, "/a", 1, { state: "Asking" })];
      const b = new BoardProvider(asConn(c));
      b.start();
      await flush();
      expect(info).toHaveBeenCalledTimes(1);
      c.onInstanceChanged.fire();
      await vi.advanceTimersByTimeAsync(0);
      await flush();
      expect(info).toHaveBeenCalledTimes(2);
      b.dispose();
    } finally {
      vscode.window.showInformationMessage = orig;
    }
  });
});
