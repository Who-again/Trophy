use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    canvas, container_query, div, img, prelude::*, px, relative, svg, AnyElement, Bounds, Context,
    Entity, FontWeight, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, ObjectFit,
    Pixels, RenderImage, Window,
};
use image::{Frame, RgbaImage};
use trophy_core::ipc::DaemonRequest;
use trophy_core::media::{self, DiscordExportParams};
use trophy_core::models::{Clip, CompressionStatus};

use crate::app::{
    apply_text_backspace, apply_text_delete, apply_text_insert, apply_text_select_all,
    format_bytes, status_banner_style, BannerKind, Route, StatusBanner, TrophyApp,
};
use crate::player::{clamp_volume, PlayerState, TrackMixState, VideoFrame, MAX_VOLUME};
use crate::player_client::PlayerClient;
use crate::theme;
use crate::thumbnail_cache::LruThumbnailCache;

pub const MIN_TRIM_SPAN_SECS: f64 = 0.5;
const STEP_SECS: f64 = 5.0;
const DISCORD_ICON_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24"><path fill="#FFFFFF" d="M20.317 4.3698a19.7913 19.7913 0 00-4.8851-1.5152.0741.0741 0 00-.0785.0371c-.211.3753-.4447.8648-.6083 1.2495-1.8447-.2762-3.68-.2762-5.4868 0-.1636-.3933-.4058-.8742-.6177-1.2495a.077.077 0 00-.0785-.037 19.7363 19.7363 0 00-4.8852 1.515.0699.0699 0 00-.0321.0277C.5334 9.0458-.319 13.5799.0992 18.0578a.0824.0824 0 00.0312.0561c2.0528 1.5076 4.0413 2.4228 5.9929 3.0294a.0777.0777 0 00.0842-.0276c.4616-.6304.8731-1.2952 1.226-1.9942a.076.076 0 00-.0416-.1057c-.6528-.2476-1.2743-.5495-1.8722-.8923a.077.077 0 01-.0076-.1277c.1258-.0943.2517-.1923.3718-.2914a.0743.0743 0 01.0776-.0105c3.9278 1.7933 8.18 1.7933 12.0614 0a.0739.0739 0 01.0785.0095c.1202.099.246.1981.3728.2924a.077.077 0 01-.0066.1276 12.2986 12.2986 0 01-1.873.8914.0766.0766 0 00-.0407.1067c.3604.698.7719 1.3628 1.225 1.9932a.076.076 0 00.0842.0286c1.961-.6067 3.9495-1.5219 6.0023-3.0294a.077.077 0 00.0313-.0552c.5004-5.177-.8382-9.6739-3.5485-13.6604a.061.061 0 00-.0312-.0286zM8.02 15.3312c-1.1825 0-2.1569-1.0857-2.1569-2.419 0-1.3332.9555-2.4189 2.157-2.4189 1.2108 0 2.1757 1.0952 2.1568 2.419 0 1.3332-.9555 2.4189-2.1569 2.4189zm7.9748 0c-1.1825 0-2.1569-1.0857-2.1569-2.419 0-1.3332.9554-2.4189 2.1569-2.4189 1.2108 0 2.1757 1.0952 2.1568 2.419 0 1.3332-.946 2.4189-2.1568 2.4189Z"/></svg>"##;

