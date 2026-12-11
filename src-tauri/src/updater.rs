use std::{process::Command, time::Duration};

use serde::Serialize;
#[cfg(target_os = "linux")]
use tauri::utils::{config::BundleType, platform::bundle_type};
use tauri::{AppHandle, State, ipc::Channel};
use tauri_plugin_updater::{Update, UpdaterExt};
use tokio::sync::Mutex;

use crate::{App, army::Failure, ide};

const RELEASES: &str = "https://github.com/borma425/api-army-desktop/releases/tag/v";

#[derive(Default)]
pub struct Updates(Mutex<Option<Update>>);

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Available {
    version: String,
    can_install: bool,
    notes: Option<String>,
}

#[derive(Clone, Serialize)]
#[serde(tag = "event", rename_all = "camelCase")]
pub enum Progress {
    Downloading { received: usize, total: Option<u64> },
    Installing,
}

fn can_install() -> bool {
    #[cfg(target_os = "linux")]
    {
        matches!(bundle_type(), Some(BundleType::Deb)) || std::env::var_os("APPIMAGE").is_some()
    }
    #[cfg(not(target_os = "linux"))]
    {
        cfg!(any(windows, target_os = "macos"))
    }
}

#[tauri::command]
pub async fn check_update(
    handle: AppHandle,
    updates: State<'_, Updates>,
) -> Result<Option<Available>, Failure> {
    let mut pending = updates.0.lock().await;
    let updater = handle
        .updater_builder()
        .timeout(Duration::from_secs(12))
        .build()
        .map_err(|_| Failure::new("update_check_failed", 503))?;
    *pending = updater
        .check()
        .await
        .map_err(|_| Failure::new("update_check_failed", 503))?;
    Ok(pending.as_ref().map(|update| Available {
        version: update.version.clone(),
        can_install: can_install(),
        notes: update.body.clone(),
    }))
}

#[tauri::command]
pub async fn apply_update(
    handle: AppHandle,
    app: State<'_, App>,
    updates: State<'_, Updates>,
    version: String,
    progress: Channel<Progress>,
) -> Result<(), Failure> {
    if !can_install() {
        return Err(Failure::new("update_manual", 422));
    }
    let pending = updates.0.lock().await;
    let update = pending
        .as_ref()
        .filter(|update| update.version == version)
        .ok_or_else(|| Failure::new("update_check_failed", 409))?;
    let mut received = 0usize;
    let mut reported = 0usize;
    let bytes = update
        .download(
            |size, total| {
                received += size;
                if reported == 0
                    || received - reported >= 256 * 1024
                    || total == Some(received as u64)
                {
                    reported = received;
                    let _ = progress.send(Progress::Downloading { received, total });
                }
            },
            || {},
        )
        .await
        .map_err(|_| Failure::new("update_install_failed", 502))?;

    let _ = progress.send(Progress::Installing);
    {
        let mut session = app.session.lock().await;
        app.stop_integrations(&mut session)?;
    }
    update
        .install(bytes)
        .map_err(|_| Failure::new("update_install_failed", 502))?;
    handle.restart();
}

#[tauri::command]
pub async fn open_releases(updates: State<'_, Updates>, version: String) -> Result<(), Failure> {
    let release = updates
        .0
        .lock()
        .await
        .as_ref()
        .filter(|update| update.version == version)
        .map(|update| format!("{RELEASES}{}", update.version))
        .ok_or_else(|| Failure::new("update_check_failed", 409))?;
    #[cfg(target_os = "linux")]
    let mut command = Command::new("/usr/bin/xdg-open");
    #[cfg(target_os = "macos")]
    let mut command = Command::new("/usr/bin/open");
    #[cfg(windows)]
    let mut command = Command::new("explorer.exe");
    command.arg(release);
    ide::spawn(command, "update_open_failed")
}
