// 粘贴 / 复制 / 拖放：页面和主进程两边都要用的上限和判断。不碰 DOM、不碰 vscode，两边都能打包、能测。

/**
 * 一次粘贴的文字最多这么多（UTF-16 码元）。守护进程的 `Input` 不设上限（终端版也不设），
 * 这里只挡荒唐的大小：一整段写进 pty 时守护进程那边是同步写的，太大会卡住那个会话。
 * 1M 字远超任何正常的粘贴。
 */
export const MAX_PASTE_CHARS = 1024 * 1024;

/** 一张粘贴的图片最多这么多字节。 */
export const MAX_IMAGE_BYTES = 20 * 1024 * 1024;

/** 拖进来的 `text/uri-list` 最多这么长（几百个文件的路径也够）。 */
export const MAX_DROP_CHARS = 256 * 1024;

/** `DataTransferItem` 里判断要用的两项。 */
export interface PasteItem {
  kind: string;
  type: string;
}

/**
 * 一次粘贴该当图还是当字：有 `image/*` 文件就是图（从浏览器复制图片时剪贴板里同时有图和
 * 文字/HTML，以图为准）；否则当字。`index` 是那张图在 `items` 里的位置。
 */
export function pickPaste(items: readonly PasteItem[]): { kind: "image"; index: number } | { kind: "text" } {
  const index = items.findIndex((i) => i.kind === "file" && i.type.startsWith("image/"));
  return index >= 0 ? { kind: "image", index } : { kind: "text" };
}
