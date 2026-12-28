use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::player::{GStreamerPlayer, PlayerState, TrackMixState};
use crate::player_shm::{shm_dir, shm_file_path, sweep_stale_shm_files, ShmFrameWriter};

const COMMAND_POLL_ACTIVE: Duration = Duration::from_millis(4);
const COMMAND_POLL_IDLE: Duration = Duration::from_millis(32);
const STATE_PUSH_INTERVAL: Duration = Duration::from_millis(100);

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WorkerCommand {
    Open {
        clip_epoch: u64,
        path: String,
        audio_track_count: u32,
        trim_start: Option<f64>,
        trim_end: Option<f64>,
        loop_playback: bool,
        track1_volume: f32,
        track1_muted: bool,
        track2_volume: f32,
        track2_muted: bool,
    },
    Play,
    Pause,
    TogglePlay,
    Seek {
        secs: f64,
    },
    Step {
        delta_secs: f64,
    },
    SetTrackVolume {
        track_index: usize,
        volume: f32,
    },
    SetTrackMuted {
        track_index: usize,
        muted: bool,
    },
    SetTrimLoop {
        start: Option<f64>,
        end: Option<f64>,
        enabled: bool,
    },
    Shutdown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WorkerEvent {
    ShmReady {
        clip_epoch: u64,
        generation: u64,
        path: String,
        width: u32,
        height: u32,
        slot_bytes: usize,
    },
    FrameAvailable {
        clip_epoch: u64,
        generation: u64,
    },
    State {
        clip_epoch: u64,
        state: WorkerPlayerState,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkerPlayerState {
    pub playing: bool,
    pub finished: bool,
    pub position_secs: f64,
    pub duration_secs: f64,
    pub audio_track_count: u32,
    pub trim_start: Option<f64>,
    pub trim_end: Option<f64>,
    pub loop_playback: bool,
    pub track1_volume: f32,
    pub track1_muted: bool,
    pub track2_volume: f32,
    pub track2_muted: bool,
    pub error: Option<String>,
}

impl From<PlayerState> for WorkerPlayerState {
    fn from(s: PlayerState) -> Self {
        Self {
            playing: s.playing,
            finished: s.finished,
            position_secs: s.position_secs,
            duration_secs: s.duration_secs,
            audio_track_count: s.audio_track_count,
            trim_start: s.trim_start,
            trim_end: s.trim_end,
            loop_playback: s.loop_playback,
            track1_volume: s.track1_volume,
            track1_muted: s.track1_muted,
            track2_volume: s.track2_volume,
            track2_muted: s.track2_muted,
            error: s.error,
        }
    }
}

impl From<WorkerPlayerState> for PlayerState {
    fn from(s: WorkerPlayerState) -> Self {
        Self {
            playing: s.playing,
            finished: s.finished,
            position_secs: s.position_secs,
            duration_secs: s.duration_secs,
            audio_track_count: s.audio_track_count,
            trim_start: s.trim_start,
            trim_end: s.trim_end,
            loop_playback: s.loop_playback,
            track1_volume: s.track1_volume,
            track1_muted: s.track1_muted,
            track2_volume: s.track2_volume,
            track2_muted: s.track2_muted,
            error: s.error,
        }
    }
}

fn emit_event(stdout: &mut impl Write, event: &WorkerEvent) -> bool {
    let Ok(json) = serde_json::to_string(event) else {
        return true;
    };
    stdout.write_all(json.as_bytes()).is_ok()
        && stdout.write_all(b"\n").is_ok()
        && stdout.flush().is_ok()
}

fn install_parent_death_signal() {
    #[cfg(target_os = "linux")]
    unsafe {
        let _ = libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
    }
}

fn error_state(audio_track_count: u32, message: String) -> WorkerPlayerState {
    let mix = TrackMixState::new(audio_track_count);
    let (t1v, t1m) = mix.track_values(0);
    let (t2v, t2m) = mix.track_values(1);
    WorkerPlayerState {
        playing: false,
        finished: false,
        position_secs: 0.0,
        duration_secs: 0.0,
        audio_track_count,
        trim_start: None,
        trim_end: None,
        loop_playback: false,
        track1_volume: t1v,
        track1_muted: t1m,
        track2_volume: t2v,
        track2_muted: t2m,
        error: Some(message),
    }
}

/// Entrypoint for `trophy-ui --player-worker`.
///
/// Hosts GStreamer playback (including NVDEC/CUDA) in an isolated process so closing the
/// player allows the OS to reclaim 100% of driver, GStreamer, and heap memory immediately.
pub fn run_worker_main() -> Result<()> {
    install_parent_death_signal();

    let runtime_dir = shm_dir();
    let _ = sweep_stale_shm_files(&runtime_dir);
    let worker_pid = std::process::id();

    let (cmd_tx, cmd_rx) = mpsc::channel::<WorkerCommand>();
    thread::Builder::new()
        .name("trophy-worker-stdin".to_string())
        .spawn(move || {
            let stdin = std::io::stdin();
            let reader = BufReader::new(stdin.lock());
            for line in reader.lines().map_while(Result::ok) {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                match serde_json::from_str::<WorkerCommand>(trimmed) {
                    Ok(cmd) => {
                        if cmd_tx.send(cmd).is_err() {
                            break;
                        }
                    }
                    Err(err) => {
                        eprintln!("trophy-player-worker: ignoring malformed command: {err}");
                    }
                }
            }
            let _ = cmd_tx.send(WorkerCommand::Shutdown);
        })?;

    let mut stdout = std::io::stdout().lock();
    let mut active_player: Option<GStreamerPlayer> = None;
    let mut shm_writer: Option<(u64, ShmFrameWriter)> = None;
    let mut shm_generation = 0u64;
    let mut current_epoch = 0u64;
    let mut last_state_sent = Instant::now() - STATE_PUSH_INTERVAL;
    let mut last_emitted_state: Option<WorkerPlayerState> = None;

    loop {
        let poll_timeout = if active_player.is_some() {
            COMMAND_POLL_ACTIVE
        } else {
            COMMAND_POLL_IDLE
        };
        let cmd = match cmd_rx.recv_timeout(poll_timeout) {
            Ok(cmd) => Some(cmd),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => Some(WorkerCommand::Shutdown),
        };

        if let Some(cmd) = cmd {
            match cmd {
                WorkerCommand::Shutdown => break,
                WorkerCommand::Open {
                    clip_epoch,
                    path,
                    audio_track_count,
                    trim_start,
                    trim_end,
                    loop_playback,
                    track1_volume,
                    track1_muted,
                    track2_volume,
                    track2_muted,
                } => {
                    current_epoch = clip_epoch;
                    active_player = None;
                    shm_writer = None;

                    match GStreamerPlayer::open(Path::new(&path), audio_track_count) {
                        Ok(mut player) => {
                            player.set_track_volume(0, track1_volume);
                            player.set_track_muted(0, track1_muted);
                            if audio_track_count >= 2 {
                                player.set_track_volume(1, track2_volume);
                                player.set_track_muted(1, track2_muted);
                            }
                            player.set_trim_loop(trim_start, trim_end, loop_playback);
                            let snap: WorkerPlayerState = player.snapshot().into();
                            if !emit_event(
                                &mut stdout,
                                &WorkerEvent::State {
                                    clip_epoch,
                                    state: snap.clone(),
                                },
                            ) {
                                break;
                            }
                            last_emitted_state = Some(snap);
                            last_state_sent = Instant::now();
                            active_player = Some(player);
                        }
                        Err(err) => {
                            let snap = error_state(audio_track_count, format!("{err:#}"));
                            if !emit_event(
                                &mut stdout,
                                &WorkerEvent::State {
                                    clip_epoch,
                                    state: snap.clone(),
                                },
                            ) {
                                break;
                            }
                            last_emitted_state = Some(snap);
                            last_state_sent = Instant::now();
                        }
                    }
                }
                WorkerCommand::Play => {
                    if let Some(p) = active_player.as_ref() {
                        p.play();
                        push_state_now(
                            &mut stdout,
                            current_epoch,
                            p,
                            &mut last_emitted_state,
                            &mut last_state_sent,
                        );
                    }
                }
                WorkerCommand::Pause => {
                    if let Some(p) = active_player.as_ref() {
                        p.pause();
                        push_state_now(
                            &mut stdout,
                            current_epoch,
                            p,
                            &mut last_emitted_state,
                            &mut last_state_sent,
                        );
                    }
                }
                WorkerCommand::TogglePlay => {
                    if let Some(p) = active_player.as_ref() {
                        p.toggle_play();
                        push_state_now(
                            &mut stdout,
                            current_epoch,
                            p,
                            &mut last_emitted_state,
                            &mut last_state_sent,
                        );
                    }
                }
                WorkerCommand::Seek { secs } => {
                    if let Some(p) = active_player.as_ref() {
                        p.seek(secs);
                        push_state_now(
                            &mut stdout,
                            current_epoch,
                            p,
                            &mut last_emitted_state,
                            &mut last_state_sent,
                        );
                    }
                }
                WorkerCommand::Step { delta_secs } => {
                    if let Some(p) = active_player.as_ref() {
                        p.step(delta_secs);
                        push_state_now(
                            &mut stdout,
                            current_epoch,
                            p,
                            &mut last_emitted_state,
                            &mut last_state_sent,
                        );
                    }
                }
                WorkerCommand::SetTrackVolume {
                    track_index,
                    volume,
                } => {
                    if let Some(p) = active_player.as_ref() {
                        p.set_track_volume(track_index, volume);
                        push_state_now(
                            &mut stdout,
                            current_epoch,
                            p,
                            &mut last_emitted_state,
                            &mut last_state_sent,
                        );
                    }
                }
                WorkerCommand::SetTrackMuted { track_index, muted } => {
                    if let Some(p) = active_player.as_ref() {
                        p.set_track_muted(track_index, muted);
                        push_state_now(
                            &mut stdout,
                            current_epoch,
                            p,
                            &mut last_emitted_state,
                            &mut last_state_sent,
                        );
                    }
                }
                WorkerCommand::SetTrimLoop {
                    start,
                    end,
                    enabled,
                } => {
                    if let Some(p) = active_player.as_mut() {
                        p.set_trim_loop(start, end, enabled);
                        push_state_now(
                            &mut stdout,
                            current_epoch,
                            p,
                            &mut last_emitted_state,
                            &mut last_state_sent,
                        );
                    }
                }
            }
        }

        if let Some(player) = active_player.as_ref() {
            let (frame, snap) = player.take_latest_frame_and_snapshot();
            let worker_snap: WorkerPlayerState = snap.into();

            if let Some(frame) = frame {
                let needs_new_shm = shm_writer.as_ref().is_none_or(|(_, w)| {
                    w.width() != frame.width || w.height() != frame.height
                });
                if needs_new_shm {
                    shm_generation = shm_generation.wrapping_add(1);
                    let path = shm_file_path(&runtime_dir, worker_pid, shm_generation);
                    match ShmFrameWriter::create(&path, frame.width, frame.height) {
                        Ok(writer) => {
                            let ready = WorkerEvent::ShmReady {
                                clip_epoch: current_epoch,
                                generation: shm_generation,
                                path: writer.path().to_string_lossy().into_owned(),
                                width: writer.width(),
                                height: writer.height(),
                                slot_bytes: writer.slot_bytes(),
                            };
                            if !emit_event(&mut stdout, &ready) {
                                break;
                            }
                            shm_writer = Some((shm_generation, writer));
                        }
                        Err(err) => {
                            eprintln!("trophy-player-worker: failed to create shm buffer: {err:#}");
                        }
                    }
                }

                if let Some((gen, writer)) = shm_writer.as_ref() {
                    if writer.write_frame(&frame.bgra).is_some()
                        && !emit_event(
                            &mut stdout,
                            &WorkerEvent::FrameAvailable {
                                clip_epoch: current_epoch,
                                generation: *gen,
                            },
                        )
                    {
                        break;
                    }
                }
            }

            let state_changed = last_emitted_state.as_ref() != Some(&worker_snap);
            if state_changed
                && (last_state_sent.elapsed() >= STATE_PUSH_INTERVAL
                    || worker_snap.error.is_some()
                    || worker_snap.finished)
            {
                if !emit_event(
                    &mut stdout,
                    &WorkerEvent::State {
                        clip_epoch: current_epoch,
                        state: worker_snap.clone(),
                    },
                ) {
                    break;
                }
                last_emitted_state = Some(worker_snap);
                last_state_sent = Instant::now();
            }
        }
    }

    drop(active_player);
    drop(shm_writer);
    Ok(())
}

fn push_state_now(
    stdout: &mut impl Write,
    clip_epoch: u64,
    player: &GStreamerPlayer,
    last_emitted: &mut Option<WorkerPlayerState>,
    last_sent: &mut Instant,
) {
    let snap: WorkerPlayerState = player.snapshot().into();
    let _ = emit_event(
        stdout,
        &WorkerEvent::State {
            clip_epoch,
            state: snap.clone(),
        },
    );
    *last_emitted = Some(snap);
    *last_sent = Instant::now();
}
