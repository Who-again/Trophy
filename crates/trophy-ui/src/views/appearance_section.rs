use std::ops::Range;

use gpui::{
    canvas, div, prelude::*, px, relative, uniform_list, AnyElement, Bounds, Context, FontWeight,
    MouseButton, MouseDownEvent, MouseMoveEvent, Pixels, UniformListScrollHandle, Window,
};
use trophy_core::models::{
    delete_custom_theme, upsert_custom_theme, BuiltInTheme, CustomThemePreset, ThemeConfig,
    DEFAULT_NOTIFICATION_SOUND_ID,
};
use trophy_core::paths::default_paths;
use trophy_core::sound::{
    import_custom_sound, play_sound_async, resolve_sound_path, BUILTIN_SOUNDS,
    SUPPORTED_SOUND_EXTENSIONS,
};

use crate::app::TrophyApp;
use crate::theme::{self, ThemePalette};
use crate::views::color_picker::{
    render_color_picker_popover, ColorPickerState, ColorPickerTarget, ColorPickerUpdate,
};
use crate::views::settings_search::contains_ascii_ignore_case;
use crate::views::settings_view::{
    card_divider, commit_pending_if_focused, highlight_card, highlight_section, is_highlighted,
    persist_settings, settings_card, toggle_row, SettingsInputField,
};

pub const PRESET_GRID_COLS: usize = 5;
const PRESET_GRID_HEIGHT: f32 = 196.0;
const PRESET_ROW_HEIGHT: f32 = 92.0;
const PRESET_TILE_HEIGHT: f32 = 84.0;
const PRESET_GRID_GAP: f32 = 8.0;

const ACCENT_QUICK_DOTS: [u32; 5] = [0x0078D4, 0x89B4FA, 0x38BDF8, 0xA855F7, 0x3FB950];

pub fn preset_row_count(total: usize) -> usize {
    total.div_ceil(PRESET_GRID_COLS)
}

pub fn preset_row_slice(row: usize, total: usize) -> Range<usize> {
    let start = row.saturating_mul(PRESET_GRID_COLS).min(total);
    let end = start.saturating_add(PRESET_GRID_COLS).min(total);
    start..end
}

pub fn filter_theme_presets<'a>(
    query: &str,
    custom: &'a [CustomThemePreset],
) -> (Vec<BuiltInTheme>, Vec<&'a CustomThemePreset>) {
    let (builtins, indexed_custom) = filter_theme_presets_indexed(query, custom);
    (
        builtins,
        indexed_custom.into_iter().map(|(_, preset)| preset).collect(),
    )
}

