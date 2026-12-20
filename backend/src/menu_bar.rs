//! Full-width menu bar along one screen edge.
//!
//! The tray menu turns it on or off, picks the screen, and picks top or bottom.
//! The choice is saved and applied again on the next launch.

use std::{
    fs,
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex, MutexGuard,
    },
};

use serde::{Deserialize, Serialize};
use tauri::menu::{CheckMenuItem, ContextMenu, IsMenuItem, Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::{AppHandle, Manager, Position, WebviewUrl, WebviewWindowBuilder};

use crate::linux_display::monitor_pixels;
use crate::shell_visibility::apply_tray_only_shell;
use crate::zone_mode::monitor_layout_key;

pub const MENU_BAR_LABEL: &str = "menu-bar";
const BAR_HEIGHT_PX: f64 = 32.0;
const SCREEN_ID_PREFIX: &str = "menu-bar:screen:";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BarEdge {
    Top,
    Bottom,
}

impl Default for BarEdge {
    fn default() -> Self {
        Self::Top
    }
}

impl BarEdge {
    fn as_str(self) -> &'static str {
        match self {
            Self::Top => "top",
            Self::Bottom => "bottom",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MenuBarSettings {
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    #[serde(default)]
    pub screen_key: Option<String>,
    #[serde(default)]
    pub edge: BarEdge,
    #[serde(default = "default_enabled")]
    pub show_session: bool,
    #[serde(default = "default_enabled")]
    pub show_market: bool,
    #[serde(default = "default_enabled")]
    pub show_relative: bool,
    #[serde(default = "default_enabled")]
    pub show_resonance: bool,
    #[serde(default = "default_enabled")]
    pub show_label: bool,
    #[serde(default = "default_enabled")]
    pub show_clock: bool,
    #[serde(default = "default_enabled")]
    pub show_infobar: bool,
    #[serde(default = "default_post_duration")]
    pub post_duration_secs: u64,
    #[serde(default = "default_enabled")]
    pub alert: bool,
    /// Stay above other windows. Off until the tray item is checked.
    #[serde(default)]
    pub always_on_top: bool,
    /// Left-to-right order of the pieces that can move. The logo stays first.
    #[serde(default = "default_section_order")]
    pub section_order: Vec<String>,
}

fn default_enabled() -> bool {
    true
}

fn default_post_duration() -> u64 {
    15
}

const POST_DURATIONS: &[u64] = &[5, 10, 15, 30];

pub fn normalize_post_duration(secs: u64) -> u64 {
    if POST_DURATIONS.contains(&secs) {
        secs
    } else {
        default_post_duration()
    }
}

fn default_section_order() -> Vec<String> {
    ["session", "clock", "market", "relative", "resonance"]
        .into_iter()
        .map(str::to_string)
        .collect()
}

const MOVABLE_SECTIONS: &[&str] = &["session", "clock", "market", "relative", "resonance"];

/// Keep known sections, drop duplicates and unknown ids, then fill any that were missing.
pub fn normalize_section_order(order: &[String]) -> Vec<String> {
    let mut kept = Vec::new();
    for id in order {
        if MOVABLE_SECTIONS.contains(&id.as_str()) && !kept.iter().any(|seen: &String| seen == id) {
            kept.push(id.clone());
        }
    }
    for id in MOVABLE_SECTIONS {
        if !kept.iter().any(|seen| seen == id) {
            kept.push((*id).to_string());
        }
    }
    kept
}

impl Default for MenuBarSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            screen_key: None,
            edge: BarEdge::Top,
            show_session: true,
            show_market: true,
            show_relative: true,
            show_resonance: true,
            show_label: true,
            show_clock: true,
            show_infobar: true,
            post_duration_secs: default_post_duration(),
            alert: true,
            always_on_top: false,
            section_order: default_section_order(),
        }
    }
}

pub struct MenuBarState {
    inner: Mutex<MenuBarSettings>,
    monitor_connected: AtomicBool,
    glass_connected: AtomicBool,
    market_temp: Mutex<String>,
    session_label: Mutex<String>,
    /// Latest SPY, IWM, and IWM−SPY percent changes from Glass.
    quotes: Mutex<(Option<f64>, Option<f64>, Option<f64>)>,
    /// Latest Market heat and Leader heat from Glass resonance.
    resonance: Mutex<(Option<f64>, Option<f64>)>,
    /// Latest Glass briefing stories for the infobar.
    stories: Mutex<Vec<GlassStory>>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct InfobarChip {
    pub label: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct InfobarChart {
    pub symbol: String,
    pub change: f64,
}

/// One infobar line. `app` is the route id (`glass`). `label` is the name shown once at the front.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct GlassStory {
    pub app: String,
    pub label: String,
    pub section: String,
    pub headline: String,
    pub impact: String,
    pub chips: Vec<InfobarChip>,
    pub charts: Vec<InfobarChart>,
    pub id: String,
}

pub fn stories_from_glass_payload(payload: &serde_json::Value) -> Vec<GlassStory> {
    let chips = chips_from(payload.get("chips"));
    let charts = charts_from(payload.get("charts"));
    let label = display_label(text_field(payload, "label"), "glass");
    let section = section_name(text_field(payload, "section"), "Stories");
    let mut stories = Vec::new();
    let Some(rows) = payload.get("stories").and_then(|value| value.as_array()) else {
        return stories;
    };
    for row in rows.iter().take(8) {
        let headline = clip_chars(&text_field(row, "headline"), 180);
        if headline.is_empty() {
            continue;
        }
        let id = clip_chars(&text_field(row, "id"), 80);
        stories.push(GlassStory {
            app: "glass".to_string(),
            label: label.clone(),
            section: section.clone(),
            headline: headline.clone(),
            impact: clip_chars(&text_field(row, "impact"), 40),
            chips: row.get("chips").map(|value| chips_from(Some(value))).unwrap_or_else(|| chips.clone()),
            charts: row.get("charts").map(|value| charts_from(Some(value))).unwrap_or_else(|| charts.clone()),
            id: if id.is_empty() { headline } else { id },
        });
    }
    stories
}

pub fn posts_from_infobar_payload(payload: &serde_json::Value) -> Vec<GlassStory> {
    let mut posts = Vec::new();
    let Some(rows) = payload.get("posts").and_then(|value| value.as_array()) else {
        return posts;
    };
    for row in rows.iter().take(8) {
        let app = text_field(row, "app").to_ascii_lowercase();
        if app.is_empty() || app.chars().count() > 24 || !app.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '-') {
            continue;
        }
        let text = text_field(row, "text");
        let headline = clip_chars(&if text.is_empty() { text_field(row, "headline") } else { text }, 180);
        if headline.is_empty() {
            continue;
        }
        let id = clip_chars(&text_field(row, "id"), 80);
        posts.push(GlassStory {
            label: display_label(text_field(row, "label"), &app),
            section: section_name(text_field(row, "section"), ""),
            app,
            headline: headline.clone(),
            impact: clip_chars(&text_field(row, "impact"), 40),
            chips: chips_from(row.get("chips")),
            charts: charts_from(row.get("charts")),
            id: if id.is_empty() { headline } else { id },
        });
    }
    posts
}

fn text_field(value: &serde_json::Value, key: &str) -> String {
    value.get(key).and_then(|item| item.as_str()).unwrap_or("").trim().to_string()
}

fn display_label(given: String, app: &str) -> String {
    if !given.is_empty() {
        return clip_chars(&given, 24);
    }
    match app {
        "glass" => "Glass".to_string(),
        other => {
            let mut chars = other.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().to_string() + chars.as_str(),
                None => "App".to_string(),
            }
        }
    }
}

