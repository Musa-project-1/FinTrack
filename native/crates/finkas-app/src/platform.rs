use std::collections::VecDeque;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
#[cfg(target_os = "android")]
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

#[cfg(target_os = "android")]
static ANDROID_DATA_DIR: OnceLock<PathBuf> = OnceLock::new();

#[cfg(target_os = "android")]
pub fn set_android_data_dir(dir: PathBuf) {
    let _ = ANDROID_DATA_DIR.set(dir);
}

pub const APP_IDENTIFIER: &str = "id.finkas.app";
pub const REVEAL_ALLOWLIST_CAPACITY: usize = 64;
pub const PICKED_FOLDERS_CAPACITY: usize = 16;
pub const MAX_SNAPSHOT_BYTES: u64 = 20 * 1024 * 1024;
pub const DEFAULT_WINDOW_WIDTH: u32 = 1200;
pub const DEFAULT_WINDOW_HEIGHT: u32 = 720;
pub const WINDOW_MIN_WIDTH: u32 = 860;
pub const WINDOW_MAX_WIDTH: u32 = 3840;
pub const WINDOW_MIN_HEIGHT: u32 = 520;
pub const WINDOW_MAX_HEIGHT: u32 = 2160;

pub const PRINT_CSP_META: &str = concat!(
    "<meta http-equiv=\"Content-Security-Policy\" content=\"",
    "default-src 'none'; style-src 'unsafe-inline'; img-src data:; ",
    "base-uri 'none'; form-action 'none'; object-src 'none'; frame-ancestors 'none'\">"
);

/// Reuse the exact v1.2.0 app data directory (`id.finkas.app`) so keyring sessions,
/// `offline.sqlite3`, and `auto-backup.json` carry over seamlessly.
pub fn app_data_dir() -> PathBuf {
    #[cfg(target_os = "android")]
    {
        if let Some(dir) = ANDROID_DATA_DIR.get() {
            ensure_private_dir(dir);
            return dir.clone();
        }
        let dir = std::env::temp_dir().join(APP_IDENTIFIER);
        ensure_private_dir(&dir);
        return dir;
    }

    #[cfg(target_os = "windows")]
    if let Some(base) = std::env::var_os("LOCALAPPDATA") {
        let dir = PathBuf::from(base).join(APP_IDENTIFIER);
        let _ = fs::create_dir_all(&dir);
        return dir;
    }

    #[cfg(target_os = "macos")]
    if let Some(home) = std::env::var_os("HOME") {
        let dir = PathBuf::from(home)
            .join("Library")
            .join("Application Support")
            .join(APP_IDENTIFIER);
        let _ = fs::create_dir_all(&dir);
        return dir;
    }

    #[cfg(all(unix, not(target_os = "macos"), not(target_os = "android")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_DATA_HOME").filter(|s| !s.is_empty()) {
            let dir = PathBuf::from(xdg).join(APP_IDENTIFIER);
            ensure_private_dir(&dir);
            return dir;
        }
        if let Some(home) = std::env::var_os("HOME").filter(|s| !s.is_empty()) {
            let dir = PathBuf::from(home)
                .join(".local")
                .join("share")
                .join(APP_IDENTIFIER);
            ensure_private_dir(&dir);
            return dir;
        }
    }

    #[cfg(not(target_os = "android"))]
    {
        let dir = std::env::temp_dir().join(APP_IDENTIFIER);
        ensure_private_dir(&dir);
        return dir;
    }
}

/// Private cache directory under `app_data_dir()/cache` (mode `0o700` on Unix).
pub fn app_cache_dir() -> PathBuf {
    let dir = app_data_dir().join("cache");
    ensure_private_dir(&dir);
    dir
}

pub fn ensure_private_dir(dir: &Path) {
    let _ = fs::create_dir_all(dir);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
    }
}

/// Clamp desktop window dimensions to safe bounds (`860..=3840` × `520..=2160`).
pub fn clamp_window_size(width: u32, height: u32) -> (u32, u32) {
    (
        width.clamp(WINDOW_MIN_WIDTH, WINDOW_MAX_WIDTH),
        height.clamp(WINDOW_MIN_HEIGHT, WINDOW_MAX_HEIGHT),
    )
}

