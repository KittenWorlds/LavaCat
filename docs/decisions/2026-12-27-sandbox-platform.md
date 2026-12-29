# 页面沙箱平台后端与依赖选型（#26）

日期：2026-12-27。配套总纲见
[`2026-12-27-trust-boundary.md`](2026-12-27-trust-boundary.md)，实现 crate 为
`crates/lavacat-sandbox-native`。

## 选型结论

| 平台 | 实现 | 依赖 | 理由 |
| --- | --- | --- | --- |
| Windows | AppContainer（空能力集）+ Job object | `windows-sys 0.61.2`（已在 `lavacat-webauthn-native` 使用，MIT/Apache-2.0，已在 `Cargo.lock` 与 `deny.toml` 白名单内） | 直接映射 Win32 原语，无新依赖、无传递依赖扩张；`windows` 高级封装体积大且绑定覆盖不到 `PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES` 的细粒度控制 |
| Linux（下一任务） | seccomp-bpf 允许列表 + user/mount/pid/net namespace | `libc 0.2`（已在锁文件）、直接 `SYS_seccomp` | 只需一份小型系统调用允许列表；不引入 `libseccomp`（C 依赖 + LGPL/额外 unsafe 面）、`seccompiler`/`sandbox` 等维护面更大的 crate |

Windows 探针复用锁文件已有的 `windows-sys` 与 `tempfile 3.27.0`。
后者许可证为 MIT 或 Apache-2.0，用于创建独占的合成文件及测试目录，
自动清理正常退出路径。标准库没有带自动清理和随机名称的等效 API。
临时文件只用于验收，不保存页面、凭据或其他用户数据。

## 放置位置与 unsafe 边界

沿用 [`lavacat-webauthn-native`](../../crates/lavacat-webauthn-native) 模式：
原生 FFI 只存在于非 facade 成员 `lavacat-sandbox-native`（不设
`#![forbid(unsafe_code)]`，但 `#![deny(unsafe_op_in_unsafe_fn)]`），每处 FFI
调用块附 `SAFETY` 注释；`lavacat-jsrunner` 等 facade 只调用安全 API
`probe` / `probe_with` / `provision` / `child_self_check`，原生句柄与 SID
在内部 RAII 释放，公开 API 不暴露任何依赖类型。

## Windows 强制机制

探针只验证当前宿主机上运行的专用程序。页面进程接收内容前仍需独立核验。
启动失败或证据缺失时拒绝加载，不能借用其他进程或历史运行的成功结论。

