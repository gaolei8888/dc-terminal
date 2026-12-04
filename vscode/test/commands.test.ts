import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import * as vscode from "vscode";
import { BoardProvider, type Node } from "../src/board";
import {
  newSession,
  openDiffFile,
  profileChoices,
  projectChoices,
  rowIsCurrent,
  runAction,
  sessionRow,
  type CommandEnv,
} from "../src/commands";
import { DaemonError, Emitter, InstanceChangedError, type ConnState, type DaemonConnection } from "../src/daemon";
import { errorText, t } from "../src/i18n";
import type { OpenTarget } from "../src/asking";
import type { ProfileEntry, Request, Response, SessionInfo } from "../src/protocol";

const s = (id: number, dir: string, extra: Partial<SessionInfo> = {}): SessionInfo => ({
  id, profile: "claude", dir, state: "Idle", activity: "", is_agent: true, last_active_ms: 1, ...extra,
});

/** 假连接：按请求名回话；`inst` 是连接认定的实例。 */
class FakeConn {
  onInstanceChanged = new Emitter<void>();
  st: ConnState = { kind: "ok" };
  inst: number | null | undefined = 7;
  calls: Request[] = [];
  list: SessionInfo[] = [];
  /** 每个请求名一个回答（函数可抛错）。 */
  answers: Record<string, Response | (() => Response)> = {};
  /** 回答到达时连接认定的实例（模拟握手刚确认过的那个）。 */
  instOnReply: number | undefined;
  state() { return this.st; }
  currentInstance() { return this.inst; }
  async call(req: Request): Promise<Response> {
    this.calls.push(req);
    const name = typeof req === "string" ? req : Object.keys(req)[0]!;
    if (name === "List") return { Sessions: this.list };
    const a = this.answers[name];
    if (this.instOnReply !== undefined) this.inst = this.instOnReply;
    if (a === undefined) return "Ok";
    return typeof a === "function" ? a() : a;
  }
}
const asConn = (c: FakeConn) => c as unknown as DaemonConnection;
const flush = async () => { for (let i = 0; i < 10; i++) await Promise.resolve(); };
const sent = (c: FakeConn) => c.calls.filter((r) => r !== "List");

function fakeEnv(c: FakeConn) {
  const opened: OpenTarget[] = [];
  let refreshes = 0;
  const diffs: unknown[] = [];
  const env: CommandEnv = {
    board: {
      connection: () => asConn(c),
      refresh: () => { refreshes += 1; },
      setDiff: (instance, id, dir, files) => { diffs.push({ instance, id, dir, files }); },
    },
    openSession: (target) => { opened.push(target); },
  };
  return { env, opened, diffs, refreshes: () => refreshes };
}

const row = (id: number, instance: number | null, extra: Partial<SessionInfo> = {}): Node => ({
  kind: "session", session: s(id, "/w/app", extra), instance,
});

// ---- vscode.window 的观察点 ----
type Fn = (...args: unknown[]) => unknown;
const win = vscode.window as unknown as Record<string, Fn>;
const saved: Record<string, Fn | undefined> = {};
let warnings: unknown[][] = [];
let infos: unknown[][] = [];
let errors: unknown[][] = [];
let confirmAnswer: string | undefined;
let quickPicks: unknown[][] = [];
let pickQueue: ((items: { label: string }[]) => unknown)[] = [];

beforeEach(() => {
  for (const k of ["showWarningMessage", "showInformationMessage", "showErrorMessage", "showQuickPick", "showOpenDialog"]) saved[k] = win[k];
  warnings = []; infos = []; errors = []; quickPicks = []; pickQueue = []; confirmAnswer = undefined;
  win.showWarningMessage = (...a) => { warnings.push(a); return Promise.resolve(a.length > 2 ? confirmAnswer : undefined); };
  win.showInformationMessage = (...a) => { infos.push(a); return Promise.resolve(undefined); };
  win.showErrorMessage = (...a) => { errors.push(a); return Promise.resolve(undefined); };
  win.showQuickPick = (items, ...rest) => {
    quickPicks.push([items, ...rest]);
    const next = pickQueue.shift();
    return Promise.resolve(next === undefined ? undefined : next(items as { label: string }[]));
  };
});
afterEach(() => {
  for (const [k, v] of Object.entries(saved)) win[k] = v as Fn;
});

