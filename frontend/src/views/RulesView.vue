<template>
  <div class="page-shell">
    <n-tabs type="line" animated @update:value="handleTabChange">
      <!-- Tab 1: Persistent Process Rules -->
      <n-tab-pane name="rules" :tab="t.rules.tabRules">
        <n-space vertical size="medium">
          <n-alert v-if="conflicts.length > 0" type="warning" size="small">
            <strong>{{ t.rules.conflictsFound.replace('{count}', String(conflicts.length)) }}</strong>
            <div v-for="c in conflicts" :key="`${c.rule_a_id}-${c.rule_b_id}`" style="font-size: 12px">
              • {{ c.rule_a_name }} ↔ {{ c.rule_b_name }}: {{ c.reason }}
            </div>
          </n-alert>

          <n-space justify="space-between" align="center" wrap>
            <n-space align="center">
              <span>{{ t.rules.autoApplyLabel }}:</span>
              <n-switch
                :value="appStore.config.rules_auto_apply"
                @update:value="toggleRulesAutoApply"
              />
            </n-space>
            <n-space align="center">
              <n-button size="small" @click="exportBundle">
                {{ t.rules.exportBundleBtn }}
              </n-button>
              <n-button size="small" @click="triggerImportBundle">
                {{ t.rules.importBundleBtn }}
              </n-button>
              <input
                ref="importFileInput"
                type="file"
                accept=".json,application/json"
                style="display: none"
                @change="handleImportBundleFile"
              />
              <n-button type="primary" size="small" @click="openNewRule">
                {{ t.rules.addRule }}
              </n-button>
            </n-space>
          </n-space>

          <n-data-table
            size="small"
            :columns="ruleColumns"
            :data="rules"
            :row-key="(r: ProcessRule) => r.rule_id"
          />
        </n-space>
      </n-tab-pane>

      <!-- Tab 2: ProBalance-inspired Dynamic CPU Scheduler -->
      <n-tab-pane name="scheduler" :tab="t.rules.tabScheduler">
        <n-space vertical size="medium">
          <n-alert type="info" size="small">
            {{ t.rules.schedulerDesc }}
          </n-alert>

          <n-card size="small" v-if="schedSnap">
            <n-space align="center" size="large">
              <n-statistic
                :label="t.rules.statHighLoad"
                :value="schedSnap.system_in_high_load ? t.status.yes : t.status.no"
              />
              <n-statistic :label="t.rules.statThrottled" :value="schedSnap.throttled_count" />
              <n-statistic
                :label="t.rules.statMode"
                :value="schedSnap.dry_run ? t.rules.modeDryRun : t.rules.modeLive"
              />
            </n-space>
          </n-card>

          <n-card size="small">
            <n-form label-placement="left" label-width="225" size="small">
              <n-form-item :label="t.rules.enableSched">
                <n-switch v-model:value="schedForm.enabled" />
              </n-form-item>
              <n-form-item :label="t.rules.dryRunMode">
                <n-switch v-model:value="schedForm.dry_run" />
              </n-form-item>
              <n-form-item :label="t.rules.protectFg">
                <n-switch v-model:value="schedForm.protect_foreground" />
              </n-form-item>
              <n-form-item :label="t.rules.sysHighPct">
                <n-input-number v-model:value="schedForm.system_cpu_high_pct" :min="30" :max="99" />
              </n-form-item>
              <n-form-item :label="t.rules.sysHighDur">
                <n-input-number v-model:value="schedForm.system_high_duration_secs" :min="2" :max="300" />
              </n-form-item>
              <n-form-item :label="t.rules.procHighPct">
                <n-input-number v-model:value="schedForm.process_cpu_high_pct" :min="5" :max="95" />
              </n-form-item>
              <n-form-item :label="t.rules.procHighDur">
                <n-input-number v-model:value="schedForm.process_high_duration_secs" :min="2" :max="600" />
              </n-form-item>
              <n-form-item :label="t.rules.restoreThresholdDur">
                <n-space>
                  <n-input-number v-model:value="schedForm.system_cpu_restore_pct" :min="10" :max="90" style="width: 120px" />
                  <n-input-number v-model:value="schedForm.restore_duration_secs" :min="2" :max="300" style="width: 120px" />
                </n-space>
              </n-form-item>
              <n-form-item :label="t.rules.cooldownAfterRestore">
                <n-input-number v-model:value="schedForm.cooldown_secs" :min="5" :max="3600" />
              </n-form-item>
              <n-form-item :label="t.rules.whitelist">
                <n-dynamic-tags v-model:value="schedForm.whitelist" />
              </n-form-item>
            </n-form>

            <n-button type="primary" size="small" :loading="savingSched" @click="saveScheduler">
              {{ t.rules.saveScheduler }}
            </n-button>
          </n-card>
        </n-space>
      </n-tab-pane>

      <!-- Tab 3: Watchdog Rules (CPU/Memory Threshold Alerts & Actions) -->
      <n-tab-pane name="watchdog" :tab="t.rules.tabWatchdog">
        <n-space vertical size="medium">
          <n-alert type="info" size="small">
            {{ t.rules.watchdogDesc }}
          </n-alert>

          <n-space justify="end">
            <n-button type="primary" size="small" @click="openNewWatchdog">
              {{ t.rules.addWatchdog }}
            </n-button>
          </n-space>

          <n-data-table
            size="small"
            :columns="wdColumns"
            :data="watchdogRules"
            :row-key="(r: WatchdogRule) => r.id"
          />

          <n-card size="small" :title="t.rules.wdRecentAlerts">
            <n-data-table
              size="small"
              :columns="wdAlertColumns"
              :data="watchdogAlerts"
              :row-key="(r: WatchdogAlertEvent) => r.id"
              :pagination="{ pageSize: 10 }"
            />
          </n-card>
        </n-space>
      </n-tab-pane>

      <!-- Tab 4: Embedded Rule & Scheduler Execution Logs -->
      <n-tab-pane name="logs" :tab="t.rules.tabLogs">
        <n-space vertical size="small">
          <n-space justify="end">
            <n-button size="small" :loading="loadingExecLogs" @click="loadExecLogs">
              {{ t.logs.refresh }}
            </n-button>
          </n-space>
          <n-data-table
            size="small"
            :columns="execLogColumns"
            :data="execLogs"
            :row-key="(r: OperationLogEntry) => r.id"
            :pagination="{ pageSize: 15 }"
            striped
          />
        </n-space>
      </n-tab-pane>
    </n-tabs>

    <RuleEditorModal v-model:show="editorShow" :initial-rule="editingRule" @saved="loadRules" />

    <!-- Watchdog Rule Editor Modal -->
    <n-modal
      v-model:show="wdModalShow"
      preset="card"
      style="width: 560px"
      :title="wdEditing ? t.rules.editWatchdog : t.rules.addWatchdog"
    >
      <n-form label-placement="left" label-width="155" size="small">
        <n-form-item :label="t.rules.ruleName">
          <n-input v-model:value="wdForm.name" />
        </n-form-item>
        <n-form-item :label="t.common.enabled">
          <n-switch v-model:value="wdForm.enabled" />
        </n-form-item>
        <n-form-item :label="t.rules.processName">
          <n-input v-model:value="wdForm.process_name" :placeholder="t.rules.wdTargetPh" />
        </n-form-item>
        <n-form-item :label="t.rules.wdMetric">
          <n-select
            v-model:value="wdForm.metric"
            :options="[
              { label: t.rules.wdMetricMem, value: 'working_set_mb' },
              { label: t.rules.wdMetricCpu, value: 'cpu_normalized_pct' },
            ]"
          />
        </n-form-item>
        <n-form-item :label="t.rules.wdThreshold">
          <n-input-number
            v-model:value="wdForm.threshold"
            :min="wdForm.metric === 'cpu_normalized_pct' ? 1 : 32"
            :max="wdForm.metric === 'cpu_normalized_pct' ? 100 : 1048576"
          />
        </n-form-item>
        <n-form-item :label="t.rules.wdDuration">
          <n-input-number v-model:value="wdForm.duration_secs" :min="3" :max="600" />
        </n-form-item>
        <n-form-item :label="t.rules.wdCooldown">
          <n-input-number v-model:value="wdForm.cooldown_secs" :min="15" :max="3600" />
        </n-form-item>
        <n-form-item :label="t.rules.wdAction">
          <n-select
            v-model:value="wdForm.action"
            :options="[
              { label: t.rules.wdActionNotify, value: 'notify_only' },
              { label: t.rules.wdActionClean, value: 'empty_working_set' },
              { label: t.rules.wdActionLower, value: 'lower_priority' },
              { label: t.rules.wdActionBoth, value: 'clean_and_lower_priority' },
            ]"
          />
        </n-form-item>
      </n-form>

      <template #footer>
        <n-space justify="end">
          <n-button @click="wdModalShow = false">{{ t.common.cancel }}</n-button>
          <n-button type="primary" :loading="wdSaving" @click="saveWatchdog">
            {{ t.common.save }}
          </n-button>
        </n-space>
      </template>
    </n-modal>
  </div>
