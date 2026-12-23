import assert from "node:assert/strict";
import { test } from "node:test";

import { waits } from "./tasks.ts";

test("a ready task waits unless an approval already stands for it", () => {
  const t = { aside: false, state: "listo_para_ti" as const, pending: [] as string[] };
  assert.equal(waits(t, ["a"]), true);
  // Its approval was answered or expired: the task is what is left to tell the person.
  assert.equal(waits({ ...t, pending: ["gone"] }, ["a"]), true);
  // The approval joined this task and still waits: the item is counted, not the task too.
  assert.equal(waits({ ...t, pending: ["a", "gone"] }, ["a"]), false);
  // One made only for an approval is never one more.
  assert.equal(waits({ ...t, aside: true }, []), false);
  assert.equal(waits({ ...t, state: "trabajando" }, []), false);
});
