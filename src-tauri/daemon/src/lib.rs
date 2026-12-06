//! The daemon (plan-19 section 6): a listener in front of `PtyRegistry`. Every
//! shell lives here, so closing or reloading the window, or the UI crashing,
//! does not end an agent. One task per connection reads requests, and one
//! task per connection owns the pipe's write half; the PTY threads never
//! touch the pipe.

mod orch;
#[cfg(windows)]
pub mod tray;
pub mod vl;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc;
use veal_core::orchestra::{Caller, Orchestra};
use veal_core::protocol::{self, ClientMsg, DaemonMsg, Decoder, DenyReason, Frame, ReadSource, ReplyBody, Request, Role, PROTOCOL};
use veal_core::pty::{DataReady, PtyRegistry, SpawnOptions};
use veal_core::session::ClientId;
use veal_core::{agents, proxy, vlog};

/// How long the daemon waits with no sessions and no connections.
pub const IDLE: Duration = Duration::from_secs(30);

/// What a connection's writer is asked to do, in order.
enum Out {
    Frame(Vec<u8>),
    /// A session has bytes for this connection's current client of it.
    Ready(u32),
    /// An attach or spawn finished: record it, then reply. Done by the writer,
    /// so no output for the session can reach the pipe before its reply does.
    Opened { key: String, id: u32, client: ClientId, reply: Vec<u8> },
    /// The reply to `shutdown` is on the pipe; now stop everything.
    Shutdown,
}

/// The clients one connection holds. A page can hold two attaches to one
/// session (React's double effect), and either may be the one that stays, so
/// "current" is always the newest one still attached.
#[derive(Default)]
struct Held {
    /// Each key's current client, for `resize`, `resync` and `detach`.
    by_key: HashMap<String, (u32, ClientId)>,
    /// Each session's current client, for `Ready`.
    by_id: HashMap<u32, ClientId>,
    /// Every client still attached, for cleanup when the pipe closes.
    all: HashSet<(u32, ClientId)>,
}

impl Held {
    /// Record an attach. It becomes current unless a newer one already is.
    fn add(&mut self, key: String, sid: u32, client: ClientId) {
        self.all.insert((sid, client));
        if self.by_id.get(&sid).is_none_or(|&c| c < client) {
            self.by_id.insert(sid, client);
            self.by_key.insert(key, (sid, client));
        }
    }

    /// Drop an attach. If it was current, the newest one left takes over;
    /// returns the session if that happened, so its queue gets taken.
    fn remove(&mut self, key: &str, sid: u32, client: ClientId) -> Option<u32> {
        self.all.remove(&(sid, client));
        if self.by_id.get(&sid) != Some(&client) {
            return None;
        }
        self.by_id.remove(&sid);
        self.by_key.remove(key);
        let next = self.all.iter().filter(|(s, _)| *s == sid).map(|(_, c)| *c).max()?;
        self.by_id.insert(sid, next);
        self.by_key.insert(key.to_string(), (sid, next));
        Some(sid)
    }
}

pub struct State {
    pub registry: Arc<PtyRegistry>,
    conns: Mutex<HashMap<u64, mpsc::UnboundedSender<Out>>>,
    /// Connections from a window (`hello` role `desktop`, plan-19 E1).
    desktops: Mutex<HashSet<u64>>,
    next_conn: AtomicU64,
    build: String,
    /// The protocol this daemon speaks: `PROTOCOL`, except in a test that
    /// needs a daemon of another version (plan-19 7.5).
    protocol: u32,
    /// When the daemon last had a connection or a live session.
    busy_at: Mutex<Instant>,
    /// Exits the process; a test swaps it out.
    exit: Box<dyn Fn() + Send + Sync>,
    /// Tokens and parent links (plan-21 section 1).
    pub orchestra: Orchestra,
    /// The pipe this daemon listens on, for `VEAL_PIPE` in each pane.
    pipe: OnceLock<String>,
    /// The folder holding `vl.exe`, put in front of each pane's `PATH`.
    tools: Option<PathBuf>,
    /// "Agents may start agents" (plan-21 section 6). Off: reads work, and
    /// starting, prompting, running and stopping are denied.
    agents_may_start: AtomicBool,
    /// Launch settings, rate limits, state waits and kept worktrees.
    orch: orch::Orch,
}

impl State {
    pub fn new(build: String) -> Arc<State> {
        Self::with_protocol(build, PROTOCOL)
    }

    /// A daemon that answers `hello` with another protocol number, so tests can
    /// make a version mismatch.
    pub fn with_protocol(build: String, protocol: u32) -> Arc<State> {
        Self::make(build, protocol, Box::new(|| std::process::exit(0)))
    }

    pub fn with_exit(build: String, exit: Box<dyn Fn() + Send + Sync>) -> Arc<State> {
        Self::make(build, PROTOCOL, exit)
    }

    fn make(build: String, protocol: u32, exit: Box<dyn Fn() + Send + Sync>) -> Arc<State> {
        let state = Arc::new(State {
            registry: Arc::new(PtyRegistry::default()),
            conns: Mutex::new(HashMap::new()),
            desktops: Mutex::new(HashSet::new()),
            next_conn: AtomicU64::new(1),
            build,
            protocol,
            busy_at: Mutex::new(Instant::now()),
            exit,
            orchestra: Orchestra::default(),
            pipe: OnceLock::new(),
            // Installed, `vl.exe` sits next to `veal-daemon.exe` and `veal.exe`.
            tools: std::env::current_exe().ok().and_then(|p| p.parent().map(PathBuf::from)),
            agents_may_start: AtomicBool::new(false),
            orch: orch::Orch::default(),
        });
        state.start_ticks();
        state
    }

    /// Record the pipe's name, for `VEAL_PIPE`. `run` does this; a test over
    /// an in-memory stream may too.
    pub fn set_pipe(&self, name: &str) {
        let _ = self.pipe.set(name.to_string());
    }

    /// The "Agents may start agents" setting.
    pub fn set_agents_may_start(&self, on: bool) {
        self.agents_may_start.store(on, Ordering::SeqCst);
    }

    /// The live session a request means, if the caller may act on it.
    fn target(&self, caller: &Caller, target: &protocol::Target) -> Result<String, DenyReason> {
        let key = self.orchestra.resolve(caller, target).ok_or(DenyReason::NotFound)?;
        if self.registry.id_for(&key).is_none() {
            return Err(DenyReason::NotFound);
        }
        if !self.orchestra.can_act(caller, &key) {
            return Err(DenyReason::Scope);
        }
        Ok(key)
    }

    fn broadcast(&self, msg: &DaemonMsg) {
        let frame = Frame::control(msg).encode();
        for tx in self.conns.lock().unwrap().values() {
            let _ = tx.send(Out::Frame(frame.clone()));
        }
    }

    /// Starts agent detection. A change goes to every connection.
    pub fn start_agents(self: &Arc<Self>) {
        let state = Arc::downgrade(self);
        agents::start(Arc::clone(&self.registry), move |a| {
            let Some(state) = state.upgrade() else { return };
            if let Some(key) = state.registry.key_of(a.id) {
                state.detected(&key, a.agent.clone());
                state.broadcast(&DaemonMsg::Agent { key, agent: a.agent });
            }
        });
    }

    /// End every shell, then the process. Waits a little for the shells to go,
    /// so none outlives the daemon by much.
    pub fn shutdown(&self) {
        vlog!("[daemon] shutdown");
        self.registry.kill_all();
        let deadline = Instant::now() + Duration::from_secs(2);
        while !self.registry.pids().is_empty() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        (self.exit)();
    }

    /// Windows connected now.
    pub fn desktops(&self) -> usize {
        self.desktops.lock().unwrap().len()
    }

    /// What the tray shows: nothing while a window is attached or nothing is
    /// running (plan-19 section 8).
    pub fn tray_view(&self) -> Option<TrayView> {
        if self.desktops() > 0 {
            return None;
        }
        let sessions = self.registry.live_count();
        if sessions == 0 {
            return None;
        }
        let agents = self.registry.agents().len();
        Some(TrayView { tooltip: tooltip(sessions, agents), agents })
    }

    /// Whether the daemon has had nothing to do for `idle`.
    pub fn idle_for(&self, idle: Duration) -> bool {
        let mut busy_at = self.busy_at.lock().unwrap();
        if !self.conns.lock().unwrap().is_empty() || self.registry.live_count() > 0 {
            *busy_at = Instant::now();
            return false;
        }
        busy_at.elapsed() >= idle
    }
}

/// The tray icon's state while no window is attached.
#[derive(Debug, Clone, PartialEq)]
pub struct TrayView {
    pub tooltip: String,
    pub agents: usize,
}

/// `Veal: 2 agents running`, or the shells when no agent is.
pub fn tooltip(sessions: usize, agents: usize) -> String {
    let (n, what) = if agents > 0 { (agents, "agent") } else { (sessions, "shell") };
    let s = if n == 1 { "" } else { "s" };
    format!("Veal: {n} {what}{s} running")
}

fn reply(id: u64, result: Result<ReplyBody, String>) -> Vec<u8> {
    Frame::control(&DaemonMsg::Reply { id, result }).encode()
}

