import { useSigma } from "@react-sigma/core";
import {
  ChevronDown,
  Filter,
  Maximize,
  Minus,
  Pencil,
  Plus,
  RotateCcw,
  Save,
  Search,
  Shapes,
  X,
} from "lucide-react";
import { type ReactNode, useEffect, useMemo, useRef, useState } from "react";

import { ACTORS, CATEGORIES, type MemoryNode, type Sector } from "../../api/schemas";
import { Button } from "../../components/ui/button";
import { Input } from "../../components/ui/input";
import { Select } from "../../components/ui/select";
import { Tooltip } from "../../components/ui/tooltip";
import { fill, useT } from "../../i18n";
import { cn } from "../../lib/utils";
import { type EdgeAttrs, nodeKey, type NodeAttrs, titleOf } from "./graph";
import { fold, type Group } from "./map";
import { CategoryDot } from "./panel";
import { SectorDot } from "./sectors";
import { noFilters, useMap } from "./store";

/** The search box: `/` focuses it, Enter (or a click) flies to the memory found. */
export function SearchBox({
  nodes,
  query,
  setQuery,
}: {
  nodes: MemoryNode[];
  query: string;
  setQuery: (q: string) => void;
}) {
  const t = useT().memory;
  const centerOn = useMap((s) => s.centerOn);
  const input = useRef<HTMLInputElement>(null);
  const [open, setOpen] = useState(false);
  const [active, setActive] = useState(0);
  const folded = useMemo(() => nodes.map((n) => [n, fold(titleOf(n)), fold(n.text)] as const), [nodes]);
  const results = useMemo(() => {
    const q = fold(query.trim());
    if (q.length < 2) return [];
    return folded
      .filter(([, title, text]) => title.includes(q) || text.includes(q))
      .sort(([a, at], [b, bt]) => Number(bt.includes(q)) - Number(at.includes(q)) || b.uses - a.uses)
      .slice(0, 8)
      .map(([n]) => n);
  }, [folded, query]);

  useEffect(() => {
    const key = (e: KeyboardEvent) => {
      const typing = e.target instanceof HTMLElement && e.target.closest("input, textarea, select, [contenteditable]");
      if (e.key === "/" && !typing) {
        e.preventDefault();
        input.current?.focus();
      } else if (e.key === "Escape" && !typing) {
        useMap.getState().escape();
      }
    };
    window.addEventListener("keydown", key);
    return () => window.removeEventListener("keydown", key);
  }, []);

  const pick = (n: MemoryNode) => {
    centerOn(nodeKey(n.id));
    setOpen(false);
    input.current?.blur();
  };
  return (
    <div className="relative w-full md:w-80">
      <Search className="pointer-events-none absolute top-1/2 left-3 z-10 size-4 -translate-y-1/2 text-muted-foreground" />
      <Input
        ref={input}
        type="search"
        value={query}
        placeholder={t.search}
        aria-label={t.search}
        aria-expanded={open && results.length > 0}
        aria-controls="memory-results"
        role="combobox"
        className="h-10 bg-card/95 pr-12 pl-9 shadow-sm backdrop-blur"
        onChange={(e) => {
          setQuery(e.target.value);
          setActive(0);
          setOpen(true);
        }}
        onFocus={() => setOpen(true)}
        onBlur={() => setTimeout(() => setOpen(false), 150)}
        onKeyDown={(e) => {
          if (e.key === "ArrowDown") {
            e.preventDefault();
            setActive((a) => Math.min(a + 1, results.length - 1));
          } else if (e.key === "ArrowUp") {
            e.preventDefault();
            setActive((a) => Math.max(a - 1, 0));
          } else if (e.key === "Enter" && results[active]) {
            pick(results[active]);
          } else if (e.key === "Escape") {
            setQuery("");
            input.current?.blur();
          }
        }}
      />
      <kbd className="pointer-events-none absolute top-1/2 right-3 hidden -translate-y-1/2 rounded border bg-muted px-1.5 font-mono text-[11px] text-muted-foreground md:block">
        /
      </kbd>
      {open && query.trim().length >= 2 && (
        <ul
          id="memory-results"
          role="listbox"
          className="absolute top-full right-0 left-0 z-40 mt-1.5 overflow-hidden rounded-xl border bg-card py-1 shadow-xl"
        >
          {results.length === 0 ? (
            <li className="px-3 py-2 text-sm text-muted-foreground">{t.noResults}</li>
          ) : (
            results.map((n, i) => (
              <li key={n.id} role="option" aria-selected={i === active}>
                <button
                  type="button"
                  onMouseDown={(e) => e.preventDefault()}
                  onClick={() => pick(n)}
                  onMouseEnter={() => setActive(i)}
                  className={cn(
                    "flex w-full items-start gap-2.5 px-3 py-2 text-left",
                    i === active && "bg-accent",
                  )}
                >
                  <CategoryDot category={n.category} className="mt-1.5" />
                  <span className="flex min-w-0 flex-col">
                    <span className="truncate text-sm font-medium">{titleOf(n)}</span>
                    <span className="truncate text-xs text-muted-foreground">{n.text}</span>
                  </span>
                </button>
              </li>
            ))
          )}
        </ul>
      )}
    </div>
  );
}

