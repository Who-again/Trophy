# Settings Revamp, UI Customizability & New Logo Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Revamp Trophy's Settings into 5 sidebar categories with a `Ctrl+K` Quick Search palette, roll out the new Pac-Man SVG logo across packaging and UI (Issue #7), and add tonal auto-shading themes with individual surface overrides, local custom presets, a native GPUI HSV color picker, and multi-format custom notification sounds (Issue #5).

**Architecture:** `trophy-core` adds backwards-compatible `ThemeConfig` / `CustomThemePreset` / `CustomSound` settings models, `TrophyPaths::sounds_dir()`, and an `ffmpeg | pw-play` sound helper shared by both daemon and UI. `trophy-ui` replaces `theme::` constants with a `thread_local! Cell<ThemePalette>` tonal derivation engine, extracts focused modules (`color_picker.rs`, `appearance_section.rs`, `settings_search.rs`), and wires a 5-category sidebar + `Ctrl+K` palette with strict `Esc` precedence.

**Tech Stack:** Rust workspace (`trophy-core`, `trophy-daemon`, `trophy-ui`), GPUI 0.3, `rusqlite`, `serde_json`, `rfd`, `ffmpeg` + `pw-play`, `rsvg-convert` (for regenerating `packaging/trophy.png`).

**Spec:** [docs/superpowers/specs/2026-12-29-settings-revamp-theme-logo-design.md](../specs/2026-12-29-settings-revamp-theme-logo-design.md)

## Global Constraints

- All work and commits stay on branch **`dev`** (`origin/dev`) — never commit directly to or merge into `main`.
- **Borrow-checker-first performance:** Prioritize borrowing (`&str`, `&[T]`, `Copy` IDs/enums/indices, `SharedString::new_static`, references into `app.settings`) over `.clone()` everywhere in new and modified code. Only clone when an owned value is strictly required across a GPUI `'static` listener/async boundary, and even then prefer `Copy` handles/indices or `SharedString` over cloning `String` or `Vec`. Reviewers must flag avoidable `.clone()` calls in render paths, `uniform_list` callbacks, and helpers as Important findings.
- **4 Light / Bright-Accent / Mixed-Surface Contrast Rules:**
  1. `on_accent: u32` token on `ThemePalette` (`#FFFFFF` when `relative_luminance(accent) <= 0.45`, `#121212` when `> 0.45`, guaranteed `>= 4.5:1`) for all filled accent buttons (`Start Replay`, `Save Last 30s`, active segmented buttons, `+ Save Preset`) and `TROPHY_LOGO_FG_SVG` inside the accent sidebar badge.
  2. Per-surface `SurfaceInk` (`primary`, `label`, `secondary`, `muted`, `saved_text`, `Copy`) via `ThemePalette::ink_on(surface_hex)` with `canvas_ink()`, `sidebar_ink()`, `card_ink()`, `control_ink()`, plus `accent_text_on(surface_hex)` so mixed Dark/Light custom surface overrides stay readable (`>= 4.5:1`).
  3. Always-dark overlays stay white: video viewport HUD overlays (`BG_VIEWPORT`), thumbnail duration/track badges, and `Export to Discord` (`DISCORD_BLURPLE` + white text + white Clyde SVG) remain `gpui::white()` / `#FFFFFF` in both Light and Dark themes.
  4. `★ Saved` gold contrast: `SAVED_GOLD = 0xCCA700` for border/accent badges and `SAVED_GOLD_TEXT = 0xE5C07B` on dark surfaces; on light surfaces use `ink.saved_text` (`0x9A7200`, `>= 4.5:1`).
- **Zero new Rust crate dependencies** — reuse `ffmpeg`, `pw-play`, `rfd`, `serde_json`, `rusqlite`, and `gpui`.
- Preserve semantic indicator colors unchanged across all themes: `SAVED_GOLD = 0xCCA700`, `SAVED_GOLD_TEXT = 0xE5C07B`, `DISCORD_BLURPLE = 0x5865F2`, `DANGER_RED = 0xF14C4C`, `SUCCESS_GREEN = 0x3FB950`.
- Default `VsCodeDark` palette (accent `#0078D4`, no overrides) must match exact historical hex values (`0x1F1F1F`, `0x181818`, `0x252526`, `0x2D2D2D`, `0x121212`, `0x2B2B2B`, `0x333333`, `0x3C3C3C`, `0xE5E5E5`, `0xCCCCCC`, `0x9D9D9D`, `0x767676`, `0x0078D4`, `0x3794FF`).
- Every new text input (preset name, preset search, color picker `HEX`/`R`/`G`/`B`, `Ctrl+K` query) must support `Ctrl+A` block selection (replace-on-type, backspace/delete, copy/cut).
- All new `AppSettings` fields must use `#[serde(default)]` for backwards compatibility with existing SQLite DBs.
- Before claiming completion, run: `cargo test --workspace && cargo clippy --workspace --all-targets -- -D warnings`.

## Review Focus

1. **Unreadable text contrast on bright/neon custom surface tints, bright accents, and mixed dark/light overrides** (e.g., `#FFFFFF` or `#FFFF00` master surface tint, `#FFEE00` accent, dark canvas + white sidebar) → pinned by `derive_palette_ensures_readable_contrast_on_light_and_dark_surfaces`, `on_accent_flips_for_bright_and_dark_accents`, `ink_on_handles_mixed_dark_and_light_surface_overrides`, and `saved_text_has_readable_contrast_on_light_and_dark_cards` in Task 3.
6. **Avoidable `.clone()` calls in render paths, `uniform_list` callbacks, and helpers** → prioritize borrowing (`&str`, `&[T]`, `Copy` handles/indices, `SharedString::new_static`) and verify during every task review and final review.
2. **Upgrading an existing SQLite DB missing new theme/sound keys** → pinned by `load_settings_defaults_missing_theme_and_sound_fields` in Task 2.
3. **Missing or corrupt custom sound file on disk during clip save** → pinned by `resolve_sound_path_falls_back_when_custom_file_missing` and `play_sound_rejects_unsupported_extensions_and_survives_corrupt_file` in Task 4.
4. **Empty/whitespace or case-insensitive duplicate custom preset names, and deleting the active custom preset** → pinned by `upsert_custom_theme_validates_and_updates_in_place` and `delete_custom_theme_falls_back_when_active` in Task 2.
5. **`Ctrl+K` during Hyprland keybind capture & `Esc` unwind order** (capture → quick search → color picker → dropdown → focused input → library) → pinned by `settings_escape_priority_unwinds_in_order` in Task 5 and `settings_search_matches_across_categories_and_ignores_capture` in Task 8.

