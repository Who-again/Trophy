use std::path::Path;
use std::sync::Mutex;

use anyhow::{Context, Result};
use rusqlite::{params, Connection, OptionalExtension, Row};
use thiserror::Error;

use crate::models::{AppSettings, Clip, CompressionStatus, GameSummary, NewClip};

const SCHEMA_V1: &str = r#"
CREATE TABLE IF NOT EXISTS clips (
    id                  INTEGER PRIMARY KEY AUTOINCREMENT,
    file_path           TEXT NOT NULL UNIQUE,
    thumbnail_path      TEXT,
    title               TEXT NOT NULL,
    game_name           TEXT NOT NULL DEFAULT 'Desktop',
    window_title        TEXT,
    description         TEXT NOT NULL DEFAULT '',
    created_at          INTEGER NOT NULL,
    duration_secs       REAL NOT NULL,
    width               INTEGER NOT NULL,
    height              INTEGER NOT NULL,
    fps                 REAL NOT NULL,
    codec               TEXT NOT NULL,
    audio_track_count   INTEGER NOT NULL DEFAULT 2,
    size_bytes          INTEGER NOT NULL,
    original_size_bytes INTEGER,
    is_saved            INTEGER NOT NULL DEFAULT 0,
    compression_status  TEXT NOT NULL DEFAULT 'none',
    compression_error   TEXT,
    trim_start_secs     REAL,
    trim_end_secs       REAL
);

CREATE INDEX IF NOT EXISTS idx_clips_created_at ON clips (created_at DESC);
CREATE INDEX IF NOT EXISTS idx_clips_game_name  ON clips (game_name);
CREATE INDEX IF NOT EXISTS idx_clips_is_saved   ON clips (is_saved);

