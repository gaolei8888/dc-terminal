import { afterEach, beforeEach, describe, expect, it } from "vitest";
import * as vscode from "vscode";
import { approveArgs, approveDraft, parseDrafts, registerDcvProvider } from "../src/dcvApprove";
import { t } from "../src/i18n";
import type { ToolDeps } from "../src/tools";

const SAMPLE = [
  "「video」（视频制作经验）：",
  "  经验卡 cr-contact-shots（import:community-radar）：接触、交接类镜头：锁接触关键帧——这是草稿（来源 import:community-radar）：要你确认（dcv approve）后才生效",
  "「me」（我）：",
  "  流程 post-x（demo:12）：发一条——这是草稿：要你确认（dcv approve）后才生效",
  "看不懂的一行",
].join("\n");

type Fn = (...args: unknown[]) => unknown;
const win = vscode.window as unknown as Record<string, Fn>;
const saved: Record<string, Fn | undefined> = {};
interface FakeTerminal { name: string; sent: string[] }
let terminals: FakeTerminal[];
let warnings: string[];
let modalAnswer: string | undefined;
let modals: unknown[][];
let pickQueue: ((items: { label: string }[]) => unknown)[];
let picks: unknown[][];
let inputs: (string | undefined)[];
let inputCalls: number;
let opened: { getText(): string }[];
let execCalls: string[][];
let execAnswers: Record<string, string | Error>;
let provider: { dispose(): void };

const deps = (present = ["/h/.local/bin/dcv"]) => ({
  tools: {
    exists: (p: string) => present.includes(p),
    home: "/h",
    pathEnv: "",
    dctPath: () => undefined,
  } satisfies ToolDeps,
  exec: async (exe: string, args: string[]) => {
    execCalls.push([exe, ...args]);
    const a = execAnswers[args[0]!];
    if (a instanceof Error) throw a;
    return a ?? "";
  },
});

beforeEach(() => {
  for (const k of ["createTerminal", "showQuickPick", "showInputBox", "showWarningMessage", "showErrorMessage", "showTextDocument"]) saved[k] = win[k];
  terminals = []; warnings = []; modalAnswer = undefined; modals = []; pickQueue = []; picks = []; inputs = []; inputCalls = 0;
  opened = []; execCalls = []; execAnswers = {};
  provider = registerDcvProvider();
  win.createTerminal = (opts) => {
    const term: FakeTerminal = { name: (opts as { name: string }).name, sent: [] };
    terminals.push(term);
    const o = opts as { shellPath?: string; shellArgs?: string[] };
    if (o.shellPath === "/bin/sh" && o.shellArgs?.[0] === "-c") term.sent.push(o.shellArgs[1]!.split("; exec ")[1]!);
    return { sendText: (s: string) => term.sent.push(`TYPED:${s}`), show: () => undefined };
  };
  win.showQuickPick = (items, ...rest) => {
    picks.push([items, ...rest]);
    const next = pickQueue.shift();
    return Promise.resolve(next === undefined ? undefined : next(items as { label: string }[]));
  };
  win.showInputBox = () => { inputCalls += 1; return Promise.resolve(inputs.shift()); };
  win.showWarningMessage = (...a) => {
    if (a.length > 2) { modals.push(a); return Promise.resolve(modalAnswer); }
    warnings.push(String(a[0]));
    return Promise.resolve(undefined);
  };
  win.showErrorMessage = (m) => { warnings.push(String(m)); return Promise.resolve(undefined); };
  win.showTextDocument = (doc) => { opened.push(doc as { getText(): string }); return Promise.resolve(undefined); };
});
afterEach(() => {
  provider.dispose();
  for (const [k, v] of Object.entries(saved)) win[k] = v as Fn;
});

describe("parseDrafts / approveArgs", () => {
  it("parseDrafts reads vault, name, kind, summary", () => {
    const d = parseDrafts(SAMPLE);
    expect(d.map((x) => x.entry)).toEqual(["video:cr-contact-shots", "me:post-x"]);
    expect(d[0]!.kind).toBe("经验卡");
    expect(d[0]!.summary).toBe("接触、交接类镜头：锁接触关键帧");
    expect(d[1]!.summary).toBe("发一条");
    expect(parseDrafts("")).toEqual([]);
  });
  it("entries before any vault header are skipped", () => {
    expect(parseDrafts("  流程 a（b）：c——这是草稿")).toEqual([]);
  });
  it("approveArgs pins the shown version", () => {
    expect(approveArgs("v:n", { body: "", body_sha256: "sha256:ab" })).toEqual(["approve", "v:n", "--sha", "sha256:ab"]);
    expect(approveArgs("v:n", { body: "", body_sha256: "sha256:ab", workflow: { sha256: "sha256:cd" } }))
      .toEqual(["approve", "v:n", "--sha", "sha256:ab", "--workflow-sha", "sha256:cd"]);
    expect(approveArgs("v:n", { body: "", body_sha256: "sha256:ab", workflow: null })).toEqual(["approve", "v:n", "--sha", "sha256:ab"]);
  });
});

