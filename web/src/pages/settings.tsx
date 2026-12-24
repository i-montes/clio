import { zodResolver } from "@hookform/resolvers/zod";
import {
  Activity,
  Bot,
  Brain,
  ChevronDown,
  CircleAlert,
  Clock,
  Copy,
  Cpu,
  Gauge,
  Globe,
  Hand,
  KeyRound,
  type LucideIcon,
  MessagesSquare,
  Moon,
  Network,
  Puzzle,
  RotateCcw,
  Scale,
  Search,
  Server,
  ShieldAlert,
  SlidersHorizontal,
  SquareTerminal,
} from "lucide-react";
import { useMemo, useState } from "react";
import { Controller, type Resolver, useForm, useWatch } from "react-hook-form";
import { Navigate, NavLink, Outlet, useMatch, useParams } from "react-router";
import { useSWRConfig } from "swr";
import { z } from "zod";

import { api, ApiError, useConfig } from "../api/client";
import { type Config, ConfigSchema, type Connector, type Field } from "../api/schemas";
import { Alert, AlertDescription, AlertTitle } from "../components/ui/alert";
import { Badge } from "../components/ui/badge";
import { Button } from "../components/ui/button";
import { Card } from "../components/ui/card";
import { Dialog } from "../components/ui/dialog";
import { Input } from "../components/ui/input";
import { Label } from "../components/ui/label";
import { Select } from "../components/ui/select";
import { Skeleton } from "../components/ui/skeleton";
import { Switch } from "../components/ui/switch";
import { Textarea } from "../components/ui/textarea";
import { toast } from "../components/ui/toast";
import { fill, useT } from "../i18n";
import { cn } from "../lib/utils";
import { useUi } from "../store/ui";
import { Failed, useOwnInSight } from "./state/tabs";

type Words = ReturnType<typeof useT>["settings"];
type Section = Config["sections"][number];
type Value = boolean | string | string[] | null;
type Values = Record<string, Value>;

const icons: Record<string, LucideIcon> = {
  model: Cpu,
  mode: Server,
  limits: Gauge,
  approvals: Hand,
  jev: Scale,
  away: Moon,
  hours: Clock,
  round: Search,
  review: Bot,
  subagent: Network,
  session: MessagesSquare,
  memory: Brain,
  skills: Puzzle,
  ui: SquareTerminal,
  web: Globe,
  workspace: Copy,
};

/** A field's value as the form holds it: numbers as typed text, a hidden command as `null`. */
function toForm(f: Field, v: unknown): Value {
  switch (f.kind) {
    case "bool":
      return Boolean(v);
    case "int":
    case "float":
      return v == null ? "" : String(v);
    case "multi":
      return Array.isArray(v) ? v.map(String) : [];
    case "command":
      return null;
    default:
      return v == null ? "" : String(v);
  }
}

/** The form's value as the API takes it. */
function toApi(f: Field, v: Value): unknown {
  switch (f.kind) {
    case "int":
    case "float":
      return Number(v);
    case "command":
      return String(v ?? "")
        .split("\n")
        .map((l) => l.trim())
        .filter(Boolean);
    case "text":
    case "choice":
      return f.optional && String(v).trim() === "" ? null : v;
    default:
      return v;
  }
}

const same = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b);

/** Whether the field differs from what is saved. */
function changed(f: Field, v: Value, saved: Value): boolean {
  if (f.kind === "command") return v !== null;
  return !same(toApi(f, v), toApi(f, saved));
}

function schemaOf(section: Section, w: Words) {
  const shape: Record<string, z.ZodType> = {};
  for (const f of section.fields) {
    const inRange = (n: number) => (f.min === undefined || n >= f.min) && (f.max === undefined || n <= f.max);
    const range = fill(w.range, { min: String(f.min ?? ""), max: String(f.max ?? "") });
    switch (f.kind) {
      case "bool":
        shape[f.name] = z.boolean();
        break;
      case "int":
        shape[f.name] = z
          .string()
          .trim()
          .regex(/^\d+$/, w.int)
          .refine((s) => inRange(Number(s)), range);
        break;
      case "float":
        shape[f.name] = z
          .string()
          .trim()
          .refine((s) => s !== "" && Number.isFinite(Number(s)), w.float)
          .refine((s) => inRange(Number(s)), range);
        break;
      case "multi":
        shape[f.name] = z.array(z.string());
        break;
      case "command":
        shape[f.name] = z.string().nullable();
        break;
      default:
        shape[f.name] = z.string();
    }
  }
  return z.object(shape);
}

