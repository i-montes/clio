import { zodResolver } from "@hookform/resolvers/zod";
import {
  Crosshair,
  GitBranch,
  History,
  Link2,
  Pencil,
  Pin,
  PinOff,
  Sparkles,
  Tags,
  Trash2,
  Unlink,
  X,
} from "lucide-react";
import { type ReactNode, useState } from "react";
import { useForm } from "react-hook-form";

import { ApiError } from "../../api/client";
import {
  CATEGORIES,
  type MemoryDetail,
  MemoryEditSchema,
  type MemoryNode,
  RELATIONS,
  type Sector,
} from "../../api/schemas";
import { Badge } from "../../components/ui/badge";
import { Button } from "../../components/ui/button";
import { Input } from "../../components/ui/input";
import { Select } from "../../components/ui/select";
import { Textarea } from "../../components/ui/textarea";
import { Skeleton } from "../../components/ui/skeleton";
import { fill, useT } from "../../i18n";
import { cn } from "../../lib/utils";
import { useUi } from "../../store/ui";
import { memoryApi, refresh, refreshGraph, useMemory } from "./api";
import { CATEGORY_COLORS, movePosition, NO_CATEGORY, nodeKey, RELATION_COLORS, titleOf } from "./graph";
import { MemorySectors } from "./sectors";
import { useMap } from "./store";

const date = (s: number) =>
  new Date(s * 1000).toLocaleDateString(useUi.getState().lang, { year: "numeric", month: "short", day: "numeric" });

/** The engine's refusal, or what went wrong, in a line. */
export const why = (e: unknown) => (e instanceof ApiError ? e.message : String(e));

export function CategoryDot({ category, className }: { category: MemoryNode["category"]; className?: string }) {
  return (
    <span
      className={cn("inline-block size-2.5 shrink-0 rounded-full", className, category ? `cat-${category}` : "cat-none")}
      aria-hidden
    />
  );
}

function Section({ title, icon: Icon, children }: { title: string; icon: typeof Link2; children: ReactNode }) {
  return (
    <section className="flex flex-col gap-2">
      <h3 className="flex items-center gap-1.5 text-xs font-semibold tracking-wide text-muted-foreground uppercase">
        <Icon className="size-3.5" /> {title}
      </h3>
      {children}
    </section>
  );
}

/** A row that opens another memory. */
function Jump({ id, title, aside }: { id: number; title: string; aside?: ReactNode }) {
  const centerOn = useMap((s) => s.centerOn);
  return (
    <button
      type="button"
      onClick={() => centerOn(nodeKey(id))}
      className="flex w-full min-w-0 items-center gap-2 rounded-md px-2 py-1.5 text-left text-sm hover:bg-accent focus-visible:bg-accent focus-visible:outline-none"
    >
      <span className="min-w-0 flex-1 truncate">{title}</span>
      {aside}
    </button>
  );
}