pub fn filter_theme_presets_indexed<'a>(
    query: &str,
    custom: &'a [CustomThemePreset],
) -> (Vec<BuiltInTheme>, Vec<(usize, &'a CustomThemePreset)>) {
    let needle = query.trim();
    if needle.is_empty() {
        return (
            BuiltInTheme::ALL.to_vec(),
            custom.iter().enumerate().collect(),
        );
    }

    let builtins = BuiltInTheme::ALL
        .into_iter()
        .filter(|preset| contains_ascii_ignore_case(preset.display_name(), needle))
        .collect();
    let matched_custom = custom
        .iter()
        .enumerate()
        .filter(|(_, preset)| contains_ascii_ignore_case(&preset.name, needle))
        .collect();
    (builtins, matched_custom)
}

fn filter_theme_preset_indices(
    query: &str,
    custom: &[CustomThemePreset],
) -> (Vec<BuiltInTheme>, Vec<usize>) {
    let needle = query.trim();
    if needle.is_empty() {
        return (BuiltInTheme::ALL.to_vec(), (0..custom.len()).collect());
    }

    let builtins = BuiltInTheme::ALL
        .into_iter()
        .filter(|preset| contains_ascii_ignore_case(preset.display_name(), needle))
        .collect();
    let matched_indices = custom
        .iter()
        .enumerate()
        .filter(|(_, preset)| contains_ascii_ignore_case(&preset.name, needle))
        .map(|(orig_idx, _)| orig_idx)
        .collect();
    (builtins, matched_indices)
}

pub fn reset_preset_scroll(handle: &UniformListScrollHandle) {
    handle
        .0
        .borrow()
        .base_handle
        .set_offset(gpui::point(px(0.0), px(0.0)));
}

pub fn color_picker_state_mut(app: &mut TrophyApp) -> &mut ColorPickerState {
    &mut app.settings_state.color_picker
}

pub fn theme_target_value(config: &ThemeConfig, palette: ThemePalette, target: ColorPickerTarget) -> u32 {
    match target {
        ColorPickerTarget::Accent => config.accent & 0xFFFFFF,
        ColorPickerTarget::MasterSurface => config.surface_base & 0xFFFFFF,
        ColorPickerTarget::Canvas => config.canvas_override.unwrap_or(palette.bg_canvas) & 0xFFFFFF,
        ColorPickerTarget::Sidebar => {
            config.sidebar_override.unwrap_or(palette.bg_sidebar) & 0xFFFFFF
        }
        ColorPickerTarget::Card => config.card_override.unwrap_or(palette.bg_card) & 0xFFFFFF,
        ColorPickerTarget::Control => {
            config.control_override.unwrap_or(palette.bg_control) & 0xFFFFFF
        }
    }
}

pub fn apply_picker_hex(app: &mut TrophyApp, target: ColorPickerTarget, hex: u32) {
    let masked = hex & 0xFFFFFF;
    match target {
        ColorPickerTarget::Accent => app.settings.theme.accent = masked,
        ColorPickerTarget::MasterSurface => app.settings.theme.surface_base = masked,
        ColorPickerTarget::Canvas => app.settings.theme.canvas_override = Some(masked),
        ColorPickerTarget::Sidebar => app.settings.theme.sidebar_override = Some(masked),
        ColorPickerTarget::Card => app.settings.theme.card_override = Some(masked),
        ColorPickerTarget::Control => app.settings.theme.control_override = Some(masked),
    }
    theme::set_active(theme::derive_palette(&app.settings.theme));
}

fn default_config_for_preset(preset_id: &str) -> ThemeConfig {
    BuiltInTheme::ALL
        .into_iter()
        .find(|b| b.id() == preset_id)
        .unwrap_or(BuiltInTheme::VsCodeDark)
        .default_config()
}

pub fn reset_picker_target(app: &mut TrophyApp, target: ColorPickerTarget) -> u32 {
    let base_defaults = default_config_for_preset(&app.settings.theme_preset_id);
    match target {
        ColorPickerTarget::Accent => app.settings.theme.accent = base_defaults.accent,
        ColorPickerTarget::MasterSurface => {
            app.settings.theme.surface_base = base_defaults.surface_base;
        }
        ColorPickerTarget::Canvas => app.settings.theme.canvas_override = None,
        ColorPickerTarget::Sidebar => app.settings.theme.sidebar_override = None,
        ColorPickerTarget::Card => app.settings.theme.card_override = None,
        ColorPickerTarget::Control => app.settings.theme.control_override = None,
    }
    let next_palette = theme::derive_palette(&app.settings.theme);
    theme::set_active(next_palette);
    theme_target_value(&app.settings.theme, next_palette, target)
}

pub fn apply_color_picker_update(
    app: &mut TrophyApp,
    update: ColorPickerUpdate,
    cx: &mut Context<TrophyApp>,
) {
    match update {
        ColorPickerUpdate::Changed(hex) => {
            if let Some(target) = app.settings_state.color_picker.open {
                apply_picker_hex(app, target, hex);
            }
            cx.notify();
        }
        ColorPickerUpdate::Committed(hex) => {
            if let Some(target) = app.settings_state.color_picker.open {
                apply_picker_hex(app, target, hex);
                persist_settings(app, cx);
            } else {
                cx.notify();
            }
        }
        ColorPickerUpdate::Closed => {
            cx.notify();
        }
    }
}

pub fn save_custom_preset_from_draft(app: &mut TrophyApp, cx: &mut Context<TrophyApp>) {
    match upsert_custom_theme(
        &mut app.settings.custom_themes,
        &mut app.settings.theme_preset_id,
        &app.settings_state.preset_name_draft,
        app.settings.theme,
    ) {
        Ok(_) => {
            app.settings_state.preset_name_draft.clear();
            app.settings_state.preset_error = None;
            persist_settings(app, cx);
        }
        Err(err) => {
            app.settings_state.preset_error = Some(err.to_string());
            cx.notify();
        }
    }
}

fn volume_from_bounds(x: Pixels, bounds: Bounds<Pixels>) -> u8 {
    let w = bounds.size.width.as_f32();
    let ratio = if w.is_finite() && w > 0.0 {
        ((x.as_f32() - bounds.origin.x.as_f32()) / w).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (ratio * 100.0).round().clamp(0.0, 100.0) as u8
}

pub fn handle_mouse_move(
    app: &mut TrophyApp,
    event: &MouseMoveEvent,
    cx: &mut Context<TrophyApp>,
) {
    if let Some(hex) = app.settings_state.color_picker.handle_mouse_move(event.position) {
        if let Some(target) = app.settings_state.color_picker.open {
            apply_picker_hex(app, target, hex);
            cx.notify();
            return;
        }
    }
    if app.settings_state.chime_volume_dragging {
        let next = volume_from_bounds(
            event.position.x,
            app.settings_state.chime_slider_bounds.get(),
        );
        if app.settings.notification_volume != next {
            app.settings.notification_volume = next;
            cx.notify();
        }
    }
}

pub fn handle_mouse_up(app: &mut TrophyApp, cx: &mut Context<TrophyApp>) {
    let mut should_persist = false;
    if let Some(hex) = app.settings_state.color_picker.handle_mouse_up() {
        if let Some(target) = app.settings_state.color_picker.open {
            apply_picker_hex(app, target, hex);
            should_persist = true;
        }
    }
    if app.settings_state.chime_volume_dragging {
        app.settings_state.chime_volume_dragging = false;
        should_persist = true;
    }
    if should_persist {
        persist_settings(app, cx);
    }
}

fn open_custom_sound_picker(app: &mut TrophyApp, cx: &mut Context<TrophyApp>) {
    if app.settings_state.sound_browse_busy {
        return;
    }
    app.settings_state.sound_browse_busy = true;
    app.settings_state.sound_error = None;
    cx.notify();

    let bg = cx.background_executor().clone();
    cx.spawn(async move |this, cx| {
        let outcome = bg
            .spawn(async move {
                let rt = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(err) => {
                        return Some(Err(anyhow::anyhow!(
                            "failed to start file picker runtime: {err}"
                        )));
                    }
                };
                let picked = rt.block_on(async move {
                    rfd::AsyncFileDialog::new()
                        .set_title("Import Notification Sound")
                        .add_filter("Audio files", &SUPPORTED_SOUND_EXTENSIONS)
                        .pick_file()
                        .await
                        .map(|handle| handle.path().to_path_buf())
                })?;

                let sounds_dir = default_paths().sounds_dir();
                Some(import_custom_sound(&picked, &sounds_dir))
            })
            .await;

        let _ = this.update(cx, |app, cx| {
            app.settings_state.sound_browse_busy = false;
            match outcome {
                Some(Ok(sound)) => {
                    app.settings.notification_sound_id = sound.id.clone();
                    app.settings.custom_sounds.push(sound);
                    app.settings_state.sound_error = None;
                    persist_settings(app, cx);
                }
                Some(Err(err)) => {
                    app.settings_state.sound_error =
                        Some(format!("Could not import sound: {err}"));
                    cx.notify();
                }
                None => {
                    cx.notify();
                }
            }
        });
    })
    .detach();
}

pub fn render_color_picker_overlay(
    app: &TrophyApp,
    cx: &mut Context<TrophyApp>,
) -> AnyElement {
    render_color_picker_popover(
        &app.settings_state.color_picker,
        color_picker_state_mut,
        |this, hex, _window, cx| {
            if let Some(target) = this.settings_state.color_picker.open {
                apply_picker_hex(this, target, hex);
                cx.notify();
            }
        },
        |this, hex, _window, cx| {
            if let Some(target) = this.settings_state.color_picker.open {
                apply_picker_hex(this, target, hex);
                persist_settings(this, cx);
            }
        },
        |this, _window, cx| {
            if let Some(target) = this.settings_state.color_picker.open {
                let resolved = reset_picker_target(this, target);
                this.settings_state.color_picker.set_from_hex(resolved);
                persist_settings(this, cx);
            }
        },
        |this, _window, cx| {
            this.settings_state.color_picker.close();
            cx.notify();
        },
        cx,
    )
}

pub fn render_appearance_and_sound(
    app: &TrophyApp,
    cx: &mut Context<TrophyApp>,
) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap_5()
        .child(render_theme_card(app, cx))
        .child(render_notifications_card(app, cx))
        .into_any_element()
}

