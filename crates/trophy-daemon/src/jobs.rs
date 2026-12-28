use std::collections::{HashSet, VecDeque};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use tokio::sync::broadcast;
use trophy_core::db::Database;
use trophy_core::ipc::DaemonEvent;
use trophy_core::media::{self, ClipProbe};
use trophy_core::models::CompressionStatus;
use trophy_core::pruner;

const COMPRESSING_SUFFIX: &str = ".compressing.mkv";
const TRIMMING_SUFFIX: &str = ".trimming.mkv";

/// Commands accepted by the serialized file-mutating job worker.
#[derive(Debug, Clone, PartialEq)]
pub enum JobCommand {
    Compress {
        clip_id: i64,
        trim_to_tail_secs: Option<f64>,
    },
    ApplyTrim {
        clip_id: i64,
        start_secs: f64,
        end_secs: f64,
    },
    DeleteClip {
        clip_id: i64,
    },
    SetOpenClip {
        clip_id: Option<i64>,
    },
    RunPrune,
    Shutdown,
}

type ActiveCompression = Arc<Mutex<Option<(i64, Arc<AtomicBool>)>>>;

/// Thread-safe handle for submitting commands to the single sequential job worker.
#[derive(Clone)]
pub struct JobHandle {
    tx: Sender<JobCommand>,
    active_compression: ActiveCompression,
    join_handle: Arc<Mutex<Option<thread::JoinHandle<()>>>>,
}

impl JobHandle {
    pub fn send(&self, cmd: JobCommand) -> Result<()> {
        match &cmd {
            JobCommand::ApplyTrim { clip_id, .. } | JobCommand::DeleteClip { clip_id } => {
                self.cancel_active_if(|active_id| active_id == *clip_id);
            }
            JobCommand::Shutdown => {
                self.cancel_active_if(|_| true);
            }
            JobCommand::Compress { .. } | JobCommand::SetOpenClip { .. } | JobCommand::RunPrune => {}
        }

        self.tx
            .send(cmd)
            .context("job worker channel is closed")
    }

    /// Signals `Shutdown` and waits for the job worker thread to terminate.
    pub fn join(&self) {
        let handle = self
            .join_handle
            .lock()
            .expect("job worker join mutex poisoned")
            .take();
        if let Some(handle) = handle {
            let _ = self.send(JobCommand::Shutdown);
            let _ = handle.join();
        }
    }

    fn cancel_active_if(&self, pred: impl FnOnce(i64) -> bool) {
        if let Ok(guard) = self.active_compression.lock() {
            if let Some((active_id, flag)) = guard.as_ref() {
                if pred(*active_id) {
                    flag.store(true, Ordering::Relaxed);
                }
            }
        }
    }
}

/// Deletes leftover `*.compressing.mkv` (and `*.trimming.mkv`) temp files and resets stuck DB rows.
pub fn recover_interrupted_jobs(db: &Database, clips_dir: &Path) -> Result<Vec<i64>> {
    match std::fs::read_dir(clips_dir) {
        Ok(entries) => {
            for entry in entries.filter_map(std::result::Result::ok) {
                let path = entry.path();
                let is_temp = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| {
                        name.ends_with(COMPRESSING_SUFFIX) || name.ends_with(TRIMMING_SUFFIX)
                    });
                if is_temp && path.is_file() {
                    remove_file_if_present(&path)?;
                }
            }
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {}
        Err(err) => {
            return Err(err).with_context(|| {
                format!(
                    "failed to scan clips directory during recovery: {}",
                    clips_dir.display()
                )
            });
        }
    }

    db.reset_stuck_compressing()
}

/// Spawns the single sequential worker thread that owns all clip file mutations.
pub fn spawn_job_worker(
    db: Arc<Mutex<Database>>,
    events: broadcast::Sender<DaemonEvent>,
) -> JobHandle {
    let (tx, rx) = mpsc::channel();
    let active_compression: ActiveCompression = Arc::new(Mutex::new(None));
    let worker_active = Arc::clone(&active_compression);

    let join_handle = thread::Builder::new()
        .name("trophy-job-worker".to_string())
        .spawn(move || {
            let mut worker = JobWorker {
                db,
                events,
                rx,
                queue: VecDeque::new(),
                active_compression: worker_active,
                open_clip_id: None,
                pending_swap: None,
            };
            worker.run();
        })
        .expect("failed to spawn trophy-job-worker thread");

    JobHandle {
        tx,
        active_compression,
        join_handle: Arc::new(Mutex::new(Some(join_handle))),
    }
}

struct PendingSwap {
    clip_id: i64,
    raw_path: PathBuf,
    tmp_path: PathBuf,
    verified: ClipProbe,
    original_size_bytes: u64,
}

struct JobWorker {
    db: Arc<Mutex<Database>>,
    events: broadcast::Sender<DaemonEvent>,
    rx: Receiver<JobCommand>,
    queue: VecDeque<JobCommand>,
    active_compression: ActiveCompression,
    open_clip_id: Option<i64>,
    pending_swap: Option<PendingSwap>,
}

impl JobWorker {
    fn run(&mut self) {
        while let Some(cmd) = self.next_command() {
            match cmd {
                JobCommand::Compress {
                    clip_id,
                    trim_to_tail_secs,
                } => self.handle_compress(clip_id, trim_to_tail_secs),
                JobCommand::ApplyTrim {
                    clip_id,
                    start_secs,
                    end_secs,
                } => self.handle_apply_trim(clip_id, start_secs, end_secs),
                JobCommand::DeleteClip { clip_id } => self.handle_delete_clip(clip_id),
                JobCommand::SetOpenClip { clip_id } => self.handle_set_open_clip(clip_id),
                JobCommand::RunPrune => self.handle_run_prune(),
                JobCommand::Shutdown => {
                    self.cleanup_pending_swap_on_shutdown();
                    break;
                }
            }
        }
    }

    fn next_command(&mut self) -> Option<JobCommand> {
        self.drain_commands();
        if let Some(cmd) = self.queue.pop_front() {
            return Some(cmd);
        }

        let first = self.rx.recv().ok()?;
        self.enqueue_command(first);
        self.drain_commands();
        self.queue.pop_front()
    }

    fn drain_commands(&mut self) {
        while let Ok(cmd) = self.rx.try_recv() {
            self.enqueue_command(cmd);
        }
    }

