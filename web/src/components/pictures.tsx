import { Download, X } from "lucide-react";
import { useEffect, useRef, useState } from "react";

import { fill, useT } from "../i18n";
import { imageAt } from "../lib/image";
import { canSend, download, nameOf } from "../lib/save";
import { cn } from "../lib/utils";
import { focus } from "./design";
import { toast } from "./ui/toast";

type Picture = { id: string; title: string };

/** The images Clio shows with her answer (S-101), under it: each opens whole. */
export function Pictures({ all }: { all: Picture[] }) {
  const t = useT().web.pictures;
  const [open, setOpen] = useState<Picture | null>(null);
  return (
    <div className="mt-2.5 mb-1 flex flex-wrap gap-2">
      {all.map((p) => (
        <button key={p.id} type="button" aria-label={fill(t.open, { name: p.title })} onClick={() => setOpen(p)} className={cn("max-w-full rounded-2xl", focus)}>
          <img src={imageAt(p.id)} alt={p.title} className="max-h-80 min-h-12 max-w-full rounded-2xl border bg-soft" />
        </button>
      ))}
      {open && <Viewer p={open} onClose={() => setOpen(null)} />}
    </div>
  );
}

/** One image, whole; a tap shows it at its own size, to go over it with the finger. */
function Viewer({ p, onClose }: { p: Picture; onClose: () => void }) {
  const words = useT();
  const t = words.web.pictures;
  const ref = useRef<HTMLDialogElement>(null);
  const [near, setNear] = useState(false);
  const [file, setFile] = useState<File | null>(null);
  useEffect(() => ref.current?.showModal(), []);
  // Ready before it is asked for: a phone opens its sheet only in the tap itself.
  useEffect(() => {
    let on = true;
    fetch(imageAt(p.id))
      .then(async (r) => {
        const b = await r.blob();
        if (on && r.ok) setFile(new File([b], `${nameOf(p.title)}.${b.type.slice(6).replace("jpeg", "jpg")}`, { type: b.type }));
      })
      .catch(() => {});
    return () => {
      on = false;
    };
  }, [p]);
  const save = () => {
    if (!file) return;
    // On a phone «save to Photos» is in its own sheet.
    if (!matchMedia("(pointer: coarse)").matches || !canSend(file)) return download(file);
    navigator.share({ files: [file] }).catch((e: unknown) => {
      // Closed by the person: nothing failed.
      if (!(e instanceof DOMException && e.name === "AbortError")) toast({ kind: "error", title: t.failed });
    });
  };
  const tool = cn("grid size-11 place-items-center rounded-full bg-white/10 hover:bg-white/20 disabled:opacity-40", focus);
  return (
    <dialog ref={ref} onClose={onClose} aria-label={p.title} className="m-0 h-dvh max-h-none w-screen max-w-none bg-black p-0 text-white">
      <div className="flex h-full flex-col pt-[env(safe-area-inset-top)] pb-[env(safe-area-inset-bottom)]">
        <div className="flex justify-between p-3">
          <button type="button" aria-label={words.settings.close} title={words.settings.close} onClick={() => ref.current?.close()} className={tool}>
            <X className="size-5" />
          </button>
          <button type="button" aria-label={t.save} title={t.save} disabled={!file} onClick={save} className={tool}>
            <Download className="size-5" />
          </button>
        </div>
        <button type="button" aria-label={near ? t.whole : t.near} aria-pressed={near} onClick={() => setNear(!near)} className={cn("min-h-0 flex-1 overflow-auto", focus)}>
          <img src={imageAt(p.id)} alt={p.title} className={near ? "m-auto max-w-none" : "size-full object-contain"} />
        </button>
        <p className="px-4 py-3 text-center text-sm break-words">{p.title}</p>
      </div>
    </dialog>
  );
}
