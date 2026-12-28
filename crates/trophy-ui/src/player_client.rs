use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use tokio::sync::Notify;

use crate::player::{clamp_volume, should_restart_on_play, PlayerState, TrackMixState, VideoFrame};
use crate::player_shm::ShmFrameReader;
use crate::player_worker::{WorkerCommand, WorkerEvent};

const WORKER_ARG: &str = "--player-worker";
const WORKER_SHUTDOWN_TIMEOUT: Duration = Duration::from_millis(500);

/// Handle to an isolated `trophy-ui --player-worker` playback process.
///
/// All control methods are non-blocking and update local `PlayerState` optimistically while
/// tagging every `Open`/`switch_clip` with a monotonic `clip_epoch` so stale events from prior
/// clips are ignored. Dropping `PlayerClient` terminates the worker on a background thread so
/// the OS reclaims 100% of CUDA/GStreamer/heap memory without blocking the UI.
pub struct PlayerClient {
    stdin: Mutex<Option<ChildStdin>>,
    child: Mutex<Option<Child>>,
    state: Arc<Mutex<PlayerState>>,
    shm_reader: Arc<Mutex<Option<(u64, ShmFrameReader)>>>,
    last_shm_path: Arc<Mutex<Option<PathBuf>>>,
    frame_notify: Arc<Notify>,
    current_epoch: Arc<AtomicU64>,
    alive: Arc<AtomicBool>,
    shutting_down: Arc<AtomicBool>,
    worker_pid: u32,
}

impl PlayerClient {
    pub fn open(path: &Path, audio_track_count: u32) -> Result<Self> {
        let exe = std::env::current_exe().context("failed to resolve trophy-ui executable")?;
        Self::open_with_exe(&exe, path, audio_track_count)
    }

    pub fn open_with_exe(exe: &Path, path: &Path, audio_track_count: u32) -> Result<Self> {
        if !path.exists() {
            bail!("clip file does not exist: {}", path.display());
        }
        let path_str = path
            .to_str()
            .ok_or_else(|| anyhow::anyhow!("clip path is not valid UTF-8: {}", path.display()))?
            .to_string();

        let mut child = Command::new(exe)
            .arg(WORKER_ARG)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .with_context(|| format!("failed to spawn player worker {}", exe.display()))?;

        let worker_pid = child.id();
        let stdin = child
            .stdin
            .take()
            .context("failed to capture player worker stdin")?;
        let stdout = child
            .stdout
            .take()
            .context("failed to capture player worker stdout")?;

        let initial_mix = TrackMixState::new(audio_track_count);
        let (t1v, t1m) = initial_mix.track_values(0);
        let (t2v, t2m) = initial_mix.track_values(1);
        let initial_state = PlayerState {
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
            error: None,
        };

        let state = Arc::new(Mutex::new(initial_state));
        let shm_reader: Arc<Mutex<Option<(u64, ShmFrameReader)>>> = Arc::new(Mutex::new(None));
        let last_shm_path: Arc<Mutex<Option<PathBuf>>> = Arc::new(Mutex::new(None));
        let frame_notify = Arc::new(Notify::new());
        let current_epoch = Arc::new(AtomicU64::new(1));
        let alive = Arc::new(AtomicBool::new(true));
        let shutting_down = Arc::new(AtomicBool::new(false));

        spawn_stdout_reader(
            stdout,
            Arc::clone(&state),
            Arc::clone(&shm_reader),
            Arc::clone(&last_shm_path),
            Arc::clone(&frame_notify),
            Arc::clone(&current_epoch),
            Arc::clone(&alive),
            Arc::clone(&shutting_down),
        );

        let client = Self {
            stdin: Mutex::new(Some(stdin)),
            child: Mutex::new(Some(child)),
            state,
            shm_reader,
            last_shm_path,
            frame_notify,
            current_epoch,
            alive,
            shutting_down,
            worker_pid,
        };

        client.send_cmd(&WorkerCommand::Open {
            clip_epoch: 1,
            path: path_str,
            audio_track_count,
            trim_start: None,
            trim_end: None,
            loop_playback: false,
            track1_volume: t1v,
            track1_muted: t1m,
            track2_volume: t2v,
            track2_muted: t2m,
        })?;

        Ok(client)
    }