fn section_name(given: String, default_name: &str) -> String {
    if given.is_empty() { default_name.to_string() } else { clip_chars(&given, 24) }
}

fn chips_from(value: Option<&serde_json::Value>) -> Vec<InfobarChip> {
    let mut chips = Vec::new();
    let Some(rows) = value.and_then(|item| item.as_array()) else {
        return chips;
    };
    for row in rows.iter().take(4) {
        let label = clip_chars(&text_field(row, "label"), 16);
        let name = clip_chars(&text_field(row, "name"), 32);
        if label.is_empty() || name.is_empty() {
            continue;
        }
        chips.push(InfobarChip { label, name });
    }
    chips
}

fn charts_from(value: Option<&serde_json::Value>) -> Vec<InfobarChart> {
    let mut charts = Vec::new();
    let Some(rows) = value.and_then(|item| item.as_array()) else {
        return charts;
    };
    for row in rows.iter().take(8) {
        let symbol = text_field(row, "symbol").to_uppercase();
        if symbol.len() > 5 || symbol.is_empty() || !symbol.chars().all(|ch| ch.is_ascii_alphabetic()) {
            continue;
        }
        let Some(change) = row.get("change").and_then(|item| item.as_f64()).filter(|value| value.is_finite()) else {
            continue;
        };
        let change = (change * 100.0).round() / 100.0;
        if charts.iter().any(|chart| chart.symbol == symbol) {
            continue;
        }
        charts.push(InfobarChart { symbol, change });
    }
    charts
}

fn clip_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars { text.to_string() } else { text.chars().take(max_chars).collect() }
}

impl MenuBarState {
    pub fn load(app: &AppHandle) -> Self {
        Self {
            inner: Mutex::new(read_settings(app)),
            monitor_connected: AtomicBool::new(false),
            glass_connected: AtomicBool::new(false),
            market_temp: Mutex::new("normal".to_string()),
            session_label: Mutex::new(String::new()),
            quotes: Mutex::new((None, None, None)),
            resonance: Mutex::new((None, None)),
            stories: Mutex::new(Vec::new()),
        }
    }
}

/// Monitor header names. `balanced` is the stored alias for `normal`.
pub fn normalize_market_temp(raw: Option<&str>) -> Option<&'static str> {
    match raw.unwrap_or("").trim().to_ascii_lowercase().as_str() {
        "hot" => Some("hot"),
        "warm" => Some("warm"),
        "cool" => Some("cool"),
        "cold" => Some("cold"),
        "normal" | "balanced" => Some("normal"),
        _ => None,
    }
}

/// Labels the scanner header already uses. Anything else is ignored.
pub fn normalize_session_label(raw: Option<&str>) -> Option<&'static str> {
    match raw.unwrap_or("").trim().to_ascii_uppercase().as_str() {
        "MARKET CLOSED" => Some("MARKET CLOSED"),
        "OVERNIGHT" => Some("OVERNIGHT"),
        "PRE MARKET" => Some("PRE MARKET"),
        "OPEN MARKET" => Some("OPEN MARKET"),
        "POST MARKET" => Some("POST MARKET"),
        _ => None,
    }
}

/// Session text is shown only when the user left it on and Monitor is connected.
pub fn session_shown(show_session: bool, monitor_connected: bool) -> bool {
    show_session && monitor_connected
}

/// A Glass quote is shown only when the user left it on and Glass is connected.
pub fn quote_shown(enabled: bool, glass_connected: bool) -> bool {
    enabled && glass_connected
}

