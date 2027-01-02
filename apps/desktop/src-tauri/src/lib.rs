//! Tauri 2 desktop GUI entry point: single-instance guard, dynamic RAM% system tray with quick
//! actions (bulk memory clean, performance mode switcher, rule pause/resume), close-to-tray,
//! real-time telemetry/Watchdog alert streaming, and typed Tauri commands.

mod autostart;
mod commands;
mod service_ctl;
mod state;
mod tray_icon;
mod updater;

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use optimizer_common::{init_logging, AppConfig, AppPaths};
use optimizer_core::ProcessPlatform;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{Emitter, Manager, WindowEvent};

use crate::state::AppState;
use crate::tray_icon::{format_tray_tooltip, render_ram_badge_icon};

/// Launches the Tauri 2 desktop application (`SystemOptimizer.exe`).
pub fn run() {
    // When launched by the elevated NSIS silent updater (`--deelevate-relaunch`), transparently
    // drop back to the interactive desktop Explorer user token BEFORE touching AppData or locks.
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    if raw_args.iter().any(|a| a == "--deelevate-relaunch") {
        let forwarded: Vec<String> = raw_args
            .iter()
            .filter(|a| a.as_str() != "--deelevate-relaunch")
            .cloned()
            .collect();
        if let Ok(true) = service_ctl::try_relaunch_self_deelevated(&forwarded) {
            std::process::exit(0);
        }
    }

    // When relaunched with UAC elevation or after an update (`--wait-prev`), wait briefly for
    // the previous instance to release its single-instance lock cleanly.
    if raw_args.iter().any(|a| a == "--wait-prev") {
        std::thread::sleep(Duration::from_millis(650));
    }

    let paths = AppPaths::for_desktop();
    let _ = paths.ensure_dirs();
    let initial_cfg = AppConfig::load_from_file(&paths.config_file).unwrap_or_default();
    let _log_guard = init_logging("desktop", &paths.log_dir, &initial_cfg.log_level).ok();
    optimizer_common::install_panic_hook("desktop");

    // Self-heal stale HKCU autostart path when running an installed copy (outside Cargo target/).
    if initial_cfg.start_with_windows
        && let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let dir_lower = dir.to_string_lossy().to_ascii_lowercase();
        let is_cargo_target =
            dir_lower.ends_with(r"\target\release") || dir_lower.ends_with(r"\target\debug");
        if !is_cargo_target {
            let _ = autostart::set_user_autostart(true);
        }
    }

    let app_state = match AppState::initialize(paths) {
        Ok(s) => Arc::new(s),
        Err(err) => {
            tracing::error!(error = %err, "Fatal error initializing Rust System Optimizer desktop state");
            eprintln!("Fatal initialization error: {err}");
            std::process::exit(1);
        }
    };

    let start_minimized = std::env::args().any(|a| a == "--minimized");
    let wake_ui_loop = Arc::new(tokio::sync::Notify::new());
    let wake_on_single_instance = Arc::clone(&wake_ui_loop);
    let wake_on_menu_show = Arc::clone(&wake_ui_loop);
    let wake_on_tray_click = Arc::clone(&wake_ui_loop);
    let wake_for_bg = Arc::clone(&wake_ui_loop);

    let state_for_setup = Arc::clone(&app_state);
    let state_for_menu = Arc::clone(&app_state);
    let state_for_close = Arc::clone(&app_state);
    let state_for_exit = Arc::clone(&app_state);

    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(move |app, _args, _cwd| {
            // Focus and restore existing window instead of opening a duplicate instance.
            if let Some(win) = app.get_webview_window("main") {
                let _ = win.show();
                let _ = win.unminimize();
                let _ = win.set_focus();
                wake_on_single_instance.notify_one();
            }
        }))
        .manage(app_state)
        .setup(move |app| {
            let is_zh = initial_cfg.language == "zh-CN";
            let rules_on = initial_cfg.rules_auto_apply;

            let show_item = MenuItem::with_id(
                app,
                "show",
                if is_zh { "显示主窗口" } else { "Show Main Window" },
                true,
                None::<&str>,
            )?;
            let sep1 = PredefinedMenuItem::separator(app)?;
            let clean_mem_item = MenuItem::with_id(
                app,
                "clean_memory",
                if is_zh { "一键清理内存工作集" } else { "Clean Memory Working Sets" },
                true,
                None::<&str>,
            )?;

            let m_normal = MenuItem::with_id(
                app,
                "mode:normal",
                if is_zh { "常规模式 (Normal)" } else { "Normal Mode" },
                true,
                None::<&str>,
            )?;
            let m_perf = MenuItem::with_id(
                app,
                "mode:performance",
                if is_zh { "高性能模式 (Performance)" } else { "Performance Mode" },
                true,
                None::<&str>,
            )?;
            let m_game = MenuItem::with_id(
                app,
                "mode:game",
                if is_zh { "游戏模式 (Game)" } else { "Game Mode" },
                true,
                None::<&str>,
            )?;
            let m_power = MenuItem::with_id(
                app,
                "mode:power",
                if is_zh { "节能模式 (Power Saver)" } else { "Power Saver Mode" },
                true,
                None::<&str>,
            )?;
            let mode_submenu = Submenu::with_items(
                app,
                if is_zh { "切换性能模式" } else { "Performance Mode" },
                true,
                &[&m_normal, &m_perf, &m_game, &m_power],
            )?;

            let toggle_rules_item = MenuItem::with_id(
                app,
                "toggle_rules",
                tray_rules_label(is_zh, rules_on),
                true,
                None::<&str>,
            )?;
            let toggle_rules_handle = toggle_rules_item.clone();

            let sep2 = PredefinedMenuItem::separator(app)?;
            let quit_item = MenuItem::with_id(
                app,
                "quit",
                if is_zh { "退出程序" } else { "Quit" },
                true,
                None::<&str>,
            )?;

            let menu = Menu::with_items(
                app,
                &[
                    &show_item,
                    &sep1,
                    &clean_mem_item,
                    &mode_submenu,
                    &toggle_rules_item,
                    &sep2,
                    &quit_item,
                ],
            )?;

            let toggle_handle_for_menu = toggle_rules_handle.clone();
            let mut tray_builder = TrayIconBuilder::with_id("main-tray")
                .menu(&menu)
                .tooltip(if is_zh { "Rust 系统优化工具" } else { "Rust System Optimizer" })
                .on_menu_event(move |app_handle, event| {
                    let id = event.id.as_ref().to_string();
                    match id.as_str() {
                        "show" => {
                            if let Some(win) = app_handle.get_webview_window("main") {
                                let _ = win.show();
                                let _ = win.unminimize();
                                let _ = win.set_focus();
                                wake_on_menu_show.notify_one();
                            }
                        }
                        "clean_memory" => {
                            let st = Arc::clone(&state_for_menu);
                            let ah = app_handle.clone();
                            tauri::async_runtime::spawn(async move {
                                match st.clean_all_user_working_sets(8).await {
                                    Ok(res) => {
                                        let _ = ah.emit("tray-bulk-clean-result", res);
                                    }
                                    Err(err) => {
                                        tracing::warn!(error = %err, "Tray bulk memory clean failed");
                                    }
                                }
                            });
                        }
                        "toggle_rules" => {
                            let st = Arc::clone(&state_for_menu);
                            let ah = app_handle.clone();
                            let item_handle = toggle_handle_for_menu.clone();
                            tauri::async_runtime::spawn(async move {
                                if let Ok(mut cfg) = st.get_app_config().await {
                                    cfg.rules_auto_apply = !cfg.rules_auto_apply;
                                    if let Ok(saved) = st.update_app_config(cfg).await {
                                        let zh = saved.language == "zh-CN";
                                        let _ = item_handle
                                            .set_text(tray_rules_label(zh, saved.rules_auto_apply));
                                        let _ = ah.emit("app-config-updated", saved);
                                    }
                                }
                            });
                        }
                        other if other.starts_with("mode:") => {
                            let mode_id = other.trim_start_matches("mode:").to_string();
                            let st = Arc::clone(&state_for_menu);
                            let ah = app_handle.clone();
                            tauri::async_runtime::spawn(async move {
                                if let Ok(active) = st.activate_performance_mode(mode_id).await {
                                    let _ = ah.emit("performance-mode-changed", active);
                                }
                            });
                        }
                        "quit" => {
                            state_for_exit.on_app_exit();
                            app_handle.exit(0);
                        }
                        _ => {}
                    }
                })
                .on_tray_icon_event(move |tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                        && let Some(win) = tray.app_handle().get_webview_window("main") {
                            let _ = win.show();
                            let _ = win.unminimize();
                            let _ = win.set_focus();
                            wake_on_tray_click.notify_one();
                        }
                });

            if let Some(icon) = app.default_window_icon() {
                tray_builder = tray_builder.icon(icon.clone());
            }
            let tray_handle = tray_builder.build(app)?;

            if start_minimized
                && let Some(win) = app.get_webview_window("main") {
                    let _ = win.hide();
                }

            // Spawn background telemetry loop emitting incremental process deltas, system snapshots,
            // Watchdog alerts, Session 0 foreground PID sync, and dynamic RAM% tray icon updates.
            let app_handle = app.handle().clone();
            let state_bg = Arc::clone(&state_for_setup);
            tauri::async_runtime::spawn(async move {
                let connected = state_bg.probe_service().await;
                let _ = app_handle.emit(
                    "service-status-changed",
                    serde_json::json!({
                        "connected": connected,
                        "mode": if connected { "service" } else { "local_fallback" }
                    }),
                );

                let mut tick_count: u64 = 0;
                let mut last_fg_pid: Option<u32> = None;
                let mut last_tray_ram_pct: Option<u8> = None;
                let mut seen_watchdog_alerts: HashSet<String> = HashSet::new();

                loop {
                    let (interval_ms, is_zh, rules_auto_apply) = {
                        let cfg = state_bg.local.config.read();
                        (
                            cfg.process_refresh_interval_ms.clamp(250, 10_000),
                            cfg.language == "zh-CN",
                            cfg.rules_auto_apply,
                        )
                    };
                    tokio::select! {
                        _ = tokio::time::sleep(Duration::from_millis(interval_ms)) => {}
                        _ = wake_for_bg.notified() => {}
                    }
                    tick_count += 1;

                    let window_visible = app_handle
                        .get_webview_window("main")
                        .map(|w| w.is_visible().unwrap_or(false) && !w.is_minimized().unwrap_or(false))
                        .unwrap_or(false);

                    // Periodically re-probe background Windows service every ~10 ticks when disconnected.
                    if !state_bg.is_service_connected() && tick_count.is_multiple_of(10)
                        && state_bg.probe_service().await {
                            let _ = app_handle.emit(
                                "service-status-changed",
                                serde_json::json!({ "connected": true, "mode": "service" }),
                            );
                        }

                    // Sync interactive desktop foreground window PID to Session 0 Windows Service.
                    if state_bg.is_service_connected() {
                        let fg_pid = state_bg.local.platform.get_foreground_pid();
                        if fg_pid != last_fg_pid || tick_count.is_multiple_of(2) {
                            state_bg.report_foreground_pid(fg_pid).await;
                            last_fg_pid = fg_pid;
                        }
                    }

                    let flush_db = tick_count.is_multiple_of(10);
                    let (snap_opt, delta_opt) = state_bg
                        .collect_live_tick_with_visibility(flush_db, window_visible)
                        .await;
                    if let Some(snap) = snap_opt {
                        // Always keep tray dynamic RAM% badge icon & tooltip fresh, even when hidden.
                        let ram_rounded = snap.memory.memory_load_pct.round().clamp(0.0, 99.0) as u8;
                        if last_tray_ram_pct != Some(ram_rounded) {
                            let _ = tray_handle.set_icon(Some(render_ram_badge_icon(ram_rounded)));
                            last_tray_ram_pct = Some(ram_rounded);
                        }
                        let tip = format_tray_tooltip(
                            is_zh,
                            snap.total_cpu_usage_pct,
                            snap.memory.memory_load_pct,
                            snap.memory.used_physical_bytes,
                            snap.memory.total_physical_bytes,
                            &snap.active_performance_mode,
                            snap.rules_auto_apply,
                        );
                        let _ = tray_handle.set_tooltip(Some(tip));
                        let _ = toggle_rules_handle
                            .set_text(tray_rules_label(is_zh, rules_auto_apply));

                        // Only push UI events into WebView2 when the window is actually visible.
                        if window_visible {
                            let _ = app_handle.emit("system-snapshot", snap);
                        }
                    }
                    if window_visible
                        && let Some(delta) = delta_opt
                        && (!delta.updated.is_empty() || !delta.removed.is_empty() || delta.full_sync)
                    {
                        let _ = app_handle.emit("process-delta", delta);
                    }

                    // Emit any newly triggered Watchdog alerts to desktop UI.
                    if tick_count.is_multiple_of(2)
                        && let Ok(alerts) = state_bg.get_watchdog_alerts().await {
                            for alert in alerts {
                                if seen_watchdog_alerts.insert(alert.id.clone()) {
                                    let _ = app_handle.emit("watchdog-alert", alert);
                                }
                            }
                            if seen_watchdog_alerts.len() > 500 {
                                seen_watchdog_alerts.clear();
                            }
                        }
                }
            });

            Ok(())
        })
        .on_window_event(move |window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                let minimize = state_for_close.local.config.read().minimize_to_tray;
                if minimize {
                    api.prevent_close();
                    let _ = window.hide();
                } else {
                    state_for_close.on_app_exit();
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_service_status,
            commands::reconnect_service,
            commands::manage_windows_service,
            commands::get_system_static_info,
            commands::get_system_snapshot,
            commands::get_system_history,
            commands::get_process_list,
            commands::get_process_detail,
            commands::set_process_priority,
            commands::set_process_cpu_sets,
            commands::set_process_efficiency_mode,
            commands::restore_process_original,
            commands::terminate_process,
            commands::suspend_process,
            commands::resume_process,
            commands::open_process_folder,
            commands::get_memory_info,
            commands::get_memory_history,
            commands::get_memory_clean_history,
            commands::get_memory_clean_effectiveness,
            commands::get_advanced_memory_capabilities,
            commands::clean_process_working_set,
            commands::clean_all_user_working_sets,
            commands::list_rules,
            commands::upsert_rule,
            commands::delete_rule,
            commands::get_rule_conflicts,
            commands::get_scheduler_snapshot,
            commands::list_watchdog_rules,
            commands::upsert_watchdog_rule,
            commands::delete_watchdog_rule,
            commands::get_watchdog_alerts,
            commands::list_performance_profiles,
            commands::upsert_performance_profile,
            commands::delete_performance_profile,
            commands::activate_performance_mode,
            commands::list_power_plans,
            commands::set_active_power_plan,
            commands::get_operation_logs,
            commands::clear_operation_logs,
            commands::export_logs_csv,
            commands::get_app_config,
            commands::update_app_config,
            commands::purge_old_data,
            commands::export_data_json,
            commands::export_rules_bundle,
            commands::import_rules_bundle,
            commands::get_app_version,
            commands::check_for_updates,
            commands::download_update,
            commands::install_downloaded_update,
            commands::open_release_url,
            commands::open_updates_folder,
            commands::relaunch_as_admin,
        ])
        .run(tauri::generate_context!())
        .unwrap_or_else(|e| {
            tracing::error!(error = %e, "Error while running Tauri application");
        });
}

fn tray_rules_label(is_zh: bool, enabled: bool) -> &'static str {
    match (is_zh, enabled) {
        (true, true) => "暂停自动化规则",
        (true, false) => "恢复自动化规则",
        (false, true) => "Pause Automation Rules",
        (false, false) => "Resume Automation Rules",
    }
}
