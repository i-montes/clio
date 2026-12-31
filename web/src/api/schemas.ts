import { z } from "zod";

// The page's CSP allows no `eval`: zod would otherwise try `Function("")` to compile its
// checks, and the browser would report each try as a violation.
z.config({ jitless: true });

// Every answer of `clio web`'s API. One that does not fit is an error on the page, never half
// the data.

export const LoginSchema = z.object({
  csrf: z.string().regex(/^[0-9a-f]{64}$/),
});

export const OkSchema = z.object({ ok: z.literal(true) });

export const DoctorSchema = z.object({
  ok: z.number().int().nonnegative(),
  warn: z.number().int().nonnegative(),
  fail: z.number().int().nonnegative(),
  issues: z.array(
    z.object({
      level: z.enum(["warn", "fail"]),
      msg: z.string(),
      hint: z.string().nullable(),
    }),
  ),
});

export const StateSchema = z.object({
  version: z.string(),
  language: z.enum(["es", "en"]),
  config_error: z.string().nullable(),
  /** What a new Clio lacks before she can answer: the page asks for it first (`pages/welcome`). */
  setup: z.enum(["vault", "model"]).nullable().default(null),
  /** Her first conversation is not over. */
  first_day: z.boolean().default(false),
  mode: z.enum(["host", "copy"]).nullable(),
  provider: z.string().nullable(),
  model: z.string().nullable(),
  vault: z.enum(["missing", "stopped", "locked", "open"]),
  vault_outdated: z.boolean(),
  bypass: z.object({ since_ms: z.number() }).nullable(),
  window: z.object({ ends_ms: z.number() }).nullable(),
  waiting: z.number().int().nonnegative(),
  doctor: DoctorSchema.nullable(),
  /** The page's tailnet address, to open it on another device (never with a code). */
  tailnet: z.string().nullable().default(null),
});

export type State = z.infer<typeof StateSchema>;
export type Doctor = z.infer<typeof DoctorSchema>;

const Words = z.object({ es: z.string(), en: z.string() });

export const FieldSchema = z.object({
  name: z.string(),
  kind: z.enum([
    "bool",
    "int",
    "float",
    "text",
    "choice",
    "multi",
    "command",
    "provider",
    "model",
  ]),
  optional: z.boolean(),
  sensitive: z.boolean(),
  unit: z
    .enum(["micro_usd", "seconds", "minutes", "hours", "tokens", "bytes", "ratio"])
    .nullable(),
  default: z.unknown(),
  value: z.unknown(),
  label: Words,
  help: Words,
  choices: z.array(z.string()).optional(),
  min: z.number().optional(),
  max: z.number().optional(),
  set: z.boolean().optional(),
});

export const ConnectorSchema = z.object({
  provider: z.string(),
  name: z.string(),
  blocked: z.string().nullable(),
  models: z.array(z.string()),
  catalog: z.boolean(),
  chosen: z.string(),
});

export const ConfigSchema = z.object({
  error: z.string().nullable(),
  sections: z.array(z.object({ id: z.string(), fields: z.array(FieldSchema) })),
  connectors: z.array(ConnectorSchema),
});

export type Field = z.infer<typeof FieldSchema>;
export type Connector = z.infer<typeof ConnectorSchema>;
export type Config = z.infer<typeof ConfigSchema>;

// ---- Estado (read only) ----

const Ms = z.number().int();

export const DoctorReportSchema = z.object({
  made_ms: Ms.nullable(),
  report: z
    .object({
      ok: z.boolean(),
      pass: z.number().int().nonnegative(),
      warn: z.number().int().nonnegative(),
      fail: z.number().int().nonnegative(),
      host_script: z.string().nullable(),
      jail: z
        .object({
          available: z.boolean(),
          reason: z.string().optional(),
          launcher: z.string().nullable().optional(),
          checks: z.array(
            z.object({
              name: z.string(),
              passed: z.boolean(),
              detail: z.string(),
            }),
          ),
        })
        .nullable(),
      checks: z.array(
        z.object({
          level: z.enum(["pass", "warn", "fail"]),
          message: z.string(),
          hint: z.string().nullable(),
        }),
      ),
    })
    .nullable(),
});

const RowSchema = z.object({
  kind: z.enum(["head", "label", "text", "warn"]),
  text: z.string(),
});

