//! Typed Tauri 2 command handlers bridging the Vue 3 frontend to `AppState`.
//! Frontend code NEVER calls Windows APIs directly — all system actions flow through here.

use std::sync::Arc;

use optimizer_common::AppConfig;
use optimizer_core::{
    AdvancedMemoryCapabilities, BulkWorkingSetCleanResult, BundleImportSummary, CpuAffinityInfo,
    DynamicSchedulerSnapshot, MemoryCleanEffectiveness, MemoryHistoryPoint, OperationLogEntry,
    PerformanceProfile, PowerPlanInfo, PriorityClass, ProcessDetail, ProcessInfo, ProcessRule,
    RuleConflict, ServiceStatusInfo, SystemHistoryPoint, SystemMemoryInfo, SystemSnapshot,
    SystemStaticInfo, WatchdogAlertEvent, WatchdogRule, WorkingSetCleanResult,
};
use tauri::{AppHandle, State};

use crate::service_ctl::{execute_service_action, ServiceAccountChoice, ServiceControlAction};
use crate::state::AppState;
use crate::updater::{
    self, UpdateAssetInfo, UpdateCheckResult, UpdateDownloadResult,
};

type CmdResult<T> = std::result::Result<T, String>;

fn map_err<E: std::fmt::Display>(err: E) -> String {
    err.to_string()
}

#[tauri::command]
pub async fn get_service_status(state: State<'_, Arc<AppState>>) -> CmdResult<ServiceStatusInfo> {
    state.get_service_status().await.map_err(map_err)
}

#[tauri::command]
pub async fn reconnect_service(state: State<'_, Arc<AppState>>) -> CmdResult<bool> {
    Ok(state.probe_service().await)
}

#[tauri::command]
pub async fn get_system_static_info(state: State<'_, Arc<AppState>>) -> CmdResult<SystemStaticInfo> {
    state.get_system_static_info().await.map_err(map_err)
}

#[tauri::command]
pub async fn get_system_snapshot(state: State<'_, Arc<AppState>>) -> CmdResult<SystemSnapshot> {
    state.get_system_snapshot().await.map_err(map_err)
}

#[tauri::command]
pub async fn get_system_history(
    state: State<'_, Arc<AppState>>,
    since_ms: Option<i64>,
    limit: Option<usize>,
) -> CmdResult<Vec<SystemHistoryPoint>> {
    state
        .get_system_history(since_ms.unwrap_or(0), limit.unwrap_or(240))
        .await
        .map_err(map_err)
}

#[tauri::command]
pub async fn get_process_list(state: State<'_, Arc<AppState>>) -> CmdResult<Vec<ProcessInfo>> {
    state.get_process_list().await.map_err(map_err)
}

#[tauri::command]
pub async fn get_process_detail(
    state: State<'_, Arc<AppState>>,
    pid: u32,
) -> CmdResult<ProcessDetail> {
    state.get_process_detail(pid).await.map_err(map_err)
}

#[tauri::command]
pub async fn set_process_priority(
    state: State<'_, Arc<AppState>>,
    pid: u32,
    priority: PriorityClass,
    confirm_dangerous_realtime: Option<bool>,
) -> CmdResult<PriorityClass> {
    state
        .set_process_priority(pid, priority, confirm_dangerous_realtime.unwrap_or(false))
        .await
        .map_err(map_err)
}

#[tauri::command]
pub async fn set_process_cpu_sets(
    state: State<'_, Arc<AppState>>,
    pid: u32,
    cpu_set_ids: Vec<u32>,
) -> CmdResult<CpuAffinityInfo> {
    state
        .set_process_cpu_sets(pid, cpu_set_ids)
        .await
        .map_err(map_err)
}

#[tauri::command]
pub async fn set_process_efficiency_mode(
    state: State<'_, Arc<AppState>>,
    pid: u32,
    enabled: bool,
) -> CmdResult<bool> {
    state
        .set_process_efficiency_mode(pid, enabled)
        .await
        .map_err(map_err)
}

#[tauri::command]
pub async fn restore_process_original(
    state: State<'_, Arc<AppState>>,
    pid: u32,
) -> CmdResult<OperationLogEntry> {
    state.restore_process_original(pid).await.map_err(map_err)
}

