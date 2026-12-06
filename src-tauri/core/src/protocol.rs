//! What the app and the daemon say to each other (plan-19 section 4). Pure:
//! no I/O, so the same frames can later go over a WebSocket (plan-20).
//!
//! A frame is `u32 len` (little-endian, counting the kind byte and the
//! payload), `u8 kind`, then the payload. Control frames carry JSON. Output,
//! snapshot and input frames carry `u32 session` and then raw bytes, so a
//! chunk of output or a paste is never escaped.

use serde::{Deserialize, Serialize};

/// Bumped whenever a message changes shape. 2 adds the orchestration
/// messages and `hello`'s token (plan-21 task 1).
pub const PROTOCOL: u32 = 2;

/// A length past this is an error before anything is allocated. A snapshot
/// of 5000 lines is about 330 KB, and a queue is capped at 1 MB.
pub const MAX_FRAME: u32 = 16 * 1024 * 1024;

const KIND_CONTROL: u8 = 1;
const KIND_OUTPUT: u8 = 2;
const KIND_SNAPSHOT: u8 = 3;
const KIND_INPUT: u8 = 4;

#[derive(Debug, Clone, PartialEq)]
pub enum Frame {
    /// JSON: a `Request` from a client, a `DaemonMsg` from the daemon.
    Control(Vec<u8>),
    /// Daemon to client: bytes that follow what the client already has.
    Output { session: u32, bytes: Vec<u8> },
    /// Daemon to client: a whole screen, starting with a reset (plan-19 D8).
    Snapshot { session: u32, bytes: Vec<u8> },
    /// Client to daemon: bytes for the child, written whole.
    Input { session: u32, bytes: Vec<u8> },
}

#[derive(Debug, PartialEq)]
pub enum ProtoError {
    TooLong(u32),
    Empty,
    UnknownKind(u8),
    Short,
    Json(String),
}

impl std::fmt::Display for ProtoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ProtoError::TooLong(n) => write!(f, "frame of {n} bytes is over the limit"),
            ProtoError::Empty => write!(f, "frame with no kind"),
            ProtoError::UnknownKind(k) => write!(f, "unknown frame kind {k}"),
            ProtoError::Short => write!(f, "binary frame shorter than its session number"),
            ProtoError::Json(e) => write!(f, "bad control message: {e}"),
        }
    }
}

impl std::error::Error for ProtoError {}

impl Frame {
    pub fn encode(&self) -> Vec<u8> {
        let (kind, session, bytes) = match self {
            Frame::Control(b) => (KIND_CONTROL, None, b),
            Frame::Output { session, bytes } => (KIND_OUTPUT, Some(*session), bytes),
            Frame::Snapshot { session, bytes } => (KIND_SNAPSHOT, Some(*session), bytes),
            Frame::Input { session, bytes } => (KIND_INPUT, Some(*session), bytes),
        };
        let len = 1 + session.map_or(0, |_| 4) + bytes.len();
        let mut out = Vec::with_capacity(4 + len);
        out.extend_from_slice(&(len as u32).to_le_bytes());
        out.push(kind);
        if let Some(s) = session {
            out.extend_from_slice(&s.to_le_bytes());
        }
        out.extend_from_slice(bytes);
        out
    }

    pub fn control<T: Serialize>(msg: &T) -> Frame {
        Frame::Control(serde_json::to_vec(msg).expect("protocol types always serialize"))
    }
}

/// Parses a control frame's JSON.
pub fn parse<T: for<'de> Deserialize<'de>>(json: &[u8]) -> Result<T, ProtoError> {
    serde_json::from_slice(json).map_err(|e| ProtoError::Json(e.to_string()))
}

/// Bytes in, frames out, however the bytes were split.
#[derive(Default)]
pub struct Decoder {
    buf: Vec<u8>,
    start: usize,
}

impl Decoder {
    pub fn push(&mut self, bytes: &[u8]) {
        if self.start > 0 && self.start == self.buf.len() {
            self.buf.clear();
            self.start = 0;
        } else if self.start > 64 * 1024 {
            self.buf.drain(..self.start);
            self.start = 0;
        }
        self.buf.extend_from_slice(bytes);
    }