fn render_theme_card(app: &TrophyApp, cx: &mut Context<TrophyApp>) -> AnyElement {
    let p = theme::active();
    let card_ink = p.card_ink();
    let control_ink = p.control_ink();
    let sidebar_ink = p.sidebar_ink();
    let card_accent_text = p.accent_text_on(p.bg_card);
    let sidebar_accent_text = p.accent_text_on(p.bg_sidebar);

    let custom_count = app.settings.custom_themes.len();
    let (matched_builtins, matched_custom_indices) = filter_theme_preset_indices(
        &app.settings_state.preset_search_draft,
        &app.settings.custom_themes,
    );
    let total_presets = matched_builtins.len() + matched_custom_indices.len();
    let row_count = preset_row_count(total_presets);
    let scroll_handle = app.settings_state.preset_scroll_handle.clone();
    let entity = cx.entity().clone();

    let search_focused = app.settings_state.focused_input == Some(SettingsInputField::PresetSearch);
    let name_focused = app.settings_state.focused_input == Some(SettingsInputField::PresetName);
    let selected_all = app.settings_state.input_selected_all;
    let search_empty = app.settings_state.preset_search_draft.is_empty();
    let name_empty = app.settings_state.preset_name_draft.is_empty();

    let accent_hex = app.settings.theme.accent & 0xFFFFFF;
    let surface_base_hex = app.settings.theme.surface_base & 0xFFFFFF;

    let theme_card_hl = is_highlighted(
        app,
        &[
            "theme-presets",
            "save-custom-preset",
            "accent-color",
            "master-surface-tint",
            "surface-overrides",
        ],
    );

    highlight_card(
        div()
            .p_5()
            .rounded(px(8.0))
            .bg(theme::color(p.bg_card))
            .border_1()
            .border_color(theme::color(p.border_div))
            .flex()
            .flex_col()
            .gap_4(),
        theme_card_hl,
    )
        // Header with Reset All button
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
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
                                .child("Theme & Surface Shades"),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(theme::color(card_ink.secondary))
                                .child("Choose a tonal preset or customize accent and surface shades"),
                        ),
                )
                .child(
                    div()
                        .id("theme-reset-all-btn")
                        .cursor_pointer()
                        .h(px(28.0))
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
                            s.bg(theme::color(p.bg_sidebar))
                                .text_color(theme::color(sidebar_ink.label))
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            commit_pending_if_focused(this, cx);
                            this.settings_state.color_picker.close();
                            this.settings_state.preset_error = None;
                            this.settings.theme_preset_id =
                                BuiltInTheme::VsCodeDark.id().to_string();
                            this.settings.theme = BuiltInTheme::VsCodeDark.default_config();
                            theme::set_active(theme::derive_palette(&this.settings.theme));
                            persist_settings(this, cx);
                        }))
                        .child("Reset All"),
                ),
        )
        // THEME PRESETS header row + search input + grid
        .child(
            highlight_section(
                div().flex().flex_col().gap_3().child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .child(
                    div()
                        .flex()
                        .items_baseline()
                        .gap_2()
                        .child(
                            div()
                                .text_size(px(10.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme::color(card_ink.muted))
                                .child("THEME PRESETS"),
                        )
                        .child(
                            div()
                                .font_family(theme::FONT_MONO)
                                .text_size(px(10.0))
                                .text_color(theme::color(card_ink.secondary))
                                .child(format!(
                                    "{} built-in · {custom_count} custom",
                                    BuiltInTheme::ALL.len()
                                )),
                        ),
                )
                .child(
                    div()
                        .id("settings-preset-search-input")
                        .w(px(220.0))
                        .h(px(30.0))
                        .px_2p5()
                        .rounded(px(6.0))
                        .bg(theme::color(p.bg_sidebar))
                        .border_1()
                        .border_color(if search_focused {
                            theme::color(sidebar_accent_text)
                        } else {
                            theme::color(p.border_control)
                        })
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_1p5()
                        .cursor_text()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| {
                                cx.stop_propagation();
                                this.settings_state.open_dropdown = None;
                                this.settings_state.color_picker.close();
                                this.settings_state.capturing_keybind = None;
                                if this.settings_state.focused_input
                                    != Some(SettingsInputField::PresetSearch)
                                {
                                    commit_pending_if_focused(this, cx);
                                    this.settings_state.focused_input =
                                        Some(SettingsInputField::PresetSearch);
                                }
                                this.settings_state.input_selected_all = false;
                                this.search_focus.focus(window, cx);
                                cx.notify();
                            }),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_size(px(11.0))
                                .when(search_focused && selected_all && !search_empty, |el| {
                                    el.child(
                                        div()
                                            .px_1()
                                            .rounded(px(2.0))
                                            .bg(theme::with_alpha(p.accent, 0.45))
                                            .text_color(theme::color(sidebar_ink.primary))
                                            .child(app.settings_state.preset_search_draft.clone()),
                                    )
                                })
                                .when(!(search_focused && selected_all && !search_empty), |el| {
                                    el.text_color(theme::color(if search_empty {
                                        sidebar_ink.muted
                                    } else {
                                        sidebar_ink.primary
                                    }))
                                    .child(if search_empty {
                                        if search_focused {
                                            "|".to_string()
                                        } else {
                                            "Search presets…".to_string()
                                        }
                                    } else if search_focused {
                                        format!("{}|", app.settings_state.preset_search_draft)
                                    } else {
                                        app.settings_state.preset_search_draft.clone()
                                    })
                                }),
                        )
                        .when(!search_empty, |el| {
                            el.child(
                                div()
                                    .id("settings-preset-search-clear")
                                    .cursor_pointer()
                                    .px_1()
                                    .text_size(px(11.0))
                                    .text_color(theme::color(sidebar_ink.muted))
                                    .hover(move |s| s.text_color(theme::color(sidebar_ink.primary)))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.settings_state.preset_search_draft.clear();
                                            this.settings_state.input_selected_all = false;
                                            reset_preset_scroll(
                                                &this.settings_state.preset_scroll_handle,
                                            );
                                            cx.notify();
                                        }),
                                    )
                                    .child("×"),
                            )
                        }),
                ),
        )
        // Bounded 2-row virtualized/culled Theme Presets grid
        .child(
            div()
                .w_full()
                .h(px(PRESET_GRID_HEIGHT))
                .overflow_hidden()
                .when(row_count == 0, |el| {
                    el.rounded(px(6.0))
                        .bg(theme::color(p.bg_sidebar))
                        .border_1()
                        .border_color(theme::color(p.border_div))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(12.0))
                        .text_color(theme::color(sidebar_ink.muted))
                        .child(format!(
                            "No presets match \"{}\"",
                            app.settings_state.preset_search_draft.trim()
                        ))
                })
                .when(row_count > 0, |el| {
                    el.child(
                        uniform_list(
                            "settings-theme-presets-grid",
                            row_count,
                            move |range: Range<usize>, _window, cx| {
                                entity.update(cx, |this, cx| {
                                    let total =
                                        matched_builtins.len() + matched_custom_indices.len();
                                    let mut rows = Vec::with_capacity(range.len());

                                    for row_ix in range {
                                        let slice = preset_row_slice(row_ix, total);
                                        let mut cells: Vec<AnyElement> =
                                            Vec::with_capacity(PRESET_GRID_COLS);

                                        for idx in slice {
                                            if idx < matched_builtins.len() {
                                                let builtin = matched_builtins[idx];
                                                let is_active =
                                                    this.settings.theme_preset_id == builtin.id();
                                                cells.push(render_builtin_preset_tile(
                                                    idx,
                                                    builtin,
                                                    is_active,
                                                    p,
                                                    cx,
                                                ));
                                            } else {
                                                let orig_idx = matched_custom_indices
                                                    [idx - matched_builtins.len()];
                                                let Some(custom_match) =
                                                    this.settings.custom_themes.get(orig_idx)
                                                else {
                                                    continue;
                                                };
                                                let is_active = this.settings.theme_preset_id
                                                    == custom_match.id;
                                                cells.push(render_custom_preset_tile(
                                                    orig_idx,
                                                    &custom_match.name,
                                                    custom_match.config,
                                                    is_active,
                                                    p,
                                                    cx,
                                                ));
                                            }
                                        }

                                        let empty_slots =
                                            PRESET_GRID_COLS.saturating_sub(cells.len());
                                        for _ in 0..empty_slots {
                                            cells.push(div().flex_1().min_w_0().into_any_element());
                                        }

                                        rows.push(
                                            div()
                                                .id(("preset-grid-row", row_ix))
                                                .w_full()
                                                .h(px(PRESET_ROW_HEIGHT))
                                                .pb(px(PRESET_GRID_GAP))
                                                .flex()
                                                .flex_row()
                                                .gap(px(PRESET_GRID_GAP))
                                                .children(cells)
                                                .into_any_element(),
                                        );
                                    }

                                    rows
                                })
                            },
                        )
                        .size_full()
                        .track_scroll(&scroll_handle),
                    )
                }),
                ),
                is_highlighted(app, &["theme-presets"]),
            ),
        )
        // Inline + Save Preset bar
        .child(
            highlight_section(
            div()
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
                                .id("settings-preset-name-input")
                                .flex_1()
                                .min_w_0()
                                .h(px(32.0))
                                .px_3()
                                .rounded(px(6.0))
                                .bg(theme::color(p.bg_sidebar))
                                .border_1()
                                .border_color(if name_focused {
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
                                        this.settings_state.color_picker.close();
                                        this.settings_state.capturing_keybind = None;
                                        if this.settings_state.focused_input
                                            != Some(SettingsInputField::PresetName)
                                        {
                                            commit_pending_if_focused(this, cx);
                                            this.settings_state.focused_input =
                                                Some(SettingsInputField::PresetName);
                                        }
                                        this.settings_state.input_selected_all = false;
                                        this.search_focus.focus(window, cx);
                                        cx.notify();
                                    }),
                                )
                                .when(name_focused && selected_all && !name_empty, |el| {
                                    el.child(
                                        div()
                                            .px_1()
                                            .rounded(px(2.0))
                                            .bg(theme::with_alpha(p.accent, 0.45))
                                            .text_size(px(12.0))
                                            .text_color(theme::color(sidebar_ink.primary))
                                            .child(app.settings_state.preset_name_draft.clone()),
                                    )
                                })
                                .when(!(name_focused && selected_all && !name_empty), |el| {
                                    el.child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .overflow_hidden()
                                            .text_ellipsis()
                                            .text_size(px(12.0))
                                            .text_color(theme::color(if name_empty {
                                                sidebar_ink.muted
                                            } else {
                                                sidebar_ink.primary
                                            }))
                                            .child(if name_empty {
                                                if name_focused {
                                                    "|".to_string()
                                                } else {
                                                    "Save current colors as preset…".to_string()
                                                }
                                            } else if name_focused {
                                                format!("{}|", app.settings_state.preset_name_draft)
                                            } else {
                                                app.settings_state.preset_name_draft.clone()
                                            }),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .id("settings-save-preset-btn")
                                .cursor_pointer()
                                .flex_none()
                                .h(px(32.0))
                                .px_3()
                                .rounded(px(6.0))
                                .bg(theme::color(p.accent))
                                .flex()
                                .items_center()
                                .text_size(px(12.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme::color(p.on_accent))
                                .hover(|s| s.opacity(0.9))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.settings_state.focused_input = None;
                                    this.settings_state.input_selected_all = false;
                                    save_custom_preset_from_draft(this, cx);
                                }))
                                .child("+ Save Preset"),
                        ),
                )
                .when_some(app.settings_state.preset_error.as_deref(), |el, err| {
                    el.child(
                        div()
                            .text_size(px(11.0))
                            .text_color(theme::color(theme::DANGER_RED))
                            .child(err.to_string()),
                    )
                }),
                is_highlighted(app, &["save-custom-preset"]),
            ),
        )
        .child(card_divider())
        // Master controls row: Accent Color + Master Surface Tint (Auto-Shade)
        .child(
            div()
                .flex()
                .items_start()
                .gap_4()
                .child(
                    highlight_section(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_1p5()
                        .child(
                            div()
                                .text_size(px(12.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme::color(card_ink.label))
                                .child("Accent Color"),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .children(ACCENT_QUICK_DOTS.into_iter().enumerate().map(
                                    |(idx, dot_hex)| {
                                        let active = accent_hex == dot_hex;
                                        div()
                                            .id(("accent-quick-dot", idx as u64))
                                            .cursor_pointer()
                                            .size(px(22.0))
                                            .flex_none()
                                            .rounded_full()
                                            .bg(theme::color(dot_hex))
                                            .border_2()
                                            .border_color(if active {
                                                theme::color(card_ink.primary)
                                            } else {
                                                theme::color(p.border_control)
                                            })
                                            .hover(|s| s.opacity(0.85))
                                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                cx.stop_propagation();
                                            })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                commit_pending_if_focused(this, cx);
                                                this.settings.theme.accent = dot_hex;
                                                theme::set_active(theme::derive_palette(
                                                    &this.settings.theme,
                                                ));
                                                if this.settings_state.color_picker.open
                                                    == Some(ColorPickerTarget::Accent)
                                                {
                                                    this.settings_state
                                                        .color_picker
                                                        .set_from_hex(dot_hex);
                                                }
                                                persist_settings(this, cx);
                                            }))
                                    },
                                ))
                                .child(render_hex_trigger(
                                    "accent-hex-trigger",
                                    accent_hex,
                                    app.settings_state.color_picker.open
                                        == Some(ColorPickerTarget::Accent),
                                    ColorPickerTarget::Accent,
                                    p,
                                    cx,
                                )),
                        ),
                    is_highlighted(app, &["accent-color"]),
                    ).flex_1().min_w_0(),
                )
                .child(
                    highlight_section(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_1p5()
                        .child(
                            div()
                                .text_size(px(12.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme::color(card_ink.label))
                                .child("Master Surface Tint (Auto-Shade)"),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(render_hex_trigger(
                                    "master-surface-hex-trigger",
                                    surface_base_hex,
                                    app.settings_state.color_picker.open
                                        == Some(ColorPickerTarget::MasterSurface),
                                    ColorPickerTarget::MasterSurface,
                                    p,
                                    cx,
                                ))
                                .child(
                                    div()
                                        .text_size(px(10.0))
                                        .text_color(theme::color(card_ink.muted))
                                        .child("Derives all surface shades"),
                                ),
                        ),
                    is_highlighted(app, &["master-surface-tint"]),
                    ).flex_1().min_w_0(),
                ),
        )
        .child(card_divider())
        // Surface Shades individual overrides table
        .child(
            highlight_section(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .text_size(px(10.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::color(card_ink.muted))
                        .child("SURFACE SHADES (INDIVIDUAL OVERRIDES)"),
                )
                .child(
                    div()
                        .rounded(px(6.0))
                        .border_1()
                        .border_color(theme::color(p.border_div))
                        .overflow_hidden()
                        .flex()
                        .flex_col()
                        .child(render_surface_override_row(
                            "canvas",
                            "Canvas",
                            "Main workspace background",
                            ColorPickerTarget::Canvas,
                            app.settings.theme.canvas_override,
                            p.bg_canvas,
                            app.settings_state.color_picker.open == Some(ColorPickerTarget::Canvas),
                            p,
                            card_accent_text,
                            true,
                            cx,
                        ))
                        .child(render_surface_override_row(
                            "sidebar",
                            "Sidebar",
                            "Navigation rail and recessed inputs",
                            ColorPickerTarget::Sidebar,
                            app.settings.theme.sidebar_override,
                            p.bg_sidebar,
                            app.settings_state.color_picker.open
                                == Some(ColorPickerTarget::Sidebar),
                            p,
                            card_accent_text,
                            true,
                            cx,
                        ))
                        .child(render_surface_override_row(
                            "card",
                            "Cards",
                            "Settings cards and floating popovers",
                            ColorPickerTarget::Card,
                            app.settings.theme.card_override,
                            p.bg_card,
                            app.settings_state.color_picker.open == Some(ColorPickerTarget::Card),
                            p,
                            card_accent_text,
                            true,
                            cx,
                        ))
                        .child(render_surface_override_row(
                            "control",
                            "Controls",
                            "Buttons, dropdowns, and secondary pills",
                            ColorPickerTarget::Control,
                            app.settings.theme.control_override,
                            p.bg_control,
                            app.settings_state.color_picker.open
                                == Some(ColorPickerTarget::Control),
                            p,
                            card_accent_text,
                            false,
                            cx,
                        )),
                ),
            is_highlighted(app, &["surface-overrides"]),
            ),
        )
        .into_any_element()
}

