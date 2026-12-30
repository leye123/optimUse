<template>
  <n-drawer :show="show" :width="540" placement="right" @update:show="(v: boolean) => emit('update:show', v)">
    <n-drawer-content :title="detail ? `${detail.info.name} (PID ${detail.info.pid})` : t.processes.details" closable>
      <n-spin :show="loading">
        <template v-if="detail">
          <n-space vertical size="large">
            <n-alert v-if="detail.info.is_protected || detail.info.is_critical" type="warning" size="small">
              {{ t.processes.protectedHint }}
            </n-alert>

            <n-descriptions :column="2" bordered size="small" label-placement="top">
              <n-descriptions-item :label="`${t.processes.pid} / ${t.processes.parentPid}`">
                <span class="tabular-nums">{{ detail.info.pid }} / {{ detail.info.parent_pid }}</span>
              </n-descriptions-item>
              <n-descriptions-item :label="t.processes.user">
                {{ detail.info.username || '-' }}
                <n-tag v-if="detail.info.is_elevated" size="tiny" type="warning" style="margin-left: 4px">
                  {{ t.processes.adminBadge }}
                </n-tag>
              </n-descriptions-item>
              <n-descriptions-item :label="t.processes.cpu">
                <span class="tabular-nums">
                  {{ detail.info.cpu_usage_normalized_pct.toFixed(2) }}% ({{ t.processes.cpuSingle }}:
                  {{ detail.info.cpu_usage_single_core_pct.toFixed(1) }}%)
                </span>
              </n-descriptions-item>
              <n-descriptions-item :label="t.processes.priority">
                {{ formatPriority(detail.info.priority, locale) }}
                <span v-if="detail.original_priority" style="opacity: 0.65; font-size: 11px">
                  ({{ t.processes.origPrefix }}: {{ formatPriority(detail.original_priority, locale) }})
                </span>
              </n-descriptions-item>
              <n-descriptions-item :label="t.processes.workingSet">
                <span class="tabular-nums">{{ formatBytes(detail.info.working_set_bytes) }}</span>
              </n-descriptions-item>
              <n-descriptions-item :label="t.processes.privateBytes">
                <span class="tabular-nums">{{ formatBytes(detail.info.private_bytes) }}</span>
              </n-descriptions-item>
              <n-descriptions-item :label="t.processes.threads">
                <span class="tabular-nums">{{ detail.info.thread_count }}</span>
              </n-descriptions-item>
              <n-descriptions-item :label="t.processes.handles">
                <span class="tabular-nums">{{ detail.info.handle_count }}</span>
              </n-descriptions-item>
              <n-descriptions-item :label="t.processes.startedAt" :span="2">
                <span class="tabular-nums">{{ formatTimestamp(detail.info.start_time_unix_ms) }}</span>
              </n-descriptions-item>
              <n-descriptions-item :label="t.processes.exePath" :span="2">
                <span style="word-break: break-all; font-size: 12px">{{ detail.info.exe_path || '-' }}</span>
              </n-descriptions-item>
            </n-descriptions>

            <n-card size="small" :title="t.processes.cpuTrend">
              <LineChart
                :labels="historyLabels"
                :values="historyCpu"
                series-name="CPU %"
                color="#0ea5e9"
                :height="160"
              />
            </n-card>

            <n-card size="small" :title="t.processes.setPriority">
              <n-space wrap>
                <n-button
                  v-for="p in priorityChoices"
                  :key="p"
                  size="small"
                  :type="detail.info.priority === p ? 'primary' : 'default'"
                  :disabled="detail.info.is_protected"
                  @click="changePriority(p)"
                >
                  {{ formatPriority(p, locale) }}
                </n-button>
              </n-space>
            </n-card>

            <n-card size="small" :title="t.processes.setCpuSets">
              <CpuSetsPicker
                v-model="selectedCpuSets"
                :cpu-sets="appStore.staticInfo?.cpu_sets || []"
              />
              <n-space style="margin-top: 10px">
                <n-button
                  size="small"
                  type="primary"
                  :disabled="detail.info.is_protected"
                  @click="applyCpuSets"
                >
                  {{ t.common.save }}
                </n-button>
                <n-button
                  v-if="detail.original_priority || detail.original_cpu_sets"
                  size="small"
                  @click="restoreOriginal"
                >
                  {{ t.processes.restoreOrig }}
                </n-button>
              </n-space>
            </n-card>

            <n-space>
              <n-button size="small" :disabled="detail.info.is_protected" @click="cleanWorkingSet">
                {{ t.processes.cleanWs }}
              </n-button>
              <n-button v-if="detail.info.exe_path" size="small" @click="openFolder">
                {{ t.processes.openFolder }}
              </n-button>
              <n-button size="small" type="info" secondary @click="emit('create-rule', detail.info)">
                {{ t.processes.createRule }}
              </n-button>
            </n-space>
          </n-space>
        </template>
      </n-spin>
    </n-drawer-content>
  </n-drawer>