pub fn save_clip_action_label(is_saved: bool) -> &'static str {
    if is_saved {
        "Unsave Clip"
    } else {
        "Save Clip"
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrimHandle {
    Start,
    End,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditorField {
    Title,
    GameName,
    Description,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveDrag {
    TrimStart,
    TrimEnd,
    Scrub,
    Track1Volume,
    Track2Volume,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PendingAction {
    Trim,
    Recompress,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ClipMediaFingerprint {
    pub file_path: String,
    pub size_bytes: u64,
    pub duration_secs: f64,
    pub codec: String,
    pub audio_track_count: u32,
}

impl ClipMediaFingerprint {
    pub fn from_clip(clip: &Clip) -> Self {
        Self {
            file_path: clip.file_path.clone(),
            size_bytes: clip.size_bytes,
            duration_secs: clip.duration_secs,
            codec: clip.codec.clone(),
            audio_track_count: clip.audio_track_count,
        }
    }

    pub fn differs_from(&self, clip: &Clip) -> bool {
        self.file_path != clip.file_path
            || self.size_bytes != clip.size_bytes
            || self.duration_secs.to_bits() != clip.duration_secs.to_bits()
            || self.codec != clip.codec
            || self.audio_track_count != clip.audio_track_count
    }
}

pub fn resolve_pending_action_on_update(
    pending: Option<PendingAction>,
    media_changed: bool,
    compression_status: CompressionStatus,
    compression_error: Option<&str>,
) -> (Option<PendingAction>, Option<StatusBanner>) {
    match pending {
        Some(PendingAction::Trim) => {
            if media_changed {
                (
                    None,
                    Some(StatusBanner::notice("Trim applied and clip reloaded.")),
                )
            } else {
                (Some(PendingAction::Trim), None)
            }
        }
        Some(PendingAction::Recompress) => match compression_status {
            CompressionStatus::Queued | CompressionStatus::Compressing => {
                (Some(PendingAction::Recompress), None)
            }
            CompressionStatus::Done => (
                None,
                Some(StatusBanner::notice("Re-compression complete.")),
            ),
            CompressionStatus::Failed => (
                None,
                Some(StatusBanner::error(
                    compression_error
                        .unwrap_or("Re-compression failed.")
                        .to_string(),
                )),
            ),
            CompressionStatus::None => (
                None,
                Some(StatusBanner::notice("Re-compression cancelled.")),
            ),
        },
        None => (None, None),
    }
}

pub struct PlayerViewState {
    pub clip_id: i64,
    pub clip: Clip,
    pub adjacent_ids: (Option<i64>, Option<i64>),
    pub file_path: String,
    pub media_fingerprint: ClipMediaFingerprint,
    pub player: Option<PlayerClient>,
    pub player_error: Option<String>,
    pub current_render_image: Option<Arc<RenderImage>>,
    pub title: String,
    pub game_name: String,
    pub description: String,
    pub focused_field: Option<EditorField>,
    pub field_selected_all: bool,
    pub metadata_dirty: bool,
    pub metadata_saved_notice: bool,
    pub trim_start: f64,
    pub trim_end: f64,
    pub loop_playback: bool,
    pub export_busy: bool,
    pub export_status: Option<StatusBanner>,
    pub pending_action: Option<PendingAction>,
    pub delete_confirm_open: bool,
    pub active_drag: Option<ActiveDrag>,
    pub is_fullscreen: bool,
    pub post_seek_boost_ticks: u8,
    pub cached_player_state: PlayerState,
    pub timeline_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub track1_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub track2_bounds: Rc<Cell<Bounds<Pixels>>>,
}

impl PlayerViewState {
    pub fn open(clip: &Clip) -> Self {
        Self::open_with_existing_client(clip.clone(), (None, None), None)
    }

    pub fn open_with_existing_client(
        clip: Clip,
        adjacent_ids: (Option<i64>, Option<i64>),
        existing_client: Option<PlayerClient>,
    ) -> Self {
        let path = PathBuf::from(&clip.file_path);
        let client_res = match existing_client {
            Some(client) if client.is_alive() => {
                let mix = TrackMixState::new(clip.audio_track_count);
                let (t1v, t1m) = mix.track_values(0);
                let (t2v, t2m) = mix.track_values(1);
                match client.switch_clip(
                    &path,
                    clip.audio_track_count,
                    clip.trim_start_secs,
                    clip.trim_end_secs,
                    false,
                    t1v,
                    t1m,
                    t2v,
                    t2m,
                ) {
                    Ok(()) => Ok(client),
                    Err(_) => {
                        drop(client);
                        PlayerClient::open(&path, clip.audio_track_count)
                    }
                }
            }
            _ => PlayerClient::open(&path, clip.audio_track_count),
        };

        let (player, player_error, cached_player_state) = match client_res {
            Ok(player) => {
                let snapshot = player.snapshot();
                let err = snapshot.error.clone();
                (Some(player), err, snapshot)
            }
            Err(err) => {
                let mix = TrackMixState::new(clip.audio_track_count);
                let (t1v, t1m) = mix.track_values(0);
                let (t2v, t2m) = mix.track_values(1);
                let msg = format!("{err:#}");
                let fallback = PlayerState {
                    playing: false,
                    finished: false,
                    position_secs: 0.0,
                    duration_secs: clip.duration_secs.max(0.0),
                    audio_track_count: clip.audio_track_count,
                    trim_start: clip.trim_start_secs,
                    trim_end: clip.trim_end_secs,
                    loop_playback: false,
                    track1_volume: t1v,
                    track1_muted: t1m,
                    track2_volume: t2v,
                    track2_muted: t2m,
                    error: Some(msg.clone()),
                };
                (None, Some(msg), fallback)
            }
        };

        let duration = clip.duration_secs.max(cached_player_state.duration_secs);
        let (trim_start, trim_end) = initial_trim_bounds(&clip, duration);

        let mut state = Self {
            clip_id: clip.id,
            file_path: clip.file_path.clone(),
            media_fingerprint: ClipMediaFingerprint::from_clip(&clip),
            player,
            player_error,
            current_render_image: None,
            title: clip.title.clone(),
            game_name: clip.game_name.clone(),
            description: clip.description.clone(),
            focused_field: None,
            field_selected_all: false,
            metadata_dirty: false,
            metadata_saved_notice: false,
            trim_start,
            trim_end,
            loop_playback: false,
            export_busy: false,
            export_status: None,
            pending_action: None,
            delete_confirm_open: false,
            active_drag: None,
            is_fullscreen: false,
            post_seek_boost_ticks: 10,
            cached_player_state,
            timeline_bounds: Rc::new(Cell::new(Bounds::default())),
            track1_bounds: Rc::new(Cell::new(Bounds::default())),
            track2_bounds: Rc::new(Cell::new(Bounds::default())),
            clip,
            adjacent_ids,
        };
        state.sync_trim_to_player();
        state
    }

    pub fn take_client(&mut self) -> Option<PlayerClient> {
        self.active_drag = None;
        self.player.take()
    }

    pub fn effective_duration(&self, clip_duration: f64) -> f64 {
        if self.cached_player_state.duration_secs.is_finite()
            && self.cached_player_state.duration_secs > 0.0
        {
            self.cached_player_state.duration_secs
        } else if clip_duration.is_finite() && clip_duration > 0.0 {
            clip_duration
        } else {
            0.0
        }
    }

    pub fn drop_current_image(&mut self, window: &mut Window) {
        if let Some(old_image) = self.current_render_image.take() {
            let _ = window.drop_image(old_image);
        }
    }

    pub fn replace_render_image(&mut self, next: Arc<RenderImage>, window: &mut Window) {
        self.drop_current_image(window);
        self.current_render_image = Some(next);
    }

    pub fn close_player(&mut self, window: &mut Window) {
        self.active_drag = None;
        self.drop_current_image(window);
        self.player = None;
    }

    pub fn take_image_for_deferred_drop(&mut self) -> Option<Arc<RenderImage>> {
        self.current_render_image.take()
    }

    pub fn frame_notify(&self) -> Option<Arc<tokio::sync::Notify>> {
        self.player.as_ref().map(PlayerClient::frame_notify)
    }

    pub fn sync_frame_and_state(&mut self, window: &mut Window) {
        let (frame, snapshot) = {
            let Some(player) = self.player.as_ref() else {
                return;
            };
            player.take_latest_frame_and_snapshot()
        };
        if let Some(frame) = frame {
            if let Some(next_image) = bgra_frame_to_render_image(frame) {
                self.replace_render_image(next_image, window);
            }
        }
        if snapshot.duration_secs.is_finite()
            && snapshot.duration_secs > 0.0
            && self.trim_end <= self.trim_start
        {
            self.trim_start = 0.0;
            self.trim_end = snapshot.duration_secs;
        }
        if snapshot.error.is_some() {
            self.player_error = snapshot.error.clone();
        }
        self.cached_player_state = snapshot;
    }

    pub fn sync_trim_to_player(&mut self) {
        if let Some(player) = self.player.as_mut() {
            let start = (self.trim_start > 0.0).then_some(self.trim_start);
            let end = (self.trim_end > 0.0).then_some(self.trim_end);
            player.set_trim_loop(start, end, self.loop_playback);
        }
        self.cached_player_state.trim_start = Some(self.trim_start);
        self.cached_player_state.trim_end = Some(self.trim_end);
        self.cached_player_state.loop_playback = self.loop_playback;
    }

    pub fn reload_from_clip(&mut self, clip: &Clip) -> Option<Arc<RenderImage>> {
        self.clip = clip.clone();
        let media_changed = self.media_fingerprint.differs_from(clip);
        let old_image = if media_changed {
            let old_image = self.current_render_image.take();
            let prev_track1_vol = self.cached_player_state.track1_volume;
            let prev_track1_muted = self.cached_player_state.track1_muted;
            let prev_track2_vol = self.cached_player_state.track2_volume;
            let prev_track2_muted = self.cached_player_state.track2_muted;
            let prev_loop = self.loop_playback;

            self.file_path = clip.file_path.clone();
            self.media_fingerprint = ClipMediaFingerprint::from_clip(clip);

            let (trim_start, trim_end) = initial_trim_bounds(clip, clip.duration_secs);
            self.trim_start = trim_start;
            self.trim_end = trim_end;
            self.loop_playback = prev_loop;

            let switch_res = match self.player.as_ref() {
                Some(client) if client.is_alive() => client
                    .switch_clip(
                        Path::new(&clip.file_path),
                        clip.audio_track_count,
                        (trim_start > 0.0).then_some(trim_start),
                        (trim_end > 0.0).then_some(trim_end),
                        prev_loop,
                        prev_track1_vol,
                        prev_track1_muted,
                        prev_track2_vol,
                        prev_track2_muted,
                    )
                    .map(|()| None),
                _ => PlayerClient::open(Path::new(&clip.file_path), clip.audio_track_count)
                    .map(|mut player| {
                        player.set_track_volume(0, prev_track1_vol);
                        player.set_track_muted(0, prev_track1_muted);
                        if clip.audio_track_count >= 2 {
                            player.set_track_volume(1, prev_track2_vol);
                            player.set_track_muted(1, prev_track2_muted);
                        }
                        player.set_trim_loop(
                            (trim_start > 0.0).then_some(trim_start),
                            (trim_end > 0.0).then_some(trim_end),
                            prev_loop,
                        );
                        Some(player)
                    }),
            };

            match switch_res {
                Ok(new_client) => {
                    if let Some(player) = new_client {
                        self.player = Some(player);
                    }
                    if let Some(player) = self.player.as_ref() {
                        let snapshot = player.snapshot();
                        self.player_error = snapshot.error.clone();
                        self.cached_player_state = snapshot;
                    }
                }
                Err(err) => {
                    let msg = format!("{err:#}");
                    self.player = None;
                    self.player_error = Some(msg.clone());
                    self.cached_player_state.error = Some(msg);
                    self.cached_player_state.duration_secs = clip.duration_secs.max(0.0);
                    self.cached_player_state.audio_track_count = clip.audio_track_count;
                }
            }
            self.post_seek_boost_ticks = 10;
            old_image
        } else {
            None
        };

        if !self.metadata_dirty {
            self.title = clip.title.clone();
            self.game_name = clip.game_name.clone();
            self.description = clip.description.clone();
        }

        let (next_pending, status_update) = resolve_pending_action_on_update(
            self.pending_action,
            media_changed,
            clip.compression_status,
            clip.compression_error.as_deref(),
        );
        self.pending_action = next_pending;
        if let Some(banner) = status_update {
            self.export_status = Some(banner);
        }

        old_image
    }

    pub fn field_text_mut(&mut self, field: EditorField) -> &mut String {
        match field {
            EditorField::Title => &mut self.title,
            EditorField::GameName => &mut self.game_name,
            EditorField::Description => &mut self.description,
        }
    }

    pub fn is_fast_poll_needed(&self) -> bool {
        self.cached_player_state.playing
            || self.current_render_image.is_none() && self.player.is_some() && self.player_error.is_none()
            || self.post_seek_boost_ticks > 0
    }
}

pub fn initial_trim_bounds(clip: &Clip, duration_secs: f64) -> (f64, f64) {
    let duration = if duration_secs.is_finite() && duration_secs > 0.0 {
        duration_secs
    } else {
        return (0.0, 0.0);
    };
    let raw_start = clip.trim_start_secs.unwrap_or(0.0);
    let raw_end = clip.trim_end_secs.unwrap_or(duration);
    if !raw_start.is_finite() || !raw_end.is_finite() || raw_end <= raw_start {
        return (0.0, duration);
    }
    let clamped_start = raw_start.clamp(0.0, duration);
    let clamped_end = raw_end.clamp(0.0, duration);
    if clamped_end - clamped_start < MIN_TRIM_SPAN_SECS.min(duration) {
        (0.0, duration)
    } else {
        (clamped_start, clamped_end)
    }
}

pub fn clamp_trim_handle(
    handle: TrimHandle,
    value: f64,
    current_start: f64,
    current_end: f64,
    duration_secs: f64,
) -> (f64, f64) {
    if !duration_secs.is_finite() || duration_secs <= 0.0 {
        return (0.0, 0.0);
    }
    if duration_secs <= MIN_TRIM_SPAN_SECS {
        return (0.0, duration_secs);
    }

    let mut start = if current_start.is_finite() {
        current_start.clamp(0.0, duration_secs)
    } else {
        0.0
    };
    let mut end = if current_end.is_finite() {
        current_end.clamp(0.0, duration_secs)
    } else {
        duration_secs
    };

    if end - start < MIN_TRIM_SPAN_SECS {
        if start + MIN_TRIM_SPAN_SECS <= duration_secs {
            end = start + MIN_TRIM_SPAN_SECS;
        } else {
            start = (duration_secs - MIN_TRIM_SPAN_SECS).max(0.0);
            end = duration_secs;
        }
    }

    if !value.is_finite() {
        return (start, end);
    }

    match handle {
        TrimHandle::Start => {
            let max_start = (end - MIN_TRIM_SPAN_SECS).max(0.0);
            (value.clamp(0.0, max_start), end)
        }
        TrimHandle::End => {
            let min_end = (start + MIN_TRIM_SPAN_SECS).min(duration_secs);
            (start, value.clamp(min_end, duration_secs))
        }
    }
}

pub fn bgra_frame_to_render_image(frame: VideoFrame) -> Option<Arc<RenderImage>> {
    if frame.width == 0 || frame.height == 0 {
        return None;
    }
    let expected_len = (frame.width as usize)
        .checked_mul(frame.height as usize)?
        .checked_mul(4)?;
    if frame.bgra.len() != expected_len {
        return None;
    }
    // GPUI's RenderImage stores BGRA pixels directly inside image::RgbaImage.
    let buffer = RgbaImage::from_raw(frame.width, frame.height, frame.bgra)?;
    Some(Arc::new(RenderImage::new([Frame::new(buffer)])))
}

pub fn ratio_from_bounds(x: Pixels, bounds: Bounds<Pixels>) -> f64 {
    let width = bounds.size.width.as_f32() as f64;
    if !width.is_finite() || width <= 0.0 {
        return 0.0;
    }
    let local_x = (x.as_f32() - bounds.origin.x.as_f32()) as f64;
    (local_x / width).clamp(0.0, 1.0)
}

pub fn format_timecode(secs: f64) -> String {
    let clamped = if secs.is_finite() && secs > 0.0 {
        secs
    } else {
        0.0
    };
    let tenths_total = (clamped * 10.0).round() as u64;
    let tenths = tenths_total % 10;
    let total_secs = tenths_total / 10;
    let hours = total_secs / 3600;
    let minutes = (total_secs % 3600) / 60;
    let seconds = total_secs % 60;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}.{tenths}")
    } else {
        format!("{minutes:02}:{seconds:02}.{tenths}")
    }
}

pub fn format_size_delta(size_bytes: u64, original_size_bytes: Option<u64>) -> Option<String> {
    let orig = original_size_bytes?;
    if orig == 0 || size_bytes >= orig {
        return None;
    }
    let saved_pct = ((orig - size_bytes) as f64 / orig as f64 * 100.0).round() as u32;
    Some(format!("-{saved_pct}% (from {})", format_bytes(orig)))
}

pub fn format_unix_timestamp(unix_secs: i64) -> String {
    let t = unix_secs as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let ptr = unsafe { libc::localtime_r(&t, &mut tm) };
    if ptr.is_null() {
        return format!("{unix_secs}");
    }
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min
    )
}

pub fn discord_export_output_path(clip: &Clip) -> PathBuf {
    let slug: String = clip
        .title
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .chars()
        .take(32)
        .collect();
    let suffix = if slug.is_empty() {
        "clip".to_string()
    } else {
        slug
    };
    let base_dir = std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base_dir
        .join("trophy-exports")
        .join(format!("trophy-{}-{}.mp4", clip.id, suffix))
}

/// Returns `(left_clip_id, right_clip_id)` for the currently open clip.
/// Under the default Newest-first library order, left (`idx - 1`) moves to
/// the newer ("after") clip and right (`idx + 1`) moves to the older ("previous") clip.
pub fn adjacent_clip_ids(
    clips: &[Clip],
    filter: &crate::app::LibraryFilter,
    current_clip_id: i64,
) -> (Option<i64>, Option<i64>) {
    let filtered = crate::app::filter_and_sort_clips(clips, filter);
    let ordered = if filtered.iter().any(|c| c.id == current_clip_id) {
        filtered
    } else {
        let fallback = crate::app::LibraryFilter {
            sort: filter.sort,
            ..Default::default()
        };
        crate::app::filter_and_sort_clips(clips, &fallback)
    };

    let Some(idx) = ordered.iter().position(|c| c.id == current_clip_id) else {
        return (None, None);
    };
    let left = idx.checked_sub(1).and_then(|i| ordered.get(i)).map(|c| c.id);
    let right = ordered.get(idx + 1).map(|c| c.id);
    (left, right)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayerEscapeAction {
    UnfocusField,
    ExitFullscreen,
    CancelDeleteConfirm,
    ExitToLibrary,
}

pub fn resolve_player_escape(
    focused_field: Option<EditorField>,
    is_fullscreen: bool,
    delete_confirm_open: bool,
) -> PlayerEscapeAction {
    if focused_field.is_some() {
        PlayerEscapeAction::UnfocusField
    } else if is_fullscreen {
        PlayerEscapeAction::ExitFullscreen
    } else if delete_confirm_open {
        PlayerEscapeAction::CancelDeleteConfirm
    } else {
        PlayerEscapeAction::ExitToLibrary
    }
}

pub fn handle_key_down(
    app: &mut TrophyApp,
    event: &KeyDownEvent,
    window: &mut Window,
    cx: &mut Context<TrophyApp>,
) -> bool {
    let Some((focused_field, is_fullscreen, delete_confirm_open)) = app
        .player
        .as_ref()
        .map(|p| (p.focused_field, p.is_fullscreen, p.delete_confirm_open))
    else {
        return false;
    };
    let ks = &event.keystroke;

    let Some(field) = focused_field else {
        if ks.modifiers.control || ks.modifiers.alt || ks.modifiers.platform {
            return false;
        }
        match ks.key.as_str() {
            "space" => {
                if let Some(player_state) = app.player.as_mut() {
                    if let Some(player) = player_state.player.as_ref() {
                        player.toggle_play();
                        player_state.cached_player_state = player.snapshot();
                        player_state.post_seek_boost_ticks = 6;
                    }
                }
                cx.notify();
                return true;
            }
            "f" => {
                app.toggle_player_fullscreen(window, cx);
                return true;
            }
            "escape" => {
                match resolve_player_escape(None, is_fullscreen, delete_confirm_open) {
                    PlayerEscapeAction::ExitFullscreen => {
                        app.set_player_fullscreen(false, window, cx);
                    }
                    PlayerEscapeAction::CancelDeleteConfirm => {
                        if let Some(player_state) = app.player.as_mut() {
                            player_state.delete_confirm_open = false;
                        }
                        cx.notify();
                    }
                    PlayerEscapeAction::ExitToLibrary => {
                        app.navigate(Route::Library, window, cx);
                    }
                    PlayerEscapeAction::UnfocusField => unreachable!(),
                }
                return true;
            }
            "left" => {
                if let Some(player_state) = app.player.as_mut() {
                    if let Some(player) = player_state.player.as_ref() {
                        player.step(-STEP_SECS);
                        player_state.cached_player_state = player.snapshot();
                        player_state.post_seek_boost_ticks = 10;
                    }
                }
                cx.notify();
                return true;
            }
            "right" => {
                if let Some(player_state) = app.player.as_mut() {
                    if let Some(player) = player_state.player.as_ref() {
                        player.step(STEP_SECS);
                        player_state.cached_player_state = player.snapshot();
                        player_state.post_seek_boost_ticks = 10;
                    }
                }
                cx.notify();
                return true;
            }
            _ => return false,
        }
    };

    let Some(player_state) = app.player.as_mut() else {
        return false;
    };

    match ks.key.as_str() {
        "escape" => {
            player_state.focused_field = None;
            player_state.field_selected_all = false;
            app.save_player_metadata(cx);
            cx.notify();
        }
        "tab" => {
            player_state.focused_field = Some(match field {
                EditorField::Title => EditorField::GameName,
                EditorField::GameName => EditorField::Description,
                EditorField::Description => EditorField::Title,
            });
            player_state.field_selected_all = false;
            app.save_player_metadata(cx);
            cx.notify();
        }
        "a" if ks.modifiers.control && !ks.modifiers.alt && !ks.modifiers.platform => {
            let mut selected = player_state.field_selected_all;
            let text_is_non_empty = !player_state.field_text_mut(field).is_empty();
            apply_text_select_all(if text_is_non_empty { "x" } else { "" }, &mut selected);
            player_state.field_selected_all = selected;
            cx.notify();
        }
        "c" if ks.modifiers.control && !ks.modifiers.alt && !ks.modifiers.platform => {
            if player_state.field_selected_all {
                let text = player_state.field_text_mut(field).clone();
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
            }
        }
        "x" if ks.modifiers.control && !ks.modifiers.alt && !ks.modifiers.platform => {
            if player_state.field_selected_all {
                let text = player_state.field_text_mut(field).clone();
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                let mut selected = player_state.field_selected_all;
                if apply_text_backspace(player_state.field_text_mut(field), &mut selected) {
                    player_state.metadata_dirty = true;
                    player_state.metadata_saved_notice = false;
                }
                player_state.field_selected_all = selected;
                cx.notify();
            }
        }
        "left" | "right" | "home" | "end"
            if !ks.modifiers.control && !ks.modifiers.alt && !ks.modifiers.platform =>
        {
            if player_state.field_selected_all {
                player_state.field_selected_all = false;
                cx.notify();
            }
        }
        "enter" => {
            if field == EditorField::Description {
                let mut selected = player_state.field_selected_all;
                if apply_text_insert(player_state.field_text_mut(field), &mut selected, "\n") {
                    player_state.metadata_dirty = true;
                    player_state.metadata_saved_notice = false;
                }
                player_state.field_selected_all = selected;
            } else {
                player_state.focused_field = None;
                player_state.field_selected_all = false;
                app.save_player_metadata(cx);
            }
            cx.notify();
        }
        "backspace" => {
            let was_selected = player_state.field_selected_all;
            let mut selected = player_state.field_selected_all;
            let changed =
                apply_text_backspace(player_state.field_text_mut(field), &mut selected);
            player_state.field_selected_all = selected;
            if changed {
                player_state.metadata_dirty = true;
                player_state.metadata_saved_notice = false;
                cx.notify();
            } else if was_selected {
                cx.notify();
            }
        }
        "delete" => {
            let was_selected = player_state.field_selected_all;
            let mut selected = player_state.field_selected_all;
            let changed = apply_text_delete(player_state.field_text_mut(field), &mut selected);
            player_state.field_selected_all = selected;
            if changed {
                player_state.metadata_dirty = true;
                player_state.metadata_saved_notice = false;
                cx.notify();
            } else if was_selected {
                cx.notify();
            }
        }
        "space" if !ks.modifiers.control && !ks.modifiers.alt && !ks.modifiers.platform => {
            let mut selected = player_state.field_selected_all;
            if apply_text_insert(player_state.field_text_mut(field), &mut selected, " ") {
                player_state.metadata_dirty = true;
                player_state.metadata_saved_notice = false;
            }
            player_state.field_selected_all = selected;
            cx.notify();
        }
        "v" if ks.modifiers.control => {
            if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                let cleaned = if field == EditorField::Description {
                    text
                } else {
                    text.replace('\n', " ")
                };
                let mut selected = player_state.field_selected_all;
                if apply_text_insert(player_state.field_text_mut(field), &mut selected, &cleaned) {
                    player_state.metadata_dirty = true;
                    player_state.metadata_saved_notice = false;
                }
                player_state.field_selected_all = selected;
                cx.notify();
            }
        }
        _ => {
            if ks.modifiers.control || ks.modifiers.alt || ks.modifiers.platform {
                return true;
            }
            if let Some(ch) = ks.key_char.as_deref() {
                if !ch.is_empty() && ch.chars().all(|c| !c.is_control()) {
                    let mut selected = player_state.field_selected_all;
                    if apply_text_insert(player_state.field_text_mut(field), &mut selected, ch) {
                        player_state.metadata_dirty = true;
                        player_state.metadata_saved_notice = false;
                    }
                    player_state.field_selected_all = selected;
                    cx.notify();
                }
            } else if ks.key.len() == 1 {
                let mut selected = player_state.field_selected_all;
                if apply_text_insert(player_state.field_text_mut(field), &mut selected, &ks.key) {
                    player_state.metadata_dirty = true;
                    player_state.metadata_saved_notice = false;
                }
                player_state.field_selected_all = selected;
                cx.notify();
            }
        }
    }
    true
}

pub fn handle_mouse_move(
    app: &mut TrophyApp,
    event: &MouseMoveEvent,
    cx: &mut Context<TrophyApp>,
) {
    let Some(clip_duration) = app.player.as_ref().map(|p| p.clip.duration_secs) else {
        return;
    };
    let Some(player_state) = app.player.as_mut() else {
        return;
    };
    let Some(drag) = player_state.active_drag else {
        return;
    };
    if !event.dragging() {
        player_state.active_drag = None;
        return;
    }

    let duration = player_state.effective_duration(clip_duration);
    match drag {
        ActiveDrag::TrimStart => {
            let ratio = ratio_from_bounds(event.position.x, player_state.timeline_bounds.get());
            let target = ratio * duration;
            let (s, e) = clamp_trim_handle(
                TrimHandle::Start,
                target,
                player_state.trim_start,
                player_state.trim_end,
                duration,
            );
            player_state.trim_start = s;
            player_state.trim_end = e;
            player_state.sync_trim_to_player();
            if let Some(player) = player_state.player.as_ref() {
                player.seek(s);
                player_state.cached_player_state = player.snapshot();
                player_state.post_seek_boost_ticks = 8;
            }
            cx.notify();
        }
        ActiveDrag::TrimEnd => {
            let ratio = ratio_from_bounds(event.position.x, player_state.timeline_bounds.get());
            let target = ratio * duration;
            let (s, e) = clamp_trim_handle(
                TrimHandle::End,
                target,
                player_state.trim_start,
                player_state.trim_end,
                duration,
            );
            player_state.trim_start = s;
            player_state.trim_end = e;
            player_state.sync_trim_to_player();
            if let Some(player) = player_state.player.as_ref() {
                player.seek(e);
                player_state.cached_player_state = player.snapshot();
                player_state.post_seek_boost_ticks = 8;
            }
            cx.notify();
        }
        ActiveDrag::Scrub => {
            let ratio = ratio_from_bounds(event.position.x, player_state.timeline_bounds.get());
            if let Some(player) = player_state.player.as_ref() {
                player.seek(ratio * duration);
                player_state.cached_player_state = player.snapshot();
                player_state.post_seek_boost_ticks = 8;
            }
            cx.notify();
        }
        ActiveDrag::Track1Volume => {
            let ratio = ratio_from_bounds(event.position.x, player_state.track1_bounds.get());
            let vol = clamp_volume((ratio as f32) * MAX_VOLUME);
            if let Some(player) = player_state.player.as_ref() {
                player.set_track_volume(0, vol);
                player_state.cached_player_state = player.snapshot();
            } else {
                player_state.cached_player_state.track1_volume = vol;
            }
            cx.notify();
        }
        ActiveDrag::Track2Volume => {
            if player_state.cached_player_state.audio_track_count < 2 {
                player_state.active_drag = None;
                return;
            }
            let ratio = ratio_from_bounds(event.position.x, player_state.track2_bounds.get());
            let vol = clamp_volume((ratio as f32) * MAX_VOLUME);
            if let Some(player) = player_state.player.as_ref() {
                player.set_track_volume(1, vol);
                player_state.cached_player_state = player.snapshot();
            } else {
                player_state.cached_player_state.track2_volume = vol;
            }
            cx.notify();
        }
    }
}

pub fn handle_mouse_up(app: &mut TrophyApp, cx: &mut Context<TrophyApp>) {
    if let Some(player_state) = app.player.as_mut() {
        if player_state.active_drag.take().is_some() {
            cx.notify();
        }
    }
}

pub fn render_player(
    app: &mut TrophyApp,
    window: &mut Window,
    cx: &mut Context<TrophyApp>,
) -> AnyElement {
    let p = theme::active();
    if app.player.is_none() {
        return div()
            .flex_1()
            .h_full()
            .bg(theme::color(p.bg_canvas))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(13.0))
            .text_color(theme::color(p.text_secondary))
            .child("Clip not loaded.")
            .into_any_element();
    }

    if let Some(player_state) = app.player.as_mut() {
        player_state.sync_frame_and_state(window);
    }

    let thumbnail_cache = &app.thumbnail_cache;
    let Some(player_state) = app.player.as_ref() else {
        return div().flex_1().h_full().into_any_element();
    };
    let clip = &player_state.clip;

    let duration = player_state.effective_duration(clip.duration_secs);
    let position = player_state.cached_player_state.position_secs.clamp(0.0, duration.max(0.0));
    let playing = player_state.cached_player_state.playing;
    let finished = player_state.cached_player_state.finished;
    let is_fullscreen = player_state.is_fullscreen;
    let trim_start = player_state.trim_start;
    let trim_end = if player_state.trim_end > player_state.trim_start {
        player_state.trim_end
    } else {
        duration
    };
    let loop_playback = player_state.loop_playback;
    let current_image = player_state.current_render_image.clone();
    let player_error = player_state.player_error.as_deref();
    let audio_track_count = player_state
        .cached_player_state
        .audio_track_count
        .max(clip.audio_track_count);
    let track1_vol = player_state.cached_player_state.track1_volume;
    let track1_muted = player_state.cached_player_state.track1_muted;
    let track2_vol = player_state.cached_player_state.track2_volume;
    let track2_muted = player_state.cached_player_state.track2_muted;
    let timeline_bounds = Rc::clone(&player_state.timeline_bounds);
    let track1_bounds = Rc::clone(&player_state.track1_bounds);
    let track2_bounds = Rc::clone(&player_state.track2_bounds);

    let title = player_state.title.as_str();
    let game_name = player_state.game_name.as_str();
    let description = player_state.description.as_str();
    let focused_field = player_state.focused_field;
    let field_selected_all = player_state.field_selected_all;
    let metadata_dirty = player_state.metadata_dirty;
    let metadata_saved_notice = player_state.metadata_saved_notice;
    let export_busy = player_state.export_busy;
    let export_status = player_state.export_status.as_ref();
    let delete_confirm_open = player_state.delete_confirm_open;

    let (left_clip_id, right_clip_id) = player_state.adjacent_ids;

    if is_fullscreen {
        return render_fullscreen_player(
            clip,
            title,
            current_image,
            thumbnail_cache,
            player_error,
            playing,
            finished,
            position,
            duration,
            loop_playback,
            left_clip_id,
            right_clip_id,
            timeline_bounds,
            p,
            cx,
        );
    }

    let breadcrumb = render_breadcrumb(clip, title, game_name, p, cx);
    let preflight_banner = app.preflight_banner.as_deref();
    let status_banner = app.status_banner.as_ref();

    let viewport = render_viewport(
        clip,
        current_image,
        thumbnail_cache,
        player_error,
        playing,
        finished,
        position,
        duration,
        p,
        cx,
    );
    let viewport_row = div()
        .w_full()
        .flex()
        .flex_row()
        .items_stretch()
        .gap_2()
        .child(render_media_switch_button(
            "player-switch-left",
            "‹",
            left_clip_id,
            false,
            p,
            cx,
        ))
        .child(div().flex_1().min_w_0().child(viewport))
        .child(render_media_switch_button(
            "player-switch-right",
            "›",
            right_clip_id,
            false,
            p,
            cx,
        ));
    let playback_card = render_playback_and_trim_card(
        playing,
        finished,
        position,
        duration,
        trim_start,
        trim_end,
        loop_playback,
        timeline_bounds,
        p,
        cx,
    );
    let mixer_card = render_audio_mixer_card(
        audio_track_count,
        track1_vol,
        track1_muted,
        track2_vol,
        track2_muted,
        track1_bounds,
        track2_bounds,
        p,
        cx,
    );
    let inspector_content = render_inspector(
        clip,
        title,
        game_name,
        description,
        focused_field,
        field_selected_all,
        metadata_dirty,
        metadata_saved_notice,
        export_busy,
        export_status,
        delete_confirm_open,
        duration,
        trim_start,
        trim_end,
        p,
        cx,
    );

    div()
        .flex_1()
        .h_full()
        .min_w_0()
        .flex()
        .flex_col()
        .bg(theme::color(p.bg_canvas))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, _, cx| {
                let had_focus = this
                    .player
                    .as_mut()
                    .map(|p| {
                        p.field_selected_all = false;
                        p.focused_field.take().is_some()
                    })
                    .unwrap_or(false);
                if had_focus {
                    this.save_player_metadata(cx);
                    cx.notify();
                }
            }),
        )
        .when_some(preflight_banner, |el, msg| {
            el.child(render_inline_banner(
                "player-preflight-banner",
                theme::DANGER_RED,
                theme::DANGER_RED,
                "Missing dependencies",
                msg,
                None,
            ))
        })
        .when_some(status_banner, |el, banner| {
            let (bg_accent, text_accent, label) = status_banner_style(banner.kind);
            el.child(render_inline_banner(
                "player-status-banner",
                bg_accent,
                text_accent,
                label,
                &banner.message,
                Some(Box::new(cx.listener(|this, _, _, cx| {
                    this.status_banner = None;
                    cx.notify();
                }))),
            ))
        })
        .child(breadcrumb)
        .child(
            div()
                .flex_1()
                .min_h_0()
                .w_full()
                .child(container_query(move |size, _window, _cx| {
                    let inspector_width = if size.width >= px(1120.0) {
                        px(500.0)
                    } else if size.width >= px(920.0) {
                        px(420.0)
                    } else {
                        px(350.0)
                    };

                    div()
                        .size_full()
                        .flex()
                        .flex_row()
                        .min_w_0()
                        .min_h_0()
                        .child(
                            div()
                                .id("player-left-scroll")
                                .flex_1()
                                .min_w_0()
                                .h_full()
                                .overflow_y_scroll()
                                .p_5()
                                .flex()
                                .flex_col()
                                .gap_4()
                                .child(viewport_row)
                                .child(playback_card)
                                .child(mixer_card),
                        )
                        .child(
                            div()
                                .id("player-inspector-scroll")
                                .w(inspector_width)
                                .flex_none()
                                .h_full()
                                .overflow_y_scroll()
                                .bg(theme::color(p.bg_sidebar))
                                .border_l_1()
                                .border_color(theme::color(p.border_shell))
                                .p_4()
                                .flex()
                                .flex_col()
                                .gap_3p5()
                                .child(inspector_content),
                        )
                })),
        )
        .into_any_element()
}

