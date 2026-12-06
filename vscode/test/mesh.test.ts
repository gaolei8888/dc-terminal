import { describe, expect, it } from "vitest";
import { errorText, t } from "../src/i18n";
import { messageTargets, meshProblemText, sendOutcomeText } from "../src/mesh";
import type { PeerView, SessionInfo } from "../src/protocol";

const s = (id: number, dir: string, extra: Partial<SessionInfo> = {}): SessionInfo => ({
  id, profile: "claude", dir, state: "Idle", activity: "", is_agent: true, last_active_ms: 1, ...extra,
});

describe("mesh texts", () => {
  it("translates every SendOutcome", () => {
    expect(sendOutcomeText("Delivered", "A/#3")).toEqual({ text: t("msgDelivered", "A/#3"), ok: true });
    expect(sendOutcomeText("Queued", "A/#3").ok).toBe(true);
    for (const o of ["Offline", "NoSuchMachine", "SessionStopped", "Refused", "NoAnswer"] as const) {
      const r = sendOutcomeText(o, "A/#3");
      expect(r.ok).toBe(false);
      expect(r.text).not.toContain("{");
    }
    expect(sendOutcomeText({ NoSuchSession: [] }, "A/#3").text).toBe(t("msgNoSuchSession", "A/#3"));
    expect(sendOutcomeText({ NoSuchSession: ["#4 web（/w）"] }, "B/web").ok).toBe(false);
  });

  it("translates MeshProblem without JSON", () => {
    expect(meshProblemText("NotLoggedIn")).toBe(t("msgNotLoggedIn"));
    expect(meshProblemText("TooLong")).toBe(t("msgTooLong"));
    expect(meshProblemText({ BadAddress: "x" })).toBe(t("msgBadAddress", "x"));
    expect(meshProblemText({ NoSuchMachine: "B" })).toBe(t("msgNoSuchMachineNamed", "B"));
    expect(meshProblemText("SomethingNew")).toContain(t("genericError"));
  });

  it("errorText understands Mesh", () => {
    expect(errorText({ Mesh: "TooLong" })).toBe(t("msgTooLong"));
    expect(errorText({ Mesh: { BadAddress: "q" } })).toBe(t("msgBadAddress", "q"));
  });
});

describe("messageTargets", () => {
  it("local by #id, peers by name, self excluded from peers, remote rows dropped from List, offline peers skipped", () => {
    const local = [s(3, "/p", { tag: "dc-terminal", state: "Working", activity: "写代码" }), s(9, "/q", { machine: "B" })];
    const peers: PeerView[] = [
      { name: "Mac 2", online: true, os: "macos", sessions: [{ name: "dup", state: "闲", dir: "/x" }], tentacles: [] },
      { name: "B", online: true, os: "macos", sessions: [{ name: "web", state: "忙", dir: "/w" }], tentacles: [] },
      { name: "C", online: false, os: "", sessions: [{ name: "z", state: "闲", dir: "/z" }], tentacles: [] },
    ];
    const ts = messageTargets(local, "Mac 2", peers);
    expect(ts.map((x) => x.address)).toEqual(["Mac 2/#3", "B/web"]);
    expect(ts[0]!.local).toBe(true);
    expect(ts[0]!.label).toContain("dc-terminal");
    expect(ts[0]!.label).toContain("#3");
    expect(ts[1]!.local).toBe(false);
    expect(ts[1]!.description).toContain("忙");
  });
});
