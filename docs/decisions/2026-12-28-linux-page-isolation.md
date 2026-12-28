# Linux 页面进程的隔离与启动验证（#26 T2 / T4 / T5）

适用于小端 64 位 x86-64、AArch64 Linux 上的 `window`。本轮只改变页面的
操作系统权限。浏览器仍执行[默认导航策略](2026-12-27-unsandboxed-navigation.md)，
发行版拒绝网络导航，调试版只接受一处显式指定的回环源。F12 显示实际页面
PID 和 `OS sandbox verified` 或 `unverified`，不会从清单推断隔离状态。

## 信任边界

浏览器与已验证安装目录中的二进制负责启动、导航、网络身份、剪贴板、凭据、
媒体设备及显示。它们必须可信。文档、脚本、样式、图片、字体、媒体和页面
返回的 IPC 数据均可能有误。页面进程只在握手后接收页面数据。进程内处理
HTML、CSS、JS、排版、图片和字体解码。即使这些库发生故障，也需要限制
进程接触本机文件、联网、产生新进程以及消耗资源的能力。

* `lavacat-page` 从收到的文档和资源字节建树。在发行服务中，
  [资源代理](2026-12-27-resource-broker.md)是访问子资源的唯一通道。
  QuickJS 与 Boa 分开构建，依赖树均不得包含 reqwest。恢复只用检查点数据。
* 页面只能提交媒体、WebAuthn 和其他宿主请求。来源、文档世代、用户操作和
  设备授权留在浏览器侧。页面没有剪贴板、声卡、GPU 设备或输入设备描述符。
* 安装清单只验证版本、摘要和基础能力。ABI 9 允许附加运行时能力，
  `linux-isolated-v2:<pid>` 只为浏览器提供查找目标的线索。v2 要求独立的
  常驻内存监督，旧 v1 服务不会通过新版 Linux 窗口的握手。
  该字段不进入安装清单。浏览器不相信页面自报的操作系统状态。
* 可信嵌入方可继续使用 `RunnerController::spawn`、`Distribution::start`
  或 `Worker::spawn`。这些接口没有启用隔离。需要隔离时必须显式使用
  `Isolation::Required`，不可将不可信输入交给嵌入模式。

## 平台选择

