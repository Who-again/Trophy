use gpui::{
    div, prelude::*, px, svg, AnyElement, Context, FontWeight, IntoElement, MouseButton, Window,
};
use trophy_core::ipc::DaemonRequest;
use trophy_core::models::Encoder;

use crate::app::{
    format_bytes, format_keybind_parts, NavFilter, Route, TrophyApp,
};
use crate::theme;
use crate::views::settings_view::{self, SettingsCategory};

const SIDEBAR_WIDTH: f32 = 260.0;
const BYTES_PER_GB: f64 = 1024.0 * 1024.0 * 1024.0;

pub const TROPHY_LOGO_FG_SVG: &[u8] = br##"<svg width="128" height="128" viewBox="0 0 128 128" fill="none" xmlns="http://www.w3.org/2000/svg"><g><g clip-path="url(#clip1)"><path transform="matrix(0.258819 0.965926 -0.965926 0.258819 32.663 89)" d="M20.24 8.641C20.898 12.951 18.738 17.203 14.868 19.212C10.998 21.221 6.278 20.542 3.132 17.523C-0.015 14.504 -0.889 9.816 0.958 5.867C2.806 1.917 6.964 -0.418 11.298 0.062L10.178 10.178Z" fill="#FFFFFF"/></g><g clip-path="url(#clip1)"><path transform="matrix(1 0 0 1 31 95)" d="M8.76 25.812L5.088 25.812L5.088 11.724L0.456 11.724L0.456 8.676L13.392 8.676L13.392 11.724L8.76 11.724ZM21.148 8.676Q27.844 8.676 27.844 13.668Q27.844 15.42 26.956 16.524Q26.068 17.628 24.748 18.252L29.62 25.812L25.42 25.812L21.604 19.236L19.564 19.236L19.564 25.812L15.892 25.812L15.892 8.676ZM21.076 11.532L19.564 11.532L19.564 16.404L21.076 16.404Q22.54 16.404 23.332 15.804Q24.124 15.204 24.124 13.836Q24.124 12.684 23.392 12.108Q22.66 11.532 21.076 11.532ZM47.242 17.22Q47.242 19.884 46.366 21.864Q45.49 23.844 43.69 24.948Q41.89 26.052 39.082 26.052Q36.298 26.052 34.486 24.948Q32.674 23.844 31.798 21.852Q30.922 19.86 30.922 17.196Q30.922 14.556 31.798 12.576Q32.674 10.596 34.486 9.504Q36.298 8.412 39.106 8.412Q41.89 8.412 43.702 9.504Q45.514 10.596 46.378 12.576Q47.242 14.556 47.242 17.22ZM34.786 17.22Q34.786 19.908 35.806 21.432Q36.826 22.956 39.082 22.956Q41.386 22.956 42.382 21.432Q43.378 19.908 43.378 17.22Q43.378 14.532 42.382 12.996Q41.386 11.46 39.106 11.46Q36.826 11.46 35.806 12.996Q34.786 14.532 34.786 17.22ZM56.002 8.676Q59.314 8.676 60.898 10.056Q62.482 11.436 62.482 13.956Q62.482 15.468 61.858 16.788Q61.234 18.108 59.782 18.924Q58.33 19.74 55.858 19.74L54.298 19.74L54.298 25.812L50.626 25.812L50.626 8.676ZM55.882 11.676L54.298 11.676L54.298 16.716L55.522 16.716Q57.034 16.716 57.91 16.116Q58.786 15.516 58.786 14.076Q58.786 12.924 58.078 12.3Q57.37 11.676 55.882 11.676ZM79.692 25.812L76.068 25.812L76.068 18.42L69.276 18.42L69.276 25.812L65.652 25.812L65.652 8.676L69.276 8.676L69.276 15.396L76.068 15.396L76.068 8.676L79.692 8.676ZM89.356 15.852L92.884 8.676L96.868 8.676L91.204 19.14L91.204 25.812L87.508 25.812L87.508 19.26L81.844 8.676L85.828 8.676Z" fill="#FFFFFF"/></g></g><defs><clipPath id="clip1"><path d="M0 0L128 0L128 128L0 128Z"/></clipPath></defs></svg>"##;