type DismissFn = Box<dyn Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static>;

fn render_inline_banner(
    id: &'static str,
    bg_accent: u32,
    text_accent: u32,
    title: &'static str,
    message: &str,
    on_dismiss: Option<DismissFn>,
) -> AnyElement {
    let p = theme::active();
    let canvas_ink = p.canvas_ink();
    div()
        .id(id)
        .flex_none()
        .px_6()
        .py_2()
        .bg(theme::with_alpha(bg_accent, 0.14))
        .border_b_1()
        .border_color(theme::with_alpha(bg_accent, 0.45))
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .min_w_0()
                .child(
                    div()
                        .text_size(px(11.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::color(text_accent))
                        .child(title),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(theme::color(canvas_ink.primary))
                        .child(message.to_string()),
                ),
        )
        .when_some(on_dismiss, |el, handler| {
            el.child(
                div()
                    .id((id, 1_u64))
                    .cursor_pointer()
                    .px_2()
                    .py_0p5()
                    .rounded(px(4.0))
                    .text_size(px(11.0))
                    .text_color(theme::color(canvas_ink.secondary))
                    .hover(move |s| s.text_color(theme::color(canvas_ink.primary)))
                    .on_click(handler)
                    .child("Dismiss"),
            )
        })
        .into_any_element()
}