/// Fit a desired logical window size inside the active monitor's usable work area
/// (accounting for DPI scale factor, titlebar/borders, and taskbar) and return
/// `(fit_logical_w, fit_logical_h, physical_offset_x, physical_offset_y)`.
pub fn fit_window_to_monitor(
    desired_w: u32,
    desired_h: u32,
    mon_phys_w: u32,
    mon_phys_h: u32,
    scale_factor: f64,
) -> (u32, u32, i32, i32) {
    let sf = if scale_factor.is_finite() {
        scale_factor.clamp(0.5, 4.0)
    } else {
        1.0
    };
    let mon_lw = (mon_phys_w as f64 / sf).floor() as u32;
    let mon_lh = (mon_phys_h as f64 / sf).floor() as u32;
    let avail_w = mon_lw.saturating_sub(40).max(640);
    let avail_h = mon_lh.saturating_sub(92).max(460);
    let (cw, ch) = clamp_window_size(desired_w, desired_h);
    let fit_w = cw.min(avail_w);
    let fit_h = ch.min(avail_h);
    let usable_ph = mon_phys_h.saturating_sub((48.0 * sf).round() as u32);
    let win_pw = (fit_w as f64 * sf).round() as u32;
    let win_ph = ((fit_h as f64 + 32.0) * sf).round() as u32;
    let off_x = ((mon_phys_w.saturating_sub(win_pw)) / 2) as i32;
    let off_y = ((usable_ph.saturating_sub(win_ph)) / 2) as i32;
    (fit_w, fit_h, off_x, off_y)
}

fn default_true() -> bool {
    true
}

/// Persistent UI preferences stored atomically in `app_data_dir()/preferences.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AppPreferences {
    pub palette_index: i32,
    pub dark_mode: bool,
    /// `0 = Light`, `1 = Dark`, `2 = Auto` (follow OS color scheme).
    pub theme_mode: i32,
    pub compact_numbers: bool,
    pub privacy_mode: bool,
    pub auto_privacy_blur: bool,
    pub reduced_motion: bool,
    pub ambient_enabled: bool,
    /// `0 = Aurora`, `1 = Mesh Glow`, `2 = Dot Matrix`, `3 = Horizon`, `4 = Prisma`.
    pub ambient_style: i32,
    #[serde(default = "default_true")]
    pub show_splash_screen: bool,
    pub kasi_visible: bool,
    pub low_ram_mode: bool,
    pub last_group_id: String,
    pub sidebar_collapsed: bool,
    pub window_width: u32,
    pub window_height: u32,
    #[serde(default)]
    pub window_maximized: bool,
}

impl Default for AppPreferences {
    fn default() -> Self {
        Self {
            palette_index: 0,
            dark_mode: false,
            theme_mode: 0,
            compact_numbers: false,
            privacy_mode: false,
            auto_privacy_blur: false,
            reduced_motion: false,
            ambient_enabled: true,
            ambient_style: 0,
            show_splash_screen: true,
            kasi_visible: true,
            low_ram_mode: false,
            last_group_id: String::new(),
            sidebar_collapsed: false,
            window_width: DEFAULT_WINDOW_WIDTH,
            window_height: DEFAULT_WINDOW_HEIGHT,
            window_maximized: false,
        }
    }
}

impl AppPreferences {
    pub fn sanitized(mut self) -> Self {
        self.palette_index = self.palette_index.clamp(0, 3);
        self.theme_mode = self.theme_mode.clamp(0, 2);
        self.ambient_style = self.ambient_style.clamp(0, 4);
        let (w, h) = clamp_window_size(self.window_width, self.window_height);
        self.window_width = w;
        self.window_height = h;
        self
    }

    pub fn load_from(path: &Path) -> Self {
        match fs::read(path) {
            Ok(bytes) => {
                let has_theme_mode = serde_json::from_slice::<serde_json::Value>(&bytes)
                    .ok()
                    .and_then(|v| v.get("themeMode").cloned())
                    .is_some();
                let mut prefs = serde_json::from_slice::<Self>(&bytes)
                    .map(Self::sanitized)
                    .unwrap_or_default();
                if !has_theme_mode && prefs.dark_mode {
                    prefs.theme_mode = 1;
                }
                prefs
            }
            Err(_) => Self::default(),
        }
    }

    pub fn save_to(&self, path: &Path) -> Result<(), String> {
        let clean = self.clone().sanitized();
        let parent = path
            .parent()
            .ok_or_else(|| "Path preferensi tidak valid.".to_owned())?;
        ensure_private_dir(parent);
        let bytes = serde_json::to_vec_pretty(&clean).map_err(|e| e.to_string())?;
        write_atomic(parent, path, &bytes)
    }
}

