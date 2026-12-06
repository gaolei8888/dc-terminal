import * as vscode from "vscode";
import { AskingNotifier, sessionLabel, showAsking, type OpenTarget } from "./asking";
import { InstanceChangedError, MismatchError, isDaemonAbsent, type DaemonConnection } from "./daemon";
import { t } from "./i18n";
import type { ProbeResult } from "./lifecycle";
import { PROTOCOL_VERSION, type FileStat, type SessionInfo, type SessionState } from "./protocol";
import { filterByScope, type BoardScope } from "./scope";

export { sessionLabel };

export function groupSessions(list: SessionInfo[]): { dir: string; sessions: SessionInfo[] }[] {
  const byDir = new Map<string, SessionInfo[]>();
  for (const s of list) {
    if (s.machine !== undefined && s.machine !== "") continue;
    const group = byDir.get(s.dir);
    if (group === undefined) byDir.set(s.dir, [s]);
    else group.push(s);
  }
  const newest = (g: SessionInfo[]): number => Math.max(...g.map((s) => s.last_active_ms ?? 0));
  return [...byDir.entries()]
    .map(([dir, sessions]) => ({ dir, sessions: sessions.sort((a, b) => a.id - b.id) }))
    .sort((a, b) => newest(b.sessions) - newest(a.sessions));
}

export function stateIcon(s: SessionState): string {
  switch (s) {
    case "Working":
      return "sync~spin";
    case "Asking":
      return "question";
    case "Idle":
      return "circle-outline";
    case "Failed":
      return "error";
    case "Stopped":
      return "debug-stop";
    default:
      return "dash";
  }
}

export type Node =
  | { kind: "info"; text: string; /** 点这一行执行的命令 */ command?: string }
  /** `instance`：在建这个节点那一刻随 `sessions` 一起拿下，展开时原样传给每一行。 */
  | { kind: "project"; dir: string; sessions: SessionInfo[]; instance: number | null }
  /** `instance`：这一行来自的 `List` 是在哪个守护进程实例上拿到的。 */
  | { kind: "session"; session: SessionInfo; instance: number | null }
  /** 「看改动」那一次 `Diff` 的一个文件（快照，展开 / 刷新都不会再调 `Diff`）。 */
  | { kind: "diffFile"; dir: string; file: FileStat; instance: number | null; sessionId: number };

interface DiffSnapshot {
  instance: number;
  id: number;
  dir: string;
  files: FileStat[];
}

const diffKey = (instance: number | null, id: number): string => `${String(instance)}:${id}`;

/** `down` = 确实没在跑（可以起）；`unresponsive` = 有人但不答（⛔ 不给「启动」）。 */
type Status = "ok" | "down" | "unresponsive" | "mismatch";

export interface BoardOptions {
  intervalMs?: number;
  /** 找得到 dct 吗？false 时「没运行」那一行改成「找不到 dct」（点了去设置）。 */
  hasDct?: () => boolean;
  /**
   * 版本对不上时，用全新连接探一次（mismatch 的连接永远是 mismatch，只有新连接看得到守护进程已经换了）。
   * 报 `alive` → `onRecovered()`（换新连接）。用户自己在终端里 `dct restart` 也能这样接回来。
   */
  probe?: () => Promise<ProbeResult>;
  onRecovered?: () => void;
  /** 版本对不上时多久探一次，默认 3000ms。 */
  mismatchProbeMs?: number;
  /** 看板只显示哪些会话：范围 + 当前工作区文件夹。不给 = 全部。每次画树时现读。 */
  scope?: () => { scope: BoardScope; folders: string[] };
  /** 每次拿到新列表（或清空）之后调：状态栏「在等你」用。⛔ 给的是全部会话，不按范围过滤。 */
  onSessions?: (list: SessionInfo[], instance: number | null) => void;
}

