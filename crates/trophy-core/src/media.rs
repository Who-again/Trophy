use std::fmt::Write as _;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::models::{
    CompressionPreset, Encoder, MAX_DISCORD_LIMIT_MB, MIN_DISCORD_LIMIT_MB,
};

/// Share of the size cap the encoder aims for. The rest absorbs container overhead
/// and bitrate overshoot.
const DISCORD_TARGET_RATIO: f64 = 0.95;
const DISCORD_MIN_VIDEO_BITRATE_KBPS: u32 = 250;
const DISCORD_AUDIO_BITRATE_KBPS: u32 = 96;
const DISCORD_MAX_ENCODE_ATTEMPTS: u32 = 3;
const VERIFY_DURATION_TOLERANCE_SECS: f64 = 1.0;
pub const TAIL_TRIM_TOLERANCE_SECS: f64 = 0.15;
const CANCEL_POLL_INTERVAL: Duration = Duration::from_millis(50);
pub const THUMBNAIL_WIDTH: u32 = 384;
pub const THUMBNAIL_HEIGHT: u32 = 216;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClipProbe {
    pub duration_secs: f64,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub codec: String,
    pub audio_track_count: u32,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiscordExportParams {
    pub start_secs: f64,
    pub end_secs: f64,
    pub track1_volume: f32,
    pub track1_muted: bool,
    pub track2_volume: f32,
    pub track2_muted: bool,
    pub audio_track_count: u32,
    /// Size cap for the exported file, in MB (1 MB = 1,000,000 bytes).
    pub max_size_mb: u32,
    /// Video encoder requested for the Discord export (falls back to `Encoder::X264` on error).
    pub encoder: Encoder,
}

#[derive(Debug, Deserialize)]
struct FfprobeOutput {
    #[serde(default)]
    streams: Vec<FfprobeStream>,
    format: Option<FfprobeFormat>,
}

#[derive(Debug, Deserialize)]
struct FfprobeStream {
    codec_type: Option<String>,
    codec_name: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    avg_frame_rate: Option<String>,
    r_frame_rate: Option<String>,
    duration: Option<String>,
}

#[derive(Debug, Deserialize)]
struct FfprobeFormat {
    duration: Option<String>,
}

/// Probes a video file with `ffprobe` and returns container/stream metadata.
pub fn probe_clip(path: &Path) -> Result<ClipProbe> {
    let meta = std::fs::metadata(path)
        .with_context(|| format!("failed to stat clip {}", path.display()))?;
    if !meta.is_file() {
        bail!("clip path is not a file: {}", path.display());
    }
    let size_bytes = meta.len();
    if size_bytes == 0 {
        bail!("clip file is empty: {}", path.display());
    }

    let output = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-print_format",
            "json",
            "-show_format",
            "-show_streams",
        ])
        .arg(path)
        .output()
        .context("failed to run ffprobe")?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!(
            "ffprobe failed for {} ({}): {}",
            path.display(),
            output.status,
            stderr.trim()
        );
    }

    let parsed: FfprobeOutput = serde_json::from_slice(&output.stdout)
        .with_context(|| format!("failed to parse ffprobe JSON for {}", path.display()))?;

    let video = parsed
        .streams
        .iter()
        .find(|s| s.codec_type.as_deref() == Some("video"))
        .ok_or_else(|| anyhow!("clip contains no video stream: {}", path.display()))?;

    let audio_track_count = parsed
        .streams
        .iter()
        .filter(|s| s.codec_type.as_deref() == Some("audio"))
        .count();
    let audio_track_count =
        u32::try_from(audio_track_count).context("audio track count exceeds u32")?;

    let duration_secs = parsed
        .format
        .as_ref()
        .and_then(|f| f.duration.as_deref())
        .and_then(parse_positive_f64)
        .or_else(|| video.duration.as_deref().and_then(parse_positive_f64))
        .ok_or_else(|| anyhow!("clip has no valid duration: {}", path.display()))?;

    let width = video
        .width
        .filter(|&w| w > 0)
        .ok_or_else(|| anyhow!("clip video stream has invalid width: {}", path.display()))?;
    let height = video
        .height
        .filter(|&h| h > 0)
        .ok_or_else(|| anyhow!("clip video stream has invalid height: {}", path.display()))?;

    let codec = video
        .codec_name
        .as_deref()
        .filter(|c| !c.is_empty())
        .ok_or_else(|| anyhow!("clip video stream has no codec name: {}", path.display()))?
        .to_string();

    let fps = video
        .avg_frame_rate
        .as_deref()
        .and_then(parse_frame_rate)
        .or_else(|| video.r_frame_rate.as_deref().and_then(parse_frame_rate))
        .unwrap_or(0.0);

    Ok(ClipProbe {
        duration_secs,
        width,
        height,
        fps,
        codec,
        audio_track_count,
        size_bytes,
    })
}

/// Extracts a representative `384x216` JPEG thumbnail at ~10% into the clip.
pub fn generate_thumbnail(video_path: &Path, thumb_path: &Path, duration_secs: f64) -> Result<()> {
    let seek_secs = if duration_secs.is_finite() && duration_secs > 0.0 {
        (duration_secs * 0.1).clamp(0.0, (duration_secs - 0.1).max(0.0))
    } else {
        0.0
    };

    if let Some(parent) = thumb_path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).with_context(|| {
                format!("failed to create thumbnail directory {}", parent.display())
            })?;
        }
    }

    let seek_arg = format!("{seek_secs:.3}");
    let scale_filter = format!(
        "scale={THUMBNAIL_WIDTH}:{THUMBNAIL_HEIGHT}:force_original_aspect_ratio=increase,crop={THUMBNAIL_WIDTH}:{THUMBNAIL_HEIGHT}"
    );
    let output = Command::new("ffmpeg")
        .args(["-y", "-hide_banner", "-loglevel", "error", "-ss", &seek_arg, "-i"])
        .arg(video_path)
        .args(["-frames:v", "1", "-vf", &scale_filter, "-q:v", "4"])
        .arg(thumb_path)
        .output()
        .context("failed to run ffmpeg for thumbnail generation")?;

    if !output.status.success() {
        remove_file_if_present(thumb_path);
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!(
            "ffmpeg thumbnail generation failed for {} ({}): {}",
            video_path.display(),
            output.status,
            stderr.trim()
        );
    }

    let meta = std::fs::metadata(thumb_path)
        .with_context(|| format!("thumbnail was not created at {}", thumb_path.display()))?;
    if meta.len() == 0 {
        bail!("generated thumbnail is empty: {}", thumb_path.display());
    }

    Ok(())
}

