use std::ops::Range;
use std::path::PathBuf;

use gpui::{
    container_query, deferred, div, img, prelude::*, px, relative, uniform_list, AnyElement,
    Context, Entity, FontWeight, IntoElement, MouseButton, ObjectFit, Window,
};
use trophy_core::ipc::DaemonRequest;
use trophy_core::models::{ClipSummary, CompressionStatus};

use crate::app::{
    format_bytes, format_duration, format_relative_time, status_banner_style, NavFilter, Route,
    SortOrder, StatusBanner, TrophyApp,
};
use crate::theme;
use crate::thumbnail_cache::LruThumbnailCache;

pub const LIBRARY_GRID_COLS: usize = 5;
pub const LIBRARY_VISIBLE_ROWS: usize = 4;
const GRID_GAP: f32 = 12.0;
const GRID_PAD_X: f32 = 24.0;
const GRID_PAD_Y: f32 = 20.0;
const HEADER_AREA_HEIGHT: f32 = 40.0;
const CARD_FOOTER_HEIGHT: f32 = 56.0;
const MIN_CELL_WIDTH: f32 = 130.0;
const MIN_CELL_HEIGHT: f32 = 148.0;

pub fn library_row_count(clip_count: usize) -> usize {
    clip_count.div_ceil(LIBRARY_GRID_COLS)
}

pub fn library_row_slice(row_index: usize, clip_count: usize) -> (usize, usize) {
    let start = row_index.saturating_mul(LIBRARY_GRID_COLS).min(clip_count);
    let end = start.saturating_add(LIBRARY_GRID_COLS).min(clip_count);
    (start, end)
}

/// Computes fixed `(cell_width, cell_height)` for a 4-row × 5-column viewport grid.
/// Cell dimensions depend strictly on viewport bounds — never on the number of stored clips.
pub fn compute_library_cell_size(container_width: f32, container_height: f32) -> (f32, f32) {
    let usable_w = (container_width
        - GRID_PAD_X * 2.0
        - GRID_GAP * (LIBRARY_GRID_COLS as f32 - 1.0))
        .max(0.0);
    let cell_w = (usable_w / LIBRARY_GRID_COLS as f32)
        .floor()
        .max(MIN_CELL_WIDTH);

    let usable_h = (container_height
        - GRID_PAD_Y * 2.0
        - HEADER_AREA_HEIGHT
        - GRID_GAP * (LIBRARY_VISIBLE_ROWS as f32 - 1.0))
        .max(0.0);
    let cell_h = (usable_h / LIBRARY_VISIBLE_ROWS as f32)
        .floor()
        .max(MIN_CELL_HEIGHT);

    (cell_w, cell_h)
}

