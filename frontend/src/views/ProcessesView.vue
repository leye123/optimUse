<template>
  <div class="page-shell">
    <n-card size="small">
      <n-space justify="space-between" align="center" wrap>
        <n-space align="center" wrap>
          <n-input
            v-model:value="searchText"
            clearable
            size="small"
            style="width: 260px"
            :placeholder="t.processes.searchPlaceholder"
          />

          <n-select
            v-model:value="filterMode"
            size="small"
            style="width: 185px"
            :options="filterOptions"
          />

          <n-radio-group v-model:value="viewMode" size="small">
            <n-radio-button value="flat">{{ t.processes.viewFlat }}</n-radio-button>
            <n-radio-button value="tree">{{ t.processes.viewTree }}</n-radio-button>
          </n-radio-group>

          <n-popover trigger="click" placement="bottom-start">
            <template #trigger>
              <n-button size="small">{{ t.processes.columns }}</n-button>
            </template>
            <n-checkbox-group v-model:value="visibleCols">
              <n-space vertical size="small">
                <n-checkbox value="cpu_single" :label="t.processes.cpuSingle" />
                <n-checkbox value="working_set" :label="t.processes.workingSet" />
                <n-checkbox value="private_bytes" :label="t.processes.privateBytes" />
                <n-checkbox value="threads" :label="t.processes.threads" />
                <n-checkbox value="handles" :label="t.processes.handles" />
                <n-checkbox value="priority" :label="t.processes.priority" />
                <n-checkbox value="cpu_sets" :label="t.processes.cpuSets" />
                <n-checkbox value="status" :label="t.processes.status" />
                <n-checkbox value="user" :label="t.processes.user" />
              </n-space>
            </n-checkbox-group>
          </n-popover>
        </n-space>

        <n-space align="center">
          <span style="font-size: 12px; opacity: 0.72" class="tabular-nums">
            {{ filteredProcesses.length }} / {{ monitorStore.processes.length }}
          </span>
          <n-button size="small" @click="monitorStore.refreshProcessesNow">
            {{ t.processes.refresh }}
          </n-button>
        </n-space>
      </n-space>
    </n-card>

    <n-card size="small" content-style="padding: 0">
      <n-data-table
        size="small"
        :virtual-scroll="viewMode === 'flat'"
        :max-height="tableHeight"
        :columns="columns"
        :data="tableData"
        :row-key="(r: ProcessInfo) => `${r.identity.pid}:${r.identity.creation_time_100ns}`"
        :row-props="rowProps"
        :default-expand-all="viewMode === 'tree'"
        @update:sorter="handleSorterChange"
        @unstable-column-resize="handleColumnResize"
        striped
      />
    </n-card>

    <!-- Right-click context menu -->
    <n-dropdown
      placement="bottom-start"
      trigger="manual"
      :x="ctxMenu.x"
      :y="ctxMenu.y"
      :options="ctxOptions"
      :show="ctxMenu.show"
      @clickoutside="ctxMenu.show = false"
      @select="handleContextSelect"
    />

    <!-- CPU Sets Quick Modal -->
    <n-modal
      v-model:show="cpuModal.show"
      preset="card"
      style="width: 580px"
      :title="`${t.processes.setCpuSets} — ${cpuModal.proc?.name || ''}`"
    >
      <CpuSetsPicker
        v-model="cpuModal.selected"
        :cpu-sets="appStore.staticInfo?.cpu_sets || []"
      />
      <template #footer>
        <n-space justify="end">
          <n-button @click="cpuModal.show = false">{{ t.common.cancel }}</n-button>
          <n-button type="primary" @click="saveCpuSetsModal">{{ t.common.save }}</n-button>
        </n-space>
      </template>
    </n-modal>

    <!-- Process Detail Drawer -->
    <ProcessDetailDrawer
      v-model:show="detailDrawer.show"
      :pid="detailDrawer.pid"
      @create-rule="openCreateRuleForProcess"
      @updated="monitorStore.refreshProcessesNow"
    />

    <!-- Create Rule Modal from Process -->
    <RuleEditorModal
      v-model:show="ruleModal.show"
      :initial-rule="ruleModal.initial"
      @saved="monitorStore.refreshProcessesNow"
    />
  </div>
