export type PriorityClass =
  | 'idle'
  | 'below_normal'
  | 'normal'
  | 'above_normal'
  | 'high'
  | 'real_time';

export type CpuCoreEfficiency = 'performance' | 'efficiency' | 'standard';
export type ProcessStatus = 'running' | 'suspended' | 'terminated' | 'unknown';
export type MatchingMode = 'exact_name' | 'full_path' | 'wildcard' | 'parent_child';
export type PerformanceModeKind = 'normal' | 'performance' | 'game' | 'power' | 'custom';

export interface ProcessIdentity {
  pid: number;
  creation_time_100ns: number;
}

export interface CpuSetInfo {
  id: number;
  group: number;
  logical_processor_index: number;
  core_index: number;
  last_level_cache_index: number;
  numa_node_index: number;
  efficiency_class: number;
  core_type: CpuCoreEfficiency;
  parked: boolean;
  allocated: boolean;
}

export type CpuAffinityMode = 'unrestricted' | 'cpu_sets' | 'legacy_affinity_fallback';

export interface CpuAffinityInfo {
  cpu_set_ids: number[];
  legacy_mask: number | null;
  system_mask: number | null;
  uses_cpu_sets: boolean;
  mode?: CpuAffinityMode;
  fallback_reason?: string | null;
}

export type OperationStatus =
  | 'success'
  | 'partial_success'
  | 'failed'
  | 'unsupported'
  | 'access_denied'
  | 'process_exited';

export type MetricStatus<T> =
  | { state: 'valid'; value: T }
  | { state: 'unavailable' }
  | { state: 'stale' }
  | { state: 'error'; value: string };

export interface ProcessInfo {
  identity: ProcessIdentity;
  pid: number;
  parent_pid: number;
  name: string;
  exe_path: string | null;
  start_time_unix_ms: number | null;
  cpu_usage_normalized_pct: number;
  cpu_usage_single_core_pct: number;
  working_set_bytes: number;
  peak_working_set_bytes: number;
  private_bytes: number;
  pagefile_usage_bytes: number;
  thread_count: number;
  handle_count: number;
  priority: PriorityClass | null;
  efficiency_mode?: boolean | null;
  cpu_sets: number[];
  affinity_mask: number | null;
  username: string | null;
  user_sid?: string | null;
  session_id?: number | null;
  is_elevated: boolean | null;
  is_critical: boolean;
  is_protected: boolean;
  access_limited: boolean;
  status: ProcessStatus;
  managed_by_rule: string | null;
  throttled_by_scheduler: boolean;
}

export interface ProcessDeltaUpdate {
  updated: ProcessInfo[];
  removed: ProcessIdentity[];
  total_count: number;
  timestamp_ms: number;
  full_sync: boolean;
}

export interface ProcessHistoryPoint {
  timestamp_ms: number;
  cpu_normalized_pct: number;
  working_set_bytes: number;
  private_bytes: number;
}

export interface ProcessDetail {
  info: ProcessInfo;
  cpu_history: ProcessHistoryPoint[];
  original_priority: PriorityClass | null;
  original_cpu_sets: number[] | null;
  matching_rule_ids: string[];
}

export interface SystemMemoryInfo {
  total_physical_bytes: number;
  used_physical_bytes: number;
  available_physical_bytes: number;
  memory_load_pct: number;
  commit_total_bytes: number;
  commit_limit_bytes: number;
  commit_peak_bytes: number;
  pagefile_total_bytes: number;
  pagefile_available_bytes: number;
  pagefile_used_bytes: number;
  system_cache_bytes: number;
  kernel_total_bytes: number;
  kernel_paged_bytes: number;
  kernel_nonpaged_bytes: number;
  page_size_bytes: number;
  standby_bytes: number | null;
  standby_core_bytes?: number | null;
  standby_normal_bytes?: number | null;
  standby_reserve_bytes?: number | null;
  modified_page_list_bytes?: number | null;
  free_and_zero_bytes?: number | null;
  timestamp_ms: number;
}

