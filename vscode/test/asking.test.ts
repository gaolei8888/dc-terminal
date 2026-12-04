import { afterEach, describe, expect, it, vi } from "vitest";
import * as vscode from "vscode";
import { AskingNotifier, showAsking } from "../src/asking";
import type { SessionInfo, SessionState } from "../src/protocol";

const s = (id: number, state: SessionState, tag = ""): SessionInfo => ({
  id, profile: "claude", dir: "/p", state, activity: "", is_agent: true, tag,
});

describe("AskingNotifier", () => {
  it("reports on entry only, again after leaving", () => {
    const n = new AskingNotifier();
    expect(n.update([s(1, "Asking")])).toEqual([1]);
    expect(n.update([s(1, "Asking")])).toEqual([]);
    expect(n.update([s(1, "Idle")])).toEqual([]);
    expect(n.update([s(1, "Asking")])).toEqual([1]);
  });
  it("reports two sessions entering together", () => {
    const n = new AskingNotifier();
    expect(n.update([s(1, "Asking"), s(2, "Asking"), s(3, "Idle")])).toEqual([1, 2]);
  });
  it("forgets sessions that vanished", () => {
    const n = new AskingNotifier();
    n.update([s(1, "Asking")]);
    n.update([]);
    expect(n.update([s(1, "Asking")])).toEqual([1]);
  });
});

describe("showAsking", () => {
  const origInfo = vscode.window.showInformationMessage;
  const origExec = vscode.commands.executeCommand;
  afterEach(() => {
    vscode.window.showInformationMessage = origInfo;
    vscode.commands.executeCommand = origExec;
  });

  it("shows label and runs dct.open on Open", async () => {
    const info = vi.fn(async () => "打开");
    const exec = vi.fn(async () => undefined);
    vscode.window.showInformationMessage = info;
    vscode.commands.executeCommand = exec as unknown as typeof vscode.commands.executeCommand;
    showAsking([s(7, "Asking", "fix-bug")], [7], 42);
    await new Promise((r) => setImmediate(r));
    expect(info).toHaveBeenCalledWith("fix-bug 在等你回答", "打开");
    // 带上会话号来自哪个守护进程实例：提示可能几分钟后才被点。
    expect(exec).toHaveBeenCalledWith("dct.open", { id: 7, label: "fix-bug", instance: 42, dir: "/p" });
  });

  it("does nothing when dismissed", async () => {
    const exec = vi.fn(async () => undefined);
    vscode.window.showInformationMessage = vi.fn(async () => undefined);
    vscode.commands.executeCommand = exec as unknown as typeof vscode.commands.executeCommand;
    showAsking([s(7, "Asking")], [7], 42);
    await new Promise((r) => setImmediate(r));
    expect(exec).not.toHaveBeenCalled();
  });
});
