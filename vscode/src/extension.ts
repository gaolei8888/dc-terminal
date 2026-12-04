import * as vscode from "vscode";
import { BoardProvider } from "./board";
import { DaemonConnection, defaultSocketPath } from "./daemon";

export function activate(context: vscode.ExtensionContext): void {
  // 看板自己一条连接。`dct.open` 由 Task 5 注册；这里只在树节点上引用它的命令 id。
  const conn = new DaemonConnection(defaultSocketPath());
  const board = new BoardProvider(conn);
  context.subscriptions.push(
    vscode.window.registerTreeDataProvider("dct.board", board),
    vscode.commands.registerCommand("dct.refresh", () => board.refresh()),
    { dispose: () => { board.dispose(); conn.close(); } },
  );
  board.start();
}

export function deactivate(): void {}
