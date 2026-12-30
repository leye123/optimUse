# Rust System Optimizer — 架构设计文档

## 1. 总体分层架构

本项目采用严格解耦的 Cargo Workspace 分层架构，确保核心系统逻辑与桌面 UI 完全独立，支持无头 Windows 服务持续运行与基于 Trait Mock 的高覆盖单元测试：

```text
+-------------------------------------------------------------------------+
|                    Vue 3 + TypeScript + Naive UI + ECharts              |
|          (Dashboard / Processes / Memory / Rules / Perf / Logs / Settings)
+------------------------------------+------------------------------------+
                                     | Tauri Commands + Incremental Events
+------------------------------------v------------------------------------+
|                 apps/desktop (SystemOptimizer.exe)                      |
|   AppState: [IpcClient -> Named Pipe]  ||  [LocalEngine Fallback]       |
|   System Tray + Close-to-Tray + HKCU Autostart + Delta Event Emitter    |
+------------------------------------+------------------------------------+
                                     | Secured Windows Named Pipe
                                     | \\.\pipe\RustSystemOptimizer_v1
                                     | (SDDL DACL + Reject Remote + PID/SID)
+------------------------------------v------------------------------------+
|                 apps/service (SystemOptimizerService.exe)               |
|   Windows SCM Dispatcher + SessionChange Handler + ServiceRuntime       |
+----+--------------+---------------+----------------+---------------+----+
     |              |               |                |               |
     v              v               v                v               v
+----------+  +-----------+   +-----------+   +------------+   +-----------+
| system-  |  | process-  |   | memory-   |   | rule-      |   | storage   |
| monitor  |  | manager   |   | manager   |   | engine     |   | (SQLite)  |
+----+-----+  +-----+-----+   +-----+-----+   +------+-----+   +-----------+
     |              |               |                |
     +--------------+---------------+----------------+
                                    |
                          +---------v----------+
                          |   crates/core      |  (Models, Traits, Pure Rule Matcher,
                          |                    |   DynamicCpuScheduler State Machine)
                          +---------+----------+
                                    |
                          +---------v----------+
                          | windows-platform   |  (Safe Win32 API Wrappers + RAII OwnedHandle)
                          +--------------------+
                                    |
                          +---------v----------+
                          |   crates/common    |  (Errors, AppConfig, Paths, Logging, Protection)
                          +--------------------+
```

---

## 2. 模块边界与职责

| Crate / App | 职责 | 关键不变量 |
| --- | --- | --- |
| `optimizer-common` | 错误码、配置持久化与归一化、路径解析、按天轮转日志、系统关键进程保护名单 | 永不对内核/安全/自身进程放行终止或自动降级 |
| `optimizer-core` | 全部领域模型、4 个平台抽象 Trait、纯规则匹配/冲突检测、动态 CPU 调度状态机 | 零 Win32 依赖、100% 可确定性单测 |
| `optimizer-windows` | 原生 Win32 API 封装与 RAII `OwnedHandle` / `LocalAllocGuard` | 所有 `HANDLE` 即用即关，每个 `unsafe` 带安全说明 |
| `optimizer-process` | 进程列表维护、多核 CPU % 差值追踪、`ProcessDeltaUpdate`、操作回滚记录 | 以 `(PID, creation_time_100ns)` 为键防 PID 重用 |
| `optimizer-memory` | 系统/进程内存统计、带前后实测的 `EmptyWorkingSet`、迟滞自动清理策略 | 自动清理默认 OFF，仅允许白名单非系统进程 |
| `optimizer-monitor` | 独立于进程表的系统快照采集器（CPU、每核频率、内存、磁盘、历史环形缓冲） | 复用 `sysinfo::System`/`Disks` 实例避免重复分配 |
| `optimizer-rules` | 持久化规则执行、进程重启自动重应用、规则禁用时条件还原、性能/游戏模式控制器 | 幂等执行；仅当系统值仍等于本软件所设值时才还原 |
| `optimizer-storage` | SQLite (`rusqlite` bundled + WAL)、版本化迁移、批量事务缓冲、过期清理与导出 | `HistoryBatchBuffer` 聚合提交，避免每秒写事务风暴 |
| `optimizer-ipc` | 版本化帧协议、保护性 SDDL、客户端 PID/Token 验证、异步服务端与重连客户端 | 禁止任意 Win32 或 Shell 命令，硬限制 4 MiB 帧长 |
| `apps/service` | `SystemOptimizerService.exe`：SCM 安装/卸载/启停/故障恢复、控制台调试模式、会话事件 | 遵循最小权限原则，可选择 `LocalSystem` 或 `LocalService` |
| `apps/desktop` | `SystemOptimizer.exe`：Tauri 2 GUI、系统托盘、服务 IPC 客户端与用户态本地降级 | 前端完全通过 Tauri Commands 访问后端，不直接碰 OS |