    pub fn worker_pid(&self) -> u32 {
        self.worker_pid
    }

    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }

    pub fn last_shm_path(&self) -> Option<PathBuf> {
        lock_mutex(&self.last_shm_path).clone()
    }

    /// Reuses the live worker process to open a different clip or reload a mutated file.
    #[allow(clippy::too_many_arguments)]
    pub fn switch_clip(
        &self,
        path: &Path,
        audio_track_count: u32,
        trim_start: Option<f64>,
        trim_end: Option<f64>,
        loop_playback: bool,
        track1_volume: f32,
        track1_muted: bool,
        track2_volume: f32,
        track2_muted: bool,
    ) -> Result<()> {
        if !self.is_alive() {
            bail!("player worker is no longer running");
        }
        if !path.exists() {
            bail!("clip file does not exist: {}", path.display());
        }
        let path_str = path
            .to_str()
            .ok_or_else(|| anyhow::anyhow!("clip path is not valid UTF-8: {}", path.display()))?
            .to_string();

        let next_epoch = self.current_epoch.fetch_add(1, Ordering::AcqRel) + 1;
        *lock_mutex(&self.shm_reader) = None;
        {
            let mut st = lock_mutex(&self.state);
            st.playing = false;
            st.finished = false;
            st.position_secs = 0.0;
            st.duration_secs = 0.0;
            st.audio_track_count = audio_track_count;
            st.trim_start = trim_start;
            st.trim_end = trim_end;
            st.loop_playback = loop_playback;
            st.track1_volume = clamp_volume(track1_volume);
            st.track1_muted = track1_muted;
            st.track2_volume = clamp_volume(track2_volume);
            st.track2_muted = track2_muted;
            st.error = None;
        }

        self.send_cmd(&WorkerCommand::Open {
            clip_epoch: next_epoch,
            path: path_str,
            audio_track_count,
            trim_start,
            trim_end,
            loop_playback,
            track1_volume: clamp_volume(track1_volume),
            track1_muted,
            track2_volume: clamp_volume(track2_volume),
            track2_muted,
        })
    }

    pub fn frame_notify(&self) -> Arc<Notify> {
        Arc::clone(&self.frame_notify)
    }

    pub fn play(&self) {
        {
            let mut st = lock_mutex(&self.state);
            if let Some(target) = should_restart_on_play(
                st.finished,
                st.loop_playback,
                st.position_secs,
                st.duration_secs,
                st.trim_start,
                st.trim_end,
            ) {
                st.position_secs = target;
            }
            st.playing = true;
            st.finished = false;
        }
        let _ = self.send_cmd(&WorkerCommand::Play);
    }

    pub fn pause(&self) {
        lock_mutex(&self.state).playing = false;
        let _ = self.send_cmd(&WorkerCommand::Pause);
    }

    pub fn toggle_play(&self) {
        let is_playing = lock_mutex(&self.state).playing;
        if is_playing {
            self.pause();
        } else {
            self.play();
        }
    }

    pub fn seek(&self, secs: f64) {
        if !secs.is_finite() {
            return;
        }
        let target = {
            let mut st = lock_mutex(&self.state);
            let clamped = if st.duration_secs > 0.0 {
                secs.clamp(0.0, st.duration_secs)
            } else {
                secs.max(0.0)
            };
            st.position_secs = clamped;
            if st.duration_secs <= 0.0 || clamped < (st.duration_secs - 0.05).max(0.0) {
                st.finished = false;
            }
            clamped
        };
        let _ = self.send_cmd(&WorkerCommand::Seek { secs: target });
    }

    pub fn step(&self, delta_secs: f64) {
        if !delta_secs.is_finite() {
            return;
        }
        let target = lock_mutex(&self.state).position_secs + delta_secs;
        self.seek(target);
    }

    pub fn set_track_volume(&self, track_index: usize, volume: f32) {
        let clamped = clamp_volume(volume);
        {
            let mut st = lock_mutex(&self.state);
            if track_index == 0 && st.audio_track_count >= 1 {
                st.track1_volume = clamped;
            } else if track_index == 1 && st.audio_track_count >= 2 {
                st.track2_volume = clamped;
            }
        }
        let _ = self.send_cmd(&WorkerCommand::SetTrackVolume {
            track_index,
            volume: clamped,
        });
    }

    pub fn set_track_muted(&self, track_index: usize, muted: bool) {
        {
            let mut st = lock_mutex(&self.state);
            if track_index == 0 && st.audio_track_count >= 1 {
                st.track1_muted = muted;
            } else if track_index == 1 && st.audio_track_count >= 2 {
                st.track2_muted = muted;
            }
        }
        let _ = self.send_cmd(&WorkerCommand::SetTrackMuted { track_index, muted });
    }

    pub fn set_trim_loop(&mut self, start: Option<f64>, end: Option<f64>, enabled: bool) {
        let clean_start = start.filter(|v| v.is_finite()).map(|v| v.max(0.0));
        let clean_end = end.filter(|v| v.is_finite()).map(|v| v.max(0.0));
        {
            let mut st = lock_mutex(&self.state);
            st.trim_start = clean_start;
            st.trim_end = clean_end;
            st.loop_playback = enabled;
        }
        let _ = self.send_cmd(&WorkerCommand::SetTrimLoop {
            start: clean_start,
            end: clean_end,
            enabled,
        });
    }

    pub fn snapshot(&self) -> PlayerState {
        lock_mutex(&self.state).clone()
    }

    pub fn take_latest_frame_and_snapshot(&self) -> (Option<VideoFrame>, PlayerState) {
        let frame = lock_mutex(&self.shm_reader)
            .as_mut()
            .and_then(|(_, reader)| reader.read_latest_frame());
        let snap = lock_mutex(&self.state).clone();
        (frame, snap)
    }

    fn send_cmd(&self, cmd: &WorkerCommand) -> Result<()> {
        let line = serde_json::to_string(cmd)?;
        let mut guard = lock_mutex(&self.stdin);
        let Some(stdin) = guard.as_mut() else {
            bail!("player worker stdin already closed");
        };
        if let Err(err) = stdin
            .write_all(line.as_bytes())
            .and_then(|()| stdin.write_all(b"\n"))
            .and_then(|()| stdin.flush())
        {
            self.alive.store(false, Ordering::Release);
            bail!("failed to send command to player worker: {err}");
        }
        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_stdout_reader(
    stdout: std::process::ChildStdout,
    state: Arc<Mutex<PlayerState>>,
    shm_reader: Arc<Mutex<Option<(u64, ShmFrameReader)>>>,
    last_shm_path: Arc<Mutex<Option<PathBuf>>>,
    frame_notify: Arc<Notify>,
    current_epoch: Arc<AtomicU64>,
    alive: Arc<AtomicBool>,
    shutting_down: Arc<AtomicBool>,
) {
    let _ = thread::Builder::new()
        .name("trophy-player-ipc".to_string())
        .spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines().map_while(Result::ok) {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let Ok(event) = serde_json::from_str::<WorkerEvent>(trimmed) else {
                    eprintln!("trophy-ui: ignoring malformed player worker event: {trimmed}");
                    continue;
                };

                let expected_epoch = current_epoch.load(Ordering::Acquire);
                match event {
                    WorkerEvent::ShmReady {
                        clip_epoch,
                        generation,
                        path,
                        width,
                        height,
                        slot_bytes: _,
                    } => {
                        let path_buf = PathBuf::from(&path);
                        *lock_mutex(&last_shm_path) = Some(path_buf.clone());
                        if clip_epoch != expected_epoch {
                            continue;
                        }
                        match ShmFrameReader::open(&path_buf, width, height) {
                            Ok(new_reader) => {
                                *lock_mutex(&shm_reader) = Some((generation, new_reader));
                                frame_notify.notify_one();
                            }
                            Err(err) => {
                                eprintln!(
                                    "trophy-ui: failed to open player shm {}: {err:#}",
                                    path_buf.display()
                                );
                            }
                        }
                    }
                    WorkerEvent::FrameAvailable {
                        clip_epoch,
                        generation: _,
                    } => {
                        if clip_epoch == expected_epoch {
                            frame_notify.notify_one();
                        }
                    }
                    WorkerEvent::State {
                        clip_epoch,
                        state: next,
                    } => {
                        if clip_epoch == expected_epoch {
                            *lock_mutex(&state) = next.into();
                            frame_notify.notify_one();
                        }
                    }
                }
            }

            alive.store(false, Ordering::Release);
            if !shutting_down.load(Ordering::Acquire) {
                let mut st = lock_mutex(&state);
                st.playing = false;
                if st.error.is_none() {
                    st.error = Some("Player worker exited unexpectedly.".to_string());
                }
                drop(st);
                frame_notify.notify_one();
            }
        });
}

