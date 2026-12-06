// 测试里的 `vscode` 模块替身（见 vitest.config.mts 的 alias）。按需往里加。
import { fileURLToPath } from "node:url";
// `env.language` 可写：测试里直接改它来切语言。
export const env = { language: "zh-cn" };

/** 测试可替换这两个函数来观察调用。 */
export const window = {
  showInformationMessage: (..._args: unknown[]): Thenable<string | undefined> => Promise.resolve(undefined),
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

// ---- 会话命令、配置用到的部分 ----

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

// ---- 会话开在终端里（dct attach） ----
export const TerminalLocation = { Panel: 1, Editor: 2 } as const;
export class FakeTerminal {
  exitStatus: { code: number | undefined } | undefined;
  shown = 0;
  constructor(readonly options: Record<string, unknown>) {}
  show(): void {
    this.shown += 1;
  }
}
export const createdTerminals: FakeTerminal[] = [];
export const terminalEvents = {
  close: new EventEmitter<FakeTerminal>(),
  active: new EventEmitter<FakeTerminal | undefined>(),
};
Object.assign(window, {
  activeTerminal: undefined as FakeTerminal | undefined,
  createTerminal: (options: Record<string, unknown>): FakeTerminal => {
    const term = new FakeTerminal(options);
    createdTerminals.push(term);
    return term;
  },
  onDidCloseTerminal: terminalEvents.close.event,
  onDidChangeActiveTerminal: terminalEvents.active.event,
});
