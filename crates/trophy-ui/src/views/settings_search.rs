use std::time::Duration;

use gpui::{
    div, prelude::*, px, svg, AnyElement, Context, FontWeight, KeyDownEvent, Keystroke,
    MouseButton, Window,
};

use crate::app::{
    apply_text_backspace, apply_text_delete, apply_text_insert, apply_text_select_all, TrophyApp,
};
use crate::theme;
use crate::views::settings_view::{self, commit_pending_if_focused, SettingsCategory};

const SEARCH_MODAL_WIDTH: f32 = 640.0;
const SEARCH_MODAL_TOP_OFFSET: f32 = 88.0;
const SEARCH_RESULTS_MAX_HEIGHT: f32 = 380.0;
const JUMP_HIGHLIGHT_DURATION: Duration = Duration::from_secs(2);

const SEARCH_ICON_SVG: &[u8] = br#"<svg width="16" height="16" viewBox="0 0 16 16" fill="none" xmlns="http://www.w3.org/2000/svg"><circle cx="7" cy="7" r="4.5" stroke="currentColor" stroke-width="1.5"/><path d="M10.5 10.5L13.5 13.5" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/></svg>"#;

pub struct SettingSearchEntry {
    pub id: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub keywords: &'static [&'static str],
    pub category: SettingsCategory,
}

