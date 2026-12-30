import { defineStore } from 'pinia';
import { ref } from 'vue';
import { backend, isTauriRuntime } from '@/services/backend';
import type {
  AppConfig,
  ServiceStatusInfo,
  SystemStaticInfo,
  UpdateCheckResult,
  UpdateDownloadProgress,
  UpdateDownloadResult,
} from '@/types/api';

const defaultConfig = (): AppConfig => ({
  version: 1,
  language: 'zh-CN',
  theme: 'dark',
  start_with_windows: false,
  minimize_to_tray: true,
  stop_service_on_exit: false,
  process_refresh_interval_ms: 1000,
  system_refresh_interval_ms: 1000,
  history_retention_days: 14,
  log_level: 'info',
  rules_auto_apply: true,
  active_performance_mode: 'normal',
  dynamic_scheduler: {
    enabled: false,
    dry_run: true,
    system_cpu_high_pct: 85,
    system_high_duration_secs: 5,
    process_cpu_high_pct: 20,
    process_high_duration_secs: 10,
    system_cpu_restore_pct: 65,
    restore_duration_secs: 10,
    cooldown_secs: 30,
    protect_foreground: true,
    whitelist: ['explorer.exe', 'obs64.exe', 'discord.exe'],
  },
  auto_memory_clean: {
    enabled: false,
    clean_scope: 'all_user_processes',
    min_working_set_mb: 16,
    memory_threshold_pct: 85,
    hysteresis_pct: 5,
    duration_secs: 15,
    interval_secs: 300,
    min_available_mb: 1024,
    cooldown_secs: 120,
    allowed_processes: [],
    excluded_processes: ['sqlservr.exe', 'postgres.exe', 'mysqld.exe'],
  },
  process_table: {
    visible_columns: [
      'working_set',
      'private_bytes',
      'threads',
      'handles',
      'priority',
      'cpu_sets',
      'status',
    ],
    sort_column: 'cpu_usage_normalized_pct',
    sort_order: 'descend',
    filter_mode: 'all',
    column_widths: {},
  },
  updates: {
    auto_check_on_startup: false,
    include_prereleases: false,
    github_repo: 'leye123/optimUse',
  },
});

export const useAppStore = defineStore('app', () => {
  const config = ref<AppConfig>(defaultConfig());
  const serviceStatus = ref<ServiceStatusInfo | null>(null);
  const staticInfo = ref<SystemStaticInfo | null>(null);
  const appVersion = ref('0.2.1');
  const initialized = ref(false);

  // Online update state
  const updateResult = ref<UpdateCheckResult | null>(null);
  const updateError = ref<string | null>(null);
  const checkingUpdate = ref(false);
  const downloadingUpdate = ref(false);
  const downloadProgress = ref<UpdateDownloadProgress | null>(null);
  const downloadedUpdate = ref<UpdateDownloadResult | null>(null);
  let progressListenerBound = false;

  async function init() {
    if (initialized.value || !isTauriRuntime()) return;
    try {
      const [cfg, status, sysStatic, ver] = await Promise.all([
        backend.getAppConfig(),
        backend.getServiceStatus(),
        backend.getSystemStaticInfo(),
        backend.getAppVersion().catch(() => '0.2.1'),
      ]);
      config.value = {
        ...defaultConfig(),
        ...cfg,
        auto_memory_clean: {
          ...defaultConfig().auto_memory_clean,
          ...(cfg.auto_memory_clean ?? {}),
        },
        updates: {
          ...defaultConfig().updates,
          ...(cfg.updates ?? {}),
        },
      };
      serviceStatus.value = status;
      staticInfo.value = sysStatic;
      appVersion.value = ver;
      initialized.value = true;

      if (!progressListenerBound) {
        progressListenerBound = true;
        void backend.onUpdateDownloadProgress((ev) => {
          downloadProgress.value = ev;
        });
      }

      if (config.value.updates.auto_check_on_startup) {
        window.setTimeout(() => {
          void checkForUpdates(undefined, undefined, true);
        }, 2500);
      }
    } catch (e) {
      console.error('App store initialization failed:', e);
    }
  }

  async function checkForUpdates(
    githubRepo?: string,
    includePrereleases?: boolean,
    silent = false,
  ): Promise<UpdateCheckResult | null> {
    if (!isTauriRuntime() || checkingUpdate.value) return null;
    checkingUpdate.value = true;
    updateError.value = null;
    try {
      const res = await backend.checkForUpdates(
        githubRepo ?? config.value.updates.github_repo,
        includePrereleases ?? config.value.updates.include_prereleases,
      );
      updateResult.value = res;
      // Clear stale download if remote release changed
      if (
        downloadedUpdate.value &&
        res.installer_asset?.name !== downloadedUpdate.value.file_name
      ) {
        downloadedUpdate.value = null;
        downloadProgress.value = null;
      }
      return res;
    } catch (err) {
      if (!silent) {
        updateError.value = String(err);
      }
      return null;
    } finally {
      checkingUpdate.value = false;
    }
  }

  async function downloadLatestUpdate(): Promise<UpdateDownloadResult | null> {
    if (!isTauriRuntime() || downloadingUpdate.value) return null;
    const asset = updateResult.value?.installer_asset;
    if (!asset) return null;
    downloadingUpdate.value = true;
    updateError.value = null;
    downloadProgress.value = {
      asset_name: asset.name,
      downloaded_bytes: 0,
      total_bytes: asset.size_bytes || null,
      percent: 0,
      phase: 'downloading',
    };
    try {
      const result = await backend.downloadUpdate(asset);
      downloadedUpdate.value = result;
      return result;
    } catch (err) {
      updateError.value = String(err);
      downloadProgress.value = null;
      return null;
    } finally {
      downloadingUpdate.value = false;
    }
  }

  async function installDownloadedUpdate(silent = true): Promise<void> {
    if (!isTauriRuntime() || !downloadedUpdate.value) return;
    await backend.installDownloadedUpdate(downloadedUpdate.value.file_path, silent);
  }

  async function refreshServiceStatus() {
    if (!isTauriRuntime()) return;
    serviceStatus.value = await backend.getServiceStatus();
  }

  async function reconnectService(): Promise<boolean> {
    if (!isTauriRuntime()) return false;
    const ok = await backend.reconnectService();
    await refreshServiceStatus();
    return ok;
  }

  async function saveConfig(next: AppConfig) {
    if (!isTauriRuntime()) {
      config.value = next;
      return next;
    }
    const saved = await backend.updateAppConfig(next);
    config.value = saved;
    await refreshServiceStatus();
    return saved;
  }

  async function toggleTheme() {
    const next: AppConfig = {
      ...config.value,
      theme: config.value.theme === 'dark' ? 'light' : 'dark',
    };
    await saveConfig(next);
  }

  async function toggleLanguage() {
    const next: AppConfig = {
      ...config.value,
      language: config.value.language === 'zh-CN' ? 'en-US' : 'zh-CN',
    };
    await saveConfig(next);
  }

  return {
    config,
    serviceStatus,
    staticInfo,
    appVersion,
    initialized,
    updateResult,
    updateError,
    checkingUpdate,
    downloadingUpdate,
    downloadProgress,
    downloadedUpdate,
    init,
    refreshServiceStatus,
    reconnectService,
    saveConfig,
    toggleTheme,
    toggleLanguage,
    checkForUpdates,
    downloadLatestUpdate,
    installDownloadedUpdate,
  };
});
