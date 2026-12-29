use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use tempfile::TempDir;
use tokio::sync::broadcast;
use trophy_core::db::Database;
use trophy_core::ipc::DaemonEvent;
use trophy_core::media::{self, DiscordExportParams};
use trophy_core::models::{AppSettings, CompressionPreset, CompressionStatus, Encoder};
use trophy_daemon::{ingest_clip_file, recover_interrupted_jobs, spawn_job_worker, JobCommand};

const DAY_SECS: i64 = 86_400;

fn generate_two_track_opus_mkv(path: &Path, size: &str, duration_secs: &str, crf: &str) {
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
            "-crf",
            crf,
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "libopus",
            "-b:a",
            "64k",
        ])
        .arg(path)
        .output()
        .expect("ffmpeg must be installed to run E2E pipeline tests");
    assert!(
        output.status.success(),
        "ffmpeg failed ({}): {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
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
                std::thread::sleep(Duration::from_millis(15));
            }
            Err(broadcast::error::TryRecvError::Closed) => {
                panic!("daemon event channel closed unexpectedly");
            }
        }
    }
}

fn current_epoch_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock after epoch")
        .as_secs() as i64
}

fn set_clip_created_at(db_path: &Path, clip_id: i64, created_at: i64) {
    let conn = rusqlite::Connection::open(db_path).expect("open sqlite for backdating");
    conn.execute(
        "UPDATE clips SET created_at = ?1 WHERE id = ?2",
        rusqlite::params![created_at, clip_id],
    )
    .expect("update created_at");
}

