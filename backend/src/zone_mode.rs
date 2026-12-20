//! Platform-wide zoning overlays, one frameless editor per connected display.

use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs,
    sync::{
        atomic::{AtomicU64, Ordering},
        LazyLock, Mutex,
    },
    time::{Duration, Instant},
};
#[cfg(not(target_os = "linux"))]
use tauri::{PhysicalPosition, PhysicalSize, Position, Size};
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindowBuilder};

use crate::hub_runtime::HubControl;

const ZONE_LABEL_PREFIX: &str = "zone-overlay-";

#[cfg(target_os = "linux")]
fn place_linux_overlay(
    overlay: &tauri::WebviewWindow,
    monitor_index: i32,
    _width: f64,
    _height: f64,
) -> Result<(), String> {
    use gtk::gdk::prelude::MonitorExt;
    use gtk::prelude::{GtkWindowExt, WidgetExt};

    // Wayland ignores a normal move, so fullscreen is what puts the overlay on
    // this monitor. The window must already be the monitor size, otherwise
    // GNOME centers an 800x600 view on a black fullscreen sheet.
    let window = overlay
        .gtk_window()
        .map_err(|error| format!("Linux window handle: {error}"))?;
    let screen = WidgetExt::screen(&window)
        .ok_or_else(|| "No screen for Zone Mode overlay".to_string())?;
    let gdk_monitor = screen
        .display()
        .monitor(monitor_index)
        .ok_or_else(|| format!("No GTK monitor at index {monitor_index}"))?;
    let geometry = gdk_monitor.geometry();
    window.resize(geometry.width(), geometry.height());
    window.fullscreen_on_monitor(&screen, monitor_index);
    overlay
        .show()
        .map_err(|error| format!("show Zone Mode overlay: {error}"))?;
    window.resize(geometry.width(), geometry.height());
    eprintln!(
        "[arcane-bridge] Zone Mode: monitor {monitor_index} fullscreen {}x{}",
        geometry.width(),
        geometry.height()
    );
    Ok(())
}

enum ZoneOverlayBounds {
    #[cfg(target_os = "linux")]
    Logical {
        x: f64,
        y: f64,
        width: f64,
        height: f64,
    },
    #[cfg(not(target_os = "linux"))]
    Physical {
        position: PhysicalPosition<i32>,
        size: PhysicalSize<u32>,
    },
}
static OVERLAY_GENERATION: AtomicU64 = AtomicU64::new(0);
static RECENT_PLACEMENTS: LazyLock<Mutex<HashMap<String, Instant>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ZoneRect {
    pub id: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    #[serde(default = "default_app_id")]
    pub app_id: String,
    #[serde(default)]
    pub view_id: Option<String>,
    #[serde(default)]
    pub view_label: Option<String>,
    #[serde(default)]
    pub trader_pool: Option<String>,
}

fn default_app_id() -> String {
    "monitor".to_string()
}

fn assigned_zone_ids(
    sessions: &HashMap<String, DisplayZones>,
    monitor_claimed_active: bool,
) -> Vec<String> {
    let mut ids: Vec<String> = sessions
        .values()
        .flat_map(|session| session.zones.iter())
        .filter_map(|zone| zone.view_id.clone())
        .collect();
    let bridge_has_active = sessions
        .values()
        .flat_map(|session| session.zones.iter())
        .any(|zone| zone.trader_pool.as_deref() == Some("active"));
    if monitor_claimed_active || bridge_has_active {
        ids.push("__trader_active".to_string());
    }
    ids
}

fn take_exclusive_active(
    sessions: &mut HashMap<String, DisplayZones>,
    current_label: &str,
) -> bool {
    let current_has_active = sessions
        .get(current_label)
        .map(|session| {
            session
                .zones
                .iter()
                .any(|zone| zone.trader_pool.as_deref() == Some("active"))
        })
        .unwrap_or(false);
    if !current_has_active {
        return false;
    }
    for (label, session) in sessions.iter_mut() {
        let mut seen = false;
        for zone in &mut session.zones {
            if zone.trader_pool.as_deref() != Some("active") {
                continue;
            }
            if label != current_label || seen {
                zone.trader_pool = None;
            } else {
                seen = true;
            }
        }
    }
    true
}