export class BoardProvider implements vscode.TreeDataProvider<Node> {
  private readonly changed = new vscode.EventEmitter<Node | undefined>();
  readonly onDidChangeTreeData = this.changed.event;

  private sessions: SessionInfo[] = [];
  /** `sessions` 是在哪个守护进程实例上拿到的。 */
  private instance: number | null = null;
  private status: Status | undefined;
  private notifier = new AskingNotifier();
  private timer: ReturnType<typeof setInterval> | undefined;
  private subscription: { dispose(): void } | undefined;
  private polling = false;
  private failures = 0;
  private refreshQueued = false;
  private disposed = false;
  private generation = 0;
  /** 版本对不上时守护进程说的协议号（0 = 答不上 Hello）。 */
  private mismatchDaemon = 0;
  private lastProbeAt = 0;
  private probing = false;
  /** 这一代连接已经请求过换新连接：不再重复请求。 */
  private recoveryRequested = false;
  /**
   * 「看改动」的结果，按 (实例, 会话号) 存。⛔ 只有 `dct.diff` 命令往里写：`Diff` 会在用户项目里
   * 跑 `git add -N .`，所以展开、轮询、重画一律只读这份快照，绝不再调 `Diff`。
   */
  private readonly diffs = new Map<string, DiffSnapshot>();

  constructor(
    private conn: DaemonConnection,
    private readonly options: BoardOptions = {},
  ) {}

  /** 换一条连接（Task 9 的重连用）。旧连接不归这里关。 */
  setConnection(conn: DaemonConnection): void {
    this.subscription?.dispose();
    this.conn = conn;
    this.generation += 1;
    this.polling = false;
    this.probing = false;
    this.recoveryRequested = false;
    this.failures = 0;
    this.teardown();
    if (this.timer !== undefined) this.listen();
    void this.poll();
  }

  start(): void {
    if (this.timer !== undefined || this.disposed) return;
    this.listen();
    this.timer = setInterval(() => void this.poll(), this.options.intervalMs ?? 1000);
    void this.poll();
  }

  refresh(): void {
    void this.poll();
  }

  /** 只重画、不重拉（范围或工作区文件夹变了）。 */
  redraw(): void {
    if (!this.disposed) this.changed.fire(undefined);
  }

  /** 看板现在用的连接：会话命令也走它，行上的实例和它比。 */
  connection(): DaemonConnection {
    return this.conn;
  }

  /** 记下一次 `Diff` 的结果，在该会话下面显示成文件子节点。空列表 = 去掉。 */
  setDiff(instance: number, id: number, dir: string, files: FileStat[]): void {
    const key = diffKey(instance, id);
    if (files.length === 0) this.diffs.delete(key);
    else this.diffs.set(key, { instance, id, dir, files: [...files] });
    if (!this.disposed) this.changed.fire(undefined);
  }


  dispose(): void {
    this.disposed = true;
    if (this.timer !== undefined) clearInterval(this.timer);
    this.timer = undefined;
    this.subscription?.dispose();
    this.subscription = undefined;
    this.changed.dispose();
  }

  private listen(): void {
    this.subscription = this.conn.onInstanceChanged.event(() => {
      // 同步只做清理；重新拉取放到下一拍（监听器里发的请求会被连接的队列冲掉）。幂等。
      this.teardown();
      if (this.refreshQueued) return;
      this.refreshQueued = true;
      setImmediate(() => {
        this.refreshQueued = false;
        if (!this.disposed) void this.poll();
      });
    });
  }

  private teardown(): void {
    this.sessions = [];
    this.instance = null;
    this.diffs.clear();
    this.status = undefined;
    this.failures = 0;
    this.notifier = new AskingNotifier();
    this.options.onSessions?.([], null);
    if (!this.disposed) this.changed.fire(undefined);
  }

