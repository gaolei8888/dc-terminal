// dco / dcv / dct 的命令面板项：收参数 → 在一个**新开**的集成终端里跑现成命令。
//
// ⛔ 每次新开终端、不复用：往一个可能正停在提问上的终端里塞字，会答错问题。
// ⛔ 参数一律经 `shellQuote` 再进命令行；输入框拒收换行和控制字符。
// ⛔ 命令行不打进用户自己的 shell（fish、PowerShell 的引号规则不同，单引号挡不住）：
//    终端直接跑 `/bin/sh -c`，先把命令行印出来给人看，再 `exec` 它。
// ⛔ 中途要确认的（`dct do` 的确认卡片等）由用户在那个终端里答，插件不替用户答。
import { existsSync } from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import * as vscode from "vscode";
import { t } from "./i18n";
import { readDctSetting, resolveDctPath } from "./lifecycle";

/** 只含这些字符的参数原样放进命令行，其余用单引号包。 */
const PLAIN = /^[A-Za-z0-9_./:=@%+,-]+$/;

export function shellQuote(arg: string): string {
  if (PLAIN.test(arg)) return arg;
  return `'${arg.replace(/'/g, "'\\''")}'`;
}

/** 给 `showInputBox.validateInput` 用：含换行或控制字符返回错误文案。 */
export function validateArg(v: string): string | undefined {
  // eslint-disable-next-line no-control-regex
  return /[\u0000-\u001f\u007f]/.test(v) ? t("argBadChars") : undefined;
}

/** dcv 的条目名：`库:名字`，两边都非空、不带空白。 */
export function isEntryName(s: string): boolean {
  return /^[^\s:]+:\S+$/.test(s);
}

/** 依次 `~/.local/bin/<name>`、`~/.cargo/bin/<name>`、`PATH`。都没有 → undefined。 */
export function resolveTool(name: "dco" | "dcv", exists: (p: string) => boolean, home: string, pathEnv: string): string | undefined {
  const candidates = [path.join(home, ".local", "bin", name), path.join(home, ".cargo", "bin", name)];
  for (const dir of pathEnv.split(path.delimiter)) if (dir !== "") candidates.push(path.join(dir, name));
  return candidates.find((p) => exists(p));
}

/** 给 `/bin/sh -c` 的脚本：先印 `$ 命令行`，再 `exec` 它（POSIX 引号规则，跟用户用什么 shell 无关）。 */
export function terminalScript(exe: string, args: string[]): string {
  const line = [exe, ...args].map(shellQuote).join(" ");
  return `printf '%s\\n' ${shellQuote(`$ ${line}`)}; exec ${line}`;
}

/** 每次都新开一个终端，标题写命令名。程序退出后终端留着，输出看得见。 */
export function runInTerminal(title: string, exe: string, args: string[]): void {
  const term = vscode.window.createTerminal({ name: title, shellPath: "/bin/sh", shellArgs: ["-c", terminalScript(exe, args)] });
  term.show();
}

export type ToolId = "dctDo" | "gamePlay" | "dcoStatus" | "dcoDemo" | "dcvDrafts" | "dcvSearch" | "dcvShow" | "dcvStatus";

export const TOOL_IDS: ToolId[] = ["dctDo", "gamePlay", "dcoStatus", "dcoDemo", "dcvDrafts", "dcvSearch", "dcvShow", "dcvStatus"];

export interface ToolDeps {
  exists(p: string): boolean;
  home: string;
  pathEnv: string;
  dctPath(): string | undefined;
}

export function defaultToolDeps(): ToolDeps {
  return {
    exists: existsSync,
    home: os.homedir(),
    pathEnv: process.env["PATH"] ?? "",
    dctPath: () =>
      resolveDctPath(readDctSetting(vscode.workspace.getConfiguration("dct")), existsSync, os.homedir(), process.env["PATH"] ?? ""),
  };
}

/** `dct do` 平台表（`dct do --platform` 报错时列出的那些）；表外的用「其他…」手填。 */
const PLATFORMS = [
  "x", "tiktok", "youtube", "facebook", "instagram", "xiaohongshu", "weibo", "bilibili", "zhihu",
  "zhihu_article", "douyin", "kuaishou", "wechat_channels", "toutiao", "wechat_mp", "baijiahao",
];

/** 一条要跑的命令；`undefined` = 用户取消了。 */
interface Plan {
  title: string;
  args: string[];
}

