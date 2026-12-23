import type { Channel, ChatEvent, Msg } from "./contract";

// A fake `clio web` for `npm run dev:mock` and the tests: the chat's API as the plan's contract
// writes it, and what the shell reads of the rest. Every name and value here is made up. It never
// goes in the build: `main.tsx` imports it only in the `mock` mode.

const now = Date.now();
const min = 60_000;

const channel = (key: string, name: string, purpose: string, ago: number, extra: Partial<Channel> = {}): Channel => ({
  key,
  name,
  purpose,
  main: false,
  archived: false,
  unread: false,
  last_ms: now - ago * min,
  running: false,
  queued: 0,
  ...extra,
});

const channels: Channel[] = [
  channel("principal", "Principal", "", 2, { main: true, icon: "chat" }),
  channel("lecturas", "Lecturas", "Artículos y notas para leer", 40, { unread: true, icon: "book", color: "teal" }),
  channel("informe", "Informe del mes", "El borrador del informe del mes", 180, { icon: "file", color: "peach" }),
  channel("rondas", "Rondas", "Lo que Clio revisa cada mañana", 540),
  channel("viejo", "Viejo", "Un canal archivado", 90 * 24 * 60, { archived: true }),
];

const msg = (id: string, role: Msg["role"], text: string | null, ago: number, extra: Partial<Msg> = {}): Msg => ({
  id,
  role,
  text,
  ts: now - ago * min,
  ...extra,
});

/** A sum of the register: what a plan covers. */
const spent = (value: number, messages: number, unpriced = 0) => ({
  messages,
  unpriced_messages: unpriced,
  value_micro_usd: value,
  paid_micro_usd: 0,
  input_tokens: messages * 5,
  output_tokens: messages * 1_100,
  cache_read_tokens: messages * 60_000,
  cache_write_tokens: messages * 8_000,
});

const messages: Record<string, Msg[]> = {
  principal: [
    msg("m1", "separator", null, 30),
    msg("m2", "person", "Buenos días. ¿Qué pasó anoche?", 30),
    msg(
      "m3",
      "clio",
      "Fue una noche tranquila. Trabajé sola dos veces y dejé esto:\n\n- **Dos notas** sin leer en *Lecturas*\n- La ronda de la mañana terminó sin avisos\n\nLo primero que necesito de ti es el visto bueno de esto:",
      29,
    ),
    msg("m4", "card", null, 29, { card: { pending_id: "p1" } }),
  ],
  lecturas: [msg("l1", "clio", "Tengo **2 notas** nuevas. Ninguna se mueve sin tu visto bueno.", 40)],
  informe: [msg("i1", "clio", "El borrador va por la mitad. Sigo en la terminal.", 180)],
  rondas: [],
  viejo: [],
};

/** A channel's events (`seq` per channel) and the turn working in it, if one is. */
type Live = { events: ChatEvent[]; seq: number; turn: number; queue: { id: string; text: string }[]; words: string[] };
const live: Record<string, Live> = {};
const liveOf = (key: string) => (live[key] ??= { events: [], seq: 0, turn: 0, queue: [], words: [] });
const push = (l: Live, e: Omit<ChatEvent, "seq" | "at_ms">) => l.events.push({ ...e, seq: ++l.seq, at_ms: Date.now() });

const reply = (text: string) =>
  `Entendido. Esta es una **respuesta de prueba** del mock:\n\n- recibí «${text.slice(0, 60)}»\n- \`clio web\` contesta de verdad`.split(
    " ",
  );

