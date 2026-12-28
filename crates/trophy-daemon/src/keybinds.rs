use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::net::UnixStream;
use tokio::task::JoinHandle;
use trophy_core::hyprland::{parse_keybind, HyprlandClient, Keybind};
use trophy_core::models::AppSettings;

const RELOAD_PREFIX: &[u8] = b"configreloaded>>";
const INITIAL_RECONNECT_BACKOFF: Duration = Duration::from_millis(250);
const MAX_RECONNECT_BACKOFF: Duration = Duration::from_secs(2);

/// Manages live Hyprland IPC keybinds without touching `hyprland.lua`.
pub struct KeybindManager {
    client: Option<HyprlandClient>,
    trophy_exe: PathBuf,
    active_save: Option<Keybind>,
    active_toggle: Option<Keybind>,
}

impl KeybindManager {
    pub fn new(client: Option<HyprlandClient>, trophy_exe: PathBuf) -> Self {
        Self {
            client,
            trophy_exe,
            active_save: None,
            active_toggle: None,
        }
    }

    /// Parses and applies the configured save-clip and toggle-replay keybinds via Hyprland IPC.
    ///
    /// Empty or whitespace-only keybind strings clear (unbind) that slot. Changed old binds are
    /// unbound before any new binds are registered so swapping two keybinds never collides.
    /// Invalid or duplicate non-empty keybinds are rejected before modifying live binds.
    pub fn sync(&mut self, settings: &AppSettings) -> Result<(), String> {
        let new_save = parse_optional_keybind(&settings.save_clip_keybind, "save clip")?;
        let new_toggle = parse_optional_keybind(&settings.toggle_replay_keybind, "toggle replay")?;

        if let (Some(save), Some(toggle)) = (&new_save, &new_toggle) {
            if save == toggle {
                return Err(format!(
                    "save clip and toggle replay keybinds cannot both be {}",
                    save.format_display()
                ));
            }
        }

        let prev_save = self.active_save.clone();
        let prev_toggle = self.active_toggle.clone();
        let save_changed = self.active_save != new_save;
        let toggle_changed = self.active_toggle != new_toggle;
        let mut errors = Vec::new();
        let mut save_unbound_ok = true;
        let mut toggle_unbound_ok = true;

        if save_changed {
            if let Some(old) = self.active_save.as_ref() {
                let unbind_res = self.client.as_ref().map(|c| c.unregister_bind(old));
                match unbind_res {
                    Some(Err(err)) => {
                        save_unbound_ok = false;
                        errors.push(format!(
                            "failed to unbind old save keybind {}: {err}",
                            old.format_display()
                        ));
                    }
                    Some(Ok(())) | None => {
                        self.active_save = None;
                    }
                }
            }
        }

        if toggle_changed {
            if let Some(old) = self.active_toggle.as_ref() {
                let unbind_res = self.client.as_ref().map(|c| c.unregister_bind(old));
                match unbind_res {
                    Some(Err(err)) => {
                        toggle_unbound_ok = false;
                        errors.push(format!(
                            "failed to unbind old toggle keybind {}: {err}",
                            old.format_display()
                        ));
                    }
                    Some(Ok(())) | None => {
                        self.active_toggle = None;
                    }
                }
            }
        }

        if save_changed && save_unbound_ok {
            if let Some(save_kb) = new_save {
                if self.active_toggle.as_ref() != Some(&save_kb) {
                    let cmd = self.bind_command("clip");
                    match self
                        .client
                        .as_ref()
                        .map(|c| c.register_exec_bind(&save_kb, &cmd))
                    {
                        Some(Err(err)) => {
                            errors.push(format!(
                                "failed to bind save keybind {}: {err}",
                                save_kb.format_display()
                            ));
                            if self.active_save.is_none() {
                                if let Some(old_kb) = prev_save {
                                    let restore_ok = self
                                        .client
                                        .as_ref()
                                        .is_none_or(|c| c.register_exec_bind(&old_kb, &cmd).is_ok());
                                    if restore_ok {
                                        self.active_save = Some(old_kb);
                                    }
                                }
                            }
                        }
                        Some(Ok(())) | None => {
                            self.active_save = Some(save_kb);
                        }
                    }
                }
            }
        }

        if toggle_changed && toggle_unbound_ok {
            if let Some(toggle_kb) = new_toggle {
                if self.active_save.as_ref() != Some(&toggle_kb) {
                    let cmd = self.bind_command("toggle");
                    match self
                        .client
                        .as_ref()
                        .map(|c| c.register_exec_bind(&toggle_kb, &cmd))
                    {
                        Some(Err(err)) => {
                            errors.push(format!(
                                "failed to bind toggle keybind {}: {err}",
                                toggle_kb.format_display()
                            ));
                            if self.active_toggle.is_none() {
                                if let Some(old_kb) = prev_toggle {
                                    let restore_ok = self
                                        .client
                                        .as_ref()
                                        .is_none_or(|c| c.register_exec_bind(&old_kb, &cmd).is_ok());
                                    if restore_ok {
                                        self.active_toggle = Some(old_kb);
                                    }
                                }
                            }
                        }
                        Some(Ok(())) | None => {
                            self.active_toggle = Some(toggle_kb);
                        }
                    }
                }
            }
        }

        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    }

