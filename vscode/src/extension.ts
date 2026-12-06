import { existsSync } from "node:fs";
import * as os from "node:os";
import * as vscode from "vscode";
import type { OpenTarget } from "./asking";
import { BoardProvider, sessionLabel, type Node } from "./board";
import { newSession, openDiffFile, runAction, type CommandEnv } from "./commands";
import { DaemonConnection, defaultSocketPath } from "./daemon";
import { t } from "./i18n";
import { ConnectionManager, Lifecycle, modalConfirm, probeFresh, readDctSetting, resolveDctPath, terminalLauncher } from "./lifecycle";
import { sendMessage } from "./message";
import { SessionPanel } from "./sessionPanel";
import { TOOL_IDS, runTool } from "./tools";
import { approveDraft, registerDcvProvider } from "./dcvApprove";
import { readScope, type BoardScope } from "./scope";
import { AskingStatusBar } from "./statusBar";

const COMMAND_IDS = [
  "dct.refresh", "dct.open", "dct.newSession", "dct.stop", "dct.kill", "dct.undo", "dct.diff",
  "dct.openDiffFile", "dct.startDaemon", "dct.restartDaemon", "dct.openSettings", "dct.message",
  ...TOOL_IDS.map((id) => `dct.tool.${id}`),
  "dct.tool.dcvApprove",
  "dct.showAllProjects", "dct.showCurrentProject", "dct.openAsking",
];

function currentScope(): BoardScope {
  return readScope(vscode.workspace.getConfiguration("dct").get("boardScope"));
}

function workspaceFolders(): string[] {
  return (vscode.workspace.workspaceFolders ?? []).filter((f) => f.uri.scheme === "file").map((f) => f.uri.fsPath);
}

/** 范围存在用户设置里（所有窗口一起变）；`dct.boardScope` 上下文键决定标题栏显示哪个按钮。 */
async function setScope(scope: BoardScope): Promise<void> {
  await vscode.workspace.getConfiguration("dct").update("boardScope", scope, vscode.ConfigurationTarget.Global);
}

/** Windows：只显示一行说明，不建任何连接。 */
function activateUnsupported(context: vscode.ExtensionContext): void {
  const provider: vscode.TreeDataProvider<string> = {
    getChildren: (el) => (el === undefined ? [t("windowsUnsupported")] : []),
    getTreeItem: (el) => new vscode.TreeItem(el, vscode.TreeItemCollapsibleState.None),
  };
  context.subscriptions.push(vscode.window.registerTreeDataProvider("dct.board", provider));
  for (const id of COMMAND_IDS) {
    context.subscriptions.push(
      vscode.commands.registerCommand(id, () => void vscode.window.showInformationMessage(t("windowsUnsupported"))),
    );
  }
}

function currentDctPath(): string | undefined {
  const setting = readDctSetting(vscode.workspace.getConfiguration("dct"));
  return resolveDctPath(setting, existsSync, os.homedir(), process.env["PATH"] ?? "");
}

