//! Tray-Resident Rust Core (Master Blueprint §2.1 & Phase 3):
//!
//! Closing the desktop window destroys the WebView2/WebKitGTK renderer (dropping ~150–250 MB UI
//! RAM to 0 MB) while keeping the pure Rust core (`tm-db`, `tm-sync`, `tm-download`, `tm-remote`,
//! `tm-router`, `tm-cache`) alive in the system tray. Clicking *Open TachiMana* (or the tray
//! icon) recreates the main WebView window cleanly.

use std::sync::atomic::{AtomicBool, Ordering};

use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindowBuilder};

static QUITTING: AtomicBool = AtomicBool::new(false);

pub fn is_quitting() -> bool {
    QUITTING.load(Ordering::SeqCst)
}

pub fn mark_quitting() {
    QUITTING.store(true, Ordering::SeqCst);
}

/// Focuses the main window if open, or recreates it from `tauri.conf.json` if it was destroyed
/// when the user closed it to the tray.
pub fn open_main_window(app: &AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.unminimize();
        let _ = win.show();
        let _ = win.set_focus();
        return;
    }
    let built = if let Some(cfg) = app.config().app.windows.first() {
        WebviewWindowBuilder::from_config(app, cfg).and_then(|b| b.build())
    } else {
        WebviewWindowBuilder::new(app, "main", WebviewUrl::default())
            .title("TachiMana")
            .inner_size(1200.0, 800.0)
            .build()
    };
    if let Err(e) = built {
        tracing::error!("could not recreate main window from tray: {e}");
    }
}

/// Installs the system tray icon and menu (*Open TachiMana*, *Sync Now*, *Quit Completely*).
pub fn init(app: &AppHandle) -> tauri::Result<()> {
    let open_item = MenuItem::with_id(app, "open", "Open TachiMana", true, None::<&str>)?;
    let sync_item = MenuItem::with_id(app, "sync", "Sync Now", true, None::<&str>)?;
    let quit_item = MenuItem::with_id(app, "quit", "Quit Completely", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open_item, &sync_item, &quit_item])?;

    let mut builder = TrayIconBuilder::with_id("tachimana-tray")
        .tooltip("TachiMana (running in tray)")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "open" => open_main_window(app),
            "sync" => {
                // Trigger real Rust LAN sync & NAS uploads even when the WebView is closed.
                let state = app.state::<crate::state::AppState>();
                state.sync.changes.nudge();
                crate::nas::kick(app);
                let _ = app.emit("tray-sync-now", ());
            }
            "quit" => {
                mark_quitting();
                app.exit(0);
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                open_main_window(tray.app_handle());
            }
        });

    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    let _ = builder.build(app)?;
    Ok(())
}
