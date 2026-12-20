use std::collections::{HashMap, HashSet};

use chrono::{DateTime, FixedOffset, Utc};
use finkas_core::accounting::{build_monthly_cash_report, parse_jakarta_timestamp};
use finkas_core::dues::{member_total_contribution, DuesLedger, DuesStatus};
use finkas_core::models::{
    format_rp_compact, is_unsynced_temp_id, Anggota, AuditEntry, Kategori, LedgerState, Transaksi,
    DEFAULT_MONTHLY_FEE, NAMA_BULAN, NAMA_BULAN_SINGKAT,
};
use finkas_core::stats::StatsSummary;
use serde_json::{json, Value};

use crate::motion_engine::format_rupiah;
use crate::platform::MAX_SNAPSHOT_BYTES;

/// True-minus formatter matching Finkas neutral-outflow rule (`−Rp ...`, U+2212).
pub fn format_rp_signed(amount: i64, is_outflow: bool) -> String {
    if is_outflow {
        format_rupiah(-amount.abs())
    } else {
        format_rupiah(amount.abs())
    }
}

/// Format Rupiah according to the user's Lengkap / Ringkas preference while preserving
/// true minus `−` (`U+2212`) for negative values.
pub fn format_rp_mode(amount: i64, compact: bool) -> String {
    if !compact {
        return format_rupiah(amount);
    }
    if amount.unsigned_abs() < 1_000_000 {
        return format_rupiah(amount);
    }
    let raw = format_rp_compact(amount);
    if let Some(rest) = raw.strip_prefix('-') {
        format!("\u{2212}Rp {rest}")
    } else {
        format!("Rp {raw}")
    }
}

pub fn format_rp_i128(amount: i128) -> String {
    let clamped = amount.clamp(i64::MIN as i128, i64::MAX as i128) as i64;
    format_rupiah(clamped)
}

pub fn compute_totals(state: &LedgerState) -> (i64, i64, i64) {
    let mut masuk = 0i64;
    let mut keluar = 0i64;
    for t in &state.transaksi {
        match t.tipe_arus.as_str() {
            "Masuk" => masuk += t.nominal,
            "Keluar" => keluar += t.nominal,
            _ => {}
        }
    }
    (masuk - keluar, masuk, keluar)
}

/// Preserves checked member IDs even when search/filter temporarily hides rows.
#[derive(Debug, Clone, Default)]
pub struct BulkSelection {
    selected: HashSet<String>,
}

impl BulkSelection {
    pub fn toggle(&mut self, member_id: &str) -> bool {
        if self.selected.contains(member_id) {
            self.selected.remove(member_id);
            false
        } else {
            self.selected.insert(member_id.to_owned());
            true
        }
    }

    pub fn set(&mut self, member_id: &str, checked: bool) {
        if checked {
            self.selected.insert(member_id.to_owned());
        } else {
            self.selected.remove(member_id);
        }
    }

    pub fn contains(&self, member_id: &str) -> bool {
        self.selected.contains(member_id)
    }

    pub fn select_all(&mut self, member_ids: impl IntoIterator<Item = String>) {
        for id in member_ids {
            self.selected.insert(id);
        }
    }

    pub fn clear(&mut self) {
        self.selected.clear();
    }

    pub fn retain_valid(&mut self, valid_ids: &HashSet<String>) {
        self.selected.retain(|id| valid_ids.contains(id));
    }

    pub fn ids_sorted(&self) -> Vec<String> {
        let mut out: Vec<String> = self.selected.iter().cloned().collect();
        out.sort();
        out
    }

    pub fn len(&self) -> usize {
        self.selected.len()
    }

    pub fn is_empty(&self) -> bool {
        self.selected.is_empty()
    }
}

#[derive(Debug, Clone)]
pub struct DuesRowData {
    pub member_id: String,
    pub member_name: String,
    pub nomor_wa: String,
    pub arrears_text: String,
    pub arrears_raw: i64,
    pub paid_total_text: String,
    pub expected_total_text: String,
    pub unpaid_months: i32,
    pub partial_months: i32,
    pub checked: bool,
    pub cells: Vec<DuesCellData>,
}

#[derive(Debug, Clone)]
pub struct DuesCellData {
    pub member_id: String,
    pub month_index: i32,
    pub year: i32,
    /// 0 = exempt, 1 = paid, 2 = partial, 3 = unpaid
    pub status_code: i32,
    pub label: String,
    pub tooltip: String,
    pub is_future_or_skipped: bool,
}

#[derive(Debug, Clone)]
pub struct DuesViewPayload {
    pub year: i32,
    pub rows: Vec<DuesRowData>,
    pub active_count: i32,
    pub paid_up_count: i32,
    pub unpaid_member_count: i32,
    pub total_arrears_text: String,
    pub skipped_note: String,
}

pub fn build_dues_view(
    state: &LedgerState,
    year: i32,
    search: &str,
    filter_mode: i32, // 0 = Semua, 1 = Menunggak, 2 = Lunas
    selection: &BulkSelection,
    now_utc: DateTime<Utc>,
) -> DuesViewPayload {
    let ledger = DuesLedger::compute(state, now_utc, Some(year), DEFAULT_MONTHLY_FEE)
        .expect("default monthly fee valid");
    let query = search.trim().to_lowercase();

    let mut rows = Vec::new();
    let mut paid_up_count = 0i32;

    for m in &ledger.members {
        if m.arrears == 0 {
            paid_up_count += 1;
        }
        if filter_mode == 1 && m.arrears == 0 {
            continue;
        }
        if filter_mode == 2 && m.arrears > 0 {
            continue;
        }
        if !query.is_empty() && !m.member_name.to_lowercase().contains(&query) {
            continue;
        }

        let mut cells = Vec::with_capacity(12);
        for dm in &m.months {
            let status_code = match dm.status {
                DuesStatus::Exempt => 0,
                DuesStatus::Paid => 1,
                DuesStatus::Partial => 2,
                DuesStatus::Unpaid => 3,
            };
            let label = match dm.status {
                DuesStatus::Exempt => {
                    if dm.skipped {
                        "−"
                    } else {
                        "·"
                    }
                }
                DuesStatus::Paid => "✓",
                DuesStatus::Partial => "~",
                DuesStatus::Unpaid => "×",
            };
            let tooltip = if dm.skipped {
                format!("{} {year}: Libur kas", NAMA_BULAN[dm.month_index])
            } else if !dm.owed {
                format!("{} {year}: Belum ditagih", NAMA_BULAN[dm.month_index])
            } else {
                format!(
                    "{} {year}: {} ({})",
                    NAMA_BULAN[dm.month_index],
                    dm.status.label(),
                    format_rupiah(dm.paid)
                )
            };
            cells.push(DuesCellData {
                member_id: m.member_id.clone(),
                month_index: dm.month_index as i32,
                year: dm.year,
                status_code,
                label: label.to_owned(),
                tooltip,
                is_future_or_skipped: !dm.owed,
            });
        }

        rows.push(DuesRowData {
            checked: selection.contains(&m.member_id),
            member_id: m.member_id.clone(),
            member_name: m.member_name.clone(),
            nomor_wa: m.nomor_wa.clone(),
            arrears_text: if m.arrears > 0 {
                format_rupiah(m.arrears)
            } else {
                "Lunas".to_owned()
            },
            arrears_raw: m.arrears,
            paid_total_text: format_rupiah(m.paid_total),
            expected_total_text: format_rupiah(m.expected_total),
            unpaid_months: m.unpaid_months as i32,
            partial_months: m.partial_months as i32,
            cells,
        });
    }

    let suffix = format!("-{year}");
    let skipped_names: Vec<&str> = state
        .skipped_months
        .iter()
        .filter(|k| k.ends_with(&suffix))
        .filter_map(|k| {
            let mm = k.split_once('-')?.0.parse::<usize>().ok()?;
            (1..=12).contains(&mm).then(|| NAMA_BULAN_SINGKAT[mm - 1])
        })
        .collect();
    let skipped_note = if skipped_names.is_empty() {
        String::new()
    } else {
        format!("Libur kas {year}: {}", skipped_names.join(", "))
    };

    DuesViewPayload {
        year,
        active_count: ledger.members.len() as i32,
        paid_up_count,
        unpaid_member_count: ledger.unpaid_count as i32,
        total_arrears_text: format_rupiah(ledger.arrears),
        skipped_note,
        rows,
    }
}

