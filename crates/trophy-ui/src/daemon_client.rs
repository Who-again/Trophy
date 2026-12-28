use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::runtime::{Builder as RuntimeBuilder, Runtime};
use tokio::sync::mpsc::{self, Receiver};
use trophy_core::ipc::{decode_line, encode_line, DaemonEvent, DaemonRequest, DaemonResponse};
use trophy_core::paths::TrophyPaths;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const STARTUP_WAIT_TIMEOUT: Duration = Duration::from_secs(5);
const STARTUP_POLL_INTERVAL: Duration = Duration::from_millis(100);
const EVENT_CHANNEL_CAPACITY: usize = 128;

/// Async Unix-socket client for communicating with `trophy daemon`.
#[derive(Clone)]
pub struct DaemonClient {
    paths: TrophyPaths,
    runtime: Arc<Runtime>,
}

impl DaemonClient {
    /// Connects to an already-running daemon without spawning one.
    pub fn connect(paths: &TrophyPaths) -> Result<Self> {
        let runtime = build_runtime()?;
        let client = Self {
            paths: paths.clone(),
            runtime: Arc::new(runtime),
        };
        let _ = client.send(DaemonRequest::GetStatus)?;
        Ok(client)
    }

    /// Connects to the running daemon, spawning `trophy daemon` detached if the socket is absent.
    pub fn ensure_running_and_connect(paths: &TrophyPaths) -> Result<Self> {
        let runtime = build_runtime()?;
        let client = Self {
            paths: paths.clone(),
            runtime: Arc::new(runtime),
        };

        if client.send(DaemonRequest::GetStatus).is_ok() {
            return Ok(client);
        }

        spawn_daemon_detached()?;

        let deadline = Instant::now() + STARTUP_WAIT_TIMEOUT;
        let mut last_err = None;
        while Instant::now() < deadline {
            match client.send(DaemonRequest::GetStatus) {
                Ok(_) => return Ok(client),
                Err(err) => {
                    last_err = Some(err);
                    thread::sleep(STARTUP_POLL_INTERVAL);
                }
            }
        }

        let detail = last_err
            .map(|err| format!(": {err:#}"))
            .unwrap_or_default();
        bail!(
            "timed out waiting for trophy daemon socket at {}{}",
            paths.socket_path().display(),
            detail
        );
    }

    /// Sends one typed request and waits for the daemon's single-line JSON reply.
    pub fn send(&self, req: DaemonRequest) -> Result<DaemonResponse> {
        let sock_path = self.paths.socket_path();
        self.runtime.block_on(async move {
            tokio::time::timeout(REQUEST_TIMEOUT, send_request_async(&sock_path, &req))
                .await
                .with_context(|| format!("timed out waiting for daemon reply on {}", sock_path.display()))?
        })
    }

    /// Opens a dedicated subscribed Unix-socket stream and forwards daemon events onto a channel.
    pub fn subscribe_events(&self) -> Result<Receiver<DaemonEvent>> {
        let sock_path = self.paths.socket_path();
        let reader = self.runtime.block_on(async move {
            tokio::time::timeout(REQUEST_TIMEOUT, open_event_stream(&sock_path))
                .await
                .with_context(|| {
                    format!(
                        "timed out subscribing to daemon events on {}",
                        sock_path.display()
                    )
                })?
        })?;

        let (tx, rx) = mpsc::channel(EVENT_CHANNEL_CAPACITY);
        self.runtime.spawn(async move {
            let mut reader = reader;
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => match decode_line::<DaemonEvent>(&line) {
                        Ok(event) => {
                            if tx.send(event).await.is_err() {
                                break;
                            }
                        }
                        Err(err) => {
                            eprintln!("trophy-ui: ignoring malformed daemon event: {err}");
                        }
                    },
                }
            }
        });

        Ok(rx)
    }

    pub fn socket_path(&self) -> PathBuf {
        self.paths.socket_path()
    }
}

fn build_runtime() -> Result<Runtime> {
    RuntimeBuilder::new_multi_thread()
        .worker_threads(2)
        .thread_name("trophy-ui-ipc")
        .enable_all()
        .build()
        .context("failed to initialize IPC tokio runtime")
}

async fn send_request_async(sock_path: &std::path::Path, req: &DaemonRequest) -> Result<DaemonResponse> {
    let stream = UnixStream::connect(sock_path).await.with_context(|| {
        format!(
            "cannot connect to trophy daemon at {}",
            sock_path.display()
        )
    })?;
    let (read_half, mut write_half) = stream.into_split();
    let encoded = format!("{}\n", encode_line(req)?);
    write_half
        .write_all(encoded.as_bytes())
        .await
        .context("failed to write request to trophy daemon")?;
    write_half.flush().await?;

    let mut reader = BufReader::new(read_half);
    let mut line = String::new();
    let bytes = reader
        .read_line(&mut line)
        .await
        .context("failed to read response from trophy daemon")?;
    if bytes == 0 {
        bail!("trophy daemon closed connection without responding");
    }
    decode_line(&line)
}

