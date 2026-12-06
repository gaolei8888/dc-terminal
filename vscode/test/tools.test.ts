import { spawnSync } from "node:child_process";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import * as vscode from "vscode";
import { t } from "../src/i18n";
import { isEntryName, resolveTool, runTool, shellQuote, terminalScript, validateArg, type ToolDeps } from "../src/tools";

type Fn = (...args: unknown[]) => unknown;
const win = vscode.window as unknown as Record<string, Fn>;
const saved: Record<string, Fn | undefined> = {};

interface FakeTerminal { name: string; sent: string[]; shown: boolean }
let terminals: FakeTerminal[];
let warnings: string[];
let pickQueue: ((items: { label: string }[]) => unknown)[];
let inputs: (string | undefined)[];
let inputOpts: { validateInput?: (v: string) => unknown }[];

const deps = (present: string[] = ["/h/.local/bin/dct", "/h/.local/bin/dco", "/h/.local/bin/dcv"]): ToolDeps => ({
  exists: (p) => present.includes(p),
  home: "/h",
  pathEnv: "/usr/bin",
  dctPath: () => (present.includes("/h/.local/bin/dct") ? "/h/.local/bin/dct" : undefined),
});
const byLabel = (label: string) => (items: { label: string }[]) => items.find((i) => i.label === label);

beforeEach(() => {
  for (const k of ["createTerminal", "showQuickPick", "showInputBox", "showWarningMessage", "showErrorMessage"]) saved[k] = win[k];
  terminals = []; warnings = []; pickQueue = []; inputs = []; inputOpts = [];
  win.createTerminal = (opts) => {
    const term: FakeTerminal = { name: (opts as { name: string }).name, sent: [], shown: false };
    terminals.push(term);
    const o = opts as { shellPath?: string; shellArgs?: string[] };
    // 命令行在 `/bin/sh -c` 脚本里 `exec` 后面；记下它，和以前 sendText 的内容同形。
    if (o.shellPath === "/bin/sh" && o.shellArgs?.[0] === "-c") term.sent.push(o.shellArgs[1]!.split("; exec ")[1]!);
    return { sendText: (s: string) => term.sent.push(`TYPED:${s}`), show: () => { term.shown = true; } };
  };
  win.showQuickPick = (items) => {
    const next = pickQueue.shift();
    return Promise.resolve(next === undefined ? undefined : next(items as { label: string }[]));
  };
  win.showInputBox = (opts) => { inputOpts.push(opts as { validateInput?: (v: string) => unknown }); return Promise.resolve(inputs.shift()); };
  win.showWarningMessage = (m) => { warnings.push(String(m)); return Promise.resolve(undefined); };
  win.showErrorMessage = (m) => { warnings.push(String(m)); return Promise.resolve(undefined); };
});
afterEach(() => {
  for (const [k, v] of Object.entries(saved)) win[k] = v as Fn;
});

describe("shellQuote / validateArg / isEntryName / resolveTool", () => {
  it("shellQuote leaves plain words and quotes the rest", () => {
    expect(shellQuote("--platform")).toBe("--platform");
    expect(shellQuote("video:cr-x")).toBe("video:cr-x");
    expect(shellQuote("sha256:ab12")).toBe("sha256:ab12");
    expect(shellQuote("/h/.local/bin/dct")).toBe("/h/.local/bin/dct");
    expect(shellQuote("a b")).toBe("'a b'");
    expect(shellQuote("it's $HOME `x` \"q\"")).toBe("'it'\\''s $HOME `x` \"q\"'");
    expect(shellQuote("")).toBe("''");
    expect(shellQuote("发一条")).toBe("'发一条'");
  });
  it("validateArg rejects newlines and control chars", () => {
    expect(validateArg("ok 文字")).toBeUndefined();
    expect(validateArg("a\nb")).toBe(t("argBadChars"));
    expect(validateArg("a\rb")).toBe(t("argBadChars"));
    expect(validateArg("a\u0007")).toBe(t("argBadChars"));
    expect(validateArg("a\u007f")).toBe(t("argBadChars"));
  });
  it("isEntryName", () => {
    expect(isEntryName("video:cr-x")).toBe(true);
    expect(isEntryName("cr-x")).toBe(false);
    expect(isEntryName("a b:c")).toBe(false);
    expect(isEntryName(":c")).toBe(false);
    expect(isEntryName("v:")).toBe(false);
  });
  it("resolveTool prefers ~/.local/bin, then ~/.cargo/bin, then PATH", () => {
    const has = (p: string) => p === "/h/.local/bin/dcv" || p === "/usr/bin/dcv";
    expect(resolveTool("dcv", has, "/h", "/usr/bin")).toBe("/h/.local/bin/dcv");
    expect(resolveTool("dcv", (p) => p === "/usr/bin/dcv", "/h", "/usr/bin")).toBe("/usr/bin/dcv");
    expect(resolveTool("dco", (p) => p === "/h/.cargo/bin/dco", "/h", "")).toBe("/h/.cargo/bin/dco");
    expect(resolveTool("dco", () => false, "/h", "/usr/bin")).toBeUndefined();
  });
});

