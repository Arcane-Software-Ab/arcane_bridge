//! In-app updates via tauri-plugin-updater (GitHub Releases JSON).
//! Release builds download, install, and restart on boot and every hour.
//! A dev run only checks. The tray can still install if the automatic install fails.

use std::sync::Mutex;
use std::time::Duration;

use tauri::AppHandle;

#[cfg(desktop)]
use tauri_plugin_updater::UpdaterExt;

const AUTO_UPDATE_INTERVAL: Duration = Duration::from_secs(60 * 60);

static PENDING_VERSION: Mutex<Option<String>> = Mutex::new(None);

pub fn pending_version() -> Option<String> {
    PENDING_VERSION.lock().ok().and_then(|pending| pending.clone())
}

fn set_pending(app: &AppHandle, version: Option<String>) {
    if let Ok(mut pending) = PENDING_VERSION.lock() {
        *pending = version;
    }
    let app = app.clone();
    let _ = app.clone().run_on_main_thread(move || crate::refresh_tray(&app));
}

#[cfg(desktop)]
pub async fn check_for_update(app: &AppHandle) -> Result<(), String> {
    let updater = app.updater().map_err(|error| error.to_string())?;
    let found = updater.check().await.map_err(|error| error.to_string())?;
    match found {
        Some(update) => {
            eprintln!("[arcane-bridge] update available: v{}", update.version);
            set_pending(app, Some(update.version));
        }
        None => set_pending(app, None),
    }
    Ok(())
}

#[cfg(desktop)]
pub async fn install_pending(app: &AppHandle) -> Result<(), String> {
    let updater = app.updater().map_err(|error| error.to_string())?;
    let Some(update) = updater.check().await.map_err(|error| error.to_string())? else {
        set_pending(app, None);
        return Ok(());
    };

    eprintln!("[arcane-bridge] update: downloading v{}", update.version);
    update
        .download_and_install(
            |chunk_len, content_len| {
                if let Some(total) = content_len {
                    eprintln!("[arcane-bridge] update: {chunk_len}/{total} bytes");
                }
            },
            || {
                eprintln!("[arcane-bridge] update: install complete, restarting…");
            },
        )
        .await
        .map_err(|error| error.to_string())?;

    app.restart();
}

/// Boot check, then once per hour. Release builds install and restart when one is found.
#[cfg(desktop)]
pub fn spawn_auto_updater(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        loop {
            if let Err(error) = check_for_update(&app).await {
                eprintln!("[arcane-bridge] auto-update: {error}");
            } else if !cfg!(debug_assertions) && pending_version().is_some() {
                if let Err(error) = install_pending(&app).await {
                    eprintln!("[arcane-bridge] auto-update: {error}");
                }
            }
            tokio::time::sleep(AUTO_UPDATE_INTERVAL).await;
        }
    });
}

#[cfg(not(desktop))]
pub async fn check_for_update(_app: &AppHandle) -> Result<(), String> {
    Ok(())
}

#[cfg(not(desktop))]
pub async fn install_pending(_app: &AppHandle) -> Result<(), String> {
    Err("Updates are not available on this platform.".into())
}

#[cfg(not(desktop))]
pub fn spawn_auto_updater(_app: AppHandle) {}