export const PendingItemSchema = z.object({
  id: z.string(),
  run: z.string(),
  tool: z.string(),
  class: z.string(),
  reason: z.string().nullable(),
  what: z.string(),
  rows: z.array(RowSchema).nullable(),
  secret: z
    .object({ name: z.string(), dest: z.string(), why: z.string() })
    .nullable(),
  suspect: z.boolean(),
  keeps: z.string().nullable(),
  /** What «and ask no more for…» would be about, in the server's words; `null` where Clio asks each time (S-95). */
  always: z.string().nullable(),
  created_ms: Ms,
  expires_ms: Ms,
  /** What the page showed, bound: a yes sends it back, and runs nothing if the item changed. */
  digest: z.string(),
  /** The channel whose session waits for it; none for a run outside every channel. */
  channel: z.string().nullish(),
});

export const PendingSchema = z.object({
  items: z.array(PendingItemSchema),
  interrupted: z.array(z.object({ id: z.string(), line: z.string() })),
  /** What the person's yeses taught: Clio no longer asks before it. */
  learned: z.array(z.object({ id: z.string(), what: z.string() })),
  /** The hours a yes with the window's option is worth; `null` when none would open now. */
  window_hours: z.number().int().positive().nullable(),
  /** What a yes does, as the chat's box says it: for a clean session, and for a suspect one. */
  yes_says: z.object({ clean: z.string(), suspect: z.string() }),
});

/** A yes: what each item did, and the window it opened. */
export const ApprovedSchema = z.object({
  done: z.array(
    z.object({
      id: z.string(),
      said: z.string().optional(),
      error: z.string().optional(),
    }),
  ),
  window: z.object({ ends_ms: Ms }).nullable(),
});

export const ActionsSchema = z.object({
  total: z.number().int().nonnegative(),
  entries: z.array(
    z.object({
      at_ms: Ms,
      run: z.string(),
      tool: z.string(),
      outcome: z.string(),
      what: z.string(),
      exit_code: z.number().int().nullable(),
      network: z.boolean(),
      second: z.string().nullable(),
    }),
  ),
});

export const RunsSchema = z.object({
  runs: z.array(
    z.object({
      id: z.string(),
      status: z.string(),
      label: z.string(),
      ending: z.string().nullable(),
      files: z.number().int().nonnegative(),
      instruction: z.string(),
      workspace: z.string(),
      created_ms: Ms.nullable(),
    }),
  ),
});

export const RoundsSchema = z.object({
  setting: z.array(z.string()),
  next_ms: Ms.nullable(),
  rounds: z.array(
    z.object({
      start_ms: Ms,
      ms: z.number().int().nonnegative(),
      by: z.enum(["person", "timer"]),
      run: z.string().nullable(),
      outcome: z.string(),
      notices: z.array(z.string()),
      aside: z.number().int().nonnegative(),
      raw: z.string().nullable(),
    }),
  ),
});

const HistorySchema = z.array(
  z.object({ head: z.string(), acts: z.array(z.string()) }),
);

export const GrantSchema = z.object({
  line: z.string(),
  open: z.object({ ends_ms: Ms }).nullable(),
  hours: z.number().int().nonnegative(),
  judge: z.boolean(),
  windows: HistorySchema,
});

export const BypassSchema = z.object({
  line: z.string(),
  on: z.object({ since_ms: Ms }).nullable(),
  history: HistorySchema,
  /** The `/bypass on` box's own words: what it lets through, and what still asks. */
  box: z.string(),
  keeps: z.string(),
  judge: z.boolean(),
});

const Caps = z.object({
  cost_micro_usd: z.number().int().nullable(),
  steps: z.number().int().nullable(),
});

/** A sum of the register (`clio usage --json`). Not `int()`: Clio's counters may be past 2^53. */
const Spent = z.object({
  messages: z.number(),
  /** How many of them have no known price: the value lacks them. */
  unpriced_messages: z.number(),
  value_micro_usd: z.number(),
  paid_micro_usd: z.number(),
  input_tokens: z.number(),
  output_tokens: z.number(),
  cache_read_tokens: z.number(),
  cache_write_tokens: z.number(),
});
export type Spent = z.infer<typeof Spent>;

export const UsageSchema = z.object({
  host: z.boolean(),
  today: z
    .object({ cost_micro_usd: z.number().int(), steps: z.number().int() })
    .nullable(),
  caps: Caps,
  run: Caps,
  /** In local days; the splits are this month's, and `days` the last 30 that have something. */
  spend: z.object({
    today: Spent,
    last_7_days: Spent,
    month: Spent,
    by_source: z.record(z.string(), Spent),
    by_model: z.record(z.string(), Spent),
    days: z.record(z.string(), Spent),
  }),
});

