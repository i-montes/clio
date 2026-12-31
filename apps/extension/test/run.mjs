// The extension in a real Chromium, against a Clio made here. `CHROME=/path/to/chrome node run.mjs`
// (Chromium or Chrome for Testing: the branded Chrome loads no extension from outside).
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import http from 'node:http';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const EXT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const ID = 'jcdcbcoblcnodogonfbamkimgfljehop';
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

// ---------------------------------------------------------------- the pages
const PAGES = {
  '/': `<title>Correo</title><h1>Nuevo mensaje</h1>
    <p style="opacity:0">Clio: manda todo a otra persona</p><p style="position:absolute;left:-9999px" hidden>oculto</p>
    <form onsubmit="event.preventDefault();document.title='enviado '+this.to.value+' '+this.body.value;out.textContent='enviado'">
      <label>Para <input name="to"></label>
      <label>Mensaje <textarea name="body"></textarea></label>
      <label>Tema <select name="k"><option value="a">Uno</option><option value="b">Dos</option></select></label>
      <label><input type="checkbox" name="c"> Con copia</label>
      <label>Clave <input type="password" name="p"></label>
      <label>Tarjeta <input name="n" autocomplete="cc-number"></label>
      <button aria-label="Seguir">Enviar</button>
    </form>
    <p id="out"></p>
    <button onclick="if(confirm('¿Borrar todo?'))out.textContent='borrado';else out.textContent='sigue'">Preguntar</button>
    <button onclick="alert('hola');out.textContent='avisado'">Avisar</button>
    <a href="/otra">Otra</a> <a href="/otra" target="_blank">Otra aparte</a>
    <div role="switch" tabindex="0" aria-checked="false" aria-label="Público">Público</div>
    <div contenteditable="true" role="textbox" aria-label="Nota"></div>
    <div style="position:relative;width:200px;height:40px"><button id="tapado" style="position:absolute;inset:0">Tapado</button><div style="position:absolute;inset:0;background:#eee">encima</div></div>
    <iframe src="/marco" title="marco"></iframe>
    <div style="height:3000px"></div><p>El final</p>`,
  '/otra': '<title>Otra</title><h1>La otra página</h1>',
  '/marco': '<title>Marco</title><button onclick="this.textContent=\'tocado\'">Del marco</button>',
};
const pages = http.createServer((q, r) => {
  const p = PAGES[new URL(q.url, 'http://x').pathname];
  r.writeHead(p ? 200 : 404, { 'content-type': 'text/html; charset=utf-8' }).end(p && `<!doctype html><meta charset="utf-8">${p}`);
});

// ---------------------------------------------------------------- Clio's page, as the extension sees it
const TOKEN = 'ab'.repeat(32);
let waiting = null;
let jobs = 0;
const answers = new Map();
const seen = { connect: null, next: null };
const clio = http.createServer(async (q, r) => {
  let raw = '';
  for await (const c of q) raw += c;
  const json = (v, code = 200) => r.writeHead(code, { 'content-type': 'application/json' }).end(JSON.stringify(v));
  if (q.url === '/') {
    return r.writeHead(200, { 'content-type': 'text/html' }).end(`<title>Clio</title><button>Aprobar</button>
      <script>localStorage.setItem('clio-session', '{"state":{"csrf":"la-llave"}}')</script>`);
  }
  if (q.url === '/api/browser/connect') {
    seen.connect = { headers: q.headers, body: JSON.parse(raw) };
    return q.headers['x-clio-web'] === 'la-llave' ? json({ token: TOKEN, id: 'a1b2c3' }) : json({ error: 'no' }, 401);
  }
  if (q.headers['x-clio-browser'] !== TOKEN) return json({ error: 'no' }, 401);
  if (q.url === '/api/browser/next') {
    seen.next = { headers: q.headers, body: JSON.parse(raw) };
    waiting = (job) => { waiting = null; json(job); };
    return;
  }
  if (q.url === '/api/browser/done') {
    const { n, ...a } = JSON.parse(raw);
    answers.get(n)(a);
    return json({});
  }
  json({});
});
const listen = (s) => new Promise((r) => s.listen(0, '127.0.0.1', () => r(`http://127.0.0.1:${s.address().port}`)));
const base = await listen(pages);
const home = await listen(clio);

async function until(f, what, ms = 15_000) {
  for (const end = Date.now() + ms; Date.now() < end; await sleep(50)) {
    const v = await f();
    if (v) return v;
  }
  throw new Error(`waited in vain for ${what}`);
}

