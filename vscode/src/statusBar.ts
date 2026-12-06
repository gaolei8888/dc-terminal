import * as vscode from "vscode";
import { sessionLabel, type OpenTarget } from "./asking";
import { t } from "./i18n";
import type { SessionInfo } from "./protocol";
import { askingSessions } from "./scope";

/**
 * 状态栏左下角「? 2 个在等你」：有会话在等你回答时才出现，点它打开那个会话
 * （不止一个就先让你挑）。数据由看板每次 `List` 之后喂进来，自己不连守护进程。
 */
export class AskingStatusBar {
  private readonly item: vscode.StatusBarItem;
  private asking: SessionInfo[] = [];
  private instance: number | null = null;

  constructor() {
    this.item = vscode.window.createStatusBarItem("dct.asking", vscode.StatusBarAlignment.Left, 100);
    this.item.name = "dct";
    this.item.command = "dct.openAsking";
  }

  /** 看板拿到新列表（或清空）时调。 */
  update(list: SessionInfo[], instance: number | null): void {
    this.asking = askingSessions(list);
    this.instance = instance;
    if (this.asking.length === 0) {
      this.item.hide();
      return;
    }
    this.item.text = `$(question) ${t("askingCount", String(this.asking.length))}`;
    this.item.tooltip = this.asking.map((s) => t("asking", sessionLabel(s))).join("\n");
    this.item.show();
  }

  /** `dct.openAsking`：一个就直接开，多个先挑。 */
  async open(): Promise<void> {
    const instance = this.instance;
    const list = [...this.asking];
    if (list.length === 0) return;
    let pick: SessionInfo | undefined = list[0];
    if (list.length > 1) {
      const items = list.map((s) => ({ label: sessionLabel(s), description: s.dir, session: s }));
      const picked = await vscode.window.showQuickPick(items, { placeHolder: t("pickAsking") });
      pick = picked?.session;
    }
    if (pick === undefined) return;
    const target: OpenTarget = { id: pick.id, label: sessionLabel(pick), instance, dir: pick.dir };
    await vscode.commands.executeCommand("dct.open", target);
  }

  dispose(): void {
    this.item.dispose();
  }
}