#[derive(Debug, Clone)]
pub struct HistoryRowData {
    pub id_transaksi: String,
    pub date_text: String,
    pub kategori_name: String,
    pub anggota_name: String,
    pub keterangan: String,
    pub period_text: String,
    pub amount_text: String,
    pub is_income: bool,
    pub is_pending: bool,
    pub has_attachment: bool,
    pub attachment_name: String,
}

pub fn filter_history(
    state: &LedgerState,
    search: &str,
    flow_filter: i32, // 0 = Semua, 1 = Masuk, 2 = Keluar
    category_id: &str,
) -> (Vec<Transaksi>, Vec<HistoryRowData>) {
    let kat_map: HashMap<&str, &str> = state
        .kategori
        .iter()
        .map(|k| (k.id_kategori.as_str(), k.nama_kategori.as_str()))
        .collect();
    let ang_map: HashMap<&str, &str> = state
        .anggota
        .iter()
        .map(|a| (a.id_anggota.as_str(), a.nama_anggota.as_str()))
        .collect();
    let q = search.trim().to_lowercase();
    let cat_filter = category_id.trim();

    let mut matched: Vec<(i64, &Transaksi, String)> = Vec::new();
    for t in &state.transaksi {
        if flow_filter == 1 && t.tipe_arus != "Masuk" {
            continue;
        }
        if flow_filter == 2 && t.tipe_arus != "Keluar" {
            continue;
        }
        if !cat_filter.is_empty() && t.id_kategori != cat_filter {
            continue;
        }
        let kat_name = kat_map
            .get(t.id_kategori.as_str())
            .copied()
            .filter(|s| !s.is_empty())
            .unwrap_or("Umum");
        let ang_name = if t.id_anggota.is_empty() || t.id_anggota == "-" {
            ""
        } else {
            ang_map
                .get(t.id_anggota.as_str())
                .copied()
                .unwrap_or("")
        };
        if !q.is_empty() {
            let hay = format!(
                "{} {} {} {} {} {}",
                t.id_transaksi, t.keterangan, kat_name, ang_name, t.bulan_iuran, t.tahun_iuran
            )
            .to_lowercase();
            if !hay.contains(&q) {
                continue;
            }
        }
        let parsed = parse_jakarta_timestamp(&json!(t.timestamp));
        let epoch = parsed.as_ref().map(|p| p.epoch_ms).unwrap_or(0);
        let date_str = parsed
            .map(|p| p.full_str)
            .unwrap_or_else(|| t.timestamp.clone());
        matched.push((epoch, t, date_str));
    }

    // Newest first
    matched.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.id_transaksi.cmp(&a.1.id_transaksi)));

    let mut raw_rows = Vec::with_capacity(matched.len());
    let mut ui_rows = Vec::with_capacity(matched.len());
    for (_, t, date_str) in matched {
        let is_income = t.tipe_arus == "Masuk";
        let kat_name = kat_map
            .get(t.id_kategori.as_str())
            .copied()
            .filter(|s| !s.is_empty())
            .unwrap_or("Umum")
            .to_owned();
        let ang_name = if t.id_anggota.is_empty() || t.id_anggota == "-" {
            String::new()
        } else {
            ang_map
                .get(t.id_anggota.as_str())
                .copied()
                .unwrap_or("")
                .to_owned()
        };
        let period_text = if !t.bulan_iuran.is_empty() && t.bulan_iuran != "-" {
            format!("{} {}", t.bulan_iuran, t.tahun_iuran)
        } else {
            String::new()
        };
        let has_attachment = t.bukti.is_some();
        let attachment_name = t
            .bukti
            .as_ref()
            .map(|b| b.name.clone())
            .unwrap_or_default();

        raw_rows.push(t.clone());
        ui_rows.push(HistoryRowData {
            id_transaksi: t.id_transaksi.clone(),
            date_text: date_str,
            kategori_name: kat_name,
            anggota_name: ang_name,
            keterangan: if t.keterangan.is_empty() {
                "Tanpa keterangan".to_owned()
            } else {
                t.keterangan.clone()
            },
            period_text,
            amount_text: if is_income {
                format!("+{}", format_rupiah(t.nominal))
            } else {
                format_rp_signed(t.nominal, true)
            },
            is_income,
            is_pending: is_unsynced_temp_id(&t.id_transaksi),
            has_attachment,
            attachment_name,
        });
    }
    (raw_rows, ui_rows)
}

#[derive(Debug, Clone)]
pub struct StatsBarData {
    pub short_name: String,
    pub label: String,
    pub inflow_ratio: f32,
    pub outflow_ratio: f32,
    pub running_ratio: f32,
    pub inflow_text: String,
    pub outflow_text: String,
    pub running_text: String,
}

#[derive(Debug, Clone)]
pub struct StatsBreakdownData {
    pub label: String,
    pub amount_text: String,
    pub percent: i32,
    pub is_compliance: bool,
}

#[derive(Debug, Clone)]
pub struct StatsViewPayload {
    pub year: i32,
    pub compliance_pct: i32,
    pub total_in_text: String,
    pub total_out_text: String,
    pub ending_balance_text: String,
    pub bars: Vec<StatsBarData>,
    pub breakdown: Vec<StatsBreakdownData>,
}

