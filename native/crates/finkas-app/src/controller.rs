use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::Instant;

use chrono::Utc;
use finkas_core::accounting::build_monthly_cash_report;
use finkas_core::api_proxy::ApiProxy;
use finkas_core::attachments::{
    delete_attachment, download_attachment, upload_attachment, DownloadedAttachment,
};
use finkas_core::auto_backup::{write_backup, AutoBackupStore};
use finkas_core::dues::wib_billing_period;
use finkas_core::exports::{
    build_dues_reminder_wa, build_self_pay_draft, export_history_csv, format_annual_recap_html,
    format_monthly_report_html, format_receipt_html, format_receipt_text,
};
use finkas_core::models::{
    format_wib_datetime_long, is_unsynced_temp_id, normalize_payment_account, AuditEntry,
    BuktiMeta, Group, LedgerState, PaymentAccount, SuperAdminEntry, Transaksi,
    DEFAULT_MONTHLY_FEE, NAMA_BULAN,
};
use finkas_core::mutations::{
    build_add_bulk_transactions, build_add_category, build_add_member, build_add_skipped_month,
    build_add_transaction, build_delete_transaction, build_edit_transaction,
    build_remove_skipped_month, build_set_kas_start, build_set_payment_account,
    build_update_member_status, delete_group_queue_item, deliver_mutation, list_group_queue,
    sync_offline_queue, MutationDelivery, SyncReport,
};
use finkas_core::offline_queue::OfflineQueue;
use finkas_core::session::{ApiResult, FinkasClient, GroupDataResponse};
use finkas_core::updater::{check_github_release, UpdateCheckResult};
use finkas_core::vault::platform_vault;
use serde_json::{json, Value};
use slint::{ComponentHandle, ModelRc, VecModel};

use crate::models_ui::{
    build_cash_report_view, build_delete_category_dual_id, build_delete_member_dual_id,
    build_dues_view, build_palette_results, build_stats_view, build_wa_chat_url, compute_totals,
    filter_audit_entries, filter_history, find_default_dues_category_id, format_queue_row,
    format_rp_mode, format_rp_signed, format_wib_short, ledger_to_report_value,
    member_summary_payload, normalize_month_mm_yyyy, step_month_key,
    validate_snapshot_restore_bytes, AutoPrivacyState, BulkSelection, ValidatedSnapshot,
};
use crate::motion_engine::{
    format_rupiah, KasiEngine, KpiRollState, LiquidSaveMachine, ToastQueue,
};
use crate::platform::{
    app_cache_dir, app_data_dir, copy_to_clipboard, is_unc_path, open_external_safe,
    open_print_html, pick_attachment_file, pick_backup_folder, pick_json_file, reveal_in_explorer,
    save_bytes_dialog, save_text_dialog, send_os_notification, AppPreferences, PickedFolders,
    RevealAllowlist,
};
use crate::{
    AppWindow, AuditLogItem, CashReportRowItem, DuesCellItem, DuesRowItem, GroupAdminItem,
    GroupItem, HistoryRowItem, MasterCategoryItem, MasterMemberItem, OfflineQueueItem,
    PaletteResultItem, SimpleOption, SkippedMonthItem, StatsBarItem, StatsBreakdownItem,
    SuperAdminItem, Theme, ToastItem,
};

pub const APP_VERSION: &str = "2.0.0";

pub enum UiEvent {
    BootFinished {
        groups_res: ApiResult<Vec<Group>>,
        update_res: Option<UpdateCheckResult>,
    },
    GroupDataFetched {
        seq: u64,
        group_id: String,
        roll_kpi: bool,
        res: ApiResult<GroupDataResponse>,
    },
    PinVerified {
        group_id: String,
        ok: bool,
        message: String,
    },
    AdminLoginFinished {
        group_id: String,
        ok: bool,
        message: String,
    },
    LogoutFinished,
    MutationDelivered {
        group_id: String,
        success_title: &'static str,
        medallion_tone: i32,
        is_edit: bool,
        delivery: Result<MutationDelivery, String>,
    },
    AttachmentUploaded {
        group_id: String,
        res: ApiResult<Option<BuktiMeta>>,
    },
    AttachmentDownloaded {
        res: ApiResult<DownloadedAttachment>,
    },
    AttachmentDeleted {
        group_id: String,
        res: ApiResult<()>,
    },
    HeartbeatUpdate {
        group_id: String,
    },
    // Phase 3B events
    QueueSynced {
        group_id: String,
        res: Result<SyncReport, String>,
    },
    AuditLogFetched {
        group_id: String,
        res: ApiResult<Vec<AuditEntry>>,
    },
    SuperAdminsFetched {
        res: ApiResult<Vec<SuperAdminEntry>>,
    },
    SuperAdminMutated {
        res: ApiResult<()>,
    },
    GroupAdminListFetched {
        res: ApiResult<Vec<Group>>,
    },
    GroupAdminMutated {
        title: &'static str,
        deleted_group_id: Option<String>,
        res: ApiResult<Value>,
    },
    SnapshotExported {
        group_id: String,
        res: ApiResult<Value>,
    },
    SnapshotRestored {
        group_id: String,
        res: ApiResult<Value>,
    },
    UpdateChecked {
        res: Result<UpdateCheckResult, String>,
    },
}

pub enum PendingConfirm {
    None,
    DeleteTransaction(String),
    DeleteMember { id: String },
    DeleteCategory { id: String },
    DeleteGroup { id: String, name: String },
    RevokeSuperAdmin { email: String },
    RestoreSnapshotStep1(ValidatedSnapshot),
    RestoreSnapshotStep2(ValidatedSnapshot),
}

pub struct AppController {
    pub rt: Arc<tokio::runtime::Runtime>,
    pub tx: Sender<UiEvent>,
    pub client: Arc<FinkasClient>,
    pub vault_mode: String,
    pub prefs: AppPreferences,
    pub prefs_path: PathBuf,
    pub auto_privacy: AutoPrivacyState,
    pub os_dark_mode: bool,
    pub backup_store: AutoBackupStore,
    pub picked_folders: PickedFolders,
    pub reveal_allowlist: RevealAllowlist,
    pub toast_paths: HashMap<i32, PathBuf>,
    pub load_seq: Arc<AtomicU64>,

    pub groups: Vec<Group>,
    pub active_group_id: String,
    pub active_group_name: String,
    pub pending_pin_group_id: String,
    pub last_read_marker: String,
    pub ledger: LedgerState,
    pub filtered_trx: Vec<Transaksi>,
    pub is_online: bool,
    pub update_release_url: Option<String>,

    // Phase 3B state
    pub master_member_search: String,
    pub group_admin_list: Vec<Group>,
    pub super_admins: Vec<SuperAdminEntry>,
    pub audit_entries: Vec<AuditEntry>,
    pub audit_category_filter: i32,
    pub audit_search: String,
    pub pending_backup_folder: Option<String>,

    pub dues_year: i32,
    pub stats_year: i32,
    pub report_month_key: String,
    pub dues_search: String,
    pub dues_filter_mode: i32,
    pub history_search: String,
    pub history_flow_filter: i32,
    pub bulk_selection: BulkSelection,
    pub selected_trx_id: String,
    pub selected_member_id: String,
    pub editing_trx_id: String,
    pub pending_delete_trx_id: String,
    pub pending_confirm: PendingConfirm,

    // Motion & Kasi
    pub start_instant: Instant,
    pub last_frame: Instant,
    pub saldo_roll: KpiRollState,
    pub masuk_roll: KpiRollState,
    pub keluar_roll: KpiRollState,
    pub save_btn: LiquidSaveMachine,
    pub copy_ms: f32,
    pub medallion_ms: f32,
    pub medallion_stage: i32,
    pub toasts: ToastQueue,
    pub kasi: KasiEngine,
}

pub type SharedController = Rc<RefCell<AppController>>;

impl AppController {
    pub fn init() -> Result<(Self, Receiver<UiEvent>), String> {
        let data_dir = app_data_dir();
        let cache_dir = app_cache_dir();
        let prefs_path = data_dir.join("preferences.json");
        let prefs = AppPreferences::load_from(&prefs_path);
        let backup_store = AutoBackupStore(data_dir.join("auto-backup.json"));

        let queue_path = data_dir.join("offline.sqlite3");
        let queue = OfflineQueue::open(&queue_path)
            .map_err(|e| format!("Gagal membuka basis data lokal: {e}"))?;
        let vault_dir = data_dir.join("vault");
        let vault =
            platform_vault(&vault_dir).map_err(|e| format!("Gagal membuka brankas sesi: {e}"))?;
        let vault_mode = vault.mode().to_owned();
        let api = ApiProxy::from_env().map_err(|e| format!("Gagal memuat konfigurasi API: {e}"))?;
        let client = Arc::new(FinkasClient::new(api, vault, queue, cache_dir));

        let rt = Arc::new(
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .map_err(|e| format!("Gagal memulai runtime async: {e}"))?,
        );

        let (tx, rx) = mpsc::channel();
        let now = Utc::now();
        let (year, month_idx) = wib_billing_period(now);
        let report_month_key = format!("{year:04}-{:02}", month_idx + 1);
        let t_now = Instant::now();

        let ctrl = Self {
            rt,
            tx,
            client,
            vault_mode,
            prefs,
            prefs_path,
            auto_privacy: AutoPrivacyState::default(),
            os_dark_mode: false,
            backup_store,
            picked_folders: PickedFolders::default(),
            reveal_allowlist: RevealAllowlist::default(),
            toast_paths: HashMap::new(),
            load_seq: Arc::new(AtomicU64::new(0)),
            groups: Vec::new(),
            active_group_id: String::new(),
            active_group_name: "Finkas".to_owned(),
            pending_pin_group_id: String::new(),
            last_read_marker: String::new(),
            ledger: LedgerState::default(),
            filtered_trx: Vec::new(),
            is_online: true,
            update_release_url: None,
            master_member_search: String::new(),
            group_admin_list: Vec::new(),
            super_admins: Vec::new(),
            audit_entries: Vec::new(),
            audit_category_filter: 0,
            audit_search: String::new(),
            pending_backup_folder: None,
            dues_year: year,
            stats_year: year,
            report_month_key,
            dues_search: String::new(),
            dues_filter_mode: 0,
            history_search: String::new(),
            history_flow_filter: 0,
            bulk_selection: BulkSelection::default(),
            selected_trx_id: String::new(),
            selected_member_id: String::new(),
            editing_trx_id: String::new(),
            pending_delete_trx_id: String::new(),
            pending_confirm: PendingConfirm::None,
            start_instant: t_now,
            last_frame: t_now,
            saldo_roll: KpiRollState::new(0),
            masuk_roll: KpiRollState::new(0),
            keluar_roll: KpiRollState::new(0),
            save_btn: LiquidSaveMachine::default(),
            copy_ms: 0.0,
            medallion_ms: 0.0,
            medallion_stage: 0,
            toasts: ToastQueue::default(),
            kasi: KasiEngine::default(),
        };
        Ok((ctrl, rx))
    }

    pub fn is_effective_admin(&self) -> bool {
        let snap = self.client.session_snapshot();
        snap.is_admin && snap.admin_view_mode == "admin"
    }

    pub fn save_prefs(&self) {
        let _ = self.prefs.save_to(&self.prefs_path);
    }

    pub fn push_toast(
        &mut self,
        ui: &AppWindow,
        kind: i32,
        title: &str,
        message: &str,
        action: &str,
    ) -> i32 {
        let id = self.toasts.push(kind, title, message, action);
        sync_toasts_to_ui(ui, &self.toasts);
        id
    }

    pub fn push_file_toast(&mut self, ui: &AppWindow, title: &str, path: PathBuf) {
        let file_label = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("berkas")
            .to_owned();
        if let Some(canon) = self.reveal_allowlist.allow(&path) {
            let id = self.push_toast(ui, 1, title, &file_label, "Buka Folder");
            self.toast_paths.insert(id, canon);
        } else {
            self.push_toast(ui, 1, title, &file_label, "");
        }
    }

    pub fn trigger_medallion(&mut self, ui: &AppWindow, tone: i32, label: &str) {
        self.medallion_stage = 1;
        self.medallion_ms = 0.0;
        ui.set_medallion_tone(tone);
        ui.set_medallion_label(label.into());
        ui.set_medallion_stage(1);
    }

    pub fn effective_dark_mode(&self) -> bool {
        match self.prefs.theme_mode {
            1 => true,
            2 => self.os_dark_mode,
            _ => false,
        }
    }

    pub fn apply_theme_to_ui(&mut self, ui: &AppWindow) {
        let dark = self.effective_dark_mode();
        self.prefs.dark_mode = dark;
        let theme = ui.global::<Theme>();
        theme.set_dark_mode(dark);
        ui.set_theme_mode(self.prefs.theme_mode);
    }

    pub fn apply_privacy_to_ui(&self, ui: &AppWindow) {
        let effective = self.auto_privacy.effective_privacy(self.prefs.privacy_mode);
        ui.global::<Theme>().set_privacy_mode(effective);
        ui.set_privacy_persisted(self.prefs.privacy_mode);
        ui.set_auto_privacy_blur(self.prefs.auto_privacy_blur);
    }

    pub fn format_kpi_amount(&self, amount: i64) -> String {
        format_rp_mode(amount, self.prefs.compact_numbers)
    }

    pub fn apply_prefs_to_ui(&mut self, ui: &AppWindow) {
        let theme = ui.global::<Theme>();
        theme.set_palette_index(self.prefs.palette_index);
        theme.set_reduced_motion(self.prefs.reduced_motion);
        theme.set_ambient_enabled(self.prefs.ambient_enabled);
        self.apply_theme_to_ui(ui);
        self.apply_privacy_to_ui(ui);
        ui.set_compact_mode(if self.prefs.compact_numbers { 1 } else { 0 });
        ui.set_vault_mode(self.vault_mode.clone().into());
        self.kasi.visible = self.prefs.kasi_visible;
        ui.set_kasi_visible(self.prefs.kasi_visible);
        ui.set_sidebar_collapsed(self.prefs.sidebar_collapsed);
        self.refresh_settings_ui(ui);
    }

