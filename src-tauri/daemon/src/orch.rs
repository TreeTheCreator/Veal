//! The orchestration handlers (plan-21 tasks 4 to 7 and 9): starting,
//! prompting, waiting on and stopping agents, their state, hooks and
//! worktrees. A child module of the daemon, so it reads `State` directly.

use super::*;
use std::path::Path;
use tokio::sync::oneshot;
use veal_core::agents::{perms, screens, state as agent_state};
use veal_core::orchestra::{self, Entry, RateLimiter, Worktree};
use veal_core::protocol::{AgentInfo, AgentStateKind, Level, Name, Split, Target, WorktreeInfo};
use veal_core::pty::MAX_SESSIONS;
use veal_core::worktree::{self, AddError, Cleanup, Kept};

/// Plan-21 section 6: per caller, per minute.
pub(crate) const STARTS_PER_MIN: usize = 6;
pub(crate) const PROMPTS_PER_MIN: usize = 10;
const MINUTE: Duration = Duration::from_secs(60);

/// How often orchestrated agents' screens are classified: 4 a second.
pub(crate) const TICK: Duration = Duration::from_millis(250);

/// After a submit the screen still shows the old prompt. Its `idle` is not
/// believed until the child has printed something and this much has passed,
/// or until `PROMPT_STALE` passes with nothing printed at all.
const PROMPT_GRACE: Duration = Duration::from_millis(500);
const PROMPT_STALE: Duration = Duration::from_secs(10);

/// What a session was started with, so a child it starts gets the same
/// proxy, environment and size (plan-21 task 4).
#[derive(Clone)]
pub(crate) struct Launch {
    pub cwd: String,
    pub cols: u16,
    pub rows: u16,
    pub proxy: Vec<(String, String)>,
    pub env: Option<Vec<(String, String)>>,
}

impl Launch {
    /// For an agent the user role started: no pane to inherit from.
    fn plain() -> Launch {
        let home = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")).unwrap_or_else(|_| ".".into());
        Launch { cwd: home, cols: 100, rows: 30, proxy: Vec::new(), env: None }
    }
}

struct StateWait {
    id: u64,
    key: String,
    until: Vec<AgentStateKind>,
    tx: oneshot::Sender<(AgentStateKind, bool)>,
}

/// The orchestration side of `State`.
pub(crate) struct Orch {
    launch: Mutex<HashMap<String, Launch>>,
    limits: RateLimiter,
    waits: Mutex<Vec<StateWait>>,
    next_wait: AtomicU64,
    /// Where worktrees go; a test points it at a temp folder.
    base: Mutex<PathBuf>,
    /// Worktrees kept after their agent finished, read from disk on first use.
    kept: Mutex<Option<Vec<Kept>>>,
}

impl Default for Orch {
    fn default() -> Orch {
        Orch {
            launch: Mutex::default(),
            limits: RateLimiter::default(),
            waits: Mutex::default(),
            next_wait: AtomicU64::new(1),
            base: Mutex::new(worktree::base()),
            kept: Mutex::new(None),
        }
    }
}

/// Where a reply goes once a handler that waits has its answer.
pub(crate) type Done = Box<dyn FnOnce(Result<ReplyBody, String>) + Send>;

fn deny(reason: DenyReason) -> Result<ReplyBody, String> {
    Ok(ReplyBody::Denied { reason })
}

fn caller_id(caller: &Caller) -> String {
    match caller {
        Caller::User => "user".into(),
        Caller::Agent(k) => k.clone(),
    }
}

/// Characters that would let an argument escape its place: an npm agent is a
/// `.cmd` shim, so its command line goes through cmd's parser.
fn bad_arg(a: &str) -> bool {
    a.contains(['"', '%', '^', '&', '|', '<', '>', '!', '\r', '\n'])
}

fn same_path(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| p.to_string_lossy().replace('/', "\\").trim_end_matches('\\').to_lowercase();
    norm(a) == norm(b)
}

/// What `agent_start` asks for.
pub(crate) struct StartReq {
    pub name: Name,
    pub kind: String,
    pub cwd: Option<String>,
    pub worktree: Option<String>,
    pub args: Option<Vec<String>>,
    pub split: Option<Split>,
    pub permission_mode: Option<Level>,
}

