import assert from "node:assert/strict";
import { test } from "node:test";

import { ChannelsSchema, type ChatEvent, type Events, EventsSchema, MessagesSchema, type Msg, SentSchema } from "../api/contract.ts";
import { mockFetch } from "../api/mock.ts";
import {
  ActionsSchema,
  AwaySchema,
  BypassSchema,
  ConfigSchema,
  DoctorReportSchema,
  GrantSchema,
  JobSchema,
  KeysSchema,
  LoginStateSchema,
  McpListSchema,
  PendingSchema,
  RoundsSchema,
  RunsSchema,
  StateSchema,
  TasksSchema,
  VaultSchema,
  WakesSchema,
  WatchOptionsSchema,
} from "../api/schemas.ts";
import { advance, apply, beginsText, current, type Draft, ended, filesOf, giveBack, idOf, type Item, joined, lastSeq, newest, openDays, type Page, reading, retried, settled } from "./chat.ts";
import { dayOf } from "./format.ts";

// The browser's storage, before the store reads it.
const disk = new Map<string, string>();
Object.defineProperty(globalThis, "localStorage", {
  value: {
    getItem: (k: string) => disk.get(k) ?? null,
    setItem: (k: string, v: string) => void disk.set(k, v),
    removeItem: (k: string) => void disk.delete(k),
  },
});
const { useDrafts } = await import("../store/ui.ts");

const get = async (path: string) => (await mockFetch(path)).json();
const post = async (path: string, body: unknown) =>
  (await mockFetch(path, { method: "POST", body: JSON.stringify(body) })).json();

const mine = (client_id: string, text = "hola"): Item => ({ id: `local:${client_id}`, role: "person", text, client_id });
const failure = (status: number) => Object.assign(new Error(`${status}`), { status });
const shown = (items: Item[]) => items.map((m) => [m.role, m.text, m.turn ?? null, m.failed ?? false]);

test("a turn draws none of its text nor its tools; its cards and notes are lines of their own", () => {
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
    ["card", undefined, null, false],
    ["note", "la terminal tomó el canal", null, false],
  ]);
  assert.equal(out[1]?.card?.pending_id, "p1");
});

test("a message written while the turn works joins it, and goes with it", () => {
  const items = apply(
    [mine("a"), { ...mine("b", "y esto"), waits: true }],
    [
      { seq: 1, kind: "turn_start", turn: 3, client_ids: ["a"], text: "hola" },
      { seq: 2, kind: "turn_start", turn: 3, client_ids: ["b"], text: "y esto" },
    ],
  );
  assert.deepEqual(shown(items), [
    ["person", "hola", 3, false],
    ["person", "y esto", 3, false],
  ]);
  assert.deepEqual(apply(items, [{ seq: 3, kind: "turn_end", turn: 3, outcome: "done" }]), []);
});

/** A channel as the server has it, moment by moment: what is written in each, and what waits then.
 * The person writes twice; the first turn works in steps and leaves a card. */
const now = Date.now();
const said = (id: string, role: Msg["role"], text: string): Msg => ({ id, role, text, ts: now });
const MOMENTS: { events?: Omit<ChatEvent, "seq" | "at_ms">[]; waiting?: string[]; history?: Msg[] }[] = [
  { history: [said("h1", "person", "antes"), said("h2", "clio", "vale")] },
  { waiting: ["uno"] },
  { events: [{ kind: "turn_start", turn: 1, client_ids: ["uno"], text: "uno" }, { kind: "reaction", text: "👀" }] },
  { events: [{ kind: "tool", name: "bash", state: "start" }, { kind: "card", pending_id: "p1" }], waiting: ["dos"] },
  { events: [{ kind: "tool", name: "bash", state: "end" }, { kind: "text_delta", text: "Hecho." }], waiting: ["dos"] },
  {
    events: [{ kind: "turn_end", turn: 1, outcome: "done" }],
    waiting: ["dos"],
    history: [{ ...said("u1", "person", "uno"), reaction: "👀" }, said("a1", "clio", "Hecho.")],
  },
  { events: [{ kind: "turn_start", turn: 2, client_ids: ["dos"], text: "dos" }, { kind: "text_delta", text: "Tam" }] },
  { events: [{ kind: "turn_end", turn: 2, outcome: "stopped" }], history: [said("u2", "person", "dos"), said("a2", "clio", "Tam")] },
];
const EVENTS = MOMENTS.flatMap((m, at) => (m.events ?? []).map((e) => ({ ...e, at })));

