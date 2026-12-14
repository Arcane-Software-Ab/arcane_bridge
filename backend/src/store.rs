//! Arcane Store window. Catalog and delete talk to the API. Install is applied in the monitor.

use std::path::PathBuf;
use std::process::Command;

use serde::Deserialize;
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindowBuilder};

use crate::auth;
use crate::hub_runtime::HubControl;

const API_BASE_URL: &str = "https://scribe.arcanemonitor.com";
const STORE_LABEL: &str = "bridge-store";
const DOWNLOADS_URL: &str = "https://arcanemonitor.com/dashboard#downloads";

#[derive(Deserialize)]
struct ErrorPayload {
    error: Option<String>,
    message: Option<String>,
    #[serde(rename = "statusMessage")]
    status_message: Option<String>,
}

async fn error_message(response: reqwest::Response) -> String {
    let status = response.status();
    response
        .json::<ErrorPayload>()
        .await
        .ok()
        .and_then(|payload| payload.error.or(payload.message).or(payload.status_message))
        .unwrap_or_else(|| format!("Request failed: {status}"))
}

fn window_size(app: &AppHandle) -> (f64, f64) {
    let Some(monitor) = app.primary_monitor().ok().flatten() else {
        return (1100.0, 760.0);
    };
    let size = monitor.size();
    let scale = monitor.scale_factor().max(1.0);
    let width = (size.width as f64 / scale) * 0.6;
    let height = (size.height as f64 / scale) * 0.75;
    (width.max(880.0), height.max(640.0))
}

fn open_site_url(url: &str) -> Result<(), String> {
    if !url.starts_with("https://arcanemonitor.com/") && url != "https://arcanemonitor.com" {
        return Err("That link is not on arcanemonitor.com".to_string());
    }
    open_external_url(url)
}

fn open_external_url(url: &str) -> Result<(), String> {
    if !url.starts_with("https://") {
        return Err("Refusing to open a non-https link".to_string());
    }
    let mut command = {
        #[cfg(target_os = "macos")]
        {
            let mut command = std::process::Command::new("open");
            command.arg(url);
            command
        }
        #[cfg(target_os = "windows")]
        {
            let mut command = std::process::Command::new("cmd");
            command.args(["/C", "start", "", url]);
            command
        }
        #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
        {
            let mut command = std::process::Command::new("xdg-open");
            command.arg(url);
            command
        }
    };
    command
        .spawn()
        .map(|_| ())
        .map_err(|error| format!("Could not open the site: {error}"))
}

#[tauri::command]
pub fn store_open_site(url: String) -> Result<(), String> {
    open_site_url(url.trim())
}

pub fn open_store(app: &AppHandle, category: &str) -> Result<(), String> {
    let page = if category == "news" || category == "templates" || category == "home" {
        category
    } else {
        "home"
    };
    if let Some(window) = app.get_webview_window(STORE_LABEL) {
        reveal_store(&window)?;
        if !page.is_empty() {
            let _ = window.emit("store-category", page);
        }
        return Ok(());
    }

    let (width, height) = window_size(app);
    let url = if page.is_empty() {
        "store.html".to_string()
    } else {
        format!("store.html?category={page}")
    };
    let window = WebviewWindowBuilder::new(app, STORE_LABEL, WebviewUrl::App(url.into()))
        .title("Arcane Store")
        .inner_size(width, height)
        .min_inner_size(880.0, 640.0)
        .decorations(false)
        .transparent(true)
        .center()
        .focused(true)
        .visible(true)
        .build()
        .map_err(|error| format!("create store window: {error}"))?;
    reveal_store(&window)?;
    let later = window.clone();
    let _ = app.clone().run_on_main_thread(move || {
        let _ = reveal_store(&later);
    });
    Ok(())
}

fn reveal_store(window: &tauri::WebviewWindow) -> Result<(), String> {
    let _ = window.unminimize();
    window.show().map_err(|error| error.to_string())?;
    window.set_focus().map_err(|error| error.to_string())?;
    Ok(())
}

#[tauri::command]
pub fn store_close(app: AppHandle) {
    if let Some(window) = app.get_webview_window(STORE_LABEL) {
        let _ = window.close();
    }
}

#[tauri::command]
pub async fn store_catalog() -> Result<Value, String> {
    let response = reqwest::Client::new()
        .get(format!("{API_BASE_URL}/store/news-lists"))
        .send()
        .await
        .map_err(|error| format!("Store request failed: {error}"))?;
    if !response.status().is_success() {
        return Err(error_message(response).await);
    }
    let body: Value = response
        .json()
        .await
        .map_err(|error| format!("Invalid store response: {error}"))?;
    Ok(json!({
        "ok": true,
        "official": body.get("official").cloned().unwrap_or_else(|| json!({ "sets": [], "lists": [] })),
        "user": body.get("user").cloned().unwrap_or_else(|| json!({ "sets": [], "lists": [] })),
    }))
}