/** One more piece of the channel's turn, as the server would write it while the model talks. */
function step(key: string, l: Live) {
  if (!l.words.length && l.queue.length) {
    const q = l.queue.splice(0);
    l.turn++;
    push(l, { kind: "turn_start", turn: l.turn, client_ids: q.map((x) => x.id) });
    for (const x of q) messages[key]?.push(msg(`u-${x.id}`, "person", x.text, 0));
    l.words = reply(q.map((x) => x.text).join(" "));
    push(l, { kind: "tool", name: "memory_search", state: "start" });
    push(l, { kind: "tool", name: "memory_search", state: "end" });
    return;
  }
  if (!l.words.length) return;
  const words = l.words.splice(0, 3);
  push(l, { kind: "text_delta", text: words.join(" ") + (l.words.length ? " " : "") });
  if (l.words.length) return;
  const text = l.events
    .filter((e) => e.kind === "text_delta" && e.seq > (l.events.findLast((x) => x.kind === "turn_start")?.seq ?? 0))
    .map((e) => e.text)
    .join("");
  messages[key]?.push(msg(`t${l.seq}`, "tool", "memory_search", 0), msg(`c${l.seq}`, "clio", text, 0));
  push(l, { kind: "turn_end", turn: l.turn, outcome: "done" });
}

const json = (status: number, body: unknown) =>
  new Response(JSON.stringify(body), { status, headers: { "Content-Type": "application/json" } });

const pending = {
  items: [
    {
      id: "p1",
      run: "r-demo",
      tool: "bash",
      class: "delete",
      reason: "Borra archivos",
      what: "rm -rf build/",
      rows: [
        { kind: "head", text: "Borrar la carpeta build/" },
        { kind: "label", text: "Orden" },
        { kind: "text", text: "rm -rf build/" },
      ],
      secret: null,
      suspect: false,
      keeps: null,
      created_ms: now - 29 * min,
      expires_ms: now + 60 * min,
      digest: "d1",
      channel: "principal",
    },
  ],
  interrupted: [{ id: "x1", line: "x1 · Corrida r-demo-2 · cortada a mitad" }],
  window_hours: 1,
  yes_says: {
    clean: "Tu sí corre exactamente esto.",
    suspect: "La sesión leyó algo sospechoso: tu sí corre solo esto.",
  },
};

const task = (id: string, title: string, state: string, channel: string, extra: object = {}) => ({
  id,
  title,
  note: "",
  state,
  said: state.replace(/_/g, " "),
  channel,
  by: "clio",
  due_ms: null,
  wake: null,
  pending: [],
  ask: null,
  run: "r-demo",
  created_ms: now - 60 * min,
  updated_ms: now - 5 * min,
  log: [{ at_ms: now - 5 * min, text: "Empezó" }],
  ...extra,
});

const tasks = {
  tasks: [
    task("t1", "Elegir el título del informe", "listo_para_ti", "informe", {
      ask: {
        question: "¿Cuál título?",
        options: ["Resumen del mes", "El mes en cifras"],
        recommended: "Resumen del mes",
      },
    }),
    task("t2", "Leer las notas nuevas", "trabajando", "lecturas"),
    task("t3", "Ronda de la tarde", "detenida", "rondas", { due_ms: now + 4 * 60 * min }),
    task("t4", "Ordenar la carpeta de descargas", "resuelta", "principal"),
    task("t5", "Revisar los enlaces rotos", "cerrada", "lecturas"),
  ],
  suggestions: [],
};

const field = (name: string, value: unknown, sensitive = false) => ({
  name,
  kind: "bool",
  optional: false,
  sensitive,
  unit: null,
  default: value,
  value,
  label: { es: name, en: name },
  help: { es: "", en: "" },
});