/// Market heat is required. Leader heat falls back to 0 when Glass omits it.
pub fn resonance_values(payload: &serde_json::Value) -> Option<(f64, f64)> {
    let heat = payload.get("heat").and_then(serde_json::Value::as_f64)?;
    if !heat.is_finite() {
        return None;
    }
    let leader_heat = payload
        .get("leaderHeat")
        .and_then(serde_json::Value::as_f64)
        .filter(|value| value.is_finite())
        .unwrap_or(0.0);
    Some((heat, leader_heat))
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BarRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// Logical rectangle for the bar. Insets keep it clear of the OS bar on that edge.
pub fn bar_rect(
    origin_x: f64,
    origin_y: f64,
    screen_width: f64,
    screen_height: f64,
    edge: BarEdge,
    top_inset: f64,
    bottom_inset: f64,
) -> BarRect {
    let height = BAR_HEIGHT_PX;
    let span = screen_height.max(height);
    let y = match edge {
        BarEdge::Top => origin_y + top_inset.max(0.0),
        BarEdge::Bottom => origin_y + span - bottom_inset.max(0.0) - height,
    };
    BarRect {
        x: origin_x,
        y: y.clamp(origin_y, origin_y + span - height),
        width: screen_width.max(1.0),
        height,
    }
}

/// Shrink a zoning work area so it does not cover the menu bar on that edge.
/// `bar_top` uses the same origin as `work_top`.
pub fn work_area_without_bar(
    enabled: bool,
    on_this_screen: bool,
    edge: BarEdge,
    work_top: f64,
    work_height: f64,
    bar_top: f64,
    bar_height: f64,
) -> (f64, f64) {
    if !enabled || !on_this_screen || bar_height <= 0.0 {
        return (work_top, work_height);
    }
    let bar_bottom = bar_top + bar_height;
    let work_bottom = work_top + work_height;
    match edge {
        BarEdge::Top => {
            let top = work_top.max(bar_bottom);
            (top, (work_bottom - top).max(1.0))
        }
        BarEdge::Bottom => {
            let bottom = work_bottom.min(bar_top);
            (work_top, (bottom - work_top).max(1.0))
        }
    }
}

/// True when the menu bar's center sits on this monitor.
pub fn bar_center_on_monitor(
    monitor_x: f64,
    monitor_y: f64,
    monitor_width: f64,
    monitor_height: f64,
    bar_x: f64,
    bar_y: f64,
    bar_width: f64,
    bar_height: f64,
) -> bool {
    let center_x = bar_x + bar_width / 2.0;
    let center_y = bar_y + bar_height / 2.0;
    center_x >= monitor_x
        && center_x < monitor_x + monitor_width
        && center_y >= monitor_y
        && center_y < monitor_y + monitor_height
}

/// Top or bottom from where the bar actually sits on that screen.
pub fn edge_from_bar_on_monitor(monitor_height: f64, bar_top: f64, bar_height: f64) -> BarEdge {
    let bar_center = bar_top + bar_height / 2.0;
    if bar_center < monitor_height / 2.0 {
        BarEdge::Top
    } else {
        BarEdge::Bottom
    }
}

fn live_menu_bar_window(app: &AppHandle) -> Option<tauri::WebviewWindow> {
    let window = app.get_webview_window(MENU_BAR_LABEL)?;
    if window.is_visible().ok()? {
        Some(window)
    } else {
        None
    }
}

fn live_menu_bar_on_monitor(
    app: &AppHandle,
    monitor: &tauri::Monitor,
) -> Option<(BarEdge, f64, f64)> {
    let window = live_menu_bar_window(app)?;
    let position = window.outer_position().ok()?;
    let size = window.outer_size().ok()?;
    let scale = monitor.scale_factor().max(0.01);
    let monitor_position = monitor.position();
    let monitor_size = monitor.size();
    let monitor_x = monitor_position.x as f64 / scale;
    let monitor_y = monitor_position.y as f64 / scale;
    let monitor_width = monitor_size.width as f64 / scale;
    let monitor_height = monitor_size.height as f64 / scale;
    let bar_x = position.x as f64 / scale;
    let bar_y = position.y as f64 / scale;
    let bar_width = size.width as f64 / scale;
    let bar_height = size.height as f64 / scale;
    if !bar_center_on_monitor(
        monitor_x,
        monitor_y,
        monitor_width,
        monitor_height,
        bar_x,
        bar_y,
        bar_width,
        bar_height,
    ) {
        return None;
    }
    let bar_top = bar_y - monitor_y;
    Some((
        edge_from_bar_on_monitor(monitor_height, bar_top, bar_height),
        bar_top,
        bar_height,
    ))
}

fn planned_menu_bar_on_monitor(
    app: &AppHandle,
    monitor: &tauri::Monitor,
    settings: &MenuBarSettings,
) -> Option<(BarEdge, f64, f64)> {
    let monitors = app.available_monitors().unwrap_or_default();
    let keys: Vec<String> = monitors.iter().map(monitor_layout_key).collect();
    let chosen = chosen_screen_index(
        &keys,
        primary_index(app, &monitors),
        settings.screen_key.as_deref(),
    );
    let on_this_screen = keys
        .get(chosen)
        .is_some_and(|key| key == &monitor_layout_key(monitor));
    if !on_this_screen {
        return None;
    }
    let pixels = monitor_pixels(monitor);
    let (top_inset, bottom_inset) =
        edge_insets(&pixels, monitor.name().as_deref().map(String::as_str));
    let bar = bar_rect(
        0.0,
        0.0,
        pixels.width,
        pixels.height,
        settings.edge,
        top_inset,
        bottom_inset,
    );
    Some((settings.edge, bar.y, bar.height))
}

pub(crate) fn clear_menu_bar_from_work(
    app: &AppHandle,
    monitor: &tauri::Monitor,
    work_top: f64,
    work_height: f64,
) -> (f64, f64) {
    let settings = current_settings(app);
    if !settings.enabled {
        return (work_top, work_height);
    }
    let placed = if live_menu_bar_window(app).is_some() {
        live_menu_bar_on_monitor(app, monitor)
    } else {
        planned_menu_bar_on_monitor(app, monitor, &settings)
    };
    let Some((edge, bar_top, bar_height)) = placed else {
        return (work_top, work_height);
    };
    work_area_without_bar(
        true,
        true,
        edge,
        work_top,
        work_height,
        bar_top,
        bar_height,
    )
}

/// Which listed screen the saved key selects. A missing screen falls back to primary.
pub fn chosen_screen_index(keys: &[String], primary_index: usize, saved: Option<&str>) -> usize {
    if let Some(saved) = saved.filter(|key| !key.is_empty()) {
        if let Some(index) = keys.iter().position(|key| key == saved) {
            return index;
        }
    }
    if primary_index < keys.len() {
        primary_index
    } else {
        0
    }
}

pub fn screen_menu_label(name: Option<&str>, index: usize, duplicate: bool) -> String {
    let base = name.unwrap_or("").trim();
    let label = if base.is_empty() {
        format!("Screen {}", index + 1)
    } else if duplicate {
        format!("{base} {}", index + 1)
    } else {
        base.to_string()
    };
    label.replace('&', "&&")
}

pub fn apply_menu_bar(app: &AppHandle) -> Result<(), String> {
    let settings = current_settings(app);
    let Some(window) = app.get_webview_window(MENU_BAR_LABEL) else {
        if !settings.enabled {
            return Ok(());
        }
        return create_menu_bar(app, &settings);
    };
    if !settings.enabled {
        window
            .hide()
            .map_err(|error| format!("hide menu bar: {error}"))?;
        apply_tray_only_shell(app);
        return Ok(());
    }
    place_existing(app, &window, &settings)?;
    let _ = window.set_always_on_top(settings.always_on_top);
    window
        .show()
        .map_err(|error| format!("show menu bar: {error}"))?;
    sync_edge(&window, settings.edge);
    sync_session(app, &window, &settings);
    sync_chrome(&window, &settings);
    sync_quotes(app, &window, &settings);
    sync_resonance(app, &window, &settings);
    sync_stories(app, &window, &settings);
    sync_edge_line(app, &window);
    apply_tray_only_shell(app);
    Ok(())
}

fn glass_connected(app: &AppHandle) -> bool {
    app.state::<MenuBarState>()
        .glass_connected
        .load(Ordering::SeqCst)
}

fn quote_pair(app: &AppHandle) -> (Option<f64>, Option<f64>, Option<f64>) {
    *app.state::<MenuBarState>()
        .quotes
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
}

pub fn set_glass_connected(app: &AppHandle, connected: bool) {
    app.state::<MenuBarState>()
        .glass_connected
        .store(connected, Ordering::SeqCst);
    if !connected {
        *app.state::<MenuBarState>()
            .stories
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = Vec::new();
    }
    let settings = current_settings(app);
    if let Some(window) = app.get_webview_window(MENU_BAR_LABEL) {
        sync_quotes(app, &window, &settings);
        sync_resonance(app, &window, &settings);
        sync_stories(app, &window, &settings);
    }
}

pub fn set_glass_stories(app: &AppHandle, stories: Vec<GlassStory>) {
    let stories: Vec<GlassStory> = stories
        .into_iter()
        .filter(|story| !story.headline.trim().is_empty())
        .take(8)
        .collect();
    if stories.is_empty() {
        return;
    }
    let state = app.state::<MenuBarState>();
    let mut saved = state.stories.lock().unwrap_or_else(|poison| poison.into_inner());
    saved.retain(|story| {
        !stories
            .iter()
            .any(|next| next.app == story.app && next.section == story.section)
    });
    saved.extend(stories);
    if saved.len() > 24 {
        let extra = saved.len() - 24;
        saved.drain(0..extra);
    }
    drop(saved);
    let settings = current_settings(app);
    if let Some(window) = app.get_webview_window(MENU_BAR_LABEL) {
        sync_stories(app, &window, &settings);
    }
}

pub fn set_glass_quotes(app: &AppHandle, spy: f64, iwm: f64, relative: f64) {
    if !spy.is_finite() || !iwm.is_finite() || !relative.is_finite() {
        return;
    }
    *app.state::<MenuBarState>()
        .quotes
        .lock()
        .unwrap_or_else(|poison| poison.into_inner()) = (Some(spy), Some(iwm), Some(relative));
    let settings = current_settings(app);
    if let Some(window) = app.get_webview_window(MENU_BAR_LABEL) {
        sync_quotes(app, &window, &settings);
    }
}

pub fn set_glass_resonance(app: &AppHandle, heat: f64, leader_heat: f64) {
    if !heat.is_finite() || !leader_heat.is_finite() {
        return;
    }
    *app.state::<MenuBarState>()
        .resonance
        .lock()
        .unwrap_or_else(|poison| poison.into_inner()) = (Some(heat), Some(leader_heat));
    let settings = current_settings(app);
    if let Some(window) = app.get_webview_window(MENU_BAR_LABEL) {
        sync_resonance(app, &window, &settings);
    }
}

fn js_number(value: Option<f64>) -> String {
    match value {
        Some(value) if value.is_finite() => value.to_string(),
        _ => "null".to_string(),
    }
}

fn flag(on: bool) -> &'static str {
    if on { "on" } else { "off" }
}

