import type { z } from "zod";

import { swapped } from "../lib/doc.ts";
import type { Doc } from "./artifacts";
import type { Channel, ChatEvent, Msg } from "./contract";
import type { LoginStateSchema, McpEntry, McpListSchema, McpServer } from "./schemas";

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
    msg("m0", "person", "¿Me recuerdas pagar la luz mañana?", 26 * 60),
    msg("m1", "clio", "Listo, te aviso mañana a las 8.", 26 * 60 - 1),
    msg("m2", "person", "Buenos días. ¿Qué pasó anoche?", 30),
    msg(
      "m3",
      "clio",
      "Fue una noche tranquila. Trabajé sola dos veces y dejé esto:\n\n- **Dos notas** sin leer en *Lecturas*\n- La ronda de la mañana terminó sin avisos\n\nLo primero que necesito de ti es el visto bueno de esto:",
      29,
    ),
    msg("m4", "card", null, 29, { card: { pending_id: "p1" } }),
    msg("m5", "card", null, 29, { sign_in: "gmail" }),
    msg("m6", "person", "En el documento «Plan de viaje», comentario 1: ¿Hay algo más barato una semana después?\n\n[doc:plan-de-viaje#1]", 20),
    msg("m7", "clio", "Te respondí en el documento.", 19, { docs: [{ id: "plan-de-viaje", title: "Plan de viaje" }] }),
    msg("m8", "clio", "Listo, la carta se está escribiendo aparte.", 3, { docs: [{ id: "carta", title: "Carta de bienvenida" }] }),
  ],
  lecturas: [
    msg("l1", "clio", "Tengo **2 notas** nuevas. Ninguna se mueve sin tu visto bueno.", 40),
    msg("l2", "card", null, 40, { sign_in: "linear" }),
  ],
  informe: [msg("i1", "clio", "El borrador va por la mitad. Sigo en la terminal.", 180)],
  rondas: [],
  viejo: [],
};

/** A channel's events (`seq` per channel) and the turn working in it, if one is. */
type Live = {
  events: ChatEvent[];
  seq: number;
  turn: number;
  queue: { id: string; text: string; at: number; idea?: (typeof tasks.suggestions)[number] }[];
  words: string[];
  apps?: string[];
};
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
    // An idea goes alone, after what the person wrote.
    const said = l.queue.filter((x) => !x.idea);
    const q = said.length ? said : l.queue.slice(0, 1);
    l.queue = l.queue.filter((x) => !q.includes(x));
    l.turn++;
    const text = q.map((x) => x.text).join("\n\n");
    push(l, { kind: "turn_start", turn: l.turn, client_ids: q.map((x) => x.id), text });
    l.words = reply(text);
    l.apps = [];
    const idea = q[0]?.idea;
    if (idea) {
      idea.on = "working";
      const note = `Ya empecé: ${idea.title}`;
      messages[key]?.push(msg(`n${l.seq}`, "note", note, 0));
      push(l, { kind: "note", turn: l.turn, text: note });
      l.words = `Ya está: **${idea.title}**. Dejé el resultado listo en tus archivos.\n\n¿Lo comparto con el equipo o lo dejo solo para ti? Yo lo dejaría para ti hasta que lo leas.`.split(" ");
      l.apps = ["gmail", "google-calendar"];
      for (const app of l.apps) push(l, { kind: "tool", name: "mcp_call", state: "start", app });
      return;
    }
    push(l, { kind: "reaction", text: "👍" });
    push(l, { kind: "tool", name: "memory_search", state: "start" });
    push(l, { kind: "tool", name: "memory_search", state: "end" });
    return;
  }
  if (!l.words.length) return;
  const words = l.words.splice(0, 3);
  push(l, { kind: "text_delta", text: words.join(" ") + (l.words.length ? " " : "") });
  if (l.words.length) return;
  over(key, l, "done");
}