</template>

<script setup lang="ts">
import { computed, h, nextTick, reactive, ref, watch } from 'vue';
import {
  NTag,
  useDialog,
  useMessage,
  type DataTableColumns,
  type DataTableSortState,
  type DropdownOption,
} from 'naive-ui';
import CpuSetsPicker from '@/components/CpuSetsPicker.vue';
import ProcessDetailDrawer from '@/components/ProcessDetailDrawer.vue';
import RuleEditorModal from '@/components/RuleEditorModal.vue';
import { backend } from '@/services/backend';
import { useAppStore } from '@/stores/app';
import { useMonitorStore } from '@/stores/monitor';
import { useI18n } from '@/i18n';
import {
  buildProcessTree,
  clonePlain,
  formatBytes,
  formatPriority,
  generateUuid,
  type PriorityClass,
  type ProcessInfo,
  type ProcessRule,
} from '@/types/api';

const appStore = useAppStore();
const monitorStore = useMonitorStore();
const message = useMessage();
const dialog = useDialog();
const { t, locale, processStatusLabel } = useI18n();

const searchText = ref('');
const viewMode = ref<'flat' | 'tree'>('flat');
const filterMode = ref<'all' | 'managed' | 'elevated' | 'user'>(
  (appStore.config.process_table?.filter_mode as 'all' | 'managed' | 'elevated' | 'user') || 'all',
);
const visibleCols = ref<string[]>([
  ...(appStore.config.process_table?.visible_columns || [
    'working_set',
    'private_bytes',
    'threads',
    'handles',
    'priority',
    'cpu_sets',
    'status',
  ]),
]);
const sortColumn = ref<string>(
  appStore.config.process_table?.sort_column || 'cpu_usage_normalized_pct',
);
const sortOrder = ref<'descend' | 'ascend' | false>(
  appStore.config.process_table?.sort_order === 'ascend' ? 'ascend' : 'descend',
);
const colWidths = ref<Record<string, number>>({
  ...(appStore.config.process_table?.column_widths || {}),
});

let savePrefsTimer: ReturnType<typeof setTimeout> | null = null;
function scheduleSaveTablePrefs() {
  if (savePrefsTimer) clearTimeout(savePrefsTimer);
  savePrefsTimer = setTimeout(() => {
    void appStore.saveConfig({
      ...clonePlain(appStore.config),
      process_table: {
        visible_columns: [...visibleCols.value],
        sort_column: sortColumn.value,
        sort_order: sortOrder.value === 'ascend' ? 'ascend' : 'descend',
        filter_mode: filterMode.value,
        column_widths: { ...colWidths.value },
      },
    });
  }, 450);
}

watch(
  () => appStore.initialized,
  (ready) => {
    if (!ready || !appStore.config.process_table) return;
    const pt = appStore.config.process_table;
    if (pt.visible_columns?.length) visibleCols.value = [...pt.visible_columns];
    if (pt.filter_mode) {
      filterMode.value = pt.filter_mode as 'all' | 'managed' | 'elevated' | 'user';
    }
    if (pt.sort_column) sortColumn.value = pt.sort_column;
    if (pt.sort_order) sortOrder.value = pt.sort_order === 'ascend' ? 'ascend' : 'descend';
    if (pt.column_widths) colWidths.value = { ...pt.column_widths };
  },
);

watch([visibleCols, filterMode], () => {
  if (appStore.initialized) scheduleSaveTablePrefs();
});

function handleSorterChange(sorter: DataTableSortState | DataTableSortState[] | null) {
  const s = Array.isArray(sorter) ? sorter[0] : sorter;
  if (s && s.columnKey) {
    sortColumn.value = String(s.columnKey);
    sortOrder.value = s.order || 'descend';
    scheduleSaveTablePrefs();
  }
}

function handleColumnResize(resizedWidth: number, _limitedWidth: number, column: { key?: string | number }) {
  if (!column?.key) return;
  const key = String(column.key);
  colWidths.value = { ...colWidths.value, [key]: Math.round(resizedWidth) };
  scheduleSaveTablePrefs();
}

