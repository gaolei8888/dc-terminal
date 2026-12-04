// 会话操作命令：新开、停止、结束、撤销、看改动。
//
// ⛔ 守护进程每次开机会话号都从 1 重新数。树上的一行带着它来自的那份 `List` 的实例；
//    发 Stop/Kill/Undo/Diff 之前必须和看板连接现在认定的实例一致，否则拒绝、刷新看板，
//    绝不把旧会话号发出去（`checkRow`，四条命令共用这一处）。连接自己握手时的比对是第二道防线。
// ⛔ `Diff` 会在用户项目里跑 `git add -N .`：只在用户执行「看改动」时调一次，结果交给看板当快照。
import { stat } from "node:fs/promises";
import * as path from "node:path";
import * as vscode from "vscode";
import type { OpenTarget } from "./asking";
import type { Node } from "./board";
import { DaemonError, InstanceChangedError, MismatchError, TimeoutError, type DaemonConnection } from "./daemon";
import { errorText, t } from "./i18n";
import { resolveLinkPath } from "./openPath";
import type { FileStat, ProfileEntry, Response } from "./protocol";

/** `Create` / `Undo` / `Diff` 要拍或回 git 快照，大仓库上远超默认的 5s。 */
const SLOW_TIMEOUT_MS = 60_000;

export interface CommandBoard {
  connection(): DaemonConnection;
  refresh(): void;
  setDiff(instance: number, id: number, dir: string, files: FileStat[]): void;
}

export interface CommandEnv {
  board: CommandBoard;
  openSession(target: OpenTarget): void;
}

export type ActionKind = "Stop" | "Kill" | "Undo" | "Diff";

/** pinned 在前、再 recent、再工作区文件夹；去重，丢空串。 */
export function projectChoices(p: { recent: string[]; pinned: string[] }, workspace: string[]): string[] {
  const out: string[] = [];
  for (const dir of [...p.pinned, ...p.recent, ...workspace]) {
    if (typeof dir === "string" && dir !== "" && !out.includes(dir)) out.push(dir);
  }
  return out;
}

export interface ProfileChoice {
  name: string;
  label: string;
  description: string;
  ready: boolean;
}

/** Ready 的在前（带 note），其余在后（说明为什么用不了）；`backend_only` 不是能开会话的 agent，不列。 */
export function profileChoices(entries: ProfileEntry[]): ProfileChoice[] {
  const usable = entries.filter((e) => e.backend_only !== true);
  const ready = usable.filter((e) => e.status === "Ready");
  const other = usable.filter((e) => e.status !== "Ready");
  return [
    ...ready.map((e) => ({ name: e.name, label: e.label || e.name, description: e.note ?? "", ready: true })),
    ...other.map((e) => ({ name: e.name, label: e.label || e.name, description: statusText(e.status), ready: false })),
  ];
}

function statusText(status: unknown): string {
  if (status === "NeedsSecret") return t("profileNeedsSecret");
  if (typeof status === "object" && status !== null) {
    const dep = (status as { NeedsDependency?: { label?: unknown } }).NeedsDependency;
    if (typeof dep?.label === "string") return t("profileNeedsDependency", dep.label);
    const missing = (status as { NotInstalled?: { command?: unknown } }).NotInstalled;
    if (typeof missing?.command === "string") return t("profileNotInstalled", missing.command);
  }
  return t("profileNeedsSetup");
}

/** 命令参数里认得出的一行会话。只有会话号、不知道实例的一概不认。 */
export interface SessionRow {
  id: number;
  label: string;
  instance: number | null;
  dir: string | undefined;
  isAgent: boolean;
}

export function sessionRow(arg: unknown): SessionRow | undefined {
  if (typeof arg !== "object" || arg === null) return undefined;
  const node = arg as Partial<Extract<Node, { kind: "session" }>>;
  if (node.kind === "session" && node.session !== undefined && (typeof node.instance === "number" || node.instance === null)) {
    const s = node.session;
    return { id: s.id, label: s.tag || s.profile, instance: node.instance, dir: s.dir, isAgent: s.is_agent };
  }
  const target = arg as Partial<OpenTarget>;
  if (typeof target.id === "number" && (typeof target.instance === "number" || target.instance === null)) {
    // 提示 / 会话页给的目标不知道是不是 agent：交给守护进程判断（不是的话它答 NotAnAgentSession）。
    return {
      id: target.id,
      label: typeof target.label === "string" ? target.label : String(target.id),
      instance: target.instance,
      dir: typeof target.dir === "string" ? target.dir : undefined,
      isAgent: true,
    };
  }
  return undefined;
}

