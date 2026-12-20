mod commands;

use commands::*;
use finkas_core::{auto_backup::AutoBackupStore, vault::platform_vault, ApiProxy, OfflineQueue};
use std::{fs, sync::Mutex};
#[cfg(desktop)]
use tauri::Emitter;
use tauri::{Manager, Url, WebviewWindowBuilder};

fn updater_signed() -> bool {
    cfg!(desktop) && option_env!("TAURI_UPDATER_PUBKEY").is_some_and(|s| !s.trim().is_empty())
}

#[cfg(desktop)]
fn show_main(app: &tauri::AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

#[cfg(desktop)]
fn setup_tray(app: &tauri::App) -> tauri::Result<()> {
    use tauri::{
        menu::{Menu, MenuItem, PredefinedMenuItem},
        tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    };
    let item = |id, label| MenuItem::with_id(app, id, label, true, None::<&str>);
    let show = item("tray-show", "Tampilkan Finkas")?;
    let new_tx = item("tray-new-tx", "Catat Transaksi")?;
    let sync = item("tray-sync", "Sinkronkan Kas")?;
    let privacy = item("tray-privacy", "Mode Privasi")?;
    let separator = PredefinedMenuItem::separator(app)?;
    let quit = item("tray-quit", "Keluar")?;
    let menu = Menu::with_items(app, &[&show, &new_tx, &sync, &privacy, &separator, &quit])?;
    let mut tray = TrayIconBuilder::new()
        .menu(&menu)
        .show_menu_on_left_click(false);
    if let Some(icon) = app.default_window_icon().cloned() {
        tray = tray.icon(icon);
    }
    tray.on_tray_icon_event(|tray, event| {
        if let TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        } = event
        {
            show_main(tray.app_handle());
        }
    })
    .on_menu_event(|app, event| {
        let action = match event.id().as_ref() {
            "tray-show" => return show_main(app),
            "tray-quit" => return app.exit(0),
            "tray-new-tx" => "new-transaction",
            "tray-sync" => "sync",
            "tray-privacy" => "toggle-privacy",
            _ => return,
        };
        show_main(app);
        let _ = app.emit_to("main", "finkas-tray-action", action);
    })
    .build(app)?;
    Ok(())
}

fn allow_navigation(url: &Url) -> bool {
    url.username().is_empty()
        && url.password().is_none()
        && (matches!(
            (url.scheme(), url.host_str(), url.port()),
            ("tauri" | "http" | "https", Some("tauri.localhost"), None)
                | ("tauri", Some("localhost"), None)
        ) || (cfg!(debug_assertions)
            && url.scheme() == "http"
            && url.host_str() == Some("127.0.0.1")
            && matches!(url.port(), Some(4173 | 4174))))
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let builder = tauri::Builder::default();
    #[cfg(desktop)]
    let builder = {
        let builder = builder
            .plugin(tauri_plugin_single_instance::init(|app, _, _| {
                show_main(app)
            }))
            .plugin(tauri_plugin_window_state::Builder::new().build())
            .plugin(tauri_plugin_process::init())
            .on_window_event(|window, event| {
                if let tauri::WindowEvent::Focused(focused) = event {
                    if window.label() == "main" {
                        let _ = window.emit_to("main", "finkas-window-focus", *focused);
                    }
                }
            });
        if updater_signed() {
            builder.plugin(tauri_plugin_updater::Builder::new().build())
        } else {
            builder
        }
    };
    builder
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(
            tauri_plugin_opener::Builder::new()
                .open_js_links_on_click(false)
                .build(),
        )
        .setup(|app| {
            let data = app.path().app_local_data_dir()?;
            let cache = app.path().app_cache_dir()?;
            for dir in [&data, &cache] {
                fs::create_dir_all(dir)?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
                }
            }
            app.manage(ApiProxy::from_env()?);
            app.manage(RevealAllowlist::default());
            app.manage(PickedFolders::default());
            app.manage(Mutex::new(AutoBackupStore(data.join("auto-backup.json"))));
            app.manage(Mutex::new(
                OfflineQueue::open(data.join("offline.sqlite3")).map_err(|e| e.to_string())?,
            ));
            app.manage(Mutex::new(
                platform_vault(&data.join("vault")).map_err(|e| e.to_string())?,
            ));
            app.manage(
                tempfile::Builder::new()
                    .prefix("print-")
                    .tempdir_in(cache)?,
            );
            let window = WebviewWindowBuilder::from_config(app, &app.config().app.windows[0])?
                .on_navigation(allow_navigation);
            #[cfg(desktop)]
            let window = window.on_new_window(|_, _| tauri::webview::NewWindowResponse::Deny);
            window.build()?;
            #[cfg(desktop)]
            if let Err(err) = setup_tray(app) {
                eprintln!("[finkas] tray unavailable: {err}");
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            finkas_runtime_info,
            finkas_set_window_title,
            finkas_reveal_file,
            finkas_notify,
            finkas_auto_backup_get_config,
            finkas_auto_backup_pick_folder,
            finkas_auto_backup_set_config,
            finkas_auto_backup_run,
            finkas_check_update,
            finkas_install_update,
            finkas_api_post,
            finkas_offline_add,
            finkas_offline_list,
            finkas_offline_delete,
            finkas_vault_get,
            finkas_vault_set,
            finkas_vault_delete,
            finkas_save_file,
            finkas_print_html,
            finkas_open_external,
            finkas_clipboard_write,
            finkas_confirm
        ])
        .run(tauri::generate_context!())
        .expect("Failed to run Finkas");
}

#[test]
fn only_local_navigation() {
    let allowed = |s| allow_navigation(&Url::parse(s).unwrap());
    for url in [
        "http://tauri.localhost/",
        "https://tauri.localhost/index.html",
        "tauri://localhost/",
    ] {
        assert!(allowed(url));
    }
    assert_eq!(allowed("http://127.0.0.1:4173/"), cfg!(debug_assertions));
    assert_eq!(allowed("http://127.0.0.1:4174/"), cfg!(debug_assertions));
    for url in [
        "javascript:void(0)",
        "file:///x",
        "https://tauri.localhost.evil/",
        "http://127.0.0.1:4175/",
        "https://wa.me/",
        "https://x@tauri.localhost/",
        "tauri://evil/",
    ] {
        assert!(!allowed(url));
    }
}
