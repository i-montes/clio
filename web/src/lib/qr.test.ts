import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

import { encode, MAX_BYTES, svgPath } from "./qr.ts";

// Matrices made by node-qrcode 1.5.4 (byte mode, level M): every version from 1 to 10, text that
// is not ASCII, and each of the eight masks forced on one address.
const fixtures = JSON.parse(readFileSync(new URL("./qr.fixtures.json", import.meta.url), "utf8")) as {
  cases: { text: string; mask: number | null; version: number; chosen: number; rows: string[] }[];
};

const rows = (m: boolean[][]) => m.map((r) => r.map((d) => (d ? "1" : "0")).join(""));

test("each code is module for module the reference's, its version and its mask too", () => {
  assert.ok(fixtures.cases.length >= 20);
  for (const c of fixtures.cases) {
    const q = encode(c.text, c.mask ?? undefined);
    assert.ok(q, c.text);
    const what = `${c.text.slice(0, 20)} (mask ${String(c.mask)})`;
    assert.equal(q.version, c.version, what);
    assert.equal(q.mask, c.chosen, what);
    assert.deepEqual(rows(q.modules), c.rows, what);
  }
});

test("the version is the smallest that holds the text, and past version 10 there is none", () => {
  assert.equal(encode("x".repeat(14))?.version, 1);
  assert.equal(encode("x".repeat(15))?.version, 2);
  assert.equal(encode("x".repeat(MAX_BYTES))?.version, 10);
  assert.equal(encode("x".repeat(MAX_BYTES + 1)), null);
  // Bytes are counted as UTF-8.
  assert.equal(encode("ñ".repeat(107)), null);
});

test("the SVG path draws each dark module once, inside its quiet zone", () => {
  const q = encode("https://vps.tail1234.ts.net:8443");
  assert.ok(q);
  const d = svgPath(q.modules);
  const dark = q.modules.flat().filter(Boolean).length;
  assert.equal(d.match(/M/g)?.length, dark);
  assert.match(d, /^M4 4h1v1h-1z/, "the finder's corner, after 4 modules of quiet zone");
});
