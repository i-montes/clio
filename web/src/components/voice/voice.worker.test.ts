import assert from "node:assert/strict";
import { registerHooks } from "node:module";
import { test } from "node:test";

import type { VoiceIn, VoiceOut } from "./voice.worker.ts";

// The worker as it is, with the device and the engine stood in for. As the GPU's buffers, this
// engine takes one sound at a time: a second one meanwhile is the browser's own error.
const js = (code: string) => `data:text/javascript,${encodeURIComponent(code)}`;
const STANDS: Record<string, string> = {
  "../../lib/voice": new URL("../../lib/voice.ts", import.meta.url).href,
  "../../vendor/cohere-nano/mel.js": js("export const logMel = (x) => x;"),
  "../../vendor/cohere-nano/tokenizer.js": js("export class Tokenizer { decode = (ids) => `${ids[0]} samples`; }"),
  "../../vendor/cohere-nano/cohere.js": js(`
    let mapped = false;
    export class Cohere {
      static fromBytes = async () => new Cohere();
      prompt = () => [];
      encode = async (x) => void (this.n = x.length);
      async decode() {
        if (mapped) throw new Error("Buffer already has an outstanding map pending.");
        mapped = true;
        await new Promise((r) => setTimeout(r, 60));
        mapped = false;
        return { ids: [this.n] };
      }
    }`),
  "./store": js(`
    export class Failed extends Error {}
    export class Store {
      static open = async () => new Store();
      fill = async () => {};
      json = () => ({});
      weights = () => ({});
      close() {}
    }`),
};
registerHooks({
  resolve: (name, from, next) =>
    STANDS[name] && from.parentURL?.includes("voice.worker")
      ? { url: STANDS[name], shortCircuit: true, format: name === "../../lib/voice" ? "module-typescript" : "module" }
      : next(name, from),
});

test("what is said while the model loads waits for it, and is written whole", async () => {
  const said: VoiceOut[] = [];
  let over = () => {};
  const end = new Promise<void>((r) => (over = r));
  const worker = Object.assign(globalThis as unknown as { onmessage: (e: { data: VoiceIn }) => void }, {
    self: globalThis,
    postMessage: (m: VoiceOut) => {
      said.push(m);
      if (m.type === "done" || m.type === "failed") over();
    },
  });
  const device = { lost: new Promise(() => {}) };
  const adapter = { requestDevice: async () => device, info: { vendor: "", architecture: "" } };
  Object.defineProperty(navigator, "gpu", { value: { requestAdapter: async () => adapter } });
  await import("./voice.worker.ts");
  const tell = (data: VoiceIn) => worker.onmessage({ data });

  // The page reloaded, the model kept: the person presses and speaks at once.
  tell({ type: "load", files: [], csrf: null });
  tell({ type: "start", lang: "es", rate: 16_000 });
  const voice = Float32Array.from({ length: 1_600 }, (_, i) => 0.2 * Math.sin(i / 6));
  for (let i = 0; i < 20; i++) {
    tell({ type: "sound", x: voice.slice(), at: Date.now() });
    await new Promise((r) => setTimeout(r, 5));
  }
  tell({ type: "stop" });
  await end;

  assert.deepEqual(said.filter((m) => m.type === "failed"), []);
  const firm = said.filter((m) => m.type === "firm").map((m) => parseInt(m.text));
  assert.equal(firm.length, 1);
  assert.ok((firm[0] ?? 0) >= 30_000, `the two seconds said, whole: ${firm[0]}`);
  assert.ok(said.findIndex((m) => m.type === "ready") < said.findIndex((m) => m.type === "firm"));
});
