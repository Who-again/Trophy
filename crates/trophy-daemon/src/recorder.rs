use std::io::Read;
use std::path::Path;
use std::process::{Child, ChildStderr, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use trophy_core::models::{AppSettings, Encoder};

const STOP_TIMEOUT: Duration = Duration::from_secs(2);
const STOP_POLL_INTERVAL: Duration = Duration::from_millis(25);
const STDERR_TAIL_LIMIT: usize = 4096;

/// Builds the CLI arguments passed to `gpu-screen-recorder` in replay buffer mode.
pub fn build_gsr_args(
    settings: &AppSettings,
    incoming_dir: &Path,
    desktop_source: &str,
    mic_source: &str,
) -> Vec<String> {
    let mut args = vec!["-w".to_string(), "screen".to_string()];

    if let Some(size) = settings.resolution.gsr_size_arg() {
        args.push("-s".to_string());
        args.push(size.to_string());
    }

    args.push("-f".to_string());
    args.push(settings.fps.to_string());

    args.push("-r".to_string());
    args.push(settings.replay_length_secs.to_string());

    // Tighter GOP interval (1s vs default 2s) halves raw replay buffer overshoot before tail-trim.
    args.push("-keyint".to_string());
    args.push("1".to_string());

    match settings.encoder {
        Encoder::NvencH264 => {
            args.push("-k".to_string());
            args.push("h264".to_string());
        }
        Encoder::NvencHevc => {
            args.push("-k".to_string());
            args.push("hevc".to_string());
        }
        Encoder::NvencAv1 => {
            args.push("-k".to_string());
            args.push("av1".to_string());
        }
        Encoder::X264 => {
            args.push("-encoder".to_string());
            args.push("cpu".to_string());
            args.push("-k".to_string());
            args.push("h264".to_string());
        }
    }

    args.push("-c".to_string());
    args.push("mkv".to_string());

    let audio_codec = settings.audio_codec.trim();
    args.push("-ac".to_string());
    args.push(if audio_codec.is_empty() {
        "opus".to_string()
    } else {
        audio_codec.to_string()
    });

    let desktop = desktop_source.trim();
    let mic = mic_source.trim();
    if settings.separate_audio_tracks {
        if !desktop.is_empty() {
            args.push("-a".to_string());
            args.push(desktop.to_string());
        }
        if !mic.is_empty() {
            args.push("-a".to_string());
            args.push(mic.to_string());
        }
    } else {
        match (!desktop.is_empty(), !mic.is_empty()) {
            (true, true) => {
                args.push("-a".to_string());
                args.push(format!("{desktop}|{mic}"));
            }
            (true, false) => {
                args.push("-a".to_string());
                args.push(desktop.to_string());
            }
            (false, true) => {
                args.push("-a".to_string());
                args.push(mic.to_string());
            }
            (false, false) => {}
        }
    }

    args.push("-o".to_string());
    args.push(incoming_dir.to_string_lossy().into_owned());

    args
}

/// Supervises a single `gpu-screen-recorder` child process and targets its exact PID on save.
pub struct GsrSupervisor {
    program: String,
    child: Option<Child>,
    stderr_tail: Option<Arc<Mutex<String>>>,
    stderr_thread: Option<JoinHandle<()>>,
    last_error: Option<String>,
}

impl GsrSupervisor {
    /// Creates a new supervisor targeting `gpu-screen-recorder`.
    pub fn new() -> Self {
        Self::with_program("gpu-screen-recorder")
    }

    fn with_program(program: impl Into<String>) -> Self {
        Self {
            program: program.into(),
            child: None,
            stderr_tail: None,
            stderr_thread: None,
            last_error: None,
        }
    }

    /// Returns `true` if the supervised child process is currently alive.
    pub fn is_running(&mut self) -> bool {
        self.poll_child_state();
        self.child.is_some()
    }

    /// Spawns `gpu-screen-recorder` with arguments built from `settings`.
    pub fn start(&mut self, settings: &AppSettings, incoming_dir: &Path) -> Result<()> {
        if self.is_running() {
            bail!("gpu-screen-recorder is already running");
        }

        std::fs::create_dir_all(incoming_dir).with_context(|| {
            format!(
                "failed to create incoming directory {}",
                incoming_dir.display()
            )
        })?;

        let (desktop_source, mic_source) = resolve_audio_sources(settings);
        let args = build_gsr_args(settings, incoming_dir, &desktop_source, &mic_source);
        self.spawn_with_args(&args)
    }

    fn spawn_with_args(&mut self, args: &[String]) -> Result<()> {
        self.last_error = None;

        let mut child = Command::new(&self.program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|err| {
                let msg = format!("failed to start {}: {err}", self.program);
                self.last_error = Some(msg.clone());
                anyhow_err(msg)
            })?;

        let (stderr_tail, stderr_thread) = match child.stderr.take() {
            Some(stderr) => {
                let (tail, handle) = spawn_stderr_drain(stderr);
                (Some(tail), Some(handle))
            }
            None => (None, None),
        };

        self.child = Some(child);
        self.stderr_tail = stderr_tail;
        self.stderr_thread = stderr_thread;
        Ok(())
    }

    /// Gracefully stops the supervised `gpu-screen-recorder` process if running.
    pub fn stop(&mut self) -> Result<()> {
        self.poll_child_state();
        let Some(mut child) = self.child.take() else {
            return Ok(());
        };

        let _ = send_signal(child.id(), libc::SIGTERM);
        let deadline = Instant::now() + STOP_TIMEOUT;
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if Instant::now() < deadline => {
                    thread::sleep(STOP_POLL_INTERVAL);
                }
                Ok(None) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
                Err(_) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
            }
        }

        let _ = self.take_stderr_tail();
        Ok(())
    }

    /// Sends `SIGUSR1` directly to the supervised child PID to flush a replay clip.
    pub fn save_replay(&mut self) -> Result<()> {
        if !self.is_running() {
            let msg = self
                .last_error
                .clone()
                .unwrap_or_else(|| "cannot save replay: gpu-screen-recorder is not running".into());
            self.last_error = Some(msg.clone());
            bail!("{msg}");
        }

        let child = self
            .child
            .as_ref()
            .expect("child must be present when is_running() is true");
        if let Err(err) = send_signal(child.id(), libc::SIGUSR1) {
            self.last_error = Some(err.to_string());
            return Err(err);
        }

        Ok(())
    }

    /// Returns the most recent supervisor or child exit error, if any.
    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    fn poll_child_state(&mut self) {
        let Some(child) = self.child.as_mut() else {
            return;
        };

        match child.try_wait() {
            Ok(None) => {}
            Ok(Some(status)) => {
                self.child = None;
                let stderr = self.take_stderr_tail();
                if !status.success() {
                    let detail = if stderr.is_empty() {
                        format!("{} exited with status {status}", self.program)
                    } else {
                        format!("{} exited with status {status}: {stderr}", self.program)
                    };
                    self.last_error = Some(detail);
                }
            }
            Err(err) => {
                self.child = None;
                let _ = self.take_stderr_tail();
                self.last_error = Some(format!(
                    "failed to check {} process status: {err}",
                    self.program
                ));
            }
        }
    }

    fn take_stderr_tail(&mut self) -> String {
        if let Some(handle) = self.stderr_thread.take() {
            let _ = handle.join();
        }
        let Some(tail) = self.stderr_tail.take() else {
            return String::new();
        };
        tail.lock()
            .map(|guard| guard.trim().to_string())
            .unwrap_or_default()
    }
}

