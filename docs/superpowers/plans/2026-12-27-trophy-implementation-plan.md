# Trophy Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build Trophy, a lightweight Linux-first Medal-like clip recorder, dual-track media player, and auto-pruning clip library in Rust + GPUI + `gpu-screen-recorder` + GStreamer for Arch/CachyOS + Hyprland.

**Architecture:** Three-crate Cargo workspace (`trophy-core`, `trophy-daemon`, `trophy-ui`) separating a ~5 MB RAM / 0 MB VRAM background daemon (system tray, `gpu-screen-recorder`, Hyprland IPC keybinds, serialized `ffmpeg` job queue, auto-pruner) from the GPUI desktop UI and embedded GStreamer dual-track player. Both processes share WAL-mode SQLite (`trophy-core::db`) and communicate over a typed newline-delimited JSON Unix socket (`$XDG_RUNTIME_DIR/trophy.sock`).

**Tech Stack:** Rust `1.100.1`, `gpui 0.3.0` + `gpui_platform 0.3.0` (Wayland), `gstreamer 0.25.4` + `gstreamer-app 0.25.2` + `gstreamer-video 0.25` (GStreamer 1.28), `rusqlite 0.44.0` (`bundled`), `ksni 0.4.0` (`tokio`), `notify 9.0.1`, `tokio 1`, `serde` / `serde_json`, `clap 4`, `rfd`, `thiserror 2`, `anyhow 1`, `tracing`, `gpu-screen-recorder 6.2.4`, `ffmpeg`/`ffprobe`, `wl-copy`, `notify-send`.

**Spec:** `docs/superpowers/specs/2026-12-27-trophy-design.md`

## Global Constraints

- Stored library clips use Matroska (`.mkv`) with **Opus** audio by default (`-ac opus` in `gpu-screen-recorder`, preserved losslessly via `-c:a copy` during compression and trimming).
- Share / Discord exports use MP4 (`.mp4`, H.264 video + single mixed stereo AAC audio track, `-movflags +faststart`, target `< 10 MB` using a `9.5 MB` budget).
- Closing the `trophy-ui` window exits the UI process cleanly (**0 MB VRAM**); `trophy-daemon` remains alive in the system tray so clipping works anytime.
- Never edit `~/.config/hypr/hyprland.lua`; register/unregister global keybinds live via Hyprland IPC (`.socket.sock`) and re-register on `configreloaded` (`.socket2.sock`).
- Never delete `is_saved = 1` clips via auto-pruning, and never replace a raw clip file until `ffprobe` verification passes (always replace raw once verified — one file per clip).
- All file-mutating clip operations (`Compress`, `RecompressClip`, `ApplyTrim`, `DeleteClip`) run inside `trophy-daemon`'s single sequential job queue — never directly from `trophy-ui`.
- Changing `clips_dir` affects newly recorded clips only; existing clips and thumbnails stay at their full paths in SQLite.
- Single **Video Encoder** picker auto-probes local GPU capability (e.g., hiding/disabling `NVENC AV1` on RTX 3060 GA104); `x264` maps to GSR `-encoder cpu -k h264` + `ffmpeg libx264`.
- GPUI player must call `window.drop_image(old_image)` on every replaced `Arc<RenderImage>`, clip switch, and view teardown.
- Exact FigCraft `Medal Design` VS Code Dark Modern theme: surfaces `#1F1F1F` (canvas), `#181818` (sidebar/inspector/recessed inputs), `#252526` (cards), `#2D2D2D` (secondary controls), `#121212` (video viewport), `#2B2B2B`/`#333333`/`#3C3C3C` (borders); text `#E5E5E5`, `#CCCCCC`, `#9D9D9D`, `#767676`; primary `#0078D4`/`#3794FF` (including **both** Track 1 Desktop and Track 2 Mic audio sliders); `★ Saved` strictly `#CCA700`/`#E5C07B`; live recording/delete `#F14C4C`; success/compressed delta `#3FB950`; fonts `Noto Sans` + `Adwaita Mono`.
- Explicit, readable, modular Rust — avoid over-generic traits, macro magic, or hidden control flow.
- Note on `rusqlite 0.44.0`: disable default features (`default-features = false, features = ["bundled"]`) so it compiles against native C SQLite instead of `bundled-wasm`. Note on `gpui_platform`: verify Wayland feature wiring with `gpui 0.3.0` in Task 10 before locking `Cargo.toml`.

## Review Focus

1. **Opening a clip while compression or auto-pruning is active:** Auto-pruner must skip the open clip (`SetOpenClip`), and compression must write `.compressing.mkv` and defer the atomic file swap until the clip closes (pinned in Tasks 2 & 7).
2. **Hyprland `configreloaded` wiping dynamic binds and modifier-only keybind input:** Keybind parser must reject modifier-only strings (e.g., `"Ctrl+Shift"`), and daemon must re-apply active binds upon receiving `configreloaded` on `.socket2.sock` (pinned in Tasks 4 & 8).
3. **RTX 3060 lacking hardware AV1 encode and `x264` GSR flag mismatch:** Capability probe must disable `NvencAv1` when unsupported; GSR command builder must emit `-encoder cpu -k h264` (never `-k x264`) for `Encoder::X264` (pinned in Tasks 2 & 6).
4. **Interrupted or corrupted compression leaving `.compressing.mkv` behind:** `verify_clip_replacement` must reject missing/truncated/track-mismatched/duration-drifted outputs, and daemon startup recovery must remove stray `*.compressing.mkv` files and reset stuck `'compressing'` rows without losing raw clips (pinned in Tasks 3 & 7).
5. **Discord `< 10 MB` export on very long clips and single-track playback/export:** Bitrate calculator must fail with an explicit "trim shorter" error when target video bitrate drops below floor; single-track clips must export and play cleanly with Track 2 disabled (pinned in Tasks 3 & 9).

---

## File Structure