export async function runTool(id: ToolId, deps: ToolDeps = defaultToolDeps()): Promise<void> {
  const tool = id === "dctDo" || id === "gamePlay" ? "dct" : id.startsWith("dco") ? "dco" : "dcv";
  const exe = tool === "dct" ? deps.dctPath() : resolveTool(tool, deps.exists, deps.home, deps.pathEnv);
  if (exe === undefined) {
    void Promise.resolve(vscode.window.showWarningMessage(t("toolMissing", tool))).catch(() => undefined);
    return;
  }
  const plan = await collect(id);
  if (plan === undefined) return;
  runInTerminal(plan.title, exe, plan.args);
}

async function collect(id: ToolId): Promise<Plan | undefined> {
  switch (id) {
    case "dctDo": {
      const goal = await ask(t("doTarget"), nonEmpty);
      if (goal === undefined) return undefined;
      const platform = await pickPlatform();
      if (platform === undefined) return undefined;
      const campaign = await ask(t("doCampaign"), nonEmpty);
      if (campaign === undefined) return undefined;
      const preview = await askDryRun();
      if (preview === undefined) return undefined;
      const args = ["do", goal, "--platform", platform, "--campaign", campaign];
      if (preview) args.push("--preview");
      return { title: "dct do", args };
    }
    case "gamePlay": {
      const steps = await ask(t("gameSteps"), (v) => (v === "" || /^[1-9]\d*$/.test(v) ? undefined : t("positiveInt")), true);
      if (steps === undefined) return undefined;
      const dry = await askDryRun();
      if (dry === undefined) return undefined;
      const args = ["game", "play"];
      if (steps !== "") args.push("--steps", steps);
      if (dry) args.push("--dry-run");
      return { title: "dct game play", args };
    }
    case "dcoStatus":
      return { title: "dco status", args: ["status"] };
    case "dcoDemo": {
      const sub = await vscode.window.showQuickPick(
        ["list", "start", "stop", "delete"].map((label) => ({ label })),
        { placeHolder: t("demoPick") },
      );
      if (sub === undefined) return undefined;
      const args = ["demo", sub.label];
      if (sub.label === "delete") {
        const n = await ask(t("demoId"), (v) => (/^\d+$/.test(v) ? undefined : t("digitsOnly")));
        if (n === undefined) return undefined;
        args.push(n);
      }
      return { title: "dco demo", args };
    }
    case "dcvDrafts":
      return { title: "dcv drafts", args: ["drafts"] };
    case "dcvSearch": {
      const q = await ask(t("searchTerm"), nonEmpty);
      if (q === undefined) return undefined;
      return { title: "dcv search", args: ["search", q] };
    }
    case "dcvShow": {
      const entry = await ask(t("entryName"), (v) => (isEntryName(v) ? undefined : t("entryBad")));
      if (entry === undefined) return undefined;
      return { title: "dcv show", args: ["show", entry] };
    }
    case "dcvStatus":
      return { title: "dcv status", args: ["status"] };
  }
}

function nonEmpty(v: string): string | undefined {
  return v.trim() === "" ? t("required") : undefined;
}

/**
 * 输入框：先过 `validateArg`，再过各自的格式检查。取消 → undefined；
 * `allowEmpty` 为假时空串也算取消（防止 VS Code 版本差异绕过校验）。
 */
async function ask(prompt: string, check: (v: string) => string | undefined, allowEmpty = false): Promise<string | undefined> {
  const validate = (v: string): string | undefined => validateArg(v) ?? check(v);
  const v = await vscode.window.showInputBox({ prompt, ignoreFocusOut: true, validateInput: validate });
  if (v === undefined) return undefined;
  if (v === "" && !allowEmpty) return undefined;
  // 校验是给人看的提示；这里再挡一次，不让不合格的值进命令行。
  if (validate(v) !== undefined) return undefined;
  return v;
}

async function pickPlatform(): Promise<string | undefined> {
  const items = [...PLATFORMS.map((label) => ({ label })), { label: t("otherPlatform") }];
  const picked = await vscode.window.showQuickPick(items, { placeHolder: t("doPlatform") });
  if (picked === undefined) return undefined;
  if (picked.label !== t("otherPlatform")) return picked.label;
  return ask(t("doPlatformInput"), (v) => (/^[A-Za-z0-9_-]+$/.test(v) ? undefined : t("argBadChars")));
}

/** true = 只试跑。 */
async function askDryRun(): Promise<boolean | undefined> {
  const picked = await vscode.window.showQuickPick(
    [{ label: t("previewOnly"), dry: true }, { label: t("forReal"), dry: false }],
    { placeHolder: t("dryRunAsk") },
  );
  return picked?.dry;
}
