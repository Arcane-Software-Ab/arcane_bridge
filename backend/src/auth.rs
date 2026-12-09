//! Bridge sign-in. Uses the monitor session when one is already open, otherwise the account form.

use serde::{Deserialize, Serialize};
use std::fs;
use std::sync::Mutex;
use std::time::Duration;
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder};

use crate::hub_runtime::HubControl;

const AUTH_BASE_URL: &str = "https://scribe.arcanemonitor.com";
const LOGIN_LABEL: &str = "bridge-login";
const CLIENT_PROTOCOL: &str = "bridge-v1";

#[derive(Clone, Copy, PartialEq, Eq)]
enum SessionSource {
    Monitor,
    Bridge,
}

struct AuthInner {
    token: Option<String>,
    source: Option<SessionSource>,
    signed_out: bool,
}

pub struct AuthState {
    inner: Mutex<AuthInner>,
}

impl Default for AuthState {
    fn default() -> Self {
        Self {
            inner: Mutex::new(AuthInner {
                token: None,
                source: None,
                signed_out: false,
            }),
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SavedAuth {
    access_token: Option<String>,
    remember_me_token: Option<String>,
}

#[derive(Serialize)]
struct LoginRequest {
    email: String,
    password: String,
    #[serde(rename = "loginType")]
    login_type: &'static str,
    channel: &'static str,
    #[serde(rename = "rememberMe")]
    remember_me: bool,
    #[serde(rename = "clientVersion")]
    client_version: String,
    #[serde(rename = "clientProtocol")]
    client_protocol: &'static str,
}

#[derive(Deserialize)]
struct LoginResponse {
    token: String,
    #[serde(default, rename = "rememberMeToken")]
    remember_me_token: Option<String>,
}

#[derive(Serialize)]
struct RememberRequest {
    #[serde(rename = "rememberMeToken")]
    remember_me_token: String,
    #[serde(rename = "loginType")]
    login_type: &'static str,
    channel: &'static str,
}

#[derive(Deserialize)]
struct RememberResponse {
    token: String,
}

#[derive(Deserialize)]
struct ErrorPayload {
    error: Option<String>,
    message: Option<String>,
}

fn auth_path(app: &AppHandle) -> Result<std::path::PathBuf, String> {
    app.path()
        .app_data_dir()
        .map(|dir| dir.join("auth.json"))
        .map_err(|error| error.to_string())
}

fn load_saved(app: &AppHandle) -> SavedAuth {
    let Ok(path) = auth_path(app) else {
        return SavedAuth::default();
    };
    let Ok(contents) = fs::read_to_string(path) else {
        return SavedAuth::default();
    };
    serde_json::from_str(&contents).unwrap_or_default()
}

fn write_saved(app: &AppHandle, saved: &SavedAuth) {
    let Ok(path) = auth_path(app) else {
        return;
    };
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    if let Ok(body) = serde_json::to_string(saved) {
        let _ = fs::write(path, body);
    }
}

fn clear_saved(app: &AppHandle) {
    if let Ok(path) = auth_path(app) {
        let _ = fs::remove_file(path);
    }
}

pub fn access_token(app: &AppHandle) -> Option<String> {
    let state = app.try_state::<AuthState>()?;
    let inner = state.inner.lock().ok()?;
    inner.token.clone().filter(|token| !token.trim().is_empty())
}

pub fn is_signed_in(app: &AppHandle) -> bool {
    let Some(state) = app.try_state::<AuthState>() else {
        return false;
    };
    let Ok(inner) = state.inner.lock() else {
        return false;
    };
    inner.token.is_some()
}

fn should_take_monitor(app: &AppHandle) -> bool {
    let Some(state) = app.try_state::<AuthState>() else {
        return false;
    };
    let Ok(inner) = state.inner.lock() else {
        return false;
    };
    !inner.signed_out && inner.source != Some(SessionSource::Bridge)
}

fn set_session(app: &AppHandle, token: String, source: SessionSource) {
    let Some(state) = app.try_state::<AuthState>() else {
        return;
    };
    let Ok(mut inner) = state.inner.lock() else {
        return;
    };
    inner.token = Some(token);
    inner.source = Some(source);
    inner.signed_out = false;
}

pub fn sign_out(app: &AppHandle) {
    clear_saved(app);
    let Some(state) = app.try_state::<AuthState>() else {
        return;
    };
    let Ok(mut inner) = state.inner.lock() else {
        return;
    };
    inner.token = None;
    inner.source = None;
    inner.signed_out = true;
}

fn monitor_token(app: &AppHandle) -> Option<String> {
    app.try_state::<HubControl>()
        .and_then(|hub| hub.monitor_token())
        .map(|token| token.trim().to_string())
        .filter(|token| !token.is_empty())
}

async fn error_message(response: reqwest::Response) -> String {
    let status = response.status();
    response
        .json::<ErrorPayload>()
        .await
        .ok()
        .and_then(|payload| payload.error.or(payload.message))
        .unwrap_or_else(|| format!("Request failed: {status}"))
}

async fn profile_ok(token: &str) -> bool {
    let Ok(response) = reqwest::Client::new()
        .get(format!("{AUTH_BASE_URL}/auth/profile"))
        .bearer_auth(token)
        .send()
        .await
    else {
        return false;
    };
    response.status().is_success()
}

async fn refresh_remember(remember: &str) -> Result<String, String> {
    let response = reqwest::Client::new()
        .post(format!("{AUTH_BASE_URL}/auth/validate-remember"))
        .json(&RememberRequest {
            remember_me_token: remember.to_string(),
            login_type: "bridge",
            channel: "live",
        })
        .send()
        .await
        .map_err(|error| format!("Sign-in refresh failed: {error}"))?;
    if !response.status().is_success() {
        return Err(error_message(response).await);
    }
    let body: RememberResponse = response
        .json()
        .await
        .map_err(|error| format!("Invalid refresh response: {error}"))?;
    Ok(body.token)
}

fn finish_on_main(app: &AppHandle) {
    let app = app.clone();
    let _ = app.clone().run_on_main_thread(move || {
        close_login(&app);
        crate::refresh_tray(&app);
    });
}

async fn accept_monitor_token(app: &AppHandle) -> bool {
    let Some(token) = monitor_token(app) else {
        return false;
    };
    if !profile_ok(&token).await {
        return false;
    }
    write_saved(
        app,
        &SavedAuth {
            access_token: Some(token.clone()),
            remember_me_token: None,
        },
    );
    set_session(app, token, SessionSource::Monitor);
    true
}

pub fn note_monitor_session(app: &AppHandle) {
    if !should_take_monitor(app) {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if accept_monitor_token(&app).await {
            finish_on_main(&app);
        }
    });
}

pub fn restore(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(400)).await;
        let saved = load_saved(&app);
        if let Some(token) = saved.access_token.clone().filter(|token| !token.trim().is_empty()) {
            if profile_ok(&token).await {
                set_session(&app, token, SessionSource::Bridge);
                finish_on_main(&app);
                return;
            }
        }
        if let Some(remember) = saved
            .remember_me_token
            .clone()
            .filter(|token| !token.trim().is_empty())
        {
            if let Ok(token) = refresh_remember(&remember).await {
                if profile_ok(&token).await {
                    write_saved(
                        &app,
                        &SavedAuth {
                            access_token: Some(token.clone()),
                            remember_me_token: Some(remember),
                        },
                    );
                    set_session(&app, token, SessionSource::Bridge);
                    finish_on_main(&app);
                    return;
                }
            }
        }
        if accept_monitor_token(&app).await {
            finish_on_main(&app);
            return;
        }
        let app = app.clone();
        let _ = app.clone().run_on_main_thread(move || {
            if is_signed_in(&app) {
                crate::refresh_tray(&app);
                return;
            }
            if let Err(error) = open_login_window(&app) {
                eprintln!("[arcane-bridge] sign in: {error}");
            }
            crate::refresh_tray(&app);
        });
    });
}