#[tauri::command]
pub async fn store_account(app: AppHandle) -> Result<Value, String> {
    let Some(token) = auth::access_token(&app) else {
        return Ok(json!({ "signedIn": false, "id": "", "name": "", "email": "" }));
    };
    let response = reqwest::Client::new()
        .get(format!("{API_BASE_URL}/auth/profile"))
        .bearer_auth(token)
        .send()
        .await
        .map_err(|error| format!("Profile request failed: {error}"))?;
    if !response.status().is_success() {
        return Ok(json!({ "signedIn": false, "id": "", "name": "", "email": "" }));
    }
    let body: Value = response.json().await.unwrap_or_else(|_| json!({}));
    let user = body.get("user").cloned().unwrap_or_else(|| json!({}));
    let id = user
        .get("_id")
        .or_else(|| user.get("id"))
        .and_then(Value::as_str)
        .unwrap_or("");
    Ok(json!({
        "signedIn": !id.is_empty(),
        "id": id,
        "name": user.get("name").and_then(Value::as_str).unwrap_or(""),
        "displayName": user.get("displayName").and_then(Value::as_str).unwrap_or(""),
        "email": user.get("email").and_then(Value::as_str).unwrap_or(""),
        "role": user.get("role").and_then(Value::as_str).unwrap_or("client"),
        "plans": user.get("plans").cloned().unwrap_or_else(|| json!({})),
        "isBmcMember": user.get("isBmcMember").and_then(Value::as_bool).unwrap_or(false),
        "supporterOfferEligible": user.get("supporterOfferEligible").and_then(Value::as_bool).unwrap_or(false),
        "planEligibility": user.get("planEligibility").cloned().unwrap_or_else(|| json!({ "betaProgram": true })),
        "bmcMembershipEndsAt": user.get("bmcMembershipEndsAt").cloned().unwrap_or(Value::Null),
    }))
}

const SITE_ORIGIN: &str = "https://arcanemonitor.com";

async fn open_stripe_session(app: &AppHandle, path: &str, body: Value) -> Result<(), String> {
    let token = auth::access_token(app).ok_or_else(|| "Sign in required".to_string())?;
    let response = reqwest::Client::new()
        .post(format!("{SITE_ORIGIN}{path}"))
        .bearer_auth(token)
        .json(&body)
        .send()
        .await
        .map_err(|error| format!("Checkout request failed: {error}"))?;
    if !response.status().is_success() {
        return Err(error_message(response).await);
    }
    let payload: Value = response
        .json()
        .await
        .map_err(|error| format!("Invalid checkout response: {error}"))?;
    let url = payload
        .get("url")
        .and_then(Value::as_str)
        .ok_or_else(|| "Stripe did not return a checkout address.".to_string())?;
    open_external_url(url)
}

#[tauri::command]
pub async fn store_checkout(app: AppHandle, plan: String, interval: String) -> Result<(), String> {
    open_stripe_session(&app, "/api/stripe/checkout", json!({ "plan": plan, "interval": interval })).await
}

#[tauri::command]
pub async fn store_billing_portal(app: AppHandle) -> Result<(), String> {
    open_stripe_session(&app, "/api/stripe/portal", json!({})).await
}

#[tauri::command]
pub async fn store_templates(app: AppHandle) -> Result<Value, String> {
    let client = reqwest::Client::new();
    let mut request = client.get(format!("{API_BASE_URL}/store/templates"));
    if let Some(token) = auth::access_token(&app) {
        request = request.bearer_auth(token);
    }
    let response = request
        .send()
        .await
        .map_err(|error| format!("Store request failed: {error}"))?;
    if !response.status().is_success() {
        return Err(error_message(response).await);
    }
    response
        .json()
        .await
        .map_err(|error| format!("Invalid store response: {error}"))
}

#[tauri::command]
pub async fn store_publish_template(app: AppHandle, payload: Value) -> Result<Value, String> {
    let token = auth::access_token(&app).ok_or_else(|| "Sign in required".to_string())?;
    let id = payload.get("id").and_then(Value::as_str).unwrap_or("").trim();
    let path = if id.is_empty() {
        "/store/templates"
    } else {
        "/store/templates/update"
    };
    let response = reqwest::Client::new()
        .post(format!("{API_BASE_URL}{path}"))
        .bearer_auth(token)
        .json(&payload)
        .send()
        .await
        .map_err(|error| format!("Publish failed: {error}"))?;
    if response.status() == reqwest::StatusCode::PAYLOAD_TOO_LARGE {
        return Err("The layout image is too large. Use a smaller PNG or JPG.".to_string());
    }
    if !response.status().is_success() {
        return Err(error_message(response).await);
    }
    response
        .json()
        .await
        .map_err(|error| format!("Invalid store response: {error}"))
}

