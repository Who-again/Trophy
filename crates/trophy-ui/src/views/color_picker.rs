use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, OnceLock};

use gpui::{
    canvas, div, img, prelude::*, px, relative, rgba, AnyElement, Bounds, Context, FontWeight,
    KeyDownEvent, MouseButton, MouseDownEvent, ObjectFit, Pixels, Point, RenderImage, Window,
};
use image::{Frame, RgbaImage};

use crate::app::{
    apply_text_backspace, apply_text_delete, apply_text_insert, apply_text_select_all, TrophyApp,
};
use crate::theme;

pub const POPOVER_WIDTH: f32 = 304.0;
pub const POPOVER_HEIGHT: f32 = 356.0;
pub const SV_DISPLAY_WIDTH: f32 = 272.0;
pub const SV_DISPLAY_HEIGHT: f32 = 164.0;
pub const HUE_DISPLAY_WIDTH: f32 = 272.0;
pub const HUE_DISPLAY_HEIGHT: f32 = 14.0;

pub const SV_IMAGE_WIDTH: u32 = 128;
pub const SV_IMAGE_HEIGHT: u32 = 80;
pub const HUE_BAR_WIDTH: u32 = 180;
pub const HUE_BAR_HEIGHT: u32 = 1;

static CACHED_HUE_BAR_IMAGE: OnceLock<Arc<RenderImage>> = OnceLock::new();

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorPickerTarget {
    Accent,
    MasterSurface,
    Canvas,
    Sidebar,
    Card,
    Control,
}