impl State {
    /// Start the thread that classifies agents' screens. It ends with the
    /// daemon's state.
    pub(crate) fn start_ticks(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        let _ = std::thread::Builder::new().name("veal-agent-state".into()).spawn(move || loop {
            std::thread::sleep(TICK);
            match weak.upgrade() {
                Some(state) => state.tick(),
                None => break,
            }
        });
    }

    /// Point worktrees, and the kept list, at another folder.
    pub fn set_worktree_base(&self, base: PathBuf) {
        *self.orch.base.lock().unwrap() = base;
        *self.orch.kept.lock().unwrap() = None;
    }

    fn base(&self) -> PathBuf {
        self.orch.base.lock().unwrap().clone()
    }

    fn may_start(&self) -> bool {
        self.agents_may_start.load(Ordering::SeqCst)
    }

    fn with_kept<R>(&self, f: impl FnOnce(&mut Vec<Kept>) -> R) -> R {
        let base = self.base();
        let mut kept = self.orch.kept.lock().unwrap();
        f(kept.get_or_insert_with(|| worktree::load_kept(&base)))
    }

    fn save_kept(&self) {
        let base = self.base();
        if let Err(e) = self.with_kept(|list| worktree::save_kept(&base, list)) {
            vlog!("[daemon] saving kept worktrees: {e}");
        }
    }

    pub(crate) fn remember_launch(&self, key: &str, launch: Launch) {
        self.orch.launch.lock().unwrap().insert(key.to_string(), launch);
    }

    /// What a new session called `key` is told about itself: who it is, its
    /// token, and where to reach the daemon (plan-21 section 1). `setup`
    /// fills in the entry before the token exists.
    pub(crate) fn identity_with(&self, key: &str, setup: impl FnOnce(&mut Entry)) -> Vec<(String, String)> {
        let token = self.orchestra.fresh_with(key, setup);
        let mut env = vec![("VEAL_SESSION".to_string(), key.to_string()), ("VEAL_TOKEN".to_string(), token)];
        if let Some(pipe) = self.pipe.get() {
            env.push(("VEAL_PIPE".to_string(), pipe.clone()));
        }
        env
    }

    /// Tell every window about an agent's row: orchestrated or detected.
    pub(crate) fn announce(&self, key: &str, split: Option<Split>) {
        if let Some(e) = self.orchestra.get(key).filter(|e| e.agent_kind().is_some()) {
            self.broadcast(&DaemonMsg::AgentState { info: e.info(key), split });
        }
    }

    /// The process in session `key` exited. Its pane stays, with the exit
    /// footer; its children are orphans from now on.
    pub(crate) fn session_ended(&self, key: &str, code: Option<i32>) {
        if self.orchestra.get(key).and_then(|e| e.kind).is_some_and(|k| !agents::AGENTS.contains(&k.as_str())) {
            self.label_custom(key, None);
        }
        let orphans = self.orchestra.ended(key);
        self.broadcast(&DaemonMsg::Exit { key: key.to_string(), code });
        self.announce(key, None);
        self.wake(key);
        for o in orphans {
            self.announce(&o, None);
        }
    }

    /// A session left for good (killed, or its pane closed): its entry goes,
    /// its children are orphans, and its worktree is tidied.
    pub(crate) fn session_gone(self: &Arc<Self>, key: &str) {
        let entry = self.orchestra.get(key);
        let orphans = self.orchestra.remove(key);
        self.orch.launch.lock().unwrap().remove(key);
        self.wake(key);
        for o in orphans {
            self.announce(&o, None);
        }
        if let Some((w, agent)) = entry.and_then(|e| Some((e.worktree?, e.name.map_or_else(|| key.to_string(), String::from)))) {
            let state = Arc::clone(self);
            std::thread::spawn(move || state.tidy(w, agent));
        }
    }