    /// The next whole frame, `None` if more bytes are needed. After an error
    /// the stream cannot be trusted and the connection should close.
    pub fn next_frame(&mut self) -> Result<Option<Frame>, ProtoError> {
        let rest = &self.buf[self.start..];
        if rest.len() < 4 {
            return Ok(None);
        }
        let len = u32::from_le_bytes(rest[..4].try_into().unwrap());
        if len > MAX_FRAME {
            return Err(ProtoError::TooLong(len));
        }
        if len == 0 {
            return Err(ProtoError::Empty);
        }
        let len = len as usize;
        if rest.len() < 4 + len {
            return Ok(None);
        }
        let kind = rest[4];
        let body = &rest[5..4 + len];
        let frame = match kind {
            KIND_CONTROL => Frame::Control(body.to_vec()),
            KIND_OUTPUT | KIND_SNAPSHOT | KIND_INPUT => {
                if body.len() < 4 {
                    return Err(ProtoError::Short);
                }
                let session = u32::from_le_bytes(body[..4].try_into().unwrap());
                let bytes = body[4..].to_vec();
                match kind {
                    KIND_OUTPUT => Frame::Output { session, bytes },
                    KIND_SNAPSHOT => Frame::Snapshot { session, bytes },
                    _ => Frame::Input { session, bytes },
                }
            }
            k => return Err(ProtoError::UnknownKind(k)),
        };
        self.start += 4 + len;
        Ok(Some(frame))
    }
}

/// One row of `list`: what is running or has exited, by key.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionInfo {
    pub key: String,
    pub cwd: String,
    pub exited: bool,
    pub code: Option<i32>,
}

/// A client's control message, with the id its reply will echo. Id 0 asks
/// for no reply (plan-19 D1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Request {
    pub id: u64,
    #[serde(flatten)]
    pub msg: ClientMsg,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum ClientMsg {
    /// First message on a connection. `build` identifies the binary in debug.
    /// `role` is read by `Role::of`; an `agent` sends its pane's `token`.
    Hello {
        protocol: u32,
        build: String,
        role: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        token: Option<String>,
    },
    List,
    /// Attach to `key`, or start it and attach (plan-19 D7).
    Spawn {
        key: String,
        cwd: String,
        cols: u16,
        rows: u16,
        shell: Option<String>,
        proxy_mode: Option<String>,
        proxy_port: Option<String>,
        proxy_bypass: Option<String>,
        /// Set after the fresh user environment; dev builds send their own.
        env: Option<Vec<(String, String)>>,
        responder: bool,
        controller: bool,
    },
    /// Attach to `key`, never spawn.
    Attach { key: String, cols: u16, rows: u16, responder: bool, controller: bool },
    /// `client` is the one `Opened` named: a page may attach twice to one key.
    Detach { key: String, client: u32 },
    Resize { key: String, cols: u16, rows: u16 },
    Kill { key: String },
    Forget { key: String },
    /// Drop this client's queue; its next frame for `key` is a snapshot.
    Resync { key: String },
    /// For OSC 10/11 answers while no responder is attached.
    Theme { fg: (u8, u8, u8), bg: (u8, u8, u8) },
    Shutdown,
    // Orchestration (plan-21 section 2). An agent acts only on its own
    // children; the user role on any session.
    /// Start an agent in a new session split next to the caller's.
    AgentStart {
        name: Name,
        /// One of `agents::AGENTS`.
        kind: String,
        cwd: Option<String>,
        /// A branch: the child gets its own git worktree (plan-21 section 9).
        worktree: Option<String>,
        args: Option<Vec<String>>,
        split: Option<Split>,
        /// Only as strict as the caller's own level, or stricter.
        permission_mode: Option<Level>,
    },
    /// Type `text` into an agent; `submit` sends a CR after it on its own.
    AgentPrompt { target: Target, text: String, submit: bool },
    /// Reply once the state is in `until`, or `Timeout` with the last state.
    AgentWait { target: Target, until: Vec<AgentStateKind>, timeout_ms: u64 },
    /// Plain text from the screen grid: no escapes, soft wraps joined.
    PaneRead { target: Target, lines: Option<u32>, source: ReadSource },
    /// The first match in output that arrives after this request.
    PaneWaitOutput { target: Target, regex: String, timeout_ms: u64 },
    /// `command` and a CR, into a session running a plain shell.
    PaneRun { target: Target, command: String },
    AgentList,
    AgentStop {
        target: Target,
        #[serde(default)]
        keep_worktree: bool,
    },
    /// The app's settings the daemon acts on. User role only.
    Settings { agents_may_start: bool },
    /// From `vl hook <event>` in the caller's own pane: what an installed
    /// agent hook said (plan-21 task 9). Exact, so it beats the screen.
    Hook {
        state: Option<AgentStateKind>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mode: Option<Level>,
    },
    /// Worktrees Veal made: the live children's and the kept ones.
    Worktrees,
    /// Remove a kept worktree; `force` throws away uncommitted changes.
    WorktreeRemove { path: String, force: bool },
}