fn render_breadcrumb(
    clip: &Clip,
    title: &str,
    game_name: &str,
    p: theme::ThemePalette,
    cx: &mut Context<TrophyApp>,
) -> AnyElement {
    let canvas_ink = p.canvas_ink();
    let control_ink = p.control_ink();
    let sidebar_ink = p.sidebar_ink();
    let clip_id = clip.id;

    div()
        .flex_none()
        .h(px(56.0))
        .px_5()
        .border_b_1()
        .border_color(theme::color(p.border_shell))
        .bg(theme::color(p.bg_canvas))
        .flex()
        .items_center()
        .gap_3()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2p5()
                .min_w_0()
                .child(
                    div()
                        .id("player-back-library")
                        .cursor_pointer()
                        .flex_none()
                        .h(px(30.0))
                        .px_3()
                        .rounded(px(6.0))
                        .bg(theme::color(p.bg_control))
                        .border_1()
                        .border_color(theme::color(p.border_control))
                        .flex()
                        .items_center()
                        .text_size(px(12.0))
                        .text_color(theme::color(control_ink.label))
                        .hover(move |s| s.bg(theme::color(p.bg_card)))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.navigate(Route::Library, window, cx);
                        }))
                        .child("← Library"),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(theme::color(canvas_ink.muted))
                        .child("/"),
                )
                .child(
                    div()
                        .min_w_0()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::color(canvas_ink.primary))
                        .text_ellipsis()
                        .child(if title.trim().is_empty() {
                            format!("Clip #{clip_id}")
                        } else {
                            title.to_string()
                        }),
                )
                .child(
                    div()
                        .flex_none()
                        .px_2()
                        .py_0p5()
                        .rounded(px(4.0))
                        .bg(theme::color(p.bg_sidebar))
                        .border_1()
                        .border_color(theme::color(p.border_div))
                        .text_size(px(11.0))
                        .text_color(theme::color(sidebar_ink.label))
                        .child(if game_name.trim().is_empty() {
                            "Desktop".to_string()
                        } else {
                            game_name.to_string()
                        }),
                ),
        )
        .into_any_element()
}

fn render_play_overlay(finished: bool, p: theme::ThemePalette) -> AnyElement {
    let viewport_accent_text = p.accent_text_on(p.bg_viewport);
    div()
        .absolute()
        .inset_0()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_2()
        .child(
            div()
                .size(px(64.0))
                .rounded_full()
                .bg(theme::with_alpha(p.bg_viewport, 0.8))
                .border_2()
                .border_color(theme::with_alpha(viewport_accent_text, 0.9))
                .flex()
                .items_center()
                .justify_center()
                .when(!finished, |el| el.pl_1())
                .text_size(px(if finished { 26.0 } else { 22.0 }))
                .text_color(gpui::white())
                .child(if finished { "↺" } else { "▶" }),
        )
        .when(finished, |el| {
            el.child(
                div()
                    .px_2p5()
                    .py_1()
                    .rounded(px(4.0))
                    .bg(theme::with_alpha(p.bg_viewport, 0.82))
                    .text_size(px(11.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(gpui::white())
                    .child("Click to replay"),
            )
        })
        .into_any_element()
}

fn transport_button_label(playing: bool, finished: bool) -> &'static str {
    if playing {
        "❚❚ Pause"
    } else if finished {
        "↺ Replay"
    } else {
        "▶ Play"
    }
}

fn render_media_switch_button(
    id: &'static str,
    chevron: &'static str,
    target_clip_id: Option<i64>,
    fullscreen: bool,
    p: theme::ThemePalette,
    cx: &mut Context<TrophyApp>,
) -> AnyElement {
    let base = div()
        .id(id)
        .flex_none()
        .w(px(if fullscreen { 44.0 } else { 36.0 }))
        .rounded(px(8.0))
        .border_1()
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(22.0))
        .font_weight(FontWeight::SEMIBOLD)
        .child(chevron);

    let bg_hex = if fullscreen { p.bg_sidebar } else { p.bg_card };
    let ink = theme::ThemePalette::ink_on(bg_hex);
    let hover_accent = p.accent_text_on(p.bg_control);

    match target_clip_id {
        Some(next_id) => base
            .cursor_pointer()
            .bg(theme::color(bg_hex))
            .border_color(theme::color(p.border_div))
            .text_color(theme::color(ink.primary))
            .hover(move |s| {
                s.bg(theme::color(p.bg_control))
                    .border_color(theme::color(hover_accent))
                    .text_color(theme::color(hover_accent))
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.navigate(Route::Player(next_id), window, cx);
            }))
            .into_any_element(),
        None => base
            .cursor_default()
            .bg(theme::with_alpha(bg_hex, 0.65))
            .border_color(theme::with_alpha(p.border_div, 0.5))
            .text_color(theme::color(ink.muted))
            .into_any_element(),
    }
}

