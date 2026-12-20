mod commands;

use commands::*;
use finkas_core::{vault::platform_vault, ApiProxy, OfflineQueue};
use std::{fs, sync::Mutex};
use tauri::{Manager, Url, WebviewWindowBuilder};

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
            && url.port() == Some(4173)))
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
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
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            finkas_runtime_info,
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
    for url in [
        "javascript:void(0)",
        "file:///x",
        "https://tauri.localhost.evil/",
        "http://127.0.0.1:4174/",
        "https://wa.me/",
        "https://x@tauri.localhost/",
        "tauri://evil/",
    ] {
        assert!(!allowed(url));
    }
}
