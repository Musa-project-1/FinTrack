use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Datelike, FixedOffset, NaiveDate, Utc};
use finkas_core::accounting::{build_monthly_cash_report, parse_jakarta_timestamp};
use finkas_core::dues::{
    member_total_contribution, wib_billing_period, DuesLedger, DuesMonth, DuesStatus,
};
use finkas_core::models::{
    format_rp_compact, is_unsynced_temp_id, Anggota, AuditEntry, Kategori, LedgerState, Transaksi,
    NAMA_BULAN, NAMA_BULAN_SINGKAT,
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
    pub collected_pct: i32,
    pub unpaid_member_count: i32,
    pub total_arrears_text: String,
    pub skipped_note: String,
}

/// Build a single month cell matching `src/svelte/ui/dues-status.ts` semantics:
/// exempt/skipped -> `−` (code 0), pre-start/not owed -> `·` (code 0),
/// paid -> `✓` (code 1), partial -> `~` (code 2), unpaid due -> `×` (code 3),
/// unpaid future (`!due`) -> `·` (code 0, `is_future_or_skipped = true`).
fn build_dues_cell_data(member_id: &str, dm: &DuesMonth, year: i32) -> DuesCellData {
    let (status_code, label, is_future_or_skipped) = if !dm.owed {
        let lbl = if dm.skipped { "\u{2212}" } else { "\u{00b7}" };
        (0, lbl, true)
    } else {
        match dm.status {
            DuesStatus::Paid => (1, "\u{2713}", false),
            DuesStatus::Partial => (2, "~", false),
            DuesStatus::Unpaid if dm.due => (3, "\u{00d7}", false),
            DuesStatus::Unpaid => (0, "\u{00b7}", true),
            DuesStatus::Exempt => (0, "\u{00b7}", true),
        }
    };
    let tooltip = if dm.skipped {
        format!("{} {year}: Libur kas", NAMA_BULAN[dm.month_index])
    } else if !dm.owed {
        format!("{} {year}: Belum ditagih", NAMA_BULAN[dm.month_index])
    } else if dm.status == DuesStatus::Unpaid && !dm.due {
        format!("{} {year}: Mendatang", NAMA_BULAN[dm.month_index])
    } else {
        format!(
            "{} {year}: {} ({})",
            NAMA_BULAN[dm.month_index],
            dm.status.label(),
            format_rupiah(dm.paid)
        )
    };
    DuesCellData {
        member_id: member_id.to_owned(),
        month_index: dm.month_index as i32,
        year: dm.year,
        status_code,
        label: label.to_owned(),
        tooltip,
        is_future_or_skipped,
    }
}

pub fn member_initials(name: &str) -> String {
    let mut parts = name
        .split_whitespace()
        .filter_map(|w| w.chars().find(|c| c.is_alphanumeric()));
    match (parts.next(), parts.next()) {
        (Some(a), Some(b)) => format!(
            "{}{}",
            a.to_ascii_uppercase(),
            b.to_ascii_uppercase()
        ),
        (Some(_), None) => name
            .chars()
            .filter(|c| c.is_alphanumeric())
            .take(2)
            .map(|c| c.to_ascii_uppercase())
            .collect(),
        _ => "?".to_owned(),
    }
}

pub fn build_member_dues_cells(
    state: &LedgerState,
    member_id: &str,
    year: i32,
    now_utc: DateTime<Utc>,
) -> Vec<DuesCellData> {
    let Some(anggota) = state.anggota.iter().find(|a| a.id_anggota == member_id) else {
        return Vec::new();
    };
    let Ok(ledger) = DuesLedger::compute(state, now_utc, Some(year), state.effective_monthly_fee()) else {
        return Vec::new();
    };
    (0..12)
        .map(|m_idx| {
            let dm = ledger.get_month(anggota, m_idx, year);
            build_dues_cell_data(member_id, &dm, year)
        })
        .collect()
}

