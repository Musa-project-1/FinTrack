use chrono::{DateTime, Datelike, FixedOffset, NaiveDate, SecondsFormat, Utc};
use regex::Regex;
use serde::Serialize;
use serde_json::Value;
use std::{collections::HashMap, sync::LazyLock};

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "Mei", "Jun", "Jul", "Agu", "Sep", "Okt", "Nov", "Des",
];
const INVALID_CSV: &str =
    "Laporan kas memiliki data transaksi invalid. Ekspor CSV dibatalkan demi integritas data.";

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JakartaTimestamp {
    pub epoch_ms: i64,
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub year_month: String,
    pub date_str: String,
    pub time_str: String,
    pub full_str: String,
}

pub fn parse_jakarta_timestamp(value: &Value) -> Option<JakartaTimestamp> {
    static ISO: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"^([0-9]{4}-[0-9]{2}-[0-9]{2})[Tt ]([0-9]{2}:[0-9]{2})",
            r"(:[0-5][0-9](?:\.[0-9]{1,9})?)?([Zz]|[+-][0-9]{2}(?::?[0-9]{2})?)$"
        ))
        .unwrap()
    });
    let number;
    let s = match value {
        Value::String(s) => s.trim(),
        Value::Number(n) => {
            number = n.to_string();
            &number
        }
        _ => return None,
    };
    let utc = if matches!(s.len(), 10 | 13) && s.bytes().all(|c| c.is_ascii_digit()) {
        let n = s.parse::<i64>().ok()?;
        DateTime::from_timestamp_millis(if s.len() == 10 { n * 1000 } else { n })?
    } else if s.len() == 10 {
        let date = NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()?;
        if date.to_string() != s {
            return None;
        }
        date.and_hms_opt(0, 0, 0)?.and_utc()
    } else {
        let parts = ISO.captures(s)?;
        let seconds = parts.get(3).map_or(":00", |m| m.as_str());
        let zone = &parts[4];
        let zone = match zone.len() {
            3 => format!("{zone}:00"),
            5 => format!("{}:{}", &zone[..3], &zone[3..]),
            _ => zone.to_owned(),
        };
        DateTime::parse_from_rfc3339(&format!("{}T{}{seconds}{zone}", &parts[1], &parts[2]))
            .ok()?
            .to_utc()
    };
    if !(2000..=2100).contains(&utc.year()) {
        return None;
    }
    let local = utc.with_timezone(&FixedOffset::east_opt(7 * 3600)?);
    Some(JakartaTimestamp {
        epoch_ms: utc.timestamp_millis(),
        year: local.year(),
        month: local.month(),
        day: local.day(),
        year_month: local.format("%Y-%m").to_string(),
        date_str: local.format("%Y-%m-%d").to_string(),
        time_str: local.format("%H.%M.%S").to_string(),
        full_str: format!(
            "{:02} {} {}",
            local.day(),
            MONTHS[local.month0() as usize],
            local.format("%Y, %H.%M")
        ),
    })
}

#[derive(Debug)]
pub struct Transaction<'a> {
    pub id: &'a str,
    pub nominal: i64,
    pub flow: &'a str,
    pub parsed: JakartaTimestamp,
}

fn transaction_id(row: &Value) -> &str {
    row["ID_Transaksi"]
        .as_str()
        .filter(|id| !id.is_empty())
        .unwrap_or("(tanpa-id)")
}

