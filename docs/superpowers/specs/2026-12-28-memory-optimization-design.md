# Trophy Memory Optimization Design

**Date:** 2026-12-28
**Status:** Approved (builder check resolved)

## Intent & Problem Statement

On Arch/CachyOS with Hyprland, PipeWire, and NVIDIA RTX 3060, `btop` shows:
- `trophy-ui` sits at **~200–300 MB RSS** on the idle library screen (potentially growing further as more clips are scrolled/loaded).
- Opening several clips and switching between them spikes `trophy-ui` to **~500–700 MB RSS**.
- Closing the media player and returning to the library does **not** return RSS to the ~200–300 MB idle library baseline.

Root causes confirmed in code and on the host:
1. **Sticky NVDEC CUDA context & glibc heap retention in `trophy-ui`:** `nvh265dec` (rank `257`) outranks `avdec_h265` (rank `256`), so opening a clip initializes a CUDA context inside `trophy-ui` (~150–250 MB resident) that remains mapped even after GStreamer transitions to `State::Null`. Each clip switch also creates fresh `decodebin`/`videoconvert` (`n-threads=0`) threads and `32 MB` branch queues while allocating ~8.3 MB BGRA frames, leaving freed pages retained inside glibc per-thread arenas.
2. **Unbounded global thumbnail cache & oversized thumbnails:** `library.rs` calls `img(path)` without a custom `ImageCache`, causing GPUI `0.3.0` to cache decoded `640×360` thumbnails forever (never evicting off-screen or deleted clips). Each decoded `640×360` bitmap uses ~0.9 MB CPU + ~0.9 MB GPU VRAM (~1.8 MB total).
3. **Full-table clip loading & per-frame cloning:** `TrophyApp` loads every full `Clip` row into `Vec<Clip>` at startup/refresh and `render_library` re-filters and deep-clones the entire list (and runs `path.is_file()` per card) on every render/hover tick.

## Goals, Non-Goals & Anti-Goals

### Goals
- Return `trophy-ui` RSS cleanly back to the idle library baseline when exiting the media player while keeping **hardware NVDEC decoding** enabled during playback.
- Bound decoded thumbnail RAM + VRAM permanently regardless of library size (60-thumbnail LRU cache + `384×216` JPEG thumbnails for newly generated clips).
- Keep library browsing lightweight via SQLite-side filtering/sorting, `COUNT(*)`, paged `ClipSummary` loading (25 cards/page, max 4 pages cached), and zero per-frame filesystem `stat()` calls.
- Keep zero new external Cargo dependencies (reuse `libc`, `serde_json`, `tokio`, `gstreamer`, `rusqlite`).

### Non-Goals
- Modifying `gpu-screen-recorder`'s replay ring buffer memory usage (lives in a separate process).
- Re-encoding existing `640×360` thumbnails on disk (they continue to work under the 60-thumbnail LRU cap).
- Changing binary names (`trophy`, `trophy-ui`), Arch `pkgname` (`trophy-clipper`), or license (`GPL-3.0-only`).
- Tuning player memory while *closed* beyond terminating the worker process (nothing player-related exists when no clip is open).

### Anti-Goals
- Never block the GPUI main thread during player teardown or worker reaping.
- Never allow orphaned player worker processes or stale shared-memory frame files in `$XDG_RUNTIME_DIR`.
- Never break existing UI invariants: fixed 4×5 `uniform_list` grid, root focus on launch/`navigate()`, player `Esc` precedence, `Ctrl+A` block selection, gold strictly for `★ Saved`, `autoaudiosink`.

## Constraints
- Explicit, modular, readable Rust; zero clippy warnings (`-D warnings`).
- Single-binary worker invocation (`trophy-ui --player-worker`) so Arch packaging and AppImage (`AppRun` already forwards unrecognized args to `trophy-ui`) keep working with no packaging changes.
- All logs inside `--player-worker` must go to `stderr` (`stdout` is strictly the newline-delimited JSON IPC channel).

## Approaches Considered

1. **In-process cleanup + CPU decoding (disable `nvcodec`)**
   - *Pros:* Smallest change (~150–250 lines), no IPC.
   - *Cons:* Gives up hardware NVDEC decoding; higher CPU use on 1080p120 HEVC playback; still subject to some glibc fragmentation.
2. **Isolated player worker process (`trophy-ui --player-worker`) + NVDEC *(Selected)***
   - *Pros:* Keeps full hardware NVDEC decoding; exiting the player terminates the worker so the OS reclaims **100%** of CUDA, GStreamer, and heap memory immediately; switching clips (`‹` / `›`) reuses the warm worker; no new crates or binaries.
   - *Cons:* Medium complexity (shared-memory triple buffer, JSON IPC, child reaping).
3. **In-process cleanup + keep NVDEC**
   - *Pros:* Minimal change.
   - *Cons:* Does not reclaim the ~150–250 MB CUDA context until `trophy-ui` exits.

## Detailed Design

