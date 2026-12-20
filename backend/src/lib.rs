mod activity_log;
mod auth;
mod bridge_admin;
mod console_window;
mod hub;
mod hub_runtime;
mod linux_display;
mod menu_bar;
mod menu_bar_cursor;
mod shell_visibility;
mod store;
mod updates;
mod zone_mode;

use bridge_admin::BridgeStatus;
use console_window::{emit_console_update, open_console, ConsoleState, SharedConsoleState};
use hub_runtime::{
    acquire_singleton_lock, bridge_host_from_env, bridge_port_from_env, start_in_process_hub,
};
use shell_visibility::apply_tray_only_shell;

use hub_runtime::HubEvent;
pub use shell_visibility::prepare_windows_tray_process;
use std::sync::{mpsc::Receiver, Arc, Mutex};
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Emitter, LogicalPosition, Manager, Position, RunEvent};
use zone_mode::ZoneModeState;

const TRAY_ID: &str = "arcane-bridge-tray";

/// macOS can still point at old tray items after `set_menu`. Keep those menus alive.
struct TrayMenuKeepAlive(Mutex<Vec<Menu<tauri::Wry>>>);

fn keep_tray_menu(app: &AppHandle, menu: &Menu<tauri::Wry>) {
    if let Ok(mut kept) = app.state::<TrayMenuKeepAlive>().0.lock() {
        kept.push(menu.clone());
    }
}

fn build_tray_menu(
    app: &AppHandle,
    _status: &BridgeStatus,
) -> Result<Menu<tauri::Wry>, tauri::Error> {
    let console = MenuItem::with_id(app, "console", "Bridge Console…", true, None::<&str>)?;
    let install_update = match updates::pending_version() {
        Some(version) => Some(MenuItem::with_id(
            app,
            "install_update",
            format!("Install update {version}"),
            true,
            None::<&str>,
        )?),
        None => None,
    };
    let sep1 = PredefinedMenuItem::separator(app)?;
    let sep2 = PredefinedMenuItem::separator(app)?;
    let sep3 = PredefinedMenuItem::separator(app)?;
    let sep_update = PredefinedMenuItem::separator(app)?;
    let sep_quit = PredefinedMenuItem::separator(app)?;
    let alert = CheckMenuItem::with_id(
        app,
        "menu-bar:alert",
        "Alerts",
        true,
        menu_bar::alert_enabled(app),
        None::<&str>,
    )?;
    let menu_bar_item = match menu_bar::tray_submenu(app) {
        Ok(submenu) => Some(submenu),
        Err(error) => {
            eprintln!("[arcane-bridge] menu bar tray: {error}");
            None
        }
    };
    let quit = MenuItem::with_id(app, "quit", "Quit Arcane Bridge", true, None::<&str>)?;

    let zoning = MenuItem::with_id(app, "zoning", "Arcane Zoning", true, None::<&str>)?;
    let arcane_store = MenuItem::with_id(app, "store", "Arcane Store", true, None::<&str>)?;
    let connected: Vec<MenuItem<tauri::Wry>> = vec![zoning, arcane_store];

    let mut items: Vec<&dyn tauri::menu::IsMenuItem<tauri::Wry>> = vec![&console, &sep1];
    for item in &connected {
        items.push(item);
    }
    if !connected.is_empty() {
        items.push(&sep2);
    }
    items.push(&alert);
    if let Some(menu_bar) = &menu_bar_item {
        items.push(menu_bar);
        items.push(&sep3);
    }
    let signed_in = auth::is_signed_in(app);
    let sign = MenuItem::with_id(
        app,
        if signed_in { "sign_out" } else { "sign_in" },
        if signed_in { "Sign out" } else { "Sign in…" },
        true,
        None::<&str>,
    )?;
    items.push(&sign);
    if let Some(install_update) = &install_update {
        items.push(&sep_update);
        items.push(install_update);
    }
    items.push(&sep_quit);
    items.push(&quit);

    Menu::with_items(app, &items)
}

