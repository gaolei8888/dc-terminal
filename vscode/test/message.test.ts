import { afterEach, beforeEach, describe, expect, it } from "vitest";
import * as vscode from "vscode";
import type { Node } from "../src/board";
import { DaemonError, Emitter, InstanceChangedError, type DaemonConnection } from "../src/daemon";
import { t } from "../src/i18n";
import { sendMessage, type MessageEnv } from "../src/message";
import type { PeerView, Request, Response, SessionInfo } from "../src/protocol";

const s = (id: number, dir: string, extra: Partial<SessionInfo> = {}): SessionInfo => ({
  id, profile: "claude", dir, state: "Idle", activity: "", is_agent: true, last_active_ms: 1, ...extra,
});

type Answer = Response | (() => Response);

/** 假连接：按请求名排队回话；记下 expectInstance / call / close。 */
class FakeConn {
  onInstanceChanged = new Emitter<void>();
  inst: number | null | undefined = 7;
  expected: (number | null)[] = [];
  calls: Request[] = [];
  closed = false;
  answers: Record<string, Answer[]> = {};
  state() { return { kind: "ok" as const }; }
  currentInstance() { return this.inst; }
  expectInstance(id: number | null) { this.expected.push(id); }
  close() { this.closed = true; }
  async call(req: Request): Promise<Response> {
    this.calls.push(req);
    const name = typeof req === "string" ? req : Object.keys(req)[0]!;
    const a = this.answers[name]?.shift();
    if (a === undefined) return "Ok";
    return typeof a === "function" ? a() : a;
  }
}
const asConn = (c: FakeConn) => c as unknown as DaemonConnection;

let board: FakeConn;
let made: FakeConn[];
let nextConn: (() => FakeConn) | undefined;
let refreshes: number;
let env: MessageEnv;

type Fn = (...args: unknown[]) => unknown;
const win = vscode.window as unknown as Record<string, Fn>;
const saved: Record<string, Fn | undefined> = {};
let warnings: string[];
let infos: string[];
let quickPicks: unknown[][];
let pickQueue: ((items: { label: string }[]) => unknown)[];
let inputs: (string | undefined)[];
let inputCalls: number;

const status = (logged_in: boolean): Response => ({ Mesh: { logged_in, name: "Mac 2", in_group: true } });
const peers = (list: PeerView[]): Response => ({ MeshPeers: list });
const sendCalls = () => made.flatMap((c) => c.calls).filter((r): r is { MeshSend: { to: string; text: string; from_session: number | null } } =>
  typeof r === "object" && "MeshSend" in r);

beforeEach(() => {
  board = new FakeConn();
  made = [];
  nextConn = undefined;
  refreshes = 0;
  env = {
    board: { connection: () => asConn(board), refresh: () => { refreshes += 1; }, setDiff: () => undefined },
    createConnection: () => {
      const c = nextConn?.() ?? new FakeConn();
      made.push(c);
      return asConn(c);
    },
  };
  for (const k of ["showWarningMessage", "showInformationMessage", "showErrorMessage", "showQuickPick", "showInputBox"]) saved[k] = win[k];
  warnings = []; infos = []; quickPicks = []; pickQueue = []; inputs = []; inputCalls = 0;
  win.showWarningMessage = (m) => { warnings.push(String(m)); return Promise.resolve(undefined); };
  win.showErrorMessage = (m) => { warnings.push(String(m)); return Promise.resolve(undefined); };
  win.showInformationMessage = (m) => { infos.push(String(m)); return Promise.resolve(undefined); };
  win.showQuickPick = (items, ...rest) => {
    quickPicks.push([items, ...rest]);
    const next = pickQueue.shift();
    return Promise.resolve(next === undefined ? undefined : next(items as { label: string }[]));
  };
  win.showInputBox = () => { inputCalls += 1; return Promise.resolve(inputs.shift()); };
});
afterEach(() => {
  for (const [k, v] of Object.entries(saved)) win[k] = v as Fn;
});

const localRow = (id: number, instance: number | null): Node => ({ kind: "session", session: s(id, "/p"), instance });

