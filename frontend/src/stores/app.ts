import { defineStore } from 'pinia';
import { ref } from 'vue';
import { backend, isTauriRuntime } from '@/services/backend';
import type { AppConfig, ServiceStatusInfo, SystemStaticInfo } from '@/types/api';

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
});

export const useAppStore = defineStore('app', () => {
  const config = ref<AppConfig>(defaultConfig());
  const serviceStatus = ref<ServiceStatusInfo | null>(null);
  const staticInfo = ref<SystemStaticInfo | null>(null);
  const initialized = ref(false);

  async function init() {
    if (initialized.value || !isTauriRuntime()) return;
    try {
      const [cfg, status, sysStatic] = await Promise.all([
        backend.getAppConfig(),
        backend.getServiceStatus(),
        backend.getSystemStaticInfo(),
      ]);
      config.value = cfg;
      serviceStatus.value = status;
      staticInfo.value = sysStatic;
      initialized.value = true;
    } catch (e) {
      console.error('App store initialization failed:', e);
    }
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
    initialized,
    init,
    refreshServiceStatus,
    reconnectService,
    saveConfig,
    toggleTheme,
    toggleLanguage,
  };
});