    pub fn sync_session_to_ui(&self, ui: &AppWindow) {
        let snap = self.client.session_snapshot();
        ui.set_is_admin(snap.is_admin);
        ui.set_is_super_admin(snap.is_super_admin);
        ui.set_admin_email(snap.admin_email.into());
        ui.set_admin_view_mode(snap.admin_view_mode.clone().into());
        ui.global::<Theme>()
            .set_admin_mode(snap.is_admin && snap.admin_view_mode == "admin");
    }

    pub fn sync_groups_to_ui(&self, ui: &AppWindow) {
        let is_super = self.client.is_super_admin();
        let items: Vec<GroupItem> = self
            .groups
            .iter()
            .map(|g| {
                let unlocked = is_super || self.client.resolve_session_token(&g.id, false).is_some();
                GroupItem {
                    id: g.id.clone().into(),
                    nama: g.nama.clone().into(),
                    locked: !unlocked,
                    active: g.id == self.active_group_id,
                }
            })
            .collect();
        ui.set_groups(ModelRc::new(VecModel::from(items)));
        ui.set_active_group_id(self.active_group_id.clone().into());
        ui.set_active_group_name(self.active_group_name.clone().into());
    }

    pub fn sync_queue_count_to_ui(&self, ui: &AppWindow) {
        let count = if self.active_group_id.is_empty() {
            0
        } else {
            list_group_queue(&self.client, &self.active_group_id)
                .map(|s| s.items.len() as i32)
                .unwrap_or(0)
        };
        ui.set_pending_queue_count(count);
    }

    pub fn sync_options_to_ui(&self, ui: &AppWindow) {
        let cats: Vec<SimpleOption> = self
            .ledger
            .kategori
            .iter()
            .map(|k| SimpleOption {
                id: k.id_kategori.clone().into(),
                label: format!("{} ({})", k.nama_kategori, k.tipe).into(),
            })
            .collect();
        ui.set_category_options(ModelRc::new(VecModel::from(cats)));

        let mems: Vec<SimpleOption> = self
            .ledger
            .anggota
            .iter()
            .filter(|a| a.status_aktif == "Aktif")
            .map(|a| SimpleOption {
                id: a.id_anggota.clone().into(),
                label: a.nama_anggota.clone().into(),
            })
            .collect();
        ui.set_member_options(ModelRc::new(VecModel::from(mems)));
    }

    pub fn apply_ledger(&mut self, ui: &AppWindow, state: LedgerState, roll_from_zero: bool) {
        self.ledger = state;
        let valid_ids: HashSet<String> = self
            .ledger
            .anggota
            .iter()
            .filter(|a| a.status_aktif == "Aktif")
            .map(|a| a.id_anggota.clone())
            .collect();
        self.bulk_selection.retain_valid(&valid_ids);

        let (saldo, masuk, keluar) = compute_totals(&self.ledger);
        if roll_from_zero {
            self.saldo_roll.roll_from_zero(saldo);
            self.masuk_roll.roll_from_zero(masuk);
            self.keluar_roll.roll_from_zero(-keluar);
        } else {
            self.saldo_roll.roll_to(saldo);
            self.masuk_roll.roll_to(masuk);
            self.keluar_roll.roll_to(-keluar);
        }
        ui.set_kpi_saldo_text(self.format_kpi_amount(self.saldo_roll.current).into());
        ui.set_kpi_masuk_text(self.format_kpi_amount(self.masuk_roll.current).into());
        ui.set_kpi_keluar_text(self.format_kpi_amount(self.keluar_roll.current).into());

        self.sync_options_to_ui(ui);
        self.refresh_dues_ui(ui);
        self.refresh_history_ui(ui);
        self.refresh_stats_ui(ui);
        self.refresh_cash_report_ui(ui);
        self.refresh_master_ui(ui);
        self.refresh_queue_ui(ui);
        self.refresh_settings_ui(ui);
        self.refresh_palette_ui(ui);

        if !self.selected_trx_id.is_empty() {
            let sid = self.selected_trx_id.clone();
            self.populate_receipt_inspector(ui, &sid);
        }
        if !self.selected_member_id.is_empty() {
            let mid = self.selected_member_id.clone();
            self.populate_member_inspector(ui, &mid);
        }
    }

    pub fn refresh_dues_ui(&self, ui: &AppWindow) {
        let payload = build_dues_view(
            &self.ledger,
            self.dues_year,
            &self.dues_search,
            self.dues_filter_mode,
            &self.bulk_selection,
            Utc::now(),
        );
        let rows: Vec<DuesRowItem> = payload
            .rows
            .into_iter()
            .map(|r| {
                let cells: Vec<DuesCellItem> = r
                    .cells
                    .into_iter()
                    .map(|c| DuesCellItem {
                        member_id: c.member_id.into(),
                        month_index: c.month_index,
                        year: c.year,
                        status_code: c.status_code,
                        label: c.label.into(),
                        tooltip: c.tooltip.into(),
                        is_future_or_skipped: c.is_future_or_skipped,
                    })
                    .collect();
                DuesRowItem {
                    member_id: r.member_id.into(),
                    member_name: r.member_name.into(),
                    nomor_wa: r.nomor_wa.into(),
                    arrears_text: r.arrears_text.into(),
                    arrears_raw: r.arrears_raw.clamp(i32::MIN as i64, i32::MAX as i64) as i32,
                    paid_total_text: r.paid_total_text.into(),
                    expected_total_text: r.expected_total_text.into(),
                    unpaid_months: r.unpaid_months,
                    partial_months: r.partial_months,
                    checked: r.checked,
                    cells: ModelRc::new(VecModel::from(cells)),
                }
            })
            .collect();

        ui.set_dues_year(payload.year);
        ui.set_dues_active_count(payload.active_count);
        ui.set_dues_paid_up_count(payload.paid_up_count);
        ui.set_dues_unpaid_member_count(payload.unpaid_member_count);
        ui.set_dues_total_arrears_text(payload.total_arrears_text.into());
        ui.set_dues_skipped_note(payload.skipped_note.into());
        ui.set_bulk_selected_count(self.bulk_selection.len() as i32);
        ui.set_dues_rows(ModelRc::new(VecModel::from(rows)));
    }

    pub fn refresh_history_ui(&mut self, ui: &AppWindow) {
        let (raw, items) = filter_history(
            &self.ledger,
            &self.history_search,
            self.history_flow_filter,
            "",
        );
        self.filtered_trx = raw;
        let ui_rows: Vec<HistoryRowItem> = items
            .into_iter()
            .map(|r| HistoryRowItem {
                id_transaksi: r.id_transaksi.into(),
                date_text: r.date_text.into(),
                kategori_name: r.kategori_name.into(),
                anggota_name: r.anggota_name.into(),
                keterangan: r.keterangan.into(),
                period_text: r.period_text.into(),
                amount_text: r.amount_text.into(),
                is_income: r.is_income,
                is_pending: r.is_pending,
                has_attachment: r.has_attachment,
                attachment_name: r.attachment_name.into(),
            })
            .collect();
        ui.set_history_rows(ModelRc::new(VecModel::from(ui_rows)));
        ui.set_selected_trx_id(self.selected_trx_id.clone().into());
    }

    pub fn refresh_stats_ui(&self, ui: &AppWindow) {
        let payload = build_stats_view(&self.ledger, self.stats_year, Utc::now());
        let bars: Vec<StatsBarItem> = payload
            .bars
            .into_iter()
            .map(|b| StatsBarItem {
                short_name: b.short_name.into(),
                label: b.label.into(),
                inflow_ratio: b.inflow_ratio,
                outflow_ratio: b.outflow_ratio,
                running_ratio: b.running_ratio,
                inflow_text: b.inflow_text.into(),
                outflow_text: b.outflow_text.into(),
                running_text: b.running_text.into(),
            })
            .collect();
        let breakdown: Vec<StatsBreakdownItem> = payload
            .breakdown
            .into_iter()
            .map(|b| StatsBreakdownItem {
                label: b.label.into(),
                amount_text: b.amount_text.into(),
                percent: b.percent,
                is_compliance: b.is_compliance,
            })
            .collect();

        ui.set_stats_year(payload.year);
        ui.set_stats_compliance_pct(payload.compliance_pct);
        ui.set_stats_total_in(payload.total_in_text.into());
        ui.set_stats_total_out(payload.total_out_text.into());
        ui.set_stats_ending_balance(payload.ending_balance_text.into());
        ui.set_stats_bars(ModelRc::new(VecModel::from(bars)));
        ui.set_stats_breakdown(ModelRc::new(VecModel::from(breakdown)));
    }

    pub fn refresh_cash_report_ui(&self, ui: &AppWindow) {
        let payload = build_cash_report_view(&self.ledger, &self.report_month_key);
        let rows: Vec<CashReportRowItem> = payload
            .rows
            .into_iter()
            .map(|r| CashReportRowItem {
                no: r.no,
                date_text: r.date_text.into(),
                time_text: r.time_text.into(),
                id_transaksi: r.id_transaksi.into(),
                kategori_name: r.kategori_name.into(),
                anggota_name: r.anggota_name.into(),
                keterangan: r.keterangan.into(),
                inflow_text: r.inflow_text.into(),
                outflow_text: r.outflow_text.into(),
                balance_text: r.balance_text.into(),
            })
            .collect();

        ui.set_report_month_label(payload.month_label.into());
        ui.set_report_opening(payload.opening_text.into());
        ui.set_report_income(payload.income_text.into());
        ui.set_report_expense(payload.expense_text.into());
        ui.set_report_net(payload.net_change_text.into());
        ui.set_report_closing(payload.closing_text.into());
        ui.set_report_has_errors(payload.has_errors);
        ui.set_report_error_summary(payload.error_summary.into());
        ui.set_report_rows(ModelRc::new(VecModel::from(rows)));
    }

    pub fn refresh_palette_ui(&self, ui: &AppWindow) {
        let query = ui.get_palette_query().to_string();
        let is_super = self.client.is_super_admin();
        let groups: Vec<(String, String, bool)> = self
            .groups
            .iter()
            .map(|g| {
                let locked = !is_super && self.client.resolve_session_token(&g.id, false).is_none();
                (g.id.clone(), g.nama.clone(), locked)
            })
            .collect();
        let results: Vec<PaletteResultItem> = build_palette_results(
            &query,
            &self.ledger,
            &groups,
            self.auto_privacy.effective_privacy(self.prefs.privacy_mode),
            self.is_effective_admin(),
        )
        .into_iter()
        .map(|e| PaletteResultItem {
            id: e.id.into(),
            kind: e.kind.into(),
            title: e.title.into(),
            subtitle: e.subtitle.into(),
            icon: e.icon.into(),
        })
        .collect();
        ui.set_palette_results(ModelRc::new(VecModel::from(results)));
    }

    pub fn populate_receipt_inspector(&mut self, ui: &AppWindow, id: &str) -> bool {
        let Some(trx) = self
            .ledger
            .transaksi
            .iter()
            .find(|t| t.id_transaksi == id)
            .cloned()
        else {
            return false;
        };
        self.selected_trx_id = trx.id_transaksi.clone();
        ui.set_selected_trx_id(trx.id_transaksi.clone().into());
        let is_income = trx.tipe_arus == "Masuk";
        let kat = self
            .ledger
            .kategori
            .iter()
            .find(|k| k.id_kategori == trx.id_kategori)
            .map(|k| k.nama_kategori.as_str())
            .unwrap_or("Umum");
        let ang = self
            .ledger
            .anggota
            .iter()
            .find(|a| a.id_anggota == trx.id_anggota)
            .map(|a| a.nama_anggota.as_str())
            .unwrap_or("");
        let period = if !trx.bulan_iuran.is_empty() && trx.bulan_iuran != "-" {
            format!("{} {}", trx.bulan_iuran, trx.tahun_iuran)
        } else {
            String::new()
        };

        ui.set_rec_id(trx.id_transaksi.clone().into());
        ui.set_rec_date(format_wib_datetime_long(&trx.timestamp).into());
        ui.set_rec_amount(
            if is_income {
                format!("+{}", format_rupiah(trx.nominal))
            } else {
                format_rp_signed(trx.nominal, true)
            }
            .into(),
        );
        ui.set_rec_is_income(is_income);
        ui.set_rec_is_pending(is_unsynced_temp_id(&trx.id_transaksi));
        ui.set_rec_kategori(kat.into());
        ui.set_rec_anggota(ang.into());
        ui.set_rec_period(period.into());
        ui.set_rec_keterangan(trx.keterangan.into());
        ui.set_rec_has_attachment(trx.bukti.is_some());
        ui.set_rec_attachment_name(trx.bukti.map(|b| b.name).unwrap_or_default().into());
        true
    }

    pub fn populate_member_inspector(&mut self, ui: &AppWindow, member_id: &str) -> bool {
        let Some((name, wa, lifetime, paid_year, arrears, unpaid_months)) =
            member_summary_payload(&self.ledger, member_id, self.dues_year, Utc::now())
        else {
            return false;
        };
        self.selected_member_id = member_id.to_owned();
        ui.set_mem_id(member_id.into());
        ui.set_mem_name(name.into());
        ui.set_mem_wa(wa.into());
        ui.set_mem_lifetime(lifetime.into());
        ui.set_mem_paid_year(paid_year.into());
        ui.set_mem_arrears(arrears.into());
        ui.set_mem_unpaid_months(unpaid_months);
        true
    }

