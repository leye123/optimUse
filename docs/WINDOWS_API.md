# Windows API 实现与权限说明

本文档记录 `crates/windows-platform`、`crates/ipc`、`apps/service` 与 `apps/desktop` 所调用的全部 Windows 原生 API、适用系统版本、权限要求、失败处理及降级策略。

所有内核对象均由 RAII 守卫（`OwnedHandle` / `LocalAllocGuard` / `OwnedHkey`）管理，杜绝句柄与内存泄漏；本软件**不调用** `NtSetSystemInformation`、`NtSuspendProcess` 等未公开 Native API，**不绕过** PPL / 安全软件 / 反作弊保护。

---

## 1. 进程枚举与信息查询

| Win32 API | 用途 | 所需权限 | 系统版本 | 失败情况与处理 |
| --- | --- | --- | --- | --- |
| `CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)` + `Process32FirstW` / `Process32NextW` | 枚举当前所有进程（PID、父 PID、线程数、映像名） | 普通用户即可 | Windows XP+ | 快照句柄由 `OwnedHandle` 自动关闭 |
| `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)` | 以最小只读权限打开进程句柄 | 同会话普通进程无需管理员；高权限/PPL 进程可能返回 `ERROR_ACCESS_DENIED (5)` | Windows Vista+ | 返回 `AccessDenied` 时标记 `access_limited = true`，**绝不中断**整个枚举循环；句柄在本进程查询完成后立即释放 |
| `GetProcessTimes` | 获取进程创建时间（与 PID 共同构成 `ProcessIdentity`）及内核/用户 CPU 时间 | `PROCESS_QUERY_LIMITED_INFORMATION` | Windows Vista+ | 用于防止 PID 重用导致的错误操作与 CPU 尖峰 |
| `QueryFullProcessImageNameW` | 获取完整可执行文件路径 | `PROCESS_QUERY_LIMITED_INFORMATION` | Windows Vista+ | 先使用 512 WCHAR 缓冲，失败自动扩展至 4096 WCHAR 支持长路径 |
| `GetProcessMemoryInfo` (`PROCESS_MEMORY_COUNTERS_EX`) | 读取 `WorkingSetSize`、`PeakWorkingSetSize`、`PagefileUsage`、`PrivateUsage` | `PROCESS_QUERY_LIMITED_INFORMATION` | Windows Vista+ | 严格区分 Working Set 与 Private Bytes |
| `GetProcessHandleCount` | 获取进程当前句柄数 | `PROCESS_QUERY_LIMITED_INFORMATION` | Windows XP+ | 访问受限时优雅返回 0 |
| `GetPriorityClass` | 读取当前进程优先级类 | `PROCESS_QUERY_LIMITED_INFORMATION` | Windows Vista+ | 0 表示查询失败，映射为 `None` |
| `IsProcessCritical` | 判断进程是否为 Windows 关键进程 | `PROCESS_QUERY_LIMITED_INFORMATION` | Windows 8.1+ | 若为 `true`，保护策略禁止一切终止与自动化修改 |
| `OpenProcessToken(TOKEN_QUERY)` + `GetTokenInformation(TokenElevation, TokenUser)` + `LookupAccountSidW` | 获取进程提权状态与 `DOMAIN\User` 账户名 | 对高权限进程需管理员/服务权限 | Windows Vista+ | 权限不足时返回 `(None, None)`，不阻断监控 |

---

## 2. 进程优先级、CPU Sets 与控制