/** The turn ends: the messages have it from now on, its words and the last text Clio wrote in it. */
function over(key: string, l: Live, outcome: ChatEvent["outcome"]) {
  const its = l.events.slice(l.events.findLastIndex((e) => e.kind === "turn_start"));
  // What she wrote between one tool and the next is a text of its own.
  const texts = its.map((e) => (e.kind === "tool" ? "\0" : e.kind === "text_delta" ? e.text : "")).join("").split("\0");
  const text = texts.findLast((t) => t.trim())?.trim();
  const at = its[0]?.at_ms ?? Date.now();
  const reaction = its.find((e) => e.kind === "reaction")?.text;
  if (its[0]?.text) messages[key]?.push({ ...msg(`u${l.seq}`, "person", its[0].text, 0), ts: at, reaction });
  if (text) messages[key]?.push({ ...msg(`c${l.seq}`, "clio", text, 0), ts: Date.now(), apps: l.apps });
  tasks.suggestions = tasks.suggestions.filter((s) => s.on !== "working");
  push(l, { kind: "turn_end", turn: l.turn, outcome });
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
      rows: null as { kind: string; text: string }[] | null,
      secret: null,
      suspect: false,
      keeps: null,
      always: null as string | null,
      created_ms: now - 29 * min,
      expires_ms: now + 60 * min,
      digest: "d1",
      channel: "principal",
    },
    {
      id: "p2",
      run: "r-demo",
      tool: "exec",
      class: "send",
      reason: "Envía algo afuera",
      what: "cd web && git push origin main",
      rows: null,
      secret: null,
      suspect: false,
      keeps: null,
      always: "subir a main en github.com/acme/web",
      created_ms: now - 4 * min,
      expires_ms: now + 60 * min,
      digest: "d2",
      channel: "principal",
    },
  ],
  interrupted: [{ id: "x1", line: "x1 · Corrida r-demo-2 · cortada a mitad" }],
  learned: [{ id: "k1", what: "mirar cómo está servidor por ssh" }],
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
  aside: false,
  pending: [],
  ask: null,
  run: "r-demo",
  created_ms: now - 60 * min,
  updated_ms: now - 5 * min,
  log: [{ at_ms: now - 5 * min, text: "Empezó" }],
  ...extra,
});

const work = (key: string, phase: string, steps: [string, string][]) => ({
  key: `task-${key}`,
  phase,
  steps: steps.map(([text, state]) => ({ text, state })),
  checked: [] as string[],
  unchecked: [] as string[],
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
    task("t8", "Un tablero con las ventas del año", "trabajando", "principal", {
      work: work("tablero", "working", [
        ["Buscar las ventas de cada mes", "done"],
        ["Hacer las gráficas", "done"],
        ["Escribir qué cambió y por qué", "now"],
        ["Verlo como lo verás tú", "next"],
      ]),
    }),
    task("t3", "Ronda de la tarde", "detenida", "rondas", { due_ms: now + 4 * 60 * min }),
    task("t4", "Ordenar la carpeta de descargas", "resuelta", "principal", {
      work: {
        ...work("descargas", "over", [["Separar por tipo", "done"]]),
        checked: ["Abrí la carpeta: 40 archivos en 5 grupos"],
        unchecked: ["Dos archivos que no abren"],
      },
    }),
    task("t5", "Revisar los enlaces rotos", "cerrada", "lecturas"),
    // What the server makes for an approval: the page lists the item `p1`, and neither of these.
    task("t6", "Visto bueno: bash", "listo_para_ti", "principal", { aside: true, pending: ["p1"] }),
    task("t7", "Visto bueno: exec", "resuelta", "principal", { aside: true }),
  ],
  suggestions: [
    {
      id: 1,
      title: "Un índice para tus notas",
      why: "Hoy buscas a mano",
      prompt: "Haz un índice de mis notas de lectura,\npor tema y por fecha.",
      channel: "lecturas",
    },
    { id: 2, title: "Limpiar las descargas", why: "Hay 40 archivos viejos", prompt: "Dime qué archivos de Descargas ya no uso.", channel: "principal" },
  ] as { id: number; title: string; why: string; prompt: string; channel: string; on?: "next" | "working" }[],
};

// The connections: the catalog's own words, and made up servers of it in each state.
type McpList = z.infer<typeof McpListSchema>;

const entry = (
  name: string,
  title: string,
  description: string,
  needs: McpEntry["needs"],
  line: string,
  where: string | null = null,
): McpEntry => ({
  name,
  title,
  description,
  needs,
  where,
  waiting: null,
  lines: [`${name}  ${title}: ${description}`, line],
  installed: false,
});

const tool = (name: string, description: string, extra: Partial<McpServer["tools"][number]> = {}) => ({
  name,
  description,
  free: false,
  flagged: false,
  read_only: false,
  means: "pregunta",
  ...extra,
});

/** `e` as its approval leaves it: on, or off until it has what it needs. */
const installed = (e: McpEntry, extra: Partial<McpServer> = {}): McpServer => ({
  name: e.name,
  title: e.title,
  catalog: e.name,
  needs: e.needs,
  update: false,
  state: e.needs ? "needs sign-in" : "activo",
  on: !e.needs,
  confirmed: true,
  remote: e.needs === "sign_in" || e.needs === "chat",
  signs_in: e.needs === "sign_in" || e.needs === "chat",
  account: /^(gmail|google-)/.test(e.name) ? "google/" : null,
  source: e.lines[1] ?? "",
  hosts: `${e.name}.example.com`,
  description: e.description,
  tools: [],
  last_error: null,
  watch: null,
  ...extra,
});

