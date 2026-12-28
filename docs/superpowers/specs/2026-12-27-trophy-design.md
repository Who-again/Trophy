# Trophy — Design Document

**Date:** 2026-12-27  
**Status:** Approved  
**UI Mockup:** FigCraft document `Medal Design` (`Page 1`: `01 — Clip Library`, `02 — Clip Player & Editor`, `03 — Settings`)

---

## 1. Intent & Why

Trophy is a lightweight, personal-use, Linux-first Medal alternative for capturing, trimming, organizing, and sharing funny gaming moments. Medal is a native Windows application unavailable on Linux; Trophy fills that exact gap on **Arch / CachyOS + Wayland + Hyprland + PipeWire**.

**Engineering philosophy:**
- Modular, simple, readable, and **explicit** Rust code.
- Prioritize reliable functionality over clever abstractions; avoid over-generic traits, macro magic, or hidden control flow that could introduce bugs.
- Zero unnecessary background GPU/VRAM usage while gaming.

---

## 2. Goals, Non-Goals, and Anti-Goals

### Goals (v1)
1. **Rolling replay capture (`gpu-screen-recorder`):** Default 30-second rolling buffer (configurable), triggered via global hotkey or CLI even when the UI window is closed and only the daemon/tray is running.
2. **Manual replay lifecycle + optional auto-start:** Start/stop replay from the UI sidebar, system tray, or global hotkey. Optional **"Start replay on launch"** setting (default **OFF** to keep RTX 3060 idle power low).
3. **Configurable global keybinds (Hyprland):** In-app click-to-record hotkey settings supporting single keys and modifier combinations (e.g., `Alt+F10`, `Ctrl+Shift+F9`) for *Save Replay Clip* and *Toggle Replay On / Off*, registered live via Hyprland IPC without editing `~/.config/hypr/hyprland.lua`.
4. **Dual-track PipeWire audio separation (Opus default):** Track 1 = Desktop / Game audio (system default output sink monitor, capturing game + Discord voice), Track 2 = Microphone input (system default source, e.g. Razer Seiren Mini). Audio is recorded in **Opus** format by default (`-ac opus` in `gpu-screen-recorder`) and preserved losslessly (`-c:a copy`) during compression and trimming.
5. **Embedded GPUI media player:** Custom `gstreamer-rs` → `RenderImage` video player with Play/Pause, `-5s` / `+5s`, scrubbing, loop toggle, interactive start/end trim range handles, and live independent **Desktop** and **Mic** volume sliders + mute toggles.
6. **Active-game auto-tagging:** Capture the active Hyprland window (`class` + `title`) at the exact moment a clip is triggered to auto-tag the game name.
7. **Editable clip metadata & Saved protection:** Edit `title`, `game_name`, and `description`; toggle **`★ Saved`** to protect a clip from auto-pruning.
8. **Optional clip compression (default ON):** Automatically re-encode newly saved clips in the background using a single **Video Encoder** picker that auto-probes GPU capabilities (hiding/disabling unsupported options such as `NVENC AV1` on RTX 3060 GA104). `NVENC H.264` and `NVENC HEVC` map directly to both `gpu-screen-recorder` and `ffmpeg`; software `x264` maps to `gpu-screen-recorder -encoder cpu` (H.264) and `ffmpeg libx264`. Preserves both audio tracks and **always** atomically replaces the raw file after `ffprobe` verification (one file per clip).
9. **Configurable auto-pruning:** Limit unsaved clips by **max storage (GB)** and/or **max age (days)**, deleting the oldest unsaved clips first and always skipping `★ Saved` clips and clips that are compressing or currently open.
10. **Quick clip actions:**
    - **Export / Copy for Discord (`< 10 MB`):** Trims to the active selection, mixes Track 1 + Track 2 at the current player volume/mute levels, encodes a single stereo AAC + H.264 `.mp4` (`+faststart`) sized under 10 MB, and copies the file URI to the Wayland clipboard.
    - **Apply Trim:** Trims the stored clip file (keeping both audio tracks intact) and updates duration/size/thumbnail.
    - **Copy Video File:** Copies the clip file URI to the Wayland clipboard.
    - **Re-compress Clip:** Manually re-runs compression with the current preset.
    - **Delete Clip:** Removes video, thumbnail, and SQLite row (guarded with confirmation).
