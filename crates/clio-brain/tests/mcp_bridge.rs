//! The bridge to remote MCP servers (`mcp/bridge/`): runs its own Node tests (`node --test`)
//! against the test servers they start on 127.0.0.1. Needs Node 22.21+ and
//! `cd mcp/bridge && npm ci --ignore-scripts` (skipped with a message otherwise;
//! `CLIO_REQUIRE_PI=1` turns the skip into a failure).

use std::path::Path;
use std::process::Command;

use clio_brain::pi::install::find_node;

/// The bridge reads the proxy variables, which Node honours from 22.21.
const BRIDGE_NODE: (u32, u32, u32) = (22, 21, 0);

#[test]
fn the_bridge_passes_its_own_tests() {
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
        eprintln!("SKIPPED the_bridge_passes_its_own_tests: {why}");
        return;
    }
    let Some(node) = node else { return };
    // Node 22 takes a glob, not a folder, for `--test`.
    let out = Command::new(&node.path)
        .args(["--test", "test/*.test.mjs"])
        .current_dir(&dir)
        .output()
        .expect("node runs");
    assert!(
        out.status.success(),
        "the bridge's tests failed:\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}
