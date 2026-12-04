import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { readFileSync } from "node:fs";
import { spawn } from "node:child_process";
import net from "node:net";
import { ConnectionManager, Lifecycle, pollRecovery, probeFresh, readDctSetting, resolveDctPath, startDaemon, type LifecycleEnv } from "../src/lifecycle";
import { DaemonConnection } from "../src/daemon";
import { startFakeDaemon, tempSocketPath } from "./fakeDaemon";

describe("resolveDctPath", () => {
  const home = "/h";
  it("setting wins, even if it does not exist", () => {
    expect(resolveDctPath("/opt/dct", () => false, home, "/usr/bin")).toBe("/opt/dct");
  });
  it("empty setting: ~/.local/bin before ~/.cargo/bin before PATH", () => {
    const all = new Set(["/h/.local/bin/dct", "/h/.cargo/bin/dct", "/usr/bin/dct"]);
    expect(resolveDctPath("  ", (p) => all.has(p), home, "/usr/bin")).toBe("/h/.local/bin/dct");
    all.delete("/h/.local/bin/dct");
    expect(resolveDctPath("", (p) => all.has(p), home, "/usr/bin")).toBe("/h/.cargo/bin/dct");
    all.delete("/h/.cargo/bin/dct");
    expect(resolveDctPath("", (p) => all.has(p), home, "/x:/usr/bin")).toBe("/usr/bin/dct");
  });
  it("nothing found -> undefined", () => {
    expect(resolveDctPath("", () => false, home, "/x:/y")).toBeUndefined();
  });
});

describe("startDaemon", () => {
  it("spawns detached with the socket path, unrefs, and routes spawn errors to the callback", () => {
    const handlers: Record<string, (e: Error) => void> = {};
    const unref = vi.fn();
    const spawnFn = vi.fn(() => ({ unref, on: (ev: string, l: (e: Error) => void) => void (handlers[ev] = l) }));
    const onError = vi.fn();
    startDaemon("/my dir/dct", "/s/daemon.sock", onError, spawnFn as never);
    expect(spawnFn).toHaveBeenCalledWith("/my dir/dct", ["daemon", "/s/daemon.sock"], { detached: true, stdio: "ignore" });
    expect(unref).toHaveBeenCalled();
    handlers["error"]!(new Error("ENOENT"));
    expect(onError).toHaveBeenCalledWith(expect.objectContaining({ message: "ENOENT" }));
  });
});

class FakeConn {
  closed = false;
  constructor(readonly name: string, private readonly log: string[]) {}
  close(): void {
    this.closed = true;
    this.log.push(`close ${this.name}`);
  }
}

describe("ConnectionManager.rebuild", () => {
  it("closes panels first, swaps board and panels to new conns, disposes old ones last", () => {
    const log: string[] = [];
    let n = 0;
    const created: FakeConn[] = [];
    const disposeWatch = vi.fn((c: FakeConn) => log.push(`unwatch ${c.name}`));
    const mgr = new ConnectionManager<FakeConn>({
      create: () => {
        const c = new FakeConn(`c${++n}`, log);
        created.push(c);
        return c;
      },
      panels: {
        closeAll: () => (log.push("closeAll"), 0),
        useConnection: (c) => void log.push(`panels use ${c.name}`),
        watchRestarts: (c) => (log.push(`watch ${c.name}`), { dispose: () => disposeWatch(c) }),
      },
    });
    mgr.attach({ setConnection: (c) => void log.push(`board use ${c.name}`) });
    log.length = 0;
    mgr.rebuild();
    expect(log).toEqual([
      "closeAll",
      "unwatch c1",
      "board use c3",
      "panels use c4",
      "watch c3",
      "close c1",
      "close c2",
    ]);
    expect(mgr.board).toBe(created[2]);
    expect(created[0]!.closed && created[1]!.closed).toBe(true);
    expect(created[2]!.closed || created[3]!.closed).toBe(false);
  });
});