/// Serve one connection until it closes or sends garbage.
pub async fn serve<S>(state: Arc<State>, stream: S)
where
    S: AsyncRead + AsyncWrite + Send + 'static,
{
    let conn = state.next_conn.fetch_add(1, Ordering::Relaxed);
    let (mut rd, wr) = tokio::io::split(stream);
    let (tx, rx) = mpsc::unbounded_channel::<Out>();
    let held = Arc::new(Mutex::new(Held::default()));
    let writer = tokio::spawn(write_loop(Arc::clone(&state), wr, rx, Arc::clone(&held)));
    vlog!("[daemon] conn {conn} open");

    let mut decoder = Decoder::default();
    let mut buf = vec![0u8; 64 * 1024];
    let mut hello = false;
    let mut matched = false;
    let mut role = Role::Viewer;
    // An agent is its token's session; anyone else that gets past `allowed`
    // to an orchestration message is the user.
    let mut caller = Caller::User;
    'read: loop {
        let n = match rd.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        decoder.push(&buf[..n]);
        loop {
            let frame = match decoder.next_frame() {
                Ok(Some(f)) => f,
                Ok(None) => break,
                Err(e) => {
                    vlog!("[daemon] conn {conn}: {e}");
                    break 'read;
                }
            };
            match frame {
                Frame::Control(json) => {
                    let req = match protocol::parse::<Request>(&json) {
                        Ok(r) => r,
                        Err(e) => {
                            vlog!("[daemon] conn {conn}: {e}");
                            break 'read;
                        }
                    };
                    if !hello {
                        let ClientMsg::Hello { protocol: theirs, build, role: said, token } = &req.msg else {
                            vlog!("[daemon] conn {conn}: first message was not hello");
                            break 'read;
                        };
                        hello = true;
                        matched = *theirs == state.protocol;
                        role = Role::of(said);
                        vlog!("[daemon] conn {conn}: hello {said} protocol {theirs} build {build}");
                        if role == Role::Agent {
                            let key = token.as_deref().and_then(|t| state.orchestra.key_for_token(t));
                            let Some(key) = key.filter(|_| matched) else {
                                vlog!("[daemon] conn {conn}: agent with no live token");
                                let denied = ReplyBody::Denied { reason: DenyReason::Scope };
                                let _ = tx.send(Out::Frame(reply(req.id, Ok(denied))));
                                break 'read;
                            };
                            caller = Caller::Agent(key);
                        }
                        let body = ReplyBody::Hello {
                            protocol: state.protocol,
                            build: state.build.clone(),
                            sessions: state.registry.live_count(),
                        };
                        let _ = tx.send(Out::Frame(reply(req.id, Ok(body))));
                        if matched {
                            state.conns.lock().unwrap().insert(conn, tx.clone());
                            if said == "desktop" {
                                state.desktops.lock().unwrap().insert(conn);
                            }
                        }
                        continue;
                    }
                    // A client of another protocol may only look, or end it all.
                    if !matched && !matches!(req.msg, ClientMsg::List | ClientMsg::Shutdown) {
                        let _ = tx.send(Out::Frame(reply(req.id, Err("protocol mismatch".into()))));
                        continue;
                    }
                    if !allowed(role, &req.msg) {
                        let _ = tx.send(Out::Frame(reply(req.id, Ok(ReplyBody::Denied { reason: DenyReason::Scope }))));
                        continue;
                    }
                    dispatch(&state, &tx, &held, &caller, req);
                }
                Frame::Input { session, bytes } => {
                    // Only a user-role client can attach, so only it can type.
                    let attached = held.lock().unwrap().by_id.contains_key(&session);
                    if attached {
                        if let Err(e) = state.registry.write(session, &bytes) {
                            vlog!("[daemon] conn {conn}: write: {e}");
                        }
                    }
                }
                Frame::Output { .. } | Frame::Snapshot { .. } => {
                    vlog!("[daemon] conn {conn}: client sent output");
                    break 'read;
                }
            }
        }
    }

    // The pipe is gone or not to be trusted: every client it held goes, and
    // every shell stays.
    state.conns.lock().unwrap().remove(&conn);
    state.desktops.lock().unwrap().remove(&conn);
    let all: Vec<_> = held.lock().unwrap().all.drain().collect();
    for (id, client) in all {
        state.registry.detach(id, client);
    }
    drop(tx);
    let _ = writer.await;
    vlog!("[daemon] conn {conn} closed");
}

/// What each role may send (plan-21 section 1). Anything that is neither the
/// window nor an agent may look, or end it all: the installer's `--stop`.
fn allowed(role: Role, msg: &ClientMsg) -> bool {
    match role {
        Role::User => true,
        Role::Agent => matches!(msg, ClientMsg::List) || msg.is_orchestration(),
        Role::Viewer => matches!(msg, ClientMsg::List | ClientMsg::Shutdown),
    }
}