fn sync_chrome(window: &tauri::WebviewWindow, settings: &MenuBarSettings) {
    let _ = window.eval(format!(
        "document.body.dataset.label = '{}'; document.body.dataset.clock = '{}'; document.body.dataset.infobar = '{}'; document.body.dataset.alert = '{}'; if (window.setPostDuration) window.setPostDuration({}); if (window.applyChrome) window.applyChrome();",
        flag(settings.show_label),
        flag(settings.show_clock),
        flag(settings.show_infobar),
        flag(settings.alert),
        normalize_post_duration(settings.post_duration_secs)
    ));
}

fn sync_stories(app: &AppHandle, window: &tauri::WebviewWindow, settings: &MenuBarSettings) {
    let stories = if settings.show_infobar {
        app.state::<MenuBarState>()
            .stories
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
    } else {
        Vec::new()
    };
    let posts: Vec<_> = stories
        .iter()
        .map(|story| {
            serde_json::json!({
                "app": story.app,
                "label": story.label,
                "section": story.section,
                "text": story.headline,
                "kind": if story.app == "glass" { "story" } else { "post" },
                "id": story.id,
                "impact": story.impact,
                "chips": story.chips,
                "charts": story.charts,
            })
        })
        .collect();
    let payload = serde_json::to_string(&posts).unwrap_or_else(|_| "[]".to_string());
    let _ = window.eval(format!(
        "if (window.setGlassStories) window.setGlassStories({payload});"
    ));
}

fn sync_quotes(app: &AppHandle, window: &tauri::WebviewWindow, settings: &MenuBarSettings) {
    let connected = glass_connected(app);
    let (spy, iwm, relative) = quote_pair(app);
    let on = if quote_shown(settings.show_market, connected) {
        "true"
    } else {
        "false"
    };
    let relative_on = if quote_shown(settings.show_relative, connected) {
        "true"
    } else {
        "false"
    };
    let _ = window.eval(format!(
        "if (window.setGlassQuotes) window.setGlassQuotes({{ on: {on}, relativeOn: {relative_on}, spy: {}, iwm: {}, relative: {} }});",
        js_number(spy),
        js_number(iwm),
        js_number(relative)
    ));
}

fn resonance_pair(app: &AppHandle) -> (Option<f64>, Option<f64>) {
    *app.state::<MenuBarState>()
        .resonance
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
}

fn sync_resonance(app: &AppHandle, window: &tauri::WebviewWindow, settings: &MenuBarSettings) {
    let connected = glass_connected(app);
    let (heat, leader_heat) = resonance_pair(app);
    let on = if quote_shown(settings.show_resonance, connected) {
        "true"
    } else {
        "false"
    };
    let _ = window.eval(format!(
        "if (window.setGlassResonance) window.setGlassResonance({{ on: {on}, heat: {}, leaderHeat: {} }});",
        js_number(heat),
        js_number(leader_heat)
    ));
}

pub fn set_monitor_connected(app: &AppHandle, connected: bool) {
    app.state::<MenuBarState>()
        .monitor_connected
        .store(connected, Ordering::SeqCst);
    let settings = current_settings(app);
    if let Some(window) = app.get_webview_window(MENU_BAR_LABEL) {
        sync_session(app, &window, &settings);
        sync_edge_line(app, &window);
    }
}

/// Show the menu bar again after zoning. It stays above overlays only when always on top is on.
pub fn raise_over_zoning(app: &AppHandle) {
    let settings = current_settings(app);
    if !settings.enabled {
        return;
    }
    let Some(window) = app.get_webview_window(MENU_BAR_LABEL) else {
        return;
    };
    let _ = window.set_always_on_top(settings.always_on_top);
    let _ = window.show();
}

pub fn set_market_session(app: &AppHandle, label: &str) {
    let Some(label) = normalize_session_label(Some(label)) else {
        return;
    };
    *lock_session_label(&app.state::<MenuBarState>()) = label.to_string();
    let settings = current_settings(app);
    if let Some(window) = app.get_webview_window(MENU_BAR_LABEL) {
        sync_session(app, &window, &settings);
    }
}

pub fn set_market_temp(app: &AppHandle, temp: &str) {
    let Some(temp) = normalize_market_temp(Some(temp)) else {
        return;
    };
    *lock_market_temp(&app.state::<MenuBarState>()) = temp.to_string();
    if let Some(window) = app.get_webview_window(MENU_BAR_LABEL) {
        sync_edge_line(app, &window);
    }
}

pub fn alert_enabled(app: &AppHandle) -> bool {
    current_settings(app).alert
}

/// Tray click for a menu-bar item. Returns true when this id belonged to the menu bar.
pub fn handle_tray_id(app: &AppHandle, id: &str) -> bool {
    let changed = with_settings(app, |settings| update_settings(settings, id));
    if !changed {
        return false;
    }
    let settings = current_settings(app);
    if let Err(error) = write_settings(app, &settings) {
        eprintln!("[arcane-bridge] save menu bar settings: {error}");
    }
    if let Err(error) = apply_menu_bar(app) {
        eprintln!("[arcane-bridge] menu bar: {error}");
    }
    true
}