const widthOf = (key: string, fallback: number) => colWidths.value[key] || fallback;
const sortOrderFor = (key: string) => (sortColumn.value === key ? sortOrder.value : false);

const tableHeight = computed(() => Math.max(420, window.innerHeight - 190));

const filterOptions = computed(() => [
  { label: t.value.processes.filterAll, value: 'all' },
  { label: t.value.processes.filterManaged, value: 'managed' },
  { label: t.value.processes.filterElevated, value: 'elevated' },
  { label: t.value.processes.filterUser, value: 'user' },
]);

const filteredProcesses = computed(() => {
  const q = searchText.value.trim().toLowerCase();
  return monitorStore.processes.filter((p) => {
    if (filterMode.value === 'managed' && !p.managed_by_rule && !p.throttled_by_scheduler) {
      return false;
    }
    if (filterMode.value === 'elevated' && !p.is_elevated) {
      return false;
    }
    if (filterMode.value === 'user' && (p.is_protected || p.is_critical)) {
      return false;
    }
    if (!q) return true;
    return (
      p.name.toLowerCase().includes(q) ||
      String(p.pid).includes(q) ||
      (p.exe_path?.toLowerCase().includes(q) ?? false)
    );
  });
});

const tableData = computed(() =>
  viewMode.value === 'tree'
    ? buildProcessTree(filteredProcesses.value)
    : filteredProcesses.value,
);