pub fn validate_transaction(row: &Value) -> Result<Transaction<'_>, &'static str> {
    if !row.is_object() {
        return Err("Transaksi bukan objek valid");
    }
    let parsed = parse_jakarta_timestamp(&row["Timestamp"]).ok_or(
        "Timestamp invalid atau ambigu (harus ISO-8601 dengan timezone UTC/WIB atau YYYY-MM-DD)",
    )?;
    let nominal = match &row["Nominal"] {
        Value::Number(n) => n
            .as_i64()
            .or_else(|| n.as_f64().filter(|v| v.fract() == 0.).map(|v| v as i64)),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
    .ok_or("Nominal harus berupa bilangan bulat tanpa pecahan (integer)")?;
    if !(1..=1_000_000_000_000).contains(&nominal) {
        return Err("Nominal di luar batas 1..=1000000000000");
    }
    let flow = row["Tipe_Arus"]
        .as_str()
        .filter(|s| matches!(*s, "Masuk" | "Keluar"))
        .ok_or("Tipe_Arus tidak valid. Harus 'Masuk' atau 'Keluar'")?;
    Ok(Transaction {
        id: transaction_id(row),
        nominal,
        flow,
        parsed,
    })
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportDetail<'a> {
    pub id: &'a str,
    pub timestamp: &'a Value,
    pub epoch_ms: i64,
    pub date_str: String,
    pub time_str: String,
    pub full_date_str: String,
    #[serde(rename = "type")]
    pub flow: &'a str,
    pub nominal: i64,
    pub kategori_id: &'a str,
    pub kategori_nama: &'a str,
    pub anggota_id: &'a str,
    pub anggota_nama: &'a str,
    pub keterangan: &'a str,
    pub bulan_iuran: &'a str,
    pub tahun_iuran: &'a Value,
    pub raw: &'a Value,
    pub balance: i128,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InvalidTransaction<'a> {
    pub id: &'a str,
    pub reason: &'static str,
    pub raw_timestamp: &'a Value,
    pub raw_nominal: &'a Value,
    pub raw_flow: &'a Value,
    pub transaction: &'a Value,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CashReport<'a> {
    pub month: String,
    pub year: i32,
    pub month_number: u32,
    pub time_zone: &'static str,
    pub opening_balance: i128,
    pub income: i128,
    pub expense: i128,
    pub net_change: i128,
    pub closing_balance: i128,
    pub details: Vec<ReportDetail<'a>>,
    pub invalid_transactions: Vec<InvalidTransaction<'a>>,
    pub has_errors: bool,
    pub generated_at: String,
}

fn names<'a>(rows: &'a Value, id: &str, name: &str) -> HashMap<&'a str, &'a str> {
    rows.as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| Some((r[id].as_str()?, r[name].as_str().filter(|s| !s.is_empty())?)))
        .collect()
}

pub fn build_monthly_cash_report<'a>(
    state: &'a Value,
    month: &str,
) -> Result<CashReport<'a>, &'static str> {
    let month = month.trim();
    let first = NaiveDate::parse_from_str(&format!("{month}-01"), "%Y-%m-%d")
        .ok()
        .filter(|d| (2000..=2100).contains(&d.year()) && d.format("%Y-%m").to_string() == month)
        .ok_or("Invalid yearMonth")?;
    let members = names(&state["anggota"], "ID_Anggota", "Nama_Anggota");
    let categories = names(&state["kategori"], "ID_Kategori", "Nama_Kategori");
    let (mut opening_balance, mut income, mut expense) = (0i128, 0i128, 0i128);
    let mut details = Vec::new();
    let mut invalid_transactions = Vec::new();
    for row in state["transaksi"].as_array().ok_or("Invalid transaksi")? {
        let Transaction {
            id,
            nominal,
            flow,
            parsed,
        } = match validate_transaction(row) {
            Ok(t) => t,
            Err(reason) => {
                invalid_transactions.push(InvalidTransaction {
                    id: transaction_id(row),
                    reason,
                    raw_timestamp: &row["Timestamp"],
                    raw_nominal: &row["Nominal"],
                    raw_flow: &row["Tipe_Arus"],
                    transaction: row,
                });
                continue;
            }
        };
        let amount = i128::from(nominal);
        match parsed.year_month.as_str().cmp(month) {
            std::cmp::Ordering::Less => {
                opening_balance += if flow == "Masuk" { amount } else { -amount };
            }
            std::cmp::Ordering::Greater => continue,
            std::cmp::Ordering::Equal => {
                if flow == "Masuk" {
                    income += amount;
                } else {
                    expense += amount;
                }
                let kategori_id = row["ID_Kategori"].as_str().unwrap_or("");
                let anggota_id = row["ID_Anggota"].as_str().unwrap_or("");
                details.push(ReportDetail {
                    id,
                    timestamp: &row["Timestamp"],
                    epoch_ms: parsed.epoch_ms,
                    date_str: parsed.date_str,
                    time_str: parsed.time_str,
                    full_date_str: parsed.full_str,
                    flow,
                    nominal,
                    kategori_id,
                    kategori_nama: categories.get(kategori_id).copied().unwrap_or(
                        if kategori_id.is_empty() {
                            "-"
                        } else {
                            kategori_id
                        },
                    ),
                    anggota_id,
                    anggota_nama: members.get(anggota_id).copied().unwrap_or(
                        if anggota_id.is_empty() {
                            "-"
                        } else {
                            anggota_id
                        },
                    ),
                    keterangan: row["Keterangan"].as_str().unwrap_or(""),
                    bulan_iuran: row["Bulan_Iuran"].as_str().unwrap_or(""),
                    tahun_iuran: &row["Tahun_Iuran"],
                    raw: row,
                    balance: 0,
                });
            }
        }
    }
    details.sort_by_key(|r| (r.epoch_ms, r.id));
    let mut running = opening_balance;
    for r in &mut details {
        running += i128::from(if r.flow == "Masuk" {
            r.nominal
        } else {
            -r.nominal
        });
        r.balance = running;
    }
    Ok(CashReport {
        month: month.into(),
        year: first.year(),
        month_number: first.month(),
        time_zone: "Asia/Jakarta",
        opening_balance,
        income,
        expense,
        net_change: income - expense,
        closing_balance: opening_balance + income - expense,
        details,
        has_errors: !invalid_transactions.is_empty(),
        invalid_transactions,
        generated_at: Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
    })
}