    /// Returns `true` if this manager is connected to a Hyprland IPC client.
    pub fn has_client(&self) -> bool {
        self.client.is_some()
    }

    /// Returns the display string of the currently tracked save-clip keybind, if any.
    pub fn active_save_display(&self) -> Option<String> {
        self.active_save.as_ref().map(Keybind::format_display)
    }

    /// Returns the display string of the currently tracked toggle-replay keybind, if any.
    pub fn active_toggle_display(&self) -> Option<String> {
        self.active_toggle.as_ref().map(Keybind::format_display)
    }

    /// Re-registers all currently tracked keybinds (used after Hyprland `configreloaded>>`).
    pub fn reapply_all(&self) -> Result<(), String> {
        let Some(client) = &self.client else {
            return Ok(());
        };

        let mut errors = Vec::new();
        if let Some(save_kb) = &self.active_save {
            let cmd = self.bind_command("clip");
            if let Err(err) = client.register_exec_bind(save_kb, &cmd) {
                errors.push(format!(
                    "failed to reapply save keybind {}: {err}",
                    save_kb.format_display()
                ));
            }
        }

        if let Some(toggle_kb) = &self.active_toggle {
            let cmd = self.bind_command("toggle");
            if let Err(err) = client.register_exec_bind(toggle_kb, &cmd) {
                errors.push(format!(
                    "failed to reapply toggle keybind {}: {err}",
                    toggle_kb.format_display()
                ));
            }
        }

        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    }

    /// Best-effort unregisters all active Trophy keybinds from Hyprland.
    pub fn unbind_all(&mut self) {
        let save_kb = self.active_save.take();
        let toggle_kb = self.active_toggle.take();
        let Some(client) = &self.client else {
            return;
        };

        for (label, kb) in [("save", save_kb), ("toggle", toggle_kb)] {
            if let Some(kb) = kb {
                if let Err(err) = client.unregister_bind(&kb) {
                    eprintln!(
                        "trophy-daemon: failed to unbind {label} keybind {}: {err}",
                        kb.format_display()
                    );
                }
            }
        }
    }

    fn bind_command(&self, subcommand: &str) -> String {
        format!("{} {subcommand}", format_exe_arg(&self.trophy_exe))
    }
}

/// Listens on Hyprland's `.socket2.sock` and invokes `on_reload` for `configreloaded>>` events.
pub fn spawn_reload_listener(
    event_sock: PathBuf,
    on_reload: impl Fn() + Send + 'static,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut backoff = INITIAL_RECONNECT_BACKOFF;
        loop {
            match UnixStream::connect(&event_sock).await {
                Ok(stream) => {
                    backoff = INITIAL_RECONNECT_BACKOFF;
                    let mut reader = BufReader::new(stream);
                    let mut line = Vec::new();
                    loop {
                        line.clear();
                        match reader.read_until(b'\n', &mut line).await {
                            Ok(0) => break,
                            Ok(_) => {
                                if line.starts_with(RELOAD_PREFIX) {
                                    on_reload();
                                }
                            }
                            Err(_) => break,
                        }
                    }
                }
                Err(_) => {
                    backoff = (backoff * 2).min(MAX_RECONNECT_BACKOFF);
                }
            }
            tokio::time::sleep(backoff).await;
        }
    })
}