fn dispatch(state: &Arc<State>, tx: &mpsc::UnboundedSender<Out>, held: &Arc<Mutex<Held>>, caller: &Caller, req: Request) {
    let id = req.id;
    let answer = |result: Result<ReplyBody, String>| {
        if id != 0 {
            let _ = tx.send(Out::Frame(reply(id, result)));
        }
    };
    let ready = |tx: &mpsc::UnboundedSender<Out>| -> DataReady {
        let tx = tx.clone();
        Arc::new(move |sid: u32| {
            let _ = tx.send(Out::Ready(sid));
        })
    };
    match req.msg {
        ClientMsg::Hello { .. } => answer(Err("hello twice".into())),
        ClientMsg::List => answer(Ok(ReplyBody::List { sessions: state.registry.list() })),
        ClientMsg::Spawn { key, cwd, cols, rows, shell, proxy_mode, proxy_port, proxy_bypass, env, .. } => {
            // Resolving the proxy can block, and so can starting a process: off
            // the read loop, so other panes keep flowing (plan-19 D1).
            let state = Arc::clone(state);
            let tx = tx.clone();
            let ready = ready(&tx);
            tokio::task::spawn_blocking(move || {
                let before = state.registry.id_for(&key);
                let weak = Arc::downgrade(&state);
                let exit_key = key.clone();
                let on_exit = move |_id: u32, code: Option<i32>| {
                    if let Some(state) = weak.upgrade() {
                        state.session_ended(&exit_key, code);
                    }
                };
                let opened = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let resolved = proxy::resolve_setting(proxy_mode.as_deref(), proxy_port.as_deref());
                    let penv = proxy::proxy_env(&resolved, proxy_bypass.as_deref());
                    let path_front = state.tools.clone();
                    // Kept for the agents this pane may start (plan-21 task 4).
                    let launch = orch::Launch { cwd: cwd.clone(), cols, rows, proxy: penv.clone(), env: env.clone() };
                    let opts = SpawnOptions { cwd, cols, rows, shell, env_overlay: env, path_front, args: None };
                    let make_env = || {
                        state.remember_launch(&key, launch);
                        penv.into_iter().chain(state.identity_with(&key, |_| {})).collect()
                    };
                    state.registry.open_with(&key, opts, make_env, ready, on_exit)
                }))
                .unwrap_or_else(|_| Err("spawn panicked".into()));
                if opened.is_err() && state.registry.id_for(&key).is_none() {
                    // A token minted for a shell that never started.
                    state.session_gone(&key);
                }
                match opened {
                    Ok(o) => {
                        if before.is_none() {
                            state.broadcast(&DaemonMsg::SessionAdded { key: key.clone() });
                        }
                        let body = ReplyBody::Opened {
                            session: o.id,
                            client: o.client,
                            exited: o.exit.is_some(),
                            code: o.exit.flatten(),
                            agent: o.agent,
                        };
                        let _ = tx.send(Out::Opened { key, id: o.id, client: o.client, reply: reply(id, Ok(body)) });
                    }
                    Err(e) => {
                        let _ = tx.send(Out::Frame(reply(id, Err(e))));
                    }
                }
            });
        }
        ClientMsg::Attach { key, cols, rows, responder, controller } => {
            match state.registry.attach_key_as(&key, cols, rows, responder, controller, ready(tx)) {
                Some(o) => {
                    let body = ReplyBody::Opened {
                        session: o.id,
                        client: o.client,
                        exited: o.exit.is_some(),
                        code: o.exit.flatten(),
                        agent: o.agent,
                    };
                    let _ = tx.send(Out::Opened { key, id: o.id, client: o.client, reply: reply(id, Ok(body)) });
                }
                None => answer(Err(format!("no session {key}"))),
            }
        }
        ClientMsg::Detach { key, client } => {
            let mut h = held.lock().unwrap();
            let sid = state.registry.id_for(&key).or_else(|| h.by_key.get(&key).map(|(s, _)| *s));
            if let Some(sid) = sid.filter(|s| h.all.contains(&(*s, client))) {
                let promoted = h.remove(&key, sid, client);
                drop(h);
                state.registry.detach(sid, client);
                if let Some(sid) = promoted {
                    let _ = tx.send(Out::Ready(sid));
                }
            }
            answer(Ok(ReplyBody::Ok));
        }
        ClientMsg::Resize { key, cols, rows } => {
            let sid = held.lock().unwrap().by_key.get(&key).map(|(sid, _)| *sid);
            let result = match sid {
                Some(sid) => state.registry.resize(sid, cols, rows).map(|()| ReplyBody::Ok),
                None => Err(format!("not attached to {key}")),
            };
            answer(result);
        }
        ClientMsg::Resync { key } => {
            if let Some((sid, client)) = held.lock().unwrap().by_key.get(&key).copied() {
                state.registry.resync(sid, client);
            }
            answer(Ok(ReplyBody::Ok));
        }
        ClientMsg::Kill { key } => {
            let existed = state.registry.id_for(&key).is_some();
            let result = state.registry.kill_key(&key).map(|()| ReplyBody::Ok);
            {
                let mut h = held.lock().unwrap();
                if let Some((sid, c)) = h.by_key.remove(&key) {
                    h.by_id.remove(&sid);
                    h.all.remove(&(sid, c));
                }
            }
            if existed {
                state.session_gone(&key);
                state.broadcast(&DaemonMsg::SessionRemoved { key });
            }
            answer(result);
        }
        ClientMsg::Forget { key } => {
            let existed = state.registry.id_for(&key).is_some();
            state.registry.forget_key(&key);
            if existed && state.registry.id_for(&key).is_none() {
                state.session_gone(&key);
                state.broadcast(&DaemonMsg::SessionRemoved { key });
            }
            answer(Ok(ReplyBody::Ok));
        }
        ClientMsg::Theme { fg, bg } => {
            state.registry.set_theme_all(fg, bg);
            answer(Ok(ReplyBody::Ok));
        }
        ClientMsg::Shutdown => {
            answer(Ok(ReplyBody::Ok));
            let _ = tx.send(Out::Shutdown);
        }
        ClientMsg::PaneRead { target, lines, source } => {
            let denied = |reason| Ok(ReplyBody::Denied { reason });
            answer(match state.target(caller, &target) {
                Err(reason) => denied(reason),
                Ok(key) => match state.registry.session_for(&key) {
                    None => denied(DenyReason::NotFound),
                    Some((_, session)) => {
                        // Default: every visible row, or 120 rows back.
                        let lines = lines.map_or(
                            match source {
                                ReadSource::Screen => MAX_READ,
                                ReadSource::Recent => 120,
                            },
                            |n| (n as usize).min(MAX_READ),
                        );
                        session
                            .text(source, lines)
                            .map(|text| ReplyBody::Text { text })
                            .ok_or_else(|| "this pane has no screen to read".to_string())
                    }
                },
            });
        }
        ClientMsg::PaneWaitOutput { target, regex, timeout_ms } => {
            let session = match state.target(caller, &target) {
                Ok(key) => state.registry.session_for(&key).map(|(_, s)| s).ok_or(DenyReason::NotFound),
                Err(reason) => Err(reason),
            };
            let session = match session {
                Ok(s) => s,
                Err(reason) => return answer(Ok(ReplyBody::Denied { reason })),
            };
            let re = match veal_core::waiters::compile(&regex) {
                Ok(re) => re,
                Err(e) => return answer(Err(format!("bad pattern: {e}"))),
            };
            let (wait, rx) = session.wait_output(re);
            let tx = tx.clone();
            let limit = Duration::from_millis(timeout_ms.min(MAX_WAIT_MS));
            tokio::spawn(async move {
                let result = match tokio::time::timeout(limit, rx).await {
                    Ok(Ok(text)) => Ok(ReplyBody::Text { text }),
                    Ok(Err(_)) => Err("the session ended".to_string()),
                    Err(_) => {
                        session.cancel_wait(wait);
                        Ok(ReplyBody::Timeout { state: None, quiet: false })
                    }
                };
                if id != 0 {
                    let _ = tx.send(Out::Frame(reply(id, result)));
                }
            });
        }
        ClientMsg::PaneRun { target, command } => {
            if !state.agents_may_start.load(Ordering::SeqCst) {
                return answer(Ok(ReplyBody::Denied { reason: DenyReason::Disabled }));
            }
            let key = match state.target(caller, &target) {
                Ok(key) => key,
                Err(reason) => return answer(Ok(ReplyBody::Denied { reason })),
            };
            if command.contains(['\r', '\n']) {
                return answer(Err("pane_run takes one line".into()));
            }
            // Typing into an agent's prompt is `agent_prompt`'s job.
            if state.registry.agent_for(&key).is_some() {
                return answer(Ok(ReplyBody::Denied { reason: DenyReason::Scope }));
            }
            let result = match state.registry.id_for(&key) {
                Some(sid) => state.registry.write(sid, format!("{command}\r").as_bytes()).map(|()| ReplyBody::Ok),
                None => Ok(ReplyBody::Denied { reason: DenyReason::NotFound }),
            };
            answer(result);
        }
        ClientMsg::AgentStart { name, kind, cwd, worktree, args, split, permission_mode } => {
            let state = Arc::clone(state);
            let caller = caller.clone();
            let done = done_for(tx, id);
            let r = orch::StartReq { name, kind, cwd, worktree, args, split, permission_mode };
            tokio::task::spawn_blocking(move || done(state.agent_start(&caller, r)));
        }
        ClientMsg::AgentPrompt { target, text, submit } => state.agent_prompt(caller, &target, text, submit, done_for(tx, id)),
        ClientMsg::AgentWait { target, until, timeout_ms } => {
            state.agent_wait(caller, &target, until, timeout_ms, done_for(tx, id))
        }
        ClientMsg::AgentList => answer(Ok(ReplyBody::AgentList { agents: state.agent_list(caller) })),
        ClientMsg::AgentStop { target, keep_worktree } => answer(state.agent_stop(caller, &target, keep_worktree)),
        ClientMsg::Settings { agents_may_start } => {
            state.set_agents_may_start(agents_may_start);
            answer(Ok(ReplyBody::Ok));
        }
        ClientMsg::Hook { state: said, mode } => answer(state.hook(caller, said, mode)),
        ClientMsg::Worktrees => {
            let state = Arc::clone(state);
            let done = done_for(tx, id);
            tokio::task::spawn_blocking(move || done(Ok(ReplyBody::Worktrees { worktrees: state.worktrees() })));
        }
        ClientMsg::WorktreeRemove { path, force } => {
            let state = Arc::clone(state);
            let caller = caller.clone();
            let done = done_for(tx, id);
            tokio::task::spawn_blocking(move || done(state.worktree_remove(&caller, &path, force)));
        }
    }
}

/// A reply sent later, by a handler that waits or blocks.
fn done_for(tx: &mpsc::UnboundedSender<Out>, id: u64) -> orch::Done {
    let tx = tx.clone();
    Box::new(move |result| {
        if id != 0 {
            let _ = tx.send(Out::Frame(reply(id, result)));
        }
    })
}

/// The most rows one `pane_read` returns: all the scrollback and a screen.
const MAX_READ: usize = veal_core::session::SCROLLBACK + 500;

/// The longest any wait may be asked to run: a day.
const MAX_WAIT_MS: u64 = 24 * 60 * 60 * 1000;

async fn write_loop<W>(state: Arc<State>, mut wr: W, mut rx: mpsc::UnboundedReceiver<Out>, held: Arc<Mutex<Held>>)
where
    W: AsyncWrite + Unpin,
{
    while let Some(out) = rx.recv().await {
        let bytes = match out {
            Out::Frame(b) => b,
            Out::Ready(sid) => {
                let Some(client) = held.lock().unwrap().by_id.get(&sid).copied() else { continue };
                match take(&state, sid, client) {
                    Some(b) => b,
                    None => continue,
                }
            }
            Out::Opened { key, id: sid, client, reply } => {
                held.lock().unwrap().add(key, sid, client);
                if wr.write_all(&reply).await.is_err() {
                    break;
                }
                // A signal that came before the record was dropped: take now.
                match take(&state, sid, client) {
                    Some(b) => b,
                    None => continue,
                }
            }
            Out::Shutdown => {
                let _ = wr.flush().await;
                let state = Arc::clone(&state);
                tokio::task::spawn_blocking(move || state.shutdown());
                continue;
            }
        };
        if wr.write_all(&bytes).await.is_err() {
            break;
        }
    }
}

/// One take as a frame, or nothing if there was nothing.
fn take(state: &State, sid: u32, client: ClientId) -> Option<Vec<u8>> {
    let taken = state.registry.take_taken(sid, client);
    if taken.bytes.is_empty() && !taken.snapshot {
        return None;
    }
    let frame = if taken.snapshot {
        Frame::Snapshot { session: sid, bytes: taken.bytes }
    } else {
        Frame::Output { session: sid, bytes: taken.bytes }
    };
    Some(frame.encode())
}