## File Structure

| File | Action | Responsibility |
| :--- | :--- | :--- |
| `packaging/trophy.svg`, `packaging/trophy.png` | Modify | Replace old logo with `TrophyPacman.svg` and re-render 256×256 PNG. |
| `packaging/TrophyPacman.svg` | Delete | Remove duplicate once copied to `packaging/trophy.svg`. |
| `crates/trophy-core/src/models.rs` | Modify | Add `BuiltInTheme`, `ThemeConfig`, `CustomThemePreset`, `CustomSound`, preset upsert/delete helpers, and new `AppSettings` fields. |
| `crates/trophy-core/src/paths.rs` | Modify | Add `TrophyPaths::sounds_dir()`. |
| `crates/trophy-core/src/db.rs` | Modify | Add backwards-compat & round-trip tests for new `AppSettings` fields. |
| `crates/trophy-core/src/sound.rs` | Create | Supported audio extensions, copy-on-import into `sounds_dir()`, fallback resolution, `ffmpeg \| pw-play` playback. |
| `crates/trophy-core/src/lib.rs` | Modify | Export `pub mod sound;`. |
| `crates/trophy-daemon/src/ingest.rs` | Modify | Pass `--icon=trophy` to `notify-send`; play configured custom/built-in sound with volume via `trophy_core::sound`. |
| `crates/trophy-daemon/src/server.rs` | Modify | Pass `settings.notification_sound_id`, `settings.notification_volume`, and `settings.custom_sounds` to `notify_clip_saved`. |
| `crates/trophy-ui/src/theme.rs` | Modify | Replace `pub const` UI colors with `ThemePalette`, `derive_palette()`, HSV/RGB/luminance math, contrast enforcement, and `thread_local!` active palette accessors. |
| `crates/trophy-ui/src/app.rs` | Modify | Sync active palette on launch/load; add `settings_category` & `Escape` routing; update `theme::` calls to `theme::active()`. |
| `crates/trophy-ui/src/views/library.rs` | Modify | Update `theme::` surface/text/accent reads to `theme::active()`. |
| `crates/trophy-ui/src/views/player_view.rs` | Modify | Update `theme::` surface/text/accent reads to `theme::active()`. |
| `crates/trophy-ui/src/views/sidebar.rs` | Modify | Render exact verbatim `TrophyPacman.svg` foreground paths in a `36×36` accent badge; swap library nav for `← Back to Library` + 5 `SettingsCategory` rows when `app.route == Route::Settings`; update `theme::` reads. |
| `crates/trophy-ui/src/views/mod.rs` | Modify | Export `color_picker`, `appearance_section`, `settings_search`. |
| `crates/trophy-ui/src/views/color_picker.rs` | Create | `ColorPickerTarget`, `ColorPickerState`, cached `RenderImage` SV/Hue builders, HSV popover UI, `HEX`/`R`/`G`/`B` input handling, 5 `SHADES` chips. |
| `crates/trophy-ui/src/views/appearance_section.rs` | Create | `Theme & Surface Shades` card (bounded 2-row scrollable presets grid + search + `+ Save Preset` + master controls + `SURFACE SHADES` override table) and `Notifications & Save Chime` card (toggles, sound table, import via `rfd`, volume slider, preview). |
| `crates/trophy-ui/src/views/settings_search.rs` | Create | Static `SETTINGS_SEARCH_INDEX`, token/substring matcher, `SettingsSearchState`, and `Ctrl+K` modal overlay UI. |
| `crates/trophy-ui/src/views/settings_view.rs` | Modify | Switch to centered `880px` single-column layout by active `SettingsCategory`, header `Search settings… [Ctrl][K]` trigger, jump-highlight state, `Esc` unwind order, and wire `appearance_section`, `color_picker`, and `settings_search`. |

---

### Task 1: Roll Out New Logo Across Packaging, Sidebar & Notifications (Issue #7)

**Files:**
- Modify: `packaging/trophy.svg`, `packaging/trophy.png`
- Delete: `packaging/TrophyPacman.svg`
- Modify: `crates/trophy-ui/src/views/sidebar.rs:74-86`
- Modify: `crates/trophy-daemon/src/ingest.rs:455,489`

**Interfaces:**
- Produces: `pub const TROPHY_LOGO_FG_SVG: &[u8]` in `crates/trophy-ui/src/views/sidebar.rs` (the exact verbatim white foreground `<g>` paths — Pac-Man + `TROPHY` — extracted from `packaging/TrophyPacman.svg` on `viewBox="0 0 128 128"`, rendered via `gpui::svg().data(...)` with `.text_color(gpui::white())` inside a `36×36` `theme::active().accent` square).

- [ ] **Step 1: Replace `packaging/trophy.svg`, remove duplicate, and regenerate `packaging/trophy.png`**

```bash
cp packaging/TrophyPacman.svg packaging/trophy.svg && rm packaging/TrophyPacman.svg && rsvg-convert -w 256 -h 256 packaging/trophy.svg -o packaging/trophy.png
```

- [ ] **Step 2: Write failing unit test for `TROPHY_LOGO_FG_SVG` in `crates/trophy-ui/src/views/sidebar.rs`**

```rust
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
```

- [ ] **Step 3: Run test to verify it fails**