export type CleanEffectivenessVerdict =
  | 'pending'
  | 'effective'
  | 'partial_rebound'
  | 'high_rebound'
  | 'process_exited';

export interface MemoryCleanEffectiveness {
  id: string;
  pid: number;
  process_name: string;
  automatic: boolean;
  cleaned_at_ms: number;
  before_ws_bytes: number;
  after_ws_bytes: number;
  immediate_reclaimed_bytes: number;
  followup_ws_bytes: number | null;
  rebound_bytes: number | null;
  rebound_pct: number | null;
  net_retained_bytes: number | null;
  evaluated_at_ms: number | null;
  verdict: CleanEffectivenessVerdict;
}

export interface BundleImportSummary {
  imported_rules: number;
  imported_watchdogs: number;
  imported_profiles: number;
  skipped_count: number;
  warnings: string[];
}

export interface ProcessTreeNode extends ProcessInfo {
  children?: ProcessTreeNode[];
}

export interface WorkingSetCleanResult {
  pid: number;
  process_name: string;
  before_working_set_bytes: number;
  after_working_set_bytes: number;
  reclaimed_working_set_bytes: number;
  before_private_bytes: number;
  after_private_bytes: number;
  success: boolean;
  error: string | null;
  automatic: boolean;
  timestamp_ms: number;
  notice: string;
}

export interface BulkWorkingSetCleanResult {
  attempted_count: number;
  cleaned_count: number;
  skipped_count: number;
  failed_count: number;
  total_before_working_set_bytes: number;
  total_after_working_set_bytes: number;
  total_reclaimed_working_set_bytes: number;
  system_before_used_bytes: number;
  system_after_used_bytes: number;
  system_before_load_pct: number;
  system_after_load_pct: number;
  timestamp_ms: number;
  notice: string;
  top_reclaimed: WorkingSetCleanResult[];
}

export type WatchdogMetric = 'cpu_normalized_pct' | 'working_set_mb';
export type WatchdogAction =
  | 'notify_only'
  | 'empty_working_set'
  | 'lower_priority'
  | 'clean_and_lower_priority';

export interface WatchdogRule {
  id: string;
  name: string;
  enabled: boolean;
  process_name: string;
  metric: WatchdogMetric;
  threshold: number;
  duration_secs: number;
  cooldown_secs: number;
  action: WatchdogAction;
  created_at: number;
  updated_at: number;
}

export interface WatchdogAlertEvent {
  id: string;
  rule_id: string;
  rule_name: string;
  pid: number;
  process_name: string;
  metric: WatchdogMetric;
  observed_value: number;
  threshold: number;
  action: WatchdogAction;
  action_result: string;
  success: boolean;
  timestamp_ms: number;
}

export interface ProcessTablePreferences {
  visible_columns: string[];
  sort_column: string;
  sort_order: 'descend' | 'ascend' | string;
  filter_mode: 'all' | 'managed' | 'elevated' | 'user' | string;
  column_widths: Record<string, number>;
}

export interface AdvancedMemoryCapabilities {
  standby_list_inspection_available: boolean;
  system_cache_management_available: boolean;
  memory_pressure_analysis_available: boolean;
  experimental_native_api_enabled: boolean;
  notes: string;
}

export interface MemoryHistoryPoint {
  timestamp_ms: number;
  total_physical_bytes: number;
  used_physical_bytes: number;
  available_physical_bytes: number;
  memory_load_pct: number;
  commit_total_bytes: number;
  system_cache_bytes: number;
}

export interface SystemStaticInfo {
  os_name: string;
  os_version: string;
  os_build: string;
  architecture: string;
  hostname: string;
  cpu_brand: string;
  physical_core_count: number;
  logical_processor_count: number;
  processor_group_count: number;
  has_hybrid_cores: boolean;
  cpu_sets_supported: boolean;
  cpu_sets: CpuSetInfo[];
}

export interface CoreUsage {
  logical_index: number;
  group: number;
  usage_pct: number;
  frequency_mhz: number;
  core_type: CpuCoreEfficiency;
}

