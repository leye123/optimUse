# Changelog

All notable changes to **Rust System Optimizer** are documented in this file.

## [0.3.0] - 2027-01-02

### Security & IPC Hardening (P0)
- **Named Pipe Server DoS Protection**: Added concurrency semaphore cap (`DEFAULT_MAX_CONCURRENT_CLIENTS = 32`), idle connection timeout (`90s`), write/flush timeout (`10s`), and clean shutdown cancellation in `crates/ipc/src/server.rs`.
- **Idempotency-Aware IPC Client Retry**: Split pre-send stale keepalive errors from post-send/timeout errors in `crates/ipc/src/client.rs` so non-idempotent mutating commands (`SuspendProcess`, `TerminateProcess`, `CleanAllUserWorkingSets`) never retry after a timeout (preventing double-suspend).
- **Multi-User Isolation & `SessionChange` Integration**:
  - Upgraded `ExportDataJson` and `ClearOperationLogs` to `PermissionLevel::SystemAdministration` (elevated Administrator required).
  - Redacted cross-session `exe_path` / `username` / `user_sid` and other users' interactive operation logs when queried by non-elevated clients.
  - Wired Windows SCM `SessionChange` notifications (Lock / Logoff / Disconnect) into `ServiceRuntime::on_session_change` to immediately clear stale foreground PID cache for locked/logged-off sessions.
- **Foreground Denial Audit Deduplication & Auto-Heal**: Made trusted client path matching case-insensitive on Windows, included exact rejected client path in diagnostic errors, coalesced repeated identical `authorization_denied` SQLite audit rows per `(client_pid, command)` within `60s`, added 60s client-side backoff on `ACCESS_DENIED`, and updated both the NSIS installer and installed GUI startup to auto-heal stale `HKCU\...\Run\RustSystemOptimizer` paths.
- **Installer Authenticode Verification & De-Elevated Silent Relaunch**:
  - Added documented Win32 `WinVerifyTrust` Authenticode inspection in `updater.rs` (both after download and right before launch), rejecting and deleting corrupt/tampered/invalidly-signed files while displaying verified/unsigned status in Settings.
  - Added Explorer-token de-elevation (`GetShellWindow` + `DuplicateTokenEx` + `CreateProcessWithTokenW` via `--deelevate-relaunch`) so non-admin users performing silent in-place updates return cleanly to their standard interactive desktop token (admin sessions preserve elevation via `/KEEP_ELEVATED`).

### Reliability & Performance (P1)
- **Accurate Disk I/O Rate Calculation**: Scaled `sysinfo::Disk::usage()` byte deltas by actual monotonic elapsed time (`dt_secs`) so non-1000ms refresh intervals report exact bytes/sec.
- **Crash-Safe Rollback Persistence**: Persisted active Performance/Game Mode and Rule Windows Power Plan rollback snapshots to SQLite (`mode_rollback_state`, `rule_power_override`) only on state transitions so service crashes or upgrades cleanly restore prior power plans on exit; pruned exited processes every tick from `PerformanceModeController` and audited previously-swallowed `apply_profile` failures (`AccessDenied`, etc.) once per process instance.
- **Storage, Logging & SCM Fixes**:
  - Re-queued drained telemetry/audit rows on transient SQLite write failure with bounded caps in `HistoryBatchBuffer`.
  - Added dynamic `log_level` hot-reload (`tracing_subscriber::reload`) and automatic pruning of expired daily `.log` files by `history_retention_days`.
  - Added SCM state polling in `start_service()` / `stop_service()`, explicit `CpuAffinityMode` fallback observability + order-insensitive `cpu_sets_equal`, and confirmation + error handling on performance profile deletion.
- **Low-Footprint Optimizations**:
  - Cached immutable per-`ProcessIdentity` metadata (`exe_path`, `session_id`, token user/SID/elevation) and `SID -> AccountName` in `enumerate.rs` with per-tick exited-process pruning.
  - Skipped full `GetProcessList` IPC pulls and WebView2 event emissions while the desktop window is hidden/minimized to tray, with instant `tokio::sync::Notify` refresh upon restoring from tray.
  - Split Vite production bundle into `vendor-vue`, `vendor-echarts`, `vendor-naive-ui`, and a compact `157 kB` app chunk.

