# Packaging Trophy

Trophy ships three packaging targets under `packaging/`:

1. **Arch Linux / CachyOS local build (`packaging/arch/`)** — build straight from your checkout.
2. **AUR release package (`packaging/aur/`)** — tracks GitHub release tags (`v<version>`) for `paru -Syu` / `yay -Syu`.
3. **AppImage (`packaging/appimage/`)** — experimental portable bundle.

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

## 2. AUR (`packaging/aur/`)

The AUR `PKGBUILD` tracks tagged GitHub releases (`https://github.com/Who-again/Trophy/archive/refs/tags/v<version>.tar.gz`) so users can install and update Trophy with `paru -Syu` or `yay -Syu`.

### First-Time AUR Setup
1. Push your commit and release tag to GitHub first so the tarball URL exists:
   ```bash
   git push origin main v0.1.1
   ```
2. Register on https://aur.archlinux.org and add your SSH public key in your AUR account settings.
3. Clone the empty AUR repository and copy the `PKGBUILD` in:
   ```bash
   git clone ssh://aur@aur.archlinux.org/trophy-clipper.git
   cd trophy-clipper
   cp /path/to/Trophy/packaging/aur/PKGBUILD .
   ```
4. Replace the `# Maintainer:` line with your AUR email, generate the real SHA-256 checksum, generate `.SRCINFO`, and test the build:
   ```bash
   updpkgsums
   makepkg --printsrcinfo > .SRCINFO
   makepkg -si
   ```
5. Commit and push to the AUR:
   ```bash
   git add PKGBUILD .SRCINFO
   git commit -m "Initial import: trophy-clipper 0.1.1-1"
   git push
   ```

### Updating for Future Releases
1. Bump version in the repo, commit, tag (e.g. `v0.1.2`), and push to GitHub:
   ```bash
   git push origin main v0.1.2
   ```
2. In your `trophy-clipper` AUR clone, update `pkgver=0.1.2` (reset `pkgrel=1`), then:
   ```bash
   updpkgsums
   makepkg --printsrcinfo > .SRCINFO
   makepkg -si
   git add PKGBUILD .SRCINFO
   git commit -m "Update to 0.1.2"
   git push
   ```
3. Everyone (including you) updates via:
   ```bash
   paru -Syu
   ```

---

## 3. AppImage (Experimental)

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
