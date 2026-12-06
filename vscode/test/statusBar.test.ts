import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import * as vscode from "vscode";
import { AskingStatusBar } from "../src/statusBar";
import type { SessionInfo } from "../src/protocol";
import { createdStatusBarItems, type FakeStatusBarItem } from "./vscode-stub";

const s = (id: number, extra: Partial<SessionInfo> = {}): SessionInfo => ({
  id, profile: "claude", dir: `/p${id}`, state: "Idle", activity: "", is_agent: true, ...extra,
});

describe("AskingStatusBar", () => {
  let bar: AskingStatusBar;
  let item: FakeStatusBarItem;
  beforeEach(() => {
    bar = new AskingStatusBar();
    item = createdStatusBarItems[createdStatusBarItems.length - 1]!;
  });
  afterEach(() => vi.restoreAllMocks());

  it("always shows: dct by default, the count while someone is asking", () => {
    expect(item.visible).toBe(true);
    expect(item.text).toBe("$(terminal) dct");
    bar.update([s(1)], 7);
    expect(item.text).toBe("$(terminal) dct");
    bar.update([s(1, { state: "Asking" }), s(2, { state: "Asking", tag: "fix" })], 7);
    expect(item.visible).toBe(true);
    expect(item.text).toContain("2");
    expect(item.tooltip).toContain("fix");
    bar.update([], null);
    expect(item.visible).toBe(true);
    expect(item.text).toBe("$(terminal) dct");
  });

  it("opens the board when nobody is asking", async () => {
    const exec = vi.spyOn(vscode.commands, "executeCommand");
    bar.update([s(1)], 7);
    await bar.open();
    expect(exec).toHaveBeenCalledWith("workbench.view.extension.dct");
  });

  it("opens the only asking session directly, with the instance it came from", async () => {
    const exec = vi.spyOn(vscode.commands, "executeCommand");
    const pick = vi.spyOn(vscode.window as unknown as { showQuickPick: () => unknown }, "showQuickPick");
    bar.update([s(4, { state: "Asking" })], 9);
    await bar.open();
    expect(pick).not.toHaveBeenCalled();
    expect(exec).toHaveBeenCalledWith("dct.open", { id: 4, label: "claude", instance: 9, dir: "/p4" });
  });

  it("asks which one when several are waiting, and does nothing if dismissed", async () => {
    const exec = vi.spyOn(vscode.commands, "executeCommand");
    const pick = vi
      .spyOn(vscode.window as unknown as { showQuickPick: (items: { session: SessionInfo }[]) => unknown }, "showQuickPick")
      .mockImplementationOnce((items) => Promise.resolve(items[1]))
      .mockImplementationOnce(() => Promise.resolve(undefined));
    bar.update([s(1, { state: "Asking" }), s(2, { state: "Asking" })], 3);
    await bar.open();
    expect(exec).toHaveBeenCalledWith("dct.open", { id: 2, label: "claude", instance: 3, dir: "/p2" });
    exec.mockClear();
    await bar.open();
    expect(pick).toHaveBeenCalledTimes(2);
    expect(exec).not.toHaveBeenCalled();
  });
});