describe("projectChoices", () => {
  it("pinned first, then recent, then workspace; no duplicates, no empties", () => {
    expect(projectChoices({ pinned: ["/b", "/a"], recent: ["/a", "/c", "/b", ""] }, ["/d", "/c", "/b"])).toEqual([
      "/b", "/a", "/c", "/d",
    ]);
  });
  it("tolerates nothing at all", () => {
    expect(projectChoices({ pinned: [], recent: [] }, [])).toEqual([]);
  });
});

describe("errorText", () => {
  it("names the missing directory", () => {
    expect(errorText({ DirNotFound: "/x" })).toContain("/x");
  });
  it("covers the known codes with their own text", () => {
    for (const code of [
      { NoSuchProfile: "kimi" }, { NotAGitRepo: "/w" }, { NoSuchSession: 3 },
      { SessionEnded: { id: 3, how: "Killed" } }, "NoCheckpoint", "NotAnAgentSession",
    ]) {
      expect(errorText(code)).not.toContain(t("genericError"));
    }
    expect(errorText({ NoSuchProfile: "kimi" })).toContain("kimi");
    expect(errorText({ NoSuchSession: 3 })).toContain("3");
    expect(errorText("NoCheckpoint")).toBe(t("nothingToUndo"));
  });
  it("Create's NeedsRemoteLogin / Git / CannotStart read as sentences, not JSON", () => {
    const login = errorText({ NeedsRemoteLogin: { command: ["claude", "login"] } });
    const git = errorText({ Git: "fatal: not a repository" });
    const start = errorText({ CannotStart: "claude" });
    for (const text of [login, git, start]) {
      // 兜底的样子是「操作失败： {JSON}」；git 那句自己就叫「git 操作失败：…」，所以只看开头。
      expect(text.startsWith(t("genericError"))).toBe(false);
      expect(text).not.toContain("{");
    }
    expect(login).toContain("claude login");
    expect(git).toContain("fatal: not a repository");
    expect(start).toContain("claude");
  });
  it("unknown codes do not throw and show the JSON", () => {
    expect(errorText({ Weird: [1] })).toBe(`${t("genericError")} {"Weird":[1]}`);
    expect(() => errorText(undefined)).not.toThrow();
    const loop: Record<string, unknown> = {};
    loop.self = loop;
    expect(() => errorText(loop)).not.toThrow();
    expect(() => errorText(10n)).not.toThrow();
    expect(errorText({ SessionEnded: "garbage" })).toContain(t("genericError"));
  });
});

describe("profileChoices", () => {
  const e = (name: string, status: unknown, extra: Partial<ProfileEntry> = {}): ProfileEntry => ({
    name, label: name.toUpperCase(), note: `${name} note`, status, ...extra,
  });
  it("Ready first with their note; others after with an explanation; backend-only dropped", () => {
    const items = profileChoices([
      e("a", "NeedsSecret"), e("b", "Ready"), e("llm", "Ready", { backend_only: true }),
      e("c", { NotInstalled: { command: "kimi" } }), e("d", "Ready"),
    ]);
    expect(items.map((i) => i.name)).toEqual(["b", "d", "a", "c"]);
    expect(items[0]).toMatchObject({ label: "B", description: "b note", ready: true });
    expect(items[2]!.ready).toBe(false);
    expect(items[2]!.description).not.toBe("");
    expect(items[3]!.description).toContain("kimi");
  });
});

