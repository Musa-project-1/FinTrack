pub mod controller;
pub mod google_auth;
pub mod models_ui;
pub mod motion_engine;
pub mod platform;

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use slint::{ComponentHandle, Model, ModelRc, Timer, TimerMode};

use crate::controller::{
    dispatch_ui_event, handle_begin_edit, handle_cancel_google_login,
    handle_composer_clear_members,
    handle_composer_flow_changed, handle_composer_member_search_changed,
    handle_composer_nominal_changed, handle_composer_option_changed, handle_composer_period_changed,
    handle_composer_select_all,
    handle_composer_select_overdue, handle_composer_step_changed, handle_composer_step_next,
    handle_composer_tab_changed, handle_composer_toggle_member, handle_confirm_accepted,
    handle_copy_member_wa, handle_copy_receipt, handle_copy_self_pay, handle_copy_wa_reminder,
    handle_dues_cell_clicked, handle_export_history_csv, handle_export_report_csv,
    handle_history_bulk_delete_requested, handle_master_add_category, handle_master_add_member,
    handle_master_add_skipped_month, handle_master_open_member_wa,
    handle_master_remove_skipped_month, handle_master_request_delete_category,
    handle_master_request_delete_group, handle_master_request_delete_member,
    handle_master_request_revoke_super_admin, handle_master_save_kas_start,
    handle_master_save_member_edit, handle_master_save_monthly_fee,
    handle_master_save_payment_account,
    handle_master_toggle_member_status, handle_open_update_url, handle_palette_select,
    handle_pick_backup_folder, handle_pin_edited, handle_print_annual_recap, handle_print_receipt,
    handle_print_report_html, handle_queue_delete_item, handle_quickpay_nominal_changed,
    handle_quickpay_select_all_overdue, handle_quickpay_select_single_next,
    handle_quickpay_toggle_month, handle_request_admin_login, handle_request_delete, handle_request_delete_attachment, handle_request_google_login, handle_request_logout,
    handle_restore_snapshot, handle_reveal_toast_path, handle_run_backup_now,
    handle_save_backup_config, handle_submit_composer,
    open_composer_for_bulk, open_composer_modal_tab, open_quickpay_modal, request_switch_group,
    spawn_add_super_admin, spawn_boot, spawn_check_updates, spawn_download_attachment,
    spawn_export_snapshot, spawn_fetch_audit_log, spawn_fetch_group_admin_list,
    spawn_fetch_group_data, spawn_fetch_super_admins, spawn_group_admin_create,
    spawn_group_admin_rename, spawn_group_admin_set_credentials, spawn_group_admin_set_pin,
    spawn_heartbeat, spawn_sync_queue, spawn_upload_attachment, spawn_verify_pin, step_dues_year,
    step_report_month, step_stats_year, submit_edit_trx, submit_iuran_modal, submit_ops_modal,
    submit_quickpay, tick_medallion_state, AppController, PendingConfirm, SharedController,
};
use crate::models_ui::{build_dues_view, filter_history, step_month_key};
#[cfg(not(target_os = "android"))]
use crate::platform::{clamp_window_size, fit_window_to_monitor};

#[cfg(not(target_os = "android"))]
use crate::platform::build_tray_icon_rgba;
#[cfg(not(target_os = "android"))]
use slint::winit_030::{winit, EventResult, WinitWindowAccessor};
#[cfg(not(target_os = "android"))]
use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem};
#[cfg(not(target_os = "android"))]
use tray_icon::{Icon as TrayNativeIcon, TrayIcon, TrayIconBuilder, TrayIconEvent};

slint::include_modules!();

fn current_wib_label() -> String {
    let utc = chrono::Utc::now();
    let wib = utc + chrono::Duration::hours(7);
    format!("{} WIB", wib.format("%H:%M"))
}

#[cfg(target_os = "android")]
#[no_mangle]
pub fn android_main(app: slint::android::AndroidApp) {
    if let Some(dir) = app.internal_data_path() {
        crate::platform::set_android_data_dir(dir);
    }
    slint::android::init(app).expect("Failed to initialize Slint Android backend");
    let _ = run();
}

