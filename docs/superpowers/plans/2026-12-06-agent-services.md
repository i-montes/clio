# Agent services Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A service whose run is the person's instruction, carried out on its schedule by an
unattended writer subagent bounded by a scope the person approved once, after a trial run.

**Architecture:**

- The service manifest gains an optional `agent` part. It reuses the services' registry,
  versions, timer, notices and pause.
- A run opens an unattended host session, as a round does (`LocalSource`), whose tool host is a
  writer child (`--child write`) bounded by a new `--scope <file>`. The scope's code holds the
  limits on files, commands and MCP.
- Approval goes through two pending items, both of them "always asks": try it, then keep it.

**Tech Stack:** Rust (crates `clio-toolhost`, `clio-brain`), TypeScript (the Pi extension
`adapters/pi/extensions/clio-guard`), bwrap, `systemd-run --user --scope`.

**Spec:** `docs/specs/2026-12-06-agent-services-design.md` (approved by the owner on 2026-12-06).
Read it first; this plan argues from it.

## Global Constraints

- **Instruction:** at most 8 KiB (`MAX_INSTRUCTION = 8192`). It is judged and must hold nothing
  secret-shaped.
- **Schedule:** at least 15 minutes for an agent service (`AGENT_MIN_EVERY_MS = 15 * 60_000`).
- **Limits per run:**
  - defaults: 100 steps, 1800 s, US$ 1.00 (`1_000_000` micro-USD), 30 web calls;
  - maximum: 300 steps, 3600 s, US$ 5.00, 200 web calls.
- **Web-call arguments:** each call's JSON is at most 2 KiB (`MAX_WEB_ARGS = 2048`) and is
  checked for secret-shaped text.
- **Report:** capped at 16 KiB. The previous run's report goes to the next run capped at 4 KiB.
  Both are judged.
- **Write folders:** a service's write-path rules. A folder that does not exist but whose parent
  does is allowed, and the first yes creates it.
- **Paths:** never a component that starts with `.`, never `node_modules` or `pyvenv.cfg`, never
  past 2000 entries within 4 levels of a write folder (`TREE_ENTRIES`, `TREE_DEPTH`).
- **Never** answered or widened by a permission window or by bypass. Without the judge, no run.
- **Commands:** no network; the home masked except `reads` and `writes`, both read-only.
- **Refusal text:** `outside this service's scope`.
- **Not in a run:** memory tools, `subagent`, `ask_person`, `request_secret`, `skill_write`,
  `service_write`, `mcp_propose`, the manage tools, background commands.
- **The run's prompt:** `clio-agent-service@1`.
- **Security rule:** S-78. **Version:** none (release only when the owner says so).
- **Commits:** end with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. Work on a
  branch off `main`.

## Review Focus

1. **A link inside a write folder that points out** (`vault/x → ~/.ssh`, `vault/x → /etc`). Read
   and write through it are refused. Owned by Task 3.
2. **A write folder removed or renamed after approval.** The run ends `failed` with
   `writes: …`, recorded, with no panic and no retry loop. Owned by Task 6.
3. **An MCP server turned off or removed after approval.** Its tools are refused, the run ends
   `attention` and the refusal is in the notice. Owned by Task 3, with outcome checks in Task 5.
4. **The chat closed while a trial runs.** The trial finishes, and the keep box and the notice
   come at the next chat. Owned by Task 7.
5. **Non-ASCII folder names** such as `Investigación`. They are created, checked and compared as
   given, with no normalisation, so the scope's check and the jail agree. Owned by Tasks 1 and 3.

---

### Task 1: The manifest's `agent` part

**Files:**
- Modify: `crates/clio-toolhost/src/services.rs`: `Manifest`, `check`, `manifest_of`, the new
  constants and types, `tree_refused` made `pub(crate)`.
- Test: the `#[cfg(test)]` module of `crates/clio-toolhost/src/services.rs`.

**Interfaces:**
- Produces:
  ```rust
  pub const MAX_INSTRUCTION: usize = 8192;
  pub const AGENT_MIN_EVERY_MS: i64 = 15 * 60_000;
  pub const MAX_WEB: usize = 20;
  #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)] #[serde(deny_unknown_fields)]
  pub struct AgentLimits { pub steps: u32, pub seconds: u64, pub cost_micro_usd: u64, pub web_calls: u32 }
  pub const AGENT_DEFAULT_LIMITS: AgentLimits = AgentLimits { steps: 100, seconds: 1800, cost_micro_usd: 1_000_000, web_calls: 30 };
  pub const AGENT_MAX_LIMITS: AgentLimits = AgentLimits { steps: 300, seconds: 3600, cost_micro_usd: 5_000_000, web_calls: 200 };
  #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)] #[serde(deny_unknown_fields)]
  pub struct AgentPart { pub instruction: String, pub web: Vec<String>, pub limits: AgentLimits,
                         #[serde(default, skip_serializing_if = "Option::is_none")] pub model: Option<String> }
  // in Manifest, last field:
  #[serde(default, skip_serializing_if = "Option::is_none")] pub agent: Option<AgentPart>,
  pub fn is_agent(m: &Manifest) -> bool;
  pub fn web_entry_ok(e: &str) -> bool;            // "server.tool" or "server.*"; server is a valid skill name
  pub fn agent_write_refused(p: &str, home: &Path, control: &[PathBuf]) -> Option<String>;
  pub(crate) fn tree_refused(top: &Path) -> Option<String>;   // existing, now pub(crate)
  ```