export function activate(context: vscode.ExtensionContext): void {
  if (process.platform === "win32") {
    activateUnsupported(context);
    return;
  }
  // 两条连接互不排队：看板一条（每秒 List），所有会话页共用一条（每页 ~60ms Screen）。
  // 换连接（起守护进程 / 重启之后）统一走 manager：先关会话页，再换新连接，最后关旧的。
  const socket = defaultSocketPath();
  const create = (): DaemonConnection => new DaemonConnection(socket);
  const manager = new ConnectionManager<DaemonConnection>({
    create,
    panels: {
      closeAll: () => SessionPanel.closeAll(),
      useConnection: (c) => SessionPanel.useConnection(c),
      watchRestarts: (c) => SessionPanel.watchRestarts(c),
    },
  });
  const statusBar = new AskingStatusBar();
  const board = new BoardProvider(manager.board, {
    scope: () => ({ scope: currentScope(), folders: workspaceFolders() }),
    onSessions: (list, instance) => statusBar.update(list, instance),
    hasDct: () => currentDctPath() !== undefined,
    // 版本对不上时用新连接探；好了就换连接（经 lifecycle，顺带停掉它自己的重启轮询）。
    probe: () => probeFresh(create),
    onRecovered: () => lifecycle.recovered(),
  });
  const lifecycle = new Lifecycle({
    dctPath: currentDctPath,
    socket,
    rebuild: () => manager.rebuild(),
    confirm: modalConfirm,
    openTerminal: terminalLauncher,
    openSettings: () => void vscode.commands.executeCommand("workbench.action.openSettings", "dct.path"),
    showError: (m) => void vscode.window.showErrorMessage(m),
    probe: () => probeFresh(create),
  });

  // 守护进程重启过：会话页已在监听器里同步关掉；这里是下一拍的后续。
  SessionPanel.setup(context.extensionUri, (closed) => {
    board.refresh();
    if (closed > 0) void vscode.window.showInformationMessage(t("daemonRestarted"));
  });
  // 会话页共用连接 + 看板那条连接先发现重启时同样关掉所有会话页：manager 管。
  manager.attach(board);

  // 会话命令走看板那条连接：行上的实例来自它的 List，比对和发送都在同一条连接上。
  const env: CommandEnv = {
    board,
    openSession: (target) => {
      if (SessionPanel.open(target) === undefined) board.refresh();
    },
  };

  context.subscriptions.push(
    vscode.window.registerTreeDataProvider("dct.board", board),
    vscode.commands.registerCommand("dct.refresh", () => board.refresh()),
    vscode.commands.registerCommand("dct.open", (arg: unknown) => {
      // 点树行 / 提示 → OpenTarget；行内按钮 → 树节点本身。只有会话号、不知道实例的一概不开。
      const target = toOpenTarget(arg);
      if (target === undefined) return;
      if (SessionPanel.open(target) === undefined) board.refresh();
    }),
    vscode.commands.registerCommand("dct.startDaemon", () =>
      lifecycle.start().catch((e: unknown) => void vscode.window.showErrorMessage(t("startFailed", String(e)))),
    ),
    vscode.commands.registerCommand("dct.restartDaemon", () => lifecycle.restart()),
    vscode.commands.registerCommand("dct.openSettings", () =>
      vscode.commands.executeCommand("workbench.action.openSettings", "dct.path"),
    ),
    vscode.commands.registerCommand("dct.newSession", () => newSession(env)),
    vscode.commands.registerCommand("dct.stop", (arg: unknown) => runAction(env, "Stop", arg)),
    vscode.commands.registerCommand("dct.kill", (arg: unknown) => runAction(env, "Kill", arg)),
    vscode.commands.registerCommand("dct.undo", (arg: unknown) => runAction(env, "Undo", arg)),
    vscode.commands.registerCommand("dct.diff", (arg: unknown) => runAction(env, "Diff", arg)),
    vscode.commands.registerCommand("dct.openDiffFile", (arg: unknown) => openDiffFile(arg)),
    // 留言：MeshPeers / MeshSend 走一次性的新连接（会打网络），不占看板那条。
    vscode.commands.registerCommand("dct.message", (arg: unknown) => sendMessage({ board, createConnection: create }, arg)),
    // dco / dcv / dct 命令：每条在新开的集成终端里跑。
    ...TOOL_IDS.map((id) => vscode.commands.registerCommand(`dct.tool.${id}`, () => runTool(id))),
    // 批准 dcv 草稿：先在只读标签里看正文，确认后带 --sha 跑。
    registerDcvProvider(),
    vscode.commands.registerCommand("dct.tool.dcvApprove", () => approveDraft()),
    vscode.commands.registerCommand("dct.showAllProjects", () => setScope("all")),
    vscode.commands.registerCommand("dct.showCurrentProject", () => setScope("project")),
    vscode.commands.registerCommand("dct.openAsking", () => statusBar.open()),
    vscode.workspace.onDidChangeConfiguration((e) => {
      if (!e.affectsConfiguration("dct.boardScope")) return;
      syncScopeContext();
      board.redraw();
    }),
    vscode.workspace.onDidChangeWorkspaceFolders(() => board.redraw()),
    statusBar,
    {
      dispose: () => {
        lifecycle.dispose();
        SessionPanel.closeAll();
        board.dispose();
        manager.dispose();
      },
    },
  );
  syncScopeContext();
  board.start();
}

function syncScopeContext(): void {
  void vscode.commands.executeCommand("setContext", "dct.boardScope", currentScope());
}

function toOpenTarget(arg: unknown): OpenTarget | undefined {
  if (typeof arg !== "object" || arg === null) return undefined;
  const node = arg as Partial<Node>;
  if (node.kind === "session" && node.session !== undefined && node.instance !== undefined) {
    return { id: node.session.id, label: sessionLabel(node.session), instance: node.instance, dir: node.session.dir };
  }
  const t = arg as Partial<OpenTarget>;
  if (typeof t.id === "number" && typeof t.label === "string" && (typeof t.instance === "number" || t.instance === null)) {
    return { id: t.id, label: t.label, instance: t.instance, dir: typeof t.dir === "string" ? t.dir : undefined };
  }
  return undefined;
}

export function deactivate(): void {}
