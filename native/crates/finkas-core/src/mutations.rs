use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::api_proxy::ApiResponse;
use crate::models::{
    now_iso_utc, validate_payment_account, PaymentAccount, MAX_MONTHLY_FEE, MIN_MONTHLY_FEE,
};
use crate::offline_queue::OfflineQueue;
use crate::session::FinkasClient;

/// Explicit allowlist of mutations safe to buffer in SQLite and replay offline.
/// Matches `src/svelte/core/offline.ts:OFFLINE_QUEUEABLE_ACTIONS`.
pub const OFFLINE_QUEUEABLE_ACTIONS: [&str; 14] = [
    "tambahTransaksi",
    "tambahTransaksiMassal",
    "editTransaksi",
    "hapusTransaksi",
    "tambahAnggota",
    "hapusAnggota",
    "updateStatusAnggota",
    "tambahKategori",
    "hapusKategori",
    "addSkippedMonth",
    "removeSkippedMonth",
    "setKasStart",
    "setMonthlyFee",
    "catatAktivitas",
];

pub fn is_queueable_action(action: &str) -> bool {
    OFFLINE_QUEUEABLE_ACTIONS.contains(&action)
}

fn to_hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// Generate a client operation ID with 128 bits of OS CSPRNG entropy.
/// Format: `"OP-<32 lowercase hex chars>"`.
pub fn generate_operation_id() -> Result<String, String> {
    generate_prefixed_operation_id("OP")
}

pub fn generate_prefixed_operation_id(prefix: &str) -> Result<String, String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|e| format!("CSPRNG tidak tersedia: {e}"))?;
    Ok(format!("{prefix}-{}", to_hex_lower(&bytes)))
}

/// Generate a cryptographically random lowercase hex nonce of `num_bytes` bytes.
pub fn generate_hex_nonce(num_bytes: usize) -> Result<String, String> {
    let mut bytes = vec![0u8; num_bytes.max(16)];
    getrandom::fill(&mut bytes).map_err(|e| format!("CSPRNG tidak tersedia: {e}"))?;
    Ok(to_hex_lower(&bytes))
}

/// Constant-time byte-slice equality check (for OAuth loopback state nonces).
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Generate a standardized temporary ID for optimistic local rows.
/// Format: `"<prefix>-TEMP-<8 UPPER HEX>"`.
pub fn generate_temp_id(prefix: &str) -> Result<String, String> {
    let mut bytes = [0u8; 4];
    getrandom::fill(&mut bytes).map_err(|e| format!("CSPRNG tidak tersedia: {e}"))?;
    Ok(format!(
        "{prefix}-TEMP-{}",
        to_hex_lower(&bytes).to_ascii_uppercase()
    ))
}

/// Derive a non-secret scope tag binding a queued item to its group and initiator identity.
/// Matches `src/svelte/core/offline.ts:computeInitiatorScope`.
pub fn compute_initiator_scope(group_id: &str, role: &str, email: &str) -> String {
    let role_clean = role.trim().to_ascii_lowercase();
    let role_final = if role_clean.is_empty() {
        "admin"
    } else {
        role_clean.as_str()
    };
    let email_clean = email.trim().to_ascii_lowercase();
    let raw = format!("{group_id}|{role_final}|{email_clean}");
    let digest = Sha256::digest(raw.as_bytes());
    to_hex_lower(&digest[..12])
}