fn render_builtin_preset_tile(
    idx: usize,
    builtin: BuiltInTheme,
    is_active: bool,
    active_palette: ThemePalette,
    cx: &mut Context<TrophyApp>,
) -> AnyElement {
    let cfg = builtin.default_config();
    let preview = theme::derive_palette(&cfg);
    let preview_ink = preview.card_ink();
    let active_border = active_palette.accent_text_on(active_palette.bg_card);

    div()
        .id(("preset-builtin", idx as u64))
        .flex_1()
        .min_w_0()
        .h(px(PRESET_TILE_HEIGHT))
        .p_2()
        .rounded(px(6.0))
        .cursor_pointer()
        .bg(theme::color(preview.bg_card))
        .border_1()
        .border_color(if is_active {
            theme::color(active_border)
        } else {
            theme::color(active_palette.border_control)
        })
        .flex()
        .flex_col()
        .justify_between()
        .hover(|s| s.opacity(0.92))
        .on_click(cx.listener(move |this, _, _, cx| {
            commit_pending_if_focused(this, cx);
            this.settings_state.color_picker.close();
            this.settings.theme_preset_id = builtin.id().to_string();
            this.settings.theme = builtin.default_config();
            theme::set_active(theme::derive_palette(&this.settings.theme));
            persist_settings(this, cx);
        }))
        .child(render_preset_preview_bars(preview))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_1()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .text_size(px(11.0))
                        .font_weight(if is_active {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::MEDIUM
                        })
                        .text_color(theme::color(preview_ink.primary))
                        .child(builtin.display_name()),
                )
                .when(is_active, |el| {
                    el.child(
                        div()
                            .flex_none()
                            .text_size(px(10.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(theme::color(preview.accent_text_on(preview.bg_card)))
                            .child("✓"),
                    )
                }),
        )
        .into_any_element()
}

