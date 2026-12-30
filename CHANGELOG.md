# Changelog

All notable changes to **Rust System Optimizer** are documented in this file.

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
