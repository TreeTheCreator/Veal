//! `vl`, the command agents run from a pane to drive other panes (plan-21
//! section 4). Parsing, the request each command sends, and how a reply is
//! printed live here so they can be tested; `bin/vl.rs` does the I/O.

use veal_core::protocol::{AgentInfo, AgentStateKind, ClientMsg, DenyReason, Level, Name, ReadSource, ReplyBody, Split, Target, WorktreeInfo};

pub const USAGE: &str = "\
vl drives other Veal panes from inside one. Run vl --skill for a guide.

  vl agent start <name> --kind <kind> [--cwd DIR] [--worktree BRANCH]
                 [--permission-mode MODE] [-- ARGS...]
  vl agent prompt <name> <text...> [--wait] [--timeout ms] [--no-submit]
  vl agent wait <name> --until idle,blocked [--timeout ms]
  vl agent read <name> [--lines N] [--source screen|recent]
  vl agent list
  vl agent stop <name> [--keep-worktree]
  vl pane read <target> [--lines N] [--source screen|recent]
  vl pane wait-output <target> <regex> [--timeout ms]
  vl pane run <target> <command...>
  vl worktree list
  vl worktree remove <path> [--force]
  vl integration install|remove claude|codex
  vl hook <event>

<kind> is any agent CLI: a program on PATH (claude, codex, kimi, ...) or a
path to one. claude, codex and opencode report idle and working; others go
quiet instead.
MODE is bypass, accept-edits, plan or default; an agent may only pick one as
strict as its own or stricter. <target> is the name of an agent this pane
started, a session key, or . for this pane. --json prints the reply as JSON.
Put -- before a command or pattern that starts with a dash:
  vl pane run tests -- cargo test --release

Exit codes: 0 ok, 1 error, 2 timed out, 3 denied, 4 not found.
";

/// The wait `pane wait-output` and `agent wait` use when none is given.
pub const DEFAULT_WAIT_MS: u64 = 60_000;
/// `agent prompt --wait` waits longer: a task, not a line of output.
pub const PROMPT_WAIT_MS: u64 = 600_000;

// Parsed once per run; boxing the messages would buy nothing.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, PartialEq)]
pub enum Parsed {
    Help,
    /// `vl --skill`: the guide for agents.
    Skill,
    /// Send `msg`; if it succeeds and `then` is set, send that too and report
    /// its reply.
    Run { msg: ClientMsg, then: Option<ClientMsg>, json: bool },
    /// `vl hook <event> [input]`: from an agent's hook, never an error.
    /// Codex passes its JSON as the last argument.
    Hook { event: String, arg: String },
    /// `vl integration install|remove <kind>`.
    Integration { install: bool, kind: String },
}

/// Options that take a value.
const VALUED: &[&str] =
    &["--lines", "--source", "--timeout", "--kind", "--cwd", "--worktree", "--split", "--permission-mode", "--until"];
/// Options that stand alone.
const SWITCHES: &[&str] = &["--wait", "--no-submit", "--keep-worktree", "--force"];