pub const SETTINGS_SEARCH_INDEX: &[SettingSearchEntry] = &[
    // Recording & Video
    SettingSearchEntry {
        id: "replay-buffer-length",
        title: "Replay Buffer Length",
        description: "Duration of rolling replay buffer (15s, 30s, 60s, 120s)",
        keywords: &["replay", "buffer", "length", "duration", "seconds", "rolling", "gsr"],
        category: SettingsCategory::RecordingVideo,
    },
    SettingSearchEntry {
        id: "resolution",
        title: "Resolution",
        description: "Capture resolution scaling via gpu-screen-recorder (-s)",
        keywords: &["resolution", "scale", "1080p", "720p", "monitor", "default", "gsr", "video"],
        category: SettingsCategory::RecordingVideo,
    },
    SettingSearchEntry {
        id: "fps",
        title: "FPS",
        description: "Target capture frame rate (30, 60, or 120 FPS)",
        keywords: &["fps", "frame", "rate", "framerate", "hz", "30", "60", "120", "smooth"],
        category: SettingsCategory::RecordingVideo,
    },
    SettingSearchEntry {
        id: "start-replay-on-launch",
        title: "Start replay automatically on launch",
        description: "Begin rolling buffer automatically when Trophy daemon starts",
        keywords: &["startup", "autostart", "launch", "auto", "gpu", "power", "idle", "daemon"],
        category: SettingsCategory::RecordingVideo,
    },
    SettingSearchEntry {
        id: "video-encoder",
        title: "Video Encoder",
        description: "Hardware or software encoder used for replay recording",
        keywords: &["encoder", "codec", "nvenc", "hevc", "h265", "h264", "av1", "x264", "gpu", "cpu"],
        category: SettingsCategory::RecordingVideo,
    },
    SettingSearchEntry {
        id: "discord-export-encoder",
        title: "Discord Export Encoder",
        description: "Separate encoder used only when exporting clips for Discord",
        keywords: &[
            "discord", "export", "encoder", "codec", "nvenc", "h264", "hevc", "av1", "x264",
            "compatibility", "inline",
        ],
        category: SettingsCategory::RecordingVideo,
    },
    // Audio
    SettingSearchEntry {
        id: "separate-audio-tracks",
        title: "Separate Desktop & Mic tracks",
        description: "Record game audio and microphone on independent .mkv tracks",
        keywords: &["audio", "separate", "tracks", "desktop", "mic", "microphone", "mix", "mkv", "opus"],
        category: SettingsCategory::Audio,
    },
    SettingSearchEntry {
        id: "desktop-audio-device",
        title: "Track 1 — Desktop / Game Audio",
        description: "PipeWire output sink captured as Track 1",
        keywords: &["desktop", "game", "sink", "output", "pipewire", "track", "audio", "speaker", "headset"],
        category: SettingsCategory::Audio,
    },
    SettingSearchEntry {
        id: "mic-audio-device",
        title: "Track 2 — Microphone Input",
        description: "PipeWire microphone source captured as Track 2",
        keywords: &["mic", "microphone", "input", "source", "pipewire", "track", "voice", "audio"],
        category: SettingsCategory::Audio,
    },
    SettingSearchEntry {
        id: "opus-stream-copy",
        title: "Lossless Opus Stream Copy",
        description: "Opus audio in .mkv preserved untouched via -c:a copy",
        keywords: &["opus", "lossless", "stream", "copy", "codec", "mkv", "audio", "separation"],
        category: SettingsCategory::Audio,
    },
    // Keybinds
    SettingSearchEntry {
        id: "save-clip-keybind",
        title: "Save Replay Clip",
        description: "Global Hyprland shortcut to save the current replay buffer",
        keywords: &["keybind", "shortcut", "hotkey", "save", "clip", "hyprland", "ipc", "record"],
        category: SettingsCategory::Keybinds,
    },
    SettingSearchEntry {
        id: "toggle-replay-keybind",
        title: "Toggle Replay On / Off",
        description: "Global Hyprland shortcut to start or stop replay recording",
        keywords: &["keybind", "shortcut", "hotkey", "toggle", "replay", "pause", "hyprland", "ipc"],
        category: SettingsCategory::Keybinds,
    },
    // Storage & Export
    SettingSearchEntry {
        id: "auto-compress",
        title: "Auto-compress new clips",
        description: "Background re-encoding with atomic ffprobe-verified replacement",
        keywords: &["compress", "compression", "auto", "ffprobe", "reencode", "storage", "size"],
        category: SettingsCategory::StorageExport,
    },
    SettingSearchEntry {
        id: "compression-preset",
        title: "Compression Preset",
        description: "Balance speed and file size (Fast, Balanced, Compact)",
        keywords: &["compression", "preset", "fast", "balanced", "compact", "quality", "bitrate"],
        category: SettingsCategory::StorageExport,
    },
    SettingSearchEntry {
        id: "clips-dir",
        title: "Clips Directory",
        description: "Folder path where newly saved replay clips are stored",
        keywords: &["clips", "directory", "folder", "path", "location", "browse", "storage", "disk"],
        category: SettingsCategory::StorageExport,
    },
    SettingSearchEntry {
        id: "auto-prune",
        title: "Auto-Prune unsaved clips",
        description: "Automatically delete oldest unsaved clips when limits are exceeded",
        keywords: &["prune", "cleanup", "delete", "unsaved", "saved", "retention", "auto", "storage"],
        category: SettingsCategory::StorageExport,
    },
    SettingSearchEntry {
        id: "max-storage-gb",
        title: "Max Storage (GB)",
        description: "Maximum disk usage for unsaved clips (0 = Unlimited)",
        keywords: &["max", "storage", "gb", "gigabytes", "quota", "limit", "disk", "prune"],
        category: SettingsCategory::StorageExport,
    },
    SettingSearchEntry {
        id: "max-age-days",
        title: "Max Age (days)",
        description: "Maximum age before unsaved clips are auto-pruned (0 = Unlimited)",
        keywords: &["max", "age", "days", "expire", "retention", "old", "prune", "limit"],
        category: SettingsCategory::StorageExport,
    },
    SettingSearchEntry {
        id: "discord-copy-size-limit",
        title: "Discord Copy Size Limit",
        description: "Target file size ceiling (MB) when exporting clips to Discord",
        keywords: &[
            "discord", "copy", "size", "limit", "mb", "megabytes", "export", "upload", "10", "20",
            "50", "500", "nitro",
        ],
        category: SettingsCategory::StorageExport,
    },
    // Appearance & Sound
    SettingSearchEntry {
        id: "theme-presets",
        title: "Theme Presets",
        description: "Switch between built-in and saved custom tonal theme presets",
        keywords: &["theme", "preset", "dark", "light", "palette", "vscode", "catppuccin", "colors"],
        category: SettingsCategory::AppearanceSound,
    },
    SettingSearchEntry {
        id: "save-custom-preset",
        title: "Save Custom Preset",
        description: "Save your current accent and surface colors as a named preset",
        keywords: &["save", "custom", "theme", "preset", "name", "duplicate", "palette"],
        category: SettingsCategory::AppearanceSound,
    },
    SettingSearchEntry {
        id: "accent-color",
        title: "Accent Color",
        description: "Primary brand highlight color for active controls and focus rings",
        keywords: &["accent", "color", "primary", "highlight", "hex", "picker", "brand"],
        category: SettingsCategory::AppearanceSound,
    },
    SettingSearchEntry {
        id: "master-surface-tint",
        title: "Master Surface Tint (Auto-Shade)",
        description: "Base tint used to derive all dark or light surface shades",
        keywords: &["master", "surface", "tint", "auto", "shade", "base", "theme", "color", "hex"],
        category: SettingsCategory::AppearanceSound,
    },
    SettingSearchEntry {
        id: "surface-overrides",
        title: "Surface Shades (Individual Overrides)",
        description: "Override Canvas, Sidebar, Cards, and Controls backgrounds individually",
        keywords: &["surface", "shades", "override", "canvas", "sidebar", "card", "control", "color"],
        category: SettingsCategory::AppearanceSound,
    },
    SettingSearchEntry {
        id: "notify-on-save",
        title: "Desktop notification on save",
        description: "Show a desktop toast notification when a replay clip is saved",
        keywords: &["desktop", "notification", "toast", "save", "popup", "alert"],
        category: SettingsCategory::AppearanceSound,
    },
    SettingSearchEntry {
        id: "chime-on-save",
        title: "Confirmation chime on save",
        description: "Play an audio cue immediately when saving a replay clip",
        keywords: &["chime", "confirmation", "audio", "cue", "sound", "save", "beep"],
        category: SettingsCategory::AppearanceSound,
    },
    SettingSearchEntry {
        id: "notification-sound",
        title: "Notification Sound",
        description: "Choose a built-in OGA chime or import a custom MP3/Opus/WAV/FLAC sound",
        keywords: &[
            "notification", "sound", "chime", "oga", "mp3", "opus", "ogg", "wav", "flac", "custom",
            "preview", "import",
        ],
        category: SettingsCategory::AppearanceSound,
    },
    SettingSearchEntry {
        id: "chime-volume",
        title: "Chime Volume",
        description: "Adjust playback volume percentage for the clip-saved chime",
        keywords: &["chime", "volume", "loudness", "percent", "slider", "sound", "audio"],
        category: SettingsCategory::AppearanceSound,
    },
];

