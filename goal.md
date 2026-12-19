# 2026-12-19 · 下一阶段：可信边界、SVG 与 Web 平台符合度

承接 #4 / #22 / #23 的进程与宿主能力，本阶段不再扩新宿主模块，转而补齐
「加载真实 Web 内容」的三个结构性缺口。跟踪清单见 #31，任务分解见 `todo.md`。

## 阶段目标

1. **可信边界（#26，P0）**：页面进程在 Linux / Windows 上以最小能力运行于
   OS 级沙箱；网络、设备、凭据、剪贴板只在浏览器侧 broker 生效；解析、
   样式、解码、IPC 四个入口有持续 fuzz；不可信内容有明确默认策略。
2. **SVG（#27，P1）**：静态 SVG 子集可参与布局与绘制，覆盖内联图标、
   外部 `<img src="*.svg">` 与 SVG favicon。
3. **Web 平台符合度（#28 / #29，P1）**：WPT 子集进入 CI；补齐 `var()`、
   伪元素、`rem`、`:hover/:focus`、table、fixed/sticky、表单、Cookie、
   SOP/CORS 与 DOM/JS 基础绑定。
4. **兼容观测（#30，P1，贯穿）**：真实站点语料、截图、错误与性能冒烟形成
   nightly 基线与退化门禁，作为任务排序依据。

## 执行顺序

1. #26 + #30 先行：安全底线与外部证据同时建立。
2. #27 与 #28 并行：SVG 以 paint / layout 替换盒为主；table 独占 layout 轮次。
3. #29 在 #28 的 SOP/CORS 决策后启动；表单可先行，Cookie 依赖导航编排。
4. 每轮从对应 issue 裁剪 goal.md，遵循版本 bump、ADR、Feature 映射表、
   验收页三处登记与逐任务 commit。

## 退出条件

| 轨道 | 退出条件 |
| --- | --- |
| #26 | Linux / Windows 沙箱探针通过；四个 fuzz target 连续 24h 无 abort；公网内容默认脚本策略生效 |
| #27 | 内联图标、外部 SVG、SVG favicon 验收页通过；关闭 feature 可编译；畸形输入不 panic |
| #28 | WPT 子集入 CI 且基线不回退；`var()` / 伪元素 / `rem` / hover / focus / table / fixed 验收页通过 |
| #29 | 本地登录与搜索闭环；Cookie 正确往返；CORS 拒绝 / 允许矩阵通过；`innerHTML` 不执行脚本 |
| #30 | nightly 报告与退化门禁运行；首轮基线写入 `docs/` 并驱动排序 |

## 本阶段不做

性能优化（视口增量瓦片光栅、GPU 后端）先复测 runner 架构后的基线，再单独立项；
动画 / 过渡 / SMIL、完整 CSS3/4、iframe 完整实现、无障碍树、多标签、下载、
开发者工具、站点隔离不在范围内。超出范围需先改本节与 #31。

## 工作纪律

- 每轮 goal.md 只写该轮范围，退出条件可验证；不提前宣布完成。
- 新依赖必须过 ADR、`cargo deny`、`cargo about` 与 Feature 映射表登记。
- 行为变更同步更新模块偏差清单与 `tools/acceptance/` 判据。
- 提交信息 `[module] what + why`，逐任务 commit，禁止 `git commit -a`。