export interface DiskInfo {
  name: string;
  mount_point: string;
  file_system: string;
  total_bytes: number;
  used_bytes: number;
  available_bytes: number;
  usage_pct: number;
  read_bytes_per_sec: number | null;
  written_bytes_per_sec: number | null;
}

export interface TopProcessSummary {
  pid: number;
  name: string;
  cpu_usage_pct: number;
  working_set_bytes: number;
  private_bytes: number;
}

export interface SystemSnapshot {
  timestamp_ms: number;
  total_cpu_usage_pct: number;
  cpu_metric_healthy?: boolean;
  cpu_metric_status?: MetricStatus<number> | null;
  cpu_frequency_mhz: number;
  per_core_usage: CoreUsage[];
  memory: SystemMemoryInfo;
  disks: DiskInfo[];
  total_disk_usage_pct: number;
  process_count: number;
  uptime_secs: number;
  active_performance_mode: string;
  rules_auto_apply: boolean;
  dynamic_scheduler_enabled: boolean;
  dynamic_scheduler_dry_run: boolean;
  auto_memory_clean_enabled: boolean;
  top_cpu_processes: TopProcessSummary[];
  top_memory_processes: TopProcessSummary[];
}

export interface SystemHistoryPoint {
  timestamp_ms: number;
  cpu_usage_pct: number;
  memory_usage_pct: number;
  disk_usage_pct: number;
  process_count: number;
}

export interface RuleCondition {
  min_cpu_pct: number | null;
  min_memory_mb: number | null;
  duration_secs: number;
  only_when_background: boolean;
}

export interface ProcessRule {
  rule_id: string;
  rule_name: string;
  enabled: boolean;
  process_name: string;
  executable_path: string | null;
  parent_process_name: string | null;
  matching_mode: MatchingMode;
  priority: PriorityClass | null;
  cpu_sets: number[] | null;
  efficiency_mode?: boolean | null;
  memory_cleaning_enabled: boolean;
  power_plan_guid: string | null;
  restore_on_exit: boolean;
  condition: RuleCondition;
  cooldown_secs: number;
  created_at: number;
  updated_at: number;
}

export interface RuleConflict {
  rule_a_id: string;
  rule_a_name: string;
  rule_b_id: string;
  rule_b_name: string;
  reason: string;
}

export interface DynamicSchedulerSnapshot {
  enabled: boolean;
  dry_run: boolean;
  system_in_high_load: boolean;
  throttled_count: number;
  throttled_pids: number[];
  metric_healthy?: boolean;
  metric_status_detail?: string | null;
}

export interface DynamicSchedulerSettings {
  enabled: boolean;
  dry_run: boolean;
  system_cpu_high_pct: number;
  system_high_duration_secs: number;
  process_cpu_high_pct: number;
  process_high_duration_secs: number;
  system_cpu_restore_pct: number;
  restore_duration_secs: number;
  cooldown_secs: number;
  protect_foreground: boolean;
  whitelist: string[];
}

export type AutoMemoryCleanScope = 'all_user_processes' | 'allowlist_only';

export interface AutoMemoryCleanSettings {
  enabled: boolean;
  clean_scope: AutoMemoryCleanScope;
  min_working_set_mb: number;
  memory_threshold_pct: number;
  hysteresis_pct: number;
  duration_secs: number;
  interval_secs: number;
  min_available_mb: number;
  cooldown_secs: number;
  allowed_processes: string[];
  excluded_processes: string[];
}

export interface AppConfig {
  version: number;
  language: 'zh-CN' | 'en-US';
  theme: 'dark' | 'light';
  start_with_windows: boolean;
  minimize_to_tray: boolean;
  stop_service_on_exit: boolean;
  process_refresh_interval_ms: number;
  system_refresh_interval_ms: number;
  history_retention_days: number;
  log_level: string;
  rules_auto_apply: boolean;
  active_performance_mode: string;
  dynamic_scheduler: DynamicSchedulerSettings;
  auto_memory_clean: AutoMemoryCleanSettings;
  process_table: ProcessTablePreferences;
  updates: UpdateSettings;
}

