// 「给会话留言」：选目标 → 写内容 → 发 `MeshSend`（同 `dct send`，直接走 socket）。
//
// ⛔ 本机目标的地址里是会话号，守护进程重启后会话号会重新分配。发之前让发送用的新连接
//    `expectInstance(选目标时那份 List 的实例)`：实例变了，握手就拒绝这次请求，绝不发进别的会话。
// ⛔ `MeshPeers` / `MeshSend` 会打网络、要好几秒：都在一次性的新连接上发，不占看板那条连接。
import * as vscode from "vscode";
import type { CommandBoard } from "./commands";
import { rowIsCurrent, sessionRow } from "./commands";
import { DaemonError, InstanceChangedError, MismatchError, TimeoutError, type DaemonConnection } from "./daemon";
import { errorText, t } from "./i18n";
import { messageTargets, sendOutcomeText, type MessageTarget } from "./mesh";
import type { PeerView, Response, SendOutcome, SessionInfo } from "./protocol";

const PEERS_TIMEOUT_MS = 10_000;
/** 守护进程那头等回执最多 2×`SEND_ASK_TIMEOUT`；这里留足余量。 */
const SEND_TIMEOUT_MS = 30_000;

export interface MessageEnv {
  board: CommandBoard;
  createConnection(): DaemonConnection;
}

/** 选好的目标。`instance`：本机目标钉住的守护进程实例；远程目标为 `undefined`。 */
interface Chosen {
  address: string;
  instance: number | undefined;
  /** 远程同名会话不止一个时，要靠它拼 `电脑名/#编号`。 */
  machine: string;
}

export async function sendMessage(env: MessageEnv, arg?: unknown): Promise<void> {
  const conn = env.board.connection();
  let name: string;
  try {
    const resp = await conn.call("MeshStatus");
    const view = isVariant(resp, "Mesh") ? resp.Mesh : undefined;
    if (view === undefined || view.logged_in !== true) return warn(t("msgNotLoggedIn"));
    name = view.name;
  } catch (error) {
    return report(env, error);
  }

  const chosen = arg === undefined ? await pickTarget(env, name) : fromRow(env, arg, name);
  if (chosen === undefined) return;

  const text = await vscode.window.showInputBox({ prompt: t("msgWriteTo", chosen.address), ignoreFocusOut: true });
  if (text === undefined || text.trim() === "") return;

  const outcome = await deliver(env, chosen, text);
  if (outcome === undefined) return;
  if (typeof outcome === "object" && "NoSuchSession" in outcome && chosen.instance === undefined && outcome.NoSuchSession.length > 0) {
    const id = await pickCandidate(chosen.address, outcome.NoSuchSession);
    if (id === undefined) return;
    const again: Chosen = { address: `${chosen.machine}/#${id}`, instance: undefined, machine: chosen.machine };
    const second = await deliver(env, again, text);
    if (second !== undefined) show(second, again.address);
    return;
  }
  show(outcome, chosen.address);
}

/** 看板右键的那一行：行上的实例必须还是看板连接现在认定的那个。 */
function fromRow(env: MessageEnv, arg: unknown, name: string): Chosen | undefined {
  const row = sessionRow(arg);
  if (row === undefined) return undefined;
  if (!rowIsCurrent(row.instance, env.board.connection().currentInstance())) {
    warn(t("daemonRestartedRetry"));
    env.board.refresh();
    return undefined;
  }
  return { address: `${name}/#${row.id}`, instance: row.instance as number, machine: name };
}

async function pickTarget(env: MessageEnv, name: string): Promise<Chosen | undefined> {
  const conn = env.board.connection();
  let local: SessionInfo[] = [];
  let instance: number | null | undefined;
  try {
    const resp = await conn.call("List");
    // 回答刚到、同一个续延里：连接认定的实例就是答这份 List 的那个。
    instance = conn.currentInstance();
    if (isVariant(resp, "Sessions") && Array.isArray(resp.Sessions)) local = resp.Sessions;
  } catch (error) {
    report(env, error);
    return undefined;
  }

  let peers: PeerView[] = [];
  const peerConn = env.createConnection();
  try {
    const resp = await peerConn.call("MeshPeers", PEERS_TIMEOUT_MS);
    if (isVariant(resp, "MeshPeers") && Array.isArray(resp.MeshPeers)) peers = resp.MeshPeers;
  } catch {
    warn(t("msgPeersUnavailable"));
  } finally {
    peerConn.close();
  }

  const targets = messageTargets(local, name, peers);
  if (targets.length === 0) {
    info(t("msgNoTargets"));
    return undefined;
  }
  const items: (vscode.QuickPickItem & { target: MessageTarget })[] = targets.map((target) => ({
    label: target.label,
    description: target.description,
    target,
  }));
  const picked = await vscode.window.showQuickPick(items, { placeHolder: t("msgPickTarget") });
  if (picked === undefined) return undefined;
  const target = picked.target;
  if (!target.local) return { address: target.address, instance: undefined, machine: target.address.split("/")[0]! };
  if (typeof instance !== "number") {
    warn(t("daemonRestartedRetry"));
    env.board.refresh();
    return undefined;
  }
  return { address: target.address, instance, machine: name };
}

/** 候选形如 `#3 名字（项目）`；返回选中那个的会话号。 */
async function pickCandidate(address: string, candidates: string[]): Promise<number | undefined> {
  const items = candidates
    .map((label) => ({ label, id: /^#(\d+)/.exec(label)?.[1] }))
    .filter((x): x is { label: string; id: string } => x.id !== undefined);
  if (items.length === 0) return undefined;
  const picked = await vscode.window.showQuickPick(items, { placeHolder: t("msgPickCandidate", address) });
  return picked === undefined ? undefined : Number(picked.id);
}

async function deliver(env: MessageEnv, chosen: Chosen, text: string): Promise<SendOutcome | undefined> {
  const conn = env.createConnection();
  try {
    if (chosen.instance !== undefined) conn.expectInstance(chosen.instance);
    const resp = await vscode.window.withProgress(
      { location: vscode.ProgressLocation.Notification, title: t("msgSending", chosen.address) },
      () => conn.call({ MeshSend: { to: chosen.address, text, from_session: null } }, SEND_TIMEOUT_MS),
    );
    if (isVariant(resp, "MeshSent")) return resp.MeshSent;
    warn(`${t("genericError")} ${JSON.stringify(resp)}`);
    return undefined;
  } catch (error) {
    report(env, error);
    return undefined;
  } finally {
    conn.close();
  }
}

function show(outcome: SendOutcome, address: string): void {
  const r = sendOutcomeText(outcome, address);
  if (r.ok) info(r.text);
  else warn(r.text);
}

function isVariant<K extends string>(resp: Response, key: K): resp is Extract<Response, Record<K, unknown>> {
  return typeof resp === "object" && resp !== null && key in resp;
}

function report(env: MessageEnv, error: unknown): void {
  if (error instanceof InstanceChangedError) {
    warn(t("daemonRestartedRetry"));
    env.board.refresh();
    return;
  }
  if (error instanceof DaemonError) return warn(errorText(error.code));
  if (error instanceof MismatchError) return warn(t("versionMismatch"));
  if (error instanceof TimeoutError) return warn(t("daemonNoAnswer"));
  warn(t("daemonDown"));
}

function info(text: string): void {
  void Promise.resolve(vscode.window.showInformationMessage(text)).catch(() => undefined);
}

function warn(text: string): void {
  void Promise.resolve(vscode.window.showWarningMessage(text)).catch(() => undefined);
}