pub fn tray_submenu(app: &AppHandle) -> Result<Submenu<tauri::Wry>, String> {
    let settings = current_settings(app);
    let monitors = app
        .available_monitors()
        .map_err(|error| error.to_string())?;
    let keys: Vec<String> = monitors.iter().map(monitor_layout_key).collect();
    let primary_index = primary_index(app, &monitors);
    let chosen = chosen_screen_index(&keys, primary_index, settings.screen_key.as_deref());

    let show = CheckMenuItem::with_id(
        app,
        "menu-bar:enabled",
        "Show Menu Bar",
        true,
        settings.enabled,
        None::<&str>,
    )
    .map_err(|error| error.to_string())?;
    let top = CheckMenuItem::with_id(
        app,
        "menu-bar:edge:top",
        "Top",
        true,
        settings.edge == BarEdge::Top,
        None::<&str>,
    )
    .map_err(|error| error.to_string())?;
    let bottom = CheckMenuItem::with_id(
        app,
        "menu-bar:edge:bottom",
        "Bottom",
        true,
        settings.edge == BarEdge::Bottom,
        None::<&str>,
    )
    .map_err(|error| error.to_string())?;

    let names: Vec<String> = monitors
        .iter()
        .map(|monitor| {
            monitor
                .name()
                .as_deref()
                .map(String::as_str)
                .unwrap_or("")
                .trim()
                .to_string()
        })
        .collect();
    let mut screen_items = Vec::with_capacity(monitors.len());
    for (index, key) in keys.iter().enumerate() {
        let duplicate = !names[index].is_empty()
            && names
                .iter()
                .filter(|name| name.as_str() == names[index])
                .count()
                > 1;
        let label = screen_menu_label(
            if names[index].is_empty() {
                None
            } else {
                Some(names[index].as_str())
            },
            index,
            duplicate,
        );
        screen_items.push(
            CheckMenuItem::with_id(
                app,
                format!("{SCREEN_ID_PREFIX}{key}"),
                label,
                true,
                index == chosen,
                None::<&str>,
            )
            .map_err(|error| error.to_string())?,
        );
    }
    let screen_refs: Vec<&dyn IsMenuItem<tauri::Wry>> = screen_items
        .iter()
        .map(|item| item as &dyn IsMenuItem<tauri::Wry>)
        .collect();
    let screens = Submenu::with_id_and_items(
        app,
        "menu-bar:screens",
        "Screen",
        !screen_refs.is_empty(),
        &screen_refs,
    )
    .map_err(|error| error.to_string())?;

    let session_item = if monitor_connected(app) {
        Some(
            CheckMenuItem::with_id(
                app,
                "menu-bar:session",
                "Session",
                true,
                settings.show_session,
                None::<&str>,
            )
            .map_err(|error| error.to_string())?,
        )
    } else {
        None
    };
    let monitor_menu = if let Some(session) = &session_item {
        Some(
            Submenu::with_id_and_items(app, "menu-bar:monitor", "Monitor", true, &[session])
                .map_err(|error| error.to_string())?,
        )
    } else {
        None
    };
    let market_item = CheckMenuItem::with_id(
        app,
        "menu-bar:market",
        "SPY / IWM",
        true,
        settings.show_market,
        None::<&str>,
    )
    .map_err(|error| error.to_string())?;
    let relative_item = CheckMenuItem::with_id(
        app,
        "menu-bar:relative",
        "SPY IWM Relative",
        true,
        settings.show_relative,
        None::<&str>,
    )
    .map_err(|error| error.to_string())?;
    let resonance_item = CheckMenuItem::with_id(
        app,
        "menu-bar:resonance",
        "Resonance",
        true,
        settings.show_resonance,
        None::<&str>,
    )
    .map_err(|error| error.to_string())?;
    let glass_menu = if glass_connected(app) {
        Some(
            Submenu::with_id_and_items(
                app,
                "menu-bar:glass",
                "Glass",
                true,
                &[&market_item, &relative_item, &resonance_item],
            )
            .map_err(|error| error.to_string())?,
        )
    } else {
        None
    };
    let label_item = CheckMenuItem::with_id(
        app,
        "menu-bar:label",
        "Label",
        true,
        settings.show_label,
        None::<&str>,
    )
    .map_err(|error| error.to_string())?;
    let clock_item = CheckMenuItem::with_id(
        app,
        "menu-bar:clock",
        "Clock",
        true,
        settings.show_clock,
        None::<&str>,
    )
    .map_err(|error| error.to_string())?;
    let infobar_item = CheckMenuItem::with_id(
        app,
        "menu-bar:infobar",
        "Infobar",
        true,
        settings.show_infobar,
        None::<&str>,
    )
    .map_err(|error| error.to_string())?;
    let duration = normalize_post_duration(settings.post_duration_secs);
    let duration_5 = CheckMenuItem::with_id(
        app,
        "menu-bar:post-duration:5",
        "5 seconds",
        true,
        duration == 5,
        None::<&str>,
    )
    .map_err(|error| error.to_string())?;
    let duration_10 = CheckMenuItem::with_id(
        app,
        "menu-bar:post-duration:10",
        "10 seconds",
        true,
        duration == 10,
        None::<&str>,
    )
    .map_err(|error| error.to_string())?;
    let duration_15 = CheckMenuItem::with_id(
        app,
        "menu-bar:post-duration:15",
        "15 seconds",
        true,
        duration == 15,
        None::<&str>,
    )
    .map_err(|error| error.to_string())?;
    let duration_30 = CheckMenuItem::with_id(
        app,
        "menu-bar:post-duration:30",
        "30 seconds",
        true,
        duration == 30,
        None::<&str>,
    )
    .map_err(|error| error.to_string())?;
    let duration_menu = Submenu::with_id_and_items(
        app,
        "menu-bar:post-duration",
        "Post duration",
        true,
        &[&duration_5, &duration_10, &duration_15, &duration_30],
    )
    .map_err(|error| error.to_string())?;
    let always_on_top_item = CheckMenuItem::with_id(
        app,
        "menu-bar:always-on-top",
        "Always on Top",
        true,
        settings.always_on_top,
        None::<&str>,
    )
    .map_err(|error| error.to_string())?;
    let sep_screens = PredefinedMenuItem::separator(app).map_err(|error| error.to_string())?;
    let sep_edge = PredefinedMenuItem::separator(app).map_err(|error| error.to_string())?;
    let sep_bar = PredefinedMenuItem::separator(app).map_err(|error| error.to_string())?;
    let mut entries: Vec<&dyn IsMenuItem<tauri::Wry>> = Vec::new();
    entries.push(&show);
    entries.push(&sep_screens);
    entries.push(&screens);
    entries.push(&sep_edge);
    entries.push(&top);
    entries.push(&bottom);
    entries.push(&sep_bar);
    entries.push(&label_item);
    entries.push(&clock_item);
    entries.push(&infobar_item);
    entries.push(&duration_menu);
    entries.push(&always_on_top_item);
    if let Some(item) = &monitor_menu {
        entries.push(item);
    }
    if let Some(item) = &glass_menu {
        entries.push(item);
    }
    Submenu::with_id_and_items(app, "menu-bar", "Menu Bar", true, &entries)
        .map_err(|error| error.to_string())
}

fn create_menu_bar(app: &AppHandle, settings: &MenuBarSettings) -> Result<(), String> {
    let (monitor, index) = chosen_monitor(app, settings.screen_key.as_deref())?;
    let pixels = monitor_pixels(&monitor);
    let (top_inset, bottom_inset) =
        edge_insets(&pixels, monitor.name().as_deref().map(String::as_str));
    let rect = bar_rect(
        pixels.x,
        pixels.y,
        pixels.width,
        pixels.height,
        settings.edge,
        top_inset,
        bottom_inset,
    );
    let session = if session_shown(settings.show_session, monitor_connected(app)) {
        "on"
    } else {
        "off"
    };
    let monitor = if monitor_connected(app) { "on" } else { "off" };
    let order = settings.section_order.join(",");
    let (spy_value, iwm_value, relative_value) = quote_pair(app);
    let market = if quote_shown(settings.show_market, glass_connected(app)) {
        "on"
    } else {
        "off"
    };
    let relative_flag = if quote_shown(settings.show_relative, glass_connected(app)) {
        "on"
    } else {
        "off"
    };
    let resonance_flag = if quote_shown(settings.show_resonance, glass_connected(app)) {
        "on"
    } else {
        "off"
    };
    let (heat_value, leader_heat_value) = resonance_pair(app);
    let label = flag(settings.show_label);
    let clock = flag(settings.show_clock);
    let infobar = flag(settings.show_infobar);
    let alert = flag(settings.alert);
    let post_duration = normalize_post_duration(settings.post_duration_secs);
    let url = format!(
        "menubar.html?edge={}&session={session}&monitor={monitor}&temp={}&order={order}&market={market}&relative={relative_flag}&resonance={resonance_flag}&label={label}&clock={clock}&infobar={infobar}&alert={alert}&postDuration={post_duration}&spyChange={}&iwmChange={}&relativeChange={}&heat={}&leaderHeat={}&sessionLabel={}",
        settings.edge.as_str(),
        current_market_temp(app),
        js_number(spy_value),
        js_number(iwm_value),
        js_number(relative_value),
        js_number(heat_value),
        js_number(leader_heat_value),
        query_component(&current_session_label(app))
    );
    let window = WebviewWindowBuilder::new(app, MENU_BAR_LABEL, WebviewUrl::App(url.into()))
        .title("Arcane Bridge")
        .decorations(false)
        .shadow(false)
        .always_on_top(settings.always_on_top)
        .skip_taskbar(true)
        .resizable(false)
        .closable(false)
        .focusable(true)
        .accept_first_mouse(true)
        .focused(false)
        .devtools(false)
        .visible(false)
        .visible_on_all_workspaces(true)
        .background_color(tauri::window::Color(19, 22, 27, 255))
        .position(rect.x, rect.y)
        .inner_size(rect.width, rect.height)
        .build()
        .map_err(|error| format!("create menu bar: {error}"))?;
    place_bar(&window, &pixels, &rect, index)?;
    window
        .show()
        .map_err(|error| format!("show menu bar: {error}"))?;
    sync_edge(&window, settings.edge);
    sync_session(app, &window, settings);
    sync_chrome(&window, settings);
    sync_quotes(app, &window, settings);
    sync_resonance(app, &window, settings);
    sync_stories(app, &window, settings);
    sync_edge_line(app, &window);
    apply_tray_only_shell(app);
    crate::menu_bar_cursor::install(&window);
    eprintln!(
        "[arcane-bridge] menu bar on display {index} {:?} at {:.0},{:.0} {:.0}x{:.0}",
        settings.edge, rect.x, rect.y, rect.width, rect.height
    );
    Ok(())
}