const columns = computed<DataTableColumns<ProcessInfo>>(() => {
  const cols: DataTableColumns<ProcessInfo> = [
    {
      title: t.value.processes.name,
      key: 'name',
      width: widthOf('name', 215),
      resizable: true,
      ellipsis: { tooltip: true },
      sortOrder: sortOrderFor('name'),
      sorter: (a, b) => a.name.localeCompare(b.name),
      render: (row) =>
        h('div', { style: 'display:flex;align-items:center;gap:6px' }, [
          h('span', { style: 'font-weight:500' }, row.name),
          row.is_protected
            ? h(NTag, { size: 'tiny', type: 'warning', bordered: false }, () => t.value.processes.sysBadge)
            : null,
          row.throttled_by_scheduler
            ? h(NTag, { size: 'tiny', type: 'info', bordered: false }, () => t.value.processes.thrBadge)
            : null,
          row.managed_by_rule
            ? h(NTag, { size: 'tiny', type: 'success', bordered: false }, () => t.value.processes.ruleBadge)
            : null,
          row.efficiency_mode
            ? h(NTag, { size: 'tiny', type: 'success', bordered: true }, () => t.value.processes.ecoBadge)
            : null,
        ]),
    },
    {
      title: t.value.processes.pid,
      key: 'pid',
      width: widthOf('pid', 78),
      resizable: true,
      className: 'tabular-nums',
      sortOrder: sortOrderFor('pid'),
      sorter: (a, b) => a.pid - b.pid,
    },
    {
      title: t.value.processes.cpu,
      key: 'cpu_usage_normalized_pct',
      width: widthOf('cpu_usage_normalized_pct', 86),
      resizable: true,
      className: 'tabular-nums',
      sortOrder: sortOrderFor('cpu_usage_normalized_pct'),
      sorter: (a, b) => a.cpu_usage_normalized_pct - b.cpu_usage_normalized_pct,
      render: (r) => `${r.cpu_usage_normalized_pct.toFixed(1)}%`,
    },
  ];

  if (visibleCols.value.includes('cpu_single')) {
    cols.push({
      title: t.value.processes.cpuSingle,
      key: 'cpu_usage_single_core_pct',
      width: widthOf('cpu_usage_single_core_pct', 98),
      resizable: true,
      className: 'tabular-nums',
      sortOrder: sortOrderFor('cpu_usage_single_core_pct'),
      sorter: (a, b) => a.cpu_usage_single_core_pct - b.cpu_usage_single_core_pct,
      render: (r) => `${r.cpu_usage_single_core_pct.toFixed(1)}%`,
    });
  }
  if (visibleCols.value.includes('working_set')) {
    cols.push({
      title: t.value.processes.workingSet,
      key: 'working_set_bytes',
      width: widthOf('working_set_bytes', 112),
      resizable: true,
      className: 'tabular-nums',
      sortOrder: sortOrderFor('working_set_bytes'),
      sorter: (a, b) => a.working_set_bytes - b.working_set_bytes,
      render: (r) => formatBytes(r.working_set_bytes),
    });
  }
  if (visibleCols.value.includes('private_bytes')) {
    cols.push({
      title: t.value.processes.privateBytes,
      key: 'private_bytes',
      width: widthOf('private_bytes', 112),
      resizable: true,
      className: 'tabular-nums',
      sortOrder: sortOrderFor('private_bytes'),
      sorter: (a, b) => a.private_bytes - b.private_bytes,
      render: (r) => formatBytes(r.private_bytes),
    });
  }
  if (visibleCols.value.includes('threads')) {
    cols.push({
      title: t.value.processes.threads,
      key: 'thread_count',
      width: widthOf('thread_count', 78),
      resizable: true,
      className: 'tabular-nums',
      sortOrder: sortOrderFor('thread_count'),
      sorter: (a, b) => a.thread_count - b.thread_count,
    });
  }
  if (visibleCols.value.includes('handles')) {
    cols.push({
      title: t.value.processes.handles,
      key: 'handle_count',
      width: widthOf('handle_count', 82),
      resizable: true,
      className: 'tabular-nums',
      sortOrder: sortOrderFor('handle_count'),
      sorter: (a, b) => a.handle_count - b.handle_count,
    });
  }
  if (visibleCols.value.includes('priority')) {
    cols.push({
      title: t.value.processes.priority,
      key: 'priority',
      width: widthOf('priority', 114),
      resizable: true,
      render: (r) => formatPriority(r.priority, locale.value),
    });
  }
  if (visibleCols.value.includes('cpu_sets')) {
    cols.push({
      title: t.value.processes.cpuSets,
      key: 'cpu_sets',
      width: widthOf('cpu_sets', 112),
      resizable: true,
      className: 'tabular-nums',
      render: (r) =>
        r.cpu_sets.length > 0
          ? `${r.cpu_sets.length} ${t.value.processes.cpuSetsCount}`
          : t.value.processes.cpuSetsDefault,
    });
  }
  if (visibleCols.value.includes('status')) {
    cols.push({
      title: t.value.processes.status,
      key: 'status',
      width: 96,
      render: (r) =>
        h(
          NTag,
          { size: 'tiny', type: r.access_limited ? 'default' : 'success', bordered: false },
          () => processStatusLabel(r.status, r.access_limited),
        ),
    });
  }
  if (visibleCols.value.includes('user')) {
    cols.push({
      title: t.value.processes.user,
      key: 'username',
      width: 145,
      ellipsis: { tooltip: true },
      render: (r) => r.username || '-',
    });
  }

  return cols;
});

const detailDrawer = reactive<{ show: boolean; pid: number | null }>({
  show: false,
  pid: null,
});

const cpuModal = reactive<{ show: boolean; proc: ProcessInfo | null; selected: number[] }>({
  show: false,
  proc: null,
  selected: [],
});

const ruleModal = reactive<{ show: boolean; initial: ProcessRule | null }>({
  show: false,
  initial: null,
});

const ctxMenu = reactive<{ show: boolean; x: number; y: number; proc: ProcessInfo | null }>({
  show: false,
  x: 0,
  y: 0,
  proc: null,
});