/** What the server answers at moment `at`; `cut`: only the events since the last turn began are kept. */
function serverAt(at: number, cut: boolean) {
  const all: ChatEvent[] = EVENTS.map((e, n) => ({ ...e, seq: n + 1, at_ms: now })).filter((_, n) => (EVENTS[n]?.at ?? 0) <= at);
  const kept = cut ? all.slice(all.findLastIndex((e) => e.kind === "turn_start")) : all;
  const open = all.findLastIndex((e) => e.kind === "turn_start") > all.findLastIndex((e) => e.kind === "turn_end");
  const waiting = (MOMENTS[at]?.waiting ?? []).map((t) => ({ client_id: t, text: t, at_ms: now }));
  const items = MOMENTS.slice(0, at + 1).flatMap((m) => m.history ?? []);
  if (at >= 5) items.push({ id: "card:p1", role: "card", card: { pending_id: "p1" } });
  return {
    read: () => Promise.resolve({ items, before: null }),
    events: (after: number | null): Events => ({
      events: after || !open ? kept.filter((e) => e.seq > (after ?? 0)) : current(all),
      gap: !!after && after + 1 < (kept[0]?.seq ?? 1),
      running: open || waiting.length > 0,
      queued: waiting.length,
      waiting,
    }),
  };
}

/** What a page shows at the last of the moments it reads (`Conversation`'s tick); `sent`: it is the
 * one the person writes in. */
async function page(moments: number[], { sent = false, cut = false } = {}) {
  let [known, extra, after, running]: [Page | undefined, Item[], number | null, boolean] = [undefined, [], null, false];
  for (const at of moments) {
    const server = serverAt(at, cut);
    known ??= await server.read();
    for (const w of sent ? (MOMENTS[at]?.waiting ?? []) : [])
      if (!extra.some((m) => m.client_id === w)) extra = [...extra, mine(w, w)];
    const r = server.events(after);
    if (ended(r, after)) known = joined(known, await newest(server.read, known.items));
    extra = advance(extra, r, after);
    after = lastSeq(r.events, after ?? 0);
    running = r.running;
  }
  const mark = (m: Item) => (m.reaction ? ` ${m.reaction}` : m.client_id && m.turn === undefined ? " waits" : "");
  const lines = [...(known?.items ?? []), ...extra].map((m) => `${m.role} ${m.text ?? m.card?.pending_id}${mark(m)}`);
  return [...lines, ...(running ? ["working"] : [])];
}

const upTo = (at: number, from = 0) => Array.from({ length: at - from + 1 }, (_, n) => from + n);

test("a turn is «working», with Clio's reaction on its message if she reacted, then one answer", async () => {
  const live = await Promise.all(MOMENTS.map((_, at) => page(upTo(at), { sent: true })));
  const [before, one] = [["person antes", "clio vale"], ["person uno 👀", "clio Hecho.", "card p1"]];
  assert.deepEqual(live, [
    before,
    [...before, "person uno waits", "working"],
    [...before, "person uno 👀", "working"],
    [...before, "person uno 👀", "card p1", "person dos waits", "working"],
    [...before, "person uno 👀", "card p1", "person dos waits", "working"],
    [...before, ...one, "person dos waits", "working"],
    [...before, ...one, "person dos", "working"],
    // Its card goes at the end, as the server gives it.
    [...before, "person uno 👀", "clio Hecho.", "person dos", "clio Tam", "card p1"],
  ]);
});

test("a page opened at any moment, another tab, or one back from a cut shows what the live one does", async () => {
  for (const at of upTo(MOMENTS.length - 1)) {
    const live = await page(upTo(at), { sent: true });
    for (const from of upTo(at)) {
      assert.deepEqual(await page(upTo(at, from)), live, `opened at ${from}, watched to ${at}`);
      // It slept from the moment it opened, or the network was gone.
      assert.deepEqual(await page([from, at]), live, `opened at ${from}, back at ${at}`);
      assert.deepEqual(await page([...upTo(from), at], { sent: true }), live, `wrote, gone at ${from}, back at ${at}`);
      assert.deepEqual(await page([from, at], { cut: true }), live, `opened at ${from}, back at ${at} past a cut`);
    }
  }
});

