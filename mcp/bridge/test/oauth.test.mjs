import { test } from 'node:test';
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { REDIRECT, assertClean, runBridge, serveBridge, startAs, startMcp } from './servers.mjs';

const T = { timeout: 60_000 };

async function setUp(t, asOpts) {
  const as = await startAs(asOpts);
  t.after(as.close);
  const s = await startMcp({ era: 'modern', gate: 'oauth', as });
  t.after(s.close);
  const look = await runBridge('look', { url: s.url });
  assert.equal(look.answer.auth, 'oauth', look.stdout + look.stderr);
  return { as, url: s.url, oauth: look.answer.oauth };
}

// The "browser": opens the address, follows it to the redirect and keeps its query string.
async function browse(authorizeUrl) {
  const res = await fetch(authorizeUrl, { redirect: 'manual' });
  assert.equal(res.status, 302);
  const back = new URL(res.headers.get('location'));
  assert.equal(`${back.origin}${back.pathname}`, REDIRECT);
  return back.searchParams;
}

async function signIn(url, oauth) {
  const r = await runBridge('sign-in', { url, redirect_url: REDIRECT, oauth, client: null });
  assert.equal(r.code, 0, r.stdout + r.stderr);
  return r;
}

test('sign-in with Dynamic Client Registration, token, serve with it, refresh', T, async (t) => {
  const { as, url, oauth } = await setUp(t);
  const si = await signIn(url, oauth);
  const { authorize_url, state, code_verifier, client } = si.answer;
  assert.ok(authorize_url.startsWith(`${as.origin}/authorize?`));
  // The scopes asked for are exactly the ones the person was shown and approved.
  assert.equal(new URL(authorize_url).searchParams.get('scope'), oauth.scopes.join(' '));
  assert.ok(state.length >= 16);
  assert.ok(code_verifier.length >= 43);
  assert.equal(client.registered, true);
  assert.match(client.id, /^client-/);
  assertClean(assert, si, [code_verifier]);

  const q = await browse(authorize_url);
  assert.equal(q.get('state'), state);
  const tk = await runBridge('token', { url, redirect_url: REDIRECT, oauth, client, code_verifier, callback: q.toString() });
  assert.equal(tk.code, 0, tk.stdout + tk.stderr);
  const { access_token, refresh_token, expires_in, scope } = tk.answer;
  assert.ok(as.tokens.has(access_token));
  assert.match(refresh_token, /^rt-/);
  assert.equal(expires_in, 3600);
  assert.equal(scope, 'tools');
  assert.ok(!tk.stdout.includes(code_verifier) && !tk.stderr.includes(code_verifier));

  const b = serveBridge({ url, auth: { kind: 'bearer', token: access_token } });
  await b.initialize();
  const call = await b.request('tools/call', { name: 'echo', arguments: { text: 'signed in' } });
  assert.equal(call.result.content[0].text, 'echo: signed in');
  assert.equal(await b.close(), 0);
  for (const place of [...b.lines, b.stderr()]) assert.ok(!place.includes(access_token), 'the token leaked');

  const rf = await runBridge('token', { url, oauth, client, refresh_token });
  assert.equal(rf.code, 0, rf.stdout + rf.stderr);
  assert.ok(as.tokens.has(rf.answer.access_token));
  assert.notEqual(rf.answer.access_token, access_token);
  assert.ok(!rf.stderr.includes(refresh_token));
});

// Clio's own redirect page reads where to send the browser on in the `state`.
test('`back` goes in the state, and the state still is the one the callback brings', T, async (t) => {
  const { url, oauth } = await setUp(t);
  const back = 'https://ark.example.ts.net/parts/back/gmail';
  const r = await runBridge('sign-in', { url, redirect_url: REDIRECT, oauth, client: null, back });
  assert.equal(r.code, 0, r.stdout + r.stderr);
  const [random, to] = r.answer.state.split('.');
  assert.ok(random.length >= 43);
  assert.equal(Buffer.from(to, 'base64url').toString(), back);
  assert.equal((await browse(r.answer.authorize_url)).get('state'), r.answer.state);
});

// A renewal refused only for now does not end the sign-in: `unreachable`, which is tried again.
test('an authorization server down for a while is `unreachable`, not `refused`', T, async (t) => {
  const { url, oauth } = await setUp(t);
  const down = createServer((_, res) => res.writeHead(503, { 'content-type': 'application/json' }).end('{"error":"temporarily_unavailable"}'));
  await new Promise((ok) => down.listen(0, '127.0.0.1', ok));
  t.after(() => down.close());
  oauth.discovery.authorizationServerMetadata.token_endpoint = `http://127.0.0.1:${down.address().port}/token`;
  const r = await runBridge('token', { url, oauth, client: { id: 'x' }, refresh_token: 'rt-x' });
  assert.equal(r.answer.error.kind, 'unreachable', r.stdout + r.stderr);
});