function Chip({
  on,
  onClick,
  children,
}: {
  on: boolean;
  onClick: () => void;
  children: ReactNode;
}) {
  return (
    <button
      type="button"
      aria-pressed={on}
      onClick={onClick}
      className={cn(
        "inline-flex items-center gap-1.5 rounded-full border px-2.5 py-1 text-xs font-medium transition-colors",
        on ? "border-foreground/30 bg-accent text-foreground" : "text-muted-foreground hover:bg-accent/60",
      )}
    >
      {children}
    </button>
  );
}

const toggle = <T,>(list: T[], v: T) => (list.includes(v) ? list.filter((x) => x !== v) : [...list, v]);

/** The filters, in a card that opens from the toolbar. */
export function FilterCard({ projects, sectors, onClose }: { projects: string[]; sectors: Sector[]; onClose: () => void }) {
  const t = useT().memory;
  const { filters, setFilters } = useMap();
  return (
    <div className="pointer-events-auto flex w-full flex-col gap-4 rounded-2xl border bg-card/95 p-4 shadow-xl backdrop-blur md:w-80">
      <div className="flex items-center justify-between">
        <h2 className="text-sm font-semibold">{t.filters}</h2>
        <div className="flex items-center gap-1">
          <Button size="sm" variant="ghost" onClick={() => setFilters(noFilters)}>
            {t.clearFilters}
          </Button>
          <Button size="icon" variant="ghost" className="size-8" onClick={onClose} aria-label={t.close}>
            <X />
          </Button>
        </div>
      </div>
      <fieldset className="flex flex-col gap-2">
        <legend className="mb-2 text-xs font-semibold text-muted-foreground uppercase">{t.category}</legend>
        <div className="flex flex-wrap gap-1.5">
          {CATEGORIES.map((c) => (
            <Chip key={c} on={filters.categories.includes(c)} onClick={() => setFilters({ categories: toggle(filters.categories, c) })}>
              <CategoryDot category={c} /> {t.categories[c]}
            </Chip>
          ))}
        </div>
      </fieldset>
      {sectors.length > 0 && (
        <fieldset className="flex flex-col gap-2">
          <legend className="mb-2 text-xs font-semibold text-muted-foreground uppercase">{t.sectors.title}</legend>
          <div className="flex flex-wrap gap-1.5">
            {sectors.map((s) => (
              <Chip key={s.id} on={filters.sectors.includes(s.id)} onClick={() => setFilters({ sectors: toggle(filters.sectors, s.id) })}>
                <SectorDot color={s.color} /> {s.name}
              </Chip>
            ))}
          </div>
        </fieldset>
      )}
      <fieldset className="flex flex-col gap-2">
        <legend className="mb-2 text-xs font-semibold text-muted-foreground uppercase">{t.actor}</legend>
        <div className="flex flex-wrap gap-1.5">
          {ACTORS.map((a) => (
            <Chip key={a} on={filters.actors.includes(a)} onClick={() => setFilters({ actors: toggle(filters.actors, a) })}>
              <span className={cn("actor-mark", `actor-${a}`)} aria-hidden /> {t.actors[a]}
            </Chip>
          ))}
        </div>
      </fieldset>
      <label className="flex flex-col gap-1.5 text-xs font-semibold text-muted-foreground uppercase">
        {t.project}
        <Select
          className="normal-case"
          value={filters.project ?? ""}
          onChange={(e) => setFilters({ project: e.target.value || null })}
        >
          <option value="">{t.allProjects}</option>
          {projects.map((p) => (
            <option key={p} value={p}>
              {p}
            </option>
          ))}
        </Select>
        <span className="font-normal normal-case">{t.projectHelp}</span>
      </label>
      <label className="flex flex-col gap-1.5 text-xs font-semibold text-muted-foreground uppercase">
        {t.when}
        <Select
          className="normal-case"
          value={filters.days ?? ""}
          onChange={(e) => setFilters({ days: e.target.value ? Number(e.target.value) : null })}
        >
          <option value="">{t.anyTime}</option>
          {[7, 30, 90].map((d) => (
            <option key={d} value={d}>
              {fill(t.lastDays, { n: String(d) })}
            </option>
          ))}
          <option value={365}>{t.lastYear}</option>
        </Select>
      </label>
      <label className="flex items-center gap-2 text-sm">
        <input
          type="checkbox"
          className="size-4 accent-current"
          checked={filters.pinnedOnly}
          onChange={(e) => setFilters({ pinnedOnly: e.target.checked })}
        />
        {t.pinnedOnly}
      </label>
    </div>
  );
}

