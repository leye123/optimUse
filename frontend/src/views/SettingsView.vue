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

    <!-- Online Updates & About -->
    <n-card size="small" :title="t.settings.updatesTitle">
      <n-space vertical size="medium">
        <n-descriptions :column="3" bordered size="small">
          <n-descriptions-item :label="t.settings.currentVersion">
            <span class="tabular-nums">v{{ appStore.appVersion }}</span>
          </n-descriptions-item>
          <n-descriptions-item :label="t.settings.licenseLabel">
            MIT License
          </n-descriptions-item>
          <n-descriptions-item :label="t.settings.projectRepo">
            <n-button
              text
              type="primary"
              size="small"
              @click="openRepoPage"
            >
              https://github.com/{{ form.updates.github_repo }}
            </n-button>
          </n-descriptions-item>
        </n-descriptions>

        <n-form label-placement="left" label-width="250" size="small">
          <n-form-item :label="t.settings.autoCheckUpdates">
            <n-switch v-model:value="form.updates.auto_check_on_startup" />
          </n-form-item>
          <n-form-item :label="t.settings.includePrereleases">
            <n-switch v-model:value="form.updates.include_prereleases" />
          </n-form-item>
          <n-form-item :label="t.settings.githubRepoInput">
            <n-input
              v-model:value="form.updates.github_repo"
              style="max-width: 340px"
              placeholder="leye123/optimUse"
            />
          </n-form-item>
        </n-form>

        <n-space wrap>
          <n-button
            type="primary"
            size="small"
            :loading="appStore.checkingUpdate"
            @click="handleCheckUpdates"
          >
            {{ t.settings.btnCheckUpdates }}
          </n-button>
          <n-button size="small" @click="openReleasesPage">
            {{ t.settings.btnOpenReleases }}
          </n-button>
          <n-button size="small" @click="handleOpenUpdatesFolder">
            {{ t.settings.btnOpenUpdatesDir }}
          </n-button>
        </n-space>

        <n-alert v-if="appStore.updateError" type="error" size="small">
          {{ appStore.updateError }}
        </n-alert>

        <n-alert
          v-else-if="appStore.updateResult?.status === 'up_to_date'"
          type="success"
          size="small"
        >
          {{
            t.settings.updateUpToDate.replace(
              '{version}',
              appStore.updateResult.latest_version ?? appStore.appVersion,
            )
          }}
        </n-alert>

        <n-alert
          v-else-if="appStore.updateResult?.status === 'no_release_published'"
          type="info"
          size="small"
        >
          <div>
            {{ t.settings.updateNoRelease.replace('{version}', appStore.appVersion) }}
          </div>
          <div v-if="appStore.updateResult.has_prerelease_only" style="margin-top: 4px">
            {{ t.settings.updateNoReleasePrereleaseHint }}
          </div>
        </n-alert>

        <n-card
          v-else-if="appStore.updateResult?.status === 'update_available'"
          size="small"
          embedded
        >
          <n-space vertical size="small">
            <n-space align="center" justify="space-between" wrap>
              <n-space align="center">
                <strong style="font-size: 14px">
                  {{
                    t.settings.updateFoundTitle.replace(
                      '{version}',
                      appStore.updateResult.latest_version ?? '',
                    )
                  }}
                </strong>
                <n-tag v-if="appStore.updateResult.prerelease" size="tiny" type="warning">
                  {{ t.settings.updatePrereleaseTag }}
                </n-tag>
              </n-space>
              <span v-if="appStore.updateResult.published_at" style="font-size: 12px; opacity: 0.7">
                {{ t.settings.updatePublishedAt }}:
                {{ new Date(appStore.updateResult.published_at).toLocaleString() }}
              </span>
            </n-space>

            <pre
              v-if="appStore.updateResult.release_notes"
              class="release-notes-box"
            >{{ appStore.updateResult.release_notes }}</pre>

            <template v-if="appStore.updateResult.installer_asset">
              <n-space align="center" wrap>
                <span>
                  {{ t.settings.updateAssetLabel }}:
                  <strong>{{ appStore.updateResult.installer_asset.name }}</strong>
                  ({{ formatBytes(appStore.updateResult.installer_asset.size_bytes) }})
                </span>
                <n-tag
                  size="tiny"
                  :type="
                    appStore.updateResult.installer_asset.checksum_download_url
                      ? 'success'
                      : 'warning'
                  "
                >
                  {{
                    appStore.updateResult.installer_asset.checksum_download_url
                      ? t.settings.updateChecksumPresent
                      : t.settings.updateChecksumMissing
                  }}
                </n-tag>
              </n-space>

              <div v-if="appStore.downloadingUpdate && appStore.downloadProgress">
                <div style="font-size: 12px; margin-bottom: 4px" class="tabular-nums">
                  {{ downloadPhaseLabel }}
                  ({{ formatBytes(appStore.downloadProgress.downloaded_bytes) }}
                  <template v-if="appStore.downloadProgress.total_bytes">
                    / {{ formatBytes(appStore.downloadProgress.total_bytes) }}
                  </template>
                  )
                </div>
                <n-progress
                  type="line"
                  :percentage="Math.round(appStore.downloadProgress.percent ?? 0)"
                  :processing="appStore.downloadingUpdate"
                  indicator-placement="inside"
                />
              </div>

              <n-alert
                v-if="appStore.downloadedUpdate"
                :type="appStore.downloadedUpdate.checksum_verified ? 'success' : 'warning'"
                size="small"
              >
                <div>
                  {{
                    appStore.downloadedUpdate.checksum_verified
                      ? t.settings.updateDownloadReadyVerified
                      : t.settings.updateDownloadReadyUnverified
                  }}
                </div>
                <div style="font-size: 11px; margin-top: 4px; word-break: break-all" class="tabular-nums">
                  SHA-256: {{ appStore.downloadedUpdate.sha256 }}
                </div>
                <div v-if="appStore.downloadedUpdate.authenticode_status" style="margin-top: 4px">
                  <n-tag
                    size="tiny"
                    :type="
                      appStore.downloadedUpdate.authenticode_status === 'verified'
                        ? 'success'
                        : 'info'
                    "
                  >
                    {{
                      appStore.downloadedUpdate.authenticode_status === 'verified'
                        ? t.settings.updateAuthVerified
                        : t.settings.updateAuthUnsigned
                    }}
                  </n-tag>
                </div>
                <div style="font-size: 11px; margin-top: 2px; opacity: 0.85">
                  {{ t.settings.updateTargetDir }}:
                  {{
                    appStore.downloadedUpdate.detected_install_dir ||
                    t.settings.updateTargetDirDefault
                  }}
                </div>
              </n-alert>

              <n-space wrap>
                <n-button
                  v-if="!appStore.downloadedUpdate"
                  type="primary"
                  size="small"
                  :loading="appStore.downloadingUpdate"
                  @click="handleDownloadUpdate"
                >
                  {{ t.settings.btnDownloadUpdate }}
                </n-button>
                <n-button
                  v-if="appStore.downloadedUpdate"
                  type="success"
                  size="small"
                  @click="confirmInstallUpdate(true)"
                >
                  {{ t.settings.btnInstallNow }}
                </n-button>
                <n-button
                  v-if="appStore.downloadedUpdate"
                  size="small"
                  secondary
                  @click="confirmInstallUpdate(false)"
                >
                  {{ t.settings.btnInstallWizard }}
                </n-button>
                <n-button size="small" @click="openReleasesPage">
                  {{ t.settings.btnOpenReleases }}
                </n-button>
              </n-space>
            </template>

            <n-alert v-else type="warning" size="small">
              {{ t.settings.updateNoAssetWarn }}
            </n-alert>
          </n-space>
        </n-card>

        <n-alert type="default" size="small">
          {{ t.settings.updatePrivacyHint }}
        </n-alert>
      </n-space>
    </n-card>
  </div>