const fixed: Record<string, unknown> = {
  "/api/state": {
    version: "0.0.0-mock",
    language: "es",
    config_error: null,
    mode: "host",
    provider: "mock",
    model: "modelo-de-prueba",
    vault: "open",
    vault_outdated: false,
    bypass: null,
    window: { ends_ms: now + 38 * min },
    waiting: 2,
    doctor: { ok: 20, warn: 1, fail: 0, issues: [{ level: "warn", msg: "Un aviso de prueba", hint: null }] },
    tailnet: "https://vps.tail1234.ts.net:8443",
  },
  "/api/pending": pending,
  "/api/tasks": tasks,
  "/api/usage": {
    host: true,
    today: { cost_micro_usd: 0, steps: 80 },
    caps: { cost_micro_usd: 10_000_000, steps: 500 },
    run: { cost_micro_usd: 2_000_000, steps: 60 },
    spend: {
      today: spent(675_989, 3),
      last_7_days: spent(5_228_576, 41, 1),
      month: spent(38_391_600, 310, 2),
      by_source: {
        chat: spent(20_582_983, 160, 2),
        round: spent(2_551, 1),
        service: spent(3_163_024, 40),
        subagent: spent(14_643_042, 109),
      },
      by_model: {
        "claude-haiku-5-5": spent(2_551, 1),
        "claude-nuevo-con-un-nombre-larguisimo-que-no-cabe-en-la-tarjeta-20261201-preview": spent(0, 2, 2),
        "claude-opus-5-6": spent(33_133_019, 260),
        "claude-sonnet-5-6": spent(5_256_030, 47),
      },
      days: Object.fromEntries(
        [675_989, 2_551, 0, 1_550_036, 3_000_000, 860_000, 90_000, 4_163_024, 7_200_000, 640_000].map((v, i) => [
          new Date(now - i * 24 * 60 * min).toLocaleDateString("sv"),
          spent(v, 9, v ? 0 : 1),
        ]),
      ),
    },
  },
  "/api/bypass": {
    line: "apagado",
    on: null,
    history: [],
    box: "Bypass deja pasar todo sin preguntar.",
    keeps: "Los secretos siguen preguntando.",
    judge: true,
  },
  "/api/parts/mcp": {
    servers: [
      {
        name: "correo",
        state: "en orden",
        on: true,
        confirmed: true,
        remote: true,
        signs_in: true,
        source: "catálogo",
        hosts: "mail.example.com",
        description: "Correo y borradores",
        tools: [],
        last_error: null,
      },
      {
        name: "archivos",
        state: "sin sesión",
        on: true,
        confirmed: true,
        remote: true,
        signs_in: true,
        source: "catálogo",
        hosts: "files.example.com",
        description: "Archivos y documentos",
        tools: [],
        last_error: "sin sesión",
      },
    ],
    catalog: [{ name: "calendario", lines: ["Agenda y eventos"], installed: false }],
  },
  "/api/parts/skills": {
    skills: [
      {
        name: "resumen-semanal",
        description: "Resume la semana",
        enabled: true,
        off: null,
        version: 1,
        versions: 1,
        failures: 0,
      },
    ],
  },
  "/api/parts/services": { services: [], lines: [], timer: true },
  "/api/config": {
    error: null,
    connectors: [],
    sections: [
      { id: "jev", fields: [field("enabled", true, true), field("memory", true)] },
      { id: "subagent", fields: [{ ...field("max_parallel", 3), kind: "int", default: 3 }] },
    ],
  },
};

const notices: { channel: string; name: string; text: string; alert: boolean }[] = [];
Object.assign(globalThis, {
  notice: (channel: string, text: string, alert = false) =>
    notices.push({ channel, name: channels.find((c) => c.key === channel)?.name ?? "Clio", text, alert }),
});

/** The files sent, by upload and by name: their bytes. */
const kept: Record<string, string> = {};

