import * as vscode from "vscode";
import { BoardProvider, sessionLabel } from "./board";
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

  context.subscriptions.push(
    vscode.window.registerTreeDataProvider("dct.board", board),
    vscode.commands.registerCommand("dct.refresh", () => board.refresh()),
    vscode.commands.registerCommand("dct.open", (id: unknown) => {
      if (typeof id !== "number") return;
      const s = board.session(id);
      SessionPanel.open(id, s !== undefined ? sessionLabel(s) : `dct #${id}`);
    }),
    {
      dispose: () => {
        SessionPanel.closeAll();
        board.dispose();
        conn.close();
        panelConn.close();
      },
    },
  );
  board.start();
}

export function deactivate(): void {}