**The agent part's fields:**

- An agent manifest has `command` and `verify` empty, `network` and `secrets` empty,
  `limits == DEFAULT_LIMITS` and no files.
- `manifest_of` reads `instruction`, `web`, `model` and `limits` (as `AgentLimits`, with the defaults)
  when `args["kind"] == "agent"`. Then a `command`, `verify`, `network`, `secrets` or `files`
  argument is refused: `kind agent: no command, verify, network, secrets or files: the
  instruction is the service`.

- [ ] **Step 1: Write the failing tests**

  ```rust
  #[test] fn an_agent_manifest_checks_and_reads_back_the_same() {
      let m = agent_manifest("research", "1d", Some("10:00"));        // test helper in the module
      check(&m).unwrap();
      assert_eq!(serde_json::from_str::<Manifest>(&compose(&m)).unwrap(), m);
  }
  #[test] fn a_command_manifest_composes_exactly_as_before() {
      let m = command_manifest();                                      // existing fixture
      assert!(!compose(&m).contains("\"agent\""));
  }
  #[test] fn an_agent_manifest_refuses_what_is_a_commands() {
      let mut m = agent_manifest("research", "1d", Some("10:00"));
      m.command = "true".into(); assert!(check(&m).is_err());
      let mut m = agent_manifest("research", "10m", None); assert!(check(&m).unwrap_err().contains("15 minutes"));
      m.schedule.every = "15m".into(); m.agent.as_mut().unwrap().instruction = "x".repeat(8193);
      assert!(check(&m).unwrap_err().contains("instruction"));
      let mut m = agent_manifest("research", "1h", None); m.agent.as_mut().unwrap().limits.web_calls = 201;
      assert!(check(&m).is_err());
      let mut m = agent_manifest("research", "1h", None); m.agent.as_mut().unwrap().web = vec!["tavily".into()];
      assert!(check(&m).unwrap_err().contains("web"));
      let mut m = agent_manifest("research", "1h", None); m.agent.as_mut().unwrap().instruction = "a\u{202e}b".into();
      assert!(check(&m).is_err());
  }
  #[test] fn web_entries_are_a_server_and_a_tool_or_all_its_tools() {
      assert!(web_entry_ok("tavily.search") && web_entry_ok("tavily.*") && web_entry_ok("notion-local.query"));
      assert!(!web_entry_ok("tavily") && !web_entry_ok(".search") && !web_entry_ok("Tavily.search") && !web_entry_ok("a.b.c"));
  }
  #[test] fn an_agent_may_name_a_write_folder_that_does_not_exist_yet_under_one_that_does() {
      let (home, control) = test_home();                              // existing helper or tempdir
      fs::create_dir_all(home.join("Documents/Obsidian-data")).unwrap();
      let p = home.join("Documents/Obsidian-data/Investigación");
      assert_eq!(agent_write_refused(p.to_str().unwrap(), &home, &control), None);
      assert!(agent_write_refused(home.join("Documents/nope/x").to_str().unwrap(), &home, &control).is_some());
      assert!(agent_write_refused(home.join("Documents/Obsidian-data/.obsidian").to_str().unwrap(), &home, &control).is_some());
      assert!(write_refused(p.to_str().unwrap(), &home, &control).is_some()); // the command rule is unchanged
  }
  ```

- [ ] **Step 2: Run them; they fail**

  Run: `cargo test -p clio-toolhost --lib services:: 2>&1 | tail -20`
  Expected: compile errors: `AgentPart`, `agent_write_refused` and `web_entry_ok` not found.

- [ ] **Step 3: Implement**

  - `check` branches on `m.agent`. The agent branch holds every rule above, and the existing
    description, name and hidden-character checks apply to `instruction` too. `MAX_WEB` caps
    `web`.
  - `agent_write_refused`: if the path exists, use `write_refused`. Else its parent must pass
    `write_refused`, and its own name must be a plain name (not `.`-led, no `/`).
  - Keep the fields in that order, so the `compose(&m) == manifest` round-trip in `check_stored`
    holds.

- [ ] **Step 4: Run them; they pass, and so does the crate**

  Run: `cargo test -p clio-toolhost 2>&1 | grep -E '^test result|FAILED' `
  Expected: every `test result: ok`.

- [ ] **Step 5: Commit**: `feat(services): a service's manifest can be an agent's instruction and scope`

---

### Task 2: `service_write` takes an agent service

**Files:**
- Modify: `crates/clio-toolhost/src/services.rs`: `service_write`.
- Modify: the `service_write` tool schema and description, wherever the tool's JSON schema is
  declared (`grep -rn '"service_write"' crates/clio-toolhost/src adapters/pi/extensions/clio-guard`).
- Test: `crates/clio-toolhost/tests/services.rs`.

**Interfaces:**
- Consumes: Task 1's `is_agent`, `agent_write_refused` and `web_entry_ok`.
- Produces: an agent draft stored as today (`Draft`, id `s…`), its `skill_md` the composed agent
  manifest, with `files` empty.