fn render_custom_preset_tile(
    orig_idx: usize,
    name: &str,
    cfg: ThemeConfig,
    is_active: bool,
    active_palette: ThemePalette,
    cx: &mut Context<TrophyApp>,
) -> AnyElement {
    let preview = theme::derive_palette(&cfg);
    let preview_ink = preview.card_ink();
    let preview_accent_text = preview.accent_text_on(preview.bg_card);
    let active_border = active_palette.accent_text_on(active_palette.bg_card);

    div()
        .id(("preset-custom", orig_idx as u64))
        .flex_1()
        .min_w_0()
        .h(px(PRESET_TILE_HEIGHT))
        .p_2()
        .rounded(px(6.0))
        .cursor_pointer()
        .bg(theme::color(preview.bg_card))
        .border_1()
        .border_color(if is_active {
            theme::color(active_border)
        } else {
            theme::color(active_palette.border_control)
        })
        .flex()
        .flex_col()
        .justify_between()
        .hover(|s| s.opacity(0.92))
        .on_click(cx.listener(move |this, _, _, cx| {
            commit_pending_if_focused(this, cx);
            this.settings_state.color_picker.close();
            if let Some(preset) = this.settings.custom_themes.get(orig_idx) {
                this.settings.theme_preset_id = preset.id.clone();
                this.settings.theme = preset.config;
                theme::set_active(theme::derive_palette(&this.settings.theme));
                persist_settings(this, cx);
            }
        }))
        .child(
            div()
                .flex()
                .items_start()
                .justify_between()
                .gap_1()
                .child(div().flex_1().min_w_0().child(render_preset_preview_bars(preview)))
                .child(
                    div()
                        .id(("preset-custom-delete", orig_idx as u64))
                        .cursor_pointer()
                        .w(px(16.0))
                        .h(px(16.0))
                        .flex_none()
                        .rounded(px(3.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(10.0))
                        .text_color(theme::color(preview_ink.muted))
                        .hover(move |s| {
                            s.bg(theme::with_alpha(theme::DANGER_RED, 0.2))
                                .text_color(theme::color(theme::DANGER_RED))
                        })
                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            let Some(target_id) = this
                                .settings
                                .custom_themes
                                .get(orig_idx)
                                .map(|c| c.id.clone())
                            else {
                                return;
                            };
                            let was_active = this.settings.theme_preset_id == target_id;
                            if delete_custom_theme(
                                &mut this.settings.custom_themes,
                                &mut this.settings.theme_preset_id,
                                &target_id,
                            ) {
                                if was_active {
                                    this.settings.theme =
                                        BuiltInTheme::VsCodeDark.default_config();
                                    this.settings_state.color_picker.close();
                                    theme::set_active(theme::derive_palette(&this.settings.theme));
                                }
                                persist_settings(this, cx);
                            }
                        }))
                        .child("✕"),
                ),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap_0p5()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(
                            div()
                                .px_1()
                                .rounded(px(3.0))
                                .bg(theme::with_alpha(preview.accent, 0.22))
                                .font_family(theme::FONT_MONO)
                                .text_size(px(8.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme::color(preview_accent_text))
                                .child("CUSTOM"),
                        )
                        .when(is_active, |el| {
                            el.child(
                                div()
                                    .text_size(px(9.0))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(theme::color(preview_accent_text))
                                    .child("✓"),
                            )
                        }),
                )
                .child(
                    div()
                        .overflow_hidden()
                        .text_ellipsis()
                        .text_size(px(11.0))
                        .font_weight(if is_active {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::MEDIUM
                        })
                        .text_color(theme::color(preview_ink.primary))
                        .child(name.to_string()),
                ),
        )
        .into_any_element()
}