/// `args` without the program name. `me` is `VEAL_SESSION`, which `.` means.
pub fn parse(args: &[String], me: Option<&str>) -> Result<Parsed, String> {
    // Before any option parsing: a hook's input may look like anything.
    if args.first().is_some_and(|a| a == "hook") {
        let event = args.get(1).cloned().unwrap_or_default();
        return Ok(Parsed::Hook { event, arg: args.get(2..).unwrap_or_default().join(" ") });
    }
    let mut json = false;
    let mut words = Vec::new();
    // Where the words after `--` begin.
    let mut rest_at: Option<usize> = None;
    let mut flags: Vec<(String, String)> = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "-h" | "--help" | "help" => return Ok(Parsed::Help),
            "--skill" => return Ok(Parsed::Skill),
            "--json" => json = true,
            // Everything after `--` is words, flags or not.
            "--" => {
                rest_at.get_or_insert(words.len());
                words.extend(it.by_ref().cloned());
            }
            f if VALUED.contains(&f) => {
                let v = it.next().ok_or_else(|| format!("{f} needs a value"))?;
                flags.push((f.to_string(), v.clone()));
            }
            f if SWITCHES.contains(&f) => flags.push((f.to_string(), String::new())),
            f if f.starts_with("--") => return Err(format!("unknown option {f}")),
            _ => words.push(a.clone()),
        }
    }
    let flag = |name: &str| flags.iter().rev().find(|(f, _)| f == name).map(|(_, v)| v.as_str());
    let has = |name: &str| flags.iter().any(|(f, _)| f == name);
    let allow = |ok: &[&str]| match flags.iter().find(|(f, _)| !ok.contains(&f.as_str())) {
        Some((f, _)) => Err(format!("{f} does not apply here")),
        None => Ok(()),
    };
    let target = |w: Option<&String>| -> Result<Target, String> {
        let w = w.ok_or("missing <target>")?;
        let s = if w == "." { me.ok_or(". needs VEAL_SESSION, which Veal sets in each pane")?.to_string() } else { w.clone() };
        Target::try_from(s)
    };
    let one_target = |what: &str| -> Result<Target, String> {
        if words.len() != 3 {
            return Err(format!("{what} takes one <name>"));
        }
        target(words.get(2))
    };
    let read = |t: Target| -> Result<ClientMsg, String> {
        let lines = flag("--lines").map(|v| v.parse::<u32>().map_err(|_| format!("--lines {v}: not a number"))).transpose()?;
        let source = match flag("--source") {
            None | Some("screen") => ReadSource::Screen,
            Some("recent") => ReadSource::Recent,
            Some(v) => return Err(format!("--source {v}: screen or recent")),
        };
        Ok(ClientMsg::PaneRead { target: t, lines, source })
    };
    let words_str: Vec<&str> = words.iter().map(String::as_str).collect();
    let mut then = None;
    let msg = match words_str.as_slice() {
        [] => return Ok(Parsed::Help),
        ["pane", "read", ..] => {
            allow(&["--lines", "--source"])?;
            if words.len() > 3 {
                return Err("pane read takes one <target>".into());
            }
            read(target(words.get(2))?)?
        }
        ["pane", "wait-output", ..] => {
            allow(&["--timeout"])?;
            let regex = match &words[2..] {
                [_, r] => r.clone(),
                _ => return Err("pane wait-output takes <target> <regex>".into()),
            };
            ClientMsg::PaneWaitOutput { target: target(words.get(2))?, regex, timeout_ms: timeout(flag("--timeout"), DEFAULT_WAIT_MS)? }
        }
        ["pane", "run", ..] => {
            allow(&[])?;
            if words.len() < 4 {
                return Err("pane run takes <target> <command...>".into());
            }
            ClientMsg::PaneRun { target: target(words.get(2))?, command: words[3..].join(" ") }
        }
        ["agent", "start", ..] => {
            allow(&["--kind", "--cwd", "--worktree", "--split", "--permission-mode"])?;
            let named = rest_at.unwrap_or(words.len());
            if named != 3 {
                return Err("agent start takes one <name>; put the agent's own arguments after --".into());
            }
            let name = Name::try_from(words[2].clone())?;
            let kind = flag("--kind").ok_or("agent start needs --kind")?.to_string();
            // No longer in the usage: the window keeps its grid balanced and
            // ignores it. Still parsed, so older commands keep working.
            let split = match flag("--split") {
                None => None,
                Some("right") => Some(Split::Right),
                Some("down") => Some(Split::Down),
                Some(v) => return Err(format!("--split {v}: right or down")),
            };
            let permission_mode = flag("--permission-mode").map(level).transpose()?;
            let args = rest_at.map(|i| words[i..].to_vec());
            ClientMsg::AgentStart {
                name,
                kind,
                cwd: flag("--cwd").map(String::from),
                worktree: flag("--worktree").map(String::from),
                args,
                split,
                permission_mode,
            }
        }
        ["agent", "prompt", ..] => {
            allow(&["--wait", "--timeout", "--no-submit"])?;
            if words.len() < 4 {
                return Err("agent prompt takes <name> <text...>".into());
            }
            let t = target(words.get(2))?;
            if has("--wait") {
                if has("--no-submit") {
                    return Err("--wait needs the prompt submitted".into());
                }
                let until = vec![AgentStateKind::Idle, AgentStateKind::Blocked];
                then = Some(ClientMsg::AgentWait { target: t.clone(), until, timeout_ms: timeout(flag("--timeout"), PROMPT_WAIT_MS)? });
            } else if has("--timeout") {
                return Err("--timeout goes with --wait".into());
            }
            ClientMsg::AgentPrompt { target: t, text: words[3..].join(" "), submit: !has("--no-submit") }
        }
        ["agent", "wait", ..] => {
            allow(&["--until", "--timeout"])?;
            let t = one_target("agent wait")?;
            let until = flag("--until").ok_or("agent wait needs --until, e.g. --until idle,blocked")?;
            let until = until.split(',').map(|s| state(s.trim())).collect::<Result<Vec<_>, _>>()?;
            ClientMsg::AgentWait { target: t, until, timeout_ms: timeout(flag("--timeout"), DEFAULT_WAIT_MS)? }
        }
        ["agent", "read", ..] => {
            allow(&["--lines", "--source"])?;
            read(one_target("agent read")?)?
        }
        ["agent", "list"] => {
            allow(&[])?;
            ClientMsg::AgentList
        }
        ["agent", "stop", ..] => {
            allow(&["--keep-worktree"])?;
            ClientMsg::AgentStop { target: one_target("agent stop")?, keep_worktree: has("--keep-worktree") }
        }
        ["worktree", "list"] => {
            allow(&[])?;
            ClientMsg::Worktrees
        }
        ["worktree", "remove", path] => {
            allow(&["--force"])?;
            ClientMsg::WorktreeRemove { path: path.to_string(), force: has("--force") }
        }
        ["integration", verb @ ("install" | "remove"), kind @ ("claude" | "codex")] => {
            return Ok(Parsed::Integration { install: *verb == "install", kind: kind.to_string() })
        }
        ["integration", ..] => return Err("vl integration install|remove claude|codex".into()),
        _ => return Err(format!("unknown command: {}", words.join(" "))),
    };
    Ok(Parsed::Run { msg, then, json })
}

