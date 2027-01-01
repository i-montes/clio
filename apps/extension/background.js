// The browser's side of Clio (S-102). It asks the page of the person's own Clio for something to do
// (`/api/browser/next`, a request that waits), does it in a tab and gives back what came of it. Nothing
// listens on the person's machine, and only the Clio they connected from the popup is ever asked.
//
// What decides whether an act needs the person's yes is Clio's tool host, which looks first (`look`).
// What is refused here is refused whatever Clio asks: a page that is not http(s), Clio's own page
// (where the person approves), a field only they fill, a tab of theirs closed, a click that would land
// elsewhere, and an act on something that is no longer what was looked at.

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const MAX = 24000;
const MAX_AFTER = 12000;
/** What the page takes in one request, with room for the rest of the answer. */
const MAX_IMAGE = 900_000;

// ------------------------------------------------------------------ state
/** `{ origin, token, id }`: the Clio this browser is connected to. */
let clio = null;
let paused = false;
let reached = false;
/** Clio's own addresses, as she says them: never read nor used. */
let hers = [];
/** The tabs Clio opened (she closes no other), and how many times she acted on each tab. */
let mine = new Set();
let acts = {};
let focusedAt = Date.now();

const ready = (async () => {
  const kept = await chrome.storage.local.get(['clio', 'paused']);
  clio = kept.clio || null;
  paused = !!kept.paused;
  const now = await chrome.storage.session.get(['mine', 'acts', 'hers']);
  mine = new Set(now.mine);
  acts = now.acts || {};
  hers = now.hers || [];
  badge();
})();

const keep = () => chrome.storage.session.set({ mine: [...mine], acts, hers });

function badge() {
  const off = !clio || paused;
  chrome.action.setBadgeBackgroundColor({ color: off ? '#8a9094' : '#b53a24' });
  chrome.action.setBadgeText({ text: !clio ? '' : paused ? 'II' : reached ? '' : '…' });
}

// ------------------------------------------------------------------ Clio
function call(path, body, signal) {
  return fetch(clio.origin + path, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json', 'X-Clio-Browser': clio.token },
    body: JSON.stringify(body),
    credentials: 'omit',
    redirect: 'error',
    cache: 'no-store',
    signal,
  });
}

let running = false;
async function run() {
  if (running) return;
  running = true;
  // A worker with nothing to do is stopped at 30 s, and a request that waits does not count.
  const awake = setInterval(() => chrome.runtime.getPlatformInfo(), 20_000);
  let wait = 1000;
  try {
    await ready;
    while (clio) {
      const to = clio;
      try {
        const r = await call('/api/browser/next', {
          version: chrome.runtime.getManifest().version,
          paused,
          focused_ms: Date.now() - focusedAt,
        }, AbortSignal.timeout(40_000));
        if (to !== clio) continue;
        if (r.status === 401) {
          // The person took this browser off, on Clio's page.
          await forget();
          break;
        }
        if (!r.ok) throw new Error(String(r.status));
        const job = await r.json();
        if (!reached) { reached = true; badge(); }
        wait = 1000;
        if (Array.isArray(job.hers)) hers = job.hers;
        if (!job.n) continue;
        await call('/api/browser/done', { n: job.n, ...(await answer(job)) }, AbortSignal.timeout(40_000));
      } catch {
        if (reached) { reached = false; badge(); }
        await sleep(wait);
        wait = Math.min(wait * 2, 30_000);
      }
    }
  } finally {
    clearInterval(awake);
    running = false;
  }
}

async function answer({ op, args }) {
  if (paused) return { ok: false, text: 'the person paused you in this browser: they resume it from the extension\'s icon' };
  try {
    const f = Object.hasOwn(ops, op) ? ops[op] : null;
    if (!f) throw new Error(`this version of the extension does not know «${op}»: the person downloads the new one from Connections`);
    const out = await f(args || {});
    return { ok: true, ...(typeof out === 'string' ? { text: out } : out) };
  } catch (e) {
    return { ok: false, text: String(e?.message || e) };
  } finally {
    keep();
  }
}

