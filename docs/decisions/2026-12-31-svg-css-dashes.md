# 内联 SVG 的 CSS 虚线与使用值（#27 T4、T6）

2026-12-31。接续[表现属性级联](2026-12-30-svg-cascade.md)和
[静态图片的虚线预算](2026-12-30-svg-dashes.md)。

## 范围和分层

按 [SVG 2 §13.5.6](https://www.w3.org/TR/SVG2/painting.html#StrokeDashing)
分别继承 `stroke-dasharray` 和 `stroke-dashoffset`。内联 SVG 的表现属性、
作者样式与 style 属性沿用 CSS 层的优先级、无效声明和 CSS-wide 关键字规则。
复用 cssparser 的 token、已有的长度换算和级联。静态 XML 的长度解析器缺少
CSS 优先级、字号和初始包含块信息。kurbo 只接受数值，无法决定 CSS 使用值。
因此只在 CSS 层维护有界类型，页面适配器传递数值，绘制层沿用原有曲线分割、
填充、图层和线帽逻辑。没有引入新依赖、IPC 字段或读取权限。

## 计算值与限额

- 用户单位与 px 等价。支持绝对单位、em、rem、ex、vw、vh、vmin、vmax。
  相对字号在声明元素处换算后继承。依照 [CSS Values 4 §6](https://www.w3.org/TR/css-values-4/#lengths)，
  缺少 x 高度度量时以 0.5em 估算 ex。缺少 CSS 视口时保留视口单位，绘制时若仍无从求值则回退。
- 百分比保留至绘制。使用 [SVG 2 的归一化对角线](https://www.w3.org/TR/SVG2/coords.html#Units)
  计算比例基数。存在 viewBox 时使用其宽高，否则使用图像视口宽高。
  宽高平方和的一半开方后乘以百分比，再施加已有几何变换。
- 列表接受空白或逗号分隔。非法项使整条声明失效，偏移允许负值。
  解析只保留前 32 项，继续校验余下语法。合法超长列表保留超限标记参与层叠，
  避免意外退回较低优先级的实线。继承共享不可变序列，`SvgStyle` 改为 Clone，
  读取样式时借用即可。
- 可见描边才请求虚线使用值。单个绝对值不超过 16,384，图形解析、曲线展开、
  虚线步数与线帽共用每幅图 4,096 段上限。过密或超限时丢弃该图的全部绘制结果，
  已花费的页面批次额度仍计入。同页后续图像在剩余额度内继续绘制。
  外部 XML 的语法与限制保持原样，未增加脚本、DTD、外部实体或网络入口。

## 验收和缺口

[SVG-9](../../tools/acceptance/pages/platform/svg-dashes-inline.html) 与 SVG-8 初始图案相同。
点击后第一行左移 8px，第三行的实段缩到 4px。再次点击恢复。Linux 窗口比较实段、
间隔及圆点像素和请求计数。`cargo test --locked -p lavacat-jsrunner --features process-tests --test process svg_inline::`
验证两个 JS 引擎点击、旧帧不可变及页面进程恢复。

[六份固定 WPT 原件](../../crates/lavacat-jsrunner/tests/data/platform-wpt/README.md)
由 `platform_wpt` 在本地校验摘要，原生断言 39/53。另 14 项正向用例依赖 `calc()`。
尚未验证 CSSOM 序列化、完整 WPT 脚本或 pathLength。单独记录这些结果。