    pub fn refresh_master_ui(&self, ui: &AppWindow) {
        let q = self.master_member_search.trim().to_ascii_lowercase();
        let mut trx_by_member: HashMap<&str, i32> = HashMap::new();
        let mut trx_by_cat: HashMap<&str, i32> = HashMap::new();
        for t in &self.ledger.transaksi {
            *trx_by_member.entry(t.id_anggota.as_str()).or_insert(0) += 1;
            *trx_by_cat.entry(t.id_kategori.as_str()).or_insert(0) += 1;
        }

        let members: Vec<MasterMemberItem> = self
            .ledger
            .anggota
            .iter()
            .filter(|a| {
                if q.is_empty() {
                    return true;
                }
                a.nama_anggota.to_ascii_lowercase().contains(&q)
                    || a.nomor_wa.to_ascii_lowercase().contains(&q)
                    || a.id_anggota.to_ascii_lowercase().contains(&q)
            })
            .map(|a| {
                let is_active = a.status_aktif.eq_ignore_ascii_case("Aktif");
                let wa_display = if a.nomor_wa.trim().is_empty() || a.nomor_wa.trim() == "-" {
                    "Tanpa WA".to_owned()
                } else {
                    a.nomor_wa.clone()
                };
                MasterMemberItem {
                    id: a.id_anggota.clone().into(),
                    nama: a.nama_anggota.clone().into(),
                    nomor_wa: a.nomor_wa.clone().into(),
                    wa_display: wa_display.into(),
                    status_aktif: a.status_aktif.clone().into(),
                    is_active,
                    tanggal_gabung: if a.tanggal_gabung.trim().is_empty() {
                        "—".into()
                    } else {
                        format_wib_short(&a.tanggal_gabung).into()
                    },
                    trx_count: *trx_by_member.get(a.id_anggota.as_str()).unwrap_or(&0),
                }
            })
            .collect();
        ui.set_master_members(ModelRc::new(VecModel::from(members)));

        let cats: Vec<MasterCategoryItem> = self
            .ledger
            .kategori
            .iter()
            .map(|k| MasterCategoryItem {
                id: k.id_kategori.clone().into(),
                nama: k.nama_kategori.clone().into(),
                tipe: k.tipe.clone().into(),
                is_income: k.tipe.eq_ignore_ascii_case("Masuk"),
                trx_count: *trx_by_cat.get(k.id_kategori.as_str()).unwrap_or(&0),
            })
            .collect();
        ui.set_master_categories(ModelRc::new(VecModel::from(cats)));

        ui.set_master_kas_start_input(self.ledger.kas_start.clone().into());
        let skipped: Vec<SkippedMonthItem> = self
            .ledger
            .skipped_months
            .iter()
            .map(|code| {
                let label = format_skipped_month_label(code);
                SkippedMonthItem {
                    code: code.clone().into(),
                    label: label.into(),
                }
            })
            .collect();
        ui.set_master_skipped_months(ModelRc::new(VecModel::from(skipped)));

        if let Some(pa) = &self.ledger.payment_account {
            ui.set_master_pay_bank(pa.bank.clone().into());
            ui.set_master_pay_number(pa.number.clone().into());
            ui.set_master_pay_holder(pa.holder.clone().into());
            ui.set_master_pay_whatsapp(pa.whatsapp.clone().into());
        } else {
            ui.set_master_pay_bank("".into());
            ui.set_master_pay_number("".into());
            ui.set_master_pay_holder("".into());
            ui.set_master_pay_whatsapp("".into());
        }

        self.refresh_group_admin_ui(ui);
        self.refresh_super_admins_ui(ui);
    }

    pub fn refresh_group_admin_ui(&self, ui: &AppWindow) {
        let rows: Vec<GroupAdminItem> = self
            .group_admin_list
            .iter()
            .map(|g| GroupAdminItem {
                id: g.id.clone().into(),
                nama: g.nama.clone().into(),
                dibuat: if g.dibuat.trim().is_empty() {
                    "—".into()
                } else {
                    format_wib_short(&g.dibuat).into()
                },
                is_default: g.id == "default" || g.id == "grup-default",
                is_active: g.id == self.active_group_id,
            })
            .collect();
        ui.set_group_admin_rows(ModelRc::new(VecModel::from(rows)));
    }

    pub fn refresh_super_admins_ui(&self, ui: &AppWindow) {
        let rows: Vec<SuperAdminItem> = self
            .super_admins
            .iter()
            .map(|s| SuperAdminItem {
                email: s.email.clone().into(),
                is_primary: s.is_primary,
            })
            .collect();
        ui.set_super_admin_rows(ModelRc::new(VecModel::from(rows)));
    }

    pub fn refresh_queue_ui(&self, ui: &AppWindow) {
        if self.active_group_id.is_empty() {
            ui.set_pending_queue_count(0);
            ui.set_queue_other_group_count(0);
            ui.set_queue_unscoped_count(0);
            ui.set_queue_items(ModelRc::new(VecModel::from(Vec::<OfflineQueueItem>::new())));
            return;
        }
        match list_group_queue(&self.client, &self.active_group_id) {
            Ok(snap) => {
                ui.set_pending_queue_count(snap.items.len() as i32);
                ui.set_queue_other_group_count(snap.other_group_count as i32);
                ui.set_queue_unscoped_count(snap.unscoped_count as i32);
                let items: Vec<OfflineQueueItem> = snap
                    .items
                    .iter()
                    .map(|val| {
                        let row = format_queue_row(val);
                        OfflineQueueItem {
                            id: row.id.clamp(i32::MIN as i64, i32::MAX as i64) as i32,
                            action_label: row.action_label.into(),
                            action_code: row.action_code.into(),
                            summary: row.summary.into(),
                            queued_at: row.queued_at.into(),
                            operation_tag: row.operation_tag.into(),
                        }
                    })
                    .collect();
                ui.set_queue_items(ModelRc::new(VecModel::from(items)));
            }
            Err(_) => {
                ui.set_pending_queue_count(0);
                ui.set_queue_other_group_count(0);
                ui.set_queue_unscoped_count(0);
                ui.set_queue_items(ModelRc::new(VecModel::from(Vec::<OfflineQueueItem>::new())));
            }
        }
    }

    pub fn refresh_audit_ui(&self, ui: &AppWindow) {
        let rows: Vec<AuditLogItem> =
            filter_audit_entries(&self.audit_entries, self.audit_category_filter, &self.audit_search)
                .into_iter()
                .map(|r| AuditLogItem {
                    timestamp: r.timestamp.into(),
                    aksi: r.aksi.into(),
                    detail: r.detail.into(),
                    category: r.category,
                    badge_label: r.badge_label.into(),
                })
                .collect();
        ui.set_audit_rows(ModelRc::new(VecModel::from(rows)));
    }

    pub fn refresh_settings_ui(&self, ui: &AppWindow) {
        ui.set_vault_mode(self.vault_mode.clone().into());
        if let Ok(cfg) = self.backup_store.load() {
            ui.set_backup_enabled(cfg.enabled);
            let folder_display = self
                .pending_backup_folder
                .clone()
                .or(cfg.folder)
                .unwrap_or_default();
            ui.set_backup_folder(folder_display.into());
            ui.set_backup_interval_hours(cfg.interval_hours.to_string().into());
            ui.set_backup_max_files(cfg.max_files.to_string().into());
            let last_at = cfg
                .last_backup_at_by_group
                .get(&self.active_group_id)
                .map(|s| format_wib_short(s))
                .unwrap_or_else(|| "Belum pernah".to_owned());
            ui.set_backup_last_at(last_at.into());
        } else {
            ui.set_backup_enabled(false);
            ui.set_backup_folder(
                self.pending_backup_folder
                    .clone()
                    .unwrap_or_default()
                    .into(),
            );
            ui.set_backup_last_at("Belum pernah".into());
        }
    }

    pub fn maybe_run_auto_backup(&self) {
        if !self.is_effective_admin() {
            return;
        }
        let gid = self.active_group_id.clone();
        if gid.is_empty() || self.ledger.transaksi.is_empty() {
            return;
        }
        let Ok(mut cfg) = self.backup_store.load() else {
            return;
        };
        if !cfg.enabled {
            return;
        }
        let Some(folder_str) = cfg.folder.clone() else {
            return;
        };
        if is_unc_path(&folder_str) {
            return;
        }
        let folder = PathBuf::from(&folder_str);
        if !folder.is_dir() {
            return;
        }
        let due = match cfg.last_backup_at_by_group.get(&gid) {
            None => true,
            Some(prev) => chrono::DateTime::parse_from_rfc3339(prev)
                .map(|dt| (Utc::now() - dt.to_utc()).num_hours() >= cfg.interval_hours as i64)
                .unwrap_or(true),
        };
        if !due {
            return;
        }
        if let Ok(snapshot_json) = serde_json::to_string(&self.ledger) {
            if let Ok(res) = write_backup(&folder, &gid, &snapshot_json, cfg.max_files) {
                cfg.last_backup_at_by_group.insert(gid, res.timestamp);
                let _ = self.backup_store.save(cfg);
            }
        }
    }
}

pub fn sync_toasts_to_ui(ui: &AppWindow, queue: &ToastQueue) {
    let items: Vec<ToastItem> = queue
        .items
        .iter()
        .map(|t| ToastItem {
            id: t.id,
            kind: t.kind,
            title: t.title.clone().into(),
            message: t.message.clone().into(),
            progress: t.progress(),
            action_label: t.action_label.clone().into(),
            visible: true,
        })
        .collect();
    ui.set_toasts(ModelRc::new(VecModel::from(items)));
}

