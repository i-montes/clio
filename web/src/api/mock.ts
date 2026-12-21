import type { Channel, ChatEvent, Msg } from "./contract";

// A fake `clio web` for `npm run dev:mock` and the tests: the chat's API as the plan's contract
// writes it, and what the shell reads of the rest. Every name and value here is made up. It never
// goes in the build: `main.tsx` imports it only in the `mock` mode.

const now = Date.now();
const min = 60_000;

const channels: Channel[] = [
  {
    key: "principal",
    name: "Principal",
    purpose: "Tu chat principal",
    icon: null,
    archived: false,
    unread: 0,
    last_ms: now - 2 * min,
    open_elsewhere: false,
  },
  {
    key: "lecturas",
    name: "Lecturas",
    purpose: "Artículos y notas para leer",
    icon: "news",
    archived: false,
    unread: 2,
    last_ms: now - 40 * min,
    open_elsewhere: false,
  },
  {
    key: "informe",
    name: "Informe",
    purpose: "El borrador del informe del mes",
    icon: "file",
    archived: false,
    unread: 0,
    last_ms: now - 3 * 60 * min,
    open_elsewhere: true,
  },
  {
    key: "rondas",
    name: "Rondas",
    purpose: "Lo que Clio revisa cada mañana",
    icon: "radar",
    archived: false,
    unread: 0,
    last_ms: now - 9 * 60 * min,
    open_elsewhere: false,
  },
  {
    key: "viejo",
    name: "Viejo",
    purpose: "Un canal archivado",
    icon: null,
    archived: true,
    unread: 0,
    last_ms: now - 90 * 24 * 60 * min,
    open_elsewhere: false,
  },
];

const msg = (id: string, role: Msg["role"], text: string | null, ago: number, extra: Partial<Msg> = {}): Msg => ({
  id,
  role,
  text,
  ts: now - ago * min,
  ...extra,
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
  rondas: [msg("r1", "note", "Ronda de las 06:00 · sin avisos", 540)],
  viejo: [],
};

type Turn = { key: string; words: string[]; events: ChatEvent[]; running: boolean };
const turns: Record<string, Turn> = {};
let seq = 0;
const sent = new Set<string>();

const reply = (text: string) =>
  `Entendido. Esta es una **respuesta de prueba** del mock:\n\n- recibí «${text.slice(0, 60)}»\n- el chat de verdad llega con el servidor de la fase 6a`.split(
    " ",
  );

/** One more piece of the running turn, as the server would write it while the model talks. */
function step(t: Turn) {
  if (!t.running) return;
  const words = t.words.splice(0, 3);
  if (words.length) {
    t.events.push({ seq: ++seq, kind: "text_delta", text: words.join(" ") + (t.words.length ? " " : "") });
    return;
  }
  const text = t.events
    .filter((e) => e.kind === "text_delta")
    .map((e) => e.text)
    .join("");
  messages[t.key]?.push(msg(`c${seq}`, "clio", text, 0));
  t.events.push({ seq: ++seq, kind: "turn_end" });
  t.running = false;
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
    bypass: null,
    window: { ends_ms: now + 38 * min },
    waiting: 1,
    doctor: { ok: 20, warn: 1, fail: 0, issues: [{ level: "warn", msg: "Un aviso de prueba", hint: null }] },
  },
  "/api/pending": pending,
  "/api/tasks": tasks,
  "/api/usage": {
    host: true,
    today: { cost_micro_usd: 1_200_000, steps: 80 },
    caps: { cost_micro_usd: 10_000_000, steps: 500 },
    run: { cost_micro_usd: 2_000_000, steps: 60 },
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

/** The answer to one call, as `clio web` would give it. */
export async function mockFetch(input: RequestInfo | URL, init: RequestInit = {}): Promise<Response> {
  const url = new URL(String(input), "http://mock");
  const method = init.method ?? "GET";
  const body = typeof init.body === "string" ? JSON.parse(init.body) : {};
  const path = url.pathname;
  if (method === "GET" && path in fixed) return json(200, fixed[path]);
  if (path === "/api/channels") {
    if (method === "GET") return json(200, { channels });
    const name = String(body.name ?? "").trim();
    if (!name) return json(400, { error: "name: el nombre del canal" });
    const key =
      name
        .toLowerCase()
        .normalize("NFD")
        .replace(/[^a-z0-9]+/g, "-")
        .replace(/^-|-$/g, "") || `canal-${channels.length}`;
    if (channels.some((c) => c.key === key)) return json(409, { error: `ya hay un canal ${key}` });
    channels.push({
      key,
      name,
      purpose: String(body.purpose ?? ""),
      icon: null,
      archived: false,
      unread: 0,
      last_ms: Date.now(),
      open_elsewhere: false,
    });
    messages[key] = [];
    return json(200, { said: `canal ${key} creado`, key });
  }
  const m = path.match(/^\/api\/channels\/([^/]+)\/([a-z]+)$/);
  const ch = m && channels.find((c) => c.key === decodeURIComponent(m[1] ?? ""));
  if (!m || !ch) return json(404, { error: "no existe" });
  const turn = turns[ch.key];
  switch (`${method} ${m[2]}`) {
    case "GET messages": {
      const all = messages[ch.key] ?? [];
      const limit = Number(url.searchParams.get("limit") ?? 40);
      const end = url.searchParams.has("before") ? Number(url.searchParams.get("before")) : all.length;
      const start = Math.max(0, end - limit);
      ch.unread = 0;
      return json(200, { items: all.slice(start, end), before: start > 0 ? String(start) : null });
    }
    case "POST send": {
      const text = String(body.text ?? "").trim();
      if (!text) return json(400, { error: "text: el mensaje" });
      const id = String(body.client_id ?? "");
      if (!sent.has(id)) {
        sent.add(id);
        messages[ch.key]?.push(msg(`u${++seq}`, "person", text, 0));
        turns[ch.key] = { key: ch.key, words: reply(text), events: turn?.events ?? [], running: true };
      }
      return json(200, { turn: `turn-${seq}`, seq });
    }
    case "GET events": {
      if (turn) step(turn);
      const after = Number(url.searchParams.get("after") ?? 0);
      return json(200, { events: (turn?.events ?? []).filter((e) => e.seq > after), running: !!turn?.running });
    }
    case "POST stop":
      if (turn?.running) {
        turn.words = [];
        step(turn);
      }
      return json(200, { said: "cortado" });
    case "POST archive":
    case "POST unarchive":
      ch.archived = m[2] === "archive";
      return json(200, { said: "hecho" });
    case "POST rename":
      ch.name = String(body.name ?? ch.name);
      return json(200, { said: "hecho" });
  }
  return json(404, { error: "no existe" });
}

/** `fetch` answered by the mock, for `npm run dev:mock`. */
export function install() {
  window.fetch = mockFetch;
}
