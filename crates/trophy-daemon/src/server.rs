use std::collections::HashSet;
use std::fs::{File, OpenOptions};
use std::io::ErrorKind;
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc as std_mpsc, Arc, Mutex};
use std::thread;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::signal::unix::{signal, SignalKind};
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use trophy_core::db::Database;
use trophy_core::hyprland::HyprlandClient;
use trophy_core::ipc::{decode_line, encode_line, DaemonEvent, DaemonRequest, DaemonResponse, DaemonStatus};
use trophy_core::models::{AppSettings, CompressionStatus};
use trophy_core::paths::{expand_tilde, TrophyPaths};

use crate::ingest;
use crate::jobs::{self, JobCommand, JobHandle};
use crate::keybinds::{self, KeybindManager};
use crate::preflight;
use crate::recorder::GsrSupervisor;
use crate::tray::{self, TrayAction};

const EVENT_CHANNEL_CAPACITY: usize = 256;
const REPLAY_POLL_INTERVAL: Duration = Duration::from_secs(2);
const SAVE_WAIT_TIMEOUT: Duration = Duration::from_secs(45);
const IDLE_INCOMING_SWEEP_INTERVAL: Duration = Duration::from_secs(30);
const IDLE_INCOMING_MIN_AGE: Duration = Duration::from_secs(30);

#[derive(Debug, Clone)]
struct DaemonOptions {
    enable_preflight: bool,
    enable_hyprland: bool,
    enable_tray: bool,
    hyprland_override: Option<HyprlandClient>,
}

impl Default for DaemonOptions {
    fn default() -> Self {
        Self {
            enable_preflight: true,
            enable_hyprland: true,
            enable_tray: true,
            hyprland_override: None,
        }
    }
}

enum DaemonMsg {
    Request {
        req: DaemonRequest,
        reply: oneshot::Sender<DaemonResponse>,
    },
    Tray(TrayAction),
    HyprlandReload,
    PollRecorder,
    RefreshStatus,
    SaveFailed(String),
    Shutdown,
}

struct PendingSave {
    incoming_dir: PathBuf,
    known_files: HashSet<PathBuf>,
    game_name: String,
    window_title: Option<String>,
    settings: AppSettings,
}

struct DaemonState {
    db: Arc<Mutex<Database>>,
    settings: AppSettings,
    recorder: Arc<Mutex<GsrSupervisor>>,
    keybinds: Arc<Mutex<KeybindManager>>,
    hyprland: Option<HyprlandClient>,
    job_handle: JobHandle,
    ingest_tx: Option<std_mpsc::Sender<PendingSave>>,
    event_tx: broadcast::Sender<DaemonEvent>,
    status_tx: watch::Sender<DaemonStatus>,
    replay_active: bool,
    effective_save_keybind: String,
    effective_toggle_keybind: String,
    missing_deps: Vec<String>,
    preflight_error: Option<String>,
    keybind_error: Option<String>,
    runtime_error: Option<String>,
}

/// Runs the Trophy daemon socket server, recorder supervisor, job worker, keybinds, and tray.
pub async fn run_daemon(paths: TrophyPaths) -> Result<()> {
    run_daemon_with_options(paths, DaemonOptions::default()).await
}