</template>

<script setup lang="ts">
import { computed, h, onMounted, ref, watch } from 'vue';
import { NButton, NSpace, NSwitch, NTag, useMessage, type DataTableColumns } from 'naive-ui';
import RuleEditorModal from '@/components/RuleEditorModal.vue';
import { backend, isTauriRuntime } from '@/services/backend';
import { useAppStore } from '@/stores/app';
import { useI18n } from '@/i18n';
import {
  clonePlain,
  formatPriority,
  formatTimestamp,
  generateUuid,
  type DynamicSchedulerSettings,
  type DynamicSchedulerSnapshot,
  type OperationLogEntry,
  type ProcessRule,
  type RuleConflict,
  type WatchdogAction,
  type WatchdogAlertEvent,
  type WatchdogRule,
} from '@/types/api';

const appStore = useAppStore();
const message = useMessage();
const { t, locale, matchModeLabel, categoryLabel } = useI18n();

const rules = ref<ProcessRule[]>([]);
const conflicts = ref<RuleConflict[]>([]);
const schedSnap = ref<DynamicSchedulerSnapshot | null>(null);
const execLogs = ref<OperationLogEntry[]>([]);
const loadingExecLogs = ref(false);
const watchdogRules = ref<WatchdogRule[]>([]);
const watchdogAlerts = ref<WatchdogAlertEvent[]>([]);
const wdModalShow = ref(false);
const wdEditing = ref(false);
const wdSaving = ref(false);
const editorShow = ref(false);
const editingRule = ref<ProcessRule | null>(null);
const savingSched = ref(false);