/** A number in the field's unit, said the way a person reads it. */
function unitHint(unit: Field["unit"], raw: Value): string | null {
  const n = Number(raw);
  if (raw === "" || raw === null || !Number.isFinite(n)) return null;
  const num = (x: number, d = 1) => x.toLocaleString(undefined, { maximumFractionDigits: d });
  switch (unit) {
    case "micro_usd":
      return `US$ ${(n / 1e6).toLocaleString(undefined, { minimumFractionDigits: 2, maximumFractionDigits: 6 })}`;
    case "seconds":
      return n >= 3600 ? `${num(n / 3600)} h` : n >= 60 ? `${num(n / 60)} min` : `${n} s`;
    case "minutes":
      return n >= 60 ? `${num(n / 60)} h` : `${n} min`;
    case "hours":
      return n >= 24 ? `${num(n / 24)} d` : `${n} h`;
    case "tokens":
      return `${num(n / 1000, 0)}k tokens`;
    case "bytes":
      return n >= 1 << 30 ? `${num(n / (1 << 30))} GiB` : `${num(n / (1 << 20))} MiB`;
    case "ratio":
      return `${num(n * 100, 0)} %`;
    default:
      return null;
  }
}

/** A value as words, for the factory value and the confirmation. */
function said(f: Field, v: unknown, w: Words): string {
  if (f.kind === "command") {
    return Array.isArray(v) && v.length > 0 ? w.command.newOne : w.command.builtinShort;
  }
  if (v === null || v === undefined || v === "") return f.optional ? w.unset : w.none;
  if (typeof v === "boolean") return v ? w.on : w.off;
  if (Array.isArray(v)) return v.length ? v.map((x) => w.keeps[String(x)] ?? String(x)).join(", ") : w.none;
  if (f.name === "mode") return w.modes[String(v)] ?? String(v);
  if (f.name === "language") return w.langs[String(v)] ?? String(v);
  const hint = f.unit ? unitHint(f.unit, String(v)) : null;
  return hint && f.unit !== "hours" ? `${v} (${hint})` : hint ?? String(v);
}

function choiceLabel(f: Field, c: string, w: Words) {
  if (f.name === "mode") return w.modes[c] ?? c;
  if (f.name === "language") return w.langs[c] ?? c;
  return c;
}

type Ctl = {
  f: Field;
  value: Value;
  onChange: (v: Value) => void;
  invalid: boolean;
  id: string;
  w: Words;
  connectors: Connector[];
  provider: string;
  current: Connector | undefined;
};

