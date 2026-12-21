use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    fs,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
    sync::Mutex,
};
use tempfile::NamedTempFile;

use crate::api_proxy::{ApiProxy, ApiResponse};
use crate::models::{
    is_valid_group_id, normalize_monthly_fee, normalize_payment_account_value, now_iso_utc,
    AuditEntry, Group, LedgerState, SuperAdminEntry, DEFAULT_MONTHLY_FEE,
};
use crate::offline_queue::OfflineQueue;
use crate::vault::SecretVault;

pub const API_DATA: &str = "/api/data";
pub const API_LOGIN: &str = "/api/login";
pub const API_LOGIN_GOOGLE: &str = "/api/login-google";
pub const API_GROUP_ADMIN: &str = "/api/create-group";
pub const API_VERIFY_PIN: &str = "/api/verify-group-pin";
pub const API_LOGOUT: &str = "/api/logout";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSnapshot {
    pub is_admin: bool,
    pub is_super_admin: bool,
    pub admin_role: String,
    pub admin_email: String,
    pub admin_view_mode: String,
    pub unlocked_group_ids: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct ApiResult<T> {
    pub status: bool,
    pub http_status: u16,
    pub message: String,
    pub unauthorized: bool,
    pub updated_at: Option<String>,
    pub data: Option<T>,
}

impl<T> ApiResult<T> {
    pub fn transport_error() -> Self {
        Self {
            status: false,
            http_status: 0,
            message: "Tidak dapat terhubung ke server.".to_owned(),
            unauthorized: false,
            updated_at: None,
            data: None,
        }
    }

    pub fn unauthorized(http_status: u16, message: impl Into<String>) -> Self {
        Self {
            status: false,
            http_status,
            message: message.into(),
            unauthorized: true,
            updated_at: None,
            data: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct GroupDataResponse {
    pub group_id: String,
    pub state: LedgerState,
    pub updated_at: Option<String>,
    pub read_marker: String,
}

#[derive(Debug, Clone)]
pub struct UpdateCheckResult {
    pub has_update: bool,
    pub updated_at: Option<String>,
    pub http_status: u16,
}

#[derive(Debug, Clone, Default)]
struct SessionState {
    admin_session: String,
    admin_role: String,
    admin_email: String,
    admin_view_mode: String,
    group_sessions: HashMap<String, String>,
}

impl SessionState {
    fn normalized_view_mode(&self) -> &'static str {
        if !self.admin_session.is_empty() && self.admin_view_mode == "anggota" {
            "anggota"
        } else if !self.admin_session.is_empty() {
            "admin"
        } else {
            "anggota"
        }
    }

    fn is_super_admin(&self) -> bool {
        !self.admin_session.is_empty() && self.admin_role == "superadmin"
    }

    fn snapshot(&self) -> SessionSnapshot {
        let mut unlocked_group_ids: Vec<String> = self.group_sessions.keys().cloned().collect();
        unlocked_group_ids.sort();
        SessionSnapshot {
            is_admin: !self.admin_session.is_empty(),
            is_super_admin: self.is_super_admin(),
            admin_role: self.admin_role.clone(),
            admin_email: self.admin_email.clone(),
            admin_view_mode: self.normalized_view_mode().to_owned(),
            unlocked_group_ids,
        }
    }
}

pub struct FinkasClient {
    api: ApiProxy,
    vault: Mutex<Box<dyn SecretVault>>,
    pub(crate) queue: Mutex<OfflineQueue>,
    cache_dir: PathBuf,
    state: Mutex<SessionState>,
}

fn parse_group_sessions(raw: &str) -> HashMap<String, String> {
    let Ok(Value::Object(map)) = serde_json::from_str::<Value>(raw) else {
        return HashMap::new();
    };
    map.into_iter()
        .filter_map(|(gid, tok)| {
            let token = tok.as_str()?.to_owned();
            if is_valid_group_id(&gid) && !token.is_empty() {
                Some((gid, token))
            } else {
                None
            }
        })
        .collect()
}

fn persist_field(vault: &mut dyn SecretVault, key: &str, value: &str) {
    let _ = if value.is_empty() {
        vault.delete(key)
    } else {
        vault.set(key, value)
    };
}

fn json_http_status(value: &Value) -> u16 {
    value["httpStatus"].as_u64().unwrap_or(0) as u16
}

fn json_bool_status(value: &Value) -> bool {
    value["status"].as_bool().unwrap_or(false)
}

fn json_message(value: &Value, fallback: &str) -> String {
    value["message"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(fallback)
        .to_owned()
}

fn json_updated_at(value: &Value) -> Option<String> {
    value["updatedAt"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

impl FinkasClient {
    /// Construct a new `FinkasClient` and hydrate persisted session tokens from the vault.
    pub fn new(
        api: ApiProxy,
        vault: Box<dyn SecretVault>,
        queue: OfflineQueue,
        cache_dir: PathBuf,
    ) -> Self {
        let state = Self::hydrate_state(vault.as_ref());
        Self {
            api,
            vault: Mutex::new(vault),
            queue: Mutex::new(queue),
            cache_dir,
            state: Mutex::new(state),
        }
    }

    fn hydrate_state(vault: &dyn SecretVault) -> SessionState {
        let read = |k: &str| vault.get(k).ok().flatten().unwrap_or_default();
        let mode = read("admin_view_mode");
        SessionState {
            admin_session: read("admin_session"),
            admin_role: read("admin_role"),
            admin_email: read("admin_email"),
            admin_view_mode: if mode == "anggota" {
                "anggota".to_owned()
            } else {
                "admin".to_owned()
            },
            group_sessions: parse_group_sessions(&read("group_sessions")),
        }
    }

    pub fn api_origin(&self) -> String {
        self.api.origin()
    }

    pub fn public_origin(&self) -> String {
        self.api.public_origin()
    }

    pub fn session_snapshot(&self) -> SessionSnapshot {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).snapshot()
    }

    pub fn is_admin_session(&self) -> bool {
        !self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .admin_session
            .is_empty()
    }

    pub fn is_super_admin(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_super_admin()
    }

    pub fn admin_role(&self) -> String {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .admin_role
            .clone()
    }

    pub fn admin_email(&self) -> String {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .admin_email
            .clone()
    }

    pub fn admin_session_token(&self) -> String {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .admin_session
            .clone()
    }

    pub fn set_admin_view_mode(&self, mode: &str) {
        let normalized = if mode == "anggota" {
            "anggota"
        } else {
            "admin"
        };
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.admin_view_mode = normalized.to_owned();
        }
        let mut vault = self.vault.lock().unwrap_or_else(|e| e.into_inner());
        persist_field(
            vault.as_mut(),
            "admin_view_mode",
            if normalized == "anggota" {
                "anggota"
            } else {
                ""
            },
        );
    }

    /// Resolve the least-privilege session token for a request against `group_id`.
    /// - Superadmin always uses `admin_session`.
    /// - Writes always require `admin_session`.
    /// - Reads prefer `group_sessions[group_id]`, falling back to `admin_session`.
    pub fn resolve_session_token(&self, group_id: &str, needs_write: bool) -> Option<String> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.is_super_admin() {
            return Some(st.admin_session.clone());
        }
        if needs_write {
            return (!st.admin_session.is_empty()).then(|| st.admin_session.clone());
        }
        if is_valid_group_id(group_id) {
            if let Some(tok) = st.group_sessions.get(group_id) {
                if !tok.is_empty() {
                    return Some(tok.clone());
                }
            }
        }
        (!st.admin_session.is_empty()).then(|| st.admin_session.clone())
    }

    fn apply_admin_login(
        &self,
        session_token: &str,
        role: &str,
        email: &str,
        group_id: Option<&str>,
    ) {
        let serialized_groups = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.admin_session = session_token.to_owned();
            st.admin_role = role.to_owned();
            st.admin_email = email.to_owned();
            st.admin_view_mode = "admin".to_owned();
            // Least-privilege boundary: never store superadmin tokens in group_sessions.
            if let Some(gid) = group_id {
                if role != "superadmin" && is_valid_group_id(gid) && !session_token.is_empty() {
                    st.group_sessions
                        .insert(gid.to_owned(), session_token.to_owned());
                }
            }
            if st.group_sessions.is_empty() {
                String::new()
            } else {
                serde_json::to_string(&st.group_sessions).unwrap_or_default()
            }
        };
        let mut vault = self.vault.lock().unwrap_or_else(|e| e.into_inner());
        persist_field(vault.as_mut(), "admin_session", session_token);
        persist_field(vault.as_mut(), "admin_role", role);
        persist_field(vault.as_mut(), "admin_email", email);
        persist_field(vault.as_mut(), "admin_view_mode", "");
        persist_field(vault.as_mut(), "group_sessions", &serialized_groups);
    }

    pub fn set_group_session(&self, group_id: &str, token: &str) {
        if !is_valid_group_id(group_id) || token.is_empty() {
            return;
        }
        let serialized = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.group_sessions
                .insert(group_id.to_owned(), token.to_owned());
            serde_json::to_string(&st.group_sessions).unwrap_or_default()
        };
        let mut vault = self.vault.lock().unwrap_or_else(|e| e.into_inner());
        persist_field(vault.as_mut(), "group_sessions", &serialized);
    }

    pub fn clear_group_session(&self, group_id: &str) {
        if !is_valid_group_id(group_id) {
            return;
        }
        let serialized = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.group_sessions.remove(group_id);
            if st.group_sessions.is_empty() {
                String::new()
            } else {
                serde_json::to_string(&st.group_sessions).unwrap_or_default()
            }
        };
        let mut vault = self.vault.lock().unwrap_or_else(|e| e.into_inner());
        persist_field(vault.as_mut(), "group_sessions", &serialized);
    }

    pub fn clear_admin_session(&self, preserve_group_sessions: bool) {
        let serialized_groups = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.admin_session.clear();
            st.admin_role.clear();
            st.admin_email.clear();
            st.admin_view_mode = "admin".to_owned();
            if !preserve_group_sessions {
                st.group_sessions.clear();
                String::new()
            } else if st.group_sessions.is_empty() {
                String::new()
            } else {
                serde_json::to_string(&st.group_sessions).unwrap_or_default()
            }
        };
        let mut vault = self.vault.lock().unwrap_or_else(|e| e.into_inner());
        persist_field(vault.as_mut(), "admin_session", "");
        persist_field(vault.as_mut(), "admin_role", "");
        persist_field(vault.as_mut(), "admin_email", "");
        persist_field(vault.as_mut(), "admin_view_mode", "");
        if !preserve_group_sessions {
            persist_field(vault.as_mut(), "group_sessions", &serialized_groups);
        }
    }

    fn handle_auth_rejection(&self, group_id: &str, sent_token: &str, http_status: u16) {
        if http_status != 401 && http_status != 403 {
            return;
        }
        // Only clear the token if it is still the active token post-await
        // so late responses from before logout/relogin never clobber a fresh session.
        let (drop_group, drop_admin, preserve_groups) = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let drop_group = is_valid_group_id(group_id)
                && st.group_sessions.get(group_id).map(String::as_str) == Some(sent_token);
            let is_current_admin = !sent_token.is_empty() && sent_token == st.admin_session;
            let is_super = st.is_super_admin();
            let drop_admin = is_current_admin && (http_status == 401 || (http_status == 403 && is_super));
            (drop_group, drop_admin, !is_super)
        };
        if drop_group {
            self.clear_group_session(group_id);
        }
        if drop_admin {
            self.clear_admin_session(preserve_groups);
        }
    }

    /// Perform an authenticated POST to `/api/data` returning the raw response envelope.
    pub async fn data_request_raw(
        &self,
        action: &str,
        group_id: &str,
        mut payload: Value,
        needs_write: bool,
        requires_auth: bool,
    ) -> ApiResponse {
        let gid = group_id.trim();
        if requires_auth && gid.is_empty() {
            return ApiResponse::Http(json!({
                "status": false,
                "httpStatus": 400,
                "unauthorized": true,
                "message": "ID grup wajib diisi."
            }));
        }
        let session_token = if requires_auth {
            match self.resolve_session_token(gid, needs_write) {
                Some(tok) => tok,
                None => {
                    return ApiResponse::Http(json!({
                        "status": false,
                        "httpStatus": 401,
                        "unauthorized": true,
                        "message": "Sesi tidak ditemukan. Silakan masuk kembali."
                    }));
                }
            }
        } else {
            String::new()
        };

        if !payload.is_object() {
            payload = json!({});
        }
        if let Some(obj) = payload.as_object_mut() {
            obj.insert("action".into(), json!(action));
            if !gid.is_empty() {
                obj.insert("groupId".into(), json!(gid));
            }
            if requires_auth {
                obj.insert("sessionToken".into(), json!(session_token));
            }
        }

        let res = match self.api.post(API_DATA, &payload).await {
            Ok(r) => r,
            Err(msg) => {
                return ApiResponse::Http(json!({
                    "status": false,
                    "httpStatus": 400,
                    "message": msg
                }));
            }
        };

        if let ApiResponse::Http(mut body) = res {
            let http_status = json_http_status(&body);
            if requires_auth && (http_status == 401 || http_status == 403) {
                self.handle_auth_rejection(gid, &session_token, http_status);
                body["unauthorized"] = json!(true);
            }
            return ApiResponse::Http(body);
        }
        res
    }

    async fn admin_post(&self, endpoint: &str, mut body: Value) -> ApiResponse {
        let token = self.admin_session_token();
        if let Some(obj) = body.as_object_mut() {
            obj.insert("sessionToken".into(), json!(token));
        }
        match self.api.post(endpoint, &body).await {
            Ok(ApiResponse::Http(mut resp)) => {
                let status = json_http_status(&resp);
                if status == 401 || status == 403 {
                    self.handle_auth_rejection("", &token, status);
                    resp["unauthorized"] = json!(true);
                }
                ApiResponse::Http(resp)
            }
            Ok(ApiResponse::TransportError) => ApiResponse::TransportError,
            Err(msg) => ApiResponse::Http(json!({
                "status": false,
                "httpStatus": 400,
                "message": msg
            })),
        }
    }

    /* ── Public & Authentication API ──────────────────────────────── */

    /// Fetch the public group directory (`/api/data`, `action: "groups"`).
    pub async fn fetch_groups(&self) -> ApiResult<Vec<Group>> {
        match self
            .data_request_raw("groups", "", json!({}), false, false)
            .await
        {
            ApiResponse::TransportError => ApiResult::transport_error(),
            ApiResponse::Http(body) => {
                let ok = json_bool_status(&body);
                let groups: Vec<Group> = if ok {
                    serde_json::from_value(body["data"]["groups"].clone()).unwrap_or_default()
                } else {
                    Vec::new()
                };
                ApiResult {
                    status: ok,
                    http_status: json_http_status(&body),
                    message: json_message(&body, if ok { "OK" } else { "Gagal memuat grup." }),
                    unauthorized: false,
                    updated_at: None,
                    data: ok.then_some(groups),
                }
            }
        }
    }

    /// Verify a 4-digit group PIN (`/api/verify-group-pin`) and store the read session token.
    pub async fn verify_group_pin(&self, group_id: &str, pin: &str) -> ApiResult<String> {
        let gid = group_id.trim();
        let clean: String = pin.chars().filter(|c| c.is_ascii_digit()).take(4).collect();
        if clean.len() != 4 {
            return ApiResult {
                status: false,
                http_status: 400,
                message: "Ketik 4 angka PIN grup.".to_owned(),
                unauthorized: false,
                updated_at: None,
                data: None,
            };
        }
        let payload = json!({ "groupId": gid, "pin": clean });
        match self.api.post(API_VERIFY_PIN, &payload).await {
            Ok(ApiResponse::Http(body)) => {
                let ok = json_bool_status(&body);
                let tok = body["data"]["sessionToken"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
                if ok && !tok.is_empty() {
                    self.set_group_session(gid, &tok);
                }
                ApiResult {
                    status: ok,
                    http_status: json_http_status(&body),
                    message: json_message(&body, if ok { "PIN benar." } else { "PIN salah." }),
                    unauthorized: false,
                    updated_at: None,
                    data: (ok && !tok.is_empty()).then_some(tok),
                }
            }
            Ok(ApiResponse::TransportError) => ApiResult::transport_error(),
            Err(msg) => ApiResult {
                status: false,
                http_status: 400,
                message: msg.to_owned(),
                unauthorized: false,
                updated_at: None,
                data: None,
            },
        }
    }

    /// Authenticate as a Group Admin or Master Super Admin (`/api/login`).
    pub async fn login_admin(
        &self,
        email: &str,
        password: &str,
        group_id: &str,
    ) -> ApiResult<SessionSnapshot> {
        if password.trim().is_empty() {
            return ApiResult {
                status: false,
                http_status: 400,
                message: "Password tidak boleh kosong.".to_owned(),
                unauthorized: false,
                updated_at: None,
                data: None,
            };
        }
        let payload = json!({
            "email": email.trim().to_lowercase(),
            "password": password,
            "groupId": group_id.trim(),
        });
        match self.api.post(API_LOGIN, &payload).await {
            Ok(ApiResponse::Http(body)) => {
                let ok = json_bool_status(&body);
                let tok = body["data"]["sessionToken"].as_str().unwrap_or_default();
                if ok && !tok.is_empty() {
                    let role = body["data"]["role"].as_str().unwrap_or_default();
                    let resp_email = body["data"]["email"].as_str().unwrap_or_default();
                    let resp_gid = body["data"]["groupId"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .or_else(|| {
                            let g = group_id.trim();
                            (!g.is_empty()).then_some(g)
                        });
                    self.apply_admin_login(tok, role, resp_email, resp_gid);
                }
                ApiResult {
                    status: ok,
                    http_status: json_http_status(&body),
                    message: json_message(&body, if ok { "Login sukses." } else { "Login gagal." }),
                    unauthorized: false,
                    updated_at: None,
                    data: ok.then(|| self.session_snapshot()),
                }
            }
            Ok(ApiResponse::TransportError) => ApiResult {
                status: false,
                http_status: 0,
                message: "Tidak dapat terhubung ke server autentikasi.".to_owned(),
                unauthorized: false,
                updated_at: None,
                data: None,
            },
            Err(msg) => ApiResult {
                status: false,
                http_status: 400,
                message: msg.to_owned(),
                unauthorized: false,
                updated_at: None,
                data: None,
            },
        }
    }

    /// Authenticate as Super Admin using a Google ID or OAuth2 access token (`/api/login-google`).
    pub async fn login_google_super_admin(&self, token: &str) -> ApiResult<SessionSnapshot> {
        let trimmed = token.trim();
        if trimmed.is_empty() {
            return ApiResult {
                status: false,
                http_status: 400,
                message: "Token otentikasi Google diperlukan.".to_owned(),
                unauthorized: false,
                updated_at: None,
                data: None,
            };
        }
        let payload = json!({
            "action": "login",
            "idToken": trimmed,
            "accessToken": trimmed,
        });
        match self.api.post(API_LOGIN_GOOGLE, &payload).await {
            Ok(ApiResponse::Http(body)) => {
                let ok = json_bool_status(&body);
                let tok = body["data"]["sessionToken"].as_str().unwrap_or_default();
                if ok && !tok.is_empty() {
                    let role = body["data"]["role"].as_str().unwrap_or("superadmin");
                    let resp_email = body["data"]["email"].as_str().unwrap_or_default();
                    self.apply_admin_login(tok, role, resp_email, None);
                }
                ApiResult {
                    status: ok,
                    http_status: json_http_status(&body),
                    message: json_message(&body, if ok { "Login sukses." } else { "Login gagal." }),
                    unauthorized: false,
                    updated_at: None,
                    data: ok.then(|| self.session_snapshot()),
                }
            }
            Ok(ApiResponse::TransportError) => ApiResult {
                status: false,
                http_status: 0,
                message: "Tidak dapat terhubung ke server autentikasi.".to_owned(),
                unauthorized: false,
                updated_at: None,
                data: None,
            },
            Err(msg) => ApiResult {
                status: false,
                http_status: 400,
                message: msg.to_owned(),
                unauthorized: false,
                updated_at: None,
                data: None,
            },
        }
    }

    /// Revoke the active admin session server-side (`/api/logout`) and always clear local vault.
    pub async fn logout_admin(&self) -> ApiResult<()> {
        let token = self.admin_session_token();
        if !token.is_empty() {
            let _ = self
                .api
                .post(API_LOGOUT, &json!({ "sessionToken": token }))
                .await;
        }
        self.clear_admin_session(false);
        ApiResult {
            status: true,
            http_status: 200,
            message: "Logout sukses.".to_owned(),
            unauthorized: false,
            updated_at: None,
            data: Some(()),
        }
    }

    /* ── Group Ledger Data & Atomic Per-Group Cache ───────────────── */

    fn cache_path(&self, group_id: &str) -> Result<PathBuf, &'static str> {
        if !is_valid_group_id(group_id) {
            return Err("ID grup tidak valid.");
        }
        Ok(self.cache_dir.join(format!("{group_id}.json")))
    }

    pub fn save_cached_group_data(&self, group_id: &str, state: &LedgerState) -> Result<(), String> {
        let path = self.cache_path(group_id).map_err(str::to_owned)?;
        let bytes = serde_json::to_vec(state).map_err(|e| e.to_string())?;
        write_atomic_file(&self.cache_dir, &path, &bytes)
    }

    pub fn load_cached_group_data(&self, group_id: &str) -> Option<LedgerState> {
        let path = self.cache_path(group_id).ok()?;
        let bytes = fs::read(path).ok()?;
        serde_json::from_slice::<LedgerState>(&bytes).ok()
    }

    pub fn clear_cached_group_data(&self, group_id: &str) -> bool {
        let Ok(path) = self.cache_path(group_id) else {
            return false;
        };
        match fs::remove_file(path) {
            Ok(()) => true,
            Err(e) if e.kind() == ErrorKind::NotFound => true,
            Err(_) => false,
        }
    }

    /// Fetch a group's full ledger (`/api/data`, `action: "read"`) and persist atomically to cache.
    pub async fn fetch_group_data(&self, group_id: &str) -> ApiResult<GroupDataResponse> {
        let gid = group_id.trim();
        let read_started_at = now_iso_utc();
        match self
            .data_request_raw("read", gid, json!({}), false, true)
            .await
        {
            ApiResponse::TransportError => ApiResult::transport_error(),
            ApiResponse::Http(body) => {
                let ok = json_bool_status(&body);
                let http_status = json_http_status(&body);
                let unauthorized = body["unauthorized"].as_bool().unwrap_or(false);
                if !ok {
                    return ApiResult {
                        status: false,
                        http_status,
                        message: json_message(&body, "Gagal memuat data."),
                        unauthorized,
                        updated_at: None,
                        data: None,
                    };
                }
                let data = &body["data"];
                let settings = &data["settings"];
                let payment_account = settings
                    .get("paymentAccount")
                    .filter(|v| v.is_object())
                    .map(normalize_payment_account_value);
                let monthly_fee = settings
                    .get("monthlyFee")
                    .and_then(|v| {
                        v.as_i64()
                            .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
                    })
                    .map(normalize_monthly_fee)
                    .unwrap_or(DEFAULT_MONTHLY_FEE);
                let state = LedgerState {
                    anggota: serde_json::from_value(data["anggota"].clone()).unwrap_or_default(),
                    kategori: serde_json::from_value(data["kategori"].clone()).unwrap_or_default(),
                    transaksi: serde_json::from_value(data["transaksi"].clone())
                        .unwrap_or_default(),
                    skipped_months: serde_json::from_value(settings["skippedMonths"].clone())
                        .unwrap_or_default(),
                    kas_start: settings["kasStart"].as_str().unwrap_or_default().to_owned(),
                    monthly_fee,
                    payment_account,
                };
                let updated_at = data["updatedAt"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let read_marker = updated_at.clone().unwrap_or(read_started_at);
                let _ = self.save_cached_group_data(gid, &state);
                ApiResult {
                    status: true,
                    http_status,
                    message: "Data berhasil ditarik dari server.".to_owned(),
                    unauthorized: false,
                    updated_at: updated_at.clone(),
                    data: Some(GroupDataResponse {
                        group_id: gid.to_owned(),
                        state,
                        updated_at,
                        read_marker,
                    }),
                }
            }
        }
    }

    /// Lightweight freshness check (`/api/data`, `action: "checkUpdate"`).
    pub async fn check_group_update(&self, group_id: &str, since: &str) -> UpdateCheckResult {
        let gid = group_id.trim();
        if gid.is_empty() {
            return UpdateCheckResult {
                has_update: false,
                updated_at: None,
                http_status: 200,
            };
        }
        match self
            .data_request_raw("checkUpdate", gid, json!({ "since": since }), false, true)
            .await
        {
            ApiResponse::TransportError => UpdateCheckResult {
                has_update: false,
                updated_at: None,
                http_status: 0,
            },
            ApiResponse::Http(body) => {
                let ok = json_bool_status(&body);
                UpdateCheckResult {
                    has_update: ok && body["data"]["hasUpdate"].as_bool().unwrap_or(false),
                    updated_at: body["data"]["updatedAt"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned),
                    http_status: json_http_status(&body),
                }
            }
        }
    }

    /// Fetch the Super Admin audit log (`/api/data`, `action: "audit"`).
    pub async fn fetch_audit_log(&self, group_id: &str) -> ApiResult<Vec<AuditEntry>> {
        match self
            .data_request_raw("audit", group_id, json!({}), false, true)
            .await
        {
            ApiResponse::TransportError => ApiResult::transport_error(),
            ApiResponse::Http(body) => {
                let ok = json_bool_status(&body);
                let entries = if ok {
                    serde_json::from_value(body["data"]["log"].clone()).unwrap_or_default()
                } else {
                    Vec::new()
                };
                ApiResult {
                    status: ok,
                    http_status: json_http_status(&body),
                    message: json_message(&body, if ok { "OK" } else { "Gagal memuat log audit." }),
                    unauthorized: body["unauthorized"].as_bool().unwrap_or(false),
                    updated_at: None,
                    data: ok.then_some(entries),
                }
            }
        }
    }

    /* ── Super Admin Management (`/api/login-google`) ─────────────── */

    pub async fn list_super_admins(&self) -> ApiResult<Vec<SuperAdminEntry>> {
        match self
            .admin_post(API_LOGIN_GOOGLE, json!({ "action": "list" }))
            .await
        {
            ApiResponse::TransportError => ApiResult::transport_error(),
            ApiResponse::Http(body) => {
                let ok = json_bool_status(&body);
                let list = if ok {
                    serde_json::from_value(body["data"].clone()).unwrap_or_default()
                } else {
                    Vec::new()
                };
                ApiResult {
                    status: ok,
                    http_status: json_http_status(&body),
                    message: json_message(&body, if ok { "OK" } else { "Gagal memuat super admin." }),
                    unauthorized: body["unauthorized"].as_bool().unwrap_or(false),
                    updated_at: None,
                    data: ok.then_some(list),
                }
            }
        }
    }

    pub async fn add_super_admin(&self, email: &str) -> ApiResult<()> {
        match self
            .admin_post(
                API_LOGIN_GOOGLE,
                json!({
                    "action": "add",
                    "emailToAdd": email.trim().to_lowercase(),
                }),
            )
            .await
        {
            ApiResponse::TransportError => ApiResult::transport_error(),
            ApiResponse::Http(body) => {
                let ok = json_bool_status(&body);
                ApiResult {
                    status: ok,
                    http_status: json_http_status(&body),
                    message: json_message(&body, if ok { "Super admin ditambahkan." } else { "Gagal." }),
                    unauthorized: body["unauthorized"].as_bool().unwrap_or(false),
                    updated_at: None,
                    data: ok.then_some(()),
                }
            }
        }
    }

    pub async fn remove_super_admin(&self, email: &str) -> ApiResult<()> {
        match self
            .admin_post(
                API_LOGIN_GOOGLE,
                json!({
                    "action": "remove",
                    "emailToRemove": email.trim().to_lowercase(),
                }),
            )
            .await
        {
            ApiResponse::TransportError => ApiResult::transport_error(),
            ApiResponse::Http(body) => {
                let ok = json_bool_status(&body);
                ApiResult {
                    status: ok,
                    http_status: json_http_status(&body),
                    message: json_message(&body, if ok { "Super admin dihapus." } else { "Gagal." }),
                    unauthorized: body["unauthorized"].as_bool().unwrap_or(false),
                    updated_at: None,
                    data: ok.then_some(()),
                }
            }
        }
    }

    /* ── Group Administration (`/api/create-group`) ───────────────── */

    pub async fn group_admin_list(&self) -> ApiResult<Vec<Group>> {
        match self
            .admin_post(API_GROUP_ADMIN, json!({ "action": "list" }))
            .await
        {
            ApiResponse::TransportError => ApiResult::transport_error(),
            ApiResponse::Http(body) => {
                let ok = json_bool_status(&body);
                let groups = if ok {
                    serde_json::from_value(body["data"]["groups"].clone()).unwrap_or_default()
                } else {
                    Vec::new()
                };
                ApiResult {
                    status: ok,
                    http_status: json_http_status(&body),
                    message: json_message(&body, if ok { "OK" } else { "Gagal memuat daftar grup." }),
                    unauthorized: body["unauthorized"].as_bool().unwrap_or(false),
                    updated_at: None,
                    data: ok.then_some(groups),
                }
            }
        }
    }

    pub async fn group_admin_create(
        &self,
        nama: &str,
        pin: &str,
        admin_email: &str,
        admin_password: &str,
        skip_admin: bool,
    ) -> ApiResult<Value> {
        self.group_admin_action(json!({
            "action": "create",
            "nama": nama.trim(),
            "pin": pin.trim(),
            "adminEmail": admin_email.trim().to_lowercase(),
            "adminPassword": admin_password,
            "skipAdmin": skip_admin,
        }))
        .await
    }

    pub async fn group_admin_rename(&self, group_id: &str, nama: &str) -> ApiResult<Value> {
        self.group_admin_action(json!({
            "action": "rename",
            "groupId": group_id.trim(),
            "nama": nama.trim(),
        }))
        .await
    }

    pub async fn group_admin_set_pin(&self, group_id: &str, pin: &str) -> ApiResult<Value> {
        self.group_admin_action(json!({
            "action": "set-pin",
            "groupId": group_id.trim(),
            "pin": pin.trim(),
        }))
        .await
    }

    pub async fn group_admin_set_credentials(
        &self,
        group_id: &str,
        admin_email: &str,
        admin_password: &str,
    ) -> ApiResult<Value> {
        self.group_admin_action(json!({
            "action": "set-admin-credential",
            "groupId": group_id.trim(),
            "adminEmail": admin_email.trim().to_lowercase(),
            "adminPassword": admin_password,
        }))
        .await
    }

    pub async fn group_admin_remove(&self, group_id: &str) -> ApiResult<Value> {
        self.group_admin_action(json!({
            "action": "remove",
            "groupId": group_id.trim(),
        }))
        .await
    }

    async fn group_admin_action(&self, body: Value) -> ApiResult<Value> {
        match self.admin_post(API_GROUP_ADMIN, body).await {
            ApiResponse::TransportError => ApiResult::transport_error(),
            ApiResponse::Http(resp) => {
                let ok = json_bool_status(&resp);
                ApiResult {
                    status: ok,
                    http_status: json_http_status(&resp),
                    message: json_message(&resp, if ok { "Berhasil." } else { "Operasi grup gagal." }),
                    unauthorized: resp["unauthorized"].as_bool().unwrap_or(false),
                    updated_at: json_updated_at(&resp),
                    data: ok.then(|| resp["data"].clone()),
                }
            }
        }
    }

    /* ── Backup & Snapshot Restore (`/api/data`) ──────────────────── */

    pub async fn export_snapshot(&self, group_id: &str) -> ApiResult<Value> {
        match self
            .data_request_raw("exportSnapshot", group_id, json!({}), true, true)
            .await
        {
            ApiResponse::TransportError => ApiResult::transport_error(),
            ApiResponse::Http(body) => {
                let ok = json_bool_status(&body);
                ApiResult {
                    status: ok,
                    http_status: json_http_status(&body),
                    message: json_message(&body, if ok { "Backup siap." } else { "Gagal ekspor snapshot." }),
                    unauthorized: body["unauthorized"].as_bool().unwrap_or(false),
                    updated_at: json_updated_at(&body),
                    data: ok.then(|| body["data"]["snapshot"].clone()),
                }
            }
        }
    }

    pub async fn restore_snapshot(
        &self,
        group_id: &str,
        source_group_id: &str,
        confirm_cross_group: bool,
        data: Value,
    ) -> ApiResult<Value> {
        match self
            .data_request_raw(
                "restoreSnapshot",
                group_id,
                json!({
                    "sourceGroupId": source_group_id,
                    "confirmCrossGroup": confirm_cross_group,
                    "data": data,
                }),
                true,
                true,
            )
            .await
        {
            ApiResponse::TransportError => ApiResult::transport_error(),
            ApiResponse::Http(body) => {
                let ok = json_bool_status(&body);
                ApiResult {
                    status: ok,
                    http_status: json_http_status(&body),
                    message: json_message(&body, if ok { "Restore selesai." } else { "Gagal restore snapshot." }),
                    unauthorized: body["unauthorized"].as_bool().unwrap_or(false),
                    updated_at: json_updated_at(&body),
                    data: ok.then(|| body["data"].clone()),
                }
            }
        }
    }
}

/// Write raw bytes atomically to a file path inside an existing directory.
pub(crate) fn write_atomic_file(dir: &Path, path: &Path, bytes: &[u8]) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let mut tmp = NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
    tmp.write_all(bytes).map_err(|e| e.to_string())?;
    tmp.as_file().sync_all().map_err(|e| e.to_string())?;
    tmp.persist(path).map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::MemoryVault;
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::TcpListener,
        thread,
    };

    fn spawn_mock_server(responses: Vec<(String, String)>) -> (String, thread::JoinHandle<Vec<String>>) {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", server.local_addr().unwrap());
        let handle = thread::spawn(move || {
            let mut captured = Vec::new();
            for (status, body) in responses {
                let (mut socket, _) = server.accept().unwrap();
                let mut reader = BufReader::new(&socket);
                let mut headers = String::new();
                while !headers.ends_with("\r\n\r\n") {
                    reader.read_line(&mut headers).unwrap();
                }
                let content_len: usize = headers
                    .lines()
                    .find_map(|l| {
                        let lower = l.to_ascii_lowercase();
                        lower.strip_prefix("content-length:")?.trim().parse().ok()
                    })
                    .unwrap_or(0);
                let mut buf = vec![0u8; content_len];
                reader.read_exact(&mut buf).unwrap();
                captured.push(String::from_utf8(buf).unwrap());
                write!(
                    socket,
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
            captured
        });
        (origin, handle)
    }

    #[tokio::test]
    async fn session_token_precedence_and_least_privilege_superadmin() {
        let dir = tempfile::tempdir().unwrap();
        let api = ApiProxy::for_test("http://127.0.0.1:0").unwrap();
        let queue = OfflineQueue::open(":memory:").unwrap();
        let client = FinkasClient::new(api, Box::new(MemoryVault::default()), queue, dir.path().to_owned());

        client.set_group_session("grp-a", "pin-tok-a");
        assert_eq!(client.resolve_session_token("grp-a", false).as_deref(), Some("pin-tok-a"));
        assert_eq!(client.resolve_session_token("grp-a", true), None);

        client.apply_admin_login("admin-tok", "group_admin", "a@b.c", Some("grp-a"));
        // Writes use admin token, reads still prefer group session when present
        assert_eq!(client.resolve_session_token("grp-a", true).as_deref(), Some("admin-tok"));
        client.set_group_session("grp-b", "pin-tok-b");
        assert_eq!(client.resolve_session_token("grp-b", false).as_deref(), Some("pin-tok-b"));

        // Superadmin token always used and never stored in group_sessions
        client.apply_admin_login("super-tok", "superadmin", "owner@b.c", Some("grp-c"));
        assert_eq!(client.resolve_session_token("grp-b", false).as_deref(), Some("super-tok"));
        assert_eq!(client.resolve_session_token("grp-c", true).as_deref(), Some("super-tok"));
        assert!(!client.session_snapshot().unlocked_group_ids.contains(&"grp-c".to_owned()));
    }

    #[tokio::test]
    async fn login_fetch_cache_and_401_auto_clears_session() {
        let (origin, handle) = spawn_mock_server(vec![
            (
                "200 OK".into(),
                r#"{"status":true,"data":{"sessionToken":"adm-1","role":"group_admin","email":"adm@ex.com","groupId":"grp-1"}}"#.into(),
            ),
            (
                "200 OK".into(),
                r#"{"status":true,"data":{"anggota":[{"ID_Anggota":"A1","Nama_Anggota":"Budi","Status_Aktif":"Aktif"}],"kategori":[],"transaksi":[],"settings":{"skippedMonths":["02-2026"],"kasStart":"01-2026"},"updatedAt":"2026-03-01T00:00:00Z"}}"#.into(),
            ),
            (
                "401 Unauthorized".into(),
                r#"{"status":false,"message":"Sesi dicabut."}"#.into(),
            ),
        ]);
        let dir = tempfile::tempdir().unwrap();
        let api = ApiProxy::for_test(&origin).unwrap();
        let queue = OfflineQueue::open(":memory:").unwrap();
        let client = FinkasClient::new(api, Box::new(MemoryVault::default()), queue, dir.path().to_owned());

        let login = client.login_admin("adm@ex.com", "secret", "grp-1").await;
        assert!(login.status);
        assert!(client.is_admin_session());

        let fetched = client.fetch_group_data("grp-1").await;
        assert!(fetched.status);
        let data = fetched.data.unwrap();
        assert_eq!(data.state.anggota.len(), 1);
        assert_eq!(data.state.kas_start, "01-2026");
        assert!(client.load_cached_group_data("grp-1").is_some());
        assert!(client.clear_cached_group_data("grp-1"));
        assert!(client.load_cached_group_data("grp-1").is_none());

        // Revoked session triggers automatic clearing
        let revoked = client.fetch_group_data("grp-1").await;
        assert!(!revoked.status);
        assert!(revoked.unauthorized);
        assert!(!client.is_admin_session());
        assert!(client.session_snapshot().unlocked_group_ids.is_empty());

        handle.join().unwrap();
    }
}
