use base64::{engine::general_purpose::STANDARD, Engine};
use finkas_core::{
    external_url::validate_external_url, ApiProxy, ApiResponse, OfflineQueue, SecretVault,
};
use serde_json::{json, Value};
use std::{io::Write, sync::Mutex};
#[cfg(mobile)]
use tauri::Manager;
use tauri::{AppHandle, State};
use tauri_plugin_clipboard_manager::ClipboardExt;
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons};
use tauri_plugin_opener::OpenerExt;

type Queue<'a> = State<'a, Mutex<OfflineQueue>>;
type Vault<'a> = State<'a, Mutex<Box<dyn SecretVault>>>;

fn error(e: impl std::fmt::Display) -> String {
    e.to_string()
}

#[tauri::command]
pub fn finkas_runtime_info(app: AppHandle, api: State<'_, ApiProxy>) -> Value {
    json!({"platform":std::env::consts::OS, "version":app.package_info().version.to_string(),
        "apiBaseUrl":api.origin(), "publicOrigin":api.public_origin()})
}

#[tauri::command]
pub async fn finkas_api_post(
    api: State<'_, ApiProxy>,
    endpoint: String,
    body: Value,
) -> Result<Value, String> {
    Ok(match api.post(&endpoint, &body).await? {
        ApiResponse::Http(response) => json!({"reachable":true,"response":response}),
        ApiResponse::TransportError => json!({"reachable":false,"response":null}),
    })
}

#[tauri::command]
pub async fn finkas_offline_add(queue: Queue<'_>, item: Value) -> Result<i64, String> {
    queue.lock().map_err(error)?.add_item(&item).map_err(error)
}

#[tauri::command]
pub async fn finkas_offline_list(
    queue: Queue<'_>,
    group_id: Option<String>,
) -> Result<Vec<Value>, String> {
    queue
        .lock()
        .map_err(error)?
        .list_items(group_id.as_deref())
        .map_err(error)
}

#[tauri::command]
pub async fn finkas_offline_delete(queue: Queue<'_>, id: i64) -> Result<(), String> {
    queue.lock().map_err(error)?.delete_item(id).map_err(error)
}

#[tauri::command]
pub async fn finkas_vault_get(vault: Vault<'_>, key: String) -> Result<Option<String>, String> {
    vault.lock().map_err(error)?.get(&key).map_err(error)
}

#[tauri::command]
pub async fn finkas_vault_set(vault: Vault<'_>, key: String, value: String) -> Result<(), String> {
    vault
        .lock()
        .map_err(error)?
        .set(&key, &value)
        .map_err(error)
}

#[tauri::command]
pub async fn finkas_vault_delete(vault: Vault<'_>, key: String) -> Result<(), String> {
    vault.lock().map_err(error)?.delete(&key).map_err(error)
}

fn safe_stem(name: &str) -> String {
    let name: String = name
        .chars()
        .take(96)
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let stem = name.trim_matches('_');
    let upper = stem.to_ascii_uppercase();
    if stem.is_empty()
        || matches!(upper.as_str(), "CON" | "NUL" | "PRN" | "AUX")
        || (upper.len() == 4
            && (upper.starts_with("COM") || upper.starts_with("LPT"))
            && upper.as_bytes()[3].is_ascii_digit())
    {
        "Finkas".into()
    } else {
        stem.to_owned()
    }
}

fn export_name(filename: &str, mime: &str) -> Result<String, String> {
    let ext = match mime.split(';').next().unwrap_or("").trim() {
        "text/csv" => "csv",
        "application/json" => "json",
        "application/pdf" => "pdf",
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/webp" => "webp",
        "text/plain" => "txt",
        _ => return Err("Unsupported export format".into()),
    };
    let stem = filename.rsplit_once('.').map_or(filename, |(s, _)| s);
    Ok(format!("{}.{ext}", safe_stem(stem)))
}

#[tauri::command]
pub async fn finkas_save_file(
    app: AppHandle,
    filename: String,
    content_base64: String,
    mime_type: String,
) -> Result<Value, String> {
    let name = export_name(&filename, &mime_type)?;
    let bytes = STANDARD.decode(content_base64).map_err(error)?;
    #[cfg(desktop)]
    let path = {
        let Some(file) = app.dialog().file().set_file_name(name).blocking_save_file() else {
            return Ok(json!({"saved":false,"path":null}));
        };
        file.into_path().map_err(error)?
    };
    #[cfg(mobile)]
    let path = {
        let dir = app
            .path()
            .app_local_data_dir()
            .map_err(error)?
            .join("exports");
        std::fs::create_dir_all(&dir).map_err(error)?;
        dir.join(name)
    };
    let mut tmp = tempfile::NamedTempFile::new_in(path.parent().ok_or("Invalid destination")?)
        .map_err(error)?;
    tmp.write_all(&bytes).map_err(error)?;
    tmp.as_file().sync_all().map_err(error)?;
    tmp.persist(&path).map_err(error)?;
    Ok(json!({"saved":true,"path":path}))
}