pub fn render_library(app: &TrophyApp, _window: &mut Window, cx: &mut Context<TrophyApp>) -> AnyElement {
    let p = theme::active();
    let heading = match &app.filter.nav {
        NavFilter::All => "All Clips".to_string(),
        NavFilter::Saved => "Saved Clips".to_string(),
        NavFilter::Compressing => "Compressing".to_string(),
        NavFilter::Game(game) => game.clone(),
    };
    let has_active_filters = !app.filter.search.trim().is_empty()
        || app.filter.game_filter.is_some()
        || app.filter.saved_only
        || app.filter.nav != NavFilter::All;

    let clip_count = app.filtered_clip_count;
    let total_count = app.stats.total_count;
    let row_count = library_row_count(clip_count);
    if row_count <= LIBRARY_VISIBLE_ROWS {
        app.reset_library_scroll();
    }

    let header_el = render_library_header(app, &heading, clip_count, p, cx);
    let scroll_handle = app.library_scroll_handle.clone();
    let entity = cx.entity().clone();
    let query = app.filter.to_clip_query();
    let thumbnail_cache = app.thumbnail_cache.clone();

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
                if this.search_focused || this.search_selected_all {
                    this.search_focused = false;
                    this.search_selected_all = false;
                    cx.notify();
                }
            }),
        )
        // Preflight missing-dependencies banner
        .when_some(app.preflight_banner.clone(), |el, banner| {
            el.child(render_banner(
                "preflight-banner",
                theme::DANGER_RED,
                theme::DANGER_RED,
                "Missing dependencies",
                &banner,
                None,
            ))
        })
        // Transient notice / IPC error banner
        .when_some(app.status_banner.clone(), |el, banner| {
            let (bg_accent, text_accent, title) = status_banner_style(banner.kind);
            el.child(render_banner(
                "status-banner",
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
        // Top toolbar
        .child(render_toolbar(app, p, cx))
        // Main virtualized scrollable library region
        .child(
            div()
                .flex_1()
                .min_h_0()
                .w_full()
                .child(container_query(move |container_size, _window, _cx| {
                    let (cell_w, cell_h) = compute_library_cell_size(
                        container_size.width.as_f32(),
                        container_size.height.as_f32(),
                    );
                    let row_width = cell_w * LIBRARY_GRID_COLS as f32
                        + GRID_GAP * (LIBRARY_GRID_COLS as f32 - 1.0);
                    let row_height = cell_h + GRID_GAP;

                    div()
                        .size_full()
                        .overflow_hidden()
                        .px(px(GRID_PAD_X))
                        .pt(px(GRID_PAD_Y))
                        .pb(px((GRID_PAD_Y - GRID_GAP).max(0.0)))
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .flex_none()
                                .h(px(HEADER_AREA_HEIGHT))
                                .pb(px(GRID_GAP))
                                .flex()
                                .items_center()
                                .child(header_el),
                        )
                        .when(row_count == 0, |el| {
                            el.child(render_empty_state(total_count == 0, has_active_filters, p))
                        })
                        .when(row_count > 0, |el| {
                            let query_for_rows = query.clone();
                            let cache_for_rows = thumbnail_cache.clone();
                            let entity_for_rows = entity.clone();
                            el.child(
                                div().flex_1().min_h_0().w_full().overflow_hidden().child(
                                    uniform_list(
                                        "library-grid-rows",
                                        row_count,
                                        move |range: Range<usize>, _window, cx| {
                                            entity_for_rows.update(cx, |this, cx| {
                                                let in_bulk_mode = this.is_bulk_selecting();
                                                let hovered_id = this.hovered_clip_id;
                                                let range_start =
                                                    range.start.saturating_mul(LIBRARY_GRID_COLS);
                                                let range_end = range
                                                    .end
                                                    .saturating_mul(LIBRARY_GRID_COLS)
                                                    .min(clip_count);
                                                this.page_cache.ensure_range_loaded(
                                                    &this.db,
                                                    &query_for_rows,
                                                    range_start,
                                                    range_end,
                                                );
                                                for idx in range_start..range_end {
                                                    if let Some(card) =
                                                        this.page_cache.get_loaded(idx)
                                                    {
                                                        if let Some(path) =
                                                            card.valid_thumbnail_path.as_ref()
                                                        {
                                                            this.known_thumbnail_paths
                                                                .entry(card.summary.id)
                                                                .or_insert_with(|| path.clone());
                                                        }
                                                    }
                                                }
                                                let mut rows = Vec::with_capacity(range.len());

                                                for row_ix in range {
                                                    let (start, end) =
                                                        library_row_slice(row_ix, clip_count);
                                                    let row_cells: Vec<AnyElement> = (start..end)
                                                        .filter_map(|idx| {
                                                            let cached =
                                                                this.page_cache.get_loaded(idx)?;
                                                            let clip = &cached.summary;
                                                            let progress = this
                                                                .compression_progress
                                                                .get(&clip.id)
                                                                .copied();
                                                            let is_selected = this
                                                                .selected_clip_ids
                                                                .contains(&clip.id);
                                                            let is_hovered =
                                                                hovered_id == Some(clip.id);
                                                            let card = render_clip_card(
                                                                clip,
                                                                cached
                                                                    .valid_thumbnail_path
                                                                    .clone(),
                                                                &cache_for_rows,
                                                                progress,
                                                                is_selected,
                                                                is_hovered,
                                                                in_bulk_mode,
                                                                p,
                                                                cx,
                                                            );
                                                            Some(
                                                                div()
                                                                    .flex_none()
                                                                    .w(px(cell_w))
                                                                    .h(px(cell_h))
                                                                    .child(card)
                                                                    .into_any_element(),
                                                            )
                                                        })
                                                        .collect();

                                                    rows.push(
                                                        div()
                                                            .id(("library-row", row_ix))
                                                            .w(px(row_width))
                                                            .h(px(row_height))
                                                            .pb(px(GRID_GAP))
                                                            .flex()
                                                            .flex_row()
                                                            .gap(px(GRID_GAP))
                                                            .children(row_cells)
                                                            .into_any_element(),
                                                    );
                                                }

                                                rows
                                            })
                                        },
                                    )
                                    .size_full()
                                    .track_scroll(&scroll_handle),
                                ),
                            )
                        })
                })),
        )
        .into_any_element()
}

fn render_library_header(
    app: &TrophyApp,
    heading: &str,
    clip_count: usize,
    p: theme::ThemePalette,
    cx: &mut Context<TrophyApp>,
) -> AnyElement {
    let canvas_ink = p.canvas_ink();
    let control_ink = p.control_ink();
    let selected_count = app.selected_clip_ids.len();
    let target_saved = app.bulk_save_target_saved;

    div()
        .w_full()
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .child(
            div()
                .flex()
                .items_baseline()
                .gap_2p5()
                .child(
                    div()
                        .text_lg()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::color(canvas_ink.primary))
                        .child(heading.to_string()),
                )
                .child(
                    div()
                        .font_family(theme::FONT_MONO)
                        .text_size(px(12.0))
                        .text_color(theme::color(canvas_ink.secondary))
                        .child(if clip_count == 1 {
                            "1 clip".to_string()
                        } else {
                            format!("{clip_count} clips")
                        }),
                ),
        )
        .when(selected_count > 0, |el| {
            el.child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .h(px(28.0))
                            .px_2p5()
                            .rounded(px(6.0))
                            .bg(theme::with_alpha(p.accent, 0.16))
                            .border_1()
                            .border_color(theme::with_alpha(p.accent_text, 0.45))
                            .flex()
                            .items_center()
                            .font_family(theme::FONT_MONO)
                            .text_size(px(11.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme::color(p.accent_text))
                            .child(format!("{selected_count} selected")),
                    )
                    .when(selected_count < clip_count, |el| {
                        el.child(
                            div()
                                .id("bulk-select-all")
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
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme::color(control_ink.label))
                                .hover(move |s| s.bg(theme::color(p.bg_card)))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.select_all_filtered_clips(window, cx);
                                }))
                                .child("Select All"),
                        )
                    })
                    .child(
                        div()
                            .id("bulk-save-btn")
                            .cursor_pointer()
                            .h(px(28.0))
                            .px_2p5()
                            .rounded(px(6.0))
                            .border_1()
                            .flex()
                            .items_center()
                            .text_size(px(11.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .when(target_saved, |el| {
                                let bulk_save_bg =
                                    theme::blend_over(theme::SAVED_GOLD, p.bg_canvas, 0.18);
                                let bulk_save_hover_bg =
                                    theme::blend_over(theme::SAVED_GOLD, p.bg_canvas, 0.28);
                                let bulk_save_text = theme::ensure_min_contrast(
                                    canvas_ink.saved_text,
                                    bulk_save_bg,
                                    4.5,
                                );
                                let bulk_save_hover_text = theme::ensure_min_contrast(
                                    canvas_ink.saved_text,
                                    bulk_save_hover_bg,
                                    4.5,
                                );
                                el.bg(theme::with_alpha(theme::SAVED_GOLD, 0.18))
                                    .border_color(theme::color(theme::SAVED_GOLD))
                                    .text_color(theme::color(bulk_save_text))
                                    .hover(move |s| {
                                        s.bg(theme::with_alpha(theme::SAVED_GOLD, 0.28))
                                            .text_color(theme::color(bulk_save_hover_text))
                                    })
                                    .child("★ Save")
                            })
                            .when(!target_saved, |el| {
                                el.bg(theme::color(p.bg_control))
                                    .border_color(theme::color(p.border_control))
                                    .text_color(theme::color(control_ink.label))
                                    .hover(move |s| s.bg(theme::color(p.bg_card)))
                                    .child("☆ Unsave")
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.bulk_set_saved(target_saved, cx);
                            })),
                    )
                    .when(!app.bulk_delete_confirm, |el| {
                        el.child(
                            div()
                                .id("bulk-delete-btn")
                                .cursor_pointer()
                                .h(px(28.0))
                                .px_2p5()
                                .rounded(px(6.0))
                                .bg(theme::with_alpha(theme::DANGER_RED, 0.16))
                                .border_1()
                                .border_color(theme::with_alpha(theme::DANGER_RED, 0.55))
                                .flex()
                                .items_center()
                                .text_size(px(11.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme::color(theme::DANGER_RED))
                                .hover(|s| s.bg(theme::with_alpha(theme::DANGER_RED, 0.26)))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.bulk_delete_confirm = true;
                                    cx.notify();
                                }))
                                .child("Delete"),
                        )
                        .child(
                            div()
                                .id("bulk-cancel-btn")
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
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme::color(control_ink.label))
                                .hover(move |s| s.bg(theme::color(p.bg_card)))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.clear_bulk_selection();
                                    cx.notify();
                                }))
                                .child("Cancel"),
                        )
                    })
                    .when(app.bulk_delete_confirm, |el| {
                        el.child(
                            div()
                                .id("bulk-delete-confirm-btn")
                                .cursor_pointer()
                                .h(px(28.0))
                                .px_2p5()
                                .rounded(px(6.0))
                                .bg(theme::color(theme::DANGER_RED))
                                .border_1()
                                .border_color(theme::color(theme::DANGER_RED))
                                .flex()
                                .items_center()
                                .text_size(px(11.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(gpui::white())
                                .hover(|s| s.opacity(0.9))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.bulk_delete_selected(cx);
                                }))
                                .child(format!("Confirm Delete ({selected_count})")),
                        )
                        .child(
                            div()
                                .id("bulk-delete-cancel-btn")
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
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme::color(control_ink.label))
                                .hover(move |s| s.bg(theme::color(p.bg_card)))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.bulk_delete_confirm = false;
                                    cx.notify();
                                }))
                                .child("Cancel"),
                        )
                    }),
            )
        })
        .into_any_element()
}