新增非 facade 成员 `lavacat-sandbox-linux`。Linux FFI 只出现在该成员，
由 `controller` 和 `service` 两侧调用安全 API。独立于 Windows 的
AppContainer 探针，便于后续平台分派。沿用已锁定的 Rust 项目维护的
[`libc` 0.2.189](https://docs.rs/libc/0.2.189/libc/)（MIT 或 Apache-2.0，
MSRV 1.65，无新增传递包）。其裸系统调用需要调用方保证指针、生命周期和
返回值检查，逐处标出 SAFETY。没有新增运行时动态库、宿主安装步骤或特权助手。

将已有的 rustix 从 1.1.5 升至修复 [RUSTSEC-2026-0486](https://rustsec.org/advisories/RUSTSEC-2026-0486.html)
的 [1.1.6](https://docs.rs/rustix/1.1.6/rustix/)（Bytecode
Alliance 维护，MIT、Apache-2.0 或 Apache-2.0 WITH LLVM-exception 三选一，
MSRV 1.65）。使用 event、process、stdio、thread 特性，未新增传递包。通过
安全 API 管理能力位、pidfd、轮询和进程回收，避免手写 capset 布局及复用
已失效的 PID。需要保留 libc 的 fork 处理和 close_range 系统调用，两者
仅用于专用启动进程。不能在已启动线程的浏览器中直接 fork 后执行页面逻辑。

[内核 seccomp 接口](https://docs.kernel.org/userspace-api/seccomp_filter.html)
直接接受 classic BPF。采用 libc 已定义的 ABI 结构和系统调用号，只生成
本服务所需的固定规则。需要同时区分错误 ABI、普通拒绝和 pthread 回退，
还需按参数限制匿名 IPC、保护位与线程标志。系统 libseccomp 会引入额外动态库，
通用隔离启动器也不能替代握手与真实进程的复核。新平台须先增加 ABI 检查并做
实机验证，未列出的架构拒绝启动。每处 unsafe 均局限于平台实现，
浏览器、服务和文本层保留原有 unsafe 禁令。

## 启动与回收

1. 浏览器校验发行包，清空监督进程的继承环境，保留 stdin 控制管道和 stdout
   引导管道。stderr 接空设备，HOME 和 XDG 配置、缓存、数据目录指向
   `/nonexistent`。在启动监督进程的 exec 前利用
   [close_range(2)](https://man7.org/linux/man-pages/man2/close_range.2.html)
   设置 CLOEXEC，移除非标准描述符。新启动的单线程监督进程调用
   [unshare(2)](https://man7.org/linux/man-pages/man2/unshare.2.html)
   创建 user、mount、net、PID 命名空间。通过
   [namespaces(7)](https://man7.org/linux/man-pages/man7/namespaces.7.html)
   规定的 procfs 符号链接核对前三者的类型和 inode 变化。保持网络未配置，
   不改变宿主挂载，不写 UID 映射，不调整宿主安全策略。
2. [PID 命名空间](https://man7.org/linux/man-pages/man7/pid_namespaces.7.html)
   只影响后续子进程。Ubuntu x86-64 与 ARM64 原生探针均在切换命名空间后
   拒绝二次 exec，路径和预先打开的映像描述符都返回 EACCES。
   监督进程先设置 no_new_privs 和资源限制，清空 ambient、effective、
   permitted、inheritable [能力集](https://man7.org/linux/man-pages/man7/capabilities.7.html)
   并回读，再从已验证且未启动任何线程的映像
   [fork(2)](https://man7.org/linux/man-pages/man2/fork.2.html) 一次。
   新用户命名空间需要单线程，创建后直到 fork 都没有并行操作。此时不存在页面数据、
   引擎或 IPC 实例。子进程设置
   [父进程死亡信号](https://man7.org/linux/man-pages/man2/pr_set_pdeathsig.2const.html)，
   将 stdin 接空设备，核实监督进程仍为父进程、内部 PID 为 1 且已失去上述能力。
3. 此时只建立一次性 IPC 并接收可信的通道句柄。沿用 Parley / fontique 的
   默认系统字体发现与 CSS Fonts §5.2 匹配。只预载规范化后位于
   `/usr/share/fonts` 或 `/usr/local/share/fonts` 的普通字体文件。最多遍历
   4096 个族、4096 个来源，总映射预算 512 MiB。模板持有强引用，以供缓存
   清理后重新解析。文档各自拥有字体集合，避免跨文档共享 @font-face 注册。
   缺少可用系统字体时停止。用户私有字体与自定义目录不作为沙箱启动依赖。
4. 页面须是新命名空间内的 PID 1。seccomp TSYNC 安装允许列表后，
   打开当前目录、工作区 `Cargo.toml`、自身映像、原先可读的进程状态、建立 IPv4 /
   IPv6 / Unix socket 及 fork 式 clone 都必须返回 EPERM。保留已有通道收发、
   匿名 Unix seqpacket 对、memfd、内存分配、非可执行映射和受限的线程创建。
   [clone3](https://man7.org/linux/man-pages/man2/clone.2.html) 的参数为指针，
   返回 ENOSYS 让 pthread 使用可检查标志的 clone。禁止新进程与 exec。
5. 只有新线程启动成功才能发送 Hello。浏览器直接读
   [proc_pid_status(5)](https://man7.org/linux/man-pages/man5/proc_pid_status.5.html)
   核对父子关系、NSpid、NoNewPrivs、空的 CapEff / CapPrm / CapInh / CapAmb、
   Seccomp 模式和相对监督进程新增的过滤器，再核对下列五种限额和驻留量。
   无须启用可选的 proc children
   接口。缺少证据、超时或进程退出均不发送导航、检查点或脚本。
6. 恢复、引擎切换、后台合并、内存压力后的重建与前台提升均继承原策略，
   禁止混用不同策略的进程池。监督进程恢复 SIGCHLD 默认行为，同时监听
   [pidfd](https://man7.org/linux/man-pages/man2/pidfd_open.2.html) 和控制管道。
   浏览器关闭管道后，监督进程通过 pidfd 终止页面并用 waitpid 回收它。
   监督进程无响应时浏览器在 500 ms 后强制结束并回收它。

## 资源监督与恢复（#26 T5）

浏览器在发出首个文档前通过 [prlimit(2)](https://man7.org/linux/man-pages/man2/getrlimit.2.html)
直接核实五种内核限额，要求软硬值相等，且均不高于下表上限。控制端还会核对
当前驻留量与历史峰值。页面创建的其他进程数量由 seccomp 约束为零，
继续允许服务需要的同进程工作线程。FD 上限约束可用描述符编号，触及上限
时由内核拒绝新分配。它不会自动终止进程。

| 资源 | 每进程上限 | 执行方式 |
| --- | ---: | --- |
| 虚拟地址空间 | 2 GiB | RLIMIT_AS，保留原有更低值 |
| 驻留内存 | 1 GiB | 监督进程采样，接受宿主设置的更低 RLIMIT_RSS |
| CPU 累计用时 | 60 秒 | RLIMIT_CPU，用户态和内核态合计 |
| 文件描述符 | 256 | RLIMIT_NOFILE |
| 常规 core 文件 | 0 | RLIMIT_CORE |

现代 Linux 记录 RLIMIT_RSS，但不会据此限制分配。监督进程等待 pidfd 和
控制管道时，每 100 ms 读取一次 [VmRSS 与 VmHWM](https://man7.org/linux/man-pages/man5/proc_pid_status.5.html)
并取较大值，再与宿主设定的实际预算比较。统计包含共享页，内核计数有误差，
调度也会影响采样间隔。短时峰值可能漏记，无法保证进程的瞬时占用始终低于
预算。只读采样不依赖页面事件循环，也不改变主机或其他应用的配置。
一旦发现超限或无法再测量存活的页面，通过 pidfd 终止页面并回收。采样与
正常退出重合时会再次检查 pidfd。前台、后台、卡住的页面和恢复进程沿用
同一策略。

监督进程只有一个子进程。它在 waitpid 回收前读取实际硬上限，通过
[进程时钟编码](https://github.com/torvalds/linux/blob/v6.18/include/linux/posix-timers.h)
读取内核执行 [RLIMIT_CPU](https://github.com/torvalds/linux/blob/v6.18/kernel/time/posix-cpu-timers.c)
使用的线程组 CPUCLOCK_PROF。getrusage 的调度时间经过校正，在内核已
终止进程时仍可能略低于上限。rustix 未提供这一动态时钟，平台层用已有的
libc 调用 clock_gettime。只在时钟达到硬上限且终止信号匹配时计数，
无法读取 CPU 时钟、提前收到 SIGKILL 或页面自行退出均不算 CPU 超限。
进程退出时，地址空间可能先于 pidfd 就绪被释放，此时 RSS 已不可读。
若监督进程在发送任何终止信号之前已测得 CPU 达到硬上限，且回收时信号
匹配，优先计为 CPU 超限。已经观测到的 RSS 超限仍优先；缺少 CPU 证据
时保留监测不可用计数。该顺序只影响回收后的统计，不延迟终止。
只将监督进程自身的固定退出类别计入
窗口统计，页面自选的退出码、IPC 错误字符串和普通关闭不充当资源报告。
F12 的 Limit exits 一行分别记录本窗口的 RSS、CPU 与监测不可用次数。
只在本地累加，不记录 URL、页面文本、输入和凭据。

超限后的前台故障沿用已提交的检查点恢复，丢弃尚未完成的输入事务。
后台进程可从各标签页的独立检查点重建。仍受原有重试间隔和备份预算限制，
没有可用备份时可能需要重新加载。测试把专用子进程的上限调低，避免大量
分配。通过已锁定的 rustix 1.1.6 在 Linux 集成测试中调用 prlimit，未引入
新的传递包或运行时配置入口。

## 限制与复测

地址空间包含字体、共享帧和线程栈。操作系统不会替浏览器判断安全上下文。
现有共享映射还未加 OS
写封印，命名空间也没有移除宿主目录树，文件访问由 seccomp 拒绝。保留
公网禁用，直至 IPC、资源、权限和平台门禁均满足后续决策。

这是 Linux 进程隔离，暂不提供站点隔离、Windows 或 macOS 沙箱、内核漏洞
防护或 Chromium 完整策略。Linux 需要支持 user namespaces、CLOEXEC
close_range、pidfd、seccomp TSYNC、可读 procfs 和系统字体。若主机限制用户命名
空间，应使用支持这些能力的测试机，不要关闭宿主保护。运行以下严格检查，
再按[原生窗口验收](../../tools/acceptance/README.md)检查日志与实际进程。

```sh
export LAVACAT_REQUIRE_LINUX_SANDBOX=1
cargo test --locked -p lavacat-sandbox-linux --release -- --nocapture
cargo test --locked -p lavacat-jsrunner --features process-tests --test process -- --include-ignored --test-threads=2
```

`LAVACAT_REQUIRE_LINUX_SANDBOX` 只控制测试，不能改变窗口策略。
