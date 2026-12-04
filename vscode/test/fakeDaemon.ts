import { mkdtemp, rm } from "node:fs/promises";
import net from "node:net";
import { tmpdir } from "node:os";
import path from "node:path";

/**
 * 测试用的假 dct 守护进程：在临时目录里起 unix socket，按 `src/proto.rs` 的线上形状回话。
 *
 * ⛔ 只给测试用，从不碰 `~/.dct/daemon.sock`——本机 dct 里跑着真会话。
 * macOS 的 unix socket 路径上限约 104 字节，所以目录名尽量短。
 */
export interface FakeOptions {
  /** `Hello` 回的协议号，默认 28。 */
  protocol?: number;
  /** `Instance` 回的开机编号，默认 7。 */
  instance?: number;
  /** 自定义回答；返回 `undefined` 走默认回答。 */
  reply?: (request: unknown) => unknown;
  /** 原样回一行（不经 JSON.stringify），拿来造坏回答；返回 `undefined` 走 `reply`/默认。 */
  raw?: (request: unknown) => string | undefined;
  /** 这一条晚多久才回（毫秒）。 */
  delayMs?: (request: unknown) => number;
}

export interface FakeDaemon {
  readonly socketPath: string;
  /** 收到的每一行请求（解析后，按到达顺序，跨重启累计）。 */
  readonly received: unknown[];
  /** 一共接受过几条连接（跨重启累计）。 */
  accepted(): number;
  /** 现在还开着几条连接。 */
  connections(): number;
  /** 停掉服务并断开所有连接；socket 文件随之消失。目录保留，方便原地重开。 */
  stop(): Promise<void>;
  /** 在同一路径重新起服务（可换选项，比如换开机编号）。 */
  start(options?: FakeOptions): Promise<void>;
  /** 停服务并删掉临时目录。 */
  dispose(): Promise<void>;
}

/** 只分配一个空的临时 socket 路径，不起服务（用来测「没在跑」）。 */
export async function tempSocketPath(): Promise<{ socketPath: string; cleanup(): Promise<void> }> {
  const directory = await mkdtemp(path.join(tmpdir(), "dctv-"));
  return {
    socketPath: path.join(directory, "d.sock"),
    cleanup: () => rm(directory, { recursive: true, force: true }),
  };
}

export async function startFakeDaemon(initial: FakeOptions = {}): Promise<FakeDaemon> {
  const { socketPath, cleanup } = await tempSocketPath();
  const received: unknown[] = [];
  let accepted = 0;
  let server: net.Server | undefined;
  const open = new Set<net.Socket>();

  const listen = async (options: FakeOptions): Promise<void> => {
    const answer = (request: unknown): unknown => {
      const custom = options.reply?.(request);
      if (custom !== undefined) return custom;
      if (request === "Hello") return { Hello: { protocol: options.protocol ?? 28 } };
      if (request === "Instance") return { Instance: { id: options.instance ?? 7 } };
      if (request === "List") return { Sessions: [] };
      return { Error: { BadRequest: "unrecognised in fake daemon" } };
    };
    const next = net.createServer((socket) => {
      accepted += 1;
      open.add(socket);
      socket.on("close", () => open.delete(socket));
      socket.on("error", () => undefined);
      let buffer = "";
      socket.on("data", (chunk) => {
        buffer += chunk.toString("utf8");
        for (let nl = buffer.indexOf("\n"); nl >= 0; nl = buffer.indexOf("\n")) {
          const line = buffer.slice(0, nl);
          buffer = buffer.slice(nl + 1);
          if (line.trim() === "") continue;
          const request = JSON.parse(line) as unknown;
          received.push(request);
          const reply = `${options.raw?.(request) ?? JSON.stringify(answer(request))}\n`;
          const wait = options.delayMs?.(request) ?? 0;
          if (wait <= 0) socket.write(reply);
          else setTimeout(() => !socket.destroyed && socket.write(reply), wait);
        }
      });
    });
    await new Promise<void>((resolve, reject) => {
      next.once("error", reject);
      next.listen(socketPath, resolve);
    });
    server = next;
  };

  const stop = async (): Promise<void> => {
    const current = server;
    server = undefined;
    if (current === undefined) return;
    for (const socket of open) socket.destroy();
    await new Promise<void>((resolve) => current.close(() => resolve()));
  };

  await listen(initial);
  return {
    socketPath,
    received,
    accepted: () => accepted,
    connections: () => open.size,
    stop,
    start: (options = {}) => listen(options),
    async dispose() {
      await stop();
      await cleanup();
    },
  };
}
