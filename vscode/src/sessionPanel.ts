// 会话页：每个会话一个 WebviewPanel，里面一个 xterm.js（页面代码在 src/webview/main.ts）。
//
// ⛔ 所有会话页共用一条「快」连接（看板另有一条）。守护进程实例变了（重启过）：
//    监听器里**同步**停掉每个轮询器、关掉每个页面，之后任何一条带旧会话号的
//    `Screen`/`Input` 都不能再发；后续动作（提示、看板刷新）放到下一拍——
//    监听器里同步发的请求会被连接的队列冲掉。
// ⛔ 会话号只在拿到它的那个守护进程实例里有意义（守护进程每次开机会话号从 1 重新数）。
//    每个页面绑定看板那份 `List` 的实例；共用连接的基准实例必须和它一致，否则不开。
//    看板那条连接先发现重启时也要关掉所有页面（`watchRestarts`）。
// ⛔ 字节只来自 xterm `onData`，原样走 `Input`；这里没有按键翻译表。
// ⛔ 粘贴 / 拖放送进会话的字同样只走本页的 `send()`（带实例检查），不直接碰连接。

import { randomBytes } from "node:crypto";
import { stat } from "node:fs/promises";
import * as vscode from "vscode";
import type { OpenTarget } from "./asking";
import { DaemonError } from "./daemon";
import { MAX_LINK_NUMBER, MAX_LINK_PATH_CHARS, isImagePath, resolveLinkPath } from "./openPath";
import { t } from "./i18n";
import { dropPaths, isSafeDropPath, pathAsInput, savePastedImage, toBytes } from "./paste";
import type { MouseForward, Request, Response, ScreenResp, ScrollBy, ScrollState } from "./protocol";
import { screenToAnsi } from "./webview/ansi";
import { MAX_DROP_CHARS, MAX_IMAGE_BYTES, MAX_PASTE_CHARS } from "./webview/clipboard";
import type { ToHost, ToWebview } from "./webview/messages";
import { WHEEL_ROWS } from "./webview/wheel";

/** 会话页用到的连接能力（`DaemonConnection` 满足它；测试里换假的）。 */
export interface RestartSource {
  readonly onInstanceChanged: { event(listener: () => void): { dispose(): void } };
}

export interface PanelConnection extends RestartSource {
  call(req: Request): Promise<Response>;
  currentInstance(): number | null | undefined;
  expectInstance(id: number | null): void;
}

export type { OpenTarget };

/** 守护进程说这个会话已经没了：`SessionEnded` / `NoSuchSession`（带不带内容都算）。 */
export function isSessionGone(error: unknown): boolean {
  if (!(error instanceof DaemonError)) return false;
  const code = error.code;
  if (typeof code === "string") return code === "SessionEnded" || code === "NoSuchSession";
  return typeof code === "object" && code !== null && ("SessionEnded" in code || "NoSuchSession" in code);
}

/**
 * 轮询一个会话的屏幕。上一次没回来不发下一次；间隔从上一次回来时算起。
 * `stop` 之后不再发，也不画迟到的回答。会话结束（`Stopped` 或拒绝原因是
 * 会话没了）→ 停下、调 `onEnded`，之后 `start` 也不再起来。其余错误照常下一拍重试
 * （连接断了时 `DaemonConnection` 自己退避，这里不另加）。
 */
export class ScreenPoller {
  private running = false;
  private ended = false;
  private inFlight = false;
  private timer: ReturnType<typeof setTimeout> | undefined;

  constructor(
    private readonly fetch: () => Promise<ScreenResp>,
    private readonly draw: (s: ScreenResp) => void,
    private readonly intervalMs = 60,
    private readonly onEnded: () => void = () => undefined,
  ) {}

  get isEnded(): boolean {
    return this.ended;
  }

  start(): void {
    if (this.running || this.ended) return;
    this.running = true;
    // 还有一次在路上：等它回来再排下一次（见 tick 末尾），不叠着发。
    if (!this.inFlight) this.schedule(0);
  }

  stop(): void {
    this.running = false;
    if (this.timer !== undefined) clearTimeout(this.timer);
    this.timer = undefined;
  }

  private schedule(ms: number): void {
    if (this.timer !== undefined) return;
    this.timer = setTimeout(() => {
      this.timer = undefined;
      void this.tick();
    }, ms);
  }

