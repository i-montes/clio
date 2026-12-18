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
