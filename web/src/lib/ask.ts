/** How often a request looks at whether it has waited enough. */
const TURN = 15_000;

/** The page's writes on their way. */
let writing = 0;

/**
 * A request and its whole answer, or `null` when Clio gave none: a cut, too long a wait, or
 * `tailscale serve` saying `clio web` is not there (502 to 504, which Clio never answers).
 *
 * A read is cut at 15 s without an answer. A write may really take long (a key tried against the
 * model, the vault opened, a file sent): 2 minutes. `clio web` answers one request at a time, so
 * a read behind one of the page's writes waits up to 45 s; and one being answered, 2 minutes more.
 */
export async function ask(path: string, init: RequestInit, read: boolean) {
  const cut = new AbortController();
  let res: Response | undefined;
  let left = read ? 3 : 8;
  const clock = setInterval(() => {
    left--;
    if (!left || (read && !res && !writing)) cut.abort();
  }, TURN);
  if (!read) writing++;
  try {
    res = await fetch(path, { ...init, credentials: "same-origin", cache: "no-store", signal: cut.signal });
    left = 8;
    const text = await res.text();
    return res.status >= 502 && res.status <= 504 ? null : { res, text };
  } catch {
    return null;
  } finally {
    clearInterval(clock);
    if (!read) writing--;
  }
}
