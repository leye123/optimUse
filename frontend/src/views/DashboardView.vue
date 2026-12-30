<template>
  <div class="page-shell">
    <!-- Top KPI Metrics -->
    <div class="kpi-grid">
      <n-card size="small">
        <div class="kpi-card">
          <span class="kpi-label">{{ t.dashboard.cpuUsage }}</span>
          <span class="kpi-value tabular-nums">{{ cpuPct.toFixed(1) }}%</span>
          <span class="kpi-sub tabular-nums">
            {{ snap?.cpu_frequency_mhz || 0 }} MHz · {{ staticInfo?.physical_core_count || 0 }}C /
            {{ staticInfo?.logical_processor_count || 0 }}T
          </span>
          <n-progress type="line" :percentage="Math.round(cpuPct)" :show-indicator="false" :height="5" />
        </div>
      </n-card>

      <n-card size="small">
        <div class="kpi-card">
          <span class="kpi-label">{{ t.dashboard.memoryUsage }}</span>
          <span class="kpi-value tabular-nums">{{ memPct.toFixed(1) }}%</span>
          <span class="kpi-sub tabular-nums">
            {{ formatBytes(snap?.memory.used_physical_bytes) }} /
            {{ formatBytes(snap?.memory.total_physical_bytes) }}
          </span>
          <n-progress
            type="line"
            :percentage="Math.round(memPct)"
            :show-indicator="false"
            :height="5"
            status="success"
          />
        </div>
      </n-card>

      <n-card size="small">
        <div class="kpi-card">
          <span class="kpi-label">{{ t.dashboard.diskUsage }}</span>
          <span class="kpi-value tabular-nums">{{ diskPct.toFixed(1) }}%</span>
          <span class="kpi-sub">{{ snap?.disks.length || 0 }} {{ t.dashboard.volumesMounted }}</span>
          <n-progress
            type="line"
            :percentage="Math.round(diskPct)"
            :show-indicator="false"
            :height="5"
            status="warning"
          />
        </div>
      </n-card>

      <n-card size="small">
        <div class="kpi-card">
          <span class="kpi-label">{{ t.dashboard.processCount }}</span>
          <span class="kpi-value tabular-nums">{{ snap?.process_count || 0 }}</span>
          <span class="kpi-sub">{{ t.dashboard.uptime }}: {{ formatUptime(snap?.uptime_secs || 0) }}</span>
        </div>
      </n-card>

      <n-card size="small">
        <div class="kpi-card">
          <span class="kpi-label">{{ t.dashboard.perfMode }}</span>
          <span class="kpi-value" style="font-size: 16px">
            {{ activeModeDisplay }}
          </span>
          <n-space size="small" style="margin-top: 2px" wrap>
            <n-tag size="tiny" :type="snap?.rules_auto_apply ? 'success' : 'default'">
              {{ t.dashboard.rulesTag }}: {{ snap?.rules_auto_apply ? t.status.on : t.status.off }}
            </n-tag>
            <n-tag
              size="tiny"
              :type="
                snap?.dynamic_scheduler_enabled
                  ? snap?.dynamic_scheduler_dry_run
                    ? 'warning'
                    : 'success'
                  : 'default'
              "
            >
              {{ t.dashboard.schedTag }}:
              {{
                snap?.dynamic_scheduler_enabled
                  ? snap?.dynamic_scheduler_dry_run
                    ? 'DRY'
                    : t.status.on
                  : t.status.off
              }}
            </n-tag>
          </n-space>
        </div>
      </n-card>
    </div>

    <!-- History Time Range Selector + CPU & Memory ECharts -->
    <div style="display: flex; justify-content: flex-end">
      <n-radio-group v-model:value="historyRange" size="small" @update:value="loadRangeHistory">
        <n-radio-button value="live">{{ t.timeRanges.live }}</n-radio-button>
        <n-radio-button value="1h">{{ t.timeRanges.h1 }}</n-radio-button>
        <n-radio-button value="24h">{{ t.timeRanges.h24 }}</n-radio-button>
        <n-radio-button value="7d">{{ t.timeRanges.d7 }}</n-radio-button>
      </n-radio-group>
    </div>

    <div class="two-col-grid">
      <n-card size="small" :title="t.dashboard.cpuCurve">
        <LineChart
          :labels="chartLabels"
          :values="cpuSeries"
          series-name="CPU"
          color="#0ea5e9"
          :height="210"
        />
      </n-card>

      <n-card size="small" :title="t.dashboard.memCurve">
        <LineChart
          :labels="chartLabels"
          :values="memSeries"
          :series-name="t.dashboard.memoryUsage"
          color="#10b981"
          :height="210"
        />
      </n-card>
    </div>

    <!-- Disk Volumes & Live I/O Details -->
    <n-card v-if="snap?.disks?.length" size="small" :title="t.dashboard.diskVolumes">
      <div class="disk-grid">
        <div v-for="disk in snap.disks" :key="disk.mount_point" class="disk-tile">
          <div style="display: flex; justify-content: space-between; align-items: center">
            <strong class="tabular-nums">{{ disk.mount_point }}</strong>
            <n-tag size="tiny" :bordered="false">{{ disk.file_system || '-' }}</n-tag>
          </div>
          <div style="font-size: 11px; opacity: 0.72" class="tabular-nums">
            {{ formatBytes(disk.used_bytes) }} / {{ formatBytes(disk.total_bytes) }}
            ({{ disk.usage_pct.toFixed(1) }}%)
          </div>
          <n-progress
            type="line"
            :percentage="Math.round(disk.usage_pct)"
            :status="disk.usage_pct >= 90 ? 'error' : disk.usage_pct >= 75 ? 'warning' : 'success'"
            :show-indicator="false"
            :height="5"
          />
          <div style="display: flex; justify-content: space-between; font-size: 11px; opacity: 0.75" class="tabular-nums">
            <span>{{ t.dashboard.diskAvail }}: {{ formatBytes(disk.available_bytes) }}</span>
            <span>
              {{ t.dashboard.diskRead }} {{ formatBytesPerSec(disk.read_bytes_per_sec) }} ·
              {{ t.dashboard.diskWrite }} {{ formatBytesPerSec(disk.written_bytes_per_sec) }}
            </span>
          </div>
        </div>
      </div>
    </n-card>

    <!-- Top CPU & Memory Consumers -->
    <div class="two-col-grid">
      <n-card size="small" :title="t.dashboard.topCpu">
        <n-data-table
          size="small"
          :bordered="false"
          :columns="topCpuColumns"
          :data="snap?.top_cpu_processes || []"
          :row-key="(r: TopProcessSummary) => r.pid"
        />
      </n-card>

      <n-card size="small" :title="t.dashboard.topMem">
        <n-data-table
          size="small"
          :bordered="false"
          :columns="topMemColumns"
          :data="snap?.top_memory_processes || []"
          :row-key="(r: TopProcessSummary) => r.pid"
        />
      </n-card>
    </div>

    <!-- Per-Core Logical Utilization & System Info -->
    <n-card size="small" :title="t.dashboard.perCore">
      <div class="core-grid">
        <div v-for="core in snap?.per_core_usage || []" :key="core.logical_index" class="core-tile">
          <div style="display: flex; justify-content: space-between; align-items: center; font-size: 11px">
            <span class="tabular-nums">CPU {{ core.logical_index }}</span>
            <n-tag
              v-if="core.core_type !== 'standard'"
              size="tiny"
              :type="core.core_type === 'performance' ? 'info' : 'success'"
              :bordered="false"
            >
              {{ core.core_type === 'performance' ? 'P' : 'E' }}
            </n-tag>
          </div>
          <div class="tabular-nums" style="font-size: 13px; font-weight: 600">
            {{ core.usage_pct.toFixed(1) }}%
          </div>
          <n-progress
            type="line"
            :percentage="Math.round(core.usage_pct)"
            :show-indicator="false"
            :height="4"
          />
        </div>
      </div>
    </n-card>

    <n-card v-if="staticInfo" size="small" :title="t.dashboard.sysInfo">
      <n-descriptions :column="4" size="small" label-placement="top">
        <n-descriptions-item :label="t.dashboard.osLabel">
          {{ staticInfo.os_name }} {{ staticInfo.os_version }} ({{ staticInfo.os_build }})
        </n-descriptions-item>
        <n-descriptions-item :label="t.dashboard.cpuLabel">
          {{ staticInfo.cpu_brand }}
        </n-descriptions-item>
        <n-descriptions-item :label="t.dashboard.topologyLabel">
          {{ staticInfo.physical_core_count }}P / {{ staticInfo.logical_processor_count }}L ·
          {{ t.dashboard.groupsLabel }}: {{ staticInfo.processor_group_count }}
        </n-descriptions-item>
        <n-descriptions-item :label="t.dashboard.cpuSetsLabel">
          {{ staticInfo.cpu_sets_supported ? t.dashboard.supported : t.dashboard.legacyAffinity }} ·
          {{ staticInfo.has_hybrid_cores ? t.dashboard.hybridCores : t.dashboard.uniformCores }}
        </n-descriptions-item>
      </n-descriptions>
    </n-card>
  </div>
