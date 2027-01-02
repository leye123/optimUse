<template>
  <div class="page-shell">
    <!-- Memory KPIs -->
    <div class="kpi-grid">
      <n-card size="small">
        <div class="kpi-card">
          <span class="kpi-label">{{ t.memory.totalPhys }}</span>
          <span class="kpi-value tabular-nums">{{ formatBytes(mem?.total_physical_bytes) }}</span>
          <span class="kpi-sub">{{ t.memory.pageSize }}: {{ mem?.page_size_bytes || 4096 }} B</span>
        </div>
      </n-card>
      <n-card size="small">
        <div class="kpi-card">
          <span class="kpi-label">{{ t.memory.usedPhys }}</span>
          <span class="kpi-value tabular-nums">{{ formatBytes(mem?.used_physical_bytes) }}</span>
          <span class="kpi-sub tabular-nums">{{ (mem?.memory_load_pct ?? 0).toFixed(1) }}%</span>
        </div>
      </n-card>
      <n-card size="small">
        <div class="kpi-card">
          <span class="kpi-label">{{ t.memory.availPhys }}</span>
          <span class="kpi-value tabular-nums">{{ formatBytes(mem?.available_physical_bytes) }}</span>
          <span class="kpi-sub">{{ t.memory.availSub }}</span>
        </div>
      </n-card>
      <n-card size="small">
        <div class="kpi-card">
          <span class="kpi-label">{{ t.memory.commitCharge }}</span>
          <span class="kpi-value tabular-nums" style="font-size: 19px">
            {{ formatBytes(mem?.commit_total_bytes) }}
          </span>
          <span class="kpi-sub tabular-nums">
            {{ t.memory.commitLimit }}: {{ formatBytes(mem?.commit_limit_bytes) }} ·
            {{ t.memory.commitPeak }}: {{ formatBytes(mem?.commit_peak_bytes) }}
          </span>
        </div>
      </n-card>
      <n-card size="small">
        <div class="kpi-card">
          <span class="kpi-label">{{ t.memory.systemCache }}</span>
          <span class="kpi-value tabular-nums" style="font-size: 19px">
            {{ formatBytes(mem?.system_cache_bytes) }}
          </span>
          <span class="kpi-sub tabular-nums">
            {{ t.memory.kernelPool }}: {{ formatBytes(mem?.kernel_paged_bytes) }} /
            {{ formatBytes(mem?.kernel_nonpaged_bytes) }}
          </span>
        </div>
      </n-card>
      <n-card size="small">
        <div class="kpi-card">
          <span class="kpi-label">{{ t.memory.standbyList }}</span>
          <span class="kpi-value tabular-nums" style="font-size: 19px">
            {{ formatBytes(mem?.standby_bytes) }}
          </span>
          <span class="kpi-sub tabular-nums">
            {{ t.memory.standbyBreakdown }}:
            {{ formatBytes(mem?.standby_core_bytes) }} /
            {{ formatBytes(mem?.standby_normal_bytes) }} /
            {{ formatBytes(mem?.standby_reserve_bytes) }} ·
            {{ t.memory.modifiedList }}: {{ formatBytes(mem?.modified_page_list_bytes) }}
          </span>
        </div>
      </n-card>
    </div>

    <!-- Memory History Curve with Time Range Selector -->
    <n-card size="small" :title="t.memory.historyCurve">
      <template #header-extra>
        <n-radio-group v-model:value="memRange" size="tiny" @update:value="loadRangeMemHistory">
          <n-radio-button value="live">{{ t.timeRanges.live }}</n-radio-button>
          <n-radio-button value="1h">{{ t.timeRanges.h1 }}</n-radio-button>
          <n-radio-button value="24h">{{ t.timeRanges.h24 }}</n-radio-button>
          <n-radio-button value="7d">{{ t.timeRanges.d7 }}</n-radio-button>
        </n-radio-group>
      </template>
      <LineChart
        :labels="memLabels"
        :values="memValues"
        :series-name="t.memory.memLoad"
        color="#10b981"
        :height="200"
      />
    </n-card>

    <!-- One-Click Bulk User Process Working Set Cleaning -->
    <n-card size="small" :title="t.memory.bulkCleanTitle">
      <n-space vertical size="small">
        <n-text depth="3" style="font-size: 12px">{{ t.memory.bulkCleanDesc }}</n-text>
        <n-space align="center" wrap>
          <span style="font-size: 12px">{{ t.memory.bulkMinWsMb }}:</span>
          <n-input-number v-model:value="bulkMinWsMb" :min="1" :max="4096" size="small" style="width: 110px" />
          <n-button type="primary" size="small" :loading="bulkCleaning" @click="handleBulkClean">
            {{ t.memory.bulkCleanBtn }}
          </n-button>
        </n-space>

        <n-alert v-if="bulkResult" type="success" size="small">
          <div>
            {{
              t.memory.bulkSummary
                .replace('{cleaned}', String(bulkResult.cleaned_count))
                .replace('{attempted}', String(bulkResult.attempted_count))
                .replace('{skipped}', String(bulkResult.skipped_count))
                .replace('{failed}', String(bulkResult.failed_count))
                .replace('{beforeWs}', formatBytes(bulkResult.total_before_working_set_bytes))
                .replace('{afterWs}', formatBytes(bulkResult.total_after_working_set_bytes))
                .replace('{deltaWs}', formatBytes(Math.max(0, bulkResult.total_reclaimed_working_set_bytes)))
                .replace('{beforePct}', bulkResult.system_before_load_pct.toFixed(1))
                .replace('{afterPct}', bulkResult.system_after_load_pct.toFixed(1))
            }}
          </div>
          <div v-if="bulkResult.top_reclaimed.length" style="margin-top: 6px; font-size: 12px">
            <strong>{{ t.memory.bulkTopProcesses }}:</strong>
            <span
              v-for="item in bulkResult.top_reclaimed.slice(0, 5)"
              :key="item.pid"
              style="margin-left: 8px"
              class="tabular-nums"
            >
              {{ item.process_name }} (-{{ formatBytes(Math.max(0, item.reclaimed_working_set_bytes)) }})
            </span>
          </div>
        </n-alert>
      </n-space>
    </n-card>

    <div class="two-col-grid">
      <!-- Manual Working Set Clean -->
      <n-card size="small" :title="t.memory.manualCleanTitle">
        <n-space vertical size="medium">
          <n-alert type="info" size="small">
            {{ t.memory.manualCleanNotice }}
          </n-alert>

          <n-select
            v-model:value="selectedPid"
            filterable
            clearable
            :placeholder="t.memory.selectProcess"
            :options="cleanableProcessOptions"
          />

          <n-button
            type="primary"
            :disabled="selectedPid === null"
            :loading="cleaning"
            @click="handleManualClean"
          >
            {{ t.memory.cleanNow }}
          </n-button>

          <n-alert v-if="lastResult" :type="lastResult.success ? 'success' : 'error'" size="small">
            <template v-if="lastResult.success">
              <strong>{{ lastResult.process_name }} (PID {{ lastResult.pid }})</strong>:
              {{ t.processes.workingSet }} {{ formatBytes(lastResult.before_working_set_bytes) }} →
              {{ formatBytes(lastResult.after_working_set_bytes) }}
              ({{ formatBytes(-lastResult.reclaimed_working_set_bytes) }}) ·
              {{ t.processes.privateBytes }} {{ formatBytes(lastResult.after_private_bytes) }}
            </template>
            <template v-else>
              {{ lastResult.error }}
            </template>
          </n-alert>

          <n-text depth="3" style="font-size: 12px" v-if="advCaps">
            {{ advCaps.notes }}
          </n-text>
        </n-space>
      </n-card>

      <!-- Auto Memory Cleaning Config (Default OFF, Scope defaults to Bulk User Processes) -->
      <n-card size="small" :title="t.memory.autoCleanTitle">
        <n-space vertical size="small">
          <n-text depth="3" style="font-size: 12px">
            {{
              autoForm.clean_scope === 'allowlist_only'
                ? t.memory.autoCleanDescAllowlist
                : t.memory.autoCleanDesc
            }}
          </n-text>
          <n-form label-placement="left" label-width="180" size="small">
            <n-form-item :label="t.memory.enableAuto">
              <n-switch v-model:value="autoForm.enabled" />
            </n-form-item>
            <n-form-item :label="t.memory.cleanScope">
              <n-select
                v-model:value="autoForm.clean_scope"
                :options="[
                  { label: t.memory.scopeAllUser, value: 'all_user_processes' },
                  { label: t.memory.scopeAllowlist, value: 'allowlist_only' },
                ]"
              />
            </n-form-item>
            <n-form-item :label="t.memory.autoMinWsMb">
              <n-input-number v-model:value="autoForm.min_working_set_mb" :min="1" :max="4096" />
            </n-form-item>
            <n-form-item :label="t.memory.thresholdPct">
              <n-input-number v-model:value="autoForm.memory_threshold_pct" :min="50" :max="98" />
            </n-form-item>
            <n-form-item :label="t.memory.hysteresisPct">
              <n-input-number v-model:value="autoForm.hysteresis_pct" :min="2" :max="30" />
            </n-form-item>
            <n-form-item :label="t.memory.durationSecs">
              <n-input-number v-model:value="autoForm.duration_secs" :min="5" :max="600" />
            </n-form-item>
            <n-form-item :label="t.memory.intervalCooldown">
              <n-space>
                <n-input-number v-model:value="autoForm.interval_secs" :min="30" style="width: 110px" />
                <n-input-number v-model:value="autoForm.cooldown_secs" :min="30" style="width: 110px" />
              </n-space>
            </n-form-item>
            <n-form-item :label="t.memory.minAvailMb">
              <n-input-number v-model:value="autoForm.min_available_mb" :min="0" :step="256" />
            </n-form-item>
            <n-form-item v-if="autoForm.clean_scope === 'allowlist_only'" :label="t.memory.allowedProcs">
              <n-dynamic-tags v-model:value="autoForm.allowed_processes" />
            </n-form-item>
            <n-form-item :label="t.memory.excludedProcs">
              <n-dynamic-tags v-model:value="autoForm.excluded_processes" />
            </n-form-item>
          </n-form>
          <n-button size="small" type="primary" :loading="savingAuto" @click="saveAutoSettings">
            {{ t.common.save }}
          </n-button>
        </n-space>
      </n-card>
    </div>

    <!-- Clean History Table -->
    <n-card size="small" :title="t.memory.cleanHistory">
      <n-data-table
        size="small"
        :columns="historyColumns"
        :data="cleanHistory"
        :row-key="(r: WorkingSetCleanResult) => `${r.timestamp_ms}-${r.pid}`"
      />
    </n-card>

    <!-- Cleaning Effectiveness & 15s Working Set Rebound Tracker -->
    <n-card size="small" :title="t.memory.effectivenessTitle">
      <template #header-extra>
        <n-button size="tiny" @click="refreshData">{{ t.processes.refresh }}</n-button>
      </template>
      <n-data-table
        size="small"
        :columns="effectivenessColumns"
        :data="effectivenessList"
        :row-key="(r: MemoryCleanEffectiveness) => r.id"
        :pagination="{ pageSize: 10 }"
      />
    </n-card>
  </div>
