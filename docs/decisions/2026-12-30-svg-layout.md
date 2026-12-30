# 内联 SVG 的外层替换盒（#27 T3）

2026-12-30。衔接[静态子树](2026-12-30-svg-inert.md)和[表现属性](2026-12-30-svg-cascade.md)。

## 尺寸来源

[SVG 2 §7.6](https://www.w3.org/TR/SVG2/geometry.html#Sizing) 和
[§8.12](https://www.w3.org/TR/SVG2/coords.html#IntrinsicSizing) 将最外层 SVG
作为宿主文档的替换元素。LavaCat 继续使用 html5ever 的 SVG 命名空间和属性调整。
级联层允许 svg 的 width、height 表现属性使用非负无单位数。其余长度沿用 CSS
解析器。作者规则和内联样式都可以覆盖这些提示，普通 CSS 仍要求非零长度有单位。

页面复用 `lavacat-paint` 中 svgtypes 的 viewBox 解析器和坐标上限。只读取一个属性，
把正宽、高通过原有 `image_sizes` 表传给布局。这两个数提供比例，单位是 SVG
用户单位。内部图形、嵌套的 svg 和 HTML 集成点不会生成第二份替换盒或可断行文本。
本步骤无需解析 XML、加载网络资源或执行脚本，也不改变 IPC 和恢复格式。

## 布局

按 [CSS 2 §10.3.2](https://www.w3.org/TR/CSS22/visudet.html#inline-replaced-width)
和 [§10.6.2](https://www.w3.org/TR/CSS22/visudet.html#inline-replaced-height) 决定外部尺寸。

- 两个明确尺寸优先。有比例且只给一边时补出另一边。只有比例时用包含块可用宽度，
  无可用宽度的内在测量用 300px 作临时宽度。缺少比例的未定轴分别回退到 300px 和 150px。
- 行内元素每次测量都从计算值和本次可用宽度求值，保留零尺寸。块和弹性项保留百分比，
  将需要包含块的待定轴交由 taffy 处理。该库在叶节点约束后还会从比例推导高度，
  所以在交回尺寸时再次应用 `MAX_CSS_LENGTH`。两边确定时移除这一比例约束。
- 根据 [CSS Display 附录 B](https://drafts.csswg.org/css-display/#unbox)，
  外层 svg 使用 `display:contents` 时不把子树提升到宿主排版中。

`lavacat-layout` 默认启用 `svg`。三个使用布局的 crate 共享同一组 HTML 布局能力，
仅由 `lavacat-page/svg` 上拉内联 SVG 功能。关闭页面 SVG 时两个页面程序均可独立编译，
窗口无需链接 XML、SVG 解析器或 JavaScript 引擎。未新增第三方依赖。

## 验证与限制

- [固定 CSS Sizing 样例](../../crates/lavacat-jsrunner/tests/data/platform-wpt/README.md)
  验证 600px 的块与弹性容器中各五个目标。页面测试将同一文档的视口从 800px
  缩到 400px 再恢复，检查百分比、自动高度、零尺寸、极端比例、无效属性和嵌套。
- [SVG-5](../../tools/acceptance/pages/platform/svg-layout.html) 通过父盒的背景和紧随的橙条，
  检查点击改变容器宽度后的实际窗口。该用例检查外部几何，图形绘制和内部变换独立验收。
- 行内断行只传递可用宽度，行内百分比高度暂按未定处理。自动最小尺寸、复杂浮动、
  嵌套 SVG 视口和外部样式表中的几何属性完整语法仍有偏差。动画和 SVG 文本排版不在本轮范围。
