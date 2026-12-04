// 页面点路径 → 主进程：把页面给的路径文字解析成本机绝对路径。页面发来的一切都不可信。
import * as os from "node:os";
import * as path from "node:path";

export const MAX_LINK_PATH_CHARS = 4096;
export const MAX_LINK_NUMBER = 10_000_000;

const IMAGE_EXTENSIONS = new Set([".png", ".jpg", ".jpeg", ".gif", ".webp", ".svg", ".bmp", ".ico"]);

export function isImagePath(file: string): boolean {
  return IMAGE_EXTENSIONS.has(path.extname(file).toLowerCase());
}

/**
 * 绝对路径原样（规范化）；`~/…` 换成家目录；其余当相对路径，按会话目录 `dir` 解析。
 * `dir` 不是绝对路径（或没有）时相对路径解析不了。`~user/…` 不认。认不出返回 `undefined`。
 */
export function resolveLinkPath(raw: unknown, dir: string | undefined, home: string = os.homedir()): string | undefined {
  if (typeof raw !== "string" || raw === "" || raw.length > MAX_LINK_PATH_CHARS || raw.includes("\0")) return undefined;
  if (raw === "~" || raw.startsWith("~/")) return path.join(home, raw.slice(1));
  if (raw.startsWith("~")) return undefined;
  if (path.isAbsolute(raw)) return path.normalize(raw);
  if (dir === undefined || !path.isAbsolute(dir)) return undefined;
  return path.resolve(dir, raw);
}
