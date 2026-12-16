//! `clio apply` and `clio undo`: the only way anything leaves the sandbox. A person confirms, the
//! paths are checked one by one, and whatever is overwritten is saved in the run first.
//!
//! Hard refusals (`--force` never overrides them): a path that is not plain and relative, a
//! protected path (`.git`, `.claude`, ...), a folder the copy leaves out (`node_modules`, ...), a
//! secret-looking name, a symbolic link anywhere on the way. Conflicts (`--force` overrides them):
//! the original changed since the copy, or a file the diff cannot show in full (binary or too big:
//! open it by hand first). What `plan` reads is what `commit` writes, byte for byte.
//!
//! The TUI calls the same functions (`plan`, `commit`, `undo_run`): the checks live only here.

use std::collections::BTreeMap;
use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};

use clio_brain::agent::PROTECTED_PATHS;
use clio_vault::has_mask;
use serde::{Deserialize, Serialize};

use super::diff::fully_shown;
use super::home::Dirs;
use super::runs::{self, Run, read_json, write_json};
use super::tui::sanitize;
use super::ui::Style;
use super::work::{self, Change, Kind, SKIP_DIRS, is_secret_name, plain_rel};
use super::{Res, io_err, now_ms, sha_hex};

#[derive(Serialize, Deserialize)]
struct Entry {
    path: String,
    /// "modified", "created" or "deleted".
    action: String,
    /// Hash of the original before (None if it did not exist) and of what was written.
    before: Option<String>,
    after: Option<String>,
    /// False from the moment the journal names the file until it is written: a process that died in
    /// between left this file in a state nobody knows (old, new or half-written), and `undo` must
    /// put the original back whatever it finds. Journals written before this field existed are
    /// complete.
    #[serde(default = "finished")]
    complete: bool,
}

fn finished() -> bool {
    true
}

#[derive(Serialize, Deserialize, Default)]
struct Applied {
    at_ms: i64,
    entries: Vec<Entry>,
    /// Folders `apply` created, outermost first.
    created_dirs: Vec<String>,
}

/// Why a path may never be written, or `None` if it is fine to consider.
fn hard_refusal(rel: &str) -> Option<String> {
    if !plain_rel(rel) {
        return Some("not a plain relative path".into());
    }
    let comps: Vec<&str> = rel.split('/').collect();
    // The names are lowercase: compared without case (a case-insensitive disk loads `.Git` too).
    // The root-level folders only at the root (`src/skills/` is a normal folder); the dot ones at
    // any depth.
    let lower: Vec<String> = comps.iter().map(|c| c.to_ascii_lowercase()).collect();
    if PROTECTED_PATHS.contains(&lower[0].as_str())
        || lower
            .iter()
            .any(|c| PROTECTED_PATHS.contains(&c.as_str()) && c.starts_with('.'))
    {
        return Some("protected path".into());
    }
    // It names the folder's project for the memory: the person sets it, never a run.
    if lower.iter().any(|c| c == clio_brain::project::PROJECT_FILE) {
        return Some(
            "names the memory's project: the person sets it (clio memory project set)".into(),
        );
    }
    if comps.iter().any(|c| SKIP_DIRS.contains(c)) {
        return Some("a folder the copy leaves out (it generates itself)".into());
    }
    if comps.iter().any(|c| is_secret_name(c)) {
        return Some("it looks like a secret".into());
    }
    None
}

