//! Who started whom (plan-21 sections 1 and 6). Every session gets a token at
//! spawn; a process in the pane says `hello { role: agent, token }`, and the
//! daemon knows which session is asking. Parent links, names and levels for
//! the sessions an agent started live here too. One mutex, owned by the
//! daemon next to the session table.
//!
//! The token scopes a well-behaved agent to its own children. It is not a
//! wall against hostile code in a pane: the pipe is the user's (plan-19
//! section 6), and anything the user runs can already claim the `desktop`
//! role or end the processes itself.

use crate::protocol::{AgentInfo, AgentStateKind, Level, Name, Target};
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// What the daemon knows about one session beyond its shell.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    /// `None` once the session's process has exited: tokens die with it.
    pub token: Option<String>,
    /// The session that started this one, while that session runs.
    pub parent: Option<String>,
    /// The parent's name (or key) once it has ended; from then on only the
    /// user role may act on this session.
    pub parent_ended: Option<String>,
    /// Set for a session started by `agent_start`.
    pub name: Option<Name>,
    /// 0 for a pane the user opened, 1 for one an agent started.
    pub depth: u8,
    /// The agent kind `agent_start` launched.
    pub kind: Option<String>,
    /// The agent process detection sees in a pane `agent_start` didn't
    /// launch, such as a `claude` the user typed (plan-22). It gets a state
    /// like an orchestrated agent.
    pub detected: Option<String>,
    pub mode: Level,
    pub worktree: Option<Worktree>,
    /// For an orchestrated agent (`kind` set): its state (plan-21 section 3).
    pub state: AgentStateKind,
    pub quiet: bool,
    /// The last state a hook reported; beats the screen.
    pub hook: Option<AgentStateKind>,
    /// The output burst the screen was last classified at.
    pub classified_at: u64,
    /// A level a hook reported (Shift+Tab in Claude); beats the command line.
    pub hook_mode: Option<Level>,
    /// `agent_prompt` submitted at this output count: the screen still shows
    /// the old prompt until the child reacts, so `idle` is not read until
    /// output moves on (or a while passes with none).
    pub prompted: Option<(u64, Instant)>,
}

/// A child's own git worktree (plan-21 section 9).
#[derive(Debug, Clone, PartialEq)]
pub struct Worktree {
    pub path: PathBuf,
    pub repo: PathBuf,
    pub branch: String,
    /// The commit the branch started at, to tell whether it has work on it.
    pub start: String,
    /// `--keep-worktree` on stop: no cleanup.
    pub keep: bool,
    /// Veal made the branch, so it may delete it if nothing is on it.
    pub created: bool,
}

impl Entry {
    pub fn new(token: String) -> Entry {
        Entry {
            token: Some(token),
            parent: None,
            parent_ended: None,
            name: None,
            depth: 0,
            kind: None,
            detected: None,
            mode: Level::Default,
            worktree: None,
            state: AgentStateKind::Starting,
            quiet: false,
            hook: None,
            classified_at: 0,
            hook_mode: None,
            prompted: None,
        }
    }

    /// The kind whose screen rules apply: the one launched, else the one
    /// detected. `None`: a plain shell, which has no state.
    pub fn agent_kind(&self) -> Option<&str> {
        self.kind.as_deref().or(self.detected.as_deref())
    }

    /// The row `agent_list` shows for this session.
    pub fn info(&self, key: &str) -> AgentInfo {
        AgentInfo {
            key: key.to_string(),
            name: self.name.clone(),
            kind: self.agent_kind().map(str::to_string),
            state: self.state,
            quiet: self.quiet,
            mode: self.mode,
            parent: self.parent.clone(),
            parent_ended: self.parent_ended.clone(),
            worktree: self.worktree.as_ref().map(|w| w.path.to_string_lossy().into_owned()),
        }
    }
}