#[derive(Debug, Default)]
pub struct SettingsSearchState {
    pub open: bool,
    pub query: String,
    pub selected_index: usize,
    pub selected_all: bool,
}

impl SettingsSearchState {
    pub fn open(&mut self) {
        self.open = true;
        self.query.clear();
        self.selected_index = 0;
        self.selected_all = false;
    }

    pub fn close(&mut self) {
        self.open = false;
        self.query.clear();
        self.selected_index = 0;
        self.selected_all = false;
    }
}

pub fn should_toggle_quick_search(capturing_keybind: bool, ks: &Keystroke) -> bool {
    !capturing_keybind
        && ks.key.eq_ignore_ascii_case("k")
        && ks.modifiers.control
        && !ks.modifiers.alt
        && !ks.modifiers.platform
}

pub(crate) fn move_selection(current: usize, len: usize, delta: isize) -> usize {
    if len == 0 {
        return 0;
    }
    let current = current.min(len - 1) as isize;
    let len_i = len as isize;
    ((current + delta).rem_euclid(len_i)) as usize
}

pub(crate) fn contains_ascii_ignore_case(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.len() > h.len() {
        return false;
    }
    h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n))
}

pub fn search_settings(query: &str) -> Vec<&'static SettingSearchEntry> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }

    let Some(first) = trimmed.split_ascii_whitespace().next() else {
        return Vec::new();
    };
    let first_bytes = first.as_bytes();

    let mut ranked: Vec<(u8, usize, &'static SettingSearchEntry)> = Vec::new();

    for (idx, entry) in SETTINGS_SEARCH_INDEX.iter().enumerate() {
        let all_match = trimmed.split_ascii_whitespace().all(|token| {
            contains_ascii_ignore_case(entry.title, token)
                || contains_ascii_ignore_case(entry.id, token)
                || contains_ascii_ignore_case(entry.description, token)
                || contains_ascii_ignore_case(entry.category.label(), token)
                || entry
                    .keywords
                    .iter()
                    .any(|kw| contains_ascii_ignore_case(kw, token))
        });

        if !all_match {
            continue;
        }

        let title_bytes = entry.title.as_bytes();
        let rank = if title_bytes.len() >= first_bytes.len()
            && title_bytes[..first_bytes.len()].eq_ignore_ascii_case(first_bytes)
        {
            0
        } else if contains_ascii_ignore_case(entry.title, first) {
            1
        } else if entry
            .keywords
            .iter()
            .any(|kw| kw.eq_ignore_ascii_case(first))
        {
            2
        } else if entry
            .keywords
            .iter()
            .any(|kw| contains_ascii_ignore_case(kw, first))
        {
            3
        } else {
            4
        };

        ranked.push((rank, idx, entry));
    }

    ranked.sort_by_key(|(rank, idx, _)| (*rank, *idx));
    ranked.into_iter().map(|(_, _, entry)| entry).collect()
}

pub fn open_quick_search(app: &mut TrophyApp, cx: &mut Context<TrophyApp>) {
    commit_pending_if_focused(app, cx);
    app.settings_state.open_dropdown = None;
    app.settings_state.color_picker.close();
    app.settings_state.capturing_keybind = None;
    app.settings_state.keybind_error = None;
    app.settings_state.chime_volume_dragging = false;
    app.settings_state.search_palette.open();
    cx.notify();
}

pub fn toggle_quick_search(app: &mut TrophyApp, cx: &mut Context<TrophyApp>) {
    if app.settings_state.search_palette.open {
        app.settings_state.search_palette.close();
        cx.notify();
    } else {
        open_quick_search(app, cx);
    }
}