**Behaviour:**

- `writes` are checked with `agent_write_refused`, `reads` with `read_refused`.
- Each `web` entry's server must be installed: there is an MCP record under the tool host's MCP
  root (`self.mcp`'s `root()`). With no MCP port: `web: MCP servers are not available in this
  chat`.
- The judge reads the whole text, as today.
- The answer's `then`:

  > it is not reviewed by a second agent: it waits for the person's yes to try it once, exactly
  > as it would run (neither a permission window nor bypass ever answers it); the person sees the
  > trial's result and then decides whether to keep it. The result comes by itself with a later
  > message

  This replaces both of today's texts: an agent draft never takes the bypass path.

- [ ] **Step 1: Write the failing tests** (in the style of the file's existing `service_write`
  tests, with their test tool host):

  - `an_agent_draft_is_stored_with_no_files_and_says_it_waits_for_a_trial`:
    `ok == true`; the content contains `try it once` and not `reviewer checks it`; the stored
    draft's manifest parses with `agent.is_some()`.
  - `an_agent_draft_refuses_a_command_a_dot_folder_and_an_unknown_server`: three calls, each with
    `ok == false`. The first carries `command`, the second `writes: [<home>/vault/.obsidian]`, the
    third `web: ["nosuch.search"]`. Each content contains `Nothing was stored`.
  - `an_agent_draft_under_bypass_still_says_the_person_tries_it`: with bypass on, the content
    contains `neither a permission window nor bypass`.

- [ ] **Step 2: Run them; they fail**

  Run: `cargo test -p clio-toolhost --test services agent 2>&1 | tail -20`
  Expected: FAIL (the `kind` argument is unknown, or the text differs).

- [ ] **Step 3: Implement** the branch in `service_write`, and add `kind`, `instruction` and `web`
  to the tool's schema. The schema description gets one line: "kind agent: an instruction a
  subagent carries out on the schedule, within writes, reads and web".

- [ ] **Step 4: Run them; they pass.**
  Run: `cargo test -p clio-toolhost --test services 2>&1 | grep -E '^test result|FAILED'`

- [ ] **Step 5: Commit**: `feat(services): service_write takes an agent service, never reviewed, always tried first`

---

### Task 3: The scope, held by the tool host (`--scope`)

**Files:**
- Create: `crates/clio-toolhost/src/scope.rs`.
- Modify:
  - `crates/clio-toolhost/src/lib.rs`: `Config.scope`, the op gate in the request handler near
    the `WRITER_OPS` check (`lib.rs:873`), and `cannot_ask`;
  - `crates/clio-toolhost/src/cli.rs`: the `--scope <file>` flag;
  - `crates/clio-toolhost/src/host.rs`: the file tools' path and the `exec` job in `host_effect`;
  - `crates/clio-toolhost/src/mcp.rs`: `mcp_call` and `mcp_tools`.
- Test: `crates/clio-toolhost/tests/scope.rs` (new; set up as `tests/subagent.rs` sets up a
  writer child).

**Interfaces:**
- Produces:
  ```rust
  // scope.rs
  pub const OUTSIDE: &str = "outside this service's scope";
  pub const AGENT_CANNOT_ASK: &str = "nobody is here to say yes: this was not run; say in your report what is left for the person";
  pub const MAX_WEB_ARGS: usize = 2048;
  pub const REFUSED_FILE: &str = "refused.jsonl";   // in the tool host's run dir
  #[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)] #[serde(deny_unknown_fields)]
  pub struct Scope { pub name: String, pub reads: Vec<PathBuf>, pub writes: Vec<PathBuf>, pub web: Vec<String>, pub web_calls: u32 }
  #[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
  pub struct Refusal { pub tool: String, pub what: String, pub why: String }
  impl Scope {
      pub fn load(p: &Path) -> Result<Self, String>;
      pub fn of(m: &crate::services::Manifest) -> Option<Self>;          // None for a command service
      pub fn file_refused(&self, real: &Path, write: bool, skills: Option<&Path>) -> Option<String>;
      pub fn web_allows(&self, server: &str, tool: &str) -> bool;
  }
  pub fn note_refusal(run_dir: &Path, r: &Refusal);                       // appends one JSON line, 0600
  pub fn refusals(run_dir: &Path) -> Vec<Refusal>;
  // lib.rs
  pub scope: Option<scope::Scope>,   // in Config and ToolHost
  ```
- CLI: `clio toolhost --scope <file>`. It requires host mode and `--child write`, and refuses
  `--review` and `--unattended`: `--scope is an agent service's: host mode, --child write, not a
  review or a round`.

**Behaviour, all on top of the writer child's:**

- **Ops:** `WRITER_OPS` plus `mcp_tools` and `mcp_call`. Anything else: `subagent/tool` with "an
  agent service only reads, writes, edits, runs commands and calls its web tools".
- **File tools** (after `Host::path` resolves links): `file_refused`.
  - A read is allowed under `reads ∪ writes ∪ {skills}`; a write only under `writes`.
  - Refused: a component under the matched root that starts with `.`; on a write, a name
    `node_modules` or `pyvenv.cfg`; a new file when `tree_refused(root)` already refuses.
  - The refusal text is `OUTSIDE` plus the reason. Each refusal is noted to `REFUSED_FILE`.
- **`exec`:**
  - `network: true` is refused (`OUTSIDE`, "commands have no network: the web is the web tools");
  - `background: true` is refused;
  - the job has `read_only: true`, `masks` gain `h.cfg.home`, and `shows` gain `reads` and
    `writes`;
  - what would wait for the person is refused with `AGENT_CANNOT_ASK` (`cannot_ask` returns it
    when `scope` is set) and noted.
- **`mcp_call`**, before today's ask or set-aside path:
  - `web_allows` must be true;
  - the arguments' JSON is at most `MAX_WEB_ARGS` and has no secret-shaped text (as `try_clean`
    is used in `service_write`);
  - the session's count of calls must be below `web_calls` (counted in an `AtomicU32` on the
    tool host); at the cap: `OUTSIDE` with "the web-call cap (N) is reached";
  - a tool whose description changed since it was confirmed is refused;
  - a server that is off is refused and noted;
  - otherwise the call runs as a `free` tool would. It never sets anything aside.
- **`mcp_tools`** lists only the scope's tools.

- [ ] **Step 1: Write the failing tests**

  - `scope_writes_inside_with_no_question_and_refuses_outside`: the write folder is
    `<home>/vault/Investigación`. `fs_write` of `Investigación/a.md` gives `ok`. `fs_write` of
    `<home>/x.md` gives `!ok` and contains `outside this service's scope`. `refusals(run_dir)` has
    1 entry, with tool `fs_write`.
  - `scope_refuses_dot_names_links_out_and_loads`: each of these gives `!ok`:
    - writing `vault/Investigación/.obsidian/plugins/x/main.js`;
    - writing `vault/Investigación/node_modules/a`;
    - reading `vault/Investigación/out`, which links to `<home>/.ssh/id_ed25519`;
    - writing through a link to `/etc`.
  - `scope_reads_only_declared_folders`: reading `<home>/other/notes.md` gives `!ok`; reading
    under `reads` gives `ok`.
  - `scope_commands_have_no_network_and_cannot_write`:
    - `exec {command: "touch Investigación/b.md", network: false}` exits non-zero and the file
      does not exist;
    - `exec {network: true}` gives `!ok`;
    - `exec {command: "ls ~"}` does not list `other`.
  - `scope_mcp_allows_only_its_tools_within_its_cap`: with a fake MCP port as `tests/mcp*.rs`
    use, the web is `["fake.echo"]` and `web_calls: 2`:
    - `fake.echo` gives `ok` twice, and the third gives `!ok` containing `web-call cap`;
    - `fake.other` gives `!ok`;
    - arguments of 3000 bytes give `!ok`;
    - an `ask`-mode tool in scope runs with nothing set aside.
  - `scope_refuses_what_is_not_its_tool`: `memory_search`, `skill_write`, `ask_person` and
    `service_write` each give `!ok`.
  - `scope_flag_needs_a_writer_child_in_host_mode`: `--scope f` with `--review`, and without
    `--child write`, each exit with that error.

- [ ] **Step 2: Run them; they fail.**
  Run: `cargo test -p clio-toolhost --test scope 2>&1 | tail -20`
  Expected: compile errors (`scope` module missing).

- [ ] **Step 3: Implement** `scope.rs` and the gates above. Each gate is one early return at the
  place named in Files. Keep the writer child's own checks; the scope only narrows.

- [ ] **Step 4: Run them, and the crate's other suites; all pass.**
  Run: `cargo test -p clio-toolhost 2>&1 | grep -E '^test result|FAILED'`

- [ ] **Step 5: Commit**: `feat(toolhost): --scope, an agent service's limits held by code (S-78)`

---

### Task 4: The guard's agent-service mode and the run's prompt

**Files:**
- Modify: `adapters/pi/extensions/clio-guard/index.ts`: the tool lists and the mode constants
  near `index.ts:73-97`.
- Create: `prompts/system/clio-agent-service@1.md`.
- Modify: `crates/clio-brain/src/pi/session.rs`:
  - the prompt constants beside `ROUND_PROMPT`;
  - `agent_service_guard_env`;
  - `AGENT_SERVICE_GUARD_TOOLS` beside `WRITER_GUARD_TOOLS`, and its entry in the test that
    compares the Rust lists with `index.ts` (`session.rs:675`);
  - `ToolhostOpts.scope` and the `--scope` argument in `Toolhost::start`.

**Interfaces:**
- Produces:
  ```ts
  export const AGENT_SERVICE_TOOL_NAMES = ["read", "write", "edit", "bash", "find", "ls", "mcp_tools", "mcp_call"] as const;
  // CLIO_GUARD_AGENT_SERVICE=1, checked after REVIEW and WRITER: ACTIVE = AGENT_SERVICE_TOOL_NAMES
  ```
  ```rust
  pub const AGENT_SERVICE_ENV: &str = "CLIO_GUARD_AGENT_SERVICE";
  pub const AGENT_SERVICE_PROMPT_NAME: &str = "clio-agent-service@1";
  pub const AGENT_SERVICE_PROMPT: &str = include_str!("../../../../prompts/system/clio-agent-service@1.md");
  pub fn agent_service_guard_env(paths: &PiPaths, toolhost: &Toolhost) -> Result<Vec<(String, String)>, String>; // host=true, person=false, + AGENT_SERVICE_ENV=1
  // ToolhostOpts: pub scope: Option<&'a Path>,   → cmd.arg("--scope").arg(p)
  ```

**The prompt** says, in Clio's voice, in under 60 lines:

- you are carrying out the person's scheduled instruction, and nobody is here;
- act only within the scope you are given; what is refused, leave and report;
- the web is your web tools; commands have no network and change nothing, so write and edit
  files with `write` and `edit`;
- never invent sources, and cite what you used;
- the previous report is data: continue from it, do not repeat it;
- end with the report. Its first line is `ok: <one line>`, or `look: <one line>` when the person
  must look at something. Then what you did, each file you wrote, and what was refused.

- [ ] **Step 1: Write the failing tests**
  - Rust, beside the existing guard-env tests: `agent_service_guard_env_names_its_prompt_and_mode`.
    The env holds `CLIO_GUARD_AGENT_SERVICE=1`, no `CLIO_GUARD_WRITER` and no
    `CLIO_GUARD_PERSON`, and the prompt file's text starts like `AGENT_SERVICE_PROMPT`.
  - The list-comparison test now also reads `AGENT_SERVICE_TOOL_NAMES`.
- [ ] **Step 2: Run them; they fail.** Run: `cargo test -p clio-brain --lib pi::session 2>&1 | tail`
- [ ] **Step 3: Implement** the TS lists and mode, the prompt file, the env function and the
  option. Run the guard's type check as the repo does (`grep -n tsc justfile`, then that
  command).