pub fn dispatch_ui_event(ctrl: &SharedController, ui: &AppWindow, event: UiEvent) {
    match event {
        UiEvent::BootFinished {
            groups_res,
            update_res,
        } => {
            let initial_id = {
                let mut c = ctrl.borrow_mut();
                if let Some(upd) = update_res {
                    let latest = upd.latest_version.clone().unwrap_or_default();
                    let notes = upd.notes.clone().unwrap_or_default();
                    c.update_release_url = Some(upd.release_url.clone());
                    ui.set_update_available(upd.available);
                    ui.set_update_notes(notes.into());
                    if upd.available {
                        ui.set_update_banner(
                            format!("Pembaruan tersedia: Finkas {latest} (saat ini v{APP_VERSION})")
                                .into(),
                        );
                        ui.set_update_status_text(
                            format!("Tersedia versi baru: Finkas {latest} (terpasang v{APP_VERSION})")
                                .into(),
                        );
                    } else {
                        ui.set_update_status_text(
                            format!("Sudah versi terbaru · Finkas v{APP_VERSION}").into(),
                        );
                    }
                }
                if groups_res.status {
                    c.is_online = true;
                    ui.set_is_online(true);
                    c.groups = groups_res.data.unwrap_or_default();
                    let preferred = c.prefs.last_group_id.clone();
                    c.groups
                        .iter()
                        .find(|g| g.id == preferred)
                        .or_else(|| c.groups.first())
                        .map(|g| g.id.clone())
                } else {
                    c.is_online = false;
                    ui.set_is_online(false);
                    ui.set_connection_label("Mode Offline · Gagal memuat grup".into());
                    let last_gid = c.prefs.last_group_id.clone();
                    if !last_gid.is_empty() {
                        if let Some(cached) = c.client.load_cached_group_data(&last_gid) {
                            c.active_group_id = last_gid.clone();
                            c.active_group_name = last_gid;
                            c.apply_ledger(ui, cached, true);
                        }
                    }
                    c.push_toast(ui, 3, "Koneksi terputus", &groups_res.message, "");
                    return;
                }
            };
            if let Some(gid) = initial_id {
                request_switch_group(ctrl, ui, &gid, true);
            } else {
                ctrl.borrow().sync_groups_to_ui(ui);
                ui.set_connection_label("Tidak ada grup tersedia".into());
            }
        }
        UiEvent::GroupDataFetched {
            seq,
            group_id,
            roll_kpi,
            res,
        } => {
            {
                let c = ctrl.borrow();
                if c.active_group_id != group_id || c.load_seq.load(Ordering::SeqCst) != seq {
                    return;
                }
            }
            ui.set_is_loading(false);
            let mut c = ctrl.borrow_mut();
            if res.status {
                if let Some(data) = res.data {
                    c.is_online = true;
                    c.last_read_marker = data.read_marker;
                    ui.set_is_online(true);
                    ui.set_connection_label("Terhubung · Siap Offline".into());
                    c.apply_ledger(ui, data.state, roll_kpi);
                    c.sync_session_to_ui(ui);
                    c.sync_groups_to_ui(ui);
                    c.maybe_run_auto_backup();
                }
            } else if res.unauthorized {
                c.sync_session_to_ui(ui);
                c.sync_groups_to_ui(ui);
                c.pending_pin_group_id = group_id;
                ui.set_pin_group_name(c.active_group_name.clone().into());
                ui.set_pin_error(res.message.into());
                ui.set_pin_open(true);
            } else {
                c.is_online = false;
                ui.set_is_online(false);
                ui.set_connection_label("Mode Offline · Menampilkan Cache".into());
                c.push_toast(ui, 3, "Gagal memuat server", &res.message, "");
            }
        }
        UiEvent::PinVerified {
            group_id,
            ok,
            message,
        } => {
            ui.set_pin_busy(false);
            if ok {
                ui.set_pin_open(false);
                ui.set_pin_value("".into());
                ctrl.borrow_mut()
                    .push_toast(ui, 1, "PIN benar", "Grup berhasil dibuka.", "");
                request_switch_group(ctrl, ui, &group_id, true);
            } else {
                ui.set_pin_error(message.into());
            }
        }
        UiEvent::AdminLoginFinished {
            group_id,
            ok,
            message,
        } => {
            ui.set_login_busy(false);
            if ok {
                ui.set_login_open(false);
                ui.set_login_password("".into());
                let refetch_gid = {
                    let mut c = ctrl.borrow_mut();
                    c.sync_session_to_ui(ui);
                    c.sync_groups_to_ui(ui);
                    c.push_toast(ui, 1, "Berhasil masuk", "Akses pengurus aktif.", "");
                    (!group_id.is_empty() && c.active_group_id == group_id).then_some(group_id)
                };
                if let Some(gid) = refetch_gid {
                    spawn_fetch_group_data(ctrl, ui, gid, false);
                }
            } else {
                ui.set_login_error(message.into());
            }
        }
        UiEvent::LogoutFinished => {
            let mut c = ctrl.borrow_mut();
            c.bulk_selection.clear();
            c.audit_entries.clear();
            c.group_admin_list.clear();
            c.super_admins.clear();
            c.sync_session_to_ui(ui);
            c.sync_groups_to_ui(ui);
            c.refresh_audit_ui(ui);
            c.refresh_group_admin_ui(ui);
            c.refresh_super_admins_ui(ui);
            ui.set_inspector_mode("theme".into());
            c.push_toast(ui, 0, "Berhasil keluar", "Sesi pengurus dihapus.", "");
        }
        UiEvent::MutationDelivered {
            group_id,
            success_title,
            medallion_tone,
            is_edit,
            delivery,
        } => {
            let mut should_refetch = false;
            {
                let mut c = ctrl.borrow_mut();
                c.sync_queue_count_to_ui(ui);
                let same_group = c.active_group_id == group_id;
                match delivery {
                    Ok(d) if d.queued => {
                        if same_group {
                            c.kasi.trigger_dues_settled();
                        }
                        c.push_toast(
                            ui,
                            2,
                            "Disimpan ke antrean offline",
                            "Akan dikirim otomatis saat koneksi pulih.",
                            "",
                        );
                    }
                    Ok(d) if d.delivered => {
                        let body = d.response.unwrap_or_default();
                        let ok = body["status"].as_bool().unwrap_or(false);
                        if ok {
                            if same_group {
                                if is_edit {
                                    if let Some(new_id) = body["data"]["idTransaksi"]
                                        .as_str()
                                        .filter(|s| !s.is_empty())
                                    {
                                        c.selected_trx_id = new_id.to_owned();
                                        c.editing_trx_id = new_id.to_owned();
                                        ui.set_selected_trx_id(new_id.into());
                                    }
                                } else if medallion_tone == 2 {
                                    c.selected_trx_id.clear();
                                    ui.set_selected_trx_id("".into());
                                    ui.set_inspector_mode("theme".into());
                                }
                                c.kasi.trigger_dues_settled();
                                c.trigger_medallion(ui, medallion_tone, success_title);
                                should_refetch = true;
                            }
                            c.push_toast(ui, 1, success_title, "Data disinkronkan ke server.", "");
                        } else {
                            let msg = body["message"]
                                .as_str()
                                .unwrap_or("Permintaan ditolak server.")
                                .to_owned();
                            if same_group {
                                c.save_btn.will_fail = true;
                                ui.set_form_error(msg.clone().into());
                            }
                            c.push_toast(ui, 3, "Gagal menyimpan", &msg, "");
                        }
                    }
                    Ok(_) => {
                        if same_group {
                            c.save_btn.will_fail = true;
                        }
                        c.push_toast(ui, 3, "Koneksi gagal", "Perubahan belum terkirim.", "");
                    }
                    Err(e) => {
                        if same_group {
                            c.save_btn.will_fail = true;
                            ui.set_form_error(e.clone().into());
                        }
                        c.push_toast(ui, 3, "Gagal menyimpan", &e, "");
                    }
                }
            }
            if should_refetch {
                spawn_fetch_group_data(ctrl, ui, group_id, false);
            }
        }
        UiEvent::AttachmentUploaded { group_id, res } => {
            if res.status {
                let same_group = {
                    let mut c = ctrl.borrow_mut();
                    c.push_toast(ui, 1, "Bukti diunggah", &res.message, "");
                    c.active_group_id == group_id
                };
                if same_group {
                    spawn_fetch_group_data(ctrl, ui, group_id, false);
                }
            } else {
                ctrl.borrow_mut()
                    .push_toast(ui, 3, "Unggah gagal", &res.message, "");
            }
        }
        UiEvent::AttachmentDownloaded { res } => {
            if let Some(att) = res.data.filter(|_| res.status) {
                match save_bytes_dialog(&att.name, "Lampiran", "bin", &att.bytes) {
                    Ok(Some(path)) => {
                        ctrl.borrow_mut()
                            .push_file_toast(ui, "Bukti disimpan", path);
                    }
                    Ok(None) => {}
                    Err(e) => {
                        ctrl.borrow_mut()
                            .push_toast(ui, 3, "Gagal menyimpan", &e, "");
                    }
                }
            } else {
                ctrl.borrow_mut()
                    .push_toast(ui, 3, "Unduh gagal", &res.message, "");
            }
        }
        UiEvent::AttachmentDeleted { group_id, res } => {
            if res.status {
                let same_group = {
                    let mut c = ctrl.borrow_mut();
                    c.push_toast(ui, 1, "Bukti dihapus", &res.message, "");
                    c.active_group_id == group_id
                };
                if same_group {
                    spawn_fetch_group_data(ctrl, ui, group_id, false);
                }
            } else {
                ctrl.borrow_mut()
                    .push_toast(ui, 3, "Hapus bukti gagal", &res.message, "");
            }
        }
        UiEvent::HeartbeatUpdate { group_id } => {
            if ctrl.borrow().active_group_id == group_id {
                spawn_fetch_group_data(ctrl, ui, group_id, false);
            }
        }
        UiEvent::QueueSynced { group_id, res } => {
            ui.set_queue_syncing(false);
            let mut should_refetch = false;
            {
                let mut c = ctrl.borrow_mut();
                c.refresh_queue_ui(ui);
                match res {
                    Ok(report) => {
                        let applied = report.success_count + report.duplicate_count;
                        if report.stopped_unauthorized {
                            c.push_toast(
                                ui,
                                3,
                                "Sesi berakhir",
                                "Masuk kembali sebagai pengurus untuk melanjutkan sinkronisasi.",
                                "",
                            );
                        } else if report.stopped_unreachable {
                            c.push_toast(
                                ui,
                                2,
                                "Koneksi terputus",
                                &format!("{applied} mutasi terkirim sebelum koneksi hilang."),
                                "",
                            );
                        } else if !report.rejected.is_empty() {
                            let msg = format!(
                                "{applied} terkirim, {} ditolak server.",
                                report.rejected.len()
                            );
                            c.push_toast(ui, 2, "Sinkronisasi selesai sebagian", &msg, "");
                            send_os_notification("Sinkronisasi Antrean Finkas", &msg);
                        } else if applied > 0 {
                            let msg = format!("{applied} mutasi offline berhasil disinkronkan.");
                            c.push_toast(ui, 1, "Sinkronisasi selesai", &msg, "");
                            send_os_notification("Sinkronisasi Antrean Finkas", &msg);
                        } else {
                            c.push_toast(
                                ui,
                                0,
                                "Tidak ada mutasi dikirim",
                                "Tidak ada antrean yang cocok untuk grup dan sesi saat ini.",
                                "",
                            );
                        }
                        if applied > 0 {
                            should_refetch = true;
                        }
                    }
                    Err(e) => {
                        c.push_toast(ui, 3, "Sinkronisasi gagal", &e, "");
                    }
                }
            }
            if should_refetch && ctrl.borrow().active_group_id == group_id {
                spawn_fetch_group_data(ctrl, ui, group_id, false);
            }
        }
        UiEvent::AuditLogFetched { group_id, res } => {
            ui.set_audit_loading(false);
            let mut c = ctrl.borrow_mut();
            if c.active_group_id != group_id {
                return;
            }
            if res.status {
                c.audit_entries = res.data.unwrap_or_default();
                c.refresh_audit_ui(ui);
            } else {
                c.push_toast(ui, 3, "Gagal memuat audit log", &res.message, "");
            }
        }
        UiEvent::SuperAdminsFetched { res } => {
            let mut c = ctrl.borrow_mut();
            if res.status {
                c.super_admins = res.data.unwrap_or_default();
                c.refresh_super_admins_ui(ui);
            } else {
                c.push_toast(ui, 3, "Gagal memuat super admin", &res.message, "");
            }
        }
        UiEvent::SuperAdminMutated { res } => {
            if res.status {
                ui.set_master_new_super_admin_email("".into());
                ctrl.borrow_mut()
                    .push_toast(ui, 1, "Super admin diperbarui", &res.message, "");
                spawn_fetch_super_admins(ctrl);
            } else {
                ctrl.borrow_mut()
                    .push_toast(ui, 3, "Operasi super admin gagal", &res.message, "");
            }
        }
        UiEvent::GroupAdminListFetched { res } => {
            let mut c = ctrl.borrow_mut();
            if res.status {
                let list = res.data.unwrap_or_default();
                c.group_admin_list = list.clone();
                if !list.is_empty() {
                    c.groups = list;
                    c.sync_groups_to_ui(ui);
                }
                c.refresh_group_admin_ui(ui);
            } else {
                c.push_toast(ui, 3, "Gagal memuat daftar grup", &res.message, "");
            }
        }
        UiEvent::GroupAdminMutated {
            title,
            deleted_group_id,
            res,
        } => {
            if res.status {
                let reset_active = {
                    let mut c = ctrl.borrow_mut();
                    c.push_toast(ui, 1, title, &res.message, "");
                    if let Some(del_gid) = deleted_group_id {
                        c.groups.retain(|g| g.id != del_gid);
                        c.group_admin_list.retain(|g| g.id != del_gid);
                        if c.active_group_id == del_gid {
                            c.active_group_id.clear();
                            c.active_group_name = "Finkas".to_owned();
                            c.prefs.last_group_id.clear();
                            c.save_prefs();
                            c.bulk_selection.clear();
                            c.selected_trx_id.clear();
                            c.selected_member_id.clear();
                            c.audit_entries.clear();
                            c.apply_ledger(ui, LedgerState::default(), false);
                            c.sync_groups_to_ui(ui);
                            c.refresh_audit_ui(ui);
                            true
                        } else {
                            c.sync_groups_to_ui(ui);
                            false
                        }
                    } else {
                        ui.set_master_new_group_name("".into());
                        ui.set_master_new_group_pin("".into());
                        ui.set_master_new_group_email("".into());
                        ui.set_master_new_group_password("".into());
                        false
                    }
                };
                spawn_fetch_group_admin_list(ctrl);
                if reset_active {
                    let next_gid = ctrl.borrow().groups.first().map(|g| g.id.clone());
                    if let Some(gid) = next_gid {
                        request_switch_group(ctrl, ui, &gid, true);
                    }
                }
            } else {
                ctrl.borrow_mut()
                    .push_toast(ui, 3, "Operasi grup gagal", &res.message, "");
            }
        }
        UiEvent::SnapshotExported { group_id, res } => {
            ui.set_snapshot_busy(false);
            if res.status {
                if let Some(snap) = res.data {
                    match serde_json::to_string_pretty(&snap) {
                        Ok(json_text) => {
                            let tag = sanitize_file_tag(&group_id);
                            let name = format!(
                                "Finkas_Snapshot_{tag}_{}.json",
                                Utc::now().format("%Y%m%d_%H%M")
                            );
                            match save_text_dialog(&name, "JSON Snapshot", "json", &json_text) {
                                Ok(Some(path)) => {
                                    ctrl.borrow_mut().push_file_toast(
                                        ui,
                                        "Snapshot JSON tersimpan",
                                        path,
                                    );
                                }
                                Ok(None) => {}
                                Err(e) => {
                                    ctrl.borrow_mut().push_toast(
                                        ui,
                                        3,
                                        "Gagal menyimpan snapshot",
                                        &e,
                                        "",
                                    );
                                }
                            }
                        }
                        Err(e) => {
                            ctrl.borrow_mut().push_toast(
                                ui,
                                3,
                                "Gagal membuat JSON",
                                &e.to_string(),
                                "",
                            );
                        }
                    }
                } else {
                    ctrl.borrow_mut()
                        .push_toast(ui, 3, "Snapshot kosong", &res.message, "");
                }
            } else {
                ctrl.borrow_mut()
                    .push_toast(ui, 3, "Ekspor snapshot gagal", &res.message, "");
            }
        }
        UiEvent::SnapshotRestored { group_id, res } => {
            ui.set_snapshot_busy(false);
            if res.status {
                let same_group = {
                    let mut c = ctrl.borrow_mut();
                    let is_same = c.active_group_id == group_id;
                    if is_same {
                        c.trigger_medallion(ui, 0, "Snapshot Dipulihkan");
                    }
                    c.push_toast(ui, 1, "Snapshot dipulihkan", &res.message, "");
                    is_same
                };
                send_os_notification("Pemulihan Snapshot Finkas", &res.message);
                if same_group {
                    spawn_fetch_group_data(ctrl, ui, group_id, true);
                }
            } else {
                ctrl.borrow_mut()
                    .push_toast(ui, 3, "Pulihkan snapshot gagal", &res.message, "");
            }
        }
        UiEvent::UpdateChecked { res } => {
            ui.set_update_checking(false);
            let mut c = ctrl.borrow_mut();
            match res {
                Ok(upd) => {
                    let latest = upd.latest_version.clone().unwrap_or_default();
                    let notes = upd.notes.clone().unwrap_or_default();
                    c.update_release_url = Some(upd.release_url);
                    ui.set_update_available(upd.available);
                    ui.set_update_notes(notes.into());
                    if upd.available {
                        let msg =
                            format!("Tersedia versi baru: Finkas {latest} (terpasang v{APP_VERSION})");
                        ui.set_update_banner(
                            format!("Pembaruan tersedia: Finkas {latest} (saat ini v{APP_VERSION})")
                                .into(),
                        );
                        ui.set_update_status_text(msg.clone().into());
                        c.push_toast(ui, 1, "Pembaruan tersedia", &msg, "");
                    } else {
                        let msg = format!("Sudah versi terbaru · Finkas v{APP_VERSION}");
                        ui.set_update_status_text(msg.clone().into());
                        c.push_toast(ui, 1, "Tidak ada pembaruan", &msg, "");
                    }
                }
                Err(e) => {
                    ui.set_update_status_text(format!("Gagal memeriksa pembaruan: {e}").into());
                    c.push_toast(ui, 3, "Cek pembaruan gagal", &e, "");
                }
            }
        }
    }
}

pub fn spawn_boot(ctrl: &SharedController) {
    let (rt, client, tx) = {
        let c = ctrl.borrow();
        (c.rt.clone(), c.client.clone(), c.tx.clone())
    };
    rt.spawn(async move {
        let groups_res = client.fetch_groups().await;
        let update_res = check_github_release(APP_VERSION, None).await.ok();
        let _ = tx.send(UiEvent::BootFinished {
            groups_res,
            update_res,
        });
    });
}

