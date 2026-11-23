//! `vl`, the command agents run from a pane to drive other panes (plan-21
//! section 4). Parsing, the request each command sends, and how a reply is
//! printed live here so they can be tested; `bin/vl.rs` does the I/O.

use veal_core::protocol::{ClientMsg, DenyReason, ReadSource, ReplyBody, Target};

pub const USAGE: &str = "\
vl drives other Veal panes from inside one.

  vl pane read <target> [--lines N] [--source screen|recent]
  vl pane wait-output <target> <regex> [--timeout ms]
  vl pane run <target> <command...>

<target> is the name of an agent this pane started, a session key, or . for
this pane. --json prints the reply as JSON. Put -- before a command or
pattern that starts with a dash or has options of its own:
  vl pane run tests -- cargo test --release

Exit codes: 0 ok, 1 error, 2 timed out, 3 denied, 4 not found.
";

/// The wait `pane wait-output` uses when none is given.
pub const DEFAULT_WAIT_MS: u64 = 60_000;

#[derive(Debug, PartialEq)]
pub enum Parsed {
    Help,
    Run { msg: ClientMsg, json: bool },
}

/// `args` without the program name. `me` is `VEAL_SESSION`, which `.` means.
pub fn parse(args: &[String], me: Option<&str>) -> Result<Parsed, String> {
    let mut json = false;
    let mut words = Vec::new();
    let mut flags: Vec<(String, String)> = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "-h" | "--help" | "help" => return Ok(Parsed::Help),
            "--json" => json = true,
            // Everything after `--` is words, flags or not.
            "--" => words.extend(it.by_ref().cloned()),
            f @ ("--lines" | "--source" | "--timeout") => {
                let v = it.next().ok_or_else(|| format!("{f} needs a value"))?;
                flags.push((f.to_string(), v.clone()));
            }
            f if f.starts_with("--") => return Err(format!("unknown option {f}")),
            _ => words.push(a.clone()),
        }
    }
    let flag = |name: &str| flags.iter().rev().find(|(f, _)| f == name).map(|(_, v)| v.as_str());
    let allow = |ok: &[&str]| match flags.iter().find(|(f, _)| !ok.contains(&f.as_str())) {
        Some((f, _)) => Err(format!("{f} does not apply here")),
        None => Ok(()),
    };
    let target = |w: Option<&String>| -> Result<Target, String> {
        let w = w.ok_or("missing <target>")?;
        let s = if w == "." { me.ok_or(". needs VEAL_SESSION, which Veal sets in each pane")?.to_string() } else { w.clone() };
        Target::try_from(s)
    };
    let msg = match words.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        [] => return Ok(Parsed::Help),
        ["pane", "read", ..] => {
            allow(&["--lines", "--source"])?;
            if words.len() > 3 {
                return Err("pane read takes one <target>".into());
            }
            let lines = flag("--lines").map(|v| v.parse::<u32>().map_err(|_| format!("--lines {v}: not a number"))).transpose()?;
            let source = match flag("--source") {
                None | Some("screen") => ReadSource::Screen,
                Some("recent") => ReadSource::Recent,
                Some(v) => return Err(format!("--source {v}: screen or recent")),
            };
            ClientMsg::PaneRead { target: target(words.get(2))?, lines, source }
        }
        ["pane", "wait-output", ..] => {
            allow(&["--timeout"])?;
            let regex = match &words[2..] {
                [_, r] => r.clone(),
                _ => return Err("pane wait-output takes <target> <regex>".into()),
            };
            ClientMsg::PaneWaitOutput { target: target(words.get(2))?, regex, timeout_ms: timeout(flag("--timeout"))? }
        }
        ["pane", "run", ..] => {
            allow(&[])?;
            if words.len() < 4 {
                return Err("pane run takes <target> <command...>".into());
            }
            ClientMsg::PaneRun { target: target(words.get(2))?, command: words[3..].join(" ") }
        }
        ["agent", ..] => return Err("vl agent is not in this version yet".into()),
        _ => return Err(format!("unknown command: {}", words.join(" "))),
    };
    Ok(Parsed::Run { msg, json })
}

fn timeout(v: Option<&str>) -> Result<u64, String> {
    v.map_or(Ok(DEFAULT_WAIT_MS), |v| v.parse().map_err(|_| format!("--timeout {v}: milliseconds")))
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

/// What a denial means, in words an agent can act on.
pub fn describe(reason: DenyReason) -> &'static str {
    match reason {
        DenyReason::Cap => "denied: Veal is at its pane limit",
        DenyReason::Depth => "denied: an agent started by another agent cannot start agents",
        DenyReason::Disabled => "denied: \"Agents may start agents\" is off in Veal's Settings",
        DenyReason::Rate => "denied: too many requests, try again in a minute",
        DenyReason::Scope => "denied: only this pane and the agents it started",
        DenyReason::NoRepo => "denied: not inside a git repository",
        DenyReason::NotFound => "not found: no such pane",
    }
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
        Ok(ReplyBody::Timeout { state: Some(s), .. }) => (String::new(), format!("timed out; last state {s:?}\n")),
        Ok(ReplyBody::Denied { reason }) => (String::new(), format!("{}\n", describe(*reason))),
        Ok(other) => (serde_json::to_string(other).expect("replies serialize") + "\n", String::new()),
        Err(e) => (String::new(), format!("vl: {e}\n")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ME: &str = "0f8fad5b-d9cb-469f-a165-70867728950e";

    fn p(s: &str) -> Result<Parsed, String> {
        let args: Vec<String> = s.split_whitespace().map(String::from).collect();
        parse(&args, Some(ME))
    }

    fn msg(s: &str) -> ClientMsg {
        match p(s) {
            Ok(Parsed::Run { msg, .. }) => msg,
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
    fn help_json_and_errors() {
        assert_eq!(p(""), Ok(Parsed::Help));
        assert_eq!(p("--help"), Ok(Parsed::Help));
        assert!(matches!(p("--json pane read a"), Ok(Parsed::Run { json: true, .. })));
        assert!(p("pane fly a").unwrap_err().contains("unknown command"));
        assert!(p("pane read a --frob").unwrap_err().contains("unknown option"));
        assert!(p("agent list").unwrap_err().contains("not in this version"));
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
    }
}