async function forget() {
  clio = null;
  reached = false;
  await chrome.storage.local.remove('clio');
  for (const id of attached.keys()) detach(id);
  badge();
}

// Runs in the page of the tab the person connects from, as that page: its session makes the key.
async function askForKey() {
  let csrf = '';
  try { csrf = JSON.parse(localStorage.getItem('clio-session')).state.csrf || ''; } catch { /* no session */ }
  const { brands = [], platform = '' } = navigator.userAgentData || {};
  const brand = brands.map((b) => b.brand).filter((b) => !/not.?a.?brand|^chromium$/i.test(b.replace(/[^a-z .?]/gi, '')))[0] || 'Chromium';
  const r = await fetch('/api/browser/connect', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json', 'X-Clio-Web': csrf },
    body: JSON.stringify({ name: platform ? `${brand} · ${platform}` : brand }),
  });
  if (r.status === 401) return { why: 'signIn' };
  const v = await r.json().catch(() => null);
  return r.ok && /^[0-9a-f]{64}$/.test(v?.token) && /^[0-9a-f]{6}$/.test(v?.id) ? { token: v.token, id: v.id } : { why: 'notClio' };
}

/** The addresses a Clio's page has: this machine's, or the person's tailnet. */
const mayBeClio = (url) => {
  try {
    const u = new URL(url);
    return (u.protocol === 'http:' && u.hostname === '127.0.0.1') || (u.protocol === 'https:' && u.hostname.endsWith('.ts.net')) ? u.origin : null;
  } catch { return null; }
};

const asks = {
  async state() {
    const [tab] = await chrome.tabs.query({ active: true, currentWindow: true });
    return { clio: clio?.origin || null, reached, paused, here: mayBeClio(tab?.url) };
  },
  async connect({ origin }) {
    const [tab] = await chrome.tabs.query({ active: true, currentWindow: true });
    // The address the popup showed is the one that is connected.
    if (!origin || mayBeClio(tab?.url) !== origin) return { why: 'notClio' };
    const [r] = await chrome.scripting.executeScript({ target: { tabId: tab.id }, func: askForKey }).catch(() => []);
    if (!r?.result?.token) return { why: r?.result?.why || 'notClio' };
    clio = { origin, token: r.result.token, id: r.result.id };
    hers = [origin];
    paused = false;
    await chrome.storage.local.set({ clio, paused });
    run();
    return {};
  },
  async pause({ on }) {
    paused = !!on;
    await chrome.storage.local.set({ paused });
    if (paused) for (const id of attached.keys()) detach(id);
    badge();
    return {};
  },
  async disconnect() {
    const gone = clio && call('/api/browser/leave', {}, AbortSignal.timeout(5000)).catch(() => {});
    await forget();
    await gone;
    return {};
  },
};

chrome.runtime.onMessage.addListener((m, from, reply) => {
  // The popup asks all of it; a page's mark only pauses.
  const popup = from.url === chrome.runtime.getURL('popup.html');
  const f = Object.hasOwn(asks, m?.do) && (popup || (m.do === 'pause' && m.on === true)) && asks[m.do];
  if (!f) return false;
  ready.then(() => f(m)).then(reply, () => reply({ why: 'notClio' }));
  return true;
});

chrome.runtime.onStartup.addListener(run);
chrome.runtime.onInstalled.addListener(run);
chrome.alarms.create('run', { periodInMinutes: 0.5 });
chrome.alarms.onAlarm.addListener(run);
chrome.windows.onFocusChanged.addListener((w) => { if (w !== chrome.windows.WINDOW_ID_NONE) focusedAt = Date.now(); });
run();

// ------------------------------------------------------------------ tabs
const nameOf = (id) => `${clio?.id}.${id}`;
const isWeb = (url) => /^https?:\/\//i.test(url || '');

/** Whether Clio may be in a page at `url`: a web page that is not hers. */
function open(url) {
  if (!isWeb(url)) return false;
  return ![...hers, clio?.origin].includes(new URL(url).origin);
}