const mcp: McpList = {
  servers: [],
  catalog: [
    entry(
      "notion",
      "Notion",
      "El servidor remoto de Notion: busca, lee y edita las páginas y bases de datos del espacio de trabajo con el que inicias sesión en tu navegador.",
      "sign_in",
      "remoto: https://mcp.notion.com/mcp · no instalado",
    ),
    entry(
      "tavily",
      "Búsqueda web (Tavily)",
      "El servidor de Tavily: busca en la web y lee páginas con la API de Tavily, que ve cada búsqueda y cada página pedida.",
      "key",
      "tavily-mcp@0.2.22 · no instalado",
      "app.tavily.com: entra y copia tu API key (empieza por tvly-). Plan gratis: 1.000 créditos al mes; una búsqueda cuesta 1 o 2.",
    ),
    entry(
      "linear",
      "Linear",
      "El servidor remoto de Linear: busca, lee, crea y actualiza incidencias, proyectos y comentarios del espacio de trabajo con el que inicias sesión.",
      "sign_in",
      "remoto: https://mcp.linear.app/mcp · no instalado",
    ),
    entry(
      "gmail",
      "Gmail",
      "El servidor de Gmail de Google: busca, lee, redacta, envía y etiqueta el correo de la cuenta de Google con la que inicias sesión.",
      "sign_in",
      "remoto: https://gmailmcp.googleapis.com/mcp/v1 · no instalado",
    ),
    entry(
      "google-calendar",
      "Google Calendar",
      "El servidor de Calendar de Google: lista, busca, crea y responde los eventos de la cuenta de Google con la que inicias sesión.",
      "sign_in",
      "remoto: https://calendarmcp.googleapis.com/mcp/v1 · no instalado",
    ),
    entry(
      "google-drive",
      "Google Drive",
      "El servidor de Drive de Google: busca, lee, crea, comparte y actualiza los archivos de la cuenta de Google con la que inicias sesión.",
      "chat",
      "remoto: https://drivemcp.googleapis.com/mcp/v1 · no instalado",
    ),
    entry(
      "github",
      "GitHub",
      "El servidor remoto de GitHub: lee y actúa en repositorios, issues y pull requests con lo que permite tu token de acceso personal.",
      "key",
      "remoto: https://api.githubcopilot.com/mcp/ · no instalado",
      "github.com/settings/personal-access-tokens: crea un token y cópialo.",
    ),
    entry(
      "stripe",
      "Stripe",
      "El servidor remoto de Stripe: lee y actúa en la cuenta o el entorno de pruebas de Stripe con el que inicias sesión, con los permisos que le das.",
      "sign_in",
      "remoto: https://mcp.stripe.com · no instalado",
    ),
    entry(
      "atlassian",
      "Atlassian (Jira y Confluence)",
      "El servidor remoto de Atlassian: busca, lee y edita tareas de Jira y páginas de Confluence del sitio con el que inicias sesión.",
      "sign_in",
      "remoto: https://mcp.atlassian.com/v2/mcp · no instalado",
    ),
    entry(
      "playwright",
      "Playwright (un navegador web)",
      "Un Chromium sin ventana que abre páginas web públicas, las lee y actúa en ellas.",
      null,
      "@playwright/mcp@0.0.86 · no instalado",
    ),
  ],
};

/** Sets catalog entry `e` aside for the person's yes, as the server does. */
function propose(e: McpEntry) {
  e.waiting = `mcp-${e.name}`;
  aside(e.waiting, "mcp", `add the remote MCP server «${e.name}»: ${e.description}`, {
    reason: "la persona lo pidió del catálogo de Clio",
    rows: [
      { kind: "head", text: `add the remote MCP server «${e.name}»: ${e.description}` },
      { kind: "text", text: e.lines[1] ?? "" },
      { kind: "text", text: "The server sees what each tool call sends it." },
    ],
  });
}

const aside = (id: string, kind: string, what: string, extra: object) =>
  pending.items.push({
    ...structuredClone(pending.items[0]!),
    id,
    tool: kind,
    class: kind,
    what,
    created_ms: now,
    expires_ms: now + 24 * 60 * min,
    digest: `d-${id}`,
    ...extra,
  });