pub fn build_dues_view(
    state: &LedgerState,
    year: i32,
    search: &str,
    filter_mode: i32, // 0 = Semua, 1 = Menunggak, 2 = Lunas
    selection: &BulkSelection,
    now_utc: DateTime<Utc>,
) -> DuesViewPayload {
    let ledger = DuesLedger::compute(state, now_utc, Some(year), state.effective_monthly_fee())
        .expect("effective monthly fee valid");
    let query = search.trim().to_lowercase();
    let anggota_map: HashMap<&str, &Anggota> = state
        .anggota
        .iter()
        .map(|a| (a.id_anggota.as_str(), a))
        .collect();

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

        // Always emit exactly 12 cells (Jan..Des) so columns stay strictly aligned
        // even when kas starts mid-year, a member joins mid-year, or months are skipped.
        // Reuse already-computed `m.months` entries before falling back to `get_month`
        // to avoid redundant timestamp parsing in `DuesLedger::get_month`.
        let mut cells = Vec::with_capacity(12);
        if let Some(anggota) = anggota_map.get(m.member_id.as_str()) {
            let mut known: [Option<&DuesMonth>; 12] = [None; 12];
            for dm in &m.months {
                if dm.year == year && dm.month_index < 12 {
                    known[dm.month_index] = Some(dm);
                }
            }
            for (m_idx, cached) in known.into_iter().enumerate() {
                if let Some(dm) = cached {
                    cells.push(build_dues_cell_data(&m.member_id, dm, year));
                } else {
                    let dm = ledger.get_month(anggota, m_idx, year);
                    cells.push(build_dues_cell_data(&m.member_id, &dm, year));
                }
            }
        } else {
            for dm in &m.months {
                cells.push(build_dues_cell_data(&m.member_id, dm, year));
            }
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
        collected_pct: ledger.collection_progress().1.clamp(0, 100) as i32,
        unpaid_member_count: ledger.unpaid_count as i32,
        total_arrears_text: format_rupiah(ledger.arrears),
        skipped_note,
        rows,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PriorityMemberData {
    pub member_id: String,
    pub member_name: String,
    pub unpaid_months: i32,
    pub arrears_raw: i64,
    pub arrears_text: String,
    pub next_month_index: i32,
    pub next_month_short: String,
    pub year: i32,
}

/// Top overdue members for the Admin Priorities right-panel cockpit (`Gaya B`),
/// sorted by highest arrears then most unpaid/partial months, capped at 8 entries.
pub fn build_priority_members(
    state: &LedgerState,
    year: i32,
    now_utc: DateTime<Utc>,
) -> Vec<PriorityMemberData> {
    let Ok(ledger) = DuesLedger::compute(state, now_utc, Some(year), state.effective_monthly_fee()) else {
        return Vec::new();
    };
    let (_, cur_month_idx) = wib_billing_period(now_utc);
    let mut items: Vec<PriorityMemberData> = ledger
        .members
        .iter()
        .filter(|m| m.arrears > 0)
        .map(|m| {
            let next_month_idx = m
                .months
                .iter()
                .find(|dm| {
                    dm.owed
                        && dm.due
                        && dm.remaining > 0
                        && matches!(dm.status, DuesStatus::Unpaid | DuesStatus::Partial)
                })
                .map(|dm| dm.month_index)
                .unwrap_or(cur_month_idx.min(11));
            let due_count = m.unpaid_months.max(1) as i32;
            PriorityMemberData {
                member_id: m.member_id.clone(),
                member_name: m.member_name.clone(),
                unpaid_months: due_count,
                arrears_raw: m.arrears,
                arrears_text: format_rupiah(m.arrears),
                next_month_index: next_month_idx as i32,
                next_month_short: NAMA_BULAN_SINGKAT[next_month_idx.min(11)].to_owned(),
                year,
            }
        })
        .collect();
    items.sort_by(|a, b| {
        b.arrears_raw
            .cmp(&a.arrears_raw)
            .then_with(|| b.unpaid_months.cmp(&a.unpaid_months))
            .then_with(|| {
                a.member_name
                    .to_ascii_lowercase()
                    .cmp(&b.member_name.to_ascii_lowercase())
            })
    });
    items.truncate(8);
    items
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickPayMonthData {
    pub month_index: i32,
    pub year: i32,
    pub short_name: String,
    pub full_name: String,
    pub remaining: i64,
    pub remaining_text: String,
    pub is_partial: bool,
    pub is_due: bool,
    pub selected: bool,
}

/// Payable (owed & remaining > 0) months for a member in `year` for `QuickPayRapelModal`.
/// Selects `initial_month` when provided and payable; otherwise selects the earliest
/// overdue (`due`) month, or the first payable month if none are overdue yet.
pub fn build_quickpay_months(
    state: &LedgerState,
    member_id: &str,
    year: i32,
    initial_month: Option<usize>,
    now_utc: DateTime<Utc>,
) -> Vec<QuickPayMonthData> {
    let Some(anggota) = state.anggota.iter().find(|a| a.id_anggota == member_id) else {
        return Vec::new();
    };
    let Ok(ledger) = DuesLedger::compute(state, now_utc, Some(year), state.effective_monthly_fee()) else {
        return Vec::new();
    };
    let mut items = Vec::new();
    for m_idx in 0..12 {
        let dm = ledger.get_month(anggota, m_idx, year);
        if !dm.owed
            || dm.remaining <= 0
            || matches!(dm.status, DuesStatus::Paid | DuesStatus::Exempt)
        {
            continue;
        }
        items.push(QuickPayMonthData {
            month_index: m_idx as i32,
            year: dm.year,
            short_name: NAMA_BULAN_SINGKAT[m_idx].to_owned(),
            full_name: NAMA_BULAN[m_idx].to_owned(),
            remaining: dm.remaining,
            remaining_text: format_rupiah(dm.remaining),
            is_partial: dm.status == DuesStatus::Partial,
            is_due: dm.due,
            selected: false,
        });
    }
    if items.is_empty() {
        return items;
    }
    let default_idx = initial_month
        .and_then(|im| items.iter().position(|it| it.month_index == im as i32))
        .or_else(|| items.iter().position(|it| it.is_due))
        .unwrap_or(0);
    items[default_idx].selected = true;
    items
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComposerMemberData {
    pub id: String,
    pub nama: String,
    pub arrears_raw: i64,
    pub arrears_text: String,
    pub status_kind: i32,
    pub status_label: String,
    pub disabled: bool,
    pub selected: bool,
}

/// Active members annotated with per-month dues status and current arrears for
/// `TransactionComposerModal`, matching web `renderCheckboxIuran` eligibility rules.
pub fn build_composer_members(
    state: &LedgerState,
    year: i32,
    month_idx: usize,
    search: &str,
    selected: &HashSet<String>,
    now_utc: DateTime<Utc>,
) -> Vec<ComposerMemberData> {
    build_composer_members_with_fee(
        state,
        year,
        month_idx,
        search,
        selected,
        now_utc,
        state.effective_monthly_fee(),
    )
}

fn build_composer_members_with_fee(
    state: &LedgerState,
    year: i32,
    month_idx: usize,
    search: &str,
    selected: &HashSet<String>,
    now_utc: DateTime<Utc>,
    monthly_fee: i64,
) -> Vec<ComposerMemberData> {
    let month_idx = month_idx.min(11);
    let query = search.trim().to_ascii_lowercase();
    let Ok(ledger) = DuesLedger::compute(state, now_utc, Some(year), monthly_fee) else {
        return Vec::new();
    };
    let summary_map: HashMap<&str, &finkas_core::dues::MemberDuesSummary> = ledger
        .members
        .iter()
        .map(|m| (m.member_id.as_str(), m))
        .collect();

    let mut items: Vec<ComposerMemberData> = state
        .anggota
        .iter()
        .filter(|a| a.status_aktif.eq_ignore_ascii_case("Aktif"))
        .filter(|a| {
            query.is_empty() || a.nama_anggota.to_ascii_lowercase().contains(&query)
        })
        .map(|a| {
            let summary = summary_map.get(a.id_anggota.as_str()).copied();
            let arrears = summary.map(|m| m.arrears).unwrap_or(0);
            let cached_dm = summary.and_then(|m| {
                m.months
                    .iter()
                    .find(|dm| dm.year == year && dm.month_index == month_idx)
            });
            let owned_dm;
            let dm = match cached_dm {
                Some(dm) => dm,
                None => {
                    owned_dm = ledger.get_month(a, month_idx, year);
                    &owned_dm
                }
            };
            let (status_kind, status_label, disabled, is_selected) = if dm.status == DuesStatus::Paid {
                (2, "Lunas".to_owned(), true, false)
            } else if dm.status == DuesStatus::Exempt || !dm.owed {
                (
                    3,
                    if dm.skipped {
                        "Libur".to_owned()
                    } else {
                        "Belum Wajib".to_owned()
                    },
                    true,
                    false,
                )
            } else if dm.status == DuesStatus::Partial {
                (
                    1,
                    format!("Sisa {}", format_rupiah(dm.remaining)),
                    false,
                    selected.contains(&a.id_anggota),
                )
            } else {
                (
                    0,
                    if arrears > 0 {
                        format_rupiah(arrears)
                    } else {
                        "Belum Bayar".to_owned()
                    },
                    false,
                    selected.contains(&a.id_anggota),
                )
            };
            ComposerMemberData {
                id: a.id_anggota.clone(),
                nama: a.nama_anggota.clone(),
                arrears_raw: arrears,
                arrears_text: if arrears > 0 {
                    format_rupiah(arrears)
                } else {
                    "Lunas".to_owned()
                },
                status_kind,
                status_label,
                disabled,
                selected: is_selected,
            }
        })
        .collect();
    items.sort_by(|a, b| {
        a.disabled
            .cmp(&b.disabled)
            .then_with(|| b.selected.cmp(&a.selected))
            .then_with(|| b.arrears_raw.cmp(&a.arrears_raw))
            .then_with(|| a.nama.to_ascii_lowercase().cmp(&b.nama.to_ascii_lowercase()))
    });
    items
}

/// Parse a `YYYY-MM-DD` WIB calendar date into a canonical WIB noon RFC3339 string
/// (`+07:00`) so explicit dates remain stable across time zones. Returns `None` if empty or invalid.
pub fn parse_wib_date_to_iso(date_ymd: &str, _now_utc: DateTime<Utc>) -> Option<String> {
    let trimmed = date_ymd.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parsed = NaiveDate::parse_from_str(trimmed, "%Y-%m-%d").ok()?;
    let year = parsed.year();
    if !(2000..=2100).contains(&year) {
        return None;
    }
    // Reject non-canonical strings like "2026-3-5" that lack zero-padded YYYY-MM-DD.
    if trimmed.len() != 10 {
        return None;
    }
    Some(format!(
        "{:04}-{:02}-{:02}T12:00:00+07:00",
        year,
        parsed.month(),
        parsed.day()
    ))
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberTrxData {
    pub id_transaksi: String,
    pub date_text: String,
    pub label: String,
    pub amount_text: String,
    pub is_income: bool,
}

/// Extract WIB calendar month key `YYYY-MM` from a transaction timestamp, if valid.
pub fn tx_wib_month_key(timestamp: &str) -> Option<String> {
    let parsed = parse_jakarta_timestamp(&json!(timestamp))?;
    let dt = DateTime::from_timestamp_millis(parsed.epoch_ms)?;
    let wib = FixedOffset::east_opt(7 * 3600)?;
    let local = dt.with_timezone(&wib);
    Some(format!("{:04}-{:02}", local.year(), local.month()))
}

/// Latest `limit` transactions belonging to `member_id`, sorted newest first.
pub fn build_member_transactions(
    state: &LedgerState,
    member_id: &str,
    limit: usize,
) -> Vec<MemberTrxData> {
    let kat_map: HashMap<&str, &str> = state
        .kategori
        .iter()
        .map(|k| (k.id_kategori.as_str(), k.nama_kategori.as_str()))
        .collect();
    let mut rows: Vec<(i64, &Transaksi, String)> = state
        .transaksi
        .iter()
        .filter(|t| t.id_anggota == member_id)
        .map(|t| {
            let parsed = parse_jakarta_timestamp(&json!(t.timestamp));
            let epoch = parsed.as_ref().map(|p| p.epoch_ms).unwrap_or(0);
            let date_text = parsed
                .map(|p| p.date_str)
                .unwrap_or_else(|| t.timestamp.clone());
            (epoch, t, date_text)
        })
        .collect();
    rows.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.1.id_transaksi.cmp(&a.1.id_transaksi))
    });
    rows.truncate(limit);
    rows.into_iter()
        .map(|(_, t, date_text)| {
            let is_income = t.tipe_arus == "Masuk";
            let label = if !t.bulan_iuran.is_empty() && t.bulan_iuran != "-" {
                format!("Iuran {} {}", t.bulan_iuran, t.tahun_iuran)
            } else if !t.keterangan.trim().is_empty() {
                t.keterangan.trim().to_owned()
            } else {
                kat_map
                    .get(t.id_kategori.as_str())
                    .copied()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Transaksi")
                    .to_owned()
            };
            MemberTrxData {
                id_transaksi: t.id_transaksi.clone(),
                date_text,
                label,
                amount_text: if is_income {
                    format!("+{}", format_rupiah(t.nominal))
                } else {
                    format_rp_signed(t.nominal, true)
                },
                is_income,
            }
        })
        .collect()
}

fn contains_ci(hay: &str, needle_lower: &str) -> bool {
    if needle_lower.is_ascii() && hay.is_ascii() {
        let n = needle_lower.as_bytes();
        let h = hay.as_bytes();
        if n.len() > h.len() {
            return false;
        }
        h.windows(n.len())
            .any(|w| w.iter().zip(n).all(|(a, b)| a.to_ascii_lowercase() == *b))
    } else {
        hay.to_lowercase().contains(needle_lower)
    }
}

pub fn filter_history(
    state: &LedgerState,
    search: &str,
    flow_filter: i32, // 0 = Semua, 1 = Masuk, 2 = Keluar
    category_id: &str,
    month_filter: &str, // "" = Semua Bulan, "YYYY-MM" = specific WIB month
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
    let q_has_space = q.contains(' ');
    let cat_filter = category_id.trim();
    let m_filter = month_filter.trim();

    let mut matched: Vec<(i64, &Transaksi, String, &str, &str)> = Vec::new();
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
            let matched_field = contains_ci(&t.id_transaksi, &q)
                || contains_ci(&t.keterangan, &q)
                || contains_ci(kat_name, &q)
                || contains_ci(ang_name, &q)
                || contains_ci(&t.bulan_iuran, &q)
                || contains_ci(&t.tahun_iuran, &q);
            if !matched_field {
                if !q_has_space {
                    continue;
                }
                let hay = format!(
                    "{} {} {} {} {} {}",
                    t.id_transaksi, t.keterangan, kat_name, ang_name, t.bulan_iuran, t.tahun_iuran
                )
                .to_lowercase();
                if !hay.contains(&q) {
                    continue;
                }
            }
        }
        // Parse each surviving timestamp once and reuse for month filtering, sorting, and display.
        let parsed = parse_jakarta_timestamp(&Value::String(t.timestamp.clone()));
        if !m_filter.is_empty() {
            match parsed.as_ref() {
                Some(p) if p.year_month == m_filter => {}
                _ => continue,
            }
        }
        let epoch = parsed.as_ref().map(|p| p.epoch_ms).unwrap_or(0);
        let date_str = parsed
            .map(|p| p.full_str)
            .unwrap_or_else(|| t.timestamp.clone());
        matched.push((epoch, t, date_str, kat_name, ang_name));
    }

    // Newest first
    matched.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.id_transaksi.cmp(&a.1.id_transaksi)));

    let mut raw_rows = Vec::with_capacity(matched.len());
    let mut ui_rows = Vec::with_capacity(matched.len());
    for (_, t, date_str, kat_name, ang_name) in matched {
        let is_income = t.tipe_arus == "Masuk";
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
            kategori_name: kat_name.to_owned(),
            anggota_name: ang_name.to_owned(),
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
    let ledger = DuesLedger::compute(state, now_utc, Some(year), state.effective_monthly_fee()).ok()?;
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
        "setMonthlyFee" => "Atur Nominal Kas",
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
        "setMonthlyFee" => format_rupiah(payload["monthlyFee"].as_i64().unwrap_or(0)),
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
    use finkas_core::models::{Anggota, LedgerState, Transaksi, DEFAULT_MONTHLY_FEE};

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

    #[test]
    fn build_dues_view_always_emits_12_cells_with_skipped_months() {
        let state = LedgerState {
            anggota: vec![Anggota {
                id_anggota: "A1".into(),
                nama_anggota: "Budi Santoso".into(),
                status_aktif: "Aktif".into(),
                tanggal_gabung: "2026-03-01".into(),
                ..Default::default()
            }],
            kas_start: "01-2026".into(),
            skipped_months: vec!["05-2026".into(), "08-2026".into()],
            transaksi: vec![Transaksi {
                id_transaksi: "T1".into(),
                tipe_arus: "Masuk".into(),
                id_anggota: "A1".into(),
                nominal: DEFAULT_MONTHLY_FEE,
                bulan_iuran: "April".into(),
                tahun_iuran: "2026".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let now = DateTime::parse_from_rfc3339("2026-09-15T05:00:00Z")
            .unwrap()
            .to_utc();
        let view = build_dues_view(&state, 2026, "", 0, &BulkSelection::default(), now);
        assert_eq!(view.rows.len(), 1);
        let cells = &view.rows[0].cells;
        assert_eq!(cells.len(), 12);
        for (idx, c) in cells.iter().enumerate() {
            assert_eq!(c.month_index, idx as i32);
            assert_eq!(c.year, 2026);
        }
        // Pre-join Jan (0) & Feb (1) -> exempt dot
        assert_eq!(cells[0].status_code, 0);
        assert_eq!(cells[0].label, "\u{00b7}");
        assert!(cells[0].is_future_or_skipped);
        assert_eq!(cells[1].status_code, 0);
        // Mar (2) -> unpaid due
        assert_eq!(cells[2].status_code, 3);
        assert_eq!(cells[2].label, "\u{00d7}");
        // Apr (3) -> paid
        assert_eq!(cells[3].status_code, 1);
        assert_eq!(cells[3].label, "\u{2713}");
        // May (4) & Aug (7) -> skipped
        assert_eq!(cells[4].status_code, 0);
        assert_eq!(cells[4].label, "\u{2212}");
        assert!(cells[4].is_future_or_skipped);
        assert_eq!(cells[7].status_code, 0);
        assert_eq!(cells[7].label, "\u{2212}");
        // Future Oct (9), Nov (10), Dec (11) -> not due yet
        assert_eq!(cells[9].status_code, 0);
        assert_eq!(cells[9].label, "\u{00b7}");
        assert!(cells[9].is_future_or_skipped);
        assert_eq!(cells[11].status_code, 0);
        // Arrears match owed due months only (Mar, Jun, Jul, Sep = 4 × 10_000)
        assert_eq!(view.rows[0].arrears_raw, 40_000);
        assert_eq!(view.paid_up_count, 0);
        assert_eq!(view.collected_pct, 20);
        let filtered = build_dues_view(&state, 2026, "other", 0, &BulkSelection::default(), now);
        assert_eq!(filtered.collected_pct, 20);
        let future = build_dues_view(&state, 2027, "", 0, &BulkSelection::default(), now);
        assert_eq!(future.collected_pct, 0);
        assert_eq!(view.unpaid_member_count, 1);
        assert_eq!(member_initials("Budi Santoso"), "BS");
        assert_eq!(member_initials("Rina"), "RI");
        assert_eq!(
            build_member_dues_cells(&state, "A1", 2026, now).len(),
            12
        );
    }

    #[test]
    fn build_priority_members_sorts_by_arrears_and_caps_at_8() {
        let mut anggota = Vec::new();
        let mut transaksi = Vec::new();
        for i in 1..=10 {
            let id = format!("A{i:02}");
            anggota.push(Anggota {
                id_anggota: id.clone(),
                nama_anggota: format!("Warga {i:02}"),
                status_aktif: "Aktif".into(),
                tanggal_gabung: "2026-01-01".into(),
                ..Default::default()
            });
            // A10 pays least (most arrears), A01 pays most (1 month arrears in Oct 2026).
            let paid_months = 10 - i;
            for m in 0..paid_months {
                transaksi.push(Transaksi {
                    id_transaksi: format!("T{i:02}-{m}"),
                    tipe_arus: "Masuk".into(),
                    id_anggota: id.clone(),
                    nominal: DEFAULT_MONTHLY_FEE,
                    bulan_iuran: NAMA_BULAN[m].into(),
                    tahun_iuran: "2026".into(),
                    ..Default::default()
                });
            }
        }
        // Make A10 partially pay Jan so arrears are 95_000 (9 unpaid + 1 partial = 10 bln).
        transaksi.push(Transaksi {
            id_transaksi: "TPART".into(),
            tipe_arus: "Masuk".into(),
            id_anggota: "A10".into(),
            nominal: 5_000,
            bulan_iuran: "Januari".into(),
            tahun_iuran: "2026".into(),
            ..Default::default()
        });
        let state = LedgerState {
            anggota,
            transaksi,
            kas_start: "01-2026".into(),
            ..Default::default()
        };
        let now = DateTime::parse_from_rfc3339("2026-10-15T05:00:00Z")
            .unwrap()
            .to_utc();
        let list = build_priority_members(&state, 2026, now);
        assert_eq!(list.len(), 8);
        assert_eq!(list[0].member_id, "A10");
        assert_eq!(list[0].arrears_raw, 95_000);
        assert_eq!(list[0].unpaid_months, 10);
        assert_eq!(list[0].next_month_index, 0);
        assert_eq!(list[0].next_month_short, "Jan");
        assert_eq!(list[7].member_id, "A03");
        // Verify strictly non-increasing arrears ordering.
        for pair in list.windows(2) {
            assert!(pair[0].arrears_raw >= pair[1].arrears_raw);
        }
    }

    #[test]
    fn build_quickpay_months_skips_paid_and_skipped_and_handles_partial() {
        let state = LedgerState {
            anggota: vec![Anggota {
                id_anggota: "A1".into(),
                nama_anggota: "Siti".into(),
                status_aktif: "Aktif".into(),
                tanggal_gabung: "2026-02-01".into(),
                ..Default::default()
            }],
            kas_start: "01-2026".into(),
            skipped_months: vec!["04-2026".into()],
            transaksi: vec![
                Transaksi {
                    id_transaksi: "T1".into(),
                    tipe_arus: "Masuk".into(),
                    id_anggota: "A1".into(),
                    nominal: DEFAULT_MONTHLY_FEE,
                    bulan_iuran: "Februari".into(),
                    tahun_iuran: "2026".into(),
                    ..Default::default()
                },
                Transaksi {
                    id_transaksi: "T2".into(),
                    tipe_arus: "Masuk".into(),
                    id_anggota: "A1".into(),
                    nominal: 4_000,
                    bulan_iuran: "Maret".into(),
                    tahun_iuran: "2026".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let now = DateTime::parse_from_rfc3339("2026-05-10T05:00:00Z")
            .unwrap()
            .to_utc();

        // Default selects earliest due payable month (Maret, partial).
        let months = build_quickpay_months(&state, "A1", 2026, None, now);
        assert!(months.iter().all(|m| m.month_index != 0)); // pre-join Jan excluded
        assert!(months.iter().all(|m| m.month_index != 1)); // paid Feb excluded
        assert!(months.iter().all(|m| m.month_index != 3)); // skipped Apr excluded
        assert_eq!(months[0].month_index, 2); // Maret
        assert!(months[0].is_partial);
        assert_eq!(months[0].remaining, 6_000);
        assert!(months[0].is_due);
        assert!(months[0].selected);
        assert_eq!(months[1].month_index, 4); // Mei
        assert!(months[1].is_due);
        assert!(!months[1].selected);
        assert_eq!(months[2].month_index, 5); // Juni (future owed)
        assert!(!months[2].is_due);

        // Explicit initial_month selects Juni instead.
        let with_init = build_quickpay_months(&state, "A1", 2026, Some(5), now);
        let selected: Vec<i32> = with_init
            .iter()
            .filter(|m| m.selected)
            .map(|m| m.month_index)
            .collect();
        assert_eq!(selected, vec![5]);
    }

    #[test]
    fn parse_wib_date_to_iso_converts_valid_wib_date_and_rejects_invalid() {
        // Explicit YYYY-MM-DD dates are pinned to WIB noon (+07:00) regardless of current time.
        let now = DateTime::parse_from_rfc3339("2026-12-21T02:30:15Z")
            .unwrap()
            .to_utc();
        assert_eq!(
            parse_wib_date_to_iso("2026-12-10", now).as_deref(),
            Some("2026-12-10T12:00:00+07:00")
        );
        let late_utc = DateTime::parse_from_rfc3339("2026-12-20T18:15:00Z")
            .unwrap()
            .to_utc();
        assert_eq!(
            parse_wib_date_to_iso("2026-12-10", late_utc).as_deref(),
            Some("2026-12-10T12:00:00+07:00")
        );
        assert_eq!(parse_wib_date_to_iso("", now), None);
        assert_eq!(parse_wib_date_to_iso("   ", now), None);
        assert_eq!(parse_wib_date_to_iso("2026-02-30", now), None);
        assert_eq!(parse_wib_date_to_iso("2026-3-5", now), None);
        assert_eq!(parse_wib_date_to_iso("10/12/2026", now), None);
        assert_eq!(parse_wib_date_to_iso("1999-01-01", now), None);
    }

    #[test]
    fn filter_history_applies_category_and_wib_month_filters() {
        let state = LedgerState {
            kategori: vec![
                Kategori {
                    group_id: String::new(),
                    id_kategori: "K-IUR".into(),
                    nama_kategori: "Iuran Rutin".into(),
                    tipe: "Masuk".into(),
                },
                Kategori {
                    group_id: String::new(),
                    id_kategori: "K-OPS".into(),
                    nama_kategori: "Operasional".into(),
                    tipe: "Keluar".into(),
                },
            ],
            transaksi: vec![
                Transaksi {
                    id_transaksi: "T1".into(),
                    timestamp: "2026-10-15T03:00:00Z".into(), // Oct 2026 WIB
                    tipe_arus: "Masuk".into(),
                    id_kategori: "K-IUR".into(),
                    nominal: 20_000,
                    keterangan: "Oktober".into(),
                    ..Default::default()
                },
                Transaksi {
                    id_transaksi: "T2".into(),
                    // 2026-10-31T18:30:00Z == 2026-11-01 01:30:00 WIB -> Nov 2026!
                    timestamp: "2026-10-31T18:30:00Z".into(),
                    tipe_arus: "Masuk".into(),
                    id_kategori: "K-IUR".into(),
                    nominal: 25_000,
                    keterangan: "Awal Nov WIB".into(),
                    ..Default::default()
                },
                Transaksi {
                    id_transaksi: "T3".into(),
                    timestamp: "2026-11-10T03:00:00Z".into(), // Nov 2026 WIB
                    tipe_arus: "Keluar".into(),
                    id_kategori: "K-OPS".into(),
                    nominal: 15_000,
                    keterangan: "Spidol".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };

        let (all, _) = filter_history(&state, "", 0, "", "");
        assert_eq!(all.len(), 3);

        let (cat_only, _) = filter_history(&state, "", 0, "K-OPS", "");
        assert_eq!(cat_only.len(), 1);
        assert_eq!(cat_only[0].id_transaksi, "T3");

        let (nov_only, _) = filter_history(&state, "", 0, "", "2026-11");
        assert_eq!(nov_only.len(), 2);
        assert_eq!(nov_only[0].id_transaksi, "T3");
        assert_eq!(nov_only[1].id_transaksi, "T2");

        let (both, _) = filter_history(&state, "", 0, "K-IUR", "2026-11");
        assert_eq!(both.len(), 1);
        assert_eq!(both[0].id_transaksi, "T2");
    }

    #[test]
    fn build_member_transactions_returns_latest_8_newest_first() {
        let mut transaksi = Vec::new();
        for i in 1..=10 {
            transaksi.push(Transaksi {
                id_transaksi: format!("TM-{i:02}"),
                timestamp: format!("2026-{i:02}-10T05:00:00Z"),
                tipe_arus: "Masuk".into(),
                id_anggota: "A1".into(),
                nominal: 10_000 * i,
                bulan_iuran: NAMA_BULAN[(i - 1) as usize].into(),
                tahun_iuran: "2026".into(),
                ..Default::default()
            });
        }
        // Unrelated member transaction should be excluded
        transaksi.push(Transaksi {
            id_transaksi: "TM-OTHER".into(),
            timestamp: "2026-12-20T05:00:00Z".into(),
            tipe_arus: "Masuk".into(),
            id_anggota: "A2".into(),
            nominal: 99_000,
            keterangan: "Lain".into(),
            ..Default::default()
        });

        let state = LedgerState {
            transaksi,
            ..Default::default()
        };
        let list = build_member_transactions(&state, "A1", 8);
        assert_eq!(list.len(), 8);
        assert_eq!(list[0].id_transaksi, "TM-10");
        assert_eq!(list[0].label, "Iuran Oktober 2026");
        assert_eq!(list[0].amount_text, "+Rp 100.000");
        assert!(list[0].is_income);
        assert_eq!(list[7].id_transaksi, "TM-03");
    }

    #[test]
    fn build_composer_members_respects_month_status_and_sorts_eligible_first() {
        // Now = 2026-04-15 UTC (billing period April 2026 WIB, kas_start = 2026-01)
        let now = DateTime::parse_from_rfc3339("2026-04-15T05:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let state = LedgerState {
            monthly_fee: 10_000,
            kas_start: "01-2026".into(),
            anggota: vec![
                Anggota {
                    id_anggota: "A-PAID".into(),
                    nama_anggota: "Alpha Lunas".into(),
                    status_aktif: "Aktif".into(),
                    ..Default::default()
                },
                Anggota {
                    id_anggota: "A-EXEMPT".into(),
                    nama_anggota: "Beta Baru".into(),
                    status_aktif: "Aktif".into(),
                    tanggal_gabung: "2026-04-01".into(),
                    ..Default::default()
                },
                Anggota {
                    id_anggota: "A-PARTIAL".into(),
                    nama_anggota: "Citra Sebagian".into(),
                    status_aktif: "Aktif".into(),
                    ..Default::default()
                },
                Anggota {
                    id_anggota: "A-UNPAID".into(),
                    nama_anggota: "Dina Belum".into(),
                    status_aktif: "Aktif".into(),
                    ..Default::default()
                },
            ],
            transaksi: vec![
                // A-PAID paid March 2026 in full
                Transaksi {
                    id_transaksi: "T-PAID".into(),
                    timestamp: "2026-03-05T05:00:00Z".into(),
                    tipe_arus: "Masuk".into(),
                    id_anggota: "A-PAID".into(),
                    nominal: 10_000,
                    bulan_iuran: "Maret".into(),
                    tahun_iuran: "2026".into(),
                    ..Default::default()
                },
                // A-PARTIAL paid Rp 4.000 for March 2026 (Sisa Rp 6.000)
                Transaksi {
                    id_transaksi: "T-PART".into(),
                    timestamp: "2026-03-06T05:00:00Z".into(),
                    tipe_arus: "Masuk".into(),
                    id_anggota: "A-PARTIAL".into(),
                    nominal: 4_000,
                    bulan_iuran: "Maret".into(),
                    tahun_iuran: "2026".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };

        // Even if paid and exempt IDs are present in `selected`, they must be forced unselected.
        let mut selected = HashSet::new();
        selected.insert("A-PAID".to_owned());
        selected.insert("A-EXEMPT".to_owned());
        selected.insert("A-PARTIAL".to_owned());

        // Month index 2 = Maret 2026
        let list = build_composer_members(&state, 2026, 2, "", &selected, now);
        assert_eq!(list.len(), 4);

        // Eligible members sorted first: A-PARTIAL (selected) then A-UNPAID
        assert_eq!(list[0].id, "A-PARTIAL");
        assert!(!list[0].disabled);
        assert_eq!(list[0].status_kind, 1);
        assert_eq!(list[0].status_label, "Sisa Rp 6.000");
        assert!(list[0].selected);

        assert_eq!(list[1].id, "A-UNPAID");
        assert!(!list[1].disabled);
        assert_eq!(list[1].status_kind, 0);
        assert_eq!(list[1].status_label, "Rp 40.000");
        assert!(!list[1].selected);

        // Disabled members sorted after eligible ones
        let paid = list.iter().find(|m| m.id == "A-PAID").unwrap();
        assert!(paid.disabled);
        assert_eq!(paid.status_kind, 2);
        assert_eq!(paid.status_label, "Lunas");
        assert!(!paid.selected);

        let exempt = list.iter().find(|m| m.id == "A-EXEMPT").unwrap();
        assert!(exempt.disabled);
        assert_eq!(exempt.status_kind, 3);
        assert_eq!(exempt.status_label, "Belum Wajib");
        assert!(!exempt.selected);

        // Verify skipped month yields "Libur" and disabled = true
        let mut skipped_state = state.clone();
        skipped_state.skipped_months = vec!["03-2026".into()];
        let skipped_list = build_composer_members(&skipped_state, 2026, 2, "", &selected, now);
        let unpaid_skipped = skipped_list.iter().find(|m| m.id == "A-UNPAID").unwrap();
        assert!(unpaid_skipped.disabled);
        assert_eq!(unpaid_skipped.status_kind, 3);
        assert_eq!(unpaid_skipped.status_label, "Libur");
        assert!(!unpaid_skipped.selected);
    }

    #[test]
    fn build_composer_members_shows_belum_bayar_when_no_arrears_for_future_month() {
        // Now = 2026-04-15 UTC, kas_start = 2026-04, member paid April 2026 in full (0 arrears)
        let now = DateTime::parse_from_rfc3339("2026-04-15T05:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let state = LedgerState {
            monthly_fee: 10_000,
            kas_start: "04-2026".into(),
            anggota: vec![Anggota {
                id_anggota: "A1".into(),
                nama_anggota: "Budi".into(),
                status_aktif: "Aktif".into(),
                ..Default::default()
            }],
            transaksi: vec![Transaksi {
                id_transaksi: "T1".into(),
                timestamp: "2026-04-05T05:00:00Z".into(),
                tipe_arus: "Masuk".into(),
                id_anggota: "A1".into(),
                nominal: 10_000,
                bulan_iuran: "April".into(),
                tahun_iuran: "2026".into(),
                ..Default::default()
            }],
            ..Default::default()
        };

        // Month index 4 = Mei 2026 (future month, unpaid, arrears == 0)
        let list = build_composer_members(&state, 2026, 4, "", &HashSet::new(), now);
        assert_eq!(list.len(), 1);
        assert!(!list[0].disabled);
        assert_eq!(list[0].status_kind, 0);
        assert_eq!(list[0].status_label, "Belum Bayar");
    }

    #[test]
    fn build_composer_members_returns_empty_on_invalid_fee_error() {
        let now = DateTime::parse_from_rfc3339("2026-04-15T05:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let state = LedgerState {
            monthly_fee: 10_000,
            kas_start: "01-2026".into(),
            anggota: vec![Anggota {
                id_anggota: "A1".into(),
                nama_anggota: "Budi".into(),
                status_aktif: "Aktif".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert!(build_composer_members_with_fee(&state, 2026, 3, "", &HashSet::new(), now, 0).is_empty());
        assert!(build_composer_members_with_fee(&state, 2026, 3, "", &HashSet::new(), now, -500).is_empty());
        assert_eq!(
            build_composer_members_with_fee(&state, 2026, 3, "", &HashSet::new(), now, 10_000).len(),
            1
        );
    }

    fn build_large_ledger(member_count: usize) -> (LedgerState, DateTime<Utc>) {
        let monthly_fee = 1_000_000i64;
        let full_count = member_count * 7 / 10;
        let ten_count = member_count * 2 / 10;
        let mut anggota = Vec::with_capacity(member_count);
        let mut transaksi = Vec::with_capacity(member_count * 12 + 340);

        for i in 0..member_count {
            let id = format!("A{:04}", i + 1);
            anggota.push(Anggota {
                id_anggota: id.clone(),
                nama_anggota: format!("Warga {:04}", i + 1),
                status_aktif: "Aktif".into(),
                tanggal_gabung: "2026-01-01".into(),
                nomor_wa: format!("0812{:08}", i + 1),
                ..Default::default()
            });

            if i < full_count {
                for m in 0..12 {
                    transaksi.push(Transaksi {
                        id_transaksi: format!("D-{:04}-{:02}", i + 1, m + 1),
                        timestamp: format!("2026-{:02}-10T05:00:00Z", m + 1),
                        tipe_arus: "Masuk".into(),
                        id_kategori: "K-IUR".into(),
                        id_anggota: id.clone(),
                        nominal: monthly_fee,
                        bulan_iuran: NAMA_BULAN[m].into(),
                        tahun_iuran: "2026".into(),
                        keterangan: format!("Iuran {}", NAMA_BULAN[m]),
                        ..Default::default()
                    });
                }
            } else if i < full_count + ten_count {
                for m in 0..10 {
                    transaksi.push(Transaksi {
                        id_transaksi: format!("D-{:04}-{:02}", i + 1, m + 1),
                        timestamp: format!("2026-{:02}-10T05:00:00Z", m + 1),
                        tipe_arus: "Masuk".into(),
                        id_kategori: "K-IUR".into(),
                        id_anggota: id.clone(),
                        nominal: monthly_fee,
                        bulan_iuran: NAMA_BULAN[m].into(),
                        tahun_iuran: "2026".into(),
                        keterangan: format!("Iuran {}", NAMA_BULAN[m]),
                        ..Default::default()
                    });
                }
            } else {
                for m in 0..9 {
                    transaksi.push(Transaksi {
                        id_transaksi: format!("D-{:04}-{:02}", i + 1, m + 1),
                        timestamp: format!("2026-{:02}-10T05:00:00Z", m + 1),
                        tipe_arus: "Masuk".into(),
                        id_kategori: "K-IUR".into(),
                        id_anggota: id.clone(),
                        nominal: monthly_fee,
                        bulan_iuran: NAMA_BULAN[m].into(),
                        tahun_iuran: "2026".into(),
                        keterangan: format!("Iuran {}", NAMA_BULAN[m]),
                        ..Default::default()
                    });
                }
                transaksi.push(Transaksi {
                    id_transaksi: format!("D-{:04}-10", i + 1),
                    timestamp: "2026-10-10T05:00:00Z".into(),
                    tipe_arus: "Masuk".into(),
                    id_kategori: "K-IUR".into(),
                    id_anggota: id.clone(),
                    nominal: monthly_fee / 2,
                    bulan_iuran: NAMA_BULAN[9].into(),
                    tahun_iuran: "2026".into(),
                    keterangan: "Iuran Oktober (sebagian)".into(),
                    ..Default::default()
                });
            }
        }

        // Prior-year opening balance: 100 * 5_000_000 = 500_000_000
        for i in 0..100 {
            transaksi.push(Transaksi {
                id_transaksi: format!("OPN-{:03}", i + 1),
                timestamp: "2025-12-15T05:00:00Z".into(),
                tipe_arus: "Masuk".into(),
                id_kategori: "K-DON".into(),
                nominal: 5_000_000,
                keterangan: "Saldo awal kas".into(),
                ..Default::default()
            });
        }

        // 2026 operational flows across 12 months: 10 income (2M) + 10 outflow (1M) per month.
        for m in 0..12 {
            for j in 0..10 {
                transaksi.push(Transaksi {
                    id_transaksi: format!("INC-{:02}-{:02}", m + 1, j + 1),
                    timestamp: format!("2026-{:02}-{:02}T06:00:00Z", m + 1, 1 + j),
                    tipe_arus: "Masuk".into(),
                    id_kategori: "K-DON".into(),
                    nominal: 2_000_000,
                    keterangan: format!("Donasi {}", NAMA_BULAN[m]),
                    ..Default::default()
                });
                let cat = if j < 6 { "K-OPS" } else { "K-PER" };
                transaksi.push(Transaksi {
                    id_transaksi: format!("OUT-{:02}-{:02}", m + 1, j + 1),
                    timestamp: format!("2026-{:02}-{:02}T07:00:00Z", m + 1, 11 + j),
                    tipe_arus: "Keluar".into(),
                    id_kategori: cat.into(),
                    nominal: 1_000_000,
                    keterangan: format!("Biaya {}", NAMA_BULAN[m]),
                    ..Default::default()
                });
            }
        }

        let state = LedgerState {
            monthly_fee,
            kas_start: "01-2026".into(),
            anggota,
            kategori: vec![
                Kategori {
                    group_id: String::new(),
                    id_kategori: "K-IUR".into(),
                    nama_kategori: "Iuran Rutin".into(),
                    tipe: "Masuk".into(),
                },
                Kategori {
                    group_id: String::new(),
                    id_kategori: "K-DON".into(),
                    nama_kategori: "Donasi".into(),
                    tipe: "Masuk".into(),
                },
                Kategori {
                    group_id: String::new(),
                    id_kategori: "K-OPS".into(),
                    nama_kategori: "Operasional".into(),
                    tipe: "Keluar".into(),
                },
                Kategori {
                    group_id: String::new(),
                    id_kategori: "K-PER".into(),
                    nama_kategori: "Perawatan".into(),
                    tipe: "Keluar".into(),
                },
            ],
            transaksi,
            ..Default::default()
        };
        let now = DateTime::parse_from_rfc3339("2026-12-15T05:00:00Z")
            .unwrap()
            .to_utc();
        (state, now)
    }

    #[test]
    fn large_scale_billion_rupiah_regression_and_metrics() {
        use std::time::Instant;

        for member_count in [100usize, 500usize] {
            let (state, now) = build_large_ledger(member_count);
            let full_count = member_count * 7 / 10;
            let ten_count = member_count * 2 / 10;
            let partial_count = member_count - full_count - ten_count;
            let m = member_count as i64;
            let monthly_fee = 1_000_000i64;

            let expected_dues = m * 12 * monthly_fee;
            let paid_dues = (full_count as i64 * 12 + ten_count as i64 * 10 + partial_count as i64 * 9)
                * monthly_fee
                + partial_count as i64 * (monthly_fee / 2);
            let expected_arrears = expected_dues - paid_dues;
            let opening_2026 = 500_000_000i64;
            let non_dues_in_2026 = 240_000_000i64;
            let outflow_2026 = 120_000_000i64;
            let total_in_2026 = paid_dues + non_dues_in_2026;
            let ending_balance = opening_2026 + total_in_2026 - outflow_2026;

            // Totals
            let t0 = Instant::now();
            let (net_all, masuk_all, keluar_all) = compute_totals(&state);
            let dt_totals = t0.elapsed();
            assert_eq!(masuk_all, opening_2026 + total_in_2026);
            assert_eq!(keluar_all, outflow_2026);
            assert_eq!(net_all, ending_balance);
            assert!(ending_balance >= 1_000_000_000);
            assert!(format_rp_mode(ending_balance, true).ends_with(" M"));

            // Dues view
            let t0 = Instant::now();
            let dues = build_dues_view(&state, 2026, "", 0, &BulkSelection::default(), now);
            let dt_dues = t0.elapsed();
            assert_eq!(dues.active_count, member_count as i32);
            assert_eq!(dues.rows.len(), member_count);
            assert_eq!(dues.paid_up_count, full_count as i32);
            assert_eq!(dues.unpaid_member_count, (ten_count + partial_count) as i32);
            assert_eq!(dues.collected_pct, 95);
            assert_eq!(dues.total_arrears_text, format_rupiah(expected_arrears));
            assert!(dues.rows.iter().all(|r| r.cells.len() == 12));
            let row_arrears_sum: i64 = dues.rows.iter().map(|r| r.arrears_raw).sum();
            assert_eq!(row_arrears_sum, expected_arrears);

            // Priority members (highest arrears first = partial_count members)
            let t0 = Instant::now();
            let priorities = build_priority_members(&state, 2026, now);
            let dt_prio = t0.elapsed();
            assert_eq!(priorities.len(), 8);
            assert_eq!(priorities[0].arrears_raw, 2_500_000);
            assert_eq!(priorities[0].unpaid_months, 3);
            assert_eq!(priorities[0].next_month_index, 9);

            // Composer members (October 2026, index 9)
            let t0 = Instant::now();
            let composer = build_composer_members(&state, 2026, 9, "", &HashSet::new(), now);
            let dt_comp = t0.elapsed();
            assert_eq!(composer.len(), member_count);
            assert_eq!(
                composer.iter().filter(|c| !c.disabled).count(),
                partial_count
            );

            // History filters
            let t0 = Instant::now();
            let (hist_all, hist_all_ui) = filter_history(&state, "", 0, "", "");
            let dt_hist_all = t0.elapsed();
            assert_eq!(hist_all.len(), state.transaksi.len());
            assert_eq!(hist_all_ui.len(), state.transaksi.len());

            let t0 = Instant::now();
            let (hist_oct, _) = filter_history(&state, "warga", 1, "K-IUR", "2026-10");
            let dt_hist_oct = t0.elapsed();
            assert_eq!(hist_oct.len(), member_count);

            let t0 = Instant::now();
            let (hist_month, _) = filter_history(&state, "", 0, "", "2026-10");
            let dt_hist_month = t0.elapsed();
            assert_eq!(hist_month.len(), member_count + 20);

            // Member recent transactions
            let t0 = Instant::now();
            let member_tx = build_member_transactions(&state, "A0001", 8);
            let dt_mem_tx = t0.elapsed();
            assert_eq!(member_tx.len(), 8);
            assert_eq!(member_tx[0].id_transaksi, "D-0001-12");

            // Stats view
            let t0 = Instant::now();
            let stats = build_stats_view(&state, 2026, now);
            let dt_stats = t0.elapsed();
            assert_eq!(stats.bars.len(), 12);
            assert_eq!(stats.compliance_pct, 95);
            assert_eq!(stats.total_in_text, format_rupiah(total_in_2026));
            assert_eq!(stats.total_out_text, format_rp_signed(outflow_2026, true));
            assert_eq!(stats.ending_balance_text, format_rupiah(ending_balance));
            assert_eq!(stats.breakdown.len(), 3);
            assert_eq!(stats.breakdown[1].label, "Operasional");
            assert_eq!(stats.breakdown[1].percent, 60);
            assert_eq!(stats.breakdown[2].label, "Perawatan");
            assert_eq!(stats.breakdown[2].percent, 40);

            // Cash report view for October 2026
            let oct_opening =
                opening_2026 + (m * 9 * monthly_fee) + (9 * 20_000_000) - (9 * 10_000_000);
            let oct_income =
                ((full_count + ten_count) as i64 * monthly_fee)
                    + (partial_count as i64 * (monthly_fee / 2))
                    + 20_000_000;
            let oct_expense = 10_000_000i64;
            let oct_net = oct_income - oct_expense;
            let oct_closing = oct_opening + oct_net;

            let t0 = Instant::now();
            let report_val = ledger_to_report_value(&state);
            let dt_report_ser = t0.elapsed();
            let t0 = Instant::now();
            let report_raw = build_monthly_cash_report(&report_val, "2026-10").unwrap();
            let dt_report_core = t0.elapsed();
            assert!(!report_raw.has_errors);

            let t0 = Instant::now();
            let report = build_cash_report_view(&state, "2026-10");
            let dt_report = t0.elapsed();
            assert!(!report.has_errors);
            assert_eq!(report.invalid_count, 0);
            assert_eq!(report.rows.len(), member_count + 20);
            assert_eq!(report.opening_text, format_rupiah(oct_opening));
            assert_eq!(report.income_text, format_rupiah(oct_income));
            assert_eq!(report.expense_text, format_rp_signed(oct_expense, true));
            assert_eq!(report.net_change_text, format_rupiah(oct_net));
            assert_eq!(report.closing_text, format_rupiah(oct_closing));
            assert_eq!(report.rows.last().unwrap().balance_text, report.closing_text);

            eprintln!(
                "[perf {}m/{}tx] totals={:.2}ms dues={:.2}ms prio={:.2}ms comp={:.2}ms \
                 hist_all={:.2}ms hist_oct_q={:.2}ms hist_oct={:.2}ms mem_tx={:.2}ms \
                 stats={:.2}ms report={:.2}ms (ser={:.2}ms core={:.2}ms)",
                member_count,
                state.transaksi.len(),
                dt_totals.as_secs_f64() * 1000.0,
                dt_dues.as_secs_f64() * 1000.0,
                dt_prio.as_secs_f64() * 1000.0,
                dt_comp.as_secs_f64() * 1000.0,
                dt_hist_all.as_secs_f64() * 1000.0,
                dt_hist_oct.as_secs_f64() * 1000.0,
                dt_hist_month.as_secs_f64() * 1000.0,
                dt_mem_tx.as_secs_f64() * 1000.0,
                dt_stats.as_secs_f64() * 1000.0,
                dt_report.as_secs_f64() * 1000.0,
                dt_report_ser.as_secs_f64() * 1000.0,
                dt_report_core.as_secs_f64() * 1000.0,
            );
        }
    }
}