    fn enqueue_command(&mut self, cmd: JobCommand) {
        match &cmd {
            JobCommand::ApplyTrim { clip_id, .. } => {
                let target = *clip_id;
                self.queue
                    .retain(|queued| !matches!(queued, JobCommand::Compress { clip_id, .. } if *clip_id == target));
                self.discard_pending_swap_for(target);
            }
            JobCommand::DeleteClip { clip_id } => {
                let target = *clip_id;
                self.queue.retain(|queued| {
                    !matches!(
                        queued,
                        JobCommand::Compress { clip_id, .. } | JobCommand::ApplyTrim { clip_id, .. }
                        if *clip_id == target
                    )
                });
                self.discard_pending_swap_for(target);
            }
            JobCommand::Compress { .. }
            | JobCommand::SetOpenClip { .. }
            | JobCommand::RunPrune
            | JobCommand::Shutdown => {}
        }
        self.queue.push_back(cmd);
    }

    fn discard_pending_swap_for(&mut self, clip_id: i64) {
        if self
            .pending_swap
            .as_ref()
            .is_some_and(|pending| pending.clip_id == clip_id)
        {
            if let Some(pending) = self.pending_swap.take() {
                let _ = remove_file_if_present(&pending.tmp_path);
            }
        }
    }

    fn cleanup_pending_swap_on_shutdown(&mut self) {
        if let Some(pending) = self.pending_swap.take() {
            let _ = remove_file_if_present(&pending.tmp_path);
            let _ = self.lock_db().set_compression_state(
                pending.clip_id,
                CompressionStatus::None,
                None,
            );
        }
    }

    fn handle_set_open_clip(&mut self, clip_id: Option<i64>) {
        self.open_clip_id = clip_id;
        if self
            .pending_swap
            .as_ref()
            .is_some_and(|pending| Some(pending.clip_id) != self.open_clip_id)
        {
            if let Some(pending) = self.pending_swap.take() {
                self.commit_pending_swap(pending);
            }
        }
    }

    fn handle_compress(&mut self, clip_id: i64, trim_to_tail_secs: Option<f64>) {
        self.discard_pending_swap_for(clip_id);

        let (clip, settings) = {
            let db = self.lock_db();
            let clip = match db.get_clip(clip_id) {
                Ok(Some(clip)) => clip,
                Ok(None) => return,
                Err(err) => {
                    self.emit_compression_failed(clip_id, err.to_string());
                    return;
                }
            };
            let settings = match db.load_settings() {
                Ok(settings) => settings,
                Err(err) => {
                    self.fail_clip_compression(clip_id, err.to_string());
                    return;
                }
            };
            if let Err(err) = db.set_compression_state(clip_id, CompressionStatus::Compressing, None)
            {
                self.emit_compression_failed(clip_id, err.to_string());
                return;
            }
            (clip, settings)
        };
        self.emit(DaemonEvent::ClipUpdated { clip_id });

        let raw_path = PathBuf::from(&clip.file_path);
        let original_probe = match media::probe_clip(&raw_path) {
            Ok(probe) => probe,
            Err(err) => {
                self.fail_clip_compression(clip_id, format!("failed to probe original clip: {err}"));
                return;
            }
        };
        let original_size_bytes = clip.original_size_bytes.unwrap_or(original_probe.size_bytes);
        let tail_trim = trim_to_tail_secs
            .and_then(|target| media::compute_tail_trim_window(original_probe.duration_secs, target));
        let expected_probe = ClipProbe {
            duration_secs: tail_trim.map_or(original_probe.duration_secs, |(_, target)| target),
            ..original_probe.clone()
        };
        let tmp_path = temp_path_with_suffix(&raw_path, COMPRESSING_SUFFIX);

        let cancel_flag = Arc::new(AtomicBool::new(false));
        self.set_active_compression(Some((clip_id, Arc::clone(&cancel_flag))));

        let events_tx = self.events.clone();
        let compress_res = media::compress_clip_with_tail_trim(
            &raw_path,
            &tmp_path,
            settings.encoder,
            settings.compression_preset,
            original_probe.duration_secs,
            trim_to_tail_secs,
            &cancel_flag,
            move |percent| {
                let _ = events_tx.send(DaemonEvent::CompressionProgress { clip_id, percent });
            },
        );

        if cancel_flag.load(Ordering::Relaxed) {
            self.set_active_compression(None);
            let _ = remove_file_if_present(&tmp_path);
            self.reset_cancelled_compression(clip_id);
            return;
        }

        if let Err(err) = compress_res {
            self.set_active_compression(None);
            let _ = remove_file_if_present(&tmp_path);
            self.fail_clip_compression(clip_id, err.to_string());
            return;
        }

        let verified = match media::verify_clip_replacement(&expected_probe, &tmp_path) {
            Ok(probe) => probe,
            Err(err) => {
                self.set_active_compression(None);
                let _ = remove_file_if_present(&tmp_path);
                if cancel_flag.load(Ordering::Relaxed) {
                    self.reset_cancelled_compression(clip_id);
                } else {
                    self.fail_clip_compression(clip_id, format!("verification failed: {err}"));
                }
                return;
            }
        };

        self.set_active_compression(None);
        self.drain_commands();

        if cancel_flag.load(Ordering::Relaxed) || self.queue_cancels_compression(clip_id) {
            let _ = remove_file_if_present(&tmp_path);
            self.reset_cancelled_compression(clip_id);
            return;
        }

        let pending = PendingSwap {
            clip_id,
            raw_path,
            tmp_path,
            verified,
            original_size_bytes,
        };

        if self.effective_open_clip_id() == Some(clip_id) {
            self.pending_swap = Some(pending);
        } else {
            self.commit_pending_swap(pending);
        }
    }

    fn queue_cancels_compression(&self, clip_id: i64) -> bool {
        self.queue.iter().any(|cmd| match cmd {
            JobCommand::ApplyTrim { clip_id: id, .. } | JobCommand::DeleteClip { clip_id: id } => {
                *id == clip_id
            }
            JobCommand::Shutdown => true,
            JobCommand::Compress { .. }
            | JobCommand::SetOpenClip { .. }
            | JobCommand::RunPrune => false,
        })
    }

    fn effective_open_clip_id(&self) -> Option<i64> {
        self.queue
            .iter()
            .rev()
            .find_map(|cmd| match cmd {
                JobCommand::SetOpenClip { clip_id } => Some(*clip_id),
                _ => None,
            })
            .unwrap_or(self.open_clip_id)
    }

