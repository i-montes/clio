import assert from "node:assert/strict";
import { test } from "node:test";

import { after, clock, Phrases, RATE, Resampler } from "./voice.ts";

const tone = (seconds: number, hz: number, rate: number, loud = 0.2) =>
  Float32Array.from({ length: Math.round(seconds * rate) }, (_, i) => loud * Math.sin((2 * Math.PI * hz * i) / rate));
const rms = (x: Float32Array) => Math.sqrt(x.reduce((s, v) => s + v * v, 0) / x.length);
const join = (...parts: Float32Array[]) => Float32Array.from(parts.flatMap((p) => [...p]));
/** `x` as the microphone hands it over. */
const pieces = (x: Float32Array, n: number) =>
  Array.from({ length: Math.ceil(x.length / n) }, (_, i) => x.subarray(i * n, (i + 1) * n));

test("every rate of a microphone comes to 16 kHz: the same sound, in its place, without what does not fit", () => {
  for (const rate of [48_000, 44_100, 24_000, 16_000, 8_000]) {
    const r = new Resampler(rate);
    const out = join(...pieces(tone(1, 440, rate), 1024).map((p) => r.push(p)));
    assert.ok(Math.abs(out.length - RATE) < 60, `${rate}: ${out.length}`);
    const want = tone(1, 440, RATE);
    // Away from the ends, sample for sample.
    const off = out.slice(500, 15_000).map((v, i) => v - (want[i + 500] ?? 0));
    assert.ok(rms(off) < 0.002, `${rate}: ${rms(off)}`);
  }
  const r = new Resampler(48_000);
  assert.ok(rms(r.push(tone(1, 12_000, 48_000)).slice(500)) < 0.002, "a tone over 8 kHz would come back as another");
});

const noise = (seconds: number, loud = 0.001) =>
  Float32Array.from({ length: seconds * RATE }, (_, i) => loud * (((i * 7919) % 200) / 100 - 1));

test("a phrase ends at a pause, whole, and what is still being said stays open", () => {
  const p = new Phrases();
  const said = join(noise(1), tone(2, 300, RATE), noise(0.3), tone(1, 300, RATE), noise(1.5), tone(1, 300, RATE));
  const ended = pieces(said, 341).flatMap((x) => p.push(x));
  assert.equal(ended.length, 1, "the short gap does not cut");
  const secs = (ended[0]?.length ?? 0) / RATE;
  assert.ok(secs > 3.3 && secs < 4.1, `${secs}`);
  const open = (p.open()?.length ?? 0) / RATE;
  assert.ok(open >= 1 && open < 1.5, `${open}`);
  assert.ok((p.finish()?.length ?? 0) / RATE >= 1);
  assert.equal(p.open(), undefined);
});

test("silence, a room's noise and a click are not phrases", () => {
  for (const x of [new Float32Array(5 * RATE), noise(5, 0.003), join(noise(2), tone(0.05, 900, RATE), noise(2))]) {
    const p = new Phrases();
    assert.deepEqual(pieces(x, 341).flatMap((x) => p.push(x)), []);
    assert.equal(p.finish(), undefined);
  }
});

test("a phrase with no pause is cut before the model's limit, and no sound of it is lost", () => {
  const p = new Phrases();
  const x = tone(60, 300, RATE);
  const ended = pieces(x, 341).flatMap((x) => p.push(x));
  assert.ok(ended.length >= 2);
  assert.ok(ended.every((e) => e.length <= 25 * RATE));
  const last = p.finish();
  assert.ok(last);
  assert.equal([...ended, last].reduce((n, e) => n + e.length, 0), x.length);
});

test("the text goes after what the box has", () => {
  assert.equal(after("", "Hola"), "Hola");
  assert.equal(after("Hola.", "Sí"), " Sí");
  assert.equal(after("Hola.\n", "Sí"), "Sí");
  assert.equal(clock(65), "1:05");
});