fn print_document(html: &str) -> String {
    // The external viewer does not inherit the WebView CSP.
    const CSP: &str = r#"<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; img-src data:; base-uri 'none'; form-action 'none'">"#;
    let mut document = html.trim_start();
    if document
        .get(..15)
        .is_some_and(|s| s.eq_ignore_ascii_case("<!doctype html>"))
    {
        document = document[15..].trim_start();
    }
    let mut body = document;
    if document
        .get(..5)
        .is_some_and(|s| s.eq_ignore_ascii_case("<html"))
    {
        if let Some((_, rest)) = document.split_once('>') {
            body = rest.trim_start();
        }
    }
    let meta = format!(r#"{CSP}<meta charset="utf-8">"#);
    if body
        .get(..6)
        .is_some_and(|s| s.eq_ignore_ascii_case("<head>"))
    {
        let (prefix, rest) = document.split_at(document.len() - body.len() + 6);
        let policy = if rest.trim_start().starts_with(r#"<meta charset="utf-8">"#) {
            CSP
        } else {
            &meta
        };
        return format!("<!doctype html>{prefix}{policy}{rest}");
    }
    if body.len() != document.len() {
        let prefix = &document[..document.len() - body.len()];
        return format!("<!doctype html>{prefix}<head>{meta}</head>{body}");
    }
    format!("<!doctype html><html><head>{meta}</head><body>{body}</body></html>")
}

#[test]
fn print_has_one_doctype_and_early_policy() {
    for html in [
        r#"<!DOCTYPE html><html lang="id"><HeAd><title>Kas</title></head><body>Kas</body></html>"#,
        r#"<html><head><meta charset="utf-8"></head><body>Kas</body></html>"#,
        "<html><body>Kas</body></html>",
        "<p>Kas</p>",
    ] {
        let doc = print_document(html).to_ascii_lowercase();
        assert_eq!(doc.matches("<!doctype").count(), 1);
        assert_eq!(doc.matches("<head>").count(), 1);
        assert_eq!(doc.matches("charset=").count(), 1);
        assert!(doc.contains(r#"<head><meta http-equiv="content-security-policy""#));
        assert!(doc.find("default-src 'none'").unwrap() < doc.find("kas").unwrap());
    }
}

#[tauri::command]
pub async fn finkas_print_html(
    app: AppHandle,
    dir: State<'_, tempfile::TempDir>,
    title: String,
    html: String,
) -> Result<Value, String> {
    let mut temp = tempfile::Builder::new()
        .prefix(&safe_stem(&title))
        .suffix(".html")
        .tempfile_in(dir.path())
        .map_err(error)?;
    temp.write_all(print_document(&html).as_bytes())
        .map_err(error)?;
    let (_, path) = temp.keep().map_err(error)?;
    let opened = app
        .opener()
        .open_path(path.to_string_lossy().into_owned(), None::<&str>)
        .is_ok();
    Ok(json!({"opened":opened,"path":path}))
}

#[tauri::command]
pub fn finkas_open_external(
    app: AppHandle,
    api: State<'_, ApiProxy>,
    url: String,
) -> Result<(), String> {
    let url = validate_external_url(&url, &api.public_origin())?;
    app.opener()
        .open_url(url.as_str(), None::<&str>)
        .map_err(error)
}

#[tauri::command]
pub fn finkas_clipboard_write(app: AppHandle, text: String) -> Result<(), String> {
    app.clipboard().write_text(text).map_err(error)
}

#[tauri::command]
pub async fn finkas_confirm(app: AppHandle, title: String, message: String) -> bool {
    app.dialog()
        .message(message)
        .title(title)
        .buttons(MessageDialogButtons::OkCancel)
        .blocking_show()
}

#[test]
fn export_names_are_single_safe_components() {
    assert_eq!(
        export_name("Laporan_Kas_2026-11.csv", "text/csv;charset=utf-8").unwrap(),
        "Laporan_Kas_2026-11.csv"
    );
    assert_eq!(
        export_name("../..\\CON.exe", "application/json").unwrap(),
        "Finkas.json"
    );
    assert_eq!(
        export_name("LPT1", "application/pdf").unwrap(),
        "Finkas.pdf"
    );
    assert!(export_name("x.exe", "application/x-msdownload").is_err());
}
