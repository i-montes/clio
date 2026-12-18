#![allow(clippy::unwrap_used)]
//! The host launcher: the real machine, with Clio's folders masked. The argv of both launchers is
//! checked without running anything; `Bwrap` also runs for real (it needs unprivileged user
//! namespaces: where they are missing the test prints `SKIPPED`). `Systemd` needs passwordless
//! `sudo`, so it runs for real only with `CLIO_TEST_SUDO=1`: this suite never uses `sudo` by
//! default.
#![allow(
    clippy::disallowed_methods,
    reason = "a test starts programs itself, outside Clio"
)]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use clio_node::host::{HostJail, HostJob, Launcher};
use tempfile::TempDir;

fn with(l: Launcher) -> Option<HostJail> {
    match HostJail::with(l) {
        Ok(h) => Some(h),
        Err(why) => {
            eprintln!("SKIPPED ({l:?} is not available here, nothing was tested): {why}");
            None
        }
    }
}

fn job(dir: &Path, command: &str) -> HostJob {
    HostJob {
        command: command.into(),
        cwd: dir.into(),
        home: dir.into(),
        network: false,
        timeout: Some(Duration::from_secs(20)),
        max_output: 64 * 1024,
        masks: vec![],
        shows: vec![],
        read_only: false,
        sockets: false,
        login: true,
        env: vec![],
        binds: vec![],
        holds: vec![],
        views: vec![],
    }
}

/// A folder with a decoy inside, plus a mask path that does not exist.
fn masked(d: &TempDir) -> (PathBuf, PathBuf) {
    let m = d.path().join("clio");
    std::fs::create_dir(&m).unwrap();
    std::fs::write(m.join("decoy"), "secret").unwrap();
    (m.canonicalize().unwrap(), d.path().join("missing"))
}

/// The values that follow each `flag` in `args`.
fn after<'a>(args: &'a [String], flag: &str) -> Vec<&'a str> {
    args.windows(2)
        .filter(|w| w[0] == flag)
        .map(|w| w[1].as_str())
        .collect()
}

/// `v` without a terminal multiplexer's socket folders, which the jail hides too when this
/// machine has them (`/tmp/tmux-<uid>`, `/run/screen/S-<user>`).
fn no_mux(v: Vec<&str>) -> Vec<&str> {
    v.into_iter()
        .filter(|x| !x.contains("/tmux-") && !x.contains("/screen/S-"))
        .collect()
}

/// Each folder above `paths` but `/`, outermost first, once: what a writable job holds in place.
fn above(paths: &[&str]) -> Vec<String> {
    let mut v: Vec<&Path> = paths
        .iter()
        .flat_map(|p| Path::new(p).ancestors().skip(1))
        .filter(|a| a.parent().is_some())
        .collect();
    v.sort();
    v.dedup();
    v.iter().map(|a| a.to_string_lossy().into_owned()).collect()
}

fn uid() -> u32 {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata("/proc/self").unwrap().uid()
}

#[test]
fn bwrap_args_mask_existing_folders_cut_the_network_and_clear_the_environment() {
    let Some(h) = with(Launcher::Bwrap) else {
        return;
    };
    assert_eq!(h.launcher(), Launcher::Bwrap);
    let d = TempDir::new().unwrap();
    let (mask, missing) = masked(&d);
    let mut j = job(d.path(), "echo hi");
    j.masks = vec![mask.clone(), missing.clone()];
    let (prog, a) = h.args(&j).unwrap();
    assert!(prog.ends_with("bwrap"), "{prog:?}");
    let m = mask.to_string_lossy();
    assert_eq!(no_mux(after(&a, "--tmpfs")), [m.as_ref()]);
    assert_eq!(no_mux(after(&a, "--remount-ro")), [m.as_ref()]);
    assert!(!a.iter().any(|x| x.contains("missing")), "{a:?}");
    for flag in [
        "--unshare-net",
        "--unshare-pid",
        "--clearenv",
        "--die-with-parent",
        "--new-session",
    ] {
        assert!(a.contains(&flag.to_owned()), "{flag} missing from {a:?}");
    }
    let held = above(&after(&a, "--tmpfs"));
    assert_eq!(after(&a, "--bind"), [vec!["/".to_owned()], held].concat());
    let keys: BTreeSet<&str> = after(&a, "--setenv").into_iter().collect();
    assert_eq!(
        keys,
        BTreeSet::from(["HOME", "LANG", "LOGNAME", "PATH", "USER", "XDG_RUNTIME_DIR"])
    );
    assert!(a.ends_with(&["-lc".into(), "echo hi".into()]), "{a:?}");
    assert!(a[a.len() - 3].ends_with("/bash"));

    j.network = true;
    let (_, a) = h.args(&j).unwrap();
    assert!(!a.contains(&"--unshare-net".to_owned()));
}

/// A mask with a shown folder inside it (Clio's registered skills): `clio/skills/live`, with a
/// script, beside the decoy.
fn masked_with_window(d: &TempDir) -> (PathBuf, PathBuf) {
    let (mask, _) = masked(d);
    let live = mask.join("skills/live/demo");
    std::fs::create_dir_all(&live).unwrap();
    std::fs::write(live.join("run.sh"), "echo from-the-skill\n").unwrap();
    (mask.clone(), mask.join("skills/live"))
}

// S-68: the skills a command may run are shown read-only inside Clio's masked folder, in both
// launchers' arguments, and never bound writable.
#[test]
fn a_shown_folder_is_a_read_only_window_inside_its_mask_in_both_launchers() {
    let d = TempDir::new().unwrap();
    let (mask, live) = masked_with_window(&d);
    let mut j = job(d.path(), "true");
    j.masks = vec![mask.clone()];
    j.shows = vec![live.clone(), d.path().join("missing")];
    let (m, w) = (mask.to_string_lossy(), live.to_string_lossy());
    if let Some(h) = with(Launcher::Bwrap) {
        let (_, a) = h.args(&j).unwrap();
        let at = |x: &str, v: &str| a.windows(2).position(|y| y[0] == x && y[1] == v).unwrap();
        assert_eq!(after(&a, "--ro-bind"), [w.as_ref()]);
        assert_eq!(
            after(&a, "--bind"),
            [vec!["/".to_owned()], above(&after(&a, "--tmpfs"))].concat(),
            "{a:?}"
        );
        // After the empty mask is made, before it becomes read-only.
        assert!(
            at("--tmpfs", &m) < at("--ro-bind", &w) && at("--ro-bind", &w) < at("--remount-ro", &m)
        );
        assert_eq!(no_mux(after(&a, "--remount-ro")), [m.as_ref()]);
        assert!(!a.iter().any(|x| x.contains("missing")), "{a:?}");
    }
    if let Some(h) = with(Launcher::Systemd) {
        let (_, a) = h.args(&j).unwrap();
        let props = after(&a, "-p");
        assert!(
            props.contains(&format!("BindReadOnlyPaths={w}").as_str()),
            "{props:?}"
        );
        // Nothing at or inside the mask is bound writable (the folders above it are held).
        assert!(
            !props.iter().any(|p| p
                .strip_prefix("BindPaths=")
                .is_some_and(|x| Path::new(x).starts_with(&mask))),
            "{props:?}"
        );
    }
}

// S-72: Clio's programs (outside every mask) are bound read-only over themselves, and a
// terminal multiplexer's sockets, when there are any, are hidden like Clio's folders.
#[test]
fn a_shown_program_outside_the_masks_is_read_only_and_a_multiplexer_is_hidden() {
    let d = TempDir::new().unwrap();
    let bin = d.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    std::fs::write(bin.join("clio"), "#!/bin/sh\necho from-clio\n").unwrap();
    let prog = bin.join("clio").canonicalize().unwrap();
    let mut j = job(d.path(), "true");
    j.shows = vec![prog.clone()];
    let p = prog.to_string_lossy();
    if let Some(h) = with(Launcher::Bwrap) {
        // Linux only, as bwrap is (`uid` reads `/proc`).
        let tmux = PathBuf::from(format!("/tmp/tmux-{}", uid()));
        let tmux = tmux
            .symlink_metadata()
            .is_ok()
            .then(|| tmux.canonicalize().unwrap());
        let (_, a) = h.args(&j).unwrap();
        assert_eq!(after(&a, "--ro-bind"), [p.as_ref()], "{a:?}");
        if let Some(t) = &tmux {
            assert!(
                after(&a, "--tmpfs").contains(&t.to_string_lossy().as_ref()),
                "{a:?}"
            );
        }
    }
    if let Some(h) = with(Launcher::Systemd) {
        let (_, a) = h.args(&j).unwrap();
        let props = after(&a, "-p");
        assert!(
            props.contains(&format!("ReadOnlyPaths={p}").as_str()),
            "{props:?}"
        );
    }
    let Some(h) = bwrap() else { return };
    std::fs::write(d.path().join("x"), "other").unwrap();
    let tries = format!(
        "sh {p}; echo x > {p} 2>/dev/null && echo WROTE; \
         cp /bin/true {p} 2>/dev/null && echo COPIED; \
         mv {d}/x {p} 2>/dev/null && echo MOVED; \
         rm -f {p} 2>/dev/null; test -e {p} || echo DELETED; true",
        d = d.path().display()
    );
    let mut j = job(d.path(), &tries);
    j.shows = vec![prog.clone()];
    let o = h.run(&j).unwrap();
    assert_eq!(o.stdout, "from-clio\n", "{o:?}");
    assert_eq!(
        std::fs::read_to_string(&prog).unwrap(),
        "#!/bin/sh\necho from-clio\n"
    );
    // Without the show the same command changes it: what held above is the jail's doing.
    let o = h.run(&job(d.path(), &tries)).unwrap();
    assert!(o.stdout.contains("WROTE"), "{o:?}");
}

#[test]
fn systemd_args_run_as_this_user_with_masks_no_network_a_deadline_and_a_fixed_environment() {
    let Some(h) = with(Launcher::Systemd) else {
        return;
    };
    assert_eq!(h.launcher(), Launcher::Systemd);
    let d = TempDir::new().unwrap();
    let (mask, missing) = masked(&d);
    let mut j = job(d.path(), "echo hi");
    j.masks = vec![mask.clone(), missing];
    j.timeout = Some(Duration::from_secs(90));
    let (prog, a) = h.args(&j).unwrap();
    assert!(prog.ends_with("sudo"), "{prog:?}");
    assert_eq!(a[0], "-n");
    assert!(a[1].ends_with("systemd-run"), "{a:?}");
    for flag in ["--quiet", "--wait", "--pipe", "--collect"] {
        assert!(a.contains(&flag.to_owned()), "{flag} missing from {a:?}");
    }
    let u = uid().to_string();
    assert!(a.contains(&format!("--uid={u}")), "{a:?}");
    assert!(a.iter().any(|x| x.starts_with("--gid=")), "{a:?}");
    let cwd = d.path().canonicalize().unwrap();
    assert!(a.contains(&format!("--working-directory={}", cwd.display())));
    let unit = a
        .iter()
        .find(|x| x.starts_with("--unit=clio-host-"))
        .unwrap();
    let props = after(&a, "-p");
    let ro = format!("TemporaryFileSystem={}:ro", mask.display());
    assert_eq!(
        no_mux(
            props
                .iter()
                .copied()
                .filter(|p| p.starts_with("TemporaryFileSystem="))
                .collect()
        ),
        [ro.as_str()]
    );
    assert!(props.contains(&"PrivateNetwork=yes"));
    assert!(props.contains(&"KillMode=control-group"));
    // A backstop a little past our own deadline, so ours is the one that reports the timeout.
    let max: u64 = props
        .iter()
        .find_map(|p| p.strip_prefix("RuntimeMaxSec="))
        .unwrap()
        .parse()
        .unwrap();
    assert!((90..=120).contains(&max), "{max}");
    let env: BTreeSet<&str> = after(&a, "-E")
        .into_iter()
        .map(|e| e.split('=').next().unwrap())
        .collect();
    assert_eq!(
        env,
        BTreeSet::from(["HOME", "LANG", "LOGNAME", "PATH", "USER", "XDG_RUNTIME_DIR"])
    );
    assert!(after(&a, "-E").contains(&format!("XDG_RUNTIME_DIR=/run/user/{u}").as_str()));
    assert!(a.ends_with(&["-lc".into(), "echo hi".into()]), "{a:?}");

    j.network = true;
    let (_, b) = h.args(&j).unwrap();
    assert!(!after(&b, "-p").contains(&"PrivateNetwork=yes"));
    // No time limit asked: no backstop either.
    j.timeout = None;
    let (_, c) = h.args(&j).unwrap();
    assert!(
        !after(&c, "-p")
            .iter()
            .any(|p| p.starts_with("RuntimeMaxSec")),
        "{c:?}"
    );
    let other = b.iter().find(|x| x.starts_with("--unit=")).unwrap();
    assert_ne!(unit, other, "every run gets its own unit");
}