async function tabOf(id) {
  const tab = await chrome.tabs.get(Number(id)).catch(() => null);
  if (!tab) throw new Error('that tab is gone: `tabs` lists the ones there are');
  if (!open(tab.url || tab.pendingUrl)) {
    throw new Error(isWeb(tab.url) ? 'that is Clio\'s own page: only the person uses it' : 'that tab has no web page: open one with `open`');
  }
  const d = attached.get(tab.id)?.dialog;
  if (d) throw new Error(dialogLine(d));
  return tab;
}

async function loaded(id, ms = 20_000) {
  const end = Date.now() + ms;
  await sleep(150);
  while (Date.now() < end) {
    const t = await chrome.tabs.get(id).catch(() => null);
    if (!t || t.status === 'complete' || attached.get(id)?.dialog) return;
    await sleep(100);
  }
}

/** Clio's tabs go together in a group of their own, in the window the person last used. */
async function group(tab) {
  const [g] = await chrome.tabGroups.query({ title: 'Clio', windowId: tab.windowId });
  const groupId = await chrome.tabs.group({ tabIds: [tab.id], ...(g ? { groupId: g.id } : { createProperties: { windowId: tab.windowId } }) });
  await chrome.tabGroups.update(groupId, { title: 'Clio', color: 'orange' });
}

/** The tab an act is on now, the one the person had in front of it, and the pages that opened from it. */
let busy = null;
let front = null;
let opened = [];
/** The tabs born during the act, and how many of them the page said it opens. */
let born = [];
let due = 0;

/** A page that opens because of what Clio did is hers to close, and does not take the person's place. */
function claim() {
  for (; due && born.length; due--) {
    const id = born.shift();
    mine.add(id);
    opened.push(id);
    if (front && front !== busy) chrome.tabs.update(front, { active: true }).catch(() => {});
  }
}
chrome.tabs.onCreated.addListener((t) => { if (busy != null) { born.push(t.id); claim(); } });
chrome.tabs.onRemoved.addListener((id) => { mine.delete(id); delete acts[id]; attached.delete(id); });

// ------------------------------------------------------------------ input, as the keyboard and the mouse
const attached = new Map();

/** «Stop» stops what is being done too, not only what comes after. */
function going() {
  if (paused || !clio) throw new Error('the person stopped you in this browser: what you were doing may be half done');
}

async function cdp(id, method, params = {}) {
  going();
  let st = attached.get(id);
  if (!st) {
    st = { dialog: null, said: '' };
    attached.set(id, st);
    try {
      await chrome.debugger.attach({ tabId: id }, '1.3').catch(async (e) => {
        // Left by a worker that was stopped.
        await chrome.debugger.detach({ tabId: id }).catch(() => { throw e; });
        await chrome.debugger.attach({ tabId: id }, '1.3');
      });
      await chrome.debugger.sendCommand({ tabId: id }, 'Page.enable');
      // A tab that is not in front takes input as if it were, so the person keeps theirs.
      await behind({ tabId: id });
    } catch (e) {
      attached.delete(id);
      if (/chrome-extension:/.test(e.message)) {
        throw new Error('another extension has something open in this page (a password manager, often) and the browser lets nobody else use it meanwhile: ask the person to close it there, or to turn that extension off for this site');
      }
      throw new Error(`the browser does not let this tab be used (${e.message})`);
    }
  }
  // The browser says it is being used while this is on: off two minutes after the last act.
  clearTimeout(st.idle);
  st.idle = setTimeout(() => detach(id), 120_000);
  const done = chrome.debugger.sendCommand({ tabId: id }, method, params);
  // A dialog of the page's stops everything until it is answered: an act that opened one is over.
  if (!method.startsWith('Input.')) return done;
  let bell;
  const dialog = new Promise((r) => { bell = r; });
  st.bell = bell;
  return Promise.race([done, dialog]);
}

