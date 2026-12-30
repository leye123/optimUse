# Rust System Optimizer

一款基于 **Rust + Win32 原生 API + Tauri 2 + Vue 3 + TypeScript** 开发的 Windows 10 / 11 x64 系统资源管理与性能优化软件。

本项目借鉴了 Process Lasso（进程优先级、CPU Sets 调度、自动化规则、动态 CPU 负载均衡、性能模式）与 Mem Reduct（系统/进程内存监控、工作集清理与自动策略）的公开功能定位，全部算法、系统封装、通信协议与图形界面均为独立从零实现。

---

## 核心特性

- **100% 原生 Rust Win32 系统控制**：不依赖 Python / C# / Node.js / PowerShell / `taskkill` / `wmic`，不引入非必要内核驱动。
- **双可执行架构（GUI + Windows Service）**：
  - `SystemOptimizer.exe`：基于 Tauri 2 + Vue 3 + Naive UI + ECharts 的现代桌面客户端，支持系统托盘与后台最小化。
  - `SystemOptimizerService.exe`：基于 `windows-service` 的独立 Windows 后台服务，支持 GUI 退出后持续执行规则与动态调度；未安装服务时 GUI 会自动降级至用户态本地独立模式运行。
- **安全版本化 Named Pipe IPC**：受保护的 SDDL DACL + 内核级 `PIPE_REJECT_REMOTE_CLIENTS` + 客户端 PID/Token 身份校验 + 严格白名单命令枚举 + 4 MiB 帧长限制 + 请求 UUID 与超时重连。
- **进程管理与多核 CPU Sets**：基于 `ProcessIdentity(pid, creation_time_100ns)` 彻底规避 PID 重用；支持 `SetPriorityClass` 写后回读确认、`GetSystemCpuSetInformation` / `SetProcessDefaultCpuSets`（支持 >64 逻辑处理器与 Intel 混合架构 P-Core/E-Core 识别）以及一键恢复原始配置。
- **独立动态 CPU 调度器（类 ProBalance）**：完整状态机（`Normal -> CandidateObserved -> Throttled -> Cooldown`），支持系统负载与恢复迟滞、前台窗口保护、白名单、冷却时间，**默认开启 Dry Run 预览模式**。
- **透明安全的内存管理**：严格区分 Physical、Working Set、Private Bytes、Commit、Pagefile、System Cache 与 Kernel Pool；第一版仅使用公开 API（`GlobalMemoryStatusEx`、`GetPerformanceInfo`、`GetProcessMemoryInfo`、`EmptyWorkingSet`），拒绝使用未公开 Native API 修改全局页面列表；自动清理默认关闭且仅作用于用户明确允许的非系统进程。
- **SQLite 持久化与批量写入**：版本化表迁移、异步批量事务写入（避免每秒高频单条提交）、自动过期数据清理与 JSON 导出。

---

## 目录结构

```text
.
├── Cargo.toml                      # Cargo Workspace 清单
├── apps/
│   ├── desktop/src-tauri/          # Tauri 2 桌面应用后端 (SystemOptimizer.exe)
│   └── service/                    # Windows 后台服务 (SystemOptimizerService.exe)
├── crates/
│   ├── common/                     # 统一错误类型、AppConfig、路径、日志轮转、关键进程保护名单
│   ├── core/                       # 领域模型、平台抽象 Trait、规则匹配与冲突检测、动态调度状态机
│   ├── windows-platform/           # 原生 Win32 API 封装与 RAII OwnedHandle
│   ├── process-manager/            # 进程监控、多核 CPU % 差值计算、差量更新、回滚记录
│   ├── memory-manager/             # 系统/进程内存监控、EmptyWorkingSet 与迟滞自动清理
│   ├── system-monitor/             # 统一 SystemSnapshot 采集器
│   ├── rule-engine/                # 进程自动化规则执行器与性能/游戏模式控制器
│   ├── storage/                    # SQLite (rusqlite bundled) 迁移、仓储与批量写入缓冲
│   └── ipc/                        # 安全 Named Pipe 协议、SDDL 构造、服务端与重连客户端
├── frontend/                       # Vue 3 + TypeScript + Vite + Pinia + Naive UI + ECharts
├── resources/icons/                # 应用图标资源
├── installer/                      # PowerShell 安装/卸载脚本、服务批处理与 Inno Setup 脚本
└── docs/                           # 架构设计、Win32 API 实现说明与用户手册
```

---

## 环境配置

### 1. 操作系统与系统依赖

- Windows 10 (1809+) 或 Windows 11 x64
- Microsoft Edge WebView2 Runtime（Windows 11 默认自带；Windows 10 可从微软官网安装）
- Visual Studio Build Tools 2019 / 2022（勾选 **C++ 桌面开发** 与 **Windows 10/11 SDK**）

### 2. Rust 工具链安装

