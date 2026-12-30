# 内联 SVG 的表现属性与 CSS 级联（#27 T2）

2026-12-30。依据 [SVG 2 §6.6](https://www.w3.org/TR/SVG2/styling.html#PresentationAttributes)、
[SVG 2 §13](https://www.w3.org/TR/SVG2/painting.html)、
[CSS Color 4 的 currentColor](https://www.w3.org/TR/css-color-4/#currentcolor-color)
和 [CSS Cascade 5](https://www.w3.org/TR/css-cascade-5/#preshint)。

## 级联与继承

- `lavacat-css` 的 `values` 解析静态 `fill`、`stroke`、`fill-rule`、
  `stroke-width`、`fill-opacity`、`stroke-opacity` 和 `opacity`。
  复用 cssparser 的 token、颜色及绝对长度解析。公共接口只含本项目类型。
- `cascade` 仅在 SVG 命名空间的元素上读取上述表现属性和既有的
  `color`、`display`。属性本身须无命名空间且局部名大小写完全匹配。
  每项只解析一个完整 CSS 值，拒绝额外声明与 `!important`。
  排序在普通 UA 规则之后、所有普通作者规则之前。特异度为零，
  即便作者样式表第一条是通配选择器也能覆盖它。
- 普通作者选择器、内联样式和重要声明仍走原排序。每次重算都从 DOM
  读取表现属性，单元素入口与整树入口一致。继承穿过 HTML 祖先。
  画笔保留 `currentColor`，供使用画笔的形状按自己的 `color` 解析。
  `color: currentColor` 取继承色。填充与描边的不透明度可继承，
  元素或组的 `opacity` 默认不继承，合成时只应用一次。

## 边界与验证

这些值只参与样式计算。关闭绘制和页面的 `svg` 仍可使用 CSS，
且不引入 XML 或 SVG 图像解码器。没有新增依赖、资源请求或脚本入口。
独立静态 SVG 文档仍使用原受限解码器。布局、形状到绘制指令的连接、
组透明度的像素验收分别验证。一般 HTML 的透明度合成仍未实现。

仅支持实色、`none` 和 `currentColor`，不支持 URL 画笔、上下文画笔、
相对或百分比描边宽度。沿用现有 `revert` 到初始值的偏差。
未声明的命名空间前缀继续拒绝。普通类型、类、ID、通配命名空间和组合选择器
可匹配 SVG 节点。此补丁不加入 `@namespace` 声明。

`cargo test -p lavacat-css` 覆盖继承、优先级、拒绝非法值和更改属性后的重算。
[固定版 WPT](../../crates/lavacat-jsrunner/tests/data/platform-wpt/README.md)
另外检查 `fill-rule` 的六个原生断言，与已有双引擎基线分开计数。
