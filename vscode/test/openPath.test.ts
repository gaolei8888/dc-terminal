import { describe, expect, it } from "vitest";
import { isImagePath, resolveLinkPath } from "../src/openPath";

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