#[test]
fn a_mask_or_folder_that_cannot_be_honoured_is_refused() {
    let d = TempDir::new().unwrap();
    for l in [Launcher::Bwrap, Launcher::Systemd] {
        let Some(h) = with(l) else { continue };
        let mut j = job(d.path(), "true");
        j.masks = vec!["relative/clio".into()];
        assert!(h.args(&j).is_err(), "{l:?}: a relative mask");
        let mut j = job(&d.path().join("nope"), "true");
        j.masks = vec![];
        assert!(h.args(&j).is_err(), "{l:?}: a missing working folder");
    }
    // `TemporaryFileSystem=` splits on spaces and colons: such a mask would not mask.
    let Some(h) = with(Launcher::Systemd) else {
        return;
    };
    let odd = d.path().join("a b");
    std::fs::create_dir(&odd).unwrap();
    let mut j = job(d.path(), "true");
    j.masks = vec![odd];
    assert!(h.args(&j).is_err());
}

// A read-only job's `/tmp` is its own: a mask under the host's `/tmp` (an agent's socket in
// `/tmp/ssh-…`) is left out there, where it names nothing and systemd would fail the unit over
// it; elsewhere, and in a job that shares `/tmp`, it stays. Built only, in both launchers.
#[test]
fn a_mask_under_tmp_is_left_out_where_the_job_has_a_tmp_of_its_own() {
    let Some(out) = outside_tmp() else { return };
    let tmp = tempfile::Builder::new()
        .prefix("ssh-")
        .tempdir_in("/tmp")
        .unwrap();
    let sock = tmp.path().canonicalize().unwrap().join("agent.1");
    let kept = out.path().canonicalize().unwrap().join("kept");
    for f in [&sock, &kept] {
        std::fs::write(f, "").unwrap();
    }
    for l in [Launcher::Bwrap, Launcher::Systemd] {
        let Some(h) = with(l) else { continue };
        for read_only in [false, true] {
            let mut j = job(out.path(), "true");
            j.masks = vec![sock.clone(), kept.clone()];
            j.read_only = read_only;
            let (_, a) = h.args(&j).unwrap();
            let has = |p: &Path| a.iter().any(|x| x.contains(p.to_string_lossy().as_ref()));
            assert!(has(&kept), "{l:?}: {a:?}");
            assert_eq!(
                has(&sock),
                !read_only,
                "{l:?}, read-only {read_only}: {a:?}"
            );
        }
    }
}

/// `r/a/b/mask` (a folder, with a decoy) and `r/a/c/file` (a file mask), shown `r/s/shown`.
fn held_world(r: &Path) -> (PathBuf, PathBuf, PathBuf) {
    let (m, f, s) = (r.join("a/b/mask"), r.join("a/c/file"), r.join("s/shown"));
    for d in [&m, &s, &r.join("a/c"), &r.join("work")] {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::write(m.join("decoy"), "DECOY-folder").unwrap();
    std::fs::write(&f, "DECOY-file").unwrap();
    (m, f, s)
}

// S-75 S-76: in a job whose root is writable, each folder above a mask or a shown path (but `/`)
// is bound onto itself before them, in both launchers, so it stays where it is; nothing at or
// inside a mask is; a read-only job (a review, a round, a service) holds nothing.
#[test]
fn each_folder_that_holds_a_mask_stays_where_it_is_in_both_launchers() {
    let d = TempDir::new().unwrap();
    let r = d.path().canonicalize().unwrap();
    let (m, f, s) = held_world(&r);
    let mut j = job(&r, "true");
    j.masks = vec![m.clone(), f.clone()];
    j.shows = vec![s.clone()];
    let p = |x: &Path| x.to_string_lossy().into_owned();
    let want = above(&[&p(&m), &p(&f), &p(&s)]);
    assert!(want.contains(&p(&r.join("a/b"))) && want.contains(&p(&r)));
    if let Some(h) = with(Launcher::Bwrap) {
        let (_, a) = h.args(&j).unwrap();
        // The multiplexer's folders, when this machine has them, are masks too.
        let held: Vec<&str> = after(&a, "--bind").into_iter().skip(1).collect();
        let mut all = [want.clone(), above(&after(&a, "--tmpfs"))].concat();
        all.sort();
        all.dedup();
        assert_eq!(held, all, "{a:?}");
        let first_mask = a.iter().position(|x| x == "--tmpfs").unwrap();
        let last_hold = a.iter().rposition(|x| x == "--bind").unwrap();
        assert!(last_hold < first_mask, "{a:?}");
        j.read_only = true;
        let (_, a) = h.args(&j).unwrap();
        assert!(after(&a, "--bind").is_empty(), "{a:?}");
        j.read_only = false;
    }
    if let Some(h) = with(Launcher::Systemd) {
        let (_, a) = h.args(&j).unwrap();
        let held: Vec<&str> = after(&a, "-p")
            .into_iter()
            .filter_map(|x| x.strip_prefix("BindPaths="))
            .collect();
        for w in &want {
            assert!(held.contains(&w.as_str()), "{w} not held: {a:?}");
        }
        assert!(!held.iter().any(|x| Path::new(x).starts_with(&m)), "{a:?}");
        j.read_only = true;
        let (_, a) = h.args(&j).unwrap();
        assert!(
            !after(&a, "-p").iter().any(|x| x.starts_with("BindPaths=")),
            "{a:?}"
        );
    }
}

// S-75: a path to hold (a wall that may appear while the job runs) holds its deepest folder that
// exists and those above it, in both launchers; one inside a mask adds none.
#[test]
fn the_folders_of_a_path_to_hold_stay_where_they_are_whether_it_exists_or_not() {
    let d = TempDir::new().unwrap();
    let r = d.path().canonicalize().unwrap();
    let (m, _, _) = held_world(&r);
    std::fs::create_dir_all(r.join("x/y")).unwrap();
    // A file is never held: its own client may replace it by rename (`git config --global`).
    std::fs::write(r.join("x/y/file"), "").unwrap();
    let mut j = job(&r, "true");
    j.masks = vec![m.clone()];
    j.holds = vec![
        r.join("x/y/missing/deeper"),
        m.join("inside/missing"),
        r.join("x/y/file"),
    ];
    let want = [r.join("x"), r.join("x/y")].map(|p| p.to_string_lossy().into_owned());
    if let Some(h) = with(Launcher::Bwrap) {
        let (_, a) = h.args(&j).unwrap();
        let held = after(&a, "--bind");
        for w in &want {
            assert!(held.contains(&w.as_str()), "{w} not held: {a:?}");
        }
        assert!(
            !held.iter().any(|x| Path::new(x).starts_with(&m)
                || x.contains("missing")
                || x.ends_with("file")),
            "{a:?}"
        );
    }
    if let Some(h) = with(Launcher::Systemd) {
        let (_, a) = h.args(&j).unwrap();
        let held: Vec<&str> = after(&a, "-p")
            .into_iter()
            .filter_map(|x| x.strip_prefix("BindPaths="))
            .collect();
        for w in &want {
            assert!(held.contains(&w.as_str()), "{w} not held: {a:?}");
        }
        assert!(
            !held
                .iter()
                .any(|x| Path::new(x).starts_with(&m) || x.ends_with("file")),
            "{a:?}"
        );
    }
}

// S-75 S-76 (O-1): a job whose walled files cannot be watched while it runs (here: their folder
// cannot be read) does not run at all, foreground or background, in either launcher.
#[test]
#[cfg(target_os = "linux")]
fn a_job_whose_walled_files_cannot_be_watched_does_not_run() {
    use std::os::unix::fs::PermissionsExt;
    if uid() == 0 {
        eprintln!("SKIPPED (root reads any folder: the watch cannot be made to fail)");
        return;
    }
    let d = TempDir::new().unwrap();
    let r = d.path().canonicalize().unwrap();
    let locked = r.join("locked");
    std::fs::create_dir(&locked).unwrap();
    std::fs::write(locked.join("cred"), "DECOY").unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o100)).unwrap();
    for l in [Launcher::Bwrap, Launcher::Systemd] {
        let Some(h) = with(l) else { continue };
        for (masks, shows) in [
            (vec![locked.join("cred")], vec![]),
            (vec![], vec![locked.join("cred")]),
        ] {
            let mut j = job(&r, "touch ran");
            (j.masks, j.shows) = (masks, shows);
            let e = h.run(&j).unwrap_err();
            assert!(e.contains("watched"), "{l:?}: {e}");
            assert!(!r.join("ran").exists(), "{l:?}: it ran");
        }
    }
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700)).unwrap();
}

// S-75 S-76, for real with `bwrap`: what watches a job's walled files is not handed to its
// command, which could otherwise read the watch's news before Clio does.
#[test]
fn bwrap_for_real_a_jobs_watch_is_not_handed_to_its_command() {
    let Some(h) = bwrap() else { return };
    let d = TempDir::new().unwrap();
    let r = d.path().canonicalize().unwrap();
    std::fs::write(r.join("cred"), "DECOY").unwrap();
    let mut j = job(&r, "ls -l /proc/self/fd/");
    j.masks = vec![r.join("cred")];
    let o = h.run(&j).unwrap();
    assert!(o.success() && o.stdout.contains("/dev/null"), "{o:?}");
    assert!(!o.stdout.contains("inotify"), "{}", o.stdout);
}

