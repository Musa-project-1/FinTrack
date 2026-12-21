use chrono::{DateTime, Utc};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

use crate::accounting::{escape_csv_formula, parse_jakarta_timestamp, CashReport};
use crate::dues::{wib_billing_period, DuesLedger, DuesStatus};
use crate::models::{
    escape_html, format_rp, format_rp_i128, format_wib_datetime, format_wib_datetime_long,
    is_unsynced_temp_id, normalize_payment_account, LedgerState, Transaksi, NAMA_BULAN,
};

const BLOCKED_REPORT_HTML: &str =
    "Laporan kas memiliki transaksi invalid. Cetak laporan dibatalkan demi integritas pembukuan.";

/// Export transaction history as UTF-8 BOM semicolon-delimited CSV with formula neutralization.
pub fn export_history_csv(state: &LedgerState, transactions: &[Transaksi]) -> String {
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

    let header = [
        "ID Transaksi",
        "Waktu",
        "Tipe Arus",
        "Kategori",
        "Anggota",
        "Bulan Iuran",
        "Tahun Iuran",
        "Nominal",
        "Keterangan",
    ]
    .map(|h| escape_csv_formula(h, false))
    .join(";");

    let mut sorted: Vec<(&Transaksi, i64, String)> = transactions
        .iter()
        .map(|t| {
            let parsed = parse_jakarta_timestamp(&Value::String(t.timestamp.clone()));
            let epoch = parsed.as_ref().map(|p| p.epoch_ms).unwrap_or(0);
            let waktu = parsed.map(|p| p.full_str).unwrap_or_else(|| "—".to_owned());
            (t, epoch, waktu)
        })
        .collect();
    sorted.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.id_transaksi.cmp(&b.0.id_transaksi)));

    let mut lines = Vec::with_capacity(sorted.len() + 1);
    lines.push(header);

    for (row, _, waktu) in sorted {
        let kat = kat_map
            .get(row.id_kategori.as_str())
            .copied()
            .filter(|s| !s.is_empty())
            .unwrap_or(if row.id_kategori.is_empty() {
                "-"
            } else {
                row.id_kategori.as_str()
            });
        let ang = if row.id_anggota.is_empty() || row.id_anggota == "-" {
            "-"
        } else {
            ang_map
                .get(row.id_anggota.as_str())
                .copied()
                .filter(|s| !s.is_empty())
                .unwrap_or("-")
        };
        let bulan = if row.bulan_iuran.is_empty() {
            "-"
        } else {
            row.bulan_iuran.as_str()
        };
        let tahun = if row.tahun_iuran.is_empty() {
            "-"
        } else {
            row.tahun_iuran.as_str()
        };

        lines.push(
            [
                escape_csv_formula(&row.id_transaksi, false),
                escape_csv_formula(&waktu, false),
                escape_csv_formula(&row.tipe_arus, false),
                escape_csv_formula(kat, false),
                escape_csv_formula(ang, false),
                escape_csv_formula(bulan, false),
                escape_csv_formula(tahun, false),
                row.nominal.to_string(),
                escape_csv_formula(&row.keterangan, false),
            ]
            .join(";"),
        );
    }

    format!("\u{feff}{}", lines.join("\r\n"))
}

