//! simon in the menu bar: a live memory readout in the tray title, and the
//! full Phase 3 dashboard as a popover panel that drops from the tray icon
//! (served by an embedded simon-server on loopback — 100% asset reuse, per
//! ADR-009).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::net::SocketAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use simon_server::source::Hub;
use tauri::menu::{MenuBuilder, MenuItemBuilder};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{Manager, WebviewUrl, WebviewWindowBuilder, WindowEvent};
#[cfg(target_os = "macos")]
use window_vibrancy::{apply_vibrancy, NSVisualEffectMaterial, NSVisualEffectState};

/// Loopback port for the embedded panel server (distinct from the default
/// 9090 so `simon serve` can run simultaneously).
const PANEL_ADDR: &str = "127.0.0.1:9414";

/// Window label for the popover panel.
const PANEL_LABEL: &str = "panel";

/// Corner radius of the popover — matches the native menu/popover material.
#[cfg(target_os = "macos")]
const PANEL_RADIUS: f64 = 12.0;

/// The dashboard URL, plain — used for "Open in browser".
fn dashboard_url() -> tauri::Url {
    format!("http://{PANEL_ADDR}/").parse().expect("static url parses")
}

/// The panel variant: `?panel=1` tells the page to drop its opaque background
/// so the window's frosted vibrancy shows through (the browser view stays solid).
fn panel_url() -> tauri::Url {
    format!("http://{PANEL_ADDR}/?panel=1").parse().expect("static url parses")
}

/// Debounce for the click that dismisses the popover: when the icon is clicked
/// while the panel is open, the blur-hide and the tray-click race each other.
/// Ignoring a re-open within this window makes the second click reliably close
/// the panel instead of flickering it back open.
struct Popover {
    last_hidden: Mutex<Instant>,
}

fn build_panel(app: &tauri::AppHandle) -> tauri::Result<tauri::WebviewWindow> {
    // Borderless, floating, off-taskbar: a panel, not a window you manage.
    // Transparent so the native vibrancy material shows through (macOS).
    let window = WebviewWindowBuilder::new(app, PANEL_LABEL, WebviewUrl::External(panel_url()))
        .title("simon")
        .inner_size(420.0, 640.0)
        .resizable(false)
        .decorations(false)
        .transparent(true)
        .always_on_top(true)
        .skip_taskbar(true)
        .visible(false)
        // Popovers must act on the first click: without this, macOS spends
        // the click activating the window and buttons appear dead.
        .accept_first_mouse(true)
        .build()?;

    // The macOS popover look: frosted background, rounded corners, soft shadow.
    #[cfg(target_os = "macos")]
    {
        let _ = apply_vibrancy(
            &window,
            NSVisualEffectMaterial::Popover,
            Some(NSVisualEffectState::Active),
            Some(PANEL_RADIUS),
        );
        let _ = window.set_shadow(true);
    }

    Ok(window)
}

/// Drop the panel centered under the tray icon, clamped to the icon's screen.
/// Every step degrades gracefully — worst case the panel opens where it last
/// was, never a panic (a hidden window can legitimately have no monitor yet).
fn position_under_tray(window: &tauri::WebviewWindow, rect: &tauri::Rect) {
    // tray-icon emits physical pixels; the 1.0 conversion is a no-op.
    let tray_pos = rect.position.to_physical::<f64>(1.0);
    let tray_size = rect.size.to_physical::<f64>(1.0);
    let Ok(win) = window.outer_size() else { return };

    // On macOS the rect's y is already the bottom edge of the menu bar item.
    let mut x = tray_pos.x + tray_size.width / 2.0 - f64::from(win.width) / 2.0;
    let y = tray_pos.y;

    if let Ok(Some(monitor)) = window.monitor_from_point(tray_pos.x, tray_pos.y) {
        let min_x = f64::from(monitor.position().x) + 8.0;
        let max_x = f64::from(monitor.position().x) + f64::from(monitor.size().width)
            - f64::from(win.width)
            - 8.0;
        x = x.clamp(min_x, max_x.max(min_x));
    }

    let _ = window.set_position(tauri::PhysicalPosition::new(x.round() as i32, y.round() as i32));
}

