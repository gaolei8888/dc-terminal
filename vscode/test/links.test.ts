import { describe, expect, it } from "vitest";
import { buildLineMap, findPaths, shouldOpenPath } from "../src/webview/links";
import { isImagePath, resolveLinkPath } from "../src/openPath";

describe("findPaths", () => {
  it("relative path with a line", () => {
    const line = "Edited src/main.rs:42";
    expect(findPaths(line)).toEqual([{ start: 7, end: 21, path: "src/main.rs", line: 42 }]);
  });

  it("drops the trailing sentence period", () => {
    const line = "see /tmp/a.png.";
    const r = findPaths(line);
    expect(r).toHaveLength(1);
    expect(r[0]).toMatchObject({ path: "/tmp/a.png", start: 4, end: 14 });
    expect(r[0]!.line).toBeUndefined();
  });

  it("ignores URLs, even when a comma splits them", () => {
    expect(findPaths("https://x.com/a.ts")).toEqual([]);
    expect(findPaths("http://x.com/a,b/c.ts here")).toEqual([]);
    expect(findPaths("(https://x.com/a.ts)")).toEqual([]);
  });

  it("home path with line and column", () => {
    expect(findPaths("~/x/y.md:3:5")).toEqual([{ start: 0, end: 12, path: "~/x/y.md", line: 3, col: 5 }]);
  });

  it("finds two paths on one line", () => {
    const r = findPaths("diff src/a.ts:1 and ./b/c.json:9:2, done");
    expect(r.map((x) => [x.path, x.line, x.col])).toEqual([
      ["src/a.ts", 1, undefined],
      ["./b/c.json", 9, 2],
    ]);
  });

  it("recognises ./ and ../ without an extension, rejects plain words and unknown extensions", () => {
    expect(findPaths("run ./scripts/build and ../x").map((x) => x.path)).toEqual(["./scripts/build", "../x"]);
    expect(findPaths("and/or either/way a/b.zzz 1.5 foo.rs")).toEqual([]);
  });

  it("strips quotes, backticks, brackets and trailing colon", () => {
    expect(findPaths("`src/a.ts`").map((x) => x.path)).toEqual(["src/a.ts"]);
    expect(findPaths('"/tmp/x.log": failed').map((x) => x.path)).toEqual(["/tmp/x.log"]);
    expect(findPaths("(src/a.ts:12)").map((x) => [x.path, x.line])).toEqual([["src/a.ts", 12]]);
    expect(findPaths("error in src/a.ts: bad").map((x) => x.path)).toEqual(["src/a.ts"]);
  });

  it("does not take a comment slash or a lone slash as a path", () => {
    expect(findPaths("// comment / more")).toEqual([]);
  });

  it("slash commands are not paths; real absolute paths still are", () => {
    expect(findPaths("try /help or /clear then /compact")).toEqual([]);
    expect(findPaths("/etc/hosts /tmp/a.png /x.md").map((x) => x.path)).toEqual(["/etc/hosts", "/tmp/a.png", "/x.md"]);
  });

  it("dotfiles count when there is a directory part", () => {
    expect(findPaths("see config/.env:2").map((x) => [x.path, x.line])).toEqual([["config/.env", 2]]);
    expect(findPaths("a .env b")).toEqual([]);
  });

  it("CJK before the path is not part of it; CJK in the path is", () => {
    const r = findPaths("见src/main.rs，还有/tmp/文档.md。");
    expect(r.map((x) => x.path)).toEqual(["src/main.rs", "/tmp/文档.md"]);
    expect(r[0]!.start).toBe(1);
  });
});