    fn commit_pending_swap(&mut self, pending: PendingSwap) {
        let clip = {
            let db = self.lock_db();
            match db.get_clip(pending.clip_id) {
                Ok(Some(clip)) => clip,
                Ok(None) => {
                    let _ = remove_file_if_present(&pending.tmp_path);
                    return;
                }
                Err(err) => {
                    let _ = remove_file_if_present(&pending.tmp_path);
                    self.emit_compression_failed(pending.clip_id, err.to_string());
                    return;
                }
            }
        };

        if let Err(err) = std::fs::rename(&pending.tmp_path, &pending.raw_path) {
            let _ = remove_file_if_present(&pending.tmp_path);
            self.fail_clip_compression(
                pending.clip_id,
                format!(
                    "failed to replace {} with compressed clip: {err}",
                    pending.raw_path.display()
                ),
            );
            return;
        }

        let db_res = {
            let db = self.lock_db();
            db.update_after_file_mutation(
                pending.clip_id,
                pending.verified.duration_secs,
                pending.verified.width,
                pending.verified.height,
                pending.verified.fps,
                &pending.verified.codec,
                pending.verified.audio_track_count,
                pending.verified.size_bytes,
                Some(pending.original_size_bytes),
                clip.trim_start_secs,
                clip.trim_end_secs,
            )
            .and_then(|()| {
                db.set_compression_state(pending.clip_id, CompressionStatus::Done, None)
            })
        };

        if let Err(err) = db_res {
            self.emit_compression_failed(pending.clip_id, err.to_string());
            return;
        }

        self.emit(DaemonEvent::CompressionFinished {
            clip_id: pending.clip_id,
        });
        self.emit(DaemonEvent::ClipUpdated {
            clip_id: pending.clip_id,
        });
    }

    fn handle_apply_trim(&mut self, clip_id: i64, start_secs: f64, end_secs: f64) {
        self.discard_pending_swap_for(clip_id);

        let (clip, settings) = {
            let db = self.lock_db();
            let clip = match db.get_clip(clip_id) {
                Ok(Some(clip)) => clip,
                Ok(None) => return,
                Err(err) => {
                    eprintln!("trophy-daemon: failed to load clip {clip_id} for trim: {err}");
                    return;
                }
            };
            let settings = match db.load_settings() {
                Ok(settings) => settings,
                Err(err) => {
                    eprintln!("trophy-daemon: failed to load settings for trim: {err}");
                    return;
                }
            };
            (clip, settings)
        };

        let raw_path = PathBuf::from(&clip.file_path);
        let original_probe = match media::probe_clip(&raw_path) {
            Ok(probe) => probe,
            Err(err) => {
                eprintln!("trophy-daemon: failed to probe clip {clip_id} before trim: {err}");
                self.reset_in_progress_compression(clip_id, clip.compression_status);
                return;
            }
        };

        let tmp_path = temp_path_with_suffix(&raw_path, TRIMMING_SUFFIX);
        if let Err(err) = media::trim_clip(
            &raw_path,
            &tmp_path,
            start_secs,
            end_secs,
            settings.encoder,
            settings.compression_preset,
        ) {
            let _ = remove_file_if_present(&tmp_path);
            eprintln!("trophy-daemon: trim failed for clip {clip_id}: {err}");
            self.reset_in_progress_compression(clip_id, clip.compression_status);
            return;
        }

        let expected = ClipProbe {
            duration_secs: end_secs - start_secs,
            ..original_probe
        };
        let verified = match media::verify_clip_replacement(&expected, &tmp_path) {
            Ok(probe) => probe,
            Err(err) => {
                let _ = remove_file_if_present(&tmp_path);
                eprintln!("trophy-daemon: trim verification failed for clip {clip_id}: {err}");
                self.reset_in_progress_compression(clip_id, clip.compression_status);
                return;
            }
        };

        if let Err(err) = std::fs::rename(&tmp_path, &raw_path) {
            let _ = remove_file_if_present(&tmp_path);
            eprintln!(
                "trophy-daemon: failed to replace {} with trimmed clip: {err}",
                raw_path.display()
            );
            self.reset_in_progress_compression(clip_id, clip.compression_status);
            return;
        }

        if let Some(thumb) = clip.thumbnail_path.as_deref() {
            if let Err(err) =
                media::generate_thumbnail(&raw_path, Path::new(thumb), verified.duration_secs)
            {
                eprintln!(
                    "trophy-daemon: failed to regenerate thumbnail for trimmed clip {clip_id}: {err}"
                );
            }
        }

        let db_res = {
            let db = self.lock_db();
            // Clear trim markers once the trim has been baked permanently into the file.
            db.update_after_file_mutation(
                clip_id,
                verified.duration_secs,
                verified.width,
                verified.height,
                verified.fps,
                &verified.codec,
                verified.audio_track_count,
                verified.size_bytes,
                clip.original_size_bytes,
                None,
                None,
            )
            .and_then(|()| {
                if matches!(
                    clip.compression_status,
                    CompressionStatus::Queued | CompressionStatus::Compressing
                ) {
                    db.set_compression_state(clip_id, CompressionStatus::None, None)
                } else {
                    Ok(())
                }
            })
        };

        if let Err(err) = db_res {
            eprintln!("trophy-daemon: failed to update DB after trimming clip {clip_id}: {err}");
            return;
        }

        self.emit(DaemonEvent::ClipUpdated { clip_id });
    }

    fn handle_delete_clip(&mut self, clip_id: i64) {
        self.discard_pending_swap_for(clip_id);
        if self.open_clip_id == Some(clip_id) {
            self.open_clip_id = None;
        }

        let clip = {
            let db = self.lock_db();
            match db.get_clip(clip_id) {
                Ok(clip) => clip,
                Err(err) => {
                    eprintln!("trophy-daemon: failed to load clip {clip_id} for delete: {err}");
                    return;
                }
            }
        };

        let Some(clip) = clip else {
            return;
        };

        let raw_path = Path::new(&clip.file_path);
        for target in [
            raw_path.to_path_buf(),
            temp_path_with_suffix(raw_path, COMPRESSING_SUFFIX),
            temp_path_with_suffix(raw_path, TRIMMING_SUFFIX),
        ] {
            if let Err(err) = remove_file_if_present(&target) {
                eprintln!(
                    "trophy-daemon: failed to remove file {} during delete: {err}",
                    target.display()
                );
            }
        }
        if let Some(thumb) = clip.thumbnail_path.as_deref() {
            if let Err(err) = remove_file_if_present(Path::new(thumb)) {
                eprintln!("trophy-daemon: failed to remove thumbnail {thumb} during delete: {err}");
            }
        }

        if let Err(err) = self.lock_db().delete_clip(clip_id) {
            eprintln!("trophy-daemon: failed to delete DB row for clip {clip_id}: {err}");
            return;
        }

        self.emit(DaemonEvent::ClipDeleted { clip_id });
    }