pub fn jump_to_category(
    app: &mut TrophyApp,
    category: SettingsCategory,
    cx: &mut Context<TrophyApp>,
) {
    app.settings_state.search_palette.close();
    settings_view::select_category(app, category, cx);
}

pub fn jump_to_setting(
    app: &mut TrophyApp,
    category: SettingsCategory,
    setting_id: &'static str,
    cx: &mut Context<TrophyApp>,
) {
    commit_pending_if_focused(app, cx);
    app.settings_state.search_palette.close();
    app.settings_state.open_dropdown = None;
    app.settings_state.color_picker.close();
    app.settings_state.capturing_keybind = None;
    app.settings_state.keybind_error = None;
    app.settings_state.chime_volume_dragging = false;
    app.settings_state.active_category = category;
    app.settings_state.highlighted_setting_id = Some(setting_id);
    app.settings_state.highlight_generation =
        app.settings_state.highlight_generation.wrapping_add(1);
    let generation = app.settings_state.highlight_generation;
    cx.notify();

    let bg = cx.background_executor().clone();
    cx.spawn(async move |this, cx| {
        bg.timer(JUMP_HIGHLIGHT_DURATION).await;
        let _ = this.update(cx, |app, cx| {
            if app.settings_state.highlight_generation == generation
                && app.settings_state.highlighted_setting_id == Some(setting_id)
            {
                app.settings_state.highlighted_setting_id = None;
                cx.notify();
            }
        });
    })
    .detach();
}

pub fn handle_palette_key_down(
    app: &mut TrophyApp,
    event: &KeyDownEvent,
    cx: &mut Context<TrophyApp>,
) {
    let ks = &event.keystroke;
    let has_ctrl = ks.modifiers.control && !ks.modifiers.alt && !ks.modifiers.platform;
    let no_mods = !ks.modifiers.control && !ks.modifiers.alt && !ks.modifiers.platform;
    let is_empty_query = app.settings_state.search_palette.query.trim().is_empty();

    match ks.key.as_str() {
        "up" => {
            let count = if is_empty_query {
                SettingsCategory::ALL.len()
            } else {
                search_settings(&app.settings_state.search_palette.query).len()
            };
            let current = app.settings_state.search_palette.selected_index;
            app.settings_state.search_palette.selected_index = move_selection(current, count, -1);
            cx.notify();
        }
        "down" => {
            let count = if is_empty_query {
                SettingsCategory::ALL.len()
            } else {
                search_settings(&app.settings_state.search_palette.query).len()
            };
            let current = app.settings_state.search_palette.selected_index;
            app.settings_state.search_palette.selected_index = move_selection(current, count, 1);
            cx.notify();
        }
        "enter" => {
            if is_empty_query {
                let idx = app
                    .settings_state
                    .search_palette
                    .selected_index
                    .min(SettingsCategory::ALL.len() - 1);
                let category = SettingsCategory::ALL[idx];
                jump_to_category(app, category, cx);
            } else {
                let matches = search_settings(&app.settings_state.search_palette.query);
                if !matches.is_empty() {
                    let idx = app
                        .settings_state
                        .search_palette
                        .selected_index
                        .min(matches.len() - 1);
                    let entry = matches[idx];
                    jump_to_setting(app, entry.category, entry.id, cx);
                }
            }
        }
        "a" if has_ctrl => {
            let palette = &mut app.settings_state.search_palette;
            apply_text_select_all(&palette.query, &mut palette.selected_all);
            cx.notify();
        }
        "c" if has_ctrl => {
            if app.settings_state.search_palette.selected_all {
                let text = app.settings_state.search_palette.query.clone();
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
            }
        }
        "x" if has_ctrl => {
            if app.settings_state.search_palette.selected_all {
                let text = app.settings_state.search_palette.query.clone();
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                let palette = &mut app.settings_state.search_palette;
                if apply_text_backspace(&mut palette.query, &mut palette.selected_all) {
                    palette.selected_index = 0;
                }
                cx.notify();
            }
        }
        "v" if has_ctrl => {
            if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                let cleaned = text.replace(['\r', '\n'], "");
                if !cleaned.is_empty() {
                    let palette = &mut app.settings_state.search_palette;
                    apply_text_insert(&mut palette.query, &mut palette.selected_all, &cleaned);
                    palette.selected_index = 0;
                    cx.notify();
                }
            }
        }
        "left" | "right" | "home" | "end" if no_mods => {
            if app.settings_state.search_palette.selected_all {
                app.settings_state.search_palette.selected_all = false;
                cx.notify();
            }
        }
        "backspace" => {
            let palette = &mut app.settings_state.search_palette;
            let was_selected = palette.selected_all;
            let changed = apply_text_backspace(&mut palette.query, &mut palette.selected_all);
            if changed {
                palette.selected_index = 0;
            }
            if changed || was_selected {
                cx.notify();
            }
        }
        "delete" => {
            let palette = &mut app.settings_state.search_palette;
            let was_selected = palette.selected_all;
            let changed = apply_text_delete(&mut palette.query, &mut palette.selected_all);
            if changed {
                palette.selected_index = 0;
            }
            if changed || was_selected {
                cx.notify();
            }
        }
        "space" if no_mods => {
            let palette = &mut app.settings_state.search_palette;
            apply_text_insert(&mut palette.query, &mut palette.selected_all, " ");
            palette.selected_index = 0;
            cx.notify();
        }
        _ => {
            if !no_mods {
                return;
            }
            let raw_text = ks
                .key_char
                .as_deref()
                .filter(|s| !s.is_empty() && s.chars().all(|c| !c.is_control()))
                .or_else(|| (ks.key.len() == 1).then_some(ks.key.as_str()));
            if let Some(ch) = raw_text {
                let palette = &mut app.settings_state.search_palette;
                apply_text_insert(&mut palette.query, &mut palette.selected_all, ch);
                palette.selected_index = 0;
                cx.notify();
            }
        }
    }
}

