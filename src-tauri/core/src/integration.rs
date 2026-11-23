//! Optional agent hooks (plan-21 task 9). `vl integration install claude`
//! adds hooks to Claude Code's settings that run `vl hook <event>`; Codex
//! gets a `notify` program. Each hook tells the daemon the agent's state
//! exactly, which beats reading the screen.
//!
//! Installing keeps a copy of the file as it was and of what Veal wrote. If
//! the file still holds exactly what Veal wrote, removing puts the copy back
//! byte for byte; if the user has edited it since, only Veal's entries come
//! out.

use crate::protocol::{AgentStateKind, Level};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};

/// The agents Veal can hook.
pub const KINDS: [&str; 2] = ["claude", "codex"];

/// Claude Code hook events Veal listens to, and what each means.
const CLAUDE_EVENTS: [&str; 3] = ["UserPromptSubmit", "Stop", "Notification"];

/// What a hook says, from its event name and its input: the JSON Claude
/// writes to the hook's stdin, or the JSON Codex appends to `notify`'s
/// arguments. `None`: nothing worth telling the daemon.
pub fn hook_message(event: &str, input: &str) -> Option<(Option<AgentStateKind>, Option<Level>)> {
    let v: Value = serde_json::from_str(input.trim()).unwrap_or(Value::Null);
    let text = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let mode = v.get("permission_mode").and_then(Value::as_str).and_then(claude_level);
    let state = match event {
        "UserPromptSubmit" | "working" => Some(AgentStateKind::Working),
        "Stop" | "idle" => Some(AgentStateKind::Idle),
        "blocked" => Some(AgentStateKind::Blocked),
        // Claude notifies for a permission prompt, and after a minute idle.
        "Notification" => {
            let m = text("message").to_lowercase();
            if m.contains("permission") || m.contains("approv") {
                Some(AgentStateKind::Blocked)
            } else if m.contains("waiting for your input") {
                Some(AgentStateKind::Idle)
            } else {
                None
            }
        }
        "codex" => (text("type") == "agent-turn-complete").then_some(AgentStateKind::Idle),
        _ => None,
    };
    (state.is_some() || mode.is_some()).then_some((state, mode))
}

/// Claude Code's `permission_mode` spellings.
fn claude_level(m: &str) -> Option<Level> {
    Some(match m {
        "bypassPermissions" => Level::Bypass,
        "acceptEdits" | "auto" => Level::AcceptEdits,
        "plan" => Level::Plan,
        "default" => Level::Default,
        _ => return None,
    })
}

/// The settings file for a kind: Claude's `settings.json`, Codex's
/// `config.toml`. `None` when no home folder is known.
pub fn config_path(kind: &str) -> Option<PathBuf> {
    let home = || std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from);
    match kind {
        "claude" => Some(std::env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from).or_else(|| home().map(|h| h.join(".claude")))?.join("settings.json")),
        "codex" => Some(std::env::var_os("CODEX_HOME").map(PathBuf::from).or_else(|| home().map(|h| h.join(".codex")))?.join("config.toml")),
        _ => None,
    }
}

fn quoted(vl: &Path) -> String {
    format!("\"{}\"", vl.display())
}

/// Claude's hook command for an event.
fn claude_command(vl: &Path, event: &str) -> String {
    format!("{} hook {event}", quoted(vl))
}

/// Codex's `notify` line. TOML literal strings, so a path's backslashes stay.
fn codex_line(vl: &Path) -> String {
    format!("notify = ['{}', 'hook', 'codex'] # added by Veal\n", vl.display())
}

/// Whether a hook command is one of Veal's.
fn is_veal_command(cmd: &str) -> bool {
    let c = cmd.to_ascii_lowercase();
    c.contains("vl.exe\" hook ") || c.starts_with("vl hook ")
}

/// What `install` would add, for the Settings preview.
pub fn preview(kind: &str, vl: &Path) -> String {
    match kind {
        "claude" => {
            let hooks = claude_hooks(vl);
            serde_json::to_string_pretty(&json!({ "hooks": hooks })).expect("serializes")
        }
        _ => codex_line(vl).trim_end().to_string(),
    }
}