pub fn render_sidebar(app: &TrophyApp, _window: &mut Window, cx: &mut Context<TrophyApp>) -> AnyElement {
    let p = theme::active();
    let sidebar_ink = p.sidebar_ink();
    let card_ink = p.card_ink();
    let control_ink = p.control_ink();
    let sidebar_accent_text = p.accent_text_on(p.bg_sidebar);
    let card_accent_text = p.accent_text_on(p.bg_card);

    let total_count = app.stats.total_count;
    let saved_count = app.stats.saved_count;
    let compressing_count = app.stats.compressing_count;

    let unsaved_bytes = app.stats.unsaved_bytes;
    let max_bytes = app.settings.max_unsaved_gb.saturating_mul(1024 * 1024 * 1024);
    let usage_ratio = if max_bytes > 0 {
        (unsaved_bytes as f64 / max_bytes as f64).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let bar_color = if usage_ratio >= 0.9 {
        theme::color(theme::DANGER_RED)
    } else {
        theme::color(p.accent)
    };
    let storage_label = if max_bytes > 0 {
        format!(
            "{} / {:.0} GB",
            format_bytes(unsaved_bytes),
            max_bytes as f64 / BYTES_PER_GB
        )
    } else {
        format!("{} / Unlimited", format_bytes(unsaved_bytes))
    };

    let replay_active = app.status.replay_active;
    let keybind_parts = format_keybind_parts(&app.status.save_clip_keybind);
    let encoder_label = encoder_display_name(app.status.encoder);

    let on_library = app.route == Route::Library;
    let on_settings = app.route == Route::Settings;

    div()
        .w(px(SIDEBAR_WIDTH))
        .h_full()
        .flex_none()
        .flex()
        .flex_col()
        .bg(theme::color(p.bg_sidebar))
        .border_r_1()
        .border_color(theme::color(p.border_shell))
        // Brand header
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .px_4()
                .h(px(56.0))
                .flex_none()
                .border_b_1()
                .border_color(theme::color(p.border_shell))
                .child(
                    div()
                        .size(px(36.0))
                        .rounded(px(6.0))
                        .overflow_hidden()
                        .bg(theme::color(p.accent))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            svg()
                                .data(TROPHY_LOGO_FG_SVG)
                                .size(px(36.0))
                                .flex_none()
                                .text_color(theme::color(p.on_accent)),
                        ),
                )
                .child(
                    div()
                        .px_1p5()
                        .py_0p5()
                        .rounded(px(4.0))
                        .bg(theme::color(p.bg_card))
                        .border_1()
                        .border_color(theme::color(p.border_div))
                        .font_family(theme::FONT_MONO)
                        .text_size(px(10.0))
                        .text_color(theme::color(card_ink.secondary))
                        .child("LINUX"),
                ),
        )
        // Scrollable middle section
        .child(if on_settings {
            let active_category = app.settings_state.active_category;
            div()
                .id("sidebar-settings-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px_3()
                .py_3()
                .flex()
                .flex_col()
                .gap_4()
                .child(
                    div()
                        .id("nav-back-to-library")
                        .cursor_pointer()
                        .h(px(34.0))
                        .px_2p5()
                        .rounded(px(6.0))
                        .bg(theme::color(p.bg_control))
                        .border_1()
                        .border_color(theme::color(p.border_control))
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme::color(control_ink.label))
                        .hover(move |s| {
                            s.bg(theme::color(p.bg_card))
                                .text_color(theme::color(card_ink.label))
                        })
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.navigate(Route::Library, window, cx);
                        }))
                        .child("← Back to Library"),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(section_heading("SETTINGS", sidebar_ink.muted))
                        .children(SettingsCategory::ALL.into_iter().map(|category| {
                            settings_category_item(
                                category,
                                category == active_category,
                                p,
                                cx.listener(move |this, _, _, cx| {
                                    settings_view::select_category(this, category, cx);
                                }),
                            )
                        })),
                )
        } else {
            div()
                .id("sidebar-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px_3()
                .py_3()
                .flex()
                .flex_col()
                .gap_4()
                // Replay Status card
                .child(
                    div()
                        .p_3()
                        .rounded(px(8.0))
                        .bg(theme::color(p.bg_card))
                        .border_1()
                        .border_color(theme::color(p.border_div))
                        .flex()
                        .flex_col()
                        .gap_2p5()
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
                                        .child(div().size(px(8.0)).rounded_full().bg(
                                            if replay_active {
                                                theme::color(theme::DANGER_RED)
                                            } else {
                                                theme::color(card_ink.muted)
                                            },
                                        ))
                                        .child(
                                            div()
                                                .text_size(px(11.0))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(if replay_active {
                                                    theme::color(card_ink.primary)
                                                } else {
                                                    theme::color(card_ink.secondary)
                                                })
                                                .child(if replay_active {
                                                    "REPLAY ACTIVE"
                                                } else {
                                                    "REPLAY STOPPED"
                                                }),
                                        ),
                                )
                                .child(
                                    div()
                                        .font_family(theme::FONT_MONO)
                                        .text_size(px(10.0))
                                        .text_color(theme::color(card_ink.muted))
                                        .child(format!("{}s", app.status.replay_length_secs)),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(theme::color(card_ink.secondary))
                                .child(format!(
                                    "{encoder_label} · {}",
                                    if app.status.separate_audio_tracks {
                                        "2-track Opus"
                                    } else {
                                        "1-track audio"
                                    }
                                )),
                        )
                        .child(
                            div()
                                .id("sidebar-toggle-replay")
                                .cursor_pointer()
                                .h(px(30.0))
                                .rounded(px(6.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(12.0))
                                .font_weight(FontWeight::MEDIUM)
                                .border_1()
                                .when(replay_active, |el| {
                                    el.bg(theme::color(p.bg_control))
                                        .border_color(theme::color(p.border_control))
                                        .text_color(theme::color(control_ink.primary))
                                        .hover(|s| s.bg(theme::with_alpha(theme::DANGER_RED, 0.16)))
                                        .child("Stop Replay")
                                })
                                .when(!replay_active, |el| {
                                    el.bg(theme::color(p.accent))
                                        .border_color(theme::color(p.accent))
                                        .text_color(theme::color(p.on_accent))
                                        .hover(|s| s.opacity(0.9))
                                        .child("Start Replay")
                                })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let req = if this.status.replay_active {
                                        DaemonRequest::StopReplay
                                    } else {
                                        DaemonRequest::StartReplay
                                    };
                                    this.send_daemon_request(req, cx);
                                })),
                        )
                        .when(!keybind_parts.is_empty(), |el| {
                            el.child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .pt_0p5()
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(theme::color(card_ink.muted))
                                            .child("Save hotkey"),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_1()
                                            .children(keybind_parts.into_iter().map(|part| {
                                                div()
                                                    .px_1p5()
                                                    .py_0p5()
                                                    .rounded(px(4.0))
                                                    .bg(theme::with_alpha(p.accent, 0.16))
                                                    .border_1()
                                                    .border_color(theme::with_alpha(
                                                        card_accent_text,
                                                        0.45,
                                                    ))
                                                    .font_family(theme::FONT_MONO)
                                                    .text_size(px(10.0))
                                                    .text_color(theme::color(card_accent_text))
                                                    .child(part)
                                            })),
                                    ),
                            )
                        }),
                )
                // Primary library nav
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(section_heading("LIBRARY", sidebar_ink.muted))
                        .child(nav_item(
                            "nav-all-clips",
                            "All Clips",
                            total_count,
                            on_library && app.filter.nav == NavFilter::All,
                            sidebar_ink.primary,
                            card_ink.primary,
                            p,
                            cx.listener(|this, _, window, cx| {
                                this.filter.select_sidebar_nav(NavFilter::All);
                                this.clear_bulk_selection();
                                this.sync_filter_view();
                                this.reset_library_scroll();
                                this.navigate(Route::Library, window, cx);
                            }),
                        ))
                        .child(nav_item(
                            "nav-saved-clips",
                            "★ Saved",
                            saved_count,
                            on_library && app.filter.nav == NavFilter::Saved,
                            sidebar_ink.saved_text,
                            card_ink.saved_text,
                            p,
                            cx.listener(|this, _, window, cx| {
                                this.filter.select_sidebar_nav(NavFilter::Saved);
                                this.clear_bulk_selection();
                                this.sync_filter_view();
                                this.reset_library_scroll();
                                this.navigate(Route::Library, window, cx);
                            }),
                        ))
                        .child(nav_item(
                            "nav-compressing",
                            "Compressing",
                            compressing_count,
                            on_library && app.filter.nav == NavFilter::Compressing,
                            sidebar_accent_text,
                            card_accent_text,
                            p,
                            cx.listener(|this, _, window, cx| {
                                this.filter.select_sidebar_nav(NavFilter::Compressing);
                                this.clear_bulk_selection();
                                this.sync_filter_view();
                                this.reset_library_scroll();
                                this.navigate(Route::Library, window, cx);
                            }),
                        )),
                )
                // Auto-tagged games
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(section_heading("GAMES", sidebar_ink.muted))
                        .when(app.games.is_empty(), |el| {
                            el.child(
                                div()
                                    .px_2p5()
                                    .py_1p5()
                                    .text_size(px(12.0))
                                    .text_color(theme::color(sidebar_ink.muted))
                                    .child("No games tagged yet"),
                            )
                        })
                        .children(app.games.iter().map(|game| {
                            let active = on_library
                                && matches!(&app.filter.nav, NavFilter::Game(g) if g == &game.game_name);
                            let click_name = game.game_name.clone();
                            nav_item(
                                format!("nav-game-{}", game.game_name),
                                &game.game_name,
                                game.clip_count as usize,
                                active,
                                sidebar_ink.label,
                                card_ink.label,
                                p,
                                cx.listener(move |this, _, window, cx| {
                                    this.filter
                                        .select_sidebar_nav(NavFilter::Game(click_name.clone()));
                                    this.clear_bulk_selection();
                                    this.sync_filter_view();
                                    this.reset_library_scroll();
                                    this.navigate(Route::Library, window, cx);
                                }),
                            )
                        })),
                )
        })
        // Bottom pinned storage meter + Settings
        .child(
            div()
                .flex_none()
                .p_3()
                .border_t_1()
                .border_color(theme::color(p.border_shell))
                .flex()
                .flex_col()
                .gap_2p5()
                .child(
                    div()
                        .p_2p5()
                        .rounded(px(8.0))
                        .bg(theme::color(p.bg_card))
                        .border_1()
                        .border_color(theme::color(p.border_div))
                        .flex()
                        .flex_col()
                        .gap_1p5()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme::color(card_ink.label))
                                        .child("Unsaved Storage"),
                                )
                                .child(
                                    div()
                                        .font_family(theme::FONT_MONO)
                                        .text_size(px(10.0))
                                        .text_color(theme::color(card_ink.secondary))
                                        .child(storage_label),
                                ),
                        )
                        .child(
                            div()
                                .w_full()
                                .h(px(6.0))
                                .rounded_full()
                                .bg(theme::color(p.bg_sidebar))
                                .overflow_hidden()
                                .child(
                                    div()
                                        .h_full()
                                        .rounded_full()
                                        .bg(bar_color)
                                        .w(gpui::relative(usage_ratio as f32)),
                                ),
                        )
                        .when(app.settings.auto_prune_enabled, |el| {
                            el.child(
                                div()
                                    .text_size(px(10.0))
                                    .text_color(theme::color(card_ink.muted))
                                    .child(format!(
                                        "Auto-prune: {}d max · ★ Saved protected",
                                        app.settings.max_unsaved_days
                                    )),
                            )
                        }),
                )
                .when(!on_settings, |el| {
                    el.child(
                        div()
                            .id("nav-settings")
                            .cursor_pointer()
                            .h(px(34.0))
                            .px_2p5()
                            .rounded(px(6.0))
                            .flex()
                            .items_center()
                            .justify_between()
                            .border_1()
                            .bg(theme::color(p.bg_control))
                            .border_color(theme::color(p.border_control))
                            .text_color(theme::color(control_ink.label))
                            .hover(move |s| {
                                s.bg(theme::color(p.bg_card))
                                    .text_color(theme::color(card_ink.label))
                            })
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, window, cx| {
                                    this.navigate(Route::Settings, window, cx);
                                }),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child("⚙ Settings"),
                            ),
                    )
                }),
        )
        .into_any_element()
}