pub fn render_search_trigger_pill(cx: &mut Context<TrophyApp>) -> AnyElement {
    let p = theme::active();
    let control_ink = p.control_ink();
    let sidebar_ink = p.sidebar_ink();

    div()
        .id("settings-search-trigger-btn")
        .cursor_pointer()
        .h(px(30.0))
        .px_2p5()
        .rounded(px(6.0))
        .bg(theme::color(p.bg_control))
        .border_1()
        .border_color(theme::color(p.border_control))
        .flex()
        .items_center()
        .gap_2()
        .hover(move |s| s.bg(theme::color(p.bg_sidebar)))
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        })
        .on_click(cx.listener(|this, _, window, cx| {
            this.search_focus.focus(window, cx);
            open_quick_search(this, cx);
        }))
        .child(
            svg()
                .data(SEARCH_ICON_SVG)
                .size(px(13.0))
                .flex_none()
                .text_color(theme::color(control_ink.muted)),
        )
        .child(
            div()
                .text_size(px(12.0))
                .text_color(theme::color(control_ink.secondary))
                .child("Search settings…"),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(keycap("Ctrl", p.bg_sidebar, p.border_div, sidebar_ink.muted))
                .child(keycap("K", p.bg_sidebar, p.border_div, sidebar_ink.muted)),
        )
        .into_any_element()
}

