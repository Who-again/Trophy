use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;

use gpui::{
    deferred, div, prelude::*, px, AnyElement, Bounds, Context, FontWeight, KeyDownEvent,
    Modifiers, MouseButton, Pixels, UniformListScrollHandle, Window,
};
use trophy_core::encoder_probe::{self, EncoderAvailability};
use trophy_core::hyprland::parse_keybind;
use trophy_core::ipc::DaemonRequest;
use trophy_core::models::{
    CompressionPreset, Encoder, Resolution, MAX_DISCORD_LIMIT_MB, MIN_DISCORD_LIMIT_MB,
};
use trophy_core::paths::expand_tilde;
use trophy_core::pipewire::{self, AudioDevice};

use crate::app::{
    apply_text_backspace, apply_text_delete, apply_text_insert, apply_text_select_all,
    format_keybind_parts, status_banner_style, BannerKind, StatusBanner, TrophyApp,
};
use crate::theme;
use crate::views::appearance_section;
use crate::views::color_picker::ColorPickerState;
use crate::views::library::render_banner;
use crate::views::settings_search::{self, SettingsSearchState};
use crate::views::sidebar::encoder_display_name;

const REPLAY_LENGTH_OPTIONS: [u32; 4] = [15, 30, 60, 120];
const FPS_OPTIONS: [u32; 3] = [30, 60, 120];
const RESOLUTION_OPTIONS: [(Resolution, &str); 3] = [
    (Resolution::MonitorDefault, "Monitor Default"),
    (Resolution::Res1080p, "1920×1080"),
    (Resolution::Res720p, "1280×720"),
];
const ALL_ENCODERS: [Encoder; 4] = [
    Encoder::NvencH264,
    Encoder::NvencHevc,
    Encoder::NvencAv1,
    Encoder::X264,
];
const PRESET_OPTIONS: [(CompressionPreset, &str); 3] = [
    (CompressionPreset::Fast, "Fast"),
    (CompressionPreset::Balanced, "Balanced"),
    (CompressionPreset::Compact, "Compact"),
];

