import { Check, Plus, Save, Trash2, X } from "lucide-react";
import { useState } from "react";

import type { MemoryNode, Sector } from "../../api/schemas";
import { Button } from "../../components/ui/button";
import { Dialog } from "../../components/ui/dialog";
import { Input } from "../../components/ui/input";
import { Select } from "../../components/ui/select";
import { fill, useT } from "../../i18n";
import { cn } from "../../lib/utils";
import { memoryApi, refreshGraph } from "./api";
import { GROUP_COLORS, nodeKey } from "./graph";
import { why } from "./panel";
import { useMap } from "./store";

/** A sector's colour: an SVG fill, since the page's CSP allows no inline style. */
export function SectorDot({ color, className }: { color: string; className?: string }) {
  return (
    <svg viewBox="0 0 10 10" className={cn("size-2.5 shrink-0", className)} aria-hidden>
      <circle cx="5" cy="5" r="5" fill={color} />
    </svg>
  );
}

/** Puts memories in a sector (or takes them out), with a note that says so. */
async function change(s: Sector, ids: number[], add: boolean) {
  await memoryApi.sector.change(s.id, add ? { add: ids } : { remove: ids });
  await refreshGraph();
}

/** The dialog that makes a sector, or renames, recolours and deletes one. */
export function SectorDialog() {
  const t = useT().memory;
  const { sectorForm: form, setSectorForm, toast, setPicked, setGroup, setColorBy, setSector } = useMap();
  const [name, setName] = useState("");
  const [color, setColor] = useState(GROUP_COLORS[0]!);
  const [refused, setRefused] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const [opened, setOpened] = useState<typeof form>(null);
  // A new form fills the fields once (React's way of resetting state from a prop).
  if (form !== opened) {
    setOpened(form);
    if (form) {
      setName(form.name);
      setColor(form.color);
    }
    setRefused(null);
    setDeleting(false);
  }
  const close = () => setSectorForm(null);
  const run = async (f: () => Promise<string>) => {
    setBusy(true);
    setRefused(null);
    try {
      toast({ text: await f() });
      close();
      await refreshGraph();
    } catch (e) {
      setRefused(why(e));
    } finally {
      setBusy(false);
    }
  };
  const save = () =>
    run(async () => {
      if (form?.mode === "edit") {
        await memoryApi.sector.update(form.id, { name, color });
      } else if (form) {
        const r = await memoryApi.sector.create({ name, color, memories: form.members });
        setPicked([]);
        setGroup(null);
        setColorBy("sector");
        if (r.id !== undefined) setSector(r.id);
      }
      return t.sectors.saved;
    });
  const remove = () =>
    run(async () => {
      if (form?.mode === "edit") await memoryApi.sector.remove(form.id);
      setSector(null);
      return t.sectors.deleted;
    });
  const custom = !GROUP_COLORS.includes(color);
  return (
    <Dialog
      open={!!form}
      onClose={close}
      closeLabel={t.close}
      title={form?.mode === "edit" ? fill(t.sectors.edit, { name: form.name }) : t.sectors.new}
      description={
        form?.mode === "new" ? `${fill(t.sectors.members, { n: String(form.members.length) })} · ${t.sectors.about}` : t.sectors.about
      }
      footer={
        <>
          {form?.mode === "edit" && (
            <Button
              variant={deleting ? "destructive" : "ghost"}
              className={cn("sm:mr-auto", !deleting && "text-destructive hover:text-destructive")}
              disabled={busy}
              onClick={() => (deleting ? void remove() : setDeleting(true))}
            >
              <Trash2 /> {t.sectors.delete}
            </Button>
          )}
          <Button variant="ghost" onClick={close}>
            {t.cancel}
          </Button>
          <Button type="submit" form="sector-form" disabled={busy || !name.trim()}>
            <Save /> {busy ? t.saving : t.save}
          </Button>
        </>
      }
    >
      <form
        id="sector-form"
        className="flex flex-col gap-4"
        onSubmit={(e) => {
          e.preventDefault();
          void save();
        }}
      >
        <label className="flex flex-col gap-1.5 text-sm font-medium">
          {t.sectors.name}
          <Input value={name} onChange={(e) => setName(e.target.value)} maxLength={60} autoFocus required />
        </label>
        <fieldset className="flex flex-col gap-2">
          <legend className="mb-1.5 text-sm font-medium">{t.sectors.color}</legend>
          <div className="flex flex-wrap items-center gap-1.5" role="radiogroup" aria-label={t.sectors.color}>
            {GROUP_COLORS.map((c) => (
              <button
                key={c}
                type="button"
                role="radio"
                aria-checked={color === c}
                aria-label={c}
                onClick={() => setColor(c)}
                className={cn(
                  "flex size-7 items-center justify-center rounded-full ring-offset-2 ring-offset-card",
                  color === c && "ring-2 ring-foreground",
                )}
              >
                <SectorDot color={c} className="size-6" />
              </button>
            ))}
            <label
              className={cn(
                "flex h-7 items-center gap-1.5 rounded-full border px-2 text-xs text-muted-foreground",
                custom && "ring-2 ring-foreground ring-offset-2 ring-offset-card",
              )}
            >
              <input
                type="color"
                value={color}
                onChange={(e) => setColor(e.target.value.toLowerCase())}
                className="size-4 cursor-pointer border-0 bg-transparent p-0"
              />
              {t.sectors.custom}
            </label>
          </div>
        </fieldset>
        {form?.mode === "edit" && deleting && <p className="text-sm text-destructive">{t.sectors.deleteConfirm}</p>}
        {refused && (
          <p role="alert" className="rounded-md bg-destructive/10 px-3 py-2 text-sm text-destructive">
            {refused}
          </p>
        )}
      </form>
    </Dialog>
  );
}

