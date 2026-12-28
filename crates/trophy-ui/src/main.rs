use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use anyhow::{Context, Result};
use gpui::{
    prelude::*, px, size, App, Bounds, Pixels, SharedString, TitlebarOptions,
    WindowBackgroundAppearance, WindowBounds, WindowOptions,
};
use trophy_core::db::Database;
use trophy_core::ipc::{DaemonRequest, DaemonResponse};
use trophy_core::paths;
use trophy_ui::app::{clear_open_clip_on_close, default_daemon_status, TrophyApp};
use trophy_ui::daemon_client::DaemonClient;

const DEFAULT_WINDOW_WIDTH: f32 = 1440.0;
const DEFAULT_WINDOW_HEIGHT: f32 = 860.0;
const MIN_WINDOW_WIDTH: f32 = 960.0;
const MIN_WINDOW_HEIGHT: f32 = 600.0;

fn build_window_options(bounds: Bounds<Pixels>) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some(SharedString::from("Trophy")),
            appears_transparent: false,
            ..Default::default()
        }),
        window_background: WindowBackgroundAppearance::Opaque,
        app_id: Some("trophy".to_string()),
        window_min_size: Some(size(px(MIN_WINDOW_WIDTH), px(MIN_WINDOW_HEIGHT))),
        // Trophy is a video player and only redraws on demand (incoming video frames or UI input);
        // do not let GPUI's power-saver/inactive/thermal throttles cap video playback to 30/60 FPS.
        inactive_frame_interval: None,
        low_power_frame_interval: None,
        thermal_frame_interval: None,
        ..Default::default()
    }
}

fn main() -> Result<()> {
    if std::env::args().nth(1).as_deref() == Some("--player-worker") {
        return trophy_ui::player_worker::run_worker_main();
    }

    let trophy_paths = paths::default_paths();
    let db = Arc::new(
        Database::open(&trophy_paths.db_path()).with_context(|| {
            format!(
                "failed to open Trophy database at {}",
                trophy_paths.db_path().display()
            )
        })?,
    );
    let settings = db.load_settings().unwrap_or_default();

    let (daemon, initial_status, initial_error) =
        match DaemonClient::ensure_running_and_connect(&trophy_paths) {
            Ok(client) => match client.send(DaemonRequest::GetStatus) {
                Ok(DaemonResponse::Status(status)) => (Some(client), status, None),
                Ok(DaemonResponse::Error(err)) => (
                    Some(client),
                    default_daemon_status(&settings),
                    Some(format!("Daemon status error: {err}")),
                ),
                Ok(DaemonResponse::Ok) => (Some(client), default_daemon_status(&settings), None),
                Err(err) => (
                    Some(client),
                    default_daemon_status(&settings),
                    Some(format!("Failed to query daemon status: {err}")),
                ),
            },
            Err(err) => {
                let msg = format!("Could not start or connect to trophy daemon: {err:#}");
                eprintln!("trophy-ui: {msg}");
                (None, default_daemon_status(&settings), Some(msg))
            }
        };

    let cleanup_daemon = daemon.clone();
    let open_clip_active = Arc::new(AtomicBool::new(false));
    let open_clip_for_close = Arc::clone(&open_clip_active);
    gpui_platform::application().run(move |cx: &mut App| {
        let cleanup_on_quit = cleanup_daemon.clone();
        cx.on_window_closed(move |cx, _window_id| {
            if cx.windows().is_empty() {
                let _ = clear_open_clip_on_close(cleanup_on_quit.as_ref(), &open_clip_for_close);
                cx.quit();
            }
        })
        .detach();

        let bounds = Bounds::centered(
            None,
            size(px(DEFAULT_WINDOW_WIDTH), px(DEFAULT_WINDOW_HEIGHT)),
            cx,
        );
        let window_options = build_window_options(bounds);

        let db_for_window = Arc::clone(&db);
        let daemon_for_window = daemon.clone();
        let status_for_window = initial_status.clone();
        let error_for_window = initial_error.clone();

        let open_clip_for_window = Arc::clone(&open_clip_active);
        cx.open_window(window_options, move |window, cx| {
            let entity = cx.new(|cx| {
                let mut app = TrophyApp::new(
                    db_for_window,
                    daemon_for_window,
                    status_for_window,
                    error_for_window,
                    cx,
                );
                app.open_clip_active = open_clip_for_window;
                app
            });
            let root_focus = entity.read(cx).search_focus.clone();
            window.focus(&root_focus, cx);
            let entity_for_close = entity.downgrade();
            window.on_window_should_close(cx, move |window, cx| {
                let _ = entity_for_close.update(cx, |app, _cx| {
                    app.cleanup_for_window_close(window);
                });
                true
            });
            entity
        })
        .detach_and_log_err(cx);

        cx.activate(true);
    });

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_options_disable_frame_rate_throttling() {
        let bounds = Bounds::new(
            gpui::point(px(0.0), px(0.0)),
            size(px(DEFAULT_WINDOW_WIDTH), px(DEFAULT_WINDOW_HEIGHT)),
        );
        let opts = build_window_options(bounds);
        assert!(opts.inactive_frame_interval.is_none());
        assert!(opts.low_power_frame_interval.is_none());
        assert!(opts.thermal_frame_interval.is_none());
    }
}
