// 测试里的 `vscode` 模块替身（见 vitest.config.mts 的 alias）。按需往里加。
import { fileURLToPath } from "node:url";
// `env.language` 可写：测试里直接改它来切语言。
export const env = { language: "zh-cn" };

/** 测试可替换这两个函数来观察调用。 */
export const window = {
  showInformationMessage: (..._args: unknown[]): Thenable<string | undefined> => Promise.resolve(undefined),
  // 类在文件后面定义；箭头函数到调用时才取，届时已经有了。
  createWebviewPanel: (viewType: string, title: string, _column: unknown, options: unknown): FakeWebviewPanel => {
    const p = new FakeWebviewPanel(viewType, title, options);
    createdPanels.push(p);
    return p;
  },
};
// 进度提示：直接跑任务（测试里不显示）。
export const ProgressLocation = { SourceControl: 1, Window: 10, Notification: 15 } as const;
(window as Record<string, unknown>).withProgress = <R>(_opts: unknown, task: (p: { report(v: unknown): void }) => Thenable<R>): Thenable<R> =>
  task({ report: () => undefined });

export const commands = {
  executeCommand: (..._args: unknown[]): Thenable<unknown> => Promise.resolve(undefined),
};

export enum TreeItemCollapsibleState {
  None = 0,
  Collapsed = 1,
  Expanded = 2,
}

export class ThemeIcon {
  constructor(readonly id: string) {}
}

export class TreeItem {
  description?: string;
  contextValue?: string;
  iconPath?: unknown;
  tooltip?: string;
  command?: { command: string; title: string; arguments?: unknown[] };
  constructor(
    readonly label: string,
    public collapsibleState?: TreeItemCollapsibleState,
  ) {}
}

export class EventEmitter<T> {
  private readonly listeners = new Set<(v: T) => void>();
  readonly event = (l: (v: T) => void): { dispose(): void } => {
    this.listeners.add(l);
    return { dispose: () => this.listeners.delete(l) };
  };
  fire(v: T): void {
    for (const l of [...this.listeners]) l(v);
  }
  dispose(): void {
    this.listeners.clear();
  }
}

// ---- 会话页（Task 5）用到的部分 ----

export const ViewColumn = { Active: -1, Beside: -2, One: 1 } as const;

export class Uri {
  constructor(
    readonly path: string,
    readonly scheme: string = "file",
    readonly query: string = "",
  ) {}
  static from(c: { scheme: string; path?: string; query?: string }): Uri {
    return new Uri(c.path ?? "", c.scheme, c.query ?? "");
  }
  get fsPath(): string {
    return this.path;
  }
  static file(p: string): Uri {
    return new Uri(p);
  }
  static joinPath(base: Uri, ...parts: string[]): Uri {
    return new Uri([base.path, ...parts].join("/"));
  }
  toString(): string {
    return `stub:${this.path}`;
  }
}

/** 假配置：测试往 `settings` 里塞 `"section.key"` 的值。 */
export const settings: Record<string, unknown> = {};
const configEmitter = new EventEmitter<{ affectsConfiguration(section: string): boolean }>();
/** 测试用：模拟某些配置项变了（`sections` 是变了的完整键名，如 `dct.openPathOn`）。 */
export function fireConfigChange(...sections: string[]): void {
  configEmitter.fire({ affectsConfiguration: (s) => sections.some((x) => x === s || x.startsWith(s + ".")) });
}
/** 只读内容提供器（按 scheme 登记）；`openTextDocument` 从它取内容。 */
export const contentProviders = new Map<string, { provideTextDocumentContent(uri: Uri): string | undefined }>();

export const workspace = {
  registerTextDocumentContentProvider: (scheme: string, p: { provideTextDocumentContent(uri: Uri): string | undefined }) => {
    contentProviders.set(scheme, p);
    return { dispose: () => contentProviders.delete(scheme) };
  },
  openTextDocument: (uri: Uri) =>
    Promise.resolve({ uri, getText: () => contentProviders.get(uri.scheme)?.provideTextDocumentContent(uri) ?? "" }),
  onDidChangeConfiguration: configEmitter.event,
  workspaceFolders: undefined as { uri: Uri }[] | undefined,
  getConfiguration: (section: string) => ({
    inspect: <T>(key: string): { globalValue?: T; workspaceValue?: T } => ({
      globalValue: settings[`${section}.${key}`] as T | undefined,
      workspaceValue: settings[`${section}.${key}.workspace`] as T | undefined,
    }),
    get: <T>(key: string, fallback?: T): T | undefined => (settings[`${section}.${key}`] as T | undefined) ?? fallback,
  }),
};

