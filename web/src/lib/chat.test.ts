import assert from "node:assert/strict";
import { test } from "node:test";

import { ChannelsSchema, type ChatEvent, EventsSchema, MessagesSchema, SentSchema } from "../api/contract.ts";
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
import { apply, current, type Draft, filesOf, giveBack, idOf, type Item, joined, lastSeq, newest, type Page, retried, settled, typed, withIdea } from "./chat.ts";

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
    return [servers, catalog].map((l) => l.find((x) => x.name === "gmail")?.needs);
  };
  const path = "/api/parts/mcp/client";
  assert.equal((await post(path, { file: "" })).kind, "client-file");
  assert.deepEqual(await google(), ["chat", "chat"]);
  await post(path, { file: "{}" });
  assert.deepEqual(await google(), ["sign_in", "sign_in"]);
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

test("an idea goes to an empty box alone, and stays its message's until it is sent or let go of", () => {
  const idea = withIdea(undefined, 3, "Busca cajas");
  assert.deepEqual(idea, { text: "Busca cajas", idea: 3 });
  assert.deepEqual(withIdea({ text: " " }, 3, "Busca cajas"), idea);
  // What the person has written is never replaced.
  assert.equal(withIdea({ text: "a medias" }, 3, "Busca cajas"), null);
  const mine = { text: "Busca cajas grandes", idea: 3 };
  assert.equal(withIdea(mine, 3, "Busca cajas"), mine);
  assert.equal(withIdea(mine, 4, "otra"), null);
  assert.equal(typed(idea ?? { text: "" }, "Busca tres cajas").idea, 3);
  assert.equal(typed(typed(idea ?? { text: "" }, ""), "otra cosa").idea, undefined);
  // It did not go: it is still that idea's.
  assert.equal(giveBack({ text: "" }, { id: "a", text: "Busca cajas", files: [] }, 3).idea, 3);
  assert.equal(giveBack({ text: "x", idea: 4 }, { id: "a", text: "hola", files: [] }).idea, 4);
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