test("a turn that ended as the page opened has its answer read; one long over is in the history already", () => {
  const r = (at_ms: number): Events => ({ events: [{ seq: 4, kind: "turn_end", turn: 1, outcome: "done", at_ms }], running: false, queued: 0 });
  assert.ok(ended(r(50_000), null, 55_000));
  assert.ok(!ended(r(50_000), null, 65_000));
});

test("the first message of a channel is not left waiting, however its first events come", () => {
  const start: ChatEvent = { seq: 1, kind: "turn_start", turn: 1, client_ids: ["a"], text: "hola" };
  const end: ChatEvent = { seq: 2, kind: "turn_end", turn: 1, outcome: "done" };
  const r = (events: ChatEvent[]): Events => ({ events, gap: false, running: false, queued: 0, waiting: [] });
  // The turn began while the server was answering that none runs.
  const begun = advance([mine("a")], r([start]), 0);
  assert.deepEqual(shown(begun), [["person", "hola", 1, false]]);
  assert.deepEqual(advance(begun, r([end]), 1), []);
  // All of it between two looks: the history has it.
  assert.deepEqual(advance([mine("a")], r([start, end]), 0), []);
  assert.deepEqual(advance([mine("a")], { ...r([start, end]), gap: true }, 5), []);
  // One another device sent, of a turn that does not run, is the history's.
  assert.deepEqual(advance([], r([start]), 0), []);
});

test("a message stopped in another tab leaves the line; one still on its way to the server stays", () => {
  const none: Events = { events: [], gap: false, running: false, queued: 0, waiting: [] };
  const waits = [{ client_id: "a", text: "hola", at_ms: 1 }];
  const drawn = advance([mine("a"), mine("b", "otra")], { ...none, waiting: waits }, 1);
  assert.equal(drawn[0]?.id, "local:a", "the same line, not another");
  assert.deepEqual(shown(advance(drawn, none, 1)), [["person", "otra", null, false]]);
});

test("a letter with the focus out of the box begins a message; a shortcut or another box's does not", () => {
  const key = (key: string, held: string[] = []) => ({
    key,
    ctrlKey: held.includes("Control"),
    metaKey: held.includes("Meta"),
    altKey: held.includes("Alt"),
    getModifierState: (k: string) => held.includes(k),
  });
  for (const k of ["a", "Ñ", "?", "1", "Dead"]) assert.ok(beginsText(key(k), null), k);
  assert.ok(beginsText(key("@", ["Control", "Alt", "AltGraph"]), null));
  for (const k of [" ", "Enter", "Tab", "Escape", "ArrowUp", "F5", "Backspace"]) assert.ok(!beginsText(key(k), null), k);
  for (const m of ["Control", "Meta", "Alt"]) assert.ok(!beginsText(key("c", [m]), null), m);
  const at = (inside: boolean) => ({ closest: () => (inside ? {} : null) }) as unknown as Element;
  assert.ok(beginsText(key("a"), at(false)));
  assert.ok(!beginsText(key("a"), at(true)));
});

test("each day opens once, with the first message of the person or Clio in it", () => {
  const d = (day: number, h: number) => new Date(2026, 11, day, h).getTime();
  const m = (id: string, role: Item["role"], ts?: number): Item => ({ id, role, ts });
  const items = [
    m("card0", "card", d(1, 9)),
    m("a", "person", d(22, 23)),
    m("b", "clio", d(23, 0)),
    m("c", "person", d(23, 8)),
    m("note", "note", d(24, 7)),
    m("e", "clio", d(24, 8)),
    // A card left the day before, at the end, and a clock behind, open no day again.
    m("card1", "card", d(23, 9)),
    m("f", "person", d(23, 9)),
    m("g", "person"),
  ];
  assert.deepEqual([...openDays(items)], ["a", "b", "e"]);
  const words = { today: "Hoy", yesterday: "Ayer" };
  const day = (at: number, now = d(24, 1)) => dayOf(at, words, "es", new Date(now));
  assert.deepEqual([d(24, 23), d(23, 23), d(22, 23)].map((at) => day(at)), ["Hoy", "Ayer", "22 de diciembre"]);
  assert.equal(day(d(31, 9), new Date(2027, 0, 1).getTime()), "Ayer");
  assert.equal(day(d(22, 9), new Date(2027, 0, 1).getTime()), "22 de diciembre de 2026");
});

