use chrono::{DateTime, Datelike, FixedOffset, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

use crate::accounting::parse_jakarta_timestamp;
use crate::models::{
    Anggota, LedgerState, Transaksi, GROUP_START_MONTH, GROUP_START_YEAR, NAMA_BULAN,
};

fn wib_offset() -> FixedOffset {
    FixedOffset::east_opt(7 * 3600).expect("valid UTC+7 offset")
}

fn ordinal(month_index: usize, year: i32) -> i32 {
    year * 12 + month_index as i32
}

/// Billing calendar period in WIB (`Asia/Jakarta`, UTC+7), independent of host timezone.
/// Returns `(year, month_index_0_based)`.
pub fn wib_billing_period(dt: DateTime<Utc>) -> (i32, usize) {
    let local = dt.with_timezone(&wib_offset());
    (local.year(), local.month0() as usize)
}

/// Parse `MM-YYYY` kas start string into `(year, month_index_0_based)`.
/// Validates month in `01..=12` and year in `2000..=2100`.
pub fn parse_kas_start(raw: &str) -> Option<(i32, usize)> {
    let trimmed = raw.trim();
    let (mm_str, yyyy_str) = trimmed.split_once('-')?;
    if mm_str.len() != 2 || yyyy_str.len() != 4 {
        return None;
    }
    if !mm_str.bytes().all(|b| b.is_ascii_digit())
        || !yyyy_str.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let month: usize = mm_str.parse().ok()?;
    let year: i32 = yyyy_str.parse().ok()?;
    if !(1..=12).contains(&month) || !(2000..=2100).contains(&year) {
        return None;
    }
    Some((year, month - 1))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DuesStatus {
    Exempt,
    Paid,
    Partial,
    Unpaid,
}

impl DuesStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Exempt => "exempt",
            Self::Paid => "paid",
            Self::Partial => "partial",
            Self::Unpaid => "unpaid",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Exempt => "Tidak ditagih",
            Self::Paid => "Lunas",
            Self::Partial => "Sebagian",
            Self::Unpaid => "Belum bayar",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DuesMonth {
    pub month_index: usize,
    pub year: i32,
    pub paid: i64,
    pub owed: bool,
    pub skipped: bool,
    pub due: bool,
    pub remaining: i64,
    pub credited: i64,
    pub status: DuesStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemberDuesSummary {
    pub member_id: String,
    pub member_name: String,
    pub nomor_wa: String,
    pub months: Vec<DuesMonth>,
    pub expected_total: i64,
    pub paid_total: i64,
    pub arrears: i64,
    pub unpaid_months: usize,
    pub partial_months: usize,
}

#[derive(Debug, Clone)]
pub struct DuesLedger {
    paid_map: HashMap<(String, usize, i32), i64>,
    first_ordinal: i32,
    last_ordinal: i32,
    skips: HashSet<String>,
    year_filter: Option<i32>,
    pub monthly_fee: i64,
    pub members: Vec<MemberDuesSummary>,
    pub unpaid_count: usize,
    pub arrears: i64,
}

impl DuesLedger {
    /// Total credited dues and percentage of the amount owed for this ledger's year.
    pub fn collection_progress(&self) -> (i64, i64) {
        let expected: i64 = self.members.iter().map(|m| m.expected_total).sum();
        let paid: i64 = self.members.iter().map(|m| m.paid_total).sum();
        let compliance_pct = if expected > 0 {
            ((100.0 * paid as f64) / expected as f64).round() as i64
        } else {
            0
        };
        (paid, compliance_pct)
    }

    /// Compute the amount-based dues ledger matching `src/svelte/core/dues.ts:createDuesLedger`.
    pub fn compute(
        state: &LedgerState,
        now_utc: DateTime<Utc>,
        year_filter: Option<i32>,
        monthly_fee: i64,
    ) -> Result<Self, &'static str> {
        if monthly_fee <= 0 {
            return Err("Tarif iuran tidak valid.");
        }

        let mut paid_map: HashMap<(String, usize, i32), i64> = HashMap::new();
        for t in &state.transaksi {
            if t.tipe_arus != "Masuk" || t.id_anggota.is_empty() || t.id_anggota == "-" {
                continue;
            }
            let Some(idx) = NAMA_BULAN.iter().position(|&m| m == t.bulan_iuran) else {
                continue;
            };
            let year_str = t.tahun_iuran.trim();
            if year_str.len() != 4 || !year_str.bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }
            let Ok(period_year) = year_str.parse::<i32>() else {
                continue;
            };
            if t.nominal <= 0 {
                continue;
            }
            let key = (t.id_anggota.clone(), idx, period_year);
            *paid_map.entry(key).or_insert(0) += t.nominal;
        }

        let (start_year, start_month_idx) = parse_kas_start(&state.kas_start)
            .unwrap_or((GROUP_START_YEAR, (GROUP_START_MONTH - 1) as usize));
        let first_ordinal = ordinal(start_month_idx, start_year);
        let (cur_year, cur_month_idx) = wib_billing_period(now_utc);
        let last_ordinal = ordinal(cur_month_idx, cur_year);
        let skips: HashSet<String> = state.skipped_months.iter().cloned().collect();

        let mut ledger = Self {
            paid_map,
            first_ordinal,
            last_ordinal,
            skips,
            year_filter,
            monthly_fee,
            members: Vec::new(),
            unpaid_count: 0,
            arrears: 0,
        };

        let members: Vec<MemberDuesSummary> = state
            .anggota
            .iter()
            .filter(|a| a.status_aktif == "Aktif")
            .map(|a| ledger.summarize(a))
            .collect();
        ledger.unpaid_count = members.iter().filter(|m| m.arrears > 0).count();
        ledger.arrears = members.iter().map(|m| m.arrears).sum();
        ledger.members = members;
        Ok(ledger)
    }

    pub fn compute_default(state: &LedgerState, year_filter: Option<i32>) -> Self {
        Self::compute(state, Utc::now(), year_filter, state.effective_monthly_fee())
            .expect("effective monthly fee is positive")
    }

    pub fn get_month(&self, member: &Anggota, month_index: usize, period_year: i32) -> DuesMonth {
        let total = self
            .paid_map
            .get(&(member.id_anggota.clone(), month_index, period_year))
            .copied()
            .unwrap_or(0);

        let mut join_ordinal = i32::MIN;
        if !member.tanggal_gabung.trim().is_empty() {
            if let Some(parsed) =
                parse_jakarta_timestamp(&Value::String(member.tanggal_gabung.clone()))
            {
                join_ordinal = ordinal((parsed.month - 1) as usize, parsed.year);
            }
        }

        let period = ordinal(month_index, period_year);
        let skip_key = format!("{:02}-{period_year}", month_index + 1);
        let skipped = self.skips.contains(&skip_key);
        let owed = period >= self.first_ordinal && period >= join_ordinal && !skipped;
        let due = owed && period <= self.last_ordinal;
        let remaining = if owed {
            (self.monthly_fee - total).max(0)
        } else {
            0
        };
        let credited = if owed {
            self.monthly_fee.min(total)
        } else {
            0
        };
        let status = if !owed {
            DuesStatus::Exempt
        } else if total >= self.monthly_fee {
            DuesStatus::Paid
        } else if total > 0 {
            DuesStatus::Partial
        } else {
            DuesStatus::Unpaid
        };

        DuesMonth {
            month_index,
            year: period_year,
            paid: total,
            owed,
            skipped,
            due,
            remaining,
            credited,
            status,
        }
    }

    pub fn summarize(&self, member: &Anggota) -> MemberDuesSummary {
        let from = match self.year_filter {
            None => self.first_ordinal,
            Some(y) => self.first_ordinal.max(ordinal(0, y)),
        };
        let to = match self.year_filter {
            None => self.last_ordinal,
            Some(y) => self.last_ordinal.min(ordinal(11, y)),
        };
        let mut months = Vec::new();
        if from <= to {
            for n in from..=to {
                let m_idx = n.rem_euclid(12) as usize;
                let y = n.div_euclid(12);
                let dm = self.get_month(member, m_idx, y);
                if dm.owed {
                    months.push(dm);
                }
            }
        }
        let expected_total = (months.len() as i64) * self.monthly_fee;
        let paid_total = months.iter().map(|m| m.credited).sum();
        let arrears = months.iter().map(|m| m.remaining).sum();
        let unpaid_months = months.iter().filter(|m| m.remaining > 0).count();
        let partial_months = months
            .iter()
            .filter(|m| m.status == DuesStatus::Partial)
            .count();
        MemberDuesSummary {
            member_id: member.id_anggota.clone(),
            member_name: member.nama_anggota.clone(),
            nomor_wa: member.nomor_wa.clone(),
            months,
            expected_total,
            paid_total,
            arrears,
            unpaid_months,
            partial_months,
        }
    }
}

/// Total positive incoming contribution recorded for a member across all transactions.
pub fn member_total_contribution(transaksi: &[Transaksi], member_id: &str) -> i64 {
    if member_id.is_empty() || member_id == "-" {
        return 0;
    }
    transaksi
        .iter()
        .filter(|t| t.tipe_arus == "Masuk" && t.id_anggota == member_id && t.nominal > 0)
        .map(|t| t.nominal)
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{Anggota, LedgerState, Transaksi, DEFAULT_MONTHLY_FEE};

    fn dt(rfc3339: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(rfc3339).unwrap().to_utc()
    }

    #[test]
    fn wib_billing_period_crosses_month_at_1700_utc() {
        assert_eq!(wib_billing_period(dt("2026-10-31T16:59:59Z")), (2026, 9));
        assert_eq!(wib_billing_period(dt("2026-10-31T17:00:00Z")), (2026, 10));
        assert_eq!(parse_kas_start("01-2026"), Some((2026, 0)));
        assert_eq!(parse_kas_start("12-2025"), Some((2025, 11)));
        assert_eq!(parse_kas_start("13-2026"), None);
        assert_eq!(parse_kas_start("01-1999"), None);
        assert_eq!(parse_kas_start("1-2026"), None);
    }

    #[test]
    fn dues_ledger_handles_partial_skip_join_and_non_dues() {
        let state = LedgerState {
            kas_start: "01-2026".into(),
            skipped_months: vec!["02-2026".into()],
            anggota: vec![
                Anggota {
                    id_anggota: "ANG-1".into(),
                    nama_anggota: "Andi".into(),
                    status_aktif: "Aktif".into(),
                    ..Default::default()
                },
                Anggota {
                    id_anggota: "ANG-2".into(),
                    nama_anggota: "Budi".into(),
                    status_aktif: "Aktif".into(),
                    tanggal_gabung: "2026-03-05T00:00:00Z".into(),
                    ..Default::default()
                },
                Anggota {
                    id_anggota: "ANG-3".into(),
                    nama_anggota: "Nonaktif".into(),
                    status_aktif: "Nonaktif".into(),
                    ..Default::default()
                },
            ],
            transaksi: vec![
                Transaksi {
                    id_transaksi: "T1".into(),
                    tipe_arus: "Masuk".into(),
                    id_anggota: "ANG-1".into(),
                    bulan_iuran: "Januari".into(),
                    tahun_iuran: "2026".into(),
                    nominal: 6_000,
                    ..Default::default()
                },
                Transaksi {
                    id_transaksi: "T2".into(),
                    tipe_arus: "Masuk".into(),
                    id_anggota: "ANG-1".into(),
                    bulan_iuran: "Januari".into(),
                    tahun_iuran: "2026".into(),
                    nominal: 4_000,
                    ..Default::default()
                },
                Transaksi {
                    id_transaksi: "T3".into(),
                    tipe_arus: "Masuk".into(),
                    id_anggota: "ANG-1".into(),
                    bulan_iuran: "Maret".into(),
                    tahun_iuran: "2026".into(),
                    nominal: 3_000,
                    ..Default::default()
                },
                // Non-dues income must not settle dues
                Transaksi {
                    id_transaksi: "T4".into(),
                    tipe_arus: "Masuk".into(),
                    id_anggota: "ANG-2".into(),
                    bulan_iuran: "-".into(),
                    tahun_iuran: "-".into(),
                    nominal: 50_000,
                    ..Default::default()
                },
                // Outflow must not credit dues
                Transaksi {
                    id_transaksi: "T5".into(),
                    tipe_arus: "Keluar".into(),
                    id_anggota: "ANG-2".into(),
                    bulan_iuran: "Maret".into(),
                    tahun_iuran: "2026".into(),
                    nominal: 10_000,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };

        let ledger =
            DuesLedger::compute(&state, dt("2026-03-20T05:00:00Z"), None, DEFAULT_MONTHLY_FEE)
                .unwrap();
        assert_eq!(ledger.members.len(), 2);

        let andi = &ledger.members[0];
        assert_eq!(andi.expected_total, 20_000); // Jan & Mar (Feb skipped)
        assert_eq!(andi.paid_total, 13_000);
        assert_eq!(andi.arrears, 7_000);
        assert_eq!(andi.unpaid_months, 1);
        assert_eq!(andi.partial_months, 1);
        assert_eq!(andi.months[0].status, DuesStatus::Paid);
        assert_eq!(andi.months[1].status, DuesStatus::Partial);

        let feb = ledger.get_month(&state.anggota[0], 1, 2026);
        assert_eq!(feb.status, DuesStatus::Exempt);
        assert!(feb.skipped);

        let budi = &ledger.members[1];
        assert_eq!(budi.expected_total, 10_000); // Only Mar due to join date
        assert_eq!(budi.paid_total, 0);
        assert_eq!(budi.arrears, 10_000);

        assert_eq!(ledger.unpaid_count, 2);
        assert_eq!(ledger.arrears, 17_000);
        assert_eq!(member_total_contribution(&state.transaksi, "ANG-2"), 50_000);
    }
}