CREATE TABLE IF NOT EXISTS settings (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

PRAGMA user_version = 1;
"#;

const CLIP_COLUMNS: &str = "id, file_path, thumbnail_path, title, game_name, window_title, \
    description, created_at, duration_secs, width, height, fps, codec, audio_track_count, \
    size_bytes, original_size_bytes, is_saved, compression_status, compression_error, \
    trim_start_secs, trim_end_secs";

#[derive(Debug, Error)]
pub enum DbError {
    #[error("clip {0} not found")]
    ClipNotFound(i64),
    #[error("invalid compression status in database: {0}")]
    InvalidCompressionStatus(String),
    #[error("negative integer value in column {0}: {1}")]
    NegativeInteger(&'static str, i64),
}

/// WAL-mode SQLite store for Trophy clips and typed settings.
pub struct Database {
    conn: Mutex<Connection>,
}

impl Database {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).with_context(|| {
                    format!("failed to create database directory {}", parent.display())
                })?;
            }
        }
        let conn = Connection::open(path)
            .with_context(|| format!("failed to open database at {}", path.display()))?;
        Self::init(conn)
    }

    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory().context("failed to open in-memory database")?;
        Self::init(conn)
    }

    fn init(mut conn: Connection) -> Result<Self> {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA busy_timeout = 5000;
             PRAGMA foreign_keys = ON;",
        )
        .context("failed to configure SQLite pragmas")?;

        let user_version: i64 = conn
            .query_row("PRAGMA user_version;", [], |row| row.get(0))
            .context("failed to read PRAGMA user_version")?;

        if user_version < 1 {
            let tx = conn
                .transaction()
                .context("failed to start v1 migration transaction")?;
            tx.execute_batch(SCHEMA_V1)
                .context("failed to apply v1 schema")?;
            tx.commit().context("failed to commit v1 migration")?;
        }

        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn lock_conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().expect("database mutex poisoned")
    }

    pub fn load_settings(&self) -> Result<AppSettings> {
        let mut map = match serde_json::to_value(AppSettings::default())? {
            serde_json::Value::Object(obj) => obj,
            _ => unreachable!("AppSettings must serialize to a JSON object"),
        };

        let conn = self.lock_conn();
        let mut stmt = conn.prepare("SELECT key, value FROM settings")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;

        for row in rows {
            let (key, raw_value) = row?;
            if map.contains_key(&key) {
                let parsed = serde_json::from_str::<serde_json::Value>(&raw_value)
                    .unwrap_or(serde_json::Value::String(raw_value));
                map.insert(key, parsed);
            }
        }

        let settings = serde_json::from_value(serde_json::Value::Object(map))
            .context("failed to deserialize AppSettings from database")?;
        Ok(settings)
    }

    pub fn save_settings(&self, settings: &AppSettings) -> Result<()> {
        let map = match serde_json::to_value(settings)? {
            serde_json::Value::Object(obj) => obj,
            _ => unreachable!("AppSettings must serialize to a JSON object"),
        };

        let mut conn = self.lock_conn();
        let tx = conn.transaction()?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO settings (key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            )?;
            for (key, value) in map {
                let encoded = serde_json::to_string(&value)?;
                stmt.execute(params![key, encoded])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn insert_clip(&self, clip: &NewClip) -> Result<i64> {
        let conn = self.lock_conn();
        conn.execute(
            "INSERT INTO clips (
                file_path, thumbnail_path, title, game_name, window_title,
                description, created_at, duration_secs, width, height, fps, codec,
                audio_track_count, size_bytes, original_size_bytes, is_saved,
                compression_status, compression_error, trim_start_secs, trim_end_secs
            ) VALUES (
                ?1, ?2, ?3, ?4, ?5,
                ?6, ?7, ?8, ?9, ?10, ?11, ?12,
                ?13, ?14, ?15, ?16,
                ?17, ?18, ?19, ?20
            )",
            params![
                clip.file_path,
                clip.thumbnail_path,
                clip.title,
                clip.game_name,
                clip.window_title,
                clip.description,
                clip.created_at,
                clip.duration_secs,
                i64::from(clip.width),
                i64::from(clip.height),
                clip.fps,
                clip.codec,
                i64::from(clip.audio_track_count),
                i64::try_from(clip.size_bytes).context("size_bytes exceeds i64::MAX")?,
                clip.original_size_bytes
                    .map(i64::try_from)
                    .transpose()
                    .context("original_size_bytes exceeds i64::MAX")?,
                if clip.is_saved { 1_i64 } else { 0_i64 },
                clip.compression_status.as_str(),
                clip.compression_error,
                clip.trim_start_secs,
                clip.trim_end_secs,
            ],
        )?;
        Ok(conn.last_insert_rowid())
    }

    pub fn get_clip(&self, id: i64) -> Result<Option<Clip>> {
        let conn = self.lock_conn();
        let sql = format!("SELECT {CLIP_COLUMNS} FROM clips WHERE id = ?1");
        let clip = conn.query_row(&sql, params![id], row_to_clip).optional()?;
        Ok(clip)
    }

    pub fn list_clips(&self) -> Result<Vec<Clip>> {
        let conn = self.lock_conn();
        let sql = format!("SELECT {CLIP_COLUMNS} FROM clips ORDER BY created_at DESC, id DESC");
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([], row_to_clip)?;
        let mut clips = Vec::new();
        for row in rows {
            clips.push(row?);
        }
        Ok(clips)
    }

    pub fn list_games(&self) -> Result<Vec<GameSummary>> {
        let conn = self.lock_conn();
        let mut stmt = conn.prepare(
            "SELECT game_name, COUNT(*) AS clip_count
             FROM clips
             GROUP BY game_name
             ORDER BY clip_count DESC, game_name ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            let game_name: String = row.get(0)?;
            let count_raw: i64 = row.get(1)?;
            let clip_count = to_u64("clip_count", count_raw)?;
            Ok(GameSummary {
                game_name,
                clip_count,
            })
        })?;
        let mut games = Vec::new();
        for row in rows {
            games.push(row?);
        }
        Ok(games)
    }

    pub fn update_metadata(
        &self,
        id: i64,
        title: &str,
        game_name: &str,
        description: &str,
    ) -> Result<()> {
        let conn = self.lock_conn();
        let changed = conn.execute(
            "UPDATE clips SET title = ?1, game_name = ?2, description = ?3 WHERE id = ?4",
            params![title, game_name, description, id],
        )?;
        ensure_updated(changed, id)
    }

    pub fn set_saved(&self, id: i64, saved: bool) -> Result<()> {
        let conn = self.lock_conn();
        let changed = conn.execute(
            "UPDATE clips SET is_saved = ?1 WHERE id = ?2",
            params![if saved { 1_i64 } else { 0_i64 }, id],
        )?;
        ensure_updated(changed, id)
    }

    pub fn set_thumbnail_path(&self, id: i64, thumbnail_path: Option<&str>) -> Result<()> {
        let conn = self.lock_conn();
        let changed = conn.execute(
            "UPDATE clips SET thumbnail_path = ?1 WHERE id = ?2",
            params![thumbnail_path, id],
        )?;
        ensure_updated(changed, id)
    }

    pub fn set_compression_state(
        &self,
        id: i64,
        status: CompressionStatus,
        error: Option<&str>,
    ) -> Result<()> {
        let conn = self.lock_conn();
        let changed = conn.execute(
            "UPDATE clips SET compression_status = ?1, compression_error = ?2 WHERE id = ?3",
            params![status.as_str(), error, id],
        )?;
        ensure_updated(changed, id)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update_after_file_mutation(
        &self,
        id: i64,
        duration_secs: f64,
        width: u32,
        height: u32,
        fps: f64,
        codec: &str,
        audio_tracks: u32,
        size_bytes: u64,
        original_size_bytes: Option<u64>,
        trim_start: Option<f64>,
        trim_end: Option<f64>,
    ) -> Result<()> {
        let conn = self.lock_conn();
        let changed = conn.execute(
            "UPDATE clips SET
                duration_secs = ?1,
                width = ?2,
                height = ?3,
                fps = ?4,
                codec = ?5,
                audio_track_count = ?6,
                size_bytes = ?7,
                original_size_bytes = ?8,
                trim_start_secs = ?9,
                trim_end_secs = ?10
             WHERE id = ?11",
            params![
                duration_secs,
                i64::from(width),
                i64::from(height),
                fps,
                codec,
                i64::from(audio_tracks),
                i64::try_from(size_bytes).context("size_bytes exceeds i64::MAX")?,
                original_size_bytes
                    .map(i64::try_from)
                    .transpose()
                    .context("original_size_bytes exceeds i64::MAX")?,
                trim_start,
                trim_end,
                id,
            ],
        )?;
        ensure_updated(changed, id)
    }

    pub fn reset_stuck_compressing(&self) -> Result<Vec<i64>> {
        let mut conn = self.lock_conn();
        let tx = conn.transaction()?;
        let ids: Vec<i64> = {
            let mut stmt = tx.prepare(
                "SELECT id FROM clips WHERE compression_status = 'compressing' ORDER BY id ASC",
            )?;
            let rows = stmt.query_map([], |row| row.get(0))?;
            rows.collect::<std::result::Result<Vec<i64>, _>>()?
        };

        if !ids.is_empty() {
            tx.execute(
                "UPDATE clips
                 SET compression_status = 'failed',
                     compression_error = 'Compression interrupted before completion'
                 WHERE compression_status = 'compressing'",
                [],
            )?;
        }
        tx.commit()?;
        Ok(ids)
    }

    pub fn delete_clip(&self, id: i64) -> Result<Option<Clip>> {
        let mut conn = self.lock_conn();
        let tx = conn.transaction()?;
        let sql = format!("SELECT {CLIP_COLUMNS} FROM clips WHERE id = ?1");
        let clip = tx.query_row(&sql, params![id], row_to_clip).optional()?;
        if clip.is_some() {
            tx.execute("DELETE FROM clips WHERE id = ?1", params![id])?;
        }
        tx.commit()?;
        Ok(clip)
    }
}

