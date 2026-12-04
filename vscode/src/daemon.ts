// 和 dct 守护进程的一条 socket 连接：一行一个 JSON，一问一答，串行。
//
// ⛔ 读超时之后必须丢掉这条连接、下次重连，不能接着读：迟到的回答还在 socket 里，
//    接着用就会把上一条的回答当成这一条的，从此每次都差一格。
// ⛔ 不自动起守护进程。连不上就是「没在跑」，起不起由用户决定。
// ⛔ 重连后守护进程的开机编号（`Instance`）变了：手里的会话号已经指向别的会话了。
//    发 `onInstanceChanged`、拒绝这一次请求（绝不把它发进新守护进程），记下新编号。
//
// 不依赖 `vscode` 模块，方便单测。

import net from "node:net";
import os from "node:os";
import path from "node:path";
import {
  PROTOCOL_VERSION,
  decodeResponse,
  encodeRequest,
  type ErrorCode,
  type Request,
  type Response,
} from "./protocol";

export type ConnState = { kind: "ok" } | { kind: "down" } | { kind: "mismatch"; daemon: number };

/** 守护进程说的协议号不是 `PROTOCOL_VERSION`。`daemon` 为 0 = 它答不上 `Hello`（老到不认识）。 */
export class MismatchError extends Error {
  constructor(readonly daemon: number) {
    super(`dct protocol mismatch: daemon ${daemon}, extension ${PROTOCOL_VERSION}`);
    this.name = "MismatchError";
  }
}

/**
 * 够不着守护进程（没在跑、socket 在但没人听、中途断了、连接已关）。
 * `code`：连 socket 时的系统错误码（`ENOENT` / `ECONNREFUSED` / ...）；不是连不上（中途断、关了）时没有。
 */
export class DaemonDownError extends Error {
  constructor(
    message = "dct daemon is not running",
    readonly code?: string,
  ) {
    super(message);
    this.name = "DaemonDownError";
  }
}

/**
 * ⛔ 只有这两种才算「确实没有守护进程」（可以起一个）：socket 文件不在，或者在但被拒（进程已死）。
 * 其余（超时、握手中途断、别的错误码）都可能是活着但卡住的守护进程——再起一个会抢走它的 socket。
 */
export function isDaemonAbsent(error: unknown): boolean {
  return error instanceof DaemonDownError && (error.code === "ENOENT" || error.code === "ECONNREFUSED");
}

/** 回答不是合法 JSON。连接已经丢掉。 */
class UnreadableReplyError extends DaemonDownError {
  constructor() {
    super("dct daemon sent an unreadable reply");
    this.name = "UnreadableReplyError";
  }
}

/** 重连上的是另一个守护进程（重启过）。这一次请求没有发出去。 */
export class InstanceChangedError extends Error {
  constructor(readonly previous: number | null, readonly current: number | null) {
    super(`dct daemon restarted (instance ${String(previous)} -> ${String(current)})`);
    this.name = "InstanceChangedError";
  }
}

/** 守护进程认得请求、但回了 `{"Error": code}`。连接照常可用。 */
export class DaemonError extends Error {
  constructor(readonly code: ErrorCode) {
    super(`dct error: ${JSON.stringify(code)}`);
    this.name = "DaemonError";
  }
}

/** 在限定时间内没等到回答。那条连接已经丢掉。 */
export class TimeoutError extends Error {
  constructor(ms: number) {
    super(`dct daemon did not answer within ${ms}ms`);
    this.name = "TimeoutError";
  }
}

/** 不依赖 vscode 的小事件源；形状仿 `vscode.EventEmitter`（`event(listener)` 返回可 dispose 的订阅）。 */
export class Emitter<T> {
  private readonly listeners = new Set<(value: T) => void>();

  readonly event = (listener: (value: T) => void): { dispose(): void } => {
    this.listeners.add(listener);
    return { dispose: () => this.listeners.delete(listener) };
  };

  fire(value: T): void {
    for (const listener of [...this.listeners]) {
      try {
        listener(value);
      } catch {
        // 一个监听者出错不能连累连接本身。
      }
    }
  }

  dispose(): void {
    this.listeners.clear();
  }
}

export interface DaemonConnectionOptions {
  /** 每次请求默认等多久，默认 5000ms（同 dct 自己的客户端）。 */
  timeoutMs?: number;
  /** 连不上后的第一次退避，默认 250ms；之后翻倍。 */
  backoffMinMs?: number;
  /** 退避封顶，默认 2000ms。 */
  backoffMaxMs?: number;
  /** 时钟（毫秒），只用于退避判断。默认 `Date.now`。 */
  now?: () => number;
  /** 建 socket 的方式，默认 `net.createConnection`。 */
  connect?: (socketPath: string) => net.Socket;
}

export function defaultSocketPath(): string {
  return path.join(os.homedir(), ".dct", "daemon.sock");
}

interface Live {
  socket: net.Socket;
  /** 已到、还没人要的行。 */
  lines: string[];
  /** 正在等下一行的那一个（请求串行，同时最多一个）。 */
  waiter: { resolve(line: string): void; reject(error: Error): void } | undefined;
  closed: boolean;
}