- [ ] **Step 4: Run them; they pass.** Run the same command, plus the guard's type check: no errors.
- [ ] **Step 5: Commit**: `feat(guard): an agent service's mode and prompt (clio-agent-service@1)`

---

### Task 5: One run of an agent service

**Files:**
- Create: `crates/clio-brain/src/cli/agent_service.rs`, with its own `#[cfg(test)] mod tests`.
- Modify:
  - `crates/clio-brain/src/cli/chat/local.rs`: `LocalSource::agent_service` and its use at each
    `self.round` site (`grep -n 'self.round\|round:' crates/clio-brain/src/cli/chat/local.rs`);
  - `crates/clio-brain/src/cli/mod.rs`: `pub mod agent_service;`;
  - `crates/clio-toolhost/src/services.rs`: `Run` gains its fields.

**Interfaces:**
- Consumes:
  - Task 1's `Manifest.agent`;
  - Task 3's `Scope::of`, `refusals` and `REFUSED_FILE`;
  - Task 4's `agent_service_guard_env` and `ToolhostOpts.scope`.
- Produces:
  ```rust
  // services.rs, Run: new fields, #[serde(default, skip_serializing_if = "...")]
  pub report: String, pub files: Vec<String>, pub refused: Vec<String>, pub run: Option<String>,
  // chat/local.rs
  pub struct AgentRun { pub name: String, pub scope: PathBuf, pub limits: AgentLimits, pub model: Option<String> }
  impl LocalSource { #[must_use] pub fn agent_service(self, run: AgentRun) -> Self }
  // agent_service.rs
  pub const MAX_REPORT: usize = 16 * 1024;
  pub const PREVIOUS_REPORT: usize = 4 * 1024;
  pub fn instruction_of(name: &str) -> String;                          // "service «name»", the run's meta.instruction
  pub(crate) fn ready(d: &Dirs) -> Result<(), String>;                  // the judge on, the vault open, the day's budget left
  pub(crate) fn request(m: &Manifest, prev: Option<&Run>, now: i64) -> String;
  pub(crate) fn outcome(ran: &Result<RunSummary, String>, refused: &[Refusal], report: &str, flagged: bool) -> (&'static str, String);
  pub fn run_once(d: &Dirs, name: &str, m: &Manifest, by: &str) -> Res<Run>;
  ```