</template>

<script setup lang="ts">
import { computed, ref } from 'vue';
import type { DataTableColumns } from 'naive-ui';
import LineChart from '@/components/LineChart.vue';
import { backend, isTauriRuntime } from '@/services/backend';
import { useAppStore } from '@/stores/app';
import { useMonitorStore } from '@/stores/monitor';
import { useI18n } from '@/i18n';
import {
  formatBytes,
  formatBytesPerSec,
  formatUptime,
  type SystemHistoryPoint,
  type TopProcessSummary,
} from '@/types/api';

const appStore = useAppStore();
const monitorStore = useMonitorStore();
const { t } = useI18n();

const snap = computed(() => monitorStore.snapshot);
const staticInfo = computed(() => appStore.staticInfo);

const cpuPct = computed(() => snap.value?.total_cpu_usage_pct ?? 0);
const memPct = computed(() => snap.value?.memory.memory_load_pct ?? 0);
const diskPct = computed(() => snap.value?.total_disk_usage_pct ?? 0);

const activeModeDisplay = computed(() => {
  const id = snap.value?.active_performance_mode || appStore.config.active_performance_mode;
  const map = t.value.performance.modeNames as Record<string, string>;
  return map[id] || id;
});

const historyRange = ref<'live' | '1h' | '24h' | '7d'>('live');
const rangeHistory = ref<SystemHistoryPoint[]>([]);

