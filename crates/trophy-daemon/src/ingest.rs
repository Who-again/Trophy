use std::collections::{HashMap, HashSet};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context, Result};
use trophy_core::db::Database;
use trophy_core::media;
use trophy_core::models::{AppSettings, CompressionStatus, NewClip};
use trophy_core::paths::expand_tilde;

const INCOMING_POLL_INTERVAL: Duration = Duration::from_millis(100);
const STABLE_POLLS_REQUIRED: u8 = 4;
const PROBE_RETRY_ATTEMPTS: usize = 5;
const PROBE_RETRY_DELAY: Duration = Duration::from_millis(200);
const MAX_SLUG_LEN: usize = 48;
const MAX_COLLISION_ATTEMPTS: u32 = 10_000;
const CHIME_CANDIDATES: [&str; 3] = [
    "/usr/share/sounds/freedesktop/stereo/complete.oga",
    "/usr/share/sounds/freedesktop/stereo/message-new-instant.oga",
    "/usr/share/sounds/freedesktop/stereo/camera-shutter.oga",
];

/// Waits until a new non-empty `.mkv` file not in `known_files` stops growing across two polls.
pub fn wait_for_new_complete_mkv(
    incoming_dir: &Path,
    known_files: &HashSet<PathBuf>,
    timeout: Duration,
) -> Result<PathBuf> {
    wait_for_new_complete_mkv_cancelable(
        incoming_dir,
        known_files,
        timeout,
        &AtomicBool::new(false),
    )
}

