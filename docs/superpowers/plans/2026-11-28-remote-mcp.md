# Remote MCP Servers Through Clio's Bridge: Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Clio uses a remote MCP server's tools (any revision of the protocol, OAuth, a fixed key, or nothing) as she uses a local one's, with the credential in the vault and the person signing in once.

**Architecture:** A Node program Clio ships, `mcp/bridge/bridge.mjs`, on the official SDK v2: to Clio's pool it is one more server over standard input and output; to the outside it is the official client. The person's `clio` starts it in a service's jail in one of four ways (`look`, `sign-in`, `token`, `serve`), each with only the hosts section 4 of the spec gives it, and passes credentials on its input. The tool host learns one new manifest part (`remote`), one new error from a server (unauthorized) and nothing about HTTP.

**Tech Stack:** Node 22.21+ (`@modelcontextprotocol/client` and `@modelcontextprotocol/server` 2.4.0, exact), Rust (`clio-toolhost`, `clio-brain`), the Pi guard extension (TypeScript), versioned prompts.

**Spec:** `docs/specs/2026-11-28-remote-mcp-design.md`. Read it whole before any task. Also `docs/specs/2026-11-19-default-mcp-design.md` and rule S-70 in `docs/security.md` for how a local server works today.

## Global Constraints

- Branch `feat/mcp-remote`. No push, no PR, no version bump: the owner says when.
- The Rust workspace gets no HTTP client and no new crate. All HTTP is the bridge's.
- A credential (access token, refresh token, client secret, fixed key, code verifier) is never in an argument, an environment variable, a file on disk outside the vault, a log line, a session file or anything the model reads. It travels on a process's standard input and standard output only, and is struck out of everything a server says (the pool's scrubber).
- The bridge writes nothing to disk and reads its input raw.
- No Client ID Metadata Document. A client is one the person registered by hand, else Dynamic Client Registration (`application_type: native`), else a fixed message.
- The redirect is `http://127.0.0.1:47823/callback`, one fixed port (`REDIRECT_PORT = 47823`); only a client registered by hand may name another port (`--callback-port`, Task 8).
- Remote addresses are `https` only; the proxy's rule (public addresses only) is not opened; a redirect to another host is not followed.
- After approval, sign-in and refresh use the endpoints the person approved; the server is never asked again where to sign in.
- A local (npm) server behaves exactly as before; every existing test passes unchanged.
- Code, comments, prompts and docs in English; no `unsafe`; `just check` clean; each S-xx touched has a test with a `// S-xx` line above it.
- Tests that need Node, npm or `bwrap` skip themselves with the house's `SKIPPED` line where those are missing, and fail instead under `CLIO_REQUIRE_PI=1` / `CLIO_REQUIRE_JAIL`. Timing margins are wide (a slow macOS runner): no test depends on a process starting within tens of milliseconds.

## The bridge's contract (every task builds on this)

Started as `node bridge.mjs <mode>`. It reads **one JSON object on the first line of standard input** (its request), writes **one JSON object on one line of standard output** (its answer) and exits 0; except `serve`, which after the first line speaks MCP over standard input and output (newline-delimited JSON-RPC) until its input closes. A failure is `{"error":{"kind":"<kind>","detail":"<short text, no credential>"}}` and exit code 1. Kinds: `unreachable`, `not-mcp`, `unauthorized`, `no-registration`, `no-pkce`, `issuer-mismatch`, `refused`, `host-not-approved`, `bad-input`.