</template>

<script setup lang="ts">
import { computed, h, onMounted, ref, watch } from 'vue';
import { NTag, useMessage, type DataTableColumns } from 'naive-ui';
import LineChart from '@/components/LineChart.vue';
import { backend, isTauriRuntime } from '@/services/backend';
import { useAppStore } from '@/stores/app';
import { useMonitorStore } from '@/stores/monitor';
import { useI18n } from '@/i18n';
import {
  clonePlain,
  formatBytes,
  formatTimestamp,
  type AdvancedMemoryCapabilities,
  type AutoMemoryCleanSettings,
  type BulkWorkingSetCleanResult,
  type CleanEffectivenessVerdict,
  type MemoryCleanEffectiveness,
  type MemoryHistoryPoint,
  type WorkingSetCleanResult,
} from '@/types/api';

const appStore = useAppStore();
const monitorStore = useMonitorStore();
const message = useMessage();
const { t } = useI18n();

const mem = computed(() => monitorStore.snapshot?.memory ?? null);

const memRange = ref<'live' | '1h' | '24h' | '7d'>('live');
const rangeMemHistory = ref<MemoryHistoryPoint[]>([]);

async function loadRangeMemHistory(range: 'live' | '1h' | '24h' | '7d') {
  if (range === 'live' || !isTauriRuntime()) {
    rangeMemHistory.value = [];
    return;
  }
  const now = Date.now();
  const deltaMs =
    range === '1h' ? 3600 * 1000 : range === '24h' ? 24 * 3600 * 1000 : 7 * 24 * 3600 * 1000;
  rangeMemHistory.value = await backend.getMemoryHistory(now - deltaMs, 600);
}