fn claude_hooks(vl: &Path) -> Map<String, Value> {
    CLAUDE_EVENTS
        .iter()
        .map(|e| (e.to_string(), json!([{ "hooks": [{ "type": "command", "command": claude_command(vl, e) }] }])))
        .collect()
}

fn backup_of(path: &Path) -> PathBuf {
    path.with_extension(format!("{}.veal-backup", path.extension().map_or("".into(), |e| e.to_string_lossy().into_owned())))
}

fn written_of(path: &Path) -> PathBuf {
    path.with_extension(format!("{}.veal-installed", path.extension().map_or("".into(), |e| e.to_string_lossy().into_owned())))
}

/// Whether Veal's hooks are in the file now.
pub fn installed(kind: &str, path: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(path) else { return false };
    match kind {
        "claude" => serde_json::from_str::<Value>(&text).is_ok_and(|v| claude_has_veal(&v)),
        _ => text.lines().any(|l| l.contains("# added by Veal")),
    }
}

fn claude_has_veal(v: &Value) -> bool {
    v.get("hooks").and_then(Value::as_object).is_some_and(|hooks| {
        hooks.values().filter_map(Value::as_array).flatten().any(|group| {
            group.get("hooks").and_then(Value::as_array).is_some_and(|hs| {
                hs.iter().any(|h| h.get("command").and_then(Value::as_str).is_some_and(is_veal_command))
            })
        })
    })
}