const DISCORD_LIMIT_OPTIONS: [(u32, &str); 4] = [
    (10, "10 MB"),
    (20, "20 MB"),
    (50, "50 MB"),
    (500, "500 MB"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsCategory {
    #[default]
    RecordingVideo,
    Audio,
    Keybinds,
    StorageExport,
    AppearanceSound,
}

impl SettingsCategory {
    pub const ALL: [SettingsCategory; 5] = [
        Self::RecordingVideo,
        Self::Audio,
        Self::Keybinds,
        Self::StorageExport,
        Self::AppearanceSound,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::RecordingVideo => "Recording & Video",
            Self::Audio => "Audio",
            Self::Keybinds => "Keybinds",
            Self::StorageExport => "Storage & Export",
            Self::AppearanceSound => "Appearance & Sound",
        }
    }

    pub fn subtitle(self) -> &'static str {
        match self {
            Self::RecordingVideo => {
                "Rolling replay buffer, capture resolution, and hardware encoders"
            }
            Self::Audio => "Independent PipeWire desktop and microphone audio tracks",
            Self::Keybinds => "Live Hyprland IPC global shortcuts",
            Self::StorageExport => "Background compression, auto-pruning, and Discord export limit",
            Self::AppearanceSound => "Themes, tonal surface shades, and save notification chimes",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsEscapeAction {
    CancelCapture,
    CloseSearch,
    ClosePicker,
    CloseDropdown,
    UnfocusInput,
    ExitToLibrary,
}

pub fn resolve_settings_escape(
    capturing_keybind: bool,
    search_open: bool,
    picker_open: bool,
    dropdown_open: bool,
    input_focused: bool,
) -> SettingsEscapeAction {
    if capturing_keybind {
        SettingsEscapeAction::CancelCapture
    } else if search_open {
        SettingsEscapeAction::CloseSearch
    } else if picker_open {
        SettingsEscapeAction::ClosePicker
    } else if dropdown_open {
        SettingsEscapeAction::CloseDropdown
    } else if input_focused {
        SettingsEscapeAction::UnfocusInput
    } else {
        SettingsEscapeAction::ExitToLibrary
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsDropdown {
    Resolution,
    Fps,
    Encoder,
    DiscordExportEncoder,
    DesktopAudio,
    MicAudio,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeybindTarget {
    SaveClip,
    ToggleReplay,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsInputField {
    ClipsDir,
    MaxStorageGb,
    MaxAgeDays,
    DiscordLimitMb,
    PresetSearch,
    PresetName,
}

impl SettingsInputField {
    fn is_text_field(self) -> bool {
        matches!(self, Self::ClipsDir | Self::PresetSearch | Self::PresetName)
    }
}

pub struct SettingsViewState {
    pub active_category: SettingsCategory,
    pub highlighted_setting_id: Option<&'static str>,
    pub(crate) highlight_generation: u64,
    pub search_palette: SettingsSearchState,
    pub encoders: Vec<EncoderAvailability>,
    pub desktop_sinks: Vec<AudioDevice>,
    pub mic_sources: Vec<AudioDevice>,
    pub hardware_loaded: bool,
    pub hardware_loading: bool,
    pub audio_probe_error: Option<String>,
    pub open_dropdown: Option<SettingsDropdown>,
    pub capturing_keybind: Option<KeybindTarget>,
    pub keybind_error: Option<String>,
    pub focused_input: Option<SettingsInputField>,
    pub input_selected_all: bool,
    pub clips_dir_draft: String,
    pub clips_dir_dirty: bool,
    pub max_gb_draft: String,
    pub max_days_draft: String,
    pub discord_mb_draft: String,
    pub preset_search_draft: String,
    pub preset_name_draft: String,
    pub preset_error: Option<String>,
    pub preset_scroll_handle: UniformListScrollHandle,
    pub color_picker: ColorPickerState,
    pub chime_volume_dragging: bool,
    pub chime_slider_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub sound_browse_busy: bool,
    pub sound_error: Option<String>,
    pub browse_busy: bool,
    pub save_error: Option<String>,
}

impl Default for SettingsViewState {
    fn default() -> Self {
        Self {
            active_category: SettingsCategory::default(),
            highlighted_setting_id: None,
            highlight_generation: 0,
            search_palette: SettingsSearchState::default(),
            encoders: Vec::new(),
            desktop_sinks: Vec::new(),
            mic_sources: Vec::new(),
            hardware_loaded: false,
            hardware_loading: false,
            audio_probe_error: None,
            open_dropdown: None,
            capturing_keybind: None,
            keybind_error: None,
            focused_input: None,
            input_selected_all: false,
            clips_dir_draft: String::new(),
            clips_dir_dirty: false,
            max_gb_draft: String::new(),
            max_days_draft: String::new(),
            discord_mb_draft: String::new(),
            preset_search_draft: String::new(),
            preset_name_draft: String::new(),
            preset_error: None,
            preset_scroll_handle: UniformListScrollHandle::new(),
            color_picker: ColorPickerState::default(),
            chime_volume_dragging: false,
            chime_slider_bounds: Rc::new(Cell::new(Bounds::default())),
            sound_browse_busy: false,
            sound_error: None,
            browse_busy: false,
            save_error: None,
        }
    }
}

impl SettingsViewState {
    pub fn sync_drafts_from_settings(&mut self, settings: &trophy_core::models::AppSettings) {
        if self.focused_input != Some(SettingsInputField::ClipsDir) && !self.clips_dir_dirty {
            self.clips_dir_draft = settings.clips_dir.clone();
        }
        if self.focused_input != Some(SettingsInputField::MaxStorageGb) {
            self.max_gb_draft = settings.max_unsaved_gb.to_string();
        }
        if self.focused_input != Some(SettingsInputField::MaxAgeDays) {
            self.max_days_draft = settings.max_unsaved_days.to_string();
        }
        if self.focused_input != Some(SettingsInputField::DiscordLimitMb) {
            self.discord_mb_draft = settings.discord_limit_mb.to_string();
        }
    }

    pub fn encoder_availability(&self, encoder: Encoder) -> Option<&EncoderAvailability> {
        self.encoders.iter().find(|entry| entry.encoder == encoder)
    }

    fn draft_mut(&mut self, field: SettingsInputField) -> &mut String {
        match field {
            SettingsInputField::ClipsDir => &mut self.clips_dir_draft,
            SettingsInputField::MaxStorageGb => &mut self.max_gb_draft,
            SettingsInputField::MaxAgeDays => &mut self.max_days_draft,
            SettingsInputField::DiscordLimitMb => &mut self.discord_mb_draft,
            SettingsInputField::PresetSearch => &mut self.preset_search_draft,
            SettingsInputField::PresetName => &mut self.preset_name_draft,
        }
    }
}

/// Converts a GPUI key event's modifiers and key string into a canonical combo string
/// accepted by `trophy_core::hyprland::parse_keybind`.
///
/// Returns `None` for empty keys, lock keys, or modifier-only presses.
pub fn format_captured_keystroke(modifiers: &Modifiers, key: &str) -> Option<String> {
    let trimmed = key.trim();
    if trimmed.is_empty() || is_non_bindable_key(trimmed) {
        return None;
    }

    let key_token = if trimmed == "+" { "plus" } else { trimmed };

    let mut parts = Vec::with_capacity(5);
    if modifiers.platform {
        parts.push("Super");
    }
    if modifiers.control {
        parts.push("Ctrl");
    }
    if modifiers.alt {
        parts.push("Alt");
    }
    if modifiers.shift {
        parts.push("Shift");
    }
    parts.push(key_token);

    let candidate = parts.join("+");
    parse_keybind(&candidate)
        .ok()
        .map(|kb| kb.format_display())
}

fn is_non_bindable_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    if lower.starts_with("dead_") {
        return true;
    }
    matches!(
        lower.as_str(),
        "ctrl"
            | "control"
            | "lctrl"
            | "rctrl"
            | "control_l"
            | "control_r"
            | "shift"
            | "lshift"
            | "rshift"
            | "shift_l"
            | "shift_r"
            | "shift_lock"
            | "alt"
            | "lalt"
            | "ralt"
            | "alt_l"
            | "alt_r"
            | "meta"
            | "meta_l"
            | "meta_r"
            | "super"
            | "super_l"
            | "super_r"
            | "hyper_l"
            | "hyper_r"
            | "platform"
            | "win"
            | "windows"
            | "cmd"
            | "mod1"
            | "mod2"
            | "mod3"
            | "mod4"
            | "mod5"
            | "iso_level3_shift"
            | "iso_level5_shift"
            | "iso_next_group"
            | "iso_prev_group"
            | "mode_switch"
            | "caps_lock"
            | "capslock"
            | "num_lock"
            | "numlock"
            | "scroll_lock"
            | "scrolllock"
            | "fn"
            | "function"
    )
}

pub fn select_category(
    app: &mut TrophyApp,
    category: SettingsCategory,
    cx: &mut Context<TrophyApp>,
) {
    commit_pending_if_focused(app, cx);
    app.settings_state.open_dropdown = None;
    app.settings_state.capturing_keybind = None;
    app.settings_state.keybind_error = None;
    app.settings_state.color_picker.close();
    app.settings_state.chime_volume_dragging = false;
    app.settings_state.search_palette.close();
    app.settings_state.highlighted_setting_id = None;
    app.settings_state.highlight_generation =
        app.settings_state.highlight_generation.wrapping_add(1);
    app.settings_state.active_category = category;
    cx.notify();
}

pub fn on_enter_settings(app: &mut TrophyApp, cx: &mut Context<TrophyApp>) {
    app.settings_state.open_dropdown = None;
    app.settings_state.capturing_keybind = None;
    app.settings_state.keybind_error = None;
    app.settings_state.color_picker.close();
    app.settings_state.chime_volume_dragging = false;
    app.settings_state.search_palette.close();
    app.settings_state.focused_input = None;
    app.settings_state.input_selected_all = false;
    app.settings_state.highlighted_setting_id = None;
    app.settings_state.highlight_generation =
        app.settings_state.highlight_generation.wrapping_add(1);
    app.settings_state.clips_dir_dirty = false;
    app.settings_state.sync_drafts_from_settings(&app.settings);

    if !app.settings_state.hardware_loaded && !app.settings_state.hardware_loading {
        refresh_hardware_info(app, cx);
    }
}

pub fn on_leave_settings(app: &mut TrophyApp, cx: &mut Context<TrophyApp>) {
    app.settings_state.open_dropdown = None;
    app.settings_state.capturing_keybind = None;
    app.settings_state.color_picker.close();
    app.settings_state.chime_volume_dragging = false;
    app.settings_state.search_palette.close();
    app.settings_state.focused_input = None;
    app.settings_state.input_selected_all = false;
    app.settings_state.highlighted_setting_id = None;
    app.settings_state.highlight_generation =
        app.settings_state.highlight_generation.wrapping_add(1);
    commit_all_drafts(app, cx);
}

pub fn commit_drafts_on_close(app: &mut TrophyApp) {
    let mut changed = false;
    if app.settings_state.clips_dir_dirty {
        let trimmed = app.settings_state.clips_dir_draft.trim();
        if !trimmed.is_empty() && trimmed != app.settings.clips_dir {
            app.settings.clips_dir = trimmed.to_string();
            changed = true;
        }
        app.settings_state.clips_dir_dirty = false;
    }
    if let Ok(gb) = app.settings_state.max_gb_draft.trim().parse::<u64>() {
        if gb != app.settings.max_unsaved_gb {
            app.settings.max_unsaved_gb = gb;
            changed = true;
        }
    }
    if let Ok(days) = app.settings_state.max_days_draft.trim().parse::<u32>() {
        if days != app.settings.max_unsaved_days {
            app.settings.max_unsaved_days = days;
            changed = true;
        }
    }
    if let Some(mb) = parse_discord_limit(&app.settings_state.discord_mb_draft) {
        if mb != app.settings.discord_limit_mb {
            app.settings.discord_limit_mb = mb;
            changed = true;
        }
    }
    if changed && app.db.save_settings(&app.settings).is_ok() {
        if let Some(client) = app.daemon.as_ref() {
            let _ = client.send(DaemonRequest::ReloadSettings);
        }
    }
}

pub fn refresh_hardware_info(app: &mut TrophyApp, cx: &mut Context<TrophyApp>) {
    if app.settings_state.hardware_loading {
        return;
    }
    app.settings_state.hardware_loading = true;
    app.settings_state.audio_probe_error = None;
    cx.notify();

    let bg = cx.background_executor().clone();
    cx.spawn(async move |this, cx| {
        let (encoders, sinks_res, sources_res) = bg
            .spawn(async move {
                let encoders = encoder_probe::probe_available_encoders();
                let sinks = pipewire::list_desktop_sinks();
                let sources = pipewire::list_mic_sources();
                (encoders, sinks, sources)
            })
            .await;

        let _ = this.update(cx, |app, cx| {
            app.settings_state.encoders = encoders;
            let mut errors = Vec::new();
            match sinks_res {
                Ok(sinks) => app.settings_state.desktop_sinks = sinks,
                Err(err) => {
                    app.settings_state.desktop_sinks.clear();
                    errors.push(format!("sinks: {err}"));
                }
            }
            match sources_res {
                Ok(sources) => app.settings_state.mic_sources = sources,
                Err(err) => {
                    app.settings_state.mic_sources.clear();
                    errors.push(format!("sources: {err}"));
                }
            }
            app.settings_state.audio_probe_error = if errors.is_empty() {
                None
            } else {
                Some(format!("Audio device discovery failed ({})", errors.join("; ")))
            };
            app.settings_state.hardware_loaded = true;
            app.settings_state.hardware_loading = false;
            cx.notify();
        });
    })
    .detach();
}

pub(crate) fn persist_settings(app: &mut TrophyApp, cx: &mut Context<TrophyApp>) {
    match app.db.save_settings(&app.settings) {
        Ok(()) => {
            app.settings_state.save_error = None;
            app.send_daemon_request(DaemonRequest::ReloadSettings, cx);
        }
        Err(err) => {
            let msg = format!("Failed to save settings: {err}");
            app.settings_state.save_error = Some(msg.clone());
            app.status_banner = Some(StatusBanner::error(msg));
        }
    }
    cx.notify();
}

fn commit_input_field(
    app: &mut TrophyApp,
    field: SettingsInputField,
    cx: &mut Context<TrophyApp>,
) {
    match field {
        SettingsInputField::ClipsDir => {
            let trimmed = app.settings_state.clips_dir_draft.trim().to_string();
            if trimmed.is_empty() {
                app.settings_state.clips_dir_draft = app.settings.clips_dir.clone();
                app.settings_state.clips_dir_dirty = false;
                cx.notify();
                return;
            }
            let changed = trimmed != app.settings.clips_dir;
            app.settings_state.clips_dir_draft = trimmed.clone();
            app.settings_state.clips_dir_dirty = false;
            if changed {
                app.settings.clips_dir = trimmed;
                persist_settings(app, cx);
            } else {
                cx.notify();
            }
        }
        SettingsInputField::MaxStorageGb => {
            let raw = app.settings_state.max_gb_draft.trim().to_string();
            let parsed = if raw.is_empty() {
                Some(0)
            } else {
                raw.parse::<u64>().ok()
            };
            match parsed {
                Some(val) => {
                    app.settings_state.max_gb_draft = val.to_string();
                    if val != app.settings.max_unsaved_gb {
                        app.settings.max_unsaved_gb = val;
                        persist_settings(app, cx);
                    } else {
                        cx.notify();
                    }
                }
                None => {
                    app.settings_state.max_gb_draft = app.settings.max_unsaved_gb.to_string();
                    cx.notify();
                }
            }
        }
        SettingsInputField::MaxAgeDays => {
            let raw = app.settings_state.max_days_draft.trim().to_string();
            let parsed = if raw.is_empty() {
                Some(0)
            } else {
                raw.parse::<u32>().ok()
            };
            match parsed {
                Some(val) => {
                    app.settings_state.max_days_draft = val.to_string();
                    if val != app.settings.max_unsaved_days {
                        app.settings.max_unsaved_days = val;
                        persist_settings(app, cx);
                    } else {
                        cx.notify();
                    }
                }
                None => {
                    app.settings_state.max_days_draft = app.settings.max_unsaved_days.to_string();
                    cx.notify();
                }
            }
        }
        SettingsInputField::DiscordLimitMb => {
            match parse_discord_limit(&app.settings_state.discord_mb_draft) {
                Some(mb) => set_discord_limit(app, mb, cx),
                None => {
                    app.settings_state.discord_mb_draft =
                        app.settings.discord_limit_mb.to_string();
                    cx.notify();
                }
            }
        }
        SettingsInputField::PresetSearch | SettingsInputField::PresetName => {
            cx.notify();
        }
    }
}

/// Parses a typed size limit, clamping it to the supported range.
/// Empty or non-numeric input returns `None` so the previous value is kept.
fn parse_discord_limit(raw: &str) -> Option<u32> {
    raw.trim()
        .parse::<u32>()
        .ok()
        .map(|mb| mb.clamp(MIN_DISCORD_LIMIT_MB, MAX_DISCORD_LIMIT_MB))
}

fn set_discord_limit(app: &mut TrophyApp, mb: u32, cx: &mut Context<TrophyApp>) {
    let mb = mb.clamp(MIN_DISCORD_LIMIT_MB, MAX_DISCORD_LIMIT_MB);
    app.settings_state.discord_mb_draft = mb.to_string();
    if mb != app.settings.discord_limit_mb {
        app.settings.discord_limit_mb = mb;
        persist_settings(app, cx);
    } else {
        cx.notify();
    }
}

fn commit_all_drafts(app: &mut TrophyApp, cx: &mut Context<TrophyApp>) {
    let mut changed = false;
    if app.settings_state.clips_dir_dirty {
        let trimmed = app.settings_state.clips_dir_draft.trim().to_string();
        if !trimmed.is_empty() && trimmed != app.settings.clips_dir {
            app.settings.clips_dir = trimmed.clone();
            app.settings_state.clips_dir_draft = trimmed;
            changed = true;
        } else {
            app.settings_state.clips_dir_draft = app.settings.clips_dir.clone();
        }
        app.settings_state.clips_dir_dirty = false;
    }
    if let Ok(gb) = app.settings_state.max_gb_draft.trim().parse::<u64>() {
        if gb != app.settings.max_unsaved_gb {
            app.settings.max_unsaved_gb = gb;
            changed = true;
        }
    } else {
        app.settings_state.max_gb_draft = app.settings.max_unsaved_gb.to_string();
    }
    if let Ok(days) = app.settings_state.max_days_draft.trim().parse::<u32>() {
        if days != app.settings.max_unsaved_days {
            app.settings.max_unsaved_days = days;
            changed = true;
        }
    } else {
        app.settings_state.max_days_draft = app.settings.max_unsaved_days.to_string();
    }
    if let Some(mb) = parse_discord_limit(&app.settings_state.discord_mb_draft) {
        if mb != app.settings.discord_limit_mb {
            app.settings.discord_limit_mb = mb;
            changed = true;
        }
        app.settings_state.discord_mb_draft = mb.to_string();
    } else {
        app.settings_state.discord_mb_draft = app.settings.discord_limit_mb.to_string();
    }
    if changed {
        persist_settings(app, cx);
    }
}

/// Validates assigning `value` to `target` without colliding with the opposite keybind slot.
///
/// Empty/whitespace strings are allowed and returned as `""` (clearing the binding).
pub fn validate_keybind_assignment(
    target: KeybindTarget,
    value: &str,
    current_save: &str,
    current_toggle: &str,
) -> Result<String, String> {
    if value.trim().is_empty() {
        return Ok(String::new());
    }

    let parsed = parse_keybind(value)
        .map_err(|err| format!("Invalid keybind: {err}"))?;
    let (other_raw, other_label) = match target {
        KeybindTarget::SaveClip => (current_toggle, "Toggle Replay On / Off"),
        KeybindTarget::ToggleReplay => (current_save, "Save Replay Clip"),
    };

    if !other_raw.trim().is_empty() {
        if let Ok(other_parsed) = parse_keybind(other_raw) {
            if parsed == other_parsed {
                return Err(format!(
                    "{} is already assigned to {other_label}.",
                    parsed.format_display()
                ));
            }
        }
    }

    Ok(parsed.format_display())
}

fn set_keybind(app: &mut TrophyApp, target: KeybindTarget, value: String, cx: &mut Context<TrophyApp>) {
    match validate_keybind_assignment(
        target,
        &value,
        &app.settings.save_clip_keybind,
        &app.settings.toggle_replay_keybind,
    ) {
        Ok(canonical) => {
            match target {
                KeybindTarget::SaveClip => app.settings.save_clip_keybind = canonical,
                KeybindTarget::ToggleReplay => app.settings.toggle_replay_keybind = canonical,
            }
            app.settings_state.capturing_keybind = None;
            app.settings_state.keybind_error = None;
            persist_settings(app, cx);
        }
        Err(message) => {
            app.settings_state.capturing_keybind = None;
            app.settings_state.keybind_error = Some(message);
            cx.notify();
        }
    }
}

fn open_clips_dir_picker(app: &mut TrophyApp, cx: &mut Context<TrophyApp>) {
    if app.settings_state.browse_busy {
        return;
    }
    app.settings_state.browse_busy = true;
    app.settings_state.open_dropdown = None;
    let initial_dir: PathBuf = expand_tilde(&app.settings.clips_dir);
    cx.notify();

    let bg = cx.background_executor().clone();
    cx.spawn(async move |this, cx| {
        let picked = bg
            .spawn(async move {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .ok()?;
                rt.block_on(async move {
                    let mut dialog = rfd::AsyncFileDialog::new().set_title("Select Clips Directory");
                    if initial_dir.is_dir() {
                        dialog = dialog.set_directory(&initial_dir);
                    }
                    dialog.pick_folder().await.map(|handle| handle.path().to_path_buf())
                })
            })
            .await;

        let _ = this.update(cx, |app, cx| {
            app.settings_state.browse_busy = false;
            if let Some(path) = picked {
                let path_str = path.to_string_lossy().into_owned();
                app.settings_state.clips_dir_draft = path_str.clone();
                app.settings_state.clips_dir_dirty = false;
                if app.settings.clips_dir != path_str {
                    app.settings.clips_dir = path_str;
                    persist_settings(app, cx);
                    return;
                }
            }
            cx.notify();
        });
    })
    .detach();
}

fn reset_input_draft(app: &mut TrophyApp, field: SettingsInputField) {
    match field {
        SettingsInputField::ClipsDir => {
            app.settings_state.clips_dir_draft = app.settings.clips_dir.clone();
            app.settings_state.clips_dir_dirty = false;
        }
        SettingsInputField::MaxStorageGb => {
            app.settings_state.max_gb_draft = app.settings.max_unsaved_gb.to_string();
        }
        SettingsInputField::MaxAgeDays => {
            app.settings_state.max_days_draft = app.settings.max_unsaved_days.to_string();
        }
        SettingsInputField::DiscordLimitMb => {
            app.settings_state.discord_mb_draft = app.settings.discord_limit_mb.to_string();
        }
        SettingsInputField::PresetSearch => {
            app.settings_state.preset_search_draft.clear();
            appearance_section::reset_preset_scroll(&app.settings_state.preset_scroll_handle);
        }
        SettingsInputField::PresetName => {
            app.settings_state.preset_name_draft.clear();
            app.settings_state.preset_error = None;
        }
    }
}

pub fn handle_key_down(
    app: &mut TrophyApp,
    event: &KeyDownEvent,
    cx: &mut Context<TrophyApp>,
) -> bool {
    let ks = &event.keystroke;

    // 1. Escape unwinds active overlays/inputs in strict priority order.
    let escape_allowed = if app.settings_state.capturing_keybind.is_some() {
        !ks.modifiers.modified()
    } else {
        !ks.modifiers.control && !ks.modifiers.alt && !ks.modifiers.platform
    };
    if ks.key == "escape" && escape_allowed {
        match resolve_settings_escape(
            app.settings_state.capturing_keybind.is_some(),
            app.settings_state.search_palette.open,
            app.settings_state.color_picker.open.is_some(),
            app.settings_state.open_dropdown.is_some(),
            app.settings_state.focused_input.is_some(),
        ) {
            SettingsEscapeAction::CancelCapture => {
                app.settings_state.capturing_keybind = None;
                app.settings_state.keybind_error = None;
                cx.notify();
                return true;
            }
            SettingsEscapeAction::CloseSearch => {
                app.settings_state.search_palette.close();
                cx.notify();
                return true;
            }
            SettingsEscapeAction::ClosePicker => {
                app.settings_state.color_picker.close();
                cx.notify();
                return true;
            }
            SettingsEscapeAction::CloseDropdown => {
                app.settings_state.open_dropdown = None;
                cx.notify();
                return true;
            }
            SettingsEscapeAction::UnfocusInput => {
                if let Some(field) = app.settings_state.focused_input.take() {
                    app.settings_state.input_selected_all = false;
                    reset_input_draft(app, field);
                }
                cx.notify();
                return true;
            }
            SettingsEscapeAction::ExitToLibrary => {
                return false;
            }
        }
    }

    // 2. Keybind click-to-capture mode consumes all other keys.
    if let Some(target) = app.settings_state.capturing_keybind {
        match format_captured_keystroke(&ks.modifiers, &ks.key) {
            Some(combo) => {
                set_keybind(app, target, combo, cx);
            }
            None => {
                if !is_non_bindable_key(&ks.key) {
                    app.settings_state.keybind_error = Some(
                        "Unsupported key combination. Try e.g. Alt+F10 or Ctrl+Shift+F9.".to_string(),
                    );
                } else {
                    app.settings_state.keybind_error =
                        Some("Press a non-modifier key along with your modifiers.".to_string());
                }
                cx.notify();
            }
        }
        return true;
    }

    // 2.2. Global Settings Quick Search toggle (Ctrl+K), deliberately AFTER keybind capture
    //      so Hyprland keybind capture can still bind Ctrl+K.
    if settings_search::should_toggle_quick_search(false, ks) {
        settings_search::toggle_quick_search(app, cx);
        return true;
    }

    // 2.3. Open Quick Search palette consumes all remaining keystrokes.
    if app.settings_state.search_palette.open {
        settings_search::handle_palette_key_down(app, event, cx);
        return true;
    }

    // 2.5. Color picker popover text inputs / Enter commit.
    if should_route_key_to_color_picker(
        app.settings_state.color_picker.open.is_some(),
        app.settings_state.color_picker.focused_input.is_some(),
        app.settings_state.focused_input.is_some(),
        ks.key.as_str(),
    ) {
        if let Some(update) = app.settings_state.color_picker.handle_key_down(event, cx) {
            appearance_section::apply_color_picker_update(app, update, cx);
        }
        return true;
    }

    // 3. Focused text/numeric inputs.
    let Some(field) = app.settings_state.focused_input else {
        return false;
    };

    let has_ctrl = ks.modifiers.control && !ks.modifiers.alt && !ks.modifiers.platform;
    let is_text = field.is_text_field();

    match ks.key.as_str() {
        "enter" => {
            app.settings_state.focused_input = None;
            app.settings_state.input_selected_all = false;
            if field == SettingsInputField::PresetName {
                appearance_section::save_custom_preset_from_draft(app, cx);
            } else {
                commit_input_field(app, field, cx);
            }
        }
        "a" if has_ctrl => {
            let mut selected = app.settings_state.input_selected_all;
            let non_empty = !app.settings_state.draft_mut(field).is_empty();
            apply_text_select_all(if non_empty { "x" } else { "" }, &mut selected);
            app.settings_state.input_selected_all = selected;
            cx.notify();
        }
        "c" if has_ctrl => {
            if app.settings_state.input_selected_all {
                let text = app.settings_state.draft_mut(field).clone();
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
            }
        }
        "x" if has_ctrl => {
            if app.settings_state.input_selected_all {
                let text = app.settings_state.draft_mut(field).clone();
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                let mut selected = app.settings_state.input_selected_all;
                if apply_text_backspace(app.settings_state.draft_mut(field), &mut selected) {
                    on_settings_field_edited(app, field);
                }
                app.settings_state.input_selected_all = selected;
                cx.notify();
            }
        }
        "left" | "right" | "home" | "end"
            if !ks.modifiers.control && !ks.modifiers.alt && !ks.modifiers.platform =>
        {
            if app.settings_state.input_selected_all {
                app.settings_state.input_selected_all = false;
                cx.notify();
            }
        }
        "backspace" => {
            let was_selected = app.settings_state.input_selected_all;
            let mut selected = app.settings_state.input_selected_all;
            let changed = apply_text_backspace(app.settings_state.draft_mut(field), &mut selected);
            app.settings_state.input_selected_all = selected;
            if changed {
                on_settings_field_edited(app, field);
            }
            if changed || was_selected {
                cx.notify();
            }
        }
        "delete" => {
            let was_selected = app.settings_state.input_selected_all;
            let mut selected = app.settings_state.input_selected_all;
            let changed = apply_text_delete(app.settings_state.draft_mut(field), &mut selected);
            app.settings_state.input_selected_all = selected;
            if changed {
                on_settings_field_edited(app, field);
            }
            if changed || was_selected {
                cx.notify();
            }
        }
        "space" if is_text && !ks.modifiers.control && !ks.modifiers.alt && !ks.modifiers.platform => {
            let mut selected = app.settings_state.input_selected_all;
            apply_text_insert(app.settings_state.draft_mut(field), &mut selected, " ");
            app.settings_state.input_selected_all = selected;
            on_settings_field_edited(app, field);
            cx.notify();
        }
        "v" if has_ctrl => {
            if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                let cleaned: String = if is_text {
                    text.replace(['\r', '\n'], "")
                } else {
                    text.chars().filter(|c| c.is_ascii_digit()).collect()
                };
                if !cleaned.is_empty() {
                    if is_text {
                        let mut selected = app.settings_state.input_selected_all;
                        apply_text_insert(
                            app.settings_state.draft_mut(field),
                            &mut selected,
                            &cleaned,
                        );
                        app.settings_state.input_selected_all = selected;
                        on_settings_field_edited(app, field);
                    } else {
                        let mut selected = app.settings_state.input_selected_all;
                        let draft = app.settings_state.draft_mut(field);
                        if selected {
                            draft.clear();
                            selected = false;
                        }
                        let remaining = 6usize.saturating_sub(draft.len());
                        if remaining > 0 {
                            let slice: String = cleaned.chars().take(remaining).collect();
                            draft.push_str(&slice);
                        }
                        app.settings_state.input_selected_all = selected;
                    }
                    cx.notify();
                }
            }
        }
        _ => {
            if ks.modifiers.control || ks.modifiers.alt || ks.modifiers.platform {
                return false;
            }
            let raw_text = ks
                .key_char
                .as_deref()
                .filter(|s| !s.is_empty() && s.chars().all(|c| !c.is_control()))
                .or_else(|| (ks.key.len() == 1).then_some(ks.key.as_str()));
            if let Some(ch) = raw_text {
                if is_text {
                    let mut selected = app.settings_state.input_selected_all;
                    apply_text_insert(app.settings_state.draft_mut(field), &mut selected, ch);
                    app.settings_state.input_selected_all = selected;
                    on_settings_field_edited(app, field);
                    cx.notify();
                } else if ch.chars().all(|c| c.is_ascii_digit()) {
                    let mut selected = app.settings_state.input_selected_all;
                    let draft = app.settings_state.draft_mut(field);
                    if selected {
                        draft.clear();
                        selected = false;
                    }
                    let remaining = 6usize.saturating_sub(draft.len());
                    if remaining > 0 {
                        let slice: String = ch.chars().take(remaining).collect();
                        draft.push_str(&slice);
                    }
                    app.settings_state.input_selected_all = selected;
                    cx.notify();
                }
            }
        }
    }
    true
}

pub(crate) fn should_route_key_to_color_picker(
    picker_open: bool,
    picker_input_focused: bool,
    settings_input_focused: bool,
    key: &str,
) -> bool {
    picker_open && !settings_input_focused && (picker_input_focused || key == "enter")
}

fn on_settings_field_edited(app: &mut TrophyApp, field: SettingsInputField) {
    match field {
        SettingsInputField::ClipsDir => app.settings_state.clips_dir_dirty = true,
        SettingsInputField::PresetSearch => {
            appearance_section::reset_preset_scroll(&app.settings_state.preset_scroll_handle);
        }
        SettingsInputField::PresetName => app.settings_state.preset_error = None,
        SettingsInputField::MaxStorageGb
        | SettingsInputField::MaxAgeDays
        | SettingsInputField::DiscordLimitMb => {}
    }
}

pub fn render_settings(
    app: &TrophyApp,
    _window: &mut Window,
    cx: &mut Context<TrophyApp>,
) -> AnyElement {
    let p = theme::active();
    let canvas_ink = p.canvas_ink();
    let status_banner_is_error = app
        .status_banner
        .as_ref()
        .is_some_and(|banner| banner.kind == BannerKind::Error);
    let (status_pill_color, status_pill_text) = if let Some(err) = &app.settings_state.save_error {
        (theme::DANGER_RED, gpui::SharedString::from(err.clone()))
    } else if app.settings_state.keybind_error.is_some() {
        (
            theme::DANGER_RED,
            gpui::SharedString::new_static("Keybind change not saved"),
        )
    } else if status_banner_is_error {
        (
            theme::DANGER_RED,
            gpui::SharedString::new_static("Daemon error — see banner"),
        )
    } else {
        (
            theme::SUCCESS_GREEN,
            gpui::SharedString::new_static("Changes saved automatically"),
        )
    };

    let active_category = app.settings_state.active_category;
    let active_cards: Vec<AnyElement> = match active_category {
        SettingsCategory::RecordingVideo => vec![
            render_replay_capture_card(app, cx),
            render_video_encoding_card(app, cx),
        ],
        SettingsCategory::Audio => vec![render_audio_card(app, cx)],
        SettingsCategory::Keybinds => vec![render_keybinds_card(app, cx)],
        SettingsCategory::StorageExport => vec![
            render_compression_card(app, cx),
            render_discord_export_card(app, cx),
        ],
        SettingsCategory::AppearanceSound => {
            vec![appearance_section::render_appearance_and_sound(app, cx)]
        }
    };
    let picker_open = app.settings_state.color_picker.open.is_some();
    let search_open = app.settings_state.search_palette.open;

    div()
        .id("settings-root")
        .relative()
        .flex_1()
        .h_full()
        .min_w_0()
        .flex()
        .flex_col()
        .bg(theme::color(p.bg_canvas))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, _, cx| {
                let had_dropdown = this.settings_state.open_dropdown.take().is_some();
                let had_picker = this.settings_state.color_picker.open.is_some();
                if had_picker {
                    this.settings_state.color_picker.close();
                }
                let had_focus = this.settings_state.focused_input.is_some();
                if had_focus {
                    commit_pending_if_focused(this, cx);
                } else if had_dropdown || had_picker {
                    cx.notify();
                }
            }),
        )
        // Preflight missing-dependencies banner
        .when_some(app.preflight_banner.as_deref(), |el, banner| {
            el.child(render_banner(
                "settings-preflight-banner",
                theme::DANGER_RED,
                theme::DANGER_RED,
                "Missing dependencies",
                banner,
                None,
            ))
        })
        // Transient notice / daemon error banner (including KeybindError)
        .when_some(app.status_banner.as_ref(), |el, banner| {
            let (bg_accent, text_accent, title) = status_banner_style(banner.kind);
            el.child(render_banner(
                "settings-status-banner",
                bg_accent,
                text_accent,
                title,
                &banner.message,
                Some(Box::new(cx.listener(|this, _, _, cx| {
                    this.status_banner = None;
                    cx.notify();
                }))),
            ))
        })
        // Top header bar (56px, matching Library & Player)
        .child(
            div()
                .flex_none()
                .h(px(56.0))
                .px_6()
                .border_b_1()
                .border_color(theme::color(p.border_shell))
                .bg(theme::color(p.bg_canvas))
                .flex()
                .items_center()
                .justify_between()
                .gap_4()
                .child(
                    div()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .justify_center()
                        .gap_0p5()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .text_size(px(14.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme::color(canvas_ink.secondary))
                                        .child("Settings"),
                                )
                                .child(
                                    div()
                                        .text_size(px(14.0))
                                        .text_color(theme::color(canvas_ink.muted))
                                        .child("/"),
                                )
                                .child(
                                    div()
                                        .text_size(px(15.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme::color(canvas_ink.primary))
                                        .child(active_category.label()),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(theme::color(canvas_ink.secondary))
                                .text_ellipsis()
                                .child(active_category.subtitle()),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(settings_search::render_search_trigger_pill(cx))
                        .child({
                            let status_pill_bg =
                                theme::blend_over(status_pill_color, p.bg_canvas, 0.14);
                            let status_pill_text_color =
                                theme::status_text_on(status_pill_color, status_pill_bg);
                            div()
                                .id("settings-autosave-pill")
                                .px_3()
                                .py_1()
                                .rounded_full()
                                .bg(theme::with_alpha(status_pill_color, 0.14))
                                .border_1()
                                .border_color(theme::with_alpha(status_pill_color, 0.45))
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .size(px(7.0))
                                        .rounded_full()
                                        .bg(theme::color(status_pill_color)),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme::color(status_pill_text_color))
                                        .child(status_pill_text),
                                )
                        }),
                ),
        )
        // Centered single-column scrollable layout (max 880px)
        .child(
            div()
                .id("settings-scroll")
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_y_scroll()
                .p_6()
                .child(
                    div()
                        .mx_auto()
                        .w_full()
                        .max_w(px(880.0))
                        .flex()
                        .flex_col()
                        .gap_5()
                        .children(active_cards),
                ),
        )
        .when(picker_open, |el| {
            el.child(
                deferred(
                    div()
                        .absolute()
                        .top(px(72.0))
                        .right(px(24.0))
                        .occlude()
                        .child(appearance_section::render_color_picker_overlay(app, cx)),
                )
                .with_priority(2),
            )
        })
        .when(search_open, |el| {
            el.child(
                deferred(
                    div()
                        .absolute()
                        .inset_0()
                        .occlude()
                        .child(settings_search::render_quick_search_modal(
                            &app.settings_state.search_palette,
                            cx,
                        )),
                )
                .with_priority(3),
            )
        })
        .into_any_element()
}

fn render_replay_capture_card(app: &TrophyApp, cx: &mut Context<TrophyApp>) -> AnyElement {
    let p = theme::active();
    let replay_len = app.settings.replay_length_secs;
    let resolution = app.settings.resolution;
    let resolution_label = RESOLUTION_OPTIONS
        .iter()
        .find(|(res, _)| *res == resolution)
        .map(|(_, label)| *label)
        .unwrap_or("Monitor Default");
    let fps = app.settings.fps;

    let res_open = app.settings_state.open_dropdown == Some(SettingsDropdown::Resolution);
    let fps_open = app.settings_state.open_dropdown == Some(SettingsDropdown::Fps);

    let card_hl = is_highlighted(
        app,
        &[
            "replay-buffer-length",
            "resolution",
            "fps",
            "start-replay-on-launch",
        ],
    );

    highlight_card(
        settings_card(
            "Replay Buffer & Capture",
            "Rolling replay buffer and capture resolution settings",
        ),
        card_hl,
    )
    // Replay Buffer Length
    .child(
        highlight_section(
            field_group("Replay Buffer Length").child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .children(REPLAY_LENGTH_OPTIONS.into_iter().map(|secs| {
                        let active = replay_len == secs;
                        segmented_button(
                            format!("replay-len-{secs}"),
                            format!("{secs}s"),
                            active,
                            cx.listener(move |this, _, _, cx| {
                                commit_pending_if_focused(this, cx);
                                this.settings_state.open_dropdown = None;
                                if this.settings.replay_length_secs != secs {
                                    this.settings.replay_length_secs = secs;
                                    persist_settings(this, cx);
                                }
                            }),
                        )
                    })),
            ),
            is_highlighted(app, &["replay-buffer-length"]),
        ),
    )
    // Resolution + FPS
    .child(
        div()
            .flex()
            .items_start()
            .gap_3()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        highlight_section(
                            field_group("Resolution")
                                .child(render_dropdown(
                                    "settings-resolution-btn",
                                    resolution_label,
                                    res_open,
                                    cx.listener(|this, _, _, cx| {
                                        cx.stop_propagation();
                                        toggle_dropdown(this, SettingsDropdown::Resolution, cx);
                                    }),
                                    || {
                                        div()
                                            .absolute()
                                            .top(px(38.0))
                                            .left_0()
                                            .occlude()
                                            .w_full()
                                            .min_w(px(180.0))
                                            .py_1()
                                            .rounded(px(6.0))
                                            .bg(theme::color(p.bg_card))
                                            .border_1()
                                            .border_color(theme::color(p.border_control))
                                            .shadow_lg()
                                            .flex()
                                            .flex_col()
                                            .children(RESOLUTION_OPTIONS.into_iter().map(
                                                |(opt, label)| {
                                                    dropdown_item(
                                                        format!("res-opt-{}", opt.as_str()),
                                                        label,
                                                        None,
                                                        opt == resolution,
                                                        cx.listener(move |this, _, _, cx| {
                                                            cx.stop_propagation();
                                                            this.settings_state.open_dropdown = None;
                                                            if this.settings.resolution != opt {
                                                                this.settings.resolution = opt;
                                                                persist_settings(this, cx);
                                                            } else {
                                                                cx.notify();
                                                            }
                                                        }),
                                                    )
                                                },
                                            ))
                                            .into_any_element()
                                    },
                                ))
                                .child(field_hint("Scales at capture time via GSR -s")),
                            is_highlighted(app, &["resolution"]),
                        ),
                    ),
            )
            .child(
                div()
                    .w(px(120.0))
                    .flex_none()
                    .child(
                        highlight_section(
                            field_group("FPS").child(render_dropdown(
                                "settings-fps-btn",
                                &format!("{fps} FPS"),
                                fps_open,
                                cx.listener(|this, _, _, cx| {
                                    cx.stop_propagation();
                                    toggle_dropdown(this, SettingsDropdown::Fps, cx);
                                }),
                                || {
                                    div()
                                        .absolute()
                                        .top(px(38.0))
                                        .right_0()
                                        .occlude()
                                        .w_full()
                                        .min_w(px(120.0))
                                        .py_1()
                                        .rounded(px(6.0))
                                        .bg(theme::color(p.bg_card))
                                        .border_1()
                                        .border_color(theme::color(p.border_control))
                                        .shadow_lg()
                                        .flex()
                                        .flex_col()
                                        .children(FPS_OPTIONS.into_iter().map(|opt| {
                                            dropdown_item(
                                                format!("fps-opt-{opt}"),
                                                &format!("{opt} FPS"),
                                                None,
                                                opt == fps,
                                                cx.listener(move |this, _, _, cx| {
                                                    cx.stop_propagation();
                                                    this.settings_state.open_dropdown = None;
                                                    if this.settings.fps != opt {
                                                        this.settings.fps = opt;
                                                        persist_settings(this, cx);
                                                    } else {
                                                        cx.notify();
                                                    }
                                                }),
                                            )
                                        }))
                                        .into_any_element()
                                },
                            )),
                            is_highlighted(app, &["fps"]),
                        ),
                    ),
            ),
    )
    .child(card_divider())
    // Start replay on launch toggle
    .child(highlight_section(
        div().child(toggle_row(
            "toggle-start-on-launch",
            "Start replay automatically on launch",
            "Keep OFF to minimize idle GPU power draw",
            app.settings.start_replay_on_launch,
            cx.listener(|this, _, _, cx| {
                commit_pending_if_focused(this, cx);
                this.settings.start_replay_on_launch = !this.settings.start_replay_on_launch;
                persist_settings(this, cx);
            }),
        )),
        is_highlighted(app, &["start-replay-on-launch"]),
    ))
    .into_any_element()
}