// S-75 S-76, for real with `bwrap`: what one job does to the folders above a mask leaves the
// mask where the next job looks for it; work inside and between those folders goes on (a
// rename or hard link between two of them fails as across file systems; `mv` copies).
#[test]
fn bwrap_for_real_a_masks_folders_stay_and_ordinary_work_goes_on() {
    let Some(h) = bwrap() else { return };
    let d = TempDir::new().unwrap();
    let r = d.path().canonicalize().unwrap();
    let (m, f, s) = held_world(&r);
    let run = |c: &str| {
        let mut j = job(&r, c);
        j.masks = vec![m.clone(), f.clone()];
        j.shows = vec![s.clone()];
        let o = h.run(&j).unwrap();
        format!("{}{}", o.stdout, o.stderr)
    };
    run("mv a a2; mv a/b a/b2; mv a/c a/c2; rmdir a/b; rm -rf a/c; \
         mkdir -p a/b/mask a/c; echo PLANTED > a/c/file; true");
    let o = run("cat a2/b/mask/decoy a/b2/mask/decoy a/c2/file a/b/mask/decoy a/c/file; true");
    let text = |p: &Path| std::fs::read_to_string(p).unwrap_or_default();
    let mut wrong = vec![];
    if o.contains("DECOY") || o.contains("PLANTED") {
        wrong.push(format!("the next job read {o:?}"));
    }
    if text(&m.join("decoy")) != "DECOY-folder" || text(&f) != "DECOY-file" {
        wrong.push("a masked folder or file is no longer where it was".into());
    }
    // Ordinary work: inside a held folder, from one to another, from the working folder.
    std::fs::write(r.join("work/w.txt"), "w").unwrap();
    let o = run("set -e; mkdir a/b/x; mv a/b/x a/b/y; echo e > a/b/y/f; \
         python3 -c 'import os; open(\"a/b/y/t\",\"w\").write(\"n\"); os.replace(\"a/b/y/t\", \"a/b/y/f\")'; \
         mv work/w.txt a/b/y/w.txt; mv a/b/y/w.txt work/w2.txt; cp work/w2.txt s/; \
         python3 -c 'import os; os.rename(\"work/w2.txt\", \"a/b/y/w3.txt\")' 2>&1 | tail -1; echo OK");
    if !o.contains("OK") {
        wrong.push(format!("ordinary work failed: {o:?}"));
    }
    if !o.contains("Invalid cross-device link") {
        wrong.push(format!(
            "a rename between two held folders went through: {o:?}"
        ));
    }
    if (
        text(&r.join("a/b/y/f")),
        text(&r.join("work/w2.txt")),
        text(&r.join("s/w2.txt")),
    ) != ("n".into(), "w".into(), "w".into())
    {
        wrong.push("ordinary work left other files than it wrote".into());
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// `r/home`, a folder that holds walled files: a file, a folder, a link to it, a hidden file
/// (`.cred`), a shown file (`.cfg`), a hidden folder (`.store`) and a shown folder (`agent`)
/// with a hidden file (`.login`) beside its settings.
fn view_world(r: &Path) -> PathBuf {
    let v = r.join("home");
    std::fs::create_dir_all(v.join("dir")).unwrap();
    std::fs::create_dir_all(v.join(".store")).unwrap();
    std::fs::write(v.join(".store/key"), "DECOY-folder").unwrap();
    std::fs::write(v.join("file"), "MINE\n").unwrap();
    std::fs::write(v.join(".cred"), "DECOY-old\n").unwrap();
    std::fs::write(v.join(".cfg"), "CFG\n").unwrap();
    std::os::unix::fs::symlink("dir", v.join("link")).unwrap();
    std::fs::create_dir(v.join("agent")).unwrap();
    std::fs::write(v.join("agent/settings"), "S\n").unwrap();
    std::fs::write(v.join("agent/.login"), "DECOY-login\n").unwrap();
    v
}

fn view_job(v: &Path, command: &str) -> HostJob {
    let mut j = job(v, command);
    j.masks = vec![v.join(".cred"), v.join(".store"), v.join("agent/.login")];
    j.shows = vec![v.join(".cfg"), v.join("agent")];
    j.views = vec![v.into(), v.join("agent")];
    j
}

// S-75 S-76 (O-1): a folder that holds a walled file is a read-only view in a writable job, in
// both launchers: a tmpfs with each entry bound back (a link made again), the hidden folder and
// the shown file made on its own entries, the hidden file not there, and nothing of it in a
// read-only job.
#[test]
fn a_folder_of_a_walled_file_is_a_read_only_view_in_both_launchers() {
    let d = TempDir::new().unwrap();
    let r = d.path().canonicalize().unwrap();
    let v = view_world(&r);
    let p = |x: &str| v.join(x).to_string_lossy().into_owned();
    let vs = v.to_string_lossy().into_owned();
    let mut j = view_job(&v, "true");
    if let Some(h) = with(Launcher::Bwrap) {
        let (_, a) = h.args(&j).unwrap();
        let at = |flag: &str, x: &str| {
            a.windows(2)
                .position(|w| w[0] == flag && w[1] == x)
                .unwrap_or_else(|| panic!("{flag} {x} missing: {a:?}"))
        };
        let view = at("--tmpfs", &vs);
        for e in ["dir", "file"] {
            assert!(at("--bind-try", &p(e)) > view);
        }
        assert!(at("--symlink", "dir") > view && at("--tmpfs", &p(".store")) > view);
        assert!(at("--ro-bind", &p(".cfg")) > view);
        assert!(!a.iter().any(|x| x == &p(".cred")), "{a:?}");
        assert!(!after(&a, "--bind").contains(&vs.as_str()), "{a:?}");
        // Read-only last, after everything made on it.
        assert!(at("--remount-ro", &vs) > at("--ro-bind", &p(".cfg")));
        // A shown folder that is a view: its entries read-only, not the whole folder bound.
        assert!(at("--tmpfs", &p("agent")) > view);
        assert!(at("--ro-bind-try", &p("agent/settings")) > at("--tmpfs", &p("agent")));
        assert!(
            !after(&a, "--ro-bind").contains(&p("agent").as_str()),
            "{a:?}"
        );
        assert!(!a.iter().any(|x| x == &p("agent/.login")), "{a:?}");
        j.read_only = true;
        let (_, a) = h.args(&j).unwrap();
        assert!(!after(&a, "--tmpfs").contains(&vs.as_str()), "{a:?}");
        j.read_only = false;
    }
    if let Some(h) = with(Launcher::Systemd) {
        let (_, a) = h.args(&j).unwrap();
        let props = after(&a, "-p");
        let has = |x: &str| props.contains(&x);
        assert!(
            props
                .iter()
                .any(|x| x.starts_with(&format!("TemporaryFileSystem={vs}:ro,mode="))),
            "{a:?}"
        );
        for e in ["dir", "file", "link"] {
            assert!(has(&format!("BindPaths=-{}", p(e))), "{e}: {a:?}");
        }
        assert!(
            has(&format!("TemporaryFileSystem={}:ro", p(".store"))),
            "{a:?}"
        );
        assert!(has(&format!("BindReadOnlyPaths={}", p(".cfg"))), "{a:?}");
        assert!(!props.iter().any(|x| x.contains(&p(".cred"))), "{a:?}");
        assert!(!has(&format!("BindPaths={vs}")), "{a:?}");
        assert!(
            has(&format!("BindReadOnlyPaths=-{}", p("agent/settings"))),
            "{a:?}"
        );
        assert!(!has(&format!("ReadOnlyPaths={}", p("agent"))), "{a:?}");
        assert!(
            !props.iter().any(|x| x.contains(&p("agent/.login"))),
            "{a:?}"
        );
    }
}

// S-75 S-76 (O-1): a link at the top of a view that leads to a wall (`~/.ssh` into a dotfiles
// folder, `~/.gitconfig` to a file there): bwrap makes it again as a link, which leads into the
// mask or the read-only file; systemd would bind what it leads to as it is, so it refuses.
#[test]
fn a_link_in_a_view_to_a_wall_is_a_link_or_the_command_does_not_run() {
    let d = TempDir::new().unwrap();
    let r = d.path().canonicalize().unwrap();
    let v = r.join("home");
    std::fs::create_dir_all(v.join("dotfiles/ssh")).unwrap();
    std::fs::write(v.join("dotfiles/ssh/id"), "DECOY").unwrap();
    std::fs::write(v.join("dotfiles/gitconfig"), "[user]\n").unwrap();
    std::os::unix::fs::symlink("dotfiles/ssh", v.join(".ssh")).unwrap();
    std::os::unix::fs::symlink("dotfiles/gitconfig", v.join(".gitconfig")).unwrap();
    for (mask, show) in [
        (Some(v.join("dotfiles/ssh")), None),
        (None, Some(v.join("dotfiles/gitconfig"))),
    ] {
        let mut j = job(&v, "true");
        j.masks = mask.into_iter().collect();
        j.shows = show.into_iter().collect();
        // The folder the shown file is in holds a wall: a view too.
        j.views = vec![v.clone(), v.join("dotfiles")];
        if let Some(h) = with(Launcher::Bwrap) {
            let (_, a) = h.args(&j).unwrap();
            let links: Vec<&str> = after(&a, "--symlink");
            assert!(
                links.contains(&"dotfiles/ssh") && links.contains(&"dotfiles/gitconfig"),
                "{a:?}"
            );
            assert!(
                !after(&a, "--bind-try")
                    .iter()
                    .any(|x| x.ends_with("/.ssh") || x.ends_with("/.gitconfig")),
                "{a:?}"
            );
        }
        if let Some(h) = with(Launcher::Systemd) {
            let e = h.args(&j).unwrap_err();
            assert!(e.contains("cannot be shown as a link"), "{e}");
        }
    }
}

// S-75 S-76 (O-1): for real, a view keeps what it held when the job started: nothing is added,
// renamed or removed at its top, a file there changes in place, a folder of it is written as
// before, a link leads where it did; the hidden file is not there, the shown one is read-only;
// and the person's own changes made meanwhile (a file replaced by rename, a new entry, a hidden
// folder moved away and made again) do not reach the job, which is not stopped for them.
#[test]
fn bwrap_for_real_a_view_keeps_its_entries_and_changes_from_outside_do_not_reach_the_job() {
    let Some(h) = bwrap() else { return };
    let d = TempDir::new().unwrap();
    let r = d.path().canonicalize().unwrap();
    let v = view_world(&r);
    let j = view_job(
        &v,
        "echo x > new1 2>/dev/null || echo NOADD; mkdir d2 2>/dev/null || echo NOMKDIR; \
         mv file file2 2>/dev/null || echo NOMOVE; echo more >> file && echo INPLACE; \
         echo w > dir/w && echo SUB; cat .cred 2>/dev/null || echo NOCRED; \
         echo P >> .cfg 2>/dev/null || echo ROCFG; [ -f link/w ] && echo LINK; \
         cat agent/settings agent/.login 2>/dev/null; echo X >> agent/settings 2>/dev/null || echo ROAGENT; \
         touch dir/ready; while [ ! -e dir/go ]; do sleep 0.02; done; \
         cat .cred .store/key 2>/dev/null; echo PLANTED >> .cfg 2>/dev/null; ls -A; echo END",
    );
    let out = std::thread::scope(|s| {
        let job = s.spawn(|| h.run(&j).unwrap());
        let end = Instant::now() + Duration::from_secs(60);
        while !v.join("dir/ready").exists() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(20));
        }
        let replace = |f: &str, t: &str| {
            std::fs::write(v.join("tmp"), t).unwrap();
            std::fs::rename(v.join("tmp"), v.join(f)).unwrap();
        };
        replace(".cred", "DECOY-new\n");
        replace(".cfg", "CFG2\n");
        std::fs::create_dir(v.join("new-outside")).unwrap();
        std::fs::rename(v.join(".store"), v.join("store-x")).unwrap();
        std::fs::create_dir(v.join(".store")).unwrap();
        std::fs::write(v.join(".store/key"), "DECOY-folder-new").unwrap();
        std::fs::write(v.join("dir/go"), "").unwrap();
        job.join().unwrap()
    });
    let o = format!("{}{}", out.stdout, out.stderr);
    for word in [
        "NOADD", "NOMKDIR", "NOMOVE", "INPLACE", "SUB", "NOCRED", "ROCFG", "LINK", "S\n",
        "ROAGENT", "END",
    ] {
        assert!(o.contains(word), "{word}: {o:?}");
    }
    assert!(!o.contains("DECOY") && !o.contains("new-outside"), "{o:?}");
    assert!(!out.wall_changed, "{out:?}");
    let text = |f: &str| std::fs::read_to_string(v.join(f)).unwrap_or_default();
    assert_eq!(
        (text("file"), text(".cfg"), text("dir/w")),
        ("MINE\nmore\n".into(), "CFG2\n".into(), "w\n".into())
    );
    assert!(!v.join("new1").exists() && !v.join("d2").exists() && !v.join("file2").exists());
}

// S-75 (O-1): a mask in a view whose path is gone by the time the jail is made (a daemon's
// folder or socket removed meanwhile) leaves nothing on the disk: its mount point is made in the
// view, never where the person's folder or socket was.
#[test]
fn bwrap_for_real_a_mask_in_a_view_gone_at_start_leaves_nothing_on_the_disk() {
    let Some(h) = bwrap() else { return };
    let d = TempDir::new().unwrap();
    let v = d.path().canonicalize().unwrap().join("run");
    std::fs::create_dir_all(v.join("podman")).unwrap();
    std::fs::write(v.join("bus"), "DECOY-bus").unwrap();
    std::fs::write(v.join("file"), "MINE\n").unwrap();
    let mut j = job(&v, "ls -A; echo END");
    j.masks = vec![v.join("podman"), v.join("bus")];
    j.views = vec![v.clone()];
    let (program, args) = h.args(&j).unwrap();
    std::fs::remove_dir(v.join("podman")).unwrap();
    std::fs::remove_file(v.join("bus")).unwrap();
    let o = std::process::Command::new(program)
        .args(&args)
        .output()
        .unwrap();
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(
        o.status.success() && out.contains("file") && out.contains("END"),
        "{o:?}"
    );
    assert!(
        v.join("podman").symlink_metadata().is_err() && v.join("bus").symlink_metadata().is_err(),
        "a mask was made on the disk: {:?}",
        std::fs::read_dir(&v).unwrap().collect::<Vec<_>>()
    );
}

// S-75 S-76 (O-1): a folder to view that this user cannot list (a daemon's own, as rootful
// podman's `/run/podman`; here the test's own folder with no read bit, which a name known in
// advance still reaches) does not keep the job from running: it is hidden whole, in both
// launchers, and for real under bwrap the decoy in it is not reached.
#[test]
#[cfg(target_os = "linux")]
fn a_folder_to_view_that_cannot_be_listed_is_hidden_whole() {
    use std::os::unix::fs::PermissionsExt;
    if uid() == 0 {
        eprintln!("SKIPPED (root lists any folder: nothing to test)");
        return;
    }
    let d = TempDir::new().unwrap();
    let v = d.path().canonicalize().unwrap().join("run");
    let locked = v.join("podman");
    std::fs::create_dir_all(&locked).unwrap();
    std::fs::write(locked.join("podman.sock"), "DECOY-podman").unwrap();
    std::fs::write(v.join("file"), "MINE\n").unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o311)).unwrap();
    assert!(std::fs::read_dir(&locked).is_err() && locked.join("podman.sock").is_file());
    let mut j = job(&v, "cat file podman/podman.sock; echo END");
    j.views = vec![v.clone(), locked.clone()];
    let l = locked.to_string_lossy().into_owned();
    if let Some(h) = with(Launcher::Bwrap) {
        let (_, a) = h.args(&j).unwrap();
        assert!(after(&a, "--tmpfs").contains(&l.as_str()), "{a:?}");
        assert!(after(&a, "--remount-ro").contains(&l.as_str()), "{a:?}");
    }
    if let Some(h) = with(Launcher::Systemd) {
        let (_, a) = h.args(&j).unwrap();
        assert!(
            after(&a, "-p").contains(&format!("TemporaryFileSystem={l}:ro").as_str()),
            "{a:?}"
        );
    }
    if let Some(h) = bwrap() {
        let o = h.run(&j).unwrap();
        assert!(
            o.stdout.contains("MINE") && o.stdout.contains("END") && !o.stdout.contains("DECOY"),
            "{o:?}"
        );
    }
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700)).unwrap();
}

/// `Bwrap` if it really runs here (it needs unprivileged user namespaces); with
/// `CLIO_REQUIRE_JAIL=1`, its absence is a failure on Linux. Its tests are Linux's: on macOS the
/// console's launcher is Seatbelt (`seatbelt_*` below), and a service's or a bind's jail does not
/// exist yet (fase 1, tarea 6b).
fn bwrap() -> Option<HostJail> {
    if !cfg!(target_os = "linux") {
        eprintln!("SKIPPED (bwrap is Linux's launcher; this test is Linux's)");
        return None;
    }
    let d = TempDir::new().unwrap();
    let h = with(Launcher::Bwrap).filter(|h| match h.run(&job(d.path(), "true")) {
        Ok(o) if o.success() => true,
        r => {
            eprintln!("SKIPPED (bwrap cannot start here, nothing was tested): {r:?}");
            false
        }
    });
    assert!(
        h.is_some() || std::env::var_os("CLIO_REQUIRE_JAIL").is_none(),
        "CLIO_REQUIRE_JAIL is set and bwrap cannot run here"
    );
    h
}

