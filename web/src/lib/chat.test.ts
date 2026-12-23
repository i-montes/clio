import assert from "node:assert/strict";
import { test } from "node:test";

import { ChannelsSchema, type ChatEvent, EventsSchema, MessagesSchema, SentSchema } from "../api/contract.ts";
import { mockFetch } from "../api/mock.ts";
import { ConfigSchema, PendingSchema, StateSchema, TasksSchema } from "../api/schemas.ts";
import { apply, current, filesOf, type Item, lastSeq } from "./chat.ts";

const get = async (path: string) => (await mockFetch(path)).json();
const post = async (path: string, body: unknown) =>
  (await mockFetch(path, { method: "POST", body: JSON.stringify(body) })).json();

const mine = (client_id: string, text = "hola"): Item => ({ id: `local:${client_id}`, role: "person", text, client_id });
const shown = (items: Item[]) => items.map((m) => [m.role, m.text, m.turn ?? null, m.failed ?? false]);

test("a turn's deltas join its last Clio line; tools, cards and notes are lines of their own", () => {
  const out = apply(
    [mine("a")],
    [
      { seq: 1, kind: "turn_start", turn: 3, client_ids: ["a"] },
      { seq: 2, kind: "text_delta", text: "Ho" },
      { seq: 3, kind: "text_delta", text: "la." },
      { seq: 4, kind: "tool", name: "bash", state: "start" },
      { seq: 5, kind: "tool", name: "bash", state: "end", error: true },
      { seq: 6, kind: "text_delta", text: "Listo" },
      { seq: 7, kind: "card", pending_id: "p1" },
      { seq: 8, kind: "note", text: "la terminal tomó el canal" },
    ],
  );
  assert.deepEqual(shown(out), [
    ["person", "hola", 3, false],
    ["clio", "Hola.", null, false],
    ["tool", "bash", null, true],
    ["clio", "Listo", null, false],
    ["card", undefined, null, false],
    ["note", "la terminal tomó el canal", null, false],
  ]);
  assert.equal(out[4]?.card?.pending_id, "p1");
});

test("turn_end drops the turn's lines and messages (the history has them) but keeps what still waits", () => {
  const out = apply(
    [mine("a"), mine("b", "luego")],
    [
      { seq: 1, kind: "turn_start", turn: 1, client_ids: ["a"] },
      { seq: 2, kind: "text_delta", text: "ok" },
      { seq: 3, kind: "turn_end", turn: 1, outcome: "done" },
    ],
  );
  assert.deepEqual(shown(out), [["person", "luego", null, false]]);
});

test("an error marks the messages it carried as not sent, and says why", () => {
  const out = apply(
    [mine("a"), mine("b", "otro")],
    [
      { seq: 1, kind: "turn_start", turn: 1, client_ids: ["a"] },
      { seq: 2, kind: "error", turn: 1, text: "el juez está apagado", client_ids: ["a"] },
      { seq: 3, kind: "turn_end", turn: 1, outcome: "not_run" },
    ],
  );
  assert.deepEqual(shown(out), [
    ["person", "hola", 1, true],
    ["person", "otro", null, false],
    ["note", "el juez está apagado", null, true],
  ]);
  // The next turn starts clean.
  const next = apply(out, [{ seq: 4, kind: "turn_start", turn: 2, client_ids: ["b"] }]);
  assert.deepEqual(shown(next), [["person", "otro", 2, false]]);
});

test("a turn that found the conversation busy leaves its messages waiting", () => {
  const out = apply(
    [mine("a")],
    [
      { seq: 1, kind: "turn_start", turn: 1, client_ids: ["a"] },
      { seq: 2, kind: "turn_end", turn: 1, outcome: "waiting" },
    ],
  );
  assert.deepEqual(shown(out), [["person", "hola", null, false]]);
});

test("a turn the terminal (or another device) started shows its words, and its end takes them away", () => {
  const out = apply(
    [mine("a")],
    [
      // The words of a message this page sent are its own line, not drawn twice.
      { seq: 1, kind: "turn_start", turn: 1, client_ids: ["a"], text: "hola" },
      { seq: 2, kind: "turn_end", turn: 1, outcome: "done" },
      { seq: 3, kind: "turn_start", turn: 2, client_ids: [], text: "desde la terminal" },
      { seq: 4, kind: "text_delta", text: "Hola." },
      // Clio's own turn has no words of the person.
      { seq: 5, kind: "turn_end", turn: 2, outcome: "done" },
      { seq: 6, kind: "turn_start", turn: 3, client_ids: [] },
    ],
  );
  assert.deepEqual(shown(out), []);
  const live = apply([], [{ seq: 3, kind: "turn_start", turn: 2, client_ids: [], text: "desde la terminal" }]);
  assert.deepEqual(shown(live), [["person", "desde la terminal", 2, false]]);
});

