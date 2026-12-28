use anyhow::{Context, Result};
use ksni::TrayMethods;
use tokio::sync::{mpsc, watch};
use trophy_core::ipc::DaemonStatus;

/// Actions emitted by the system tray icon and context menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    OpenUi,
    ToggleReplay,
    SaveClip,
    Quit,
}

/// KDE/freedesktop StatusNotifierItem implementation for Trophy.
pub struct TrophyTray {
    status: DaemonStatus,
    action_tx: mpsc::UnboundedSender<TrayAction>,
}

impl TrophyTray {
    pub fn new(status: DaemonStatus, action_tx: mpsc::UnboundedSender<TrayAction>) -> Self {
        Self { status, action_tx }
    }
}

impl ksni::Tray for TrophyTray {
    fn id(&self) -> String {
        "trophy".to_string()
    }

    fn category(&self) -> ksni::Category {
        ksni::Category::ApplicationStatus
    }

    fn title(&self) -> String {
        "Trophy".to_string()
    }

    fn status(&self) -> ksni::Status {
        if self.status.last_error.is_some() || !self.status.missing_deps.is_empty() {
            ksni::Status::NeedsAttention
        } else {
            ksni::Status::Active
        }
    }

    fn icon_name(&self) -> String {
        if self.status.replay_active {
            "media-record".to_string()
        } else {
            "camera-video".to_string()
        }
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        let title = if self.status.replay_active {
            "Trophy — Replay Active"
        } else {
            "Trophy — Idle"
        };
        let description = if !self.status.missing_deps.is_empty() {
            format!("Missing dependencies: {}", self.status.missing_deps.join(", "))
        } else if let Some(err) = &self.status.last_error {
            err.clone()
        } else {
            format!("Replay buffer: {}s", self.status.replay_length_secs)
        };

        ksni::ToolTip {
            icon_name: self.icon_name(),
            icon_pixmap: Vec::new(),
            title: title.to_string(),
            description,
        }
    }

    fn activate(&mut self, _x: i32, _y: i32, _xdg_token: Option<String>) {
        let _ = self.action_tx.send(TrayAction::OpenUi);
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::{MenuItem, StandardItem};

        let toggle_label = if self.status.replay_active {
            "Stop Replay"
        } else {
            "Start Replay"
        };
        let toggle_icon = if self.status.replay_active {
            "media-playback-stop"
        } else {
            "media-record"
        };

        vec![
            StandardItem {
                label: "Open Trophy".to_string(),
                icon_name: "window-new".to_string(),
                activate: Box::new(|this: &mut Self, _| {
                    let _ = this.action_tx.send(TrayAction::OpenUi);
                }),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: toggle_label.to_string(),
                icon_name: toggle_icon.to_string(),
                activate: Box::new(|this: &mut Self, _| {
                    let _ = this.action_tx.send(TrayAction::ToggleReplay);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: format!("Save Last {}s", self.status.replay_length_secs),
                icon_name: "document-save".to_string(),
                enabled: self.status.replay_active,
                activate: Box::new(|this: &mut Self, _| {
                    let _ = this.action_tx.send(TrayAction::SaveClip);
                }),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Quit Trophy".to_string(),
                icon_name: "application-exit".to_string(),
                activate: Box::new(|this: &mut Self, _| {
                    let _ = this.action_tx.send(TrayAction::Quit);
                }),
                ..Default::default()
            }
            .into(),
        ]
    }
}

/// Spawns the Trophy StatusNotifierItem tray and keeps it synced with `status_rx`.
pub async fn spawn_tray(
    mut status_rx: watch::Receiver<DaemonStatus>,
    action_tx: mpsc::UnboundedSender<TrayAction>,
) -> Result<ksni::Handle<TrophyTray>> {
    let initial = status_rx.borrow_and_update().clone();
    let tray = TrophyTray::new(initial, action_tx);
    let handle = tray
        .assume_sni_available(true)
        .spawn()
        .await
        .context("failed to register StatusNotifierItem tray")?;

    let update_handle = handle.clone();
    tokio::spawn(async move {
        while status_rx.changed().await.is_ok() {
            if update_handle.is_stopped() {
                break;
            }
            let next_status = status_rx.borrow_and_update().clone();
            if update_handle
                .update(|tray: &mut TrophyTray| {
                    tray.status = next_status;
                })
                .await
                .is_none()
            {
                break;
            }
        }
    });

    Ok(handle)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ksni::Tray;
    use trophy_core::models::Encoder;

    fn sample_status(replay_active: bool) -> DaemonStatus {
        DaemonStatus {
            replay_active,
            replay_length_secs: 45,
            encoder: Encoder::NvencHevc,
            separate_audio_tracks: true,
            audio_codec: "opus".to_string(),
            save_clip_keybind: "Alt+F10".to_string(),
            toggle_replay_keybind: "Ctrl+Shift+F9".to_string(),
            last_error: None,
            missing_deps: Vec::new(),
            compressing_count: 0,
        }
    }

    #[test]
    fn tray_activate_opens_ui_and_menu_reflects_state() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut tray = TrophyTray::new(sample_status(true), tx);

        tray.activate(0, 0, None);
        assert_eq!(rx.try_recv().ok(), Some(TrayAction::OpenUi));

        let labels: Vec<String> = tray
            .menu()
            .into_iter()
            .filter_map(|item| match item {
                ksni::MenuItem::Standard(std_item) => Some(std_item.label),
                _ => None,
            })
            .collect();
        assert_eq!(
            labels,
            vec!["Open Trophy", "Stop Replay", "Save Last 45s", "Quit Trophy"]
        );

        tray.status.replay_active = false;
        let idle_labels: Vec<(String, bool)> = tray
            .menu()
            .into_iter()
            .filter_map(|item| match item {
                ksni::MenuItem::Standard(std_item) => Some((std_item.label, std_item.enabled)),
                _ => None,
            })
            .collect();
        assert_eq!(idle_labels[1], ("Start Replay".to_string(), true));
        assert_eq!(idle_labels[2], ("Save Last 45s".to_string(), false));
    }
}