#[tauri::command]
pub async fn terminate_process(
    state: State<'_, Arc<AppState>>,
    pid: u32,
) -> CmdResult<OperationLogEntry> {
    state.terminate_process(pid).await.map_err(map_err)
}

#[tauri::command]
pub async fn suspend_process(
    state: State<'_, Arc<AppState>>,
    pid: u32,
) -> CmdResult<OperationLogEntry> {
    state.suspend_process(pid).await.map_err(map_err)
}

#[tauri::command]
pub async fn resume_process(
    state: State<'_, Arc<AppState>>,
    pid: u32,
) -> CmdResult<OperationLogEntry> {
    state.resume_process(pid).await.map_err(map_err)
}

#[tauri::command]
pub async fn open_process_folder(state: State<'_, Arc<AppState>>, pid: u32) -> CmdResult<()> {
    state.open_process_folder(pid).await.map_err(map_err)
}

#[tauri::command]
pub async fn get_memory_info(state: State<'_, Arc<AppState>>) -> CmdResult<SystemMemoryInfo> {
    state.get_memory_info().await.map_err(map_err)
}

#[tauri::command]
pub async fn get_memory_history(
    state: State<'_, Arc<AppState>>,
    since_ms: Option<i64>,
    limit: Option<usize>,
) -> CmdResult<Vec<MemoryHistoryPoint>> {
    state
        .get_memory_history(since_ms.unwrap_or(0), limit.unwrap_or(240))
        .await
        .map_err(map_err)
}

#[tauri::command]
pub async fn get_memory_clean_history(
    state: State<'_, Arc<AppState>>,
) -> CmdResult<Vec<WorkingSetCleanResult>> {
    state.get_memory_clean_history().await.map_err(map_err)
}

#[tauri::command]
pub async fn get_memory_clean_effectiveness(
    state: State<'_, Arc<AppState>>,
) -> CmdResult<Vec<MemoryCleanEffectiveness>> {
    state
        .get_memory_clean_effectiveness()
        .await
        .map_err(map_err)
}

#[tauri::command]
pub async fn get_advanced_memory_capabilities(
    state: State<'_, Arc<AppState>>,
) -> CmdResult<AdvancedMemoryCapabilities> {
    state
        .get_advanced_memory_capabilities()
        .await
        .map_err(map_err)
}

#[tauri::command]
pub async fn clean_process_working_set(
    state: State<'_, Arc<AppState>>,
    pid: u32,
) -> CmdResult<WorkingSetCleanResult> {
    state.clean_process_working_set(pid).await.map_err(map_err)
}

#[tauri::command]
pub async fn clean_all_user_working_sets(
    state: State<'_, Arc<AppState>>,
    min_working_set_mb: Option<u64>,
) -> CmdResult<BulkWorkingSetCleanResult> {
    state
        .clean_all_user_working_sets(min_working_set_mb.unwrap_or(8))
        .await
        .map_err(map_err)
}

#[tauri::command]
pub async fn list_rules(state: State<'_, Arc<AppState>>) -> CmdResult<Vec<ProcessRule>> {
    state.list_rules().await.map_err(map_err)
}

#[tauri::command]
pub async fn upsert_rule(
    state: State<'_, Arc<AppState>>,
    rule: ProcessRule,
) -> CmdResult<ProcessRule> {
    state.upsert_rule(rule).await.map_err(map_err)
}

#[tauri::command]
pub async fn delete_rule(state: State<'_, Arc<AppState>>, rule_id: String) -> CmdResult<bool> {
    state.delete_rule(rule_id).await.map_err(map_err)
}

#[tauri::command]
pub async fn get_rule_conflicts(state: State<'_, Arc<AppState>>) -> CmdResult<Vec<RuleConflict>> {
    state.get_rule_conflicts().await.map_err(map_err)
}

#[tauri::command]
pub async fn get_scheduler_snapshot(
    state: State<'_, Arc<AppState>>,
) -> CmdResult<DynamicSchedulerSnapshot> {
    state.get_scheduler_snapshot().await.map_err(map_err)
}

#[tauri::command]
pub async fn list_watchdog_rules(state: State<'_, Arc<AppState>>) -> CmdResult<Vec<WatchdogRule>> {
    state.list_watchdog_rules().await.map_err(map_err)
}