async fn open_event_stream(
    sock_path: &std::path::Path,
) -> Result<BufReader<tokio::net::unix::OwnedReadHalf>> {
    let stream = UnixStream::connect(sock_path).await.with_context(|| {
        format!(
            "cannot connect to trophy daemon event stream at {}",
            sock_path.display()
        )
    })?;
    let (read_half, mut write_half) = stream.into_split();
    let encoded = format!("{}\n", encode_line(&DaemonRequest::SubscribeEvents)?);
    write_half
        .write_all(encoded.as_bytes())
        .await
        .context("failed to send SubscribeEvents to trophy daemon")?;
    write_half.flush().await?;

    let mut reader = BufReader::new(read_half);
    let mut ack_line = String::new();
    let bytes = reader
        .read_line(&mut ack_line)
        .await
        .context("failed to read SubscribeEvents acknowledgement")?;
    if bytes == 0 {
        bail!("trophy daemon closed event stream before acknowledging");
    }
    match decode_line::<DaemonResponse>(&ack_line)? {
        DaemonResponse::Ok => Ok(reader),
        DaemonResponse::Error(msg) => bail!("daemon rejected event subscription: {msg}"),
        DaemonResponse::Status(_) => bail!("unexpected status reply to SubscribeEvents"),
    }
}

fn resolve_daemon_executable(
    appimage_env: Option<&std::ffi::OsStr>,
    current_exe: Option<PathBuf>,
) -> PathBuf {
    if let Some(appimage) = appimage_env.filter(|v| !v.is_empty()) {
        return PathBuf::from(appimage);
    }
    let sibling = current_exe.and_then(|exe| {
        let candidate = exe.parent()?.join("trophy");
        candidate.is_file().then_some(candidate)
    });
    sibling.unwrap_or_else(|| PathBuf::from("trophy"))
}

fn spawn_daemon_detached() -> Result<()> {
    let program = resolve_daemon_executable(
        std::env::var_os("APPIMAGE").as_deref(),
        std::env::current_exe().ok(),
    );

    let mut cmd = Command::new(&program);
    cmd.arg("daemon")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // SAFETY: `setsid()` is async-signal-safe and detaches `trophy daemon` so closing the UI leaves it alive.
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }

    let mut child = cmd
        .spawn()
        .with_context(|| format!("failed to launch `{}` daemon", program.display()))?;
    thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;
    use tokio::net::UnixListener;
    use trophy_core::ipc::DaemonStatus;
    use trophy_core::models::Encoder;

    fn sample_status() -> DaemonStatus {
        DaemonStatus {
            replay_active: true,
            replay_length_secs: 30,
            encoder: Encoder::NvencHevc,
            separate_audio_tracks: true,
            audio_codec: "opus".to_string(),
            save_clip_keybind: "Alt+F10".to_string(),
            toggle_replay_keybind: "Ctrl+Shift+F9".to_string(),
            last_error: None,
            missing_deps: vec![],
            compressing_count: 0,
        }
    }

    #[test]
    fn connect_send_and_subscribe_events_round_trip() {
        let dir = TempDir::new().unwrap();
        let paths = TrophyPaths {
            runtime_dir: dir.path().to_path_buf(),
            data_dir: dir.path().join("data"),
        };

        let server_rt = build_runtime().unwrap();
        let sock_path = paths.socket_path();
        let listener = {
            let _guard = server_rt.enter();
            UnixListener::bind(&sock_path).unwrap()
        };
        let server_handle = server_rt.spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let (read_half, mut write_half) = stream.into_split();
                    let mut reader = BufReader::new(read_half);
                    let mut line = String::new();
                    if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
                        return;
                    }
                    let req: DaemonRequest = decode_line(&line).unwrap();
                    match req {
                        DaemonRequest::GetStatus => {
                            let resp = format!(
                                "{}\n",
                                encode_line(&DaemonResponse::Status(sample_status())).unwrap()
                            );
                            let _ = write_half.write_all(resp.as_bytes()).await;
                        }
                        DaemonRequest::SubscribeEvents => {
                            let ok = format!("{}\n", encode_line(&DaemonResponse::Ok).unwrap());
                            let _ = write_half.write_all(ok.as_bytes()).await;
                            let ev = format!(
                                "{}\n",
                                encode_line(&DaemonEvent::ClipCreated { clip_id: 7 }).unwrap()
                            );
                            let _ = write_half.write_all(ev.as_bytes()).await;
                            let _ = write_half.flush().await;
                        }
                        _ => {
                            let ok = format!("{}\n", encode_line(&DaemonResponse::Ok).unwrap());
                            let _ = write_half.write_all(ok.as_bytes()).await;
                        }
                    }
                });
            }
        });

        let client = DaemonClient::connect(&paths).expect("should connect to mock daemon");
        let resp = client.send(DaemonRequest::GetStatus).unwrap();
        assert_eq!(resp, DaemonResponse::Status(sample_status()));

        let mut rx = client.subscribe_events().unwrap();
        let event = rx
            .blocking_recv()
            .expect("should receive subscribed ClipCreated event");
        assert_eq!(event, DaemonEvent::ClipCreated { clip_id: 7 });

        server_handle.abort();
    }

    #[test]
    fn resolve_daemon_executable_prefers_non_empty_appimage() {
        use std::ffi::OsStr;

        let dir = TempDir::new().expect("tempdir");
        let ui_exe = dir.path().join("trophy-ui");
        let sibling_daemon = dir.path().join("trophy");
        std::fs::write(&sibling_daemon, b"").expect("create sibling daemon");

        let appimage = OsStr::new("/home/user/Applications/Trophy.AppImage");
        let empty = OsStr::new("");

        assert_eq!(
            resolve_daemon_executable(Some(appimage), Some(ui_exe.clone())),
            PathBuf::from(appimage)
        );
        assert_eq!(
            resolve_daemon_executable(Some(empty), Some(ui_exe)),
            sibling_daemon
        );
        assert_eq!(
            resolve_daemon_executable(None, Some(PathBuf::from("/nonexistent/trophy-ui"))),
            PathBuf::from("trophy")
        );
    }
}