fn parse_optional_keybind(raw: &str, label: &str) -> Result<Option<Keybind>, String> {
    if raw.trim().is_empty() {
        Ok(None)
    } else {
        parse_keybind(raw)
            .map(Some)
            .map_err(|err| format!("invalid {label} keybind: {err}"))
    }
}

fn format_exe_arg(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let is_safe = !raw.is_empty()
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'-' | b'.' | b'+'));
    if is_safe {
        raw.into_owned()
    } else {
        format!("'{}'", raw.replace('\'', "'\\''"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::os::unix::net::UnixListener;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread;
    use tokio::io::AsyncWriteExt;
    use tokio::net::UnixListener as TokioUnixListener;

    #[test]
    fn keybind_manager_unbinds_old_and_reapplies_on_reload() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cmd_sock = dir.path().join(".socket.sock");
        let event_sock = dir.path().join(".socket2.sock");
        let listener = UnixListener::bind(&cmd_sock).expect("bind mock socket");

        let commands = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&commands);
        let server = thread::spawn(move || {
            for stream in listener.incoming().take(8) {
                let mut stream = stream.expect("accept");
                let mut cmd = String::new();
                stream.read_to_string(&mut cmd).expect("read command");
                recorded.lock().expect("lock commands").push(cmd);
                stream.write_all(b"ok\n").expect("write ok");
            }
        });

        let client = HyprlandClient::with_sockets(cmd_sock, event_sock);
        let mut mgr = KeybindManager::new(Some(client), PathBuf::from("/usr/bin/trophy"));

        let mut settings = AppSettings {
            save_clip_keybind: "Alt+F10".to_string(),
            toggle_replay_keybind: "Ctrl+Shift+F8".to_string(),
            ..AppSettings::default()
        };
        mgr.sync(&settings).expect("initial sync");

        settings.save_clip_keybind = "Ctrl+Shift+F9".to_string();
        mgr.sync(&settings).expect("rebind sync");

        mgr.reapply_all().expect("reapply_all");
        mgr.unbind_all();

        server.join().expect("mock hyprland server thread");
        let captured = commands.lock().expect("lock commands").clone();
        assert_eq!(
            captured,
            vec![
                r#"/eval hl.bind("ALT + F10", hl.dsp.exec_cmd("/usr/bin/trophy clip"))"#,
                r#"/eval hl.bind("CTRL + SHIFT + F8", hl.dsp.exec_cmd("/usr/bin/trophy toggle"))"#,
                r#"/eval hl.unbind("ALT + F10")"#,
                r#"/eval hl.bind("CTRL + SHIFT + F9", hl.dsp.exec_cmd("/usr/bin/trophy clip"))"#,
                r#"/eval hl.bind("CTRL + SHIFT + F9", hl.dsp.exec_cmd("/usr/bin/trophy clip"))"#,
                r#"/eval hl.bind("CTRL + SHIFT + F8", hl.dsp.exec_cmd("/usr/bin/trophy toggle"))"#,
                r#"/eval hl.unbind("CTRL + SHIFT + F9")"#,
                r#"/eval hl.unbind("CTRL + SHIFT + F8")"#,
            ]
        );
    }

    #[tokio::test]
    async fn reload_listener_triggers_on_configreloaded() {
        let dir = tempfile::tempdir().expect("tempdir");
        let event_sock = dir.path().join(".socket2.sock");
        let listener = TokioUnixListener::bind(&event_sock).expect("bind mock event socket");

        let count = Arc::new(AtomicUsize::new(0));
        let count_cb = Arc::clone(&count);
        let handle = spawn_reload_listener(event_sock, move || {
            count_cb.fetch_add(1, Ordering::SeqCst);
        });

        let (mut stream, _) = listener.accept().await.expect("accept event listener");
        stream
            .write_all(b"workspace>>2\nconfigreloaded>>\n")
            .await
            .expect("write events");
        stream.shutdown().await.expect("shutdown stream");
        drop(stream);

        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while count.load(Ordering::SeqCst) == 0 && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        // Give a brief window to ensure no duplicate callback fires.
        tokio::time::sleep(Duration::from_millis(100)).await;
        handle.abort();

        assert_eq!(count.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn keybind_manager_rejects_duplicate_and_invalid_without_unbinding() {
        let mut mgr = KeybindManager::new(None, PathBuf::from("/usr/bin/trophy"));
        let valid = AppSettings {
            save_clip_keybind: "Alt+F10".to_string(),
            toggle_replay_keybind: "Ctrl+Shift+F9".to_string(),
            ..AppSettings::default()
        };
        mgr.sync(&valid).expect("valid keybinds should succeed");

        let duplicate = AppSettings {
            save_clip_keybind: "Alt+F10".to_string(),
            toggle_replay_keybind: "alt+f10".to_string(),
            ..AppSettings::default()
        };
        assert!(mgr.sync(&duplicate).is_err());

        let invalid = AppSettings {
            save_clip_keybind: "Ctrl".to_string(),
            toggle_replay_keybind: "Ctrl+Shift+F9".to_string(),
            ..AppSettings::default()
        };
        assert!(mgr.sync(&invalid).is_err());
        assert_eq!(
            mgr.active_save.as_ref().map(Keybind::format_display),
            Some("Alt+F10".to_string())
        );
    }

    #[test]
    fn format_exe_arg_quotes_paths_with_spaces() {
        assert_eq!(
            format_exe_arg(Path::new("/usr/bin/trophy")),
            "/usr/bin/trophy"
        );
        assert_eq!(
            format_exe_arg(Path::new("/tmp/my trophy/trophy")),
            "'/tmp/my trophy/trophy'"
        );
        assert_eq!(
            format_exe_arg(Path::new("/tmp/it's/trophy")),
            "'/tmp/it'\\''s/trophy'"
        );
    }

    #[test]
    fn keybind_manager_retains_tracked_bind_when_unregister_fails() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cmd_sock = dir.path().join(".socket.sock");
        let event_sock = dir.path().join(".socket2.sock");
        let listener = UnixListener::bind(&cmd_sock).expect("bind mock socket");

        let commands = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&commands);
        let server = thread::spawn(move || {
            for (idx, stream) in listener.incoming().take(5).enumerate() {
                let mut stream = stream.expect("accept");
                let mut cmd = String::new();
                stream.read_to_string(&mut cmd).expect("read command");
                recorded.lock().expect("lock commands").push(cmd);
                let reply = if idx == 2 { b"unbind failed\n".as_slice() } else { b"ok\n".as_slice() };
                stream.write_all(reply).expect("write reply");
            }
        });

        let client = HyprlandClient::with_sockets(cmd_sock, event_sock);
        let mut mgr = KeybindManager::new(Some(client), PathBuf::from("/usr/bin/trophy"));

        let mut settings = AppSettings {
            save_clip_keybind: "Alt+F10".to_string(),
            toggle_replay_keybind: "Ctrl+Shift+F8".to_string(),
            ..AppSettings::default()
        };
        mgr.sync(&settings).expect("initial sync");

        settings.save_clip_keybind = "Ctrl+Shift+F9".to_string();
        let err = mgr.sync(&settings).expect_err("sync should report unbind error");
        assert!(err.contains("unbind failed"), "unexpected error: {err}");
        assert_eq!(mgr.active_save_display().as_deref(), Some("Alt+F10"));
        assert_eq!(mgr.active_toggle_display().as_deref(), Some("Ctrl+Shift+F8"));

        mgr.unbind_all();
        server.join().expect("mock hyprland server thread");

        let captured = commands.lock().expect("lock commands").clone();
        assert_eq!(
            captured,
            vec![
                r#"/eval hl.bind("ALT + F10", hl.dsp.exec_cmd("/usr/bin/trophy clip"))"#,
                r#"/eval hl.bind("CTRL + SHIFT + F8", hl.dsp.exec_cmd("/usr/bin/trophy toggle"))"#,
                r#"/eval hl.unbind("ALT + F10")"#,
                r#"/eval hl.unbind("ALT + F10")"#,
                r#"/eval hl.unbind("CTRL + SHIFT + F8")"#,
            ]
        );
    }

    #[test]
    fn keybind_manager_clears_keybinds_cleanly_without_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cmd_sock = dir.path().join(".socket.sock");
        let event_sock = dir.path().join(".socket2.sock");
        let listener = UnixListener::bind(&cmd_sock).expect("bind mock socket");

        let commands = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&commands);
        let server = thread::spawn(move || {
            for stream in listener.incoming().take(4) {
                let mut stream = stream.expect("accept");
                let mut cmd = String::new();
                stream.read_to_string(&mut cmd).expect("read command");
                recorded.lock().expect("lock commands").push(cmd);
                stream.write_all(b"ok\n").expect("write ok");
            }
        });

        let client = HyprlandClient::with_sockets(cmd_sock, event_sock);
        let mut mgr = KeybindManager::new(Some(client), PathBuf::from("/usr/bin/trophy"));

        let mut settings = AppSettings {
            save_clip_keybind: "Alt+F10".to_string(),
            toggle_replay_keybind: "Ctrl+Shift+F9".to_string(),
            ..AppSettings::default()
        };
        mgr.sync(&settings).expect("initial sync");
        assert_eq!(mgr.active_save_display().as_deref(), Some("Alt+F10"));
        assert_eq!(mgr.active_toggle_display().as_deref(), Some("Ctrl+Shift+F9"));

        // Clearing one slot unbinds only that slot.
        settings.save_clip_keybind = String::new();
        mgr.sync(&settings).expect("clear save keybind");
        assert_eq!(mgr.active_save_display(), None);
        assert_eq!(mgr.active_toggle_display().as_deref(), Some("Ctrl+Shift+F9"));

        // Clearing both slots (including whitespace) skips duplicate check and unbinds remaining.
        settings.save_clip_keybind = "   ".to_string();
        settings.toggle_replay_keybind = String::new();
        mgr.sync(&settings).expect("clear both keybinds");
        assert_eq!(mgr.active_save_display(), None);
        assert_eq!(mgr.active_toggle_display(), None);

        server.join().expect("mock hyprland server thread");
        let captured = commands.lock().expect("lock commands").clone();
        assert_eq!(
            captured,
            vec![
                r#"/eval hl.bind("ALT + F10", hl.dsp.exec_cmd("/usr/bin/trophy clip"))"#,
                r#"/eval hl.bind("CTRL + SHIFT + F9", hl.dsp.exec_cmd("/usr/bin/trophy toggle"))"#,
                r#"/eval hl.unbind("ALT + F10")"#,
                r#"/eval hl.unbind("CTRL + SHIFT + F9")"#,
            ]
        );
    }

    #[test]
    fn keybind_manager_restores_previous_bind_when_new_bind_fails() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cmd_sock = dir.path().join(".socket.sock");
        let event_sock = dir.path().join(".socket2.sock");
        let listener = UnixListener::bind(&cmd_sock).expect("bind mock socket");

        let commands = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&commands);
        let server = thread::spawn(move || {
            for (idx, stream) in listener.incoming().take(4).enumerate() {
                let mut stream = stream.expect("accept");
                let mut cmd = String::new();
                stream.read_to_string(&mut cmd).expect("read command");
                recorded.lock().expect("lock commands").push(cmd);
                let reply = if idx == 2 {
                    b"Unknown key\n".as_slice()
                } else {
                    b"ok\n".as_slice()
                };
                stream.write_all(reply).expect("write reply");
            }
        });

        let client = HyprlandClient::with_sockets(cmd_sock, event_sock);
        let mut mgr = KeybindManager::new(Some(client), PathBuf::from("/usr/bin/trophy"));

        let mut settings = AppSettings {
            save_clip_keybind: "Alt+F10".to_string(),
            toggle_replay_keybind: String::new(),
            ..AppSettings::default()
        };
        mgr.sync(&settings).expect("initial sync");

        settings.save_clip_keybind = "Alt+BadKey".to_string();
        let err = mgr.sync(&settings).expect_err("expected bind failure");
        assert!(err.contains("Unknown key"), "unexpected error: {err}");
        assert_eq!(mgr.active_save_display().as_deref(), Some("Alt+F10"));

        server.join().expect("mock hyprland server thread");
        let captured = commands.lock().expect("lock commands").clone();
        assert_eq!(
            captured,
            vec![
                r#"/eval hl.bind("ALT + F10", hl.dsp.exec_cmd("/usr/bin/trophy clip"))"#,
                r#"/eval hl.unbind("ALT + F10")"#,
                r#"/eval hl.bind("ALT + BadKey", hl.dsp.exec_cmd("/usr/bin/trophy clip"))"#,
                r#"/eval hl.bind("ALT + F10", hl.dsp.exec_cmd("/usr/bin/trophy clip"))"#,
            ]
        );
    }
}