fn render_video_encoding_card(app: &TrophyApp, cx: &mut Context<TrophyApp>) -> AnyElement {
    let p = theme::active();
    let selected_encoder = app.settings.encoder;
    let encoder_label = encoder_display_name(selected_encoder);
    let selected_encoder_warning = app
        .settings_state
        .encoder_availability(selected_encoder)
        .and_then(|entry| (!entry.available).then_some(entry.reason.as_deref()).flatten());

    let selected_discord_encoder = app.settings.discord_export_encoder;
    let discord_encoder_label = encoder_display_name(selected_discord_encoder);
    let selected_discord_encoder_warning = app
        .settings_state
        .encoder_availability(selected_discord_encoder)
        .and_then(|entry| (!entry.available).then_some(entry.reason.as_deref()).flatten());

    let enc_open = app.settings_state.open_dropdown == Some(SettingsDropdown::Encoder);
    let discord_enc_open =
        app.settings_state.open_dropdown == Some(SettingsDropdown::DiscordExportEncoder);

    highlight_card(
        settings_card(
            "Video Encoding",
            "Hardware video encoding for recording and Discord exports",
        ),
        is_highlighted(app, &["video-encoder", "discord-export-encoder"]),
    )
    // Video Encoder
    .child(
        highlight_section(
            field_group("Video Encoder")
                .child(render_dropdown(
                    "settings-encoder-btn",
                    encoder_label,
                    enc_open,
                    cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        toggle_dropdown(this, SettingsDropdown::Encoder, cx);
                    }),
                    || {
                        let encoder_rows =
                            build_encoder_dropdown_rows(app, selected_encoder, "enc-opt", false, cx);

                        div()
                            .absolute()
                            .top(px(38.0))
                            .left_0()
                            .occlude()
                            .w_full()
                            .min_w(px(280.0))
                            .py_1()
                            .rounded(px(6.0))
                            .bg(theme::color(p.bg_card))
                            .border_1()
                            .border_color(theme::color(p.border_control))
                            .shadow_lg()
                            .flex()
                            .flex_col()
                            .children(encoder_rows)
                            .into_any_element()
                    },
                ))
                .when_some(selected_encoder_warning, |el, reason| {
                    el.child(
                        div()
                            .text_size(px(11.0))
                            .text_color(theme::color(theme::DANGER_RED))
                            .child(reason.to_string()),
                    )
                })
                .when(app.settings_state.hardware_loading, |el| {
                    el.child(field_hint("Probing GPU encoders…"))
                }),
            is_highlighted(app, &["video-encoder"]),
        ),
    )
    // Discord Export Encoder (independent from recording Video Encoder)
    .child(
        highlight_section(
            field_group("Discord Export Encoder")
                .child(render_dropdown(
                    "settings-discord-encoder-btn",
                    discord_encoder_label,
                    discord_enc_open,
                    cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        toggle_dropdown(this, SettingsDropdown::DiscordExportEncoder, cx);
                    }),
                    || {
                        let discord_encoder_rows = build_encoder_dropdown_rows(
                            app,
                            selected_discord_encoder,
                            "discord-enc-opt",
                            true,
                            cx,
                        );

                        div()
                            .absolute()
                            .top(px(38.0))
                            .left_0()
                            .occlude()
                            .w_full()
                            .min_w(px(280.0))
                            .py_1()
                            .rounded(px(6.0))
                            .bg(theme::color(p.bg_card))
                            .border_1()
                            .border_color(theme::color(p.border_control))
                            .shadow_lg()
                            .flex()
                            .flex_col()
                            .children(discord_encoder_rows)
                            .into_any_element()
                    },
                ))
                .when_some(selected_discord_encoder_warning, |el, reason| {
                    el.child(
                        div()
                            .text_size(px(11.0))
                            .text_color(theme::color(theme::DANGER_RED))
                            .child(format!("{reason} (will fall back to CPU x264 on export)")),
                    )
                })
                .child(field_hint(match selected_discord_encoder {
                    Encoder::NvencHevc | Encoder::NvencAv1 => {
                        "Separate from recording. H.264 has the broadest inline Discord playback compatibility."
                    }
                    Encoder::NvencH264 | Encoder::X264 => {
                        "Separate from recording encoder; used only for Export to Discord."
                    }
                })),
            is_highlighted(app, &["discord-export-encoder"]),
        ),
    )
    .into_any_element()
}