/** The answer to one call, as `clio web` would give it. */
export async function mockFetch(input: RequestInfo | URL, init: RequestInit = {}): Promise<Response> {
  const url = new URL(String(input), "http://mock");
  const method = init.method ?? "GET";
  const body = typeof init.body === "string" ? JSON.parse(init.body) : {};
  const path = url.pathname;
  if (method === "GET" && path in fixed) return json(200, fixed[path]);
  // `window.notice(channel, text)` in the console: as if Clio notified it.
  if (path === "/api/notices") return json(200, { notices: notices.splice(0) });
  if (path === "/api/push") return json(200, { key: "BA" });
  if (path === "/api/push/on" || path === "/api/push/off") return json(200, { ok: true });
  if (path === "/api/channels") {
    if (method === "GET") return json(200, { channels });
    const name = String(body.name ?? "").trim();
    const key =
      name
        .toLowerCase()
        .normalize("NFD")
        .replace(/[^a-z0-9]+/g, "-")
        .replace(/^-|-$/g, "") || "canal";
    if (!name) return json(422, { error: "el nombre no vale" });
    if (channels.some((c) => c.key === key)) return json(422, { error: `ya hay un canal ${key}` });
    channels.push(channel(key, name, String(body.purpose ?? ""), 0, { icon: body.icon, color: body.color }));
    messages[key] = [];
    return json(200, { said: `canal ${name} creado`, key });
  }
  const m = path.match(/^\/api\/channels\/([^/]+)\/([a-z]+)$/);
  const ch = m && channels.find((c) => c.key === decodeURIComponent(m[1] ?? ""));
  if (!m || !ch) return json(404, { error: "no existe" });
  const l = liveOf(ch.key);
  const state = () => ({ running: l.words.length > 0 || l.queue.length > 0 });
  switch (`${method} ${m[2]}`) {
    case "GET messages": {
      const all = messages[ch.key] ?? [];
      const limit = Number(url.searchParams.get("limit") ?? 20);
      const before = url.searchParams.get("before");
      const end = before === null ? all.length : Number(before);
      const start = Math.max(0, end - limit);
      if (before === null) ch.unread = false;
      return json(200, { items: all.slice(start, end), before: start > 0 ? String(start) : null });
    }
    case "POST files": {
      const bytes = atob(String(body.data ?? ""));
      const all = (Number(body.offset) ? (kept[String(body.upload)] ?? "") : "") + bytes;
      kept[String(body.upload)] = all;
      if (all.length < Number(body.size)) return json(200, { name: null });
      kept[String(body.name)] = all;
      return json(200, { name: String(body.name) });
    }
    case "GET file": {
      const bytes = kept[url.searchParams.get("name") ?? ""];
      if (!bytes?.startsWith("\x89PNG")) return json(404, { error: "no existe" });
      return json(200, { mime: "image/png", data: btoa(bytes) });
    }
    case "POST send": {
      const files = ((body.files as string[] | undefined) ?? []).map((f) => `[File: /home/x/Adjuntos/${f}]`).join("\n");
      const text = [String(body.text ?? "").trim(), files].filter(Boolean).join("\n\n");
      if (!text) return json(400, { error: "el mensaje va de 1 a 16384 bytes" });
      const id = String(body.client_id ?? "");
      if (!l.queue.some((q) => q.id === id) && !l.events.some((e) => e.client_ids?.includes(id))) {
        if (l.queue.length >= 8) return json(429, { error: "ya esperan 8 mensajes en este canal" });
        l.queue.push({ id, text });
      }
      return json(200, { turn: l.turn + 1, seq: l.seq, ...state() });
    }
    case "GET events": {
      step(ch.key, l);
      const after = Number(url.searchParams.get("after") ?? 0);
      return json(200, { events: l.events.filter((e) => e.seq > after), gap: false, queued: l.queue.length, ...state() });
    }
    case "POST stop": {
      const dropped = l.queue.splice(0).length;
      const stopped = l.words.length > 0;
      if (stopped) {
        l.words = [];
        push(l, { kind: "turn_end", turn: l.turn, outcome: "stopped" });
      }
      return json(200, { stopped, dropped });
    }
    case "POST edit":
      Object.assign(ch, body);
      return json(200, { said: "ok" });
    case "POST unread":
      ch.unread = true;
      return json(200, { said: "ok" });
    case "POST order": {
      const keys = body.keys as string[];
      const place = (c: Channel) => (c.main ? -1 : keys.indexOf(c.key) + 1 || keys.length + 1);
      channels.sort((a, b) => place(a) - place(b));
      return json(200, { said: "ok" });
    }
    case "POST delete":
      channels.splice(channels.indexOf(ch), 1);
      return json(200, { said: "ok" });
    case "POST archive":
    case "POST unarchive":
      ch.archived = m[2] === "archive";
      return json(200, { said: "hecho" });
    case "POST rename":
      ch.name = String(body.to ?? ch.name);
      return json(200, { said: "hecho" });
  }
  return json(404, { error: "no existe" });
}

/** `fetch` answered by the mock, for `npm run dev:mock`. */
export function install() {
  window.fetch = mockFetch;
}
