# 下一阶段 Todo

更新：2026-12-19。跟踪 issue：[#31](https://github.com/KittenWorlds/LavaCat/issues/31)；
阶段目标见 [`goal.md`](goal.md)。
状态：#26 轮次已启动（2026-12-27，分支 `feat/trust-boundary`）；本轮范围见
[`goal.md`](goal.md)，威胁模型见
[`docs/decisions/2026-12-27-trust-boundary.md`](docs/decisions/2026-12-27-trust-boundary.md)，
实现未开始。

## 0. 阶段准备

- [ ] 为 #26 / #27 / #28 / #29 各裁剪一份轮次 goal.md，标明触碰文件与 crate（#26 已裁剪至 `goal.md`）
- [ ] 建立依赖图：#28 的 SOP/CORS → #29 的 `fetch`；#27 的 SVG 替换盒与 #28 的 table 错峰
- [ ] 在 `tools/acceptance/` 登记新增验收页路由与判据
- [ ] 确认 Linux / Windows 实机验收环境与页面进程启动方式

## 1. 可信边界（#26，P0）

### 模型与文档
- [x] 威胁模型、信任级、资产与攻击面写入 ADR（`docs/decisions/2026-12-27-trust-boundary.md`）
- [x] 写明非目标：站点隔离、完整 Chromium sandbox 策略、macOS 沙箱

### 沙箱与能力
- [ ] Linux：seccomp-bpf 允许列表 + user / mount / pid / net namespace
- [x] Windows：AppContainer + Job object（`lavacat-sandbox-native` 探针与提权 ACL 预配已落地，
  实机强制验收待提权 `provision` 后复测；选型见 `docs/decisions/2026-12-27-sandbox-platform.md`）
- [ ] 网络出口二选一并落地：受控代理或浏览器 broker 下发
- [ ] 审计 `lavacat-page` 直接能力（网络、文件、环境变量、字体、剪贴板）
- [ ] 沙箱不可用时拒绝加载不可信内容，不静默降级

### 资源与策略
- [ ] RSS / CPU / FD / 子进程数上限；超限终止 + checkpoint 恢复
- [ ] 沙箱未启用时公网内容默认不执行脚本，UI 明确提示
- [ ] 站点白名单仅用于验收与调试，发布构建不可静默开启

### 测试与 fuzz
- [ ] cargo-fuzz：`parse_document`、样式表、图片 / 字体解码、IPC 帧与 checkpoint
- [ ] 畸形输入回归：超深嵌套、巨属性、畸形 CSS、损坏图片
- [ ] 畸形 IPC：越界索引、非法 tile、过期信用额、重复释放
- [ ] 子进程崩溃 / 挂起 / 超限 / 沙箱拒绝后的恢复
- [ ] 夜间 fuzz workflow + 语料入库；四个 target 连续 24h 无 abort

## 2. SVG（#27，P1）

- [ ] 选型 ADR：`usvg/resvg` 整体光栅 vs `svgtypes` + 自研子集映射
- [ ] SVG 命名空间属性 / 样式归一，`<defs>` 不渲染
- [ ] `<svg>` 作为替换元素：内在尺寸（width/height → viewBox → 300×150）
- [ ] `viewBox` + `preserveAspectRatio` 的 meet / slice / none 基础档
- [ ] 新绘制指令 `FillPath` / `StrokePath`（kurbo → vello_cpu）
- [ ] 形状、path、`g` 变换、fill-rule、linecap / linejoin / dash 基础档
- [ ] `currentColor`、opacity、CSS 选择器命中 SVG 元素
- [ ] 外部 `<img src=*.svg>` 与 SVG favicon；失败静默降级
- [ ] 安全上限：元素数 / 路径段数 / 嵌套深度 / 像素；禁用脚本与外部实体
- [ ] WPT SVG 子集 + 验收页 + 截图对照；feature `svg` 登记

## 3. Web 平台符合度 A：WPT 与 CSS/布局（#28，P1）

### WPT 门禁
- [ ] 固定 WPT commit，接入 dom/nodes、dom/events、css/selectors、css/cascade 子集
- [ ] 通过率基线 JSON + CI 阈值；只允许上升，回退即失败
- [ ] 与 tree-construction harness 统一报告格式

### CSS 高频缺口
- [ ] `var()` / 自定义属性：级联、继承、fallback、循环检测
- [ ] `::before` / `::after` + `content` 基础档
- [ ] `rem` / `ex` / `ch`
- [ ] `:hover` / `:focus` / `:active` 与最小重算路径
- [ ] 确认 `calc()` 支持面，缺则补基础四则

### 布局高频缺口
- [ ] table（K8：匿名表格盒、fixed / auto 基础档、rowspan / colspan、border）
- [ ] `position: fixed/sticky` 与最近定位祖先（K7）
- [ ] bidi / RTL（K11）
- [ ] `vertical-align` 非 baseline、多行 baseline 组

### 对照
- [ ] hover / focus 只重算受影响子树
- [ ] 表格、图标、表单、RTL、长文与 Chromium 截图对照，记录容差

## 4. Web 平台符合度 B：表单、Cookie/SOP 与 JS（#29，P1）

### 表单
- [ ] text / password / search、checkbox / radio、button、select、textarea
- [ ] Tab 遍历、focus 环、点击聚焦、键盘输入 / 选区 / 删除
- [ ] GET / POST、`action/method/enctype`、成功控件收集
- [ ] label、disabled / readonly、placeholder

### 会话与安全
- [ ] Cookie jar：host / path / expiry / Secure / HttpOnly / SameSite
- [ ] 请求携带、`Set-Cookie` 存储、重定向链一致
- [ ] origin 与文档源定义
- [ ] SOP 跨文档访问规则
- [ ] CORS 预检与简单请求；`fetch` / XHR 接入前必须先通过

### DOM / JS
- [ ] `innerHTML`（fragment 解析，脚本不执行）
- [ ] `querySelectorAll`、`createTextNode`、`createDocumentFragment`
- [ ] `Element.style` / `dataset`
- [ ] `fetch` + `XMLHttpRequest` 基础档（受 SOP/CORS 约束）
- [ ] `queueMicrotask`；`history.pushState/replaceState` 视范围决定

### 测试
- [ ] 本地登录 / 搜索闭环：输入 → 提交 → 302 → Cookie → 回显
- [ ] Cookie 属性矩阵、CORS 允许 / 拒绝矩阵
- [ ] `innerHTML` 注入 `<script>` 与事件属性均不执行
- [ ] WPT forms / dom 子集

## 5. 真实站点兼容语料与观测（#30，P1）

- [ ] 50 个公网页面 + 20 个本地验收页，覆盖静态文档、文档站、表格、表单、
      新闻、SPA、RTL、SVG、长文
- [ ] 采集：首屏截图、控制台错误、布局统计、耗时、内存峰值、崩溃 / 超时
- [ ] 每站标记 `ok / degraded / broken` 与主要缺口
- [ ] nightly + `workflow_dispatch`；固定快照降低站点改版噪声
- [ ] 与上一基线对比，退化即失败；豁免需记录原因
- [ ] 首轮基线写入 `docs/`，据此调整三大轨道排序
- [ ] 性能冒烟：首屏、滚动 p95、单页内存（只记录，不在本阶段优化）

## 6. 每轮收口

- [ ] `cargo check / test / clippy / fmt` 全绿，零 warning
- [ ] `cargo deny check`、`cargo about` 注入流程通过
- [ ] 新增 / 变更能力同步 Feature 映射表、模块偏差清单、验收页判据
- [ ] 版本 patch bump，ADR 与 README / AGENTS 状态段更新
- [ ] 逐任务 commit，信息格式 `[module] what + why`