11. **User feedback:** Desktop notification (`libnotify` / D-Bus) and optional confirmation chime on clip save (both toggleable in Settings).
12. **VS Code Dark Modern GPUI UI:** Faithful implementation of the 3-screen FigCraft mockup (`Medal Design`).

### Non-Goals (v1)
- Social feeds, accounts, cloud storage, or hosted clip links.
- Multi-cut nonlinear timeline editing, transitions, captions, or overlays.
- Per-application PipeWire audio isolation (e.g., excluding Spotify from Track 1) — v1 uses whole Desktop output + Mic input, structured so app-exclusion filters can be added later without redesigning storage.
- Automatic game-launch detection to start/stop replay.
- Importing external video files into the Trophy library *(builder-check call)*.
- Automatically migrating/moving existing clip files on disk when `clips_dir` changes *(builder-check call)*.
- Windows, macOS, or X11-first hotkey grabbing.

### Anti-Goals
- Keeping a GPUI/Vulkan rendering context or VRAM allocated in the background while gaming.
- Ever deleting a `★ Saved` clip via auto-pruning, or deleting a raw clip before verifying its compressed replacement.
- Blocking the GPUI UI thread on video decoding, `ffmpeg` jobs, or thumbnail generation.
- Leaking `RenderImage` GPU textures during video playback.
- Requiring users to manually edit `hyprland.lua` to change clip keybinds.

---

## 3. Target Environment & Constraints

Observed host environment:
- **OS / Compositor:** Arch-based (CachyOS), Wayland, Hyprland `0.57.2` (`~/.config/hypr/hyprland.lua`)
- **GPU:** NVIDIA GeForce RTX 3060 (GA104)
- **Audio:** PipeWire `1.6.12` (PulseAudio compatibility layer; default input currently Razer Seiren Mini)
- **Toolchain:** Rust `1.100.1` / Cargo `1.100.1`
- **Installed media tools:** `ffmpeg`, `ffprobe`, `gstreamer-1.0` (`1.28.10`), `mpv` (`2.6.0`), `xdg-desktop-portal-hyprland` (`1.5.0`)
- **Missing runtime tools/plugins (not yet installed):** `gpu-screen-recorder` (available in `cachyos-extra-v3` as `6.2.4-1.1`), `gst-plugins-base` (`opusdec` / `audioconvert` / `audioresample`), and `gst-plugins-good` (`matroskademux`). Startup preflight checks for `gpu-screen-recorder`, `ffmpeg`, `ffprobe`, `wl-copy`, and GStreamer elements `matroskademux`, `opusdec`, and `pipewiresink`, surfacing an explicit error with install guidance (`sudo pacman -S gpu-screen-recorder gst-plugins-base gst-plugins-good`) rather than crashing silently.

Container format policy:
- **Stored library clips:** Matroska (`.mkv`) with **Opus** audio (`-ac opus`, preserved via `-c:a copy` during compression and trimming). Safely supports multi-track Opus audio across H.264, HEVC, and AV1 encoders and is resilient to abrupt termination.
- **Share / Discord exports:** MP4 (`.mp4`, H.264 video + single mixed stereo AAC audio track, `-movflags +faststart`).

---

## 4. Approaches Considered

| Approach | Summary | Trade-offs | Decision |
| --- | --- | --- | --- |
| **1. Split Daemon + GPUI App + GStreamer Player** | Cargo workspace separating a lightweight headless daemon (`gpu-screen-recorder`, tray, Hyprland IPC, compression queue, auto-pruner) from the GPUI desktop UI and GStreamer player. Communicate over a local Unix socket. | Adds a small explicit JSON-over-Unix-socket IPC layer. In return: **~5 MB RAM & 0 MB VRAM** while gaming, clean module boundaries, clean Wayland window exit, and typed dual-track audio mixing in GStreamer. | **Selected** |
| **2. Single-Process GPUI (Hide-to-Tray) + GStreamer** | One binary keeps the window hidden to tray while running recording/pruning/compression inside background tasks. | No IPC layer, simpler in-memory state. Rejected because GPUI's Vulkan/wgpu context stays resident in VRAM while gaming, and Wayland/Hyprland hide-to-tray lifecycles are fragile. | Rejected |
| **3. Split Daemon + GPUI + `libmpv` Software Renderer** | Same daemon/UI split, but uses `libmpv` rendering BGRA frames into GPUI and `lavfi-complex` for dual-track mixing. | Strong codec resilience and A/V sync. Rejected because Rust `libmpv` wrappers are thin unsafe FFI and live dual-track volume/mute control through `lavfi-complex` is less explicit than GStreamer's typed `volume` + `audiomixer` pipeline. | Rejected |