| Win32 API | 用途 | 所需权限 | 系统版本 | 失败与降级策略 |
| --- | --- | --- | --- | --- |
| `SetPriorityClass` + `GetPriorityClass` | 修改进程优先级并立即回读系统真实状态 | `PROCESS_SET_INFORMATION \| PROCESS_QUERY_LIMITED_INFORMATION`；设为 `REALTIME` 还需 `SeIncreaseBasePriorityPrivilege` | Windows Vista+ | 若权限不足无法设 `RealTime`，Windows 会静默降为 `High`，回读逻辑确保 UI 与日志展示真实状态；PID 经 `creation_time_100ns` 校验 |
| `GetSystemCpuSetInformation` | 查询全系统 CPU Sets、处理器组（支持 >64 逻辑 CPU）及 `EfficiencyClass`（P-Core / E-Core） | 普通用户即可 | Windows 10 (1607+) | 若返回不支持，标记 `cpu_sets_supported = false` 并优雅降级至传统亲和性展示 |
| `GetProcessDefaultCpuSets` / `SetProcessDefaultCpuSets` | 读取与设置跨处理器组 CPU Sets（传空切片恢复默认） | `PROCESS_SET_LIMITED_INFORMATION \| PROCESS_QUERY_LIMITED_INFORMATION` | Windows 10 (1607+) | 失败且所选核心均位于 Group 0 (<64 核) 时自动降级到 `SetProcessAffinityMask`；操作后强制回读确认 |
| `GetProcessAffinityMask` / `SetProcessAffinityMask` | 单处理器组（<=64 核）传统兼容回退 | `PROCESS_SET_INFORMATION` | Windows XP+ | 不假设全系统仅有一个处理器组，跨组时拒绝静默截断 |
| `TerminateProcess` | 终止经二次确认的非关键进程 | `PROCESS_TERMINATE \| PROCESS_QUERY_LIMITED_INFORMATION` | Windows XP+ | 严格阻断系统关键进程、安全软件与自身服务 |
| `CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD)` + `OpenThread(THREAD_SUSPEND_RESUME)` + `SuspendThread` / `ResumeThread` | 使用公开线程 API 暂停/恢复非关键进程 | `THREAD_SUSPEND_RESUME` | Windows XP+ | 仅对允许访问的目标生效，不调用未公开 `NtSuspendProcess` |
| `ShellExecuteW("open", "explorer.exe", "/select,...")` | 在桌面会话中打开进程所在目录 | 交互式桌面会话 | Windows XP+ | 仅由 GUI 进程执行，校验文件存在且不含非法字符 |
| `GetForegroundWindow` + `GetWindowThreadProcessId` | 识别当前前台窗口所属 PID（供动态调度保护前台应用） | 交互式桌面会话 | Windows XP+ | 在 Session 0 服务中安全返回 `None`，不会崩溃 |

---

## 3. 内存管理 API

| Win32 API | 用途 | 所需权限 | 系统版本 | 失败与注意事项 |
| --- | --- | --- | --- | --- |
| `GlobalMemoryStatusEx` | 查询总物理内存、可用物理内存、内存负载百分比与页面文件总量 | 普通用户即可 | Windows XP+ | 返回准确物理内存与 Pagefile 指标 |
| `GetPerformanceInfo` | 查询 `CommitTotal`、`CommitLimit`、`CommitPeak`、`SystemCache`、`KernelPaged`、`KernelNonpaged`、`PageSize` | 普通用户即可 | Windows XP+ | 严格以 `PageSize` 换算字节；未公开 Standby List 在 v1 中保持 `None` |
| `K32EmptyWorkingSet` (`EmptyWorkingSet`) | 清理指定进程的工作集页面 | `PROCESS_QUERY_LIMITED_INFORMATION \| PROCESS_SET_QUOTA` | Windows 7+ | 清理前后均调用 `GetProcessMemoryInfo` 实测变化，并附带清晰说明：清理工作集不等于修复内存泄漏 |

---

## 4. 电源计划、服务、IPC 与开机启动

| Win32 API | 用途 | 所需权限 | 系统版本 | 失败与注意事项 |
| --- | --- | --- | --- | --- |
| `PowerEnumerate` / `PowerGetActiveScheme` / `PowerReadFriendlyName` / `PowerSetActiveScheme` | 枚举与切换 Windows 电源计划（纯公开 Power API） | 读取无需提权；切换计划需足够权限或后台服务 | Windows Vista+ | `PowerGetActiveScheme` 返回指针由 `LocalAllocGuard` 调用 `LocalFree` 释放 |
| `GetTickCount64` | 获取系统运行时间 | 普通用户即可 | Windows Vista+ | 单调递增无 49.7 天溢出问题 |
| `ConvertStringSecurityDescriptorToSecurityDescriptorW` + `CreateNamedPipeW` (`PIPE_REJECT_REMOTE_CLIENTS`) + `GetNamedPipeClientProcessId` + `ProcessIdToSessionId` | 安全 Named Pipe 权限控制与客户端身份验证 | 服务或本地进程 | Windows Vista+ | SDDL 仅允许 `SY`/`BA`/`IU`，杜绝远程网络客户端 |
| `RegOpenKeyExW` / `RegSetValueExW` / `RegDeleteValueW` (`HKCU\...\Run`) | 当前用户开机自启 GUI | 普通用户即可 | Windows XP+ | 仅修改 `HKCU` 自身键值，不触碰系统关键策略 |
| Windows SCM (`windows-service`) | 后台服务安装、卸载、启停、故障重启策略与 `SessionChange` 监听 | 安装/卸载/启停需管理员；查询状态无需管理员 | Windows Vista+ | 配置 5s/15s/30s 自动故障重启策略 |
