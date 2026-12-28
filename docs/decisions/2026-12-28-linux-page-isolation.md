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
  `linux-isolated-v1:<pid>` 只为浏览器提供查找目标的线索。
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
   Seccomp 模式和相对监督进程新增的过滤器。无须启用可选的 proc children
   接口。缺少证据、超时或进程退出均不发送导航、检查点或脚本。
6. 恢复、引擎切换、后台合并、内存压力后的重建与前台提升均继承原策略，
   禁止混用不同策略的进程池。监督进程恢复 SIGCHLD 默认行为，同时监听
   [pidfd](https://man7.org/linux/man-pages/man2/pidfd_open.2.html) 和控制管道。
   浏览器关闭管道后，监督进程通过 pidfd 终止页面并用 waitpid 回收它。
   监督进程无响应时浏览器在 500 ms 后强制结束并回收它。

## 限制与复测

[setrlimit(2)](https://man7.org/linux/man-pages/man2/getrlimit.2.html) 限制每个
页面进程的虚拟地址空间 2 GiB、累计 CPU 60 秒、文件描述符编号上限 256，
禁用常规 core 文件。已有更低上限时保留更低值。地址空间包含字体、共享帧和
线程栈，RSS 的监测与独立上限需另行验证。稳定性验证覆盖终止与挂起后的
检查点恢复。操作系统不会替浏览器判断安全上下文。现有共享映射还未加 OS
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
