import { mkdtemp, readFile, rm, stat, writeFile } from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { fileURLToPath } from "node:url";
import { dropPaths, pathAsInput, savePastedImage, toBytes } from "../src/paste";
import { MAX_IMAGE_BYTES, pickPaste } from "../src/webview/clipboard";

describe("pathAsInput (port of src/ui/attach.rs path_as_input)", () => {
  it("quotes paths with spaces, always ends with one space", () => {
    expect(pathAsInput("/a b/c.png")).toBe('"/a b/c.png" ');
    expect(pathAsInput("/a/c.png")).toBe("/a/c.png ");
  });
});

describe("savePastedImage", () => {
  let tmp: string;
  beforeEach(async () => {
    tmp = await mkdtemp(path.join(os.tmpdir(), "dct-paste-test-"));
  });
  afterEach(async () => {
    await rm(tmp, { recursive: true, force: true });
  });

  it("two saves give two different files under dct-pastes, holding the bytes, private", async () => {
    const dir = path.join(tmp, "dct-pastes");
    const a = await savePastedImage(new Uint8Array([1, 2, 3]), dir);
    const b = await savePastedImage(new Uint8Array([4, 5]), dir);
    expect(a).not.toBe(b);
    for (const p of [a, b]) {
      expect(path.isAbsolute(p)).toBe(true);
      expect(path.dirname(p)).toBe(dir);
      expect(path.basename(p)).toMatch(new RegExp(`^vscode-${process.pid}-\\d+\\.png$`));
      expect((await stat(p)).mode & 0o777).toBe(0o600);
    }
    expect([...(await readFile(a))]).toEqual([1, 2, 3]);
    expect([...(await readFile(b))]).toEqual([4, 5]);
  });

  it("never overwrites a file that is already there", async () => {
    const dir = path.join(tmp, "dct-pastes");
    const first = await savePastedImage(new Uint8Array([1]), dir);
    const n = Number(/-(\d+)\.png$/.exec(first)![1]);
    const squatter = path.join(dir, `vscode-${process.pid}-${n + 1}.png`);
    await writeFile(squatter, "keep me");
    const next = await savePastedImage(new Uint8Array([2]), dir);
    expect(next).not.toBe(squatter);
    expect(await readFile(squatter, "utf8")).toBe("keep me");
    expect([...(await readFile(next))]).toEqual([2]);
  });

  it("defaults to <tmpdir>/dct-pastes", async () => {
    const p = await savePastedImage(new Uint8Array([9]));
    try {
      expect(path.dirname(p)).toBe(path.join(os.tmpdir(), "dct-pastes"));
    } finally {
      await rm(p, { force: true });
    }
  });
});

describe("toBytes (validating what the page posted)", () => {
  it("accepts Uint8Array and ArrayBuffer, rejects everything else", () => {
    expect(toBytes(new Uint8Array([1, 2]))).toEqual(new Uint8Array([1, 2]));
    expect(toBytes(new Uint8Array([1, 2]).buffer)).toEqual(new Uint8Array([1, 2]));
    expect(toBytes([1, 2])).toBeUndefined();
    expect(toBytes("12")).toBeUndefined();
    expect(toBytes({ 0: 1, length: 1 })).toBeUndefined();
    expect(toBytes(undefined)).toBeUndefined();
  });
});

describe("dropPaths (text/uri-list → local paths)", () => {
  const toPath = (u: string): string | undefined => (u.startsWith("file:") ? fileURLToPath(u) : undefined);

  it("keeps file URIs in order, skips comments, blanks and other schemes", () => {
    const list = "# from Finder\r\nfile:///Users/me/a%20b.png\r\n\r\nhttps://example.com/x.png\nfile:///tmp/c.txt\n";
    expect(dropPaths(list, toPath)).toEqual(["/Users/me/a b.png", "/tmp/c.txt"]);
  });

  it("ignores entries the converter throws on", () => {
    const throwing = (u: string): string | undefined => {
      if (u.includes("bad")) throw new Error("nope");
      return toPath(u);
    };
    expect(dropPaths("file:///bad\nfile:///ok", throwing)).toEqual(["/ok"]);
  });
});

describe("pickPaste (what a paste event carries)", () => {
  it("an image wins over text (copying an image in a browser carries both)", () => {
    const items = [
      { kind: "string", type: "text/html" },
      { kind: "string", type: "text/plain" },
      { kind: "file", type: "image/png" },
    ];
    expect(pickPaste(items)).toEqual({ kind: "image", index: 2 });
  });

  it("text when there is no image; non-image files do not count", () => {
    expect(pickPaste([{ kind: "string", type: "text/plain" }])).toEqual({ kind: "text" });
    expect(pickPaste([{ kind: "file", type: "application/pdf" }, { kind: "string", type: "text/plain" }])).toEqual({ kind: "text" });
    expect(pickPaste([])).toEqual({ kind: "text" });
  });

  it("caps images at 20 MB", () => {
    expect(MAX_IMAGE_BYTES).toBe(20 * 1024 * 1024);
  });
});