const entryOf = (name: string) => mcp.catalog.find((e) => e.name === name)!;
for (const [name, extra] of [
  [
    "notion",
    {
      needs: null,
      on: true,
      state: "activo",
      last_error: "2026-12-23 09:40 UTC call notion-search failed: clio-bridge: could not reach the server (ENOTFOUND)",
      tools: [
        tool("notion-search", "Busca en el espacio de trabajo.", { free: true, read_only: true }),
        tool("notion-fetch", "Lee una página o una base de datos.", { free: true, read_only: true }),
        tool("notion-update-page", "Cambia el contenido o las propiedades de una página."),
      ],
      watch: { on: false, person: "", places: [], failing_ms: null },
    },
  ],
  ["gmail", {}],
  ["google-calendar", {}],
  ["linear", { last_error: "2026-12-23 10:12 UTC refresh refused: its sign-in could not be renewed" }],
  [
    "tavily",
    {
      needs: null,
      on: true,
      state: "activo",
      tools: [
        tool("tavily-search", "Busca en la web.", { free: true, read_only: true }),
        tool("tavily-extract", "Lee las páginas que se le piden.", { flagged: true, read_only: true }),
      ],
    },
  ],
] as const) {
  entryOf(name).installed = true;
  mcp.servers.push(installed(entryOf(name), structuredClone(extra) as Partial<McpServer>));
}
propose(entryOf("stripe"));

/** How the sign-ins on the pasted way go, by server: gone once the address came. */
const pasting: Record<string, z.infer<typeof LoginStateSchema>> = {};
/** The sign-ins begun the other way: each ends well as it is asked for. */
const begun = new Set<string>();
const BACK = "http://127.0.0.1:47823/callback";
const CLIOS = "https://clio.example.com/google/callback";

/** What there is to choose from to be told of new tasks, and the job that says it. */
const watchOptions = {
  people: ["Ana", "Bruno", "Carla", "Diego", "Elena", "Fabio", "Gala", "Hugo", "Inés", "Joel", "Karim", "Lía", "Mateo", "Zoe"].map(
    (name) => ({ id: name.toLowerCase(), name }),
  ),
  places: [
    { id: "d1", prop: "p1", name: "Proyectos · Encargado", task: true },
    { id: "d1", prop: "p2", name: "Proyectos · Revisa", task: true },
    { id: "d2", prop: "p1", name: "作業 · 担当", task: false },
  ],
};
let watchJob = { running: false, said: null as string | null, error: null };

