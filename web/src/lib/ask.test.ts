import assert from "node:assert/strict";
import { test } from "node:test";

import { ask } from "./ask.ts";

/** A server that never answers: the request ends only when the page cuts it. */
const hung = (_: unknown, init?: RequestInit) =>
  new Promise<Response>((_, no) => init?.signal?.addEventListener("abort", () => no(new Error("cut"))));
const settle = () => new Promise<void>((ok) => setImmediate(ok));

test("a read with no answer is cut at 15 s, and at 45 behind a write; a write, at 2 minutes", async (t) => {
  t.mock.timers.enable({ apis: ["setInterval"] });
  t.mock.method(globalThis, "fetch", hung);
  const ended: string[] = [];
  const go = (name: string, read: boolean) => void ask("/x", {}, read).then((r) => ended.push(`${name} ${String(r)}`));
  const pass = async (s: number) => {
    t.mock.timers.tick(s * 1000);
    await settle();
  };
  go("read", true);
  await pass(14);
  assert.deepEqual(ended, []);
  await pass(1);
  assert.deepEqual(ended, ["read null"]);
  go("write", false);
  go("behind", true);
  await pass(30);
  assert.deepEqual(ended, ["read null"]);
  await pass(15);
  assert.deepEqual(ended, ["read null", "behind null"]);
  await pass(74);
  assert.equal(ended.length, 2);
  await pass(1);
  assert.deepEqual(ended, ["read null", "behind null", "write null"]);
  go("after", true);
  await pass(15);
  assert.equal(ended.at(-1), "after null");
});

test("the tailnet's 502 without clio web, and an answer cut half way, are no answer", async (t) => {
  const answers = [
    new Response("", { status: 502 }),
    new Response(new ReadableStream({ start: (c) => c.error(new Error("cut")) })),
    new Response('{"error":"no"}', { status: 422 }),
  ];
  t.mock.method(globalThis, "fetch", async () => answers.shift());
  assert.equal(await ask("/x", {}, true), null);
  assert.equal(await ask("/x", {}, true), null);
  const r = await ask("/x", {}, true);
  assert.deepEqual([r?.res.status, r?.text], [422, '{"error":"no"}']);
});
