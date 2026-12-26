import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { runInNewContext } from "node:vm";

import { EventsSchema, MessagesSchema } from "../api/contract.ts";
import { apply, joined } from "./chat.ts";

type Shown = { title: string; tag?: string; renotify?: boolean; body?: string; data?: { channel: string } };

test("a channel has one notification on the phone: the new one replaces the last, and is heard", () => {
  const shown: Shown[] = [];
  const on: Record<string, (e: unknown) => void> = {};
  const self = {
    addEventListener: (what: string, f: (e: unknown) => void) => (on[what] = f),
    registration: { showNotification: (title: string, o: Omit<Shown, "title">) => shown.push({ title, ...o }) },
  };
  runInNewContext(readFileSync(new URL("../../public/push-sw.js", import.meta.url), "utf8"), { self });
  const push = (json: () => unknown) => on.push?.({ data: { json }, waitUntil: () => undefined });
  push(() => ({ channel: "viajes", name: "Viajes", text: "Falta tu sí en Viajes: enviar un correo" }));
  push(() => ({ channel: "viajes", name: "Viajes", text: "Son 3." }));
  push(() => {
    throw new Error("not JSON");
  });
  assert.deepEqual(
    shown.map((s) => [s.title, s.tag, s.renotify, s.body, s.data?.channel]),
    [
      ["Viajes", "viajes", true, "Falta tu sí en Viajes: enviar un correo", "viajes"],
      ["Viajes", "viajes", true, "Son 3.", "viajes"],
      ["Clio", "principal", true, "", "principal"],
    ],
  );
});

test("the page takes a turn that left something for a yes, and the lines of Clio's own code", () => {
  const { events } = EventsSchema.parse({
    events: [
      { seq: 1, kind: "turn_start", turn: 1, client_ids: ["a"] },
      { seq: 2, kind: "text_delta", text: "Listo" },
      { seq: 3, kind: "turn_end", turn: 1, outcome: "left" },
    ],
    gap: false,
    running: false,
    queued: 0,
  });
  assert.deepEqual(apply([], events), []);
  const page = MessagesSchema.parse({
    items: [
      { id: "a", role: "person", text: "hola", ts: 1 },
      { id: "note:2", role: "note", text: "No pude terminar esto", ts: 2 },
    ],
    before: null,
  });
  // It stays in its place when the conversation is read again.
  assert.deepEqual(joined(page, page), page);
});
