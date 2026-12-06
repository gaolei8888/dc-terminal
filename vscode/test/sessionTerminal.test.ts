import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import * as vscode from "vscode";
import { ACTIVE_CONTEXT, SessionTerminals, type TerminalEnv } from "../src/sessionTerminal";
import { createdTerminals, terminalEvents, type FakeTerminal } from "./vscode-stub";

const target = (id: number, instance: number | null = 7) => ({ id, label: "claude", instance, dir: "/w/app" });

describe("SessionTerminals", () => {
  let env: TerminalEnv & { refreshes: number; settings: number; instance: number | null; dct: string | undefined };
  let terms: SessionTerminals;
  beforeEach(() => {
    createdTerminals.length = 0;
    env = {
      refreshes: 0, settings: 0, instance: 7, dct: "/home/u/.local/bin/dct",
      dctPath: () => env.dct,
      currentInstance: () => env.instance,
      refresh: () => void (env.refreshes += 1),
      openSettings: () => void (env.settings += 1),
    };
    terms = new SessionTerminals(env);
  });
  afterEach(() => {
    terms.dispose();
    vi.restoreAllMocks();
  });

  it("runs dct attach in a panel terminal, without a shell, in the project folder", () => {
    expect(terms.open(target(3))).toBe(true);
    expect(createdTerminals).toHaveLength(1);
    const o = createdTerminals[0]!.options;
    expect(o).toMatchObject({
      shellPath: "/home/u/.local/bin/dct", shellArgs: ["attach", "3"], cwd: "/w/app",
      location: vscode.TerminalLocation.Panel, isTransient: true,
    });
    expect(createdTerminals[0]!.shown).toBe(1);
  });

  it("brings an open tab forward instead of opening a second one", () => {
    terms.open(target(3));
    terms.open(target(3));
    expect(createdTerminals).toHaveLength(1);
    expect(createdTerminals[0]!.shown).toBe(2);
  });

  it("opens a new tab once the old one exited or was closed", () => {
    terms.open(target(3));
    createdTerminals[0]!.exitStatus = { code: 0 };
    terms.open(target(3));
    expect(createdTerminals).toHaveLength(2);
    terminalEvents.close.fire(createdTerminals[1]!);
    terms.open(target(3));
    expect(createdTerminals).toHaveLength(3);
  });

  it("does not open a row from another daemon instance; refreshes the board instead", () => {
    expect(terms.open(target(3, 6))).toBe(false);
    expect(createdTerminals).toHaveLength(0);
    expect(env.refreshes).toBe(1);
  });

  it("sends the user to settings when dct is not found", () => {
    env.dct = undefined;
    expect(terms.open(target(3))).toBe(false);
    expect(createdTerminals).toHaveLength(0);
    expect(env.settings).toBe(1);
  });

  it("marks the active terminal as a dct session for the F-key bindings", () => {
    const exec = vi.spyOn(vscode.commands, "executeCommand");
    terms.open(target(3));
    const mine = createdTerminals[0]!;
    const w = vscode.window as unknown as { activeTerminal: FakeTerminal | undefined };
    w.activeTerminal = mine;
    terminalEvents.active.fire(mine);
    expect(exec).toHaveBeenLastCalledWith("setContext", ACTIVE_CONTEXT, true);
    w.activeTerminal = { options: {} } as FakeTerminal;
    terminalEvents.active.fire(w.activeTerminal);
    expect(exec).toHaveBeenLastCalledWith("setContext", ACTIVE_CONTEXT, false);
    w.activeTerminal = undefined;
  });
});
