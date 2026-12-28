use anyhow::{Context, Result};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::models::Encoder;

/// Snapshot of the daemon's current state sent in responses and status-change events.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonStatus {
    pub replay_active: bool,
    pub replay_length_secs: u32,
    pub encoder: Encoder,
    pub separate_audio_tracks: bool,
    pub audio_codec: String,
    pub save_clip_keybind: String,
    pub toggle_replay_keybind: String,
    pub last_error: Option<String>,
    pub missing_deps: Vec<String>,
    pub compressing_count: usize,
}

/// Request message sent from `trophy-ui` or CLI callers to `trophy-daemon`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DaemonRequest {
    GetStatus,
    StartReplay,
    StopReplay,
    ToggleReplay,
    SaveClip,
    ReloadSettings,
    SetOpenClip {
        clip_id: Option<i64>,
    },
    ApplyTrim {
        clip_id: i64,
        start_secs: f64,
        end_secs: f64,
    },
    RecompressClip {
        clip_id: i64,
    },
    DeleteClip {
        clip_id: i64,
    },
    RunPrune,
    OpenUi,
    SubscribeEvents,
    Shutdown,
}

/// Direct reply sent from `trophy-daemon` for a `DaemonRequest`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DaemonResponse {
    Ok,
    Status(DaemonStatus),
    Error(String),
}

/// Asynchronous event pushed over a subscribed Unix-socket connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DaemonEvent {
    StatusChanged(DaemonStatus),
    ClipCreated { clip_id: i64 },
    ClipUpdated { clip_id: i64 },
    ClipDeleted { clip_id: i64 },
    CompressionProgress { clip_id: i64, percent: u8 },
    CompressionFinished { clip_id: i64 },
    CompressionFailed { clip_id: i64, error: String },
    ClipPruned { clip_id: i64 },
    KeybindError { message: String },
    PreflightError { missing: Vec<String> },
}

/// Serializes an IPC message as a single-line compact JSON string (without a trailing newline).
pub fn encode_line<T: Serialize>(value: &T) -> Result<String> {
    serde_json::to_string(value).context("failed to serialize IPC message")
}

/// Deserializes an IPC message from a single JSON line (with or without trailing `\r`/`\n`).
pub fn decode_line<T: DeserializeOwned>(line: &str) -> Result<T> {
    let trimmed = line.trim_end_matches(['\r', '\n']);
    serde_json::from_str(trimmed).context("failed to deserialize IPC message")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_status() -> DaemonStatus {
        DaemonStatus {
            replay_active: true,
            replay_length_secs: 30,
            encoder: Encoder::NvencHevc,
            separate_audio_tracks: true,
            audio_codec: "opus".to_string(),
            save_clip_keybind: "Alt+F10".to_string(),
            toggle_replay_keybind: "Ctrl+Shift+F9".to_string(),
            last_error: Some("previous\nwarning".to_string()),
            missing_deps: vec!["gpu-screen-recorder".to_string(), "ffmpeg".to_string()],
            compressing_count: 2,
        }
    }

    fn assert_round_trip<T>(value: &T)
    where
        T: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug,
    {
        let encoded = encode_line(value).expect("encode_line should succeed");
        assert!(
            !encoded.contains('\n') && !encoded.contains('\r'),
            "encoded line must be single-line without embedded newlines: {encoded:?}"
        );
        let decoded: T = decode_line(&encoded).expect("decode_line should succeed");
        assert_eq!(&decoded, value);

        let with_newline = format!("{encoded}\n");
        let decoded_with_newline: T =
            decode_line(&with_newline).expect("decode_line should accept trailing newline");
        assert_eq!(&decoded_with_newline, value);
    }

    #[test]
    fn round_trip_all_daemon_requests() {
        let requests = [
            DaemonRequest::GetStatus,
            DaemonRequest::StartReplay,
            DaemonRequest::StopReplay,
            DaemonRequest::ToggleReplay,
            DaemonRequest::SaveClip,
            DaemonRequest::ReloadSettings,
            DaemonRequest::SetOpenClip { clip_id: None },
            DaemonRequest::SetOpenClip { clip_id: Some(42) },
            DaemonRequest::ApplyTrim {
                clip_id: 7,
                start_secs: 1.25,
                end_secs: 14.5,
            },
            DaemonRequest::RecompressClip { clip_id: 9 },
            DaemonRequest::DeleteClip { clip_id: 11 },
            DaemonRequest::RunPrune,
            DaemonRequest::OpenUi,
            DaemonRequest::SubscribeEvents,
            DaemonRequest::Shutdown,
        ];

        for req in &requests {
            assert_round_trip(req);
        }
    }

    #[test]
    fn round_trip_all_daemon_responses() {
        let mut clean_status = sample_status();
        clean_status.last_error = None;
        clean_status.missing_deps.clear();
        clean_status.replay_active = false;
        clean_status.encoder = Encoder::X264;
        clean_status.compressing_count = 0;

        let responses = [
            DaemonResponse::Ok,
            DaemonResponse::Status(sample_status()),
            DaemonResponse::Status(clean_status),
            DaemonResponse::Error("line 1\nline 2\r\nline 3".to_string()),
        ];

        for resp in &responses {
            assert_round_trip(resp);
        }
    }

    #[test]
    fn round_trip_all_daemon_events() {
        let events = [
            DaemonEvent::StatusChanged(sample_status()),
            DaemonEvent::ClipCreated { clip_id: 1 },
            DaemonEvent::ClipUpdated { clip_id: 2 },
            DaemonEvent::ClipDeleted { clip_id: 3 },
            DaemonEvent::CompressionProgress {
                clip_id: 4,
                percent: 67,
            },
            DaemonEvent::CompressionFinished { clip_id: 4 },
            DaemonEvent::CompressionFailed {
                clip_id: 5,
                error: "ffmpeg failed\nexit code 1".to_string(),
            },
            DaemonEvent::ClipPruned { clip_id: 6 },
            DaemonEvent::KeybindError {
                message: "invalid keybind\nAlt+Bad".to_string(),
            },
            DaemonEvent::PreflightError {
                missing: vec!["ffmpeg".to_string(), "ffprobe".to_string()],
            },
        ];

        for event in &events {
            assert_round_trip(event);
        }
    }

    #[test]
    fn decode_line_rejects_invalid_or_empty_input() {
        assert!(decode_line::<DaemonRequest>("").is_err());
        assert!(decode_line::<DaemonRequest>("\n").is_err());
        assert!(decode_line::<DaemonRequest>("{not json}").is_err());
    }
}