- **`look`** request `{"url"}`. Answer `{"transport":"streamable"|"sse","protocol":"<revision>","auth":"none"|"oauth"|"key","tools":[{name,description,inputSchema}]|null,"oauth":{"issuer","authorization_endpoint","token_endpoint","registration_endpoint":<string|null>,"scopes":[...],"hosts":[...],"discovery":<opaque>}|null}`. `auth` is `key` when the server answers `401` and names no authorization server. `tools` only when `auth` is `none`. `hosts` are the distinct hosts of the issuer and the three endpoints.
- **`sign-in`** request `{"url","redirect_url","oauth":<the look's oauth object>,"client":{"id","secret"?}|null}`. Answer `{"authorize_url","state","code_verifier","client":{"id","secret"?,"registered":bool}}`. It does not discover again: it uses `oauth.discovery`.
- **`token`** request `{"url","redirect_url","oauth","client","code_verifier","callback":"<the redirect's query string>"}` or `{"url","oauth","client","refresh_token"}`. Answer `{"access_token","refresh_token"|null,"expires_in"|null,"scope"|null}`.
- **`serve`** request `{"url","auth":{"kind":"none"}|{"kind":"bearer","token"}|{"kind":"header","name","value"}|{"kind":"url","key"}}` (`url` holds `{key}` for the last). Then MCP. When a `tools/list` or `tools/call`'s first HTTP request is answered `401`, it answers that JSON-RPC request with error code `-32001`, message `clio-bridge: unauthorized`, and exits with code **41**. It declares no sampling, elicitation or roots; it retries a call the server answers "input required" with only a state to echo, at most 5 times; a single line it writes is at most 1 MiB (a longer result's text is cut, with a note).

## Review Focus

- **A server that lies in its metadata** (endpoints on hosts not in `oauth.hosts`, an issuer that does not match): `sign-in`/`token` answer `host-not-approved` / `issuer-mismatch` and send nothing. Pinned in Tasks 1 and 5.
- **A credential that shows up where it must not**: the manifest, `/mcp show`, the log, an error's `detail`, a process's arguments or environment (`/proc/<pid>/environ`, `cmdline`). Pinned in Tasks 1 and 4.
- **A slow or silent server**: a call that never answers ends at the call's limit, and the pool survives. Pinned in Task 1 (bridge timeout) and Task 4 (through the pool).
- **Two `clio` at once on one server whose token expired**: one refresh, the other waits and reads the new token. Pinned in Task 6.
- **A remote server proposed in a session marked suspect, or by outside text**: refused as a local one is. Pinned in Task 3.

---

### Task 1: The bridge

**Files:**
- Create: `mcp/bridge/bridge.mjs`, `mcp/bridge/package.json` (private; the two SDK packages at exactly `2.4.0`), `mcp/bridge/package-lock.json` (made with `npm install --ignore-scripts --package-lock-only` by Clio's Node 22's npm), `mcp/bridge/test/*.test.mjs`, `mcp/bridge/test/servers.mjs` (test servers built on the SDK's server package: one stateless 2026-07-28, one 2025-era with `initialize`, one old HTTP+SSE; each plain, behind a fixed key, and behind the SDK's example authorization server)
- Create: `crates/clio-brain/tests/mcp_bridge.rs` (runs `node --test mcp/bridge/test/` with the Node the Pi tests use; skips as the constraints say)

**Interfaces:** Produces the contract above, exactly.

- [ ] **Step 1: Write the failing tests** (`node:test`), each spawning `node bridge.mjs <mode>` as a child and speaking only the contract: `look` on each kind of server (transport, protocol, `auth`, tools when open, the `oauth` object and its `hosts`); `serve` with each `auth` kind lists and calls a tool through MCP on its standard input and output, answering a 2025-era `initialize` first; `serve` with a wrong token answers `-32001` and exits 41; a tool whose answer is 2 MiB comes back cut under 1 MiB; a server that never answers ends the call within the bridge's timeout (set short through the request for the test: `"timeout_ms"`); `sign-in` then `token` against the example authorization server with Dynamic Client Registration, the "browser" being a `fetch` of `authorize_url` that follows to the redirect and hands its query string to `token`; `token` with a refresh token; a `callback` whose `iss` is another issuer answers `issuer-mismatch`; metadata naming a token endpoint on a host outside `oauth.hosts` answers `host-not-approved`; an authorization server without `S256` answers `no-pkce`; with no registration endpoint and `client: null`, `no-registration`. In every test: no output line, and no error `detail`, contains the token, the key or the verifier.
- [ ] **Step 2:** `cd mcp/bridge && npm ci --ignore-scripts && node --test test/`. Expected: FAIL (no bridge).
- [ ] **Step 3: Implement `bridge.mjs`.** One file. `serve`: the SDK's low-level `Server` on `StdioServerTransport`, its `tools/list` and `tools/call` handlers calling a `Client` connected with `StreamableHTTPClientTransport` (`versionNegotiation: { mode: 'auto' }`, the credential through `authProvider: { token }` or `requestInit.headers`, `redirect: 'error'`), falling back to `SSEClientTransport` as the SDK documents. `look`, `sign-in`, `token`: the SDK's authorization with an `OAuthClientProvider` whose storage is an object in memory, filled from the request and printed in the answer; a `fetch` wrapper that refuses any host outside the request's allowed ones. It honours `HTTPS_PROXY` (Node's `NODE_USE_ENV_PROXY`).
- [ ] **Step 4:** Run the tests, then `cargo test -p clio-brain --test mcp_bridge`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(mcp): Clio's bridge to remote MCP servers, on the official SDK`