async fn run_daemon_with_options(paths: TrophyPaths, options: DaemonOptions) -> Result<()> {
    std::fs::create_dir_all(&paths.runtime_dir).with_context(|| {
        format!(
            "failed to create runtime directory {}",
            paths.runtime_dir.display()
        )
    })?;
    std::fs::create_dir_all(&paths.data_dir).with_context(|| {
        format!(
            "failed to create data directory {}",
            paths.data_dir.display()
        )
    })?;

    let _lock_file = acquire_instance_lock(&paths.lock_path())?;
    let socket_path = paths.socket_path();
    remove_file_if_present(&socket_path).with_context(|| {
        format!(
            "failed to remove stale socket at {}",
            socket_path.display()
        )
    })?;

    let listener = UnixListener::bind(&socket_path)
        .with_context(|| format!("failed to bind daemon socket at {}", socket_path.display()))?;
    let _ = std::fs::set_permissions(&socket_path, std::fs::Permissions::from_mode(0o600));

    let db = Arc::new(Mutex::new(Database::open(&paths.db_path())?));
    let settings = db
        .lock()
        .expect("database mutex poisoned")
        .load_settings()?;

    let mut runtime_error = None;
    let clips_dir = expand_tilde(&settings.clips_dir);
    let incoming_dir = clips_dir.join(".incoming");
    if let Err(err) = std::fs::create_dir_all(&incoming_dir) {
        let msg = format!(
            "failed to create clips incoming directory {}: {err}",
            incoming_dir.display()
        );
        eprintln!("trophy-daemon: {msg}");
        runtime_error = Some(msg);
    }

    let (missing_deps, preflight_error) = if options.enable_preflight {
        let report = tokio::task::spawn_blocking(preflight::run_preflight)
            .await
            .context("preflight task failed")?;
        (report.missing_items(), report.install_hint)
    } else {
        (Vec::new(), None)
    };

    let recovered = {
        let db_guard = db.lock().expect("database mutex poisoned");
        jobs::recover_interrupted_jobs(&db_guard, &clips_dir)?
    };
    if !recovered.is_empty() {
        eprintln!(
            "trophy-daemon: recovered {} interrupted compression job(s)",
            recovered.len()
        );
    }

    let (event_tx, _) = broadcast::channel(EVENT_CHANNEL_CAPACITY);
    if !missing_deps.is_empty() {
        let _ = event_tx.send(DaemonEvent::PreflightError {
            missing: missing_deps.clone(),
        });
    }

    let job_handle = jobs::spawn_job_worker(Arc::clone(&db), event_tx.clone());
    let db_for_incoming = Arc::clone(&db);
    let settings_for_incoming = settings.clone();
    let incoming_for_startup = incoming_dir.clone();
    if let Ok(report) = tokio::task::spawn_blocking(move || {
        ingest::recover_incoming_clips(
            &db_for_incoming,
            &settings_for_incoming,
            &incoming_for_startup,
        )
    })
    .await
    {
        finalize_recovered_incoming_clips(&db, &job_handle, &event_tx, &settings, &report);
    }

    let (msg_tx, mut msg_rx) = mpsc::unbounded_channel();
    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    let ingest_shutdown = Arc::new(AtomicBool::new(false));
    let (ingest_tx, ingest_join_handle) = spawn_ingest_worker(
        Arc::clone(&db),
        event_tx.clone(),
        job_handle.clone(),
        msg_tx.clone(),
        Arc::clone(&ingest_shutdown),
    );

    let hyprland = if let Some(client) = options.hyprland_override {
        Some(client)
    } else if options.enable_hyprland {
        match HyprlandClient::from_env() {
            Ok(client) => Some(client),
            Err(err) => {
                eprintln!("trophy-daemon: Hyprland IPC unavailable: {err}");
                None
            }
        }
    } else {
        None
    };

    let hyprland_connected = hyprland.is_some();
    let trophy_exe = resolve_keybind_executable(
        std::env::var_os("APPIMAGE").as_deref(),
        std::env::current_exe().ok(),
    );
    let keybinds = Arc::new(Mutex::new(KeybindManager::new(hyprland.clone(), trophy_exe)));
    let (keybind_error, effective_save_keybind, effective_toggle_keybind) = {
        let keybinds_init = Arc::clone(&keybinds);
        let settings_init = settings.clone();
        match tokio::task::spawn_blocking(move || {
            let mut mgr = keybinds_init.lock().expect("keybinds mutex poisoned");
            let res = mgr.sync(&settings_init);
            (
                res,
                mgr.active_save_display(),
                mgr.active_toggle_display(),
                mgr.has_client(),
            )
        })
        .await
        {
            Ok((Ok(()), save_disp, toggle_disp, has_client)) => (
                None,
                resolve_keybind_display(save_disp, has_client, &settings.save_clip_keybind),
                resolve_keybind_display(toggle_disp, has_client, &settings.toggle_replay_keybind),
            ),
            Ok((Err(msg), save_disp, toggle_disp, has_client)) => {
                eprintln!("trophy-daemon: {msg}");
                let _ = event_tx.send(DaemonEvent::KeybindError {
                    message: msg.clone(),
                });
                (
                    Some(msg),
                    resolve_keybind_display(save_disp, has_client, &settings.save_clip_keybind),
                    resolve_keybind_display(
                        toggle_disp,
                        has_client,
                        &settings.toggle_replay_keybind,
                    ),
                )
            }
            Err(err) => {
                let msg = format!("keybind sync task failed: {err}");
                eprintln!("trophy-daemon: {msg}");
                (
                    Some(msg),
                    resolve_keybind_display(None, hyprland_connected, &settings.save_clip_keybind),
                    resolve_keybind_display(
                        None,
                        hyprland_connected,
                        &settings.toggle_replay_keybind,
                    ),
                )
            }
        }
    };

    let reload_handle = hyprland.as_ref().map(|client| {
        let reload_tx = msg_tx.clone();
        keybinds::spawn_reload_listener(client.event_socket().clone(), move || {
            let _ = reload_tx.send(DaemonMsg::HyprlandReload);
        })
    });

    let recorder = Arc::new(Mutex::new(GsrSupervisor::new()));
    let initial_status = DaemonStatus {
        replay_active: false,
        replay_length_secs: settings.replay_length_secs,
        encoder: settings.encoder,
        separate_audio_tracks: settings.separate_audio_tracks,
        audio_codec: settings.audio_codec.clone(),
        save_clip_keybind: effective_save_keybind.clone(),
        toggle_replay_keybind: effective_toggle_keybind.clone(),
        last_error: combine_last_error(&runtime_error, &keybind_error, &preflight_error),
        missing_deps: missing_deps.clone(),
        compressing_count: count_compressing_clips(&db),
    };
    let (status_tx, status_rx) = watch::channel(initial_status);

    let tray_handle = if options.enable_tray {
        let (tray_action_tx, mut tray_action_rx) = mpsc::unbounded_channel();
        let tray_msg_tx = msg_tx.clone();
        tokio::spawn(async move {
            while let Some(action) = tray_action_rx.recv().await {
                if tray_msg_tx.send(DaemonMsg::Tray(action)).is_err() {
                    break;
                }
            }
        });
        match tray::spawn_tray(status_rx.clone(), tray_action_tx).await {
            Ok(handle) => Some(handle),
            Err(err) => {
                eprintln!("trophy-daemon: continuing without system tray: {err}");
                None
            }
        }
    } else {
        None
    };

    let mut state = DaemonState {
        db,
        settings,
        recorder,
        keybinds,
        hyprland,
        job_handle,
        ingest_tx: Some(ingest_tx),
        event_tx: event_tx.clone(),
        status_tx,
        replay_active: false,
        effective_save_keybind,
        effective_toggle_keybind,
        missing_deps,
        preflight_error,
        keybind_error,
        runtime_error,
    };

    if state.settings.start_replay_on_launch
        && !state
            .missing_deps
            .iter()
            .any(|dep| dep == "gpu-screen-recorder")
    {
        if let Err(err) = state.start_replay().await {
            eprintln!("trophy-daemon: failed to auto-start replay: {err}");
        }
    }

    let status_event_task = spawn_status_refresh_task(event_tx.subscribe(), msg_tx.clone());
    let poll_task = spawn_recorder_poll_task(msg_tx.clone());
    let signal_task = spawn_signal_task(msg_tx.clone());
    let accept_task = spawn_accept_task(listener, msg_tx.clone(), event_tx.clone(), shutdown_rx);

    while let Some(msg) = msg_rx.recv().await {
        match msg {
            DaemonMsg::Request { req, reply } => {
                let is_shutdown = matches!(req, DaemonRequest::Shutdown);
                let resp = state.handle_request(req).await;
                let _ = reply.send(resp);
                if is_shutdown {
                    break;
                }
            }
            DaemonMsg::Tray(action) => match action {
                TrayAction::OpenUi => {
                    if let Err(err) = spawn_ui() {
                        state.set_runtime_error(Some(err.to_string()));
                    }
                }
                TrayAction::ToggleReplay => {
                    let _ = state.toggle_replay().await;
                }
                TrayAction::SaveClip => {
                    let _ = state.save_clip().await;
                }
                TrayAction::Quit => break,
            },
            DaemonMsg::HyprlandReload => {
                let keybinds = Arc::clone(&state.keybinds);
                let res = tokio::task::spawn_blocking(move || {
                    keybinds
                        .lock()
                        .expect("keybinds mutex poisoned")
                        .reapply_all()
                })
                .await;
                match res {
                    Ok(Ok(())) => {
                        state.keybind_error = None;
                        state.publish_status();
                    }
                    Ok(Err(message)) => {
                        eprintln!("trophy-daemon: {message}");
                        state.keybind_error = Some(message.clone());
                        let _ = state.event_tx.send(DaemonEvent::KeybindError { message });
                        state.publish_status();
                    }
                    Err(err) => {
                        let message = format!("keybind reload task failed: {err}");
                        eprintln!("trophy-daemon: {message}");
                        state.keybind_error = Some(message);
                        state.publish_status();
                    }
                }
            }
            DaemonMsg::PollRecorder => {
                state.poll_recorder_state().await;
            }
            DaemonMsg::RefreshStatus => {
                state.publish_status();
            }
            DaemonMsg::SaveFailed(message) => {
                eprintln!("trophy-daemon: clip save failed: {message}");
                state.set_runtime_error(Some(message));
            }
            DaemonMsg::Shutdown => break,
        }
    }

    let _ = shutdown_tx.send(true);
    accept_task.abort();
    signal_task.abort();
    poll_task.abort();
    status_event_task.abort();
    if let Some(handle) = reload_handle {
        handle.abort();
    }
    if let Some(handle) = tray_handle {
        handle.shutdown().await;
    }

    let keybinds = Arc::clone(&state.keybinds);
    let _ = tokio::task::spawn_blocking(move || {
        keybinds
            .lock()
            .expect("keybinds mutex poisoned")
            .unbind_all();
    })
    .await;

    ingest_shutdown.store(true, Ordering::Relaxed);
    let recorder = Arc::clone(&state.recorder);
    let _ = tokio::task::spawn_blocking(move || {
        let _ = recorder.lock().expect("recorder mutex poisoned").stop();
    })
    .await;

    drop(state.ingest_tx.take());
    let _ = tokio::task::spawn_blocking(move || {
        let _ = ingest_join_handle.join();
    })
    .await;

    let job_handle = state.job_handle.clone();
    let _ = tokio::task::spawn_blocking(move || {
        job_handle.join();
    })
    .await;

    let _ = remove_file_if_present(&socket_path);
    Ok(())
}