pub(crate) fn dispatch_menu(app: &AppHandle, id: &str) {
    match id {
        "sign_in" => auth::prompt_sign_in(app),
        "sign_out" => {
            auth::sign_out(app);
            refresh_tray(app);
        }
        "console" => {
            let state = app.state::<SharedConsoleState>().inner().clone();
            let app_for_thread = app.clone();
            let _ = app.run_on_main_thread(move || {
                if let Err(error) = open_console(&app_for_thread, &state) {
                    eprintln!("[arcane-bridge] console: {error}");
                }
            });
        }
        "install_update" => {
            let app_for_update = app.clone();
            tauri::async_runtime::spawn(async move {
                if let Err(error) = updates::install_pending(&app_for_update).await {
                    eprintln!("[arcane-bridge] update: {error}");
                }
            });
        }
        "store" => {
            if let Err(error) = store::open_store(app, "") {
                eprintln!("[arcane-bridge] store: {error}");
            }
        }
        "zoning" => {
            if let Err(error) = zone_mode::start_zone_mode(app) {
                eprintln!("[arcane-bridge] Zone Mode: {error}");
            }
        }
        "quit" => app.exit(0),
        id => {
            if menu_bar::handle_tray_id(app, id) {
                if let Ok(guard) = app.state::<SharedConsoleState>().inner().lock() {
                    let status = guard.status.clone();
                    drop(guard);
                    refresh_tray_menu(app, &status);
                }
            }
        }
    }
}

pub(crate) fn popup_app_menu(window: &tauri::WebviewWindow, x: f64, y: f64) -> Result<(), String> {
    let app = window.app_handle();
    let status = app
        .state::<SharedConsoleState>()
        .inner()
        .lock()
        .map_err(|error| error.to_string())?
        .status
        .clone();
    let menu = build_tray_menu(&app, &status).map_err(|error| error.to_string())?;
    keep_tray_menu(&app, &menu);
    window
        .popup_menu_at(&menu, Position::Logical(LogicalPosition { x, y }))
        .map_err(|error| error.to_string())
}

pub(crate) fn refresh_tray(app: &AppHandle) {
    let state = app.state::<SharedConsoleState>();
    let Ok(guard) = state.lock() else {
        return;
    };
    let status = guard.status.clone();
    drop(guard);
    drop(state);
    refresh_tray_menu(app, &status);
}

fn refresh_tray_menu(app: &AppHandle, status: &BridgeStatus) {
    let Some(tray) = app.tray_by_id(TRAY_ID) else {
        return;
    };
    if let Ok(menu) = build_tray_menu(app, status) {
        keep_tray_menu(app, &menu);
        let _ = tray.set_menu(Some(menu));
    }
    let mut tip_parts: Vec<&str> = Vec::new();
    if status.apps.monitor {
        tip_parts.push("Monitor");
    }
    if status.apps.caster {
        tip_parts.push("Caster");
    }
    if status.apps.guilds {
        tip_parts.push("Guilds");
    }
    if status.apps.glass {
        tip_parts.push("Glass");
    }
    let tip = if status.listening {
        if tip_parts.is_empty() {
            "Arcane Bridge — hub up, waiting for apps".to_string()
        } else {
            format!("Arcane Bridge — {}", tip_parts.join(", "))
        }
    } else {
        "Arcane Bridge — reconnecting…".to_string()
    };
    let _ = tray.set_tooltip(Some(tip));
}

fn spawn_status_listener(app: AppHandle, rx: Receiver<BridgeStatus>, state: SharedConsoleState) {
    std::thread::spawn(move || {
        while let Ok(status) = rx.recv() {
            let handle = app.clone();
            let state = state.clone();
            let _ = app.run_on_main_thread(move || {
                if let Ok(mut guard) = state.lock() {
                    guard.apply_status(status.clone());
                }
                menu_bar::set_monitor_connected(&handle, status.apps.monitor);
                menu_bar::set_glass_connected(&handle, status.apps.glass);
                refresh_tray_menu(&handle, &status);
                emit_console_update(&handle, &state);
                let apps = zone_mode::zone_apps(&handle.state::<hub_runtime::HubControl>());
                let _ = handle.emit("zone-mode-apps-updated", apps);
                store::emit_store_apps(&handle, &status.apps);
            });
        }
    });
}