interface Job {
  req: Request;
  timeoutMs: number;
  resolve(resp: Response): void;
  reject(error: unknown): void;
}

export class DaemonConnection {
  readonly onInstanceChanged = new Emitter<void>();

  private readonly timeoutMs: number;
  private readonly backoffMinMs: number;
  private readonly backoffMaxMs: number;
  private readonly now: () => number;
  private readonly open: (socketPath: string) => net.Socket;

  private live: Live | undefined;
  /** 正在握手、还没交给 `live` 的那条（`close()` 也要能把它关掉）。 */
  private handshaking: Live | undefined;
  private readonly queue: Job[] = [];
  private busy = false;
  private closed = false;
  private current: ConnState = { kind: "down" };
  /** `undefined` = 还没问过；`null` = 问了但没答上。 */
  private instance: number | null | undefined;
  private failures = 0;
  private retryAt = 0;
  /** 最近一次连 socket 失败的错误码（退避期间照样带上）。 */
  private lastConnectCode: string | undefined;

  constructor(
    private readonly socketPath: string,
    options: DaemonConnectionOptions = {},
  ) {
    this.timeoutMs = options.timeoutMs ?? 5000;
    this.backoffMinMs = options.backoffMinMs ?? 250;
    this.backoffMaxMs = options.backoffMaxMs ?? 2000;
    this.now = options.now ?? Date.now;
    this.open = options.connect ?? ((p) => net.createConnection(p));
  }

  /** 最近一次的连接状态。还没连过 / 已关 = `down`。 */
  state(): ConnState {
    return this.current;
  }

  /** 这条连接认定的守护进程开机编号。`undefined` = 还没握过手也没被指定过；`null` = 问了没答上。 */
  currentInstance(): number | null | undefined {
    return this.instance;
  }

  /**
   * 指定「这条连接接下来的请求只能发给开机编号是 `id` 的守护进程」。
   * 会话号是从别的连接（看板）拿来的，那份列表属于某个实例；新连接第一次握手时没有可比的，
   * 不指定就会把旧会话号发进刚重启的守护进程。和现有的一样 → 什么都不做；
   * 不一样 → 记下 `id` 并丢掉现有的 socket，下一次请求重新握手、比对，不符就照常
   * 发 `onInstanceChanged` 并拒绝那次请求。
   */
  expectInstance(id: number | null): void {
    if (this.instance === id) return;
    this.instance = id;
    this.drop(this.live, new DaemonDownError("dct connection re-checked"));
  }

  call(req: Request, timeoutMs: number = this.timeoutMs): Promise<Response> {
    return new Promise<Response>((resolve, reject) => {
      this.queue.push({ req, timeoutMs, resolve, reject });
      void this.pump();
    });
  }

  close(): void {
    this.closed = true;
    this.current = { kind: "down" };
    this.drop(this.live, new DaemonDownError("dct connection closed"));
    this.drop(this.handshaking, new DaemonDownError("dct connection closed"));
    for (const job of this.queue.splice(0)) job.reject(new DaemonDownError("dct connection closed"));
    this.onInstanceChanged.dispose();
  }

  private async pump(): Promise<void> {
    if (this.busy) return;
    this.busy = true;
    try {
      for (let job = this.queue.shift(); job !== undefined; job = this.queue.shift()) {
        try {
          job.resolve(await this.run(job));
        } catch (error) {
          job.reject(error);
          // 超时：守护进程卡住了，排在后面的不再挨个等满超时。
          // 实例变了：排在后面的请求都是冲着旧实例的会话号去的，一条也不能发进新守护进程。
          if (error instanceof TimeoutError || error instanceof InstanceChangedError) {
            for (const queued of this.queue.splice(0)) queued.reject(error);
          }
        }
      }
    } finally {
      this.busy = false;
    }
  }

  private async run(job: Job): Promise<Response> {
    if (this.closed) throw new DaemonDownError("dct connection closed");
    if (this.current.kind === "mismatch") throw new MismatchError(this.current.daemon);
    const live = await this.ready();
    if (this.closed) throw new DaemonDownError("dct connection closed");
    const resp = await this.exchange(live, job.req, job.timeoutMs);
    if (typeof resp === "object" && resp !== null && "Error" in resp) throw new DaemonError(resp.Error);
    return resp;
  }

