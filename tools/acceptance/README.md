# LavaCat 实机验收资产

浏览器外壳使用 winit 窗口和 wgpu surface。
历轮验收页面过去散落在本机 `.workbuddy/`，不可复现、也无法防回归。
本目录把验收资产纳入版本控制：**页面是固定 URL，判据是固定文案，计数端点是
`/stats`**，任何人（含后续 agent）都能按同一套流程重跑同一组判据。

## 运行

```bash
node tools/acceptance/server.cjs          # 默认 http://127.0.0.1:8472
PORT=9000 node tools/acceptance/server.cjs
```

Linux 窗口要求[实际页面进程隔离](../../docs/decisions/2026-12-28-linux-page-isolation.md)。
各平台默认阻止所有网络导航。只使用自己控制的
回环服务，调试时在启动浏览器的终端指定唯一的验收源，需写出端口，末尾不加斜线。
Windows PowerShell 可用 `$env:LAVACAT_ACCEPTANCE_ORIGIN = "http://127.0.0.1:8472"`。
发行构建忽略此设置。

```bash
cargo build --locked -p lavacat-jsrunner --no-default-features --features quickjs,svg --bin lavacat-jsrunner-quickjs
cargo build --locked -p lavacat-jsrunner --no-default-features --features boa,svg --bin lavacat-jsrunner-boa
LAVACAT_ACCEPTANCE_ORIGIN=http://127.0.0.1:8472 cargo run --locked -p lavacat-chrome --bin lavacat
```

窗口起来后在地址栏（`Ctrl+L`）输入 `http://127.0.0.1:8472/` 打开资产索引页，
按索引逐条点开。`/stats` 返回各 URL 的请求计数，用于断言缓存命中与字体去重；
`/reset` 清零（每次重跑验收前先打开一次 `/reset`）。

## 目录

```
tools/acceptance/
├── server.cjs                 # 静态 pages/ + 动态端点（GBK/302/缓存/字体/favicon/stats）
├── regenerate-gbk.sh          # gbk-page.src.html → gbk-page.hex（iconv）
├── README.md                  # 本文件：运行方式 + 回归清单 + 新增资产约定
└── pages/
    ├── index.html             # 资产索引（所有路由与判据）
    ├── batch1/k2/             # K2 绘制扩展对照（五组 / 放大 / 装饰线 / 链接）
    ├── batch1/k3/             # K3 GBK 字节、302 落点页、缓存页
    ├── batch1/k4/             # K4 @font-face 正常页与 404 回退页
    ├── batch2/k13/            # K13 formats 页 + favicon 两态页（二进制 fixture 复用 paint tests/data）
    ├── batch2/k6/             # K6 容器滚动三页（嵌套 / hidden 裁剪 / 容器滚动条）
    ├── batch2/k5/             # K5 脚本演示页（事件驱动 DOM 变更 / 定时器 / 树变更）
    ├── core/                  # 长页主页 + 第二页 + dot.png（滚动/键盘/选区/链接）
    ├── links/                 # 链接点击与行内图片形态
    └── legacy/                # 历史轮次页面原样迁入（t3 文本/图片/float，float 冒烟）
```

## 浏览器能力

