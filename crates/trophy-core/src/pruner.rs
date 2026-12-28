use std::collections::{HashMap, HashSet};
use std::io::ErrorKind;
use std::path::Path;

use anyhow::{Context, Result};

use crate::db::Database;
use crate::models::{AppSettings, Clip, CompressionStatus};

const SECS_PER_DAY: i64 = 86_400;
const BYTES_PER_GIB: u64 = 1024 * 1024 * 1024;

/// Returns clip IDs to prune, ordered oldest-first (`created_at ASC`).
///
/// Always skips saved clips, clips currently compressing, and clips in `protected_clip_ids`.
pub fn compute_prune_candidates(
    clips: &[Clip],
    settings: &AppSettings,
    now_epoch_secs: i64,
    protected_clip_ids: &HashSet<i64>,
) -> Vec<i64> {
    if !settings.auto_prune_enabled {
        return Vec::new();
    }

    // Only unsaved clips count toward the unsaved storage quota, though protected/compressing
    // unsaved clips still occupy space until they finish or are closed.
    let mut remaining_unsaved_bytes: u64 = clips
        .iter()
        .filter(|clip| !clip.is_saved)
        .map(|clip| clip.size_bytes)
        .fold(0_u64, u64::saturating_add);

    let mut eligible: Vec<&Clip> = clips
        .iter()
        .filter(|clip| {
            !clip.is_saved
                && clip.compression_status != CompressionStatus::Compressing
                && !protected_clip_ids.contains(&clip.id)
        })
        .collect();
    eligible.sort_by_key(|clip| (clip.created_at, clip.id));

    let mut marked: HashSet<i64> = HashSet::new();

    if settings.max_unsaved_days > 0 {
        let max_age_secs = i64::from(settings.max_unsaved_days).saturating_mul(SECS_PER_DAY);
        for clip in &eligible {
            if now_epoch_secs.saturating_sub(clip.created_at) > max_age_secs {
                marked.insert(clip.id);
                remaining_unsaved_bytes = remaining_unsaved_bytes.saturating_sub(clip.size_bytes);
            }
        }
    }

    if settings.max_unsaved_gb > 0 {
        let max_bytes = settings.max_unsaved_gb.saturating_mul(BYTES_PER_GIB);
        for clip in &eligible {
            if remaining_unsaved_bytes <= max_bytes {
                break;
            }
            if marked.insert(clip.id) {
                remaining_unsaved_bytes = remaining_unsaved_bytes.saturating_sub(clip.size_bytes);
            }
        }
    }

    eligible
        .into_iter()
        .filter(|clip| marked.contains(&clip.id))
        .map(|clip| clip.id)
        .collect()
}