fn build_encoder_dropdown_rows(
    app: &TrophyApp,
    selected_encoder: Encoder,
    id_prefix: &'static str,
    is_discord_export: bool,
    cx: &mut Context<TrophyApp>,
) -> Vec<AnyElement> {
    let p = theme::active();
    let card_ink = p.card_ink();
    let card_accent_text = p.accent_text_on(p.bg_card);
    ALL_ENCODERS
        .iter()
        .map(|&enc| {
            let entry = app.settings_state.encoder_availability(enc);
            let available = entry.map(|e| e.available).unwrap_or(true);
            let reason = entry.and_then(|e| e.reason.as_deref());
            let selected = enc == selected_encoder;

            if available {
                div()
                    .id(format!("{id_prefix}-{}", enc.as_str()))
                    .cursor_pointer()
                    .px_3()
                    .py_2()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .when(selected, |el| {
                        el.bg(theme::with_alpha(p.accent, 0.18))
                            .text_color(theme::color(card_accent_text))
                    })
                    .when(!selected, |el| {
                        el.text_color(theme::color(card_ink.label))
                            .hover(move |s| s.bg(theme::color(p.bg_control)))
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            commit_pending_if_focused(this, cx);
                            this.settings_state.open_dropdown = None;
                            let current = if is_discord_export {
                                &mut this.settings.discord_export_encoder
                            } else {
                                &mut this.settings.encoder
                            };
                            if *current != enc {
                                *current = enc;
                                persist_settings(this, cx);
                            } else {
                                cx.notify();
                            }
                        }),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .font_weight(if selected {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::NORMAL
                            })
                            .child(encoder_display_name(enc)),
                    )
                    .when(selected, |el| {
                        el.child(
                            div()
                                .text_size(px(11.0))
                                .text_color(theme::color(card_accent_text))
                                .child("✓"),
                        )
                    })
                    .into_any_element()
            } else {
                let reason_text = reason.unwrap_or("Unsupported on this system");
                div()
                    .id(format!("{id_prefix}-disabled-{}", enc.as_str()))
                    .cursor_not_allowed()
                    .px_3()
                    .py_2()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .bg(theme::with_alpha(p.bg_sidebar, 0.45))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(theme::color(card_ink.muted))
                                    .child(encoder_display_name(enc)),
                            )
                            .child(
                                div()
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded(px(4.0))
                                    .bg(theme::color(p.bg_control))
                                    .font_family(theme::FONT_MONO)
                                    .text_size(px(9.0))
                                    .text_color(theme::color(p.control_ink().muted))
                                    .child("UNAVAILABLE"),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(10.0))
                            .text_color(theme::color(card_ink.muted))
                            .child(reason_text.to_string()),
                    )
                    .into_any_element()
            }
        })
        .collect()
}