/** The page, or another site's frame in it, takes the keyboard without being in front; so do its frames. */
async function behind(at) {
  await chrome.debugger.sendCommand(at, 'Emulation.setFocusEmulationEnabled', { enabled: true });
  await chrome.debugger.sendCommand(at, 'Target.setAutoAttach', { autoAttach: true, waitForDebuggerOnStart: false, flatten: true, filter: [{ type: 'iframe' }] });
}

function detach(id) {
  clearTimeout(attached.get(id)?.idle);
  attached.delete(id);
  chrome.debugger.detach({ tabId: id }).catch(() => {});
}

chrome.debugger.onDetach.addListener(({ tabId }, why) => {
  attached.delete(tabId);
  // «Cancel» on the browser's own notice is the person's stop.
  if (why === 'canceled_by_user') asks.pause({ on: true });
});

chrome.debugger.onEvent.addListener(({ tabId }, method, p) => {
  const st = attached.get(tabId);
  if (!st) return;
  if (method === 'Target.attachedToTarget') behind({ tabId, sessionId: p.sessionId }).catch(() => {});
  if (method === 'Page.javascriptDialogOpening') {
    if (p.type === 'alert') {
      // It only says something.
      st.said += `\nthe page said: "${p.message.slice(0, 500)}"`;
      chrome.debugger.sendCommand({ tabId }, 'Page.handleJavaScriptDialog', { accept: true }).catch(() => {});
      return;
    }
    st.dialog = { n: crypto.randomUUID(), type: p.type, message: p.message.slice(0, 1000) };
    st.bell?.();
  }
  if (method === 'Page.javascriptDialogClosed') st.dialog = null;
  if (method === 'Page.windowOpen' && tabId === busy) { due++; claim(); }
});

const dialogLine = (d) => `the page asks (${d.type}): "${d.message}". Nothing else can be done in this tab until it is answered with \`dialog\``;

const KEYS = {
  Enter: [13, '\r'], Tab: [9], Escape: [27], Space: [32, ' '], Home: [36], End: [35], PageUp: [33], PageDown: [34],
  ArrowUp: [38], ArrowDown: [40], ArrowLeft: [37], ArrowRight: [39],
};

async function key(id, name) {
  const shift = name === 'Shift+Tab';
  const code = shift ? 'Tab' : name;
  const [vk, text] = Object.hasOwn(KEYS, code) ? KEYS[code] : [];
  if (!vk) throw new Error(`«${name}» is not one of the keys: ${Object.keys(KEYS).join(', ')}, Shift+Tab. To write, use fill`);
  const base = { modifiers: shift ? 8 : 0, windowsVirtualKeyCode: vk, code, key: code === 'Space' ? ' ' : code };
  // In one piece: with a gap, what the page opened on the first half would get the second.
  await cdp(id, 'Input.dispatchKeyEvent', { type: text ? 'keyDown' : 'rawKeyDown', ...base, ...(text ? { text, unmodifiedText: text } : {}) });
  if (!attached.get(id)?.dialog) await cdp(id, 'Input.dispatchKeyEvent', { type: 'keyUp', ...base });
}

/** Presses at (x, y), and lets go there only if it was on what `look` aimed at, in frame `frameId`. */
async function click(id, { x, y }, frameId) {
  await cdp(id, 'Input.dispatchMouseEvent', { type: 'mousePressed', x, y, button: 'left', clickCount: 1 });
  if (attached.get(id)?.dialog) return;
  const ok = await ask(id, 'pressed', {}, frameId, 5000).catch(() => false);
  if (attached.get(id)?.dialog) return;
  // Let go away from it, what was pressed is not clicked.
  await cdp(id, 'Input.dispatchMouseEvent', { type: 'mouseReleased', ...(ok === true ? { x, y } : { x: -9, y: -9 }), button: 'left', clickCount: 1 });
  if (!ok) throw new Error('the page put something else under the mouse: it was not clicked. Look again');
}