  private end(): void {
    if (this.ended) return;
    this.ended = true;
    this.stop();
    this.onEnded();
  }

  private async tick(): Promise<void> {
    if (!this.running || this.inFlight || this.ended) return;
    this.inFlight = true;
    let gone = false;
    try {
      const s = await this.fetch();
      if (this.running && !this.ended) this.draw(s);
      gone = s.state === "Stopped";
    } catch (error) {
      gone = isSessionGone(error);
    } finally {
      this.inFlight = false;
    }
    if (gone) this.end();
    else if (this.running && !this.ended) this.schedule(this.intervalMs);
  }
}

export interface WheelInput {
  up: boolean;
  col: number;
  row: number;
  shift: boolean;
  alt: boolean;
  ctrl: boolean;
}

/**
 * 滚轮一格该发什么，照搬终端版 `src/ui/attach.rs::wheel_action`：
 * agent 订阅了鼠标 → `Mouse`（转给 agent）；否则有历史 → `Scroll` 滚 dct 自己的历史 3 行；
 * 否则什么都不发。`col`/`row` 是 0 起算的 agent 画面坐标（终端版 `handle_mouse` 用
 * crossterm 的 0 起算坐标减内容区原点；守护进程 `encode_mouse` 编码时自己加 1）。
 */
export function wheelRequest(id: number, scroll: ScrollState | undefined, w: WheelInput): Request | undefined {
  if (scroll?.agent_owns) {
    const event: MouseForward = {
      col: w.col,
      row: w.row,
      kind: w.up ? "WheelUp" : "WheelDown",
      shift: w.shift,
      alt: w.alt,
      ctrl: w.ctrl,
    };
    return { Mouse: { id, event } };
  }
  if (scroll === undefined || !scroll.max) return undefined;
  return { Scroll: { id, by: { Rows: w.up ? WHEEL_ROWS : -WHEEL_ROWS } } };
}

/**
 * 看历史时页面顶上那一句（同终端版 `src/ui/attach.rs::scroll_hint` 的前两条）。没在看历史 → undefined。
 * 页面里回底部是点这一条（End 键在页面里归 agent），所以措辞说「点这里」。
 */
export function scrollHint(scroll: ScrollState | undefined): string | undefined {
  const offset = scroll?.offset ?? 0;
  if (offset <= 0) return undefined;
  const fresh = scroll?.new_lines ?? 0;
  if (fresh > 0) return t("scrollNewBelow", String(fresh));
  return t("scrolledUp", String(offset));
}

/** CSP 的 nonce：128 位，来自系统的安全随机数（不是 Math.random）。 */
function nonce(): string {
  return randomBytes(16).toString("hex");
}