fn spawn_hub_event_listener(app: AppHandle, rx: Receiver<HubEvent>) {
    std::thread::spawn(move || {
        let mut last_hydration: Option<std::time::Instant> = None;
        while let Ok(event) = rx.recv() {
            if matches!(
                event,
                HubEvent::MonitorConnected | HubEvent::MonitorZonesRequested
            ) {
                let now = std::time::Instant::now();
                if last_hydration.is_some_and(|previous| {
                    now.duration_since(previous) < std::time::Duration::from_millis(500)
                }) {
                    continue;
                }
                last_hydration = Some(now);
            }
            let handle = app.clone();
            let _ = app.run_on_main_thread(move || match event {
                HubEvent::MonitorConnected | HubEvent::MonitorZonesRequested => {
                    if let Err(error) = zone_mode::hydrate_monitor_views(&handle) {
                        eprintln!("[arcane-bridge] hydrate Monitor zoning: {error}");
                    }
                }
                HubEvent::MonitorViewsChanged => {
                    let apps = zone_mode::zone_apps(&handle.state::<hub_runtime::HubControl>());
                    let _ = handle.emit("zone-mode-apps-updated", apps);
                }
                HubEvent::ViewUnzoned {
                    app_id,
                    view_id,
                    cause,
                } => {
                    if let Err(error) =
                        zone_mode::unassign_view(&handle, &app_id, &view_id, &cause)
                    {
                        eprintln!("[arcane-bridge] unassign {app_id} view: {error}");
                    }
                }
                HubEvent::MonitorTraderPoolUnzoned { pool } => {
                    if let Err(error) = zone_mode::unassign_monitor_trader_pool(&handle, &pool) {
                        eprintln!("[arcane-bridge] unassign Monitor trader pool: {error}");
                    }
                }
                HubEvent::MonitorTraderPoolsPublished => {
                    if let Err(error) = zone_mode::refresh_assigned_view_ids(&handle) {
                        eprintln!("[arcane-bridge] refresh Zone Mode assignments: {error}");
                    }
                }
                HubEvent::GuildsConnected => {
                    if let Err(error) = zone_mode::hydrate_guilds_views(&handle) {
                        eprintln!("[arcane-bridge] hydrate Guilds zoning: {error}");
                    }
                }
                HubEvent::MarketTempChanged { temp } => {
                    menu_bar::set_market_temp(&handle, &temp);
                }
                HubEvent::MarketSessionChanged { label } => {
                    menu_bar::set_market_session(&handle, &label);
                }
                HubEvent::GlassMarketChanged { spy, iwm, relative } => {
                    menu_bar::set_glass_quotes(&handle, spy, iwm, relative);
                }
                HubEvent::GlassResonanceChanged { heat, leader_heat } => {
                    menu_bar::set_glass_resonance(&handle, heat, leader_heat);
                }
                HubEvent::GlassStoriesChanged { stories } => {
                    menu_bar::set_glass_stories(&handle, stories);
                }
                HubEvent::MonitorSessionChanged => {
                    auth::note_monitor_session(&handle);
                }
                HubEvent::OpenStore { category } => {
                    if let Err(error) = store::open_store(&handle, &category) {
                        eprintln!("[arcane-bridge] store: {error}");
                    }
                }
                HubEvent::StoreCatalogChanged => {
                    if let Some(window) = handle.get_webview_window("bridge-store") {
                        let _ = window.emit("store-templates", ());
                    }
                }
                HubEvent::StoreStateChanged => {
                    if let Some(window) = handle.get_webview_window("bridge-store") {
                        let hub = handle.state::<hub_runtime::HubControl>();
                        let template_id = hub.installed_template();
                        let _ = window.emit("store-template", template_id.clone());
                        let _ = window.emit(
                            "store-state",
                            serde_json::json!({
                                "subscriptions": hub.news_subscriptions(),
                                "templateId": template_id,
                            }),
                        );
                    }
                }
            });
        }
    });
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let _singleton = match acquire_singleton_lock() {
        Ok(listener) => listener,
        Err(e) => {
            eprintln!("[arcane-bridge] {e}");
            std::process::exit(0);
        }
    };

    let app = tauri::Builder::default()
        .manage(ZoneModeState::default())
        .invoke_handler(tauri::generate_handler![
            zone_mode::zone_mode_initial,
            zone_mode::zone_mode_update,
            zone_mode::zone_mode_place,
            zone_mode::zone_mode_close_view,
            zone_mode::zone_mode_cancel,
            zone_mode::zone_mode_click_through,
            zone_mode::zone_mode_finish,
            menu_bar::menu_bar_set_section_order,
            menu_bar::menu_bar_section_rects,
            menu_bar::menu_bar_open_post,
            menu_bar::menu_bar_show_context_menu,
            auth::auth_login,
            store::store_catalog,
            store::store_templates,
            store::store_publish_template,
            store::store_set_default_template,
            store::store_account,
            store::store_checkout,
            store::store_billing_portal,
            store::store_delete,
            store::store_delete_template,
            store::store_install,
            store::store_install_template,
            store::store_subscriptions,
            store::store_monitor,
            store::store_packages,
            store::store_package_open,
            store::store_close,
            store::store_open_site
        ])
        .setup(|app| {
            #[cfg(desktop)]
            app.handle()
                .plugin(tauri_plugin_updater::Builder::new().build())?;

            #[cfg(target_os = "macos")]
            app.set_dock_visibility(false);

            let bridge_version = app.package_info().version.to_string();
            let (hub_rx, hub_event_rx, hub_control) = start_in_process_hub(&bridge_version)
                .map_err(|e| {
                    eprintln!("[arcane-bridge] hub start: {e}");
                    std::io::Error::other(e)
                })?;
            app.manage(hub_control);
            app.manage(auth::AuthState::default());

            let initial = BridgeStatus {
                listening: true,
                host: bridge_host_from_env(),
                port: bridge_port_from_env(),
                ..Default::default()
            };

            let version = app.package_info().version.to_string();
            let console_state: SharedConsoleState =
                Arc::new(Mutex::new(ConsoleState::new(version, initial.clone())));
            app.manage(console_state.clone());
            app.manage(menu_bar::MenuBarState::load(app.handle()));
            app.manage(TrayMenuKeepAlive(Mutex::new(Vec::new())));

            spawn_status_listener(app.handle().clone(), hub_rx, console_state.clone());
            spawn_hub_event_listener(app.handle().clone(), hub_event_rx);

            let menu = build_tray_menu(app.handle(), &initial)?;
            keep_tray_menu(app.handle(), &menu);
            let icon = app.default_window_icon().cloned().ok_or_else(|| {
                std::io::Error::new(std::io::ErrorKind::NotFound, "missing tray icon")
            })?;

            let tray_app = app.handle().clone();
            let _tray = TrayIconBuilder::with_id(TRAY_ID)
                .icon(icon)
                .menu(&menu)
                .tooltip("Arcane Bridge")
                .show_menu_on_left_click(true)
                .on_menu_event(move |app, event| dispatch_menu(app, event.id().as_ref()))
                .build(app)?;

            refresh_tray_menu(&tray_app, &initial);
            if let Err(error) = menu_bar::apply_menu_bar(app.handle()) {
                eprintln!("[arcane-bridge] menu bar: {error}");
            }
            apply_tray_only_shell(app.handle());
            auth::restore(app.handle().clone());

            #[cfg(desktop)]
            updates::spawn_auto_updater(app.handle().clone());

            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while building arcane bridge tray app");

    app.run(|app_handle, event| {
        // Bridge is a tray application. Closing its last temporary window
        // (for example the Zone Mode overlays) must not terminate the hub.
        // Explicit app.exit(...) requests include an exit code and still pass.
        if let RunEvent::ExitRequested { api, code, .. } = event {
            if code.is_none() {
                api.prevent_exit();
            }
        }
        apply_tray_only_shell(app_handle);
    });
}