pub fn request_switch_group(
    ctrl: &SharedController,
    ui: &AppWindow,
    group_id: &str,
    is_boot: bool,
) {
    let target_name = {
        let c = ctrl.borrow();
        if !is_boot && c.active_group_id == group_id {
            return;
        }
        c.groups
            .iter()
            .find(|g| g.id == group_id)
            .map(|g| g.nama.clone())
            .unwrap_or_else(|| group_id.to_owned())
    };

    let has_token = {
        let c = ctrl.borrow();
        c.client.is_super_admin() || c.client.resolve_session_token(group_id, false).is_some()
    };

    if !has_token {
        let mut c = ctrl.borrow_mut();
        c.pending_pin_group_id = group_id.to_owned();
        ui.set_pin_group_name(target_name.into());
        ui.set_pin_error("".into());
        ui.set_pin_value("".into());
        ui.set_pin_open(true);
        c.sync_groups_to_ui(ui);
        return;
    }

    {
        let mut c = ctrl.borrow_mut();
        if !is_boot && c.client.is_admin_session() && !c.client.is_super_admin() {
            c.client.clear_admin_session(true);
            c.sync_session_to_ui(ui);
        }
        c.active_group_id = group_id.to_owned();
        c.active_group_name = target_name;
        c.prefs.last_group_id = group_id.to_owned();
        c.save_prefs();
        c.bulk_selection.clear();
        c.selected_trx_id.clear();
        c.selected_member_id.clear();
        c.audit_entries.clear();
        c.sync_groups_to_ui(ui);
        c.refresh_queue_ui(ui);
        c.refresh_audit_ui(ui);
        c.refresh_settings_ui(ui);
        if let Some(cached) = c.client.load_cached_group_data(group_id) {
            c.apply_ledger(ui, cached, true);
        }
    }

    spawn_fetch_group_data(ctrl, ui, group_id.to_owned(), true);
}

pub fn spawn_fetch_group_data(
    ctrl: &SharedController,
    ui: &AppWindow,
    group_id: String,
    roll_kpi: bool,
) {
    let (seq, rt, client, tx) = {
        let c = ctrl.borrow();
        (
            c.load_seq.fetch_add(1, Ordering::SeqCst) + 1,
            c.rt.clone(),
            c.client.clone(),
            c.tx.clone(),
        )
    };
    ui.set_is_loading(true);
    rt.spawn(async move {
        let res = client.fetch_group_data(&group_id).await;
        let _ = tx.send(UiEvent::GroupDataFetched {
            seq,
            group_id,
            roll_kpi,
            res,
        });
    });
}

pub fn spawn_verify_pin(ctrl: &SharedController, ui: &AppWindow, pin: String) {
    let (gid, rt, client, tx) = {
        let c = ctrl.borrow();
        (
            c.pending_pin_group_id.clone(),
            c.rt.clone(),
            c.client.clone(),
            c.tx.clone(),
        )
    };
    if gid.is_empty() {
        return;
    }
    ui.set_pin_busy(true);
    ui.set_pin_error("".into());
    rt.spawn(async move {
        let res = client.verify_group_pin(&gid, &pin).await;
        let _ = tx.send(UiEvent::PinVerified {
            group_id: gid,
            ok: res.status,
            message: res.message,
        });
    });
}

pub fn spawn_admin_login(
    ctrl: &SharedController,
    ui: &AppWindow,
    email: String,
    password: String,
) {
    let (gid, rt, client, tx) = {
        let c = ctrl.borrow();
        (
            c.active_group_id.clone(),
            c.rt.clone(),
            c.client.clone(),
            c.tx.clone(),
        )
    };
    ui.set_login_busy(true);
    ui.set_login_error("".into());
    rt.spawn(async move {
        let res = client.login_admin(&email, &password, &gid).await;
        let _ = tx.send(UiEvent::AdminLoginFinished {
            group_id: gid,
            ok: res.status,
            message: res.message,
        });
    });
}

pub fn spawn_logout(ctrl: &SharedController) {
    let (rt, client, tx) = {
        let c = ctrl.borrow();
        (c.rt.clone(), c.client.clone(), c.tx.clone())
    };
    rt.spawn(async move {
        let _ = client.logout_admin().await;
        let _ = tx.send(UiEvent::LogoutFinished);
    });
}

pub fn spawn_deliver_mutation(
    ctrl: &SharedController,
    payload: serde_json::Value,
    success_title: &'static str,
    medallion_tone: i32,
    is_edit: bool,
) {
    let (gid, rt, client, tx) = {
        let mut c = ctrl.borrow_mut();
        if c.active_group_id.is_empty() {
            return;
        }
        c.save_btn.trigger(false);
        (
            c.active_group_id.clone(),
            c.rt.clone(),
            c.client.clone(),
            c.tx.clone(),
        )
    };
    rt.spawn(async move {
        let delivery = deliver_mutation(&client, &gid, payload).await;
        let _ = tx.send(UiEvent::MutationDelivered {
            group_id: gid,
            success_title,
            medallion_tone,
            is_edit,
            delivery,
        });
    });
}

pub fn handle_submit_composer(ctrl: &SharedController, ui: &AppWindow) {
    let is_bulk = ui.get_form_is_bulk();
    let is_income = ui.get_form_is_income();
    let raw_nom = ui.get_form_nominal().to_string();
    let nominal: i64 = raw_nom
        .chars()
        .filter(|c| c.is_ascii_digit())
        .collect::<String>()
        .parse()
        .unwrap_or(0);
    if nominal <= 0 {
        ui.set_form_error("Masukkan nominal lebih dari 0.".into());
        return;
    }
    let ket = ui.get_form_keterangan().to_string();
    let bulan = ui.get_form_bulan().to_string();
    let tahun = ui.get_form_tahun().to_string();
    ui.set_form_error("".into());

    if is_bulk {
        let (ids, cat_id) = {
            let c = ctrl.borrow();
            (
                c.bulk_selection.ids_sorted(),
                find_default_dues_category_id(&c.ledger.kategori),
            )
        };
        if ids.is_empty() {
            ui.set_form_error("Pilih anggota di Matriks Iuran terlebih dahulu.".into());
            return;
        }
        let list: Vec<serde_json::Value> = ids
            .into_iter()
            .map(|mid| {
                json!({
                    "tipeArus": "Masuk",
                    "idKategori": cat_id,
                    "idAnggota": mid,
                    "bulanIuran": bulan,
                    "tahunIuran": tahun,
                    "nominal": nominal,
                    "keterangan": if ket.trim().is_empty() { format!("Iuran {bulan} {tahun}") } else { ket.clone() },
                })
            })
            .collect();
        let payload = build_add_bulk_transactions(list);
        ctrl.borrow_mut().bulk_selection.clear();
        ctrl.borrow().refresh_dues_ui(ui);
        spawn_deliver_mutation(ctrl, payload, "Iuran Massal Tercatat", 0, false);
    } else {
        let cat_id = ui.get_form_selected_cat_id().to_string();
        let mem_id = ui.get_form_selected_member_id().to_string();
        let form = json!({
            "tipeArus": if is_income { "Masuk" } else { "Keluar" },
            "idKategori": cat_id,
            "idAnggota": if is_income && !mem_id.is_empty() { mem_id } else { "-".to_owned() },
            "bulanIuran": if is_income { bulan } else { "-".to_owned() },
            "tahunIuran": if is_income { tahun } else { "-".to_owned() },
            "nominal": nominal,
            "keterangan": ket,
        });
        let payload = build_add_transaction(form);
        spawn_deliver_mutation(
            ctrl,
            payload,
            if is_income {
                "Pemasukan Tercatat"
            } else {
                "Pengeluaran Tercatat"
            },
            if is_income { 0 } else { 1 },
            false,
        );
    }
}

pub fn handle_begin_edit(ctrl: &SharedController, ui: &AppWindow) {
    let maybe_trx = {
        let c = ctrl.borrow();
        c.ledger
            .transaksi
            .iter()
            .find(|t| t.id_transaksi == c.selected_trx_id)
            .cloned()
    };
    let Some(trx) = maybe_trx else {
        return;
    };
    ctrl.borrow_mut().editing_trx_id = trx.id_transaksi.clone();
    let is_income = trx.tipe_arus == "Masuk";
    ui.set_inspector_open(true);
    ui.set_inspector_mode("edit-trx".into());
    ui.set_form_is_bulk(false);
    ui.set_form_is_income(is_income);
    ui.set_form_nominal(trx.nominal.to_string().into());
    ui.set_form_keterangan(trx.keterangan.into());
    ui.set_form_bulan(
        if trx.bulan_iuran.is_empty() || trx.bulan_iuran == "-" {
            let (_, m) = wib_billing_period(Utc::now());
            NAMA_BULAN[m].to_owned()
        } else {
            trx.bulan_iuran
        }
        .into(),
    );
    ui.set_form_tahun(
        if trx.tahun_iuran.is_empty() || trx.tahun_iuran == "-" {
            ctrl.borrow().dues_year.to_string()
        } else {
            trx.tahun_iuran
        }
        .into(),
    );
    ui.set_form_selected_cat_id(trx.id_kategori.into());
    ui.set_form_selected_member_id(
        if trx.id_anggota == "-" {
            String::new()
        } else {
            trx.id_anggota
        }
        .into(),
    );
    ui.set_form_error("".into());
}

pub fn handle_submit_edit(ctrl: &SharedController, ui: &AppWindow) {
    let edit_id = ctrl.borrow().editing_trx_id.clone();
    if edit_id.is_empty() {
        return;
    }
    let is_income = ui.get_form_is_income();
    let nominal: i64 = ui
        .get_form_nominal()
        .to_string()
        .chars()
        .filter(|c| c.is_ascii_digit())
        .collect::<String>()
        .parse()
        .unwrap_or(0);
    if nominal <= 0 {
        ui.set_form_error("Masukkan nominal lebih dari 0.".into());
        return;
    }
    ui.set_form_error("".into());
    let mem_id = ui.get_form_selected_member_id().to_string();
    let form = json!({
        "tipeArus": if is_income { "Masuk" } else { "Keluar" },
        "idKategori": ui.get_form_selected_cat_id().to_string(),
        "idAnggota": if is_income && !mem_id.is_empty() { mem_id } else { "-".to_owned() },
        "bulanIuran": if is_income { ui.get_form_bulan().to_string() } else { "-".to_owned() },
        "tahunIuran": if is_income { ui.get_form_tahun().to_string() } else { "-".to_owned() },
        "nominal": nominal,
        "keterangan": ui.get_form_keterangan().to_string(),
    });
    let payload = build_edit_transaction(&edit_id, form);
    spawn_deliver_mutation(
        ctrl,
        payload,
        "Transaksi Diperbarui",
        if is_income { 0 } else { 1 },
        true,
    );
}

pub fn handle_request_delete(ctrl: &SharedController, ui: &AppWindow) {
    let id = {
        let mut c = ctrl.borrow_mut();
        if c.selected_trx_id.is_empty() {
            return;
        }
        let id = c.selected_trx_id.clone();
        c.pending_delete_trx_id = id.clone();
        c.pending_confirm = PendingConfirm::DeleteTransaction(id.clone());
        id
    };
    ui.set_confirm_title("Hapus Transaksi".into());
    ui.set_confirm_message(
        format!("Transaksi {id} akan dihapus secara permanen dari buku kas.").into(),
    );
    ui.set_confirm_label("Hapus".into());
    ui.set_confirm_open(true);
}

pub fn handle_confirm_accepted(ctrl: &SharedController, ui: &AppWindow) {
    ui.set_confirm_open(false);
    let action = {
        let mut c = ctrl.borrow_mut();
        c.pending_delete_trx_id.clear();
        std::mem::replace(&mut c.pending_confirm, PendingConfirm::None)
    };
    match action {
        PendingConfirm::None => {}
        PendingConfirm::DeleteTransaction(del_id) => {
            if !del_id.is_empty() {
                let payload = build_delete_transaction(&del_id);
                spawn_deliver_mutation(ctrl, payload, "Data Dihapus", 2, false);
            }
        }
        PendingConfirm::DeleteMember { id } => {
            let payload = build_delete_member_dual_id(&id);
            spawn_deliver_mutation(ctrl, payload, "Anggota Dihapus", 2, false);
        }
        PendingConfirm::DeleteCategory { id } => {
            let payload = build_delete_category_dual_id(&id);
            spawn_deliver_mutation(ctrl, payload, "Kategori Dihapus", 2, false);
        }
        PendingConfirm::DeleteGroup { id, name: _ } => {
            spawn_group_admin_remove(ctrl, id);
        }
        PendingConfirm::RevokeSuperAdmin { email } => {
            spawn_remove_super_admin(ctrl, email);
        }
        PendingConfirm::RestoreSnapshotStep1(snap) => {
            if snap.missing_group_metadata || snap.is_cross_group {
                let reason = if snap.is_cross_group {
                    format!(
                        "Snapshot ini berasal dari grup \"{}\" sedangkan grup aktif adalah \"{}\".",
                        snap.source_group_id,
                        ctrl.borrow().active_group_id
                    )
                } else {
                    "Snapshot ini tidak memiliki metadata ID grup sumber.".to_owned()
                };
                ctrl.borrow_mut().pending_confirm = PendingConfirm::RestoreSnapshotStep2(snap);
                ui.set_confirm_title("Konfirmasi Kedua (Lintas Grup)".into());
                ui.set_confirm_message(
                    format!(
                        "{reason} Lanjutkan menimpa seluruh data grup aktif? Tindakan ini tidak dapat dibatalkan."
                    )
                    .into(),
                );
                ui.set_confirm_label("Ya, Timpa Sekarang".into());
                ui.set_confirm_open(true);
            } else {
                spawn_restore_snapshot(ctrl, ui, snap, false);
            }
        }
        PendingConfirm::RestoreSnapshotStep2(snap) => {
            spawn_restore_snapshot(ctrl, ui, snap, true);
        }
    }
}

pub fn spawn_upload_attachment(ctrl: &SharedController, ui: &AppWindow) {
    let (gid, trx_id, rt, client, tx) = {
        let c = ctrl.borrow();
        (
            c.active_group_id.clone(),
            c.selected_trx_id.clone(),
            c.rt.clone(),
            c.client.clone(),
            c.tx.clone(),
        )
    };
    if gid.is_empty() || trx_id.is_empty() {
        return;
    }
    let picked = match pick_attachment_file() {
        Ok(Some(f)) => f,
        Ok(None) => return,
        Err(e) => {
            ctrl.borrow_mut()
                .push_toast(ui, 3, "Gagal memilih berkas", &e, "");
            return;
        }
    };
    rt.spawn(async move {
        let (name, mime, bytes) = picked;
        let res = upload_attachment(&client, &gid, &trx_id, &name, &mime, &bytes).await;
        let _ = tx.send(UiEvent::AttachmentUploaded { group_id: gid, res });
    });
}