</template>

<script setup lang="ts">
import { computed, ref, watch } from 'vue';
import { useDialog, useMessage } from 'naive-ui';
import LineChart from '@/components/LineChart.vue';
import CpuSetsPicker from '@/components/CpuSetsPicker.vue';
import { backend } from '@/services/backend';
import { useAppStore } from '@/stores/app';
import { useI18n } from '@/i18n';
import {
  formatBytes,
  formatPriority,
  formatTimestamp,
  type PriorityClass,
  type ProcessDetail,
  type ProcessInfo,
} from '@/types/api';

const props = defineProps<{
  show: boolean;
  pid: number | null;
}>();

const emit = defineEmits<{
  'update:show': [val: boolean];
  'create-rule': [proc: ProcessInfo];
  updated: [];
}>();

const appStore = useAppStore();
const message = useMessage();
const dialog = useDialog();
const { t, locale } = useI18n();

const loading = ref(false);
const detail = ref<ProcessDetail | null>(null);
const selectedCpuSets = ref<number[]>([]);

const priorityChoices: PriorityClass[] = [
  'idle',
  'below_normal',
  'normal',
  'above_normal',
  'high',
  'real_time',
];

const historyLabels = computed(() =>
  (detail.value?.cpu_history || []).map((pt) => new Date(pt.timestamp_ms).toLocaleTimeString()),
);
const historyCpu = computed(() =>
  (detail.value?.cpu_history || []).map((pt) => Number(pt.cpu_normalized_pct.toFixed(2))),
);

async function loadDetail() {
  if (!props.show || props.pid === null) return;
  loading.value = true;
  try {
    detail.value = await backend.getProcessDetail(props.pid);
    selectedCpuSets.value = [...(detail.value.info.cpu_sets || [])];
  } catch (err) {
    message.error(String(err));
  } finally {
    loading.value = false;
  }
}

watch(() => [props.show, props.pid], loadDetail, { immediate: true });

async function changePriority(priority: PriorityClass) {
  if (!detail.value) return;
  const pid = detail.value.info.pid;
  const name = detail.value.info.name;
  if (priority === 'real_time') {
    dialog.warning({
      title: t.value.processes.confirmRealtimeTitle,
      content: t.value.processes.confirmRealtimeDesc.replace('{name}', name),
      positiveText: t.value.common.confirm,
      negativeText: t.value.common.cancel,
      onPositiveClick: async () => {
        try {
          const verified = await backend.setProcessPriority(pid, priority, true);
          message.success(`${t.value.processes.msgPriorityVerified}: ${formatPriority(verified, locale.value)}`);
          await loadDetail();
          emit('updated');
        } catch (err) {
          message.error(String(err));
        }
      },
    });
    return;
  }
  try {
    const verified = await backend.setProcessPriority(pid, priority, false);
    message.success(`${t.value.processes.msgPriorityVerified}: ${formatPriority(verified, locale.value)}`);
    await loadDetail();
    emit('updated');
  } catch (err) {
    message.error(String(err));
  }
}

async function applyCpuSets() {
  if (!detail.value) return;
  try {
    await backend.setProcessCpuSets(detail.value.info.pid, selectedCpuSets.value);
    message.success(t.value.processes.msgCpuSetsApplied);
    await loadDetail();
    emit('updated');
  } catch (err) {
    message.error(String(err));
  }
}

async function restoreOriginal() {
  if (!detail.value) return;
  try {
    await backend.restoreProcessOriginal(detail.value.info.pid);
    message.success(t.value.processes.msgRestored);
    await loadDetail();
    emit('updated');
  } catch (err) {
    message.error(String(err));
  }
}

async function cleanWorkingSet() {
  if (!detail.value) return;
  try {
    const res = await backend.cleanProcessWorkingSet(detail.value.info.pid);
    if (res.success) {
      message.success(
        `${t.value.processes.msgCleanSuccess}: ${formatBytes(res.before_working_set_bytes)} -> ${formatBytes(res.after_working_set_bytes)}`,
      );
      await loadDetail();
      emit('updated');
    } else {
      message.error(res.error || t.value.processes.msgCleanFailed);
    }
  } catch (err) {
    message.error(String(err));
  }
}

async function openFolder() {
  if (!detail.value) return;
  try {
    await backend.openProcessFolder(detail.value.info.pid);
  } catch (err) {
    message.error(String(err));
  }
}
</script>