pub fn build_stats_view(
    state: &LedgerState,
    year: i32,
    now_utc: DateTime<Utc>,
) -> StatsViewPayload {
    let summary = StatsSummary::compute(state, year, now_utc);
    let ceil = summary.max_bar_ceiling.max(1) as f32;
    let run_span = (summary.max_running - summary.min_running).max(1) as f32;

    let mut total_in = 0i64;
    let mut total_out = 0i64;
    let bars = summary
        .months
        .iter()
        .map(|m| {
            total_in += m.inflow;
            total_out += m.outflow;
            StatsBarData {
                short_name: m.short_name.clone(),
                label: m.label.clone(),
                inflow_ratio: (m.inflow as f32 / ceil).clamp(0.0, 1.0),
                outflow_ratio: (m.outflow as f32 / ceil).clamp(0.0, 1.0),
                running_ratio: ((m.running_balance - summary.min_running) as f32 / run_span)
                    .clamp(0.0, 1.0),
                inflow_text: format_rupiah(m.inflow),
                outflow_text: format_rp_signed(m.outflow, true),
                running_text: format_rupiah(m.running_balance),
            }
        })
        .collect();

    let ending_balance = summary.months.last().map(|m| m.running_balance).unwrap_or(0);
    let breakdown = summary
        .breakdown
        .iter()
        .map(|b| StatsBreakdownData {
            label: b.label.clone(),
            amount_text: if b.is_compliance {
                format_rupiah(b.amount)
            } else {
                format_rp_signed(b.amount, true)
            },
            percent: b.percent.clamp(0, 100) as i32,
            is_compliance: b.is_compliance,
        })
        .collect();

    StatsViewPayload {
        year,
        compliance_pct: summary.compliance_pct.clamp(0, 100) as i32,
        total_in_text: format_rupiah(total_in),
        total_out_text: format_rp_signed(total_out, true),
        ending_balance_text: format_rupiah(ending_balance),
        bars,
        breakdown,
    }
}

#[derive(Debug, Clone)]
pub struct CashReportRowData {
    pub no: i32,
    pub date_text: String,
    pub time_text: String,
    pub id_transaksi: String,
    pub kategori_name: String,
    pub anggota_name: String,
    pub keterangan: String,
    pub inflow_text: String,
    pub outflow_text: String,
    pub balance_text: String,
}

#[derive(Debug, Clone)]
pub struct CashReportViewPayload {
    pub month_key: String,
    pub month_label: String,
    pub opening_text: String,
    pub income_text: String,
    pub expense_text: String,
    pub net_change_text: String,
    pub closing_text: String,
    pub has_errors: bool,
    pub invalid_count: i32,
    pub error_summary: String,
    pub rows: Vec<CashReportRowData>,
}

pub fn ledger_to_report_value(state: &LedgerState) -> serde_json::Value {
    json!({
        "anggota": state.anggota,
        "kategori": state.kategori,
        "transaksi": state.transaksi,
    })
}

pub fn build_cash_report_view(state: &LedgerState, month_key: &str) -> CashReportViewPayload {
    let val = ledger_to_report_value(state);
    let label = format_month_key_label(month_key);
    let Ok(report) = build_monthly_cash_report(&val, month_key) else {
        return CashReportViewPayload {
            month_key: month_key.to_owned(),
            month_label: label,
            opening_text: format_rupiah(0),
            income_text: format_rupiah(0),
            expense_text: format_rp_signed(0, true),
            net_change_text: format_rupiah(0),
            closing_text: format_rupiah(0),
            has_errors: true,
            invalid_count: 0,
            error_summary: "Periode laporan tidak valid.".to_owned(),
            rows: Vec::new(),
        };
    };

    let rows = report
        .details
        .iter()
        .enumerate()
        .map(|(idx, d)| CashReportRowData {
            no: (idx + 1) as i32,
            date_text: d.date_str.clone(),
            time_text: d.time_str.clone(),
            id_transaksi: d.id.to_owned(),
            kategori_name: d.kategori_nama.to_owned(),
            anggota_name: if d.anggota_nama == "-" {
                String::new()
            } else {
                d.anggota_nama.to_owned()
            },
            keterangan: d.keterangan.to_owned(),
            inflow_text: if d.flow == "Masuk" {
                format_rupiah(d.nominal)
            } else {
                "—".to_owned()
            },
            outflow_text: if d.flow == "Keluar" {
                format_rp_signed(d.nominal, true)
            } else {
                "—".to_owned()
            },
            balance_text: format_rp_i128(d.balance),
        })
        .collect();

    let error_summary = if report.has_errors {
        format!(
            "{} transaksi invalid ditemukan. Cetak & ekspor CSV diblokir demi integritas pembukuan.",
            report.invalid_transactions.len()
        )
    } else {
        String::new()
    };

    CashReportViewPayload {
        month_key: report.month,
        month_label: label,
        opening_text: format_rp_i128(report.opening_balance),
        income_text: format_rp_i128(report.income),
        expense_text: format_rp_signed(
            report.expense.clamp(i64::MIN as i128, i64::MAX as i128) as i64,
            true,
        ),
        net_change_text: format_rp_i128(report.net_change),
        closing_text: format_rp_i128(report.closing_balance),
        has_errors: report.has_errors,
        invalid_count: report.invalid_transactions.len() as i32,
        error_summary,
        rows,
    }
}

pub fn format_month_key_label(month_key: &str) -> String {
    if let Some((y, m)) = month_key.split_once('-') {
        if let Ok(idx) = m.parse::<usize>() {
            if (1..=12).contains(&idx) {
                return format!("{} {y}", NAMA_BULAN[idx - 1]);
            }
        }
    }
    month_key.to_owned()
}

pub fn step_month_key(month_key: &str, delta: i32) -> String {
    let (year, month) = month_key
        .split_once('-')
        .and_then(|(y, m)| Some((y.parse::<i32>().ok()?, m.parse::<i32>().ok()?)))
        .unwrap_or((2026, 12));
    let total = year * 12 + (month - 1) + delta;
    let new_year = total.div_euclid(12).clamp(2000, 2100);
    let new_month = total.rem_euclid(12) + 1;
    format!("{new_year:04}-{new_month:02}")
}