type BannerDismissHandler = Box<dyn Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static>;

pub(crate) fn render_banner(
    id: &'static str,
    bg_accent: u32,
    text_accent: u32,
    title: &'static str,
    message: &str,
    on_dismiss: Option<BannerDismissHandler>,
) -> AnyElement {
    let p = theme::active();
    let canvas_ink = p.canvas_ink();
    div()
        .id(id)
        .flex_none()
        .px_6()
        .py_2p5()
        .bg(theme::with_alpha(bg_accent, 0.14))
        .border_b_1()
        .border_color(theme::with_alpha(bg_accent, 0.45))
        .flex()
        .items_center()
        .justify_between()
        .gap_4()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2p5()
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
                    .id("dismiss-banner")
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

fn render_toolbar(app: &TrophyApp, p: theme::ThemePalette, cx: &mut Context<TrophyApp>) -> AnyElement {
    let canvas_ink = p.canvas_ink();
    let sidebar_ink = p.sidebar_ink();
    let control_ink = p.control_ink();
    let active_game = app.filter.active_game();
    let active_game_label = match active_game {
        Some(name) => gpui::SharedString::from(name.to_string()),
        None => gpui::SharedString::new_static("All Games"),
    };
    let sort_label = match app.filter.sort {
        SortOrder::Newest => "Newest",
        SortOrder::Oldest => "Oldest",
        SortOrder::Largest => "Largest",
    };

    let search_text = app.filter.search.as_str();
    let search_focused = app.search_focused;
    let saved_only = app.filter.saved_only;
    let replay_active = app.status.replay_active;
    let replay_len = app.status.replay_length_secs;

    div()
        .flex_none()
        .px_6()
        .h(px(56.0))
        .border_b_1()
        .border_color(theme::color(p.border_shell))
        .bg(theme::color(p.bg_canvas))
        .flex()
        .items_center()
        .gap_2p5()
        // Search box
        .child(
            div()
                .id("library-search-box")
                .flex_1()
                .min_w(px(200.0))
                .max_w(px(420.0))
                .h(px(34.0))
                .px_3()
                .rounded(px(6.0))
                .bg(theme::color(p.bg_sidebar))
                .border_1()
                .border_color(if search_focused {
                    theme::color(p.accent_text_on(p.bg_sidebar))
                } else {
                    theme::color(p.border_control)
                })
                .flex()
                .items_center()
                .gap_2()
                .cursor_text()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        this.game_dropdown_open = false;
                        this.sort_dropdown_open = false;
                        this.search_focused = true;
                        this.search_selected_all = false;
                        this.search_focus.focus(window, cx);
                        cx.notify();
                    }),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(theme::color(sidebar_ink.muted))
                        .child("⌕"),
                )
                .when(
                    search_focused && app.search_selected_all && !search_text.is_empty(),
                    |el| {
                        el.child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .flex()
                                .items_center()
                                .child(
                                    div()
                                        .max_w_full()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .px_1()
                                        .rounded(px(3.0))
                                        .bg(theme::with_alpha(p.accent, 0.45))
                                        .text_size(px(12.0))
                                        .text_color(theme::color(sidebar_ink.primary))
                                        .child(search_text.to_string()),
                                ),
                        )
                    },
                )
                .when(
                    !(search_focused && app.search_selected_all && !search_text.is_empty()),
                    |el| {
                        el.child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(12.0))
                                .text_ellipsis()
                                .text_color(if search_text.is_empty() {
                                    theme::color(sidebar_ink.muted)
                                } else {
                                    theme::color(sidebar_ink.primary)
                                })
                                .child(if search_text.is_empty() {
                                    if search_focused {
                                        gpui::SharedString::new_static("|")
                                    } else {
                                        gpui::SharedString::new_static(
                                            "Search clips, games, notes...",
                                        )
                                    }
                                } else if search_focused {
                                    gpui::SharedString::from(format!("{search_text}|"))
                                } else {
                                    gpui::SharedString::from(search_text.to_string())
                                }),
                        )
                    },
                )
                .when(!search_text.is_empty(), |el| {
                    el.child(
                        div()
                            .id("clear-search-btn")
                            .cursor_pointer()
                            .text_size(px(12.0))
                            .text_color(theme::color(sidebar_ink.muted))
                            .hover(move |s| s.text_color(theme::color(sidebar_ink.primary)))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.filter.search.clear();
                                    this.search_selected_all = false;
                                    this.prune_selection_to_active_filter();
                                    this.reset_library_scroll();
                                    cx.notify();
                                }),
                            )
                            .child("×"),
                    )
                }),
        )
        // Game filter dropdown
        .child(
            div()
                .relative()
                .child(
                    div()
                        .id("game-filter-btn")
                        .cursor_pointer()
                        .h(px(34.0))
                        .px_3()
                        .rounded(px(6.0))
                        .bg(theme::color(p.bg_control))
                        .border_1()
                        .border_color(if active_game.is_some() {
                            theme::color(p.accent_text)
                        } else {
                            theme::color(p.border_control)
                        })
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_size(px(12.0))
                        .text_color(theme::color(control_ink.label))
                        .hover(move |s| s.bg(theme::color(p.bg_card)))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.game_dropdown_open = !this.game_dropdown_open;
                            this.sort_dropdown_open = false;
                            cx.notify();
                        }))
                        .child(active_game_label)
                        .child(
                            div()
                                .text_size(px(10.0))
                                .text_color(theme::color(control_ink.muted))
                                .child("▾"),
                        ),
                )
                .when(app.game_dropdown_open, |el| {
                    el.child(
                        deferred(
                            div()
                                .absolute()
                                .top(px(38.0))
                                .left_0()
                                .occlude()
                                .min_w(px(180.0))
                                .py_1()
                                .rounded(px(6.0))
                                .bg(theme::color(p.bg_card))
                                .border_1()
                                .border_color(theme::color(p.border_control))
                                .shadow_lg()
                                .flex()
                                .flex_col()
                                .child(dropdown_option(
                                    "game-opt-all",
                                    "All Games",
                                    active_game.is_none(),
                                    p,
                                    cx.listener(|this, _, _, cx| {
                                        this.filter.select_toolbar_game(None);
                                        this.game_dropdown_open = false;
                                        this.prune_selection_to_active_filter();
                                        this.reset_library_scroll();
                                        cx.notify();
                                    }),
                                ))
                                .children(app.games.iter().map(|game| {
                                    let selected = active_game == Some(game.game_name.as_str());
                                    let click_game = game.game_name.clone();
                                    dropdown_option(
                                        format!("game-opt-{}", game.game_name),
                                        &game.game_name,
                                        selected,
                                        p,
                                        cx.listener(move |this, _, _, cx| {
                                            this.filter
                                                .select_toolbar_game(Some(click_game.clone()));
                                            this.game_dropdown_open = false;
                                            this.prune_selection_to_active_filter();
                                            this.reset_library_scroll();
                                            cx.notify();
                                        }),
                                    )
                                })),
                        )
                        .with_priority(1),
                    )
                }),
        )
        // ★ Saved Only toggle
        .child(
            div()
                .id("saved-only-toggle")
                .cursor_pointer()
                .h(px(34.0))
                .px_3()
                .rounded(px(6.0))
                .border_1()
                .flex()
                .items_center()
                .gap_1p5()
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .when(saved_only, |el| {
                    el.bg(theme::with_alpha(theme::SAVED_GOLD, 0.2))
                        .border_color(theme::color(theme::SAVED_GOLD))
                        .text_color(theme::color(canvas_ink.saved_text))
                })
                .when(!saved_only, |el| {
                    el.bg(theme::color(p.bg_control))
                        .border_color(theme::color(p.border_control))
                        .text_color(theme::color(control_ink.label))
                        .hover(move |s| s.bg(theme::color(p.bg_card)))
                })
                .on_click(cx.listener(|this, _, _, cx| {
                    this.filter.saved_only = !this.filter.saved_only;
                    this.prune_selection_to_active_filter();
                    this.reset_library_scroll();
                    cx.notify();
                }))
                .child("★ Saved Only"),
        )
        // Sort dropdown
        .child(
            div()
                .relative()
                .child(
                    div()
                        .id("sort-filter-btn")
                        .cursor_pointer()
                        .h(px(34.0))
                        .px_3()
                        .rounded(px(6.0))
                        .bg(theme::color(p.bg_control))
                        .border_1()
                        .border_color(theme::color(p.border_control))
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_size(px(12.0))
                        .text_color(theme::color(control_ink.label))
                        .hover(move |s| s.bg(theme::color(p.bg_card)))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.sort_dropdown_open = !this.sort_dropdown_open;
                            this.game_dropdown_open = false;
                            cx.notify();
                        }))
                        .child(format!("Sort: {sort_label}"))
                        .child(
                            div()
                                .text_size(px(10.0))
                                .text_color(theme::color(control_ink.muted))
                                .child("▾"),
                        ),
                )
                .when(app.sort_dropdown_open, |el| {
                    el.child(
                        deferred(
                            div()
                                .absolute()
                                .top(px(38.0))
                                .right_0()
                                .occlude()
                                .min_w(px(140.0))
                                .py_1()
                                .rounded(px(6.0))
                                .bg(theme::color(p.bg_card))
                                .border_1()
                                .border_color(theme::color(p.border_control))
                                .shadow_lg()
                                .flex()
                                .flex_col()
                                .child(dropdown_option(
                                    "sort-newest",
                                    "Newest",
                                    app.filter.sort == SortOrder::Newest,
                                    p,
                                    cx.listener(|this, _, _, cx| {
                                        this.filter.sort = SortOrder::Newest;
                                        this.sort_dropdown_open = false;
                                        this.sync_filter_view();
                                        this.reset_library_scroll();
                                        cx.notify();
                                    }),
                                ))
                                .child(dropdown_option(
                                    "sort-oldest",
                                    "Oldest",
                                    app.filter.sort == SortOrder::Oldest,
                                    p,
                                    cx.listener(|this, _, _, cx| {
                                        this.filter.sort = SortOrder::Oldest;
                                        this.sort_dropdown_open = false;
                                        this.sync_filter_view();
                                        this.reset_library_scroll();
                                        cx.notify();
                                    }),
                                ))
                                .child(dropdown_option(
                                    "sort-largest",
                                    "Largest",
                                    app.filter.sort == SortOrder::Largest,
                                    p,
                                    cx.listener(|this, _, _, cx| {
                                        this.filter.sort = SortOrder::Largest;
                                        this.sort_dropdown_open = false;
                                        this.sync_filter_view();
                                        this.reset_library_scroll();
                                        cx.notify();
                                    }),
                                )),
                        )
                        .with_priority(1),
                    )
                }),
        )
        // Spacer
        .child(div().flex_1())
        // Primary CTA: Save Last <N>s
        .child(
            div()
                .id("save-last-cta")
                .cursor_pointer()
                .h(px(34.0))
                .px_3p5()
                .rounded(px(6.0))
                .when(replay_active, |el| {
                    el.bg(theme::color(p.accent))
                        .text_color(theme::color(p.on_accent))
                        .hover(|s| s.opacity(0.9))
                })
                .when(!replay_active, |el| {
                    el.bg(theme::color(p.bg_control))
                        .border_1()
                        .border_color(theme::color(p.border_control))
                        .text_color(theme::color(control_ink.muted))
                        .hover(move |s| {
                            s.bg(theme::color(p.bg_card))
                                .text_color(theme::color(p.card_ink().label))
                        })
                })
                .flex()
                .items_center()
                .gap_1p5()
                .text_size(px(12.0))
                .font_weight(FontWeight::SEMIBOLD)
                .on_click(cx.listener(|this, _, _, cx| {
                    if !this.status.replay_active {
                        this.status_banner = Some(StatusBanner::notice(
                            "Replay buffer is stopped. Click \"Start Replay\" in the sidebar first.",
                        ));
                        cx.notify();
                        return;
                    }
                    this.send_daemon_request(DaemonRequest::SaveClip, cx);
                }))
                .child(format!("Save Last {replay_len}s")),
        )
        .into_any_element()
}