// ------------------------------------------------------------------ the page
/** `e12`, or `f3.e12` in frame 3 of the page. */
function place(ref) {
  const m = /^(?:f(\d+)\.)?(e\d+)$/.exec(String(ref || '').trim());
  if (!m) throw new Error(`«${ref}» is not a ref: they look like e12 or f3.e7, and \`see\` gives them`);
  return { frameId: m[1] ? +m[1] : 0, ref: m[2] };
}

const late = (ms) => sleep(ms).then(() => { throw new Error('the page did not answer'); });

async function ask(id, op, args, frameId, ms) {
  going();
  return tell(id, op, args, frameId, ms);
}

/** `ask`, also after «Stop»: only to put back what was changed on the page. */
async function tell(id, op, args = {}, frameId = 0, ms = 15_000) {
  const send = () => Promise.race([chrome.tabs.sendMessage(id, { __clio: true, op, args }, { frameId }), late(ms)]);
  const r = await send().catch(async (e) => {
    if (!/Receiving end|message port closed/.test(e.message)) throw e;
    // A new page, or the first time here.
    await chrome.scripting.executeScript({ target: { tabId: id, frameIds: [frameId] }, files: ['content.js'] });
    return send();
  });
  if (!r || r.error) throw new Error(r?.error || 'the page did not answer');
  return r.result;
}

/** Runs `op` in every frame of the tab: their answers, with the frames that gave none left out. */
async function all(id, op, args, to = ask) {
  const at = await chrome.scripting.executeScript({ target: { tabId: id, allFrames: true }, files: ['content.js'] });
  const said = await Promise.all(at.map((f) => to(id, op, args, f.frameId, 2000).catch(() => null)));
  return said.filter(Boolean);
}

/** Where on the page `ref` is, with nothing over it. `nonce`: the name its frame goes by (`hello`). */
async function point(id, { frameId, ref }, nonce) {
  const p = await ask(id, 'resolve', { ref }, frameId);
  if (!frameId) return p;
  return { ...p, in: p, ...(await ask(id, 'where', { nonce, x: p.x, y: p.y })) };
}

const head = (t, title, url) => `page: ${title || '(no title)'} — ${url} [tab ${nameOf(t.id)}]`;

async function outline(tab, { query, full } = {}, max = MAX) {
  // A frame of another extension's, or one that is gone, is left out.
  const at = await chrome.scripting.executeScript({ target: { tabId: tab.id, allFrames: true }, files: ['content.js'] })
    .catch(() => chrome.scripting.executeScript({ target: { tabId: tab.id }, files: ['content.js'] }));
  const frames = [...new Set(at.map((f) => f.frameId))].sort((a, b) => a - b);
  const all = await Promise.all(frames.map((f) => ask(tab.id, 'snapshot', { query, full }, f, f ? 3000 : 15_000).then((r) => ({ f, r }), (e) => ({ f, e }))));
  const top = all.find((x) => x.f === 0);
  if (!top || top.e) throw top?.e || new Error('the page did not answer');
  const s = top.r.scroll;
  const out = [head(tab, top.r.title, top.r.url)];
  if (s.height > s.viewport) out.push(`scroll: ${s.y} of ${s.height - s.viewport} px`);
  for (const { f, r } of all) {
    if (!r?.lines.length) continue;
    if (f) out.push(`frame f${f}: ${r.url}`);
    out.push(...(f ? r.lines.map((l) => l.replace(/\[ref=(e\d+)\]/g, `[ref=f${f}.$1]`)) : r.lines));
  }
  if (!all.some((x) => x.r?.lines.length)) out.push(query ? `nothing here says «${query}»` : 'nothing to act on: try `text` or `screenshot`');
  const said = out.join('\n');
  return said.length > max ? `${said.slice(0, max)}\n[cut at ${max} characters: \`see\` with a query finds the rest]` : said;
}