describe("terminalScript", () => {
  it("runs under /bin/sh, so arguments reach the program literally whatever the user's shell is", () => {
    // fish 里单引号内的 \' 是转义、zsh 会展开开头的 =：都不能影响结果。
    const weird = ["\\'; touch /tmp/dct-should-not-exist #", "ends with \\", "=cat", "it's $HOME `x` \"q\"", "发一条"];
    const script = terminalScript(process.execPath, ["-e", "console.log(JSON.stringify(process.argv.slice(1)))", ...weird]);
    const r = spawnSync("/bin/sh", ["-c", script], { encoding: "utf8" });
    const lines = r.stdout.trim().split("\n");
    expect(lines[0]!.startsWith("$ ")).toBe(true);
    expect(JSON.parse(lines[lines.length - 1]!)).toEqual(weird);
  });
});

describe("runTool", () => {
  it("dct do builds the exact command line in a new terminal", async () => {
    inputs = ["发一条 'hi'", "c1"];
    pickQueue = [byLabel("x"), byLabel(t("previewOnly"))];
    await runTool("dctDo", deps());
    expect(terminals).toHaveLength(1);
    expect(terminals[0]!.name).toBe("dct do");
    expect(terminals[0]!.shown).toBe(true);
    expect(terminals[0]!.sent).toEqual([`/h/.local/bin/dct do '发一条 '\\''hi'\\''' --platform x --campaign c1 --preview`]);
  });
  it("dct do with a typed platform and for real", async () => {
    inputs = ["目标", "my_platform", "c 2"];
    pickQueue = [byLabel(t("otherPlatform")), byLabel(t("forReal"))];
    await runTool("dctDo", deps());
    expect(terminals[0]!.sent).toEqual([`/h/.local/bin/dct do '目标' --platform my_platform --campaign 'c 2'`]);
  });
  it("every input box rejects newlines", async () => {
    inputs = [undefined];
    await runTool("dctDo", deps());
    expect(inputOpts[0]!.validateInput!("a\nb")).toBe(t("argBadChars"));
  });
  it("game play: steps and dry run", async () => {
    inputs = ["12"];
    pickQueue = [byLabel(t("previewOnly"))];
    await runTool("gamePlay", deps());
    expect(terminals[0]!.name).toBe("dct game play");
    expect(terminals[0]!.sent).toEqual(["/h/.local/bin/dct game play --steps 12 --dry-run"]);
  });
  it("game play: empty steps uses default; steps must be a positive integer", async () => {
    inputs = [""];
    pickQueue = [byLabel(t("forReal"))];
    await runTool("gamePlay", deps());
    expect(terminals[0]!.sent).toEqual(["/h/.local/bin/dct game play"]);
    expect(inputOpts[0]!.validateInput!("0")).toBe(t("positiveInt"));
    expect(inputOpts[0]!.validateInput!("3x")).toBe(t("positiveInt"));
    expect(inputOpts[0]!.validateInput!("3")).toBeUndefined();
  });
  it("dco demo delete asks for the number", async () => {
    pickQueue = [byLabel("delete")];
    inputs = ["4"];
    await runTool("dcoDemo", deps());
    expect(terminals[0]!.name).toBe("dco demo");
    expect(terminals[0]!.sent).toEqual(["/h/.local/bin/dco demo delete 4"]);
    expect(inputOpts[0]!.validateInput!("4a")).toBe(t("digitsOnly"));
  });
  it("plain commands", async () => {
    await runTool("dcoStatus", deps());
    await runTool("dcvDrafts", deps());
    await runTool("dcvStatus", deps());
    expect(terminals.map((x) => [x.name, x.sent[0]])).toEqual([
      ["dco status", "/h/.local/bin/dco status"],
      ["dcv drafts", "/h/.local/bin/dcv drafts"],
      ["dcv status", "/h/.local/bin/dcv status"],
    ]);
  });
  it("dcv search and show", async () => {
    inputs = ["接触 镜头", "video:cr-x"];
    await runTool("dcvSearch", deps());
    await runTool("dcvShow", deps());
    expect(terminals.map((x) => x.sent[0])).toEqual(["/h/.local/bin/dcv search '接触 镜头'", "/h/.local/bin/dcv show video:cr-x"]);
    expect(inputOpts[1]!.validateInput!("nocolon")).toBe(t("entryBad"));
  });
  it("each run opens its own terminal", async () => {
    await runTool("dcoStatus", deps());
    await runTool("dcoStatus", deps());
    expect(terminals).toHaveLength(2);
  });
  it("missing dco shows a message and runs nothing", async () => {
    await runTool("dcoStatus", deps([]));
    expect(terminals).toEqual([]);
    expect(warnings).toContain(t("toolMissing", "dco"));
  });
  it("missing dct shows a message and runs nothing", async () => {
    await runTool("gamePlay", deps([]));
    expect(terminals).toEqual([]);
    expect(warnings).toContain(t("toolMissing", "dct"));
  });
  it("cancel at any prompt runs nothing", async () => {
    inputs = ["目标"];
    pickQueue = [() => undefined];
    await runTool("dctDo", deps());
    expect(terminals).toEqual([]);
  });
});