fn render_keybinds_card(app: &TrophyApp, cx: &mut Context<TrophyApp>) -> AnyElement {
    let p = theme::active();
    let card_ink = p.card_ink();
    let card_accent_text = p.accent_text_on(p.bg_card);
    let capturing = app.settings_state.capturing_keybind;
    let save_kb = app.settings.save_clip_keybind.as_str();
    let toggle_kb = app.settings.toggle_replay_keybind.as_str();

    highlight_card(
        settings_card(
            "Global Keybinds",
            "Click Record, then press a key or combo",
        ),
        is_highlighted(app, &["save-clip-keybind", "toggle-replay-keybind"]),
    )
    // Live IPC callout
    .child(
        div()
            .p_3()
            .rounded(px(6.0))
            .bg(theme::with_alpha(p.accent, 0.12))
            .border_1()
            .border_color(theme::with_alpha(card_accent_text, 0.3))
            .text_size(px(11.0))
            .text_color(theme::color(card_ink.label))
            .child("Live Hyprland IPC: bindings update dynamically and re-apply automatically on configreloaded — no hyprland.lua edits required."),
    )
    .child(highlight_section(
        div().child(keybind_row(
            "save-clip",
            "Save Replay Clip",
            save_kb,
            capturing == Some(KeybindTarget::SaveClip),
            cx.listener(|this, _, window, cx| {
                commit_pending_if_focused(this, cx);
                this.settings_state.open_dropdown = None;
                this.settings_state.keybind_error = None;
                if this.settings_state.capturing_keybind == Some(KeybindTarget::SaveClip) {
                    this.settings_state.capturing_keybind = None;
                } else {
                    this.settings_state.capturing_keybind = Some(KeybindTarget::SaveClip);
                    this.search_focus.focus(window, cx);
                }
                cx.notify();
            }),
            cx.listener(|this, _, _, cx| {
                commit_pending_if_focused(this, cx);
                set_keybind(this, KeybindTarget::SaveClip, String::new(), cx);
            }),
        )),
        is_highlighted(app, &["save-clip-keybind"]),
    ))
    .child(highlight_section(
        div().child(keybind_row(
            "toggle-replay",
            "Toggle Replay On / Off",
            toggle_kb,
            capturing == Some(KeybindTarget::ToggleReplay),
            cx.listener(|this, _, window, cx| {
                commit_pending_if_focused(this, cx);
                this.settings_state.open_dropdown = None;
                this.settings_state.keybind_error = None;
                if this.settings_state.capturing_keybind == Some(KeybindTarget::ToggleReplay) {
                    this.settings_state.capturing_keybind = None;
                } else {
                    this.settings_state.capturing_keybind = Some(KeybindTarget::ToggleReplay);
                    this.search_focus.focus(window, cx);
                }
                cx.notify();
            }),
            cx.listener(|this, _, _, cx| {
                commit_pending_if_focused(this, cx);
                set_keybind(this, KeybindTarget::ToggleReplay, String::new(), cx);
            }),
        )),
        is_highlighted(app, &["toggle-replay-keybind"]),
    ))
    .when_some(app.settings_state.keybind_error.as_deref(), |el, err| {
        el.child(
            div()
                .text_size(px(11.0))
                .text_color(theme::color(theme::DANGER_RED))
                .child(err.to_string()),
        )
    })
    .into_any_element()
}

fn render_audio_card(app: &TrophyApp, cx: &mut Context<TrophyApp>) -> AnyElement {
    let p = theme::active();
    let card_ink = p.card_ink();
    let sidebar_ink = p.sidebar_ink();
    let control_ink = p.control_ink();
    let card_accent_text = p.accent_text_on(p.bg_card);
    let separate = app.settings.separate_audio_tracks;
    let desktop_id = app.settings.desktop_audio_device.as_str();
    let mic_id = app.settings.mic_audio_device.as_str();

    let desktop_label = resolve_device_label(
        desktop_id,
        "Default Output Sink",
        &app.settings_state.desktop_sinks,
    );
    let mic_label = resolve_device_label(
        mic_id,
        "Default Microphone",
        &app.settings_state.mic_sources,
    );

    let desktop_open = app.settings_state.open_dropdown == Some(SettingsDropdown::DesktopAudio);
    let mic_open = app.settings_state.open_dropdown == Some(SettingsDropdown::MicAudio);

    highlight_card(
        settings_card(
            "Audio Separation",
            "Independent PipeWire desktop and microphone tracks inside .mkv",
        ),
        is_highlighted(
            app,
            &[
                "separate-audio-tracks",
                "desktop-audio-device",
                "mic-audio-device",
                "opus-stream-copy",
            ],
        ),
    )
    .child(highlight_section(
        div().child(toggle_row(
            "toggle-separate-audio",
            "Separate Desktop & Mic tracks",
            "Record Track 1 and Track 2 independently for live mixing",
            separate,
            cx.listener(|this, _, _, cx| {
                commit_pending_if_focused(this, cx);
                this.settings.separate_audio_tracks = !this.settings.separate_audio_tracks;
                persist_settings(this, cx);
            }),
        )),
        is_highlighted(app, &["separate-audio-tracks"]),
    ))
    .child(
        highlight_section(
            field_group("Track 1 — Desktop / Game Audio").child(render_dropdown(
                "settings-desktop-audio-btn",
                &desktop_label,
                desktop_open,
                cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    toggle_dropdown(this, SettingsDropdown::DesktopAudio, cx);
                }),
                || {
                    let desktop_options = build_device_options(
                        "Default Output Sink",
                        desktop_id,
                        &app.settings_state.desktop_sinks,
                    );
                    div()
                        .id("desktop-audio-menu")
                        .absolute()
                        .top(px(38.0))
                        .left_0()
                        .occlude()
                        .w_full()
                        .min_w(px(280.0))
                        .max_h(px(240.0))
                        .overflow_y_scroll()
                        .py_1()
                        .rounded(px(6.0))
                        .bg(theme::color(p.bg_card))
                        .border_1()
                        .border_color(theme::color(p.border_control))
                        .shadow_lg()
                        .flex()
                        .flex_col()
                        .children(desktop_options.into_iter().map(|opt| {
                            let selected = opt.id == desktop_id;
                            let sub = (opt.id != "default").then(|| opt.id.clone());
                            let item_id = format!("desk-opt-{}", opt.id);
                            let label = opt.label;
                            let next_id = opt.id;
                            dropdown_item(
                                item_id,
                                &label,
                                sub.as_deref(),
                                selected,
                                cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.settings_state.open_dropdown = None;
                                    if this.settings.desktop_audio_device != next_id {
                                        this.settings.desktop_audio_device = next_id.clone();
                                        persist_settings(this, cx);
                                    } else {
                                        cx.notify();
                                    }
                                }),
                            )
                        }))
                        .into_any_element()
                },
            )),
            is_highlighted(app, &["desktop-audio-device"]),
        ),
    )
    .child(
        highlight_section(
            field_group("Track 2 — Microphone Input")
                .child(if separate {
                    render_dropdown(
                        "settings-mic-audio-btn",
                        &mic_label,
                        mic_open,
                        cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            toggle_dropdown(this, SettingsDropdown::MicAudio, cx);
                        }),
                        || {
                            let mic_options = build_device_options(
                                "Default Microphone",
                                mic_id,
                                &app.settings_state.mic_sources,
                            );
                            div()
                                .id("mic-audio-menu")
                                .absolute()
                                .top(px(38.0))
                                .left_0()
                                .occlude()
                                .w_full()
                                .min_w(px(280.0))
                                .max_h(px(240.0))
                                .overflow_y_scroll()
                                .py_1()
                                .rounded(px(6.0))
                                .bg(theme::color(p.bg_card))
                                .border_1()
                                .border_color(theme::color(p.border_control))
                                .shadow_lg()
                                .flex()
                                .flex_col()
                                .children(mic_options.into_iter().map(|opt| {
                                    let selected = opt.id == mic_id;
                                    let sub = (opt.id != "default").then(|| opt.id.clone());
                                    let item_id = format!("mic-opt-{}", opt.id);
                                    let label = opt.label;
                                    let next_id = opt.id;
                                    dropdown_item(
                                        item_id,
                                        &label,
                                        sub.as_deref(),
                                        selected,
                                        cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.settings_state.open_dropdown = None;
                                            if this.settings.mic_audio_device != next_id {
                                                this.settings.mic_audio_device = next_id.clone();
                                                persist_settings(this, cx);
                                            } else {
                                                cx.notify();
                                            }
                                        }),
                                    )
                                }))
                                .into_any_element()
                        },
                    )
                } else {
                    div()
                        .h(px(34.0))
                        .px_3()
                        .rounded(px(6.0))
                        .bg(theme::with_alpha(p.bg_sidebar, 0.7))
                        .border_1()
                        .border_color(theme::color(p.border_shell))
                        .flex()
                        .items_center()
                        .text_size(px(12.0))
                        .text_color(theme::color(sidebar_ink.muted))
                        .child("Disabled while Track Separation is OFF")
                        .into_any_element()
                })
                .when(!separate, |el| {
                    el.child(field_hint(
                        "Enable Separate Desktop & Mic tracks to capture Track 2.",
                    ))
                }),
            is_highlighted(app, &["mic-audio-device"]),
        ),
    )
    // Opus info callout
    .child(
        div()
            .p_3()
            .rounded(px(6.0))
            .bg(theme::with_alpha(p.accent, 0.12))
            .border_1()
            .border_color(if is_highlighted(app, &["opus-stream-copy"]) {
                theme::color(card_accent_text)
            } else {
                theme::with_alpha(card_accent_text, 0.3)
            })
            .when(is_highlighted(app, &["opus-stream-copy"]), |el| el.border_2())
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .font_family(theme::FONT_MONO)
                            .text_size(px(10.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .px_1p5()
                            .py_0p5()
                            .rounded(px(4.0))
                            .bg(theme::color(p.accent))
                            .text_color(theme::color(p.on_accent))
                            .child("-ac opus"),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme::color(card_ink.primary))
                            .child("Lossless Opus Stream Copy"),
                    ),
            )
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(theme::color(card_ink.secondary))
                    .child("Stored clips record Opus audio in .mkv and preserve both tracks untouched via -c:a copy during compression and trimming."),
            ),
    )
    .child(
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .child(
                div()
                    .id("refresh-audio-devices-btn")
                    .cursor_pointer()
                    .h(px(28.0))
                    .px_2p5()
                    .rounded(px(6.0))
                    .bg(theme::color(p.bg_control))
                    .border_1()
                    .border_color(theme::color(p.border_control))
                    .flex()
                    .items_center()
                    .text_size(px(11.0))
                    .text_color(theme::color(control_ink.label))
                    .hover(move |s| s.bg(theme::color(p.bg_sidebar)))
                    .on_click(cx.listener(|this, _, _, cx| {
                        refresh_hardware_info(this, cx);
                    }))
                    .child(if app.settings_state.hardware_loading {
                        "Refreshing…"
                    } else {
                        "Refresh Devices"
                    }),
            )
            .when_some(app.settings_state.audio_probe_error.as_deref(), |el, err| {
                el.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(10.0))
                        .text_color(theme::color(theme::DANGER_RED))
                        .child(err.to_string()),
                )
            }),
    )
    .into_any_element()
}