/// Atomically write bytes via a sibling temp file (`tempfile::NamedTempFile`) + `sync_all` + `persist`.
pub fn write_atomic(dir: &Path, target: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = tmp
            .as_file()
            .set_permissions(fs::Permissions::from_mode(0o600));
    }
    tmp.write_all(bytes).map_err(|e| e.to_string())?;
    tmp.as_file().sync_all().map_err(|e| e.to_string())?;
    tmp.persist(target).map_err(|e| e.error.to_string())?;
    Ok(())
}

/// Bounded FIFO allowlist (max 64 canonical paths) restricting which local paths
/// may be revealed in the OS file explorer.
#[derive(Debug, Clone)]
pub struct RevealAllowlist {
    capacity: usize,
    entries: VecDeque<PathBuf>,
}

impl Default for RevealAllowlist {
    fn default() -> Self {
        Self::new(REVEAL_ALLOWLIST_CAPACITY)
    }
}

impl RevealAllowlist {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            entries: VecDeque::new(),
        }
    }

    pub fn allow(&mut self, path: &Path) -> Option<PathBuf> {
        let canonical = fs::canonicalize(path).ok()?;
        if let Some(pos) = self.entries.iter().position(|p| p == &canonical) {
            self.entries.remove(pos);
        }
        while self.entries.len() >= self.capacity {
            self.entries.pop_front();
        }
        self.entries.push_back(canonical.clone());
        Some(canonical)
    }

    pub fn is_allowed(&self, path: &Path) -> bool {
        let Ok(canonical) = fs::canonicalize(path) else {
            return false;
        };
        self.entries.iter().any(|p| p == &canonical)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Inject a strict zero-script, zero-network CSP meta tag into printable HTML documents.
pub fn inject_print_csp(html: &str) -> String {
    let lower = html.to_ascii_lowercase();
    if lower.contains("http-equiv=\"content-security-policy\"")
        || lower.contains("http-equiv='content-security-policy'")
    {
        return html.to_owned();
    }
    if let Some(idx) = lower.find("<head>") {
        let insert_at = idx + "<head>".len();
        let mut out = String::with_capacity(html.len() + PRINT_CSP_META.len() + 1);
        out.push_str(&html[..insert_at]);
        out.push_str(PRINT_CSP_META);
        out.push_str(&html[insert_at..]);
        return out;
    }
    if let Some(head_start) = lower.find("<head ") {
        if let Some(rel_end) = lower[head_start..].find('>') {
            let insert_at = head_start + rel_end + 1;
            let mut out = String::with_capacity(html.len() + PRINT_CSP_META.len() + 1);
            out.push_str(&html[..insert_at]);
            out.push_str(PRINT_CSP_META);
            out.push_str(&html[insert_at..]);
            return out;
        }
    }
    format!("<!doctype html><html lang=\"id\"><head><meta charset=\"utf-8\">{PRINT_CSP_META}</head><body>{html}</body></html>")
}

fn sanitize_stem(stem: &str) -> String {
    let cleaned: String = stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .take(64)
        .collect();
    if cleaned.is_empty() {
        "dokumen".to_owned()
    } else {
        cleaned
    }
}

/// Write CSP-hardened HTML into `app_cache_dir()/print/` and open it in the default browser.
pub fn open_print_html(html: &str, stem: &str) -> Result<PathBuf, String> {
    let print_dir = app_cache_dir().join("print");
    ensure_private_dir(&print_dir);
    let safe_stem = sanitize_stem(stem);
    let stamp = chrono::Utc::now().format("%Y%m%d-%H%M%S");
    let path = print_dir.join(format!("Finkas_{safe_stem}_{stamp}.html"));
    let hardened = inject_print_csp(html);
    write_atomic(&print_dir, &path, hardened.as_bytes())?;

    #[cfg(not(target_os = "android"))]
    open::that(&path).map_err(|e| format!("Gagal membuka pratinjau cetak: {e}"))?;

    #[cfg(target_os = "android")]
    let _ = &path;

    Ok(path)
}

pub fn copy_to_clipboard(text: &str) -> Result<(), String> {
    #[cfg(not(target_os = "android"))]
    {
        let mut cb =
            arboard::Clipboard::new().map_err(|e| format!("Papan klip tidak tersedia: {e}"))?;
        cb.set_text(text.to_owned())
            .map_err(|e| format!("Gagal menyalin teks: {e}"))?;
        Ok(())
    }
    #[cfg(target_os = "android")]
    {
        let _ = text;
        Err("Salin papan klip belum tersedia di perangkat ini.".to_owned())
    }
}

pub fn open_external_safe(raw_url: &str, public_origin: &str) -> Result<(), String> {
    let parsed = finkas_core::external_url::validate_external_url(raw_url, public_origin)
        .map_err(|_| "Tautan eksternal diblokir demi keamanan.".to_owned())?;
    #[cfg(not(target_os = "android"))]
    {
        open::that(parsed.as_str()).map_err(|e| format!("Gagal membuka tautan: {e}"))?;
        Ok(())
    }
    #[cfg(target_os = "android")]
    {
        open_android_url(parsed.as_str())
            .map_err(|_| "Tidak dapat membuka tautan. Pastikan browser sudah terpasang.".to_owned())
    }
}

#[cfg(target_os = "android")]
fn open_android_url(url: &str) -> jni::errors::Result<()> {
    use jni::objects::{JObject, JValue};

    const FLAG_ACTIVITY_NEW_TASK: i32 = 0x1000_0000;

    let context = ndk_context::android_context();
    // android-activity 0.6 initializes ndk_context with the JVM and process-lifetime Application global ref.
    let vm = unsafe { jni::JavaVM::from_raw(context.vm().cast())? };
    let mut env = vm.attach_current_thread()?;
    let result = env.with_local_frame(16, |env| {
        let app_context = unsafe { JObject::from_raw(context.context().cast()) };
        let url_str = env.new_string(url)?;
        let uri = env
            .call_static_method(
                "android/net/Uri",
                "parse",
                "(Ljava/lang/String;)Landroid/net/Uri;",
                &[JValue::Object(&url_str)],
            )?
            .l()?;
        let action = env.new_string("android.intent.action.VIEW")?;
        let intent = env.new_object(
            "android/content/Intent",
            "(Ljava/lang/String;Landroid/net/Uri;)V",
            &[JValue::Object(&action), JValue::Object(&uri)],
        )?;
        let category = env.new_string("android.intent.category.BROWSABLE")?;
        env.call_method(
            &intent,
            "addCategory",
            "(Ljava/lang/String;)Landroid/content/Intent;",
            &[JValue::Object(&category)],
        )?;
        env.call_method(
            &intent,
            "addFlags",
            "(I)Landroid/content/Intent;",
            &[JValue::Int(FLAG_ACTIVITY_NEW_TASK)],
        )?;
        env.call_method(
            &app_context,
            "startActivity",
            "(Landroid/content/Intent;)V",
            &[JValue::Object(&intent)],
        )?;
        Ok(())
    });
    if result.is_err() && matches!(env.exception_check(), Ok(true)) {
        #[cfg(debug_assertions)]
        let _ = env.exception_describe();
        let _ = env.exception_clear();
    }
    result
}

pub fn save_text_dialog(
    default_name: &str,
    filter_label: &str,
    ext: &str,
    content: &str,
) -> Result<Option<PathBuf>, String> {
    save_bytes_dialog(default_name, filter_label, ext, content.as_bytes())
}

pub fn save_bytes_dialog(
    default_name: &str,
    filter_label: &str,
    ext: &str,
    bytes: &[u8],
) -> Result<Option<PathBuf>, String> {
    #[cfg(not(target_os = "android"))]
    {
        let picked = rfd::FileDialog::new()
            .set_file_name(default_name)
            .add_filter(filter_label, &[ext])
            .save_file();
        let Some(path) = picked else {
            return Ok(None);
        };
        let parent = path
            .parent()
            .ok_or_else(|| "Folder tujuan tidak valid.".to_owned())?;
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        write_atomic(parent, &path, bytes)?;
        Ok(Some(path))
    }
    #[cfg(target_os = "android")]
    {
        let _ = (default_name, filter_label, ext, bytes);
        Err("Dialog simpan berkas belum tersedia di perangkat ini.".to_owned())
    }
}

/// Reject Windows UNC / network share paths (`\\server\share`, `//server/share`, `\\?\UNC\...`).
pub fn is_unc_path(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.starts_with(r"\\?\UNC\") || trimmed.starts_with(r"\\.\UNC\") {
        return true;
    }
    // Strip Windows extended-length local prefix `\\?\` when checking bare double slashes.
    if let Some(rest) = trimmed.strip_prefix(r"\\?\") {
        let lower = rest.to_ascii_lowercase();
        return lower.starts_with("unc\\") || lower.starts_with("unc/");
    }
    trimmed.starts_with(r"\\") || trimmed.starts_with("//")
}

/// Bounded session allowlist restricting Auto-Backup destination folders to directories
/// explicitly picked by the user via OS folder picker (or already persisted in `auto-backup.json`).
#[derive(Debug, Clone)]
pub struct PickedFolders {
    capacity: usize,
    entries: VecDeque<PathBuf>,
}

impl Default for PickedFolders {
    fn default() -> Self {
        Self::new(PICKED_FOLDERS_CAPACITY)
    }
}

impl PickedFolders {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            entries: VecDeque::new(),
        }
    }

    pub fn record(&mut self, path: &Path) -> Result<PathBuf, String> {
        let raw = path.to_string_lossy();
        if is_unc_path(&raw) {
            return Err("Folder jaringan (UNC) tidak diizinkan untuk backup lokal.".to_owned());
        }
        let canonical = fs::canonicalize(path)
            .map_err(|_| "Folder backup tidak ditemukan atau tidak dapat diakses.".to_owned())?;
        if is_unc_path(&canonical.to_string_lossy()) {
            return Err("Folder jaringan (UNC) tidak diizinkan untuk backup lokal.".to_owned());
        }
        if !canonical.is_dir() {
            return Err("Lokasi yang dipilih bukan sebuah folder.".to_owned());
        }
        if let Some(pos) = self.entries.iter().position(|p| p == &canonical) {
            self.entries.remove(pos);
        }
        while self.entries.len() >= self.capacity {
            self.entries.pop_front();
        }
        self.entries.push_back(canonical.clone());
        Ok(canonical)
    }

    pub fn is_picked(&self, path: &Path) -> bool {
        if is_unc_path(&path.to_string_lossy()) {
            return false;
        }
        let Ok(canonical) = fs::canonicalize(path) else {
            return false;
        };
        if is_unc_path(&canonical.to_string_lossy()) {
            return false;
        }
        self.entries.iter().any(|p| p == &canonical)
    }

    /// Validate an Auto-Backup configuration save against the picked-folder allowlist
    /// or the existing persisted folder. Rejects `enabled && folder.is_none()` and UNC paths.
    pub fn validate_backup_save(
        &self,
        enabled: bool,
        folder: Option<&str>,
        existing_persisted: Option<&str>,
    ) -> Result<Option<String>, String> {
        let trimmed = folder.map(str::trim).filter(|s| !s.is_empty());
        let Some(raw) = trimmed else {
            if enabled {
                return Err(
                    "Pilih folder backup terlebih dahulu sebelum mengaktifkan Backup Otomatis."
                        .to_owned(),
                );
            }
            return Ok(None);
        };
        if is_unc_path(raw) {
            return Err("Folder jaringan (UNC) tidak diizinkan untuk backup lokal.".to_owned());
        }
        let candidate = Path::new(raw);
        let canonical = fs::canonicalize(candidate)
            .map_err(|_| "Folder backup tidak ditemukan atau tidak dapat diakses.".to_owned())?;
        if is_unc_path(&canonical.to_string_lossy()) {
            return Err("Folder jaringan (UNC) tidak diizinkan untuk backup lokal.".to_owned());
        }
        if !canonical.is_dir() {
            return Err("Lokasi backup bukan sebuah folder yang valid.".to_owned());
        }
        let matches_picked = self.entries.iter().any(|p| p == &canonical);
        let matches_persisted = existing_persisted
            .map(str::trim)
            .filter(|s| !s.is_empty() && !is_unc_path(s))
            .and_then(|s| fs::canonicalize(Path::new(s)).ok())
            .is_some_and(|p| p == canonical);
        if !matches_picked && !matches_persisted {
            return Err(
                "Folder backup harus dipilih melalui tombol \"Pilih Folder\" demi keamanan."
                    .to_owned(),
            );
        }
        Ok(Some(raw.to_owned()))
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

pub fn pick_backup_folder() -> Result<Option<PathBuf>, String> {
    #[cfg(not(target_os = "android"))]
    {
        Ok(rfd::FileDialog::new().pick_folder())
    }
    #[cfg(target_os = "android")]
    {
        Err("Pemilih folder backup hanya tersedia di versi desktop.".to_owned())
    }
}

pub fn pick_json_file() -> Result<Option<(String, PathBuf, Vec<u8>)>, String> {
    #[cfg(not(target_os = "android"))]
    {
        let picked = rfd::FileDialog::new()
            .add_filter("Snapshot JSON Finkas", &["json"])
            .pick_file();
        let Some(path) = picked else {
            return Ok(None);
        };
        let meta = fs::metadata(&path).map_err(|e| format!("Gagal membaca metadata berkas: {e}"))?;
        if meta.len() > MAX_SNAPSHOT_BYTES {
            return Err(
                "Ukuran berkas snapshot melebihi batas maksimum 20 MB.".to_owned(),
            );
        }
        let bytes = fs::read(&path).map_err(|e| format!("Gagal membaca berkas snapshot: {e}"))?;
        if bytes.len() as u64 > MAX_SNAPSHOT_BYTES {
            return Err(
                "Ukuran berkas snapshot melebihi batas maksimum 20 MB.".to_owned(),
            );
        }
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("snapshot.json")
            .to_owned();
        Ok(Some((name, path, bytes)))
    }
    #[cfg(target_os = "android")]
    {
        Err("Pemilih berkas snapshot belum tersedia di perangkat ini.".to_owned())
    }
}

/// Dispatch a non-fatal OS notification on desktop (no-op on Android).
pub fn send_os_notification(title: &str, body: &str) {
    #[cfg(not(any(test, target_os = "android")))]
    {
        let _ = notify_rust::Notification::new()
            .appname("Finkas")
            .summary(title)
            .body(body)
            .show();
    }
    #[cfg(any(test, target_os = "android"))]
    {
        let _ = (title, body);
    }
}

/// Decode the official embedded Finkas app icon as a crisp 32x32 RGBA tray icon,
/// falling back to the procedural cobalt monogram if decoding ever fails.
#[cfg(not(target_os = "android"))]
pub fn build_tray_icon_rgba() -> (Vec<u8>, u32, u32) {
    let size = 32u32;
    let decoded = image::load_from_memory_with_format(
        include_bytes!("../assets/finkas-icon.png"),
        image::ImageFormat::Png,
    )
    .ok()
    .map(|img| {
        let resized = img.resize_exact(size, size, image::imageops::FilterType::Lanczos3);
        (resized.to_rgba8().into_raw(), size, size)
    });
    decoded.unwrap_or_else(|| {
        let mut rgba = vec![0u8; (size * size * 4) as usize];
        for y in 0..size {
            for x in 0..size {
                let idx = ((y * size + x) * 4) as usize;
                let dx = (x as f32 - 15.5).abs();
                let dy = (y as f32 - 15.5).abs();
                let inside_badge = dx <= 13.5
                    && dy <= 13.5
                    && !(dx > 9.5 && dy > 9.5 && (dx - 9.5).hypot(dy - 9.5) > 4.0);
                if inside_badge {
                    let is_f = (x >= 10 && x <= 14 && y >= 7 && y <= 24)
                        || (x >= 10 && x <= 22 && y >= 7 && y <= 11)
                        || (x >= 10 && x <= 19 && y >= 14 && y <= 17);
                    if is_f {
                        rgba[idx] = 248;
                        rgba[idx + 1] = 250;
                        rgba[idx + 2] = 254;
                        rgba[idx + 3] = 255;
                    } else {
                        let shade = (y as f32 / 31.0 * 18.0) as u8;
                        rgba[idx] = 0;
                        rgba[idx + 1] = 71u8.saturating_sub(shade / 2);
                        rgba[idx + 2] = 224u8.saturating_sub(shade);
                        rgba[idx + 3] = 255;
                    }
                }
            }
        }
        (rgba, size, size)
    })
}

pub fn pick_attachment_file() -> Result<Option<(String, String, Vec<u8>)>, String> {
    #[cfg(not(target_os = "android"))]
    {
        let picked = rfd::FileDialog::new()
            .add_filter("Bukti (Gambar / PDF)", &["jpg", "jpeg", "png", "webp", "pdf"])
            .pick_file();
        let Some(path) = picked else {
            return Ok(None);
        };
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("bukti.jpg")
            .to_owned();
        let mime = guess_mime_from_name(&name).to_owned();
        let bytes = fs::read(&path).map_err(|e| format!("Gagal membaca berkas: {e}"))?;
        Ok(Some((name, mime, bytes)))
    }
    #[cfg(target_os = "android")]
    {
        Err("Pemilih berkas belum tersedia di perangkat ini.".to_owned())
    }
}

pub fn guess_mime_from_name(name: &str) -> &'static str {
    let lower = name.trim().to_ascii_lowercase();
    if lower.ends_with(".pdf") {
        "application/pdf"
    } else if lower.ends_with(".png") {
        "image/png"
    } else if lower.ends_with(".webp") {
        "image/webp"
    } else {
        "image/jpeg"
    }
}