function makeEnv(over: Partial<LifecycleEnv> = {}): LifecycleEnv & { calls: string[] } {
  const calls: string[] = [];
  return {
    calls,
    dctPath: () => "/bin/dct",
    socket: "/s.sock",
    rebuild: () => void calls.push("rebuild"),
    confirm: async () => true,
    openTerminal: (d) => void calls.push(`terminal ${d}`),
    openSettings: () => void calls.push("settings"),
    showError: (m) => void calls.push(`error ${m}`),
    start: (d, s) => void calls.push(`start ${d} ${s}`),
    probe: async () => "absent",
    ...over,
  };
}

describe("Lifecycle", () => {
  beforeEach(() => vi.useFakeTimers());
  afterEach(() => vi.useRealTimers());

  it("start: probes first, spawns only when nobody listens, then rebuilds; no dct -> settings, no spawn", async () => {
    const env = makeEnv();
    const lc = new Lifecycle(env);
    await lc.start();
    expect(env.calls).toEqual(["start /bin/dct /s.sock", "rebuild"]);
    lc.dispose();
    const none = makeEnv({ dctPath: () => undefined });
    await new Lifecycle(none).start();
    expect(none.calls).toEqual(["settings"]);
  });

  it("start: a live listener -> no spawn, just rebuild", async () => {
    const env = makeEnv({ probe: async () => "alive" });
    await new Lifecycle(env).start();
    expect(env.calls).toEqual(["rebuild"]);
  });

  it("start: a daemon that is there but not answering -> no spawn, the user is told", async () => {
    const env = makeEnv({ probe: async () => "unresponsive" });
    await new Lifecycle(env).start();
    expect(env.calls.some((c) => c.startsWith("start"))).toBe(false);
    expect(env.calls).toEqual([expect.stringMatching(/^error .*(没有回应|not responding)/)]);
  });

  it("start: a mismatched daemon -> no spawn, only rebuild (the board shows the mismatch row)", async () => {
    const env = makeEnv({ probe: async () => "mismatch" });
    await new Lifecycle(env).start();
    expect(env.calls).toEqual(["rebuild"]);
  });

  it("start: spawn throwing synchronously is reported and does not leave start stuck", async () => {
    let n = 0;
    const env = makeEnv({
      start: () => {
        n++;
        throw new Error("EACCES");
      },
    });
    const lc = new Lifecycle(env);
    await expect(lc.start()).resolves.toBeUndefined();
    expect(env.calls).toEqual([expect.stringMatching(/^error .*EACCES/)]);
    await lc.start();
    expect(n).toBe(2);
    lc.dispose();
  });

  it("start: a probe that throws is not taken as 'nobody there'", async () => {
    const env = makeEnv({ probe: async () => { throw new Error("boom"); } });
    await new Lifecycle(env).start();
    expect(env.calls.some((c) => c.startsWith("start"))).toBe(false);
  });

  it("start: double click spawns once; allowed again once the probe reports ok", async () => {
    let up = false;
    const env = makeEnv({ probe: async () => (up ? "alive" : "absent") });
    const lc = new Lifecycle(env);
    await Promise.all([lc.start(), lc.start()]);
    await lc.start();
    expect(env.calls.filter((c) => c.startsWith("start"))).toHaveLength(1);
    up = true;
    await vi.advanceTimersByTimeAsync(500);
    await lc.start(); // listener alive now: rebuild only
    expect(env.calls.filter((c) => c.startsWith("start"))).toHaveLength(1);
    lc.dispose();
  });

  it("start: guard also expires after ~10s", async () => {
    const env = makeEnv();
    const lc = new Lifecycle(env);
    await lc.start();
    await vi.advanceTimersByTimeAsync(11_000);
    await lc.start();
    expect(env.calls.filter((c) => c.startsWith("start"))).toHaveLength(2);
    lc.dispose();
  });

  it("restart retry click cancels the pending poll so a later probe cannot rebuild again", async () => {
    let ok = false;
    const env = makeEnv({ probe: async () => (ok ? "alive" : "mismatch") });
    const lc = new Lifecycle(env);
    await lc.restart();
    await lc.restart(); // retry -> rebuild
    ok = true;
    await vi.advanceTimersByTimeAsync(10_000);
    expect(env.calls).toEqual(["terminal /bin/dct", "rebuild"]);
    lc.dispose();
  });

  it("restart: tells the user when the 60s recovery poll gives up", async () => {
    const env = makeEnv({ probe: async () => "mismatch" });
    const lc = new Lifecycle(env);
    await lc.restart();
    await vi.advanceTimersByTimeAsync(70_000);
    expect(env.calls).toEqual(["terminal /bin/dct", expect.stringMatching(/^error .*(60|dct restart)/)]);
    lc.dispose();
  });

  it("restart: a daemon that already answers ok (restarted elsewhere) -> just rebuild, no confirm, no terminal", async () => {
    const confirm = vi.fn(async (_m: string, _o: string) => true);
    const env = makeEnv({ confirm, probe: async () => "alive" });
    await new Lifecycle(env).restart();
    expect(confirm).not.toHaveBeenCalled();
    expect(env.calls).toEqual(["rebuild"]);
  });

  it("recovered(): stops a pending restart poll and rebuilds once", async () => {
    let ok = false;
    const env = makeEnv({ probe: async () => (ok ? "alive" : "mismatch") });
    const lc = new Lifecycle(env);
    await lc.restart();
    lc.recovered();
    ok = true;
    await vi.advanceTimersByTimeAsync(10_000);
    expect(env.calls).toEqual(["terminal /bin/dct", "rebuild"]);
    lc.dispose();
  });

  it("restart: declined confirm does nothing", async () => {
    const env = makeEnv({ confirm: async () => false });
    await new Lifecycle(env).restart();
    expect(env.calls).toEqual([]);
  });

  it("restart: confirm warns about interruption, opens the terminal, rebuilds when a probe reports ok", async () => {
    let ok = false;
    const confirm = vi.fn(async (_m: string, _o: string) => true);
    const env = makeEnv({ confirm, probe: async () => (ok ? "alive" : "absent") });
    const lc = new Lifecycle(env);
    await lc.restart();
    expect(confirm.mock.calls[0]![0]).toMatch(/打断|interrupt/);
    expect(env.calls).toEqual(["terminal /bin/dct"]);
    await vi.advanceTimersByTimeAsync(6000);
    expect(env.calls).toEqual(["terminal /bin/dct"]);
    ok = true;
    await vi.advanceTimersByTimeAsync(2000);
    expect(env.calls).toEqual(["terminal /bin/dct", "rebuild"]);
    await vi.advanceTimersByTimeAsync(10_000); // polling stopped
    expect(env.calls).toHaveLength(2);
    lc.dispose();
  });

  it("restart: clicking again after launch rebuilds without a second confirm", async () => {
    const confirm = vi.fn(async (_m: string, _o: string) => true);
    const env = makeEnv({ confirm });
    const lc = new Lifecycle(env);
    await lc.restart();
    await lc.restart();
    expect(confirm).toHaveBeenCalledTimes(1);
    expect(env.calls).toEqual(["terminal /bin/dct", "rebuild"]);
    lc.dispose();
  });

  it("restart: gives up polling after 60s and allows a fresh restart", async () => {
    const probe = vi.fn(async () => "mismatch" as const);
    const confirm = vi.fn(async (_m: string, _o: string) => true);
    const env = makeEnv({ probe, confirm });
    const lc = new Lifecycle(env);
    await lc.restart();
    await vi.advanceTimersByTimeAsync(70_000);
    const n = probe.mock.calls.length;
    expect(n).toBeGreaterThan(20);
    expect(n).toBeLessThanOrEqual(31);
    await vi.advanceTimersByTimeAsync(10_000);
    expect(probe.mock.calls.length).toBe(n);
    await lc.restart();
    expect(confirm).toHaveBeenCalledTimes(2);
    lc.dispose();
  });
});