pub fn member_summary_payload(
    state: &LedgerState,
    member_id: &str,
    year: i32,
    now_utc: DateTime<Utc>,
) -> Option<(String, String, String, String, String, i32)> {
    let member: &Anggota = state.anggota.iter().find(|a| a.id_anggota == member_id)?;
    let ledger = DuesLedger::compute(state, now_utc, Some(year), DEFAULT_MONTHLY_FEE).ok()?;
    let summary = ledger.members.iter().find(|m| m.member_id == member_id);
    let lifetime = member_total_contribution(&state.transaksi, member_id);
    let arrears = summary.map(|s| s.arrears).unwrap_or(0);
    let paid_year = summary.map(|s| s.paid_total).unwrap_or(0);
    let unpaid_months = summary.map(|s| s.unpaid_months as i32).unwrap_or(0);
    Some((
        member.nama_anggota.clone(),
        member.nomor_wa.clone(),
        format_rupiah(lifetime),
        format_rupiah(paid_year),
        if arrears > 0 {
            format_rupiah(arrears)
        } else {
            "Lunas".to_owned()
        },
        unpaid_months,
    ))
}

pub fn find_default_dues_category_id(kategori: &[Kategori]) -> String {
    kategori
        .iter()
        .find(|k| {
            k.tipe == "Masuk" && k.nama_kategori.to_ascii_lowercase().contains("iuran")
        })
        .or_else(|| kategori.iter().find(|k| k.tipe == "Masuk"))
        .map(|k| k.id_kategori.clone())
        .unwrap_or_default()
}

/// Command Palette item for fuzzy search (`Ctrl+K`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaletteEntry {
    pub id: String,
    /// `nav`, `action`, `member`, `trx`, `group`
    pub kind: String,
    pub title: String,
    pub subtitle: String,
    pub icon: String,
}

/// Score a fuzzy subsequence query against a target string.
/// Returns `None` when the query characters do not appear in order.
pub fn fuzzy_score(query: &str, target: &str) -> Option<i32> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Some(0);
    }
    let t = target.to_lowercase();
    if let Some(pos) = t.find(&q) {
        let boundary_bonus = if pos == 0 { 40 } else { 15 };
        return Some(100 + boundary_bonus - pos as i32);
    }
    let mut score = 0i32;
    let mut streak = 0i32;
    let mut prev_match: Option<usize> = None;
    let t_chars: Vec<char> = t.chars().collect();
    let mut cursor = 0usize;

    for qc in q.chars() {
        if qc.is_whitespace() {
            continue;
        }
        let mut found = None;
        for (i, &tc) in t_chars.iter().enumerate().skip(cursor) {
            if tc == qc {
                found = Some(i);
                break;
            }
        }
        let idx = found?;
        streak = if prev_match == Some(idx.saturating_sub(1)) {
            streak + 1
        } else {
            1
        };
        score += 10 + streak * 4;
        if idx == 0 || matches!(t_chars[idx - 1], ' ' | '·' | '-' | '_') {
            score += 8;
        }
        prev_match = Some(idx);
        cursor = idx + 1;
    }
    Some(score)
}

pub fn build_palette_results(
    query: &str,
    state: &LedgerState,
    groups: &[(String, String, bool)],
    privacy_mode: bool,
    is_admin: bool,
) -> Vec<PaletteEntry> {
    let mut all = vec![
        PaletteEntry {
            id: "nav:0".into(),
            kind: "nav".into(),
            title: "Buka Matriks Iuran".into(),
            subtitle: "Ctrl+1 · Status iuran tahunan".into(),
            icon: "table".into(),
        },
        PaletteEntry {
            id: "nav:1".into(),
            kind: "nav".into(),
            title: "Buka Riwayat Transaksi".into(),
            subtitle: "Ctrl+2 · Arus kas masuk & keluar".into(),
            icon: "history".into(),
        },
        PaletteEntry {
            id: "nav:2".into(),
            kind: "nav".into(),
            title: "Buka Statistik & Grafik".into(),
            subtitle: "Ctrl+3 · Tren bulanan & kategori".into(),
            icon: "chart".into(),
        },
        PaletteEntry {
            id: "nav:3".into(),
            kind: "nav".into(),
            title: "Buka Laporan Kas Bulanan".into(),
            subtitle: "Ctrl+4 · Ekspor CSV & Cetak HTML".into(),
            icon: "report".into(),
        },
        PaletteEntry {
            id: "action:refresh".into(),
            kind: "action".into(),
            title: "Segarkan Data Server".into(),
            subtitle: "Ctrl+R · Tarik pembaruan terbaru".into(),
            icon: "sync".into(),
        },
        PaletteEntry {
            id: "action:privacy".into(),
            kind: "action".into(),
            title: if privacy_mode {
                "Matikan Mode Privasi"
            } else {
                "Aktifkan Mode Privasi"
            }
            .into(),
            subtitle: "Ctrl+Shift+P · Samarkan nominal rupiah".into(),
            icon: if privacy_mode { "eye" } else { "eye-off" }.into(),
        },
        PaletteEntry {
            id: "action:dark".into(),
            kind: "action".into(),
            title: "Ganti Tema Terang / Gelap".into(),
            subtitle: "Tampilan antarmuka".into(),
            icon: "moon".into(),
        },
    ];

    if is_admin {
        all.push(PaletteEntry {
            id: "action:new-trx".into(),
            kind: "action".into(),
            title: "Catat Transaksi Baru".into(),
            subtitle: "Ctrl+N · Buka komposer di inspektor".into(),
            icon: "plus".into(),
        });
    } else {
        all.push(PaletteEntry {
            id: "action:login".into(),
            kind: "action".into(),
            title: "Masuk Pengurus (Admin)".into(),
            subtitle: "Buka akses catat, edit, dan hapus".into(),
            icon: "shield".into(),
        });
    }

    for (gid, gname, locked) in groups {
        all.push(PaletteEntry {
            id: format!("group:{gid}"),
            kind: "group".into(),
            title: format!("Grup: {gname}"),
            subtitle: if *locked {
                "Memerlukan PIN 4 digit".into()
            } else {
                format!("ID: {gid}")
            },
            icon: if *locked { "lock" } else { "unlock" }.into(),
        });
    }

    for a in &state.anggota {
        if a.status_aktif != "Aktif" {
            continue;
        }
        all.push(PaletteEntry {
            id: format!("member:{}", a.id_anggota),
            kind: "member".into(),
            title: a.nama_anggota.clone(),
            subtitle: format!("Anggota · {}", if a.nomor_wa.is_empty() { "tanpa WA" } else { &a.nomor_wa }),
            icon: "users".into(),
        });
    }

    for t in state.transaksi.iter().rev().take(60) {
        let amt = if privacy_mode {
            "Rp ••••••".to_owned()
        } else if t.tipe_arus == "Masuk" {
            format!("+{}", format_rupiah(t.nominal))
        } else {
            format_rp_signed(t.nominal, true)
        };
        all.push(PaletteEntry {
            id: format!("trx:{}", t.id_transaksi),
            kind: "trx".into(),
            title: if t.keterangan.is_empty() {
                t.id_transaksi.clone()
            } else {
                t.keterangan.clone()
            },
            subtitle: format!("{amt} · {}", t.id_transaksi),
            icon: "history".into(),
        });
    }

    let mut scored: Vec<(i32, usize, PaletteEntry)> = all
        .into_iter()
        .enumerate()
        .filter_map(|(idx, entry)| {
            let s1 = fuzzy_score(query, &entry.title);
            let s2 = fuzzy_score(query, &entry.subtitle);
            let best = match (s1, s2) {
                (Some(a), Some(b)) => Some(a.max(b - 10)),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b - 10),
                (None, None) => None,
            }?;
            Some((best, idx, entry))
        })
        .collect();

    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    scored.into_iter().take(24).map(|(_, _, e)| e).collect()
}

