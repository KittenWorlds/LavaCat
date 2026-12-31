# WPT 平台子集第一批

来源为 [web-platform-tests/wpt 的 5cd8e3fa](https://github.com/web-platform-tests/wpt/tree/5cd8e3fa0a6c4ca11fa565f7c0956802c8e0045d)，
与 HTML tree-construction 的固定版本相同。首批 10 份输入沿用上游路径和
[BSD-3-Clause 许可证](LICENSE.md)。两份 `css/selectors` 文件仅去掉末尾额外空行。
其余输入与上游逐字节相同。`harness.js`、`baseline.json` 和本说明由 LavaCat 维护。
无需下载资源、启动验收站或访问外网。

## 运行与计数

```sh
cargo test --locked -p lavacat-jsrunner --features process-tests --test platform_wpt -- --nocapture
```

## SVG 绘制属性的独立原生断言

同一命令还运行 `svg_fill_rule_wpt`。三份 `svg/painting/parsing/fill-rule-*.svg`
来自上方同一提交，沿用相同许可证，逐字节保留。读取前核对 SHA-256，
再核对上游各条断言的输入。`valid` 与 `invalid` 分别经 CSS 声明解析器
检查两个合法值和两个非法值。`computed` 在真实 SVG 命名空间的 g 元素上
检查两个计算值，父元素使用相反的填充规则来识别静默回退。

六项必须全部通过，独立输出 `SVG fill-rule native 6/6`。这里不执行外部脚本，
不验证 CSSOM 序列化、XML 页面加载或像素，不并入下方的 63 项基线。

## SVG 虚线的独立原生断言

`svg_css_dashes_wpt` 读取同一提交下的六份 `svg/painting/parsing/stroke-dash*.svg`。
逐文件校验 SHA-256 并逐条读取 53 个调用。目前通过 39 项，含 14 项非法值拒绝、
11 项合法值接受、14 项计算值检查。另有 8 项合法值与 6 项计算值需要支持
`calc()`。这些已知差异逐条锁定，不能计为通过。未执行外部脚本或比较 CSSOM
序列化，结果与 63 项门禁分开记录。

## SVG 描边样式的独立原生断言

`svg_stroke_geometry_wpt` 从相同版本的九份 `svg/painting/parsing/stroke-*.svg`
中读取原始断言。逐份校验 SHA-256，沿用上游许可证。依次核对三个属性
`stroke-linecap`、`stroke-linejoin`、`stroke-miterlimit` 的 7 项无效声明、
12 项有效声明与 10 项计算值。计算值在带有不同继承值的 g 元素上验证。
缺失调用、参数形态变化、解析后回退为父值会使测试失败。

单独输出 `SVG stroke geometry native 29/29`。这些测试检查解析和级联，
不执行上游脚本、不测试 CSSOM 序列化或绘制像素。`miter-clip`、`arcs` 两项仅测合法性。
像素覆盖范围见 [SVG-7](../../../../../tools/acceptance/pages/platform/svg-stroke.html)。

## CSS 命名空间的独立原生断言

`css_namespace_wpt` 使用同一版本、同一许可证的三份上游原件。
对 `css/css-namespaces/` 下的 `scope-001.xml`、`syntax-012.xml`、
`prefix-003.xml` 逐个核对 SHA-256。经 HTML 解析器提取原样式表，
在测试中核对并赋予目标元素各自的命名空间，随后运行生产选择器与级联。
五个目标的背景都必须为亮绿色，覆盖样式表隔离、空白和注释、空命名空间。
该组只检查计算值，不加载外部资源、运行 XML 导航或比较截图。
独立输出 `CSS namespace native 5/5`，不并入其他基线。

## SVG 固有尺寸的独立原生断言

`svg_intrinsic_size_wpt` 使用相同版本和许可证的两份 CSS Sizing 原文件
`css/css-sizing/svg-intrinsic-size-001.html` 与 `svg-intrinsic-size-002.html`。
逐份校验 SHA-256，提取原内联样式表并通过生产页面布局入口处理整个 HTML。
第一份检查弹性项，第二份检查块容器内的行内替换盒。每份含五个不带边框和内边距的 SVG，
逐个按节点身份对照 `data-expected-client-width` 和 `data-expected-client-height`。
仅给出 viewBox 的目标必须使用 600px 容器宽度。

启用 `svg` 时独立输出 `SVG sizing native 10/10`。本组不执行上游脚本，不检查 JS 的
clientWidth、clientHeight 绑定，不合并到 DOM、CSS 或其他 SVG 计数。

## DOM 与 CSS 基线

[集成测试](../../platform_wpt.rs) 在 Linux 上强制核验页面进程的操作系统隔离。
Windows 和 macOS 采用当前受信嵌入模式，只运行已经审阅并校验摘要的本地输入。
三平台均从 CI 的独立步骤进入。每个 DOM 文件分别交给 QuickJS-NG 和 Boa，
每个 CSS 文件直接运行一次原生断言。首轮 41/63 项通过。下表记录当前基线，共 63/63 项通过。
此口径不能与完整 WPT 文件通过率或现有 HTML 比对相加。

| 范围 | 检查内容 | 当前结果 |
| --- | --- | ---: |
| dom/nodes | 参数字符串化、:has()、不区分大小写的属性值、连字符前缀 | 每引擎 10/10 |
| dom/events | 事件构造和目标阶段监听器顺序 | 每引擎 15/15 |
| css/selectors | first-child 与 last-child 的十个目标，含文本、注释和元素兄弟 | 10/10 |
| css/css-cascade | unset 对继承颜色、背景透明度及 display 的计算值 | 3/3 |

## 适配范围

DOM 由真实页面服务创建独立上下文。用 LavaCat HTML 解析器提取唯一内联脚本，
不加载外部脚本。对 `.any.js` 只运行文档上下文。同步执行上游脚本正文，
[harness.js](harness.js) 只提供这些文件所需的同步断言。监听器内的断言会记录失败，
避免派发过程捕获异常后漏报。脚本通过追加一段短文本回传结果，控制端检查共享布局帧。
没有提供模拟的 DOM 方法、WebIDL 构造器、Worker 环境或异步测试调度。

选择器通过 `matches_selector` 在原文档上逐个对照 `data-expected`。
这覆盖选择器语义，尚未覆盖 JavaScript 的 `Element.matches` 和 `dataset` 接口。
级联从原文档提取作者样式，调用 `compute_document_styles` 检查上游声明的计算值，
未对两份 reftest 做像素比对。后续实现这些接口和截图比对时应独立记录结果。

## 更新基线

[baseline.json](baseline.json) 逐文件记录本地 SHA-256、按源码顺序的结果和已知差异。
`P` 表示通过，`A` 为断言不符，`T` 与 `R` 分别为 TypeError 和 ReferenceError。
两种引擎各自与同一份期望比较。新增、缺失或重复文件、摘要不符、少跑用例、通过项退化、
已知失败换类、未说明的失败和已修复但未更新的期望都会使门禁失败。
修复后仅把对应项改为 `P`，移除过时的原因，并同时复跑两个引擎。
扩充语料时须核对上游文件和许可证，同步更新文件列表、用例总数和最低通过数。
本门禁不自动改写基线。