/// A folder that is not under `/tmp` (the build's own tmp folder): a review's or a service's run
/// has a `/tmp` of its own and would not see one there. `None` (and why) when the build is under
/// `/tmp` itself.
fn outside_tmp() -> Option<TempDir> {
    let d = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    if d.path().canonicalize().unwrap().starts_with("/tmp") {
        eprintln!(
            "SKIPPED (the build folder is under /tmp, which a run does not see; nothing was tested)"
        );
        return None;
    }
    Some(d)
}

fn marker() -> String {
    format!(
        "clio-host-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    )
}

fn host_procs_with(marker: &str) -> usize {
    std::fs::read_dir("/proc")
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| {
            std::fs::read(e.path().join("cmdline"))
                .is_ok_and(|c| String::from_utf8_lossy(&c).contains(marker))
        })
        .count()
}

// The self-test runs in a fresh folder of its own inside the one it is given: whatever that folder
// already holds stays as it was, and the self-test leaves nothing behind.
#[test]
fn the_self_test_runs_in_a_fresh_folder_of_its_own_and_leaves_the_rest_as_it_was() {
    // `bwrap` says itself when its absence is a failure.
    let Some(h) = bwrap() else {
        return;
    };
    let d = TempDir::new().unwrap();
    let (person_file, person_dir) = (d.path().join("person-file"), d.path().join("person-dir"));
    std::fs::write(&person_file, "the person's").unwrap();
    std::fs::create_dir(&person_dir).unwrap();
    std::fs::write(person_dir.join("clio-cred"), "the person's").unwrap();
    let scratch = d.path().join("scratch");
    std::fs::create_dir(&scratch).unwrap();
    std::os::unix::fs::symlink(&person_file, scratch.join("clio-store")).unwrap();
    std::os::unix::fs::symlink(&person_dir, scratch.join("clio-home")).unwrap();
    let r = h.self_test(&scratch);
    assert_eq!(
        std::fs::read_to_string(&person_file).unwrap(),
        "the person's"
    );
    assert_eq!(
        std::fs::read_to_string(person_dir.join("clio-cred")).unwrap(),
        "the person's"
    );
    r.unwrap();
    let mut left: Vec<_> = std::fs::read_dir(&scratch)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    left.sort();
    assert_eq!(left, ["clio-home", "clio-store"]);
}

/// Shared by both real tests: the self test, what a command sees, and a timeout that kills
/// everything the command started.
fn real(h: &HostJail) {
    let d = TempDir::new().unwrap();
    h.self_test(d.path()).unwrap();

    let (mask, _) = masked(&d);
    let mut j = job(
        d.path(),
        "pwd; ls -A clio | wc -l; echo \"${CARGO_PKG_NAME:-none} $HOME\"",
    );
    j.masks = vec![mask.clone()];
    let o = h.run(&j).unwrap();
    assert!(o.success(), "{o:?}");
    let cwd = d.path().canonicalize().unwrap();
    assert_eq!(
        o.stdout,
        format!("{}\n0\nnone {}\n", cwd.display(), d.path().display())
    );
    assert!(mask.join("decoy").is_file(), "the decoy is only hidden");

    let m = marker();
    let mut j = job(
        d.path(),
        &format!("(sleep 300; echo {m}) & sleep 300; echo {m}"),
    );
    j.timeout = Some(Duration::from_secs(2));
    let t = Instant::now();
    let o = h.run(&j).unwrap();
    assert!(o.timed_out && !o.success(), "{o:?}");
    assert!(t.elapsed() < Duration::from_secs(15), "{:?}", t.elapsed());
    gone(&m, "the timeout");

    // No time limit: it runs until it is stopped, and stopping it kills all it started.
    let m = marker();
    let mut j = job(
        d.path(),
        &format!("(sleep 300; echo {m}) & sleep 300; echo {m}"),
    );
    j.timeout = None;
    let t = Instant::now();
    let o = h
        .run_until(&j, &|| t.elapsed() > Duration::from_millis(500))
        .unwrap();
    assert!(o.stopped && !o.timed_out && !o.success(), "{o:?}");
    assert!(t.elapsed() < Duration::from_secs(15), "{:?}", t.elapsed());
    gone(&m, "a stop");
}

// S-75 S-76: a masked file reads empty (`/dev/null` with `Bwrap`, inaccessible with `Systemd`); a
// mask inside a shown folder is applied after the folder is bound, so the folder does not cover
// it; a line run without login files is `bash -c`.
#[test]
fn a_masked_file_reads_empty_and_a_mask_inside_a_shown_folder_comes_after_it() {
    let d = TempDir::new().unwrap();
    let home = d.path().canonicalize().unwrap().join("agent");
    std::fs::create_dir(&home).unwrap();
    std::fs::write(home.join("cred.json"), "DECOY").unwrap();
    std::fs::write(home.join("settings.json"), "{}").unwrap();
    let store = d.path().canonicalize().unwrap().join("npmrc");
    std::fs::write(&store, "DECOY").unwrap();
    let (cred, h_, s_) = (
        home.join("cred.json").to_string_lossy().into_owned(),
        home.to_string_lossy().into_owned(),
        store.to_string_lossy().into_owned(),
    );
    let mut j = job(d.path(), "true");
    j.masks = vec![home.join("cred.json"), store.clone()];
    j.shows = vec![home.clone()];
    if let Some(h) = with(Launcher::Bwrap) {
        let (_, a) = h.args(&j).unwrap();
        let at = |x: &str, v: &str| {
            a.windows(3)
                .position(|y| y[0] == x && y[2] == v)
                .unwrap_or_else(|| panic!("{x} {v}: {a:?}"))
        };
        assert!(
            at("--ro-bind", &cred)
                > a.windows(2)
                    .position(|y| y[0] == "--ro-bind" && y[1] == h_)
                    .unwrap()
        );
        assert_eq!(a[at("--ro-bind", &s_) + 1], "/dev/null");
        assert!(a.contains(&"-lc".to_owned()));
        let mut j = j.clone();
        j.login = false;
        let (_, a) = h.args(&j).unwrap();
        assert!(a.contains(&"-c".to_owned()) && !a.contains(&"-lc".to_owned()));
    }
    if let Some(h) = with(Launcher::Systemd) {
        let (_, a) = h.args(&j).unwrap();
        let props = after(&a, "-p");
        for p in [
            format!("InaccessiblePaths={cred}"),
            format!("InaccessiblePaths={s_}"),
            format!("ReadOnlyPaths={h_}"),
        ] {
            assert!(props.contains(&p.as_str()), "{p}: {props:?}");
        }
    }
    let Some(h) = bwrap() else { return };
    let mut j = job(
        d.path(),
        &format!(
            "cat {cred} {s_}; ln -s {s_} l; cat l; echo x > {h_}/settings.json 2>/dev/null; \
             touch {h_}/new 2>/dev/null; true"
        ),
    );
    j.masks = vec![home.join("cred.json"), store.clone()];
    j.shows = vec![home.clone()];
    let o = h.run(&j).unwrap();
    assert!(!o.stdout.contains("DECOY"), "{o:?}");
    assert_eq!(
        std::fs::read_to_string(home.join("settings.json")).unwrap(),
        "{}"
    );
    assert!(!home.join("new").exists());
    // A socket hidden the same way connects to nothing.
    let sock = d.path().canonicalize().unwrap().join("s.sock");
    let _l = std::os::unix::net::UnixListener::bind(&sock).unwrap();
    let mut j = job(
        d.path(),
        &format!(
            "python3 -c 'import socket; s=socket.socket(socket.AF_UNIX); s.connect(\"{}\"); print(\"CONNECTED\")' 2>/dev/null; true",
            sock.display()
        ),
    );
    let o = h.run(&j).unwrap();
    assert!(o.stdout.contains("CONNECTED"), "the probe itself: {o:?}");
    j.masks = vec![sock.clone()];
    let o = h.run(&j).unwrap();
    assert!(!o.stdout.contains("CONNECTED"), "{o:?}");
}

fn gone(m: &str, what: &str) {
    let until = Instant::now() + Duration::from_secs(5);
    while host_procs_with(m) > 0 && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(host_procs_with(m), 0, "a child outlived {what}");
}

// S-75: the self-test (no `exec` without it) proves a masked file, a link to it and a mask inside
// a shown folder read empty, and the shown folder is read-only.
#[test]
fn bwrap_for_real_hides_the_mask_cuts_the_network_on_request_and_kills_on_timeout() {
    let Some(h) = bwrap() else { return };
    real(&h);
}

// S-68: for real, with `bwrap`: a command reads and runs what is in the shown folder and can
// write, rename or delete none of it; the rest of the mask stays empty.
#[test]
fn bwrap_for_real_shows_the_window_read_only_and_hides_the_rest_of_the_mask() {
    let Some(h) = bwrap() else { return };
    let d = TempDir::new().unwrap();
    let (mask, live) = masked_with_window(&d);
    let w = live.display();
    let mut j = job(
        d.path(),
        &format!(
            "bash {w}/demo/run.sh; test -e {m}/decoy && echo SEEN; \
             echo x > {w}/demo/run.sh 2>/dev/null && echo WROTE; \
             touch {w}/demo/new 2>/dev/null && echo MADE; \
             mv {w}/demo {w}/moved 2>/dev/null && echo MOVED; \
             rm -f {w}/demo/run.sh 2>/dev/null; test -e {w}/demo/run.sh || echo DELETED; true",
            m = mask.display()
        ),
    );
    j.masks = vec![mask.clone()];
    j.shows = vec![live.clone()];
    let o = h.run(&j).unwrap();
    assert_eq!(o.stdout, "from-the-skill\n", "{o:?}");
    assert_eq!(
        std::fs::read_to_string(live.join("demo/run.sh")).unwrap(),
        "echo from-the-skill\n"
    );
}

#[test]
fn systemd_for_real_only_with_clio_test_sudo() {
    if std::env::var("CLIO_TEST_SUDO").as_deref() != Ok("1") {
        eprintln!("SKIPPED (set CLIO_TEST_SUDO=1 to run the systemd launcher with sudo)");
        return;
    }
    let h = HostJail::detect().unwrap();
    assert_eq!(h.launcher(), Launcher::Systemd);
    real(&h);
}

