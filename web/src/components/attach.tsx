import { File as FileIcon, X } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import useSWR from "swr";

import { imageOf, upload } from "../api/channels";
import { fill, useT } from "../i18n";
import { cn } from "../lib/utils";
import { focus, press } from "./design";
import { toast } from "./ui/toast";

/** What the server takes: files in a message, and each one's bytes. */
const MAX_FILES = 10;
const MAX_FILE = 25 * 1024 * 1024;

/** The images the model sees, up to 3.75 MB; past this size, or of another type, they are redrawn. */
const SEEN = ["image/png", "image/jpeg", "image/gif", "image/webp"];
const HEAVY = 3.5 * 1024 * 1024;
/** The longest side of one redrawn. */
const SIDE = 2560;

const IMAGE = /\.(png|jpe?g|gif|webp)$/i;

/** A file of the message being written: going up, kept (`name`), or not (`error`, and `retry` when it may go again). */
export type Attached = {
  id: number;
  label: string;
  preview?: string;
  part: number;
  name?: string;
  error?: string;
  retry?: () => void;
};

/** `file` as it goes up: a photo too heavy for the model, or in a type it does not see (an
 * iPhone's HEIC), as a JPEG. One this browser cannot read goes as it is. */
async function fit(file: File): Promise<{ blob: Blob; name: string }> {
  const as = { blob: file, name: file.name };
  if (!file.type.startsWith("image/") || file.type === "image/svg+xml") return as;
  if (SEEN.includes(file.type) && file.size <= HEAVY) return as;
  try {
    const bmp = await createImageBitmap(file);
    const k = Math.min(1, SIDE / Math.max(bmp.width, bmp.height));
    const c = document.createElement("canvas");
    c.width = Math.round(bmp.width * k);
    c.height = Math.round(bmp.height * k);
    const g = c.getContext("2d");
    if (!g) return as;
    // A JPEG has no transparency.
    g.fillStyle = "#ffffff";
    g.fillRect(0, 0, c.width, c.height);
    g.drawImage(bmp, 0, 0, c.width, c.height);
    bmp.close();
    const blob = await new Promise<Blob | null>((ok) => c.toBlob(ok, "image/jpeg", 0.88));
    return blob ? { blob, name: `${file.name.replace(/\.[^.]*$/, "") || "foto"}.jpg` } : as;
  } catch {
    return as;
  }
}

const dataUrl = (b: Blob) =>
  new Promise<string | undefined>((ok) => {
    const r = new FileReader();
    r.onload = () => ok(String(r.result));
    r.onerror = () => ok(undefined);
    r.readAsDataURL(b);
  });

/** The files of the message being written in `channel`: each goes up as it is chosen. */
export function useAttached(channel: string) {
  const t = useT().web.files;
  const [files, setFiles] = useState<Attached[]>([]);
  const going = useRef(new Map<number, AbortController>());
  const next = useRef(0);
  useEffect(() => {
    const all = going.current;
    return () => all.forEach((c) => c.abort());
  }, []);

  const set = (id: number, more: Partial<Attached>) =>
    setFiles((fs) => fs.map((f) => (f.id === id ? { ...f, ...more } : f)));

  function go(id: number, file: File) {
    const c = new AbortController();
    going.current.set(id, c);
    void one(id, file, c.signal);
  }

  const one = async (id: number, file: File, signal: AbortSignal) => {
    try {
      const { blob, name } = await fit(file);
      signal.throwIfAborted();
      if (blob.size > MAX_FILE) return set(id, { error: fill(t.tooBig, { n: String(MAX_FILE >> 20) }) });
      if (SEEN.includes(blob.type)) set(id, { preview: await dataUrl(blob) });
      set(id, { name: await upload(channel, blob, name, (part) => set(id, { part }), signal), part: 1 });
    } catch (e) {
      const retry = () => {
        set(id, { error: undefined, retry: undefined, part: 0 });
        go(id, file);
      };
      if (!signal.aborted) set(id, { error: e instanceof Error ? e.message : String(e), retry });
    } finally {
      going.current.delete(id);
    }
  };

  const add = (list: Iterable<File>) => {
    const all = [...list];
    const room = Math.max(0, MAX_FILES - files.length);
    if (all.length > room) toast({ kind: "error", title: fill(t.tooMany, { n: String(MAX_FILES) }) });
    const fresh = all.slice(0, room).map((file) => ({ id: next.current++, file }));
    setFiles((fs) => [...fs, ...fresh.map(({ id, file }) => ({ id, label: file.name, part: 0 }))]);
    for (const { id, file } of fresh) go(id, file);
  };

  const remove = (id: number) => {
    going.current.get(id)?.abort();
    setFiles((fs) => fs.filter((f) => f.id !== id));
  };

  return { files, setFiles, add, remove };
}

