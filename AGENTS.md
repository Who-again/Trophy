# Trophy Development Guidelines

## Code Style & Verification
- Write modular, simple, readable, and **explicit** Rust. Prioritize functionality and correctness over clever abstractions.
- Before claiming work is complete, run:
  ```bash
  cargo test --workspace && cargo clippy --workspace --all-targets -- -D warnings
  ```
- Fix all warnings and test failures before committing.

## Operational Boundaries
- Never run `sudo`, never write directly to `~/.local/bin/*`, and never kill running user processes.
- Commit cleanly and provide copy-pasteable build, install, and restart commands for the user to run.

## UI & Theme Invariants (`crates/trophy-ui`)
- Follow the VS Code Dark Modern palette: surfaces `#1F1F1F` / `#181818` / `#252526` / `#2D2D2D` / `#121212`, primary accent `#0078D4` / `#3794FF`, danger/live-rec `#F14C4C`, success `#3FB950`.
- Reserve `#CCA700` / `#E5C07B` strictly for `★ Saved` state — never reuse it for generic notices or errors.
- Every text input field (search, player metadata, settings drafts) must support `Ctrl+A` block selection (plus replace-on-type, backspace/delete, copy/cut).
- Keep the library grid fixed at 4×5 visible cells (`LIBRARY_VISIBLE_ROWS = 4`, `LIBRARY_GRID_COLS = 5`), never shrinking cards as clip count grows, and virtualized via GPUI's `uniform_list`.
- Preserve root focus (`search_focus`) on window launch and inside `navigate()` so `Esc` and playback shortcuts (`Space`, `F`, `Left`/`Right`) work without clicking a field first.
- Player `Esc` precedence: unfocus active metadata field (saving changes) → exit fullscreen → cancel delete confirm → return to library.

## Daemon & Media Invariants (`crates/trophy-daemon`, `crates/trophy-core`)
- Keep `<clips_dir>/.incoming` as the `gpu-screen-recorder` staging directory. Always probe `.mkv` files with `ffprobe` (with retry) **before** moving them out, and maintain startup + idle recovery (ingest valid clips, delete 0-byte/corrupt files, never delete valid clips if ingest fails for another reason).
- Use `autoaudiosink` (not `pipewiresink`) and offload GStreamer `set_state(Null)` teardown to a background thread in `Drop` to avoid UI freezes on PipeWire.
- Always resolve persistent executable paths via `$APPIMAGE` when non-empty (falling back to `current_exe()` / sibling binary / `PATH`) so AppImage keybinds and daemon/UI spawning do not point at ephemeral `/tmp/.mount_*` paths.