const activeMemSeries = computed(() =>
  memRange.value === 'live' ? monitorStore.memoryHistory : rangeMemHistory.value,
);
const memLabels = computed(() =>
  activeMemSeries.value.map((m) =>
    memRange.value === 'live' || memRange.value === '1h'
      ? new Date(m.timestamp_ms).toLocaleTimeString()
      : new Date(m.timestamp_ms).toLocaleString(),
  ),
);
const memValues = computed(() =>
  activeMemSeries.value.map((m) => Number(m.memory_load_pct.toFixed(1))),
);

const selectedPid = ref<number | null>(null);
const cleaning = ref(false);
const bulkCleaning = ref(false);
const bulkMinWsMb = ref<number>(8);
const bulkResult = ref<BulkWorkingSetCleanResult | null>(null);
const savingAuto = ref(false);
const lastResult = ref<WorkingSetCleanResult | null>(null);
const cleanHistory = ref<WorkingSetCleanResult[]>([]);
const effectivenessList = ref<MemoryCleanEffectiveness[]>([]);
const advCaps = ref<AdvancedMemoryCapabilities | null>(null);

const autoForm = ref<AutoMemoryCleanSettings>(clonePlain(appStore.config.auto_memory_clean));
watch(
  () => appStore.config.auto_memory_clean,
  (v) => {
    autoForm.value = clonePlain(v);
  },
  { deep: true },
);