/// Build the WhatsApp reminder message for members with unpaid dues.
/// Returns `None` when all active members are paid up.
pub fn build_dues_reminder_wa(
    state: &LedgerState,
    group_name: &str,
    now_utc: DateTime<Utc>,
) -> Option<String> {
    let ledger = DuesLedger::compute(state, now_utc, None, state.effective_monthly_fee()).ok()?;
    let mut unpaid: Vec<_> = ledger
        .members
        .iter()
        .filter(|m| m.arrears > 0)
        .collect();
    if unpaid.is_empty() {
        return None;
    }
    unpaid.sort_by(|a, b| {
        a.member_name
            .to_lowercase()
            .cmp(&b.member_name.to_lowercase())
    });

    let (end_year, end_month_idx) = wib_billing_period(now_utc);
    let header_target = if group_name.trim().is_empty() {
        "uang kas kelas".to_owned()
    } else {
        format!("uang kas {}", group_name.trim())
    };
    let mut parts = vec![format!(
        "Halo teman-teman, pengingat {header_target} sampai bulan {} {end_year} ya! \u{1F4B8}",
        NAMA_BULAN[end_month_idx]
    )];

    let mut seen_skip = HashSet::new();
    let mut skipped_names = Vec::new();
    for key in &state.skipped_months {
        if let Some((mm, _)) = key.split_once('-') {
            if let Ok(m) = mm.parse::<usize>() {
                if (1..=12).contains(&m) && seen_skip.insert(m) {
                    skipped_names.push(NAMA_BULAN[m - 1]);
                }
            }
        }
    }
    if !skipped_names.is_empty() {
        let last = skipped_names.pop().unwrap();
        let joined = if skipped_names.is_empty() {
            last.to_owned()
        } else {
            format!("{} dan {last}", skipped_names.join(", "))
        };
        parts.push(format!("(Catatan: Kas bulan {joined} libur)"));
    }

    parts.push("Berikut daftar yang masih ada tunggakan:\n".to_owned());
    let lines: Vec<String> = unpaid
        .iter()
        .enumerate()
        .map(|(i, m)| {
            format!(
                "{}. {} - {} (kurang {} bulan)",
                i + 1,
                m.member_name,
                format_rp(m.arrears),
                m.unpaid_months
            )
        })
        .collect();
    parts.push(lines.join("\n"));
    parts.push("\nYuk segera dilunasin ke bendahara! Terima kasih \u{1F64F}".to_owned());
    Some(parts.join("\n"))
}

/// Build the WhatsApp monthly recap message in WIB (`Asia/Jakarta`).
pub fn build_monthly_recap_wa(state: &LedgerState, now_utc: DateTime<Utc>) -> String {
    let (year, month_idx) = wib_billing_period(now_utc);
    let bulan = NAMA_BULAN[month_idx];
    let month_key = format!("{:02}-{year}", month_idx + 1);
    let is_skipped = state.skipped_months.iter().any(|k| k == &month_key);

    let mut masuk = 0i64;
    let mut keluar = 0i64;
    let mut total_masuk = 0i64;
    let mut total_keluar = 0i64;
    for t in &state.transaksi {
        let in_month = parse_jakarta_timestamp(&Value::String(t.timestamp.clone()))
            .is_some_and(|p| p.year == year && (p.month - 1) as usize == month_idx);
        match t.tipe_arus.as_str() {
            "Masuk" => {
                total_masuk += t.nominal;
                if in_month {
                    masuk += t.nominal;
                }
            }
            "Keluar" => {
                total_keluar += t.nominal;
                if in_month {
                    keluar += t.nominal;
                }
            }
            _ => {}
        }
    }

    let ledger = DuesLedger::compute(state, now_utc, None, state.effective_monthly_fee())
        .expect("effective monthly fee valid");
    let active: Vec<_> = state
        .anggota
        .iter()
        .filter(|a| a.status_aktif == "Aktif")
        .collect();
    let paid_count = active
        .iter()
        .filter(|a| ledger.get_month(a, month_idx, year).status == DuesStatus::Paid)
        .count();
    let belum: Vec<&str> = active
        .iter()
        .filter(|a| ledger.get_month(a, month_idx, year).remaining > 0)
        .map(|a| a.nama_anggota.as_str())
        .collect();

    let mut lines = vec![
        format!("*Rekap Kas {bulan} {year}*"),
        format!("Masuk: {} ({paid_count}/{} anggota)", format_rp(masuk), active.len()),
        format!("Keluar: {}", format_rp(keluar)),
        format!("Saldo kas: {}", format_rp(total_masuk - total_keluar)),
    ];
    if is_skipped {
        lines.push("(Bulan libur: tidak ada iuran)".to_owned());
    } else if !belum.is_empty() {
        lines.push(format!("Belum lunas: {}", belum.join(", ")));
    } else {
        lines.push("Semua anggota sudah lunas. Terima kasih!".to_owned());
    }
    lines.join("\n")
}