### New Capabilities & Engineering (P2)
- **Windows 10/11 EcoQoS Efficiency Mode**: Implemented documented `GetProcessInformation` / `SetProcessInformation(ProcessPowerThrottling)` across platform, `ProcessManager` (with rollback), SQLite Schema v4 (`process_rules.efficiency_mode`), `RuleEngine`, IPC, Processes right-click menu + `EcoQoS` badge, and Rule Editor.
- **Documented Public PDH Standby Memory Monitoring**: Added language-independent English PDH performance counter reader (`\Memory\Standby Cache Core/Normal/Reserve Bytes`, `Modified Page List Bytes`, `Free & Zero Page List Bytes`) without touching undocumented native APIs, surfaced on the Memory Management dashboard.
- **Memory Cleaning Effectiveness (15s Rebound Tracker)**: Automatically evaluates working-set rebound 15 seconds (monotonic) after `EmptyWorkingSet` using already-sampled process data and classifies outcomes (`Effective`, `PartialRebound`, `HighRebound`, `ProcessExited`).
- **Manual Clear Operation Logs & Version Skew Detection**: Added Admin-authorized `ClearOperationLogs` (clear all or currently filtered category) with confirmation dialog and inline failure/denial error details in `LogsView.vue`, plus automatic GUI/Service version mismatch banner & friendly `UnsupportedOperation` IPC error translation when a newer GUI connects to an older service.
- **Rules & Profiles Bundle Import/Export + Process Tree View**: Added validated selective JSON export/import of process rules, Watchdogs, and performance profiles, plus a cycle-safe Flat / Process Tree view toggle in `ProcessesView.vue`.
- **Engineering & CI E2E**: Added global `install_panic_hook` writing panics + backtraces to daily logs, 25-cycle Windows handle-leak soak test, `buildProcessTree` Vitest suite, and automated GitHub Actions `installer-e2e` job testing NSIS build → `/S` silent install → service running check → `/S` silent upgrade → `/S` silent uninstall.

## [0.2.1] - 2026-12-30

### Memory Management Improvements
- **Auto Memory Cleaning defaults to Bulk User Process Cleaning (`AutoMemoryCleanScope::AllUserProcesses`)**:
  - Automatic memory cleaning no longer requires manually adding every application to an allowlist before taking effect.
  - Added selectable cleaning scope in the Memory Management page: **Bulk Clean User Process Working Sets (Default)** and **Allowlist Processes Only**, plus a configurable **Min Working Set (MiB)** threshold (default `16 MiB`).
  - Strictly preserves all safety boundaries under bulk auto-cleaning: always skips Windows critical/protected processes, Session 0 Windows services, self, user-excluded processes, and processes within cooldown.

## [0.2.0] - 2026-12-30

### Security (P0 Hardening)
- **Per-command IPC authorization (`PermissionLevel`)**: Implemented `apps/service/src/runtime/authorization.rs` enforcing strict privilege separation between the `LocalSystem` Windows Service and interactive Named Pipe clients:
  - Added canonical Windows User SID (`ConvertSidToStringSidW` + RAII `LocalAllocGuard`) and Session ID (`ProcessIdToSessionId`) collection to both `ProcessInfo` and `ClientIdentity`.
  - Standard (non-elevated) interactive users may perform read-only queries and manage **only** same-SID, same-session, verified non-elevated (`is_elevated == Some(false)`) processes; bulk working set cleaning is strictly filtered to the same scope.
  - Global rules, Watchdog rules, performance profiles/modes, Windows power plan changes, global service configuration, database purges, `RealTime` priority, and any elevated/cross-user/Session-0 process actions strictly require an elevated Administrator client (`client.is_elevated == true`).
  - All denied IPC requests are logged and persisted in SQLite `operation_logs` (`category = "ipc"`, `action = "authorization_denied"`, `status = "access_denied"`).
