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
    fn invalid(message: &str) -> Self {
        Self {
            http_status: 400,
            message: message.to_owned(),
            ..Self::transport_error()
        }
    }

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

/// Uncommitted credentials. Hand these to commit_login only after UI request checks.
#[derive(Clone)]
pub struct PreparedLogin {
    token: String,
    role: String,
    email: String,
    group_id: String,
}

impl std::fmt::Debug for PreparedLogin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PreparedLogin(REDACTED)")
    }
}

pub(crate) struct Credential {
    pub generation: u64,
    token: String,
}

#[derive(Default)]
struct SessionState {
    generation: u64,
    admin_group_id: String,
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

    fn admin_for(&self, gid: &str) -> bool {
        self.is_super_admin()
            || (!self.admin_session.is_empty() && !gid.is_empty() && self.admin_group_id == gid)
    }

    fn credential(&self, gid: &str, write: bool) -> Option<Credential> {
        let admin = self.admin_for(gid).then_some(&self.admin_session);
        let pin = self.group_sessions.get(gid);
        let token = match (write, self.normalized_view_mode()) {
            (true, "admin") => admin?,
            (true, _) => return None,
            (false, "admin") => admin.or(pin)?,
            (false, _) => pin.or(admin)?,
        };
        Some(Credential {
            generation: self.generation,
            token: token.clone(),
        })
    }