/** 行上的实例和连接现在认定的实例完全一致、且都是已知的编号，才算没过时。 */
export function rowIsCurrent(rowInstance: number | null | undefined, current: number | null | undefined): boolean {
  return typeof rowInstance === "number" && rowInstance === current;
}

/**
 * 发之前的最后一道检查（四条命令共用）。过时就提示、刷新看板，返回 `undefined`；
 * 调用方必须在同一个同步片段里接着 `call`，中间不能再 `await`。
 */
function checkRow(env: CommandEnv, row: SessionRow): DaemonConnection | undefined {
  const conn = env.board.connection();
  if (rowIsCurrent(row.instance, conn.currentInstance())) return conn;
  warn(t("daemonRestartedRetry"));
  env.board.refresh();
  return undefined;
}

export async function runAction(env: CommandEnv, kind: ActionKind, arg: unknown): Promise<void> {
  const row = sessionRow(arg);
  if (row === undefined) return;
  // 撤销 / 看改动只对 agent 会话（菜单已按 contextValue 限定，这里再挡一次）。
  if ((kind === "Undo" || kind === "Diff") && !row.isAgent) return;
  if (checkRow(env, row) === undefined) return;

  if (kind === "Kill") {
    const yes = t("kill");
    const picked = await vscode.window.showWarningMessage(t("killConfirm", row.label), { modal: true }, yes);
    if (picked !== yes) return;
  }
  // 终端版 dct 按 `u` 直接撤销、不确认（src/ui/board.rs → ui::session_action），这里照做。

  // 确认框可能开了很久：发之前再查一次，和 call 之间不 await。
  const conn = checkRow(env, row);
  if (conn === undefined) return;
  const id = row.id;
  const instance = row.instance as number;
  let resp: Response;
  try {
    switch (kind) {
      case "Stop":
        resp = await conn.call({ Stop: { id } });
        break;
      case "Kill":
        resp = await conn.call({ Kill: { id } });
        break;
      case "Undo":
        resp = await conn.call({ Undo: { id } }, SLOW_TIMEOUT_MS);
        break;
      case "Diff":
        resp = await conn.call({ Diff: { id } }, SLOW_TIMEOUT_MS);
        break;
    }
  } catch (error) {
    report(env, error);
    env.board.refresh();
    return;
  }

  if (kind === "Diff") {
    const files = typeof resp === "object" && resp !== null && "Diff" in resp && Array.isArray(resp.Diff) ? resp.Diff : [];
    env.board.setDiff(instance, id, row.dir ?? "", files);
    if (files.length === 0) info(t("noChanges"));
  } else if (kind === "Undo") {
    info(t("actionDone"));
  }
  env.board.refresh();
}

