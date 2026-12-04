import * as vscode from "vscode";
import { AskingNotifier, sessionLabel, showAsking, type OpenTarget } from "./asking";
import { InstanceChangedError, MismatchError, TimeoutError, type DaemonConnection } from "./daemon";
import { t } from "./i18n";
import type { SessionInfo, SessionState } from "./protocol";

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
  | { kind: "info"; text: string }
  /** `instance`：在建这个节点那一刻随 `sessions` 一起拿下，展开时原样传给每一行。 */
  | { kind: "project"; dir: string; sessions: SessionInfo[]; instance: number | null }
  /** `instance`：这一行来自的 `List` 是在哪个守护进程实例上拿到的。 */
  | { kind: "session"; session: SessionInfo; instance: number | null };

type Status = "ok" | "down" | "mismatch";

export interface BoardOptions {
  intervalMs?: number;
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
    this.status = undefined;
    this.failures = 0;
    this.notifier = new AskingNotifier();
    if (!this.disposed) this.changed.fire(undefined);
  }

  private async poll(): Promise<void> {
    if (this.polling || this.disposed) return;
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
        showAsking(this.sessions, this.notifier.update(this.sessions), this.instance);
      } else {
        // 答的不是会话列表：当一次失败，和超时一样连续两次才显示「没运行」。
        this.fail(true);
      }
    } catch (error) {
      if (this.disposed || gen !== this.generation) return;
      // 实例变了：onInstanceChanged 已清理并排了下一拍的重新拉取，这里不碰状态。
      if (error instanceof InstanceChangedError) return;
      if (error instanceof MismatchError || this.conn.state().kind === "mismatch") {
        this.status = "mismatch";
        this.sessions = [];
      } else {
        this.fail(error instanceof TimeoutError);
      }
    } finally {
      if (gen === this.generation) this.polling = false;
    }
    if (!this.disposed && gen === this.generation) this.changed.fire(undefined);
  }

  /** 超时 / 非会话回答：留着上次的列表，连续第二次才显示 down。其余失败立刻 down。 */
  private fail(soft: boolean): void {
    this.failures += 1;
    if (soft && this.failures < 2) return;
    this.status = "down";
    this.sessions = [];
  }

  getChildren(node?: Node): Node[] {
    if (node === undefined) {
      if (this.status === "down") return [{ kind: "info", text: t("daemonDown") }];
      if (this.status === "mismatch") return [{ kind: "info", text: t("versionMismatch") }];
      if (this.status === undefined && this.sessions.length === 0) return [{ kind: "info", text: t("connecting") }];
      if (this.status === "ok" && this.sessions.length === 0) return [{ kind: "info", text: t("noSessions") }];
      const instance = this.instance;
      return groupSessions(this.sessions).map((g) => ({ kind: "project", dir: g.dir, sessions: g.sessions, instance }));
    }
    if (node.kind === "project") {
      // ⛔ 不能读 this.instance：VS Code 可能在下一次 List（换了实例）之后才展开这个旧节点。
      return node.sessions.map((session) => ({ kind: "session", session, instance: node.instance }));
    }
    return [];
  }

  getTreeItem(node: Node): vscode.TreeItem {
    if (node.kind === "info") {
      const item = new vscode.TreeItem(node.text, vscode.TreeItemCollapsibleState.None);
      item.contextValue = "info";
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
    const s = node.session;
    const item = new vscode.TreeItem(sessionLabel(s), vscode.TreeItemCollapsibleState.None);
    item.description = s.activity;
    item.iconPath = new vscode.ThemeIcon(stateIcon(s.state));
    item.contextValue = s.is_agent ? "session.agent" : "session.shell";
    const target: OpenTarget = { id: s.id, label: sessionLabel(s), instance: node.instance, dir: s.dir };
    item.command = { command: "dct.open", title: t("open"), arguments: [target] };
    return item;
  }
}
