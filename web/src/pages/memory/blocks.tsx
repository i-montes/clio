import { Check, Pencil, Plus, Trash2, X } from "lucide-react";
import { useState } from "react";

import { BLOCKS, type Blocks as BlocksData } from "../../api/schemas";
import { Alert, AlertDescription } from "../../components/ui/alert";
import { Button } from "../../components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "../../components/ui/card";
import { Textarea } from "../../components/ui/textarea";
import { Skeleton } from "../../components/ui/skeleton";
import { fill, useT } from "../../i18n";
import { memoryApi, refresh, useBlocks } from "./api";
import { why } from "./panel";

type Name = (typeof BLOCKS)[number];

/** One entry: its text, and in place, its editor. */
function Entry({
  block,
  entry,
  max,
  onSaved,
}: {
  block: Name;
  entry: { id: number; text: string };
  max: number;
  onSaved: (b: BlocksData) => void;
}) {
  const t = useT().memory;
  const [mode, setMode] = useState<"view" | "edit" | "remove">("view");
  const [text, setText] = useState(entry.text);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const run = async (body: Parameters<typeof memoryApi.block>[0]) => {
    setBusy(true);
    setError(null);
    try {
      onSaved(await memoryApi.block(body));
      setMode("view");
      void refresh();
    } catch (e) {
      setError(why(e));
    } finally {
      setBusy(false);
    }
  };
  if (mode === "edit")
    return (
      <li className="flex flex-col gap-2">
        <Textarea value={text} onChange={(e) => setText(e.target.value)} rows={3} maxLength={max} autoFocus aria-label={t.textLabel} className="font-sans" />
        <div className="flex items-center gap-2">
          <Button size="sm" disabled={busy || !text.trim() || text.trim() === entry.text} onClick={() => void run({ op: "replace", block, id: entry.id, text })}>
            <Check /> {t.save}
          </Button>
          <Button size="sm" variant="ghost" onClick={() => (setMode("view"), setText(entry.text), setError(null))}>
            {t.cancel}
          </Button>
          <span className="ml-auto text-xs text-muted-foreground tabular-nums">
            {fill(t.blocks.chars, { n: String(text.length), max: String(max) })}
          </span>
        </div>
        {error && <p role="alert" className="text-sm text-destructive">{error}</p>}
      </li>
    );
  return (
    <li className="group/entry flex flex-col gap-2 rounded-lg px-2 py-1.5 hover:bg-accent/50">
      <div className="flex items-start gap-2">
        <p className="flex-1 text-sm leading-relaxed break-words whitespace-pre-wrap">{entry.text}</p>
        <div className="flex shrink-0 gap-0.5 opacity-70 group-hover/entry:opacity-100">
          <Button size="icon" variant="ghost" className="size-7" onClick={() => setMode("edit")} aria-label={t.edit} title={t.edit}>
            <Pencil />
          </Button>
          <Button size="icon" variant="ghost" className="size-7 text-destructive hover:text-destructive" onClick={() => setMode("remove")} aria-label={t.blocks.remove} title={t.blocks.remove}>
            <Trash2 />
          </Button>
        </div>
      </div>
      {mode === "remove" && (
        <div className="flex flex-wrap items-center gap-2 rounded-md bg-destructive/5 p-2 text-sm">
          <span className="flex-1">{t.blocks.removeConfirm}</span>
          <Button size="sm" variant="destructive" disabled={busy} onClick={() => void run({ op: "remove", block, id: entry.id })}>
            {t.blocks.remove}
          </Button>
          <Button size="sm" variant="ghost" onClick={() => setMode("view")}>
            <X />
          </Button>
        </div>
      )}
      {error && <p role="alert" className="text-sm text-destructive">{error}</p>}
    </li>
  );
}

function AddEntry({ block, max, onSaved }: { block: Name; max: number; onSaved: (b: BlocksData) => void }) {
  const t = useT().memory;
  const [text, setText] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const add = async () => {
    setBusy(true);
    setError(null);
    try {
      onSaved(await memoryApi.block({ op: "add", block, text }));
      setText("");
      void refresh();
    } catch (e) {
      setError(why(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <form
      className="flex flex-col gap-2"
      onSubmit={(e) => {
        e.preventDefault();
        void add();
      }}
    >
      <div className="flex gap-2">
        <Textarea
          value={text}
          onChange={(e) => setText(e.target.value)}
          placeholder={t.blocks.placeholder}
          aria-label={`${t.blocks.add}: ${t.blocks.names[block]}`}
          rows={1}
          maxLength={max}
          className="min-h-9 resize-y font-sans"
        />
        <Button type="submit" variant="outline" disabled={busy || !text.trim()} className="shrink-0">
          <Plus /> {t.blocks.add}
        </Button>
      </div>
      {error && <p role="alert" className="text-sm text-destructive">{error}</p>}
    </form>
  );
}

/** The person's blocks: read and edited whole, as the person. */
export function Blocks() {
  const t = useT().memory;
  const { data, error, mutate } = useBlocks();
  const saved = (b: BlocksData) => void mutate(b, { revalidate: false });
  return (
    <div className="mx-auto flex w-full max-w-5xl flex-col gap-4 px-4 py-6 md:px-10">
      <p className="text-sm text-muted-foreground">{t.blocks.help}</p>
      {error && (
        <Alert variant="destructive">
          <AlertDescription>{why(error)}</AlertDescription>
        </Alert>
      )}
      <div className="grid gap-4 lg:grid-cols-2">
        {data
          ? data.blocks.map((b) => (
              <Card key={b.name}>
                <CardHeader className="flex-col gap-1">
                  <CardTitle className="text-base text-foreground">{t.blocks.names[b.name]}</CardTitle>
                  <p className="text-sm text-muted-foreground">{t.blocks.about[b.name]}</p>
                </CardHeader>
                <CardContent className="flex flex-col gap-3">
                  {b.entries.length === 0 ? (
                    <p className="text-sm text-muted-foreground">{t.blocks.empty}</p>
                  ) : (
                    <ul className="-mx-2 flex flex-col gap-1">
                      {b.entries.map((e) => (
                        <Entry key={e.id} block={b.name} entry={e} max={data.entry_chars} onSaved={saved} />
                      ))}
                    </ul>
                  )}
                  <AddEntry block={b.name} max={data.entry_chars} onSaved={saved} />
                </CardContent>
              </Card>
            ))
          : BLOCKS.map((b) => <Skeleton key={b} className="h-48 rounded-xl" />)}
      </div>
    </div>
  );
}