fn render_preset_preview_bars(preview: ThemePalette) -> AnyElement {
    div()
        .h(px(28.0))
        .w_full()
        .rounded(px(4.0))
        .overflow_hidden()
        .border_1()
        .border_color(theme::color(preview.border_control))
        .flex()
        .flex_row()
        .child(div().w(px(14.0)).h_full().bg(theme::color(preview.bg_sidebar)))
        .child(
            div()
                .flex_1()
                .h_full()
                .p_1()
                .bg(theme::color(preview.bg_canvas))
                .flex()
                .flex_col()
                .justify_between()
                .child(
                    div()
                        .h(px(5.0))
                        .w(px(22.0))
                        .rounded(px(2.0))
                        .bg(theme::color(preview.accent)),
                )
                .child(
                    div()
                        .h(px(5.0))
                        .w_full()
                        .rounded(px(2.0))
                        .bg(theme::color(preview.bg_control)),
                ),
        )
        .into_any_element()
}

fn render_hex_trigger(
    id: &'static str,
    hex: u32,
    is_open: bool,
    target: ColorPickerTarget,
    p: ThemePalette,
    cx: &mut Context<TrophyApp>,
) -> AnyElement {
    let control_ink = p.control_ink();
    let sidebar_ink = p.sidebar_ink();
    let active_border = p.accent_text_on(p.bg_card);
    div()
        .id(id)
        .cursor_pointer()
        .h(px(30.0))
        .px_2p5()
        .rounded(px(6.0))
        .bg(theme::color(p.bg_control))
        .border_1()
        .border_color(if is_open {
            theme::color(active_border)
        } else {
            theme::color(p.border_control)
        })
        .flex()
        .items_center()
        .gap_2()
        .text_color(theme::color(control_ink.primary))
        .hover(move |s| {
            s.bg(theme::color(p.bg_sidebar))
                .text_color(theme::color(sidebar_ink.primary))
        })
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                commit_pending_if_focused(this, cx);
                this.settings_state.open_dropdown = None;
                if this.settings_state.color_picker.open == Some(target) {
                    this.settings_state.color_picker.close();
                } else {
                    let initial = theme_target_value(&this.settings.theme, theme::active(), target);
                    this.settings_state.color_picker.open_for(target, initial);
                }
                cx.notify();
            }),
        )
        .child(
            div()
                .size(px(14.0))
                .rounded(px(3.0))
                .bg(theme::color(hex))
                .border_1()
                .border_color(theme::color(p.border_control)),
        )
        .child(
            div()
                .font_family(theme::FONT_MONO)
                .text_size(px(11.0))
                .text_color(theme::color(control_ink.primary))
                .child(theme::format_hex_color(hex)),
        )
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_surface_override_row(
    id_suffix: &'static str,
    label: &'static str,
    description: &'static str,
    target: ColorPickerTarget,
    override_hex: Option<u32>,
    resolved_hex: u32,
    picker_open: bool,
    p: ThemePalette,
    card_accent_text: u32,
    border_bottom: bool,
    cx: &mut Context<TrophyApp>,
) -> AnyElement {
    let card_ink = p.card_ink();
    let control_ink = p.control_ink();
    let sidebar_ink = p.sidebar_ink();
    let is_custom = override_hex.is_some();

    div()
        .px_3()
        .py_2p5()
        .when(border_bottom, |el| {
            el.border_b_1().border_color(theme::color(p.border_div))
        })
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap_2p5()
                .child(
                    div()
                        .size(px(18.0))
                        .flex_none()
                        .rounded(px(4.0))
                        .bg(theme::color(resolved_hex))
                        .border_1()
                        .border_color(theme::color(p.border_control)),
                )
                .child(
                    div()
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
                                        .text_size(px(12.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme::color(card_ink.primary))
                                        .child(label),
                                )
                                .child(
                                    div()
                                        .px_1p5()
                                        .py_0p5()
                                        .rounded(px(4.0))
                                        .bg(if is_custom {
                                            theme::with_alpha(p.accent, 0.16)
                                        } else {
                                            theme::color(p.bg_control)
                                        })
                                        .font_family(theme::FONT_MONO)
                                        .text_size(px(9.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme::color(if is_custom {
                                            card_accent_text
                                        } else {
                                            control_ink.muted
                                        }))
                                        .child(if is_custom { "Custom" } else { "Auto-derived" }),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(10.0))
                                .text_color(theme::color(card_ink.muted))
                                .child(description),
                        ),
                ),
        )
        .child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .font_family(theme::FONT_MONO)
                        .text_size(px(11.0))
                        .text_color(theme::color(card_ink.secondary))
                        .child(theme::format_hex_color(resolved_hex)),
                )
                .when(is_custom, |el| {
                    el.child(
                        div()
                            .id(format!("surface-reset-{id_suffix}"))
                            .cursor_pointer()
                            .text_size(px(11.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme::color(card_accent_text))
                            .hover(|s| s.opacity(0.8))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation();
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                commit_pending_if_focused(this, cx);
                                let next_hex = reset_picker_target(this, target);
                                if this.settings_state.color_picker.open == Some(target) {
                                    this.settings_state.color_picker.set_from_hex(next_hex);
                                }
                                persist_settings(this, cx);
                            }))
                            .child("Reset"),
                    )
                })
                .child(
                    div()
                        .id(format!("surface-pick-{id_suffix}"))
                        .cursor_pointer()
                        .h(px(26.0))
                        .px_2p5()
                        .rounded(px(5.0))
                        .bg(theme::color(p.bg_control))
                        .border_1()
                        .border_color(if picker_open {
                            theme::color(card_accent_text)
                        } else {
                            theme::color(p.border_control)
                        })
                        .flex()
                        .items_center()
                        .text_size(px(11.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme::color(control_ink.label))
                        .hover(move |s| {
                            s.bg(theme::color(p.bg_sidebar))
                                .text_color(theme::color(sidebar_ink.label))
                        })
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                commit_pending_if_focused(this, cx);
                                this.settings_state.open_dropdown = None;
                                if this.settings_state.color_picker.open == Some(target) {
                                    this.settings_state.color_picker.close();
                                } else {
                                    let initial = theme_target_value(
                                        &this.settings.theme,
                                        theme::active(),
                                        target,
                                    );
                                    this.settings_state.color_picker.open_for(target, initial);
                                }
                                cx.notify();
                            }),
                        )
                        .child("Pick Color"),
                ),
        )
        .into_any_element()
}

