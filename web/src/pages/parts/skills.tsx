import { BookOpen, ChevronDown, Plus, X } from "lucide-react";
import { type FormEvent, useState } from "react";
import { useSWRConfig } from "swr";

import { api, useLive } from "../../api/client";
import {
  SaidSchema,
  type SkillShown,
  SkillShowSchema,
  SkillsSchema,
} from "../../api/schemas";
import { Button } from "../../components/ui/button";
import {
  Card,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
} from "../../components/ui/card";
import { Input } from "../../components/ui/input";
import { Label } from "../../components/ui/label";
import { toast } from "../../components/ui/toast";
import { fill, useT } from "../../i18n";
import { RowList } from "../approvals";
import { Failed, Loading } from "../state/tabs";
import { Empty, Lines, PartsPage, RecordCard } from "./common";

const LIST = "/api/parts/skills";

/** What was read, with the source and names it was read from: the yes sends those back. */
type Shown = { source: string; names: string[]; items: SkillShown[] };

function ShownSkill({ s }: { s: SkillShown }) {
  const t = useT().piezas.skills;
  return (
    <div className="flex min-w-0 flex-col gap-2 rounded-md border p-3">
      <span className="font-medium break-all">{s.name}</span>
      <RowList rows={s.rows} className="max-h-[20rem]" />
      <details className="group">
        <summary className="flex w-fit cursor-pointer list-none items-center gap-1.5 text-sm font-medium text-brand hover:underline">
          <ChevronDown className="size-4 transition-transform group-open:rotate-180" />
          {t.files} ({s.files.length})
        </summary>
        <div className="mt-2 flex flex-col gap-2">
          {s.files.map((f) => (
            <div key={f.path} className="flex min-w-0 flex-col gap-1">
              <span className="font-mono text-xs text-muted-foreground">
                {f.path}
              </span>
              <Lines lines={[f.text]} />
            </div>
          ))}
          {s.resources.length > 0 && (
            <>
              <span className="text-xs text-muted-foreground">
                {t.resources}
              </span>
              <Lines lines={s.resources.map((r) => `${r.path}  ${r.size} B`)} />
            </>
          )}
        </div>
      </details>
    </div>
  );
}

/** `clio skills add` with no terminal: read and shown whole first, and the yes adds what was shown. */
function Add() {
  const t = useT().piezas;
  const w = t.skills;
  const { mutate } = useSWRConfig();
  const [source, setSource] = useState("");
  const [names, setNames] = useState("");
  const [busy, setBusy] = useState(false);
  const [shown, setShown] = useState<Shown | null>(null);
  const fail = (e: unknown) =>
    toast({
      kind: "error",
      title: t.failed,
      body: e instanceof Error ? e.message : String(e),
    });
  const read = async (e: FormEvent) => {
    e.preventDefault();
    const s = {
      source: source.trim(),
      names: names.split(/\s+/).filter(Boolean),
    };
    setBusy(true);
    setShown(null);
    try {
      const r = await api(`${LIST}/show`, SkillShowSchema, {
        method: "POST",
        body: s,
      });
      setShown({ ...s, items: r.items });
    } catch (e) {
      fail(e);
    } finally {
      setBusy(false);
    }
  };
  const add = async () => {
    if (!shown) return;
    setBusy(true);
    try {
      const r = await api(`${LIST}/add`, SaidSchema, {
        method: "POST",
        body: {
          source: shown.source,
          names: shown.names,
          shown: shown.items.map((i) => i.sha256),
        },
      });
      toast({ kind: "ok", title: t.done, body: r.said });
      setShown(null);
    } catch (e) {
      fail(e);
    } finally {
      setBusy(false);
      void mutate(LIST);
    }
  };
  return (
    <Card>
      <CardHeader>
        <div className="flex flex-col gap-1.5">
          <CardTitle>{w.add}</CardTitle>
          <CardDescription>{w.addHelp}</CardDescription>
        </div>
      </CardHeader>
      <CardContent className="flex flex-col gap-4">
        <form
          onSubmit={(e) => void read(e)}
          className="grid gap-3 sm:grid-cols-[1fr_1fr_auto] sm:items-end"
        >
          <div className="flex flex-col gap-1.5">
            <Label htmlFor="skill-source">{w.source}</Label>
            <Input
              id="skill-source"
              value={source}
              placeholder={w.sourceHint}
              autoComplete="off"
              spellCheck={false}
              onChange={(e) => setSource(e.target.value)}
            />
          </div>
          <div className="flex flex-col gap-1.5">
            <Label htmlFor="skill-names">{w.names}</Label>
            <Input
              id="skill-names"
              value={names}
              autoComplete="off"
              spellCheck={false}
              onChange={(e) => setNames(e.target.value)}
            />
          </div>
          <Button type="submit" disabled={busy || !source.trim()}>
            <BookOpen /> {w.read}
          </Button>
        </form>
        {busy && !shown && (
          <p className="text-sm text-muted-foreground">{w.reading}</p>
        )}
        {shown && (
          <div className="flex flex-col gap-3">
            <p className="text-sm font-medium">
              {fill(w.found, { n: String(shown.items.length) })}
            </p>
            {shown.items.map((s) => (
              <ShownSkill key={s.name} s={s} />
            ))}
            <div className="flex flex-col-reverse gap-2 sm:flex-row sm:justify-end">
              <Button variant="outline" onClick={() => setShown(null)}>
                <X /> {w.discard}
              </Button>
              <Button
                disabled={busy || shown.items.length === 0}
                onClick={() => void add()}
              >
                <Plus /> {w.addShown}
              </Button>
            </div>
          </div>
        )}
      </CardContent>
    </Card>
  );
}

export function SkillsPage() {
  const w = useT().piezas.skills;
  const { data, error } = useLive(LIST, SkillsSchema);
  return (
    <PartsPage title={w.title} subtitle={w.subtitle}>
      <Add />
      {error ? (
        <Failed error={error} />
      ) : !data ? (
        <Loading />
      ) : data.skills.length === 0 ? (
        <Empty>{w.none}</Empty>
      ) : (
        <div className="flex flex-col gap-4">
          {data.skills.map((r) => (
            <RecordCard
              key={r.name}
              r={r}
              base={LIST}
              list={LIST}
              removeHelp={w.removeHelp}
            />
          ))}
        </div>
      )}
    </PartsPage>
  );
}