/// Build self-pay transfer draft and `wa.me` link matching `src/svelte/handlers/self-pay.ts`.
/// Returns `Some((total, draft_text, wa_url))`.
pub fn build_self_pay_draft(
    state: &LedgerState,
    group_name: &str,
    member_id: &str,
    year: i32,
    month_indices: &[usize],
    now_utc: DateTime<Utc>,
) -> Option<(i64, String, String)> {
    let member = state
        .anggota
        .iter()
        .find(|a| a.id_anggota == member_id && a.status_aktif == "Aktif")?;
    let ledger = DuesLedger::compute(state, now_utc, None, state.effective_monthly_fee()).ok()?;

    let mut seen = HashSet::new();
    let mut selected = Vec::new();
    for &idx in month_indices {
        if idx < 12 && seen.insert(idx) {
            let m = ledger.get_month(member, idx, year);
            if m.remaining > 0 {
                selected.push(m);
            }
        }
    }
    selected.sort_by_key(|m| m.month_index);
    if selected.is_empty() {
        return None;
    }

    let total: i64 = selected.iter().map(|m| m.remaining).sum();
    let account = state
        .payment_account
        .as_ref()
        .map(normalize_payment_account)
        .unwrap_or_default();
    let transfer = if !account.bank.is_empty() && !account.number.is_empty() {
        if account.holder.is_empty() {
            format!("{} · {}", account.bank, account.number)
        } else {
            format!("{} · {} · a.n. {}", account.bank, account.number, account.holder)
        }
    } else {
        String::new()
    };

    let group_label = if group_name.trim().is_empty() {
        "Finkas"
    } else {
        group_name.trim()
    };
    let mut lines = vec![
        format!("Konfirmasi pembayaran iuran — {group_label}"),
        format!("Nama: {}", member.nama_anggota),
    ];
    for m in &selected {
        lines.push(format!(
            "• {} {}: {}",
            NAMA_BULAN[m.month_index],
            m.year,
            format_rp(m.remaining)
        ));
    }
    lines.push(format!("Total transfer: {}", format_rp(total)));
    if !transfer.is_empty() {
        lines.push(format!("Rekening kas: {transfer}"));
    }
    lines.push("Mohon periksa transfer dan catat pembayaran saya. Terima kasih.".to_owned());

    let text = lines.join("\n");
    let encoded = encode_uri_component(&text);
    let wa_url = format!("https://wa.me/{}?text={encoded}", account.whatsapp);
    Some((total, text, wa_url))
}

/// Percent-encode a string following JS `encodeURIComponent` (`%20` for spaces, not `+`).
fn encode_uri_component(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len() * 2);
    for &b in input.as_bytes() {
        let is_unreserved = b.is_ascii_alphanumeric()
            || matches!(b, b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')');
        if is_unreserved {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        }
    }
    out
}

