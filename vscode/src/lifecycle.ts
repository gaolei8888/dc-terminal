// 守护进程的「没开 / 版本不配」：找 dct、用户点了才起、用户确认后才重启，然后换新连接。
//
// ⛔ 绝不自动起、绝不自动重启：起 = 用户点那一行；重启 = 用户确认后在 VS Code 终端里跑 `dct restart`
//    （不加 -y，dct 自己还会问）。
// ⛔ mismatch 的连接永远是 mismatch：恢复只能靠新连接（`ConnectionManager.rebuild`）。
import { spawn, type SpawnOptions } from "node:child_process";
import * as path from "node:path";
import * as vscode from "vscode";
import { MismatchError, isDaemonAbsent, type DaemonConnection } from "./daemon";
import { t } from "./i18n";

/** 设置优先；空则依次 `~/.local/bin/dct`、`~/.cargo/bin/dct`、`PATH` 里的 `dct`。都没有 → undefined。 */
export function resolveDctPath(
  setting: string,
  exists: (p: string) => boolean,
  home: string,
  pathEnv: string,
): string | undefined {
  const s = setting.trim();
  if (s !== "") return s;
  const candidates = [path.join(home, ".local", "bin", "dct"), path.join(home, ".cargo", "bin", "dct")];
  for (const dir of pathEnv.split(path.delimiter)) if (dir !== "") candidates.push(path.join(dir, "dct"));
  return candidates.find((p) => exists(p));
}

type SpawnFn = (cmd: string, args: string[], opts: SpawnOptions) => {
  unref(): void;
  on(event: "error", l: (e: Error) => void): unknown;
};

/**
 * 脱离 VS Code 起守护进程（Unix 上 `detached` = setsid，同 `client.rs::spawn_daemon`，socket 路径显式传）。
 * 起不来（ENOENT 等）走 `onError`，不抛、不留未处理的事件。
 */
export function startDaemon(
  dct: string,
  socket: string,
  onError: (e: Error) => void = () => undefined,
  spawnFn: SpawnFn = spawn as unknown as SpawnFn,
): void {
  const child = spawnFn(dct, ["daemon", socket], { detached: true, stdio: "ignore" });
  child.on("error", onError);
  child.unref();
}

/** 连接管理的依赖（测试里换假的）。 */
export interface ManagedConn {
  close(): void;
}
export interface ConnectionDeps<C extends ManagedConn> {
  create(): C;
  board: { setConnection(c: C): void };
  panels: {
    closeAll(): number;
    useConnection(c: C): void;
    watchRestarts(c: C): { dispose(): void };
  };
}

/**
 * 看板一条、会话页共用一条。`rebuild()`：先同步关掉所有会话页，再换上新连接，最后才关旧连接。
 */
export class ConnectionManager<C extends ManagedConn> {
  private boardConn: C;
  private panelConn: C;
  private restarts: { dispose(): void } | undefined;

  constructor(private readonly deps: Omit<ConnectionDeps<C>, "board"> & { board?: ConnectionDeps<C>["board"] }) {
    this.boardConn = deps.create();
    this.panelConn = deps.create();
  }

  /** 看板：构造前的那条连接。 */
  get board(): C {
    return this.boardConn;
  }

  /** 看板建好后绑上来（`rebuild` 用）。同时挂上会话页的连接和重启监听。 */
  attach(board: ConnectionDeps<C>["board"]): void {
    this.deps.board = board;
    this.deps.panels.useConnection(this.panelConn);
    this.restarts = this.deps.panels.watchRestarts(this.boardConn);
  }

  rebuild(): void {
    this.deps.panels.closeAll();
    const oldBoard = this.boardConn;
    const oldPanel = this.panelConn;
    this.restarts?.dispose();
    this.boardConn = this.deps.create();
    this.panelConn = this.deps.create();
    this.deps.board?.setConnection(this.boardConn);
    this.deps.panels.useConnection(this.panelConn);
    this.restarts = this.deps.panels.watchRestarts(this.boardConn);
    oldBoard.close();
    oldPanel.close();
  }

  dispose(): void {
    this.restarts?.dispose();
    this.boardConn.close();
    this.panelConn.close();
  }
}

export const RECOVERY_POLL_MS = 2000;
export const RECOVERY_MAX_MS = 60_000;

/**
 * 用户启动重启后，每 `intervalMs` 用全新连接探一次（只发 Hello），报 ok 就 `onRecovered()`，
 * 最多 `maxMs`。返回取消函数。同一时刻只会有一个探测在飞。
 */
export function pollRecovery(
  probe: () => Promise<boolean>,
  onRecovered: () => void,
  onGiveUp: () => void = () => undefined,
  intervalMs = RECOVERY_POLL_MS,
  maxMs = RECOVERY_MAX_MS,
): () => void {
  let stopped = false;
  let busy = false;
  const started = Date.now();
  const timer = setInterval(() => {
    if (stopped || busy) return;
    busy = true;
    void probe()
      .catch(() => false)
      .then((ok) => {
        busy = false;
        if (stopped) return;
        if (ok) {
          stop();
          onRecovered();
        } else if (Date.now() - started >= maxMs) {
          stop();
          onGiveUp();
        }
      });
  }, intervalMs);
  const stop = (): void => {
    stopped = true;
    clearInterval(timer);
  };
  return stop;
}

/**
 * 新连接探一次的结果。⛔ 只有 `absent` 才可以起守护进程：
 * - `alive`：Hello 对上了；
 * - `absent`：socket 不在（ENOENT）或被拒（ECONNREFUSED）——确实没人；
 * - `mismatch`：有人在听，协议号不对——绝不再起一个（会抢走它的 socket）；
 * - `unresponsive`：有 socket 但不答（超时、握手中途断、别的错误）——同样绝不再起。
 */