test('a callback from another issuer is `issuer-mismatch` and redeems nothing', T, async (t) => {
  const { as, url, oauth } = await setUp(t);
  const si = await signIn(url, oauth);
  const q = await browse(si.answer.authorize_url);
  q.set('iss', 'https://elsewhere.example');
  const before = as.hits.length;
  const tk = await runBridge('token', { url, redirect_url: REDIRECT, oauth, client: si.answer.client, code_verifier: si.answer.code_verifier, callback: q.toString() });
  assert.equal(tk.code, 1);
  assert.equal(tk.answer.error.kind, 'issuer-mismatch');
  assert.deepEqual(as.hits.slice(before), []);
  assertClean(assert, tk, [si.answer.code_verifier, q.get('code')]);
});

test('metadata naming a token endpoint on a host outside `hosts` is `host-not-approved`', T, async (t) => {
  const { as, url, oauth } = await setUp(t);
  const lying = structuredClone(oauth);
  lying.discovery.authorizationServerMetadata.token_endpoint = oauth.token_endpoint.replace('127.0.0.1', 'localhost');
  const before = as.hits.length;
  const si = await runBridge('sign-in', { url, redirect_url: REDIRECT, oauth: lying, client: null });
  assert.equal(si.code, 1);
  assert.equal(si.answer.error.kind, 'host-not-approved');
  const secret = 'rt-0123456789abcdef';
  const rf = await runBridge('token', { url, oauth: lying, client: { id: 'client-x' }, refresh_token: secret });
  assert.equal(rf.code, 1);
  assert.equal(rf.answer.error.kind, 'host-not-approved');
  assert.match(rf.answer.error.detail, /localhost/);
  assert.deepEqual(as.hits.slice(before), []);
  assertClean(assert, rf, [secret]);
});

test('a server that moves where it signs in after approval is not asked again, nor followed', T, async (t) => {
  const { as, url, oauth } = await setUp(t);
  const elsewhere = await startAs({ host: 'localhost' });
  t.after(elsewhere.close);
  as.move(elsewhere.origin);
  const before = as.hits.length;
  const si = await signIn(url, oauth);
  assert.ok(si.answer.authorize_url.startsWith(`${as.origin}/authorize?`));
  const q = await browse(si.answer.authorize_url);
  const { client, code_verifier } = si.answer;
  const tk = await runBridge('token', { url, redirect_url: REDIRECT, oauth, client, code_verifier, callback: q.toString() });
  assert.equal(tk.code, 0, tk.stdout + tk.stderr);
  const rf = await runBridge('token', { url, oauth, client, refresh_token: tk.answer.refresh_token });
  assert.equal(rf.code, 0, rf.stdout + rf.stderr);
  assert.ok(as.tokens.has(rf.answer.access_token));
  // The metadata the person approved was used: none was read again, and the other host got nothing.
  assert.ok(!as.hits.slice(before).some((h) => h.includes('/.well-known/')), as.hits.slice(before).join(', '));
  assert.deepEqual(elsewhere.hits, []);
});

test('an authorization server without S256 is `no-pkce`', T, async (t) => {
  const { as, url, oauth } = await setUp(t, { s256: false });
  const before = as.hits.length;
  const si = await runBridge('sign-in', { url, redirect_url: REDIRECT, oauth, client: null });
  assert.equal(si.code, 1);
  assert.equal(si.answer.error.kind, 'no-pkce');
  assert.deepEqual(as.hits.slice(before), []);
});

test('no registration endpoint and no client is `no-registration`', T, async (t) => {
  const { url, oauth } = await setUp(t, { registration: false });
  assert.equal(oauth.registration_endpoint, null);
  const si = await runBridge('sign-in', { url, redirect_url: REDIRECT, oauth, client: null });
  assert.equal(si.code, 1);
  assert.equal(si.answer.error.kind, 'no-registration');
});

// Clio may narrow the scopes (a catalog entry pins its own) and add the authorization server's
// own parameters (Google's `access_type=offline`): the address asks exactly those.
test('sign-in: the scopes Clio gives are the ones asked', T, async (t) => {
  const { url, oauth } = await setUp(t);
  const si = await signIn(url, { ...oauth, scopes: ['a', 'b'] });
  // The SDK adds `offline_access` where the authorization server offers it, as `look` shows it.
  assert.equal(new URL(si.answer.authorize_url).searchParams.get('scope'), 'a b offline_access');
});

test('sign-in: authorize_params are added and cannot replace the protocol\'s', T, async (t) => {
  const { url, oauth } = await setUp(t);
  const si = await signIn(url, { ...oauth, authorize_params: { access_type: 'offline', login_hint: 'a@b.co', state: 'x', redirect_uri: 'https://evil.example/' } });
  const q = new URL(si.answer.authorize_url).searchParams;
  assert.equal(q.get('access_type'), 'offline');
  assert.equal(q.get('login_hint'), 'a@b.co');
  assert.equal(q.get('state'), si.answer.state);
  assert.equal(q.get('redirect_uri'), REDIRECT);
});