/** A memory chosen on the map: its text, its data, its links, and what the person can do. */
export function Panel({ node, sectors, onClose }: { node: MemoryNode; sectors: Sector[]; onClose: () => void }) {
  const t = useT().memory;
  const key = nodeKey(node.id);
  const { data, error, isLoading } = useMemory(key);
  const { toast, select, setFocus, focus, relateFrom, setRelateFrom } = useMap();
  const [mode, setMode] = useState<"view" | "edit" | "forget">("view");
  const [busy, setBusy] = useState(false);
  const m = data?.memory ?? node;

  const act = async (run: () => Promise<void>) => {
    setBusy(true);
    try {
      await run();
    } catch (e) {
      toast({ text: why(e), tone: "error" });
    } finally {
      setBusy(false);
    }
  };
  const undoable = (text: string, op: number | null | undefined) =>
    toast({
      text,
      action:
        op != null
          ? {
              label: t.undo,
              run: () =>
                void memoryApi
                  .revert(op)
                  .then(() => {
                    toast({ text: t.reverted });
                    return refresh();
                  })
                  .catch((e: unknown) => toast({ text: why(e), tone: "error" })),
            }
          : undefined,
    });

  const pin = () =>
    act(async () => {
      await memoryApi.pin(m.id, !m.pinned);
      toast({ text: m.pinned ? t.unpinnedToast : t.pinnedToast });
      await refresh();
    });
  const forget = () =>
    act(async () => {
      const r = await memoryApi.forget(m.id);
      select(null);
      undoable(t.forgotten, r.op);
      // Only the map: the panel closes, and its memory is no longer there to read.
      await refreshGraph();
    });
  const unrelate = (r: MemoryDetail["relations"][number]) =>
    act(async () => {
      await memoryApi.unrelate(r.source, r.target);
      toast({
        text: t.unrelated,
        action: {
          label: t.undo,
          run: () =>
            void memoryApi
              .relate(r.source, r.target, r.type)
              .then(refresh)
              .catch((e: unknown) => toast({ text: why(e), tone: "error" })),
        },
      });
      await refresh();
    });

  const categoryName = m.category ? t.categories[m.category] : t.noCategory;
  return (
    <aside
      aria-label={titleOf(m)}
      className="pointer-events-auto flex max-h-full min-h-0 flex-col overflow-hidden rounded-t-2xl border bg-card/95 shadow-xl backdrop-blur md:rounded-2xl"
    >
      <div className="mx-auto mt-2 h-1 w-10 shrink-0 rounded-full bg-border md:hidden" aria-hidden />
      <header className="flex items-start gap-3 border-b px-4 pt-3 pb-3 md:pt-4">
        <div className="flex min-w-0 flex-1 flex-col gap-2">
          <div className="flex flex-wrap items-center gap-1.5">
            <Badge variant="outline" className="gap-1.5">
              <CategoryDot category={m.category} /> {categoryName}
            </Badge>
            <Badge variant="secondary">{t.actors[m.actor]}</Badge>
            <Badge variant="secondary">{m.project ?? t.places[m.place]}</Badge>
            {m.pinned && (
              <Badge variant="warning">
                <Pin /> {t.pinned}
              </Badge>
            )}
          </div>
          <h2 className="text-base leading-snug font-semibold break-words">{titleOf(m)}</h2>
        </div>
        <Button variant="ghost" size="icon" onClick={onClose} aria-label={t.close} title={t.close}>
          <X />
        </Button>
      </header>
      <div className="flex flex-wrap gap-1.5 border-b px-4 py-2.5">
        <Button size="sm" variant="outline" disabled={busy} onClick={() => void pin()}>
          {m.pinned ? <PinOff /> : <Pin />} {m.pinned ? t.unpin : t.pin}
        </Button>
        <Button size="sm" variant="outline" disabled={busy || !!m.block} onClick={() => setMode("edit")} title={m.block ? fill(t.inBlock, { block: m.block }) : undefined}>
          <Pencil /> {t.edit}
        </Button>
        <Button
          size="sm"
          variant={relateFrom === key ? "default" : "outline"}
          onClick={() => setRelateFrom(relateFrom === key ? null : key)}
          aria-pressed={relateFrom === key}
        >
          <Link2 /> {t.relate}
        </Button>
        <Button
          size="sm"
          variant={focus?.node === key ? "default" : "outline"}
          onClick={() =>
            setFocus(focus?.node === key ? (focus.hops === 1 ? { node: key, hops: 2 } : null) : { node: key, hops: 1 })
          }
          aria-pressed={focus?.node === key}
          title={t.focus}
        >
          <Crosshair /> {focus?.node === key ? fill(t.focusHops, { n: String(focus.hops) }) : t.focus}
        </Button>
        <Button
          size="sm"
          variant="ghost"
          className="text-destructive hover:text-destructive"
          disabled={busy || !!m.block}
          onClick={() => setMode("forget")}
          title={m.block ? fill(t.inBlock, { block: m.block }) : undefined}
        >
          <Trash2 /> {t.forget}
        </Button>
      </div>
      <div className="flex min-h-0 flex-1 flex-col gap-5 overflow-y-auto px-4 py-4">
        {relateFrom === key && <p className="rounded-md bg-brand/15 px-3 py-2 text-sm">{t.relatePick} <span className="text-muted-foreground">{t.relateDrag}</span></p>}
        {mode === "forget" && (
          <div className="flex flex-col gap-2 rounded-lg border border-destructive/40 bg-destructive/5 p-3">
            <p className="text-sm">{t.forgetConfirm}</p>
            <div className="flex gap-2">
              <Button size="sm" variant="destructive" disabled={busy} onClick={() => void forget()}>
                <Trash2 /> {t.forget}
              </Button>
              <Button size="sm" variant="ghost" onClick={() => setMode("view")}>
                {t.cancel}
              </Button>
            </div>
          </div>
        )}
        {m.block && <p className="text-sm text-muted-foreground">{fill(t.inBlock, { block: m.block })}</p>}
        {mode === "edit" && data ? (
          <Editor detail={data} onDone={() => setMode("view")} undoable={undoable} />
        ) : (
          <p className="text-sm leading-relaxed break-words whitespace-pre-wrap">{data?.memory.text ?? node.text}</p>
        )}
        {error ? (
          <p className="text-sm text-destructive">{why(error)}</p>
        ) : isLoading || !data ? (
          <div className="flex flex-col gap-2">
            <Skeleton className="h-4 w-2/3" />
            <Skeleton className="h-4 w-1/2" />
            <Skeleton className="h-16 w-full" />
          </div>
        ) : (
          <>
            <dl className="grid grid-cols-[auto_1fr] gap-x-4 gap-y-1.5 text-sm">
              <dt className="text-muted-foreground">{t.said}</dt>
              <dd className="truncate">{data.memory.actor_name}</dd>
              <dt className="text-muted-foreground">{t.kind}</dt>
              <dd>{t.kinds[data.memory.kind as keyof typeof t.kinds] ?? data.memory.kind}</dd>
              <dt className="text-muted-foreground">{t.saved_at}</dt>
              <dd>{date(data.memory.at)}</dd>
              <dt className="text-muted-foreground">{t.uses}</dt>
              <dd>{fill(t.usesN, { n: String(data.memory.uses) })}</dd>
              {data.memory.source && (
                <>
                  <dt className="text-muted-foreground">{t.source}</dt>
                  <dd className="truncate">{data.memory.source}</dd>
                </>
              )}
            </dl>
            <Section title={t.sectors.title} icon={Tags}>
              <MemorySectors node={node} sectors={sectors} />
            </Section>
            <Section title={t.relationsTitle} icon={GitBranch}>
              {data.relations.length === 0 ? (
                <p className="text-sm text-muted-foreground">{t.none}</p>
              ) : (
                <ul className="-mx-2 flex flex-col">
                  {data.relations.map((r) => (
                    <li key={`${r.source}-${r.target}`} className="group/rel flex items-center">
                      <Jump
                        id={r.id}
                        title={r.title}
                        aside={
                          <span
                            className="relation-chip shrink-0 rounded px-1.5 py-0.5 text-[11px]"
                            data-type={r.type}
                          >
                            {t.relations[r.type as keyof typeof t.relations] ?? r.type}
                          </span>
                        }
                      />
                      <Button
                        variant="ghost"
                        size="icon"
                        className="size-7 shrink-0 opacity-60 group-hover/rel:opacity-100"
                        disabled={busy}
                        onClick={() => void unrelate(r)}
                        aria-label={t.unrelate}
                        title={t.unrelate}
                      >
                        <Unlink />
                      </Button>
                    </li>
                  ))}
                </ul>
              )}
            </Section>
            <Section title={t.nearTitle} icon={Sparkles}>
              {data.near.length === 0 ? (
                <p className="text-sm text-muted-foreground">{t.none}</p>
              ) : (
                <ul className="-mx-2 flex flex-col">
                  {data.near.map((n) => (
                    <li key={n.id}>
                      <Jump id={n.id} title={n.title} />
                    </li>
                  ))}
                </ul>
              )}
            </Section>
            <Section title={t.timelineTitle} icon={History}>
              <ol className="-mx-2 flex flex-col">
                {data.timeline.map((n) => (
                  <li key={n.id} className={cn(n.id === m.id && "font-semibold")}>
                    {n.id === m.id ? (
                      <span className="flex items-center gap-2 px-2 py-1.5 text-sm">
                        <span className="min-w-0 flex-1 truncate">{n.title}</span>
                        <span className="text-xs text-muted-foreground">{date(n.at)}</span>
                      </span>
                    ) : (
                      <Jump id={n.id} title={n.title} aside={<span className="text-xs text-muted-foreground">{date(n.at)}</span>} />
                    )}
                  </li>
                ))}
              </ol>
            </Section>
            <Section title={t.historyTitle} icon={History}>
              <ol className="flex flex-col gap-1 text-sm">
                {data.history.map((h) => (
                  <li key={h.op} className="flex items-center gap-2">
                    <span className="font-mono text-xs text-muted-foreground">#{h.op}</span>
                    <span>{t.ops[h.kind as keyof typeof t.ops] ?? h.kind}</span>
                    <span className="text-muted-foreground">· {h.actor}</span>
                    <span className="ml-auto text-xs text-muted-foreground">{date(h.at)}</span>
                  </li>
                ))}
              </ol>
            </Section>
          </>
        )}
      </div>
    </aside>
  );
}

