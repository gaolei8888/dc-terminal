// dct 守护进程的 JSON-lines 协议（src/proto.rs、session.rs、pty.rs、git.rs 的 TS 镜像）。
// serde 外部标签：单元变体是裸字符串，其余是 {变体名: 内容}。

export const PROTOCOL_VERSION = 32;

export type SessionState = "Working" | "Asking" | "Idle" | "Stopped" | "Failed" | "Unknown";

export interface SessionInfo {
  id: number;
  profile: string;
  dir: string;
  state: SessionState;
  activity: string;
  is_agent: boolean;
  /** 会话的稳定名字；空串（或旧守护进程没发）退回 `profile`。 */
  tag?: string;
  last_active_ms?: number;
  /** 非空 = 别的电脑上的会话；本插件只显示本机，这种行要丢掉。 */
  machine?: string;
}

export type ScreenColor = "Default" | { Idx: number } | { Rgb: [number, number, number] };

export interface ScreenStyle {
  fg: ScreenColor;
  bg: ScreenColor;
  bold: boolean;
  italic: boolean;
  underline: boolean;
  inverse: boolean;
}

export interface ScreenSpan {
  text: string;
  style: ScreenStyle;
}

export interface ScrollState {
  agent_owns?: boolean;
  alt_screen?: boolean;
  max?: number;
  offset?: number;
  new_lines?: number;
}

export type ScrollBy = { Rows: number } | "Bottom";

export interface ScreenResp {
  lines: ScreenSpan[][];
  /** [row, col]，0 起算（src/ui/attach.rs `cursor_at`：`let (row, col) = app.screen_cursor`）。 */
  cursor: [number, number];
  cursor_hidden?: boolean;
  state: SessionState;
  scroll?: ScrollState;
}

export interface FileStat {
  path: string;
  added: number;
  removed: number;
}

export type MouseKind = "WheelUp" | "WheelDown" | { Press: number } | { Release: number };

export interface MouseForward {
  col: number;
  row: number;
  kind: MouseKind;
  shift: boolean;
  alt: boolean;
  ctrl: boolean;
}

/** 只列出本插件用到的字段；守护进程还会发别的（secret/install/login 等），原样放行。 */
export interface ProfileEntry {
  name: string;
  label: string;
  note: string;
  status: unknown;
  backend_only?: boolean;
  [extra: string]: unknown;
}

/** `ErrorCode` 有几十个变体，插件只当不透明值展示/判断。 */
export type ErrorCode = string | { [variant: string]: unknown };

/** `dct peers` 里一台电脑上的一个会话（`src/proto.rs` `SessionBrief`）。没有会话号。 */
export interface SessionBrief {
  name: string;
  /** 给人看的状态：忙 / 闲 / 等你回答 / 已停止 / 出错了 / 不清楚。 */
  state: string;
  dir: string;
}

/** `src/proto.rs` `PeerView`。名单里这台电脑自己也在。 */
export interface PeerView {
  name: string;
  online: boolean;
  os: string;
  sessions: SessionBrief[];
  tentacles: string[];
  /** 没有 = 那台的 dct 旧，或者它还没读到过。 */
  load?: PeerLoad;
}

/** `src/proto.rs` `PeerLoad`。读不到的项是 `null`，不猜。 */
export interface PeerLoad {
  machine: MachineLoad;
  projects: string[];
  agents: string[];
  /** 这些数字是几秒前读的；没有 = 那台的 dct 旧。 */
  age_s?: number | null;
}

/** `src/sys/load.rs` `MachineLoad`。 */
export interface MachineLoad {
  arch: string;
  cores: number | null;
  mem_total_mb: number | null;
  mem_free_percent: number | null;
  load_percent: number | null;
  gpu: { name: string; busy_percent: number | null } | null;
}

/** 一条留言的下场（`src/proto.rs` `SendOutcome`）。 */
export type SendOutcome =
  | "Delivered"
  | "Queued"
  | "Offline"
  | "NoSuchMachine"
  | { NoSuchSession: string[] }
  | "SessionStopped"
  | "Refused"
  | "NoAnswer";

/** `src/proto.rs` `MeshView`，只列插件用到的字段。 */
export interface MeshView {
  logged_in: boolean;
  name: string;
  in_group: boolean;
  [extra: string]: unknown;
}

/** `src/quota/mod.rs` `Window`。 */
export interface QuotaWindow {
  id: string;
  minutes: number | null;
  /** 已经用掉的百分比。 */
  used: number;
  /** unix 秒；来源没给就是 `null`。 */
  resets_at: number | null;
  read_at: number;
}

/** `src/quota/mod.rs` `QuotaItem`。 */
export interface QuotaItem {
  /** `null` = 本机。 */
  machine: string | null;
  profile: string;
  label: string;
  windows: QuotaWindow[];
  /** `micros` 是百万分之一块。 */
  balances: { micros: number; currency: string; read_at: number }[];
  problem: unknown;
}

/** `src/quota/mod.rs` `QuotaView`。 */
export interface QuotaView {
  items: QuotaItem[];
  notices: { id: number; at: number; profile: string; label: string; window: QuotaWindow }[];
}

export type Request =
  | "Hello"
  | "MeshStatus"
  | "MeshPeers"
  | { MeshSend: { to: string; text: string; from_session: number | null } }
  | "List"
  | "Instance"
  | "Projects"
  | { Profiles: { lang: "Zh" | "En" } }
  | { Quota: { lang: "Zh" | "En" } }
  | { Create: { dir: string; profile: string; remember: boolean } }
  | { Input: { id: number; text: string } }
  | { Screen: { id: number } }
  | { Resize: { id: number; rows: number; cols: number } }
  | { Stop: { id: number } }
  | { Kill: { id: number } }
  | { Undo: { id: number } }
  | { Diff: { id: number } }
  | { Scroll: { id: number; by: ScrollBy } }
  | { Mouse: { id: number; event: MouseForward } };

export type Response =
  | { Hello: { protocol: number } }
  | { Sessions: SessionInfo[] }
  | { Instance: { id: number } }
  | { Created: { id: number } }
  | { Screen: ScreenResp }
  | { Scrolled: ScrollState }
  | { Diff: FileStat[] }
  | { Projects: { recent: string[]; pinned: string[] } }
  | { Profiles: { entries: ProfileEntry[]; warnings: unknown[] } }
  | { Mesh: MeshView }
  | { MeshPeers: PeerView[] }
  | { MeshSent: SendOutcome }
  | { Quota: QuotaView }
  | "Ok"
  | { Error: ErrorCode };

/** 一行请求，不带换行。 */
export function encodeRequest(r: Request): string {
  return JSON.stringify(r);
}

export function decodeResponse(line: string): Response {
  return JSON.parse(line) as Response;
}
