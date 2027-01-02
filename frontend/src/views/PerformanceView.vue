<template>
  <div class="page-shell">
    <n-space justify="space-between" align="center">
      <n-space align="center">
        <strong>{{ t.performance.activeMode }}:</strong>
        <n-tag type="success" round>{{ modeDisplayName(activeMode) }}</n-tag>
      </n-space>
      <n-button type="primary" size="small" @click="openNewProfile">
        {{ t.performance.createCustom }}
      </n-button>
    </n-space>

    <!-- Mode Profile Cards -->
    <div class="two-col-grid">
      <n-card
        v-for="profile in profiles"
        :key="profile.id"
        size="small"
        :title="profile.builtin ? modeDisplayName(profile.id) : profile.name"
      >
        <template #header-extra>
          <n-space size="small">
            <n-tag v-if="activeMode === profile.id" type="success" size="small">
              {{ t.performance.activeTag }}
            </n-tag>
            <n-tag size="small" :bordered="false">{{ modeDisplayName(profile.kind) }}</n-tag>
          </n-space>
        </template>

        <n-space vertical size="small">
          <n-text depth="3" style="font-size: 12px">{{ profile.description }}</n-text>

          <div style="font-size: 12px">
            <strong>{{ t.performance.targetApps }}:</strong>
            {{ profile.target_processes.length ? profile.target_processes.join(', ') : t.performance.noneConfigured }}
          </div>
          <div style="font-size: 12px">
            <strong>{{ t.performance.priorityLabel }}:</strong>
            {{ formatPriority(profile.target_priority, locale) }} ·
            <strong>{{ t.performance.autoActivateLabel }}:</strong>
            {{ profile.auto_activate_on_process ? t.status.yes : t.status.no }} ·
            <strong>{{ t.performance.restoreOnExitLabel }}:</strong>
            {{ profile.restore_on_exit ? t.status.yes : t.status.no }}
          </div>
          <div v-if="profile.background_throttle_processes.length" style="font-size: 12px">
            <strong>{{ t.performance.bgThrottleLabel }}:</strong>
            {{ profile.background_throttle_processes.join(', ') }}
          </div>

          <n-space style="margin-top: 6px">
            <n-button
              size="small"
              type="primary"
              :disabled="activeMode === profile.id"
              @click="activateMode(profile.id)"
            >
              {{ t.performance.activate }}
            </n-button>
            <n-button size="small" @click="openEditProfile(profile)">
              {{ t.common.edit }}
            </n-button>
            <n-button
              v-if="!profile.builtin"
              size="small"
              type="error"
              secondary
              @click="deleteProfile(profile.id)"
            >
              {{ t.common.delete }}
            </n-button>
          </n-space>
        </n-space>
      </n-card>
    </div>

    <!-- Public Windows Power Plan Management -->
    <n-card size="small" :title="t.performance.powerPlans">
      <n-data-table
        size="small"
        :columns="powerColumns"
        :data="powerPlans"
        :row-key="(r: PowerPlanInfo) => r.guid"
      />
    </n-card>

    <!-- Edit / Create Profile Modal -->
    <n-modal v-model:show="modalShow" preset="card" style="width: 620px" :title="t.performance.editProfile">
      <n-form label-placement="left" label-width="165" size="small">
        <n-form-item :label="t.performance.profileName">
          <n-input v-model:value="editForm.name" />
        </n-form-item>
        <n-form-item :label="t.performance.profileDesc">
          <n-input v-model:value="editForm.description" type="textarea" :rows="2" />
        </n-form-item>
        <n-form-item :label="t.performance.targetApps">
          <n-dynamic-tags v-model:value="editForm.target_processes" />
        </n-form-item>
        <n-form-item :label="t.performance.priorityLabel">
          <n-select v-model:value="editForm.target_priority" clearable :options="priorityOptions" />
        </n-form-item>
        <n-form-item :label="t.performance.targetCpuSets">
          <CpuSetsPicker v-model="editCpuSets" :cpu-sets="appStore.staticInfo?.cpu_sets || []" />
        </n-form-item>
        <n-form-item :label="t.performance.bgThrottleLabel">
          <n-dynamic-tags v-model:value="editForm.background_throttle_processes" />
        </n-form-item>
        <n-form-item :label="t.performance.powerPlanLabel">
          <n-select
            v-model:value="editForm.power_plan_guid"
            clearable
            :options="powerPlans.map((p) => ({ label: p.name, value: p.guid }))"
          />
        </n-form-item>
        <n-form-item :label="t.performance.autoActivateLabel">
          <n-switch v-model:value="editForm.auto_activate_on_process" />
        </n-form-item>
        <n-form-item :label="t.performance.restoreOnExitLabel">
          <n-switch v-model:value="editForm.restore_on_exit" />
        </n-form-item>
      </n-form>

      <template #footer>
        <n-space justify="end">
          <n-button @click="modalShow = false">{{ t.common.cancel }}</n-button>
          <n-button type="primary" @click="saveProfile">{{ t.common.save }}</n-button>
        </n-space>
      </template>
    </n-modal>
  </div>
</template>