pub fn reveal_in_explorer(path: &Path, allowlist: &RevealAllowlist) -> Result<(), String> {
    if !allowlist.is_allowed(path) {
        return Err("Lokasi berkas tidak terdaftar pada daftar aman sesi ini.".to_owned());
    }
    let canonical = fs::canonicalize(path).map_err(|e| e.to_string())?;
    let target = if canonical.is_file() {
        canonical.parent().unwrap_or(&canonical)
    } else {
        canonical.as_path()
    };

    #[cfg(not(target_os = "android"))]
    {
        open::that(target).map_err(|e| format!("Gagal membuka folder: {e}"))?;
        Ok(())
    }
    #[cfg(target_os = "android")]
    {
        let _ = target;
        Err("Pembuka folder belum tersedia di perangkat ini.".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reveal_allowlist_bounds_at_capacity_and_rejects_unlisted() {
        let dir = tempfile::tempdir().unwrap();
        let mut allowlist = RevealAllowlist::new(3);
        let mut files = Vec::new();
        for i in 0..4 {
            let p = dir.path().join(format!("f{i}.txt"));
            fs::write(&p, b"ok").unwrap();
            files.push(p);
        }
        let unlisted = dir.path().join("other.txt");
        fs::write(&unlisted, b"no").unwrap();

        for p in &files {
            allowlist.allow(p).unwrap();
        }
        assert_eq!(allowlist.len(), 3);
        assert!(!allowlist.is_allowed(&files[0]));
        assert!(allowlist.is_allowed(&files[1]));
        assert!(allowlist.is_allowed(&files[2]));
        assert!(allowlist.is_allowed(&files[3]));
        assert!(!allowlist.is_allowed(&unlisted));
    }

    #[test]
    fn preferences_roundtrip_atomic_and_sanitizes_palette() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preferences.json");
        let prefs = AppPreferences {
            palette_index: 99,
            dark_mode: true,
            theme_mode: 9,
            compact_numbers: true,
            privacy_mode: true,
            auto_privacy_blur: true,
            reduced_motion: false,
            ambient_enabled: false,
            ambient_style: 99,
            show_splash_screen: false,
            kasi_visible: false,
            low_ram_mode: true,
            last_group_id: "rt_04".to_owned(),
            sidebar_collapsed: true,
            window_width: 200,
            window_height: 9000,
            window_maximized: true,
        };
        prefs.save_to(&path).unwrap();
        let loaded = AppPreferences::load_from(&path);
        assert_eq!(loaded.palette_index, 3);
        assert!(loaded.dark_mode);
        assert_eq!(loaded.theme_mode, 2);
        assert!(loaded.compact_numbers);
        assert!(loaded.privacy_mode);
        assert!(loaded.auto_privacy_blur);
        assert!(!loaded.ambient_enabled);
        assert_eq!(loaded.ambient_style, 4);
        assert!(!loaded.show_splash_screen);
        assert!(!loaded.kasi_visible);
        assert!(loaded.low_ram_mode);
        assert_eq!(loaded.last_group_id, "rt_04");
        assert!(loaded.sidebar_collapsed);
        assert_eq!(loaded.window_width, WINDOW_MIN_WIDTH);
        assert_eq!(loaded.window_height, WINDOW_MAX_HEIGHT);
        assert!(loaded.window_maximized);
    }

    #[test]
    fn preferences_window_clamping_and_legacy_dark_mode_migration() {
        assert_eq!(clamp_window_size(100, 100), (860, 520));
        assert_eq!(clamp_window_size(1440, 900), (1440, 900));
        assert_eq!(clamp_window_size(9999, 9999), (3840, 2160));

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("legacy_prefs.json");
        fs::write(&path, r#"{"paletteIndex":1,"darkMode":true}"#).unwrap();
        let loaded = AppPreferences::load_from(&path);
        assert_eq!(loaded.palette_index, 1);
        assert!(loaded.dark_mode);
        assert_eq!(loaded.theme_mode, 1);
        assert_eq!(loaded.ambient_style, 0);
        assert!(loaded.show_splash_screen);
        assert_eq!(loaded.window_width, DEFAULT_WINDOW_WIDTH);
        assert_eq!(loaded.window_height, DEFAULT_WINDOW_HEIGHT);
        assert!(!loaded.window_maximized);
        assert!(!loaded.auto_privacy_blur);
    }

    #[test]
    fn fit_window_to_monitor_handles_dpi_scales_and_centers_above_taskbar() {
        // 1080p @ 150% -> logical 1280x720, usable 1240x628
        let (w150, h150, x150, y150) = fit_window_to_monitor(1280, 983, 1920, 1080, 1.5);
        assert_eq!((w150, h150), (1240, 628));
        assert_eq!(x150, 30);
        assert_eq!(y150, 9);

        // 1080p @ 125% -> logical 1536x864, usable 1496x772
        let (w125, h125, x125, y125) = fit_window_to_monitor(1200, 720, 1920, 1080, 1.25);
        assert_eq!((w125, h125), (1200, 720));
        assert!(x125 > 0 && y125 > 0);
        assert!((y125 as u32) + ((720.0 + 32.0) * 1.25_f64).round() as u32 <= 1080 - 60);

        // 1080p @ 100% -> logical 1920x1080, usable 1880x988
        let (w100, h100, x100, y100) = fit_window_to_monitor(1200, 720, 1920, 1080, 1.0);
        assert_eq!((w100, h100), (1200, 720));
        assert_eq!(x100, 360);
        assert_eq!(y100, 140);

        // 4K @ 200% -> logical 1920x1080, usable 1880x988
        let (w4k, h4k, x4k, y4k) = fit_window_to_monitor(1440, 900, 3840, 2160, 2.0);
        assert_eq!((w4k, h4k), (1440, 900));
        assert_eq!(x4k, 480);
        assert_eq!(y4k, 100);
    }

    #[cfg(not(target_os = "android"))]
    #[test]
    fn tray_icon_decodes_official_png_32x32_non_uniform() {
        let (rgba, w, h) = build_tray_icon_rgba();
        assert_eq!((w, h), (32, 32));
        assert_eq!(rgba.len(), (32 * 32 * 4) as usize);
        let first = &rgba[0..4];
        let has_variation = rgba.chunks_exact(4).any(|px| px != first);
        assert!(has_variation, "tray icon pixels should not be uniform");
        let has_opaque = rgba.chunks_exact(4).any(|px| px[3] > 200);
        assert!(has_opaque, "tray icon should contain opaque pixels");
    }

    #[test]
    fn picked_folders_allowlist_rejects_unpicked_unc_and_enabled_without_folder() {
        let dir = tempfile::tempdir().unwrap();
        let picked_dir = dir.path().join("picked");
        let persisted_dir = dir.path().join("persisted");
        let unpicked_dir = dir.path().join("unpicked");
        fs::create_dir_all(&picked_dir).unwrap();
        fs::create_dir_all(&persisted_dir).unwrap();
        fs::create_dir_all(&unpicked_dir).unwrap();

        let mut allow = PickedFolders::new(4);

        // enabled && None must fail
        assert!(allow.validate_backup_save(true, None, None).is_err());
        assert!(allow.validate_backup_save(true, Some("   "), None).is_err());
        // disabled && None is allowed
        assert_eq!(allow.validate_backup_save(false, None, None).unwrap(), None);

        // UNC paths must be rejected everywhere
        for unc in [
            r"\\server\share\backup",
            r"//server/share/backup",
            r"\\?\UNC\server\share",
        ] {
            assert!(is_unc_path(unc));
            assert!(allow.record(Path::new(unc)).is_err());
            assert!(allow.validate_backup_save(true, Some(unc), Some(unc)).is_err());
        }

        // Unpicked folder fails unless it matches existing persisted folder
        let unpicked_s = unpicked_dir.to_string_lossy().to_string();
        assert!(allow
            .validate_backup_save(true, Some(&unpicked_s), None)
            .is_err());

        let persisted_s = persisted_dir.to_string_lossy().to_string();
        assert!(allow
            .validate_backup_save(true, Some(&persisted_s), Some(&persisted_s))
            .is_ok());

        // Recording a folder allows saving it
        allow.record(&picked_dir).unwrap();
        let picked_s = picked_dir.to_string_lossy().to_string();
        assert!(allow
            .validate_backup_save(true, Some(&picked_s), None)
            .is_ok());
    }

    #[test]
    fn inject_print_csp_inserts_meta_and_avoids_duplication() {
        let html = "<!doctype html><html><head><title>Struk</title></head><body>OK</body></html>";
        let hardened = inject_print_csp(html);
        assert!(hardened.contains("Content-Security-Policy"));
        assert!(hardened.contains("default-src 'none'"));
        assert!(hardened.contains("img-src data:"));

        let twice = inject_print_csp(&hardened);
        assert_eq!(twice.matches("Content-Security-Policy").count(), 1);

        let fragment = "<p>Halo</p>";
        let wrapped = inject_print_csp(fragment);
        assert!(wrapped.contains("Content-Security-Policy"));
        assert!(wrapped.contains("<p>Halo</p>"));
    }
}