---

## 3. IPC 协议与安全模型

### 3.1 传输与帧格式

- 传输介质：Windows Named Pipe `\\.\pipe\RustSystemOptimizer_v1`
- 帧格式：`[4 字节小端 u32 长度][UTF-8 JSON 载荷]`，最大单帧限制 `4 MiB`（`MAX_IPC_MESSAGE_BYTES`）。
- 协议版本：`version = 1`（版本不匹配直接返回 `PROTOCOL_VERSION_MISMATCH`）。

### 3.2 严格访问控制

1. **受保护 SDDL DACL**：
   `D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGW;;;IU)`
   - 仅允许 `LocalSystem (SY)`、`Administrators (BA)` 与本机交互式登录用户 `Interactive Users (IU)`。
   - 显式拒绝 `Everyone`、`Anonymous`、`Network`。
2. **禁止远程客户端**：服务端创建管道时开启 `PIPE_REJECT_REMOTE_CLIENTS`。
3. **连接级客户端身份校验**：每次建立连接后通过 `GetNamedPipeClientProcessId` -> `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION)` -> `OpenProcessToken` / `GetTokenInformation` + `LookupAccountSidW` + `ProcessIdToSessionId` 解析客户端 PID、会话 ID、Windows 用户名、镜像路径与提权状态，写入审计日志。
4. **严格命令白名单**：仅接受强类型枚举 `IpcCommand`，不存在任何通用命令执行接口。

---

## 4. 独立动态 CPU 调度状态机（`DynamicCpuScheduler`）

```text
System Load Hysteresis:
  system_cpu >= system_cpu_high_pct (持续 >= system_high_duration_secs)  ==> system_in_high_load = true
  system_cpu <= system_cpu_restore_pct (持续 >= restore_duration_secs)   ==> system_in_high_load = false

Per-Process State Machine (Keyed by ProcessIdentity):
  [Normal]
     |  (system_in_high_load && proc_cpu >= process_cpu_high_pct
     |   && !foreground && !whitelisted && !protected && !self)
     v
  [CandidateObserved { since_ms }]
     |  (持续 >= process_high_duration_secs)
     v
  [Throttled { original_priority, applied_priority, dry_run }]
     |  (system_in_high_load == false OR became foreground OR whitelisted OR disabled)
     |  -> 仅在 current_priority == applied_priority（或 dry_run）时恢复 original_priority
     v
  [Cooldown { until_ms = now + cooldown_secs }]
     |  (now >= until_ms)
     v
  [Normal]
```

防抖与安全保证：
- 仅执行保守单级降权（`Normal -> BelowNormal`），绝不无限降级至 `Idle`。
- **默认开启 `dry_run = true`**，仅记录日志不修改真实进程优先级，直至用户确认后手动关闭 Dry Run。

---

## 5. 数据持久化与批量写入（SQLite）

SQLite 运行于 `WAL` 模式（`synchronous = NORMAL`, `busy_timeout = 5000ms`），通过 `schema_migrations` 管理演进。
主数据表包括：
- `process_rules`：进程自动化规则
- `process_history`：高活跃进程采样历史
- `memory_history`：系统内存趋势历史
- `system_history`：CPU/内存/磁盘/进程数趋势历史
- `operation_logs`：全量操作与自动化审计日志
- `app_settings`：程序配置（与 `config.json` 原子同步）
- `performance_profiles`：内置与自定义性能模式配置
- `saved_process_states`：进程原始属性快照（用于重启恢复与一键回滚）

监控循环不会每秒执行单行写事务，而是将样本写入内存 `HistoryBatchBuffer`，每 10 个周期或达到缓冲阈值时在单个 SQLite 事务中批量提交，并在服务/应用退出时强制 `flush`。