async function loadRangeHistory(range: 'live' | '1h' | '24h' | '7d') {
  if (range === 'live' || !isTauriRuntime()) {
    rangeHistory.value = [];
    return;
  }
  const now = Date.now();
  const deltaMs =
    range === '1h' ? 3600 * 1000 : range === '24h' ? 24 * 3600 * 1000 : 7 * 24 * 3600 * 1000;
  rangeHistory.value = await backend.getSystemHistory(now - deltaMs, 600);
}

const activeSeries = computed(() =>
  historyRange.value === 'live' ? monitorStore.systemHistory : rangeHistory.value,
);

const chartLabels = computed(() =>
  activeSeries.value.map((p) =>
    historyRange.value === 'live' || historyRange.value === '1h'
      ? new Date(p.timestamp_ms).toLocaleTimeString()
      : new Date(p.timestamp_ms).toLocaleString(),
  ),
);
const cpuSeries = computed(() =>
  activeSeries.value.map((p) => Number(p.cpu_usage_pct.toFixed(1))),
);
const memSeries = computed(() =>
  activeSeries.value.map((p) => Number(p.memory_usage_pct.toFixed(1))),
);

const topCpuColumns = computed<DataTableColumns<TopProcessSummary>>(() => [
  { title: t.value.dashboard.colProcess, key: 'name', ellipsis: { tooltip: true } },
  { title: t.value.dashboard.colPid, key: 'pid', width: 76, className: 'tabular-nums' },
  {
    title: t.value.dashboard.colCpu,
    key: 'cpu_usage_pct',
    width: 86,
    className: 'tabular-nums',
    render: (r) => `${r.cpu_usage_pct.toFixed(2)}%`,
  },
  {
    title: t.value.dashboard.colWs,
    key: 'working_set_bytes',
    width: 108,
    className: 'tabular-nums',
    render: (r) => formatBytes(r.working_set_bytes),
  },
]);

const topMemColumns = computed<DataTableColumns<TopProcessSummary>>(() => [
  { title: t.value.dashboard.colProcess, key: 'name', ellipsis: { tooltip: true } },
  { title: t.value.dashboard.colPid, key: 'pid', width: 76, className: 'tabular-nums' },
  {
    title: t.value.dashboard.colWs,
    key: 'working_set_bytes',
    width: 112,
    className: 'tabular-nums',
    render: (r) => formatBytes(r.working_set_bytes),
  },
  {
    title: t.value.dashboard.colPrivate,
    key: 'private_bytes',
    width: 112,
    className: 'tabular-nums',
    render: (r) => formatBytes(r.private_bytes),
  },
]);
</script>

<style scoped>
.disk-grid {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(260px, 1fr));
  gap: 10px;
}
.disk-tile {
  padding: 10px 12px;
  border-radius: 6px;
  border: 1px solid rgba(128, 128, 128, 0.2);
  display: flex;
  flex-direction: column;
  gap: 6px;
}
</style>