function blankWatchdog(): WatchdogRule {
  return {
    id: generateUuid(),
    name: '',
    enabled: true,
    process_name: '*',
    metric: 'working_set_mb',
    threshold: 2048,
    duration_secs: 15,
    cooldown_secs: 120,
    action: 'notify_only',
    created_at: 0,
    updated_at: 0,
  };
}

const wdForm = ref<WatchdogRule>(blankWatchdog());

function wdActionLabel(action: WatchdogAction): string {
  switch (action) {
    case 'notify_only':
      return t.value.rules.wdActionNotify;
    case 'empty_working_set':
      return t.value.rules.wdActionClean;
    case 'lower_priority':
      return t.value.rules.wdActionLower;
    case 'clean_and_lower_priority':
      return t.value.rules.wdActionBoth;
  }
}

const wdColumns = computed<DataTableColumns<WatchdogRule>>(() => [
  {
    title: t.value.rules.colEnabled,
    key: 'enabled',
    width: 78,
    render: (row) =>
      h(NSwitch, {
        size: 'small',
        value: row.enabled,
        onUpdateValue: async (val: boolean) => {
          try {
            await backend.upsertWatchdogRule({ ...row, enabled: val });
            await loadWatchdog();
          } catch (err) {
            message.error(String(err));
          }
        },
      }),
  },
  { title: t.value.rules.colName, key: 'name', ellipsis: { tooltip: true } },
  { title: t.value.rules.colProcess, key: 'process_name', width: 135 },
  {
    title: t.value.rules.wdThreshold,
    key: 'threshold',
    width: 150,
    className: 'tabular-nums',
    render: (r) =>
      r.metric === 'cpu_normalized_pct'
        ? `CPU ≥ ${r.threshold}% (${r.duration_secs}s)`
        : `WS ≥ ${r.threshold} MiB (${r.duration_secs}s)`,
  },
  {
    title: t.value.rules.wdAction,
    key: 'action',
    width: 165,
    render: (r) => h(NTag, { size: 'tiny', type: 'info', bordered: false }, () => wdActionLabel(r.action)),
  },
  {
    title: t.value.rules.colActions,
    key: 'actions',
    width: 145,
    render: (row) =>
      h(NSpace, { size: 'small' }, () => [
        h(
          NButton,
          {
            size: 'tiny',
            onClick: () => {
              wdForm.value = clonePlain(row);
              wdEditing.value = true;
              wdModalShow.value = true;
            },
          },
          () => t.value.common.edit,
        ),
        h(
          NButton,
          {
            size: 'tiny',
            type: 'error',
            secondary: true,
            onClick: async () => {
              await backend.deleteWatchdogRule(row.id);
              message.success(t.value.rules.msgWdDeleted);
              await loadWatchdog();
            },
          },
          () => t.value.common.delete,
        ),
      ]),
  },
]);