/// At most `limit` events per caller per kind in any `window` (plan-21
/// section 6: 6 starts and 10 prompts a minute).
#[derive(Default)]
pub struct RateLimiter {
    seen: Mutex<HashMap<(String, &'static str), VecDeque<Instant>>>,
}

impl RateLimiter {
    /// Records the event and says whether it was allowed.
    pub fn allow(&self, caller: &str, what: &'static str, limit: usize, window: Duration, now: Instant) -> bool {
        let mut seen = self.seen.lock().unwrap_or_else(|p| p.into_inner());
        let q = seen.entry((caller.to_string(), what)).or_default();
        while q.front().is_some_and(|t| now.duration_since(*t) >= window) {
            q.pop_front();
        }
        if q.len() >= limit {
            return false;
        }
        q.push_back(now);
        true
    }
}

/// Who is asking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Caller {
    /// The window or a paired remote: may act on any session.
    User,
    /// A process in the session with this key.
    Agent(String),
}

#[derive(Default)]
struct Inner {
    by_key: HashMap<String, Entry>,
    by_token: HashMap<String, String>,
}

#[derive(Default)]
pub struct Orchestra {
    inner: Mutex<Inner>,
}

/// A new session key, a version 4 UUID like the app makes.
pub fn new_key() -> String {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).expect("the OS random source");
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..])
}

/// 32 random bytes, as hex.
pub fn new_token() -> String {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).expect("the OS random source");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

impl Orchestra {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// A new session called `key` is about to start: a fresh entry and token,
    /// replacing whatever an earlier session of that key left.
    pub fn fresh(&self, key: &str) -> String {
        self.fresh_with(key, |_| {})
    }

    /// `fresh`, with the entry set up before the token exists, so a child
    /// can never be seen without its parent and depth (plan-21 task 4).
    pub fn fresh_with(&self, key: &str, setup: impl FnOnce(&mut Entry)) -> String {
        let token = new_token();
        let mut entry = Entry::new(token.clone());
        setup(&mut entry);
        let mut inner = self.lock();
        if let Some(old) = inner.by_key.remove(key) {
            if let Some(t) = old.token {
                inner.by_token.remove(&t);
            }
        }
        inner.by_token.insert(token.clone(), key.to_string());
        inner.by_key.insert(key.to_string(), entry);
        token
    }

