use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;

use anyhow::{bail, Context, Result};

use crate::models::CustomSound;

pub const SUPPORTED_SOUND_EXTENSIONS: [&str; 6] = ["mp3", "opus", "ogg", "oga", "wav", "flac"];

pub const BUILTIN_SOUNDS: [(&str, &str, &[&str]); 2] = [
    (
        "system_default",
        "Default System Chime",
        &[
            "/usr/share/sounds/freedesktop/stereo/complete.oga",
            "/usr/share/sounds/freedesktop/stereo/message-new-instant.oga",
            "/usr/share/sounds/freedesktop/stereo/camera-shutter.oga",
        ],
    ),
    (
        "camera_shutter",
        "Camera Shutter",
        &[
            "/usr/share/sounds/freedesktop/stereo/camera-shutter.oga",
            "/usr/share/sounds/freedesktop/stereo/complete.oga",
        ],
    ),
];

const MAX_SOUND_SLUG_LEN: usize = 48;
const MAX_COLLISION_ATTEMPTS: usize = 10_000;

/// Returns `true` if `path` has a supported notification sound extension (case-insensitive).
pub fn is_supported_sound_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            SUPPORTED_SOUND_EXTENSIONS
                .iter()
                .any(|supported| ext.eq_ignore_ascii_case(supported))
        })
}

/// Validates that `src` is a non-empty supported audio file, copies it into `sounds_dir`
/// with a sanitized unique filename, and returns its [`CustomSound`] metadata.
pub fn import_custom_sound(src: &Path, sounds_dir: &Path) -> Result<CustomSound> {
    let meta = std::fs::metadata(src)
        .with_context(|| format!("failed to inspect sound file {}", src.display()))?;
    if !meta.is_file() {
        bail!("sound path is not a regular file: {}", src.display());
    }
    if meta.len() == 0 {
        bail!("sound file is empty: {}", src.display());
    }

    let ext_raw = src
        .extension()
        .and_then(|ext| ext.to_str())
        .filter(|ext| {
            SUPPORTED_SOUND_EXTENSIONS
                .iter()
                .any(|supported| ext.eq_ignore_ascii_case(supported))
        })
        .with_context(|| format!("unsupported notification sound format: {}", src.display()))?;
    let ext_lower = ext_raw.to_ascii_lowercase();
    let format = ext_raw.to_ascii_uppercase();

    let display_name = src
        .file_stem()
        .and_then(|stem| stem.to_str())
        .map(str::trim)
        .filter(|stem| !stem.is_empty())
        .unwrap_or("Custom Sound")
        .to_string();
    let base_slug = sanitize_sound_slug(&display_name);

    std::fs::create_dir_all(sounds_dir).with_context(|| {
        format!(
            "failed to create sounds directory {}",
            sounds_dir.display()
        )
    })?;

    let (unique_stem, dest_path) = allocate_unique_sound_path(sounds_dir, &base_slug, &ext_lower)?;
    std::fs::copy(src, &dest_path).with_context(|| {
        format!(
            "failed to copy sound from {} to {}",
            src.display(),
            dest_path.display()
        )
    })?;

    Ok(CustomSound {
        id: format!("custom:{unique_stem}"),
        display_name,
        file_path: dest_path.to_string_lossy().into_owned(),
        format,
    })
}

/// Resolves `sound_id` to an existing, non-empty supported audio file path, falling back
/// to built-in `.oga` candidates when a custom file is missing or invalid.
pub fn resolve_sound_path(sound_id: &str, custom_sounds: &[CustomSound]) -> Option<PathBuf> {
    if let Some(custom) = custom_sounds.iter().find(|sound| sound.id == sound_id) {
        let path = Path::new(&custom.file_path);
        if is_valid_sound_file(path) {
            return Some(path.to_path_buf());
        }
    }

    if let Some((_, _, candidates)) = BUILTIN_SOUNDS.iter().find(|(id, _, _)| *id == sound_id) {
        if let Some(path) = first_existing_sound(candidates) {
            return Some(path);
        }
        if sound_id == BUILTIN_SOUNDS[0].0 {
            return None;
        }
    }

    resolve_builtin_fallback()
}

/// Returns the first existing, valid built-in `.oga` fallback sound path, if any.
pub fn resolve_builtin_fallback() -> Option<PathBuf> {
    BUILTIN_SOUNDS
        .first()
        .and_then(|(_, _, candidates)| first_existing_sound(candidates))
}

fn is_builtin_sound_path(path: &Path) -> bool {
    BUILTIN_SOUNDS
        .iter()
        .flat_map(|(_, _, candidates)| candidates.iter())
        .any(|candidate| Path::new(candidate) == path)
}

