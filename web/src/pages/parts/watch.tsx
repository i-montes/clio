import { LoaderCircle } from "lucide-react";
import { useState } from "react";
import { useSWRConfig } from "swr";

import { api } from "../../api/client";
import {
  JobSchema,
  type McpServer,
  SaidSchema,
  WatchOptionsSchema,
} from "../../api/schemas";
import type { z } from "zod";
import { Button } from "../../components/ui/button";
import { Dialog } from "../../components/ui/dialog";
import { Input } from "../../components/ui/input";
import { Select } from "../../components/ui/select";
import { Switch } from "../../components/ui/switch";
import { fill, useT } from "../../i18n";
import { when } from "../../lib/format";
import { useAct } from "./common";

type Options = z.infer<typeof WatchOptionsSchema>;

/** With more people than these, their list has a search of its own. */
const MANY = 12;

const loose = (s: string) =>
  s.normalize("NFD").replace(/\p{M}/gu, "").toLowerCase();
const keyOf = (p: { id: string; prop: string }) => `${p.id}:${p.prop}`;

/**
 * The switch of being told of new tasks (S-93), in connection `s`'s card. Turning it on asks who
 * they are and where they are assigned tasks: the connection tells what there is to choose, on a
 * job of Clio's. On, it says what is looked at, and how many of theirs it found there.
 */
export function Watch({
  s,
  watch,
  list,
}: {
  s: McpServer;
  watch: NonNullable<McpServer["watch"]>;
  /** The address of the list the switch is read from. */
  list: string;
}) {
  const t = useT().piezas;
  const w = t.mcp.watch;
  const path = `${list}/${encodeURIComponent(s.name)}/watch`;
  const { mutate } = useSWRConfig();
  const { busy, run } = useAct();
  const [open, setOpen] = useState(false);
  /** What Clio is at (`look`: what there is to choose; `start`: what is theirs already). */
  const [going, setGoing] = useState<"look" | "start" | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [options, setOptions] = useState<Options | null>(null);
  const [person, setPerson] = useState(watch.person);
  const [places, setPlaces] = useState(() => watch.places.map(keyOf));
  const [find, setFind] = useState("");

  /** Asks Clio for `body`, and waits for what came of it. */
  const ask = async (
    what: "look" | "start",
    body: object,
    then: (said: string) => void,
  ) => {
    setGoing(what);
    setError(null);
    try {
      await api(path, SaidSchema, { method: "POST", body });
      let job = await api(path, JobSchema);
      while (job.running) {
        await new Promise((r) => setTimeout(r, 700));
        job = await api(path, JobSchema);
      }
      if (job.error) setError(job.error);
      else then(job.said ?? "");
    } catch {
      setError(t.mcp.tryAgain);
    } finally {
      setGoing(null);
    }
  };
  const look = () =>
    void ask("look", {}, (said) =>
      setOptions(WatchOptionsSchema.parse(JSON.parse(said))),
    );
  const chosen = options?.places.filter((p) => places.includes(keyOf(p))) ?? [];
  const known = options?.people.some((p) => p.id === person);
  const start = () =>
    void ask("start", { on: true, person, places: chosen }, () => {
      setOpen(false);
      void mutate(list);
    });
  const turn = (on: boolean) => {
    if (!on) return void run(path, { on: false }, [list]);
    setOpen(true);
    look();
  };

  const empty = watch.places.filter((p) => p.yours === 0);
  const says = !watch.on
    ? w.help
    : watch.failing_ms !== null
      ? fill(w.failing, { time: when(watch.failing_ms) })
      : empty.length > 0
        ? fill(w.none, { names: empty.map((p) => p.name).join(", ") })
        : fill(w.watching, {
            places: watch.places
              .map((p) =>
                fill(p.yours === 1 ? w.one : w.many, {
                  name: p.name,
                  n: String(p.yours),
                }),
              )
              .join(", "),
          });
  return (
    <div className="flex items-start justify-between gap-3 border-t pt-3">
      <div className="flex min-w-0 flex-col gap-0.5">
        <span className="text-sm font-medium">{w.title}</span>
        <span
          className={`text-xs wrap-anywhere ${watch.on && empty.length > 0 ? "text-warning" : "text-muted-foreground"}`}
        >
          {says}
        </span>
      </div>
      <Switch
        checked={watch.on}
        disabled={busy !== null || going !== null}
        aria-label={w.title}
        onCheckedChange={turn}
      />
      <Dialog
        open={open}
        onClose={() => setOpen(false)}
        title={w.title}
        closeLabel={t.close}
        footer={
          options ? (
            <Button
              disabled={going !== null || !known || chosen.length === 0}
              onClick={start}
            >
              {going === "start" && <LoaderCircle className="animate-spin" />}
              {w.start}
            </Button>
          ) : (
            error && (
              <Button disabled={going !== null} onClick={look}>
                {w.again}
              </Button>
            )
          )
        }
      >
        {options && (
          <>
            <div className="flex flex-col gap-2">
              <label htmlFor="watch-person" className="text-sm font-medium">
                {w.who}
              </label>
              {options.people.length > MANY && (
                <Input
                  type="search"
                  value={find}
                  placeholder={w.find}
                  aria-label={w.find}
                  onChange={(e) => setFind(e.target.value)}
                />
              )}
              <Select
                id="watch-person"
                value={known ? person : ""}
                onChange={(e) => setPerson(e.target.value)}
              >
                <option value="" disabled>
                  {w.pick}
                </option>
                {options.people
                  .filter(
                    (p) =>
                      p.id === person || loose(p.name).includes(loose(find)),
                  )
                  .map((p) => (
                    <option key={p.id} value={p.id}>
                      {p.name}
                    </option>
                  ))}
              </Select>
            </div>
            <fieldset className="flex flex-col gap-2">
              <legend className="mb-2 text-sm font-medium">{w.where}</legend>
              <div className="flex max-h-60 flex-col gap-2 overflow-y-auto">
                {options.places.map((p) => (
                  <label
                    key={keyOf(p)}
                    className="flex items-center gap-2 text-sm"
                  >
                    <input
                      type="checkbox"
                      className="size-4 shrink-0 accent-current"
                      checked={places.includes(keyOf(p))}
                      onChange={(e) =>
                        setPlaces(
                          e.target.checked
                            ? [...places, keyOf(p)]
                            : places.filter((k) => k !== keyOf(p)),
                        )
                      }
                    />
                    <span className="min-w-0 wrap-anywhere">{p.name}</span>
                  </label>
                ))}
              </div>
            </fieldset>
          </>
        )}
        {going && (
          <p
            role="status"
            className="flex items-center gap-2 text-sm text-muted-foreground"
          >
            <LoaderCircle className="size-4 animate-spin" />
            {going === "look" ? w.reading : w.counting}
          </p>
        )}
        {error && (
          <p role="alert" className="text-sm text-destructive">
            {error}
          </p>
        )}
      </Dialog>
    </div>
  );
}