impl Default for GsrSupervisor {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for GsrSupervisor {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

fn anyhow_err(msg: String) -> anyhow::Error {
    anyhow::anyhow!(msg)
}

fn send_signal(pid_u32: u32, sig: libc::c_int) -> Result<()> {
    let pid = libc::pid_t::try_from(pid_u32).context("child PID exceeds libc::pid_t range")?;
    if pid <= 0 {
        bail!("refusing to signal non-positive PID {pid}");
    }
    // SAFETY: `pid` is a validated positive child PID owned by this supervisor.
    let rc = unsafe { libc::kill(pid, sig) };
    if rc != 0 {
        let err = std::io::Error::last_os_error();
        bail!("failed to send signal {sig} to pid {pid}: {err}");
    }
    Ok(())
}

fn spawn_stderr_drain(mut stderr: ChildStderr) -> (Arc<Mutex<String>>, JoinHandle<()>) {
    let tail = Arc::new(Mutex::new(String::new()));
    let tail_clone = Arc::clone(&tail);
    let handle = thread::spawn(move || {
        let mut buf = [0u8; 1024];
        loop {
            match stderr.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let chunk = String::from_utf8_lossy(&buf[..n]);
                    if let Ok(mut guard) = tail_clone.lock() {
                        guard.push_str(&chunk);
                        if guard.len() > STDERR_TAIL_LIMIT {
                            let excess = guard.len() - STDERR_TAIL_LIMIT;
                            let mut cut = excess;
                            while cut < guard.len() && !guard.is_char_boundary(cut) {
                                cut += 1;
                            }
                            guard.drain(..cut);
                        }
                    }
                }
            }
        }
    });
    (tail, handle)
}