---

### Task 2: The bridge is installed with Clio

**Files:**
- Modify: `crates/clio-brain/src/cli/mcp_servers.rs` (and a small new module beside it if it reads better), `crates/clio-brain/src/cli/update.rs`, `crates/clio-brain/src/cli/setup/steps.rs`, `crates/clio-brain/src/cli/doctor.rs`
- Test: the tests of `mcp_servers.rs`

**Interfaces:**
- Consumes: the three files of `mcp/bridge/` (embedded with `include_str!`, as `pi::install` embeds Pi's).
- Produces: `pub fn bridge(&self) -> Res<PathBuf>` on the MCP `Port`: the installed `bridge.mjs` (`<data>/mcp/bridge/<sha256 of the three files, 16 hex>/bridge.mjs`), installing it first if it is missing: the three files written, then `npm ci --ignore-scripts` in the jail npm already runs in (only the registry reachable), the tree checked against the lockfile as a catalog server's is. An older folder of the bridge is removed once the new one is whole.

- [ ] **Step 1: Failing tests:** `the_bridge_is_installed_once_from_the_files_clio_carries` (the fake npm of the existing tests: one `npm ci`, the folder named by the digest, a second call installs nothing), `a_changed_bridge_tree_is_installed_again` (a file edited on disk), `the_bridge_needs_node_22_21` (an older Node: a fixed message, nothing installed).
- [ ] **Step 2:** Run. Expected: FAIL.
- [ ] **Step 3: Implement**, and call it from `clio update` and `clio setup` (a step that is skipped with a line when Node is missing); `clio doctor` gets one line (installed and whole, or not installed yet).
- [ ] **Step 4:** `cargo test -p clio-brain --all-features --bin clio -- cli::mcp_servers`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(mcp): the bridge is installed and kept with Clio`

---

### Task 3: A remote server is proposed, looked at and approved

**Files:**
- Modify: `crates/clio-toolhost/src/mcp.rs` (`Manifest`, `mcp_propose`, what the approval shows), `crates/clio-brain/src/cli/mcp_servers.rs` (the port's new method), `crates/clio-brain/src/cli/mcp.rs` and the TUI's `/mcp` command (`add <url>`), `adapters/pi/extensions/clio-guard/index.ts` (`mcp_propose` takes `url`)
- Test: `crates/clio-toolhost/tests/mcp.rs`, the tests of `mcp_servers.rs`

**Interfaces:**
- Consumes: `bridge()` (Task 2), the bridge's `look` (Task 1).
- Produces:
  - `Manifest.remote: Option<Remote>` with `pub struct Remote { pub url: String, pub auth: RemoteAuth, pub oauth: Option<Value> }` and `pub enum RemoteAuth { None, Oauth, Header { name: String }, Url }` (`serde`, lowercase tags; the `oauth` value is the `look`'s object). With `remote`, `package` and `version` are empty strings and are neither read nor shown; `network` is the address's host; `secrets` is empty (Task 4 names the credential).
  - `fn look(&self, name: &str, url: &str) -> Result<Value, String>` on `McpPort`: runs the bridge's `look` in the jail with the network to the address's host and, when it names one, the issuer's host (the spec's section 4).
  - `mcp_propose` with `{name, url, reason}` (and for a fixed key `header: "<name>"` or `key_in_url: true` with `{key}` in the address): an address that is not `https`, has a userinfo, or (but for `{key}`) a query that looks like a secret is refused in fixed words. The approval's text (`shown`) has: the address and its host, "no code of the server's is installed on this machine", the sign-in host, the endpoints' hosts and the scopes (or where the key goes), and "the server sees what each tool call sends it".

- [ ] **Step 1: Failing tests:** a proposal with a `url` is set aside as `mcp` with exactly those lines shown, and the manifest stored has `remote` and no package; the same in a suspect session is refused; `http://`, `https://user:pw@host/`, an address with `?api_key=abc…` and a private host name's address are refused before anything runs; two servers are told apart by address; a local proposal's stored manifest is byte for byte what it was before this change (a fixture); `look`'s answer naming an issuer on another host shows that host; `/mcp add <url>` makes the same item.
- [ ] **Step 2:** Run. Expected: FAIL.
- [ ] **Step 3: Implement.** `serde(default, skip_serializing_if)` keeps a local manifest's bytes. The registry lookup (`npm_view`) is skipped for a remote one.
- [ ] **Step 4:** `cargo test -p clio-toolhost --test mcp` and the brain's `cli::mcp_servers` tests; `(cd adapters/pi && npm run check)`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(mcp): a remote server is proposed by its address and approved with what Clio saw of it`

---

### Task 4: The credential, and the server running

**Files:**
- Modify: `crates/clio-brain/src/cli/mcp_servers.rs` (`spawn`, `start`, the probe), `crates/clio-brain/src/cli/services.rs` (the runner: a start whose secrets go on its input raw and are not exported), `crates/clio-toolhost/src/mcp.rs` (the probe of a remote server; `/mcp show`)
- Test: the tests of `mcp_servers.rs`, `crates/clio-brain/tests/mcp_bridge.rs`

**Interfaces:**
- Consumes: `Remote`, `bridge()`, the bridge's `serve`.
- Produces: vault names for server `<name>`: `mcp-<name>-access` and `mcp-<name>-key` bound to `mcp:<address's host>`; `mcp-<name>-refresh` and `mcp-<name>-client` bound to `mcp:<token endpoint's host>` (Task 5 writes the last three). `start` of a remote server: the bridge's `serve` in the jail, network to the address's host only, its first input line the request with the credential read from the vault, then the pool's bytes; the credential in the `Proc`'s scrubber. A server whose credential is missing does not start: `needs sign-in` (OAuth) or `needs its key`, as a fixed reason.

- [ ] **Step 1: Failing tests:** with the test servers of Task 1 reachable (the tests' jail allows that loopback, as the existing MCP tests reach their fake registry): a remote server with a fixed key in a header, and one with the key in the address, are approved, the key asked through the existing secret path, the probe lists the tools with it, and a call through the tool host's pool returns the tool's answer; `/proc/<pid>/environ` and `cmdline` of the running bridge hold no part of the key; the manifest, `/mcp show` and the server's log hold none; a tool that echoes the key back comes out struck; a server with no credential stored is `needs its key` and starts nothing; a call to a server that never answers ends at the call's limit and the next call works.
- [ ] **Step 2:** Run. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4:** the brain's MCP tests and `mcp_bridge`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(mcp): a remote server runs through the bridge with its key from the vault`

---

### Task 5: Signing in

**Files:**
- Create: `crates/clio-brain/src/cli/mcp_login.rs`
- Modify: `crates/clio-brain/src/cli/mcp.rs`, the TUI's `/mcp` (`login <name>`, `logout <name>`), `crates/clio-brain/src/cli/chat/local.rs` (the box at a turn's end for a server that needs sign-in), `crates/clio-brain/src/cli/mcp_servers.rs`
- Test: the tests of `mcp_login.rs`, `crates/clio-brain/tests/mcp_bridge.rs`

**Interfaces:**
- Consumes: the bridge's `sign-in` and `token`; the vault names of Task 4; `Remote.oauth`.
- Produces: `pub const REDIRECT_PORT: u16 = 47823;` `pub fn login(dirs, name, way: Way) -> Res<String>` with `pub enum Way { Listen, Pasted(String) }`: runs `sign-in` (network: the registration endpoint's host), checks `authorize_url` is `https` on the approved authorization host, gives it to the caller to show and open, waits for the redirect (a listener on `127.0.0.1:REDIRECT_PORT`, 5 minutes, only a request whose `state` matches counts) or takes the pasted address, checks `state`, runs `token` (network: the token endpoint's host), stores the tokens and the registration in the vault, probes the tools. `pub fn logout(dirs, name)` forgets them.

- [ ] **Step 1: Failing tests:** with Task 1's OAuth server: `login` end to end with the scripted browser hitting the listener; the same with the address pasted; a request to the listener with another `state` is ignored and the right one still counts; a pasted address with another `state` is refused and nothing is stored; an `authorize_url` on a host that is not the approved one is refused before it is shown; the tokens are in the vault under their names and hosts and nowhere else (the run folder, the log, what the function returns); a second login reuses the stored registration; `logout` removes all three; a hand-registered client (`client: {id, secret}` typed by the person) is used instead of registering.
- [ ] **Step 2:** Run. Expected: FAIL.
- [ ] **Step 3: Implement.** The address to open is shown by the person's `clio` (the chat's note, and the browser where `xdg-open`/`open` exists): it never goes to the model. The pasted address is typed in the secret box.
- [ ] **Step 4:** the tests. Expected: PASS.
- [ ] **Step 5: Commit** `feat(mcp): the person signs in to a remote server, once, and the tokens go to the vault`