<script setup lang="ts">
import { computed, h, onMounted, ref } from 'vue';
import { NButton, NTag, useDialog, useMessage, type DataTableColumns } from 'naive-ui';
import CpuSetsPicker from '@/components/CpuSetsPicker.vue';
import { backend, isTauriRuntime } from '@/services/backend';
import { useAppStore } from '@/stores/app';
import { useMonitorStore } from '@/stores/monitor';
import { useI18n } from '@/i18n';
import {
  clonePlain,
  formatPriority,
  type PerformanceProfile,
  type PowerPlanInfo,
  type PriorityClass,
} from '@/types/api';

const appStore = useAppStore();
const monitorStore = useMonitorStore();
const message = useMessage();
const dialog = useDialog();
const { t, locale } = useI18n();

const profiles = ref<PerformanceProfile[]>([]);
const powerPlans = ref<PowerPlanInfo[]>([]);
const modalShow = ref(false);
const editCpuSets = ref<number[]>([]);

const activeMode = computed(
  () => monitorStore.snapshot?.active_performance_mode || appStore.config.active_performance_mode,
);

function modeDisplayName(id: string): string {
  const map = t.value.performance.modeNames as Record<string, string>;
  return map[id] || id;
}

function blankProfile(): PerformanceProfile {
  return {
    id: `custom-${Date.now()}`,
    name: locale.value === 'zh-CN' ? '自定义模式' : 'Custom Profile',
    kind: 'custom',
    description:
      locale.value === 'zh-CN'
        ? '用户自定义性能模式配置。'
        : 'User-defined performance mode profile.',
    target_processes: [],
    target_priority: 'above_normal',
    target_cpu_sets: null,
    background_throttle_processes: [],
    power_plan_guid: null,
    restore_on_exit: true,
    auto_activate_on_process: false,
    enabled: true,
    builtin: false,
  };
}

const editForm = ref<PerformanceProfile>(blankProfile());

const safePriorities: PriorityClass[] = ['idle', 'below_normal', 'normal', 'above_normal', 'high'];
const priorityOptions = computed(() =>
  safePriorities.map((p) => ({ label: formatPriority(p, locale.value), value: p })),
);

const powerColumns = computed<DataTableColumns<PowerPlanInfo>>(() => [
  { title: t.value.performance.colPlanName, key: 'name' },
  { title: t.value.performance.colGuid, key: 'guid', className: 'tabular-nums' },
  {
    title: t.value.performance.colStatus,
    key: 'is_active',
    width: 110,
    render: (r) =>
      r.is_active
        ? h(NTag, { size: 'tiny', type: 'success' }, () => t.value.performance.planActive)
        : h(NTag, { size: 'tiny', bordered: false }, () => t.value.performance.planAvailable),
  },
  {
    title: t.value.performance.colAction,
    key: 'action',
    width: 140,
    render: (r) =>
      h(
        NButton,
        {
          size: 'tiny',
          disabled: r.is_active,
          onClick: () => switchPowerPlan(r.guid),
        },
        () => t.value.performance.switchPowerPlan,
      ),
  },
]);

async function loadData() {
  if (!isTauriRuntime()) return;
  const [p, plans] = await Promise.all([
    backend.listPerformanceProfiles(),
    backend.listPowerPlans(),
  ]);
  profiles.value = p;
  powerPlans.value = plans;
}

onMounted(loadData);

function openNewProfile() {
  editForm.value = blankProfile();
  editCpuSets.value = [];
  modalShow.value = true;
}

function openEditProfile(p: PerformanceProfile) {
  editForm.value = clonePlain(p);
  editCpuSets.value = [...(p.target_cpu_sets || [])];
  modalShow.value = true;
}

async function saveProfile() {
  try {
    await backend.upsertPerformanceProfile({
      ...clonePlain(editForm.value),
      target_cpu_sets: editCpuSets.value.length ? [...editCpuSets.value] : null,
    });
    message.success(t.value.performance.msgProfileSaved);
    modalShow.value = false;
    await loadData();
  } catch (err) {
    message.error(String(err));
  }
}

async function deleteProfile(id: string) {
  const target = profiles.value.find((p) => p.id === id);
  dialog.warning({
    title: t.value.common.delete,
    content: `${t.value.common.delete}: ${target?.name ?? id}?`,
    positiveText: t.value.common.delete,
    negativeText: t.value.common.cancel,
    onPositiveClick: async () => {
      try {
        await backend.deletePerformanceProfile(id);
        message.success(t.value.performance.msgProfileDeleted);
        await loadData();
      } catch (err) {
        message.error(String(err));
      }
    },
  });
}

async function activateMode(id: string) {
  try {
    await backend.activatePerformanceMode(id);
    await appStore.refreshServiceStatus();
    message.success(`${t.value.performance.msgModeActivated}: ${modeDisplayName(id)}`);
  } catch (err) {
    message.error(String(err));
  }
}

async function switchPowerPlan(guid: string) {
  try {
    await backend.setActivePowerPlan(guid);
    message.success(t.value.performance.msgPowerSwitched);
    await loadData();
  } catch (err) {
    message.error(String(err));
  }
}
</script>