const cleanableProcessOptions = computed(() =>
  [...monitorStore.processes]
    .filter((p) => !p.is_protected && !p.is_critical)
    .sort((a, b) => b.working_set_bytes - a.working_set_bytes)
    .map((p) => ({
      label: `${p.name} (PID ${p.pid}) — WS: ${formatBytes(p.working_set_bytes)} | Private: ${formatBytes(p.private_bytes)}`,
      value: p.pid,
    })),
);

const historyColumns = computed<DataTableColumns<WorkingSetCleanResult>>(() => [
  {
    title: t.value.memory.colTime,
    key: 'timestamp_ms',
    width: 165,
    render: (r) => formatTimestamp(r.timestamp_ms),
  },
  {
    title: t.value.memory.colProcess,
    key: 'process_name',
    render: (r) => `${r.process_name} (${r.pid})`,
  },
  {
    title: t.value.memory.colBeforeWs,
    key: 'before_working_set_bytes',
    className: 'tabular-nums',
    render: (r) => formatBytes(r.before_working_set_bytes),
  },
  {
    title: t.value.memory.colAfterWs,
    key: 'after_working_set_bytes',
    className: 'tabular-nums',
    render: (r) => formatBytes(r.after_working_set_bytes),
  },
  {
    title: t.value.memory.colDelta,
    key: 'reclaimed_working_set_bytes',
    className: 'tabular-nums',
    render: (r) => formatBytes(r.reclaimed_working_set_bytes),
  },
  {
    title: t.value.memory.colMode,
    key: 'automatic',
    width: 82,
    render: (r) => (r.automatic ? t.value.memory.modeAuto : t.value.memory.modeManual),
  },
  {
    title: t.value.memory.colStatus,
    key: 'success',
    width: 90,
    render: (r) =>
      h(NTag, { size: 'tiny', type: r.success ? 'success' : 'error' }, () =>
        r.success ? t.value.common.success : t.value.common.failed,
      ),
  },
]);

