# 页面安全模型和验收记录

2026-12-29，适用 [#26](https://github.com/KittenWorlds/LavaCat/issues/26) 的
`lavacat-chrome` 窗口、ABI 9 及配套页面服务。当前只用于受控验收。
**默认禁止网络导航，发行构建不能通过环境变量开放网络。**

文档源归属与后续跨源检查见[文档源决策](decisions/2026-12-29-document-origin.md)。

## 启动和故障判断

1. 使用同一构建的窗口和两个页面服务，保留 `runners/` 和各自的清单。
   [本地打包](../README.md#本地打包与核验)会核对文件、服务身份、版本、能力和摘要。
   安装目录和提供清单的人必须可信。摘要只能发现与清单不符的制品。
2. Linux 窗口每次启动或替换页面时都要求操作系统隔离。按 F12 查看页面 PID、
   `OS sandbox` 与 `Limit exits`。只有当前进程经过核验才显示 `verified`。
   沙箱不可用时停止加载。检查内核、命名空间、procfs、字体和安装目录，保留宿主保护设置。
   没有把 Linux 窗口切换成无沙箱的环境开关。
3. 默认路径在抓取前拦截网络地址，显示“网络访问受限”。启动本机验收需要调试构建和
   显式指定的一个回环源。仅使用自行控制、没有外部转发的服务。两个终端分别运行以下命令。

```sh
node tools/acceptance/server.cjs
```

```sh
LAVACAT_ACCEPTANCE_ORIGIN=http://127.0.0.1:8472 cargo run --locked -p lavacat-chrome --bin lavacat
```

在地址栏输入 `http://127.0.0.1:8472/jsrunner.html`，点击一次计数按钮，按 F6
切换引擎，确认 PID 改变、页面计数保留。关闭窗口后，去掉环境变量重新启动，
再次访问同一地址应得到限制提示，验收站的文档请求数不应增加。
端口、主机或协议不同均不属于已准许的源。每次重定向都重新执行
[单源检查](decisions/2026-12-27-unsandboxed-navigation.md)。

## 权限和数据归属

| 输入或资产 | 检查位置与约束 |
| --- | --- |
| 程序和用户数据 | 浏览器、受信安装目录、操作系统及本机设备服务属于信任边界。页面不能指定程序路径。应用只在本地汇总限额退出类别和次数，不把页面正文、地址、凭据或按键写入这些计数。 |
| 网络身份和缓存 | 浏览器抓取文档、图标、媒体范围和[页面子资源](decisions/2026-12-27-resource-broker.md)。网络层在正文读取和缓存回放时执行[预算](decisions/2026-12-27-response-budgets.md)。恢复和引擎切换使用已有资源。 |
| 文档、样式、脚本、图片和字体 | 页面服务持有 DOM、脚本堆、排版及页面资源解码状态。Linux 服务在收到页面内容前预载系统字体，随后限制文件、网络、进程和环境访问。来自本机站点的数据仍需校验。 |
| 帧和检查点 | 浏览器在自己的存储中保留通过检查的帧和恢复数据。三份帧信用额限制在途帧。布局帧上限 16 MiB，原始响应包上限 64 MiB。新服务取得独立传输副本。详见[共享帧](decisions/2026-12-13-shared-frames.md)。 |
| 输入、剪贴板、认证和媒体 | 浏览器检查[请求和回复](decisions/2026-12-28-page-effects.md)的输入编号、操作批次、来源及授权。设备批准由宿主处理。页面没有剪贴板、声卡和凭据设备句柄。媒体解码进程需要自己的信任评估。 |
| 超限与恢复 | [Linux 监督进程](decisions/2026-12-28-linux-page-isolation.md)核对五项限额。RSS 周期采样可能漏掉瞬时峰值，文件描述符限额会使新分配失败。发生故障时按重试预算恢复最近已提交的状态，未提交的输入不重放。失去检查点后可能需要重新加载。 |

## 验证范围

以下记录对应 `6b90b03` 的[三平台 CI](https://github.com/KittenWorlds/LavaCat/actions/runs/52430913587)，
9 个任务通过。可在支持隔离的 Linux 主机上从仓库根目录复验。

```sh
bash tools/acceptance/linux-probe.sh
LAVACAT_REQUIRE_LINUX_SANDBOX=1 cargo test --locked -p lavacat-jsrunner --features process-tests --test process -- --include-ignored --test-threads=2
cargo test --locked --workspace
cargo deny --all-features check
```

| 范围 | 已核实内容 |
| --- | --- |
| Linux x86-64 | 严格进程测试 29 项，包括两种引擎、保留帧、检查点、错误页面输入、崩溃和超限恢复。窗口测试验证默认零请求、跨源重定向被阻止、F6 切换、后台提升和 RSS 超限后计数从 1 继续到 2，文档没有重新抓取。 |
| Linux ARM64 | 原生隔离探针，未在该任务中跑完整窗口。 |
| Windows 与 macOS | 工作区和 IPC 测试。此代码中的窗口仍用 `Isolation::Trusted`，默认网络限制继续生效。独立的 Windows AppContainer 探针不能证明窗口、资源传递或恢复已受同等限制。 |
| 安装包 | [打包 CI](https://github.com/KittenWorlds/LavaCat/actions/runs/52428497202)检查解包后两个独立引擎。按[窗口专项](../tools/acceptance/README.md)另验 Linux 发行构建显式设置回环源仍为零请求，切换顺序为 QuickJS → Boa → QuickJS。 |

`LAVACAT_REQUIRE_LINUX_SANDBOX` 只影响测试失败判定。嵌入方直接调用
`RunnerController::spawn`、`Worker::spawn` 或默认网络代理时自行负责信任决策，
不能据此推断窗口策略生效。见[窗口启动入口](../crates/lavacat-chrome/src/runner.rs)。

## 开放公网前仍需解决

- 传输映射没有操作系统写封印。接收后的私有副本无法排除首次复制期间的并发修改。
  部分 IPC 反序列化分配早于回复校验。批次级输入核验不能证明每次回调的因果关系。
- Windows 缺少真实页面受限启动和恢复的端到端证明。macOS 沙箱、站点隔离、
  内核提权防护和完整 Chromium 策略均不在本轮承诺内。
- 固定回归样本无法证明四类入口连续 24 小时无崩溃。独立的授权、SOP、CORS、
  硬件认证器和媒体设备仍需相应平台验收。任何一项探针通过都不会自动改变公网限制。