#[test]
fn e2e_ingest_compress_trim_prune_and_discord_export() {
    let dir = TempDir::new().expect("tempdir");
    let clips_dir = dir.path().join("clips");
    let incoming_dir = clips_dir.join(".incoming");
    std::fs::create_dir_all(&incoming_dir).expect("create incoming dir");

    // Generate 3 synthetic 2-track Opus MKVs via ffmpeg -f lavfi.
    let src_1 = incoming_dir.join("raw_1.mkv");
    let src_2 = incoming_dir.join("raw_2.mkv");
    let src_3 = incoming_dir.join("raw_3.mkv");
    generate_two_track_opus_mkv(&src_1, "640x360", "2.0", "10");
    generate_two_track_opus_mkv(&src_2, "640x360", "2.0", "18");
    generate_two_track_opus_mkv(&src_3, "320x180", "1.5", "20");

    let db_path = dir.path().join("trophy.db");
    let db = Database::open(&db_path).expect("open WAL database");
    let mut settings = AppSettings {
        clips_dir: clips_dir.to_string_lossy().into_owned(),
        encoder: Encoder::X264,
        compression_preset: CompressionPreset::Compact,
        auto_compress: false,
        auto_prune_enabled: true,
        max_unsaved_gb: 1,
        max_unsaved_days: 7,
        ..AppSettings::default()
    };
    db.save_settings(&settings).expect("save settings");

    // Ingest all 3 clips into SQLite + clips directory.
    let clip1_id = ingest_clip_file(
        &db,
        &settings,
        &src_1,
        "Counter-Strike 2",
        Some("Counter-Strike 2"),
    )
    .expect("ingest clip 1");
    let clip2_id =
        ingest_clip_file(&db, &settings, &src_2, "Elden Ring", Some("ELDEN RING™"))
            .expect("ingest clip 2");
    let clip3_id = ingest_clip_file(&db, &settings, &src_3, "Valorant", Some("Valorant"))
        .expect("ingest clip 3");

    assert!(
        std::fs::read_dir(&incoming_dir)
            .expect("read incoming")
            .next()
            .is_none(),
        ".incoming should be empty after ingest"
    );

    let clip1_before = db.get_clip(clip1_id).expect("query").expect("clip 1 exists");
    let clip1_original_size = clip1_before.size_bytes;
    let clip1_original_bytes = std::fs::read(&clip1_before.file_path).expect("read raw clip 1");
    assert_eq!(clip1_before.audio_track_count, 2);

    // Run crash recovery check with a stray .compressing.mkv file and a stuck DB row.
    let stray_tmp = clips_dir.join("stale.mkv.compressing.mkv");
    std::fs::write(&stray_tmp, b"interrupted-encode").expect("write stray temp");
    db.set_compression_state(clip1_id, CompressionStatus::Compressing, None)
        .expect("mark clip 1 stuck");

    let recovered = recover_interrupted_jobs(&db, &clips_dir).expect("crash recovery");
    assert_eq!(recovered, vec![clip1_id]);
    assert!(!stray_tmp.exists(), "stray temp file must be removed");
    assert!(
        Path::new(&clip1_before.file_path).exists(),
        "raw clip 1 must remain intact after crash recovery"
    );
    let clip1_recovered = db.get_clip(clip1_id).expect("query").expect("clip 1");
    assert_eq!(clip1_recovered.compression_status, CompressionStatus::Failed);

    // Start the serialized daemon job worker.
    let db = Arc::new(Mutex::new(db));
    let (events_tx, mut events_rx) = broadcast::channel(64);
    let worker = spawn_job_worker(Arc::clone(&db), events_tx);

    // Compress clip 1 and verify atomic replacement preserving 2 Opus audio tracks.
    worker
        .send(JobCommand::Compress {
            clip_id: clip1_id,
            trim_to_tail_secs: None,
        })
        .expect("enqueue compress");
    recv_event_matching(&mut events_rx, Duration::from_secs(30), |ev| {
        matches!(ev, DaemonEvent::CompressionFinished { clip_id } if *clip_id == clip1_id)
    });

    let clip1_after = db
        .lock()
        .expect("lock db")
        .get_clip(clip1_id)
        .expect("query")
        .expect("clip 1");
    assert_eq!(clip1_after.compression_status, CompressionStatus::Done);
    assert_eq!(clip1_after.audio_track_count, 2);
    assert_eq!(clip1_after.original_size_bytes, Some(clip1_original_size));
    assert_ne!(
        std::fs::read(&clip1_after.file_path).expect("read compressed clip 1"),
        clip1_original_bytes,
        "raw clip 1 must be replaced by compressed output"
    );
    assert!(
        !Path::new(&format!("{}.compressing.mkv", clip1_after.file_path)).exists(),
        "compressing temp file must be gone after swap"
    );
    let probe1 = media::probe_clip(Path::new(&clip1_after.file_path)).expect("probe clip 1");
    assert_eq!(probe1.audio_track_count, 2);

    // Mark clip 1 as saved so auto-pruner always skips it.
    db.lock()
        .expect("lock db")
        .set_saved(clip1_id, true)
        .expect("mark clip 1 saved");

    // Apply trim 0.3..1.5 to clip 2.
    worker
        .send(JobCommand::ApplyTrim {
            clip_id: clip2_id,
            start_secs: 0.3,
            end_secs: 1.5,
        })
        .expect("enqueue trim");
    recv_event_matching(&mut events_rx, Duration::from_secs(30), |ev| {
        matches!(ev, DaemonEvent::ClipUpdated { clip_id } if *clip_id == clip2_id)
    });

    let clip2_after = db
        .lock()
        .expect("lock db")
        .get_clip(clip2_id)
        .expect("query")
        .expect("clip 2");
    assert_eq!(clip2_after.audio_track_count, 2);
    assert!(
        (clip2_after.duration_secs - 1.2).abs() < 0.4,
        "expected trimmed duration ~1.2s, got {:.3}s",
        clip2_after.duration_secs
    );
    assert!(clip2_after.trim_start_secs.is_none());
    assert!(clip2_after.trim_end_secs.is_none());

    // Run export_discord on clip 2 and assert .mp4 < 10 MB with 1 mixed audio track.
    let discord_out = dir.path().join("discord_clip2.mp4");
    let export_size = media::export_discord(
        Path::new(&clip2_after.file_path),
        &discord_out,
        &DiscordExportParams {
            start_secs: 0.0,
            end_secs: clip2_after.duration_secs,
            track1_volume: 1.0,
            track1_muted: false,
            track2_volume: 0.8,
            track2_muted: false,
            audio_track_count: clip2_after.audio_track_count,
            max_size_mb: 10,
            encoder: Encoder::X264,
        },
    )
    .expect("export_discord");
    assert!(export_size > 0);
    assert!(
        export_size < 10_000_000,
        "discord export must be < 10 MB, got {export_size} bytes"
    );
    let discord_probe = media::probe_clip(&discord_out).expect("probe discord mp4");
    assert_eq!(discord_probe.codec, "h264");
    assert_eq!(discord_probe.audio_track_count, 1);

    // Backdate saved clip 1 (30d) and unsaved clip 3 (20d) so tiny age limit (7d) prunes clip 3 only.
    let now = current_epoch_secs();
    set_clip_created_at(&db_path, clip1_id, now - 30 * DAY_SECS);
    set_clip_created_at(&db_path, clip2_id, now);
    set_clip_created_at(&db_path, clip3_id, now - 20 * DAY_SECS);
    settings.auto_prune_enabled = true;
    settings.max_unsaved_days = 7;
    db.lock()
        .expect("lock db")
        .save_settings(&settings)
        .expect("save prune settings");

    let clip3_before = db
        .lock()
        .expect("lock db")
        .get_clip(clip3_id)
        .expect("query")
        .expect("clip 3");

    worker.send(JobCommand::RunPrune).expect("enqueue prune");
    recv_event_matching(&mut events_rx, Duration::from_secs(10), |ev| {
        matches!(ev, DaemonEvent::ClipPruned { clip_id } if *clip_id == clip3_id)
    });

    {
        let guard = db.lock().expect("lock db");
        let saved_clip1 = guard.get_clip(clip1_id).expect("query").expect("clip 1 must survive");
        assert!(saved_clip1.is_saved);
        assert!(Path::new(&saved_clip1.file_path).exists());

        let fresh_clip2 = guard.get_clip(clip2_id).expect("query").expect("clip 2 must survive");
        assert!(Path::new(&fresh_clip2.file_path).exists());

        assert!(
            guard.get_clip(clip3_id).expect("query").is_none(),
            "oldest unsaved clip 3 must be pruned from DB"
        );
    }
    assert!(
        !Path::new(&clip3_before.file_path).exists(),
        "pruned clip 3 video file must be deleted"
    );
    if let Some(thumb) = clip3_before.thumbnail_path {
        assert!(!Path::new(&thumb).exists(), "pruned clip 3 thumbnail must be deleted");
    }

    worker.join();
}