function verdictTag(v: CleanEffectivenessVerdict) {
  switch (v) {
    case 'effective':
      return h(NTag, { size: 'tiny', type: 'success' }, () => t.value.memory.verdictEffective);
    case 'partial_rebound':
      return h(NTag, { size: 'tiny', type: 'warning' }, () => t.value.memory.verdictPartial);
    case 'high_rebound':
      return h(NTag, { size: 'tiny', type: 'error' }, () => t.value.memory.verdictHigh);
    case 'process_exited':
      return h(NTag, { size: 'tiny', bordered: false }, () => t.value.memory.verdictExited);
    default:
      return h(NTag, { size: 'tiny', type: 'info' }, () => t.value.memory.verdictPending);
  }
}

const effectivenessColumns = computed<DataTableColumns<MemoryCleanEffectiveness>>(() => [
  {
    title: t.value.memory.colTime,
    key: 'cleaned_at_ms',
    width: 160,
    render: (r) => formatTimestamp(r.cleaned_at_ms),
  },
  {
    title: t.value.memory.colProcess,
    key: 'process_name',
    render: (r) => `${r.process_name} (${r.pid})`,
  },
  {
    title: t.value.memory.effColImmediate,
    key: 'immediate_reclaimed_bytes',
    className: 'tabular-nums',
    render: (r) => formatBytes(r.immediate_reclaimed_bytes),
  },
  {
    title: t.value.memory.effColFollowup,
    key: 'followup_ws_bytes',
    className: 'tabular-nums',
    render: (r) => (r.followup_ws_bytes !== null ? formatBytes(r.followup_ws_bytes) : '-'),
  },
  {
    title: t.value.memory.effColRebound,
    key: 'rebound_pct',
    className: 'tabular-nums',
    render: (r) => (r.rebound_pct !== null ? `${r.rebound_pct.toFixed(1)}%` : '-'),
  },
  {
    title: t.value.memory.effColNet,
    key: 'net_retained_bytes',
    className: 'tabular-nums',
    render: (r) => (r.net_retained_bytes !== null ? formatBytes(r.net_retained_bytes) : '-'),
  },
  {
    title: t.value.memory.effColVerdict,
    key: 'verdict',
    width: 135,
    render: (r) => verdictTag(r.verdict),
  },
]);

async function refreshData() {
  if (!isTauriRuntime()) return;
  const [hist, eff, caps] = await Promise.all([
    backend.getMemoryCleanHistory(),
    backend.getMemoryCleanEffectiveness(),
    backend.getAdvancedMemoryCapabilities(),
  ]);
  cleanHistory.value = [...hist].reverse();
  effectivenessList.value = eff;
  advCaps.value = caps;
}

onMounted(refreshData);

async function handleBulkClean() {
  bulkCleaning.value = true;
  try {
    const res = await backend.cleanAllUserWorkingSets(bulkMinWsMb.value);
    bulkResult.value = res;
    message.success(
      `${t.value.processes.msgCleanSuccess}: ${res.cleaned_count}/${res.attempted_count}`,
    );
    await refreshData();
  } catch (err) {
    message.error(String(err));
  } finally {
    bulkCleaning.value = false;
  }
}

async function handleManualClean() {
  if (selectedPid.value === null) return;
  cleaning.value = true;
  try {
    const res = await backend.cleanProcessWorkingSet(selectedPid.value);
    lastResult.value = res;
    if (res.success) {
      message.success(`${t.value.processes.msgCleanSuccess}: ${res.process_name}`);
    } else {
      message.error(res.error || t.value.processes.msgCleanFailed);
    }
    await refreshData();
  } catch (err) {
    message.error(String(err));
  } finally {
    cleaning.value = false;
  }
}

async function saveAutoSettings() {
  savingAuto.value = true;
  try {
    await appStore.saveConfig({
      ...clonePlain(appStore.config),
      auto_memory_clean: clonePlain(autoForm.value),
    });
    message.success(t.value.memory.saveAutoSuccess);
  } catch (err) {
    message.error(String(err));
  } finally {
    savingAuto.value = false;
  }
}
</script>