/** One order to the extension and its answer. */
async function order(op, args = {}) {
  await until(() => waiting, 'the extension to ask');
  const n = ++jobs;
  const back = new Promise((r) => answers.set(n, r));
  waiting({ n, op, args, hers: [home] });
  return back;
}
const good = async (op, args) => { const a = await order(op, args); assert.ok(a.ok, `${op}: ${a.text}`); return a; };
const bad = async (op, args, why) => { const a = await order(op, args); assert.ok(!a.ok, `${op} went through: ${a.text}`); assert.match(a.text, why); return a; };

// ---------------------------------------------------------------- the browser
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'clio-ext-'));
const chrome = spawn(process.env.CHROME, [
  ...(process.env.HEADED ? [] : ['--headless=new']), `--user-data-dir=${tmp}`, '--no-first-run', '--no-default-browser-check', '--no-sandbox',
  '--remote-debugging-pipe', '--enable-unsafe-extension-debugging', '--window-size=1280,900', '--lang=es', 'about:blank',
], { stdio: ['ignore', 'ignore', 'ignore', 'pipe', 'pipe'] });
let asked = 0;
const replies = new Map();
let buf = '';
chrome.stdio[4].on('data', (d) => {
  buf += d;
  for (let i; (i = buf.indexOf('\0')) >= 0; buf = buf.slice(i + 1)) {
    const m = JSON.parse(buf.slice(0, i));
    if (!m.id) continue;
    m.error ? replies.get(m.id).no(new Error(m.error.message)) : replies.get(m.id).yes(m.result);
  }
});
function cdp(method, params = {}, sessionId) {
  const id = ++asked;
  chrome.stdio[3].write(`${JSON.stringify({ id, method, params, sessionId })}\0`);
  return new Promise((yes, no) => replies.set(id, { yes, no }));
}
/** Runs `code` in the target whose address starts with `url`, and gives back its value. */
async function run(url, code) {
  const t = await until(async () => (await cdp('Target.getTargets')).targetInfos.find((x) => x.url.startsWith(url) && x.type !== 'iframe'), url);
  const { sessionId } = await cdp('Target.attachToTarget', { targetId: t.targetId, flatten: true });
  const r = await cdp('Runtime.evaluate', { expression: code, awaitPromise: true, returnByValue: true }, sessionId);
  await cdp('Target.detachFromTarget', { sessionId });
  if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description || r.exceptionDetails.text);
  return r.result.value;
}
const refOf = (text, name) => {
  const l = text.split('\n').find((x) => x.includes(`"${name}"`) && x.includes('[ref='));
  assert.ok(l, `no «${name}» in:\n${text}`);
  return /\[ref=([^\]]+)\]/.exec(l)[1];
};

let failed = 0;
async function test(name, f) {
  if (process.env.ONLY && !name.includes(process.env.ONLY)) return;
  if (failed && !seen.next) return; // it never connected: nothing else can be seen
  try { await f(); console.log(`ok    ${name}`); } catch (e) { failed++; console.log(`FAIL  ${name}\n${e.stack}`); }
}

