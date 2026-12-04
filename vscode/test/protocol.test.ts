import { readFileSync } from "node:fs";
import { PROTOCOL_VERSION, encodeRequest, decodeResponse } from "../src/protocol";
import { t } from "../src/i18n";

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
  expect("Screen" in (r as object)).toBe(true);
});
test("t() picks Chinese for a zh language", () => {
  expect(t("daemonDown")).toMatch(/[一-鿿]/);
});