impl Drop for PlayerClient {
    fn drop(&mut self) {
        self.shutting_down.store(true, Ordering::Release);
        let _ = self.send_cmd(&WorkerCommand::Shutdown);
        drop(lock_mutex(&self.stdin).take());
        *lock_mutex(&self.shm_reader) = None;

        let child = lock_mutex(&self.child).take();
        let last_shm = lock_mutex(&self.last_shm_path).take();
        if child.is_none() && last_shm.is_none() {
            return;
        }

        let reap = move || {
            if let Some(mut proc_child) = child {
                let deadline = Instant::now() + WORKER_SHUTDOWN_TIMEOUT;
                loop {
                    match proc_child.try_wait() {
                        Ok(Some(_)) => break,
                        Ok(None) if Instant::now() < deadline => {
                            thread::sleep(Duration::from_millis(20));
                        }
                        Ok(None) | Err(_) => {
                            let _ = proc_child.kill();
                            let _ = proc_child.wait();
                            break;
                        }
                    }
                }
            }
            if let Some(path) = last_shm {
                let _ = std::fs::remove_file(path);
            }
        };

        if thread::Builder::new()
            .name("trophy-player-reap".to_string())
            .spawn(reap)
            .is_err()
        {
            // Fallback: avoid leaking child if thread spawn fails.
        }
    }
}

fn lock_mutex<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}