fn render_compression_card(app: &TrophyApp, cx: &mut Context<TrophyApp>) -> AnyElement {
    let p = theme::active();
    let card_ink = p.card_ink();
    let sidebar_ink = p.sidebar_ink();
    let control_ink = p.control_ink();
    let sidebar_accent_text = p.accent_text_on(p.bg_sidebar);
    let auto_compress = app.settings.auto_compress;
    let preset = app.settings.compression_preset;
    let auto_prune = app.settings.auto_prune_enabled;
    let clips_focused = app.settings_state.focused_input == Some(SettingsInputField::ClipsDir);
    let max_gb_focused = app.settings_state.focused_input == Some(SettingsInputField::MaxStorageGb);
    let max_days_focused = app.settings_state.focused_input == Some(SettingsInputField::MaxAgeDays);
    let input_selected_all = app.settings_state.input_selected_all;

    highlight_card(
        settings_card(
            "Compression & Auto-Pruning",
            "Background re-encoding and unsaved storage limits",
        ),
        is_highlighted(
            app,
            &[
                "auto-compress",
                "compression-preset",
                "clips-dir",
                "auto-prune",
                "max-storage-gb",
                "max-age-days",
            ],
        ),
    )
    .child(highlight_section(
        div().child(toggle_row(
            "toggle-auto-compress",
            "Auto-compress new clips",
            "Atomically replaces raw clip after ffprobe verification",
            auto_compress,
            cx.listener(|this, _, _, cx| {
                commit_pending_if_focused(this, cx);
                this.settings.auto_compress = !this.settings.auto_compress;
                persist_settings(this, cx);
            }),
        )),
        is_highlighted(app, &["auto-compress"]),
    ))
    .child(
        highlight_section(
            field_group("Compression Preset").child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .children(PRESET_OPTIONS.into_iter().map(|(opt, label)| {
                        segmented_button(
                            format!("preset-{}", opt.as_str()),
                            label.to_string(),
                            opt == preset,
                            cx.listener(move |this, _, _, cx| {
                                commit_pending_if_focused(this, cx);
                                this.settings_state.open_dropdown = None;
                                if this.settings.compression_preset != opt {
                                    this.settings.compression_preset = opt;
                                    persist_settings(this, cx);
                                }
                            }),
                        )
                    })),
            ),
            is_highlighted(app, &["compression-preset"]),
        ),
    )
    // Clips Directory + Browse
    .child(
        highlight_section(
            field_group("Clips Directory")
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .id("settings-clips-dir-input")
                                .flex_1()
                                .min_w_0()
                                .h(px(34.0))
                                .px_3()
                                .rounded(px(6.0))
                                .bg(theme::color(p.bg_sidebar))
                                .border_1()
                                .border_color(if clips_focused {
                                    theme::color(sidebar_accent_text)
                                } else {
                                    theme::color(p.border_control)
                                })
                                .flex()
                                .items_center()
                                .cursor_text()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.settings_state.open_dropdown = None;
                                        this.settings_state.capturing_keybind = None;
                                        if this.settings_state.focused_input
                                            != Some(SettingsInputField::ClipsDir)
                                        {
                                            commit_pending_if_focused(this, cx);
                                            this.settings_state.focused_input =
                                                Some(SettingsInputField::ClipsDir);
                                        }
                                        this.settings_state.input_selected_all = false;
                                        this.search_focus.focus(window, cx);
                                        cx.notify();
                                    }),
                                )
                                .when(
                                    clips_focused
                                        && input_selected_all
                                        && !app.settings_state.clips_dir_draft.is_empty(),
                                    |el| {
                                        el.child(
                                            div()
                                                .max_w_full()
                                                .min_w_0()
                                                .overflow_hidden()
                                                .text_ellipsis()
                                                .px_1()
                                                .rounded(px(3.0))
                                                .bg(theme::with_alpha(p.accent, 0.45))
                                                .font_family(theme::FONT_MONO)
                                                .text_size(px(12.0))
                                                .text_color(theme::color(sidebar_ink.primary))
                                                .child(app.settings_state.clips_dir_draft.clone()),
                                        )
                                    },
                                )
                                .when(
                                    !(clips_focused
                                        && input_selected_all
                                        && !app.settings_state.clips_dir_draft.is_empty()),
                                    |el| {
                                        el.child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .overflow_hidden()
                                                .text_ellipsis()
                                                .font_family(theme::FONT_MONO)
                                                .text_size(px(12.0))
                                                .text_color(theme::color(sidebar_ink.primary))
                                                .child(if clips_focused {
                                                    format!("{}|", app.settings_state.clips_dir_draft)
                                                } else {
                                                    app.settings_state.clips_dir_draft.clone()
                                                }),
                                        )
                                    },
                                ),
                        )
                        .child(
                            div()
                                .id("settings-browse-clips-dir")
                                .cursor_pointer()
                                .h(px(34.0))
                                .px_3()
                                .rounded(px(6.0))
                                .bg(theme::color(p.bg_control))
                                .border_1()
                                .border_color(theme::color(p.border_control))
                                .flex()
                                .items_center()
                                .text_size(px(12.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme::color(control_ink.label))
                                .hover(move |s| s.bg(theme::color(p.bg_sidebar)))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.settings_state.input_selected_all = false;
                                    open_clips_dir_picker(this, cx);
                                }))
                                .child(if app.settings_state.browse_busy {
                                    "Opening…"
                                } else {
                                    "Browse"
                                }),
                        ),
                )
                .child(field_hint(
                    "Applies to new clips only — existing clips remain at their recorded paths.",
                )),
            is_highlighted(app, &["clips-dir"]),
        ),
    )
    .child(card_divider())
    .child(highlight_section(
        div().child(toggle_row(
            "toggle-auto-prune",
            "Auto-Prune unsaved clips",
            "Deletes oldest unsaved clips first when a limit is exceeded",
            auto_prune,
            cx.listener(|this, _, _, cx| {
                commit_pending_if_focused(this, cx);
                this.settings.auto_prune_enabled = !this.settings.auto_prune_enabled;
                persist_settings(this, cx);
            }),
        )),
        is_highlighted(app, &["auto-prune"]),
    ))
    .child(
        div()
            .flex()
            .items_start()
            .gap_3()
            .child(highlight_section(
                div().flex_1().min_w_0().child(numeric_input_group(
                    "max-storage-gb",
                    "Max Storage (GB)",
                    &app.settings_state.max_gb_draft,
                    max_gb_focused,
                    max_gb_focused && input_selected_all,
                    "0 = Unlimited",
                    cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        this.settings_state.open_dropdown = None;
                        this.settings_state.capturing_keybind = None;
                        if this.settings_state.focused_input
                            != Some(SettingsInputField::MaxStorageGb)
                        {
                            commit_pending_if_focused(this, cx);
                            this.settings_state.focused_input =
                                Some(SettingsInputField::MaxStorageGb);
                        }
                        this.settings_state.input_selected_all = false;
                        this.search_focus.focus(window, cx);
                        cx.notify();
                    }),
                    cx.listener(|this, _, _, cx| {
                        commit_pending_if_focused(this, cx);
                        this.settings.max_unsaved_gb =
                            this.settings.max_unsaved_gb.saturating_sub(1);
                        this.settings_state.max_gb_draft =
                            this.settings.max_unsaved_gb.to_string();
                        persist_settings(this, cx);
                    }),
                    cx.listener(|this, _, _, cx| {
                        commit_pending_if_focused(this, cx);
                        this.settings.max_unsaved_gb =
                            this.settings.max_unsaved_gb.saturating_add(1);
                        this.settings_state.max_gb_draft =
                            this.settings.max_unsaved_gb.to_string();
                        persist_settings(this, cx);
                    }),
                )),
                is_highlighted(app, &["max-storage-gb"]),
            ).flex_1().min_w_0())
            .child(highlight_section(
                div().flex_1().min_w_0().child(numeric_input_group(
                    "max-age-days",
                    "Max Age (days)",
                    &app.settings_state.max_days_draft,
                    max_days_focused,
                    max_days_focused && input_selected_all,
                    "0 = Unlimited",
                    cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        this.settings_state.open_dropdown = None;
                        this.settings_state.capturing_keybind = None;
                        if this.settings_state.focused_input != Some(SettingsInputField::MaxAgeDays)
                        {
                            commit_pending_if_focused(this, cx);
                            this.settings_state.focused_input =
                                Some(SettingsInputField::MaxAgeDays);
                        }
                        this.settings_state.input_selected_all = false;
                        this.search_focus.focus(window, cx);
                        cx.notify();
                    }),
                    cx.listener(|this, _, _, cx| {
                        commit_pending_if_focused(this, cx);
                        this.settings.max_unsaved_days =
                            this.settings.max_unsaved_days.saturating_sub(1);
                        this.settings_state.max_days_draft =
                            this.settings.max_unsaved_days.to_string();
                        persist_settings(this, cx);
                    }),
                    cx.listener(|this, _, _, cx| {
                        commit_pending_if_focused(this, cx);
                        this.settings.max_unsaved_days =
                            this.settings.max_unsaved_days.saturating_add(1);
                        this.settings_state.max_days_draft =
                            this.settings.max_unsaved_days.to_string();
                        persist_settings(this, cx);
                    }),
                )),
                is_highlighted(app, &["max-age-days"]),
            ).flex_1().min_w_0()),
    )
    // Gold strictly reserved for Saved clip protection notice
    .child(
        div()
            .px_3()
            .py_2()
            .rounded(px(6.0))
            .bg(theme::with_alpha(theme::SAVED_GOLD, 0.14))
            .border_1()
            .border_color(theme::with_alpha(theme::SAVED_GOLD, 0.45))
            .text_size(px(12.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme::color(card_ink.saved_text))
            .child("★ Saved clips are always skipped"),
    )
    .into_any_element()
}