export class FakeWebview {
  html = "";
  options: unknown;
  readonly cspSource = "stub-csp";
  readonly posted: unknown[] = [];
  private readonly received = new EventEmitter<unknown>();
  readonly onDidReceiveMessage = this.received.event;
  asWebviewUri(u: Uri): Uri {
    return u;
  }
  postMessage(m: unknown): Thenable<boolean> {
    this.posted.push(m);
    return Promise.resolve(true);
  }
  /** 测试用：模拟页面发来一条消息。 */
  send(m: unknown): void {
    this.received.fire(m);
  }
}

export class FakeWebviewPanel {
  readonly webview = new FakeWebview();
  visible = true;
  disposed = false;
  reveals = 0;
  private readonly disposeEmitter = new EventEmitter<void>();
  private readonly viewEmitter = new EventEmitter<{ webviewPanel: FakeWebviewPanel }>();
  readonly onDidDispose = this.disposeEmitter.event;
  readonly onDidChangeViewState = this.viewEmitter.event;
  constructor(
    readonly viewType: string,
    public title: string,
    readonly options: unknown,
  ) {}
  reveal(): void {
    this.reveals += 1;
  }
  dispose(): void {
    if (this.disposed) return;
    this.disposed = true;
    this.disposeEmitter.fire();
  }
  /** 测试用：切换可见性。 */
  setVisible(v: boolean): void {
    this.visible = v;
    this.viewEmitter.fire({ webviewPanel: this });
  }
}

export const createdPanels: FakeWebviewPanel[] = [];

// ---- 复制 / 粘贴 / 拖放（Task 6）用到的部分 ----

/** 测试替换 `writeText` 来观察写了什么。 */
export const clipboardStub = {
  writeText: (_text: string): Thenable<void> => Promise.resolve(),
};
(env as unknown as { clipboard: typeof clipboardStub }).clipboard = clipboardStub;

(window as unknown as { showWarningMessage: (...args: unknown[]) => Thenable<unknown> }).showWarningMessage = () =>
  Promise.resolve(undefined);

/** `vscode.Uri.parse` 的替身：只认得出 scheme 和 file: 的本机路径，够插件用。 */
(Uri as unknown as { parse: (value: string, strict?: boolean) => { scheme: string; fsPath: string } }).parse = (value: string) => {
  const u = new URL(value);
  const scheme = u.protocol.replace(/:$/, "");
  return { scheme, fsPath: scheme === "file" ? fileURLToPath(u) : u.pathname };
};

// ---- 点路径开文件（Task 7） ----
export class Position {
  constructor(
    readonly line: number,
    readonly character: number,
  ) {}
}
export class Range {
  readonly start: Position;
  readonly end: Position;
  constructor(sl: number, sc: number, el: number, ec: number) {
    this.start = new Position(sl, sc);
    this.end = new Position(el, ec);
  }
}

// ---- 会话命令（Task 8） ----
Object.assign(window, {
  showErrorMessage: (..._args: unknown[]): Thenable<unknown> => Promise.resolve(undefined),
  showQuickPick: (..._args: unknown[]): Thenable<unknown> => Promise.resolve(undefined),
  showOpenDialog: (..._args: unknown[]): Thenable<unknown> => Promise.resolve(undefined),
});

// ---- 状态栏「在等你」 ----
export enum StatusBarAlignment {
  Left = 1,
  Right = 2,
}
export class FakeStatusBarItem {
  text = "";
  tooltip: string | undefined;
  name: string | undefined;
  command: string | undefined;
  visible = false;
  disposed = false;
  constructor(
    readonly id: string,
    readonly alignment: StatusBarAlignment,
    readonly priority: number,
  ) {}
  show(): void {
    this.visible = true;
  }
  hide(): void {
    this.visible = false;
  }
  dispose(): void {
    this.disposed = true;
  }
}
export const createdStatusBarItems: FakeStatusBarItem[] = [];
Object.assign(window, {
  createStatusBarItem: (id: string, alignment: StatusBarAlignment, priority: number): FakeStatusBarItem => {
    const item = new FakeStatusBarItem(id, alignment, priority);
    createdStatusBarItems.push(item);
    return item;
  },
});