/// Converts a user-facing MB cap to bytes, clamped to the supported range.
fn discord_max_bytes(max_size_mb: u32) -> u64 {
    u64::from(max_size_mb.clamp(MIN_DISCORD_LIMIT_MB, MAX_DISCORD_LIMIT_MB)) * 1_000_000
}

/// Computes the target video bitrate (kbps) to fit a clip under `max_size_mb`.
pub fn compute_discord_video_bitrate_kbps(
    duration_secs: f64,
    audio_bitrate_kbps: u32,
    max_size_mb: u32,
) -> Result<u32> {
    if !duration_secs.is_finite() || duration_secs <= 0.0 {
        bail!("clip duration must be a positive finite number, got {duration_secs}");
    }

    let max_bytes = discord_max_bytes(max_size_mb);
    let target_bytes = max_bytes as f64 * DISCORD_TARGET_RATIO;
    let total_kbps = (target_bytes * 8.0) / duration_secs / 1000.0;
    let video_kbps = total_kbps - f64::from(audio_bitrate_kbps);
    let floored = if video_kbps.is_finite() && video_kbps > 0.0 {
        video_kbps.floor().min(f64::from(u32::MAX)) as u32
    } else {
        0
    };

    if floored < DISCORD_MIN_VIDEO_BITRATE_KBPS {
        bail!(
            "clip duration ({duration_secs:.1}s) is too long to fit under {} MB at acceptable quality ({floored} kbps video < {DISCORD_MIN_VIDEO_BITRATE_KBPS} kbps minimum); try a shorter trim or raise the size limit in Settings",
            max_bytes / 1_000_000
        );
    }

    Ok(floored)
}

/// Builds the FFmpeg `-filter_complex` expression for mixing Discord export audio tracks.
///
/// Returns `None` when no audio track is active (both muted or zero tracks present).
pub fn build_discord_audio_filter(params: &DiscordExportParams) -> Option<String> {
    let track1_active = params.audio_track_count >= 1 && !params.track1_muted;
    let track2_active = params.audio_track_count >= 2 && !params.track2_muted;

    match (track1_active, track2_active) {
        (false, false) => None,
        (true, false) => Some(format!(
            "[0:a:0]volume={}[aout]",
            format_volume(params.track1_volume)
        )),
        (false, true) => Some(format!(
            "[0:a:1]volume={}[aout]",
            format_volume(params.track2_volume)
        )),
        (true, true) => Some(format!(
            "[0:a:0]volume={}[a0];[0:a:1]volume={}[a1];[a0][a1]amix=inputs=2:normalize=0[aout]",
            format_volume(params.track1_volume),
            format_volume(params.track2_volume)
        )),
    }
}

/// Returns `(start_secs, target_duration_secs)` when `actual_duration_secs` exceeds
/// `target_duration_secs + TAIL_TRIM_TOLERANCE_SECS`, trimming excess off the start.
pub fn compute_tail_trim_window(
    actual_duration_secs: f64,
    target_duration_secs: f64,
) -> Option<(f64, f64)> {
    if !actual_duration_secs.is_finite()
        || !target_duration_secs.is_finite()
        || target_duration_secs <= 0.0
    {
        return None;
    }
    if actual_duration_secs <= target_duration_secs + TAIL_TRIM_TOLERANCE_SECS {
        return None;
    }
    Some((
        actual_duration_secs - target_duration_secs,
        target_duration_secs,
    ))
}

/// Compresses a stored `.mkv` clip while copying all Opus audio tracks losslessly.
pub fn compress_clip(
    input: &Path,
    tmp_output: &Path,
    encoder: Encoder,
    preset: CompressionPreset,
    duration_secs: f64,
    cancel_flag: &AtomicBool,
    on_progress: impl FnMut(u8),
) -> Result<()> {
    compress_clip_with_tail_trim(
        input,
        tmp_output,
        encoder,
        preset,
        duration_secs,
        None,
        cancel_flag,
        on_progress,
    )
}