const ctxOptions = computed<DropdownOption[]>(() => {
  const prot = Boolean(ctxMenu.proc?.is_protected || ctxMenu.proc?.is_critical);
  return [
    { label: t.value.processes.details, key: 'details' },
    {
      label: t.value.processes.setPriority,
      key: 'prio',
      disabled: prot,
      children: [
        { label: formatPriority('idle', locale.value), key: 'prio:idle' },
        { label: formatPriority('below_normal', locale.value), key: 'prio:below_normal' },
        { label: formatPriority('normal', locale.value), key: 'prio:normal' },
        { label: formatPriority('above_normal', locale.value), key: 'prio:above_normal' },
        { label: formatPriority('high', locale.value), key: 'prio:high' },
        { label: t.value.processes.realtimeRiskLabel, key: 'prio:real_time' },
      ],
    },
    { label: t.value.processes.setCpuSets, key: 'cpu_sets', disabled: prot },
    {
      label: ctxMenu.proc?.efficiency_mode
        ? t.value.processes.disableEcoMode
        : t.value.processes.enableEcoMode,
      key: 'toggle_eco',
      disabled: prot,
    },
    { label: t.value.processes.cleanWs, key: 'clean_ws', disabled: prot },
    { label: t.value.processes.restoreOrig, key: 'restore', disabled: prot },
    { type: 'divider', key: 'd1' },
    { label: t.value.processes.createRule, key: 'create_rule', disabled: prot },
    { label: t.value.processes.openFolder, key: 'open_folder', disabled: !ctxMenu.proc?.exe_path },
    { type: 'divider', key: 'd2' },
    { label: t.value.processes.suspend, key: 'suspend', disabled: prot },
    { label: t.value.processes.resume, key: 'resume', disabled: prot },
    { label: t.value.processes.terminate, key: 'terminate', disabled: prot },
  ];
});

function rowProps(row: ProcessInfo) {
  return {
    style: 'cursor: pointer',
    onDblclick: () => {
      detailDrawer.pid = row.pid;
      detailDrawer.show = true;
    },
    onContextmenu: (e: MouseEvent) => {
      e.preventDefault();
      ctxMenu.show = false;
      ctxMenu.proc = row;
      void nextTick(() => {
        ctxMenu.x = e.clientX;
        ctxMenu.y = e.clientY;
        ctxMenu.show = true;
      });
    },
  };
}

