import * as vscode from "vscode";
import { sessionLabel, type OpenTarget } from "./asking";
import { t } from "./i18n";
import type { SessionInfo } from "./protocol";
import { askingSessions } from "./scope";

/**
 * 打开 dct 看板：VS Code 给每个视图自动注册的 `<视图 id>.focus`，它会先把所在的侧栏打开。
 * ⛔ 不是 `workbench.view.extension.dct`——那是容器的 id，放在右侧边栏时没有同名命令，点了没反应。
 */
export const SHOW_BOARD_COMMAND = "dct.board.focus";

/**
 * 状态栏左下角常驻的 dct 入口。右侧边栏没有那一竖排图标，侧栏关着时这里是唯一点得到的地方。
 * 平时写「dct」，点它打开看板；有会话在等你回答时变成「? 2 个在等你」，点它打开那个会话
 * （不止一个就先让你挑）。数据由看板每次 `List` 之后喂进来，自己不连守护进程。
 */
export class AskingStatusBar {
  private readonly item: vscode.StatusBarItem;
  private asking: SessionInfo[] = [];
  private instance: number | null = null;

  constructor() {
    // 优先级给得高：左段从高到低排，窗口窄时排在后面的会被挤掉。紧跟远程指示器（`><`），
    // 排在 Git 分支名这些前面——它是侧栏关着时唯一的入口，不能先被挤没。
    this.item = vscode.window.createStatusBarItem("dct.asking", vscode.StatusBarAlignment.Left, 10_000);
    this.item.name = "dct";
    this.item.command = "dct.openAsking";
    this.update([], null);
  }

  /** 看板拿到新列表（或清空）时调。 */
  update(list: SessionInfo[], instance: number | null): void {
    this.asking = askingSessions(list);
    this.instance = instance;
    if (this.asking.length === 0) {
      this.item.text = "$(terminal) dct";
      this.item.tooltip = t("showBoard");
    } else {
      this.item.text = `$(question) ${t("askingCount", String(this.asking.length))}`;
      this.item.tooltip = this.asking.map((s) => t("asking", sessionLabel(s))).join("\n");
    }
    this.item.show();
  }

  /** `dct.openAsking`：没人在等就打开看板；一个就直接开，多个先挑。 */
  async open(): Promise<void> {
    const instance = this.instance;
    const list = [...this.asking];
    if (list.length === 0) {
      await vscode.commands.executeCommand(SHOW_BOARD_COMMAND);
      return;
    }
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
