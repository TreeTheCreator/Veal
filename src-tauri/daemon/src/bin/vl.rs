//! `vl.exe` (plan-21 section 4): a console program, so its output reaches the
//! pane it runs in. Talks to the daemon as the `agent` role with the pane's
//! token; the daemon decides what this pane may touch.

use std::io::{IsTerminal, Read, Write};
use std::path::PathBuf;
use veal_core::integration;
use veal_core::protocol::ClientMsg;
use veal_daemon::vl::{self, Parsed};

/// The guide `vl --skill` prints (plan-21 section 5).
const SKILL: &str = include_str!("../skill.md");

fn main() {
    let code = run();
    let _ = std::io::stdout().flush();
    std::process::exit(code);
}

fn run() -> i32 {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let me = std::env::var("VEAL_SESSION").ok();
    let (msg, then, json) = match vl::parse(&args, me.as_deref()) {
        Ok(Parsed::Help) => {
            print!("{}", vl::USAGE);
            return 0;
        }
        Ok(Parsed::Skill) => {
            print!("{SKILL}");
            return 0;
        }
        Ok(Parsed::Hook { event, arg }) => return hook(&event, &arg),
        Ok(Parsed::Integration { install, kind }) => return integrate(install, &kind),
        Ok(Parsed::Run { msg, then, json }) => (msg, then, json),
        Err(e) => {
            eprintln!("vl: {e}\nrun vl --help for usage");
            return 1;
        }
    };
    let (Ok(pipe), Ok(token)) = (std::env::var("VEAL_PIPE"), std::env::var("VEAL_TOKEN")) else {
        eprintln!("vl only works inside a Veal pane");
        return 1;
    };
    let msg = match with_cwd(msg) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("vl: {e}");
            return 1;
        }
    };
    let Some(rt) = runtime() else { return 1 };
    rt.block_on(request(&pipe, &token, msg, then, json))
}

fn runtime() -> Option<tokio::runtime::Runtime> {
    match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(rt) => Some(rt),
        Err(e) => {
            eprintln!("vl: {e}");
            None
        }
    }
}

/// `agent start` runs in this process's folder unless told otherwise, and a
/// relative `--cwd` means relative to it.
fn with_cwd(msg: ClientMsg) -> Result<ClientMsg, String> {
    let ClientMsg::AgentStart { name, kind, cwd, worktree, args, split, permission_mode } = msg else { return Ok(msg) };
    let here = std::env::current_dir().map_err(|e| format!("this folder: {e}"))?;
    let dir = match cwd {
        Some(c) => here.join(c),
        None => here.clone(),
    };
    // Not the `\\?\` form: shells and agents print it oddly.
    let full = |p: PathBuf| {
        std::fs::canonicalize(&p)
            .map(|c| c.to_string_lossy().trim_start_matches(r"\\?\").to_string())
            .map_err(|e| format!("{}: {e}", p.display()))
    };
    let dir = full(dir)?;
    // A program given by a relative path is found from here, not the daemon.
    let kind = if kind.contains(['\\', '/']) && !std::path::Path::new(&kind).is_absolute() { full(here.join(&kind))? } else { kind };
    Ok(ClientMsg::AgentStart { name, kind, cwd: Some(dir), worktree, args, split, permission_mode })
}

/// `vl hook <event>`, run by an agent's hook. Never fails and never prints:
/// outside Veal, or if anything goes wrong, the agent carries on.
fn hook(event: &str, arg: &str) -> i32 {
    let (Ok(pipe), Ok(token)) = (std::env::var("VEAL_PIPE"), std::env::var("VEAL_TOKEN")) else { return 0 };
    // Claude writes the hook's input to stdin; Codex passes it as an argument.
    let mut input = arg.to_string();
    if input.is_empty() && !std::io::stdin().is_terminal() {
        let _ = std::io::stdin().take(1 << 20).read_to_string(&mut input);
    }
    let Some((state, mode)) = integration::hook_message(event, &input) else { return 0 };
    let Some(rt) = runtime() else { return 0 };
    rt.block_on(async {
        let send = request_quiet(&pipe, &token, ClientMsg::Hook { state, mode });
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), send).await;
    });
    0
}

fn integrate(install: bool, kind: &str) -> i32 {
    let Some(path) = integration::config_path(kind) else {
        eprintln!("vl: no home folder to find {kind}'s settings in");
        return 1;
    };
    let result = if install {
        let vl: PathBuf = match std::env::current_exe() {
            Ok(p) => p,
            Err(e) => {
                eprintln!("vl: {e}");
                return 1;
            }
        };
        println!("Adding to {}:\n{}\n", path.display(), integration::preview(kind, &vl));
        integration::install(kind, &path, &vl)
    } else {
        integration::remove(kind, &path)
    };
    match result {
        Ok(said) => {
            println!("{said}");
            0
        }
        Err(e) => {
            eprintln!("vl: {e}");
            1
        }
    }
}

#[cfg(windows)]
async fn connect(pipe: &str, token: &str) -> std::io::Result<veal_core::client::Client> {
    use std::sync::Arc;
    use veal_core::client::{Client, NullSink};
    let build = concat!("vl-", env!("CARGO_PKG_VERSION"));
    Client::connect_as(pipe, "agent", Some(token), build, Arc::new(NullSink)).await
}

#[cfg(windows)]
async fn request_quiet(pipe: &str, token: &str, msg: ClientMsg) {
    if let Ok(client) = connect(pipe, token).await {
        let _ = client.request(msg).await;
    }
}

#[cfg(windows)]
async fn request(pipe: &str, token: &str, msg: ClientMsg, then: Option<ClientMsg>, json: bool) -> i32 {
    let client = match connect(pipe, token).await {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            eprintln!("denied: Veal did not accept this pane's token (after a Veal update, open a new pane)");
            return 3;
        }
        Err(e) => {
            eprintln!("vl: could not reach Veal's background service: {e}");
            return 1;
        }
    };
    let mut req = msg;
    let mut result = client.request(req.clone()).await;
    if let (0, Some(next)) = (vl::exit_code_for(&req, &result), then) {
        req = next;
        result = client.request(req.clone()).await;
    }
    let (out, err) = vl::render(&result, json);
    print!("{out}");
    eprint!("{err}");
    let code = vl::exit_code_for(&req, &result);
    if code == 1 && result.is_ok() && !json {
        eprintln!("the agent exited");
    }
    code
}

#[cfg(not(windows))]
async fn request_quiet(_: &str, _: &str, _: ClientMsg) {}

#[cfg(not(windows))]
async fn request(_: &str, _: &str, _: ClientMsg, _: Option<ClientMsg>, _: bool) -> i32 {
    eprintln!("vl: Windows only for now");
    1
}