impl ClientMsg {
    /// The orchestration messages (plan-21 section 2), the only ones besides
    /// `list` an agent may send.
    pub fn is_orchestration(&self) -> bool {
        matches!(
            self,
            ClientMsg::AgentStart { .. }
                | ClientMsg::AgentPrompt { .. }
                | ClientMsg::AgentWait { .. }
                | ClientMsg::PaneRead { .. }
                | ClientMsg::PaneWaitOutput { .. }
                | ClientMsg::PaneRun { .. }
                | ClientMsg::AgentList
                | ClientMsg::AgentStop { .. }
                | ClientMsg::Hook { .. }
                | ClientMsg::Worktrees
                | ClientMsg::WorktreeRemove { .. }
        )
    }
}

/// What a connection may do, from its `hello` (plan-21 section 1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// The window (`desktop`) or a paired remote (`user`): every message.
    User,
    /// A process in a pane, by its token: `list` and orchestration, scoped
    /// to its own children.
    Agent,
    /// Anything else: `list` only.
    Viewer,
}

impl Role {
    pub fn of(role: &str) -> Role {
        match role {
            "desktop" | "user" => Role::User,
            "agent" => Role::Agent,
            _ => Role::Viewer,
        }
    }
}

/// A child agent's name: `[a-z][a-z0-9_-]{0,31}`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Name(String);