    /// Plan-21 section 9: remove what can go without losing anything; list
    /// the rest.
    fn tidy(&self, w: Worktree, agent: String) {
        let kept = if w.keep {
            true
        } else {
            match worktree::cleanup(&w) {
                Ok(Cleanup::Kept) => true,
                Ok(Cleanup::Removed | Cleanup::KeptBranch) => false,
                Err(e) => {
                    vlog!("[daemon] tidying {}: {e}", w.path.display());
                    w.path.exists()
                }
            }
        };
        if kept {
            let row = Kept { path: w.path, repo: w.repo, branch: w.branch, start: w.start, agent };
            self.with_kept(|list| {
                list.retain(|k| !same_path(&k.path, &row.path));
                list.push(row);
            });
            self.save_kept();
        }
    }

    /// Set the detected agent of a session whose kind detection can't see.
    fn label_custom(&self, key: &str, kind: Option<String>) {
        if let Some(id) = self.registry.id_for(key) {
            self.registry.note_agent(id, kind.clone());
        }
        self.broadcast(&DaemonMsg::Agent { key: key.to_string(), agent: kind });
    }

    /// Process detection saw an agent come or go in session `key` (plan-22).
    /// One the user typed gets a state like an orchestrated agent: it starts
    /// at `starting`, and when it goes it reads `exited` once and the entry
    /// is reset for the next agent in that shell. An orchestrated session
    /// already follows its own program, so detection changes nothing there.
    pub(crate) fn detected(&self, key: &str, agent: Option<String>) {
        let Some(e) = self.orchestra.get(key) else { return };
        if e.kind.is_some() || e.detected == agent {
            return;
        }
        let fresh = |x: &mut Entry| {
            x.hook = None;
            x.quiet = false;
            x.classified_at = 0;
            x.prompted = None;
        };
        match agent {
            Some(kind) => {
                self.orchestra.update(key, |x| {
                    fresh(x);
                    x.detected = Some(kind);
                    x.state = AgentStateKind::Starting;
                });
                self.announce(key, None);
            }
            None => {
                self.set_state(key, AgentStateKind::Exited, false);
                self.orchestra.update(key, |x| {
                    fresh(x);
                    x.detected = None;
                    x.state = AgentStateKind::Starting;
                });
            }
        }
    }

    fn set_state(&self, key: &str, state: AgentStateKind, quiet: bool) {
        let mut changed = false;
        self.orchestra.update(key, |e| {
            if (e.state, e.quiet) != (state, quiet) {
                e.state = state;
                e.quiet = quiet;
                changed = true;
            }
        });
        if changed {
            self.announce(key, None);
            self.wake(key);
        }
    }

    /// Answer each wait on `key` its state now meets. A session that is gone
    /// or exited answers every wait.
    fn wake(&self, key: &str) {
        let e = self.orchestra.get(key);
        let now = e.as_ref().map_or((AgentStateKind::Exited, false), |e| (e.state, e.quiet));
        let mut waits = self.orch.waits.lock().unwrap();
        let mut i = 0;
        while i < waits.len() {
            let w = &waits[i];
            if w.key == key && e.as_ref().is_none_or(|e| settled(e, &w.until)) {
                let _ = waits.swap_remove(i).tx.send(now);
            } else {
                i += 1;
            }
        }
    }

    /// One pass of the state machine over every orchestrated agent (plan-21
    /// task 6). The screen is read only when output has moved on.
    pub(crate) fn tick(&self) {
        for (key, e) in self.orchestra.all() {
            let Some(kind) = e.agent_kind() else { continue };
            if e.state == AgentStateKind::Exited {
                continue;
            }
            let Some((_, session)) = self.registry.session_for(&key) else { continue };
            if session.exit().is_some() {
                continue;
            }
            let (fed, fed_at) = session.activity();
            let mut prompted = e.prompted;
            if let Some((at_fed, at)) = prompted {
                let age = at.elapsed();
                if (fed > at_fed && age >= PROMPT_GRACE) || age >= PROMPT_STALE {
                    prompted = None;
                }
            }
            let has_table = screens::has_table(kind);
            let mut screen = None;
            if has_table && (fed != e.classified_at || prompted.is_none() && e.prompted.is_some()) {
                screen = session.screen_rows().and_then(|s| screens::classify(kind, &screens::bottom(&s)));
            }
            if prompted.is_some() && screen == Some(AgentStateKind::Idle) {
                screen = None;
            }
            let inputs = agent_state::Inputs {
                exited: false,
                hook: e.hook,
                has_table,
                screen,
                output_seen: fed > 0,
                quiet_for: fed_at.map_or(Duration::ZERO, |t| t.elapsed()),
            };
            let (state, quiet) = agent_state::next(e.state, inputs);
            self.orchestra.update(&key, |x| {
                x.classified_at = fed;
                x.prompted = prompted;
            });
            self.set_state(&key, state, quiet);
            // A quiet agent that never echoed the prompt: its waits can settle now.
            if e.prompted.is_some() && prompted.is_none() {
                self.wake(&key);
            }
        }
    }