/// Walks `rel` under `ws` and refuses if any existing step is a symbolic link or leaves `ws`.
pub(super) fn symlink_check(ws: &Path, rel: &str) -> Result<(), String> {
    let mut cur = ws.to_path_buf();
    for c in rel.split('/') {
        cur.push(c);
        match std::fs::symlink_metadata(&cur) {
            Ok(m) if m.file_type().is_symlink() => {
                return Err("there is a symbolic link on the way".into());
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
            Err(e) => return Err(e.to_string()),
        }
    }
    let mut existing = cur.as_path();
    while !existing.exists() {
        existing = existing.parent().unwrap_or(ws);
    }
    match existing.canonicalize() {
        Ok(c) if c.starts_with(ws) => Ok(()),
        _ => Err("it leaves the project folder".into()),
    }
}

fn hash_of(p: &Path) -> Option<String> {
    std::fs::read(p).ok().map(|b| sha_hex(&b))
}

fn workspace(meta_ws: &str) -> Res<PathBuf> {
    Path::new(meta_ws)
        .canonicalize()
        .map_err(|e| format!("the original folder {meta_ws}: {e}"))
}

pub(super) fn confirm(q: &str) -> bool {
    // What was typed or pasted before the question (a pasted block ending in a newline, a key held
    // down) must not answer it: only what comes after the question counts.
    if std::io::stdin().is_terminal() {
        let _ = rustix::termios::tcflush(std::io::stdin(), rustix::termios::QueueSelector::IFlush);
    }
    print!("{q} {} ", super::words::pick("[s/N]", "[y/N]"));
    let _ = std::io::stdout().flush();
    let mut s = String::new();
    std::io::stdin().lock().read_line(&mut s).is_ok()
        && matches!(
            s.trim().to_lowercase().as_str(),
            "y" | "yes" | "s" | "si" | "sí"
        )
}

fn action(k: Kind) -> &'static str {
    match k {
        Kind::Modified => "modified",
        Kind::Created => "created",
        Kind::Deleted => "deleted",
    }
}

/// A run whose every path passed the checks: ready to be written.
pub struct Plan {
    pub run: Run,
    pub ws: PathBuf,
    pub manifest: BTreeMap<String, String>,
    pub changes: Vec<Change>,
    /// Hash of each file to write, as `plan` read it: `commit` writes only if it still matches.
    reviewed: BTreeMap<String, String>,
}

/// The message `plan` gives when there is nothing to apply.
pub const NO_CHANGES: &str = "has no changes; there is nothing to apply";

/// All the checks of `apply`, before anything is written. An error means nothing was touched.
pub fn plan(dirs: &Dirs, id: &str, force: bool) -> Res<Plan> {
    let run = runs::resolve(dirs, id)?;
    if run.path.join("applied.json").exists() {
        return Err(format!(
            "run {} is already applied; `clio undo {}` first",
            run.id, run.id
        ));
    }
    let (meta, manifest) = (run.meta()?, run.manifest()?);
    let ws = workspace(&meta.workspace)?;
    let ch = work::changes(&run.sandbox(), &manifest)?;
    if ch.is_empty() {
        return Err(format!("run {} {NO_CHANGES}", run.id));
    }

    // Preflight everything before touching anything.
    let (mut refused, mut conflicts, mut unshown) = (Vec::new(), Vec::new(), Vec::new());
    let mut reviewed = BTreeMap::new();
    for c in &ch {
        let rel = sanitize::line(&c.rel);
        if let Some(why) = hard_refusal(&c.rel) {
            refused.push(format!("{rel}: {why}"));
            continue;
        }
        if let Err(why) = symlink_check(&ws, &c.rel) {
            refused.push(format!("{rel}: {why}"));
            continue;
        }
        let orig = std::fs::read(ws.join(&c.rel)).ok();
        let now = orig.as_deref().map(sha_hex);
        let new = if c.kind == Kind::Deleted {
            None
        } else {
            match work::read_regular(&run.sandbox().join(&c.rel)) {
                Ok(b) => Some(b),
                Err(e) => {
                    refused.push(format!("{rel}: could not read the copy: {e}"));
                    continue;
                }
            }
        };
        // The agent was shown marks where values were hidden: a file that carries one would put
        // the mark over the real value in the original (S-18).
        if new
            .as_deref()
            .is_some_and(|b| has_mask(&String::from_utf8_lossy(b)))
        {
            refused.push(format!(
                "{rel}: carries a redacted value (the agent did not see the real value); not applied"
            ));
            continue;
        }
        if let Some(b) = &new {
            reviewed.insert(c.rel.clone(), sha_hex(b));
        }
        if !fully_shown(orig.as_deref(), new.as_deref()) {
            unshown.push(format!("{rel}: binary or too big to show line by line"));
        }
        match (c.kind, &now) {
            (Kind::Created, Some(_)) => {
                conflicts.push(format!("{rel}: already exists in the original"))
            }
            (Kind::Modified | Kind::Deleted, None) => {
                conflicts.push(format!("{rel}: no longer exists in the original"));
            }
            (Kind::Modified | Kind::Deleted, Some(h)) if manifest.get(&c.rel) != Some(h) => {
                conflicts.push(format!("{rel}: changed in the original since the copy"));
            }
            _ => {}
        }
    }
    if !refused.is_empty() {
        return Err(format!(
            "refused, nothing was applied:\n  {}",
            refused.join("\n  ")
        ));
    }
    if !conflicts.is_empty() && !force {
        return Err(format!(
            "the original changed, nothing was applied (--force overwrites it, with a backup):\n  {}",
            conflicts.join("\n  ")
        ));
    }
    if !unshown.is_empty() && !force {
        return Err(format!(
            "they cannot be shown in full, nothing was applied. Open them by hand in {} and, if they are fine, repeat with --force:\n  {}",
            sanitize::line(&run.sandbox().display().to_string()),
            unshown.join("\n  ")
        ));
    }
    Ok(Plan {
        run,
        ws,
        manifest,
        changes: ch,
        reviewed,
    })
}

