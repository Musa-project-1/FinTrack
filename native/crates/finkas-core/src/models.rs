use chrono::{DateTime, Datelike, FixedOffset, Utc};
use regex::Regex;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use std::sync::LazyLock;

use crate::accounting::parse_jakarta_timestamp;

/// Indonesian month names (0-indexed: `NAMA_BULAN[0] == "Januari"`).
pub const NAMA_BULAN: [&str; 12] = [
    "Januari",
    "Februari",
    "Maret",
    "April",
    "Mei",
    "Juni",
    "Juli",
    "Agustus",
    "September",
    "Oktober",
    "November",
    "Desember",
];

/// Indonesian short month names (0-indexed: `NAMA_BULAN_SINGKAT[0] == "Jan"`).
pub const NAMA_BULAN_SINGKAT: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "Mei", "Jun", "Jul", "Agu", "Sep", "Okt", "Nov", "Des",
];

/// Default monthly contribution amount (Rp).
pub const DEFAULT_MONTHLY_FEE: i64 = 10_000;
pub const MIN_MONTHLY_FEE: i64 = 1_000;
pub const MAX_MONTHLY_FEE: i64 = 100_000_000;

fn default_monthly_fee() -> i64 {
    DEFAULT_MONTHLY_FEE
}

/// Safely normalize a stored monthly fee with legacy fallback to `DEFAULT_MONTHLY_FEE`.
pub fn normalize_monthly_fee(raw: i64) -> i64 {
    if (MIN_MONTHLY_FEE..=MAX_MONTHLY_FEE).contains(&raw) {
        raw
    } else {
        DEFAULT_MONTHLY_FEE
    }
}

/// Parse and strictly validate a user-supplied monthly fee string (`1.000` – `100.000.000`).
/// Accepts plain digits (`"25000"`) or Indonesian thousands grouping (`"25.000"`), rejecting decimals like `"1000.5"`.
pub fn parse_monthly_fee_input(raw: &str) -> Result<i64, &'static str> {
    static GROUPED_RE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(?:\d+|\d{1,3}(?:\.\d{3})+)$").unwrap());
    let mut s = raw.trim();
    if let Some(rest) = s
        .strip_prefix("Rp")
        .or_else(|| s.strip_prefix("rp"))
        .or_else(|| s.strip_prefix("RP"))
    {
        s = rest.trim_start_matches(['.', ' ']);
    }
    let cleaned: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    if cleaned.is_empty() || !GROUPED_RE.is_match(&cleaned) {
        return Err("Nominal iuran bulanan harus berupa angka bulat positif.");
    }
    let digits: String = cleaned.chars().filter(|c| *c != '.').collect();
    let value = digits
        .parse::<i64>()
        .map_err(|_| "Nominal iuran bulanan harus antara Rp1.000 hingga Rp100.000.000.")?;
    if !(MIN_MONTHLY_FEE..=MAX_MONTHLY_FEE).contains(&value) {
        return Err("Nominal iuran bulanan harus antara Rp1.000 hingga Rp100.000.000.");
    }
    Ok(value)
}

/// Legacy fallback dues window start.
pub const GROUP_START_YEAR: i32 = 2025;
pub const GROUP_START_MONTH: u32 = 11;

