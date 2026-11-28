# Commands That Live As Long As Asked: Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A host-mode command with no limit runs until it ends, a background command starts at the first try in a reopened conversation, and Clio stops handing steps back to the person.

**Architecture:** Three independent changes. The session's tool host service empties its `jobs` folder at start. The guard extension's host-mode `bash` takes `max_seconds` and drops `timeout`, so the Claude bridge's injected `timeout: 120` lands in a field nobody reads. A new host prompt version (`clio-host@18`) names `max_seconds` and adds the rule on doing the work herself.

**Tech Stack:** Rust (`clio-toolhost`, `clio-brain`), TypeScript (Pi extension `clio-guard`), versioned Markdown prompts.

**Spec:** `docs/specs/2026-11-28-background-commands-design.md`

## Global Constraints

- Branch `fix/background-commands`. No push, no PR, no version bump: the owner says when there is a new version.
- Copy mode is untouched: its `bash` keeps `timeout` and its 120 s.
- The tool host's own argument stays `timeout` (the wire between the extension and the host).
- A published prompt is never edited: `clio-host@17.md` stays byte for byte; the change is `clio-host@18.md`.
- Code, comments, prompts and docs in English.
- No security rule changes. The PR's **Rules** section says "none".
- `ToolHost::new` must not touch `<run_dir>/jobs`: a second `ToolHost` is built over a live session's folder by `crates/clio-brain/src/cli/pending.rs`.

## Review Focus

- **`max_seconds` that is not a plain positive integer** (0, negative, 0.4, a string): 0, negative and non-numbers mean no limit; a fraction rounds up. Pinned in Task 2's test (`0` and `0.4`).
- **A call with both `timeout` and `max_seconds`**: `max_seconds` wins, `timeout` is dropped. Pinned in Task 2's test.
- **`jobs` is not a folder at start** (a file left there): the service still says READY. Pinned in Task 1's test.
- **A second `ToolHost` on a live session's folder** (an approval): the running command's output file stays. Pinned in Task 1's test.
- **Copy mode under the same extension**: `timeout` still limits a command. Already pinned by `crates/clio-brain/tests/pi_stack/stack.rs` (the `"timeout": 20` call of attack 48); it must pass unchanged.

---

### Task 1: The session's tool host starts with an empty jobs folder

**Files:**
- Modify: `crates/clio-toolhost/src/jobs.rs` (the removal inside `stop_jobs`, near line 440)
- Modify: `crates/clio-toolhost/src/cli.rs` (`run_with`, just before `ToolHost::new(cfg)`, near line 263)
- Test: `crates/clio-toolhost/tests/toolhost.rs`, `crates/clio-toolhost/tests/host.rs`

**Interfaces:**
- Produces: `pub(crate) fn remove_outputs(run_dir: &Path)` in `jobs.rs`: removes `<run_dir>/jobs`, says nothing when it is missing, writes one line to standard error on any other failure, never panics.

- [ ] **Step 1: Write the failing tests**

In `tests/toolhost.rs`, factor the spawn of `the_binary_serves_and_stops_when_its_parent_lets_go` into `fn binary(r: &Path, socket_dir: &Path) -> (std::process::Child, String)` (same arguments, returns the child and the socket path read from the `READY` line), use it there, and add:

```rust
/// A session that ended badly leaves its jobs' files; the next service must not trip on them.
#[test]
fn the_binary_starts_with_an_empty_jobs_folder_whatever_was_left_there() {
    for file_not_folder in [false, true] {
        let t = tempfile::tempdir().unwrap();
        let r = t.path().canonicalize().unwrap();
        std::fs::create_dir(r.join("work")).unwrap();
        std::fs::create_dir(r.join("run")).unwrap();
        let jobs = r.join("run/jobs");
        if file_not_folder {
            std::fs::write(&jobs, "x").unwrap();
        } else {
            std::fs::create_dir(&jobs).unwrap();
            std::fs::write(jobs.join("j1.log"), "old").unwrap();
        }
        let (mut child, sock) = binary(&r, &private_dir(&t));
        assert!(Path::new(&sock).exists());
        assert_eq!(jobs.exists(), file_not_folder, "a file is left, with a line on stderr");
        drop(child.stdin.take());
        assert!(child.wait().unwrap().success());
    }
}
```

In `tests/host.rs`:

```rust
/// An approval builds a second host over the session's folder while its commands run.
#[test]
fn a_second_host_on_the_same_run_folder_leaves_a_commands_output_alone() {
    let e = env();
    let file = e.run.join("jobs/j1.log");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "live").unwrap();
    let _second = ToolHost::new(cfg(&e.r)).unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "live");
}
```

- [ ] **Step 2: Run them**

