<template>
  <div class="page-shell">
    <div class="two-col-grid">
      <!-- General & Tray -->
      <n-card size="small" :title="t.settings.general">
        <n-form label-placement="left" label-width="195" size="small">
          <n-form-item :label="t.settings.language">
            <n-select
              v-model:value="form.language"
              :options="[
                { label: '简体中文', value: 'zh-CN' },
                { label: 'English', value: 'en-US' },
              ]"
            />
          </n-form-item>
          <n-form-item :label="t.settings.theme">
            <n-select
              v-model:value="form.theme"
              :options="[
                { label: t.settings.themeDark, value: 'dark' },
                { label: t.settings.themeLight, value: 'light' },
              ]"
            />
          </n-form-item>
          <n-form-item :label="t.settings.startWithWindows">
            <n-switch v-model:value="form.start_with_windows" />
          </n-form-item>
          <n-form-item :label="t.settings.minimizeToTray">
            <n-switch v-model:value="form.minimize_to_tray" />
          </n-form-item>
          <n-form-item :label="t.settings.stopServiceOnExit">
            <n-switch v-model:value="form.stop_service_on_exit" />
          </n-form-item>
        </n-form>
      </n-card>

      <!-- Monitoring & Logging -->
      <n-card size="small" :title="t.settings.monitoring">
        <n-form label-placement="left" label-width="195" size="small">
          <n-form-item :label="t.settings.procInterval">
            <n-input-number v-model:value="form.process_refresh_interval_ms" :min="250" :max="10000" :step="250" />
          </n-form-item>
          <n-form-item :label="t.settings.sysInterval">
            <n-input-number v-model:value="form.system_refresh_interval_ms" :min="250" :max="10000" :step="250" />
          </n-form-item>
          <n-form-item :label="t.settings.rulesAutoApply">
            <n-switch v-model:value="form.rules_auto_apply" />
          </n-form-item>
          <n-form-item :label="t.settings.logLevel">
            <n-select
              v-model:value="form.log_level"
              :options="[
                { label: 'error', value: 'error' },
                { label: 'warn', value: 'warn' },
                { label: 'info', value: 'info' },
                { label: 'debug', value: 'debug' },
              ]"
            />
          </n-form-item>
          <n-form-item :label="t.settings.retentionDays">
            <n-input-number v-model:value="form.history_retention_days" :min="1" :max="365" />
          </n-form-item>
        </n-form>
      </n-card>
    </div>

    <n-space>
      <n-button type="primary" :loading="saving" @click="handleSave">
        {{ t.settings.save }}
      </n-button>
      <n-button @click="handlePurge">{{ t.settings.purgeNow }}</n-button>
      <n-button @click="handleExport">{{ t.settings.exportAll }}</n-button>
    </n-space>

    <!-- Windows Background Service & One-Click UAC Management -->
    <n-card size="small" :title="t.settings.service">
      <n-space vertical size="medium">
        <n-descriptions v-if="appStore.serviceStatus" :column="3" bordered size="small">
          <n-descriptions-item :label="t.settings.runtimeMode">
            {{
              appStore.serviceStatus.connected_to_service
                ? t.settings.modeService
                : t.settings.modeLocal
            }}
          </n-descriptions-item>
          <n-descriptions-item :label="t.settings.serviceInstalled">
            <n-tag
              size="tiny"
              :type="appStore.serviceStatus.service_installed ? 'success' : 'default'"
            >
              {{ appStore.serviceStatus.service_installed ? t.status.yes : t.status.no }}
            </n-tag>
          </n-descriptions-item>
          <n-descriptions-item :label="t.settings.serviceRunning">
            <n-tag
              size="tiny"
              :type="appStore.serviceStatus.service_running ? 'success' : 'warning'"
            >
              {{ appStore.serviceStatus.service_running ? t.status.yes : t.status.no }}
            </n-tag>
          </n-descriptions-item>
          <n-descriptions-item :label="t.settings.pipeName">
            <span class="tabular-nums">{{ appStore.serviceStatus.pipe_name }}</span>
          </n-descriptions-item>
          <n-descriptions-item :label="t.settings.currentElevation">
            {{ appStore.serviceStatus.is_elevated ? t.status.elevated : t.status.standardUser }}
          </n-descriptions-item>
          <n-descriptions-item :label="t.settings.fgSyncStatus">
            <n-tag
              size="tiny"
              :type="appStore.serviceStatus.foreground_pid_synced ? 'success' : 'default'"
            >
              {{
                appStore.serviceStatus.foreground_pid_synced
                  ? t.settings.fgSyncedOk
                  : t.settings.fgSyncedIdle
              }}
            </n-tag>
          </n-descriptions-item>
        </n-descriptions>

        <n-form label-placement="left" label-width="140" size="small">
          <n-form-item :label="t.settings.serviceAccount">
            <n-select
              v-model:value="serviceAccount"
              style="max-width: 460px"
              :disabled="Boolean(appStore.serviceStatus?.service_installed)"
              :options="[
                { label: t.settings.accountLocalSystem, value: 'local_system' },
                { label: t.settings.accountLocalService, value: 'local_service' },
              ]"
            />
          </n-form-item>
        </n-form>

        <n-space wrap>
          <n-button
            v-if="!appStore.serviceStatus?.service_installed"
            type="primary"
            size="small"
            :loading="serviceBusy"
            @click="runServiceAction('install_and_start')"
          >
            {{ t.settings.btnInstallStart }}
          </n-button>

          <n-button
            v-if="appStore.serviceStatus?.service_installed && !appStore.serviceStatus?.service_running"
            type="success"
            size="small"
            :loading="serviceBusy"
            @click="runServiceAction('start')"
          >
            {{ t.settings.btnStart }}
          </n-button>

          <n-button
            v-if="appStore.serviceStatus?.service_running"
            type="warning"
            size="small"
            :loading="serviceBusy"
            @click="runServiceAction('stop')"
          >
            {{ t.settings.btnStop }}
          </n-button>

          <n-button
            v-if="appStore.serviceStatus?.service_installed"
            type="error"
            secondary
            size="small"
            :loading="serviceBusy"
            @click="confirmUninstallService"
          >
            {{ t.settings.btnUninstall }}
          </n-button>

          <n-button size="small" :loading="serviceBusy" @click="appStore.refreshServiceStatus">
            {{ t.processes.refresh }}
          </n-button>
        </n-space>

        <n-alert type="info" size="small">
          {{ t.settings.serviceHint }}
        </n-alert>
      </n-space>
    </n-card>
  </div>
