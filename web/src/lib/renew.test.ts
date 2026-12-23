import assert from "node:assert/strict";
import { registerHooks } from "node:module";
import { test } from "node:test";

registerHooks({ resolve: (name, from, next) => next(name === "./ask" ? "./ask.ts" : name, from) });

test("a page of before an update loads itself again once; with Clio away, when she is back", async (t) => {
  const kept = new Map<string, string>();
  let loads = 0;
  Object.assign(globalThis, {
    location: { reload: () => loads++ },
    sessionStorage: {
      getItem: (k: string) => kept.get(k) ?? null,
      setItem: (k: string, v: string) => void kept.set(k, v),
      removeItem: (k: string) => void kept.delete(k),
    },
  });
  const { outdated } = await import("./renew.ts");
  const settle = () => new Promise((ok) => setTimeout(ok, 20));

  const answer = t.mock.method(globalThis, "fetch", async () => Promise.reject(new Error("cut")));
  outdated();
  await settle();
  assert.equal(loads, 0);

  answer.mock.mockImplementation(async () => new Response("{}"));
  // Every read of the page finds it at once.
  outdated();
  outdated();
  await settle();
  outdated();
  await settle();
  assert.equal(loads, 1);
});