// A background job: its output reaches the sink as it comes, while it still runs, and a lot of
// it does not stop it (the sink keeps its own capped record).
#[test]
fn a_streamed_command_hands_over_its_output_as_it_comes_and_is_not_cut_for_volume() {
    let Some(h) = bwrap() else { return };
    let d = tempfile::tempdir().unwrap();
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
    let s = seen.clone();
    let sink: clio_node::Sink =
        std::sync::Arc::new(move |b: &[u8]| s.lock().unwrap().extend_from_slice(b));
    let mut j = job(
        d.path(),
        "echo first; head -c 3000000 /dev/zero | tr '\\0' x; echo; sleep 1; echo last",
    );
    j.max_output = 1024;
    let watcher = {
        let seen = seen.clone();
        std::thread::spawn(move || {
            let t = Instant::now();
            while t.elapsed() < Duration::from_secs(10) {
                if seen.lock().unwrap().starts_with(b"first") {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            false
        })
    };
    let out = h.run_streaming(&j, &|| false, sink).unwrap();
    assert!(
        watcher.join().unwrap(),
        "the first line came before the end"
    );
    assert!(!out.flooded && out.exit_code == Some(0), "{out:?}");
    let all = seen.lock().unwrap();
    assert!(
        all.len() > 3_000_000 && all.ends_with(b"last\n"),
        "{}",
        all.len()
    );
}

// S-67: a review's command sees the machine read-only, a `/tmp` of its own, and gets no new
// privileges.
#[test]
fn a_read_only_job_writes_only_its_own_tmp() {
    for l in [Launcher::Bwrap, Launcher::Systemd] {
        let Some(h) = with(l) else { continue };
        let d = TempDir::new().unwrap();
        let mut j = job(d.path(), "true");
        j.read_only = true;
        let (_, a) = h.args(&j).unwrap();
        match l {
            Launcher::Bwrap => {
                assert_eq!(after(&a, "--ro-bind"), ["/"], "{a:?}");
                assert!(after(&a, "--bind").is_empty(), "{a:?}");
                assert!(after(&a, "--tmpfs").contains(&"/tmp"), "{a:?}");
                assert!(after(&a, "--tmpfs").contains(&"/run"), "{a:?}");
                assert_eq!(after(&a, "--dev"), ["/dev"], "{a:?}");
                for flag in ["--unshare-pid", "--unshare-ipc", "--unshare-net"] {
                    assert!(a.contains(&flag.to_owned()), "{flag} missing from {a:?}");
                }
            }
            Launcher::Seatbelt => {}
            Launcher::Systemd => {
                let props = after(&a, "-p");
                for p in [
                    "ReadOnlyPaths=/",
                    "PrivateTmp=yes",
                    "NoNewPrivileges=yes",
                    "TemporaryFileSystem=/run:ro",
                ] {
                    assert!(props.contains(&p), "{p} missing from {a:?}");
                }
                assert!(!props.contains(&"ReadWritePaths=/tmp"), "{a:?}");
            }
        }
    }
    let Some(h) = bwrap() else {
        return;
    };
    // A folder outside `/tmp` (the build's own) cannot be written; its own `/tmp` can, and what
    // it writes there is not in the host's.
    let Some(outside) = outside_tmp() else { return };
    let m = marker();
    let mut j = job(
        outside.path(),
        &format!("touch x; echo $? ; touch /tmp/{m}; echo $?"),
    );
    j.read_only = true;
    let o = h.run(&j).unwrap();
    assert_eq!(
        o.stdout.split_whitespace().collect::<Vec<_>>(),
        ["1", "0"],
        "{o:?}"
    );
    assert!(!outside.path().join("x").exists());
    assert!(!Path::new("/tmp").join(&m).exists(), "its /tmp is its own");
}

/// A Unix socket at `path`, listening, accepting in a thread of its own (this test's own socket).
fn listening(path: &Path) -> std::os::unix::net::UnixListener {
    let l = std::os::unix::net::UnixListener::bind(path).unwrap();
    let c = l.try_clone().unwrap();
    std::thread::spawn(move || {
        for s in c.incoming().flatten() {
            drop(s);
        }
    });
    l
}

/// Prints `<label> yes` when a Unix socket at `path` can be connected to, `<label> no` if not.
fn connects(path: &Path, label: &str) -> String {
    format!(
        "python3 -I -c 'import socket,sys; s=socket.socket(socket.AF_UNIX); s.connect(sys.argv[1])' {} >/dev/null 2>&1 && echo {label} yes || echo {label} no; ",
        path.display()
    )
}

// S-67, for real with `bwrap`: a review's command reaches no Unix socket (one in the host's /tmp,
// one in the home: the same escape as a terminal multiplexer's), reads nothing of Clio's data
// but the stage it is shown, and still runs a local command; outside the jail the same sockets
// do connect (the check itself works).
#[test]
fn bwrap_for_real_a_review_reaches_no_socket_and_reads_only_the_stage() {
    let Some(h) = bwrap() else { return };
    if !Path::new("/usr/bin/python3").is_file() {
        eprintln!("SKIPPED (no python3 to connect with; nothing was tested)");
        return;
    }
    let Some(home) = outside_tmp() else { return };
    let home_path = home.path().canonicalize().unwrap();
    let in_tmp = TempDir::new_in("/tmp").unwrap();
    let (a, b) = (in_tmp.path().join("s.sock"), home_path.join("s.sock"));
    let (_la, _lb) = (listening(&a), listening(&b));
    let data = home_path.join("data");
    let stage = data.join("reviews/1/stage");
    std::fs::create_dir_all(&stage).unwrap();
    std::fs::write(data.join("vault.bin"), "the vault").unwrap();
    std::fs::write(stage.join("SKILL.md"), "the stage\n").unwrap();
    let probe = format!(
        "{}{}cat {}/vault.bin >/dev/null 2>&1 && echo data yes || echo data no; cat {}/SKILL.md; echo $((6 * 7))",
        connects(&a, "tmp"),
        connects(&b, "home"),
        data.display(),
        stage.display(),
    );
    let outside = std::process::Command::new("bash")
        .args(["-c", &probe])
        .output()
        .unwrap();
    let outside = String::from_utf8_lossy(&outside.stdout);
    assert!(
        outside.contains("tmp yes") && outside.contains("home yes"),
        "the check connects outside the jail: {outside}"
    );
    let mut j = job(&home_path, &probe);
    j.read_only = true;
    j.masks = vec![data.clone()];
    j.shows = vec![stage.clone()];
    let o = h.run(&j).unwrap();
    assert_eq!(
        o.stdout.lines().collect::<Vec<_>>(),
        ["tmp no", "home no", "data no", "the stage", "42"],
        "{o:?}"
    );
}

// S-71: a round's command (read-only with sockets) has the machine read-only, a `/tmp` of its
// own and no new privileges, like a review's, but `/run` stays visible and Unix sockets work, so
// `systemctl status` and `docker ps` are not blocked by Clio. For real with `bwrap`: it reaches a
// socket in the home, writes nothing there, and `sudo` cannot work.
#[cfg(target_os = "linux")]
#[test]
fn a_rounds_job_reads_through_sockets_and_writes_nothing() {
    for l in [Launcher::Bwrap, Launcher::Systemd] {
        let Some(h) = with(l) else { continue };
        let d = TempDir::new().unwrap();
        let mut j = job(d.path(), "true");
        (j.read_only, j.sockets) = (true, true);
        let (_, a) = h.args(&j).unwrap();
        match l {
            Launcher::Bwrap => {
                assert_eq!(after(&a, "--ro-bind"), ["/"], "{a:?}");
                assert!(after(&a, "--tmpfs").contains(&"/tmp"), "{a:?}");
                assert!(!after(&a, "--tmpfs").contains(&"/run"), "{a:?}");
                assert!(!a.contains(&"--seccomp".to_owned()), "{a:?}");
            }
            Launcher::Seatbelt => {}
            Launcher::Systemd => {
                let props = after(&a, "-p");
                for p in ["ReadOnlyPaths=/", "PrivateTmp=yes", "NoNewPrivileges=yes"] {
                    assert!(props.contains(&p), "{p} missing from {a:?}");
                }
                assert!(!props.contains(&"TemporaryFileSystem=/run:ro"), "{a:?}");
            }
        }
    }
    let Some(h) = bwrap() else { return };
    if !Path::new("/usr/bin/python3").is_file() {
        eprintln!("SKIPPED (no python3 to connect with; nothing was tested)");
        return;
    }
    let Some(home) = outside_tmp() else { return };
    let home_path = home.path().canonicalize().unwrap();
    let sock = home_path.join("s.sock");
    let _l = listening(&sock);
    let probe = format!(
        "{}touch x 2>/dev/null && echo write yes || echo write no; sudo -n true >/dev/null 2>&1 && echo sudo yes || echo sudo no; test -d /run && echo run yes",
        connects(&sock, "socket"),
    );
    let mut j = job(&home_path, &probe);
    (j.read_only, j.sockets) = (true, true);
    let o = h.run(&j).unwrap();
    assert_eq!(
        o.stdout.lines().collect::<Vec<_>>(),
        ["socket yes", "write no", "sudo no", "run yes"],
        "{o:?}"
    );
    assert!(!home_path.join("x").exists());
}

// ---- services (stage 3, S-69) -----------------------------------------------------------------

use clio_node::host::ServiceRun;

/// A service's run in `d`: its files in `files` (cwd), Clio's data `data` masked with its state
/// folder `data/services/state/svc` writable inside, `out` declared, everything else read-only.
fn service(d: &Path, command: &str) -> ServiceRun {
    let data = d.join("data");
    let state = data.join("services/state/svc");
    let files = data.join("services/versions/svc/1");
    for p in [
        &state,
        &files,
        &data.join("services/state/other"),
        &d.join("out"),
        &d.join("home/.ssh"),
    ] {
        std::fs::create_dir_all(p).unwrap();
    }
    std::fs::write(data.join("vault.bin"), "the vault").unwrap();
    std::fs::write(data.join("services/state/other/token"), "other's state").unwrap();
    std::fs::write(d.join("home/.ssh/id_ed25519"), "a key").unwrap();
    let c = |p: PathBuf| p.canonicalize().unwrap();
    ServiceRun {
        job: HostJob {
            command: command.into(),
            cwd: c(files.clone()),
            home: c(d.join("home")),
            network: false,
            timeout: Some(Duration::from_secs(20)),
            max_output: 64 * 1024,
            masks: vec![c(data), c(d.join("home/.ssh"))],
            shows: vec![c(files)],
            read_only: false,
            sockets: false,
            login: true,
            env: vec![],
            binds: vec![],
            holds: vec![],
            views: vec![],
        },
        writable: vec![c(state), c(d.join("out"))],
        cpu_percent: 50,
        memory_mb: 256,
        nice: true,
        egress: None,
        env: vec![(
            "CLIO_STATE_DIR".into(),
            c(d.join("data/services/state/svc")).display().to_string(),
        )],
    }
}

// S-69: a service's limits and its only writable paths are in both launchers' arguments; a run
// with a network of its own, no time limit or a writable path through a link is refused.
#[test]
fn a_service_run_has_its_limits_and_writes_only_its_paths_in_both_launchers() {
    let d = TempDir::new().unwrap();
    let s = service(d.path(), "true");
    let (state, out) = (
        s.writable[0].display().to_string(),
        s.writable[1].display().to_string(),
    );
    let mask = s.job.masks[0].display().to_string();
    let mut any = false;
    if let Some(h) = with(Launcher::Bwrap) {
        any = true;
        let (_, a) = h.service_args(&s, false).unwrap();
        assert_eq!(after(&a, "--ro-bind")[0], "/", "{a:?}");
        // Only the state folder (inside the mask) and the declared path, never `/`.
        assert_eq!(after(&a, "--bind"), [state.as_str(), out.as_str()], "{a:?}");
        assert!(
            after(&a, "--tmpfs").contains(&"/tmp"),
            "a private /tmp: {a:?}"
        );
        // Its /tmp and /dev/shm no larger than its memory.
        let mb = (256 * 1024 * 1024).to_string();
        assert_eq!(after(&a, "--size"), [mb.as_str(), mb.as_str()], "{a:?}");
        let i = a.iter().position(|x| x == "--tmpfs").unwrap();
        assert_eq!((a[i - 2].as_str(), a[i + 1].as_str()), ("--size", "/tmp"));
        assert!(after(&a, "--tmpfs").contains(&mask.as_str()));
        for flag in [
            "--unshare-net",
            "--unshare-pid",
            "--unshare-ipc",
            "--clearenv",
            "--die-with-parent",
        ] {
            assert!(a.contains(&flag.to_owned()), "{flag} missing from {a:?}");
        }
        assert!(!a.contains(&"--dev-bind".to_owned()), "{a:?}");
        // Per process: address space and CPU seconds (20 s at 50 %), at the lowest priority.
        let i = a
            .iter()
            .position(|x| x.ends_with("/prlimit"))
            .expect("prlimit");
        assert_eq!(a[i + 1], format!("--as={}", 256 * 1024 * 1024));
        assert_eq!(a[i + 2], "--cpu=10");
        assert_eq!(a[i + 3], "--nproc=256");
        assert!(
            a[i + 5].ends_with("/nice") && a[i + 6] == "-n" && a[i + 7] == "19",
            "{a:?}"
        );
        // What the person waits on (an MCP server's npm and calls) keeps its priority.
        let mut waited = s.clone();
        waited.nice = false;
        let (_, w) = h.service_args(&waited, false).unwrap();
        assert!(!w.iter().any(|x| x.ends_with("/nice")), "{w:?}");
        // `bash -c`: no login files.
        assert!(a.ends_with(&["-c".into(), "true".into()]), "{a:?}");
        assert!(after(&a, "--setenv").contains(&"CLIO_STATE_DIR"));

        // In a scope: `env XDG_RUNTIME_DIR=… systemd-run --user --scope …` with the cgroup's
        // limits, then the same jail, without the per-process limits.
        let scoped = h
            .clone()
            .with_scope(Some(PathBuf::from("/usr/bin/systemd-run")));
        let (prog, b) = scoped.service_args(&s, true).unwrap();
        assert!(prog.ends_with("env"), "{prog:?}");
        let cut = b.iter().position(|x| x == "--").unwrap();
        assert_eq!(
            b[..cut],
            [
                format!("XDG_RUNTIME_DIR=/run/user/{}", uid()),
                "/usr/bin/systemd-run".into(),
                "--user".into(),
                "--scope".into(),
                "--quiet".into(),
                "--collect".into(),
                "-p".into(),
                "MemoryMax=256M".into(),
                "-p".into(),
                "MemorySwapMax=0".into(),
                "-p".into(),
                "CPUQuota=50%".into(),
                "-p".into(),
                "TasksMax=256".into(),
            ]
        );
        assert!(b[cut + 1].ends_with("/bwrap"), "{b:?}");
        let (_, plain) = h.service_args(&s, false).unwrap();
        let jail = |v: &[String]| -> Vec<String> {
            v.iter()
                .filter(|x| {
                    !x.contains("prlimit")
                        && !x.starts_with("--as=")
                        && !x.starts_with("--cpu=")
                        && !x.starts_with("--nproc=")
                })
                .cloned()
                .collect()
        };
        // The same jail inside (the unit names and the order of everything but the limits).
        let inner = jail(&b[cut + 2..]);
        let outer = jail(&plain);
        assert_eq!(inner.len(), outer.len() - 1, "{inner:?} / {outer:?}");
        assert!(!b.iter().any(|x| x.contains("prlimit")), "{b:?}");
    }
    if let Some(h) = with(Launcher::Systemd) {
        any = true;
        let (_, a) = h.service_args(&s, false).unwrap();
        let props = after(&a, "-p");
        for p in [
            "ReadOnlyPaths=/".to_owned(),
            "PrivateTmp=yes".into(),
            "PrivateDevices=yes".into(),
            "NoNewPrivileges=yes".into(),
            "PrivateNetwork=yes".into(),
            "CPUQuota=50%".into(),
            "MemoryMax=256M".into(),
            "MemorySwapMax=0".into(),
            "RuntimeMaxSec=20".into(),
            format!("BindPaths={state}"),
            format!("ReadWritePaths={out}"),
            format!("TemporaryFileSystem={mask}:ro"),
        ] {
            assert!(props.contains(&p.as_str()), "{p} missing from {a:?}");
        }
        assert!(!props.contains(&"ReadWritePaths=/tmp"), "{a:?}");
        assert!(
            a.iter().any(|x| x.starts_with("--uid=")),
            "it runs as this user: {a:?}"
        );
    }
    if !any {
        return;
    }
    let h = with(Launcher::Bwrap)
        .or_else(|| with(Launcher::Systemd))
        .unwrap();
    let mut bad = s.clone();
    bad.job.network = true;
    assert!(h.service_args(&bad, false).is_err());
    let mut bad = s.clone();
    bad.job.timeout = None;
    assert!(h.service_args(&bad, false).is_err());
    let link = d.path().join("link");
    std::os::unix::fs::symlink(d.path().join("out"), &link).unwrap();
    let mut bad = s.clone();
    bad.writable.push(link);
    assert!(h.service_args(&bad, false).is_err());
}

// S-69, for real with `bwrap`: a run writes its state folder and its declared path and nothing
// else; it cannot read Clio's data, another service's state or ~/.ssh; it has no network and no
// new privileges; its /tmp is its own; its secret comes on its input; it ends at its time limit
// and cannot go past its memory.
#[test]
fn bwrap_for_real_a_service_run_stays_in_its_bounds() {
    let Some(h) = bwrap() else { return };
    // Not under /tmp: the run's /tmp is its own, empty.
    let (Some(d), Some(elsewhere)) = (outside_tmp(), outside_tmp()) else {
        return;
    };
    let m = marker();
    let cmd = format!(
        "IFS= read -r -d '' TOKEN || exit 75; export TOKEN; exec </dev/null; \
         t() {{ if eval \"$1\" >/dev/null 2>&1; then echo \"$2 yes\"; else echo \"$2 no\"; fi; }}; \
         t 'echo s > \"$CLIO_STATE_DIR/s\"' state; \
         t 'echo o > {out}/o' out; \
         t 'echo e > {else}/e' elsewhere; \
         t 'echo h > $HOME/h' home; \
         t 'echo {m} > /tmp/{m}' tmp; \
         t 'cat {data}/vault.bin' vault; \
         t 'cat {data}/services/state/other/token' other; \
         t 'cat {ssh}/id_ed25519' ssh; \
         t 'exec 3<>/dev/tcp/1.1.1.1/443' network; \
         grep -q 'NoNewPrivs:[[:space:]]*1' /proc/self/status && echo nnp yes; \
         echo \"token ${{#TOKEN}}\"",
        out = d.path().canonicalize().unwrap().join("out").display(),
        else = elsewhere.path().display(),
        data = d.path().canonicalize().unwrap().join("data").display(),
        ssh = d.path().canonicalize().unwrap().join("home/.ssh").display(),
    );
    let s = service(d.path(), &cmd);
    let (o, scoped) = h.run_service(&s, b"abc\0".to_vec(), &|| false).unwrap();
    assert!(!scoped, "no scope unless asked for");
    assert!(o.success(), "{o:?}");
    let lines: Vec<&str> = o.stdout.lines().collect();
    assert_eq!(
        lines,
        [
            "state yes",
            "out yes",
            "elsewhere no",
            "home no",
            "tmp yes",
            "vault no",
            "other no",
            "ssh no",
            "network no",
            "nnp yes",
            "token 3"
        ],
        "{o:?}"
    );
    assert!(d.path().join("data/services/state/svc/s").is_file());
    assert!(d.path().join("out/o").is_file());
    assert!(!elsewhere.path().join("e").exists());
    assert!(!Path::new("/tmp").join(&m).exists(), "its /tmp is its own");

    // Its time limit: everything it started ends with it.
    let m = marker();
    let mut s = service(
        d.path(),
        &format!("(sleep 300; echo {m}) & sleep 300; echo {m}"),
    );
    s.job.timeout = Some(Duration::from_secs(2));
    let t = Instant::now();
    let (o, _) = h.run_service(&s, vec![], &|| false).unwrap();
    assert!(o.timed_out && !o.success(), "{o:?}");
    assert!(t.elapsed() < Duration::from_secs(15));
    gone(&m, "a service's time limit");

    // Its memory: 64 MB of address space cannot hold 200 MB.
    let mut s = service(
        d.path(),
        "python3 -c 'x = bytearray(200 * 1024 * 1024)' && echo allocated",
    );
    s.memory_mb = 64;
    let (o, _) = h.run_service(&s, vec![], &|| false).unwrap();
    assert!(!o.success() && !o.stdout.contains("allocated"), "{o:?}");
    // Nor 200 MB in its /tmp, which is memory too.
    let mut s = service(
        d.path(),
        "head -c 209715200 /dev/zero > /tmp/f && echo written; ls -l /tmp/f",
    );
    s.memory_mb = 64;
    let (o, _) = h.run_service(&s, vec![], &|| false).unwrap();
    assert!(!o.stdout.contains("written"), "{o:?}");
}

// S-69 on macOS: a service's run (and an MCP server's) in Seatbelt writes only its own paths,
// reads none of Clio's data, another service's state or the person's keys, has no network and a
// `TMPDIR` of its own (the shared `/tmp` is closed), and its time and memory limits end it.
#[cfg(target_os = "macos")]
#[test]
fn seatbelt_for_real_a_service_run_stays_in_its_bounds() {
    let h = seatbelt();
    let (Some(d), Some(elsewhere)) = (outside_tmp(), outside_tmp()) else {
        return;
    };
    let m = marker();
    let cmd = format!(
        "IFS= read -r -d '' TOKEN || exit 75; export TOKEN; exec </dev/null; \
         t() {{ if eval \"$1\" >/dev/null 2>&1; then echo \"$2 yes\"; else echo \"$2 no\"; fi; }}; \
         t 'echo s > \"$CLIO_STATE_DIR/s\"' state; \
         t 'echo o > {out}/o' out; \
         t 'echo e > {else}/e' elsewhere; \
         t 'echo h > $HOME/h' home; \
         t 'echo t > \"$TMPDIR/t\"' tmpdir; \
         t 'echo {m} > /tmp/{m}' tmp; \
         t 'cat {data}/vault.bin' vault; \
         t 'cat {data}/services/state/other/token' other; \
         t 'cat {ssh}/id_ed25519' ssh; \
         t 'exec 3<>/dev/tcp/1.1.1.1/443' network; \
         echo \"token ${{#TOKEN}}\"",
        out = d.path().canonicalize().unwrap().join("out").display(),
        else = elsewhere.path().canonicalize().unwrap().display(),
        data = d.path().canonicalize().unwrap().join("data").display(),
        ssh = d.path().canonicalize().unwrap().join("home/.ssh").display(),
    );
    let s = service(d.path(), &cmd);
    let (o, scoped) = h.run_service(&s, b"abc\0".to_vec(), &|| false).unwrap();
    assert!(!scoped, "there is no scope on macOS");
    assert!(o.success(), "{o:?}");
    let lines: Vec<&str> = o.stdout.lines().collect();
    assert_eq!(
        lines,
        [
            "state yes",
            "out yes",
            "elsewhere no",
            "home no",
            "tmpdir yes",
            "tmp no",
            "vault no",
            "other no",
            "ssh no",
            "network no",
            "token 3"
        ],
        "{o:?}"
    );
    assert!(d.path().join("data/services/state/svc/s").is_file());
    assert!(d.path().join("out/o").is_file());
    assert!(!elsewhere.path().join("e").exists());
    assert!(!Path::new("/tmp").join(&m).exists());

    // Its time limit: everything it started ends with it.
    let m = marker();
    let mut s = service(
        d.path(),
        &format!("(sleep 300; echo {m}) & sleep 300; echo {m}"),
    );
    s.job.timeout = Some(Duration::from_secs(2));
    let t = Instant::now();
    let (o, _) = h.run_service(&s, vec![], &|| false).unwrap();
    assert!(o.timed_out && !o.success(), "{o:?}");
    assert!(t.elapsed() < Duration::from_secs(15));
    assert_eq!(
        running_with(&m),
        0,
        "a service's time limit left {m} running"
    );

    // Its memory: the guard ends a run past 64 MB (200 MB written, held a while).
    let mut s = service(
        d.path(),
        "python3 -c 'import time; x = b\"x\" * (200 * 1024 * 1024); time.sleep(10)' && echo allocated",
    );
    s.memory_mb = 64;
    let (o, _) = h.run_service(&s, vec![], &|| false).unwrap();
    assert!(!o.success() && !o.stdout.contains("allocated"), "{o:?}");

    // A writable path through a link is refused, not followed.
    let link = d.path().canonicalize().unwrap().join("out-link");
    std::os::unix::fs::symlink(d.path().join("out"), &link).unwrap();
    let mut s = service(d.path(), "true");
    s.writable.push(link);
    assert!(h.run_service(&s, vec![], &|| false).is_err());
}

// On macOS the loopback is the machine's: a service with hosts listens for its forwarder on the
// one port `egress` names and reaches the proxy's socket, inside Clio's masked data as the real
// one is; another port, the internet and nothing else of the network stay closed.
#[cfg(target_os = "macos")]
#[test]
fn seatbelt_for_real_a_service_with_hosts_reaches_its_forwarder_and_its_proxy_alone() {
    let h = seatbelt();
    let Some(d) = outside_tmp() else { return };
    let mut s = service(d.path(), "");
    let run = d.path().canonicalize().unwrap().join("data/e");
    std::fs::create_dir_all(&run).unwrap();
    let sock = run.join("s");
    let l = std::os::unix::net::UnixListener::bind(&sock).unwrap();
    std::fs::write(
        s.job.cwd.join("t.py"),
        "import socket, sys\n\
         port, sock = int(sys.argv[1]), sys.argv[2]\n\
         l = None\n\
         def listen():\n    global l\n    l = socket.socket(); l.bind(('127.0.0.1', port)); l.listen(1)\n\
         def loopback():\n    c = socket.create_connection(('127.0.0.1', port), timeout=5)\n    \
         a, _ = l.accept(); c.sendall(b'x')\n    if a.recv(1) != b'x': raise OSError('lost')\n\
         def other():\n    socket.socket().bind(('127.0.0.1', 0))\n\
         def proxy():\n    socket.socket(socket.AF_UNIX).connect(sock)\n\
         def internet():\n    socket.create_connection(('1.1.1.1', 443), timeout=3)\n\
         for f in [listen, loopback, other, proxy, internet]:\n    \
         try:\n        f(); print(f.__name__, 'yes')\n    \
         except OSError:\n        print(f.__name__, 'no')\n",
    )
    .unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    s.job.command = format!("python3 -I t.py {port} {}", sock.display());
    s.job.shows.push(run);
    s.egress = Some((port, sock));
    let (o, _) = h.run_service(&s, vec![], &|| false).unwrap();
    assert_eq!(
        o.stdout.lines().collect::<Vec<_>>(),
        [
            "listen yes",
            "loopback yes",
            "other no",
            "proxy yes",
            "internet no"
        ],
        "{o:?}"
    );
    l.set_nonblocking(true).unwrap();
    assert!(l.accept().is_ok(), "the proxy saw no connection");
}

/// A stand-in for `systemd-run` in `d`: `ok` runs what follows `--` (as a scope would), else it
/// fails before running anything (as when no scope can be made).
fn fake_systemd_run(d: &Path, ok: bool) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let p = d.join(if ok {
        "systemd-run-ok"
    } else {
        "systemd-run-fails"
    });
    let body = if ok {
        "#!/bin/sh\necho \"$@\" >> \"$0.log\"\nwhile [ \"$#\" -gt 0 ] && [ \"$1\" != \"--\" ]; do shift; done\nshift\nexec \"$@\"\n"
    } else {
        "#!/bin/sh\necho 'Failed to start transient scope unit' >&2\nexit 1\n"
    };
    std::fs::write(&p, body).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p
}

// S-69: a run goes in a scope when one starts (here a stand-in: this suite never starts a real
// scope), and takes the per-process limits by itself when it does not; it says which.
#[test]
fn a_service_falls_back_to_per_process_limits_when_no_scope_starts() {
    let Some(h) = bwrap() else { return };
    let Some(d) = outside_tmp() else { return };
    let s = service(
        d.path(),
        "echo ran; grep -c . /proc/self/limits >/dev/null && echo done",
    );
    let fails = h
        .clone()
        .with_scope(Some(fake_systemd_run(d.path(), false)));
    let (o, scoped) = fails.run_service(&s, vec![], &|| false).unwrap();
    assert!(o.success() && o.stdout.contains("ran"), "{o:?}");
    assert!(!scoped, "the scope did not start: per-process limits");
    let fake = fake_systemd_run(d.path(), true);
    let works = h.clone().with_scope(Some(fake.clone()));
    let (o, scoped) = works.run_service(&s, vec![], &|| false).unwrap();
    assert!(o.success() && o.stdout.contains("ran"), "{o:?}");
    assert!(scoped);
    // The probe and the run, each with the limits as cgroup properties.
    let log = std::fs::read_to_string(format!("{}.log", fake.display())).unwrap();
    assert_eq!(log.lines().count(), 2, "{log}");
    assert!(
        log.lines()
            .all(|l| l.starts_with("--user --scope --quiet --collect -p MemoryMax=256M")),
        "{log}"
    );
}

// ---- a job's own variables and read-only binds ------------------------------------------------

/// `d/src/f` reads `STAND-IN`, `d/dst/f` reads `REAL`; the pair binds `src` at `dst`.
fn stand_in(d: &TempDir) -> (PathBuf, PathBuf) {
    let (src, dst) = (d.path().join("src"), d.path().join("dst"));
    for (p, text) in [(&src, "STAND-IN"), (&dst, "REAL")] {
        std::fs::create_dir(p).unwrap();
        std::fs::write(p.join("f"), text).unwrap();
    }
    (src, dst)
}

#[test]
fn a_bind_shows_its_source_read_only_at_its_destination() {
    let Some(h) = bwrap() else { return };
    let d = TempDir::new().unwrap();
    let (src, dst) = stand_in(&d);
    let mut j = job(d.path(), "cat dst/f; touch dst/g");
    j.binds = vec![(src, dst.clone())];
    let o = h.run(&j).unwrap();
    assert!(
        o.stdout.contains("STAND-IN") && !o.stdout.contains("REAL"),
        "{o:?}"
    );
    assert!(
        !dst.join("g").exists() && !d.path().join("src/g").exists(),
        "{o:?}"
    );
    assert_eq!(std::fs::read_to_string(dst.join("f")).unwrap(), "REAL");
}

#[test]
fn a_bind_over_a_masked_folder_wins() {
    let Some(h) = bwrap() else { return };
    let d = TempDir::new().unwrap();
    let (src, dst) = stand_in(&d);
    let mut j = job(d.path(), "cat dst/f");
    j.masks = vec![dst.clone()];
    j.binds = vec![(src, dst)];
    let o = h.run(&j).unwrap();
    assert!(o.stdout.contains("STAND-IN"), "{o:?}");
}

#[test]
fn a_bind_to_a_missing_destination_creates_nothing() {
    let Some(h) = bwrap() else { return };
    let d = TempDir::new().unwrap();
    let (src, _) = stand_in(&d);
    let missing = d.path().join("missing");
    let mut j = job(d.path(), "true");
    j.binds = vec![(src, missing.clone())];
    let o = h.run(&j).unwrap();
    assert!(o.success(), "{o:?}");
    assert!(!missing.exists());
}

#[test]
fn a_job_gets_its_variables() {
    let Some(h) = bwrap() else { return };
    let d = TempDir::new().unwrap();
    let mut j = job(d.path(), "echo \"$SSH_AUTH_SOCK\"");
    j.env = vec![("SSH_AUTH_SOCK".into(), "bar".into())];
    let o = h.run(&j).unwrap();
    assert_eq!(o.stdout, "bar\n", "{o:?}");
    // Only the keys of `JOB_ENV_KEYS`: never one of the launcher's own, never one that runs a file.
    for bad in [
        ("a b", "x"),
        ("PATH", "/x"),
        ("BASH_ENV", "/x"),
        ("SSH_AUTH_SOCK", "a\nb"),
        ("SSH_AUTH_SOCK", "a\0b"),
    ] {
        j.env = vec![(bad.0.into(), bad.1.into())];
        // Refused by the launcher itself, before any program would see it.
        assert!(h.args(&j).is_err() && h.run(&j).is_err(), "{bad:?}");
    }
}

#[test]
fn a_socket_shown_inside_a_mask_connects() {
    let Some(h) = bwrap() else { return };
    if !Path::new("/usr/bin/python3").is_file() {
        eprintln!("SKIPPED (no python3 to connect with; nothing was tested)");
        return;
    }
    let d = TempDir::new().unwrap();
    let m = d.path().join("m");
    std::fs::create_dir(&m).unwrap();
    let sock = m.join("s.sock");
    let l = std::os::unix::net::UnixListener::bind(&sock).unwrap();
    let mut j = job(
        d.path(),
        &format!(
            "python3 -I -c 'import socket,sys; s=socket.socket(socket.AF_UNIX); s.connect(sys.argv[1]); print(\"CONNECTED\")' {}",
            sock.display()
        ),
    );
    j.masks = vec![m];
    j.shows = vec![sock];
    let o = h.run(&j).unwrap();
    assert!(o.stdout.contains("CONNECTED"), "{o:?}");
    // The job has ended: its connection is already queued.
    l.set_nonblocking(true).unwrap();
    assert!(
        l.accept().is_ok(),
        "the test's own accept saw no connection"
    );
    assert!(l.accept().is_err(), "only one connection");
}

#[test]
fn systemd_args_carry_binds_and_variables() {
    let Some(h) = with(Launcher::Systemd) else {
        return;
    };
    let d = TempDir::new().unwrap();
    let (src, dst) = stand_in(&d);
    let (s, t) = (src.canonicalize().unwrap(), dst.canonicalize().unwrap());
    let mut j = job(d.path(), "true");
    j.env = vec![("SSH_AUTH_SOCK".into(), "bar".into())];
    j.binds = vec![(src.clone(), dst)];
    let (_, a) = h.args(&j).unwrap();
    let bind = format!("BindReadOnlyPaths={}:{}", s.display(), t.display());
    assert!(after(&a, "-p").contains(&bind.as_str()), "{a:?}");
    assert!(after(&a, "-E").contains(&"SSH_AUTH_SOCK=bar"), "{a:?}");
    let odd = d.path().join("a:b");
    std::fs::create_dir(&odd).unwrap();
    j.binds = vec![(src, odd)];
    assert!(h.args(&j).is_err());
}

/// A masked folder that is also a bind's destination (`~/.ssh` and its stand-in) gets one
/// mount under systemd: the stand-in, which covers the real folder by itself.
#[test]
fn systemd_mounts_only_the_stand_in_on_a_masked_bind_destination() {
    let Some(h) = with(Launcher::Systemd) else {
        return;
    };
    let d = TempDir::new().unwrap();
    let (src, dst) = stand_in(&d);
    let (s, t) = (src.canonicalize().unwrap(), dst.canonicalize().unwrap());
    let mut j = job(d.path(), "true");
    j.masks = vec![dst.clone()];
    j.binds = vec![(src, dst)];
    let (_, a) = h.args(&j).unwrap();
    let t = t.display().to_string();
    let on: Vec<&str> = after(&a, "-p")
        .into_iter()
        .filter(|p| {
            p.split_once('=').is_some_and(|(_, v)| {
                v.split([':', ' '])
                    .any(|x| x.trim_start_matches(['-', '+']) == t)
            })
        })
        .collect();
    let bind = format!("BindReadOnlyPaths={}:{t}", s.display());
    assert_eq!(on, [bind.as_str()], "{a:?}");
}

/// Each launcher that exists here (argv only: nothing runs).
fn launchers() -> Vec<HostJail> {
    [Launcher::Bwrap, Launcher::Systemd]
        .into_iter()
        .filter_map(with)
        .collect()
}

#[test]
fn a_bind_with_a_missing_source_is_dropped_and_a_relative_one_refused() {
    let d = TempDir::new().unwrap();
    let (_, dst) = stand_in(&d);
    for h in launchers() {
        let mut j = job(d.path(), "true");
        j.binds = vec![(d.path().join("missing"), dst.clone())];
        let (_, a) = h.args(&j).unwrap();
        assert!(!a.iter().any(|x| x.contains("missing")), "{a:?}");
        j.binds = vec![("src".into(), dst.clone())];
        assert!(h.args(&j).is_err(), "a relative source");
    }
}

// The layouts the two launchers would treat differently are refused in both: bwrap cannot mount
// inside a read-only mask; systemd keeps a masked file over a bind, and mounts a window under a
// bind inside the bind's source on the host.
#[test]
fn a_bind_strictly_inside_a_mask_is_refused() {
    let d = TempDir::new().unwrap();
    let (src, dst) = stand_in(&d);
    for h in launchers() {
        let mut j = job(d.path(), "true");
        j.masks = vec![d.path().to_path_buf()];
        j.binds = vec![(src.clone(), dst.clone())];
        assert!(h.args(&j).is_err(), "{:?}", h.launcher());
    }
}

#[test]
fn a_bind_at_or_above_a_shown_or_writable_path_is_refused() {
    let d = TempDir::new().unwrap();
    let (src, dst) = stand_in(&d);
    std::fs::create_dir(dst.join("in")).unwrap();
    for h in launchers() {
        for shown in [dst.join("in"), dst.clone()] {
            let mut j = job(d.path(), "true");
            j.masks = vec![dst.clone()];
            j.shows = vec![shown];
            j.binds = vec![(src.clone(), dst.clone())];
            assert!(h.args(&j).is_err(), "{:?}", h.launcher());
        }
        let mut s = service(d.path(), "true");
        s.job.binds = vec![(src.clone(), d.path().join("out"))];
        assert!(h.service_args(&s, false).is_err(), "{:?}", h.launcher());
    }
}

#[test]
fn a_bind_over_a_masked_file_is_refused() {
    let d = TempDir::new().unwrap();
    let (src, dst) = stand_in(&d);
    for h in launchers() {
        let mut j = job(d.path(), "true");
        j.masks = vec![dst.join("f")];
        j.binds = vec![(src.join("f"), dst.join("f"))];
        assert!(h.args(&j).is_err(), "{:?}", h.launcher());
    }
}

/// Waits for thread `tid` of this process to be gone: what dies with a thread is told so before
/// it leaves `/proc`.
fn thread_gone(tid: &Path) {
    let until = Instant::now() + Duration::from_secs(60);
    while Path::new("/proc/self/task").join(tid).exists() {
        assert!(
            Instant::now() < until,
            "thread {} did not end",
            tid.display()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

// A service is started on a call's thread, and outlives it: `--die-with-parent` ties a jail to
// the thread that started it (PDEATHSIG), and that thread ends with its call. The service runs
// until it ends by itself.
#[test]
fn a_service_outlives_the_thread_that_started_it() {
    use std::io::{BufRead, BufReader, Write};
    let Some(h) = bwrap() else { return };
    let Some(d) = outside_tmp() else { return };
    let s = service(d.path(), "exec cat");
    let (tid, mut child, mut out) = std::thread::scope(|t| {
        t.spawn(|| {
            let (mut c, _) = h.spawn_service(&s).unwrap();
            // It answers: its jail is up, and has done what it does when it starts.
            let mut out = BufReader::new(c.stdout.take().unwrap());
            c.stdin.as_mut().unwrap().write_all(b"up\n").unwrap();
            let mut line = String::new();
            out.read_line(&mut line).unwrap();
            assert_eq!(line, "up\n");
            let me = std::fs::read_link("/proc/thread-self").unwrap();
            (PathBuf::from(me.file_name().unwrap()), c, out)
        })
        .join()
        .unwrap()
    });
    thread_gone(&tid);
    let _ = child.stdin.as_mut().unwrap().write_all(b"still\n");
    let mut line = String::new();
    let _ = out.read_line(&mut line);
    drop(child.stdin.take());
    let status = child.wait().unwrap();
    assert!(status.success() && line == "still\n", "{status:?} {line:?}");
}

/// The other side of the next test: started again as this test binary with
/// `CLIO_TEST_SERVICE_IN` set (a folder), it starts a service there that holds `out/fifo` open
/// until `out/ctl` has no writer left (the test, which holds it, ended), and waits on its input
/// until it is killed. Without the variable it does nothing.
#[test]
fn a_service_holder() {
    let Some(d) = std::env::var_os("CLIO_TEST_SERVICE_IN") else {
        return;
    };
    let h = with(Launcher::Bwrap).unwrap();
    let d = PathBuf::from(d);
    let (fifo, ctl) = (d.join("out/fifo"), d.join("out/ctl"));
    let s = service(
        &d,
        &format!(
            "exec 3>{}; echo up >&3; read -r _ <{}",
            fifo.display(),
            ctl.display()
        ),
    );
    let _service = h.spawn_service(&s).unwrap();
    let mut sink = Vec::new();
    let _ = std::io::Read::read_to_end(&mut std::io::stdin(), &mut sink);
}

// A service never outlives the process that started it (Clio's tool host), killed or not: an
// MCP server holding a token must not run on after it. Here the process is killed (SIGKILL) and
// the service, which waits on a FIFO the test holds and never reads its input, ends at once.
#[test]
fn a_service_ends_when_the_process_that_started_it_is_killed() {
    use std::io::{BufRead, BufReader, Read};
    use std::sync::mpsc;
    let Some(_) = bwrap() else { return };
    let Some(d) = outside_tmp() else { return };
    let dir = d.path().canonicalize().unwrap();
    // The service's folders, made here so that the FIFO can go in `out`.
    let _ = service(&dir, "true");
    let (fifo, ctl) = (dir.join("out/fifo"), dir.join("out/ctl"));
    assert!(
        std::process::Command::new("mkfifo")
            .args([&fifo, &ctl])
            .status()
            .unwrap()
            .success()
    );
    // Held open (for reading too, so that opening it does not wait) until the test ends: a
    // service that outlived its killed starter ends with the test.
    let _ctl = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&ctl)
        .unwrap();
    let (tx, rx) = mpsc::channel();
    let reader = fifo.clone();
    std::thread::spawn(move || {
        let mut r = BufReader::new(std::fs::File::open(reader).unwrap());
        let mut line = String::new();
        let _ = r.read_line(&mut line);
        let _ = tx.send(line);
        let mut rest = Vec::new();
        let _ = r.read_to_end(&mut rest);
        let _ = tx.send("closed".into());
    });
    let mut holder = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "a_service_holder", "--nocapture"])
        .env("CLIO_TEST_SERVICE_IN", &dir)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let wait = Duration::from_secs(60);
    let said = rx
        .recv_timeout(wait)
        .unwrap_or_else(|e| panic!("the service did not start within 60 s: {e}"));
    assert_eq!(said, "up\n");
    holder.kill().unwrap();
    holder.wait().unwrap();
    let end = rx.recv_timeout(wait).unwrap_or_else(|e| {
        panic!("the service did not end within 60 s of the process that started it: {e}")
    });
    assert_eq!(end, "closed");
}

// What the tool host reads when a service's process ends by a signal, under bwrap: one inside the
// jail (Clio's processor-time limit there, a scope's out-of-memory kill, a program's own abort)
// reads as exit code 128 + the signal, the same as a program that returns that code itself; only
// the jail's own process killed reads as the signal.
#[test]
fn a_signal_inside_a_services_jail_reads_as_128_and_its_number() {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::process::ExitStatusExt;
    let Some(h) = bwrap() else { return };
    let Some(d) = outside_tmp() else { return };
    for (end, code) in [
        ("kill -KILL $$", 137),
        ("kill -XCPU $$", 152),
        ("kill -TRAP $$", 133),
        ("exit 130", 130),
    ] {
        let (mut c, _) = h.spawn_service(&service(d.path(), end)).unwrap();
        drop(c.stdin.take());
        let st = c.wait().unwrap();
        assert_eq!((st.code(), st.signal()), (Some(code), None), "{end}");
    }
    let (mut c, _) = h.spawn_service(&service(d.path(), "exec cat")).unwrap();
    let mut out = BufReader::new(c.stdout.take().unwrap());
    c.stdin.as_mut().unwrap().write_all(b"up\n").unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        let _ = out.read_line(&mut line);
        let _ = tx.send(line);
    });
    let up = rx.recv_timeout(Duration::from_secs(60));
    c.kill().unwrap();
    assert_eq!(
        up.as_deref(),
        Ok("up\n"),
        "the service answered within 60 s"
    );
    let st = c.wait().unwrap();
    assert_eq!((st.code(), st.signal()), (None, Some(9)));
}