---

## 5. Architecture & Component Design

### Cargo Workspace Layout
Three explicit crates in one workspace:

```text
Trophy/
├── Cargo.toml
└── crates/
    ├── trophy-core/     # Shared types, SQLite store, settings, ffmpeg/ffprobe, pruner, Hyprland IPC, PipeWire discovery, IPC protocol
    ├── trophy-daemon/   # Headless background daemon + tray + GSR supervisor + compression worker + Hyprland keybind manager + CLI subcommands
    └── trophy-ui/       # GPUI desktop app + embedded GStreamer player + 3-screen VS Code Dark Modern UI
```

### 5.1 `crates/trophy-core`
Pure, explicit library crate shared by both daemon and UI:
- **`models`:** `Clip`, `CompressionStatus`, `AudioTrackConfig`, `Encoder`, `CompressionPreset`, `AppSettings`, `GameSummary`.
- **`db`:** `rusqlite` wrapper configured with `PRAGMA journal_mode = WAL; PRAGMA busy_timeout = 5000; PRAGMA foreign_keys = ON;`. Explicit numbered schema migrations (no heavy ORM).
- **`media`:** Explicit `std::process::Command` wrappers for `ffmpeg` and `ffprobe`:
  - `probe_clip(path)` → duration, width, height, fps, video codec, audio track count, file size bytes.
  - `generate_thumbnail(video_path, thumb_path)` → extracts representative JPEG frame.
  - `compress_clip(input_path, tmp_output_path, encoder, preset, on_progress)` → preserves video + all audio tracks (`-map 0:v:0 -map 0:a? -c:a copy`), reports progress from `-progress pipe:1`.
  - `verify_clip_replacement(raw_meta, compressed_path)` → confirms output exists, non-empty, has video stream, same audio track count, and duration within `±1.0s`.
  - `trim_clip(input_path, tmp_output_path, start_secs, end_secs, encoder, preset)` → trims accurately while keeping both audio tracks separate.
  - `export_discord(input_path, output_path, start_secs, end_secs, track1_vol, track1_muted, track2_vol, track2_muted)` → mixes enabled audio tracks (`amix`/`volume` filter graph) into stereo AAC, calculates target video bitrate to fit safely under `10 MB` (e.g., target `9.5 MB` budget including audio), outputs H.264 `.mp4` with `+faststart`.
- **`pruner`:** Explicit `compute_prune_candidates(clips, settings, protected_clip_ids)` pure function + `run_prune(...)` executor.
  - Always excludes `is_saved = true`, `compression_status = 'compressing'`, and any clip currently open in the UI (`protected_clip_ids`).
  - Deletes oldest unsaved clips first (`created_at ASC`) until both:
    - Total size of unsaved clips ≤ `max_unsaved_gb * 1024^3` (when `max_unsaved_gb > 0`), and
    - No remaining unsaved clip is older than `max_unsaved_days` (when `max_unsaved_days > 0`).
- **`hyprland`:** Direct Unix socket client using `$HYPRLAND_INSTANCE_SIGNATURE` and `$XDG_RUNTIME_DIR/hypr/<sig>/`:
  - `.socket.sock`: `j/activewindow` (returns active window `class` + `title`), `keyword bind ...`, `keyword unbind ...`.
  - `.socket2.sock`: event stream listener watching for `configreloaded` so Trophy immediately re-registers its active keybinds.
  - Gracefully returns `HyprlandUnavailable` outside Hyprland so CLI/UI triggers still work.
