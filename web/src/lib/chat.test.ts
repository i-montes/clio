import assert from "node:assert/strict";
import { test } from "node:test";

import { ChannelsSchema, EventsSchema, MessagesSchema, SentSchema } from "../api/contract.ts";
import { mockFetch } from "../api/mock.ts";
import { ConfigSchema, PendingSchema, StateSchema, TasksSchema } from "../api/schemas.ts";
import { apply, current, lastSeq } from "./chat.ts";

const get = async (path: string) => (await mockFetch(path)).json();
const post = async (path: string, body: unknown) =>
  (await mockFetch(path, { method: "POST", body: JSON.stringify(body) })).json();

test("text deltas join the turn's last Clio line; the rest are lines of their own", () => {
  const out = apply(
    [{ id: "m1", role: "person", text: "hola", ts: 0 }],
    [
      { seq: 1, kind: "text_delta", text: "Ho" },
      { seq: 2, kind: "text_delta", text: "la." },
      { seq: 3, kind: "tool", text: "bash" },
      { seq: 4, kind: "text_delta", text: "Listo" },
      { seq: 5, kind: "error", text: "falló" },
    ],
  );
  assert.deepEqual(
    out.map((m) => [m.role, m.text, m.failed ?? false]),
    [
      ["person", "hola", false],
      ["clio", "Hola.", false],
      ["note", "bash", false],
      ["clio", "Listo", false],
      ["note", "falló", true],
    ],
  );
});

test("a delta never joins a Clio line already in the messages", () => {
  const out = apply(
    [{ id: "c1", role: "clio", text: "vieja", ts: 0 }],
    [{ seq: 9, kind: "text_delta", text: "nueva" }],
  );
  assert.equal(out.length, 2);
  assert.equal(out[0]?.text, "vieja");
});

test("the running turn is what follows the last turn_end", () => {
  const evs = [
    { seq: 1, kind: "text_delta", text: "a" },
    { seq: 2, kind: "turn_end" },
    { seq: 3, kind: "text_delta", text: "b" },
  ] as const;
  assert.deepEqual(
    current([...evs]).map((e) => e.seq),
    [3],
  );
  assert.equal(lastSeq([...evs], 0), 3);
  assert.equal(lastSeq([], 7), 7);
});

test("the mock answers what the page reads, in the shapes it checks", async () => {
  ChannelsSchema.parse(await get("/api/channels"));
  MessagesSchema.parse(await get("/api/channels/principal/messages?limit=40"));
  StateSchema.parse(await get("/api/state"));
  PendingSchema.parse(await get("/api/pending"));
  TasksSchema.parse(await get("/api/tasks"));
  ConfigSchema.parse(await get("/api/config"));
});

test("a message sent through the mock streams its turn and ends in the messages", async () => {
  const base = "/api/channels/lecturas";
  const start = EventsSchema.parse(await get(`${base}/events?after=0`));
  const sent = SentSchema.parse(await post(`${base}/send`, { text: "¿qué hay?", client_id: "c-1" }));
  // A retry with the same client_id sends nothing more.
  await post(`${base}/send`, { text: "¿qué hay?", client_id: "c-1" });
  let after = lastSeq(start.events, 0);
  let items = apply([], []);
  for (let n = 0; n < 50; n++) {
    const r = EventsSchema.parse(await get(`${base}/events?after=${after}`));
    after = lastSeq(r.events, after);
    items = apply(items, r.events);
    if (!r.running) break;
  }
  assert.ok(sent.seq > 0);
  assert.equal(items.length, 1);
  assert.match(items[0]?.text ?? "", /^Entendido\. .*fase 6a$/s);
  const msgs = MessagesSchema.parse(await get(`${base}/messages?limit=40`)).items;
  assert.deepEqual(
    msgs.slice(-2).map((m) => m.role),
    ["person", "clio"],
  );
  assert.equal(msgs.filter((m) => m.text === "¿qué hay?").length, 1);
  assert.equal(msgs[msgs.length - 1]?.text, items[0]?.text);
});

test("older pages come by cursor", async () => {
  const base = "/api/channels/principal/messages";
  const last = MessagesSchema.parse(await get(`${base}?limit=2`));
  assert.ok(last.before);
  const before = MessagesSchema.parse(await get(`${base}?limit=2&before=${last.before}`));
  assert.equal(before.items.length, 2);
  assert.notDeepEqual(
    before.items.map((m) => m.id),
    last.items.map((m) => m.id),
  );
});
