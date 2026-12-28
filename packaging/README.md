# Packaging Trophy

Trophy ships two packaging targets under `packaging/`:

1. **Arch Linux / CachyOS (`PKGBUILD`)** — recommended native package.
2. **AppImage (`packaging/appimage/`)** — experimental portable bundle.

---

## 1. Arch Linux / CachyOS (`PKGBUILD`)

Build and install directly with `makepkg`:

```bash
cd packaging/arch
makepkg -si
```

This installs:
- `/usr/bin/trophy` (daemon and CLI)
- `/usr/bin/trophy-ui` (GPUI desktop app)
- `/usr/share/applications/trophy.desktop`
- `/usr/share/icons/hicolor/scalable/apps/trophy.svg`
- `/usr/lib/systemd/user/trophy-daemon.service`

Optional: enable the daemon to start with your graphical session:

```bash
systemctl --user enable --now trophy-daemon
```

Uninstall anytime with:

```bash
sudo pacman -R trophy-clipper
```

---

## 2. AppImage (Experimental)

> **Warning:** AppImage packaging is currently **untested**. Use with caution.
> Because Trophy relies on system GPU, video encoding, and audio stacks, the
> AppImage only bundles `trophy` and `trophy-ui` — host dependencies must
> still be installed.

### Required Host Runtime Tools
- `gpu-screen-recorder`
- `ffmpeg`
- `gstreamer` (`gst-plugins-base`, `gst-plugins-good`, `gst-libav`)
- `pipewire` (with PulseAudio compatibility)
- `wl-clipboard`, `libnotify`
- Wayland, Vulkan, and `libxkbcommon` runtime libraries

### Build
Install `appimagetool`, then run:

```bash
./packaging/appimage/build-appimage.sh
```

Useful environment variables:
- `SKIP_BUILD=1` — reuse existing `target/release/{trophy,trophy-ui}` binaries
- `APPIMAGETOOL=/path/to/appimagetool` — specify a custom `appimagetool` path
- `ARCH=x86_64` — override output architecture tag

The resulting file is written to `target/appimage/Trophy-<version>-<arch>.AppImage`.

### Usage
```bash
# Launch the desktop UI
./Trophy-0.1.1-x86_64.AppImage

# Run daemon / CLI commands via the same AppImage
./Trophy-0.1.1-x86_64.AppImage daemon
./Trophy-0.1.1-x86_64.AppImage clip
./Trophy-0.1.1-x86_64.AppImage toggle
./Trophy-0.1.1-x86_64.AppImage status
```

When running from an AppImage, Trophy uses the `$APPIMAGE` path for spawning the daemon/UI and registering Hyprland keybinds so binds stay valid after restarting the app.