export const activeFilters = (f: ReturnType<typeof useMap.getState>["filters"]) =>
  f.categories.length +
  f.actors.length +
  f.sectors.length +
  (f.project ? 1 : 0) +
  (f.pinnedOnly ? 1 : 0) +
  (f.days ? 1 : 0);

/** Zoom, fit and lay out again. */
export function ViewButtons({ onRelayout, laying }: { onRelayout: () => void; laying: boolean }) {
  const t = useT().memory;
  const sigma = useSigma();
  const cam = () => sigma.getCamera();
  const btn = "size-9 rounded-none first:rounded-t-xl last:rounded-b-xl";
  return (
    <div className="pointer-events-auto flex flex-col overflow-hidden rounded-xl border bg-card/95 shadow-sm backdrop-blur">
      <Button variant="ghost" size="icon" className={btn} onClick={() => void cam().animatedZoom({ duration: 250 })} aria-label={t.zoomIn} title={t.zoomIn}>
        <Plus />
      </Button>
      <Button variant="ghost" size="icon" className={btn} onClick={() => void cam().animatedUnzoom({ duration: 250 })} aria-label={t.zoomOut} title={t.zoomOut}>
        <Minus />
      </Button>
      <Button variant="ghost" size="icon" className={btn} onClick={() => void cam().animatedReset({ duration: 400 })} aria-label={t.fit} title={t.fit}>
        <Maximize />
      </Button>
      <Button
        variant="ghost"
        size="icon"
        className={cn(btn, laying && "animate-spin")}
        onClick={onRelayout}
        disabled={laying}
        aria-label={t.relayout}
        title={t.relayoutHelp}
      >
        <RotateCcw />
      </Button>
    </div>
  );
}