- **Hardened `ReportForegroundPid` validation**: Added `apps/service/src/runtime/foreground.rs` verifying trusted `SystemOptimizer.exe` client origin, rejecting Session 0 and PID 0/4, confirming the target PID exists in the client's exact Windows session before rate-limiting (`150ms`), and expiring reports via monotonic `std::time::Instant` (`6s` TTL).
- **Desktop GUI elevation UX**: Fixed the top-bar elevation badge to reflect the interactive GUI client's real privilege level, added local persistence for per-user UI preferences (theme, language, table layout, update settings) when non-elevated, and added a one-click **Relaunch as Admin (UAC)** button (`ShellExecuteExW("runas")` with `--wait-prev` single-instance handoff).
- **Silent in-place online updates**: Fixed 64-bit `InstallLocation` detection in NSIS `.onInit` (`SetRegView 64`), added automatic 7.5s file-unlock waiting and optional-component preservation during silent upgrades, added `/RELAUNCH` post-install GUI restart, and updated the desktop updater to launch verified `.exe` installers with `/S /RELAUNCH /D=<install_dir>` by default (with an optional Interactive Wizard mode).

### Reliability & Correctness (P1)
- **Strict monotonic clock separation**: Introduced `MonotonicClock` (`crates/common/src/clock.rs`) and migrated all elapsed duration, CPU delta sampling (`ProcessCpuTracker`), dynamic CPU scheduling (`DynamicCpuScheduler`), Watchdog duration/cooldown (`WatchdogEvaluator`), automatic memory cleaning (`AutoMemoryCleaner`), rule cooldowns (`RuleEngine`), and foreground PID TTL logic off system UTC wall-clock time so NTP/system clock jumps never distort telemetry or scheduling.
- **Accurate thread-level `Suspend` / `Resume` results**: Added `OperationStatus` and `ThreadOperationResult` (`total_threads`, `succeeded`, `failed`, `skipped`, `complete`, `error_summary`). Partial thread failures are surfaced as `PartialSuccess` instead of silent success, `ResumeThread` returning `0` is recorded as `skipped` (already running), and SQLite Schema v3 migration persists operation `status`.
- **Explicit telemetry health (`MetricStatus<T>`)**: Added `MetricStatus<T>` (`Valid`, `Unavailable`, `Stale`, `Error`) to `SystemMonitor::cpu_metric_status()`. When system CPU metrics are missing or stale, `DynamicCpuScheduler` pauses scheduling decisions instead of treating unknown load as `0%` idle, logs degradation/recovery transitions, and surfaces health status in the UI.

### Engineering & CI
- **Modularized Service Runtime**: Refactored the monolithic 1,005-line `apps/service/src/runtime.rs` into focused submodules (`mod.rs`, `authorization.rs`, `foreground.rs`, `loops.rs`, `dispatcher.rs`, `tests.rs`).
- **Frontend unit tests**: Added Vitest (`npm run test`) covering Vue 3 reactive Proxy `clonePlain`, UUID v4 generation, formatters, and exact 1:1 `zh-CN` ↔ `en-US` i18n key parity.
- **Windows GitHub Actions CI**: Added `.github/workflows/ci.yml` running on `windows-latest` (`typecheck`, `vitest`, Vite build, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, and Windows x64 Release build).
- Resolved all Rust 2024 Clippy warnings across all 11 crates (`0 warnings` under `-D warnings`).

## [0.1.0] - 2026-12-30

### Initial Release
- Complete Cargo Workspace (9 core crates + `SystemOptimizer.exe` Tauri 2 / Vue 3 GUI + `SystemOptimizerService.exe` Windows SCM background service).
- Native Win32 process monitoring (`ProcessIdentity(pid, creation_time_100ns)`), priority management with read-back verification, >64-core CPU Sets with Intel hybrid P-Core/E-Core classification, and one-click rollback.
- Independent ProBalance-inspired `DynamicCpuScheduler` (default Dry Run), persistent automation rules with conflict detection, Watchdog threshold alerts/actions, and Performance/Game modes with Windows Power Plan switching.
- Transparent working set memory management (`EmptyWorkingSet` single & bulk non-protected user clean, conservative hysteresis auto-cleaning), dynamic RAM% system tray icon & quick menu, SQLite WAL persistence with batched writes and CSV/JSON export.
- Opt-in GitHub Releases online updater (Windows Schannel HTTPS + trusted host allowlist + streaming SHA-256 verification), MIT License, and NSIS 3 Windows x64 Setup installer & uninstaller.
