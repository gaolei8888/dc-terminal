import * as vscode from "vscode";
import { t } from "./i18n";
import type { SessionInfo } from "./protocol";

/** `dct.open` 的参数：会话号只在拿到它的那个守护进程实例里有意义。 */
export interface OpenTarget {
  id: number;
  label: string;
  /** 会话号来自的那份 `List` 是在哪个开机编号上拿到的。 */
  instance: number | null;
  /** 会话的项目目录（`SessionInfo.dir`）：会话页点相对路径时用它解析。 */
  dir?: string;
}

export function sessionLabel(s: SessionInfo): string {
  return s.tag !== undefined && s.tag !== "" ? s.tag : s.profile;
}

/** 记住上一轮谁在 Asking；只报「新进入」的。离开后再进来会再报。 */
export class AskingNotifier {
  private asking = new Set<number>();

  update(list: SessionInfo[]): number[] {
    const now = new Set<number>();
    const fresh: number[] = [];
    for (const s of list) {
      if (s.state !== "Asking") continue;
      now.add(s.id);
      if (!this.asking.has(s.id)) fresh.push(s.id);
    }
    this.asking = now;
    return fresh;
  }

  reset(): void {
    this.asking = new Set();
  }
}

/**
 * 给每个新进入 Asking 的会话弹一条提示；点「打开」执行 `dct.open`，参数是 `OpenTarget`：
 * 会话号 + 这份列表来自的守护进程实例（提示可能几分钟后才被点，那时同号可能已是别的会话）。
 */
export function showAsking(list: SessionInfo[], ids: number[], instance: number | null): void {
  for (const id of ids) {
    const s = list.find((x) => x.id === id);
    if (s === undefined) continue;
    const open = t("open");
    const target: OpenTarget = { id, label: sessionLabel(s), instance, dir: s.dir };
    void Promise.resolve(vscode.window.showInformationMessage(t("asking", sessionLabel(s)), open)).then((picked) => {
      if (picked === open) void vscode.commands.executeCommand("dct.open", target);
    });
  }
}