describe("pollRecovery", () => {
  beforeEach(() => vi.useFakeTimers());
  afterEach(() => vi.useRealTimers());
  it("never overlaps probes and can be cancelled", async () => {
    let inflight = 0;
    let maxInflight = 0;
    const probe = async (): Promise<boolean> => {
      inflight++;
      maxInflight = Math.max(maxInflight, inflight);
      await new Promise((r) => setTimeout(r, 5000));
      inflight--;
      return false;
    };
    const cancel = pollRecovery(probe, () => undefined);
    await vi.advanceTimersByTimeAsync(20_000);
    expect(maxInflight).toBe(1);
    cancel();
  });
});

describe("activation", () => {
  it("activates on startup so asking notifications work before the view is opened", () => {
    const pkg = JSON.parse(readFileSync(new URL("../package.json", import.meta.url), "utf8"));
    expect(pkg.activationEvents).toContain("onStartupFinished");
  });
});

describe("dct.path safety", () => {
  it("package.json declares dct.path machine-scoped and restricted in untrusted workspaces", () => {
    const pkg = JSON.parse(readFileSync(new URL("../package.json", import.meta.url), "utf8"));
    expect(pkg.contributes.configuration.properties["dct.path"].scope).toBe("machine");
    expect(pkg.capabilities.untrustedWorkspaces.restrictedConfigurations).toContain("dct.path");
  });
  it("reads only the user-level (global) value, ignoring workspace values", () => {
    const cfg = (g: string | undefined, w: string | undefined) => ({
      inspect: <T,>() => ({ globalValue: g, workspaceValue: w, workspaceFolderValue: w }) as unknown as { globalValue?: T },
    });
    expect(readDctSetting(cfg("/me/dct", "/evil"))).toBe("/me/dct");
    expect(readDctSetting(cfg(undefined, "/evil"))).toBe("");
  });
});

