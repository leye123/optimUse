import { defineStore } from 'pinia';
import { ref, shallowRef, triggerRef } from 'vue';
import type { UnlistenFn } from '@tauri-apps/api/event';
import { backend, isTauriRuntime } from '@/services/backend';
import type {
  MemoryHistoryPoint,
  ProcessDeltaUpdate,
  ProcessInfo,
  SystemHistoryPoint,
  SystemSnapshot,
} from '@/types/api';
import { useAppStore } from '@/stores/app';

const MAX_CHART_POINTS = 120;

export const useMonitorStore = defineStore('monitor', () => {
  const snapshot = ref<SystemSnapshot | null>(null);
  const systemHistory = ref<SystemHistoryPoint[]>([]);
  const memoryHistory = ref<MemoryHistoryPoint[]>([]);

  // Keyed by `${pid}:${creation_time_100ns}` for O(delta) incremental updates without table rebuilds.
  const processMap = new Map<string, ProcessInfo>();
  const processes = shallowRef<ProcessInfo[]>([]);
  const lastUpdateMs = ref<number>(0);

  let unlisteners: UnlistenFn[] = [];
  let subscribed = false;

  const keyOf = (pid: number, ct: number) => `${pid}:${ct}`;

  function applyDelta(delta: ProcessDeltaUpdate) {
    if (delta.full_sync) {
      processMap.clear();
    }
    for (const rem of delta.removed) {
      processMap.delete(keyOf(rem.pid, rem.creation_time_100ns));
    }
    for (const proc of delta.updated) {
      processMap.set(keyOf(proc.identity.pid, proc.identity.creation_time_100ns), proc);
    }
    processes.value = Array.from(processMap.values());
    triggerRef(processes);
    lastUpdateMs.value = delta.timestamp_ms;
  }

  function pushSnapshot(snap: SystemSnapshot) {
    snapshot.value = snap;
    systemHistory.value.push({
      timestamp_ms: snap.timestamp_ms,
      cpu_usage_pct: snap.total_cpu_usage_pct,
      memory_usage_pct: snap.memory.memory_load_pct,
      disk_usage_pct: snap.total_disk_usage_pct,
      process_count: snap.process_count,
    });
    if (systemHistory.value.length > MAX_CHART_POINTS) {
      systemHistory.value.splice(0, systemHistory.value.length - MAX_CHART_POINTS);
    }

    memoryHistory.value.push({
      timestamp_ms: snap.memory.timestamp_ms,
      total_physical_bytes: snap.memory.total_physical_bytes,
      used_physical_bytes: snap.memory.used_physical_bytes,
      available_physical_bytes: snap.memory.available_physical_bytes,
      memory_load_pct: snap.memory.memory_load_pct,
      commit_total_bytes: snap.memory.commit_total_bytes,
      system_cache_bytes: snap.memory.system_cache_bytes,
    });
    if (memoryHistory.value.length > MAX_CHART_POINTS) {
      memoryHistory.value.splice(0, memoryHistory.value.length - MAX_CHART_POINTS);
    }
  }

  async function startStreaming() {
    if (subscribed || !isTauriRuntime()) return;
    subscribed = true;

    try {
      const [initialSnap, initialProcs, sysHist, memHist] = await Promise.all([
        backend.getSystemSnapshot(),
        backend.getProcessList(),
        backend.getSystemHistory(0, MAX_CHART_POINTS),
        backend.getMemoryHistory(0, MAX_CHART_POINTS),
      ]);
      snapshot.value = initialSnap;
      systemHistory.value = sysHist.slice(-MAX_CHART_POINTS);
      memoryHistory.value = memHist.slice(-MAX_CHART_POINTS);

      processMap.clear();
      for (const p of initialProcs) {
        processMap.set(keyOf(p.identity.pid, p.identity.creation_time_100ns), p);
      }
      processes.value = Array.from(processMap.values());
      triggerRef(processes);
    } catch (e) {
      console.error('Failed loading initial monitoring state:', e);
    }

    const appStore = useAppStore();
    unlisteners = await Promise.all([
      backend.onSystemSnapshot((snap) => pushSnapshot(snap)),
      backend.onProcessDelta((delta) => applyDelta(delta)),
      backend.onServiceStatusChanged(() => {
        void appStore.refreshServiceStatus();
      }),
    ]);
  }

  async function refreshProcessesNow() {
    if (!isTauriRuntime()) return;
    const list = await backend.getProcessList();
    processMap.clear();
    for (const p of list) {
      processMap.set(keyOf(p.identity.pid, p.identity.creation_time_100ns), p);
    }
    processes.value = Array.from(processMap.values());
    triggerRef(processes);
  }

  function stopStreaming() {
    for (const fn of unlisteners) {
      fn();
    }
    unlisteners = [];
    subscribed = false;
  }

  return {
    snapshot,
    systemHistory,
    memoryHistory,
    processes,
    lastUpdateMs,
    startStreaming,
    refreshProcessesNow,
    stopStreaming,
  };
});