// ---- macOS: the Seatbelt launcher ---------------------------------------------------------------

/// `Seatbelt`, which runs on every Mac: a launcher that does not start is a failure, never a
/// skip.
#[cfg(target_os = "macos")]
fn seatbelt() -> HostJail {
    let d = TempDir::new().unwrap();
    let h = HostJail::with(Launcher::Seatbelt).unwrap();
    let o = h.run(&job(d.path(), "true")).unwrap();
    assert!(o.success(), "Seatbelt does not start: {o:?}");
    h
}

/// How many processes have `m` in their command line (`pgrep`: macOS has no `/proc`).
#[cfg(target_os = "macos")]
fn running_with(m: &str) -> usize {
    let o = std::process::Command::new("/usr/bin/pgrep")
        .args(["-f", m])
        .output()
        .unwrap();
    String::from_utf8_lossy(&o.stdout).lines().count()
}

#[cfg(target_os = "macos")]
fn gone_mac(m: &str, what: &str) {
    let until = Instant::now() + Duration::from_secs(5);
    while running_with(m) > 0 && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(running_with(m), 0, "a child outlived {what}");
}

// The arguments name the profile's file, only this user's, and no rule; the profile denies by
// default, walls what exists of the masks, cuts the network unless asked, and a line without
// login files is `bash -c`. What Seatbelt cannot do (a path shown at another, a variable a job
// may not set) is refused.
#[cfg(target_os = "macos")]
#[test]
fn seatbelt_args_name_a_private_profile_that_walls_the_masks_and_cuts_the_network() {
    use std::os::unix::fs::PermissionsExt;
    // Every Mac has `sandbox-exec`: never skipped.
    let h = HostJail::with(Launcher::Seatbelt).unwrap();
    assert_eq!(h.launcher(), Launcher::Seatbelt);
    assert_eq!(Launcher::JAILED, Launcher::Seatbelt);
    assert!(with(Launcher::Bwrap).is_none() && with(Launcher::Systemd).is_none());
    let d = TempDir::new().unwrap();
    let (mask, missing) = masked(&d);
    let mut j = job(d.path(), "echo hi");
    j.masks = vec![mask.clone(), missing.clone()];
    let profile = |j: &HostJob| {
        let (prog, a) = h.args(j).unwrap();
        assert!(prog.ends_with("env"), "{prog:?}");
        assert_eq!(a[0], "-i");
        assert!(!a.iter().any(|x| x.contains("(deny default)")), "{a:?}");
        let f = a.iter().position(|x| x == "-f").unwrap();
        assert_eq!(a[f - 1], "/usr/bin/sandbox-exec");
        let file = Path::new(&a[f + 1]);
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        let text = std::fs::read_to_string(file).unwrap();
        std::fs::remove_dir_all(file.parent().unwrap()).unwrap();
        (a, text)
    };
    let (a, t) = profile(&j);
    let keys: BTreeSet<&str> = a[1..a.iter().position(|x| x == "/usr/bin/sandbox-exec").unwrap()]
        .iter()
        .map(|v| v.split_once('=').unwrap().0)
        .collect();
    for k in ["HOME", "LANG", "LOGNAME", "PATH", "TMPDIR", "USER"] {
        assert!(keys.contains(k), "{k} missing from {a:?}");
    }
    assert!(a.ends_with(&["-lc".into(), "echo hi".into()]), "{a:?}");
    assert!(
        t.contains("(deny default)") && t.contains("(deny network*)"),
        "{t}"
    );
    assert!(!t.contains("(allow network*)"), "{t}");
    assert!(
        t.contains(&format!(
            "(deny file-read* file-write* (subpath \"{}\"))",
            mask.display()
        )),
        "{t}"
    );
    // A mask not there yet is walled too: it cannot be made.
    assert!(
        t.contains(&format!(
            "(deny file-read* file-write* (subpath \"{}\"))",
            d.path().canonicalize().unwrap().join("missing").display()
        )),
        "{t}"
    );
    assert!(!t.contains("/dev/tty"), "{t}");
    j.network = true;
    j.login = false;
    let (a, t) = profile(&j);
    assert!(t.contains("(allow network*)"), "{t}");
    assert!(a.ends_with(&["-c".into(), "echo hi".into()]), "{a:?}");
    let mut b = j.clone();
    b.binds = vec![(mask.clone(), d.path().join("x"))];
    assert!(h.args(&b).is_err());
    let mut e = j.clone();
    e.env = vec![("BASH_ENV".into(), "/x".into())];
    assert!(h.args(&e).is_err());
}

