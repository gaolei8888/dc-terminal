import * as vscode from "vscode";
import type { OpenTarget } from "./asking";
import { BoardProvider, sessionLabel, type Node } from "./board";
import { newSession, openDiffFile, runAction, type CommandEnv } from "./commands";
import { DaemonConnection, defaultSocketPath } from "./daemon";
import { t } from "./i18n";
import { SessionPanel } from "./sessionPanel";

export function activate(context: vscode.ExtensionContext): void {
  // 两条连接互不排队：看板一条（每秒 List），所有会话页共用一条（每页 ~60ms Screen）。
  const conn = new DaemonConnection(defaultSocketPath());
  const board = new BoardProvider(conn);
  const panelConn = new DaemonConnection(defaultSocketPath());

  // 守护进程重启过：会话页已在监听器里同步关掉；这里是下一拍的后续。
  SessionPanel.setup(context.extensionUri, (closed) => {
    board.refresh();
    if (closed > 0) void vscode.window.showInformationMessage(t("daemonRestarted"));
  });
  SessionPanel.useConnection(panelConn);
  // 看板那条连接先发现重启时，同样关掉所有会话页。
  const boardRestarts = SessionPanel.watchRestarts(conn);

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
    vscode.commands.registerCommand("dct.newSession", () => newSession(env)),
    vscode.commands.registerCommand("dct.stop", (arg: unknown) => runAction(env, "Stop", arg)),
    vscode.commands.registerCommand("dct.kill", (arg: unknown) => runAction(env, "Kill", arg)),
    vscode.commands.registerCommand("dct.undo", (arg: unknown) => runAction(env, "Undo", arg)),
    vscode.commands.registerCommand("dct.diff", (arg: unknown) => runAction(env, "Diff", arg)),
    vscode.commands.registerCommand("dct.openDiffFile", (arg: unknown) => openDiffFile(arg)),
    {
      dispose: () => {
        boardRestarts.dispose();
        SessionPanel.closeAll();
        board.dispose();
        conn.close();
        panelConn.close();
      },
    },
  );
  board.start();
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