/// Accept connections on `name` until the process exits. Returns `Ok` at once
/// if another daemon already serves the name. `on_listening` runs once the
/// pipe is this daemon's, so a daemon that lost the race shows no tray.
#[cfg(windows)]
pub async fn run(state: Arc<State>, name: &str, idle: Duration, on_listening: impl FnOnce()) -> std::io::Result<()> {
    use veal_core::pipe;
    let mut server = match pipe::server(name, true) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
            vlog!("[daemon] another daemon has {name}; exiting");
            return Ok(());
        }
        Err(e) => return Err(e),
    };
    vlog!("[daemon] listening on {name}, build {}", state.build);
    state.set_pipe(name);
    state.start_agents();
    on_listening();

    let idle_state = Arc::clone(&state);
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_millis(250).min(idle));
        loop {
            tick.tick().await;
            if idle_state.idle_for(idle) {
                vlog!("[daemon] idle for {idle:?}; exiting");
                (idle_state.exit)();
            }
        }
    });

    loop {
        server.connect().await?;
        // The next instance exists before this one is handed off, so a client
        // never finds the name with no instance to open.
        let next = pipe::server(name, false)?;
        let conn = std::mem::replace(&mut server, next);
        let state = Arc::clone(&state);
        tokio::spawn(async move {
            let task = tokio::spawn(serve(state, conn));
            if let Err(e) = task.await {
                if e.is_panic() {
                    vlog!("[daemon] a connection panicked: {e}");
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::DuplexStream;

    struct Peer {
        io: DuplexStream,
        decoder: Decoder,
        next: u64,
    }

    impl Peer {
        async fn send(&mut self, msg: ClientMsg) -> u64 {
            self.next += 1;
            let frame = Frame::control(&Request { id: self.next, msg }).encode();
            self.io.write_all(&frame).await.unwrap();
            self.next
        }

        async fn frame(&mut self) -> Option<Frame> {
            let mut buf = vec![0u8; 64 * 1024];
            loop {
                if let Some(f) = self.decoder.next_frame().unwrap() {
                    return Some(f);
                }
                let n = tokio::time::timeout(Duration::from_secs(10), self.io.read(&mut buf)).await.ok()?.ok()?;
                if n == 0 {
                    return None;
                }
                self.decoder.push(&buf[..n]);
            }
        }

        async fn req(&mut self, msg: ClientMsg) -> Result<ReplyBody, String> {
            let id = self.send(msg).await;
            self.reply(id).await
        }

        /// The reply to `id`, skipping output and events.
        async fn reply(&mut self, id: u64) -> Result<ReplyBody, String> {
            loop {
                match self.frame().await.expect("pipe closed") {
                    Frame::Control(json) => {
                        if let DaemonMsg::Reply { id: got, result } = protocol::parse(&json).unwrap() {
                            if got == id {
                                return result;
                            }
                        }
                    }
                    _ => continue,
                }
            }
        }

        /// Output until `needle` shows up.
        async fn until(&mut self, needle: &str) -> (String, bool) {
            let mut seen = Vec::new();
            let mut snapshot = false;
            loop {
                match self.frame().await {
                    Some(Frame::Output { bytes, .. }) => seen.extend(bytes),
                    Some(Frame::Snapshot { bytes, .. }) => {
                        snapshot = true;
                        seen.extend(bytes)
                    }
                    Some(_) => {}
                    None => panic!("no {needle:?} in {:?}", String::from_utf8_lossy(&seen)),
                }
                if String::from_utf8_lossy(&seen).contains(needle) {
                    return (String::from_utf8_lossy(&seen).into_owned(), snapshot);
                }
            }
        }
    }

    fn connect(state: &Arc<State>) -> Peer {
        let (a, b) = tokio::io::duplex(1 << 20);
        tokio::spawn(serve(Arc::clone(state), b));
        Peer { io: a, decoder: Decoder::default(), next: 0 }
    }

    async fn hello(state: &Arc<State>, protocol: u32) -> (Peer, Result<ReplyBody, String>) {
        hello_as(state, protocol, "user").await
    }

    async fn hello_agent(state: &Arc<State>, token: Option<&str>) -> (Peer, Result<ReplyBody, String>) {
        let mut p = connect(state);
        let msg = ClientMsg::Hello {
            protocol: PROTOCOL,
            build: "t".into(),
            role: "agent".into(),
            token: token.map(String::from),
        };
        let id = p.send(msg).await;
        let r = p.reply(id).await;
        (p, r)
    }

    const DENIED_SCOPE: Result<ReplyBody, String> = Ok(ReplyBody::Denied { reason: DenyReason::Scope });

    async fn hello_as(state: &Arc<State>, protocol: u32, role: &str) -> (Peer, Result<ReplyBody, String>) {
        let mut p = connect(state);
        let id = p.send(ClientMsg::Hello { protocol, build: "t".into(), role: role.into(), token: None }).await;
        let r = p.reply(id).await;
        (p, r)
    }

    fn spawn_msg(key: &str) -> ClientMsg {
        ClientMsg::Spawn {
            key: key.into(),
            cwd: std::env::temp_dir().to_string_lossy().into_owned(),
            cols: 80,
            rows: 24,
            shell: Some(if cfg!(windows) { "cmd.exe".into() } else { "/bin/sh".into() }),
            proxy_mode: Some("off".into()),
            proxy_port: None,
            proxy_bypass: None,
            env: None,
            responder: true,
            controller: true,
        }
    }

    fn test_state() -> Arc<State> {
        State::with_exit("t".into(), Box::new(|| {}))
    }

    /// Answer ConPTY's opening cursor query as xterm would, then wait for a prompt.
    async fn ready_shell(p: &mut Peer, session: u32) {
        if cfg!(windows) {
            p.until("\x1b[6n").await;
            p.io.write_all(&Frame::Input { session, bytes: b"\x1b[1;1R".to_vec() }.encode()).await.unwrap();
        }
        p.until(">").await;
    }

    fn opened(r: Result<ReplyBody, String>) -> (u32, u32) {
        match r {
            Ok(ReplyBody::Opened { session, client, .. }) => (session, client),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn the_newest_attach_left_is_current() {
        let mut h = Held::default();
        h.add("k".into(), 1, 0);
        h.add("k".into(), 1, 1);
        assert_eq!(h.by_id.get(&1), Some(&1));
        // The newer one goes first: the older takes over.
        assert_eq!(h.remove("k", 1, 1), Some(1));
        assert_eq!(h.by_id.get(&1), Some(&0));
        assert_eq!(h.by_key.get("k"), Some(&(1, 0)));
        // A late record of an older attach does not displace a newer one.
        h.add("k".into(), 1, 2);
        h.add("k".into(), 1, 0);
        assert_eq!(h.by_id.get(&1), Some(&2));
        // A non-current one going changes nothing.
        assert_eq!(h.remove("k", 1, 0), None);
        assert_eq!(h.remove("k", 1, 2), None, "nothing left to take over");
        assert!(h.by_id.is_empty() && h.by_key.is_empty() && h.all.is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn wrong_protocol_may_only_list_or_shut_down() {
        let state = test_state();
        let (mut p, r) = hello(&state, PROTOCOL + 1).await;
        assert!(matches!(r, Ok(ReplyBody::Hello { protocol: PROTOCOL, .. })), "{r:?}");
        let id = p.send(spawn_msg("k")).await;
        assert_eq!(p.reply(id).await, Err("protocol mismatch".into()));
        let id = p.send(ClientMsg::List).await;
        assert!(matches!(p.reply(id).await, Ok(ReplyBody::List { .. })));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn first_message_must_be_hello() {
        let state = test_state();
        let mut p = connect(&state);
        p.send(ClientMsg::List).await;
        assert!(p.frame().await.is_none(), "closed");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn spawn_is_idempotent_and_capped() {
        let state = test_state();
        let (mut p, _) = hello(&state, PROTOCOL).await;
        let a = opened(p.req(spawn_msg("a")).await);
        let again = opened(p.req(spawn_msg("a")).await);
        assert_eq!(a.0, again.0, "same session");
        for k in ["b", "c", "d", "e", "f"] {
            opened(p.req(spawn_msg(k)).await);
        }
        let id = p.send(spawn_msg("g")).await;
        assert_eq!(p.reply(id).await.unwrap_err(), "already running 6 terminals");
        assert!(state.orchestra.get("g").is_none(), "no entry for a refused spawn");
        assert_eq!(state.orchestra.len(), 6);
        state.registry.kill_all();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_agent_needs_a_live_token() {
        let state = test_state();
        let (mut p, r) = hello_agent(&state, None).await;
        assert_eq!(r, DENIED_SCOPE);
        assert!(p.frame().await.is_none(), "closed");
        let (mut p, r) = hello_agent(&state, Some("00")).await;
        assert_eq!(r, DENIED_SCOPE);
        assert!(p.frame().await.is_none(), "closed");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_agent_may_list_and_orchestrate_and_nothing_else() {
        let state = test_state();
        let (mut user, _) = hello(&state, PROTOCOL).await;
        opened(user.req(spawn_msg("lead")).await);
        let token = state.orchestra.get("lead").unwrap().token.unwrap();
        assert_eq!(state.orchestra.key_for_token(&token).as_deref(), Some("lead"));

        let (mut agent, r) = hello_agent(&state, Some(&token)).await;
        assert!(matches!(r, Ok(ReplyBody::Hello { .. })), "{r:?}");
        assert!(matches!(agent.req(ClientMsg::List).await, Ok(ReplyBody::List { .. })));
        for msg in [
            spawn_msg("other"),
            ClientMsg::Attach { key: "lead".into(), cols: 80, rows: 24, responder: false, controller: false },
            ClientMsg::Kill { key: "lead".into() },
            ClientMsg::Shutdown,
        ] {
            assert_eq!(agent.req(msg).await, DENIED_SCOPE);
        }
        // Reads work with the setting off; acting does not.
        let target = protocol::Target::try_from("helper".to_string()).unwrap();
        let disabled = Ok(ReplyBody::Denied { reason: DenyReason::Disabled });
        assert_eq!(agent.req(ClientMsg::AgentList).await, Ok(ReplyBody::AgentList { agents: vec![] }));
        assert_eq!(agent.req(ClientMsg::AgentStop { target, keep_worktree: false }).await, disabled);
        assert_eq!(agent.req(ClientMsg::Settings { agents_may_start: true }).await, DENIED_SCOPE, "the user's to set");
        assert_eq!(state.registry.live_count(), 1);

        // The session ends: its token goes with it, for a new connection.
        user.req(ClientMsg::Kill { key: "lead".into() }).await.unwrap();
        assert!(state.orchestra.get("lead").is_none());
        let (_, r) = hello_agent(&state, Some(&token)).await;
        assert_eq!(r, DENIED_SCOPE);
        state.registry.kill_all();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_client_that_is_neither_may_list_or_shut_down() {
        let state = test_state();
        let (mut p, _) = hello_as(&state, PROTOCOL, "installer").await;
        assert_eq!(p.req(spawn_msg("x")).await, DENIED_SCOPE);
        assert!(matches!(p.req(ClientMsg::List).await, Ok(ReplyBody::List { .. })));
        assert_eq!(p.req(ClientMsg::AgentList).await, DENIED_SCOPE);
        assert_eq!(state.registry.live_count(), 0);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_token_dies_when_its_shell_exits() {
        let state = test_state();
        let (mut p, _) = hello(&state, PROTOCOL).await;
        let (sid, _) = opened(p.req(spawn_msg("short")).await);
        ready_shell(&mut p, sid).await;
        let token = state.orchestra.get("short").unwrap().token.unwrap();
        p.io.write_all(&Frame::Input { session: sid, bytes: b"exit\r\n".to_vec() }.encode()).await.unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while state.orchestra.key_for_token(&token).is_some() {
            assert!(Instant::now() < deadline, "token still live after exit");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(state.orchestra.get("short").is_some(), "the tombstone keeps its entry");
        p.req(ClientMsg::Forget { key: "short".into() }).await.unwrap();
        assert!(state.orchestra.get("short").is_none());
    }

    /// Each pane knows who it is and how to reach the daemon (plan-21 task 2).
    #[cfg(windows)]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_pane_gets_its_identity() {
        let state = test_state();
        state.set_pipe(r"\\.\pipe\veal-test-identity");
        let (mut p, _) = hello(&state, PROTOCOL).await;
        let (sid, _) = opened(p.req(spawn_msg("whoami")).await);
        ready_shell(&mut p, sid).await;
        let token = state.orchestra.get("whoami").unwrap().token.unwrap();
        let cmd = b"echo [%VEAL_SESSION%] [%VEAL_PIPE%] [%VEAL_TOKEN:~0,12%] [%VEAL_PANE%]\r\n";
        p.io.write_all(&Frame::Input { session: sid, bytes: cmd.to_vec() }.encode()).await.unwrap();
        let want = format!(r"[whoami] [\\.\pipe\veal-test-identity] [{}] [1]", &token[..12]);
        p.until(&want).await;
        // A second session has its own token.
        opened(p.req(spawn_msg("second")).await);
        assert_ne!(state.orchestra.get("second").unwrap().token.unwrap(), token);
        state.registry.kill_all();
    }

    const K1: &str = "11111111-1111-4111-8111-111111111111";
    const K2: &str = "22222222-2222-4222-8222-222222222222";

    fn target(s: &str) -> protocol::Target {
        protocol::Target::try_from(s.to_string()).unwrap()
    }

    fn denied(reason: DenyReason) -> Result<ReplyBody, String> {
        Ok(ReplyBody::Denied { reason })
    }

    /// A user with two shells, and an agent connection holding the first's token.
    async fn two_panes(state: &Arc<State>) -> (Peer, Peer, u32) {
        let (mut user, _) = hello(state, PROTOCOL).await;
        let (s1, _) = opened(user.req(spawn_msg(K1)).await);
        ready_shell(&mut user, s1).await;
        opened(user.req(spawn_msg(K2)).await);
        let token = state.orchestra.get(K1).unwrap().token.unwrap();
        let (agent, r) = hello_agent(state, Some(&token)).await;
        assert!(matches!(r, Ok(ReplyBody::Hello { .. })), "{r:?}");
        (user, agent, s1)
    }

    async fn type_in(p: &mut Peer, session: u32, line: &str) {
        let bytes = format!("{line}\r\n").into_bytes();
        p.io.write_all(&Frame::Input { session, bytes }.encode()).await.unwrap();
    }

    fn read(key: &str) -> ClientMsg {
        ClientMsg::PaneRead { target: target(key), lines: None, source: ReadSource::Screen }
    }

    /// plan-23: the setting gates agents prompting agents, not the user.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_user_may_prompt_with_the_setting_off() {
        let state = test_state();
        let (mut user, mut agent, _) = two_panes(&state).await;
        let msg = || ClientMsg::AgentPrompt { target: target(K2), text: "hi".into(), submit: true };
        assert_eq!(agent.req(msg()).await, denied(DenyReason::Disabled));
        // Past the gate: K2 is a plain shell, so there is nothing to prompt.
        assert!(user.req(msg()).await.unwrap_err().contains("no agent is running there"));
        state.registry.kill_all();
    }

    /// plan-24: the prompt rate limit is for agents; the user's prompts all go through.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_user_is_not_rate_limited_on_prompts() {
        let state = test_state();
        let (mut user, _agent, _) = two_panes(&state).await;
        for i in 0..orch::PROMPTS_PER_MIN + 2 {
            let msg = ClientMsg::AgentPrompt { target: target(K2), text: "hi".into(), submit: true };
            // Past the limit every time: K2 is a plain shell, so nothing to prompt.
            let err = user.req(msg).await.unwrap_err();
            assert!(err.contains("no agent is running there"), "prompt {i}: {err}");
        }
        state.registry.kill_all();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_agent_reads_its_own_pane_and_no_other() {
        let state = test_state();
        let (mut user, mut agent, s1) = two_panes(&state).await;
        // `555` is in the output only, never in the typed line.
        type_in(&mut user, s1, "set /a 500+55").await;
        user.until("555").await;
        match agent.req(read(K1)).await {
            Ok(ReplyBody::Text { text }) => assert!(text.contains("500+55") && text.contains("\n555"), "{text:?}"),
            other => panic!("{other:?}"),
        }
        assert_eq!(agent.req(read(K2)).await, denied(DenyReason::Scope));
        assert_eq!(agent.req(read("33333333-3333-4333-8333-333333333333")).await, denied(DenyReason::NotFound));
        assert_eq!(agent.req(read("helper")).await, denied(DenyReason::NotFound), "no child of that name");
        assert!(matches!(user.req(read(K2)).await, Ok(ReplyBody::Text { .. })), "the user reads any pane");
        state.registry.kill_all();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn wait_output_sees_only_new_output() {
        let state = test_state();
        let (mut user, mut agent, s1) = two_panes(&state).await;
        let wait = |ms| ClientMsg::PaneWaitOutput { target: target(K1), regex: "^666$".into(), timeout_ms: ms };
        type_in(&mut user, s1, "set /a 600+66").await;
        user.until("666").await;
        assert_eq!(agent.req(wait(300)).await, Ok(ReplyBody::Timeout { state: None, quiet: false }), "666 came before");
        let id = agent.send(wait(10_000)).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        type_in(&mut user, s1, "set /a 600+66").await;
        assert_eq!(agent.reply(id).await, Ok(ReplyBody::Text { text: "666".into() }));
        let bad = ClientMsg::PaneWaitOutput { target: target(K1), regex: "(".into(), timeout_ms: 5 };
        assert!(agent.req(bad).await.unwrap_err().starts_with("bad pattern"));
        let other = ClientMsg::PaneWaitOutput { target: target(K2), regex: "x".into(), timeout_ms: 5 };
        assert_eq!(agent.req(other).await, denied(DenyReason::Scope));
        state.registry.kill_all();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn pane_run_needs_the_setting_and_a_plain_shell() {
        let state = test_state();
        let (mut user, mut agent, s1) = two_panes(&state).await;
        let run = |key: &str, cmd: &str| ClientMsg::PaneRun { target: target(key), command: cmd.into() };
        assert_eq!(agent.req(run(K1, "set /a 300+33")).await, denied(DenyReason::Disabled), "off by default");
        state.set_agents_may_start(true);
        assert_eq!(agent.req(run(K1, "set /a 300+33")).await, Ok(ReplyBody::Ok));
        user.until("333").await;
        assert_eq!(agent.req(run(K2, "dir")).await, denied(DenyReason::Scope));
        assert!(agent.req(run(K1, "dir\r\ndel x")).await.is_err(), "one line only");
        state.registry.note_agent(s1, Some("claude".into()));
        assert_eq!(agent.req(run(K1, "dir")).await, denied(DenyReason::Scope), "an agent is prompted, not run into");
        state.registry.kill_all();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn dropped_connection_detaches_and_the_shell_stays() {
        let state = test_state();
        let (mut p, _) = hello(&state, PROTOCOL).await;
        let (sid, _) = opened(p.req(spawn_msg("keep")).await);
        ready_shell(&mut p, sid).await;
        p.io.write_all(&Frame::Input { session: sid, bytes: b"echo marker-one\r\n".to_vec() }.encode()).await.unwrap();
        p.until("marker-one\r\n").await;
        drop(p);
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(state.registry.live_count(), 1);

        let (mut q, _) = hello(&state, PROTOCOL).await;
        let id = q
            .send(ClientMsg::Attach { key: "keep".into(), cols: 80, rows: 24, responder: true, controller: true })
            .await;
        let (again, _) = opened(q.reply(id).await);
        assert_eq!(again, sid);
        let (screen, snapshot) = q.until("marker-one").await;
        assert!(snapshot, "{screen:?}");
        state.registry.kill_all();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn resync_sends_a_snapshot_next() {
        let state = test_state();
        let (mut p, _) = hello(&state, PROTOCOL).await;
        let (sid, _) = opened(p.req(spawn_msg("r")).await);
        ready_shell(&mut p, sid).await;
        p.send(ClientMsg::Resync { key: "r".into() }).await;
        loop {
            match p.frame().await.expect("frame") {
                Frame::Snapshot { bytes, .. } => {
                    assert!(bytes.starts_with(b"\x1bc"));
                    break;
                }
                _ => continue,
            }
        }
        state.registry.kill_all();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn detach_names_its_client() {
        // A page that attaches twice to one key and detaches the first must
        // keep the second.
        let state = test_state();
        let (mut p, _) = hello(&state, PROTOCOL).await;
        let (sid, first) = opened(p.req(spawn_msg("twice")).await);
        ready_shell(&mut p, sid).await;
        let id = p
            .send(ClientMsg::Attach { key: "twice".into(), cols: 80, rows: 24, responder: true, controller: true })
            .await;
        let (_, second) = opened(p.reply(id).await);
        assert_ne!(first, second);
        let id = p.send(ClientMsg::Detach { key: "twice".into(), client: first }).await;
        p.reply(id).await.unwrap();
        p.io.write_all(&Frame::Input { session: sid, bytes: b"echo still-here\r\n".to_vec() }.encode()).await.unwrap();
        p.until("still-here\r\n").await;
        state.registry.kill_all();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn shutdown_kills_everything_and_exits() {
        let exited = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = Arc::clone(&exited);
        let state = State::with_exit("t".into(), Box::new(move || flag.store(true, Ordering::SeqCst)));
        let (mut p, _) = hello(&state, PROTOCOL).await;
        opened(p.req(spawn_msg("x")).await);
        let id = p.send(ClientMsg::Shutdown).await;
        p.reply(id).await.unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !exited.load(Ordering::SeqCst) {
            assert!(Instant::now() < deadline, "did not exit");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(state.registry.pids().is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn idle_only_with_nothing_running_and_nobody_connected() {
        let state = test_state();
        assert!(!state.idle_for(Duration::from_millis(50)));
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert!(state.idle_for(Duration::from_millis(50)));
        let (_p, _) = hello(&state, PROTOCOL).await;
        assert!(!state.idle_for(Duration::ZERO), "a connection keeps it busy");
    }

    #[test]
    fn tooltip_names_agents_first() {
        assert_eq!(tooltip(3, 0), "Veal: 3 shells running");
        assert_eq!(tooltip(1, 0), "Veal: 1 shell running");
        assert_eq!(tooltip(3, 1), "Veal: 1 agent running");
        assert_eq!(tooltip(3, 2), "Veal: 2 agents running");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_tray_shows_only_with_a_shell_and_no_window() {
        let state = test_state();
        assert_eq!(state.tray_view(), None, "nothing running");
        let (mut p, _) = hello_as(&state, PROTOCOL, "desktop").await;
        let (session, _) = opened(p.req(spawn_msg("tray")).await);
        ready_shell(&mut p, session).await;
        assert_eq!(state.desktops(), 1);
        assert_eq!(state.tray_view(), None, "a window is attached");
        drop(p);
        let deadline = Instant::now() + Duration::from_secs(5);
        while state.desktops() > 0 {
            assert!(Instant::now() < deadline, "connection did not close");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let view = state.tray_view().expect("a shell is running with no window");
        assert_eq!(view, TrayView { tooltip: "Veal: 1 shell running".into(), agents: 0 });
        let id = state.registry.id_for("tray").unwrap();
        state.registry.note_agent(id, Some("claude".into()));
        assert_eq!(state.tray_view().unwrap().tooltip, "Veal: 1 agent running");
        state.registry.kill_all();
        let deadline = Instant::now() + Duration::from_secs(5);
        while state.tray_view().is_some() {
            assert!(Instant::now() < deadline, "shell did not exit");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_mismatched_desktop_is_not_attached() {
        let state = test_state();
        let (_p, _) = hello_as(&state, PROTOCOL + 1, "desktop").await;
        assert_eq!(state.desktops(), 0);
    }

    use std::path::Path;
    use veal_core::worktree;

    // Orchestration (plan-21 tasks 4 to 7 and 9), with a fake agent: a batch
    // file named like a real one, on the PATH of the lead pane, so the child
    // inherits it. It prints its arguments, then echoes each line it reads.

    #[cfg(windows)]
    struct Fake {
        dir: PathBuf,
    }

    #[cfg(windows)]
    impl Drop for Fake {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[cfg(windows)]
    fn fake(tag: &str) -> Fake {
        let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("veal-fake-{tag}-{}-{n}", std::process::id()));
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let script = "@echo off\r\necho FAKE-AGENT [%*]\r\n:loop\r\nset \"line=\"\r\nset /p \"line=fake> \"\r\nif \"%line%\"==\"quit\" exit /b 7\r\necho got [%line%]\r\ngoto loop\r\n";
        for kind in ["claude", "codex", "gemini", "kimi"] {
            std::fs::write(bin.join(format!("{kind}.cmd")), script).unwrap();
        }
        Fake { dir }
    }

    /// The lead pane: a plain shell, with the fake agents on its PATH.
    #[cfg(windows)]
    fn lead_spawn(key: &str, f: &Fake, cwd: &Path) -> ClientMsg {
        let path = format!("{};{}", f.dir.join("bin").display(), std::env::var("PATH").unwrap_or_default());
        match spawn_msg(key) {
            ClientMsg::Spawn { cols, rows, shell, proxy_mode, responder, controller, .. } => ClientMsg::Spawn {
                key: key.into(),
                cwd: cwd.to_string_lossy().into_owned(),
                cols,
                rows,
                shell,
                proxy_mode,
                proxy_port: None,
                proxy_bypass: None,
                env: Some(vec![("PATH".into(), path)]),
                responder,
                controller,
            },
            _ => unreachable!(),
        }
    }

    fn start(name: &str, kind: &str) -> ClientMsg {
        ClientMsg::AgentStart {
            name: protocol::Name::try_from(name.to_string()).unwrap(),
            kind: kind.into(),
            cwd: None,
            worktree: None,
            args: None,
            split: None,
            permission_mode: None,
        }
    }

    fn started(r: Result<ReplyBody, String>) -> (String, protocol::Level, Vec<String>, Option<String>) {
        match r {
            Ok(ReplyBody::AgentStarted { key, mode, flags, worktree }) => (key, mode, flags, worktree),
            other => panic!("{other:?}"),
        }
    }

    fn prompt(t: &str, text: &str, submit: bool) -> ClientMsg {
        ClientMsg::AgentPrompt { target: target(t), text: text.into(), submit }
    }

    /// Poll a pane's text until it holds `needle`.
    async fn screen_until(p: &mut Peer, t: &str, needle: &str) -> String {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let msg = ClientMsg::PaneRead { target: target(t), lines: Some(200), source: ReadSource::Recent };
            if let Ok(ReplyBody::Text { text }) = p.req(msg).await {
                if text.contains(needle) {
                    return text;
                }
                assert!(Instant::now() < deadline, "no {needle:?} in:\n{text}");
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    async fn until_state(state: &Arc<State>, key: &str, want: AgentStateKindT) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while state.orchestra.get(key).map(|e| e.state) != Some(want) {
            assert!(Instant::now() < deadline, "{key} never {want:?}: {:?}", state.orchestra.get(key).map(|e| e.state));
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    type AgentStateKindT = protocol::AgentStateKind;

    /// A user, a lead shell with the fake agents, and the lead's agent connection.
    #[cfg(windows)]
    async fn lead(state: &Arc<State>, f: &Fake, cwd: &Path) -> (Peer, Peer) {
        state.set_worktree_base(f.dir.join("worktrees"));
        let (mut user, _) = hello(state, PROTOCOL).await;
        let (s1, _) = opened(user.req(lead_spawn(K1, f, cwd)).await);
        ready_shell(&mut user, s1).await;
        let token = state.orchestra.get(K1).unwrap().token.unwrap();
        let (agent, r) = hello_agent(state, Some(&token)).await;
        assert!(matches!(r, Ok(ReplyBody::Hello { .. })), "{r:?}");
        (user, agent)
    }

    #[cfg(windows)]
    async fn as_agent(state: &Arc<State>, key: &str) -> Peer {
        let token = state.orchestra.get(key).unwrap().token.unwrap();
        let (p, r) = hello_agent(state, Some(&token)).await;
        assert!(matches!(r, Ok(ReplyBody::Hello { .. })), "{r:?}");
        p
    }

    #[cfg(windows)]
    #[tokio::test(flavor = "multi_thread")]
    async fn an_agent_starts_prompts_and_stops_a_child() {
        let state = test_state();
        let f = fake("start");
        let (mut user, mut agent) = lead(&state, &f, &f.dir).await;
        assert_eq!(agent.req(start("helper", "claude")).await, denied(DenyReason::Disabled), "off by default");
        state.set_agents_may_start(true);
        assert!(agent.req(start("helper", "nope")).await.unwrap_err().contains("not on PATH"));
        assert!(agent.req(start("helper", "a&b")).await.unwrap_err().contains("program name"));

        let (key, mode, flags, worktree) = started(agent.req(start("helper", "claude")).await);
        assert!(protocol::is_uuid(&key));
        assert_eq!((mode, flags, worktree), (protocol::Level::Default, vec![], None), "a plain shell passes on default");
        let e = state.orchestra.get(&key).unwrap();
        assert_eq!((e.parent.as_deref(), e.depth, e.kind.as_deref()), (Some(K1), 1, Some("claude")));
        // The window hears of it: the row first, then the session.
        let mut saw_row = false;
        loop {
            let json = match user.frame().await {
                Some(Frame::Control(json)) => json,
                Some(_) => continue,
                None => panic!("no session_added"),
            };
            match protocol::parse::<DaemonMsg>(&json).unwrap() {
                DaemonMsg::AgentState { info, .. } if info.key == key => {
                    assert_eq!(info.parent.as_deref(), Some(K1));
                    saw_row = true;
                }
                DaemonMsg::SessionAdded { key: k } if k == key => break,
                _ => {}
            }
        }
        assert!(saw_row, "agent_state before session_added");

        screen_until(&mut agent, "helper", "fake>").await;
        assert!(agent.req(start("helper", "codex")).await.unwrap_err().contains("taken"), "names are unique per parent");

        // Typed, then submitted by a CR of its own.
        assert_eq!(agent.req(prompt("helper", "hello there", true)).await, Ok(ReplyBody::Ok));
        screen_until(&mut agent, "helper", "got [hello there]").await;
        assert_eq!(state.orchestra.get(&key).unwrap().state, protocol::AgentStateKind::Working, "assumed until the screen says");
        // Not submitted: no echo until a later CR.
        assert_eq!(agent.req(prompt("helper", "draft", false)).await, Ok(ReplyBody::Ok));
        tokio::time::sleep(Duration::from_millis(300)).await;
        let text = screen_until(&mut agent, "helper", "draft").await;
        assert!(!text.contains("got [draft]"), "{text}");

        // The list: the lead sees its child, the user sees every agent.
        match agent.req(ClientMsg::AgentList).await {
            Ok(ReplyBody::AgentList { agents }) => {
                assert_eq!(agents.len(), 1);
                assert_eq!(agents[0].name.as_ref().map(|n| n.as_str()), Some("helper"));
            }
            other => panic!("{other:?}"),
        }
        assert!(matches!(user.req(ClientMsg::AgentList).await, Ok(ReplyBody::AgentList { agents }) if agents.len() == 1));

        // A child may not start agents, nor touch its parent.
        let mut child = as_agent(&state, &key).await;
        assert_eq!(child.req(start("grandchild", "claude")).await, denied(DenyReason::Depth));
        assert_eq!(child.req(prompt(K1, "x", true)).await, denied(DenyReason::Scope));
        assert_eq!(child.req(ClientMsg::AgentStop { target: target(K1), keep_worktree: false }).await, denied(DenyReason::Scope));
        assert_eq!(agent.req(prompt(K1, "x", true)).await, denied(DenyReason::Scope), "nor an agent itself");

        assert_eq!(agent.req(ClientMsg::AgentStop { target: target("helper"), keep_worktree: false }).await, Ok(ReplyBody::Ok));
        assert!(state.registry.id_for(&key).is_none());
        assert!(state.orchestra.get(&key).is_none());
        assert_eq!(agent.req(ClientMsg::AgentStop { target: target("helper"), keep_worktree: false }).await, denied(DenyReason::NotFound));
        state.registry.kill_all();
    }

    #[cfg(windows)]
    #[tokio::test(flavor = "multi_thread")]
    async fn orphans_answer_only_to_the_user() {
        let state = test_state();
        let f = fake("orphan");
        let (mut user, mut agent) = lead(&state, &f, &f.dir).await;
        state.set_agents_may_start(true);
        let (a, ..) = started(agent.req(start("one", "claude")).await);
        let (b, ..) = started(agent.req(start("two", "codex")).await);
        let mut two = as_agent(&state, &b).await;
        assert_eq!(two.req(prompt(&a, "x", true)).await, denied(DenyReason::Scope), "not a sibling's");
        user.req(ClientMsg::Kill { key: K1.into() }).await.unwrap();
        let e = state.orchestra.get(&a).unwrap();
        assert_eq!((e.parent, e.parent_ended.as_deref()), (None, Some(K1)));
        assert_eq!(two.req(prompt(&a, "x", true)).await, denied(DenyReason::Scope));
        screen_until(&mut user, &a, "fake>").await;
        assert_eq!(user.req(prompt(&a, "from the user", true)).await, Ok(ReplyBody::Ok));
        screen_until(&mut user, &a, "got [from the user]").await;
        state.registry.kill_all();
    }

    #[cfg(windows)]
    #[tokio::test(flavor = "multi_thread")]
    async fn the_cap_and_the_rate_are_denials() {
        let state = test_state();
        let f = fake("cap");
        let (mut user, mut agent) = lead(&state, &f, &f.dir).await;
        state.set_agents_may_start(true);
        for k in ["c2", "c3", "c4", "c5"] {
            opened(user.req(spawn_msg(k)).await);
        }
        started(agent.req(start("last", "claude")).await);
        assert_eq!(agent.req(start("over", "claude")).await, denied(DenyReason::Cap));
        state.registry.kill_all();
        // Starts count against the rate even when they fail later.
        let state = test_state();
        let (_user, mut agent) = lead(&state, &f, &f.dir).await;
        state.set_agents_may_start(true);
        for i in 0..orch::STARTS_PER_MIN {
            let msg = ClientMsg::AgentStart {
                name: protocol::Name::try_from(format!("r{i}")).unwrap(),
                kind: "claude".into(),
                cwd: Some(r"Z:\no\such\folder".into()),
                worktree: None,
                args: None,
                split: None,
                permission_mode: None,
            };
            let r = agent.req(msg).await;
            assert!(r.is_err(), "{r:?}");
        }
        assert_eq!(agent.req(start("r9", "claude")).await, denied(DenyReason::Rate));
        state.registry.kill_all();
    }

    #[cfg(windows)]
    #[tokio::test(flavor = "multi_thread")]
    async fn the_level_passes_on_and_only_tightens() {
        let state = test_state();
        let f = fake("level");
        let (_user, mut agent) = lead(&state, &f, &f.dir).await;
        state.set_agents_may_start(true);
        // A plain shell may ask for any level; the flags reach the agent.
        let msg = |name: &str, kind: &str, level: Option<protocol::Level>| match start(name, kind) {
            ClientMsg::AgentStart { name, kind, .. } => ClientMsg::AgentStart {
                name,
                kind,
                cwd: None,
                worktree: None,
                args: Some(vec!["--extra".into()]),
                split: Some(protocol::Split::Down),
                permission_mode: level,
            },
            _ => unreachable!(),
        };
        let (_, mode, flags, _) = started(agent.req(msg("free", "claude", Some(protocol::Level::Bypass))).await);
        assert_eq!((mode, flags.clone()), (protocol::Level::Bypass, vec!["--dangerously-skip-permissions".to_string()]));
        screen_until(&mut agent, "free", "FAKE-AGENT [--dangerously-skip-permissions --extra]").await;
        // A hook says the lead runs at default: plan, the strictest, is still allowed.
        assert_eq!(agent.req(ClientMsg::Hook { state: None, mode: Some(protocol::Level::Default) }).await, Ok(ReplyBody::Ok));
        let (_, mode, flags, _) = started(agent.req(msg("reader", "claude", Some(protocol::Level::Plan))).await);
        assert_eq!((mode, flags), (protocol::Level::Plan, vec!["--permission-mode".to_string(), "plan".into()]));
        // A kind with no read-only flag is refused plan, not started able to edit.
        let err = agent.req(msg("nope", "gemini", Some(protocol::Level::Plan))).await.unwrap_err();
        assert!(err.contains("--permission-mode default"), "{err}");
        // A hook says the lead is in plan mode now: a looser child is refused.
        assert_eq!(agent.req(ClientMsg::Hook { state: None, mode: Some(protocol::Level::Plan) }).await, Ok(ReplyBody::Ok));
        assert_eq!(agent.req(msg("loose", "claude", Some(protocol::Level::AcceptEdits))).await, denied(DenyReason::Scope));
        let (_, mode, flags, _) = started(agent.req(msg("same", "claude", None)).await);
        assert_eq!((mode, flags), (protocol::Level::Plan, vec!["--permission-mode".to_string(), "plan".into()]));
        assert_eq!(agent.req(msg("asks", "claude", Some(protocol::Level::Default))).await, denied(DenyReason::Scope), "default is looser than plan");
        // Arguments cmd would read as syntax are refused.
        let bad = ClientMsg::AgentStart {
            name: protocol::Name::try_from("bad".to_string()).unwrap(),
            kind: "claude".into(),
            cwd: None,
            worktree: None,
            args: Some(vec!["a&calc".into()]),
            split: None,
            permission_mode: None,
        };
        assert!(agent.req(bad).await.unwrap_err().contains("cmd syntax"));
        state.registry.kill_all();
    }

    #[cfg(windows)]
    #[tokio::test(flavor = "multi_thread")]
    async fn any_cli_can_be_started_and_waited_on() {
        use protocol::AgentStateKind::{Idle, Unknown};
        let state = test_state();
        let f = fake("custom");
        let (_user, mut agent) = lead(&state, &f, &f.dir).await;
        state.set_agents_may_start(true);
        let (key, mode, flags, _) = started(agent.req(start("helper", "kimi")).await);
        assert_eq!((mode, flags), (protocol::Level::Default, vec![]), "no flags for a kind Veal doesn't know");
        assert_eq!(state.orchestra.get(&key).unwrap().kind.as_deref(), Some("kimi"));
        assert_eq!(state.registry.agent_for(&key).as_deref(), Some("kimi"), "labelled though detection can't see it");
        screen_until(&mut agent, "helper", "fake>").await;

        assert_eq!(agent.req(prompt("helper", "hi", true)).await, Ok(ReplyBody::Ok));
        let wait = ClientMsg::AgentWait { target: target("helper"), until: vec![Idle], timeout_ms: 20_000 };
        let t = std::time::Instant::now();
        assert_eq!(agent.req(wait).await, Ok(ReplyBody::AgentState { state: Unknown, quiet: true }));
        assert!(t.elapsed() >= Duration::from_secs(4), "settles on quiet, not at once: {:?}", t.elapsed());
        screen_until(&mut agent, "helper", "got [hi]").await;

        assert_eq!(agent.req(prompt("helper", "quit", true)).await, Ok(ReplyBody::Ok));
        for _ in 0..100 {
            if state.registry.agent_for(&key).is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(state.registry.agent_for(&key), None, "label cleared when it exits");
    }

    #[cfg(windows)]
    #[tokio::test(flavor = "multi_thread")]
    async fn waits_hooks_and_exit() {
        let state = test_state();
        let f = fake("wait");
        let (_user, mut agent) = lead(&state, &f, &f.dir).await;
        state.set_agents_may_start(true);
        let (key, ..) = started(agent.req(start("helper", "claude")).await);
        screen_until(&mut agent, "helper", "fake>").await;
        let wait = |until: Vec<protocol::AgentStateKind>, ms| ClientMsg::AgentWait { target: target("helper"), until, timeout_ms: ms };
        use protocol::AgentStateKind::*;
        // The fake's screen matches no claude rule: still starting.
        assert_eq!(agent.req(wait(vec![Idle], 300)).await, Ok(ReplyBody::Timeout { state: Some(Starting), quiet: false }));
        // A hook in the child's own pane settles it.
        let id = agent.send(wait(vec![Idle, Blocked], 10_000)).await;
        let mut child = as_agent(&state, &key).await;
        assert_eq!(child.req(ClientMsg::Hook { state: Some(Blocked), mode: None }).await, Ok(ReplyBody::Ok));
        assert_eq!(agent.reply(id).await, Ok(ReplyBody::AgentState { state: Blocked, quiet: false }));
        assert_eq!(agent.req(wait(vec![Blocked], 10)).await, Ok(ReplyBody::AgentState { state: Blocked, quiet: false }), "met now");
        assert!(child.req(ClientMsg::Hook { state: Some(Exited), mode: None }).await.is_err(), "a hook cannot say exited");
        // A prompt clears the hook's word: the agent is working on something new.
        assert_eq!(agent.req(prompt("helper", "go", true)).await, Ok(ReplyBody::Ok));
        until_state(&state, &key, Working).await;
        assert!(state.orchestra.get(&key).unwrap().hook.is_none());
        // The agent exits: a wait for idle ends there.
        let id = agent.send(wait(vec![Idle], 10_000)).await;
        assert_eq!(agent.req(prompt("helper", "quit", true)).await, Ok(ReplyBody::Ok));
        assert_eq!(agent.reply(id).await, Ok(ReplyBody::AgentState { state: Exited, quiet: false }));
        assert_eq!(agent.req(wait(vec![Idle], 10)).await, Ok(ReplyBody::AgentState { state: Exited, quiet: false }));
        // The user role has no pane to hook.
        let (mut user2, _) = hello(&state, PROTOCOL).await;
        assert_eq!(user2.req(ClientMsg::Hook { state: Some(Idle), mode: None }).await, denied(DenyReason::Scope));
        state.registry.kill_all();
    }

    /// Plan-22: an agent detection finds in a pane the user opened gets a
    /// state from its kind's screen rules, and reads `exited` when it goes.
    #[cfg(windows)]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_detected_agent_gets_a_state() {
        use protocol::AgentStateKind::*;
        let state = test_state();
        let (mut user, _) = hello(&state, PROTOCOL).await;
        let (sid, _) = opened(user.req(spawn_msg(K1)).await);
        ready_shell(&mut user, sid).await;
        assert!(state.agent_list(&Caller::User).is_empty(), "a plain shell has no row");

        state.detected(K1, Some("claude".into()));
        let rows = state.agent_list(&Caller::User);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].kind.as_deref(), Some("claude"));
        assert!(rows[0].name.is_none());
        let typed = |text: &str| Frame::Input { session: sid, bytes: format!("echo {text}\r").into_bytes() }.encode();
        user.io.write_all(&typed("esc to interrupt")).await.unwrap();
        until_state(&state, K1, Working).await;
        user.io.write_all(&typed("Do you want to")).await.unwrap();
        until_state(&state, K1, Blocked).await;

        // Gone: the window hears `exited`, then the entry is ready for the next one.
        state.detected(K1, None);
        let mut saw_exit = false;
        while let Some(f) = user.frame().await {
            if let Frame::Control(json) = f {
                if let Ok(DaemonMsg::AgentState { info, .. }) = protocol::parse::<DaemonMsg>(&json) {
                    if info.key == K1 && info.state == Exited {
                        saw_exit = true;
                        break;
                    }
                }
            }
        }
        assert!(saw_exit, "exit announced");
        let e = state.orchestra.get(K1).unwrap();
        assert_eq!((e.detected, e.state, e.hook), (None, Starting, None));
        assert!(state.agent_list(&Caller::User).is_empty());

        // An orchestrated session ignores detection.
        state.orchestra.update(K1, |e| e.kind = Some("codex".into()));
        state.detected(K1, Some("claude".into()));
        assert_eq!(state.orchestra.get(K1).unwrap().detected, None);
        state.registry.kill_all();
    }

    #[cfg(windows)]
    fn git_repo(dir: &Path) -> PathBuf {
        let repo = dir.join("proj");
        std::fs::create_dir_all(&repo).unwrap();
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git").arg("-C").arg(&repo).args(args).output().unwrap();
            assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        };
        git(&["init", "-q", "-b", "main"]);
        git(&["config", "user.email", "t@example.invalid"]);
        git(&["config", "user.name", "t"]);
        git(&["config", "commit.gpgsign", "false"]);
        std::fs::write(repo.join("a.txt"), "a\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "one"]);
        repo
    }

    #[cfg(windows)]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_child_s_worktree_is_made_and_tidied() {
        let state = test_state();
        let f = fake("wt");
        let repo = git_repo(&f.dir);
        let (mut user, mut agent) = lead(&state, &f, &repo).await;
        state.set_agents_may_start(true);
        let with_wt = |name: &str, branch: &str, cwd: &Path| ClientMsg::AgentStart {
            name: protocol::Name::try_from(name.to_string()).unwrap(),
            kind: "claude".into(),
            cwd: Some(cwd.to_string_lossy().into_owned()),
            worktree: Some(branch.into()),
            args: None,
            split: None,
            permission_mode: None,
        };
        let outside = f.dir.join("bin");
        assert_eq!(agent.req(with_wt("x", "b", &outside)).await, denied(DenyReason::NoRepo));

        // Clean when stopped: gone, branch and all.
        let (_, _, _, wt) = started(agent.req(with_wt("clean", "try-clean", &repo)).await);
        let wt = PathBuf::from(wt.unwrap());
        assert!(wt.starts_with(f.dir.join("worktrees")) && wt.join("a.txt").is_file());
        screen_until(&mut agent, "clean", "fake>").await;
        agent.req(ClientMsg::AgentStop { target: target("clean"), keep_worktree: false }).await.unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while wt.exists() {
            assert!(Instant::now() < deadline, "worktree still there");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }

        // Dirty when stopped: kept, listed, and removed only with force.
        let (_, _, _, wt) = started(agent.req(with_wt("dirty", "try-dirty", &repo)).await);
        let wt = PathBuf::from(wt.unwrap());
        std::fs::write(wt.join("new.txt"), "x\n").unwrap();
        match user.req(ClientMsg::Worktrees).await {
            Ok(ReplyBody::Worktrees { worktrees }) => {
                assert_eq!(worktrees.len(), 1);
                assert!(worktrees[0].key.is_some(), "in use");
                assert_eq!(worktrees[0].dirty, vec!["new.txt".to_string()]);
            }
            other => panic!("{other:?}"),
        }
        let path = wt.to_string_lossy().into_owned();
        assert!(user.req(ClientMsg::WorktreeRemove { path: path.clone(), force: true }).await.unwrap_err().contains("using it"));
        screen_until(&mut agent, "dirty", "fake>").await;
        agent.req(ClientMsg::AgentStop { target: target("dirty"), keep_worktree: false }).await.unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Ok(ReplyBody::Worktrees { worktrees }) = user.req(ClientMsg::Worktrees).await {
                if worktrees.first().is_some_and(|w| w.key.is_none()) {
                    assert_eq!(worktrees[0].agent, "dirty");
                    break;
                }
            }
            assert!(Instant::now() < deadline, "never kept");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(wt.join("new.txt").is_file(), "nothing lost");
        let kept = worktree::load_kept(&f.dir.join("worktrees"));
        assert_eq!(kept.len(), 1, "survives a restart");
        assert!(user.req(ClientMsg::WorktreeRemove { path: path.clone(), force: false }).await.unwrap_err().contains("--force"));
        assert_eq!(agent.req(ClientMsg::WorktreeRemove { path: path.clone(), force: true }).await, Ok(ReplyBody::Ok));
        assert!(!wt.exists());
        assert!(matches!(user.req(ClientMsg::Worktrees).await, Ok(ReplyBody::Worktrees { worktrees }) if worktrees.is_empty()));
        state.registry.kill_all();
    }
}