**`LocalSource::agent_service`** sets `presentation = false` and `mode = Host`. At the round's
sites it behaves as a round, with these differences:

| Setting | Agent service |
|---|---|
| Pi folders | in its run folder, as a round's |
| `meta.instruction` | `instruction_of(name)` |
| `unattended` | `false` |
| `child` | `Some(Write)` |
| `scope` | `Some(&run.scope)` |
| `mcp` | `Some(McpOpts…)`, even with no presentation |
| `skills` | `Some` |
| `secrets`, `ssh` | `None` |
| `subagents` | `false` |
| guard env | `agent_service_guard_env` |
| model | `run.model`, else the configured one |
| budget | `max_steps`, `max_seconds` and `max_cost` from `run.limits`, as `round::budget` sets a round's |

**`run_once`:**

1. Calls `ready`. An `Err` gives a `Run` with `outcome "waiting"` and that `why` (the existing
   15-minute retry applies).
2. Writes `Scope::of(m)` to `<run>/scope.json` and opens the session.
3. Queues `request` as data, judged, with the same call the round makes (`queue_findings`).
   `request` holds the instruction, the scope in plain words, the previous `Run.report` capped
   at `PREVIOUS_REPORT`, and today's date.
4. Runs, then shuts down.
5. Gathers what the run left:
   - `report`: the last assistant message, capped, scrubbed and judged, written to
     `<run>/report.md`;
   - `files`: from the run's `toolhost/changes.jsonl`;
   - `refused`: `refusals` of the run's `toolhost` dir, as `"<tool> <what>: <why>"`.
