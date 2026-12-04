import { keyGoesToVSCode } from "../src/webview/keys";

const key = (k: string, mods: Partial<{ metaKey: boolean; ctrlKey: boolean; shiftKey: boolean; altKey: boolean }> = {}) => ({
  key: k,
  metaKey: false,
  ctrlKey: false,
  shiftKey: false,
  altKey: false,
  ...mods,
});

describe("keyGoesToVSCode", () => {
  it("darwin: anything with Cmd goes to VS Code, Ctrl stays in the terminal", () => {
    expect(keyGoesToVSCode(key("p", { metaKey: true }), "darwin")).toBe(true);
    expect(keyGoesToVSCode(key("c", { metaKey: true }), "darwin")).toBe(true);
    expect(keyGoesToVSCode(key("v", { metaKey: true }), "darwin")).toBe(true);
    expect(keyGoesToVSCode(key("c", { ctrlKey: true }), "darwin")).toBe(false);
    expect(keyGoesToVSCode(key("C", { ctrlKey: true, shiftKey: true }), "darwin")).toBe(false);
    expect(keyGoesToVSCode(key("a"), "darwin")).toBe(false);
  });

  it("linux: only Ctrl+Shift goes to VS Code", () => {
    expect(keyGoesToVSCode(key("C", { ctrlKey: true, shiftKey: true }), "linux")).toBe(true);
    expect(keyGoesToVSCode(key("P", { ctrlKey: true, shiftKey: true }), "linux")).toBe(true);
    expect(keyGoesToVSCode(key("c", { ctrlKey: true }), "linux")).toBe(false);
    expect(keyGoesToVSCode(key("p", { metaKey: true }), "linux")).toBe(false);
    expect(keyGoesToVSCode(key("A", { shiftKey: true }), "linux")).toBe(false);
  });
});