function escapeAttr(s: string): string {
  return s.replace(/&/g, "&amp;").replace(/"/g, "&quot;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
}

function fontSettings(): { family: string; size: number } {
  const editor = vscode.workspace.getConfiguration("editor");
  const terminal = vscode.workspace.getConfiguration("terminal.integrated");
  const family = editor.get<string>("fontFamily") || "monospace";
  const size = terminal.get<number>("fontSize") || editor.get<number>("fontSize") || 14;
  return { family, size };
}

/** `dct.openPathOn`：只认 `click`，其余（含没设、写错）一律 `cmdClick`。 */
function openPathOnSetting(): "cmdClick" | "click" {
  return vscode.workspace.getConfiguration("dct").get<string>("openPathOn") === "click" ? "click" : "cmdClick";
}

const isInt = (v: unknown): v is number => typeof v === "number" && Number.isInteger(v) && v >= 0;

/** 拖进来的 URI → 本机路径；不是 `file:` 的认不出（返回 undefined）。 */
function fileUriToPath(uri: string): string | undefined {
  const u = vscode.Uri.parse(uri, true);
  return u.scheme === "file" ? u.fsPath : undefined;
}

function warnTooBig(): void {
  void Promise.resolve(vscode.window.showWarningMessage(t("pasteTooBig"))).catch(() => undefined);
}

export class SessionPanel {
  private static readonly panels = new Map<number, SessionPanel>();
  private static extensionUri: vscode.Uri | undefined;
  private static onRestarted: (closed: number) => void = () => undefined;
  private static conn: PanelConnection | undefined;
  private static subscription: { dispose(): void } | undefined;
  private static followUpQueued = false;
  private static closedSinceFollowUp = 0;

  /** 激活时调一次：插件目录（找 dist/）和「守护进程重启过」之后下一拍要做的事。 */
  static setup(extensionUri: vscode.Uri, onRestarted: (closed: number) => void): void {
    SessionPanel.extensionUri = extensionUri;
    SessionPanel.onRestarted = onRestarted;
  }

  /**
   * 换会话页共用的连接（激活时一次；Task 9 重连时再调）。已开的页面属于旧连接，全部关掉。
   * 旧连接不归这里关。
   */
  static useConnection(conn: PanelConnection): void {
    SessionPanel.subscription?.dispose();
    SessionPanel.closeAll();
    SessionPanel.conn = conn;
    SessionPanel.subscription = SessionPanel.watchRestarts(conn);
  }

  /**
   * 别的连接（看板那条）发现守护进程重启过，也关掉所有页面。返回的订阅由调用方 dispose。
   * 共用连接自己的订阅由 `useConnection` 管。
   */
  static watchRestarts(source: RestartSource): { dispose(): void } {
    return source.onInstanceChanged.event(() => {
      // 同步：停轮询、关页面。之后的一切放到下一拍（多个来源同一拍触发只做一次）。
      SessionPanel.closedSinceFollowUp += SessionPanel.closeAll();
      if (SessionPanel.followUpQueued) return;
      SessionPanel.followUpQueued = true;
      setImmediate(() => {
        SessionPanel.followUpQueued = false;
        const closed = SessionPanel.closedSinceFollowUp;
        SessionPanel.closedSinceFollowUp = 0;
        SessionPanel.onRestarted(closed);
      });
    });
  }

  /** 关掉所有会话页，返回关了几个。幂等。 */
  static closeAll(): number {
    const all = [...SessionPanel.panels.values()];
    for (const p of all) p.dispose();
    return all.length;
  }

  /**
   * 同一个 id（同一实例）已开就把它拿到前面，不开第二个。
   *
   * 打不开（返回 `undefined`）：还开着的页面绑定的实例和 `target.instance` 不一致——
   * 两份里有一份是旧的，看不出是哪份。这时探一下共用连接（不带会话号的 `Hello`），
   * 守护进程真重启过的话它会发现、关掉旧页面；调用方刷新看板后用户再点一次即可。
   * 没有开着的页面时，直接把共用连接的基准设成 `target.instance`（见 `expectInstance`）。
   */
  static open(target: OpenTarget): SessionPanel | undefined {
    const conn = SessionPanel.conn;
    const extensionUri = SessionPanel.extensionUri;
    if (conn === undefined || extensionUri === undefined) throw new Error("SessionPanel used before setup");
    const existing = SessionPanel.panels.get(target.id);
    if (existing !== undefined && existing.instance === target.instance) {
      existing.panel.reveal();
      return existing;
    }
    if (SessionPanel.panels.size > 0 && conn.currentInstance() !== target.instance) {
      void conn.call("Hello").catch(() => undefined);
      return undefined;
    }
    conn.expectInstance(target.instance);
    const panel = new SessionPanel(target.id, target.instance, target.label, target.dir, conn, extensionUri);
    SessionPanel.panels.set(target.id, panel);
    return panel;
  }

  private readonly panel: vscode.WebviewPanel;
  private readonly poller: ScreenPoller;
  private readonly subscriptions: { dispose(): void }[] = [];
  private disposed = false;
  private ended = false;
  private size: { rows: number; cols: number } | undefined;
  private scroll: ScrollState | undefined;
  /** 最近一次发给页面的滚动提示（undefined = 没显示）。 */
  private lastHint: string | undefined;
  /** 最近一帧发给页面的 ANSI：一样就不再发；页面重新加载后清空、重发。 */
  private lastAnsi = "";

  private constructor(
    readonly id: number,
    /** 这个会话号来自的守护进程实例。 */
    readonly instance: number | null,
    label: string,
    /** 会话的项目目录：点相对路径时的基准。 */
    private readonly dir: string | undefined,
    private readonly conn: PanelConnection,
    extensionUri: vscode.Uri,
  ) {
    const dist = vscode.Uri.joinPath(extensionUri, "dist");
    this.panel = vscode.window.createWebviewPanel("dct.session", label, vscode.ViewColumn.Active, {
      enableScripts: true,
      retainContextWhenHidden: false,
      localResourceRoots: [dist],
    });
    this.panel.webview.html = this.html(dist);

    this.poller = new ScreenPoller(
      () => this.fetchScreen(),
      (s) => this.draw(s),
      60,
      () => this.markEnded(),
    );

    this.subscriptions.push(
      this.panel.webview.onDidReceiveMessage((m: unknown) => this.receive(m as ToHost)),
      this.panel.onDidChangeViewState((e) => {
        // 看不见就停；看得见时页面会重新加载并发 `ready`，在那里再开。
        if (!e.webviewPanel.visible) this.poller.stop();
      }),
      this.panel.onDidDispose(() => this.dispose()),
      vscode.workspace.onDidChangeConfiguration((e) => {
        if (e.affectsConfiguration("dct.openPathOn")) this.postConfig();
      }),
    );
  }

  private postConfig(): void {
    this.post({ type: "config", openPathOn: openPathOnSetting() });
  }

  dispose(): void {
    if (this.disposed) return;
    this.disposed = true;
    // 先停轮询（同步），再关页面。
    this.poller.stop();
    if (SessionPanel.panels.get(this.id) === this) SessionPanel.panels.delete(this.id);
    for (const s of this.subscriptions.splice(0)) s.dispose();
    this.panel.dispose();
  }

  private async fetchScreen(): Promise<ScreenResp> {
    const resp = await this.conn.call({ Screen: { id: this.id } });
    if (typeof resp === "object" && resp !== null && "Screen" in resp) return resp.Screen;
    throw new Error("dct: unexpected reply to Screen");
  }

  private draw(s: ScreenResp): void {
    if (this.disposed) return;
    this.setScroll(s.scroll);
    // xterm 的高度就是守护进程的行数；刚改过大小、新尺寸的屏幕还没回来时，
    // 多出来的行会被 CUP 夹到最后一行上互相覆盖——先截掉。
    const rows = this.size?.rows;
    const lines = rows !== undefined && s.lines.length > rows ? s.lines.slice(0, rows) : s.lines;
    // 还不知道页面行数（没收到 ready）：不补尾部清屏，免得擦掉最后一行。
    const ansi = screenToAnsi({ lines, cursor: s.cursor, cursor_hidden: s.cursor_hidden }, rows ?? lines.length);
    if (ansi === this.lastAnsi) return;
    this.lastAnsi = ansi;
    this.post({ type: "screen", ansi });
  }

  private setScroll(scroll: ScrollState | undefined): void {
    this.scroll = scroll;
    const hint = scrollHint(scroll);
    if (hint === this.lastHint) return;
    this.lastHint = hint;
    this.post(hint === undefined ? { type: "scroll" } : { type: "scroll", text: hint });
  }

  /** `Scroll` 要看回答：`Scrolled` 是滚完之后的状态，提示马上跟着变，不等下一帧。 */
  private sendScroll(by: ScrollBy): void {
    if (this.disposed || this.ended) return;
    if (this.conn.currentInstance() !== this.instance) return;
    void this.conn.call({ Scroll: { id: this.id, by } }).then(
      (resp) => {
        if (this.disposed) return;
        if (typeof resp === "object" && resp !== null && "Scrolled" in resp) this.setScroll(resp.Scrolled);
      },
      () => undefined,
    );
  }

  /** 送进会话的字。在看历史时先回到底部（同终端版：打字就回到最新的画面），只回一次。 */
  private sendInput(text: string): void {
    if (this.disposed || this.ended) return;
    if ((this.scroll?.offset ?? 0) > 0) {
      this.setScroll({ ...this.scroll, offset: 0, new_lines: 0 });
      this.sendScroll("Bottom");
    }
    this.send({ Input: { id: this.id, text } });
  }

  private markEnded(): void {
    this.ended = true;
    this.post({ type: "ended", text: t("sessionEnded") });
  }

  private post(m: ToWebview): void {
    if (this.disposed) return;
    void Promise.resolve(this.panel.webview.postMessage(m)).catch(() => undefined);
  }

  /** 发一条不需要回答内容的请求；失败（会话没了、连接断了）都不弹框，下一帧的 `Screen` 自会说明。 */
  private send(req: Request): void {
    if (this.disposed || this.ended) return;
    // 双保险：连接认定的实例一变，监听器已同步关掉本页；这里再挡一次。
    if (this.conn.currentInstance() !== this.instance) return;
    void this.conn.call(req).catch(() => undefined);
  }

  private resize(rows: number, cols: number, force: boolean): void {
    if (!force && this.size?.rows === rows && this.size.cols === cols) return;
    this.size = { rows, cols };
    this.send({ Resize: { id: this.id, rows, cols } });
  }

  private receive(m: ToHost): void {
    if (this.disposed || typeof m !== "object" || m === null) return;
    switch (m.type) {
      case "ready":
        if (!isInt(m.rows) || !isInt(m.cols) || m.rows === 0 || m.cols === 0) return;
        this.postConfig();
        // 页面是新加载的（retainContextWhenHidden: false）：上一帧和滚动提示得重发。
        this.lastAnsi = "";
        this.lastHint = undefined;
        // 别的界面可能改过守护进程那边的大小，这里总是重发一次。
        this.resize(m.rows, m.cols, true);
        if (this.ended) {
          this.post({ type: "ended", text: t("sessionEnded") });
          // 结束前最后一帧还要画出来。
          void this.fetchScreen().then((s) => this.draw(s), () => undefined);
        } else if (this.panel.visible) {
          // 之前那次加载迟到的 ready 可能在页面已隐藏后才到：看不见就不开轮询。
          this.poller.start();
        }
        return;
      case "resize":
        if (!isInt(m.rows) || !isInt(m.cols) || m.rows === 0 || m.cols === 0) return;
        this.resize(m.rows, m.cols, false);
        return;
      case "input":
        if (typeof m.data !== "string" || m.data === "") return;
        // 守护进程的「回车」是空的 `Input`（拍撤销快照、翻成干活中，再写 \r；终端版
        // `key_to_input` 把 Enter 翻成空串）。xterm 的 Enter 是单独一个 "\r"：只换这一种，
        // 别的字节原样送（这不是按键表，只是对齐守护进程的约定）。
        this.sendInput(m.data === "\r" ? "" : m.data);
        return;
      case "wheel": {
        if (!isInt(m.col) || !isInt(m.row)) return;
        const req = wheelRequest(this.id, this.scroll, {
          up: m.up === true,
          col: m.col,
          row: m.row,
          shift: m.shift === true,
          alt: m.alt === true,
          ctrl: m.ctrl === true,
        });
        if (req === undefined) return;
        if (typeof req === "object" && "Scroll" in req) this.sendScroll(req.Scroll.by);
        else this.send(req);
        return;
      }
      case "scrollBottom":
        this.sendScroll("Bottom");
        return;
      case "copy":
        // 会话结束后也能复制最后一屏。
        if (typeof m.text !== "string" || m.text === "") return;
        if (m.text.length > MAX_PASTE_CHARS) return warnTooBig();
        void Promise.resolve(vscode.env.clipboard.writeText(m.text)).catch(() => undefined);
        return;
      case "pasteText":
        if (typeof m.text !== "string" || m.text === "") return;
        if (m.text.length > MAX_PASTE_CHARS) return warnTooBig();
        // 整段一次 `Input`：不拆、换行原样（同终端版 `Event::Paste`）。
        this.sendInput(m.text);
        return;
      case "pasteImage":
        void this.pasteImage(m.bytes);
        return;
      case "pasteTooBig":
        warnTooBig();
        return;
      case "openPath": {
        // 页面发来的都不可信：只认字符串路径和合理的正整数行列。
        const posOk = (v: unknown): boolean =>
          v === undefined || (typeof v === "number" && Number.isInteger(v) && v >= 1 && v <= MAX_LINK_NUMBER);
        if (!posOk(m.line) || !posOk(m.col)) return;
        const file = resolveLinkPath(m.path, this.dir);
        if (file === undefined) {
          if (typeof m.path === "string" && m.path !== "" && m.path.length <= MAX_LINK_PATH_CHARS) this.notFound(m.path);
          return;
        }
        void this.openFile(file, m.path, m.line, m.col);
        return;
      }
      case "drop": {
        if (typeof m.uriList !== "string" || m.uriList.length > MAX_DROP_CHARS) return;
        // 拖进来的是已有的文件：不复制，直接送路径。
        const paths = dropPaths(m.uriList, fileUriToPath);
        const safe = paths.filter(isSafeDropPath);
        if (safe.length < paths.length) {
          void Promise.resolve(vscode.window.showWarningMessage(t("dropPathUnsafe"))).catch(() => undefined);
        }
        const text = safe.map(pathAsInput).join("");
        if (text !== "") this.sendInput(text);
        return;
      }
    }
  }

  private notFound(shown: string): void {
    void Promise.resolve(vscode.window.showWarningMessage(t("fileNotFound", shown))).catch(() => undefined);
  }

  /** 只打开真实存在的普通文件（目录不开）；只在编辑器里打开，绝不执行。 */
  private async openFile(file: string, shown: string, line: number | undefined, col: number | undefined): Promise<void> {
    let isFile = false;
    try {
      isFile = (await stat(file)).isFile();
    } catch {
      isFile = false;
    }
    if (!isFile) return this.notFound(shown);
    const uri = vscode.Uri.file(file);
    const args: unknown[] = [uri];
    if (line !== undefined && !isImagePath(file)) {
      const pos = new vscode.Position(line - 1, (col ?? 1) - 1);
      args.push({ selection: new vscode.Range(pos.line, pos.character, pos.line, pos.character) });
    }
    void Promise.resolve(vscode.commands.executeCommand("vscode.open", ...args)).catch(() => undefined);
  }

  private async pasteImage(raw: unknown): Promise<void> {
    const bytes = toBytes(raw);
    if (bytes === undefined || bytes.byteLength === 0) return;
    if (bytes.byteLength > MAX_IMAGE_BYTES) return warnTooBig();
    // 送不出去的就别存：会话结束了、页面关了、实例已经变了。
    if (this.disposed || this.ended || this.conn.currentInstance() !== this.instance) return;
    let file: string;
    try {
      file = await savePastedImage(bytes);
    } catch (error) {
      const why = error instanceof Error ? error.message : String(error);
      void Promise.resolve(vscode.window.showWarningMessage(t("pasteImageFailed", why))).catch(() => undefined);
      return;
    }
    // 存文件期间守护进程可能重启过：`send()` 会再查一次实例。
    this.sendInput(pathAsInput(file));
  }

  private html(dist: vscode.Uri): string {
    const web = this.panel.webview;
    const n = nonce();
    const script = web.asWebviewUri(vscode.Uri.joinPath(dist, "webview.js")).toString();
    const css = web.asWebviewUri(vscode.Uri.joinPath(dist, "webview.css")).toString();
    const font = fontSettings();
    // style-src 要 'unsafe-inline'：xterm 的 DOM 渲染器运行时自己往页面里插 <style>（量行高、主题色），
    // 那些元素带不上 nonce。脚本只放行带 nonce 的这一个文件。
    const csp = [
      "default-src 'none'",
      `style-src ${web.cspSource} 'unsafe-inline'`,
      `font-src ${web.cspSource}`,
      `script-src 'nonce-${n}'`,
    ].join("; ");
    return `<!DOCTYPE html>
<html>
<head>
<meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="${csp}">
<meta name="viewport" content="width=device-width, initial-scale=1.0">
<link rel="stylesheet" href="${escapeAttr(css)}">
<style>
  html, body { height: 100%; margin: 0; padding: 0; overflow: hidden; }
  body { display: flex; flex-direction: column; background: var(--vscode-terminal-background, var(--vscode-editor-background)); }
  #banner { display: none; padding: 4px 8px; font-family: var(--vscode-font-family); font-size: var(--vscode-font-size);
    background: var(--vscode-inputValidation-warningBackground, #5a4a00); color: var(--vscode-foreground); }
  #scrollbar { display: none; padding: 2px 8px; cursor: pointer; font-family: var(--vscode-font-family); font-size: var(--vscode-font-size);
    background: var(--vscode-editorInfo-background, var(--vscode-badge-background)); color: var(--vscode-badge-foreground, var(--vscode-foreground)); }
  #term { flex: 1; min-height: 0; padding: 2px 0 0 4px; }
</style>
</head>
<body data-font-family="${escapeAttr(font.family)}" data-font-size="${font.size}" data-platform="${process.platform === "darwin" ? "darwin" : "linux"}">
<div id="banner"></div>
<div id="scrollbar" role="button" tabindex="0"></div>
<div id="term"></div>
<script nonce="${n}" src="${escapeAttr(script)}"></script>
</body>
</html>`;
  }
}