fn render_notifications_card(app: &TrophyApp, cx: &mut Context<TrophyApp>) -> AnyElement {
    let p = theme::active();
    let card_ink = p.card_ink();
    let control_ink = p.control_ink();
    let sidebar_ink = p.sidebar_ink();
    let card_accent_text = p.accent_text_on(p.bg_card);
    let active_sound_id = app.settings.notification_sound_id.as_str();
    let volume = app.settings.notification_volume.min(100);
    let volume_ratio = f32::from(volume) / 100.0;
    let bounds_for_canvas = std::rc::Rc::clone(&app.settings_state.chime_slider_bounds);
    let bounds_for_click = std::rc::Rc::clone(&app.settings_state.chime_slider_bounds);

    let mut sound_rows: Vec<AnyElement> =
        Vec::with_capacity(BUILTIN_SOUNDS.len() + app.settings.custom_sounds.len());

    for (idx, (sound_id, label, _)) in BUILTIN_SOUNDS.iter().enumerate() {
        let is_active = active_sound_id == *sound_id;
        let is_last = idx + 1 == BUILTIN_SOUNDS.len() && app.settings.custom_sounds.is_empty();
        sound_rows.push(render_sound_row(
            format!("sound-builtin-{sound_id}"),
            label,
            "Built-in",
            "OGA",
            is_active,
            !is_last,
            None,
            p,
            cx.listener(move |this, _, _, _| {
                if let Some(path) = resolve_sound_path(sound_id, &this.settings.custom_sounds) {
                    play_sound_async(path, this.settings.notification_volume);
                }
            }),
            cx.listener(move |this, _, _, cx| {
                commit_pending_if_focused(this, cx);
                if this.settings.notification_sound_id != *sound_id {
                    this.settings.notification_sound_id = (*sound_id).to_string();
                    persist_settings(this, cx);
                }
            }),
        ));
    }

    let custom_total = app.settings.custom_sounds.len();
    for (idx, sound) in app.settings.custom_sounds.iter().enumerate() {
        let is_active = active_sound_id == sound.id;
        let is_last = idx + 1 == custom_total;
        sound_rows.push(render_sound_row(
            format!("sound-custom-{idx}"),
            &sound.display_name,
            "Custom sound",
            &sound.format,
            is_active,
            !is_last,
            Some(Box::new(cx.listener(move |this, _, _, cx| {
                commit_pending_if_focused(this, cx);
                if idx < this.settings.custom_sounds.len() {
                    let removed = this.settings.custom_sounds.remove(idx);
                    let _ = std::fs::remove_file(&removed.file_path);
                    if this.settings.notification_sound_id == removed.id {
                        this.settings.notification_sound_id =
                            DEFAULT_NOTIFICATION_SOUND_ID.to_string();
                    }
                    persist_settings(this, cx);
                }
            }))),
            p,
            cx.listener(move |this, _, _, _| {
                if let Some(sound) = this.settings.custom_sounds.get(idx) {
                    if let Some(path) =
                        resolve_sound_path(&sound.id, &this.settings.custom_sounds)
                    {
                        play_sound_async(path, this.settings.notification_volume);
                    }
                }
            }),
            cx.listener(move |this, _, _, cx| {
                commit_pending_if_focused(this, cx);
                if let Some(sound) = this.settings.custom_sounds.get(idx) {
                    if this.settings.notification_sound_id != sound.id {
                        this.settings.notification_sound_id = sound.id.clone();
                        persist_settings(this, cx);
                    }
                }
            }),
        ));
    }

    highlight_card(
        settings_card(
            "Notifications & Save Chime",
            "Desktop toast and audio confirmation when a clip is saved",
        ),
        is_highlighted(
            app,
            &[
                "notify-on-save",
                "chime-on-save",
                "notification-sound",
                "chime-volume",
            ],
        ),
    )
    // Side-by-side toggles
    .child(
        div()
            .flex()
            .items_start()
            .gap_5()
            .child(
                highlight_section(
                    div().flex_1().min_w_0().child(toggle_row(
                        "toggle-notify-on-save",
                        "Desktop notification on save",
                        "Show toast when a replay clip is saved",
                        app.settings.notify_on_save,
                        cx.listener(|this, _, _, cx| {
                            commit_pending_if_focused(this, cx);
                            this.settings.notify_on_save = !this.settings.notify_on_save;
                            persist_settings(this, cx);
                        }),
                    )),
                    is_highlighted(app, &["notify-on-save"]),
                )
                .flex_1()
                .min_w_0(),
            )
            .child(
                highlight_section(
                    div().flex_1().min_w_0().child(toggle_row(
                        "toggle-chime-on-save",
                        "Confirmation chime on save",
                        "Play selected audio cue when saving",
                        app.settings.chime_on_save,
                        cx.listener(|this, _, _, cx| {
                            commit_pending_if_focused(this, cx);
                            this.settings.chime_on_save = !this.settings.chime_on_save;
                            persist_settings(this, cx);
                        }),
                    )),
                    is_highlighted(app, &["chime-on-save"]),
                )
                .flex_1()
                .min_w_0(),
            ),
    )
    .child(card_divider())
    // NOTIFICATION SOUND table
    .child(
        highlight_section(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .text_size(px(10.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::color(card_ink.muted))
                        .child("NOTIFICATION SOUND"),
                )
                .child(
                    div()
                        .rounded(px(6.0))
                        .border_1()
                        .border_color(theme::color(p.border_div))
                        .overflow_hidden()
                        .flex()
                        .flex_col()
                        .children(sound_rows),
                ),
            is_highlighted(app, &["notification-sound"]),
        ),
    )
    .when_some(app.settings_state.sound_error.as_deref(), |el, err| {
        el.child(
            div()
                .text_size(px(11.0))
                .text_color(theme::color(theme::DANGER_RED))
                .child(err.to_string()),
        )
    })
    // Bottom bar: + Add Custom Sound + Chime Volume slider
    .child(
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap_4()
            .child(
                div()
                    .id("settings-add-custom-sound-btn")
                    .cursor_pointer()
                    .flex_none()
                    .h(px(32.0))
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
                        s.bg(theme::color(p.bg_sidebar))
                            .text_color(theme::color(sidebar_ink.label))
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        commit_pending_if_focused(this, cx);
                        open_custom_sound_picker(this, cx);
                    }))
                    .child(if app.settings_state.sound_browse_busy {
                        "Opening file picker…"
                    } else {
                        "+ Add Custom Sound (MP3, Opus, OGG, WAV, FLAC)"
                    }),
            )
            .child(
                highlight_section(
                    div()
                        .flex_1()
                        .min_w(px(180.0))
                        .max_w(px(280.0))
                        .flex()
                        .items_center()
                        .gap_2p5()
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(11.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme::color(card_ink.label))
                            .child("Chime Volume"),
                    )
                    .child(
                        div()
                            .id("settings-chime-volume-slider")
                            .relative()
                            .flex_1()
                            .h(px(24.0))
                            .flex()
                            .items_center()
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                                    cx.stop_propagation();
                                    this.settings_state.chime_volume_dragging = true;
                                    let next = volume_from_bounds(
                                        event.position.x,
                                        bounds_for_click.get(),
                                    );
                                    this.settings.notification_volume = next;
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
                                            .w(relative(volume_ratio))
                                            .bg(theme::color(p.accent)),
                                    ),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .left(relative(volume_ratio))
                                    .ml(px(-7.0))
                                    .size(px(14.0))
                                    .rounded_full()
                                    .bg(theme::color(p.accent))
                                    .border_2()
                                    .border_color(theme::color(card_accent_text)),
                            ),
                    )
                    .child(
                        div()
                            .w(px(36.0))
                            .flex_none()
                            .text_right()
                            .font_family(theme::FONT_MONO)
                            .text_size(px(11.0))
                            .text_color(theme::color(card_ink.secondary))
                            .child(format!("{volume}%")),
                    ),
                    is_highlighted(app, &["chime-volume"]),
                )
                .flex_1()
                .min_w(px(180.0))
                .max_w(px(280.0)),
            ),
    )
    .into_any_element()
}

type ClickCallback = Box<dyn Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static>;

