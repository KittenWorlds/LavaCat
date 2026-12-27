# 页面沙箱平台后端与依赖选型（#26）

日期：2026-12-27。配套总纲见
[`2026-12-27-trust-boundary.md`](2026-12-27-trust-boundary.md)，实现 crate 为
`crates/lavacat-sandbox-native`。

## 选型结论

| 平台 | 实现 | 依赖 | 理由 |
| --- | --- | --- | --- |
| Windows | AppContainer（空能力集）+ Job object | `windows-sys 0.61.2`（已在 `lavacat-webauthn-native` 使用，MIT/Apache-2.0，已在 `Cargo.lock` 与 `deny.toml` 白名单内） | 直接映射 Win32 原语，无新依赖、无传递依赖扩张；`windows` 高级封装体积大且绑定覆盖不到 `PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES` 的细粒度控制 |
| Linux（下一任务） | seccomp-bpf 允许列表 + user/mount/pid/net namespace | `libc 0.2`（已在锁文件）、直接 `SYS_seccomp` | 只需一份小型系统调用允许列表；不引入 `libseccomp`（C 依赖 + LGPL/额外 unsafe 面）、`seccompiler`/`sandbox` 等维护面更大的 crate |

**没有新增外部 crate**；Windows 侧仅给既有 `windows-sys` 增加 feature
（`Win32_Security_Isolation`、`Win32_System_JobObjects` 等），仍按 ADR 纪律记录
边界与「为什么不是别的」。

## 放置位置与 unsafe 边界

沿用 [`lavacat-webauthn-native`](../../crates/lavacat-webauthn-native) 模式：
原生 FFI 只存在于非 facade 成员 `lavacat-sandbox-native`（不设
`#![forbid(unsafe_code)]`，但 `#![deny(unsafe_op_in_unsafe_fn)]`），每处 FFI
调用块附 `SAFETY` 注释；`lavacat-jsrunner` 等 facade 只调用安全 API
`probe` / `probe_with` / `provision` / `child_self_check`，原生句柄与 SID
在内部 RAII 释放，公开 API 不暴露任何依赖类型。

## Windows 强制机制

1. `DeriveAppContainerSidFromAppContainerName("LavaCatPageProbe")` 派生 SID；
   `SECURITY_CAPABILITIES` 的 `Capabilities = NULL, CapabilityCount = 0`，
   即**不授予任何通用能力**。
2. `CreateJobObjectW` + `SetInformationJobObject(JobObjectExtendedLimitInformation)`：
   单进程内存 512 MiB、活跃进程数 2、单进程 CPU 60 s、`KILL_ON_JOB_CLOSE`；
   随即 `QueryInformationJobObject` **回读生效上限**逐项校验。
3. `STARTUPINFOEXW` + `UpdateProcThreadAttribute(
   PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES)` + `CreateProcessW(
   EXTENDED_STARTUPINFO_PRESENT)`，`AssignProcessToJobObject` 绑定子进程；
   子进程通过继承的匿名管道回传单行机器可读自检结果，父进程有 10 s 截止期。
4. 子进程自检三项：`GetTokenInformation(TokenIsAppContainer)`、
   `IsProcessInJob`、`WSAStartup` 后 `socket(AF_INET, SOCK_STREAM, 0)` 必须返回
   `INVALID_SOCKET`。四项（含 Job 回读）与退出码 0 全部满足才算
   `ProbeReport::enforced()`；任一失败或超时即 fail-closed。

错误类型只携带静态阶段名与 Win32/HRESULT 数值码，不回显宿主机路径或系统错误文本。

## ACL 预配（安装阶段职责）

AppContainer 令牌默认不含 `BUILTIN\Users`，因此 runner 二进制及其祖先目录
必须有 AppContainer SID 的读/遍历 ACE。Windows 上修改盘符根目录 ACL 需要管理员
权限，故拆分两步：

- **`lavacat-sandbox-probe provision <exe>`**：要求已提权
  （`TokenElevation`），为可执行文件追加读/执行 ACE、为全部祖先目录追加读/遍历
  ACE；未提权直接返回 `needs_elevation`，绝不静默降级。生产安装器在安装阶段调用。
- **`probe_with(<exe>)`**：只读探测，不修改根目录 ACL；对祖先目录做尽力尝试，
  真正的判定来自 `CreateProcessW` 与子进程三项 OS 自检。若无法穿越目录，
  返回 `create_process` 错误并按可信边界 ADR D1 拒绝加载不可信内容。

验收：提权预配后以 `LAVACAT_SANDBOX_PROVISIONED=1`（可选
`LAVACAT_SANDBOX_PROBE_EXE`）运行 `cargo test -p lavacat-sandbox-native`；
未预配的开发机测试钉住 fail-closed 行为（不得报告 `enforced()`）。

## 当前实机状态

在 Windows 开发机上已验证：AppContainer SID 派生成功、Job object 设定与回读
校验通过、未提权时 `provision` 明确返回 `needs_elevation`、`probe_with`
在未预配 ACL 的二进制上 fail-closed。因当前令牌未提权且系统盘根目录无
AppContainer 遍历 ACE，最终 AppContainer 子进程自检需由架构师执行一次提权
`provision` 后复测；在此之前**不宣布 Windows 探针通过**。

## 非目标

站点隔离、完整 Chromium 沙箱策略、macOS 沙箱、进程内二次沙箱、SVG / WPT /
表单等 Web 平台能力。
