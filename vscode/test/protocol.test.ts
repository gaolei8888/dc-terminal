import { readFileSync } from "node:fs";
import { PROTOCOL_VERSION, encodeRequest, decodeResponse } from "../src/protocol";
import { t } from "../src/i18n";
import { env as vscodeEnv } from "vscode";

// 类型来自真的 @types/vscode（只读）；运行时是测试桩（可写）。
const env = vscodeEnv as { language: string };

test("protocol version matches the daemon", () => {
  const src = readFileSync(`${__dirname}/../../src/proto.rs`, "utf8");
  const m = src.match(/pub const PROTOCOL_VERSION: u32 = (\d+);/);
  expect(Number(m![1])).toBe(PROTOCOL_VERSION);
});
test("unit requests encode as bare strings", () => {
  expect(encodeRequest("Hello")).toBe('"Hello"');
  expect(encodeRequest({ Input: { id: 1, text: "t" } })).toBe('{"Input":{"id":1,"text":"t"}}');
});
test("screen response decodes", () => {
  const r = decodeResponse('{"Screen":{"lines":[[{"text":"a","style":{"fg":{"Idx":1},"bg":"Default","bold":false,"italic":false,"underline":false,"inverse":false}}]],"cursor":[0,1],"cursor_hidden":false,"state":"Idle","scroll":{}}}');
  if (typeof r === "string" || !("Screen" in r)) throw new Error("not a Screen response");
  expect(r.Screen.cursor).toEqual([0, 1]);
  expect(r.Screen.lines[0]![0]!.style.fg).toEqual({ Idx: 1 });
  expect(r.Screen.lines[0]![0]!.style.bg).toBe("Default");
  expect(r.Screen.state).toBe("Idle");
});
test("t() picks Chinese for a zh language", () => {
  expect(t("daemonDown")).toMatch(/[一-鿿]/);
});
test("t() returns English when the language is en", () => {
  env.language = "en";
  try {
    expect(t("daemonDown")).not.toMatch(/[\u4e00-\u9fff]/);
  } finally {
    env.language = "zh-cn";
  }
});