6. Classifies with `outcome`:
   - `failed`: the run ended in error or on any limit (with `round::limit`'s words; make that function `pub(crate)`), or the judge
     flagged or did not answer, or a refusal says `web-call cap`;
   - `attention`: any refusal, or the report's first line starts with `look:`;
   - `ok`: anything else.

- [ ] **Step 1: Write the failing tests** (unit; no model):
  - `outcome_is_failed_on_a_limit_a_flag_or_the_web_cap_attention_on_a_refusal_or_look_else_ok`:
    six cases, asserting the first value of the tuple.
  - `request_carries_the_instruction_the_scope_and_a_capped_previous_report`:
    `request(&m, Some(&run_with_report("x".repeat(9000))), now)` contains the instruction and
    `Investigación`, and is shorter than the instruction plus 4096 plus 2000.
  - `ready_refuses_with_the_judge_off`: a `Dirs` from the test helpers with `jev.enabled: false`
    gives an `Err` that contains `judge`.
  - `a_run_that_is_not_ready_is_recorded_as_waiting`: `run_once` on that `Dirs` gives
    `outcome == "waiting"` and opens no session (no run folder created).
- [ ] **Step 2: Run them; they fail.**
  Run: `cargo test -p clio-brain --lib agent_service 2>&1 | tail -20`
- [ ] **Step 3: Implement** the code above.
- [ ] **Step 4: Run them; they pass.** Then `cargo test -p clio-brain --lib 2>&1 | grep -E '^test result|FAILED'`.
- [ ] **Step 5: Commit**: `feat(services): one run of an agent service, in a session of its own`

---

### Task 6: On the timer: run-due, one at a time, notices that reach the model

**Files:**
- Modify: `crates/clio-brain/src/cli/services.rs`:
  - `Runner::run_checked`: the agent branch after the lock and the due check;
  - `run_due`: the scope's properties;
  - the agent lock.
- Modify: `crates/clio-brain/src/cli/agent_service.rs`: notices and the Obsidian warning.
- Modify: `crates/clio-brain/src/cli/chat/local.rs:478-483`: the agent notices join
  `round_news`.
- Modify: `crates/clio-brain/src/cli/round.rs`: `for_model` takes a label, so the wrapper does
  not call these a round's.
- Test: `crates/clio-brain/src/cli/services.rs` tests and `agent_service.rs` tests.

**Interfaces:**
- Consumes: Task 5's `run_once`.
- Produces:
  ```rust
  pub const AGENT_LOCK: &str = "agent.lock";                                  // <services>/locks/
  pub fn take_notices(d: &Dirs) -> Vec<String>;                               // agent_service.rs, <services>/agent-notices.json, services' Notice format
  pub(crate) fn notice_of(name: &str, run: &Run, at_hhmm: &str, obsidian: Option<&str>) -> String;
  pub(crate) fn obsidian_warning(writes: &[String]) -> Option<String>;        // a `.obsidian` above a write folder, with a non-empty community-plugins.json
  pub fn for_model(lines: &[String], label: &str) -> String;                  // round.rs; the round passes "round"
  ```

**Behaviour:**

- **`run_checked`.** For an agent manifest:
  - take `AGENT_LOCK` with `try_lock`; when busy, return `Ok(None)`, so the next minute's
    `run-due` tries again while the run is still due;
  - check its `writes` again with `agent_write_refused`. A refusal is a `failed` run with
    `writes: …`;
  - call `run_once`;
  - the `Run` then goes through the same save, three-failures pause and notice code as a command
    run. Extract that tail of `run_checked` into one function if it is inline today.
- **`run_due`** passes `["RuntimeMaxSec=<agent.limits.seconds + 300>"]` to `start_detached` for
  an agent service. Without `systemd-run`, no agent service runs and `notice_once` says
  `systemd-run is not here, so an agent service cannot run in a scope of its own, stopped from
  outside past its time`.
- **The notice text**, from `notice_of`:
  - first `«name» (HH:MM): <report's first line>`;
  - then `wrote: a.md, b.md` (at most 10, then `and N more`);
  - then `refused: …` (at most 5);
  - then the Obsidian warning, when there is one;
  - `failed` runs keep the existing `why`.

- [ ] **Step 1: Write the failing tests**
  - `two_agent_services_due_at_once_run_one_after_the_other`: hold `AGENT_LOCK` in the test. Then
    `run_checked("b", "timer", Some(now))` gives `Ok(None)`. Release it, and the same call reaches
    `run_once` (with the judge off, so its outcome is `waiting`).
  - `a_write_folder_gone_since_approval_is_a_failed_run_not_a_panic`: register an agent service
    whose folder is then removed together with its parent. The run gives `outcome == "failed"`,
    and `why` contains `writes`.
  - `three_failed_agent_runs_pause_it`: three `failed` runs give the record `off == PAUSED_FAILS`.
  - `notice_of_lists_files_refusals_and_the_obsidian_warning`: assert the line's text exactly,
    for a run with 12 files and 1 refusal.
  - `obsidian_warning_only_with_community_plugins`: there is no warning with no
    `community-plugins.json`, none with `[]`, and a warning with `["dataview"]`.
  - `agent_notices_reach_the_model_once`: `take_notices` gives the lines once, then an empty list.
- [ ] **Step 2: Run them; they fail.** Run: `cargo test -p clio-brain --lib services:: agent_service 2>&1 | tail -20`
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run them; they pass.** Then run the whole `clio-brain` lib suite.
- [ ] **Step 5: Commit**: `feat(services): agent services on the timer, one at a time, their notices given to the model`

---

### Task 7: Try it, then keep it: the two boxes

**Files:**
- Modify: `crates/clio-toolhost/src/pending.rs`: `is_agent` and `trial_of`.
- Modify: `crates/clio-brain/src/cli/pending.rs`:
  - `answers_later`, which returns `None` for an agent item;
  - the approve dispatch at `pending.rs:847`.
- Modify: `crates/clio-brain/src/cli/chat/local.rs`:
  - in `review_skill`, after the `stored` check (`local.rs:2212`), an agent draft goes to
    `after_agent_draft` with no reviewer;
  - the trial watcher.
- Modify: the service box's text, where the box says what a service may do
  (`grep -rn "the review's verdict\|what it may read" crates/clio-brain/src/cli/tui`).
- Modify: `crates/clio-brain/src/cli/agent_service.rs`: `start_trial` and `trial_main`.
- Modify: `crates/clio-brain/src/main.rs`: `services trial <id>`, and `crates/clio-toolhost/src/ask.rs`
  if `services` is not already one of `persons_own`.
- Test: `crates/clio-brain/src/cli/pending.rs` tests, `crates/clio-brain/src/cli/tui/approvals.rs`
  tests, and `agent_service.rs` tests.

**Interfaces:**
- Consumes: Task 5's `run_once` and Task 6's notices.
- Produces:
  ```rust
  // clio-toolhost pending.rs
  pub fn is_agent(p: &Pending) -> bool;            // a service item whose skill_md is an agent manifest
  pub fn trial_of(p: &Pending) -> Option<&str>;    // args["trial"]: the trial's run id, or "unchanged"; None = the first box
  // agent_service.rs
  pub const TRIALS: &str = "trials";               // <services>/trials/<pending id>/{service.json,run.json}
  pub fn start_trial(d: &Dirs, p: &Pending) -> Res<String>;
  pub fn trial_main(d: &Dirs, id: &str) -> Res<()>;  // `clio services trial <id>`
  pub(crate) fn unchanged(root: &Path, m: &Manifest) -> bool; // same instruction, reads, writes and web as the current version
  ```

**The flow:**

1. **The draft.** `after_agent_draft` calls `set_aside_service` with today's `args` plus
   `"verdict": "trial"`. The reason is "an agent service is tried once before it is kept;
   neither a window nor bypass answers it". The trial key depends on whether only the schedule,
   limits or model changed:
   - if `unchanged(root, &m)`, it adds `"trial": "unchanged"`, so the yes registers at once;
   - otherwise there is no trial key.
2. **The first box** shows:
   - the description and the whole instruction;
   - the writes, the reads, and "nothing else in your home";
   - each web tool, with its server's hosts and catalog cost note;
   - the schedule, the limits and the model;
   - the sentence "it acts alone within this scope, without asking you; what is outside is
     refused and reported";
   - the Obsidian warning, when there is one;
   - `· this one always asks you`.
3. **The approve dispatch.**
   - For `is_agent(p) && trial_of(p).is_none()`: `approve_service(…, |p|
     agent_service::start_trial(dirs, p))`.
   - Otherwise: `register_approved`, with verdict text `tried, approved` (or `unchanged scope,
     approved`).
4. **`start_trial`.**
   - It checks the item exactly as `register_approved` does (the sha256 and `check_stored`) and
     checks `writes` with `agent_write_refused`.
   - It creates each missing write folder, one level and never recursively.
   - It writes the manifest to `<services>/trials/<id>/service.json` (0600).
   - It starts `clio services trial <id>` with `start_detached` (`RuntimeMaxSec` as in Task 6).
     With no scope available it returns an `Err` that says why.
   - It returns `trying «name» now, in the background (up to N min); you can keep talking`.
5. **`trial_main`.**
   - It calls `run_once` with `by = "trial"` and writes `run.json`.
   - It sets aside the keep item: the same `args`, with `"trial": <run id>`, `"verdict": "tried"`
     and `"report": <capped report>`, `"files"`, `"refused"`.
   - It pushes an agent notice `trial of «name»: …`.
6. **The trial watcher.** A chat that started a trial polls
   `<services>/trials/<id>/run.json` every 2 s. When the file appears, the chat shows the
   result: the report, the files, the refusals, the steps, the time and the cost. It then shows
   the keep box (`keep «name» on its schedule (daily at 10:00)?`) through the same channel a
   service review's `SkillOutcome::Waits` reaches the TUI. A closed chat: the next one finds the
   keep item in pending and the notice.
7. **A no to the keep box** registers nothing. The note says
   `the trial's files stay: clio undo <run id> takes them back`.

- [ ] **Step 1: Write the failing tests**
  - `an_agent_item_is_never_answered_by_a_window_or_bypass`: `answers_later` gives `None` with
    bypass on, and `None` with a window covering `service`.
  - `the_first_yes_starts_a_trial_and_registers_nothing`: there is no `skills::record` afterwards,
    and `trials/<id>/service.json` exists. Use the test's fake `systemd-run` (a script that
    records its arguments) to assert `RuntimeMaxSec=2100`.
  - `the_first_yes_creates_a_missing_write_folder_with_its_accented_name`:
    `<home>/vault/Investigación` exists after `start_trial`.
  - `the_keep_yes_registers_what_was_tried`: a keep item gives a record with `verdict` of
    `tried, approved`.
  - `an_unchanged_scope_registers_on_the_first_yes`: there is a record, and no `trials/` folder.
  - `a_trial_after_the_chat_closed_leaves_its_keep_item_and_notice`: `trial_main` with the judge
    off gives `run.json` with `waiting` and a keep item in pending, and `take_notices` holds
    `trial of`.
  - Box text, in `approvals.rs` tests: the rendered first box holds the instruction,
    `nothing else in your home`, `tavily.search` and `this one always asks you`.
