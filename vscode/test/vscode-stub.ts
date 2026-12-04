// 测试里的 `vscode` 模块替身（见 vitest.config.mts 的 alias）。按需往里加。
// `env.language` 可写：测试里直接改它来切语言。
export const env = { language: "zh-cn" };

/** 测试可替换这两个函数来观察调用。 */
export const window = {
  showInformationMessage: (..._args: unknown[]): Thenable<string | undefined> => Promise.resolve(undefined),
};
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
