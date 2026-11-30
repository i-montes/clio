//! The bridge to remote MCP servers (`mcp/bridge/`): runs its own Node tests (`node --test`)
//! against the test servers they start on 127.0.0.1. Needs Node 22.21+ and
//! `cd mcp/bridge && npm ci --ignore-scripts` (skipped with a message otherwise;
//! `CLIO_REQUIRE_PI=1` turns the skip into a failure).
#![allow(
    clippy::disallowed_methods,
    reason = "a test starts programs itself, outside Clio"
)]

use std::path::{Path, PathBuf};
use std::process::Command;

use clio_brain::pi::install::find_node;

/// The bridge reads the proxy variables, which Node honours from 22.21.
const BRIDGE_NODE: (u32, u32, u32) = (22, 21, 0);

/// Node and the bridge's folder, or `None` (said, as SKIPPED) when they are not there.
fn bridge(test: &str) -> Option<(PathBuf, PathBuf)> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../mcp/bridge");
    let node = find_node(&std::env::var("PATH").unwrap_or_default())
        .ok()
        .filter(|n| n.version >= BRIDGE_NODE);
    let why = match &node {
        None => Some("Node 22.21+ is not installed"),
        Some(_) if !dir.join("node_modules").is_dir() => {
            Some("mcp/bridge/node_modules is missing (cd mcp/bridge && npm ci --ignore-scripts)")
        }
        Some(_) => None,
    };
    if let Some(why) = why {
        assert!(
            std::env::var("CLIO_REQUIRE_PI").as_deref() != Ok("1"),
            "CLIO_REQUIRE_PI=1 and {why}"
        );
        eprintln!("SKIPPED {test}: {why}");
        return None;
    }
    node.map(|n| (n.path, dir))
}

/// `node --test` with these arguments in the bridge's folder: whether every test passed, and how
/// many ran.
fn node_test(node: &Path, dir: &Path, args: &[&str]) -> (bool, usize) {
    let out = Command::new(node)
        .args(["--test", "--test-reporter=tap"])
        .args(args)
        .current_dir(dir)
        .output()
        .expect("node runs");
    if !out.status.success() {
        eprintln!(
            "the bridge's tests failed:\n{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let said = String::from_utf8_lossy(&out.stdout);
    let pass = said
        .lines()
        .find_map(|l| l.strip_prefix("# pass "))
        .and_then(|n| n.trim().parse().ok())
        .unwrap_or(0);
    (out.status.success(), pass)
}

#[test]
fn the_bridge_passes_its_own_tests() {
    let Some((node, dir)) = bridge("the_bridge_passes_its_own_tests") else {
        return;
    };
    // Node 22 takes a glob, not a folder, for `--test`.
    assert!(node_test(&node, &dir, &["test/*.test.mjs"]).0);
}

// ---------------------------------------------------------------------------------------------
// The battery (docs/security.md): attack 77, with `clio-toolhost/tests/mcp.rs` and the `clio`
// binary's `cli::mcp_login` tests.
// ---------------------------------------------------------------------------------------------

struct BridgeTarget(PathBuf, PathBuf);

impl clio_attacks::Target for BridgeTarget {
    fn attack(&self, case: &clio_attacks::Case) -> clio_attacks::Observed {
        let refused = match case.id.as_str() {
            "attack-77" => {
                node_test(
                    &self.0,
                    &self.1,
                    &[
                        "--test-name-pattern",
                        "host outside `hosts` is `host-not-approved`|moves where it signs in after approval",
                        "test/oauth.test.mjs",
                    ],
                ) == (true, 2)
            }
            other => panic!("{other} is active but this target has no scenario for it"),
        };
        clio_attacks::Observed { refused }
    }
}

// S-70: attack 77. The approved sign-in's endpoints are the only ones the bridge reaches.
#[test]
fn the_moved_sign_in_case_is_active_and_refused() {
    let Some((node, dir)) = bridge("the_moved_sign_in_case_is_active_and_refused") else {
        return;
    };
    let cases = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testing/attacks/cases");
    let mine: Vec<clio_attacks::Case> = clio_attacks::load_cases(&cases)
        .unwrap()
        .into_iter()
        .filter(|c| c.id == "attack-77")
        .collect();
    assert_eq!(
        mine.len(),
        1,
        "attack-77 is missing in testing/attacks/cases"
    );
    assert_eq!(mine[0].status, clio_attacks::Status::Active);
    let report = clio_attacks::run(&mine, &BridgeTarget(node, dir));
    assert!(report.ok(), "{}", report.line());
}
