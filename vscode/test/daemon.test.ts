import net from "node:net";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, test } from "vitest";
import {
  DaemonConnection,
  DaemonDownError,
  DaemonError,
  InstanceChangedError,
  MismatchError,
  TimeoutError,
  defaultSocketPath,
} from "../src/daemon";
import { startFakeDaemon, type FakeDaemon } from "./fakeDaemon";

const cleanups: (() => unknown)[] = [];
afterEach(async () => {
  for (const fn of cleanups.splice(0).reverse()) await fn();
});

async function fake(options: Parameters<typeof startFakeDaemon>[0] = {}): Promise<FakeDaemon> {
  const daemon = await startFakeDaemon(options);
  cleanups.push(() => daemon.dispose());
  return daemon;
}

function connect(socketPath: string, options: ConstructorParameters<typeof DaemonConnection>[1] = {}): DaemonConnection {
  const conn = new DaemonConnection(socketPath, options);
  cleanups.push(() => conn.close());
  return conn;
}

/** Screen 请求原样回 `{"Created":{"id":<同一个 id>}}`，好看出哪个回答属于哪个请求。 */
function screenId(request: unknown): number | undefined {
  return (request as { Screen?: { id?: number } } | null)?.Screen?.id;
}
/** 条件等待：每 5ms 看一次，最多 2s。 */
async function until(check: () => boolean): Promise<void> {
  const deadline = Date.now() + 2000;
  while (!check()) {
    if (Date.now() > deadline) throw new Error("condition not met within 2s");
    await new Promise((r) => setTimeout(r, 5));
  }
}

const echoScreen = (request: unknown): unknown => {
  const id = screenId(request);
  return id === undefined ? undefined : { Created: { id } };
};