    fn snapshot(&self) -> SessionSnapshot {
        let mut unlocked_group_ids: Vec<String> = self.group_sessions.keys().cloned().collect();
        if !self.admin_group_id.is_empty()
            && !self.group_sessions.contains_key(&self.admin_group_id)
        {
            unlocked_group_ids.push(self.admin_group_id.clone());
        }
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

fn ledger_amount(value: &Value) -> Option<i64> {
    match value {
        Value::String(s) => s.trim().parse().ok(),
        Value::Number(n) => n.as_i64().or_else(|| {
            n.as_f64()
                .filter(|v| v.is_finite() && v.fract() == 0.0)
                .map(|v| v as i64)
        }),
        _ => None,
    }
}

fn parse_ledger(data: &Value, gid: &str, settings: &Value) -> Option<LedgerState> {
    let matches_group = |value: &Value| match value.get("groupId") {
        None | Some(Value::Null) => true,
        Some(id) => id.as_str().is_some_and(|id| id.is_empty() || id == gid),
    };
    if !data.is_object()
        || !(settings.is_null() || settings.is_object())
        || !matches_group(data)
        || !matches_group(settings)
    {
        return None;
    }
    for (key, id) in [
        ("anggota", "ID_Anggota"),
        ("kategori", "ID_Kategori"),
        ("transaksi", "ID_Transaksi"),
    ] {
        for row in data[key].as_array()? {
            if row[id].as_str()?.trim().is_empty() || !matches_group(row) {
                return None;
            }
            if key == "transaksi" {
                let nominal = ledger_amount(&row["Nominal"])?;
                if !(1..=1_000_000_000_000).contains(&nominal)
                    || !matches!(row["Tipe_Arus"].as_str()?, "Masuk" | "Keluar")
                {
                    return None;
                }
            }
        }
    }
    let skipped_months = match settings.get("skippedMonths") {
        None => Vec::new(),
        Some(raw) => {
            let mut months = Vec::new();
            for value in raw.as_array()? {
                let month = value.as_str()?.trim();
                crate::dues::parse_kas_start(month)?;
                months.push(month.to_owned());
            }
            months
        }
    };
    let monthly_fee = match &settings["monthlyFee"] {
        Value::Null => DEFAULT_MONTHLY_FEE,
        fee => normalize_monthly_fee(ledger_amount(fee)?),
    };
    Some(LedgerState {
        anggota: Deserialize::deserialize(&data["anggota"]).ok()?,
        kategori: Deserialize::deserialize(&data["kategori"]).ok()?,
        transaksi: Deserialize::deserialize(&data["transaksi"]).ok()?,
        skipped_months,
        kas_start: settings["kasStart"].as_str().unwrap_or_default().to_owned(),
        monthly_fee,
        payment_account: settings
            .get("paymentAccount")
            .filter(|v| v.is_object())
            .map(normalize_payment_account_value),
    })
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
        let mut group_sessions = parse_group_sessions(&read("group_sessions"));
        let raw = read("admin_session");
        let admin_role = read("admin_role");
        // Older vaults duplicated the group admin token in the PIN map.
        let (admin_group_id, mut admin_session) = serde_json::from_str::<(String, String)>(&raw)
            .unwrap_or_else(|_| {
                let mut matches = group_sessions.iter().filter(|(_, token)| **token == raw);
                let gid = matches
                    .next()
                    .map(|(gid, _)| gid.clone())
                    .unwrap_or_default();
                (
                    if matches.next().is_none() {
                        gid
                    } else {
                        String::new()
                    },
                    raw,
                )
            });
        group_sessions.retain(|_, token| *token != admin_session);
        if !matches!(admin_role.as_str(), "superadmin" | "group_admin")
            || (admin_role == "group_admin" && !is_valid_group_id(&admin_group_id))
            || (admin_role == "superadmin" && !admin_group_id.is_empty())
        {
            admin_session.clear();
        }
        SessionState {
            generation: 0,
            admin_group_id: if admin_session.is_empty() {
                String::new()
            } else {
                admin_group_id
            },
            admin_session,
            admin_role,
            admin_email: read("admin_email"),
            admin_view_mode: if mode == "anggota" {
                "anggota".to_owned()
            } else {
                "admin".to_owned()
            },
            group_sessions,
        }
    }

    pub fn api_origin(&self) -> String {
        self.api.origin()
    }

    pub fn public_origin(&self) -> String {
        self.api.public_origin()
    }

    pub fn session_snapshot(&self) -> SessionSnapshot {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .snapshot()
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

    pub fn credential_generation(&self) -> u64 {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .generation
    }

    pub fn is_effective_admin_for(&self, group_id: &str) -> bool {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        is_valid_group_id(group_id)
            && st.admin_for(group_id)
            && st.normalized_view_mode() == "admin"
    }

    pub(crate) fn with_admin<T>(
        &self,
        gid: &str,
        f: impl FnOnce(Credential, &str, &str) -> T,
    ) -> Option<T> {
        if !is_valid_group_id(gid) {
            return None;
        }
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        Some(f(
            st.credential(gid, true)?,
            &st.admin_role,
            &st.admin_email,
        ))
    }

    pub fn set_admin_view_mode(&self, mode: &str) {
        let normalized = if mode == "anggota" {
            "anggota"
        } else {
            "admin"
        };
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.admin_view_mode != normalized {
            st.generation += 1;
            st.admin_view_mode = normalized.to_owned();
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
    }

    pub fn resolve_session_token(&self, group_id: &str, needs_write: bool) -> Option<String> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .credential(group_id, needs_write)
            .map(|c| c.token)
    }

    // Serialize persistence under the state lock so a late vault write cannot undo logout.
    fn persist_session(&self, st: &mut SessionState, admin_changed: bool) {
        st.generation += 1;
        let mut vault = self.vault.lock().unwrap_or_else(|e| e.into_inner());
        let vault = vault.as_mut();
        let groups = if st.group_sessions.is_empty() {
            String::new()
        } else {
            serde_json::to_string(&st.group_sessions).unwrap_or_default()
        };
        persist_field(vault, "group_sessions", &groups);
        if admin_changed || !st.admin_group_id.is_empty() {
            // Bind token and group atomically in one existing vault slot.
            let stored = if st.admin_group_id.is_empty() {
                st.admin_session.clone()
            } else {
                json!([st.admin_group_id, st.admin_session]).to_string()
            };
            persist_field(vault, "admin_session", &stored);
        }
        if admin_changed {
            persist_field(vault, "admin_role", &st.admin_role);
            persist_field(vault, "admin_email", &st.admin_email);
            persist_field(vault, "admin_view_mode", "");
        }
    }

    pub fn commit_login(
        &self,
        expected_generation: u64,
        login: PreparedLogin,
    ) -> Option<SessionSnapshot> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.generation != expected_generation {
            return None;
        }
        let admin = !login.role.is_empty();
        if admin {
            st.admin_session = login.token;
            st.admin_role = login.role;
            st.admin_email = login.email;
            st.admin_group_id = login.group_id;
            st.admin_view_mode = "admin".to_owned();
        } else {
            st.group_sessions.insert(login.group_id, login.token);
        }
        self.persist_session(&mut st, admin);
        Some(st.snapshot())
    }

    pub fn set_group_session(&self, group_id: &str, token: &str) {
        if is_valid_group_id(group_id) && !token.trim().is_empty() {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.group_sessions
                .insert(group_id.to_owned(), token.to_owned());
            self.persist_session(&mut st, false);
        }
    }

    pub fn clear_group_session(&self, group_id: &str) {
        self.clear_group_session_if_generation(group_id, self.credential_generation());
    }

    pub fn clear_group_session_if_generation(
        &self,
        group_id: &str,
        expected_generation: u64,
    ) -> bool {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.generation != expected_generation || st.group_sessions.remove(group_id).is_none() {
            return false;
        }
        self.persist_session(&mut st, false);
        true
    }

    fn take_admin(&self, st: &mut SessionState, preserve_groups: bool) -> String {
        let token = std::mem::take(&mut st.admin_session);
        st.admin_role.clear();
        st.admin_email.clear();
        st.admin_group_id.clear();
        st.admin_view_mode = "admin".to_owned();
        if !preserve_groups {
            st.group_sessions.clear();
        }
        self.persist_session(st, true);
        token
    }

    pub fn clear_admin_session(&self, preserve_group_sessions: bool) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        self.take_admin(&mut st, preserve_group_sessions);
    }

