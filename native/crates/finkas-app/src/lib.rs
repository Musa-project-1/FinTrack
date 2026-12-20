pub mod controller;
pub mod models_ui;
pub mod motion_engine;
pub mod platform;

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use slint::{ComponentHandle, ModelRc, Timer, TimerMode, VecModel};

use crate::controller::{
    dispatch_ui_event, handle_begin_edit, handle_confirm_accepted, handle_copy_member_wa,
    handle_copy_receipt, handle_copy_self_pay, handle_copy_wa_reminder, handle_dues_cell_clicked,
    handle_export_history_csv, handle_export_report_csv, handle_master_add_category,
    handle_master_add_member, handle_master_add_skipped_month, handle_master_open_member_wa,
    handle_master_remove_skipped_month, handle_master_request_delete_category,
    handle_master_request_delete_group, handle_master_request_delete_member,
    handle_master_request_revoke_super_admin, handle_master_save_kas_start,
    handle_master_save_member_edit, handle_master_save_payment_account,
    handle_master_toggle_member_status, handle_open_update_url, handle_palette_select,
    handle_pick_backup_folder, handle_print_annual_recap, handle_print_receipt,
    handle_print_report_html, handle_queue_delete_item, handle_request_delete,
    handle_restore_snapshot, handle_reveal_toast_path, handle_run_backup_now,
    handle_save_backup_config, handle_submit_composer, handle_submit_edit,
    open_composer_for_bulk, open_composer_for_single, request_switch_group,
    spawn_add_super_admin, spawn_admin_login, spawn_boot, spawn_check_updates,
    spawn_delete_attachment, spawn_download_attachment, spawn_export_snapshot,
    spawn_fetch_audit_log, spawn_fetch_group_admin_list, spawn_fetch_group_data,
    spawn_fetch_super_admins, spawn_group_admin_create, spawn_group_admin_rename,
    spawn_group_admin_set_credentials, spawn_group_admin_set_pin, spawn_heartbeat, spawn_logout,
    spawn_sync_queue, spawn_upload_attachment, spawn_verify_pin, step_dues_year, step_report_month,
    step_stats_year, sync_toasts_to_ui, AppController, PendingConfirm, SharedController,
};
use crate::models_ui::build_dues_view;
#[cfg(not(target_os = "android"))]
use crate::platform::clamp_window_size;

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
    let ui = AppWindow::new()?;
    let (ctrl_inner, rx) = AppController::init().map_err(slint::PlatformError::Other)?;
    let ctrl: SharedController = Rc::new(RefCell::new(ctrl_inner));

    // Restore clamped window geometry from persisted preferences (desktop only).
    #[cfg(not(target_os = "android"))]
    {
        let c = ctrl.borrow();
        let (w, h) = clamp_window_size(c.prefs.window_width, c.prefs.window_height);
        ui.window()
            .set_size(slint::LogicalSize::new(w as f32, h as f32));
    }

    // Save clamped window geometry when closing (desktop only).
    #[cfg(not(target_os = "android"))]
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.window().on_close_requested(move || {
            if let Some(ui) = ui_w.upgrade() {
                let sf = ui.window().scale_factor().max(0.5);
                let phys = ui.window().size();
                let lw = (phys.width as f32 / sf).round() as u32;
                let lh = (phys.height as f32 / sf).round() as u32;
                let (cw, ch) = clamp_window_size(lw, lh);
                let mut c = ctrl.borrow_mut();
                c.prefs.window_width = cw;
                c.prefs.window_height = ch;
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
        // Seed initial OS dark theme state when available.
        let _ = ui.window().with_winit_window(|win| {
            if let Some(t) = win.theme() {
                let mut c = ctrl.borrow_mut();
                c.os_dark_mode = matches!(t, winit::window::Theme::Dark);
            }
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
            .with_tooltip("Finkas v2.0.0")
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
        c.push_toast(
            &ui,
            0,
            "Finkas Native v2.0.0 siap",
            "Menghubungkan ke server & cache lokal...",
            "",
        );
    }

    // ── Shell & Auth Callbacks ────────────────────────────────────────────────
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_nav_selected(move |id| {
            ctrl.borrow_mut().kasi.wake();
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
        ui.on_group_selected(move |gid| {
            if let Some(ui) = ui_w.upgrade() {
                request_switch_group(&ctrl, &ui, gid.as_str(), false);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_refresh_requested(move || {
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
                let c = ctrl.borrow();
                let next = if c.client.session_snapshot().admin_view_mode == "admin" {
                    "anggota"
                } else {
                    "admin"
                };
                c.client.set_admin_view_mode(next);
                c.sync_session_to_ui(&ui);
                c.refresh_palette_ui(&ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        ui.on_logout_requested(move || {
            spawn_logout(&ctrl);
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_open_new_composer(move || {
            if let Some(ui) = ui_w.upgrade() {
                open_composer_for_single(&ctrl, &ui, true, "", None, None);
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
                c.refresh_history_ui(&ui);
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
        ui.on_master_toggle_member_status(move |id, st| {
            handle_master_toggle_member_status(&ctrl, id.as_str(), st.as_str());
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
        ui.on_inspector_delete_attachment(move || {
            spawn_delete_attachment(&ctrl);
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_inspector_begin_edit(move || {
            if let Some(ui) = ui_w.upgrade() {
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
                let mid = ctrl.borrow().selected_member_id.clone();
                if !mid.is_empty() {
                    open_composer_for_single(&ctrl, &ui, true, &mid, None, None);
                }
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
                handle_submit_edit(&ctrl, &ui);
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
        ui.on_login_submit(move |email, password| {
            if let Some(ui) = ui_w.upgrade() {
                spawn_admin_login(&ctrl, &ui, email.to_string(), password.to_string());
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_pin_submit(move |pin| {
            if let Some(ui) = ui_w.upgrade() {
                spawn_verify_pin(&ctrl, &ui, pin.to_string());
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_confirm_accepted(move || {
            if let Some(ui) = ui_w.upgrade() {
                handle_confirm_accepted(&ctrl, &ui);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_escape_pressed(move || {
            if let Some(ui) = ui_w.upgrade() {
                if ui.get_confirm_open() {
                    ui.set_confirm_open(false);
                    ctrl.borrow_mut().pending_confirm = PendingConfirm::None;
                } else if ui.get_palette_open() {
                    ui.set_palette_open(false);
                } else if ui.get_login_open() {
                    ui.set_login_open(false);
                } else if ui.get_pin_open() {
                    ui.set_pin_open(false);
                } else if ui.get_group_picker_open() {
                    ui.set_group_picker_open(false);
                } else if ui.get_mobile_more_open() {
                    ui.set_mobile_more_open(false);
                } else if ui.get_inspector_open() && ui.get_inspector_mode() != "theme" {
                    ui.set_inspector_mode("theme".into());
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
            if let Some(ui) = ui_w.upgrade() {
                sync_toasts_to_ui(&ui, &c.toasts);
            }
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
        ui.on_kasi_booped(move || ctrl.borrow_mut().kasi.on_boop());
    }
    {
        let ctrl = ctrl.clone();
        ui.on_kasi_toggle_halo(move || {
            let mut c = ctrl.borrow_mut();
            c.kasi.halo_open = !c.kasi.halo_open;
        });
    }
    {
        let ctrl = ctrl.clone();
        ui.on_kasi_action_pet(move || ctrl.borrow_mut().kasi.action_pet());
    }
    {
        let ctrl = ctrl.clone();
        ui.on_kasi_action_coin(move || ctrl.borrow_mut().kasi.action_coin());
    }
    {
        let ctrl = ctrl.clone();
        ui.on_kasi_action_fish(move || ctrl.borrow_mut().kasi.action_fish());
    }
    {
        let ctrl = ctrl.clone();
        ui.on_kasi_action_flip(move || ctrl.borrow_mut().kasi.action_flip());
    }
    {
        let ctrl = ctrl.clone();
        ui.on_kasi_action_trick(move || ctrl.borrow_mut().kasi.action_trick());
    }
    {
        let ctrl = ctrl.clone();
        let ui_w = ui.as_weak();
        ui.on_kasi_action_hide(move || {
            let mut c = ctrl.borrow_mut();
            c.kasi.visible = !c.kasi.visible;
            c.kasi.halo_open = false;
            c.prefs.kasi_visible = c.kasi.visible;
            c.save_prefs();
            if let Some(ui) = ui_w.upgrade() {
                ui.set_kasi_visible(c.kasi.visible);
            }
        });
    }
    {
        let ctrl = ctrl.clone();
        ui.on_kasi_hover_changed(move |hovered| {
            ctrl.borrow_mut().kasi.set_hovered(hovered);
        });
    }
    {
        let ctrl = ctrl.clone();
        ui.on_pointer_moved(move |mx, my, w, h| {
            let mut c = ctrl.borrow_mut();
            let kasi_cx = w - 320.0 + c.kasi.roam_x;
            let kasi_cy = h - 72.0;
            c.kasi.set_pupil_toward(mx, my, kasi_cx, kasi_cy);
        });
    }

    // ── 60 FPS Motion + Async Event Drain Timer ───────────────────────────────
    let anim_timer = Timer::default();
    {
        let ui_w = ui.as_weak();
        let ctrl = ctrl.clone();
        anim_timer.start(TimerMode::Repeated, Duration::from_millis(16), move || {
            let Some(ui) = ui_w.upgrade() else {
                return;
            };

            // Drain completed background tasks cleanly on the UI thread.
            while let Ok(ev) = rx.try_recv() {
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
                        let sf = ui.window().scale_factor().max(0.5);
                        let phys = ui.window().size();
                        let (cw, ch) = clamp_window_size(
                            (phys.width as f32 / sf).round() as u32,
                            (phys.height as f32 / sf).round() as u32,
                        );
                        {
                            let mut c = ctrl.borrow_mut();
                            c.prefs.window_width = cw;
                            c.prefs.window_height = ch;
                            c.save_prefs();
                        }
                        let _ = slint::quit_event_loop();
                    }
                }
            }

            let reduced = ui.global::<Theme>().get_reduced_motion();
            let mut c = ctrl.borrow_mut();

            let now = Instant::now();
            let dt_ms = ((now - c.last_frame).as_secs_f32() * 1000.0).clamp(0.0, 50.0);
            c.last_frame = now;

            let elapsed_s = (now - c.start_instant).as_secs_f32();
            ui.global::<Theme>().set_anim_tick(elapsed_s);

            // KPI odometer rolls
            let p1 = c.saldo_roll.tick(dt_ms, reduced);
            let p2 = c.masuk_roll.tick(dt_ms, reduced);
            let p3 = c.keluar_roll.tick(dt_ms, reduced);
            ui.set_kpi_saldo_text(c.format_kpi_amount(c.saldo_roll.current).into());
            ui.set_kpi_masuk_text(c.format_kpi_amount(c.masuk_roll.current).into());
            ui.set_kpi_keluar_text(c.format_kpi_amount(c.keluar_roll.current).into());
            ui.set_kpi_roll_phase(p1.max(p2).max(p3));

            // Liquid save button
            if c.save_btn.tick(dt_ms) || ui.get_liquid_save_state() != c.save_btn.phase as i32 {
                ui.set_liquid_save_state(c.save_btn.phase as i32);
            }

            // Copy timer
            if c.copy_ms > 0.0 {
                c.copy_ms = (c.copy_ms - dt_ms).max(0.0);
            }

            // Verified medallion stage
            if c.medallion_stage == 1 {
                c.medallion_ms += dt_ms;
                if c.medallion_ms >= 520.0 {
                    c.medallion_stage = 2;
                    c.medallion_ms = 0.0;
                }
                ui.set_medallion_stage(c.medallion_stage);
                ui.set_medallion_halo_progress(0.0);
            } else if c.medallion_stage == 2 {
                c.medallion_ms += dt_ms;
                let hp = (c.medallion_ms / 540.0).clamp(0.0, 1.0);
                ui.set_medallion_halo_progress(hp);
                if c.medallion_ms >= 1150.0 {
                    c.medallion_stage = 0;
                    c.medallion_ms = 0.0;
                }
                ui.set_medallion_stage(c.medallion_stage);
            }

            // Toast countdowns
            c.toasts.tick(dt_ms);
            sync_toasts_to_ui(&ui, &c.toasts);

            // Kasi Mascot 60 FPS rig
            let pose = c.kasi.tick(dt_ms, reduced);
            ui.set_kasi_mood(c.kasi.mood as i32);
            ui.set_kasi_show_glasses(c.kasi.show_glasses);
            ui.set_kasi_mouth_open(pose.mouth_open);
            ui.set_kasi_blinking(pose.blinking);
            ui.set_kasi_visible(c.kasi.visible);
            ui.set_kasi_halo_open(c.kasi.halo_open);
            ui.set_kasi_speech_text(c.kasi.speech_text.clone().into());
            ui.set_kasi_speech_visible(c.kasi.speech_timer_ms > 0.0);
            ui.set_kasi_affection(c.kasi.affection);
            ui.set_kasi_pupil_x(c.kasi.pupil_x);
            ui.set_kasi_pupil_y(c.kasi.pupil_y);
            ui.set_kasi_body_y(pose.body_y);
            ui.set_kasi_body_rot(pose.body_rot);
            ui.set_kasi_body_scale_x(pose.body_scale_x);
            ui.set_kasi_body_scale_y(pose.body_scale_y);
            ui.set_kasi_head_rot(pose.head_rot);
            ui.set_kasi_tail_rot(pose.tail_rot);
            ui.set_kasi_ear_left_rot(pose.ear_left_rot);
            ui.set_kasi_ear_right_rot(pose.ear_right_rot);
            ui.set_kasi_bell_rot(pose.bell_rot);
            ui.set_kasi_paw_left_y(pose.paw_left_y);
            ui.set_kasi_paw_right_y(pose.paw_right_y);
            ui.set_kasi_paw_right_rot(pose.paw_right_rot);
            ui.set_kasi_zzz_phase(pose.zzz_phase);
            ui.set_kasi_roam_x(c.kasi.roam_x);

            let parts: Vec<KasiParticle> = c
                .kasi
                .particles
                .iter()
                .map(|p| KasiParticle {
                    active: p.active,
                    kind: p.kind as i32,
                    x: p.x,
                    y: p.y,
                    opacity: p.opacity(),
                    rotation: p.rot,
                })
                .collect();
            ui.set_kasi_particles(ModelRc::new(VecModel::from(parts)));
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