- **`pipewire`:** Lists audio sinks (`<name>.monitor`) and sources via `pactl` (or `gpu-screen-recorder --list-audio-devices`) with friendly display labels and stable device identifiers.
- **`encoder_probe`:** `probe_available_encoders()` checks `gpu-screen-recorder --info` / `ffmpeg -encoders` and GPU hardware support so the UI only enables encoders the local machine can actually run (e.g., hiding/disabling `NVENC AV1` on RTX 3060 GA104 while enabling `NVENC H.264`, `NVENC HEVC`, and CPU `x264`).
- **`ipc`:** Typed newline-delimited JSON messages over `$XDG_RUNTIME_DIR/trophy.sock`:
  - `DaemonRequest`: `GetStatus`, `StartReplay`, `StopReplay`, `ToggleReplay`, `SaveClip`, `ReloadSettings`, `SetOpenClip { clip_id: Option<i64> }`, `ApplyTrim { clip_id: i64, start_secs: f64, end_secs: f64 }`, `RecompressClip { clip_id: i64 }`, `DeleteClip { clip_id: i64 }`, `RunPrune`, `OpenUi`, `SubscribeEvents`, `Shutdown`.
  - `DaemonResponse`: `Ok`, `Status(DaemonStatus)`, `Error(String)`.
  - `DaemonEvent`: `StatusChanged(DaemonStatus)`, `ClipCreated { clip_id: i64 }`, `ClipUpdated { clip_id: i64 }`, `ClipDeleted { clip_id: i64 }`, `CompressionProgress { clip_id: i64, percent: u8 }`, `CompressionFinished { clip_id: i64 }`, `CompressionFailed { clip_id: i64, error: String }`, `ClipPruned { clip_id: i64 }`, `KeybindError { message: String }`, `PreflightError { missing: Vec<String> }`.

### 5.2 `crates/trophy-daemon`
Headless background process + lightweight CLI commands (`trophy-daemon`, plus CLI flags/subcommands or thin `trophy` entrypoint — builder may bundle as one binary with subcommands: `daemon`, `clip`, `toggle`, `status`, `open` — **my call**: single `trophy` CLI/daemon subcommand interface or symlink makes Hyprland `exec` binds super clean and avoids path ambiguity):
- **Single-instance guard:** Locks `$XDG_RUNTIME_DIR/trophy.lock` and binds `$XDG_RUNTIME_DIR/trophy.sock`.
- **System tray (`ksni` StatusNotifierItem):**
  - Left-click / primary activate launches or focuses `trophy-ui`.
  - Context menu: **Open Trophy**, **Start / Stop Replay** (reflects live state), **Save Last `<N>`s**, **Quit Trophy**.
- **`gpu-screen-recorder` supervisor:**
  - Builds explicit CLI invocation from `AppSettings`:
    - `-w <monitor_or_screen>`
    - `-s <WxH>` when `resolution != "monitor_default"` (omitted for `monitor_default` so GSR captures native monitor resolution; scaling happens at capture time)
    - `-f <fps>`
    - `-r <replay_length_secs>`
    - Encoder mapping: `nvenc_h264` → `-k h264`, `nvenc_hevc` → `-k hevc`, `nvenc_av1` → `-k av1` (only if probed supported), `x264` → `-encoder cpu -k h264`
    - `-c mkv`
    - `-ac <audio_codec>` (defaults to `opus`)
    - `-o <clips_dir>/.incoming`
    - Audio flags: if `separate_audio_tracks` is enabled, passes `-a <desktop_monitor>` and `-a <mic_source>` (each writes its own track in `.mkv`); if disabled, passes a single merged source or desktop-only as configured.
  - Triggers instant replay save by sending `SIGUSR1` directly to the supervised child PID (never `killall`, to avoid interfering with any unrelated GSR instance).
  - Cleanly restarts the child when recording/audio settings change (`ReloadSettings`).
  - Tracks child exit codes and surfaces explicit errors (never loops endlessly on bad flags or missing binary).
- **Clip ingestion flow (when `SaveClip` runs — via hotkey, tray, CLI, or UI):**
  1. Immediately queries Hyprland `j/activewindow` (before focus changes) to capture `game_name` and `window_title`.
  2. Sends `SIGUSR1` to the `gpu-screen-recorder` child PID.
  3. Watches `<clips_dir>/.incoming` for the newly flushed `.mkv` file to finish writing (file size stable / write complete).
  4. Moves it into `<clips_dir>/<timestamp>_<slug>.mkv`, probes with `ffprobe`, generates thumbnail into `<clips_dir>/.thumbnails/<id>.jpg`, and inserts the `clips` row into SQLite.
  5. Fires desktop notification (if enabled) and plays confirmation chime (if enabled).
  6. Broadcasts `ClipCreated` over the Unix socket.
  7. Enqueues background compression (if `auto_compress` is enabled) and triggers auto-pruning.
