use super::*;
use finkas_core::{FileVault, SecretVault};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::time::Duration;
use tempfile::TempDir;

const A: &str = "grp-a";
const B: &str = "grp-b";
const TIMEOUT: Duration = Duration::from_secs(5);

fn setup() -> TempDir {
    tests::init_headless();
    let dir = tempfile::tempdir().unwrap();
    let mut vault = FileVault::open(dir.path().join("vault")).unwrap();
    vault.set("admin_session", "owner").unwrap();
    vault.set("admin_role", "superadmin").unwrap();
    vault.set("admin_email", "owner@example.test").unwrap();
    dir
}

struct App {
    ctrl: SharedController,
    ui: AppWindow,
    rx: Receiver<UiMessage>,
    server: tokio::net::TcpListener,
}

impl App {
    fn open(dir: &TempDir) -> Self {
        let root = dir.path();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let vault = FileVault::open(root.join("vault")).unwrap();
        let client = FinkasClient::new(
            ApiProxy::loopback_for_test(listener.local_addr().unwrap().port()).unwrap(),
            Box::new(vault),
            OfflineQueue::open(root.join("offline.sqlite3")).unwrap(),
            root.join("cache"),
        );
        let (c, rx) =
            AppController::with_client(root.into(), Arc::new(client), "private-file".into())
                .unwrap();
        let server =
            c.rt.block_on(async { tokio::net::TcpListener::from_std(listener).unwrap() });
        Self {
            ctrl: Rc::new(RefCell::new(c)),
            ui: AppWindow::new().unwrap(),
            rx,
            server,
        }
    }

    // Hold the socket to put a credential change between request and response.
    fn request(&self, action: &str, group: &str) -> (TcpStream, Value) {
        let stream = self
            .ctrl
            .borrow()
            .rt
            .block_on(async {
                tokio::time::timeout(TIMEOUT, self.server.accept())
                    .await
                    .unwrap()
                    .unwrap()
                    .0
            })
            .into_std()
            .unwrap();
        stream.set_nonblocking(false).unwrap();
        stream.set_read_timeout(Some(TIMEOUT)).unwrap();
        let mut reader = BufReader::new(&stream);
        let mut headers = String::new();
        while !headers.ends_with("\r\n\r\n") {
            assert_ne!(reader.read_line(&mut headers).unwrap(), 0);
        }
        let len = headers
            .lines()
            .find_map(|line| {
                line.to_ascii_lowercase()
                    .strip_prefix("content-length:")?
                    .trim()
                    .parse()
                    .ok()
            })
            .unwrap();
        let mut bytes = vec![0; len];
        reader.read_exact(&mut bytes).unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        if action == "login" {
            assert!(headers.starts_with("POST /api/login "));
        } else {
            let path = if matches!(action, "remove" | "list") {
                "create-group"
            } else {
                "data"
            };
            assert!(headers.starts_with(&format!("POST /api/{path} ")));
            assert_eq!(body["action"], action);
        }
        assert_eq!(body["groupId"].as_str().unwrap_or_default(), group);
        (stream, body)
    }

    fn dispatch(&self) {
        dispatch_ui_event(&self.ctrl, &self.ui, self.rx.recv_timeout(TIMEOUT).unwrap());
    }

    fn read(&self, group: &str, status: u16, body: Value) {
        let (socket, req) = self.request("read", group);
        assert_eq!(
            req["sessionToken"],
            self.ctrl.borrow().client.admin_session_token()
        );
        reply(socket, status, body);
        self.dispatch();
    }

    fn load_a(&self) {
        request_switch_group(&self.ctrl, &self.ui, A, true);
        self.read(A, 200, ledger_a());
        assert!(self.ctrl.borrow().can_write());
        assert_eq!(self.ui.get_confirmed_saldo_text(), "Rp 250.000");
    }

    fn queue(&self, payload: Value) -> String {
        let action = payload["action"].as_str().unwrap().to_owned();
        spawn_deliver_mutation(&self.ctrl, payload, "", 0, action == "editTransaksi");
        let (socket, body) = self.request(&action, A);
        reply(socket, 503, json!({"status":false}));
        self.dispatch();
        body["operationId"].as_str().unwrap().to_owned()
    }