</template>

<script setup lang="ts">
import { computed, ref, watch } from 'vue';
import { useDialog, useMessage } from 'naive-ui';
import { backend } from '@/services/backend';
import { useAppStore } from '@/stores/app';
import { useI18n } from '@/i18n';
import {
  clonePlain,
  formatBytes,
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

const downloadPhaseLabel = computed(() => {
  const phase = appStore.downloadProgress?.phase;
  if (phase === 'verifying') return t.value.settings.updatePhaseVerifying;
  if (phase === 'completed') return t.value.settings.updatePhaseCompleted;
  return t.value.settings.updatePhaseDownloading;
});

async function handleCheckUpdates() {
  await appStore.checkForUpdates(
    form.value.updates.github_repo,
    form.value.updates.include_prereleases,
    false,
  );
}

async function handleDownloadUpdate() {
  const res = await appStore.downloadLatestUpdate();
  if (res) {
    message.success(t.value.settings.updateDownloadOk);
  }
}

function confirmInstallUpdate(silent = true) {
  dialog.warning({
    title: t.value.settings.updateInstallConfirmTitle,
    content: t.value.settings.updateInstallConfirmDesc,
    positiveText: t.value.common.confirm,
    negativeText: t.value.common.cancel,
    onPositiveClick: async () => {
      try {
        message.info(t.value.settings.updateLaunchingMsg);
        await appStore.installDownloadedUpdate(silent);
      } catch (err) {
        message.error(String(err));
      }
    },
  });
}

async function openRepoPage() {
  try {
    const repo = form.value.updates.github_repo.trim() || 'leye123/optimUse';
    await backend.openReleaseUrl(`https://github.com/${repo}`);
  } catch (err) {
    message.error(String(err));
  }
}

async function openReleasesPage() {
  try {
    const url =
      appStore.updateResult?.release_url ||
      `https://github.com/${form.value.updates.github_repo.trim() || 'leye123/optimUse'}/releases`;
    await backend.openReleaseUrl(url);
  } catch (err) {
    message.error(String(err));
  }
}

async function handleOpenUpdatesFolder() {
  try {
    await backend.openUpdatesFolder();
  } catch (err) {
    message.error(String(err));
  }
}
</script>

<style scoped>
.release-notes-box {
  margin: 0;
  padding: 10px 12px;
  max-height: 220px;
  overflow-y: auto;
  white-space: pre-wrap;
  word-break: break-word;
  font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: 12px;
  line-height: 1.5;
  border-radius: 6px;
  background: rgba(128, 128, 128, 0.1);
}
</style>
