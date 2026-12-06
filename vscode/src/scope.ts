import type { SessionInfo } from "./protocol";

// 看板只看「当前项目」还是全部：纯函数，不碰 vscode，方便测。

/** `project`：只看项目目录在当前打开的工作区文件夹里的会话；`all`：本机全部。 */
export type BoardScope = "project" | "all";

export function readScope(v: unknown): BoardScope {
  return v === "all" ? "all" : "project";
}

const trim = (p: string): string => (p.length > 1 ? p.replace(/[\\/]+$/, "") : p);

/**
 * 会话的项目目录是否在某个工作区文件夹里（相同，或在它下面）。
 * ⛔ 只认这一个方向：工作区是 `dc/dc-terminal` 时，开在上一层 `dc` 的会话不算——
 * 否则每个子项目窗口都会看到上层目录的会话。
 */
export function inFolders(dir: string, folders: readonly string[]): boolean {
  const d = trim(dir);
  return folders.some((f) => {
    const root = trim(f);
    return d === root || d.startsWith(root + "/") || d.startsWith(root + "\\");
  });
}

/** 没打开文件夹（空窗口）时按 `all` 处理：不然看板永远是空的。 */
export function filterByScope(list: SessionInfo[], scope: BoardScope, folders: readonly string[]): SessionInfo[] {
  if (scope === "all" || folders.length === 0) return list;
  return list.filter((s) => inFolders(s.dir, folders));
}

/** 状态栏要显示的：在等你回答的会话（按会话号排）。⛔ 不按范围过滤：别的项目在等你也要看得见。 */
export function askingSessions(list: SessionInfo[]): SessionInfo[] {
  return list.filter((s) => s.state === "Asking").sort((a, b) => a.id - b.id);
}
