import { z } from "zod";

// The page's CSP allows no `eval`: zod would otherwise try `Function("")` to compile its
// checks, and the browser would report each try as a violation.
z.config({ jitless: true });

// Every answer of `clio web`'s API. One that does not fit is an error on the page, never half
// the data.

export const LoginSchema = z.object({ csrf: z.string().regex(/^[0-9a-f]{64}$/) });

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
  mode: z.enum(["host", "copy"]).nullable(),
  provider: z.string().nullable(),
  model: z.string().nullable(),
  vault: z.enum(["missing", "stopped", "locked", "open"]),
  bypass: z.object({ since_ms: z.number() }).nullable(),
  window: z.object({ ends_ms: z.number() }).nullable(),
  waiting: z.number().int().nonnegative(),
  doctor: DoctorSchema.nullable(),
});

export type State = z.infer<typeof StateSchema>;
export type Doctor = z.infer<typeof DoctorSchema>;

const Words = z.object({ es: z.string(), en: z.string() });

export const FieldSchema = z.object({
  name: z.string(),
  kind: z.enum(["bool", "int", "float", "text", "choice", "multi", "command", "provider", "model"]),
  optional: z.boolean(),
  sensitive: z.boolean(),
  unit: z.enum(["micro_usd", "seconds", "minutes", "hours", "tokens", "bytes"]).nullable(),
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
          checks: z.array(z.object({ name: z.string(), passed: z.boolean(), detail: z.string() })),
        })
        .nullable(),
      checks: z.array(
        z.object({ level: z.enum(["pass", "warn", "fail"]), message: z.string(), hint: z.string().nullable() }),
      ),
    })
    .nullable(),
});

const RowSchema = z.object({ kind: z.enum(["head", "label", "text", "warn"]), text: z.string() });

export const PendingItemSchema = z.object({
  id: z.string(),
  run: z.string(),
  tool: z.string(),
  class: z.string(),
  reason: z.string().nullable(),
  what: z.string(),
  rows: z.array(RowSchema).nullable(),
  secret: z.object({ name: z.string(), dest: z.string(), why: z.string() }).nullable(),
  suspect: z.boolean(),
  keeps: z.string().nullable(),
  created_ms: Ms,
  expires_ms: Ms,
});

export const PendingSchema = z.object({
  items: z.array(PendingItemSchema),
  interrupted: z.array(z.object({ id: z.string(), line: z.string() })),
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

const HistorySchema = z.array(z.object({ head: z.string(), acts: z.array(z.string()) }));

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
});

const Caps = z.object({ cost_micro_usd: z.number().int().nullable(), steps: z.number().int().nullable() });

export const UsageSchema = z.object({
  host: z.boolean(),
  today: z.object({ cost_micro_usd: z.number().int(), steps: z.number().int() }).nullable(),
  caps: Caps,
  run: Caps,
});

export type PendingItem = z.infer<typeof PendingItemSchema>;
export type DoctorReport = z.infer<typeof DoctorReportSchema>;