impl DaemonState {
    fn build_status(&self) -> DaemonStatus {
        DaemonStatus {
            replay_active: self.replay_active,
            replay_length_secs: self.settings.replay_length_secs,
            encoder: self.settings.encoder,
            separate_audio_tracks: self.settings.separate_audio_tracks,
            audio_codec: self.settings.audio_codec.clone(),
            save_clip_keybind: self.effective_save_keybind.clone(),
            toggle_replay_keybind: self.effective_toggle_keybind.clone(),
            last_error: combine_last_error(
                &self.runtime_error,
                &self.keybind_error,
                &self.preflight_error,
            ),
            missing_deps: self.missing_deps.clone(),
            compressing_count: count_compressing_clips(&self.db),
        }
    }

    fn publish_status(&self) {
        let next = self.build_status();
        if *self.status_tx.borrow() != next {
            let _ = self.status_tx.send(next.clone());
            let _ = self.event_tx.send(DaemonEvent::StatusChanged(next));
        }
    }

    fn set_runtime_error(&mut self, error: Option<String>) {
        self.runtime_error = error;
        self.publish_status();
    }

    async fn handle_request(&mut self, req: DaemonRequest) -> DaemonResponse {
        match req {
            DaemonRequest::GetStatus => DaemonResponse::Status(self.build_status()),
            DaemonRequest::StartReplay => match self.start_replay().await {
                Ok(()) => DaemonResponse::Ok,
                Err(err) => DaemonResponse::Error(err),
            },
            DaemonRequest::StopReplay => match self.stop_replay().await {
                Ok(()) => DaemonResponse::Ok,
                Err(err) => DaemonResponse::Error(err),
            },
            DaemonRequest::ToggleReplay => match self.toggle_replay().await {
                Ok(()) => DaemonResponse::Ok,
                Err(err) => DaemonResponse::Error(err),
            },
            DaemonRequest::SaveClip => match self.save_clip().await {
                Ok(()) => DaemonResponse::Ok,
                Err(err) => DaemonResponse::Error(err),
            },
            DaemonRequest::ReloadSettings => match self.reload_settings().await {
                Ok(()) => DaemonResponse::Ok,
                Err(err) => DaemonResponse::Error(err),
            },
            DaemonRequest::SetOpenClip { clip_id } => {
                self.send_job(JobCommand::SetOpenClip { clip_id })
            }
            DaemonRequest::ApplyTrim {
                clip_id,
                start_secs,
                end_secs,
            } => {
                if !start_secs.is_finite()
                    || !end_secs.is_finite()
                    || start_secs < 0.0
                    || end_secs <= start_secs
                {
                    return DaemonResponse::Error(format!(
                        "invalid trim range: {start_secs}..{end_secs}"
                    ));
                }
                self.send_job(JobCommand::ApplyTrim {
                    clip_id,
                    start_secs,
                    end_secs,
                })
            }
            DaemonRequest::RecompressClip { clip_id } => {
                match queue_compression(&self.db, &self.job_handle, &self.event_tx, clip_id, None) {
                    Ok(()) => {
                        self.publish_status();
                        DaemonResponse::Ok
                    }
                    Err(err) => DaemonResponse::Error(err),
                }
            }
            DaemonRequest::DeleteClip { clip_id } => {
                self.send_job(JobCommand::DeleteClip { clip_id })
            }
            DaemonRequest::RunPrune => self.send_job(JobCommand::RunPrune),
            DaemonRequest::OpenUi => match spawn_ui() {
                Ok(()) => DaemonResponse::Ok,
                Err(err) => {
                    let msg = err.to_string();
                    self.set_runtime_error(Some(msg.clone()));
                    DaemonResponse::Error(msg)
                }
            },
            DaemonRequest::SubscribeEvents => {
                DaemonResponse::Error("SubscribeEvents must be handled on the stream".to_string())
            }
            DaemonRequest::Shutdown => DaemonResponse::Ok,
        }
    }

    fn send_job(&mut self, cmd: JobCommand) -> DaemonResponse {
        match self.job_handle.send(cmd) {
            Ok(()) => {
                self.publish_status();
                DaemonResponse::Ok
            }
            Err(err) => DaemonResponse::Error(err.to_string()),
        }
    }

    async fn start_replay(&mut self) -> std::result::Result<(), String> {
        let settings = self.settings.clone();
        let incoming_dir = expand_tilde(&settings.clips_dir).join(".incoming");
        let recorder = Arc::clone(&self.recorder);

        let res = tokio::task::spawn_blocking(move || {
            let mut sup = recorder.lock().expect("recorder mutex poisoned");
            sup.start(&settings, &incoming_dir)?;
            Ok::<bool, anyhow::Error>(sup.is_running())
        })
        .await
        .map_err(|err| format!("start replay task failed: {err}"))?;

        match res {
            Ok(running) => {
                self.replay_active = running;
                self.runtime_error = None;
                self.publish_status();
                Ok(())
            }
            Err(err) => {
                let msg = err.to_string();
                self.replay_active = false;
                self.set_runtime_error(Some(msg.clone()));
                Err(msg)
            }
        }
    }

    async fn stop_replay(&mut self) -> std::result::Result<(), String> {
        let recorder = Arc::clone(&self.recorder);
        let res = tokio::task::spawn_blocking(move || {
            let mut sup = recorder.lock().expect("recorder mutex poisoned");
            sup.stop()
        })
        .await
        .map_err(|err| format!("stop replay task failed: {err}"))?;

        self.replay_active = false;
        match res {
            Ok(()) => {
                self.runtime_error = None;
                self.publish_status();
                Ok(())
            }
            Err(err) => {
                let msg = err.to_string();
                self.set_runtime_error(Some(msg.clone()));
                Err(msg)
            }
        }
    }

    async fn toggle_replay(&mut self) -> std::result::Result<(), String> {
        self.poll_recorder_state().await;
        if self.replay_active {
            self.stop_replay().await
        } else {
            self.start_replay().await
        }
    }