</template>

<script setup lang="ts">
import { ref, watch } from 'vue';
import { useDialog, useMessage } from 'naive-ui';
import { backend } from '@/services/backend';
import { useAppStore } from '@/stores/app';
import { useI18n } from '@/i18n';
import {
  clonePlain,
  type AppConfig,
  type ServiceAccountChoice,
  type ServiceControlAction,
} from '@/types/api';

const appStore = useAppStore();
const message = useMessage();
const dialog = useDialog();
const { t } = useI18n();

const saving = ref(false);
const serviceBusy = ref(false);
const serviceAccount = ref<ServiceAccountChoice>('local_system');
const form = ref<AppConfig>(clonePlain(appStore.config));

watch(
  () => appStore.config,
  (v) => {
    form.value = clonePlain(v);
  },
  { deep: true },
);

async function handleSave() {
  saving.value = true;
  try {
    await appStore.saveConfig(clonePlain(form.value));
    message.success(t.value.settings.msgSaved);
  } catch (err) {
    message.error(String(err));
  } finally {
    saving.value = false;
  }
}

async function handlePurge() {
  try {
    const deleted = await backend.purgeOldData();
    message.success(t.value.settings.msgPurged.replace('{count}', String(deleted)));
  } catch (err) {
    message.error(String(err));
  }
}

async function handleExport() {
  try {
    const jsonText = await backend.exportDataJson();
    const blob = new Blob([jsonText], { type: 'application/json' });
    const url = URL.createObjectURL(blob);
    const a = document.createElement('a');
    a.href = url;
    a.download = `rust-system-optimizer-backup-${Date.now()}.json`;
    a.click();
    URL.revokeObjectURL(url);
    message.success(t.value.logs.msgJsonExported);
  } catch (err) {
    message.error(String(err));
  }
}

async function runServiceAction(action: ServiceControlAction) {
  serviceBusy.value = true;
  try {
    const status = await backend.manageWindowsService(action, serviceAccount.value);
    appStore.serviceStatus = status;
    message.success(t.value.settings.msgServiceActionOk);
  } catch (err) {
    message.error(String(err));
  } finally {
    serviceBusy.value = false;
  }
}

function confirmUninstallService() {
  dialog.warning({
    title: t.value.settings.confirmUninstallTitle,
    content: t.value.settings.confirmUninstallDesc,
    positiveText: t.value.common.confirm,
    negativeText: t.value.common.cancel,
    onPositiveClick: () => runServiceAction('uninstall'),
  });
}
</script>