pub fn prompt_sign_in(app: &AppHandle) {
    if let Some(state) = app.try_state::<AuthState>() {
        if let Ok(mut inner) = state.inner.lock() {
            inner.signed_out = false;
        };
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if accept_monitor_token(&app).await {
            finish_on_main(&app);
            return;
        }
        let app = app.clone();
        let _ = app.clone().run_on_main_thread(move || {
            if let Err(error) = open_login_window(&app) {
                eprintln!("[arcane-bridge] sign in: {error}");
            }
        });
    });
}

fn close_login(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(LOGIN_LABEL) {
        let _ = window.close();
    }
}

pub fn open_login_window(app: &AppHandle) -> Result<(), String> {
    if let Some(window) = app.get_webview_window(LOGIN_LABEL) {
        window.show().map_err(|error| error.to_string())?;
        window.set_focus().map_err(|error| error.to_string())?;
        return Ok(());
    }

    WebviewWindowBuilder::new(app, LOGIN_LABEL, WebviewUrl::App("login.html".into()))
        .title("Sign in — Arcane Bridge")
        .inner_size(420.0, 560.0)
        .resizable(false)
        .center()
        .build()
        .map_err(|error| format!("create sign-in window: {error}"))?;
    Ok(())
}

#[tauri::command]
pub async fn auth_login(
    app: AppHandle,
    email: String,
    password: String,
    remember_me: bool,
) -> Result<(), String> {
    let response = reqwest::Client::new()
        .post(format!("{AUTH_BASE_URL}/auth/login"))
        .json(&LoginRequest {
            email,
            password,
            login_type: "bridge",
            channel: "live",
            remember_me,
            client_version: app.package_info().version.to_string(),
            client_protocol: CLIENT_PROTOCOL,
        })
        .send()
        .await
        .map_err(|error| format!("Login request failed: {error}"))?;
    if !response.status().is_success() {
        return Err(error_message(response).await);
    }
    let body: LoginResponse = response
        .json()
        .await
        .map_err(|error| format!("Invalid login response: {error}"))?;
    let remember = if remember_me {
        body.remember_me_token.clone()
    } else {
        None
    };
    write_saved(
        &app,
        &SavedAuth {
            access_token: Some(body.token.clone()),
            remember_me_token: remember,
        },
    );
    set_session(&app, body.token, SessionSource::Bridge);
    finish_on_main(&app);
    Ok(())
}
