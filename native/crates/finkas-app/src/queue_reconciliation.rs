use crate::motion_engine::format_rupiah;
use finkas_core::models::{
    normalize_monthly_fee, normalize_payment_account, Anggota, Kategori, LedgerState,
    PaymentAccount, Transaksi,
};
use finkas_core::mutations::is_queueable_action;
use serde_json::Value;
use std::collections::HashSet;

pub(crate) struct ReconciledLedger {
    pub ledger: LedgerState,
    pub pending_count: usize,
    pub rejected_count: usize,
    pub pending_net_delta: i64,
}

pub(crate) fn signed_delta(delta: i64) -> String {
    if delta > 0 {
        format!("+{}", format_rupiah(delta))
    } else {
        format_rupiah(delta)
    }
}

pub(crate) fn owned_item(item: &Value, group: &str, scope: &str) -> bool {
    !scope.is_empty()
        && !group.is_empty()
        && item["initiatorScope"] == scope
        && item["payload"]["groupId"] == group
        && item["payload"]["action"]
            .as_str()
            .is_some_and(is_queueable_action)
}

fn balance(state: &LedgerState) -> Result<i64, String> {
    let mut income = 0_i64;
    let mut expense = 0_i64;
    for t in &state.transaksi {
        let total = match t.tipe_arus.as_str() {
            "Masuk" => &mut income,
            "Keluar" => &mut expense,
            _ => return Err("Arus transaksi tidak valid.".into()),
        };
        if t.nominal < 0 {
            return Err("Nominal negatif.".into());
        }
        *total = total
            .checked_add(t.nominal)
            .ok_or("Total transaksi melampaui batas.")?;
    }
    Ok(income - expense)
}

pub(crate) fn reconcile_pending(
    confirmed: &LedgerState,
    group_id: &str,
    initiator_scope: &str,
    items: &[Value],
) -> Result<ReconciledLedger, String> {
    let mut result = ReconciledLedger {
        ledger: confirmed.clone(),
        pending_count: 0,
        rejected_count: 0,
        pending_net_delta: 0,
    };
    let mut rows: Vec<_> = items
        .iter()
        .filter(|v| owned_item(v, group_id, initiator_scope))
        .collect();
    rows.sort_by_key(|v| v["id"].as_i64());
    for row in rows {
        match row["status"].as_str() {
            Some("rejected") => result.rejected_count += 1,
            Some("pending") => {
                result.pending_count += 1;
                let payload = &row["payload"];
                let Some(queued_at) = row["queuedAt"].as_str().filter(|t| !t.is_empty()) else {
                    continue;
                };
                if payload["operationId"]
                    .as_str()
                    .is_none_or(|id| id.trim().is_empty())
                {
                    continue;
                }
                apply_optimistic_mutation(&mut result.ledger, group_id, payload, None, queued_at);
            }
            _ => {}
        }
    }
    result.pending_net_delta = balance(&result.ledger)?
        .checked_sub(balance(confirmed)?)
        .ok_or("Selisih saldo melampaui batas.")?;
    Ok(result)
}

