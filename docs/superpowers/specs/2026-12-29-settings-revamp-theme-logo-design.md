# Settings Revamp, UI Customizability & New Logo — Design Spec

**Date:** 2026-12-29
**Branch:** `dev` (`origin/dev`)
**Related Issues:** [Who-again/Trophy#5](https://github.com/Who-again/Trophy/issues/5), [Who-again/Trophy#7](https://github.com/Who-again/Trophy/issues/7)

## Intent & Why

Trophy's Settings screen currently dumps all controls into a single crowded 2×2 grid. To make Settings calm to navigate and support two requested enhancements together, this design combines three upgrades on `dev`:

1. **Settings Revamp:** Replace the library sidebar items while inside Settings with 5 focused categories, a `← Back to Library` button, a centered single-column layout (`880px`), and a **`Ctrl+K` Global Settings Quick Search** palette.
2. **UI Customizability (Issue #5):** Add a live theme engine with **tonal auto-shading** (pick one master surface tint + accent color to derive the whole UI safely), **individual surface overrides** (`Canvas`, `Sidebar`, `Cards`, `Controls`), **local custom theme presets** saved in SQLite (with a bounded 2-row scrollable grid + preset search), a **native GPUI HSV color picker**, and **custom notification sounds** (`MP3`, `Opus`, `OGG`, `OGA`, `WAV`, `FLAC`) with volume control and preview.
3. **New Logo Rollout (Issue #7):** Replace the old Trophy logo across packaging (`trophy.svg`, `trophy.png`), the UI sidebar badge (clean Pac-Man mark on the accent square), and desktop notifications (`--icon=trophy`).

## Approved FigCraft Mockups

All mockups live as new frames in the open **`Trophy Design`** FigCraft document (existing frames `03 — Settings` `id: 494` and `03 — Settings Revamped` `id: 1332` are untouched):

- **`03A — Settings Revamped Proposal (Recording & Video)`** (`id: 1529`) — 5-category sidebar, `← Back to Library`, Pac-Man header icon, focused `880px` single-column cards (`Replay Buffer & Capture` + `Video Encoding`).
- **`03B — Settings Revamped Proposal (Appearance & Sound)`** (`id: 1530`) — Base Theme tiles, Accent swatches, `Notifications & Save Chime` table.
- **`03C — Settings Revamped Proposal (Color Picker Open)`** (`id: 1770`) — Native HSV color picker popover (2D SV field, Hue bar, live swatch, `HEX`/`R`/`G`/`B`, 5 `SHADES`, `Reset`).
- **`03D — Settings Revamped Proposal (Tonal Shades & Custom Presets)`** (`id: 1954`) — Built-in + custom preset tiles, inline `+ Save Preset` bar, Master Surface Tint (auto-shade) + Accent controls, and `SURFACE SHADES` override table (`Auto-derived` vs `Custom` + `Reset`).
- **`03E — Settings Revamped Proposal (Scrollable Presets & Search)`** (`id: 2166`) — Bounded 2-row scrollable presets container (`196px` tall), `Search presets…` filter box, and header `Search settings… [Ctrl][K]` pill.
- **`03F — Settings Revamped Proposal (Ctrl+K Quick Search Palette)`** (`id: 2408`) — Centered modal palette (`640×438`), live matching settings with category pills, `JUMP TO CATEGORY` rows, and keyboard shortcut footer.

## Approaches Considered

| Approach | Summary | Trade-offs | Decision |
| :--- | :--- | :--- | :--- |
| **1. Tonal Auto-Shading + Individual Overrides + `ffmpeg \| pw-play`** | Replace `pub const u32` colors in `theme.rs` with a live `ThemePalette` derived from a master surface tint and accent, layered with optional per-surface overrides and saved SQLite presets; decode custom sounds via `ffmpeg` piped to `pw-play`. | Touches ~481 `theme::` call sites across 5 UI files (medium refactor), zero new Rust crate dependencies. | **Selected** |
| **2. Flat Manual Color Table** | Edit every token (`Canvas`, `Sidebar`, `Card`, `Control`, `Border`, `Text`, `Accent`) manually without auto-shading. | Less math, but tedious to shift the whole UI vibe and easy to break text contrast. | Rejected |
| **3. Presets + Accent Picker Only** | Pick one of 5 built-in presets plus a custom Accent color; no surface overrides. | Smallest diff and safe contrast, but does not allow customizing individual surfaces as requested. | Rejected |

## Goals, Non-Goals & Anti-Goals

### Goals
- Live 60–120 FPS UI updates while dragging inside the HSV color picker (persist to SQLite on mouse-up / commit).
- Auto-contrasted readable text (`>= 4.5:1` luminance contrast) on any user-chosen master surface tint, including bright or neon colors, bright accents, and mixed dark/light individual surface overrides.
- **Borrow-checker-first performance:** Prioritize borrowing (`&str`, `&[T]`, `Copy` IDs/enums/indices, `SharedString::new_static`, references into `app.settings`) over `.clone()` everywhere in new and modified code. Only clone when an owned value is strictly required across a GPUI `'static` listener or async boundary, and even then prefer `Copy` handles/indices or `SharedString` over cloning `String` or `Vec`.
- Zero new Rust crate dependencies (reuse `ffmpeg`, `pw-play`, `rfd`, `serde_json`, `rusqlite`, and `gpui` already in the workspace).
- Backwards-compatible SQLite `AppSettings` deserialization via `#[serde(default)]` — existing DBs open seamlessly with default VS Code Dark theme and default system chime.
- Full `Ctrl+A` block selection (replace-on-type, backspace/delete, copy/cut) on every new text input: preset name, preset search, color picker `HEX`/`R`/`G`/`B`, and `Ctrl+K` quick-search query.

### Non-Goals
- JSON theme import/export (local SQLite custom presets are sufficient).
- Committing to or merging into `main` (all work stays on `dev` until approved).
- External GTK/portal color-picker dialogs.

### Anti-Goals
- Never override semantic indicator colors (`★ Saved` gold `#CCA700` / `#E5C07B`, Discord Blurple `#5865F2`, Live REC `#F14C4C`, Success `#3FB950`).
- Never block or fail `save_clip()` if a custom sound file is missing, deleted, or corrupt — fall back silently to the built-in system chime.
- Never allow `Ctrl+K` to hijack active Hyprland keybind capture mode.
- Never overwrite existing FigCraft mockup frames.

## Component Specifications

### 1. New Logo Rollout (Issue #7)
- Copy `packaging/TrophyPacman.svg` to `packaging/trophy.svg` (and remove duplicate `packaging/TrophyPacman.svg` once swapped).
- Render `packaging/trophy.png` at `256×256` via `rsvg-convert -w 256 -h 256 packaging/trophy.svg -o packaging/trophy.png`.
- Existing packaging targets (`packaging/trophy.desktop` `Icon=trophy`, `packaging/arch/PKGBUILD`, `packaging/aur/PKGBUILD`, `packaging/appimage/build-appimage.sh`) already reference `trophy.svg` and `trophy.png`.
- Render the logo via `gpui::svg().data(TROPHY_LOGO_FG_SVG).size(px(36.0)).flex_none().text_color(theme::color(p.on_accent))` (initially `gpui::white()` in Task 1, switched to `p.on_accent` once `ThemePalette` lands in Task 3). This keeps 100% fidelity with the user's real logo artwork while adapting both badge background and foreground ink cleanly with their chosen Accent Color (default `#0078D4`).
- Pass `--icon=trophy` to `notify-send` in `crates/trophy-daemon/src/ingest.rs`.

### 2. Settings Navigation & Layout
- Add `SettingsCategory` enum: `RecordingVideo` (`Recording & Video`), `Audio` (`Audio`), `Keybinds` (`Keybinds`), `StorageExport` (`Storage & Export`), `AppearanceSound` (`Appearance & Sound`).
- When `app.route == Route::Settings`, the sidebar swaps the `LIBRARY`/`GAMES` nav list for:
  - A **`← Back to Library`** button (`Route::Library`)
  - A `SETTINGS` heading and the 5 category rows (no count badges; active row gets accent tint + 3px left accent bar)
  - No redundant bottom `⚙ Settings` highlight
- Main Settings area renders a breadcrumb header (`Settings / <Category>` + subtitle + `Search settings… [Ctrl][K]` trigger pill + autosave status pill) and a centered `max_w(px(880.0))` scrollable single column showing only the active category's cards:
  1. `Recording & Video`: `Replay Buffer & Capture` (Replay Length, Resolution, FPS, Start on launch) + `Video Encoding` (`Video Encoder`, `Discord Export Encoder`).
  2. `Audio`: `Audio Separation (PipeWire)` (dual-track toggle, Desktop/Mic dropdowns, Opus info pill, Refresh Devices).
  3. `Keybinds`: `Global Keybinds (Hyprland)` (IPC callout, Save Replay Clip, Toggle Replay).
  4. `Storage & Export`: `Compression & Auto-Pruning` (Auto-compress, Preset, Clips Directory + Browse, Auto-prune + Max GB/Days, `★ Saved` banner) + `Discord Export` (`Discord Copy Size Limit` presets + custom MB input).
  5. `Appearance & Sound`: `Theme & Surface Shades` + `Notifications & Save Chime`.
- **`Esc` precedence inside Settings:**
  1. Cancel active Hyprland keybind capture
  2. Close `Ctrl+K` Quick Search Palette
  3. Close open Color Picker Popover (reverts live preview if uncommitted? Commit on mouse-up, `Esc` simply closes the popover cleanly keeping the last committed/applied value)
  4. Close open dropdown menu
  5. Revert & unfocus active text/numeric input
  6. Return to `Route::Library`

### 3. Tonal Theme Engine (`theme.rs` + `models.rs`)
- **Built-in presets (`BuiltInTheme`):**
  - `VsCodeDark` *(default)*: canvas `#1F1F1F`, sidebar `#181818`, card `#252526`, control `#2D2D2D`, accent `#0078D4`
  - `MidnightOled`: canvas `#111111`, sidebar `#0A0A0A`, card `#1B1B1B`, control `#242424`, accent `#0078D4`
  - `Catppuccin`: canvas `#1E1E2E`, sidebar `#181825`, card `#313244`, control `#45475A`, accent `#89B4FA`
  - `SlateDark`: canvas `#181E29`, sidebar `#12161F`, card `#242D3D`, control `#2E3A4F`, accent `#38BDF8`
  - `LightModern`: canvas `#F5F5F5`, sidebar `#E8E8E8`, card `#FFFFFF`, control `#E2E2E2`, accent `#0078D4`
- **Tonal auto-shading (`derive_palette(config: &ThemeConfig) -> ThemePalette`):**
  - Determine `is_light = relative_luminance(surface_base) > 0.45`.
  - When dark: `sidebar` = darken 22% (`mix` toward black), `viewport` = darken 40%, `card` = lighten 6% (mix toward white), `control` = lighten 11%, borders = lighten 9% / 14% / 20%, text = `#E5E5E5` / `#CCCCCC` / `#9D9D9D` / `#767676`.
  - When light: `sidebar` = darken 5%, `viewport` = darken 10%, `card` = `#FFFFFF`, `control` = darken 8%, borders = darken 12% / 18% / 24%, text = `#1A1A1A` / `#333333` / `#555555` / `#737373`.
  - Ensure `accent_text` is brightened on dark canvases or darkened on light canvases so contrast stays legible (`>= 4.5:1` target against `canvas`).
  - Layer optional per-surface overrides (`canvas_override`, `sidebar_override`, `card_override`, `control_override`) directly on top of the derived palette.
  - Keep semantic constants unchanged: `SAVED_GOLD = 0xCCA700`, `SAVED_GOLD_TEXT = 0xE5C07B`, `DISCORD_BLURPLE = 0x5865F2`, `DANGER_RED = 0xF14C4C`, `SUCCESS_GREEN = 0x3FB950`.
  - **4 Light / Bright-Accent / Mixed-Surface Contrast Rules:**
    1. **`on_accent: u32` token on `ThemePalette`:** Computed from `relative_luminance(accent)` (`#FFFFFF` when `<= 0.45`, `#121212` when `> 0.45`, guaranteed `>= 4.5:1` contrast). Used for text and icons on all filled accent buttons (`Start Replay`, `Save Last 30s`, active segmented buttons `30s`/`Balanced`/etc., `+ Save Preset`) and for `TROPHY_LOGO_FG_SVG` inside the accent-filled `36×36` sidebar badge.
    2. **Per-surface ink (`SurfaceInk` + `ThemePalette::ink_on(surface_hex: u32) -> SurfaceInk`):** `Copy` struct `{ primary, label, secondary, muted, saved_text }` with helpers `canvas_ink()`, `sidebar_ink()`, `card_ink()`, `control_ink()`. When `relative_luminance(surface_hex) > 0.45`, returns dark ink (`0x1A1A1A`, `0x333333`, `0x555555`, `0x737373`) and darkened gold `saved_text = 0x9A7200` (`>= 4.5:1` on light surfaces). Otherwise returns light ink (`0xE5E5E5`, `0xCCCCCC`, `0x9D9D9D`, `0x767676`) and `saved_text = SAVED_GOLD_TEXT` (`0xE5C07B`). Also provide `accent_text_on(surface_hex: u32) -> u32` (and/or precomputed `sidebar_accent_text`, `card_accent_text`) so active labels on overridden sidebars/cards keep `>= 4.5:1` contrast.
    3. **Always-dark overlays stay white:** Video viewport HUD overlays (`BG_VIEWPORT`), thumbnail duration/track badges over video thumbnails, and `Export to Discord` (`DISCORD_BLURPLE = 0x5865F2` + white label + white Clyde SVG) stay `gpui::white()` / `#FFFFFF` in both Light and Dark themes.
    4. **`★ Saved` gold contrast:** Keep `SAVED_GOLD = 0xCCA700` for border/accent badges and `SAVED_GOLD_TEXT = 0xE5C07B` on dark surfaces; on light surfaces use `ink.saved_text` (`0x9A7200`) so `★ Saved` stays unmistakable and readable (`>= 4.5:1` on `#FFFFFF`/`#F5F5F5`).
  - Note: Built-in `VsCodeDark` with default accent `#0078D4` and no overrides MUST return the exact historical Trophy hex values (`0x1F1F1F`, `0x181818`, `0x252526`, `0x2D2D2D`, `0x121212`, `0x2B2B2B`, `0x333333`, `0x3C3C3C`, `0xE5E5E5`, `0xCCCCCC`, `0x9D9D9D`, `0x767676`, `0x0078D4`, `0x3794FF`).
- **Runtime access:** Store active `ThemePalette` in a `thread_local! Cell<ThemePalette>` initialized to `ThemePalette::vscode_dark()`. `TrophyApp` calls `theme::set_active(theme::derive_palette(&self.settings.theme))` on launch, on settings load, and on every live picker drag update.
- **Custom Theme Presets (`CustomThemePreset`):**
  - Saved in `AppSettings::custom_themes: Vec<CustomThemePreset>` (`{ id, name, config: ThemeConfig }`).
  - Saving with a trimmed name matching an existing custom preset (case-insensitive) updates that preset in place; empty names are rejected cleanly with inline feedback.
  - Deleting the currently active custom preset switches `active_preset_id` to `"vscode_dark"` without losing app stability.
  - Presets grid renders in a fixed-height 2-row **virtualized/culled** container (`h(px(196.0))`) using GPUI's `uniform_list` (`PRESET_GRID_COLS = 5`, `UniformListScrollHandle`, matching `library.rs`), so off-screen theme preset rows are never laid out or painted. Includes a compact `Search presets…` filter input in the header that resets the scroll offset on change.

### 4. Native GPUI HSV Color Picker Popover
- Reusable `ColorPickerState` supporting `ColorPickerTarget`: `Accent`, `MasterSurface`, `Canvas`, `Sidebar`, `Card`, `Control`.
- Renders a `304px`-wide floating popover (`deferred(...).with_priority(2)`) anchored beneath the clicked trigger:
  - Header: target label (`Pick Accent Color`, `Pick Sidebar Shade`, etc.) + `Reset` action.
  - 2D Saturation × Brightness field (`272×164`, rendered from a cached `128×80` BGRA `RenderImage` rebuilt only when Hue changes) with draggable white-ring crosshair.
  - Horizontal Hue spectrum bar (`272×14`, cached `180×1` BGRA `RenderImage`) with draggable thumb.
  - Live swatch + `HEX` + `R` / `G` / `B` editable boxes (all supporting `Ctrl+A` / replace-on-type / paste).
  - `SHADES` row: 5 darker-to-lighter tints around the selected color for one-click fine-tuning.
- Dragging updates `theme::set_active(...)` immediately at 60–120 FPS; mouse-up / text commit persists to SQLite.

### 5. Custom Notification Sounds (`MP3`, `Opus`, `OGG`, `OGA`, `WAV`, `FLAC`)
- Store imported custom sounds in `TrophyPaths::sounds_dir()` (`<data_dir>/sounds/`), copying the chosen file on import with a sanitized unique filename so deleting the original download doesn't break chimes.
- `AppSettings` fields (all `#[serde(default)]`):
  - `notification_sound_id: String` (default `"system_default"`, built-ins: `"system_default"`, `"camera_shutter"`, or custom sound `id`)
  - `notification_volume: u8` (0–100, default `80`)
  - `custom_sounds: Vec<CustomSound>` (`{ id, display_name, file_path, format }`)
- **Playback (`trophy_core::sound::play_sound_async`):**
  - Validates extension against `["mp3", "opus", "ogg", "oga", "wav", "flac"]`.
  - Streams audio via `ffmpeg -v error -hide_banner -i <path> -af volume=<0.0..1.0> -f wav pipe:1` piped directly into `pw-play -` in a background thread (with `Stdio::null()` stderr and full child `wait()` to avoid zombies).
  - Falls back to the built-in system `.oga` candidate list (or silent no-op if unavailable) when a custom file is missing or `ffmpeg` exits non-zero.
  - Used identically by both `trophy-daemon` on `SIGUSR1` clip save and `trophy-ui` on `▶ Preview`.

### 6. Global Settings Quick Search (`Ctrl+K`)
- Triggered by pressing `Ctrl+K` anywhere in `Route::Settings` (when not capturing a Hyprland keybind) or clicking the header `Search settings… [Ctrl][K]` pill.
- Static registry `SETTINGS_SEARCH_INDEX` lists every setting across all 5 categories (`id`, `title`, `description`, `keywords`, `category`).
- Centered modal (`640px` wide) over a dark translucent backdrop:
  - Auto-focused query input supporting `Ctrl+A`, backspace/delete, copy/cut/paste.
  - Case-insensitive substring/multi-token matching across `title`, `description`, `keywords`, and category label.
  - Empty query shows `JUMP TO CATEGORY` quick rows for all 5 categories.
  - `Up`/`Down` moves selection, `Enter` (or click) closes modal, switches to the target `SettingsCategory`, and highlights the matched control with an accent border/tint for ~2 seconds.

## Decisions Left to Builder
- Exact visual spacing tweaks inside the `Appearance & Sound` cards and `Color Picker` popover, provided they stay faithful to FigCraft frames `03A–03F`.
- Exact key-name normalization for `Ctrl+K` in GPUI (`ks.key.eq_ignore_ascii_case("k") && ks.modifiers.control && !ks.modifiers.alt && !ks.modifiers.platform`).
- Exact file-copy collision suffixing strategy in `TrophyPaths::sounds_dir()` (e.g., appending `-2`, `-3`, …).