pub fn run() -> Result<(), slint::PlatformError> {
    // Select software renderer BEFORE creating the first window when Low-RAM Mode is saved,
    // preventing OS GPU OpenGL/Skia driver DLLs (~60-140 MB) from ever being loaded into RAM.
    #[cfg(not(target_os = "android"))]
    let boot_low_ram = {
        let prefs_path = crate::platform::app_data_dir().join("preferences.json");
        let saved = crate::platform::AppPreferences::load_from(&prefs_path);
        let env_override = std::env::var_os("SLINT_BACKEND")
            .map(|v| !v.is_empty())
            .unwrap_or(false);
        if saved.low_ram_mode && !env_override {
            slint::BackendSelector::new()
                .renderer_name("software".into())
                .select()
                .is_ok()
        } else {
            std::env::var("SLINT_BACKEND")
                .map(|v| v.to_ascii_lowercase().contains("software"))
                .unwrap_or(false)
        }
    };
    #[cfg(target_os = "android")]
    let boot_low_ram = false;

    let ui = AppWindow::new()?;
    ui.set_rust_connected(true);
    let (mut ctrl_inner, rx) = AppController::init().map_err(slint::PlatformError::Other)?;
    ctrl_inner.boot_low_ram = boot_low_ram;
    let ctrl: SharedController = Rc::new(RefCell::new(ctrl_inner));
    let anim_timer = Rc::new(Timer::default());
    let wake_anim_timer = {
        let timer_w = Rc::downgrade(&anim_timer);
        let ctrl_w = ctrl.clone();
        move || {
            if let Some(t) = timer_w.upgrade() {
                if t.interval() > Duration::from_millis(16) {
                    if let Ok(mut c) = ctrl_w.try_borrow_mut() {
                        c.last_frame = Instant::now();
                    }
                    t.set_interval(Duration::from_millis(16));
                }
            }
        }
    };

    // Bind persistent VecModels once so zero ModelRc allocations occur per frame.
    {
        let c = ctrl.borrow();
        ui.set_toasts(ModelRc::from(c.toasts_model.clone()));
        ui.set_kasi_particles(ModelRc::from(c.kasi_particles_model.clone()));
    }

    // Restore clamped window geometry from persisted preferences and fit to active monitor (desktop only).
    #[cfg(not(target_os = "android"))]
    {
        let (desired_w, desired_h, was_maximized) = {
            let c = ctrl.borrow();
            (
                c.prefs.window_width,
                c.prefs.window_height,
                c.prefs.window_maximized,
            )
        };
        // Set a conservative pre-run size so the window does not flash oversized on high-DPI displays
        // before the event loop creates the real winit window handle.
        let (clamped_w, clamped_h) = clamp_window_size(desired_w, desired_h);
        let init_w = clamped_w.min(1200);
        let init_h = clamped_h.min(680);
        ui.window()
            .set_size(slint::LogicalSize::new(init_w as f32, init_h as f32));
        ui.set_inspector_open(false);

        let ui_fit = ui.as_weak();
        let ctrl_fit = ctrl.clone();
        let _ = slint::spawn_local(async move {
            let Some(ui) = ui_fit.upgrade() else {
                return;
            };
            let Ok(win) = ui.window().winit_window().await else {
                return;
            };
            {
                let mut c = ctrl_fit.borrow_mut();
                c.os_dark_mode = matches!(win.theme(), Some(winit::window::Theme::Dark));
                if c.prefs.theme_mode == 2 {
                    c.apply_theme_to_ui(&ui);
                }
            }
            let mut fit_w = init_w;
            if let Some(mon) = win.current_monitor().or_else(|| win.primary_monitor()) {
                let mon_size = mon.size();
                let mon_pos = mon.position();
                let sf = mon.scale_factor();
                let (fw, fh, off_x, off_y) = fit_window_to_monitor(
                    desired_w,
                    desired_h,
                    mon_size.width,
                    mon_size.height,
                    sf,
                );
                fit_w = fw;
                ui.window()
                    .set_size(slint::LogicalSize::new(fit_w as f32, fh as f32));
                win.set_outer_position(winit::dpi::PhysicalPosition::new(
                    mon_pos.x + off_x,
                    mon_pos.y + off_y,
                ));
            }
            if was_maximized {
                win.set_maximized(true);
            }
            ui.set_inspector_open(fit_w >= 1340 || was_maximized);
        });
    }

    // Save clamped window geometry when closing (desktop only).
    #[cfg(not(target_os = "android"))]
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.window().on_close_requested(move || {
            if let Some(ui) = ui_w.upgrade() {
                let is_maximized = ui
                    .window()
                    .with_winit_window(|w| w.is_maximized())
                    .unwrap_or(false);
                let mut c = ctrl.borrow_mut();
                c.prefs.window_maximized = is_maximized;
                if !is_maximized {
                    let sf = ui.window().scale_factor().max(0.5);
                    let phys = ui.window().size();
                    let lw = (phys.width as f32 / sf).round() as u32;
                    let lh = (phys.height as f32 / sf).round() as u32;
                    let (cw, ch) = clamp_window_size(lw, lh);
                    c.prefs.window_width = cw;
                    c.prefs.window_height = ch;
                }
                c.save_prefs();
            }
            slint::CloseRequestResponse::HideWindow
        });
    }

    // Desktop-only winit window events (auto-privacy on blur & OS theme sync).
    #[cfg(not(target_os = "android"))]
    {
        let ctrl_ev = ctrl.clone();
        let ui_ev = ui.as_weak();
        let _ = ui.window().on_winit_window_event(move |_win, event| {
            match event {
                winit::event::WindowEvent::Focused(focused) => {
                    if let Some(ui) = ui_ev.upgrade() {
                        let changed = {
                            let mut c = ctrl_ev.borrow_mut();
                            let auto_blur = c.prefs.auto_privacy_blur;
                            let changed = c.auto_privacy.on_window_focus_changed(*focused, auto_blur);
                            if changed {
                                c.apply_privacy_to_ui(&ui);
                                c.refresh_palette_ui(&ui);
                            }
                            changed
                        };
                        let _ = changed;
                    }
                }
                winit::event::WindowEvent::ThemeChanged(theme) => {
                    if let Some(ui) = ui_ev.upgrade() {
                        let mut c = ctrl_ev.borrow_mut();
                        c.os_dark_mode = matches!(theme, winit::window::Theme::Dark);
                        if c.prefs.theme_mode == 2 {
                            c.apply_theme_to_ui(&ui);
                        }
                    }
                }
                _ => {}
            }
            EventResult::Propagate
        });
    }

    // Optional non-fatal desktop system tray icon.
    #[cfg(not(target_os = "android"))]
    let tray_state: Option<(TrayIcon, MenuId, MenuId, MenuId)> = (|| {
        let menu = Menu::new();
        let open_item = MenuItem::new("Buka Finkas", true, None);
        let privacy_item = MenuItem::new("Mode Privasi", true, None);
        let quit_item = MenuItem::new("Keluar", true, None);
        let open_id = open_item.id().clone();
        let privacy_id = privacy_item.id().clone();
        let quit_id = quit_item.id().clone();
        menu.append(&open_item).ok()?;
        menu.append(&privacy_item).ok()?;
        menu.append(&quit_item).ok()?;
        let (rgba, w, h) = build_tray_icon_rgba();
        let icon = TrayNativeIcon::from_rgba(rgba, w, h).ok()?;
        let tray = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip(format!("Finkas v{}", crate::controller::APP_VERSION))
            .with_icon(icon)
            .build()
            .ok()?;
        Some((tray, open_id, privacy_id, quit_id))
    })();

    ui.set_wib_clock(current_wib_label().into());
    {
        let mut c = ctrl.borrow_mut();
        c.apply_prefs_to_ui(&ui);
        c.sync_session_to_ui(&ui);
        c.sync_groups_to_ui(&ui);
        c.refresh_palette_ui(&ui);
        ui.set_splash_version_text(format!("v{}", crate::controller::APP_VERSION).into());
        ui.set_splash_status_text("Menyiapkan buku kas…".into());
        ui.set_splash_exit_progress(0.0);
        ui.set_splash_visible(c.splash_active);
        c.push_toast(
            &ui,
            0,
            &format!("Finkas Native v{} siap", crate::controller::APP_VERSION),
            "Menghubungkan ke server & cache lokal...",
            "",
        );
    }

    // ── Shell & Auth Callbacks ────────────────────────────────────────────────
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        let wake = wake_anim_timer.clone();
        ui.on_nav_selected(move |id| {
            ctrl.borrow_mut().kasi.wake();
            wake();
            if let Some(ui) = ui_w.upgrade() {
                match id {
                    4 => {
                        let is_super = {
                            let c = ctrl.borrow();
                            c.refresh_master_ui(&ui);
                            c.client.is_super_admin()
                        };
                        if is_super && ui.get_master_tab() >= 3 {
                            spawn_fetch_group_admin_list(&ctrl);
                            spawn_fetch_super_admins(&ctrl);
                        }
                    }
                    5 => {
                        ctrl.borrow().refresh_queue_ui(&ui);
                    }
                    6 => {
                        let is_super = ctrl.borrow().client.is_super_admin();
                        if is_super {
                            spawn_fetch_audit_log(&ctrl, &ui);
                        }
                    }
                    7 => {
                        if ui.get_is_desktop() && ui.get_inspector_mode() == "theme" {
                            ui.set_inspector_open(false);
                        }
                        ctrl.borrow().refresh_settings_ui(&ui);
                    }
                    _ => {}
                }
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        let wake = wake_anim_timer.clone();
        ui.on_group_selected(move |gid| {
            wake();
            if let Some(ui) = ui_w.upgrade() {
                request_switch_group(&ctrl, &ui, gid.as_str(), false);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        let wake = wake_anim_timer.clone();
        ui.on_refresh_requested(move || {
            wake();
            if let Some(ui) = ui_w.upgrade() {
                let gid = ctrl.borrow().active_group_id.clone();
                if gid.is_empty() {
                    spawn_boot(&ctrl);
                } else {
                    spawn_fetch_group_data(&ctrl, &ui, gid, false);
                }
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        ui.on_open_login_requested(move || {
            if let Some(ui) = ui_w.upgrade() {
                ui.set_login_error("".into());
                ui.set_login_open(true);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_toggle_role_preview(move || {
            if let Some(ui) = ui_w.upgrade() {
                let mut c = ctrl.borrow_mut();
                let snap = c.client.session_snapshot();
                let next = if snap.admin_view_mode == "admin" {
                    "anggota"
                } else {
                    if !snap.is_admin {
                        return;
                    }
                    "admin"
                };
                c.client.set_admin_view_mode(next);
                c.sync_session_to_ui(&ui);
                if next == "admin" && ui.get_is_desktop() {
                    ui.set_inspector_mode("priorities".into());
                    c.refresh_priority_members_ui(&ui);
                } else if next != "admin" {
                    c.editing_trx_id.clear();
                    c.editing_orig_nominal = 0;
                    c.editing_orig_is_income = true;
                    c.history_bulk_selection.clear();
                    c.composer_desired_members.clear();
                    c.composer_selected_members.clear();
                    c.composer_member_search.clear();
                    c.pending_delete_trx_id.clear();
                    c.pending_confirm = PendingConfirm::None;
                    c.pending_clear_bulk_on_save = false;
                    c.reopen_modal_on_error = 0;
                    ui.set_composer_member_search("".into());
                    ui.set_confirm_open(false);
                    ui.set_composer_modal_open(false);
                    ui.set_quickpay_open(false);
                    if matches!(
                        ui.get_inspector_mode().as_str(),
                        "composer" | "edit-trx" | "priorities"
                    ) {
                        ui.set_inspector_mode("theme".into());
                    }
                    c.refresh_history_ui(&ui);
                    c.refresh_composer_ui(&ui);
                }
                c.refresh_palette_ui(&ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_logout_requested(move || {
            if let Some(ui) = ui_w.upgrade() {
                handle_request_logout(&ctrl, &ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_open_new_composer(move || {
            if let Some(ui) = ui_w.upgrade() {
                if !ctrl.borrow().is_effective_admin() {
                    return;
                }
                let tab = ui.get_composer_active_tab().clamp(0, 1);
                open_composer_modal_tab(&ctrl, &ui, tab, true, false, "", None, None);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_open_command_palette(move || {
            if let Some(ui) = ui_w.upgrade() {
                ui.set_palette_query("".into());
                ctrl.borrow().refresh_palette_ui(&ui);
                ui.set_palette_open(true);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_update_banner_clicked(move || {
            if let Some(ui) = ui_w.upgrade() {
                handle_open_update_url(&ctrl, &ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_toggle_sidebar_collapsed(move || {
            if let Some(ui) = ui_w.upgrade() {
                let mut c = ctrl.borrow_mut();
                c.prefs.sidebar_collapsed = !c.prefs.sidebar_collapsed;
                c.save_prefs();
                ui.set_sidebar_collapsed(c.prefs.sidebar_collapsed);
            }
        });
    }

    // ── Theme & Preferences Callbacks ─────────────────────────────────────────
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_toggle_palette(move |idx| {
            if let Some(ui) = ui_w.upgrade() {
                let mut c = ctrl.borrow_mut();
                c.prefs.palette_index = idx.clamp(0, 3);
                c.save_prefs();
                ui.global::<Theme>().set_palette_index(c.prefs.palette_index);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_toggle_dark_mode(move || {
            if let Some(ui) = ui_w.upgrade() {
                let mut c = ctrl.borrow_mut();
                let next_dark = !c.effective_dark_mode();
                c.prefs.theme_mode = if next_dark { 1 } else { 0 };
                c.apply_theme_to_ui(&ui);
                c.save_prefs();
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_toggle_privacy_mode(move || {
            if let Some(ui) = ui_w.upgrade() {
                let mut c = ctrl.borrow_mut();
                c.prefs.privacy_mode = !c.prefs.privacy_mode;
                c.save_prefs();
                c.apply_privacy_to_ui(&ui);
                c.refresh_palette_ui(&ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_toggle_reduced_motion(move || {
            if let Some(ui) = ui_w.upgrade() {
                let mut c = ctrl.borrow_mut();
                c.prefs.reduced_motion = !c.prefs.reduced_motion;
                c.save_prefs();
                ui.global::<Theme>()
                    .set_reduced_motion(c.prefs.reduced_motion);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_toggle_ambient(move || {
            if let Some(ui) = ui_w.upgrade() {
                let mut c = ctrl.borrow_mut();
                c.prefs.ambient_enabled = !c.prefs.ambient_enabled;
                c.save_prefs();
                ui.global::<Theme>()
                    .set_ambient_enabled(c.prefs.ambient_enabled);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_select_ambient_style(move |idx| {
            if let Some(ui) = ui_w.upgrade() {
                let mut c = ctrl.borrow_mut();
                c.prefs.ambient_style = idx.clamp(0, 4);
                if !c.prefs.ambient_enabled {
                    c.prefs.ambient_enabled = true;
                }
                c.save_prefs();
                let theme = ui.global::<Theme>();
                theme.set_ambient_enabled(c.prefs.ambient_enabled);
                theme.set_ambient_style(c.prefs.ambient_style);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_toggle_show_splash_screen(move || {
            if let Some(ui) = ui_w.upgrade() {
                let mut c = ctrl.borrow_mut();
                c.prefs.show_splash_screen = !c.prefs.show_splash_screen;
                c.save_prefs();
                ui.set_show_splash_screen(c.prefs.show_splash_screen);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        let wake = wake_anim_timer.clone();
        ui.on_preview_splash_requested(move || {
            if let Some(ui) = ui_w.upgrade() {
                {
                    let mut c = ctrl.borrow_mut();
                    c.splash_active = true;
                    c.splash_data_ready = true;
                    c.splash_elapsed_ms = 0.0;
                    c.splash_exit_ms = 0.0;
                    c.splash_skip_requested = false;
                    c.splash_frames_seen = 0;
                }
                ui.set_splash_status_text("Pratinjau layar pembuka…".into());
                ui.set_splash_exit_progress(0.0);
                ui.set_splash_visible(true);
                wake();
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let wake = wake_anim_timer.clone();
        ui.on_splash_skip_requested(move || {
            ctrl.borrow_mut().splash_skip_requested = true;
            wake();
        });
    }

    // ── Dues Matrix Callbacks ─────────────────────────────────────────────────
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_dues_year_stepped(move |delta| {
            if let Some(ui) = ui_w.upgrade() {
                step_dues_year(&ctrl, &ui, delta);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_dues_search_changed(move |q| {
            if let Some(ui) = ui_w.upgrade() {
                let mut c = ctrl.borrow_mut();
                c.dues_search = q.to_string();
                c.refresh_dues_ui(&ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_dues_filter_changed(move |mode| {
            if let Some(ui) = ui_w.upgrade() {
                let mut c = ctrl.borrow_mut();
                c.dues_filter_mode = mode;
                ui.set_dues_filter_mode(mode);
                c.refresh_dues_ui(&ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_toggle_member_check(move |mid| {
            if let Some(ui) = ui_w.upgrade() {
                let mut c = ctrl.borrow_mut();
                c.bulk_selection.toggle(mid.as_str());
                c.refresh_dues_ui(&ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_select_all_visible_members(move || {
            if let Some(ui) = ui_w.upgrade() {
                let mut c = ctrl.borrow_mut();
                let payload = build_dues_view(
                    &c.ledger,
                    c.dues_year,
                    &c.dues_search,
                    c.dues_filter_mode,
                    &c.bulk_selection,
                    chrono::Utc::now(),
                );
                let visible_ids: Vec<String> = payload.rows.into_iter().map(|r| r.member_id).collect();
                c.bulk_selection.select_all(visible_ids);
                c.refresh_dues_ui(&ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_clear_bulk_selection(move || {
            if let Some(ui) = ui_w.upgrade() {
                let mut c = ctrl.borrow_mut();
                c.bulk_selection.clear();
                c.refresh_dues_ui(&ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_open_bulk_composer(move || {
            if let Some(ui) = ui_w.upgrade() {
                if !ctrl.borrow().is_effective_admin() {
                    return;
                }
                open_composer_for_bulk(&ctrl, &ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_dues_cell_clicked(move |mid, m_idx, year, sc| {
            if let Some(ui) = ui_w.upgrade() {
                handle_dues_cell_clicked(&ctrl, &ui, mid.as_str(), m_idx, year, sc);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_dues_member_clicked(move |mid| {
            if let Some(ui) = ui_w.upgrade() {
                ui.set_inspector_open(true);
                ui.set_inspector_mode("member".into());
                ctrl.borrow_mut().populate_member_inspector(&ui, mid.as_str());
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_print_annual_recap(move || {
            if let Some(ui) = ui_w.upgrade() {
                handle_print_annual_recap(&ctrl, &ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_copy_wa_reminder(move || {
            if let Some(ui) = ui_w.upgrade() {
                handle_copy_wa_reminder(&ctrl, &ui);
            }
        });
    }

    // ── History Callbacks ─────────────────────────────────────────────────────
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_history_search_changed(move |q| {
            if let Some(ui) = ui_w.upgrade() {
                let mut c = ctrl.borrow_mut();
                c.history_search = q.to_string();
                c.refresh_history_ui(&ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_history_flow_changed(move |mode| {
            if let Some(ui) = ui_w.upgrade() {
                let mut c = ctrl.borrow_mut();
                c.history_flow_filter = mode;
                ui.set_history_flow_filter(mode);
                c.refresh_history_ui(&ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_history_category_changed(move |cid| {
            if let Some(ui) = ui_w.upgrade() {
                let mut c = ctrl.borrow_mut();
                c.history_category_filter = cid.to_string();
                c.refresh_history_ui(&ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_history_month_stepped(move |delta| {
            if let Some(ui) = ui_w.upgrade() {
                let mut c = ctrl.borrow_mut();
                let next = if c.history_month_filter.is_empty() {
                    c.report_month_key.clone()
                } else {
                    step_month_key(&c.history_month_filter, delta)
                };
                c.history_month_filter = next;
                c.refresh_history_ui(&ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_history_month_cleared(move || {
            if let Some(ui) = ui_w.upgrade() {
                let mut c = ctrl.borrow_mut();
                c.history_month_filter.clear();
                c.refresh_history_ui(&ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_history_toggle_row_check(move |id| {
            if let Some(ui) = ui_w.upgrade() {
                let mut c = ctrl.borrow_mut();
                c.history_bulk_selection.toggle(id.as_str());
                c.refresh_history_ui(&ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_history_toggle_select_all(move || {
            if let Some(ui) = ui_w.upgrade() {
                let mut c = ctrl.borrow_mut();
                let (raw, _) = filter_history(
                    &c.ledger,
                    &c.history_search,
                    c.history_flow_filter,
                    &c.history_category_filter,
                    &c.history_month_filter,
                );
                let visible_ids: Vec<String> =
                    raw.into_iter().map(|t| t.id_transaksi).collect();
                let all_checked = !visible_ids.is_empty()
                    && visible_ids
                        .iter()
                        .all(|id| c.history_bulk_selection.contains(id));
                if all_checked {
                    for id in visible_ids {
                        c.history_bulk_selection.set(&id, false);
                    }
                } else {
                    c.history_bulk_selection.select_all(visible_ids);
                }
                c.refresh_history_ui(&ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_history_bulk_clear(move || {
            if let Some(ui) = ui_w.upgrade() {
                let mut c = ctrl.borrow_mut();
                c.history_bulk_selection.clear();
                c.refresh_history_ui(&ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_history_bulk_delete_requested(move || {
            if let Some(ui) = ui_w.upgrade() {
                handle_history_bulk_delete_requested(&ctrl, &ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_history_row_clicked(move |tid| {
            if let Some(ui) = ui_w.upgrade() {
                ui.set_inspector_open(true);
                ui.set_inspector_mode("receipt".into());
                ctrl.borrow_mut()
                    .populate_receipt_inspector(&ui, tid.as_str());
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_export_history_csv(move || {
            if let Some(ui) = ui_w.upgrade() {
                handle_export_history_csv(&ctrl, &ui);
            }
        });
    }

    // ── Stats & Cash Report Callbacks ─────────────────────────────────────────
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_stats_year_stepped(move |delta| {
            if let Some(ui) = ui_w.upgrade() {
                step_stats_year(&ctrl, &ui, delta);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_report_month_stepped(move |delta| {
            if let Some(ui) = ui_w.upgrade() {
                step_report_month(&ctrl, &ui, delta);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_export_report_csv(move || {
            if let Some(ui) = ui_w.upgrade() {
                handle_export_report_csv(&ctrl, &ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_print_report_html(move || {
            if let Some(ui) = ui_w.upgrade() {
                handle_print_report_html(&ctrl, &ui);
            }
        });
    }

    // ── Phase 3B: Master Data Callbacks ───────────────────────────────────────
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_master_tab_changed(move |idx| {
            if let Some(ui) = ui_w.upgrade() {
                ui.set_master_editing_member_id("".into());
                ui.set_master_selected_group_admin_id("".into());
                ui.set_master_member_error("".into());
                ui.set_master_member_edit_error("".into());
                ui.set_master_cat_error("".into());
                ui.set_master_rules_error("".into());
                ui.set_master_group_error("".into());
                ui.set_master_superadmin_error("".into());
                let is_super = ctrl.borrow().client.is_super_admin();
                if is_super && idx >= 3 {
                    spawn_fetch_group_admin_list(&ctrl);
                    spawn_fetch_super_admins(&ctrl);
                } else {
                    ctrl.borrow().refresh_master_ui(&ui);
                }
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_master_member_search_changed(move |q| {
            if let Some(ui) = ui_w.upgrade() {
                let mut c = ctrl.borrow_mut();
                c.master_member_search = q.to_string();
                c.refresh_master_ui(&ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_master_add_member(move |nama, wa| {
            if let Some(ui) = ui_w.upgrade() {
                handle_master_add_member(&ctrl, &ui, nama.as_str(), wa.as_str());
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_master_toggle_member_status(move |id, st| {
            if let Some(ui) = ui_w.upgrade() {
                handle_master_toggle_member_status(&ctrl, &ui, id.as_str(), st.as_str());
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_master_save_member_edit(move |id, nama, wa| {
            if let Some(ui) = ui_w.upgrade() {
                handle_master_save_member_edit(&ctrl, &ui, id.as_str(), nama.as_str(), wa.as_str());
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_master_open_member_wa(move |wa| {
            if let Some(ui) = ui_w.upgrade() {
                handle_master_open_member_wa(&ctrl, &ui, wa.as_str());
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_master_open_member_book(move |mid| {
            if let Some(ui) = ui_w.upgrade() {
                ui.set_inspector_open(true);
                ui.set_inspector_mode("member".into());
                ctrl.borrow_mut().populate_member_inspector(&ui, mid.as_str());
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_master_request_delete_member(move |id, nama| {
            if let Some(ui) = ui_w.upgrade() {
                handle_master_request_delete_member(&ctrl, &ui, id.as_str(), nama.as_str());
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_master_add_category(move |nama, is_inc| {
            if let Some(ui) = ui_w.upgrade() {
                handle_master_add_category(&ctrl, &ui, nama.as_str(), is_inc);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_master_request_delete_category(move |id, nama| {
            if let Some(ui) = ui_w.upgrade() {
                handle_master_request_delete_category(&ctrl, &ui, id.as_str(), nama.as_str());
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_master_save_monthly_fee(move |val| {
            if let Some(ui) = ui_w.upgrade() {
                handle_master_save_monthly_fee(&ctrl, &ui, val.as_str());
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_master_save_kas_start(move |val| {
            if let Some(ui) = ui_w.upgrade() {
                handle_master_save_kas_start(&ctrl, &ui, val.as_str());
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_master_add_skipped_month(move |val| {
            if let Some(ui) = ui_w.upgrade() {
                handle_master_add_skipped_month(&ctrl, &ui, val.as_str());
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        ui.on_master_remove_skipped_month(move |code| {
            handle_master_remove_skipped_month(&ctrl, code.as_str());
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_master_save_payment_account(move |b, num, h, wa| {
            if let Some(ui) = ui_w.upgrade() {
                handle_master_save_payment_account(
                    &ctrl,
                    &ui,
                    b.as_str(),
                    num.as_str(),
                    h.as_str(),
                    wa.as_str(),
                );
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        ui.on_master_refresh_super_admin_data(move || {
            spawn_fetch_group_admin_list(&ctrl);
            spawn_fetch_super_admins(&ctrl);
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_master_create_group(move |nama, pin, email, pw, skip| {
            if let Some(ui) = ui_w.upgrade() {
                spawn_group_admin_create(
                    &ctrl,
                    &ui,
                    nama.to_string(),
                    pin.to_string(),
                    email.to_string(),
                    pw.to_string(),
                    skip,
                );
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_master_rename_group(move |id, nama| {
            if let Some(ui) = ui_w.upgrade() {
                spawn_group_admin_rename(&ctrl, &ui, id.to_string(), nama.to_string());
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_master_set_group_pin(move |id, pin| {
            if let Some(ui) = ui_w.upgrade() {
                spawn_group_admin_set_pin(&ctrl, &ui, id.to_string(), pin.to_string());
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_master_set_group_credentials(move |id, email, pw| {
            if let Some(ui) = ui_w.upgrade() {
                spawn_group_admin_set_credentials(
                    &ctrl,
                    &ui,
                    id.to_string(),
                    email.to_string(),
                    pw.to_string(),
                );
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_master_request_delete_group(move |id, nama| {
            if let Some(ui) = ui_w.upgrade() {
                handle_master_request_delete_group(&ctrl, &ui, id.as_str(), nama.as_str());
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_master_add_super_admin(move |email| {
            if let Some(ui) = ui_w.upgrade() {
                spawn_add_super_admin(&ctrl, &ui, email.to_string());
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_master_request_revoke_super_admin(move |email| {
            if let Some(ui) = ui_w.upgrade() {
                handle_master_request_revoke_super_admin(&ctrl, &ui, email.as_str());
            }
        });
    }

    // ── Phase 3B: Offline Queue Callbacks ─────────────────────────────────────
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_queue_refresh_requested(move || {
            if let Some(ui) = ui_w.upgrade() {
                ctrl.borrow().refresh_queue_ui(&ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_queue_sync_requested(move || {
            if let Some(ui) = ui_w.upgrade() {
                spawn_sync_queue(&ctrl, &ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_queue_delete_item(move |id| {
            if let Some(ui) = ui_w.upgrade() {
                handle_queue_delete_item(&ctrl, &ui, id);
            }
        });
    }

    // ── Phase 3B: Audit Log Callbacks ─────────────────────────────────────────
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_audit_refresh_requested(move || {
            if let Some(ui) = ui_w.upgrade() {
                spawn_fetch_audit_log(&ctrl, &ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_audit_category_changed(move |cat| {
            if let Some(ui) = ui_w.upgrade() {
                let mut c = ctrl.borrow_mut();
                c.audit_category_filter = cat;
                c.refresh_audit_ui(&ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_audit_search_changed(move |q| {
            if let Some(ui) = ui_w.upgrade() {
                let mut c = ctrl.borrow_mut();
                c.audit_search = q.to_string();
                c.refresh_audit_ui(&ui);
            }
        });
    }

    // ── Phase 3B: Settings, Backup & Update Callbacks ─────────────────────────
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_set_theme_mode(move |mode| {
            if let Some(ui) = ui_w.upgrade() {
                let mut c = ctrl.borrow_mut();
                c.prefs.theme_mode = mode.clamp(0, 2);
                c.apply_theme_to_ui(&ui);
                c.save_prefs();
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_set_compact_mode(move |mode| {
            if let Some(ui) = ui_w.upgrade() {
                let mut c = ctrl.borrow_mut();
                c.prefs.compact_numbers = mode == 1;
                ui.set_compact_mode(if c.prefs.compact_numbers { 1 } else { 0 });
                c.save_prefs();
                ui.set_kpi_saldo_text(c.format_kpi_amount(c.saldo_roll.current).into());
                ui.set_kpi_masuk_text(c.format_kpi_amount(c.masuk_roll.current).into());
                ui.set_kpi_keluar_text(c.format_kpi_amount(c.keluar_roll.current).into());
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_toggle_auto_privacy_blur(move || {
            if let Some(ui) = ui_w.upgrade() {
                let mut c = ctrl.borrow_mut();
                c.prefs.auto_privacy_blur = !c.prefs.auto_privacy_blur;
                let auto_blur = c.prefs.auto_privacy_blur;
                c.auto_privacy.on_setting_changed(auto_blur);
                c.save_prefs();
                c.apply_privacy_to_ui(&ui);
                c.refresh_palette_ui(&ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_toggle_low_ram_mode(move || {
            if let Some(ui) = ui_w.upgrade() {
                let mut c = ctrl.borrow_mut();
                c.prefs.low_ram_mode = !c.prefs.low_ram_mode;
                let enabled = c.prefs.low_ram_mode;
                let needs_restart = enabled != c.boot_low_ram;
                c.save_prefs();
                ui.set_low_ram_mode(enabled);
                ui.set_low_ram_restart_needed(needs_restart);
                if needs_restart {
                    let msg = if enabled {
                        "Mode Hemat RAM disimpan — klik Mulai Ulang Sekarang untuk menerapkan."
                    } else {
                        "Akselerasi GPU 60 FPS disimpan — klik Mulai Ulang Sekarang untuk menerapkan."
                    };
                    c.push_toast(&ui, 0, "Perlu Mulai Ulang", msg, "");
                }
            }
        });
    }
    #[cfg(not(target_os = "android"))]
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_restart_app_requested(move || {
            if let Some(ui) = ui_w.upgrade() {
                let is_maximized = ui
                    .window()
                    .with_winit_window(|w| w.is_maximized())
                    .unwrap_or(false);
                let mut c = ctrl.borrow_mut();
                c.prefs.window_maximized = is_maximized;
                if !is_maximized {
                    let sf = ui.window().scale_factor().max(0.5);
                    let phys = ui.window().size();
                    let lw = (phys.width as f32 / sf).round() as u32;
                    let lh = (phys.height as f32 / sf).round() as u32;
                    let (cw, ch) = clamp_window_size(lw, lh);
                    c.prefs.window_width = cw;
                    c.prefs.window_height = ch;
                }
                c.save_prefs();
            }
            let spawned = std::env::current_exe().ok().and_then(|exe| {
                let mut cmd = std::process::Command::new(exe);
                cmd.env_remove("SLINT_BACKEND");
                cmd.spawn().ok()
            });
            if spawned.is_some() {
                let _ = slint::quit_event_loop();
            } else if let Some(ui) = ui_w.upgrade() {
                ctrl.borrow_mut().push_toast(
                    &ui,
                    3,
                    "Gagal Mulai Ulang",
                    "Tutup lalu buka kembali Finkas secara manual untuk menerapkan perubahan.",
                    "",
                );
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_settings_pick_backup_folder(move || {
            if let Some(ui) = ui_w.upgrade() {
                handle_pick_backup_folder(&ctrl, &ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_settings_save_backup_config(move |enabled, iv, mx| {
            if let Some(ui) = ui_w.upgrade() {
                handle_save_backup_config(&ctrl, &ui, enabled, iv.as_str(), mx.as_str());
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_settings_run_backup_now(move || {
            if let Some(ui) = ui_w.upgrade() {
                handle_run_backup_now(&ctrl, &ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_settings_export_snapshot(move || {
            if let Some(ui) = ui_w.upgrade() {
                spawn_export_snapshot(&ctrl, &ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_settings_restore_snapshot(move || {
            if let Some(ui) = ui_w.upgrade() {
                handle_restore_snapshot(&ctrl, &ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_settings_check_updates(move || {
            if let Some(ui) = ui_w.upgrade() {
                spawn_check_updates(&ctrl, &ui);
            }
        });
    }

    // ── Inspector Callbacks ───────────────────────────────────────────────────
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_inspector_copy_receipt(move || {
            if let Some(ui) = ui_w.upgrade() {
                handle_copy_receipt(&ctrl, &ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_inspector_print_receipt(move || {
            if let Some(ui) = ui_w.upgrade() {
                handle_print_receipt(&ctrl, &ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_inspector_upload_attachment(move || {
            if let Some(ui) = ui_w.upgrade() {
                spawn_upload_attachment(&ctrl, &ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        ui.on_inspector_download_attachment(move || {
            spawn_download_attachment(&ctrl);
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_inspector_delete_attachment(move || {
            if let Some(ui) = ui_w.upgrade() {
                handle_request_delete_attachment(&ctrl, &ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_inspector_begin_edit(move || {
            if let Some(ui) = ui_w.upgrade() {
                if !ctrl.borrow().is_effective_admin() {
                    return;
                }
                handle_begin_edit(&ctrl, &ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_inspector_request_delete(move || {
            if let Some(ui) = ui_w.upgrade() {
                handle_request_delete(&ctrl, &ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_inspector_copy_member_wa(move || {
            if let Some(ui) = ui_w.upgrade() {
                handle_copy_member_wa(&ctrl, &ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_inspector_copy_self_pay(move || {
            if let Some(ui) = ui_w.upgrade() {
                handle_copy_self_pay(&ctrl, &ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_inspector_quick_pay_member(move || {
            if let Some(ui) = ui_w.upgrade() {
                let (is_admin, mid, year) = {
                    let c = ctrl.borrow();
                    (
                        c.is_effective_admin(),
                        c.selected_member_id.clone(),
                        c.dues_year,
                    )
                };
                if !is_admin {
                    return;
                }
                if !mid.is_empty() {
                    open_quickpay_modal(&ctrl, &ui, &mid, None, year);
                }
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_inspector_member_cell_clicked(move |mid, m_idx, year, sc| {
            if let Some(ui) = ui_w.upgrade() {
                handle_dues_cell_clicked(&ctrl, &ui, mid.as_str(), m_idx, year, sc);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_inspector_member_trx_clicked(move |tid| {
            if let Some(ui) = ui_w.upgrade() {
                ui.set_inspector_open(true);
                ui.set_inspector_mode("receipt".into());
                ctrl.borrow_mut()
                    .populate_receipt_inspector(&ui, tid.as_str());
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_inspector_submit_composer(move || {
            if let Some(ui) = ui_w.upgrade() {
                handle_submit_composer(&ctrl, &ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_inspector_submit_edit(move || {
            if let Some(ui) = ui_w.upgrade() {
                submit_edit_trx(&ctrl, &ui);
            }
        });
    }

    // ── Priorities & Stage 2 Frosted Modal Callbacks ──────────────────────────
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_priority_quickpay(move |mid, m_idx, year| {
            if let Some(ui) = ui_w.upgrade() {
                if !ctrl.borrow().is_effective_admin() {
                    return;
                }
                open_quickpay_modal(&ctrl, &ui, mid.as_str(), Some(m_idx.clamp(0, 11) as usize), year);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_priority_open_composer_tab(move |tab, is_inc| {
            if let Some(ui) = ui_w.upgrade() {
                if !ctrl.borrow().is_effective_admin() {
                    return;
                }
                open_composer_modal_tab(&ctrl, &ui, tab, is_inc, false, "", None, None);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_composer_tab_changed(move |tab| {
            if let Some(ui) = ui_w.upgrade() {
                handle_composer_tab_changed(&ctrl, &ui, tab);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        let wake = wake_anim_timer.clone();
        ui.on_composer_step_next(move || {
            wake();
            if let Some(ui) = ui_w.upgrade() {
                handle_composer_step_next(&ctrl, &ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_composer_step_changed(move |step| {
            if let Some(ui) = ui_w.upgrade() {
                handle_composer_step_changed(&ctrl, &ui, step);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_composer_nominal_changed(move |_v| {
            if let Some(ui) = ui_w.upgrade() {
                handle_composer_nominal_changed(&ctrl, &ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_composer_period_changed(move || {
            if let Some(ui) = ui_w.upgrade() {
                handle_composer_period_changed(&ctrl, &ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_composer_category_selected(move |_id| {
            if let Some(ui) = ui_w.upgrade() {
                handle_composer_option_changed(&ctrl, &ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_composer_member_option_selected(move |_id| {
            if let Some(ui) = ui_w.upgrade() {
                handle_composer_option_changed(&ctrl, &ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_composer_toggle_member(move |id| {
            if let Some(ui) = ui_w.upgrade() {
                handle_composer_toggle_member(&ctrl, &ui, id.as_str());
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_composer_select_overdue(move || {
            if let Some(ui) = ui_w.upgrade() {
                handle_composer_select_overdue(&ctrl, &ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_composer_select_all(move || {
            if let Some(ui) = ui_w.upgrade() {
                handle_composer_select_all(&ctrl, &ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_composer_clear_members(move || {
            if let Some(ui) = ui_w.upgrade() {
                handle_composer_clear_members(&ctrl, &ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        ui.on_composer_modal_closed(move || {
            ctrl.borrow_mut().pending_clear_bulk_on_save = false;
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_composer_member_search_changed(move |q| {
            if let Some(ui) = ui_w.upgrade() {
                handle_composer_member_search_changed(&ctrl, &ui, q.as_str());
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_composer_flow_changed(move |is_inc| {
            if let Some(ui) = ui_w.upgrade() {
                handle_composer_flow_changed(&ctrl, &ui, is_inc);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        let wake = wake_anim_timer.clone();
        ui.on_composer_submit_iuran(move || {
            wake();
            if let Some(ui) = ui_w.upgrade() {
                submit_iuran_modal(&ctrl, &ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        let wake = wake_anim_timer.clone();
        ui.on_composer_submit_ops(move || {
            wake();
            if let Some(ui) = ui_w.upgrade() {
                submit_ops_modal(&ctrl, &ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        let wake = wake_anim_timer.clone();
        ui.on_composer_submit_edit(move || {
            wake();
            if let Some(ui) = ui_w.upgrade() {
                submit_edit_trx(&ctrl, &ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_quickpay_toggle_month(move |m_idx| {
            if let Some(ui) = ui_w.upgrade() {
                handle_quickpay_toggle_month(&ctrl, &ui, m_idx);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_quickpay_select_all_overdue(move || {
            if let Some(ui) = ui_w.upgrade() {
                handle_quickpay_select_all_overdue(&ctrl, &ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_quickpay_select_single_next(move || {
            if let Some(ui) = ui_w.upgrade() {
                handle_quickpay_select_single_next(&ctrl, &ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_quickpay_nominal_changed(move |_v| {
            if let Some(ui) = ui_w.upgrade() {
                handle_quickpay_nominal_changed(&ctrl, &ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        let wake = wake_anim_timer.clone();
        ui.on_quickpay_submit(move || {
            wake();
            if let Some(ui) = ui_w.upgrade() {
                submit_quickpay(&ctrl, &ui);
            }
        });
    }

    // ── Dialog Callbacks ──────────────────────────────────────────────────────
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_palette_query_changed(move |_q| {
            if let Some(ui) = ui_w.upgrade() {
                ctrl.borrow().refresh_palette_ui(&ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_palette_result_selected(move |id| {
            if let Some(ui) = ui_w.upgrade() {
                handle_palette_select(&ctrl, &ui, id.as_str());
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        let wake = wake_anim_timer.clone();
        ui.on_login_submit(move |email, password| {
            wake();
            if let Some(ui) = ui_w.upgrade() {
                handle_request_admin_login(&ctrl, &ui, email.to_string(), password.to_string());
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        let wake = wake_anim_timer.clone();
        ui.on_login_google_requested(move || {
            wake();
            if let Some(ui) = ui_w.upgrade() {
                handle_request_google_login(&ctrl, &ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_login_google_cancelled(move || {
            if let Some(ui) = ui_w.upgrade() {
                handle_cancel_google_login(&ctrl, &ui);
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        ui.on_pin_edited(move |raw| {
            if let Some(ui) = ui_w.upgrade() {
                handle_pin_edited(&ui, raw.as_str());
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        let wake = wake_anim_timer.clone();
        ui.on_pin_submit(move |pin| {
            wake();
            if let Some(ui) = ui_w.upgrade() {
                spawn_verify_pin(&ctrl, &ui, pin.to_string());
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        let wake = wake_anim_timer.clone();
        ui.on_confirm_accepted(move || {
            wake();
            if let Some(ui) = ui_w.upgrade() {
                handle_confirm_accepted(&ctrl, &ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        ui.on_confirm_dismissed(move || {
            let mut c = ctrl.borrow_mut();
            c.pending_delete_trx_id.clear();
            c.pending_confirm = PendingConfirm::None;
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        let wake = wake_anim_timer.clone();
        ui.on_escape_pressed(move || {
            if let Some(ui) = ui_w.upgrade() {
                let splash_open = ctrl.borrow().splash_active;
                if splash_open {
                    ctrl.borrow_mut().splash_skip_requested = true;
                    wake();
                } else if ui.get_confirm_open() {
                    ui.set_confirm_open(false);
                    let mut c = ctrl.borrow_mut();
                    c.pending_delete_trx_id.clear();
                    c.pending_confirm = PendingConfirm::None;
                } else if ui.get_attachment_lightbox_open() {
                    ui.set_attachment_lightbox_open(false);
                } else if ui.get_quickpay_open() {
                    ui.set_quickpay_open(false);
                } else if ui.get_composer_modal_open() {
                    ui.set_composer_modal_open(false);
                    ctrl.borrow_mut().pending_clear_bulk_on_save = false;
                } else if ui.get_palette_open() {
                    ui.set_palette_open(false);
                } else if ui.get_login_open() {
                    ui.set_login_open(false);
                    handle_cancel_google_login(&ctrl, &ui);
                } else if ui.get_pin_open() {
                    ui.set_pin_open(false);
                } else if ui.get_group_picker_open() {
                    ui.set_group_picker_open(false);
                } else if ui.get_mobile_more_open() {
                    ui.set_mobile_more_open(false);
                } else if ui.get_workspace_gate_open() {
                    ui.set_workspace_gate_open(false);
                } else if ui.get_inspector_open() && ui.get_inspector_mode() != "theme" {
                    let is_admin_desk =
                        ui.get_is_desktop() && ctrl.borrow().is_effective_admin();
                    if is_admin_desk && ui.get_inspector_mode() != "priorities" {
                        ui.set_inspector_mode("priorities".into());
                    } else {
                        ui.set_inspector_mode("theme".into());
                    }
                }
            }
        });
    }

    // ── Toast Callbacks ───────────────────────────────────────────────────────
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_dismiss_toast(move |id| {
            let mut c = ctrl.borrow_mut();
            c.toasts.dismiss(id);
            c.toast_paths.remove(&id);
            c.sync_toasts();
            let _ = &ui_w;
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_toast_action_clicked(move |id| {
            if let Some(ui) = ui_w.upgrade() {
                handle_reveal_toast_path(&ctrl, &ui, id);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        ui.on_toast_hover_changed(move |id, hovered| {
            ctrl.borrow_mut().toasts.set_hovered(id, hovered);
        });
    }

    // ── Kasi Mascot & Pointer Callbacks ───────────────────────────────────────
    {
        let ctrl = ctrl.clone();
        let wake = wake_anim_timer.clone();
        ui.on_kasi_booped(move || {
            ctrl.borrow_mut().kasi.on_boop();
            wake();
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        let wake = wake_anim_timer.clone();
        ui.on_kasi_toggle_halo(move || {
            let mut c = ctrl.borrow_mut();
            c.kasi.halo_open = !c.kasi.halo_open;
            if let Some(ui) = ui_w.upgrade() {
                c.kasi_ui_cache.halo_open = c.kasi.halo_open;
                ui.set_kasi_halo_open(c.kasi.halo_open);
            }
            wake();
        });
    }
    {
        let ctrl = ctrl.clone();
        let wake = wake_anim_timer.clone();
        ui.on_kasi_action_pet(move || {
            ctrl.borrow_mut().kasi.action_pet();
            wake();
        });
    }
    {
        let ctrl = ctrl.clone();
        let wake = wake_anim_timer.clone();
        ui.on_kasi_action_coin(move || {
            ctrl.borrow_mut().kasi.action_coin();
            wake();
        });
    }
    {
        let ctrl = ctrl.clone();
        let wake = wake_anim_timer.clone();
        ui.on_kasi_action_fish(move || {
            ctrl.borrow_mut().kasi.action_fish();
            wake();
        });
    }
    {
        let ctrl = ctrl.clone();
        let wake = wake_anim_timer.clone();
        ui.on_kasi_action_flip(move || {
            ctrl.borrow_mut().kasi.action_flip();
            wake();
        });
    }
    {
        let ctrl = ctrl.clone();
        let wake = wake_anim_timer.clone();
        ui.on_kasi_action_trick(move || {
            ctrl.borrow_mut().kasi.action_trick();
            wake();
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        let wake = wake_anim_timer.clone();
        ui.on_kasi_action_hide(move || {
            let mut c = ctrl.borrow_mut();
            c.kasi.visible = !c.kasi.visible;
            c.kasi.halo_open = false;
            c.prefs.kasi_visible = c.kasi.visible;
            c.kasi_ui_cache.visible = c.kasi.visible;
            c.kasi_ui_cache.halo_open = false;
            c.kasi_accum_ms = 0.0;
            c.save_prefs();
            if let Some(ui) = ui_w.upgrade() {
                ui.set_kasi_visible(c.kasi.visible);
                ui.set_kasi_halo_open(false);
            }
            wake();
        });
    }
    {
        let ctrl = ctrl.clone();
        let wake = wake_anim_timer.clone();
        ui.on_kasi_hover_changed(move |hovered| {
            ctrl.borrow_mut().kasi.set_hovered(hovered);
            if hovered {
                wake();
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_pointer_moved(move |mx, my, w, h| {
            let Some(ui) = ui_w.upgrade() else {
                return;
            };
            let modal_open = ui.get_workspace_gate_open()
                || ui.get_composer_modal_open()
                || ui.get_quickpay_open()
                || ui.get_login_open()
                || ui.get_pin_open()
                || ui.get_confirm_open()
                || ui.get_palette_open()
                || ui.get_attachment_lightbox_open();
            if modal_open {
                return;
            }
            let mut c = ctrl.borrow_mut();
            if !c.kasi.visible {
                return;
            }
            let now = Instant::now();
            if let Some(last) = c.last_pointer_instant {
                if now.duration_since(last) < Duration::from_millis(40) {
                    return;
                }
            }
            if (mx - c.last_pointer_x).abs() < 6.0 && (my - c.last_pointer_y).abs() < 6.0 {
                return;
            }
            c.last_pointer_instant = Some(now);
            c.last_pointer_x = mx;
            c.last_pointer_y = my;
            let kasi_cx = if ui.get_is_desktop() && !ui.get_sidebar_collapsed() {
                112.0
            } else {
                (w - 320.0).max(80.0) + c.kasi.roam_x
            };
            let kasi_cy = h - 72.0;
            c.kasi.set_pupil_toward(mx, my, kasi_cx, kasi_cy);
            c.sync_kasi_pupils_to_ui(&ui);
        });
    }

    // ── Adaptive Demand-Driven Motion + Async Event Drain Timer ───────────────
    {
        let ui_w = ui.as_weak();
        let ctrl = ctrl.clone();
        let anim_timer_w = Rc::downgrade(&anim_timer);
        let mut was_fast_tick = true;
        let mut kasi_was_animating = false;
        anim_timer.start(TimerMode::Repeated, Duration::from_millis(16), move || {
            let Some(ui) = ui_w.upgrade() else {
                return;
            };

            // Drain completed background tasks cleanly on the UI thread.
            let mut received_event = false;
            while let Ok(ev) = rx.try_recv() {
                received_event = true;
                dispatch_ui_event(&ctrl, &ui, ev);
            }

            // Poll optional desktop system tray events without blocking or failing.
            #[cfg(not(target_os = "android"))]
            if let Some((_, ref open_id, ref privacy_id, ref quit_id)) = tray_state {
                while let Ok(ev) = TrayIconEvent::receiver().try_recv() {
                    if matches!(ev, TrayIconEvent::Click { .. } | TrayIconEvent::DoubleClick { .. }) {
                        let _ = ui.window().with_winit_window(|win| {
                            win.set_visible(true);
                            win.focus_window();
                        });
                    }
                }
                while let Ok(ev) = MenuEvent::receiver().try_recv() {
                    if ev.id == *open_id {
                        let _ = ui.window().with_winit_window(|win| {
                            win.set_visible(true);
                            win.focus_window();
                        });
                    } else if ev.id == *privacy_id {
                        let mut c = ctrl.borrow_mut();
                        c.prefs.privacy_mode = !c.prefs.privacy_mode;
                        c.save_prefs();
                        c.apply_privacy_to_ui(&ui);
                        c.refresh_palette_ui(&ui);
                    } else if ev.id == *quit_id {
                        let is_maximized = ui
                            .window()
                            .with_winit_window(|w| w.is_maximized())
                            .unwrap_or(false);
                        {
                            let mut c = ctrl.borrow_mut();
                            c.prefs.window_maximized = is_maximized;
                            if !is_maximized {
                                let sf = ui.window().scale_factor().max(0.5);
                                let phys = ui.window().size();
                                let (cw, ch) = clamp_window_size(
                                    (phys.width as f32 / sf).round() as u32,
                                    (phys.height as f32 / sf).round() as u32,
                                );
                                c.prefs.window_width = cw;
                                c.prefs.window_height = ch;
                            }
                            c.save_prefs();
                        }
                        let _ = slint::quit_event_loop();
                    }
                }
            }

            let reduced = ui.global::<Theme>().get_reduced_motion();
            let is_loading = ui.get_is_loading();
            let mut c = ctrl.borrow_mut();

            let now = Instant::now();
            let raw_dt_ms = (now - c.last_frame).as_secs_f32() * 1000.0;
            let max_step = if was_fast_tick { 33.0 } else { 16.0 };
            let dt_ms = raw_dt_ms.clamp(0.0, max_step);
            let wall_dt_ms = raw_dt_ms.clamp(0.0, 250.0);
            c.last_frame = now;

            // Demand-driven Theme.anim-tick (zero idle full-window repaints)
            let needs_anim_tick = !reduced
                && (c.splash_active
                    || c.medallion_stage == 1
                    || is_loading
                    || c.save_btn.phase == motion_engine::LiquidSavePhase::Saving);
            if needs_anim_tick {
                let elapsed_s = (now - c.start_instant).as_secs_f32();
                ui.global::<Theme>().set_anim_tick(elapsed_s);
            }

            // Startup splash screen lifecycle
            if c.splash_active {
                const SPLASH_MIN_MS: f32 = 1450.0;
                const SPLASH_MAX_MS: f32 = 3800.0;
                const SPLASH_EXIT_MS: f32 = 340.0;
                if c.splash_frames_seen < 2 {
                    c.splash_frames_seen += 1;
                } else {
                    c.splash_elapsed_ms += wall_dt_ms;
                }
                if c.splash_data_ready
                    && c.splash_exit_ms <= 0.0
                    && ui.get_splash_status_text().as_str() != "Pratinjau layar pembuka…"
                {
                    ui.set_splash_status_text("Siap digunakan".into());
                }
                let should_exit = c.splash_skip_requested
                    || (c.splash_data_ready && c.splash_elapsed_ms >= SPLASH_MIN_MS)
                    || c.splash_elapsed_ms >= SPLASH_MAX_MS;
                if should_exit {
                    if reduced {
                        c.splash_active = false;
                        c.splash_exit_ms = SPLASH_EXIT_MS;
                        ui.set_splash_exit_progress(1.0);
                        ui.set_splash_visible(false);
                    } else {
                        c.splash_exit_ms = (c.splash_exit_ms + wall_dt_ms).min(SPLASH_EXIT_MS);
                        let t = (c.splash_exit_ms / SPLASH_EXIT_MS).clamp(0.0, 1.0);
                        let eased = 1.0 - (1.0 - t).powi(3);
                        ui.set_splash_exit_progress(eased);
                        if c.splash_exit_ms >= SPLASH_EXIT_MS {
                            c.splash_active = false;
                            ui.set_splash_visible(false);
                        }
                    }
                }
            }

            // Demand-driven KPI odometer rolls
            let kpi_was_active = c.saldo_roll.active || c.masuk_roll.active || c.keluar_roll.active;
            if kpi_was_active {
                let p1 = c.saldo_roll.tick(dt_ms, reduced);
                let p2 = c.masuk_roll.tick(dt_ms, reduced);
                let p3 = c.keluar_roll.tick(dt_ms, reduced);
                ui.set_kpi_saldo_text(c.format_kpi_amount(c.saldo_roll.current).into());
                ui.set_kpi_masuk_text(c.format_kpi_amount(c.masuk_roll.current).into());
                ui.set_kpi_keluar_text(c.format_kpi_amount(c.keluar_roll.current).into());
                ui.set_kpi_roll_phase(p1.max(p2).max(p3));
            }

            // Demand-driven liquid save button
            if c.save_btn.phase != motion_engine::LiquidSavePhase::Idle
                || ui.get_liquid_save_state() != c.save_btn.phase as i32
            {
                if c.save_btn.tick(dt_ms) || ui.get_liquid_save_state() != c.save_btn.phase as i32 {
                    ui.set_liquid_save_state(c.save_btn.phase as i32);
                }
            }

            // Copy timer
            if c.copy_ms > 0.0 {
                c.copy_ms = (c.copy_ms - dt_ms).max(0.0);
            }

            // Verified medallion stage (2-stage honest lifecycle)
            if c.medallion_stage > 0 {
                let cm = &mut *c;
                let med_tick = tick_medallion_state(
                    &mut cm.medallion_stage,
                    &mut cm.medallion_ms,
                    &mut cm.medallion_ready_to_settle,
                    dt_ms,
                );
                if med_tick.entered_settled {
                    let lbl = c.medallion_settled_label.clone();
                    ui.set_medallion_label(lbl.into());
                    if let Some(sub) = c.medallion_settled_sub.take() {
                        ui.set_medallion_sub(sub.into());
                    }
                    ui.set_medallion_halo_progress(0.0);
                    ui.set_medallion_stage(2);
                } else if med_tick.stage_changed && c.medallion_stage == 0 {
                    c.medallion_settled_label.clear();
                    c.medallion_settled_sub = None;
                    ui.set_medallion_halo_progress(0.0);
                    ui.set_medallion_stage(0);
                } else if c.medallion_stage == 2 {
                    ui.set_medallion_halo_progress(med_tick.halo_progress);
                }
            }

            // Demand-driven toast countdowns (persistent VecModel, zero churn when empty)
            if !c.toasts.items.is_empty() || c.toasts_model.row_count() > 0 {
                c.toasts.tick(dt_ms);
                if !c.toast_paths.is_empty() {
                    let active_ids: Vec<i32> = c.toasts.items.iter().map(|t| t.id).collect();
                    c.toast_paths.retain(|id, _| active_ids.contains(id));
                }
                c.sync_toasts();
            }

            // Living Kasi mascot sync (60 FPS interactive, smooth 24 FPS awake idle, 10 FPS sleepy Zzz, paused behind modals)
            let modal_overlay_open = ui.get_workspace_gate_open()
                || ui.get_composer_modal_open()
                || ui.get_quickpay_open()
                || ui.get_login_open()
                || ui.get_pin_open()
                || ui.get_confirm_open()
                || ui.get_palette_open()
                || ui.get_attachment_lightbox_open()
                || ui.get_group_picker_open()
                || ui.get_mobile_more_open();
            if !c.kasi.visible {
                c.kasi_accum_ms = 0.0;
                kasi_was_animating = false;
                if ui.get_kasi_visible() {
                    ui.set_kasi_visible(false);
                }
                c.kasi_ui_cache.visible = false;
            } else if !modal_overlay_open {
                let kasi_active = c.kasi.has_active_animation()
                    || c.kasi_particles_had_active
                    || !c.kasi_ui_cache.initialized;
                if kasi_active {
                    c.kasi_accum_ms = 0.0;
                    let pose = c.kasi.tick(dt_ms, reduced);
                    c.sync_kasi_to_ui(&ui, &pose);
                    c.sync_kasi_particles();
                    kasi_was_animating = c.kasi.has_active_animation() || c.kasi_particles_had_active;
                } else if c.kasi.is_sleeping_idle() {
                    kasi_was_animating = false;
                    c.kasi_accum_ms += wall_dt_ms;
                    if c.kasi_accum_ms >= 100.0 {
                        let step = c.kasi_accum_ms;
                        c.kasi_accum_ms = 0.0;
                        let pose = c.kasi.tick(step, reduced);
                        c.sync_kasi_to_ui(&ui, &pose);
                        c.sync_kasi_particles();
                    }
                } else {
                    kasi_was_animating = false;
                    c.kasi_accum_ms += wall_dt_ms;
                    if c.kasi_accum_ms >= 42.0 {
                        let step = c.kasi_accum_ms;
                        c.kasi_accum_ms = 0.0;
                        let pose = c.kasi.tick(step, reduced);
                        c.sync_kasi_to_ui(&ui, &pose);
                        c.sync_kasi_particles();
                    }
                }
            }

            // Adaptive timer interval: 16ms (60 FPS) when actively animating,
            // 42ms (24 FPS) for living Kasi breathing/blinking, 100ms when sleeping/modal/hidden.
            let kpi_active = c.saldo_roll.active || c.masuk_roll.active || c.keluar_roll.active;
            let kasi_needs_fast = c.kasi.visible
                && !modal_overlay_open
                && (c.kasi.has_active_animation() || c.kasi_particles_had_active || kasi_was_animating);
            let kasi_awake_idle = c.kasi.visible && !modal_overlay_open && !c.kasi.is_sleeping_idle();
            let needs_fast = received_event
                || c.splash_active
                || kpi_active
                || c.medallion_stage > 0
                || c.save_btn.phase != motion_engine::LiquidSavePhase::Idle
                || !c.toasts.items.is_empty()
                || is_loading
                || kasi_needs_fast;
            was_fast_tick = needs_fast;
            let desired = if needs_fast {
                Duration::from_millis(16)
            } else if kasi_awake_idle {
                Duration::from_millis(42)
            } else {
                Duration::from_millis(100)
            };
            if let Some(t) = anim_timer_w.upgrade() {
                if t.interval() != desired {
                    t.set_interval(desired);
                }
            }
        });
    }

    // Periodic WIB clock update every 15s
    let clock_timer = Timer::default();
    {
        let ui_w = ui.as_weak();
        clock_timer.start(TimerMode::Repeated, Duration::from_secs(15), move || {
            if let Some(ui) = ui_w.upgrade() {
                ui.set_wib_clock(current_wib_label().into());
            }
        });
    }

    // Periodic live-sync heartbeat every 35s
    let heartbeat_timer = Timer::default();
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        heartbeat_timer.start(TimerMode::Repeated, Duration::from_secs(35), move || {
            if let Some(ui) = ui_w.upgrade() {
                spawn_heartbeat(&ctrl, &ui);
            }
        });
    }

    // Kick off initial groups fetch + GitHub release check
    spawn_boot(&ctrl);

    ui.run()
}