const wdAlertColumns = computed<DataTableColumns<WatchdogAlertEvent>>(() => [
  {
    title: t.value.logs.time,
    key: 'timestamp_ms',
    width: 162,
    className: 'tabular-nums',
    render: (r) => formatTimestamp(r.timestamp_ms),
  },
  { title: t.value.rules.colName, key: 'rule_name', width: 150, ellipsis: { tooltip: true } },
  {
    title: t.value.logs.target,
    key: 'process_name',
    width: 155,
    render: (r) => `${r.process_name} (${r.pid})`,
  },
  {
    title: t.value.rules.wdThreshold,
    key: 'observed_value',
    width: 155,
    className: 'tabular-nums',
    render: (r) => {
      const unit = r.metric === 'cpu_normalized_pct' ? '%' : ' MiB';
      return `${r.observed_value.toFixed(1)}${unit} ≥ ${r.threshold}${unit}`;
    },
  },
  { title: t.value.logs.change, key: 'action_result', ellipsis: { tooltip: true } },
]);

const schedForm = ref<DynamicSchedulerSettings>(clonePlain(appStore.config.dynamic_scheduler));
watch(
  () => appStore.config.dynamic_scheduler,
  (v) => {
    schedForm.value = clonePlain(v);
  },
  { deep: true },
);

const ruleColumns = computed<DataTableColumns<ProcessRule>>(() => [
  {
    title: t.value.rules.colEnabled,
    key: 'enabled',
    width: 78,
    render: (row) =>
      h(NSwitch, {
        size: 'small',
        value: row.enabled,
        onUpdateValue: async (val: boolean) => {
          try {
            await backend.upsertRule({ ...row, enabled: val });
            await loadRules();
          } catch (err) {
            message.error(String(err));
          }
        },
      }),
  },
  { title: t.value.rules.colName, key: 'rule_name', ellipsis: { tooltip: true } },
  { title: t.value.rules.colProcess, key: 'process_name', width: 150 },
  {
    title: t.value.rules.colMatch,
    key: 'matching_mode',
    width: 155,
    render: (r) => h(NTag, { size: 'tiny', bordered: false }, () => matchModeLabel(r.matching_mode)),
  },
  {
    title: t.value.rules.colPriority,
    key: 'priority',
    width: 112,
    render: (r) => formatPriority(r.priority, locale.value),
  },
  {
    title: t.value.rules.colCpuSets,
    key: 'cpu_sets',
    width: 105,
    render: (r) =>
      r.cpu_sets && r.cpu_sets.length > 0
        ? `${r.cpu_sets.length} ${t.value.processes.cpuSetsCount}`
        : t.value.processes.cpuSetsDefault,
  },
  {
    title: t.value.rules.colActions,
    key: 'actions',
    width: 145,
    render: (row) =>
      h(NSpace, { size: 'small' }, () => [
        h(
          NButton,
          {
            size: 'tiny',
            onClick: () => {
              editingRule.value = row;
              editorShow.value = true;
            },
          },
          () => t.value.common.edit,
        ),
        h(
          NButton,
          {
            size: 'tiny',
            type: 'error',
            secondary: true,
            onClick: async () => {
              await backend.deleteRule(row.rule_id);
              message.success(t.value.rules.msgRuleDeleted);
              await loadRules();
            },
          },
          () => t.value.common.delete,
        ),
      ]),
  },
]);

const execLogColumns = computed<DataTableColumns<OperationLogEntry>>(() => [
  {
    title: t.value.logs.time,
    key: 'timestamp_ms',
    width: 162,
    className: 'tabular-nums',
    render: (r) => formatTimestamp(r.timestamp_ms),
  },
  {
    title: t.value.logs.category,
    key: 'category',
    width: 110,
    render: (r) => h(NTag, { size: 'tiny', bordered: false }, () => categoryLabel(r.category)),
  },
  { title: t.value.logs.action, key: 'action', width: 175, ellipsis: { tooltip: true } },
  {
    title: t.value.logs.target,
    key: 'target_process',
    width: 155,
    render: (r) =>
      r.target_process ? `${r.target_process}${r.target_pid ? ` (${r.target_pid})` : ''}` : '-',
  },
  {
    title: t.value.logs.change,
    key: 'after_value',
    ellipsis: { tooltip: true },
    render: (r) =>
      r.before_value && r.after_value
        ? `${r.before_value} → ${r.after_value}`
        : r.after_value || r.before_value || '-',
  },
  {
    title: t.value.logs.result,
    key: 'success',
    width: 118,
    render: (r) =>
      r.dry_run
        ? h(NTag, { size: 'tiny', type: 'warning' }, () => t.value.logs.dryRunTag)
        : h(NTag, { size: 'tiny', type: r.success ? 'success' : 'error' }, () =>
            r.success ? t.value.common.success : r.error_message || t.value.common.failed,
          ),
  },
]);

