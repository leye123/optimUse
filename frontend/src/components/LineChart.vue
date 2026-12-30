<template>
  <div ref="containerRef" :style="{ width: '100%', height: height + 'px' }" />
</template>

<script setup lang="ts">
import { onMounted, onUnmounted, ref, watch } from 'vue';
import * as echarts from 'echarts';
import { useAppStore } from '@/stores/app';

const props = withDefaults(
  defineProps<{
    labels: string[];
    values: number[];
    seriesName: string;
    color?: string;
    max?: number;
    unit?: string;
    height?: number;
  }>(),
  {
    color: '#0ea5e9',
    max: 100,
    unit: '%',
    height: 210,
  },
);

const appStore = useAppStore();
const containerRef = ref<HTMLDivElement | null>(null);
let chart: echarts.ECharts | null = null;
let resizeObserver: ResizeObserver | null = null;

function renderChart() {
  if (!chart) return;
  const dark = appStore.config.theme === 'dark';
  const textColor = dark ? '#94a3b8' : '#475569';
  const gridLine = dark ? 'rgba(148,163,184,0.14)' : 'rgba(71,85,105,0.14)';

  chart.setOption(
    {
      animation: false,
      grid: { top: 14, right: 14, bottom: 24, left: 42 },
      tooltip: {
        trigger: 'axis',
        valueFormatter: (v: unknown) => `${Number(v ?? 0).toFixed(1)}${props.unit}`,
      },
      xAxis: {
        type: 'category',
        boundaryGap: false,
        data: props.labels,
        axisLine: { lineStyle: { color: gridLine } },
        axisLabel: { color: textColor, fontSize: 10 },
      },
      yAxis: {
        type: 'value',
        min: 0,
        max: props.max,
        splitLine: { lineStyle: { color: gridLine } },
        axisLabel: {
          color: textColor,
          fontSize: 10,
          formatter: `{value}${props.unit}`,
        },
      },
      series: [
        {
          name: props.seriesName,
          type: 'line',
          smooth: 0.25,
          showSymbol: false,
          lineStyle: { width: 2, color: props.color },
          areaStyle: {
            color: new echarts.graphic.LinearGradient(0, 0, 0, 1, [
              { offset: 0, color: `${props.color}44` },
              { offset: 1, color: `${props.color}05` },
            ]),
          },
          data: props.values,
        },
      ],
    },
    true,
  );
}

onMounted(() => {
  if (!containerRef.value) return;
  chart = echarts.init(containerRef.value);
  renderChart();
  resizeObserver = new ResizeObserver(() => {
    chart?.resize();
  });
  resizeObserver.observe(containerRef.value);
});

onUnmounted(() => {
  resizeObserver?.disconnect();
  chart?.dispose();
  chart = null;
});

watch(
  () => [props.labels, props.values, appStore.config.theme],
  () => renderChart(),
  { deep: false },
);
</script>