/// Stamp `groupId` and a 128-bit `operationId` at top-level and inside `dataForm`.
pub fn stamp_mutation(mut payload: Value, default_group_id: Option<&str>) -> Result<Value, String> {
    let obj = payload
        .as_object_mut()
        .ok_or_else(|| "Payload mutasi harus berupa objek JSON.".to_owned())?;

    let existing_gid = obj
        .get("groupId")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default();
    if existing_gid.is_empty() {
        if let Some(gid) = default_group_id.map(str::trim).filter(|s| !s.is_empty()) {
            obj.insert("groupId".into(), json!(gid));
        }
    }

    let op_id = match obj
        .get("operationId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(existing) => existing.to_owned(),
        None => generate_operation_id()?,
    };
    obj.insert("operationId".into(), json!(op_id));

    if let Some(Value::Object(form)) = obj.get_mut("dataForm") {
        form.insert("operationId".into(), json!(op_id));
    }

    Ok(payload)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncOutcome {
    Unreachable,
    Unauthorized,
    Success,
    Duplicate,
    Rejected,
}

/// Validation messages can mention expired tokens without rejecting the session.
pub fn is_auth_expired(res: &Value) -> bool {
    matches!(res["httpStatus"].as_u64(), Some(401 | 403))
}

/// True when a backend response is a transient/retryable error (`5xx`, `408`, `429`, or offline).
pub fn is_retryable_server_error(res: Option<&Value>) -> bool {
    let Some(res) = res else {
        return true;
    };
    let status = res["httpStatus"].as_u64().unwrap_or(0);
    if status == 408 || status == 429 || status >= 500 {
        return true;
    }
    let msg = res["message"]
        .as_str()
        .unwrap_or_default()
        .to_ascii_lowercase();
    msg.contains("kuota")
        || msg.contains("quota")
        || msg.contains("429")
        || msg.contains("terlalu banyak permintaan")
        || msg.contains("server error")
        || msg.contains("500")
        || msg.contains("502")
        || msg.contains("503")
        || msg.contains("504")
}

/// Classify a single mutation response matching `src/svelte/core/offline.ts`.
pub fn classify_sync_response(res: Option<&Value>) -> SyncOutcome {
    let Some(res) = res else {
        return SyncOutcome::Unreachable;
    };
    let http = res["httpStatus"].as_u64().unwrap_or_default();
    if matches!(http, 408 | 429 | 500..) {
        return SyncOutcome::Unreachable;
    }
    if is_auth_expired(res) {
        return SyncOutcome::Unauthorized;
    }
    if !(res["data"].is_null() || res["data"].is_object())
        || res.get("message").is_some_and(|m| !m.is_string())
        || res
            .get("unauthorized")
            .is_some_and(|flag| !flag.is_boolean())
    {
        return SyncOutcome::Unreachable;
    }
    match (http, res["status"].as_bool()) {
        (200..=299, Some(true)) => match res["data"].get("duplicate") {
            Some(Value::Bool(true)) => SyncOutcome::Duplicate,
            None | Some(Value::Bool(false)) => SyncOutcome::Success,
            _ => SyncOutcome::Unreachable,
        },
        (200..=299 | 400..=499, Some(false))
            if !is_retryable_server_error(Some(res))
                && res["message"].as_str().is_some_and(|m| {
                    !m.trim().is_empty() && !m.starts_with("Respons server tidak valid (")
                }) =>
        {
            SyncOutcome::Rejected
        }
        _ => SyncOutcome::Unreachable,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupQueueSnapshot {
    pub group_id: String,
    pub items: Vec<Value>,
    pub other_group_count: usize,
    pub unscoped_count: usize,
}

#[derive(Debug, Clone)]
pub struct MutationDelivery {
    pub delivered: bool,
    pub queued: bool,
    pub operation_id: String,
    pub response: Option<Value>,
}

impl MutationDelivery {
    pub fn unauthorized(&self) -> bool {
        !self.queued && self.response.as_ref().is_some_and(is_auth_expired)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RejectedItem {
    pub id: i64,
    pub action: String,
    pub message: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncReport {
    pub success_count: usize,
    pub duplicate_count: usize,
    pub rejected: Vec<RejectedItem>,
    pub skipped_unscoped: usize,
    pub skipped_other_group: usize,
    pub skipped_quarantined: usize,
    pub stopped_unauthorized: bool,
    pub stopped_unreachable: bool,
    #[serde(default)]
    pub stopped_identity_changed: bool,
    #[serde(default)]
    pub stopped_manual_required: bool,
}

/// Queue a mutation envelope into SQLite with groupId, action allowlist, and initiatorScope.
pub fn queue_offline_payload(client: &FinkasClient, payload: &Value) -> Result<i64, String> {
    let snap = client.session_snapshot();
    let gid = payload["groupId"].as_str().unwrap_or_default().trim();
    let scope = compute_initiator_scope(gid, &snap.admin_role, &snap.admin_email);
    enqueue(client, payload, &scope)
}

fn enqueue(client: &FinkasClient, payload: &Value, scope: &str) -> Result<i64, String> {
    let gid = payload["groupId"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "ID grup aktif belum dipilih untuk antrean offline.".to_owned())?;
    let action = payload["action"].as_str().unwrap_or_default();
    if !is_queueable_action(action) {
        return Err(format!(
            "Aksi \"{}\" tidak diizinkan untuk antrean offline.",
            if action.is_empty() { "unknown" } else { action }
        ));
    }
    let mut clean_payload = payload.clone();
    if let Some(obj) = clean_payload.as_object_mut() {
        obj.insert("groupId".into(), json!(gid));
        obj.remove("sessionToken");
    }
    let envelope = json!({
        "payload": clean_payload,
        "initiatorScope": scope,
        "queuedAt": now_iso_utc(),
    });
    let queue = client.queue.lock().unwrap_or_else(|e| e.into_inner());
    queue.add_item(&envelope).map_err(|e| e.to_string())
}

/// List queue entries isolated to `group_id`, counting other/unscoped rows anonymously.
pub fn list_group_queue(
    client: &FinkasClient,
    group_id: &str,
) -> Result<GroupQueueSnapshot, String> {
    let target_gid = group_id.trim();
    let queue = client.queue.lock().unwrap_or_else(|e| e.into_inner());
    let all = queue.list_items(None).map_err(|e| e.to_string())?;
    let mut items = Vec::new();
    let mut other_group_count = 0usize;
    let mut unscoped_count = 0usize;

    for row in all {
        let gid = row["payload"]["groupId"]
            .as_str()
            .map(str::trim)
            .unwrap_or_default();
        if gid.is_empty() {
            unscoped_count += 1;
        } else if gid == target_gid {
            items.push(row);
        } else {
            other_group_count += 1;
        }
    }

    Ok(GroupQueueSnapshot {
        group_id: target_gid.to_owned(),
        items,
        other_group_count,
        unscoped_count,
    })
}

fn change_owned<E: std::fmt::Display>(
    client: &FinkasClient,
    id: i64,
    group: &str,
    change: impl FnOnce(&OfflineQueue, i64, &str, &str) -> Result<bool, E>,
) -> Result<bool, String> {
    let gid = group.trim();
    client
        .with_admin(gid, |_, role, email| {
            let scope = compute_initiator_scope(gid, role, email);
            let queue = client.queue.lock().unwrap_or_else(|e| e.into_inner());
            change(&queue, id, gid, &scope).map_err(|e| e.to_string())
        })
        .unwrap_or(Ok(false))
}

pub fn delete_group_queue_item(
    client: &FinkasClient,
    id: i64,
    expected_group_id: &str,
) -> Result<bool, String> {
    change_owned(client, id, expected_group_id, OfflineQueue::delete_pending)
}

pub fn retry_rejected(
    client: &FinkasClient,
    id: i64,
    expected_group_id: &str,
) -> Result<bool, String> {
    change_owned(client, id, expected_group_id, OfflineQueue::retry_rejected)
}

pub fn dismiss_rejected(
    client: &FinkasClient,
    id: i64,
    expected_group_id: &str,
) -> Result<bool, String> {
    change_owned(
        client,
        id,
        expected_group_id,
        OfflineQueue::dismiss_rejected,
    )
}

/// Deliver a mutation via `ApiProxy`, stamping `groupId` + 128-bit `operationId` and
/// automatically queueing retryable/offline failures for allowlisted actions.
pub async fn deliver_mutation(
    client: &FinkasClient,
    group_id: &str,
    payload: Value,
) -> Result<MutationDelivery, String> {
    let stamped = stamp_mutation(payload, Some(group_id))?;
    let action = stamped["action"].as_str().unwrap_or_default();
    let gid = group_id.trim();
    if stamped["groupId"].as_str().map(str::trim) != Some(gid) {
        return Err("ID grup mutasi tidak sesuai.".into());
    }
    let (credential, scope) = client
        .with_admin(gid, |cred, role, email| {
            (cred, compute_initiator_scope(gid, role, email))
        })
        .ok_or("Sesi admin grup tidak tersedia.")?;
    let response = match client
        .post_data(action, gid, stamped.clone(), Some(&credential))
        .await
    {
        ApiResponse::TransportError => None,
        ApiResponse::Http(body) => Some(body),
    };
    let transient = classify_sync_response(response.as_ref()) == SyncOutcome::Unreachable;
    let queued = transient && is_queueable_action(action);
    if queued {
        enqueue(client, &stamped, &scope)?;
    }
    Ok(MutationDelivery {
        delivered: response.is_some() && !queued,
        queued,
        operation_id: stamped["operationId"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        response,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplayMode {
    Automatic,
    Manual,
}

pub async fn sync_offline_queue(
    client: &FinkasClient,
    group_id: &str,
) -> Result<SyncReport, String> {
    sync_offline_queue_guarded(
        client,
        group_id,
        ReplayMode::Manual,
        client.credential_generation(),
        || true,
    )
    .await
}

/// Capture generation when scheduling. The hook checks the caller's group/auth epochs.
pub async fn sync_offline_queue_guarded(
    client: &FinkasClient,
    group_id: &str,
    mode: ReplayMode,
    expected_generation: u64,
    mut is_current: impl FnMut() -> bool,
) -> Result<SyncReport, String> {
    let gid = group_id.trim();
    let mut report = SyncReport::default();
    let Some((credential, scope)) = client.with_admin(gid, |cred, role, email| {
        (cred, compute_initiator_scope(gid, role, email))
    }) else {
        report.stopped_identity_changed = true;
        return Ok(report);
    };
    if credential.generation != expected_generation {
        report.stopped_identity_changed = true;
        return Ok(report);
    }
    let queued = client
        .queue
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .list_items(None)
        .map_err(|e| e.to_string())?;
    for item in queued {
        if item["status"] != "pending" {
            continue;
        }
        let Some(id) = item["id"].as_i64() else {
            continue;
        };
        let payload = &item["payload"];
        let item_gid = payload["groupId"].as_str().unwrap_or_default().trim();
        if item_gid.is_empty() {
            report.skipped_unscoped += 1;
            continue;
        }
        if item_gid != gid {
            report.skipped_other_group += 1;
            continue;
        }
        let action = payload["action"].as_str().unwrap_or_default();
        if !is_queueable_action(action) || item["initiatorScope"] != scope {
            report.skipped_quarantined += 1;
            continue;
        }
        if !client
            .queue
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_pending(id, gid, &scope)
            .map_err(|e| e.to_string())?
        {
            continue;
        }
        if mode == ReplayMode::Automatic
            && (!matches!(
                action,
                "tambahTransaksi" | "tambahTransaksiMassal" | "editTransaksi" | "hapusTransaksi"
            ) || payload["operationId"]
                .as_str()
                .is_none_or(|id| id.trim().is_empty()))
        {
            report.stopped_manual_required = true;
            break;
        }
        let mut send = payload.clone();
        if let Some(obj) = send.as_object_mut() {
            obj.remove("queuedAt");
        }
        if !is_current() || client.credential_generation() != expected_generation {
            report.stopped_identity_changed = true;
            break;
        }
        // Check identity before a real rejection advances the credential generation.
        let body = match client.send_data(action, gid, send, Some(&credential)).await {
            ApiResponse::TransportError => None,
            ApiResponse::Http(body) => Some(body),
        };
        if !is_current() || client.credential_generation() != expected_generation {
            report.stopped_identity_changed = true;
            break;
        }
        let outcome = classify_sync_response(body.as_ref());
        match outcome {
            SyncOutcome::Unauthorized => {
                client.handle_auth_rejection(gid, &credential);
                report.stopped_unauthorized = true;
                break;
            }
            SyncOutcome::Unreachable => {
                report.stopped_unreachable = true;
                break;
            }
            SyncOutcome::Success | SyncOutcome::Duplicate => {
                let queue = client.queue.lock().unwrap_or_else(|e| e.into_inner());
                if queue
                    .delete_pending(id, gid, &scope)
                    .map_err(|e| e.to_string())?
                {
                    if outcome == SyncOutcome::Duplicate {
                        report.duplicate_count += 1;
                    } else {
                        report.success_count += 1;
                    }
                }
            }
            SyncOutcome::Rejected => {
                let message: String = body
                    .as_ref()
                    .and_then(|b| b["message"].as_str())
                    .unwrap_or("Data tidak valid")
                    .chars()
                    .take(512)
                    .collect();
                let queue = client.queue.lock().unwrap_or_else(|e| e.into_inner());
                if queue
                    .reject_pending(id, gid, &scope, &message)
                    .map_err(|e| e.to_string())?
                {
                    report.rejected.push(RejectedItem {
                        id,
                        action: action.to_owned(),
                        message,
                    });
                }
            }
        }
    }
    Ok(report)
}

/* ── Typed Mutation Payload Builders ──────────────────────────────── */

pub fn build_add_transaction(data_form: Value) -> Value {
    json!({
        "action": "tambahTransaksi",
        "dataForm": data_form,
    })
}

pub fn build_add_bulk_transactions(list_trx: Vec<Value>) -> Value {
    json!({
        "action": "tambahTransaksiMassal",
        "listTrx": list_trx,
    })
}

pub fn build_edit_transaction(id_transaksi: &str, data_form: Value) -> Value {
    json!({
        "action": "editTransaksi",
        "idTransaksi": id_transaksi.trim(),
        "idTarget": id_transaksi.trim(),
        "dataForm": data_form,
    })
}

pub fn build_delete_transaction(id_transaksi: &str) -> Value {
    let id = id_transaksi.trim();
    json!({
        "action": "hapusTransaksi",
        "idTransaksi": id,
        "id": id,
    })
}

pub fn build_add_member(nama: &str, no_wa: &str) -> Value {
    json!({
        "action": "tambahAnggota",
        "nama": nama.trim(),
        "noWa": no_wa.trim(),
    })
}

pub fn build_update_member_status(
    id_anggota: &str,
    status_aktif: &str,
    nama: Option<&str>,
    no_wa: Option<&str>,
) -> Value {
    let mut payload = json!({
        "action": "updateStatusAnggota",
        "idAnggota": id_anggota.trim(),
        "statusAktif": status_aktif.trim(),
    });
    if let Some(n) = nama {
        payload["nama"] = json!(n.trim());
    }
    if let Some(w) = no_wa {
        payload["noWa"] = json!(w.trim());
    }
    payload
}

/// Includes `id` matching `api/_write-transactions.ts:deleteDocument`.
pub fn build_delete_member(id_anggota: &str) -> Value {
    json!({
        "action": "hapusAnggota",
        "id": id_anggota.trim(),
    })
}

pub fn build_add_category(nama: &str, tipe: &str) -> Value {
    json!({
        "action": "tambahKategori",
        "nama": nama.trim(),
        "tipe": tipe.trim(),
    })
}

/// Includes `id` matching `api/_write-transactions.ts:deleteDocument`.
pub fn build_delete_category(id_kategori: &str) -> Value {
    json!({
        "action": "hapusKategori",
        "id": id_kategori.trim(),
    })
}

pub fn build_add_skipped_month(month_mm_yyyy: &str) -> Value {
    json!({
        "action": "addSkippedMonth",
        "month": month_mm_yyyy.trim(),
    })
}

pub fn build_remove_skipped_month(month_mm_yyyy: &str) -> Value {
    json!({
        "action": "removeSkippedMonth",
        "month": month_mm_yyyy.trim(),
    })
}

pub fn build_set_kas_start(kas_start_mm_yyyy: &str) -> Value {
    json!({
        "action": "setKasStart",
        "kasStart": kas_start_mm_yyyy.trim(),
    })
}

pub fn build_set_monthly_fee(monthly_fee: i64) -> Result<Value, &'static str> {
    if !(MIN_MONTHLY_FEE..=MAX_MONTHLY_FEE).contains(&monthly_fee) {
        return Err("Nominal iuran bulanan harus antara Rp1.000 hingga Rp100.000.000.");
    }
    Ok(json!({
        "action": "setMonthlyFee",
        "monthlyFee": monthly_fee,
    }))
}

pub fn build_set_payment_account(account: &PaymentAccount) -> Result<Value, &'static str> {
    validate_payment_account(account)?;
    Ok(json!({
        "action": "setPaymentAccount",
        "paymentAccount": account,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api_proxy::ApiProxy;
    use crate::vault::MemoryVault;
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::TcpListener,
        thread,
    };

    fn spawn_server(responses: Vec<(String, String)>) -> (String, thread::JoinHandle<Vec<Value>>) {
        spawn_server_with(responses, |_| {})
    }

    fn spawn_server_with(
        responses: Vec<(String, String)>,
        before_reply: impl Fn(usize) + Send + 'static,
    ) -> (String, thread::JoinHandle<Vec<Value>>) {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", server.local_addr().unwrap());
        let handle = thread::spawn(move || {
            let mut bodies = Vec::new();
            for (status, body) in responses {
                let (mut socket, _) = server.accept().unwrap();
                let mut reader = BufReader::new(&socket);
                let mut headers = String::new();
                while !headers.ends_with("\r\n\r\n") {
                    reader.read_line(&mut headers).unwrap();
                }
                let len: usize = headers
                    .lines()
                    .find_map(|l| {
                        l.to_ascii_lowercase()
                            .strip_prefix("content-length:")?
                            .trim()
                            .parse()
                            .ok()
                    })
                    .unwrap_or(0);
                let mut buf = vec![0u8; len];
                reader.read_exact(&mut buf).unwrap();
                bodies.push(serde_json::from_slice(&buf).unwrap());
                before_reply(bodies.len());
                write!(
                    socket,
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
            bodies
        });
        (origin, handle)
    }

    fn login_response(email: &str) -> (String, String) {
        ("200 OK".into(), json!({"status":true,"data":{"sessionToken":"admin","role":"group_admin","email":email,"groupId":"grp"}}).to_string())
    }

    fn queued(client: &FinkasClient, action: &str) -> i64 {
        queue_offline_payload(
            client,
            &stamp_mutation(json!({"action":action}), Some("grp")).unwrap(),
        )
        .unwrap()
    }

    #[tokio::test]
    async fn rejection_survives_reopen_and_only_its_owner_can_retry_or_dismiss() {
        let (origin, handle) = spawn_server(vec![
            login_response("owner"),
            (
                "400 Bad Request".into(),
                r#"{"status":false,"message":"Invalid category"}"#.into(),
            ),
            ("200 OK".into(), r#"{"status":true}"#.into()),
            login_response("other"),
            login_response("owner"),
            (
                "200 OK".into(),
                r#"{"status":false,"message":"Invalid category"}"#.into(),
            ),
        ]);
        let dir = tempfile::tempdir().unwrap();
        let open = || {
            FinkasClient::new(
                ApiProxy::for_test(&origin).unwrap(),
                Box::new(MemoryVault::default()),
                OfflineQueue::open(dir.path().join("queue.db")).unwrap(),
                dir.path().to_owned(),
            )
        };
        let client = open();
        assert!(client.login_admin("owner", "secret", "grp").await.status);
        let id = queued(&client, "hapusKategori");
        queued(&client, "editTransaksi");
        let pending = list_group_queue(&client, "grp").unwrap().items.remove(0);
        let report = sync_offline_queue(&client, "grp").await.unwrap();
        assert_eq!(report.rejected[0].id, id);
        assert_eq!(report.success_count, 1);
        drop(client);
        let client = open();
        let row = || list_group_queue(&client, "grp").unwrap().items.remove(0);
        assert_eq!(row()["status"], "rejected");
        assert_eq!(row()["lastError"], "Invalid category");
        assert!(row()["rejectedAt"].as_str().unwrap().ends_with('Z'));
        assert!(client.login_admin("other", "secret", "grp").await.status);
        assert!(!retry_rejected(&client, id, "grp").unwrap());
        assert!(!dismiss_rejected(&client, id, "grp").unwrap());
        let other = queued(&client, "tambahAnggota");
        assert!(client.login_admin("owner", "secret", "grp").await.status);
        assert!(!delete_group_queue_item(&client, other, "grp").unwrap());
        assert!(!delete_group_queue_item(&client, id, "grp").unwrap());
        assert!(!retry_rejected(&client, id, "other").unwrap());
        assert!(!dismiss_rejected(&client, id, "").unwrap());
        client.set_admin_view_mode("anggota");
        assert!(!retry_rejected(&client, id, "grp").unwrap());
        client.set_admin_view_mode("admin");
        assert!(retry_rejected(&client, id, "grp").unwrap());
        assert_eq!(row(), pending);
        assert!(!dismiss_rejected(&client, id, "grp").unwrap());
        assert!(!retry_rejected(&client, id, "grp").unwrap());
        let report = sync_offline_queue(&client, "grp").await.unwrap();
        assert_eq!(report.skipped_quarantined, 1);
        assert!(dismiss_rejected(&client, id, "grp").unwrap());
        assert!(!dismiss_rejected(&client, id, "grp").unwrap());
        let id = queued(&client, "hapusTransaksi");
        assert!(!delete_group_queue_item(&client, id, "").unwrap());
        assert!(!delete_group_queue_item(&client, id, "other").unwrap());
        assert!(delete_group_queue_item(&client, id, "grp").unwrap());
        let sent = handle.join().unwrap();
        assert_eq!(sent[1]["operationId"], sent[5]["operationId"]);
    }

    #[tokio::test]
    async fn automatic_replay_stops_at_manual_fifo_barrier_and_aborts_on_generation_change() {
        let ok = ("200 OK".into(), r#"{"status":true}"#.into());
        let (origin, handle) = spawn_server(vec![
            login_response("owner"),
            ok.clone(),
            ok.clone(),
            ok.clone(),
            (
                "200 OK".into(),
                r#"{"status":true,"data":{"duplicate":true}}"#.into(),
            ),
            ok,
        ]);
        let dir = tempfile::tempdir().unwrap();
        let client = FinkasClient::new(
            ApiProxy::for_test(&origin).unwrap(),
            Box::new(MemoryVault::default()),
            OfflineQueue::open(":memory:").unwrap(),
            dir.path().to_owned(),
        );
        assert!(client.login_admin("owner", "secret", "grp").await.status);
        for action in [
            "tambahTransaksi",
            "tambahTransaksiMassal",
            "editTransaksi",
            "hapusTransaksi",
            "tambahAnggota",
            "editTransaksi",
        ] {
            queued(&client, action);
        }
        let generation = client.credential_generation();
        let report =
            sync_offline_queue_guarded(&client, "grp", ReplayMode::Automatic, generation, || true)
                .await
                .unwrap();
        assert!(report.stopped_manual_required);
        assert_eq!((report.success_count, report.duplicate_count), (3, 1));
        assert_eq!(list_group_queue(&client, "grp").unwrap().items.len(), 2);
        let mut checks = 0;
        let report =
            sync_offline_queue_guarded(&client, "grp", ReplayMode::Manual, generation, || {
                checks += 1;
                if checks == 3 {
                    client.logout_local();
                }
                true
            })
            .await
            .unwrap();
        assert!(report.stopped_identity_changed);
        assert_eq!(report.success_count, 1);
        assert_eq!(list_group_queue(&client, "grp").unwrap().items.len(), 1);
        let sent = handle.join().unwrap();
        assert_eq!(sent[5]["action"], "tambahAnggota");
        assert!(sent[1..].iter().all(|r| r["sessionToken"] == "admin"));
    }

    #[tokio::test]
    async fn enqueue_uses_pre_request_identity_and_replay_checks_pending_after_http() {
        use std::sync::{mpsc, Arc};
        let (tx, rx) = mpsc::channel::<Arc<FinkasClient>>();
        let (origin, handle) = spawn_server_with(
            vec![
                login_response("owner"),
                ("503 Unavailable".into(), r#"{"status":false}"#.into()),
                login_response("owner"),
                ("200 OK".into(), r#"{"status":true}"#.into()),
            ],
            move |n| {
                if n == 2 {
                    rx.recv().unwrap().logout_local();
                }
                if n == 4 {
                    let client = rx.recv().unwrap();
                    let id = list_group_queue(&client, "grp").unwrap().items[0]["id"]
                        .as_i64()
                        .unwrap();
                    assert!(delete_group_queue_item(&client, id, "grp").unwrap());
                }
            },
        );
        let dir = tempfile::tempdir().unwrap();
        let client = Arc::new(FinkasClient::new(
            ApiProxy::for_test(&origin).unwrap(),
            Box::new(MemoryVault::default()),
            OfflineQueue::open(":memory:").unwrap(),
            dir.path().to_owned(),
        ));
        assert!(client.login_admin("owner", "secret", "grp").await.status);
        tx.send(client.clone()).unwrap();
        assert!(
            deliver_mutation(&client, "grp", build_delete_transaction("t"))
                .await
                .unwrap()
                .queued
        );
        assert!(!client.is_admin_session());
        let row = list_group_queue(&client, "grp").unwrap().items.remove(0);
        assert_eq!(
            row["initiatorScope"],
            compute_initiator_scope("grp", "group_admin", "owner")
        );
        assert!(row["payload"].get("sessionToken").is_none());
        assert!(client.login_admin("owner", "secret", "grp").await.status);
        tx.send(client.clone()).unwrap();
        assert_eq!(
            sync_offline_queue(&client, "grp")
                .await
                .unwrap()
                .success_count,
            0
        );
        handle.join().unwrap();
    }

    #[tokio::test]
    async fn quarantined_rows_are_skipped_and_missing_receipt_id_blocks_automatic_replay() {
        let (origin, handle) = spawn_server(vec![login_response("owner")]);
        let dir = tempfile::tempdir().unwrap();
        let client = FinkasClient::new(
            ApiProxy::for_test(&origin).unwrap(),
            Box::new(MemoryVault::default()),
            OfflineQueue::open(":memory:").unwrap(),
            dir.path().to_owned(),
        );
        assert!(client.login_admin("owner", "secret", "grp").await.status);
        let scope = compute_initiator_scope("grp", "group_admin", "owner");
        for (gid, owner, action) in [
            ("", scope.as_str(), "tambahAnggota"),
            ("grp", "other", "tambahAnggota"),
            ("grp", "", "editTransaksi"),
            ("grp", &scope, "restoreSnapshot"),
            ("grp", &scope, "editTransaksi"),
        ] {
            client
                .queue
                .lock()
                .unwrap()
                .add_item(&json!({"queuedAt":"then","initiatorScope":owner,
                "payload":{"groupId":gid,"action":action}}))
                .unwrap();
        }
        let report = sync_offline_queue_guarded(
            &client,
            "grp",
            ReplayMode::Automatic,
            client.credential_generation(),
            || true,
        )
        .await
        .unwrap();
        assert!(report.stopped_manual_required);
        assert_eq!(report.skipped_unscoped, 1);
        assert_eq!(report.skipped_quarantined, 3);
        assert_eq!(client.queue.lock().unwrap().count_items(None).unwrap(), 5);
        handle.join().unwrap();
    }

    #[tokio::test]
    async fn stale_401_after_relogin_stops_replay_without_revoking_new_session() {
        use std::sync::{mpsc, Arc};
        let (tx, rx) = mpsc::channel::<(Arc<FinkasClient>, crate::session::PreparedLogin)>();
        let (origin, handle) = spawn_server_with(
            vec![
                login_response("owner"),
                login_response("replacement"),
                ("401 Unauthorized".into(), r#"{"status":false}"#.into()),
            ],
            move |n| {
                if n == 3 {
                    let (client, login) = rx.recv().unwrap();
                    client
                        .commit_login(client.credential_generation(), login)
                        .unwrap();
                }
            },
        );
        let dir = tempfile::tempdir().unwrap();
        let client = Arc::new(FinkasClient::new(
            ApiProxy::for_test(&origin).unwrap(),
            Box::new(MemoryVault::default()),
            OfflineQueue::open(":memory:").unwrap(),
            dir.path().to_owned(),
        ));
        assert!(client.login_admin("owner", "secret", "grp").await.status);
        queued(&client, "editTransaksi");
        let login = client
            .prepare_admin_login("replacement", "secret", "grp")
            .await;
        tx.send((client.clone(), login.data.unwrap())).unwrap();
        let report = sync_offline_queue(&client, "grp").await.unwrap();
        assert!(report.stopped_identity_changed && !report.stopped_unauthorized);
        assert_eq!(client.admin_email(), "replacement");
        assert_eq!(list_group_queue(&client, "grp").unwrap().items.len(), 1);
        handle.join().unwrap();
    }

    #[tokio::test]
    async fn transient_malformed_and_auth_failures_leave_pending_intact() {
        let (origin, handle) = spawn_server(vec![
            login_response("owner"),
            ("408 Request Timeout".into(), r#"{"status":true}"#.into()),
            (
                "429 Too Many Requests".into(),
                r#"{"status":false,"message":"Wait"}"#.into(),
            ),
            (
                "500 Server Error".into(),
                r#"{"status":true,"data":{"duplicate":true}}"#.into(),
            ),
            ("200 OK".into(), r#"{"data":{"duplicate":true}}"#.into()),
            ("200 OK".into(), "not json".into()),
            ("200 OK".into(), r#"{"status":true,"data":[]}"#.into()),
            (
                "200 OK".into(),
                r#"{"status":true,"data":{"duplicate":"true"}}"#.into(),
            ),
            ("403 Forbidden".into(), r#"{"status":false}"#.into()),
        ]);
        let dir = tempfile::tempdir().unwrap();
        let client = FinkasClient::new(
            ApiProxy::for_test(&origin).unwrap(),
            Box::new(MemoryVault::default()),
            OfflineQueue::open(":memory:").unwrap(),
            dir.path().to_owned(),
        );
        assert!(client.login_admin("owner", "secret", "grp").await.status);
        queued(&client, "editTransaksi");
        let original = list_group_queue(&client, "grp").unwrap().items;
        let stopped = sync_offline_queue_guarded(
            &client,
            "grp",
            ReplayMode::Manual,
            client.credential_generation(),
            || false,
        )
        .await
        .unwrap();
        assert!(stopped.stopped_identity_changed);
        for _ in 0..7 {
            assert!(
                sync_offline_queue(&client, "grp")
                    .await
                    .unwrap()
                    .stopped_unreachable
            );
        }
        assert!(
            sync_offline_queue(&client, "grp")
                .await
                .unwrap()
                .stopped_unauthorized
        );
        assert!(!client.is_admin_session());
        assert_eq!(list_group_queue(&client, "grp").unwrap().items, original);
        assert_eq!(classify_sync_response(None), SyncOutcome::Unreachable);
        handle.join().unwrap();
    }

    #[test]
    fn operation_id_and_temp_id_formats_and_delete_builders() {
        let op1 = generate_operation_id().unwrap();
        let op2 = generate_operation_id().unwrap();
        assert_eq!(op1.len(), 35); // "OP-" + 32 hex
        assert!(op1.starts_with("OP-"));
        assert!(op1[3..].bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));
        assert_ne!(op1, op2);

        let temp = generate_temp_id("TRX").unwrap();
        assert!(temp.starts_with("TRX-TEMP-"));
        assert_eq!(temp.len(), 17);

        let stamped = stamp_mutation(
            build_add_transaction(json!({"nominal": 10000})),
            Some("grp-1"),
        )
        .unwrap();
        assert_eq!(stamped["groupId"], "grp-1");
        assert_eq!(stamped["operationId"], stamped["dataForm"]["operationId"]);

        assert_eq!(build_delete_member("ANG-1")["id"], "ANG-1");
        assert_eq!(build_delete_category("KAT-1")["id"], "KAT-1");
        assert_eq!(build_delete_transaction("TRX-1")["id"], "TRX-1");
        assert_eq!(build_delete_transaction("TRX-1")["idTransaksi"], "TRX-1");
    }

    #[tokio::test]
    async fn queues_on_503_and_replays_preserving_operation_id_and_group_isolation() {
        let (origin, handle) = spawn_server(vec![
            ("200 OK".into(), r#"{"status":true,"data":{"sessionToken":"adm-1","role":"group_admin","email":"a@b.c","groupId":"grp-1"}}"#.into()),
            ("503 Service Unavailable".into(), r#"{"status":false,"message":"Server sibuk"}"#.into()),
            ("200 OK".into(), r#"{"status":true,"message":"Tersimpan"}"#.into()),
            ("400 Bad Request".into(), r#"{"status":false,"message":"Kategori tidak ditemukan"}"#.into()),
        ]);
        let dir = tempfile::tempdir().unwrap();
        let api = ApiProxy::for_test(&origin).unwrap();
        let queue = OfflineQueue::open(":memory:").unwrap();
        let client = FinkasClient::new(api, Box::new(MemoryVault::default()), queue, dir.path().to_owned());

        assert!(client.login_admin("a@b.c", "secret", "grp-1").await.status);

        // First mutation hits 503 -> gets queued with operationId
        let res = deliver_mutation(&client, "grp-1", build_add_member("Budi", "0812")).await.unwrap();
        assert!(!res.delivered);
        assert!(res.queued);

        // Add a second item that will be permanently rejected (400)
        let rej_payload = stamp_mutation(build_delete_category("KAT-MISSING"), Some("grp-1")).unwrap();
        queue_offline_payload(&client, &rej_payload).unwrap();

        // Add an item for another group to confirm isolation
        let other = stamp_mutation(build_add_member("Lain", ""), Some("grp-2")).unwrap();
        queue_offline_payload(&client, &other).unwrap();

        let snap = list_group_queue(&client, "grp-1").unwrap();
        assert_eq!(snap.items.len(), 2);
        assert_eq!(snap.other_group_count, 1);

        let sync = sync_offline_queue(&client, "grp-1").await.unwrap();
        assert_eq!(sync.success_count, 1);
        assert_eq!(sync.rejected.len(), 1);
        assert_eq!(sync.skipped_other_group, 1);

        let reqs = handle.join().unwrap();
        // Verify replayed request kept the exact same operationId!
        assert_eq!(reqs[1]["operationId"], reqs[2]["operationId"]);
        assert_eq!(reqs[1]["operationId"], res.operation_id);

        // grp-2 item still untouched
        assert_eq!(list_group_queue(&client, "grp-2").unwrap().items.len(), 1);
    }

    #[tokio::test]
    async fn delete_group_queue_item_guards_admin_and_group() {
        let dir = tempfile::tempdir().unwrap();
        let api = ApiProxy::for_test("http://127.0.0.1:0").unwrap();
        let queue = OfflineQueue::open(":memory:").unwrap();
        let client = FinkasClient::new(api, Box::new(MemoryVault::default()), queue, dir.path().to_owned());

        let p = stamp_mutation(build_add_member("Siti", ""), Some("grp-1")).unwrap();
        let id = queue_offline_payload(&client, &p).unwrap();

        // Non-admin cannot delete
        assert!(!delete_group_queue_item(&client, id, "grp-1").unwrap());
        assert_eq!(list_group_queue(&client, "grp-1").unwrap().items.len(), 1);
    }
}
