# 不可信页面进程的可信边界（#26）

日期：2026-12-27。状态：提案（本轮范围见 `goal.md`，跟踪见 #31 / `todo.md`）。

## 背景

当前的 runner 架构按「一页一进程」隔离，并以三份已确认信用额发布不可变共享帧
（[页面归属](2026-12-13-page-boundary.md)、
[浏览器事务](2026-12-18-browser-runtime.md)、
[共享帧](2026-12-13-shared-frames.md)）。这属于**可信进程之间的崩溃隔离**，
不是安全边界：共享内存映射没有 OS 级封印，`RunnerController::spawn` 启动发行包时
继承环境与全部宿主能力，且 `crates/lavacat-jsrunner/src/runtime/browser.rs`
**在页面进程内部**直接构造了 `CachedFetcher<ReqwestFetcher>`。脚本、HTML/CSS
解析、字体整形与图片解码都在同一进程内处理不可信输入，并带着环境级网络、
文件系统与环境变量能力。

现有体积上限（文档 10 MiB、图片 50 MiB、字体 20 MiB、帧与 checkpoint 16 MiB、
资源包 64 MiB / 4096 条、三份帧信用额）属于资源卫生防御，不是隔离机制：
一旦内容逃出脚本 realm，任何依赖页面进程自律的上限都可被绕过。

## 信任级

| 级别 | 主体 | 权限 |
| --- | --- | --- |
| T0 | 浏览器进程（`lavacat-chrome` UI + 编排 worker） | 完整宿主能力：网络、剪贴板、WebAuthn/CTAP、媒体解码、窗口、进程创建 |
| T1 | 页面服务二进制（QuickJS / Boa 发行包） | 由 `distribution::verify_installed` 校验的本地可执行文件；启用沙箱后**不持有环境级 OS 能力** |
| T2 | Web 内容（HTML、CSS、JS、字体、图片、媒体元数据） | 仅运行在 T1 内；只能通过经校验、有界的 IPC 请求影响 T0 |
| T3 | 设备会话（平台认证器、CTAP HID、音频输出） | 由 T0 持有并 broker，绝不交给 T1 |

T2 默认不可信，包括 localhost 与本地文件。T1 的二进制身份在创建前确定，
内容无法选择或改写可执行文件路径（页面归属 ADR 已约束）。

## 资产

- **凭据与身份**：Cookie、WebAuthn 凭据、origin 与安全上下文、网络身份（IP、
  TLS 决策）、剪贴板内容。
- **宿主资源**：本地文件系统、环境变量、子进程、系统字体文件（只读）、
  GPU/窗口 surface、CPU 时间、内存、文件描述符。
- **页面完整性**：arena DOM、JS 堆、共享帧与 checkpoint 映射、事件/事务顺序、
  帧信用额记账。

## 能力审计（当前状态）

| 能力 | 当前持有者 | #26 目标 |
| --- | --- | --- |
| HTTP 抓取（`ReqwestFetcher` / `CachedFetcher`） | T1（`runtime/browser.rs`）+ T0（`app.rs`） | **仅 T0 broker**；T1 改用基于 IPC 的 `NetworkFetcher` 实现 |
| 剪贴板（`arboard`） | T0（`selection.rs`） | T0，不变 |
| WebAuthn / CTAP / 设备会话 | T0（`webauthn.rs`、broker） | T0，不变 |
| 媒体解码 | T0 启动的独立原生 worker | T0，不变；T1 只持槽位 ID |
| 文件系统 / 环境变量 | spawn 时由 T1 继承 | 拒绝；仅显式传入只读字体字节或白名单系统字体目录 |
| 字体 / 整形 | T1（`fontique` 查系统字体） | T1 只读沙箱内白名单系统字体或 broker 下发的字体字节 |
| 共享内存帧 / checkpoint | T1 发布、T0 映射 | 由 T0 显式传递句柄；沙箱句柄规则 + 既有 rkyv 校验共同封印 |
| 进程 / 内存 / CPU / FD | 无 OS 级上限 | 由 T0 经 OS 原语强制硬上限 |