export interface UpdateSettings {
  auto_check_on_startup: boolean;
  include_prereleases: boolean;
  github_repo: string;
}

export type UpdateCheckStatus = 'update_available' | 'up_to_date' | 'no_release_published';

export interface UpdateAssetInfo {
  name: string;
  download_url: string;
  size_bytes: number;
  checksum_asset_name: string | null;
  checksum_download_url: string | null;
}

export interface UpdateCheckResult {
  status: UpdateCheckStatus;
  current_version: string;
  latest_version: string | null;
  release_name: string | null;
  release_tag: string | null;
  release_notes: string | null;
  release_url: string;
  published_at: string | null;
  prerelease: boolean;
  has_prerelease_only: boolean;
  installer_asset: UpdateAssetInfo | null;
  checked_at_ms: number;
}

export interface UpdateDownloadProgress {
  asset_name: string;
  downloaded_bytes: number;
  total_bytes: number | null;
  percent: number | null;
  phase: 'downloading' | 'verifying' | 'completed' | string;
}

export type AuthenticodeStatus = 'verified' | 'unsigned' | 'invalid';

export interface UpdateDownloadResult {
  file_path: string;
  file_name: string;
  bytes_downloaded: number;
  sha256: string;
  expected_sha256: string | null;
  checksum_verified: boolean;
  authenticode_status?: AuthenticodeStatus;
  authenticode_detail?: string | null;
  detected_install_dir?: string | null;
}

export interface PerformanceProfile {
  id: string;
  name: string;
  kind: PerformanceModeKind;
  description: string;
  target_processes: string[];
  target_priority: PriorityClass | null;
  target_cpu_sets: number[] | null;
  background_throttle_processes: string[];
  power_plan_guid: string | null;
  restore_on_exit: boolean;
  auto_activate_on_process: boolean;
  enabled: boolean;
  builtin: boolean;
}

export interface PowerPlanInfo {
  guid: string;
  name: string;
  is_active: boolean;
}

export interface ServiceStatusInfo {
  connected_to_service: boolean;
  service_installed: boolean;
  service_running: boolean;
  service_version: string;
  is_elevated: boolean;
  mode: 'service' | 'local_fallback' | string;
  pipe_name: string;
  uptime_secs: number;
  active_rules_count: number;
  throttled_processes_count: number;
  dynamic_scheduler_enabled: boolean;
  dynamic_scheduler_dry_run: boolean;
  active_performance_mode: string;
  foreground_pid_synced?: boolean;
  monitor_healthy?: boolean;
  monitor_status_detail?: string | null;
}

export type ServiceControlAction =
  | 'install_and_start'
  | 'install'
  | 'start'
  | 'stop'
  | 'uninstall';

export type ServiceAccountChoice = 'local_system' | 'local_service';

export interface OperationLogEntry {
  id: number;
  timestamp_ms: number;
  category: string;
  action: string;
  target_pid: number | null;
  target_process: string | null;
  before_value: string | null;
  after_value: string | null;
  success: boolean;
  status?: OperationStatus | null;
  dry_run: boolean;
  error_message: string | null;
  actor: string;
}

/**
 * Safely deep-clones JSON-serializable DTOs including Vue 3 reactive Proxies
 * (unlike `structuredClone`, which throws `DataCloneError` on Proxy objects).
 */
export function clonePlain<T>(value: T): T {
  return JSON.parse(JSON.stringify(value)) as T;
}

/**
 * Generates an RFC-4122 v4 UUID safely across all WebView2 contexts.
 */