#[tauri::command]
pub async fn upsert_watchdog_rule(
    state: State<'_, Arc<AppState>>,
    rule: WatchdogRule,
) -> CmdResult<WatchdogRule> {
    state.upsert_watchdog_rule(rule).await.map_err(map_err)
}

#[tauri::command]
pub async fn delete_watchdog_rule(
    state: State<'_, Arc<AppState>>,
    id: String,
) -> CmdResult<bool> {
    state.delete_watchdog_rule(id).await.map_err(map_err)
}

#[tauri::command]
pub async fn get_watchdog_alerts(
    state: State<'_, Arc<AppState>>,
) -> CmdResult<Vec<WatchdogAlertEvent>> {
    state.get_watchdog_alerts().await.map_err(map_err)
}

#[tauri::command]
pub async fn list_performance_profiles(
    state: State<'_, Arc<AppState>>,
) -> CmdResult<Vec<PerformanceProfile>> {
    state.list_performance_profiles().await.map_err(map_err)
}

#[tauri::command]
pub async fn upsert_performance_profile(
    state: State<'_, Arc<AppState>>,
    profile: PerformanceProfile,
) -> CmdResult<PerformanceProfile> {
    state
        .upsert_performance_profile(profile)
        .await
        .map_err(map_err)
}

#[tauri::command]
pub async fn delete_performance_profile(
    state: State<'_, Arc<AppState>>,
    id: String,
) -> CmdResult<bool> {
    state.delete_performance_profile(id).await.map_err(map_err)
}

#[tauri::command]
pub async fn activate_performance_mode(
    state: State<'_, Arc<AppState>>,
    id: String,
) -> CmdResult<String> {
    state.activate_performance_mode(id).await.map_err(map_err)
}

#[tauri::command]
pub async fn list_power_plans(state: State<'_, Arc<AppState>>) -> CmdResult<Vec<PowerPlanInfo>> {
    state.list_power_plans().await.map_err(map_err)
}

#[tauri::command]
pub async fn set_active_power_plan(
    state: State<'_, Arc<AppState>>,
    guid: String,
) -> CmdResult<String> {
    state.set_active_power_plan(guid).await.map_err(map_err)
}

#[tauri::command]
pub async fn manage_windows_service(
    state: State<'_, Arc<AppState>>,
    action: ServiceControlAction,
    account: Option<ServiceAccountChoice>,
) -> CmdResult<ServiceStatusInfo> {
    let acct = account.unwrap_or_default();
    tokio::task::spawn_blocking(move || execute_service_action(action, acct))
        .await
        .map_err(|e| format!("Service helper task failed: {e}"))?
        .map_err(map_err)?;

    // Allow the newly started/stopped service a brief moment to bind or release its Named Pipe.
    match action {
        ServiceControlAction::InstallAndStart | ServiceControlAction::Start => {
            for _ in 0..8 {
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                if state.probe_service().await {
                    break;
                }
            }
        }
        ServiceControlAction::Stop | ServiceControlAction::Uninstall => {
            state.ipc.disconnect().await;
            let _ = state.probe_service().await;
        }
        ServiceControlAction::Install => {}
    }

    state.get_service_status().await.map_err(map_err)
}

#[tauri::command]
pub async fn get_operation_logs(
    state: State<'_, Arc<AppState>>,
    category: Option<String>,
    since_ms: Option<i64>,
    search: Option<String>,
    limit: Option<usize>,
) -> CmdResult<Vec<OperationLogEntry>> {
    state
        .get_operation_logs(category, since_ms, search, limit.unwrap_or(300))
        .await
        .map_err(map_err)
}

#[tauri::command]
pub async fn clear_operation_logs(
    state: State<'_, Arc<AppState>>,
    category: Option<String>,
) -> CmdResult<usize> {
    state.clear_operation_logs(category).await.map_err(map_err)
}

#[tauri::command]
pub async fn export_logs_csv(
    state: State<'_, Arc<AppState>>,
    category: Option<String>,
    since_ms: Option<i64>,
    search: Option<String>,
    limit: Option<usize>,
) -> CmdResult<String> {
    state
        .export_logs_csv(category, since_ms, search, limit.unwrap_or(5000))
        .await
        .map_err(map_err)
}

#[tauri::command]
pub async fn get_app_config(state: State<'_, Arc<AppState>>) -> CmdResult<AppConfig> {
    state.get_app_config().await.map_err(map_err)
}