    /// The level session `key` runs at (plan-21 section 8): what a hook last
    /// reported, an orchestrated agent's own, or its agent's command line.
    /// `None`: a plain shell.
    fn level_of_session(&self, key: &str) -> Option<Level> {
        let e = self.orchestra.get(key)?;
        if let Some(m) = e.hook_mode {
            return Some(m);
        }
        if e.kind.is_some() {
            return Some(e.mode);
        }
        let sid = self.registry.id_for(key)?;
        let pid = self.registry.pids().into_iter().find(|(id, _)| *id == sid)?.1;
        let (kind, proc) = agents::agent_process(pid)?;
        Some(perms::level_of(kind, &proc.cmd))
    }

    /// `agent_start`. Blocks: it may run git and starts a process.
    pub(crate) fn agent_start(self: &Arc<Self>, caller: &Caller, r: StartReq) -> Result<ReplyBody, String> {
        if !self.may_start() {
            return deny(DenyReason::Disabled);
        }
        let parent = match caller {
            Caller::User => None,
            Caller::Agent(k) => Some(k.clone()),
        };
        if parent.as_deref().and_then(|k| self.orchestra.get(k)).is_some_and(|e| e.depth >= 1) {
            return deny(DenyReason::Depth);
        }
        let (program, kind) = program_kind(&r.kind)?;
        if let Some(a) = r.args.iter().flatten().find(|a| bad_arg(a)) {
            return Err(format!("argument {a:?} has a character agents' launchers would read as cmd syntax"));
        }
        if !self.orchestra.name_free(parent.as_deref(), &r.name) {
            return Err(format!("{} is taken; stop it or pick another name", r.name));
        }
        if !self.orch.limits.allow(&caller_id(caller), "start", STARTS_PER_MIN, MINUTE, Instant::now()) {
            return deny(DenyReason::Rate);
        }
        if self.registry.live_count() >= MAX_SESSIONS {
            return deny(DenyReason::Cap);
        }
        // An agent passes on its own level, and may only tighten it.
        let own = parent.as_deref().and_then(|k| self.level_of_session(k));
        let want = match (r.permission_mode, own) {
            (Some(m), Some(own)) if m < own => return deny(DenyReason::Scope),
            (Some(m), _) => m,
            (None, own) => own.unwrap_or(Level::Default),
        };
        // `plan` is the strictest level, so a kind with no read-only flag has
        // nothing to fall back to: refuse rather than start it able to edit.
        let Some((mode, flags)) = perms::flags_for(&kind, want) else {
            return Err(if r.permission_mode.is_some() && own.is_none_or(|o| o <= Level::Default) {
                format!("{kind} has no read-only mode Veal knows; start it with --permission-mode default")
            } else {
                format!("{kind} has no read-only mode Veal knows, and this pane may start agents only in plan mode")
            });
        };

        let launch = parent.as_deref().and_then(|k| self.orch.launch.lock().unwrap().get(k).cloned()).unwrap_or_else(Launch::plain);
        let mut cwd = r.cwd.clone().unwrap_or_else(|| launch.cwd.clone());
        if !Path::new(&cwd).is_dir() {
            return Err(format!("no folder {cwd}"));
        }
        let wt = match &r.worktree {
            None => None,
            Some(branch) => match worktree::add(&self.base(), Path::new(&cwd), r.name.as_str(), branch) {
                Ok(w) => {
                    cwd = w.path.to_string_lossy().into_owned();
                    Some(w)
                }
                Err(AddError::NoRepo) => return deny(DenyReason::NoRepo),
                Err(AddError::Other(e)) => return Err(e),
            },
        };

        let key = orchestra::new_key();
        let mut args = flags.clone();
        args.extend(r.args.clone().unwrap_or_default());
        let opts = SpawnOptions {
            cwd: cwd.clone(),
            cols: launch.cols,
            rows: launch.rows,
            shell: Some(program),
            env_overlay: launch.env.clone(),
            path_front: self.tools.clone(),
            args: Some(args),
        };
        let weak = Arc::downgrade(self);
        let exit_key = key.clone();
        let on_exit = move |_id: u32, code: Option<i32>| {
            if let Some(state) = weak.upgrade() {
                state.session_ended(&exit_key, code);
            }
        };
        let setup = {
            let (parent, name, kind, wt) = (parent.clone(), r.name.clone(), kind.clone(), wt.clone());
            move |e: &mut Entry| {
                e.parent = parent;
                e.name = Some(name);
                e.depth = 1;
                e.kind = Some(kind);
                e.mode = mode;
                e.worktree = wt;
            }
        };
        let proxy = launch.proxy.clone();
        let opened = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let make_env = || proxy.into_iter().chain(self.identity_with(&key, setup)).collect();
            self.registry.open_detached(&key, opts, make_env, on_exit)
        }))
        .unwrap_or_else(|_| Err("spawn panicked".into()));
        if let Err(e) = opened {
            self.orchestra.remove(&key);
            if let Some(w) = &wt {
                let _ = worktree::cleanup(w);
            }
            return if self.registry.live_count() >= MAX_SESSIONS { deny(DenyReason::Cap) } else { Err(e) };
        }
        self.remember_launch(&key, Launch { cwd, ..launch });
        // Detection knows only the built-in kinds by their process; any other
        // agent is named from what it was started as, so its pane is labelled
        // and the close guard counts it.
        if !agents::AGENTS.contains(&kind.as_str()) {
            self.label_custom(&key, Some(kind.clone()));
        }
        // The row first, so the window knows the parent when the session shows up.
        self.announce(&key, r.split);
        self.broadcast(&DaemonMsg::SessionAdded { key: key.clone() });
        vlog!("[daemon] {} started {} ({}, {:?})", caller_id(caller), r.name, kind, mode);
        Ok(ReplyBody::AgentStarted { key, mode, flags, worktree: wt.map(|w| w.path.to_string_lossy().into_owned()) })
    }

    /// `agent_prompt`: the text now, and the CR that submits it `submit_gap`
    /// later as its own write.
    /// The setting and the rate limit gate agents only: the user prompting an
    /// agent from the window (plan-23's Review view, plan-24's compose bar) is
    /// not agents driving agents.
    pub(crate) fn agent_prompt(self: &Arc<Self>, caller: &Caller, target: &Target, text: String, submit: bool, done: Done) {
        if !self.may_start() && !matches!(caller, Caller::User) {
            return done(deny(DenyReason::Disabled));
        }
        let key = match self.target(caller, target) {
            Ok(k) => k,
            Err(reason) => return done(deny(reason)),
        };
        if matches!(caller, Caller::Agent(me) if *me == key) {
            return done(deny(DenyReason::Scope));
        }
        // The limit is for agents driving agents. The user types every prompt
        // by hand, across many panes (plan-24's compose bar), so it would get
        // in the way.
        if !matches!(caller, Caller::User)
            && !self.orch.limits.allow(&caller_id(caller), "prompt", PROMPTS_PER_MIN, MINUTE, Instant::now())
        {
            return done(deny(DenyReason::Rate));
        }
        let kind = self.orchestra.get(&key).and_then(|e| e.kind).or_else(|| self.registry.agent_for(&key));
        let Some(kind) = kind else {
            return done(Err("no agent is running there; use `vl pane run` for a shell".into()));
        };
        let Some((sid, session)) = self.registry.session_for(&key) else { return done(deny(DenyReason::NotFound)) };
        let bytes = match screens::prompt_bytes(&kind, &text, session.bracketed_paste()) {
            Ok(b) => b,
            Err(e) => return done(Err(e)),
        };
        if let Err(e) = self.registry.write(sid, &bytes) {
            return done(Err(e));
        }
        // A hook's last word is about the old prompt.
        self.orchestra.update(&key, |e| e.hook = None);
        if !submit {
            return done(Ok(ReplyBody::Ok));
        }
        let gap = screens::of(&kind).map_or(Duration::from_millis(80), |k| k.submit_gap);
        let state = Arc::clone(self);
        tokio::spawn(async move {
            tokio::time::sleep(gap).await;
            let wrote = state.registry.write(sid, b"\r");
            let fed = session.activity().0;
            state.orchestra.update(&key, |e| e.prompted = Some((fed, Instant::now())));
            state.set_state(&key, AgentStateKind::Working, false);
            done(wrote.map(|()| ReplyBody::Ok));
        });
    }

    /// `agent_wait`: now if the state already meets `until`, else when it
    /// does, else `timeout` with the last state.
    pub(crate) fn agent_wait(
        self: &Arc<Self>,
        caller: &Caller,
        target: &Target,
        until: Vec<AgentStateKind>,
        timeout_ms: u64,
        done: Done,
    ) {
        let key = match self.target(caller, target) {
            Ok(k) => k,
            Err(reason) => return done(deny(reason)),
        };
        let Some(e) = self.orchestra.get(&key) else { return done(deny(DenyReason::NotFound)) };
        if e.kind.is_none() {
            return done(Err("Veal did not start an agent there; use `vl pane wait-output`".into()));
        }
        if until.is_empty() {
            return done(Err("wait until what? name at least one state".into()));
        }
        if settled(&e, &until) {
            return done(Ok(ReplyBody::AgentState { state: e.state, quiet: e.quiet }));
        }
        let (tx, rx) = oneshot::channel();
        let id = self.orch.next_wait.fetch_add(1, Ordering::Relaxed);
        self.orch.waits.lock().unwrap().push(StateWait { id, key: key.clone(), until, tx });
        // A change between the check and the push would be missed otherwise.
        self.wake(&key);
        let state = Arc::clone(self);
        let limit = Duration::from_millis(timeout_ms.min(MAX_WAIT_MS));
        tokio::spawn(async move {
            match tokio::time::timeout(limit, rx).await {
                Ok(Ok((s, quiet))) => done(Ok(ReplyBody::AgentState { state: s, quiet })),
                Ok(Err(_)) => done(Ok(ReplyBody::AgentState { state: AgentStateKind::Exited, quiet: false })),
                Err(_) => {
                    state.orch.waits.lock().unwrap().retain(|w| w.id != id);
                    let e = state.orchestra.get(&key);
                    done(Ok(ReplyBody::Timeout { state: e.as_ref().map(|e| e.state), quiet: e.is_some_and(|e| e.quiet) }))
                }
            }
        });
    }

    /// `agent_stop`: the same kill as the window's, then the worktree.
    pub(crate) fn agent_stop(self: &Arc<Self>, caller: &Caller, target: &Target, keep_worktree: bool) -> Result<ReplyBody, String> {
        if !self.may_start() {
            return deny(DenyReason::Disabled);
        }
        let key = match self.target(caller, target) {
            Ok(k) => k,
            Err(reason) => return deny(reason),
        };
        if matches!(caller, Caller::Agent(me) if *me == key) {
            return deny(DenyReason::Scope);
        }
        if keep_worktree {
            self.orchestra.update(&key, |e| {
                if let Some(w) = e.worktree.as_mut() {
                    w.keep = true;
                }
            });
        }
        self.registry.kill_key(&key)?;
        self.session_gone(&key);
        self.broadcast(&DaemonMsg::SessionRemoved { key });
        Ok(ReplyBody::Ok)
    }

    /// `agent_list`: an agent's own children; for the user, every agent Veal
    /// started and every agent detected in a pane (plan-22).
    pub(crate) fn agent_list(&self, caller: &Caller) -> Vec<AgentInfo> {
        let rows = match caller {
            Caller::User => self.orchestra.all().into_iter().filter(|(_, e)| e.agent_kind().is_some()).collect(),
            Caller::Agent(me) => self.orchestra.children(me),
        };
        rows.into_iter().map(|(k, e)| e.info(&k)).collect()
    }

    /// `vl hook <event>` from an agent hook in the caller's own pane.
    pub(crate) fn hook(&self, caller: &Caller, state: Option<AgentStateKind>, mode: Option<Level>) -> Result<ReplyBody, String> {
        let Caller::Agent(key) = caller else { return deny(DenyReason::Scope) };
        if state.is_some_and(|s| !matches!(s, AgentStateKind::Working | AgentStateKind::Blocked | AgentStateKind::Idle)) {
            return Err("a hook reports working, blocked or idle".into());
        }
        self.orchestra.update(key, |e| {
            if let Some(m) = mode {
                e.hook_mode = Some(m);
                if e.kind.is_some() {
                    e.mode = m;
                }
            }
            if state.is_some() {
                e.hook = state;
            }
        });
        match state {
            Some(s) => self.set_state(key, s, false),
            None => self.announce(key, None),
        }
        Ok(ReplyBody::Ok)
    }

    /// Every worktree Veal made that is still there. Blocks: runs git.
    pub(crate) fn worktrees(&self) -> Vec<WorktreeInfo> {
        let row = |w: &Worktree, agent: String, key: Option<String>| {
            let (dirty, ahead) = worktree::at_risk(w);
            WorktreeInfo {
                path: w.path.to_string_lossy().into_owned(),
                repo: w.repo.to_string_lossy().into_owned(),
                branch: w.branch.clone(),
                agent,
                key,
                dirty,
                ahead,
            }
        };
        let mut out: Vec<WorktreeInfo> = self
            .orchestra
            .all()
            .into_iter()
            .filter_map(|(k, e)| {
                let w = e.worktree?;
                Some(row(&w, e.name.map_or_else(|| k.clone(), String::from), Some(k)))
            })
            .collect();
        let kept = self.with_kept(|list| list.clone());
        out.extend(kept.iter().filter(|k| k.path.exists()).map(|k| row(&k.worktree(), k.agent.clone(), None)));
        out
    }

    /// Remove a kept worktree. Blocks: runs git.
    pub(crate) fn worktree_remove(&self, caller: &Caller, path: &str, force: bool) -> Result<ReplyBody, String> {
        if matches!(caller, Caller::Agent(_)) && !self.may_start() {
            return deny(DenyReason::Disabled);
        }
        let p = PathBuf::from(path);
        if let Some((k, e)) = self.orchestra.all().into_iter().find(|(_, e)| e.worktree.as_ref().is_some_and(|w| same_path(&w.path, &p))) {
            let who = e.name.map_or(k, String::from);
            return Err(format!("{who} is using it; stop it first"));
        }
        let Some(kept) = self.with_kept(|list| list.iter().find(|k| same_path(&k.path, &p)).cloned()) else {
            return deny(DenyReason::NotFound);
        };
        if kept.path.exists() {
            let w = kept.worktree();
            if let Err(e) = worktree::remove(&w, force) {
                let dirty = worktree::at_risk(&w).0;
                return Err(if !force && !dirty.is_empty() {
                    format!("{} has uncommitted changes ({}); pass --force to throw them away", path, dirty.join(", "))
                } else {
                    e
                });
            }
        }
        self.with_kept(|list| list.retain(|k| !same_path(&k.path, &p)));
        self.save_kept();
        Ok(ReplyBody::Ok)
    }
}