test("a sign-in due is a card of its own, and the history's once its turn ends", () => {
  const due: ChatEvent[] = [
    { seq: 1, kind: "turn_start", turn: 1, client_ids: ["a"] },
    { seq: 2, kind: "card", sign_in: "gmail-trabajo" },
    { seq: 3, kind: "card", sign_in: "gmail-trabajo" },
  ];
  const out = apply([mine("a")], due);
  assert.equal(out.length, 2);
  assert.equal(out[1]?.role, "card");
  assert.equal(out[1]?.sign_in, "gmail-trabajo");
  assert.equal(out[1]?.card, undefined);
  assert.deepEqual(apply(out, [{ seq: 4, kind: "turn_end", turn: 1, outcome: "done" }]), []);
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
  GrantSchema.parse(await get("/api/grant"));
  BypassSchema.parse(await get("/api/bypass"));
  KeysSchema.parse(await get("/api/keys"));
  VaultSchema.parse(await get("/api/vault"));
  DoctorReportSchema.parse(await get("/api/doctor"));
  ActionsSchema.parse(await get("/api/actions"));
  RunsSchema.parse(await get("/api/runs"));
  RoundsSchema.parse(await get("/api/rounds"));
  JobSchema.parse(await get("/api/parts/round"));
  WakesSchema.parse(await get("/api/parts/wakes"));
  AwaySchema.parse(await get("/api/parts/away"));
});

test("the mock connects a server: its proposal, the yes to it, and its sign-in", async () => {
  const list = async () => McpListSchema.parse(await get("/api/parts/mcp"));
  const waits = async () => PendingSchema.parse(await get("/api/pending")).items.map((i) => i.id);
  const stripe = (await list()).catalog.find((c) => c.name === "stripe");
  assert.ok(stripe?.waiting && (await waits()).includes(stripe.waiting));
  assert.equal((await post("/api/parts/mcp/add", { name: "stripe" })).id, stripe.waiting);
  await post("/api/pending/approve", { items: [{ id: stripe.waiting, digest: "d" }] });
  assert.ok(!(await waits()).includes(stripe.waiting));
  const needs = async () => (await list()).servers.find((s) => s.name === "stripe")?.needs;
  assert.equal(await needs(), "sign_in");
  const sign = "/api/parts/mcp/stripe/login";
  await post(sign, {});
  await get(sign);
  assert.equal(await needs(), null);
  // From another device: the address the browser stopped at, and nothing else, finishes it.
  await post("/api/parts/mcp/stripe/logout", {});
  const back = "http://127.0.0.1:47823/callback?code=c&state=y";
  for (const address of [null, "https://example.com/?code=c&state=y", back]) {
    await post(sign, { pasted: true });
    assert.equal(LoginStateSchema.parse(await get(sign)).running, true);
    await post(`${sign}/address`, { address });
    const { error } = LoginStateSchema.parse(await get(sign));
    assert.equal(error === null, address === back);
    assert.equal(await needs(), address === back ? null : "sign_in");
  }
});

test("the mock tells of new tasks: what there is to choose, then what it looks at", async () => {
  const at = "/api/parts/mcp/notion/watch";
  const watch = async () =>
    McpListSchema.parse(await get("/api/parts/mcp")).servers.find((s) => s.name === "notion")?.watch;
  assert.equal((await watch())?.on, false);
  // Turned on, Clio finds it by herself; the person can change it.
  await post(at, { on: true });
  assert.deepEqual((await watch())?.places.map((p) => p.yours), [23, 0]);
  await post(at, {});
  assert.equal(JobSchema.parse(await get(at)).running, true);
  const { people, places } = WatchOptionsSchema.parse(JSON.parse(JobSchema.parse(await get(at)).said ?? ""));
  await post(at, { on: true, person: people[0]?.id, places });
  assert.deepEqual((await watch())?.places.map((p) => p.yours), [23, 0, 0]);
  await post(at, { on: false });
  assert.equal((await watch())?.on, false);
});