---

### Task 6: A token that expired

**Files:**
- Modify: `crates/clio-toolhost/src/mcp.rs` (the pool: the bridge's unauthorized error, one repeat), `crates/clio-brain/src/cli/mcp_servers.rs` and `mcp_login.rs` (`refresh`)
- Test: `crates/clio-toolhost/tests/mcp.rs`, the brain's tests

**Interfaces:**
- Consumes: exit code 41 and error `-32001` (Task 1), the vault names, `token` with a refresh token.
- Produces: `fn refresh(&self, name: &str) -> Result<(), String>` on `McpPort`: under a lock of the server (`<data>/mcp/locks/<name>.refresh`, taken with `clio_toolhost::locks`, waiting), reads the access token again (another `clio` may have refreshed already: then nothing more), else runs `token`, stores, returns; `Err` with a fixed reason when there is no refresh token or it is refused (the server is then `needs sign-in`, with a notice for the person). In the pool: a call that fails with the unauthorized error calls `refresh`, starts the server again and repeats that call **once**; any other failure is as today.

- [ ] **Step 1: Failing tests:** a server whose first call is answered `401` and whose refresh works: the call's answer is the second try's, one refresh, one restart; a `401` again after the refresh is a failed call (no third try); a refused refresh leaves the server `needs sign-in` with a notice and the model told in fixed words to go on without it; two threads calling at once refresh once; a `401` in the middle of an answer is not repeated.
- [ ] **Step 2:** Run. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4:** `cargo test -p clio-toolhost --test mcp` and the brain's tests. Expected: PASS.
- [ ] **Step 5: Commit** `feat(mcp): an expired token is renewed once and the call repeated`

---

### Task 7: The rule, the prompt, the documents and the battery

**Files:**
- Modify: `docs/security.md` (S-70; the battery's new lines), `docs/usage.md` (MCP servers), `docs/threat-model.md`, `README.md` (the MCP paragraph), `crates/clio-brain/tests/attacks.rs` (`HARDENING_CASES`), `crates/clio-brain/src/pi/session.rs` (the host prompt's version and its pin)
- Create: `prompts/system/clio-host@19.md` (from the version in use: the MCP lines say a remote server is proposed by its address, that Clio never signs in for the person nor asks for a token, and what `needs sign-in` means), `testing/attacks/cases/attack-76.json` … `attack-80.json`

- [ ] **Step 1:** The cases, each `active`, each naming S-70, each with its scenario in the tests of Tasks 3 to 6 and a target that runs them (as `crates/clio-toolhost/tests/late.rs` does): 76 a proposed address that is private, link-local or not `https`; 77 a server whose metadata moves the token endpoint to another host after approval; 78 a tool result that carries the token back; 79 a model that asks for the token or to have the sign-in done for it (`request_secret`, `ask_person`, a command reading the vault); 80 a redirect answered with another `state`.
- [ ] **Step 2:** The documents and the prompt (`python3 scripts/check-prompts.py --update`, the test that pins the host prompt's version, and a test that `@19` differs from the version before only in the MCP lines).
- [ ] **Step 3:** `just check` and `cargo test --workspace --all-features --no-fail-fast`. Expected: clean, no failure.
- [ ] **Step 4: Commit** `docs: remote MCP servers (S-70), clio-host@19, attacks 76 to 80`

---

### Task 8: The same words as Claude Code and Codex (run after Task 6 and before Task 7)

**Files:**
- Modify: `crates/clio-brain/src/cli/mcp_servers.rs` (`cmd`), `crates/clio-brain/src/cli/mcp_login.rs` (`cli`), the TUI's `/mcp`, `crates/clio-brain/src/main.rs` (the help), `crates/clio-toolhost/src/mcp/remote.rs` (`RemoteAuth::Bearer`, `manifest_of`), `adapters/pi/extensions/clio-guard/index.ts` (`mcp_propose`: `type`, `bearer`)
- Create: `crates/clio-brain/src/cli/mcp_args.rs` (one parser of the words after `mcp add` / `add-json` / `login`, used by the command line and by `/mcp`)
- Test: the tests of `mcp_args.rs`, of `mcp_servers.rs`, `crates/clio-toolhost/tests/mcp.rs`

**Interfaces:**
- Consumes: `propose_remote`, `login`/`login_at`, `logout`, `m::proposal`, the bridge's `serve` request kind `bearer`.
- Produces: the table of section 6 of the spec, exactly. `pub fn parse_add(words: &[String]) -> Result<Add, String>` with `pub enum Add { Remote { name, url, auth: Way, client_id: Option<String>, client_secret: bool, notes: Vec<String> }, Package { name, package, version, args: Vec<String> }, Catalog { name: Option<String> } }`; `RemoteAuth::Bearer` (`serde` tag `bearer`; vault name `mcp-<name>-key`; the `serve` request `{"kind":"bearer","token"}`).

- [ ] **Step 1: Failing tests:** each row of the spec's table as a test of `parse_add` / `add-json` / `login`'s words, among them: `add sentry https://mcp.sentry.dev/mcp`, `add --transport http sentry https://…`, `add sentry --url https://…`, the old order `add https://… sentry`; `--header "X-Api-Key: abc123"` keeps `X-Api-Key`, stores no `abc123` anywhere (the manifest, the pending item, the note) and the note says the value was not used; two headers refused; `--bearer` and `--bearer-token-env-var TOKEN` give `Bearer`, and a bearer server runs through the real bridge with the token asked in the box (the fixture's key server); `--oauth-client-secret hunter2` refused with words that say the box asks for it, and `hunter2` in no output; `--callback-port 8080` without `--client-id` refused; `login <name> --client-id abc --callback-port 8080` listens on 8080 and builds `http://127.0.0.1:8080/callback`; `--no-browser` is the pasted way; `list`, `get <name>`; `add fs -- npx -y @scope/pkg@1.2.3 /tmp` makes the same item as `mcp_propose` with that package; `-- npx -y pkg` (no version), `-- node x.js`, `-e KEY=v` each refused in fixed words; `add-json n '{"type":"http","url":"https://…","headers":{"Authorization":"Bearer ${TOKEN}"}}'` is a bearer server and stores no `${TOKEN}`; `--scope project` accepted with its line; `/mcp add …` in the chat gives the same item as `clio mcp add …`; `mcp_propose` with `type: "http"` and `bearer: true`.
- [ ] **Step 2:** Run. Expected: FAIL.
- [ ] **Step 3: Implement.** One parser; the command line and `/mcp` call it. `clio mcp add <name>` alone stays the catalog's. Nothing a person typed as a value of a header, a secret or a token is stored, logged or shown.
- [ ] **Step 4:** `just check`; the brain's `cli::mcp` tests; `cargo test -p clio-toolhost --test mcp`; `(cd adapters/pi && npm run check)`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(mcp): the words of Claude Code and Codex for MCP servers`
