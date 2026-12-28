use gpui::{
    div, prelude::*, px, AnyElement, Context, FontWeight, IntoElement, MouseButton, Window,
};
use trophy_core::ipc::DaemonRequest;
use trophy_core::models::{CompressionStatus, Encoder};

use crate::app::{
    compute_unsaved_storage_bytes, format_bytes, format_keybind_parts, NavFilter, Route, TrophyApp,
};
use crate::theme;

const SIDEBAR_WIDTH: f32 = 260.0;
const BYTES_PER_GB: f64 = 1024.0 * 1024.0 * 1024.0;

pub fn render_sidebar(app: &TrophyApp, _window: &mut Window, cx: &mut Context<TrophyApp>) -> AnyElement {
    let total_count = app.clips.len();
    let saved_count = app.clips.iter().filter(|c| c.is_saved).count();
    let compressing_count = app
        .clips
        .iter()
        .filter(|c| {
            matches!(
                c.compression_status,
                CompressionStatus::Queued | CompressionStatus::Compressing
            )
        })
        .count();

    let unsaved_bytes = compute_unsaved_storage_bytes(&app.clips);
    let max_bytes = app.settings.max_unsaved_gb.saturating_mul(1024 * 1024 * 1024);
    let usage_ratio = if max_bytes > 0 {
        (unsaved_bytes as f64 / max_bytes as f64).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let bar_color = if usage_ratio >= 0.9 {
        theme::color(theme::DANGER_RED)
    } else {
        theme::color(theme::ACCENT_BLUE)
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
        .bg(theme::color(theme::BG_SIDEBAR))
        .border_r_1()
        .border_color(theme::color(theme::BORDER_SHELL))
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
                .border_color(theme::color(theme::BORDER_SHELL))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2p5()
                        .child(
                            div()
                                .size(px(26.0))
                                .rounded(px(6.0))
                                .bg(theme::color(theme::ACCENT_BLUE))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_sm()
                                .font_weight(FontWeight::BOLD)
                                .text_color(theme::color(theme::TEXT_PRIMARY))
                                .child("T"),
                        )
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::BOLD)
                                .text_color(theme::color(theme::TEXT_PRIMARY))
                                .child("TROPHY"),
                        ),
                )
                .child(
                    div()
                        .px_1p5()
                        .py_0p5()
                        .rounded(px(4.0))
                        .bg(theme::color(theme::BG_CARD))
                        .border_1()
                        .border_color(theme::color(theme::BORDER_DIV))
                        .font_family(theme::FONT_MONO)
                        .text_size(px(10.0))
                        .text_color(theme::color(theme::TEXT_SECONDARY))
                        .child("LINUX"),
                ),
        )
        // Scrollable middle section
        .child(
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
                        .bg(theme::color(theme::BG_CARD))
                        .border_1()
                        .border_color(theme::color(theme::BORDER_DIV))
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
                                                theme::color(theme::TEXT_MUTED)
                                            },
                                        ))
                                        .child(
                                            div()
                                                .text_size(px(11.0))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(if replay_active {
                                                    theme::color(theme::TEXT_PRIMARY)
                                                } else {
                                                    theme::color(theme::TEXT_SECONDARY)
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
                                        .text_color(theme::color(theme::TEXT_MUTED))
                                        .child(format!("{}s", app.status.replay_length_secs)),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(theme::color(theme::TEXT_SECONDARY))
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
                                    el.bg(theme::color(theme::BG_CONTROL))
                                        .border_color(theme::color(theme::BORDER_CONTROL))
                                        .text_color(theme::color(theme::TEXT_PRIMARY))
                                        .hover(|s| s.bg(theme::with_alpha(theme::DANGER_RED, 0.16)))
                                        .child("Stop Replay")
                                })
                                .when(!replay_active, |el| {
                                    el.bg(theme::color(theme::ACCENT_BLUE))
                                        .border_color(theme::color(theme::ACCENT_BLUE))
                                        .text_color(theme::color(theme::TEXT_PRIMARY))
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
                                            .text_color(theme::color(theme::TEXT_MUTED))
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
                                                    .bg(theme::with_alpha(theme::ACCENT_BLUE, 0.16))
                                                    .border_1()
                                                    .border_color(theme::with_alpha(
                                                        theme::ACCENT_BLUE_TEXT,
                                                        0.45,
                                                    ))
                                                    .font_family(theme::FONT_MONO)
                                                    .text_size(px(10.0))
                                                    .text_color(theme::color(theme::ACCENT_BLUE_TEXT))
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
                        .child(section_heading("LIBRARY"))
                        .child(nav_item(
                            "nav-all-clips",
                            "All Clips",
                            total_count,
                            on_library && app.filter.nav == NavFilter::All,
                            theme::TEXT_PRIMARY,
                            cx.listener(|this, _, window, cx| {
                                this.filter.select_sidebar_nav(NavFilter::All);
                                this.clear_bulk_selection();
                                this.reset_library_scroll();
                                this.navigate(Route::Library, window, cx);
                            }),
                        ))
                        .child(nav_item(
                            "nav-saved-clips",
                            "★ Saved",
                            saved_count,
                            on_library && app.filter.nav == NavFilter::Saved,
                            theme::SAVED_GOLD_TEXT,
                            cx.listener(|this, _, window, cx| {
                                this.filter.select_sidebar_nav(NavFilter::Saved);
                                this.clear_bulk_selection();
                                this.reset_library_scroll();
                                this.navigate(Route::Library, window, cx);
                            }),
                        ))
                        .child(nav_item(
                            "nav-compressing",
                            "Compressing",
                            compressing_count,
                            on_library && app.filter.nav == NavFilter::Compressing,
                            theme::ACCENT_BLUE_TEXT,
                            cx.listener(|this, _, window, cx| {
                                this.filter.select_sidebar_nav(NavFilter::Compressing);
                                this.clear_bulk_selection();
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
                        .child(section_heading("GAMES"))
                        .when(app.games.is_empty(), |el| {
                            el.child(
                                div()
                                    .px_2p5()
                                    .py_1p5()
                                    .text_size(px(12.0))
                                    .text_color(theme::color(theme::TEXT_MUTED))
                                    .child("No games tagged yet"),
                            )
                        })
                        .children(app.games.iter().map(|game| {
                            let game_name = game.game_name.clone();
                            let active =
                                on_library && app.filter.nav == NavFilter::Game(game_name.clone());
                            let click_name = game_name.clone();
                            nav_item(
                                format!("nav-game-{game_name}"),
                                &game_name,
                                game.clip_count as usize,
                                active,
                                theme::TEXT_LABEL,
                                cx.listener(move |this, _, window, cx| {
                                    this.filter
                                        .select_sidebar_nav(NavFilter::Game(click_name.clone()));
                                    this.clear_bulk_selection();
                                    this.reset_library_scroll();
                                    this.navigate(Route::Library, window, cx);
                                }),
                            )
                        })),
                ),
        )
        // Bottom pinned storage meter + Settings
        .child(
            div()
                .flex_none()
                .p_3()
                .border_t_1()
                .border_color(theme::color(theme::BORDER_SHELL))
                .flex()
                .flex_col()
                .gap_2p5()
                .child(
                    div()
                        .p_2p5()
                        .rounded(px(8.0))
                        .bg(theme::color(theme::BG_CARD))
                        .border_1()
                        .border_color(theme::color(theme::BORDER_DIV))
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
                                        .text_color(theme::color(theme::TEXT_LABEL))
                                        .child("Unsaved Storage"),
                                )
                                .child(
                                    div()
                                        .font_family(theme::FONT_MONO)
                                        .text_size(px(10.0))
                                        .text_color(theme::color(theme::TEXT_SECONDARY))
                                        .child(storage_label),
                                ),
                        )
                        .child(
                            div()
                                .w_full()
                                .h(px(6.0))
                                .rounded_full()
                                .bg(theme::color(theme::BG_SIDEBAR))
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
                                    .text_color(theme::color(theme::TEXT_MUTED))
                                    .child(format!(
                                        "Auto-prune: {}d max · ★ Saved protected",
                                        app.settings.max_unsaved_days
                                    )),
                            )
                        }),
                )
                .child(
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
                        .when(on_settings, |el| {
                            el.bg(theme::with_alpha(theme::ACCENT_BLUE, 0.18))
                                .border_color(theme::with_alpha(theme::ACCENT_BLUE_TEXT, 0.5))
                                .text_color(theme::color(theme::TEXT_PRIMARY))
                        })
                        .when(!on_settings, |el| {
                            el.bg(theme::color(theme::BG_CONTROL))
                                .border_color(theme::color(theme::BORDER_CONTROL))
                                .text_color(theme::color(theme::TEXT_LABEL))
                                .hover(|s| s.bg(theme::color(theme::BG_CARD)))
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
                ),
        )
        .into_any_element()
}

fn section_heading(title: &'static str) -> impl IntoElement {
    div()
        .px_2p5()
        .pb_0p5()
        .text_size(px(10.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme::color(theme::TEXT_MUTED))
        .child(title)
}

fn nav_item(
    id: impl Into<gpui::ElementId>,
    label: &str,
    count: usize,
    active: bool,
    accent_hex: u32,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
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
            el.bg(theme::with_alpha(theme::ACCENT_BLUE, 0.16))
                .border_color(theme::color(theme::ACCENT_BLUE_TEXT))
                .text_color(theme::color(theme::TEXT_PRIMARY))
        })
        .when(!active, |el| {
            el.border_color(theme::with_alpha(theme::BG_SIDEBAR, 0.0))
                .text_color(theme::color(accent_hex))
                .hover(|s| s.bg(theme::color(theme::BG_CARD)))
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
                    theme::color(theme::ACCENT_BLUE_TEXT)
                } else {
                    theme::color(theme::TEXT_MUTED)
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