function Control({ f, value, onChange, invalid, id, w, connectors, provider, current }: Ctl) {
  switch (f.kind) {
    case "bool":
      return (
        <Switch
          id={id}
          checked={Boolean(value)}
          onCheckedChange={onChange}
          aria-invalid={invalid}
        />
      );
    case "int":
    case "float":
      return (
        <Input
          id={id}
          inputMode={f.kind === "int" ? "numeric" : "decimal"}
          value={String(value ?? "")}
          onChange={(e) => onChange(e.target.value)}
          aria-invalid={invalid}
          className="font-mono tabular-nums"
        />
      );
    case "choice":
      return (
        <Select id={id} value={String(value ?? "")} onChange={(e) => onChange(e.target.value)} aria-invalid={invalid}>
          {f.optional && <option value="">{w.unset}</option>}
          {f.choices?.map((c) => (
            <option key={c} value={c}>
              {choiceLabel(f, c, w)}
            </option>
          ))}
        </Select>
      );
    case "multi": {
      const list = Array.isArray(value) ? value : [];
      return (
        <div id={id} className="flex flex-wrap gap-2" role="group">
          {f.choices?.map((c) => {
            const on = list.includes(c);
            return (
              <button
                key={c}
                type="button"
                aria-pressed={on}
                onClick={() => onChange(on ? list.filter((x) => x !== c) : [...list, c])}
                className={cn(
                  "rounded-full border px-3 py-1 text-sm font-medium transition-colors",
                  on ? "border-primary bg-primary text-primary-foreground" : "bg-card text-muted-foreground hover:bg-accent",
                )}
              >
                {w.keeps[c] ?? c}
              </button>
            );
          })}
        </div>
      );
    }
    case "command":
      return (
        <div className="flex w-full flex-col gap-2">
          <Textarea
            id={id}
            value={typeof value === "string" ? value : ""}
            placeholder={w.command.placeholder}
            onChange={(e) => onChange(e.target.value)}
            autoComplete="off"
            spellCheck={false}
            aria-invalid={invalid}
          />
          <p className="text-xs text-muted-foreground">
            {value === "" ? w.command.cleared : f.set ? w.command.set : w.command.builtin}
          </p>
        </div>
      );
    case "provider":
      return (
        <Select id={id} value={String(value)} onChange={(e) => onChange(e.target.value)} aria-invalid={invalid}>
          {connectors.map((c) => (
            <option key={c.provider} value={c.provider} disabled={!!c.blocked && c.provider !== f.value}>
              {c.name}
              {c.provider === f.value ? ` (${w.current})` : ""}
            </option>
          ))}
        </Select>
      );
    case "model": {
      const list = connectors.find((c) => c.provider === provider)?.models ?? [];
      const all = list.includes(String(value)) || !value ? list : [String(value), ...list];
      return (
        <Select id={id} value={String(value)} onChange={(e) => onChange(e.target.value)} aria-invalid={invalid}>
          {all.map((m) => (
            <option key={m} value={m}>
              {m}
            </option>
          ))}
        </Select>
      );
    }
    default:
      return (
        <>
          <Input
            id={id}
            value={String(value ?? "")}
            onChange={(e) => onChange(e.target.value)}
            aria-invalid={invalid}
            list={f.name === "model" ? `${id}-models` : undefined}
            placeholder={f.optional ? w.unset : undefined}
            autoComplete="off"
            spellCheck={false}
            className="font-mono"
          />
          {f.name === "model" && current && (
            <datalist id={`${id}-models`}>
              {current.models.map((m) => (
                <option key={m} value={m} />
              ))}
            </datalist>
          )}
        </>
      );
  }
}

/** An entry of Ajustes' menu. */
const item =
  "flex shrink-0 items-center gap-2.5 rounded-md px-3 py-1.5 text-sm font-medium whitespace-nowrap text-muted-foreground transition-colors hover:bg-accent hover:text-accent-foreground";

type Pending = { body: Record<string, unknown>; fields: { f: Field; from: unknown; to: unknown }[] };

