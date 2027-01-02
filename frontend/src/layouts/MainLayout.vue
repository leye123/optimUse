<template>
  <n-layout has-sider style="height: 100vh">
    <n-layout-sider
      bordered
      collapse-mode="width"
      :collapsed-width="64"
      :width="216"
      :collapsed="collapsed"
      show-trigger
      @collapse="collapsed = true"
      @expand="collapsed = false"
    >
      <div class="brand-header" :class="{ collapsed }">
        <div class="brand-logo">R</div>
        <div v-if="!collapsed" class="brand-text">
          <div class="brand-title">{{ t.brandTitle }}</div>
          <div class="brand-sub">v{{ appStore.appVersion }} · Win64</div>
        </div>
      </div>

      <n-menu
        :collapsed="collapsed"
        :collapsed-width="64"
        :collapsed-icon-size="18"
        :options="menuOptions"
        :value="activeKey"
        @update:value="handleNav"
      />
    </n-layout-sider>

    <n-layout>
      <n-layout-header bordered class="top-bar">
        <div class="top-bar-left">
          <n-tag
            size="small"
            round
            :type="appStore.serviceStatus?.connected_to_service ? 'success' : 'warning'"
          >
            {{
              appStore.serviceStatus?.connected_to_service
                ? t.status.serviceConnected
                : t.status.localFallback
            }}
          </n-tag>

          <n-tag
            v-if="appStore.serviceStatus"
            size="small"
            round
            :type="appStore.serviceStatus.is_elevated ? 'info' : 'default'"
          >
            {{
              appStore.serviceStatus.is_elevated ? t.status.elevated : t.status.standardUser
            }}
          </n-tag>

          <n-tag
            v-if="appStore.serviceStatus?.connected_to_service && appStore.serviceStatus?.foreground_pid_synced"
            size="small"
            round
            type="success"
            :bordered="false"
          >
            {{ t.status.fgSynced }}
          </n-tag>

          <n-tag
            v-if="appStore.config.dynamic_scheduler.enabled"
            size="small"
            round
            :type="appStore.config.dynamic_scheduler.dry_run ? 'warning' : 'success'"
          >
            {{
              appStore.config.dynamic_scheduler.dry_run
                ? t.status.dryRun
                : t.status.schedulerActive
            }}
          </n-tag>

          <n-tag
            v-if="appStore.serviceStatus?.monitor_healthy === false"
            size="small"
            round
            type="error"
          >
            {{ t.status.monitorDegraded }}
          </n-tag>

          <n-button
            v-if="appStore.serviceStatus && !appStore.serviceStatus.is_elevated"
            size="tiny"
            quaternary
            type="warning"
            :loading="relaunchingAdmin"
            @click="handleRelaunchAdmin"
          >
            {{ t.status.relaunchAdmin }}
          </n-button>

          <n-button
            v-if="appStore.updateResult?.status === 'update_available'"
            size="tiny"
            type="success"
            secondary
            round
            @click="handleNav('settings')"
          >
            {{ t.status.updateAvailable }} v{{ appStore.updateResult.latest_version }}
          </n-button>

          <n-button
            v-if="!appStore.serviceStatus?.connected_to_service"
            size="tiny"
            quaternary
            type="primary"
            :loading="reconnecting"
            @click="handleReconnect"
          >
            {{ t.status.reconnect }}
          </n-button>
        </div>

        <div class="top-bar-right">
          <span v-if="monitorStore.snapshot" class="mini-telemetry tabular-nums">
            CPU {{ monitorStore.snapshot.total_cpu_usage_pct.toFixed(1) }}% · RAM
            {{ monitorStore.snapshot.memory.memory_load_pct.toFixed(1) }}%
          </span>

          <n-button size="small" quaternary @click="appStore.toggleLanguage">
            {{ appStore.config.language === 'zh-CN' ? 'EN' : '中文' }}
          </n-button>

          <n-button size="small" quaternary @click="appStore.toggleTheme">
            <template #icon>
              <Sun v-if="appStore.config.theme === 'dark'" :size="16" />
              <Moon v-else :size="16" />
            </template>
          </n-button>
        </div>
      </n-layout-header>

      <n-layout-content
        :native-scrollbar="false"
        style="height: calc(100vh - 48px)"
      >
        <div v-if="serviceVersionMismatch" style="padding: 10px 16px 0 16px">
          <n-alert type="warning" size="small" :title="t.status.versionMismatchTitle">
            <n-space align="center" justify="space-between" wrap>
              <span>
                {{
                  t.status.versionMismatchDesc
                    .replace('{service}', appStore.serviceStatus?.service_version ?? '?')
                    .replace('{app}', appStore.appVersion)
                }}
              </span>
              <n-button size="tiny" type="warning" secondary @click="handleNav('settings')">
                {{ t.status.openSettings }}
              </n-button>
            </n-space>
          </n-alert>
        </div>
        <router-view />
      </n-layout-content>
    </n-layout>
  </n-layout>
</template>

<script setup lang="ts">
import { computed, h, onMounted, onUnmounted, ref } from 'vue';
import { useRoute, useRouter } from 'vue-router';
import { useMessage, useNotification, type MenuOption } from 'naive-ui';
import type { UnlistenFn } from '@tauri-apps/api/event';
import {
  Activity,
  Cpu,
  HardDrive,
  Sliders,
  Gauge,
  ScrollText,
  Settings,
  Sun,
  Moon,
} from 'lucide-vue-next';
import { backend, isTauriRuntime } from '@/services/backend';
import { useAppStore } from '@/stores/app';
import { useMonitorStore } from '@/stores/monitor';
import { useI18n } from '@/i18n';
import { formatBytes } from '@/types/api';