describe("sendMessage", () => {
  it("send to local row uses #id address and pins instance", async () => {
    board.answers.MeshStatus = [status(true)];
    inputs = ["hi"];
    nextConn = () => { const c = new FakeConn(); c.answers.MeshSend = [{ MeshSent: "Delivered" }]; return c; };
    await sendMessage(env, localRow(3, 7));
    expect(made).toHaveLength(1);
    expect(made[0]!.expected).toEqual([7]);
    expect(made[0]!.calls).toEqual([{ MeshSend: { to: "Mac 2/#3", text: "hi", from_session: null } }]);
    expect(infos).toContain(t("msgDelivered", "Mac 2/#3"));
    expect(made[0]!.closed).toBe(true);
  });

  it("stale row (board already on another instance) sends nothing", async () => {
    board.answers.MeshStatus = [status(true)];
    board.inst = 8;
    inputs = ["hi"];
    await sendMessage(env, localRow(3, 7));
    expect(sendCalls()).toEqual([]);
    expect(warnings).toContain(t("daemonRestartedRetry"));
    expect(refreshes).toBe(1);
  });

  it("send to local target refuses when instance changed", async () => {
    board.answers.MeshStatus = [status(true)];
    inputs = ["hi"];
    nextConn = () => { const c = new FakeConn(); c.answers.MeshSend = [() => { throw new InstanceChangedError(7, 8); }]; return c; };
    await sendMessage(env, localRow(3, 7));
    expect(warnings).toContain(t("daemonRestartedRetry"));
    expect(refreshes).toBe(1);
    expect(made[0]!.closed).toBe(true);
  });

  it("notLoggedIn stops before asking anything", async () => {
    board.answers.MeshStatus = [status(false)];
    await sendMessage(env);
    expect(quickPicks).toHaveLength(0);
    expect(inputCalls).toBe(0);
    expect([...infos, ...warnings]).toContain(t("msgNotLoggedIn"));
  });

  it("palette: lists local and peer targets, pins the List instance for local", async () => {
    board.answers.MeshStatus = [status(true)];
    board.answers.List = [{ Sessions: [s(3, "/p", { tag: "dct" })] }];
    const peerConn = new FakeConn();
    peerConn.answers.MeshPeers = [peers([{ name: "B", online: true, os: "macos", sessions: [{ name: "web", state: "忙", dir: "/w" }], tentacles: [] }])];
    const sendConn = new FakeConn();
    sendConn.answers.MeshSend = [{ MeshSent: "Queued" }];
    const queue = [peerConn, sendConn];
    nextConn = () => queue.shift()!;
    pickQueue = [(items) => items[0]];
    inputs = ["hello"];
    await sendMessage(env);
    const items = quickPicks[0]![0] as { label: string }[];
    expect(items.map((i) => i.label)).toEqual(["Mac 2 / dct（#3）", "B / web"]);
    expect(sendConn.expected).toEqual([7]);
    expect(sendConn.calls).toEqual([{ MeshSend: { to: "Mac 2/#3", text: "hello", from_session: null } }]);
    expect(infos).toContain(t("msgQueued", "Mac 2/#3"));
  });

  it("remote target does not pin an instance", async () => {
    board.answers.MeshStatus = [status(true)];
    board.answers.List = [{ Sessions: [] }];
    const peerConn = new FakeConn();
    peerConn.answers.MeshPeers = [peers([{ name: "B", online: true, os: "macos", sessions: [{ name: "web", state: "忙", dir: "/w" }], tentacles: [] }])];
    const sendConn = new FakeConn();
    sendConn.answers.MeshSend = [{ MeshSent: "Delivered" }];
    const queue = [peerConn, sendConn];
    nextConn = () => queue.shift()!;
    pickQueue = [(items) => items[0]];
    inputs = ["x"];
    await sendMessage(env);
    expect(sendConn.expected).toEqual([]);
    expect(sendConn.calls).toEqual([{ MeshSend: { to: "B/web", text: "x", from_session: null } }]);
  });

  it("peers unavailable still offers local targets", async () => {
    board.answers.MeshStatus = [status(true)];
    board.answers.List = [{ Sessions: [s(3, "/p")] }];
    const peerConn = new FakeConn();
    peerConn.answers.MeshPeers = [() => { throw new Error("boom"); }];
    nextConn = () => peerConn;
    await sendMessage(env);
    const items = quickPicks[0]![0] as { label: string }[];
    expect(items).toHaveLength(1);
    expect(warnings).toContain(t("msgPeersUnavailable"));
  });

  it("ambiguous remote name offers candidates and resends by #id", async () => {
    board.answers.MeshStatus = [status(true)];
    board.answers.List = [{ Sessions: [] }];
    const peerConn = new FakeConn();
    peerConn.answers.MeshPeers = [peers([{ name: "B", online: true, os: "macos", sessions: [{ name: "web", state: "忙", dir: "/w" }], tentacles: [] }])];
    const send1 = new FakeConn();
    send1.answers.MeshSend = [{ MeshSent: { NoSuchSession: ["#4 web（/w）", "#5 web（/v）"] } }];
    const send2 = new FakeConn();
    send2.answers.MeshSend = [{ MeshSent: "Delivered" }];
    const queue = [peerConn, send1, send2];
    nextConn = () => queue.shift()!;
    pickQueue = [(items) => items[0], (items) => items[1]];
    inputs = ["yo"];
    await sendMessage(env);
    expect(sendCalls().map((c) => c.MeshSend.to)).toEqual(["B/web", "B/#5"]);
    expect(sendCalls()[1]!.MeshSend.text).toBe("yo");
    expect(infos).toContain(t("msgDelivered", "B/#5"));
  });

  it("empty text sends nothing", async () => {
    board.answers.MeshStatus = [status(true)];
    inputs = [""];
    await sendMessage(env, localRow(3, 7));
    expect(sendCalls()).toEqual([]);
  });

  it("MeshProblem error is translated", async () => {
    board.answers.MeshStatus = [status(true)];
    inputs = ["hi"];
    nextConn = () => { const c = new FakeConn(); c.answers.MeshSend = [() => { throw new DaemonError({ Mesh: "TooLong" }); }]; return c; };
    await sendMessage(env, localRow(3, 7));
    expect(warnings).toContain(t("msgTooLong"));
  });

  it("failed outcome is a warning, not info", async () => {
    board.answers.MeshStatus = [status(true)];
    inputs = ["hi"];
    nextConn = () => { const c = new FakeConn(); c.answers.MeshSend = [{ MeshSent: "SessionStopped" }]; return c; };
    await sendMessage(env, localRow(3, 7));
    expect(warnings).toContain(t("msgSessionStopped"));
    expect(infos).toEqual([]);
  });
});