`lavacat-page` 本身面向 `dyn NetworkFetcher` 泛型，没有直接依赖 `reqwest`，
因此把出口迁出 T1 不需复制其资源编排逻辑：服务只替换具体 fetcher，
T0 对每个 brokered 请求执行既有字节预算、scheme 策略、重定向上限与字符编码探测。

## 决策

### D1 — 不可信内容强制 OS 沙箱，禁止静默降级

T0 在启动 T1 前先探测平台沙箱后端。探测失败时 T0 **拒绝加载不可信内容**
并给出明确错误界面，绝不静默以无沙箱 runner 继续。仅在显式调试开关下允许
关闭沙箱的站点白名单，发布构建不得包含该静默开关。本决策取代共享帧 ADR 中
「信任 runner 二进制」的前提。

### D2 — 沙箱后端与放置位置

- **Windows** 使用 AppContainer 和 Job object 限制进程数、提交内存和 CPU 时间。
  [独立探针](2026-12-27-sandbox-platform.md)由父进程采样句柄数并终止超限 Job。
  采样有时间窗口，实际页面启动与资源映射权限仍需单独验收。
- **Linux**：seccomp-bpf 允许列表 + user / mount / pid / net namespace；
  net namespace 无出口（网络全部走 broker 的 IPC）。

OS FFI 不得进入 `#![forbid(unsafe_code)]` 的 crate。沿用
`lavacat-webauthn-native` 模式：平台原语放在非 facade 成员
`lavacat-sandbox-native`，每处 FFI 附 `SAFETY` 注释并补平台 ADR；
`lavacat-jsrunner` 只调用其安全 API。任何新 crate / 依赖均须先过独立选型 ADR、
`cargo deny check` 与 `cargo about`。

### D3 — 网络出口经浏览器 broker

T1 在 OS 层面没有 socket 能力。资源请求以有界描述符走既有版本化
`ipc-channel` 契约；T0 用现有 `CachedFetcher<ReqwestFetcher>` 执行抓取，
施加同样的文档/字体/图片/脚本字节预算（10 / 20 / 50 / 10 MiB）、重定向上限
（≤10 跳）、scheme 策略与四层解码，返回有界字节。broker 载荷不含诊断字符串。
服务的离线资源包与恢复表继续保存精确的响应字节，无需改动。

### D4 — 资源上限与失败处理

T0 通过 D2 的 OS 原语强制 RSS、CPU、FD 与子进程上限；进程内既有上限保留为
纵深防御。超限、超过事务截止期挂起或崩溃时，终止并回收子进程，
从最近一份已提交的不透明 checkpoint 恢复
（[恢复](2026-12-18-browser-runtime.md)）。仅在可恢复时保持当前页面可用，
否则要求重新加载。

### D5 — 默认脚本与内容策略

公网内容**仅在沙箱生效且浏览器给出安全上下文判定后**才执行脚本，判定在首个
脚本前送达。沙箱未生效时按 D1 拒绝加载（不提供「关脚本的降级可用模式」
冒充正常浏览器）。UI 必须明确显示当前策略；发布构建无静默白名单。

### D6 — 持续 parser 与 IPC fuzz

四个 `cargo-fuzz` target 覆盖不可信入口：`parse_document`、样式表解析、
图片/字体解码、IPC 帧与 checkpoint 归档。回归测试覆盖畸形 IPC（越界节点索引、
非法 tile、过期或重复信用额、重复释放）与畸形内容（超深嵌套、巨属性、
损坏 CSS/图片）。夜间 workflow 跑 fuzz；连续 24 小时无 abort 为本轮退出条件。

## 非目标

站点隔离、完整 Chromium sandbox 策略、macOS 沙箱、渲染性能优化、
SVG（#27）、WPT/CSS/布局符合度（#28）、表单/Cookie/SOP/CORS（#29）以及
nightly 站点基线（#30）。扩范围须先改 `goal.md` 与 `todo.md`。

## 影响

T1 不再能开 socket、读取任意文件或继承环境变量；每个 broker 请求增加一次
IPC 往返，因此子资源加载需维持既有有界并发。沙箱探测成为导航的硬前置条件，
使平台相关探测进入验收与 CI，而不是可选加固步骤。