/** The files of the message being written, over the box. */
export function AttachedRow({ files, onRemove }: { files: Attached[]; onRemove: (id: number) => void }) {
  const words = useT();
  const t = words.web.files;
  if (!files.length) return null;
  return (
    <ul className="mb-2 flex gap-2 overflow-x-auto pt-1.5 pr-1.5 [scrollbar-width:none]">
      {files.map((f) => (
        <li
          key={f.id}
          className={cn(
            "relative flex h-14 shrink-0 items-center gap-2 rounded-xl border bg-soft text-xs",
            f.preview ? "pr-5" : "pr-5 pl-3",
            f.error ? "max-w-72 border-seal" : "max-w-52",
          )}
        >
          {f.preview ? (
            <img src={f.preview} alt="" className="h-full w-14 rounded-l-[11px] object-cover" />
          ) : (
            <FileIcon className="size-5 shrink-0 text-muted-foreground" strokeWidth={1.7} aria-hidden="true" />
          )}
          <span className="min-w-0">
            <span className="block truncate font-medium">{f.label}</span>
            <span
              role={f.error ? "alert" : "status"}
              title={f.error}
              className={cn("block truncate", f.error ? "text-seal" : "text-muted-foreground")}
            >
              {f.error ?? (f.name === undefined ? fill(t.going, { n: String(Math.round(f.part * 100)) }) : t.ready)}
            </span>
          </span>
          {f.retry && (
            <button
              type="button"
              aria-label={`${words.closed.retry}: ${f.label}`}
              onClick={f.retry}
              className={cn("shrink-0 rounded-lg border bg-card px-2 py-1.5 font-medium", press)}
            >
              {words.closed.retry}
            </button>
          )}
          <button
            type="button"
            aria-label={fill(t.remove, { name: f.label })}
            onClick={() => onRemove(f.id)}
            className={cn(
              "absolute -top-1.5 -right-1.5 grid size-6 place-items-center rounded-full bg-primary text-primary-foreground transition-transform hover:scale-110",
              focus,
            )}
          >
            <X className="size-3.5" strokeWidth={2.4} />
          </button>
        </li>
      ))}
    </ul>
  );
}

function Sent({ channel, name }: { channel: string; name: string }) {
  const { data } = useSWR(IMAGE.test(name) ? ["image", channel, name] : null, () => imageOf(channel, name), {
    revalidateIfStale: false,
    revalidateOnFocus: false,
    revalidateOnReconnect: false,
    shouldRetryOnError: false,
  });
  // Its height is fixed, so the chat does not jump when it comes.
  if (data)
    return (
      <img
        src={`data:${data.mime};base64,${data.data}`}
        alt={name}
        className="h-44 max-w-full rounded-2xl border bg-soft object-contain"
      />
    );
  return (
    <span className="flex max-w-full items-center gap-2 rounded-2xl border bg-soft px-3 py-2.5 text-sm">
      <FileIcon className="size-4 shrink-0 text-muted-foreground" strokeWidth={1.7} aria-hidden="true" />
      <span className="truncate">{name}</span>
    </span>
  );
}

/** The files a sent message carries: an image drawn, any other by its name. */
export function SentFiles({ channel, names }: { channel: string; names: string[] }) {
  if (!names.length) return null;
  return (
    <div className="mb-1.5 flex max-w-[90%] flex-wrap justify-end gap-1.5">
      {names.map((n) => (
        <Sent key={n} channel={channel} name={n} />
      ))}
    </div>
  );
}