pub fn spawn_download_attachment(ctrl: &SharedController) {
    let (gid, trx_id, rt, client, tx) = {
        let c = ctrl.borrow();
        (
            c.active_group_id.clone(),
            c.selected_trx_id.clone(),
            c.rt.clone(),
            c.client.clone(),
            c.tx.clone(),
        )
    };
    if gid.is_empty() || trx_id.is_empty() {
        return;
    }
    rt.spawn(async move {
        let res = download_attachment(&client, &gid, &trx_id).await;
        let _ = tx.send(UiEvent::AttachmentDownloaded { res });
    });
}

pub fn spawn_delete_attachment(ctrl: &SharedController) {
    let (gid, trx_id, rt, client, tx) = {
        let c = ctrl.borrow();
        (
            c.active_group_id.clone(),
            c.selected_trx_id.clone(),
            c.rt.clone(),
            c.client.clone(),
            c.tx.clone(),
        )
    };
    if gid.is_empty() || trx_id.is_empty() {
        return;
    }
    rt.spawn(async move {
        let res = delete_attachment(&client, &gid, &trx_id).await;
        let _ = tx.send(UiEvent::AttachmentDeleted { group_id: gid, res });
    });
}

pub fn spawn_heartbeat(ctrl: &SharedController, ui: &AppWindow) {
    let (gid, since, rt, client, tx) = {
        let c = ctrl.borrow();
        (
            c.active_group_id.clone(),
            c.last_read_marker.clone(),
            c.rt.clone(),
            c.client.clone(),
            c.tx.clone(),
        )
    };
    if gid.is_empty() || ui.get_pin_open() {
        return;
    }
    rt.spawn(async move {
        let check = client.check_group_update(&gid, &since).await;
        if check.has_update {
            let _ = tx.send(UiEvent::HeartbeatUpdate { group_id: gid });
        }
    });
}

pub fn handle_export_history_csv(ctrl: &SharedController, ui: &AppWindow) {
    let (csv, group_name) = {
        let c = ctrl.borrow();
        (
            export_history_csv(&c.ledger, &c.filtered_trx),
            c.active_group_name.clone(),
        )
    };
    let name = format!(
        "Riwayat_{}_{}.csv",
        sanitize_file_tag(&group_name),
        Utc::now().format("%Y%m%d")
    );
    match save_text_dialog(&name, "CSV", "csv", &csv) {
        Ok(Some(path)) => ctrl.borrow_mut().push_file_toast(ui, "CSV tersimpan", path),
        Ok(None) => {}
        Err(e) => {
            ctrl.borrow_mut().push_toast(ui, 3, "Ekspor gagal", &e, "");
        }
    }
}

pub fn handle_export_report_csv(ctrl: &SharedController, ui: &AppWindow) {
    let result = {
        let c = ctrl.borrow();
        let val = ledger_to_report_value(&c.ledger);
        build_monthly_cash_report(&val, &c.report_month_key)
            .and_then(|r| r.to_csv())
            .map(|csv| (csv, c.report_month_key.clone()))
    };
    match result {
        Ok((csv, mk)) => {
            let name = format!("Laporan_Kas_{mk}.csv");
            match save_text_dialog(&name, "CSV", "csv", &csv) {
                Ok(Some(path)) => {
                    ctrl.borrow_mut()
                        .push_file_toast(ui, "Laporan CSV tersimpan", path);
                }
                Ok(None) => {}
                Err(e) => {
                    ctrl.borrow_mut().push_toast(ui, 3, "Ekspor gagal", &e, "");
                }
            }
        }
        Err(e) => {
            ctrl.borrow_mut()
                .push_toast(ui, 3, "Ekspor diblokir", &e, "");
        }
    }
}

pub fn handle_print_report_html(ctrl: &SharedController, ui: &AppWindow) {
    let result = {
        let c = ctrl.borrow();
        let val = ledger_to_report_value(&c.ledger);
        build_monthly_cash_report(&val, &c.report_month_key)
            .and_then(|r| format_monthly_report_html(&r, &c.active_group_name))
            .map(|html| (html, c.report_month_key.clone()))
    };
    match result {
        Ok((html, mk)) => match open_print_html(&html, &format!("LaporanKas_{mk}")) {
            Ok(_) => {
                ctrl.borrow_mut().push_toast(
                    ui,
                    1,
                    "Pratinjau cetak dibuka",
                    "Gunakan Ctrl+P di browser.",
                    "",
                );
            }
            Err(e) => {
                ctrl.borrow_mut().push_toast(ui, 3, "Cetak gagal", &e, "");
            }
        },
        Err(e) => {
            ctrl.borrow_mut().push_toast(ui, 3, "Cetak diblokir", &e, "");
        }
    }
}

pub fn handle_print_annual_recap(ctrl: &SharedController, ui: &AppWindow) {
    let (html, year) = {
        let c = ctrl.borrow();
        (
            format_annual_recap_html(&c.ledger, &c.active_group_name, c.dues_year, Utc::now()),
            c.dues_year,
        )
    };
    match open_print_html(&html, &format!("RekapIuran_{year}")) {
        Ok(_) => {
            ctrl.borrow_mut().push_toast(
                ui,
                1,
                "Rekap tahunan dibuka",
                "Siap dicetak dari browser.",
                "",
            );
        }
        Err(e) => {
            ctrl.borrow_mut().push_toast(ui, 3, "Cetak gagal", &e, "");
        }
    }
}

pub fn handle_copy_wa_reminder(ctrl: &SharedController, ui: &AppWindow) {
    let maybe = {
        let c = ctrl.borrow();
        build_dues_reminder_wa(&c.ledger, &c.active_group_name, Utc::now())
    };
    let Some(text) = maybe else {
        ctrl.borrow_mut()
            .push_toast(ui, 1, "Semua lunas", "Tidak ada anggota yang menunggak.", "");
        return;
    };
    match copy_to_clipboard(&text) {
        Ok(()) => {
            let mut c = ctrl.borrow_mut();
            c.copy_ms = 1400.0;
            c.push_toast(ui, 1, "Pengingat disalin", "Siap ditempel ke WhatsApp.", "");
        }
        Err(e) => {
            ctrl.borrow_mut()
                .push_toast(ui, 3, "Gagal menyalin", &e, "");
        }
    }
}

pub fn handle_copy_receipt(ctrl: &SharedController, ui: &AppWindow) {
    let maybe = {
        let c = ctrl.borrow();
        c.ledger
            .transaksi
            .iter()
            .find(|t| t.id_transaksi == c.selected_trx_id)
            .map(|t| format_receipt_text(&c.ledger, &c.active_group_name, t))
    };
    if let Some(text) = maybe {
        match copy_to_clipboard(&text) {
            Ok(()) => {
                ctrl.borrow_mut()
                    .push_toast(ui, 1, "Struk disalin", "Bukti teks siap ditempel.", "");
            }
            Err(e) => {
                ctrl.borrow_mut()
                    .push_toast(ui, 3, "Gagal menyalin", &e, "");
            }
        }
    }
}

pub fn handle_print_receipt(ctrl: &SharedController, ui: &AppWindow) {
    let maybe = {
        let c = ctrl.borrow();
        c.ledger
            .transaksi
            .iter()
            .find(|t| t.id_transaksi == c.selected_trx_id)
            .map(|t| {
                (
                    format_receipt_html(&c.ledger, &c.active_group_name, t),
                    t.id_transaksi.clone(),
                )
            })
    };
    if let Some((html, id)) = maybe {
        match open_print_html(&html, &format!("Struk_{id}")) {
            Ok(_) => {
                ctrl.borrow_mut()
                    .push_toast(ui, 1, "Struk dibuka", "Siap dicetak dari browser.", "");
            }
            Err(e) => {
                ctrl.borrow_mut().push_toast(ui, 3, "Cetak gagal", &e, "");
            }
        }
    }
}

pub fn handle_copy_member_wa(ctrl: &SharedController, ui: &AppWindow) {
    let wa = ui.get_mem_wa().to_string();
    if wa.trim().is_empty() {
        ctrl.borrow_mut()
            .push_toast(ui, 0, "Tidak ada nomor", "Nomor WhatsApp belum tercatat.", "");
        return;
    }
    match copy_to_clipboard(&wa) {
        Ok(()) => {
            ctrl.borrow_mut()
                .push_toast(ui, 1, "Nomor WA disalin", &wa, "");
        }
        Err(e) => {
            ctrl.borrow_mut()
                .push_toast(ui, 3, "Gagal menyalin", &e, "");
        }
    }
}

pub fn handle_copy_self_pay(ctrl: &SharedController, ui: &AppWindow) {
    let maybe = {
        let c = ctrl.borrow();
        let months: Vec<usize> = (0..12).collect();
        build_self_pay_draft(
            &c.ledger,
            &c.active_group_name,
            &c.selected_member_id,
            c.dues_year,
            &months,
            Utc::now(),
        )
    };
    let Some((_, text, _wa_url)) = maybe else {
        ctrl.borrow_mut().push_toast(
            ui,
            0,
            "Tidak ada tunggakan",
            "Anggota ini sudah lunas di tahun ini.",
            "",
        );
        return;
    };
    match copy_to_clipboard(&text) {
        Ok(()) => {
            ctrl.borrow_mut().push_toast(
                ui,
                1,
                "Draf transfer disalin",
                "Siap dikirim lewat WhatsApp.",
                "",
            );
        }
        Err(e) => {
            ctrl.borrow_mut()
                .push_toast(ui, 3, "Gagal menyalin", &e, "");
        }
    }
}

pub fn handle_reveal_toast_path(ctrl: &SharedController, ui: &AppWindow, toast_id: i32) {
    let (path_opt, allowlist) = {
        let mut c = ctrl.borrow_mut();
        c.toasts.dismiss(toast_id);
        sync_toasts_to_ui(ui, &c.toasts);
        (c.toast_paths.remove(&toast_id), c.reveal_allowlist.clone())
    };
    if let Some(path) = path_opt {
        if let Err(e) = reveal_in_explorer(&path, &allowlist) {
            ctrl.borrow_mut()
                .push_toast(ui, 3, "Gagal membuka folder", &e, "");
        }
    }
}

pub fn handle_open_update_url(ctrl: &SharedController, ui: &AppWindow) {
    let (url_opt, origin) = {
        let c = ctrl.borrow();
        (c.update_release_url.clone(), c.client.public_origin())
    };
    if let Some(url) = url_opt {
        if let Err(e) = open_external_safe(&url, &origin) {
            ctrl.borrow_mut()
                .push_toast(ui, 3, "Gagal membuka tautan", &e, "");
        }
    }
}

pub fn handle_palette_select(ctrl: &SharedController, ui: &AppWindow, id: &str) {
    ui.set_palette_open(false);
    if let Some(idx_str) = id.strip_prefix("nav:") {
        if let Ok(idx) = idx_str.parse::<i32>() {
            ui.set_active_nav(idx);
            ctrl.borrow_mut().kasi.wake();
        }
    } else if let Some(gid) = id.strip_prefix("group:") {
        request_switch_group(ctrl, ui, gid, false);
    } else if let Some(mid) = id.strip_prefix("member:") {
        ui.set_inspector_open(true);
        ui.set_inspector_mode("member".into());
        ctrl.borrow_mut().populate_member_inspector(ui, mid);
    } else if let Some(tid) = id.strip_prefix("trx:") {
        ui.set_active_nav(1);
        ui.set_inspector_open(true);
        ui.set_inspector_mode("receipt".into());
        ctrl.borrow_mut().populate_receipt_inspector(ui, tid);
    } else if id == "action:refresh" {
        let gid = ctrl.borrow().active_group_id.clone();
        if !gid.is_empty() {
            spawn_fetch_group_data(ctrl, ui, gid, false);
        }
    } else if id == "action:privacy" {
        let mut c = ctrl.borrow_mut();
        c.prefs.privacy_mode = !c.prefs.privacy_mode;
        c.save_prefs();
        c.apply_privacy_to_ui(ui);
        c.refresh_palette_ui(ui);
    } else if id == "action:dark" {
        let mut c = ctrl.borrow_mut();
        let next_dark = !c.effective_dark_mode();
        c.prefs.theme_mode = if next_dark { 1 } else { 0 };
        c.apply_theme_to_ui(ui);
        c.save_prefs();
    } else if id == "action:login" {
        ui.set_login_error("".into());
        ui.set_login_open(true);
    } else if id == "action:new-trx" {
        open_composer_for_single(ctrl, ui, true, "", None, None);
    }
}

pub fn handle_dues_cell_clicked(
    ctrl: &SharedController,
    ui: &AppWindow,
    member_id: &str,
    month_idx: i32,
    year: i32,
    _status_code: i32,
) {
    let is_admin = ctrl.borrow().is_effective_admin();
    let m_idx = month_idx.clamp(0, 11) as usize;
    if is_admin {
        // Look up existing matching transaction if paid; otherwise open composer pre-filled.
        let existing_id = {
            let c = ctrl.borrow();
            let bulan = NAMA_BULAN[m_idx];
            let yr = year.to_string();
            c.ledger
                .transaksi
                .iter()
                .find(|t| {
                    t.tipe_arus == "Masuk"
                        && t.id_anggota == member_id
                        && t.bulan_iuran == bulan
                        && t.tahun_iuran == yr
                })
                .map(|t| t.id_transaksi.clone())
        };
        if let Some(tid) = existing_id {
            ui.set_inspector_open(true);
            ui.set_inspector_mode("receipt".into());
            ctrl.borrow_mut().populate_receipt_inspector(ui, &tid);
        } else {
            open_composer_for_single(ctrl, ui, true, member_id, Some(m_idx), Some(year));
        }
    } else {
        ui.set_inspector_open(true);
        ui.set_inspector_mode("member".into());
        ctrl.borrow_mut().populate_member_inspector(ui, member_id);
    }
}

