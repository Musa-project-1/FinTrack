use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::api_proxy::ApiResponse;
use crate::models::{
    now_iso_utc, validate_payment_account, PaymentAccount, MAX_MONTHLY_FEE, MIN_MONTHLY_FEE,
};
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

/// True when a backend response indicates an expired/missing/revoked session.
pub fn is_auth_expired(res: &Value) -> bool {
    if res["unauthorized"].as_bool().unwrap_or(false) {
        return true;
    }
    let status = res["httpStatus"].as_u64().unwrap_or(0);
    if status == 401 || status == 403 {
        return true;
    }
    let msg = res["message"].as_str().unwrap_or_default().to_ascii_lowercase();
    msg.contains("unauthorized")
        || msg.contains("masuk kembali")
        || (msg.contains("sesi")
            && (msg.contains("berakhir")
                || msg.contains("tidak ditemukan")
                || msg.contains("habis")
                || msg.contains("kedaluwarsa")))
        || (msg.contains("token")
            && (msg.contains("expired") || msg.contains("invalid") || msg.contains("tidak valid")))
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
    let msg = res["message"].as_str().unwrap_or_default().to_ascii_lowercase();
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
    if is_auth_expired(res) {
        return SyncOutcome::Unauthorized;
    }
    if res["data"]["duplicate"].as_bool().unwrap_or(false) {
        return SyncOutcome::Duplicate;
    }
    if res["status"].as_bool().unwrap_or(false) {
        return SyncOutcome::Success;
    }
    if is_retryable_server_error(Some(res)) {
        return SyncOutcome::Unreachable;
    }
    SyncOutcome::Rejected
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
}