/// Plays `path` asynchronously at `volume_percent` (clamped to `0..=100`) via `ffmpeg` piped
/// into `pw-play -`, falling back to direct `pw-play` if `ffmpeg` is unavailable, and falling
/// back once to a built-in `.oga` candidate if playback of a custom sound fails.
pub fn play_sound_async(path: PathBuf, volume_percent: u8) {
    if path.as_os_str().is_empty() || !is_valid_sound_file(&path) {
        return;
    }

    let gain = f32::from(volume_percent.min(100)) / 100.0;
    let fallback = (!is_builtin_sound_path(&path))
        .then(resolve_builtin_fallback)
        .flatten();
    thread::spawn(move || {
        play_sound_with_fallback_blocking(&path, gain, fallback.as_deref());
    });
}

fn play_sound_with_fallback_blocking(path: &Path, gain: f32, fallback: Option<&Path>) -> bool {
    if play_sound_blocking(path, gain) {
        return true;
    }
    if let Some(fb) = fallback {
        if fb != path && is_valid_sound_file(fb) {
            return play_sound_blocking(fb, gain);
        }
    }
    false
}

fn play_sound_blocking(path: &Path, gain: f32) -> bool {
    let volume_filter = format!("volume={gain:.3}");
    let ffmpeg = Command::new("ffmpeg")
        .args(["-v", "error", "-hide_banner", "-i"])
        .arg(path)
        .args(["-af", &volume_filter, "-f", "wav", "pipe:1"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn();

    match ffmpeg {
        Ok(mut ffmpeg_child) => {
            let Some(ffmpeg_stdout) = ffmpeg_child.stdout.take() else {
                let _ = ffmpeg_child.kill();
                let _ = ffmpeg_child.wait();
                return false;
            };

            let mut pw_cmd = Command::new("pw-play");
            pw_cmd
                .arg("-")
                .stdin(Stdio::from(ffmpeg_stdout))
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            let pw_play = pw_cmd.spawn();
            // Drop the Command holding Stdio::from(ffmpeg_stdout) so EOF propagates to pw-play.
            drop(pw_cmd);

            match pw_play {
                Ok(mut pw_child) => {
                    let pw_ok = pw_child.wait().is_ok_and(|s| s.success());
                    let ffmpeg_ok = ffmpeg_child.wait().is_ok_and(|s| s.success());
                    pw_ok && ffmpeg_ok
                }
                Err(_) => {
                    let _ = ffmpeg_child.kill();
                    let _ = ffmpeg_child.wait();
                    false
                }
            }
        }
        Err(_) => Command::new("pw-play")
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success()),
    }
}

fn is_valid_sound_file(path: &Path) -> bool {
    is_supported_sound_extension(path)
        && std::fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.len() > 0)
}

fn first_existing_sound(candidates: &[&str]) -> Option<PathBuf> {
    candidates
        .iter()
        .map(Path::new)
        .find(|path| is_valid_sound_file(path))
        .map(Path::to_path_buf)
}

fn sanitize_sound_slug(input: &str) -> String {
    let mut slug = String::new();
    let mut prev_sep = true;

    for ch in input.chars() {
        if slug.len() >= MAX_SOUND_SLUG_LEN {
            break;
        }
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_sep = false;
        } else if !prev_sep {
            slug.push('_');
            prev_sep = true;
        }
    }

    let trimmed = slug.trim_end_matches('_');
    if trimmed.is_empty() {
        "sound".to_string()
    } else {
        trimmed.to_string()
    }
}

fn stem_exists_in_sounds_dir(sounds_dir: &Path, stem: &str) -> bool {
    SUPPORTED_SOUND_EXTENSIONS
        .iter()
        .any(|ext| sounds_dir.join(format!("{stem}.{ext}")).exists())
}

