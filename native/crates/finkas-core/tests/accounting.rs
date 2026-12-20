use finkas_core::accounting::*;
use serde_json::{json, Value};

#[test]
fn wib_month_boundary_and_unambiguous_formats() {
    let t = parse_jakarta_timestamp(&json!("2026-10-31T17:00:00Z")).unwrap();
    assert_eq!(t.date_str, "2026-11-01");
    assert_eq!(t.full_str, "01 Nov 2026, 00.00");
    for same in [
        json!("2026-11-01T00:00+07:00"),
        json!("2026-11-01 00:00:00.000+0700"),
        json!("2026-10-31T12:00:00-05"),
        json!(t.epoch_ms),
        json!(t.epoch_ms / 1000),
        json!(t.epoch_ms.to_string()),
        json!((t.epoch_ms / 1000).to_string()),
    ] {
        assert_eq!(parse_jakarta_timestamp(&same).unwrap().epoch_ms, t.epoch_ms);
    }
    assert_eq!(
        parse_jakarta_timestamp(&json!("2026-10-31"))
            .unwrap()
            .time_str,
        "07.00.00"
    );
    for bad in [
        json!("2026-10-31T17:00:00"),
        json!("2026-10-31 17:00"),
        json!("31/10/2026"),
        json!("2026-02-29"),
        json!("2026- 1-01"),
        json!("1999-12-31T23:59:59Z"),
        json!("2101-01-01"),
        json!(0),
        json!(null),
    ] {
        assert!(parse_jakarta_timestamp(&bad).is_none(), "{bad}");
    }
}

fn row(id: &str, time: &str, nominal: Value, flow: &str) -> Value {
    json!({"ID_Transaksi":id,"Timestamp":time,"Nominal":nominal,"Tipe_Arus":flow,
        "Bulan_Iuran":"Januari","Tahun_Iuran":2021,"ID_Kategori":"k","ID_Anggota":"a","Keterangan":"ok\n =evil"})
}

#[test]
fn opening_carries_forward_and_same_instant_sorts_by_id() {
    let state = json!({"anggota":[{"ID_Anggota":"a","Nama_Anggota":"Dewi"}],
        "kategori":[{"ID_Kategori":"k","Nama_Kategori":"Kas"}],"transaksi":[
        row("Z","2026-10-31T17:00:00Z",json!(50),"Keluar"),
        row("C","2026-10-31T16:59:59.999Z",json!(100),"Masuk"),
        row("D","2026-09-01",json!(13),"Keluar"),
        row("A","2026-11-01T00:00:00+07:00",json!("15"),"Masuk"),
        row("B","2026-11-15",json!(1),"Masuk"),
        row("F","2026-11-30T17:00:00Z",json!(999),"Masuk")
    ]});
    let oct = build_monthly_cash_report(&state, "2026-10").unwrap();
    let nov = build_monthly_cash_report(&state, "2026-11").unwrap();
    assert_eq!(oct.closing_balance, nov.opening_balance);
    assert_eq!(
        (
            nov.opening_balance,
            nov.income,
            nov.expense,
            nov.closing_balance
        ),
        (87, 16, 50, 53)
    );
    assert_eq!(
        nov.details
            .iter()
            .map(|d| (d.id, d.balance))
            .collect::<Vec<_>>(),
        [("A", 102), ("Z", 52), ("B", 53)]
    );
    let csv = nov.to_csv().unwrap();
    assert!(csv.starts_with('\u{feff}'));
    assert!(csv.contains("\"Kas\";\"Dewi\";\"ok\n' =evil\";15;0;102"));
    for m in ["1999-12", "2101-01", "2026-13", "2026-1", "2026-00", ""] {
        assert!(build_monthly_cash_report(&state, m).is_err());
    }
}

#[test]
fn invalid_money_flow_or_timestamp_blocks_csv() {
    let valid = |v| row("a", "2026-10-01", v, "Masuk");
    assert!(validate_transaction(&valid(json!(1_000_000_000_000i64))).is_ok());
    let mut bad = vec![
        row("b", "2026-10-01", json!(1), "masuk"),
        row("c", "?", json!(1), "Keluar"),
        Value::Null,
    ];
    for value in [
        json!(0),
        json!(-1),
        json!(0.5),
        json!("abc"),
        json!("1.2"),
        json!(true),
        json!(1_000_000_000_001i64),
    ] {
        bad.push(valid(value));
    }
    let state = json!({"transaksi":bad});
    let report = build_monthly_cash_report(&state, "2026-10").unwrap();
    assert!(report.has_errors && report.to_csv().is_err());
    assert_eq!(report.invalid_transactions.len(), bad.len());
}

#[test]
fn neutralizes_csv_formulas_at_start_and_after_line_breaks() {
    for trigger in ['=', '+', '-', '@', '\t', '\r', '\n'] {
        assert_eq!(
            escape_csv_formula(&format!("  {trigger}cmd"), false),
            format!("\"'  {trigger}cmd\"")
        );
        if !matches!(trigger, '\r' | '\n') {
            for newline in ["\r", "\r\n", "\n"] {
                assert_eq!(
                    escape_csv_formula(&format!("ok{newline}  {trigger}cmd"), false),
                    format!("\"ok{newline}'  {trigger}cmd\"")
                );
            }
        }
    }
    assert_eq!(
        escape_csv_formula("a\"b\n=c\r+d", false),
        "\"a\"\"b\n'=c\r'+d\""
    );
    assert_eq!(escape_csv_formula("-15000", true), "-15000");
    assert_eq!(escape_csv_formula("=1+1", true), "\"\"");
    assert_eq!(escape_csv_formula("NaN", true), "\"\"");
}
