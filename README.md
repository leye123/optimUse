# Rust System Optimizer

[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![Platform: Windows x64](https://img.shields.io/badge/Platform-Windows%2010%20%2F%2011%20x64-0078D6.svg)](https://github.com/leye123/optimUse)
[![Windows CI](https://github.com/leye123/optimUse/actions/workflows/ci.yml/badge.svg)](https://github.com/leye123/optimUse/actions/workflows/ci.yml)

一款基于 **Rust + Win32 原生 API + Tauri 2 + Vue 3 + TypeScript** 开发的 Windows 10 / 11 x64 系统资源管理与性能优化软件。

本项目参考了 [Process Lasso](https://bitsum.com/processlasso/)（进程优先级、CPU Sets 调度、自动化规则、动态 CPU 负载均衡、性能模式）与 [Mem Reduct](https://github.com/henrypp/memreduct)（系统/进程内存监控、工作集清理、托盘内存状态指示与自动策略）的公开功能定位与交互思路，全部算法、系统封装、通信协议与图形界面均为独立从零实现，并基于 **MIT 协议** 开源。

---

## 核心特性

- **100% 原生 Rust Win32 系统控制**：不依赖 Python / C# / Node.js / PowerShell / `taskkill` / `wmic`，不引入非必要内核驱动。
- **双可执行架构（GUI + Windows Service）**：
  - `SystemOptimizer.exe`：基于 Tauri 2 + Vue 3 + Naive UI + ECharts 的现代桌面客户端，支持系统托盘与后台最小化。
  - `SystemOptimizerService.exe`：基于 `windows-service` 的独立 Windows 后台服务，支持 GUI 退出后持续执行规则与动态调度；未安装服务时 GUI 会自动降级至用户态本地独立模式运行。
- **安全版本化 Named Pipe IPC 与逐命令权限隔离**：受保护 SDDL DACL + 内核级 `PIPE_REJECT_REMOTE_CLIENTS` + 并发连接限流与空闲/写超时 + 客户端 PID/Session/Windows SID/提权校验 + `PermissionLevel` 命令级授权（多用户跨会话脱敏，非幂等写命令防超时重发）+ Windows `SessionChange` 会话联动 + 越权审计去重落库与手动清空日志。
- **进程管理、EcoQoS 效率模式与多核 CPU Sets**：基于 `ProcessIdentity(pid, creation_time_100ns)` 规避 PID 重用并按实例缓存静态元数据大幅降低 Syscall 开销；支持列表/进程树双视图、Windows 10/11 公开 **EcoQoS 效率模式**（`SetProcessInformation(ProcessPowerThrottling)`）、`SetPriorityClass` 写后回读、>64 逻辑核心 CPU Sets（含 Intel P-Core/E-Core 识别与降级显式提示）以及一键恢复原始配置。
- **独立动态 CPU 调度器（类 ProBalance）与崩溃可恢复性能模式**：完整状态机（`Normal -> CandidateObserved -> Throttled -> Cooldown`），支持系统负载与恢复迟滞、前台窗口保护、白名单、冷却时间，**默认开启 Dry Run 预览模式**；性能模式与规则触发的电源计划回滚快照持久化至 SQLite，支持规则方案 JSON 选择性导入导出。
- **透明安全的内存管理与 PDH Standby 观测**：基于公开 API（`GlobalMemoryStatusEx`、`GetPerformanceInfo`、Windows 公开 PDH 性能计数器读取 Standby Core/Normal/Reserve 与 Modified 列表、`GetProcessMemoryInfo`、`EmptyWorkingSet`）；支持单进程/一键批量工作集清理、清理后 15s 工作集回弹有效性评估与迟滞自动清理策略，拒绝调用未公开 Native API 修改全局页面列表。
- **SQLite 持久化、日志热重载与自动清理**：版本化表迁移（Schema v4）、带失败回队保护的批量事务写入、运行期 `log_level` 热重载、过期 `.log` 文件自动清理、手动清空日志与 JSON / CSV 导出。
- **安全的在线静默更新**：默认关闭联网自动检查，仅由桌面端通过 HTTPS 访问 GitHub Releases API；强制校验 `.sha256` 与 Windows `WinVerifyTrust` Authenticode 完整性，原地静默覆盖安装并自动降权拉起新版桌面端（管理员会话保持提权）。

---

## 目录结构

```text
.
├── .github/workflows/ci.yml        # Windows CI（Clippy -D warnings、Rust 测试、Vitest、Release 构建）
├── Cargo.toml                      # Cargo Workspace 清单
├── CHANGELOG.md                    # 版本变更记录
├── LICENSE                         # MIT 开源协议
├── apps/
│   ├── desktop/src-tauri/          # Tauri 2 桌面应用后端 (SystemOptimizer.exe)
│   └── service/src/runtime/        # Windows 后台服务模块化运行时 (authorization/foreground/loops/dispatcher)
├── crates/
│   ├── common/                     # 统一错误类型、MonotonicClock、AppConfig、路径、日志轮转、关键进程保护名单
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

生成的独立安装包位于 `target\installer\RustSystemOptimizer-0.2.1-x64-Setup.exe`（版本号自动从 `Cargo.toml` 读取，附 `.sha256` 校验文件），支持：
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

运行全部单元测试、严格 Clippy 检查与真实 Windows API / Named Pipe / 权限隔离集成测试：

```powershell
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

前端 TypeScript 类型检查、Vitest 单元测试与构建验证：

```powershell
cd frontend
npm run typecheck
npm run test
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

- [版本变更记录 (CHANGELOG)](CHANGELOG.md)
- [架构设计文档](docs/ARCHITECTURE.md)
- [Windows API 实现与权限说明](docs/WINDOWS_API.md)
- [用户操作手册](docs/USER_MANUAL.md)

---

## 在线版本更新与 GitHub Release 发布规范

本软件内置基于 GitHub Releases（默认仓库 `leye123/optimUse`）的在线更新模块，设计遵循以下安全与隐私边界：

1. **默认不联网**：启动时自动检查更新默认关闭，且更新请求仅发送标准 HTTP `User-Agent`，**绝不上传**任何进程列表、硬件信息或个人数据；后台 Windows Service 进程永远不发起外网请求。
2. **安全下载与 SHA-256 强校验**：下载域名严格白名单限制在受信任的 GitHub 发布域名（HTTPS）；若 Release 附带同名 `.sha256` 文件，软件会在流式下载完成后强制比对 SHA-256，不匹配将自动删除损坏文件并拒绝执行。
3. **发布新版本到 GitHub Release 的标准流程**：
   - 更新版本号：`Cargo.toml`（`[workspace.package].version`）、`apps/desktop/src-tauri/tauri.conf.json`（`version`）与 `frontend/package.json`（`version`）。
   - 执行一键构建与打包脚本：
     ```powershell
     powershell -ExecutionPolicy Bypass -File .\installer\build-installer.ps1 -RebuildBinaries
     ```
   - 在 GitHub 仓库创建对应的 Release（Tag 形如 `v0.2.0`），将 `target\installer\` 下生成的两份产物一并上传为 Release Assets：
     - `RustSystemOptimizer-<version>-x64-Setup.exe`
     - `RustSystemOptimizer-<version>-x64-Setup.exe.sha256`

---

## 参考项目与致谢

本项目在功能规划与桌面交互设计上参考了以下优秀软件的公开特性，特此致谢：

| 参考项目 | 作者 / 维护者 | 项目地址 | 参考定位 |
| --- | --- | --- | --- |
| **Process Lasso** | Bitsum Technologies | https://bitsum.com/processlasso/ | 进程优先级、CPU Sets/亲和性、自动化规则、类 ProBalance 动态 CPU 调度、性能/游戏模式等公开功能定位 |
| **Mem Reduct** | Henry++ | https://github.com/henrypp/memreduct | 系统/进程内存监控、工作集清理交互、托盘实时内存占用展示与自动清理策略等公开功能定位 |

> **独立实现声明**：本项目采用完全独立的净室（Clean-Room）工程实现，所有 Rust 系统封装、动态调度算法、内存清理逻辑、IPC 协议与前端界面均从零独立编写，仅调用微软公开文档化的 Win32 API，不包含上述软件的任何源码、专有算法实现或受版权保护的资源。

同时感谢开源社区提供的基础组件：[Rust](https://www.rust-lang.org/)、[windows-rs](https://github.com/microsoft/windows-rs)、[Tauri](https://github.com/tauri-apps/tauri)、[Vue 3](https://github.com/vuejs/core)、[Naive UI](https://github.com/tusen-ai/naive-ui)、[Apache ECharts](https://github.com/apache/echarts)、[rusqlite](https://github.com/rusqlite/rusqlite) 等。

---

## 开源协议

本项目基于 **[MIT License](LICENSE)** 开源发布。你可以自由使用、修改、分发本项目代码与构建产物，仅需在分发副本中保留原作者版权声明与许可声明。第三方开源依赖库仍遵循其各自的开源协议。