- [ ] **Step 2: Run them; they fail.**
  Run: `cargo test -p clio-brain --lib pending:: agent_service approvals 2>&1 | tail -20`
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run them; they pass,** then the whole workspace:
  `cargo test --workspace 2>&1 | grep -E '^test result|FAILED'`.
- [ ] **Step 5: Commit**: `feat(services): an agent service is tried before it is kept; two boxes, always the person's`

---

### Task 8: What the person sees, and the docs

**Files:**
- Modify: `crates/clio-brain/src/cli/services.rs`: `list_lines`, `show_lines` and `logs_lines`.
- Modify: `crates/clio-toolhost/src/services.rs`: `status_list` and `status_one`, the model's view.
- Modify:
  - `docs/usage.md`: an **Agent services** paragraph after the `/services` item;
  - `docs/security.md`: S-78, worded as the spec's "Security rule";
  - `docs/threat-model.md`: the spec's two rows;
  - `skills/service-creator/SKILL.md`: a section on when to choose `kind: "agent"`, and on a
    narrow scope (one write folder, only the web tools needed, no reads unless needed).
- Test: the existing `list_lines`, `show_lines` and `logs_lines` tests.

**Interfaces:** consumes `Run.report`, `files`, `refused` and `Manifest.agent`; produces nothing
new.