/// Compresses a stored `.mkv` clip, optionally trimming leading excess so the output ends
/// at the clip's end and matches `trim_to_tail_secs` while copying all Opus audio tracks.
#[allow(clippy::too_many_arguments)]
pub fn compress_clip_with_tail_trim(
    input: &Path,
    tmp_output: &Path,
    encoder: Encoder,
    preset: CompressionPreset,
    duration_secs: f64,
    trim_to_tail_secs: Option<f64>,
    cancel_flag: &AtomicBool,
    mut on_progress: impl FnMut(u8),
) -> Result<()> {
    if cancel_flag.load(Ordering::Relaxed) {
        remove_file_if_present(tmp_output);
        bail!("compression cancelled");
    }

    let tail_trim =
        trim_to_tail_secs.and_then(|target| compute_tail_trim_window(duration_secs, target));
    let progress_duration = tail_trim.map_or(duration_secs, |(_, target)| target);

    let mut cmd = Command::new("ffmpeg");
    cmd.args([
        "-y",
        "-hide_banner",
        "-loglevel",
        "error",
        "-nostats",
        "-progress",
        "pipe:1",
        "-i",
    ])
    .arg(input);

    if let Some((start_secs, target_secs)) = tail_trim {
        let start_arg = format!("{start_secs:.3}");
        let duration_arg = format!("{target_secs:.3}");
        cmd.args(["-ss", &start_arg, "-t", &duration_arg]);
    }

    cmd.args(["-map", "0:v:0", "-map", "0:a?"])
        .args(video_encoder_args(encoder, preset))
        .args(["-c:a", "copy", "-f", "matroska"])
        .arg(tmp_output)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd.spawn().context("failed to spawn ffmpeg for compression")?;

    let stdout = child
        .stdout
        .take()
        .context("failed to capture ffmpeg progress stdout")?;
    let stderr = child
        .stderr
        .take()
        .context("failed to capture ffmpeg stderr")?;

    let stderr_handle = thread::spawn(move || {
        let mut buf = String::new();
        let mut reader = stderr;
        let _ = reader.read_to_string(&mut buf);
        buf
    });

    let (tx, rx) = mpsc::channel::<String>();
    let stdout_handle = thread::spawn(move || {
        let reader = BufReader::new(stdout);
        for line in reader.lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });

    let mut last_percent: Option<u8> = None;
    let mut cancelled = false;

    loop {
        if cancel_flag.load(Ordering::Relaxed) {
            cancelled = true;
            break;
        }

        match rx.recv_timeout(CANCEL_POLL_INTERVAL) {
            Ok(line) => {
                if let Some(out_us) = parse_progress_time_us(&line) {
                    if let Some(pct) = compute_progress_percent(out_us, progress_duration) {
                        if last_percent.is_none_or(|prev| pct > prev) {
                            last_percent = Some(pct);
                            on_progress(pct);
                        }
                    }
                }
            }
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }

    if cancelled || cancel_flag.load(Ordering::Relaxed) {
        let _ = child.kill();
        let _ = child.wait();
        let _ = stdout_handle.join();
        let _ = stderr_handle.join();
        remove_file_if_present(tmp_output);
        bail!("compression cancelled");
    }

    let status = child
        .wait()
        .context("failed to wait for ffmpeg compression process")?;
    let _ = stdout_handle.join();
    let stderr_text = stderr_handle.join().unwrap_or_default();

    if !status.success() {
        remove_file_if_present(tmp_output);
        bail!(
            "ffmpeg compression failed for {} ({}): {}",
            input.display(),
            status,
            stderr_text.trim()
        );
    }

    on_progress(100);
    Ok(())
}

/// Verifies a compressed or rewritten clip before replacing the original on disk.
pub fn verify_clip_replacement(original: &ClipProbe, candidate_path: &Path) -> Result<ClipProbe> {
    let candidate = probe_clip(candidate_path)?;

    if candidate.audio_track_count != original.audio_track_count {
        bail!(
            "audio track count mismatch for {}: expected {}, got {}",
            candidate_path.display(),
            original.audio_track_count,
            candidate.audio_track_count
        );
    }

    let delta = (candidate.duration_secs - original.duration_secs).abs();
    if delta > VERIFY_DURATION_TOLERANCE_SECS {
        bail!(
            "duration mismatch for {}: expected {:.2}s (+/-{:.1}s), got {:.2}s",
            candidate_path.display(),
            original.duration_secs,
            VERIFY_DURATION_TOLERANCE_SECS,
            candidate.duration_secs
        );
    }

    Ok(candidate)
}

/// Trims a clip to `[start_secs, end_secs]` while preserving all audio tracks via `-c:a copy`.
pub fn trim_clip(
    input: &Path,
    tmp_output: &Path,
    start_secs: f64,
    end_secs: f64,
    encoder: Encoder,
    preset: CompressionPreset,
) -> Result<()> {
    let duration_secs = validate_trim_range(start_secs, end_secs)?;
    let start_arg = format!("{start_secs:.3}");
    let duration_arg = format!("{duration_secs:.3}");

    let output = Command::new("ffmpeg")
        .args(["-y", "-hide_banner", "-loglevel", "error", "-i"])
        .arg(input)
        .args([
            "-ss",
            &start_arg,
            "-t",
            &duration_arg,
            "-map",
            "0:v:0",
            "-map",
            "0:a?",
        ])
        .args(video_encoder_args(encoder, preset))
        .args(["-c:a", "copy", "-f", "matroska"])
        .arg(tmp_output)
        .output()
        .context("failed to run ffmpeg for trim")?;

    if !output.status.success() {
        remove_file_if_present(tmp_output);
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!(
            "ffmpeg trim failed for {} ({}): {}",
            input.display(),
            output.status,
            stderr.trim()
        );
    }

    Ok(())
}

/// Builds FFmpeg video encoding arguments for a bitrate-capped Discord `.mp4` export.
pub fn discord_video_encoder_args(encoder: Encoder, video_bitrate_kbps: u32) -> Vec<String> {
    let bitrate_arg = format!("{video_bitrate_kbps}k");
    let bufsize_arg = format!("{}k", u64::from(video_bitrate_kbps).saturating_mul(2));

    match encoder {
        Encoder::NvencH264 => vec![
            "-c:v".to_string(),
            "h264_nvenc".to_string(),
            "-preset".to_string(),
            "p5".to_string(),
            "-rc".to_string(),
            "vbr".to_string(),
            "-pix_fmt".to_string(),
            "yuv420p".to_string(),
            "-b:v".to_string(),
            bitrate_arg.clone(),
            "-maxrate".to_string(),
            bitrate_arg,
            "-bufsize".to_string(),
            bufsize_arg,
        ],
        Encoder::NvencHevc => vec![
            "-c:v".to_string(),
            "hevc_nvenc".to_string(),
            "-preset".to_string(),
            "p5".to_string(),
            "-rc".to_string(),
            "vbr".to_string(),
            "-pix_fmt".to_string(),
            "yuv420p".to_string(),
            "-tag:v".to_string(),
            "hvc1".to_string(),
            "-b:v".to_string(),
            bitrate_arg.clone(),
            "-maxrate".to_string(),
            bitrate_arg,
            "-bufsize".to_string(),
            bufsize_arg,
        ],
        Encoder::NvencAv1 => vec![
            "-c:v".to_string(),
            "av1_nvenc".to_string(),
            "-preset".to_string(),
            "p5".to_string(),
            "-rc".to_string(),
            "vbr".to_string(),
            "-pix_fmt".to_string(),
            "yuv420p".to_string(),
            "-b:v".to_string(),
            bitrate_arg.clone(),
            "-maxrate".to_string(),
            bitrate_arg,
            "-bufsize".to_string(),
            bufsize_arg,
        ],
        Encoder::X264 => vec![
            "-c:v".to_string(),
            "libx264".to_string(),
            "-preset".to_string(),
            "medium".to_string(),
            "-pix_fmt".to_string(),
            "yuv420p".to_string(),
            "-b:v".to_string(),
            bitrate_arg.clone(),
            "-maxrate".to_string(),
            bitrate_arg,
            "-bufsize".to_string(),
            bufsize_arg,
        ],
    }
}

/// Exports a trimmed bitrate-capped `.mp4` (`+faststart`) kept under `params.max_size_mb`.
///
/// Uses `params.encoder` and automatically falls back once to CPU `libx264` if an NVENC
/// encoder fails to initialize or encode at runtime.
pub fn export_discord(input: &Path, output: &Path, params: &DiscordExportParams) -> Result<u64> {
    let duration_secs = validate_trim_range(params.start_secs, params.end_secs)?;
    let audio_filter = build_discord_audio_filter(params);
    let effective_audio_kbps = if audio_filter.is_some() {
        DISCORD_AUDIO_BITRATE_KBPS
    } else {
        0
    };
    let mut video_kbps = compute_discord_video_bitrate_kbps(
        duration_secs,
        effective_audio_kbps,
        params.max_size_mb,
    )?;

    // Encoders can overshoot their bitrate on short or very busy clips. When the file
    // lands over the cap, scale the bitrate down by the overshoot and encode again.
    let max_bytes = discord_max_bytes(params.max_size_mb);
    let target_bytes = max_bytes as f64 * DISCORD_TARGET_RATIO;
    let mut active_encoder = params.encoder;
    let mut attempt = 1;
    loop {
        let size_bytes = match encode_discord_mp4(
            input,
            output,
            params.start_secs,
            duration_secs,
            audio_filter.as_deref(),
            active_encoder,
            video_kbps,
        ) {
            Ok(bytes) => bytes,
            Err(err) if active_encoder != Encoder::X264 => {
                eprintln!(
                    "trophy: Discord export with {} failed ({err}); falling back to libx264",
                    active_encoder.as_str()
                );
                active_encoder = Encoder::X264;
                continue;
            }
            Err(err) => return Err(err),
        };
        if size_bytes >= max_bytes && attempt < DISCORD_MAX_ENCODE_ATTEMPTS {
            let scaled = f64::from(video_kbps) * target_bytes / size_bytes as f64;
            video_kbps = (scaled as u32).max(1);
            attempt += 1;
            continue;
        }
        if let Err(err) = ensure_discord_size_limit(size_bytes, params.max_size_mb) {
            remove_file_if_present(output);
            return Err(err);
        }
        return Ok(size_bytes);
    }
}

/// Runs one ffmpeg pass of the Discord export and returns the output size.
fn encode_discord_mp4(
    input: &Path,
    output: &Path,
    start_secs: f64,
    duration_secs: f64,
    audio_filter: Option<&str>,
    encoder: Encoder,
    video_bitrate_kbps: u32,
) -> Result<u64> {
    let start_arg = format!("{:.3}", start_secs);
    let duration_arg = format!("{duration_secs:.3}");
    let audio_bitrate_arg = format!("{DISCORD_AUDIO_BITRATE_KBPS}k");

    let mut cmd = Command::new("ffmpeg");
    cmd.args([
        "-y",
        "-hide_banner",
        "-loglevel",
        "error",
        "-ss",
        &start_arg,
        "-i",
    ])
    .arg(input)
    .args(["-t", &duration_arg]);

    if let Some(filter) = audio_filter {
        cmd.args([
            "-filter_complex",
            filter,
            "-map",
            "0:v:0",
            "-map",
            "[aout]",
            "-c:a",
            "aac",
            "-b:a",
            &audio_bitrate_arg,
            "-ac",
            "2",
        ]);
    } else {
        cmd.args(["-map", "0:v:0", "-an"]);
    }

    cmd.args(discord_video_encoder_args(encoder, video_bitrate_kbps))
        .args(["-movflags", "+faststart", "-f", "mp4"])
        .arg(output);

    let result = cmd
        .output()
        .context("failed to run ffmpeg for Discord export")?;

    if !result.status.success() {
        remove_file_if_present(output);
        let stderr = String::from_utf8_lossy(&result.stderr);
        bail!(
            "ffmpeg Discord export failed for {} ({}): {}",
            input.display(),
            result.status,
            stderr.trim()
        );
    }

    let size_bytes = std::fs::metadata(output)
        .with_context(|| format!("Discord export not found at {}", output.display()))?
        .len();
    Ok(size_bytes)
}

fn ensure_discord_size_limit(size_bytes: u64, max_size_mb: u32) -> Result<()> {
    let max_bytes = discord_max_bytes(max_size_mb);
    if size_bytes == 0 {
        bail!("Discord export produced an empty file; try a shorter trim or retry");
    }
    if size_bytes >= max_bytes {
        bail!(
            "exported file ({size_bytes} bytes) exceeded the {} MB limit; try a shorter trim",
            max_bytes / 1_000_000
        );
    }
    Ok(())
}

/// Copies a file's `file://` URI to the Wayland clipboard via `wl-copy --type text/uri-list`.
pub fn copy_file_uri_to_clipboard(path: &Path) -> Result<()> {
    let abs_path = std::fs::canonicalize(path)
        .with_context(|| format!("failed to canonicalize path {}", path.display()))?;
    let uri_list = format_file_uri(&abs_path);
    pipe_uri_to_clipboard_program(Path::new("wl-copy"), &uri_list)
}

fn pipe_uri_to_clipboard_program(program: &Path, uri_list: &str) -> Result<()> {
    let mut child = Command::new(program)
        .args(["--type", "text/uri-list"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("failed to spawn {}", program.display()))?;

    let mut write_error: Option<std::io::Error> = None;
    if let Some(mut stdin) = child.stdin.take() {
        if let Err(err) = stdin.write_all(uri_list.as_bytes()) {
            if err.kind() != ErrorKind::BrokenPipe {
                write_error = Some(err);
            }
        }
    }

    let status = child
        .wait()
        .with_context(|| format!("failed to wait for {}", program.display()))?;

    if !status.success() {
        bail!(
            "{} failed ({status}); ensure wl-copy is available and WAYLAND_DISPLAY is set",
            program.display()
        );
    }

    if let Some(err) = write_error {
        return Err(err).with_context(|| format!("failed to write URI list to {}", program.display()));
    }

    Ok(())
}

fn video_encoder_args(encoder: Encoder, preset: CompressionPreset) -> &'static [&'static str] {
    match (encoder, preset) {
        // NVIDIA NVENC H.264
        (Encoder::NvencH264, CompressionPreset::Fast) => &[
            "-c:v", "h264_nvenc", "-preset", "p4", "-rc", "vbr", "-cq", "24", "-b:v", "0",
        ],
        (Encoder::NvencH264, CompressionPreset::Balanced) => &[
            "-c:v", "h264_nvenc", "-preset", "p5", "-rc", "vbr", "-cq", "26", "-b:v", "0",
        ],
        (Encoder::NvencH264, CompressionPreset::Compact) => &[
            "-c:v", "h264_nvenc", "-preset", "p6", "-rc", "vbr", "-cq", "29", "-b:v", "0",
        ],
        // NVIDIA NVENC HEVC
        (Encoder::NvencHevc, CompressionPreset::Fast) => &[
            "-c:v", "hevc_nvenc", "-preset", "p4", "-rc", "vbr", "-cq", "26", "-b:v", "0",
        ],
        (Encoder::NvencHevc, CompressionPreset::Balanced) => &[
            "-c:v", "hevc_nvenc", "-preset", "p5", "-rc", "vbr", "-cq", "28", "-b:v", "0",
        ],
        (Encoder::NvencHevc, CompressionPreset::Compact) => &[
            "-c:v", "hevc_nvenc", "-preset", "p6", "-rc", "vbr", "-cq", "31", "-b:v", "0",
        ],
        // NVIDIA NVENC AV1
        (Encoder::NvencAv1, CompressionPreset::Fast) => &[
            "-c:v", "av1_nvenc", "-preset", "p4", "-rc", "vbr", "-cq", "28", "-b:v", "0",
        ],
        (Encoder::NvencAv1, CompressionPreset::Balanced) => &[
            "-c:v", "av1_nvenc", "-preset", "p5", "-rc", "vbr", "-cq", "30", "-b:v", "0",
        ],
        (Encoder::NvencAv1, CompressionPreset::Compact) => &[
            "-c:v", "av1_nvenc", "-preset", "p6", "-rc", "vbr", "-cq", "34", "-b:v", "0",
        ],
        // CPU libx264
        (Encoder::X264, CompressionPreset::Fast) => &[
            "-c:v", "libx264", "-preset", "veryfast", "-crf", "22", "-pix_fmt", "yuv420p",
        ],
        (Encoder::X264, CompressionPreset::Balanced) => &[
            "-c:v", "libx264", "-preset", "medium", "-crf", "24", "-pix_fmt", "yuv420p",
        ],
        (Encoder::X264, CompressionPreset::Compact) => &[
            "-c:v", "libx264", "-preset", "slow", "-crf", "28", "-pix_fmt", "yuv420p",
        ],
    }
}

fn validate_trim_range(start_secs: f64, end_secs: f64) -> Result<f64> {
    if !start_secs.is_finite() || !end_secs.is_finite() || start_secs < 0.0 || end_secs <= start_secs
    {
        bail!("invalid trim range: start={start_secs}, end={end_secs}");
    }
    Ok(end_secs - start_secs)
}

fn parse_positive_f64(raw: &str) -> Option<f64> {
    let value: f64 = raw.trim().parse().ok()?;
    (value.is_finite() && value > 0.0).then_some(value)
}

fn parse_frame_rate(raw: &str) -> Option<f64> {
    let trimmed = raw.trim();
    if let Some((num_s, den_s)) = trimmed.split_once('/') {
        let num: f64 = num_s.parse().ok()?;
        let den: f64 = den_s.parse().ok()?;
        if !num.is_finite() || !den.is_finite() || den <= 0.0 || num <= 0.0 {
            return None;
        }
        return Some(num / den);
    }
    parse_positive_f64(trimmed)
}

fn parse_progress_time_us(line: &str) -> Option<u64> {
    let raw = line
        .strip_prefix("out_time_us=")
        .or_else(|| line.strip_prefix("out_time_ms="))?;
    let micros: i64 = raw.trim().parse().ok()?;
    (micros >= 0).then_some(micros as u64)
}

fn compute_progress_percent(out_time_us: u64, duration_secs: f64) -> Option<u8> {
    if !duration_secs.is_finite() || duration_secs <= 0.0 {
        return None;
    }
    let ratio = (out_time_us as f64 / 1_000_000.0) / duration_secs;
    Some((ratio * 100.0).clamp(0.0, 99.0) as u8)
}

fn format_volume(vol: f32) -> String {
    let sanitized = if vol.is_finite() { vol.max(0.0) } else { 0.0 };
    let formatted = format!("{sanitized:.4}");
    let trimmed = formatted.trim_end_matches('0');
    if trimmed.ends_with('.') {
        format!("{trimmed}0")
    } else {
        trimmed.to_string()
    }
}

fn format_file_uri(abs_path: &Path) -> String {
    let bytes = abs_path.as_os_str().as_encoded_bytes();
    let mut out = String::with_capacity(bytes.len() + 16);
    out.push_str("file://");
    for &byte in bytes {
        if matches!(
            byte,
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/'
        ) {
            out.push(byte as char);
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out.push('\n');
    out
}

fn remove_file_if_present(path: &Path) {
    let _ = std::fs::remove_file(path);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::process::Command;
    use std::sync::atomic::AtomicBool;
    use tempfile::TempDir;

    fn run_ffmpeg(args: &[&str]) {
        let output = Command::new("ffmpeg")
            .args(args)
            .output()
            .expect("ffmpeg must be installed to run media tests");
        assert!(
            output.status.success(),
            "ffmpeg failed ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn generate_two_track_opus_mkv(dir: &TempDir, name: &str, duration_secs: &str) -> PathBuf {
        let path = dir.path().join(name);
        let path_str = path.to_string_lossy().into_owned();
        let video_src = format!("testsrc=size=320x180:rate=30:duration={duration_secs}");
        let audio_1 = format!("sine=frequency=440:duration={duration_secs}");
        let audio_2 = format!("sine=frequency=880:duration={duration_secs}");
        run_ffmpeg(&[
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
            &path_str,
        ]);
        path
    }

    fn generate_one_track_opus_mkv(dir: &TempDir, name: &str, duration_secs: &str) -> PathBuf {
        let path = dir.path().join(name);
        let path_str = path.to_string_lossy().into_owned();
        let video_src = format!("testsrc=size=320x180:rate=30:duration={duration_secs}");
        let audio_1 = format!("sine=frequency=440:duration={duration_secs}");
        run_ffmpeg(&[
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
            "-map",
            "0:v:0",
            "-map",
            "1:a:0",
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
            &path_str,
        ]);
        path
    }

    #[test]
    fn probe_detects_two_opus_tracks() {
        let dir = TempDir::new().unwrap();
        let clip = generate_two_track_opus_mkv(&dir, "two_track.mkv", "2");

        let probe = probe_clip(&clip).unwrap();
        assert_eq!(probe.audio_track_count, 2);
        assert!(
            (1.8..=2.2).contains(&probe.duration_secs),
            "unexpected duration: {}",
            probe.duration_secs
        );
        assert_eq!(probe.width, 320);
        assert_eq!(probe.height, 180);
        assert!(probe.size_bytes > 0);
        assert!(!probe.codec.is_empty());
        assert!(probe.fps > 25.0 && probe.fps < 35.0);
    }

    #[test]
    fn compress_preserves_both_opus_tracks_and_verifies() {
        let dir = TempDir::new().unwrap();
        let input = generate_two_track_opus_mkv(&dir, "input.mkv", "2");
        let tmp_output = dir.path().join("output.mkv.tmp");

        let original = probe_clip(&input).unwrap();
        let cancel_flag = AtomicBool::new(false);
        let mut progress_values = Vec::new();

        compress_clip(
            &input,
            &tmp_output,
            Encoder::X264,
            CompressionPreset::Balanced,
            original.duration_secs,
            &cancel_flag,
            |pct| progress_values.push(pct),
        )
        .unwrap();

        let verified = verify_clip_replacement(&original, &tmp_output).unwrap();
        assert_eq!(verified.audio_track_count, 2);
        assert!(!progress_values.is_empty());
        assert!(
            progress_values.contains(&100),
            "expected progress updates to include 100, got {progress_values:?}"
        );
    }

    #[test]
    fn compute_tail_trim_window_handles_bounds_and_tolerance() {
        assert_eq!(compute_tail_trim_window(30.0, 30.0), None);
        assert_eq!(compute_tail_trim_window(30.15, 30.0), None);
        assert_eq!(compute_tail_trim_window(29.0, 30.0), None);

        let (start, target) =
            compute_tail_trim_window(31.4, 30.0).expect("overshoot above tolerance should trim");
        assert!((start - 1.4).abs() < 1e-6);
        assert_eq!(target, 30.0);

        assert_eq!(compute_tail_trim_window(f64::NAN, 30.0), None);
        assert_eq!(compute_tail_trim_window(31.0, f64::INFINITY), None);
        assert_eq!(compute_tail_trim_window(31.0, 0.0), None);
        assert_eq!(compute_tail_trim_window(31.0, -5.0), None);
    }

    #[test]
    fn compress_clip_with_tail_trim_trims_leading_excess_and_preserves_audio() {
        let dir = TempDir::new().unwrap();
        let input = generate_two_track_opus_mkv(&dir, "tail_trim_input.mkv", "3.5");
        let tmp_output = dir.path().join("tail_trim_output.mkv.tmp");

        let original = probe_clip(&input).unwrap();
        let cancel_flag = AtomicBool::new(false);
        let mut progress_values = Vec::new();

        compress_clip_with_tail_trim(
            &input,
            &tmp_output,
            Encoder::X264,
            CompressionPreset::Fast,
            original.duration_secs,
            Some(2.0),
            &cancel_flag,
            |pct| progress_values.push(pct),
        )
        .unwrap();

        let probe = probe_clip(&tmp_output).unwrap();
        assert_eq!(probe.audio_track_count, 2);
        assert!(
            (probe.duration_secs - 2.0).abs() < 0.25,
            "expected tail-trimmed duration ~2.0s, got {:.3}s",
            probe.duration_secs
        );
        assert!(progress_values.contains(&100));
    }

    #[test]
    fn compress_cancels_when_flag_is_set() {
        let dir = TempDir::new().unwrap();
        let input = generate_two_track_opus_mkv(&dir, "cancel_input.mkv", "2");
        let tmp_output = dir.path().join("cancel_output.mkv.tmp");
        let cancel_flag = AtomicBool::new(true);

        let result = compress_clip(
            &input,
            &tmp_output,
            Encoder::X264,
            CompressionPreset::Fast,
            2.0,
            &cancel_flag,
            |_| {},
        );
        assert!(result.is_err());
        assert!(!tmp_output.exists());
    }

    #[test]
    fn verify_rejects_corrupted_or_duration_mismatched_output() {
        let dir = TempDir::new().unwrap();
        let input = generate_two_track_opus_mkv(&dir, "orig.mkv", "2");
        let original = probe_clip(&input).unwrap();

        let corrupt = dir.path().join("corrupt.mkv");
        std::fs::write(&corrupt, b"not a valid matroska file").unwrap();
        assert!(verify_clip_replacement(&original, &corrupt).is_err());

        let short_clip = generate_two_track_opus_mkv(&dir, "short.mkv", "0.5");
        assert!(verify_clip_replacement(&original, &short_clip).is_err());
    }

    #[test]
    fn trim_preserves_two_opus_tracks() {
        let dir = TempDir::new().unwrap();
        let input = generate_two_track_opus_mkv(&dir, "trim_input.mkv", "2");
        let output = dir.path().join("trimmed.mkv.tmp");

        trim_clip(
            &input,
            &output,
            0.4,
            1.6,
            Encoder::X264,
            CompressionPreset::Fast,
        )
        .unwrap();

        let probe = probe_clip(&output).unwrap();
        assert_eq!(probe.audio_track_count, 2);
        assert!(
            (1.0..=1.4).contains(&probe.duration_secs),
            "unexpected trimmed duration: {}",
            probe.duration_secs
        );
    }

    #[test]
    fn discord_bitrate_rejects_excessively_long_clip() {
        let err = compute_discord_video_bitrate_kbps(600.0, 96, 10).unwrap_err();
        let msg = err.to_string().to_lowercase();
        assert!(
            msg.contains("shorter") || msg.contains("trim"),
            "expected error suggesting a shorter trim, got: {err}"
        );

        let bps = compute_discord_video_bitrate_kbps(20.0, 96, 10).unwrap();
        assert!(bps > 3000, "expected bitrate > 3000 kbps, got {bps}");

        // A bigger cap buys proportionally more bitrate, and rescues long clips.
        let bps_20 = compute_discord_video_bitrate_kbps(20.0, 96, 20).unwrap();
        assert!(bps_20 > bps * 2 - 1, "20 MB gave {bps_20}, 10 MB gave {bps}");
        assert!(compute_discord_video_bitrate_kbps(600.0, 96, 50).is_ok());
    }

    #[test]
    fn discord_size_limit_rejects_empty_and_oversized_exports() {
        let empty_err = ensure_discord_size_limit(0, 20).unwrap_err().to_string();
        assert!(
            empty_err.to_lowercase().contains("empty"),
            "expected empty-file error, got: {empty_err}"
        );

        assert!(ensure_discord_size_limit(1, 20).is_ok());
        assert!(ensure_discord_size_limit(19_999_999, 20).is_ok());

        for oversized in [20_000_000, 20_123_456] {
            let err = ensure_discord_size_limit(oversized, 20).unwrap_err().to_string();
            assert!(
                err.contains("20 MB") && err.to_lowercase().contains("shorter trim"),
                "expected 20 MB / shorter trim error for {oversized}, got: {err}"
            );
        }
    }

    #[test]
    fn discord_export_handles_two_tracks_and_single_track() {
        let dir = TempDir::new().unwrap();

        let two_track = generate_two_track_opus_mkv(&dir, "two.mkv", "2");
        let two_out = dir.path().join("two.mp4");
        let two_size = export_discord(
            &two_track,
            &two_out,
            &DiscordExportParams {
                start_secs: 0.0,
                end_secs: 2.0,
                track1_volume: 1.0,
                track1_muted: false,
                track2_volume: 0.8,
                track2_muted: false,
                audio_track_count: 2,
                max_size_mb: 20,
                encoder: Encoder::X264,
            },
        )
        .unwrap();
        assert!(two_size > 0 && two_size < 10_000_000);
        let two_probe = probe_clip(&two_out).unwrap();
        assert_eq!(two_probe.audio_track_count, 1);

        let one_track = generate_one_track_opus_mkv(&dir, "one.mkv", "2");
        let one_out = dir.path().join("one.mp4");
        let one_size = export_discord(
            &one_track,
            &one_out,
            &DiscordExportParams {
                start_secs: 0.0,
                end_secs: 2.0,
                track1_volume: 1.0,
                track1_muted: false,
                track2_volume: 1.0,
                track2_muted: false,
                audio_track_count: 1,
                max_size_mb: 20,
                encoder: Encoder::X264,
            },
        )
        .unwrap();
        assert!(one_size > 0 && one_size < 10_000_000);
        let one_probe = probe_clip(&one_out).unwrap();
        assert_eq!(one_probe.audio_track_count, 1);
    }

    #[test]
    fn discord_export_stays_under_cap_for_short_noisy_clips() {
        let dir = TempDir::new().unwrap();
        let input = dir.path().join("noise.mkv");
        let status = Command::new("ffmpeg")
            .args(["-y", "-loglevel", "error", "-f", "lavfi", "-i"])
            .arg("color=gray:s=1280x720:r=60,noise=alls=100:allf=t+u")
            .args(["-t", "2", "-c:v", "libx264", "-preset", "ultrafast", "-qp", "14"])
            .arg(&input)
            .status()
            .unwrap();
        assert!(status.success());

        let size = export_discord(
            &input,
            &dir.path().join("noise.mp4"),
            &DiscordExportParams {
                start_secs: 0.0,
                end_secs: 2.0,
                track1_volume: 1.0,
                track1_muted: false,
                track2_volume: 1.0,
                track2_muted: false,
                audio_track_count: 0,
                max_size_mb: 5,
                encoder: Encoder::X264,
            },
        )
        .unwrap();
        assert!(size < 5_000_000, "got {size} bytes");
    }

    #[test]
    fn discord_video_encoder_args_match_selected_encoder() {
        let h264 = discord_video_encoder_args(Encoder::NvencH264, 4200);
        assert!(h264.windows(2).any(|w| w == ["-c:v", "h264_nvenc"]));
        assert!(h264.windows(2).any(|w| w == ["-preset", "p5"]));
        assert!(h264.windows(2).any(|w| w == ["-rc", "vbr"]));
        assert!(h264.windows(2).any(|w| w == ["-pix_fmt", "yuv420p"]));
        assert!(h264.windows(2).any(|w| w == ["-b:v", "4200k"]));
        assert!(h264.windows(2).any(|w| w == ["-maxrate", "4200k"]));
        assert!(h264.windows(2).any(|w| w == ["-bufsize", "8400k"]));

        let hevc = discord_video_encoder_args(Encoder::NvencHevc, 3000);
        assert!(hevc.windows(2).any(|w| w == ["-c:v", "hevc_nvenc"]));
        assert!(hevc.windows(2).any(|w| w == ["-tag:v", "hvc1"]));
        assert!(hevc.windows(2).any(|w| w == ["-b:v", "3000k"]));
        assert!(hevc.windows(2).any(|w| w == ["-bufsize", "6000k"]));

        let av1 = discord_video_encoder_args(Encoder::NvencAv1, 2500);
        assert!(av1.windows(2).any(|w| w == ["-c:v", "av1_nvenc"]));
        assert!(av1.windows(2).any(|w| w == ["-b:v", "2500k"]));
        assert!(av1.windows(2).any(|w| w == ["-bufsize", "5000k"]));

        let x264 = discord_video_encoder_args(Encoder::X264, 1800);
        assert!(x264.windows(2).any(|w| w == ["-c:v", "libx264"]));
        assert!(x264.windows(2).any(|w| w == ["-preset", "medium"]));
        assert!(x264.windows(2).any(|w| w == ["-pix_fmt", "yuv420p"]));
        assert!(x264.windows(2).any(|w| w == ["-b:v", "1800k"]));
        assert!(x264.windows(2).any(|w| w == ["-maxrate", "1800k"]));
        assert!(x264.windows(2).any(|w| w == ["-bufsize", "3600k"]));
    }

    #[test]
    fn discord_export_nvenc_succeeds_or_falls_back_to_x264() {
        let dir = TempDir::new().unwrap();
        let input = generate_one_track_opus_mkv(&dir, "nvenc_fallback.mkv", "1");
        let output = dir.path().join("nvenc_fallback.mp4");
        let size = export_discord(
            &input,
            &output,
            &DiscordExportParams {
                start_secs: 0.0,
                end_secs: 1.0,
                track1_volume: 1.0,
                track1_muted: false,
                track2_volume: 1.0,
                track2_muted: false,
                audio_track_count: 1,
                max_size_mb: 10,
                encoder: Encoder::NvencH264,
            },
        )
        .unwrap();
        assert!(size > 0 && size < 10_000_000, "got {size} bytes");
        let probe = probe_clip(&output).unwrap();
        assert_eq!(probe.codec, "h264");
    }

    #[test]
    fn discord_audio_filter_handles_mutes_and_single_track() {
        let both_on = build_discord_audio_filter(&DiscordExportParams {
            start_secs: 0.0,
            end_secs: 2.0,
            track1_volume: 1.0,
            track1_muted: false,
            track2_volume: 0.5,
            track2_muted: false,
            audio_track_count: 2,
            max_size_mb: 20,
            encoder: Encoder::X264,
        })
        .expect("both active tracks should produce a filter");
        assert!(both_on.contains("[0:a:0]volume=1.0"));
        assert!(both_on.contains("[0:a:1]volume=0.5"));
        assert!(both_on.contains("amix=inputs=2:normalize=0"));

        let track1_muted = build_discord_audio_filter(&DiscordExportParams {
            start_secs: 0.0,
            end_secs: 2.0,
            track1_volume: 1.0,
            track1_muted: true,
            track2_volume: 0.75,
            track2_muted: false,
            audio_track_count: 2,
            max_size_mb: 20,
            encoder: Encoder::X264,
        })
        .expect("track2 active should produce a filter");
        assert!(!track1_muted.contains("0:a:0"));
        assert!(track1_muted.contains("[0:a:1]volume=0.75"));
        assert!(!track1_muted.contains("amix"));

        let track2_muted = build_discord_audio_filter(&DiscordExportParams {
            start_secs: 0.0,
            end_secs: 2.0,
            track1_volume: 0.9,
            track1_muted: false,
            track2_volume: 1.0,
            track2_muted: true,
            audio_track_count: 2,
            max_size_mb: 20,
            encoder: Encoder::X264,
        })
        .expect("track1 active should produce a filter");
        assert!(track2_muted.contains("[0:a:0]volume=0.9"));
        assert!(!track2_muted.contains("0:a:1"));
        assert!(!track2_muted.contains("amix"));

        let both_muted = build_discord_audio_filter(&DiscordExportParams {
            start_secs: 0.0,
            end_secs: 2.0,
            track1_volume: 1.0,
            track1_muted: true,
            track2_volume: 1.0,
            track2_muted: true,
            audio_track_count: 2,
            max_size_mb: 20,
            encoder: Encoder::X264,
        });
        assert_eq!(both_muted, None);

        let single_track = build_discord_audio_filter(&DiscordExportParams {
            start_secs: 0.0,
            end_secs: 2.0,
            track1_volume: 1.25,
            track1_muted: false,
            track2_volume: 1.0,
            track2_muted: false,
            audio_track_count: 1,
            max_size_mb: 20,
            encoder: Encoder::X264,
        })
        .expect("single active track should produce a filter");
        assert!(single_track.contains("[0:a:0]volume=1.25"));
        assert!(!single_track.contains("0:a:1"));
        assert!(!single_track.contains("amix"));
    }

    #[test]
    fn generate_thumbnail_creates_nonempty_jpeg() {
        let dir = TempDir::new().unwrap();
        let input = generate_two_track_opus_mkv(&dir, "thumb_input.mkv", "2");
        let thumb = dir.path().join("thumb.jpg");

        generate_thumbnail(&input, &thumb, 2.0).unwrap();

        let bytes = std::fs::read(&thumb).unwrap();
        assert!(bytes.len() > 2, "expected non-empty JPEG");
        assert_eq!(&bytes[..2], &[0xFF, 0xD8]);

        let dims_out = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-select_streams",
                "v:0",
                "-show_entries",
                "stream=width,height",
                "-of",
                "csv=p=0:s=x",
            ])
            .arg(&thumb)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(dims_out.status.success());
        let dims = String::from_utf8_lossy(&dims_out.stdout).trim().to_string();
        assert_eq!(dims, format!("{THUMBNAIL_WIDTH}x{THUMBNAIL_HEIGHT}"));
    }

    #[test]
    fn format_file_uri_percent_encodes_reserved_bytes() {
        let uri = format_file_uri(Path::new("/home/user/Videos/My Clip #1 (test)%.mkv"));
        assert_eq!(
            uri,
            "file:///home/user/Videos/My%20Clip%20%231%20%28test%29%25.mkv\n"
        );
    }

    #[cfg(unix)]
    fn write_executable_script(dir: &TempDir, name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let script = dir.path().join(name);
        std::fs::write(&script, body).unwrap();
        let mut perms = std::fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script, perms).unwrap();
        script
    }

    #[cfg(unix)]
    #[test]
    fn clipboard_helper_returns_without_waiting_for_forked_child_stderr() {
        let dir = TempDir::new().unwrap();
        let captured = dir.path().join("captured.txt");
        let script = write_executable_script(
            &dir,
            "fake_wl_copy.sh",
            &format!(
                "#!/bin/sh\ncat > '{}'\n(sleep 2) </dev/null &\nexit 0\n",
                captured.display()
            ),
        );

        let uri = "file:///home/user/Videos/clip.mkv\n";
        let start = std::time::Instant::now();
        pipe_uri_to_clipboard_program(&script, uri).unwrap();
        let elapsed = start.elapsed();

        assert!(
            elapsed < Duration::from_secs(1),
            "clipboard helper blocked on forked child stderr ({elapsed:?})"
        );
        assert_eq!(std::fs::read_to_string(&captured).unwrap(), uri);
    }

    #[cfg(unix)]
    #[test]
    fn clipboard_helper_reports_clean_error_on_early_exit() {
        let dir = TempDir::new().unwrap();
        let script = write_executable_script(
            &dir,
            "failing_wl_copy.sh",
            "#!/bin/sh\nexec 0<&-\nexit 1\n",
        );

        let large_uri = format!("file:///{}\n", "a".repeat(200_000));
        let err = pipe_uri_to_clipboard_program(&script, &large_uri).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("exit status: 1") && msg.contains("WAYLAND_DISPLAY"),
            "unexpected error message: {msg}"
        );
    }
}
