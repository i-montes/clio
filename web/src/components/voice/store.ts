import type { Weights } from "../../vendor/cohere-nano/cohere.js";

// The model's files on this device's own disk (the browser's private folder for this page), each
// under its SHA-256. They come from Clio a piece at a time, a download that was cut goes on where
// it was, and none is used without checking it whole. Only a worker can write there this way.

export type ModelFile = { name: string; size: number; sha256: string };

/** Why it could not: the page says each in the person's language. `cut` and `clio`: the network
 * and Clio's machine, when it is she who writes. */
export type VoiceFail = "net" | "full" | "damaged" | "nogpu" | "gpu" | "cut" | "clio";

export class Failed extends Error {
  why: VoiceFail;
  constructor(why: VoiceFail, said: string) {
    super(said);
    this.why = why;
  }
}

/** A file open for this worker alone (TypeScript's page types do not have it). */
type Handle = {
  getSize(): number;
  read(into: Uint8Array, o: { at: number }): number;
  write(from: Uint8Array, o: { at: number }): number;
  truncate(size: number): void;
  flush(): void;
  close(): void;
};
type Opens = { createSyncAccessHandle(): Promise<Handle> };

const FOLDER = "voice";
const folder = async () => (await navigator.storage.getDirectory()).getDirectoryHandle(FOLDER, { create: true });

/** How much of the model this device has: the page asks before it says what it will download. */
export async function kept(files: ModelFile[]): Promise<number> {
  const dir = await folder();
  const sizes = files.map(async (f) => {
    const h = await dir.getFileHandle(f.sha256).catch(() => undefined);
    return h ? (await h.getFile()).size : 0;
  });
  return (await Promise.all(sizes)).reduce((a, b) => a + b, 0);
}

const wait = (ms: number) => new Promise((r) => setTimeout(r, ms));

/** A network that sends nothing for this long is taken for cut. */
const STILL = 20_000;

/** A piece of a file from Clio, or what came of it before a cut (not `ask`: on a slow network it
 * takes long, and what arrived is kept). A network that comes and goes gets a minute. */
async function piece(f: ModelFile, at: number, csrf: string | null): Promise<Uint8Array<ArrayBuffer>> {
  for (let n = 1; ; n++) {
    const got: Uint8Array<ArrayBuffer>[] = [];
    const cut = new AbortController();
    let still = setTimeout(() => cut.abort(), STILL);
    try {
      const r = await fetch(`/api/voice/file?name=${encodeURIComponent(f.name)}&at=${at}`, {
        headers: csrf ? { "X-Clio-Web": csrf } : {},
        signal: cut.signal,
      });
      // Refused (the session ended, say): asking again gets the same.
      if (!r.ok) throw r.status < 500 ? new Failed("net", `HTTP ${r.status}`) : new Error(`HTTP ${r.status}`);
      const body = r.body?.getReader();
      for (let c = await body?.read(); c?.value; c = await body?.read()) {
        got.push(c.value);
        clearTimeout(still);
        still = setTimeout(() => cut.abort(), STILL);
      }
      return joined(got);
    } catch (e) {
      if (e instanceof Failed) throw e;
      if (got.length) return joined(got);
      if (n === 6) throw new Failed("net", e instanceof Error ? e.message : String(e));
      await wait(1000 * 2 ** n);
    } finally {
      clearTimeout(still);
    }
  }
}

function joined(parts: Uint8Array[]) {
  const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
  let at = 0;
  for (const p of parts) {
    out.set(p, at);
    at += p.length;
  }
  return out;
}

export class Store {
  private open: { file: ModelFile; h: Handle }[] = [];

  static async open(files: ModelFile[]): Promise<Store> {
    const s = new Store();
    const dir = await folder();
    // Another version's files.
    for await (const name of dir.keys()) if (!files.some((f) => f.sha256 === name)) await dir.removeEntry(name);
    try {
      for (const file of files) {
        const h = await dir.getFileHandle(file.sha256, { create: true });
        s.open.push({ file, h: await (h as unknown as Opens).createSyncAccessHandle() });
      }
    } catch (e) {
      s.close();
      throw e;
    }
    return s;
  }

  /** Brings what is missing, telling how much there is, and checks every file. */
  async fill(csrf: string | null, on: (got: number) => void) {
    const sizes = this.open.map(({ file, h }) => Math.min(h.getSize(), file.size));
    let got = sizes.reduce((a, b) => a + b, 0);
    for (const { file, h } of this.open) {
      for (let at = h.getSize(); at < file.size; ) {
        const b = await piece(file, at, csrf);
        if (!b.length) throw new Failed("net", `${file.name} is short`);
        let n: number;
        try {
          n = h.write(b, { at });
          h.flush();
        } catch (e) {
          throw this.full(e instanceof Error ? e.message : String(e));
        }
        if (n < b.length) throw this.full(`${file.name}: ${n} of ${b.length}`);
        at += n;
        on((got += n));
      }
      const hash = new Uint8Array(await crypto.subtle.digest("SHA-256", this.read(h, 0, h.getSize())));
      if (Array.from(hash, (x) => x.toString(16).padStart(2, "0")).join("") !== file.sha256) {
        h.truncate(0);
        throw new Failed("damaged", file.name);
      }
    }
  }

  /** No room: what came down goes too, so that the device is not left full. */
  private full(said: string) {
    for (const { h } of this.open) h.truncate(0);
    return new Failed("full", said);
  }

  private read(h: Handle, at: number, size: number) {
    const out = new Uint8Array(size);
    h.read(out, { at });
    return out;
  }

  json(name: string): unknown {
    const f = this.open.find((o) => o.file.name === name);
    return f && JSON.parse(new TextDecoder().decode(this.read(f.h, 0, f.file.size)));
  }

  /** The `weights-*` files as one, read from disk as the engine asks: a phone cannot hold them
   * in memory and on its GPU at once. */
  weights(): Weights {
    const parts = this.open.filter((o) => o.file.name.startsWith("weights-"));
    const slice = (from: number, to: number) => {
      const out = new Uint8Array(to - from);
      let start = 0;
      for (const { file, h } of parts) {
        const [a, b] = [Math.max(from, start), Math.min(to, start + file.size)];
        if (a < b) h.read(out.subarray(a - from, b - from), { at: a - start });
        start += file.size;
      }
      return out;
    };
    return { slice, subarray: slice };
  }

  close() {
    for (const { h } of this.open) h.close();
    this.open = [];
  }
}