fn place_existing(
    app: &AppHandle,
    window: &tauri::WebviewWindow,
    settings: &MenuBarSettings,
) -> Result<(), String> {
    let (monitor, index) = chosen_monitor(app, settings.screen_key.as_deref())?;
    let pixels = monitor_pixels(&monitor);
    let (top_inset, bottom_inset) =
        edge_insets(&pixels, monitor.name().as_deref().map(String::as_str));
    let rect = bar_rect(
        pixels.x,
        pixels.y,
        pixels.width,
        pixels.height,
        settings.edge,
        top_inset,
        bottom_inset,
    );
    place_bar(window, &pixels, &rect, index)?;
    eprintln!(
        "[arcane-bridge] menu bar on display {index} {:?} at {:.0},{:.0} {:.0}x{:.0}",
        settings.edge, rect.x, rect.y, rect.width, rect.height
    );
    Ok(())
}

fn sync_edge(window: &tauri::WebviewWindow, edge: BarEdge) {
    let _ = window.eval(format!(
        "document.body.dataset.edge = '{}'",
        edge.as_str()
    ));
}

fn monitor_connected(app: &AppHandle) -> bool {
    app.state::<MenuBarState>()
        .monitor_connected
        .load(Ordering::SeqCst)
}

fn current_market_temp(app: &AppHandle) -> String {
    lock_market_temp(&app.state::<MenuBarState>()).clone()
}

fn current_session_label(app: &AppHandle) -> String {
    lock_session_label(&app.state::<MenuBarState>()).clone()
}

fn lock_session_label(state: &MenuBarState) -> MutexGuard<'_, String> {
    state
        .session_label
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
}

fn query_component(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' => out.push(byte as char),
            b' ' => out.push_str("%20"),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn lock_market_temp(state: &MenuBarState) -> MutexGuard<'_, String> {
    state
        .market_temp
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
}

fn sync_edge_line(app: &AppHandle, window: &tauri::WebviewWindow) {
    let connected = if monitor_connected(app) { "on" } else { "off" };
    let temp = current_market_temp(app);
    let _ = window.eval(format!(
        "document.body.dataset.monitor = '{connected}'; if (window.setMarketTemp) window.setMarketTemp('{temp}');"
    ));
}

fn sync_session(app: &AppHandle, window: &tauri::WebviewWindow, settings: &MenuBarSettings) {
    let value = if session_shown(settings.show_session, monitor_connected(app)) {
        "on"
    } else {
        "off"
    };
    let label = current_session_label(app);
    let _ = window.eval(format!(
        "document.body.dataset.session = '{value}'; if (window.setSessionLabel) window.setSessionLabel('{label}');"
    ));
}

fn update_settings(settings: &mut MenuBarSettings, id: &str) -> bool {
    if id == "menu-bar:enabled" {
        settings.enabled = !settings.enabled;
        return true;
    }
    if id == "menu-bar:session" {
        settings.show_session = !settings.show_session;
        return true;
    }
    if id == "menu-bar:market" {
        settings.show_market = !settings.show_market;
        return true;
    }
    if id == "menu-bar:relative" {
        settings.show_relative = !settings.show_relative;
        return true;
    }
    if id == "menu-bar:resonance" {
        settings.show_resonance = !settings.show_resonance;
        return true;
    }
    if id == "menu-bar:label" {
        settings.show_label = !settings.show_label;
        return true;
    }
    if id == "menu-bar:clock" {
        settings.show_clock = !settings.show_clock;
        return true;
    }
    if id == "menu-bar:infobar" {
        settings.show_infobar = !settings.show_infobar;
        return true;
    }
    if let Some(raw) = id.strip_prefix("menu-bar:post-duration:") {
        if let Ok(secs) = raw.parse::<u64>() {
            settings.post_duration_secs = normalize_post_duration(secs);
            return true;
        }
    }
    if id == "menu-bar:alert" {
        settings.alert = !settings.alert;
        return true;
    }
    if id == "menu-bar:always-on-top" {
        settings.always_on_top = !settings.always_on_top;
        return true;
    }
    if id == "menu-bar:edge:top" {
        settings.edge = BarEdge::Top;
        return true;
    }
    if id == "menu-bar:edge:bottom" {
        settings.edge = BarEdge::Bottom;
        return true;
    }
    if let Some(key) = id.strip_prefix(SCREEN_ID_PREFIX) {
        if !key.is_empty() {
            settings.screen_key = Some(key.to_string());
            return true;
        }
    }
    false
}

fn chosen_monitor(
    app: &AppHandle,
    saved: Option<&str>,
) -> Result<(tauri::Monitor, usize), String> {
    let monitors = app
        .available_monitors()
        .map_err(|error| error.to_string())?;
    if monitors.is_empty() {
        return Err("no displays available for the menu bar".into());
    }
    let keys: Vec<String> = monitors.iter().map(monitor_layout_key).collect();
    let index = chosen_screen_index(&keys, primary_index(app, &monitors), saved);
    let monitor = monitors
        .into_iter()
        .nth(index)
        .ok_or_else(|| "menu bar screen is no longer connected".to_string())?;
    Ok((monitor, index))
}

fn primary_index(app: &AppHandle, monitors: &[tauri::Monitor]) -> usize {
    let Ok(Some(primary)) = app.primary_monitor() else {
        return 0;
    };
    monitors
        .iter()
        .position(|monitor| {
            monitor.name() == primary.name()
                && monitor.position() == primary.position()
                && monitor.size() == primary.size()
        })
        .unwrap_or(0)
}

fn current_settings(app: &AppHandle) -> MenuBarSettings {
    with_settings(app, |settings| settings.clone())
}

fn with_settings<T>(app: &AppHandle, f: impl FnOnce(&mut MenuBarSettings) -> T) -> T {
    let state = app.state::<MenuBarState>();
    let mut guard = lock_settings(&state);
    f(&mut guard)
}

fn lock_settings(state: &MenuBarState) -> MutexGuard<'_, MenuBarSettings> {
    state
        .inner
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
}

fn settings_path(app: &AppHandle) -> Result<std::path::PathBuf, String> {
    app.path()
        .app_data_dir()
        .map(|dir| dir.join("menu-bar.json"))
        .map_err(|error| error.to_string())
}

fn read_settings(app: &AppHandle) -> MenuBarSettings {
    let Ok(path) = settings_path(app) else {
        return MenuBarSettings::default();
    };
    let Ok(contents) = fs::read_to_string(path) else {
        return MenuBarSettings::default();
    };
    let mut settings = serde_json::from_str(&contents).unwrap_or_else(|error| {
        eprintln!("[arcane-bridge] read menu bar settings: {error}");
        MenuBarSettings::default()
    });
    settings.section_order = normalize_section_order(&settings.section_order);
    settings.post_duration_secs = normalize_post_duration(settings.post_duration_secs);
    settings
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SectionRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    #[serde(default)]
    pub cursor: String,
}