/// Writes a checked plan into the original, saving what it overwrites. Returns how many files.
pub fn commit(p: &Plan) -> Res<usize> {
    // Read every file once and check it is what `plan` saw, before writing anything: a copy that
    // changed (or became a link) in between is refused, and what is written is what was checked.
    let mut contents = BTreeMap::new();
    for c in p.changes.iter().filter(|c| c.kind != Kind::Deleted) {
        let rel = sanitize::line(&c.rel);
        let bytes = work::read_regular(&p.run.sandbox().join(&c.rel))
            .map_err(|e| format!("{rel}: could not read the copy: {e}"))?;
        if p.reviewed.get(&c.rel) != Some(&sha_hex(&bytes)) {
            return Err(format!(
                "{rel}: the copy changed after it was reviewed; nothing was applied, review again"
            ));
        }
        contents.insert(c.rel.clone(), bytes);
    }
    let mut done = Applied {
        at_ms: now_ms(),
        ..Applied::default()
    };
    let journal = p.run.path.join("applied.json");
    let result = write_all(&p.ws, &p.run, &p.changes, &contents, &mut done, &mut |d| {
        save_journal(&journal, d)
    });
    // Also when it stopped halfway, so `undo` can put it back.
    save_journal(&journal, &done)?;
    result?;
    Ok(done.entries.len())
}

pub fn apply(dirs: &Dirs, id: &str, force: bool, yes: bool) -> Res<()> {
    let st = Style::stdout();
    let p = match plan(dirs, id, force) {
        Err(e) if e.ends_with(NO_CHANGES) => {
            println!("{e}");
            return Ok(());
        }
        r => r?,
    };
    runs::print_diff(st, &p.ws, &p.run, &p.manifest, &p.changes);
    if !yes
        && !confirm(&crate::tr!(
            "¿Aplicar {} archivo(s) en {}?",
            "Apply {} file(s) in {}?",
            p.changes.len(),
            sanitize::line(&p.ws.display().to_string())
        ))
    {
        println!("{}", super::words::pick("no se aplicó", "not applied"));
        return Ok(());
    }
    let n = commit(&p)?;
    println!(
        "{}",
        crate::tr!(
            "{} {n} archivo(s) aplicados; para deshacer: clio undo {}",
            "{} {n} file(s) applied; to undo: clio undo {}",
            st.green(if st.unicode { "✓" } else { "ok:" }),
            p.run.id
        )
    );
    Ok(())
}

/// Saves the journal in one piece: a temporary file and a rename, so a process that dies while
/// saving leaves the previous journal, never half of a new one.
fn save_journal(path: &Path, done: &Applied) -> Res<()> {
    let tmp = path.with_extension("json.tmp");
    write_json(&tmp, done)?;
    std::fs::rename(&tmp, path).map_err(|e| io_err(path, &e))
}