#[tauri::command]
pub async fn update_app_config(
    state: State<'_, Arc<AppState>>,
    config: AppConfig,
) -> CmdResult<AppConfig> {
    state.update_app_config(config).await.map_err(map_err)
}

#[tauri::command]
pub async fn purge_old_data(state: State<'_, Arc<AppState>>) -> CmdResult<usize> {
    state.purge_old_data().await.map_err(map_err)
}

#[tauri::command]
pub async fn export_data_json(state: State<'_, Arc<AppState>>) -> CmdResult<String> {
    state.export_data_json().await.map_err(map_err)
}

#[tauri::command]
pub async fn export_rules_bundle(state: State<'_, Arc<AppState>>) -> CmdResult<String> {
    state.export_rules_bundle().await.map_err(map_err)
}

#[tauri::command]
pub async fn import_rules_bundle(
    state: State<'_, Arc<AppState>>,
    json: String,
) -> CmdResult<BundleImportSummary> {
    state.import_rules_bundle(json).await.map_err(map_err)
}

#[tauri::command]
pub fn get_app_version() -> String {
    updater::current_app_version().to_string()
}

#[tauri::command]
pub async fn check_for_updates(
    state: State<'_, Arc<AppState>>,
    github_repo: Option<String>,
    include_prereleases: Option<bool>,
) -> CmdResult<UpdateCheckResult> {
    let cfg = state.get_app_config().await.unwrap_or_default();
    let repo = github_repo.unwrap_or(cfg.updates.github_repo);
    let prerelease = include_prereleases.unwrap_or(cfg.updates.include_prereleases);
    updater::check_for_updates(&repo, prerelease)
        .await
        .map_err(map_err)
}

#[tauri::command]
pub async fn download_update(
    app_handle: AppHandle,
    state: State<'_, Arc<AppState>>,
    asset: UpdateAssetInfo,
) -> CmdResult<UpdateDownloadResult> {
    let updates_dir = state.updates_dir();
    updater::download_update_asset(&app_handle, &updates_dir, &asset)
        .await
        .map_err(map_err)
}

#[tauri::command]
pub async fn install_downloaded_update(
    app_handle: AppHandle,
    state: State<'_, Arc<AppState>>,
    installer_path: String,
    silent: Option<bool>,
) -> CmdResult<()> {
    let updates_dir = state.updates_dir();
    let silent_mode = silent.unwrap_or(true);
    tokio::task::spawn_blocking(move || {
        updater::launch_downloaded_installer(&updates_dir, &installer_path, silent_mode)
    })
    .await
    .map_err(|e| format!("Installer launch task failed: {e}"))?
    .map_err(map_err)?;

    // Exit the desktop GUI quickly after launching the installer so silent NSIS can replace
    // SystemOptimizer.exe cleanly without hitting a running-binary lock.
    let state_clone = Arc::clone(&state);
    let app_clone = app_handle.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(80)).await;
        state_clone.on_app_exit();
        app_clone.exit(0);
    });

    Ok(())
}

#[tauri::command]
pub async fn open_release_url(url: String) -> CmdResult<()> {
    tokio::task::spawn_blocking(move || updater::open_github_release_url(&url))
        .await
        .map_err(|e| format!("Browser open task failed: {e}"))?
        .map_err(map_err)
}

#[tauri::command]
pub async fn open_updates_folder(state: State<'_, Arc<AppState>>) -> CmdResult<()> {
    let updates_dir = state.updates_dir();
    tokio::task::spawn_blocking(move || updater::open_updates_folder(&updates_dir))
        .await
        .map_err(|e| format!("Explorer open task failed: {e}"))?
        .map_err(map_err)
}

#[tauri::command]
pub async fn relaunch_as_admin(
    app_handle: AppHandle,
    state: State<'_, Arc<AppState>>,
) -> CmdResult<()> {
    tokio::task::spawn_blocking(crate::service_ctl::relaunch_gui_as_admin)
        .await
        .map_err(|e| format!("Admin relaunch task failed: {e}"))?
        .map_err(map_err)?;

    let state_clone = Arc::clone(&state);
    let app_clone = app_handle.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(120)).await;
        state_clone.on_app_exit();
        app_clone.exit(0);
    });
    Ok(())
}