fn ensure_updated(changed: usize, id: i64) -> Result<()> {
    if changed == 0 {
        return Err(DbError::ClipNotFound(id).into());
    }
    Ok(())
}

fn to_u32(column: &'static str, value: i64) -> rusqlite::Result<u32> {
    u32::try_from(value).map_err(|_| {
        rusqlite::Error::FromSqlConversionFailure(
            0,
            rusqlite::types::Type::Integer,
            Box::new(DbError::NegativeInteger(column, value)),
        )
    })
}

fn to_u64(column: &'static str, value: i64) -> rusqlite::Result<u64> {
    u64::try_from(value).map_err(|_| {
        rusqlite::Error::FromSqlConversionFailure(
            0,
            rusqlite::types::Type::Integer,
            Box::new(DbError::NegativeInteger(column, value)),
        )
    })
}

fn row_to_clip(row: &Row<'_>) -> rusqlite::Result<Clip> {
    let status_str: String = row.get(17)?;
    let compression_status = CompressionStatus::from_str_name(&status_str).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            17,
            rusqlite::types::Type::Text,
            Box::new(DbError::InvalidCompressionStatus(status_str)),
        )
    })?;

    let original_size_raw: Option<i64> = row.get(15)?;
    let original_size_bytes = original_size_raw
        .map(|val| to_u64("original_size_bytes", val))
        .transpose()?;

    Ok(Clip {
        id: row.get(0)?,
        file_path: row.get(1)?,
        thumbnail_path: row.get(2)?,
        title: row.get(3)?,
        game_name: row.get(4)?,
        window_title: row.get(5)?,
        description: row.get(6)?,
        created_at: row.get(7)?,
        duration_secs: row.get(8)?,
        width: to_u32("width", row.get(9)?)?,
        height: to_u32("height", row.get(10)?)?,
        fps: row.get(11)?,
        codec: row.get(12)?,
        audio_track_count: to_u32("audio_track_count", row.get(13)?)?,
        size_bytes: to_u64("size_bytes", row.get(14)?)?,
        original_size_bytes,
        is_saved: row.get::<_, i64>(16)? != 0,
        compression_status,
        compression_error: row.get(18)?,
        trim_start_secs: row.get(19)?,
        trim_end_secs: row.get(20)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{CompressionPreset, Encoder, Resolution};
    use rusqlite::Connection;
    use tempfile::TempDir;

    fn sample_clip(file_path: &str, game_name: &str, created_at: i64) -> NewClip {
        NewClip {
            file_path: file_path.to_string(),
            thumbnail_path: Some(format!("{file_path}.jpg")),
            title: "Clutch Moment".to_string(),
            game_name: game_name.to_string(),
            window_title: Some(game_name.to_string()),
            description: String::new(),
            created_at,
            duration_secs: 30.0,
            width: 1920,
            height: 1080,
            fps: 60.0,
            codec: "hevc".to_string(),
            audio_track_count: 2,
            size_bytes: 25_000_000,
            original_size_bytes: None,
            is_saved: false,
            compression_status: CompressionStatus::None,
            compression_error: None,
            trim_start_secs: None,
            trim_end_secs: None,
        }
    }

    #[test]
    fn default_settings_match_spec() {
        let settings = AppSettings::default();
        assert_eq!(settings.replay_length_secs, 30);
        assert_eq!(settings.fps, 60);
        assert_eq!(settings.resolution, Resolution::MonitorDefault);
        assert_eq!(settings.encoder, Encoder::NvencHevc);
        assert!(!settings.start_replay_on_launch);
        assert!(settings.auto_compress);
        assert_eq!(settings.compression_preset, CompressionPreset::Balanced);
        assert!(settings.separate_audio_tracks);
        assert_eq!(settings.audio_codec, "opus");
        assert_eq!(settings.desktop_audio_device, "default");
        assert_eq!(settings.mic_audio_device, "default");
        assert_eq!(settings.save_clip_keybind, "Alt+F10");
        assert_eq!(settings.toggle_replay_keybind, "Ctrl+Shift+F9");
        assert!(settings.notify_on_save);
        assert!(settings.chime_on_save);
        assert_eq!(settings.clips_dir, "~/Videos/Trophy");
        assert!(settings.auto_prune_enabled);
        assert_eq!(settings.max_unsaved_gb, 10);
        assert_eq!(settings.max_unsaved_days, 14);
    }

    #[test]
    fn settings_round_trip() {
        let db = Database::open_in_memory().unwrap();
        let modified = AppSettings {
            replay_length_secs: 45,
            fps: 120,
            resolution: Resolution::Res1080p,
            encoder: Encoder::NvencH264,
            start_replay_on_launch: true,
            auto_compress: false,
            compression_preset: CompressionPreset::Compact,
            separate_audio_tracks: false,
            audio_codec: "aac".to_string(),
            desktop_audio_device: "alsa_output.pci.monitor".to_string(),
            mic_audio_device: "alsa_input.usb_mic".to_string(),
            save_clip_keybind: "F9".to_string(),
            toggle_replay_keybind: "Ctrl+F8".to_string(),
            notify_on_save: false,
            chime_on_save: false,
            clips_dir: "/mnt/clips/Trophy".to_string(),
            auto_prune_enabled: false,
            max_unsaved_gb: 25,
            max_unsaved_days: 30,
        };
        db.save_settings(&modified).unwrap();
        let reloaded = db.load_settings().unwrap();
        assert_eq!(reloaded, modified);
    }

    #[test]
    fn clip_crud_and_metadata_and_games() {
        let db = Database::open_in_memory().unwrap();
        let id1 = db
            .insert_clip(&sample_clip("/clips/cs2_1.mkv", "CS2", 1000))
            .unwrap();
        let id2 = db
            .insert_clip(&sample_clip("/clips/cs2_2.mkv", "CS2", 2000))
            .unwrap();
        let _id3 = db
            .insert_clip(&sample_clip("/clips/elden_1.mkv", "Elden Ring", 3000))
            .unwrap();

        db.update_metadata(id1, "Mirage Ace", "CS2", "Clean 5k on A site")
            .unwrap();
        db.set_saved(id1, true).unwrap();

        let fetched = db.get_clip(id1).unwrap().expect("clip should exist");
        assert_eq!(fetched.title, "Mirage Ace");
        assert_eq!(fetched.game_name, "CS2");
        assert_eq!(fetched.description, "Clean 5k on A site");
        assert!(fetched.is_saved);

        let games = db.list_games().unwrap();
        let counts: Vec<(&str, u64)> = games
            .iter()
            .map(|g| (g.game_name.as_str(), g.clip_count))
            .collect();
        assert_eq!(counts, vec![("CS2", 2), ("Elden Ring", 1)]);

        let all = db.list_clips().unwrap();
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].created_at, 3000);

        let deleted = db.delete_clip(id2).unwrap();
        assert!(deleted.is_some());
        assert!(db.get_clip(id2).unwrap().is_none());
        assert!(db.delete_clip(999_999).unwrap().is_none());
    }

    #[test]
    fn reset_stuck_compressing_resets_only_compressing() {
        let db = Database::open_in_memory().unwrap();

        let mut c1 = sample_clip("/clips/c1.mkv", "CS2", 100);
        c1.compression_status = CompressionStatus::Compressing;
        let id_compressing = db.insert_clip(&c1).unwrap();

        let mut c2 = sample_clip("/clips/c2.mkv", "CS2", 200);
        c2.compression_status = CompressionStatus::Queued;
        let id_queued = db.insert_clip(&c2).unwrap();

        let mut c3 = sample_clip("/clips/c3.mkv", "CS2", 300);
        c3.compression_status = CompressionStatus::Done;
        let id_done = db.insert_clip(&c3).unwrap();

        let reset_ids = db.reset_stuck_compressing().unwrap();
        assert_eq!(reset_ids, vec![id_compressing]);

        let c1_after = db.get_clip(id_compressing).unwrap().unwrap();
        assert_eq!(c1_after.compression_status, CompressionStatus::Failed);
        assert!(
            c1_after
                .compression_error
                .as_deref()
                .is_some_and(|e| !e.is_empty()),
            "expected non-empty compression_error"
        );

        assert_eq!(
            db.get_clip(id_queued).unwrap().unwrap().compression_status,
            CompressionStatus::Queued
        );
        assert_eq!(
            db.get_clip(id_done).unwrap().unwrap().compression_status,
            CompressionStatus::Done
        );
    }

    #[test]
    fn db_enables_wal_and_indexes() {
        let dir = TempDir::new().unwrap();
        let db_path = dir.path().join("trophy.db");
        let _db = Database::open(&db_path).unwrap();

        let conn = Connection::open(&db_path).unwrap();
        let journal_mode: String = conn
            .query_row("PRAGMA journal_mode;", [], |row| row.get(0))
            .unwrap();
        assert_eq!(journal_mode.to_lowercase(), "wal");

        let mut stmt = conn
            .prepare("SELECT name FROM sqlite_master WHERE type = 'index' AND tbl_name = 'clips';")
            .unwrap();
        let indexes: Vec<String> = stmt
            .query_map([], |row| row.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        assert!(indexes.contains(&"idx_clips_created_at".to_string()));
        assert!(indexes.contains(&"idx_clips_game_name".to_string()));
        assert!(indexes.contains(&"idx_clips_is_saved".to_string()));
    }

    #[test]
    fn update_after_file_mutation_and_compression_state() {
        let db = Database::open_in_memory().unwrap();
        let id = db
            .insert_clip(&sample_clip("/clips/mut.mkv", "Valorant", 500))
            .unwrap();

        db.set_compression_state(id, CompressionStatus::Done, None)
            .unwrap();
        db.update_after_file_mutation(
            id,
            12.5,
            1280,
            720,
            60.0,
            "h264",
            1,
            8_000_000,
            Some(25_000_000),
            Some(5.0),
            Some(17.5),
        )
        .unwrap();

        let updated = db.get_clip(id).unwrap().unwrap();
        assert_eq!(updated.compression_status, CompressionStatus::Done);
        assert_eq!(updated.compression_error, None);
        assert_eq!(updated.duration_secs, 12.5);
        assert_eq!(updated.width, 1280);
        assert_eq!(updated.height, 720);
        assert_eq!(updated.codec, "h264");
        assert_eq!(updated.audio_track_count, 1);
        assert_eq!(updated.size_bytes, 8_000_000);
        assert_eq!(updated.original_size_bytes, Some(25_000_000));
        assert_eq!(updated.trim_start_secs, Some(5.0));
        assert_eq!(updated.trim_end_secs, Some(17.5));
    }
}