    fn handle_run_prune(&mut self) {
        let mut protected = HashSet::new();
        if let Some(id) = self.open_clip_id {
            protected.insert(id);
        }
        if let Some(pending) = &self.pending_swap {
            protected.insert(pending.clip_id);
        }

        let pruned_res = {
            let db = self.lock_db();
            db.load_settings()
                .and_then(|settings| pruner::run_prune(&db, &settings, current_epoch_secs(), &protected))
        };

        match pruned_res {
            Ok(pruned_ids) => {
                for clip_id in pruned_ids {
                    self.emit(DaemonEvent::ClipPruned { clip_id });
                }
            }
            Err(err) => {
                eprintln!("trophy-daemon: auto-prune failed: {err}");
            }
        }
    }

    fn reset_cancelled_compression(&self, clip_id: i64) {
        let db_res = self
            .lock_db()
            .set_compression_state(clip_id, CompressionStatus::None, None);
        if db_res.is_ok() {
            self.emit(DaemonEvent::ClipUpdated { clip_id });
        }
    }

    fn reset_in_progress_compression(&self, clip_id: i64, status: CompressionStatus) {
        if matches!(
            status,
            CompressionStatus::Queued | CompressionStatus::Compressing
        ) {
            self.reset_cancelled_compression(clip_id);
        }
    }

    fn fail_clip_compression(&self, clip_id: i64, error: String) {
        let _ = self
            .lock_db()
            .set_compression_state(clip_id, CompressionStatus::Failed, Some(&error));
        self.emit_compression_failed(clip_id, error);
    }

    fn emit_compression_failed(&self, clip_id: i64, error: String) {
        self.emit(DaemonEvent::CompressionFailed { clip_id, error });
    }

    fn emit(&self, event: DaemonEvent) {
        let _ = self.events.send(event);
    }

    fn set_active_compression(&self, active: Option<(i64, Arc<AtomicBool>)>) {
        if let Ok(mut guard) = self.active_compression.lock() {
            *guard = active;
        }
    }

    fn lock_db(&self) -> std::sync::MutexGuard<'_, Database> {
        self.db.lock().expect("database mutex poisoned")
    }
}