    pub fn clear_admin_session_if_generation(
        &self,
        expected_generation: u64,
        preserve_group_sessions: bool,
    ) -> bool {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.generation != expected_generation {
            return false;
        }
        self.take_admin(&mut st, preserve_group_sessions);
        true
    }

    pub fn logout_local(&self) -> String {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        self.take_admin(&mut st, false)
    }

    pub(crate) fn handle_auth_rejection(&self, gid: &str, sent: &Credential) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if sent.generation != st.generation || sent.token.is_empty() {
            return;
        }
        if st.admin_session == sent.token {
            let preserve = !st.is_super_admin();
            self.take_admin(&mut st, preserve);
        } else if st.group_sessions.get(gid) == Some(&sent.token) {
            st.group_sessions.remove(gid);
            self.persist_session(&mut st, false);
        }
    }

    /// Perform an authenticated POST to `/api/data` returning the raw response envelope.
    pub async fn data_request_raw(
        &self,
        action: &str,
        group_id: &str,
        payload: Value,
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
        let credential = if requires_auth {
            match self
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .credential(gid, needs_write)
            {
                Some(c) => Some(c),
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
            None
        };
        self.post_data(action, gid, payload, credential.as_ref())
            .await
    }

    pub(crate) async fn post_data(
        &self,
        action: &str,
        gid: &str,
        payload: Value,
        credential: Option<&Credential>,
    ) -> ApiResponse {
        let mut res = self.send_data(action, gid, payload, credential).await;
        if let ApiResponse::Http(body) = &mut res {
            if let Some(sent) = credential.filter(|_| matches!(json_http_status(body), 401 | 403)) {
                self.handle_auth_rejection(gid, sent);
                body["unauthorized"] = json!(true);
            }
        }
        res
    }

    pub(crate) async fn send_data(
        &self,
        action: &str,
        gid: &str,
        mut payload: Value,
        credential: Option<&Credential>,
    ) -> ApiResponse {
        if !payload.is_object() {
            payload = json!({});
        }
        if let Some(obj) = payload.as_object_mut() {
            obj.insert("action".into(), json!(action));
            if !gid.is_empty() {
                obj.insert("groupId".into(), json!(gid));
            }
            if let Some(sent) = credential {
                obj.insert("sessionToken".into(), json!(sent.token));
            }
        }

        match self.api.post(API_DATA, &payload).await {
            Ok(r) => r,
            Err(msg) => ApiResponse::Http(json!({
                "status": false,
                "httpStatus": 400,
                "message": msg
            })),
        }
    }

    async fn admin_post(&self, endpoint: &str, mut body: Value) -> ApiResponse {
        let sent = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            Credential {
                generation: st.generation,
                token: st.admin_session.clone(),
            }
        };
        if let Some(obj) = body.as_object_mut() {
            obj.insert("sessionToken".into(), json!(sent.token));
        }
        match self.api.post(endpoint, &body).await {
            Ok(ApiResponse::Http(mut resp)) => {
                let status = json_http_status(&resp);
                if status == 401 || status == 403 {
                    self.handle_auth_rejection("", &sent);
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

    pub async fn prepare_group_pin(&self, group_id: &str, pin: &str) -> ApiResult<PreparedLogin> {
        let gid = group_id.trim();
        let clean: String = pin.chars().filter(|c| c.is_ascii_digit()).take(4).collect();
        if clean.len() != 4 || !is_valid_group_id(gid) {
            return ApiResult::invalid("Ketik 4 angka PIN grup.");
        }
        self.prepare_login(API_VERIFY_PIN, gid, json!({"groupId":gid,"pin":clean}))
            .await
    }

    pub async fn prepare_admin_login(
        &self,
        email: &str,
        password: &str,
        group_id: &str,
    ) -> ApiResult<PreparedLogin> {
        if password.trim().is_empty() {
            return ApiResult::invalid("Password tidak boleh kosong.");
        }
        let gid = group_id.trim();
        self.prepare_login(
            API_LOGIN,
            gid,
            json!({
                "email": email.trim().to_lowercase(), "password": password, "groupId": gid,
            }),
        )
        .await
    }

    pub async fn prepare_google_login(&self, token: &str) -> ApiResult<PreparedLogin> {
        let token = token.trim();
        if token.is_empty() {
            return ApiResult::invalid("Token otentikasi Google diperlukan.");
        }
        self.prepare_login(
            API_LOGIN_GOOGLE,
            "",
            json!({
                "action": "login", "idToken": token, "accessToken": token,
            }),
        )
        .await
    }

    async fn prepare_login(
        &self,
        endpoint: &str,
        gid: &str,
        payload: Value,
    ) -> ApiResult<PreparedLogin> {
        let body = match self.api.post(endpoint, &payload).await {
            Ok(ApiResponse::Http(body)) => body,
            Ok(ApiResponse::TransportError) => return ApiResult::transport_error(),
            Err(msg) => return ApiResult::invalid(msg),
        };
        let http_status = json_http_status(&body);
        let data = &body["data"];
        let token = data["sessionToken"].as_str().unwrap_or_default();
        let role = if endpoint == API_VERIFY_PIN {
            ""
        } else {
            data["role"].as_str().unwrap_or_default()
        };
        let binding_matches = match data.get("groupId") {
            None | Some(Value::Null) => true,
            Some(value) => value.as_str().is_some_and(|id| id.is_empty() || id == gid),
        };
        let valid = match (endpoint, role) {
            (API_LOGIN | API_LOGIN_GOOGLE, "superadmin") => true,
            (API_LOGIN, "group_admin") | (API_VERIFY_PIN, "") => {
                is_valid_group_id(gid) && binding_matches
            }
            _ => false,
        };
        let ok = (200..300).contains(&http_status)
            && json_bool_status(&body)
            && !token.trim().is_empty()
            && valid;
        ApiResult {
            status: ok,
            http_status,
            message: if !ok && json_bool_status(&body) {
                "Respons autentikasi tidak valid.".to_owned()
            } else {
                json_message(&body, if ok { "Login sukses." } else { "Login gagal." })
            },
            unauthorized: false,
            updated_at: None,
            data: ok.then(|| PreparedLogin {
                token: token.to_owned(),
                role: role.to_owned(),
                email: data["email"].as_str().unwrap_or_default().to_owned(),
                group_id: if role == "superadmin" {
                    String::new()
                } else {
                    gid.to_owned()
                },
            }),
        }
    }

    fn finish_login<T>(
        &self,
        generation: u64,
        result: ApiResult<PreparedLogin>,
        project: impl FnOnce(SessionSnapshot, String) -> T,
    ) -> ApiResult<T> {
        let data = result.data.and_then(|login| {
            let token = login.token.clone();
            self.commit_login(generation, login)
                .map(|snap| project(snap, token))
        });
        ApiResult {
            status: data.is_some(),
            http_status: result.http_status,
            message: if result.status && data.is_none() {
                "Sesi telah berubah.".to_owned()
            } else {
                result.message
            },
            unauthorized: result.unauthorized,
            updated_at: result.updated_at,
            data,
        }
    }

    pub async fn verify_group_pin(&self, group_id: &str, pin: &str) -> ApiResult<String> {
        let generation = self.credential_generation();
        self.finish_login(
            generation,
            self.prepare_group_pin(group_id, pin).await,
            |_, token| token,
        )
    }

    pub async fn login_admin(
        &self,
        email: &str,
        password: &str,
        group_id: &str,
    ) -> ApiResult<SessionSnapshot> {
        let generation = self.credential_generation();
        self.finish_login(
            generation,
            self.prepare_admin_login(email, password, group_id).await,
            |snap, _| snap,
        )
    }

    pub async fn login_google_super_admin(&self, token: &str) -> ApiResult<SessionSnapshot> {
        let generation = self.credential_generation();
        self.finish_login(
            generation,
            self.prepare_google_login(token).await,
            |snap, _| snap,
        )
    }

    pub async fn revoke_admin_token(&self, token: &str) {
        if !token.is_empty() {
            let _ = self
                .api
                .post(API_LOGOUT, &json!({ "sessionToken": token }))
                .await;
        }
    }

    pub async fn logout_admin(&self) -> ApiResult<()> {
        let token = self.logout_local();
        self.revoke_admin_token(&token).await;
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

    pub fn save_cached_group_data(
        &self,
        group_id: &str,
        state: &LedgerState,
    ) -> Result<(), String> {
        let path = self.cache_path(group_id).map_err(str::to_owned)?;
        let bytes = serde_json::to_vec(state).map_err(|e| e.to_string())?;
        write_atomic_file(&self.cache_dir, &path, &bytes)
    }

    pub fn load_cached_group_data(&self, group_id: &str) -> Option<LedgerState> {
        let path = self.cache_path(group_id).ok()?;
        let bytes = fs::read(path).ok()?;
        let data: Value = serde_json::from_slice(&bytes).ok()?;
        // LedgerState caches store settings at the root.
        let mut state = parse_ledger(&data, group_id, &data)?;
        self.redact_for_viewer(group_id, &mut state);
        Some(state)
    }

    fn redact_for_viewer(&self, gid: &str, state: &mut LedgerState) {
        if !self.is_effective_admin_for(gid) {
            for member in &mut state.anggota {
                member.nomor_wa.clear();
            }
            for transaction in &mut state.transaksi {
                transaction.operation_id.clear();
            }
        }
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

    /// Fetch a group's full ledger (`/api/data`, `action: "read"`) without caching until the caller accepts the response.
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
                if !ok || unauthorized || !(200..300).contains(&http_status) {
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
                let Some(mut state) = parse_ledger(data, gid, &data["settings"]) else {
                    return ApiResult {
                        http_status,
                        ..ApiResult::invalid("Data grup dari server tidak valid.")
                    };
                };
                self.redact_for_viewer(gid, &mut state);
                let updated_at = data["updatedAt"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let read_marker = updated_at.clone().unwrap_or(read_started_at);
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

    #[test]
    fn monthly_fee_accepts_whole_amounts_and_defaults_only_absent_or_null_inputs() {
        let data = json!({"anggota":[], "kategori":[], "transaksi":[]});
        let fee = |settings| parse_ledger(&data, "grp", &settings).map(|state| state.monthly_fee);
        for value in [json!(25000), json!(25000.0), json!(" 25000 ")] {
            assert_eq!(fee(json!({"monthlyFee":value})), Some(25000));
        }
        for settings in [json!({}), json!({"monthlyFee":null})] {
            assert_eq!(fee(settings), Some(DEFAULT_MONTHLY_FEE));
        }
        for value in [
            json!(25000.5),
            json!(true),
            json!("bad"),
            json!([]),
            json!({}),
        ] {
            assert_eq!(fee(json!({"monthlyFee":value})), None);
        }
    }

    #[test]
    fn strict_ledger_requires_complete_collections_and_valid_money_before_conversion() {
        let parse = |data: &Value| parse_ledger(data, "grp", &data["settings"]);
        let empty = json!({"anggota":[], "kategori":[], "transaksi":[]});
        assert_eq!(parse(&empty), Some(LedgerState::default()));
        let mut data = empty.clone();
        data["settings"] = Value::Null;
        assert_eq!(parse(&data), Some(LedgerState::default()));
        assert!(parse(&json!([])).is_none());
        for key in ["anggota", "kategori", "transaksi"] {
            let mut bad = empty.clone();
            bad.as_object_mut().unwrap().remove(key);
            assert!(parse(&bad).is_none());
            for invalid in [
                json!(null),
                json!({}),
                json!([null]),
                json!([{}]),
                json!([1]),
            ] {
                bad[key] = invalid;
                assert!(parse(&bad).is_none());
            }
        }
        for invalid in [
            json!([]),
            json!({"skippedMonths":null}),
            json!({"skippedMonths":["13-2026"]}),
            json!({"skippedMonths":[4]}),
        ] {
            data["settings"] = invalid;
            assert!(parse(&data).is_none());
        }
        let mut valid = empty;
        valid["transaksi"] =
            json!([{"ID_Transaksi":"T","Nominal":" 12000 ","Tipe_Arus":"Masuk","groupId":"grp"}]);
        assert_eq!(parse(&valid).unwrap().transaksi[0].nominal, 12000);
        for bad in [
            json!(""),
            json!(null),
            json!(true),
            json!("x"),
            json!(0),
            json!(-1),
            json!(1.1),
            json!(1_000_000_000_001_i64),
        ] {
            let mut data = valid.clone();
            data["transaksi"][0]["Nominal"] = bad;
            assert!(parse(&data).is_none());
        }
        for (key, value) in [
            ("groupId", "other"),
            ("Tipe_Arus", "unknown"),
            ("ID_Transaksi", " "),
        ] {
            let mut data = valid.clone();
            data["transaksi"][0][key] = value.into();
            assert!(parse(&data).is_none());
        }
        valid["groupId"] = "other".into();
        assert!(parse(&valid).is_none());
    }

    #[tokio::test]
    async fn prepare_commit_generation_rejection_logout_and_legacy_vault_isolation() {
        let (origin, handle) = spawn_mock_server(vec![
            ("200 OK".into(), r#"{"status":true,"data":{"sessionToken":"pin"}}"#.into()),
            ("200 OK".into(), r#"{"status":true,"data":{"sessionToken":"admin","role":"group_admin","groupId":"grp-a"}}"#.into()),
            ("200 OK".into(), r#"{"status":true,"data":{"sessionToken":"super","role":"superadmin"}}"#.into()),
            ("200 OK".into(), r#"{"status":true}"#.into()),
        ]);
        let dir = tempfile::tempdir().unwrap();
        let mut vault = MemoryVault::default();
        vault.set("admin_session", "legacy").unwrap();
        vault.set("admin_role", "group_admin").unwrap();
        vault
            .set("group_sessions", r#"{"grp-b":"legacy"}"#)
            .unwrap();
        let client = FinkasClient::new(
            ApiProxy::for_test(&origin).unwrap(),
            Box::new(vault),
            OfflineQueue::open(":memory:").unwrap(),
            dir.path().to_owned(),
        );
        assert!(client.is_effective_admin_for("grp-b"));
        assert!(client.resolve_session_token("grp-a", false).is_none());
        client.clear_admin_session(true);
        assert!(client.resolve_session_token("grp-b", false).is_none());
        let first = client.credential_generation();
        let pin = client
            .prepare_group_pin("grp-b", "1234")
            .await
            .data
            .unwrap();
        let login = client
            .prepare_admin_login("a", "pass", "grp-a")
            .await
            .data
            .unwrap();
        assert_eq!(client.credential_generation(), first);
        assert!(!client.is_admin_session());
        assert!(client.resolve_session_token("grp-b", false).is_none());
        client.commit_login(first, pin).unwrap();
        assert!(!client.clear_group_session_if_generation("grp-b", first));
        assert!(client.commit_login(first, login.clone()).is_none());
        client
            .commit_login(client.credential_generation(), login.clone())
            .unwrap();
        let hydrated = FinkasClient::hydrate_state(client.vault.lock().unwrap().as_ref());
        assert!(hydrated.admin_for("grp-a"));
        assert!(!hydrated.admin_for("grp-b"));
        assert_eq!(hydrated.group_sessions["grp-b"], "pin");
        let old = client
            .state
            .lock()
            .unwrap()
            .credential("grp-a", true)
            .unwrap();
        let previous = client.credential_generation();
        client.commit_login(previous, login).unwrap();
        client.handle_auth_rejection("grp-a", &old);
        assert!(!client.clear_admin_session_if_generation(previous, false));
        assert!(client.is_admin_session());
        let google = client.prepare_google_login("oauth").await.data.unwrap();
        assert!(!client.is_super_admin());
        let token = client.logout_local();
        assert_eq!(token, "admin");
        assert!(!client.is_admin_session());
        assert!(client.session_snapshot().unlocked_group_ids.is_empty());
        assert!(client
            .vault
            .lock()
            .unwrap()
            .get("admin_session")
            .unwrap()
            .is_none());
        client
            .commit_login(client.credential_generation(), google)
            .unwrap();
        client.revoke_admin_token(&token).await;
        assert!(client.is_super_admin());
        assert!(client.clear_admin_session_if_generation(client.credential_generation(), false));
        assert!(!client.is_admin_session());
        assert_eq!(
            serde_json::from_str::<Value>(&handle.join().unwrap()[3]).unwrap()["sessionToken"],
            "admin"
        );
    }

    #[tokio::test]
    async fn rejects_bad_network_and_cache_data_and_redacts_admin_fields_for_viewers() {
        let (origin, handle) = spawn_mock_server(vec![
            (
                "200 OK".into(),
                r#"{"status":true,"data":{"anggota":[],"kategori":[]}}"#.into(),
            ),
            (
                "200 OK".into(),
                r#"{"status":true,"data":{"anggota":[],"kategori":[],"transaksi":[]}}"#.into(),
            ),
        ]);
        let dir = tempfile::tempdir().unwrap();
        let client = FinkasClient::new(
            ApiProxy::for_test(&origin).unwrap(),
            Box::new(MemoryVault::default()),
            OfflineQueue::open(":memory:").unwrap(),
            dir.path().to_owned(),
        );
        client.set_group_session("grp", "viewer");
        let missing = client.fetch_group_data("grp").await;
        assert!(!missing.status && missing.data.is_none());
        assert!(client.fetch_group_data("grp").await.status);
        handle.join().unwrap();
        let path = client.cache_path("grp").unwrap();
        for data in [
            json!({}),
            json!({"anggota":[],"kategori":null,"transaksi":[]}),
            json!({"anggota":[{"ID_Anggota":"A","groupId":"other"}],"kategori":[],"transaksi":[]}),
            json!({"anggota":[],"kategori":[],"transaksi":[{"ID_Transaksi":"T","Nominal":"bad","Tipe_Arus":"Masuk"}]}),
        ] {
            fs::write(&path, data.to_string()).unwrap();
            assert!(client.load_cached_group_data("grp").is_none());
        }
        let data = json!({"anggota":[{"ID_Anggota":"A","Nomor_WA":"123"}],"kategori":[],
            "transaksi":[{"ID_Transaksi":"T","Nominal":42,"Tipe_Arus":"Keluar","operationId":"private"}]});
        fs::write(path, data.to_string()).unwrap();
        let viewer = client.load_cached_group_data("grp").unwrap();
        assert!(viewer.anggota[0].nomor_wa.is_empty());
        assert!(viewer.transaksi[0].operation_id.is_empty());
        client
            .commit_login(
                client.credential_generation(),
                PreparedLogin {
                    token: "admin".into(),
                    role: "group_admin".into(),
                    email: String::new(),
                    group_id: "grp".into(),
                },
            )
            .unwrap();
        let admin = client.load_cached_group_data("grp").unwrap();
        assert_eq!(admin.anggota[0].nomor_wa, "123");
        assert_eq!(admin.transaksi[0].operation_id, "private");
        client.set_admin_view_mode("anggota");
        assert_eq!(client.load_cached_group_data("grp"), Some(viewer));
    }

    #[tokio::test]
    async fn session_token_precedence_and_least_privilege_superadmin() {
        let dir = tempfile::tempdir().unwrap();
        let api = ApiProxy::for_test("http://127.0.0.1:0").unwrap();
        let queue = OfflineQueue::open(":memory:").unwrap();
        let client = FinkasClient::new(
            api,
            Box::new(MemoryVault::default()),
            queue,
            dir.path().to_owned(),
        );

        client.set_group_session("grp-a", "pin-tok-a");
        assert_eq!(
            client.resolve_session_token("grp-a", false).as_deref(),
            Some("pin-tok-a")
        );
        assert_eq!(client.resolve_session_token("grp-a", true), None);

        let login = PreparedLogin {
            token: "admin-tok".into(),
            role: "group_admin".into(),
            email: "a@b.c".into(),
            group_id: "grp-a".into(),
        };
        client
            .commit_login(client.credential_generation(), login)
            .unwrap();
        assert_eq!(client.resolve_session_token("grp-b", false), None);
        assert_eq!(client.resolve_session_token("grp-b", true), None);
        assert_eq!(
            client.resolve_session_token("grp-a", true).as_deref(),
            Some("admin-tok")
        );
        client.set_admin_view_mode("anggota");
        assert_eq!(
            client.resolve_session_token("grp-a", false).as_deref(),
            Some("pin-tok-a")
        );
        assert!(client.resolve_session_token("grp-a", true).is_none());
        client.set_admin_view_mode("admin");
        client.set_group_session("grp-b", "pin-tok-b");
        assert_eq!(
            client.resolve_session_token("grp-b", false).as_deref(),
            Some("pin-tok-b")
        );

        // Superadmin token always used and never stored in group_sessions
        let login = PreparedLogin {
            token: "super-tok".into(),
            role: "superadmin".into(),
            email: "owner@b.c".into(),
            group_id: String::new(),
        };
        client
            .commit_login(client.credential_generation(), login)
            .unwrap();
        assert_eq!(
            client.resolve_session_token("grp-b", false).as_deref(),
            Some("super-tok")
        );
        assert_eq!(
            client.resolve_session_token("grp-c", true).as_deref(),
            Some("super-tok")
        );
        assert!(!client
            .session_snapshot()
            .unlocked_group_ids
            .contains(&"grp-c".to_owned()));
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
        let client = FinkasClient::new(
            api,
            Box::new(MemoryVault::default()),
            queue,
            dir.path().to_owned(),
        );

        let login = client.login_admin("adm@ex.com", "secret", "grp-1").await;
        assert!(login.status);
        assert!(client.is_admin_session());

        client
            .save_cached_group_data("grp-1", &LedgerState::default())
            .unwrap();
        let fetched = client.fetch_group_data("grp-1").await;
        assert!(fetched.status);
        let data = fetched.data.unwrap();
        assert_eq!(data.state.anggota.len(), 1);
        assert_eq!(data.state.kas_start, "01-2026");
        assert_eq!(
            client.load_cached_group_data("grp-1"),
            Some(LedgerState::default())
        );
        client.save_cached_group_data("grp-1", &data.state).unwrap();
        assert_eq!(client.load_cached_group_data("grp-1"), Some(data.state));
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