/// Add Veal's hooks to `path`, keeping everything else. Returns what was done.
pub fn install(kind: &str, path: &Path, vl: &Path) -> Result<String, String> {
    if installed(kind, path) {
        return Ok(format!("already installed in {}", path.display()));
    }
    let before = match std::fs::read(path) {
        Ok(b) => Some(b),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let text = before.as_deref().map(|b| String::from_utf8_lossy(b).into_owned()).unwrap_or_default();
    let after = match kind {
        "claude" => claude_add(&text, vl)?,
        "codex" => codex_add(&text, vl)?,
        _ => return Err(format!("no hooks for {kind}")),
    };
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    match &before {
        Some(b) => std::fs::write(backup_of(path), b).map_err(|e| e.to_string())?,
        None => {
            let _ = std::fs::remove_file(backup_of(path));
        }
    }
    std::fs::write(written_of(path), &after).map_err(|e| e.to_string())?;
    std::fs::write(path, &after).map_err(|e| e.to_string())?;
    Ok(format!("installed in {} (the file as it was is in {})", path.display(), backup_of(path).display()))
}

/// Take Veal's hooks out of `path`.
pub fn remove(kind: &str, path: &Path) -> Result<String, String> {
    let (backup, written) = (backup_of(path), written_of(path));
    let now = std::fs::read(path).ok();
    let tidy = || {
        let _ = std::fs::remove_file(&backup);
        let _ = std::fs::remove_file(&written);
    };
    // Untouched since Veal wrote it: put back exactly what was there.
    if let (Some(now), Ok(ours)) = (&now, std::fs::read(&written)) {
        if *now == ours {
            match std::fs::read(&backup) {
                Ok(b) => std::fs::write(path, b).map_err(|e| e.to_string())?,
                Err(_) => std::fs::remove_file(path).map_err(|e| e.to_string())?,
            }
            tidy();
            return Ok(format!("removed from {}", path.display()));
        }
    }
    let Some(now) = now else {
        tidy();
        return Ok("not installed".into());
    };
    if !installed(kind, path) {
        tidy();
        return Ok("not installed".into());
    }
    let text = String::from_utf8_lossy(&now);
    let after = match kind {
        "claude" => claude_strip(&text)?,
        _ => text.lines().filter(|l| !l.contains("# added by Veal")).map(|l| format!("{l}\n")).collect(),
    };
    std::fs::write(path, after).map_err(|e| e.to_string())?;
    tidy();
    Ok(format!("removed Veal's lines from {}", path.display()))
}

fn pretty(v: &Value, newline: bool) -> String {
    let mut s = serde_json::to_string_pretty(v).expect("serializes");
    if newline {
        s.push('\n');
    }
    s
}

fn claude_add(text: &str, vl: &Path) -> Result<String, String> {
    let mut v: Value = if text.trim().is_empty() {
        json!({})
    } else {
        serde_json::from_str(text).map_err(|e| format!("Claude's settings.json is not valid JSON ({e}); fix it first"))?
    };
    let root = v.as_object_mut().ok_or("Claude's settings.json is not a JSON object")?;
    let hooks = root.entry("hooks").or_insert_with(|| json!({}));
    let hooks = hooks.as_object_mut().ok_or("\"hooks\" in Claude's settings.json is not an object")?;
    for (event, groups) in claude_hooks(vl) {
        let list = hooks.entry(event.clone()).or_insert_with(|| json!([]));
        let list = list.as_array_mut().ok_or(format!("hooks.{event} is not a list"))?;
        list.extend(groups.as_array().expect("built as a list").iter().cloned());
    }
    Ok(pretty(&v, text.is_empty() || text.ends_with('\n')))
}

fn claude_strip(text: &str) -> Result<String, String> {
    let mut v: Value = serde_json::from_str(text).map_err(|e| format!("Claude's settings.json is not valid JSON ({e})"))?;
    if let Some(hooks) = v.get_mut("hooks").and_then(Value::as_object_mut) {
        let mut emptied = Vec::new();
        for (event, list) in hooks.iter_mut() {
            let Some(list) = list.as_array_mut() else { continue };
            let had = list.len();
            for group in list.iter_mut() {
                if let Some(hs) = group.get_mut("hooks").and_then(Value::as_array_mut) {
                    hs.retain(|h| !h.get("command").and_then(Value::as_str).is_some_and(is_veal_command));
                }
            }
            // Only groups Veal's removal left empty go.
            list.retain(|g| g.get("hooks").and_then(Value::as_array).is_none_or(|hs| !hs.is_empty()));
            if had > 0 && list.is_empty() {
                emptied.push(event.clone());
            }
        }
        for e in emptied {
            hooks.shift_remove(&e);
        }
        if hooks.is_empty() {
            v.as_object_mut().expect("has hooks, so an object").shift_remove("hooks");
        }
    }
    Ok(pretty(&v, text.ends_with('\n')))
}

fn codex_add(text: &str, vl: &Path) -> Result<String, String> {
    // A top-level key must come before the first table.
    let top = text.lines().take_while(|l| !l.trim_start().starts_with('['));
    if let Some(l) = top.into_iter().find(|l| l.trim_start().starts_with("notify")) {
        return Err(format!("Codex already runs a notify program ({}); Veal can only add its own when there is none", l.trim()));
    }
    Ok(format!("{}{text}", codex_line(vl)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let d = std::env::temp_dir().join(format!("veal-int-{tag}-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    const VL: &str = r"C:\Program Files\Veal\vl.exe";

    #[test]
    fn hook_events_map_to_states() {
        use AgentStateKind::*;
        assert_eq!(hook_message("UserPromptSubmit", "{}"), Some((Some(Working), None)));
        assert_eq!(hook_message("Stop", r#"{"permission_mode":"plan"}"#), Some((Some(Idle), Some(Level::Plan))));
        assert_eq!(
            hook_message("Notification", r#"{"message":"Claude needs your permission to use Bash"}"#),
            Some((Some(Blocked), None))
        );
        assert_eq!(hook_message("Notification", r#"{"message":"Claude is waiting for your input"}"#), Some((Some(Idle), None)));
        assert_eq!(hook_message("Notification", r#"{"message":"something else"}"#), None);
        assert_eq!(hook_message("codex", r#"{"type":"agent-turn-complete","turn-id":"1"}"#), Some((Some(Idle), None)));
        assert_eq!(hook_message("codex", r#"{"type":"other"}"#), None);
        assert_eq!(hook_message("PreCompact", "not json"), None);
        assert_eq!(
            hook_message("SessionStart", r#"{"permission_mode":"bypassPermissions"}"#),
            Some((None, Some(Level::Bypass))),
            "a mode alone is worth sending"
        );
    }

    #[test]
    fn claude_install_then_remove_is_byte_identical() {
        let d = tmp("claude");
        let path = d.join("settings.json");
        // Odd spacing and an existing hook, which a re-serialize would change.
        let original = "{\n    \"model\": \"opus\",\n    \"hooks\": {\"Stop\": [{\"hooks\": [{\"type\": \"command\", \"command\": \"say done\"}]}]}\n}\n";
        std::fs::write(&path, original).unwrap();
        install("claude", &path, Path::new(VL)).unwrap();
        assert!(installed("claude", &path));
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(v["model"], "opus");
        let stop = v["hooks"]["Stop"].as_array().unwrap();
        assert_eq!(stop.len(), 2, "the user's hook is kept");
        assert_eq!(stop[0]["hooks"][0]["command"], "say done");
        assert_eq!(stop[1]["hooks"][0]["command"], format!("\"{VL}\" hook Stop"));
        assert!(install("claude", &path, Path::new(VL)).unwrap().contains("already"));
        remove("claude", &path).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        assert!(!backup_of(&path).exists() && !written_of(&path).exists());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn claude_remove_after_the_user_edited_takes_only_veal_s_lines() {
        let d = tmp("edited");
        let path = d.join("settings.json");
        std::fs::write(&path, "{\"hooks\": {\"Stop\": [{\"hooks\": [{\"type\": \"command\", \"command\": \"say done\"}]}]}}\n").unwrap();
        install("claude", &path, Path::new(VL)).unwrap();
        let mut v: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        v["theme"] = json!("dark");
        std::fs::write(&path, serde_json::to_string(&v).unwrap()).unwrap();
        remove("claude", &path).unwrap();
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(v["theme"], "dark");
        assert_eq!(v["hooks"]["Stop"].as_array().unwrap().len(), 1);
        assert_eq!(v["hooks"]["Stop"][0]["hooks"][0]["command"], "say done");
        assert!(v["hooks"].get("UserPromptSubmit").is_none(), "emptied by Veal, so gone");
        assert!(!installed("claude", &path));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn claude_with_no_settings_file() {
        let d = tmp("none");
        let path = d.join("sub").join("settings.json");
        install("claude", &path, Path::new(VL)).unwrap();
        assert!(installed("claude", &path));
        remove("claude", &path).unwrap();
        assert!(!path.exists(), "there was none, so there is none");
        assert_eq!(remove("claude", &path).unwrap(), "not installed");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn claude_refuses_a_broken_file() {
        let d = tmp("broken");
        let path = d.join("settings.json");
        std::fs::write(&path, "{ nope").unwrap();
        assert!(install("claude", &path, Path::new(VL)).unwrap_err().contains("not valid JSON"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ nope");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn codex_install_then_remove_is_byte_identical() {
        let d = tmp("codex");
        let path = d.join("config.toml");
        let original = "model = \"o3\"\r\n\r\n[profiles.x]\r\nnotify = [\"not-top-level\"]\r\n";
        std::fs::write(&path, original).unwrap();
        install("codex", &path, Path::new(VL)).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with(&format!("notify = ['{VL}', 'hook', 'codex']")), "{text}");
        assert!(installed("codex", &path));
        remove("codex", &path).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        // A notify program of the user's own: Veal does not touch it.
        std::fs::write(&path, "notify = [\"mine\"]\n").unwrap();
        assert!(install("codex", &path, Path::new(VL)).unwrap_err().contains("already runs"));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn veal_commands_are_recognised() {
        assert!(is_veal_command(&claude_command(Path::new(VL), "Stop")));
        assert!(is_veal_command("vl hook Stop"));
        assert!(!is_veal_command("say done"));
        assert!(preview("claude", Path::new(VL)).contains("UserPromptSubmit"));
        assert!(preview("codex", Path::new(VL)).starts_with("notify = ['"));
    }
}