export type ProbeResult = "alive" | "absent" | "mismatch" | "unresponsive";

const probeAlive = (probe: () => Promise<ProbeResult>) => async (): Promise<boolean> => (await probe()) === "alive";

/** 命令的依赖。 */
export interface LifecycleEnv {
  dctPath(): string | undefined;
  socket: string;
  rebuild(): void;
  /** modal 确认；用户点了确认键才 true。 */
  confirm(message: string, ok: string): Promise<boolean>;
  openTerminal(dct: string): void;
  openSettings(): void;
  showError(message: string): void;
  start?: (dct: string, socket: string, onError: (e: Error) => void) => void;
  /** 用全新连接探一次（只发 Hello）。 */
  probe(): Promise<ProbeResult>;
}

export class Lifecycle {
  private cancelPoll: (() => void) | undefined;
  private cancelStart: (() => void) | undefined;
  private starting = false;
  private restartLaunched = false;

  constructor(private readonly env: LifecycleEnv) {}

  /**
   * 看板「没运行」那一行，也是命令面板的 Start。⛔ 守护进程没有单实例保护（再起一个会抢走 socket，
   * 旧的会话全失联）：先探一下，只有确实没人（`absent`）才起。在听 / 版本不对 → 只换新连接（看板会显示
   * 对应的行）；不答 → 告诉用户，什么都不起。`starting` 防连点：探到 ok 或 10s 内重复点击无效。
   */
  async start(): Promise<void> {
    if (this.starting) return;
    const dct = this.env.dctPath();
    if (dct === undefined) {
      this.env.openSettings();
      return;
    }
    this.starting = true;
    let launched = false;
    try {
      let found: ProbeResult;
      try {
        found = await this.env.probe();
      } catch {
        found = "unresponsive";
      }
      if (found === "alive" || found === "mismatch") {
        this.env.rebuild();
        return;
      }
      if (found === "unresponsive") {
        this.env.showError(t("daemonUnresponsive"));
        return;
      }
      try {
        (this.env.start ?? startDaemon)(dct, this.env.socket, (e) => this.env.showError(t("startFailed", e.message)));
      } catch (e) {
        this.env.showError(t("startFailed", e instanceof Error ? e.message : String(e)));
        return;
      }
      launched = true;
      this.env.rebuild();
      const done = (): void => {
        this.starting = false;
        this.cancelStart = undefined;
      };
      this.cancelStart = pollRecovery(probeAlive(this.env.probe), done, done, 500, 10_000);
    } finally {
      if (!launched) this.starting = false;
    }
  }

  /** 看板「版本对不上」那一行。已经发起过重启 = 再点一次就是「重试」：直接换新连接。 */
  async restart(): Promise<void> {
    if (this.restartLaunched) {
      // 重试：先停掉还在等的轮询，免得它之后又重建一次、关掉用户刚重开的页面。
      this.cancelPoll?.();
      this.cancelPoll = undefined;
      this.restartLaunched = false;
      this.env.rebuild();
      return;
    }
    // 守护进程已经换好了（比如用户自己在终端里重启过）：不必再重启一次，换新连接就行。
    let found: ProbeResult | undefined;
    try {
      found = await this.env.probe();
    } catch {
      found = undefined;
    }
    if (found === "alive") {
      this.env.rebuild();
      return;
    }
    const dct = this.env.dctPath();
    if (dct === undefined) {
      this.env.openSettings();
      return;
    }
    if (!(await this.env.confirm(t("restartWarning"), t("restartConfirm")))) return;
    this.env.openTerminal(dct);
    this.restartLaunched = true;
    this.cancelPoll?.();
    const done = (): void => {
      this.restartLaunched = false;
      this.cancelPoll = undefined;
    };
    this.cancelPoll = pollRecovery(
      probeAlive(this.env.probe),
      () => {
        done();
        this.env.rebuild();
      },
      () => {
        done();
        this.env.showError(t("restartGaveUp"));
      },
    );
  }

  /** 看板用新连接探到守护进程好了：停掉还在等的轮询，换一次新连接。 */
  recovered(): void {
    this.cancelPoll?.();
    this.cancelPoll = undefined;
    this.restartLaunched = false;
    this.env.rebuild();
  }

  dispose(): void {
    this.cancelPoll?.();
    this.cancelStart?.();
  }
}

/** `dct.path` 只认用户级（global）的值：工作区里的 .vscode/settings.json 来自别人的仓库，不能决定执行什么。 */
export function readDctSetting(cfg: {
  inspect<T>(key: string): { globalValue?: T } | undefined;
}): string {
  const v = cfg.inspect<string>("path")?.globalValue;
  return typeof v === "string" ? v : "";
}

/** 真 VS Code 环境下的 `LifecycleEnv` 零件。 */
export function terminalLauncher(dct: string): void {
  // shellPath 直接执行，不经 shell：路径含空格也不用引号。
  const term = vscode.window.createTerminal({ name: "dct restart", shellPath: dct, shellArgs: ["restart"] });
  term.show();
}

export async function modalConfirm(message: string, ok: string): Promise<boolean> {
  return (await vscode.window.showWarningMessage(message, { modal: true }, ok)) === ok;
}

export async function probeFresh(create: () => DaemonConnection): Promise<ProbeResult> {
  const c = create();
  try {
    await c.call("Hello");
    return c.state().kind === "ok" ? "alive" : "unresponsive";
  } catch (error) {
    if (error instanceof MismatchError) return "mismatch";
    if (isDaemonAbsent(error)) return "absent";
    return "unresponsive";
  } finally {
    c.close();
  }
}