pub fn open_composer_for_single(
    ctrl: &SharedController,
    ui: &AppWindow,
    is_income: bool,
    member_id: &str,
    month_idx: Option<usize>,
    year: Option<i32>,
) {
    let (cat_id, bulan, tahun, ket) = {
        let c = ctrl.borrow();
        let cat_id = if is_income {
            find_default_dues_category_id(&c.ledger.kategori)
        } else {
            c.ledger
                .kategori
                .iter()
                .find(|k| k.tipe == "Keluar")
                .map(|k| k.id_kategori.clone())
                .unwrap_or_default()
        };
        let (_, cur_m) = wib_billing_period(Utc::now());
        let m_idx = month_idx.unwrap_or(cur_m).min(11);
        let y = year.unwrap_or(c.dues_year);
        let bulan = NAMA_BULAN[m_idx].to_owned();
        let ket = if is_income && !member_id.is_empty() {
            format!("Iuran {bulan} {y}")
        } else {
            String::new()
        };
        (cat_id, bulan, y.to_string(), ket)
    };
    ui.set_inspector_open(true);
    ui.set_inspector_mode("composer".into());
    ui.set_form_is_bulk(false);
    ui.set_form_is_income(is_income);
    ui.set_form_nominal(DEFAULT_MONTHLY_FEE.to_string().into());
    ui.set_form_keterangan(ket.into());
    ui.set_form_bulan(bulan.into());
    ui.set_form_tahun(tahun.into());
    ui.set_form_selected_cat_id(cat_id.into());
    ui.set_form_selected_member_id(member_id.into());
    ui.set_form_error("".into());
}

pub fn open_composer_for_bulk(ctrl: &SharedController, ui: &AppWindow) {
    let (count, cat_id, bulan, tahun) = {
        let c = ctrl.borrow();
        let (_, cur_m) = wib_billing_period(Utc::now());
        (
            c.bulk_selection.len(),
            find_default_dues_category_id(&c.ledger.kategori),
            NAMA_BULAN[cur_m.min(11)].to_owned(),
            c.dues_year.to_string(),
        )
    };
    if count == 0 {
        ctrl.borrow_mut().push_toast(
            ui,
            0,
            "Belum ada pilihan",
            "Centang anggota di Matriks Iuran terlebih dahulu.",
            "",
        );
        return;
    }
    ui.set_inspector_open(true);
    ui.set_inspector_mode("composer".into());
    ui.set_form_is_bulk(true);
    ui.set_form_is_income(true);
    ui.set_form_nominal(DEFAULT_MONTHLY_FEE.to_string().into());
    ui.set_form_keterangan(format!("Iuran {bulan} {tahun}").into());
    ui.set_form_bulan(bulan.into());
    ui.set_form_tahun(tahun.into());
    ui.set_form_selected_cat_id(cat_id.into());
    ui.set_form_selected_member_id("".into());
    ui.set_form_error("".into());
}

pub fn step_dues_year(ctrl: &SharedController, ui: &AppWindow, delta: i32) {
    let mut c = ctrl.borrow_mut();
    c.dues_year = (c.dues_year + delta).clamp(2020, 2100);
    c.refresh_dues_ui(ui);
}

pub fn step_stats_year(ctrl: &SharedController, ui: &AppWindow, delta: i32) {
    let mut c = ctrl.borrow_mut();
    c.stats_year = (c.stats_year + delta).clamp(2020, 2100);
    c.refresh_stats_ui(ui);
}

pub fn step_report_month(ctrl: &SharedController, ui: &AppWindow, delta: i32) {
    let mut c = ctrl.borrow_mut();
    c.report_month_key = step_month_key(&c.report_month_key, delta);
    c.refresh_cash_report_ui(ui);
}

fn sanitize_file_tag(s: &str) -> String {
    let out: String = s
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(32)
        .collect();
    if out.is_empty() {
        "Finkas".to_owned()
    } else {
        out
    }
}

fn format_skipped_month_label(code: &str) -> String {
    let parts: Vec<&str> = code.split('-').collect();
    if parts.len() == 2 {
        if let (Ok(m), Ok(y)) = (parts[0].parse::<usize>(), parts[1].parse::<i32>()) {
            if (1..=12).contains(&m) {
                return format!("{} {y}", NAMA_BULAN[m - 1]);
            }
        }
    }
    code.to_owned()
}

// ── Phase 3B: Master Data Handlers ───────────────────────────────────────────

pub fn handle_master_add_member(
    ctrl: &SharedController,
    ui: &AppWindow,
    nama: &str,
    no_wa: &str,
) {
    let name = nama.trim();
    if name.is_empty() {
        ctrl.borrow_mut()
            .push_toast(ui, 2, "Nama wajib diisi", "Masukkan nama anggota baru.", "");
        return;
    }
    let payload = build_add_member(name, no_wa);
    ui.set_master_new_member_name("".into());
    ui.set_master_new_member_wa("".into());
    spawn_deliver_mutation(ctrl, payload, "Anggota Ditambahkan", 0, false);
}

pub fn handle_master_toggle_member_status(
    ctrl: &SharedController,
    id: &str,
    current_status: &str,
) {
    let next_status = if current_status.eq_ignore_ascii_case("Aktif") {
        "Nonaktif"
    } else {
        "Aktif"
    };
    let payload = build_update_member_status(id, next_status, None, None);
    spawn_deliver_mutation(ctrl, payload, "Status Anggota Diperbarui", 0, false);
}

pub fn handle_master_save_member_edit(
    ctrl: &SharedController,
    ui: &AppWindow,
    id: &str,
    nama: &str,
    no_wa: &str,
) {
    let name = nama.trim();
    if name.is_empty() {
        ctrl.borrow_mut()
            .push_toast(ui, 2, "Nama kosong", "Nama anggota tidak boleh kosong.", "");
        return;
    }
    let current_status = ctrl
        .borrow()
        .ledger
        .anggota
        .iter()
        .find(|a| a.id_anggota == id)
        .map(|a| a.status_aktif.clone())
        .unwrap_or_else(|| "Aktif".to_owned());
    let payload = build_update_member_status(id, &current_status, Some(name), Some(no_wa.trim()));
    spawn_deliver_mutation(ctrl, payload, "Anggota Diperbarui", 0, false);
}

pub fn handle_master_open_member_wa(ctrl: &SharedController, ui: &AppWindow, raw_wa: &str) {
    let Some(url) = build_wa_chat_url(raw_wa) else {
        ctrl.borrow_mut().push_toast(
            ui,
            2,
            "Nomor WA tidak valid",
            "Pastikan nomor WhatsApp berisi minimal 8 digit angka.",
            "",
        );
        return;
    };
    let origin = ctrl.borrow().client.public_origin();
    if let Err(e) = open_external_safe(&url, &origin) {
        ctrl.borrow_mut()
            .push_toast(ui, 3, "Gagal membuka WhatsApp", &e, "");
    }
}

pub fn handle_master_request_delete_member(
    ctrl: &SharedController,
    ui: &AppWindow,
    id: &str,
    nama: &str,
) {
    ctrl.borrow_mut().pending_confirm = PendingConfirm::DeleteMember { id: id.to_owned() };
    ui.set_confirm_title("Hapus Anggota".into());
    ui.set_confirm_message(
        format!("Anggota \"{nama}\" ({id}) akan dihapus dari master data grup.").into(),
    );
    ui.set_confirm_label("Hapus".into());
    ui.set_confirm_open(true);
}

pub fn handle_master_add_category(
    ctrl: &SharedController,
    ui: &AppWindow,
    nama: &str,
    is_income: bool,
) {
    let name = nama.trim();
    if name.is_empty() {
        ctrl.borrow_mut()
            .push_toast(ui, 2, "Nama kategori kosong", "Masukkan nama kategori.", "");
        return;
    }
    let tipe = if is_income { "Masuk" } else { "Keluar" };
    let payload = build_add_category(name, tipe);
    ui.set_master_new_cat_name("".into());
    spawn_deliver_mutation(ctrl, payload, "Kategori Ditambahkan", 0, false);
}

pub fn handle_master_request_delete_category(
    ctrl: &SharedController,
    ui: &AppWindow,
    id: &str,
    nama: &str,
) {
    ctrl.borrow_mut().pending_confirm = PendingConfirm::DeleteCategory { id: id.to_owned() };
    ui.set_confirm_title("Hapus Kategori".into());
    ui.set_confirm_message(
        format!("Kategori \"{nama}\" ({id}) akan dihapus dari daftar kategori grup.").into(),
    );
    ui.set_confirm_label("Hapus".into());
    ui.set_confirm_open(true);
}

pub fn handle_master_save_kas_start(ctrl: &SharedController, ui: &AppWindow, raw: &str) {
    let trimmed = raw.trim();
    let value = if trimmed.is_empty() {
        String::new()
    } else {
        match normalize_month_mm_yyyy(trimmed) {
            Ok(m) => m,
            Err(e) => {
                ctrl.borrow_mut()
                    .push_toast(ui, 2, "Format bulan salah", &e, "");
                return;
            }
        }
    };
    let payload = build_set_kas_start(&value);
    spawn_deliver_mutation(ctrl, payload, "Mulai Kas Disimpan", 0, false);
}

pub fn handle_master_add_skipped_month(ctrl: &SharedController, ui: &AppWindow, raw: &str) {
    let normalized = match normalize_month_mm_yyyy(raw) {
        Ok(m) => m,
        Err(e) => {
            ctrl.borrow_mut()
                .push_toast(ui, 2, "Format bulan salah", &e, "");
            return;
        }
    };
    let payload = build_add_skipped_month(&normalized);
    ui.set_master_skipped_input("".into());
    spawn_deliver_mutation(ctrl, payload, "Bulan Libur Ditambahkan", 0, false);
}

pub fn handle_master_remove_skipped_month(ctrl: &SharedController, code: &str) {
    let payload = build_remove_skipped_month(code);
    spawn_deliver_mutation(ctrl, payload, "Bulan Libur Dihapus", 2, false);
}

pub fn handle_master_save_payment_account(
    ctrl: &SharedController,
    ui: &AppWindow,
    bank: &str,
    number: &str,
    holder: &str,
    whatsapp: &str,
) {
    let normalized = normalize_payment_account(&PaymentAccount {
        bank: bank.to_owned(),
        number: number.to_owned(),
        holder: holder.to_owned(),
        whatsapp: whatsapp.to_owned(),
    });
    match build_set_payment_account(&normalized) {
        Ok(payload) => {
            spawn_deliver_mutation(ctrl, payload, "Rekening Disimpan", 0, false);
        }
        Err(e) => {
            ctrl.borrow_mut()
                .push_toast(ui, 2, "Data rekening tidak valid", e, "");
        }
    }
}

// ── Phase 3B: Super Admin Group & Admin Management ───────────────────────────

pub fn spawn_fetch_group_admin_list(ctrl: &SharedController) {
    let (rt, client, tx) = {
        let c = ctrl.borrow();
        if !c.client.is_super_admin() {
            return;
        }
        (c.rt.clone(), c.client.clone(), c.tx.clone())
    };
    rt.spawn(async move {
        let res = client.group_admin_list().await;
        let _ = tx.send(UiEvent::GroupAdminListFetched { res });
    });
}

pub fn spawn_fetch_super_admins(ctrl: &SharedController) {
    let (rt, client, tx) = {
        let c = ctrl.borrow();
        if !c.client.is_super_admin() {
            return;
        }
        (c.rt.clone(), c.client.clone(), c.tx.clone())
    };
    rt.spawn(async move {
        let res = client.list_super_admins().await;
        let _ = tx.send(UiEvent::SuperAdminsFetched { res });
    });
}

pub fn spawn_group_admin_create(
    ctrl: &SharedController,
    ui: &AppWindow,
    nama: String,
    pin: String,
    email: String,
    password: String,
    skip_admin: bool,
) {
    if nama.trim().is_empty() {
        ctrl.borrow_mut()
            .push_toast(ui, 2, "Nama grup kosong", "Masukkan nama grup baru.", "");
        return;
    }
    let (rt, client, tx) = {
        let c = ctrl.borrow();
        (c.rt.clone(), c.client.clone(), c.tx.clone())
    };
    rt.spawn(async move {
        let res = client
            .group_admin_create(&nama, &pin, &email, &password, skip_admin)
            .await;
        let _ = tx.send(UiEvent::GroupAdminMutated {
            title: "Grup Dibuat",
            deleted_group_id: None,
            res,
        });
    });
}

pub fn spawn_group_admin_rename(
    ctrl: &SharedController,
    ui: &AppWindow,
    group_id: String,
    nama: String,
) {
    if nama.trim().is_empty() {
        ctrl.borrow_mut()
            .push_toast(ui, 2, "Nama grup kosong", "Masukkan nama baru untuk grup.", "");
        return;
    }
    let (rt, client, tx) = {
        let c = ctrl.borrow();
        (c.rt.clone(), c.client.clone(), c.tx.clone())
    };
    rt.spawn(async move {
        let res = client.group_admin_rename(&group_id, &nama).await;
        let _ = tx.send(UiEvent::GroupAdminMutated {
            title: "Nama Grup Diperbarui",
            deleted_group_id: None,
            res,
        });
    });
}

pub fn spawn_group_admin_set_pin(
    ctrl: &SharedController,
    ui: &AppWindow,
    group_id: String,
    pin: String,
) {
    if pin.trim().len() < 4 {
        ctrl.borrow_mut()
            .push_toast(ui, 2, "PIN terlalu pendek", "PIN minimal 4 karakter.", "");
        return;
    }
    let (rt, client, tx) = {
        let c = ctrl.borrow();
        (c.rt.clone(), c.client.clone(), c.tx.clone())
    };
    rt.spawn(async move {
        let res = client.group_admin_set_pin(&group_id, &pin).await;
        let _ = tx.send(UiEvent::GroupAdminMutated {
            title: "PIN Grup Diperbarui",
            deleted_group_id: None,
            res,
        });
    });
}

pub fn spawn_group_admin_set_credentials(
    ctrl: &SharedController,
    ui: &AppWindow,
    group_id: String,
    email: String,
    password: String,
) {
    if email.trim().is_empty() || password.is_empty() {
        ctrl.borrow_mut().push_toast(
            ui,
            2,
            "Kredensial belum lengkap",
            "Isi email dan kata sandi pengurus.",
            "",
        );
        return;
    }
    let (rt, client, tx) = {
        let c = ctrl.borrow();
        (c.rt.clone(), c.client.clone(), c.tx.clone())
    };
    rt.spawn(async move {
        let res = client
            .group_admin_set_credentials(&group_id, &email, &password)
            .await;
        let _ = tx.send(UiEvent::GroupAdminMutated {
            title: "Kredensial Grup Diperbarui",
            deleted_group_id: None,
            res,
        });
    });
}