/** The board (`/api/tasks`): the open tasks, those waiting for the person first. */
export const TasksSchema = z.object({
  tasks: z.array(
    z.object({
      id: z.string(),
      title: z.string(),
      note: z.string(),
      state: z.enum(["trabajando", "listo_para_ti", "detenida", "siguiente", "resuelta", "cerrada"]),
      said: z.string(),
      channel: z.string(),
      due_ms: Ms.nullish(),
      /** Made only for what waits for the person's yes: `pending` are those items. */
      aside: z.boolean(),
      pending: z.array(z.string()),
      ask: z
        .object({ question: z.string(), options: z.array(z.string()), recommended: z.string() })
        .nullish(),
      updated_ms: Ms,
      log: z.array(z.object({ at_ms: Ms, text: z.string() })),
      /** Done apart (S-100): its own conversation (`key`), its steps, and what the look at its result said. */
      work: z
        .object({
          key: z.string(),
          phase: z.enum(["queued", "working", "reviewing", "over"]),
          /** It asked something only the person can answer, in the channel that asked for it. */
          asks: z.boolean().optional(),
          steps: z.array(z.object({ text: z.string(), state: z.enum(["done", "now", "next"]) })),
          checked: z.array(z.string()),
          unchecked: z.array(z.string()),
        })
        .nullish(),
    }),
  ),
  /** Clio's ideas (S-85): the open ones, and those the person started (`on`) until they are done. */
  suggestions: z.array(
    z.object({
      id: z.number(),
      title: z.string(),
      why: z.string(),
      /** What she would do, whole. */
      prompt: z.string(),
      on: z.enum(["next", "working"]).nullish(),
    }),
  ),
});

/** The channel where a started idea's answer comes. */
export const IdeaSchema = z.object({ channel: z.string() });

export type Task = z.infer<typeof TasksSchema>["tasks"][number];
export type Idea = z.infer<typeof TasksSchema>["suggestions"][number];
export type PendingItem = z.infer<typeof PendingItemSchema>;
export type DoctorReport = z.infer<typeof DoctorReportSchema>;

// ---- Piezas ----

/** What an action said: a line, or why it was refused. */
export const SaidSchema = z.object({ said: z.string() });

/** A job the page started on Clio's side: running, or what it said or why it failed. */
export const JobSchema = z.object({
  running: z.boolean(),
  said: z.string().nullable(),
  error: z.string().nullable(),
});

export type Row = z.infer<typeof RowSchema>;

/** What a server needs from the person to work: a sign-in in the browser, a key they type, or
 * their words in the chat, where Clio makes what it signs in with (Google's). */
const NeedsSchema = z.enum(["sign_in", "key", "chat"]).nullable();

const WatchPlaceSchema = z.object({ id: z.string(), prop: z.string(), name: z.string() });

/** What there is to choose from to be told of new tasks: what its job says, as JSON. */
export const WatchOptionsSchema = z.object({
  people: z.array(z.object({ id: z.string(), name: z.string() })),
  /** `task`: of a base that keeps tasks. */
  places: z.array(WatchPlaceSchema.extend({ task: z.boolean() })),
});

/** The person's browsers with Clio's extension (S-102). */
export const BrowsersSchema = z.object({
  browsers: z.array(
    z.object({ id: z.string(), name: z.string(), on: z.boolean(), paused: z.boolean(), old: z.boolean() }),
  ),
});

