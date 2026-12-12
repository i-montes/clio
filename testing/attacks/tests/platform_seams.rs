#![allow(clippy::unwrap_used)]
//! `scripts/platform-seams.sh` (ADR 0002): code of one system lives in its own module. A file
//! outside one that holds such code stops the build unless `scripts/platform-seams.allow` lists it
//! with a reason, and a listed file that no longer holds any must leave the list.
#![allow(
    clippy::disallowed_methods,
    reason = "a test starts programs itself, outside Clio"
)]

use std::path::Path;
use std::process::Command;

/// A repository in miniature: `files` are `(path, text)`, `allow` the allow list.
fn repo(files: &[(&str, &str)], allow: &str) -> tempfile::TempDir {
    let t = tempfile::tempdir().unwrap();
    let w = |rel: &str, text: &str| {
        let p = t.path().join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    };
    w("crates/c/src/lib.rs", "pub fn plain() {}\n");
    w("testing/.keep", "");
    w("scripts/platform-seams.allow", allow);
    for (rel, text) in files {
        w(rel, text);
    }
    t
}

/// Runs the real script against the miniature repository: (exit code, what it printed).
fn run(root: &Path) -> (i32, String) {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/platform-seams.sh");
    let o = Command::new("bash")
        .arg(script)
        .env("PLATFORM_SEAMS_ROOT", root)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&[o.stdout, o.stderr].concat()).into_owned();
    (o.status.code().unwrap_or(-1), said)
}

const LINUX_ONLY: &str = "pub fn here() -> bool {\n    cfg!(target_os = \"linux\")\n}\n";

#[test]
fn code_of_one_system_in_a_common_file_stops_the_build() {
    let (code, said) = run(repo(&[("crates/c/src/common.rs", LINUX_ONLY)], "").path());
    assert_eq!(code, 1, "{said}");
    assert!(
        said.contains("crates/c/src/common.rs") && said.contains("common.rs:2:"),
        "{said}"
    );
}

#[test]
fn a_program_or_a_path_of_one_system_counts_too() {
    for text in [
        "fn f() { run(\"systemctl\"); }\n",
        "fn f() { read(\"/proc/self/stat\"); }\n",
        "fn f() { run(\"/usr/bin/notify-send\"); }\n",
    ] {
        let (code, said) = run(repo(&[("crates/c/src/common.rs", text)], "").path());
        assert_eq!(code, 1, "{text}: {said}");
    }
}

#[test]
fn the_same_code_in_the_systems_own_module_is_fine() {
    for name in ["linux.rs", "macos.rs", "unix.rs", "windows.rs"] {
        let rel = format!("crates/c/src/os/{name}");
        let (code, said) = run(repo(&[(&rel, LINUX_ONLY)], "").path());
        assert_eq!(code, 0, "{name}: {said}");
    }
}

#[test]
fn picking_a_systems_module_comments_and_tests_are_not_counted() {
    let pick = "#[cfg(target_os = \"linux\")]\nmod linux;\n#[cfg(target_os = \"linux\")]\nuse linux as os;\n\
                #[cfg(not(any(target_os = \"linux\", target_os = \"macos\")))]\ncompile_error!(\"no\");\n";
    let comment = "// bwrap mounts it read-only\n/// see systemctl --user\npub fn f() {}\n";
    let inline = "pub fn f() {}\n\n#[cfg(test)]\n#[allow(clippy::unwrap_used)]\nmod tests {\n    \
                  #[cfg(target_os = \"linux\")]\n    #[test]\n    fn t() { let _ = \"/proc/self\"; }\n}\n";
    let (code, said) = run(repo(
        &[
            ("crates/c/src/os/mod.rs", pick),
            ("crates/c/src/notes.rs", comment),
            ("crates/c/src/inline.rs", inline),
            ("crates/c/src/x/tests.rs", LINUX_ONLY),
            ("crates/c/tests/t.rs", LINUX_ONLY),
        ],
        "",
    )
    .path());
    assert_eq!(code, 0, "{said}");
}

#[test]
fn a_cfg_that_picks_something_other_than_a_systems_module_counts() {
    let text = "#[cfg(target_os = \"linux\")]\nfn only_here() {}\n";
    let (code, said) = run(repo(&[("crates/c/src/common.rs", text)], "").path());
    assert_eq!(code, 1, "{said}");
    assert!(said.contains("common.rs:1:"), "{said}");
}

#[test]
fn a_listed_file_with_a_reason_lets_it_through_and_is_counted() {
    let (code, said) = run(repo(
        &[("crates/c/src/common.rs", LINUX_ONLY)],
        "# why\ncrates/c/src/common.rs  moved by task 3\n",
    )
    .path());
    assert_eq!(code, 0, "{said}");
    assert!(said.contains("1 file(s)"), "{said}");
}

#[test]
fn a_listed_file_needs_a_reason() {
    let (code, said) = run(repo(
        &[("crates/c/src/common.rs", LINUX_ONLY)],
        "crates/c/src/common.rs\n",
    )
    .path());
    assert_eq!(code, 1, "{said}");
    assert!(said.contains("needs a reason"), "{said}");
}

#[test]
fn a_listed_file_that_no_longer_holds_any_must_leave_the_list() {
    let (code, said) = run(repo(&[], "crates/c/src/lib.rs  it had some once\n").path());
    assert_eq!(code, 1, "{said}");
    assert!(
        said.contains("crates/c/src/lib.rs") && said.contains("remove it"),
        "{said}"
    );
}