fn timeout(v: Option<&str>, default: u64) -> Result<u64, String> {
    v.map_or(Ok(default), |v| v.parse().map_err(|_| format!("--timeout {v}: milliseconds")))
}

fn level(v: &str) -> Result<Level, String> {
    serde_json::from_value(serde_json::Value::String(v.into()))
        .map_err(|_| format!("--permission-mode {v}: bypass, accept-edits, plan or default"))
}

fn state(v: &str) -> Result<AgentStateKind, String> {
    serde_json::from_value(serde_json::Value::String(v.into()))
        .map_err(|_| format!("{v:?} is not a state: starting, working, blocked, idle, exited or unknown"))
}

/// A word for a state, as agents and people read it.
fn word<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_value(v).ok().and_then(|v| v.as_str().map(String::from)).unwrap_or_default()
}

/// A canonical Windows path without its `\\?\` prefix, which shells and
/// agents print oddly. A share keeps its leading `\\`: `\\?\UNC\srv\x` is
/// `\\srv\x`, not the relative `UNC\srv\x`.
pub fn plain_path(p: &str) -> String {
    if let Some(rest) = p.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else {
        p.strip_prefix(r"\\?\").unwrap_or(p).to_string()
    }
}

pub fn exit_code(result: &Result<ReplyBody, String>) -> i32 {
    match result {
        Ok(ReplyBody::Timeout { .. }) => 2,
        Ok(ReplyBody::Denied { reason: DenyReason::NotFound }) => 4,
        Ok(ReplyBody::Denied { .. }) => 3,
        Ok(_) => 0,
        Err(_) => 1,
    }
}

/// `exit_code`, knowing the request: a wait answered because the agent
/// exited, when the wait did not ask for that, is an error.
pub fn exit_code_for(req: &ClientMsg, result: &Result<ReplyBody, String>) -> i32 {
    if let (ClientMsg::AgentWait { until, .. }, Ok(ReplyBody::AgentState { state: AgentStateKind::Exited, .. })) = (req, result) {
        if !until.contains(&AgentStateKind::Exited) {
            return 1;
        }
    }
    exit_code(result)
}

/// What a denial means, in words an agent can act on.
pub fn describe(reason: DenyReason) -> &'static str {
    match reason {
        DenyReason::Cap => "denied: Veal is at its pane limit",
        DenyReason::Depth => "denied: an agent started by another agent cannot start agents",
        DenyReason::Disabled => "denied: \"Agents may start agents\" is off in Veal's Settings",
        DenyReason::Rate => "denied: too many requests, try again in a minute",
        DenyReason::Scope => "denied: only this pane and the agents it started, and no looser permission mode",
        DenyReason::NoRepo => "denied: not inside a git repository",
        DenyReason::NotFound => "not found: no such pane",
    }
}

