<template>
  <n-config-provider
    :theme="naiveTheme"
    :theme-overrides="themeOverrides"
    :locale="naiveLocale"
    :date-locale="naiveDateLocale"
  >
    <n-message-provider>
      <n-dialog-provider>
        <n-notification-provider>
          <MainLayout />
        </n-notification-provider>
      </n-dialog-provider>
    </n-message-provider>
  </n-config-provider>
</template>

<script setup lang="ts">
import { computed, onMounted, onUnmounted } from 'vue';
import { darkTheme, zhCN, dateZhCN, enUS, dateEnUS, type GlobalThemeOverrides } from 'naive-ui';
import MainLayout from '@/layouts/MainLayout.vue';
import { useAppStore } from '@/stores/app';
import { useMonitorStore } from '@/stores/monitor';

const appStore = useAppStore();
const monitorStore = useMonitorStore();

const naiveTheme = computed(() => (appStore.config.theme === 'dark' ? darkTheme : null));
const naiveLocale = computed(() => (appStore.config.language === 'zh-CN' ? zhCN : enUS));
const naiveDateLocale = computed(() =>
  appStore.config.language === 'zh-CN' ? dateZhCN : dateEnUS,
);

const themeOverrides = computed<GlobalThemeOverrides>(() => ({
  common: {
    primaryColor: '#0ea5e9',
    primaryColorHover: '#38bdf8',
    primaryColorPressed: '#0284c7',
    primaryColorSuppl: '#0ea5e9',
    borderRadius: '6px',
  },
}));

onMounted(async () => {
  await appStore.init();
  await monitorStore.startStreaming();
});

onUnmounted(() => {
  monitorStore.stopStreaming();
});
</script>