/** What the connections answer besides their list: `null`, it is not theirs. */
function mcpAnswer(method: string, path: string, body: Record<string, unknown>): unknown {
  const drop = (id: string) => {
    pending.items = pending.items.filter((i) => i.id !== id);
    const e = mcp.catalog.find((x) => x.waiting === id);
    if (e) e.waiting = null;
    return e;
  };
  const answer = path.match(/^\/api\/pending\/([^/]+)\/(reject|secret)$/);
  if (path === "/api/pending/approve") {
    const done = (body.items as { id: string }[]).map(({ id }) => {
      const what = pending.items.find((i) => i.id === id)?.always;
      if (body.always && what) pending.learned.push({ id: `k-${id}`, what });
      const e = drop(id);
      if (e) {
        e.installed = true;
        mcp.servers.push(installed(e));
      }
      return { id, said: "hecho" };
    });
    return { done, window: null };
  }
  if (path === "/api/learned/forget") {
    pending.learned = pending.learned.filter((k) => k.id !== body.id);
    return { said: "hecho" };
  }
  if (path === "/api/parts/mcp/add") {
    const e = entryOf(String(body.name));
    if (!e.waiting) propose(e);
    return { said: `apartado ${e.waiting}`, id: e.waiting, rows: [] };
  }
  if (path === "/api/parts/mcp/client") {
    for (const x of [...mcp.servers, ...mcp.catalog]) if (x.needs === "chat") x.needs = "sign_in";
    return { said: "guardado: ya puedes iniciar sesión en Google" };
  }
  const ready = (s: McpServer) => Object.assign(s, { needs: null, on: true, state: "activo", last_error: null });
  if (answer) {
    const s = mcp.servers.find((x) => answer[1] === `key-${x.name}`);
    drop(answer[1] ?? "");
    if (s && answer[2] === "secret") ready(s);
    return { said: "hecho" };
  }
  const back = path.match(/^\/api\/parts\/mcp\/([^/]+)\/login\/address$/)?.[1];
  if (back) {
    const given = String(body.address ?? "");
    const error = given
      ? `that is not the address the browser stopped at (it starts with ${BACK}): nothing was stored`
      : "nothing was pasted: nothing was stored";
    if ([BACK, CLIOS].some((b) => given.startsWith(`${b}?`))) {
      delete pasting[back];
      begun.add(back);
    } else pasting[back] = { running: false, waits: false, note: null, url: null, said: null, error, kind: given && "wrong-address" };
    return { said: "recibida: Clio la comprueba ahora" };
  }
  const [, name, verb] = path.match(/^\/api\/parts\/mcp\/([^/]+)(?:\/([a-z]+))?$/) ?? [];
  const s = mcp.servers.find((x) => x.name === name);
  if (!s) return null;
  if (!verb) {
    const rows = s.tools.map((x) => ({ kind: "text", text: `${x.name}: ${x.description}` }));
    return {
      lines: [`«${s.name}»: ${s.description}`, `estado: ${s.state}`, s.source, `host: ${s.hosts}`],
      logs: s.last_error ? [s.last_error] : [],
      confirm: { rows: [{ kind: "head", text: `Las ${rows.length} herramientas de «${s.name}»` }, ...rows], digest: "d" },
    };
  }
  if (verb === "watch" && s.watch) {
    if (method === "GET") {
      const now = watchJob;
      watchJob = { ...now, running: false };
      return now;
    }
    if (body.on === false) s.watch.on = false;
    else if (body.on) {
      const chosen = (body.places as typeof watchOptions.places) ?? watchOptions.places.filter((p) => p.task);
      const places = chosen.map((p, i) => ({ ...p, yours: i ? 0 : 23 }));
      Object.assign(s.watch, { on: true, person: body.person ?? "ana", places });
    }
    watchJob = { running: true, said: body.on ? "" : JSON.stringify(watchOptions), error: null };
    return { said: "hecho" };
  }
  if (method === "GET") {
    if (pasting[s.name]) return pasting[s.name];
    if (!begun.delete(s.name)) return { running: false, waits: false, note: null, url: null, said: null, error: null, kind: null };
    ready(s);
    return { running: false, waits: false, note: null, url: null, said: `«${s.name}» está activo.`, error: null, kind: null };
  }
  if (verb === "login" && s.needs === "key") {
    const id = `key-${s.name}`;
    aside(id, "secret", id, { reason: null, rows: null, secret: { name: id, dest: `mcp:${s.hosts}`, why: "Its key." } });
    return { said: "pide su llave", id };
  }
  if (verb === "login" && (body.pasted || s.account)) {
    // Google's comes back by Clio's own page; another's stops at an address of this machine.
    const redirect = encodeURIComponent(s.account ? CLIOS : BACK);
    const url = `https://${s.hosts}/authorize?client_id=x&redirect_uri=${redirect}&state=${"y".repeat(80)}`;
    const note = `Sign in to «${s.name}» at ${s.hosts}: open this address in a browser, and paste in the box the whole address it ends on (it starts with ${BACK}; the page may not load).\n${url}`;
    pasting[s.name] = { running: true, waits: true, note, url, said: null, error: null, kind: null };
  } else if (verb === "login") begun.add(s.name);
  if (verb === "remove") {
    mcp.servers.splice(mcp.servers.indexOf(s), 1);
    entryOf(s.name).installed = false;
  } else if (verb === "confirm") for (const x of s.tools) x.flagged = false;
  else if (verb === "mode") for (const x of s.tools) x.free = x.name === body.tool ? body.mode === "allow" : x.free;
  else if (verb === "logout") Object.assign(s, { needs: "sign_in", on: false });
  else if (verb !== "login") s.on = verb === "on";
  return { said: "hecho" };
}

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
    waiting: 3,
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
    history: [{ head: "ayer 10:00 a 11:00", acts: ["bash · npm test"] }],
    box: "Bypass deja pasar todo sin preguntar.",
    keeps: "Los secretos siguen preguntando.",
    judge: true,
  },
  "/api/grant": {
    line: "La ventana está abierta.",
    open: { ends_ms: now + 38 * min },
    hours: 1,
    judge: true,
    windows: [{ head: "hoy 08:00 a 09:00", acts: [] }],
  },
  "/api/keys": {
    provider: "mock",
    model: "modelo-de-prueba",
    vault: true,
    own: { session: true, skills: 12 },
    own_on: false,
    connectors: [
      {
        name: "prueba",
        provider: "mock",
        prefix: "mk-",
        key: true,
        terminal: false,
        models: ["modelo-de-prueba"],
        chosen: "modelo-de-prueba",
      },
    ],
  },
  "/api/vault": {
    state: "open",
    sealed: true,
    can_seal: true,
    outdated: false,
    secrets: [{ name: "correo", dest: ["http_fetch:mail.example.com"], active: true }],
  },
  "/api/doctor": {
    made_ms: now - 2 * min,
    report: {
      ok: true,
      pass: 1,
      warn: 1,
      fail: 0,
      host_script: null,
      jail: { available: true, checks: [] },
      checks: [
        { level: "warn", message: "Un aviso de prueba", hint: "clio doctor" },
        { level: "pass", message: "La configuración se lee", hint: null },
      ],
    },
  },
  "/api/actions": {
    total: 1,
    entries: [
      {
        at_ms: now - 5 * min,
        run: "r-demo",
        tool: "bash",
        outcome: "ok",
        what: "ls build/",
        exit_code: 0,
        network: false,
        second: null,
      },
    ],
  },
  "/api/runs": { runs: [] },
  "/api/rounds": {
    setting: ["Una ronda cada 4 horas"],
    next_ms: now + 90 * min,
    rounds: [
      {
        start_ms: now - 150 * min,
        ms: 42_000,
        by: "timer",
        run: "r-demo-3",
        outcome: "2 thing(s) found, 1 told",
        notices: ["Hay dos notas nuevas en Lecturas."],
        aside: 1,
        raw: null,
      },
      {
        start_ms: now - 390 * min,
        ms: 18_000,
        by: "person",
        run: null,
        outcome: "nothing to tell",
        notices: [],
        aside: 0,
        raw: null,
      },
    ],
  },
  "/api/parts/round": { running: false, said: null, error: null },
  "/api/parts/wakes": {
    wakes: [
      {
        id: "w1",
        line: "w1 · mirar el envío · 2026-12-24 09:00 · esperando · «Principal»",
        waiting: true,
        at_ms: now + 20 * 60 * min,
        note: "Mirar si ya llegó el paquete.",
      },
    ],
  },
  "/api/parts/away": {
    off: false,
    lines: [
      "09:12 · resume · corrida r-demo-4 · done · 3 turno(s) · 2 min 10 s",
      "  El borrador del informe quedó listo para que lo leas.",
      "02:30 · wake w0 · corrida r-demo-5 · done · 1 turno(s) · 40 s",
      "",
      "avisos:",
      "  09:14 Clio went on by herself (resume): El borrador del informe quedó listo para que lo leas.",
    ],
  },
  "/api/parts/mcp": mcp,
  "/api/browsers": { browsers: [{ id: "a1b2c3", name: "Google Chrome · macOS", on: true, paused: false, old: false }] },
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
  "/api/parts/services": {
    services: [
      {
        name: "copia-de-notas",
        description: "Guarda una copia de tus notas cada noche",
        enabled: true,
        off: null,
        version: 1,
        versions: 1,
        failures: 0,
        run: { running: false, said: null, error: null },
      },
    ],
    lines: ["copia-de-notas [on] · every day at 02:00 · next 02:00 · last: 02:00 ok 4 s"],
    timer: true,
  },
  "/api/config": {
    error: null,
    connectors: [],
    // Every section's name, as many as the menu of Ajustes has to hold.
    sections: [
      ...["model", "mode", "limits", "approvals"].map((id) => ({ id, fields: [field("enabled", true)] })),
      { id: "jev", fields: [field("enabled", true, true), field("memory", true)] },
      { id: "away", fields: [field("enabled", true)] },
      { id: "hours", fields: [{ ...field("work", "08:00-18:00"), kind: "text", default: "08:00-18:00" }] },
      { id: "round", fields: [field("connectors", true)] },
      { id: "review", fields: [field("enabled", true)] },
      { id: "subagent", fields: [{ ...field("max_parallel", 3), kind: "int", default: 3 }] },
      ...["session", "memory", "skills", "ui", "web", "workspace"].map((id) => ({ id, fields: [field("enabled", true)] })),
    ],
  },
};