fn agent_rows(agents: &[AgentInfo]) -> String {
    if agents.is_empty() {
        return "no agents\n".into();
    }
    let mut out = String::new();
    for a in agents {
        let name = a.name.as_ref().map_or(a.key.as_str(), Name::as_str);
        let quiet = if a.quiet { " (quiet)" } else { "" };
        out += &format!("{name}  {}  {}{quiet}  {}", a.kind.as_deref().unwrap_or("-"), word(&a.state), word(&a.mode));
        if let Some(p) = &a.parent_ended {
            out += &format!("  parent {p} ended");
        }
        if let Some(w) = &a.worktree {
            out += &format!("  {w}");
        }
        out += "\n";
    }
    out
}

fn worktree_rows(list: &[WorktreeInfo]) -> String {
    if list.is_empty() {
        return "no worktrees\n".into();
    }
    let mut out = String::new();
    for w in list {
        let using = w.key.as_ref().map_or_else(|| "kept".to_string(), |_| format!("in use by {}", w.agent));
        out += &format!("{}  {}  {using}", w.path, w.branch);
        if !w.dirty.is_empty() {
            out += &format!("  {} uncommitted", w.dirty.len());
        }
        if w.ahead > 0 {
            out += &format!("  {} commits", w.ahead);
        }
        out += "\n";
    }
    out
}