/// Writes the files of a plan. `persist` saves the journal: it is called BEFORE each file is touched
/// (with that file's entry marked incomplete, its original already copied to `backup/`) and again
/// when the file is done, so whatever the process dies in the middle of, `undo` knows about it.
fn write_all(
    ws: &Path,
    run: &Run,
    ch: &[Change],
    contents: &BTreeMap<String, Vec<u8>>,
    done: &mut Applied,
    persist: &mut dyn FnMut(&Applied) -> Res<()>,
) -> Res<()> {
    for c in ch {
        let target = ws.join(&c.rel);
        let before = hash_of(&target);
        if before.is_some() {
            let b = run.path.join("backup").join(&c.rel);
            if let Some(p) = b.parent() {
                super::mkdir_private(p)?;
            }
            let bytes = std::fs::read(&target).map_err(|e| io_err(&target, &e))?;
            super::write_private(&b, &bytes)?;
        }
        let bytes = match c.kind {
            Kind::Deleted => None,
            Kind::Modified | Kind::Created => Some(contents.get(&c.rel).ok_or_else(|| {
                format!("{}: the reviewed copy is missing", sanitize::line(&c.rel))
            })?),
        };
        // Journal first: from here until the write is done, this file may be in any state.
        done.entries.push(Entry {
            path: c.rel.clone(),
            action: action(c.kind).into(),
            before,
            after: bytes.map(|b| sha_hex(b)),
            complete: false,
        });
        persist(done)?;
        match bytes {
            None => std::fs::remove_file(&target).map_err(|e| io_err(&target, &e))?,
            Some(bytes) => {
                if let Some(parent) = target.parent() {
                    make_dirs(ws, parent, done)?;
                }
                std::fs::write(&target, bytes).map_err(|e| io_err(&target, &e))?;
            }
        }
        if let Some(last) = done.entries.last_mut() {
            last.complete = true;
        }
        persist(done)?;
    }
    Ok(())
}

/// Creates missing folders under `ws`, noting each one so `undo` can remove it.
fn make_dirs(ws: &Path, dir: &Path, done: &mut Applied) -> Res<()> {
    let mut missing = Vec::new();
    let mut cur = dir;
    while !cur.exists() {
        missing.push(cur.to_path_buf());
        cur = cur.parent().ok_or("no parent folder")?;
    }
    for d in missing.iter().rev() {
        std::fs::create_dir(d).map_err(|e| io_err(d, &e))?;
        done.created_dirs.push(
            d.strip_prefix(ws)
                .map_err(|e| e.to_string())?
                .display()
                .to_string(),
        );
    }
    Ok(())
}

/// What stops an undo: a path that may never be written, or a file the person changed after `apply`.
/// An entry that never finished (the process died while applying it) is restored whatever state it
/// is in: nobody knows it, and its original is in `backup/`.
fn undo_problems(ws: &Path, done: &Applied, force: bool) -> Vec<String> {
    let mut problems = Vec::new();
    for e in &done.entries {
        let rel = sanitize::line(&e.path);
        if let Some(why) = hard_refusal(&e.path).or_else(|| symlink_check(ws, &e.path).err()) {
            problems.push(format!("{rel}: {why}"));
        } else if e.complete && hash_of(&ws.join(&e.path)) != e.after && !force {
            problems.push(format!("{rel}: changed after `apply`"));
        }
    }
    problems
}

/// Puts the originals back; returns how many files per action (`modified`, `created`, `deleted`).
pub fn undo_run(dirs: &Dirs, id: &str, force: bool) -> Res<BTreeMap<String, usize>> {
    let run = runs::resolve(dirs, id)?;
    let ap = run.path.join("applied.json");
    if !ap.exists() {
        return Err(format!(
            "run {} has nothing applied (or it was already undone)",
            run.id
        ));
    }
    let done: Applied = read_json(&ap)?;
    let ws = workspace(&run.meta()?.workspace)?;
    let problems = undo_problems(&ws, &done, force);
    if !problems.is_empty() {
        return Err(format!(
            "not undone (--force overwrites what changed after apply):\n  {}",
            problems.join("\n  ")
        ));
    }
    for e in done.entries.iter().rev() {
        let target = ws.join(&e.path);
        match &e.before {
            Some(_) => {
                let bytes = std::fs::read(run.path.join("backup").join(&e.path))
                    .map_err(|x| format!("backup of {}: {x}", sanitize::line(&e.path)))?;
                std::fs::write(&target, bytes).map_err(|x| io_err(&target, &x))?;
            }
            None => {
                if target.exists() {
                    std::fs::remove_file(&target).map_err(|x| io_err(&target, &x))?;
                }
            }
        }
    }
    for d in done.created_dirs.iter().rev() {
        let _ = std::fs::remove_dir(ws.join(d)); // only succeeds when empty
    }
    std::fs::rename(&ap, run.path.join("undone.json")).map_err(|e| io_err(&ap, &e))?;
    Ok(done.entries.iter().fold(BTreeMap::new(), |mut m, e| {
        *m.entry(e.action.clone()).or_default() += 1;
        m
    }))
}

