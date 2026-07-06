//! simon in the menu bar: a live memory readout in the tray title, and the
//! full Phase 3 dashboard as a native panel (served by an embedded
//! simon-server on loopback — 100% asset reuse, per ADR-009).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::net::SocketAddr;
use std::time::Duration;

use simon_server::source::Hub;
use tauri::menu::{MenuBuilder, MenuItemBuilder};
use tauri::tray::TrayIconBuilder;
use tauri::{Manager, WebviewUrl, WebviewWindowBuilder};

/// Loopback port for the embedded panel server (distinct from the default
/// 9090 so `simon serve` can run simultaneously).
const PANEL_ADDR: &str = "127.0.0.1:9414";

fn panel_url() -> tauri::Url {
    format!("http://{PANEL_ADDR}/").parse().expect("static url parses")
}

fn open_panel(app: &tauri::AppHandle) {
    if let Some(existing) = app.get_webview_window("panel") {
        let _ = existing.show();
        let _ = existing.set_focus();
        return;
    }
    let built = WebviewWindowBuilder::new(app, "panel", WebviewUrl::External(panel_url()))
        .title("simon")
        .inner_size(420.0, 640.0)
        .resizable(true)
        .build();
    if let Err(e) = built {
        eprintln!("simon-menubar: panel failed to open: {e}");
    }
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
        .setup(move |app| {
            // Menu bar app: no dock icon.
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);

            let open = MenuItemBuilder::with_id("open", "Open simon panel").build(app)?;
            let dashboard =
                MenuItemBuilder::with_id("browser", "Open in browser").build(app)?;
            let quit = MenuItemBuilder::with_id("quit", "Quit simon").build(app)?;
            let menu = MenuBuilder::new(app).items(&[&open, &dashboard, &quit]).build()?;

            TrayIconBuilder::with_id("simon")
                .title("▲ …")
                .menu(&menu)
                .on_menu_event(|app, event| match event.id().as_ref() {
                    "open" => open_panel(app),
                    "browser" => {
                        let _ = std::process::Command::new("open")
                            .arg(panel_url().to_string())
                            .spawn();
                    }
                    "quit" => app.exit(0),
                    _ => {}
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