#[tauri::command]
pub async fn store_set_default_template(app: AppHandle, id: String) -> Result<Value, String> {
    let token = auth::access_token(&app).ok_or_else(|| "Sign in required".to_string())?;
    let response = reqwest::Client::new()
        .post(format!("{API_BASE_URL}/store/templates/default"))
        .bearer_auth(token)
        .json(&json!({ "id": id }))
        .send()
        .await
        .map_err(|error| format!("Update failed: {error}"))?;
    if !response.status().is_success() {
        return Err(error_message(response).await);
    }
    response
        .json()
        .await
        .map_err(|error| format!("Invalid store response: {error}"))
}

#[tauri::command]
pub async fn store_delete_template(app: AppHandle, id: String) -> Result<(), String> {
    let token = auth::access_token(&app).ok_or_else(|| "Sign in required".to_string())?;
    let response = reqwest::Client::new()
        .delete(format!("{API_BASE_URL}/store/templates/{id}"))
        .bearer_auth(token)
        .send()
        .await
        .map_err(|error| format!("Delete failed: {error}"))?;
    if !response.status().is_success() {
        return Err(error_message(response).await);
    }
    Ok(())
}

#[tauri::command]
pub async fn store_delete(app: AppHandle, kind: String, id: String) -> Result<(), String> {
    let token = auth::access_token(&app).ok_or_else(|| "Sign in required".to_string())?;
    let kind = if kind == "set" { "set" } else { "list" };
    let response = reqwest::Client::new()
        .delete(format!("{API_BASE_URL}/store/news-lists/{kind}/{id}"))
        .bearer_auth(token)
        .send()
        .await
        .map_err(|error| format!("Delete failed: {error}"))?;
    if !response.status().is_success() {
        return Err(error_message(response).await);
    }
    Ok(())
}

#[allow(dead_code)]
struct DesktopPackage {
    mac_apps: &'static [&'static str],
    windows_dirs: &'static [&'static str],
    windows_exes: &'static [&'static str],
    linux_bins: &'static [&'static str],
}

fn desktop_package(id: &str) -> Option<DesktopPackage> {
    match id {
        "monitor" => Some(DesktopPackage {
            mac_apps: &["ArcaneMonitor", "Arcane Monitor"],
            windows_dirs: &["ArcaneMonitor", "Arcane Monitor"],
            windows_exes: &["ArcaneMonitor.exe"],
            linux_bins: &["arcane-monitor"],
        }),
        "glass" => Some(DesktopPackage {
            mac_apps: &["Arcane Glass"],
            windows_dirs: &["Arcane Glass"],
            windows_exes: &["arcane_glass_backend.exe", "arcane-glass.exe"],
            linux_bins: &["arcane-glass", "arcane_glass_backend"],
        }),
        "guilds" => Some(DesktopPackage {
            mac_apps: &["Arcane Guilds"],
            windows_dirs: &["Arcane Guilds"],
            windows_exes: &["arcane_guilds_backend.exe", "arcane-guilds.exe"],
            linux_bins: &["arcane-guilds", "arcane_guilds_backend"],
        }),
        _ => None,
    }
}

fn package_running(app: &AppHandle, id: &str) -> bool {
    let Some(hub) = app.try_state::<HubControl>() else {
        return false;
    };
    match id {
        "monitor" => hub.monitor_connected(),
        "glass" => hub.glass_connected(),
        "guilds" => hub.guilds_connected(),
        "bridge" => true,
        _ => false,
    }
}

fn package_on_disk(package: &DesktopPackage) -> bool {
    #[cfg(target_os = "macos")]
    {
        macos_app_path(package.mac_apps).is_some()
    }
    #[cfg(target_os = "windows")]
    {
        windows_exe_path(package.windows_dirs, package.windows_exes).is_some()
    }
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        linux_bin_path(package.linux_bins).is_some()
    }
}

#[cfg(target_os = "macos")]
fn macos_app_path(names: &[&str]) -> Option<PathBuf> {
    let mut roots = vec![PathBuf::from("/Applications")];
    if let Ok(home) = std::env::var("HOME") {
        roots.push(PathBuf::from(home).join("Applications"));
    }
    for root in roots {
        for name in names {
            let app = root.join(format!("{name}.app"));
            if app.is_dir() {
                return Some(app);
            }
        }
    }
    None
}

