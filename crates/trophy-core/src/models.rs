use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Encoder {
    NvencH264,
    NvencHevc,
    NvencAv1,
    X264,
}

impl Encoder {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::NvencH264 => "nvenc_h264",
            Self::NvencHevc => "nvenc_hevc",
            Self::NvencAv1 => "nvenc_av1",
            Self::X264 => "x264",
        }
    }

    pub fn from_str_name(s: &str) -> Option<Self> {
        match s {
            "nvenc_h264" => Some(Self::NvencH264),
            "nvenc_hevc" => Some(Self::NvencHevc),
            "nvenc_av1" => Some(Self::NvencAv1),
            "x264" => Some(Self::X264),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompressionPreset {
    Fast,
    Balanced,
    Compact,
}

impl CompressionPreset {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Fast => "fast",
            Self::Balanced => "balanced",
            Self::Compact => "compact",
        }
    }

    pub fn from_str_name(s: &str) -> Option<Self> {
        match s {
            "fast" => Some(Self::Fast),
            "balanced" => Some(Self::Balanced),
            "compact" => Some(Self::Compact),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompressionStatus {
    None,
    Queued,
    Compressing,
    Done,
    Failed,
}

impl CompressionStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Queued => "queued",
            Self::Compressing => "compressing",
            Self::Done => "done",
            Self::Failed => "failed",
        }
    }

    pub fn from_str_name(s: &str) -> Option<Self> {
        match s {
            "none" => Some(Self::None),
            "queued" => Some(Self::Queued),
            "compressing" => Some(Self::Compressing),
            "done" => Some(Self::Done),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Resolution {
    #[serde(rename = "monitor_default")]
    MonitorDefault,
    #[serde(rename = "1920x1080")]
    Res1080p,
    #[serde(rename = "1280x720")]
    Res720p,
}

impl Resolution {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::MonitorDefault => "monitor_default",
            Self::Res1080p => "1920x1080",
            Self::Res720p => "1280x720",
        }
    }

    pub fn from_str_name(s: &str) -> Option<Self> {
        match s {
            "monitor_default" => Some(Self::MonitorDefault),
            "1920x1080" => Some(Self::Res1080p),
            "1280x720" => Some(Self::Res720p),
            _ => None,
        }
    }

    pub fn gsr_size_arg(&self) -> Option<&'static str> {
        match self {
            Self::MonitorDefault => None,
            Self::Res1080p => Some("1920x1080"),
            Self::Res720p => Some("1280x720"),
        }
    }
}

/// Default encoder for Discord exports, prioritizing broad inline compatibility with NVENC.
pub const DEFAULT_DISCORD_EXPORT_ENCODER: Encoder = Encoder::NvencH264;
/// Default size cap for Discord exports, matching the free-tier upload limit.
pub const DEFAULT_DISCORD_LIMIT_MB: u32 = 20;
pub const MIN_DISCORD_LIMIT_MB: u32 = 1;
pub const MAX_DISCORD_LIMIT_MB: u32 = 1000;
pub const DEFAULT_NOTIFICATION_SOUND_ID: &str = "system_default";
pub const DEFAULT_NOTIFICATION_VOLUME: u8 = 80;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BuiltInTheme {
    VsCodeDark,
    MidnightOled,
    Catppuccin,
    SlateDark,
    LightModern,
}

impl BuiltInTheme {
    pub const ALL: [BuiltInTheme; 5] = [
        Self::VsCodeDark,
        Self::MidnightOled,
        Self::Catppuccin,
        Self::SlateDark,
        Self::LightModern,
    ];