/// Default group ID for legacy single-group data.
pub const DEFAULT_GROUP_ID: &str = "utama";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Group {
    pub id: String,
    pub nama: String,
    pub dibuat: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct BuktiMeta {
    pub name: String,
    #[serde(rename = "type")]
    pub r#type: String,
    pub size: u64,
    pub uploaded_at: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Anggota {
    #[serde(rename = "ID_Anggota")]
    pub id_anggota: String,
    #[serde(rename = "Nama_Anggota")]
    pub nama_anggota: String,
    #[serde(rename = "Nomor_WA")]
    pub nomor_wa: String,
    #[serde(rename = "Status_Aktif")]
    pub status_aktif: String,
    #[serde(rename = "Tanggal_Gabung", alias = "Tanggal_Bergabung")]
    pub tanggal_gabung: String,
    #[serde(rename = "groupId")]
    pub group_id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Kategori {
    #[serde(rename = "ID_Kategori")]
    pub id_kategori: String,
    #[serde(rename = "Nama_Kategori")]
    pub nama_kategori: String,
    #[serde(rename = "Tipe")]
    pub tipe: String,
    #[serde(rename = "groupId")]
    pub group_id: String,
}

fn de_string_or_number<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    let opt = Option::<Value>::deserialize(deserializer)?;
    Ok(match opt {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s,
        Some(Value::Number(n)) => n.to_string(),
        Some(other) => other.to_string(),
    })
}

fn de_nominal_i64<'de, D>(deserializer: D) -> Result<i64, D::Error>
where
    D: Deserializer<'de>,
{
    let opt = Option::<Value>::deserialize(deserializer)?;
    Ok(match opt {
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
    })
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Transaksi {
    #[serde(rename = "ID_Transaksi")]
    pub id_transaksi: String,
    #[serde(rename = "Timestamp")]
    pub timestamp: String,
    #[serde(rename = "Tipe_Arus")]
    pub tipe_arus: String,
    #[serde(rename = "ID_Kategori")]
    pub id_kategori: String,
    #[serde(rename = "ID_Anggota")]
    pub id_anggota: String,
    #[serde(rename = "Bulan_Iuran")]
    pub bulan_iuran: String,
    #[serde(rename = "Tahun_Iuran", deserialize_with = "de_string_or_number")]
    pub tahun_iuran: String,
    #[serde(rename = "Nominal", deserialize_with = "de_nominal_i64")]
    pub nominal: i64,
    #[serde(rename = "Keterangan")]
    pub keterangan: String,
    #[serde(rename = "groupId")]
    pub group_id: String,
    #[serde(rename = "operationId")]
    pub operation_id: String,
    #[serde(rename = "Bukti")]
    pub bukti: Option<BuktiMeta>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PaymentAccount {
    pub bank: String,
    pub number: String,
    pub holder: String,
    pub whatsapp: String,
}

impl PaymentAccount {
    pub fn is_empty(&self) -> bool {
        self.bank.is_empty()
            && self.number.is_empty()
            && self.holder.is_empty()
            && self.whatsapp.is_empty()
    }
}

fn value_field_str(value: &Value, key: &str) -> String {
    match value.get(key) {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(other) => other.to_string(),
    }
}

fn take_chars(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

/// Normalize a `PaymentAccount` matching `src/svelte/core/payment-account.ts`.
pub fn normalize_payment_account(value: &PaymentAccount) -> PaymentAccount {
    let bank = take_chars(value.bank.trim(), 60);
    let number: String = value
        .number
        .chars()
        .filter(|c| c.is_ascii_digit())
        .take(34)
        .collect();
    let holder = take_chars(value.holder.trim(), 80);
    let raw_wa: String = value
        .whatsapp
        .chars()
        .filter(|c| c.is_ascii_digit())
        .collect();
    let wa = if let Some(rest) = raw_wa.strip_prefix('0') {
        format!("62{rest}")
    } else {
        raw_wa
    };
    PaymentAccount {
        bank,
        number,
        holder,
        whatsapp: take_chars(&wa, 15),
    }
}

/// Normalize from an arbitrary JSON value (missing/null yields empty fields).
pub fn normalize_payment_account_value(value: &Value) -> PaymentAccount {
    normalize_payment_account(&PaymentAccount {
        bank: value_field_str(value, "bank"),
        number: value_field_str(value, "number"),
        holder: value_field_str(value, "holder"),
        whatsapp: value_field_str(value, "whatsapp"),
    })
}

/// Validate a payment account JSON value matching `src/svelte/core/payment-account.ts`.
/// Returns `Ok(())` when valid or `Err(indonesian_error_message)`.
pub fn validate_payment_account_value(value: &Value) -> Result<(), &'static str> {
    if !value.is_object() {
        return Err("Pengaturan rekening tidak valid.");
    }
    static NUMBER_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[\d -]+$").unwrap());
    static WA_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[+\d ().-]+$").unwrap());

    let number = value_field_str(value, "number").trim().to_owned();
    let whatsapp = value_field_str(value, "whatsapp").trim().to_owned();

    if !number.is_empty() {
        let digits = number.chars().filter(|c| c.is_ascii_digit()).count();
        if !NUMBER_RE.is_match(&number) || digits > 34 {
            return Err("Nomor rekening harus berupa angka yang valid.");
        }
    }

    let account = normalize_payment_account_value(value);
    if (!account.bank.is_empty()) != (!account.number.is_empty())
        || (!number.is_empty() && account.number.is_empty())
    {
        return Err("Nama bank dan nomor rekening harus diisi bersama.");
    }

    if !whatsapp.is_empty() {
        let raw_digits: String = whatsapp.chars().filter(|c| c.is_ascii_digit()).collect();
        let normalized_len = if let Some(rest) = raw_digits.strip_prefix('0') {
            rest.len() + 2
        } else {
            raw_digits.len()
        };
        if !WA_RE.is_match(&whatsapp)
            || account.whatsapp.is_empty()
            || account.whatsapp.len() < 8
            || normalized_len > 15
        {
            return Err("Nomor WhatsApp bendahara tidak valid.");
        }
    }
    Ok(())
}

/// Validate a typed `PaymentAccount`.
pub fn validate_payment_account(account: &PaymentAccount) -> Result<(), &'static str> {
    validate_payment_account_value(&serde_json::to_value(account).unwrap_or(Value::Null))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct GroupSettings {
    pub skipped_months: Vec<String>,
    pub kas_start: String,
    #[serde(default = "default_monthly_fee")]
    pub monthly_fee: i64,
    pub payment_account: Option<PaymentAccount>,
}

impl Default for GroupSettings {
    fn default() -> Self {
        Self {
            skipped_months: Vec::new(),
            kas_start: String::new(),
            monthly_fee: DEFAULT_MONTHLY_FEE,
            payment_account: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LedgerState {
    pub anggota: Vec<Anggota>,
    pub kategori: Vec<Kategori>,
    pub transaksi: Vec<Transaksi>,
    pub skipped_months: Vec<String>,
    pub kas_start: String,
    #[serde(default = "default_monthly_fee")]
    pub monthly_fee: i64,
    pub payment_account: Option<PaymentAccount>,
}

impl Default for LedgerState {
    fn default() -> Self {
        Self {
            anggota: Vec::new(),
            kategori: Vec::new(),
            transaksi: Vec::new(),
            skipped_months: Vec::new(),
            kas_start: String::new(),
            monthly_fee: DEFAULT_MONTHLY_FEE,
            payment_account: None,
        }
    }
}

impl LedgerState {
    /// Effective monthly dues fee, safely falling back to `DEFAULT_MONTHLY_FEE` when invalid/legacy.
    pub fn effective_monthly_fee(&self) -> i64 {
        normalize_monthly_fee(self.monthly_fee)
    }

    /// Convert to JSON matching the shape expected by `accounting::build_monthly_cash_report`.
    pub fn to_accounting_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or_else(|_| serde_json::json!({ "transaksi": [] }))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AuditEntry {
    #[serde(rename = "Aksi")]
    pub aksi: String,
    #[serde(rename = "Detail")]
    pub detail: String,
    #[serde(rename = "Timestamp")]
    pub timestamp: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SuperAdminEntry {
    pub email: String,
    pub is_primary: bool,
}

/// Group ID validation matching `isValidGroupId` across client and server.
pub fn is_valid_group_id(gid: &str) -> bool {
    static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9-]{3,40}$").unwrap());
    RE.is_match(gid) && !matches!(gid, "__proto__" | "constructor" | "prototype")
}

/// True when an ID belongs to an optimistic local row not yet confirmed by the server.
pub fn is_unsynced_temp_id(id: &str) -> bool {
    id.contains("-TEMP-")
}

/// Format an integer as Indonesian Rupiah with dot grouping (e.g. `10000` -> `"Rp10.000"`).
pub fn format_rp(amount: i64) -> String {
    format_rp_i128(i128::from(amount))
}

/// Format an `i128` amount as Indonesian Rupiah with dot grouping.
pub fn format_rp_i128(amount: i128) -> String {
    let negative = amount < 0;
    let digits = amount.unsigned_abs().to_string();
    let grouped = group_thousands_dot(&digits);
    if negative {
        format!("\u{2212}Rp{grouped}")
    } else {
        format!("Rp{grouped}")
    }
}

fn group_thousands_dot(digits: &str) -> String {
    let len = digits.len();
    let mut out = String::with_capacity(len + len / 3);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (len - i) % 3 == 0 {
            out.push('.');
        }
        out.push(ch);
    }
    out
}

fn format_one_decimal_id(val: f64) -> String {
    let rounded = (val * 10.0).round() / 10.0;
    let s = format!("{rounded:.1}");
    if let Some(whole) = s.strip_suffix(".0") {
        whole.to_owned()
    } else {
        s.replace('.', ",")
    }
}

/// Compact Rupiah formatter matching `src/svelte/core/utils.ts:formatCompactRp`.
pub fn format_rp_compact(amount: i64) -> String {
    let abs = amount.unsigned_abs() as f64;
    let sign = if amount < 0 { "-" } else { "" };
    if abs >= 1_000_000_000.0 {
        format!("{sign}{} M", format_one_decimal_id(abs / 1_000_000_000.0))
    } else if abs >= 1_000_000.0 {
        format!("{sign}{} Jt", format_one_decimal_id(abs / 1_000_000.0))
    } else if abs >= 1_000.0 {
        format!("{sign}{}K", format_one_decimal_id(abs / 1_000.0))
    } else {
        format_rp(amount)
    }
}

/// Format an ISO/date/epoch timestamp string in WIB (`UTC+7`), e.g. `"20 Des 2026, 14.05 WIB"`.
pub fn format_wib_datetime(raw: &str) -> String {
    let Some(parsed) = parse_jakarta_timestamp(&Value::String(raw.to_owned())) else {
        return "—".to_owned();
    };
    format!("{} WIB", parsed.full_str)
}

/// Format an ISO/date/epoch timestamp with full Indonesian month name in WIB,
/// e.g. `"20 Desember 2026, 14.05 WIB"`.
pub fn format_wib_datetime_long(raw: &str) -> String {
    let Some(parsed) = parse_jakarta_timestamp(&Value::String(raw.to_owned())) else {
        return "—".to_owned();
    };
    let Some(dt_utc) = DateTime::from_timestamp_millis(parsed.epoch_ms) else {
        return "—".to_owned();
    };
    let wib = FixedOffset::east_opt(7 * 3600).unwrap();
    let local = dt_utc.with_timezone(&wib);
    format!(
        "{} {} {}, {} WIB",
        local.day(),
        NAMA_BULAN[local.month0() as usize],
        local.year(),
        local.format("%H.%M")
    )
}

/// Return current UTC datetime helper formatted as RFC3339 millis.
pub fn now_iso_utc() -> String {
    Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// Escape text safely for HTML element/attribute interpolation.
pub fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rupiah_formatting_matches_indonesian_grouping() {
        assert_eq!(format_rp(0), "Rp0");
        assert_eq!(format_rp(500), "Rp500");
        assert_eq!(format_rp(10_000), "Rp10.000");
        assert_eq!(format_rp(1_250_000), "Rp1.250.000");
        assert_eq!(format_rp(-10_000), "\u{2212}Rp10.000");
        assert_eq!(format_rp_compact(500), "Rp500");
        assert_eq!(format_rp_compact(10_000), "10K");
        assert_eq!(format_rp_compact(1_500_000), "1,5 Jt");
        assert_eq!(format_rp_compact(-2_000_000_000), "-2 M");
    }

    #[test]
    fn models_deserialize_tolerantly_from_api_json() {
        let tx: Transaksi = serde_json::from_value(json!({
            "ID_Transaksi": "TRX-1",
            "Timestamp": "2026-10-31T17:00:00Z",
            "Tipe_Arus": "Masuk",
            "ID_Kategori": "KAT-M1",
            "ID_Anggota": "ANG-1",
            "Bulan_Iuran": "November",
            "Tahun_Iuran": 2026,
            "Nominal": "10000",
            "Keterangan": "Iuran"
        }))
        .unwrap();
        assert_eq!(tx.id_transaksi, "TRX-1");
        assert_eq!(tx.tahun_iuran, "2026");
        assert_eq!(tx.nominal, 10_000);
        assert!(tx.bukti.is_none());

        let ang: Anggota = serde_json::from_value(json!({
            "ID_Anggota": "ANG-1",
            "Nama_Anggota": "Budi",
            "Status_Aktif": "Aktif",
            "Tanggal_Bergabung": "2026-01-10T00:00:00Z"
        }))
        .unwrap();
        assert_eq!(ang.tanggal_gabung, "2026-01-10T00:00:00Z");
        assert_eq!(ang.nomor_wa, "");
    }

    #[test]
    fn payment_account_normalization_and_validation() {
        let norm = normalize_payment_account_value(&json!({
            "bank": "  BCA  ",
            "number": "1234-5678 90",
            "holder": "  Bendahara Kelas ",
            "whatsapp": "0812-3456-7890"
        }));
        assert_eq!(norm.bank, "BCA");
        assert_eq!(norm.number, "1234567890");
        assert_eq!(norm.holder, "Bendahara Kelas");
        assert_eq!(norm.whatsapp, "6281234567890");
        assert!(validate_payment_account(&norm).is_ok());
        assert!(validate_payment_account_value(&json!({"bank": "BCA", "number": ""})).is_err());
        assert!(validate_payment_account_value(&json!({"whatsapp": "123"})).is_err());
        assert!(validate_payment_account_value(&json!({"number": "12AB"})).is_err());
    }

    #[test]
    fn wib_datetime_and_helpers() {
        assert_eq!(
            format_wib_datetime("2026-10-31T17:00:00Z"),
            "01 Nov 2026, 00.00 WIB"
        );
        assert_eq!(
            format_wib_datetime_long("2026-10-31T17:00:00Z"),
            "1 November 2026, 00.00 WIB"
        );
        assert!(is_unsynced_temp_id("TRX-TEMP-A1B2C3D4"));
        assert!(!is_unsynced_temp_id("TRX-123"));
        assert!(is_valid_group_id("utama"));
        assert!(!is_valid_group_id("ab"));
        assert_eq!(escape_html("<a&\"'>"), "&lt;a&amp;&quot;&#39;&gt;");
    }

    #[test]
    fn monthly_fee_parsing_normalization_and_legacy_deserialization() {
        assert_eq!(normalize_monthly_fee(0), DEFAULT_MONTHLY_FEE);
        assert_eq!(normalize_monthly_fee(500), DEFAULT_MONTHLY_FEE);
        assert_eq!(normalize_monthly_fee(25_000), 25_000);
        assert_eq!(normalize_monthly_fee(200_000_000), DEFAULT_MONTHLY_FEE);

        assert_eq!(parse_monthly_fee_input("Rp 25.000").unwrap(), 25_000);
        assert_eq!(parse_monthly_fee_input("1000").unwrap(), 1_000);
        assert_eq!(parse_monthly_fee_input("100000000").unwrap(), 100_000_000);
        assert!(parse_monthly_fee_input("999").is_err());
        assert!(parse_monthly_fee_input("0").is_err());
        assert!(parse_monthly_fee_input("abc").is_err());
        assert!(parse_monthly_fee_input("1000.5").is_err());
        assert!(parse_monthly_fee_input("12.500,5").is_err());

        // Legacy cached LedgerState JSON without monthlyFee must default to 10_000.
        let legacy: LedgerState = serde_json::from_value(json!({
            "anggota": [],
            "kategori": [],
            "transaksi": [],
            "skippedMonths": [],
            "kasStart": "11-2025"
        }))
        .unwrap();
        assert_eq!(legacy.effective_monthly_fee(), DEFAULT_MONTHLY_FEE);

        let custom: LedgerState = serde_json::from_value(json!({
            "monthlyFee": 25000
        }))
        .unwrap();
        assert_eq!(custom.effective_monthly_fee(), 25_000);
    }
}