// ── Phase 3B Helpers ──────────────────────────────────────────────────────────

/// Tracks temporary privacy masking triggered by window blur WITHOUT overwriting
/// the user's persisted `AppPreferences.privacy_mode`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AutoPrivacyState {
    pub masked_by_blur: bool,
}

impl AutoPrivacyState {
    pub fn effective_privacy(&self, persisted_privacy: bool) -> bool {
        persisted_privacy || self.masked_by_blur
    }

    /// Returns `true` when `masked_by_blur` changed.
    pub fn on_window_focus_changed(&mut self, focused: bool, auto_privacy_blur: bool) -> bool {
        let next = !focused && auto_privacy_blur;
        let changed = self.masked_by_blur != next;
        self.masked_by_blur = next;
        changed
    }

    /// Clears temporary mask immediately if the user turns off `auto_privacy_blur`.
    pub fn on_setting_changed(&mut self, auto_privacy_blur: bool) -> bool {
        if !auto_privacy_blur && self.masked_by_blur {
            self.masked_by_blur = false;
            return true;
        }
        false
    }
}

/// Security invariant: `hapusAnggota` MUST include BOTH `id` and `idAnggota`
/// (matching `api/_write-transactions.ts:deleteDocument` and legacy clients).
pub fn build_delete_member_dual_id(id_anggota: &str) -> Value {
    let id = id_anggota.trim();
    json!({
        "action": "hapusAnggota",
        "id": id,
        "idAnggota": id,
    })
}

/// Security invariant: `hapusKategori` MUST include BOTH `id` and `idKategori`
/// (matching `api/_write-transactions.ts:deleteDocument` and legacy clients).
pub fn build_delete_category_dual_id(id_kategori: &str) -> Value {
    let id = id_kategori.trim();
    json!({
        "action": "hapusKategori",
        "id": id,
        "idKategori": id,
    })
}

/// Normalize Indonesian WhatsApp digits into a `https://wa.me/...` link, if valid.
pub fn build_wa_chat_url(raw_wa: &str) -> Option<String> {
    let digits: String = raw_wa.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.len() < 8 {
        return None;
    }
    let normalized = if let Some(rest) = digits.strip_prefix('0') {
        format!("62{rest}")
    } else if digits.starts_with('8') {
        format!("62{digits}")
    } else {
        digits
    };
    if normalized.len() > 15 {
        return None;
    }
    Some(format!("https://wa.me/{normalized}"))
}

/// Normalize `MM-YYYY` or `YYYY-MM` input into canonical `MM-YYYY` (`01-2020`..`12-2100`).
pub fn normalize_month_mm_yyyy(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().replace('/', "-");
    let parts: Vec<&str> = trimmed.split('-').collect();
    if parts.len() != 2 {
        return Err("Format bulan harus MM-YYYY (contoh: 01-2026).".to_owned());
    }
    let (m_str, y_str) = if parts[0].len() == 4 {
        (parts[1], parts[0])
    } else {
        (parts[0], parts[1])
    };
    let m: u32 = m_str
        .parse()
        .map_err(|_| "Bulan tidak valid (gunakan 01–12).".to_owned())?;
    let y: i32 = y_str
        .parse()
        .map_err(|_| "Tahun tidak valid (contoh: 2026).".to_owned())?;
    if !(1..=12).contains(&m) || !(2020..=2100).contains(&y) {
        return Err("Bulan harus 01–12 dan tahun antara 2020–2100.".to_owned());
    }
    Ok(format!("{m:02}-{y:04}"))
}

/// Format an ISO/RFC3339 timestamp string into compact Indonesian WIB display.
pub fn format_wib_short(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "Belum pernah".to_owned();
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        let wib = dt.with_timezone(&FixedOffset::east_opt(7 * 3600).unwrap());
        return format!("{} WIB", wib.format("%d/%m/%Y %H:%M"));
    }
    if let Some(dt) = parse_jakarta_timestamp(&Value::String(trimmed.to_owned())) {
        return format!("{} {} WIB", dt.date_str, dt.time_str);
    }
    trimmed.to_owned()
}

/// Pre-validated JSON v2 snapshot ready for single or double confirmation restore.
#[derive(Debug, Clone, PartialEq)]
pub struct ValidatedSnapshot {
    pub source_group_id: String,
    pub data: Value,
    pub anggota_count: usize,
    pub kategori_count: usize,
    pub transaksi_count: usize,
    pub missing_group_metadata: bool,
    pub is_cross_group: bool,
}