describe("buildLineMap (string index -> cell column)", () => {
  const ascii = (s: string) => [...s].map((c) => ({ chars: c, width: 1 }));

  it("plain ASCII maps 1:1; empty cells read as spaces", () => {
    const m = buildLineMap([...ascii("ab"), { chars: "", width: 1 }, ...ascii("c")]);
    expect(m.text).toBe("ab c");
    expect(m.startCol).toEqual([0, 1, 2, 3]);
    expect(m.endCol).toEqual([0, 1, 2, 3]);
  });

  it("a wide char takes two cells; its continuation cell adds no text", () => {
    // "见" (2 cells) then "/a.ts"
    const cells = [{ chars: "见", width: 2 }, { chars: "", width: 0 }, ...ascii("/a.ts")];
    const m = buildLineMap(cells);
    expect(m.text).toBe("见/a.ts");
    expect(m.startCol).toEqual([0, 2, 3, 4, 5, 6]);
    expect(m.endCol[0]).toBe(1);
    const hit = findPaths(m.text)[0]!;
    expect(hit.start).toBe(1);
    // cell columns of the path: 2..6
    expect(m.startCol[hit.start]).toBe(2);
    expect(m.endCol[hit.end - 1]).toBe(6);
  });

  it("a surrogate-pair char (emoji, 2 UTF-16 units, 2 cells) maps both units to its cell", () => {
    const m = buildLineMap([{ chars: "😀", width: 2 }, { chars: "", width: 0 }, ...ascii("x")]);
    expect(m.text).toBe("😀x");
    expect(m.startCol).toEqual([0, 0, 2]);
    expect(m.endCol).toEqual([1, 1, 2]);
  });
});

describe("resolveLinkPath", () => {
  it("absolute stays; ~ expands; relative joins the session dir", () => {
    expect(resolveLinkPath("/tmp/a.png", "/p", "/home/u")).toBe("/tmp/a.png");
    expect(resolveLinkPath("~/x/y.md", "/p", "/home/u")).toBe("/home/u/x/y.md");
    expect(resolveLinkPath("src/a.ts", "/p/proj", "/home/u")).toBe("/p/proj/src/a.ts");
    expect(resolveLinkPath("../b.ts", "/p/proj", "/home/u")).toBe("/p/b.ts");
    expect(resolveLinkPath("./a.ts", "/p/proj", "/home/u")).toBe("/p/proj/a.ts");
  });

  it("relative without a known absolute session dir cannot be resolved; junk is refused", () => {
    expect(resolveLinkPath("src/a.ts", undefined, "/h")).toBeUndefined();
    expect(resolveLinkPath("src/a.ts", "rel/dir", "/h")).toBeUndefined();
    expect(resolveLinkPath("", "/p", "/h")).toBeUndefined();
    expect(resolveLinkPath("a\0b", "/p", "/h")).toBeUndefined();
    expect(resolveLinkPath("x".repeat(5000), "/p", "/h")).toBeUndefined();
    expect(resolveLinkPath("~user/x", "/p", "/h")).toBeUndefined();
  });
});

describe("isImagePath", () => {
  it("knows images", () => {
    expect(isImagePath("/a/b.PNG")).toBe(true);
    expect(isImagePath("/a/b.svg")).toBe(true);
    expect(isImagePath("/a/b.ts")).toBe(false);
  });
});

describe("shouldOpenPath", () => {
  const plain = { metaKey: false, ctrlKey: false };
  it("click mode opens on any click", () => {
    expect(shouldOpenPath("click", plain, true)).toBe(true);
    expect(shouldOpenPath("click", plain, false)).toBe(true);
  });
  it("cmdClick on macOS needs Cmd, not Ctrl", () => {
    expect(shouldOpenPath("cmdClick", plain, true)).toBe(false);
    expect(shouldOpenPath("cmdClick", { metaKey: true, ctrlKey: false }, true)).toBe(true);
    expect(shouldOpenPath("cmdClick", { metaKey: false, ctrlKey: true }, true)).toBe(false);
  });
  it("cmdClick elsewhere needs Ctrl, not Meta", () => {
    expect(shouldOpenPath("cmdClick", plain, false)).toBe(false);
    expect(shouldOpenPath("cmdClick", { metaKey: false, ctrlKey: true }, false)).toBe(true);
    expect(shouldOpenPath("cmdClick", { metaKey: true, ctrlKey: false }, false)).toBe(false);
  });
});