pub fn render_quick_search_modal(
    state: &SettingsSearchState,
    cx: &mut Context<TrophyApp>,
) -> AnyElement {
    let p = theme::active();
    let card_ink = p.card_ink();
    let control_ink = p.control_ink();
    let sidebar_ink = p.sidebar_ink();
    let card_accent_text = p.accent_text_on(p.bg_card);

    let trimmed = state.query.trim();
    let show_categories = trimmed.is_empty();
    let matches = if show_categories {
        Vec::new()
    } else {
        search_settings(trimmed)
    };
    let selected_idx = state.selected_index;
    let query_empty = state.query.is_empty();
    let show_selected_block = state.selected_all && !query_empty;

    div()
        .id("settings-quick-search-backdrop")
        .size_full()
        .bg(theme::with_alpha(0x000000, 0.58))
        .flex()
        .flex_col()
        .items_center()
        .pt(px(SEARCH_MODAL_TOP_OFFSET))
        .px_6()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                this.settings_state.search_palette.close();
                cx.notify();
            }),
        )
        .child(
            div()
                .id("settings-quick-search-modal")
                .w(px(SEARCH_MODAL_WIDTH))
                .max_w_full()
                .rounded(px(10.0))
                .bg(theme::color(p.bg_card))
                .border_1()
                .border_color(theme::color(p.border_control))
                .shadow_lg()
                .overflow_hidden()
                .flex()
                .flex_col()
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                })
                // Top search input bar
                .child(
                    div()
                        .h(px(52.0))
                        .px_4()
                        .bg(theme::color(p.bg_sidebar))
                        .border_b_1()
                        .border_color(theme::color(p.border_div))
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(
                            svg()
                                .data(SEARCH_ICON_SVG)
                                .size(px(16.0))
                                .flex_none()
                                .text_color(theme::color(p.accent_text_on(p.bg_sidebar))),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .flex()
                                .items_center()
                                .when(show_selected_block, |el| {
                                    el.child(
                                        div()
                                            .px_1()
                                            .rounded(px(3.0))
                                            .bg(theme::with_alpha(p.accent, 0.45))
                                            .text_size(px(14.0))
                                            .text_color(theme::color(sidebar_ink.primary))
                                            .child(state.query.clone()),
                                    )
                                })
                                .when(!show_selected_block, |el| {
                                    el.child(
                                        div()
                                            .text_size(px(14.0))
                                            .text_color(theme::color(if query_empty {
                                                sidebar_ink.muted
                                            } else {
                                                sidebar_ink.primary
                                            }))
                                            .child(if query_empty {
                                                gpui::SharedString::new_static(
                                                    "Search all settings…",
                                                )
                                            } else {
                                                gpui::SharedString::from(state.query.clone())
                                            }),
                                    )
                                    .child(
                                        div()
                                            .w(px(1.5))
                                            .h(px(16.0))
                                            .ml(px(1.0))
                                            .bg(theme::color(p.accent_text_on(p.bg_sidebar))),
                                    )
                                }),
                        )
                        .child(keycap(
                            "ESC",
                            p.bg_control,
                            p.border_control,
                            control_ink.muted,
                        )),
                )
                // Results body
                .child(
                    div()
                        .id("settings-quick-search-results")
                        .w_full()
                        .max_h(px(SEARCH_RESULTS_MAX_HEIGHT))
                        .overflow_y_scroll()
                        .p_2()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .when(show_categories, |el| {
                            let active_idx = selected_idx.min(SettingsCategory::ALL.len() - 1);
                            el.child(
                                div()
                                    .px_2p5()
                                    .pt_1()
                                    .pb_1p5()
                                    .text_size(px(10.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme::color(card_ink.muted))
                                    .child("JUMP TO CATEGORY"),
                            )
                            .children(SettingsCategory::ALL.into_iter().enumerate().map(
                                |(idx, category)| {
                                    let selected = idx == active_idx;
                                    render_category_row(
                                        idx,
                                        category,
                                        selected,
                                        p,
                                        card_ink,
                                        control_ink,
                                        card_accent_text,
                                        cx.listener(move |this, _, _, cx| {
                                            jump_to_category(this, category, cx);
                                        }),
                                    )
                                },
                            ))
                        })
                        .when(!show_categories && matches.is_empty(), |el| {
                            el.child(
                                div()
                                    .py_10()
                                    .px_4()
                                    .flex()
                                    .flex_col()
                                    .items_center()
                                    .gap_1()
                                    .child(
                                        div()
                                            .text_size(px(13.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme::color(card_ink.primary))
                                            .child(format!("No settings match \"{trimmed}\"")),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(theme::color(card_ink.muted))
                                            .child("Try searching for discord, opus, fps, theme, or chime."),
                                    ),
                            )
                        })
                        .when(!show_categories && !matches.is_empty(), |el| {
                            let active_idx = selected_idx.min(matches.len() - 1);
                            el.child(
                                div()
                                    .px_2p5()
                                    .pt_1()
                                    .pb_1p5()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_size(px(10.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme::color(card_ink.muted))
                                            .child("SETTINGS"),
                                    )
                                    .child(
                                        div()
                                            .font_family(theme::FONT_MONO)
                                            .text_size(px(10.0))
                                            .text_color(theme::color(card_ink.muted))
                                            .child(format!(
                                                "{} {}",
                                                matches.len(),
                                                if matches.len() == 1 {
                                                    "match"
                                                } else {
                                                    "matches"
                                                }
                                            )),
                                    ),
                            )
                            .children(matches.into_iter().enumerate().map(|(idx, entry)| {
                                let selected = idx == active_idx;
                                let entry_id = entry.id;
                                let entry_cat = entry.category;
                                render_entry_row(
                                    idx,
                                    entry,
                                    selected,
                                    p,
                                    card_ink,
                                    control_ink,
                                    card_accent_text,
                                    cx.listener(move |this, _, _, cx| {
                                        jump_to_setting(this, entry_cat, entry_id, cx);
                                    }),
                                )
                            }))
                        }),
                )
                // Footer hints
                .child(
                    div()
                        .h(px(36.0))
                        .px_4()
                        .bg(theme::color(p.bg_sidebar))
                        .border_t_1()
                        .border_color(theme::color(p.border_div))
                        .flex()
                        .items_center()
                        .justify_between()
                        .text_size(px(11.0))
                        .text_color(theme::color(sidebar_ink.secondary))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_4()
                                .child(footer_hint(
                                    "↑↓",
                                    "Navigate",
                                    p.bg_control,
                                    p.border_control,
                                    control_ink.label,
                                    sidebar_ink.secondary,
                                ))
                                .child(footer_hint(
                                    "↵",
                                    "Jump",
                                    p.bg_control,
                                    p.border_control,
                                    control_ink.label,
                                    sidebar_ink.secondary,
                                ))
                                .child(footer_hint(
                                    "Esc",
                                    "Close",
                                    p.bg_control,
                                    p.border_control,
                                    control_ink.label,
                                    sidebar_ink.secondary,
                                )),
                        )
                        .child(
                            div()
                                .font_family(theme::FONT_MONO)
                                .text_size(px(10.0))
                                .text_color(theme::color(sidebar_ink.muted))
                                .child("Ctrl+K"),
                        ),
                ),
        )
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_category_row(
    idx: usize,
    category: SettingsCategory,
    selected: bool,
    p: theme::ThemePalette,
    card_ink: theme::SurfaceInk,
    control_ink: theme::SurfaceInk,
    card_accent_text: u32,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    div()
        .id(("qs-cat", idx as u64))
        .cursor_pointer()
        .px_3()
        .py_2()
        .rounded(px(6.0))
        .border_1()
        .when(selected, |el| {
            el.bg(theme::with_alpha(p.accent, 0.16))
                .border_color(theme::with_alpha(card_accent_text, 0.55))
        })
        .when(!selected, |el| {
            el.border_color(gpui::transparent_black()).hover(move |s| {
                s.bg(theme::color(p.bg_control))
                    .text_color(theme::color(control_ink.primary))
            })
        })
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
                        .text_size(px(12.5))
                        .font_weight(if selected {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::MEDIUM
                        })
                        .text_color(theme::color(if selected {
                            card_accent_text
                        } else {
                            card_ink.primary
                        }))
                        .child(category.label()),
                )
                .child(
                    div()
                        .overflow_hidden()
                        .text_ellipsis()
                        .text_size(px(11.0))
                        .text_color(theme::color(card_ink.secondary))
                        .child(category.subtitle()),
                ),
        )
        .child(
            div()
                .flex_none()
                .font_family(theme::FONT_MONO)
                .text_size(px(11.0))
                .text_color(theme::color(if selected {
                    card_accent_text
                } else {
                    card_ink.muted
                }))
                .child("→"),
        )
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_entry_row(
    idx: usize,
    entry: &'static SettingSearchEntry,
    selected: bool,
    p: theme::ThemePalette,
    card_ink: theme::SurfaceInk,
    control_ink: theme::SurfaceInk,
    card_accent_text: u32,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    div()
        .id(("qs-result", idx as u64))
        .cursor_pointer()
        .px_3()
        .py_2()
        .rounded(px(6.0))
        .border_1()
        .when(selected, |el| {
            el.bg(theme::with_alpha(p.accent, 0.16))
                .border_color(theme::with_alpha(card_accent_text, 0.55))
        })
        .when(!selected, |el| {
            el.border_color(gpui::transparent_black()).hover(move |s| {
                s.bg(theme::color(p.bg_control))
                    .text_color(theme::color(control_ink.primary))
            })
        })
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
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(if selected {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::MEDIUM
                                })
                                .text_color(theme::color(if selected {
                                    card_accent_text
                                } else {
                                    card_ink.primary
                                }))
                                .child(entry.title),
                        )
                        .child(
                            div()
                                .flex_none()
                                .px_1p5()
                                .py_0p5()
                                .rounded(px(4.0))
                                .bg(if selected {
                                    theme::color(p.accent)
                                } else {
                                    theme::color(p.bg_control)
                                })
                                .font_family(theme::FONT_MONO)
                                .text_size(px(9.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme::color(if selected {
                                    p.on_accent
                                } else {
                                    control_ink.secondary
                                }))
                                .child(entry.category.label()),
                        ),
                )
                .child(
                    div()
                        .overflow_hidden()
                        .text_ellipsis()
                        .text_size(px(11.0))
                        .text_color(theme::color(card_ink.secondary))
                        .child(entry.description),
                ),
        )
        .child(
            div()
                .flex_none()
                .font_family(theme::FONT_MONO)
                .text_size(px(11.0))
                .text_color(theme::color(if selected {
                    card_accent_text
                } else {
                    card_ink.muted
                }))
                .child("↵"),
        )
        .into_any_element()
}