export function generateUuid(): string {
  if (typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function') {
    return crypto.randomUUID();
  }
  const bytes = new Uint8Array(16);
  if (typeof crypto !== 'undefined' && typeof crypto.getRandomValues === 'function') {
    crypto.getRandomValues(bytes);
  } else {
    for (let i = 0; i < 16; i++) bytes[i] = Math.floor(Math.random() * 256);
  }
  bytes[6] = (bytes[6] & 0x0f) | 0x40;
  bytes[8] = (bytes[8] & 0x3f) | 0x80;
  const hex = Array.from(bytes, (b) => b.toString(16).padStart(2, '0')).join('');
  return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`;
}

export function formatBytes(bytes: number | null | undefined): string {
  if (bytes === null || bytes === undefined || Number.isNaN(bytes)) return '-';
  const sign = bytes < 0 ? '-' : '';
  const abs = Math.abs(bytes);
  if (abs < 1024) return `${sign}${abs} B`;
  if (abs < 1024 ** 2) return `${sign}${(abs / 1024).toFixed(1)} KiB`;
  if (abs < 1024 ** 3) return `${sign}${(abs / 1024 ** 2).toFixed(1)} MiB`;
  return `${sign}${(abs / 1024 ** 3).toFixed(2)} GiB`;
}

export function formatUptime(secs: number): string {
  const days = Math.floor(secs / 86400);
  const hours = Math.floor((secs % 86400) / 3600);
  const mins = Math.floor((secs % 3600) / 60);
  const s = secs % 60;
  if (days > 0) return `${days}d ${hours}h ${mins}m`;
  if (hours > 0) return `${hours}h ${mins}m ${s}s`;
  return `${mins}m ${s}s`;
}

export function formatTimestamp(ms: number | null | undefined): string {
  if (!ms) return '-';
  return new Date(ms).toLocaleString();
}

export function formatBytesPerSec(bytes: number | null | undefined): string {
  if (bytes === null || bytes === undefined || Number.isNaN(bytes)) return '-';
  return `${formatBytes(bytes)}/s`;
}

export function formatPriority(
  p: PriorityClass | null | undefined,
  locale: 'zh-CN' | 'en-US' = 'zh-CN',
): string {
  if (locale === 'zh-CN') {
    switch (p) {
      case 'idle':
        return '空闲 (Idle)';
      case 'below_normal':
        return '低于正常';
      case 'normal':
        return '正常';
      case 'above_normal':
        return '高于正常';
      case 'high':
        return '高';
      case 'real_time':
        return '实时 (Real Time)';
      default:
        return '-';
    }
  }
  switch (p) {
    case 'idle':
      return 'Idle';
    case 'below_normal':
      return 'Below Normal';
    case 'normal':
      return 'Normal';
    case 'above_normal':
      return 'Above Normal';
    case 'high':
      return 'High';
    case 'real_time':
      return 'Real Time';
    default:
      return '-';
  }
}

/**
 * Builds a cycle-safe parent-child process tree from a flat `ProcessInfo[]` list
 * using `parent_pid -> pid` links for Naive UI tree-table rendering.
 */
export function buildProcessTree(processes: ProcessInfo[]): ProcessTreeNode[] {
  const byPid = new Map<number, ProcessTreeNode>();
  const nodes: ProcessTreeNode[] = processes.map((p) => {
    const node: ProcessTreeNode = { ...p };
    byPid.set(p.pid, node);
    return node;
  });

  const roots: ProcessTreeNode[] = [];
  for (const node of nodes) {
    const parent =
      node.parent_pid !== node.pid && node.parent_pid !== 0
        ? byPid.get(node.parent_pid)
        : undefined;

    if (!parent || wouldCreateCycle(node, parent, byPid)) {
      roots.push(node);
    } else {
      if (!parent.children) parent.children = [];
      parent.children.push(node);
    }
  }
  return roots;
}

function wouldCreateCycle(
  candidate: ProcessTreeNode,
  proposedParent: ProcessTreeNode,
  byPid: Map<number, ProcessTreeNode>,
): boolean {
  let curr: ProcessTreeNode | undefined = proposedParent;
  const visited = new Set<number>([candidate.pid]);
  let depth = 0;
  while (curr && depth < 128) {
    if (visited.has(curr.pid)) return true;
    visited.add(curr.pid);
    if (curr.parent_pid === curr.pid || curr.parent_pid === 0) break;
    curr = byPid.get(curr.parent_pid);
    depth += 1;
  }
  return false;
}