- **Serialized clip job queue (`Compress`, `RecompressClip`, `ApplyTrim`, `DeleteClip`) *(builder-check call)*:**
  - All file-mutating clip operations run inside the daemon's single sequential job queue (never directly from `trophy-ui`), avoiding races with active games or concurrent file writes.
  - Background compression writes to `<path>.compressing.mkv` with `-map 0:v:0 -map 0:a? -c:a copy`, runs `verify_clip_replacement`, and on success **always** atomically `rename`s over the original raw file (single file per clip; no raw-retention mode).
  - If the target clip is currently open in the player (`SetOpenClip`), compression may finish encoding to `.compressing.mkv` in the background, but the atomic file swap waits until the clip is closed (at which point the daemon swaps it and emits `CompressionFinished` / `ClipUpdated`).
  - If the user triggers `ApplyTrim` or `DeleteClip` on a clip that is `queued`, the queued compression job is cancelled/skipped. If it is actively `compressing`, the daemon cleanly terminates the in-flight `ffmpeg` child, removes `<path>.compressing.mkv`, and then executes the requested action.
  - On failure or crash recovery on startup, leftover `.compressing.mkv` temp files are removed, status is marked `failed` with explicit error text, and the raw clip stays untouched.
- **Changing `clips_dir` *(builder-check call)*:** Applies to **newly recorded clips only**. Existing clips and thumbnails remain at their recorded full paths in SQLite and continue to play, edit, and auto-prune normally across directories (no automatic cross-directory file migration).
- **Hyprland keybind manager:**
  - Parses user-configured keybind strings (e.g., `Alt+F10`, `Ctrl+Shift+F9`) into Hyprland `MODS, KEY` syntax.
  - Registers via `keyword bind = <MODS>, <KEY>, exec, <trophy_path> clip` (and `toggle` bind).
  - Tracks currently registered bindings in memory so updating or clearing a keybind cleanly executes `keyword unbind` on the old combo before binding the new one.
  - Unbinds registered bindings on graceful daemon shutdown.
  - Re-registers active bindings whenever Hyprland emits `configreloaded` on `.socket2.sock`.

### 5.3 `crates/trophy-ui`
GPUI desktop application (`trophy-ui`):
- **Startup & Shutdown:**
  - Checks `$XDG_RUNTIME_DIR/trophy.sock`. If not reachable, spawns `trophy-daemon` detached and waits briefly for the socket to appear.
  - Subscribes to `DaemonEvent` stream over the Unix socket so replay status, new clips, compression progress, and prune deletions update live.
  - Closing the window **exits the `trophy-ui` process cleanly** (0 MB VRAM, 0 MB UI RAM). `trophy-daemon` keeps running in the system tray so clipping continues uninterrupted.
  - When a clip is opened in the player, sends `SetOpenClip { clip_id: Some(id) }` so the daemon's auto-pruner skips it; clears it when returning to Library or closing.
- **Data access:**
  - Reads clips/games/settings directly from SQLite (`trophy-core::db`) and updates metadata (`title`, `game_name`, `description`, `is_saved`) directly in WAL mode.
  - On settings change, writes SQLite and sends `ReloadSettings` to the daemon so GSR, Hyprland keybinds, and auto-pruner pick up changes immediately.
- **Embedded GStreamer Player (`gstreamer-rs`):**
  - Explicit pipeline built per clip:
    - `filesrc` → `matroskademux` (or `decodebin` with explicit pad routing by media type & audio index)
    - **Video branch:** video decoder → `videoconvert` → `video/x-raw,format=BGRA` → `appsink` (`sync=true`, `drop=true`, `max-buffers=2`).
    - **Audio branch (dual-track):** Audio track 0 → `audioconvert` → `audioresample` → `volume (desktop_vol)` → `audiomixer`; Audio track 1 (if present) → `audioconvert` → `audioresample` → `volume (mic_vol)` → `audiomixer`; `audiomixer` → `audioconvert` → `pipewiresink` (or `autoaudiosink`).
    - Gracefully falls back to a single audio branch if a clip has only 1 audio track (disables Track 2 UI controls with an explicit hint).
  - **Frame delivery & texture leak prevention:** Background worker hands the latest BGRA frame to the GPUI view. Before swapping in the new `Arc<RenderImage>`, the UI explicitly calls `window.drop_image(old_image)` (and drops the final image on player unmount/clip switch) so GPU textures never leak.
  - **Trim playback:** When Loop is enabled (or previewing trim), playback respects `trim_start` / `trim_end`.
