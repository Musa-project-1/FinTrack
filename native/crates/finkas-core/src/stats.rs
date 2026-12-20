use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;

use crate::accounting::parse_jakarta_timestamp;
use crate::dues::DuesLedger;
use crate::models::{LedgerState, DEFAULT_MONTHLY_FEE, NAMA_BULAN, NAMA_BULAN_SINGKAT};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonthStat {
    pub index: usize,
    pub short_name: String,
    pub label: String,
    pub inflow: i64,
    pub outflow: i64,
    pub running_balance: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CategoryBreakdown {
    pub label: String,
    pub amount: i64,
    pub percent: i64,
    pub is_compliance: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatsSummary {
    pub year: i32,
    pub compliance_pct: i64,
    pub max_bar_ceiling: i64,
    pub min_running: i64,
    pub max_running: i64,
    pub grid_ticks: Vec<(f32, String)>,
    pub months: Vec<MonthStat>,
    pub breakdown: Vec<CategoryBreakdown>,
}

fn format_axis_tick(val: f64) -> String {
    if val == 0.0 {
        return "0".to_owned();
    }
    if val.abs() >= 1_000_000.0 {
        let s = format!("{:.1}", val / 1_000_000.0);
        let trimmed = s.strip_suffix(".0").unwrap_or(&s).replace('.', ",");
        format!("{trimmed}jt")
    } else {
        format!("{}rb", (val / 1000.0).round() as i64)
    }
}

fn nice_axis_ceiling(raw_max: i64, ticks: i64) -> i64 {
    let safe_max = raw_max.max(ticks) as f64;
    let raw_step = safe_max / ticks as f64;
    let mag = 10f64.powf(raw_step.log10().floor());
    let norm = raw_step / mag;
    let mult = [1.0, 2.0, 2.5, 5.0, 10.0]
        .into_iter()
        .find(|&m| m >= norm - 1e-9)
        .unwrap_or(10.0);
    (mult * mag * ticks as f64).round() as i64
}

impl StatsSummary {
    /// Exact Rust port of `src/svelte/stores/stats-model.ts`.
    pub fn compute(state: &LedgerState, active_year: i32, now_utc: DateTime<Utc>) -> Self {
        let mut in_amounts = [0i64; 12];
        let mut out_amounts = [0i64; 12];
        let mut out_categories: HashMap<String, i64> = HashMap::new();
        let mut opening = 0i64;

        for row in &state.transaksi {
            if row.timestamp.trim().is_empty() {
                continue;
            }
            let Some(parsed) = parse_jakarta_timestamp(&Value::String(row.timestamp.clone()))
            else {
                continue;
            };
            let incoming = match row.tipe_arus.as_str() {
                "Masuk" => true,
                "Keluar" => false,
                _ => continue,
            };
            if parsed.year < active_year {
                opening += if incoming { row.nominal } else { -row.nominal };
                continue;
            }
            if parsed.year != active_year {
                continue;
            }
            let idx = (parsed.month - 1) as usize;
            if incoming {
                in_amounts[idx] += row.nominal;
            } else {
                out_amounts[idx] += row.nominal;
                *out_categories.entry(row.id_kategori.clone()).or_insert(0) += row.nominal;
            }
        }

        let mut running = opening;
        let mut months = Vec::with_capacity(12);
        let mut max_bar_raw = 100_000i64;
        let mut min_running = 0i64;
        let mut max_running = 100_000i64;

        for i in 0..12 {
            running += in_amounts[i] - out_amounts[i];
            max_bar_raw = max_bar_raw.max(in_amounts[i]).max(out_amounts[i]);
            min_running = min_running.min(running);
            max_running = max_running.max(running);
            months.push(MonthStat {
                index: i,
                short_name: NAMA_BULAN_SINGKAT[i].to_owned(),
                label: format!("{} {active_year}", NAMA_BULAN[i]),
                inflow: in_amounts[i],
                outflow: out_amounts[i],
                running_balance: running,
            });
        }

        let max_bar_ceiling = nice_axis_ceiling(max_bar_raw, 3);
        let grid_ticks = (0..4)
            .map(|i| {
                let ratio = (3 - i) as f32 / 3.0;
                let label = format_axis_tick(max_bar_ceiling as f64 * (3 - i) as f64 / 3.0);
                (ratio, label)
            })
            .collect();

        let ledger = DuesLedger::compute(state, now_utc, Some(active_year), DEFAULT_MONTHLY_FEE)
            .expect("default fee valid");
        let expected: i64 = ledger.members.iter().map(|m| m.expected_total).sum();
        let paid: i64 = ledger.members.iter().map(|m| m.paid_total).sum();
        let compliance_pct = if expected > 0 {
            ((100.0 * paid as f64) / expected as f64).round() as i64
        } else {
            0
        };

        let mut breakdown = vec![CategoryBreakdown {
            label: "Kepatuhan Iuran Grup".to_owned(),
            amount: paid,
            percent: compliance_pct,
            is_compliance: true,
        }];

        let total_out: i64 = out_amounts.iter().sum();
        let cat_names: HashMap<&str, &str> = state
            .kategori
            .iter()
            .map(|k| (k.id_kategori.as_str(), k.nama_kategori.as_str()))
            .collect();
        let mut sorted_cats: Vec<(String, i64)> = out_categories.into_iter().collect();
        sorted_cats.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

        for (id, amount) in sorted_cats {
            let percent = if total_out > 0 {
                ((100.0 * amount as f64) / total_out as f64).round() as i64
            } else {
                0
            };
            let label = cat_names
                .get(id.as_str())
                .copied()
                .filter(|s| !s.is_empty())
                .unwrap_or(if id.is_empty() { "Operasional" } else { &id })
                .to_owned();
            breakdown.push(CategoryBreakdown {
                label,
                amount,
                percent,
                is_compliance: false,
            });
        }

        Self {
            year: active_year,
            compliance_pct,
            max_bar_ceiling,
            min_running,
            max_running,
            grid_ticks,
            months,
            breakdown,
        }
    }

    pub fn compute_now(state: &LedgerState, active_year: i32) -> Self {
        Self::compute(state, active_year, Utc::now())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{Anggota, Kategori, Transaksi};

    #[test]
    fn stats_summary_computes_opening_running_compliance_and_breakdown() {
        let state = LedgerState {
            kas_start: "01-2026".into(),
            anggota: vec![Anggota {
                id_anggota: "A1".into(),
                nama_anggota: "Rina".into(),
                status_aktif: "Aktif".into(),
                ..Default::default()
            }],
            kategori: vec![
                Kategori {
                    id_kategori: "K-SNACK".into(),
                    nama_kategori: "Konsumsi".into(),
                    tipe: "Keluar".into(),
                    ..Default::default()
                },
                Kategori {
                    id_kategori: "K-ATK".into(),
                    nama_kategori: "ATK".into(),
                    tipe: "Keluar".into(),
                    ..Default::default()
                },
            ],
            transaksi: vec![
                // Prior year opening balance = +50_000 (WIB 2025-12-31)
                Transaksi {
                    id_transaksi: "P1".into(),
                    timestamp: "2025-12-31T10:00:00Z".into(),
                    tipe_arus: "Masuk".into(),
                    nominal: 50_000,
                    ..Default::default()
                },
                // 2025-12-31T18:00:00Z is 2026-01-01 01:00 WIB -> counts in Jan 2026!
                Transaksi {
                    id_transaksi: "T1".into(),
                    timestamp: "2025-12-31T18:00:00Z".into(),
                    tipe_arus: "Masuk".into(),
                    id_anggota: "A1".into(),
                    bulan_iuran: "Januari".into(),
                    tahun_iuran: "2026".into(),
                    nominal: 10_000,
                    ..Default::default()
                },
                Transaksi {
                    id_transaksi: "T2".into(),
                    timestamp: "2026-02-10T05:00:00Z".into(),
                    tipe_arus: "Keluar".into(),
                    id_kategori: "K-SNACK".into(),
                    nominal: 30_000,
                    ..Default::default()
                },
                Transaksi {
                    id_transaksi: "T3".into(),
                    timestamp: "2026-02-12T05:00:00Z".into(),
                    tipe_arus: "Keluar".into(),
                    id_kategori: "K-ATK".into(),
                    nominal: 10_000,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };

        let now = DateTime::parse_from_rfc3339("2026-02-20T05:00:00Z")
            .unwrap()
            .to_utc();
        let summary = StatsSummary::compute(&state, 2026, now);

        assert_eq!(summary.months[0].inflow, 10_000);
        assert_eq!(summary.months[0].running_balance, 60_000);
        assert_eq!(summary.months[1].outflow, 40_000);
        assert_eq!(summary.months[1].running_balance, 20_000);
        assert_eq!(summary.compliance_pct, 50);
        assert_eq!(summary.max_bar_ceiling, 150_000);
        assert_eq!(summary.grid_ticks.len(), 4);
        assert_eq!(summary.grid_ticks[0].1, "150rb");
        assert_eq!(summary.grid_ticks[3].1, "0");
        assert_eq!(summary.breakdown.len(), 3);
        assert!(summary.breakdown[0].is_compliance);
        assert_eq!(summary.breakdown[1].label, "Konsumsi");
        assert_eq!(summary.breakdown[1].percent, 75);
        assert_eq!(summary.breakdown[2].label, "ATK");
        assert_eq!(summary.breakdown[2].percent, 25);
    }
}