/// What to print for a reply: (stdout, stderr).
pub fn render(result: &Result<ReplyBody, String>, json: bool) -> (String, String) {
    if json {
        let out = match result {
            Ok(body) => serde_json::to_string(body).expect("replies serialize"),
            Err(e) => format!(r#"{{"t":"error","message":{}}}"#, serde_json::to_string(e).expect("a string serializes")),
        };
        return (out + "\n", String::new());
    }
    match result {
        Ok(ReplyBody::Text { text }) => (format!("{text}\n"), String::new()),
        Ok(ReplyBody::Ok) => (String::new(), String::new()),
        Ok(ReplyBody::Timeout { state: None, .. }) => (String::new(), "timed out\n".into()),
        Ok(ReplyBody::Timeout { state: Some(s), quiet }) => {
            let q = if *quiet { " (quiet: no output for a while)" } else { "" };
            (String::new(), format!("timed out; last state {}{q}\n", word(s)))
        }
        Ok(ReplyBody::Denied { reason }) => (String::new(), format!("{}\n", describe(*reason))),
        Ok(ReplyBody::AgentState { state, quiet }) => (format!("{}{}\n", word(state), if *quiet { " (quiet)" } else { "" }), String::new()),
        Ok(ReplyBody::AgentStarted { key, mode, flags, worktree }) => {
            let mut out = format!("started {key}\nmode {}", word(mode));
            if !flags.is_empty() {
                out += &format!(" ({})", flags.join(" "));
            }
            out += "\n";
            if let Some(w) = worktree {
                out += &format!("worktree {w}\n");
            }
            (out, String::new())
        }
        Ok(ReplyBody::AgentList { agents }) => (agent_rows(agents), String::new()),
        Ok(ReplyBody::Worktrees { worktrees }) => (worktree_rows(worktrees), String::new()),
        Ok(other) => (serde_json::to_string(other).expect("replies serialize") + "\n", String::new()),
        Err(e) => (String::new(), format!("vl: {e}\n")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ME: &str = "0f8fad5b-d9cb-469f-a165-70867728950e";

    #[test]
    fn paths_lose_the_verbatim_prefix_but_stay_absolute() {
        assert_eq!(plain_path(r"\\?\C:\work\veal"), r"C:\work\veal");
        assert_eq!(plain_path(r"\\?\UNC\srv\share\x"), r"\\srv\share\x");
        assert_eq!(plain_path(r"C:\work"), r"C:\work");
        assert_eq!(plain_path(r"\\srv\share"), r"\\srv\share");
    }

    fn p(s: &str) -> Result<Parsed, String> {
        let args: Vec<String> = s.split_whitespace().map(String::from).collect();
        parse(&args, Some(ME))
    }

    fn msg(s: &str) -> ClientMsg {
        match p(s) {
            Ok(Parsed::Run { msg, then: None, .. }) => msg,
            other => panic!("{s}: {other:?}"),
        }
    }

    fn t(s: &str) -> Target {
        Target::try_from(s.to_string()).unwrap()
    }

    #[test]
    fn pane_read() {
        assert_eq!(msg("pane read helper"), ClientMsg::PaneRead { target: t("helper"), lines: None, source: ReadSource::Screen });
        assert_eq!(
            msg("pane read . --lines 40 --source recent"),
            ClientMsg::PaneRead { target: t(ME), lines: Some(40), source: ReadSource::Recent }
        );
        assert!(p("pane read").unwrap_err().contains("target"));
        assert!(p("pane read a b").is_err());
        assert!(p("pane read a --lines x").is_err());
        assert!(p("pane read a --source all").is_err());
        assert!(p("pane read a --timeout 5").unwrap_err().contains("does not apply"));
        assert!(p("pane read Bad").is_err());
    }

    #[test]
    fn pane_wait_output() {
        assert_eq!(
            msg(r"pane wait-output helper done\s*$"),
            ClientMsg::PaneWaitOutput { target: t("helper"), regex: r"done\s*$".into(), timeout_ms: DEFAULT_WAIT_MS }
        );
        assert_eq!(
            msg("pane wait-output helper x --timeout 500"),
            ClientMsg::PaneWaitOutput { target: t("helper"), regex: "x".into(), timeout_ms: 500 }
        );
        assert!(p("pane wait-output helper").is_err());
        // A pattern that starts with dashes goes after `--`.
        assert_eq!(
            msg("pane wait-output helper -- --done"),
            ClientMsg::PaneWaitOutput { target: t("helper"), regex: "--done".into(), timeout_ms: DEFAULT_WAIT_MS }
        );
    }

    #[test]
    fn pane_run_joins_the_command() {
        assert_eq!(
            msg("pane run sh cargo test --json -- -q"),
            ClientMsg::PaneRun { target: t("sh"), command: "cargo test -q".into() },
            "--json before -- is vl's own"
        );
        assert_eq!(
            msg("pane run sh -- cargo test --json"),
            ClientMsg::PaneRun { target: t("sh"), command: "cargo test --json".into() }
        );
        assert!(p("pane run sh").is_err());
    }

    #[test]
    fn agent_start() {
        assert_eq!(
            msg("agent start helper --kind codex"),
            ClientMsg::AgentStart {
                name: Name::try_from("helper".to_string()).unwrap(),
                kind: "codex".into(),
                cwd: None,
                worktree: None,
                args: None,
                split: None,
                permission_mode: None,
            }
        );
        assert_eq!(
            msg("agent start h --kind claude --cwd sub --worktree try-x --split down --permission-mode plan -- --model opus"),
            ClientMsg::AgentStart {
                name: Name::try_from("h".to_string()).unwrap(),
                kind: "claude".into(),
                cwd: Some("sub".into()),
                worktree: Some("try-x".into()),
                args: Some(vec!["--model".into(), "opus".into()]),
                split: Some(Split::Down),
                permission_mode: Some(Level::Plan),
            }
        );
        assert!(p("agent start helper").unwrap_err().contains("--kind"));
        assert!(p("agent start Helper --kind claude").is_err());
        assert!(p("agent start a b --kind claude").unwrap_err().contains("one <name>"));
        assert!(p("agent start a --kind claude --split left").is_err());
        assert!(p("agent start a --kind claude --permission-mode yolo").unwrap_err().contains("accept-edits"));
        assert!(p("agent start a --kind claude --wait").unwrap_err().contains("does not apply"));
    }

    #[test]
    fn agent_prompt_and_wait() {
        assert_eq!(
            msg("agent prompt helper fix the tests"),
            ClientMsg::AgentPrompt { target: t("helper"), text: "fix the tests".into(), submit: true }
        );
        assert_eq!(
            msg("agent prompt helper draft --no-submit"),
            ClientMsg::AgentPrompt { target: t("helper"), text: "draft".into(), submit: false }
        );
        match p("agent prompt helper go --wait --timeout 5000").unwrap() {
            Parsed::Run { msg, then: Some(then), .. } => {
                assert!(matches!(msg, ClientMsg::AgentPrompt { submit: true, .. }));
                assert_eq!(
                    then,
                    ClientMsg::AgentWait {
                        target: t("helper"),
                        until: vec![AgentStateKind::Idle, AgentStateKind::Blocked],
                        timeout_ms: 5000
                    }
                );
            }
            other => panic!("{other:?}"),
        }
        assert!(matches!(p("agent prompt h go --wait"), Ok(Parsed::Run { then: Some(ClientMsg::AgentWait { timeout_ms: PROMPT_WAIT_MS, .. }), .. })));
        assert!(p("agent prompt helper").is_err());
        assert!(p("agent prompt h x --timeout 5").unwrap_err().contains("--wait"));
        assert!(p("agent prompt h x --wait --no-submit").is_err());
        assert_eq!(
            msg("agent wait helper --until idle,blocked --timeout 9"),
            ClientMsg::AgentWait { target: t("helper"), until: vec![AgentStateKind::Idle, AgentStateKind::Blocked], timeout_ms: 9 }
        );
        assert!(p("agent wait helper").unwrap_err().contains("--until"));
        assert!(p("agent wait helper --until done").unwrap_err().contains("not a state"));
    }

    #[test]
    fn agent_read_list_stop_and_worktrees() {
        assert_eq!(
            msg("agent read helper --lines 120 --source recent"),
            ClientMsg::PaneRead { target: t("helper"), lines: Some(120), source: ReadSource::Recent }
        );
        assert_eq!(msg("agent list"), ClientMsg::AgentList);
        assert_eq!(msg("agent stop helper"), ClientMsg::AgentStop { target: t("helper"), keep_worktree: false });
        assert_eq!(msg("agent stop helper --keep-worktree"), ClientMsg::AgentStop { target: t("helper"), keep_worktree: true });
        assert!(p("agent stop").is_err());
        assert_eq!(msg("worktree list"), ClientMsg::Worktrees);
        assert_eq!(msg(r"worktree remove C:\wt --force"), ClientMsg::WorktreeRemove { path: r"C:\wt".into(), force: true });
    }

    #[test]
    fn local_commands() {
        assert_eq!(p("--skill"), Ok(Parsed::Skill));
        assert_eq!(p("hook Stop"), Ok(Parsed::Hook { event: "Stop".into(), arg: String::new() }));
        let codex: Vec<String> = ["hook", "codex", r#"{"type":"agent-turn-complete"}"#].map(String::from).to_vec();
        assert_eq!(parse(&codex, None), Ok(Parsed::Hook { event: "codex".into(), arg: r#"{"type":"agent-turn-complete"}"#.into() }));
        assert!(matches!(p("hook --weird"), Ok(Parsed::Hook { .. })), "a hook never fails to parse");
        assert_eq!(p("integration install claude"), Ok(Parsed::Integration { install: true, kind: "claude".into() }));
        assert_eq!(p("integration remove codex"), Ok(Parsed::Integration { install: false, kind: "codex".into() }));
        assert!(p("integration install aider").is_err());
    }

    #[test]
    fn help_json_and_errors() {
        assert_eq!(p(""), Ok(Parsed::Help));
        assert_eq!(p("--help"), Ok(Parsed::Help));
        assert!(matches!(p("--json pane read a"), Ok(Parsed::Run { json: true, .. })));
        assert!(p("pane fly a").unwrap_err().contains("unknown command"));
        assert!(p("pane read a --frob").unwrap_err().contains("unknown option"));
        let args = vec!["pane".to_string(), "read".into(), ".".into()];
        assert!(parse(&args, None).unwrap_err().contains("VEAL_SESSION"));
    }

    #[test]
    fn exit_codes() {
        assert_eq!(exit_code(&Ok(ReplyBody::Text { text: "x".into() })), 0);
        assert_eq!(exit_code(&Ok(ReplyBody::Ok)), 0);
        assert_eq!(exit_code(&Ok(ReplyBody::Timeout { state: None, quiet: false })), 2);
        assert_eq!(exit_code(&Ok(ReplyBody::Denied { reason: DenyReason::Scope })), 3);
        assert_eq!(exit_code(&Ok(ReplyBody::Denied { reason: DenyReason::Disabled })), 3);
        assert_eq!(exit_code(&Ok(ReplyBody::Denied { reason: DenyReason::NotFound })), 4);
        assert_eq!(exit_code(&Err("boom".into())), 1);
        let wait = |until| ClientMsg::AgentWait { target: t("h"), until, timeout_ms: 1 };
        let exited = Ok(ReplyBody::AgentState { state: AgentStateKind::Exited, quiet: false });
        assert_eq!(exit_code_for(&wait(vec![AgentStateKind::Idle]), &exited), 1, "it exited instead");
        assert_eq!(exit_code_for(&wait(vec![AgentStateKind::Exited]), &exited), 0);
    }

    #[test]
    fn rendering() {
        let text = Ok(ReplyBody::Text { text: "hi".into() });
        assert_eq!(render(&text, false), ("hi\n".into(), String::new()));
        assert_eq!(render(&text, true).0, "{\"t\":\"text\",\"text\":\"hi\"}\n");
        let denied = Ok(ReplyBody::Denied { reason: DenyReason::Scope });
        assert!(render(&denied, false).1.starts_with("denied:"));
        assert_eq!(render(&Err("say \"x\"".into()), true).0, "{\"t\":\"error\",\"message\":\"say \\\"x\\\"\"}\n");
        assert_eq!(render(&Ok(ReplyBody::Timeout { state: None, quiet: false }), false).1, "timed out\n");
        let quiet = Ok(ReplyBody::Timeout { state: Some(AgentStateKind::Unknown), quiet: true });
        assert!(render(&quiet, false).1.starts_with("timed out; last state unknown (quiet"));
        assert_eq!(render(&Ok(ReplyBody::AgentState { state: AgentStateKind::Idle, quiet: false }), false).0, "idle\n");
        let started = Ok(ReplyBody::AgentStarted {
            key: ME.into(),
            mode: Level::AcceptEdits,
            flags: vec!["--permission-mode".into(), "acceptEdits".into()],
            worktree: Some(r"C:\wt".into()),
        });
        assert_eq!(render(&started, false).0, format!("started {ME}\nmode accept-edits (--permission-mode acceptEdits)\nworktree C:\\wt\n"));
        let list = Ok(ReplyBody::AgentList {
            agents: vec![AgentInfo {
                key: ME.into(),
                name: Some(Name::try_from("helper".to_string()).unwrap()),
                kind: Some("codex".into()),
                state: AgentStateKind::Working,
                quiet: false,
                mode: Level::Plan,
                parent: None,
                parent_ended: Some("lead".into()),
                worktree: None,
            }],
        });
        assert_eq!(render(&list, false).0, "helper  codex  working  plan  parent lead ended\n");
        assert_eq!(render(&Ok(ReplyBody::AgentList { agents: vec![] }), false).0, "no agents\n");
    }
}
