// 滚轮的像素 → 「格」。终端版每一格滚 3 行（`src/ui/attach.rs` 的 `WHEEL_ROWS`），
// 这里按同样的比例攒像素：攒够 3 行高才算一格，余数留到下一次，方向一反就清零。
// 触控板一次手势会来几十个小 delta，不攒就会每个 delta 都打一次请求。
// 不依赖 DOM，方便单测。

export const WHEEL_ROWS = 3;

export class WheelAccumulator {
  private acc = 0;

  /**
   * @param deltaY WheelEvent.deltaY（正 = 向下）
   * @param deltaMode 0 像素、1 行、2 页
   * @param rowPx 一行多高（像素）
   * @param pageRows 一页多少行
   * @returns 带符号的格数：负 = 向上滚，正 = 向下滚
   */
  push(deltaY: number, deltaMode: number, rowPx: number, pageRows: number): number {
    const row = rowPx > 0 ? rowPx : 16;
    const px = deltaMode === 1 ? deltaY * row : deltaMode === 2 ? deltaY * row * pageRows : deltaY;
    if (px === 0) return 0;
    if (Math.sign(px) !== Math.sign(this.acc)) this.acc = 0;
    this.acc += px;
    const step = row * WHEEL_ROWS;
    // `+ 0` 把 -0 变成 0。
    const notches = Math.trunc(this.acc / step) + 0;
    this.acc -= notches * step;
    return notches;
  }
}
