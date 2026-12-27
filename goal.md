# 2026-12-27 · 轮次：可信边界（#26，P0）

阶段总纲与完整跟踪见 [`todo.md`](todo.md) / issue #31。本轮只做 #26 的
**模型、能力收口与沙箱探针**，不开启 SVG / WPT / table / 表单；#30 兼容观测
作为独立轮次随后接入。

## 触碰范围

| crate / 路径 | 变更内容 |
| --- | --- |
| `docs/decisions/` | 威胁模型 ADR（信任级、资产、攻击面、非目标）；沙箱依赖 ADR（逐依赖） |
| `crates/lavacat-jsrunner/` | `RunnerController::spawn` 接沙箱探针与失败拒绝；`runtime/browser.rs` 以 IPC `NetworkFetcher` 取代进程内 `ReqwestFetcher` |
| `crates/lavacat-sandbox-native/`（新增，非 facade） | Windows AppContainer + Job object / Linux seccomp-bpf + namespace 的 FFI 与探针；逐处 SAFETY 注释，不进 `forbid(unsafe_code)` 范围 |
| `crates/lavacat-page/` | 审计直接能力；仅作为浏览器侧资源编排保留 `NetworkFetcher` 注入 |
| `crates/lavacat-chrome/` | 沙箱不可用时的 UI 明确提示与公网默认禁脚本策略、broker 侧抓取转发 |
| `tools/acceptance/` | 沙箱拒绝 / 默认策略验收页三处登记；fuzz 语料目录 |
| `Cargo.toml` / `deny.toml` / `AGENTS.md` | 新成员登记、依赖门禁与 Feature 映射表同步 |

## 任务与退出条件

1. **威胁模型 ADR**：写明信任级、资产、攻击面、资源上限与非目标；落盘
   `docs/decisions/2026-12-27-trust-boundary.md`。
2. **能力审计**：`lavacat-page` 与页面进程的网络 / 文件 / 环境变量 / 字体 /
   剪贴板能力逐项归类，明确哪些迁到浏览器 broker；审计报告并入 ADR。
3. **OS 沙箱探针**：Windows AppContainer + Job object、Linux seccomp-bpf +
   user/mount/pid/net namespace 各自可通过探针；沙箱不可用时**拒绝加载不可信
   内容**，不静默降级；站点白名单仅限显式调试开关，发布构建不可静默开启。
4. **网络出口收口**：页面进程零 socket 能力，资源请求经有界 IPC 由浏览器
   broker 执行；`runtime/browser.rs` 不再构造 `ReqwestFetcher`。
5. **资源与默认策略**：RSS / CPU / FD / 子进程上限生效，超限终止并走
   checkpoint 恢复；公网内容默认不执行脚本，UI 明确提示。
6. **测试门禁**：四个 cargo-fuzz target（`parse_document`、样式表、图片/字体
   解码、IPC 帧与 checkpoint）+ 畸形 IPC 回归；连续 24h 无 abort（夜间
   workflow）；子进程崩溃 / 挂起 / 超限 / 沙箱拒绝的恢复测试全绿。

## 本轮不做

站点隔离、完整 Chromium sandbox 策略、macOS 沙箱、SVG（#27）、WPT/CSS/布局
符合度（#28）、表单/Cookie/SOP/CORS（#29）、nightly 站点基线（#30）与性能
优化。范围调整须先改本节与 `todo.md`。

## 收口纪律

每轮只写该轮范围，退出条件全部满足才允许宣布完成；版本 patch bump、ADR、
Feature 映射表、验收页三处登记、逐任务 commit（`[module] what + why`），
并跑 `cargo check / test / clippy / fmt`、`cargo deny check` 与 `cargo about`
注入流程。
