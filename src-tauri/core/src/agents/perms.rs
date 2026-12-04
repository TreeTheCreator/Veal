//! Inheriting the permission mode (plan-21 section 8). A child agent runs no
//! looser than the agent that started it: the parent's command line gives a
//! level, and the level gives the child kind's flags. A level the child kind
//! cannot express falls back to a stricter one, never a looser one; `plan`,
//! the strictest, has nowhere to fall back to, so a kind with no read-only
//! flag cannot be started at it.
//!
//! The spellings are checked against each installed kind's `--help` before
//! a release (`scripts/check-agent-flags.mjs`, which reads `FLAG_TABLE`).
//! `verified` says whether a kind's row has been checked that way yet.

use crate::protocol::Level;

/// Ways a parent's command line says a level: a flag alone, or a flag and
/// its value (`--permission-mode plan` or `--permission-mode=plan`).
type Reads = &'static [(Level, &'static [&'static str])];

/// What to pass a child for a level. `None`: the kind has no way to say it.
type Writes = &'static [(Level, &'static [&'static str])];

pub struct KindPerms {
    pub kind: &'static str,
    pub reads: Reads,
    pub writes: Writes,
    /// Checked against this kind's `--help` (see the module comment).
    pub verified: bool,
}

pub const TABLE: &[KindPerms] = &[
    KindPerms {
        kind: "claude",
        reads: &[
            (Level::Bypass, &["--dangerously-skip-permissions"]),
            (Level::Bypass, &["--permission-mode", "bypassPermissions"]),
            (Level::AcceptEdits, &["--permission-mode", "acceptEdits"]),
            // `auto` approves more than edits; a child gets acceptEdits, the
            // stricter reading. `manual` and `dontAsk` read as default.
            (Level::AcceptEdits, &["--permission-mode", "auto"]),
            (Level::Plan, &["--permission-mode", "plan"]),
        ],
        writes: &[
            (Level::Bypass, &["--dangerously-skip-permissions"]),
            (Level::AcceptEdits, &["--permission-mode", "acceptEdits"]),
            (Level::Plan, &["--permission-mode", "plan"]),
        ],
        verified: true,
    },
    KindPerms {
        kind: "codex",
        reads: &[
            (Level::Bypass, &["--dangerously-bypass-approvals-and-sandbox"]),
            (Level::Bypass, &["--yolo"]),
            (Level::AcceptEdits, &["--full-auto"]),
            (Level::AcceptEdits, &["--ask-for-approval", "on-request"]),
            (Level::AcceptEdits, &["-a", "on-request"]),
            (Level::Plan, &["--sandbox", "read-only"]),
            (Level::Plan, &["-s", "read-only"]),
        ],
        writes: &[
            (Level::Bypass, &["--dangerously-bypass-approvals-and-sandbox"]),
            (Level::AcceptEdits, &["--ask-for-approval", "on-request"]),
            (Level::Plan, &["--sandbox", "read-only"]),
        ],
        verified: false,
    },
    KindPerms {
        kind: "gemini",
        reads: &[
            (Level::Bypass, &["--yolo"]),
            (Level::Bypass, &["-y"]),
            (Level::Bypass, &["--approval-mode", "yolo"]),
            (Level::AcceptEdits, &["--approval-mode", "auto_edit"]),
        ],
        writes: &[(Level::Bypass, &["--yolo"]), (Level::AcceptEdits, &["--approval-mode", "auto_edit"])],
        verified: false,
    },
    KindPerms {
        kind: "aider",
        reads: &[(Level::Bypass, &["--yes-always"])],
        writes: &[(Level::Bypass, &["--yes-always"])],
        verified: false,
    },
    KindPerms {
        kind: "copilot",
        reads: &[(Level::Bypass, &["--allow-all-tools"])],
        writes: &[(Level::Bypass, &["--allow-all-tools"])],
        verified: false,
    },
    KindPerms {
        kind: "amp",
        reads: &[(Level::Bypass, &["--dangerously-allow-all"])],
        writes: &[(Level::Bypass, &["--dangerously-allow-all"])],
        verified: false,
    },
    // No permission flag on its command line that this table knows of:
    // every level runs it with no flags, as `default`.
    KindPerms { kind: "goose", reads: &[], writes: &[], verified: false },
    KindPerms {
        kind: "opencode",
        reads: &[(Level::Bypass, &["--auto"])],
        writes: &[(Level::Bypass, &["--auto"])],
        verified: true,
    },
];

pub fn of(kind: &str) -> Option<&'static KindPerms> {
    TABLE.iter().find(|k| k.kind == kind)
}

/// Whether `cmd` (argv, program first) contains `pattern` as consecutive
/// arguments, or as `--flag=value` for a two-part pattern.
fn says(cmd: &[String], pattern: &[&str]) -> bool {
    let args = cmd.get(1..).unwrap_or_default();
    match pattern {
        [flag] => args.iter().any(|a| a == flag),
        [flag, value] => {
            args.windows(2).any(|w| w[0] == *flag && w[1] == *value) || args.iter().any(|a| *a == format!("{flag}={value}"))
        }
        _ => false,
    }
}

/// The level a running agent's command line asks for. A flag the table
/// does not know reads as `default`. If two are given, the looser wins: that
/// is what the agent is actually allowed to do.
pub fn level_of(kind: &str, cmd: &[String]) -> Level {
    let Some(k) = of(kind) else { return Level::Default };
    k.reads.iter().filter(|(_, p)| says(cmd, p)).map(|(l, _)| *l).min().unwrap_or(Level::Default)
}

/// The flags that give `kind` `level`, or the nearest stricter level it can
/// say, with the level actually used. `default` is always sayable (no flags),
/// so this is `None` only for `plan` on a kind with no read-only flag.
pub fn flags_for(kind: &str, level: Level) -> Option<(Level, Vec<String>)> {
    const ORDER: [Level; 4] = [Level::Bypass, Level::AcceptEdits, Level::Default, Level::Plan];
    let writes = of(kind).map_or(&[][..], |k| k.writes);
    for l in ORDER.into_iter().filter(|l| *l >= level) {
        if l == Level::Default {
            return Some((Level::Default, Vec::new()));
        }
        if let Some((_, flags)) = writes.iter().find(|(w, _)| *w == l) {
            return Some((l, flags.iter().map(|s| s.to_string()).collect()));
        }
    }
    None
}

/// The table as JSON, for `scripts/check-agent-flags.mjs`: each kind with
/// every flag it should accept.
pub fn flag_table_json() -> String {
    let rows: Vec<serde_json::Value> = TABLE
        .iter()
        .map(|k| {
            let mut flags: Vec<&str> =
                k.reads.iter().chain(k.writes.iter()).filter_map(|(_, p)| p.first().copied()).collect();
            flags.sort_unstable();
            flags.dedup();
            serde_json::json!({ "kind": k.kind, "flags": flags, "verified": k.verified })
        })
        .collect();
    serde_json::to_string_pretty(&rows).expect("serializes")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::AGENTS;

    fn cmd(s: &str) -> Vec<String> {
        s.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn every_kind_has_a_row() {
        for kind in AGENTS {
            assert!(of(kind).is_some(), "{kind}");
        }
        assert_eq!(TABLE.len(), AGENTS.len());
    }

    #[test]
    fn reading_a_parent() {
        assert_eq!(level_of("claude", &cmd("claude --dangerously-skip-permissions")), Level::Bypass);
        assert_eq!(level_of("claude", &cmd("claude --permission-mode acceptEdits")), Level::AcceptEdits);
        assert_eq!(level_of("claude", &cmd("claude --permission-mode=plan")), Level::Plan);
        assert_eq!(level_of("claude", &cmd("claude --permission-mode auto")), Level::AcceptEdits);
        assert_eq!(level_of("claude", &cmd("claude --permission-mode manual")), Level::Default);
        assert_eq!(level_of("claude", &cmd("claude")), Level::Default);
        assert_eq!(level_of("claude", &cmd("claude --frobnicate")), Level::Default, "unknown flag");
        assert_eq!(level_of("claude", &cmd("claude --permission-mode plan --dangerously-skip-permissions")), Level::Bypass);
        assert_eq!(level_of("codex", &cmd("codex --full-auto")), Level::AcceptEdits);
        assert_eq!(level_of("codex", &cmd("codex -s read-only")), Level::Plan);
        assert_eq!(level_of("nope", &cmd("nope --yolo")), Level::Default);
        // The program name is not a flag.
        assert_eq!(level_of("aider", &cmd("--yes-always")), Level::Default);
    }

    /// The whole matrix: every level for every kind gives that level's flags,
    /// or a stricter level's, never a looser one; only `plan` can be unsayable.
    #[test]
    fn every_level_for_every_kind() {
        let levels = [Level::Bypass, Level::AcceptEdits, Level::Default, Level::Plan];
        for kind in AGENTS {
            for level in levels {
                let Some((used, flags)) = flags_for(kind, level) else {
                    assert_eq!(level, Level::Plan, "{kind} {level:?}");
                    continue;
                };
                assert!(used >= level, "{kind} {level:?} -> {used:?}");
                assert_eq!(flags.is_empty(), used == Level::Default, "{kind} {level:?}");
            }
        }
        assert_eq!(flags_for("claude", Level::Bypass), Some((Level::Bypass, cmd("--dangerously-skip-permissions"))));
        assert_eq!(flags_for("claude", Level::Plan), Some((Level::Plan, cmd("--permission-mode plan"))));
        assert_eq!(flags_for("codex", Level::AcceptEdits), Some((Level::AcceptEdits, cmd("--ask-for-approval on-request"))));
        assert_eq!(flags_for("codex", Level::Plan), Some((Level::Plan, cmd("--sandbox read-only"))));
        assert_eq!(flags_for("claude", Level::Default), Some((Level::Default, vec![])));
    }

    #[test]
    fn a_level_a_kind_cannot_say_goes_stricter() {
        // aider has only bypass: accept-edits goes to default.
        assert_eq!(flags_for("aider", Level::AcceptEdits), Some((Level::Default, vec![])));
        assert_eq!(flags_for("aider", Level::Bypass), Some((Level::Bypass, cmd("--yes-always"))));
        assert_eq!(flags_for("opencode", Level::Bypass), Some((Level::Bypass, cmd("--auto"))));
        assert_eq!(flags_for("opencode", Level::AcceptEdits), Some((Level::Default, vec![])));
    }

    #[test]
    fn plan_has_no_fallback() {
        // default is looser than plan, so a kind with no read-only flag has
        // nothing to fall back to.
        for kind in ["gemini", "aider", "copilot", "amp", "goose", "opencode", "nope"] {
            assert_eq!(flags_for(kind, Level::Plan), None, "{kind}");
        }
    }

    #[test]
    fn the_flag_table_lists_each_flag_once() {
        let v: serde_json::Value = serde_json::from_str(&flag_table_json()).unwrap();
        let claude = v.as_array().unwrap().iter().find(|r| r["kind"] == "claude").unwrap();
        assert_eq!(claude["flags"], serde_json::json!(["--dangerously-skip-permissions", "--permission-mode"]));
    }
}