#[tauri::command]
pub fn menu_bar_show_context_menu(app: AppHandle, x: f64, y: f64) -> Result<(), String> {
    let Some(window) = app.get_webview_window(MENU_BAR_LABEL) else {
        return Ok(());
    };
    crate::popup_app_menu(&window, x, y)
}

#[tauri::command]
pub fn menu_bar_open_post(app: AppHandle, source: String, kind: String, id: String) -> Result<(), String> {
    app.state::<crate::hub::HubControl>()
        .open_infobar(&source, &kind, &id)
}

#[tauri::command]
pub fn menu_bar_section_rects(rects: Vec<SectionRect>) {
    let plain: Vec<(f64, f64, f64, f64, bool)> = rects
        .into_iter()
        .map(|rect| {
            (
                rect.x,
                rect.y,
                rect.width,
                rect.height,
                rect.cursor == "pointer",
            )
        })
        .collect();
    crate::menu_bar_cursor::set_section_rects(&plain);
}

#[tauri::command]
pub fn menu_bar_set_section_order(app: AppHandle, order: Vec<String>) -> Result<(), String> {
    let settings = with_settings(&app, |settings| {
        settings.section_order = normalize_section_order(&order);
        settings.clone()
    });
    write_settings(&app, &settings)
}

fn write_settings(app: &AppHandle, settings: &MenuBarSettings) -> Result<(), String> {
    let path = settings_path(app)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let json = serde_json::to_string_pretty(settings).map_err(|error| error.to_string())?;
    fs::write(path, json).map_err(|error| error.to_string())
}

#[cfg(target_os = "linux")]
fn edge_insets(pixels: &crate::linux_display::MonitorPixels, name: Option<&str>) -> (f64, f64) {
    let (_left, top, _width, height) = crate::linux_display::zone_work_area(pixels, name);
    let bottom = (pixels.height - (top + height)).max(0.0);
    (top.max(0.0), bottom)
}

#[cfg(not(target_os = "linux"))]
fn edge_insets(pixels: &crate::linux_display::MonitorPixels, _name: Option<&str>) -> (f64, f64) {
    let top = (pixels.work_y - pixels.y).max(0.0);
    let bottom = (pixels.y + pixels.height - (pixels.work_y + pixels.work_height)).max(0.0);
    (top, bottom)
}

#[cfg(not(target_os = "linux"))]
fn place_bar(
    window: &tauri::WebviewWindow,
    pixels: &crate::linux_display::MonitorPixels,
    rect: &BarRect,
    _index: usize,
) -> Result<(), String> {
    use tauri::{PhysicalPosition, PhysicalSize, Position, Size};

    let scale = pixels.window_scale;
    window
        .set_position(Position::Physical(PhysicalPosition::new(
            (rect.x * scale).round() as i32,
            (rect.y * scale).round() as i32,
        )))
        .map_err(|error| format!("position menu bar: {error}"))?;
    window
        .set_size(Size::Physical(PhysicalSize::new(
            (rect.width * scale).round().max(1.0) as u32,
            (rect.height * scale).round().max(1.0) as u32,
        )))
        .map_err(|error| format!("size menu bar: {error}"))?;
    Ok(())
}