| 路由 | 判据 | 判定方式 |
| --- | --- | --- |
| [默认导航策略](http://127.0.0.1:8472/policy.html) | 默认显示“网络访问受限”，服务器无页面请求。批准此回环源后显示“本机脚本已执行” | 查看 `/stats`，外链脚本请求 `/policy-redirect.js` 一次，指向另一主机名的 `/policy-blocked.js` 为零次。更换端口或主机名应重新拒绝 |
| [页面进程](http://localhost:8472/jsrunner.html) | 定时器自动触发，向下键被取消，切换后计数和点击保留 | 先按 F12 查看前台 PID。点击计数加一，用 F6 切换引擎、F7 切换模式、F8 读入已安装的更新。Ctrl+T 新建、Ctrl+Tab 切换、Ctrl+W 关闭。仅结束面板标出的测试页面进程，观察 PID 更新、恢复数加一、相同计数和 `/stats` 没有新文档请求。 |
| [媒体播放](http://localhost:8472/media.html) | 首次有声自动播放被拒绝；手动播放、暂停、跳转、结束时间与画面一致；损坏后可选新源 | 先按 [原生库指南](../../docs/media-native-dependencies.md) 构建解码服务，测 MP4、WebM、Ogg、非方形像素和 720p。检查 `/stats` 的 `media.206`，再测移除音频设备和切页。 |
| [通行密钥](http://localhost:8472/webauthn.html) | 注册及登录成功，错误 RP 为 SecurityError，取消为 AbortError，无设备为 NotAllowedError | 用 localhost 打开。真机测试安全密钥或 Windows Hello，另测 Esc、点取消与导航。 |

使用上表中的 localhost 地址时改用 `LAVACAT_ACCEPTANCE_ORIGIN=http://localhost:8472`
启动，localhost 与 127.0.0.1 不能混用。虚拟认证器仅用于本机验收，运行
`LAVACAT_ACCEPTANCE_ORIGIN=http://localhost:8472 LAVACAT_VIRTUAL_AUTHENTICATOR=1 cargo run -p lavacat-chrome --features test-authenticator --bin lavacat`。
只对 localhost 启用，密钥可预测且仅在进程内保存。更换服务器端口时用相应的
`http://localhost:端口/webauthn.html`。回环 IP 页虽是安全上下文，不能作 RP ID。

## 性能回归（2026-11-15）

| 路由 | 判据 | 判定方式 |
| --- | --- | --- |
| `/performance/scroll-cache.html` | 256px 分块边界无撕裂；resize 正确换行；选区/嵌套滚动无旧像素；工具栏固定 | 连续上下滚动、拖窗口边缘、选择文本 |

复杂透明场景分层合成与旧单次光栅存在小量 RGBA8 舍入差异；回归语料允许每通道 2 级。

## 回归清单（批次 1，chrome 0.1.30 基线）

| # | 路由 | 判据 | 判定方式 |
| --- | --- | --- | --- |
| K2-1 | `/k2` | 圆角卡片四角圆弧、深蓝边框沿圆角描边 | 截图目测 |
| K2-2 | `/k2` `/k2z` | 90deg 红→蓝水平、45° 三色过中心、to bottom 绿→黑 | 截图目测 |
| K2-3 | `/k2one` `/k2u` | 裸 `<a>` 带下划线（UA 表）；overline/line-through 同现 | 截图目测 |
| K2-4 | `/k2z` | 绿(3)>蓝(2)>红(1)，三块两两重叠区域顺序正确 | 截图目测 |
| K2-5 | `/k2` | body 背景传播到画布，滚动到底不变 | 滚动后截图 |
| K3-1 | `/gbk` | 标题/正文/标点全部正确解码，不进错误页 | 截图目测 |
| K3-2 | `/redir` | 落点 `/landing/dir/page.html`；相对图片按落点解析 | `/stats` 含 `/landing/dir/dot.png` |
| K3-3 | `/redir` → 点相对链接 | 应到 `/landing/dir/sub.html` | `/stats` 记录该路径 |
| K3-4 | `/cached` 导航两次 | 第二次不回服务器 | `/stats` 的 `/cached` 仍为 1 |
| #26 | `/jsrunner.html` → F12 → F6 → Ctrl+T → Ctrl+W | Linux 每次显示 OS sandbox verified，PID 随切换更新，计数保持 | 用 `/proc/PID/status` 核对 NSpid 末项 1、NoNewPrivs 1、Seccomp 2、相对父进程新增过滤器、CapEff 0。其他平台只记录 unverified |
| #26 T4 / T8 | `/broker.html` → F6 → 新建标签打开 `/jsrunner.html` → Ctrl+Tab 返回 | 前页色块、字体与外部脚本结果保持，两个标签内容互不串用 | 记录切换前后 `/stats`，前页文档和资源不应重新请求。私有帧、恢复包复用和信用额由 JsRunner 库测试与进程测试核对 |
| #26 T4 | `/jsrunner.html` → 点击计数 → 向下键 → F6 → 再点击 | 计数为 2，向下键的默认滚动被取消 | 进程测试另核对带 URL 凭据的图标和媒体候选被跳过，保留同一媒体后续的匿名候选 |
| #26 T5 | `/jsrunner.html` → 计数加一 → 自动降低测试页 RSS 限额 | 受限页退出，进程号改变，点击后计数为 2 | `/stats` 文档请求次数不变，F12 的 RSS 与恢复计数各加一 |
| #26 | `/broker.html` → F6 切换引擎 | 保留绿色的“外部脚本已执行”、等宽文字和色块 | `/stats` 中 `/broker.css`、`/broker.js`、`/core/dot.png`、`/font/space-mono.ttf` 各增加一次，切换时不再请求 |
| #26 | `/budget.html` → 超限文档 | 子资源失败仅跳过该项，页面内脚本仍可用。超限文档显示“响应体超出预算” | `/stats` 中 `/budget/large.css`、`/budget/large.js`、`/budget/large.html` 各一次 |
| K4-1 | `/font` | 两行字形明显不同 | 截图目测 |
| K4-2 | `/font404` | 两行字形相同（系统回退），无豆腐块 | 截图目测 |
| K4-3 | `/font` → F5 → `/font404` → F5 → `/font` | 同源跨进程复用有效字体，失败时重试 | 新会话的 `/stats` 中 `space-mono.ttf` 一次、`missing.ttf` 两次 |
| K4-4 | `/font-policy.html` → F5 | 正常字体复用，损坏字体和禁止缓存的字体均重试 | 新会话中 `space-mono.ttf` 一次、`broken.ttf` 和 `no-store.ttf` 各两次 |
| K4-5 | `/font` → `/font-fill.html` → `/font` → F5 | 填满 32 项后淘汰旧字体，再次打开仅重抓一次 | `slot-0.ttf` 至 `slot-31.ttf` 各一次，`space-mono.ttf` 共两次 |
| K1-1 | `/core/` | 滚轮 / PageUp/PageDown / Home/End 滚动；链接导航；后退前进 | 键盘 + 截图 |
| K1-2 | `/links/*` | 单次点击链接导航；图片与链接同排 | 点击 + 标题变化 |
| K1-3 | `/core/` `/legacy/t3/selection.html` | 拖拽选区高亮、`Ctrl+C` 进系统剪贴板、块边界插换行 | 截图 + 读剪贴板 |

## 回归清单（批次 2 增量，K13 图片格式 + favicon）

favicon 编排已在 `app.rs` 接线（批次收口，chrome 0.1.35）：主线程解析
URL + 会话缓存查询，未命中起后台抓取线程，就绪后经 `FaviconReady`
事件回主线程入缓存并上图标槽（跨页门控防串页）。

| # | 路由 | 判据 | 判定方式 |
| --- | --- | --- | --- |
| K13-1 | `/k13` | png/jpeg/gif/webp 四张 8×8 并排，均为四象限色块（左上红/右上绿/左下蓝/右下白），jpeg/webp 允许有损噪点 | 截图目测 |
| K13-2 | `/k13icon` | 地址栏左侧出现 16×16 橙色图标，URL 文本右移让位 | 截图目测 |
| K13-3 | `/k13icon` | `/stats` 有 `/k13-link-icon.ico` 且无 `/favicon.ico`（link 优先，不回落） | `/stats` |
| K13-4 | `/k13icon` 二次导航 | `/k13-link-icon.ico` 计数不变（会话去重） | `/stats` |
| K13-5 | `/k13noicon` | 无 link 回落：`/stats` 有 `/favicon.ico` 计数，图标照常出现 | `/stats` + 截图 |

## 回归清单（批次 2 增量，K6 容器滚动）

| # | 路由 | 判据 | 判定方式 |
| --- | --- | --- | --- |
| K6-1 | `/k6nested` | 外层与内层右侧各有一条滚动条，各自独立拖拽 | 截图目测 |
| K6-2 | `/k6nested` | 滚轮在内层先滚内层；内层到顶/底后冒泡外层，外层到边界后冒泡页面 | 滚轮 + 截图 |
| K6-3 | `/k6nested` | 拖内层滚动条只动内层内容，页面不滚 | 拖拽 + 截图 |
| K6-4 | `/k6nested` | 外层滚一段后 resize：偏移保留并按新 scrollable overflow 夹取 | resize + 截图 |
| K6-5 | `/k6hidden` | overflow:hidden 只裁剪：超出部分不可见且不渗出边框；无滚动条 | 截图目测 |
| K6-6 | `/k6hidden` | 滚轮悬停 hidden 容器：容器不动，页面照常滚（冒泡越过） | 滚轮 + 截图 |
| K6-7 | `/k6bar` | thumb 按内容比例取高；拖拽抓取点不跳变，顶/底端点对齐 | 拖拽 + 截图 |
| K6-8 | `/k6bar` | 点击 thumb 上/下轨道翻一页；拖容器滚动条期间页面不滚 | 点击/拖拽 + 截图 |

## 回归清单（批次 2 增量，K5 脚本）

| # | 路由 | 判据 | 判定方式 |
| --- | --- | --- | --- |
| K5-1 | `/k5script` | 两段 inline 脚本按文档序执行：第三盒出现「created by second inline script…」段落 | 截图目测 |
| K5-2 | `/k5script` | 点击按钮 → 文本变为「clicked! DOM changed by JS listener」且底色变橙加粗（事件 → JS 监听器 → 重排） | 点击 + 截图 |
| K5-3 | `/k5script` | 加载后事件间隙内定时器行变红加粗并显示 timer fired（setTimeout 泵驱动） | 截图目测 |
| K5-4 | `/k5script` | 页面正常渲染无脚本错误页；单段脚本失败不阻塞另一段与页面 | 截图目测 |

历史轮次页面（`/legacy/...`）的判据写在各页面末尾或对应轮次文档
（`docs/plans/`）中；这些页面在当年验收通过后原样迁入，改动需同步更新本文档。

## Linux 窗口隔离、像素与字体回归（#26、CSS-2、K4-3 至 K4-5）

先运行 `bash tools/acceptance/linux-probe.sh` 验证原生启动链。失败时若有
strace，脚本只输出空白探针的系统调用名与结果，保留原失败状态。

安装 Xvfb、xauth、xdotool、procps、ImageMagick（`import`）、Mesa Vulkan 软件驱动和中文字体，
按上面的命令分别构建两套 JsRunner，然后在仓库根目录运行以下命令。
脚本自行启动仅监听回环地址的验收站（默认端口 18473，可用 PORT 覆盖），
通过窗口地址栏导航，核对未授权和跨源跳转的请求次数。脚本检查实际页面的
进程状态、两次 F6 切换、后台合并及提升，再用 F5 验证字体复用与重试。
T5 步骤通过 Python 的 `resource.prlimit` 核对五项内核限额，仅将本次
窗口的已验证测试页面 RSS 上限降至 1 MiB。监督进程应回收该页面，浏览器
应从检查点恢复，页面计数从 1 继续到 2，验收服务器不再收到该页面请求。
CSS-2 步骤在 Xvfb 的 1:1 像素环境读取窗口左上 448 × 360px。
两行的纯色区域必须保持 CSS sRGB 值 `#115b84`、`#d5f1fc` 和 `#142b39`，
切换根字号后，两行色块间隔从 20px 变为 24px。文字和圆角的抗锯齿边缘不参与比较。

SVG-1 检查实际窗口中两种尺寸的颜色和留白，以及禁止内部引用后是否仍显示红底。
SVG-2 读取地址栏中的 16 × 16px 图标。检查移除旧图标、静态图片的成功缓存与禁止嵌套请求。
独立页面进程的构建命令移除 `,svg` 即可验证关闭该特性后的降级。窗口宿主不解码 XML。

对已解包的 Linux 发行目录追加 `--release`。此模式用 `import` 在窗口标题更新后
等待受限提示正文实际绘制。脚本验证明确指定回环源后仍为
零请求、内部页隔离生效，并检查 F6 两次切换时实际运行的程序分别来自同一
发行目录的 QuickJS、Boa、QuickJS。下例仅构建和测试本地文件。

```bash
python3 tools/package.py
cd .workbuddy/dist
sha256sum -c lavacat-x86_64-unknown-linux-gnu.tar.gz.sha256
installed=$(mktemp -d)
tar -xzf lavacat-x86_64-unknown-linux-gnu.tar.gz -C "$installed"
cd ../..
xvfb-run -a -s "-screen 0 1280x960x24 -nolisten tcp" python3 tools/acceptance/font-window.py "$installed/lavacat" --release
```

开发构建跑完整的调试验收。

```bash
cargo build --locked -p lavacat-chrome --no-default-features --features window --bin lavacat
xvfb-run -a -s "-screen 0 1280x960x24 -nolisten tcp" python3 tools/acceptance/font-window.py target/debug/lavacat
```

## #26 T8 固定输入与离线恢复

下例复用三平台 CI 的进程测试入口。样本由测试在内存生成，无需外网或验收站。

```sh
cargo test --locked -p lavacat-jsrunner --features process-tests --test process input_recovery::
```

QuickJS 和 Boa 分别加载包含超深子树、64 KiB 属性和无效 CSS 声明的文档。
损坏的 PNG 与字体各由浏览器代理返回一次。验收检查深度截断、后续有效样式、
属性末尾字符引用与可见文字。主动结束子进程后，检查点应在新进程中恢复，
按键仍更新文字，资源没有重复请求，下一次导航和心跳正常。Linux 严格模式
需预先设置 `LAVACAT_REQUIRE_LINUX_SANDBOX=1`。该用例只覆盖列出的固定输入。

## CSS 相对长度（#28）

| 编号 | 路径 | 判据 | 操作 |
| --- | --- | --- | --- |
| SVG-1 | `/platform/svg-image.html` | 40px 青橙图标和两个 120 × 80px 宽框。圆心白色，宽框左右各留 20px。最后的框没有红色或图片。首次访问时 `/stats` 的 static.svg 和 blocked.svg 各 1 次，forbidden-image.png 为 0。 |
| SVG-6 | `/platform/svg-inline.html` | 猫脸居中，两边各 20px 留白。橙色椭圆和正圆上下排列，坏路径所在行保持浅底。点击使三行图形从青色切换到紫色，再次点击恢复。内嵌图片请求数为零。 |
| SVG-7 | `/platform/svg-stroke.html` | 青线端点依次为平头、圆头、方头。第二行左边有圆点，第三行右边有方点，第一行没有点。紫色转角依次为尖角、圆角、斜切角。点击后第一条线变为方头，尖角变为斜切角，再点恢复。 |
| SVG-8 | `/platform/svg-dashes.html` | 四行分别是 12px 青线隔 4px、向左偏移 8px、8px 等长虚实相间和等距紫色圆点。外部图片请求一次。 |
| SVG-9 | `/platform/svg-dashes-inline.html` | 初始四行与 SVG-8 一致。点击后前两行对齐，第三行变成 4px 线段隔 12px。圆点保持不动，再次点击恢复。 |
| SVG-5 | `/platform/svg-layout.html` | 只有 viewBox 的空 SVG 撑开父盒。点击按钮切换可用宽度，青色背景从 320 × 80px 变成 192 × 48px，再点恢复。橙条随之移动 32px，紧贴青色下缘。 |
| SVG-4 | `/platform/svg-favicon-old.html` ↔ `/platform/svg-favicon-new.html` | 手动切换显示红色和绿色 16px 方块。`font-window.py` 启动的验收站设置 `LAVACAT_TEST_HOLD_ICONS=1`，仅首次 GET 暂存各图标，POST 到带 `/release` 前缀的独立路径放行，15 秒未放行即失败。新页面打开后才放行旧图标，新响应到达前地址栏无红色。各访问两次后 `late-old.svg` 请求 2 次、`late-new.svg` 请求 1 次。 |
| SVG-3 | `/platform/svg-inert.html` | 标题为“SVG 静态子树通过”，正文出现 `outer-script-ok`。SVG 内的脚本、图标、媒体与图片不生效。`/stats` 中 `/platform/svg-skipped-` 开头路径请求数均为零。 |
| SVG-2 | `/platform/svg-favicon.html` → `/platform/svg-favicon-blocked.html` → 原页 | 首次与返回时地址栏显示 16px 青橙图标。中间页清空旧图标且无红底。静态图标只请求一次，forbidden-image.png 请求为 0。 |
| CSS-1 | `/platform/rem-font.html` | 父元素 32px。根字号在 20px 和 24px 间切换时，两行字号同为 30px 或 36px，行高同为 40px 或 48px。上行计算字号随之更新 | 点击蓝色区域两次，对照上下行，再按 F6 复测 |
| CSS-2 | `/platform/rem-box.html` | 两行外框、圆角和内部色块对齐。外框从 260 × 60px 变为 312 × 72px，两块间隔和左侧外边距均从 20px 变为 24px | 点击蓝色区域两次，观察尺寸和对齐，再按 F6 复测 |

## 已知缺陷 / 偏差（验收时不要误判为新问题）

1. **302 后相对链接基准缺陷——已在批次 1 修复（chrome 0.1.31）**：
   `History::replace_current` 在页面安装时把当前条目与地址栏原地改写为
   最终 URL（WHATWG 会话历史语义），相对链接解析基准随之落在落点。
   `/redir` 现用于回归该修复：落点页点相对链接应到 `/landing/dir/sub.html`。
2. **每个页面有独立的 @font-face 注册表**。浏览器按文档源和字体 URL
   复用已确认注册的字节，不在页面间传递 family。新会话需重新启动窗口，
   `/reset` 仅清空验收站计数，不清空浏览器缓存。
3. **地址栏持焦时页面不响应键盘滚动**：点击页面让地址栏失焦后才吃 PageDown/End
   （这是既有交互语义，不是回归）。
4. **CUA 连续两次同点等于双击**：第一跳后第二下会落在新页同坐标的链接上，
   测单次导航只点一次；点链接要精确落在文字行盒内，点空不会报错也不导航。

## 新增验收资产的约定

1. 页面放 `pages/<层或轮次>/`，文件名自带用途（`k2-zoom.html`）。
2. 需要特殊响应头（`302` / `Cache-Control` / `charset=gbk`）或跨目录取字节的，
   在 `server.cjs` 的 `ALIASES` / 动态分支登记，不要写进页面 HTML。
3. 在 `pages/index.html` 索引页登记「路由 / 资产 / 判据」，并在本 README 的回归
   清单里加一行；只加文件不登记视为未完成。
4. 依赖二进制（图片/字体）优先复用仓库已有文件（如
   `crates/lavacat-text/tests/data/SpaceMono-Regular.ttf`），避免重复入库。
5. 生成类资产（GBK hex）保留 UTF-8 源 + 生成脚本，脚本幂等。