```text
Trophy/
├── Cargo.toml                                  # Workspace root + shared dependency versions
├── crates/
│   ├── trophy-core/
│   │   ├── Cargo.toml
│   │   └── src/
│   │       ├── lib.rs                          # Re-exports public modules
│   │       ├── models.rs                       # Clip, AppSettings, Encoder, CompressionPreset, GameSummary
│   │       ├── paths.rs                        # XDG runtime/data/config paths, tilde expansion
│   │       ├── db.rs                           # WAL SQLite store + numbered migrations + CRUD
│   │       ├── pruner.rs                       # Pure prune candidate selection + executor
│   │       ├── encoder_probe.rs                # GPU/FFmpeg/GSR encoder capability probing
│   │       ├── media.rs                        # ffprobe, thumbnail, Opus-copy compress/verify, trim, Discord export, wl-copy
│   │       ├── hyprland.rs                     # Keybind parser + .socket.sock/.socket2.sock client
│   │       ├── pipewire.rs                     # Audio sink/source listing via pactl
│   │       └── ipc.rs                          # DaemonRequest, DaemonResponse, DaemonEvent, DaemonStatus + JSON-line helpers
│   ├── trophy-daemon/
│   │   ├── Cargo.toml
│   │   ├── src/
│   │   │   ├── main.rs                         # clap CLI: daemon | clip | toggle | status | open
│   │   │   ├── preflight.rs                    # Binary + GStreamer element availability checks
│   │   │   ├── recorder.rs                     # gpu-screen-recorder child supervisor (-ac opus, SIGUSR1)
│   │   │   ├── ingest.rs                       # Active window tag, .incoming watcher, ffprobe/thumb/DB, notify+chime
│   │   │   ├── jobs.rs                         # Serialized mutating job queue, deferred swap, cancellation, crash recovery
│   │   │   ├── keybinds.rs                     # Live Hyprland bind/unbind + configreloaded listener
│   │   │   ├── tray.rs                         # ksni StatusNotifierItem tray menu
│   │   │   └── server.rs                       # Unix socket server + event broadcast hub
│   │   └── tests/
│   │       └── e2e_pipeline.rs                 # Real ffmpeg synthetic 2-track Opus MKV pipeline test
│   └── trophy-ui/
│       ├── Cargo.toml
│       └── src/
│           ├── main.rs                         # GPUI entrypoint + daemon auto-launch + clean window exit
│           ├── theme.rs                        # Exact VS Code Dark Modern hex tokens & font constants
│           ├── daemon_client.rs                # Async Unix-socket request + event subscription client
│           ├── player.rs                       # GStreamer dual-track Opus/video player (appsink BGRA + audiomixer)
│           ├── app.rs                          # Root TrophyApp state, view router, DB + daemon event sync
│           └── views/
│               ├── mod.rs
│               ├── sidebar.rs                  # Persistent 260px sidebar (replay card, nav, games, storage bar)
│               ├── library.rs                  # 01 — Clip Library (toolbar, 3-col grid, cards, progress)
│               ├── player_view.rs              # 02 — Clip Player & Editor (RenderImage, trim bar, dual sliders, inspector)
│               └── settings_view.rs            # 03 — Settings (2×2 cards, live keybind capture, rfd dir picker)
```

---

### Task 1: Workspace Scaffold, Domain Models & SQLite Store

**Files:**
- Create: `Cargo.toml`
- Create: `crates/trophy-core/Cargo.toml`
- Create: `crates/trophy-core/src/lib.rs`
- Create: `crates/trophy-core/src/models.rs`
- Create: `crates/trophy-core/src/paths.rs`
- Create: `crates/trophy-core/src/db.rs`

**Interfaces:**
- Produces:
  - `models::Encoder` (`NvencH264`, `NvencHevc`, `NvencAv1`, `X264`) with `as_str() -> &'static str` and `from_str_name(&str) -> Option<Self>`
  - `models::CompressionPreset` (`Fast`, `Balanced`, `Compact`)
  - `models::CompressionStatus` (`None`, `Queued`, `Compressing`, `Done`, `Failed`)
  - `models::Resolution` (`MonitorDefault`, `Res1080p`, `Res720p`) with `gsr_size_arg(&self) -> Option<&'static str>`
  - `models::AppSettings` with `Default` matching spec verbatim (`replay_length_secs: 30`, `fps: 60`, `resolution: MonitorDefault`, `encoder: NvencHevc`, `start_replay_on_launch: false`, `auto_compress: true`, `compression_preset: Balanced`, `separate_audio_tracks: true`, `audio_codec: "opus"`, `desktop_audio_device: "default"`, `mic_audio_device: "default"`, `save_clip_keybind: "Alt+F10"`, `toggle_replay_keybind: "Ctrl+Shift+F9"`, `notify_on_save: true`, `chime_on_save: true`, `clips_dir: "~/Videos/Trophy"`, `auto_prune_enabled: true`, `max_unsaved_gb: 10`, `max_unsaved_days: 14`)
  - `models::Clip`, `models::NewClip`, `models::GameSummary`
  - `paths::TrophyPaths` with `default_paths() -> TrophyPaths`, `socket_path()`, `lock_path()`, `db_path()`, `expand_tilde(&str) -> PathBuf`
  - `db::Database` with `open(path: &Path) -> Result<Self>`, `open_in_memory() -> Result<Self>`, `load_settings(&self) -> Result<AppSettings>`, `save_settings(&self, &AppSettings) -> Result<()>`, `insert_clip(&self, &NewClip) -> Result<i64>`, `get_clip(&self, id: i64) -> Result<Option<Clip>>`, `list_clips(&self) -> Result<Vec<Clip>>`, `list_games(&self) -> Result<Vec<GameSummary>>`, `update_metadata(&self, id: i64, title: &str, game_name: &str, description: &str) -> Result<()>`, `set_saved(&self, id: i64, saved: bool) -> Result<()>`, `set_compression_state(&self, id: i64, status: CompressionStatus, error: Option<&str>) -> Result<()>`, `update_after_file_mutation(&self, id: i64, duration_secs: f64, width: u32, height: u32, fps: f64, codec: &str, audio_tracks: u32, size_bytes: u64, original_size_bytes: Option<u64>, trim_start: Option<f64>, trim_end: Option<f64>) -> Result<()>`, `reset_stuck_compressing(&self) -> Result<Vec<i64>>`, `delete_clip(&self, id: i64) -> Result<Option<Clip>>`

- [ ] **Step 1: Initialize git repo and workspace `Cargo.toml` + `trophy-core/Cargo.toml`**
  Run `git init` in `/home/ardi/Documents/Projects/Trophy`. Create workspace `Cargo.toml` declaring `members = ["crates/trophy-core"]` for now (Tasks 6 and 9 add `trophy-daemon` and `trophy-ui`), with `rusqlite = { version = "0.44.0", default-features = false, features = ["bundled"] }`, `serde = { version = "1", features = ["derive"] }`, `serde_json = "1"`, `thiserror = "2"`, `anyhow = "1"`, `tempfile = "3"` (dev).

- [ ] **Step 2: Write failing tests in `crates/trophy-core/src/db.rs` and `paths.rs`**
  - `default_settings_match_spec`: assert `replay_length_secs == 30`, `fps == 60`, `audio_codec == "opus"`, `auto_compress == true`, `start_replay_on_launch == false`, `save_clip_keybind == "Alt+F10"`, `toggle_replay_keybind == "Ctrl+Shift+F9"`, `max_unsaved_gb == 10`, `max_unsaved_days == 14`.
  - `settings_round_trip`: save modified `AppSettings`, reload, assert exact equality.
  - `clip_crud_and_metadata_and_games`: insert 3 clips (2 `"CS2"`, 1 `"Elden Ring"`), update metadata & `set_saved(id, true)`, assert `list_games()` returns counts `[("CS2", 2), ("Elden Ring", 1)]` and `is_saved` persists.
  - `reset_stuck_compressing_resets_only_compressing`: insert one `Compressing`, one `Queued`, one `Done`; assert `reset_stuck_compressing()` returns only the `Compressing` id and sets it to `Failed` with non-empty error.
  - `db_enables_wal_and_indexes`: open a temp-file DB and query `PRAGMA journal_mode` == `"wal"`.
  - `expand_tilde_expands_home`: assert `expand_tilde("~/Videos/Trophy")` starts with `$HOME` and ends with `Videos/Trophy`.

- [ ] **Step 3: Run tests to verify failure**
  Run: `cargo test -p trophy-core`
  Expected: FAIL (modules not implemented yet).