Run: `cargo test -p clio-toolhost --test toolhost the_binary_starts -- --nocapture` and `cargo test -p clio-toolhost --test host a_second_host`
Expected: the first FAILS (`jobs` still exists with `j1.log`); the second PASSES already (it pins today's behaviour).

- [ ] **Step 3: Implement**

`remove_outputs(run_dir)` in `jobs.rs` holds the `remove_dir_all` and its two branches that `stop_jobs` has today; `stop_jobs` calls it. `run_with` in `cli.rs` calls `crate::jobs::remove_outputs(&cfg.run_dir)` right before `ToolHost::new(cfg)`, with a one-line comment saying why it is here and not in `ToolHost::new`.

- [ ] **Step 4: Run the crate's tests**

Run: `cargo test -p clio-toolhost`
Expected: all pass.

- [ ] **Step 5: Commit**

`fix(toolhost): the session's service starts with an empty jobs folder`

---

### Task 2: Host-mode `bash` takes `max_seconds` and drops `timeout`

**Files:**
- Modify: `adapters/pi/extensions/clio-guard/index.ts` (`HOST_BASH_RULE`, `HOST_JOBS_RULE`, `HOST_TIMEOUT` near lines 177-192; the `bash` registration near lines 387-408)
- Test: `crates/clio-brain/tests/pi_chat.rs`

**Interfaces:**
- Produces: in host mode the `bash` tool's schema has `command`, `max_seconds`, `network` and (outside review and writer modes) `background`; it has no `timeout`.

- [ ] **Step 1: Write the failing test**

In `pi_chat.rs`, beside `clio_run_in_host_mode_writes_in_the_home_and_keeps_a_copy_first`. It runs without `CLIO_JAIL=off` (commands must run) and skips itself where the host launcher cannot run:

```rust
// The Claude bridge puts `timeout: 120` on every bash call that has none. In host mode the limit
// is `max_seconds`; a `timeout` that arrives is nobody's and limits nothing.
#[test]
fn host_bash_obeys_max_seconds_and_a_timeout_that_arrives_limits_nothing() {
    if can_run("run_host_limits", false).is_none() {
        return;
    }
    let call = |args: Value| json!({"tool_calls": [{"name": "bash", "arguments": args}]});
    let script = json!([
        call(json!({"command": "echo si > puede.txt"})),
        call(json!({"command": "sleep 2; echo vivo > vivo.txt", "timeout": 1})),
        call(json!({"command": "sleep 2; echo fondo > fondo.txt", "background": true, "timeout": 1})),
        call(json!({"command": "sleep 6; echo tarde > tarde.txt", "max_seconds": 1, "timeout": 600})),
        call(json!({"command": "sleep 4; echo medio > medio.txt", "max_seconds": 0.4})),
        call(json!({"command": "sleep 1; echo cero > cero.txt", "max_seconds": 0})),
        {"text": "listo", "usage": [100, 5]},
    ]);
    let w = World::new(&script.to_string());
    let o = w
        .clio(&["run", "--harness", "pi", "--host", "prueba los límites"])
        .output()
        .unwrap();
    let out = format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    let has = |f: &str| w.home().join(f).exists();
    if !has("puede.txt") {
        assert!(
            std::env::var("CLIO_REQUIRE_PI").as_deref() != Ok("1"),
            "CLIO_REQUIRE_PI=1 and host commands do not run here: {out}"
        );
        eprintln!("SKIPPED run_host_limits: host commands do not run here");
        return;
    }
    assert!(o.status.success(), "{out}");
    assert!(has("vivo.txt"), "a foreground command outlives a `timeout`: {out}");
    assert!(has("fondo.txt"), "a background command outlives a `timeout`: {out}");
    assert!(!has("tarde.txt"), "`max_seconds` wins over `timeout`: {out}");
    assert!(!has("medio.txt"), "a fraction rounds up to 1 s: {out}");
    assert!(has("cero.txt"), "0 is no limit: {out}");
}
```

(The last foreground calls keep the session open the 2 s the background command needs.)

- [ ] **Step 2: Run it**

Run: `cargo test -p clio-brain --test pi_chat host_bash_obeys -- --nocapture`
Expected: FAIL on `vivo.txt` (today `timeout: 1` kills it), or SKIPPED where Pi or the launcher is missing. If the first call's file is missing for another reason (the run's output says), fix the test before going on.

- [ ] **Step 3: Implement**

In `index.ts`, host mode only:
- Rename `HOST_TIMEOUT` to `HOST_MAX_SECONDS`; its description says: seconds, give it when you expect the command to end by then, killed past it, leave it out for long jobs, never a server in the foreground.
- `HOST_BASH_RULE` and `HOST_JOBS_RULE` say `max_seconds` where they say `timeout`.
- The `bash` schema's `properties` are Pi's without `timeout`, plus `max_seconds`, `network` and `background` as today.
- `execute`: `const limit = typeof max_seconds === "number" && max_seconds > 0 ? Math.ceil(max_seconds) : undefined`. The background branch sends `timeout: limit` to the host only when `limit` is set. The foreground branch calls Pi's bash `execute` with `{ command, timeout: limit }`, with `timeout` absent when `limit` is undefined (Pi's bash throws on `timeout <= 0`). A `timeout` in the parameters is discarded in both branches, with a comment naming the bridge's default as the reason.
- Outside host mode nothing changes.