/** What the colours, rings and groups mean; where the groups are picked. */
export function Legend({
  nodes,
  groups,
  sectors,
  canNear,
  nearPartial,
}: {
  nodes: MemoryNode[];
  groups: Group[];
  sectors: Sector[];
  canNear: boolean;
  nearPartial: boolean;
}) {
  const t = useT().memory;
  const sigma = useSigma<NodeAttrs, EdgeAttrs>();
  const { colorBy, setColorBy, near, setNear, group, setGroup, sector, setSector, filters, setFilters, setSectorForm } = useMap();
  const picked = groups.find((g) => g.id === group);
  // A suggested group becomes a sector with its memories, its words for a name and its colour.
  const saveGroup = (g: Group) =>
    setSectorForm({
      mode: "new",
      members: sigma
        .getGraph()
        .filterNodes((_, a) => a.group === g.id)
        .map(Number),
      name: g.name.slice(0, 60),
      color: g.color,
    });
  const [open, setOpen] = useState(false);
  const counts = useMemo(() => {
    const c = new Map<string, number>();
    for (const n of nodes) c.set(n.category ?? "", (c.get(n.category ?? "") ?? 0) + 1);
    return c;
  }, [nodes]);
  const big = groups.slice(0, 12);
  return (
    <div className="pointer-events-auto flex max-h-[min(70svh,34rem)] w-[min(100%,20rem)] flex-col overflow-hidden rounded-2xl border bg-card/95 shadow-sm backdrop-blur">
      <button
        type="button"
        onClick={() => setOpen(!open)}
        aria-expanded={open}
        className="flex items-center gap-2 px-3.5 py-2.5 text-sm font-semibold"
      >
        <Shapes className="size-4 text-muted-foreground" /> {t.legend}
        <ChevronDown className={cn("ml-auto size-4 transition-transform", !open && "-rotate-90")} />
      </button>
      {open && (
        <div className="flex min-h-0 flex-col gap-3 overflow-y-auto border-t px-3.5 py-3">
          <div className="grid grid-cols-3 rounded-lg bg-muted p-0.5 text-xs font-medium" role="radiogroup" aria-label={t.colorBy}>
            {(["category", "sector", "group"] as const).map((c) => (
              <button
                key={c}
                type="button"
                role="radio"
                aria-checked={colorBy === c}
                onClick={() => setColorBy(c)}
                className={cn("rounded-md px-2 py-1.5", colorBy === c ? "bg-card shadow-xs" : "text-muted-foreground")}
              >
                {c === "category" ? t.byCategory : c === "sector" ? t.bySector : t.byGroup}
              </button>
            ))}
          </div>
          {colorBy === "category" ? (
            <ul className="grid grid-cols-2 gap-0.5">
              {[...CATEGORIES, null].map((c) => {
                const n = counts.get(c ?? "") ?? 0;
                if (!n) return null;
                const on = c !== null && filters.categories.includes(c);
                return (
                  <li key={c ?? "none"}>
                    <button
                      type="button"
                      disabled={c === null}
                      onClick={() => c && setFilters({ categories: toggle(filters.categories, c) })}
                      title={c ? t.categories[c] : t.noCategory}
                      className={cn("flex w-full items-center gap-1.5 rounded-md px-1.5 py-1 text-left text-xs hover:bg-accent", on && "bg-accent font-medium")}
                    >
                      <CategoryDot category={c} />
                      <span className="min-w-0 flex-1 truncate">{c ? t.categories[c] : t.noCategory}</span>
                      <span className="text-xs text-muted-foreground tabular-nums">{n}</span>
                    </button>
                  </li>
                );
              })}
            </ul>
          ) : colorBy === "sector" ? (
            <div className="flex flex-col gap-2">
              <p className="text-xs text-muted-foreground">{t.sectors.help}</p>
              {sectors.length === 0 ? (
                <p className="text-sm text-muted-foreground">{t.sectors.none}</p>
              ) : (
                <ul className="flex flex-col gap-0.5">
                  {sectors.map((s) => (
                    <li key={s.id} className="flex items-center">
                      <button
                        type="button"
                        onClick={() => setSector(sector === s.id ? null : s.id)}
                        aria-pressed={sector === s.id}
                        className={cn("flex min-w-0 flex-1 items-center gap-2 rounded-md px-1.5 py-1 text-left text-sm hover:bg-accent", sector === s.id && "bg-accent font-medium")}
                      >
                        <SectorDot color={s.color} />
                        <span className="min-w-0 flex-1 truncate">{s.name}</span>
                        <span className="text-xs text-muted-foreground tabular-nums">{s.size}</span>
                      </button>
                      <Button
                        variant="ghost"
                        size="icon"
                        className="size-7 shrink-0"
                        onClick={() => setSectorForm({ mode: "edit", id: s.id, name: s.name, color: s.color })}
                        aria-label={fill(t.sectors.edit, { name: s.name })}
                        title={fill(t.sectors.edit, { name: s.name })}
                      >
                        <Pencil />
                      </Button>
                    </li>
                  ))}
                </ul>
              )}
            </div>
          ) : (
            <div className="flex flex-col gap-2">
              <p className="text-xs text-muted-foreground">{t.groupsHelp}</p>
              <ul className="flex flex-col gap-0.5">
                {big.map((g) => (
                  <li key={g.id}>
                    <button
                      type="button"
                      onClick={() => setGroup(group === g.id ? null : g.id)}
                      aria-pressed={group === g.id}
                      className={cn("flex w-full items-center gap-2 rounded-md px-1.5 py-1 text-left text-sm hover:bg-accent", group === g.id && "bg-accent font-medium")}
                    >
                      <span className={cn("size-2.5 shrink-0 rounded-full", `group-${g.id}`)} aria-hidden />
                      <span className="min-w-0 flex-1 truncate">{g.name || `#${g.id + 1}`}</span>
                      <span className="text-xs text-muted-foreground tabular-nums">{g.size}</span>
                    </button>
                  </li>
                ))}
              </ul>
              {groups.length > big.length && (
                <p className="text-xs text-muted-foreground">{fill(t.otherGroups, { n: String(groups.length - big.length) })}</p>
              )}
              {picked ? (
                <Button size="sm" variant="outline" className="self-start" onClick={() => saveGroup(picked)}>
                  <Save /> {t.saveSector}
                </Button>
              ) : (
                <Tooltip id="sector-pick-group" text={t.pickGroup} className="self-start">
                  <Button size="sm" variant="outline" disabled aria-describedby="sector-pick-group" className="pointer-events-none">
                    <Save /> {t.saveSector}
                  </Button>
                </Tooltip>
              )}
            </div>
          )}
          <div className="flex flex-col gap-1.5 border-t pt-3">
            <span className="text-xs font-semibold text-muted-foreground uppercase">{t.shapes}</span>
            {ACTORS.map((a) => (
              <span key={a} className="flex items-center gap-2 text-sm">
                <span className={cn("actor-mark", `actor-${a}`)} aria-hidden />
                {t.actors[a]}
                <span className="text-xs text-muted-foreground">· {t.actorsHelp[a]}</span>
              </span>
            ))}
          </div>
          <div className="flex flex-col gap-1 border-t pt-3">
            <label className={cn("flex items-center gap-2 text-sm", !canNear && "opacity-60")}>
              <input
                type="checkbox"
                className="size-4"
                checked={near && canNear}
                disabled={!canNear}
                onChange={(e) => setNear(e.target.checked)}
              />
              {t.near}
            </label>
            <span className="text-xs text-muted-foreground">{canNear ? t.nearHelp : t.nearOff}</span>
            {near && nearPartial && <span className="text-xs text-warning">{t.nearPartial}</span>}
          </div>
        </div>
      )}
    </div>
  );
}

/** The toolbar's filter button, with how many filters are on. */
export function FilterButton({ count, open, onClick }: { count: number; open: boolean; onClick: () => void }) {
  const t = useT().memory;
  return (
    <Button
      variant="outline"
      className="pointer-events-auto h-10 bg-card/95 shadow-sm backdrop-blur"
      onClick={onClick}
      aria-expanded={open}
    >
      <Filter /> <span className="hidden sm:inline">{t.filters}</span>
      {count > 0 && <span className="rounded-full bg-brand px-1.5 text-xs font-semibold text-stone-900">{count}</span>}
    </Button>
  );
}
