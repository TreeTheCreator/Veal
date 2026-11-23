//! What each agent kind's screen says about its state, and how to type into
//! it (plan-21 sections 2 and 3). Rules look at the last few non-blank rows
//! of the grid, in order: blocked, then working, then idle. A kind with no
//! rules still gets prompts; its state is `unknown`, with `quiet` once its
//! output stops (the state machine in `state.rs`).
//!
//! Each kind's rules come with a recorded fixture from `scripts/gate`
//! (`record.mjs states-<kind>`), replayed in the tests below.

use crate::protocol::AgentStateKind;
use regex::Regex;
use std::sync::OnceLock;
use std::time::Duration;

/// How many non-blank rows from the bottom the rules read.
pub const ROWS: usize = 8;

pub struct Kind {
    pub kind: &'static str,
    /// Between a prompt's text and the CR that submits it, sent as its own
    /// write, so a TUI that treats a fast CR as part of a paste still submits.
    pub submit_gap: Duration,
    /// What to send for a line break in a prompt when bracketed paste is
    /// off. `None`: such a prompt is refused rather than submitted early.
    pub soft_newline: Option<&'static str>,
    /// `(state, pattern)` in priority order. Empty: no table yet.
    pub rules: &'static [(AgentStateKind, &'static str)],
    /// Rules checked against a recorded fixture.
    pub verified: bool,
}

const GAP: Duration = Duration::from_millis(80);

pub const KINDS: &[Kind] = &[
    Kind {
        kind: "claude",
        submit_gap: GAP,
        // Backslash then Enter is a line break in Claude Code's input.
        soft_newline: Some("\\\r"),
        rules: &[
            (AgentStateKind::Blocked, r"Do you want to|Esc to cancel|trust this folder"),
            (AgentStateKind::Working, r"esc to interrupt"),
            (AgentStateKind::Idle, r"(?m)^\s*❯"),
        ],
        verified: true,
    },
    Kind {
        kind: "codex",
        submit_gap: GAP,
        // Ctrl+J is a line break in Codex's composer.
        soft_newline: Some("\n"),
        rules: &[
            (AgentStateKind::Blocked, r"Allow command\?|Approve|Yes, proceed|\(y/n\)"),
            (AgentStateKind::Working, r"esc to interrupt|Esc to interrupt"),
            (AgentStateKind::Idle, r"⏎ send|send\s+⇧⏎|Ctrl\+J newline|⌃J newline"),
        ],
        verified: false,
    },
    Kind { kind: "aider", submit_gap: GAP, soft_newline: None, rules: &[], verified: false },
    Kind { kind: "gemini", submit_gap: GAP, soft_newline: None, rules: &[], verified: false },
    Kind { kind: "copilot", submit_gap: GAP, soft_newline: None, rules: &[], verified: false },
    Kind { kind: "amp", submit_gap: GAP, soft_newline: None, rules: &[], verified: false },
    Kind { kind: "goose", submit_gap: GAP, soft_newline: None, rules: &[], verified: false },
    Kind {
        kind: "opencode",
        submit_gap: GAP,
        soft_newline: None,
        // Its footer reads "esc interrupt" while it answers, and only the
        // key hints when it waits. No fixture shows a permission prompt yet,
        // so blocked has no rule.
        rules: &[
            (AgentStateKind::Working, r"esc interrupt"),
            (AgentStateKind::Idle, r"ctrl\+p commands"),
        ],
        verified: true,
    },
];

pub fn of(kind: &str) -> Option<&'static Kind> {
    KINDS.iter().find(|k| k.kind == kind)
}

/// Whether a kind has screen rules, so `idle` can be seen without hooks.
pub fn has_table(kind: &str) -> bool {
    of(kind).is_some_and(|k| !k.rules.is_empty())
}

/// Each kind's rules, compiled once.
type Compiled = Vec<(&'static str, Vec<(AgentStateKind, Regex)>)>;

fn compiled() -> &'static Compiled {
    static C: OnceLock<Compiled> = OnceLock::new();
    C.get_or_init(|| {
        KINDS
            .iter()
            .map(|k| (k.kind, k.rules.iter().map(|(s, p)| (*s, Regex::new(p).expect("screen rule"))).collect()))
            .collect()
    })
}

/// The last `ROWS` non-blank lines of a screen's text.
pub fn bottom(screen: &str) -> String {
    let rows: Vec<&str> = screen.lines().filter(|l| !l.trim().is_empty()).collect();
    rows[rows.len().saturating_sub(ROWS)..].join("\n")
}

/// The state the bottom of the screen shows, or `None` if no rule matches
/// (or the kind has none).
pub fn classify(kind: &str, bottom: &str) -> Option<AgentStateKind> {
    let (_, rules) = compiled().iter().find(|(k, _)| *k == kind)?;
    rules.iter().find(|(_, re)| re.is_match(bottom)).map(|(s, _)| *s)
}