fn render_discord_export_card(app: &TrophyApp, cx: &mut Context<TrophyApp>) -> AnyElement {
    let input_selected_all = app.settings_state.input_selected_all;
    let discord_limit = app.settings.discord_limit_mb;
    let discord_focused =
        app.settings_state.focused_input == Some(SettingsInputField::DiscordLimitMb);

    highlight_card(
        settings_card(
            "Discord Copy Size Limit",
            "Target file size ceiling when exporting clips to Discord",
        ),
        is_highlighted(app, &["discord-copy-size-limit"]),
    )
    .child(
        field_group("Size Presets").child(div().flex().items_center().gap_2().children(
            DISCORD_LIMIT_OPTIONS.into_iter().map(|(mb, label)| {
                segmented_button(
                    format!("discord-limit-{mb}"),
                    label.to_string(),
                    mb == discord_limit,
                    cx.listener(move |this, _, _, cx| {
                        // Drop any half-typed custom value; the preset wins.
                        if this.settings_state.focused_input
                            == Some(SettingsInputField::DiscordLimitMb)
                        {
                            this.settings_state.focused_input = None;
                            this.settings_state.input_selected_all = false;
                        }
                        commit_pending_if_focused(this, cx);
                        this.settings_state.open_dropdown = None;
                        set_discord_limit(this, mb, cx);
                    }),
                )
            }),
        )),
    )
    .child(div().flex().child(numeric_input_group(
        "discord-limit-mb",
        "Custom (MB)",
        &app.settings_state.discord_mb_draft,
        discord_focused,
        discord_focused && input_selected_all,
        "1 to 1000. Free Discord accounts allow 20 MB.",
        cx.listener(|this, _, window, cx| {
            cx.stop_propagation();
            this.settings_state.open_dropdown = None;
            this.settings_state.capturing_keybind = None;
            if this.settings_state.focused_input != Some(SettingsInputField::DiscordLimitMb) {
                commit_pending_if_focused(this, cx);
                this.settings_state.focused_input = Some(SettingsInputField::DiscordLimitMb);
            }
            this.settings_state.input_selected_all = false;
            this.search_focus.focus(window, cx);
            cx.notify();
        }),
        cx.listener(|this, _, _, cx| {
            commit_pending_if_focused(this, cx);
            let mb = this.settings.discord_limit_mb.saturating_sub(1);
            set_discord_limit(this, mb, cx);
        }),
        cx.listener(|this, _, _, cx| {
            commit_pending_if_focused(this, cx);
            let mb = this.settings.discord_limit_mb.saturating_add(1);
            set_discord_limit(this, mb, cx);
        }),
    )))
    .into_any_element()
}

pub(crate) fn commit_pending_if_focused(app: &mut TrophyApp, cx: &mut Context<TrophyApp>) {
    app.settings_state.input_selected_all = false;
    if let Some(prev) = app.settings_state.focused_input.take() {
        commit_input_field(app, prev, cx);
    }
}

fn toggle_dropdown(app: &mut TrophyApp, dropdown: SettingsDropdown, cx: &mut Context<TrophyApp>) {
    commit_pending_if_focused(app, cx);
    app.settings_state.capturing_keybind = None;
    app.settings_state.open_dropdown = if app.settings_state.open_dropdown == Some(dropdown) {
        None
    } else {
        Some(dropdown)
    };
    cx.notify();
}

pub(crate) fn is_highlighted(app: &TrophyApp, ids: &[&'static str]) -> bool {
    app.settings_state
        .highlighted_setting_id
        .is_some_and(|active| ids.contains(&active))
}

pub(crate) fn highlight_card(el: gpui::Div, highlighted: bool) -> gpui::Div {
    if highlighted {
        let p = theme::active();
        let accent_border = p.accent_text_on(p.bg_card);
        el.border_2().border_color(theme::color(accent_border))
    } else {
        el
    }
}

pub(crate) fn highlight_section(el: gpui::Div, highlighted: bool) -> gpui::Div {
    let p = theme::active();
    let accent_border = p.accent_text_on(p.bg_card);
    if highlighted {
        el.p_2()
            .rounded(px(6.0))
            .bg(theme::with_alpha(p.accent, 0.10))
            .border_1()
            .border_color(theme::color(accent_border))
    } else {
        el.border_1().border_color(gpui::transparent_black())
    }
}

pub(crate) fn settings_card(title: &'static str, subtitle: &'static str) -> gpui::Div {
    let p = theme::active();
    let card_ink = p.card_ink();
    div()
        .p_5()
        .rounded(px(8.0))
        .bg(theme::color(p.bg_card))
        .border_1()
        .border_color(theme::color(p.border_div))
        .flex()
        .flex_col()
        .gap_4()
        .child(
            div()
                .flex()
                .flex_col()
                .gap_0p5()
                .child(
                    div()
                        .text_size(px(14.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::color(card_ink.primary))
                        .child(title),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(theme::color(card_ink.secondary))
                        .child(subtitle),
                ),
        )
}

fn field_group(label: &'static str) -> gpui::Div {
    let card_ink = theme::active().card_ink();
    div()
        .flex()
        .flex_col()
        .gap_1p5()
        .child(
            div()
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::color(card_ink.label))
                .child(label),
        )
}

fn field_hint(text: &'static str) -> AnyElement {
    let card_ink = theme::active().card_ink();
    div()
        .text_size(px(10.0))
        .text_color(theme::color(card_ink.muted))
        .child(text)
        .into_any_element()
}

pub(crate) fn card_divider() -> AnyElement {
    let p = theme::active();
    div()
        .h(px(1.0))
        .w_full()
        .bg(theme::color(p.border_div))
        .into_any_element()
}

fn segmented_button(
    id: String,
    label: String,
    active: bool,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    let p = theme::active();
    let control_ink = p.control_ink();
    div()
        .id(id)
        .flex_1()
        .cursor_pointer()
        .h(px(32.0))
        .px_2p5()
        .rounded(px(6.0))
        .border_1()
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(12.0))
        .font_weight(if active {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::MEDIUM
        })
        .when(active, |el| {
            el.bg(theme::color(p.accent))
                .border_color(theme::color(p.accent_text_on(p.bg_card)))
                .text_color(theme::color(p.on_accent))
        })
        .when(!active, |el| {
            el.bg(theme::color(p.bg_control))
                .border_color(theme::color(p.border_control))
                .text_color(theme::color(control_ink.label))
                .hover(move |s| s.bg(theme::color(p.bg_sidebar)))
        })
        .on_click(on_click)
        .child(label)
        .into_any_element()
}

pub(crate) fn toggle_row(
    id: &'static str,
    label: &'static str,
    description: &'static str,
    enabled: bool,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    let p = theme::active();
    let card_ink = p.card_ink();
    let sidebar_ink = p.sidebar_ink();
    let card_accent_text = p.accent_text_on(p.bg_card);
    div()
        .id(id)
        .cursor_pointer()
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .on_click(on_click)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap_0p5()
                .child(
                    div()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme::color(card_ink.primary))
                        .child(label),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(theme::color(card_ink.secondary))
                        .child(description),
                ),
        )
        .child(
            div()
                .w(px(38.0))
                .h(px(22.0))
                .p(px(2.0))
                .flex_none()
                .rounded_full()
                .bg(if enabled {
                    theme::color(p.accent)
                } else {
                    theme::color(p.bg_sidebar)
                })
                .border_1()
                .border_color(if enabled {
                    theme::color(card_accent_text)
                } else {
                    theme::color(p.border_control)
                })
                .flex()
                .items_center()
                .when(enabled, |el| el.justify_end())
                .when(!enabled, |el| el.justify_start())
                .child(
                    div()
                        .size(px(16.0))
                        .rounded_full()
                        .bg(if enabled {
                            theme::color(p.on_accent)
                        } else {
                            theme::color(sidebar_ink.secondary)
                        }),
                ),
        )
        .into_any_element()
}

fn render_dropdown(
    trigger_id: &'static str,
    label: &str,
    open: bool,
    on_toggle: impl Fn(&gpui::MouseDownEvent, &mut Window, &mut gpui::App) + 'static,
    menu: impl FnOnce() -> AnyElement,
) -> AnyElement {
    let p = theme::active();
    let control_ink = p.control_ink();
    let card_accent_text = p.accent_text_on(p.bg_card);
    div()
        .relative()
        .w_full()
        .child(
            div()
                .id(trigger_id)
                .cursor_pointer()
                .h(px(34.0))
                .px_3()
                .rounded(px(6.0))
                .bg(theme::color(p.bg_control))
                .border_1()
                .border_color(if open {
                    theme::color(card_accent_text)
                } else {
                    theme::color(p.border_control)
                })
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .hover(move |s| s.bg(theme::color(p.bg_sidebar)))
                .on_mouse_down(MouseButton::Left, on_toggle)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .text_size(px(12.0))
                        .text_color(theme::color(control_ink.primary))
                        .child(label.to_string()),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(px(10.0))
                        .text_color(theme::color(control_ink.muted))
                        .child("▾"),
                ),
        )
        .when(open, |el| el.child(deferred(menu()).with_priority(1)))
        .into_any_element()
}

fn dropdown_item(
    id: impl Into<gpui::ElementId>,
    label: &str,
    subtitle: Option<&str>,
    selected: bool,
    on_select: impl Fn(&gpui::MouseDownEvent, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    let p = theme::active();
    let card_ink = p.card_ink();
    let card_accent_text = p.accent_text_on(p.bg_card);
    div()
        .id(id.into())
        .cursor_pointer()
        .px_3()
        .py_1p5()
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .when(selected, |el| {
            el.bg(theme::with_alpha(p.accent, 0.18))
                .text_color(theme::color(card_accent_text))
        })
        .when(!selected, |el| {
            el.text_color(theme::color(card_ink.label))
                .hover(move |s| s.bg(theme::color(p.bg_control)))
        })
        .on_mouse_down(MouseButton::Left, on_select)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap_0p5()
                .child(
                    div()
                        .overflow_hidden()
                        .text_ellipsis()
                        .text_size(px(12.0))
                        .font_weight(if selected {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::NORMAL
                        })
                        .child(label.to_string()),
                )
                .when_some(subtitle, |el, sub| {
                    el.child(
                        div()
                            .overflow_hidden()
                            .text_ellipsis()
                            .font_family(theme::FONT_MONO)
                            .text_size(px(10.0))
                            .text_color(theme::color(card_ink.muted))
                            .child(sub.to_string()),
                    )
                }),
        )
        .when(selected, |el| {
            el.child(
                div()
                    .flex_none()
                    .text_size(px(11.0))
                    .text_color(theme::color(card_accent_text))
                    .child("✓"),
            )
        })
        .into_any_element()
}