#[cfg(target_os = "windows")]
fn windows_exe_path(dirs: &[&str], exes: &[&str]) -> Option<PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA")?;
    let base = PathBuf::from(local);
    for dir in dirs {
        for exe in exes {
            let direct = base.join(dir).join(exe);
            if direct.is_file() {
                return Some(direct);
            }
            let programs = base.join("Programs").join(dir).join(exe);
            if programs.is_file() {
                return Some(programs);
            }
        }
    }
    None
}

#[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
fn linux_bin_path(bins: &[&str]) -> Option<PathBuf> {
    for bin in bins {
        let system = PathBuf::from("/usr/bin").join(bin);
        if system.is_file() {
            return Some(system);
        }
        if let Ok(home) = std::env::var("HOME") {
            let local = PathBuf::from(home).join(".local/bin").join(bin);
            if local.is_file() {
                return Some(local);
            }
        }
    }
    None
}

fn launch_package(package: &DesktopPackage) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        if let Some(app) = macos_app_path(package.mac_apps) {
            return Command::new("open")
                .arg(&app)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .map(|_| ())
                .map_err(|error| format!("Could not open the app: {error}"));
        }
        let name = package.mac_apps.first().copied().unwrap_or("Arcane");
        return Command::new("open")
            .args(["-a", name])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map(|_| ())
            .map_err(|error| format!("Could not open the app: {error}"));
    }
    #[cfg(target_os = "windows")]
    {
        let exe = windows_exe_path(package.windows_dirs, package.windows_exes)
            .ok_or_else(|| "App is not installed".to_string())?;
        return Command::new(exe)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map(|_| ())
            .map_err(|error| format!("Could not open the app: {error}"));
    }
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        let bin = linux_bin_path(package.linux_bins)
            .ok_or_else(|| "App is not installed".to_string())?;
        Command::new(bin)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map(|_| ())
            .map_err(|error| format!("Could not open the app: {error}"))
    }
}

fn package_state(app: &AppHandle, id: &str, on_disk: bool) -> Value {
    let running = id == "bridge" || package_running(app, id);
    json!({
        "installed": id == "bridge" || on_disk || running,
        "running": running,
    })
}

pub fn emit_store_apps(app: &AppHandle, apps: &crate::bridge_admin::BridgeAppsStatus) {
    if app.get_webview_window(STORE_LABEL).is_none() {
        return;
    }
    let _ = app.emit_to(STORE_LABEL, "store-monitor", apps.monitor);
    let _ = app.emit_to(
        STORE_LABEL,
        "store-apps",
        json!({
            "monitor": apps.monitor,
            "glass": apps.glass,
            "guilds": apps.guilds,
            "bridge": true,
        }),
    );
}

#[tauri::command]
pub fn store_packages(app: AppHandle) -> Value {
    let on_disk = |id: &str| desktop_package(id).is_some_and(|package| package_on_disk(&package));
    json!({
        "monitor": package_state(&app, "monitor", on_disk("monitor")),
        "glass": package_state(&app, "glass", on_disk("glass")),
        "guilds": package_state(&app, "guilds", on_disk("guilds")),
        "bridge": package_state(&app, "bridge", true),
    })
}

#[tauri::command]
pub fn store_package_open(app: AppHandle, id: String) -> Result<String, String> {
    let id = id.trim();
    if id == "bridge" {
        return Ok("running".to_string());
    }
    let Some(package) = desktop_package(id) else {
        return Err("Unknown package".to_string());
    };
    if package_on_disk(&package) {
        launch_package(&package)?;
        return Ok("launched".to_string());
    }
    if package_running(&app, id) {
        return Ok("running".to_string());
    }
    open_external_url(DOWNLOADS_URL)?;
    Ok("download".to_string())
}

#[tauri::command]
pub fn store_monitor(app: AppHandle) -> bool {
    app.try_state::<HubControl>()
        .map(|hub| hub.monitor_connected())
        .unwrap_or(false)
}

#[tauri::command]
pub fn store_subscriptions(app: AppHandle) -> Value {
    let hub = app.state::<HubControl>();
    json!({
        "subscriptions": hub.news_subscriptions(),
        "templateId": hub.installed_template(),
    })
}

#[tauri::command]
pub fn store_install(app: AppHandle, lists: Value) -> Result<(), String> {
    app.state::<HubControl>().apply_news_lists(lists)
}

#[tauri::command]
pub fn store_install_template(app: AppHandle, template: Value) -> Result<(), String> {
    let hub = app.state::<HubControl>();
    if !hub.monitor_connected() {
        return Err("Arcane Monitor is not connected".to_string());
    }
    crate::zone_mode::clear_all_zones(&app)?;
    hub.apply_template(template)
}