    /// Every entry, by key, sorted.
    pub fn all(&self) -> Vec<(String, Entry)> {
        let inner = self.lock();
        let mut out: Vec<_> = inner.by_key.iter().map(|(k, e)| (k.clone(), e.clone())).collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    /// Whether a name is free among the children of `parent` (`None`: the
    /// agents the user started).
    pub fn name_free(&self, parent: Option<&str>, name: &Name) -> bool {
        !self.lock().by_key.values().any(|e| e.parent.as_deref() == parent && e.name.as_ref() == Some(name) && e.depth > 0)
    }

    /// The session a token belongs to, while that session runs.
    pub fn key_for_token(&self, token: &str) -> Option<String> {
        self.lock().by_token.get(token).cloned()
    }

    pub fn get(&self, key: &str) -> Option<Entry> {
        self.lock().by_key.get(key).cloned()
    }

    /// Change an entry in place; `false` if there is none.
    pub fn update(&self, key: &str, f: impl FnOnce(&mut Entry)) -> bool {
        match self.lock().by_key.get_mut(key) {
            Some(e) => {
                f(e);
                true
            }
            None => false,
        }
    }

    /// The sessions `parent` started, by key.
    pub fn children(&self, parent: &str) -> Vec<(String, Entry)> {
        let inner = self.lock();
        let mut out: Vec<_> =
            inner.by_key.iter().filter(|(_, e)| e.parent.as_deref() == Some(parent)).map(|(k, e)| (k.clone(), e.clone())).collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    /// The session's process exited: its token stops working, and each child
    /// it started is orphaned. Returns the orphans' keys, so their new state
    /// can be broadcast. The entry stays while its pane shows the tombstone.
    pub fn ended(&self, key: &str) -> Vec<String> {
        let mut inner = self.lock();
        let Some(entry) = inner.by_key.get_mut(key) else { return Vec::new() };
        let token = entry.token.take();
        entry.state = AgentStateKind::Exited;
        entry.quiet = false;
        let label = entry.name.as_ref().map_or_else(|| key.to_string(), |n| n.to_string());
        if let Some(t) = token {
            inner.by_token.remove(&t);
        }
        let mut orphans = Vec::new();
        for (k, e) in inner.by_key.iter_mut() {
            if e.parent.as_deref() == Some(key) {
                e.parent = None;
                e.parent_ended = Some(label.clone());
                orphans.push(k.clone());
            }
        }
        orphans.sort();
        orphans
    }

    /// The session is gone for good (killed or forgotten).
    pub fn remove(&self, key: &str) -> Vec<String> {
        let orphans = self.ended(key);
        self.lock().by_key.remove(key);
        orphans
    }

    /// Whether `caller` may act on the session `target`: the user on any, an
    /// agent on its own pane and on the children it started while it runs.
    /// An orphan answers only to the user (plan-21 section 6).
    pub fn can_act(&self, caller: &Caller, target: &str) -> bool {
        match caller {
            Caller::User => true,
            Caller::Agent(me) => me == target || self.get(target).is_some_and(|e| e.parent.as_deref() == Some(me)),
        }
    }

    /// The key a target means. A name is looked up among the caller's
    /// children; for the user, among every named session, if only one has it.
    pub fn resolve(&self, caller: &Caller, target: &Target) -> Option<String> {
        let name = match target {
            Target::Key(k) => return Some(k.clone()),
            Target::Name(n) => n,
        };
        let inner = self.lock();
        let mut found = inner.by_key.iter().filter(|(_, e)| {
            e.name.as_ref() == Some(name)
                && match caller {
                    Caller::User => true,
                    Caller::Agent(me) => e.parent.as_deref() == Some(me.as_str()),
                }
        });
        let first = found.next().map(|(k, _)| k.clone());
        if found.next().is_some() {
            return None;
        }
        first
    }

    pub fn len(&self) -> usize {
        self.lock().by_key.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_token_is_64_hex_digits_and_new_each_time() {
        let a = new_token();
        assert_eq!(a.len(), 64);
        assert!(a.bytes().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
        assert_ne!(a, new_token());
    }

    #[test]
    fn a_new_key_is_a_uuid() {
        let k = new_key();
        assert!(crate::protocol::is_uuid(&k), "{k}");
        assert_eq!(&k[14..15], "4");
        assert_ne!(k, new_key());
    }

    #[test]
    fn a_token_maps_to_its_own_session() {
        let o = Orchestra::default();
        let a = o.fresh("a");
        let b = o.fresh("b");
        assert_ne!(a, b, "tokens differ per session");
        assert_eq!(o.key_for_token(&a).as_deref(), Some("a"));
        assert_eq!(o.key_for_token(&b).as_deref(), Some("b"));
        assert_eq!(o.key_for_token("nope"), None);
        assert_eq!(o.get("a").unwrap().token.as_deref(), Some(a.as_str()));
    }

    #[test]
    fn a_dead_session_s_token_is_refused() {
        let o = Orchestra::default();
        let a = o.fresh("a");
        o.ended("a");
        assert_eq!(o.key_for_token(&a), None);
        assert!(o.get("a").is_some(), "the tombstone keeps its entry");
        o.remove("a");
        assert!(o.get("a").is_none());
        assert!(o.is_empty());
    }

    #[test]
    fn a_restarted_key_gets_a_new_token_and_no_old_links() {
        let o = Orchestra::default();
        let old = o.fresh("a");
        o.update("a", |e| e.parent = Some("p".into()));
        let new = o.fresh("a");
        assert_ne!(old, new);
        assert_eq!(o.key_for_token(&old), None);
        assert_eq!(o.key_for_token(&new).as_deref(), Some("a"));
        assert_eq!(o.get("a").unwrap().parent, None);
    }

    #[test]
    fn children_are_orphaned_when_their_parent_ends() {
        let o = Orchestra::default();
        o.fresh("lead");
        for k in ["c1", "c2"] {
            o.fresh(k);
            o.update(k, |e| {
                e.parent = Some("lead".into());
                e.depth = 1;
            });
        }
        o.fresh("other");
        assert_eq!(o.children("lead").len(), 2);
        assert_eq!(o.ended("lead"), vec!["c1".to_string(), "c2".to_string()]);
        assert!(o.children("lead").is_empty());
        let c1 = o.get("c1").unwrap();
        assert_eq!((c1.parent, c1.parent_ended.as_deref()), (None, Some("lead")));
        assert!(c1.token.is_some(), "a child keeps running, and its token");
        assert_eq!(o.get("other").unwrap().parent_ended, None);
    }

    fn named(o: &Orchestra, key: &str, name: &str, parent: Option<&str>) {
        o.fresh(key);
        o.update(key, |e| {
            e.name = Some(Name::try_from(name.to_string()).unwrap());
            e.parent = parent.map(String::from);
        });
    }

    #[test]
    fn an_agent_acts_on_itself_and_its_children_only() {
        let o = Orchestra::default();
        o.fresh("a");
        o.fresh("b");
        named(&o, "a1", "helper", Some("a"));
        named(&o, "b1", "helper", Some("b"));
        let a = Caller::Agent("a".into());
        assert!(o.can_act(&a, "a"), "its own pane");
        assert!(o.can_act(&a, "a1"), "its child");
        assert!(!o.can_act(&a, "b"), "another pane");
        assert!(!o.can_act(&a, "b1"), "a sibling's child");
        assert!(!o.can_act(&Caller::Agent("a1".into()), "a"), "a child on its parent");
        assert!(o.can_act(&Caller::User, "b1"));
        o.ended("a");
        assert!(!o.can_act(&a, "a1"), "after the parent ends, only the user");
        assert!(o.can_act(&Caller::User, "a1"));
    }

    #[test]
    fn a_name_resolves_among_the_caller_s_children() {
        let o = Orchestra::default();
        o.fresh("a");
        named(&o, "a1", "helper", Some("a"));
        named(&o, "b1", "helper", Some("b"));
        named(&o, "b2", "solo", Some("b"));
        let t = |s: &str| Target::try_from(s.to_string()).unwrap();
        let a = Caller::Agent("a".into());
        assert_eq!(o.resolve(&a, &t("helper")).as_deref(), Some("a1"));
        assert_eq!(o.resolve(&a, &t("solo")), None, "not its child");
        assert_eq!(o.resolve(&Caller::User, &t("solo")).as_deref(), Some("b2"));
        assert_eq!(o.resolve(&Caller::User, &t("helper")), None, "two have it");
        let key = "0f8fad5b-d9cb-469f-a165-70867728950e";
        assert_eq!(o.resolve(&a, &t(key)).as_deref(), Some(key), "a key is taken as given");
    }

    #[test]
    fn a_child_is_set_up_before_its_token_works() {
        let o = Orchestra::default();
        let t = o.fresh_with("c", |e| {
            e.parent = Some("p".into());
            e.depth = 1;
        });
        let e = o.get(&o.key_for_token(&t).unwrap()).unwrap();
        assert_eq!((e.parent.as_deref(), e.depth), (Some("p"), 1));
    }

    #[test]
    fn names_are_unique_per_parent() {
        let o = Orchestra::default();
        let n = Name::try_from("helper".to_string()).unwrap();
        o.fresh_with("c", |e| {
            e.parent = Some("p".into());
            e.name = Some(n.clone());
            e.depth = 1;
        });
        assert!(!o.name_free(Some("p"), &n));
        assert!(o.name_free(Some("q"), &n));
        assert!(o.name_free(None, &n));
    }

    #[test]
    fn the_rate_limit_slides() {
        let r = RateLimiter::default();
        let t0 = Instant::now();
        let min = Duration::from_secs(60);
        for i in 0..6 {
            assert!(r.allow("a", "start", 6, min, t0 + Duration::from_secs(i)), "{i}");
        }
        assert!(!r.allow("a", "start", 6, min, t0 + Duration::from_secs(10)), "7th in a minute");
        assert!(r.allow("b", "start", 6, min, t0 + Duration::from_secs(10)), "another caller");
        assert!(r.allow("a", "prompt", 6, min, t0 + Duration::from_secs(10)), "another kind");
        assert!(r.allow("a", "start", 6, min, t0 + Duration::from_secs(60)), "the first has aged out");
    }

    #[test]
    fn an_orphan_is_labelled_with_its_parent_s_name() {
        let o = Orchestra::default();
        o.fresh("p");
        o.update("p", |e| e.name = Some(Name::try_from("planner".to_string()).unwrap()));
        o.fresh("c");
        o.update("c", |e| e.parent = Some("p".into()));
        o.remove("p");
        assert_eq!(o.get("c").unwrap().parent_ended.as_deref(), Some("planner"));
    }
}
