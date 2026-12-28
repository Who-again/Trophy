pub mod ingest;
pub mod jobs;
pub mod keybinds;
pub mod preflight;
pub mod recorder;
pub mod server;
pub mod tray;

pub use ingest::{
    ingest_clip_file, notify_clip_save_failed, notify_clip_saved, recover_incoming_clips,
    wait_for_new_complete_mkv, IncomingRecoveryReport,
};
pub use jobs::{recover_interrupted_jobs, spawn_job_worker, JobCommand, JobHandle};
pub use keybinds::{spawn_reload_listener, KeybindManager};
pub use preflight::{run_preflight, PreflightReport};
pub use recorder::{build_gsr_args, GsrSupervisor};
pub use server::run_daemon;
pub use tray::{spawn_tray, TrayAction, TrophyTray};