Run: `cargo test -p trophy-ui views::sidebar::tests::trophy_logo_fg_svg_matches_verbatim_artwork`
Expected: FAIL (`TROPHY_LOGO_FG_SVG` not defined).

- [ ] **Step 4: Replace sidebar `"T"` square with verbatim `TROPHY_LOGO_FG_SVG` and add `--icon=trophy` to `notify-send`**

- In `crates/trophy-ui/src/views/sidebar.rs`, define `pub const TROPHY_LOGO_FG_SVG: &[u8] = br##"..."##;` copied verbatim from the white foreground `<g>` layers of `packaging/TrophyPacman.svg` (dropping only the solid `#0078D4` background `<path>` so the `36×36` rounded-6 container supplies `theme::active().accent`). Render it via `svg().data(TROPHY_LOGO_FG_SVG).size(px(36.0)).flex_none().text_color(gpui::white())`, replacing the old `"T"` placeholder badge (zero custom-drawn Pac-Man geometry).
- In `crates/trophy-daemon/src/ingest.rs`, add `"--icon=trophy"` to both `notify-send` arg arrays (`notify_clip_saved` and `notify_clip_save_failed`).

- [ ] **Step 5: Verify tests and clippy**

Run: `cargo test -p trophy-ui views::sidebar::tests && cargo test -p trophy-daemon ingest::tests && ls -lh packaging/trophy.png`
Expected: PASS; `packaging/trophy.png` is non-empty 256×256 PNG.

- [ ] **Step 6: Commit**

```bash
git add packaging/trophy.svg packaging/trophy.png crates/trophy-ui/src/views/sidebar.rs crates/trophy-daemon/src/ingest.rs
git commit -m "feat: roll out new Trophy logo across packaging, sidebar, and notifications (fixes #7)"
```

---

### Task 2: Add Theme, Custom Preset & Custom Sound Models + Persistence

**Files:**
- Modify: `crates/trophy-core/src/models.rs`
- Modify: `crates/trophy-core/src/paths.rs`
- Modify: `crates/trophy-core/src/db.rs`

**Interfaces:**
- Produces in `trophy_core::models`:
  - `pub enum BuiltInTheme { VsCodeDark, MidnightOled, Catppuccin, SlateDark, LightModern }` with `id(&self) -> &'static str`, `display_name(&self) -> &'static str`, `ALL: [BuiltInTheme; 5]`, `default_config(self) -> ThemeConfig`
  - `pub struct ThemeConfig { pub surface_base: u32, pub accent: u32, pub canvas_override: Option<u32>, pub sidebar_override: Option<u32>, pub card_override: Option<u32>, pub control_override: Option<u32> }`
  - `pub struct CustomThemePreset { pub id: String, pub name: String, pub config: ThemeConfig }`
  - `pub struct CustomSound { pub id: String, pub display_name: String, pub file_path: String, pub format: String }`
  - `pub const DEFAULT_NOTIFICATION_SOUND_ID: &str = "system_default";`
  - `pub const DEFAULT_NOTIFICATION_VOLUME: u8 = 80;`
  - New `AppSettings` fields: `pub theme_preset_id: String`, `pub theme: ThemeConfig`, `pub custom_themes: Vec<CustomThemePreset>`, `pub notification_sound_id: String`, `pub notification_volume: u8`, `pub custom_sounds: Vec<CustomSound>`
  - `pub fn upsert_custom_theme(list: &mut Vec<CustomThemePreset>, active_id: &mut String, name: &str, config: ThemeConfig) -> Result<String, &'static str>`
  - `pub fn delete_custom_theme(list: &mut Vec<CustomThemePreset>, active_id: &mut String, target_id: &str) -> bool`
- Produces in `trophy_core::paths`:
  - `impl TrophyPaths { pub fn sounds_dir(&self) -> PathBuf { self.data_dir.join("sounds") } }`

- [ ] **Step 1: Write failing tests in `models.rs`, `paths.rs`, and `db.rs`**

- `models::tests::upsert_custom_theme_validates_and_updates_in_place`: rejects `""` / `"   "` (`Err`), creates `"My Cyber Blue"` (`Ok(id)`, sets `*active_id = id`, `list.len() == 1`), re-saving `"my cyber blue"` with a new accent updates the existing entry in place (`list.len() == 1`).
- `models::tests::delete_custom_theme_falls_back_when_active`: deleting the active custom preset returns `true`, removes it, and resets `*active_id` to `"vscode_dark"`; deleting a non-active preset leaves `*active_id` unchanged.
- `paths::tests::trophy_paths_derive_expected_filenames`: assert `paths.sounds_dir() == PathBuf::from("/home/user/.local/share/trophy/sounds")`.
- `db::tests::load_settings_defaults_missing_theme_and_sound_fields`: insert only `{"replay_length_secs": 45}` into `settings`, call `db.load_settings()`, assert `replay_length_secs == 45`, `theme_preset_id == "vscode_dark"`, `theme == BuiltInTheme::VsCodeDark.default_config()`, `custom_themes.is_empty()`, `notification_sound_id == "system_default"`, `notification_volume == 80`, `custom_sounds.is_empty()`.
- Update `db::tests::settings_round_trip` to populate non-default values for all 6 new fields and assert equality after save/reload.

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test -p trophy-core`
Expected: FAIL (missing structs, functions, and `AppSettings` fields).

- [ ] **Step 3: Implement models, helpers, and `sounds_dir()`**

Add the structs/constants/functions above to `crates/trophy-core/src/models.rs` with `#[serde(default)]` on `AppSettings` and `ThemeConfig`. Add `sounds_dir()` to `crates/trophy-core/src/paths.rs`.

- [ ] **Step 4: Run tests to verify pass**

Run: `cargo test -p trophy-core`
Expected: PASS (all existing + new `trophy-core` tests).

- [ ] **Step 5: Commit**

```bash
git add crates/trophy-core/src/models.rs crates/trophy-core/src/paths.rs crates/trophy-core/src/db.rs
git commit -m "feat(core): add theme config, custom presets, and notification sound settings models"
```

---

