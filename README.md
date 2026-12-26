# Clio

Autonomous personal agent. Design: [`docs/specs/`](docs/specs/). Security rules (S-01 to S-85): [`docs/security.md`](docs/security.md); threat model: [`docs/threat-model.md`](docs/threat-model.md); reporting: [`SECURITY.md`](SECURITY.md). Decisions: [`docs/decisions/`](docs/decisions/). Contributing: [`CONTRIBUTING.md`](CONTRIBUTING.md).

## Architecture

![Clio architecture: the guard is at the door](docs/clio-architecture.svg)

The guard is at the door ([ADR 0006](docs/decisions/0006-local-first-vps-optional.md), [ADR 0012](docs/decisions/0012-host-mode.md)). Clio has full use of the terminal of the machine it lives on, and the security layer is built around that instead of walling the agent in:

1. Pi, the agent harness, and the model stay in a `bwrap` jail ([ADR 0009](docs/decisions/0009-pi-runs-inside-a-jail.md)). They never see the vault, your files or Clio's data. The only credential inside is the model key, and it reaches only the model provider.
2. Every effect goes through the tool host (`clio-toolhost`), which decides each operation in code.
3. A judge (Temis, a small model that runs on your machine, so by default the text it reads goes nowhere) reads text that comes from outside before the model does, and tells it when a text tries to give the agent orders. While Temis is in training that is only an opinion and the text still arrives; `"jev": {"opinion": false}` makes the judge withhold it.
4. Four classes of action wait for your approval: delete, spend, send and control.
5. Secrets live in the vault. The model sees names, never values.
6. Everything is logged, and file changes can be undone.

Pi keeps its own sessions; Clio lists and opens them ([ADR 0007](docs/decisions/0007-pi-is-the-agent-harness.md)).

## Setup

Requires the Rust toolchain from `rust-toolchain.toml`, plus `just`, `gitleaks`, `cargo-deny` and `cargo-audit`.

```sh
just setup   # enables the secret-scanning pre-commit hook (S-43)
just check   # fmt, clippy, rule coverage (S-04: every rule needs a test or a reasoned line in `scripts/rule-coverage.exempt`)
just test
just audit   # cargo-deny and cargo-audit (S-41)
```

## Using Clio on your machine

Install with one line (Linux x86_64 and aarch64, macOS on Apple Silicon):

```sh
curl -fsSL https://github.com/i-montes/clio/releases/latest/download/install.sh | sh
```

