# Trophy Development Guidelines

## Code Style & Verification
- Write modular, simple, readable, and **explicit** Rust. Prioritize functionality and correctness over clever abstractions.
- Before claiming work is complete, run:
  ```bash
  cargo test --workspace && cargo clippy --workspace --all-targets -- -D warnings
  ```
- Fix all warnings and test failures before committing.

## Operational Boundaries
- Use the `dev` branch (`origin/dev`) as the primary working branch for all development and commits — never commit directly to or merge into `main` unless the user explicitly approves and asks for it.
- Always use FigCraft to design UI/UX mockups when proposing or revamping screens/layouts, and always create new frames alongside existing ones — never overwrite or modify existing FigCraft designs without explicit user permission.
- Never run `sudo`, never write directly to `~/.local/bin/*`, and never kill running user processes.
- Commit cleanly and provide copy-pasteable build, install, and restart commands for the user to run.
- Write copy-pasteable commands in **fish**-compatible syntax (no bash `(...)` subshells); restart the daemon with `systemctl --user restart trophy-daemon.service` or `trophy daemon` (not `trophy daemon start/stop`).

## UI & Theme Invariants (`crates/trophy-ui`)
- Follow the VS Code Dark Modern palette: surfaces `#1F1F1F` / `#181818` / `#252526` / `#2D2D2D` / `#121212`, primary accent `#0078D4` / `#3794FF`, danger/live-rec `#F14C4C`, success `#3FB950`.
- Reserve `#CCA700` / `#E5C07B` strictly for `★ Saved` state — never reuse it for generic notices or errors.
- Use Discord Blurple (`#5865F2`, `theme::DISCORD_BLURPLE`) for `Export to Discord` (centered label + white Discord SVG logo on the right). Hide the top `★ Saved Clip` banner completely when unsaved, and keep the single `Save Clip` / `Unsave Clip` toggle button beside `Export to Discord` (no breadcrumb save pill).
- Every text input field (search, player metadata, settings drafts) must support `Ctrl+A` block selection (plus replace-on-type, backspace/delete, copy/cut).
- Keep the library grid fixed at 4×5 visible cells (`LIBRARY_VISIBLE_ROWS = 4`, `LIBRARY_GRID_COLS = 5`), never shrinking cards as clip count grows, and virtualized via GPUI's `uniform_list`.
- Keep memory bounded via the isolated `trophy-ui --player-worker` subprocess + 3-slot shm ring buffer, the 60-entry `LruThumbnailCache` (384×216 thumbnails), and paged SQLite queries (`LibraryPageCache`).
- Preserve root focus (`search_focus`) on window launch and inside `navigate()` so `Esc` and playback shortcuts (`Space`, `F`, `Left`/`Right`) work without clicking a field first.
- Player `Esc` precedence: unfocus active metadata field (saving changes) → exit fullscreen → cancel delete confirm → return to library.

## Daemon & Media Invariants (`crates/trophy-daemon`, `crates/trophy-core`)
- Keep `<clips_dir>/.incoming` as the `gpu-screen-recorder` staging directory. Always probe `.mkv` files with `ffprobe` (with retry) **before** moving them out, and maintain startup + idle recovery (ingest valid clips, delete 0-byte/corrupt files, never delete valid clips if ingest fails for another reason).
- Fire the clip-saved notification/chime immediately after `SIGUSR1` succeeds in `save_clip()` (and emit a critical failure toast if background ingest later fails). Emit `DaemonEvent::ClipCreated` right after the SQLite insert, followed by thumbnail generation and `ClipUpdated`.
- Keep `-keyint 1` on `gpu-screen-recorder` and apply leading tail-trim (`trim_to_tail_secs`) only during initial auto-compression — never truncate older clips on manual re-compress or `.incoming` recovery.
- Use `autoaudiosink` (not `pipewiresink`) and offload GStreamer `set_state(Null)` teardown to a background thread in `Drop` to avoid UI freezes on PipeWire.
- Always resolve persistent executable paths via `$APPIMAGE` when non-empty (falling back to `current_exe()` / sibling binary / `PATH`) so AppImage keybinds and daemon/UI spawning do not point at ephemeral `/tmp/.mount_*` paths.