    fn rows(&self) -> Vec<Value> {
        list_group_queue(&self.ctrl.borrow().client, A)
            .unwrap()
            .items
    }
}

fn reply(mut stream: TcpStream, code: u16, body: Value) {
    let json = body.to_string();
    write!(stream, "HTTP/1.1 {code} Mock\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{json}", json.len()).unwrap();
}

fn ledger_a() -> Value {
    json!({"status":true,"data":{
        "groupId":A,"updatedAt":"A-marker",
        "anggota":[{"ID_Anggota":"M","Nama_Anggota":"Rina","Nomor_WA":"081234567890","Status_Aktif":"Aktif"}],
        "kategori":[{"ID_Kategori":"K","Nama_Kategori":"Kas"}],
        "transaksi":[
            {"ID_Transaksi":"in","Nominal":300000,"Tipe_Arus":"Masuk","operationId":"original"},
            {"ID_Transaksi":"out","Nominal":50000,"Tipe_Arus":"Keluar"}
        ]
    }})
}

#[test]
fn uncached_offline_then_empty_and_malformed_group() {
    let dir = setup();
    let app = App::open(&dir);
    let (ctrl, ui) = (&app.ctrl, &app.ui);
    app.load_a();
    {
        let c = ctrl.borrow();
        assert_eq!(c.last_read_marker, "A-marker");
        assert_eq!(c.client.load_cached_group_data(A).unwrap(), c.ledger);
        assert_ne!(ui.get_kpi_saldo_text(), "Rp 0");
    }
    request_switch_group(ctrl, ui, B, false);
    app.read(B, 503, json!({"status":false}));
    {
        let c = ctrl.borrow();
        assert_eq!(c.active_group_id, B);
        assert_eq!(c.confirmed_ledger, LedgerState::default());
        assert_eq!(c.ledger, LedgerState::default());
        assert!(c.last_read_marker.is_empty());
        assert!(!c.can_write() && !c.ledger_ready());
        assert!(ui.get_ledger_unavailable() && !ui.get_ledger_ready());
        for text in [
            ui.get_confirmed_saldo_text(),
            ui.get_kpi_saldo_text(),
            ui.get_kpi_masuk_text(),
            ui.get_kpi_keluar_text(),
        ] {
            assert_eq!(text, "Rp 0");
        }
    }
    ui.set_master_new_member_name("Rani".into());
    handle_master_add_member(ctrl, ui, "Rani", "");
    assert_eq!(ui.get_master_new_member_name(), "Rani");
    handle_export_history_csv(ctrl, ui);
    spawn_export_snapshot(ctrl, ui);
    assert!(!dir.path().join("cache/grp-b.json").exists());

    spawn_fetch_group_data(ctrl, ui, B.into(), false);
    app.read(
        B,
        200,
        json!({"status":true,"data":{"anggota":[],"kategori":[],"transaksi":[]}}),
    );
    assert!(ui.get_ledger_ready() && !ui.get_ledger_unavailable());
    assert_eq!(ui.get_connection_label(), "Terhubung · Siap Offline");
    assert!(ctrl.borrow().can_write());
    let marker = ctrl.borrow().last_read_marker.clone();
    assert!(!marker.is_empty());
    let path = dir.path().join("cache/grp-b.json");
    let cache = fs::read(&path).unwrap();
    let empty = ctrl.borrow().client.load_cached_group_data(B).unwrap();
    assert_eq!(empty, LedgerState::default());

    spawn_fetch_group_data(ctrl, ui, B.into(), false);
    app.read(B,200,json!({"status":true,"data":{"anggota":[],"kategori":[],"transaksi":null,"updatedAt":"bad"}}));
    let c = ctrl.borrow();
    assert_eq!(c.ledger_availability, LedgerAvailability::Cached);
    assert_eq!(c.last_read_marker, marker);
    assert_eq!(c.confirmed_ledger, empty);
    assert_eq!(c.ledger, empty);
    assert_eq!(fs::read(path).unwrap(), cache);
}

