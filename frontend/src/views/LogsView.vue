<template>
  <div class="page-shell">
    <n-card size="small">
      <n-space justify="space-between" align="center" wrap>
        <n-space align="center" wrap>
          <n-select
            v-model:value="categoryFilter"
            size="small"
            style="width: 155px"
            :options="categoryOptions"
            @update:value="loadLogs"
          />

          <n-select
            v-model:value="timeRange"
            size="small"
            style="width: 135px"
            :options="timeRangeOptions"
            @update:value="loadLogs"
          />

          <n-input
            v-model:value="searchQuery"
            clearable
            size="small"
            style="width: 240px"
            :placeholder="t.logs.searchPlaceholder"
            @keyup.enter="loadLogs"
            @clear="loadLogs"
          />

          <n-button size="small" :loading="loading" @click="loadLogs">
            {{ t.logs.refresh }}
          </n-button>
        </n-space>

        <n-space>
          <n-button size="small" type="error" secondary :loading="clearing" @click="confirmClearLogs">
            {{ t.logs.clearLogs }}
          </n-button>
          <n-button size="small" type="info" secondary @click="exportCsv">
            {{ t.logs.exportCsv }}
          </n-button>
          <n-button size="small" type="primary" secondary @click="exportJson">
            {{ t.logs.exportJson }}
          </n-button>
        </n-space>
      </n-space>
    </n-card>

    <n-card size="small" content-style="padding: 0">
      <n-data-table
        size="small"
        :columns="columns"
        :data="logs"
        :row-key="(r: OperationLogEntry) => r.id"
        :pagination="{ pageSize: 25 }"
        striped
      />
    </n-card>
  </div>
</template>

<script setup lang="ts">
import { computed, h, onMounted, ref } from 'vue';
import { NTag, useDialog, useMessage, type DataTableColumns } from 'naive-ui';
import { backend, isTauriRuntime } from '@/services/backend';
import { useI18n } from '@/i18n';
import { formatTimestamp, type OperationLogEntry } from '@/types/api';

const message = useMessage();
const dialog = useDialog();
const { t, categoryLabel } = useI18n();

const logs = ref<OperationLogEntry[]>([]);
const loading = ref(false);
const clearing = ref(false);
const categoryFilter = ref<string>('all');
const timeRange = ref<'1h' | '24h' | '7d' | 'all'>('24h');
const searchQuery = ref<string>('');

const categoryOptions = computed(() => [
  { label: t.value.logs.allCategories, value: 'all' },
  { label: t.value.logs.catProcess, value: 'process' },
  { label: t.value.logs.catMemory, value: 'memory' },
  { label: t.value.logs.catRule, value: 'rule' },
  { label: t.value.logs.catScheduler, value: 'scheduler' },
  { label: t.value.logs.catWatchdog, value: 'watchdog' },
  { label: t.value.logs.catPerfMode, value: 'performance_mode' },
  { label: t.value.logs.catService, value: 'service' },
  { label: t.value.logs.catIpc, value: 'ipc' },
]);

const timeRangeOptions = computed(() => [
  { label: t.value.timeRanges.h1, value: '1h' },
  { label: t.value.timeRanges.h24, value: '24h' },
  { label: t.value.timeRanges.d7, value: '7d' },
  { label: t.value.timeRanges.all, value: 'all' },
]);

function computeSinceMs(): number | null {
  if (timeRange.value === 'all') return null;
  const now = Date.now();
  if (timeRange.value === '1h') return now - 3600 * 1000;
  if (timeRange.value === '24h') return now - 24 * 3600 * 1000;
  return now - 7 * 24 * 3600 * 1000;
}

