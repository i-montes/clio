import assert from "node:assert/strict";
import { test } from "node:test";

import { told } from "./away.ts";

test("a run without the person is its time and Clio's words, without its codes", () => {
  const es = [
    "Clio no sigue sola: tú lo apagaste (clio away on)",
    "trabajando ahora en la corrida 20261223-ab (wake w1) desde las 10:00",
    "09:12 · resume · corrida 20261223-cd · done · 3 turno(s) · 2 min 10 s",
    "  El borrador quedó listo · corrida x · ya.",
    "02:30 · wake w2 · corrida 20261223-ef · its model failed: 429 · 1 turno(s) · 4 s",
    "",
    "avisos:",
    "  09:14 Clio went on by herself (resume): El borrador quedó listo",
  ];
  assert.deepEqual(told(es, "Sin mensaje."), [
    "Clio no sigue sola: tú lo apagaste",
    "trabajando ahora desde las 10:00",
    "09:12 El borrador quedó listo · corrida x · ya.",
    "02:30 Sin mensaje.",
  ]);
  const en = ["09:12 · news · run 20261223-cd · done · 1 turn(s) · 9 s", "  All is well."];
  assert.deepEqual(told(en, "No message."), ["09:12 All is well."]);
  assert.deepEqual(told(["Clio has not gone on by herself yet"], ""), ["Clio has not gone on by herself yet"]);
});