fn single() -> Value {
    build_add_transaction(json!({"tipeArus":"Masuk","nominal":10000}))
}

fn bulk() -> Value {
    build_add_bulk_transactions(vec![
        json!({"tipeArus":"Masuk","nominal":15000}),
        json!({"tipeArus":"Masuk","nominal":25000}),
    ])
}

fn assert_pending(app: &App, count: usize, balance: i64, delta: i64, text: &str) {
    let c = app.ctrl.borrow();
    let result = reconcile_pending(&c.confirmed_ledger, A, &c.queue_scope(), &app.rows()).unwrap();
    assert_eq!(result.pending_count, count);
    assert_eq!(result.pending_net_delta, delta);
    assert_eq!(c.ledger, result.ledger);
    assert_eq!(compute_totals(&c.ledger).0, balance);
    assert_eq!(app.ui.get_pending_queue_count(), count as i32);
    assert_eq!(app.ui.get_pending_net_delta_sign(), delta.signum() as i32);
    assert_eq!(app.ui.get_pending_net_delta_text(), text);
}

fn replay_reply(app: &App, row: &Value, code: u16, body: Value) {
    let payload = &row["payload"];
    let (socket, sent) = app.request(payload["action"].as_str().unwrap(), A);
    assert_eq!(sent["operationId"], payload["operationId"]);
    assert_eq!(sent["sessionToken"], "owner");
    reply(socket, code, body);
}