function SectionForm({
  section,
  connectors,
  active,
}: {
  section: Section;
  connectors: Connector[];
  active: string;
}) {
  const t = useT();
  const w = t.settings;
  const lang = useUi((s) => s.lang);
  const { mutate } = useSWRConfig();
  const saved = useMemo(
    () => Object.fromEntries(section.fields.map((f) => [f.name, toForm(f, f.value)])) as Values,
    [section],
  );
  const schema = useMemo(() => schemaOf(section, w), [section, w]);
  const form = useForm<Values>({
    defaultValues: saved,
    resolver: zodResolver(schema) as unknown as Resolver<Values>,
    mode: "onChange",
  });
  const values = useWatch({ control: form.control }) as Values;
  const [busy, setBusy] = useState(false);
  const [pending, setPending] = useState<Pending | null>(null);
  const dirty = section.fields.filter((f) => changed(f, values[f.name] ?? null, saved[f.name] ?? null));
  const provider = String(values.provider ?? "");
  const current = connectors.find((c) => c.provider === (section.id === "model" ? provider : active));
  const title = w.sections[section.id as keyof Words["sections"]]?.[0] ?? section.id;

  const send = async (p: Pending, confirm: boolean) => {
    setBusy(true);
    try {
      const body = confirm ? { ...p.body, confirm: true } : p.body;
      const cfg = await api("/api/config", ConfigSchema, { method: "PATCH", body });
      await mutate("/api/config", cfg, { revalidate: false });
      void mutate("/api/state");
      const next = cfg.sections.find((s) => s.id === section.id);
      if (next) form.reset(Object.fromEntries(next.fields.map((f) => [f.name, toForm(f, f.value)])) as Values);
      setPending(null);
      toast({ kind: "ok", title: w.saved, body: fill(w.savedBody, { section: title }) });
    } catch (e) {
      setPending(null);
      const data = e instanceof ApiError ? (e.data as { field?: string; confirm?: string[] } | null) : null;
      if (e instanceof ApiError && e.status === 409 && data?.confirm) {
        setPending(p);
      } else {
        const name = data?.field?.split(".")[1];
        if (name && name in saved) form.setError(name, { message: e instanceof Error ? e.message : String(e) });
        toast({ kind: "error", title: w.notSaved, body: e instanceof Error ? e.message : String(e) });
      }
    } finally {
      setBusy(false);
    }
  };

  const submit = form.handleSubmit((v) => {
    const fields = section.fields.filter((f) => changed(f, v[f.name] ?? null, saved[f.name] ?? null));
    if (!fields.length) return;
    const change = Object.fromEntries(fields.map((f) => [f.name, toApi(f, v[f.name] ?? null)]));
    const p: Pending = {
      body: { [section.id]: change },
      fields: fields
        .filter((f) => f.sensitive)
        .map((f) => ({ f, from: f.kind === "command" ? null : f.value, to: change[f.name] })),
    };
    if (p.fields.length) setPending(p);
    else void send(p, false);
  });

  const blocked = section.id === "model" ? connectors.filter((c) => c.blocked && c.provider !== saved.provider) : [];

  return (
    <form onSubmit={(e) => void submit(e)} noValidate className="flex flex-col">
      <Card className="gap-0 py-0">
        <div className="flex items-start gap-3 border-b px-5 py-4">
          <div className="flex min-w-0 flex-1 flex-col gap-1">
            <h1 className="text-lg font-semibold tracking-tight">{title}</h1>
            <p className="text-sm text-muted-foreground">
              {w.sections[section.id as keyof Words["sections"]]?.[1]}
            </p>
          </div>
        </div>
        <ul className="flex flex-col divide-y">
          {section.fields.map((f) => {
            const id = `f-${section.id}-${f.name}`;
            const err = form.formState.errors[f.name]?.message;
            const v = values[f.name] ?? null;
            const isDefault = f.kind === "command" ? !f.set && v === null : same(toApi(f, v), f.default);
            const hint = f.unit && (f.kind === "int" || f.kind === "float") ? unitHint(f.unit, v) : null;
            const wide = f.kind === "command" || f.kind === "multi";
            return (
              <li key={f.name} className="flex flex-col gap-3 px-5 py-4">
                <div className={cn("flex gap-x-6 gap-y-3", wide ? "flex-col" : "flex-col sm:flex-row sm:items-start")}>
                  <div className="flex min-w-0 flex-1 flex-col gap-1.5">
                    <Label htmlFor={f.kind === "multi" ? undefined : id} className="flex-wrap">
                      {f.label[lang]}
                      {f.sensitive && (
                        <Badge variant="warning">
                          <ShieldAlert /> {w.sensitive}
                        </Badge>
                      )}
                      {changed(f, v, saved[f.name] ?? null) && (
                        <span className="size-1.5 rounded-full bg-brand" aria-hidden />
                      )}
                    </Label>
                    <p className="text-sm text-muted-foreground">{f.help[lang]}</p>
                  </div>
                  <div className={cn("flex shrink-0 flex-col gap-1.5", wide ? "w-full" : f.kind === "bool" ? "sm:pt-0.5" : "w-full sm:w-64")}>
                    <Controller
                      control={form.control}
                      name={f.name}
                      render={({ field }) => (
                        <Control
                          f={f}
                          value={field.value}
                          onChange={(x) => {
                            field.onChange(x);
                            if (f.kind === "provider") {
                              const c = connectors.find((c) => c.provider === x);
                              if (c) form.setValue("model", x === f.value ? saved.model ?? c.chosen : c.chosen, { shouldDirty: true });
                            }
                          }}
                          invalid={!!err}
                          id={id}
                          w={w}
                          connectors={connectors}
                          provider={provider}
                          current={current}
                        />
                      )}
                    />
                    {hint && !err && <p className="text-xs text-muted-foreground tabular-nums">= {hint}</p>}
                  </div>
                </div>
                {err && (
                  <p className="flex items-start gap-1.5 text-sm text-destructive">
                    <CircleAlert className="mt-0.5 size-4 shrink-0" />
                    <span className="break-words">{String(err)}</span>
                  </p>
                )}
                {f.kind === "model" && connectors.find((c) => c.provider === provider)?.catalog && (
                  <p className="text-xs text-muted-foreground">{w.catalog}</p>
                )}
                {f.kind === "provider" && connectors.find((c) => c.provider === saved.provider)?.blocked && (
                  <p className="flex items-start gap-1.5 text-sm text-warning">
                    <CircleAlert className="mt-0.5 size-4 shrink-0" />
                    <span className="break-words">
                      {connectors.find((c) => c.provider === saved.provider)?.blocked}
                    </span>
                  </p>
                )}
                {f.kind === "provider" && blocked.length > 0 && (
                  <div className="flex flex-col gap-0.5 text-xs text-muted-foreground">
                    <span>{w.blocked}</span>
                    {blocked.map((c) => (
                      <span key={c.provider} className="break-words">
                        · {c.blocked}
                      </span>
                    ))}
                  </div>
                )}
                <div className="flex flex-wrap items-center gap-x-3 gap-y-1 text-xs text-muted-foreground">
                  {f.kind !== "provider" && f.kind !== "model" && (
                    <span>
                      {w.factory}: <span className="font-medium text-foreground/80">{said(f, f.default, w)}</span>
                    </span>
                  )}
                  {f.min !== undefined && f.max !== undefined && !(f.min === 0 && f.max >= 2 ** 32 - 1) && (
                    <span className="tabular-nums">· {fill(w.range, { min: String(f.min), max: String(f.max) })}</span>
                  )}
                  {!isDefault && f.kind !== "provider" && f.kind !== "model" && (
                    <button
                      type="button"
                      onClick={() =>
                        form.setValue(f.name, f.kind === "command" ? "" : toForm(f, f.default), {
                          shouldDirty: true,
                          shouldValidate: true,
                        })
                      }
                      className="inline-flex items-center gap-1 rounded font-medium text-foreground/80 underline-offset-4 hover:underline"
                    >
                      <RotateCcw className="size-3" />
                      {w.reset}
                    </button>
                  )}
                </div>
              </li>
            );
          })}
        </ul>
        {/* Past the page's own padding: over the phone's tab bar, and at the foot of a wide screen. */}
        <div className="sticky -bottom-6 flex flex-wrap items-center justify-between gap-3 rounded-b-xl border-t bg-card/95 px-5 py-3 backdrop-blur md:-bottom-12">
          <span className="text-sm text-muted-foreground">
            {dirty.length ? fill(w.changes, { n: String(dirty.length) }) : w.noChanges}
          </span>
          <div className="ml-auto flex gap-2">
            <Button type="button" variant="ghost" disabled={!dirty.length || busy} onClick={() => form.reset(saved)}>
              {w.discard}
            </Button>
            <Button type="submit" disabled={!dirty.length || busy}>
              {busy ? w.saving : w.save}
            </Button>
          </div>
        </div>
      </Card>
      <Dialog
        open={pending !== null}
        onClose={() => setPending(null)}
        title={
          <span className="flex items-center gap-2">
            <ShieldAlert className="size-5 text-warning" />
            {w.confirm.title}
          </span>
        }
        description={w.confirm.body}
        closeLabel={w.close}
        footer={
          <>
            <Button type="button" variant="outline" onClick={() => setPending(null)}>
              {w.confirm.cancel}
            </Button>
            <Button type="button" disabled={busy} onClick={() => pending && void send(pending, true)}>
              {busy ? w.saving : w.confirm.yes}
            </Button>
          </>
        }
      >
        <ul className="flex flex-col gap-3">
          {pending?.fields.map(({ f, from, to }) => (
            <li key={f.name} className="flex flex-col gap-1.5 rounded-lg border bg-background p-3">
              <span className="text-sm font-medium">{f.label[lang]}</span>
              <span className="flex flex-wrap items-center gap-2 text-sm">
                <span className="text-muted-foreground line-through decoration-muted-foreground/50">
                  {f.kind === "command" ? (f.set ? w.command.hidden : w.command.builtinShort) : said(f, from, w)}
                </span>
                <span aria-hidden>→</span>
                <span className="font-medium break-all">{said(f, to, w)}</span>
              </span>
              <span className="text-sm text-muted-foreground">
                {w.confirm.risks[`${section.id}.${f.name}`] ?? f.help[lang]}
              </span>
            </li>
          ))}
        </ul>
      </Dialog>
    </form>
  );
}