  /** 拿到一条握过手的连接；现有的还活着就直接用。 */
  private async ready(): Promise<Live> {
    if (this.live !== undefined && !this.live.closed) return this.live;
    if (this.now() < this.retryAt) {
      this.current = { kind: "down" };
      throw new DaemonDownError(undefined, this.lastConnectCode);
    }

    let live: Live;
    try {
      live = await this.dial();
    } catch (error) {
      this.failures += 1;
      const wait = Math.min(this.backoffMinMs * 2 ** (this.failures - 1), this.backoffMaxMs);
      this.retryAt = this.now() + wait;
      this.current = { kind: "down" };
      const code = (error as { code?: unknown } | null)?.code;
      this.lastConnectCode = typeof code === "string" ? code : undefined;
      throw new DaemonDownError(undefined, this.lastConnectCode);
    }
    this.failures = 0;
    this.retryAt = 0;
    this.lastConnectCode = undefined;
    if (this.closed) {
      // 连的时候 close() 了：这条新 socket 没人会再管，当场关掉。
      this.drop(live);
      throw new DaemonDownError("dct connection closed");
    }

    let id: number | null;
    this.handshaking = live;
    try {
      let hello: Response | undefined;
      try {
        hello = await this.exchange(live, "Hello", this.timeoutMs);
      } catch (error) {
        // 答不上 Hello（连 JSON 都不是）同样是「不是同一份源码编出来的」。
        if (!(error instanceof UnreadableReplyError)) throw error;
      }
      const protocol = hello === undefined ? undefined : helloProtocol(hello);
      if (protocol !== PROTOCOL_VERSION) {
        // 老到不认识 Hello 的守护进程只会回一句错误；答不上来本身就是「版本不符」。
        this.current = { kind: "mismatch", daemon: protocol ?? 0 };
        throw new MismatchError(protocol ?? 0);
      }
      id = instanceId(await this.exchange(live, "Instance", this.timeoutMs));
    } catch (error) {
      this.drop(live);
      if (!(error instanceof MismatchError)) this.current = { kind: "down" };
      throw error;
    } finally {
      this.handshaking = undefined;
    }
    if (this.closed || live.closed) {
      this.drop(live);
      throw new DaemonDownError("dct connection closed");
    }

    this.live = live;
    this.current = { kind: "ok" };
    const previous = this.instance;
    this.instance = id;
    if (previous !== undefined && previous !== id) {
      this.onInstanceChanged.fire();
      throw new InstanceChangedError(previous, id);
    }
    return live;
  }

  private dial(): Promise<Live> {
    return new Promise<Live>((resolve, reject) => {
      let socket: net.Socket;
      try {
        socket = this.open(this.socketPath);
      } catch (error) {
        reject(error);
        return;
      }
      const live: Live = { socket, lines: [], waiter: undefined, closed: false };
      let connected = false;
      let buffer = "";
      socket.setEncoding("utf8");
      socket.on("data", (chunk: string) => {
        buffer += chunk;
        for (let nl = buffer.indexOf("\n"); nl >= 0; nl = buffer.indexOf("\n")) {
          const line = buffer.slice(0, nl);
          buffer = buffer.slice(nl + 1);
          if (line.trim() === "") continue;
          const waiter = live.waiter;
          if (waiter !== undefined) {
            live.waiter = undefined;
            waiter.resolve(line);
          } else {
            live.lines.push(line);
          }
        }
      });
      socket.once("connect", () => {
        connected = true;
        resolve(live);
      });
      const gone = (error?: Error): void => {
        if (!connected) {
          connected = true;
          socket.destroy();
          reject(error ?? new DaemonDownError());
          return;
        }
        this.drop(live);
      };
      socket.on("error", gone);
      socket.on("close", () => gone());
    });
  }

  /** 丢掉一条连接：销毁 socket，正在等的那一个 reject。 */
  private drop(live: Live | undefined, error: Error = new DaemonDownError("dct connection lost")): void {
    if (live === undefined) return;
    live.closed = true;
    live.socket.destroy();
    const waiter = live.waiter;
    live.waiter = undefined;
    waiter?.reject(error);
    if (this.live === live) this.live = undefined;
  }

  private async exchange(live: Live, req: Request, timeoutMs: number): Promise<Response> {
    if (live.closed) throw new DaemonDownError("dct connection lost");
    live.socket.write(`${encodeRequest(req)}\n`);
    const line = await this.readLine(live, timeoutMs);
    try {
      return decodeResponse(line);
    } catch {
      this.drop(live);
      throw new UnreadableReplyError();
    }
  }

  private readLine(live: Live, timeoutMs: number): Promise<string> {
    const buffered = live.lines.shift();
    if (buffered !== undefined) return Promise.resolve(buffered);
    if (live.closed) return Promise.reject(new DaemonDownError("dct connection lost"));
    return new Promise<string>((resolve, reject) => {
      const timer = setTimeout(() => {
        // ⛔ 整条连接丢掉；迟到的回答留在旧 socket 上，没人会再读它。
        this.current = { kind: "down" };
        this.drop(live, new TimeoutError(timeoutMs));
      }, timeoutMs);
      live.waiter = {
        resolve: (line) => {
          clearTimeout(timer);
          resolve(line);
        },
        reject: (error) => {
          clearTimeout(timer);
          reject(error);
        },
      };
    });
  }
}

function helloProtocol(resp: Response): number | undefined {
  const hello = (resp as { Hello?: { protocol?: unknown } } | null)?.Hello;
  return typeof hello?.protocol === "number" ? hello.protocol : undefined;
}

function instanceId(resp: Response): number | null {
  const inst = (resp as { Instance?: { id?: unknown } } | null)?.Instance;
  return typeof inst?.id === "number" ? inst.id : null;
}