type EditValues = { text: string; title: string; category: (typeof CATEGORIES)[number] | "" };

/** The person's correction: text, title and category, checked as the memory checks them. */
function Editor({
  detail,
  onDone,
  undoable,
}: {
  detail: MemoryDetail;
  onDone: () => void;
  undoable: (text: string, op: number | null | undefined) => void;
}) {
  const t = useT().memory;
  const centerOn = useMap((s) => s.centerOn);
  const m = detail.memory;
  const [refused, setRefused] = useState<string | null>(null);
  const form = useForm<EditValues>({
    resolver: zodResolver(MemoryEditSchema),
    defaultValues: { text: m.text, title: m.title ?? "", category: m.category ?? "" },
  });
  const { errors, isSubmitting } = form.formState;
  const submit = form.handleSubmit(async (v) => {
    setRefused(null);
    if (v.text.trim() === m.text.trim()) {
      setRefused(t.sameText);
      return;
    }
    try {
      const r = await memoryApi.edit(m.id, {
        text: v.text,
        title: v.title || undefined,
        category: v.category || undefined,
      });
      undoable(t.saved, r.op);
      onDone();
      if (r.id !== undefined && r.id !== m.id) {
        // The corrected memory has a new number: the map learns it first, then the panel moves
        // to it (reading the old one again would only find it replaced).
        movePosition(m.id, r.id);
        await refreshGraph();
        centerOn(nodeKey(r.id));
      } else await refresh();
    } catch (e) {
      setRefused(why(e));
    }
  });
  return (
    <form onSubmit={(e) => void submit(e)} className="flex flex-col gap-3" noValidate>
      <label className="flex flex-col gap-1.5 text-sm font-medium">
        {t.titleLabel}
        <Input {...form.register("title")} aria-invalid={!!errors.title} maxLength={120} />
      </label>
      <label className="flex flex-col gap-1.5 text-sm font-medium">
        {t.categoryLabel}
        <Select {...form.register("category")}>
          <option value="">{t.noCategory}</option>
          {CATEGORIES.map((c) => (
            <option key={c} value={c}>
              {t.categories[c]}
            </option>
          ))}
        </Select>
      </label>
      <label className="flex flex-col gap-1.5 text-sm font-medium">
        {t.textLabel}
        <Textarea {...form.register("text")} rows={7} aria-invalid={!!errors.text} autoFocus className="font-sans" />
      </label>
      {(errors.text || errors.title) && (
        <p className="text-sm text-destructive">{errors.text?.message ?? errors.title?.message}</p>
      )}
      {refused && (
        <p role="alert" className="rounded-md bg-destructive/10 px-3 py-2 text-sm text-destructive">
          {refused}
        </p>
      )}
      <p className="text-xs text-muted-foreground">{t.editHelp}</p>
      <div className="flex gap-2">
        <Button type="submit" size="sm" disabled={isSubmitting}>
          {isSubmitting ? t.saving : t.save}
        </Button>
        <Button type="button" size="sm" variant="ghost" onClick={onDone}>
          {t.cancel}
        </Button>
      </div>
    </form>
  );
}