fn receipt_rows(state: &LedgerState, trx: &Transaksi, pending: bool) -> Vec<(&'static str, String)> {
    let kat_name = state
        .kategori
        .iter()
        .find(|k| k.id_kategori == trx.id_kategori)
        .map(|k| k.nama_kategori.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("—");
    let mut rows = vec![
        (
            "Keterangan",
            if trx.keterangan.is_empty() {
                "—".to_owned()
            } else {
                trx.keterangan.clone()
            },
        ),
        ("Kategori", kat_name.to_owned()),
    ];
    if !trx.id_anggota.is_empty() && trx.id_anggota != "-" {
        let ang_name = state
            .anggota
            .iter()
            .find(|a| a.id_anggota == trx.id_anggota)
            .map(|a| a.nama_anggota.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("—");
        rows.push(("Anggota", ang_name.to_owned()));
    }
    if !trx.bulan_iuran.is_empty() && trx.bulan_iuran != "-" {
        rows.push((
            "Periode",
            format!("{} {}", trx.bulan_iuran, trx.tahun_iuran),
        ));
    }
    rows.push((
        "Dicatat Oleh",
        if pending {
            "Antrean perangkat"
        } else {
            "Pengurus kas"
        }
        .to_owned(),
    ));
    rows.push(("No. Referensi", trx.id_transaksi.clone()));
    rows
}

/// Format plain-text digital transaction receipt matching `handlers/receipt.ts`.
pub fn format_receipt_text(state: &LedgerState, group_name: &str, trx: &Transaksi) -> String {
    let group_label = if group_name.trim().is_empty() {
        "Finkas"
    } else {
        group_name.trim()
    };
    let incoming = trx.tipe_arus == "Masuk";
    let pending = is_unsynced_temp_id(&trx.id_transaksi);
    let date_label = format_wib_datetime_long(&trx.timestamp);
    let amount = format_rp(trx.nominal);
    let footer = if pending {
        "MENUNGGU SINKRON"
    } else if incoming {
        "TERVERIFIKASI · KAS SAH"
    } else {
        "TERCATAT · ARSIP KAS"
    };

    let mut lines = vec![
        group_label.to_owned(),
        trx.id_transaksi.clone(),
        date_label,
        trx.tipe_arus.clone(),
        amount,
    ];
    for (k, v) in receipt_rows(state, trx, pending) {
        lines.push(format!("{k}: {v}"));
    }
    lines.push(footer.to_owned());
    lines.join("\n")
}

/// Format printable HTML transaction receipt matching `handlers/receipt.ts` + `handlers/export.ts`.
pub fn format_receipt_html(state: &LedgerState, group_name: &str, trx: &Transaksi) -> String {
    let group_label = if group_name.trim().is_empty() {
        "Finkas"
    } else {
        group_name.trim()
    };
    let incoming = trx.tipe_arus == "Masuk";
    let pending = is_unsynced_temp_id(&trx.id_transaksi);
    let date_label = format_wib_datetime_long(&trx.timestamp);
    let year_label = parse_jakarta_timestamp(&Value::String(trx.timestamp.clone()))
        .map(|p| p.year.to_string())
        .unwrap_or_default();
    let amount = format_rp(trx.nominal);
    let sign = if incoming { "+" } else { "−" };
    let footer = if pending {
        "MENUNGGU SINKRON"
    } else if incoming {
        "TERVERIFIKASI · KAS SAH"
    } else {
        "TERCATAT · ARSIP KAS"
    };
    let seal_tone = if incoming && !pending {
        "verified"
    } else {
        "neutral"
    };
    let rows_html: String = receipt_rows(state, trx, pending)
        .into_iter()
        .map(|(k, v)| format!("<dt>{}</dt><dd>{}</dd>", escape_html(k), escape_html(&v)))
        .collect();

    format!(
        r#"<!doctype html><html lang="id"><head><meta charset="utf-8"><title>Struk Transaksi</title>
<style>
  body{{font:14px/1.45 monospace;color:#111;padding:20px;max-width:320px;margin:auto}}
  header{{text-align:center;border-bottom:1px dashed;padding-bottom:10px}}
  h1{{font-size:18px;margin:0}}.receipt-amount{{font-size:22px;font-weight:bold}}
  .receipt-rows{{display:grid;grid-template-columns:max-content minmax(0,1fr);gap:6px 12px}}
  .receipt-rows dd{{margin:0;overflow-wrap:anywhere}}.receipt-footer{{border-top:1px dashed;padding-top:8px}}
  .receipt-seal{{display:flex;align-items:center;gap:8px;border:1.5px solid;padding:7px;width:fit-content;margin:12px auto 0;border-radius:8px}}
  .receipt-seal[data-tone="verified"]{{color:#174ea6}}
</style></head><body><header><h1>Finkas · Bukti Transaksi</h1><p>{} · {}</p></header>
<div class="receipt-meta"><span>{}</span> · <span>{}</span></div>
<p class="receipt-amount" data-flow="{}">{sign}{}</p>
<dl class="receipt-rows">{rows_html}</dl>
<footer class="receipt-footer"><div class="receipt-seal" data-tone="{seal_tone}"><strong>{footer}</strong><span>{}</span><span>{}</span></div></footer>
</body></html>"#,
        escape_html(group_label),
        escape_html(&trx.id_transaksi),
        if pending {
            "Menunggu sinkron"
        } else {
            "Tercatat Sah"
        },
        escape_html(&date_label),
        if incoming { "in" } else { "out" },
        escape_html(&amount),
        escape_html(group_label),
        escape_html(&year_label),
    )
}

/// Format printable annual dues matrix HTML matching `handlers/export.ts:cetakLaporanTahunan`.
pub fn format_annual_recap_html(
    state: &LedgerState,
    group_name: &str,
    year: i32,
    now_utc: DateTime<Utc>,
) -> String {
    let ledger = DuesLedger::compute(state, now_utc, Some(year), state.effective_monthly_fee())
        .expect("effective monthly fee valid");
    let mut month_totals = [0usize; 12];
    let mut tbody = String::new();
    let mut idx = 1usize;

    for ang in &state.anggota {
        if ang.status_aktif != "Aktif" {
            continue;
        }
        tbody.push_str(&format!(
            "<tr><td style=\"text-align:center;\">{idx}</td><td style=\"text-align:left;padding-left:8px;\">{}</td>",
            escape_html(&ang.nama_anggota)
        ));
        idx += 1;
        for m_idx in 0..12 {
            let dm = ledger.get_month(ang, m_idx, year);
            if !dm.owed {
                tbody.push_str("<td style=\"text-align:center;color:#999;\">-</td>");
            } else {
                match dm.status {
                    DuesStatus::Paid => {
                        month_totals[m_idx] += 1;
                        tbody.push_str(
                            "<td style=\"text-align:center;color:#059669;font-weight:700;\">&#10003;</td>",
                        );
                    }
                    DuesStatus::Partial => {
                        tbody.push_str(
                            "<td style=\"text-align:center;color:#b45309;font-weight:600;\">Sebagian</td>",
                        );
                    }
                    _ => {
                        tbody.push_str("<td style=\"text-align:center;\"></td>");
                    }
                }
            }
        }
        tbody.push_str("</tr>");
    }

    let totals_cells: String = month_totals
        .iter()
        .map(|n| format!("<td style=\"text-align:center;\">{n}</td>"))
        .collect();
    let totals_row = format!(
        "<tr style=\"background:#f1f5f9;font-weight:700;\"><td colspan=\"2\" style=\"text-align:left;padding-left:8px;\">Jumlah Lunas / Bulan</td>{totals_cells}</tr>"
    );

    let year_suffix = format!("-{year}");
    let skipped_list: Vec<&str> = state
        .skipped_months
        .iter()
        .filter(|k| k.ends_with(&year_suffix))
        .filter_map(|k| {
            let mm = k.split_once('-')?.0.parse::<usize>().ok()?;
            (1..=12).contains(&mm).then(|| NAMA_BULAN[mm - 1])
        })
        .collect();
    let skipped_note = if skipped_list.is_empty() {
        String::new()
    } else {
        format!(
            "<p style=\"text-align:center;color:#555;font-size:12px;margin-top:8px;\">Bulan libur ({year}): <b>{}</b></p>",
            escape_html(&skipped_list.join(", "))
        )
    };
    let group_label = if group_name.trim().is_empty() {
        "Finkas"
    } else {
        group_name.trim()
    };

    format!(
        r#"<!doctype html><html lang="id"><head><meta charset="utf-8"><title>Laporan Rekap Iuran {year}</title>
<style>body{{font-family:'Segoe UI',sans-serif;padding:20px;color:#111}}h2{{text-align:center;margin-bottom:5px}}p{{text-align:center;margin-top:0;color:#555;font-size:14px;margin-bottom:20px}}table{{width:100%;border-collapse:collapse;margin-top:10px;font-size:12px}}th,td{{border:1px solid #aaa;padding:8px 4px}}th{{background-color:#eee;text-transform:uppercase;font-size:11px;text-align:center}}@media print{{@page{{size:landscape;margin:15mm}}}}</style></head>
<body><h2>Laporan Rekap Iuran Anggota</h2><p>{} | Tahun: <b>{year}</b></p>
<table><thead><tr><th style="width:30px;">No</th><th style="text-align:left;padding-left:8px;width:180px;">Nama Anggota</th><th>Jan</th><th>Feb</th><th>Mar</th><th>Apr</th><th>Mei</th><th>Jun</th><th>Jul</th><th>Agu</th><th>Sep</th><th>Okt</th><th>Nov</th><th>Des</th></tr></thead>
<tbody>{tbody}{totals_row}</tbody></table>{skipped_note}
<p style="text-align:center;color:#777;font-size:11px;margin-top:10px;">Keterangan: &#10003; = Lunas &nbsp;|&nbsp; - = Bulan libur (tidak dihitung tunggakan)</p>
<div style="margin-top:50px;text-align:right;padding-right:60px;"><p style="text-align:right;color:#111;">Mengetahui,</p><br><br><br><p style="text-align:right;color:#111;"><b>Pengurus Kas</b></p></div></body></html>"#,
        escape_html(group_label)
    )
}

fn format_rp_spaced_i128(amount: i128) -> String {
    let base = format_rp_i128(amount);
    if let Some(rest) = base.strip_prefix("\u{2212}Rp") {
        format!("\u{2212}Rp {rest}")
    } else if let Some(rest) = base.strip_prefix("Rp") {
        format!("Rp {rest}")
    } else {
        base
    }
}

fn format_rp_spaced(amount: i64) -> String {
    format_rp_spaced_i128(i128::from(amount))
}

/// Format printable monthly cash report HTML matching `core/cash-report.ts`.
/// Strictly refuses to render when `report.has_errors` is true to protect accounting integrity.
pub fn format_monthly_report_html(
    report: &CashReport<'_>,
    group_name: &str,
) -> Result<String, &'static str> {
    if report.has_errors || !report.invalid_transactions.is_empty() {
        return Err(BLOCKED_REPORT_HTML);
    }

    let safe_month = escape_html(&report.month);
    let group_title = if group_name.trim().is_empty() {
        "FINKAS".to_owned()
    } else {
        escape_html(group_name.trim())
    };
    let printed_wib = {
        let formatted = format_wib_datetime(&report.generated_at);
        if formatted == "—" {
            escape_html(&report.generated_at)
        } else {
            escape_html(&formatted)
        }
    };
    let income_display = if report.income == 0 {
        "Rp 0".to_owned()
    } else {
        format!("+{}", format_rp_spaced_i128(report.income))
    };
    let expense_display = if report.expense == 0 {
        "Rp 0".to_owned()
    } else {
        format!("\u{2212}{}", format_rp_spaced_i128(report.expense))
    };

    let detail_rows_html = if report.details.is_empty() {
        r#"<tr><td colspan="9" style="text-align:center;color:#64748b;padding:24px;">Tidak ada transaksi tercatat pada bulan ini.</td></tr>"#.to_owned()
    } else {
        report
            .details
            .iter()
            .enumerate()
            .map(|(idx, item)| {
                let is_in = item.flow == "Masuk";
                let masuk_str = if is_in {
                    format_rp_spaced(item.nominal)
                } else {
                    "-".to_owned()
                };
                let keluar_str = if !is_in {
                    format_rp_spaced(item.nominal)
                } else {
                    "-".to_owned()
                };
                let masuk_cls = if is_in {
                    "color:#059669;font-weight:600;"
                } else {
                    "color:#94a3b8;"
                };
                let keluar_cls = if !is_in {
                    "color:#0f172a;font-weight:600;"
                } else {
                    "color:#94a3b8;"
                };
                let ket = if item.keterangan.is_empty() {
                    "-"
                } else {
                    item.keterangan
                };
                format!(
                    "<tr><td style=\"text-align:center;\">{}</td><td>{} <span style=\"color:#64748b;font-size:11px;\">{}</span></td><td style=\"font-family:monospace;font-size:11px;\">{}</td><td>{}</td><td>{}</td><td>{}</td><td style=\"text-align:right;{masuk_cls}\">{masuk_str}</td><td style=\"text-align:right;{keluar_cls}\">{keluar_str}</td><td style=\"text-align:right;font-weight:600;\">{}</td></tr>",
                    idx + 1,
                    escape_html(&item.date_str),
                    escape_html(&item.time_str),
                    escape_html(item.id),
                    escape_html(item.kategori_nama),
                    escape_html(item.anggota_nama),
                    escape_html(ket),
                    format_rp_spaced_i128(item.balance),
                )
            })
            .collect()
    };

    Ok(format!(
        r#"<!DOCTYPE html>
<html lang="id"><head><meta charset="utf-8"><title>Laporan Kas Bulanan - {safe_month}</title>
<style>
  body{{font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',Roboto,Helvetica,Arial,sans-serif;padding:24px;color:#0f172a;margin:0}}
  .header{{text-align:center;margin-bottom:24px;border-bottom:2px solid #0f172a;padding-bottom:16px}}
  .summary-grid{{display:grid;grid-template-columns:repeat(4,1fr);gap:12px;margin-bottom:24px}}
  .stat-card{{border:1px solid #cbd5e1;border-radius:6px;padding:12px;background:#f8fafc}}
  table{{width:100%;border-collapse:collapse;font-size:12px;margin-top:12px}}
  th,td{{border:1px solid #cbd5e1;padding:6px 8px}}th{{background:#f1f5f9;text-transform:uppercase;font-size:10.5px;text-align:left}}
  @media print{{@page{{size:portrait;margin:12mm}}body{{padding:0}}}}
</style></head><body>
<div class="header"><h1>{group_title}</h1><h2>Laporan Kas Bulanan (Buku Kas)</h2><p>Periode: <b>{safe_month}</b> | Zona Waktu: <b>Asia/Jakarta (WIB)</b> | Dicetak: {printed_wib}</p></div>
<div class="summary-grid">
  <div class="stat-card"><div>Saldo Awal</div><div>{}</div></div>
  <div class="stat-card"><div>Pemasukan (+)</div><div style="color:#059669;">{income_display}</div></div>
  <div class="stat-card"><div>Pengeluaran (−)</div><div style="color:#0f172a;">{expense_display}</div></div>
  <div class="stat-card"><div>Saldo Akhir</div><div>{}</div></div>
</div>
<table><thead><tr><th style="width:30px;text-align:center;">No</th><th style="width:110px;">Waktu (WIB)</th><th style="width:90px;">ID Transaksi</th><th>Kategori</th><th>Anggota</th><th>Keterangan</th><th style="text-align:right;width:90px;">Masuk</th><th style="text-align:right;width:90px;">Keluar</th><th style="text-align:right;width:95px;">Saldo</th></tr></thead>
<tbody>{detail_rows_html}</tbody></table>
<div style="margin-top:40px;display:flex;justify-content:space-between;font-size:12px;"><div><p style="color:#64748b;font-size:11px;">Dicetak otomatis melalui sistem Finkas.<br>Kebenaran data sesuai dengan transaksi tercatat.</p></div><div style="text-align:center;width:200px;"><p>Mengetahui,</p><div style="height:50px;"></div><p><b>Pengurus Kas</b></p></div></div>
</body></html>"#,
        format_rp_spaced_i128(report.opening_balance),
        format_rp_spaced_i128(report.closing_balance),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accounting::build_monthly_cash_report;
    use crate::models::{Anggota, Kategori, PaymentAccount};
    use serde_json::json;

    fn sample_state() -> LedgerState {
        LedgerState {
            kas_start: "01-2026".into(),
            skipped_months: vec!["02-2026".into()],
            payment_account: Some(PaymentAccount {
                bank: "BCA".into(),
                number: "1234567890".into(),
                holder: "Bendahara".into(),
                whatsapp: "081234567890".into(),
            }),
            anggota: vec![Anggota {
                id_anggota: "ANG-1".into(),
                nama_anggota: "Budi".into(),
                status_aktif: "Aktif".into(),
                ..Default::default()
            }],
            kategori: vec![Kategori {
                id_kategori: "KAT-M1".into(),
                nama_kategori: "Iuran".into(),
                tipe: "Masuk".into(),
                ..Default::default()
            }],
            transaksi: vec![Transaksi {
                id_transaksi: "TRX-1".into(),
                timestamp: "2026-01-10T05:00:00Z".into(),
                tipe_arus: "Masuk".into(),
                id_kategori: "KAT-M1".into(),
                id_anggota: "ANG-1".into(),
                bulan_iuran: "Januari".into(),
                tahun_iuran: "2026".into(),
                nominal: 10_000,
                keterangan: "=SUM(A1:A2)".into(),
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    #[test]
    fn csv_neutralizes_formulas_and_includes_bom() {
        let state = sample_state();
        let csv = export_history_csv(&state, &state.transaksi);
        assert!(csv.starts_with('\u{feff}'));
        assert!(csv.contains("\"'=SUM(A1:A2)\""));
        assert!(csv.contains(";10000;"));
    }

    #[test]
    fn reminder_recap_self_pay_and_receipt_outputs() {
        let state = sample_state();
        let now = DateTime::parse_from_rfc3339("2026-03-15T05:00:00Z")
            .unwrap()
            .to_utc();

        let reminder = build_dues_reminder_wa(&state, "XI IPA", now).unwrap();
        assert!(reminder.contains("Budi - Rp10.000 (kurang 1 bulan)"));
        assert!(reminder.contains("Februari libur"));

        let recap = build_monthly_recap_wa(&state, now);
        assert!(recap.contains("*Rekap Kas Maret 2026*"));
        assert!(recap.contains("Belum lunas: Budi"));

        let (total, draft, url) =
            build_self_pay_draft(&state, "XI IPA", "ANG-1", 2026, &[0, 2], now).unwrap();
        assert_eq!(total, 10_000); // Jan already paid, only Mar remains
        assert!(draft.contains("Maret 2026: Rp10.000"));
        assert!(url.starts_with("https://wa.me/6281234567890?text="));
        assert!(url.contains("%20"));
        assert!(!url.contains('+'));

        let text = format_receipt_text(&state, "XI IPA", &state.transaksi[0]);
        assert!(text.contains("TERVERIFIKASI · KAS SAH"));
        assert!(text.contains("Rp10.000"));
        let html = format_receipt_html(&state, "XI IPA <script>", &state.transaksi[0]);
        assert!(html.contains("&lt;script&gt;"));

        let annual = format_annual_recap_html(&state, "XI IPA", 2026, now);
        assert!(annual.contains("Laporan Rekap Iuran Anggota"));
        assert!(annual.contains("Bulan libur (2026): <b>Februari</b>"));
    }

    #[test]
    fn monthly_report_html_blocks_when_invalid_transactions_present() {
        let bad = json!({
            "anggota": [],
            "kategori": [],
            "transaksi": [{"ID_Transaksi": "BAD", "Timestamp": "not-a-date", "Tipe_Arus": "Masuk", "Nominal": 1000}]
        });
        let report = build_monthly_cash_report(&bad, "2026-01").unwrap();
        assert!(report.has_errors);
        assert!(format_monthly_report_html(&report, "Test").is_err());

        let good = json!({
            "anggota": [],
            "kategori": [],
            "transaksi": [
                {"ID_Transaksi": "OK-1", "Timestamp": "2026-01-10T05:00:00Z", "Tipe_Arus": "Masuk", "Nominal": 10000, "Keterangan": "<b>hi</b>"},
                {"ID_Transaksi": "OUT-1", "Timestamp": "2026-01-11T05:00:00Z", "Tipe_Arus": "Keluar", "Nominal": 4000, "Keterangan": "Beli kertas"}
            ]
        });
        let report = build_monthly_cash_report(&good, "2026-01").unwrap();
        let html = format_monthly_report_html(&report, "Test").unwrap();
        assert!(html.contains("Rp 10.000"));
        assert!(html.contains("&lt;b&gt;hi&lt;/b&gt;"));
        assert!(!html.contains("#e11d48"), "HTML report must not use red #e11d48 for outflows");
        assert!(html.contains("color:#0f172a;"));
        assert!(html.contains("Pengeluaran (\u{2212})"));
        assert!(html.contains("\u{2212}Rp 4.000"));
        assert!(html.contains("Dicetak: ") && html.contains(" WIB</p>"));
        assert!(!html.contains(&format!("Dicetak: {}", report.generated_at)));

        let income_only = json!({
            "anggota": [],
            "kategori": [],
            "transaksi": [
                {"ID_Transaksi": "OK-1", "Timestamp": "2026-01-10T05:00:00Z", "Tipe_Arus": "Masuk", "Nominal": 40000, "Keterangan": "Iuran"}
            ]
        });
        let report_inc = build_monthly_cash_report(&income_only, "2026-01").unwrap();
        let html_inc = format_monthly_report_html(&report_inc, "Test").unwrap();
        assert!(html_inc.contains("+Rp 40.000"));
        assert!(html_inc.contains(">Rp 0<"));
        assert!(!html_inc.contains("\u{2212}Rp 0"));
    }
}