/// Like [`wait_for_new_complete_mkv`], returning early if `cancel` is set.
pub fn wait_for_new_complete_mkv_cancelable(
    incoming_dir: &Path,
    known_files: &HashSet<PathBuf>,
    timeout: Duration,
    cancel: &AtomicBool,
) -> Result<PathBuf> {
    let deadline = Instant::now() + timeout;
    let mut observed_sizes: HashMap<PathBuf, (u64, u8)> = HashMap::new();

    loop {
        if cancel.load(Ordering::Relaxed) {
            bail!("cancelled waiting for completed .mkv");
        }

        let mut seen_this_poll = HashSet::new();

        match std::fs::read_dir(incoming_dir) {
            Ok(entries) => {
                let mut candidates: Vec<PathBuf> = entries
                    .filter_map(std::result::Result::ok)
                    .map(|entry| entry.path())
                    .filter(|path| is_mkv_file(path) && !known_files.contains(path))
                    .collect();
                candidates.sort();

                for path in candidates {
                    let meta = match std::fs::metadata(&path) {
                        Ok(meta) if meta.is_file() => meta,
                        Ok(_) | Err(_) => continue,
                    };
                    let size = meta.len();
                    if size == 0 {
                        observed_sizes.remove(&path);
                        continue;
                    }
                    seen_this_poll.insert(path.clone());
                    match observed_sizes.get(&path).copied() {
                        Some((prev_size, stable_count)) if prev_size == size => {
                            let next_count = stable_count.saturating_add(1);
                            if next_count >= STABLE_POLLS_REQUIRED {
                                return Ok(path);
                            }
                            observed_sizes.insert(path, (size, next_count));
                        }
                        _ => {
                            observed_sizes.insert(path, (size, 1));
                        }
                    }
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => {
                return Err(err).with_context(|| {
                    format!(
                        "failed to scan incoming directory {}",
                        incoming_dir.display()
                    )
                });
            }
        }

        observed_sizes.retain(|path, _| seen_this_poll.contains(path));

        let now = Instant::now();
        if now >= deadline {
            bail!(
                "timed out waiting for completed .mkv in {}",
                incoming_dir.display()
            );
        }
        thread::sleep(INCOMING_POLL_INTERVAL.min(deadline - now));
    }
}

fn probe_clip_with_retry(path: &Path, attempts: usize, delay: Duration) -> Result<media::ClipProbe> {
    let total = attempts.max(1);
    for attempt in 0..total {
        match media::probe_clip(path) {
            Ok(probe) => return Ok(probe),
            Err(err) => {
                if attempt + 1 < total {
                    thread::sleep(delay);
                } else {
                    return Err(err);
                }
            }
        }
    }
    unreachable!("probe_clip_with_retry always returns inside loop")
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct IncomingRecoveryReport {
    pub recovered_clip_ids: Vec<i64>,
    pub removed_corrupt_files: usize,
}

/// Recovers any leftover `.mkv` files in `.incoming` on startup:
/// valid clips are ingested into the library; 0-byte or unreadable corrupt files are deleted.
pub fn recover_incoming_clips(
    db: &Mutex<Database>,
    settings: &AppSettings,
    incoming_dir: &Path,
) -> IncomingRecoveryReport {
    recover_incoming_clips_with_min_age(
        db,
        settings,
        incoming_dir,
        Duration::ZERO,
        &AtomicBool::new(false),
    )
}

/// Like [`recover_incoming_clips`], skipping files modified more recently than `min_age`
/// so active recordings/saves in progress are never disturbed.
pub fn recover_incoming_clips_with_min_age(
    db: &Mutex<Database>,
    settings: &AppSettings,
    incoming_dir: &Path,
    min_age: Duration,
    cancel: &AtomicBool,
) -> IncomingRecoveryReport {
    let mut report = IncomingRecoveryReport::default();
    let entries = match std::fs::read_dir(incoming_dir) {
        Ok(entries) => entries,
        Err(_) => return report,
    };

    let mut candidates: Vec<(SystemTime, PathBuf)> = entries
        .filter_map(std::result::Result::ok)
        .filter_map(|entry| {
            let path = entry.path();
            if !is_mkv_file(&path) {
                return None;
            }
            let meta = std::fs::metadata(&path).ok()?;
            if !meta.is_file() {
                return None;
            }
            let modified = meta.modified().unwrap_or(UNIX_EPOCH);
            Some((modified, path))
        })
        .collect();
    candidates.sort();

    for (modified, path) in candidates {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let meta = match std::fs::metadata(&path) {
            Ok(meta) if meta.is_file() => meta,
            _ => continue,
        };
        if min_age > Duration::ZERO {
            let age_from_snapshot = modified.elapsed().unwrap_or(Duration::ZERO);
            let age_from_now = meta
                .modified()
                .ok()
                .and_then(|m| m.elapsed().ok())
                .unwrap_or(Duration::ZERO);
            if age_from_snapshot < min_age || age_from_now < min_age {
                continue;
            }
        }
        if meta.len() == 0 {
            match std::fs::remove_file(&path) {
                Ok(()) => {
                    eprintln!(
                        "trophy-daemon: removed empty leftover file {}",
                        path.display()
                    );
                    report.removed_corrupt_files += 1;
                }
                Err(err) => {
                    eprintln!(
                        "trophy-daemon: failed to remove empty leftover file {}: {err}",
                        path.display()
                    );
                }
            }
            continue;
        }

        match media::probe_clip(&path) {
            Ok(_) => match ingest_clip_file_shared(db, settings, &path, "Desktop", None) {
                Ok((clip_id, _)) => report.recovered_clip_ids.push(clip_id),
                Err(err) => {
                    eprintln!(
                        "trophy-daemon: failed to recover clip {}: {err}",
                        path.display()
                    );
                }
            },
            Err(err) => {
                eprintln!(
                    "trophy-daemon: removing corrupt leftover file {} ({err})",
                    path.display()
                );
                if std::fs::remove_file(&path).is_ok() {
                    report.removed_corrupt_files += 1;
                }
            }
        }
    }

    report
}

struct PreparedClip {
    clips_dir: PathBuf,
    new_clip: NewClip,
    duration_secs: f64,
}

fn prepare_clip_file(
    settings: &AppSettings,
    source_mkv: &Path,
    game_name: &str,
    window_title: Option<&str>,
) -> Result<PreparedClip> {
    let clips_dir = expand_tilde(&settings.clips_dir);
    std::fs::create_dir_all(&clips_dir)
        .with_context(|| format!("failed to create clips directory {}", clips_dir.display()))?;

    let probe = probe_clip_with_retry(source_mkv, PROBE_RETRY_ATTEMPTS, PROBE_RETRY_DELAY)?;

    let clean_game = match game_name.trim() {
        "" => "Desktop",
        trimmed => trimmed,
    };
    let clean_window = window_title
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let now_epoch_secs = current_epoch_secs();
    let timestamp = format_utc_timestamp(now_epoch_secs);
    let slug = slugify(clean_game);
    let dest_path = unique_clip_path(&clips_dir, &timestamp, &slug)?;

    move_file(source_mkv, &dest_path).with_context(|| {
        format!(
            "failed to move clip from {} to {}",
            source_mkv.display(),
            dest_path.display()
        )
    })?;

    let title = format!("{clean_game} {timestamp}");
    let duration_secs = probe.duration_secs;

    Ok(PreparedClip {
        clips_dir,
        duration_secs,
        new_clip: NewClip {
            file_path: dest_path.to_string_lossy().into_owned(),
            thumbnail_path: None,
            title,
            game_name: clean_game.to_string(),
            window_title: clean_window,
            description: String::new(),
            created_at: now_epoch_secs,
            duration_secs: probe.duration_secs,
            width: probe.width,
            height: probe.height,
            fps: probe.fps,
            codec: probe.codec,
            audio_track_count: probe.audio_track_count,
            size_bytes: probe.size_bytes,
            original_size_bytes: None,
            is_saved: false,
            compression_status: CompressionStatus::None,
            compression_error: None,
            trim_start_secs: None,
            trim_end_secs: None,
        },
    })
}

fn generate_thumbnail_for_clip(prepared: &PreparedClip, clip_id: i64) -> Option<String> {
    let thumb_path = prepared
        .clips_dir
        .join(".thumbnails")
        .join(format!("{clip_id}.jpg"));
    let dest_path = Path::new(&prepared.new_clip.file_path);
    match media::generate_thumbnail(dest_path, &thumb_path, prepared.duration_secs) {
        Ok(()) => Some(thumb_path.to_string_lossy().into_owned()),
        Err(err) => {
            // Keep the ingested clip even if thumbnail extraction fails so recordings are never orphaned.
            eprintln!("trophy-daemon: failed to generate thumbnail for clip {clip_id}: {err}");
            None
        }
    }
}

/// Moves a completed `.mkv` into `<clips_dir>`, probes metadata, inserts a DB row, and generates a thumbnail.
pub fn ingest_clip_file(
    db: &Database,
    settings: &AppSettings,
    source_mkv: &Path,
    game_name: &str,
    window_title: Option<&str>,
) -> Result<i64> {
    let prepared = prepare_clip_file(settings, source_mkv, game_name, window_title)?;
    let clip_id = db.insert_clip(&prepared.new_clip)?;
    if let Some(thumb_str) = generate_thumbnail_for_clip(&prepared, clip_id) {
        db.set_thumbnail_path(clip_id, Some(&thumb_str))?;
    }
    Ok(clip_id)
}

/// Metadata for a clip already moved out of `.incoming` and inserted into SQLite.
#[derive(Debug, Clone)]
pub struct IngestedClip {
    pub clip_id: i64,
    pub file_path: PathBuf,
    pub clips_dir: PathBuf,
    pub duration_secs: f64,
}

/// Moves, probes, and inserts a clip into SQLite without generating its thumbnail yet.
pub fn ingest_clip_without_thumbnail_shared(
    db: &Mutex<Database>,
    settings: &AppSettings,
    source_mkv: &Path,
    game_name: &str,
    window_title: Option<&str>,
) -> Result<IngestedClip> {
    let prepared = prepare_clip_file(settings, source_mkv, game_name, window_title)?;
    let clip_id = {
        let guard = db.lock().expect("database mutex poisoned");
        guard.insert_clip(&prepared.new_clip)?
    };
    Ok(IngestedClip {
        clip_id,
        file_path: PathBuf::from(prepared.new_clip.file_path),
        clips_dir: prepared.clips_dir,
        duration_secs: prepared.duration_secs,
    })
}

/// Generates a clip thumbnail and updates `thumbnail_path` in SQLite.
/// Returns `Ok(true)` when the thumbnail was created and persisted, or `Ok(false)` on non-fatal failure.
pub fn populate_clip_thumbnail_shared(
    db: &Mutex<Database>,
    ingested: &IngestedClip,
) -> Result<bool> {
    let thumb_path = ingested
        .clips_dir
        .join(".thumbnails")
        .join(format!("{}.jpg", ingested.clip_id));
    let thumb_str = match media::generate_thumbnail(
        &ingested.file_path,
        &thumb_path,
        ingested.duration_secs,
    ) {
        Ok(()) => thumb_path.to_string_lossy().into_owned(),
        Err(err) => {
            // Keep the ingested clip even if thumbnail extraction fails so recordings are never orphaned.
            eprintln!(
                "trophy-daemon: failed to generate thumbnail for clip {}: {err}",
                ingested.clip_id
            );
            return Ok(false);
        }
    };

    let guard = db.lock().expect("database mutex poisoned");
    guard.set_thumbnail_path(ingested.clip_id, Some(&thumb_str))?;
    Ok(true)
}

/// Moves, probes, inserts, and thumbnails a clip without holding `db` locked across disk or subprocess I/O.
pub fn ingest_clip_file_shared(
    db: &Mutex<Database>,
    settings: &AppSettings,
    source_mkv: &Path,
    game_name: &str,
    window_title: Option<&str>,
) -> Result<(i64, f64)> {
    let ingested =
        ingest_clip_without_thumbnail_shared(db, settings, source_mkv, game_name, window_title)?;
    let _ = populate_clip_thumbnail_shared(db, &ingested)?;
    Ok((ingested.clip_id, ingested.duration_secs))
}

/// Formats clip duration for notifications (`30.0` -> `"30s"`, `30.5` -> `"30.5s"`).
pub fn format_notify_duration(duration_secs: f64) -> String {
    let duration = if duration_secs.is_finite() && duration_secs >= 0.0 {
        duration_secs
    } else {
        0.0
    };
    let rounded_tenths = (duration * 10.0).round();
    if (rounded_tenths % 10.0).abs() < f64::EPSILON {
        format!("{}s", (rounded_tenths / 10.0) as u64)
    } else {
        format!("{:.1}s", rounded_tenths / 10.0)
    }
}

fn notify_saved_args(body: &str) -> [&str; 5] {
    ["--app-name=Trophy", "--icon=trophy", "--", "Clip saved", body]
}

fn notify_save_failed_args(body: &str) -> [&str; 6] {
    [
        "--app-name=Trophy",
        "--icon=trophy",
        "--urgency=critical",
        "--",
        "Clip save failed",
        body,
    ]
}

/// Sends a desktop notification and/or plays a save chime without failing if desktop tools are absent.
pub fn notify_clip_saved(game_name: &str, duration_secs: f64, notify: bool, chime: bool) {
    if notify {
        let clean_game = match game_name.trim() {
            "" => "Desktop".to_string(),
            trimmed => trimmed.to_string(),
        };
        let duration_label = format_notify_duration(duration_secs);
        let body = format!("{clean_game} ({duration_label})");
        // Wait inside a short thread so we neither block the caller nor leave zombie processes.
        thread::spawn(move || {
            let _ = Command::new("notify-send")
                .args(notify_saved_args(&body))
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        });
    }

    if chime {
        if let Some(sound_path) = CHIME_CANDIDATES.iter().find(|p| Path::new(p).is_file()) {
            let sound_path = (*sound_path).to_string();
            thread::spawn(move || {
                let _ = Command::new("pw-play")
                    .arg(&sound_path)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            });
        }
    }
}

/// Sends a critical desktop notification when a background clip ingest fails.
pub fn notify_clip_save_failed(reason: &str, notify: bool) {
    if !notify {
        return;
    }
    let body = match reason.trim() {
        "" => "Unknown error".to_string(),
        trimmed => trimmed.to_string(),
    };
    thread::spawn(move || {
        let _ = Command::new("notify-send")
            .args(notify_save_failed_args(&body))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    });
}

fn is_mkv_file(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("mkv"))
}

fn current_epoch_secs() -> i64 {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    i64::try_from(secs).unwrap_or(i64::MAX)
}

fn format_utc_timestamp(epoch_secs: i64) -> String {
    let clamped = epoch_secs.max(0);
    let days = clamped.div_euclid(86_400);
    let secs_of_day = clamped.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let second = secs_of_day % 60;
    format!("{year:04}{month:02}{day:02}-{hour:02}{minute:02}{second:02}")
}

// Howard Hinnant's Euclidean affine calendar conversion (UTC proleptic Gregorian).
fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (year, m as u32, d as u32)
}

fn slugify(input: &str) -> String {
    let mut slug = String::new();
    let mut prev_dash = false;

    for ch in input.chars() {
        if slug.len() >= MAX_SLUG_LEN {
            break;
        }
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !slug.is_empty() && !prev_dash {
            slug.push('-');
            prev_dash = true;
        }
    }

    let trimmed = slug.trim_end_matches('-');
    if trimmed.is_empty() {
        "clip".to_string()
    } else {
        trimmed.to_string()
    }
}

fn unique_clip_path(clips_dir: &Path, timestamp: &str, slug: &str) -> Result<PathBuf> {
    let primary = clips_dir.join(format!("{timestamp}_{slug}.mkv"));
    if !primary.exists() {
        return Ok(primary);
    }

    for suffix in 2..=MAX_COLLISION_ATTEMPTS {
        let candidate = clips_dir.join(format!("{timestamp}_{slug}_{suffix}.mkv"));
        if !candidate.exists() {
            return Ok(candidate);
        }
    }

    bail!(
        "could not allocate unique clip filename in {} for {timestamp}_{slug}",
        clips_dir.display()
    );
}

fn move_file(source: &Path, dest: &Path) -> Result<()> {
    match std::fs::rename(source, dest) {
        Ok(()) => Ok(()),
        Err(err) if err.raw_os_error() == Some(libc::EXDEV) => {
            let file_name = dest
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("clip.mkv");
            let temp_dest = dest.with_file_name(format!(".{file_name}.part"));
            let copy_res = (|| -> Result<()> {
                let mut reader = std::fs::File::open(source)?;
                let mut writer = std::fs::File::create(&temp_dest)?;
                std::io::copy(&mut reader, &mut writer)?;
                writer.sync_all()?;
                drop(writer);
                std::fs::rename(&temp_dest, dest)?;
                std::fs::remove_file(source)?;
                Ok(())
            })();
            if copy_res.is_err() {
                let _ = std::fs::remove_file(&temp_dest);
            }
            copy_res
        }
        Err(err) => Err(err.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
    use tempfile::TempDir;

    fn generate_two_track_opus_mkv(path: &Path, duration_secs: &str) {
        let video_src = format!("testsrc=size=320x180:rate=30:duration={duration_secs}");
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
            .expect("ffmpeg must be installed to run ingest tests");
        assert!(
            output.status.success(),
            "ffmpeg failed ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn ingest_moves_probes_thumbnails_and_inserts() {
        let dir = TempDir::new().expect("tempdir");
        let clips_dir = dir.path().join("clips");
        let incoming_dir = clips_dir.join(".incoming");
        std::fs::create_dir_all(&incoming_dir).expect("create incoming dir");

        let source_mkv = incoming_dir.join("replay_001.mkv");
        generate_two_track_opus_mkv(&source_mkv, "1.5");

        let db = Database::open_in_memory().expect("open db");
        let settings = AppSettings {
            clips_dir: clips_dir.to_string_lossy().into_owned(),
            ..AppSettings::default()
        };

        let clip_id = ingest_clip_file(
            &db,
            &settings,
            &source_mkv,
            "Counter-Strike 2",
            Some("Counter-Strike 2 - Mirage"),
        )
        .expect("ingest should succeed");

        let clip = db
            .get_clip(clip_id)
            .expect("get_clip query")
            .expect("clip row should exist");
        assert_eq!(clip.audio_track_count, 2);
        assert_eq!(clip.game_name, "Counter-Strike 2");
        assert_eq!(
            clip.window_title.as_deref(),
            Some("Counter-Strike 2 - Mirage")
        );
        assert!(Path::new(&clip.file_path).exists(), "moved mkv must exist");

        let expected_thumb = clips_dir.join(".thumbnails").join(format!("{clip_id}.jpg"));
        assert!(expected_thumb.exists(), "JPEG thumbnail must exist");
        assert!(
            std::fs::metadata(&expected_thumb)
                .expect("stat thumbnail")
                .len()
                > 0
        );
        assert_eq!(
            clip.thumbnail_path.as_deref(),
            Some(expected_thumb.to_string_lossy().as_ref())
        );

        let remaining_incoming: Vec<_> = std::fs::read_dir(&incoming_dir)
            .expect("read incoming dir")
            .collect();
        assert!(
            remaining_incoming.is_empty(),
            ".incoming must be empty after ingest, found {remaining_incoming:?}"
        );
    }

    #[test]
    fn wait_for_new_complete_mkv_ignores_known_and_empty_files() {
        let dir = TempDir::new().expect("tempdir");
        let incoming_dir = dir.path().join(".incoming");
        std::fs::create_dir_all(&incoming_dir).expect("create incoming dir");

        let known_path = incoming_dir.join("old.mkv");
        std::fs::write(&known_path, b"old-data").expect("write known file");
        let empty_path = incoming_dir.join("empty.mkv");
        std::fs::write(&empty_path, b"").expect("write empty file");
        let new_path = incoming_dir.join("fresh.mkv");
        std::fs::write(&new_path, b"fresh-mkv-bytes").expect("write fresh file");

        let known = HashSet::from([known_path]);
        let found = wait_for_new_complete_mkv(&incoming_dir, &known, Duration::from_secs(2))
            .expect("should detect completed fresh.mkv");
        assert_eq!(found, new_path);
    }

    #[test]
    fn slugify_and_timestamp_helpers_format_cleanly() {
        assert_eq!(slugify("Counter-Strike 2!"), "counter-strike-2");
        assert_eq!(slugify("   !!!   "), "clip");
        assert_eq!(slugify(&"a".repeat(80)).len(), MAX_SLUG_LEN);
        assert_eq!(format_utc_timestamp(0), "19700101-000000");
        assert_eq!(format_utc_timestamp(1_700_000_000), "20231114-221320");
        assert_eq!(format_notify_duration(30.0), "30s");
        assert_eq!(format_notify_duration(30.5), "30.5s");
        assert_eq!(format_notify_duration(29.96), "30s");
        assert_eq!(format_notify_duration(-2.0), "0s");
        assert_eq!(format_notify_duration(f64::NAN), "0s");
        assert_eq!(
            notify_saved_args("CS2 (30s)"),
            [
                "--app-name=Trophy",
                "--icon=trophy",
                "--",
                "Clip saved",
                "CS2 (30s)"
            ]
        );
        assert_eq!(
            notify_save_failed_args("disk full"),
            [
                "--app-name=Trophy",
                "--icon=trophy",
                "--urgency=critical",
                "--",
                "Clip save failed",
                "disk full"
            ]
        );
        notify_clip_saved("CS2", 30.0, false, false);
        notify_clip_save_failed("disk full", false);
    }

    #[test]
    fn ingest_without_thumbnail_then_populate_thumbnail() {
        let dir = TempDir::new().expect("tempdir");
        let clips_dir = dir.path().join("clips");
        let incoming_dir = clips_dir.join(".incoming");
        std::fs::create_dir_all(&incoming_dir).expect("create incoming dir");

        let source_mkv = incoming_dir.join("split_ingest.mkv");
        generate_two_track_opus_mkv(&source_mkv, "1.0");
        let settings = AppSettings {
            clips_dir: clips_dir.to_string_lossy().into_owned(),
            ..AppSettings::default()
        };
        let db = Mutex::new(Database::open_in_memory().expect("open db"));

        let ingested =
            ingest_clip_without_thumbnail_shared(&db, &settings, &source_mkv, "CS2", Some("CS2"))
                .expect("ingest without thumbnail should succeed");
        assert!(!source_mkv.exists(), "source mkv must be moved out of .incoming");
        assert!(ingested.file_path.is_file());
        {
            let clip = db
                .lock()
                .expect("lock db")
                .get_clip(ingested.clip_id)
                .expect("get_clip")
                .expect("clip should exist");
            assert!(clip.thumbnail_path.is_none());
        }

        assert!(populate_clip_thumbnail_shared(&db, &ingested).expect("populate thumbnail"));
        let clip_after = db
            .lock()
            .expect("lock db")
            .get_clip(ingested.clip_id)
            .expect("get_clip")
            .expect("clip should exist");
        assert!(clip_after
            .thumbnail_path
            .as_deref()
            .is_some_and(|p| Path::new(p).is_file()));
    }

    #[test]
    fn ingest_clip_file_shared_and_cancelable_wait() {
        let dir = TempDir::new().expect("tempdir");
        let clips_dir = dir.path().join("clips");
        let incoming_dir = clips_dir.join(".incoming");
        std::fs::create_dir_all(&incoming_dir).expect("create incoming dir");

        let cancel = AtomicBool::new(true);
        let cancelled = wait_for_new_complete_mkv_cancelable(
            &incoming_dir,
            &HashSet::new(),
            Duration::from_secs(5),
            &cancel,
        );
        assert!(cancelled.is_err(), "pre-cancelled wait should abort promptly");

        let source_mkv = incoming_dir.join("replay_shared.mkv");
        generate_two_track_opus_mkv(&source_mkv, "1.0");
        let settings = AppSettings {
            clips_dir: clips_dir.to_string_lossy().into_owned(),
            ..AppSettings::default()
        };
        let db = Mutex::new(Database::open_in_memory().expect("open db"));

        let (clip_id, duration_secs) =
            ingest_clip_file_shared(&db, &settings, &source_mkv, "CS2", Some("CS2"))
                .expect("shared ingest should succeed");
        assert!(duration_secs > 0.5);
        let clip = db
            .lock()
            .expect("lock db")
            .get_clip(clip_id)
            .expect("get_clip")
            .expect("clip should exist");
        assert!(clip.thumbnail_path.is_some());
    }

    #[test]
    fn recover_incoming_clips_ingests_valid_and_removes_corrupt_and_empty() {
        let dir = TempDir::new().expect("tempdir");
        let clips_dir = dir.path().join("clips");
        let incoming_dir = clips_dir.join(".incoming");
        std::fs::create_dir_all(&incoming_dir).expect("create incoming dir");

        let valid_path = incoming_dir.join("valid.mkv");
        generate_two_track_opus_mkv(&valid_path, "1.0");
        let empty_path = incoming_dir.join("empty.mkv");
        std::fs::write(&empty_path, b"").expect("write empty mkv");
        let corrupt_path = incoming_dir.join("corrupt.mkv");
        std::fs::write(&corrupt_path, b"not-a-valid-mkv").expect("write corrupt mkv");
        let notes_path = incoming_dir.join("notes.txt");
        std::fs::write(&notes_path, b"leave me alone").expect("write notes");

        let db = Mutex::new(Database::open_in_memory().expect("open db"));
        let settings = AppSettings {
            clips_dir: clips_dir.to_string_lossy().into_owned(),
            ..AppSettings::default()
        };

        let report = recover_incoming_clips(&db, &settings, &incoming_dir);
        assert_eq!(report.recovered_clip_ids.len(), 1);
        assert_eq!(report.removed_corrupt_files, 2);

        let clip_id = report.recovered_clip_ids[0];
        let clip = db
            .lock()
            .expect("lock db")
            .get_clip(clip_id)
            .expect("get_clip")
            .expect("recovered clip should exist");
        assert!(Path::new(&clip.file_path).is_file());
        assert!(clip.thumbnail_path.as_deref().is_some_and(|p| Path::new(p).is_file()));

        assert!(!valid_path.exists());
        assert!(!empty_path.exists());
        assert!(!corrupt_path.exists());
        assert!(notes_path.is_file());
    }

    #[test]
    fn recover_incoming_clips_with_min_age_skips_fresh_files() {
        let dir = TempDir::new().expect("tempdir");
        let clips_dir = dir.path().join("clips");
        let incoming_dir = clips_dir.join(".incoming");
        std::fs::create_dir_all(&incoming_dir).expect("create incoming dir");

        let fresh_path = incoming_dir.join("fresh.mkv");
        std::fs::write(&fresh_path, b"in-progress").expect("write fresh mkv");

        let db = Mutex::new(Database::open_in_memory().expect("open db"));
        let settings = AppSettings {
            clips_dir: clips_dir.to_string_lossy().into_owned(),
            ..AppSettings::default()
        };

        let report = recover_incoming_clips_with_min_age(
            &db,
            &settings,
            &incoming_dir,
            Duration::from_secs(60),
            &AtomicBool::new(false),
        );
        assert_eq!(report, IncomingRecoveryReport::default());
        assert!(fresh_path.is_file());
    }

    #[test]
    fn ingest_leaves_unreadable_file_unmoved_when_probe_fails() {
        let dir = TempDir::new().expect("tempdir");
        let clips_dir = dir.path().join("clips");
        let incoming_dir = clips_dir.join(".incoming");
        std::fs::create_dir_all(&incoming_dir).expect("create incoming dir");

        let corrupt_path = incoming_dir.join("corrupt.mkv");
        std::fs::write(&corrupt_path, b"not-a-valid-mkv").expect("write corrupt mkv");

        let db = Database::open_in_memory().expect("open db");
        let settings = AppSettings {
            clips_dir: clips_dir.to_string_lossy().into_owned(),
            ..AppSettings::default()
        };

        let res = ingest_clip_file(&db, &settings, &corrupt_path, "CS2", None);
        assert!(res.is_err(), "corrupt mkv ingest must fail");
        assert!(
            corrupt_path.is_file(),
            "corrupt mkv should stay in .incoming when probe fails"
        );
        let top_level_mkvs: Vec<_> = std::fs::read_dir(&clips_dir)
            .expect("read clips_dir")
            .filter_map(std::result::Result::ok)
            .map(|e| e.path())
            .filter(|p| is_mkv_file(p))
            .collect();
        assert!(
            top_level_mkvs.is_empty(),
            "no stray mkv should be moved into clips_dir, found {top_level_mkvs:?}"
        );
    }
}