    pub fn id(&self) -> &'static str {
        match self {
            Self::VsCodeDark => "vscode_dark",
            Self::MidnightOled => "midnight_oled",
            Self::Catppuccin => "catppuccin",
            Self::SlateDark => "slate_dark",
            Self::LightModern => "light_modern",
        }
    }

    pub fn display_name(&self) -> &'static str {
        match self {
            Self::VsCodeDark => "VS Code Dark",
            Self::MidnightOled => "Midnight OLED",
            Self::Catppuccin => "Catppuccin",
            Self::SlateDark => "Slate Dark",
            Self::LightModern => "Light Modern",
        }
    }

    pub fn default_config(self) -> ThemeConfig {
        let (surface_base, accent) = match self {
            Self::VsCodeDark => (0x1F1F1F, 0x0078D4),
            Self::MidnightOled => (0x111111, 0x0078D4),
            Self::Catppuccin => (0x1E1E2E, 0x89B4FA),
            Self::SlateDark => (0x181E29, 0x38BDF8),
            Self::LightModern => (0xF5F5F5, 0x0078D4),
        };
        ThemeConfig {
            surface_base,
            accent,
            canvas_override: None,
            sidebar_override: None,
            card_override: None,
            control_override: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ThemeConfig {
    #[serde(default = "default_theme_surface_base")]
    pub surface_base: u32,
    #[serde(default = "default_theme_accent")]
    pub accent: u32,
    pub canvas_override: Option<u32>,
    pub sidebar_override: Option<u32>,
    pub card_override: Option<u32>,
    pub control_override: Option<u32>,
}

impl Default for ThemeConfig {
    fn default() -> Self {
        BuiltInTheme::VsCodeDark.default_config()
    }
}

fn default_theme_surface_base() -> u32 {
    0x1F1F1F
}

fn default_theme_accent() -> u32 {
    0x0078D4
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomThemePreset {
    pub id: String,
    pub name: String,
    pub config: ThemeConfig,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomSound {
    pub id: String,
    pub display_name: String,
    pub file_path: String,
    pub format: String,
}

fn default_theme_preset_id() -> String {
    BuiltInTheme::VsCodeDark.id().to_string()
}

fn default_theme_config() -> ThemeConfig {
    BuiltInTheme::VsCodeDark.default_config()
}

fn default_notification_sound_id() -> String {
    DEFAULT_NOTIFICATION_SOUND_ID.to_string()
}

fn default_notification_volume() -> u8 {
    DEFAULT_NOTIFICATION_VOLUME
}

/// Inserts or updates a custom theme preset by case-insensitive name, setting `active_id` on success.
pub fn upsert_custom_theme(
    list: &mut Vec<CustomThemePreset>,
    active_id: &mut String,
    name: &str,
    config: ThemeConfig,
) -> Result<String, &'static str> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("Preset name cannot be empty");
    }

    if let Some(existing) = list
        .iter_mut()
        .find(|preset| preset.name.eq_ignore_ascii_case(trimmed))
    {
        existing.name = trimmed.to_string();
        existing.config = config;
        active_id.clear();
        active_id.push_str(&existing.id);
        return Ok(existing.id.clone());
    }

    let id = next_custom_theme_id(list, trimmed);
    active_id.clear();
    active_id.push_str(&id);
    list.push(CustomThemePreset {
        id: id.clone(),
        name: trimmed.to_string(),
        config,
    });
    Ok(id)
}

/// Removes a custom theme preset by ID and falls back to `vscode_dark` if it was active.
pub fn delete_custom_theme(
    list: &mut Vec<CustomThemePreset>,
    active_id: &mut String,
    target_id: &str,
) -> bool {
    let Some(idx) = list.iter().position(|preset| preset.id == target_id) else {
        return false;
    };
    list.remove(idx);
    if active_id == target_id {
        active_id.clear();
        active_id.push_str(BuiltInTheme::VsCodeDark.id());
    }
    true
}

fn next_custom_theme_id(list: &[CustomThemePreset], name: &str) -> String {
    let mut slug = String::from("custom:");
    let mut last_was_sep = true;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            last_was_sep = false;
        } else if !last_was_sep {
            slug.push('_');
            last_was_sep = true;
        }
    }
    if slug.ends_with('_') {
        slug.pop();
    }
    if slug == "custom:" {
        slug.push_str("preset");
    }

    if !list.iter().any(|preset| preset.id == slug) {
        return slug;
    }

    let mut suffix = 2usize;
    loop {
        let candidate = format!("{slug}_{suffix}");
        if !list.iter().any(|preset| preset.id == candidate) {
            return candidate;
        }
        suffix += 1;
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub replay_length_secs: u32,
    pub fps: u32,
    pub resolution: Resolution,
    pub encoder: Encoder,
    pub discord_export_encoder: Encoder,
    pub start_replay_on_launch: bool,
    pub auto_compress: bool,
    pub compression_preset: CompressionPreset,
    pub separate_audio_tracks: bool,
    pub audio_codec: String,
    pub desktop_audio_device: String,
    pub mic_audio_device: String,
    pub save_clip_keybind: String,
    pub toggle_replay_keybind: String,
    pub notify_on_save: bool,
    pub chime_on_save: bool,
    pub clips_dir: String,
    pub auto_prune_enabled: bool,
    pub max_unsaved_gb: u64,
    pub max_unsaved_days: u32,
    pub discord_limit_mb: u32,
    #[serde(default = "default_theme_preset_id")]
    pub theme_preset_id: String,
    #[serde(default = "default_theme_config")]
    pub theme: ThemeConfig,
    #[serde(default)]
    pub custom_themes: Vec<CustomThemePreset>,
    #[serde(default = "default_notification_sound_id")]
    pub notification_sound_id: String,
    #[serde(default = "default_notification_volume")]
    pub notification_volume: u8,
    #[serde(default)]
    pub custom_sounds: Vec<CustomSound>,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            replay_length_secs: 30,
            fps: 60,
            resolution: Resolution::MonitorDefault,
            encoder: Encoder::NvencHevc,
            discord_export_encoder: DEFAULT_DISCORD_EXPORT_ENCODER,
            start_replay_on_launch: false,
            auto_compress: true,
            compression_preset: CompressionPreset::Balanced,
            separate_audio_tracks: true,
            audio_codec: "opus".to_string(),
            desktop_audio_device: "default".to_string(),
            mic_audio_device: "default".to_string(),
            save_clip_keybind: "Alt+F10".to_string(),
            toggle_replay_keybind: "Ctrl+Shift+F9".to_string(),
            notify_on_save: true,
            chime_on_save: true,
            clips_dir: "~/Videos/Trophy".to_string(),
            auto_prune_enabled: true,
            max_unsaved_gb: 10,
            max_unsaved_days: 14,
            discord_limit_mb: DEFAULT_DISCORD_LIMIT_MB,
            theme_preset_id: default_theme_preset_id(),
            theme: default_theme_config(),
            custom_themes: Vec::new(),
            notification_sound_id: default_notification_sound_id(),
            notification_volume: DEFAULT_NOTIFICATION_VOLUME,
            custom_sounds: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Clip {
    pub id: i64,
    pub file_path: String,
    pub thumbnail_path: Option<String>,
    pub title: String,
    pub game_name: String,
    pub window_title: Option<String>,
    pub description: String,
    pub created_at: i64,
    pub duration_secs: f64,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub codec: String,
    pub audio_track_count: u32,
    pub size_bytes: u64,
    pub original_size_bytes: Option<u64>,
    pub is_saved: bool,
    pub compression_status: CompressionStatus,
    pub compression_error: Option<String>,
    pub trim_start_secs: Option<f64>,
    pub trim_end_secs: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewClip {
    pub file_path: String,
    pub thumbnail_path: Option<String>,
    pub title: String,
    pub game_name: String,
    pub window_title: Option<String>,
    pub description: String,
    pub created_at: i64,
    pub duration_secs: f64,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub codec: String,
    pub audio_track_count: u32,
    pub size_bytes: u64,
    pub original_size_bytes: Option<u64>,
    pub is_saved: bool,
    pub compression_status: CompressionStatus,
    pub compression_error: Option<String>,
    pub trim_start_secs: Option<f64>,
    pub trim_end_secs: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GameSummary {
    pub game_name: String,
    pub clip_count: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct LibraryStats {
    pub total_count: usize,
    pub saved_count: usize,
    pub compressing_count: usize,
    pub unsaved_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClipSummary {
    pub id: i64,
    pub thumbnail_path: Option<String>,
    pub title: String,
    pub game_name: String,
    pub created_at: i64,
    pub duration_secs: f64,
    pub audio_track_count: u32,
    pub size_bytes: u64,
    pub original_size_bytes: Option<u64>,
    pub is_saved: bool,
    pub compression_status: CompressionStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ClipNavFilter {
    #[default]
    All,
    Saved,
    Compressing,
    Game(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ClipSortOrder {
    #[default]
    Newest,
    Oldest,
    Largest,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ClipQuery {
    pub search: String,
    pub nav: ClipNavFilter,
    pub game_filter: Option<String>,
    pub saved_only: bool,
    pub sort: ClipSortOrder,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enum_string_round_trips() {
        for enc in [
            Encoder::NvencH264,
            Encoder::NvencHevc,
            Encoder::NvencAv1,
            Encoder::X264,
        ] {
            assert_eq!(Encoder::from_str_name(enc.as_str()), Some(enc));
        }
        assert_eq!(Encoder::from_str_name("unknown"), None);

        for preset in [
            CompressionPreset::Fast,
            CompressionPreset::Balanced,
            CompressionPreset::Compact,
        ] {
            assert_eq!(
                CompressionPreset::from_str_name(preset.as_str()),
                Some(preset)
            );
        }

        for status in [
            CompressionStatus::None,
            CompressionStatus::Queued,
            CompressionStatus::Compressing,
            CompressionStatus::Done,
            CompressionStatus::Failed,
        ] {
            assert_eq!(
                CompressionStatus::from_str_name(status.as_str()),
                Some(status)
            );
        }

        assert_eq!(Resolution::MonitorDefault.gsr_size_arg(), None);
        assert_eq!(Resolution::Res1080p.gsr_size_arg(), Some("1920x1080"));
        assert_eq!(Resolution::Res720p.gsr_size_arg(), Some("1280x720"));
        for res in [
            Resolution::MonitorDefault,
            Resolution::Res1080p,
            Resolution::Res720p,
        ] {
            assert_eq!(Resolution::from_str_name(res.as_str()), Some(res));
        }
    }

    #[test]
    fn upsert_custom_theme_validates_and_updates_in_place() {
        let mut list = Vec::new();
        let mut active_id = BuiltInTheme::VsCodeDark.id().to_string();
        let base_cfg = BuiltInTheme::VsCodeDark.default_config();

        assert!(upsert_custom_theme(&mut list, &mut active_id, "", base_cfg).is_err());
        assert!(upsert_custom_theme(&mut list, &mut active_id, "   ", base_cfg).is_err());
        assert!(list.is_empty());

        let created_id =
            upsert_custom_theme(&mut list, &mut active_id, "My Cyber Blue", base_cfg).unwrap();
        assert_eq!(active_id, created_id);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].name, "My Cyber Blue");

        let mut updated_cfg = base_cfg;
        updated_cfg.accent = 0x00FFCC;
        let updated_id =
            upsert_custom_theme(&mut list, &mut active_id, "my cyber blue", updated_cfg).unwrap();
        assert_eq!(updated_id, created_id);
        assert_eq!(active_id, created_id);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].config.accent, 0x00FFCC);
    }

    #[test]
    fn delete_custom_theme_falls_back_when_active() {
        let mut list = Vec::new();
        let mut active_id = BuiltInTheme::VsCodeDark.id().to_string();
        let cfg = BuiltInTheme::Catppuccin.default_config();

        let id1 = upsert_custom_theme(&mut list, &mut active_id, "Preset One", cfg).unwrap();
        let id2 = upsert_custom_theme(&mut list, &mut active_id, "Preset Two", cfg).unwrap();
        assert_eq!(active_id, id2);

        // Deleting a non-active preset keeps active_id unchanged.
        assert!(delete_custom_theme(&mut list, &mut active_id, &id1));
        assert_eq!(active_id, id2);
        assert_eq!(list.len(), 1);

        // Deleting a nonexistent preset returns false.
        assert!(!delete_custom_theme(&mut list, &mut active_id, "missing"));

        // Deleting the active preset falls back to vscode_dark.
        assert!(delete_custom_theme(&mut list, &mut active_id, &id2));
        assert!(list.is_empty());
        assert_eq!(active_id, "vscode_dark");
    }
}