const columns = computed<DataTableColumns<OperationLogEntry>>(() => [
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
    width: 112,
    render: (r) => h(NTag, { size: 'tiny', bordered: false }, () => categoryLabel(r.category)),
  },
  { title: t.value.logs.action, key: 'action', width: 175, ellipsis: { tooltip: true } },
  {
    title: t.value.logs.target,
    key: 'target_process',
    width: 160,
    render: (r) =>
      r.target_process ? `${r.target_process}${r.target_pid ? ` (${r.target_pid})` : ''}` : '-',
  },
  {
    title: t.value.logs.change,
    key: 'after_value',
    ellipsis: { tooltip: true },
    render: (r) => {
      const base =
        r.before_value && r.after_value
          ? `${r.before_value} → ${r.after_value}`
          : r.after_value || r.before_value || '';
      if (!r.success && r.error_message) {
        return base ? `${base} (${r.error_message})` : r.error_message;
      }
      return base || '-';
    },
  },
  {
    title: t.value.logs.result,
    key: 'success',
    width: 120,
    render: (r) => {
      if (r.dry_run) {
        return h(NTag, { size: 'tiny', type: 'warning' }, () => t.value.logs.dryRunTag);
      }
      if (r.status === 'partial_success') {
        return h(NTag, { size: 'tiny', type: 'warning' }, () => t.value.logs.partialSuccessTag);
      }
      if (r.status === 'access_denied') {
        return h(NTag, { size: 'tiny', type: 'error' }, () => t.value.logs.accessDeniedTag);
      }
      return h(NTag, { size: 'tiny', type: r.success ? 'success' : 'error' }, () =>
        r.success ? t.value.common.success : r.error_message || t.value.common.failed,
      );
    },
  },
  { title: t.value.logs.actor, key: 'actor', width: 125, ellipsis: { tooltip: true } },
]);

async function loadLogs() {
  if (!isTauriRuntime()) return;
  loading.value = true;
  try {
    const cat = categoryFilter.value === 'all' ? null : categoryFilter.value;
    const since = computeSinceMs();
    const q = searchQuery.value.trim() || null;
    logs.value = await backend.getOperationLogs(cat, since, q, 500);
  } catch (err) {
    message.error(String(err));
  } finally {
    loading.value = false;
  }
}

function downloadBlob(content: string, mime: string, filename: string) {
  const blob = new Blob([content], { type: mime });
  const url = URL.createObjectURL(blob);
  const a = document.createElement('a');
  a.href = url;
  a.download = filename;
  a.click();
  URL.revokeObjectURL(url);
}

async function exportCsv() {
  try {
    const cat = categoryFilter.value === 'all' ? null : categoryFilter.value;
    const since = computeSinceMs();
    const q = searchQuery.value.trim() || null;
    const csvText = await backend.exportLogsCsv(cat, since, q, 5000);
    downloadBlob(
      csvText,
      'text/csv;charset=utf-8',
      `rust-system-optimizer-logs-${Date.now()}.csv`,
    );
    message.success(t.value.logs.msgCsvExported);
  } catch (err) {
    message.error(String(err));
  }
}

async function exportJson() {
  try {
    const jsonText = await backend.exportDataJson();
    downloadBlob(
      jsonText,
      'application/json',
      `rust-system-optimizer-export-${Date.now()}.json`,
    );
    message.success(t.value.logs.msgJsonExported);
  } catch (err) {
    message.error(String(err));
  }
}

function confirmClearLogs() {
  const isAll = categoryFilter.value === 'all';
  const catLabel = categoryLabel(categoryFilter.value);
  dialog.warning({
    title: t.value.logs.clearLogsConfirmTitle,
    content: isAll
      ? t.value.logs.clearLogsConfirmAll
      : t.value.logs.clearLogsConfirmCat.replace('{category}', catLabel),
    positiveText: t.value.common.confirm,
    negativeText: t.value.common.cancel,
    onPositiveClick: async () => {
      clearing.value = true;
      try {
        const deleted = await backend.clearOperationLogs(isAll ? null : categoryFilter.value);
        message.success(t.value.logs.msgLogsCleared.replace('{count}', String(deleted)));
        await loadLogs();
      } catch (err) {
        message.error(String(err));
      } finally {
        clearing.value = false;
      }
    },
  });
}

onMounted(loadLogs);
</script>
