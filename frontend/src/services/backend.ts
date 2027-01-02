import { invoke } from '@tauri-apps/api/core';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import type {
  AdvancedMemoryCapabilities,
  AppConfig,
  BulkWorkingSetCleanResult,
  BundleImportSummary,
  CpuAffinityInfo,
  DynamicSchedulerSnapshot,
  MemoryCleanEffectiveness,
  MemoryHistoryPoint,
  OperationLogEntry,
  PerformanceProfile,
  PowerPlanInfo,
  PriorityClass,
  ProcessDeltaUpdate,
  ProcessDetail,
  ProcessInfo,
  ProcessRule,
  RuleConflict,
  ServiceAccountChoice,
  ServiceControlAction,
  ServiceStatusInfo,
  SystemHistoryPoint,
  SystemMemoryInfo,
  SystemSnapshot,
  SystemStaticInfo,
  UpdateAssetInfo,
  UpdateCheckResult,
  UpdateDownloadProgress,
  UpdateDownloadResult,
  WatchdogAlertEvent,
  WatchdogRule,
  WorkingSetCleanResult,
} from '@/types/api';

export const isTauriRuntime = (): boolean =>
  typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;

export const backend = {
  getServiceStatus: () => invoke<ServiceStatusInfo>('get_service_status'),
  reconnectService: () => invoke<boolean>('reconnect_service'),
  manageWindowsService: (action: ServiceControlAction, account?: ServiceAccountChoice) =>
    invoke<ServiceStatusInfo>('manage_windows_service', { action, account }),
  getSystemStaticInfo: () => invoke<SystemStaticInfo>('get_system_static_info'),
  getSystemSnapshot: () => invoke<SystemSnapshot>('get_system_snapshot'),
  getSystemHistory: (sinceMs = 0, limit = 240) =>
    invoke<SystemHistoryPoint[]>('get_system_history', { sinceMs, limit }),

  getProcessList: () => invoke<ProcessInfo[]>('get_process_list'),
  getProcessDetail: (pid: number) => invoke<ProcessDetail>('get_process_detail', { pid }),
  setProcessPriority: (pid: number, priority: PriorityClass, confirmDangerousRealtime = false) =>
    invoke<PriorityClass>('set_process_priority', {
      pid,
      priority,
      confirmDangerousRealtime,
    }),
  setProcessCpuSets: (pid: number, cpuSetIds: number[]) =>
    invoke<CpuAffinityInfo>('set_process_cpu_sets', { pid, cpuSetIds }),
  setProcessEfficiencyMode: (pid: number, enabled: boolean) =>
    invoke<boolean>('set_process_efficiency_mode', { pid, enabled }),
  restoreProcessOriginal: (pid: number) =>
    invoke<OperationLogEntry>('restore_process_original', { pid }),
  terminateProcess: (pid: number) => invoke<OperationLogEntry>('terminate_process', { pid }),
  suspendProcess: (pid: number) => invoke<OperationLogEntry>('suspend_process', { pid }),
  resumeProcess: (pid: number) => invoke<OperationLogEntry>('resume_process', { pid }),
  openProcessFolder: (pid: number) => invoke<void>('open_process_folder', { pid }),

  getMemoryInfo: () => invoke<SystemMemoryInfo>('get_memory_info'),
  getMemoryHistory: (sinceMs = 0, limit = 240) =>
    invoke<MemoryHistoryPoint[]>('get_memory_history', { sinceMs, limit }),
  getMemoryCleanHistory: () => invoke<WorkingSetCleanResult[]>('get_memory_clean_history'),
  getMemoryCleanEffectiveness: () =>
    invoke<MemoryCleanEffectiveness[]>('get_memory_clean_effectiveness'),
  getAdvancedMemoryCapabilities: () =>
    invoke<AdvancedMemoryCapabilities>('get_advanced_memory_capabilities'),
  cleanProcessWorkingSet: (pid: number) =>
    invoke<WorkingSetCleanResult>('clean_process_working_set', { pid }),
  cleanAllUserWorkingSets: (minWorkingSetMb = 8) =>
    invoke<BulkWorkingSetCleanResult>('clean_all_user_working_sets', { minWorkingSetMb }),

  listRules: () => invoke<ProcessRule[]>('list_rules'),
  upsertRule: (rule: ProcessRule) => invoke<ProcessRule>('upsert_rule', { rule }),
  deleteRule: (ruleId: string) => invoke<boolean>('delete_rule', { ruleId }),
  getRuleConflicts: () => invoke<RuleConflict[]>('get_rule_conflicts'),
  getSchedulerSnapshot: () => invoke<DynamicSchedulerSnapshot>('get_scheduler_snapshot'),

  listWatchdogRules: () => invoke<WatchdogRule[]>('list_watchdog_rules'),
  upsertWatchdogRule: (rule: WatchdogRule) => invoke<WatchdogRule>('upsert_watchdog_rule', { rule }),
  deleteWatchdogRule: (id: string) => invoke<boolean>('delete_watchdog_rule', { id }),
  getWatchdogAlerts: () => invoke<WatchdogAlertEvent[]>('get_watchdog_alerts'),

  listPerformanceProfiles: () => invoke<PerformanceProfile[]>('list_performance_profiles'),
  upsertPerformanceProfile: (profile: PerformanceProfile) =>
    invoke<PerformanceProfile>('upsert_performance_profile', { profile }),
  deletePerformanceProfile: (id: string) => invoke<boolean>('delete_performance_profile', { id }),
  activatePerformanceMode: (id: string) => invoke<string>('activate_performance_mode', { id }),
  listPowerPlans: () => invoke<PowerPlanInfo[]>('list_power_plans'),
  setActivePowerPlan: (guid: string) => invoke<string>('set_active_power_plan', { guid }),

  getOperationLogs: (
    category: string | null = null,
    sinceMs: number | null = null,
    search: string | null = null,
    limit = 300,
  ) => invoke<OperationLogEntry[]>('get_operation_logs', { category, sinceMs, search, limit }),
  clearOperationLogs: (category: string | null = null) =>
    invoke<number>('clear_operation_logs', { category }),
  exportLogsCsv: (
    category: string | null = null,
    sinceMs: number | null = null,
    search: string | null = null,
    limit = 5000,
  ) => invoke<string>('export_logs_csv', { category, sinceMs, search, limit }),
  getAppConfig: () => invoke<AppConfig>('get_app_config'),
  updateAppConfig: (config: AppConfig) => invoke<AppConfig>('update_app_config', { config }),
  purgeOldData: () => invoke<number>('purge_old_data'),
  exportDataJson: () => invoke<string>('export_data_json'),
  exportRulesBundle: () => invoke<string>('export_rules_bundle'),
  importRulesBundle: (json: string) => invoke<BundleImportSummary>('import_rules_bundle', { json }),

  getAppVersion: () => invoke<string>('get_app_version'),
  checkForUpdates: (githubRepo?: string, includePrereleases?: boolean) =>
    invoke<UpdateCheckResult>('check_for_updates', { githubRepo, includePrereleases }),
  downloadUpdate: (asset: UpdateAssetInfo) =>
    invoke<UpdateDownloadResult>('download_update', { asset }),
  installDownloadedUpdate: (installerPath: string, silent = true) =>
    invoke<void>('install_downloaded_update', { installerPath, silent }),
  openReleaseUrl: (url: string) => invoke<void>('open_release_url', { url }),
  openUpdatesFolder: () => invoke<void>('open_updates_folder'),
  relaunchAsAdmin: () => invoke<void>('relaunch_as_admin'),

  onSystemSnapshot: (cb: (snap: SystemSnapshot) => void): Promise<UnlistenFn> =>
    listen<SystemSnapshot>('system-snapshot', (ev) => cb(ev.payload)),
  onProcessDelta: (cb: (delta: ProcessDeltaUpdate) => void): Promise<UnlistenFn> =>
    listen<ProcessDeltaUpdate>('process-delta', (ev) => cb(ev.payload)),
  onServiceStatusChanged: (
    cb: (ev: { connected: boolean; mode: string }) => void,
  ): Promise<UnlistenFn> => listen('service-status-changed', (ev) => cb(ev.payload as never)),
  onWatchdogAlert: (cb: (ev: WatchdogAlertEvent) => void): Promise<UnlistenFn> =>
    listen<WatchdogAlertEvent>('watchdog-alert', (ev) => cb(ev.payload)),
  onTrayBulkCleanResult: (cb: (ev: BulkWorkingSetCleanResult) => void): Promise<UnlistenFn> =>
    listen<BulkWorkingSetCleanResult>('tray-bulk-clean-result', (ev) => cb(ev.payload)),
  onAppConfigUpdated: (cb: (ev: AppConfig) => void): Promise<UnlistenFn> =>
    listen<AppConfig>('app-config-updated', (ev) => cb(ev.payload)),
  onPerformanceModeChanged: (cb: (modeId: string) => void): Promise<UnlistenFn> =>
    listen<string>('performance-mode-changed', (ev) => cb(ev.payload)),
  onUpdateDownloadProgress: (cb: (ev: UpdateDownloadProgress) => void): Promise<UnlistenFn> =>
    listen<UpdateDownloadProgress>('update-download-progress', (ev) => cb(ev.payload)),
};