describe("instance guard", () => {
  it("only an exactly matching, known instance passes", () => {
    expect(rowIsCurrent(7, 7)).toBe(true);
    expect(rowIsCurrent(7, 8)).toBe(false);
    expect(rowIsCurrent(null, null)).toBe(false);
    expect(rowIsCurrent(7, undefined)).toBe(false);
    expect(rowIsCurrent(undefined, 7)).toBe(false);
  });

  it("sessionRow takes tree rows and OpenTargets, never a bare id", () => {
    expect(sessionRow(row(3, 7))).toMatchObject({ id: 3, instance: 7, isAgent: true, dir: "/w/app" });
    expect(sessionRow({ id: 3, label: "x", instance: 7, dir: "/w" })).toMatchObject({ id: 3, instance: 7 });
    expect(sessionRow(3)).toBeUndefined();
    expect(sessionRow({ kind: "session", session: s(1, "/w") })).toBeUndefined(); // 缺 instance
  });

  for (const kind of ["Stop", "Kill", "Undo", "Diff"] as const) {
    it(`${kind}: menu opened before a restart, invoked after the board polled the new instance → refused, nothing sent`, async () => {
      const c = new FakeConn();
      const { env, refreshes } = fakeEnv(c);
      const stale = row(1, 7); // 菜单是在实例 7 的列表上打开的
      c.inst = 8; // 看板已经拿到实例 8 的列表
      confirmAnswer = t("kill");
      await runAction(env, kind, stale);
      expect(sent(c)).toEqual([]);
      expect(warnings.some((w) => w[0] === t("daemonRestartedRetry"))).toBe(true);
      expect(refreshes()).toBeGreaterThan(0);
    });
  }

  it("refuses a row whose list had no known instance", async () => {
    const c = new FakeConn();
    c.inst = null;
    const { env } = fakeEnv(c);
    await runAction(env, "Stop", row(1, null));
    expect(sent(c)).toEqual([]);
  });

  it("Kill: restart while the confirm box is open → refused after confirming", async () => {
    const c = new FakeConn();
    const { env } = fakeEnv(c);
    win.showWarningMessage = (...a) => {
      warnings.push(a);
      if (a.length > 2) { c.inst = 8; return Promise.resolve(t("kill")); }
      return Promise.resolve(undefined);
    };
    await runAction(env, "Kill", row(1, 7));
    expect(sent(c)).toEqual([]);
  });

  it("InstanceChangedError from the connection (second line of defence) → restart message, no error box", async () => {
    const c = new FakeConn();
    c.answers.Stop = () => { throw new InstanceChangedError(7, 8); };
    const { env } = fakeEnv(c);
    await runAction(env, "Stop", row(1, 7));
    expect(warnings.some((w) => w[0] === t("daemonRestartedRetry"))).toBe(true);
    expect(errors).toEqual([]);
  });
});

describe("actions", () => {
  it("Stop sends Stop{id} on the board connection and refreshes", async () => {
    const c = new FakeConn();
    const { env, refreshes } = fakeEnv(c);
    await runAction(env, "Stop", row(4, 7));
    expect(sent(c)).toEqual([{ Stop: { id: 4 } }]);
    expect(refreshes()).toBe(1);
  });

  it("Kill asks modally first; cancelling sends nothing", async () => {
    const c = new FakeConn();
    const { env } = fakeEnv(c);
    confirmAnswer = undefined;
    await runAction(env, "Kill", row(4, 7));
    expect(sent(c)).toEqual([]);
    expect(warnings[0]![1]).toEqual({ modal: true });
    confirmAnswer = t("kill");
    await runAction(env, "Kill", row(4, 7));
    expect(sent(c)).toEqual([{ Kill: { id: 4 } }]);
  });

  it("Undo does not ask (the terminal dct does not either) and reports NoCheckpoint as nothingToUndo", async () => {
    const c = new FakeConn();
    c.answers.Undo = () => { throw new DaemonError("NoCheckpoint"); };
    const { env } = fakeEnv(c);
    await runAction(env, "Undo", row(4, 7));
    expect(sent(c)).toEqual([{ Undo: { id: 4 } }]);
    expect(warnings.filter((w) => w.length > 2)).toEqual([]); // 没有确认框
    expect([...infos, ...warnings, ...errors].some((m) => m[0] === t("nothingToUndo"))).toBe(true);
  });

  it("NotAnAgentSession has its own text; other codes go through errorText", async () => {
    const c = new FakeConn();
    c.answers.Stop = () => { throw new DaemonError({ NoSuchSession: 4 }); };
    c.answers.Undo = () => { throw new DaemonError("NotAnAgentSession"); };
    const { env } = fakeEnv(c);
    await runAction(env, "Stop", row(4, 7));
    expect(errors.at(-1)![0]).toBe(errorText({ NoSuchSession: 4 }));
    await runAction(env, "Undo", row(4, 7));
    expect([...infos, ...warnings, ...errors].some((m) => m[0] === t("notAnAgentSession"))).toBe(true);
  });

  it("Undo / Diff on a shell row send nothing", async () => {
    const c = new FakeConn();
    const { env } = fakeEnv(c);
    await runAction(env, "Undo", row(4, 7, { is_agent: false }));
    await runAction(env, "Diff", row(4, 7, { is_agent: false }));
    expect(sent(c)).toEqual([]);
  });

  it("Diff hands the snapshot to the board; empty diff says so", async () => {
    const c = new FakeConn();
    c.answers.Diff = { Diff: [{ path: "a.ts", added: 2, removed: 1 }] };
    const { env, diffs } = fakeEnv(c);
    await runAction(env, "Diff", row(4, 7));
    expect(sent(c)).toEqual([{ Diff: { id: 4 } }]);
    expect(diffs).toEqual([{ instance: 7, id: 4, dir: "/w/app", files: [{ path: "a.ts", added: 2, removed: 1 }] }]);
    c.answers.Diff = { Diff: [] };
    await runAction(env, "Diff", row(4, 7));
    expect(infos.some((m) => m[0] === t("noChanges"))).toBe(true);
  });
});