test("the mock takes the file of the Google client: then its connections only need their sign-in", async () => {
  const google = async () => {
    const { servers, catalog } = McpListSchema.parse(await get("/api/parts/mcp"));
    return [servers, catalog].map((l) => l.find((x) => x.name === "google-drive")?.needs);
  };
  const path = "/api/parts/mcp/client";
  assert.equal((await post(path, { file: "" })).kind, "client-file");
  assert.deepEqual(await google(), [undefined, "chat"]);
  await post(path, { file: "{}" });
  assert.deepEqual(await google(), [undefined, "sign_in"]);
});

test("a message sent through the mock works out of sight and ends in the messages", async () => {
  const base = "/api/channels/lecturas";
  const start = EventsSchema.parse(await get(`${base}/events?after=0`));
  const sent = SentSchema.parse(await post(`${base}/send`, { text: "¿qué hay?", client_id: "c-1" }));
  // A retry with the same client_id sends nothing more.
  await post(`${base}/send`, { text: "¿qué hay?", client_id: "c-1" });
  let after = lastSeq(start.events, 0);
  let items = [mine("c-1", "¿qué hay?")];
  let steps = 0;
  for (let n = 0; n < 50; n++) {
    const r = EventsSchema.parse(await get(`${base}/events?after=${after}`));
    after = lastSeq(r.events, after);
    items = apply(items, r.events);
    if (!r.running) break;
    steps++;
    assert.deepEqual(shown(items), [["person", "¿qué hay?", 1, false]]);
  }
  assert.equal(sent.turn, 1);
  assert.deepEqual(items, []);
  assert.ok(steps > 3);
  const msgs = MessagesSchema.parse(await get(`${base}/messages`)).items;
  assert.deepEqual(
    msgs.slice(-2).map((m) => m.role),
    ["person", "clio"],
  );
  assert.equal(msgs.filter((m) => m.text === "¿qué hay?").length, 1);
  assert.match(msgs[msgs.length - 1]?.text ?? "", /^Entendido\. .*de verdad$/s);
});

test("a new conversation leaves a line under what was there, and keeps what waits", async () => {
  const base = "/api/channels/informe";
  await post(`${base}/new`, {});
  await post(`${base}/new`, {});
  const r = EventsSchema.parse(await get(`${base}/events?after=0`));
  assert.equal(r.events.length, 1);
  assert.deepEqual(shown(apply([mine("a")], r.events)), [["person", "hola", null, false]]);
  const { items } = MessagesSchema.parse(await get(`${base}/messages`));
  assert.deepEqual(
    items.map((m) => m.role),
    ["clio", "separator"],
  );
});