/// A prompt as bytes to write: pasted whole when the child has bracketed
/// paste on, else typed with its line breaks as the kind's soft newline.
pub fn prompt_bytes(kind: &str, text: &str, bracketed: bool) -> Result<Vec<u8>, String> {
    if bracketed {
        // A paste-end inside the text would end the paste early.
        let clean = text.replace("\x1b[201~", "");
        return Ok(format!("\x1b[200~{clean}\x1b[201~").into_bytes());
    }
    let text = text.replace("\r\n", "\n");
    if !text.contains(['\n', '\r']) {
        return Ok(text.into_bytes());
    }
    match of(kind).and_then(|k| k.soft_newline) {
        Some(nl) => Ok(text.replace(['\n', '\r'], nl).into_bytes()),
        None => Err(format!("{kind} has no way to take a line break without bracketed paste; send one line")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::AGENTS;
    use crate::session::Session;

    #[test]
    fn every_kind_has_a_row_and_its_rules_compile() {
        for kind in AGENTS {
            assert!(of(kind).is_some(), "{kind}");
        }
        assert_eq!(compiled().len(), AGENTS.len());
        assert!(has_table("claude") && has_table("codex") && has_table("opencode") && !has_table("aider"));
    }

    #[test]
    fn bottom_skips_blank_rows() {
        let s = "a\n\nb\n   \nc\n\n\n";
        assert_eq!(bottom(s), "a\nb\nc");
        let many: String = (0..20).map(|i| format!("{i}\n")).collect();
        assert_eq!(bottom(&many).lines().count(), ROWS);
        assert!(bottom(&many).starts_with("12\n"));
    }

    #[test]
    fn prompts() {
        assert_eq!(prompt_bytes("claude", "hi\nthere", true).unwrap(), b"\x1b[200~hi\nthere\x1b[201~");
        assert_eq!(prompt_bytes("claude", "a\x1b[201~b", true).unwrap(), b"\x1b[200~ab\x1b[201~");
        assert_eq!(prompt_bytes("claude", "one line", false).unwrap(), b"one line");
        assert_eq!(prompt_bytes("claude", "a\r\nb", false).unwrap(), b"a\\\rb");
        assert!(prompt_bytes("aider", "a\nb", false).is_err());
        assert_eq!(prompt_bytes("aider", "a b", false).unwrap(), b"a b");
    }

    /// Replays a `record.mjs states-*` recording through the same emulator a
    /// session uses, and checks the screen at each labelled point.
    fn replay(kind: &str, bin: &[u8]) -> usize {
        let cols = u16::from_le_bytes([bin[0], bin[1]]);
        let rows = u16::from_le_bytes([bin[2], bin[3]]);
        let s = Session::new(cols, rows);
        let mut i = 4;
        let mut labels = 0;
        while i + 5 <= bin.len() {
            let k = bin[i];
            let len = u32::from_le_bytes(bin[i + 1..i + 5].try_into().unwrap()) as usize;
            let body = &bin[i + 5..i + 5 + len];
            i += 5 + len;
            match k {
                b'D' => {
                    s.feed(body);
                }
                b'R' => s.resize(u16::from_le_bytes([body[0], body[1]]), u16::from_le_bytes([body[2], body[3]])),
                b'L' => {
                    let want: AgentStateKind = serde_json::from_str(&format!("\"{}\"", String::from_utf8_lossy(body))).unwrap();
                    let screen = s.screen_rows().unwrap();
                    let b = bottom(&screen);
                    assert_eq!(classify(kind, &b), Some(want), "label {labels} ({want:?}), bottom rows:\n{b}");
                    labels += 1;
                }
                other => panic!("event {other}"),
            }
        }
        labels
    }

    #[test]
    fn claude_fixture_classifies_at_every_label() {
        let labels = replay("claude", include_bytes!("fixtures/states-claude.bin"));
        assert!(labels >= 6, "{labels}");
    }

    #[test]
    fn opencode_fixture_classifies_at_every_label() {
        let labels = replay("opencode", include_bytes!("fixtures/states-opencode.bin"));
        assert!(labels >= 3, "{labels}");
    }

    #[test]
    fn rules_on_hand_written_screens() {
        assert_eq!(classify("claude", "❯ \n  ⏸ manual mode on · esc to interrupt"), Some(AgentStateKind::Working));
        assert_eq!(classify("claude", " Do you want to create x?\n ❯ 1. Yes"), Some(AgentStateKind::Blocked));
        assert_eq!(classify("claude", "❯ \n  ⏵⏵ auto mode on (shift+tab to cycle)"), Some(AgentStateKind::Idle));
        assert_eq!(classify("claude", "PS C:\\> "), None);
        assert_eq!(classify("aider", "> "), None, "no table");
    }
}