describe("diff snapshot in the board", () => {
  beforeEach(() => vi.useFakeTimers());
  afterEach(() => vi.useRealTimers());

  it("one Diff per command; expanding / re-rendering / polling never calls Diff again", async () => {
    const c = new FakeConn();
    c.list = [s(4, "/w/app")];
    c.answers.Diff = { Diff: [{ path: "src/a.ts", added: 3, removed: 2 }] };
    const b = new BoardProvider(asConn(c));
    b.start();
    await flush();
    const env: CommandEnv = { board: b, openSession: () => undefined };
    const [proj] = b.getChildren();
    const [sess] = b.getChildren(proj);
    expect(b.getTreeItem(sess!).collapsibleState).toBe(vscode.TreeItemCollapsibleState.None);
    expect(b.getChildren(sess)).toEqual([]);

    await runAction(env, "Diff", sess);
    const diffCalls = () => c.calls.filter((r) => typeof r === "object" && "Diff" in r).length;
    expect(diffCalls()).toBe(1);

    for (let i = 0; i < 3; i++) {
      await vi.advanceTimersByTimeAsync(1000); // 看板照常轮询
      const [p] = b.getChildren();
      const [r] = b.getChildren(p);
      expect(b.getTreeItem(r!).collapsibleState).toBe(vscode.TreeItemCollapsibleState.Expanded);
      const files = b.getChildren(r);
      expect(files).toHaveLength(1);
      const item = b.getTreeItem(files[0]!);
      expect(item.label).toBe("src/a.ts");
      expect(item.description).toBe("+3 −2");
      expect(item.command?.command).toBe("dct.openDiffFile");
      expect(b.getChildren(files[0])).toEqual([]);
    }
    expect(diffCalls()).toBe(1);
    b.dispose();
  });

  it("the snapshot is dropped when the daemon instance changes or the session goes away", async () => {
    const c = new FakeConn();
    c.list = [s(4, "/w/app"), s(5, "/w/app")];
    const b = new BoardProvider(asConn(c));
    b.start();
    await flush();
    b.setDiff(7, 4, "/w/app", [{ path: "a", added: 1, removed: 0 }]);
    b.setDiff(7, 5, "/w/app", [{ path: "b", added: 1, removed: 0 }]);
    c.list = [s(5, "/w/app")];
    await vi.advanceTimersByTimeAsync(1000);
    let rows = b.getChildren(b.getChildren()[0]);
    expect(b.getChildren(rows[0])).toHaveLength(1); // 5 还在
    c.inst = 8;
    c.list = [s(4, "/w/app"), s(5, "/w/app")];
    c.onInstanceChanged.fire();
    await vi.advanceTimersByTimeAsync(1000);
    rows = b.getChildren(b.getChildren()[0]);
    expect(rows.map((r) => b.getChildren(r).length)).toEqual([0, 0]);
    b.dispose();
  });
});