#[test]
fn offline_restart_partial_replay_backoff_and_owned_rejection() {
    let dir = setup();
    let app = App::open(&dir);
    app.load_a();
    let single_op = app.queue(single());
    let bulk_op = app.queue(bulk());
    assert_pending(&app, 2, 300000, 50000, "+Rp 50.000");
    app.queue(build_edit_transaction("in", json!({"nominal":180000})));
    app.queue(build_delete_transaction("out"));
    assert_pending(&app, 4, 230000, -20000, "−Rp 20.000");
    let rows = app.rows();
    assert_eq!(rows.len(), 4);
    assert!(rows.iter().all(|r| r["status"] == "pending"));
    let optimistic = app.ctrl.borrow().ledger.clone();
    let temps: Vec<_> = optimistic
        .transaksi
        .iter()
        .filter(|t| is_unsynced_temp_id(&t.id_transaksi))
        .map(|t| &t.id_transaksi)
        .collect();
    assert_eq!(
        temps,
        [
            &format!("TRX-TEMP-{single_op}"),
            &format!("TRX-TEMP-{bulk_op}-0"),
            &format!("TRX-TEMP-{bulk_op}-1")
        ]
    );
    {
        let c = app.ctrl.borrow();
        c.backup_store
            .save(finkas_core::auto_backup::AutoBackupConfig {
                enabled: true,
                folder: Some(dir.path().to_string_lossy().into_owned()),
                ..Default::default()
            })
            .unwrap();
        c.maybe_run_auto_backup();
        let file = fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .find(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with("Finkas_AutoBackup")
            })
            .unwrap();
        let saved: LedgerState = serde_json::from_slice(&fs::read(file.path()).unwrap()).unwrap();
        assert_eq!(saved, c.confirmed_ledger);
        assert_eq!(compute_totals(&saved).0, 250000);
    }
    drop(app);

    let app = App::open(&dir);
    let (ctrl, ui) = (&app.ctrl, &app.ui);
    assert_eq!(ctrl.borrow().prefs.last_group_id, A);
    request_switch_group(ctrl, ui, A, true);
    assert_eq!(app.rows(), rows);
    assert_eq!(ctrl.borrow().ledger, optimistic);
    assert_pending(&app, 4, 230000, -20000, "−Rp 20.000");
    app.read(A, 200, ledger_a());
    assert!(ui.get_queue_syncing());
    let rejected = json!({"status":false,"message":"Periode sudah dibayar"});
    let transient = json!({"status":false,"message":"sesi habis"});
    replay_reply(&app, &rows[0], 200, json!({"status":true}));
    replay_reply(&app, &rows[1], 400, rejected.clone());
    for seconds in [35, 70, 140, 280, 300, 300] {
        if seconds != 35 {
            spawn_sync_queue(ctrl, ui);
        }
        replay_reply(&app, &rows[2], 503, transient.clone());
        let start = Instant::now();
        app.dispatch();
        let delay = Duration::from_secs(seconds);
        let retry = ctrl
            .borrow()
            .replays
            .values()
            .next()
            .unwrap()
            .retry_at
            .unwrap();
        assert!((start + delay..=Instant::now() + delay).contains(&retry));
        assert_eq!(ctrl.borrow().client.admin_session_token(), "owner");
        assert!(ctrl.borrow().can_write());
        if seconds == 35 {
            let mut updated = ledger_a();
            updated["data"]["transaksi"].as_array_mut().unwrap().push(json!({
                "ID_Transaksi":"receipt","Nominal":10000,"Tipe_Arus":"Masuk","operationId":single_op
            }));
            app.read(A, 200, updated);
        }
        schedule_replay(ctrl, ui, ReplayMode::Automatic, false);
        assert!(!ui.get_queue_syncing());
    }
    let remaining = app.rows();
    assert_eq!(&remaining[1..], &rows[2..]);
    let failed = &remaining[0];
    assert_eq!(failed["payload"], rows[1]["payload"]);
    assert_eq!(failed["status"], "rejected");
    assert_eq!(failed["lastError"], "Periode sudah dibayar");
    chrono::DateTime::parse_from_rfc3339(failed["rejectedAt"].as_str().unwrap()).unwrap();
    assert_eq!(ui.get_rejected_queue_count(), 1);
    assert_pending(&app, 2, 190000, -70000, "−Rp 70.000");
    drop(app);

    let id = failed["id"].as_i64().unwrap();
    let mut vault = FileVault::open(dir.path().join("vault")).unwrap();
    vault.set("admin_email", "other@example.test").unwrap();
    let other = App::open(&dir);
    for change in [retry_rejected, dismiss_rejected] {
        assert!(!change(&other.ctrl.borrow().client, id, A).unwrap());
    }
    drop(other);
    vault.set("admin_email", "owner@example.test").unwrap();
    let app = App::open(&dir);
    let (ctrl, ui) = (&app.ctrl, &app.ui);
    request_switch_group(ctrl, ui, A, true);
    app.read(A, 503, transient.clone());
    assert_eq!(app.rows(), remaining);
    assert_eq!(ui.get_rejected_queue_count(), 1);
    assert_pending(&app, 2, 190000, -70000, "−Rp 70.000");
    for change in [retry_rejected, dismiss_rejected] {
        assert!(!change(&ctrl.borrow().client, id, B).unwrap());
    }
    handle_queue_retry_item(ctrl, ui, id as i32);
    assert_eq!(app.rows()[0], rows[1]);
    assert_eq!(ui.get_rejected_queue_count(), 0);
    spawn_sync_queue(ctrl, ui);
    replay_reply(&app, &rows[1], 400, rejected);
    replay_reply(&app, &rows[2], 503, transient);
    app.dispatch();
    assert_eq!(ui.get_rejected_queue_count(), 1);
    handle_queue_delete_item(ctrl, ui, id as i32, true);
    handle_confirm_accepted(ctrl, ui);
    assert_eq!(app.rows(), rows[2..]);
    assert_eq!(ui.get_rejected_queue_count(), 0);
}