#[allow(clippy::too_many_arguments)]
fn render_sound_row(
    id_prefix: String,
    name: &str,
    subtitle: &'static str,
    format_label: &str,
    is_active: bool,
    border_bottom: bool,
    on_remove: Option<ClickCallback>,
    p: ThemePalette,
    on_preview: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
    on_select: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    let card_ink = p.card_ink();
    let control_ink = p.control_ink();
    let sidebar_ink = p.sidebar_ink();
    let card_accent_text = p.accent_text_on(p.bg_card);

    div()
        .px_3()
        .py_2()
        .when(border_bottom, |el| {
            el.border_b_1().border_color(theme::color(p.border_div))
        })
        .when(is_active, |el| el.bg(theme::with_alpha(p.accent, 0.08)))
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap_2p5()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .child(
                            div()
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_size(px(12.0))
                                .font_weight(if is_active {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::MEDIUM
                                })
                                .text_color(theme::color(card_ink.primary))
                                .child(name.to_string()),
                        )
                        .child(
                            div()
                                .text_size(px(10.0))
                                .text_color(theme::color(card_ink.muted))
                                .child(subtitle),
                        ),
                ),
        )
        .child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .px_1p5()
                        .py_0p5()
                        .rounded(px(4.0))
                        .bg(theme::color(p.bg_control))
                        .border_1()
                        .border_color(theme::color(p.border_control))
                        .font_family(theme::FONT_MONO)
                        .text_size(px(9.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::color(control_ink.secondary))
                        .child(format_label.to_string()),
                )
                .child(
                    div()
                        .id(format!("{id_prefix}-preview"))
                        .cursor_pointer()
                        .h(px(26.0))
                        .px_2p5()
                        .rounded(px(5.0))
                        .bg(theme::color(p.bg_control))
                        .border_1()
                        .border_color(theme::color(p.border_control))
                        .flex()
                        .items_center()
                        .text_size(px(11.0))
                        .text_color(theme::color(control_ink.label))
                        .hover(move |s| {
                            s.bg(theme::color(p.bg_sidebar))
                                .text_color(theme::color(sidebar_ink.label))
                        })
                        .on_click(on_preview)
                        .child("▶ Preview"),
                )
                .child(
                    div()
                        .id(format!("{id_prefix}-select"))
                        .cursor_pointer()
                        .h(px(26.0))
                        .px_2p5()
                        .rounded(px(5.0))
                        .border_1()
                        .flex()
                        .items_center()
                        .text_size(px(11.0))
                        .font_weight(FontWeight::MEDIUM)
                        .when(is_active, |el| {
                            el.bg(theme::color(p.accent))
                                .border_color(theme::color(card_accent_text))
                                .text_color(theme::color(p.on_accent))
                                .child("✓ Active")
                        })
                        .when(!is_active, |el| {
                            el.bg(theme::color(p.bg_control))
                                .border_color(theme::color(p.border_control))
                                .text_color(theme::color(control_ink.label))
                                .hover(move |s| {
                                    s.bg(theme::color(p.bg_sidebar))
                                        .text_color(theme::color(sidebar_ink.label))
                                })
                                .child("Select")
                        })
                        .on_click(on_select),
                )
                .when_some(on_remove, |el, remove_cb| {
                    el.child(
                        div()
                            .id(format!("{id_prefix}-remove"))
                            .cursor_pointer()
                            .size(px(26.0))
                            .rounded(px(5.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(11.0))
                            .text_color(theme::color(card_ink.muted))
                            .hover(move |s| {
                                s.bg(theme::with_alpha(theme::DANGER_RED, 0.16))
                                    .text_color(theme::color(theme::DANGER_RED))
                            })
                            .on_click(remove_cb)
                            .child("✕"),
                    )
                }),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use trophy_core::models::{BuiltInTheme, CustomThemePreset, ThemeConfig};

    fn make_custom(id: &str, name: &str) -> CustomThemePreset {
        CustomThemePreset {
            id: id.to_string(),
            name: name.to_string(),
            config: ThemeConfig::default(),
        }
    }

    #[test]
    fn filter_theme_presets_matches_builtin_and_custom_case_insensitively() {
        let custom = vec![
            make_custom("custom:my_cyber_blue", "My Cyber Blue"),
            make_custom("custom:dark_emerald", "Dark Emerald"),
        ];

        let (builtins, matched_custom) = filter_theme_presets("", &custom);
        assert_eq!(builtins, BuiltInTheme::ALL.to_vec());
        assert_eq!(matched_custom.len(), 2);
        assert_eq!(matched_custom[0].id, "custom:my_cyber_blue");
        assert_eq!(matched_custom[1].id, "custom:dark_emerald");

        let (builtins, matched_custom) = filter_theme_presets("cyber", &custom);
        assert!(builtins.is_empty());
        assert_eq!(matched_custom.len(), 1);
        assert_eq!(matched_custom[0].id, "custom:my_cyber_blue");

        let (builtins, matched_custom) = filter_theme_presets("DARK", &custom);
        assert_eq!(
            builtins,
            vec![BuiltInTheme::VsCodeDark, BuiltInTheme::SlateDark]
        );
        assert_eq!(matched_custom.len(), 1);
        assert_eq!(matched_custom[0].id, "custom:dark_emerald");
    }

    #[test]
    fn filter_theme_presets_indexed_preserves_original_indices() {
        let custom = vec![
            make_custom("custom:my_cyber_blue", "My Cyber Blue"),
            make_custom("custom:dark_emerald", "Dark Emerald"),
            make_custom("custom:nord_dark", "Nord Dark"),
        ];

        let (builtins, matched) = filter_theme_presets_indexed("", &custom);
        assert_eq!(builtins, BuiltInTheme::ALL.to_vec());
        let indices: Vec<usize> = matched.iter().map(|(i, _)| *i).collect();
        assert_eq!(indices, vec![0, 1, 2]);

        let (builtins, matched) = filter_theme_presets_indexed("emerald", &custom);
        assert!(builtins.is_empty());
        assert_eq!(matched.len(), 1);
        assert_eq!(matched[0].0, 1);
        assert_eq!(matched[0].1.id, "custom:dark_emerald");

        let (builtins, matched) = filter_theme_presets_indexed("DARK", &custom);
        assert_eq!(
            builtins,
            vec![BuiltInTheme::VsCodeDark, BuiltInTheme::SlateDark]
        );
        let pairs: Vec<(usize, &str)> = matched.iter().map(|(i, p)| (*i, p.id.as_str())).collect();
        assert_eq!(
            pairs,
            vec![(1, "custom:dark_emerald"), (2, "custom:nord_dark")]
        );
    }

    #[test]
    fn preset_grid_row_slicing_handles_empty_partial_and_multi_row() {
        assert_eq!(PRESET_GRID_COLS, 5);
        assert_eq!(preset_row_count(0), 0);
        assert_eq!(preset_row_count(5), 1);
        assert_eq!(preset_row_count(6), 2);
        assert_eq!(preset_row_count(12), 3);

        assert_eq!(preset_row_slice(0, 12), 0..5);
        assert_eq!(preset_row_slice(1, 12), 5..10);
        assert_eq!(preset_row_slice(2, 12), 10..12);
        assert_eq!(preset_row_slice(3, 12), 12..12);
    }
}