fn allocate_unique_sound_path(
    sounds_dir: &Path,
    base_slug: &str,
    ext_lower: &str,
) -> Result<(String, PathBuf)> {
    if !stem_exists_in_sounds_dir(sounds_dir, base_slug) {
        let candidate = sounds_dir.join(format!("{base_slug}.{ext_lower}"));
        return Ok((base_slug.to_string(), candidate));
    }

    for suffix in 2..=MAX_COLLISION_ATTEMPTS {
        let stem = format!("{base_slug}_{suffix}");
        if !stem_exists_in_sounds_dir(sounds_dir, &stem) {
            let candidate = sounds_dir.join(format!("{stem}.{ext_lower}"));
            return Ok((stem, candidate));
        }
    }

    bail!(
        "could not allocate unique filename in {} for {base_slug}.{ext_lower}",
        sounds_dir.display()
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use tempfile::TempDir;

    #[test]
    fn import_custom_sound_copies_supported_file_and_deduplicates_name() {
        let dir = TempDir::new().expect("tempdir");
        let src_dir = dir.path().join("src");
        let sounds_dir = dir.path().join("sounds");
        std::fs::create_dir_all(&src_dir).expect("create src dir");

        let src_file = src_dir.join("Victory Chime.mp3");
        std::fs::write(&src_file, b"ID3-fake-mp3-data").expect("write source mp3");

        let first = import_custom_sound(&src_file, &sounds_dir).expect("first import should succeed");
        let second =
            import_custom_sound(&src_file, &sounds_dir).expect("second import should succeed");

        assert_eq!(first.format, "MP3");
        assert_eq!(second.format, "MP3");
        assert_ne!(first.file_path, second.file_path);
        assert_ne!(first.id, second.id);

        let first_path = Path::new(&first.file_path);
        let second_path = Path::new(&second.file_path);
        assert!(first_path.starts_with(&sounds_dir));
        assert!(second_path.starts_with(&sounds_dir));
        assert!(first_path.is_file());
        assert!(second_path.is_file());
    }

    #[test]
    fn resolve_sound_path_falls_back_when_custom_file_missing() {
        let missing_path = "/nonexistent/trophy/sound/missing.ogg";
        let custom_sounds = vec![CustomSound {
            id: "custom:missing".to_string(),
            display_name: "Missing".to_string(),
            file_path: missing_path.to_string(),
            format: "OGG".to_string(),
        }];

        let resolved = resolve_sound_path("custom:missing", &custom_sounds);
        assert_ne!(resolved.as_deref(), Some(Path::new(missing_path)));
        if let Some(path) = resolved {
            assert!(path.is_file());
            assert!(is_supported_sound_extension(&path));
        }
    }

    #[test]
    fn play_sound_rejects_unsupported_extensions_and_survives_corrupt_file() {
        for ext in SUPPORTED_SOUND_EXTENSIONS {
            let name = format!("chime.{ext}");
            assert!(
                is_supported_sound_extension(Path::new(&name)),
                "expected .{ext} to be supported"
            );
            let upper_name = format!("chime.{}", ext.to_ascii_uppercase());
            assert!(
                is_supported_sound_extension(Path::new(&upper_name)),
                "expected uppercase .{ext} to be supported"
            );
        }
        assert!(!is_supported_sound_extension(Path::new("notes.txt")));
        assert!(!is_supported_sound_extension(Path::new("malware.exe")));
        assert!(!is_supported_sound_extension(Path::new("no_extension")));

        let dir = TempDir::new().expect("tempdir");
        let sounds_dir = dir.path().join("sounds");
        let txt_path = dir.path().join("notes.txt");
        std::fs::write(&txt_path, b"not audio").expect("write txt");
        assert!(import_custom_sound(&txt_path, &sounds_dir).is_err());

        let empty_mp3 = dir.path().join("empty.mp3");
        std::fs::write(&empty_mp3, b"").expect("write empty mp3");
        assert!(import_custom_sound(&empty_mp3, &sounds_dir).is_err());

        let corrupt_mp3 = dir.path().join("corrupt.mp3");
        std::fs::write(&corrupt_mp3, b"not-valid-audio-frames").expect("write corrupt mp3");
        assert!(!play_sound_blocking(&corrupt_mp3, 0.8));
        play_sound_async(txt_path, 80);
        play_sound_async(PathBuf::new(), 80);
    }

    #[test]
    fn play_sound_with_fallback_handles_corrupt_primary_and_fallback_without_looping() {
        let dir = TempDir::new().expect("tempdir");
        let corrupt_primary = dir.path().join("primary.mp3");
        let corrupt_fallback = dir.path().join("fallback.oga");
        std::fs::write(&corrupt_primary, b"not-valid-primary-audio").expect("write primary");
        std::fs::write(&corrupt_fallback, b"not-valid-fallback-audio").expect("write fallback");

        assert!(!play_sound_with_fallback_blocking(
            &corrupt_primary,
            0.8,
            Some(&corrupt_fallback),
        ));
        assert!(!play_sound_with_fallback_blocking(
            &corrupt_primary,
            0.8,
            Some(&corrupt_primary),
        ));
        assert!(!play_sound_with_fallback_blocking(&corrupt_primary, 0.8, None));
    }
}
