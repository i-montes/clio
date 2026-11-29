//! The tool host's fixed answers say what Clio does next: none hands the work back to the person
//! or tells the model to wait (design 2026-11-29, audit F10). Read from the source, so a fixed
//! answer written anywhere in these files is covered, whatever builds it.

const SOURCES: [(&str, &str); 5] = [
    ("pending.rs", include_str!("../src/pending.rs")),
    ("judge.rs", include_str!("../src/judge.rs")),
    ("manage.rs", include_str!("../src/manage.rs")),
    ("mcp.rs", include_str!("../src/mcp.rs")),
    ("skill_add.rs", include_str!("../src/skill_add.rs")),
];

#[test]
fn no_fixed_answer_hands_work_back() {
    for (file, text) in SOURCES {
        for gone in [
            "ask the person to run",
            "ask the person to start it",
            "ask the person to unlock it",
            "wait, or ask the person",
            "go on without them, or ask the person",
            "ask the person when in doubt",
            "ask the person which ones",
            "clio mcp add {server}",
        ] {
            assert!(!text.contains(gone), "{file}: {gone}");
        }
    }
}