/// Computes prune candidates and deletes their video files, thumbnail files, and DB rows.
pub fn run_prune(
    db: &Database,
    settings: &AppSettings,
    now_epoch_secs: i64,
    protected_clip_ids: &HashSet<i64>,
) -> Result<Vec<i64>> {
    if !settings.auto_prune_enabled {
        return Ok(Vec::new());
    }

    let clips = db.list_clips()?;
    let candidate_ids =
        compute_prune_candidates(&clips, settings, now_epoch_secs, protected_clip_ids);
    if candidate_ids.is_empty() {
        return Ok(Vec::new());
    }

    let clips_by_id: HashMap<i64, &Clip> = clips.iter().map(|clip| (clip.id, clip)).collect();
    let mut pruned_ids = Vec::with_capacity(candidate_ids.len());

    for id in candidate_ids {
        let Some(clip) = clips_by_id.get(&id) else {
            continue;
        };
        remove_file_if_present(Path::new(&clip.file_path))
            .with_context(|| format!("failed to remove clip video {}", clip.file_path))?;
        if let Some(thumb_path) = &clip.thumbnail_path {
            remove_file_if_present(Path::new(thumb_path))
                .with_context(|| format!("failed to remove clip thumbnail {thumb_path}"))?;
        }
        db.delete_clip(id)?;
        pruned_ids.push(id);
    }

    Ok(pruned_ids)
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
    use crate::models::{CompressionStatus, NewClip};
    use tempfile::TempDir;

    const DAY_SECS: i64 = 86_400;
    const GIB: u64 = 1024 * 1024 * 1024;

    fn make_clip(
        id: i64,
        created_at: i64,
        size_bytes: u64,
        is_saved: bool,
        compression_status: CompressionStatus,
    ) -> Clip {
        Clip {
            id,
            file_path: format!("/tmp/clip_{id}.mkv"),
            thumbnail_path: Some(format!("/tmp/clip_{id}.jpg")),
            title: format!("Clip {id}"),
            game_name: "CS2".to_string(),
            window_title: Some("CS2".to_string()),
            description: String::new(),
            created_at,
            duration_secs: 30.0,
            width: 1920,
            height: 1080,
            fps: 60.0,
            codec: "hevc".to_string(),
            audio_track_count: 2,
            size_bytes,
            original_size_bytes: None,
            is_saved,
            compression_status,
            compression_error: None,
            trim_start_secs: None,
            trim_end_secs: None,
        }
    }

    #[test]
    fn pruner_skips_saved_compressing_and_open_clips() {
        let now = 1_700_000_000;
        let settings = AppSettings {
            auto_prune_enabled: true,
            max_unsaved_gb: 1,
            max_unsaved_days: 7,
            ..AppSettings::default()
        };

        let saved_old_large = make_clip(
            1,
            now - 30 * DAY_SECS,
            5 * GIB,
            true,
            CompressionStatus::Done,
        );
        let compressing_old_large = make_clip(
            2,
            now - 30 * DAY_SECS,
            5 * GIB,
            false,
            CompressionStatus::Compressing,
        );
        let open_old_large = make_clip(
            3,
            now - 30 * DAY_SECS,
            5 * GIB,
            false,
            CompressionStatus::None,
        );
        let prunable = make_clip(
            4,
            now - 10 * DAY_SECS,
            2 * GIB,
            false,
            CompressionStatus::Done,
        );

        let protected = HashSet::from([3]);
        let candidates = compute_prune_candidates(
            &[
                saved_old_large,
                compressing_old_large,
                open_old_large,
                prunable,
            ],
            &settings,
            now,
            &protected,
        );

        assert_eq!(candidates, vec![4]);
    }

    #[test]
    fn pruner_enforces_max_unsaved_days() {
        let now = 1_700_000_000;
        let settings = AppSettings {
            auto_prune_enabled: true,
            max_unsaved_gb: 100,
            max_unsaved_days: 14,
            ..AppSettings::default()
        };

        let clip_5d = make_clip(3, now - 5 * DAY_SECS, GIB, false, CompressionStatus::None);
        let clip_20d = make_clip(1, now - 20 * DAY_SECS, GIB, false, CompressionStatus::None);
        let clip_15d = make_clip(2, now - 15 * DAY_SECS, GIB, false, CompressionStatus::None);

        let candidates = compute_prune_candidates(
            &[clip_5d, clip_20d, clip_15d],
            &settings,
            now,
            &HashSet::new(),
        );

        assert_eq!(candidates, vec![1, 2]);
    }

    #[test]
    fn pruner_enforces_max_unsaved_gb_oldest_first() {
        let now = 1_700_000_000;
        let settings = AppSettings {
            auto_prune_enabled: true,
            max_unsaved_gb: 10,
            max_unsaved_days: 14,
            ..AppSettings::default()
        };

        // 3 unsaved clips of 4 GiB each (12 GiB total > 10 GiB limit) + 1 huge saved clip (20 GiB).
        let oldest = make_clip(
            10,
            now - 3 * DAY_SECS,
            4 * GIB,
            false,
            CompressionStatus::None,
        );
        let middle = make_clip(
            11,
            now - 2 * DAY_SECS,
            4 * GIB,
            false,
            CompressionStatus::None,
        );
        let newest = make_clip(12, now - DAY_SECS, 4 * GIB, false, CompressionStatus::None);
        let saved_huge = make_clip(
            99,
            now - 10 * DAY_SECS,
            20 * GIB,
            true,
            CompressionStatus::Done,
        );

        let candidates = compute_prune_candidates(
            &[newest, saved_huge, oldest, middle],
            &settings,
            now,
            &HashSet::new(),
        );

        assert_eq!(candidates, vec![10]);
    }

    #[test]
    fn pruner_noop_when_disabled() {
        let now = 1_700_000_000;
        let settings = AppSettings {
            auto_prune_enabled: false,
            max_unsaved_gb: 1,
            max_unsaved_days: 1,
            ..AppSettings::default()
        };

        let old_large = make_clip(
            1,
            now - 30 * DAY_SECS,
            10 * GIB,
            false,
            CompressionStatus::None,
        );
        let candidates = compute_prune_candidates(&[old_large], &settings, now, &HashSet::new());

        assert!(candidates.is_empty());
    }

    #[test]
    fn run_prune_deletes_files_ignores_missing_and_removes_db_rows() {
        let dir = TempDir::new().unwrap();
        let db = Database::open(&dir.path().join("trophy.db")).unwrap();
        let now = 1_700_000_000;

        let video_1 = dir.path().join("clip1.mkv");
        let thumb_1 = dir.path().join("clip1.jpg");
        std::fs::write(&video_1, b"video1").unwrap();
        std::fs::write(&thumb_1, b"thumb1").unwrap();

        let video_2_missing = dir.path().join("clip2_missing.mkv");
        let thumb_2_missing = dir.path().join("clip2_missing.jpg");

        let video_keep = dir.path().join("clip3_keep.mkv");
        std::fs::write(&video_keep, b"video3").unwrap();

        let id1 = db
            .insert_clip(&NewClip {
                file_path: video_1.to_string_lossy().into_owned(),
                thumbnail_path: Some(thumb_1.to_string_lossy().into_owned()),
                title: "Old 1".to_string(),
                game_name: "CS2".to_string(),
                window_title: None,
                description: String::new(),
                created_at: now - 20 * DAY_SECS,
                duration_secs: 30.0,
                width: 1920,
                height: 1080,
                fps: 60.0,
                codec: "hevc".to_string(),
                audio_track_count: 2,
                size_bytes: 1000,
                original_size_bytes: None,
                is_saved: false,
                compression_status: CompressionStatus::None,
                compression_error: None,
                trim_start_secs: None,
                trim_end_secs: None,
            })
            .unwrap();

        let id2 = db
            .insert_clip(&NewClip {
                file_path: video_2_missing.to_string_lossy().into_owned(),
                thumbnail_path: Some(thumb_2_missing.to_string_lossy().into_owned()),
                title: "Old 2 Stale".to_string(),
                game_name: "CS2".to_string(),
                window_title: None,
                description: String::new(),
                created_at: now - 18 * DAY_SECS,
                duration_secs: 30.0,
                width: 1920,
                height: 1080,
                fps: 60.0,
                codec: "hevc".to_string(),
                audio_track_count: 2,
                size_bytes: 1000,
                original_size_bytes: None,
                is_saved: false,
                compression_status: CompressionStatus::None,
                compression_error: None,
                trim_start_secs: None,
                trim_end_secs: None,
            })
            .unwrap();

        let id_keep = db
            .insert_clip(&NewClip {
                file_path: video_keep.to_string_lossy().into_owned(),
                thumbnail_path: None,
                title: "Recent".to_string(),
                game_name: "CS2".to_string(),
                window_title: None,
                description: String::new(),
                created_at: now - 2 * DAY_SECS,
                duration_secs: 30.0,
                width: 1920,
                height: 1080,
                fps: 60.0,
                codec: "hevc".to_string(),
                audio_track_count: 2,
                size_bytes: 1000,
                original_size_bytes: None,
                is_saved: false,
                compression_status: CompressionStatus::None,
                compression_error: None,
                trim_start_secs: None,
                trim_end_secs: None,
            })
            .unwrap();

        let settings = AppSettings {
            auto_prune_enabled: true,
            max_unsaved_gb: 10,
            max_unsaved_days: 14,
            ..AppSettings::default()
        };

        let pruned = run_prune(&db, &settings, now, &HashSet::new()).unwrap();
        assert_eq!(pruned, vec![id1, id2]);
        assert!(!video_1.exists());
        assert!(!thumb_1.exists());
        assert!(video_keep.exists());
        assert!(db.get_clip(id1).unwrap().is_none());
        assert!(db.get_clip(id2).unwrap().is_none());
        assert!(db.get_clip(id_keep).unwrap().is_some());
    }
}