describe("openDiffFile", () => {
  let opened: unknown[][] = [];
  let origExec: typeof vscode.commands.executeCommand;
  beforeEach(() => {
    opened = [];
    origExec = vscode.commands.executeCommand;
    vscode.commands.executeCommand = ((...a: unknown[]) => { opened.push(a); return Promise.resolve(undefined); }) as typeof origExec;
  });
  afterEach(() => { vscode.commands.executeCommand = origExec; });

  it("opens dir/path when it is a regular file, warns otherwise", async () => {
    const here = new URL(".", import.meta.url).pathname;
    await openDiffFile({ kind: "diffFile", dir: here, file: { path: "commands.test.ts", added: 0, removed: 0 }, instance: 7, sessionId: 1 });
    expect(opened).toHaveLength(1);
    expect((opened[0]![1] as { path: string }).path).toBe(`${here}commands.test.ts`);
    await openDiffFile({ kind: "diffFile", dir: here, file: { path: "gone.ts", added: 0, removed: 3 }, instance: 7, sessionId: 1 });
    await openDiffFile({ kind: "diffFile", dir: here, file: { path: ".", added: 0, removed: 0 }, instance: 7, sessionId: 1 });
    expect(opened).toHaveLength(1);
    expect(warnings.length).toBe(2);
  });
});

describe("newSession", () => {
  const profiles: Response = {
    Profiles: {
      entries: [
        { name: "codex", label: "Codex", note: "n1", status: "NeedsSecret" },
        { name: "claude", label: "Claude", note: "n2", status: "Ready" },
      ],
      warnings: [],
    },
  };

  it("Projects → pick dir → Profiles → pick Ready → Create{remember:true} → opens with the instance read with the reply", async () => {
    const c = new FakeConn();
    c.inst = 7;
    c.answers.Projects = { Projects: { recent: ["/r"], pinned: ["/p"] } };
    c.answers.Profiles = profiles;
    c.answers.Create = { Created: { id: 12 } };
    c.instOnReply = 9; // 回答到达时连接认定的实例（比如刚重启后第一次握手）
    const { env, opened, refreshes } = fakeEnv(c);
    pickQueue = [
      (items) => items.find((i) => (i as { dir?: string }).dir === "/p"),
      (items) => items.find((i) => i.label === "Claude"),
    ];
    await newSession(env);
    expect(sent(c)).toEqual([
      "Projects",
      { Profiles: { lang: "Zh" } },
      { Create: { dir: "/p", profile: "claude", remember: true } },
    ]);
    expect(opened).toEqual([{ id: 12, label: "claude", instance: 9, dir: "/p" }]);
    expect(refreshes()).toBe(1);
    // 第一个列表：pinned 在 recent 前，最后一项是「选择文件夹…」
    const dirs = (quickPicks[0]![0] as { dir?: string; label: string }[]);
    expect(dirs.map((d) => d.dir)).toEqual(["/p", "/r", undefined]);
    expect(dirs.at(-1)!.label).toBe(t("chooseFolder"));
  });

  it("choosing a non-Ready profile only says to finish setup in terminal dct", async () => {
    const c = new FakeConn();
    c.answers.Projects = { Projects: { recent: [], pinned: ["/p"] } };
    c.answers.Profiles = profiles;
    const { env, opened } = fakeEnv(c);
    pickQueue = [(items) => items[0], (items) => items.find((i) => i.label === "Codex")];
    await newSession(env);
    expect(sent(c).some((r) => typeof r === "object" && "Create" in r)).toBe(false);
    expect(opened).toEqual([]);
    expect(infos.some((m) => m[0] === t("finishSetupInTerminal"))).toBe(true);
  });

  it("choose folder… uses the open dialog", async () => {
    const c = new FakeConn();
    c.answers.Projects = { Projects: { recent: [], pinned: [] } };
    c.answers.Profiles = profiles;
    c.answers.Create = { Created: { id: 1 } };
    win.showOpenDialog = () => Promise.resolve([vscode.Uri.file("/picked")]);
    const { env, opened } = fakeEnv(c);
    pickQueue = [(items) => items.at(-1), (items) => items.find((i) => i.label === "Claude")];
    await newSession(env);
    expect(opened[0]).toMatchObject({ id: 1, dir: "/picked", instance: 7 });
  });

  it("Create errors are shown via errorText and nothing opens", async () => {
    const c = new FakeConn();
    c.answers.Projects = { Projects: { recent: [], pinned: ["/p"] } };
    c.answers.Profiles = profiles;
    c.answers.Create = () => { throw new DaemonError({ NotAGitRepo: "/p" }); };
    const { env, opened } = fakeEnv(c);
    pickQueue = [(items) => items[0], (items) => items.find((i) => i.label === "Claude")];
    await newSession(env);
    expect(opened).toEqual([]);
    expect(errors.at(-1)![0]).toBe(errorText({ NotAGitRepo: "/p" }));
  });
});
