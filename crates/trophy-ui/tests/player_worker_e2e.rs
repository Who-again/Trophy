use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use tempfile::TempDir;
use trophy_ui::player_client::PlayerClient;

fn generate_test_mkv(dir: &TempDir, name: &str, size: &str, duration: &str) -> std::path::PathBuf {
    let path = dir.path().join(name);
    let status = Command::new("ffmpeg")
        .args([
            "-nostdin",
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            &format!("testsrc=duration={duration}:size={size}:rate=30"),
            "-f",
            "lavfi",
            "-i",
            &format!("sine=frequency=440:duration={duration}"),
            "-f",
            "lavfi",
            "-i",
            &format!("sine=frequency=880:duration={duration}"),
            "-map",
            "0:v:0",
            "-map",
            "1:a:0",
            "-map",
            "2:a:0",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "libopus",
            "-f",
            "matroska",
        ])
        .arg(&path)
        .stdin(Stdio::null())
        .status()
        .expect("run ffmpeg");
    assert!(status.success(), "ffmpeg failed generating {name}");
    path
}

fn process_is_alive(pid: u32) -> bool {
    let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
    rc == 0 || std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
}

fn wait_for_frame(client: &PlayerClient, expected_w: u32, expected_h: u32, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        let (frame, state) = client.take_latest_frame_and_snapshot();
        if let Some(err) = state.error {
            panic!("player worker reported error: {err}");
        }
        if let Some(frame) = frame {
            if frame.width == expected_w && frame.height == expected_h {
                return;
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("timed out waiting for {expected_w}x{expected_h} frame from player worker");
}

#[test]
fn player_worker_e2e_open_play_seek_switch_and_reclaim() {
    let exe = Path::new(env!("CARGO_BIN_EXE_trophy-ui"));
    let dir = TempDir::new().expect("tempdir");
    let clip_a = generate_test_mkv(&dir, "clip_a.mkv", "320x180", "2");
    let clip_b = generate_test_mkv(&dir, "clip_b.mkv", "426x240", "2");

    let client = PlayerClient::open_with_exe(exe, &clip_a, 2).expect("spawn worker");
    let worker_pid = client.worker_pid();
    assert!(process_is_alive(worker_pid));

    // Receive preroll frame over shared memory.
    wait_for_frame(&client, 320, 180, Duration::from_secs(10));
    let shm_a = client.last_shm_path();

    // Play, verify advancing position, seek, and pause.
    client.play();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut advanced = false;
    while Instant::now() < deadline {
        let (_, st) = client.take_latest_frame_and_snapshot();
        if st.position_secs > 0.15 {
            advanced = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(advanced, "expected playback position to advance");

    client.seek(0.8);
    std::thread::sleep(Duration::from_millis(120));
    client.pause();
    let st_paused = client.snapshot();
    assert!(!st_paused.playing);

    // Switch to clip B at a different resolution using the same live worker.
    client
        .switch_clip(&clip_b, 2, None, None, false, 1.0, false, 0.8, false)
        .expect("switch clip");
    assert_eq!(client.worker_pid(), worker_pid);
    wait_for_frame(&client, 426, 240, Duration::from_secs(10));
    let shm_b = client.last_shm_path();

    // Dropping PlayerClient terminates the worker process and cleans up shm files.
    drop(client);
    let exit_deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < exit_deadline && process_is_alive(worker_pid) {
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(
        !process_is_alive(worker_pid),
        "expected player worker PID {worker_pid} to exit after drop"
    );

    if let Some(p) = shm_a {
        assert!(!p.exists(), "expected shm file {} to be removed", p.display());
    }
    if let Some(p) = shm_b {
        assert!(!p.exists(), "expected shm file {} to be removed", p.display());
    }
}