/// Queue a mutation envelope into SQLite with groupId, action allowlist, and initiatorScope.
pub fn queue_offline_payload(client: &FinkasClient, payload: &Value) -> Result<i64, String> {
    let gid = payload["groupId"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "ID grup aktif belum dipilih untuk antrean offline.".to_owned())?;
    let action = payload["action"]
        .as_str()
        .unwrap_or_default();
    if !is_queueable_action(action) {
        return Err(format!(
            "Aksi \"{}\" tidak diizinkan untuk antrean offline.",
            if action.is_empty() { "unknown" } else { action }
        ));
    }
    let scope = compute_initiator_scope(gid, &client.admin_role(), &client.admin_email());
    let mut clean_payload = payload.clone();
    if let Some(obj) = clean_payload.as_object_mut() {
        obj.insert("groupId".into(), json!(gid));
        obj.insert("action".into(), json!(action));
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
pub fn list_group_queue(client: &FinkasClient, group_id: &str) -> Result<GroupQueueSnapshot, String> {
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

/// Admin-guarded deletion of a single queued item, optionally scoped to `expected_group_id`.
pub fn delete_group_queue_item(
    client: &FinkasClient,
    id: i64,
    expected_group_id: &str,
) -> Result<bool, String> {
    if !client.is_admin_session() {
        return Ok(false);
    }
    let guard = expected_group_id.trim();
    if !guard.is_empty() {
        let snapshot = list_group_queue(client, guard)?;
        if !snapshot.items.iter().any(|item| item["id"].as_i64() == Some(id)) {
            return Ok(false);
        }
    }
    let queue = client.queue.lock().unwrap_or_else(|e| e.into_inner());
    queue.delete_item(id).map_err(|e| e.to_string())?;
    Ok(true)
}

/// Deliver a mutation via `ApiProxy`, stamping `groupId` + 128-bit `operationId` and
/// automatically queueing retryable/offline failures for allowlisted actions.
pub async fn deliver_mutation(
    client: &FinkasClient,
    group_id: &str,
    payload: Value,
) -> Result<MutationDelivery, String> {
    let stamped = stamp_mutation(payload, Some(group_id))?;
    let action = stamped["action"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let gid = stamped["groupId"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let operation_id = stamped["operationId"]
        .as_str()
        .unwrap_or_default()
        .to_owned();

    let resp = client
        .data_request_raw(&action, &gid, stamped.clone(), true, true)
        .await;

    match resp {
        ApiResponse::TransportError => {
            if is_queueable_action(&action) {
                queue_offline_payload(client, &stamped)?;
                return Ok(MutationDelivery {
                    delivered: false,
                    queued: true,
                    operation_id,
                    response: None,
                });
            }
            Ok(MutationDelivery {
                delivered: false,
                queued: false,
                operation_id,
                response: None,
            })
        }
        ApiResponse::Http(body) => {
            let unauthorized = is_auth_expired(&body);
            if !unauthorized && is_retryable_server_error(Some(&body)) && is_queueable_action(&action) {
                queue_offline_payload(client, &stamped)?;
                return Ok(MutationDelivery {
                    delivered: false,
                    queued: true,
                    operation_id,
                    response: Some(body),
                });
            }
            Ok(MutationDelivery {
                delivered: true,
                queued: false,
                operation_id,
                response: Some(body),
            })
        }
    }
}

/// Sequentially replay queued mutations for `group_id` scoped to the current initiator.
pub async fn sync_offline_queue(client: &FinkasClient, group_id: &str) -> Result<SyncReport, String> {
    let replay_group = group_id.trim();
    if replay_group.is_empty() || !client.is_admin_session() {
        return Ok(SyncReport::default());
    }

    let current_scope =
        compute_initiator_scope(replay_group, &client.admin_role(), &client.admin_email());
    let queued = {
        let queue = client.queue.lock().unwrap_or_else(|e| e.into_inner());
        queue.list_items(None).map_err(|e| e.to_string())?
    };

    let mut report = SyncReport::default();

    for item in queued {
        let item_id = match item["id"].as_i64() {
            Some(id) => id,
            None => continue,
        };
        let item_gid = item["payload"]["groupId"]
            .as_str()
            .map(str::trim)
            .unwrap_or_default();
        if item_gid.is_empty() {
            report.skipped_unscoped += 1;
            continue;
        }
        if item_gid != replay_group {
            report.skipped_other_group += 1;
            continue;
        }
        let action = item["payload"]["action"].as_str().unwrap_or_default();
        let item_scope = item["initiatorScope"].as_str().unwrap_or_default();
        if !is_queueable_action(action) || item_scope != current_scope {
            report.skipped_quarantined += 1;
            continue;
        }

        let mut payload_to_send = item["payload"].clone();
        if let Some(obj) = payload_to_send.as_object_mut() {
            obj.remove("queuedAt");
            obj.insert("groupId".into(), json!(replay_group));
        }

        let api_res = client
            .data_request_raw(action, replay_group, payload_to_send, true, true)
            .await;

        let body_opt = match api_res {
            ApiResponse::TransportError => None,
            ApiResponse::Http(b) => Some(b),
        };
        let outcome = classify_sync_response(body_opt.as_ref());

        match outcome {
            SyncOutcome::Unreachable => {
                report.stopped_unreachable = true;
                return Ok(report);
            }
            SyncOutcome::Unauthorized => {
                report.stopped_unauthorized = true;
                return Ok(report);
            }
            SyncOutcome::Success => {
                let queue = client.queue.lock().unwrap_or_else(|e| e.into_inner());
                queue.delete_item(item_id).map_err(|e| e.to_string())?;
                report.success_count += 1;
            }
            SyncOutcome::Duplicate => {
                let queue = client.queue.lock().unwrap_or_else(|e| e.into_inner());
                queue.delete_item(item_id).map_err(|e| e.to_string())?;
                report.duplicate_count += 1;
            }
            SyncOutcome::Rejected => {
                let message = body_opt
                    .as_ref()
                    .and_then(|b| b["message"].as_str())
                    .unwrap_or("Data tidak valid")
                    .to_owned();
                let queue = client.queue.lock().unwrap_or_else(|e| e.into_inner());
                queue.delete_item(item_id).map_err(|e| e.to_string())?;
                report.rejected.push(RejectedItem {
                    id: item_id,
                    action: action.to_owned(),
                    message,
                });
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
    use crate::offline_queue::OfflineQueue;
    use crate::vault::MemoryVault;
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::TcpListener,
        thread,
    };

    fn spawn_server(responses: Vec<(String, String)>) -> (String, thread::JoinHandle<Vec<Value>>) {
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
                    .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:")?.trim().parse().ok())
                    .unwrap_or(0);
                let mut buf = vec![0u8; len];
                reader.read_exact(&mut buf).unwrap();
                bodies.push(serde_json::from_slice(&buf).unwrap());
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