// For real: the self-test passes; a masked folder and a masked file are not there, also through
// a link; a window into a mask runs and cannot be changed; the network is cut unless asked for;
// a review's command writes only its own TMPDIR; Apple's git runs; and nothing a command started
// outlives it, whether it ends, times out or is stopped.
#[cfg(target_os = "macos")]
#[test]
fn seatbelt_for_real_walls_what_it_must_and_nothing_outlives_a_command() {
    let h = seatbelt();
    let d = TempDir::new().unwrap();
    h.self_test(d.path()).unwrap();

    let (mask, live) = masked_with_window(&d);
    let store = d.path().canonicalize().unwrap().join("npmrc");
    std::fs::write(&store, "DECOY").unwrap();
    let (m, w, s) = (mask.display(), live.display(), store.display());
    let mut j = job(
        d.path(),
        &format!(
            "bash {w}/demo/run.sh; test -e {m}/decoy && echo SEEN; cat {m}/decoy {s} 2>/dev/null; \
             ln -s {s} l; cat l 2>/dev/null; echo x > {w}/demo/run.sh 2>/dev/null && echo WROTE; \
             touch {w}/demo/new 2>/dev/null && echo MADE; mv {m} {m}2 2>/dev/null && echo MOVED; \
             echo ok > mine && cat mine; true"
        ),
    );
    let absent = d.path().join("netrc");
    j.command += &format!(
        "; echo x > {} 2>/dev/null && echo CREATED; true",
        absent.display()
    );
    j.masks = vec![mask.clone(), store.clone(), absent.clone()];
    j.shows = vec![live.clone()];
    let o = h.run(&j).unwrap();
    assert_eq!(o.stdout, "from-the-skill\nok\n", "{o:?}");
    assert!(mask.join("decoy").is_file() && live.join("demo/run.sh").is_file());
    assert!(!absent.exists());

    // A socket behind a wall does not answer, even with the network open; one beside it does.
    let walled = mask.join("s");
    let open = d.path().canonicalize().unwrap().join("s");
    let _a = std::os::unix::net::UnixListener::bind(&walled).unwrap();
    let _b = std::os::unix::net::UnixListener::bind(&open).unwrap();
    let mut j = job(
        d.path(),
        &format!(
            "c() {{ python3 -c 'import socket,sys; socket.socket(socket.AF_UNIX).connect(sys.argv[1])' \"$1\" 2>/dev/null; }}; \
             c {} && echo WALLED; c {} && echo OPEN",
            walled.display(),
            open.display()
        ),
    );
    j.masks = vec![mask.clone()];
    j.network = true;
    let o = h.run(&j).unwrap();
    assert_eq!(o.stdout, "OPEN\n", "{o:?}");

    // The network, only when asked for.
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let mut j = job(
        d.path(),
        &format!("(echo > /dev/tcp/127.0.0.1/{port}) 2>/dev/null && echo NET || echo CUT"),
    );
    assert_eq!(h.run(&j).unwrap().stdout, "CUT\n");
    j.network = true;
    assert_eq!(h.run(&j).unwrap().stdout, "NET\n");

    // A review's command: nothing written but in its own TMPDIR.
    let mut j = job(
        d.path(),
        "touch x 2>/dev/null && echo WROTE; touch \"$TMPDIR/t\" && echo TMP; touch /private/tmp/clio-x 2>/dev/null && echo SHARED; true",
    );
    j.read_only = true;
    let o = h.run(&j).unwrap();
    assert_eq!(o.stdout, "TMP\n", "{o:?}");
    assert!(!d.path().join("x").exists() && !Path::new("/private/tmp/clio-x").exists());

    // Apple's git through its /usr/bin trampoline.
    if Path::new("/usr/bin/xcode-select").is_file() {
        let o = h.run(&job(d.path(), "git --version")).unwrap();
        assert!(o.success() && o.stdout.starts_with("git version"), "{o:?}");
    }

    // Nothing it started outlives it: when it ends, when it times out, when it is stopped.
    let mk = marker();
    let o = h
        .run(&job(
            d.path(),
            &format!("(exec -a {mk} sleep 300) & echo started"),
        ))
        .unwrap();
    assert!(o.success(), "{o:?}");
    gone_mac(&mk, "its end");
    let mk = marker();
    let mut j = job(
        d.path(),
        &format!("(exec -a {mk} sleep 300) & exec -a {mk} sleep 300"),
    );
    j.timeout = Some(Duration::from_secs(2));
    let o = h.run(&j).unwrap();
    assert!(o.timed_out && !o.success(), "{o:?}");
    gone_mac(&mk, "the timeout");
    let mk = marker();
    let mut j = job(
        d.path(),
        &format!("(exec -a {mk} sleep 300) & exec -a {mk} sleep 300"),
    );
    j.timeout = None;
    let t = Instant::now();
    let o = h
        .run_until(&j, &|| t.elapsed() > Duration::from_millis(500))
        .unwrap();
    assert!(o.stopped && !o.success(), "{o:?}");
    gone_mac(&mk, "a stop");

    // A daemon that leaves its session on every hop (`setsid` is denied: through `posix_spawn`)
    // is found by the jail's key when the command ends: its heartbeat stops.
    std::fs::write(
        d.path().join("chain.py"),
        "import os, sys, time\nopen(sys.argv[1], 'w').write(str(os.getpid()))\ntime.sleep(0.01)\n\
         os.posix_spawn(sys.executable, [sys.executable, __file__, sys.argv[1]], dict(os.environ), setsid=True)\n",
    )
    .unwrap();
    let beat = d.path().join("beat");
    let o = h
        .run(&job(
            d.path(),
            "python3 chain.py beat </dev/null >/dev/null 2>&1 & sleep 1; beat() { b=; \
             while [ -z \"$b\" ]; do b=$(cat beat); done; echo \"$b\"; }; a=$(beat); sleep 0.3; \
             test \"$a\" != \"$(beat)\" && echo started",
        ))
        .unwrap();
    assert_eq!(o.stdout, "started\n", "{o:?}");
    let b1 = std::fs::read_to_string(&beat).unwrap();
    std::thread::sleep(Duration::from_secs(1));
    let b2 = std::fs::read_to_string(&beat).unwrap();
    assert_eq!(b1, b2, "the daemon outlived the command: {o:?}");
}