impl Name {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Name {
    type Error = String;
    fn try_from(s: String) -> Result<Name, String> {
        let b = s.as_bytes();
        let ok = (1..=32).contains(&b.len())
            && b[0].is_ascii_lowercase()
            && b[1..].iter().all(|&c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_' || c == b'-');
        if ok {
            Ok(Name(s))
        } else {
            Err(format!("bad name {s:?}: a lowercase letter, then up to 31 of a-z 0-9 _ -"))
        }
    }
}

impl From<Name> for String {
    fn from(n: Name) -> String {
        n.0
    }
}

impl std::fmt::Display for Name {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Which session a request means: one of the caller's children by name, or
/// any session by its key (a UUID). Parsed and checked only here.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum Target {
    Name(Name),
    Key(String),
}

/// `8-4-4-4-12` hex digits, as `crypto.randomUUID()` makes them.
pub fn is_uuid(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 36
        && b.iter().enumerate().all(|(i, &c)| match i {
            8 | 13 | 18 | 23 => c == b'-',
            _ => c.is_ascii_hexdigit(),
        })
}

impl TryFrom<String> for Target {
    type Error = String;
    fn try_from(s: String) -> Result<Target, String> {
        if is_uuid(&s) {
            return Ok(Target::Key(s.to_ascii_lowercase()));
        }
        Name::try_from(s).map(Target::Name).map_err(|e| format!("{e}, or a session key"))
    }
}

impl From<Target> for String {
    fn from(t: Target) -> String {
        match t {
            Target::Name(n) => n.0,
            Target::Key(k) => k,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Split {
    Right,
    Down,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReadSource {
    /// The visible rows.
    Screen,
    /// The last lines of scrollback and the screen.
    Recent,
}

/// A permission level, loosest first, so a stricter one compares greater
/// (plan-21 section 8). `plan` is the strictest: it edits nothing until the
/// user approves a plan, where `default` edits once the user says yes. A kind
/// with no read-only flag cannot be started at `plan` (`perms::flags_for`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Level {
    Bypass,
    AcceptEdits,
    Default,
    Plan,
}

/// What an orchestrated agent is doing (plan-21 section 3). A kind with no
/// screen table reports `unknown`, with `quiet` once it has gone silent;
/// `unknown` never satisfies a wait for `idle`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentStateKind {
    Starting,
    Working,
    /// Waiting for the user or a permission.
    Blocked,
    /// Prompt shown, ready for input.
    Idle,
    Exited,
    Unknown,
}

/// Why the daemon would not do something. `vl` maps these to exit codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DenyReason {
    /// At `MAX_SESSIONS`.
    Cap,
    /// A started agent may not start another.
    Depth,
    /// "Agents may start agents" is off.
    Disabled,
    /// Over the per-caller rate.
    Rate,
    /// Not the caller's child, an unknown token, or not allowed for the role.
    Scope,
    /// `worktree` asked for outside a git repo.
    NoRepo,
    NotFound,
}

/// One row of `agent_list`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentInfo {
    pub key: String,
    pub name: Option<Name>,
    pub kind: Option<String>,
    pub state: AgentStateKind,
    #[serde(default)]
    pub quiet: bool,
    pub mode: Level,
    /// The parent's key while it runs.
    pub parent: Option<String>,
    /// The parent's name once it has ended.
    pub parent_ended: Option<String>,
    pub worktree: Option<String>,
}

/// One row of `worktrees`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorktreeInfo {
    pub path: String,
    pub repo: String,
    pub branch: String,
    /// The agent it was made for.
    pub agent: String,
    /// The session using it, while one is.
    pub key: Option<String>,
    /// Files with uncommitted changes: what a forced remove would lose.
    pub dirty: Vec<String>,
    /// Commits on the branch since it started; the branch keeps them.
    pub ahead: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum ReplyBody {
    Hello { protocol: u32, build: String, sessions: usize },
    List { sessions: Vec<SessionInfo> },
    /// `session` is the number output frames carry for this key.
    Opened { session: u32, client: u32, exited: bool, code: Option<i32>, agent: Option<String> },
    Ok,
    /// Refused, for a reason the caller can act on (plan-21 task 1).
    Denied { reason: DenyReason },
    /// `agent_start`: the new session, and the level and flags it got.
    AgentStarted { key: String, mode: Level, flags: Vec<String>, worktree: Option<String> },
    AgentList { agents: Vec<AgentInfo> },
    /// `agent_wait` met, with the state that met it.
    AgentState { state: AgentStateKind, quiet: bool },
    /// `pane_read`, or the text `pane_wait_output` matched.
    Text { text: String },
    /// A wait ran out. `state` is the last one seen, for `agent_wait`.
    Timeout { state: Option<AgentStateKind>, quiet: bool },
    Worktrees { worktrees: Vec<WorktreeInfo> },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum DaemonMsg {
    Reply { id: u64, result: Result<ReplyBody, String> },
    Exit { key: String, code: Option<i32> },
    Agent { key: String, agent: Option<String> },
    /// An orchestrated agent's row, on start, on state change and when its
    /// parent ends (plan-21 section 2). `split` is set on the first one,
    /// sent before `session_added`, so the app places the pane by its parent.
    AgentState { info: AgentInfo, split: Option<Split> },
    SessionAdded { key: String },
    SessionRemoved { key: String },
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode_all(bytes: &[u8]) -> Vec<Frame> {
        let mut d = Decoder::default();
        d.push(bytes);
        let mut out = Vec::new();
        while let Some(f) = d.next_frame().unwrap() {
            out.push(f);
        }
        out
    }

    #[test]
    fn frames_round_trip() {
        let frames = vec![
            Frame::Control(b"{}".to_vec()),
            Frame::Output { session: 7, bytes: b"hi\x1b[0m".to_vec() },
            Frame::Snapshot { session: u32::MAX, bytes: vec![] },
            Frame::Input { session: 1, bytes: vec![0, 255, 10] },
        ];
        let wire: Vec<u8> = frames.iter().flat_map(|f| f.encode()).collect();
        assert_eq!(decode_all(&wire), frames);
    }

    #[test]
    fn one_byte_at_a_time() {
        let f = Frame::Output { session: 3, bytes: b"hello".to_vec() };
        let wire = f.encode();
        let mut d = Decoder::default();
        for (i, b) in wire.iter().enumerate() {
            d.push(std::slice::from_ref(b));
            let got = d.next_frame().unwrap();
            if i + 1 < wire.len() {
                assert_eq!(got, None, "at byte {i}");
            } else {
                assert_eq!(got, Some(f.clone()));
            }
        }
        assert_eq!(d.next_frame().unwrap(), None);
    }

    #[test]
    fn bad_frames_are_errors() {
        let mut d = Decoder::default();
        d.push(&(MAX_FRAME + 1).to_le_bytes());
        assert_eq!(d.next_frame(), Err(ProtoError::TooLong(MAX_FRAME + 1)));

        let mut d = Decoder::default();
        d.push(&0u32.to_le_bytes());
        assert_eq!(d.next_frame(), Err(ProtoError::Empty));

        let mut d = Decoder::default();
        d.push(&[1, 0, 0, 0, 9]);
        assert_eq!(d.next_frame(), Err(ProtoError::UnknownKind(9)));

        let mut d = Decoder::default();
        d.push(&[3, 0, 0, 0, KIND_OUTPUT, 1, 2]);
        assert_eq!(d.next_frame(), Err(ProtoError::Short));

        assert!(matches!(parse::<Request>(b"{nope"), Err(ProtoError::Json(_))));
        assert!(matches!(parse::<Request>(br#"{"id":1,"t":"launch_missiles"}"#), Err(ProtoError::Json(_))));
    }

    #[test]
    fn random_bytes_never_panic() {
        // A small xorshift, so the test is deterministic.
        let mut x: u64 = 0x9e3779b97f4a7c15;
        for _ in 0..2000 {
            let mut d = Decoder::default();
            let mut bytes = Vec::new();
            for _ in 0..(x % 64) {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                bytes.push(x as u8);
            }
            // Keep lengths small so a valid-looking prefix is reachable.
            if bytes.len() > 4 {
                bytes[2] = 0;
                bytes[3] = 0;
            }
            d.push(&bytes);
            while let Ok(Some(Frame::Control(json))) = d.next_frame() {
                let _ = parse::<Request>(&json);
                let _ = parse::<DaemonMsg>(&json);
            }
            x = x.wrapping_add(1);
        }
    }

    #[test]
    fn messages_round_trip() {
        let requests = vec![
            ClientMsg::Hello { protocol: PROTOCOL, build: "b".into(), role: "desktop".into(), token: None },
            ClientMsg::Hello { protocol: PROTOCOL, build: "b".into(), role: "agent".into(), token: Some("ab".into()) },
            ClientMsg::List,
            ClientMsg::Spawn {
                key: "k".into(),
                cwd: "C:\\".into(),
                cols: 80,
                rows: 24,
                shell: None,
                proxy_mode: Some("system".into()),
                proxy_port: None,
                proxy_bypass: Some("".into()),
                env: Some(vec![("A".into(), "1".into())]),
                responder: true,
                controller: true,
            },
            ClientMsg::Attach { key: "k".into(), cols: 1, rows: 2, responder: false, controller: false },
            ClientMsg::Detach { key: "k".into(), client: 2 },
            ClientMsg::Resize { key: "k".into(), cols: 3, rows: 4 },
            ClientMsg::Kill { key: "k".into() },
            ClientMsg::Forget { key: "k".into() },
            ClientMsg::Resync { key: "k".into() },
            ClientMsg::Theme { fg: (1, 2, 3), bg: (4, 5, 6) },
            ClientMsg::Shutdown,
            ClientMsg::AgentStart {
                name: name("helper"),
                kind: "codex".into(),
                cwd: Some("C:\\src".into()),
                worktree: Some("try-x".into()),
                args: Some(vec!["--model".into(), "o3".into()]),
                split: Some(Split::Down),
                permission_mode: Some(Level::AcceptEdits),
            },
            ClientMsg::AgentStart {
                name: name("h"),
                kind: "claude".into(),
                cwd: None,
                worktree: None,
                args: None,
                split: None,
                permission_mode: None,
            },
            ClientMsg::AgentPrompt { target: target("helper"), text: "fix it\nplease".into(), submit: true },
            ClientMsg::AgentWait {
                target: target(KEY),
                until: vec![AgentStateKind::Idle, AgentStateKind::Blocked],
                timeout_ms: 600_000,
            },
            ClientMsg::PaneRead { target: target("helper"), lines: Some(120), source: ReadSource::Recent },
            ClientMsg::PaneRead { target: target("helper"), lines: None, source: ReadSource::Screen },
            ClientMsg::PaneWaitOutput { target: target("helper"), regex: r"done\s*$".into(), timeout_ms: 5 },
            ClientMsg::PaneRun { target: target("sh"), command: "cargo test".into() },
            ClientMsg::AgentList,
            ClientMsg::AgentStop { target: target("helper"), keep_worktree: true },
            ClientMsg::Settings { agents_may_start: true },
            ClientMsg::Hook { state: Some(AgentStateKind::Idle), mode: None },
            ClientMsg::Hook { state: None, mode: Some(Level::Plan) },
            ClientMsg::Worktrees,
            ClientMsg::WorktreeRemove { path: "C:\\wt".into(), force: false },
        ];
        for (i, msg) in requests.into_iter().enumerate() {
            let req = Request { id: i as u64, msg };
            let Frame::Control(json) = Frame::control(&req) else { unreachable!() };
            assert_eq!(parse::<Request>(&json).unwrap(), req);
        }
        let replies = vec![
            DaemonMsg::Reply { id: 1, result: Ok(ReplyBody::Hello { protocol: 1, build: "b".into(), sessions: 2 }) },
            DaemonMsg::Reply {
                id: 2,
                result: Ok(ReplyBody::List {
                    sessions: vec![SessionInfo { key: "k".into(), cwd: "c".into(), exited: true, code: Some(3) }],
                }),
            },
            DaemonMsg::Reply {
                id: 3,
                result: Ok(ReplyBody::Opened { session: 4, client: 1, exited: false, code: None, agent: Some("claude".into()) }),
            },
            DaemonMsg::Reply { id: 4, result: Ok(ReplyBody::Ok) },
            DaemonMsg::Reply { id: 5, result: Err("already running 4 terminals".into()) },
            DaemonMsg::Exit { key: "k".into(), code: None },
            DaemonMsg::Agent { key: "k".into(), agent: None },
            DaemonMsg::SessionAdded { key: "k".into() },
            DaemonMsg::SessionRemoved { key: "k".into() },
            DaemonMsg::Reply { id: 6, result: Ok(ReplyBody::Denied { reason: DenyReason::NoRepo }) },
            DaemonMsg::Reply {
                id: 7,
                result: Ok(ReplyBody::AgentStarted {
                    key: KEY.into(),
                    mode: Level::Plan,
                    flags: vec!["--permission-mode".into(), "plan".into()],
                    worktree: Some("C:\\wt".into()),
                }),
            },
            DaemonMsg::Reply {
                id: 8,
                result: Ok(ReplyBody::AgentList {
                    agents: vec![AgentInfo {
                        key: KEY.into(),
                        name: Some(name("helper")),
                        kind: Some("claude".into()),
                        state: AgentStateKind::Unknown,
                        quiet: true,
                        mode: Level::Bypass,
                        parent: None,
                        parent_ended: Some("lead".into()),
                        worktree: None,
                    }],
                }),
            },
            DaemonMsg::Reply { id: 9, result: Ok(ReplyBody::AgentState { state: AgentStateKind::Idle, quiet: false }) },
            DaemonMsg::Reply { id: 10, result: Ok(ReplyBody::Text { text: "a\nb".into() }) },
            DaemonMsg::Reply { id: 11, result: Ok(ReplyBody::Timeout { state: Some(AgentStateKind::Working), quiet: false }) },
            DaemonMsg::Reply { id: 12, result: Ok(ReplyBody::Timeout { state: None, quiet: false }) },
            DaemonMsg::AgentState {
                info: AgentInfo {
                    key: KEY.into(),
                    name: Some(name("h")),
                    kind: Some("codex".into()),
                    state: AgentStateKind::Blocked,
                    quiet: false,
                    mode: Level::Default,
                    parent: Some("p".into()),
                    parent_ended: None,
                    worktree: None,
                },
                split: Some(Split::Down),
            },
            DaemonMsg::Reply {
                id: 13,
                result: Ok(ReplyBody::Worktrees {
                    worktrees: vec![WorktreeInfo {
                        path: "C:\\wt".into(),
                        repo: "C:\\r".into(),
                        branch: "b".into(),
                        agent: "h".into(),
                        key: None,
                        dirty: vec!["a.txt".into()],
                        ahead: 2,
                    }],
                }),
            },
        ];
        for msg in replies {
            let Frame::Control(json) = Frame::control(&msg) else { unreachable!() };
            assert_eq!(parse::<DaemonMsg>(&json).unwrap(), msg);
        }
    }

    const KEY: &str = "0f8fad5b-d9cb-469f-a165-70867728950e";

    fn name(s: &str) -> Name {
        Name::try_from(s.to_string()).unwrap()
    }

    fn target(s: &str) -> Target {
        Target::try_from(s.to_string()).unwrap()
    }

    #[test]
    fn names_are_checked() {
        for good in ["a", "helper", "h-2", "a_b", "z0123456789012345678901234567890"] {
            assert!(Name::try_from(good.to_string()).is_ok(), "{good}");
        }
        for bad in ["", "Helper", "2nd", "-a", "_a", "a b", "a.b", "é", "a/../b", "z01234567890123456789012345678901"] {
            assert!(Name::try_from(bad.to_string()).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_target_is_a_name_or_a_key() {
        assert_eq!(target("helper"), Target::Name(name("helper")));
        assert_eq!(target(KEY), Target::Key(KEY.into()));
        // Keys compare lowercased, as the app makes them.
        assert_eq!(target(&KEY.to_uppercase()), Target::Key(KEY.into()));
        for bad in ["", "0f8fad5b-d9cb-469f-a165-70867728950", "0f8fad5bxd9cb-469f-a165-70867728950e", "Helper"] {
            assert!(Target::try_from(bad.to_string()).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_bad_name_on_the_wire_fails_the_whole_message() {
        let long = "a".repeat(33);
        for bad in [r#""Helper""#.to_string(), format!(r#""{long}""#), r#""a b""#.into()] {
            let json = format!(r#"{{"id":1,"t":"agent_prompt","target":{bad},"text":"x","submit":true}}"#);
            assert!(parse::<Request>(json.as_bytes()).is_err(), "{json}");
            let json = format!(
                r#"{{"id":1,"t":"agent_start","name":{bad},"kind":"claude","cwd":null,"worktree":null,"args":null,"split":null,"permission_mode":null}}"#
            );
            assert!(parse::<Request>(json.as_bytes()).is_err(), "{json}");
        }
    }

    #[test]
    fn the_wire_spelling_is_fixed() {
        let req = Request {
            id: 1,
            msg: ClientMsg::AgentWait { target: target("h"), until: vec![AgentStateKind::Idle], timeout_ms: 5 },
        };
        assert_eq!(
            String::from_utf8(serde_json::to_vec(&req).unwrap()).unwrap(),
            r#"{"id":1,"t":"agent_wait","target":"h","until":["idle"],"timeout_ms":5}"#
        );
        let denied = serde_json::to_string(&ReplyBody::Denied { reason: DenyReason::NotFound }).unwrap();
        assert_eq!(denied, r#"{"t":"denied","reason":"not-found"}"#);
        assert_eq!(serde_json::to_string(&Level::AcceptEdits).unwrap(), r#""accept-edits""#);
        // An old client's hello, with no token, still parses.
        let old: Request = parse(br#"{"id":1,"t":"hello","protocol":1,"build":"b","role":"desktop"}"#).unwrap();
        assert!(matches!(old.msg, ClientMsg::Hello { token: None, .. }));
    }

    #[test]
    fn levels_order_loose_to_strict() {
        assert!(Level::Bypass < Level::AcceptEdits);
        assert!(Level::AcceptEdits < Level::Default);
        assert!(Level::Default < Level::Plan);
    }

    #[test]
    fn roles() {
        assert_eq!(Role::of("desktop"), Role::User);
        assert_eq!(Role::of("user"), Role::User);
        assert_eq!(Role::of("agent"), Role::Agent);
        assert_eq!(Role::of("stalled"), Role::Viewer);
        assert_eq!(Role::of(""), Role::Viewer);
    }
}