/// Validate raw JSON snapshot bytes before sending to `restore_snapshot`.
/// Enforces 20 MB limit, valid JSON object schema, array field types, and detects
/// missing-group or cross-group snapshots requiring double confirmation.
pub fn validate_snapshot_restore_bytes(
    bytes: &[u8],
    active_group_id: &str,
) -> Result<ValidatedSnapshot, String> {
    if bytes.len() as u64 > MAX_SNAPSHOT_BYTES {
        return Err("Ukuran berkas snapshot melebihi batas maksimum 20 MB.".to_owned());
    }
    if bytes.is_empty() {
        return Err("Berkas snapshot kosong.".to_owned());
    }
    let root: Value = serde_json::from_slice(bytes)
        .map_err(|_| "Berkas snapshot bukan JSON yang valid atau rusak.".to_owned())?;
    let Some(root_obj) = root.as_object() else {
        return Err("Struktur snapshot tidak valid (harus berupa objek JSON).".to_owned());
    };

    // Unwrap `{ snapshot: { ... } }` or `{ data: { ... } }` envelopes cleanly.
    let inner = if root_obj
        .get("snapshot")
        .and_then(|v| v.as_object())
        .is_some()
    {
        &root["snapshot"]
    } else if root_obj.get("data").and_then(|v| v.as_object()).is_some() {
        &root["data"]
    } else {
        &root
    };
    let Some(data_obj) = inner.as_object() else {
        return Err("Isi data snapshot tidak valid.".to_owned());
    };

    let has_any_table = data_obj.contains_key("anggota")
        || data_obj.contains_key("kategori")
        || data_obj.contains_key("transaksi");
    if !has_any_table {
        return Err(
            "Skema snapshot tidak dikenali (tidak memuat anggota, kategori, atau transaksi)."
                .to_owned(),
        );
    }

    let check_array = |key: &str| -> Result<usize, String> {
        match data_obj.get(key) {
            None | Some(Value::Null) => Ok(0),
            Some(Value::Array(arr)) => Ok(arr.len()),
            Some(_) => Err(format!(
                "Skema snapshot tidak valid: kolom \"{key}\" harus berupa daftar (array)."
            )),
        }
    };
    let anggota_count = check_array("anggota")?;
    let kategori_count = check_array("kategori")?;
    let transaksi_count = check_array("transaksi")?;

    let active_trimmed = active_group_id.trim();

    let non_empty_str = |v: Option<&Value>| -> Option<String> {
        v.and_then(|val| val.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };

    let explicit_source_gid = non_empty_str(root_obj.get("sourceGroupId"))
        .or_else(|| non_empty_str(root_obj.get("groupId")))
        .or_else(|| non_empty_str(root_obj.get("group").and_then(|g| g.get("id"))))
        .or_else(|| non_empty_str(root_obj.get("meta").and_then(|m| m.get("groupId"))))
        .or_else(|| non_empty_str(data_obj.get("group").and_then(|g| g.get("id"))))
        .or_else(|| non_empty_str(data_obj.get("groupId")))
        .unwrap_or_default();

    let embedded_gids: Vec<String> = ["anggota", "kategori", "transaksi"]
        .iter()
        .filter_map(|key| data_obj.get(*key).and_then(|v| v.as_array()))
        .flat_map(|arr| arr.iter())
        .filter_map(|rec| non_empty_str(rec.get("groupId")))
        .collect();

    let source_group_id = if !explicit_source_gid.is_empty()
        && !active_trimmed.is_empty()
        && explicit_source_gid != active_trimmed
    {
        explicit_source_gid
    } else if let Some(other) = embedded_gids
        .iter()
        .find(|id| !active_trimmed.is_empty() && id.as_str() != active_trimmed)
    {
        other.clone()
    } else if !explicit_source_gid.is_empty() {
        explicit_source_gid
    } else {
        embedded_gids.into_iter().next().unwrap_or_default()
    };

    let missing_group_metadata = source_group_id.is_empty();
    let is_cross_group = !missing_group_metadata
        && !active_trimmed.is_empty()
        && source_group_id != active_trimmed;

    Ok(ValidatedSnapshot {
        source_group_id,
        data: inner.clone(),
        anggota_count,
        kategori_count,
        transaksi_count,
        missing_group_metadata,
        is_cross_group,
    })
}

/// Audit log category code:
/// `0 = Semua`, `1 = Transaksi`, `2 = Data Master`, `3 = Keamanan & Akses`, `4 = Grup & Backup`.
pub fn classify_audit_category(aksi: &str) -> i32 {
    let lower = aksi.to_ascii_lowercase();
    if lower.contains("transaksi") || lower.contains("bulk") || lower.contains("bukti") {
        1
    } else if lower.contains("anggota")
        || lower.contains("kategori")
        || lower.contains("kas")
        || lower.contains("skipped")
        || lower.contains("libur")
        || lower.contains("rekening")
        || lower.contains("payment")
    {
        2
    } else if lower.contains("login")
        || lower.contains("logout")
        || lower.contains("pin")
        || lower.contains("admin")
        || lower.contains("akses")
        || lower.contains("super")
        || lower.contains("auth")
    {
        3
    } else if lower.contains("grup")
        || lower.contains("group")
        || lower.contains("backup")
        || lower.contains("snapshot")
        || lower.contains("restore")
    {
        4
    } else {
        1
    }
}

pub fn audit_category_label(cat: i32) -> &'static str {
    match cat {
        1 => "Transaksi",
        2 => "Data Master",
        3 => "Keamanan",
        4 => "Grup & Backup",
        _ => "Umum",
    }
}

#[derive(Debug, Clone)]
pub struct AuditRowData {
    pub timestamp: String,
    pub aksi: String,
    pub detail: String,
    pub category: i32,
    pub badge_label: String,
}

pub fn filter_audit_entries(
    entries: &[AuditEntry],
    category_filter: i32,
    query: &str,
) -> Vec<AuditRowData> {
    let q = query.trim().to_ascii_lowercase();
    entries
        .iter()
        .filter_map(|e| {
            let cat = classify_audit_category(&e.aksi);
            if category_filter != 0 && cat != category_filter {
                return None;
            }
            if !q.is_empty() {
                let hit = e.aksi.to_ascii_lowercase().contains(&q)
                    || e.detail.to_ascii_lowercase().contains(&q)
                    || e.timestamp.to_ascii_lowercase().contains(&q);
                if !hit {
                    return None;
                }
            }
            Some(AuditRowData {
                timestamp: format_wib_short(&e.timestamp),
                aksi: e.aksi.clone(),
                detail: e.detail.clone(),
                category: cat,
                badge_label: audit_category_label(cat).to_owned(),
            })
        })
        .collect()
}

#[derive(Debug, Clone)]
pub struct QueueRowData {
    pub id: i64,
    pub action_label: String,
    pub action_code: String,
    pub summary: String,
    pub queued_at: String,
    pub operation_tag: String,
}