- **UI Screens & Theme (matching `Medal Design` in FigCraft, including user tweaks):**
  - **Fonts:** `Noto Sans` (UI) and `Adwaita Mono` (timestamps, keycaps, file stats).
  - **VS Code Dark Modern palette:**
    - Surfaces: `#1F1F1F` main canvas, `#181818` sidebar/inspector/recessed inputs & tracks, `#252526` cards, `#2D2D2D` secondary buttons & dropdowns, `#121212` video viewport, `#2B2B2B` / `#333333` / `#3C3C3C` borders & dividers.
    - Text: `#E5E5E5` primary, `#CCCCCC` labels, `#9D9D9D` secondary, `#767676` muted.
    - Primary accent (`#0078D4` fill / `#3794FF` text & strokes): logo mark, active sidebar nav, `Save Last 30s`, `Play/Pause`, `Export / Copy for Discord (< 10 MB)`, active Settings toggles, storage & compression bars, `Alt + F10` keycap highlight, trim handles/region, and **both Audio Track 1 (Desktop) and Track 2 (Mic) sliders** (reflecting the user's tweak in FigCraft).
    - Semantic accents: `#CCA700` / `#E5C07B` strictly for `★ Saved` badges, filter, and auto-prune protection card; `#F14C4C` for live recording state & Delete; `#3FB950` for auto-saved status & compressed size delta.
  - **Screen 1 — `Clip Library`:** Persistent 260px sidebar (brand header, Replay Status card with Stop/Start + keycap, All Clips / Saved / Compressing nav, auto-tagged Games list, unsaved storage bar, Settings), top search/filter/sort toolbar + `Save Last <N>s` CTA, responsive 3-column thumbnail grid with duration, `2 TRK` badge, `★ SAVED` toggle, and live compression progress bar/pill.
  - **Screen 2 — `Clip Player & Editor`:** Top breadcrumb bar (`← Library`, title, game tag, `★ SAVED`), 16:9 embedded video viewport, playback & trim timeline card (Play/Pause, `-5s`/`+5s`, timecode, trim range pill, Loop toggle, interactive start/end trim handles), dual-track PipeWire audio mixer card (Track 1 Desktop, Track 2 Mic with mute + sliders), right 500px inspector (`★ Saved Clip` protection toggle, Title/Game/Description form, Clip Details card, `Export / Copy for Discord (< 10 MB)`, `Apply Trim`, `Copy Video File`, `Re-compress Clip`, `Delete Clip`).
  - **Screen 3 — `Settings`:** 2×2 card grid covering **Recording & Encoder** (replay buffer length, **Resolution** dropdown: `Monitor Default` / `1920×1080` / `1280×720` scaling at capture time via GSR `-s`, FPS, probed **Video Encoder** dropdown enabling only GPU-supported codecs, start-on-launch toggle), **Global Keybinds (Hyprland)** (click-to-capture combo + Record/Clear + notifications/chime), **Audio Separation (PipeWire)** (toggle + Desktop/Mic pickers), and **Compression & Auto-Pruning** (auto-compress toggle, preset, clips directory picker applying to new clips only, auto-prune toggle, max GB, max days). Auto-saves immediately with green status pill.

---

## 6. Data Model (SQLite Schema & Settings)

```sql
CREATE TABLE IF NOT EXISTS clips (
    id                  INTEGER PRIMARY KEY AUTOINCREMENT,
    file_path           TEXT NOT NULL UNIQUE,
    thumbnail_path      TEXT,
    title               TEXT NOT NULL,
    game_name           TEXT NOT NULL DEFAULT 'Desktop',
    window_title        TEXT,
    description         TEXT NOT NULL DEFAULT '',
    created_at          INTEGER NOT NULL,        -- Unix epoch seconds
    duration_secs       REAL NOT NULL,
    width               INTEGER NOT NULL,
    height              INTEGER NOT NULL,
    fps                 REAL NOT NULL,
    codec               TEXT NOT NULL,
    audio_track_count   INTEGER NOT NULL DEFAULT 2,
    size_bytes          INTEGER NOT NULL,
    original_size_bytes INTEGER,                 -- Populated after compression
    is_saved            INTEGER NOT NULL DEFAULT 0,
    compression_status  TEXT NOT NULL DEFAULT 'none', -- none | queued | compressing | done | failed
    compression_error   TEXT,
    trim_start_secs     REAL,
    trim_end_secs       REAL
);

CREATE INDEX IF NOT EXISTS idx_clips_created_at ON clips (created_at DESC);
CREATE INDEX IF NOT EXISTS idx_clips_game_name  ON clips (game_name);
CREATE INDEX IF NOT EXISTS idx_clips_is_saved   ON clips (is_saved);

CREATE TABLE IF NOT EXISTS settings (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
```

Default `AppSettings` (serialized as typed keys in `settings`):
- `replay_length_secs`: `30`
- `fps`: `60`
- `resolution`: `"monitor_default"` (options: `"monitor_default"`, `"1920x1080"`, `"1280x720"`; applied at capture time via GSR `-s`)
- `encoder`: `"nvenc_hevc"` (probed availability from `nvenc_h264`, `nvenc_hevc`, `nvenc_av1` if GPU supports hardware AV1 encode, and `x264` mapping to GSR CPU H.264 + `ffmpeg libx264`)
- `start_replay_on_launch`: `false`
- `auto_compress`: `true`
- `compression_preset`: `"balanced"` (options: `fast`, `balanced`, `compact`)
- `separate_audio_tracks`: `true`
- `audio_codec`: `"opus"` (default; passed as `-ac opus` to `gpu-screen-recorder` and copied losslessly via `-c:a copy` during compression/trimming)
- `desktop_audio_device`: `"default"`
- `mic_audio_device`: `"default"`
- `save_clip_keybind`: `"Alt+F10"`
- `toggle_replay_keybind`: `"Ctrl+Shift+F9"`
- `notify_on_save`: `true`
- `chime_on_save`: `true`
- `clips_dir`: `"~/Videos/Trophy"`
- `auto_prune_enabled`: `true`
- `max_unsaved_gb`: `10`
- `max_unsaved_days`: `14`

---

## 7. Key Edge Cases & Error Handling

- **Missing runtime binaries:** Daemon preflight checks `gpu-screen-recorder`, `ffmpeg`, `ffprobe`, and `wl-copy`. Missing binaries emit `PreflightError` and display an explicit banner in the UI with install guidance; Library browsing still works.
- **Unflushed replay files on save:** Daemon waits for the new `.mkv` in `.incoming` to finish growing/closing (with a timeout) before moving/probing it, and logs an explicit error if GSR produced no output.
- **Crash recovery:** On daemon startup, any `clips` row stuck in `compression_status = 'compressing'` or leftover `*.compressing.mkv` temp file is cleaned up and reset safely without losing the raw clip.
- **Hyprland `configreloaded`:** Re-applies active `keyword bind` entries automatically when `.socket2.sock` reports config reload. Outside Hyprland, keybind registration degrades gracefully with a clear notice while CLI triggers continue to work.
- **Active-clip safety:** `SetOpenClip` prevents the auto-pruner from deleting the clip currently playing/being edited in the UI.
- **Discord `< 10 MB` export on longer clips:** Computes target video bitrate from `(9.5 MB - audio_bytes) / trim_duration` with a sensible floor; if a clip is too long to fit under 10 MB at acceptable quality, returns an explicit error suggesting a shorter trim.
- **Single-track clips:** If a user records with `separate_audio_tracks` disabled, the player routes Track 1 normally and disables Track 2 controls gracefully.
- **GPUI texture leaks:** Explicit `window.drop_image` on every frame swap, clip change, and view teardown.

---

## 8. What's Left to the Builder

- Exact `gpui` crate version/git pin compatible with Rust `1.100.1` on Linux Wayland.
- Exact `ffmpeg` CQ/CRF/preset values mapped to `fast` / `balanced` / `compact` per encoder.
- Exact bundled chime audio file/synthesis and tray icon SVG/PNG graphic.
- Thumbnail resolution/JPEG quality (e.g., `640×360` JPEG) and representative frame offset.
- File-dialog crate (`rfd` or `ashpd`) for the Clips Directory `Browse` button.
- Wayland clipboard mechanism for copying video file URIs (`wl-copy --type text/uri-list`).
- Exact `gpu-screen-recorder` monitor selector behavior on multi-monitor setups (`screen` vs explicit connector name like `DP-1`).
