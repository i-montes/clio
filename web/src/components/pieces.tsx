import { ChevronRight, Search } from "lucide-react";
import { useState } from "react";
import { Link } from "react-router";
import useSWR from "swr";
import type { z } from "zod";

import { api } from "../api/client";
import { McpListSchema, ServicesSchema, SkillsSchema } from "../api/schemas";
import { fill, useT } from "../i18n";
import { cn } from "../lib/utils";
import { chip, focus, press } from "./design";
import { sheet } from "./options";
import { Dialog } from "./ui/dialog";

type Piece = { name: string; about: string; on: boolean; tag?: string; to: string };

const useList = <S extends z.ZodType>(open: boolean, path: string, schema: S) =>
  useSWR(open ? path : null, (p: string) => api(p, schema)).data;

/**
 * «Piezas»: the MCP servers, skills and services with their state, to look one up. Each row opens
 * its page under /parts, where it is turned on, signed in to or added.
 */
export function Pieces({ open, onClose }: { open: boolean; onClose: () => void }) {
  const t = useT();
  const w = t.web.parts;
  const [tab, setTab] = useState<"mcp" | "skills" | "services">("mcp");
  const [q, setQ] = useState("");
  const mcp = useList(open, "/api/parts/mcp", McpListSchema);
  const skills = useList(open, "/api/parts/skills", SkillsSchema);
  const services = useList(open, "/api/parts/services", ServicesSchema);
  const lists: Record<typeof tab, Piece[]> = {
    mcp: [
      ...(mcp?.servers ?? []).map((s) => ({
        name: s.name,
        about: s.description,
        on: s.on && !s.last_error,
        tag: s.last_error ? s.state : s.on ? undefined : w.off,
        to: "/parts",
      })),
      ...(mcp?.catalog ?? [])
        .filter((c) => !c.installed)
        .map((c) => ({ name: c.name, about: c.lines[0] ?? "", on: false, tag: w.add, to: "/parts" })),
    ],
    skills: (skills?.skills ?? []).map((s) => ({
      name: s.name,
      about: s.description,
      on: s.enabled,
      tag: s.enabled ? undefined : w.off,
      to: "/parts/skills",
    })),
    services: (services?.services ?? []).map((s) => ({
      name: s.name,
      about: s.description,
      on: s.enabled,
      tag: s.enabled ? undefined : w.off,
      to: "/parts/services",
    })),
  };
  const on = Object.values(lists)
    .flat()
    .filter((p) => p.on).length;
  const names = { mcp: "MCP", skills: "Skills", services: w.services };
  const shown = lists[tab].filter((p) => `${p.name} ${p.about}`.toLowerCase().includes(q.trim().toLowerCase()));
  return (
    <Dialog
      open={open}
      onClose={onClose}
      title={
        <span className="flex items-center gap-2.5">
          {t.web.pieces}
          <span className="rounded-[14px] bg-soft px-[11px] py-[5px] text-xs font-normal text-ink2">
            {fill(w.on, { n: String(on) })}
          </span>
        </span>
      }
      closeLabel={w.done}
      className={cn(sheet, "h-[88svh] sm:h-[80svh]")}
    >
      <div className="flex rounded-[10px] bg-soft p-[3px]" role="tablist">
        {(["mcp", "skills", "services"] as const).map((k) => (
          <button
            key={k}
            type="button"
            role="tab"
            aria-selected={tab === k}
            onClick={() => setTab(k)}
            className={cn(
              "flex-1 rounded-lg py-[5px] text-[13px] text-muted-foreground transition-colors hover:text-foreground",
              focus,
              tab === k && "bg-background font-medium text-foreground shadow-sm",
            )}
          >
            {names[k]}
          </button>
        ))}
      </div>
      <label className="flex items-center gap-2 rounded-[14px] bg-soft px-3 py-2.5 text-muted-foreground focus-within:ring-[3px] focus-within:ring-ring/60">
        <Search className="size-[17px]" strokeWidth={1.7} />
        <input
          value={q}
          onChange={(e) => setQ(e.target.value)}
          placeholder={fill(w.search, { tab: names[tab] })}
          aria-label={fill(w.search, { tab: names[tab] })}
          autoComplete="off"
          className="flex-1 bg-transparent text-[14.5px] text-foreground outline-none"
        />
      </label>
      <ul className="-mx-2 flex min-h-0 flex-1 flex-col overflow-y-auto px-2">
        {shown.map((p) => (
          <li key={`${p.to}:${p.name}`} className="border-b last:border-0">
            <Link to={p.to} onClick={onClose} className={cn("-mx-2 flex items-center gap-3 rounded-xl px-2 py-3", press)}>
              <span className="grid size-10 shrink-0 place-items-center rounded-[11px] bg-soft font-display text-[15px] font-semibold text-ink2 uppercase">
                {p.name[0]}
              </span>
              <span className="min-w-0 flex-1">
                <b className="flex items-center gap-2 text-[14.5px] font-medium">
                  <span className="truncate">{p.name}</span>
                  {p.tag && (
                    <span
                      className={cn(
                        "rounded-lg px-2 py-px text-[11px] font-medium",
                        p.tag === w.add ? "bg-soft text-ink2" : "bg-seal/12 text-seal",
                      )}
                    >
                      {p.tag}
                    </span>
                  )}
                </b>
                <span className="block truncate text-[12.5px] text-muted-foreground">{p.about}</span>
              </span>
              <ChevronRight className="size-4 text-muted-foreground" />
            </Link>
          </li>
        ))}
        {shown.length === 0 && <li className="py-10 text-center text-sm text-muted-foreground">{w.none}</li>}
      </ul>
      <Link to="/parts" onClick={onClose} className={cn(chip(false), "self-center")}>
        {w.open}
      </Link>
    </Dialog>
  );
}