const router = useRouter();
const route = useRoute();
const message = useMessage();
const notification = useNotification();
const appStore = useAppStore();
const monitorStore = useMonitorStore();
const { t } = useI18n();

const serviceVersionMismatch = computed(() => {
  const st = appStore.serviceStatus;
  if (!st?.connected_to_service || !st.service_version || !appStore.appVersion) {
    return false;
  }
  return st.service_version !== appStore.appVersion;
});

let trayUnlisteners: UnlistenFn[] = [];

onMounted(async () => {
  if (!isTauriRuntime()) return;
  trayUnlisteners = await Promise.all([
    backend.onWatchdogAlert((ev) => {
      const unit = ev.metric === 'cpu_normalized_pct' ? '%' : ' MiB';
      notification.warning({
        title: `Watchdog: ${ev.rule_name}`,
        content: `${ev.process_name} (PID ${ev.pid}): ${ev.observed_value.toFixed(1)}${unit} ≥ ${ev.threshold}${unit} · ${ev.action_result}`,
        duration: 7000,
      });
    }),
    backend.onTrayBulkCleanResult((res) => {
      notification.success({
        title: t.value.memory.bulkCleanTitle,
        content: t.value.memory.bulkSummary
          .replace('{cleaned}', String(res.cleaned_count))
          .replace('{attempted}', String(res.attempted_count))
          .replace('{skipped}', String(res.skipped_count))
          .replace('{failed}', String(res.failed_count))
          .replace('{beforeWs}', formatBytes(res.total_before_working_set_bytes))
          .replace('{afterWs}', formatBytes(res.total_after_working_set_bytes))
          .replace('{deltaWs}', formatBytes(Math.max(0, res.total_reclaimed_working_set_bytes)))
          .replace('{beforePct}', res.system_before_load_pct.toFixed(1))
          .replace('{afterPct}', res.system_after_load_pct.toFixed(1)),
        duration: 6500,
      });
    }),
    backend.onAppConfigUpdated((cfg) => {
      appStore.config = cfg;
    }),
    backend.onPerformanceModeChanged((modeId) => {
      appStore.config = { ...appStore.config, active_performance_mode: modeId };
      void appStore.refreshServiceStatus();
    }),
  ]);
});

onUnmounted(() => {
  for (const fn of trayUnlisteners) fn();
  trayUnlisteners = [];
});

const collapsed = ref(false);
const reconnecting = ref(false);
const relaunchingAdmin = ref(false);

const activeKey = computed(() => String(route.name || 'dashboard'));

function renderIcon(comp: unknown) {
  return () => h(comp as never, { size: 17 });
}

const menuOptions = computed<MenuOption[]>(() => [
  { label: t.value.nav.dashboard, key: 'dashboard', icon: renderIcon(Activity) },
  { label: t.value.nav.processes, key: 'processes', icon: renderIcon(Cpu) },
  { label: t.value.nav.memory, key: 'memory', icon: renderIcon(HardDrive) },
  { label: t.value.nav.rules, key: 'rules', icon: renderIcon(Sliders) },
  { label: t.value.nav.performance, key: 'performance', icon: renderIcon(Gauge) },
  { label: t.value.nav.logs, key: 'logs', icon: renderIcon(ScrollText) },
  { label: t.value.nav.settings, key: 'settings', icon: renderIcon(Settings) },
]);

function handleNav(key: string) {
  void router.push({ name: key });
}

async function handleReconnect() {
  reconnecting.value = true;
  try {
    const ok = await appStore.reconnectService();
    if (ok) {
      message.success(t.value.status.serviceConnected);
    } else {
      message.warning(t.value.status.localFallback);
    }
  } finally {
    reconnecting.value = false;
  }
}

async function handleRelaunchAdmin() {
  relaunchingAdmin.value = true;
  try {
    await backend.relaunchAsAdmin();
  } catch (err) {
    message.error(String(err));
  } finally {
    relaunchingAdmin.value = false;
  }
}
</script>

<style scoped>
.brand-header {
  height: 52px;
  display: flex;
  align-items: center;
  gap: 10px;
  padding: 0 14px;
  border-bottom: 1px solid rgba(128, 128, 128, 0.16);
}
.brand-header.collapsed {
  justify-content: center;
  padding: 0;
}
.brand-logo {
  width: 30px;
  height: 30px;
  border-radius: 7px;
  background: linear-gradient(135deg, #0ea5e9, #10b981);
  color: #fff;
  font-weight: 700;
  display: flex;
  align-items: center;
  justify-content: center;
  flex-shrink: 0;
}
.brand-title {
  font-size: 13px;
  font-weight: 600;
  line-height: 1.2;
}
.brand-sub {
  font-size: 11px;
  opacity: 0.6;
}
.top-bar {
  height: 48px;
  padding: 0 18px;
  display: flex;
  align-items: center;
  justify-content: space-between;
}
.top-bar-left,
.top-bar-right {
  display: flex;
  align-items: center;
  gap: 8px;
}
.mini-telemetry {
  font-size: 12px;
  opacity: 0.78;
  margin-right: 6px;
}
</style>
