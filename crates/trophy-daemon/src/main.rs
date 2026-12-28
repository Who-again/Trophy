use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use trophy_core::ipc::{decode_line, encode_line, DaemonRequest, DaemonResponse};
use trophy_core::paths;
use trophy_daemon::server;

#[derive(Debug, Parser)]
#[command(name = "trophy", version, about = "Trophy game-clipping daemon and CLI")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Run the Trophy background daemon.
    Daemon,
    /// Save the current replay buffer as a clip.
    Clip,
    /// Toggle replay buffer recording on or off.
    Toggle,
    /// Show the current Trophy daemon status.
    Status,
    /// Open the Trophy desktop UI.
    Open,
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let trophy_paths = paths::default_paths();

    match cli.command {
        Commands::Daemon => server::run_daemon(trophy_paths).await,
        Commands::Clip => send_simple_command(&trophy_paths, DaemonRequest::SaveClip).await,
        Commands::Toggle => send_simple_command(&trophy_paths, DaemonRequest::ToggleReplay).await,
        Commands::Status => print_status(&trophy_paths).await,
        Commands::Open => send_simple_command(&trophy_paths, DaemonRequest::OpenUi).await,
    }
}

async fn send_simple_command(trophy_paths: &paths::TrophyPaths, req: DaemonRequest) -> Result<()> {
    match send_request(trophy_paths, &req).await? {
        DaemonResponse::Ok => Ok(()),
        DaemonResponse::Status(_) => Ok(()),
        DaemonResponse::Error(msg) => bail!("{msg}"),
    }
}

async fn print_status(trophy_paths: &paths::TrophyPaths) -> Result<()> {
    match send_request(trophy_paths, &DaemonRequest::GetStatus).await? {
        DaemonResponse::Status(status) => {
            println!(
                "Replay: {}",
                if status.replay_active {
                    "active"
                } else {
                    "inactive"
                }
            );
            println!("Length: {}s", status.replay_length_secs);
            println!("Encoder: {}", status.encoder.as_str());
            println!(
                "Audio: {} ({})",
                status.audio_codec,
                if status.separate_audio_tracks {
                    "dual-track"
                } else {
                    "single-track"
                }
            );
            println!("Save keybind: {}", status.save_clip_keybind);
            println!("Toggle keybind: {}", status.toggle_replay_keybind);
            println!("Compressing: {}", status.compressing_count);
            if !status.missing_deps.is_empty() {
                println!("Missing deps: {}", status.missing_deps.join(", "));
            }
            if let Some(err) = status.last_error {
                println!("Last error: {err}");
            }
            Ok(())
        }
        DaemonResponse::Error(msg) => bail!("{msg}"),
        DaemonResponse::Ok => bail!("unexpected empty response for status request"),
    }
}

async fn send_request(
    trophy_paths: &paths::TrophyPaths,
    req: &DaemonRequest,
) -> Result<DaemonResponse> {
    let sock_path = trophy_paths.socket_path();
    let stream = UnixStream::connect(&sock_path).await.with_context(|| {
        format!(
            "cannot connect to trophy daemon at {} (is `trophy daemon` running?)",
            sock_path.display()
        )
    })?;

    let (read_half, mut write_half) = stream.into_split();
    let encoded = format!("{}\n", encode_line(req)?);
    write_half
        .write_all(encoded.as_bytes())
        .await
        .context("failed to send request to trophy daemon")?;
    write_half.flush().await?;

    let mut reader = BufReader::new(read_half);
    let mut line = String::new();
    let n = reader
        .read_line(&mut line)
        .await
        .context("failed to read response from trophy daemon")?;
    if n == 0 {
        bail!("trophy daemon closed connection without responding");
    }
    decode_line(&line)
}