fn section_heading(title: &'static str, color_hex: u32) -> impl IntoElement {
    div()
        .px_2p5()
        .pb_0p5()
        .text_size(px(10.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme::color(color_hex))
        .child(title)
}

fn settings_category_item(
    category: SettingsCategory,
    active: bool,
    p: theme::ThemePalette,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    let sidebar_ink = p.sidebar_ink();
    let card_ink = p.card_ink();
    let sidebar_accent_text = p.accent_text_on(p.bg_sidebar);
    let id = match category {
        SettingsCategory::RecordingVideo => "nav-settings-recording-video",
        SettingsCategory::Audio => "nav-settings-audio",
        SettingsCategory::Keybinds => "nav-settings-keybinds",
        SettingsCategory::StorageExport => "nav-settings-storage-export",
        SettingsCategory::AppearanceSound => "nav-settings-appearance-sound",
    };

    div()
        .id(id)
        .cursor_pointer()
        .h(px(32.0))
        .px_2p5()
        .rounded(px(6.0))
        .flex()
        .items_center()
        .border_l(px(3.0))
        .when(active, |el| {
            el.bg(theme::with_alpha(p.accent, 0.16))
                .border_color(theme::color(sidebar_accent_text))
                .text_color(theme::color(sidebar_accent_text))
        })
        .when(!active, |el| {
            el.border_color(theme::with_alpha(p.bg_sidebar, 0.0))
                .text_color(theme::color(sidebar_ink.label))
                .hover(move |s| {
                    s.bg(theme::color(p.bg_card))
                        .text_color(theme::color(card_ink.label))
                })
        })
        .on_click(on_click)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(12.0))
                .font_weight(if active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::NORMAL
                })
                .text_ellipsis()
                .child(category.label()),
        )
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn nav_item(
    id: impl Into<gpui::ElementId>,
    label: &str,
    count: usize,
    active: bool,
    accent_hex: u32,
    hover_text_hex: u32,
    p: theme::ThemePalette,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    let sidebar_ink = p.sidebar_ink();
    let sidebar_accent_text = p.accent_text_on(p.bg_sidebar);
    div()
        .id(id.into())
        .cursor_pointer()
        .h(px(30.0))
        .px_2p5()
        .rounded(px(6.0))
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .border_l_2()
        .when(active, |el| {
            el.bg(theme::with_alpha(p.accent, 0.16))
                .border_color(theme::color(sidebar_accent_text))
                .text_color(theme::color(sidebar_ink.primary))
        })
        .when(!active, |el| {
            el.border_color(theme::with_alpha(p.bg_sidebar, 0.0))
                .text_color(theme::color(accent_hex))
                .hover(move |s| {
                    s.bg(theme::color(p.bg_card))
                        .text_color(theme::color(hover_text_hex))
                })
        })
        .on_click(on_click)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(12.0))
                .font_weight(if active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::NORMAL
                })
                .text_ellipsis()
                .child(label.to_string()),
        )
        .child(
            div()
                .font_family(theme::FONT_MONO)
                .text_size(px(11.0))
                .text_color(if active {
                    theme::color(sidebar_accent_text)
                } else {
                    theme::color(sidebar_ink.muted)
                })
                .child(count.to_string()),
        )
        .into_any_element()
}

pub fn encoder_display_name(encoder: Encoder) -> &'static str {
    match encoder {
        Encoder::NvencH264 => "NVENC H.264",
        Encoder::NvencHevc => "NVENC HEVC",
        Encoder::NvencAv1 => "NVENC AV1",
        Encoder::X264 => "x264 (CPU)",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trophy_logo_fg_svg_matches_verbatim_artwork() {
        let s = std::str::from_utf8(TROPHY_LOGO_FG_SVG).expect("utf-8 svg");
        assert!(s.contains("<svg") && s.contains(r#"viewBox="0 0 128 128""#));
        assert!(s.contains("M20.24 8.641"), "missing verbatim Pac-Man path");
        assert!(s.contains("M8.76 25.812"), "missing verbatim TROPHY path");
    }
}