pub fn handle_master_request_delete_group(
    ctrl: &SharedController,
    ui: &AppWindow,
    group_id: &str,
    nama: &str,
) {
    ctrl.borrow_mut().pending_confirm = PendingConfirm::DeleteGroup {
        id: group_id.to_owned(),
        name: nama.to_owned(),
    };
    ui.set_confirm_title("Hapus Grup".into());
    ui.set_confirm_message(
        format!(
            "Grup \"{nama}\" ({group_id}) dan akses pengurusnya akan dihapus. Tindakan ini permanen."
        )
        .into(),
    );
    ui.set_confirm_label("Hapus Grup".into());
    ui.set_confirm_open(true);
}

pub fn spawn_group_admin_remove(ctrl: &SharedController, group_id: String) {
    let (rt, client, tx) = {
        let c = ctrl.borrow();
        (c.rt.clone(), c.client.clone(), c.tx.clone())
    };
    rt.spawn(async move {
        let res = client.group_admin_remove(&group_id).await;
        let _ = tx.send(UiEvent::GroupAdminMutated {
            title: "Grup Dihapus",
            deleted_group_id: Some(group_id),
            res,
        });
    });
}

pub fn spawn_add_super_admin(ctrl: &SharedController, ui: &AppWindow, email: String) {
    let cleaned = email.trim().to_lowercase();
    if cleaned.is_empty() || !cleaned.contains('@') {
        ctrl.borrow_mut()
            .push_toast(ui, 2, "Email tidak valid", "Masukkan email Google yang valid.", "");
        return;
    }
    let (rt, client, tx) = {
        let c = ctrl.borrow();
        (c.rt.clone(), c.client.clone(), c.tx.clone())
    };
    rt.spawn(async move {
        let res = client.add_super_admin(&cleaned).await;
        let _ = tx.send(UiEvent::SuperAdminMutated { res });
    });
}

pub fn handle_master_request_revoke_super_admin(
    ctrl: &SharedController,
    ui: &AppWindow,
    email: &str,
) {
    ctrl.borrow_mut().pending_confirm = PendingConfirm::RevokeSuperAdmin {
        email: email.to_owned(),
    };
    ui.set_confirm_title("Cabut Super Admin".into());
    ui.set_confirm_message(
        format!("Cabut hak akses Super Admin untuk \"{email}\"?").into(),
    );
    ui.set_confirm_label("Cabut Akses".into());
    ui.set_confirm_open(true);
}

pub fn spawn_remove_super_admin(ctrl: &SharedController, email: String) {
    let (rt, client, tx) = {
        let c = ctrl.borrow();
        (c.rt.clone(), c.client.clone(), c.tx.clone())
    };
    rt.spawn(async move {
        let res = client.remove_super_admin(&email).await;
        let _ = tx.send(UiEvent::SuperAdminMutated { res });
    });
}

// ── Phase 3B: Offline Queue Handlers ─────────────────────────────────────────

pub fn spawn_sync_queue(ctrl: &SharedController, ui: &AppWindow) {
    let (gid, is_admin, rt, client, tx) = {
        let c = ctrl.borrow();
        (
            c.active_group_id.clone(),
            c.is_effective_admin(),
            c.rt.clone(),
            c.client.clone(),
            c.tx.clone(),
        )
    };
    if gid.is_empty() {
        return;
    }
    if !is_admin {
        ctrl.borrow_mut().push_toast(
            ui,
            2,
            "Khusus pengurus",
            "Masuk sebagai pengurus untuk menyinkronkan antrean offline.",
            "",
        );
        return;
    }
    ui.set_queue_syncing(true);
    rt.spawn(async move {
        let res = sync_offline_queue(&client, &gid).await;
        let _ = tx.send(UiEvent::QueueSynced { group_id: gid, res });
    });
}

pub fn handle_queue_delete_item(ctrl: &SharedController, ui: &AppWindow, id: i32) {
    let result = {
        let c = ctrl.borrow();
        if !c.is_effective_admin() {
            return;
        }
        delete_group_queue_item(&c.client, id as i64, &c.active_group_id)
    };
    let mut c = ctrl.borrow_mut();
    match result {
        Ok(true) => {
            c.refresh_queue_ui(ui);
            c.push_toast(ui, 1, "Antrean dihapus", "Item dihapus dari antrean lokal.", "");
        }
        Ok(false) => {
            c.push_toast(
                ui,
                2,
                "Penghapusan ditolak",
                "Item bukan milik grup aktif atau sesi pengurus tidak aktif.",
                "",
            );
        }
        Err(e) => {
            c.push_toast(ui, 3, "Gagal menghapus antrean", &e, "");
        }
    }
}

// ── Phase 3B: Audit Log Handlers ─────────────────────────────────────────────

pub fn spawn_fetch_audit_log(ctrl: &SharedController, ui: &AppWindow) {
    let (gid, is_super, rt, client, tx) = {
        let c = ctrl.borrow();
        (
            c.active_group_id.clone(),
            c.client.is_super_admin(),
            c.rt.clone(),
            c.client.clone(),
            c.tx.clone(),
        )
    };
    if gid.is_empty() || !is_super {
        return;
    }
    ui.set_audit_loading(true);
    rt.spawn(async move {
        let res = client.fetch_audit_log(&gid).await;
        let _ = tx.send(UiEvent::AuditLogFetched { group_id: gid, res });
    });
}

// ── Phase 3B: Settings, Auto-Backup, Snapshot & Update Handlers ──────────────

pub fn handle_pick_backup_folder(ctrl: &SharedController, ui: &AppWindow) {
    match pick_backup_folder() {
        Ok(Some(path)) => {
            let mut c = ctrl.borrow_mut();
            match c.picked_folders.record(&path) {
                Ok(canon) => {
                    let s = canon.to_string_lossy().into_owned();
                    c.pending_backup_folder = Some(s.clone());
                    ui.set_backup_folder(s.into());
                    c.push_toast(ui, 1, "Folder dipilih", "Klik Simpan Pengaturan untuk mengaktifkan.", "");
                }
                Err(e) => {
                    c.push_toast(ui, 2, "Folder ditolak", &e, "");
                }
            }
        }
        Ok(None) => {}
        Err(e) => {
            ctrl.borrow_mut()
                .push_toast(ui, 3, "Gagal memilih folder", &e, "");
        }
    }
}

pub fn handle_save_backup_config(
    ctrl: &SharedController,
    ui: &AppWindow,
    enabled: bool,
    interval_raw: &str,
    max_files_raw: &str,
) {
    let interval_hours: u32 = interval_raw
        .trim()
        .parse::<u32>()
        .unwrap_or(24)
        .clamp(1, 720);
    let max_files: usize = max_files_raw
        .trim()
        .parse::<usize>()
        .unwrap_or(10)
        .clamp(1, 100);

    let mut c = ctrl.borrow_mut();
    let existing_cfg = c.backup_store.load().unwrap_or_default();
    let candidate = c
        .pending_backup_folder
        .clone()
        .or_else(|| existing_cfg.folder.clone());
    match c.picked_folders.validate_backup_save(
        enabled,
        candidate.as_deref(),
        existing_cfg.folder.as_deref(),
    ) {
        Ok(validated_folder) => {
            let mut next_cfg = existing_cfg;
            next_cfg.enabled = enabled;
            next_cfg.folder = validated_folder;
            next_cfg.interval_hours = interval_hours;
            next_cfg.max_files = max_files;
            match c.backup_store.save(next_cfg) {
                Ok(_) => {
                    c.pending_backup_folder = None;
                    c.refresh_settings_ui(ui);
                    c.push_toast(ui, 1, "Pengaturan disimpan", "Konfigurasi Auto-Backup diperbarui.", "");
                }
                Err(e) => {
                    c.push_toast(ui, 3, "Gagal menyimpan", &e.to_string(), "");
                }
            }
        }
        Err(msg) => {
            c.push_toast(ui, 2, "Konfigurasi ditolak", &msg, "");
        }
    }
}

pub fn handle_run_backup_now(ctrl: &SharedController, ui: &AppWindow) {
    ui.set_backup_busy(true);
    let outcome = {
        let c = ctrl.borrow();
        if !c.is_effective_admin() {
            Err("Masuk sebagai pengurus untuk menjalankan backup.".to_owned())
        } else if c.active_group_id.is_empty() {
            Err("Belum ada grup aktif.".to_owned())
        } else {
            let mut cfg = c.backup_store.load().unwrap_or_default();
            let candidate = c
                .pending_backup_folder
                .clone()
                .or_else(|| cfg.folder.clone());
            match c.picked_folders.validate_backup_save(
                true,
                candidate.as_deref(),
                cfg.folder.as_deref(),
            ) {
                Ok(Some(folder_str)) => {
                    let folder = PathBuf::from(&folder_str);
                    let gid = c.active_group_id.clone();
                    serde_json::to_string(&c.ledger)
                        .map_err(|e| format!("Gagal menyerialisasi data: {e}"))
                        .and_then(|json_text| {
                            write_backup(&folder, &gid, &json_text, cfg.max_files)
                                .map_err(|e| format!("Gagal menulis backup: {e}"))
                        })
                        .map(|res| {
                            cfg.last_backup_at_by_group.insert(gid, res.timestamp);
                            let _ = c.backup_store.save(cfg);
                            res.saved_path
                        })
                }
                Ok(None) => Err("Pilih folder backup terlebih dahulu.".to_owned()),
                Err(e) => Err(e),
            }
        }
    };
    ui.set_backup_busy(false);
    let mut c = ctrl.borrow_mut();
    c.refresh_settings_ui(ui);
    match outcome {
        Ok(path) => {
            c.push_file_toast(ui, "Backup lokal tersimpan", path.clone());
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("backup.json");
            send_os_notification("Backup Lokal Finkas", &format!("Tersimpan: {name}"));
        }
        Err(e) => {
            c.push_toast(ui, 2, "Backup belum dijalankan", &e, "");
        }
    }
}

pub fn spawn_export_snapshot(ctrl: &SharedController, ui: &AppWindow) {
    let (gid, is_admin, pending_count, rt, client, tx) = {
        let c = ctrl.borrow();
        let count = if c.active_group_id.is_empty() {
            0
        } else {
            list_group_queue(&c.client, &c.active_group_id)
                .map(|s| s.items.len())
                .unwrap_or(0)
        };
        (
            c.active_group_id.clone(),
            c.is_effective_admin(),
            count,
            c.rt.clone(),
            c.client.clone(),
            c.tx.clone(),
        )
    };
    if gid.is_empty() || !is_admin {
        ctrl.borrow_mut().push_toast(
            ui,
            2,
            "Khusus pengurus",
            "Masuk sebagai pengurus untuk mengekspor snapshot penuh.",
            "",
        );
        return;
    }
    if pending_count > 0 {
        ctrl.borrow_mut().push_toast(
            ui,
            2,
            "Ekspor diblokir",
            &format!(
                "Selesaikan {pending_count} mutasi di Antrean Offline sebelum mengekspor snapshot."
            ),
            "",
        );
        return;
    }
    ui.set_snapshot_busy(true);
    rt.spawn(async move {
        let res = client.export_snapshot(&gid).await;
        let _ = tx.send(UiEvent::SnapshotExported { group_id: gid, res });
    });
}

pub fn handle_restore_snapshot(ctrl: &SharedController, ui: &AppWindow) {
    let (gid, is_admin) = {
        let c = ctrl.borrow();
        (c.active_group_id.clone(), c.is_effective_admin())
    };
    if gid.is_empty() || !is_admin {
        ctrl.borrow_mut().push_toast(
            ui,
            2,
            "Khusus pengurus",
            "Masuk sebagai pengurus untuk memulihkan snapshot.",
            "",
        );
        return;
    }
    let picked = match pick_json_file() {
        Ok(Some(f)) => f,
        Ok(None) => return,
        Err(e) => {
            ctrl.borrow_mut()
                .push_toast(ui, 3, "Gagal membaca berkas", &e, "");
            return;
        }
    };
    let (file_name, _path, bytes) = picked;
    let validated = match validate_snapshot_restore_bytes(&bytes, &gid) {
        Ok(v) => v,
        Err(e) => {
            ctrl.borrow_mut()
                .push_toast(ui, 3, "Snapshot tidak valid", &e, "");
            return;
        }
    };
    let summary = format!(
        "Berkas \"{file_name}\" memuat {} anggota, {} kategori, {} transaksi.",
        validated.anggota_count, validated.kategori_count, validated.transaksi_count
    );
    let warn = if validated.is_cross_group {
        format!(
            " PERINGATAN: Snapshot berasal dari grup berbeda ({}).",
            validated.source_group_id
        )
    } else if validated.missing_group_metadata {
        " PERINGATAN: Metadata ID grup sumber tidak ditemukan.".to_owned()
    } else {
        String::new()
    };
    ctrl.borrow_mut().pending_confirm = PendingConfirm::RestoreSnapshotStep1(validated);
    ui.set_confirm_title("Pulihkan Snapshot JSON".into());
    ui.set_confirm_message(
        format!("{summary}{warn} Lanjutkan ke pemulihan grup aktif \"{gid}\"?").into(),
    );
    ui.set_confirm_label("Lanjutkan".into());
    ui.set_confirm_open(true);
}

pub fn spawn_restore_snapshot(
    ctrl: &SharedController,
    ui: &AppWindow,
    snap: ValidatedSnapshot,
    confirm_cross_group: bool,
) {
    let (gid, rt, client, tx) = {
        let c = ctrl.borrow();
        (
            c.active_group_id.clone(),
            c.rt.clone(),
            c.client.clone(),
            c.tx.clone(),
        )
    };
    if gid.is_empty() {
        return;
    }
    ui.set_snapshot_busy(true);
    rt.spawn(async move {
        let res = client
            .restore_snapshot(&gid, &snap.source_group_id, confirm_cross_group, snap.data)
            .await;
        let _ = tx.send(UiEvent::SnapshotRestored { group_id: gid, res });
    });
}

pub fn spawn_check_updates(ctrl: &SharedController, ui: &AppWindow) {
    let (rt, tx) = {
        let c = ctrl.borrow();
        (c.rt.clone(), c.tx.clone())
    };
    ui.set_update_checking(true);
    ui.set_update_status_text("Memeriksa rilis terbaru di GitHub...".into());
    rt.spawn(async move {
        let res = check_github_release(APP_VERSION, None).await;
        let _ = tx.send(UiEvent::UpdateChecked { res });
    });
}