fn temp_path_with_suffix(raw: &Path, suffix: &str) -> PathBuf {
    let mut os = raw.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

fn remove_file_if_present(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

fn current_epoch_secs() -> i64 {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    i64::try_from(secs).unwrap_or(i64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
    use std::time::{Duration, Instant};
    use tempfile::TempDir;
    use trophy_core::media::probe_clip;
    use trophy_core::models::{AppSettings, CompressionPreset, CompressionStatus, Encoder, NewClip};

    fn generate_two_track_opus_mkv(path: &Path, duration_secs: &str) {
        generate_sized_two_track_opus_mkv(path, "320x180", duration_secs);
    }

    fn generate_sized_two_track_opus_mkv(path: &Path, size: &str, duration_secs: &str) {
        let video_src = format!("testsrc=size={size}:rate=30:duration={duration_secs}");
        let audio_1 = format!("sine=frequency=440:duration={duration_secs}");
        let audio_2 = format!("sine=frequency=880:duration={duration_secs}");
        let output = Command::new("ffmpeg")
            .args([
                "-y",
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                &video_src,
                "-f",
                "lavfi",
                "-i",
                &audio_1,
                "-f",
                "lavfi",
                "-i",
                &audio_2,
                "-map",
                "0:v:0",
                "-map",
                "1:a:0",
                "-map",
                "2:a:0",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "libopus",
                "-b:a",
                "64k",
            ])
            .arg(path)
            .output()
            .expect("ffmpeg must be installed to run job queue tests");
        assert!(
            output.status.success(),
            "ffmpeg failed ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn insert_clip_for_file(db: &Database, path: &Path, status: CompressionStatus) -> i64 {
        let probe = probe_clip(path).expect("probe fixture");
        db.insert_clip(&NewClip {
            file_path: path.to_string_lossy().into_owned(),
            thumbnail_path: None,
            title: "Test Clip".to_string(),
            game_name: "CS2".to_string(),
            window_title: Some("CS2".to_string()),
            description: String::new(),
            created_at: 1_700_000_000,
            duration_secs: probe.duration_secs,
            width: probe.width,
            height: probe.height,
            fps: probe.fps,
            codec: probe.codec,
            audio_track_count: probe.audio_track_count,
            size_bytes: probe.size_bytes,
            original_size_bytes: None,
            is_saved: false,
            compression_status: status,
            compression_error: None,
            trim_start_secs: None,
            trim_end_secs: None,
        })
        .expect("insert clip")
    }

    fn recv_event_matching(
        rx: &mut broadcast::Receiver<DaemonEvent>,
        timeout: Duration,
        mut pred: impl FnMut(&DaemonEvent) -> bool,
    ) -> DaemonEvent {
        let deadline = Instant::now() + timeout;
        loop {
            match rx.try_recv() {
                Ok(ev) if pred(&ev) => return ev,
                Ok(_) => continue,
                Err(broadcast::error::TryRecvError::Lagged(_)) => continue,
                Err(broadcast::error::TryRecvError::Empty) => {
                    assert!(
                        Instant::now() < deadline,
                        "timed out waiting for expected DaemonEvent"
                    );
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(broadcast::error::TryRecvError::Closed) => {
                    panic!("event channel closed unexpectedly");
                }
            }
        }
    }

    fn temp_compressing_path(raw: &Path) -> PathBuf {
        temp_path_with_suffix(raw, COMPRESSING_SUFFIX)
    }

    #[test]
    fn recover_cleans_stray_temp_files_and_resets_db() {
        let dir = TempDir::new().expect("tempdir");
        let clips_dir = dir.path();
        let raw_path = clips_dir.join("a.mkv");
        let stray_temp = clips_dir.join("a.mkv.compressing.mkv");
        std::fs::write(&raw_path, b"raw-video-bytes").expect("write raw");
        std::fs::write(&stray_temp, b"partial-temp-bytes").expect("write temp");

        let db = Database::open_in_memory().expect("open db");
        let id = db
            .insert_clip(&NewClip {
                file_path: raw_path.to_string_lossy().into_owned(),
                thumbnail_path: None,
                title: "Stuck Clip".to_string(),
                game_name: "CS2".to_string(),
                window_title: None,
                description: String::new(),
                created_at: 1_700_000_000,
                duration_secs: 10.0,
                width: 1920,
                height: 1080,
                fps: 60.0,
                codec: "hevc".to_string(),
                audio_track_count: 2,
                size_bytes: 15,
                original_size_bytes: None,
                is_saved: false,
                compression_status: CompressionStatus::Compressing,
                compression_error: None,
                trim_start_secs: None,
                trim_end_secs: None,
            })
            .expect("insert clip");

        let reset_ids = recover_interrupted_jobs(&db, clips_dir).expect("recover");
        assert_eq!(reset_ids, vec![id]);
        assert!(!stray_temp.exists(), "stray temp file must be deleted");
        assert_eq!(
            std::fs::read(&raw_path).expect("raw file must remain"),
            b"raw-video-bytes"
        );

        let clip = db.get_clip(id).expect("query clip").expect("clip exists");
        assert_eq!(clip.compression_status, CompressionStatus::Failed);
    }

    #[test]
    fn compression_defers_swap_while_clip_is_open() {
        let dir = TempDir::new().expect("tempdir");
        let raw_path = dir.path().join("open_clip.mkv");
        generate_two_track_opus_mkv(&raw_path, "1.5");
        let original_bytes = std::fs::read(&raw_path).expect("read original bytes");
        let temp_path = temp_compressing_path(&raw_path);

        let db = Database::open_in_memory().expect("open db");
        db.save_settings(&AppSettings {
            encoder: Encoder::X264,
            compression_preset: CompressionPreset::Fast,
            clips_dir: dir.path().to_string_lossy().into_owned(),
            ..AppSettings::default()
        })
        .expect("save settings");
        let id = insert_clip_for_file(&db, &raw_path, CompressionStatus::Queued);

        let (events_tx, mut events_rx) = broadcast::channel(64);
        let worker = spawn_job_worker(Arc::new(Mutex::new(db)), events_tx);

        worker
            .send(JobCommand::SetOpenClip { clip_id: Some(id) })
            .expect("set open clip");
        worker
            .send(JobCommand::Compress {
                clip_id: id,
                trim_to_tail_secs: None,
            })
            .expect("enqueue compress");

        recv_event_matching(&mut events_rx, Duration::from_secs(15), |ev| {
            matches!(
                ev,
                DaemonEvent::CompressionProgress {
                    clip_id,
                    percent: 100
                } if *clip_id == id
            )
        });

        // Give the worker a moment to finish verify_clip_replacement and park the swap.
        std::thread::sleep(Duration::from_millis(200));

        assert!(
            temp_path.exists(),
            "compressed temp file should be retained while swap is deferred"
        );
        assert_eq!(
            std::fs::read(&raw_path).expect("read raw while open"),
            original_bytes,
            "original file must NOT be replaced while clip is open"
        );

        worker
            .send(JobCommand::SetOpenClip { clip_id: None })
            .expect("close clip");

        recv_event_matching(&mut events_rx, Duration::from_secs(5), |ev| {
            matches!(ev, DaemonEvent::CompressionFinished { clip_id } if *clip_id == id)
        });
        recv_event_matching(&mut events_rx, Duration::from_secs(5), |ev| {
            matches!(ev, DaemonEvent::ClipUpdated { clip_id } if *clip_id == id)
        });
        assert!(!temp_path.exists(), "temp file should be moved into place");

        worker.send(JobCommand::Shutdown).expect("shutdown");
    }

    #[test]
    fn delete_cancels_queued_compression() {
        let dir = TempDir::new().expect("tempdir");
        let raw_path = dir.path().join("delete_me.mkv");
        generate_two_track_opus_mkv(&raw_path, "1.5");
        let temp_path = temp_compressing_path(&raw_path);

        let db = Database::open_in_memory().expect("open db");
        db.save_settings(&AppSettings {
            encoder: Encoder::X264,
            compression_preset: CompressionPreset::Fast,
            clips_dir: dir.path().to_string_lossy().into_owned(),
            ..AppSettings::default()
        })
        .expect("save settings");
        let id = insert_clip_for_file(&db, &raw_path, CompressionStatus::Queued);
        let db = Arc::new(Mutex::new(db));

        let (events_tx, mut events_rx) = broadcast::channel(64);
        let worker = spawn_job_worker(Arc::clone(&db), events_tx);

        worker
            .send(JobCommand::Compress {
                clip_id: id,
                trim_to_tail_secs: None,
            })
            .expect("enqueue compress");
        worker
            .send(JobCommand::DeleteClip { clip_id: id })
            .expect("enqueue delete");

        recv_event_matching(&mut events_rx, Duration::from_secs(10), |ev| {
            matches!(ev, DaemonEvent::ClipDeleted { clip_id } if *clip_id == id)
        });

        assert!(!raw_path.exists(), "raw clip file must be deleted");
        assert!(!temp_path.exists(), "no stray temp file may remain");
        assert!(
            db.lock()
                .expect("db lock")
                .get_clip(id)
                .expect("get_clip")
                .is_none(),
            "clip row must be deleted"
        );

        worker.send(JobCommand::Shutdown).expect("shutdown");
    }

    #[test]
    fn apply_trim_replaces_file_preserves_audio_and_updates_db() {
        let dir = TempDir::new().expect("tempdir");
        let raw_path = dir.path().join("trim_me.mkv");
        let thumb_path = dir.path().join("trim_me.jpg");
        generate_two_track_opus_mkv(&raw_path, "2.5");
        std::fs::write(&thumb_path, b"old-thumb").expect("write old thumb");

        let db = Database::open_in_memory().expect("open db");
        db.save_settings(&AppSettings {
            encoder: Encoder::X264,
            compression_preset: CompressionPreset::Fast,
            clips_dir: dir.path().to_string_lossy().into_owned(),
            ..AppSettings::default()
        })
        .expect("save settings");
        let id = insert_clip_for_file(&db, &raw_path, CompressionStatus::None);
        db.set_thumbnail_path(id, Some(&thumb_path.to_string_lossy()))
            .expect("set thumbnail path");
        let db = Arc::new(Mutex::new(db));

        let (events_tx, mut events_rx) = broadcast::channel(64);
        let worker = spawn_job_worker(Arc::clone(&db), events_tx);

        worker
            .send(JobCommand::ApplyTrim {
                clip_id: id,
                start_secs: 0.5,
                end_secs: 1.5,
            })
            .expect("enqueue trim");

        recv_event_matching(&mut events_rx, Duration::from_secs(15), |ev| {
            matches!(ev, DaemonEvent::ClipUpdated { clip_id } if *clip_id == id)
        });

        let clip = db
            .lock()
            .expect("db lock")
            .get_clip(id)
            .expect("get_clip")
            .expect("clip exists");
        assert_eq!(clip.audio_track_count, 2);
        assert!(
            (clip.duration_secs - 1.0).abs() < 0.5,
            "expected ~1.0s trimmed duration, got {}",
            clip.duration_secs
        );
        assert_eq!(clip.trim_start_secs, None);
        assert_eq!(clip.trim_end_secs, None);
        assert!(!temp_path_with_suffix(&raw_path, TRIMMING_SUFFIX).exists());
        assert!(
            std::fs::metadata(&thumb_path)
                .expect("stat thumb")
                .len()
                > b"old-thumb".len() as u64,
            "thumbnail should be regenerated after trim"
        );

        worker.send(JobCommand::Shutdown).expect("shutdown");
    }

    #[test]
    fn run_prune_protects_open_clip() {
        let dir = TempDir::new().expect("tempdir");
        let open_path = dir.path().join("open_old.mkv");
        let old_path = dir.path().join("unprotected_old.mkv");
        std::fs::write(&open_path, b"open").expect("write open");
        std::fs::write(&old_path, b"old").expect("write old");

        let db = Database::open_in_memory().expect("open db");
        db.save_settings(&AppSettings {
            auto_prune_enabled: true,
            max_unsaved_days: 7,
            max_unsaved_gb: 10,
            clips_dir: dir.path().to_string_lossy().into_owned(),
            ..AppSettings::default()
        })
        .expect("save settings");

        let ancient = current_epoch_secs() - 30 * 86_400;
        let open_id = db
            .insert_clip(&NewClip {
                file_path: open_path.to_string_lossy().into_owned(),
                thumbnail_path: None,
                title: "Open Old".to_string(),
                game_name: "CS2".to_string(),
                window_title: None,
                description: String::new(),
                created_at: ancient,
                duration_secs: 10.0,
                width: 320,
                height: 180,
                fps: 30.0,
                codec: "h264".to_string(),
                audio_track_count: 2,
                size_bytes: 4,
                original_size_bytes: None,
                is_saved: false,
                compression_status: CompressionStatus::None,
                compression_error: None,
                trim_start_secs: None,
                trim_end_secs: None,
            })
            .expect("insert open clip");
        let old_id = db
            .insert_clip(&NewClip {
                file_path: old_path.to_string_lossy().into_owned(),
                thumbnail_path: None,
                title: "Unprotected Old".to_string(),
                game_name: "CS2".to_string(),
                window_title: None,
                description: String::new(),
                created_at: ancient,
                duration_secs: 10.0,
                width: 320,
                height: 180,
                fps: 30.0,
                codec: "h264".to_string(),
                audio_track_count: 2,
                size_bytes: 3,
                original_size_bytes: None,
                is_saved: false,
                compression_status: CompressionStatus::None,
                compression_error: None,
                trim_start_secs: None,
                trim_end_secs: None,
            })
            .expect("insert old clip");
        let db = Arc::new(Mutex::new(db));

        let (events_tx, mut events_rx) = broadcast::channel(64);
        let worker = spawn_job_worker(Arc::clone(&db), events_tx);

        worker
            .send(JobCommand::SetOpenClip {
                clip_id: Some(open_id),
            })
            .expect("open clip");
        worker.send(JobCommand::RunPrune).expect("run prune");

        recv_event_matching(&mut events_rx, Duration::from_secs(5), |ev| {
            matches!(ev, DaemonEvent::ClipPruned { clip_id } if *clip_id == old_id)
        });

        assert!(open_path.exists(), "open clip must be protected from prune");
        assert!(!old_path.exists(), "unprotected old clip must be pruned");
        let guard = db.lock().expect("db lock");
        assert!(guard.get_clip(open_id).expect("get open").is_some());
        assert!(guard.get_clip(old_id).expect("get old").is_none());
        drop(guard);

        worker.send(JobCommand::Shutdown).expect("shutdown");
    }

    fn drain_events(rx: &mut broadcast::Receiver<DaemonEvent>) -> Vec<DaemonEvent> {
        let mut out = Vec::new();
        loop {
            match rx.try_recv() {
                Ok(ev) => out.push(ev),
                Err(broadcast::error::TryRecvError::Lagged(_)) => continue,
                Err(broadcast::error::TryRecvError::Empty)
                | Err(broadcast::error::TryRecvError::Closed) => break,
            }
        }
        out
    }

    #[test]
    fn set_open_clip_during_inflight_compress_defers_swap() {
        let dir = TempDir::new().expect("tempdir");
        let raw_path = dir.path().join("inflight_open.mkv");
        generate_sized_two_track_opus_mkv(&raw_path, "640x360", "5.0");
        let original_bytes = std::fs::read(&raw_path).expect("read original bytes");
        let temp_path = temp_compressing_path(&raw_path);

        let db = Database::open_in_memory().expect("open db");
        db.save_settings(&AppSettings {
            encoder: Encoder::X264,
            compression_preset: CompressionPreset::Compact,
            clips_dir: dir.path().to_string_lossy().into_owned(),
            ..AppSettings::default()
        })
        .expect("save settings");
        let id = insert_clip_for_file(&db, &raw_path, CompressionStatus::Queued);

        let (events_tx, mut events_rx) = broadcast::channel(128);
        let worker = spawn_job_worker(Arc::new(Mutex::new(db)), events_tx);

        // Start compressing while no clip is open.
        worker
            .send(JobCommand::Compress {
                clip_id: id,
                trim_to_tail_secs: None,
            })
            .expect("enqueue compress");

        // Wait until ffmpeg is actively in-flight (< 100% progress), then open the clip.
        recv_event_matching(&mut events_rx, Duration::from_secs(15), |ev| {
            matches!(
                ev,
                DaemonEvent::CompressionProgress { clip_id, percent }
                if *clip_id == id && *percent < 100
            )
        });
        worker
            .send(JobCommand::SetOpenClip { clip_id: Some(id) })
            .expect("open clip mid-compression");

        recv_event_matching(&mut events_rx, Duration::from_secs(30), |ev| {
            matches!(
                ev,
                DaemonEvent::CompressionProgress {
                    clip_id,
                    percent: 100
                } if *clip_id == id
            )
        });

        // Allow verification and parking to complete.
        std::thread::sleep(Duration::from_millis(200));

        let mid_events = drain_events(&mut events_rx);
        assert!(
            !mid_events.iter().any(
                |ev| matches!(ev, DaemonEvent::CompressionFinished { clip_id } if *clip_id == id)
            ),
            "CompressionFinished must NOT fire while clip is open, got {mid_events:?}"
        );
        assert!(
            temp_path.exists(),
            "compressed temp file should be retained while clip is open"
        );
        assert_eq!(
            std::fs::read(&raw_path).expect("read raw while open"),
            original_bytes,
            "original file must NOT be replaced when clip was opened during compression"
        );

        worker
            .send(JobCommand::SetOpenClip { clip_id: None })
            .expect("close clip");

        recv_event_matching(&mut events_rx, Duration::from_secs(5), |ev| {
            matches!(ev, DaemonEvent::CompressionFinished { clip_id } if *clip_id == id)
        });
        recv_event_matching(&mut events_rx, Duration::from_secs(5), |ev| {
            matches!(ev, DaemonEvent::ClipUpdated { clip_id } if *clip_id == id)
        });
        assert!(!temp_path.exists(), "temp file should be moved into place");

        worker.send(JobCommand::Shutdown).expect("shutdown");
    }

    #[test]
    fn apply_trim_cancels_inflight_compression_cleanly() {
        let dir = TempDir::new().expect("tempdir");
        let raw_path = dir.path().join("inflight_trim.mkv");
        generate_sized_two_track_opus_mkv(&raw_path, "640x360", "5.0");
        let temp_comp = temp_compressing_path(&raw_path);
        let temp_trim = temp_path_with_suffix(&raw_path, TRIMMING_SUFFIX);

        let db = Database::open_in_memory().expect("open db");
        db.save_settings(&AppSettings {
            encoder: Encoder::X264,
            compression_preset: CompressionPreset::Compact,
            clips_dir: dir.path().to_string_lossy().into_owned(),
            ..AppSettings::default()
        })
        .expect("save settings");
        let id = insert_clip_for_file(&db, &raw_path, CompressionStatus::Queued);
        let db = Arc::new(Mutex::new(db));

        let (events_tx, mut events_rx) = broadcast::channel(128);
        let worker = spawn_job_worker(Arc::clone(&db), events_tx);

        worker
            .send(JobCommand::Compress {
                clip_id: id,
                trim_to_tail_secs: None,
            })
            .expect("enqueue compress");

        recv_event_matching(&mut events_rx, Duration::from_secs(15), |ev| {
            matches!(
                ev,
                DaemonEvent::CompressionProgress { clip_id, percent }
                if *clip_id == id && *percent < 100
            )
        });

        worker
            .send(JobCommand::ApplyTrim {
                clip_id: id,
                start_secs: 0.5,
                end_secs: 1.5,
            })
            .expect("enqueue trim mid-compression");

        let deadline = Instant::now() + Duration::from_secs(30);
        let mut saw_failed = false;
        let mut saw_finished = false;
        loop {
            for ev in drain_events(&mut events_rx) {
                match ev {
                    DaemonEvent::CompressionFailed { clip_id, .. } if clip_id == id => {
                        saw_failed = true;
                    }
                    DaemonEvent::CompressionFinished { clip_id } if clip_id == id => {
                        saw_finished = true;
                    }
                    _ => {}
                }
            }
            let clip = db
                .lock()
                .expect("db lock")
                .get_clip(id)
                .expect("get clip")
                .expect("clip exists");
            if (clip.duration_secs - 1.0).abs() < 0.5
                && clip.compression_status == CompressionStatus::None
            {
                assert_eq!(clip.audio_track_count, 2);
                break;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for trim after cancelling compression; clip={clip:?}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }

        assert!(
            !saw_failed,
            "cancelled in-flight compression must not emit CompressionFailed"
        );
        assert!(
            !saw_finished,
            "cancelled in-flight compression must not emit CompressionFinished"
        );
        assert!(!temp_comp.exists(), "no stray .compressing.mkv may remain");
        assert!(!temp_trim.exists(), "no stray .trimming.mkv may remain");

        worker.send(JobCommand::Shutdown).expect("shutdown");
    }

    #[test]
    fn delete_cancels_inflight_compression_cleanly() {
        let dir = TempDir::new().expect("tempdir");
        let raw_path = dir.path().join("inflight_delete.mkv");
        generate_sized_two_track_opus_mkv(&raw_path, "640x360", "5.0");
        let temp_comp = temp_compressing_path(&raw_path);

        let db = Database::open_in_memory().expect("open db");
        db.save_settings(&AppSettings {
            encoder: Encoder::X264,
            compression_preset: CompressionPreset::Compact,
            clips_dir: dir.path().to_string_lossy().into_owned(),
            ..AppSettings::default()
        })
        .expect("save settings");
        let id = insert_clip_for_file(&db, &raw_path, CompressionStatus::Queued);
        let db = Arc::new(Mutex::new(db));

        let (events_tx, mut events_rx) = broadcast::channel(128);
        let worker = spawn_job_worker(Arc::clone(&db), events_tx);

        worker
            .send(JobCommand::Compress {
                clip_id: id,
                trim_to_tail_secs: None,
            })
            .expect("enqueue compress");

        recv_event_matching(&mut events_rx, Duration::from_secs(15), |ev| {
            matches!(
                ev,
                DaemonEvent::CompressionProgress { clip_id, percent }
                if *clip_id == id && *percent < 100
            )
        });

        worker
            .send(JobCommand::DeleteClip { clip_id: id })
            .expect("enqueue delete mid-compression");

        let deadline = Instant::now() + Duration::from_secs(15);
        let mut saw_failed = false;
        let mut saw_finished = false;
        let mut saw_deleted = false;
        while !saw_deleted {
            for ev in drain_events(&mut events_rx) {
                match ev {
                    DaemonEvent::CompressionFailed { clip_id, .. } if clip_id == id => {
                        saw_failed = true;
                    }
                    DaemonEvent::CompressionFinished { clip_id } if clip_id == id => {
                        saw_finished = true;
                    }
                    DaemonEvent::ClipDeleted { clip_id } if clip_id == id => {
                        saw_deleted = true;
                    }
                    _ => {}
                }
            }
            if !saw_deleted {
                assert!(
                    Instant::now() < deadline,
                    "timed out waiting for ClipDeleted after cancelling in-flight compression"
                );
                std::thread::sleep(Duration::from_millis(15));
            }
        }

        assert!(
            !saw_failed,
            "cancelled in-flight compression must not emit CompressionFailed"
        );
        assert!(
            !saw_finished,
            "cancelled in-flight compression must not emit CompressionFinished"
        );
        assert!(!raw_path.exists(), "raw clip file must be deleted");
        assert!(!temp_comp.exists(), "no stray .compressing.mkv may remain");
        assert!(
            db.lock()
                .expect("db lock")
                .get_clip(id)
                .expect("get clip")
                .is_none(),
            "clip row must be deleted"
        );

        worker.send(JobCommand::Shutdown).expect("shutdown");
    }

    #[test]
    fn queued_state_helpers_respect_cancel_and_open_clip_order() {
        let (_tx, rx) = mpsc::channel();
        let (events_tx, _events_rx) = broadcast::channel(8);
        let db = Arc::new(Mutex::new(Database::open_in_memory().expect("open db")));
        let mut worker = JobWorker {
            db,
            events: events_tx,
            rx,
            queue: VecDeque::new(),
            active_compression: Arc::new(Mutex::new(None)),
            open_clip_id: Some(1),
            pending_swap: None,
        };

        assert_eq!(worker.effective_open_clip_id(), Some(1));
        assert!(!worker.queue_cancels_compression(1));

        // Queued SetOpenClip overrides fallback without mutating self.open_clip_id.
        worker.enqueue_command(JobCommand::SetOpenClip { clip_id: Some(2) });
        worker.enqueue_command(JobCommand::RunPrune);
        assert_eq!(worker.open_clip_id, Some(1));
        assert_eq!(worker.effective_open_clip_id(), Some(2));
        assert_eq!(worker.queue.len(), 2);

        worker.enqueue_command(JobCommand::SetOpenClip { clip_id: None });
        assert_eq!(worker.effective_open_clip_id(), None);

        worker.enqueue_command(JobCommand::ApplyTrim {
            clip_id: 2,
            start_secs: 0.0,
            end_secs: 1.0,
        });
        assert!(worker.queue_cancels_compression(2));
        assert!(!worker.queue_cancels_compression(1));

        worker.enqueue_command(JobCommand::DeleteClip { clip_id: 3 });
        assert!(worker.queue_cancels_compression(3));

        worker.enqueue_command(JobCommand::Shutdown);
        assert!(worker.queue_cancels_compression(1));
    }

    #[test]
    fn job_handle_join_waits_for_worker_exit_and_is_idempotent() {
        let db = Arc::new(Mutex::new(Database::open_in_memory().expect("open db")));
        let (events_tx, _events_rx) = broadcast::channel(8);
        let handle = spawn_job_worker(db, events_tx);
        let handle_clone = handle.clone();

        handle.join();
        handle_clone.join();
        assert!(handle.send(JobCommand::RunPrune).is_err());
    }

    #[test]
    fn compress_tail_trim_updates_duration_while_none_preserves_full_length() {
        let dir = TempDir::new().expect("tempdir");
        let trimmed_path = dir.path().join("tail_trimmed.mkv");
        let untrimmed_path = dir.path().join("untrimmed.mkv");
        generate_two_track_opus_mkv(&trimmed_path, "3.5");
        generate_two_track_opus_mkv(&untrimmed_path, "3.5");

        let db = Database::open_in_memory().expect("open db");
        db.save_settings(&AppSettings {
            encoder: Encoder::X264,
            compression_preset: CompressionPreset::Fast,
            clips_dir: dir.path().to_string_lossy().into_owned(),
            ..AppSettings::default()
        })
        .expect("save settings");
        let trimmed_id = insert_clip_for_file(&db, &trimmed_path, CompressionStatus::Queued);
        let untrimmed_id = insert_clip_for_file(&db, &untrimmed_path, CompressionStatus::Queued);
        let db = Arc::new(Mutex::new(db));

        let (events_tx, mut events_rx) = broadcast::channel(64);
        let worker = spawn_job_worker(Arc::clone(&db), events_tx);

        worker
            .send(JobCommand::Compress {
                clip_id: trimmed_id,
                trim_to_tail_secs: Some(2.0),
            })
            .expect("enqueue tail-trimmed compress");
        recv_event_matching(&mut events_rx, Duration::from_secs(20), |ev| {
            matches!(ev, DaemonEvent::CompressionFinished { clip_id } if *clip_id == trimmed_id)
        });

        worker
            .send(JobCommand::Compress {
                clip_id: untrimmed_id,
                trim_to_tail_secs: None,
            })
            .expect("enqueue untrimmed compress");
        recv_event_matching(&mut events_rx, Duration::from_secs(20), |ev| {
            matches!(ev, DaemonEvent::CompressionFinished { clip_id } if *clip_id == untrimmed_id)
        });

        let guard = db.lock().expect("lock db");
        let trimmed = guard
            .get_clip(trimmed_id)
            .expect("query trimmed")
            .expect("trimmed exists");
        assert_eq!(trimmed.audio_track_count, 2);
        assert!(
            (trimmed.duration_secs - 2.0).abs() < 0.25,
            "expected ~2.0s after tail trim, got {:.3}s",
            trimmed.duration_secs
        );

        let untrimmed = guard
            .get_clip(untrimmed_id)
            .expect("query untrimmed")
            .expect("untrimmed exists");
        assert_eq!(untrimmed.audio_track_count, 2);
        assert!(
            (untrimmed.duration_secs - 3.5).abs() < 0.25,
            "expected ~3.5s without tail trim, got {:.3}s",
            untrimmed.duration_secs
        );
        drop(guard);

        worker.join();
    }
}