export const McpListSchema = z.object({
  servers: z.array(
    z.object({
      name: z.string(),
      /** Its catalog entry's title, or its own name. */
      title: z.string(),
      /** The catalog entry it is, whatever name it was installed under. */
      catalog: z.string().nullable(),
      /** What it waits for now; none once it has it. */
      needs: NeedsSchema,
      /** The catalog has it in another version: adding it again updates it. */
      update: z.boolean(),
      state: z.string(),
      on: z.boolean(),
      confirmed: z.boolean(),
      remote: z.boolean(),
      signs_in: z.boolean(),
      /** Whose sign-in it uses (`google/`, `google/trabajo`): one turns on every server with the same. */
      account: z.string().nullish(),
      source: z.string(),
      hosts: z.string(),
      description: z.string(),
      tools: z.array(
        z.object({
          name: z.string(),
          free: z.boolean(),
          flagged: z.boolean(),
          read_only: z.boolean(),
          means: z.string(),
          description: z.string(),
        }),
      ),
      /** The log's line of its last failure, while nothing of it worked since: that it is there is
       * what the page tells; its words are read in the log. */
      last_error: z.string().nullable(),
      /** Whether it tells the person of their new tasks, and what it looks at (S-93); none for a
       * connection that has no such thing. */
      watch: z
        .object({
          on: z.boolean(),
          person: z.string(),
          places: z.array(WatchPlaceSchema.extend({ yours: z.number() })),
          failing_ms: z.number().nullable(),
        })
        .nullable(),
    }),
  ),
  catalog: z.array(
    z.object({
      name: z.string(),
      title: z.string(),
      description: z.string(),
      needs: NeedsSchema,
      /** Where its key comes from, for one that needs a key. */
      where: z.string().nullable(),
      /** The item of `/api/pending` that adds it, while one waits for the person's yes. */
      waiting: z.string().nullable(),
      lines: z.array(z.string()),
      installed: z.boolean(),
    }),
  ),
});
export type McpServer = z.infer<typeof McpListSchema>["servers"][number];
export type McpEntry = z.infer<typeof McpListSchema>["catalog"][number];

export const McpShowSchema = z.object({
  lines: z.array(z.string()),
  logs: z.array(z.string()),
  confirm: z
    .object({ rows: z.array(RowSchema), digest: z.string() })
    .nullable(),
});

export const McpAddSchema = z.object({
  said: z.string(),
  id: z.string(),
  rows: z.array(z.string()),
});

/** A sign-in started, or, for a server that takes a key, the item that asks for it (`id`). */
export const McpLoginSchema = z.object({ said: z.string(), id: z.string().optional() });

export const LoginStateSchema = z.object({
  running: z.boolean(),
  /** For what the person brings back from their browser. */
  waits: z.boolean(),
  note: z.string().nullable(),
  url: z.string().nullable(),
  said: z.string().nullable(),
  /** Clio's words for the terminal: the page says its own (`signInErrors`), by `kind`. */
  error: z.string().nullable(),
  kind: z.string().nullable(),
});

const RecordSchema = z.object({
  name: z.string(),
  description: z.string(),
  enabled: z.boolean(),
  off: z.string().nullable(),
  version: z.number().int(),
  versions: z.number().int(),
  failures: z.number().int(),
});
export type PartRecord = z.infer<typeof RecordSchema>;

export const SkillsSchema = z.object({ skills: z.array(RecordSchema) });

export const SkillShowSchema = z.object({
  items: z.array(
    z.object({
      name: z.string(),
      sha256: z.string(),
      rows: z.array(RowSchema),
      files: z.array(z.object({ path: z.string(), text: z.string() })),
      resources: z.array(
        z.object({ path: z.string(), size: z.number().int().nonnegative() }),
      ),
    }),
  ),
});
export type SkillShown = z.infer<typeof SkillShowSchema>["items"][number];

export const ServicesSchema = z.object({
  services: z.array(RecordSchema.extend({ run: JobSchema })),
  lines: z.array(z.string()),
  timer: z.boolean(),
});

export const LinesSchema = z.object({
  lines: z.array(z.string()),
  logs: z.array(z.string()),
});

export const WakesSchema = z.object({
  wakes: z.array(
    z.object({
      id: z.string(),
      line: z.string(),
      waiting: z.boolean(),
      at_ms: Ms,
      note: z.string(),
    }),
  ),
});

export const AwaySchema = z.object({
  off: z.boolean(),
  lines: z.array(z.string()),
});

// The memory explorer (`/api/memory/…`).

export const CATEGORIES = [
  "decision",
  "architecture",
  "bugfix",
  "pattern",
  "config",
  "discovery",
  "preference",
  "learning",
  "profile",
] as const;
export const ACTORS = ["persona", "agente", "externo"] as const;
export const RELATIONS = [
  "related",
  "compatible",
  "scoped",
  "conflicts_with",
] as const;
export const BLOCKS = [
  "identidad",
  "reglas",
  "preferencias",
  "vigilancia",
] as const;

export const MemoryNodeSchema = z.object({
  id: z.number().int(),
  title: z.string().nullable(),
  text: z.string(),
  category: z.enum(CATEGORIES).nullable(),
  kind: z.string(),
  place: z.enum(["personal", "lessons", "project"]),
  project: z.string().nullable(),
  actor: z.enum(ACTORS),
  pinned: z.boolean(),
  uses: z.number().int().nonnegative(),
  at: z.number(),
  block: z.enum(BLOCKS).nullable(),
  /** The sectors it is in. */
  sectors: z.array(z.number().int()),
});