fn dropdown_option(
    id: impl Into<gpui::ElementId>,
    label: &str,
    selected: bool,
    p: theme::ThemePalette,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    let card_ink = p.card_ink();
    let card_accent_text = p.accent_text_on(p.bg_card);
    div()
        .id(id.into())
        .cursor_pointer()
        .px_3()
        .py_1p5()
        .text_size(px(12.0))
        .text_color(if selected {
            theme::color(card_accent_text)
        } else {
            theme::color(card_ink.label)
        })
        .bg(if selected {
            theme::with_alpha(p.accent, 0.14)
        } else {
            theme::with_alpha(p.bg_card, 0.0)
        })
        .hover(move |s| s.bg(theme::color(p.bg_control)))
        .on_click(on_click)
        .child(label.to_string())
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_clip_card(
    clip: &ClipSummary,
    thumb_path: Option<PathBuf>,
    thumbnail_cache: &Entity<LruThumbnailCache>,
    compression_pct: Option<u8>,
    is_selected: bool,
    is_hovered: bool,
    in_bulk_mode: bool,
    p: theme::ThemePalette,
    cx: &mut Context<TrophyApp>,
) -> AnyElement {
    let card_ink = p.card_ink();
    let sidebar_ink = p.sidebar_ink();
    let viewport_accent_text = p.accent_text_on(p.bg_viewport);
    let clip_id = clip.id;
    let is_saved = clip.is_saved;
    let show_select_circle = in_bulk_mode || is_hovered || is_selected;
    let has_thumb = thumb_path.is_some();
    let track_badge = if clip.audio_track_count >= 2 {
        format!("{} TRK", clip.audio_track_count)
    } else {
        "1 TRK".to_string()
    };

    let compressing = matches!(
        clip.compression_status,
        CompressionStatus::Queued | CompressionStatus::Compressing
    );
    let compression_failed = clip.compression_status == CompressionStatus::Failed;
    let savings_label = clip.original_size_bytes.and_then(|orig| {
        if orig > clip.size_bytes && orig > 0 {
            let pct = ((orig - clip.size_bytes) as f64 / orig as f64 * 100.0).round() as u32;
            Some(format!("-{pct}%"))
        } else {
            None
        }
    });

    div()
        .id(("clip-card", clip_id as u64))
        .cursor_pointer()
        .size_full()
        .rounded(px(8.0))
        .overflow_hidden()
        .bg(theme::color(p.bg_card))
        .border_1()
        .when(is_selected, |el| {
            el.border_color(theme::color(p.accent_text_on(p.bg_card)))
        })
        .when(!is_selected, |el| {
            el.border_color(theme::color(p.border_div))
                .hover(move |s| s.border_color(theme::color(p.border_control)))
        })
        .flex()
        .flex_col()
        .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
            if *hovered {
                if this.hovered_clip_id != Some(clip_id) {
                    this.hovered_clip_id = Some(clip_id);
                    cx.notify();
                }
            } else if this.hovered_clip_id == Some(clip_id) {
                this.hovered_clip_id = None;
                cx.notify();
            }
        }))
        .on_click(cx.listener(move |this, _, window, cx| {
            if this.is_bulk_selecting() {
                this.toggle_clip_selection(clip_id, window, cx);
            } else {
                this.navigate(Route::Player(clip_id), window, cx);
            }
        }))
        // Thumbnail box (fills upper fixed cell region cleanly)
        .child(
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .w_full()
                .bg(theme::color(p.bg_viewport))
                .overflow_hidden()
                .when_some(thumb_path, |el, path| {
                    el.child(
                        img(path)
                            .image_cache(thumbnail_cache)
                            .size_full()
                            .object_fit(ObjectFit::Cover),
                    )
                })
                .when(!has_thumb, |el| {
                    el.child(
                        div()
                            .size_full()
                            .flex()
                            .flex_col()
                            .items_center()
                            .justify_center()
                            .gap_1()
                            .child(
                                div()
                                    .text_size(px(16.0))
                                    .text_color(theme::color(0x9D9D9D))
                                    .child("▶"),
                            )
                            .child(
                                div()
                                    .font_family(theme::FONT_MONO)
                                    .text_size(px(9.0))
                                    .text_color(theme::color(0x9D9D9D))
                                    .child(clip.game_name.clone()),
                            ),
                    )
                })
                // Top-left cluster: track badge + ★ SAVED / ☆ SAVE pill
                .child(
                    div()
                        .absolute()
                        .top_1p5()
                        .left_1p5()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(
                            div()
                                .px_1p5()
                                .py_0p5()
                                .rounded(px(4.0))
                                .bg(theme::with_alpha(p.bg_viewport, 0.85))
                                .border_1()
                                .border_color(theme::with_alpha(viewport_accent_text, 0.45))
                                .font_family(theme::FONT_MONO)
                                .text_size(px(9.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme::color(viewport_accent_text))
                                .child(track_badge),
                        )
                        .when(!in_bulk_mode, |el| {
                            el.child(
                                div()
                                    .id(("clip-save-toggle", clip_id as u64))
                                    .cursor_pointer()
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded(px(4.0))
                                    .border_1()
                                    .font_family(theme::FONT_MONO)
                                    .text_size(px(9.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .when(is_saved, |el| {
                                        el.bg(theme::with_alpha(theme::SAVED_GOLD, 0.9))
                                            .border_color(theme::color(theme::SAVED_GOLD_TEXT))
                                            .text_color(theme::color(p.bg_viewport))
                                            .child("★ SAVED")
                                    })
                                    .when(!is_saved, |el| {
                                        el.bg(theme::with_alpha(p.bg_viewport, 0.82))
                                            .border_color(theme::with_alpha(0xFFFFFF, 0.25))
                                            .text_color(gpui::white())
                                            .hover(|s| {
                                                s.border_color(theme::color(theme::SAVED_GOLD))
                                                    .text_color(theme::color(
                                                        theme::SAVED_GOLD_TEXT,
                                                    ))
                                            })
                                            .child("☆ SAVE")
                                    })
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation();
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.toggle_saved(clip_id, cx);
                                    })),
                            )
                        })
                        .when(in_bulk_mode && is_saved, |el| {
                            el.child(
                                div()
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded(px(4.0))
                                    .border_1()
                                    .font_family(theme::FONT_MONO)
                                    .text_size(px(9.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .bg(theme::with_alpha(theme::SAVED_GOLD, 0.9))
                                    .border_color(theme::color(theme::SAVED_GOLD_TEXT))
                                    .text_color(theme::color(p.bg_viewport))
                                    .child("★ SAVED"),
                            )
                        }),
                )
                // Top-right bulk selection circle (shown on hover or during bulk mode)
                .when(show_select_circle, |el| {
                    el.child(
                        div()
                            .id(("clip-select-circle", clip_id as u64))
                            .cursor_pointer()
                            .absolute()
                            .top_1p5()
                            .right_1p5()
                            .size(px(22.0))
                            .rounded_full()
                            .border_2()
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(is_selected, |el| {
                                el.bg(theme::color(p.accent))
                                    .border_color(theme::color(viewport_accent_text))
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(theme::color(p.on_accent))
                                    .child("✓")
                            })
                            .when(!is_selected, |el| {
                                el.bg(theme::with_alpha(p.bg_viewport, 0.72))
                                    .border_color(gpui::white())
                                    .hover(move |s| {
                                        s.border_color(theme::color(viewport_accent_text))
                                            .bg(theme::with_alpha(p.accent, 0.25))
                                    })
                            })
                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation();
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.toggle_clip_selection(clip_id, window, cx);
                            })),
                    )
                })
                // Bottom-right duration pill
                .child(
                    div()
                        .absolute()
                        .bottom_1p5()
                        .right_1p5()
                        .px_1p5()
                        .py_0p5()
                        .rounded(px(4.0))
                        .bg(theme::with_alpha(p.bg_viewport, 0.88))
                        .font_family(theme::FONT_MONO)
                        .text_size(px(9.0))
                        .text_color(gpui::white())
                        .child(format_duration(clip.duration_secs)),
                )
                // Bottom-left live compression status pill
                .when(compressing, |el| {
                    let pct = compression_pct.unwrap_or(0);
                    let label = if clip.compression_status == CompressionStatus::Queued {
                        "Queued".to_string()
                    } else {
                        format!("Compressing {pct}%")
                    };
                    el.child(
                        div()
                            .absolute()
                            .bottom_1p5()
                            .left_1p5()
                            .px_1p5()
                            .py_0p5()
                            .rounded(px(4.0))
                            .bg(theme::with_alpha(p.accent, 0.9))
                            .font_family(theme::FONT_MONO)
                            .text_size(px(9.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme::color(p.on_accent))
                            .child(label),
                    )
                    .child(
                        div()
                            .absolute()
                            .bottom_0()
                            .left_0()
                            .right_0()
                            .h(px(3.0))
                            .bg(theme::with_alpha(p.bg_viewport, 0.9))
                            .child(
                                div()
                                    .h_full()
                                    .bg(theme::color(viewport_accent_text))
                                    .w(relative(f32::from(pct.min(100)) / 100.0)),
                            ),
                    )
                })
                // Bottom-left failed compression pill (keeps footer height strictly fixed)
                .when(!compressing && compression_failed, |el| {
                    el.child(
                        div()
                            .absolute()
                            .bottom_1p5()
                            .left_1p5()
                            .px_1p5()
                            .py_0p5()
                            .rounded(px(4.0))
                            .bg(theme::with_alpha(theme::DANGER_RED, 0.9))
                            .font_family(theme::FONT_MONO)
                            .text_size(px(9.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(gpui::white())
                            .child("Compress failed"),
                    )
                }),
        )
        // Fixed-height card metadata footer
        .child(
            div()
                .flex_none()
                .h(px(CARD_FOOTER_HEIGHT))
                .px_2p5()
                .py_2()
                .overflow_hidden()
                .flex()
                .flex_col()
                .justify_between()
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::color(card_ink.primary))
                        .child(clip.title.clone()),
                )
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_1p5()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .px_1p5()
                                        .py_0p5()
                                        .rounded(px(4.0))
                                        .bg(theme::color(p.bg_sidebar))
                                        .border_1()
                                        .border_color(theme::color(p.border_div))
                                        .text_size(px(9.0))
                                        .text_color(theme::color(sidebar_ink.label))
                                        .text_ellipsis()
                                        .child(clip.game_name.clone()),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .text_size(px(10.0))
                                        .text_color(theme::color(card_ink.muted))
                                        .child(format_relative_time(clip.created_at)),
                                ),
                        )
                        .child(
                            div()
                                .flex_none()
                                .flex()
                                .items_center()
                                .gap_1()
                                .child(
                                    div()
                                        .font_family(theme::FONT_MONO)
                                        .text_size(px(10.0))
                                        .text_color(theme::color(card_ink.secondary))
                                        .child(format_bytes(clip.size_bytes)),
                                )
                                .when_some(savings_label, |el, delta| {
                                    el.child(
                                        div()
                                            .font_family(theme::FONT_MONO)
                                            .text_size(px(9.0))
                                            .text_color(theme::color(theme::SUCCESS_GREEN))
                                            .child(delta),
                                    )
                                }),
                        ),
                ),
        )
        .into_any_element()
}

