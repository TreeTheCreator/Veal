//! An orchestrated agent's state from its inputs (plan-21 section 3 and task
//! 6). Pure, so the order of precedence is tested here: the process exiting
//! beats a hook, a hook beats the screen, the screen beats the quiet timer.

use crate::protocol::AgentStateKind;
use std::time::Duration;

/// No output for this long after some output: a kind with no screen rules
/// reports `unknown` with `quiet` set.
pub const QUIET: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Inputs {
    pub exited: bool,
    /// The last state a hook reported, if hooks are installed and have run.
    pub hook: Option<AgentStateKind>,
    /// Whether the kind has screen rules.
    pub has_table: bool,
    /// What the rules say about the screen now; `None` if nothing matched.
    pub screen: Option<AgentStateKind>,
    /// Whether the child has printed anything yet.
    pub output_seen: bool,
    /// Time since the last output.
    pub quiet_for: Duration,
}

/// The new `(state, quiet)`, given the last one. A screen between two
/// recognisable frames keeps the last state rather than flicker to unknown.
pub fn next(prev: AgentStateKind, i: Inputs) -> (AgentStateKind, bool) {
    if i.exited {
        return (AgentStateKind::Exited, false);
    }
    if let Some(h) = i.hook {
        return (h, false);
    }
    if i.has_table {
        return match i.screen {
            Some(s) => (s, false),
            None => (prev, false),
        };
    }
    if !i.output_seen {
        return (AgentStateKind::Starting, false);
    }
    (AgentStateKind::Unknown, i.quiet_for >= QUIET)
}

/// Whether a wait for `until` is met. `unknown` never meets `idle`; it meets
/// only a wait that names `unknown` itself.
pub fn meets(state: AgentStateKind, until: &[AgentStateKind]) -> bool {
    until.contains(&state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use AgentStateKind::*;

    fn base() -> Inputs {
        Inputs { exited: false, hook: None, has_table: true, screen: None, output_seen: true, quiet_for: Duration::ZERO }
    }

    #[test]
    fn precedence() {
        let i = Inputs { exited: true, hook: Some(Idle), screen: Some(Working), ..base() };
        assert_eq!(next(Working, i), (Exited, false), "exit beats everything");
        let i = Inputs { hook: Some(Idle), screen: Some(Working), ..base() };
        assert_eq!(next(Working, i), (Idle, false), "a hook beats the screen");
        let i = Inputs { screen: Some(Blocked), ..base() };
        assert_eq!(next(Idle, i), (Blocked, false));
    }

    #[test]
    fn an_unrecognised_frame_keeps_the_last_state() {
        assert_eq!(next(Working, base()), (Working, false));
        assert_eq!(next(Starting, base()), (Starting, false));
    }

    #[test]
    fn a_kind_with_no_rules_goes_quiet() {
        let none = Inputs { has_table: false, ..base() };
        assert_eq!(next(Starting, Inputs { output_seen: false, ..none }), (Starting, false));
        assert_eq!(next(Starting, Inputs { quiet_for: Duration::from_secs(1), ..none }), (Unknown, false));
        assert_eq!(next(Unknown, Inputs { quiet_for: QUIET, ..none }), (Unknown, true));
        // A hook still gives the real state.
        assert_eq!(next(Unknown, Inputs { hook: Some(Idle), ..none }), (Idle, false));
    }

    #[test]
    fn unknown_never_meets_idle() {
        assert!(!meets(Unknown, &[Idle, Blocked]));
        assert!(meets(Idle, &[Idle, Blocked]));
        assert!(meets(Unknown, &[Unknown]));
    }
}
