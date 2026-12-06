import { describe, expect, it } from "vitest";
import { askingSessions, filterByScope, inFolders, readScope } from "../src/scope";
import type { SessionInfo } from "../src/protocol";

const s = (id: number, dir: string, extra: Partial<SessionInfo> = {}): SessionInfo => ({
  id, profile: "claude", dir, state: "Idle", activity: "", is_agent: true, ...extra,
});

describe("inFolders", () => {
  it("matches the folder itself and anything under it", () => {
    expect(inFolders("/w/dc-terminal", ["/w/dc-terminal"])).toBe(true);
    expect(inFolders("/w/dc-terminal/", ["/w/dc-terminal"])).toBe(true);
    expect(inFolders("/w/dc-terminal/vscode", ["/w/dc-terminal/"])).toBe(true);
  });
  it("does not match a sibling with the same prefix or a parent folder", () => {
    expect(inFolders("/w/dc-terminal-old", ["/w/dc-terminal"])).toBe(false);
    expect(inFolders("/w", ["/w/dc-terminal"])).toBe(false);
  });
  it("checks every workspace folder", () => {
    expect(inFolders("/b/x", ["/a", "/b"])).toBe(true);
  });
});

describe("filterByScope", () => {
  const list = [s(1, "/w/a"), s(2, "/w/b"), s(3, "/w/a/sub")];
  it("keeps only this project's sessions", () => {
    expect(filterByScope(list, "project", ["/w/a"]).map((x) => x.id)).toEqual([1, 3]);
  });
  it("shows everything for scope all or a window without folders", () => {
    expect(filterByScope(list, "all", ["/w/a"])).toHaveLength(3);
    expect(filterByScope(list, "project", [])).toHaveLength(3);
  });
});

describe("readScope / askingSessions", () => {
  it("defaults to project", () => {
    expect(readScope(undefined)).toBe("project");
    expect(readScope("bogus")).toBe("project");
    expect(readScope("all")).toBe("all");
  });
  it("lists asking sessions by id", () => {
    const got = askingSessions([s(5, "/a", { state: "Asking" }), s(2, "/b", { state: "Working" }), s(3, "/c", { state: "Asking" })]);
    expect(got.map((x) => x.id)).toEqual([3, 5]);
  });
});
