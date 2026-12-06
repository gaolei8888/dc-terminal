// 会话开在 VS Code 底部的终端里：每个会话一个终端标签，里面跑 `dct attach <会话号>`。
//
// 画面、按键、F2–F6 全归 dct 自己（跟在终端里用 dct 一模一样），插件只管开、找、记。
// ⛔ 会话号只在拿到它的那个守护进程实例里有意义：按 (实例, 会话号) 记标签；
//    要开的那一行来自的实例和看板此刻的不一样，就不开（刷新看板，让人再点一次）。
//    守护进程换了之后旧标签里的 `dct attach` 会自己退出（见 `ui::attach_only_left`）。

import * as vscode from "vscode";
import type { OpenTarget } from "./asking";
import { t } from "./i18n";

/** 当前激活的终端是不是一个 dct 会话：F 键绑定靠它（见 package.json 的 keybindings）。 */
export const ACTIVE_CONTEXT = "dct.sessionTerminalActive";

const key = (instance: number | null, id: number): string => `${String(instance)}:${id}`;

export interface TerminalEnv {
  /** 找 dct 可执行文件；找不到 = undefined。 */
  dctPath(): string | undefined;
  /** 看板此刻那条连接认定的守护进程实例。 */
  currentInstance(): number | null | undefined;
  /** 行过时了：刷新看板。 */
  refresh(): void;
  /** 找不到 dct：去设置。 */
  openSettings(): void;
}

export class SessionTerminals {
  private readonly terminals = new Map<string, vscode.Terminal>();
  private readonly subscriptions: { dispose(): void }[] = [];

  constructor(private readonly env: TerminalEnv) {
    this.subscriptions.push(
      vscode.window.onDidCloseTerminal((closed) => {
        for (const [k, term] of this.terminals) if (term === closed) this.terminals.delete(k);
        this.syncContext();
      }),
      vscode.window.onDidChangeActiveTerminal(() => this.syncContext()),
    );
  }

  /** 已开就切过去；没开就新开一个。返回 false = 没开成（行过时，或找不到 dct）。 */
  open(target: OpenTarget): boolean {
    const k = key(target.instance, target.id);
    const existing = this.terminals.get(k);
    if (existing !== undefined && existing.exitStatus === undefined) {
      existing.show();
      return true;
    }
    if (target.instance !== this.env.currentInstance()) {
      this.env.refresh();
      return false;
    }
    const dct = this.env.dctPath();
    if (dct === undefined) {
      void Promise.resolve(vscode.window.showErrorMessage(t("dctNotFound"))).then(() => undefined);
      this.env.openSettings();
      return false;
    }
    const term = vscode.window.createTerminal({
      name: `${target.label} #${target.id}`,
      // shellPath 直接执行、不经 shell：路径含空格也不用引号。
      shellPath: dct,
      shellArgs: ["attach", String(target.id)],
      cwd: target.dir,
      iconPath: new vscode.ThemeIcon("hubot"),
      location: vscode.TerminalLocation.Panel,
      // 会话由守护进程养着，VS Code 重开窗口时不要自己去「恢复」这个进程。
      isTransient: true,
    });
    this.terminals.set(k, term);
    term.show();
    this.syncContext();
    return true;
  }

  /** 这个终端是不是我们开的会话标签。 */
  owns(term: vscode.Terminal | undefined): boolean {
    if (term === undefined) return false;
    for (const t of this.terminals.values()) if (t === term) return true;
    return false;
  }

  private syncContext(): void {
    void vscode.commands.executeCommand("setContext", ACTIVE_CONTEXT, this.owns(vscode.window.activeTerminal));
  }

  dispose(): void {
    for (const s of this.subscriptions) s.dispose();
    this.subscriptions.length = 0;
    // 标签留着：关掉 VS Code 窗口时它们本来就会跟着走；插件被停用时不替人关。
    this.terminals.clear();
  }
}