#[cfg(target_os = "linux")]
fn place_bar(
    window: &tauri::WebviewWindow,
    pixels: &crate::linux_display::MonitorPixels,
    rect: &BarRect,
    index: usize,
) -> Result<(), String> {
    use gtk::gdk::prelude::MonitorExt;
    use gtk::prelude::{GtkWindowExt, WidgetExt};

    let gtk_window = window
        .gtk_window()
        .map_err(|error| format!("Linux window handle: {error}"))?;
    let screen = WidgetExt::screen(&gtk_window)
        .ok_or_else(|| "No screen for menu bar".to_string())?;
    let gdk_monitor = screen
        .display()
        .monitor(index as i32)
        .ok_or_else(|| format!("No GTK monitor at index {index}"))?;
    let geometry = gdk_monitor.geometry();
    let height = rect.height.round().max(1.0) as i32;
    let offset = (rect.y - pixels.y).round() as i32;
    gtk_window.set_keep_above(true);
    gtk_window.resize(geometry.width(), height);
    gtk_window.move_(geometry.x(), geometry.y() + offset);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn top_bar_spans_the_screen_under_an_os_bar() {
        assert_eq!(
            bar_rect(100.0, 0.0, 1920.0, 1080.0, BarEdge::Top, 25.0, 80.0),
            BarRect {
                x: 100.0,
                y: 25.0,
                width: 1920.0,
                height: 32.0,
            }
        );
    }

    #[test]
    fn bottom_bar_sits_above_the_dock() {
        assert_eq!(
            bar_rect(0.0, 0.0, 1440.0, 900.0, BarEdge::Bottom, 25.0, 70.0),
            BarRect {
                x: 0.0,
                y: 798.0,
                width: 1440.0,
                height: 32.0,
            }
        );
    }

    #[test]
    fn negative_inset_does_not_push_the_bar_off_the_screen() {
        let top = bar_rect(0.0, 10.0, 800.0, 600.0, BarEdge::Top, -4.0, 0.0);
        assert_eq!(top.y, 10.0);
        let bottom = bar_rect(0.0, 0.0, 800.0, 600.0, BarEdge::Bottom, 0.0, -4.0);
        assert_eq!(bottom.y, 568.0);
    }

    #[test]
    fn saved_screen_is_kept_and_a_missing_one_falls_back() {
        let keys = vec!["a".to_string(), "b".to_string()];
        assert_eq!(chosen_screen_index(&keys, 0, Some("b")), 1);
        assert_eq!(chosen_screen_index(&keys, 1, Some("gone")), 1);
        assert_eq!(chosen_screen_index(&keys, 1, None), 1);
    }

    #[test]
    fn screen_labels_number_blanks_and_duplicates() {
        assert_eq!(screen_menu_label(None, 0, false), "Screen 1");
        assert_eq!(screen_menu_label(Some("DELL"), 1, true), "DELL 2");
        assert_eq!(screen_menu_label(Some("A & B"), 0, false), "A && B");
    }

    #[test]
    fn tray_ids_update_the_saved_choice() {
        let mut settings = MenuBarSettings::default();
        assert!(update_settings(&mut settings, "menu-bar:enabled"));
        assert!(!settings.enabled);
        assert!(update_settings(&mut settings, "menu-bar:edge:bottom"));
        assert_eq!(settings.edge, BarEdge::Bottom);
        assert!(update_settings(
            &mut settings,
            "menu-bar:screen:Built-in|0:0|100x100|2"
        ));
        assert_eq!(
            settings.screen_key.as_deref(),
            Some("Built-in|0:0|100x100|2")
        );
        assert!(!update_settings(&mut settings, "console"));
        assert!(settings.show_session);
        assert!(update_settings(&mut settings, "menu-bar:session"));
        assert!(!settings.show_session);
        assert!(settings.show_market);
        assert!(update_settings(&mut settings, "menu-bar:market"));
        assert!(!settings.show_market);
        assert!(settings.show_relative);
        assert!(update_settings(&mut settings, "menu-bar:relative"));
        assert!(!settings.show_relative);
        assert!(settings.show_resonance);
        assert!(update_settings(&mut settings, "menu-bar:resonance"));
        assert!(!settings.show_resonance);
        assert!(settings.show_label);
        assert!(update_settings(&mut settings, "menu-bar:label"));
        assert!(!settings.show_label);
        assert!(settings.show_clock);
        assert!(update_settings(&mut settings, "menu-bar:clock"));
        assert!(!settings.show_clock);
        assert!(settings.show_infobar);
        assert!(update_settings(&mut settings, "menu-bar:infobar"));
        assert!(!settings.show_infobar);
        assert_eq!(settings.post_duration_secs, 15);
        assert!(update_settings(&mut settings, "menu-bar:post-duration:30"));
        assert_eq!(settings.post_duration_secs, 30);
        assert!(settings.alert);
        assert!(update_settings(&mut settings, "menu-bar:alert"));
        assert!(!settings.alert);
        assert!(!settings.always_on_top);
        assert!(update_settings(&mut settings, "menu-bar:always-on-top"));
        assert!(settings.always_on_top);
    }

    #[test]
    fn glass_post_keeps_one_label_and_the_cards() {
        let posts = stories_from_glass_payload(&serde_json::json!({
            "label": "Glass",
            "section": "Stories",
            "chips": [
                {"label": "Pressure", "name": "Financials"},
                {"label": "Support", "name": "Industrials"}
            ],
            "stories": [
                {
                    "headline": "Fed day",
                    "impact": "High impact",
                    "chips": [{"label": "Pressure", "name": "Financials"}],
                    "charts": [{"symbol": "qqq", "change": 4.55}]
                },
                {
                    "headline": "Oil day",
                    "impact": "Watch",
                    "chips": [{"label": "Support", "name": "Energy"}],
                    "charts": [{"symbol": "uso", "change": -1.2}]
                }
            ]
        }));
        assert_eq!(posts[0].app, "glass");
        assert_eq!(posts[0].label, "Glass");
        assert_eq!(posts[0].section, "Stories");
        assert_eq!(posts[0].chips[0].name, "Financials");
        assert_eq!(posts[0].charts[0].symbol, "QQQ");
        assert_eq!(posts[1].chips[0].name, "Energy");
        assert_eq!(posts[1].charts[0].symbol, "USO");
        assert_eq!(posts[0].id, "Fed day");
    }

    #[test]
    fn resonance_posts_keep_their_own_id() {
        let posts = stories_from_glass_payload(&serde_json::json!({
            "label": "Glass",
            "section": "Resonance",
            "stories": [{
                "id": "resonance-1000-Ignition",
                "headline": "Market ignition"
            }]
        }));
        assert_eq!(posts[0].section, "Resonance");
        assert_eq!(posts[0].headline, "Market ignition");
        assert_eq!(posts[0].id, "resonance-1000-Ignition");
    }

    #[test]
    fn another_app_brings_its_own_name() {
        let posts = posts_from_infobar_payload(&serde_json::json!({
            "posts": [{
                "app": "monitor",
                "section": "Alerts",
                "text": "Halt on ABC"
            }]
        }));
        assert_eq!(posts[0].app, "monitor");
        assert_eq!(posts[0].label, "Monitor");
        assert_eq!(posts[0].section, "Alerts");
        assert_eq!(posts[0].headline, "Halt on ABC");
    }

    #[test]
    fn post_duration_keeps_the_menu_choices() {
        assert_eq!(normalize_post_duration(5), 5);
        assert_eq!(normalize_post_duration(10), 10);
        assert_eq!(normalize_post_duration(15), 15);
        assert_eq!(normalize_post_duration(30), 30);
        assert_eq!(normalize_post_duration(7), 15);
    }

    #[test]
    fn glass_quotes_show_only_while_glass_is_connected() {
        assert!(quote_shown(true, true));
        assert!(!quote_shown(true, false));
        assert!(!quote_shown(false, true));
    }

    #[test]
    fn resonance_values_need_market_heat() {
        assert_eq!(
            resonance_values(&serde_json::json!({"heat": 12.4, "leaderHeat": 40.2})),
            Some((12.4, 40.2))
        );
        assert_eq!(
            resonance_values(&serde_json::json!({"heat": 8.0})),
            Some((8.0, 0.0))
        );
        assert_eq!(resonance_values(&serde_json::json!({"leaderHeat": 9.0})), None);
    }

    #[test]
    fn top_bar_is_kept_out_of_the_zoning_area() {
        assert_eq!(
            work_area_without_bar(true, true, BarEdge::Top, 0.0, 805.0, 25.0, 32.0),
            (57.0, 748.0)
        );
    }

    #[test]
    fn bottom_bar_is_kept_out_of_the_zoning_area() {
        assert_eq!(
            work_area_without_bar(true, true, BarEdge::Bottom, 0.0, 805.0, 773.0, 32.0),
            (0.0, 773.0)
        );
    }

    #[test]
    fn section_order_drops_unknown_ids_and_keeps_the_rest() {
        assert_eq!(
            normalize_section_order(&[
                "clock".to_string(),
                "logo".to_string(),
                "clock".to_string()
            ]),
            vec![
                "clock".to_string(),
                "session".to_string(),
                "market".to_string(),
                "relative".to_string(),
                "resonance".to_string()
            ]
        );
        assert_eq!(
            normalize_section_order(&[]),
            vec![
                "session".to_string(),
                "clock".to_string(),
                "market".to_string(),
                "relative".to_string(),
                "resonance".to_string()
            ]
        );
    }

    #[test]
    fn a_hidden_or_other_screen_bar_does_not_change_zoning() {
        assert_eq!(
            work_area_without_bar(false, true, BarEdge::Top, 0.0, 800.0, 0.0, 32.0),
            (0.0, 800.0)
        );
        assert_eq!(
            work_area_without_bar(true, false, BarEdge::Bottom, 10.0, 500.0, 478.0, 32.0),
            (10.0, 500.0)
        );
    }

    #[test]
    fn menu_bar_center_stays_on_its_own_screen() {
        assert!(bar_center_on_monitor(
            0.0, -1080.0, 1920.0, 1080.0, 0.0, -32.0, 1920.0, 32.0
        ));
        assert!(!bar_center_on_monitor(
            0.0, 0.0, 1920.0, 1080.0, 0.0, -32.0, 1920.0, 32.0
        ));
        assert!(!bar_center_on_monitor(
            1920.0, 0.0, 1920.0, 1080.0, 0.0, -32.0, 1920.0, 32.0
        ));
    }

    #[test]
    fn menu_bar_edge_follows_where_the_bar_sits() {
        assert_eq!(edge_from_bar_on_monitor(1080.0, 0.0, 32.0), BarEdge::Top);
        assert_eq!(
            edge_from_bar_on_monitor(1080.0, 1048.0, 32.0),
            BarEdge::Bottom
        );
    }

    #[test]
    fn session_label_uses_scanner_names() {
        assert_eq!(
            normalize_session_label(Some("overnight")),
            Some("OVERNIGHT")
        );
        assert_eq!(
            normalize_session_label(Some("MARKET CLOSED")),
            Some("MARKET CLOSED")
        );
        assert_eq!(normalize_session_label(Some("nope")), None);
    }

    fn market_temp_uses_monitor_names() {
        assert_eq!(normalize_market_temp(Some("HOT")), Some("hot"));
        assert_eq!(normalize_market_temp(Some("balanced")), Some("normal"));
        assert_eq!(normalize_market_temp(Some("nope")), None);
    }

    #[test]
    fn session_is_shown_only_while_monitor_is_connected() {
        assert!(!session_shown(true, false));
        assert!(!session_shown(false, true));
        assert!(session_shown(true, true));
    }
}