#[allow(clippy::too_many_arguments)]
fn render_fullscreen_player(
    clip: &Clip,
    title: &str,
    current_image: Option<Arc<RenderImage>>,
    thumbnail_cache: &Entity<LruThumbnailCache>,
    player_error: Option<&str>,
    playing: bool,
    finished: bool,
    position: f64,
    duration: f64,
    loop_playback: bool,
    left_clip_id: Option<i64>,
    right_clip_id: Option<i64>,
    timeline_bounds: Rc<Cell<Bounds<Pixels>>>,
    p: theme::ThemePalette,
    cx: &mut Context<TrophyApp>,
) -> AnyElement {
    let sidebar_ink = p.sidebar_ink();
    let control_ink = p.control_ink();
    let sidebar_accent_text = p.accent_text_on(p.bg_sidebar);
    let viewport_accent_text = p.accent_text_on(p.bg_viewport);
    let has_frame = current_image.is_some();
    let thumb_path = (!has_frame)
        .then(|| {
            clip.thumbnail_path
                .as_deref()
                .map(PathBuf::from)
                .filter(|path| path.is_file())
        })
        .flatten();
    let has_thumb = thumb_path.is_some();
    let safe_dur = if duration.is_finite() && duration > 0.0 {
        duration
    } else {
        1.0
    };
    let pos_ratio = (position / safe_dur).clamp(0.0, 1.0) as f32;
    let spec_label = format!(
        "{}×{} · {:.0} FPS · {}",
        clip.width,
        clip.height,
        clip.fps.max(0.0),
        clip.codec.to_uppercase()
    );
    let display_title = if title.trim().is_empty() {
        format!("Clip #{}", clip.id)
    } else {
        title.to_string()
    };
    let timecode_label = format!("{} / {}", format_timecode(position), format_timecode(duration));
    let bounds_for_canvas = Rc::clone(&timeline_bounds);
    let bounds_for_track = Rc::clone(&timeline_bounds);

    div()
        .id("player-fullscreen-root")
        .size_full()
        .flex()
        .flex_col()
        .bg(theme::color(p.bg_viewport))
        .child(
            div()
                .flex_1()
                .min_h_0()
                .w_full()
                .flex()
                .flex_row()
                .items_stretch()
                .gap_2()
                .px_2()
                .pt_2()
                .child(render_media_switch_button(
                    "player-fs-switch-left",
                    "‹",
                    left_clip_id,
                    true,
                    p,
                    cx,
                ))
                .child(
                    div()
                        .id("player-viewport-fullscreen")
                        .cursor_pointer()
                        .relative()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .rounded(px(8.0))
                        .overflow_hidden()
                        .bg(theme::color(p.bg_viewport))
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(player_state) = this.player.as_mut() {
                        if let Some(player) = player_state.player.as_ref() {
                            player.toggle_play();
                            player_state.cached_player_state = player.snapshot();
                            player_state.post_seek_boost_ticks = 6;
                        }
                    }
                    cx.notify();
                }))
                .when_some(current_image, |el, frame| {
                    el.child(img(frame).size_full().object_fit(ObjectFit::Contain))
                })
                .when(!has_frame, |el| {
                    el.when_some(thumb_path, |el, path| {
                        el.child(
                            img(path)
                                .image_cache(thumbnail_cache)
                                .size_full()
                                .object_fit(ObjectFit::Contain)
                                .opacity(0.45),
                        )
                    })
                    .when(!has_thumb && player_error.is_none(), |el| {
                        el.child(
                            div()
                                .size_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(12.0))
                                .text_color(theme::color(0x9D9D9D))
                                .child("Loading video frame..."),
                        )
                    })
                })
                .when_some(player_error, |el, err| {
                    el.child(
                        div()
                            .absolute()
                            .inset_0()
                            .bg(theme::with_alpha(p.bg_viewport, 0.85))
                            .flex()
                            .flex_col()
                            .items_center()
                            .justify_center()
                            .p_6()
                            .gap_2()
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme::color(theme::DANGER_RED))
                                    .child("Playback unavailable"),
                            )
                            .child(
                                div()
                                    .max_w(px(560.0))
                                    .text_center()
                                    .text_size(px(11.0))
                                    .text_color(theme::color(0xCCCCCC))
                                    .child(err.to_string()),
                            ),
                    )
                })
                // Top-left title & spec HUD
                .child(
                    div()
                        .absolute()
                        .top_4()
                        .left_4()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .px_2p5()
                                .py_1()
                                .rounded(px(4.0))
                                .bg(theme::with_alpha(p.bg_viewport, 0.84))
                                .border_1()
                                .border_color(theme::with_alpha(0xFFFFFF, 0.25))
                                .text_size(px(12.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(gpui::white())
                                .child(display_title),
                        )
                        .child(
                            div()
                                .px_2()
                                .py_1()
                                .rounded(px(4.0))
                                .bg(theme::with_alpha(p.bg_viewport, 0.84))
                                .border_1()
                                .border_color(theme::with_alpha(0xFFFFFF, 0.25))
                                .font_family(theme::FONT_MONO)
                                .text_size(px(10.0))
                                .text_color(theme::color(0xCCCCCC))
                                .child(spec_label),
                        ),
                )
                // Top-right exit button
                .child(
                    div()
                        .id("player-fullscreen-exit-top")
                        .cursor_pointer()
                        .absolute()
                        .top_4()
                        .right_4()
                        .h(px(30.0))
                        .px_3()
                        .rounded(px(6.0))
                        .bg(theme::with_alpha(p.bg_viewport, 0.84))
                        .border_1()
                        .border_color(theme::with_alpha(0xFFFFFF, 0.3))
                        .flex()
                        .items_center()
                        .text_size(px(11.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(gpui::white())
                        .hover(move |s| s.border_color(theme::color(viewport_accent_text)))
                        .on_click(cx.listener(|this, _, window, cx| {
                            cx.stop_propagation();
                            this.set_player_fullscreen(false, window, cx);
                        }))
                        .child("✕ Exit Fullscreen"),
                )
                .when(!playing, |el| el.child(render_play_overlay(finished, p))),
                )
                .child(render_media_switch_button(
                    "player-fs-switch-right",
                    "›",
                    right_clip_id,
                    true,
                    p,
                    cx,
                )),
        )
        // Compact bottom transport bar
        .child(
            div()
                .flex_none()
                .h(px(56.0))
                .px_5()
                .bg(theme::color(p.bg_sidebar))
                .border_t_1()
                .border_color(theme::color(p.border_shell))
                .flex()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .id("player-fs-play-pause")
                        .cursor_pointer()
                        .flex_none()
                        .h(px(32.0))
                        .px_4()
                        .rounded(px(6.0))
                        .bg(theme::color(p.accent))
                        .flex()
                        .items_center()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::color(p.on_accent))
                        .hover(|s| s.opacity(0.9))
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(player_state) = this.player.as_mut() {
                                if let Some(player) = player_state.player.as_ref() {
                                    player.toggle_play();
                                    player_state.cached_player_state = player.snapshot();
                                    player_state.post_seek_boost_ticks = 6;
                                }
                            }
                            cx.notify();
                        }))
                        .child(transport_button_label(playing, finished)),
                )
                .child(secondary_transport_btn(
                    "player-fs-step-back",
                    "-5s",
                    p,
                    cx.listener(|this, _, _, cx| {
                        if let Some(player_state) = this.player.as_mut() {
                            if let Some(player) = player_state.player.as_ref() {
                                player.step(-STEP_SECS);
                                player_state.cached_player_state = player.snapshot();
                                player_state.post_seek_boost_ticks = 10;
                            }
                        }
                        cx.notify();
                    }),
                ))
                .child(secondary_transport_btn(
                    "player-fs-step-fwd",
                    "+5s",
                    p,
                    cx.listener(|this, _, _, cx| {
                        if let Some(player_state) = this.player.as_mut() {
                            if let Some(player) = player_state.player.as_ref() {
                                player.step(STEP_SECS);
                                player_state.cached_player_state = player.snapshot();
                                player_state.post_seek_boost_ticks = 10;
                            }
                        }
                        cx.notify();
                    }),
                ))
                .child(
                    div()
                        .id("player-fs-timeline-track")
                        .relative()
                        .flex_1()
                        .min_w(px(120.0))
                        .h(px(12.0))
                        .rounded_full()
                        .bg(theme::color(p.bg_control))
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                let ratio =
                                    ratio_from_bounds(event.position.x, bounds_for_track.get());
                                let clip_dur = this
                                    .player
                                    .as_ref()
                                    .map(|p| p.clip.duration_secs)
                                    .unwrap_or(0.0);
                                if let Some(player_state) = this.player.as_mut() {
                                    let dur = player_state.effective_duration(clip_dur);
                                    player_state.active_drag = Some(ActiveDrag::Scrub);
                                    if let Some(player) = player_state.player.as_ref() {
                                        player.seek(ratio * dur);
                                        player_state.cached_player_state = player.snapshot();
                                        player_state.post_seek_boost_ticks = 8;
                                    }
                                }
                                cx.notify();
                            }),
                        )
                        .child(
                            canvas(
                                move |bounds, _window, _cx| {
                                    bounds_for_canvas.set(bounds);
                                },
                                |_bounds, _, _window, _cx| {},
                            )
                            .absolute()
                            .size_full(),
                        )
                        .child(
                            div()
                                .absolute()
                                .top_0()
                                .bottom_0()
                                .left_0()
                                .w(relative(pos_ratio))
                                .rounded_full()
                                .bg(theme::color(p.accent)),
                        )
                        .child(
                            div()
                                .absolute()
                                .top(px(-1.0))
                                .left(relative(pos_ratio))
                                .ml(px(-7.0))
                                .size(px(14.0))
                                .rounded_full()
                                .bg(theme::color(sidebar_ink.primary))
                                .border_2()
                                .border_color(theme::color(sidebar_accent_text)),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .font_family(theme::FONT_MONO)
                        .text_size(px(12.0))
                        .text_color(theme::color(sidebar_ink.primary))
                        .child(timecode_label),
                )
                .child(
                    div()
                        .id("player-fs-loop-toggle")
                        .cursor_pointer()
                        .flex_none()
                        .h(px(30.0))
                        .px_2p5()
                        .rounded(px(6.0))
                        .border_1()
                        .flex()
                        .items_center()
                        .text_size(px(11.0))
                        .font_weight(FontWeight::MEDIUM)
                        .when(loop_playback, |el| {
                            el.bg(theme::with_alpha(p.accent, 0.2))
                                .border_color(theme::color(sidebar_accent_text))
                                .text_color(theme::color(sidebar_accent_text))
                        })
                        .when(!loop_playback, |el| {
                            el.bg(theme::color(p.bg_control))
                                .border_color(theme::color(p.border_control))
                                .text_color(theme::color(control_ink.label))
                                .hover(move |s| s.bg(theme::color(p.bg_card)))
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(player_state) = this.player.as_mut() {
                                player_state.loop_playback = !player_state.loop_playback;
                                player_state.sync_trim_to_player();
                            }
                            cx.notify();
                        }))
                        .child(if loop_playback { "↻ Loop ON" } else { "↻ Loop" }),
                )
                .child(
                    div()
                        .id("player-fs-exit-btn")
                        .cursor_pointer()
                        .flex_none()
                        .h(px(30.0))
                        .px_3()
                        .rounded(px(6.0))
                        .bg(theme::color(p.bg_control))
                        .border_1()
                        .border_color(theme::color(p.border_control))
                        .flex()
                        .items_center()
                        .text_size(px(11.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme::color(control_ink.label))
                        .hover(move |s| {
                            let hover_accent = p.accent_text_on(p.bg_card);
                            s.bg(theme::color(p.bg_card))
                                .border_color(theme::color(hover_accent))
                                .text_color(theme::color(p.card_ink().primary))
                        })
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.set_player_fullscreen(false, window, cx);
                        }))
                        .child("Exit (F / Esc)"),
                ),
        )
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_viewport(
    clip: &Clip,
    current_image: Option<Arc<RenderImage>>,
    thumbnail_cache: &Entity<LruThumbnailCache>,
    player_error: Option<&str>,
    playing: bool,
    finished: bool,
    position: f64,
    duration: f64,
    p: theme::ThemePalette,
    cx: &mut Context<TrophyApp>,
) -> AnyElement {
    let viewport_accent_text = p.accent_text_on(p.bg_viewport);
    let has_frame = current_image.is_some();
    let thumb_path = (!has_frame)
        .then(|| {
            clip.thumbnail_path
                .as_deref()
                .map(PathBuf::from)
                .filter(|path| path.is_file())
        })
        .flatten();
    let has_thumb = thumb_path.is_some();
    let spec_label = format!(
        "{}×{} · {:.0} FPS · {}",
        clip.width,
        clip.height,
        clip.fps.max(0.0),
        clip.codec.to_uppercase()
    );
    let timecode_label = format!("{} / {}", format_timecode(position), format_timecode(duration));

    div()
        .id("player-viewport")
        .cursor_pointer()
        .relative()
        .w_full()
        .aspect_ratio(16.0 / 9.0)
        .rounded(px(8.0))
        .overflow_hidden()
        .bg(theme::color(p.bg_viewport))
        .border_1()
        .border_color(theme::color(p.border_div))
        .on_click(cx.listener(|this, _, _, cx| {
            if let Some(player_state) = this.player.as_mut() {
                if let Some(player) = player_state.player.as_ref() {
                    player.toggle_play();
                    player_state.cached_player_state = player.snapshot();
                    player_state.post_seek_boost_ticks = 6;
                }
            }
            cx.notify();
        }))
        .when_some(current_image, |el, frame| {
            el.child(img(frame).size_full().object_fit(ObjectFit::Contain))
        })
        .when(!has_frame, |el| {
            el.when_some(thumb_path, |el, path| {
                el.child(
                    img(path)
                        .image_cache(thumbnail_cache)
                        .size_full()
                        .object_fit(ObjectFit::Contain)
                        .opacity(0.45),
                )
            })
            .when(!has_thumb && player_error.is_none(), |el| {
                el.child(
                    div()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(12.0))
                        .text_color(theme::color(0x9D9D9D))
                        .child("Loading video frame..."),
                )
            })
        })
        .when_some(player_error, |el, err| {
            el.child(
                div()
                    .absolute()
                    .inset_0()
                    .bg(theme::with_alpha(p.bg_viewport, 0.85))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .p_6()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::color(theme::DANGER_RED))
                            .child("Playback unavailable"),
                    )
                    .child(
                        div()
                            .max_w(px(520.0))
                            .text_center()
                            .text_size(px(11.0))
                            .text_color(theme::color(0xCCCCCC))
                            .child(err.to_string()),
                    ),
            )
        })
        // Spec HUD pill (top-left)
        .child(
            div()
                .absolute()
                .top_3()
                .left_3()
                .px_2()
                .py_1()
                .rounded(px(4.0))
                .bg(theme::with_alpha(p.bg_viewport, 0.84))
                .border_1()
                .border_color(theme::with_alpha(0xFFFFFF, 0.25))
                .font_family(theme::FONT_MONO)
                .text_size(px(10.0))
                .text_color(theme::color(0xCCCCCC))
                .child(spec_label),
        )
        // Timecode HUD pill (top-right)
        .child(
            div()
                .absolute()
                .top_3()
                .right_3()
                .px_2()
                .py_1()
                .rounded(px(4.0))
                .bg(theme::with_alpha(p.bg_viewport, 0.84))
                .border_1()
                .border_color(theme::with_alpha(0xFFFFFF, 0.25))
                .font_family(theme::FONT_MONO)
                .text_size(px(11.0))
                .text_color(gpui::white())
                .child(timecode_label),
        )
        // Center play/replay overlay when paused or finished
        .when(!playing, |el| el.child(render_play_overlay(finished, p)))
        // Bottom-right fullscreen button
        .child(
            div()
                .id("player-viewport-fullscreen-btn")
                .cursor_pointer()
                .absolute()
                .bottom_3()
                .right_3()
                .h(px(28.0))
                .px_2p5()
                .rounded(px(4.0))
                .bg(theme::with_alpha(p.bg_viewport, 0.84))
                .border_1()
                .border_color(theme::with_alpha(0xFFFFFF, 0.3))
                .flex()
                .items_center()
                .text_size(px(11.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(gpui::white())
                .hover(move |s| s.border_color(theme::color(viewport_accent_text)))
                .on_click(cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    this.toggle_player_fullscreen(window, cx);
                }))
                .child("⛶ Fullscreen"),
        )
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_playback_and_trim_card(
    playing: bool,
    finished: bool,
    position: f64,
    duration: f64,
    trim_start: f64,
    trim_end: f64,
    loop_playback: bool,
    timeline_bounds: Rc<Cell<Bounds<Pixels>>>,
    p: theme::ThemePalette,
    cx: &mut Context<TrophyApp>,
) -> AnyElement {
    let card_ink = p.card_ink();
    let control_ink = p.control_ink();
    let sidebar_ink = p.sidebar_ink();
    let card_accent_text = p.accent_text_on(p.bg_card);
    let sidebar_accent_text = p.accent_text_on(p.bg_sidebar);
    let safe_dur = if duration.is_finite() && duration > 0.0 {
        duration
    } else {
        1.0
    };
    let start_ratio = (trim_start / safe_dur).clamp(0.0, 1.0) as f32;
    let end_ratio = (trim_end / safe_dur).clamp(start_ratio as f64, 1.0) as f32;
    let pos_ratio = (position / safe_dur).clamp(0.0, 1.0) as f32;
    let trim_len = (trim_end - trim_start).max(0.0);

    let bounds_for_canvas = Rc::clone(&timeline_bounds);
    let bounds_for_track = Rc::clone(&timeline_bounds);

    div()
        .p_4()
        .rounded(px(8.0))
        .bg(theme::color(p.bg_card))
        .border_1()
        .border_color(theme::color(p.border_div))
        .flex()
        .flex_col()
        .gap_3()
        // Transport controls row
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .id("player-play-pause")
                        .cursor_pointer()
                        .h(px(32.0))
                        .px_4()
                        .rounded(px(6.0))
                        .bg(theme::color(p.accent))
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::color(p.on_accent))
                        .hover(|s| s.opacity(0.9))
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(player_state) = this.player.as_mut() {
                                if let Some(player) = player_state.player.as_ref() {
                                    player.toggle_play();
                                    player_state.cached_player_state = player.snapshot();
                                    player_state.post_seek_boost_ticks = 6;
                                }
                            }
                            cx.notify();
                        }))
                        .child(transport_button_label(playing, finished)),
                )
                .child(secondary_transport_btn(
                    "player-step-back",
                    "-5s",
                    p,
                    cx.listener(|this, _, _, cx| {
                        if let Some(player_state) = this.player.as_mut() {
                            if let Some(player) = player_state.player.as_ref() {
                                player.step(-STEP_SECS);
                                player_state.cached_player_state = player.snapshot();
                                player_state.post_seek_boost_ticks = 10;
                            }
                        }
                        cx.notify();
                    }),
                ))
                .child(secondary_transport_btn(
                    "player-step-fwd",
                    "+5s",
                    p,
                    cx.listener(|this, _, _, cx| {
                        if let Some(player_state) = this.player.as_mut() {
                            if let Some(player) = player_state.player.as_ref() {
                                player.step(STEP_SECS);
                                player_state.cached_player_state = player.snapshot();
                                player_state.post_seek_boost_ticks = 10;
                            }
                        }
                        cx.notify();
                    }),
                ))
                .child(
                    div()
                        .pl_1()
                        .font_family(theme::FONT_MONO)
                        .text_size(px(12.0))
                        .text_color(theme::color(card_ink.primary))
                        .child(format!(
                            "{} / {}",
                            format_timecode(position),
                            format_timecode(duration)
                        )),
                )
                .child(div().flex_1())
                .child(
                    div()
                        .px_2()
                        .py_1()
                        .rounded(px(4.0))
                        .bg(theme::with_alpha(p.accent, 0.14))
                        .border_1()
                        .border_color(theme::with_alpha(card_accent_text, 0.45))
                        .font_family(theme::FONT_MONO)
                        .text_size(px(11.0))
                        .text_color(theme::color(card_accent_text))
                        .child(format!(
                            "TRIM {} – {} ({:.1}s)",
                            format_timecode(trim_start),
                            format_timecode(trim_end),
                            trim_len
                        )),
                )
                .child(
                    div()
                        .id("player-loop-toggle")
                        .cursor_pointer()
                        .h(px(30.0))
                        .px_2p5()
                        .rounded(px(6.0))
                        .border_1()
                        .flex()
                        .items_center()
                        .text_size(px(11.0))
                        .font_weight(FontWeight::MEDIUM)
                        .when(loop_playback, |el| {
                            el.bg(theme::with_alpha(p.accent, 0.2))
                                .border_color(theme::color(card_accent_text))
                                .text_color(theme::color(card_accent_text))
                        })
                        .when(!loop_playback, |el| {
                            el.bg(theme::color(p.bg_control))
                                .border_color(theme::color(p.border_control))
                                .text_color(theme::color(control_ink.label))
                                .hover(move |s| s.bg(theme::color(p.bg_sidebar)))
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(player_state) = this.player.as_mut() {
                                player_state.loop_playback = !player_state.loop_playback;
                                player_state.sync_trim_to_player();
                            }
                            cx.notify();
                        }))
                        .child(if loop_playback { "↻ Loop ON" } else { "↻ Loop" }),
                )
                .child(
                    div()
                        .id("player-fullscreen-btn")
                        .cursor_pointer()
                        .h(px(30.0))
                        .px_2p5()
                        .rounded(px(6.0))
                        .bg(theme::color(p.bg_control))
                        .border_1()
                        .border_color(theme::color(p.border_control))
                        .flex()
                        .items_center()
                        .text_size(px(11.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme::color(control_ink.label))
                        .hover(move |s| {
                            s.bg(theme::color(p.bg_sidebar))
                                .border_color(theme::color(sidebar_accent_text))
                                .text_color(theme::color(sidebar_ink.primary))
                        })
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.toggle_player_fullscreen(window, cx);
                        }))
                        .child("⛶"),
                ),
        )
        // Interactive trim timeline track
        .child(
            div()
                .id("player-timeline-track")
                .relative()
                .w_full()
                .h(px(40.0))
                .rounded(px(6.0))
                .bg(theme::color(p.bg_sidebar))
                .border_1()
                .border_color(theme::color(p.border_div))
                .overflow_hidden()
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        let ratio = ratio_from_bounds(event.position.x, bounds_for_track.get());
                        let clip_dur = this
                            .player
                            .as_ref()
                            .map(|p| p.clip.duration_secs)
                            .unwrap_or(0.0);
                        if let Some(player_state) = this.player.as_mut() {
                            let dur = player_state.effective_duration(clip_dur);
                            player_state.active_drag = Some(ActiveDrag::Scrub);
                            if let Some(player) = player_state.player.as_ref() {
                                player.seek(ratio * dur);
                                player_state.cached_player_state = player.snapshot();
                                player_state.post_seek_boost_ticks = 8;
                            }
                        }
                        cx.notify();
                    }),
                )
                .child(
                    canvas(
                        move |bounds, _window, _cx| {
                            bounds_for_canvas.set(bounds);
                        },
                        |_bounds, _, _window, _cx| {},
                    )
                    .absolute()
                    .size_full(),
                )
                // Dimmed excluded left region
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left_0()
                        .w(relative(start_ratio))
                        .bg(theme::with_alpha(p.bg_viewport, 0.7)),
                )
                // Dimmed excluded right region
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left(relative(end_ratio))
                        .right_0()
                        .bg(theme::with_alpha(p.bg_viewport, 0.7)),
                )
                // Selected trim region highlight
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left(relative(start_ratio))
                        .w(relative((end_ratio - start_ratio).max(0.0)))
                        .bg(theme::with_alpha(p.accent, 0.24))
                        .border_t_2()
                        .border_b_2()
                        .border_color(theme::color(sidebar_accent_text)),
                )
                // Playhead line
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left(relative(pos_ratio))
                        .w(px(2.0))
                        .ml(px(-1.0))
                        .bg(theme::color(sidebar_ink.primary)),
                )
                // Interactive left start trim handle
                .child(
                    div()
                        .id("trim-handle-start")
                        .cursor_pointer()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left(relative(start_ratio))
                        .w(px(12.0))
                        .bg(theme::color(p.accent))
                        .border_r_1()
                        .border_color(theme::color(sidebar_accent_text))
                        .flex()
                        .items_center()
                        .justify_center()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                if let Some(player_state) = this.player.as_mut() {
                                    player_state.active_drag = Some(ActiveDrag::TrimStart);
                                }
                                cx.notify();
                            }),
                        )
                        .child(
                            div()
                                .w(px(2.0))
                                .h(px(16.0))
                                .rounded_full()
                                .bg(theme::color(p.on_accent)),
                        ),
                )
                // Interactive right end trim handle
                .child(
                    div()
                        .id("trim-handle-end")
                        .cursor_pointer()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left(relative(end_ratio))
                        .ml(px(-12.0))
                        .w(px(12.0))
                        .bg(theme::color(p.accent))
                        .border_l_1()
                        .border_color(theme::color(sidebar_accent_text))
                        .flex()
                        .items_center()
                        .justify_center()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                if let Some(player_state) = this.player.as_mut() {
                                    player_state.active_drag = Some(ActiveDrag::TrimEnd);
                                }
                                cx.notify();
                            }),
                        )
                        .child(
                            div()
                                .w(px(2.0))
                                .h(px(16.0))
                                .rounded_full()
                                .bg(theme::color(p.on_accent)),
                        ),
                ),
        )
        // Ruler ticks
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .font_family(theme::FONT_MONO)
                .text_size(px(10.0))
                .text_color(theme::color(card_ink.muted))
                .child("00:00.0")
                .child(format_timecode(duration * 0.5))
                .child(format_timecode(duration)),
        )
        .into_any_element()
}