/// What `--kind` names: `(program to run, kind)`. A bare name is looked up
/// on the pane's PATH when it starts; a path must be absolute. The kind is
/// the program's name without its extension, lower-cased, so `kimi.exe` and
/// `C:\tools\Kimi.cmd` are both `kimi`.
pub(crate) fn program_kind(given: &str) -> Result<(String, String), String> {
    let given = given.trim();
    let path = Path::new(given);
    if given.contains(['\\', '/']) {
        if !path.is_absolute() {
            return Err(format!("{given}: give a program name on PATH or an absolute path"));
        }
        if !path.is_file() {
            return Err(format!("{given}: not found"));
        }
    } else if given.is_empty()
        || given.len() > 64
        || given.starts_with(['-', '.'])
        || !given.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
    {
        return Err(format!("{given:?} is not a program name; letters, digits, '.', '_' and '-' only"));
    }
    if bad_arg(given) {
        return Err(format!("{given:?} has a character agents' launchers would read as cmd syntax"));
    }
    let stem = path.file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
    let kind = match path.extension().map(|e| e.to_string_lossy().to_lowercase()) {
        Some(e) if ["exe", "cmd", "bat", "com", "ps1"].contains(&e.as_str()) => stem,
        _ => path.file_name().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default(),
    };
    Ok((given.to_string(), kind))
}