pub fn undo(dirs: &Dirs, id: &str, force: bool) -> Res<()> {
    let st = Style::stdout();
    let (ok, said) = undo_lines(dirs, id, force)?;
    for l in &said {
        if ok {
            println!("{} {l}", st.green(if st.unicode { "✓" } else { "ok:" }));
        } else {
            println!("{l}");
        }
    }
    Ok(())
}

/// Undoes what run `id` changed and says what, one line each (already clean to show): a host
/// session from its own journal, a copy from what was applied. `true` with one summary line
/// when files of a copy came back.
pub fn undo_lines(dirs: &Dirs, id: &str, force: bool) -> Res<(bool, Vec<String>)> {
    // A host session changed the machine itself: its own journal says what to give back.
    let run = runs::resolve(dirs, id)?;
    if run.meta().is_ok_and(|m| m.host) {
        // A writing subagent's changes are joined to the run's when it ends, or when the chat
        // opens the run again (S-73); one still apart is joined now. What cannot be is said, and
        // the rest is undone anyway.
        let unjoined = clio_toolhost::host::fold_children(&run.path);
        let mut said = clio_toolhost::host::undo(&run.path.join("toolhost"))?;
        said.extend(unjoined);
        if said.is_empty() {
            return Ok((
                false,
                vec![format!("nothing is left to undo in {}", run.id)],
            ));
        }
        return Ok((
            false,
            said.iter()
                .map(|l| format!("  {}", sanitize::line(l)))
                .collect(),
        ));
    }
    let n = undo_run(dirs, id, force)?;
    let total: usize = n.values().sum();
    let word = |k: &str, w: &str| n.get(k).map(|c| format!("{c} {w}"));
    let parts: Vec<String> = [
        word("modified", "restored"),
        word("created", "removed"),
        word("deleted", "recovered"),
    ]
    .into_iter()
    .flatten()
    .collect();
    Ok((
        true,
        vec![format!("undone: {total} file(s) ({})", parts.join(", "))],
    ))
}

/// The chat's rewind: what host session `id` changed at `since_ms` or later goes back, as `undo`
/// does it, one line each (already clean to show). A copy's files are not the person's yet: no
/// host session, no files to restore.
pub fn undo_since_lines(dirs: &Dirs, id: &str, since_ms: i64) -> Res<Vec<String>> {
    let run = runs::resolve(dirs, id)?;
    if !run.meta().is_ok_and(|m| m.host) {
        return Err("only a host session's files can be restored".into());
    }
    let unjoined = clio_toolhost::host::fold_children(&run.path);
    let mut said = clio_toolhost::host::undo_since(&run.path.join("toolhost"), since_ms)?;
    said.extend(unjoined);
    Ok(said
        .iter()
        .map(|l| format!("  {}", sanitize::line(l)))
        .collect())
}