#[test]
fn automatic_fifo_barrier_and_partial_receipts_survive_aba() {
    let dir = setup();
    let app = App::open(&dir);
    let (ctrl, ui) = (&app.ctrl, &app.ui);
    app.load_a();
    let single_op = app.queue(single());
    app.queue(build_add_member("Rani", ""));
    let bulk_op = app.queue(bulk());
    let rows = app.rows();
    let mut confirmed = ledger_a();
    confirmed["data"]["transaksi"].as_array_mut().unwrap().extend([
        json!({"ID_Transaksi":"server-single","Tipe_Arus":"Masuk","Nominal":10000,"operationId":single_op}),
        json!({"ID_Transaksi":"server-bulk","Tipe_Arus":"Masuk","Nominal":15000,"operationId":format!("{bulk_op}-0")}),
    ]);
    spawn_fetch_group_data(ctrl, ui, A.into(), false);
    app.read(A, 200, confirmed.clone());
    assert!(ui.get_queue_syncing());
    assert_pending(&app, 3, 300000, 25000, "+Rp 25.000");
    assert_eq!(ctrl.borrow().ledger.transaksi.len(), 5);
    assert_eq!(
        ctrl.borrow().ledger.transaksi[4].id_transaksi,
        format!("TRX-TEMP-{bulk_op}-1")
    );
    replay_reply(
        &app,
        &rows[0],
        200,
        json!({"status":true,"data":{"duplicate":true}}),
    );

    // SQLite has committed the receipt, but Slint has not drained the completion yet.
    let completion = app.rx.recv_timeout(TIMEOUT).unwrap();
    let UiEvent::QueueSynced {
        mode: ReplayMode::Automatic,
        res: Ok(report),
        ..
    } = &completion.event
    else {
        panic!("expected automatic replay completion");
    };
    assert!(report.stopped_manual_required);
    assert_eq!(report.duplicate_count, 1);
    assert_eq!(app.rows(), rows[1..]);
    request_switch_group(ctrl, ui, B, false);
    assert!(!ui.get_queue_syncing());
    app.read(
        B,
        200,
        json!({"status":true,"data":{"anggota":[],"kategori":[],"transaksi":[]}}),
    );
    request_switch_group(ctrl, ui, A, false);
    assert!(ui.get_queue_syncing());
    app.read(A, 200, confirmed.clone());
    assert!(ui.get_queue_syncing());
    dispatch_ui_event(ctrl, ui, completion);
    assert!(!ui.get_queue_syncing() && !ui.get_is_loading());
    confirmed["data"]["updatedAt"] = json!("after-replay");
    app.read(A, 200, confirmed);
    assert_eq!(ctrl.borrow().last_read_marker, "after-replay");
    assert_eq!(app.rows(), rows[1..]);
    assert_pending(&app, 2, 300000, 25000, "+Rp 25.000");
    assert!(!ui.get_queue_syncing());
}