export async function newSession(env: CommandEnv): Promise<void> {
  const conn = env.board.connection();

  let projects: { recent: string[]; pinned: string[] } = { recent: [], pinned: [] };
  try {
    const resp = await conn.call("Projects");
    if (typeof resp === "object" && resp !== null && "Projects" in resp) projects = resp.Projects;
  } catch (error) {
    report(env, error);
    return;
  }
  const workspace = (vscode.workspace.workspaceFolders ?? [])
    .filter((f) => f.uri.scheme === "file")
    .map((f) => f.uri.fsPath);
  const dirItems: (vscode.QuickPickItem & { dir?: string })[] = projectChoices(
    { recent: arrayOfStrings(projects.recent), pinned: arrayOfStrings(projects.pinned) },
    workspace,
  ).map((dir) => ({ label: path.basename(dir) || dir, description: dir, dir }));
  dirItems.push({ label: t("chooseFolder") });

  const pickedDir = await vscode.window.showQuickPick(dirItems, { placeHolder: t("pickProject") });
  if (pickedDir === undefined) return;
  let dir = pickedDir.dir;
  if (dir === undefined) {
    const uris = await vscode.window.showOpenDialog({ canSelectFolders: true, canSelectFiles: false, canSelectMany: false });
    dir = uris?.[0]?.fsPath;
    if (dir === undefined) return;
  }

  let entries: ProfileEntry[] = [];
  try {
    const lang = vscode.env.language.toLowerCase().startsWith("zh") ? "Zh" : "En";
    const resp = await conn.call({ Profiles: { lang } });
    if (typeof resp === "object" && resp !== null && "Profiles" in resp && Array.isArray(resp.Profiles.entries)) {
      entries = resp.Profiles.entries;
    }
  } catch (error) {
    report(env, error);
    return;
  }
  const profileItems: (vscode.QuickPickItem & { choice: ProfileChoice })[] = profileChoices(entries).map((choice) => ({
    label: choice.label,
    description: choice.description,
    choice,
  }));
  const pickedProfile = await vscode.window.showQuickPick(profileItems, { placeHolder: t("pickProfile") });
  if (pickedProfile === undefined) return;
  if (!pickedProfile.choice.ready) {
    info(t("finishSetupInTerminal"));
    return;
  }

  const profile = pickedProfile.choice.name;
  let resp: Response;
  try {
    resp = await conn.call({ Create: { dir, profile, remember: true } }, SLOW_TIMEOUT_MS);
  } catch (error) {
    report(env, error);
    return;
  }
  // 回答刚到、同一个续延里：连接认定的实例就是答这条 Create 的那个（同看板 poll）。
  const instance = conn.currentInstance() ?? null;
  if (typeof resp === "object" && resp !== null && "Created" in resp && typeof resp.Created.id === "number") {
    // 标签同看板的退回规则（tag 空 → profile 名），看板下一次 List 后两边一致。
    env.openSession({ id: resp.Created.id, label: profile, instance, dir });
  }
  env.board.refresh();
}

/** 点「看改动」的文件子节点：`dir/path` 是普通文件才在编辑器里打开（删掉的文件提示找不到）。 */
export async function openDiffFile(arg: unknown): Promise<void> {
  const node = arg as Partial<Extract<Node, { kind: "diffFile" }>> | null;
  if (typeof node !== "object" || node === null || node.kind !== "diffFile" || node.file === undefined) return;
  const shown = node.file.path;
  const file = resolveLinkPath(shown, node.dir);
  let isFile = false;
  if (file !== undefined) {
    try {
      isFile = (await stat(file)).isFile();
    } catch {
      isFile = false;
    }
  }
  if (file === undefined || !isFile) {
    warn(t("fileNotFound", String(shown)));
    return;
  }
  void Promise.resolve(vscode.commands.executeCommand("vscode.open", vscode.Uri.file(file))).catch(() => undefined);
}

function arrayOfStrings(v: unknown): string[] {
  return Array.isArray(v) ? v.filter((x): x is string => typeof x === "string") : [];
}

function report(env: CommandEnv, error: unknown): void {
  if (error instanceof InstanceChangedError) {
    warn(t("daemonRestartedRetry"));
    env.board.refresh();
    return;
  }
  if (error instanceof DaemonError) {
    if (error.code === "NoCheckpoint") return info(t("nothingToUndo"));
    if (error.code === "NotAnAgentSession") return info(t("notAnAgentSession"));
    return showError(errorText(error.code));
  }
  if (error instanceof MismatchError) return showError(t("versionMismatch"));
  if (error instanceof TimeoutError) return showError(t("daemonNoAnswer"));
  showError(t("daemonDown"));
}

function info(text: string): void {
  void Promise.resolve(vscode.window.showInformationMessage(text)).catch(() => undefined);
}

function warn(text: string): void {
  void Promise.resolve(vscode.window.showWarningMessage(text)).catch(() => undefined);
}

function showError(text: string): void {
  void Promise.resolve(vscode.window.showErrorMessage(text)).catch(() => undefined);
}
