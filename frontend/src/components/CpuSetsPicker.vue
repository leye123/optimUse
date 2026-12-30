<template>
  <div class="cpu-picker">
    <n-space size="small" style="margin-bottom: 10px" wrap>
      <n-button size="tiny" @click="selectAll">{{ t.cpuPicker.selectAll }} ({{ cpuSets.length }})</n-button>
      <n-button size="tiny" @click="clearAll">{{ t.common.resetDefault }}</n-button>
      <n-button v-if="hasHybrid" size="tiny" type="info" secondary @click="selectByType('performance')">
        {{ t.cpuPicker.pCoresOnly }}
      </n-button>
      <n-button v-if="hasHybrid" size="tiny" type="success" secondary @click="selectByType('efficiency')">
        {{ t.cpuPicker.eCoresOnly }}
      </n-button>
    </n-space>

    <n-alert v-if="cpuSets.length === 0" type="warning" size="small">
      {{ t.cpuPicker.unavailable }}
    </n-alert>

    <div v-else class="cpu-set-grid">
      <div
        v-for="cs in cpuSets"
        :key="cs.id"
        class="cpu-chip"
        :class="{
          selected: modelValue.includes(cs.id),
          pcore: cs.core_type === 'performance',
          ecore: cs.core_type === 'efficiency',
        }"
        @click="toggle(cs.id)"
      >
        <div class="cpu-chip-top">
          <span class="tabular-nums">G{{ cs.group }}:L{{ cs.logical_processor_index }}</span>
          <n-tag
            v-if="cs.core_type !== 'standard'"
            size="tiny"
            :type="cs.core_type === 'performance' ? 'info' : 'success'"
            :bordered="false"
          >
            {{ cs.core_type === 'performance' ? 'P' : 'E' }}
          </n-tag>
        </div>
        <div class="cpu-chip-sub tabular-nums">ID {{ cs.id }} · C{{ cs.core_index }}</div>
      </div>
    </div>
  </div>
</template>

<script setup lang="ts">
import { computed } from 'vue';
import type { CpuCoreEfficiency, CpuSetInfo } from '@/types/api';
import { useI18n } from '@/i18n';

const props = defineProps<{
  cpuSets: CpuSetInfo[];
  modelValue: number[];
}>();

const emit = defineEmits<{
  'update:modelValue': [val: number[]];
}>();

const { t } = useI18n();

const hasHybrid = computed(() =>
  props.cpuSets.some((c) => c.core_type === 'performance' || c.core_type === 'efficiency'),
);

function toggle(id: number) {
  const next = props.modelValue.includes(id)
    ? props.modelValue.filter((x) => x !== id)
    : [...props.modelValue, id];
  emit('update:modelValue', next);
}

function selectAll() {
  emit(
    'update:modelValue',
    props.cpuSets.map((c) => c.id),
  );
}

function clearAll() {
  emit('update:modelValue', []);
}

function selectByType(kind: CpuCoreEfficiency) {
  emit(
    'update:modelValue',
    props.cpuSets.filter((c) => c.core_type === kind).map((c) => c.id),
  );
}
</script>

<style scoped>
.cpu-set-grid {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(110px, 1fr));
  gap: 6px;
  max-height: 260px;
  overflow-y: auto;
}
.cpu-chip {
  padding: 6px 8px;
  border-radius: 6px;
  border: 1px solid rgba(128, 128, 128, 0.25);
  cursor: pointer;
  user-select: none;
  transition: border-color 0.15s, background 0.15s;
}
.cpu-chip:hover {
  border-color: #0ea5e9;
}
.cpu-chip.selected {
  border-color: #0ea5e9;
  background: rgba(14, 165, 233, 0.16);
}
.cpu-chip-top {
  display: flex;
  justify-content: space-between;
  align-items: center;
  font-size: 12px;
  font-weight: 600;
}
.cpu-chip-sub {
  font-size: 10px;
  opacity: 0.65;
}
</style>
