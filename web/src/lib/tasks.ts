import type { Task } from "../api/schemas";

/**
 * Whether a task is one more thing that waits for the person, by the server's own rule for the
 * menu's number (`waiting` in `cli/web/api.rs`): ready, not made only for an approval (`aside`),
 * and with none of its items among the ones that wait, since each of those already stands for it.
 */
export const waits = (t: Pick<Task, "aside" | "state" | "pending">, items: string[]) =>
  t.state === "listo_para_ti" && !t.aside && !t.pending.some((id) => items.includes(id));