通过 [rustup](https://rustup.rs/) 安装 Rust Stable（推荐 MSVC 工具链 `x86_64-pc-windows-msvc`，Rust >= 1.88）：

```powershell
rustup toolchain install stable-x86_64-pc-windows-msvc
rustup default stable-x86_64-pc-windows-msvc
rustc --version
cargo --version
```

### 3. Node.js 环境

安装 Node.js LTS（>= 20.x）：

```powershell
node --version
npm --version
```

---

## 项目初始化与编译

### 1. 安装前端依赖并构建前端资源

```powershell
cd frontend
npm install
npm run build
cd ..
```

> 说明：`apps/desktop/src-tauri/tauri.conf.json` 的 `frontendDist` 指向 `frontend/dist`，因此首次执行 `cargo build` 前需先构建一次 `frontend/dist`。

### 2. Debug 编译

```powershell
cargo build --workspace
```

### 3. Release 编译

```powershell
cd frontend
npm run build
cd ..
cargo build --release --workspace
```

编译产物位于 `target\release\`：
- `target\release\SystemOptimizer.exe`（桌面 GUI）
- `target\release\SystemOptimizerService.exe`（Windows 后台服务）

### 构建 Windows x64 图形安装向导（推荐，含 GUI + 后台服务安装与卸载）

```powershell
# 一键打包（如尚未编译 Release，可追加 -RebuildBinaries 参数）
powershell -ExecutionPolicy Bypass -File .\installer\build-installer.ps1
```

生成的独立安装包位于 `target\installer\RustSystemOptimizer-0.1.0-x64-Setup.exe`（附 `.sha256` 校验文件），支持：
- 中/英文双语向导、自定义安装目录、开始菜单与桌面快捷方式；
- 可选自动注册并启动 `RustSystemOptimizerService` 后台服务（覆盖升级时自动安全停止旧服务并迁移配置）；
- 注册至 Windows「设置 → 应用」列表，支持完整一键卸载并可选择是否保留或清除规则/历史数据库；
- 支持企业静默安装与卸载（`/S`）。

也可使用 Inno Setup 6 编译备选脚本：

```powershell
iscc installer\SystemOptimizer.iss
```

---

## 运行桌面应用与后台服务

### 开发模式运行桌面应用（前端热更新 + Rust 调试）

```powershell
cd frontend
npx tauri dev --no-default-features --config ../apps/desktop/src-tauri/tauri.conf.json
```

> 说明：`apps/desktop/src-tauri/Cargo.toml` 默认启用 `custom-protocol`（直接内嵌 `frontend/dist`，使 `cargo build --release --workspace` 生成的 `SystemOptimizer.exe` 可直接双击或命令行运行）。使用 Vite 热更新开发服务器时加上 `--no-default-features` 即可连接 `http://127.0.0.1:1420`。

### 直接运行编译好的桌面应用

```powershell
.\target\release\SystemOptimizer.exe
```

### 控制台调试运行后台服务（无需注册 SCM）

```powershell
.\target\release\SystemOptimizerService.exe run-console
```

### 安装 Windows 后台服务（需管理员权限 PowerShell）

```powershell
# 方式 1：使用内置 SCM 命令安装并启动
.\target\release\SystemOptimizerService.exe install --account local-system
.\target\release\SystemOptimizerService.exe start
.\target\release\SystemOptimizerService.exe status

# 如需以最小权限 LocalService 账户安装（仅限普通用户进程监控，无法调整高权限/跨会话进程）：
.\target\release\SystemOptimizerService.exe install --account local-service

# 方式 2：使用完整安装脚本（安装程序文件、迁移配置、注册服务并创建开始菜单快捷方式）
powershell -ExecutionPolicy Bypass -File .\installer\install.ps1
```

### 卸载 Windows 后台服务（需管理员权限 PowerShell）

```powershell
# 仅卸载服务
.\target\release\SystemOptimizerService.exe uninstall

# 完整卸载程序与服务（保留配置与数据库；加 -PurgeData 可一并清理数据）
powershell -ExecutionPolicy Bypass -File .\installer\uninstall.ps1
```

---

## 运行测试

运行全部单元测试与真实 Windows API / Named Pipe / 服务端到端集成测试：

```powershell
cargo test --workspace
```

前端 TypeScript 类型检查与构建验证：

```powershell
cd frontend
npm run typecheck
npm run build
```

---

## 常见错误排查

1. **`cargo` 报错 `Could not connect to server over proxy 127.0.0.1`**
   - 检查 `~/.gitconfig` 中是否残留失效的 `http.proxy` / `https.proxy` 设置，或在当前终端设置 `$env:NO_PROXY = '*'` 后重试。
2. **修改高权限或系统进程返回 `ACCESS_DENIED`**
   - 普通用户权限无法修改管理员进程、系统服务或受 Windows 保护的 PPL（Protected Process Light）进程。本软件不会尝试绕过 Windows 进程保护或反作弊机制；如需管理普通提权进程，请安装并启动后台 Windows Service。
3. **设置 `Real Time` 优先级被 Windows 降级为 `High`**
   - 若当前账户缺少 `SeIncreaseBasePriorityPrivilege`，Windows 内核会自动将 `REALTIME_PRIORITY_CLASS` 降级为 `HIGH_PRIORITY_CLASS`。软件会在修改后回读真实优先级并如实显示。
4. **GUI 顶部显示“本地独立模式 (Standalone Local Mode)”**
   - 表示后台服务尚未安装或未启动，GUI 自动以本地用户态引擎运行。安装并启动 `SystemOptimizerService.exe` 后点击顶部“重连服务”即可无缝切换至服务模式。
5. **编译 `rusqlite` 提示找不到 C 编译器**
   - 请确认已安装 Visual Studio Build Tools（含 MSVC C++ 工具集与 Windows SDK），并在能够找到 `cl.exe` 的环境下执行 `cargo build`。

---

## 深入文档

- [架构设计文档](docs/ARCHITECTURE.md)
- [Windows API 实现与权限说明](docs/WINDOWS_API.md)
- [用户操作手册](docs/USER_MANUAL.md)