describe("approveDraft", () => {
  it("shows body, confirms, runs approve with --sha in a new terminal", async () => {
    execAnswers = { drafts: SAMPLE, show: JSON.stringify({ body: "正文", body_sha256: "sha256:ab" }) };
    pickQueue = [(items) => items[0]];
    modalAnswer = t("approveThisVersion");
    await approveDraft(deps());
    expect(execCalls).toEqual([
      ["/h/.local/bin/dcv", "drafts"],
      ["/h/.local/bin/dcv", "show", "video:cr-contact-shots", "--json"],
    ]);
    expect(opened).toHaveLength(1);
    expect(opened[0]!.getText()).toBe("正文");
    expect(modals).toHaveLength(1);
    expect(terminals).toHaveLength(1);
    expect(terminals[0]!.name).toBe("dcv approve");
    expect(terminals[0]!.sent).toEqual(["/h/.local/bin/dcv approve video:cr-contact-shots --sha sha256:ab"]);
  });
  it("declining the modal runs nothing", async () => {
    execAnswers = { drafts: SAMPLE, show: JSON.stringify({ body: "正文", body_sha256: "sha256:ab" }) };
    pickQueue = [(items) => items[0]];
    modalAnswer = undefined;
    await approveDraft(deps());
    expect(terminals).toEqual([]);
  });
  it("missing body_sha256 refuses", async () => {
    execAnswers = { drafts: SAMPLE, show: JSON.stringify({ body: "x" }) };
    pickQueue = [(items) => items[0]];
    modalAnswer = t("approveThisVersion");
    await approveDraft(deps());
    expect(terminals).toEqual([]);
    expect(warnings).toContain(t("approveNoSha"));
  });
  it("unparseable drafts falls back to typing", async () => {
    execAnswers = { drafts: "", show: JSON.stringify({ body: "b", body_sha256: "sha256:ef" }) };
    inputs = ["me:typed"];
    modalAnswer = t("approveThisVersion");
    await approveDraft(deps());
    expect(picks).toHaveLength(0);
    expect(inputCalls).toBe(1);
    expect(terminals[0]!.sent).toEqual(["/h/.local/bin/dcv approve me:typed --sha sha256:ef"]);
  });
  it("picking the type-it item asks for the name", async () => {
    execAnswers = { drafts: SAMPLE, show: JSON.stringify({ body: "b", body_sha256: "sha256:ef" }) };
    pickQueue = [(items) => items[items.length - 1]];
    inputs = ["me:other"];
    modalAnswer = t("approveThisVersion");
    await approveDraft(deps());
    expect(terminals[0]!.sent).toEqual(["/h/.local/bin/dcv approve me:other --sha sha256:ef"]);
  });
  it("workflow sha is passed through", async () => {
    execAnswers = { drafts: SAMPLE, show: JSON.stringify({ body: "b", body_sha256: "sha256:ab", workflow: { sha256: "sha256:cd" } }) };
    pickQueue = [(items) => items[0]];
    modalAnswer = t("approveThisVersion");
    await approveDraft(deps());
    expect(terminals[0]!.sent).toEqual(["/h/.local/bin/dcv approve video:cr-contact-shots --sha sha256:ab --workflow-sha sha256:cd"]);
  });
  it("dcv show failure shows its message and runs nothing", async () => {
    execAnswers = { drafts: SAMPLE, show: new Error("没有这一条：video:cr-contact-shots") };
    pickQueue = [(items) => items[0]];
    await approveDraft(deps());
    expect(terminals).toEqual([]);
    expect(warnings.some((w) => w.includes("没有这一条"))).toBe(true);
  });
  it("missing dcv shows a message", async () => {
    await approveDraft(deps([]));
    expect(execCalls).toEqual([]);
    expect(warnings).toContain(t("toolMissing", "dcv"));
  });
});