It puts `clio` and `clio-vault` of the latest release in `~/.local/bin` (and that folder on the `PATH` of your next terminal), verified against the release's `SHA256SUMS`, and starts `clio setup`: a guided installer in Spanish or English that asks everything first, then installs the rest (bubblewrap, a private Node 22, Pi, clio-memory and its model, the vault, the model's key, the services timer, the shipped skills) and opens the chat. On a new machine it first asks where you go on: on Clio's page, where you connect the model and meet her (for your phone too, it offers to install Tailscale and shows where you sign in), or in the terminal, where it asks only for the model (besides the `sudo` moment when system packages are missing, clio-memory's own question about its cloud, and a passphrase where `systemd-creds` cannot seal one: see [`docs/usage.md`](docs/usage.md)): the vault's passphrase is generated and sealed to the machine (run `clio vault recovery` once and keep the phrase: a backup restored elsewhere needs it), and the rest, such as connecting your Google accounts, happens in your first conversation. Running `clio setup` again repairs, updates or removes an installation; `clio update` brings everything up to date and then, in a terminal, asks only the setup's questions you never answered (without one, it says how many are left, when any are); a catalog server is installed only on that yes. What it downloads and how each is checked: [`docs/security.md`](docs/security.md#what-the-installer-downloads).

By hand, from a checkout:

1. Install: `just install` (or `cargo build --release -p clio-brain -p clio-vault` and copy `target/release/clio*` to `~/.local/bin`). Then `clio init`.
2. Start the vault: `clio vault start`, or just open `clio`, which asks for the passphrase when the vault is stopped or locked. The model key lives there. To have it open by itself after a restart, seal its passphrase to this machine with `clio vault seal` (needs `systemd-creds` from systemd 256; `clio setup` asks, Yes by default); without that, it is once per boot. On a server, `loginctl enable-linger $USER` keeps the vault's runtime folder across logouts and lets a sealed vault open with nobody logged in.
3. Pick a model connector: `clio connect opencode`, `clio connect claude` or `clio connect anthropic-api`. `claude` uses your Claude subscription through the official Claude Code, which `clio pi install` brings (about 400 MB, once); with your own Claude Code on the machine, `clio connect claude --own` (or one yes in the setup) uses its session and its skills, and otherwise the token comes from `claude setup-token`; it uses your plan's quota like Claude Code, and the bridge package warns that Anthropic could change how it bills the Agent SDK. `anthropic-api` takes an Anthropic API key, billed per token.
4. Type `clio` to open the chat, or `clio run "instruction"` for one job without the interface.

`clio web` (or `/web` in the chat) opens Clio's page in your browser, on 127.0.0.1 (and on your tailnet, with Tailscale), served by a service of yours that keeps running when the chat or the ssh session closes and after a restart, and it installs as an app, drawn for the phone first: the chat by channels, what waits for your yes and the tasks (to approve or close them there), bypass, her status, the model's key, the vault, her settings and the map of her memory ([`docs/usage.md`](docs/usage.md#the-page-clio-web)).

By default Clio works in host mode ([ADR 0012](docs/decisions/0012-host-mode.md)): the agent acts on your machine, what deletes, spends, sends or touches Clio's own setup waits for your approval (`clio pending`, `clio approve <id>`, `clio reject <id>`, or the question at the end of a chat turn), and everything is logged (`clio actions`). With `--copy`, `"mode": "copy"` in `config.json`, or `clio run --workspace DIR`, it works on a copy of one project instead, and you decide what goes back with `clio diff <id>` and `clio apply <id>`. On Linux, in both modes, Pi runs inside its jail and does not start if the jail cannot be built ([ADR 0009](docs/decisions/0009-pi-runs-inside-a-jail.md)).

Clio ships with who she is. Her primordial memories (the blocks `identidad`, `reglas`, `preferencias` and `vigilancia`) go to the model with authority in every session. In the first conversation she introduces herself, asks who you are, offers to connect your accounts and tells you that bypass is on by default (`/bypass off` turns it off for good, `/bypass on` back on). You change them by talking to her: in a session that read nothing from outside she writes the change at once; in one that did, the change waits for your approval. `clio memory identity` shows them and `clio memory remember "text" --block B` writes one by hand.

Clio writes her own skills (how to do a kind of task, with a check and, if needed, scripts) with `skill_write`: the judge reads each one, a second agent reviews it, and it is registered only by your own `clio`, at once in a clean session and with your approval otherwise. `/skills` or `clio skills` lists them and turns one off, back a version or away (S-68). `clio skills add owner/repo` (a branch or a tag of it, or a folder) installs skills written elsewhere, each only on your yes at a terminal, after the judge read it. The skills you keep in `~/.agents/skills`, the folder other agents read, are judged and offered in one box when a chat opens, and load only as Clio's copy of what you approved (S-74).

Work that repeats can become a service: a program Clio writes with `service_write` that then runs by itself on a schedule, with no model, as you, the machine read-only except its own folder and the paths it declared, the network only to the hosts it declared, its secrets from the vault only for those hosts. Every service and every new version waits for your approval after the judge and the reviewer. A systemd user timer runs them, set up by your own `clio` at install and when a chat opens (`clio services disable` turns it off and keeps it off); `/services` or `clio services` lists them, shows their runs and turns one off (S-69).

Every two hours (`round.every_hours`, never in the quiet hours) the services timer also starts a round: Clio looks by herself at what you asked her to watch (your `vigilancia` block), at services and MCP servers that raised a notice and, with Google connected, at your mail and calendar (`round.connectors: false` turns that off), and leaves a short notice only when something needs you, shown the next time a chat opens. A round only reads, by code (its commands run read-only without `sudo`, what would change something is refused, what reaches out waits for your yes; of your connected apps it uses only the tools Clio's catalog names as reading, so it never writes, sends or sets anything aside), is never covered by a permission window, needs the judge on and has its own budget; what it thinks should be done it proposes in its notice. `clio round` or `/round` lists the last ones (S-71).

Clio also goes on by herself when you are not at the chat, in your own conversation and never in a new one: today, the turn a restart cut, resumed under `/bypass` by the services timer, or by the chat when you open it (twice at most). It is on while the judge is on; `clio away off` turns it off. With nobody there, what sends something out or spends money waits for your yes even under bypass, she stops for you within 30 seconds of your opening the conversation, and `clio away` lists what she did (S-81). With `/bypass` on, what her round found (a meeting in a mail that is not in your calendar, say) starts a turn of hers too, strictly judged, where an event she proposes waits for your yes unless you freed that tool (S-84). She can also set her own alarms, wakes (`wake_set`: at most 8 waiting in a conversation, 12 a day on the machine, 4 in a chain with no word of yours), that bring her back to a conversation at the time she chose, once, with a note she wrote for herself that is read as outside text (`/wakes` and `clio wakes` list and cancel them), and put one clean line on your desktop with `notify` (120 characters, six an hour, `notify-send` needed) (S-82, S-83). She leaves you ideas too (`suggest`): `/suggestions` lists them and `/start N` only puts one in your message line, to read and send as your own (at most 10 open, `/hide N` hides one for 30 days) (S-85).

Clio can also use MCP servers: npm packages at an exact version that run on your machine over standard input and output, and remote servers at an `https` address (no Python or Docker ones). Clio proposes one with `mcp_propose`, or you add one with the words of Claude Code and Codex (`clio mcp add <name> <url>`); it always waits for your approval, showing npm's facts or the remote server's address and what Clio saw of it (with a declared key Clio does not look, and the box says so), the hosts it may reach and the secrets it would hold. A remote server is reached only through Clio's own bridge, in a jail, with its key or token kept in the vault: Clio opens its sign-in or key's box on your screen herself, and you approve it in your browser or type the key there, never the model. Approved, a package is installed with no install scripts and started once without network or secrets to list its tools, then runs in a service's jail with only its own secrets; Clio calls a server through two fixed tools, and a tool that may change something asks you each time (S-70). For Google, Clio's catalog says which tools read and which act in your name: sending, replying, forwarding, a mail filter, a chat message, sharing a file, and changing, deleting or answering an event are always yours to approve, bypass or not, and so are an event with guests, a Drive file put in a folder and, with bypass too, every tool of Gmail, Calendar, Chat, Drive, Docs, Sheets and Slides it does not name that would ask (writing in Docs, Sheets and Slides included), for a server at the catalog's address (S-84).

Guide: [`docs/usage.md`](docs/usage.md).

## Layout

- The memory engine is [clio-memory](https://github.com/i-montes/clio-memory), in its own repository: Clio depends on it pinned by the commit of a release tag (`crates/clio-brain/Cargo.toml`); to move up, put the new tag's commit there (the memory file's schema only changes backward-compatibly). The same file, `~/.local/share/clio/memory.db`, is shared with any agent that uses clio-memory, such as Claude Code (`clio-memory setup claude-code`). When the `clio-memory` binary is on the `PATH`, Clio takes its vectors from the clio-memory daemon (one process per data folder, holding the only copy of the model) instead of loading the model itself; without it, it loads the model as before. The Pi tool host and the sleep still load the model themselves. To move the pin, install the `clio-memory` binary of the new tag first (`clio memory update`): Clio leaves a daemon older than its library alone (so the agents keep theirs) and loads the model itself. `clio` calls `clio_memory::private_runtime()` at start, so ONNX Runtime runs with its telemetry off.
- `crates/clio-brain` (the `clio` binary), `clio-vault`, `clio-gateway`, `clio-node`, `clio-toolhost`, `clio-contract`, `clio-triage`, `clio-trace`, `clio-core`: the working parts of Clio.
- `crates/clio-network`, `clio-policy`, `clio-diagnosis`, `apps/pwa`, `testing/fake-nodes`: placeholders for later phases.
- `adapters/models/openai_compat.py`: the model adapter `clio run` calls (OpenAI-compatible API, key in an envelope on stdin, or from `OPENCODE_API_KEY` when called with a bare request; never from a file), `adapters/models/claude_code.py` for the Claude connector (same contract; it runs the Claude Code binary, `CLAUDE_CODE_OAUTH_TOKEN`) and `adapters/models/anthropic_api.py` for the `anthropic-api` connector (`ANTHROPIC_API_KEY`).
- `adapters/pi`: the pinned Pi harness and its `clio-guard` extension. `infra/local`, `infra/vps`: host checks, backups, optional VPS draft. `testing/*`: attacks, bench, canaries, fakes, chaos, synthetic.

Platform-specific code (Linux only for now) is isolated and marked by name, never mixed into shared code. See [`docs/decisions/0002-platform-compatibility.md`](docs/decisions/0002-platform-compatibility.md).