fn secondary_transport_btn(
    id: &'static str,
    label: &'static str,
    p: theme::ThemePalette,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    let control_ink = p.control_ink();
    div()
        .id(id)
        .cursor_pointer()
        .h(px(32.0))
        .px_2p5()
        .rounded(px(6.0))
        .bg(theme::color(p.bg_control))
        .border_1()
        .border_color(theme::color(p.border_control))
        .flex()
        .items_center()
        .font_family(theme::FONT_MONO)
        .text_size(px(11.0))
        .text_color(theme::color(control_ink.label))
        .hover(move |s| s.bg(theme::color(p.bg_sidebar)))
        .on_click(on_click)
        .child(label)
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_audio_mixer_card(
    audio_track_count: u32,
    track1_vol: f32,
    track1_muted: bool,
    track2_vol: f32,
    track2_muted: bool,
    track1_bounds: Rc<Cell<Bounds<Pixels>>>,
    track2_bounds: Rc<Cell<Bounds<Pixels>>>,
    p: theme::ThemePalette,
    cx: &mut Context<TrophyApp>,
) -> AnyElement {
    let card_ink = p.card_ink();
    let card_accent_text = p.accent_text_on(p.bg_card);
    let track2_enabled = audio_track_count >= 2;

    div()
        .p_4()
        .rounded(px(8.0))
        .bg(theme::color(p.bg_card))
        .border_1()
        .border_color(theme::color(p.border_div))
        .flex()
        .flex_col()
        .gap_3()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .text_size(px(11.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme::color(card_ink.muted))
                                .child("AUDIO MIXER"),
                        )
                        .child(
                            div()
                                .px_1p5()
                                .py_0p5()
                                .rounded(px(4.0))
                                .bg(theme::with_alpha(p.accent, 0.14))
                                .border_1()
                                .border_color(theme::with_alpha(card_accent_text, 0.4))
                                .font_family(theme::FONT_MONO)
                                .text_size(px(10.0))
                                .text_color(theme::color(card_accent_text))
                                .child("PIPEWIRE"),
                        ),
                )
                .when(!track2_enabled, |el| {
                    el.child(
                        div()
                            .text_size(px(11.0))
                            .text_color(theme::color(card_ink.muted))
                            .child("Single-track clip · Track 2 disabled"),
                    )
                }),
        )
        .child(render_mixer_row(
            0,
            "Track 1 · Desktop / Game",
            track1_vol,
            track1_muted,
            audio_track_count >= 1,
            track1_bounds,
            ActiveDrag::Track1Volume,
            p,
            cx,
        ))
        .child(render_mixer_row(
            1,
            "Track 2 · Microphone",
            track2_vol,
            track2_muted,
            track2_enabled,
            track2_bounds,
            ActiveDrag::Track2Volume,
            p,
            cx,
        ))
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_mixer_row(
    track_index: usize,
    label: &'static str,
    volume: f32,
    muted: bool,
    enabled: bool,
    slider_bounds: Rc<Cell<Bounds<Pixels>>>,
    drag_kind: ActiveDrag,
    p: theme::ThemePalette,
    cx: &mut Context<TrophyApp>,
) -> AnyElement {
    let card_ink = p.card_ink();
    let control_ink = p.control_ink();
    let sidebar_ink = p.sidebar_ink();
    let card_accent_text = p.accent_text_on(p.bg_card);
    let ratio = (clamp_volume(volume) / MAX_VOLUME).clamp(0.0, 1.0);
    let pct = (clamp_volume(volume) * 100.0).round() as u32;
    let bounds_for_canvas = Rc::clone(&slider_bounds);
    let bounds_for_click = Rc::clone(&slider_bounds);

    div()
        .flex()
        .items_center()
        .gap_3()
        .when(!enabled, |el| el.opacity(0.45))
        .child(
            div()
                .id(("mixer-mute", track_index as u64))
                .w(px(64.0))
                .h(px(28.0))
                .rounded(px(6.0))
                .border_1()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(11.0))
                .font_weight(FontWeight::MEDIUM)
                .when(enabled, |el| el.cursor_pointer())
                .when(muted && enabled, |el| {
                    el.bg(theme::with_alpha(theme::DANGER_RED, 0.2))
                        .border_color(theme::with_alpha(theme::DANGER_RED, 0.7))
                        .text_color(theme::color(theme::DANGER_RED))
                        .child("Muted")
                })
                .when(!muted || !enabled, |el| {
                    el.bg(theme::color(p.bg_control))
                        .border_color(theme::color(p.border_control))
                        .text_color(theme::color(control_ink.label))
                        .when(enabled, |el| el.hover(move |s| s.bg(theme::color(p.bg_sidebar))))
                        .child(if enabled { "Mute" } else { "Off" })
                })
                .when(enabled, |el| {
                    el.on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(player_state) = this.player.as_mut() {
                            let currently_muted = if track_index == 0 {
                                player_state.cached_player_state.track1_muted
                            } else {
                                player_state.cached_player_state.track2_muted
                            };
                            let next = !currently_muted;
                            if let Some(player) = player_state.player.as_ref() {
                                player.set_track_muted(track_index, next);
                                player_state.cached_player_state = player.snapshot();
                            } else if track_index == 0 {
                                player_state.cached_player_state.track1_muted = next;
                            } else {
                                player_state.cached_player_state.track2_muted = next;
                            }
                        }
                        cx.notify();
                    }))
                }),
        )
        .child(
            div()
                .w(px(172.0))
                .flex_none()
                .text_size(px(12.0))
                .text_color(theme::color(card_ink.label))
                .child(label),
        )
        .child(
            div()
                .id(("mixer-slider", track_index as u64))
                .relative()
                .flex_1()
                .h(px(24.0))
                .flex()
                .items_center()
                .when(enabled, |el| el.cursor_pointer())
                .when(enabled, |el| {
                    el.on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            let r = ratio_from_bounds(event.position.x, bounds_for_click.get());
                            let vol = clamp_volume((r as f32) * MAX_VOLUME);
                            if let Some(player_state) = this.player.as_mut() {
                                player_state.active_drag = Some(drag_kind);
                                if let Some(player) = player_state.player.as_ref() {
                                    player.set_track_volume(track_index, vol);
                                    player_state.cached_player_state = player.snapshot();
                                } else if track_index == 0 {
                                    player_state.cached_player_state.track1_volume = vol;
                                } else {
                                    player_state.cached_player_state.track2_volume = vol;
                                }
                            }
                            cx.notify();
                        }),
                    )
                })
                .child(
                    canvas(
                        move |bounds, _window, _cx| {
                            bounds_for_canvas.set(bounds);
                        },
                        |_bounds, _, _window, _cx| {},
                    )
                    .absolute()
                    .size_full(),
                )
                .child(
                    div()
                        .relative()
                        .w_full()
                        .h(px(6.0))
                        .rounded_full()
                        .bg(theme::color(p.bg_sidebar))
                        .border_1()
                        .border_color(theme::color(p.border_div))
                        .child(
                            div()
                                .h_full()
                                .rounded_full()
                                .w(relative(ratio))
                                .bg(if muted || !enabled {
                                    theme::with_alpha(p.accent, 0.35)
                                } else {
                                    theme::color(p.accent)
                                }),
                        )
                        // Unity gain (100%) tick
                        .child(
                            div()
                                .absolute()
                                .top(px(-2.0))
                                .bottom(px(-2.0))
                                .left(relative(1.0 / MAX_VOLUME))
                                .w(px(1.0))
                                .bg(theme::with_alpha(sidebar_ink.muted, 0.65)),
                        ),
                )
                // Slider thumb
                .child(
                    div()
                        .absolute()
                        .left(relative(ratio))
                        .ml(px(-7.0))
                        .size(px(14.0))
                        .rounded_full()
                        .bg(if muted || !enabled {
                            theme::color(p.bg_control)
                        } else {
                            theme::color(p.accent)
                        })
                        .border_2()
                        .border_color(if muted || !enabled {
                            theme::color(p.border_control)
                        } else {
                            theme::color(card_accent_text)
                        }),
                ),
        )
        .child(
            div()
                .w(px(44.0))
                .flex_none()
                .text_right()
                .font_family(theme::FONT_MONO)
                .text_size(px(11.0))
                .text_color(if muted || !enabled {
                    theme::color(card_ink.muted)
                } else {
                    theme::color(card_accent_text)
                })
                .child(if enabled {
                    format!("{pct}%")
                } else {
                    "--".to_string()
                }),
        )
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_inspector(
    clip: &Clip,
    title: &str,
    game_name: &str,
    description: &str,
    focused_field: Option<EditorField>,
    field_selected_all: bool,
    metadata_dirty: bool,
    metadata_saved_notice: bool,
    export_busy: bool,
    export_status: Option<&StatusBanner>,
    delete_confirm_open: bool,
    duration: f64,
    trim_start: f64,
    trim_end: f64,
    p: theme::ThemePalette,
    cx: &mut Context<TrophyApp>,
) -> AnyElement {
    let sidebar_ink = p.sidebar_ink();
    let card_ink = p.card_ink();
    let control_ink = p.control_ink();
    let card_accent_text = p.accent_text_on(p.bg_card);
    let clip_id = clip.id;
    let is_saved = clip.is_saved;
    let size_delta = format_size_delta(clip.size_bytes, clip.original_size_bytes);
    let can_trim = duration > 0.0 && (trim_end - trim_start) >= MIN_TRIM_SPAN_SECS.min(duration);

    let compression_badge = match clip.compression_status {
        CompressionStatus::Done => ("Compressed", theme::SUCCESS_GREEN),
        CompressionStatus::Queued => ("Queued", card_accent_text),
        CompressionStatus::Compressing => ("Compressing", card_accent_text),
        CompressionStatus::Failed => ("Failed", theme::DANGER_RED),
        CompressionStatus::None => ("Original", card_ink.secondary),
    };

    div()
        .flex()
        .flex_col()
        .gap_3p5()
        // ★ Saved Clip banner (hidden completely when unsaved)
        .when(is_saved, |el| {
            el.child(
                div()
                    .h(px(35.0))
                    .px_3p5()
                    .rounded(px(8.0))
                    .bg(theme::with_alpha(theme::SAVED_GOLD, 0.14))
                    .border_1()
                    .border_color(theme::with_alpha(theme::SAVED_GOLD, 0.65))
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(theme::color(sidebar_ink.saved_text))
                            .child("★ Saved Clip"),
                    ),
            )
        })
        // Metadata editor card (TITLE / GAME TAG / DESCRIPTION)
        .child(
            div()
                .p_3p5()
                .rounded(px(8.0))
                .bg(theme::color(p.bg_card))
                .border_1()
                .border_color(theme::color(p.border_div))
                .flex()
                .flex_col()
                .gap_3()
                .child(render_text_field(
                    "field-title",
                    "TITLE",
                    title,
                    "Clip title...",
                    focused_field == Some(EditorField::Title),
                    focused_field == Some(EditorField::Title) && field_selected_all,
                    false,
                    EditorField::Title,
                    p,
                    cx,
                ))
                .child(render_text_field(
                    "field-game",
                    "GAME TAG",
                    game_name,
                    "Game name...",
                    focused_field == Some(EditorField::GameName),
                    focused_field == Some(EditorField::GameName) && field_selected_all,
                    false,
                    EditorField::GameName,
                    p,
                    cx,
                ))
                .child(render_text_field(
                    "field-desc",
                    "DESCRIPTION",
                    description,
                    "Add notes about this moment...",
                    focused_field == Some(EditorField::Description),
                    focused_field == Some(EditorField::Description) && field_selected_all,
                    true,
                    EditorField::Description,
                    p,
                    cx,
                ))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(if metadata_dirty {
                                    theme::color(card_accent_text)
                                } else if metadata_saved_notice {
                                    theme::color(theme::SUCCESS_GREEN)
                                } else {
                                    theme::color(card_ink.muted)
                                })
                                .child(if metadata_dirty {
                                    "Unsaved edits"
                                } else if metadata_saved_notice {
                                    "✓ Saved to library"
                                } else {
                                    "Click a field to edit"
                                }),
                        )
                        .child(
                            div()
                                .id("inspector-save-metadata")
                                .h(px(28.0))
                                .px_3()
                                .rounded(px(6.0))
                                .flex()
                                .items_center()
                                .text_size(px(11.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .when(metadata_dirty, |el| {
                                    el.cursor_pointer()
                                        .bg(theme::color(p.accent))
                                        .text_color(theme::color(p.on_accent))
                                        .hover(|s| s.opacity(0.9))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.save_player_metadata(cx);
                                            cx.notify();
                                        }))
                                })
                                .when(!metadata_dirty, |el| {
                                    el.bg(theme::color(p.bg_control))
                                        .border_1()
                                        .border_color(theme::color(p.border_control))
                                        .text_color(theme::color(control_ink.muted))
                                })
                                .child("Save Details"),
                        ),
                ),
        )
        // CLIP DETAILS card
        .child(
            div()
                .p_3p5()
                .rounded(px(8.0))
                .bg(theme::color(p.bg_card))
                .border_1()
                .border_color(theme::color(p.border_div))
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .pb_1()
                        .text_size(px(10.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::color(card_ink.muted))
                        .child("CLIP DETAILS"),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(theme::color(card_ink.secondary))
                                .child("File Size"),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1p5()
                                .child(
                                    div()
                                        .font_family(theme::FONT_MONO)
                                        .text_size(px(11.0))
                                        .text_color(theme::color(card_ink.primary))
                                        .child(format_bytes(clip.size_bytes)),
                                )
                                .when_some(size_delta, |el, delta| {
                                    el.child(
                                        div()
                                            .font_family(theme::FONT_MONO)
                                            .text_size(px(10.0))
                                            .text_color(theme::color(theme::SUCCESS_GREEN))
                                            .child(delta),
                                    )
                                }),
                        ),
                )
                .child(detail_row(
                    "Encoder",
                    format!(
                        "{} · {}×{}@{:.0}",
                        clip.codec.to_uppercase(),
                        clip.width,
                        clip.height,
                        clip.fps.max(0.0)
                    ),
                    card_ink,
                ))
                .child(detail_row(
                    "Audio Tracks",
                    if clip.audio_track_count >= 2 {
                        format!("{} tracks (Desktop + Mic)", clip.audio_track_count)
                    } else if clip.audio_track_count == 1 {
                        "1 track (Desktop)".to_string()
                    } else {
                        "No audio".to_string()
                    },
                    card_ink,
                ))
                .child(detail_row(
                    "Captured",
                    format_unix_timestamp(clip.created_at),
                    card_ink,
                ))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(theme::color(card_ink.secondary))
                                .child("Compression"),
                        )
                        .child(
                            div()
                                .px_1p5()
                                .py_0p5()
                                .rounded(px(4.0))
                                .bg(theme::with_alpha(compression_badge.1, 0.14))
                                .border_1()
                                .border_color(theme::with_alpha(compression_badge.1, 0.45))
                                .font_family(theme::FONT_MONO)
                                .text_size(px(10.0))
                                .text_color(theme::color(compression_badge.1))
                                .child(compression_badge.0),
                        ),
                )
                .when_some(
                    clip.compression_error
                        .as_deref()
                        .filter(|_| clip.compression_status == CompressionStatus::Failed),
                    |el, err| {
                        let err_bg = theme::blend_over(theme::DANGER_RED, p.bg_card, 0.12);
                        let err_text = theme::status_text_on(theme::DANGER_RED, err_bg);
                        el.child(
                            div()
                                .p_2()
                                .rounded(px(4.0))
                                .bg(theme::with_alpha(theme::DANGER_RED, 0.12))
                                .text_size(px(10.0))
                                .text_color(theme::color(err_text))
                                .child(err.to_string()),
                        )
                    },
                ),
        )
        // Actions card
        .child(
            div()
                .p_3p5()
                .rounded(px(8.0))
                .bg(theme::color(p.bg_card))
                .border_1()
                .border_color(theme::color(p.border_div))
                .flex()
                .flex_col()
                .gap_2()
                .when_some(export_status, |el, banner| {
                    let (bg_accent, _text_accent, label) = status_banner_style(banner.kind);
                    let banner_bg = theme::blend_over(bg_accent, p.bg_card, 0.14);
                    let banner_text = if banner.kind == BannerKind::Error {
                        theme::status_text_on(theme::DANGER_RED, banner_bg)
                    } else {
                        theme::status_text_on(card_accent_text, banner_bg)
                    };
                    el.child(
                        div()
                            .p_2p5()
                            .rounded(px(6.0))
                            .bg(theme::with_alpha(bg_accent, 0.14))
                            .border_1()
                            .border_color(theme::with_alpha(bg_accent, 0.45))
                            .flex()
                            .items_start()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(theme::color(banner_text))
                                    .child(format!("{label}: {}", banner.message)),
                            )
                            .child(
                                div()
                                    .id("player-dismiss-export-status")
                                    .cursor_pointer()
                                    .text_size(px(11.0))
                                    .text_color(theme::color(card_ink.muted))
                                    .hover(move |s| s.text_color(theme::color(card_ink.primary)))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(p) = this.player.as_mut() {
                                            p.export_status = None;
                                        }
                                        cx.notify();
                                    }))
                                    .child("×"),
                            ),
                    )
                })
                // Primary row: Export to Discord + Save/Unsave Clip
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_3()
                        .child(
                            div()
                                .id("action-export-discord")
                                .flex_1()
                                .min_w_0()
                                .h(px(36.0))
                                .px_3()
                                .rounded(px(6.0))
                                .bg(if export_busy {
                                    theme::with_alpha(theme::DISCORD_BLURPLE, 0.55)
                                } else {
                                    theme::color(theme::DISCORD_BLURPLE)
                                })
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_center()
                                .gap_1p5()
                                .text_size(px(12.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(gpui::white())
                                .when(!export_busy, |el| {
                                    el.cursor_pointer()
                                        .hover(|s| s.opacity(0.92))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            start_discord_export(this, cx);
                                        }))
                                })
                                .child(if export_busy {
                                    "Exporting..."
                                } else {
                                    "Export to Discord"
                                })
                                .child(
                                    svg()
                                        .data(DISCORD_ICON_SVG)
                                        .size(px(15.0))
                                        .flex_none()
                                        .text_color(gpui::white()),
                                ),
                        )
                        .child(
                            div()
                                .id("action-save-clip")
                                .cursor_pointer()
                                .flex_1()
                                .min_w_0()
                                .h(px(36.0))
                                .px_3()
                                .rounded(px(6.0))
                                .border_1()
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(12.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .when(is_saved, |el| {
                                    el.bg(theme::with_alpha(theme::SAVED_GOLD, 0.14))
                                        .border_color(theme::with_alpha(theme::SAVED_GOLD, 0.65))
                                        .text_color(theme::color(card_ink.saved_text))
                                        .hover(|s| s.bg(theme::with_alpha(theme::SAVED_GOLD, 0.22)))
                                })
                                .when(!is_saved, |el| {
                                    el.bg(theme::color(p.bg_control))
                                        .border_color(theme::color(p.border_control))
                                        .text_color(theme::color(control_ink.primary))
                                        .hover(move |s| {
                                            s.bg(theme::with_alpha(theme::SAVED_GOLD, 0.14))
                                                .border_color(theme::with_alpha(
                                                    theme::SAVED_GOLD,
                                                    0.65,
                                                ))
                                                .text_color(theme::color(card_ink.saved_text))
                                        })
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.toggle_saved(clip_id, cx);
                                }))
                                .child(save_clip_action_label(is_saved)),
                        ),
                )
                // Apply Trim
                .child(
                    div()
                        .id("action-apply-trim")
                        .h(px(32.0))
                        .px_3()
                        .rounded(px(6.0))
                        .bg(theme::color(p.bg_control))
                        .border_1()
                        .border_color(theme::color(p.border_control))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if can_trim {
                            theme::color(control_ink.label)
                        } else {
                            theme::color(control_ink.muted)
                        })
                        .when(can_trim, |el| {
                            el.cursor_pointer()
                                .hover(move |s| s.bg(theme::color(p.bg_sidebar)))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let (start, end) = match this.player.as_mut() {
                                        Some(p) => {
                                            p.pending_action = Some(PendingAction::Trim);
                                            p.export_status = Some(StatusBanner::notice(format!(
                                                "Trim queued ({} – {}).",
                                                format_timecode(p.trim_start),
                                                format_timecode(p.trim_end)
                                            )));
                                            (p.trim_start, p.trim_end)
                                        }
                                        None => return,
                                    };
                                    this.send_daemon_request(
                                        DaemonRequest::ApplyTrim {
                                            clip_id,
                                            start_secs: start,
                                            end_secs: end,
                                        },
                                        cx,
                                    );
                                    cx.notify();
                                }))
                        })
                        .child("Apply Trim"),
                )
                // Copy Video File
                .child(
                    div()
                        .id("action-copy-video")
                        .cursor_pointer()
                        .h(px(32.0))
                        .px_3()
                        .rounded(px(6.0))
                        .bg(theme::color(p.bg_control))
                        .border_1()
                        .border_color(theme::color(p.border_control))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme::color(control_ink.label))
                        .hover(move |s| s.bg(theme::color(p.bg_sidebar)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let Some(path) = this
                                .player
                                .as_ref()
                                .map(|p| PathBuf::from(&p.clip.file_path))
                            else {
                                return;
                            };
                            let bg = cx.background_executor().clone();
                            cx.spawn(async move |entity, cx| {
                                let res = bg
                                    .spawn(async move { media::copy_file_uri_to_clipboard(&path) })
                                    .await;
                                let _ = entity.update(cx, |app, cx| {
                                    if let Some(p) = app.player.as_mut() {
                                        if p.clip_id != clip_id {
                                            return;
                                        }
                                        p.export_status = Some(match res {
                                            Ok(()) => StatusBanner::notice(
                                                "Copied video file URI to clipboard.",
                                            ),
                                            Err(err) => StatusBanner::error(format!(
                                                "Failed to copy file URI: {err:#}"
                                            )),
                                        });
                                    }
                                    cx.notify();
                                });
                            })
                            .detach();
                        }))
                        .child("Copy Video File"),
                )
                // Re-compress Clip
                .child(
                    div()
                        .id("action-recompress")
                        .cursor_pointer()
                        .h(px(32.0))
                        .px_3()
                        .rounded(px(6.0))
                        .bg(theme::color(p.bg_control))
                        .border_1()
                        .border_color(theme::color(p.border_control))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme::color(control_ink.label))
                        .hover(move |s| s.bg(theme::color(p.bg_sidebar)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(p) = this.player.as_mut() {
                                p.pending_action = Some(PendingAction::Recompress);
                                p.export_status = Some(StatusBanner::notice(
                                    "Re-compression queued in daemon.",
                                ));
                            }
                            this.send_daemon_request(DaemonRequest::RecompressClip { clip_id }, cx);
                            cx.notify();
                        }))
                        .child("Re-compress Clip"),
                )
                // Delete Clip (with inline confirm)
                .when(!delete_confirm_open, |el| {
                    el.child(
                        div()
                            .id("action-delete-clip")
                            .cursor_pointer()
                            .h(px(32.0))
                            .px_3()
                            .rounded(px(6.0))
                            .bg(theme::with_alpha(theme::DANGER_RED, 0.1))
                            .border_1()
                            .border_color(theme::with_alpha(theme::DANGER_RED, 0.45))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme::color(theme::DANGER_RED))
                            .hover(|s| s.bg(theme::with_alpha(theme::DANGER_RED, 0.2)))
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(p) = this.player.as_mut() {
                                    p.delete_confirm_open = true;
                                }
                                cx.notify();
                            }))
                            .child("Delete Clip"),
                    )
                })
                .when(delete_confirm_open, |el| {
                    el.child(
                        div()
                            .p_2p5()
                            .rounded(px(6.0))
                            .bg(theme::with_alpha(theme::DANGER_RED, 0.14))
                            .border_1()
                            .border_color(theme::with_alpha(theme::DANGER_RED, 0.6))
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(theme::color(card_ink.primary))
                                    .child("Delete this clip permanently from disk and library?"),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .id("action-delete-cancel")
                                            .cursor_pointer()
                                            .flex_1()
                                            .h(px(28.0))
                                            .rounded(px(5.0))
                                            .bg(theme::color(p.bg_control))
                                            .border_1()
                                            .border_color(theme::color(p.border_control))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_size(px(11.0))
                                            .text_color(theme::color(control_ink.label))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                if let Some(p) = this.player.as_mut() {
                                                    p.delete_confirm_open = false;
                                                }
                                                cx.notify();
                                            }))
                                            .child("Cancel"),
                                    )
                                    .child(
                                        div()
                                            .id("action-delete-confirm")
                                            .cursor_pointer()
                                            .flex_1()
                                            .h(px(28.0))
                                            .rounded(px(5.0))
                                            .bg(theme::color(theme::DANGER_RED))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_size(px(11.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(gpui::white())
                                            .hover(|s| s.opacity(0.9))
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                if let Some(p) = this.player.as_mut() {
                                                    p.metadata_dirty = false;
                                                }
                                                this.navigate(Route::Library, window, cx);
                                                this.send_daemon_request(
                                                    DaemonRequest::DeleteClip { clip_id },
                                                    cx,
                                                );
                                            }))
                                            .child("Confirm Delete"),
                                    ),
                            ),
                    )
                }),
        )
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_text_field(
    id: &'static str,
    label: &'static str,
    value: &str,
    placeholder: &'static str,
    focused: bool,
    selected_all: bool,
    multiline: bool,
    field: EditorField,
    p: theme::ThemePalette,
    cx: &mut Context<TrophyApp>,
) -> AnyElement {
    let card_ink = p.card_ink();
    let sidebar_ink = p.sidebar_ink();
    let sidebar_accent_text = p.accent_text_on(p.bg_sidebar);
    let show_selection = focused && selected_all && !value.is_empty();
    div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .text_size(px(10.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::color(card_ink.muted))
                .child(label),
        )
        .child(
            div()
                .id(id)
                .cursor_text()
                .w_full()
                .min_w_0()
                .overflow_hidden()
                .when(multiline, |el| el.min_h(px(68.0)).items_start().py_2())
                .when(!multiline, |el| el.h(px(32.0)).items_center())
                .px_2p5()
                .rounded(px(6.0))
                .bg(theme::color(p.bg_sidebar))
                .border_1()
                .border_color(if focused {
                    theme::color(sidebar_accent_text)
                } else {
                    theme::color(p.border_control)
                })
                .flex()
                .text_size(px(12.0))
                .text_color(if value.is_empty() {
                    theme::color(sidebar_ink.muted)
                } else {
                    theme::color(sidebar_ink.primary)
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        if let Some(p) = this.player.as_mut() {
                            p.focused_field = Some(field);
                            p.field_selected_all = false;
                        }
                        this.search_focus.focus(window, cx);
                        cx.notify();
                    }),
                )
                .when(show_selection, |el| {
                    el.child(
                        div()
                            .max_w_full()
                            .min_w_0()
                            .overflow_hidden()
                            .px_1()
                            .rounded(px(3.0))
                            .bg(theme::with_alpha(p.accent, 0.45))
                            .text_color(theme::color(sidebar_ink.primary))
                            .when(!multiline, |el| el.text_ellipsis())
                            .child(value.to_string()),
                    )
                })
                .when(!show_selection, |el| {
                    el.child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .when(!multiline, |el| el.text_ellipsis())
                            .child(if value.is_empty() {
                                if focused {
                                    "|".to_string()
                                } else {
                                    placeholder.to_string()
                                }
                            } else if focused {
                                format!("{value}|")
                            } else {
                                value.to_string()
                            }),
                    )
                }),
        )
        .into_any_element()
}

