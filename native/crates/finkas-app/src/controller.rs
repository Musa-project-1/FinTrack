use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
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
    format_wib_datetime_long, is_unsynced_temp_id, normalize_payment_account,
    parse_monthly_fee_input, AuditEntry, BuktiMeta, Group, LedgerState, PaymentAccount,
    SuperAdminEntry, Transaksi, NAMA_BULAN,
};
use finkas_core::mutations::{
    build_add_bulk_transactions, build_add_category, build_add_member, build_add_skipped_month,
    build_add_transaction, build_delete_transaction, build_edit_transaction,
    build_remove_skipped_month, build_set_kas_start, build_set_monthly_fee,
    build_set_payment_account, build_update_member_status, delete_group_queue_item,
    deliver_mutation, list_group_queue, sync_offline_queue, MutationDelivery, SyncReport,
};
use finkas_core::offline_queue::OfflineQueue;
use finkas_core::session::{ApiResult, FinkasClient, GroupDataResponse};
use finkas_core::updater::{check_github_release, UpdateCheckResult};
use finkas_core::vault::platform_vault;
use serde_json::{json, Value};
use slint::{ComponentHandle, Model, ModelRc, VecModel};

use crate::models_ui::{
    build_cash_report_view, build_composer_members, build_delete_category_dual_id,
    build_delete_member_dual_id, build_dues_view, build_member_dues_cells,
    build_member_transactions, build_palette_results, build_priority_members,
    build_quickpay_months, build_stats_view, build_wa_chat_url, compute_totals,
    filter_audit_entries, filter_history, find_default_dues_category_id, format_month_key_label,
    format_queue_row, format_rp_mode, format_rp_signed, format_wib_short, ledger_to_report_value,
    member_initials, member_summary_payload, normalize_month_mm_yyyy, parse_wib_date_to_iso,
    step_month_key, validate_snapshot_restore_bytes, AutoPrivacyState, BulkSelection,
    QuickPayMonthData, ValidatedSnapshot,
};
use crate::motion_engine::{
    format_rupiah, KasiEngine, KasiPose, KpiRollState, LiquidSaveMachine, ToastQueue,
};
use crate::platform::{
    app_cache_dir, app_data_dir, copy_to_clipboard, is_unc_path, open_external_safe,
    open_print_html, pick_attachment_file, pick_backup_folder, pick_json_file, reveal_in_explorer,
    save_bytes_dialog, save_text_dialog, send_os_notification, AppPreferences, PickedFolders,
    RevealAllowlist,
};
use crate::{
    AppWindow, AuditLogItem, CashReportRowItem, ComposerMemberItem, DuesCellItem, DuesRowItem,
    GroupAdminItem, GroupItem, HistoryRowItem, KasiParticle, MasterCategoryItem, MasterMemberItem,
    MemberTrxItem, OfflineQueueItem, PaletteResultItem, PriorityMemberItem, QuickPayMonthItem,
    SimpleOption, SkippedMonthItem, StatsBarItem, StatsBreakdownItem, SuperAdminItem, Theme,
    ToastItem,
};

pub const APP_VERSION: &str = "2.1.2";
pub(crate) const MAX_BULK_TRANSACTIONS: usize = 300;

pub(crate) fn validate_bulk_transaction_count(count: usize) -> Result<(), String> {
    if count > MAX_BULK_TRANSACTIONS {
        return Err(format!(
            "Maksimal {MAX_BULK_TRANSACTIONS} transaksi per kirim massal (terpilih {count}). Bagi menjadi beberapa tahap."
        ));
    }
    Ok(())
}

pub(crate) fn is_stale_group_event(
    active_group_id: &str,
    current_epoch: u64,
    event_group_id: &str,
    event_epoch: u64,
) -> bool {
    active_group_id != event_group_id || current_epoch != event_epoch
}