### 1. Smaller Thumbnails & On-Demand SQLite Library (`trophy-core`)
- **`media.rs`:**
  - Define `THUMBNAIL_WIDTH = 384`, `THUMBNAIL_HEIGHT = 216`.
  - Update `generate_thumbnail` to scale/crop to `384×216` (`-q:v 4`). Existing `640×360` thumbnails continue to render cleanly.
- **`models.rs`:**
  - Add `LibraryStats { total_count, saved_count, compressing_count, unsaved_bytes }`.
  - Add `ClipSummary` (11 columns needed by library cards: `id`, `thumbnail_path`, `title`, `game_name`, `created_at`, `duration_secs`, `audio_track_count`, `size_bytes`, `original_size_bytes`, `is_saved`, `compression_status`).
  - Add `ClipNavFilter`, `ClipSortOrder`, and `ClipQuery` matching the exact semantics of `trophy-ui`'s library filter.
- **`db.rs`:**
  - Escape `\`, `%`, `_` with `\` in SQL `LIKE` search patterns (`ESCAPE '\'`) so search matches literal substrings case-insensitively across `title`, `game_name`, and `description`.
  - Implement: `library_stats()`, `count_clips(&query)`, `list_clip_summaries_page(&query, offset, limit)`, `list_clip_ids(&query)`, `get_adjacent_clip_ids(&query, current_clip_id)` (with unfiltered fallback preserving sort order), `any_unsaved_in_ids(&ids)` (returns `true` for empty slice, chunked for large selections).
  - Keep existing `list_clips()` intact for `trophy-daemon` pruning and tests.

### 2. Bounded LRU Thumbnail Cache & Paged Library (`trophy-ui`)
- **`thumbnail_cache.rs`:**
  - `LruEvictionIndex<K>` (pure, unit-testable LRU tracker) + `LruThumbnailCache` implementing GPUI `ImageCache` with `DEFAULT_THUMBNAIL_CACHE_CAPACITY = 60` (~3 full 4×5 screens).
  - Hit promotes `last_used`. Miss evicts least-recently-used entry when at capacity and calls `cx.drop_image(img, Some(window))`.
  - Exposes `remove_path(&Path, Option<&mut Window>, &mut App)` and `clear(Option<&mut Window>, &mut App)`.
  - `cx.observe_release` drops all cached images when the entity is dropped.
  - Both `library.rs` and `player_view.rs` pass `.image_cache(&thumbnail_cache)` explicitly to every `img(path)` call so GPUI never falls back to the unbounded global cache.
- **`library_pages.rs`:**
  - `LIBRARY_PAGE_SIZE = 25`, `MAX_CACHED_LIBRARY_PAGES = 4` (max 100 lightweight `CachedClipCard` structs in memory).
  - `CachedClipCard` validates `thumbnail_path.is_file()` **once** when loaded from SQLite, eliminating per-frame `stat()` calls.
  - `LibraryPageCache` serves `get_range(db, query, start, end)` for `uniform_list`, evicts LRU pages at capacity, supports `invalidate()` and in-place `update_saved_status` / `update_compression_status`.