fn keybind_row(
    id_prefix: &'static str,
    label: &'static str,
    current_keybind: &str,
    capturing: bool,
    on_record: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
    on_clear: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    let p = theme::active();
    let card_ink = p.card_ink();
    let sidebar_ink = p.sidebar_ink();
    let control_ink = p.control_ink();
    let sidebar_accent_text = p.accent_text_on(p.bg_sidebar);
    let card_accent_text = p.accent_text_on(p.bg_card);
    let parts = format_keybind_parts(current_keybind);

    div()
        .flex()
        .flex_col()
        .gap_1p5()
        .child(
            div()
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::color(card_ink.label))
                .child(label),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h(px(34.0))
                        .px_3()
                        .rounded(px(6.0))
                        .bg(theme::color(p.bg_sidebar))
                        .border_1()
                        .border_color(if capturing {
                            theme::color(sidebar_accent_text)
                        } else {
                            theme::color(p.border_control)
                        })
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .when(capturing, |el| {
                            el.child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(theme::color(sidebar_accent_text))
                                    .child("Press key combo… (Esc to cancel)"),
                            )
                        })
                        .when(!capturing && parts.is_empty(), |el| {
                            el.child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(theme::color(sidebar_ink.muted))
                                    .child("Not bound"),
                            )
                        })
                        .when(!capturing && !parts.is_empty(), |el| {
                            el.children(parts.into_iter().enumerate().map(|(idx, part)| {
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .when(idx > 0, |row| {
                                        row.child(
                                            div()
                                                .text_size(px(11.0))
                                                .text_color(theme::color(sidebar_ink.muted))
                                                .child("+"),
                                        )
                                    })
                                    .child(
                                        div()
                                            .px_2()
                                            .py_0p5()
                                            .rounded(px(4.0))
                                            .bg(theme::with_alpha(p.accent, 0.2))
                                            .border_1()
                                            .border_color(theme::with_alpha(
                                                sidebar_accent_text,
                                                0.45,
                                            ))
                                            .font_family(theme::FONT_MONO)
                                            .text_size(px(11.0))
                                            .text_color(theme::color(sidebar_accent_text))
                                            .child(part),
                                    )
                            }))
                        }),
                )
                .child(
                    div()
                        .id(format!("kb-record-{id_prefix}"))
                        .cursor_pointer()
                        .h(px(34.0))
                        .px_3()
                        .rounded(px(6.0))
                        .border_1()
                        .flex()
                        .items_center()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .when(capturing, |el| {
                            el.bg(theme::color(p.accent))
                                .border_color(theme::color(card_accent_text))
                                .text_color(theme::color(p.on_accent))
                        })
                        .when(!capturing, |el| {
                            el.bg(theme::color(p.bg_control))
                                .border_color(theme::color(p.border_control))
                                .text_color(theme::color(control_ink.label))
                                .hover(move |s| s.bg(theme::color(p.bg_sidebar)))
                        })
                        .on_click(on_record)
                        .child(if capturing { "Cancel" } else { "Record" }),
                )
                .child(
                    div()
                        .id(format!("kb-clear-{id_prefix}"))
                        .cursor_pointer()
                        .h(px(34.0))
                        .px_3()
                        .rounded(px(6.0))
                        .bg(theme::color(p.bg_control))
                        .border_1()
                        .border_color(theme::color(p.border_control))
                        .flex()
                        .items_center()
                        .text_size(px(12.0))
                        .text_color(theme::color(control_ink.secondary))
                        .hover(move |s| {
                            s.bg(theme::color(p.bg_sidebar))
                                .text_color(theme::color(sidebar_ink.primary))
                        })
                        .on_click(on_clear)
                        .child("Clear"),
                ),
        )
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn numeric_input_group(
    id_prefix: &'static str,
    label: &'static str,
    draft: &str,
    focused: bool,
    selected_all: bool,
    hint: &'static str,
    on_focus: impl Fn(&gpui::MouseDownEvent, &mut Window, &mut gpui::App) + 'static,
    on_dec: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
    on_inc: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    let p = theme::active();
    let sidebar_ink = p.sidebar_ink();
    let sidebar_accent_text = p.accent_text_on(p.bg_sidebar);
    let show_selection = focused && selected_all && !draft.is_empty();
    div()
        .flex_1()
        .min_w_0()
        .child(
            field_group(label)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .child(stepper_btn(format!("{id_prefix}-dec"), "−", on_dec))
                        .child(
                            div()
                                .id(format!("{id_prefix}-input"))
                                .flex_1()
                                .min_w_0()
                                .h(px(34.0))
                                .px_3()
                                .rounded(px(6.0))
                                .bg(theme::color(p.bg_sidebar))
                                .border_1()
                                .border_color(if focused {
                                    theme::color(sidebar_accent_text)
                                } else {
                                    theme::color(p.border_control)
                                })
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_text()
                                .on_mouse_down(MouseButton::Left, on_focus)
                                .when(show_selection, |el| {
                                    el.child(
                                        div()
                                            .px_1()
                                            .rounded(px(3.0))
                                            .bg(theme::with_alpha(p.accent, 0.45))
                                            .font_family(theme::FONT_MONO)
                                            .text_size(px(12.0))
                                            .text_color(theme::color(sidebar_ink.primary))
                                            .child(draft.to_string()),
                                    )
                                })
                                .when(!show_selection, |el| {
                                    el.child(
                                        div()
                                            .font_family(theme::FONT_MONO)
                                            .text_size(px(12.0))
                                            .text_color(theme::color(sidebar_ink.primary))
                                            .child(if focused {
                                                format!("{draft}|")
                                            } else {
                                                draft.to_string()
                                            }),
                                    )
                                }),
                        )
                        .child(stepper_btn(format!("{id_prefix}-inc"), "+", on_inc)),
                )
                .child(field_hint(hint)),
        )
        .into_any_element()
}

fn stepper_btn(
    id: String,
    symbol: &'static str,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    let p = theme::active();
    let control_ink = p.control_ink();
    div()
        .id(id)
        .cursor_pointer()
        .size(px(34.0))
        .flex_none()
        .rounded(px(6.0))
        .bg(theme::color(p.bg_control))
        .border_1()
        .border_color(theme::color(p.border_control))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(14.0))
        .text_color(theme::color(control_ink.label))
        .hover(move |s| s.bg(theme::color(p.bg_sidebar)))
        .on_click(on_click)
        .child(symbol)
        .into_any_element()
}

fn resolve_device_label(current_id: &str, default_label: &str, devices: &[AudioDevice]) -> String {
    if current_id.is_empty() || current_id == "default" {
        return default_label.to_string();
    }
    devices
        .iter()
        .find(|d| d.id == current_id)
        .map(|d| d.label.clone())
        .unwrap_or_else(|| current_id.to_string())
}

fn build_device_options(
    default_label: &str,
    current_id: &str,
    devices: &[AudioDevice],
) -> Vec<AudioDevice> {
    let mut options = Vec::with_capacity(devices.len() + 2);
    options.push(AudioDevice {
        id: "default".to_string(),
        label: default_label.to_string(),
    });
    for dev in devices {
        if dev.id != "default" {
            options.push(dev.clone());
        }
    }
    if !current_id.is_empty()
        && current_id != "default"
        && !options.iter().any(|d| d.id == current_id)
    {
        options.push(AudioDevice {
            id: current_id.to_string(),
            label: current_id.to_string(),
        });
    }
    options
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_captured_keystroke_builds_combos_and_rejects_bare_modifiers() {
        let alt = Modifiers {
            alt: true,
            ..Modifiers::default()
        };
        assert_eq!(
            format_captured_keystroke(&alt, "f10"),
            Some("Alt+F10".to_string())
        );

        let ctrl_shift = Modifiers {
            control: true,
            shift: true,
            ..Modifiers::default()
        };
        assert_eq!(
            format_captured_keystroke(&ctrl_shift, "F9"),
            Some("Ctrl+Shift+F9".to_string())
        );

        let super_mod = Modifiers {
            platform: true,
            ..Modifiers::default()
        };
        assert_eq!(
            format_captured_keystroke(&super_mod, "r"),
            Some("Super+R".to_string())
        );

        let ctrl_alt = Modifiers {
            control: true,
            alt: true,
            ..Modifiers::default()
        };
        assert_eq!(
            format_captured_keystroke(&ctrl_alt, "space"),
            Some("Ctrl+Alt+Space".to_string())
        );

        assert_eq!(
            format_captured_keystroke(&Modifiers::default(), "f12"),
            Some("F12".to_string())
        );

        let bare_ctrl = Modifiers {
            control: true,
            ..Modifiers::default()
        };
        assert_eq!(format_captured_keystroke(&bare_ctrl, "control"), None);
        assert_eq!(format_captured_keystroke(&Modifiers::default(), "Shift"), None);
        assert_eq!(format_captured_keystroke(&alt, "Alt_L"), None);
        assert_eq!(format_captured_keystroke(&super_mod, "Super_L"), None);
        assert_eq!(format_captured_keystroke(&Modifiers::default(), "caps_lock"), None);
        assert_eq!(format_captured_keystroke(&Modifiers::default(), ""), None);
        assert_eq!(format_captured_keystroke(&alt, "ISO_Level3_Shift"), None);
        assert_eq!(format_captured_keystroke(&Modifiers::default(), "dead_acute"), None);

        // Punctuation, symbols, and keypad operators normalize cleanly.
        assert_eq!(
            format_captured_keystroke(&alt, ","),
            Some("Alt+,".to_string())
        );
        assert_eq!(
            format_captured_keystroke(&alt, "+"),
            Some("Alt+Plus".to_string())
        );
        let ctrl = Modifiers {
            control: true,
            ..Modifiers::default()
        };
        assert_eq!(
            format_captured_keystroke(&ctrl, "/"),
            Some("Ctrl+/".to_string())
        );
        assert_eq!(
            format_captured_keystroke(&ctrl, "add"),
            Some("Ctrl+KP_Add".to_string())
        );
    }

    #[test]
    fn validate_keybind_assignment_rejects_duplicates_and_allows_clear() {
        // Duplicate of opposite slot (case- and modifier-order-insensitive) is rejected.
        let dup_toggle = validate_keybind_assignment(
            KeybindTarget::SaveClip,
            "shift+ctrl+f9",
            "Alt+F10",
            "Ctrl+Shift+F9",
        );
        assert!(
            dup_toggle
                .as_ref()
                .is_err_and(|e| e.contains("Toggle Replay On / Off")),
            "expected duplicate error, got {dup_toggle:?}"
        );

        let dup_save = validate_keybind_assignment(
            KeybindTarget::ToggleReplay,
            "alt+f10",
            "Alt+F10",
            "Ctrl+Shift+F9",
        );
        assert!(
            dup_save
                .as_ref()
                .is_err_and(|e| e.contains("Save Replay Clip")),
            "expected duplicate error, got {dup_save:?}"
        );

        // Re-assigning the same slot's own keybind succeeds cleanly.
        assert_eq!(
            validate_keybind_assignment(
                KeybindTarget::SaveClip,
                "alt+f10",
                "Alt+F10",
                "Ctrl+Shift+F9",
            ),
            Ok("Alt+F10".to_string())
        );

        // Distinct combo succeeds and canonicalizes.
        assert_eq!(
            validate_keybind_assignment(
                KeybindTarget::SaveClip,
                "shift+f8",
                "Alt+F10",
                "Ctrl+Shift+F9",
            ),
            Ok("Shift+F8".to_string())
        );

        // Clearing returns empty string even when the other slot is also empty.
        assert_eq!(
            validate_keybind_assignment(KeybindTarget::SaveClip, "", "", ""),
            Ok(String::new())
        );
        assert_eq!(
            validate_keybind_assignment(KeybindTarget::ToggleReplay, "   ", "Alt+F10", "F9"),
            Ok(String::new())
        );
    }

    #[test]
    fn discord_export_encoder_defaults_independently_from_recording_encoder() {
        let defaults = trophy_core::models::AppSettings::default();
        assert_eq!(defaults.encoder, Encoder::NvencHevc);
        assert_eq!(defaults.discord_export_encoder, Encoder::NvencH264);
    }

    #[test]
    fn settings_escape_priority_unwinds_in_order() {
        // Exact precedence:
        // CancelCapture > CloseSearch > ClosePicker > CloseDropdown > UnfocusInput > ExitToLibrary

        // Single-flag and empty cases
        assert_eq!(
            resolve_settings_escape(false, false, false, false, false),
            SettingsEscapeAction::ExitToLibrary
        );
        assert_eq!(
            resolve_settings_escape(false, false, false, false, true),
            SettingsEscapeAction::UnfocusInput
        );
        assert_eq!(
            resolve_settings_escape(false, false, false, true, false),
            SettingsEscapeAction::CloseDropdown
        );
        assert_eq!(
            resolve_settings_escape(false, false, true, false, false),
            SettingsEscapeAction::ClosePicker
        );
        assert_eq!(
            resolve_settings_escape(false, true, false, false, false),
            SettingsEscapeAction::CloseSearch
        );
        assert_eq!(
            resolve_settings_escape(true, false, false, false, false),
            SettingsEscapeAction::CancelCapture
        );

        // Stacked combinations unwinding top-down
        assert_eq!(
            resolve_settings_escape(true, true, true, true, true),
            SettingsEscapeAction::CancelCapture
        );
        assert_eq!(
            resolve_settings_escape(false, true, true, true, true),
            SettingsEscapeAction::CloseSearch
        );
        assert_eq!(
            resolve_settings_escape(false, false, true, true, true),
            SettingsEscapeAction::ClosePicker
        );
        assert_eq!(
            resolve_settings_escape(false, false, false, true, true),
            SettingsEscapeAction::CloseDropdown
        );
        assert_eq!(
            resolve_settings_escape(false, false, false, false, true),
            SettingsEscapeAction::UnfocusInput
        );
    }

    #[test]
    fn color_picker_key_routing_never_hijacks_focused_settings_input() {
        // Picker closed: never routes.
        assert!(!should_route_key_to_color_picker(false, true, false, "enter"));
        assert!(!should_route_key_to_color_picker(false, false, false, "a"));

        // Settings input focused (e.g. PresetSearch/PresetName): never hijacks keys or Enter.
        assert!(!should_route_key_to_color_picker(true, true, true, "a"));
        assert!(!should_route_key_to_color_picker(true, true, true, "enter"));
        assert!(!should_route_key_to_color_picker(true, false, true, "enter"));

        // Picker open and no settings input focused: routes when picker input is focused or Enter.
        assert!(should_route_key_to_color_picker(true, true, false, "a"));
        assert!(should_route_key_to_color_picker(true, false, false, "enter"));
        assert!(!should_route_key_to_color_picker(true, false, false, "a"));
    }
}
