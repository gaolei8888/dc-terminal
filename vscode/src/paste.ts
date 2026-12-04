// 粘贴图片 / 拖进文件：主进程这边的部分（存文件、路径怎么写进输入框）。
//
// 终端那根管子只过字节，图过不去：图存成文件，把**路径**当文字送进会话，agent 自己去读
// （同终端版 `src/ui/attach.rs::paste_image`）。
//
// ⛔ 只适用于本机会话：存下来的图、拖进来的文件都在这台电脑上。第一期看板只显示本机会话
//    （Task 4 已丢掉 `machine` 非空的行）。第二期加远程会话时，这里必须补上拒绝逻辑——
//    远程会话只能贴文字（对照终端版 `check_image_paste` / `RemotePasteTextOnly`），
//    不然送过去的是一条对方读不到的路径。

import { mkdir, writeFile } from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";

/**
 * 一条路径怎么写进 agent 的输入框：路径 + 一个空格；带空格就加双引号。
 * 同 `src/ui/attach.rs::path_as_input`。
 */
export function pathAsInput(p: string): string {
  return p.includes(" ") ? `"${p}" ` : `${p} `;
}

/** 进程内递增；文件名 `vscode-<pid>-<n>.png`（终端版是 `paste-<pid>-<n>.png`，同目录不撞名）。 */
let counter = 0;

/**
 * 把贴进来的图存成文件，返回绝对路径。目录不在就建（0700）；文件 0600——截图可能是私密的。
 * 同名文件已经在（上次同 pid 的进程留下的）就跳到下一个号，绝不覆盖。
 */
export async function savePastedImage(bytes: Uint8Array, dir = path.join(os.tmpdir(), "dct-pastes")): Promise<string> {
  const abs = path.resolve(dir);
  await mkdir(abs, { recursive: true, mode: 0o700 });
  for (;;) {
    const file = path.join(abs, `vscode-${process.pid}-${counter++}.png`);
    try {
      // "wx"：已存在就失败，不覆盖；mode 只在新建时生效，所以必然是 0600（再受 umask 收紧）。
      await writeFile(file, bytes, { mode: 0o600, flag: "wx" });
      return file;
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "EEXIST") throw error;
    }
  }
}

/**
 * 页面发来的图片字节：只认 `Uint8Array` / `ArrayBuffer`（webview 的 postMessage 原样传这两种）。
 * 别的形状（数组、字符串、对象）一律不认。
 */
export function toBytes(v: unknown): Uint8Array | undefined {
  if (v instanceof Uint8Array) return v;
  if (v instanceof ArrayBuffer) return new Uint8Array(v);
  return undefined;
}

/**
 * `text/uri-list`（RFC 2483：一行一个 URI，`#` 开头是注释，CRLF 或 LF）→ 本机路径，按原顺序。
 * `toPath` 把一个 URI 变成本机路径；不是本机文件就返回 `undefined`，抛错也当认不出，跳过。
 */
export function dropPaths(uriList: string, toPath: (uri: string) => string | undefined): string[] {
  const out: string[] = [];
  for (const raw of uriList.split(/\r?\n/)) {
    const line = raw.trim();
    if (line === "" || line.startsWith("#")) continue;
    let p: string | undefined;
    try {
      p = toPath(line);
    } catch {
      p = undefined;
    }
    if (p) out.push(p);
  }
  return out;
}

/**
 * 拖进来的路径能不能原样写进输入框。带控制字符（`\r`/`\n` 会提前把 agent 的输入提交掉，
 * 后面半截变成一句新的话）或双引号（`pathAsInput` 的引号包不住）的一律不收。
 */
export function isSafeDropPath(p: string): boolean {
  return !/[\x00-\x1f\x7f"]/.test(p);
}