  private async poll(): Promise<void> {
    if (this.polling || this.disposed) return;
    if (this.status === "mismatch" && this.options.probe !== undefined) {
      // 这条连接再问也只会是 mismatch：改用新连接探。
      void this.probeMismatch();
      return;
    }
    this.polling = true;
    const gen = this.generation;
    try {
      const resp = await this.conn.call("List");
      if (this.disposed || gen !== this.generation) return;
      if (typeof resp === "object" && "Sessions" in resp) {
        this.failures = 0;
        this.status = "ok";
        this.sessions = resp.Sessions.filter((s) => s.machine === undefined || s.machine === "");
        // 回答刚到、还在同一个微任务里：连接认定的实例就是答这条 List 的那个。
        this.instance = this.conn.currentInstance() ?? null;
        this.pruneDiffs();
        showAsking(this.sessions, this.notifier.update(this.sessions), this.instance);
      } else {
        // 答的不是会话列表：当一次失败，和超时一样连续两次才显示「没有回应」。
        this.fail(false);
      }
    } catch (error) {
      if (this.disposed || gen !== this.generation) return;
      // 实例变了：onInstanceChanged 已清理并排了下一拍的重新拉取，这里不碰状态。
      if (error instanceof InstanceChangedError) return;
      const st = this.conn.state();
      if (error instanceof MismatchError || st.kind === "mismatch") {
        if (this.status !== "mismatch") this.lastProbeAt = Date.now();
        this.status = "mismatch";
        this.mismatchDaemon = error instanceof MismatchError ? error.daemon : st.kind === "mismatch" ? st.daemon : 0;
        this.sessions = [];
      } else {
        // 连不上（socket 不在 / 被拒）= 没在跑，立刻显示。其余（超时、答了个错、中途断）= 可能活着
        // 但卡住：连续两次才显示「没有回应」，⛔ 那一行不给「启动」（再起一个会抢走 socket）。
        this.fail(isDaemonAbsent(error));
      }
    } finally {
      if (gen === this.generation) this.polling = false;
    }
    if (!this.disposed && gen === this.generation) {
      this.options.onSessions?.(this.sessions, this.instance);
      this.changed.fire(undefined);
    }
  }

  private async probeMismatch(): Promise<void> {
    const probe = this.options.probe;
    if (probe === undefined || this.probing || this.recoveryRequested) return;
    const now = Date.now();
    if (now - this.lastProbeAt < (this.options.mismatchProbeMs ?? 3000)) return;
    this.probing = true;
    this.lastProbeAt = now;
    const gen = this.generation;
    let found: ProbeResult | undefined;
    try {
      found = await probe();
    } catch {
      found = undefined;
    } finally {
      this.probing = false;
    }
    if (this.disposed || gen !== this.generation || this.status !== "mismatch" || this.recoveryRequested) return;
    if (found === "alive") {
      this.recoveryRequested = true;
      this.options.onRecovered?.();
    }
  }

  /** 会话没了、或快照来自别的实例：快照作废。 */
  private pruneDiffs(): void {
    for (const [key, d] of this.diffs) {
      if (d.instance !== this.instance || !this.sessions.some((s) => s.id === d.id)) this.diffs.delete(key);
    }
  }

  /** `absent`：立刻 down。否则留着上次的列表，连续第二次才显示 unresponsive。 */
  private fail(absent: boolean): void {
    this.failures += 1;
    if (!absent && this.failures < 2) return;
    this.status = absent ? "down" : "unresponsive";
    this.sessions = [];
  }