### Task 3: Tonal Palette Derivation Engine & Runtime `ThemePalette` Refactor

**Files:**
- Modify: `crates/trophy-ui/src/theme.rs`
- Modify: `crates/trophy-ui/src/app.rs`, `crates/trophy-ui/src/views/sidebar.rs`, `crates/trophy-ui/src/views/library.rs`, `crates/trophy-ui/src/views/player_view.rs`, `crates/trophy-ui/src/views/settings_view.rs`

**Interfaces:**
- Consumes: `trophy_core::models::{BuiltInTheme, ThemeConfig}`
- Produces in `crate::theme`:
  - `#[derive(Debug, Clone, Copy, PartialEq, Eq)] pub struct SurfaceInk { pub primary: u32, pub label: u32, pub secondary: u32, pub muted: u32, pub saved_text: u32 }`
  - `#[derive(Debug, Clone, Copy, PartialEq, Eq)] pub struct ThemePalette { pub bg_canvas: u32, pub bg_sidebar: u32, pub bg_card: u32, pub bg_control: u32, pub bg_viewport: u32, pub border_shell: u32, pub border_div: u32, pub border_control: u32, pub text_primary: u32, pub text_label: u32, pub text_secondary: u32, pub text_muted: u32, pub accent: u32, pub accent_text: u32, pub on_accent: u32, pub is_light: bool }`
  - Methods on `ThemePalette` (`Copy`, zero allocation): `ink_on(surface_hex: u32) -> SurfaceInk`, `canvas_ink(self) -> SurfaceInk`, `sidebar_ink(self) -> SurfaceInk`, `card_ink(self) -> SurfaceInk`, `control_ink(self) -> SurfaceInk`, `accent_text_on(self, surface_hex: u32) -> u32`.
  - Semantic constants preserved verbatim: `DISCORD_BLURPLE`, `SAVED_GOLD`, `SAVED_GOLD_TEXT`, `DANGER_RED`, `SUCCESS_GREEN`, `FONT_UI`, `FONT_MONO`.
  - `pub fn active() -> ThemePalette`
  - `pub fn set_active(palette: ThemePalette)`
  - `pub fn derive_palette(config: &ThemeConfig) -> ThemePalette`
  - `pub fn rgb_to_hsv(hex: u32) -> (f32, f32, f32)` / `pub fn hsv_to_rgb(h: f32, s: f32, v: f32) -> u32`
  - `pub fn relative_luminance(hex: u32) -> f32` / `pub fn contrast_ratio(a: u32, b: u32) -> f32`
  - `pub fn parse_hex_color(raw: &str) -> Option<u32>` / `pub fn format_hex_color(hex: u32) -> String`
  - `pub fn generate_shades(hex: u32) -> [u32; 5]` (darker-to-lighter around `hex`, with index `2 == hex`)
  - Convenience color getters: `color(hex: u32) -> Rgba`, `with_alpha(hex: u32, alpha: f32) -> Rgba` (unchanged).

- [ ] **Step 1: Write failing tests in `crates/trophy-ui/src/theme.rs`**

- `default_vscode_dark_matches_exact_hex_spec`: `derive_palette(&BuiltInTheme::VsCodeDark.default_config())` equals every exact historical hex (`0x1F1F1F`, `0x181818`, `0x252526`, `0x2D2D2D`, `0x121212`, `0x2B2B2B`, `0x333333`, `0x3C3C3C`, `0xE5E5E5`, `0xCCCCCC`, `0x9D9D9D`, `0x767676`, `0x0078D4`, `0x3794FF`).
- `derive_palette_ensures_readable_contrast_on_light_and_dark_surfaces`: for `surface_base` in `[0x000000, 0x1F1F1F, 0xFFFFFF, 0xFFFF00, 0x00FFAA]` and `accent` in `[0x0078D4, 0x111111, 0xEEEEEE]`, assert `contrast_ratio(p.text_primary, p.bg_canvas) >= 4.5` and `contrast_ratio(p.accent_text, p.bg_canvas) >= 3.0`.
- `on_accent_flips_for_bright_and_dark_accents`: assert `derive_palette` produces `on_accent == 0xFFFFFF` for `#0078D4` and `0x121212` for `#FFEE00` / `#FFFFFF`, with `contrast_ratio(p.on_accent, p.accent) >= 4.5` across dark, mid, and bright accents.
- `ink_on_handles_mixed_dark_and_light_surface_overrides`: Dark canvas (`#1F1F1F`) + white sidebar override (`#FFFFFF`) yields light ink on canvas (`contrast >= 4.5`), dark ink + `saved_text == 0x9A7200` (`contrast >= 4.5`) on sidebar, and vice versa for Light canvas (`#F5F5F5`) + dark sidebar override (`#12151E`).
- `saved_text_has_readable_contrast_on_light_and_dark_cards`: verify `contrast_ratio(p.card_ink().saved_text, p.bg_card) >= 4.5` for both `VsCodeDark` and `LightModern`.
- `derive_palette_respects_individual_surface_overrides`: overriding `sidebar_override: Some(0x12151E)` sets `bg_sidebar == 0x12151E` while `bg_canvas`, `bg_card`, and `bg_control` remain auto-derived.
- `hsv_rgb_and_hex_round_trips`: verify `0x0078D4` → HSV → RGB within ±1 per channel; `parse_hex_color("#0078d4") == Some(0x0078D4)`, `parse_hex_color("bad") == None`, `generate_shades(0x0078D4)[2] == 0x0078D4`.

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test -p trophy-ui theme::tests`
Expected: FAIL (missing `ThemePalette`, `derive_palette`, HSV/contrast helpers).

- [ ] **Step 3: Implement `ThemePalette` + tonal math in `theme.rs` and migrate all UI call sites**

- Keep `thread_local! { static ACTIVE_PALETTE: Cell<ThemePalette> = Cell::new(ThemePalette::vscode_dark()); }`.
- Special-case exact `BuiltInTheme::VsCodeDark.default_config()` surface/text/border tokens so historical Trophy look is 100% pixel-identical, while deriving all other tints/overrides smoothly via RGB mixing + luminance check (`is_light = relative_luminance(canvas) > 0.45`).
- In `derive_palette`, compute `on_accent` from `relative_luminance(accent)` (`0xFFFFFF` if `<= 0.45`, else `0x121212`), and brighten/darken `accent_text` in small steps until `contrast_ratio(accent_text, bg_canvas) >= 4.5` (falling back to dark/light extreme if needed). Expose `ink_on(surface_hex)`, `canvas_ink()`, `sidebar_ink()`, `card_ink()`, `control_ink()`, and `accent_text_on(surface_hex)`.
- Replace `theme::BG_*`, `theme::BORDER_*`, `theme::TEXT_*`, `theme::ACCENT_BLUE`, and `theme::ACCENT_BLUE_TEXT` across `app.rs`, `sidebar.rs`, `library.rs`, `player_view.rs`, and `settings_view.rs` with `let p = theme::active();` reads:
  - Filled accent buttons (`Start Replay`, `Save Last 30s`, active segmented buttons, `+ Save Preset`) and `sidebar.rs`'s `TROPHY_LOGO_FG_SVG` use `theme::color(p.on_accent)`.
  - Sidebar/card/control text uses `p.sidebar_ink()`, `p.card_ink()`, `p.control_ink()`, `p.canvas_ink()`, and `p.accent_text_on(...)` so mixed dark/light overrides stay readable, and `★ Saved` text on light surfaces uses `ink.saved_text` (`0x9A7200`).
  - Always-dark overlays (video viewport HUD, thumbnail duration/track badges, `Export to Discord` label & Clyde SVG on `DISCORD_BLURPLE`) remain `gpui::white()` / `#FFFFFF`.