fn detail_row(label: &'static str, value: String, card_ink: theme::SurfaceInk) -> AnyElement {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            div()
                .text_size(px(12.0))
                .text_color(theme::color(card_ink.secondary))
                .child(label),
        )
        .child(
            div()
                .font_family(theme::FONT_MONO)
                .text_size(px(11.0))
                .text_color(theme::color(card_ink.primary))
                .child(value),
        )
        .into_any_element()
}

fn start_discord_export(app: &mut TrophyApp, cx: &mut Context<TrophyApp>) {
    let Some((clip_id, clip, params)) = app.player.as_ref().map(|p| {
        let clip_dur = p.clip.duration_secs;
        let dur = p.effective_duration(clip_dur);
        let end = if p.trim_end > p.trim_start {
            p.trim_end
        } else {
            dur
        };
        let params = DiscordExportParams {
            start_secs: p.trim_start.max(0.0),
            end_secs: end,
            track1_volume: p.cached_player_state.track1_volume,
            track1_muted: p.cached_player_state.track1_muted,
            track2_volume: p.cached_player_state.track2_volume,
            track2_muted: p.cached_player_state.track2_muted,
            audio_track_count: p.cached_player_state.audio_track_count,
            max_size_mb: app.settings.discord_limit_mb,
            encoder: app.settings.discord_export_encoder,
        };
        (p.clip_id, p.clip.clone(), params)
    }) else {
        return;
    };

    let input_path = PathBuf::from(&clip.file_path);
    let output_path = discord_export_output_path(&clip);
    let limit_mb = params.max_size_mb;

    if let Some(p) = app.player.as_mut() {
        if p.export_busy {
            return;
        }
        p.export_busy = true;
        p.export_status = Some(StatusBanner::notice(format!(
            "Encoding Discord MP4 (< {limit_mb} MB)..."
        )));
    }
    cx.notify();

    let bg = cx.background_executor().clone();
    cx.spawn(async move |entity, cx| {
        let result = bg
            .spawn(async move {
                if let Some(parent) = output_path.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                let size_bytes = media::export_discord(&input_path, &output_path, &params)?;
                media::copy_file_uri_to_clipboard(&output_path)?;
                Ok::<u64, anyhow::Error>(size_bytes)
            })
            .await;

        let _ = entity.update(cx, |app, cx| {
            if let Some(p) = app.player.as_mut() {
                if p.clip_id == clip_id {
                    p.export_busy = false;
                    p.export_status = Some(match result {
                        Ok(bytes) => StatusBanner::notice(format!(
                            "Exported {} MP4 and copied to clipboard.",
                            format_bytes(bytes)
                        )),
                        Err(err) => {
                            StatusBanner::error(format!("Discord export failed: {err:#}"))
                        }
                    });
                }
            }
            cx.notify();
        });
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trim_handle_clamp_prevents_inversion() {
        // Dragging start past end clamps at end - 0.5s.
        assert_eq!(
            clamp_trim_handle(TrimHandle::Start, 18.0, 2.0, 12.0, 30.0),
            (11.5, 12.0)
        );
        // Dragging start below 0 clamps at 0.0.
        assert_eq!(
            clamp_trim_handle(TrimHandle::Start, -5.0, 2.0, 12.0, 30.0),
            (0.0, 12.0)
        );
        // Dragging end before start clamps at start + 0.5s.
        assert_eq!(
            clamp_trim_handle(TrimHandle::End, 1.0, 10.0, 20.0, 30.0),
            (10.0, 10.5)
        );
        // Dragging end past duration clamps at duration.
        assert_eq!(
            clamp_trim_handle(TrimHandle::End, 45.0, 10.0, 20.0, 30.0),
            (10.0, 30.0)
        );
        // Clips shorter than MIN_TRIM_SPAN_SECS span the full duration.
        assert_eq!(
            clamp_trim_handle(TrimHandle::Start, 0.2, 0.0, 0.3, 0.3),
            (0.0, 0.3)
        );
        // Zero / invalid duration yields (0.0, 0.0).
        assert_eq!(
            clamp_trim_handle(TrimHandle::End, 5.0, 0.0, 0.0, 0.0),
            (0.0, 0.0)
        );
    }

    #[test]
    fn bgra_frame_conversion_preserves_dimensions() {
        let pixels = vec![
            10, 20, 30, 255, 40, 50, 60, 255, // row 0
            70, 80, 90, 255, 100, 110, 120, 255, // row 1
        ];
        let frame = VideoFrame {
            width: 2,
            height: 2,
            bgra: pixels.clone(),
        };

        let render_image =
            bgra_frame_to_render_image(frame).expect("valid 2x2 BGRA frame should convert");
        assert_eq!(render_image.frame_count(), 1);
        let size = render_image.size(0);
        assert_eq!(size.width.0, 2);
        assert_eq!(size.height.0, 2);
        assert_eq!(render_image.as_bytes(0), Some(pixels.as_slice()));

        // Rejects empty dimensions and mismatched buffer lengths.
        assert!(bgra_frame_to_render_image(VideoFrame {
            width: 0,
            height: 2,
            bgra: vec![],
        })
        .is_none());
        assert!(bgra_frame_to_render_image(VideoFrame {
            width: 2,
            height: 2,
            bgra: vec![0; 12],
        })
        .is_none());
    }

    fn sample_clip() -> Clip {
        Clip {
            id: 1,
            file_path: "/clips/test.mkv".to_string(),
            thumbnail_path: None,
            title: "Ace".to_string(),
            game_name: "CS2".to_string(),
            window_title: None,
            description: String::new(),
            created_at: 1_700_000_000,
            duration_secs: 30.0,
            width: 1920,
            height: 1080,
            fps: 60.0,
            codec: "hevc".to_string(),
            audio_track_count: 2,
            size_bytes: 50_000_000,
            original_size_bytes: None,
            is_saved: false,
            compression_status: CompressionStatus::None,
            compression_error: None,
            trim_start_secs: None,
            trim_end_secs: None,
        }
    }

    #[test]
    fn clip_updated_fingerprint_and_pending_recompress_resolution() {
        let base = sample_clip();
        let fp = ClipMediaFingerprint::from_clip(&base);

        // Status/metadata-only updates must NOT trigger media reload.
        let mut queued = base.clone();
        queued.compression_status = CompressionStatus::Queued;
        queued.title = "Renamed".to_string();
        assert!(!fp.differs_from(&queued));

        // Each media-relevant field change triggers reload.
        let mut path_changed = base.clone();
        path_changed.file_path = "/clips/other.mkv".to_string();
        assert!(fp.differs_from(&path_changed));

        let mut size_changed = base.clone();
        size_changed.size_bytes = 22_000_000;
        assert!(fp.differs_from(&size_changed));

        let mut dur_changed = base.clone();
        dur_changed.duration_secs = 14.5;
        assert!(fp.differs_from(&dur_changed));

        let mut codec_changed = base.clone();
        codec_changed.codec = "h264".to_string();
        assert!(fp.differs_from(&codec_changed));

        let mut tracks_changed = base.clone();
        tracks_changed.audio_track_count = 1;
        assert!(fp.differs_from(&tracks_changed));

        // PendingAction::Recompress stays active across Queued/Compressing.
        assert_eq!(
            resolve_pending_action_on_update(
                Some(PendingAction::Recompress),
                false,
                CompressionStatus::Queued,
                None
            ),
            (Some(PendingAction::Recompress), None)
        );
        assert_eq!(
            resolve_pending_action_on_update(
                Some(PendingAction::Recompress),
                false,
                CompressionStatus::Compressing,
                None
            ),
            (Some(PendingAction::Recompress), None)
        );

        // Terminal states clear PendingAction::Recompress with appropriate banner.
        assert_eq!(
            resolve_pending_action_on_update(
                Some(PendingAction::Recompress),
                true,
                CompressionStatus::Done,
                None
            ),
            (None, Some(StatusBanner::notice("Re-compression complete.")))
        );
        assert_eq!(
            resolve_pending_action_on_update(
                Some(PendingAction::Recompress),
                false,
                CompressionStatus::Failed,
                Some("nvenc error")
            ),
            (None, Some(StatusBanner::error("nvenc error")))
        );
        assert_eq!(
            resolve_pending_action_on_update(
                Some(PendingAction::Recompress),
                false,
                CompressionStatus::None,
                None
            ),
            (None, Some(StatusBanner::notice("Re-compression cancelled.")))
        );

        // PendingAction::Trim waits until media actually changes.
        assert_eq!(
            resolve_pending_action_on_update(
                Some(PendingAction::Trim),
                false,
                CompressionStatus::None,
                None
            ),
            (Some(PendingAction::Trim), None)
        );
        assert_eq!(
            resolve_pending_action_on_update(
                Some(PendingAction::Trim),
                true,
                CompressionStatus::None,
                None
            ),
            (
                None,
                Some(StatusBanner::notice("Trim applied and clip reloaded."))
            )
        );
    }

    #[test]
    fn text_field_select_all_replace_and_delete() {
        // Select-all on empty text stays false.
        let mut text = String::new();
        let mut selected = false;
        apply_text_select_all(&text, &mut selected);
        assert!(!selected);

        // Select-all + backspace clears the whole string in one action.
        text = "My Clip Title".to_string();
        apply_text_select_all(&text, &mut selected);
        assert!(selected);
        assert!(apply_text_backspace(&mut text, &mut selected));
        assert!(text.is_empty());
        assert!(!selected);

        // Unselected backspace pops a single char.
        text = "abc".to_string();
        assert!(apply_text_backspace(&mut text, &mut selected));
        assert_eq!(text, "ab");
        assert!(!selected);

        // Select-all + delete clears the whole string; unselected delete is a no-op.
        assert!(!apply_text_delete(&mut text, &mut selected));
        assert_eq!(text, "ab");
        apply_text_select_all(&text, &mut selected);
        assert!(apply_text_delete(&mut text, &mut selected));
        assert!(text.is_empty());
        assert!(!selected);

        // Select-all + insert replaces the whole text.
        text = "Old Title".to_string();
        apply_text_select_all(&text, &mut selected);
        assert!(apply_text_insert(&mut text, &mut selected, "New"));
        assert_eq!(text, "New");
        assert!(!selected);

        // Unselected insert appends.
        assert!(apply_text_insert(&mut text, &mut selected, " Title"));
        assert_eq!(text, "New Title");
    }

    #[test]
    fn adjacent_clip_ids_follows_library_order_and_fallbacks() {
        let mut c1 = sample_clip();
        c1.id = 1;
        c1.created_at = 100;
        c1.is_saved = false;

        let mut c2 = sample_clip();
        c2.id = 2;
        c2.created_at = 200;
        c2.is_saved = true;

        let mut c3 = sample_clip();
        c3.id = 3;
        c3.created_at = 300;
        c3.is_saved = true;

        let clips = vec![c1, c2, c3];
        let default_filter = crate::app::LibraryFilter::default();

        // Newest-first order is [3, 2, 1]: left = newer/after, right = older/previous.
        assert_eq!(adjacent_clip_ids(&clips, &default_filter, 3), (None, Some(2)));
        assert_eq!(adjacent_clip_ids(&clips, &default_filter, 2), (Some(3), Some(1)));
        assert_eq!(adjacent_clip_ids(&clips, &default_filter, 1), (Some(2), None));

        // Saved-only filter yields [3, 2].
        let saved_filter = crate::app::LibraryFilter {
            saved_only: true,
            ..Default::default()
        };
        assert_eq!(adjacent_clip_ids(&clips, &saved_filter, 2), (Some(3), None));

        // If the open clip is not in the active filter, fall back to full list order.
        assert_eq!(adjacent_clip_ids(&clips, &saved_filter, 1), (Some(2), None));

        // Missing clip yields (None, None).
        assert_eq!(adjacent_clip_ids(&clips, &default_filter, 999), (None, None));
    }

    #[test]
    fn player_escape_priority_unfocus_fullscreen_delete_then_exit() {
        assert_eq!(
            resolve_player_escape(Some(EditorField::Title), true, true),
            PlayerEscapeAction::UnfocusField
        );
        assert_eq!(
            resolve_player_escape(Some(EditorField::GameName), false, false),
            PlayerEscapeAction::UnfocusField
        );
        assert_eq!(
            resolve_player_escape(None, true, true),
            PlayerEscapeAction::ExitFullscreen
        );
        assert_eq!(
            resolve_player_escape(None, false, true),
            PlayerEscapeAction::CancelDeleteConfirm
        );
        assert_eq!(
            resolve_player_escape(None, false, false),
            PlayerEscapeAction::ExitToLibrary
        );
    }

    #[test]
    fn save_clip_button_label_and_discord_svg_are_valid() {
        assert_eq!(save_clip_action_label(false), "Save Clip");
        assert_eq!(save_clip_action_label(true), "Unsave Clip");

        let svg_str = std::str::from_utf8(DISCORD_ICON_SVG).expect("valid UTF-8 SVG");
        assert!(svg_str.starts_with("<svg"));
        assert!(svg_str.contains(r#"viewBox="0 0 24 24""#));
        assert!(svg_str.contains("<path"));
        assert!(svg_str.ends_with("</svg>"));
    }
}