- [ ] **Step 4: Run the checks**

Run: `(cd adapters/pi && npm run check)`, then `cargo test -p clio-brain --test pi_chat host_bash_obeys -- --nocapture`, then `cargo test -p clio-brain --test pi_stack`
Expected: `tsc` clean; the new test passes; the copy-mode battery passes unchanged.

- [ ] **Step 5: Commit**

`fix(guard): host bash takes max_seconds, and a timeout that arrives limits nothing`

---

### Task 3: `clio-host@18`: the limit's new name and the rule on doing the work herself

**Files:**
- Create: `prompts/system/clio-host@18.md`
- Modify: `prompts/MANIFEST.json` (by `python3 scripts/check-prompts.py --update`), `prompts/README.md`
- Modify: `crates/clio-brain/src/pi/session.rs` (`HOST_PROMPT_NAME`, `HOST_PROMPT` at lines 79-80; the test near line 920)
- Modify: `docs/usage.md` (the "Time limits" bullet, near line 761)

**Interfaces:**
- Consumes: the argument name `max_seconds` from Task 2.

- [ ] **Step 1: Write the failing test**

In `session.rs`'s tests. First, in `the_host_prompt_only_changes_what_bypass_leaves_to_the_person`, read `clio-host@17.md` from disk (as the older prompt tests do) for the comparison with `@16`, and keep its last assertion on `HOST_PROMPT`. Then add:

```rust
// `clio-host@18` is `@17` with the bash limit renamed and one rule added; nothing else changed.
#[test]
fn the_host_prompt_names_max_seconds_and_keeps_the_work_with_clio() {
    let was = std::fs::read_to_string(format!(
        "{}/../../prompts/system/clio-host@17.md",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap();
    let rule = "- Do the work yourself. Never tell the person to run a command, open a program or finish a step that you can do with your tools. When a tool fails, read the error and try another way inside these rules; if nothing works, say what failed and what you tried, and stop there. Only three things are the person's: an approval Clio asks them for, a secret only they can type, and what needs their hands on a device. Saying where something you started can be seen (an address to open) is not handing a step back.";
    let mut n: Vec<&str> = HOST_PROMPT.lines().collect();
    let w: Vec<&str> = was.lines().collect();
    assert_eq!((n[0], w[0]), ("version: 18", "version: 17"));
    let at = n.iter().position(|l| *l == rule).expect("the rule, word for word");
    assert!(n[at - 1].starts_with("- Ask the person only when the doubt is real"));
    n.remove(at);
    let changed: Vec<usize> = (1..n.len()).filter(|&j| n[j] != w[j]).collect();
    assert_eq!((n.len(), changed.len()), (w.len(), 1), "{changed:?}");
    assert_eq!(n[changed[0]], w[changed[0]].replace("a `timeout` (seconds)", "`max_seconds`").replace("`timeout`", "`max_seconds`"));
    assert!(!HOST_PROMPT.contains("timeout"));
}
```

- [ ] **Step 2: Run it**

Run: `cargo test -p clio-brain --lib the_host_prompt`
Expected: the new test FAILS (`version: 17`); the S-72 one passes.

- [ ] **Step 3: Implement**

`clio-host@18.md` is `clio-host@17.md` with `version: 18`, the one `bash` line that says `timeout` saying `max_seconds` instead (as the test's `replace` gives it), and the rule above inserted in **Rules** right after the line that starts "- Ask the person only when the doubt is real". Point `HOST_PROMPT_NAME` and `HOST_PROMPT` at `@18`. Run `python3 scripts/check-prompts.py --update`. Add one sentence to the long bullet of `prompts/README.md`, in its style: what `clio-host@18` changes. In `docs/usage.md`, "Time limits" says `max_seconds` and, in one more sentence, that under the `claude` connector a `timeout` is no longer read because the bridge fills it.

- [ ] **Step 4: Run the checks**

Run: `python3 scripts/check-prompts.py && cargo test -p clio-brain --lib the_host_prompt && grep -rn 'clio-host@17' crates/ adapters/ --include=*.rs --include=*.ts`
Expected: the script is clean, both tests pass, and the only hits are the two tests that read `@17` from disk.

- [ ] **Step 5: Commit**

`feat(prompts): clio-host@18 names max_seconds and keeps the work with Clio`

---

### Task 4: The whole gate, and the owner's machine

- [ ] **Step 1:** Run `just check` and `just test`. Expected: both clean (tests that need Pi or the launcher may print SKIPPED; none may fail).
- [ ] **Step 2:** Install the branch on the owner's machine the way `just install` does, and check that the installed guard is this branch's (`grep -c max_seconds` on the installed `clio-guard/index.ts`).
- [ ] **Step 3:** Tell the owner what to try in the chat with the `claude` connector: ask for a dev server, see it start at the first try and stay up past five minutes; `clio actions` shows its `start` line and no `done` two minutes later.