/// For each time in `since_ms`, how many files host session `id` changed then or later (all zero
/// for a copy).
pub fn files_since(dirs: &Dirs, id: &str, since_ms: &[i64]) -> Vec<usize> {
    match runs::resolve(dirs, id) {
        Ok(run) if run.meta().is_ok_and(|m| m.host) => {
            let _ = clio_toolhost::host::fold_children(&run.path);
            clio_toolhost::host::files_since(&run.path.join("toolhost"), since_ms)
        }
        _ => vec![0; since_ms.len()],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    // Second audit: `apply` wrote every file and only then `applied.json`. A process that dies in
    // between (the terminal closes, a `kill`, a power cut) left originals overwritten, the copies in
    // `backup/`, and no record: `undo` said nothing had been applied. The journal is written BEFORE
    // each file is touched and again when it is done.
    #[test]
    fn the_journal_is_written_before_each_file_is_touched() {
        let t = tempfile::tempdir().unwrap();
        let (ws, run_dir) = (t.path().join("ws"), t.path().join("run"));
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&run_dir).unwrap();
        std::fs::write(ws.join("a.txt"), "viejo").unwrap();
        let run = Run {
            id: "r".into(),
            path: run_dir.clone(),
        };
        let ch = [
            Change {
                rel: "a.txt".into(),
                kind: Kind::Modified,
            },
            Change {
                rel: "sub/b.txt".into(),
                kind: Kind::Created,
            },
        ];
        let contents = BTreeMap::from([
            ("a.txt".to_owned(), b"nuevo".to_vec()),
            ("sub/b.txt".to_owned(), b"otro".to_vec()),
        ]);
        // What the world looked like each time the journal was saved.
        #[derive(Debug, PartialEq)]
        struct Seen {
            complete: Vec<bool>,
            a: String,
            b_exists: bool,
            backup_of_a: bool,
        }
        let seen = RefCell::new(Vec::new());
        let mut done = Applied::default();
        write_all(&ws, &run, &ch, &contents, &mut done, &mut |d: &Applied| {
            seen.borrow_mut().push(Seen {
                complete: d.entries.iter().map(|e| e.complete).collect(),
                a: std::fs::read_to_string(ws.join("a.txt")).unwrap(),
                b_exists: ws.join("sub/b.txt").exists(),
                backup_of_a: run_dir.join("backup/a.txt").exists(),
            });
            Ok(())
        })
        .unwrap();
        let seen = seen.into_inner();
        let s = |complete: &[bool], a: &str, b: bool, backup: bool| Seen {
            complete: complete.to_vec(),
            a: a.into(),
            b_exists: b,
            backup_of_a: backup,
        };
        assert_eq!(
            seen,
            vec![
                s(&[false], "viejo", false, true), // journaled, the original not yet touched, its copy saved
                s(&[true], "nuevo", false, true),
                s(&[true, false], "nuevo", false, true), // the second one, before it exists
                s(&[true, true], "nuevo", true, true),
            ]
        );
    }

    #[test]
    fn an_undo_after_a_crash_accepts_what_was_left_half_written() {
        let t = tempfile::tempdir().unwrap();
        let ws = t.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        // The real workspace is canonical (`workspace()`); a temp dir on macOS is a symlink.
        let ws = ws.canonicalize().unwrap();
        std::fs::write(ws.join("a.txt"), "a medias").unwrap(); // neither the old text nor the new
        std::fs::write(ws.join("b.txt"), "cambiado despues").unwrap();
        let entry = |path: &str, complete: bool| Entry {
            path: path.into(),
            action: "modified".into(),
            before: Some(sha_hex(b"viejo")),
            after: Some(sha_hex(b"nuevo")),
            complete,
        };
        let done = Applied {
            entries: vec![entry("a.txt", false), entry("b.txt", true)],
            ..Applied::default()
        };
        // The unfinished entry is restored whatever state it is in; a finished one that the person
        // changed afterwards still asks for `--force`.
        let problems = undo_problems(&ws, &done, false);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("b.txt"), "{problems:?}");
        assert!(undo_problems(&ws, &done, true).is_empty());
    }

    #[test]
    fn protected_paths_are_refused_by_any_case_and_depth() {
        for r in [
            ".git/hooks/pre-commit",
            ".Git/config",
            "sub/.git/config",
            ".agents/skills/x/SKILL.md",
            ".AGENTS/x",
            "pkg/.claude/settings.json",
            "a/.pi/x",
            "skills/x.md",
            "Extensions/x.js",
            "node_modules/x/index.js",
            "a/__pycache__/m.pyc",
            ".venv/lib/sitecustomize.py",
            "target/debug/build.rs",
            // Folders a tool loads and RUNS when the project is opened or built (S-16).
            ".vscode/tasks.json",
            ".VSCode/settings.json",
            "pkg/.vscode/tasks.json",
            ".husky/pre-commit",
            ".githooks/pre-push",
            ".cargo/config.toml",
            "crates/x/.cargo/config.toml",
            ".devcontainer/devcontainer.json",
            // MCP servers Claude Code starts from the project.
            ".mcp.json",
            "sub/.MCP.json",
            // The memory's project for this folder (and any below it).
            ".clio-project",
            "sub/.CLIO-project",
        ] {
            assert!(hard_refusal(r).is_some(), "{r}");
        }
    }

    #[test]
    fn normal_paths_that_share_a_word_pass() {
        for r in [
            "src/skills/mod.rs",
            "docs/extensions/guide.md",
            "docs/vscode/guide.md",
            "src/cargo/mod.rs",
            "src/husky.rs",
            "src/main.rs",
            "README.md",
            ".github/workflows/ci.yml",
        ] {
            assert!(hard_refusal(r).is_none(), "{r}");
        }
    }
}