    async fn save_clip(&mut self) -> std::result::Result<(), String> {
        self.poll_recorder_state().await;
        if !self.replay_active {
            let msg = "cannot save clip: replay buffer is not active".to_string();
            self.set_runtime_error(Some(msg.clone()));
            return Err(msg);
        }

        // Capture the focused game window before signaling GSR to flush the replay buffer.
        let hyprland = self.hyprland.clone();
        let (game_name, window_title) = tokio::task::spawn_blocking(move || {
            let Some(client) = hyprland else {
                return ("Desktop".to_string(), None);
            };
            match client.active_window() {
                Ok(active) => {
                    let title = Some(active.title).filter(|s| !s.trim().is_empty());
                    (active.display_game_name, title)
                }
                Err(err) => {
                    eprintln!("trophy-daemon: failed to query active window: {err}");
                    ("Desktop".to_string(), None)
                }
            }
        })
        .await
        .unwrap_or_else(|_| ("Desktop".to_string(), None));

        let settings = self.settings.clone();
        let incoming_dir = expand_tilde(&settings.clips_dir).join(".incoming");
        let known_files = snapshot_mkv_files(&incoming_dir);

        let recorder = Arc::clone(&self.recorder);
        let save_res = tokio::task::spawn_blocking(move || {
            let mut sup = recorder.lock().expect("recorder mutex poisoned");
            sup.save_replay()
        })
        .await
        .map_err(|err| format!("save replay task failed: {err}"))?;

        if let Err(err) = save_res {
            let msg = err.to_string();
            self.poll_recorder_state().await;
            self.set_runtime_error(Some(msg.clone()));
            return Err(msg);
        }

        self.runtime_error = None;
        self.publish_status();

        let notify_game_name = game_name.clone();
        let notify_duration_secs = f64::from(settings.replay_length_secs);
        let notify_on_save = settings.notify_on_save;
        let chime_on_save = settings.chime_on_save;

        let Some(ingest_tx) = self.ingest_tx.as_ref() else {
            return Err("clip ingest worker is not running".to_string());
        };
        ingest_tx
            .send(PendingSave {
                incoming_dir,
                known_files,
                game_name,
                window_title,
                settings,
            })
            .map_err(|_| "clip ingest worker is not running".to_string())?;

        // Fire confirmation immediately after GSR accepts SIGUSR1 rather than waiting for flush/probe/thumbnail.
        ingest::notify_clip_saved(
            &notify_game_name,
            notify_duration_secs,
            notify_on_save,
            chime_on_save,
            &self.settings.notification_sound_id,
            self.settings.notification_volume,
            &self.settings.custom_sounds,
        );
        Ok(())
    }

    async fn reload_settings(&mut self) -> std::result::Result<(), String> {
        let next_settings = self
            .db
            .lock()
            .expect("database mutex poisoned")
            .load_settings()
            .map_err(|err| format!("failed to reload settings: {err}"))?;

        let incoming_dir = expand_tilde(&next_settings.clips_dir).join(".incoming");
        if let Err(err) = std::fs::create_dir_all(&incoming_dir) {
            let msg = format!(
                "failed to create clips incoming directory {}: {err}",
                incoming_dir.display()
            );
            self.set_runtime_error(Some(msg.clone()));
            return Err(msg);
        }

        let prev_settings = self.settings.clone();
        let keybinds = Arc::clone(&self.keybinds);
        let settings_for_kb = next_settings.clone();
        let (kb_res, save_disp, toggle_disp, has_client) = tokio::task::spawn_blocking(move || {
            let mut mgr = keybinds.lock().expect("keybinds mutex poisoned");
            let res = mgr.sync(&settings_for_kb);
            (
                res,
                mgr.active_save_display(),
                mgr.active_toggle_display(),
                mgr.has_client(),
            )
        })
        .await
        .map_err(|err| format!("keybind sync task failed: {err}"))?;

        let mut committed_settings = next_settings.clone();
        let mut error = None;
        match kb_res {
            Ok(()) => {
                self.keybind_error = None;
                self.effective_save_keybind = resolve_keybind_display(
                    save_disp,
                    has_client,
                    &next_settings.save_clip_keybind,
                );
                self.effective_toggle_keybind = resolve_keybind_display(
                    toggle_disp,
                    has_client,
                    &next_settings.toggle_replay_keybind,
                );
            }
            Err(message) => {
                eprintln!("trophy-daemon: {message}");
                self.keybind_error = Some(message.clone());
                let _ = self.event_tx.send(DaemonEvent::KeybindError {
                    message: message.clone(),
                });
                self.effective_save_keybind =
                    resolve_keybind_display(save_disp, has_client, &self.effective_save_keybind);
                self.effective_toggle_keybind = resolve_keybind_display(
                    toggle_disp,
                    has_client,
                    &self.effective_toggle_keybind,
                );
                committed_settings.save_clip_keybind = self.effective_save_keybind.clone();
                committed_settings.toggle_replay_keybind = self.effective_toggle_keybind.clone();
                let _ = self
                    .db
                    .lock()
                    .expect("database mutex poisoned")
                    .save_settings(&committed_settings);
                error = Some(message);
            }
        }
        self.settings = committed_settings;

        if self.replay_active && recording_settings_changed(&prev_settings, &self.settings) {
            if let Err(err) = self.stop_replay().await {
                error.get_or_insert(err);
            } else if let Err(err) = self.start_replay().await {
                error.get_or_insert(err);
            }
        }

        self.publish_status();
        match error {
            Some(msg) => Err(msg),
            None => Ok(()),
        }
    }

    async fn poll_recorder_state(&mut self) {
        let recorder = Arc::clone(&self.recorder);
        let Ok((running, last_err)) = tokio::task::spawn_blocking(move || {
            let mut sup = recorder.lock().expect("recorder mutex poisoned");
            let running = sup.is_running();
            let last_err = sup.last_error().map(str::to_string);
            (running, last_err)
        })
        .await
        else {
            return;
        };

        let mut changed = false;
        if self.replay_active != running {
            self.replay_active = running;
            changed = true;
            if !running && last_err.is_some() {
                self.runtime_error = last_err;
            }
        }
        if changed {
            self.publish_status();
        }
    }
}

fn spawn_accept_task(
    listener: UnixListener,
    msg_tx: mpsc::UnboundedSender<DaemonMsg>,
    event_tx: broadcast::Sender<DaemonEvent>,
    mut shutdown_rx: watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            tokio::select! {
                changed = shutdown_rx.changed() => {
                    if changed.is_err() || *shutdown_rx.borrow() {
                        break;
                    }
                }
                accepted = listener.accept() => {
                    match accepted {
                        Ok((stream, _)) => {
                            let client_msg_tx = msg_tx.clone();
                            let client_event_tx = event_tx.clone();
                            let client_shutdown_rx = shutdown_rx.clone();
                            tokio::spawn(handle_client(
                                stream,
                                client_msg_tx,
                                client_event_tx,
                                client_shutdown_rx,
                            ));
                        }
                        Err(err) => {
                            eprintln!("trophy-daemon: failed to accept socket connection: {err}");
                        }
                    }
                }
            }
        }
    })
}