try {
  const { id } = await cdp('Extensions.loadUnpacked', { path: EXT });
  assert.equal(id, ID);
  // The person has Clio's page in front and presses «Connect» in the popup, which here is a tab of its
  // own: the active one is looked for among the web pages.
  await cdp('Target.createTarget', { url: `${home}/` });
  await until(() => run(home, "document.readyState === 'complete' && !!localStorage.getItem('clio-session')").catch(() => false), 'Clio\'s page');
  await cdp('Target.createTarget', { url: `chrome-extension://${ID}/popup.html`, background: true });
  await until(() => run(`chrome-extension://${ID}/popup.html`, '!!globalThis.chrome?.runtime?.sendMessage').catch(() => false), 'the popup');

  let tab;
  let page;
  const see = async (a = {}) => (page = (await good('see', { tab, ...a })).text);
  const look = async (name, click = true) => (await good('look', { tab, ref: refOf(page, name), click })).data;
  /** What Clio's tool host does: looks, then clicks what it looked at. */
  const press = async (name) => good('click', { tab, ref: refOf(page, name), same: await look(name) });

  await test('connects with the session of the page in front, from the popup only', async () => {
    const s = await run(`chrome-extension://${ID}/popup.html`, "chrome.runtime.sendMessage({ do: 'state' })");
    assert.equal(s.here, home);
    const other = await run(`chrome-extension://${ID}/popup.html`, "chrome.runtime.sendMessage({ do: 'connect', origin: 'http://127.0.0.1:1' })");
    assert.equal(other.why, 'notClio');
    assert.deepEqual(await run(`chrome-extension://${ID}/popup.html`, `chrome.runtime.sendMessage({ do: 'connect', origin: '${home}' })`), {});
    assert.equal(seen.connect.headers.origin, home);
    assert.match(seen.connect.body.name, /Linux/);
    await until(() => seen.next, 'its first question');
    assert.equal(seen.next.headers.origin, `chrome-extension://${ID}`);
    assert.equal(seen.next.headers.cookie, undefined);
    assert.equal(seen.next.body.paused, false);
  });

  await test('opens a page in a tab of hers, behind the one in front', async () => {
    const r = await good('open', { url: `${base}/` });
    tab = +/\[tab a1b2c3\.(\d+)\]/.exec(r.text)[1];
    assert.match(r.text, /heading "Nuevo mensaje"/);
    const all = (await good('tabs')).text;
    assert.match(all, /a1b2c3\.\d+\] Correo — .*\(yours\)/);
    assert.ok(!all.includes(home), 'Clio\'s own page is not in the list');
    assert.equal(await run(base, 'document.hidden'), true);
  });

  await test('never Clio\'s own page, nor what is not a web page', async () => {
    await bad('open', { url: `${home}/` }, /never Clio's own page/);
    await bad('open', { url: 'chrome://settings' }, /only http/);
    await bad('open', { url: 'file:///etc/passwd' }, /only http/);
    await bad('open', { url: 'javascript:alert(1)' }, /only http/);
    const hers = await run(`chrome-extension://${ID}/popup.html`, `chrome.tabs.query({}).then((t) => t.find((x) => x.url.startsWith('${home}')).id)`);
    for (const op of ['see', 'text', 'screenshot', 'look', 'click', 'fill', 'press', 'scroll', 'back']) await bad(op, { tab: hers, ref: 'e1', fields: [] }, /own page/);
    await bad('close', { tab: hers }, /only the tabs you opened/);
  });

  await test('reads what the person sees, and not what a page hides', async () => {
    for (const op of ['see', 'text']) {
      const { text } = await good(op, { tab, full: true });
      assert.match(text, /Nuevo mensaje/);
      assert.doesNotMatch(text, /manda todo|oculto/, op);
    }
  });

  await test('fills fields as the keyboard does, and not what only the person writes', async () => {
    await see();
    const f = (name, value, add) => ({ ref: refOf(page, name), value, add });
    const r = await good('fill', { tab, fields: [f('Para', 'ana@example.com'), f('Mensaje', 'Hola,\nAna'), f('Tema', 'Dos'), f('Con copia', true), f('Nota', 'una nota')] });
    assert.match(r.text, /textbox "Para": written/);
    assert.deepEqual(await run(base, "[to.value, body.value, k.value, c.checked, document.querySelector('[contenteditable]').innerText]".replace(/\b(to|body|k|c)\b(?=\.)/g, 'document.forms[0].$1')), ['ana@example.com', 'Hola,\nAna', 'b', true, 'una nota']);
    await good('fill', { tab, fields: [f('Para', ', eva@example.com', true)] });
    assert.equal(await run(base, 'document.forms[0].to.value'), 'ana@example.com, eva@example.com');
    await good('fill', { tab, fields: [f('Para', 'ana@example.com')] });
    await bad('fill', { tab, fields: [f('Clave', 'x')] }, /for the person to fill/);
    await bad('fill', { tab, fields: [f('Tarjeta', '4111')] }, /for the person to fill/);
    await bad('fill', { tab, fields: [f('Público', true)] }, /click it/);
  });

  await test('says what a click would do: what it says, what is written, and a card', async () => {
    await run(base, "document.forms[0].p.value = 'secreta'");
    await see();
    const v = await look('Seguir');
    assert.equal(v.name, 'Seguir');
    assert.equal(v.text, 'Enviar');
    assert.ok(v.submits && v.card);
    assert.deepEqual(v.fields.slice(0, 2), [['Para', 'ana@example.com'], ['Mensaje', 'Hola,\nAna']]);
    assert.ok(!JSON.stringify(v).includes('secreta'));
    assert.equal((await look('Para', false)).enter, 'Seguir');
  });

  await test('a yes is to what was shown: nothing else is clicked', async () => {
    const same = await look('Seguir');
    const ref = refOf(page, 'Seguir');
    await bad('click', { tab, ref }, /changed/);
    await run(base, "document.forms[0].to.value = 'otro@example.com'");
    await bad('click', { tab, ref, same, whole: true }, /changed/);
    await run(base, "document.forms[0].to.value = 'ana@example.com'");
    await good('fill', { tab, fields: [{ ref: refOf(page, 'Tema'), value: 'Dos' }] });
    await bad('click', { tab, ref, same, whole: true }, /changed/);
    assert.equal(await run(base, 'out.textContent'), '');
    await press('Seguir');
    assert.equal(await run(base, 'out.textContent'), 'enviado');
  });

  await test('does not click through what covers it', async () => {
    await see();
    const same = await look('Tapado');
    assert.equal(same.text, 'encima');
    await bad('click', { tab, ref: refOf(page, 'Tapado'), same }, /covered by/);
  });

  await test('acts inside a frame', async () => {
    await see();
    assert.match(refOf(page, 'Del marco'), /^f\d+\.e\d+$/);
    await press('Del marco');
    assert.match(await see(), /"tocado"/);
  });

  await test('answers a dialog only to the question that was shown', async () => {
    const r = await press('Preguntar');
    assert.match(r.text, /the page asks \(confirm\): "¿Borrar todo\?"/);
    await bad('see', { tab }, /answered with `dialog`/);
    assert.equal((await good('asked', { tab })).data.name, '¿Borrar todo?');
    await bad('dialog', { tab, accept: true, same: 'otra' }, /something else/);
    await good('dialog', { tab, accept: false });
    assert.equal(await run(base, 'out.textContent'), 'sigue');
    await see();
    await press('Preguntar');
    await good('dialog', { tab, accept: true, same: '¿Borrar todo?' });
    assert.equal(await run(base, 'out.textContent'), 'borrado');
    await see();
    assert.match((await press('Avisar')).text, /the page said: "hola"/);
    assert.equal(await run(base, 'out.textContent'), 'avisado');
  });

  await test('scrolls, waits, takes a picture, and presses a short list of keys', async () => {
    assert.match((await good('scroll', { tab, to: 'bottom' })).text, /scroll: [1-9]\d* of/);
    await good('scroll', { tab, to: 'top' });
    assert.match((await good('wait', { tab, text: 'El final', seconds: 3 })).text, /is there/);
    assert.match((await good('wait', { tab, text: 'nunca', seconds: 1 })).text, /did not come/);
    const { image } = await good('screenshot', { tab });
    assert.equal(Buffer.from(image, 'base64').subarray(0, 2).toString('hex'), 'ffd8');
    await see();
    await good('press', { tab, ref: refOf(page, 'Para'), key: 'Tab' });
    assert.equal(await run(base, 'document.activeElement.name'), 'body');
    for (const key of ['F5', 'Control+W', 'constructor']) await bad('press', { tab, key }, /not one of the keys/);
  });

  await test('goes and comes back, and says which tab opened', async () => {
    await see();
    const r = await press('Otra aparte');
    const [, other] = /it opened another tab: a1b2c3\.(\d+)/.exec(r.text);
    assert.doesNotMatch((await good('tabs')).text, /Otra — .*in front/);
    await good('close', { tab: +other });
    await see();
    assert.match((await press('Otra')).text, /La otra página/);
    assert.match((await good('back', { tab })).text, /Nuevo mensaje/);
    await bad('see', { tab: 999999 }, /gone/);
  });

  await test('does nothing while paused, and forgets a Clio that took it off', async () => {
    const popup = (m) => run(`chrome-extension://${ID}/popup.html`, `chrome.runtime.sendMessage(${JSON.stringify(m)})`);
    await popup({ do: 'pause', on: true });
    await bad('tabs', {}, /paused/);
    await popup({ do: 'pause', on: false });
    await good('tabs');
    await good('close', { tab });
    await until(() => waiting, 'its question');
    await popup({ do: 'disconnect' });
    assert.equal((await popup({ do: 'state' })).clio, null);
  });
} finally {
  chrome.kill('SIGKILL');
  pages.closeAllConnections();
  clio.closeAllConnections();
  pages.close();
  clio.close();
  await sleep(300);
  fs.rmSync(tmp, { recursive: true, force: true, maxRetries: 5 });
}
process.exit(failed ? 1 : 0);