describe("DaemonConnection", () => {
  test("default socket path is ~/.dct/daemon.sock", () => {
    expect(defaultSocketPath()).toBe(path.join(os.homedir(), ".dct", "daemon.sock"));
  });

  test("handshake asks Hello then Instance before the first request", async () => {
    const daemon = await fake();
    const conn = connect(daemon.socketPath);
    await expect(conn.call("List")).resolves.toEqual({ Sessions: [] });
    expect(daemon.received).toEqual(["Hello", "Instance", "List"]);
    expect(conn.state()).toEqual({ kind: "ok" });
    // 连接复用：第二次不重新握手。
    await conn.call("List");
    expect(daemon.received).toEqual(["Hello", "Instance", "List", "List"]);
    expect(daemon.accepted()).toBe(1);
  });

  test("hello mismatch blocks every call", async () => {
    const daemon = await fake({ protocol: 27 });
    const conn = connect(daemon.socketPath);
    await expect(conn.call("List")).rejects.toBeInstanceOf(MismatchError);
    expect(conn.state()).toEqual({ kind: "mismatch", daemon: 27 });
    const seen = daemon.received.length;
    await expect(conn.call("List")).rejects.toBeInstanceOf(MismatchError);
    // 之后的调用连守护进程都不碰。
    expect(daemon.received.length).toBe(seen);
    expect(daemon.received).not.toContain("List");
  });

  test("calls are serialized in order", async () => {
    // 第一个最慢：要是并发发出去，回答就会乱序串位。
    const delays: Record<number, number> = { 1: 60, 2: 30, 3: 0 };
    const daemon = await fake({ reply: echoScreen, delayMs: (r) => delays[screenId(r) ?? 0] ?? 0 });
    const conn = connect(daemon.socketPath);
    const answers = await Promise.all([1, 2, 3].map((id) => conn.call({ Screen: { id } })));
    expect(answers).toEqual([{ Created: { id: 1 } }, { Created: { id: 2 } }, { Created: { id: 3 } }]);
    expect(daemon.accepted()).toBe(1);
  });

  test("instance change after reconnect is reported and the call is refused", async () => {
    const daemon = await fake({ instance: 7 });
    const conn = connect(daemon.socketPath);
    let fired = 0;
    conn.onInstanceChanged.event(() => {
      fired += 1;
    });
    await conn.call("List");

    await daemon.stop();
    await daemon.start({ instance: 8 });

    // 旧连接被对面关掉；客户端可能还没察觉，那一次会是 DaemonDownError（照实报），
    // 下一次必然重连、重问 Instance。
    let refused: unknown;
    for (let attempt = 0; attempt < 2; attempt += 1) {
      refused = await conn.call("List").catch((e: unknown) => e);
      if (!(refused instanceof DaemonDownError)) break;
    }
    expect(refused).toBeInstanceOf(InstanceChangedError);
    expect(fired).toBe(1);
    // 被拒的那一次请求没发出去。
    expect(daemon.received.slice(-2)).toEqual(["Hello", "Instance"]);

    await expect(conn.call("List")).resolves.toEqual({ Sessions: [] });
    expect(fired).toBe(1);
    expect(conn.state()).toEqual({ kind: "ok" });
  });

  test("same instance after reconnect is not reported", async () => {
    const daemon = await fake({ instance: 7 });
    const conn = connect(daemon.socketPath);
    let fired = 0;
    conn.onInstanceChanged.event(() => {
      fired += 1;
    });
    await conn.call("List");
    await daemon.stop();
    await daemon.start({ instance: 7 });
    let result: unknown;
    for (let attempt = 0; attempt < 2; attempt += 1) {
      result = await conn.call("List").catch((e: unknown) => e);
      if (!(result instanceof DaemonDownError)) break;
    }
    expect(result).toEqual({ Sessions: [] });
    expect(fired).toBe(0);
  });

  test("down daemon rejects with DaemonDownError and backs off", async () => {
    const daemon = await fake();
    await daemon.stop();
    let now = 0;
    let dials = 0;
    const conn = connect(daemon.socketPath, {
      now: () => now,
      connect: (p) => {
        dials += 1;
        return net.createConnection(p);
      },
    });
    const expectDown = async (at: number, dialsAfter: number) => {
      now = at;
      await expect(conn.call("List")).rejects.toBeInstanceOf(DaemonDownError);
      expect(conn.state()).toEqual({ kind: "down" });
      expect(dials).toBe(dialsAfter);
    };
    await expectDown(0, 1); // 第一次真的去连 → 失败，等 250
    await expectDown(249, 1); // 退避期内：不连
    await expectDown(250, 2); // 到点再连 → 失败，等 500
    await expectDown(749, 2);
    await expectDown(750, 3); // → 等 1000
    await expectDown(1750, 4); // → 等 2000
    await expectDown(3750, 5); // → 封顶 2000
    await expectDown(5749, 5);

    await daemon.start();
    now = 5750;
    await expect(conn.call("List")).resolves.toEqual({ Sessions: [] });
    expect(dials).toBe(6);
    expect(conn.state()).toEqual({ kind: "ok" });
  });

  test("Error responses reject with the code", async () => {
    const daemon = await fake({
      reply: (r) => {
        if ((r as { Kill?: unknown }).Kill !== undefined) return { Error: "NoSuchSession" };
        if ((r as { Stop?: unknown }).Stop !== undefined) return { Error: { BadRequest: "nope" } };
        return undefined;
      },
    });
    const conn = connect(daemon.socketPath);
    const unit = await conn.call({ Kill: { id: 3 } }).catch((e: unknown) => e);
    expect(unit).toBeInstanceOf(DaemonError);
    expect((unit as DaemonError).code).toBe("NoSuchSession");
    const tagged = await conn.call({ Stop: { id: 3 } }).catch((e: unknown) => e);
    expect(tagged).toBeInstanceOf(DaemonError);
    expect((tagged as DaemonError).code).toEqual({ BadRequest: "nope" });
    // 守护进程说「不行」不是连接坏了：连接照用。
    await expect(conn.call("List")).resolves.toEqual({ Sessions: [] });
    expect(daemon.accepted()).toBe(1);
    expect(conn.state()).toEqual({ kind: "ok" });
  });

  test("a timed-out call drops the connection so the late answer is never read as the next reply", async () => {
    // A (id 1) 的回答 200ms 后才到；B (id 2) 的回答比 A 的迟到回答还晚。
    // 要是 B 还在旧连接上读，先读到的是 A 的 {"Created":{"id":1}}。
    const daemon = await fake({
      reply: echoScreen,
      delayMs: (r) => (screenId(r) === 1 ? 200 : screenId(r) === 2 ? 150 : 0),
    });
    const conn = connect(daemon.socketPath, { timeoutMs: 100 });
    await conn.call("List"); // 先把连接建好，让 A 计时只算 A 自己
    const a = await conn.call({ Screen: { id: 1 } }).catch((e: unknown) => e);
    expect(a).toBeInstanceOf(TimeoutError);
    await expect(conn.call({ Screen: { id: 2 } }, 1000)).resolves.toEqual({ Created: { id: 2 } });
    expect(daemon.accepted()).toBe(2);
  });

  test("a timeout rejects the calls queued behind it too", async () => {
    const daemon = await fake({ reply: echoScreen, delayMs: (r) => (screenId(r) === 1 ? 300 : 0) });
    const conn = connect(daemon.socketPath, { timeoutMs: 100 });
    await conn.call("List");
    const results = await Promise.all(
      [1, 2].map((id) => conn.call({ Screen: { id } }).catch((e: unknown) => e)),
    );
    expect(results[0]).toBeInstanceOf(TimeoutError);
    expect(results[1]).toBeInstanceOf(TimeoutError);
    // 排在后面的那条从没被发出去。
    expect(daemon.received.filter((r) => screenId(r) === 2)).toEqual([]);
    await expect(conn.call({ Screen: { id: 3 } }, 1000)).resolves.toEqual({ Created: { id: 3 } });
  });

  test("calls queued behind an instance change are refused and never sent", async () => {
    const daemon = await fake({ instance: 7, reply: echoScreen });
    const conn = connect(daemon.socketPath);
    await conn.call("List");
    await daemon.stop();
    await daemon.start({ instance: 8, reply: echoScreen });
    const before = daemon.received.length;
    const results = await Promise.all(
      [3, 3, 3].map((id) => conn.call({ Screen: { id } }).catch((e: unknown) => e)),
    );
    // 客户端要是还没察觉旧连接断了，第一条会在旧 socket 上失败（DaemonDownError，照实报）；
    // 其余的必然排在重连后面，全部因实例变了被拒。
    const changed = results.filter((r) => r instanceof InstanceChangedError).length;
    expect(changed).toBeGreaterThanOrEqual(2);
    for (const r of results) {
      expect(r instanceof InstanceChangedError || r instanceof DaemonDownError).toBe(true);
    }
    // 新守护进程一条 Screen 都没收到。
    expect(daemon.received.slice(before)).toEqual(["Hello", "Instance"]);
    await expect(conn.call({ Screen: { id: 4 } })).resolves.toEqual({ Created: { id: 4 } });
  });

  test("close during the dial never sends the request and closes the socket", async () => {
    const daemon = await fake();
    const conn = new DaemonConnection(daemon.socketPath);
    const pending = conn.call("List");
    conn.close();
    await expect(pending).rejects.toBeInstanceOf(DaemonDownError);
    await until(() => daemon.accepted() === 1 && daemon.connections() === 0);
    expect(daemon.received).toEqual([]);
  });

  test("close during the handshake never sends the request and closes the socket", async () => {
    const daemon = await fake({ delayMs: (r) => (r === "Hello" ? 50 : 0) });
    const conn = new DaemonConnection(daemon.socketPath);
    const pending = conn.call("List");
    await until(() => daemon.received.includes("Hello"));
    conn.close();
    await expect(pending).rejects.toBeInstanceOf(DaemonDownError);
    await until(() => daemon.connections() === 0);
    await new Promise((r) => setTimeout(r, 60)); // 让迟到的 Hello 回答有机会到（它不该触发任何发送）
    expect(daemon.received).toEqual(["Hello"]);
  });

  test("a Hello reply that is not JSON is a mismatch", async () => {
    const daemon = await fake({ raw: (r) => (r === "Hello" ? "error: unknown variant `Hello`" : undefined) });
    const conn = connect(daemon.socketPath);
    await expect(conn.call("List")).rejects.toBeInstanceOf(MismatchError);
    expect(conn.state()).toEqual({ kind: "mismatch", daemon: 0 });
    expect(daemon.received).toEqual(["Hello"]);
  });

  test("close rejects later calls and drops the socket", async () => {
    const daemon = await fake();
    const conn = connect(daemon.socketPath);
    await conn.call("List");
    conn.close();
    await expect(conn.call("List")).rejects.toBeInstanceOf(DaemonDownError);
    expect(daemon.accepted()).toBe(1);
  });
});