async fn handle_client(
    stream: UnixStream,
    msg_tx: mpsc::UnboundedSender<DaemonMsg>,
    event_tx: broadcast::Sender<DaemonEvent>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    let mut line = String::new();

    loop {
        line.clear();
        let bytes_read = match reader.read_line(&mut line).await {
            Ok(n) => n,
            Err(_) => break,
        };
        if bytes_read == 0 {
            break;
        }

        let req = match decode_line::<DaemonRequest>(&line) {
            Ok(req) => req,
            Err(err) => {
                if write_json_line(&mut write_half, &DaemonResponse::Error(err.to_string()))
                    .await
                    .is_err()
                {
                    break;
                }
                continue;
            }
        };

        if matches!(req, DaemonRequest::SubscribeEvents) {
            let mut rx = event_tx.subscribe();
            if write_json_line(&mut write_half, &DaemonResponse::Ok)
                .await
                .is_err()
            {
                break;
            }
            loop {
                tokio::select! {
                    changed = shutdown_rx.changed() => {
                        if changed.is_err() || *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    event = rx.recv() => {
                        match event {
                            Ok(event) => {
                                if write_json_line(&mut write_half, &event).await.is_err() {
                                    break;
                                }
                            }
                            Err(broadcast::error::RecvError::Lagged(_)) => continue,
                            Err(broadcast::error::RecvError::Closed) => break,
                        }
                    }
                }
            }
            break;
        }

        let is_shutdown = matches!(req, DaemonRequest::Shutdown);
        let (reply_tx, reply_rx) = oneshot::channel();
        if msg_tx.send(DaemonMsg::Request { req, reply: reply_tx }).is_err() {
            break;
        }
        let resp = match reply_rx.await {
            Ok(resp) => resp,
            Err(_) => break,
        };
        if write_json_line(&mut write_half, &resp).await.is_err() {
            break;
        }
        if is_shutdown {
            break;
        }
    }
}

async fn write_json_line<T: serde::Serialize>(
    writer: &mut tokio::net::unix::OwnedWriteHalf,
    value: &T,
) -> std::io::Result<()> {
    let encoded = encode_line(value).map_err(std::io::Error::other)?;
    writer.write_all(encoded.as_bytes()).await?;
    writer.write_all(b"\n").await?;
    writer.flush().await
}

fn queue_compression(
    db: &Arc<Mutex<Database>>,
    job_handle: &JobHandle,
    event_tx: &broadcast::Sender<DaemonEvent>,
    clip_id: i64,
    trim_to_tail_secs: Option<f64>,
) -> std::result::Result<(), String> {
    let transitioned = {
        let db_guard = db.lock().expect("database mutex poisoned");
        let clip = db_guard
            .get_clip(clip_id)
            .map_err(|err| format!("failed to load clip {clip_id}: {err}"))?
            .ok_or_else(|| format!("clip {clip_id} not found"))?;
        if clip.compression_status == CompressionStatus::Compressing {
            false
        } else {
            db_guard
                .set_compression_state(clip_id, CompressionStatus::Queued, None)
                .map_err(|err| format!("failed to mark clip {clip_id} queued: {err}"))?;
            true
        }
    };

    if let Err(err) = job_handle.send(JobCommand::Compress {
        clip_id,
        trim_to_tail_secs,
    }) {
        if transitioned {
            let _ = db
                .lock()
                .expect("database mutex poisoned")
                .set_compression_state(clip_id, CompressionStatus::None, None);
        }
        return Err(err.to_string());
    }

    if transitioned {
        let _ = event_tx.send(DaemonEvent::ClipUpdated { clip_id });
    }
    Ok(())
}

fn finalize_recovered_incoming_clips(
    db: &Arc<Mutex<Database>>,
    job_handle: &JobHandle,
    event_tx: &broadcast::Sender<DaemonEvent>,
    settings: &AppSettings,
    report: &ingest::IncomingRecoveryReport,
) {
    if report.recovered_clip_ids.is_empty() && report.removed_corrupt_files == 0 {
        return;
    }
    eprintln!(
        "trophy-daemon: recovered {} clip(s) and removed {} corrupt file(s) from .incoming",
        report.recovered_clip_ids.len(),
        report.removed_corrupt_files
    );
    for &clip_id in &report.recovered_clip_ids {
        let _ = event_tx.send(DaemonEvent::ClipCreated { clip_id });
        if settings.auto_compress {
            if let Err(err) = queue_compression(db, job_handle, event_tx, clip_id, None) {
                eprintln!(
                    "trophy-daemon: failed to queue auto-compression for recovered clip {clip_id}: {err}"
                );
            }
        }
    }
    if !report.recovered_clip_ids.is_empty() && settings.auto_prune_enabled {
        let _ = job_handle.send(JobCommand::RunPrune);
    }
}

fn spawn_ingest_worker(
    db: Arc<Mutex<Database>>,
    event_tx: broadcast::Sender<DaemonEvent>,
    job_handle: JobHandle,
    msg_tx: mpsc::UnboundedSender<DaemonMsg>,
    cancel: Arc<AtomicBool>,
) -> (std_mpsc::Sender<PendingSave>, thread::JoinHandle<()>) {
    let (tx, rx) = std_mpsc::channel::<PendingSave>();
    let join_handle = thread::Builder::new()
        .name("trophy-ingest-worker".to_string())
        .spawn(move || {
            loop {
                let save = match rx.recv_timeout(IDLE_INCOMING_SWEEP_INTERVAL) {
                    Ok(save) => save,
                    Err(std_mpsc::RecvTimeoutError::Timeout) => {
                        if cancel.load(Ordering::Relaxed) {
                            break;
                        }
                        let current_settings = {
                            let guard = db.lock().expect("database mutex poisoned");
                            guard.load_settings().ok()
                        };
                        if let Some(current_settings) = current_settings {
                            let incoming_dir =
                                expand_tilde(&current_settings.clips_dir).join(".incoming");
                            let report = ingest::recover_incoming_clips_with_min_age(
                                &db,
                                &current_settings,
                                &incoming_dir,
                                IDLE_INCOMING_MIN_AGE,
                                &cancel,
                            );
                            if !report.recovered_clip_ids.is_empty()
                                || report.removed_corrupt_files > 0
                            {
                                finalize_recovered_incoming_clips(
                                    &db,
                                    &job_handle,
                                    &event_tx,
                                    &current_settings,
                                    &report,
                                );
                                let _ = msg_tx.send(DaemonMsg::RefreshStatus);
                            }
                        }
                        continue;
                    }
                    Err(std_mpsc::RecvTimeoutError::Disconnected) => break,
                };
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                let source_mkv = match ingest::wait_for_new_complete_mkv_cancelable(
                    &save.incoming_dir,
                    &save.known_files,
                    SAVE_WAIT_TIMEOUT,
                    &cancel,
                ) {
                    Ok(path) => path,
                    Err(_) if cancel.load(Ordering::Relaxed) => break,
                    Err(err) => {
                        let msg = err.to_string();
                        ingest::notify_clip_save_failed(&msg, save.settings.notify_on_save);
                        let _ = msg_tx.send(DaemonMsg::SaveFailed(msg));
                        continue;
                    }
                };

                let ingest_res = ingest::ingest_clip_without_thumbnail_shared(
                    &db,
                    &save.settings,
                    &source_mkv,
                    &save.game_name,
                    save.window_title.as_deref(),
                );

                match ingest_res {
                    Ok(ingested) => {
                        let clip_id = ingested.clip_id;
                        let _ = event_tx.send(DaemonEvent::ClipCreated { clip_id });
                        if let Ok(true) = ingest::populate_clip_thumbnail_shared(&db, &ingested) {
                            let _ = event_tx.send(DaemonEvent::ClipUpdated { clip_id });
                        }
                        if save.settings.auto_compress {
                            let target_len = Some(f64::from(save.settings.replay_length_secs));
                            if let Err(err) =
                                queue_compression(&db, &job_handle, &event_tx, clip_id, target_len)
                            {
                                eprintln!(
                                    "trophy-daemon: failed to queue auto-compression for clip {clip_id}: {err}"
                                );
                            }
                        }
                        if save.settings.auto_prune_enabled {
                            let _ = job_handle.send(JobCommand::RunPrune);
                        }
                        let _ = msg_tx.send(DaemonMsg::RefreshStatus);
                    }
                    Err(err) => {
                        let msg = err.to_string();
                        ingest::notify_clip_save_failed(&msg, save.settings.notify_on_save);
                        let _ = msg_tx.send(DaemonMsg::SaveFailed(msg));
                    }
                }
            }
        })
        .expect("failed to spawn trophy-ingest-worker thread");
    (tx, join_handle)
}

fn spawn_status_refresh_task(
    mut rx: broadcast::Receiver<DaemonEvent>,
    msg_tx: mpsc::UnboundedSender<DaemonMsg>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            match rx.recv().await {
                Ok(
                    DaemonEvent::ClipUpdated { .. }
                    | DaemonEvent::CompressionFinished { .. }
                    | DaemonEvent::CompressionFailed { .. }
                    | DaemonEvent::ClipDeleted { .. }
                    | DaemonEvent::ClipPruned { .. },
                ) => {
                    if msg_tx.send(DaemonMsg::RefreshStatus).is_err() {
                        break;
                    }
                }
                Ok(_) => {}
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    if msg_tx.send(DaemonMsg::RefreshStatus).is_err() {
                        break;
                    }
                }
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    })
}

