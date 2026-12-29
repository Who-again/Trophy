<div align="center">
  <img width="256" height="256" alt="trophy" src="https://github.com/user-attachments/assets/0b3ac9ab-912d-445d-b101-24c9c1941fe3" />
  <h1>
    Trophy
  </h1>
  <p1>
    Trophy is a UI wrapper that's written in rust for Gpu Screen Recorder, it's main purpose is for recording/clipping desktop/gaming footages without having to use a heavy recorder such as OBS.
    (quick note: if im being honest the only reason i vibecoded this is because there are barely any medal alternatives on linux)
  </p1>
</div>

---

## How It Works

Trophy is split into a lightweight 3-crate Rust workspace:

- **`trophy-core`** — shared data models, WAL-mode SQLite database (`rusqlite`), IPC protocol, `ffmpeg`/`ffprobe` media helpers (thumbnails, compression, trimming, Discord export), auto-pruning, encoder probing, and Hyprland IPC.
- **`trophy-daemon` (`trophy`)** — background daemon and CLI with a system tray icon. Manages `gpu-screen-recorder`'s rolling replay buffer, registers global keybinds on Hyprland, ingests saved clips, and runs background compression and pruning.
- **`trophy-ui` (`trophy-ui`)** — Wayland desktop client built with GPUI and GStreamer. Provides a virtualized 4×5 clip library, embedded media player, metadata editor, and settings view.

### Clip Lifecycle

1. **Record** — `trophy` keeps `gpu-screen-recorder` running in replay mode (30 s default; configurable length, FPS, resolution, encoder, and dual-track Opus game + mic audio).
2. **Stage & Ingest** — Pressing your save hotkey (or clicking **Save Last Ns**) flushes the replay into `<clips_dir>/.incoming`. The daemon waits for the file to stabilize, probes it with `ffprobe` before moving it out, auto-tags the active window on Hyprland, generates a thumbnail, and inserts it into SQLite. Leftover valid `.mkv` files in `.incoming` are auto-recovered on startup or while idle, while empty/corrupt ones are cleaned up.
3. **Compress & Prune** — Newly ingested clips are optionally compressed in the background. Auto-pruning removes the oldest unsaved clips once storage/age limits are hit while skipping any clip marked **`★ Saved`**, currently compressing, or open in the player.
4. **Browse, Edit & Share** — `trophy-ui` lets you search/filter/sort across a virtualized 4×5 grid, bulk-save or bulk-delete clips (hover a card's top-right circle), watch with separate game/mic volume & mute controls, switch between adjacent clips without leaving the player, trim clips, edit title/game/description, and export for Discord.

---

## Quick-Start

### Runtime Dependencies

On Arch Linux / CachyOS:

```bash
sudo pacman -S \
  gpu-screen-recorder ffmpeg gstreamer gst-plugins-base gst-plugins-good gst-libav \
  pipewire pipewire-pulse wl-clipboard libnotify vulkan-icd-loader wayland libxkbcommon
```

- **Hyprland** is optional (used for global keybind registration and automatic active-game tagging).

### Install via Arch Package (`PKGBUILD`)

```bash
cd packaging/arch
makepkg -si
```

Optional — auto-start the daemon with your graphical session:

```bash
systemctl --user enable --now trophy-daemon
```

Uninstall anytime with:

```bash
sudo pacman -R trophy-clipper
```

### AppImage (Experimental)

> **Caution:** The AppImage build is currently **untested** — use at your own risk. It bundles only `trophy` and `trophy-ui`; the host runtime tools listed above must still be installed.

```bash
./packaging/appimage/build-appimage.sh
```

See [packaging/README.md](packaging/README.md) for full packaging details and environment variables (`SKIP_BUILD=1`, `APPIMAGETOOL`, `ARCH`).

### First Run & CLI

1. Launch `trophy-ui` (it starts the `trophy` daemon automatically if it isn't running).
2. Click **Start Replay** in the sidebar to begin buffering.
3. Save clips with your hotkey or the **Save Last Ns** button.

**Default hotkeys (configurable in Settings):**
- `Alt+F10` — save replay clip
- `Ctrl+Shift+F9` — toggle replay buffer

**Player shortcuts:**
- `Space` — play / pause
- `Left` / `Right` — seek −5 s / +5 s
- `F` — toggle fullscreen
- `Esc` — unfocus metadata field → exit fullscreen → cancel delete confirm → return to library

**CLI commands:**

```bash
trophy daemon   # Run the background daemon (with tray icon)
trophy clip     # Save the current replay buffer as a clip
trophy toggle   # Toggle replay buffer recording on or off
trophy status   # Print daemon status
trophy open     # Open the Trophy desktop UI
```

---

## Building From Source

### Build Dependencies

In addition to the runtime libraries above, install:

```bash
sudo pacman -S rust pkgconf
```

### Compile & Install Locally

```bash
cargo build --release --locked --workspace
install -Dm755 target/release/trophy ~/.local/bin/trophy
install -Dm755 target/release/trophy-ui ~/.local/bin/trophy-ui
```

Make sure `~/.local/bin` is in your `PATH`.

### Tests & Linting

```bash
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

---

## License

Licensed under the [GNU General Public License v3.0](LICENSE).