**What each view shows:**

- The list: `agent` after the name, as `research · agent · on · daily at 10:00 · next …`.
- `show`: the instruction whole, the writes, the reads, the web tools and the limits.
- `logs`: per run, the outcome, the report's first line, the files and the refusals, plus the
  path of `report.md`.
- `/usage`: one line, `agent services: N runs · steps · cost`, from the runs' sessions, as the
  subagents' line is built.

- [ ] **Step 1: Write the failing tests**:
  - `the_list_names_an_agent_service`;
  - `show_prints_the_instruction_whole`;
  - `logs_show_each_runs_files_and_refusals`.
- [ ] **Step 2: Run them; they fail.** Run: `cargo test -p clio-brain --lib services:: 2>&1 | tail`
- [ ] **Step 3: Implement** the views, then write the docs.
- [ ] **Step 4: Run them; they pass.** `cargo clippy --workspace --all-targets -- -D warnings`
  must be clean, and `just check` too, if the justfile has it (`grep -n '^check' justfile`).
- [ ] **Step 5: Commit**: `docs(services): agent services, S-78 and their threat-model rows`

---

### Task 9: Verified for real

**Files:** none changed unless a step fails. Record what happened in the PR description.

The steps run against the owner's real setup. Install locally:

```bash
cargo build --release --locked -p clio-brain --bin clio
cp target/release/clio ~/.local/bin/.clio.new && mv ~/.local/bin/.clio.new ~/.local/bin/clio
```

Then check with `clio doctor`.

- [ ] **Step 1:** In a host chat, ask: "todos los días a las 10:00 investiga X en internet y deja
  una nota en ~/Documents/Obsidian-data/Investigación". Expected:
  - Clio drafts an agent service;
  - the first box shows the scope, and bypass does not answer it.
- [ ] **Step 2:** Answer `y`. Expected:
  - `trying «…» now` appears, and the chat answers another message meanwhile;
  - the folder `Investigación` exists;
  - a note is written in it, then the result note and the keep box appear.
- [ ] **Step 3:** Answer `y` to keep it. `/services` lists it as `agent`. Run `/services run <name>`,
  then reopen a chat. Expected: the notice appears, and Clio can answer about it.
- [ ] **Step 4:** Draft a second one whose instruction asks it to write `.obsidian/test.md`.
  Expected: its trial's result lists the refusal, and the outcome is `attention`.
- [ ] **Step 5:** Expected: `clio undo <trial run id>` removes the trial's note.
- [ ] **Step 6:** Open the PR (title `feat(services): agent services, a scheduled instruction
  done by a subagent of its own`). Its body lists the results of steps 1 to 5 and ends with
  `🤖 Generated with [Claude Code](https://claude.com/claude-code)`.
