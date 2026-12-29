use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui::{
    div, prelude::*, Context, Entity, FocusHandle, KeyDownEvent, MouseButton, MouseMoveEvent,
    MouseUpEvent, Render, RenderImage, UniformListScrollHandle, Window,
};
use trophy_core::db::Database;
use trophy_core::ipc::{DaemonEvent, DaemonRequest, DaemonResponse, DaemonStatus};
use trophy_core::models::{
    AppSettings, Clip, ClipNavFilter, ClipQuery, ClipSortOrder, CompressionStatus, GameSummary,
    LibraryStats,
};

use crate::daemon_client::DaemonClient;
use crate::library_pages::LibraryPageCache;
use crate::theme;
use crate::thumbnail_cache::{LruThumbnailCache, DEFAULT_THUMBNAIL_CACHE_CAPACITY};
use crate::views::{appearance_section, library, player_view, settings_view, sidebar};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    Library,
    Player(i64),
    Settings,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum NavFilter {
    #[default]
    All,
    Saved,
    Compressing,
    Game(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortOrder {
    #[default]
    Newest,
    Oldest,
    Largest,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LibraryFilter {
    pub search: String,
    pub nav: NavFilter,
    pub game_filter: Option<String>,
    pub saved_only: bool,
    pub sort: SortOrder,
}

impl LibraryFilter {
    pub fn select_sidebar_nav(&mut self, nav: NavFilter) {
        self.nav = nav;
        self.game_filter = None;
        self.saved_only = false;
    }

    pub fn select_toolbar_game(&mut self, game: Option<String>) {
        self.game_filter = game;
        if matches!(self.nav, NavFilter::Game(_)) {
            self.nav = NavFilter::All;
        }
    }

    pub fn active_game(&self) -> Option<&str> {
        self.game_filter.as_deref().or(match &self.nav {
            NavFilter::Game(game) => Some(game.as_str()),
            NavFilter::All | NavFilter::Saved | NavFilter::Compressing => None,
        })
    }

    pub fn to_clip_query(&self) -> ClipQuery {
        let nav = match &self.nav {
            NavFilter::All => ClipNavFilter::All,
            NavFilter::Saved => ClipNavFilter::Saved,
            NavFilter::Compressing => ClipNavFilter::Compressing,
            NavFilter::Game(g) => ClipNavFilter::Game(g.clone()),
        };
        let sort = match self.sort {
            SortOrder::Newest => ClipSortOrder::Newest,
            SortOrder::Oldest => ClipSortOrder::Oldest,
            SortOrder::Largest => ClipSortOrder::Largest,
        };
        ClipQuery {
            search: self.search.clone(),
            nav,
            game_filter: self.game_filter.clone(),
            saved_only: self.saved_only,
            sort,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BannerKind {
    Notice,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusBanner {
    pub kind: BannerKind,
    pub message: String,
}

impl StatusBanner {
    pub fn notice(message: impl Into<String>) -> Self {
        Self {
            kind: BannerKind::Notice,
            message: message.into(),
        }
    }

    pub fn error(message: impl Into<String>) -> Self {
        Self {
            kind: BannerKind::Error,
            message: message.into(),
        }
    }
}

pub fn status_banner_style(kind: BannerKind) -> (u32, u32, &'static str) {
    let p = theme::active();
    match kind {
        BannerKind::Notice => (p.accent, p.accent_text, "Notice"),
        BannerKind::Error => (theme::DANGER_RED, theme::DANGER_RED, "Error"),
    }
}

pub fn take_open_clip_clear_needed(open_clip_active: &AtomicBool) -> bool {
    open_clip_active.swap(false, Ordering::AcqRel)
}

pub fn clear_open_clip_on_close(
    daemon: Option<&DaemonClient>,
    open_clip_active: &AtomicBool,
) -> bool {
    if !take_open_clip_clear_needed(open_clip_active) {
        return false;
    }
    if let Some(client) = daemon {
        let _ = client.send(DaemonRequest::SetOpenClip { clip_id: None });
    }
    true
}

pub fn filter_and_sort_clips<'a>(clips: &'a [Clip], filter: &LibraryFilter) -> Vec<&'a Clip> {
    let needle = filter.search.trim().to_lowercase();

    let mut result: Vec<&'a Clip> = clips
        .iter()
        .filter(|clip| {
            if !needle.is_empty() {
                let matches_title = clip.title.to_lowercase().contains(&needle);
                let matches_game = clip.game_name.to_lowercase().contains(&needle);
                let matches_desc = clip.description.to_lowercase().contains(&needle);
                if !(matches_title || matches_game || matches_desc) {
                    return false;
                }
            }

            match &filter.nav {
                NavFilter::All => {}
                NavFilter::Saved => {
                    if !clip.is_saved {
                        return false;
                    }
                }
                NavFilter::Compressing => {
                    if !matches!(
                        clip.compression_status,
                        CompressionStatus::Queued | CompressionStatus::Compressing
                    ) {
                        return false;
                    }
                }
                NavFilter::Game(game) => {
                    if !clip.game_name.eq_ignore_ascii_case(game) {
                        return false;
                    }
                }
            }

            if let Some(game) = filter.game_filter.as_deref() {
                if !clip.game_name.eq_ignore_ascii_case(game) {
                    return false;
                }
            }

            !filter.saved_only || clip.is_saved
        })
        .collect();

    match filter.sort {
        SortOrder::Newest => result.sort_by(|a, b| {
            b.created_at
                .cmp(&a.created_at)
                .then_with(|| b.id.cmp(&a.id))
        }),
        SortOrder::Oldest => result.sort_by(|a, b| {
            a.created_at
                .cmp(&b.created_at)
                .then_with(|| a.id.cmp(&b.id))
        }),
        SortOrder::Largest => result.sort_by(|a, b| {
            b.size_bytes
                .cmp(&a.size_bytes)
                .then_with(|| b.created_at.cmp(&a.created_at))
                .then_with(|| b.id.cmp(&a.id))
        }),
    }

    result
}

pub fn compute_unsaved_storage_bytes(clips: &[Clip]) -> u64 {
    clips
        .iter()
        .filter(|clip| !clip.is_saved)
        .map(|clip| clip.size_bytes)
        .fold(0_u64, u64::saturating_add)
}

pub fn format_duration(secs: f64) -> String {
    let clamped = if secs.is_finite() && secs > 0.0 {
        secs.round() as u64
    } else {
        0
    };
    let hours = clamped / 3600;
    let minutes = (clamped % 3600) / 60;
    let seconds = clamped % 60;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;

    let value = bytes as f64;
    if value >= GB {
        format!("{:.1} GB", value / GB)
    } else if value >= MB {
        format!("{:.1} MB", value / MB)
    } else if value >= KB {
        format!("{:.0} KB", value / KB)
    } else {
        format!("{bytes} B")
    }
}

pub fn format_relative_time(unix_secs: i64) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(unix_secs);
    let diff = (now - unix_secs).max(0);
    if diff < 60 {
        "Just now".to_string()
    } else if diff < 3600 {
        format!("{}m ago", diff / 60)
    } else if diff < 86_400 {
        format!("{}h ago", diff / 3600)
    } else if diff < 86_400 * 30 {
        format!("{}d ago", diff / 86_400)
    } else {
        format!("{}mo ago", diff / (86_400 * 30))
    }
}

pub fn format_keybind_parts(keybind: &str) -> Vec<String> {
    keybind
        .split('+')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(str::to_string)
        .collect()
}

pub fn default_daemon_status(settings: &AppSettings) -> DaemonStatus {
    DaemonStatus {
        replay_active: false,
        replay_length_secs: settings.replay_length_secs,
        encoder: settings.encoder,
        separate_audio_tracks: settings.separate_audio_tracks,
        audio_codec: settings.audio_codec.clone(),
        save_clip_keybind: settings.save_clip_keybind.clone(),
        toggle_replay_keybind: settings.toggle_replay_keybind.clone(),
        last_error: None,
        missing_deps: Vec::new(),
        compressing_count: 0,
    }
}

fn format_missing_deps_banner(missing: &[String]) -> Option<String> {
    if missing.is_empty() {
        return None;
    }
    Some(format!(
        "Missing: {}. Install with: sudo pacman -S gpu-screen-recorder gst-plugins-base gst-plugins-good",
        missing.join(", ")
    ))
}

pub fn apply_text_select_all(text: &str, selected_all: &mut bool) {
    *selected_all = !text.is_empty();
}

pub fn apply_text_backspace(text: &mut String, selected_all: &mut bool) -> bool {
    if *selected_all {
        *selected_all = false;
        let had_text = !text.is_empty();
        text.clear();
        had_text
    } else {
        text.pop().is_some()
    }
}

pub fn apply_text_delete(text: &mut String, selected_all: &mut bool) -> bool {
    if *selected_all {
        *selected_all = false;
        let had_text = !text.is_empty();
        text.clear();
        had_text
    } else {
        false
    }
}

pub fn apply_text_insert(text: &mut String, selected_all: &mut bool, incoming: &str) -> bool {
    let cleared = if *selected_all {
        *selected_all = false;
        let had_text = !text.is_empty();
        text.clear();
        had_text
    } else {
        false
    };
    if !incoming.is_empty() {
        text.push_str(incoming);
        true
    } else {
        cleared
    }
}

pub fn prune_selected_ids(selected: &mut HashSet<i64>, visible_clips: &[&Clip]) -> bool {
    let before = selected.len();
    selected.retain(|id| visible_clips.iter().any(|clip| clip.id == *id));
    selected.len() != before
}

pub fn bulk_save_target_state(clips: &[Clip], selected_ids: &HashSet<i64>) -> bool {
    if selected_ids.is_empty() {
        return true;
    }
    clips
        .iter()
        .filter(|clip| selected_ids.contains(&clip.id))
        .any(|clip| !clip.is_saved)
}

pub fn apply_bulk_saved_to_db(
    db: &Database,
    clip_ids: &[i64],
    saved: bool,
) -> (Vec<i64>, Option<String>) {
    let mut updated = Vec::new();
    let mut first_err = None;
    for &clip_id in clip_ids {
        match db.set_saved(clip_id, saved) {
            Ok(()) => updated.push(clip_id),
            Err(err) => {
                if first_err.is_none() {
                    first_err = Some(err.to_string());
                }
            }
        }
    }
    (updated, first_err)
}

pub struct TrophyApp {
    pub db: Arc<Database>,
    pub settings: AppSettings,
    pub daemon: Option<DaemonClient>,
    pub status: DaemonStatus,
    pub stats: LibraryStats,
    pub filtered_clip_count: usize,
    pub games: Vec<GameSummary>,
    pub filter: LibraryFilter,
    pub page_cache: LibraryPageCache,
    pub thumbnail_cache: Entity<LruThumbnailCache>,
    pub known_thumbnail_paths: HashMap<i64, PathBuf>,
    pub route: Route,
    pub compression_progress: HashMap<i64, u8>,
    pub preflight_banner: Option<String>,
    pub status_banner: Option<StatusBanner>,
    pub open_clip_active: Arc<AtomicBool>,
    pub player: Option<player_view::PlayerViewState>,
    pub player_poll_generation: Arc<AtomicU64>,
    pub exit_fullscreen_pending: bool,
    pub settings_state: settings_view::SettingsViewState,
    pub pending_image_drops: Vec<Arc<RenderImage>>,
    pub search_focus: FocusHandle,
    pub search_focused: bool,
    pub search_selected_all: bool,
    pub game_dropdown_open: bool,
    pub sort_dropdown_open: bool,
    pub library_scroll_handle: UniformListScrollHandle,
    pub hovered_clip_id: Option<i64>,
    pub selected_clip_ids: HashSet<i64>,
    pub bulk_save_target_saved: bool,
    pub bulk_delete_confirm: bool,
}

async fn race_unit<A, B>(a: A, b: B)
where
    A: std::future::Future<Output = ()>,
    B: std::future::Future<Output = ()>,
{
    let mut a = std::pin::pin!(a);
    let mut b = std::pin::pin!(b);
    std::future::poll_fn(|cx| {
        if a.as_mut().poll(cx).is_ready() || b.as_mut().poll(cx).is_ready() {
            std::task::Poll::Ready(())
        } else {
            std::task::Poll::Pending
        }
    })
    .await;
}

impl TrophyApp {
    pub fn new(
        db: Arc<Database>,
        daemon: Option<DaemonClient>,
        initial_status: DaemonStatus,
        initial_error: Option<String>,
        cx: &mut Context<Self>,
    ) -> Self {
        let settings = db.load_settings().unwrap_or_default();
        theme::set_active(theme::derive_palette(&settings.theme));
        let filter = LibraryFilter::default();
        let query = filter.to_clip_query();
        let stats = db.library_stats().unwrap_or_default();
        let filtered_clip_count = db.count_clips(&query).unwrap_or(stats.total_count);
        let games = db.list_games().unwrap_or_default();
        let thumbnail_cache = LruThumbnailCache::new(DEFAULT_THUMBNAIL_CACHE_CAPACITY, cx);
        let preflight_banner = format_missing_deps_banner(&initial_status.missing_deps);
        let status_banner = initial_error
            .or_else(|| {
                initial_status
                    .last_error
                    .clone()
                    .filter(|_| initial_status.missing_deps.is_empty())
            })
            .map(StatusBanner::error);

        let mut settings_state = settings_view::SettingsViewState::default();
        settings_state.sync_drafts_from_settings(&settings);

        let mut app = Self {
            db,
            settings,
            daemon,
            status: initial_status,
            stats,
            filtered_clip_count,
            games,
            filter,
            page_cache: LibraryPageCache::default(),
            thumbnail_cache,
            known_thumbnail_paths: HashMap::new(),
            route: Route::Library,
            compression_progress: HashMap::new(),
            preflight_banner,
            status_banner,
            open_clip_active: Arc::new(AtomicBool::new(false)),
            player: None,
            player_poll_generation: Arc::new(AtomicU64::new(0)),
            exit_fullscreen_pending: false,
            settings_state,
            pending_image_drops: Vec::new(),
            search_focus: cx.focus_handle(),
            search_focused: false,
            search_selected_all: false,
            game_dropdown_open: false,
            sort_dropdown_open: false,
            library_scroll_handle: UniformListScrollHandle::new(),
            hovered_clip_id: None,
            selected_clip_ids: HashSet::new(),
            bulk_save_target_saved: true,
            bulk_delete_confirm: false,
        };
        app.start_event_listener(cx);
        app
    }

    pub fn sync_filter_view(&mut self) {
        let query = self.filter.to_clip_query();
        self.filtered_clip_count = self.db.count_clips(&query).unwrap_or(0);
        self.page_cache.invalidate();
        if !self.selected_clip_ids.is_empty() {
            let visible_ids: HashSet<i64> = self
                .db
                .list_clip_ids(&query)
                .unwrap_or_default()
                .into_iter()
                .collect();
            self.selected_clip_ids.retain(|id| visible_ids.contains(id));
            if self.selected_clip_ids.is_empty() {
                self.bulk_delete_confirm = false;
                self.bulk_save_target_saved = true;
            } else {
                self.refresh_bulk_save_target();
            }
        }
    }

    pub fn refresh_bulk_save_target(&mut self) {
        if self.selected_clip_ids.is_empty() {
            self.bulk_save_target_saved = true;
            return;
        }
        let ids: Vec<i64> = self.selected_clip_ids.iter().copied().collect();
        self.bulk_save_target_saved = self.db.any_unsaved_in_ids(&ids).unwrap_or(true);
    }

    pub fn refresh_library(&mut self, cx: &mut Context<Self>) {
        if let Ok(settings) = self.db.load_settings() {
            let dragging_picker = self.settings_state.color_picker.dragging.is_some();
            let live_theme = self.settings.theme;
            self.settings = settings;
            if dragging_picker {
                self.settings.theme = live_theme;
            } else {
                theme::set_active(theme::derive_palette(&self.settings.theme));
            }
            self.settings_state.sync_drafts_from_settings(&self.settings);
        }
        match self.db.library_stats() {
            Ok(stats) => {
                self.stats = stats;
                if stats.compressing_count == 0 {
                    self.compression_progress.clear();
                } else if !self.compression_progress.is_empty() {
                    if let Ok(comp_ids) = self.db.list_compressing_clip_ids() {
                        let active: HashSet<i64> = comp_ids.into_iter().collect();
                        self.compression_progress.retain(|id, _| active.contains(id));
                    }
                }
            }
            Err(err) => {
                self.status_banner = Some(StatusBanner::error(format!(
                    "Failed to load library stats: {err}"
                )));
            }
        }
        if let Ok(games) = self.db.list_games() {
            self.games = games;
        }
        self.sync_filter_view();
        if let Some(hovered_id) = self.hovered_clip_id {
            if self.db.get_clip(hovered_id).ok().flatten().is_none() {
                self.hovered_clip_id = None;
            }
        }
        if let Some(player_state) = self.player.as_mut() {
            let query = self.filter.to_clip_query();
            player_state.adjacent_ids = self
                .db
                .get_adjacent_clip_ids(&query, player_state.clip_id)
                .unwrap_or((None, None));
        }
        cx.notify();
    }

    pub fn evict_clip_thumbnail(&mut self, clip_id: i64, cx: &mut Context<Self>) {
        if let Some(path) = self.known_thumbnail_paths.remove(&clip_id) {
            self.thumbnail_cache.update(cx, |cache, cx| {
                cache.remove_path(&path, None, cx);
            });
        }
    }

    pub fn apply_daemon_event(&mut self, event: DaemonEvent, cx: &mut Context<Self>) {
        match event {
            DaemonEvent::StatusChanged(status) => {
                self.preflight_banner = format_missing_deps_banner(&status.missing_deps);
                if status.last_error.is_some() && status.missing_deps.is_empty() {
                    self.status_banner = status.last_error.clone().map(StatusBanner::error);
                } else if status.last_error.is_none()
                    && self.status.last_error.is_some()
                    && self
                        .status_banner
                        .as_ref()
                        .is_some_and(|banner| banner.kind == BannerKind::Error)
                {
                    self.status_banner = None;
                }
                self.status = status;
                cx.notify();
            }
            DaemonEvent::ClipCreated { .. } => {
                self.refresh_library(cx);
            }
            DaemonEvent::ClipUpdated { clip_id } => {
                self.evict_clip_thumbnail(clip_id, cx);
                self.refresh_library(cx);
                if self.player.as_ref().is_some_and(|p| p.clip_id == clip_id) {
                    if let Ok(Some(updated_clip)) = self.db.get_clip(clip_id) {
                        if let Some(player_state) = self.player.as_mut() {
                            if let Some(old_img) = player_state.reload_from_clip(&updated_clip) {
                                cx.drop_image(old_img.clone(), None);
                                self.pending_image_drops.push(old_img);
                            }
                        }
                        cx.notify();
                    }
                }
            }
            DaemonEvent::ClipDeleted { clip_id } | DaemonEvent::ClipPruned { clip_id } => {
                self.evict_clip_thumbnail(clip_id, cx);
                self.refresh_library(cx);
                if self.player.as_ref().is_some_and(|p| p.clip_id == clip_id) {
                    self.close_active_player_without_window(cx);
                    self.route = Route::Library;
                    self.open_clip_active.store(false, Ordering::Release);
                    self.send_daemon_request(DaemonRequest::SetOpenClip { clip_id: None }, cx);
                    self.status_banner = Some(StatusBanner::notice(
                        "The open clip was removed from the library.",
                    ));
                    cx.notify();
                }
            }
            DaemonEvent::CompressionProgress { clip_id, percent } => {
                self.compression_progress.insert(clip_id, percent.min(100));
                self.page_cache
                    .update_compression_status(clip_id, CompressionStatus::Compressing);
                cx.notify();
            }
            DaemonEvent::CompressionFinished { clip_id } => {
                self.compression_progress.remove(&clip_id);
                self.refresh_library(cx);
            }
            DaemonEvent::CompressionFailed { clip_id, error } => {
                self.compression_progress.remove(&clip_id);
                self.status_banner = Some(StatusBanner::error(format!(
                    "Compression failed for clip #{clip_id}: {error}"
                )));
                self.refresh_library(cx);
            }
            DaemonEvent::KeybindError { message } => {
                if let Ok(settings) = self.db.load_settings() {
                    self.settings = settings;
                    self.settings_state.sync_drafts_from_settings(&self.settings);
                }
                self.status_banner = Some(StatusBanner::error(format!("Keybind error: {message}")));
                cx.notify();
            }
            DaemonEvent::PreflightError { missing } => {
                self.status.missing_deps = missing.clone();
                self.preflight_banner = format_missing_deps_banner(&missing);
                cx.notify();
            }
        }
    }

    pub fn navigate(&mut self, route: Route, window: &mut Window, cx: &mut Context<Self>) {
        self.game_dropdown_open = false;
        self.sort_dropdown_open = false;
        self.search_focused = false;
        self.search_selected_all = false;
        self.clear_bulk_selection();
        self.search_focus.focus(window, cx);

        let leaving_library = self.route == Route::Library && route != Route::Library;
        let leaving_settings = self.route == Route::Settings && route != Route::Settings;
        let entering_settings = self.route != Route::Settings && route == Route::Settings;
        if leaving_library {
            self.thumbnail_cache.update(cx, |cache, cx| {
                cache.clear(Some(window), cx);
            });
            self.known_thumbnail_paths.clear();
        }
        if leaving_settings {
            settings_view::on_leave_settings(self, cx);
        }

        let target_clip_id = match route {
            Route::Player(id) => Some(id),
            Route::Library | Route::Settings => None,
        };
        let active_clip_id = self.player.as_ref().map(|p| p.clip_id);

        if active_clip_id != target_clip_id {
            let mut preserve_fullscreen = false;
            let mut reused_client = None;
            if self.player.is_some() {
                self.save_player_metadata(cx);
                self.player_poll_generation.fetch_add(1, Ordering::AcqRel);
                if let Some(mut old_player) = self.player.take() {
                    if old_player.is_fullscreen {
                        if target_clip_id.is_some() {
                            preserve_fullscreen = true;
                        } else {
                            self.exit_fullscreen_pending = true;
                        }
                    }
                    if target_clip_id.is_some() {
                        old_player.drop_current_image(window);
                        reused_client = old_player.take_client();
                    } else {
                        old_player.close_player(window);
                    }
                }
                if self.exit_fullscreen_pending && window.is_fullscreen() {
                    window.toggle_fullscreen();
                }
                self.exit_fullscreen_pending = false;
            }

            if let Some(clip_id) = target_clip_id {
                if let Ok(Some(clip)) = self.db.get_clip(clip_id) {
                    let query = self.filter.to_clip_query();
                    let adjacent_ids = self
                        .db
                        .get_adjacent_clip_ids(&query, clip_id)
                        .unwrap_or((None, None));
                    let mut next_player =
                        player_view::PlayerViewState::open_with_existing_client(
                            clip,
                            adjacent_ids,
                            reused_client,
                        );
                    next_player.is_fullscreen = preserve_fullscreen;
                    self.player = Some(next_player);
                    self.route = Route::Player(clip_id);
                    self.open_clip_active.store(true, Ordering::Release);
                    self.send_daemon_request(
                        DaemonRequest::SetOpenClip {
                            clip_id: Some(clip_id),
                        },
                        cx,
                    );
                    self.start_player_poll_loop(cx);
                    cx.notify();
                    return;
                }
                // Drop reused client if target clip no longer exists.
                drop(reused_client);
                if preserve_fullscreen && window.is_fullscreen() {
                    window.toggle_fullscreen();
                }
                self.route = Route::Library;
                self.open_clip_active.store(false, Ordering::Release);
                self.status_banner = Some(StatusBanner::error(format!(
                    "Clip #{clip_id} was not found."
                )));
                self.send_daemon_request(DaemonRequest::SetOpenClip { clip_id: None }, cx);
                cx.notify();
                return;
            }
        }

        self.open_clip_active
            .store(target_clip_id.is_some(), Ordering::Release);
        self.route = route;
        if entering_settings {
            settings_view::on_enter_settings(self, cx);
        }
        self.send_daemon_request(
            DaemonRequest::SetOpenClip {
                clip_id: target_clip_id,
            },
            cx,
        );
        cx.notify();
    }

    pub fn save_player_metadata(&mut self, cx: &mut Context<Self>) {
        let Some((clip_id, title, game_name, description)) = self.player.as_ref().and_then(|p| {
            p.metadata_dirty.then(|| {
                let clean_title = if p.title.trim().is_empty() {
                    format!("Clip #{}", p.clip_id)
                } else {
                    p.title.trim().to_string()
                };
                let clean_game = if p.game_name.trim().is_empty() {
                    "Desktop".to_string()
                } else {
                    p.game_name.trim().to_string()
                };
                (p.clip_id, clean_title, clean_game, p.description.clone())
            })
        }) else {
            return;
        };

        match self
            .db
            .update_metadata(clip_id, &title, &game_name, &description)
        {
            Ok(()) => {
                self.page_cache.invalidate();
                if let Ok(games) = self.db.list_games() {
                    self.games = games;
                }
                if let Some(p) = self.player.as_mut() {
                    if p.clip_id == clip_id {
                        p.clip.title = title.clone();
                        p.clip.game_name = game_name.clone();
                        p.clip.description = description.clone();
                        p.title = title;
                        p.game_name = game_name;
                        p.metadata_dirty = false;
                        p.metadata_saved_notice = true;
                    }
                }
            }
            Err(err) => {
                self.status_banner = Some(StatusBanner::error(format!(
                    "Failed to save clip details: {err}"
                )));
            }
        }
        cx.notify();
    }

    pub fn flush_pending_image_drops(&mut self, window: &mut Window) {
        for old_image in self.pending_image_drops.drain(..) {
            let _ = window.drop_image(old_image);
        }
    }

    pub fn cleanup_for_window_close(&mut self, window: &mut Window) {
        self.player_poll_generation.fetch_add(1, Ordering::AcqRel);
        self.flush_pending_image_drops(window);
        settings_view::commit_drafts_on_close(self);
        if let Some(mut player_state) = self.player.take() {
            if player_state.metadata_dirty {
                let clean_title = if player_state.title.trim().is_empty() {
                    format!("Clip #{}", player_state.clip_id)
                } else {
                    player_state.title.trim().to_string()
                };
                let clean_game = if player_state.game_name.trim().is_empty() {
                    "Desktop".to_string()
                } else {
                    player_state.game_name.trim().to_string()
                };
                let _ = self.db.update_metadata(
                    player_state.clip_id,
                    &clean_title,
                    &clean_game,
                    &player_state.description,
                );
            }
            player_state.close_player(window);
        }
        self.cleanup_on_close();
    }

    pub fn set_player_fullscreen(
        &mut self,
        fullscreen: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(player_state) = self.player.as_mut() else {
            return;
        };
        if player_state.is_fullscreen == fullscreen && window.is_fullscreen() == fullscreen {
            return;
        }
        player_state.is_fullscreen = fullscreen;
        player_state.active_drag = None;
        self.exit_fullscreen_pending = false;
        if window.is_fullscreen() != fullscreen {
            window.toggle_fullscreen();
        }
        cx.notify();
    }

    pub fn toggle_player_fullscreen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next = !self.player.as_ref().is_some_and(|p| p.is_fullscreen);
        self.set_player_fullscreen(next, window, cx);
    }

    fn close_active_player_without_window(&mut self, cx: &mut Context<Self>) {
        self.player_poll_generation.fetch_add(1, Ordering::AcqRel);
        if let Some(mut old_player) = self.player.take() {
            if old_player.is_fullscreen {
                self.exit_fullscreen_pending = true;
            }
            if let Some(old_img) = old_player.take_image_for_deferred_drop() {
                cx.drop_image(old_img.clone(), None);
                self.pending_image_drops.push(old_img);
            }
        }
    }

    fn start_player_poll_loop(&mut self, cx: &mut Context<Self>) {
        let generation = self.player_poll_generation.fetch_add(1, Ordering::AcqRel) + 1;
        let gen_ref = Arc::clone(&self.player_poll_generation);

        cx.spawn(async move |this, cx| {
            loop {
                let next_wait = this
                    .update(cx, |app, _cx| {
                        if gen_ref.load(Ordering::Acquire) != generation {
                            return None;
                        }
                        let player = app.player.as_mut()?;
                        let notify = player.frame_notify();
                        if player.is_fast_poll_needed() {
                            player.post_seek_boost_ticks =
                                player.post_seek_boost_ticks.saturating_sub(1);
                            Some((Duration::from_millis(16), notify))
                        } else {
                            Some((Duration::from_millis(150), notify))
                        }
                    })
                    .ok()
                    .flatten();

                let Some((wait, frame_notify)) = next_wait else {
                    break;
                };
                if let Some(notify) = frame_notify {
                    race_unit(notify.notified(), cx.background_executor().timer(wait)).await;
                } else {
                    cx.background_executor().timer(wait).await;
                }

                let keep_going = this
                    .update(cx, |app, cx| {
                        if gen_ref.load(Ordering::Acquire) != generation || app.player.is_none() {
                            return false;
                        }
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    pub fn toggle_saved(&mut self, clip_id: i64, cx: &mut Context<Self>) {
        let Some(current) = self
            .db
            .get_clip(clip_id)
            .ok()
            .flatten()
            .map(|c| c.is_saved)
        else {
            return;
        };
        let next = !current;
        match self.db.set_saved(clip_id, next) {
            Ok(()) => {
                if let Ok(stats) = self.db.library_stats() {
                    self.stats = stats;
                }
                if let Some(p) = self.player.as_mut() {
                    if p.clip_id == clip_id {
                        p.clip.is_saved = next;
                    }
                }
                self.page_cache.update_saved_status(clip_id, next);
                self.sync_filter_view();
            }
            Err(err) => {
                self.status_banner = Some(StatusBanner::error(format!(
                    "Failed to update saved state: {err}"
                )));
            }
        }
        cx.notify();
    }

    pub fn is_bulk_selecting(&self) -> bool {
        !self.selected_clip_ids.is_empty()
    }

    pub fn reset_library_scroll(&self) {
        self.library_scroll_handle
            .0
            .borrow()
            .base_handle
            .set_offset(gpui::point(gpui::px(0.0), gpui::px(0.0)));
    }

    pub fn clear_bulk_selection(&mut self) {
        self.selected_clip_ids.clear();
        self.bulk_save_target_saved = true;
        self.bulk_delete_confirm = false;
        self.hovered_clip_id = None;
    }

    pub fn prune_selection_to_active_filter(&mut self) {
        self.sync_filter_view();
    }

    pub fn toggle_clip_selection(
        &mut self,
        clip_id: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.selected_clip_ids.remove(&clip_id) {
            self.selected_clip_ids.insert(clip_id);
        }
        self.refresh_bulk_save_target();
        self.bulk_delete_confirm = false;
        self.search_focus.focus(window, cx);
        cx.notify();
    }

    pub fn select_all_filtered_clips(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let query = self.filter.to_clip_query();
        for id in self.db.list_clip_ids(&query).unwrap_or_default() {
            self.selected_clip_ids.insert(id);
        }
        self.refresh_bulk_save_target();
        self.bulk_delete_confirm = false;
        self.search_focus.focus(window, cx);
        cx.notify();
    }

    pub fn bulk_set_saved(&mut self, saved: bool, cx: &mut Context<Self>) {
        self.prune_selection_to_active_filter();
        let mut ids: Vec<i64> = self.selected_clip_ids.iter().copied().collect();
        if ids.is_empty() {
            return;
        }
        ids.sort_unstable();

        let (updated, first_err) = apply_bulk_saved_to_db(&self.db, &ids, saved);
        for clip_id in &updated {
            self.page_cache.update_saved_status(*clip_id, saved);
            if let Some(p) = self.player.as_mut() {
                if p.clip_id == *clip_id {
                    p.clip.is_saved = saved;
                }
            }
        }
        if let Ok(stats) = self.db.library_stats() {
            self.stats = stats;
        }
        self.selected_clip_ids.clear();
        self.bulk_save_target_saved = true;
        self.bulk_delete_confirm = false;
        self.sync_filter_view();

        self.status_banner = Some(if let Some(err) = first_err {
            StatusBanner::error(format!(
                "Updated {} of {} clips: {err}",
                updated.len(),
                ids.len()
            ))
        } else if saved {
            StatusBanner::notice(if updated.len() == 1 {
                "Saved 1 clip.".to_string()
            } else {
                format!("Saved {} clips.", updated.len())
            })
        } else {
            StatusBanner::notice(if updated.len() == 1 {
                "Removed 1 clip from Saved.".to_string()
            } else {
                format!("Removed {} clips from Saved.", updated.len())
            })
        });
        cx.notify();
    }

    pub fn bulk_delete_selected(&mut self, cx: &mut Context<Self>) {
        self.prune_selection_to_active_filter();
        let mut ids: Vec<i64> = self.selected_clip_ids.iter().copied().collect();
        if ids.is_empty() {
            return;
        }
        ids.sort_unstable();

        let Some(client) = self.daemon.clone() else {
            self.status_banner = Some(StatusBanner::error("Trophy daemon is not connected."));
            cx.notify();
            return;
        };

        self.selected_clip_ids.clear();
        self.bulk_delete_confirm = false;
        self.hovered_clip_id = None;
        cx.notify();

        let total = ids.len();
        let bg = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let (deleted, failed, first_err) = bg
                .spawn(async move {
                    let mut deleted = 0_usize;
                    let mut failed = 0_usize;
                    let mut first_err: Option<String> = None;

                    for clip_id in ids {
                        match client.send(DaemonRequest::DeleteClip { clip_id }) {
                            Ok(DaemonResponse::Ok) | Ok(DaemonResponse::Status(_)) => {
                                deleted += 1;
                            }
                            Ok(DaemonResponse::Error(msg)) => {
                                failed += 1;
                                if first_err.is_none() {
                                    first_err = Some(msg);
                                }
                            }
                            Err(err) => {
                                failed += 1;
                                if first_err.is_none() {
                                    first_err = Some(err.to_string());
                                }
                            }
                        }
                    }

                    (deleted, failed, first_err)
                })
                .await;

            let _ = this.update(cx, |app, cx| {
                app.refresh_library(cx);
                app.status_banner = Some(if failed == 0 {
                    StatusBanner::notice(if deleted == 1 {
                        "Deleted 1 clip.".to_string()
                    } else {
                        format!("Deleted {deleted} clips.")
                    })
                } else {
                    StatusBanner::error(format!(
                        "Deleted {deleted} of {total} clips ({failed} failed: {})",
                        first_err.unwrap_or_else(|| "unknown error".to_string())
                    ))
                });
                cx.notify();
            });
        })
        .detach();
    }

    pub fn send_daemon_request(&mut self, req: DaemonRequest, cx: &mut Context<Self>) {
        let Some(client) = self.daemon.clone() else {
            self.status_banner = Some(StatusBanner::error("Trophy daemon is not connected."));
            cx.notify();
            return;
        };

        let bg = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let res = bg.spawn(async move { client.send(req) }).await;
            let _ = this.update(cx, |app, cx| match res {
                Ok(DaemonResponse::Ok) => {
                    if app.status.last_error.is_none()
                        && app.settings_state.save_error.is_none()
                        && app.settings_state.keybind_error.is_none()
                        && app
                            .status_banner
                            .as_ref()
                            .is_some_and(|banner| banner.kind == BannerKind::Error)
                    {
                        app.status_banner = None;
                        cx.notify();
                    }
                }
                Ok(DaemonResponse::Status(status)) => {
                    app.preflight_banner = format_missing_deps_banner(&status.missing_deps);
                    app.status = status;
                    cx.notify();
                }
                Ok(DaemonResponse::Error(msg)) => {
                    app.status_banner = Some(StatusBanner::error(msg));
                    cx.notify();
                }
                Err(err) => {
                    app.status_banner = Some(StatusBanner::error(format!(
                        "Daemon request failed: {err}"
                    )));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn cleanup_on_close(&self) {
        let _ = clear_open_clip_on_close(self.daemon.as_ref(), &self.open_clip_active);
    }

    fn start_event_listener(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.daemon.clone() else {
            return;
        };

        let rx = match client.subscribe_events() {
            Ok(rx) => rx,
            Err(err) => {
                self.status_banner = Some(StatusBanner::error(format!(
                    "Failed to subscribe to daemon events: {err}"
                )));
                return;
            }
        };

        let mut rx = rx;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(80))
                    .await;

                let mut batch = Vec::new();
                let mut disconnected = false;
                loop {
                    match rx.try_recv() {
                        Ok(event) => batch.push(event),
                        Err(tokio::sync::mpsc::error::TryRecvError::Empty) => break,
                        Err(tokio::sync::mpsc::error::TryRecvError::Disconnected) => {
                            disconnected = true;
                            break;
                        }
                    }
                }

                if !batch.is_empty() {
                    let ok = this
                        .update(cx, |app, cx| {
                            for event in batch {
                                app.apply_daemon_event(event, cx);
                            }
                        })
                        .is_ok();
                    if !ok {
                        break;
                    }
                }

                if disconnected {
                    let _ = this.update(cx, |app, cx| {
                        app.status_banner = Some(StatusBanner::error(
                            "Lost connection to trophy daemon.",
                        ));
                        cx.notify();
                    });
                    break;
                }
            }
        })
        .detach();
    }

    fn on_search_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(self.route, Route::Player(_))
            && player_view::handle_key_down(self, event, window, cx)
        {
            return;
        }
        if matches!(self.route, Route::Settings) {
            if settings_view::handle_key_down(self, event, cx) {
                return;
            }
            let ks = &event.keystroke;
            if ks.key == "escape"
                && !ks.modifiers.control
                && !ks.modifiers.alt
                && !ks.modifiers.platform
            {
                self.navigate(Route::Library, window, cx);
            }
            return;
        }
        let ks = &event.keystroke;
        if self.route == Route::Library
            && !self.search_focused
            && ks.key == "escape"
            && !ks.modifiers.control
            && !ks.modifiers.alt
            && !ks.modifiers.platform
        {
            if self.game_dropdown_open || self.sort_dropdown_open {
                self.game_dropdown_open = false;
                self.sort_dropdown_open = false;
                cx.notify();
            } else if self.bulk_delete_confirm {
                self.bulk_delete_confirm = false;
                cx.notify();
            } else if !self.selected_clip_ids.is_empty() {
                self.clear_bulk_selection();
                cx.notify();
            }
            return;
        }
        if !self.search_focused {
            return;
        }
        match ks.key.as_str() {
            "a" if ks.modifiers.control && !ks.modifiers.alt && !ks.modifiers.platform => {
                apply_text_select_all(&self.filter.search, &mut self.search_selected_all);
                cx.notify();
            }
            "c" if ks.modifiers.control && !ks.modifiers.alt && !ks.modifiers.platform => {
                if self.search_selected_all {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                        self.filter.search.clone(),
                    ));
                }
            }
            "x" if ks.modifiers.control && !ks.modifiers.alt && !ks.modifiers.platform => {
                if self.search_selected_all {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                        self.filter.search.clone(),
                    ));
                    apply_text_backspace(&mut self.filter.search, &mut self.search_selected_all);
                    self.prune_selection_to_active_filter();
                    self.reset_library_scroll();
                    cx.notify();
                }
            }
            "left" | "right" | "home" | "end"
                if !ks.modifiers.control && !ks.modifiers.alt && !ks.modifiers.platform =>
            {
                if self.search_selected_all {
                    self.search_selected_all = false;
                    cx.notify();
                }
            }
            "backspace" => {
                let was_selected = self.search_selected_all;
                if apply_text_backspace(&mut self.filter.search, &mut self.search_selected_all)
                    || was_selected
                {
                    self.prune_selection_to_active_filter();
                    self.reset_library_scroll();
                    cx.notify();
                }
            }
            "delete" => {
                let was_selected = self.search_selected_all;
                if apply_text_delete(&mut self.filter.search, &mut self.search_selected_all)
                    || was_selected
                {
                    self.prune_selection_to_active_filter();
                    self.reset_library_scroll();
                    cx.notify();
                }
            }
            "escape" => {
                if !self.filter.search.is_empty() {
                    self.filter.search.clear();
                    self.search_selected_all = false;
                    self.prune_selection_to_active_filter();
                    self.reset_library_scroll();
                } else {
                    self.search_focused = false;
                    self.search_selected_all = false;
                }
                cx.notify();
            }
            "space" if !ks.modifiers.control && !ks.modifiers.alt && !ks.modifiers.platform => {
                apply_text_insert(&mut self.filter.search, &mut self.search_selected_all, " ");
                self.prune_selection_to_active_filter();
                self.reset_library_scroll();
                cx.notify();
            }
            "v" if ks.modifiers.control => {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    let cleaned = text.replace('\n', " ");
                    apply_text_insert(
                        &mut self.filter.search,
                        &mut self.search_selected_all,
                        &cleaned,
                    );
                    self.prune_selection_to_active_filter();
                    self.reset_library_scroll();
                    cx.notify();
                }
            }
            _ => {
                if ks.modifiers.control || ks.modifiers.alt || ks.modifiers.platform {
                    return;
                }
                if let Some(ch) = ks.key_char.as_deref() {
                    if !ch.is_empty() && ch.chars().all(|c| !c.is_control()) {
                        apply_text_insert(
                            &mut self.filter.search,
                            &mut self.search_selected_all,
                            ch,
                        );
                        self.prune_selection_to_active_filter();
                        self.reset_library_scroll();
                        cx.notify();
                    }
                } else if ks.key.len() == 1 {
                    apply_text_insert(
                        &mut self.filter.search,
                        &mut self.search_selected_all,
                        &ks.key,
                    );
                    self.prune_selection_to_active_filter();
                    self.reset_library_scroll();
                    cx.notify();
                }
            }
        }
    }

    fn on_root_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(self.route, Route::Player(_)) {
            player_view::handle_mouse_move(self, event, cx);
        } else if matches!(self.route, Route::Settings) {
            appearance_section::handle_mouse_move(self, event, cx);
        }
    }

    fn on_root_mouse_up(
        &mut self,
        _event: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(self.route, Route::Player(_)) {
            player_view::handle_mouse_up(self, cx);
        } else if matches!(self.route, Route::Settings) {
            appearance_section::handle_mouse_up(self, cx);
        }
    }
}

