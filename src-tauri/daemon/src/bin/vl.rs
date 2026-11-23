//! `vl.exe` (plan-21 section 4): a console program, so its output reaches the
//! pane it runs in. Talks to the daemon as the `agent` role with the pane's
//! token; the daemon decides what this pane may touch.

use std::io::Write;
use veal_daemon::vl::{self, Parsed};

fn main() {
    let code = run();
    let _ = std::io::stdout().flush();
    std::process::exit(code);
}

fn run() -> i32 {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let me = std::env::var("VEAL_SESSION").ok();
    let (msg, json) = match vl::parse(&args, me.as_deref()) {
        Ok(Parsed::Help) => {
            print!("{}", vl::USAGE);
            return 0;
        }
        Ok(Parsed::Run { msg, json }) => (msg, json),
        Err(e) => {
            eprintln!("vl: {e}\nrun vl --help for usage");
            return 1;
        }
    };
    let (Ok(pipe), Ok(token)) = (std::env::var("VEAL_PIPE"), std::env::var("VEAL_TOKEN")) else {
        eprintln!("vl only works inside a Veal pane");
        return 1;
    };
    let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("vl: {e}");
            return 1;
        }
    };
    rt.block_on(request(&pipe, &token, msg, json))
}

#[cfg(windows)]
async fn request(pipe: &str, token: &str, msg: veal_core::protocol::ClientMsg, json: bool) -> i32 {
    use std::sync::Arc;
    use veal_core::client::{Client, NullSink};
    let build = concat!("vl-", env!("CARGO_PKG_VERSION"));
    let client = match Client::connect_as(pipe, "agent", Some(token), build, Arc::new(NullSink)).await {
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
    let result = client.request(msg).await;
    let (out, err) = vl::render(&result, json);
    print!("{out}");
    eprint!("{err}");
    vl::exit_code(&result)
}

#[cfg(not(windows))]
async fn request(_: &str, _: &str, _: veal_core::protocol::ClientMsg, _: bool) -> i32 {
    eprintln!("vl: Windows only for now");
    1
}
