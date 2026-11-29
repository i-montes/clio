// Starts one test server of servers.mjs for a test outside Node (Clio's Rust tests):
// `node test/fixture.mjs <kind>` prints one JSON line, {"url", "proxy"} (and "key" or "issuer"),
// and stays up until its standard input closes. Kinds:
//   open             a 2026-07-28 server with no sign-in
//   key              the same behind KEY (a bearer token, an X-Api-Key header or a `key` parameter)
//   oauth            the same behind OAuth, its authorization server on the same host (127.0.0.1)
//   oauth-elsewhere  the same, its authorization server calling itself `auth.example.com`
//   oauth-localhost  the same, its authorization server calling itself `localhost` (another
//                    host, and one the SDK sends tokens to over http)
//   oauth-by-hand    the same as oauth, its authorization server taking no registration but a
//                    client registered by hand ({"client": {"id", "secret"}} in the line)
// `proxy` is an HTTP proxy that tunnels every CONNECT to the same port on 127.0.0.1: a bridge
// started with NODE_USE_ENV_PROXY=1 and HTTP_PROXY=<proxy> reaches `auth.example.com` (or
// `localhost`) there.
// A line on its input changes it, and it answers `ok`: `expire` (every access token given so far,
// or the key, is refused from now on), `refuse-refresh` (every refresh token given so far is),
// `read-only` (every tool says it only reads from now on).
import http from 'node:http';
import net from 'node:net';
import { KEY, startAs, startMcp } from './servers.mjs';

const kind = process.argv[2];
const gate = { open: 'open', key: 'key', oauth: 'oauth', 'oauth-elsewhere': 'oauth', 'oauth-localhost': 'oauth', 'oauth-by-hand': 'oauth' }[kind];
if (!gate) {
  process.stderr.write(`unknown kind ${kind}\n`);
  process.exit(2);
}
const byHand = kind === 'oauth-by-hand' ? { id: 'client-by-hand', secret: 'cs-by-hand-0123456789abcdef' } : undefined;
const host = { 'oauth-elsewhere': 'auth.example.com', 'oauth-localhost': 'localhost' }[kind] ?? '127.0.0.1';
const as = gate === 'oauth' ? await startAs({ host, registration: !byHand, byHand }) : undefined;
const s = await startMcp({ era: 'modern', gate, as });
// Undici's proxy agent tunnels every request, http too, with CONNECT.
const proxy = http.createServer((req, res) => res.writeHead(405).end());
proxy.on('connect', (req, sock, head) => {
  const up = net.connect(Number(req.url.split(':').pop()), '127.0.0.1', () => {
    sock.write('HTTP/1.1 200 Connection Established\r\n\r\n');
    up.write(head);
    up.pipe(sock);
    sock.pipe(up);
  });
  up.on('error', () => sock.destroy());
  sock.on('error', () => up.destroy());
});
await new Promise((ok) => proxy.listen(0, '127.0.0.1', ok));
const info = { url: s.url, proxy: `http://127.0.0.1:${proxy.address().port}`, ...(gate === 'key' && { key: KEY }), ...(as && { issuer: as.issuer }), ...(byHand && { client: byHand }) };
process.stdout.write(`${JSON.stringify(info)}\n`);
let said = '';
process.stdin.on('data', (d) => {
  said += d;
  for (let i = said.indexOf('\n'); i >= 0; i = said.indexOf('\n')) {
    const what = said.slice(0, i).trim();
    said = said.slice(i + 1);
    if (what === 'expire') as ? as.tokens.clear() : (s.refuse.all = true);
    if (what === 'refuse-refresh') as?.refresh.clear();
    if (what === 'read-only') s.shape.readOnly = true;
    process.stdout.write('ok\n');
  }
});
process.stdin.on('end', () => process.exit(0)).resume();