pub(crate) fn allocate_quickpay_amounts(
    nominal: i64,
    selected_remaining: &[i64],
) -> Result<Vec<i64>, String> {
    if nominal <= 0 {
        return Err("Masukkan nominal pembayaran lebih dari 0.".to_owned());
    }
    if selected_remaining.is_empty() {
        return Err("Pilih minimal 1 bulan yang akan dibayar.".to_owned());
    }
    let total_remaining = selected_remaining
        .iter()
        .copied()
        .map(|r| r.max(0))
        .fold(0i64, i64::saturating_add);
    if nominal > total_remaining {
        return Err(format!(
            "Nominal melebihi total tagihan bulan terpilih ({}).",
            format_rupiah(total_remaining)
        ));
    }
    let mut left = nominal;
    let mut allocations = Vec::with_capacity(selected_remaining.len());
    for &rem in selected_remaining {
        if left <= 0 {
            break;
        }
        let take = left.min(rem.max(0));
        if take > 0 {
            allocations.push(take);
            left -= take;
        }
    }
    if allocations.is_empty() {
        return Err("Nominal terlalu kecil untuk alokasi pembayaran.".to_owned());
    }
    Ok(allocations)
}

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
    GoogleLoginExchanging {
        seq: u64,
    },
    GoogleLoginFinished {
        seq: u64,
        group_id: String,
        ok: bool,
        cancelled: bool,
        email: String,
        message: String,
    },
    LogoutFinished,
    MutationDelivered {
        group_id: String,
        epoch_val: u64,
        success_title: &'static str,
        medallion_tone: i32,
        is_edit: bool,
        delivery: Result<MutationDelivery, String>,
    },
    AttachmentUploaded {
        group_id: String,
        epoch_val: u64,
        res: ApiResult<Option<BuktiMeta>>,
    },
    AttachmentDownloaded {
        res: ApiResult<DownloadedAttachment>,
    },
    AttachmentDeleted {
        group_id: String,
        epoch_val: u64,
        res: ApiResult<()>,
    },
    AttachmentPreviewReady {
        group_id: String,
        epoch_val: u64,
        req_id: u64,
        trx_id: String,
        preview: Option<(u32, u32, Vec<u8>)>,
    },
    BulkTransactionsDeleted {
        group_id: String,
        epoch_val: u64,
        deleted_ids: Vec<String>,
        offline_count: usize,
        failed_count: usize,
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

pub struct ConfirmedMutationPlan {
    pub group_id: String,
    pub epoch_val: u64,
    pub payload: Value,
    pub success_title: &'static str,
    pub medallion_tone: i32,
    pub medallion_saving_label: &'static str,
    pub medallion_amount: String,
    pub medallion_sub: String,
    pub is_edit: bool,
    pub clear_bulk_on_save: bool,
}

pub enum PendingConfirm {
    None,
    AdminLogin {
        group_id: String,
        epoch_val: u64,
        email: String,
        password: String,
    },
    Logout {
        group_id: String,
        epoch_val: u64,
    },
    SubmitMutation(ConfirmedMutationPlan),
    DeleteQueueItem {
        group_id: String,
        epoch_val: u64,
        id: i32,
    },
    DeleteAttachment {
        group_id: String,
        epoch_val: u64,
        trx_id: String,
    },
    DeleteTransaction {
        group_id: String,
        epoch_val: u64,
        id: String,
    },
    BulkDeleteTransactions {
        group_id: String,
        epoch_val: u64,
        ids: Vec<String>,
    },
    DeleteMember {
        group_id: String,
        epoch_val: u64,
        id: String,
    },
    DeleteCategory {
        group_id: String,
        epoch_val: u64,
        id: String,
    },
    DeleteGroup {
        id: String,
        name: String,
    },
    RevokeSuperAdmin {
        email: String,
    },
    RestoreSnapshotStep1 {
        group_id: String,
        epoch_val: u64,
        snap: ValidatedSnapshot,
    },
    RestoreSnapshotStep2 {
        group_id: String,
        epoch_val: u64,
        snap: ValidatedSnapshot,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConfirmAuthError {
    NotAdminSession,
    NotEffectiveAdmin,
    NotSuperAdmin,
    StaleGroup,
}

pub(crate) fn confirm_plan_is_valid(
    plan: &PendingConfirm,
    is_admin_session: bool,
    is_effective_admin: bool,
    is_super_admin: bool,
    active_group_id: &str,
    current_epoch: u64,
) -> Result<(), ConfirmAuthError> {
    match plan {
        PendingConfirm::None => Ok(()),
        PendingConfirm::AdminLogin {
            group_id,
            epoch_val,
            ..
        } => {
            if !group_id.is_empty()
                && is_stale_group_event(active_group_id, current_epoch, group_id, *epoch_val)
            {
                return Err(ConfirmAuthError::StaleGroup);
            }
            Ok(())
        }
        PendingConfirm::Logout { .. } => {
            if !is_admin_session {
                return Err(ConfirmAuthError::NotAdminSession);
            }
            Ok(())
        }
        PendingConfirm::DeleteGroup { .. } | PendingConfirm::RevokeSuperAdmin { .. } => {
            if !is_effective_admin {
                return Err(ConfirmAuthError::NotEffectiveAdmin);
            }
            if !is_super_admin {
                return Err(ConfirmAuthError::NotSuperAdmin);
            }
            Ok(())
        }
        PendingConfirm::SubmitMutation(p) => {
            if !is_effective_admin {
                return Err(ConfirmAuthError::NotEffectiveAdmin);
            }
            if is_stale_group_event(active_group_id, current_epoch, &p.group_id, p.epoch_val) {
                return Err(ConfirmAuthError::StaleGroup);
            }
            Ok(())
        }
        PendingConfirm::DeleteQueueItem {
            group_id,
            epoch_val,
            ..
        }
        | PendingConfirm::DeleteAttachment {
            group_id,
            epoch_val,
            ..
        }
        | PendingConfirm::DeleteTransaction {
            group_id,
            epoch_val,
            ..
        }
        | PendingConfirm::BulkDeleteTransactions {
            group_id,
            epoch_val,
            ..
        }
        | PendingConfirm::DeleteMember {
            group_id,
            epoch_val,
            ..
        }
        | PendingConfirm::DeleteCategory {
            group_id,
            epoch_val,
            ..
        }
        | PendingConfirm::RestoreSnapshotStep1 {
            group_id,
            epoch_val,
            ..
        }
        | PendingConfirm::RestoreSnapshotStep2 {
            group_id,
            epoch_val,
            ..
        } => {
            if !is_effective_admin {
                return Err(ConfirmAuthError::NotEffectiveAdmin);
            }
            if is_stale_group_event(active_group_id, current_epoch, group_id, *epoch_val) {
                return Err(ConfirmAuthError::StaleGroup);
            }
            Ok(())
        }
    }
}

pub fn open_confirm_dialog(
    ui: &AppWindow,
    tone: i32,
    title: &str,
    message: &str,
    detail: &str,
    confirm_label: &str,
) {
    ui.set_confirm_tone(tone.clamp(0, 2));
    ui.set_confirm_title(title.into());
    ui.set_confirm_message(message.into());
    ui.set_confirm_detail(detail.into());
    ui.set_confirm_label(confirm_label.into());
    ui.set_confirm_open(true);
}

#[derive(Debug, Default, Clone)]
pub struct KasiUiCache {
    pub initialized: bool,
    pub mood: i32,
    pub show_glasses: bool,
    pub mouth_open: bool,
    pub blinking: bool,
    pub visible: bool,
    pub halo_open: bool,
    pub speech_text: String,
    pub speech_visible: bool,
    pub affection: i32,
    pub pupil_x: f32,
    pub pupil_y: f32,
    pub body_y: f32,
    pub body_rot: f32,
    pub body_scale_x: f32,
    pub body_scale_y: f32,
    pub head_rot: f32,
    pub tail_rot: f32,
    pub ear_left_rot: f32,
    pub ear_right_rot: f32,
    pub bell_rot: f32,
    pub paw_left_y: f32,
    pub paw_right_y: f32,
    pub paw_right_rot: f32,
    pub zzz_phase: f32,
    pub roam_x: f32,
    pub treat_active: bool,
    pub treat_kind: i32,
    pub treat_progress: f32,
}

pub struct AppController {
    pub rt: Arc<tokio::runtime::Runtime>,
    pub tx: Sender<UiEvent>,
    pub client: Arc<FinkasClient>,
    pub vault_mode: String,
    pub prefs: AppPreferences,
    pub prefs_path: PathBuf,
    pub boot_low_ram: bool,
    pub auto_privacy: AutoPrivacyState,
    pub os_dark_mode: bool,
    pub backup_store: AutoBackupStore,
    pub picked_folders: PickedFolders,
    pub reveal_allowlist: RevealAllowlist,
    pub toast_paths: HashMap<i32, PathBuf>,
    pub load_seq: Arc<AtomicU64>,
    pub group_epoch: Arc<AtomicU64>,
    pub attachment_preview_req_id: u64,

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
    pub history_category_filter: String,
    pub history_month_filter: String,
    pub history_bulk_selection: BulkSelection,
    pub history_bulk_deleting: bool,
    pub bulk_selection: BulkSelection,
    pub selected_trx_id: String,
    pub selected_member_id: String,
    pub editing_trx_id: String,
    pub pending_delete_trx_id: String,
    pub pending_confirm: PendingConfirm,
    pub google_login_cancel: Option<Arc<AtomicBool>>,
    pub google_login_seq: u64,

    // Stage 2: Priorities cockpit & frosted modal state
    pub admin_priorities_seeded: bool,
    pub composer_selected_members: HashSet<String>,
    pub composer_member_search: String,
    pub pending_clear_bulk_on_save: bool,
    pub reopen_modal_on_error: u8, // 0=none, 1=composer, 2=quickpay
    pub quickpay_member_id: String,
    pub quickpay_year: i32,
    pub quickpay_months: Vec<QuickPayMonthData>,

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
    pub medallion_ready_to_settle: bool,
    pub medallion_settled_label: String,
    pub medallion_settled_sub: Option<String>,
    pub toasts: ToastQueue,
    pub toasts_model: Rc<VecModel<ToastItem>>,
    pub kasi: KasiEngine,
    pub kasi_particles_model: Rc<VecModel<KasiParticle>>,
    pub kasi_particles_had_active: bool,
    pub kasi_ui_cache: KasiUiCache,
    pub kasi_accum_ms: f32,
    pub last_pointer_instant: Option<Instant>,
    pub last_pointer_x: f32,
    pub last_pointer_y: f32,
}

pub const MEDALLION_MIN_ORBIT_MS: f32 = 320.0;
pub const MEDALLION_HALO_MS: f32 = 540.0;
pub const MEDALLION_SETTLED_HOLD_MS: f32 = 980.0;
pub const MEDALLION_MAX_SAVING_MS: f32 = 30_000.0;

#[derive(Debug, Clone, PartialEq)]
pub struct MedallionTickResult {
    pub stage_changed: bool,
    pub entered_settled: bool,
    pub cleared_by_timeout: bool,
    pub halo_progress: f32,
}

pub fn reset_medallion_state(
    stage: &mut i32,
    elapsed_ms: &mut f32,
    ready_to_settle: &mut bool,
    settled_label: &mut String,
    settled_sub: &mut Option<String>,
) {
    *stage = 0;
    *elapsed_ms = 0.0;
    *ready_to_settle = false;
    settled_label.clear();
    *settled_sub = None;
}

pub fn tick_medallion_state(
    stage: &mut i32,
    elapsed_ms: &mut f32,
    ready_to_settle: &mut bool,
    dt_ms: f32,
) -> MedallionTickResult {
    let mut res = MedallionTickResult {
        stage_changed: false,
        entered_settled: false,
        cleared_by_timeout: false,
        halo_progress: 0.0,
    };
    if *stage == 1 {
        *elapsed_ms += dt_ms;
        if *ready_to_settle && *elapsed_ms >= MEDALLION_MIN_ORBIT_MS {
            *stage = 2;
            *elapsed_ms = 0.0;
            res.stage_changed = true;
            res.entered_settled = true;
        } else if *elapsed_ms >= MEDALLION_MAX_SAVING_MS {
            *stage = 0;
            *elapsed_ms = 0.0;
            *ready_to_settle = false;
            res.stage_changed = true;
            res.cleared_by_timeout = true;
        }
    } else if *stage == 2 {
        *elapsed_ms += dt_ms;
        res.halo_progress = (*elapsed_ms / MEDALLION_HALO_MS).clamp(0.0, 1.0);
        if *elapsed_ms >= MEDALLION_SETTLED_HOLD_MS {
            *stage = 0;
            *elapsed_ms = 0.0;
            *ready_to_settle = false;
            res.stage_changed = true;
            res.halo_progress = 0.0;
        }
    }
    res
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
                .worker_threads(1)
                .max_blocking_threads(2)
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
            boot_low_ram: false,
            auto_privacy: AutoPrivacyState::default(),
            os_dark_mode: false,
            backup_store,
            picked_folders: PickedFolders::default(),
            reveal_allowlist: RevealAllowlist::default(),
            toast_paths: HashMap::new(),
            load_seq: Arc::new(AtomicU64::new(0)),
            group_epoch: Arc::new(AtomicU64::new(0)),
            attachment_preview_req_id: 0,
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
            history_category_filter: String::new(),
            history_month_filter: String::new(),
            history_bulk_selection: BulkSelection::default(),
            history_bulk_deleting: false,
            bulk_selection: BulkSelection::default(),
            selected_trx_id: String::new(),
            selected_member_id: String::new(),
            editing_trx_id: String::new(),
            pending_delete_trx_id: String::new(),
            pending_confirm: PendingConfirm::None,
            google_login_cancel: None,
            google_login_seq: 0,
            admin_priorities_seeded: false,
            composer_selected_members: HashSet::new(),
            composer_member_search: String::new(),
            pending_clear_bulk_on_save: false,
            reopen_modal_on_error: 0,
            quickpay_member_id: String::new(),
            quickpay_year: year,
            quickpay_months: Vec::new(),
            start_instant: t_now,
            last_frame: t_now,
            saldo_roll: KpiRollState::new(0),
            masuk_roll: KpiRollState::new(0),
            keluar_roll: KpiRollState::new(0),
            save_btn: LiquidSaveMachine::default(),
            copy_ms: 0.0,
            medallion_ms: 0.0,
            medallion_stage: 0,
            medallion_ready_to_settle: false,
            medallion_settled_label: String::new(),
            medallion_settled_sub: None,
            toasts: ToastQueue::default(),
            toasts_model: Rc::new(VecModel::default()),
            kasi: KasiEngine::default(),
            kasi_particles_model: Rc::new(VecModel::from(vec![KasiParticle::default(); 6])),
            kasi_particles_had_active: false,
            kasi_ui_cache: KasiUiCache::default(),
            kasi_accum_ms: 0.0,
            last_pointer_instant: None,
            last_pointer_x: 0.0,
            last_pointer_y: 0.0,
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
        _ui: &AppWindow,
        kind: i32,
        title: &str,
        message: &str,
        action: &str,
    ) -> i32 {
        let id = self.toasts.push(kind, title, message, action);
        sync_toasts_to_ui(&self.toasts_model, &self.toasts);
        id
    }

    pub fn sync_toasts(&self) {
        sync_toasts_to_ui(&self.toasts_model, &self.toasts);
    }

    pub fn sync_kasi_pupils_to_ui(&mut self, ui: &AppWindow) {
        if !self.kasi_ui_cache.initialized
            || (self.kasi_ui_cache.pupil_x - self.kasi.pupil_x).abs() > 0.03
        {
            self.kasi_ui_cache.pupil_x = self.kasi.pupil_x;
            ui.set_kasi_pupil_x(self.kasi.pupil_x);
        }
        if !self.kasi_ui_cache.initialized
            || (self.kasi_ui_cache.pupil_y - self.kasi.pupil_y).abs() > 0.03
        {
            self.kasi_ui_cache.pupil_y = self.kasi.pupil_y;
            ui.set_kasi_pupil_y(self.kasi.pupil_y);
        }
    }

    pub fn sync_kasi_to_ui(&mut self, ui: &AppWindow, pose: &KasiPose) {
        let cache = &mut self.kasi_ui_cache;
        let force = !cache.initialized;
        let mood = self.kasi.mood as i32;
        if force || cache.mood != mood {
            cache.mood = mood;
            ui.set_kasi_mood(mood);
        }
        if force || cache.show_glasses != self.kasi.show_glasses {
            cache.show_glasses = self.kasi.show_glasses;
            ui.set_kasi_show_glasses(self.kasi.show_glasses);
        }
        if force || cache.mouth_open != pose.mouth_open {
            cache.mouth_open = pose.mouth_open;
            ui.set_kasi_mouth_open(pose.mouth_open);
        }
        if force || cache.blinking != pose.blinking {
            cache.blinking = pose.blinking;
            ui.set_kasi_blinking(pose.blinking);
        }
        if force || cache.visible != self.kasi.visible {
            cache.visible = self.kasi.visible;
            ui.set_kasi_visible(self.kasi.visible);
        }
        if force || cache.halo_open != self.kasi.halo_open {
            cache.halo_open = self.kasi.halo_open;
            ui.set_kasi_halo_open(self.kasi.halo_open);
        }
        if force || cache.speech_text != self.kasi.speech_text {
            cache.speech_text.clone_from(&self.kasi.speech_text);
            ui.set_kasi_speech_text(self.kasi.speech_text.as_str().into());
        }
        let speech_visible = self.kasi.speech_timer_ms > 0.0;
        if force || cache.speech_visible != speech_visible {
            cache.speech_visible = speech_visible;
            ui.set_kasi_speech_visible(speech_visible);
        }
        if force || cache.affection != self.kasi.affection {
            cache.affection = self.kasi.affection;
            ui.set_kasi_affection(self.kasi.affection);
        }
        if force || (cache.pupil_x - self.kasi.pupil_x).abs() > 0.02 {
            cache.pupil_x = self.kasi.pupil_x;
            ui.set_kasi_pupil_x(self.kasi.pupil_x);
        }
        if force || (cache.pupil_y - self.kasi.pupil_y).abs() > 0.02 {
            cache.pupil_y = self.kasi.pupil_y;
            ui.set_kasi_pupil_y(self.kasi.pupil_y);
        }
        if force || (cache.body_y - pose.body_y).abs() > 0.02 {
            cache.body_y = pose.body_y;
            ui.set_kasi_body_y(pose.body_y);
        }
        if force || (cache.body_rot - pose.body_rot).abs() > 0.02 {
            cache.body_rot = pose.body_rot;
            ui.set_kasi_body_rot(pose.body_rot);
        }
        if force || (cache.body_scale_x - pose.body_scale_x).abs() > 0.02 {
            cache.body_scale_x = pose.body_scale_x;
            ui.set_kasi_body_scale_x(pose.body_scale_x);
        }
        if force || (cache.body_scale_y - pose.body_scale_y).abs() > 0.02 {
            cache.body_scale_y = pose.body_scale_y;
            ui.set_kasi_body_scale_y(pose.body_scale_y);
        }
        if force || (cache.head_rot - pose.head_rot).abs() > 0.02 {
            cache.head_rot = pose.head_rot;
            ui.set_kasi_head_rot(pose.head_rot);
        }
        if force || (cache.tail_rot - pose.tail_rot).abs() > 0.02 {
            cache.tail_rot = pose.tail_rot;
            ui.set_kasi_tail_rot(pose.tail_rot);
        }
        if force || (cache.ear_left_rot - pose.ear_left_rot).abs() > 0.02 {
            cache.ear_left_rot = pose.ear_left_rot;
            ui.set_kasi_ear_left_rot(pose.ear_left_rot);
        }
        if force || (cache.ear_right_rot - pose.ear_right_rot).abs() > 0.02 {
            cache.ear_right_rot = pose.ear_right_rot;
            ui.set_kasi_ear_right_rot(pose.ear_right_rot);
        }
        if force || (cache.bell_rot - pose.bell_rot).abs() > 0.02 {
            cache.bell_rot = pose.bell_rot;
            ui.set_kasi_bell_rot(pose.bell_rot);
        }
        if force || (cache.paw_left_y - pose.paw_left_y).abs() > 0.02 {
            cache.paw_left_y = pose.paw_left_y;
            ui.set_kasi_paw_left_y(pose.paw_left_y);
        }
        if force || (cache.paw_right_y - pose.paw_right_y).abs() > 0.02 {
            cache.paw_right_y = pose.paw_right_y;
            ui.set_kasi_paw_right_y(pose.paw_right_y);
        }
        if force || (cache.paw_right_rot - pose.paw_right_rot).abs() > 0.02 {
            cache.paw_right_rot = pose.paw_right_rot;
            ui.set_kasi_paw_right_rot(pose.paw_right_rot);
        }
        if force || (cache.zzz_phase - pose.zzz_phase).abs() > 0.02 {
            cache.zzz_phase = pose.zzz_phase;
            ui.set_kasi_zzz_phase(pose.zzz_phase);
        }
        if force || (cache.roam_x - self.kasi.roam_x).abs() > 0.02 {
            cache.roam_x = self.kasi.roam_x;
            ui.set_kasi_roam_x(self.kasi.roam_x);
        }
        if force || cache.treat_active != self.kasi.treat_active {
            cache.treat_active = self.kasi.treat_active;
            ui.set_kasi_treat_active(self.kasi.treat_active);
        }
        if force || cache.treat_kind != self.kasi.treat_kind {
            cache.treat_kind = self.kasi.treat_kind;
            ui.set_kasi_treat_kind(self.kasi.treat_kind);
        }
        if force || (cache.treat_progress - self.kasi.treat_progress).abs() > 0.02 {
            cache.treat_progress = self.kasi.treat_progress;
            ui.set_kasi_treat_progress(self.kasi.treat_progress);
        }
        cache.initialized = true;
    }

    pub fn sync_kasi_particles(&mut self) {
        let any_active = self.kasi.particles.iter().any(|p| p.active);
        if !any_active && !self.kasi_particles_had_active {
            return;
        }
        let existing_len = self.kasi_particles_model.row_count();
        for (i, p) in self.kasi.particles.iter().enumerate() {
            let item = KasiParticle {
                active: p.active,
                kind: p.kind as i32,
                x: p.x,
                y: p.y,
                opacity: p.opacity(),
                rotation: p.rot,
            };
            if i < existing_len {
                self.kasi_particles_model.set_row_data(i, item);
            } else {
                self.kasi_particles_model.push(item);
            }
        }
        self.kasi_particles_had_active = any_active;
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

    pub fn start_medallion(
        &mut self,
        ui: &AppWindow,
        tone: i32,
        saving_label: &str,
        amount_text: &str,
        sub_text: &str,
    ) {
        self.medallion_stage = 1;
        self.medallion_ms = 0.0;
        self.medallion_ready_to_settle = false;
        self.medallion_settled_label.clear();
        self.medallion_settled_sub = None;
        ui.set_medallion_tone(tone);
        ui.set_medallion_saving_label(saving_label.into());
        ui.set_medallion_amount(amount_text.into());
        ui.set_medallion_sub(sub_text.into());
        ui.set_medallion_halo_progress(0.0);
        ui.set_medallion_stage(1);
    }

    pub fn settle_medallion(
        &mut self,
        ui: &AppWindow,
        settled_label: &str,
        sub_override: Option<&str>,
    ) {
        self.medallion_settled_label = settled_label.to_owned();
        self.medallion_settled_sub = sub_override.map(str::to_owned);
        self.medallion_ready_to_settle = true;
        if self.medallion_stage == 0 {
            self.medallion_stage = 2;
            self.medallion_ms = 0.0;
            ui.set_medallion_label(settled_label.into());
            if let Some(sub) = sub_override {
                ui.set_medallion_sub(sub.into());
            }
            ui.set_medallion_halo_progress(0.0);
            ui.set_medallion_stage(2);
        }
    }

    pub fn clear_medallion(&mut self, ui: &AppWindow) {
        reset_medallion_state(
            &mut self.medallion_stage,
            &mut self.medallion_ms,
            &mut self.medallion_ready_to_settle,
            &mut self.medallion_settled_label,
            &mut self.medallion_settled_sub,
        );
        ui.set_medallion_halo_progress(0.0);
        ui.set_medallion_stage(0);
    }

    pub fn trigger_medallion(&mut self, ui: &AppWindow, tone: i32, label: &str) {
        self.start_medallion(ui, tone, "Memverifikasi…", "", "Tersimpan ke buku kas");
        self.settle_medallion(ui, label, None);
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
        ui.invoke_sync_color_scheme(dark);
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
        self.kasi_ui_cache.visible = self.prefs.kasi_visible;
        ui.set_kasi_visible(self.prefs.kasi_visible);
        ui.set_low_ram_mode(self.prefs.low_ram_mode);
        ui.set_low_ram_restart_needed(self.prefs.low_ram_mode != self.boot_low_ram);
        ui.set_sidebar_collapsed(self.prefs.sidebar_collapsed);
        self.refresh_settings_ui(ui);
    }

    pub fn sync_session_to_ui(&mut self, ui: &AppWindow) {
        let snap = self.client.session_snapshot();
        let is_eff_admin = snap.is_admin && snap.admin_view_mode == "admin";
        ui.set_is_admin(snap.is_admin);
        ui.set_is_super_admin(snap.is_super_admin);
        ui.set_admin_email(snap.admin_email.into());
        ui.set_admin_view_mode(snap.admin_view_mode.clone().into());
        ui.global::<Theme>().set_admin_mode(is_eff_admin);

        if is_eff_admin {
            if !self.admin_priorities_seeded {
                if ui.get_is_desktop() && ui.get_inspector_mode() == "theme" {
                    ui.set_inspector_mode("priorities".into());
                }
                self.admin_priorities_seeded = true;
            }
        } else {
            self.admin_priorities_seeded = false;
            if ui.get_inspector_mode() == "priorities" {
                ui.set_inspector_mode("theme".into());
            }
        }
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
        let valid_trx_ids: HashSet<String> = self
            .ledger
            .transaksi
            .iter()
            .map(|t| t.id_transaksi.clone())
            .collect();
        self.history_bulk_selection.retain_valid(&valid_trx_ids);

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
        ui.set_monthly_fee_text(
            format!("{}/bln", format_rupiah(self.ledger.effective_monthly_fee())).into(),
        );
        ui.set_bulk_selected_count(self.bulk_selection.len() as i32);
        ui.set_dues_rows(ModelRc::new(VecModel::from(rows)));
        self.refresh_priority_members_ui(ui);
    }

    pub fn refresh_priority_members_ui(&self, ui: &AppWindow) {
        let items: Vec<PriorityMemberItem> =
            build_priority_members(&self.ledger, self.dues_year, Utc::now())
                .into_iter()
                .map(|p| PriorityMemberItem {
                    member_id: p.member_id.into(),
                    member_name: p.member_name.into(),
                    unpaid_months: p.unpaid_months,
                    arrears_text: p.arrears_text.into(),
                    next_month_index: p.next_month_index,
                    next_month_short: p.next_month_short.into(),
                    year: p.year,
                })
                .collect();
        ui.set_priority_members(ModelRc::new(VecModel::from(items)));
    }

    pub fn sync_composer_category_options(
        &self,
        ui: &AppWindow,
        is_income: bool,
        ensure_valid_selected: bool,
    ) {
        let target_type = if is_income { "Masuk" } else { "Keluar" };
        let filtered: Vec<SimpleOption> = self
            .ledger
            .kategori
            .iter()
            .filter(|k| k.tipe.eq_ignore_ascii_case(target_type))
            .map(|k| SimpleOption {
                id: k.id_kategori.clone().into(),
                label: k.nama_kategori.clone().into(),
            })
            .collect();
        if ensure_valid_selected {
            let current = ui.get_form_selected_cat_id().to_string();
            let valid = filtered.iter().any(|opt| opt.id.as_str() == current);
            if !valid {
                let fallback = filtered
                    .first()
                    .map(|o| o.id.to_string())
                    .unwrap_or_default();
                ui.set_form_selected_cat_id(fallback.into());
            }
        }
        ui.set_composer_category_options(ModelRc::new(VecModel::from(filtered)));
    }

    pub fn refresh_composer_ui(&self, ui: &AppWindow) {
        let year = ui
            .get_form_tahun()
            .to_string()
            .trim()
            .parse::<i32>()
            .ok()
            .filter(|y| (2000..=2100).contains(y))
            .unwrap_or(self.dues_year);
        let items: Vec<ComposerMemberItem> = build_composer_members(
            &self.ledger,
            year,
            &self.composer_member_search,
            &self.composer_selected_members,
            Utc::now(),
        )
        .into_iter()
        .map(|m| ComposerMemberItem {
            id: m.id.into(),
            nama: m.nama.into(),
            arrears_raw: m.arrears_raw.clamp(i32::MIN as i64, i32::MAX as i64) as i32,
            arrears_text: m.arrears_text.into(),
            selected: m.selected,
        })
        .collect();
        ui.set_composer_members(ModelRc::new(VecModel::from(items)));
        let sel_count = self.composer_selected_members.len() as i32;
        ui.set_composer_selected_count(sel_count);
        self.sync_composer_review_summary(ui);
    }

    pub fn sync_composer_review_summary(&self, ui: &AppWindow) {
        let nominal = parse_nominal_digits(&ui.get_form_nominal().to_string());
        ui.set_composer_nominal_formatted(format_rupiah(nominal).into());

        let is_ops = ui.get_composer_is_edit() || ui.get_composer_active_tab() == 1;
        let sel_count = self.composer_selected_members.len() as i64;
        let preview_total = if is_ops {
            nominal
        } else {
            nominal.saturating_mul(sel_count)
        };
        ui.set_composer_total_preview(format_rupiah(preview_total).into());

        let cat_id = ui.get_form_selected_cat_id().to_string();
        let cat_name = self
            .ledger
            .kategori
            .iter()
            .find(|k| k.id_kategori == cat_id)
            .map(|k| k.nama_kategori.as_str())
            .unwrap_or("-");
        ui.set_composer_selected_cat_name(cat_name.into());

        let mem_id = ui.get_form_selected_member_id().to_string();
        let mem_name = if mem_id.is_empty() {
            "Bukan transaksi anggota"
        } else {
            self.ledger
                .anggota
                .iter()
                .find(|a| a.id_anggota == mem_id)
                .map(|a| a.nama_anggota.as_str())
                .unwrap_or("Bukan transaksi anggota")
        };
        ui.set_composer_selected_member_name(mem_name.into());

        let mut selected_names: Vec<String> = self
            .ledger
            .anggota
            .iter()
            .filter(|a| self.composer_selected_members.contains(&a.id_anggota))
            .map(|a| a.nama_anggota.clone())
            .collect();
        selected_names.sort();
        ui.set_composer_selected_names_summary(
            format_selected_names_summary(&selected_names, 4).into(),
        );
    }

    pub fn refresh_quickpay_ui(&self, ui: &AppWindow, sync_nominal: bool) {
        let ui_months: Vec<QuickPayMonthItem> = self
            .quickpay_months
            .iter()
            .map(|m| QuickPayMonthItem {
                month_index: m.month_index,
                year: m.year,
                short_name: m.short_name.clone().into(),
                full_name: m.full_name.clone().into(),
                remaining: m.remaining.clamp(i32::MIN as i64, i32::MAX as i64) as i32,
                remaining_text: m.remaining_text.clone().into(),
                is_partial: m.is_partial,
                selected: m.selected,
            })
            .collect();
        let selected: Vec<&QuickPayMonthData> =
            self.quickpay_months.iter().filter(|m| m.selected).collect();
        let count = selected.len() as i32;
        let total: i64 = selected.iter().map(|m| m.remaining).sum();
        let summary = if selected.is_empty() {
            String::new()
        } else {
            let names: Vec<&str> = selected.iter().map(|m| m.short_name.as_str()).collect();
            if names.len() <= 4 {
                format!("{} {}", names.join(", "), self.quickpay_year)
            } else {
                format!(
                    "{}–{} ({count} bln) {}",
                    names.first().unwrap_or(&""),
                    names.last().unwrap_or(&""),
                    self.quickpay_year
                )
            }
        };
        ui.set_quickpay_months(ModelRc::new(VecModel::from(ui_months)));
        ui.set_quickpay_selected_count(count);
        ui.set_quickpay_period_summary(summary.into());
        ui.set_quickpay_total_text(format_rupiah(total).into());
        if sync_nominal {
            ui.set_quickpay_nominal(if total > 0 {
                total.to_string().into()
            } else {
                String::new().into()
            });
        }
    }

    pub fn refresh_history_ui(&mut self, ui: &AppWindow) {
        let (raw, items) = filter_history(
            &self.ledger,
            &self.history_search,
            self.history_flow_filter,
            &self.history_category_filter,
            &self.history_month_filter,
        );
        self.filtered_trx = raw;
        let ui_rows: Vec<HistoryRowItem> = items
            .into_iter()
            .map(|r| {
                let checked = self.history_bulk_selection.contains(&r.id_transaksi);
                HistoryRowItem {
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
                    checked,
                }
            })
            .collect();
        let cat_label = if self.history_category_filter.is_empty() {
            "Semua Kategori".to_owned()
        } else {
            self.ledger
                .kategori
                .iter()
                .find(|k| k.id_kategori == self.history_category_filter)
                .map(|k| k.nama_kategori.clone())
                .unwrap_or_else(|| "Semua Kategori".to_owned())
        };
        let month_label = if self.history_month_filter.is_empty() {
            "Semua Bulan".to_owned()
        } else {
            format_month_key_label(&self.history_month_filter)
        };
        ui.set_history_selected_category_id(self.history_category_filter.clone().into());
        ui.set_history_selected_category_label(cat_label.into());
        ui.set_history_month_filter_label(month_label.into());
        ui.set_history_month_filter_active(!self.history_month_filter.is_empty());
        ui.set_history_bulk_count(self.history_bulk_selection.len() as i32);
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
        self.attachment_preview_req_id = self.attachment_preview_req_id.wrapping_add(1);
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
        let has_attachment = trx.bukti.is_some();
        let bukti_meta = trx.bukti.clone();
        ui.set_rec_has_attachment(has_attachment);
        ui.set_rec_attachment_name(
            bukti_meta
                .as_ref()
                .map(|b| b.name.clone())
                .unwrap_or_default()
                .into(),
        );
        ui.set_rec_has_preview_image(false);
        ui.set_rec_attachment_image(slint::Image::default());
        ui.set_attachment_lightbox_open(false);

        if let Some(meta) = bukti_meta {
            let mime_lower = meta.r#type.to_ascii_lowercase();
            let name_lower = meta.name.to_ascii_lowercase();
            let is_image = mime_lower.starts_with("image/")
                || name_lower.ends_with(".png")
                || name_lower.ends_with(".jpg")
                || name_lower.ends_with(".jpeg")
                || name_lower.ends_with(".webp");
            let max_preview_bytes: u64 = 10 * 1024 * 1024;
            if is_image
                && meta.size <= max_preview_bytes
                && !self.active_group_id.is_empty()
            {
                let gid = self.active_group_id.clone();
                let epoch_val = self.group_epoch.load(Ordering::SeqCst);
                let req_id = self.attachment_preview_req_id;
                let trx_id = trx.id_transaksi.clone();
                let client = self.client.clone();
                let tx = self.tx.clone();
                self.rt.spawn(async move {
                    let res = download_attachment(&client, &gid, &trx_id).await;
                    let Some(att) = res.data.filter(|_| res.status) else {
                        let _ = tx.send(UiEvent::AttachmentPreviewReady {
                            group_id: gid,
                            epoch_val,
                            req_id,
                            trx_id,
                            preview: None,
                        });
                        return;
                    };
                    if att.bytes.is_empty() || att.bytes.len() > (10 * 1024 * 1024) {
                        let _ = tx.send(UiEvent::AttachmentPreviewReady {
                            group_id: gid,
                            epoch_val,
                            req_id,
                            trx_id,
                            preview: None,
                        });
                        return;
                    }
                    let decoded = tokio::task::spawn_blocking(move || {
                        let mut reader = image::ImageReader::new(std::io::Cursor::new(&att.bytes))
                            .with_guessed_format()
                            .ok()?;
                        let mut limits = image::Limits::default();
                        limits.max_image_width = Some(8192);
                        limits.max_image_height = Some(8192);
                        limits.max_alloc = Some(64 * 1024 * 1024);
                        reader.limits(limits);
                        let img = reader.decode().ok()?;
                        let img = if img.width() > 1600 || img.height() > 1600 {
                            img.thumbnail(1600, 1600)
                        } else {
                            img
                        };
                        let rgba = img.to_rgba8();
                        let (w, h) = rgba.dimensions();
                        Some((w, h, rgba.into_raw()))
                    })
                    .await
                    .ok()
                    .flatten();
                    let _ = tx.send(UiEvent::AttachmentPreviewReady {
                        group_id: gid,
                        epoch_val,
                        req_id,
                        trx_id,
                        preview: decoded,
                    });
                });
            }
        }
        true
    }

    pub fn populate_member_inspector(&mut self, ui: &AppWindow, member_id: &str) -> bool {
        let now = Utc::now();
        let Some((name, wa, lifetime, paid_year, arrears, unpaid_months)) =
            member_summary_payload(&self.ledger, member_id, self.dues_year, now)
        else {
            return false;
        };
        let initials = member_initials(&name);
        let mem_cells: Vec<DuesCellItem> =
            build_member_dues_cells(&self.ledger, member_id, self.dues_year, now)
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
        let mem_transactions: Vec<MemberTrxItem> =
            build_member_transactions(&self.ledger, member_id, 8)
                .into_iter()
                .map(|t| MemberTrxItem {
                    id_transaksi: t.id_transaksi.into(),
                    date_text: t.date_text.into(),
                    label: t.label.into(),
                    amount_text: t.amount_text.into(),
                    is_income: t.is_income,
                })
                .collect();
        self.selected_member_id = member_id.to_owned();
        ui.set_mem_id(member_id.into());
        ui.set_mem_name(name.into());
        ui.set_mem_initials(initials.into());
        ui.set_mem_wa(wa.into());
        ui.set_mem_lifetime(lifetime.into());
        ui.set_mem_paid_year(paid_year.into());
        ui.set_mem_arrears(arrears.into());
        ui.set_mem_unpaid_months(unpaid_months);
        ui.set_mem_cells(ModelRc::new(VecModel::from(mem_cells)));
        ui.set_mem_transactions(ModelRc::new(VecModel::from(mem_transactions)));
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

        ui.set_master_monthly_fee_input(self.ledger.effective_monthly_fee().to_string().into());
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

pub fn sync_toasts_to_ui(model: &VecModel<ToastItem>, queue: &ToastQueue) {
    let target_len = queue.items.len();
    let current_len = model.row_count();
    if target_len == 0 && current_len == 0 {
        return;
    }

    for (i, t) in queue.items.iter().enumerate() {
        let progress = t.progress();
        if i < current_len {
            let needs_update = if let Some(mut existing) = model.row_data(i) {
                let meta_changed = existing.id != t.id
                    || existing.kind != t.kind
                    || !existing.visible
                    || existing.title.as_str() != t.title
                    || existing.message.as_str() != t.message
                    || existing.action_label.as_str() != t.action_label;
                if meta_changed {
                    existing.id = t.id;
                    existing.kind = t.kind;
                    existing.title = t.title.as_str().into();
                    existing.message = t.message.as_str().into();
                    existing.progress = progress;
                    existing.action_label = t.action_label.as_str().into();
                    existing.visible = true;
                    Some(existing)
                } else if (existing.progress - progress).abs() > 0.004 {
                    existing.progress = progress;
                    Some(existing)
                } else {
                    None
                }
            } else {
                None
            };
            if let Some(updated) = needs_update {
                model.set_row_data(i, updated);
            }
        } else {
            model.push(ToastItem {
                id: t.id,
                kind: t.kind,
                title: t.title.as_str().into(),
                message: t.message.as_str().into(),
                progress,
                action_label: t.action_label.as_str().into(),
                visible: true,
            });
        }
    }

    let mut len = model.row_count();
    while len > target_len {
        len -= 1;
        model.remove(len);
    }
}

pub fn should_open_workspace_gate(
    last_group_id: Option<&str>,
    has_admin_session: bool,
    group_count: usize,
) -> bool {
    let has_last_group = last_group_id.map(|s| !s.trim().is_empty()).unwrap_or(false);
    !has_last_group && !has_admin_session && group_count > 1
}

pub fn dispatch_ui_event(ctrl: &SharedController, ui: &AppWindow, event: UiEvent) {
    match event {
        UiEvent::BootFinished {
            groups_res,
            update_res,
        } => {
            let (initial_id, open_gate) = {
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
                    let has_admin = c.client.is_admin_session() || c.client.is_super_admin();
                    let open_gate = should_open_workspace_gate(
                        Some(preferred.as_str()),
                        has_admin,
                        c.groups.len(),
                    );
                    let initial = if open_gate {
                        let is_super = c.client.is_super_admin();
                        c.groups
                            .iter()
                            .find(|g| {
                                is_super || c.client.resolve_session_token(&g.id, false).is_some()
                            })
                            .map(|g| g.id.clone())
                    } else {
                        c.groups
                            .iter()
                            .find(|g| g.id == preferred)
                            .or_else(|| c.groups.first())
                            .map(|g| g.id.clone())
                    };
                    (initial, open_gate)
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
            if open_gate {
                ctrl.borrow().sync_groups_to_ui(ui);
                ui.set_workspace_gate_open(true);
            }
            if let Some(gid) = initial_id {
                request_switch_group(ctrl, ui, &gid, true);
            } else {
                ctrl.borrow().sync_groups_to_ui(ui);
                if !open_gate {
                    ui.set_connection_label("Tidak ada grup tersedia".into());
                }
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
                {
                    let mut c = ctrl.borrow_mut();
                    let gname = c
                        .groups
                        .iter()
                        .find(|g| g.id == group_id)
                        .map(|g| g.nama.clone())
                        .unwrap_or_else(|| group_id.clone());
                    c.settle_medallion(ui, "Grup Terbuka", Some(&gname));
                    c.push_toast(ui, 1, "PIN benar", "Grup berhasil dibuka.", "");
                }
                request_switch_group(ctrl, ui, &group_id, true);
            } else {
                ctrl.borrow_mut().clear_medallion(ui);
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
                    if ui.get_is_desktop() && c.is_effective_admin() {
                        ui.set_inspector_mode("priorities".into());
                        ui.set_inspector_open(true);
                        c.refresh_priority_members_ui(ui);
                    }
                    c.sync_groups_to_ui(ui);
                    let sub = format!("Grup {}", c.active_group_name);
                    c.settle_medallion(ui, "Akses Pengurus Aktif", Some(&sub));
                    c.push_toast(ui, 1, "Berhasil masuk", "Akses pengurus aktif.", "");
                    (!group_id.is_empty() && c.active_group_id == group_id).then_some(group_id)
                };
                if let Some(gid) = refetch_gid {
                    spawn_fetch_group_data(ctrl, ui, gid, false);
                }
            } else {
                ctrl.borrow_mut().clear_medallion(ui);
                ui.set_login_error(message.into());
            }
        }
        UiEvent::GoogleLoginExchanging { seq } => {
            let mut c = ctrl.borrow_mut();
            if seq != c.google_login_seq {
                return;
            }
            c.start_medallion(
                ui,
                0,
                "Memverifikasi Super Admin…",
                "",
                "Otorisasi akun Google",
            );
        }
        UiEvent::GoogleLoginFinished {
            seq,
            group_id,
            ok,
            cancelled,
            email,
            message,
        } => {
            if seq != ctrl.borrow().google_login_seq {
                return;
            }
            ui.set_login_google_busy(false);
            ui.set_login_busy(false);
            ctrl.borrow_mut().google_login_cancel = None;
            if ok {
                ui.set_login_open(false);
                ui.set_login_password("".into());
                ui.set_login_error("".into());
                let (refetch_gid, is_super) = {
                    let mut c = ctrl.borrow_mut();
                    c.sync_session_to_ui(ui);
                    if ui.get_is_desktop() && c.is_effective_admin() {
                        ui.set_inspector_mode("priorities".into());
                        ui.set_inspector_open(true);
                        c.refresh_priority_members_ui(ui);
                    }
                    c.sync_groups_to_ui(ui);
                    let sub = if email.is_empty() {
                        "Akses pemilik sistem".to_owned()
                    } else {
                        email.clone()
                    };
                    c.settle_medallion(ui, "Super Admin Aktif", Some(&sub));
                    c.push_toast(
                        ui,
                        1,
                        "Super Admin Aktif",
                        "Tab Grup & Super Admin kini terbuka di Data Master.",
                        "",
                    );
                    let refetch =
                        (!group_id.is_empty() && c.active_group_id == group_id).then_some(group_id);
                    (refetch, c.client.is_super_admin())
                };
                if is_super {
                    spawn_fetch_group_admin_list(ctrl);
                    spawn_fetch_super_admins(ctrl);
                }
                if let Some(gid) = refetch_gid {
                    spawn_fetch_group_data(ctrl, ui, gid, false);
                }
            } else {
                ctrl.borrow_mut().clear_medallion(ui);
                if !cancelled {
                    ui.set_login_error(message.into());
                }
            }
        }
        UiEvent::LogoutFinished => {
            let mut c = ctrl.borrow_mut();
            c.group_epoch.fetch_add(1, Ordering::SeqCst);
            c.bulk_selection.clear();
            c.history_bulk_selection.clear();
            c.history_bulk_deleting = false;
            c.composer_selected_members.clear();
            c.composer_member_search.clear();
            c.pending_clear_bulk_on_save = false;
            c.reopen_modal_on_error = 0;
            c.quickpay_member_id.clear();
            c.quickpay_months.clear();
            c.pending_confirm = PendingConfirm::None;
            c.pending_delete_trx_id.clear();
            c.audit_entries.clear();
            c.group_admin_list.clear();
            c.super_admins.clear();
            c.sync_session_to_ui(ui);
            c.sync_groups_to_ui(ui);
            c.refresh_history_ui(ui);
            c.refresh_audit_ui(ui);
            c.refresh_group_admin_ui(ui);
            c.refresh_super_admins_ui(ui);
            ui.set_confirm_open(false);
            ui.set_composer_modal_open(false);
            ui.set_quickpay_open(false);
            ui.set_attachment_lightbox_open(false);
            ui.set_rec_has_preview_image(false);
            ui.set_rec_attachment_image(slint::Image::default());
            ui.set_inspector_mode("theme".into());
            c.push_toast(ui, 0, "Berhasil keluar", "Sesi pengurus dihapus.", "");
        }
        UiEvent::MutationDelivered {
            group_id,
            epoch_val,
            success_title,
            medallion_tone,
            is_edit,
            delivery,
        } => {
            let mut should_refetch = false;
            {
                let mut c = ctrl.borrow_mut();
                if is_stale_group_event(
                    &c.active_group_id,
                    c.group_epoch.load(Ordering::SeqCst),
                    &group_id,
                    epoch_val,
                ) {
                    return;
                }
                c.sync_queue_count_to_ui(ui);
                match delivery {
                    Ok(d) if d.queued => {
                        c.reopen_modal_on_error = 0;
                        if c.pending_clear_bulk_on_save {
                            c.pending_clear_bulk_on_save = false;
                            c.bulk_selection.clear();
                            c.composer_selected_members.clear();
                            c.refresh_dues_ui(ui);
                        }
                        ui.set_composer_modal_open(false);
                        ui.set_quickpay_open(false);
                        ui.set_form_error("".into());
                        ui.set_quickpay_error("".into());
                        c.kasi.trigger_dues_settled();
                        c.settle_medallion(
                            ui,
                            "Disimpan Offline",
                            Some("Menunggu sinkronisasi koneksi"),
                        );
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
                            c.reopen_modal_on_error = 0;
                            if c.pending_clear_bulk_on_save {
                                c.pending_clear_bulk_on_save = false;
                                c.bulk_selection.clear();
                                c.composer_selected_members.clear();
                                c.refresh_dues_ui(ui);
                            }
                            ui.set_composer_modal_open(false);
                            ui.set_quickpay_open(false);
                            ui.set_form_error("".into());
                            ui.set_quickpay_error("".into());
                            if is_edit {
                                if let Some(new_id) = body["data"]["idTransaksi"]
                                    .as_str()
                                    .filter(|s| !s.is_empty())
                                {
                                    c.selected_trx_id = new_id.to_owned();
                                    c.attachment_preview_req_id =
                                        c.attachment_preview_req_id.wrapping_add(1);
                                    c.editing_trx_id = new_id.to_owned();
                                    ui.set_selected_trx_id(new_id.into());
                                }
                            } else if medallion_tone == 2 {
                                c.selected_trx_id.clear();
                                c.attachment_preview_req_id =
                                    c.attachment_preview_req_id.wrapping_add(1);
                                ui.set_selected_trx_id("".into());
                                let fallback_mode =
                                    if c.is_effective_admin() && ui.get_is_desktop() {
                                        "priorities"
                                    } else {
                                        "theme"
                                    };
                                ui.set_inspector_mode(fallback_mode.into());
                            }
                            c.kasi.trigger_dues_settled();
                            c.settle_medallion(ui, success_title, None);
                            should_refetch = true;
                            c.push_toast(ui, 1, success_title, "Data disinkronkan ke server.", "");
                        } else {
                            c.clear_medallion(ui);
                            let msg = body["message"]
                                .as_str()
                                .unwrap_or("Permintaan ditolak server.")
                                .to_owned();
                            c.pending_clear_bulk_on_save = false;
                            c.save_btn.will_fail = true;
                            let reopen = c.reopen_modal_on_error;
                            c.reopen_modal_on_error = 0;
                            if reopen == 1 {
                                ui.set_composer_modal_open(true);
                                ui.set_form_error(msg.clone().into());
                            } else if reopen == 2 {
                                ui.set_quickpay_open(true);
                                ui.set_quickpay_error(msg.clone().into());
                            } else {
                                ui.set_form_error(msg.clone().into());
                                if ui.get_quickpay_open() {
                                    ui.set_quickpay_error(msg.clone().into());
                                }
                            }
                            c.push_toast(ui, 3, "Gagal menyimpan", &msg, "");
                        }
                    }
                    Ok(_) => {
                        c.clear_medallion(ui);
                        c.pending_clear_bulk_on_save = false;
                        c.save_btn.will_fail = true;
                        let reopen = c.reopen_modal_on_error;
                        c.reopen_modal_on_error = 0;
                        let err_msg = "Koneksi gagal. Perubahan belum terkirim.";
                        if reopen == 1 {
                            ui.set_composer_modal_open(true);
                            ui.set_form_error(err_msg.into());
                        } else if reopen == 2 {
                            ui.set_quickpay_open(true);
                            ui.set_quickpay_error(err_msg.into());
                        }
                        c.push_toast(ui, 3, "Koneksi gagal", "Perubahan belum terkirim.", "");
                    }
                    Err(e) => {
                        c.clear_medallion(ui);
                        c.pending_clear_bulk_on_save = false;
                        c.save_btn.will_fail = true;
                        let reopen = c.reopen_modal_on_error;
                        c.reopen_modal_on_error = 0;
                        if reopen == 1 {
                            ui.set_composer_modal_open(true);
                            ui.set_form_error(e.clone().into());
                        } else if reopen == 2 {
                            ui.set_quickpay_open(true);
                            ui.set_quickpay_error(e.clone().into());
                        } else {
                            ui.set_form_error(e.clone().into());
                            if ui.get_quickpay_open() {
                                ui.set_quickpay_error(e.clone().into());
                            }
                        }
                        c.push_toast(ui, 3, "Gagal menyimpan", &e, "");
                    }
                }
            }
            if should_refetch {
                spawn_fetch_group_data(ctrl, ui, group_id, false);
            }
        }
        UiEvent::AttachmentUploaded {
            group_id,
            epoch_val,
            res,
        } => {
            {
                let c = ctrl.borrow();
                if is_stale_group_event(
                    &c.active_group_id,
                    c.group_epoch.load(Ordering::SeqCst),
                    &group_id,
                    epoch_val,
                ) {
                    return;
                }
            }
            if res.status {
                ctrl.borrow_mut()
                    .push_toast(ui, 1, "Bukti diunggah", &res.message, "");
                spawn_fetch_group_data(ctrl, ui, group_id, false);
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
        UiEvent::AttachmentDeleted {
            group_id,
            epoch_val,
            res,
        } => {
            {
                let c = ctrl.borrow();
                if is_stale_group_event(
                    &c.active_group_id,
                    c.group_epoch.load(Ordering::SeqCst),
                    &group_id,
                    epoch_val,
                ) {
                    return;
                }
            }
            if res.status {
                ctrl.borrow_mut()
                    .push_toast(ui, 1, "Bukti dihapus", &res.message, "");
                ui.set_rec_has_preview_image(false);
                ui.set_rec_attachment_image(slint::Image::default());
                ui.set_attachment_lightbox_open(false);
                spawn_fetch_group_data(ctrl, ui, group_id, false);
            } else {
                ctrl.borrow_mut()
                    .push_toast(ui, 3, "Hapus bukti gagal", &res.message, "");
            }
        }
        UiEvent::AttachmentPreviewReady {
            group_id,
            epoch_val,
            req_id,
            trx_id,
            preview,
        } => {
            let matches_active = {
                let c = ctrl.borrow();
                !is_stale_group_event(
                    &c.active_group_id,
                    c.group_epoch.load(Ordering::SeqCst),
                    &group_id,
                    epoch_val,
                ) && c.attachment_preview_req_id == req_id
                    && c.selected_trx_id == trx_id
            };
            if !matches_active {
                return;
            }
            if let Some((width, height, rgba)) = preview {
                let expected_len = (width as usize)
                    .checked_mul(height as usize)
                    .and_then(|px| px.checked_mul(4));
                if expected_len == Some(rgba.len()) {
                    let buf = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(
                        &rgba, width, height,
                    );
                    ui.set_rec_attachment_image(slint::Image::from_rgba8(buf));
                    ui.set_rec_has_preview_image(true);
                    return;
                }
            }
            ui.set_rec_has_preview_image(false);
            ui.set_rec_attachment_image(slint::Image::default());
            ui.set_attachment_lightbox_open(false);
        }
        UiEvent::BulkTransactionsDeleted {
            group_id,
            epoch_val,
            deleted_ids,
            offline_count,
            failed_count,
        } => {
            let mut should_refetch = false;
            {
                let mut c = ctrl.borrow_mut();
                if is_stale_group_event(
                    &c.active_group_id,
                    c.group_epoch.load(Ordering::SeqCst),
                    &group_id,
                    epoch_val,
                ) {
                    return;
                }
                c.history_bulk_deleting = false;
                c.sync_queue_count_to_ui(ui);
                if !deleted_ids.is_empty() {
                    let deleted_set: HashSet<&str> =
                        deleted_ids.iter().map(String::as_str).collect();
                    let mut next_ledger = c.ledger.clone();
                    next_ledger
                        .transaksi
                        .retain(|t| !deleted_set.contains(t.id_transaksi.as_str()));
                    c.history_bulk_selection.clear();
                    if deleted_set.contains(c.selected_trx_id.as_str()) {
                        c.selected_trx_id.clear();
                        c.attachment_preview_req_id =
                            c.attachment_preview_req_id.wrapping_add(1);
                        ui.set_selected_trx_id("".into());
                        ui.set_attachment_lightbox_open(false);
                        ui.set_rec_has_preview_image(false);
                        ui.set_rec_attachment_image(slint::Image::default());
                        let fallback_mode = if c.is_effective_admin() && ui.get_is_desktop() {
                            "priorities"
                        } else {
                            "theme"
                        };
                        ui.set_inspector_mode(fallback_mode.into());
                    }
                    c.apply_ledger(ui, next_ledger, false);
                    c.kasi.trigger_dues_settled();
                    if offline_count == 0 {
                        should_refetch = true;
                    }
                }
                let deleted_count = deleted_ids.len();
                if failed_count > 0 && deleted_count > 0 {
                    c.clear_medallion(ui);
                    c.push_toast(
                        ui,
                        2,
                        "Hapus massal sebagian",
                        &format!("{deleted_count} transaksi dihapus, {failed_count} gagal."),
                        "",
                    );
                } else if failed_count > 0 {
                    c.clear_medallion(ui);
                    c.push_toast(
                        ui,
                        3,
                        "Gagal menghapus",
                        &format!("Gagal menghapus {failed_count} transaksi."),
                        "",
                    );
                } else if offline_count > 0 {
                    c.settle_medallion(
                        ui,
                        "Hapus Massal (Offline)",
                        Some(&format!("{deleted_count} transaksi masuk antrean lokal")),
                    );
                    c.push_toast(
                        ui,
                        2,
                        "Hapus Massal (Offline)",
                        &format!("{deleted_count} transaksi masuk antrean hapus lokal."),
                        "",
                    );
                } else if deleted_count > 0 {
                    c.settle_medallion(
                        ui,
                        "Transaksi Dihapus",
                        Some(&format!("{deleted_count} transaksi dihapus permanen")),
                    );
                    c.push_toast(
                        ui,
                        1,
                        "Transaksi Dihapus",
                        &format!("{deleted_count} transaksi berhasil dihapus secara permanen."),
                        "",
                    );
                } else {
                    c.clear_medallion(ui);
                }
            }
            if should_refetch {
                spawn_fetch_group_data(ctrl, ui, group_id, false);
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
                    if deleted_group_id.is_some() {
                        c.settle_medallion(ui, "Grup Dihapus", None);
                    }
                    c.push_toast(ui, 1, title, &res.message, "");
                    if let Some(del_gid) = deleted_group_id {
                        c.groups.retain(|g| g.id != del_gid);
                        c.group_admin_list.retain(|g| g.id != del_gid);
                        if c.active_group_id == del_gid {
                            c.group_epoch.fetch_add(1, Ordering::SeqCst);
                            c.attachment_preview_req_id =
                                c.attachment_preview_req_id.wrapping_add(1);
                            c.active_group_id.clear();
                            c.active_group_name = "Finkas".to_owned();
                            c.prefs.last_group_id.clear();
                            c.save_prefs();
                            c.bulk_selection.clear();
                            c.history_bulk_selection.clear();
                            c.history_bulk_deleting = false;
                            c.selected_trx_id.clear();
                            c.selected_member_id.clear();
                            c.pending_delete_trx_id.clear();
                            c.pending_confirm = PendingConfirm::None;
                            c.audit_entries.clear();
                            ui.set_confirm_open(false);
                            ui.set_attachment_lightbox_open(false);
                            ui.set_rec_has_preview_image(false);
                            ui.set_rec_attachment_image(slint::Image::default());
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
                let mut c = ctrl.borrow_mut();
                if deleted_group_id.is_some() {
                    c.clear_medallion(ui);
                }
                c.push_toast(ui, 3, "Operasi grup gagal", &res.message, "");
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
    if !is_boot {
        ui.set_workspace_gate_open(false);
    }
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
        c.group_epoch.fetch_add(1, Ordering::SeqCst);
        c.attachment_preview_req_id = c.attachment_preview_req_id.wrapping_add(1);
        c.active_group_id = group_id.to_owned();
        c.active_group_name = target_name;
        c.prefs.last_group_id = group_id.to_owned();
        c.save_prefs();
        c.bulk_selection.clear();
        c.history_bulk_selection.clear();
        c.history_bulk_deleting = false;
        c.history_category_filter.clear();
        c.history_month_filter.clear();
        c.composer_selected_members.clear();
        c.composer_member_search.clear();
        c.pending_clear_bulk_on_save = false;
        c.reopen_modal_on_error = 0;
        c.quickpay_member_id.clear();
        c.quickpay_months.clear();
        c.pending_confirm = PendingConfirm::None;
        c.pending_delete_trx_id.clear();
        ui.set_confirm_open(false);
        ui.set_composer_modal_open(false);
        ui.set_quickpay_open(false);
        ui.set_attachment_lightbox_open(false);
        ui.set_rec_has_preview_image(false);
        ui.set_rec_attachment_image(slint::Image::default());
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

pub fn sanitize_pin_input(raw: &str) -> String {
    raw.chars().filter(|c| c.is_ascii_digit()).take(4).collect()
}

pub fn handle_pin_edited(ui: &AppWindow, raw: &str) {
    ui.set_pin_error("".into());
    let clean = sanitize_pin_input(raw);
    if clean != raw {
        ui.set_pin_value(clean.into());
    }
}

pub fn spawn_verify_pin(ctrl: &SharedController, ui: &AppWindow, pin: String) {
    if ui.get_pin_busy() {
        return;
    }
    let clean_pin = sanitize_pin_input(&pin);
    if clean_pin != pin {
        ui.set_pin_value(clean_pin.clone().into());
    }
    if clean_pin.len() < 4 {
        ui.set_pin_error("Masukkan 4 digit angka PIN grup.".into());
        return;
    }
    let (gid, gname, rt, client, tx) = {
        let c = ctrl.borrow();
        let gid = c.pending_pin_group_id.clone();
        let gname = c
            .groups
            .iter()
            .find(|g| g.id == gid)
            .map(|g| g.nama.clone())
            .unwrap_or_else(|| gid.clone());
        (gid, gname, c.rt.clone(), c.client.clone(), c.tx.clone())
    };
    if gid.is_empty() {
        return;
    }
    ctrl.borrow_mut()
        .start_medallion(ui, 0, "Membuka Grup…", "", &gname);
    ui.set_pin_busy(true);
    ui.set_pin_error("".into());
    rt.spawn(async move {
        let res = client.verify_group_pin(&gid, &clean_pin).await;
        let _ = tx.send(UiEvent::PinVerified {
            group_id: gid,
            ok: res.status,
            message: res.message,
        });
    });
}

pub fn handle_request_admin_login(
    ctrl: &SharedController,
    ui: &AppWindow,
    email: String,
    password: String,
) {
    let trimmed_email = email.trim().to_owned();
    if password.is_empty() {
        ui.set_login_error("Masukkan kata sandi pengurus.".into());
        return;
    }
    ui.set_login_error("".into());
    let (gid, gname, epoch_val) = {
        let mut c = ctrl.borrow_mut();
        let gid = c.active_group_id.clone();
        let gname = c.active_group_name.clone();
        let epoch_val = c.group_epoch.load(Ordering::SeqCst);
        c.pending_confirm = PendingConfirm::AdminLogin {
            group_id: gid.clone(),
            epoch_val,
            email: trimmed_email.clone(),
            password,
        };
        (gid, gname, epoch_val)
    };
    let _ = epoch_val;
    let account_label = if trimmed_email.is_empty() {
        "Admin Grup (tanpa email)".to_owned()
    } else {
        trimmed_email
    };
    let detail = if gname.is_empty() {
        account_label
    } else {
        format!("{account_label}\nGrup: {gname}")
    };
    let _ = gid;
    open_confirm_dialog(
        ui,
        0,
        "Konfirmasi Masuk Pengurus",
        "Verifikasi kredensial dan aktifkan sesi Pengurus pada perangkat ini?",
        &detail,
        "Ya, Masuk",
    );
}

pub fn handle_request_logout(ctrl: &SharedController, ui: &AppWindow) {
    let (gname, allowed) = {
        let mut c = ctrl.borrow_mut();
        if !c.client.is_admin_session() {
            return;
        }
        let gid = c.active_group_id.clone();
        let gname = c.active_group_name.clone();
        let epoch_val = c.group_epoch.load(Ordering::SeqCst);
        c.pending_confirm = PendingConfirm::Logout {
            group_id: gid,
            epoch_val,
        };
        (gname, true)
    };
    if !allowed {
        return;
    }
    let detail = if gname.is_empty() {
        String::new()
    } else {
        format!("Grup aktif: {gname}")
    };
    open_confirm_dialog(
        ui,
        1,
        "Keluar dari Sesi Pengurus?",
        "Akses pengurus pada perangkat ini akan ditutup dan Anda kembali ke mode tampilan Anggota.",
        &detail,
        "Ya, Keluar",
    );
}

pub fn spawn_admin_login(
    ctrl: &SharedController,
    ui: &AppWindow,
    email: String,
    password: String,
) {
    let (gid, gname, rt, client, tx) = {
        let c = ctrl.borrow();
        (
            c.active_group_id.clone(),
            c.active_group_name.clone(),
            c.rt.clone(),
            c.client.clone(),
            c.tx.clone(),
        )
    };
    let sub = format!("Grup {gname}");
    ctrl.borrow_mut()
        .start_medallion(ui, 0, "Memverifikasi Akses…", "", &sub);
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

pub fn handle_cancel_google_login(ctrl: &SharedController, ui: &AppWindow) {
    let mut c = ctrl.borrow_mut();
    if let Some(flag) = c.google_login_cancel.take() {
        flag.store(true, Ordering::SeqCst);
        c.google_login_seq = c.google_login_seq.wrapping_add(1);
    }
    drop(c);
    ui.set_login_google_busy(false);
}

#[cfg(not(target_os = "android"))]
pub fn handle_request_google_login(ctrl: &SharedController, ui: &AppWindow) {
    if ui.get_login_google_busy() || ui.get_login_busy() {
        return;
    }
    let cancel = Arc::new(AtomicBool::new(false));
    let (seq, gid, rt, client, tx) = {
        let mut c = ctrl.borrow_mut();
        if let Some(prev) = c.google_login_cancel.take() {
            prev.store(true, Ordering::SeqCst);
        }
        c.google_login_seq = c.google_login_seq.wrapping_add(1);
        let seq = c.google_login_seq;
        c.google_login_cancel = Some(cancel.clone());
        (
            seq,
            c.active_group_id.clone(),
            c.rt.clone(),
            c.client.clone(),
            c.tx.clone(),
        )
    };
    ui.set_login_google_busy(true);
    ui.set_login_error("".into());
    let origin = client.public_origin();
    rt.spawn(async move {
        let session = match crate::google_auth::GoogleLoopbackSession::bind(&origin, cancel.clone()).await {
            Ok(s) => s,
            Err(err) => {
                let _ = tx.send(UiEvent::GoogleLoginFinished {
                    seq,
                    group_id: gid,
                    ok: false,
                    cancelled: false,
                    email: String::new(),
                    message: err,
                });
                return;
            }
        };
        let auth_url = session.auth_url.clone();
        if let Err(err) = open::that(&auth_url) {
            cancel.store(true, Ordering::SeqCst);
            let _ = tx.send(UiEvent::GoogleLoginFinished {
                seq,
                group_id: gid,
                ok: false,
                cancelled: false,
                email: String::new(),
                message: format!("Gagal membuka browser untuk login Google: {err}"),
            });
            return;
        }
        let token = match session.wait_for_token().await {
            Ok(t) => t,
            Err(err) => {
                let was_cancelled = cancel.load(Ordering::SeqCst);
                let _ = tx.send(UiEvent::GoogleLoginFinished {
                    seq,
                    group_id: gid,
                    ok: false,
                    cancelled: was_cancelled,
                    email: String::new(),
                    message: err,
                });
                return;
            }
        };
        if cancel.load(Ordering::SeqCst) {
            let _ = tx.send(UiEvent::GoogleLoginFinished {
                seq,
                group_id: gid,
                ok: false,
                cancelled: true,
                email: String::new(),
                message: String::new(),
            });
            return;
        }
        let _ = tx.send(UiEvent::GoogleLoginExchanging { seq });
        let res = client.login_google_super_admin(&token).await;
        if cancel.load(Ordering::SeqCst) {
            if res.status {
                let _ = client.logout_admin().await;
            }
            let _ = tx.send(UiEvent::GoogleLoginFinished {
                seq,
                group_id: gid,
                ok: false,
                cancelled: true,
                email: String::new(),
                message: String::new(),
            });
            return;
        }
        let email = client.admin_email();
        let _ = tx.send(UiEvent::GoogleLoginFinished {
            seq,
            group_id: gid,
            ok: res.status,
            cancelled: false,
            email,
            message: res.message,
        });
    });
}

#[cfg(target_os = "android")]
pub fn handle_request_google_login(_ctrl: &SharedController, ui: &AppWindow) {
    ui.set_login_error(
        "Login Google Super Admin saat ini tersedia melalui aplikasi desktop Finkas.".into(),
    );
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
    let (gid, epoch_val, rt, client, tx) = {
        let mut c = ctrl.borrow_mut();
        if c.active_group_id.is_empty() {
            return;
        }
        // Only animate inline LiquidSaveButton when full-stage VerifiedMedallionOverlay is not active
        if c.medallion_stage == 0 {
            c.save_btn.trigger(false);
        } else {
            c.save_btn = LiquidSaveMachine::default();
        }
        (
            c.active_group_id.clone(),
            c.group_epoch.load(Ordering::SeqCst),
            c.rt.clone(),
            c.client.clone(),
            c.tx.clone(),
        )
    };
    rt.spawn(async move {
        let delivery = deliver_mutation(&client, &gid, payload).await;
        let _ = tx.send(UiEvent::MutationDelivered {
            group_id: gid,
            epoch_val,
            success_title,
            medallion_tone,
            is_edit,
            delivery,
        });
    });
}

pub fn handle_submit_composer(ctrl: &SharedController, ui: &AppWindow) {
    if !ctrl.borrow().is_effective_admin() {
        return;
    }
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
        if let Err(msg) = validate_bulk_transaction_count(ids.len()) {
            ui.set_form_error(msg.into());
            return;
        }
        let count = ids.len();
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
        let amt_text = format!("+ {}", format_rupiah(nominal.saturating_mul(count as i64)));
        let sub_text = format!("{count} anggota · {bulan} {tahun}");
        let detail = format!("{amt_text}\n{sub_text}");
        {
            let mut c = ctrl.borrow_mut();
            let gid = c.active_group_id.clone();
            let epoch_val = c.group_epoch.load(Ordering::SeqCst);
            c.pending_confirm = PendingConfirm::SubmitMutation(ConfirmedMutationPlan {
                group_id: gid,
                epoch_val,
                payload,
                success_title: "Iuran Massal Tercatat",
                medallion_tone: 0,
                medallion_saving_label: "Mencatat Iuran…",
                medallion_amount: amt_text,
                medallion_sub: sub_text,
                is_edit: false,
                clear_bulk_on_save: true,
            });
        }
        open_confirm_dialog(
            ui,
            0,
            "Konfirmasi Catat Iuran Massal",
            &format!("Catat pembayaran iuran untuk {count} anggota terpilih ke buku kas?"),
            &detail,
            "Ya, Catat",
        );
    } else {
        let cat_id = ui.get_form_selected_cat_id().to_string();
        let mem_id = ui.get_form_selected_member_id().to_string();
        let form = json!({
            "tipeArus": if is_income { "Masuk" } else { "Keluar" },
            "idKategori": cat_id,
            "idAnggota": if is_income && !mem_id.is_empty() { mem_id.clone() } else { "-".to_owned() },
            "bulanIuran": if is_income { bulan.clone() } else { "-".to_owned() },
            "tahunIuran": if is_income { tahun.clone() } else { "-".to_owned() },
            "nominal": nominal,
            "keterangan": ket.clone(),
        });
        let payload = build_add_transaction(form);
        let (saving_lbl, success_title, medallion_tone, amt_text, sub_text, confirm_title, confirm_msg) = {
            let c = ctrl.borrow();
            let cat_name = c
                .ledger
                .kategori
                .iter()
                .find(|k| k.id_kategori == cat_id)
                .map(|k| k.nama_kategori.as_str())
                .unwrap_or("");
            if is_income {
                let saving_lbl = if !mem_id.is_empty() {
                    "Mencatat Iuran…"
                } else {
                    "Mencatat Pemasukan…"
                };
                let amt_text = format!("+ {}", format_rupiah(nominal));
                let sub_text = if !mem_id.is_empty() {
                    let mem_name = c
                        .ledger
                        .anggota
                        .iter()
                        .find(|a| a.id_anggota == mem_id)
                        .map(|a| a.nama_anggota.as_str())
                        .unwrap_or("");
                    if !mem_name.is_empty() {
                        format!("{mem_name} · {bulan} {tahun}")
                    } else {
                        format!("{bulan} {tahun}")
                    }
                } else if !cat_name.is_empty() {
                    format!("{cat_name} · {bulan} {tahun}")
                } else if !ket.trim().is_empty() {
                    format!("{} · {bulan} {tahun}", ket.trim())
                } else {
                    format!("{bulan} {tahun}")
                };
                (
                    saving_lbl,
                    "Pemasukan Tercatat",
                    0,
                    amt_text,
                    sub_text,
                    "Konfirmasi Catat Pemasukan",
                    "Simpan transaksi pemasukan ini ke buku kas grup aktif?",
                )
            } else {
                let amt_text = format!("− {}", format_rupiah(nominal));
                let sub_text = if !cat_name.is_empty() {
                    cat_name.to_owned()
                } else if !ket.trim().is_empty() {
                    ket.trim().to_owned()
                } else {
                    "Pengeluaran kas".to_owned()
                };
                (
                    "Mencatat Pengeluaran…",
                    "Pengeluaran Tercatat",
                    1,
                    amt_text,
                    sub_text,
                    "Konfirmasi Catat Pengeluaran",
                    "Simpan transaksi pengeluaran ini ke buku kas grup aktif?",
                )
            }
        };
        let detail = format!("{amt_text}\n{sub_text}");
        {
            let mut c = ctrl.borrow_mut();
            let gid = c.active_group_id.clone();
            let epoch_val = c.group_epoch.load(Ordering::SeqCst);
            c.pending_confirm = PendingConfirm::SubmitMutation(ConfirmedMutationPlan {
                group_id: gid,
                epoch_val,
                payload,
                success_title,
                medallion_tone,
                medallion_saving_label: saving_lbl,
                medallion_amount: amt_text,
                medallion_sub: sub_text,
                is_edit: false,
                clear_bulk_on_save: false,
            });
        }
        open_confirm_dialog(ui, 0, confirm_title, confirm_msg, &detail, "Ya, Simpan");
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
    let is_income = trx.tipe_arus == "Masuk";
    let (_, cur_m) = wib_billing_period(Utc::now());
    let bulan_idx = if trx.bulan_iuran.is_empty() || trx.bulan_iuran == "-" {
        cur_m.min(11)
    } else {
        NAMA_BULAN
            .iter()
            .position(|b| b.eq_ignore_ascii_case(trx.bulan_iuran.trim()))
            .unwrap_or(cur_m.min(11))
    };
    let bulan = NAMA_BULAN[bulan_idx].to_owned();
    let tahun = if trx.tahun_iuran.is_empty() || trx.tahun_iuran == "-" {
        ctrl.borrow().dues_year.to_string()
    } else {
        trx.tahun_iuran.clone()
    };
    let tanggal = extract_wib_ymd(&trx.timestamp);
    {
        let mut c = ctrl.borrow_mut();
        c.editing_trx_id = trx.id_transaksi.clone();
        c.reopen_modal_on_error = 0;
        c.sync_composer_category_options(ui, is_income, false);
    }
    ui.set_composer_is_edit(true);
    ui.set_composer_active_tab(1);
    ui.set_composer_step(1);
    ui.set_composer_edit_origin_id(trx.id_transaksi.clone().into());
    ui.set_form_is_bulk(false);
    ui.set_form_is_income(is_income);
    ui.set_form_nominal(trx.nominal.to_string().into());
    ui.set_form_keterangan(trx.keterangan.into());
    ui.set_form_bulan(bulan.into());
    ui.set_form_bulan_index(bulan_idx as i32);
    ui.set_form_tahun(tahun.into());
    ui.set_form_tanggal(tanggal.into());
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
    {
        let c = ctrl.borrow();
        c.sync_composer_category_options(ui, is_income, true);
        c.refresh_composer_ui(ui);
    }
    ui.set_composer_modal_open(true);
}

pub fn handle_submit_edit(ctrl: &SharedController, ui: &AppWindow) {
    if !ctrl.borrow().is_effective_admin() {
        return;
    }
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
    let raw_cat_id = ui.get_form_selected_cat_id().to_string();
    let cat_id = {
        let c = ctrl.borrow();
        let want = if is_income { "Masuk" } else { "Keluar" };
        if !raw_cat_id.is_empty()
            && c.ledger
                .kategori
                .iter()
                .any(|k| k.id_kategori == raw_cat_id && k.tipe.eq_ignore_ascii_case(want))
        {
            raw_cat_id
        } else if let Some(first) = c
            .ledger
            .kategori
            .iter()
            .find(|k| k.tipe.eq_ignore_ascii_case(want))
        {
            first.id_kategori.clone()
        } else {
            ui.set_form_error("Pilih atau buat kategori untuk arus transaksi ini terlebih dahulu.".into());
            return;
        }
    };
    let mem_id = ui.get_form_selected_member_id().to_string();
    let form = json!({
        "tipeArus": if is_income { "Masuk" } else { "Keluar" },
        "idKategori": cat_id,
        "idAnggota": if is_income && !mem_id.is_empty() { mem_id.clone() } else { "-".to_owned() },
        "bulanIuran": if is_income && !mem_id.is_empty() { ui.get_form_bulan().to_string() } else { "-".to_owned() },
        "tahunIuran": if is_income && !mem_id.is_empty() { ui.get_form_tahun().to_string() } else { "-".to_owned() },
        "nominal": nominal,
        "keterangan": ui.get_form_keterangan().to_string(),
    });
    let payload = build_edit_transaction(&edit_id, form);
    let amt_text = if is_income {
        format!("+ {}", format_rupiah(nominal))
    } else {
        format!("− {}", format_rupiah(nominal))
    };
    let sub_text = {
        let c = ctrl.borrow();
        let cat_name = c
            .ledger
            .kategori
            .iter()
            .find(|k| k.id_kategori == cat_id)
            .map(|k| k.nama_kategori.as_str())
            .unwrap_or("");
        if !cat_name.is_empty() {
            format!("{edit_id} · {cat_name}")
        } else {
            edit_id.clone()
        }
    };
    let detail = format!("{amt_text}\n{sub_text}");
    {
        let mut c = ctrl.borrow_mut();
        let gid = c.active_group_id.clone();
        let epoch_val = c.group_epoch.load(Ordering::SeqCst);
        c.pending_confirm = PendingConfirm::SubmitMutation(ConfirmedMutationPlan {
            group_id: gid,
            epoch_val,
            payload,
            success_title: "Transaksi Diperbarui",
            medallion_tone: if is_income { 0 } else { 1 },
            medallion_saving_label: "Memperbarui Transaksi…",
            medallion_amount: amt_text,
            medallion_sub: sub_text,
            is_edit: true,
            clear_bulk_on_save: false,
        });
    }
    open_confirm_dialog(
        ui,
        0,
        "Konfirmasi Ubah Transaksi",
        "Simpan perubahan transaksi ini ke buku kas grup aktif?",
        &detail,
        "Ya, Perbarui",
    );
}

pub fn handle_request_delete(ctrl: &SharedController, ui: &AppWindow) {
    let (id, detail) = {
        let mut c = ctrl.borrow_mut();
        if !c.is_effective_admin() {
            return;
        }
        if c.selected_trx_id.is_empty() {
            return;
        }
        let id = c.selected_trx_id.clone();
        let gid = c.active_group_id.clone();
        let epoch_val = c.group_epoch.load(Ordering::SeqCst);
        let detail = c
            .ledger
            .transaksi
            .iter()
            .find(|t| t.id_transaksi == id)
            .map(|t| {
                let amt = if t.tipe_arus == "Masuk" {
                    format!("+ {}", format_rupiah(t.nominal))
                } else {
                    format!("− {}", format_rupiah(t.nominal))
                };
                if !t.keterangan.trim().is_empty() {
                    format!("{id} · {amt}\n{}", t.keterangan.trim())
                } else {
                    format!("{id} · {amt}")
                }
            })
            .unwrap_or_else(|| id.clone());
        c.pending_delete_trx_id = id.clone();
        c.pending_confirm = PendingConfirm::DeleteTransaction {
            group_id: gid,
            epoch_val,
            id: id.clone(),
        };
        (id, detail)
    };
    open_confirm_dialog(
        ui,
        2,
        "Hapus Transaksi",
        &format!("Transaksi {id} akan dihapus secara permanen dari buku kas."),
        &detail,
        "Hapus",
    );
}

pub fn handle_history_bulk_delete_requested(ctrl: &SharedController, ui: &AppWindow) {
    let count = {
        let mut c = ctrl.borrow_mut();
        if !c.is_effective_admin() {
            c.push_toast(
                ui,
                3,
                "Akses ditolak",
                "Hanya admin grup yang berwenang menghapus transaksi.",
                "",
            );
            return;
        }
        if c.history_bulk_deleting {
            return;
        }
        let ids = c.history_bulk_selection.ids_sorted();
        if ids.is_empty() {
            return;
        }
        if let Err(msg) = validate_bulk_transaction_count(ids.len()) {
            c.push_toast(ui, 3, "Batas hapus massal", &msg, "");
            return;
        }
        let count = ids.len();
        let gid = c.active_group_id.clone();
        let epoch_val = c.group_epoch.load(Ordering::SeqCst);
        c.pending_confirm = PendingConfirm::BulkDeleteTransactions {
            group_id: gid,
            epoch_val,
            ids,
        };
        count
    };
    open_confirm_dialog(
        ui,
        2,
        &format!("Hapus {count} Transaksi?"),
        &format!(
            "Tindakan ini akan menghapus permanen {count} transaksi terpilih dari buku kas. Tidak dapat dibatalkan."
        ),
        &format!("{count} transaksi terpilih"),
        &format!("Ya, Hapus {count} Transaksi"),
    );
}

pub fn spawn_bulk_delete_transactions(ctrl: &SharedController, ids: Vec<String>) {
    let (gid, epoch, epoch_val, rt, client, tx) = {
        let mut c = ctrl.borrow_mut();
        if !c.is_effective_admin() {
            c.history_bulk_deleting = false;
            return;
        }
        let gid = c.active_group_id.clone();
        if gid.is_empty() || ids.is_empty() {
            c.history_bulk_deleting = false;
            return;
        }
        c.history_bulk_deleting = true;
        let epoch = c.group_epoch.clone();
        let epoch_val = epoch.load(Ordering::SeqCst);
        (gid, epoch, epoch_val, c.rt.clone(), c.client.clone(), c.tx.clone())
    };
    rt.spawn(async move {
        let mut deleted_ids = Vec::new();
        let mut offline_count = 0usize;
        let mut failed_count = 0usize;
        for id in ids {
            if epoch.load(Ordering::SeqCst) != epoch_val {
                break;
            }
            let payload = build_delete_transaction(&id);
            match deliver_mutation(&client, &gid, payload).await {
                Ok(d) if d.queued => {
                    offline_count += 1;
                    deleted_ids.push(id);
                }
                Ok(d) if d.delivered => {
                    let ok = d
                        .response
                        .as_ref()
                        .and_then(|v| v["status"].as_bool())
                        .unwrap_or(false);
                    if ok {
                        deleted_ids.push(id);
                    } else {
                        failed_count += 1;
                    }
                }
                _ => {
                    failed_count += 1;
                }
            }
        }
        let _ = tx.send(UiEvent::BulkTransactionsDeleted {
            group_id: gid,
            epoch_val,
            deleted_ids,
            offline_count,
            failed_count,
        });
    });
}

pub fn handle_confirm_accepted(ctrl: &SharedController, ui: &AppWindow) {
    ui.set_confirm_open(false);
    let (action, check_res) = {
        let mut c = ctrl.borrow_mut();
        c.pending_delete_trx_id.clear();
        let action = std::mem::replace(&mut c.pending_confirm, PendingConfirm::None);
        let check_res = confirm_plan_is_valid(
            &action,
            c.client.is_admin_session(),
            c.is_effective_admin(),
            c.client.is_super_admin(),
            &c.active_group_id,
            c.group_epoch.load(Ordering::SeqCst),
        );
        (action, check_res)
    };
    if let Err(err) = check_res {
        let mut c = ctrl.borrow_mut();
        match err {
            ConfirmAuthError::StaleGroup => {
                c.push_toast(
                    ui,
                    2,
                    "Konfirmasi kedaluwarsa",
                    "Grup aktif telah berubah. Silakan ulangi tindakan.",
                    "",
                );
            }
            ConfirmAuthError::NotAdminSession
            | ConfirmAuthError::NotEffectiveAdmin
            | ConfirmAuthError::NotSuperAdmin => {
                c.push_toast(
                    ui,
                    3,
                    "Akses ditolak",
                    "Sesi atau hak akses tidak mencukupi untuk tindakan ini.",
                    "",
                );
            }
        }
        return;
    }
    match action {
        PendingConfirm::None => {}
        PendingConfirm::AdminLogin {
            email, password, ..
        } => {
            spawn_admin_login(ctrl, ui, email, password);
        }
        PendingConfirm::Logout { .. } => {
            spawn_logout(ctrl);
        }
        PendingConfirm::SubmitMutation(plan) => {
            {
                let mut c = ctrl.borrow_mut();
                if plan.clear_bulk_on_save {
                    c.pending_clear_bulk_on_save = true;
                }
                c.reopen_modal_on_error = if ui.get_composer_modal_open() {
                    1
                } else if ui.get_quickpay_open() {
                    2
                } else {
                    0
                };
                // Dismiss modal cleanly before launching VerifiedMedallionOverlay so zero
                // modal text or competing save-button states peek out behind the medallion.
                ui.set_composer_modal_open(false);
                ui.set_quickpay_open(false);
                ui.set_liquid_save_state(0);
                if !c.active_group_id.is_empty() {
                    c.start_medallion(
                        ui,
                        plan.medallion_tone,
                        plan.medallion_saving_label,
                        &plan.medallion_amount,
                        &plan.medallion_sub,
                    );
                }
            }
            spawn_deliver_mutation(
                ctrl,
                plan.payload,
                plan.success_title,
                plan.medallion_tone,
                plan.is_edit,
            );
        }
        PendingConfirm::DeleteQueueItem { id, .. } => {
            execute_queue_delete_item(ctrl, ui, id);
        }
        PendingConfirm::DeleteAttachment { trx_id, .. } => {
            spawn_delete_attachment_for(ctrl, trx_id);
        }
        PendingConfirm::DeleteTransaction { id: del_id, .. } => {
            if !del_id.is_empty() {
                {
                    let mut c = ctrl.borrow_mut();
                    if !c.active_group_id.is_empty() {
                        let (amt_str, sub_str) = c
                            .ledger
                            .transaksi
                            .iter()
                            .find(|t| t.id_transaksi == del_id)
                            .map(|t| {
                                let amt = if t.tipe_arus == "Masuk" {
                                    format!("+ {}", format_rupiah(t.nominal))
                                } else {
                                    format!("− {}", format_rupiah(t.nominal))
                                };
                                let sub = if !t.keterangan.trim().is_empty() {
                                    t.keterangan.trim().to_owned()
                                } else {
                                    del_id.clone()
                                };
                                (amt, sub)
                            })
                            .unwrap_or_else(|| (String::new(), del_id.clone()));
                        c.start_medallion(ui, 2, "Menghapus Transaksi…", &amt_str, &sub_str);
                    }
                }
                let payload = build_delete_transaction(&del_id);
                spawn_deliver_mutation(ctrl, payload, "Data Dihapus", 2, false);
            }
        }
        PendingConfirm::BulkDeleteTransactions { ids, .. } => {
            if !ids.is_empty() {
                let count = ids.len();
                {
                    let mut c = ctrl.borrow_mut();
                    if !c.active_group_id.is_empty() {
                        c.start_medallion(
                            ui,
                            2,
                            "Menghapus Transaksi…",
                            &format!("{count} transaksi"),
                            "Hapus massal riwayat",
                        );
                    }
                }
                spawn_bulk_delete_transactions(ctrl, ids);
            }
        }
        PendingConfirm::DeleteMember { id, .. } => {
            {
                let mut c = ctrl.borrow_mut();
                if !c.active_group_id.is_empty() {
                    let sub = c
                        .ledger
                        .anggota
                        .iter()
                        .find(|a| a.id_anggota == id)
                        .map(|a| a.nama_anggota.clone())
                        .unwrap_or_else(|| id.clone());
                    c.start_medallion(ui, 2, "Menghapus Anggota…", "", &sub);
                }
            }
            let payload = build_delete_member_dual_id(&id);
            spawn_deliver_mutation(ctrl, payload, "Anggota Dihapus", 2, false);
        }
        PendingConfirm::DeleteCategory { id, .. } => {
            {
                let mut c = ctrl.borrow_mut();
                if !c.active_group_id.is_empty() {
                    let sub = c
                        .ledger
                        .kategori
                        .iter()
                        .find(|k| k.id_kategori == id)
                        .map(|k| k.nama_kategori.clone())
                        .unwrap_or_else(|| id.clone());
                    c.start_medallion(ui, 2, "Menghapus Kategori…", "", &sub);
                }
            }
            let payload = build_delete_category_dual_id(&id);
            spawn_deliver_mutation(ctrl, payload, "Kategori Dihapus", 2, false);
        }
        PendingConfirm::DeleteGroup { id, name } => {
            ctrl.borrow_mut()
                .start_medallion(ui, 2, "Menghapus Grup…", "", &name);
            spawn_group_admin_remove(ctrl, id);
        }
        PendingConfirm::RevokeSuperAdmin { email } => {
            spawn_remove_super_admin(ctrl, email);
        }
        PendingConfirm::RestoreSnapshotStep1 {
            group_id,
            epoch_val,
            snap,
        } => {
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
                let detail = if snap.is_cross_group {
                    format!("Sumber: {} → Target: {}", snap.source_group_id, group_id)
                } else {
                    format!("Target grup: {group_id}")
                };
                ctrl.borrow_mut().pending_confirm = PendingConfirm::RestoreSnapshotStep2 {
                    group_id,
                    epoch_val,
                    snap,
                };
                open_confirm_dialog(
                    ui,
                    2,
                    "Konfirmasi Kedua (Lintas Grup)",
                    &format!(
                        "{reason} Lanjutkan menimpa seluruh data grup aktif? Tindakan ini tidak dapat dibatalkan."
                    ),
                    &detail,
                    "Ya, Timpa Sekarang",
                );
            } else {
                spawn_restore_snapshot(ctrl, ui, snap, false);
            }
        }
        PendingConfirm::RestoreSnapshotStep2 { snap, .. } => {
            spawn_restore_snapshot(ctrl, ui, snap, true);
        }
    }
}

pub fn spawn_upload_attachment(ctrl: &SharedController, ui: &AppWindow) {
    let (gid, epoch_val, trx_id, rt, client, tx) = {
        let c = ctrl.borrow();
        (
            c.active_group_id.clone(),
            c.group_epoch.load(Ordering::SeqCst),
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
        let _ = tx.send(UiEvent::AttachmentUploaded {
            group_id: gid,
            epoch_val,
            res,
        });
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

pub fn handle_request_delete_attachment(ctrl: &SharedController, ui: &AppWindow) {
    let (trx_id, att_name) = {
        let mut c = ctrl.borrow_mut();
        if !c.is_effective_admin() {
            return;
        }
        let gid = c.active_group_id.clone();
        let trx_id = c.selected_trx_id.clone();
        if gid.is_empty() || trx_id.is_empty() {
            return;
        }
        let epoch_val = c.group_epoch.load(Ordering::SeqCst);
        let att_name = ui.get_rec_attachment_name().to_string();
        c.pending_confirm = PendingConfirm::DeleteAttachment {
            group_id: gid,
            epoch_val,
            trx_id: trx_id.clone(),
        };
        (trx_id, att_name)
    };
    let detail = if att_name.is_empty() {
        format!("Transaksi: {trx_id}")
    } else {
        format!("{att_name}\nTransaksi: {trx_id}")
    };
    open_confirm_dialog(
        ui,
        2,
        "Hapus Bukti Lampiran?",
        "Berkas bukti lampiran pada transaksi ini akan dihapus permanen dari server.",
        &detail,
        "Hapus Bukti",
    );
}

pub fn spawn_delete_attachment(ctrl: &SharedController) {
    let trx_id = ctrl.borrow().selected_trx_id.clone();
    spawn_delete_attachment_for(ctrl, trx_id);
}

pub fn spawn_delete_attachment_for(ctrl: &SharedController, trx_id: String) {
    let (gid, epoch_val, rt, client, tx) = {
        let c = ctrl.borrow();
        (
            c.active_group_id.clone(),
            c.group_epoch.load(Ordering::SeqCst),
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
        let _ = tx.send(UiEvent::AttachmentDeleted {
            group_id: gid,
            epoch_val,
            res,
        });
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
        c.sync_toasts();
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
    status_code: i32,
) {
    let is_admin = ctrl.borrow().is_effective_admin();
    let m_idx = month_idx.clamp(0, 11) as usize;
    if is_admin {
        if status_code == 2 || status_code == 3 {
            open_quickpay_modal(ctrl, ui, member_id, Some(m_idx), year);
            return;
        }
        // Look up existing matching transaction if paid; otherwise open QuickPay or Composer.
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
            open_quickpay_modal(ctrl, ui, member_id, Some(m_idx), year);
        }
    } else {
        ui.set_inspector_open(true);
        ui.set_inspector_mode("member".into());
        ctrl.borrow_mut().populate_member_inspector(ui, member_id);
    }
}

fn parse_nominal_digits(raw: &str) -> i64 {
    raw.chars()
        .filter(|c| c.is_ascii_digit())
        .collect::<String>()
        .parse()
        .unwrap_or(0)
}

fn today_wib_ymd() -> String {
    let wib = chrono::FixedOffset::east_opt(7 * 3600).expect("valid UTC+7");
    Utc::now().with_timezone(&wib).format("%Y-%m-%d").to_string()
}

fn extract_wib_ymd(raw_ts: &str) -> String {
    let trimmed = raw_ts.trim();
    if trimmed.is_empty() {
        return today_wib_ymd();
    }
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(trimmed) {
        let wib = chrono::FixedOffset::east_opt(7 * 3600).expect("valid UTC+7");
        return dt.with_timezone(&wib).format("%Y-%m-%d").to_string();
    }
    if trimmed.len() >= 10 && trimmed.as_bytes()[4] == b'-' && trimmed.as_bytes()[7] == b'-' {
        return trimmed[..10].to_owned();
    }
    today_wib_ymd()
}

pub fn open_composer_modal_tab(
    ctrl: &SharedController,
    ui: &AppWindow,
    tab: i32,
    is_income: bool,
    preselect_bulk: bool,
    member_id: &str,
    month_idx: Option<usize>,
    year: Option<i32>,
) {
    let (cat_id, bulan_idx, tahun, ket) = {
        let mut c = ctrl.borrow_mut();
        c.editing_trx_id.clear();
        c.composer_member_search.clear();
        c.composer_selected_members.clear();
        c.pending_clear_bulk_on_save = false;
        c.reopen_modal_on_error = 0;

        if preselect_bulk {
            for id in c.bulk_selection.ids_sorted() {
                c.composer_selected_members.insert(id);
            }
            c.pending_clear_bulk_on_save = !c.composer_selected_members.is_empty();
        } else if tab == 0 && !member_id.is_empty() {
            c.composer_selected_members.insert(member_id.to_owned());
        }

        let cat_id = if tab == 0 || is_income {
            find_default_dues_category_id(&c.ledger.kategori)
        } else {
            c.ledger
                .kategori
                .iter()
                .find(|k| k.tipe.eq_ignore_ascii_case("Keluar"))
                .map(|k| k.id_kategori.clone())
                .unwrap_or_default()
        };
        let (_, cur_m) = wib_billing_period(Utc::now());
        let m_idx = month_idx.unwrap_or(cur_m).min(11);
        let y = year.unwrap_or(c.dues_year);
        let bulan = NAMA_BULAN[m_idx];
        let ket = if tab == 0 {
            format!("Iuran {bulan} {y}")
        } else {
            String::new()
        };
        (cat_id, m_idx, y.to_string(), ket)
    };
    let eff_income = if tab == 0 { true } else { is_income };
    ui.set_composer_is_edit(false);
    ui.set_composer_active_tab(tab.clamp(0, 1));
    ui.set_composer_step(1);
    ui.set_composer_edit_origin_id("".into());
    ui.set_composer_member_search("".into());
    ui.set_form_is_bulk(tab == 0 && preselect_bulk);
    ui.set_form_is_income(eff_income);
    let default_fee = ctrl.borrow().ledger.effective_monthly_fee();
    ui.set_form_nominal(default_fee.to_string().into());
    ui.set_form_keterangan(ket.into());
    ui.set_form_bulan(NAMA_BULAN[bulan_idx].into());
    ui.set_form_bulan_index(bulan_idx as i32);
    ui.set_form_tahun(tahun.into());
    ui.set_form_tanggal(today_wib_ymd().into());
    ui.set_form_selected_cat_id(cat_id.into());
    ui.set_form_selected_member_id(member_id.into());
    ui.set_form_error("".into());
    {
        let c = ctrl.borrow();
        c.sync_composer_category_options(ui, eff_income, true);
        c.refresh_composer_ui(ui);
    }
    ui.set_composer_modal_open(true);
}

pub fn open_composer_for_single(
    ctrl: &SharedController,
    ui: &AppWindow,
    is_income: bool,
    member_id: &str,
    month_idx: Option<usize>,
    year: Option<i32>,
) {
    let tab = if is_income && !member_id.is_empty() { 0 } else { 1 };
    open_composer_modal_tab(ctrl, ui, tab, is_income, false, member_id, month_idx, year);
}

pub fn open_composer_for_bulk(ctrl: &SharedController, ui: &AppWindow) {
    let count = ctrl.borrow().bulk_selection.len();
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
    open_composer_modal_tab(ctrl, ui, 0, true, true, "", None, None);
}

pub fn open_quickpay_modal(
    ctrl: &SharedController,
    ui: &AppWindow,
    member_id: &str,
    initial_month: Option<usize>,
    year: i32,
) {
    let (member_name, arrears_raw, months) = {
        let c = ctrl.borrow();
        let name = c
            .ledger
            .anggota
            .iter()
            .find(|a| a.id_anggota == member_id)
            .map(|a| a.nama_anggota.clone())
            .unwrap_or_else(|| member_id.to_owned());
        let now = Utc::now();
        let months = build_quickpay_months(&c.ledger, member_id, year, initial_month, now);
        let arrears_raw = member_summary_payload(&c.ledger, member_id, year, now)
            .map(|(_, _, _, _, arr, _)| arr)
            .unwrap_or_else(|| "Rp 0".to_owned());
        (name, arrears_raw, months)
    };
    if months.is_empty() {
        ctrl.borrow_mut().push_toast(
            ui,
            1,
            "Semua bulan lunas",
            &format!("Tidak ada tagihan tersisa untuk {member_name} di tahun {year}."),
            "",
        );
        return;
    }
    let initials = member_initials(&member_name);
    {
        let mut c = ctrl.borrow_mut();
        c.reopen_modal_on_error = 0;
        c.quickpay_member_id = member_id.to_owned();
        c.quickpay_year = year;
        c.quickpay_months = months;
        ui.set_quickpay_member_id(member_id.into());
        ui.set_quickpay_member_name(member_name.into());
        ui.set_quickpay_member_initials(initials.into());
        ui.set_quickpay_arrears_text(arrears_raw.into());
        ui.set_quickpay_year(year);
        ui.set_quickpay_tanggal(today_wib_ymd().into());
        ui.set_quickpay_note("".into());
        ui.set_quickpay_error("".into());
        c.refresh_quickpay_ui(ui, true);
    }
    ui.set_quickpay_open(true);
}

pub fn format_selected_names_summary(names: &[String], max_shown: usize) -> String {
    if names.is_empty() {
        return "-".to_owned();
    }
    let limit = max_shown.max(1);
    if names.len() <= limit {
        names.join(", ")
    } else {
        let shown = names[..limit].join(", ");
        format!("{shown} + {} lainnya", names.len() - limit)
    }
}

pub fn handle_composer_tab_changed(ctrl: &SharedController, ui: &AppWindow, tab: i32) {
    ui.set_composer_active_tab(tab.clamp(0, 1));
    ui.set_composer_step(1);
    ui.set_form_error("".into());
    let is_inc = if tab == 0 {
        ui.set_form_is_income(true);
        true
    } else {
        ui.get_form_is_income()
    };
    let c = ctrl.borrow();
    c.sync_composer_category_options(ui, is_inc, true);
    c.refresh_composer_ui(ui);
}

pub fn handle_composer_step_changed(ctrl: &SharedController, ui: &AppWindow, step: i32) {
    ui.set_composer_step(step.clamp(1, 3));
    ui.set_form_error("".into());
    ctrl.borrow().sync_composer_review_summary(ui);
}

pub fn handle_composer_step_next(ctrl: &SharedController, ui: &AppWindow) {
    let step = ui.get_composer_step().clamp(1, 3);
    if step >= 3 {
        return;
    }
    let is_edit = ui.get_composer_is_edit();
    let tab = ui.get_composer_active_tab();
    let now = Utc::now();

    if !is_edit && tab == 0 {
        if step == 1 {
            let nominal = parse_nominal_digits(&ui.get_form_nominal().to_string());
            if nominal <= 0 {
                ui.set_form_error("Masukkan nominal lebih dari 0.".into());
                return;
            }
            let tahun_raw = ui.get_form_tahun().to_string();
            let tahun_trim = tahun_raw.trim();
            if !tahun_trim.is_empty() {
                match tahun_trim.parse::<i32>() {
                    Ok(y) if (2000..=2100).contains(&y) => {}
                    _ => {
                        ui.set_form_error("Tahun iuran harus di antara 2000–2100.".into());
                        return;
                    }
                }
            }
            let tanggal_raw = ui.get_form_tanggal().to_string();
            if !tanggal_raw.trim().is_empty() && parse_wib_date_to_iso(&tanggal_raw, now).is_none()
            {
                ui.set_form_error("Format tanggal harus YYYY-MM-DD.".into());
                return;
            }
            ui.set_form_error("".into());
            ui.set_composer_step(2);
            ctrl.borrow().refresh_composer_ui(ui);
        } else if step == 2 {
            let count = ctrl.borrow().composer_selected_members.len();
            if count == 0 {
                ui.set_form_error("Pilih minimal 1 anggota terlebih dahulu.".into());
                return;
            }
            if let Err(msg) = validate_bulk_transaction_count(count) {
                ui.set_form_error(msg.into());
                return;
            }
            ui.set_form_error("".into());
            ui.set_composer_step(3);
            ctrl.borrow().sync_composer_review_summary(ui);
        }
    } else if !is_edit && tab == 1 {
        if step == 1 {
            let is_inc = ui.get_form_is_income();
            let cat_id = ui.get_form_selected_cat_id().to_string();
            let need_sync = {
                let c = ctrl.borrow();
                let want = if is_inc { "Masuk" } else { "Keluar" };
                let matches_flow = !cat_id.is_empty()
                    && c.ledger
                        .kategori
                        .iter()
                        .any(|k| k.id_kategori == cat_id && k.tipe.eq_ignore_ascii_case(want));
                let exists_for_flow = c
                    .ledger
                    .kategori
                    .iter()
                    .any(|k| k.tipe.eq_ignore_ascii_case(want));
                exists_for_flow && !matches_flow
            };
            if need_sync {
                let c = ctrl.borrow();
                c.sync_composer_category_options(ui, is_inc, true);
            }
            ui.set_form_error("".into());
            ui.set_composer_step(2);
            ctrl.borrow().sync_composer_review_summary(ui);
        } else if step == 2 {
            let nominal = parse_nominal_digits(&ui.get_form_nominal().to_string());
            if nominal <= 0 {
                ui.set_form_error("Masukkan nominal lebih dari 0.".into());
                return;
            }
            let tanggal_raw = ui.get_form_tanggal().to_string();
            if !tanggal_raw.trim().is_empty() && parse_wib_date_to_iso(&tanggal_raw, now).is_none()
            {
                ui.set_form_error("Format tanggal harus YYYY-MM-DD.".into());
                return;
            }
            ui.set_form_error("".into());
            ui.set_composer_step(3);
            ctrl.borrow().sync_composer_review_summary(ui);
        }
    } else if step == 1 {
        let nominal = parse_nominal_digits(&ui.get_form_nominal().to_string());
        if nominal <= 0 {
            ui.set_form_error("Masukkan nominal lebih dari 0.".into());
            return;
        }
        ui.set_form_error("".into());
        ui.set_composer_step(2);
        ctrl.borrow().sync_composer_review_summary(ui);
    } else if step == 2 {
        let tanggal_raw = ui.get_form_tanggal().to_string();
        if !tanggal_raw.trim().is_empty() && parse_wib_date_to_iso(&tanggal_raw, now).is_none() {
            ui.set_form_error("Format tanggal harus YYYY-MM-DD.".into());
            return;
        }
        ui.set_form_error("".into());
        ui.set_composer_step(3);
        ctrl.borrow().sync_composer_review_summary(ui);
    }
}

pub fn handle_composer_nominal_changed(ctrl: &SharedController, ui: &AppWindow) {
    ui.set_form_error("".into());
    ctrl.borrow().sync_composer_review_summary(ui);
}

pub fn handle_composer_option_changed(ctrl: &SharedController, ui: &AppWindow) {
    ctrl.borrow().sync_composer_review_summary(ui);
}

pub fn handle_quickpay_nominal_changed(ctrl: &SharedController, ui: &AppWindow) {
    ui.set_quickpay_error("".into());
    let sel_count = ctrl
        .borrow()
        .quickpay_months
        .iter()
        .filter(|m| m.selected)
        .count();
    if sel_count <= 1 {
        let nominal = parse_nominal_digits(&ui.get_quickpay_nominal().to_string());
        ui.set_quickpay_total_text(format_rupiah(nominal).into());
    }
}

pub fn handle_composer_toggle_member(ctrl: &SharedController, ui: &AppWindow, id: &str) {
    let mut c = ctrl.borrow_mut();
    if c.composer_selected_members.contains(id) {
        c.composer_selected_members.remove(id);
    } else {
        c.composer_selected_members.insert(id.to_owned());
    }
    c.refresh_composer_ui(ui);
}

pub fn handle_composer_select_overdue(ctrl: &SharedController, ui: &AppWindow) {
    let mut c = ctrl.borrow_mut();
    let year = ui
        .get_form_tahun()
        .to_string()
        .trim()
        .parse::<i32>()
        .ok()
        .filter(|y| (2000..=2100).contains(y))
        .unwrap_or(c.dues_year);
    let items = build_composer_members(&c.ledger, year, "", &c.composer_selected_members, Utc::now());
    c.composer_selected_members.clear();
    for m in items {
        if m.arrears_raw > 0 {
            c.composer_selected_members.insert(m.id);
        }
    }
    c.refresh_composer_ui(ui);
}

pub fn handle_composer_select_all(ctrl: &SharedController, ui: &AppWindow) {
    let mut c = ctrl.borrow_mut();
    let search = c.composer_member_search.clone();
    let year = ui
        .get_form_tahun()
        .to_string()
        .trim()
        .parse::<i32>()
        .ok()
        .filter(|y| (2000..=2100).contains(y))
        .unwrap_or(c.dues_year);
    let items = build_composer_members(
        &c.ledger,
        year,
        &search,
        &c.composer_selected_members,
        Utc::now(),
    );
    for m in items {
        c.composer_selected_members.insert(m.id);
    }
    c.refresh_composer_ui(ui);
}

pub fn handle_composer_clear_members(ctrl: &SharedController, ui: &AppWindow) {
    let mut c = ctrl.borrow_mut();
    c.composer_selected_members.clear();
    c.refresh_composer_ui(ui);
}

pub fn handle_composer_member_search_changed(
    ctrl: &SharedController,
    ui: &AppWindow,
    query: &str,
) {
    let mut c = ctrl.borrow_mut();
    c.composer_member_search = query.to_owned();
    c.refresh_composer_ui(ui);
}

pub fn handle_composer_flow_changed(ctrl: &SharedController, ui: &AppWindow, is_income: bool) {
    ui.set_form_is_income(is_income);
    ui.set_form_error("".into());
    let c = ctrl.borrow();
    c.sync_composer_category_options(ui, is_income, true);
    c.refresh_composer_ui(ui);
}

pub fn handle_quickpay_toggle_month(ctrl: &SharedController, ui: &AppWindow, month_idx: i32) {
    let mut c = ctrl.borrow_mut();
    if let Some(m) = c
        .quickpay_months
        .iter_mut()
        .find(|m| m.month_index == month_idx)
    {
        m.selected = !m.selected;
    }
    ui.set_quickpay_error("".into());
    c.refresh_quickpay_ui(ui, true);
}

pub fn handle_quickpay_select_all_overdue(ctrl: &SharedController, ui: &AppWindow) {
    let mut c = ctrl.borrow_mut();
    let has_due = c.quickpay_months.iter().any(|m| m.is_due);
    for m in &mut c.quickpay_months {
        m.selected = if has_due { m.is_due } else { true };
    }
    ui.set_quickpay_error("".into());
    c.refresh_quickpay_ui(ui, true);
}

pub fn handle_quickpay_select_single_next(ctrl: &SharedController, ui: &AppWindow) {
    let mut c = ctrl.borrow_mut();
    let first_idx = c
        .quickpay_months
        .iter()
        .position(|m| m.is_due)
        .unwrap_or(0);
    for (i, m) in c.quickpay_months.iter_mut().enumerate() {
        m.selected = i == first_idx;
    }
    ui.set_quickpay_error("".into());
    c.refresh_quickpay_ui(ui, true);
}

pub fn submit_iuran_modal(ctrl: &SharedController, ui: &AppWindow) {
    if !ctrl.borrow().is_effective_admin() {
        return;
    }
    let nominal = parse_nominal_digits(&ui.get_form_nominal().to_string());
    if nominal <= 0 {
        ui.set_form_error("Masukkan nominal lebih dari 0.".into());
        return;
    }
    let tanggal_raw = ui.get_form_tanggal().to_string();
    let now = Utc::now();
    let iso_ts = if tanggal_raw.trim().is_empty() {
        None
    } else {
        match parse_wib_date_to_iso(&tanggal_raw, now) {
            Some(iso) => Some(iso),
            None => {
                ui.set_form_error("Format tanggal harus YYYY-MM-DD.".into());
                return;
            }
        }
    };
    let bulan_idx = ui.get_form_bulan_index().clamp(0, 11) as usize;
    let bulan = NAMA_BULAN[bulan_idx].to_owned();
    let tahun = ui.get_form_tahun().to_string().trim().to_owned();
    let tahun = if tahun.is_empty() {
        ctrl.borrow().dues_year.to_string()
    } else {
        tahun
    };
    let ket_raw = ui.get_form_keterangan().to_string();
    let ket = if ket_raw.trim().is_empty() {
        format!("Iuran {bulan} {tahun}")
    } else {
        ket_raw.trim().to_owned()
    };

    let selected_cat_id = ui.get_form_selected_cat_id().to_string();
    let (ids, cat_id, single_name) = {
        let c = ctrl.borrow();
        let mut ids: Vec<String> = c.composer_selected_members.iter().cloned().collect();
        ids.sort();
        let single_name = if ids.len() == 1 {
            c.ledger
                .anggota
                .iter()
                .find(|a| a.id_anggota == ids[0])
                .map(|a| a.nama_anggota.clone())
                .unwrap_or_default()
        } else {
            String::new()
        };
        let resolved_cat = if !selected_cat_id.is_empty()
            && c.ledger
                .kategori
                .iter()
                .any(|k| k.id_kategori == selected_cat_id && k.tipe.eq_ignore_ascii_case("Masuk"))
        {
            selected_cat_id
        } else {
            find_default_dues_category_id(&c.ledger.kategori)
        };
        (ids, resolved_cat, single_name)
    };
    if ids.is_empty() {
        ui.set_form_error("Pilih minimal 1 anggota terlebih dahulu.".into());
        return;
    }
    if let Err(msg) = validate_bulk_transaction_count(ids.len()) {
        ui.set_form_error(msg.into());
        return;
    }
    ui.set_form_error("".into());
    ui.set_form_bulan(bulan.clone().into());

    let count = ids.len();
    let total_amount = nominal.saturating_mul(count as i64);
    let (payload, title, sub_text) = if count == 1 {
        let mut form = json!({
            "tipeArus": "Masuk",
            "idKategori": cat_id,
            "idAnggota": ids[0],
            "bulanIuran": bulan,
            "tahunIuran": tahun,
            "nominal": nominal,
            "keterangan": ket,
        });
        if let Some(iso) = iso_ts {
            form["timestamp"] = json!(iso);
        }
        let sub = if !single_name.is_empty() {
            format!("{single_name} · {bulan} {tahun}")
        } else {
            format!("{bulan} {tahun}")
        };
        (build_add_transaction(form), "Iuran Tercatat", sub)
    } else {
        let list: Vec<Value> = ids
            .into_iter()
            .map(|mid| {
                let mut item = json!({
                    "tipeArus": "Masuk",
                    "idKategori": cat_id,
                    "idAnggota": mid,
                    "bulanIuran": bulan,
                    "tahunIuran": tahun,
                    "nominal": nominal,
                    "keterangan": ket,
                });
                if let Some(ref iso) = iso_ts {
                    item["timestamp"] = json!(iso);
                }
                item
            })
            .collect();
        (
            build_add_bulk_transactions(list),
            "Iuran Massal Tercatat",
            format!("{count} anggota · {bulan} {tahun}"),
        )
    };

    let amt_text = format!("+ {}", format_rupiah(total_amount));
    let detail = format!("{amt_text}\n{sub_text}");
    let confirm_title = if count > 1 {
        "Konfirmasi Catat Iuran Massal"
    } else {
        "Konfirmasi Catat Iuran"
    };
    let confirm_msg = if count > 1 {
        format!("Catat pembayaran iuran untuk {count} anggota terpilih ke buku kas?")
    } else {
        "Catat pembayaran iuran ini ke buku kas grup aktif?".to_owned()
    };
    {
        let mut c = ctrl.borrow_mut();
        let gid = c.active_group_id.clone();
        let epoch_val = c.group_epoch.load(Ordering::SeqCst);
        c.pending_confirm = PendingConfirm::SubmitMutation(ConfirmedMutationPlan {
            group_id: gid,
            epoch_val,
            payload,
            success_title: title,
            medallion_tone: 0,
            medallion_saving_label: "Mencatat Iuran…",
            medallion_amount: amt_text,
            medallion_sub: sub_text,
            is_edit: false,
            clear_bulk_on_save: true,
        });
    }
    open_confirm_dialog(ui, 0, confirm_title, &confirm_msg, &detail, "Ya, Catat");
}

pub fn submit_ops_modal(ctrl: &SharedController, ui: &AppWindow) {
    if !ctrl.borrow().is_effective_admin() {
        return;
    }
    let is_income = ui.get_form_is_income();
    let nominal = parse_nominal_digits(&ui.get_form_nominal().to_string());
    if nominal <= 0 {
        ui.set_form_error("Masukkan nominal lebih dari 0.".into());
        return;
    }
    let tanggal_raw = ui.get_form_tanggal().to_string();
    let now = Utc::now();
    let iso_ts = if tanggal_raw.trim().is_empty() {
        None
    } else {
        match parse_wib_date_to_iso(&tanggal_raw, now) {
            Some(iso) => Some(iso),
            None => {
                ui.set_form_error("Format tanggal harus YYYY-MM-DD.".into());
                return;
            }
        }
    };
    let raw_cat_id = ui.get_form_selected_cat_id().to_string();
    let cat_id = {
        let c = ctrl.borrow();
        let want = if is_income { "Masuk" } else { "Keluar" };
        if !raw_cat_id.is_empty()
            && c.ledger
                .kategori
                .iter()
                .any(|k| k.id_kategori == raw_cat_id && k.tipe.eq_ignore_ascii_case(want))
        {
            raw_cat_id
        } else if let Some(first) = c
            .ledger
            .kategori
            .iter()
            .find(|k| k.tipe.eq_ignore_ascii_case(want))
        {
            first.id_kategori.clone()
        } else {
            ui.set_form_error("Pilih atau buat kategori untuk arus transaksi ini terlebih dahulu.".into());
            return;
        }
    };
    let mem_id = ui.get_form_selected_member_id().to_string();
    let ket = ui.get_form_keterangan().to_string();
    let bulan_idx = ui.get_form_bulan_index().clamp(0, 11) as usize;
    let bulan = NAMA_BULAN[bulan_idx];
    let tahun = ui.get_form_tahun().to_string();
    ui.set_form_error("".into());

    let mut form = json!({
        "tipeArus": if is_income { "Masuk" } else { "Keluar" },
        "idKategori": cat_id,
        "idAnggota": if is_income && !mem_id.is_empty() { mem_id.clone() } else { "-".to_owned() },
        "bulanIuran": if is_income && !mem_id.is_empty() { bulan.to_owned() } else { "-".to_owned() },
        "tahunIuran": if is_income && !mem_id.is_empty() { tahun.clone() } else { "-".to_owned() },
        "nominal": nominal,
        "keterangan": ket.trim(),
    });
    if let Some(iso) = iso_ts {
        form["timestamp"] = json!(iso);
    }
    let payload = build_add_transaction(form);
    let (amt_text, sub_text, saving_lbl, success_title, medallion_tone, confirm_title, confirm_msg) = {
        let c = ctrl.borrow();
        let cat_name = c
            .ledger
            .kategori
            .iter()
            .find(|k| k.id_kategori == cat_id)
            .map(|k| k.nama_kategori.as_str())
            .unwrap_or("");
        if is_income {
            let amt_text = format!("+ {}", format_rupiah(nominal));
            let sub_text = if !cat_name.is_empty() {
                cat_name.to_owned()
            } else if !ket.trim().is_empty() {
                ket.trim().to_owned()
            } else {
                "Pemasukan kas".to_owned()
            };
            (
                amt_text,
                sub_text,
                "Mencatat Pemasukan…",
                "Pemasukan Tercatat",
                0,
                "Konfirmasi Catat Pemasukan",
                "Simpan transaksi pemasukan ini ke buku kas grup aktif?",
            )
        } else {
            let amt_text = format!("− {}", format_rupiah(nominal));
            let sub_text = if !cat_name.is_empty() {
                cat_name.to_owned()
            } else if !ket.trim().is_empty() {
                ket.trim().to_owned()
            } else {
                "Pengeluaran kas".to_owned()
            };
            (
                amt_text,
                sub_text,
                "Mencatat Pengeluaran…",
                "Pengeluaran Tercatat",
                1,
                "Konfirmasi Catat Pengeluaran",
                "Simpan transaksi pengeluaran ini ke buku kas grup aktif?",
            )
        }
    };
    let detail = format!("{amt_text}\n{sub_text}");
    {
        let mut c = ctrl.borrow_mut();
        let gid = c.active_group_id.clone();
        let epoch_val = c.group_epoch.load(Ordering::SeqCst);
        c.pending_confirm = PendingConfirm::SubmitMutation(ConfirmedMutationPlan {
            group_id: gid,
            epoch_val,
            payload,
            success_title,
            medallion_tone,
            medallion_saving_label: saving_lbl,
            medallion_amount: amt_text,
            medallion_sub: sub_text,
            is_edit: false,
            clear_bulk_on_save: false,
        });
    }
    open_confirm_dialog(ui, 0, confirm_title, confirm_msg, &detail, "Ya, Simpan");
}

pub fn submit_edit_trx(ctrl: &SharedController, ui: &AppWindow) {
    if !ctrl.borrow().is_effective_admin() {
        return;
    }
    let edit_id = ctrl.borrow().editing_trx_id.clone();
    if edit_id.is_empty() {
        return;
    }
    let is_income = ui.get_form_is_income();
    let nominal = parse_nominal_digits(&ui.get_form_nominal().to_string());
    if nominal <= 0 {
        ui.set_form_error("Masukkan nominal lebih dari 0.".into());
        return;
    }
    let tanggal_raw = ui.get_form_tanggal().to_string();
    let now = Utc::now();
    let iso_ts = if tanggal_raw.trim().is_empty() {
        None
    } else {
        match parse_wib_date_to_iso(&tanggal_raw, now) {
            Some(iso) => Some(iso),
            None => {
                ui.set_form_error("Format tanggal harus YYYY-MM-DD.".into());
                return;
            }
        }
    };
    ui.set_form_error("".into());
    let raw_cat_id = ui.get_form_selected_cat_id().to_string();
    let cat_id = {
        let c = ctrl.borrow();
        let want = if is_income { "Masuk" } else { "Keluar" };
        if !raw_cat_id.is_empty()
            && c.ledger
                .kategori
                .iter()
                .any(|k| k.id_kategori == raw_cat_id && k.tipe.eq_ignore_ascii_case(want))
        {
            raw_cat_id
        } else if let Some(first) = c
            .ledger
            .kategori
            .iter()
            .find(|k| k.tipe.eq_ignore_ascii_case(want))
        {
            first.id_kategori.clone()
        } else {
            ui.set_form_error("Pilih atau buat kategori untuk arus transaksi ini terlebih dahulu.".into());
            return;
        }
    };
    let mem_id = ui.get_form_selected_member_id().to_string();
    let bulan_idx = ui.get_form_bulan_index().clamp(0, 11) as usize;
    let bulan = NAMA_BULAN[bulan_idx];
    let tahun = ui.get_form_tahun().to_string();
    let mut form = json!({
        "tipeArus": if is_income { "Masuk" } else { "Keluar" },
        "idKategori": cat_id,
        "idAnggota": if is_income && !mem_id.is_empty() { mem_id.clone() } else { "-".to_owned() },
        "bulanIuran": if is_income && !mem_id.is_empty() { bulan.to_owned() } else { "-".to_owned() },
        "tahunIuran": if is_income && !mem_id.is_empty() { tahun } else { "-".to_owned() },
        "nominal": nominal,
        "keterangan": ui.get_form_keterangan().to_string(),
    });
    if let Some(iso) = iso_ts {
        form["timestamp"] = json!(iso);
    }
    let payload = build_edit_transaction(&edit_id, form);
    let amt_text = if is_income {
        format!("+ {}", format_rupiah(nominal))
    } else {
        format!("− {}", format_rupiah(nominal))
    };
    let sub_text = {
        let c = ctrl.borrow();
        let cat_name = c
            .ledger
            .kategori
            .iter()
            .find(|k| k.id_kategori == cat_id)
            .map(|k| k.nama_kategori.as_str())
            .unwrap_or("");
        if !cat_name.is_empty() {
            format!("{edit_id} · {cat_name}")
        } else {
            edit_id.clone()
        }
    };
    let detail = format!("{amt_text}\n{sub_text}");
    {
        let mut c = ctrl.borrow_mut();
        let gid = c.active_group_id.clone();
        let epoch_val = c.group_epoch.load(Ordering::SeqCst);
        c.pending_confirm = PendingConfirm::SubmitMutation(ConfirmedMutationPlan {
            group_id: gid,
            epoch_val,
            payload,
            success_title: "Transaksi Diperbarui",
            medallion_tone: if is_income { 0 } else { 1 },
            medallion_saving_label: "Memperbarui Transaksi…",
            medallion_amount: amt_text,
            medallion_sub: sub_text,
            is_edit: true,
            clear_bulk_on_save: false,
        });
    }
    open_confirm_dialog(
        ui,
        0,
        "Konfirmasi Ubah Transaksi",
        "Simpan perubahan transaksi ini ke buku kas grup aktif?",
        &detail,
        "Ya, Perbarui",
    );
}

pub fn submit_quickpay(ctrl: &SharedController, ui: &AppWindow) {
    if !ctrl.borrow().is_effective_admin() {
        return;
    }
    let nominal = parse_nominal_digits(&ui.get_quickpay_nominal().to_string());
    if nominal <= 0 {
        ui.set_quickpay_error("Masukkan nominal pembayaran lebih dari 0.".into());
        return;
    }
    let tanggal_raw = ui.get_quickpay_tanggal().to_string();
    let now = Utc::now();
    let iso_ts = if tanggal_raw.trim().is_empty() {
        None
    } else {
        match parse_wib_date_to_iso(&tanggal_raw, now) {
            Some(iso) => Some(iso),
            None => {
                ui.set_quickpay_error("Format tanggal harus YYYY-MM-DD.".into());
                return;
            }
        }
    };
    let (member_id, member_name, cat_id, selected) = {
        let c = ctrl.borrow();
        let selected: Vec<QuickPayMonthData> = c
            .quickpay_months
            .iter()
            .filter(|m| m.selected)
            .cloned()
            .collect();
        let name = c
            .ledger
            .anggota
            .iter()
            .find(|a| a.id_anggota == c.quickpay_member_id)
            .map(|a| a.nama_anggota.clone())
            .unwrap_or_else(|| c.quickpay_member_id.clone());
        (
            c.quickpay_member_id.clone(),
            name,
            find_default_dues_category_id(&c.ledger.kategori),
            selected,
        )
    };
    if member_id.is_empty() || selected.is_empty() {
        ui.set_quickpay_error("Pilih minimal 1 bulan yang akan dibayar.".into());
        return;
    }
    if let Err(msg) = validate_bulk_transaction_count(selected.len()) {
        ui.set_quickpay_error(msg.into());
        return;
    }
    let remaining_vec: Vec<i64> = selected.iter().map(|m| m.remaining).collect();
    let amounts = match allocate_quickpay_amounts(nominal, &remaining_vec) {
        Ok(a) => a,
        Err(msg) => {
            ui.set_quickpay_error(msg.into());
            return;
        }
    };
    ui.set_quickpay_error("".into());

    let entries: Vec<(QuickPayMonthData, i64)> = selected
        .into_iter()
        .zip(amounts)
        .collect();

    let summary_names: Vec<String> = entries
        .iter()
        .map(|(m, _)| format!("{} {}", m.short_name, m.year))
        .collect();
    let sub_text = if summary_names.len() == 1 {
        format!("{member_name} · {}", summary_names[0])
    } else {
        format!("{member_name} · {} bulan", summary_names.len())
    };
    let note_raw = ui.get_quickpay_note().to_string();
    let note_trim = note_raw.trim();
    let make_ket = |full_name: &str, year: i32| -> String {
        if note_trim.is_empty() {
            format!("Iuran {full_name} {year}")
        } else {
            format!("Iuran {full_name} {year} ({note_trim})")
        }
    };
    let payload = if entries.len() == 1 {
        let (m, amt) = &entries[0];
        let mut form = json!({
            "tipeArus": "Masuk",
            "idKategori": cat_id,
            "idAnggota": member_id,
            "bulanIuran": m.full_name,
            "tahunIuran": m.year.to_string(),
            "nominal": amt,
            "keterangan": make_ket(&m.full_name, m.year),
        });
        if let Some(iso) = iso_ts {
            form["timestamp"] = json!(iso);
        }
        build_add_transaction(form)
    } else {
        let list: Vec<Value> = entries
            .iter()
            .map(|(m, amt)| {
                let mut item = json!({
                    "tipeArus": "Masuk",
                    "idKategori": cat_id,
                    "idAnggota": member_id,
                    "bulanIuran": m.full_name,
                    "tahunIuran": m.year.to_string(),
                    "nominal": amt,
                    "keterangan": make_ket(&m.full_name, m.year),
                });
                if let Some(ref iso) = iso_ts {
                    item["timestamp"] = json!(iso);
                }
                item
            })
            .collect();
        build_add_bulk_transactions(list)
    };

    let title = if entries.len() > 1 {
        "Pembayaran Rapel Tercatat"
    } else {
        "Pembayaran Terverifikasi"
    };
    let amt_text = format!("+ {}", format_rupiah(nominal));
    let detail = if note_trim.is_empty() {
        format!("{amt_text}\n{sub_text}")
    } else {
        format!("{amt_text}\n{sub_text}\nCatatan: {note_trim}")
    };
    let confirm_title = if entries.len() > 1 {
        "Konfirmasi Bayar Rapel"
    } else {
        "Konfirmasi Pembayaran Iuran"
    };
    let confirm_msg = if entries.len() > 1 {
        format!(
            "Catat pembayaran rapel untuk {} bulan terpilih ke buku kas?",
            entries.len()
        )
    } else {
        "Catat pembayaran iuran ini ke buku kas grup aktif?".to_owned()
    };
    {
        let mut c = ctrl.borrow_mut();
        let gid = c.active_group_id.clone();
        let epoch_val = c.group_epoch.load(Ordering::SeqCst);
        c.pending_confirm = PendingConfirm::SubmitMutation(ConfirmedMutationPlan {
            group_id: gid,
            epoch_val,
            payload,
            success_title: title,
            medallion_tone: 0,
            medallion_saving_label: "Mencatat Pembayaran…",
            medallion_amount: amt_text,
            medallion_sub: sub_text,
            is_edit: false,
            clear_bulk_on_save: false,
        });
    }
    open_confirm_dialog(ui, 0, confirm_title, &confirm_msg, &detail, "Ya, Bayar");
}

pub fn step_dues_year(ctrl: &SharedController, ui: &AppWindow, delta: i32) {
    let mut c = ctrl.borrow_mut();
    c.dues_year = (c.dues_year + delta).clamp(2020, 2100);
    c.refresh_dues_ui(ui);
    if !c.selected_member_id.is_empty() {
        let mid = c.selected_member_id.clone();
        c.populate_member_inspector(ui, &mid);
    }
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
    if !ctrl.borrow().is_effective_admin() {
        return;
    }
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
    if !ctrl.borrow().is_effective_admin() {
        return;
    }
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
    if !ctrl.borrow().is_effective_admin() {
        return;
    }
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
    {
        let mut c = ctrl.borrow_mut();
        if !c.is_effective_admin() {
            return;
        }
        let gid = c.active_group_id.clone();
        let epoch_val = c.group_epoch.load(Ordering::SeqCst);
        c.pending_confirm = PendingConfirm::DeleteMember {
            group_id: gid,
            epoch_val,
            id: id.to_owned(),
        };
    }
    open_confirm_dialog(
        ui,
        2,
        "Hapus Anggota",
        &format!("Anggota \"{nama}\" ({id}) akan dihapus dari master data grup."),
        &format!("{nama} ({id})"),
        "Hapus",
    );
}

pub fn handle_master_add_category(
    ctrl: &SharedController,
    ui: &AppWindow,
    nama: &str,
    is_income: bool,
) {
    if !ctrl.borrow().is_effective_admin() {
        return;
    }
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
    {
        let mut c = ctrl.borrow_mut();
        if !c.is_effective_admin() {
            return;
        }
        let gid = c.active_group_id.clone();
        let epoch_val = c.group_epoch.load(Ordering::SeqCst);
        c.pending_confirm = PendingConfirm::DeleteCategory {
            group_id: gid,
            epoch_val,
            id: id.to_owned(),
        };
    }
    open_confirm_dialog(
        ui,
        2,
        "Hapus Kategori",
        &format!("Kategori \"{nama}\" ({id}) akan dihapus dari daftar kategori grup."),
        &format!("{nama} ({id})"),
        "Hapus",
    );
}

pub fn handle_master_save_monthly_fee(ctrl: &SharedController, ui: &AppWindow, raw: &str) {
    if !ctrl.borrow().is_effective_admin() {
        return;
    }
    let fee = match parse_monthly_fee_input(raw) {
        Ok(v) => v,
        Err(e) => {
            ctrl.borrow_mut()
                .push_toast(ui, 2, "Nominal kas tidak valid", e, "");
            return;
        }
    };
    let payload = match build_set_monthly_fee(fee) {
        Ok(p) => p,
        Err(e) => {
            ctrl.borrow_mut()
                .push_toast(ui, 2, "Nominal kas tidak valid", e, "");
            return;
        }
    };
    spawn_deliver_mutation(ctrl, payload, "Nominal Kas Disimpan", 0, false);
}

pub fn handle_master_save_kas_start(ctrl: &SharedController, ui: &AppWindow, raw: &str) {
    if !ctrl.borrow().is_effective_admin() {
        return;
    }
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
    if !ctrl.borrow().is_effective_admin() {
        return;
    }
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
    if !ctrl.borrow().is_effective_admin() {
        return;
    }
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
    if !ctrl.borrow().is_effective_admin() {
        return;
    }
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
    {
        let c = ctrl.borrow();
        if !c.is_effective_admin() || !c.client.is_super_admin() {
            return;
        }
    }
    if nama.trim().is_empty() {
        ctrl.borrow_mut()
            .push_toast(ui, 2, "Nama grup kosong", "Masukkan nama grup baru.", "");
        return;
    }
    let pin_trimmed = pin.trim().to_owned();
    if pin_trimmed.len() != 4 || !pin_trimmed.bytes().all(|b| b.is_ascii_digit()) {
        ctrl.borrow_mut().push_toast(
            ui,
            2,
            "PIN tidak valid",
            "PIN grup wajib tepat 4 digit angka.",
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
            .group_admin_create(&nama, &pin_trimmed, &email, &password, skip_admin)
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
    {
        let c = ctrl.borrow();
        if !c.is_effective_admin() || !c.client.is_super_admin() {
            return;
        }
    }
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
    {
        let c = ctrl.borrow();
        if !c.is_effective_admin() || !c.client.is_super_admin() {
            return;
        }
    }
    let pin_trimmed = pin.trim().to_owned();
    if pin_trimmed.len() != 4 || !pin_trimmed.bytes().all(|b| b.is_ascii_digit()) {
        ctrl.borrow_mut().push_toast(
            ui,
            2,
            "PIN tidak valid",
            "PIN grup wajib tepat 4 digit angka.",
            "",
        );
        return;
    }
    let (rt, client, tx) = {
        let c = ctrl.borrow();
        (c.rt.clone(), c.client.clone(), c.tx.clone())
    };
    rt.spawn(async move {
        let res = client.group_admin_set_pin(&group_id, &pin_trimmed).await;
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
    {
        let c = ctrl.borrow();
        if !c.is_effective_admin() || !c.client.is_super_admin() {
            return;
        }
    }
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
    {
        let c = ctrl.borrow();
        if !c.is_effective_admin() || !c.client.is_super_admin() {
            return;
        }
    }
    ctrl.borrow_mut().pending_confirm = PendingConfirm::DeleteGroup {
        id: group_id.to_owned(),
        name: nama.to_owned(),
    };
    open_confirm_dialog(
        ui,
        2,
        "Hapus Grup",
        &format!(
            "Grup \"{nama}\" ({group_id}) dan akses pengurusnya akan dihapus. Tindakan ini permanen."
        ),
        &format!("{nama} ({group_id})"),
        "Hapus Grup",
    );
}

pub fn spawn_group_admin_remove(ctrl: &SharedController, group_id: String) {
    let (rt, client, tx) = {
        let c = ctrl.borrow();
        if !c.is_effective_admin() || !c.client.is_super_admin() {
            return;
        }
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
    {
        let c = ctrl.borrow();
        if !c.is_effective_admin() || !c.client.is_super_admin() {
            return;
        }
    }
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
    {
        let mut c = ctrl.borrow_mut();
        if !c.is_effective_admin() || !c.client.is_super_admin() {
            return;
        }
        c.pending_confirm = PendingConfirm::RevokeSuperAdmin {
            email: email.to_owned(),
        };
    }
    open_confirm_dialog(
        ui,
        2,
        "Cabut Super Admin",
        &format!("Cabut hak akses Super Admin untuk \"{email}\"?"),
        email,
        "Cabut Akses",
    );
}

pub fn spawn_remove_super_admin(ctrl: &SharedController, email: String) {
    let (rt, client, tx) = {
        let c = ctrl.borrow();
        if !c.is_effective_admin() || !c.client.is_super_admin() {
            return;
        }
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
    let gname = {
        let mut c = ctrl.borrow_mut();
        if !c.is_effective_admin() {
            return;
        }
        let gid = c.active_group_id.clone();
        let epoch_val = c.group_epoch.load(Ordering::SeqCst);
        let gname = c.active_group_name.clone();
        c.pending_confirm = PendingConfirm::DeleteQueueItem {
            group_id: gid,
            epoch_val,
            id,
        };
        gname
    };
    let detail = if gname.is_empty() {
        format!("ID antrean: #{id}")
    } else {
        format!("ID antrean: #{id}\nGrup: {gname}")
    };
    open_confirm_dialog(
        ui,
        2,
        "Hapus Item Antrean?",
        "Mutasi offline ini akan dihapus dari antrean lokal dan tidak akan dikirim ke server.",
        &detail,
        "Hapus Antrean",
    );
}

pub fn execute_queue_delete_item(ctrl: &SharedController, ui: &AppWindow, id: i32) {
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
    let detail = if validated.is_cross_group {
        format!("Sumber: {} → Target: {gid}", validated.source_group_id)
    } else if validated.missing_group_metadata {
        format!("Target grup: {gid} (metadata sumber kosong)")
    } else {
        format!("Target grup: {gid}")
    };
    {
        let mut c = ctrl.borrow_mut();
        let epoch_val = c.group_epoch.load(Ordering::SeqCst);
        c.pending_confirm = PendingConfirm::RestoreSnapshotStep1 {
            group_id: gid.clone(),
            epoch_val,
            snap: validated,
        };
    }
    open_confirm_dialog(
        ui,
        1,
        "Pulihkan Snapshot JSON",
        &format!("{summary}{warn} Lanjutkan ke pemulihan grup aktif \"{gid}\"?"),
        &detail,
        "Lanjutkan",
    );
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_gate_opens_only_on_true_first_launch() {
        assert!(should_open_workspace_gate(None, false, 2));
        assert!(should_open_workspace_gate(Some(""), false, 3));
        assert!(should_open_workspace_gate(Some("   "), false, 2));
        assert!(!should_open_workspace_gate(None, false, 0));
        assert!(!should_open_workspace_gate(None, false, 1));
        assert!(!should_open_workspace_gate(None, true, 3));
        assert!(!should_open_workspace_gate(Some("g1"), false, 3));
        assert!(!should_open_workspace_gate(Some("g1"), true, 3));
    }

    #[test]
    fn medallion_waits_for_both_ready_and_min_orbit_then_settles_and_hides() {
        let mut stage = 1;
        let mut elapsed_ms = 0.0;
        let mut ready = false;

        // Even past MIN_ORBIT_MS, stays in stage 1 while not ready_to_settle.
        let t1 = tick_medallion_state(&mut stage, &mut elapsed_ms, &mut ready, 500.0);
        assert_eq!(stage, 1);
        assert!(!t1.stage_changed);
        assert!(!t1.entered_settled);

        // Fresh start: ready before MIN_ORBIT_MS stays orbiting until >= 320ms.
        stage = 1;
        elapsed_ms = 0.0;
        ready = true;
        let t2 = tick_medallion_state(&mut stage, &mut elapsed_ms, &mut ready, 200.0);
        assert_eq!(stage, 1);
        assert!(!t2.entered_settled);

        let t3 = tick_medallion_state(&mut stage, &mut elapsed_ms, &mut ready, 120.0);
        assert_eq!(stage, 2);
        assert!(t3.stage_changed);
        assert!(t3.entered_settled);
        assert_eq!(elapsed_ms, 0.0);
        assert_eq!(t3.halo_progress, 0.0);

        // Halo expands from 0.0 -> 1.0 over 540ms.
        let t4 = tick_medallion_state(&mut stage, &mut elapsed_ms, &mut ready, 270.0);
        assert_eq!(stage, 2);
        assert!((t4.halo_progress - 0.5).abs() < 0.01);

        let t5 = tick_medallion_state(&mut stage, &mut elapsed_ms, &mut ready, 270.0);
        assert_eq!(stage, 2);
        assert!((t5.halo_progress - 1.0).abs() < 0.001);

        // Auto-hides at 980ms total in settled stage.
        let t6 = tick_medallion_state(&mut stage, &mut elapsed_ms, &mut ready, 440.0);
        assert_eq!(stage, 0);
        assert!(t6.stage_changed);
        assert!(!ready);
        assert_eq!(t6.halo_progress, 0.0);
    }

    #[test]
    fn medallion_clear_and_30s_defensive_timeout() {
        let mut stage = 1;
        let mut elapsed_ms = 0.0;
        let mut ready = false;

        // Defensive 30s timeout clears stuck stage 1.
        let t1 = tick_medallion_state(
            &mut stage,
            &mut elapsed_ms,
            &mut ready,
            MEDALLION_MAX_SAVING_MS,
        );
        assert_eq!(stage, 0);
        assert!(t1.stage_changed);
        assert!(t1.cleared_by_timeout);
        assert_eq!(elapsed_ms, 0.0);
        assert!(!ready);

        // Immediate clear resets active saving stage cleanly.
        stage = 1;
        elapsed_ms = 140.0;
        ready = true;
        let mut settled_label = "Tersimpan".to_owned();
        let mut settled_sub = Some("Detail".to_owned());
        reset_medallion_state(
            &mut stage,
            &mut elapsed_ms,
            &mut ready,
            &mut settled_label,
            &mut settled_sub,
        );
        assert_eq!(stage, 0);
        assert_eq!(elapsed_ms, 0.0);
        assert!(!ready);
        assert!(settled_label.is_empty());
        assert!(settled_sub.is_none());
        let t2 = tick_medallion_state(&mut stage, &mut elapsed_ms, &mut ready, 16.0);
        assert_eq!(stage, 0);
        assert!(!t2.stage_changed);
    }

    #[test]
    fn validate_bulk_transaction_count_enforces_limit() {
        assert!(validate_bulk_transaction_count(0).is_ok());
        assert!(validate_bulk_transaction_count(MAX_BULK_TRANSACTIONS).is_ok());
        let err = validate_bulk_transaction_count(MAX_BULK_TRANSACTIONS + 1).unwrap_err();
        assert!(err.contains("300"));
        assert!(err.contains("301"));
    }

    #[test]
    fn allocate_quickpay_amounts_handles_exact_partial_and_rejects_overpayment() {
        // Exact single-month and multi-month coverage
        assert_eq!(allocate_quickpay_amounts(10_000, &[10_000]).unwrap(), vec![10_000]);
        assert_eq!(
            allocate_quickpay_amounts(25_000, &[10_000, 15_000]).unwrap(),
            vec![10_000, 15_000]
        );
        // Partial coverage across months
        assert_eq!(
            allocate_quickpay_amounts(15_000, &[10_000, 10_000, 10_000]).unwrap(),
            vec![10_000, 5_000]
        );
        // Rejects overpayment instead of dumping onto the last month
        let over = allocate_quickpay_amounts(25_000, &[10_000, 10_000]).unwrap_err();
        assert!(over.contains("melebihi total tagihan"));
        // Rejects single-month overpayment and zero-remaining month
        assert!(allocate_quickpay_amounts(10_001, &[10_000]).is_err());
        assert!(allocate_quickpay_amounts(5_000, &[0]).is_err());
        // Rejects zero/negative nominal and empty selection
        assert!(allocate_quickpay_amounts(0, &[10_000]).is_err());
        assert!(allocate_quickpay_amounts(10_000, &[]).is_err());
    }

    #[test]
    fn is_stale_group_event_rejects_group_mismatch_and_aba_epoch() {
        assert!(!is_stale_group_event("g1", 5, "g1", 5));
        assert!(is_stale_group_event("g1", 5, "g2", 5));
        // ABA: same group_id after switching away and back (epoch advanced)
        assert!(is_stale_group_event("g1", 6, "g1", 4));
        assert!(is_stale_group_event("", 1, "g1", 1));
    }

    #[test]
    fn confirm_plan_is_valid_enforces_auth_and_epoch_guards() {
        let login = PendingConfirm::AdminLogin {
            group_id: "g1".into(),
            epoch_val: 3,
            email: "admin@example.com".into(),
            password: "secret".into(),
        };
        assert_eq!(
            confirm_plan_is_valid(&login, false, false, false, "g1", 3),
            Ok(())
        );
        assert_eq!(
            confirm_plan_is_valid(&login, false, false, false, "g2", 3),
            Err(ConfirmAuthError::StaleGroup)
        );
        assert_eq!(
            confirm_plan_is_valid(&login, false, false, false, "g1", 4),
            Err(ConfirmAuthError::StaleGroup)
        );

        let login_no_group = PendingConfirm::AdminLogin {
            group_id: String::new(),
            epoch_val: 0,
            email: "admin@example.com".into(),
            password: "secret".into(),
        };
        assert_eq!(
            confirm_plan_is_valid(&login_no_group, false, false, false, "", 0),
            Ok(())
        );

        let logout = PendingConfirm::Logout {
            group_id: "g1".into(),
            epoch_val: 3,
        };
        assert_eq!(
            confirm_plan_is_valid(&logout, false, false, false, "g1", 3),
            Err(ConfirmAuthError::NotAdminSession)
        );
        // Admin previewing member mode can still log out
        assert_eq!(
            confirm_plan_is_valid(&logout, true, false, false, "g1", 3),
            Ok(())
        );

        let del_trx = PendingConfirm::DeleteTransaction {
            group_id: "g1".into(),
            epoch_val: 5,
            id: "T1".into(),
        };
        assert_eq!(
            confirm_plan_is_valid(&del_trx, true, false, false, "g1", 5),
            Err(ConfirmAuthError::NotEffectiveAdmin)
        );
        assert_eq!(
            confirm_plan_is_valid(&del_trx, true, true, false, "g1", 5),
            Ok(())
        );
        assert_eq!(
            confirm_plan_is_valid(&del_trx, true, true, false, "g1", 6),
            Err(ConfirmAuthError::StaleGroup)
        );

        let del_grp = PendingConfirm::DeleteGroup {
            id: "g2".into(),
            name: "Group 2".into(),
        };
        assert_eq!(
            confirm_plan_is_valid(&del_grp, true, true, false, "g1", 5),
            Err(ConfirmAuthError::NotSuperAdmin)
        );
        assert_eq!(
            confirm_plan_is_valid(&del_grp, true, false, true, "g1", 5),
            Err(ConfirmAuthError::NotEffectiveAdmin)
        );
        assert_eq!(
            confirm_plan_is_valid(&del_grp, true, true, true, "g1", 5),
            Ok(())
        );

        let revoke = PendingConfirm::RevokeSuperAdmin {
            email: "sa@example.com".into(),
        };
        assert_eq!(
            confirm_plan_is_valid(&revoke, true, true, false, "g1", 5),
            Err(ConfirmAuthError::NotSuperAdmin)
        );
        assert_eq!(
            confirm_plan_is_valid(&revoke, true, true, true, "g1", 5),
            Ok(())
        );

        let mutation = PendingConfirm::SubmitMutation(ConfirmedMutationPlan {
            group_id: "g1".into(),
            epoch_val: 2,
            payload: json!({}),
            success_title: "OK",
            medallion_tone: 0,
            medallion_saving_label: "...",
            medallion_amount: String::new(),
            medallion_sub: String::new(),
            is_edit: false,
            clear_bulk_on_save: false,
        });
        assert_eq!(
            confirm_plan_is_valid(&mutation, true, false, false, "g1", 2),
            Err(ConfirmAuthError::NotEffectiveAdmin)
        );
        assert_eq!(
            confirm_plan_is_valid(&mutation, true, true, false, "g2", 2),
            Err(ConfirmAuthError::StaleGroup)
        );
        assert_eq!(
            confirm_plan_is_valid(&mutation, true, true, false, "g1", 2),
            Ok(())
        );
    }

    #[test]
    fn format_selected_names_summary_truncates_cleanly() {
        assert_eq!(format_selected_names_summary(&[], 4), "-");
        let two = vec!["Andi".into(), "Budi".into()];
        assert_eq!(format_selected_names_summary(&two, 4), "Andi, Budi");
        let six = vec![
            "Andi".into(),
            "Budi".into(),
            "Citra".into(),
            "Dina".into(),
            "Eko".into(),
            "Fajar".into(),
        ];
        assert_eq!(
            format_selected_names_summary(&six, 4),
            "Andi, Budi, Citra, Dina + 2 lainnya"
        );
    }

    #[test]
    fn sanitize_pin_input_enforces_4_ascii_digits() {
        assert_eq!(sanitize_pin_input("123456"), "1234");
        assert_eq!(sanitize_pin_input("12ab34!"), "1234");
        assert_eq!(sanitize_pin_input("  09 "), "09");
        assert_eq!(sanitize_pin_input(""), "");
    }
}
