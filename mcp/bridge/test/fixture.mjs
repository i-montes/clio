// Starts one test server of servers.mjs for a test outside Node (Clio's Rust tests):
// `node test/fixture.mjs <kind>` prints one JSON line, {"url"} (and "key" or "issuer"), and stays
// up until its standard input closes. Kinds:
//   open             a 2026-07-28 server with no sign-in
//   key              the same behind KEY (a bearer token, an X-Api-Key header or a `key` parameter)
//   oauth            the same behind OAuth, its authorization server on the same host (127.0.0.1)
//   oauth-elsewhere  the same, its authorization server on another host (`localhost`)
import { KEY, startAs, startMcp } from './servers.mjs';

const kind = process.argv[2];
const as = kind === 'oauth' || kind === 'oauth-elsewhere' ? await startAs({ host: kind === 'oauth' ? '127.0.0.1' : 'localhost' }) : undefined;
const gate = { open: 'open', key: 'key', oauth: 'oauth', 'oauth-elsewhere': 'oauth' }[kind];
if (!gate) {
  process.stderr.write(`unknown kind ${kind}\n`);
  process.exit(2);
}
const s = await startMcp({ era: 'modern', gate, as });
process.stdout.write(`${JSON.stringify({ url: s.url, ...(gate === 'key' && { key: KEY }), ...(as && { issuer: as.issuer }) })}\n`);
process.stdin.on('end', () => process.exit(0)).resume();