  getChildren(node?: Node): Node[] {
    if (node === undefined) {
      if (this.status === "down") {
        if (this.options.hasDct?.() === false) return [{ kind: "info", text: t("dctNotFound"), command: "dct.openSettings" }];
        return [{ kind: "info", text: t("daemonDown"), command: "dct.startDaemon" }];
      }
      if (this.status === "unresponsive") return [{ kind: "info", text: t("daemonUnresponsive") }];
      if (this.status === "mismatch") {
        // 守护进程比插件新：重启修不好，只能更新插件。
        if (this.mismatchDaemon > PROTOCOL_VERSION) {
          return [{ kind: "info", text: t("extensionTooOld", String(this.mismatchDaemon), String(PROTOCOL_VERSION)) }];
        }
        return [{ kind: "info", text: t("versionMismatch"), command: "dct.restartDaemon" }];
      }
      if (this.status === undefined && this.sessions.length === 0) return [{ kind: "info", text: t("connecting") }];
      if (this.status === "ok" && this.sessions.length === 0) return [{ kind: "info", text: t("noSessions") }];
      const instance = this.instance;
      const view = this.options.scope?.();
      const visible = view === undefined ? this.sessions : filterByScope(this.sessions, view.scope, view.folders);
      if (this.status === "ok" && visible.length === 0) {
        // 别的项目有会话、这个项目没有：说清楚，并给一个「看全部」的入口。
        return [{ kind: "info", text: t("noSessionsHere", String(this.sessions.length)), command: "dct.showAllProjects" }];
      }
      return groupSessions(visible).map((g) => ({ kind: "project", dir: g.dir, sessions: g.sessions, instance }));
    }
    if (node.kind === "project") {
      // ⛔ 不能读 this.instance：VS Code 可能在下一次 List（换了实例）之后才展开这个旧节点。
      return node.sessions.map((session) => ({ kind: "session", session, instance: node.instance }));
    }
    if (node.kind === "session") {
      // 只读快照；⛔ 这里绝不调 Diff。
      const d = this.diffs.get(diffKey(node.instance, node.session.id));
      if (d === undefined) return [];
      return d.files.map((file) => ({ kind: "diffFile", dir: d.dir, file, instance: node.instance, sessionId: d.id }));
    }
    return [];
  }

  getTreeItem(node: Node): vscode.TreeItem {
    if (node.kind === "info") {
      const item = new vscode.TreeItem(node.text, vscode.TreeItemCollapsibleState.None);
      item.contextValue = "info";
      if (node.command !== undefined) item.command = { command: node.command, title: node.text };
      return item;
    }
    if (node.kind === "project") {
      const base = node.dir.replace(/[\\/]+$/, "").split(/[\\/]/).pop() || node.dir;
      const item = new vscode.TreeItem(base, vscode.TreeItemCollapsibleState.Expanded);
      item.description = node.dir;
      item.tooltip = node.dir;
      item.contextValue = "project";
      return item;
    }
    if (node.kind === "diffFile") {
      const item = new vscode.TreeItem(node.file.path, vscode.TreeItemCollapsibleState.None);
      item.id = `diff:${String(node.instance)}:${node.sessionId}:${node.file.path}`;
      item.description = `+${node.file.added} −${node.file.removed}`;
      item.tooltip = node.file.path;
      item.iconPath = new vscode.ThemeIcon("diff");
      item.contextValue = "diffFile";
      item.command = { command: "dct.openDiffFile", title: t("open"), arguments: [node] };
      return item;
    }
    const s = node.session;
    const hasDiff = this.diffs.has(diffKey(node.instance, s.id));
    const item = new vscode.TreeItem(
      sessionLabel(s),
      hasDiff ? vscode.TreeItemCollapsibleState.Expanded : vscode.TreeItemCollapsibleState.None,
    );
    // 带上实例：重启后同号的新会话是另一个元素，不继承旧行的展开状态。
    item.id = `session:${String(node.instance)}:${s.id}`;
    item.description = s.activity;
    item.iconPath = new vscode.ThemeIcon(stateIcon(s.state));
    item.contextValue = s.is_agent ? "session.agent" : "session.shell";
    const target: OpenTarget = { id: s.id, label: sessionLabel(s), instance: node.instance, dir: s.dir };
    item.command = { command: "dct.open", title: t("open"), arguments: [target] };
    return item;
  }
}