fn spawn_recorder_poll_task(msg_tx: mpsc::UnboundedSender<DaemonMsg>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(REPLAY_POLL_INTERVAL);
        interval.tick().await;
        loop {
            interval.tick().await;
            if msg_tx.send(DaemonMsg::PollRecorder).is_err() {
                break;
            }
        }
    })
}

fn spawn_signal_task(msg_tx: mpsc::UnboundedSender<DaemonMsg>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut sigterm = signal(SignalKind::terminate()).ok();
        let mut sigint = signal(SignalKind::interrupt()).ok();
        tokio::select! {
            _ = async {
                if let Some(s) = sigterm.as_mut() {
                    let _ = s.recv().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {}
            _ = async {
                if let Some(s) = sigint.as_mut() {
                    let _ = s.recv().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {}
        }
        let _ = msg_tx.send(DaemonMsg::Shutdown);
    })
}

fn acquire_instance_lock(lock_path: &Path) -> Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock_path)
        .with_context(|| format!("failed to open lock file {}", lock_path.display()))?;

    // SAFETY: `file.as_raw_fd()` is a valid open file descriptor owned by `file`.
    let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if rc != 0 {
        let err = std::io::Error::last_os_error();
        if err.kind() == ErrorKind::WouldBlock {
            bail!(
                "another trophy daemon instance is already running (lock held at {})",
                lock_path.display()
            );
        }
        return Err(err).with_context(|| format!("failed to lock {}", lock_path.display()));
    }

    Ok(file)
}

fn resolve_keybind_executable(
    appimage_env: Option<&std::ffi::OsStr>,
    current_exe: Option<PathBuf>,
) -> PathBuf {
    if let Some(appimage) = appimage_env.filter(|v| !v.is_empty()) {
        return PathBuf::from(appimage);
    }
    current_exe.unwrap_or_else(|| PathBuf::from("trophy"))
}

fn resolve_ui_executable(
    appimage_env: Option<&std::ffi::OsStr>,
    current_exe: Option<PathBuf>,
) -> PathBuf {
    if let Some(appimage) = appimage_env.filter(|v| !v.is_empty()) {
        return PathBuf::from(appimage);
    }
    let sibling = current_exe.and_then(|exe| {
        let candidate = exe.parent()?.join("trophy-ui");
        candidate.is_file().then_some(candidate)
    });
    sibling.unwrap_or_else(|| PathBuf::from("trophy-ui"))
}

fn spawn_ui() -> Result<()> {
    let program = resolve_ui_executable(
        std::env::var_os("APPIMAGE").as_deref(),
        std::env::current_exe().ok(),
    );

    let mut cmd = Command::new(&program);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // SAFETY: `setsid()` is async-signal-safe and detaches `trophy-ui` into its own session.
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }

    let mut child = cmd
        .spawn()
        .with_context(|| format!("failed to spawn {}", program.display()))?;
    thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

fn snapshot_mkv_files(incoming_dir: &Path) -> HashSet<PathBuf> {
    std::fs::read_dir(incoming_dir)
        .into_iter()
        .flatten()
        .filter_map(std::result::Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("mkv"))
        })
        .collect()
}

fn count_compressing_clips(db: &Arc<Mutex<Database>>) -> usize {
    db.lock()
        .expect("database mutex poisoned")
        .list_clips()
        .map(|clips| {
            clips
                .iter()
                .filter(|clip| {
                    matches!(
                        clip.compression_status,
                        CompressionStatus::Queued | CompressionStatus::Compressing
                    )
                })
                .count()
        })
        .unwrap_or(0)
}

fn resolve_keybind_display(disp: Option<String>, has_client: bool, fallback: &str) -> String {
    if has_client {
        disp.unwrap_or_default()
    } else {
        disp.unwrap_or_else(|| fallback.to_string())
    }
}

fn combine_last_error(
    runtime_error: &Option<String>,
    keybind_error: &Option<String>,
    preflight_error: &Option<String>,
) -> Option<String> {
    runtime_error
        .as_ref()
        .or(keybind_error.as_ref())
        .or(preflight_error.as_ref())
        .cloned()
}

fn recording_settings_changed(prev: &AppSettings, next: &AppSettings) -> bool {
    prev.replay_length_secs != next.replay_length_secs
        || prev.fps != next.fps
        || prev.resolution != next.resolution
        || prev.encoder != next.encoder
        || prev.separate_audio_tracks != next.separate_audio_tracks
        || prev.audio_codec != next.audio_codec
        || prev.desktop_audio_device != next.desktop_audio_device
        || prev.mic_audio_device != next.mic_audio_device
        || prev.clips_dir != next.clips_dir
}