/** What an act came to: its line, what the page said, the pages it opened, and how the page is now. */
async function after(tab, line) {
  await loaded(tab.id);
  const st = attached.get(tab.id);
  let out = line + (st?.said || '');
  if (st) st.said = '';
  for (const id of opened) out += `\nit opened another tab: ${nameOf(id)}`;
  if (st?.dialog) return `${out}\n${dialogLine(st.dialog)}`;
  const now = await chrome.tabs.get(tab.id).catch(() => null);
  if (!now) return `${out}\nthe tab closed`;
  if (!open(now.url)) return `${out}\nthe tab went to a page you do not use`;
  return `${out}\n\n${await outline(now, {}, MAX_AFTER).catch((e) => `it could not be read: ${e.message}`)}`;
}

/** An act on a tab, counted: what was looked at before it is no longer what is there. */
async function act(tab, f) {
  [front] = (await chrome.tabs.query({ active: true, windowId: tab.windowId })).map((t) => t.id);
  busy = tab.id;
  opened = [];
  born = [];
  due = 0;
  acts[tab.id] = (acts[tab.id] || 0) + 1;
  try { return await f(); } finally { busy = null; }
}

const mark = (tab, at = {}) => ask(tab.id, 'activity', at, 0, 1000).catch(() => {});

/** The tab ready to be used: the browser's own bar is up and the mark is drawn, so nothing moves later. */
async function prepare(tab) {
  await cdp(tab.id, 'Page.getLayoutMetrics');
  await mark(tab);
}

/** Right before the hand goes down: the tab is still on the site that was looked at, and stays. */
async function still(tab) {
  const now = await tabOf(tab.id);
  // Its path may follow what is in sight; another page has none of the refs.
  const of = (t) => new URL(t.url).origin;
  if (now.pendingUrl || of(now) !== of(tab)) throw new Error('the page went elsewhere meanwhile: nothing more was done. Look again');
}

async function sum(v) {
  const bytes = await crypto.subtle.digest('SHA-256', new TextEncoder().encode(JSON.stringify(v)));
  return [...new Uint8Array(bytes)].map((b) => b.toString(16).padStart(2, '0')).join('');
}

async function look(tab, ref, click, value) {
  const at = place(ref);
  const { words, ...v } = await ask(tab.id, 'look', { ref: at.ref, click, value }, at.frameId);
  // All that is written counts (`seal`), and all that is said around (`spot`); what is shown of it
  // says where it is cut.
  const cut = (s) => (s.length > 4000 ? `${s.slice(0, 4000)}… [+${s.length - 4000}]` : s);
  const fields = v.fields.slice(0, 20).map(([name, value]) => [name, cut(value)]);
  if (v.fields.length > 20) fields.push(['…', `+${v.fields.length - 20}`]);
  return {
    ...v,
    fields,
    seal: await sum(v.fields),
    spot: await sum(words),
    site: new URL(tab.url).host,
    title: tab.title || '',
    acts: acts[tab.id] || 0,
  };
}

/**
 * What the act is on is still what was looked at (`same`), and with `whole`, a yes of the person's to
 * what they were shown, so is what is written there and Clio did nothing in the tab meanwhile;
 * `around`: and what is said around it, which tells which one of many it is, or who it goes to.
 */
async function unchanged(tab, { ref, same, whole }, click, around) {
  const now = await look(tab, ref, click);
  const of = (v) => JSON.stringify([v.role, v.name, v.text, v.host, v.site, ...(whole ? [v.seal, v.acts] : []), ...(around ? [v.spot] : [])]);
  if (!same || of(now) !== of(same)) throw new Error('the page changed since it was looked at: nothing was done. Look again');
}