- [ ] **Step 4: Implement `models.rs`, `paths.rs`, `db.rs`, `lib.rs`**
  Implement exact SQL schema and indexes from spec Section 6 inside migration `v1` using `PRAGMA user_version`.

- [ ] **Step 5: Run tests to verify pass**
  Run: `cargo test -p trophy-core`
  Expected: PASS.

- [ ] **Step 6: Commit**
  ```bash
  git add Cargo.toml crates/trophy-core
  git commit -m "feat(core): scaffold workspace, models, paths, and SQLite store"
  ```

---

### Task 2: Auto-Pruner & GPU Encoder Capability Probe

**Files:**
- Create: `crates/trophy-core/src/pruner.rs`
- Create: `crates/trophy-core/src/encoder_probe.rs`
- Modify: `crates/trophy-core/src/lib.rs`

**Interfaces:**
- Consumes: `models::{Clip, CompressionStatus, AppSettings, Encoder}`, `db::Database`
- Produces:
  - `pruner::compute_prune_candidates(clips: &[Clip], settings: &AppSettings, now_epoch_secs: i64, protected_clip_ids: &HashSet<i64>) -> Vec<i64>` (returns clip IDs ordered oldest-first to delete)
  - `pruner::run_prune(db: &Database, settings: &AppSettings, now_epoch_secs: i64, protected_clip_ids: &HashSet<i64>) -> Result<Vec<i64>>` (removes video file, thumbnail file if present, and DB row for each candidate)
  - `encoder_probe::EncoderAvailability` (`pub encoder: Encoder`, `pub available: bool`, `pub reason: Option<String>`)
  - `encoder_probe::parse_gsr_info_encoders(gsr_info_output: &str, ffmpeg_encoders_output: &str) -> Vec<EncoderAvailability>` (pure parser for deterministic tests)
  - `encoder_probe::probe_available_encoders() -> Vec<EncoderAvailability>` (runs `gpu-screen-recorder --info` and `ffmpeg -hide_banner -encoders` with safe fallback if GSR isn't installed yet)

- [ ] **Step 1: Write failing tests**
  - `pruner_skips_saved_compressing_and_open_clips`: mix of `is_saved = true`, `CompressionStatus::Compressing`, an ID in `protected_clip_ids`, and old/large unsaved clips; assert none of the three protected categories are returned.
  - `pruner_enforces_max_unsaved_days`: clips aged 20d, 15d, 5d with `max_unsaved_days = 14`; assert `[20d_id, 15d_id]`.
  - `pruner_enforces_max_unsaved_gb_oldest_first`: 3 unsaved clips of 4 GiB each with `max_unsaved_gb = 10`; assert only the oldest 1 is pruned (remaining = 8 GiB <= 10 GiB) and saved clips are **not** counted toward `max_unsaved_gb`.
  - `pruner_noop_when_disabled`: `auto_prune_enabled = false` returns empty vec.
  - `encoder_probe_disables_av1_on_ga104`: feed mocked `gpu-screen-recorder --info` containing `h264`/`hevc` (no `av1`) and `ffmpeg` listing `h264_nvenc`/`hevc_nvenc`/`av1_nvenc`/`libx264`; assert `NvencH264`, `NvencHevc`, `X264` are `available == true` and `NvencAv1` is `available == false` with non-empty `reason`.
  - `encoder_probe_handles_missing_gsr_output`: empty GSR output marks NVENC options unavailable or reports reason while keeping `X264` available if `libx264` is listed.

- [ ] **Step 2: Run tests to verify failure**
  Run: `cargo test -p trophy-core`
  Expected: FAIL.

- [ ] **Step 3: Implement `pruner.rs` and `encoder_probe.rs`**
  In `run_prune`, ignore `NotFound` when removing files on disk so stale DB rows still clean up cleanly; log/surface other IO errors explicitly.

- [ ] **Step 4: Run tests to verify pass**
  Run: `cargo test -p trophy-core`
  Expected: PASS.

- [ ] **Step 5: Commit**
  ```bash
  git add crates/trophy-core/src
  git commit -m "feat(core): add auto-pruner and GPU encoder capability probe"
  ```

---

### Task 3: FFmpeg / FFprobe Media Pipeline & Wayland Clipboard

**Files:**
- Create: `crates/trophy-core/src/media.rs`
- Modify: `crates/trophy-core/src/lib.rs`

**Interfaces:**
- Consumes: `models::{Encoder, CompressionPreset}`
- Produces:
  - `media::ClipProbe` (`duration_secs: f64`, `width: u32`, `height: u32`, `fps: f64`, `codec: String`, `audio_track_count: u32`, `size_bytes: u64`)
  - `media::DiscordExportParams` (`start_secs: f64`, `end_secs: f64`, `track1_volume: f32`, `track1_muted: bool`, `track2_volume: f32`, `track2_muted: bool`, `audio_track_count: u32`)
  - `media::probe_clip(path: &Path) -> Result<ClipProbe>`
  - `media::generate_thumbnail(video_path: &Path, thumb_path: &Path, duration_secs: f64) -> Result<()>` (`640×360` JPEG, seeks to ~10% clamped inside duration)
  - `media::compute_discord_video_bitrate_kbps(duration_secs: f64, audio_bitrate_kbps: u32) -> Result<u32>` (targets `9.5 MB = 9_500_000` bytes; returns `Err` if computed video bitrate `< 250 kbps` with message suggesting a shorter trim)
  - `media::build_discord_audio_filter(params: &DiscordExportParams) -> Option<String>` (pure helper handling 0 active tracks, 1 track, or 2-track `volume` + `amix=inputs=2:normalize=0`)
  - `media::compress_clip(input: &Path, tmp_output: &Path, encoder: Encoder, preset: CompressionPreset, duration_secs: f64, cancel_flag: &AtomicBool, on_progress: impl FnMut(u8)) -> Result<()>` (`-map 0:v:0 -map 0:a? -c:a copy`, parses `-progress pipe:1`, checks `cancel_flag` and kills child cleanly)
  - `media::verify_clip_replacement(original: &ClipProbe, candidate_path: &Path) -> Result<ClipProbe>` (checks exists, non-empty, has video, `audio_track_count == original.audio_track_count`, `|dur - orig| <= 1.0`)
  - `media::trim_clip(input: &Path, tmp_output: &Path, start_secs: f64, end_secs: f64, encoder: Encoder, preset: CompressionPreset) -> Result<()>` (preserves all audio tracks via `-map 0:v:0 -map 0:a? -c:a copy`)
  - `media::export_discord(input: &Path, output: &Path, params: &DiscordExportParams) -> Result<u64>` (outputs H.264 `.mp4` + stereo AAC + `-movflags +faststart`)
  - `media::copy_file_uri_to_clipboard(path: &Path) -> Result<()>` (invokes `wl-copy --type text/uri-list` with `file://<encoded_abs_path>\n`)

- [ ] **Step 1: Write failing tests in `crates/trophy-core/src/media.rs`**
  Generate synthetic 2-track **Opus** `.mkv` and 1-track **Opus** `.mkv` fixtures in a `tempfile::TempDir` using `ffmpeg -f lavfi` (`testsrc=size=320x180:rate=30:duration=2`, `sine` tracks encoded with `-c:a libopus`).
  - `probe_detects_two_opus_tracks`: assert `audio_track_count == 2`, `duration_secs` within `1.8..=2.2`, `width == 320`, `height == 180`.
  - `compress_preserves_both_opus_tracks_and_verifies`: compress with `Encoder::X264`, `CompressionPreset::Balanced`, assert `verify_clip_replacement` passes with `audio_track_count == 2` and progress callback receives at least one value including `100`.
  - `verify_rejects_corrupted_or_duration_mismatched_output`: pass truncated garbage bytes and a 0.5s clip against a 2.0s `ClipProbe`; assert both return `Err`.
  - `trim_preserves_two_opus_tracks`: trim `0.4..1.6` on the 2-track fixture; assert output duration within `1.0..=1.4` and `audio_track_count == 2`.
  - `discord_bitrate_rejects_excessively_long_clip`: assert `compute_discord_video_bitrate_kbps(600.0, 96)` returns `Err` (video bitrate falls below 250 kbps floor), while `compute_discord_video_bitrate_kbps(20.0, 96)` returns `Ok(bps)` with `bps > 3000`.
  - `discord_export_handles_two_tracks_and_single_track`: export both 2-track and 1-track fixtures to `.mp4`; assert output size `< 10_000_000` bytes and `probe_clip` reports `audio_track_count == 1`.
  - `discord_audio_filter_handles_mutes_and_single_track`: unit-test `build_discord_audio_filter` for both-on, track1-muted, track2-muted, both-muted (`None`), and 1-track input.
  - `generate_thumbnail_creates_nonempty_jpeg`: assert JPEG exists and starts with `0xFF, 0xD8`.

- [ ] **Step 2: Run tests to verify failure**
  Run: `cargo test -p trophy-core media`
  Expected: FAIL.

- [ ] **Step 3: Implement `media.rs`**
  Keep explicit CQ/CRF preset mapping tables in `media.rs` for `NvencH264`, `NvencHevc`, `NvencAv1`, and `X264`. Note that Opus inside MKV uses `-c:a copy` so audio is never re-encoded during compression or trimming. Ensure `cancel_flag` kills the spawned `ffmpeg` child and deletes `tmp_output`.

- [ ] **Step 4: Run tests to verify pass**
  Run: `cargo test -p trophy-core media`
  Expected: PASS.

- [ ] **Step 5: Commit**
  ```bash
  git add crates/trophy-core/src/media.rs crates/trophy-core/src/lib.rs
  git commit -m "feat(core): add Opus-preserving ffmpeg pipeline, verification, and clipboard helper"
  ```

---

### Task 4: Hyprland IPC Client, Keybind Parser & PipeWire Discovery

**Files:**
- Create: `crates/trophy-core/src/hyprland.rs`
- Create: `crates/trophy-core/src/pipewire.rs`
- Modify: `crates/trophy-core/src/lib.rs`

**Interfaces:**
- Produces:
  - `hyprland::Keybind` (`pub mods: Vec<String>`, `pub key: String`) with `parse_keybind(input: &str) -> Result<Keybind>` (rejects empty strings and modifier-only combos like `"Ctrl+Shift"`), `to_hyprland_mods_key(&self) -> String` (e.g. `"ALT, F10"`, `"CTRL SHIFT, F9"`), `format_display(&self) -> String`
  - `hyprland::ActiveWindow` (`pub class: String`, `pub title: String`, `pub display_game_name: String`)
  - `hyprland::HyprlandClient` with `from_env() -> Result<Self, HyprlandError>`, `with_sockets(cmd_sock: PathBuf, event_sock: PathBuf) -> Self`, `active_window(&self) -> Result<ActiveWindow, HyprlandError>`, `register_exec_bind(&self, kb: &Keybind, command: &str) -> Result<(), HyprlandError>`, `unregister_bind(&self, kb: &Keybind) -> Result<(), HyprlandError>`
  - `pipewire::AudioDevice` (`pub id: String`, `pub label: String`)
  - `pipewire::parse_pactl_devices(output: &str, is_source: bool) -> Vec<AudioDevice>`
  - `pipewire::list_desktop_sinks() -> Result<Vec<AudioDevice>>` (returns `<sink_name>.monitor` ids)
  - `pipewire::list_mic_sources() -> Result<Vec<AudioDevice>>` (excludes `.monitor` sources)

- [ ] **Step 1: Write failing tests**
  - `parse_keybind_valid_and_canonical`: `"Alt+F10"` → `"ALT, F10"`; `"Ctrl+Shift+F9"` → `"CTRL SHIFT, F9"`; `"F12"` → `", F12"`.
  - `parse_keybind_rejects_modifier_only_and_empty`: `""`, `"Ctrl"`, `"Ctrl+Shift"`, `"Alt+"` all return `Err`.
  - `hyprland_client_active_window_and_binds_via_mock_socket`: spin up a local `UnixListener` serving mock `j/activewindow` JSON (`{"class":"cs2","title":"Counter-Strike 2"}`) and asserting received `keyword bind = ALT, F10, exec, ...` and `keyword unbind ALT, F10` commands.
  - `parse_pactl_sinks_and_sources`: feed realistic `pactl list sinks` / `sources` output and verify desktop sinks get `.monitor` suffix and mic sources exclude `.monitor`.

- [ ] **Step 2: Run tests to verify failure**
  Run: `cargo test -p trophy-core hyprland pipewire`
  Expected: FAIL.

- [ ] **Step 3: Implement `hyprland.rs` and `pipewire.rs`**
  In `hyprland.rs`, map common X11/Steam classes cleanly (strip `steam_app_` fallback to window title when helpful) and gracefully return `HyprlandError::Unavailable` when `$HYPRLAND_INSTANCE_SIGNATURE` is unset.

- [ ] **Step 4: Run tests to verify pass**
  Run: `cargo test -p trophy-core hyprland pipewire`
  Expected: PASS.

- [ ] **Step 5: Commit**
  ```bash
  git add crates/trophy-core/src/hyprland.rs crates/trophy-core/src/pipewire.rs crates/trophy-core/src/lib.rs
  git commit -m "feat(core): add Hyprland IPC client, keybind parser, and PipeWire discovery"
  ```

---

### Task 5: Typed Unix-Socket IPC Protocol

**Files:**
- Create: `crates/trophy-core/src/ipc.rs`
- Modify: `crates/trophy-core/src/lib.rs`

**Interfaces:**
- Consumes: `models::Encoder`
- Produces:
  - `ipc::DaemonStatus` (`pub replay_active: bool`, `pub replay_length_secs: u32`, `pub encoder: Encoder`, `pub separate_audio_tracks: bool`, `pub audio_codec: String`, `pub save_clip_keybind: String`, `pub toggle_replay_keybind: String`, `pub last_error: Option<String>`, `pub missing_deps: Vec<String>`, `pub compressing_count: usize`)
  - `ipc::DaemonRequest` (all variants from spec Section 5.1: `GetStatus`, `StartReplay`, `StopReplay`, `ToggleReplay`, `SaveClip`, `ReloadSettings`, `SetOpenClip { clip_id: Option<i64> }`, `ApplyTrim { clip_id: i64, start_secs: f64, end_secs: f64 }`, `RecompressClip { clip_id: i64 }`, `DeleteClip { clip_id: i64 }`, `RunPrune`, `OpenUi`, `SubscribeEvents`, `Shutdown`)
  - `ipc::DaemonResponse` (`Ok`, `Status(DaemonStatus)`, `Error(String)`)
  - `ipc::DaemonEvent` (`StatusChanged(DaemonStatus)`, `ClipCreated { clip_id: i64 }`, `ClipUpdated { clip_id: i64 }`, `ClipDeleted { clip_id: i64 }`, `CompressionProgress { clip_id: i64, percent: u8 }`, `CompressionFinished { clip_id: i64 }`, `CompressionFailed { clip_id: i64, error: String }`, `ClipPruned { clip_id: i64 }`, `KeybindError { message: String }`, `PreflightError { missing: Vec<String> }`)
  - `ipc::encode_line<T: Serialize>(&T) -> Result<String>` and `ipc::decode_line<T: DeserializeOwned>(&str) -> Result<T>`

- [ ] **Step 1: Write failing round-trip tests in `crates/trophy-core/src/ipc.rs`**
  Round-trip every `DaemonRequest`, `DaemonResponse`, and `DaemonEvent` variant via `encode_line`/`decode_line`, asserting single-line output (no embedded `\n`) and exact equality.

- [ ] **Step 2: Run tests to verify failure**
  Run: `cargo test -p trophy-core ipc`
  Expected: FAIL.

- [ ] **Step 3: Implement `ipc.rs`**

- [ ] **Step 4: Run tests to verify pass**
  Run: `cargo test -p trophy-core ipc`
  Expected: PASS.

- [ ] **Step 5: Commit**
  ```bash
  git add crates/trophy-core/src/ipc.rs crates/trophy-core/src/lib.rs
  git commit -m "feat(core): add typed Unix-socket JSON-line IPC protocol"
  ```

---

### Task 6: `gpu-screen-recorder` Supervisor & Runtime Preflight

**Files:**
- Modify: `Cargo.toml` (add `crates/trophy-daemon`)
- Create: `crates/trophy-daemon/Cargo.toml`
- Create: `crates/trophy-daemon/src/preflight.rs`
- Create: `crates/trophy-daemon/src/recorder.rs`
- Create: `crates/trophy-daemon/src/lib.rs`

**Interfaces:**
- Consumes: `trophy_core::models::{AppSettings, Encoder, Resolution}`
- Produces:
  - `preflight::PreflightReport` (`pub missing_binaries: Vec<String>`, `pub missing_gst_elements: Vec<String>`, `pub install_hint: Option<String>`) with `is_ok(&self) -> bool` and `missing_items(&self) -> Vec<String>`
  - `preflight::run_preflight() -> PreflightReport` (checks `gpu-screen-recorder`, `ffmpeg`, `ffprobe`, `wl-copy`, and GStreamer elements `matroskademux`, `opusdec`, `pipewiresink` via `gst-inspect-1.0`)
  - `recorder::build_gsr_args(settings: &AppSettings, incoming_dir: &Path, desktop_source: &str, mic_source: &str) -> Vec<String>`
  - `recorder::GsrSupervisor` with `new() -> Self`, `is_running(&mut self) -> bool`, `start(&mut self, settings: &AppSettings, incoming_dir: &Path) -> Result<()>`, `stop(&mut self) -> Result<()>`, `save_replay(&mut self) -> Result<()>` (sends `SIGUSR1` directly to supervised child PID — never `killall`), `last_error(&self) -> Option<&str>`

- [ ] **Step 1: Write failing tests in `recorder.rs` and `preflight.rs`**
  - `gsr_args_default_opus_dual_track_hevc`: assert args contain `"-c"`, `"mkv"`, `"-ac"`, `"opus"`, `"-k"`, `"hevc"`, `"-r"`, `"30"`, `"-f"`, `"60"`, two `"-a"` entries, and NO `"-s"` when `Resolution::MonitorDefault`.
  - `gsr_args_x264_uses_cpu_encoder_and_h264`: assert `Encoder::X264` emits `"-encoder"`, `"cpu"`, `"-k"`, `"h264"` (never `"x264"`).
  - `gsr_args_includes_size_for_720p_and_1080p`: assert `Resolution::Res720p` emits `"-s"`, `"1280x720"`.
  - `gsr_args_single_track_when_separation_disabled`: assert only 1 `"-a"` flag when `separate_audio_tracks == false`.
  - `preflight_install_hint_mentions_missing_packages`: when `gpu-screen-recorder` or `matroskademux`/`opusdec` are missing, assert `install_hint` names `gpu-screen-recorder` / `gst-plugins-base` / `gst-plugins-good`.

- [ ] **Step 2: Run tests to verify failure**
  Run: `cargo test -p trophy-daemon --lib`
  Expected: FAIL.

- [ ] **Step 3: Implement `preflight.rs` and `recorder.rs`**
  Use `libc::kill(pid, libc::SIGUSR1)` (or `nix::sys::signal`) strictly targeting `child.id()`. Resolve `"default"` audio devices via `pactl get-default-sink` (+ `.monitor`) and `pactl get-default-source`.

- [ ] **Step 4: Run tests to verify pass**
  Run: `cargo test -p trophy-daemon --lib`
  Expected: PASS.

- [ ] **Step 5: Commit**
  ```bash
  git add Cargo.toml crates/trophy-daemon
  git commit -m "feat(daemon): add GSR supervisor with Opus audio and runtime preflight"
  ```

---

### Task 7: Clip Ingestion, Serialized Mutating Job Queue & Crash Recovery

**Files:**
- Create: `crates/trophy-daemon/src/ingest.rs`
- Create: `crates/trophy-daemon/src/jobs.rs`
- Modify: `crates/trophy-daemon/src/lib.rs`

**Interfaces:**
- Consumes: `trophy_core::{db::Database, media, pruner, ipc::DaemonEvent, models::{AppSettings, CompressionStatus, NewClip}}`
- Produces:
  - `ingest::wait_for_new_complete_mkv(incoming_dir: &Path, known_files: &HashSet<PathBuf>, timeout: Duration) -> Result<PathBuf>` (waits until file size is non-zero and unchanged across two polls)
  - `ingest::ingest_clip_file(db: &Database, settings: &AppSettings, source_mkv: &Path, game_name: &str, window_title: Option<&str>) -> Result<i64>` (moves into `<clips_dir>/<timestamp>_<slug>.mkv`, probes, creates thumbnail in `<clips_dir>/.thumbnails/<id>.jpg`, inserts row)
  - `ingest::notify_clip_saved(game_name: &str, duration_secs: f64, notify: bool, chime: bool)` (calls `notify-send` and plays optional chime via `pw-play` / graceful no-op if unavailable)
  - `jobs::JobCommand` (`Compress { clip_id: i64 }`, `ApplyTrim { clip_id: i64, start_secs: f64, end_secs: f64 }`, `DeleteClip { clip_id: i64 }`, `SetOpenClip { clip_id: Option<i64> }`, `RunPrune`, `Shutdown`)
  - `jobs::JobHandle` with `send(&self, JobCommand)`
  - `jobs::recover_interrupted_jobs(db: &Database, clips_dir: &Path) -> Result<Vec<i64>>` (deletes leftover `*.compressing.mkv` and calls `db.reset_stuck_compressing()`)
  - `jobs::spawn_job_worker(db: Arc<Mutex<Database>>, events: broadcast::Sender<DaemonEvent>) -> JobHandle`

- [ ] **Step 1: Write failing tests in `jobs.rs` and `ingest.rs`**
  - `recover_cleans_stray_temp_files_and_resets_db`: create `<clips_dir>/a.mkv` + `<clips_dir>/a.mkv.compressing.mkv` + DB row marked `Compressing`; assert temp file is deleted, raw `a.mkv` untouched, row reset to `Failed`.
  - `compression_defers_swap_while_clip_is_open`: enqueue `Compress` for an open clip (`SetOpenClip { clip_id: Some(id) }`), wait until `.compressing.mkv` finishes; assert original file is NOT yet replaced while open, then send `SetOpenClip { clip_id: None }` and assert atomic swap completes and `CompressionFinished` + `ClipUpdated` events fire.
  - `delete_cancels_queued_compression`: enqueue `Compress` and immediately `DeleteClip` for the same clip; assert clip row and file are deleted with no panic or stray temp file.
  - `ingest_moves_probes_thumbnails_and_inserts`: copy a synthetic 2-track Opus MKV into `.incoming`, run `ingest_clip_file`, assert DB row exists with `audio_track_count == 2`, JPEG thumbnail exists, and `.incoming` is empty.

- [ ] **Step 2: Run tests to verify failure**
  Run: `cargo test -p trophy-daemon --lib ingest jobs`
  Expected: FAIL.

- [ ] **Step 3: Implement `ingest.rs` and `jobs.rs`**
  Single sequential worker thread owns the `VecDeque<JobCommand>` and `open_clip_id: Option<i64>` + `pending_swap: Option<(i64, PathBuf, PathBuf, ClipProbe, u64)>` + `cancel_flag: Arc<AtomicBool>`. Cancel queued/in-flight compression cleanly before executing `ApplyTrim` or `DeleteClip` for the same `clip_id`.

- [ ] **Step 4: Run tests to verify pass**
  Run: `cargo test -p trophy-daemon --lib ingest jobs`
  Expected: PASS.

- [ ] **Step 5: Commit**
  ```bash
  git add crates/trophy-daemon/src
  git commit -m "feat(daemon): add clip ingestion, serialized job queue, and crash recovery"
  ```

---

### Task 8: Daemon Socket Server, Hyprland Keybind Lifecycle, System Tray & CLI

**Files:**
- Create: `crates/trophy-daemon/src/keybinds.rs`
- Create: `crates/trophy-daemon/src/tray.rs`
- Create: `crates/trophy-daemon/src/server.rs`
- Create: `crates/trophy-daemon/src/main.rs`
- Modify: `crates/trophy-daemon/src/lib.rs`

**Interfaces:**
- Consumes: `trophy_core::{db, hyprland, ipc, paths}`, `preflight`, `recorder`, `ingest`, `jobs`
- Produces:
  - `keybinds::KeybindManager` with `new(client: Option<HyprlandClient>, trophy_exe: PathBuf) -> Self`, `sync(&mut self, settings: &AppSettings) -> Result<(), String>`, `reapply_all(&self) -> Result<(), String>`, `unbind_all(&mut self)`
  - `keybinds::spawn_reload_listener(event_sock: PathBuf, on_reload: impl Fn() + Send + 'static)` (listens on `.socket2.sock` for lines starting with `configreloaded>>`)
  - `tray::spawn_tray(status_rx, action_tx) -> Result<ksni::Handle<TrophyTray>>` (primary activate = `OpenUi`; menu = `Open Trophy`, `Start/Stop Replay`, `Save Last <N>s`, `Quit Trophy`)
  - `server::run_daemon(paths: TrophyPaths) -> Result<()>` (locks `trophy.lock`, binds `trophy.sock`, runs preflight, recovers interrupted jobs, registers Hyprland keybinds, optionally starts replay if `start_replay_on_launch == true`, handles concurrent clients & `SubscribeEvents` streams, unbinds keybinds & removes socket on `Shutdown`)
  - Binary `trophy` (`crates/trophy-daemon/src/main.rs`) with `clap` subcommands: `daemon`, `clip`, `toggle`, `status`, `open`

- [ ] **Step 1: Write failing tests in `keybinds.rs` and `server.rs`**
  - `keybind_manager_unbinds_old_and_reapplies_on_reload`: run mock `.socket.sock` capturing commands; sync `Alt+F10` → change to `Ctrl+Shift+F9` → call `reapply_all()` → `unbind_all()`; assert exact sequence of `keyword bind` / `keyword unbind` lines.
  - `reload_listener_triggers_on_configreloaded`: send `workspace>>2\nconfigreloaded>>\n` over mock `.socket2.sock`; assert callback fires exactly once.
  - `daemon_socket_status_and_shutdown`: start server on temp socket path, send `GetStatus`, assert `Status` response with `audio_codec == "opus"`, send `Shutdown`, assert clean exit and socket removal.

- [ ] **Step 2: Run tests to verify failure**
  Run: `cargo test -p trophy-daemon --lib keybinds server`
  Expected: FAIL.

- [ ] **Step 3: Implement `keybinds.rs`, `tray.rs`, `server.rs`, `main.rs`**
  When `SaveClip` executes, query `hyprland.active_window()` **before** calling `recorder.save_replay()` so game tagging captures the active game window immediately. On `OpenUi`, spawn `trophy-ui` detached (looking next to current exe first, then `$PATH`).

- [ ] **Step 4: Run tests to verify pass**
  Run: `cargo test -p trophy-daemon --lib`
  Expected: PASS.

- [ ] **Step 5: Commit**
  ```bash
  git add crates/trophy-daemon/src
  git commit -m "feat(daemon): add socket server, Hyprland keybind manager, tray, and CLI"
  ```

---

### Task 9: Embedded GStreamer Dual-Track Player

**Files:**
- Modify: `Cargo.toml` (add `crates/trophy-ui`)
- Create: `crates/trophy-ui/Cargo.toml`
- Create: `crates/trophy-ui/src/player.rs`
- Create: `crates/trophy-ui/src/lib.rs`

**Interfaces:**
- Produces:
  - `player::VideoFrame` (`pub width: u32`, `pub height: u32`, `pub bgra: Vec<u8>`)
  - `player::PlayerState` (`pub playing: bool`, `pub position_secs: f64`, `pub duration_secs: f64`, `pub audio_track_count: u32`, `pub trim_start: Option<f64>`, `pub trim_end: Option<f64>`, `pub loop_playback: bool`, `pub track1_volume: f32`, `pub track1_muted: bool`, `pub track2_volume: f32`, `pub track2_muted: bool`, `pub error: Option<String>`)
  - `player::GStreamerPlayer` with `open(path: &Path, audio_track_count: u32) -> Result<Self>`, `play(&self)`, `pause(&self)`, `toggle_play(&self)`, `seek(&self, secs: f64)`, `step(&self, delta_secs: f64)`, `set_track_volume(&self, track_index: usize, volume: f32)`, `set_track_muted(&self, track_index: usize, muted: bool)`, `set_trim_loop(&mut self, start: Option<f64>, end: Option<f64>, enabled: bool)`, `take_latest_frame(&self) -> Option<VideoFrame>`, `position_secs(&self) -> f64`, `snapshot(&self) -> PlayerState`, and `Drop` (cleanly sets pipeline to `gst::State::Null`)

- [ ] **Step 1: Write failing tests in `player.rs`**
  - `clamp_track_volume_and_mute_state`: test volume clamping `0.0..=1.5`, independent mute flags for Track 1 and Track 2, and disabling Track 2 gracefully when `audio_track_count == 1`.
  - `effective_loop_bounds`: verify trim loop wraps at `trim_end` back to `trim_start`, or full `0.0..duration` when trim is unset.
  - `player_smoke_test_if_plugins_present`: if `matroskademux` and `opusdec` are installed on the machine, open a synthetic 2-track Opus MKV, assert no error and clean `Drop`; otherwise print explicit skip notice.

- [ ] **Step 2: Run tests to verify failure**
  Run: `cargo test -p trophy-ui --lib player`
  Expected: FAIL.

- [ ] **Step 3: Implement `player.rs`**
  Use `gst::init()` once; build explicit pipeline: `filesrc` → `matroskademux` (connecting video pad to `decodebin` → `videoconvert` → `capsfilter (video/x-raw,format=BGRA)` → `appsink(sync=true,drop=true,max-buffers=2)`, and audio pads 0/1 to separate `decodebin` → `audioconvert` → `audioresample` → `volume` → `audiomixer` → `audioconvert` → `pipewiresink`). Store only the single latest `VideoFrame` in an `Arc<Mutex<Option<VideoFrame>>>` so slow UI ticks never queue unbounded frames.

- [ ] **Step 4: Run tests to verify pass**
  Run: `cargo test -p trophy-ui --lib player`
  Expected: PASS.

- [ ] **Step 5: Commit**
  ```bash
  git add Cargo.toml crates/trophy-ui
  git commit -m "feat(ui): add embedded GStreamer dual-track Opus video player"
  ```

---

### Task 10: GPUI App Shell, VS Code Dark Modern Theme, Daemon Client & `01 — Clip Library`

**Files:**
- Create: `crates/trophy-ui/src/theme.rs`
- Create: `crates/trophy-ui/src/daemon_client.rs`
- Create: `crates/trophy-ui/src/app.rs`
- Create: `crates/trophy-ui/src/views/mod.rs`
- Create: `crates/trophy-ui/src/views/sidebar.rs`
- Create: `crates/trophy-ui/src/views/library.rs`
- Create: `crates/trophy-ui/src/main.rs`

**Interfaces:**
- Consumes: `trophy_core::{db, ipc, models, paths}`, `trophy_ui::player`
- Produces:
  - `theme` hex constants matching `Medal Design` verbatim (`BG_CANVAS #1F1F1F`, `BG_SIDEBAR #181818`, `BG_CARD #252526`, `BG_CONTROL #2D2D2D`, `BG_VIEWPORT #121212`, `BORDER_SHELL #2B2B2B`, `BORDER_DIV #333333`, `BORDER_CONTROL #3C3C3C`, `TEXT_PRIMARY #E5E5E5`, `TEXT_LABEL #CCCCCC`, `TEXT_SECONDARY #9D9D9D`, `TEXT_MUTED #767676`, `ACCENT_BLUE #0078D4`, `ACCENT_BLUE_TEXT #3794FF`, `SAVED_GOLD #CCA700`, `SAVED_GOLD_TEXT #E5C07B`, `DANGER_RED #F14C4C`, `SUCCESS_GREEN #3FB950`, `FONT_UI "Noto Sans"`, `FONT_MONO "Adwaita Mono"`)
  - `daemon_client::DaemonClient` (`ensure_running_and_connect(paths: &TrophyPaths)`, `send(&self, DaemonRequest) -> Result<DaemonResponse>`, `subscribe_events(&self) -> Result<Receiver<DaemonEvent>>`)
  - `app::Route` (`Library`, `Player(i64)`, `Settings`)
  - `app::TrophyApp` (holds `Database`, `DaemonClient`, `DaemonStatus`, clips list, games list, search/filter/sort state, active `Route`, compression progress map, `preflight_banner`)

- [ ] **Step 1: Write unit tests for Library filtering/sorting and theme contrast constants in `app.rs` / `theme.rs`**
  - `filter_clips_by_search_game_saved_and_sort`: assert search matches `title`, `game_name`, and `description` case-insensitively; `saved_only` keeps only `is_saved == true`; sort newest/oldest/largest orders accurately.
  - `theme_matches_figcraft_spec`: assert exact hex values for canvas `#1F1F1F`, sidebar `#181818`, primary `#0078D4`, saved `#CCA700`, fonts `Noto Sans` & `Adwaita Mono`.

- [ ] **Step 2: Run tests to verify failure**
  Run: `cargo test -p trophy-ui --lib`
  Expected: FAIL.

- [ ] **Step 3: Implement `theme.rs`, `daemon_client.rs`, `app.rs`, `views/sidebar.rs`, `views/library.rs`, `main.rs`**
  In `main.rs`, configure GPUI window (`1440×860` default, dark titlebar/background `#1F1F1F`), ensure `trophy-daemon` is running (spawning detached if socket absent), and exit cleanly when window closes (leaving daemon alive). Render missing-dependencies banner explicitly when `status.missing_deps` is non-empty. Match Screen 1 (`01 — Clip Library`) layout: 260px sidebar (brand `T` badge + `TROPHY` + `LINUX`, Replay Status card with Start/Stop + keycap, `All Clips`/`Saved`/`Compressing` nav, auto-tagged Games, unsaved storage bar, `Settings`), top toolbar (search, game filter, `★ Saved Only`, sort, `Save Last <N>s` CTA), and responsive 3-column thumbnail grid with duration, `2 TRK` badge, `★ SAVED` toggle, and live compression progress pill/bar.

- [ ] **Step 4: Build & test `trophy-ui`**
  Run: `cargo check -p trophy-ui && cargo test -p trophy-ui --lib`
  Expected: PASS (compiles cleanly with `gpui 0.3.0` on Linux Wayland).

- [ ] **Step 5: Commit**
  ```bash
  git add crates/trophy-ui/src
  git commit -m "feat(ui): add GPUI app shell, Dark Modern theme, daemon client, and Clip Library"
  ```

---

### Task 11: `02 — Clip Player & Editor` View

**Files:**
- Create: `crates/trophy-ui/src/views/player_view.rs`
- Modify: `crates/trophy-ui/src/app.rs`
- Modify: `crates/trophy-ui/src/views/mod.rs`

**Interfaces:**
- Consumes: `player::GStreamerPlayer`, `app::TrophyApp`, `trophy_core::{db, media, ipc}`
- Produces:
  - `player_view::PlayerViewState` (active `clip_id`, `GStreamerPlayer`, `current_render_image: Option<Arc<RenderImage>>`, editable `title`/`game_name`/`description`, `trim_start`/`trim_end`, `export_status`, `delete_confirm_open`)
  - Explicit `drop_current_image(&mut self, window: &mut Window)` invoked before replacing every frame, when switching clips, and when navigating back to Library / closing window

- [ ] **Step 1: Write unit tests for trim handle math & `RenderImage` conversion**
  - `trim_handle_clamp_prevents_inversion`: assert dragging start past end clamps with minimum `0.5s` span inside `0.0..=duration`.
  - `bgra_frame_conversion_preserves_dimensions`: convert synthetic `2×2` BGRA buffer into image frame wrapper and verify dimensions.

- [ ] **Step 2: Run tests to verify failure**
  Run: `cargo test -p trophy-ui --lib player_view`
  Expected: FAIL.

- [ ] **Step 3: Implement `views/player_view.rs` and wire into `app.rs`**
  Match Screen 2 (`02 — Clip Player & Editor`) layout:
  - Top breadcrumb bar (`← Library`, title, game tag, `★ SAVED`).
  - Left column: 16:9 viewport rendering `RenderImage` (`#121212` bg, spec HUD pill, timecode pill, center play overlay when paused), Playback & Trim card (blue `Play/Pause`, `-5s`/`+5s`, timecode, trim range pill, `Loop` toggle, interactive blue start/end trim handles), dual-track PipeWire audio mixer card (**both** Track 1 Desktop and Track 2 Mic using `#0078D4`/`#3794FF` sliders + mute buttons, Track 2 disabled if `audio_track_count < 2`).
  - Right 500px inspector: `★ Saved Clip` gold protection toggle card, editable `TITLE`/`GAME TAG`/`DESCRIPTION` fields saving to SQLite, `CLIP DETAILS` card (compressed size delta in `#3FB950`, encoder, audio tracks, timestamp), and action buttons: `Export / Copy for Discord (< 10 MB)` (background thread → `media::export_discord` + `media::copy_file_uri_to_clipboard`), `Apply Trim` (sends `DaemonRequest::ApplyTrim`), `Copy Video File` (`media::copy_file_uri_to_clipboard`), `Re-compress Clip` (`DaemonRequest::RecompressClip`), `Delete Clip` (confirm → `DaemonRequest::DeleteClip`).
  - Sends `SetOpenClip { clip_id: Some(id) }` on enter and `SetOpenClip { clip_id: None }` on exit/close. Reloads clip cleanly if `ClipUpdated` arrives for the active clip.

- [ ] **Step 4: Build & test**
  Run: `cargo check -p trophy-ui && cargo test -p trophy-ui --lib`
  Expected: PASS.

- [ ] **Step 5: Commit**
  ```bash
  git add crates/trophy-ui/src
  git commit -m "feat(ui): add Clip Player & Editor view with RenderImage cleanup and dual-track mixer"
  ```

---

### Task 12: `03 — Settings` View & End-to-End Pipeline Verification

**Files:**
- Create: `crates/trophy-ui/src/views/settings_view.rs`
- Modify: `crates/trophy-ui/src/app.rs`
- Modify: `crates/trophy-ui/src/views/mod.rs`
- Create: `crates/trophy-daemon/tests/e2e_pipeline.rs`

**Interfaces:**
- Consumes: `trophy_core::{encoder_probe, hyprland::parse_keybind, pipewire, models::AppSettings, ipc::DaemonRequest}`, `app::TrophyApp`
- Produces:
  - `settings_view::format_captured_keystroke(modifiers, key) -> Option<String>` (rejects modifier-only captures)
  - 2×2 Settings screen persisting every change immediately to SQLite + sending `DaemonRequest::ReloadSettings`, with green `● Changes saved automatically` pill
  - `crates/trophy-daemon/tests/e2e_pipeline.rs` covering full clip lifecycle without needing live X/Wayland display

- [ ] **Step 1: Write failing tests**
  - `format_captured_keystroke_builds_combos_and_rejects_bare_modifiers`: `Alt + F10` → `Some("Alt+F10")`, `Ctrl+Shift+F9` → `Some("Ctrl+Shift+F9")`, bare `Control` → `None`.
  - `e2e_ingest_compress_trim_prune_and_discord_export`: generate 3 synthetic 2-track Opus MKVs via `ffmpeg -f lavfi`, ingest into temp SQLite + clips dir, run crash recovery check, run daemon job worker to compress clip 1 (assert `audio_track_count == 2`, raw replaced, `original_size_bytes` populated), mark clip 1 `is_saved = true`, apply trim `0.3..1.5` to clip 2, run `export_discord` on clip 2 (assert `.mp4` `< 10 MB`, 1 audio track), run auto-pruner with tiny limit (assert clip 1 saved survives, oldest unsaved clip 3 pruned).

- [ ] **Step 2: Run tests to verify failure**
  Run: `cargo test --workspace`
  Expected: FAIL.

- [ ] **Step 3: Implement `views/settings_view.rs` and wire into `app.rs`**
  Match Screen 3 (`03 — Settings`) 2×2 card grid:
  1. **Recording & Encoder:** Replay Buffer Length (`15s`/`30s`/`60s`/`120s`), Resolution (`Monitor Default`/`1920×1080`/`1280×720`) + FPS (`30`/`60`/`120`), probed **Video Encoder** dropdown (disables unsupported encoders with tooltip/reason), `Start replay automatically on launch` toggle.
  2. **Global Keybinds (Hyprland):** Live IPC note, click-to-capture `Save Replay Clip` and `Toggle Replay On / Off` rows with `Record` / `Clear`, desktop notification toggle, confirmation chime toggle.
  3. **Audio Separation (PipeWire):** Separate Desktop & Mic toggle, Track 1 Desktop sink picker, Track 2 Mic source picker, Opus info callout.
  4. **Compression & Auto-Pruning:** Auto-compress toggle (default ON), preset (`Fast`/`Balanced`/`Compact`), Clips Directory input + `Browse` (`rfd::FileDialog`), Auto-Prune toggle, Max Storage (GB), Max Age (days), `★ Saved clips are always skipped` caption.

- [ ] **Step 4: Run full workspace build & test verification**
  Run: `cargo test --workspace && cargo build --workspace`
  Expected: All unit + E2E tests PASS, all 3 crates build cleanly with zero errors.

- [ ] **Step 5: Commit**
  ```bash
  git add crates/trophy-ui/src crates/trophy-daemon/tests
  git commit -m "feat(ui,tests): add Settings view and end-to-end Opus clip pipeline test"
  ```

---

## Verification Checklist (Post-Build Manual Smoke Test on CachyOS / Hyprland)

1. Install missing runtime packages: `sudo pacman -S gpu-screen-recorder gst-plugins-base gst-plugins-good`.
2. Start `trophy daemon` (verify tray icon appears, `gpu-screen-recorder` is idle until Start Replay, and `trophy-ui` is not running → 0 MB VRAM).
3. Launch `trophy-ui`, verify all 3 screens match `Medal Design` VS Code Dark Modern colors, verify `NVENC AV1` is disabled on RTX 3060 while `NVENC H.264`, `NVENC HEVC`, and `x264` are enabled.
4. Click **Start Replay**, close the `trophy-ui` window (verify process exited), hit `Alt+F10` during a fullscreen game → verify notification + chime fire and clip saves with active game tag and 2 Opus audio tracks (`ffprobe`).
5. Reopen `trophy-ui` from tray → verify clip plays smoothly with separate Desktop & Mic sliders, drag trim handles, test `Export / Copy for Discord (< 10 MB)`, toggle `★ Saved`, change keybind in Settings and run `hyprctl reload` to confirm live re-registration.