impl Render for TrophyApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.flush_pending_image_drops(window);
        if self.exit_fullscreen_pending {
            self.exit_fullscreen_pending = false;
            if window.is_fullscreen() {
                window.toggle_fullscreen();
            }
        }
        let player_fullscreen = matches!(self.route, Route::Player(_))
            && self.player.as_ref().is_some_and(|p| p.is_fullscreen);
        let active_route = self.route.clone();
        let main_panel = match &active_route {
            Route::Library => library::render_library(self, window, cx),
            Route::Player(_) => player_view::render_player(self, window, cx),
            Route::Settings => settings_view::render_settings(self, window, cx),
        };

        let p = theme::active();
        div()
            .id("trophy-root")
            .size_full()
            .flex()
            .flex_row()
            .bg(theme::color(p.bg_canvas))
            .font_family(theme::FONT_UI)
            .text_color(theme::color(p.text_primary))
            .track_focus(&self.search_focus)
            .on_key_down(cx.listener(Self::on_search_key_down))
            .on_mouse_move(cx.listener(Self::on_root_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_root_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_root_mouse_up))
            .when(!player_fullscreen, |el| {
                el.child(sidebar::render_sidebar(self, window, cx))
            })
            .child(main_panel)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_clip(
        id: i64,
        title: &str,
        game_name: &str,
        description: &str,
        created_at: i64,
        size_bytes: u64,
    ) -> Clip {
        Clip {
            id,
            file_path: format!("/clips/{id}.mkv"),
            thumbnail_path: None,
            title: title.to_string(),
            game_name: game_name.to_string(),
            window_title: None,
            description: description.to_string(),
            created_at,
            duration_secs: 30.0,
            width: 1920,
            height: 1080,
            fps: 60.0,
            codec: "hevc".to_string(),
            audio_track_count: 2,
            size_bytes,
            original_size_bytes: None,
            is_saved: false,
            compression_status: CompressionStatus::None,
            compression_error: None,
            trim_start_secs: None,
            trim_end_secs: None,
        }
    }

    fn with_state(mut clip: Clip, is_saved: bool, status: CompressionStatus) -> Clip {
        clip.is_saved = is_saved;
        clip.compression_status = status;
        clip
    }

    #[test]
    fn filter_clips_by_search_game_saved_and_sort() {
        let clips = vec![
            with_state(
                make_clip(1, "Mirage Ace", "CS2", "Crazy smoke defuse", 100, 50_000_000),
                true,
                CompressionStatus::Done,
            ),
            with_state(
                make_clip(
                    2,
                    "Malenia Victory",
                    "Elden Ring",
                    "No hit phase two clutch",
                    300,
                    20_000_000,
                ),
                false,
                CompressionStatus::Compressing,
            ),
            with_state(
                make_clip(3, "Eco Round Chaos", "cs2", "Deagle triple on B", 200, 90_000_000),
                false,
                CompressionStatus::Queued,
            ),
            with_state(
                make_clip(4, "Overtime Flick", "Valorant", "Clean mirage tribute", 400, 40_000_000),
                true,
                CompressionStatus::None,
            ),
        ];

        // Default: newest first
        let newest: Vec<i64> = filter_and_sort_clips(&clips, &LibraryFilter::default())
            .into_iter()
            .map(|c| c.id)
            .collect();
        assert_eq!(newest, vec![4, 2, 3, 1]);

        // Oldest first
        let oldest: Vec<i64> = filter_and_sort_clips(
            &clips,
            &LibraryFilter {
                sort: SortOrder::Oldest,
                ..Default::default()
            },
        )
        .into_iter()
        .map(|c| c.id)
        .collect();
        assert_eq!(oldest, vec![1, 3, 2, 4]);

        // Largest first
        let largest: Vec<i64> = filter_and_sort_clips(
            &clips,
            &LibraryFilter {
                sort: SortOrder::Largest,
                ..Default::default()
            },
        )
        .into_iter()
        .map(|c| c.id)
        .collect();
        assert_eq!(largest, vec![3, 1, 4, 2]);

        // Search matches title, game_name, and description case-insensitively
        let by_title: Vec<i64> = filter_and_sort_clips(
            &clips,
            &LibraryFilter {
                search: "MIRAGE".to_string(),
                ..Default::default()
            },
        )
        .into_iter()
        .map(|c| c.id)
        .collect();
        assert_eq!(by_title, vec![4, 1]);

        let by_game: Vec<i64> = filter_and_sort_clips(
            &clips,
            &LibraryFilter {
                search: "elden".to_string(),
                ..Default::default()
            },
        )
        .into_iter()
        .map(|c| c.id)
        .collect();
        assert_eq!(by_game, vec![2]);

        let by_desc: Vec<i64> = filter_and_sort_clips(
            &clips,
            &LibraryFilter {
                search: "deagle".to_string(),
                ..Default::default()
            },
        )
        .into_iter()
        .map(|c| c.id)
        .collect();
        assert_eq!(by_desc, vec![3]);

        // Game filter (case-insensitive exact match)
        let game_filtered: Vec<i64> = filter_and_sort_clips(
            &clips,
            &LibraryFilter {
                game_filter: Some("CS2".to_string()),
                ..Default::default()
            },
        )
        .into_iter()
        .map(|c| c.id)
        .collect();
        assert_eq!(game_filtered, vec![3, 1]);

        // Saved only
        let saved: Vec<i64> = filter_and_sort_clips(
            &clips,
            &LibraryFilter {
                saved_only: true,
                ..Default::default()
            },
        )
        .into_iter()
        .map(|c| c.id)
        .collect();
        assert_eq!(saved, vec![4, 1]);

        // NavFilter::Compressing includes queued and compressing
        let compressing: Vec<i64> = filter_and_sort_clips(
            &clips,
            &LibraryFilter {
                nav: NavFilter::Compressing,
                ..Default::default()
            },
        )
        .into_iter()
        .map(|c| c.id)
        .collect();
        assert_eq!(compressing, vec![2, 3]);

        // Combined: game filter + saved only
        let combined: Vec<i64> = filter_and_sort_clips(
            &clips,
            &LibraryFilter {
                game_filter: Some("CS2".to_string()),
                saved_only: true,
                ..Default::default()
            },
        )
        .into_iter()
        .map(|c| c.id)
        .collect();
        assert_eq!(combined, vec![1]);
    }

    #[test]
    fn helpers_format_duration_bytes_keybinds_and_unsaved_storage() {
        assert_eq!(format_duration(30.0), "0:30");
        assert_eq!(format_duration(65.2), "1:05");
        assert_eq!(format_duration(3661.0), "1:01:01");
        assert_eq!(format_duration(-3.0), "0:00");

        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(2048), "2 KB");
        assert_eq!(format_bytes(5 * 1024 * 1024), "5.0 MB");
        assert_eq!(format_bytes(3 * 1024 * 1024 * 1024), "3.0 GB");

        assert_eq!(format_keybind_parts("Alt+F10"), vec!["Alt", "F10"]);
        assert_eq!(format_keybind_parts("  "), Vec::<String>::new());

        let clips = vec![
            with_state(
                make_clip(1, "A", "CS2", "", 1, 100),
                true,
                CompressionStatus::None,
            ),
            make_clip(2, "B", "CS2", "", 2, 250),
            make_clip(3, "C", "CS2", "", 3, 50),
        ];
        assert_eq!(compute_unsaved_storage_bytes(&clips), 300);
    }

    #[test]
    fn switching_games_between_sidebar_and_toolbar_does_not_conflict() {
        let clips = vec![
            with_state(
                make_clip(1, "Saved CS2", "CS2", "", 100, 10),
                true,
                CompressionStatus::None,
            ),
            make_clip(2, "Unsaved CS2", "CS2", "", 200, 10),
            make_clip(3, "Unsaved Val", "Valorant", "", 300, 10),
        ];

        let mut filter = LibraryFilter {
            saved_only: true,
            ..Default::default()
        };

        // Sidebar game selection clears saved_only and game_filter.
        filter.select_sidebar_nav(NavFilter::Game("CS2".to_string()));
        assert!(!filter.saved_only);
        assert_eq!(filter.active_game(), Some("CS2"));
        let ids: Vec<i64> = filter_and_sort_clips(&clips, &filter)
            .into_iter()
            .map(|c| c.id)
            .collect();
        assert_eq!(ids, vec![2, 1]);

        // Toolbar game switch clears NavFilter::Game so results are not intersected to empty.
        filter.select_toolbar_game(Some("Valorant".to_string()));
        assert_eq!(filter.nav, NavFilter::All);
        assert_eq!(filter.active_game(), Some("Valorant"));
        let ids: Vec<i64> = filter_and_sort_clips(&clips, &filter)
            .into_iter()
            .map(|c| c.id)
            .collect();
        assert_eq!(ids, vec![3]);

        // Selecting CS2 in sidebar clears toolbar game_filter.
        filter.select_sidebar_nav(NavFilter::Game("CS2".to_string()));
        assert_eq!(filter.game_filter, None);
        assert_eq!(filter.active_game(), Some("CS2"));

        // Selecting "All Games" in toolbar clears NavFilter::Game back to All.
        filter.select_toolbar_game(None);
        assert_eq!(filter.nav, NavFilter::All);
        assert_eq!(filter.active_game(), None);
        let ids: Vec<i64> = filter_and_sort_clips(&clips, &filter)
            .into_iter()
            .map(|c| c.id)
            .collect();
        assert_eq!(ids, vec![3, 2, 1]);
    }

    #[test]
    fn status_banners_never_use_saved_gold_and_close_clears_open_clip_at_most_once() {
        let p = theme::active();
        let (notice_fill, notice_text, notice_title) = status_banner_style(BannerKind::Notice);
        assert_eq!(notice_fill, p.accent);
        assert_eq!(notice_text, p.accent_text);
        assert_eq!(notice_title, "Notice");
        assert_ne!(notice_fill, theme::SAVED_GOLD);
        assert_ne!(notice_text, theme::SAVED_GOLD_TEXT);

        let (err_fill, err_text, err_title) = status_banner_style(BannerKind::Error);
        assert_eq!(err_fill, theme::DANGER_RED);
        assert_eq!(err_text, theme::DANGER_RED);
        assert_eq!(err_title, "Error");
        assert_ne!(err_fill, theme::SAVED_GOLD);
        assert_ne!(err_text, theme::SAVED_GOLD_TEXT);

        let open_clip_active = AtomicBool::new(false);
        assert!(!clear_open_clip_on_close(None, &open_clip_active));

        open_clip_active.store(true, Ordering::Release);
        assert!(clear_open_clip_on_close(None, &open_clip_active));
        assert!(!clear_open_clip_on_close(None, &open_clip_active));
    }

    #[test]
    fn race_unit_wakes_immediately_on_notify() {
        let notify = Arc::new(tokio::sync::Notify::new());
        notify.notify_one();

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("build tokio runtime");
        rt.block_on(async {
            tokio::time::timeout(
                Duration::from_secs(1),
                race_unit(notify.notified(), std::future::pending::<()>()),
            )
            .await
            .expect("race_unit should resolve immediately when notify has a permit");
        });
    }

    #[test]
    fn bulk_selection_pruning_and_save_target_state() {
        let clips = vec![
            with_state(make_clip(1, "A", "CS2", "", 100, 10), false, CompressionStatus::None),
            with_state(make_clip(2, "B", "CS2", "", 200, 10), true, CompressionStatus::None),
            with_state(make_clip(3, "C", "Val", "", 300, 10), true, CompressionStatus::None),
        ];

        // Pruning removes IDs that are no longer in the visible slice.
        let mut selected: HashSet<i64> = [1, 2, 3, 99].into_iter().collect();
        let visible: Vec<&Clip> = clips.iter().filter(|c| c.game_name == "CS2").collect();
        assert!(prune_selected_ids(&mut selected, &visible));
        assert_eq!(selected, [1, 2].into_iter().collect());
        assert!(!prune_selected_ids(&mut selected, &visible));

        // Empty selection defaults to Save (true).
        let empty = HashSet::new();
        assert!(bulk_save_target_state(&clips, &empty));

        // Mixed selection (one unsaved, one saved) -> Save (true).
        assert!(bulk_save_target_state(&clips, &selected));

        // All-unsaved selection -> Save (true).
        let only_unsaved: HashSet<i64> = [1].into_iter().collect();
        assert!(bulk_save_target_state(&clips, &only_unsaved));

        // All-saved selection -> Unsave (false).
        let all_saved: HashSet<i64> = [2, 3].into_iter().collect();
        assert!(!bulk_save_target_state(&clips, &all_saved));
    }

    #[test]
    fn bulk_set_saved_updates_multiple_clips_in_sqlite() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = Database::open(&dir.path().join("trophy.db")).expect("open db");

        let make_new = |i: i64| trophy_core::models::NewClip {
            file_path: format!("/clips/{i}.mkv"),
            thumbnail_path: None,
            title: format!("Clip {i}"),
            game_name: "CS2".to_string(),
            window_title: None,
            description: String::new(),
            created_at: i * 100,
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
        };

        let id1 = db.insert_clip(&make_new(1)).expect("insert 1");
        let id2 = db.insert_clip(&make_new(2)).expect("insert 2");
        let id3 = db.insert_clip(&make_new(3)).expect("insert 3");

        // Save two of three clips.
        let (updated, err) = apply_bulk_saved_to_db(&db, &[id1, id2], true);
        assert_eq!(updated, vec![id1, id2]);
        assert!(err.is_none());

        let clips = db.list_clips().expect("list clips");
        let saved_map: HashMap<i64, bool> = clips.into_iter().map(|c| (c.id, c.is_saved)).collect();
        assert_eq!(saved_map.get(&id1), Some(&true));
        assert_eq!(saved_map.get(&id2), Some(&true));
        assert_eq!(saved_map.get(&id3), Some(&false));

        // Unsave the two clips.
        let (updated, err) = apply_bulk_saved_to_db(&db, &[id1, id2], false);
        assert_eq!(updated, vec![id1, id2]);
        assert!(err.is_none());

        let clips = db.list_clips().expect("list clips");
        assert!(clips.into_iter().all(|c| !c.is_saved));
    }
}