fn remove_file_if_present(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn send_request(sock: &Path, req: &DaemonRequest) -> DaemonResponse {
        let stream = UnixStream::connect(sock).await.expect("connect daemon socket");
        let (read_half, mut write_half) = stream.into_split();
        let line = format!("{}\n", encode_line(req).expect("encode request"));
        write_half
            .write_all(line.as_bytes())
            .await
            .expect("write request");
        write_half.flush().await.expect("flush request");

        let mut reader = BufReader::new(read_half);
        let mut resp_line = String::new();
        let n = reader
            .read_line(&mut resp_line)
            .await
            .expect("read response line");
        assert!(n > 0, "expected response line from daemon");
        decode_line(&resp_line).expect("decode response")
    }

    #[tokio::test]
    async fn daemon_socket_status_and_shutdown() {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = TrophyPaths {
            runtime_dir: dir.path().join("run"),
            data_dir: dir.path().join("data"),
        };
        let clips_dir = dir.path().join("clips");
        let db = Database::open(&paths.db_path()).expect("open test db");
        let settings = AppSettings {
            clips_dir: clips_dir.to_string_lossy().into_owned(),
            ..AppSettings::default()
        };
        db.save_settings(&settings).expect("seed test settings");
        drop(db);

        let sock_path = paths.socket_path();
        let options = DaemonOptions {
            enable_preflight: false,
            enable_hyprland: false,
            enable_tray: false,
            hyprland_override: None,
        };
        let daemon_task = tokio::spawn(run_daemon_with_options(paths, options));

        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !sock_path.exists() && tokio::time::Instant::now() < deadline {
            if daemon_task.is_finished() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(sock_path.exists(), "daemon socket should be created");

        let status_resp = send_request(&sock_path, &DaemonRequest::GetStatus).await;
        match status_resp {
            DaemonResponse::Status(status) => {
                assert_eq!(status.audio_codec, "opus");
            }
            other => panic!("expected DaemonResponse::Status, got {other:?}"),
        }

        let shutdown_resp = send_request(&sock_path, &DaemonRequest::Shutdown).await;
        assert_eq!(shutdown_resp, DaemonResponse::Ok);

        let result = tokio::time::timeout(Duration::from_secs(5), daemon_task)
            .await
            .expect("daemon should exit promptly after Shutdown")
            .expect("daemon task should not panic");
        result.expect("daemon should exit cleanly");
        assert!(!sock_path.exists(), "socket file should be removed on shutdown");
    }

    #[tokio::test]
    async fn second_daemon_instance_fails_while_lock_is_held() {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = TrophyPaths {
            runtime_dir: dir.path().join("run"),
            data_dir: dir.path().join("data"),
        };
        let clips_dir = dir.path().join("clips");
        let db = Database::open(&paths.db_path()).expect("open test db");
        let settings = AppSettings {
            clips_dir: clips_dir.to_string_lossy().into_owned(),
            ..AppSettings::default()
        };
        db.save_settings(&settings).expect("seed test settings");
        drop(db);

        let sock_path = paths.socket_path();
        let options = DaemonOptions {
            enable_preflight: false,
            enable_hyprland: false,
            enable_tray: false,
            hyprland_override: None,
        };
        let first = tokio::spawn(run_daemon_with_options(paths.clone(), options.clone()));

        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !sock_path.exists() && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(sock_path.exists(), "first daemon socket should exist");

        let second_err = run_daemon_with_options(paths, options)
            .await
            .expect_err("second instance must fail on exclusive lock");
        assert!(
            second_err.to_string().contains("already running"),
            "unexpected error: {second_err}"
        );

        assert_eq!(
            send_request(&sock_path, &DaemonRequest::Shutdown).await,
            DaemonResponse::Ok
        );
        first.await.expect("join first").expect("clean exit");
    }

    #[tokio::test]
    async fn reload_settings_preserves_state_on_bad_clips_dir_and_bad_keybind() {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = TrophyPaths {
            runtime_dir: dir.path().join("run"),
            data_dir: dir.path().join("data"),
        };
        let valid_clips_dir = dir.path().join("clips");
        let blocking_file = dir.path().join("not_a_dir");
        std::fs::write(&blocking_file, b"x").expect("write blocking file");
        let bad_clips_dir = blocking_file.join("nested");

        let db = Database::open(&paths.db_path()).expect("open test db");
        let valid_settings = AppSettings {
            clips_dir: valid_clips_dir.to_string_lossy().into_owned(),
            save_clip_keybind: "Alt+F10".to_string(),
            toggle_replay_keybind: "Ctrl+Shift+F9".to_string(),
            ..AppSettings::default()
        };
        db.save_settings(&valid_settings).expect("seed valid settings");

        let sock_path = paths.socket_path();
        let options = DaemonOptions {
            enable_preflight: false,
            enable_hyprland: false,
            enable_tray: false,
            hyprland_override: None,
        };
        let daemon_task = tokio::spawn(run_daemon_with_options(paths, options));

        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !sock_path.exists() && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(sock_path.exists(), "daemon socket should exist");

        // 1. Invalid clips_dir must fail without updating committed settings or replay length.
        let mut bad_dir_settings = valid_settings.clone();
        bad_dir_settings.clips_dir = bad_clips_dir.to_string_lossy().into_owned();
        bad_dir_settings.replay_length_secs = 99;
        db.save_settings(&bad_dir_settings)
            .expect("save bad clips_dir settings");
        assert!(matches!(
            send_request(&sock_path, &DaemonRequest::ReloadSettings).await,
            DaemonResponse::Error(_)
        ));
        match send_request(&sock_path, &DaemonRequest::GetStatus).await {
            DaemonResponse::Status(status) => {
                assert_eq!(status.replay_length_secs, 30);
                assert_eq!(status.save_clip_keybind, "Alt+F10");
            }
            other => panic!("expected Status, got {other:?}"),
        }

        // 2. Invalid keybind must fail without changing reported active keybind strings.
        let mut bad_kb_settings = valid_settings.clone();
        bad_kb_settings.save_clip_keybind = "Ctrl".to_string();
        db.save_settings(&bad_kb_settings)
            .expect("save bad keybind settings");
        assert!(matches!(
            send_request(&sock_path, &DaemonRequest::ReloadSettings).await,
            DaemonResponse::Error(_)
        ));
        match send_request(&sock_path, &DaemonRequest::GetStatus).await {
            DaemonResponse::Status(status) => {
                assert_eq!(status.save_clip_keybind, "Alt+F10");
                assert_eq!(status.toggle_replay_keybind, "Ctrl+Shift+F9");
            }
            other => panic!("expected Status, got {other:?}"),
        }

        assert_eq!(
            send_request(&sock_path, &DaemonRequest::Shutdown).await,
            DaemonResponse::Ok
        );
        daemon_task.await.expect("join").expect("clean exit");
    }

    #[test]
    fn queue_compression_marks_queued_preserves_compressing_and_reverts_on_failure() {
        use trophy_core::models::NewClip;

        let db = Arc::new(Mutex::new(Database::open_in_memory().expect("open db")));
        let insert = |path: &str, status: CompressionStatus| {
            db.lock()
                .expect("lock db")
                .insert_clip(&NewClip {
                    file_path: path.to_string(),
                    thumbnail_path: None,
                    title: "Test".to_string(),
                    game_name: "CS2".to_string(),
                    window_title: None,
                    description: String::new(),
                    created_at: 1_700_000_000,
                    duration_secs: 1.0,
                    width: 320,
                    height: 180,
                    fps: 30.0,
                    codec: "h264".to_string(),
                    audio_track_count: 2,
                    size_bytes: 1000,
                    original_size_bytes: None,
                    is_saved: false,
                    compression_status: status,
                    compression_error: None,
                    trim_start_secs: None,
                    trim_end_secs: None,
                })
                .expect("insert clip")
        };

        let clip_none = insert("/tmp/a.mkv", CompressionStatus::None);
        let clip_active = insert("/tmp/b.mkv", CompressionStatus::Compressing);
        let (event_tx, _event_rx) = broadcast::channel(8);

        // Shut down job worker first so we can deterministically inspect Queued vs revert-on-error
        // without racing the worker picking up a missing file.
        let closed_handle = jobs::spawn_job_worker(Arc::clone(&db), event_tx.clone());
        closed_handle.join();

        let err = queue_compression(&db, &closed_handle, &event_tx, clip_none, None)
            .expect_err("closed job handle must fail");
        assert!(err.contains("closed"), "unexpected error: {err}");
        assert_eq!(
            db.lock().unwrap().get_clip(clip_none).unwrap().unwrap().compression_status,
            CompressionStatus::None
        );

        let err_active = queue_compression(&db, &closed_handle, &event_tx, clip_active, None)
            .expect_err("closed job handle must fail");
        assert!(err_active.contains("closed"), "unexpected error: {err_active}");
        assert_eq!(
            db.lock().unwrap().get_clip(clip_active).unwrap().unwrap().compression_status,
            CompressionStatus::Compressing
        );

        let mut rx = event_tx.subscribe();
        let live_handle = jobs::spawn_job_worker(Arc::clone(&db), event_tx.clone());
        queue_compression(&db, &live_handle, &event_tx, clip_none, None)
            .expect("live queue should succeed");
        let first_event = rx.try_recv().expect("should emit ClipUpdated synchronously");
        assert_eq!(first_event, DaemonEvent::ClipUpdated { clip_id: clip_none });
        live_handle.join();
    }

    #[tokio::test]
    async fn reload_and_startup_clear_status_keybind_when_hyprland_bind_fails() {
        use std::io::{Read, Write};
        use std::os::unix::net::UnixListener as StdUnixListener;

        let dir = tempfile::tempdir().expect("tempdir");
        let cmd_sock = dir.path().join(".socket.sock");
        let event_sock = dir.path().join(".socket2.sock");
        let listener = StdUnixListener::bind(&cmd_sock).expect("bind mock hyprland socket");

        // 0: startup bind save (ALT + F10) -> ok
        // 1: startup bind toggle (CTRL + SHIFT + F9) -> fail (status must report "")
        // 2: reload unbind save (ALT + F10) -> ok
        // 3: reload bind new save (CTRL + SHIFT + F8) -> fail
        // 4: reload restore old save (ALT + F10) -> ok
        // 5: reload bind toggle (CTRL + SHIFT + F9) -> ok
        // 6: shutdown unbind save (ALT + F10) -> ok
        // 7: shutdown unbind toggle (CTRL + SHIFT + F9) -> ok
        let commands = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&commands);
        let mock_server = thread::spawn(move || {
            for (idx, stream) in listener.incoming().take(8).enumerate() {
                let mut stream = stream.expect("accept");
                let mut cmd = String::new();
                stream.read_to_string(&mut cmd).expect("read command");
                recorded.lock().expect("lock commands").push(cmd);
                let reply = if idx == 1 || idx == 3 {
                    b"bind failed\n".as_slice()
                } else {
                    b"ok\n".as_slice()
                };
                stream.write_all(reply).expect("write reply");
            }
        });

        let paths = TrophyPaths {
            runtime_dir: dir.path().join("run"),
            data_dir: dir.path().join("data"),
        };
        let clips_dir = dir.path().join("clips");
        let db = Database::open(&paths.db_path()).expect("open test db");
        let mut settings = AppSettings {
            clips_dir: clips_dir.to_string_lossy().into_owned(),
            save_clip_keybind: "Alt+F10".to_string(),
            toggle_replay_keybind: "Ctrl+Shift+F9".to_string(),
            ..AppSettings::default()
        };
        db.save_settings(&settings).expect("seed settings");

        let sock_path = paths.socket_path();
        let options = DaemonOptions {
            enable_preflight: false,
            enable_hyprland: false,
            enable_tray: false,
            hyprland_override: Some(HyprlandClient::with_sockets(cmd_sock, event_sock)),
        };
        let daemon_task = tokio::spawn(run_daemon_with_options(paths, options));

        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !sock_path.exists() && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(sock_path.exists(), "daemon socket should exist");

        // Startup: save succeeded, toggle failed -> toggle must be "" (not configured string).
        match send_request(&sock_path, &DaemonRequest::GetStatus).await {
            DaemonResponse::Status(status) => {
                assert_eq!(status.save_clip_keybind, "Alt+F10");
                assert_eq!(status.toggle_replay_keybind, "");
            }
            other => panic!("expected Status, got {other:?}"),
        }

        // Reload: toggle binds ok, save unbinds ok then fails re-bind -> restores Alt+F10 in status & DB.
        settings.save_clip_keybind = "Ctrl+Shift+F8".to_string();
        db.save_settings(&settings).expect("update settings");
        assert!(matches!(
            send_request(&sock_path, &DaemonRequest::ReloadSettings).await,
            DaemonResponse::Error(_)
        ));
        match send_request(&sock_path, &DaemonRequest::GetStatus).await {
            DaemonResponse::Status(status) => {
                assert_eq!(status.save_clip_keybind, "Alt+F10");
                assert_eq!(status.toggle_replay_keybind, "Ctrl+Shift+F9");
            }
            other => panic!("expected Status, got {other:?}"),
        }
        let persisted = db.load_settings().expect("load reverted settings");
        assert_eq!(persisted.save_clip_keybind, "Alt+F10");
        assert_eq!(persisted.toggle_replay_keybind, "Ctrl+Shift+F9");

        assert_eq!(
            send_request(&sock_path, &DaemonRequest::Shutdown).await,
            DaemonResponse::Ok
        );
        daemon_task.await.expect("join daemon").expect("clean exit");
        mock_server.join().expect("join mock server");
        let captured = commands.lock().expect("lock commands").clone();
        assert_eq!(captured.len(), 8, "commands: {captured:?}");
        assert_eq!(captured[2], r#"/eval hl.unbind("ALT + F10")"#);
        assert!(
            captured[3].starts_with(r#"/eval hl.bind("CTRL + SHIFT + F8", hl.dsp.exec_cmd("#),
            "{captured:?}"
        );
        assert!(
            captured[4].starts_with(r#"/eval hl.bind("ALT + F10", hl.dsp.exec_cmd("#),
            "{captured:?}"
        );
        assert!(
            captured[5].starts_with(r#"/eval hl.bind("CTRL + SHIFT + F9", hl.dsp.exec_cmd("#),
            "{captured:?}"
        );
        assert_eq!(captured[6], r#"/eval hl.unbind("ALT + F10")"#);
        assert_eq!(captured[7], r#"/eval hl.unbind("CTRL + SHIFT + F9")"#);
    }

    #[test]
    fn resolve_executables_prefer_non_empty_appimage() {
        use std::ffi::OsStr;

        let dir = tempfile::tempdir().expect("tempdir");
        let exe_path = dir.path().join("trophy");
        let sibling_ui = dir.path().join("trophy-ui");
        std::fs::write(&sibling_ui, b"").expect("create sibling ui");

        let appimage = OsStr::new("/home/user/Applications/Trophy.AppImage");
        let empty = OsStr::new("");

        assert_eq!(
            resolve_keybind_executable(Some(appimage), Some(exe_path.clone())),
            PathBuf::from(appimage)
        );
        assert_eq!(
            resolve_keybind_executable(Some(empty), Some(exe_path.clone())),
            exe_path
        );
        assert_eq!(
            resolve_keybind_executable(None, None),
            PathBuf::from("trophy")
        );

        assert_eq!(
            resolve_ui_executable(Some(appimage), Some(exe_path.clone())),
            PathBuf::from(appimage)
        );
        assert_eq!(
            resolve_ui_executable(Some(empty), Some(exe_path.clone())),
            sibling_ui
        );
        assert_eq!(
            resolve_ui_executable(None, Some(PathBuf::from("/nonexistent/trophy"))),
            PathBuf::from("trophy-ui")
        );
    }
}