impl ColorPickerTarget {
    pub fn title(self) -> &'static str {
        match self {
            Self::Accent => "Accent Color",
            Self::MasterSurface => "Master Surface Tint",
            Self::Canvas => "Canvas Surface",
            Self::Sidebar => "Sidebar Surface",
            Self::Card => "Card Surface",
            Self::Control => "Control Surface",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickerInputField {
    Hex,
    R,
    G,
    B,
}

impl PickerInputField {
    pub fn next(self) -> Self {
        match self {
            Self::Hex => Self::R,
            Self::R => Self::G,
            Self::G => Self::B,
            Self::B => Self::Hex,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            Self::Hex => Self::B,
            Self::R => Self::Hex,
            Self::G => Self::R,
            Self::B => Self::G,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickerDragAxis {
    SvField,
    HueBar,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorPickerUpdate {
    Changed(u32),
    Committed(u32),
    Closed,
}

pub struct ColorPickerState {
    pub open: Option<ColorPickerTarget>,
    pub hue: f32,
    pub sat: f32,
    pub val: f32,
    pub hex_draft: String,
    pub r_draft: String,
    pub g_draft: String,
    pub b_draft: String,
    pub focused_input: Option<PickerInputField>,
    pub selected_all: bool,
    pub dragging: Option<PickerDragAxis>,
    pub sv_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub hue_bounds: Rc<Cell<Bounds<Pixels>>>,
    cached_sv_image: RefCell<Option<(u16, Arc<RenderImage>)>>,
}

impl Default for ColorPickerState {
    fn default() -> Self {
        Self {
            open: None,
            hue: 0.0,
            sat: 0.0,
            val: 0.0,
            hex_draft: "#000000".to_string(),
            r_draft: "0".to_string(),
            g_draft: "0".to_string(),
            b_draft: "0".to_string(),
            focused_input: None,
            selected_all: false,
            dragging: None,
            sv_bounds: Rc::new(Cell::new(Bounds::default())),
            hue_bounds: Rc::new(Cell::new(Bounds::default())),
            cached_sv_image: RefCell::new(None),
        }
    }
}

impl ColorPickerState {
    pub fn open_for(&mut self, target: ColorPickerTarget, initial_hex: u32) {
        self.open = Some(target);
        self.focused_input = None;
        self.selected_all = false;
        self.dragging = None;
        self.set_from_hex(initial_hex);
    }

    pub fn close(&mut self) {
        self.open = None;
        self.focused_input = None;
        self.selected_all = false;
        self.dragging = None;
    }

    pub fn current_hex(&self) -> u32 {
        theme::hsv_to_rgb(self.hue, self.sat, self.val)
    }

    pub fn set_from_hex(&mut self, hex: u32) {
        let masked = hex & 0xFFFFFF;
        let (h, s, v) = theme::rgb_to_hsv(masked);
        self.hue = normalize_hue(h);
        self.sat = clamp_unit(s);
        self.val = clamp_unit(v);
        self.sync_drafts_from_hex(masked);
    }

    pub fn set_sv(&mut self, sat: f32, val: f32) {
        self.sat = clamp_unit(sat);
        self.val = clamp_unit(val);
        let hex = self.current_hex();
        self.sync_drafts_from_hex(hex);
    }

    pub fn set_hue(&mut self, hue: f32) {
        self.hue = normalize_hue(hue);
        let hex = self.current_hex();
        self.sync_drafts_from_hex(hex);
    }

    pub fn focus_input(&mut self, field: PickerInputField) {
        self.focused_input = Some(field);
        self.selected_all = false;
        self.dragging = None;
    }

    pub fn draft_mut(&mut self, field: PickerInputField) -> &mut String {
        match field {
            PickerInputField::Hex => &mut self.hex_draft,
            PickerInputField::R => &mut self.r_draft,
            PickerInputField::G => &mut self.g_draft,
            PickerInputField::B => &mut self.b_draft,
        }
    }

    pub fn draft(&self, field: PickerInputField) -> &str {
        match field {
            PickerInputField::Hex => &self.hex_draft,
            PickerInputField::R => &self.r_draft,
            PickerInputField::G => &self.g_draft,
            PickerInputField::B => &self.b_draft,
        }
    }

    pub fn sv_image(&self) -> Arc<RenderImage> {
        let key = quantize_hue(self.hue);
        let mut cache = self.cached_sv_image.borrow_mut();
        if let Some((cached_key, ref img)) = *cache {
            if cached_key == key {
                return Arc::clone(img);
            }
        }
        let next = build_sv_field_image(key as f32);
        *cache = Some((key, Arc::clone(&next)));
        next
    }

    pub fn handle_mouse_down_sv(&mut self, pos: Point<Pixels>) -> u32 {
        self.focused_input = None;
        self.selected_all = false;
        self.dragging = Some(PickerDragAxis::SvField);
        let (rx, ry) = ratios_from_bounds(pos, self.sv_bounds.get());
        self.set_sv(rx, 1.0 - ry);
        self.current_hex()
    }

    pub fn handle_mouse_down_hue(&mut self, pos: Point<Pixels>) -> u32 {
        self.focused_input = None;
        self.selected_all = false;
        self.dragging = Some(PickerDragAxis::HueBar);
        let (rx, _) = ratios_from_bounds(pos, self.hue_bounds.get());
        self.set_hue(rx * 359.99);
        self.current_hex()
    }

    pub fn handle_mouse_move(&mut self, pos: Point<Pixels>) -> Option<u32> {
        match self.dragging? {
            PickerDragAxis::SvField => {
                let (rx, ry) = ratios_from_bounds(pos, self.sv_bounds.get());
                self.set_sv(rx, 1.0 - ry);
                Some(self.current_hex())
            }
            PickerDragAxis::HueBar => {
                let (rx, _) = ratios_from_bounds(pos, self.hue_bounds.get());
                self.set_hue(rx * 359.99);
                Some(self.current_hex())
            }
        }
    }

    pub fn handle_mouse_up(&mut self) -> Option<u32> {
        if self.dragging.take().is_some() {
            Some(self.current_hex())
        } else {
            None
        }
    }

    pub fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        cx: &mut Context<TrophyApp>,
    ) -> Option<ColorPickerUpdate> {
        self.open?;
        let ks = &event.keystroke;

        if ks.key == "escape" {
            self.close();
            return Some(ColorPickerUpdate::Closed);
        }

        let Some(field) = self.focused_input else {
            if ks.key == "enter" {
                return Some(ColorPickerUpdate::Committed(self.current_hex()));
            }
            return None;
        };

        let has_ctrl = ks.modifiers.control && !ks.modifiers.alt && !ks.modifiers.platform;
        match ks.key.as_str() {
            "enter" => {
                let hex = self.commit_focused_draft(field);
                self.focused_input = None;
                self.selected_all = false;
                Some(ColorPickerUpdate::Committed(hex))
            }
            "tab" => {
                let update = self
                    .tab_focus(ks.modifiers.shift)
                    .map(ColorPickerUpdate::Changed);
                cx.notify();
                update
            }
            "a" if has_ctrl => {
                let mut selected = self.selected_all;
                let non_empty = !self.draft(field).is_empty();
                apply_text_select_all(if non_empty { "x" } else { "" }, &mut selected);
                self.selected_all = selected;
                cx.notify();
                None
            }
            "c" if has_ctrl => {
                if self.selected_all {
                    let text = self.draft(field).to_string();
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                }
                None
            }
            "x" if has_ctrl => {
                if self.selected_all {
                    let text = self.draft(field).to_string();
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                    let mut selected = self.selected_all;
                    apply_text_backspace(self.draft_mut(field), &mut selected);
                    self.selected_all = selected;
                    cx.notify();
                }
                None
            }
            "v" if has_ctrl => {
                let pasted = cx.read_from_clipboard().and_then(|item| item.text())?;
                let update = self.apply_draft_insert(field, &pasted);
                cx.notify();
                update.map(ColorPickerUpdate::Changed)
            }
            "left" | "right" | "home" | "end"
                if !ks.modifiers.control && !ks.modifiers.alt && !ks.modifiers.platform =>
            {
                if self.selected_all {
                    self.selected_all = false;
                    cx.notify();
                }
                None
            }
            "backspace" => {
                let mut selected = self.selected_all;
                let changed = apply_text_backspace(self.draft_mut(field), &mut selected);
                self.selected_all = selected;
                if !changed {
                    return None;
                }
                cx.notify();
                self.try_apply_draft(field).map(ColorPickerUpdate::Changed)
            }
            "delete" => {
                let mut selected = self.selected_all;
                let changed = apply_text_delete(self.draft_mut(field), &mut selected);
                self.selected_all = selected;
                if !changed {
                    return None;
                }
                cx.notify();
                self.try_apply_draft(field).map(ColorPickerUpdate::Changed)
            }
            _ => {
                if ks.modifiers.control || ks.modifiers.alt || ks.modifiers.platform {
                    return None;
                }
                let text = ks.key_char.as_deref().unwrap_or("");
                if text.is_empty() {
                    return None;
                }
                let update = self.apply_draft_insert(field, text);
                cx.notify();
                update.map(ColorPickerUpdate::Changed)
            }
        }
    }

    pub fn tab_focus(&mut self, reverse: bool) -> Option<u32> {
        let field = self.focused_input?;
        let before = self.current_hex();
        let committed = self.commit_focused_draft(field);
        let next = if reverse { field.prev() } else { field.next() };
        self.focused_input = Some(next);
        self.selected_all = !self.draft(next).is_empty();
        (committed != before).then_some(committed)
    }

    pub fn apply_draft_insert(&mut self, field: PickerInputField, incoming: &str) -> Option<u32> {
        let mut selected = self.selected_all;
        let max_len: usize = match field {
            PickerInputField::Hex => 7,
            PickerInputField::R | PickerInputField::G | PickerInputField::B => 3,
        };

        let existing_len = if selected {
            0
        } else {
            self.draft(field).len()
        };
        let remaining = max_len.saturating_sub(existing_len);
        if remaining == 0 {
            return None;
        }

        let mut cleaned = String::with_capacity(remaining);
        match field {
            PickerInputField::Hex => {
                let base_is_empty = selected || self.hex_draft.is_empty();
                for ch in incoming.chars() {
                    if cleaned.len() >= remaining {
                        break;
                    }
                    if ch.is_ascii_hexdigit() || (ch == '#' && base_is_empty && cleaned.is_empty()) {
                        cleaned.push(ch);
                    }
                }
            }
            PickerInputField::R | PickerInputField::G | PickerInputField::B => {
                for ch in incoming.chars() {
                    if cleaned.len() >= remaining {
                        break;
                    }
                    if ch.is_ascii_digit() {
                        cleaned.push(ch);
                    }
                }
            }
        }

        if cleaned.is_empty() {
            return None;
        }

        apply_text_insert(self.draft_mut(field), &mut selected, &cleaned);
        self.selected_all = selected;
        self.try_apply_draft(field)
    }

    pub fn try_apply_draft(&mut self, field: PickerInputField) -> Option<u32> {
        match field {
            PickerInputField::Hex => {
                let parsed = theme::parse_hex_color(&self.hex_draft)?;
                let (h, s, v) = theme::rgb_to_hsv(parsed);
                self.hue = normalize_hue(h);
                self.sat = clamp_unit(s);
                self.val = clamp_unit(v);
                self.r_draft = ((parsed >> 16) & 0xFF).to_string();
                self.g_draft = ((parsed >> 8) & 0xFF).to_string();
                self.b_draft = (parsed & 0xFF).to_string();
                Some(parsed)
            }
            PickerInputField::R | PickerInputField::G | PickerInputField::B => {
                let value = self.draft(field).parse::<u32>().ok()?;
                if value > 255 {
                    return None;
                }
                let current = self.current_hex();
                let r = if field == PickerInputField::R {
                    value
                } else {
                    (current >> 16) & 0xFF
                };
                let g = if field == PickerInputField::G {
                    value
                } else {
                    (current >> 8) & 0xFF
                };
                let b = if field == PickerInputField::B {
                    value
                } else {
                    current & 0xFF
                };
                let next = (r << 16) | (g << 8) | b;
                let (h, s, v) = theme::rgb_to_hsv(next);
                self.hue = normalize_hue(h);
                self.sat = clamp_unit(s);
                self.val = clamp_unit(v);
                self.hex_draft = theme::format_hex_color(next);
                if field != PickerInputField::R {
                    self.r_draft = r.to_string();
                }
                if field != PickerInputField::G {
                    self.g_draft = g.to_string();
                }
                if field != PickerInputField::B {
                    self.b_draft = b.to_string();
                }
                Some(next)
            }
        }
    }

    pub fn commit_focused_draft(&mut self, field: PickerInputField) -> u32 {
        match field {
            PickerInputField::Hex => {
                if let Some(parsed) = theme::parse_hex_color(&self.hex_draft) {
                    self.set_from_hex(parsed);
                    parsed
                } else {
                    let current = self.current_hex();
                    self.sync_drafts_from_hex(current);
                    current
                }
            }
            PickerInputField::R | PickerInputField::G | PickerInputField::B => {
                let current = self.current_hex();
                let mut r = (current >> 16) & 0xFF;
                let mut g = (current >> 8) & 0xFF;
                let mut b = current & 0xFF;
                if let Ok(value) = self.draft(field).parse::<u32>() {
                    let clamped = value.min(255);
                    match field {
                        PickerInputField::R => r = clamped,
                        PickerInputField::G => g = clamped,
                        PickerInputField::B => b = clamped,
                        PickerInputField::Hex => unreachable!(),
                    }
                }
                let next = (r << 16) | (g << 8) | b;
                self.set_from_hex(next);
                next
            }
        }
    }

    fn sync_drafts_from_hex(&mut self, hex: u32) {
        let masked = hex & 0xFFFFFF;
        self.hex_draft = theme::format_hex_color(masked);
        self.r_draft = ((masked >> 16) & 0xFF).to_string();
        self.g_draft = ((masked >> 8) & 0xFF).to_string();
        self.b_draft = (masked & 0xFF).to_string();
    }
}

fn clamp_unit(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn normalize_hue(hue: f32) -> f32 {
    if hue.is_finite() {
        hue.rem_euclid(360.0)
    } else {
        0.0
    }
}

fn quantize_hue(hue: f32) -> u16 {
    (normalize_hue(hue).round() as u16) % 360
}

fn ratios_from_bounds(pos: Point<Pixels>, bounds: Bounds<Pixels>) -> (f32, f32) {
    let w = bounds.size.width.as_f32();
    let h = bounds.size.height.as_f32();
    let rx = if w.is_finite() && w > 0.0 {
        ((pos.x.as_f32() - bounds.origin.x.as_f32()) / w).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let ry = if h.is_finite() && h > 0.0 {
        ((pos.y.as_f32() - bounds.origin.y.as_f32()) / h).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (rx, ry)
}

/// Build a 128×80 BGRA Saturation/Value gradient image for the given hue.
///
/// GPUI 0.3 `RenderImage` expects BGRA byte order inside `image::RgbaImage`
/// (verified in `crates/trophy-ui/src/views/player_view.rs:542-544`).
pub fn build_sv_field_image(hue: f32) -> Arc<RenderImage> {
    let h = normalize_hue(hue);
    let mut pixels = Vec::with_capacity((SV_IMAGE_WIDTH * SV_IMAGE_HEIGHT * 4) as usize);
    let max_x = (SV_IMAGE_WIDTH - 1) as f32;
    let max_y = (SV_IMAGE_HEIGHT - 1) as f32;

    for y in 0..SV_IMAGE_HEIGHT {
        let val = 1.0 - (y as f32 / max_y);
        for x in 0..SV_IMAGE_WIDTH {
            let sat = x as f32 / max_x;
            let rgb = theme::hsv_to_rgb(h, sat, val);
            let r = ((rgb >> 16) & 0xFF) as u8;
            let g = ((rgb >> 8) & 0xFF) as u8;
            let b = (rgb & 0xFF) as u8;
            pixels.extend_from_slice(&[b, g, r, 255]);
        }
    }

    let buffer = RgbaImage::from_raw(SV_IMAGE_WIDTH, SV_IMAGE_HEIGHT, pixels)
        .expect("SV field buffer dimensions match pixel count");
    Arc::new(RenderImage::new([Frame::new(buffer)]))
}

/// Build and cache the 180×1 BGRA Hue spectrum bar image once per process.
///
/// GPUI 0.3 `RenderImage` expects BGRA byte order inside `image::RgbaImage`
/// (verified in `crates/trophy-ui/src/views/player_view.rs:542-544`).
pub fn build_hue_bar_image() -> Arc<RenderImage> {
    Arc::clone(CACHED_HUE_BAR_IMAGE.get_or_init(|| {
        let mut pixels = Vec::with_capacity((HUE_BAR_WIDTH * HUE_BAR_HEIGHT * 4) as usize);
        for x in 0..HUE_BAR_WIDTH {
            let hue = (x as f32 / (HUE_BAR_WIDTH - 1) as f32) * 359.99;
            let rgb = theme::hsv_to_rgb(hue, 1.0, 1.0);
            let r = ((rgb >> 16) & 0xFF) as u8;
            let g = ((rgb >> 8) & 0xFF) as u8;
            let b = (rgb & 0xFF) as u8;
            pixels.extend_from_slice(&[b, g, r, 255]);
        }

        let buffer = RgbaImage::from_raw(HUE_BAR_WIDTH, HUE_BAR_HEIGHT, pixels)
            .expect("Hue bar buffer dimensions match pixel count");
        Arc::new(RenderImage::new([Frame::new(buffer)]))
    }))
}

#[allow(clippy::too_many_arguments)]
pub fn render_color_picker_popover(
    state: &ColorPickerState,
    state_mut: fn(&mut TrophyApp) -> &mut ColorPickerState,
    on_change: impl Fn(&mut TrophyApp, u32, &mut Window, &mut Context<TrophyApp>) + 'static,
    on_commit: impl Fn(&mut TrophyApp, u32, &mut Window, &mut Context<TrophyApp>) + 'static,
    on_reset: impl Fn(&mut TrophyApp, &mut Window, &mut Context<TrophyApp>) + 'static,
    on_close: impl Fn(&mut TrophyApp, &mut Window, &mut Context<TrophyApp>) + 'static,
    cx: &mut Context<TrophyApp>,
) -> AnyElement {
    let Some(target) = state.open else {
        return div().into_any_element();
    };

    let p = theme::active();
    let card_ink = p.card_ink();
    let control_ink = p.control_ink();
    let accent_link = p.accent_text_on(p.bg_card);

    let current_hex = state.current_hex();
    let pure_hue_hex = theme::hsv_to_rgb(state.hue, 1.0, 1.0);
    let shades = theme::generate_shades(current_hex);

    let sv_img = state.sv_image();
    let hue_img = build_hue_bar_image();
    let sv_bounds_canvas = Rc::clone(&state.sv_bounds);
    let hue_bounds_canvas = Rc::clone(&state.hue_bounds);

    let on_change = Rc::new(on_change);
    let on_commit = Rc::new(on_commit);

    let on_change_sv = Rc::clone(&on_change);
    let on_change_hue = Rc::clone(&on_change);

    let sat_ratio = state.sat.clamp(0.0, 1.0);
    let val_inv_ratio = 1.0 - state.val.clamp(0.0, 1.0);
    let hue_ratio = (normalize_hue(state.hue) / 360.0).clamp(0.0, 1.0);

    let focused_input = state.focused_input;
    let selected_all = state.selected_all;

    div()
        .id("color-picker-popover")
        .w(px(POPOVER_WIDTH))
        .min_h(px(POPOVER_HEIGHT))
        .p(px(16.0))
        .rounded(px(10.0))
        .bg(theme::color(p.bg_card))
        .border_1()
        .border_color(theme::color(p.border_control))
        .shadow_lg()
        .flex()
        .flex_col()
        .gap(px(12.0))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|_, _, _, cx| {
                cx.stop_propagation();
            }),
        )
        // Header: title + Reset + Close
        .child(
            div()
                .h(px(20.0))
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::color(card_ink.primary))
                        .child(target.title()),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .child(
                            div()
                                .id("color-picker-reset")
                                .cursor_pointer()
                                .text_size(px(11.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme::color(accent_link))
                                .hover(move |s| s.opacity(0.8))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    on_reset(this, window, cx);
                                }))
                                .child("Reset"),
                        )
                        .child(
                            div()
                                .id("color-picker-close")
                                .cursor_pointer()
                                .w(px(18.0))
                                .h(px(18.0))
                                .rounded(px(4.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(12.0))
                                .text_color(theme::color(card_ink.secondary))
                                .hover(move |s| {
                                    s.bg(theme::color(p.bg_control))
                                        .text_color(theme::color(control_ink.primary))
                                })
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    state_mut(this).close();
                                    on_close(this, window, cx);
                                }))
                                .child("×"),
                        ),
                ),
        )
        // SV Field (272×164)
        .child(
            div()
                .id("color-picker-sv-field")
                .relative()
                .w(px(SV_DISPLAY_WIDTH))
                .h(px(SV_DISPLAY_HEIGHT))
                .rounded(px(6.0))
                .border_1()
                .border_color(theme::color(p.border_control))
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        let hex = state_mut(this).handle_mouse_down_sv(event.position);
                        on_change_sv(this, hex, window, cx);
                    }),
                )
                .child(
                    div()
                        .size_full()
                        .rounded(px(5.0))
                        .overflow_hidden()
                        .child(img(sv_img).size_full().object_fit(ObjectFit::Fill)),
                )
                .child(
                    canvas(
                        move |bounds, _window, _cx| {
                            sv_bounds_canvas.set(bounds);
                        },
                        |_bounds, _, _window, _cx| {},
                    )
                    .absolute()
                    .size_full(),
                )
                // Crosshair indicator
                .child(
                    div()
                        .absolute()
                        .left(relative(sat_ratio))
                        .top(relative(val_inv_ratio))
                        .ml(px(-7.0))
                        .mt(px(-7.0))
                        .size(px(14.0))
                        .rounded_full()
                        .border_2()
                        .border_color(theme::color(0xFFFFFF))
                        .shadow_sm()
                        .child(
                            div()
                                .size_full()
                                .rounded_full()
                                .border_1()
                                .border_color(rgba(0x00000099)),
                        ),
                ),
        )
        // Hue Bar (272×14)
        .child(
            div()
                .id("color-picker-hue-bar")
                .relative()
                .w(px(HUE_DISPLAY_WIDTH))
                .h(px(HUE_DISPLAY_HEIGHT))
                .flex()
                .items_center()
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        let hex = state_mut(this).handle_mouse_down_hue(event.position);
                        on_change_hue(this, hex, window, cx);
                    }),
                )
                .child(
                    div()
                        .size_full()
                        .rounded_full()
                        .overflow_hidden()
                        .border_1()
                        .border_color(theme::color(p.border_control))
                        .child(img(hue_img).size_full().object_fit(ObjectFit::Fill)),
                )
                .child(
                    canvas(
                        move |bounds, _window, _cx| {
                            hue_bounds_canvas.set(bounds);
                        },
                        |_bounds, _, _window, _cx| {},
                    )
                    .absolute()
                    .size_full(),
                )
                // Hue thumb
                .child(
                    div()
                        .absolute()
                        .left(relative(hue_ratio))
                        .ml(px(-8.0))
                        .size(px(16.0))
                        .rounded_full()
                        .bg(theme::color(pure_hue_hex))
                        .border_2()
                        .border_color(theme::color(0xFFFFFF))
                        .shadow_sm()
                        .child(
                            div()
                                .size_full()
                                .rounded_full()
                                .border_1()
                                .border_color(rgba(0x00000066)),
                        ),
                ),
        )
        // Swatch + HEX / R / G / B inputs
        .child(
            div()
                .w(px(SV_DISPLAY_WIDTH))
                .flex()
                .items_end()
                .gap(px(6.0))
                .child(
                    div()
                        .size(px(28.0))
                        .flex_none()
                        .rounded(px(6.0))
                        .bg(theme::color(current_hex))
                        .border_1()
                        .border_color(theme::color(p.border_control)),
                )
                .child(render_picker_input(
                    "picker-input-hex",
                    "HEX",
                    88.0,
                    &state.hex_draft,
                    focused_input == Some(PickerInputField::Hex),
                    selected_all,
                    PickerInputField::Hex,
                    state_mut,
                    p,
                    cx,
                ))
                .child(render_picker_input(
                    "picker-input-r",
                    "R",
                    44.0,
                    &state.r_draft,
                    focused_input == Some(PickerInputField::R),
                    selected_all,
                    PickerInputField::R,
                    state_mut,
                    p,
                    cx,
                ))
                .child(render_picker_input(
                    "picker-input-g",
                    "G",
                    44.0,
                    &state.g_draft,
                    focused_input == Some(PickerInputField::G),
                    selected_all,
                    PickerInputField::G,
                    state_mut,
                    p,
                    cx,
                ))
                .child(render_picker_input(
                    "picker-input-b",
                    "B",
                    44.0,
                    &state.b_draft,
                    focused_input == Some(PickerInputField::B),
                    selected_all,
                    PickerInputField::B,
                    state_mut,
                    p,
                    cx,
                )),
        )
        // SHADES quick chips
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(
                    div()
                        .text_size(px(10.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::color(card_ink.muted))
                        .child("SHADES"),
                )
                .child(
                    div()
                        .w(px(SV_DISPLAY_WIDTH))
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .children(shades.into_iter().enumerate().map(|(idx, shade_hex)| {
                            let is_active = (shade_hex & 0xFFFFFF) == (current_hex & 0xFFFFFF);
                            let on_change_chip = Rc::clone(&on_change);
                            let on_commit_chip = Rc::clone(&on_commit);
                            div()
                                .id(("picker-shade-chip", idx as u64))
                                .flex_1()
                                .h(px(22.0))
                                .rounded(px(4.0))
                                .cursor_pointer()
                                .bg(theme::color(shade_hex))
                                .border_1()
                                .border_color(if is_active {
                                    theme::color(accent_link)
                                } else {
                                    theme::color(p.border_control)
                                })
                                .hover(|s| s.opacity(0.9))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    let picker = state_mut(this);
                                    picker.focused_input = None;
                                    picker.selected_all = false;
                                    picker.set_from_hex(shade_hex);
                                    on_change_chip(this, shade_hex, window, cx);
                                    on_commit_chip(this, shade_hex, window, cx);
                                }))
                        })),
                ),
        )
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_picker_input(
    id: &'static str,
    label: &'static str,
    width: f32,
    draft: &str,
    focused: bool,
    selected_all: bool,
    field: PickerInputField,
    state_mut: fn(&mut TrophyApp) -> &mut ColorPickerState,
    p: theme::ThemePalette,
    cx: &mut Context<TrophyApp>,
) -> AnyElement {
    let card_ink = p.card_ink();
    let control_ink = p.control_ink();
    let accent_link = p.accent_text_on(p.bg_card);
    let show_selection = focused && selected_all && !draft.is_empty();

    div()
        .w(px(width))
        .flex_none()
        .flex()
        .flex_col()
        .gap(px(3.0))
        .child(
            div()
                .text_size(px(10.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::color(card_ink.muted))
                .child(label),
        )
        .child(
            div()
                .id(id)
                .w_full()
                .h(px(28.0))
                .px(px(6.0))
                .rounded(px(5.0))
                .bg(theme::color(p.bg_control))
                .border_1()
                .border_color(if focused {
                    theme::color(accent_link)
                } else {
                    theme::color(p.border_control)
                })
                .flex()
                .items_center()
                .justify_center()
                .cursor_text()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        state_mut(this).focus_input(field);
                        cx.notify();
                    }),
                )
                .when(show_selection, |el| {
                    el.child(
                        div()
                            .px(px(2.0))
                            .rounded(px(2.0))
                            .bg(theme::with_alpha(p.accent, 0.45))
                            .font_family(theme::FONT_MONO)
                            .text_size(px(11.0))
                            .text_color(theme::color(control_ink.primary))
                            .child(draft.to_string()),
                    )
                })
                .when(!show_selection, |el| {
                    el.child(
                        div()
                            .font_family(theme::FONT_MONO)
                            .text_size(px(11.0))
                            .text_color(theme::color(control_ink.primary))
                            .child(if focused {
                                format!("{draft}|")
                            } else {
                                draft.to_string()
                            }),
                    )
                }),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picker_state_syncs_hex_rgb_and_hsv() {
        let mut state = ColorPickerState::default();
        state.open_for(ColorPickerTarget::Accent, 0x0078D4);
        assert_eq!(state.open, Some(ColorPickerTarget::Accent));
        assert_eq!(state.hex_draft, "#0078D4");
        assert_eq!(state.r_draft, "0");
        assert_eq!(state.g_draft, "120");
        assert_eq!(state.b_draft, "212");

        state.set_sv(0.5, 0.8);
        assert!((state.sat - 0.5).abs() < 1e-5);
        assert!((state.val - 0.8).abs() < 1e-5);
        let hex = state.current_hex();
        assert_eq!(state.hex_draft, theme::format_hex_color(hex));
        assert_eq!(state.r_draft, ((hex >> 16) & 0xFF).to_string());
        assert_eq!(state.g_draft, ((hex >> 8) & 0xFF).to_string());
        assert_eq!(state.b_draft, (hex & 0xFF).to_string());
    }

    #[test]
    fn picker_drag_clamps_bounds() {
        let mut state = ColorPickerState::default();
        state.open_for(ColorPickerTarget::Canvas, 0x1F1F1F);

        state.set_sv(-0.5, 2.0);
        assert_eq!(state.sat, 0.0);
        assert_eq!(state.val, 1.0);
        assert_eq!(state.current_hex(), 0xFFFFFF);

        state.set_hue(400.0);
        assert!((0.0..360.0).contains(&state.hue));
        assert!((state.hue - 40.0).abs() < 1e-4);

        state.set_hue(-30.0);
        assert!((0.0..360.0).contains(&state.hue));
        assert!((state.hue - 330.0).abs() < 1e-4);
    }

    #[test]
    fn hue_bar_image_uses_bgra_channel_order() {
        let img = build_hue_bar_image();
        let bytes = img.as_bytes(0).expect("hue bar frame 0 bytes");
        assert_eq!(bytes.len(), (HUE_BAR_WIDTH * HUE_BAR_HEIGHT * 4) as usize);
        // Hue 0° is pure red: in GPUI BGRA order that is [B=0, G=0, R=255, A=255].
        assert_eq!(&bytes[0..4], &[0, 0, 255, 255]);
        // Cached OnceLock returns the exact same allocation.
        assert!(Arc::ptr_eq(&img, &build_hue_bar_image()));
    }

    #[test]
    fn sv_field_image_caches_by_quantized_hue_and_uses_bgra() {
        let mut state = ColorPickerState::default();
        state.open_for(ColorPickerTarget::Accent, 0xFF0000);
        let first = state.sv_image();
        let bytes = first.as_bytes(0).expect("sv field frame 0 bytes");
        assert_eq!(bytes.len(), (SV_IMAGE_WIDTH * SV_IMAGE_HEIGHT * 4) as usize);
        // Top-left (s=0, v=1) is white.
        assert_eq!(&bytes[0..4], &[255, 255, 255, 255]);
        // Top-right (s=1, v=1) at hue 0° is pure red in BGRA: [0, 0, 255, 255].
        let tr = ((SV_IMAGE_WIDTH - 1) * 4) as usize;
        assert_eq!(&bytes[tr..tr + 4], &[0, 0, 255, 255]);
        // Bottom-left (s=0, v=0) is black.
        let bl = ((SV_IMAGE_HEIGHT - 1) * SV_IMAGE_WIDTH * 4) as usize;
        assert_eq!(&bytes[bl..bl + 4], &[0, 0, 0, 255]);

        // Dragging SV without changing hue reuses the cached Arc<RenderImage>.
        state.set_sv(0.4, 0.7);
        assert!(Arc::ptr_eq(&first, &state.sv_image()));

        // Tiny sub-degree hue change quantizing to the same integer also reuses cache.
        state.set_hue(0.2);
        assert!(Arc::ptr_eq(&first, &state.sv_image()));

        // Distinct quantized hue rebuilds.
        state.set_hue(120.0);
        let green = state.sv_image();
        assert!(!Arc::ptr_eq(&first, &green));
        let gbytes = green.as_bytes(0).expect("green sv bytes");
        assert_eq!(&gbytes[tr..tr + 4], &[0, 255, 0, 255]);
    }

    #[test]
    fn picker_draft_editing_and_commit_validation() {
        let mut state = ColorPickerState::default();
        state.open_for(ColorPickerTarget::Accent, 0x0078D4);

        // Select-all + replace hex draft.
        state.focus_input(PickerInputField::Hex);
        state.selected_all = true;
        let updated = state.apply_draft_insert(PickerInputField::Hex, "#3FB950");
        assert_eq!(updated, Some(0x3FB950));
        assert_eq!(state.hex_draft, "#3FB950");
        assert_eq!(state.r_draft, "63");
        assert_eq!(state.g_draft, "185");
        assert_eq!(state.b_draft, "80");

        // Invalid hex reverts to current color on commit.
        state.selected_all = true;
        assert_eq!(state.apply_draft_insert(PickerInputField::Hex, "ZZZ"), None);
        state.hex_draft = "#12".to_string();
        assert_eq!(state.commit_focused_draft(PickerInputField::Hex), 0x3FB950);
        assert_eq!(state.hex_draft, "#3FB950");

        // RGB draft > 255 clamps on commit.
        state.focus_input(PickerInputField::R);
        state.selected_all = true;
        assert_eq!(state.apply_draft_insert(PickerInputField::R, "999"), None);
        let committed = state.commit_focused_draft(PickerInputField::R);
        assert_eq!((committed >> 16) & 0xFF, 255);
        assert_eq!(state.r_draft, "255");
    }

    #[test]
    fn hex_paste_ignores_duplicate_and_misplaced_hashes_before_truncating() {
        let mut state = ColorPickerState::default();
        state.open_for(ColorPickerTarget::Accent, 0x0078D4);
        state.focus_input(PickerInputField::Hex);

        state.selected_all = true;
        assert_eq!(
            state.apply_draft_insert(PickerInputField::Hex, "##3FB950"),
            Some(0x3FB950)
        );
        assert_eq!(state.hex_draft, "#3FB950");

        state.selected_all = true;
        assert_eq!(
            state.apply_draft_insert(PickerInputField::Hex, "#12#3456"),
            Some(0x123456)
        );
        assert_eq!(state.hex_draft, "#123456");
    }

    #[test]
    fn tab_commits_or_reverts_departing_field_and_enter_ignores_stale_unfocused_drafts() {
        // R="999" -> Tab to G commits/clamps R immediately; Enter on G keeps G intact.
        let mut state = ColorPickerState::default();
        state.open_for(ColorPickerTarget::Accent, 0x0078D4);
        state.focus_input(PickerInputField::R);
        state.selected_all = true;
        assert_eq!(state.apply_draft_insert(PickerInputField::R, "999"), None);
        assert_eq!(state.r_draft, "999");
        let tab_update = state.tab_focus(false);
        assert_eq!(tab_update, Some(0xFF78D4));
        assert_eq!(state.focused_input, Some(PickerInputField::G));
        assert!(state.selected_all);
        assert_eq!(state.r_draft, "255");
        assert_eq!(state.commit_focused_draft(PickerInputField::G), 0xFF78D4);

        // Unfocused stale r_draft is never committed when committing G.
        let mut stale = ColorPickerState::default();
        stale.open_for(ColorPickerTarget::Accent, 0x0078D4);
        stale.r_draft = "999".to_string();
        stale.focus_input(PickerInputField::G);
        assert_eq!(stale.commit_focused_draft(PickerInputField::G), 0x0078D4);
        assert_eq!(stale.r_draft, "0");

        // Invalid partial HEX="#12" -> Tab reverts HEX cleanly to the current color.
        let mut hex_state = ColorPickerState::default();
        hex_state.open_for(ColorPickerTarget::Accent, 0x0078D4);
        hex_state.focus_input(PickerInputField::Hex);
        hex_state.hex_draft = "#12".to_string();
        assert_eq!(hex_state.tab_focus(false), None);
        assert_eq!(hex_state.focused_input, Some(PickerInputField::R));
        assert!(hex_state.selected_all);
        assert_eq!(hex_state.hex_draft, "#0078D4");
    }
}
