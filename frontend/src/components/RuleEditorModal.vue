<template>
  <n-modal
    :show="show"
    preset="card"
    style="width: 660px; max-width: 94vw"
    :title="isEdit ? t.rules.editRule : t.rules.addRule"
    @update:show="(v: boolean) => emit('update:show', v)"
  >
    <n-form label-placement="left" label-width="175" size="small">
      <n-form-item :label="t.rules.ruleName">
        <n-input v-model:value="form.rule_name" :placeholder="t.rules.ruleNamePh" />
      </n-form-item>

      <n-form-item :label="t.common.enabled">
        <n-switch v-model:value="form.enabled" />
      </n-form-item>

      <n-form-item :label="t.rules.matchingMode">
        <n-select v-model:value="form.matching_mode" :options="matchModeOptions" />
      </n-form-item>

      <n-form-item :label="t.rules.processName">
        <n-input v-model:value="form.process_name" :placeholder="t.rules.processNamePh" />
      </n-form-item>

      <n-form-item v-if="form.matching_mode === 'full_path'" :label="t.rules.exePath">
        <n-input v-model:value="exePath" :placeholder="t.rules.exePathPh" />
      </n-form-item>

      <n-form-item v-if="form.matching_mode === 'parent_child'" :label="t.rules.parentProcess">
        <n-input v-model:value="parentName" :placeholder="t.rules.parentProcessPh" />
      </n-form-item>

      <n-form-item :label="t.rules.targetPriority">
        <n-select
          v-model:value="form.priority"
          clearable
          :options="priorityOptions"
          :placeholder="t.rules.unchanged"
        />
      </n-form-item>

      <n-form-item :label="t.rules.colCpuSets">
        <CpuSetsPicker v-model="selectedCpuSets" :cpu-sets="appStore.staticInfo?.cpu_sets || []" />
      </n-form-item>

      <n-form-item :label="t.rules.efficiencyModeLabel">
        <n-select
          v-model:value="ecoSelectValue"
          :options="ecoOptions"
        />
      </n-form-item>

      <n-form-item :label="t.rules.memCleanEnabled">
        <n-switch v-model:value="form.memory_cleaning_enabled" />
      </n-form-item>

      <n-form-item :label="t.rules.minCpuPct">
        <n-input-number v-model:value="form.condition.min_cpu_pct" :min="0" :max="100" clearable />
      </n-form-item>

      <n-form-item :label="t.rules.minMemMb">
        <n-input-number v-model:value="form.condition.min_memory_mb" :min="0" clearable />
      </n-form-item>

      <n-form-item :label="t.rules.durationCooldown">
        <n-space>
          <n-input-number v-model:value="form.condition.duration_secs" :min="0" :max="600" style="width: 130px" />
          <n-input-number v-model:value="form.cooldown_secs" :min="1" :max="3600" style="width: 130px" />
        </n-space>
      </n-form-item>

      <n-form-item :label="t.rules.bgOnly">
        <n-switch v-model:value="form.condition.only_when_background" />
      </n-form-item>
    </n-form>

    <template #footer>
      <n-space justify="end">
        <n-button @click="emit('update:show', false)">{{ t.common.cancel }}</n-button>
        <n-button type="primary" :loading="saving" @click="handleSave">{{ t.common.save }}</n-button>
      </n-space>
    </template>
  </n-modal>
</template>

<script setup lang="ts">
import { computed, ref, watch } from 'vue';
import { useMessage } from 'naive-ui';
import CpuSetsPicker from '@/components/CpuSetsPicker.vue';
import { backend } from '@/services/backend';
import { useAppStore } from '@/stores/app';
import { useI18n } from '@/i18n';
import { clonePlain, formatPriority, generateUuid, type PriorityClass, type ProcessRule } from '@/types/api';

const props = defineProps<{
  show: boolean;
  initialRule: ProcessRule | null;
}>();

const emit = defineEmits<{
  'update:show': [val: boolean];
  saved: [];
}>();

const appStore = useAppStore();
const message = useMessage();
const { t, locale } = useI18n();

const saving = ref(false);
const isEdit = computed(() => Boolean(props.initialRule?.created_at));

function blankRule(): ProcessRule {
  return {
    rule_id: generateUuid(),
    rule_name: '',
    enabled: true,
    process_name: '',
    executable_path: null,
    parent_process_name: null,
    matching_mode: 'exact_name',
    priority: 'below_normal',
    cpu_sets: null,
    efficiency_mode: null,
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
}

const form = ref<ProcessRule>(blankRule());
const exePath = ref('');
const parentName = ref('');
const selectedCpuSets = ref<number[]>([]);
const ecoSelectValue = ref<'unchanged' | 'enable' | 'disable'>('unchanged');

const ecoOptions = computed(() => [
  { label: t.value.rules.unchanged, value: 'unchanged' },
  { label: t.value.rules.ecoEnable, value: 'enable' },
  { label: t.value.rules.ecoDisable, value: 'disable' },
]);

const matchModeOptions = computed(() => [
  { label: t.value.rules.matchExact, value: 'exact_name' },
  { label: t.value.rules.matchFullPath, value: 'full_path' },
  { label: t.value.rules.matchWildcard, value: 'wildcard' },
  { label: t.value.rules.matchParentChild, value: 'parent_child' },
]);

const safePriorities: PriorityClass[] = ['idle', 'below_normal', 'normal', 'above_normal', 'high'];
const priorityOptions = computed(() =>
  safePriorities.map((p) => ({ label: formatPriority(p, locale.value), value: p })),
);

watch(
  () => [props.show, props.initialRule],
  () => {
    if (!props.show) return;
    if (props.initialRule) {
      form.value = clonePlain(props.initialRule);
      exePath.value = props.initialRule.executable_path || '';
      parentName.value = props.initialRule.parent_process_name || '';
      selectedCpuSets.value = [...(props.initialRule.cpu_sets || [])];
      ecoSelectValue.value =
        props.initialRule.efficiency_mode === true
          ? 'enable'
          : props.initialRule.efficiency_mode === false
            ? 'disable'
            : 'unchanged';
    } else {
      form.value = blankRule();
      exePath.value = '';
      parentName.value = '';
      selectedCpuSets.value = [];
      ecoSelectValue.value = 'unchanged';
    }
  },
  { immediate: true },
);

async function handleSave() {
  saving.value = true;
  try {
    const payload: ProcessRule = {
      ...form.value,
      executable_path: exePath.value.trim() || null,
      parent_process_name: parentName.value.trim() || null,
      cpu_sets: selectedCpuSets.value.length > 0 ? selectedCpuSets.value : null,
      efficiency_mode:
        ecoSelectValue.value === 'enable'
          ? true
          : ecoSelectValue.value === 'disable'
            ? false
            : null,
    };
    await backend.upsertRule(payload);
    message.success(t.value.rules.msgRuleSaved);
    emit('update:show', false);
    emit('saved');
  } catch (err) {
    message.error(String(err));
  } finally {
    saving.value = false;
  }
}
</script>
