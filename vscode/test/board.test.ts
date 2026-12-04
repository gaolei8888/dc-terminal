import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { BoardProvider, groupSessions, sessionLabel, stateIcon } from "../src/board";
import { DaemonDownError, Emitter, type ConnState, type DaemonConnection } from "../src/daemon";
import type { Request, Response, SessionInfo, SessionState } from "../src/protocol";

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
  calls: Request[] = [];
  state() { return this.st; }
  async call(req: Request): Promise<Response> {
    this.calls.push(req);
    if (this.fail) throw new DaemonDownError();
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
    c.st = { kind: "mismatch", daemon: 1 };
    await vi.advanceTimersByTimeAsync(1000);
    rows = b.getChildren();
    expect(rows).toHaveLength(1);
    expect(b.getTreeItem(rows[0]!).label).toContain("restart");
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
    expect(b.getChildren()).toEqual([]);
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
});