async function loadRules() {
  if (!isTauriRuntime()) return;
  const [r, c, s] = await Promise.all([
    backend.listRules(),
    backend.getRuleConflicts(),
    backend.getSchedulerSnapshot(),
  ]);
  rules.value = r;
  conflicts.value = c;
  schedSnap.value = s;
}

async function loadWatchdog() {
  if (!isTauriRuntime()) return;
  const [wRules, wAlerts] = await Promise.all([
    backend.listWatchdogRules(),
    backend.getWatchdogAlerts(),
  ]);
  watchdogRules.value = wRules;
  watchdogAlerts.value = [...wAlerts].reverse();
}

function openNewWatchdog() {
  wdForm.value = blankWatchdog();
  wdEditing.value = false;
  wdModalShow.value = true;
}

async function saveWatchdog() {
  wdSaving.value = true;
  try {
    await backend.upsertWatchdogRule(clonePlain(wdForm.value));
    message.success(t.value.rules.msgWdSaved);
    wdModalShow.value = false;
    await loadWatchdog();
  } catch (err) {
    message.error(String(err));
  } finally {
    wdSaving.value = false;
  }
}

async function loadExecLogs() {
  if (!isTauriRuntime()) return;
  loadingExecLogs.value = true;
  try {
    execLogs.value = await backend.getOperationLogs('rule,scheduler,watchdog', null, null, 200);
  } finally {
    loadingExecLogs.value = false;
  }
}

function handleTabChange(name: string) {
  if (name === 'logs') {
    void loadExecLogs();
  } else if (name === 'watchdog') {
    void loadWatchdog();
  }
}

onMounted(async () => {
  await Promise.all([loadRules(), loadWatchdog()]);
});

function openNewRule() {
  editingRule.value = null;
  editorShow.value = true;
}

const importFileInput = ref<HTMLInputElement | null>(null);

async function exportBundle() {
  try {
    const jsonStr = await backend.exportRulesBundle();
    const blob = new Blob([jsonStr], { type: 'application/json;charset=utf-8' });
    const url = URL.createObjectURL(blob);
    const a = document.createElement('a');
    a.href = url;
    a.download = `rso-rules-bundle-${new Date().toISOString().slice(0, 10)}.json`;
    a.click();
    URL.revokeObjectURL(url);
    message.success(t.value.rules.msgBundleExported);
  } catch (err) {
    message.error(String(err));
  }
}

function triggerImportBundle() {
  importFileInput.value?.click();
}

async function handleImportBundleFile(event: Event) {
  const input = event.target as HTMLInputElement;
  const file = input.files?.[0];
  input.value = '';
  if (!file) return;
  try {
    const text = await file.text();
    const summary = await backend.importRulesBundle(text);
    message.success(
      t.value.rules.msgBundleImported
        .replace('{rules}', String(summary.imported_rules))
        .replace('{watchdogs}', String(summary.imported_watchdogs))
        .replace('{profiles}', String(summary.imported_profiles))
        .replace('{skipped}', String(summary.skipped_count)),
    );
    if (summary.warnings.length > 0) {
      message.warning(summary.warnings.slice(0, 3).join('; '));
    }
    await Promise.all([loadRules(), loadWatchdog()]);
  } catch (err) {
    message.error(String(err));
  }
}

async function toggleRulesAutoApply(val: boolean) {
  await appStore.saveConfig({ ...clonePlain(appStore.config), rules_auto_apply: val });
  message.success(
    `${t.value.rules.autoApplyLabel}: ${val ? t.value.common.enabled : t.value.common.disabled}`,
  );
}

async function saveScheduler() {
  savingSched.value = true;
  try {
    await appStore.saveConfig({
      ...clonePlain(appStore.config),
      dynamic_scheduler: clonePlain(schedForm.value),
    });
    schedSnap.value = await backend.getSchedulerSnapshot();
    message.success(t.value.rules.msgSchedSaved);
  } catch (err) {
    message.error(String(err));
  } finally {
    savingSched.value = false;
  }
}
</script>