#[test]
fn role_isolation_late_auth_and_inactive_delete() {
    let dir = setup();
    let mut vault = FileVault::open(dir.path().join("vault")).unwrap();
    vault
        .set("admin_session", &json!([A, "admin-a"]).to_string())
        .unwrap();
    vault.set("admin_role", "group_admin").unwrap();
    let app = App::open(&dir);
    let (ctrl, ui) = (&app.ctrl, &app.ui);
    let client = ctrl.borrow().client.clone();
    let rt = ctrl.borrow().rt.clone();
    app.load_a();
    assert_eq!(client.admin_session_token(), "admin-a");
    assert!(client.resolve_session_token(B, false).is_none());
    assert!(rt.block_on(client.fetch_group_data(B)).unauthorized);
    request_switch_group(ctrl, ui, B, false);
    assert!(ui.get_pin_open());
    assert_eq!(ctrl.borrow().active_group_id, A);
    ui.set_pin_open(false);

    let epoch = ctrl.borrow().context().auth_epoch;
    assert_eq!(ctrl.borrow().ledger.anggota[0].nomor_wa, "081234567890");
    toggle_role_preview(ctrl, ui);
    assert_eq!(client.session_snapshot().admin_view_mode, "anggota");
    assert_eq!(ctrl.borrow().context().auth_epoch, epoch + 1);
    assert!(!ctrl.borrow().can_write());
    assert!(client.resolve_session_token(A, true).is_none());
    assert!(client.load_cached_group_data(A).unwrap().anggota[0]
        .nomor_wa
        .is_empty());
    assert!(ctrl.borrow().ledger.anggota[0].nomor_wa.is_empty());
    assert!(ctrl.borrow().confirmed_ledger.transaksi[0]
        .operation_id
        .is_empty());
    app.read(A, 200, ledger_a());
    assert!(ctrl.borrow().ledger.anggota[0].nomor_wa.is_empty());
    toggle_role_preview(ctrl, ui);
    app.read(A, 200, ledger_a());
    assert_eq!(ctrl.borrow().context().auth_epoch, epoch + 2);
    assert_eq!(client.session_snapshot().admin_view_mode, "admin");
    assert!(ctrl.borrow().can_write());
    assert_eq!(ctrl.borrow().ledger.anggota[0].nomor_wa, "081234567890");

    spawn_fetch_group_data(ctrl, ui, A.into(), false);
    let (stale, req) = app.request("read", A);
    assert_eq!(req["sessionToken"], "admin-a");
    ui.set_login_open(true);
    spawn_admin_login(ctrl, ui, "old@example.test".into(), "old".into());
    let (cancelled, _) = app.request("login", A);
    ui.set_login_open(false);
    handle_cancel_google_login(ctrl, ui);
    assert!(!ui.get_login_busy());
    ui.set_login_open(true);
    let login = rt.spawn({
        let client = client.clone();
        async move { client.login_admin("owner@example.test", "new", A).await }
    });
    let (socket, _) = app.request("login", A);
    reply(
        socket,
        200,
        json!({"status":true,"data":{"sessionToken":"replacement","role":"superadmin","email":"owner@example.test"}}),
    );
    assert!(rt.block_on(login).unwrap().status);
    check_authorization(ctrl, ui);
    app.read(A, 200, ledger_a());
    let generation = client.credential_generation();
    reply(stale, 401, json!({"status":false,"message":"sesi habis"}));
    app.dispatch();
    reply(
        cancelled,
        200,
        json!({"status":true,"data":{"sessionToken":"cancelled","role":"group_admin","groupId":A}}),
    );
    app.dispatch();
    assert_eq!(client.credential_generation(), generation);
    assert_eq!(client.admin_session_token(), "replacement");
    assert!(client.is_super_admin() && ctrl.borrow().can_write());
    ui.set_login_open(false);

    request_switch_group(ctrl, ui, B, false);
    app.read(
        B,
        200,
        json!({"status":true,"data":{"anggota":[],"kategori":[],"transaksi":[]}}),
    );
    assert!(client.load_cached_group_data(B).is_some());
    client.set_group_session(B, "cached-pin");
    ctrl.borrow_mut().auth_changed();
    app.load_a();
    let before = ctrl.borrow().context();
    let ledger = ctrl.borrow().ledger.clone();
    assert_eq!(client.session_snapshot().unlocked_group_ids, [B]);
    handle_master_request_delete_group(ctrl, ui, B, "B");
    assert!(ui.get_confirm_open());
    handle_confirm_accepted(ctrl, ui);
    let (socket, req) = app.request("remove", B);
    assert_eq!(req["sessionToken"], "replacement");
    reply(socket, 200, json!({"status":true}));
    app.dispatch();
    let (socket, _) = app.request("list", "");
    reply(
        socket,
        200,
        json!({"status":true,"data":{"groups":[{"id":A,"nama":"A"}]}}),
    );
    app.dispatch();
    let c = ctrl.borrow();
    assert!(client.session_snapshot().unlocked_group_ids.is_empty());
    assert!(!dir.path().join("cache/grp-b.json").exists());
    assert_eq!(c.active_group_id, A);
    assert_eq!(c.context().group_epoch, before.group_epoch);
    assert_eq!(c.ledger, ledger);
    assert_eq!(ui.get_confirmed_saldo_text(), "Rp 250.000");
    assert!(c.can_write());
    assert_eq!(c.toasts.items.back().unwrap().title, "Grup Dihapus");
    assert!(c.medallion_ready_to_settle);
    assert_eq!(c.medallion_settled_label, "Grup Dihapus");
    assert_eq!(ui.get_medallion_stage(), 1);
}