fn keycap(label: &'static str, bg: u32, border: u32, text: u32) -> AnyElement {
    div()
        .px_1p5()
        .py_0p5()
        .rounded(px(4.0))
        .bg(theme::color(bg))
        .border_1()
        .border_color(theme::color(border))
        .font_family(theme::FONT_MONO)
        .text_size(px(10.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme::color(text))
        .child(label)
        .into_any_element()
}

fn footer_hint(
    key: &'static str,
    label: &'static str,
    bg: u32,
    border: u32,
    key_text: u32,
    label_text: u32,
) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap_1p5()
        .child(keycap(key, bg, border, key_text))
        .child(
            div()
                .text_size(px(11.0))
                .text_color(theme::color(label_text))
                .child(label),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::Modifiers;

    fn keystroke(key: &str, control: bool, alt: bool, platform: bool, shift: bool) -> Keystroke {
        Keystroke {
            modifiers: Modifiers {
                control,
                alt,
                shift,
                platform,
                function: false,
            },
            key: key.to_string(),
            key_char: None,
        }
    }

    #[test]
    fn settings_search_matches_across_categories_and_ignores_capture() {
        // Empty / whitespace query yields no setting matches (modal shows JUMP TO CATEGORY).
        assert!(search_settings("").is_empty());
        assert!(search_settings("   ").is_empty());

        // "discord" matches both Video Encoding and Storage & Export entries.
        let discord = search_settings("discord");
        assert!(
            discord.iter().any(|e| e.id == "discord-export-encoder"
                && e.category == SettingsCategory::RecordingVideo),
            "expected discord-export-encoder in RecordingVideo, got ids: {:?}",
            discord.iter().map(|e| e.id).collect::<Vec<_>>()
        );
        assert!(
            discord.iter().any(|e| e.id == "discord-copy-size-limit"
                && e.category == SettingsCategory::StorageExport),
            "expected discord-copy-size-limit in StorageExport, got ids: {:?}",
            discord.iter().map(|e| e.id).collect::<Vec<_>>()
        );

        // "opus" matches Audio separation.
        let opus = search_settings("opus");
        assert!(
            opus.iter().any(|e| e.category == SettingsCategory::Audio),
            "expected an Audio entry for opus, got ids: {:?}",
            opus.iter().map(|e| e.id).collect::<Vec<_>>()
        );

        // Multi-word query narrows accurately.
        let discord_limit = search_settings("discord limit");
        assert_eq!(
            discord_limit.first().map(|e| e.id),
            Some("discord-copy-size-limit")
        );

        // Appearance & Sound key entries are indexed.
        assert!(SETTINGS_SEARCH_INDEX.iter().any(|e| e.id == "theme-presets"));
        assert!(SETTINGS_SEARCH_INDEX
            .iter()
            .any(|e| e.id == "master-surface-tint"));
        assert!(SETTINGS_SEARCH_INDEX
            .iter()
            .any(|e| e.id == "notification-sound"));

        // Ctrl+K toggles quick search only when NOT capturing a Hyprland keybind.
        let ctrl_k = keystroke("k", true, false, false, false);
        let ctrl_upper_k = keystroke("K", true, false, false, true);
        let ctrl_alt_k = keystroke("k", true, true, false, false);
        let ctrl_super_k = keystroke("k", true, false, true, false);
        let plain_k = keystroke("k", false, false, false, false);

        assert!(should_toggle_quick_search(false, &ctrl_k));
        assert!(should_toggle_quick_search(false, &ctrl_upper_k));
        assert!(!should_toggle_quick_search(true, &ctrl_k));
        assert!(!should_toggle_quick_search(false, &ctrl_alt_k));
        assert!(!should_toggle_quick_search(false, &ctrl_super_k));
        assert!(!should_toggle_quick_search(false, &plain_k));
    }

    #[test]
    fn settings_search_index_covers_all_five_categories_with_unique_ids() {
        for cat in SettingsCategory::ALL {
            assert!(
                SETTINGS_SEARCH_INDEX.iter().any(|e| e.category == cat),
                "missing search entries for category {cat:?}"
            );
        }
        for (i, entry) in SETTINGS_SEARCH_INDEX.iter().enumerate() {
            assert!(!entry.id.is_empty());
            assert!(!entry.title.is_empty());
            assert!(
                SETTINGS_SEARCH_INDEX[..i]
                    .iter()
                    .all(|prev| prev.id != entry.id),
                "duplicate search entry id: {}",
                entry.id
            );
        }
    }

    #[test]
    fn move_selection_wraps_in_both_directions() {
        assert_eq!(move_selection(0, 0, 1), 0);
        assert_eq!(move_selection(0, 0, -1), 0);
        assert_eq!(move_selection(0, 5, -1), 4);
        assert_eq!(move_selection(4, 5, 1), 0);
        assert_eq!(move_selection(2, 5, 1), 3);
        assert_eq!(move_selection(2, 5, -1), 1);
        assert_eq!(move_selection(9, 3, 1), 0);
    }

    #[test]
    fn contains_ascii_ignore_case_handles_empty_lengths_and_case() {
        assert!(contains_ascii_ignore_case("Hello World", ""));
        assert!(contains_ascii_ignore_case("", ""));
        assert!(!contains_ascii_ignore_case("Hi", "Hello"));
        assert!(contains_ascii_ignore_case("Discord Export", "discord"));
        assert!(contains_ascii_ignore_case("discord export", "EXPORT"));
        assert!(!contains_ascii_ignore_case("Audio Tracks", "video"));
    }
}