1. 根据[启动 AppContainer](https://learn.microsoft.com/windows/win32/secauthz/implementing-an-appcontainer)
   先创建 `LavaCatPageProbe` 配置文件，若已存在则派生其 SID。仅在创建
   返回成功时持有清理权，在子进程退出、Job 和令牌句柄关闭后清理本次
   新建的配置。遇到现有配置时不调用删除。用
   [启动属性列表](https://learn.microsoft.com/windows/win32/api/processthreadsapi/nf-processthreadsapi-updateprocthreadattribute)
   同时设置空能力集、禁止创建子进程、专用 Job 和仅含只读映射与报告写端的句柄列表。
   传入专用 Unicode 环境块。`GetSystemWindowsDirectoryW` 提供
   `SystemRoot` 和 `windir`，`GetAppContainerFolderPath` 提供
   `LOCALAPPDATA` 和其下的临时目录 `TEMP`、`TMP`。不复制宿主环境。
2. [Job](https://learn.microsoft.com/windows/win32/procthread/job-objects)
   限制单进程提交内存 512 MiB、活跃进程 1 个、单进程用户态 CPU 60 秒。
   启用最后一个句柄关闭时终止，逐项回读，数值必须相等。
3. 以挂起方式创建。探针只通过显式传入的标准句柄通信，使用
   [DETACHED_PROCESS](https://learn.microsoft.com/windows/win32/procthread/process-creation-flags)
   脱离控制台，保留单进程上限。父进程检查成员归属为本次 Job，并用
   [GetTokenInformation](https://learn.microsoft.com/windows/win32/api/securitybaseapi/nf-securitybaseapi-gettokeninformation)
   核对 AppContainer 标记、实际 SID 和能力数。确认后才恢复主线程。
4. 父进程先确认自己能打开工作目录中的新建文件、能连上专用 IPv4 回环监听器。
   子进程确认自身令牌，再尝试读同一文件、派生同一探针副本、连接同一端口。
   文件必须返回访问拒绝，派生必须返回访问拒绝或子进程策略拦截。父进程在
   恢复主线程前和子进程退出后分别通过
   [NetworkIsolationGetAppContainerConfig](https://learn.microsoft.com/windows/win32/api/netfw/nf-netfw-networkisolationgetappcontainerconfig)
   确认该 SID 无回环豁免，不更改系统配置。两次均检查监听队列为空、主动
   连接同一端口并核对两端地址。仅当这些条件全部满足，且子进程两次均获
   Winsock 访问拒绝或两次连接均超时，才确认此回环端点不可达。报告单列
   超时次数。单次超时、结果不一致、目标拒绝连接或一般错误均不算通过。
5. 每个子进程等待上限 10 秒。父进程只读取普通探针的有界单行报告，要求结果和退出状态一致。
   失败时只报告阶段和数值错误码，不回显路径、文件内容和环境。

## 资源与检查点的只读映射对照

本探针在父进程用
[CreateFileMappingW](https://learn.microsoft.com/windows/win32/api/memoryapi/nf-memoryapi-createfilemappingw)
建立 4096 字节的匿名、分页文件支持的映射。以 `D:P` 创建受保护的空 DACL，
用 [GetSecurityInfo](https://learn.microsoft.com/windows/win32/api/aclapi/nf-aclapi-getsecurityinfo)
在同一句柄上回读。必须得到非空指针、有效 ACL 和零条访问控制项。
空指针代表不限制访问，直接报错。没有命名对象、用户数据或磁盘文件，原始句柄不可继承。

父进程先用原句柄在同一对象上建立并解除可写视图，再用
[DuplicateHandle](https://learn.microsoft.com/windows/win32/api/handleapi/nf-handleapi-duplicatehandle)
在自身进程内只复制 `FILE_MAP_READ`。原句柄在创建子进程前关闭。
显式继承清单只允许该只读句柄和报告写端，分别占用探针的标准输入与标准输出。
受限探针核对令牌后，用
[MapViewOfFile](https://learn.microsoft.com/windows/win32/api/memoryapi/nf-memoryapi-mapviewoffile)
在同一个句柄上验证读视图成功且写视图返回 `ERROR_ACCESS_DENIED`。
两项检查均通过才允许发出 `probe-v5 ro`。旧协议、无效句柄、可写句柄和其他错误均不通过。
Windows 测试覆盖原句柄、无效句柄和只读副本，再在真实 AppContainer 中检查继承结果。

该对照只验证交给页面的输入映射权限，不涉及真实文档内容或页面向浏览器回传的帧。
当前锁定的 `ipc-channel` 0.23.1 Windows 路径使用进程句柄复制和全权限映射。
真实页面接入时需要浏览器独立控制句柄传递及回包校验，不能向页面开放浏览器的
`PROCESS_DUP_HANDLE`。本探针不改变页面进程启动策略。

## 句柄数量监督

[Job 限制](https://learn.microsoft.com/windows/win32/api/winnt/ns-winnt-jobobject_basic_limit_information)
没有通用的进程句柄数配额。显式继承清单只管启动时传入的句柄。因此父进程通过
[GetProcessHandleCount](https://learn.microsoft.com/windows/win32/api/processthreadsapi/nf-processthreadsapi-getprocesshandlecount)
读取自己启动的子进程，挂起阶段要求 1 至 256 个。恢复执行后每次等待最多
50 ms，超时后重新采样，单调时钟限制总等待时长。活跃进程计数查询失败即拒绝。
若数量超过 256，调用
[TerminateJobObject](https://learn.microsoft.com/windows/win32/api/jobapi2/nf-jobapi2-terminatejobobject)
终止本次私有 Job，最多再等待 2 秒，要求进程已发信号且退出码与父进程指定值相符。
仍有异常时关闭 Job 的最后一个句柄。原生调用只借用此次创建的进程和 Job 句柄。

每次探测先启动同一可执行文件的独立对照进程，使用同一套挂起核验和空能力令牌。
对照进程只复制已有输出管道写端 257 次，最多持有 3 秒。父进程必须观察到超限并
确认终止，自行退出不合格。普通探针使用另一个专属 Job，必须在限制内完成原有检查。
报告只加上强制终止时读到的数量。256 是本探针的验收阈值，调度延迟和两次采样
之间的短时增长仍可能超过它。此处只计内核对象句柄，未设置 USER/GDI 对象配额。

## 文件权限与验收

`probe_with` 不预配权限。`provision <exe>` 只对显式指定的普通可执行文件，
通过同一已打开句柄给探针 SID 添加读取和执行权限。拒绝目录、重解析点、
多硬链接文件及空 DACL 指针。不遍历和修改祖先目录，不请求提权。
如宿主不允许启动，保留拒绝结果，不应放宽磁盘根目录或工作区的 ACL。

Windows CI 对专门创建的临时副本执行以下命令，运行库调用和命令行两条路径。
命令行验收在独立目录运行，检查父进程标志变量没有传入。可选的
`LAVACAT_SANDBOX_PROVISIONED` 和 `LAVACAT_SANDBOX_PROBE_EXE`
用于额外检查已部署的受信探针，不能跳过临时副本验收。

```powershell
cargo test --locked --release -p lavacat-sandbox-native -- --nocapture
```

## 已知限制

需要支持嵌套 Job、启动属性及子进程策略的 Windows 版本。
实际页面的 IPC、资源映射 ACL、字体及 GPU 路径不在此探针内。
本机回环探测只覆盖这个连接，不能单独证明所有网络路径均受限制。

## 非目标

站点隔离、完整 Chromium 沙箱策略、macOS 沙箱、进程内二次沙箱、SVG / WPT /
表单等 Web 平台能力。