test("a delta never joins a Clio line already in the messages", () => {
  const out = apply([{ id: "c1", role: "clio", text: "vieja", ts: 0 }], [{ seq: 9, kind: "text_delta", text: "nueva" }]);
  assert.equal(out.length, 2);
  assert.equal(out[0]?.text, "vieja");
});

test("the running turn is what follows the last turn_end", () => {
  const evs: ChatEvent[] = [
    { seq: 1, kind: "text_delta", text: "a" },
    { seq: 2, kind: "turn_end", turn: 1, outcome: "done" },
    { seq: 3, kind: "text_delta", text: "b" },
  ];
  assert.deepEqual(
    current(evs).map((e) => e.seq),
    [3],
  );
  assert.equal(lastSeq(evs, 0), 3);
  assert.equal(lastSeq([], 7), 7);
});

test("the mock answers what the page reads, in the shapes it checks", async () => {
  const list = ChannelsSchema.parse(await get("/api/channels"));
  assert.equal(list.channels[0]?.main, true);
  MessagesSchema.parse(await get("/api/channels/principal/messages"));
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
  let items = [mine("c-1", "¿qué hay?")];
  let streamed = "";
  for (let n = 0; n < 50; n++) {
    const r = EventsSchema.parse(await get(`${base}/events?after=${after}`));
    after = lastSeq(r.events, after);
    items = apply(items, r.events);
    streamed = items.find((m) => m.role === "clio")?.text ?? streamed;
    if (!r.running) break;
  }
  assert.equal(sent.turn, 1);
  assert.deepEqual(items, []);
  assert.match(streamed, /^Entendido\. /);
  const msgs = MessagesSchema.parse(await get(`${base}/messages`)).items;
  assert.deepEqual(
    msgs.slice(-3).map((m) => m.role),
    ["person", "tool", "clio"],
  );
  assert.equal(msgs.filter((m) => m.text === "¿qué hay?").length, 1);
  assert.match(msgs[msgs.length - 1]?.text ?? "", /^Entendido\. .*de verdad$/s);
  assert.ok(msgs[msgs.length - 1]?.text?.startsWith(streamed));
});

test("older pages come by cursor, and the first page ends the history", async () => {
  const base = "/api/channels/principal/messages";
  const last = MessagesSchema.parse(await get(`${base}?limit=2`));
  assert.ok(last.before);
  const before = MessagesSchema.parse(await get(`${base}?limit=2&before=${last.before}`));
  assert.equal(before.items.length, 2);
  assert.equal(before.before, null);
  assert.notDeepEqual(
    before.items.map((m) => m.id),
    last.items.map((m) => m.id),
  );
});

test("the files a message carries are told from its words", () => {
  const f = (n: string) => `[File: /home/x/Adjuntos/${n}]`;
  assert.deepEqual(filesOf(`mira\n\n${f("a b.png")}\n${f("c.pdf")}`), { text: "mira", files: ["a b.png", "c.pdf"] });
  assert.deepEqual(filesOf(f("a.png")), { text: "", files: ["a.png"] });
  // Two messages in one turn: the files of the first are in the middle.
  assert.deepEqual(filesOf(`mira\n\n${f("a.png")}\n\n¿qué ves?`), { text: "mira\n\n¿qué ves?", files: ["a.png"] });
  // Only the folder's own, on a line of its own.
  for (const t of [`mira ${f("a.png")}`, "[File: /etc/passwd]", "hola\n"]) assert.deepEqual(filesOf(t), { text: t, files: [] });
});

test("the fake server takes files as the real one does", async () => {
  assert.deepEqual(await post("/api/channels/principal/files", { upload: "u", name: "a.png", size: 4, offset: 0, data: "YWI=" }), { name: null });
  assert.deepEqual(await post("/api/channels/principal/files", { upload: "u", name: "a.png", size: 4, offset: 2, data: "YWI=" }), { name: "a.png" });
});