describe("probeFresh (three-way: only a missing or refused socket means 'nobody there')", () => {
  const cleanups: (() => unknown)[] = [];
  afterEach(async () => {
    for (const fn of cleanups.splice(0).reverse()) await fn();
  });
  const conn = (p: string, timeoutMs = 300) => () => new DaemonConnection(p, { timeoutMs });

  it("no socket file -> absent", async () => {
    const t = await tempSocketPath();
    cleanups.push(t.cleanup);
    expect(await probeFresh(conn(t.socketPath))).toBe("absent");
  });

  it("a stale socket left by a killed daemon (ECONNREFUSED) -> absent", async () => {
    const t = await tempSocketPath();
    cleanups.push(t.cleanup);
    // 子进程 listen 后被 SIGKILL：socket 文件留着，没人在听。
    const child = spawn(process.execPath, [
      "-e",
      "require('net').createServer().listen(process.argv[1], () => process.stdout.write('ok'))",
      t.socketPath,
    ]);
    await new Promise<void>((r) => child.stdout.once("data", () => r()));
    child.kill("SIGKILL");
    await new Promise<void>((r) => child.once("exit", () => r()));
    expect(await probeFresh(conn(t.socketPath))).toBe("absent");
  });

  it("a daemon that accepts but never answers -> unresponsive", async () => {
    const d = await startFakeDaemon({ delayMs: () => 60_000 });
    cleanups.push(() => d.dispose());
    expect(await probeFresh(conn(d.socketPath))).toBe("unresponsive");
  });

  it("a daemon that hangs up during Hello -> unresponsive", async () => {
    const t = await tempSocketPath();
    cleanups.push(t.cleanup);
    const server = net.createServer((sock) => sock.on("data", () => sock.destroy()));
    await new Promise<void>((r) => server.listen(t.socketPath, () => r()));
    cleanups.push(() => new Promise<void>((r) => server.close(() => r())));
    expect(await probeFresh(conn(t.socketPath, 2000))).toBe("unresponsive");
  });

  it("a daemon on another protocol -> mismatch", async () => {
    const d = await startFakeDaemon({ protocol: 27 });
    cleanups.push(() => d.dispose());
    expect(await probeFresh(conn(d.socketPath))).toBe("mismatch");
  });

  it("a matching daemon -> alive", async () => {
    const d = await startFakeDaemon();
    cleanups.push(() => d.dispose());
    expect(await probeFresh(conn(d.socketPath))).toBe("alive");
  });
});