/** Ajustes: its menu (its own pages, then config.json's sections, folded) and the page chosen. */
export function Settings() {
  const t = useT();
  const w = t.settings;
  const sections = useConfig().data?.sections ?? [];
  const at = useMatch("/settings/:section")?.params.section;
  // Folded but on one of its sections; what the person folds or opens holds until they go to another.
  const [fold, setFold] = useState<{ at?: string; open: boolean }>();
  const open = fold && fold.at === at ? fold.open : sections.some((s) => s.id === at);
  const nav = useOwnInSight(open ? sections.length : 0);
  const entry = (to: string, Icon: LucideIcon, label: string) => (
    <NavLink
      key={to}
      to={to}
      end={to === "/settings"}
      className={({ isActive }) =>
        cn(item, isActive && "bg-accent text-accent-foreground")
      }
    >
      <Icon className="size-4" />
      {label}
    </NavLink>
  );
  return (
    <div className="flex flex-col gap-6 @3xl:grid @3xl:grid-cols-[13rem_1fr] @3xl:items-start">
      <nav
        ref={nav}
        aria-label={w.title}
        className="flex flex-col gap-1 @3xl:sticky @3xl:top-0 @3xl:max-h-[calc(100svh-74px)] @3xl:overflow-y-auto"
      >
        <div className="flex flex-wrap gap-1 @3xl:flex-col">
          {entry("/settings", SlidersHorizontal, w.menu.general)}
          {entry("/settings/permissions", ShieldAlert, w.menu.permissions)}
          {entry("/settings/keys", KeyRound, w.menu.keys)}
          {entry("/settings/state", Activity, w.menu.state)}
          <button
            type="button"
            aria-expanded={open}
            onClick={() => setFold({ at, open: !open })}
            className={item}
          >
            <ChevronDown className={cn("size-4 transition-transform", !open && "-rotate-90")} />
            {w.menu.advanced}
          </button>
        </div>
        {open && (
          <div className="-mx-[18px] flex gap-1 overflow-x-auto px-[18px] pb-1 @3xl:mx-0 @3xl:flex-col @3xl:overflow-visible @3xl:px-0 @3xl:pl-3">
            {sections.map((s) =>
              entry(`/settings/${s.id}`, icons[s.id] ?? Server, w.sections[s.id as keyof Words["sections"]]?.[0] ?? s.id),
            )}
          </div>
        )}
      </nav>
      <div className="@container min-w-0">
        <Outlet />
      </div>
    </div>
  );
}

/** A section of config.json: its form. */
export function ConfigSection() {
  const w = useT().settings;
  const { section: id } = useParams();
  const { data, error } = useConfig();
  if (error) return <Failed error={error} />;
  if (!data) return <Skeleton className="h-96 rounded-xl" />;
  if (data.error) {
    return (
      <Alert variant="destructive">
        <CircleAlert />
        <AlertTitle>{w.loadError}</AlertTitle>
        <AlertDescription className="break-all">
          <span>{data.error}</span>
          <span>{w.loadErrorBody}</span>
        </AlertDescription>
      </Alert>
    );
  }
  const section = data.sections.find((s) => s.id === id);
  if (!section) return <Navigate to="/settings" replace />;
  return (
    <SectionForm
      key={section.id}
      section={section}
      connectors={data.connectors}
      active={String(data.sections.find((s) => s.id === "model")?.fields.find((f) => f.name === "provider")?.value ?? "")}
    />
  );
}
