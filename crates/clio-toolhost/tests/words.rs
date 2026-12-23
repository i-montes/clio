//! The fixed answers Clio's code gives the model, and the shipped texts it reads, say what Clio
//! does next: none hands the work back to the person, tells the model to wait, or has the person
//! run one of their own Clio commands for a step Clio's tools do (design 2026-11-29, audit F10).
//! Read from the source, so a fixed answer written anywhere in these files is covered, whatever
//! builds it. What stays the person's (a secret only they type, the end of a sign-in, an
//! approval) is said without a command, and is not banned here.

const SOURCES: [(&str, &str); 29] = [
    ("toolhost pending.rs", include_str!("../src/pending.rs")),
    // The reasons a set-aside answer gives the model ("(reason: …)").
    ("toolhost ask.rs", include_str!("../src/ask.rs")),
    // The mark the model reads where a key it may not see was.
    (
        "vault scrub.rs",
        include_str!("../../clio-vault/src/scrub.rs"),
    ),
    ("toolhost judge.rs", include_str!("../src/judge.rs")),
    ("toolhost manage.rs", include_str!("../src/manage.rs")),
    ("toolhost mcp.rs", include_str!("../src/mcp.rs")),
    (
        "toolhost mcp/remote.rs",
        include_str!("../src/mcp/remote.rs"),
    ),
    ("toolhost skill_add.rs", include_str!("../src/skill_add.rs")),
    ("toolhost grant.rs", include_str!("../src/grant.rs")),
    ("toolhost lib.rs", include_str!("../src/lib.rs")),
    ("toolhost services.rs", include_str!("../src/services.rs")),
    ("toolhost skills.rs", include_str!("../src/skills.rs")),
    ("toolhost subagent.rs", include_str!("../src/subagent.rs")),
    (
        "brain cli/services.rs",
        include_str!("../../clio-brain/src/cli/services.rs"),
    ),
    (
        "brain cli/chat/local.rs",
        include_str!("../../clio-brain/src/cli/chat/local.rs"),
    ),
    (
        "brain cli/mcp_servers.rs",
        include_str!("../../clio-brain/src/cli/mcp_servers.rs"),
    ),
    (
        "brain cli/mcp_login.rs",
        include_str!("../../clio-brain/src/cli/mcp_login.rs"),
    ),
    (
        "brain pi/preprompt.rs",
        include_str!("../../clio-brain/src/pi/preprompt.rs"),
    ),
    (
        "brain pi/envelope.rs",
        include_str!("../../clio-brain/src/pi/envelope.rs"),
    ),
    (
        "the guard",
        include_str!("../../../adapters/pi/extensions/clio-guard/index.ts"),
    ),
    (
        "mcp-installer",
        include_str!("../../../skills/mcp-installer/SKILL.md"),
    ),
    (
        "first-day",
        include_str!("../../../skills/first-day/SKILL.md"),
    ),
    (
        "service-creator",
        include_str!("../../../skills/service-creator/SKILL.md"),
    ),
    (
        "skill-creator",
        include_str!("../../../skills/skill-creator/SKILL.md"),
    ),
    (
        "self-guide",
        include_str!("../../../skills/self-guide/SKILL.md"),
    ),
    (
        "self-guide page.md",
        include_str!("../../../skills/self-guide/page.md"),
    ),
    (
        "self-guide terminal.md",
        include_str!("../../../skills/self-guide/terminal.md"),
    ),
    (
        "clio-host@38",
        include_str!("../../../prompts/system/clio-host@38.md"),
    ),
    (
        "clio-agent@32",
        include_str!("../../../prompts/system/clio-agent@32.md"),
    ),
];

#[test]
fn no_fixed_answer_hands_work_back() {
    for (file, text) in SOURCES {
        for gone in [
            "ask the person to run",
            "ask the person to start it",
            "ask the person to unlock it",
            "ask the person to allow it",
            "wait, or ask the person",
            "wait for their answers",
            "go on without them, or ask the person",
            "ask the person when in doubt",
            "ask the person which ones",
            "ask the person instead of guessing",
            "clio mcp add {server}",
            "install one themselves with `clio mcp add",
            "(clio vault put",
            "do not write it back, ask the person for it",
            // Where trying again is true, the answer says when: later in the task.
            "try again later",
            "see /mcp logs",
            "(always, for a service)",
        ] {
            assert!(!text.contains(gone), "{file}: {gone}");
        }
    }
}