- **`app.rs`, `sidebar.rs`, `library.rs`, `player_view.rs`:**
  - Replace `app.clips: Vec<Clip>` with `stats: LibraryStats`, `filtered_clip_count: usize`, `page_cache: LibraryPageCache`, `thumbnail_cache: Entity<LruThumbnailCache>`, `bulk_save_target_saved: bool`, and `known_thumbnail_paths: HashMap<i64, PathBuf>` (used to evict deleted/updated clips' thumbnails from `LruThumbnailCache`).
  - Clear `thumbnail_cache` when leaving `Route::Library` for `Route::Player` or `Route::Settings`.
  - `PlayerViewState` holds its own `clip: Clip` (loaded via `db.get_clip(id)`) and `adjacent_ids: (Option<i64>, Option<i64>)` (computed via `db.get_adjacent_clip_ids` on open and library refresh).

### 3. Isolated Player Worker Process (`trophy-ui`)
- **`player.rs` hardening:**
  - Reduce `BRANCH_QUEUE_MAX_BYTES` from 32 MB to 8 MB; cap `videoconvert` `n-threads` to `4`.
  - In `GStreamerPlayer::drop`, clear `audio_mixer`, `volume_elements`, and `latest_frame` before spawning the background `set_state(Null)` thread.
- **`player_shm.rs` (3-slot atomic shared-memory ring):**
  - Stored in `$XDG_RUNTIME_DIR/trophy-player/trophy-<pid>-<gen>.shm` (fallback `temp_dir()/trophy-player-<uid>/`), created with `0600` permissions, mapped with `libc::mmap(MAP_SHARED)`.
  - Fixed 64-byte `#[repr(C, align(64))]` header: `magic` (`0x5452_5059`), `version` (`1`), `width`, `height`, `slot_bytes`, `slot_state[3]` (`FREE=0, WRITING=1, READY=2, READING=3`), `latest_slot`, `frame_seq`.
  - Writer never touches a slot in `READING` state; reader uses `compare_exchange(READY -> READING)` and copies into a `Vec<u8>` before releasing back to `FREE`.
  - Cleanup strategy (best-effort across `SIGKILL`): `ShmFrameWriter::drop` unmaps and unlinks on normal exit/resize; parent's `Drop` reaper unlinks the last known path after `child.wait()`; `sweep_stale_shm_files()` runs on worker startup to remove leftover `trophy-<pid>-<gen>.shm` files whose PID is dead (`kill(pid, 0)` returns `ESRCH`).
- **`player_worker.rs` (`trophy-ui --player-worker`):**
  - First call in `main()` checks `args().nth(1) == Some("--player-worker")` and dispatches straight to `run_worker_main()` (before GPUI/Wayland initialization).
  - Sets `prctl(PR_SET_PDEATHSIG, SIGKILL)` so a parent crash immediately terminates the worker.
  - Reads newline-delimited JSON `WorkerCommand`s from `stdin` on a helper thread; wakes on either commands or `GStreamerPlayer::frame_notify()`.
  - Every `WorkerCommand::Open` carries a monotonically increasing `clip_epoch: u64`, echoed on every `WorkerEvent::ShmReady`, `WorkerEvent::FrameAvailable`, and `WorkerEvent::State` so rapid `‹` / `›` switches fence out stale frames/state.
  - Creates/recreates `ShmFrameWriter` whenever video dimensions change, emits `WorkerEvent::ShmReady { clip_epoch, generation, path, width, height, slot_bytes }`, writes frames, and emits `WorkerEvent::FrameAvailable { clip_epoch, generation }`.
  - Emits `WorkerEvent::State { clip_epoch, state }` on every control action and ~100 ms while playing.
  - Exits cleanly on `WorkerCommand::Shutdown` or `stdin` EOF so the OS reclaims 100% of CUDA/GStreamer/heap memory.
- **`player_client.rs`:**
  - Mirrors `GStreamerPlayer`'s public API so `player_view.rs` stays clean, with **fully non-blocking async control calls** (no main-thread waits on `gst::init()` or NVDEC/CUDA setup).
  - Spawns `current_exe()` with `"--player-worker"` (for AppImage, both parent and worker live in the same mount).
  - Maintains `current_epoch: AtomicU64`; reader thread drops any `ShmReady`, `FrameAvailable`, or `State` event whose `clip_epoch` does not match `current_epoch`.
  - Applies optimistic updates to cached `PlayerState` on `play`/`pause`/`toggle_play`/`seek`/`set_track_volume`/`set_track_muted`/`set_trim_loop` so UI controls and scrubbing do not snap back before the worker's next `State` event.
  - Reader thread handles `ShmReady` (opens `ShmFrameReader`), `FrameAvailable` (notifies `frame_notify`), `State` (updates cached `PlayerState` and notifies), and unexpected EOF (sets `alive = false`, records error in `state.error`, and notifies).
  - `switch_clip(...)` increments `clip_epoch`, resets cached frame/error state, and reuses the live worker when `alive == true`; if the worker died unexpectedly, `switch_clip(...)` returns `Err` and `PlayerViewState` transparently spawns a fresh `PlayerClient` via `open(...)`.
  - `Drop` sends `Shutdown`, closes `stdin`, and spawns a detached reaper thread (`trophy-player-reap`) that waits up to 500 ms before `SIGKILL` + `wait()` + unlinking the last known shm file.
- **`player_view.rs` & `app.rs`:**
  - `navigate()` hands the existing `PlayerClient` to the next `PlayerViewState` when switching clips (`Route::Player(a)` → `Route::Player(b)`) so the worker stays warm.
  - Leaving `Route::Player(_)` drops `PlayerClient` immediately, terminating the worker.

## Verification Strategy
- **Unit tests:**
  - `trophy-core`: `384×216` JPEG thumbnail dimensions, SQLite `library_stats`, `count_clips`, `list_clip_summaries_page`, LIKE escaping, `list_clip_ids`, `get_adjacent_clip_ids` (filtered + fallback), `any_unsaved_in_ids`.
  - `trophy-ui`: `LruEvictionIndex`, `LibraryPageCache` (eviction, cross-page ranges, invalidation, in-place status updates), `player_shm` (round-trip, overwrite rotation, concurrent stress test proving zero torn frames).
- **End-to-end test:**
  - Real `trophy-ui --player-worker` subprocess spawned via `env!("CARGO_BIN_EXE_trophy-ui")` opening a synthetic 2-track Opus+H.264 `.mkv`, receiving a preroll BGRA frame over shm, playing/seeking/pausing, switching clips, exiting on `Drop`, verifying PID exits within 2 s and shm file is removed.
- **Workspace check:** `cargo test --workspace && cargo clippy --workspace --all-targets -- -D warnings`.

## Left to the Builder
- Exact file-naming scheme for per-generation shm files inside the runtime dir (include PID + generation counter to avoid collisions).
- Exact chunk size for SQLite `IN (...)` placeholder queries (e.g., 500 IDs per chunk).
- Helper decomposition inside `player_worker.rs` and `player_client.rs` to keep functions short and readable.