test("older pages come by cursor, and the first page ends the history", async () => {
  const base = "/api/channels/principal/messages";
  const last = MessagesSchema.parse(await get(`${base}?limit=2`));
  assert.ok(last.before);
  const before = MessagesSchema.parse(await get(`${base}?limit=20&before=${last.before}`));
  assert.ok(before.items.length > 2);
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

test("a message is sent again by itself after a cut, a few times, and never after a no", async () => {
  const run = async (answers: (number | "ok")[]) => {
    let n = 0;
    const go = async () => {
      const a = answers[n++];
      if (a !== "ok") throw failure(a ?? 0);
      return n;
    };
    const end = await retried(go, [0, 0]).catch((e: { status: number }) => `no ${e.status}`);
    return [end, n];
  };
  assert.deepEqual(await run([0, 503, "ok"]), [3, 3]);
  assert.deepEqual(await run([0, 0, 0, "ok"]), ["no 0", 3]);
  assert.deepEqual(await run([429, "ok"]), ["no 429", 1]);
  // An answer that is not Clio's says nothing about the message: the person decides.
  assert.deepEqual(await run([-1, "ok"]), ["no -1", 1]);
});

test("a message that did not go comes back to the box, and goes again as the same one", () => {
  const back = giveBack({ text: "" }, { id: "a", text: "hola", files: ["x.png"] });
  assert.equal(back.text, "hola");
  assert.equal(idOf(back, "hola", ["x.png"]), "a");
  // Changed, it is another message; so is any that did not fail.
  assert.notEqual(idOf(back, "hola!", ["x.png"]), "a");
  assert.notEqual(idOf(back, "hola", []), "a");
  assert.match(idOf({ text: "hola" }, "hola", []), /^[a-z0-9]+-[a-z0-9]+$/);
});

test("what is being written stays when a message comes back, and two come back in their order", () => {
  const one = giveBack({ text: "a medias" }, { id: "a", text: "primero", files: [] });
  assert.equal(one.text, "primero\n\na medias");
  const both = giveBack(giveBack({ text: "" }, { id: "a", text: "primero", files: [] }), { id: "b", text: "segundo", files: [] });
  assert.equal(both.text, "primero\n\nsegundo");
});

test("a message given back that had gone after all leaves the box when its turn starts", () => {
  const failed: Draft["failed"] = { id: "a", text: "hola", files: [] };
  const start: ChatEvent = { seq: 1, kind: "turn_start", turn: 1, client_ids: ["a"], text: "hola" };
  assert.deepEqual(settled({ text: "hola", failed }, [start]), { text: "" });
  assert.deepEqual(settled({ text: "hola\n\ny algo más", failed }, [start]), { text: "y algo más" });
  // Edited since: the words are the person's.
  assert.deepEqual(settled({ text: "hola, Clio", failed }, [start]), { text: "hola, Clio" });
  // Its turn did not run: the server never takes that id again, so it goes as a new message.
  const no: ChatEvent = { seq: 2, kind: "error", turn: 1, text: "el juez está apagado", client_ids: ["a"] };
  assert.deepEqual(settled({ text: "hola", failed }, [start, no]), { text: "hola" });
  // Another's turn says nothing of it.
  const same = { text: "hola", failed };
  assert.equal(settled(same, [{ ...start, client_ids: ["b"] }]), same);
});

test("words drawn from their turn_start are their message: a turn that waits or fails keeps them once", () => {
  const start: ChatEvent = { seq: 1, kind: "turn_start", turn: 1, client_ids: ["z"], text: "desde el celular" };
  const waits = apply([], [start, { seq: 2, kind: "turn_end", turn: 1, outcome: "waiting" }]);
  assert.deepEqual(shown(apply(waits, [{ ...start, seq: 3, turn: 2 }])), [["person", "desde el celular", 2, false]]);
  const failed = apply([], [
    start,
    { seq: 2, kind: "error", turn: 1, text: "el juez está apagado", client_ids: ["z"] },
    { seq: 3, kind: "turn_end", turn: 1, outcome: "not_run" },
  ]);
  assert.deepEqual(shown(failed)[0], ["person", "desde el celular", 1, true]);
});

test("what she reads is said while it is the last she did, and the first look says why", () => {
  const app = (seq: number, app: string): ChatEvent => ({ seq, kind: "tool", name: "mcp_call", state: "start", app });
  const tool = (seq: number, name: string): ChatEvent => ({ seq, kind: "tool", name, state: "start" });
  const none = { apps: [], first: false };
  const first = reading(none, [{ seq: 1, kind: "turn_start", turn: 1, client_ids: ["signin:gmail"] }, tool(2, "mcp_tools"), app(3, "gmail")]);
  assert.deepEqual(first, { apps: ["gmail"], first: true });
  // What came before the page read again, once; looking up her memory does not end it.
  const more = reading(first, [app(4, "gmail"), tool(5, "memory_search"), app(6, "google-calendar")]);
  assert.deepEqual(more, { apps: ["gmail", "google-calendar"], first: true });
  assert.deepEqual(reading(more, [tool(7, "exec")]).apps, []);
  assert.deepEqual(reading(more, [{ seq: 8, kind: "turn_end", turn: 1 }]), none);
  assert.deepEqual(reading(none, [{ seq: 9, kind: "turn_start", turn: 2, client_ids: ["idea:3"] }, app(10, "google-drive")]), {
    apps: ["google-drive"],
    first: false,
  });
});

test("a note of the turn goes with its lines, for the history has it too", () => {
  const start: ChatEvent[] = [
    { seq: 1, kind: "turn_start", turn: 4, client_ids: ["idea:3"], text: "" },
    { seq: 2, kind: "note", turn: 4, text: "Ya empecé: una" },
    { seq: 3, kind: "note", text: "otra" },
  ];
  assert.deepEqual(apply([], start).map((m) => m.text), ["Ya empecé: una", "otra"]);
  assert.deepEqual(apply([], [...start, { seq: 4, kind: "turn_end", turn: 4, outcome: "done" }]).map((m) => m.text), ["otra"]);
});

test("each channel keeps its draft, with the id of a message that did not go, in the browser", async () => {
  const { setDraft } = useDrafts.getState();
  setDraft("principal", { text: "a medias" });
  setDraft("lecturas", giveBack({ text: "" }, { id: "a", text: "hola", files: [] }));
  setDraft("principal", { text: "a medias, y más" });
  // The page opened again: what it reads is what was kept.
  const kept = disk.get("clio-drafts");
  useDrafts.setState({ drafts: {} });
  disk.set("clio-drafts", kept ?? "");
  await useDrafts.persist.rehydrate();
  const { drafts } = useDrafts.getState();
  assert.equal(drafts["principal"]?.text, "a medias, y más");
  assert.equal(idOf(drafts["lecturas"] ?? { text: "" }, "hola", []), "a");
});

/** A channel whose sessions hold these turns, read as the server gives it: a page of `size` lines,
 * never across two sessions, each older one behind its own cursor. */
const history = (sessions: string[][], size: number, cards: string[] = []) => async (before?: string): Promise<Page> => {
  const [run, line] = before?.split(":").map(Number) ?? [sessions.length - 1];
  const all = sessions[run ?? 0] ?? [];
  const from = Math.max(0, (line ?? all.length) - size);
  const items: Page["items"] = all.slice(from, line).map((id) => ({ id, role: "person", text: id }));
  if (!from && run) items.unshift({ id: `sep:${run}`, role: "separator" });
  if (!before) items.push(...cards.map((id) => ({ id: `card:${id}`, role: "card" as const, card: { pending_id: id } })));
  return { items, before: from ? `${run}:${from}` : run ? `${run - 1}` : null };
};
const turns = (from: number, to: number) => Array.from({ length: to - from + 1 }, (_, n) => `q${from + n}`);
const ids = (p: Page) => p.items.map((m) => m.id);
/** What the page does with each reading of the newest messages. */
const again = async (drawn: Page | undefined, read: (before?: string) => Promise<Page>) =>
  joined(drawn, await newest(read, drawn?.items ?? []));

test("new turns push nothing out of the conversation once older pages are drawn", async () => {
  const read = history([turns(1, 20)], 5);
  let drawn = await again(undefined, read);
  assert.deepEqual(ids(drawn), turns(16, 20));
  const older = await read(drawn.before ?? "");
  drawn = { items: [...older.items, ...drawn.items], before: older.before };
  drawn = await again(drawn, history([turns(1, 23)], 5));
  assert.deepEqual(ids(drawn), turns(11, 23));
  assert.equal(drawn.before, "0:10");
  // More than a page since the last reading: those between are read too.
  drawn = await again(drawn, history([turns(1, 40)], 5));
  assert.deepEqual(ids(drawn), turns(11, 40));
  // The same again changes nothing.
  assert.deepEqual(await again(drawn, history([turns(1, 40)], 5)), drawn);
});

test("a session renewed goes on after the one before, with nothing missing", async () => {
  let drawn = await again(undefined, history([turns(1, 8)], 5));
  // The old session got two more turns before the new one began.
  drawn = await again(drawn, history([turns(1, 10), ["n1"]], 5));
  assert.deepEqual(ids(drawn), [...turns(4, 10), "sep:1", "n1"]);
  assert.equal(drawn.before, "0:3");
});

test("a card that still waits does not join two pages with a hole between, and goes once answered", async () => {
  let drawn = await again(undefined, history([turns(1, 8)], 3, ["p1"]));
  drawn = await again(drawn, history([turns(1, 16)], 3, ["p1"]));
  assert.deepEqual(ids(drawn), [...turns(6, 16), "card:p1"]);
  drawn = await again(drawn, history([turns(1, 16)], 3));
  assert.deepEqual(ids(drawn), turns(6, 16));
});

test("too far behind, the conversation starts over from what was read, and its cursor with it", async () => {
  const drawn = await again(await again(undefined, history([turns(1, 5)], 2)), history([turns(1, 90)], 2));
  assert.deepEqual(ids(drawn), turns(69, 90));
  assert.equal(drawn.before, "0:68");
});