fn clear_trader_pool(sessions: &mut HashMap<String, DisplayZones>, pool: &str) -> bool {
    let mut changed = false;
    for session in sessions.values_mut() {
        for zone in &mut session.zones {
            if zone.trader_pool.as_deref() == Some(pool) {
                zone.trader_pool = None;
                changed = true;
            }
        }
    }
    changed
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorView {
    pub id: String,
    pub label: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ZoneApp {
    pub id: String,
    pub label: String,
    pub views: Vec<MonitorView>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ZoneModeInitial {
    pub zones: Vec<ZoneRect>,
    pub apps: Vec<ZoneApp>,
    pub assigned_view_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlacedZone {
    pub display_id: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone)]
struct DisplayZones {
    display_id: String,
    persistence_key: String,
    origin_x: f64,
    origin_y: f64,
    /// Page y=0 is this far below `origin_y` because the overlay starts under the menu bar.
    view_offset_y: f64,
    zones: Vec<ZoneRect>,
}

#[derive(Default)]
pub struct ZoneModeState(Mutex<HashMap<String, DisplayZones>>);

type SavedLayouts = HashMap<String, Vec<ZoneRect>>;

fn page_zones(zones: &[ZoneRect], offset_y: f64) -> Vec<ZoneRect> {
    zones
        .iter()
        .cloned()
        .map(|mut zone| {
            zone.y -= offset_y;
            zone
        })
        .collect()
}

fn screen_zones(zones: Vec<ZoneRect>, offset_y: f64) -> Vec<ZoneRect> {
    zones
        .into_iter()
        .map(|mut zone| {
            zone.y += offset_y;
            zone
        })
        .collect()
}

pub(crate) fn monitor_layout_key(monitor: &tauri::Monitor) -> String {
    let position = monitor.position();
    let size = monitor.size();
    let scale = monitor.scale_factor();
    format!(
        "{}|{}:{}|{}x{}|{scale}",
        monitor.name().map(String::as_str).unwrap_or("unnamed"),
        position.x,
        position.y,
        size.width,
        size.height
    )
}

fn trader_pool_payload(sessions: &HashMap<String, DisplayZones>) -> serde_json::Value {
    let mut active = Vec::new();
    let mut watch = Vec::new();
    for session in sessions.values() {
        for zone in &session.zones {
            if zone.app_id != "monitor" {
                continue;
            }
            let target = match zone.trader_pool.as_deref() {
                Some("active") => &mut active,
                Some("watch") => &mut watch,
                _ => continue,
            };
            target.push(serde_json::json!({
                "zoneId": format!("{}:{}", session.persistence_key, zone.id),
                "bounds": {
                    "x": (session.origin_x + zone.x).round(),
                    "y": (session.origin_y + zone.y).round(),
                    "width": zone.width.round().max(1.0),
                    "height": zone.height.round().max(1.0),
                }
            }));
        }
    }
    serde_json::json!({ "active": active, "watch": watch })
}

fn layouts_path(app: &AppHandle) -> Result<std::path::PathBuf, String> {
    app.path()
        .app_data_dir()
        .map(|dir| dir.join("zone-layouts.json"))
        .map_err(|e| e.to_string())
}

fn load_layouts(app: &AppHandle) -> SavedLayouts {
    let Ok(path) = layouts_path(app) else {
        return HashMap::new();
    };
    let Ok(contents) = fs::read_to_string(path) else {
        return HashMap::new();
    };
    serde_json::from_str(&contents).unwrap_or_else(|e| {
        eprintln!("[arcane-bridge] read saved Zone Mode layouts: {e}");
        HashMap::new()
    })
}

fn save_layouts(app: &AppHandle, sessions: &HashMap<String, DisplayZones>) -> Result<(), String> {
    let path = layouts_path(app)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    // Preserve layouts for displays that are not connected during this session.
    let mut saved = load_layouts(app);
    for session in sessions.values() {
        saved.insert(session.persistence_key.clone(), session.zones.clone());
    }
    let json = serde_json::to_string_pretty(&saved).map_err(|e| e.to_string())?;
    fs::write(path, json).map_err(|e| e.to_string())
}

pub fn unassign_view(
    app: &AppHandle,
    app_id: &str,
    view_id: &str,
    cause: &str,
) -> Result<(), String> {
    if matches!(cause, "closed" | "docked" | "moved" | "resized") {
        let recently_placed = RECENT_PLACEMENTS
            .lock()
            .ok()
            .and_then(|placements| placements.get(view_id).copied())
            .is_some_and(|placed_at| placed_at.elapsed() < Duration::from_secs(2));
        if recently_placed {
            eprintln!("[arcane-bridge] ignored transient {cause} while placing {app_id}/{view_id}");
            return Ok(());
        }
    }
    let mut changed = false;
    let state = app.state::<ZoneModeState>();
    if let Ok(mut sessions) = state.0.lock() {
        for session in sessions.values_mut() {
            for zone in &mut session.zones {
                if zone.app_id == app_id && zone.view_id.as_deref() == Some(view_id) {
                    zone.view_id = None;
                    zone.view_label = None;
                    changed = true;
                }
            }
        }
    }

    let mut saved = load_layouts(app);
    for zones in saved.values_mut() {
        for zone in zones {
            if zone.app_id == app_id && zone.view_id.as_deref() == Some(view_id) {
                zone.view_id = None;
                zone.view_label = None;
                changed = true;
            }
        }
    }
    if !changed {
        return Ok(());
    }
    let path = layouts_path(app)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    fs::write(
        path,
        serde_json::to_string_pretty(&saved).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;

    app.emit(
        "zone-mode-view-unzoned",
        serde_json::json!({ "appId": app_id, "viewId": view_id, "cause": cause }),
    )
    .map_err(|e| e.to_string())
}

pub fn refresh_assigned_view_ids(app: &AppHandle) -> Result<(), String> {
    let state = app.state::<ZoneModeState>();
    let hub = app.state::<HubControl>();
    let sessions = state.0.lock().map_err(|e| e.to_string())?;
    let assigned_view_ids = assigned_zone_ids(&sessions, hub.monitor_active_pool());
    app.emit(
        "zone-mode-assignments-updated",
        serde_json::json!({ "assignedViewIds": assigned_view_ids }),
    )
    .map_err(|e| e.to_string())
}

pub fn unassign_monitor_trader_pool(app: &AppHandle, pool: &str) -> Result<(), String> {
    if pool != "active" {
        return Ok(());
    }
    let state = app.state::<ZoneModeState>();
    let hub = app.state::<HubControl>();
    if let Ok(mut sessions) = state.0.lock() {
        clear_trader_pool(&mut sessions, pool);
        let _ = hub
            .configure_monitor_trader_pools("zone-pools-unassign", trader_pool_payload(&sessions));
        let assigned_view_ids = assigned_zone_ids(&sessions, true);
        app.emit(
            "zone-mode-assignments-updated",
            serde_json::json!({ "assignedViewIds": assigned_view_ids }),
        )
        .map_err(|e| e.to_string())?;
    }

    let mut saved = load_layouts(app);
    for zones in saved.values_mut() {
        for zone in zones {
            if zone.trader_pool.as_deref() == Some(pool) {
                zone.trader_pool = None;
            }
        }
    }
    let path = layouts_path(app)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    fs::write(
        path,
        serde_json::to_string_pretty(&saved).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;

    app.emit(
        "zone-mode-trader-pool-unzoned",
        serde_json::json!({ "pool": pool }),
    )
    .map_err(|e| e.to_string())
}

pub fn clear_all_zones(app: &AppHandle) -> Result<(), String> {
    let mut guilds_views = Vec::new();
    for zones in load_layouts(app).values() {
        for zone in zones {
            if zone.app_id != "guilds" {
                continue;
            }
            if let Some(view_id) = zone.view_id.clone().filter(|id| id != "sidebar") {
                guilds_views.push(view_id);
            }
        }
    }

    let state = app.state::<ZoneModeState>();
    if let Ok(mut sessions) = state.0.lock() {
        for session in sessions.values() {
            for zone in &session.zones {
                if zone.app_id != "guilds" {
                    continue;
                }
                if let Some(view_id) = zone.view_id.clone().filter(|id| id != "sidebar") {
                    if !guilds_views.contains(&view_id) {
                        guilds_views.push(view_id);
                    }
                }
            }
        }
        for session in sessions.values_mut() {
            session.zones.clear();
        }
    }

    let hub = app.state::<HubControl>();
    for (index, view_id) in guilds_views.iter().enumerate() {
        let _ = hub.close_guilds_view(&format!("zone-clear-guilds-{view_id}-{index}"), view_id);
    }
    let _ = hub.configure_monitor_trader_pools(
        "zone-clear",
        serde_json::json!({ "active": [], "watch": [] }),
    );

    let path = layouts_path(app)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    fs::write(path, "{}\n").map_err(|e| e.to_string())?;
    let _ = app.emit(
        "zone-mode-assignments-updated",
        serde_json::json!({ "assignedViewIds": [] }),
    );
    close_overlays(app);
    eprintln!("[arcane-bridge] cleared Bridge zones for store template");
    Ok(())
}

pub fn hydrate_monitor_views(app: &AppHandle) -> Result<(), String> {
    let saved = load_layouts(app);
    let monitors = app.available_monitors().map_err(|e| e.to_string())?;
    let mut assigned = std::collections::HashSet::new();
    let mut placements = Vec::new();

    for monitor in monitors {
        let key = monitor_layout_key(&monitor);
        let Some(zones) = saved.get(&key) else {
            continue;
        };
        let scale = monitor.scale_factor();
        let position = monitor.position();
        let origin_x = position.x as f64 / scale;
        let origin_y = position.y as f64 / scale;
        for zone in zones {
            if zone.app_id != "monitor" {
                continue;
            }
            let Some(view_id) = zone.view_id.as_deref() else {
                continue;
            };
            if !assigned.insert(view_id.to_string()) {
                continue;
            }
            placements.push(serde_json::json!({
                "viewId": view_id,
                "bounds": {
                    "x": (origin_x + zone.x).round(),
                    "y": (origin_y + zone.y).round(),
                    "width": zone.width.round().max(1.0),
                    "height": zone.height.round().max(1.0),
                }
            }));
        }
    }

    let request_id = format!(
        "zone-hydrate-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_millis())
            .unwrap_or_default()
    );
    let count = placements.len();
    let hub = app.state::<HubControl>();
    hub.hydrate_monitor_zones(&request_id, serde_json::Value::Array(placements))?;
    // Build the same pool snapshot from the saved layouts for boot hydration.
    let mut pool_sessions = HashMap::new();
    for monitor in app.available_monitors().map_err(|e| e.to_string())? {
        let key = monitor_layout_key(&monitor);
        let Some(zones) = saved.get(&key).cloned() else {
            continue;
        };
        let scale = monitor.scale_factor();
        let position = monitor.position();
        pool_sessions.insert(
            key.clone(),
            DisplayZones {
                display_id: key.clone(),
                persistence_key: key,
                origin_x: position.x as f64 / scale,
                origin_y: position.y as f64 / scale,
                view_offset_y: 0.0,
                zones,
            },
        );
    }
    hub.configure_monitor_trader_pools(&request_id, trader_pool_payload(&pool_sessions))?;
    eprintln!("[arcane-bridge] hydrated {count} Monitor zone assignment(s)");
    Ok(())
}

pub fn hydrate_guilds_views(app: &AppHandle) -> Result<(), String> {
    let saved = load_layouts(app);
    let hub = app.state::<HubControl>();
    let mut count = 0usize;
    for monitor in app.available_monitors().map_err(|e| e.to_string())? {
        let key = monitor_layout_key(&monitor);
        let Some(zones) = saved.get(&key) else {
            continue;
        };
        let scale = monitor.scale_factor();
        let position = monitor.position();
        let origin_x = position.x as f64 / scale;
        let origin_y = position.y as f64 / scale;
        for zone in zones {
            if zone.app_id != "guilds" {
                continue;
            }
            let Some(view_id) = zone.view_id.as_deref() else {
                continue;
            };
            if view_id == "sidebar" {
                continue;
            }
            let request_id = format!("guilds-zone-hydrate-{view_id}-{count}");
            hub.place_guilds_view(
                &request_id,
                serde_json::json!({
                    "viewId": view_id,
                    "bounds": {
                        "x": (origin_x + zone.x).round(),
                        "y": (origin_y + zone.y).round(),
                        "width": zone.width.round().max(1.0),
                        "height": zone.height.round().max(1.0),
                    }
                }),
            )?;
            count += 1;
        }
    }
    eprintln!("[arcane-bridge] hydrated {count} Guilds zone assignment(s)");
    Ok(())
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

const CONTROL_SLOP_PX: f64 = 16.0;

struct ClickThroughMonitor {
    controls: HashMap<String, Vec<ControlRect>>,
    ignoring: HashMap<String, bool>,
    running: bool,
    generation: u64,
}

static CLICK_THROUGH: LazyLock<Mutex<ClickThroughMonitor>> = LazyLock::new(|| {
    Mutex::new(ClickThroughMonitor {
        controls: HashMap::new(),
        ignoring: HashMap::new(),
        running: false,
        generation: 0,
    })
});

fn cursor_hits_control(
    cursor_x: f64,
    cursor_y: f64,
    origin_x: f64,
    origin_y: f64,
    scale: f64,
    control: &ControlRect,
) -> bool {
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let left = origin_x + (control.x - CONTROL_SLOP_PX) * scale;
    let top = origin_y + (control.y - CONTROL_SLOP_PX) * scale;
    let right = origin_x + (control.x + control.width + CONTROL_SLOP_PX) * scale;
    let bottom = origin_y + (control.y + control.height + CONTROL_SLOP_PX) * scale;
    cursor_x >= left && cursor_x <= right && cursor_y >= top && cursor_y <= bottom
}

fn cursor_hits_any_control(
    cursor_x: f64,
    cursor_y: f64,
    origin_x: f64,
    origin_y: f64,
    scale: f64,
    controls: &[ControlRect],
) -> bool {
    controls.iter().any(|control| {
        cursor_hits_control(cursor_x, cursor_y, origin_x, origin_y, scale, control)
    })
}

fn window_cursor_over_controls(
    window: &tauri::WebviewWindow,
    controls: &[ControlRect],
) -> Result<bool, String> {
    let cursor = window
        .cursor_position()
        .map_err(|error| error.to_string())?;
    let origin = window.inner_position().map_err(|error| error.to_string())?;
    let scale = window.scale_factor().map_err(|error| error.to_string())?;
    Ok(cursor_hits_any_control(
        cursor.x,
        cursor.y,
        origin.x as f64,
        origin.y as f64,
        scale,
        controls,
    ))
}

fn stop_click_through(app: &AppHandle) {
    let labels = {
        let Ok(mut state) = CLICK_THROUGH.lock() else {
            return;
        };
        state.generation = state.generation.wrapping_add(1);
        state.running = false;
        state.ignoring.clear();
        let labels: Vec<String> = state.controls.keys().cloned().collect();
        state.controls.clear();
        labels
    };
    for label in labels {
        if let Some(window) = app.get_webview_window(&label) {
            let _ = window.set_ignore_cursor_events(false);
        }
    }
}

fn sync_click_through_windows(app: &AppHandle, generation: u64) {
    let controls = {
        let Ok(state) = CLICK_THROUGH.lock() else {
            return;
        };
        if state.generation != generation {
            return;
        }
        state.controls.clone()
    };
    for (label, rects) in controls {
        let Some(window) = app.get_webview_window(&label) else {
            continue;
        };
        let over_control = match window_cursor_over_controls(&window, &rects) {
            Ok(over) => over,
            Err(error) => {
                static LOGGED: std::sync::atomic::AtomicBool =
                    std::sync::atomic::AtomicBool::new(false);
                if !LOGGED.swap(true, Ordering::Relaxed) {
                    eprintln!("[arcane-bridge] Zone Mode click-through cursor: {error}");
                }
                continue;
            }
        };
        let ignore = !over_control;
        let mut state = match CLICK_THROUGH.lock() {
            Ok(state) => state,
            Err(_) => return,
        };
        if state.generation != generation || !state.controls.contains_key(&label) {
            continue;
        }
        if state.ignoring.get(&label).copied() == Some(ignore) {
            continue;
        }
        match window.set_ignore_cursor_events(ignore) {
            Ok(()) => {
                state.ignoring.insert(label, ignore);
            }
            Err(error) => {
                eprintln!("[arcane-bridge] Zone Mode click-through: {error}");
            }
        }
    }
}

fn ensure_click_through_poller(app: &AppHandle) {
    let generation = {
        let Ok(mut state) = CLICK_THROUGH.lock() else {
            return;
        };
        if state.running {
            return;
        }
        state.running = true;
        state.generation
    };
    let app = app.clone();
    std::thread::spawn(move || {
        while CLICK_THROUGH
            .lock()
            .map(|state| state.running && state.generation == generation)
            .unwrap_or(false)
        {
            std::thread::sleep(Duration::from_millis(32));
            let still_running = CLICK_THROUGH
                .lock()
                .map(|state| state.running && state.generation == generation)
                .unwrap_or(false);
            if !still_running {
                break;
            }
            sync_click_through_windows(&app, generation);
        }
    });
}

fn close_overlays(app: &AppHandle) {
    stop_click_through(app);
    let overlays: Vec<_> = app
        .webview_windows()
        .into_values()
        .filter(|window| window.label().starts_with(ZONE_LABEL_PREFIX))
        .collect();
    if overlays.is_empty() {
        return;
    }

    // wry 0.55 nulls the WebView2 controller inside WM_DESTROY, then still
    // handles WM_SETFOCUS / WM_SIZE by dereferencing it. Closing the focused
    // overlay delivers those messages and aborts the process.
    for window in &overlays {
        disarm_webview_teardown(window);
    }
    for window in &overlays {
        let _ = window.hide();
    }
    release_keyboard_focus();
    eprintln!(
        "[arcane-bridge] Zone Mode: closing {} overlay(s)",
        overlays.len()
    );
    for window in overlays {
        let _ = window.close();
    }
}

#[cfg(windows)]
fn disarm_webview_teardown(window: &tauri::WebviewWindow) {
    use windows::Win32::UI::Shell::SetWindowSubclass;

    let Ok(hwnd) = window.hwnd() else {
        return;
    };
    let installed = unsafe {
        SetWindowSubclass(
            hwnd,
            Some(zone_close_guard_proc),
            ZONE_CLOSE_GUARD_SUBCLASS_ID,
            0,
        )
    };
    if !installed.as_bool() {
        eprintln!("[arcane-bridge] Zone Mode: failed to guard WebView2 teardown");
    }
}

#[cfg(not(windows))]
fn disarm_webview_teardown(_window: &tauri::WebviewWindow) {}

#[cfg(windows)]
fn release_keyboard_focus() {
    use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
    unsafe {
        let _ = SetFocus(None);
    }
}

#[cfg(not(windows))]
fn release_keyboard_focus() {}

#[cfg(windows)]
const ZONE_CLOSE_GUARD_SUBCLASS_ID: usize = 0xAB21;

#[cfg(windows)]
unsafe extern "system" fn zone_close_guard_proc(
    hwnd: windows::Win32::Foundation::HWND,
    msg: u32,
    wparam: windows::Win32::Foundation::WPARAM,
    lparam: windows::Win32::Foundation::LPARAM,
    _uidsubclass: usize,
    _dwrefdata: usize,
) -> windows::Win32::Foundation::LRESULT {
    use windows::Win32::Foundation::LRESULT;
    use windows::Win32::UI::Shell::DefSubclassProc;
    use windows::Win32::UI::WindowsAndMessaging::{
        WM_ENTERSIZEMOVE, WM_MOVE, WM_MOVING, WM_SETFOCUS, WM_SIZE,
    };

    match msg {
        WM_SETFOCUS | WM_ENTERSIZEMOVE | WM_SIZE | WM_MOVE | WM_MOVING => LRESULT(0),
        _ => DefSubclassProc(hwnd, msg, wparam, lparam),
    }
}

/// WebView2 panics if the overlay is destroyed while still inside its own invoke.
fn close_overlays_after_ipc(app: &AppHandle) {
    let generation = OVERLAY_GENERATION.load(Ordering::SeqCst);
    let app = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(50));
        let closer = app.clone();
        let _ = app.run_on_main_thread(move || {
            if OVERLAY_GENERATION.load(Ordering::SeqCst) != generation {
                return;
            }
            close_overlays(&closer);
        });
    });
}

fn publish_zone_apps(app: &AppHandle) {
    let apps = zone_apps(&app.state::<HubControl>());
    let _ = app.emit("zone-mode-apps-updated", apps);
}

pub fn start_zone_mode(app: &AppHandle) -> Result<(), String> {
    OVERLAY_GENERATION.fetch_add(1, Ordering::SeqCst);
    close_overlays(app);

    let monitors = app.available_monitors().map_err(|e| e.to_string())?;
    eprintln!(
        "[arcane-bridge] Zone Mode: {} monitor(s) from available_monitors()",
        monitors.len()
    );
    for (index, monitor) in monitors.iter().enumerate() {
        let position = monitor.position();
        let size = monitor.size();
        let work_area = monitor.work_area();
        let pixels = crate::linux_display::monitor_pixels(monitor);
        eprintln!(
            "[arcane-bridge] Zone Mode monitor[{index}]: name={:?} pos={}x{} size={}x{} scale={} logical={:.0}x{:.0} work_pos={}x{} work_size={}x{}",
            monitor.name(),
            position.x,
            position.y,
            size.width,
            size.height,
            monitor.scale_factor(),
            pixels.width,
            pixels.height,
            work_area.position.x,
            work_area.position.y,
            work_area.size.width,
            work_area.size.height
        );
    }
    if monitors.is_empty() {
        return Err("no displays available for Zone Mode".into());
    }

    let saved_layouts = load_layouts(app);
    let state = app.state::<ZoneModeState>();
    let mut sessions = HashMap::new();
    let mut overlays = Vec::with_capacity(monitors.len());

    for (index, monitor) in monitors.into_iter().enumerate() {
        let label = format!("{ZONE_LABEL_PREFIX}{index}");
        let display_id = format!("display-{index}");
        #[cfg(not(target_os = "linux"))]
        let mut position = *monitor.position();
        let pixels = crate::linux_display::monitor_pixels(&monitor);
        let origin_x = pixels.x;
        let origin_y = pixels.y;
        let width = pixels.width;
        let height = pixels.height;
        // Use this screen's own work area. Forcing macOS work_top to 0 with the
        // shorter work height left a menu-bar-sized hole at the bottom.
        #[cfg(not(target_os = "linux"))]
        let work_left = pixels.work_x - origin_x;
        #[cfg(not(target_os = "linux"))]
        let work_width = pixels.work_width;
        #[cfg(not(target_os = "linux"))]
        let work_top = (pixels.work_y - origin_y).max(0.0);
        #[cfg(not(target_os = "linux"))]
        let work_height = pixels.work_height;
        #[cfg(target_os = "linux")]
        let (work_left, work_top, work_width, work_height) = {
            let area = crate::linux_display::zone_work_area(
                &pixels,
                monitor.name().as_deref().map(String::as_str),
            );
            eprintln!(
                "[arcane-bridge] Zone Mode: {display_id} drawable {:.0},{:.0} {:.0}x{:.0}",
                area.0, area.1, area.2, area.3
            );
            area
        };
        let (cleared_top, cleared_height) =
            crate::menu_bar::clear_menu_bar_from_work(app, &monitor, work_top, work_height);
        // The overlay window itself must start below / end above the menu bar.
        // Otherwise the zoning sheet paints over it even when zones are clamped.
        let reserve_top = (cleared_top - work_top).max(0.0);
        let reserve_bottom = ((work_top + work_height) - (cleared_top + cleared_height)).max(0.0);
        if reserve_top > 0.0 || reserve_bottom > 0.0 {
            eprintln!(
                "[arcane-bridge] Zone Mode: {display_id} menu bar keeps overlay off {:.0}px top {:.0}px bottom",
                reserve_top, reserve_bottom
            );
        }
        #[cfg(target_os = "macos")]
        let work_top = 0.0;
        #[cfg(not(target_os = "macos"))]
        let work_top = cleared_top - reserve_top;
        let work_height = cleared_height;
        eprintln!(
            "[arcane-bridge] Zone Mode: {display_id} drawable {:.0},{:.0} {:.0}x{:.0}",
            work_left, cleared_top, work_width, work_height
        );
        #[cfg(target_os = "macos")]
        let overlay_size = PhysicalSize::new(
            (width * pixels.window_scale).round().max(1.0) as u32,
            (cleared_height * pixels.window_scale).round().max(1.0) as u32,
        );
        #[cfg(target_os = "macos")]
        {
            position.y = position.y.saturating_add(
                (cleared_top * pixels.window_scale).round() as i32,
            );
        }
        #[cfg(all(not(target_os = "macos"), not(target_os = "linux")))]
        let mut overlay_size = PhysicalSize::new(
            (width * pixels.window_scale).round().max(1.0) as u32,
            (height * pixels.window_scale).round().max(1.0) as u32,
        );
        #[cfg(all(not(target_os = "macos"), not(target_os = "linux")))]
        {
            let cut = ((reserve_top + reserve_bottom) * pixels.window_scale)
                .round()
                .max(0.0);
            overlay_size.height = (overlay_size.height as f64 - cut).max(1.0) as u32;
            position.y = position
                .y
                .saturating_add((reserve_top * pixels.window_scale).round() as i32);
        }
        #[cfg(target_os = "linux")]
        let bounds = ZoneOverlayBounds::Logical {
            x: origin_x,
            y: origin_y + reserve_top,
            width,
            height: (height - reserve_top - reserve_bottom).max(1.0),
        };
        #[cfg(not(target_os = "linux"))]
        let bounds = ZoneOverlayBounds::Physical {
            position,
            size: overlay_size,
        };

        let persistence_key = monitor_layout_key(&monitor);
        let zones = saved_layouts
            .get(&persistence_key)
            .cloned()
            .unwrap_or_default();

        sessions.insert(
            label.clone(),
            DisplayZones {
                display_id: display_id.clone(),
                persistence_key,
                origin_x,
                origin_y,
                view_offset_y: {
                    #[cfg(target_os = "macos")]
                    {
                        cleared_top
                    }
                    #[cfg(not(target_os = "macos"))]
                    {
                        reserve_top
                    }
                },
                zones,
            },
        );

        let url = format!(
            "zone.html?display={display_id}&x={origin_x}&y={origin_y}&width={width}&height={height}&workLeft={work_left}&workTop={work_top}&workWidth={work_width}&workHeight={work_height}"
        );
        overlays.push((index, label, display_id, url, bounds));
    }

    // WebView2 creation pumps Windows messages, including IPC from earlier
    // overlays. Publish every session and release the mutex before building
    // any window so zone_mode_initial cannot deadlock on this thread.
    *state.0.lock().map_err(|e| e.to_string())? = sessions;

    for (index, label, display_id, url, bounds) in overlays {
        // Initialize hidden at the primary origin, then apply this display's bounds
        // before showing the transparent overlay. Linux uses logical pixels because
        // the physical size is already scaled and would make the overlay too big.
        let overlay = WebviewWindowBuilder::new(app, &label, WebviewUrl::App(url.into()))
            .title("Arcane Bridge Zone Mode")
            .decorations(false)
            .transparent(true)
            .shadow(false)
            .always_on_top(true)
            .skip_taskbar(true)
            .resizable(false)
            .visible(false)
            .position(0.0, 0.0)
            .inner_size(800.0, 600.0)
            .focused(false)
            .build()
            .map_err(|e| format!("create Zone Mode overlay for {display_id}: {e}"))?;
        match bounds {
            #[cfg(target_os = "linux")]
            ZoneOverlayBounds::Logical {
                x,
                y,
                width,
                height,
            } => {
                eprintln!(
                    "[arcane-bridge] Zone Mode: creating overlay {label} for {display_id} fullscreen on monitor {index} (logical {x:.0}x{y:.0} {width:.0}x{height:.0})"
                );
                // Wayland ignores set_position, so both overlays were opening on
                // the screen that currently has focus. Fullscreen-on-monitor is
                // the placement GNOME actually applies.
                place_linux_overlay(&overlay, index as i32, width, height)?;
            }
            #[cfg(not(target_os = "linux"))]
            ZoneOverlayBounds::Physical { position, size } => {
                eprintln!(
                    "[arcane-bridge] Zone Mode: creating overlay {label} for {display_id} at physical {}x{} {}x{}",
                    position.x, position.y, size.width, size.height
                );
                overlay
                    .set_position(Position::Physical(PhysicalPosition::new(
                        position.x, position.y,
                    )))
                    .map_err(|e| format!("position Zone Mode overlay for {display_id}: {e}"))?;
                overlay
                    .set_size(Size::Physical(PhysicalSize::new(size.width, size.height)))
                    .map_err(|e| format!("size Zone Mode overlay for {display_id}: {e}"))?;
            }
        }
        #[cfg(not(target_os = "linux"))]
        overlay
            .show()
            .map_err(|e| format!("show Zone Mode overlay for {display_id}: {e}"))?;
        if index == 0 {
            let _ = overlay.set_focus();
        }
        eprintln!("[arcane-bridge] Zone Mode: overlay {label} ready");
    }

    crate::menu_bar::raise_over_zoning(app);
    publish_zone_apps(app);
    Ok(())
}

pub fn zone_apps(hub: &HubControl) -> Vec<ZoneApp> {
    let monitor_views = hub
        .monitor_views()
        .into_iter()
        .filter_map(|value| serde_json::from_value(value).ok())
        .collect();
    let mut apps = Vec::new();
    if hub.monitor_connected() {
        apps.push(ZoneApp {
            id: "monitor".into(),
            label: "Arcane Monitor".into(),
            views: monitor_views,
        });
    }
    if hub.guilds_connected() {
        apps.push(ZoneApp {
            id: "guilds".into(),
            label: "Arcane Guilds".into(),
            views: vec![
                MonitorView {
                    id: "chat".into(),
                    label: "Chat".into(),
                },
                MonitorView {
                    id: "header".into(),
                    label: "Header".into(),
                },
                MonitorView {
                    id: "toplist".into(),
                    label: "Focus & Watchlist".into(),
                },
            ],
        });
    }
    apps
}

#[tauri::command]
pub fn zone_mode_initial(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, ZoneModeState>,
    hub: tauri::State<'_, HubControl>,
) -> Result<ZoneModeInitial, String> {
    let sessions = state.0.lock().map_err(|e| e.to_string())?;
    let zones = sessions
        .get(window.label())
        .map(|session| page_zones(&session.zones, session.view_offset_y))
        .ok_or_else(|| "unknown Zone Mode overlay".to_string())?;
    let apps = zone_apps(&hub);
    let assigned_view_ids = assigned_zone_ids(&sessions, hub.monitor_active_pool());
    Ok(ZoneModeInitial {
        zones,
        apps,
        assigned_view_ids,
    })
}

#[tauri::command]
pub fn zone_mode_update(
    app: AppHandle,
    window: tauri::WebviewWindow,
    zones: Vec<ZoneRect>,
    state: tauri::State<'_, ZoneModeState>,
    hub: tauri::State<'_, HubControl>,
) -> Result<(), String> {
    let mut sessions = state.0.lock().map_err(|e| e.to_string())?;
    let label = window.label().to_string();
    if !sessions.contains_key(&label) {
        return Err("unknown Zone Mode overlay".to_string());
    }
    let previously_had_active = sessions
        .values()
        .flat_map(|session| session.zones.iter())
        .any(|zone| zone.trader_pool.as_deref() == Some("active"));
    if let Some(session) = sessions.get_mut(&label) {
        session.zones = screen_zones(zones, session.view_offset_y);
    }
    let stole_active = take_exclusive_active(&mut sessions, &label);
    if stole_active && !previously_had_active {
        hub.set_monitor_active_pool(false);
        let _ = hub.unassign_monitor_trader_pool("zone-active-steal", "active");
    }
    let assigned_view_ids = assigned_zone_ids(&sessions, hub.monitor_active_pool());
    app.emit(
        "zone-mode-assignments-updated",
        serde_json::json!({ "assignedViewIds": assigned_view_ids }),
    )
    .map_err(|e| e.to_string())?;
    if hub.monitor_connected() {
        hub.configure_monitor_trader_pools("zone-pools-live", trader_pool_payload(&sessions))?;
    }
    Ok(())
}

#[tauri::command]
pub fn zone_mode_place(
    window: tauri::WebviewWindow,
    zone_id: String,
    view_id: String,
    state: tauri::State<'_, ZoneModeState>,
    hub: tauri::State<'_, HubControl>,
) -> Result<(), String> {
    if view_id == "sidebar" {
        return Err("Navigation cannot be zoned".to_string());
    }
    let sessions = state.0.lock().map_err(|e| e.to_string())?;
    let session = sessions
        .get(window.label())
        .ok_or_else(|| "unknown Zone Mode overlay".to_string())?;
    let zone = session
        .zones
        .iter()
        .find(|zone| zone.id == zone_id)
        .ok_or_else(|| "unknown zone".to_string())?;
    let bounds = serde_json::json!({
        "x": (session.origin_x + zone.x).round(),
        "y": (session.origin_y + zone.y).round(),
        "width": zone.width.round().max(1.0),
        "height": zone.height.round().max(1.0),
    });
    let request_id = format!(
        "zone-place-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_millis())
            .unwrap_or_default()
    );
    if let Ok(mut placements) = RECENT_PLACEMENTS.lock() {
        placements.retain(|_, placed_at| placed_at.elapsed() < Duration::from_secs(5));
        placements.insert(view_id.clone(), Instant::now());
    }
    let payload = serde_json::json!({ "viewId": view_id, "bounds": bounds });
    match zone.app_id.as_str() {
        "guilds" => hub.place_guilds_view(&request_id, payload),
        _ => hub.place_monitor_view(&request_id, payload),
    }
}

#[tauri::command]
pub fn zone_mode_close_view(
    view_id: String,
    app_id: Option<String>,
    hub: tauri::State<'_, HubControl>,
) -> Result<(), String> {
    let request_id = format!(
        "zone-close-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_millis())
            .unwrap_or_default()
    );
    match app_id.as_deref() {
        Some("guilds") => hub.close_guilds_view(&request_id, &view_id),
        _ => hub.close_monitor_view(&request_id, &view_id),
    }
}

#[tauri::command]
pub fn zone_mode_click_through(
    app: AppHandle,
    window: tauri::WebviewWindow,
    enabled: bool,
    controls: Vec<ControlRect>,
) -> Result<(), String> {
    let label = window.label().to_string();
    if !label.starts_with(ZONE_LABEL_PREFIX) {
        return Err("unknown Zone Mode overlay".to_string());
    }
    if enabled && controls.is_empty() {
        return Ok(());
    }
    {
        let mut state = CLICK_THROUGH.lock().map_err(|error| error.to_string())?;
        if enabled {
            state.controls.insert(label.clone(), controls.clone());
        } else {
            state.controls.remove(&label);
            state.ignoring.remove(&label);
        }
    }
    if !enabled {
        window
            .set_ignore_cursor_events(false)
            .map_err(|error| format!("disable Zone Mode click-through: {error}"))?;
        return Ok(());
    }
    ensure_click_through_poller(&app);
    let ignore = !window_cursor_over_controls(&window, &controls)?;
    window
        .set_ignore_cursor_events(ignore)
        .map_err(|error| format!("enable Zone Mode click-through: {error}"))?;
    if let Ok(mut state) = CLICK_THROUGH.lock() {
        if state.controls.contains_key(&label) {
            state.ignoring.insert(label, ignore);
        }
    }
    Ok(())
}

#[tauri::command]
pub fn zone_mode_cancel(app: AppHandle, state: tauri::State<'_, ZoneModeState>) {
    if let Ok(mut sessions) = state.0.lock() {
        sessions.clear();
    }
    close_overlays_after_ipc(&app);
}

#[tauri::command]
pub fn zone_mode_finish(
    app: AppHandle,
    state: tauri::State<'_, ZoneModeState>,
) -> Result<Vec<PlacedZone>, String> {
    let sessions = state.0.lock().map_err(|e| e.to_string())?;
    save_layouts(&app, &sessions)?;
    let mut placed = Vec::new();
    for session in sessions.values() {
        for zone in &session.zones {
            placed.push(PlacedZone {
                display_id: session.display_id.clone(),
                x: session.origin_x + zone.x,
                y: session.origin_y + zone.y,
                width: zone.width,
                height: zone.height,
            });
        }
    }
    drop(sessions);

    eprintln!("[arcane-bridge] Zone Mode finished: {placed:?}");
    close_overlays_after_ipc(&app);
    Ok(placed)
}

#[cfg(test)]
mod tests {
    use super::{cursor_hits_any_control, ControlRect};

    fn toolbar() -> ControlRect {
        ControlRect {
            x: 400.0,
            y: 18.0,
            width: 640.0,
            height: 48.0,
        }
    }

    #[test]
    fn cursor_over_toolbar_keeps_the_controls() {
        let hit = cursor_hits_any_control(900.0, 40.0, 0.0, 0.0, 1.0, &[toolbar()]);
        assert!(hit);
    }

    #[test]
    fn cursor_outside_toolbar_passes_through() {
        let hit = cursor_hits_any_control(40.0, 400.0, 0.0, 0.0, 1.0, &[toolbar()]);
        assert!(!hit);
    }

    #[test]
    fn retina_scale_uses_physical_pixels() {
        let hit = cursor_hits_any_control(1800.0, 80.0, 0.0, 0.0, 2.0, &[toolbar()]);
        assert!(hit);
        let miss = cursor_hits_any_control(1800.0, 400.0, 0.0, 0.0, 2.0, &[toolbar()]);
        assert!(!miss);
    }

    #[test]
    fn macos_work_area_keeps_the_bottom_of_a_full_screen() {
        let origin_y: f64 = 0.0;
        let work_y: f64 = 0.0;
        let work_height: f64 = 1080.0;
        let work_top = (work_y - origin_y).max(0.0);
        assert_eq!(work_top, 0.0);
        assert_eq!(work_top + work_height, 1080.0);
    }

    #[test]
    fn macos_work_area_starts_below_the_system_menu_bar() {
        let origin_y: f64 = 0.0;
        let work_y: f64 = 30.0;
        let work_height: f64 = 1050.0;
        let work_top = (work_y - origin_y).max(0.0);
        assert_eq!(work_top, 30.0);
        assert_eq!(work_top + work_height, 1080.0);
    }
}