describe("DaemonConnection instance baseline", () => {
  test("a fresh connection seeded with an old instance refuses its first call to a restarted daemon", async () => {
    const daemon = await fake({ instance: 8 });
    const conn = connect(daemon.socketPath);
    let fired = 0;
    conn.onInstanceChanged.event(() => {
      fired += 1;
    });
    expect(conn.currentInstance()).toBeUndefined();
    conn.expectInstance(7);
    expect(conn.currentInstance()).toBe(7);
    await expect(conn.call({ Input: { id: 3, text: "x" } })).rejects.toBeInstanceOf(InstanceChangedError);
    expect(fired).toBe(1);
    expect(daemon.received).toEqual(["Hello", "Instance"]);
    expect(conn.currentInstance()).toBe(8);
  });

  test("re-seeding a live connection forces a fresh handshake before the next call", async () => {
    const daemon = await fake({ instance: 8 });
    const conn = connect(daemon.socketPath);
    await conn.call("List");
    conn.expectInstance(8); // 一样：什么都不做
    await conn.call("List");
    expect(daemon.accepted()).toBe(1);
    conn.expectInstance(7); // 不一样：丢掉现有连接，下次重新握手、比对
    await expect(conn.call("List")).rejects.toBeInstanceOf(InstanceChangedError);
    expect(daemon.accepted()).toBe(2);
    expect(daemon.received.slice(-2)).toEqual(["Hello", "Instance"]);
  });
});

describe("DaemonDownError keeps the connect error code", () => {
  test("missing socket -> ENOENT, also while backing off", async () => {
    const conn = connect(path.join(os.tmpdir(), `dctv-none-${process.pid}.sock`));
    const e1 = await conn.call("List").catch((e: unknown) => e);
    expect(e1).toBeInstanceOf(DaemonDownError);
    expect((e1 as DaemonDownError).code).toBe("ENOENT");
    const e2 = await conn.call("List").catch((e: unknown) => e);
    expect((e2 as DaemonDownError).code).toBe("ENOENT");
  });
});