fn render_empty_state(
    library_empty: bool,
    has_active_filters: bool,
    p: theme::ThemePalette,
) -> AnyElement {
    let card_ink = p.card_ink();
    let (title, body) = if library_empty {
        (
            "No clips yet",
            "Start the replay buffer in the sidebar and press your save hotkey (or click Save Last 30s) to capture your first moment.",
        )
    } else if has_active_filters {
        (
            "No matching clips",
            "Try clearing your search query, game filter, or Saved Only toggle.",
        )
    } else {
        ("No clips in this view", "Capture a clip to see it here.")
    };

    div()
        .w_full()
        .py_16()
        .rounded(px(8.0))
        .bg(theme::color(p.bg_card))
        .border_1()
        .border_color(theme::color(p.border_div))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_2()
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::color(card_ink.primary))
                .child(title),
        )
        .child(
            div()
                .max_w(px(420.0))
                .text_center()
                .text_size(px(12.0))
                .text_color(theme::color(card_ink.secondary))
                .child(body),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn library_cell_size_is_fixed_4x5_and_respects_minimums() {
        assert_eq!(LIBRARY_GRID_COLS, 5);
        assert_eq!(LIBRARY_VISIBLE_ROWS, 4);

        let (w_1440, h_1440) = compute_library_cell_size(1200.0, 804.0);
        assert_eq!((w_1440, h_1440), (220.0, 172.0));
        assert!(5.0 * w_1440 + 4.0 * GRID_GAP + 2.0 * GRID_PAD_X <= 1200.0);
        assert!(4.0 * h_1440 + 3.0 * GRID_GAP + 2.0 * GRID_PAD_Y + HEADER_AREA_HEIGHT <= 804.0);

        let (w_1920, h_1920) = compute_library_cell_size(1680.0, 1024.0);
        assert_eq!((w_1920, h_1920), (316.0, 227.0));

        assert_eq!(
            compute_library_cell_size(200.0, 200.0),
            (MIN_CELL_WIDTH, MIN_CELL_HEIGHT)
        );
    }

    #[test]
    fn library_row_count_and_row_slice_cover_empty_partial_and_multi_row_grids() {
        assert_eq!(library_row_count(0), 0);
        assert_eq!(library_row_count(1), 1);
        assert_eq!(library_row_count(5), 1);
        assert_eq!(library_row_count(6), 2);
        assert_eq!(library_row_count(23), 5);

        assert_eq!(library_row_slice(0, 0), (0, 0));
        assert_eq!(library_row_slice(0, 1), (0, 1));
        assert_eq!(library_row_slice(0, 5), (0, 5));
        assert_eq!(library_row_slice(0, 6), (0, 5));
        assert_eq!(library_row_slice(1, 6), (5, 6));
        assert_eq!(library_row_slice(4, 23), (20, 23));
        assert_eq!(library_row_slice(5, 23), (23, 23));
        assert_eq!(library_row_slice(99, 23), (23, 23));
    }
}