async function handleContextSelect(key: string) {
  ctxMenu.show = false;
  const proc = ctxMenu.proc;
  if (!proc) return;

  if (key === 'details') {
    detailDrawer.pid = proc.pid;
    detailDrawer.show = true;
    return;
  }

  if (key.startsWith('prio:')) {
    const prio = key.slice(5) as PriorityClass;
    if (prio === 'real_time') {
      dialog.warning({
        title: t.value.processes.confirmRealtimeTitle,
        content: t.value.processes.confirmRealtimeDesc.replace('{name}', proc.name),
        positiveText: t.value.common.confirm,
        negativeText: t.value.common.cancel,
        onPositiveClick: async () => {
          try {
            const v = await backend.setProcessPriority(proc.pid, prio, true);
            message.success(`${t.value.processes.msgPriorityVerified}: ${formatPriority(v, locale.value)}`);
            await monitorStore.refreshProcessesNow();
          } catch (err) {
            message.error(String(err));
          }
        },
      });
      return;
    }
    try {
      const v = await backend.setProcessPriority(proc.pid, prio, false);
      message.success(`${t.value.processes.msgPriorityVerified}: ${formatPriority(v, locale.value)}`);
      await monitorStore.refreshProcessesNow();
    } catch (err) {
      message.error(String(err));
    }
    return;
  }

  if (key === 'cpu_sets') {
    cpuModal.proc = proc;
    cpuModal.selected = [...proc.cpu_sets];
    cpuModal.show = true;
    return;
  }

  if (key === 'toggle_eco') {
    const nextEco = !Boolean(proc.efficiency_mode);
    try {
      const verified = await backend.setProcessEfficiencyMode(proc.pid, nextEco);
      message.success(
        `${verified ? t.value.processes.msgEcoEnabled : t.value.processes.msgEcoDisabled}: ${proc.name}`,
      );
      await monitorStore.refreshProcessesNow();
    } catch (err) {
      message.error(String(err));
    }
    return;
  }

  if (key === 'clean_ws') {
    try {
      const res = await backend.cleanProcessWorkingSet(proc.pid);
      if (res.success) {
        message.success(
          `${proc.name}: ${formatBytes(res.before_working_set_bytes)} -> ${formatBytes(res.after_working_set_bytes)}`,
        );
      } else {
        message.error(res.error || t.value.processes.msgCleanFailed);
      }
      await monitorStore.refreshProcessesNow();
    } catch (err) {
      message.error(String(err));
    }
    return;
  }

  if (key === 'restore') {
    try {
      await backend.restoreProcessOriginal(proc.pid);
      message.success(`${t.value.processes.msgRestored}: ${proc.name}`);
      await monitorStore.refreshProcessesNow();
    } catch (err) {
      message.error(String(err));
    }
    return;
  }

  if (key === 'create_rule') {
    openCreateRuleForProcess(proc);
    return;
  }

  if (key === 'open_folder') {
    try {
      await backend.openProcessFolder(proc.pid);
    } catch (err) {
      message.error(String(err));
    }
    return;
  }

  if (key === 'suspend') {
    try {
      const log = await backend.suspendProcess(proc.pid);
      if (log.status === 'partial_success' || !log.success) {
        message.warning(
          `${t.value.processes.msgPartialSuspend}: ${proc.name} (${log.after_value || log.error_message || ''})`,
        );
      } else {
        message.success(`${t.value.processes.msgSuspended}: ${proc.name}`);
      }
      await monitorStore.refreshProcessesNow();
    } catch (err) {
      message.error(String(err));
    }
    return;
  }

  if (key === 'resume') {
    try {
      const log = await backend.resumeProcess(proc.pid);
      if (log.status === 'partial_success' || !log.success) {
        message.warning(
          `${t.value.processes.msgPartialResume}: ${proc.name} (${log.after_value || log.error_message || ''})`,
        );
      } else {
        message.success(`${t.value.processes.msgResumed}: ${proc.name}`);
      }
      await monitorStore.refreshProcessesNow();
    } catch (err) {
      message.error(String(err));
    }
    return;
  }

  if (key === 'terminate') {
    dialog.error({
      title: t.value.processes.confirmTerminateTitle,
      content: t.value.processes.confirmTerminateDesc
        .replace('{name}', proc.name)
        .replace('{pid}', String(proc.pid)),
      positiveText: t.value.common.confirm,
      negativeText: t.value.common.cancel,
      onPositiveClick: async () => {
        try {
          await backend.terminateProcess(proc.pid);
          message.success(`${t.value.processes.msgTerminated}: ${proc.name}`);
          await monitorStore.refreshProcessesNow();
        } catch (err) {
          message.error(String(err));
        }
      },
    });
  }
}

async function saveCpuSetsModal() {
  if (!cpuModal.proc) return;
  try {
    const info = await backend.setProcessCpuSets(cpuModal.proc.pid, cpuModal.selected);
    if (info.mode === 'legacy_affinity_fallback') {
      message.warning(
        info.fallback_reason ||
          `${t.value.processes.msgCpuSetsApplied} (Legacy Group-0 Affinity Fallback)`,
      );
    } else {
      message.success(t.value.processes.msgCpuSetsApplied);
    }
    cpuModal.show = false;
    await monitorStore.refreshProcessesNow();
  } catch (err) {
    message.error(String(err));
  }
}

function openCreateRuleForProcess(proc: ProcessInfo) {
  ruleModal.initial = {
    rule_id: generateUuid(),
    rule_name: `${proc.name}`,
    enabled: true,
    process_name: proc.name,
    executable_path: proc.exe_path,
    parent_process_name: null,
    matching_mode: 'exact_name',
    priority: proc.priority && proc.priority !== 'real_time' ? proc.priority : 'below_normal',
    cpu_sets: proc.cpu_sets.length > 0 ? [...proc.cpu_sets] : null,
    memory_cleaning_enabled: false,
    power_plan_guid: null,
    restore_on_exit: false,
    condition: {
      min_cpu_pct: null,
      min_memory_mb: null,
      duration_secs: 0,
      only_when_background: false,
    },
    cooldown_secs: 10,
    created_at: 0,
    updated_at: 0,
  };
  ruleModal.show = true;
}
</script>