const ops = {
  async tabs() {
    const all = (await chrome.tabs.query({ windowType: 'normal' })).filter((t) => open(t.url));
    return all.map((t) => `[${nameOf(t.id)}] ${t.title || '(no title)'} — ${t.url.slice(0, 300)}${t.active ? ' (in front)' : ''}${mine.has(t.id) ? ' (yours)' : ''}`).join('\n') || 'no web page is open';
  },

  async open({ url, tab }) {
    if (!open(url)) throw new Error('only http and https addresses, and never Clio\'s own page');
    let t;
    if (tab == null) {
      t = await chrome.tabs.create({ url, active: false });
      mine.add(t.id);
      await group(t).catch(() => {});
      opened = [];
    } else {
      t = await tabOf(tab);
      await act(t, () => chrome.tabs.update(t.id, { url }));
    }
    await loaded(t.id);
    return after(t, 'opened');
  },

  async see(a) { return outline(await tabOf(a.tab), a); },

  async text({ tab }) {
    const t = await tabOf(tab);
    const r = await ask(t.id, 'getText');
    return `${head(t, r.title, r.url)}\n\n${r.text}`;
  },

  async screenshot({ tab }) {
    const t = await tabOf(tab);
    await ask(t.id, 'overlay', { visible: false }, 0, 1000).catch(() => {});
    await all(t.id, 'veil', { on: true });
    try {
      const { cssVisualViewport: v } = await cdp(t.id, 'Page.getLayoutMetrics');
      const scale = Math.min(1, 1280 / v.clientWidth);
      // A tab behind another draws nothing until something watches it.
      await cdp(t.id, 'Page.startScreencast', { format: 'jpeg', quality: 1, maxWidth: 16, maxHeight: 16 });
      for (const quality of [70, 45, 20]) {
        const { data } = await Promise.race([cdp(t.id, 'Page.captureScreenshot', { format: 'jpeg', quality, clip: { x: v.pageX, y: v.pageY, width: v.clientWidth, height: v.clientHeight, scale } }), late(15_000)]);
        if (data.length < MAX_IMAGE) return { image: data, text: head(t, t.title, t.url) };
      }
      throw new Error('the picture is too large');
    } finally {
      cdp(t.id, 'Page.stopScreencast').catch(() => {});
      tell(t.id, 'overlay', { visible: true }, 0, 1000).catch(() => {});
      all(t.id, 'veil', { on: false }, tell).catch(() => {});
    }
  },

  /** For Clio's tool host, before a click or a key. */
  async look({ tab, ref, click, fields }) {
    const t = await tabOf(tab);
    if (!fields) return { data: await look(t, ref, click) };
    // What `fill` would change, each by its name, and the option it would choose by what it says.
    const seen = [];
    for (const f of fields) {
      const { role, name, text, host, to, near, spot } = await look(t, f.ref, false, f.value);
      seen.push({ role, name, text, host, to, near, spot });
    }
    return { data: { site: new URL(t.url).host, title: t.title || '', acts: acts[t.id] || 0, fields: seen } };
  },

  async click(a) {
    const t = await tabOf(a.tab);
    const at = place(a.ref);
    // All that takes time or moves the page comes first: the browser's own bar, the mouse, the mark.
    // What is said around it is compared before: a page says more to a mouse that comes near.
    await cdp(t.id, 'Page.getLayoutMetrics');
    await unchanged(t, a, true, a.whole);
    const nonce = crypto.randomUUID();
    if (at.frameId) await ask(t.id, 'hello', { nonce }, at.frameId);
    let over;
    for (let i = 0; ; i++) {
      over = await point(t.id, at, nonce);
      await cdp(t.id, 'Input.dispatchMouseEvent', { type: 'mouseMoved', x: over.x + (i % 2), y: over.y });
      // Another site's frame that just came takes a moment to get it.
      if (!at.frameId || await ask(t.id, 'reached', over.in, at.frameId)) break;
      if (i === 4) throw new Error('the mouse does not reach that frame: nothing was clicked');
    }
    await mark(t, { x: over.x, y: over.y, click: true });
    await unchanged(t, a, true);
    const p = await point(t.id, at, nonce);
    await still(t);
    return act(t, async () => {
      await click(t.id, p, at.frameId);
      return after(t, `clicked ${p.desc}`);
    });
  },

  async fill({ tab, fields, same, whole }) {
    const t = await tabOf(tab);
    await prepare(t);
    if (same) {
      const now = await ops.look({ tab, fields });
      const of = (v) => JSON.stringify([v.site, v.fields.map((f) => [f.role, f.name, f.text, f.host, f.to, ...(whole ? [f.spot] : [])]), ...(whole ? [v.acts] : [])]);
      if (of(now.data) !== of(same)) throw new Error('the page changed since it was looked at: nothing was done. Look again');
    }
    return act(t, async () => {
      const done = [];
      for (const { ref, value, add } of fields) {
        await still(t);
        const at = place(ref);
        const r = await ask(t.id, 'field', { ref: at.ref, value, add }, at.frameId);
        if (r.type && value) {
          await cdp(t.id, 'Input.insertText', { text: String(value) });
          const ok = await ask(t.id, 'typed', { ref: at.ref, value: String(value) }, at.frameId);
          if (!ok) throw new Error(`${r.type} did not take the text. ${done.length ? `Before it: ${done.join('; ')}` : ''}`);
        }
        done.push(r.done || (value ? `${r.type}: written` : `${r.type}: emptied`));
      }
      return after(t, done.join('\n'));
    });
  },

  async press(a) {
    const t = await tabOf(a.tab);
    await prepare(t);
    if (a.ref) {
      const at = place(a.ref);
      await ask(t.id, 'focus', { ref: at.ref }, at.frameId);
      if (a.same) await unchanged(t, a, false, a.whole);
      await ask(t.id, 'focus', { ref: at.ref }, at.frameId);
    }
    if (!['Enter', 'Space', 'Tab', 'Shift+Tab', 'Escape'].includes(a.key)) {
      const [it] = await all(t.id, 'chooses');
      if (it) throw new Error(`that key would change ${it}: use fill`);
    }
    await still(t);
    return act(t, async () => {
      await key(t.id, a.key);
      return after(t, `pressed ${a.key}`);
    });
  },

  async scroll({ tab, to }) {
    const t = await tabOf(tab);
    await mark(t);
    // A list that draws only what is in sight puts another row in the same place.
    acts[t.id] = (acts[t.id] || 0) + 1;
    const moved = await ask(t.id, 'scroll', { to });
    await sleep(400);
    return after(t, moved ? `scrolled ${to || 'down'}` : 'it does not go further that way');
  },

  async back({ tab }) {
    const t = await tabOf(tab);
    return act(t, async () => {
      await chrome.tabs.goBack(t.id).catch(() => { throw new Error('there is no page before this one'); });
      return after(t, 'went back');
    });
  },

  async wait({ tab, text, seconds }) {
    const t = await tabOf(tab);
    const end = Date.now() + Math.min(Number(seconds) || 10, 30) * 1000;
    let there = false;
    while (Date.now() < end && !there) {
      await sleep(300);
      there = !!text && await ask(t.id, 'has', { text }, 0, 3000).catch(() => false);
    }
    return after(t, text ? (there ? `«${text}» is there` : `«${text}» did not come`) : 'waited');
  },

  async dialog({ tab, accept, text, n }) {
    const id = Number(tab);
    const d = attached.get(id)?.dialog;
    if (!d) throw new Error('that tab asks nothing');
    if (accept && n !== d.n) throw new Error('the page asks something else now: nothing was answered');
    const t = await chrome.tabs.get(id);
    if (!open(t.url)) throw new Error('that is not a page you use');
    return act(t, async () => {
      await cdp(id, 'Page.handleJavaScriptDialog', { accept: !!accept, ...(text ? { promptText: String(text) } : {}) });
      attached.get(id).dialog = null;
      return after(t, accept ? 'accepted' : 'dismissed');
    });
  },

  /** What a dialog asks, for the person's yes. */
  async asked({ tab }) {
    const d = attached.get(Number(tab))?.dialog;
    if (!d) throw new Error('that tab asks nothing');
    const t = await chrome.tabs.get(Number(tab));
    if (!open(t.url)) throw new Error('that is not a page you use');
    return { data: { n: d.n, role: d.type, name: d.message, site: new URL(t.url).host, title: t.title || '' } };
  },

  async close({ tab }) {
    if (!mine.has(Number(tab))) throw new Error('you close only the tabs you opened: that one is the person\'s');
    await chrome.tabs.remove(Number(tab));
    return 'closed';
  },
};