/** The conversations of the documents and the tasks: in no list of channels. */
const talks = [
  channel("doc-plan-de-viaje", "Plan de viaje", "", 19),
  channel("doc-carta", "Carta de bienvenida", "", 3),
  channel("task-tablero", "Un tablero con las ventas del año", "", 5),
  channel("task-descargas", "Ordenar la carpeta de descargas", "", 5),
];
messages["task-tablero"] = [msg("w1", "clio", "Encontré las ventas de los doce meses. Marzo no tiene cifras de la segunda semana.", 6)];
messages["task-descargas"] = [msg("w2", "clio", "Separé los 40 archivos en 5 grupos. Dos no abren.", 90)];
messages["doc-plan-de-viaje"] = [msg("d1", "clio", "Escribí el plan con los precios de esta semana. ¿Le sumo un día en la costa?", 90)];
messages["doc-carta"] = [msg("d2", "note", "No pude terminar esto", 2)];

/** The documents, each with the text of its versions. Clio answers a comment 5 s after it. */
const docs: (Doc & { texts: Record<number, string> })[] = [
  {
    id: "plan-de-viaje",
    title: "Plan de viaje",
    channel: "principal",
    talk: "doc-plan-de-viaje",
    writing: false,
    rev: 2,
    versions: [
      { n: 1, by: "clio", at_ms: now - 90 * min },
      { n: 2, by: "person", at_ms: now - 30 * min },
    ],
    comments: [
      {
        id: 1,
        quote: "3 de febrero",
        nth: 0,
        text: "¿Hay algo más barato una semana después?",
        at_ms: now - 20 * min,
        replies: [{ by: "clio", text: "Sí: el **10 de febrero** el vuelo cuesta 80 menos. ¿Lo cambio?", at_ms: now - 19 * min }],
        done: false,
      },
    ],
    suggestions: [
      { id: 1, by: "clio", old: "- comprar los pasajes", new: "- comprar los pasajes, antes del viernes", at_ms: now - 18 * min, gone: false },
      { id: 2, by: "clio", old: "Un texto que ya no está.", new: "Otro texto.", at_ms: now - 18 * min, gone: false },
    ],
    body: "",
    working: false,
    texts: {
      1: "Salimos el **3 de febrero** y volvemos el 12.\n\n## Qué falta\n\n- comprar los pasajes\n",
      2: "Salimos el **3 de febrero** y volvemos el 12. El hotel ya está reservado.\n\n## Qué falta\n\n- comprar los pasajes\n- pedir los días en el trabajo\n\n## Costos\n\n| Cosa | Precio |\n| --- | ---: |\n| Vuelo | 300 |\n| Hotel | 420 |\n\n> Los precios son de esta semana.\n\n## Los días\n\nLlegamos de noche y dormimos cerca de la estación.\n\n### La ciudad\n\nDos días a pie: el mercado, el puerto y el museo.\n\n### La montaña\n\nUn tren a las 8:00 y otro de vuelta a las 17:30. Si llueve, el museo queda para ese día.\n\n## Dudas\n\n1. ¿Hace falta seguro?\n2. ¿Quién cuida las plantas?\n",
    },
  },
  // Its author could not write it: «Intentar otra vez» brings it 6 s later.
  {
    id: "carta",
    title: "Carta de bienvenida",
    channel: "principal",
    talk: "doc-carta",
    writing: true,
    rev: 0,
    versions: [],
    comments: [],
    suggestions: [],
    body: "",
    working: false,
    texts: {},
  },
  // An old one: its conversation is gone.
  {
    id: "receta",
    title: "Receta de pan",
    channel: "lecturas",
    talk: null,
    writing: false,
    rev: 1,
    versions: [{ n: 1, by: "clio", at_ms: now - 40 * 24 * 60 * min }],
    comments: [],
    suggestions: [],
    body: "",
    working: false,
    texts: { 1: "Harina, agua, sal y tiempo.\n" },
  },
];