fn json_str_non_empty<'a>(val: &'a Value, key: &str) -> Option<&'a str> {
    val.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn json_str_or_num(val: &Value, key: &str) -> String {
    match val.get(key) {
        Some(Value::String(s)) => s.trim().to_owned(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn json_i64(val: &Value, key: &str) -> i64 {
    match val.get(key) {
        Some(Value::Number(n)) => n
            .as_i64()
            .or_else(|| {
                n.as_f64()
                    .filter(|v| v.is_finite() && v.fract() == 0.0)
                    .map(|v| v as i64)
            })
            .unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse::<i64>().unwrap_or(0),
        _ => 0,
    }
}

fn tx_from_form(
    form: &Value,
    id_transaksi: String,
    group_id: &str,
    operation_id: &str,
    now_iso: &str,
) -> Transaksi {
    Transaksi {
        id_transaksi,
        timestamp: json_str_non_empty(form, "timestamp")
            .unwrap_or(now_iso)
            .to_owned(),
        tipe_arus: json_str_non_empty(form, "tipeArus")
            .unwrap_or("Masuk")
            .to_owned(),
        id_kategori: json_str_or_num(form, "idKategori"),
        id_anggota: json_str_non_empty(form, "idAnggota")
            .unwrap_or("-")
            .to_owned(),
        bulan_iuran: json_str_or_num(form, "bulanIuran"),
        tahun_iuran: json_str_or_num(form, "tahunIuran"),
        nominal: json_i64(form, "nominal"),
        keterangan: json_str_or_num(form, "keterangan"),
        group_id: group_id.to_owned(),
        operation_id: operation_id.to_owned(),
        bukti: None,
    }
}

/// Apply a confirmed or offline-queued mutation directly to a cloned `LedgerState`
/// so KPI totals, History, Dues Matrix, Stats, and Master lists update with zero roundtrip delay.
pub fn apply_optimistic_mutation(
    ledger: &mut LedgerState,
    group_id: &str,
    payload: &Value,
    response_body: Option<&Value>,
    now_iso: &str,
) -> bool {
    let Some(action) = payload.get("action").and_then(Value::as_str) else {
        return false;
    };
    let is_offline = response_body.is_none();
    let op_id = payload
        .get("operationId")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let op_tag = op_id;
    let data = response_body.and_then(|b| b.get("data"));

    match action {
        "tambahTransaksi" => {
            let Some(form) = payload.get("dataForm").filter(|v| v.is_object()) else {
                return false;
            };
            let id = data
                .and_then(|d| {
                    json_str_non_empty(d, "ID_Transaksi")
                        .or_else(|| json_str_non_empty(d, "idTransaksi"))
                })
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    if is_offline {
                        format!("TRX-TEMP-{op_tag}")
                    } else {
                        format!("TRX-OPT-{op_tag}")
                    }
                });
            if ledger
                .transaksi
                .iter()
                .any(|t| t.id_transaksi == id || (!op_id.is_empty() && t.operation_id == op_id))
            {
                return false;
            }
            ledger
                .transaksi
                .push(tx_from_form(form, id, group_id, op_id, now_iso));
            true
        }
        "tambahTransaksiMassal" => {
            let Some(list) = payload.get("listTrx").and_then(Value::as_array) else {
                return false;
            };
            let skipped: HashSet<&str> = data
                .and_then(|d| d.get("skipped"))
                .and_then(Value::as_array)
                .map(|arr| arr.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            let returned_ids: Vec<Option<&str>> = data
                .and_then(|d| {
                    if let Some(rows) = d
                        .get("rows")
                        .and_then(Value::as_array)
                        .filter(|arr| !arr.is_empty())
                    {
                        return Some(
                            rows.iter()
                                .map(|r| {
                                    json_str_non_empty(r, "ID_Transaksi")
                                        .or_else(|| json_str_non_empty(r, "idTransaksi"))
                                })
                                .collect(),
                        );
                    }
                    d.get("ids")
                        .or_else(|| d.get("idTransaksi"))
                        .or_else(|| d.get("insertedIds"))
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .map(|v| v.as_str().map(str::trim).filter(|s| !s.is_empty()))
                                .collect()
                        })
                })
                .unwrap_or_default();
            let mut mutated = false;
            let mut id_cursor = 0usize;
            for item in list {
                if !item.is_object() {
                    continue;
                }
                let member_id = item
                    .get("idAnggota")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or_default();
                if !member_id.is_empty() && skipped.contains(member_id) {
                    continue;
                }
                let row_op = format!("{op_id}-{id_cursor}");
                let id = returned_ids
                    .get(id_cursor)
                    .copied()
                    .flatten()
                    .map(str::to_owned)
                    .unwrap_or_else(|| {
                        if is_offline {
                            format!("TRX-TEMP-{row_op}")
                        } else {
                            format!("TRX-OPT-{row_op}")
                        }
                    });
                id_cursor += 1;
                if ledger.transaksi.iter().any(|t| {
                    t.id_transaksi == id || (!op_id.is_empty() && t.operation_id == row_op)
                }) {
                    continue;
                }
                ledger
                    .transaksi
                    .push(tx_from_form(item, id, group_id, &row_op, now_iso));
                mutated = true;
            }
            mutated
        }
        "editTransaksi" => {
            let Some(form) = payload.get("dataForm").filter(|v| v.is_object()) else {
                return false;
            };
            let target_id = json_str_non_empty(payload, "idTransaksi")
                .or_else(|| json_str_non_empty(payload, "idTarget"))
                .unwrap_or_default();
            if target_id.is_empty() {
                return false;
            }
            let Some(tx) = ledger
                .transaksi
                .iter_mut()
                .find(|t| t.id_transaksi == target_id)
            else {
                return false;
            };
            if let Some(v) = json_str_non_empty(form, "tipeArus") {
                tx.tipe_arus = v.to_owned();
            }
            if form.get("idKategori").is_some() {
                tx.id_kategori = json_str_or_num(form, "idKategori");
            }
            if form.get("idAnggota").is_some() {
                tx.id_anggota = json_str_non_empty(form, "idAnggota")
                    .unwrap_or("-")
                    .to_owned();
            }
            if form.get("bulanIuran").is_some() {
                tx.bulan_iuran = json_str_or_num(form, "bulanIuran");
            }
            if form.get("tahunIuran").is_some() {
                tx.tahun_iuran = json_str_or_num(form, "tahunIuran");
            }
            if form.get("nominal").is_some() {
                tx.nominal = json_i64(form, "nominal");
            }
            if form.get("keterangan").is_some() {
                tx.keterangan = json_str_or_num(form, "keterangan");
            }
            if let Some(ts) = json_str_non_empty(form, "timestamp") {
                tx.timestamp = ts.to_owned();
            }
            if let Some(new_id) = data.and_then(|d| {
                json_str_non_empty(d, "idTransaksi")
                    .or_else(|| json_str_non_empty(d, "ID_Transaksi"))
            }) {
                tx.id_transaksi = new_id.to_owned();
            }
            true
        }
        "hapusTransaksi" => {
            let target_id = json_str_non_empty(payload, "idTransaksi")
                .or_else(|| json_str_non_empty(payload, "id"))
                .unwrap_or_default();
            if target_id.is_empty() {
                return false;
            }
            let before = ledger.transaksi.len();
            ledger.transaksi.retain(|t| t.id_transaksi != target_id);
            ledger.transaksi.len() != before
        }
        "tambahAnggota" => {
            let id = data
                .and_then(|d| {
                    json_str_non_empty(d, "ID_Anggota")
                        .or_else(|| json_str_non_empty(d, "idAnggota"))
                })
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    if is_offline {
                        format!("ANG-TEMP-{op_tag}")
                    } else {
                        format!("ANG-OPT-{op_tag}")
                    }
                });
            if ledger.anggota.iter().any(|a| a.id_anggota == id) {
                return false;
            }
            ledger.anggota.push(Anggota {
                id_anggota: id,
                nama_anggota: json_str_or_num(payload, "nama"),
                nomor_wa: json_str_or_num(payload, "noWa"),
                status_aktif: "Aktif".to_owned(),
                tanggal_gabung: now_iso.to_owned(),
                group_id: group_id.to_owned(),
            });
            true
        }
        "updateStatusAnggota" => {
            let Some(target_id) = json_str_non_empty(payload, "idAnggota") else {
                return false;
            };
            let Some(mem) = ledger
                .anggota
                .iter_mut()
                .find(|a| a.id_anggota == target_id)
            else {
                return false;
            };
            let mut mutated = false;
            if let Some(st) = json_str_non_empty(payload, "statusAktif") {
                mem.status_aktif = st.to_owned();
                mutated = true;
            }
            if let Some(nama) = payload.get("nama").and_then(Value::as_str) {
                mem.nama_anggota = nama.trim().to_owned();
                mutated = true;
            }
            if let Some(wa) = payload.get("noWa").and_then(Value::as_str) {
                mem.nomor_wa = wa.trim().to_owned();
                mutated = true;
            }
            mutated
        }
        "hapusAnggota" => {
            let target_id = json_str_non_empty(payload, "id")
                .or_else(|| json_str_non_empty(payload, "idAnggota"))
                .unwrap_or_default();
            if target_id.is_empty() {
                return false;
            }
            let before = ledger.anggota.len();
            ledger.anggota.retain(|a| a.id_anggota != target_id);
            ledger.anggota.len() != before
        }
        "tambahKategori" => {
            let id = data
                .and_then(|d| {
                    json_str_non_empty(d, "ID_Kategori")
                        .or_else(|| json_str_non_empty(d, "idKategori"))
                })
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    if is_offline {
                        format!("KAT-TEMP-{op_tag}")
                    } else {
                        format!("KAT-OPT-{op_tag}")
                    }
                });
            if ledger.kategori.iter().any(|k| k.id_kategori == id) {
                return false;
            }
            ledger.kategori.push(Kategori {
                id_kategori: id,
                nama_kategori: json_str_or_num(payload, "nama"),
                tipe: json_str_non_empty(payload, "tipe")
                    .unwrap_or("Masuk")
                    .to_owned(),
                group_id: group_id.to_owned(),
            });
            true
        }
        "hapusKategori" => {
            let target_id = json_str_non_empty(payload, "id")
                .or_else(|| json_str_non_empty(payload, "idKategori"))
                .unwrap_or_default();
            if target_id.is_empty() {
                return false;
            }
            let before = ledger.kategori.len();
            ledger.kategori.retain(|k| k.id_kategori != target_id);
            ledger.kategori.len() != before
        }
        "setMonthlyFee" => {
            let raw = json_i64(payload, "monthlyFee");
            if raw <= 0 {
                return false;
            }
            let normalized = normalize_monthly_fee(raw);
            if ledger.monthly_fee == normalized {
                return false;
            }
            ledger.monthly_fee = normalized;
            true
        }
        "setKasStart" => {
            let Some(val) = payload.get("kasStart").and_then(Value::as_str) else {
                return false;
            };
            ledger.kas_start = val.trim().to_owned();
            true
        }
        "addSkippedMonth" => {
            let Some(m) = json_str_non_empty(payload, "month") else {
                return false;
            };
            if ledger.skipped_months.iter().any(|existing| existing == m) {
                return false;
            }
            ledger.skipped_months.push(m.to_owned());
            true
        }
        "removeSkippedMonth" => {
            let Some(m) = json_str_non_empty(payload, "month") else {
                return false;
            };
            let before = ledger.skipped_months.len();
            ledger.skipped_months.retain(|existing| existing != m);
            ledger.skipped_months.len() != before
        }
        "setPaymentAccount" => {
            let Some(raw) = payload.get("paymentAccount") else {
                return false;
            };
            let Ok(acct) = serde_json::from_value::<PaymentAccount>(raw.clone()) else {
                return false;
            };
            ledger.payment_account = Some(normalize_payment_account(&acct));
            true
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn queued(id: i64, mut payload: Value) -> Value {
        payload["groupId"] = json!("grp");
        payload["operationId"] = json!(format!("OP-0123456789-{id}"));
        json!({"id":id,"queuedAt":"2026-12-01T07:00:00Z","status":"pending","initiatorScope":"owner","payload":payload})
    }

    fn add(id: i64, amount: i64) -> Value {
        queued(
            id,
            json!({"action":"tambahTransaksi","dataForm":{"nominal":amount,"tipeArus":"Masuk"}}),
        )
    }

    #[test]
    fn rebuilds_in_id_order_and_calculates_exact_signed_change() {
        let mut confirmed = LedgerState::default();
        for (id, amount) in [("a", 10000), ("b", 5000)] {
            confirmed.transaksi.push(Transaksi {
                id_transaksi: id.into(),
                tipe_arus: "Masuk".into(),
                nominal: amount,
                ..Default::default()
            });
        }
        let rows = [
            queued(5, json!({"action":"hapusTransaksi","idTransaksi":"b"})),
            queued(
                4,
                json!({"action":"editTransaksi","idTransaksi":"a","dataForm":{"tipeArus":"Keluar","nominal":8000}}),
            ),
            queued(
                3,
                json!({"action":"editTransaksi","idTransaksi":"a","dataForm":{"nominal":100}}),
            ),
            queued(
                2,
                json!({"action":"tambahTransaksiMassal","listTrx":[{"nominal":2000},{"nominal":3000}]}),
            ),
            add(1, 4000),
        ];
        let result = reconcile_pending(&confirmed, "grp", "owner", &rows).unwrap();
        assert_eq!(result.pending_count, 5);
        assert_eq!(result.pending_net_delta, -14000);
        assert_eq!(signed_delta(result.pending_net_delta), "−Rp 14.000");
        assert_eq!(signed_delta(2000), "+Rp 2.000");
        assert_eq!(signed_delta(0), "Rp 0");
        assert_eq!(confirmed.transaksi.len(), 2);
        assert_eq!(confirmed.transaksi[0].nominal, 10000);
        let t = &result.ledger.transaksi[1];
        assert_eq!(t.id_transaksi, "TRX-TEMP-OP-0123456789-1");
        assert_eq!(t.timestamp, "2026-12-01T07:00:00Z");
        let rebuilt = reconcile_pending(&confirmed, "grp", "owner", &rows).unwrap();
        assert_eq!(result.ledger.transaksi, rebuilt.ledger.transaksi);
    }

    #[test]
    fn deduplicates_confirmed_single_and_partial_bulk_by_full_operation_id() {
        let mut confirmed = LedgerState::default();
        let single = add(1, 500);
        let bulk = queued(
            2,
            json!({"action":"tambahTransaksiMassal","listTrx":[{"nominal":2000},{"nominal":3000}]}),
        );
        for (id, amt) in [("OP-0123456789-1", 500), ("OP-0123456789-2-0", 2000)] {
            confirmed.transaksi.push(Transaksi {
                id_transaksi: format!("server-{id}"),
                operation_id: id.into(),
                tipe_arus: "Masuk".into(),
                nominal: amt,
                ..Default::default()
            });
        }
        let result =
            reconcile_pending(&confirmed, "grp", "owner", &[single, bulk, add(3, 600)]).unwrap();
        assert_eq!(result.pending_net_delta, 3600);
        assert_eq!(result.ledger.transaksi.len(), 4);
        assert_eq!(result.ledger.transaksi[2].operation_id, "OP-0123456789-2-1");
    }

    #[test]
    fn excludes_rejected_quarantined_and_viewer_rows() {
        let mut rows = [add(1, 10), add(2, 20), add(3, 30), add(4, 40), add(5, 50)];
        rows[0]["status"] = json!("rejected");
        rows[1]["initiatorScope"] = json!("other");
        rows[2]["payload"]["groupId"] = json!("other");
        rows[3]["payload"]["action"] = json!("notAllowed");
        rows[4]["status"] = json!("unknown");
        let result = reconcile_pending(&LedgerState::default(), "grp", "owner", &rows).unwrap();
        assert_eq!(
            (
                result.pending_count,
                result.rejected_count,
                result.pending_net_delta
            ),
            (0, 1, 0)
        );
        assert!(result.ledger.transaksi.is_empty());
        assert_eq!(
            reconcile_pending(&LedgerState::default(), "grp", "", &[add(6, 99)])
                .unwrap()
                .pending_count,
            0
        );
    }

    #[test]
    fn refuses_overflow_in_pending_totals() {
        assert!(reconcile_pending(
            &LedgerState::default(),
            "grp",
            "owner",
            &[add(1, i64::MAX), add(2, 1)]
        )
        .is_err());
    }
}