/// Toggle the popover: closed → drop it under the tray icon; open → dismiss it.
fn toggle_panel(app: &tauri::AppHandle, tray_rect: &tauri::Rect) {
    let window = match app.get_webview_window(PANEL_LABEL) {
        Some(w) => w,
        None => match build_panel(app) {
            Ok(w) => w,
            Err(e) => {
                eprintln!("simon-menubar: panel failed to open: {e}");
                return;
            }
        },
    };

    let popover = app.state::<Popover>();
    if window.is_visible().unwrap_or(false) {
        let _ = window.hide();
        *popover.last_hidden.lock().expect("popover state") = Instant::now();
        return;
    }

    // The same click that opens can be the click that just blurred it shut —
    // don't bounce it straight back open.
    if popover.last_hidden.lock().expect("popover state").elapsed() < Duration::from_millis(250) {
        return;
    }

    position_under_tray(&window, tray_rect);
    let _ = window.show();
    let _ = window.set_focus();
}

fn main() {
    // One hub shared by: the tray title, and the panel's HTTP server.
    let hub = Hub::embedded();
    {
        let server_hub = hub.clone();
        std::thread::spawn(move || {
            let options = simon_server::ServeOptions {
                bind: PANEL_ADDR.parse::<SocketAddr>().expect("static addr parses"),
                ..Default::default()
            };
            if let Err(e) = simon_server::serve_with(server_hub, options) {
                eprintln!("simon-menubar: panel server failed: {e}");
            }
        });
    }

    tauri::Builder::default()
        .manage(Popover {
            // Start well in the past so the first click opens immediately.
            last_hidden: Mutex::new(Instant::now() - Duration::from_secs(1)),
        })
        // Click-away dismissal: when the panel loses focus, tuck it back in.
        .on_window_event(|window, event| {
            if window.label() == PANEL_LABEL {
                if let WindowEvent::Focused(false) = event {
                    let _ = window.hide();
                    if let Some(popover) = window.app_handle().try_state::<Popover>() {
                        *popover.last_hidden.lock().expect("popover state") = Instant::now();
                    }
                }
            }
        })
        .setup(move |app| {
            // Menu bar app: no dock icon.
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);

            // Right-click menu keeps the escape hatches; left-click is the panel.
            let dashboard =
                MenuItemBuilder::with_id("browser", "Open in browser").build(app)?;
            let quit = MenuItemBuilder::with_id("quit", "Quit simon").build(app)?;
            let menu = MenuBuilder::new(app).items(&[&dashboard, &quit]).build()?;

            TrayIconBuilder::with_id("simon")
                .title("▲ …")
                .menu(&menu)
                // Left-click drops the panel; the menu is right-click only.
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id().as_ref() {
                    "browser" => {
                        let _ = std::process::Command::new("open")
                            .arg(dashboard_url().to_string())
                            .spawn();
                    }
                    "quit" => app.exit(0),
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        rect,
                        ..
                    } = event
                    {
                        toggle_panel(tray.app_handle(), &rect);
                    }
                })
                .build(app)?;

            // Tray title updater: memory gauge at a glance, ≤ 1/s.
            let handle = app.handle().clone();
            let snapshots = hub.snapshots.clone();
            std::thread::spawn(move || {
                loop {
                    {
                        let snap = snapshots.borrow().clone();
                        let mem = &snap.memory;
                        if mem.total > 0 {
                            let pct = mem.used as f64 / mem.total as f64 * 100.0;
                            // Pressure changes the glyph — a glance says
                            // "fine" vs "something needs closing".
                            let glyph = match mem.pressure {
                                simon_plugin_api::Pressure::Ok => "▲",
                                simon_plugin_api::Pressure::Warn => "◮",
                                simon_plugin_api::Pressure::Critical => "⚠",
                            };
                            let title = format!("{glyph}{pct:.0}%");
                            if let Some(tray) = handle.tray_by_id("simon") {
                                let _ = tray.set_title(Some(title));
                            }
                        }
                    }
                    std::thread::sleep(Duration::from_secs(1));
                }
            });

            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("simon-menubar: event loop failed");
}