function docsAnswer(method: string, path: string, body: Record<string, unknown>): Response | undefined {
  if (path === "/api/artifacts") {
    const line = (d: Doc) => {
      const v = d.versions.at(-1) ?? { n: 0, by: "clio", at_ms: now };
      const open = d.comments.filter((c) => !c.done).length;
      return { id: d.id, title: d.title, at_ms: v.at_ms, version: v.n, by: v.by, comments: open, working: d.working, writing: d.writing, talk: d.talk };
    };
    return json(200, { docs: docs.map(line) });
  }
  const [, id, verb = "", n = "", what = ""] = path.match(/^\/api\/artifacts\/([^/]+)(?:\/([a-z]+))?(?:\/(\d+|all))?(?:\/([a-z]+))?$/) ?? [];
  const d = docs.find((x) => x.id === id);
  if (!id) return undefined;
  if (!d) return json(404, { error: "ese documento ya no está" });
  const last = () => d.versions.at(-1)?.n ?? 0;
  const says = () => d.texts[last()] ?? "";
  const gone = (old: string) => says().split(old).length !== 2;
  const put = (by: "clio" | "person", text: string) => {
    d.versions.push({ n: last() + 1, by, at_ms: Date.now() });
    d.texts[last()] = text;
    d.rev++;
  };
  const tell = (c: Doc["comments"][number]) => {
    d.working = true;
    setTimeout(() => {
      d.working = false;
      c.replies.push({ by: "clio", text: "Listo: lo cambié.", at_ms: Date.now() });
      if (c.quote) put("clio", d.texts[last()]!.replace(c.quote, `${c.quote} (revisado)`));
    }, 5000);
  };
  const c = d.comments.find((x) => x.id === Number(n));
  const text = String(body.text ?? "");
  if (verb === "v") return json(200, { body: d.texts[Number(n)] });
  if (verb === "save" || verb === "restore") {
    if (body.rev !== d.rev) return json(409, { error: "el documento cambió mientras tanto" });
    put("person", verb === "save" ? String(body.body) : d.texts[Number(body.n)]!);
  } else if (verb === "suggest") {
    if (body.rev !== d.rev) return json(409, { error: "el documento cambió mientras tanto" });
    const next = Math.max(0, ...d.suggestions.map((s) => s.id)) + 1;
    const mine = (body.items as { old: string; new: string }[]).map((s, k) => ({ ...s, id: next + k, by: "person" as const, at_ms: Date.now(), gone: false }));
    d.suggestions = [...d.suggestions.filter((s) => s.by === "clio" || gone(s.old)), ...mine];
  } else if (verb === "suggestions") {
    const these = d.suggestions.filter((s) => (n === "all" ? what === "drop" || !gone(s.old) : s.id === Number(n)));
    if (what === "accept") {
      if (!these.length || these.some((s) => gone(s.old))) return json(409, { error: "ese texto ya cambió" });
      put(these[0]!.by, swapped(says(), these));
    }
    d.suggestions = d.suggestions.filter((s) => !these.includes(s));
  } else if (verb === "again") {
    d.working = true;
    setTimeout(() => {
      Object.assign(d, { working: false, writing: false });
      put("clio", "Hola, y bienvenida.\n\n## El primer día\n\nTe esperamos a las 9:00.\n\n## La primera semana\n\nLees, preguntas y conoces a todos.\n");
    }, 6000);
  } else if (verb === "rename") d.title = String(body.title);
  else if (verb === "delete") {
    docs.splice(docs.indexOf(d), 1);
    return json(200, { said: "ok" });
  } else if (verb === "comments" && !c) {
    const made = { id: (d.comments.at(-1)?.id ?? 0) + 1, quote: String(body.quote), nth: Number(body.nth), text, at_ms: Date.now(), replies: [], done: false };
    d.comments.push(made);
    tell(made);
  } else if (c && what === "reply") {
    c.replies.push({ by: "person", text, at_ms: Date.now() });
    c.done = false;
    tell(c);
  } else if (c && what === "send") tell(c);
  else if (c && what === "done") c.done = body.done !== false;
  else if (c && what === "delete") d.comments.splice(d.comments.indexOf(c), 1);
  else if (method !== "GET") return json(404, { error: "no existe" });
  const { texts, ...rest } = d;
  return json(200, { ...rest, suggestions: d.suggestions.map((s) => ({ ...s, gone: gone(s.old) })), body: texts[last()] ?? "" });
}

