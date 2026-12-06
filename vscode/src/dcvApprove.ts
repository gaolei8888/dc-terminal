// 「dcv: 批准草稿」：认出草稿 → 取这一版正文和哈希 → 只读标签给人看 → 确认后带 `--sha` 跑 `dcv approve`。
//
// ⛔ `--sha` 钉住的是用户刚看到的那一版：中途被改过，dcv 会拒绝。没有哈希就不批。
// ⛔ `dcv approve` 自己要问什么（指纹等），由用户在新开的终端里答；插件不替用户答。
import { execFile } from "node:child_process";
import * as vscode from "vscode";
import { t } from "./i18n";
import { defaultToolDeps, isEntryName, resolveTool, runInTerminal, validateArg, type ToolDeps } from "./tools";

export const DCV_SCHEME = "dct-dcv";
const EXEC_TIMEOUT_MS = 20_000;

export interface DraftEntry {
  /** `库:名字` */
  entry: string;
  kind: string;
  summary: string;
}

/**
 * `dcv drafts` 的输出：库标题行「「库」（说明）：」，下面每条缩进写「类型 名字（来源）：一句话——这是草稿…」。
 * 认不出的行跳过；标题行之前的条目没有库名，也跳过。
 */
export function parseDrafts(stdout: string): DraftEntry[] {
  const out: DraftEntry[] = [];
  let vault: string | undefined;
  for (const line of stdout.split(/\r?\n/)) {
    const head = /^「([^」]+)」/.exec(line);
    if (head !== null) {
      vault = head[1];
      continue;
    }
    const m = /^\s+(\S+) ([^\s（]+)（[^）]*）：(.*)$/.exec(line);
    if (m === null || vault === undefined) continue;
    const summary = m[3]!.split("——")[0]!.trim();
    out.push({ entry: `${vault}:${m[2]}`, kind: m[1]!, summary });
  }
  return out;
}

/** `dcv show --json` 里插件用到的字段。 */
export interface ShownEntry {
  body: string;
  body_sha256: string;
  workflow?: { sha256?: string } | null;
}

export function approveArgs(entry: string, shown: ShownEntry): string[] {
  const args = ["approve", entry, "--sha", shown.body_sha256];
  const wf = shown.workflow?.sha256;
  if (typeof wf === "string" && wf !== "") args.push("--workflow-sha", wf);
  return args;
}

/** 只读标签的内容：键是 URI 的 `path?query`。 */
const bodies = new Map<string, string>();

export function registerDcvProvider(): vscode.Disposable {
  return vscode.workspace.registerTextDocumentContentProvider(DCV_SCHEME, {
    provideTextDocumentContent: (uri: vscode.Uri) => bodies.get(`${uri.path}?${uri.query}`) ?? "",
  });
}

export interface ApproveDeps {
  tools: ToolDeps;
  exec(exe: string, args: string[]): Promise<string>;
}

function defaultExec(exe: string, args: string[]): Promise<string> {
  return new Promise((resolve, reject) => {
    execFile(exe, args, { timeout: EXEC_TIMEOUT_MS, maxBuffer: 16 * 1024 * 1024 }, (error, stdout, stderr) => {
      if (error !== null) {
        const first = String(stderr).split(/\r?\n/).find((l) => l.trim() !== "") ?? error.message;
        reject(new Error(first));
        return;
      }
      resolve(String(stdout));
    });
  });
}

export async function approveDraft(deps: ApproveDeps = { tools: defaultToolDeps(), exec: defaultExec }): Promise<void> {
  const dcv = resolveTool("dcv", deps.tools.exists, deps.tools.home, deps.tools.pathEnv);
  if (dcv === undefined) return warn(t("toolMissing", "dcv"));

  let drafts: DraftEntry[] = [];
  try {
    drafts = parseDrafts(await deps.exec(dcv, ["drafts"]));
  } catch {
    drafts = [];
  }
  const entry = await pickEntry(drafts);
  if (entry === undefined) return;

  let shown: Partial<ShownEntry>;
  try {
    shown = JSON.parse(await deps.exec(dcv, ["show", entry, "--json"])) as Partial<ShownEntry>;
  } catch (error) {
    return warn(t("dcvFailed", error instanceof Error ? error.message : String(error)));
  }
  if (typeof shown.body_sha256 !== "string" || !shown.body_sha256.startsWith("sha256:")) return warn(t("approveNoSha"));
  const body = typeof shown.body === "string" ? shown.body : "";
  const version: ShownEntry = { body, body_sha256: shown.body_sha256, workflow: shown.workflow ?? null };

  const uri = vscode.Uri.from({ scheme: DCV_SCHEME, path: `/${entry}.md`, query: version.body_sha256 });
  bodies.set(`${uri.path}?${uri.query}`, body);
  const doc = await vscode.workspace.openTextDocument(uri);
  await vscode.window.showTextDocument(doc, { preview: false });

  const ok = t("approveThisVersion");
  const picked = await vscode.window.showWarningMessage(t("approveConfirm", entry), { modal: true }, ok);
  if (picked !== ok) return;
  runInTerminal("dcv approve", dcv, approveArgs(entry, version));
}

async function pickEntry(drafts: DraftEntry[]): Promise<string | undefined> {
  if (drafts.length > 0) {
    const typeIt = t("approveTypeIt");
    const items: (vscode.QuickPickItem & { entry?: string })[] = [
      ...drafts.map((d) => ({ label: d.entry, description: d.kind, detail: d.summary, entry: d.entry })),
      { label: typeIt },
    ];
    const picked = await vscode.window.showQuickPick(items, { placeHolder: t("approvePick") });
    if (picked === undefined) return undefined;
    if (picked.entry !== undefined) return picked.entry;
  }
  const validate = (v: string): string | undefined => validateArg(v) ?? (isEntryName(v) ? undefined : t("entryBad"));
  const typed = await vscode.window.showInputBox({ prompt: t("entryName"), ignoreFocusOut: true, validateInput: validate });
  if (typed === undefined || validate(typed) !== undefined) return undefined;
  return typed;
}

function warn(text: string): void {
  void Promise.resolve(vscode.window.showWarningMessage(text)).catch(() => undefined);
}
