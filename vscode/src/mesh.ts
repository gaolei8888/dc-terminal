// 留言（`dct send` 同一条路）用到的纯函数：结果翻成一句话、拼出可选的目标。
//
// 地址：本机会话一律 `电脑名/#编号`（比名字稳）；组里别的电脑 `MeshPeers` 不给会话号，只能 `电脑名/会话名`，
// 重名时守护进程答 `NoSuchSession(候选)`，由 message.ts 让用户再选一次。
import { meshProblemText, t, type MsgKey } from "./i18n";
import type { PeerView, SendOutcome, SessionInfo, SessionState } from "./protocol";

export { meshProblemText };

export function sendOutcomeText(o: SendOutcome, to: string): { text: string; ok: boolean } {
  switch (o) {
    case "Delivered":
      return { text: t("msgDelivered", to), ok: true };
    case "Queued":
      return { text: t("msgQueued", to), ok: true };
    case "Offline":
      return { text: t("msgOffline"), ok: false };
    case "NoSuchMachine":
      return { text: t("msgNoSuchMachine"), ok: false };
    case "SessionStopped":
      return { text: t("msgSessionStopped"), ok: false };
    case "Refused":
      return { text: t("msgRefused"), ok: false };
    case "NoAnswer":
      return { text: t("msgNoAnswer"), ok: false };
  }
  return { text: t("msgNoSuchSession", to), ok: false };
}

export interface MessageTarget {
  address: string;
  label: string;
  description: string;
  local: boolean;
  online: boolean;
}

const STATE_KEY: Record<SessionState, MsgKey> = {
  Working: "stateWorking",
  Asking: "stateAsking",
  Idle: "stateIdle",
  Stopped: "stateStopped",
  Failed: "stateFailed",
  Unknown: "stateUnknown",
};

/** 本机（`List` 里没有 `machine` 的行）在前，再是组里别的在线电脑上的会话。 */
export function messageTargets(local: SessionInfo[], localName: string, peers: PeerView[]): MessageTarget[] {
  const out: MessageTarget[] = [];
  for (const s of local) {
    if (typeof s.machine === "string" && s.machine !== "") continue;
    const name = s.tag || s.profile;
    const state = t(STATE_KEY[s.state] ?? "stateUnknown");
    out.push({
      address: `${localName}/#${s.id}`,
      label: `${localName} / ${name}（#${s.id}）`,
      description: s.activity ? `${state} · ${s.activity}` : state,
      local: true,
      online: true,
    });
  }
  for (const p of peers) {
    if (p.name === localName || !p.online) continue;
    for (const b of p.sessions) {
      out.push({ address: `${p.name}/${b.name}`, label: `${p.name} / ${b.name}`, description: b.state, local: false, online: true });
    }
  }
  return out;
}
