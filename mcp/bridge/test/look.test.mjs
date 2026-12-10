import { test } from 'node:test';
import assert from 'node:assert/strict';
import { startAs, startMcp, startRedirect, runBridge } from './servers.mjs';

const T = { timeout: 60_000 };
const NAMES = ['echo', 'big', 'hang'];

async function look(t, opts) {
  const s = await startMcp(opts);
  t.after(s.close);
  const r = await runBridge('look', { url: s.url });
  assert.equal(r.code, 0, r.stdout + r.stderr);
  return r.answer;
}

test('look: a stateless 2026-07-28 server with no sign-in', T, async (t) => {
  const a = await look(t, { era: 'modern' });
  assert.equal(a.transport, 'streamable');
  assert.equal(a.protocol, '2026-07-28');
  assert.equal(a.auth, 'none');
  assert.deepEqual(a.tools.map((x) => x.name), NAMES);
  assert.equal(a.tools[0].description, 'Says its text back');
  assert.equal(a.tools[0].inputSchema.type, 'object');
  assert.equal(a.oauth, null);
});

test('look: a 2025-era server that wants initialize', T, async (t) => {
  const a = await look(t, { era: 'legacy' });
  assert.equal(a.transport, 'streamable');
  assert.match(a.protocol, /^2025-/);
  assert.equal(a.auth, 'none');
  assert.deepEqual(a.tools.map((x) => x.name), NAMES);
});

test('look: an old HTTP+SSE server', T, async (t) => {
  const a = await look(t, { era: 'sse' });
  assert.equal(a.transport, 'sse');
  assert.match(a.protocol, /^20\d\d-/);
  assert.equal(a.auth, 'none');
  assert.deepEqual(a.tools.map((x) => x.name), NAMES);
});

test('look: a server behind a fixed key is `key`, with no tools', T, async (t) => {
  const a = await look(t, { era: 'modern', gate: 'key' });
  assert.equal(a.transport, 'streamable');
  assert.equal(a.auth, 'key');
  assert.equal(a.tools, null);
  assert.equal(a.oauth, null);
});

test('look: an old SSE server behind a fixed key', T, async (t) => {
  const a = await look(t, { era: 'sse', gate: 'key' });
  assert.equal(a.transport, 'sse');
  assert.equal(a.auth, 'key');
  assert.equal(a.tools, null);
});

test('look: a server behind OAuth names its authorization server and its hosts', T, async (t) => {
  const as = await startAs();
  t.after(as.close);
  const a = await look(t, { era: 'modern', gate: 'oauth', as });
  assert.equal(a.auth, 'oauth');
  assert.equal(a.tools, null);
  assert.equal(a.oauth.issuer, as.issuer);
  assert.equal(a.oauth.authorization_endpoint, `${as.origin}/authorize`);
  assert.equal(a.oauth.token_endpoint, `${as.origin}/token`);
  assert.equal(a.oauth.registration_endpoint, `${as.origin}/register`);
  assert.ok(a.oauth.scopes.includes('tools'));
  assert.deepEqual(a.oauth.hosts, ['127.0.0.1']);
  assert.equal(typeof a.oauth.discovery, 'object');
});

// Google's Gmail server lists its tools to anyone and answers 401 only to a call: its protected-
// resource metadata is what says it signs in.
test('look: a server that lists openly but signs in for calls is `oauth`', T, async (t) => {
  const as = await startAs();
  t.after(as.close);
  const a = await look(t, { era: 'modern', gate: 'oauth', as, listOpen: true });
  assert.equal(a.auth, 'oauth');
  assert.equal(a.tools, null);
  assert.equal(a.oauth.issuer, as.issuer);
  assert.deepEqual(a.oauth.hosts, ['127.0.0.1']);
});

test('look: one that lists openly, with its authorization server on another host, names that host', T, async (t) => {
  const as = await startAs({ host: 'localhost' });
  t.after(as.close);
  const s = await startMcp({ era: 'modern', gate: 'oauth', as, listOpen: true });
  t.after(s.close);
  const r = await runBridge('look', { url: s.url });
  assert.equal(r.code, 0, r.stdout + r.stderr);
  assert.equal(r.answer.auth, 'oauth');
  assert.equal(r.answer.issuer_host, 'localhost');
  assert.deepEqual(as.hits, []);
});

// Ruling F: a start's hosts are fixed before it starts, so an authorization server on another
// host is only named in a first pass, and read in a second one that may reach it.
async function elsewhere(t) {
  const as = await startAs({ host: 'localhost' });
  t.after(as.close);
  const s = await startMcp({ era: 'modern', gate: 'oauth', as });
  t.after(s.close);
  return { as, s };
}

test('look: an authorization server on another host is named, not reached', T, async (t) => {
  const { as, s } = await elsewhere(t);
  const r = await runBridge('look', { url: s.url });
  assert.equal(r.code, 0, r.stdout + r.stderr);
  assert.deepEqual(r.answer, { transport: 'streamable', protocol: null, auth: 'oauth', tools: null, oauth: null, issuer_host: 'localhost' });
  assert.deepEqual(as.hits, []);
});

test('look: given its host, a second pass reads the authorization server', T, async (t) => {
  const { as, s } = await elsewhere(t);
  const r = await runBridge('look', { url: s.url, issuer_host: 'localhost' });
  assert.equal(r.code, 0, r.stdout + r.stderr);
  assert.equal(r.answer.auth, 'oauth');
  assert.equal(r.answer.oauth.issuer, as.issuer);
  assert.equal(r.answer.oauth.token_endpoint, `${as.origin}/token`);
  assert.deepEqual(r.answer.oauth.hosts, ['localhost']);
  assert.equal(r.answer.issuer_host, undefined);
});

test('look: a second pass whose server names yet another host is `issuer-mismatch`', T, async (t) => {
  const { as, s } = await elsewhere(t);
  const r = await runBridge('look', { url: s.url, issuer_host: 'auth.example.com' });
  assert.equal(r.code, 1);
  assert.equal(r.answer.error.kind, 'issuer-mismatch');
  assert.deepEqual(as.hits, []);
});

test('look: no server there is `unreachable`', T, async () => {
  const s = await startMcp({ era: 'modern' });
  await s.close();
  const r = await runBridge('look', { url: s.url });
  assert.equal(r.code, 1);
  assert.equal(r.answer.error.kind, 'unreachable');
  assert.match(r.answer.error.detail, /ECONNREFUSED/);
});

test('look: a web server that is not MCP is `not-mcp`', T, async (t) => {
  const as = await startAs();
  t.after(as.close);
  const r = await runBridge('look', { url: `${as.origin}/nothing` });
  assert.equal(r.code, 1);
  assert.equal(r.answer.error.kind, 'not-mcp');
});

test('look: a request without an address is `bad-input`', T, async () => {
  const r = await runBridge('look', {});
  assert.equal(r.code, 1);
  assert.equal(r.answer.error.kind, 'bad-input');
});

test('look: an address that redirects on the same host is followed', T, async (t) => {
  const a = await look(t, { era: 'modern', moved: true });
  assert.equal(a.transport, 'streamable');
  assert.equal(a.auth, 'none');
  assert.deepEqual(a.tools.map((x) => x.name), NAMES);
});

test('look: a redirect to another host is `refused` and not followed', T, async (t) => {
  const target = await startMcp({ era: 'modern' });
  t.after(target.close);
  const r = await startRedirect(target.url);
  t.after(r.close);
  const out = await runBridge('look', { url: r.url });
  assert.equal(out.code, 1);
  assert.equal(out.answer.error.kind, 'refused');
  assert.equal(target.hits.count, 0);
});