- Call `theme::set_active(theme::derive_palette(&settings.theme));` inside `TrophyApp::new`.

- [ ] **Step 4: Run tests and clippy**

Run: `cargo test -p trophy-ui && cargo clippy -p trophy-ui --all-targets -- -D warnings`
Expected: PASS, 0 warnings.

- [ ] **Step 5: Commit**

```bash
git add crates/trophy-ui/src/theme.rs crates/trophy-ui/src/app.rs crates/trophy-ui/src/views/sidebar.rs crates/trophy-ui/src/views/library.rs crates/trophy-ui/src/views/player_view.rs crates/trophy-ui/src/views/settings_view.rs
git commit -m "feat(ui): replace static color constants with tonal auto-shading ThemePalette"
```

---

### Task 4: Multi-Format Notification Sound Storage & Playback

**Files:**
- Create: `crates/trophy-core/src/sound.rs`
- Modify: `crates/trophy-core/src/lib.rs`
- Modify: `crates/trophy-daemon/src/ingest.rs`
- Modify: `crates/trophy-daemon/src/server.rs`

**Interfaces:**
- Consumes: `trophy_core::models::CustomSound`, `trophy_core::paths::TrophyPaths`
- Produces in `trophy_core::sound`:
  - `pub const SUPPORTED_SOUND_EXTENSIONS: [&str; 6] = ["mp3", "opus", "ogg", "oga", "wav", "flac"];`
  - `pub const BUILTIN_SOUNDS: [(&str, &str, &[&str]); 2]` (`"system_default"` / `"Default System Chime"` and `"camera_shutter"` / `"Camera Shutter"`)
  - `pub fn is_supported_sound_extension(path: &Path) -> bool`
  - `pub fn import_custom_sound(src: &Path, sounds_dir: &Path) -> anyhow::Result<CustomSound>` (validates ext & non-empty file, copies into `sounds_dir` with sanitized unique filename, returns `CustomSound`)
  - `pub fn resolve_sound_path(sound_id: &str, custom_sounds: &[CustomSound]) -> Option<PathBuf>` (returns custom file only if it exists and is non-empty; otherwise falls back to built-in `.oga` candidate)
  - `pub fn play_sound_async(path: PathBuf, volume_percent: u8)` (background thread piping `ffmpeg -v error -hide_banner -i <path> -af volume=<gain> -f wav pipe:1` into `pw-play -`; falls back to direct `pw-play <path>` if `ffmpeg` isn't available; waits on both children to prevent zombies)
- Updates `trophy_daemon::ingest::notify_clip_saved(game_name: &str, duration_secs: f64, notify: bool, chime: bool, sound_id: &str, volume: u8, custom_sounds: &[CustomSound])` and its call site in `crates/trophy-daemon/src/server.rs`.

- [ ] **Step 1: Write failing tests in `crates/trophy-core/src/sound.rs`**

- `import_custom_sound_copies_supported_file_and_deduplicates_name`: imports a temp `.mp3` twice, asserts both exist inside `sounds_dir` with distinct filenames and `format == "MP3"`.
- `resolve_sound_path_falls_back_when_custom_file_missing`: passes a `CustomSound` pointing to a nonexistent path, asserts `resolve_sound_path` does NOT return the missing path (falls back to an existing built-in or `None` on minimal container).
- `play_sound_rejects_unsupported_extensions_and_survives_corrupt_file`: `is_supported_sound_extension` returns `false` for `.txt`/`.exe` and `true` for all 6 supported extensions; `import_custom_sound` returns `Err` for `.txt` and 0-byte files.

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test -p trophy-core sound::tests`
Expected: FAIL (`mod sound` not defined).

- [ ] **Step 3: Implement `sound.rs` and wire `ingest.rs` + `server.rs`**

Write `crates/trophy-core/src/sound.rs`, add `pub mod sound;` to `crates/trophy-core/src/lib.rs`, update `notify_clip_saved` in `crates/trophy-daemon/src/ingest.rs` (including its existing unit test call at line 762), and pass the 3 sound settings fields in `crates/trophy-daemon/src/server.rs`.

- [ ] **Step 4: Run tests and clippy**

Run: `cargo test -p trophy-core sound::tests && cargo test -p trophy-daemon && cargo clippy -p trophy-core -p trophy-daemon --all-targets -- -D warnings`
Expected: PASS, 0 warnings.

- [ ] **Step 5: Commit**

```bash
git add crates/trophy-core/src/sound.rs crates/trophy-core/src/lib.rs crates/trophy-daemon/src/ingest.rs crates/trophy-daemon/src/server.rs
git commit -m "feat(core,daemon): support multi-format custom notification sounds with ffmpeg + pw-play"
```

---

### Task 5: Settings 5-Category Sidebar Revamp, Single-Column Layout & `Esc` Precedence

**Files:**
- Modify: `crates/trophy-ui/src/views/sidebar.rs`
- Modify: `crates/trophy-ui/src/views/settings_view.rs`
- Modify: `crates/trophy-ui/src/app.rs`

**Interfaces:**
- Produces in `settings_view`:
  - `#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)] pub enum SettingsCategory { #[default] RecordingVideo, Audio, Keybinds, StorageExport, AppearanceSound }`
  - `impl SettingsCategory { pub const ALL: [SettingsCategory; 5]; pub fn label(self) -> &'static str; pub fn subtitle(self) -> &'static str; }`
  - Fields on `SettingsViewState`: `pub active_category: SettingsCategory`, `pub highlighted_setting_id: Option<&'static str>`
  - `pub fn resolve_settings_escape(capturing_keybind: bool, search_open: bool, picker_open: bool, dropdown_open: bool, input_focused: bool) -> SettingsEscapeAction` (`CancelCapture`, `CloseSearch`, `ClosePicker`, `CloseDropdown`, `UnfocusInput`, `ExitToLibrary`)

- [ ] **Step 1: Write failing test `settings_escape_priority_unwinds_in_order` in `settings_view.rs`**

Assert exact unwind precedence: `CancelCapture` > `CloseSearch` > `ClosePicker` > `CloseDropdown` > `UnfocusInput` > `ExitToLibrary` across all 6 single-flag and stacked combinations.

- [ ] **Step 2: Run test to verify failure**

Run: `cargo test -p trophy-ui views::settings_view::tests::settings_escape_priority_unwinds_in_order`
Expected: FAIL (`SettingsEscapeAction` / `resolve_settings_escape` not defined).

- [ ] **Step 3: Implement 5-category sidebar + centered `880px` single-column Settings layout**

- In `sidebar.rs`: when `on_settings`, render **`← Back to Library`** (`Route::Library`) + `SETTINGS` heading + the 5 `SettingsCategory::ALL` rows (no count badges; active row uses `with_alpha(p.accent, 0.16)` + 3px left bar + `p.accent_text`). Hide the redundant bottom `⚙ Settings` row when `on_settings`.
- In `settings_view.rs`: split header into breadcrumb `Settings / <Category>` + subtitle + placeholder slot for the `Ctrl+K` trigger (wired in Task 8) + autosave pill. Render a centered `max_w(px(880.0))` scrollable column showing only the active category's cards (`RecordingVideo`: `Replay Buffer & Capture` + `Video Encoding` including `Discord Export Encoder`; `Audio`: `Audio Separation`; `Keybinds`: `Global Keybinds`; `StorageExport`: `Compression & Auto-Pruning` + `Discord Copy Size Limit`; `AppearanceSound`: placeholder card wired in Task 7).
- Remove duplicate Notification/Chime toggles from `Keybinds` card (they move into `Appearance & Sound` in Task 7).
- Wire `resolve_settings_escape(...)` inside `settings_view::handle_key_down` (returning `false` only for `ExitToLibrary` so `app.rs` exits to `Route::Library`).

- [ ] **Step 4: Run tests and clippy**

Run: `cargo test -p trophy-ui && cargo clippy -p trophy-ui --all-targets -- -D warnings`
Expected: PASS, 0 warnings.

- [ ] **Step 5: Commit**

```bash
git add crates/trophy-ui/src/views/sidebar.rs crates/trophy-ui/src/views/settings_view.rs crates/trophy-ui/src/app.rs
git commit -m "feat(ui): reorganize Settings into 5 sidebar categories and centered single-column layout"
```

---

### Task 6: Native GPUI HSV Color Picker Popover

**Files:**
- Create: `crates/trophy-ui/src/views/color_picker.rs`
- Modify: `crates/trophy-ui/src/views/mod.rs`

**Interfaces:**
- Consumes: `crate::theme::{rgb_to_hsv, hsv_to_rgb, parse_hex_color, format_hex_color, generate_shades, active}`
- Produces in `crate::views::color_picker`:
  - `#[derive(Debug, Clone, Copy, PartialEq, Eq)] pub enum ColorPickerTarget { Accent, MasterSurface, Canvas, Sidebar, Card, Control }` with `title(self) -> &'static str`
  - `pub struct ColorPickerState { pub open: Option<ColorPickerTarget>, pub hue: f32, pub sat: f32, pub val: f32, pub hex_draft: String, pub r_draft: String, pub g_draft: String, pub b_draft: String, pub focused_input: Option<PickerInputField>, pub selected_all: bool, pub dragging: Option<PickerDragAxis> }`
  - `impl ColorPickerState { pub fn open_for(&mut self, target: ColorPickerTarget, initial_hex: u32); pub fn close(&mut self); pub fn current_hex(&self) -> u32; pub fn set_from_hex(&mut self, hex: u32); pub fn set_sv(&mut self, sat: f32, val: f32); pub fn set_hue(&mut self, hue: f32); pub fn handle_key_down(&mut self, event: &KeyDownEvent, cx: &mut Context<TrophyApp>) -> Option<ColorPickerUpdate>; }`
  - `pub fn render_color_picker_popover(state: &ColorPickerState, on_change: ..., on_commit: ..., on_reset: ..., on_close: ...) -> AnyElement`
  - `pub fn build_sv_field_image(hue: f32) -> Arc<RenderImage>` (128×80 BGRA buffer cached per quantized hue)
  - `pub fn build_hue_bar_image() -> Arc<RenderImage>` (180×1 BGRA buffer cached once)

- [ ] **Step 1: Write failing unit tests in `color_picker.rs`**

- `picker_state_syncs_hex_rgb_and_hsv`: `open_for(ColorPickerTarget::Accent, 0x0078D4)` sets `hex_draft == "#0078D4"`, `r_draft == "0"`, `g_draft == "120"`, `b_draft == "212"`; calling `set_sv(0.5, 0.8)` clamps cleanly and updates `hex_draft` and RGB drafts.
- `picker_drag_clamps_bounds`: `set_sv(-0.5, 2.0)` yields `sat == 0.0, val == 1.0`; `set_hue(400.0)` wraps into `[0.0, 360.0)`.

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test -p trophy-ui views::color_picker::tests`
Expected: FAIL (`color_picker` module not defined).

- [ ] **Step 3: Implement `color_picker.rs` and export from `views/mod.rs`**

Implement the 304×356 popover matching FigCraft frame `03C`: header (`title` + `Reset`), cached `RenderImage` SV field (`272×164`) with crosshair, cached Hue bar (`272×14`) with thumb, live swatch + `HEX`/`R`/`G`/`B` boxes (with `Ctrl+A` / replace-on-type / paste), and 5 `SHADES` quick chips. Support mouse-down + mouse-move dragging for smooth live updates and commit callback on mouse-up / `Enter`.

- [ ] **Step 4: Run tests and clippy**

Run: `cargo test -p trophy-ui views::color_picker::tests && cargo clippy -p trophy-ui --all-targets -- -D warnings`
Expected: PASS, 0 warnings.

- [ ] **Step 5: Commit**

```bash
git add crates/trophy-ui/src/views/color_picker.rs crates/trophy-ui/src/views/mod.rs
git commit -m "feat(ui): add native GPUI HSV color picker popover"
```

---

### Task 7: Appearance & Sound Category UI (Scrollable Presets, Custom Save, Surface Overrides & Sound Table)

**Files:**
- Create: `crates/trophy-ui/src/views/appearance_section.rs`
- Modify: `crates/trophy-ui/src/views/mod.rs`
- Modify: `crates/trophy-ui/src/views/settings_view.rs`

**Interfaces:**
- Consumes: `trophy_core::models::{BuiltInTheme, ThemeConfig, CustomThemePreset, CustomSound, upsert_custom_theme, delete_custom_theme}`, `trophy_core::sound::{import_custom_sound, resolve_sound_path, play_sound_async, BUILTIN_SOUNDS}`, `crate::theme::{derive_palette, set_active}`, `crate::views::color_picker::{ColorPickerState, ColorPickerTarget, render_color_picker_popover}`
- Produces:
  - `pub const PRESET_GRID_COLS: usize = 5;`
  - `pub fn preset_row_count(total: usize) -> usize`
  - `pub fn preset_row_slice(row: usize, total: usize) -> std::ops::Range<usize>`
  - `pub fn filter_theme_presets<'a>(query: &str, custom: &'a [CustomThemePreset]) -> (Vec<BuiltInTheme>, Vec<&'a CustomThemePreset>)`
  - `pub fn render_appearance_and_sound(app: &TrophyApp, cx: &mut Context<TrophyApp>) -> AnyElement`
  - Draft fields on `SettingsViewState`: `preset_search_draft: String`, `preset_name_draft: String`, `preset_error: Option<String>`, `preset_scroll_handle: UniformListScrollHandle`, `color_picker: ColorPickerState`
  - New `SettingsInputField` variants: `PresetSearch`, `PresetName` (wired into existing `Ctrl+A`/backspace/delete/copy/cut/paste/`Esc` handlers in `settings_view.rs`).

- [ ] **Step 1: Write failing unit tests in `appearance_section.rs`**

- `filter_theme_presets_matches_builtin_and_custom_case_insensitively`: assert empty query returns all 5 built-ins and all custom entries; query `"cyber"` returns `([], [my_cyber_blue])`; query `"DARK"` returns `[VsCodeDark, SlateDark]` (and any custom preset whose name contains `"dark"`).
- `preset_grid_row_slicing_handles_empty_partial_and_multi_row`: assert `preset_row_count(0) == 0`, `preset_row_count(5) == 1`, `preset_row_count(6) == 2`, `preset_row_count(12) == 3`; assert `preset_row_slice(0, 12) == 0..5`, `preset_row_slice(1, 12) == 5..10`, `preset_row_slice(2, 12) == 10..12`, `preset_row_slice(3, 12) == 12..12`.

- [ ] **Step 2: Run test to verify failure**

Run: `cargo test -p trophy-ui views::appearance_section::tests`
Expected: FAIL (`appearance_section` not defined).

- [ ] **Step 3: Implement `appearance_section.rs` matching FigCraft `03D` / `03E` with `uniform_list` culling**

- **`Theme & Surface Shades` card:**
  - Header with `Reset All` button (resets to `BuiltInTheme::VsCodeDark`).
  - `THEME PRESETS` row with count (`5 built-in · N custom`) and `Search presets…` input (`Ctrl+A`). Changing `preset_search_draft` resets `preset_scroll_handle` offset to `0.0`.
  - Bounded 2-row **virtualized/culled** container (`h(px(196.0))`) using `gpui::uniform_list("settings-theme-presets-grid", preset_row_count(total), ...)` tracking `preset_scroll_handle` (`PRESET_GRID_COLS = 5`, `92px` row height), so off-screen preset rows are **completely culled** and never laid out or painted (matching `library.rs`). Custom tiles show `CUSTOM` badge + `✕` delete icon (calls `delete_custom_theme`, resets active palette & persists).
  - Inline `+ Save Preset` bar (`PresetName` input + button calling `upsert_custom_theme`, shows inline error if empty, persists to SQLite).
  - Master controls row: `Accent Color` quick dots + hex trigger, `Master Surface Tint (Auto-Shade)` hex trigger.
  - `SURFACE SHADES (INDIVIDUAL OVERRIDES)` table (`Canvas`, `Sidebar`, `Cards`, `Controls`) showing `Auto-derived` vs `Custom` badge, hex swatch, `Pick Color` (opens `ColorPickerState` popover), and `Reset` link on custom rows.
- **`Notifications & Save Chime` card:**
  - Side-by-side toggles (`Desktop notification on save`, `Confirmation chime on save`).
  - `NOTIFICATION SOUND` table listing the 2 built-in sounds + imported `custom_sounds`, with format pill (`OGA`/`MP3`/`OPUS`/`WAV`/`FLAC`), `▶ Preview` (calls `resolve_sound_path` + `play_sound_async`), `Select` / `✓ Active`, and `✕` remove on custom rows (deletes file best-effort, falls back to `"system_default"` if active).
  - Bottom bar: `+ Add Custom Sound (MP3, Opus, OGG, WAV, FLAC)` button (opens `rfd::AsyncFileDialog` filtered by `SUPPORTED_SOUND_EXTENSIONS`, copies via `import_custom_sound` into `default_paths().sounds_dir()`, persists) + `Chime Volume` slider (`0–100%`).
- Wire `render_appearance_and_sound` into `SettingsCategory::AppearanceSound` in `settings_view.rs`. Ensure live picker drag updates `theme::set_active(...)` immediately and mouse-up/commit persists via `persist_settings`.

- [ ] **Step 4: Run tests and clippy**

Run: `cargo test -p trophy-ui && cargo clippy -p trophy-ui --all-targets -- -D warnings`
Expected: PASS, 0 warnings.

- [ ] **Step 5: Commit**

```bash
git add crates/trophy-ui/src/views/appearance_section.rs crates/trophy-ui/src/views/mod.rs crates/trophy-ui/src/views/settings_view.rs
git commit -m "feat(ui): implement Appearance & Sound category with tonal presets and custom chimes"
```

---

### Task 8: Global Settings Quick Search Palette (`Ctrl+K`) & Jump Highlight

**Files:**
- Create: `crates/trophy-ui/src/views/settings_search.rs`
- Modify: `crates/trophy-ui/src/views/mod.rs`
- Modify: `crates/trophy-ui/src/views/settings_view.rs`

**Interfaces:**
- Consumes: `crate::views::settings_view::SettingsCategory`, `crate::theme::active`
- Produces in `crate::views::settings_search`:
  - `pub struct SettingSearchEntry { pub id: &'static str, pub title: &'static str, pub description: &'static str, pub keywords: &'static [&'static str], pub category: SettingsCategory }`
  - `pub const SETTINGS_SEARCH_INDEX: &[SettingSearchEntry]` (covers every setting across all 5 categories, including `"discord-export-encoder"` and `"discord-copy-size-limit"`, `"theme-presets"`, `"master-surface-tint"`, `"notification-sound"`, etc.)
  - `pub fn search_settings(query: &str) -> Vec<&'static SettingSearchEntry>`
  - `pub struct SettingsSearchState { pub open: bool, pub query: String, pub selected_index: usize, pub selected_all: bool }`
  - `pub fn render_quick_search_modal(state: &SettingsSearchState, cx: &mut Context<TrophyApp>) -> AnyElement`

- [ ] **Step 1: Write failing tests in `settings_search.rs`**

- `settings_search_matches_across_categories_and_ignores_capture`: searching `"discord"` returns both `"discord-export-encoder"` (`RecordingVideo`) and `"discord-copy-size-limit"` (`StorageExport`); searching `"opus"` returns audio separation; empty query returns empty matches slice (modal displays `JUMP TO CATEGORY` rows instead).
- Verify `handle_key_down` in `settings_view.rs` does NOT open `Ctrl+K` palette when `capturing_keybind.is_some()`.

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test -p trophy-ui views::settings_search::tests`
Expected: FAIL (`settings_search` module not defined).

- [ ] **Step 3: Implement `settings_search.rs` and wire into `settings_view.rs`**

- Add `pub search_palette: SettingsSearchState` to `SettingsViewState`.
- Render the clickable header trigger pill (`Search settings… [Ctrl][K]`) immediately left of the green autosave pill.
- Intercept `Ctrl+K` (`ks.key.eq_ignore_ascii_case("k") && ks.modifiers.control && !ks.modifiers.alt && !ks.modifiers.platform`) in `settings_view::handle_key_down` **after** the `capturing_keybind` branch so Hyprland keybind capture can still bind `Ctrl+K` cleanly.
- When the palette is open: handle typing, `Ctrl+A` / backspace / delete / copy / cut / paste, `ArrowUp` / `ArrowDown` wrapping, `Enter` (closes palette, sets `active_category`, sets `highlighted_setting_id = Some(entry.id)` and spawns a 2-second timer clearing the highlight ring), and `Esc` (closes palette).
- Render `render_quick_search_modal` via `deferred(...).with_priority(3)` over a `#000000` 58% backdrop matching FigCraft frame `03F`.

- [ ] **Step 4: Run full workspace verification**

Run: `cargo test --workspace && cargo clippy --workspace --all-targets -- -D warnings`
Expected: PASS, 0 failures, 0 warnings across all 3 crates.

- [ ] **Step 5: Commit**

```bash
git add crates/trophy-ui/src/views/settings_search.rs crates/trophy-ui/src/views/mod.rs crates/trophy-ui/src/views/settings_view.rs
git commit -m "feat(ui): add Ctrl+K global settings quick search palette with jump highlight"
```

---

## Final Verification Checklist
- Confirm `packaging/TrophyPacman.svg` is removed and `packaging/trophy.svg` + `packaging/trophy.png` (`256×256`) reflect the new logo.
- Confirm `cargo test --workspace && cargo clippy --workspace --all-targets -- -D warnings` passes with 0 failures and 0 warnings.
- Confirm all commits are on `dev` (not `main`), and provide **fish**-compatible rebuild/install/restart commands for the user.