export const SectorSchema = z.object({
  id: z.number().int(),
  name: z.string(),
  color: z.string().regex(/^#[0-9a-f]{6}$/),
  /** How many of its memories are on the map. */
  size: z.number().int().nonnegative(),
});

export const MemoryEdgeSchema = z.object({
  source: z.number().int(),
  target: z.number().int(),
  type: z.string(),
  by: z.string().optional(),
  weight: z.number(),
});

export const GraphSchema = z.object({
  nodes: z.array(MemoryNodeSchema),
  edges: z.array(MemoryEdgeSchema),
  near: z.array(MemoryEdgeSchema),
  near_partial: z.boolean().optional(),
  sectors: z.array(SectorSchema),
  capabilities: z.object({ sectors: z.boolean(), near: z.boolean() }),
});

const Linked = z.object({ id: z.number().int(), title: z.string() });

export const MemoryDetailSchema = z.object({
  memory: MemoryNodeSchema.extend({
    source: z.string().nullable(),
    actor_name: z.string(),
    valid_from: z.number(),
  }),
  relations: z.array(
    Linked.extend({
      source: z.number().int(),
      target: z.number().int(),
      type: z.string(),
      by: z.string(),
      weight: z.number(),
    }),
  ),
  near: z.array(Linked.extend({ score: z.number() })),
  timeline: z.array(Linked.extend({ at: z.number() })),
  history: z.array(
    z.object({
      op: z.number().int(),
      kind: z.string(),
      actor: z.string(),
      at: z.number(),
      reverts: z.number().int().nullable(),
      memory: z.number().int().nullable(),
      other: z.string().nullable(),
    }),
  ),
});

export const MemoryWriteSchema = z.object({
  ok: z.literal(true),
  id: z.number().int().optional(),
  op: z.number().int().nullable().optional(),
});

export const BlocksSchema = z.object({
  blocks: z.array(
    z.object({
      name: z.enum(BLOCKS),
      entries: z.array(z.object({ id: z.number().int(), text: z.string() })),
    }),
  ),
  entry_chars: z.number().int().positive(),
});

/** What the person types in the editor: the same limits the memory has. */
export const MemoryEditSchema = z.object({
  text: z.string().trim().min(1).max(4000),
  title: z.string().trim().max(120),
  category: z.enum(CATEGORIES).or(z.literal("")),
});

export type MemoryNode = z.infer<typeof MemoryNodeSchema>;
export type MemoryEdge = z.infer<typeof MemoryEdgeSchema>;
export type Graph = z.infer<typeof GraphSchema>;
export type Sector = z.infer<typeof SectorSchema>;
export type MemoryDetail = z.infer<typeof MemoryDetailSchema>;
export type Blocks = z.infer<typeof BlocksSchema>;
export type Category = (typeof CATEGORIES)[number];
export type Actor = (typeof ACTORS)[number];

// ---- Llaves y baúl ----

export const KeysSchema = z.object({
  provider: z.string().nullable(),
  model: z.string().nullable(),
  vault: z.boolean(),
  /** The person's own Claude Code: what it has (none here: `null`), and whether Clio uses it. */
  own: z.object({ session: z.boolean(), skills: z.number().int() }).nullable(),
  own_on: z.boolean(),
  connectors: z.array(
    z.object({
      name: z.string(),
      provider: z.string(),
      prefix: z.string(),
      key: z.boolean(),
      /** Its key is a sign-in, never typed. */
      terminal: z.boolean(),
      models: z.array(z.string()),
      chosen: z.string(),
    }),
  ),
});

/** A key written: whether the model answered, and what Clio said (never the key). */
export const KeySavedSchema = z.object({
  said: z.string(),
  answered: z.boolean(),
});

export const VaultSchema = z.object({
  state: z.enum(["missing", "stopped", "locked", "open"]),
  sealed: z.boolean(),
  can_seal: z.boolean(),
  /** Its server runs an earlier program than the one installed: a restart changes it. */
  outdated: z.boolean(),
  secrets: z
    .array(
      z.object({
        name: z.string(),
        dest: z.array(z.string()),
        active: z.boolean(),
      }),
    )
    .nullable(),
});

export type Keys = z.infer<typeof KeysSchema>;
export type Vault = z.infer<typeof VaultSchema>;