/// Whether a wait for `until` is over. An exited agent answers every wait.
/// A kind Veal has no screen rules for never reads as idle, so a wait for
/// idle settles when it goes quiet after the last prompt instead.
fn settled(e: &Entry, until: &[AgentStateKind]) -> bool {
    if agent_state::meets(e.state, until) || e.state == AgentStateKind::Exited {
        return true;
    }
    until.contains(&AgentStateKind::Idle)
        && e.state == AgentStateKind::Unknown
        && e.quiet
        && e.prompted.is_none()
        && e.hook.is_none()
        && e.kind.as_deref().is_some_and(|k| !screens::has_table(k))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn args_that_cmd_would_read_are_refused() {
        for bad in ["a\"b", "%PATH%", "a&b", "a|b", "<x", ">x", "a^b", "!x!", "a\nb"] {
            assert!(bad_arg(bad), "{bad:?}");
        }
        for good in ["--model", "opus", "C:\\work\\x", "a b", "--flag=1"] {
            assert!(!bad_arg(good), "{good:?}");
        }
    }

    #[test]
    fn any_program_can_be_a_kind() {
        let ok = |g: &str| program_kind(g).unwrap();
        assert_eq!(ok("claude"), ("claude".into(), "claude".into()));
        assert_eq!(ok("kimi"), ("kimi".into(), "kimi".into()));
        assert_eq!(ok("Kimi.exe"), ("Kimi.exe".into(), "kimi".into()));
        assert_eq!(ok("my-agent.v2"), ("my-agent.v2".into(), "my-agent.v2".into()));
        let exe = std::env::current_exe().unwrap();
        let (prog, kind) = ok(&exe.to_string_lossy());
        assert_eq!(prog, exe.to_string_lossy());
        assert_eq!(kind, exe.file_stem().unwrap().to_string_lossy().to_lowercase());
        for bad in ["", "-x", ".hidden", "a b", "a&b", r"bin\kimi.exe", "./kimi", r"C:\no\such\kimi.exe"] {
            assert!(program_kind(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_kind_without_rules_settles_idle_when_quiet() {
        let mut e = Entry { kind: Some("kimi".into()), state: AgentStateKind::Unknown, quiet: true, ..Entry::new(String::new()) };
        assert!(settled(&e, &[AgentStateKind::Idle]));
        assert!(!settled(&e, &[AgentStateKind::Blocked]), "only idle");
        e.prompted = Some((0, Instant::now()));
        assert!(!settled(&e, &[AgentStateKind::Idle]), "not straight after a prompt");
        e.prompted = None;
        e.quiet = false;
        assert!(!settled(&e, &[AgentStateKind::Idle]));
        // A kind with rules still has to say idle.
        let c = Entry { kind: Some("claude".into()), state: AgentStateKind::Unknown, quiet: true, ..Entry::new(String::new()) };
        assert!(!settled(&c, &[AgentStateKind::Idle]));
        let gone = Entry { kind: Some("claude".into()), state: AgentStateKind::Exited, ..Entry::new(String::new()) };
        assert!(settled(&gone, &[AgentStateKind::Idle]));
    }

    #[test]
    fn paths_compare_like_windows_does() {
        assert!(same_path(Path::new(r"C:\A\b\"), Path::new("c:/a/B")));
        assert!(!same_path(Path::new(r"C:\a\b"), Path::new(r"C:\a\bc")));
    }
}