/** What the person picked for a sector: save them as a new one, add them to one, or let go. */
export function PickBar({ sectors }: { sectors: Sector[] }) {
  const t = useT().memory;
  const { picked, setPicked, setSectorForm, toast } = useMap();
  if (!picked.length) return null;
  const ids = picked.map(Number);
  return (
    <div className="pointer-events-auto flex flex-wrap items-center gap-2 self-center rounded-2xl border bg-card/95 px-3 py-2 shadow-lg backdrop-blur">
      <span className="text-sm font-medium tabular-nums">{fill(t.sectors.pickedN, { n: String(picked.length) })}</span>
      <Button
        size="sm"
        onClick={() =>
          setSectorForm({ mode: "new", members: ids, name: "", color: GROUP_COLORS[sectors.length % GROUP_COLORS.length]! })
        }
      >
        <Save /> {t.saveSector}
      </Button>
      {sectors.length > 0 && (
        <Select
          aria-label={t.sectors.addTo}
          className="h-8 w-auto"
          value=""
          onChange={(e) => {
            const s = sectors.find((x) => x.id === Number(e.target.value));
            if (!s) return;
            change(s, ids, true)
              .then(() => {
                setPicked([]);
                toast({ text: fill(t.sectors.addedTo, { name: s.name }) });
              })
              .catch((err: unknown) => toast({ text: why(err), tone: "error" }));
          }}
        >
          <option value="">{t.sectors.addTo}</option>
          {sectors.map((s) => (
            <option key={s.id} value={s.id}>
              {s.name}
            </option>
          ))}
        </Select>
      )}
      <Button size="sm" variant="ghost" onClick={() => setPicked([])}>
        <X /> {t.sectors.unpick}
      </Button>
    </div>
  );
}

/** A memory's sectors in its panel: take it out of one, put it in another, or pick it. */
export function MemorySectors({ node, sectors }: { node: MemoryNode; sectors: Sector[] }) {
  const t = useT().memory;
  const { picked, togglePick, setSectorForm, toast } = useMap();
  const key = nodeKey(node.id);
  const mine = sectors.filter((s) => node.sectors.includes(s.id));
  const others = sectors.filter((s) => !node.sectors.includes(s.id));
  const move = (s: Sector, add: boolean) =>
    change(s, [node.id], add)
      .then(() =>
        toast({
          text: fill(add ? t.sectors.addedTo : t.sectors.removedFrom, { name: s.name }),
          action: add ? undefined : { label: t.undo, run: () => void change(s, [node.id], true) },
        }),
      )
      .catch((e: unknown) => toast({ text: why(e), tone: "error" }));
  const isPicked = picked.includes(key);
  return (
    <div className="flex flex-col gap-2">
      {mine.length > 0 && (
        <ul className="flex flex-wrap gap-1.5">
          {mine.map((s) => (
            <li key={s.id} className="inline-flex items-center gap-1.5 rounded-full border py-0.5 pr-0.5 pl-2 text-xs font-medium">
              <SectorDot color={s.color} /> {s.name}
              <button
                type="button"
                onClick={() => void move(s, false)}
                className="rounded-full p-0.5 text-muted-foreground hover:bg-accent hover:text-foreground"
                aria-label={fill(t.sectors.removeFrom, { name: s.name })}
                title={fill(t.sectors.removeFrom, { name: s.name })}
              >
                <X className="size-3.5" />
              </button>
            </li>
          ))}
        </ul>
      )}
      <div className="flex flex-wrap gap-1.5">
        <Select
          aria-label={t.sectors.addTo}
          className="h-8 w-auto min-w-0 flex-1"
          value=""
          onChange={(e) => {
            const v = e.target.value;
            if (v === "new")
              setSectorForm({ mode: "new", members: [node.id], name: "", color: GROUP_COLORS[sectors.length % GROUP_COLORS.length]! });
            else {
              const s = others.find((x) => x.id === Number(v));
              if (s) void move(s, true);
            }
          }}
        >
          <option value="">{t.sectors.addTo}</option>
          {others.map((s) => (
            <option key={s.id} value={s.id}>
              {s.name}
            </option>
          ))}
          <option value="new">{t.sectors.newOne}</option>
        </Select>
        <Button size="sm" variant={isPicked ? "default" : "outline"} aria-pressed={isPicked} onClick={() => togglePick(key)}>
          {isPicked ? <Check /> : <Plus />} {isPicked ? t.sectors.picked : t.sectors.pick}
        </Button>
      </div>
    </div>
  );
}