/** Both ends chosen: how do they stand? */
export function RelateDialog({ titleOf: name }: { titleOf: (key: string) => string }) {
  const t = useT().memory;
  const { relating, setRelating, toast, select } = useMap();
  const [busy, setBusy] = useState(false);
  if (!relating) return null;
  const choose = async (type: (typeof RELATIONS)[number]) => {
    setBusy(true);
    try {
      const [s, d] = [Number(relating.from), Number(relating.to)];
      await memoryApi.relate(s, d, type);
      toast({
        text: t.related,
        action: {
          label: t.undo,
          run: () => void memoryApi.unrelate(s, d).then(refresh),
        },
      });
      setRelating(null);
      select(relating.from);
      await refresh();
    } catch (e) {
      toast({ text: why(e), tone: "error" });
    } finally {
      setBusy(false);
    }
  };
  return (
    <div className="pointer-events-auto absolute inset-0 z-30 flex items-center justify-center bg-background/40 p-4 backdrop-blur-[2px]">
      <div role="dialog" aria-modal="true" aria-labelledby="relate-title" className="flex w-full max-w-md flex-col gap-4 rounded-2xl border bg-card p-5 shadow-2xl">
        <h2 id="relate-title" className="text-sm leading-relaxed font-medium">
          {fill(t.relateAs, { a: name(relating.from), b: name(relating.to) })}
        </h2>
        <div className="grid grid-cols-2 gap-2">
          {RELATIONS.map((r, i) => (
            <Button key={r} variant="outline" disabled={busy} onClick={() => void choose(r)} autoFocus={i === 0} className="justify-start">
              <span className="size-2.5 rounded-full" data-relation={r} aria-hidden />
              {t.relations[r]}
            </Button>
          ))}
        </div>
        <Button variant="ghost" onClick={() => setRelating(null)}>
          {t.cancel}
        </Button>
      </div>
    </div>
  );
}

export const relationColor = (r: string) => RELATION_COLORS[r] ?? RELATION_COLORS.related!;
export const categoryColor = (c: MemoryNode["category"]) => (c ? CATEGORY_COLORS[c] : NO_CATEGORY);