pub fn format_queue_row(val: &Value) -> QueueRowData {
    let id = val["id"].as_i64().unwrap_or(0);
    let payload = &val["payload"];
    let action_code = payload["action"]
        .as_str()
        .unwrap_or("unknown")
        .to_owned();
    let action_label = match action_code.as_str() {
        "tambahTransaksi" => "Tambah Transaksi",
        "tambahTransaksiMassal" => "Transaksi Massal",
        "editTransaksi" => "Ubah Transaksi",
        "hapusTransaksi" => "Hapus Transaksi",
        "tambahAnggota" => "Tambah Anggota",
        "updateStatusAnggota" => "Ubah Anggota",
        "hapusAnggota" => "Hapus Anggota",
        "tambahKategori" => "Tambah Kategori",
        "hapusKategori" => "Hapus Kategori",
        "addSkippedMonth" => "Tambah Bulan Libur",
        "removeSkippedMonth" => "Hapus Bulan Libur",
        "setKasStart" => "Atur Mulai Kas",
        "setPaymentAccount" => "Atur Rekening",
        _ => "Mutasi",
    }
    .to_owned();

    let summary = match action_code.as_str() {
        "tambahTransaksi" | "editTransaksi" => {
            let df = &payload["dataForm"];
            let nom = df["nominal"].as_i64().unwrap_or(0);
            let ket = df["keterangan"].as_str().unwrap_or("").trim();
            if ket.is_empty() {
                format_rupiah(nom)
            } else {
                format!("{} · {ket}", format_rupiah(nom))
            }
        }
        "tambahTransaksiMassal" => {
            let arr_count = payload["arrIdAnggota"]
                .as_array()
                .map(|a| a.len())
                .unwrap_or(0);
            let list_trx = payload["listTrx"].as_array();
            let count = if arr_count > 0 {
                arr_count
            } else {
                list_trx.map(|a| a.len()).unwrap_or(0)
            };
            let first = list_trx.and_then(|a| a.first());
            let nominal = payload["nominal"]
                .as_i64()
                .or_else(|| first.and_then(|t| t["nominal"].as_i64()))
                .filter(|&n| n > 0);
            let bulan = payload["bulan"]
                .as_str()
                .or_else(|| payload["bulanIuran"].as_str())
                .or_else(|| {
                    first.and_then(|t| t["bulanIuran"].as_str().or_else(|| t["bulan"].as_str()))
                })
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let tahun_val = |v: &Value| -> Option<String> {
                if let Some(s) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    Some(s.to_owned())
                } else {
                    v.as_i64().map(|n| n.to_string())
                }
            };
            let tahun = tahun_val(&payload["tahun"])
                .or_else(|| tahun_val(&payload["tahunIuran"]))
                .or_else(|| {
                    first.and_then(|t| {
                        tahun_val(&t["tahunIuran"]).or_else(|| tahun_val(&t["tahun"]))
                    })
                });
            let mut parts = vec![format!("{count} transaksi iuran massal")];
            if let Some(nom) = nominal {
                parts.push(format_rupiah(nom));
            }
            match (bulan, tahun) {
                (Some(b), Some(t)) => parts.push(format!("{b} {t}")),
                (Some(b), None) => parts.push(b.to_owned()),
                (None, Some(t)) => parts.push(t),
                (None, None) => {}
            }
            parts.join(" · ")
        }
        "hapusTransaksi" => format!("ID: {}", payload["idTransaksi"].as_str().unwrap_or("-")),
        "tambahAnggota" => payload["nama"].as_str().unwrap_or("Anggota baru").to_owned(),
        "updateStatusAnggota" => format!(
            "{} -> {}",
            payload["idAnggota"].as_str().unwrap_or("-"),
            payload["statusAktif"].as_str().unwrap_or("-")
        ),
        "hapusAnggota" => format!(
            "ID: {}",
            payload["idAnggota"]
                .as_str()
                .or_else(|| payload["id"].as_str())
                .unwrap_or("-")
        ),
        "tambahKategori" => format!(
            "{} ({})",
            payload["nama"].as_str().unwrap_or("-"),
            payload["tipe"].as_str().unwrap_or("-")
        ),
        "hapusKategori" => format!(
            "ID: {}",
            payload["idKategori"]
                .as_str()
                .or_else(|| payload["id"].as_str())
                .unwrap_or("-")
        ),
        "addSkippedMonth" | "removeSkippedMonth" => {
            format!("Bulan: {}", payload["month"].as_str().unwrap_or("-"))
        }
        "setKasStart" => format!("Mulai: {}", payload["kasStart"].as_str().unwrap_or("-")),
        "setPaymentAccount" => payload["paymentAccount"]["bank"]
            .as_str()
            .unwrap_or("Rekening pembayaran")
            .to_owned(),
        _ => "Menunggu sinkronisasi".to_owned(),
    };

    let op_id = payload["operationId"].as_str().unwrap_or("");
    let operation_tag: String = op_id.chars().take(10).collect();
    let queued_at = format_wib_short(val["queuedAt"].as_str().unwrap_or(""));

    QueueRowData {
        id,
        action_label,
        action_code,
        summary,
        queued_at,
        operation_tag,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use finkas_core::models::{Anggota, LedgerState, Transaksi};

    #[test]
    fn fuzzy_score_ranks_prefix_higher_and_rejects_missing_chars() {
        let prefix = fuzzy_score("iur", "Buka Matriks Iuran").unwrap();
        let exact_start = fuzzy_score("buka", "Buka Matriks Iuran").unwrap();
        let subseq = fuzzy_score("bmi", "Buka Matriks Iuran").unwrap();
        assert!(exact_start > prefix);
        assert!(prefix > subseq);
        assert!(fuzzy_score("zzz", "Buka Matriks Iuran").is_none());
    }

    #[test]
    fn command_palette_masks_amounts_in_privacy_mode() {
        let state = LedgerState {
            transaksi: vec![Transaksi {
                id_transaksi: "TRX-1".into(),
                tipe_arus: "Keluar".into(),
                nominal: 250_000,
                keterangan: "Beli spidol".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let masked = build_palette_results("spidol", &state, &[], true, false);
        assert_eq!(masked.len(), 1);
        assert!(masked[0].subtitle.contains("Rp ••••••"));
        assert!(!masked[0].subtitle.contains("250"));

        let visible = build_palette_results("spidol", &state, &[], false, false);
        assert!(visible[0].subtitle.contains("\u{2212}Rp 250.000"));
    }

    #[test]
    fn auto_privacy_blur_masks_without_mutating_persisted_flag() {
        let mut ap = AutoPrivacyState::default();
        let persisted = false;
        assert!(!ap.effective_privacy(persisted));

        // Blur with setting disabled -> stays visible
        assert!(!ap.on_window_focus_changed(false, false));
        assert!(!ap.effective_privacy(persisted));

        // Blur with setting enabled -> masks temporarily
        assert!(ap.on_window_focus_changed(false, true));
        assert!(ap.effective_privacy(persisted));
        assert!(!persisted);

        // Focus restored -> unmasks back to persisted=false
        assert!(ap.on_window_focus_changed(true, true));
        assert!(!ap.effective_privacy(persisted));

        // If user persisted privacy=true, focus never unmasks it
        ap.on_window_focus_changed(false, true);
        ap.on_window_focus_changed(true, true);
        assert!(ap.effective_privacy(true));

        // Disabling setting while blurred immediately clears temp mask
        ap.on_window_focus_changed(false, true);
        assert!(ap.on_setting_changed(false));
        assert!(!ap.effective_privacy(false));
    }

    #[test]
    fn delete_member_and_category_include_dual_ids() {
        let m = build_delete_member_dual_id(" A-01 ");
        assert_eq!(m["action"], "hapusAnggota");
        assert_eq!(m["id"], "A-01");
        assert_eq!(m["idAnggota"], "A-01");

        let k = build_delete_category_dual_id(" K-09 ");
        assert_eq!(k["action"], "hapusKategori");
        assert_eq!(k["id"], "K-09");
        assert_eq!(k["idKategori"], "K-09");
    }

    #[test]
    fn snapshot_restore_prevalidation_enforces_size_schema_and_cross_group() {
        // Oversized (> 20 MB)
        let big = vec![b' '; (MAX_SNAPSHOT_BYTES as usize) + 1];
        assert!(validate_snapshot_restore_bytes(&big, "utama").is_err());

        // Malformed JSON
        assert!(validate_snapshot_restore_bytes(b"{broken", "utama").is_err());
        // Not an object
        assert!(validate_snapshot_restore_bytes(b"[]", "utama").is_err());
        // Missing tables
        assert!(validate_snapshot_restore_bytes(br#"{"groupId":"utama"}"#, "utama").is_err());
        // Wrong field type
        assert!(validate_snapshot_restore_bytes(
            br#"{"groupId":"utama","anggota":"not-an-array"}"#,
            "utama"
        )
        .is_err());

        // Same group v2 envelope
        let same = br#"{"groupId":"rt01","data":{"anggota":[{}],"kategori":[],"transaksi":[{},{}]}}"#;
        let ok = validate_snapshot_restore_bytes(same, "rt01").unwrap();
        assert_eq!(ok.source_group_id, "rt01");
        assert_eq!(ok.anggota_count, 1);
        assert_eq!(ok.transaksi_count, 2);
        assert!(!ok.missing_group_metadata);
        assert!(!ok.is_cross_group);

        // Cross group
        let cross = validate_snapshot_restore_bytes(same, "rt02").unwrap();
        assert!(cross.is_cross_group);
        assert!(!cross.missing_group_metadata);

        // Missing group metadata
        let no_gid = br#"{"anggota":[],"kategori":[],"transaksi":[]}"#;
        let missing = validate_snapshot_restore_bytes(no_gid, "utama").unwrap();
        assert!(missing.missing_group_metadata);
        assert!(!missing.is_cross_group);

        // v2 `{ group: { id: "other" }, ... }` cross-group detection
        let v2_root = br#"{"group":{"id":"other"},"anggota":[],"kategori":[],"transaksi":[]}"#;
        let v2_res = validate_snapshot_restore_bytes(v2_root, "utama").unwrap();
        assert_eq!(v2_res.source_group_id, "other");
        assert!(v2_res.is_cross_group);
        assert!(!v2_res.missing_group_metadata);

        // v2 nested `{ data: { group: { id: "other-nested" }, ... } }`
        let v2_nested = br#"{"data":{"group":{"id":"other-nested"},"anggota":[],"kategori":[],"transaksi":[]}}"#;
        let v2_nested_res = validate_snapshot_restore_bytes(v2_nested, "utama").unwrap();
        assert_eq!(v2_nested_res.source_group_id, "other-nested");
        assert!(v2_nested_res.is_cross_group);

        // Embedded record groupId mismatch even if top-level claims active group
        let embedded_mismatch = br#"{"groupId":"utama","data":{"anggota":[{"groupId":"rt99"}],"kategori":[],"transaksi":[]}}"#;
        let embedded_res = validate_snapshot_restore_bytes(embedded_mismatch, "utama").unwrap();
        assert_eq!(embedded_res.source_group_id, "rt99");
        assert!(embedded_res.is_cross_group);
    }

    #[test]
    fn format_queue_row_supports_tambah_transaksi_massal() {
        let from_list = serde_json::json!({
            "id": 7,
            "queuedAt": "2026-12-01T05:00:00Z",
            "payload": {
                "action": "tambahTransaksiMassal",
                "operationId": "OP-1234567890abcdef",
                "listTrx": [
                    { "nominal": 25000, "bulanIuran": "Desember", "tahunIuran": 2026 },
                    { "nominal": 25000, "bulanIuran": "Desember", "tahunIuran": 2026 }
                ]
            }
        });
        let row = format_queue_row(&from_list);
        assert_eq!(row.action_label, "Transaksi Massal");
        assert!(row.summary.contains("2 transaksi iuran massal"));
        assert!(row.summary.contains("Rp 25.000"));
        assert!(row.summary.contains("Desember 2026"));

        let from_arr = serde_json::json!({
            "id": 8,
            "queuedAt": "2026-12-01T05:00:00Z",
            "payload": {
                "action": "tambahTransaksiMassal",
                "arrIdAnggota": ["A1", "A2", "A3"],
                "nominal": 50000,
                "bulan": "Januari",
                "tahun": "2027"
            }
        });
        let row2 = format_queue_row(&from_arr);
        assert_eq!(row2.action_label, "Transaksi Massal");
        assert!(row2.summary.contains("3 transaksi iuran massal"));
        assert!(row2.summary.contains("Rp 50.000"));
        assert!(row2.summary.contains("Januari 2027"));
    }

    #[test]
    fn audit_classification_and_compact_format_rules() {
        assert_eq!(classify_audit_category("tambahTransaksi"), 1);
        assert_eq!(classify_audit_category("hapusAnggota"), 2);
        assert_eq!(classify_audit_category("loginAdmin"), 3);
        assert_eq!(classify_audit_category("restoreSnapshot"), 4);

        assert_eq!(format_rp_mode(-1_500_000, true), "\u{2212}Rp 1,5 Jt");
        assert_eq!(format_rp_mode(25_000, true), "Rp 25.000");
        assert_eq!(normalize_month_mm_yyyy("2026-3").unwrap(), "03-2026");
        assert!(normalize_month_mm_yyyy("13-2026").is_err());
        assert_eq!(
            build_wa_chat_url("0812-3456-7890").as_deref(),
            Some("https://wa.me/6281234567890")
        );
    }

    #[test]
    fn bulk_selection_preserved_across_search_filtering() {
        let state = LedgerState {
            anggota: vec![
                Anggota {
                    id_anggota: "A1".into(),
                    nama_anggota: "Budi".into(),
                    status_aktif: "Aktif".into(),
                    ..Default::default()
                },
                Anggota {
                    id_anggota: "A2".into(),
                    nama_anggota: "Siti".into(),
                    status_aktif: "Aktif".into(),
                    ..Default::default()
                },
            ],
            kas_start: "11-2026".into(),
            ..Default::default()
        };
        let mut selection = BulkSelection::default();
        selection.toggle("A1");
        selection.toggle("A2");

        let filtered = build_dues_view(&state, 2026, "siti", 0, &selection, Utc::now());
        assert_eq!(filtered.rows.len(), 1);
        assert_eq!(filtered.rows[0].member_id, "A2");
        assert!(filtered.rows[0].checked);
        // A1 remains checked even while hidden by the search filter.
        assert!(selection.contains("A1"));
        assert_eq!(selection.len(), 2);
    }

    #[test]
    fn true_minus_used_for_outflows() {
        let out = format_rp_signed(50_000, true);
        assert!(out.starts_with('\u{2212}'), "expected U+2212 minus, got {out}");
        assert!(!out.starts_with('-'));
    }
}
