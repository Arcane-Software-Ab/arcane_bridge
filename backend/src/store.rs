//! Arcane Store window. Catalog and delete talk to the API. Install is applied in the monitor.

use serde::Deserialize;
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindowBuilder};

use crate::auth;
use crate::hub_runtime::HubControl;

const API_BASE_URL: &str = "https://scribe.arcanemonitor.com";
const STORE_LABEL: &str = "bridge-store";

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