const notices: { channel: string; name: string; text: string; alert: boolean; doc?: string; task?: string }[] = [];
Object.assign(globalThis, {
  notice: (channel: string, text: string, alert = false) =>
    notices.push({
      channel,
      name: [...channels, ...talks].find((c) => c.key === channel)?.name ?? "Clio",
      text,
      alert,
      doc: docs.find((d) => d.talk === channel)?.id,
      task: tasks.tasks.find((x) => "work" in x && (x.work as { key: string }).key === channel)?.id,
    }),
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
  // The rules of the client's file are the server's; here, whatever starts as JSON will do.
  if (path === "/api/parts/mcp/client" && !String(body.file ?? "").startsWith("{"))
    return json(422, { error: "client_file: it is not JSON", kind: "client-file" });
  const connection = mcpAnswer(method, path, body);
  if (connection) return json(200, connection);
  const its = docsAnswer(method, path, body);
  if (its) return its;
  const idea = path.match(/^\/api\/tasks\/ideas\/(\d+)\/(start|hide)$/);
  if (method === "POST" && idea) {
    const at = tasks.suggestions.findIndex((s) => s.id === Number(idea[1]));
    if (at < 0) return json(422, { error: "no existe" });
    const its = tasks.suggestions[at];
    if (its && idea[2] === "start") {
      if (!its.on) liveOf(its.channel).queue.push({ id: `idea:${its.id}`, text: "", at: Date.now(), idea: its });
      its.on ??= "next";
      return json(200, { channel: its.channel });
    }
    tasks.suggestions.splice(at, 1);
    return json(200, { said: "la idea quedó oculta" });
  }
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
  const ch = m && [...channels, ...talks].find((c) => c.key === decodeURIComponent(m[1] ?? ""));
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
        l.queue.push({ id, text, at: Date.now() });
      }
      return json(200, { turn: l.turn + 1, seq: l.seq, ...state() });
    }
    case "GET events": {
      step(ch.key, l);
      const after = Number(url.searchParams.get("after") ?? 0);
      const waiting = l.queue.map((q) => ({ client_id: q.id, text: q.text, at_ms: q.at }));
      return json(200, { events: l.events.filter((e) => e.seq > after), gap: false, queued: waiting.length, waiting, ...state() });
    }
    case "POST stop": {
      const dropped = l.queue.splice(0).length;
      const stopped = l.words.length > 0;
      if (stopped) {
        l.words = [];
        over(ch.key, l, "stopped");
      }
      return json(200, { stopped, dropped });
    }
    case "POST new": {
      const { running } = state();
      if (running) return json(409, { error: "Clio está trabajando en este canal: espera a que termine o párala" });
      const all = messages[ch.key] ?? [];
      if (all.length && all.at(-1)?.role !== "separator") {
        all.push(msg(`new:${l.seq}`, "separator", "sesión nueva", 0));
        push(l, { kind: "turn_end", turn: null });
      }
      return json(200, { said: "ok" });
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
