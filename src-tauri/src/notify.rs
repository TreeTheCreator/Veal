//! Desktop notifications when an agent needs the user (plan-22). The WinRT
//! toast directly, through the crate the Tauri notification plugin uses on
//! Windows, because the plugin has no click callback on desktop and a click
//! must bring Veal forward on the right pane.

use std::path::Path;
#[cfg(windows)]
use tauri::{Emitter, Manager};

/// The AppUserModelID to show the toast under: the app's identifier when
/// installed (the installer's shortcut carries it), `None` from a cargo
/// build folder, where Windows doesn't know that ID and would drop the toast.
pub fn app_id(exe_dir: &Path, identifier: &str) -> Option<String> {
    let built = exe_dir
        .components()
        .rev()
        .take(2)
        .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
        .collect::<Vec<_>>();
    let from_cargo = built.len() == 2 && built[1] == "target" && (built[0] == "debug" || built[0] == "release");
    (!from_cargo).then(|| identifier.to_string())
}

/// Shows a toast; a click raises the window and emits `agent-notification`
/// with the session key, which the page turns into a focused pane.
#[tauri::command]
pub fn agent_notify(app: tauri::AppHandle, title: String, body: String, key: String) -> Result<(), String> {
    #[cfg(windows)]
    {
        use tauri_winrt_notification::Toast;
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let id = exe
            .parent()
            .and_then(|d| app_id(d, &app.config().identifier))
            .unwrap_or_else(|| Toast::POWERSHELL_APP_ID.to_string());
        // A thread of its own, kept until the toast is clicked or dismissed
        // (or a while passes), so the apartment its callbacks need stays up.
        std::thread::Builder::new()
            .name("veal-toast".into())
            .spawn(move || {
                let (tx, rx) = std::sync::mpsc::channel::<()>();
                let gone = tx.clone();
                let clicked = app.clone();
                let shown = Toast::new(&id)
                    .title(&title)
                    .text1(&body)
                    .on_activated(move |_| {
                        if let Some(w) = clicked.get_webview_window("main") {
                            let _ = w.unminimize();
                            let _ = w.show();
                            let _ = w.set_focus();
                        }
                        let _ = clicked.emit("agent-notification", key.clone());
                        let _ = tx.send(());
                        Ok(())
                    })
                    .on_dismissed(move |_| {
                        let _ = gone.send(());
                        Ok(())
                    })
                    .show();
                match shown {
                    Ok(()) => {
                        let _ = rx.recv_timeout(std::time::Duration::from_secs(600));
                    }
                    Err(e) => veal_core::vlog!("[notify] toast: {e}"),
                }
            })
            .map_err(|e| e.to_string())?;
    }
    #[cfg(not(windows))]
    let _ = (app, title, body, key);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_installed_app_uses_its_identifier() {
        let id = "com.veal.app";
        assert_eq!(app_id(Path::new(r"C:\Users\u\AppData\Local\Veal"), id).as_deref(), Some(id));
        assert_eq!(app_id(Path::new(r"C:\src\veal\src-tauri\target\debug"), id), None);
        assert_eq!(app_id(Path::new(r"C:\src\veal\src-tauri\Target\Release"), id), None);
        assert_eq!(app_id(Path::new(r"C:\target\debugger"), id).as_deref(), Some(id));
    }
}