pub fn escape_csv_formula(value: &str, numeric: bool) -> String {
    if numeric {
        let s = value.trim();
        if let Ok(n) = s.parse::<i128>() {
            return n.to_string();
        }
        return s
            .parse::<f64>()
            .ok()
            .filter(|n| n.is_finite())
            .map(|n| n.to_string())
            .unwrap_or_else(|| "\"\"".into());
    }
    static START: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[\s\x{FEFF}]*[=+\-@\t\r\n]").unwrap());
    static EMBEDDED: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"([\r\n]+)([ ]*[=+\-@\t])").unwrap());
    let prefix = if START.is_match(value) { "'" } else { "" };
    let escaped = EMBEDDED.replace_all(value, "$1'$2");
    format!("\"{prefix}{}\"", escaped.replace('"', "\"\""))
}

impl CashReport<'_> {
    pub fn to_csv(&self) -> Result<String, &'static str> {
        if self.has_errors || !self.invalid_transactions.is_empty() {
            return Err(INVALID_CSV);
        }
        let text = |s: &str| escape_csv_formula(s, false);
        let mut lines = vec![];
        for (label, value) in [
            ("Laporan Kas Bulanan Finkas", ""),
            ("Periode", &self.month),
            ("Zona Waktu", "Asia/Jakarta (WIB)"),
            ("Waktu Dibuat", &self.generated_at),
        ] {
            lines.push(format!("{};{}", text(label), text(value)));
        }
        for (label, value) in [
            ("Saldo Awal", self.opening_balance),
            ("Total Pemasukan", self.income),
            ("Total Pengeluaran", self.expense),
            ("Saldo Akhir", self.closing_balance),
        ] {
            lines.push(format!("{};{value}", text(label)));
        }
        lines.push(text(""));
        lines.push(
            [
                "No",
                "Tanggal",
                "Waktu (WIB)",
                "ID Transaksi",
                "Tipe Arus",
                "Kategori",
                "Anggota",
                "Keterangan",
                "Masuk",
                "Keluar",
                "Saldo Kas",
            ]
            .map(text)
            .join(";"),
        );
        for (i, r) in self.details.iter().enumerate() {
            let (masuk, keluar) = if r.flow == "Masuk" {
                (r.nominal, 0)
            } else {
                (0, r.nominal)
            };
            lines.push(
                [
                    (i + 1).to_string(),
                    text(&r.date_str),
                    text(&r.time_str),
                    text(r.id),
                    text(r.flow),
                    text(r.kategori_nama),
                    text(r.anggota_nama),
                    text(r.keterangan),
                    masuk.to_string(),
                    keluar.to_string(),
                    r.balance.to_string(),
                ]
                .join(";"),
            );
        }
        Ok(format!("\u{feff}{}", lines.join("\r\n")))
    }
}