fn resolve_audio_sources(settings: &AppSettings) -> (String, String) {
    let desktop = resolve_desktop_source(&settings.desktop_audio_device);
    let mic = resolve_mic_source(&settings.mic_audio_device);
    (desktop, mic)
}

fn resolve_desktop_source(configured: &str) -> String {
    let trimmed = configured.trim();
    if trimmed.eq_ignore_ascii_case("default") {
        if let Some(sink) = run_pactl_query(&["get-default-sink"]) {
            return format_default_sink_monitor(&sink);
        }
        return "default_output".to_string();
    }
    trimmed.to_string()
}

fn resolve_mic_source(configured: &str) -> String {
    let trimmed = configured.trim();
    if trimmed.eq_ignore_ascii_case("default") {
        if let Some(source) = run_pactl_query(&["get-default-source"]) {
            return source;
        }
        return "default_input".to_string();
    }
    trimmed.to_string()
}

fn format_default_sink_monitor(sink: &str) -> String {
    let trimmed = sink.trim();
    if trimmed.ends_with(".monitor") {
        trimmed.to_string()
    } else {
        format!("{trimmed}.monitor")
    }
}

fn run_pactl_query(args: &[&str]) -> Option<String> {
    let output = Command::new("pactl")
        .env("LC_ALL", "C")
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let val = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if val.is_empty() {
        None
    } else {
        Some(val)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;
    use trophy_core::models::{Encoder, Resolution};

    fn has_flag_pair(args: &[String], flag: &str, value: &str) -> bool {
        args.windows(2).any(|w| w[0] == flag && w[1] == value)
    }

    #[test]
    fn gsr_args_default_opus_dual_track_hevc() {
        let settings = AppSettings::default();
        let args = build_gsr_args(
            &settings,
            Path::new("/tmp/trophy/.incoming"),
            "alsa_output.pci.monitor",
            "alsa_input.usb",
        );

        assert!(has_flag_pair(&args, "-c", "mkv"), "args: {args:?}");
        assert!(has_flag_pair(&args, "-ac", "opus"), "args: {args:?}");
        assert!(has_flag_pair(&args, "-k", "hevc"), "args: {args:?}");
        assert!(has_flag_pair(&args, "-r", "30"), "args: {args:?}");
        assert!(has_flag_pair(&args, "-keyint", "1"), "args: {args:?}");
        assert!(has_flag_pair(&args, "-f", "60"), "args: {args:?}");
        assert!(
            has_flag_pair(&args, "-o", "/tmp/trophy/.incoming"),
            "args: {args:?}"
        );
        assert!(
            has_flag_pair(&args, "-a", "alsa_output.pci.monitor"),
            "args: {args:?}"
        );
        assert!(
            has_flag_pair(&args, "-a", "alsa_input.usb"),
            "args: {args:?}"
        );

        let audio_flags = args.iter().filter(|a| a.as_str() == "-a").count();
        assert_eq!(audio_flags, 2, "args: {args:?}");
        assert!(!args.iter().any(|a| a == "-s"), "args: {args:?}");
    }

    #[test]
    fn gsr_args_x264_uses_cpu_encoder_and_h264() {
        let settings = AppSettings {
            encoder: Encoder::X264,
            ..AppSettings::default()
        };
        let args = build_gsr_args(
            &settings,
            Path::new("/tmp/trophy/.incoming"),
            "desktop.monitor",
            "mic",
        );

        assert!(has_flag_pair(&args, "-encoder", "cpu"), "args: {args:?}");
        assert!(has_flag_pair(&args, "-k", "h264"), "args: {args:?}");
        assert!(!args.iter().any(|a| a == "x264"), "args: {args:?}");
    }

    #[test]
    fn gsr_args_includes_size_for_720p_and_1080p() {
        let mut settings = AppSettings {
            resolution: Resolution::Res720p,
            ..AppSettings::default()
        };
        let args_720 = build_gsr_args(
            &settings,
            Path::new("/tmp/trophy/.incoming"),
            "desktop.monitor",
            "mic",
        );
        assert!(
            has_flag_pair(&args_720, "-s", "1280x720"),
            "args: {args_720:?}"
        );

        settings.resolution = Resolution::Res1080p;
        let args_1080 = build_gsr_args(
            &settings,
            Path::new("/tmp/trophy/.incoming"),
            "desktop.monitor",
            "mic",
        );
        assert!(
            has_flag_pair(&args_1080, "-s", "1920x1080"),
            "args: {args_1080:?}"
        );
    }

    #[test]
    fn gsr_args_single_track_when_separation_disabled() {
        let settings = AppSettings {
            separate_audio_tracks: false,
            ..AppSettings::default()
        };
        let args = build_gsr_args(
            &settings,
            Path::new("/tmp/trophy/.incoming"),
            "desktop.monitor",
            "mic",
        );

        let audio_flags = args.iter().filter(|a| a.as_str() == "-a").count();
        assert_eq!(audio_flags, 1, "args: {args:?}");
    }

    #[test]
    fn format_default_sink_monitor_appends_monitor_once() {
        assert_eq!(
            format_default_sink_monitor("alsa_output.pci.analog-stereo\n"),
            "alsa_output.pci.analog-stereo.monitor"
        );
        assert_eq!(
            format_default_sink_monitor("alsa_output.pci.analog-stereo.monitor"),
            "alsa_output.pci.analog-stereo.monitor"
        );
    }

    #[test]
    fn supervisor_sends_sigusr1_only_to_child_pid_and_stops_cleanly() {
        let dir = TempDir::new().expect("tempdir");
        let marker = dir.path().join("usr1_received");
        let script = format!(
            "trap 'touch \"{}\" ; exit 0' USR1; while :; do sleep 0.05; done",
            marker.display()
        );

        let mut supervisor = GsrSupervisor::with_program("sh");
        supervisor
            .spawn_with_args(&["-c".to_string(), script])
            .expect("spawn sh child");
        assert!(supervisor.is_running());

        // Give the shell child a brief moment to install its USR1 trap.
        thread::sleep(Duration::from_millis(50));
        supervisor.save_replay().expect("send SIGUSR1 to child");

        let deadline = Instant::now() + Duration::from_secs(2);
        while !marker.exists() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        assert!(marker.exists(), "expected child process to handle SIGUSR1");

        supervisor.stop().expect("stop supervisor");
        assert!(!supervisor.is_running());
    }

    #[test]
    fn supervisor_records_error_when_child_exits_nonzero() {
        let mut supervisor = GsrSupervisor::with_program("sh");
        supervisor
            .spawn_with_args(&["-c".to_string(), "echo 'bad flag' >&2; exit 2".to_string()])
            .expect("spawn failing sh");

        let deadline = Instant::now() + Duration::from_secs(2);
        while supervisor.is_running() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }

        assert!(!supervisor.is_running());
        let err = supervisor
            .last_error()
            .expect("expected last_error after non-zero exit");
        assert!(err.contains("bad flag"), "last_error: {err}");
        assert!(supervisor.save_replay().is_err());
    }
}
