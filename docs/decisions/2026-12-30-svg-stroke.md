# SVG 描边端点与连接样式（#27 T4）

2026-12-30。沿用[内联图形](2026-12-30-inline-svg-paint.md)与
[受限静态图像](2026-12-30-svg-document.md)的能力和预算边界。

## 属性与绘制

按 [SVG 2 §13.5.4](https://www.w3.org/TR/SVG2/painting.html#LineCaps) 和
[§13.5.5](https://www.w3.org/TR/SVG2/painting.html#LineJoin) 处理
`stroke-linecap`、`stroke-linejoin` 和 `stroke-miterlimit`。三者均可继承，
初始值分别为 butt、miter 和 4。CSS 声明与 SVG 命名空间的表现属性共用
cssparser 和既有级联，包括全局关键字与无效值回退。保留小于 1 的非负斜接比。
静态 XML 只走既有受限的表现属性入口，由 svgtypes 读取数值。无法解析的描边属性
使这张静态图像整体回退。没有增加 XML 脚本、样式表或资源解析入口。

终点形状和转角独立于颜色、不透明度与视口坐标。页面在得到计算值后传递
paint 的强类型实线描边。静态 XML 在继承后构造同一类型。两条路径都复用
vello_cpu 的 kurbo 描边器，它负责线帽、斜接和曲线展开，无新增依赖。
支持平头、圆头、方头，以及斜接、圆角、斜切。斜接超过给定比值时回退为斜切。
kurbo 尚无 miter-clip 和 arcs，CSS 保留两种计算值，绘制时分别近似为 miter 和 round。
零长度子路径的圆头与方头、虚线、标记和非缩放描边仍待实现。

## 成本和验收

宽度与斜接比必须有限且非负。变换前后都沿用宽度 1024 的上限。对斜接还要求
宽度乘斜接比不超过 4096，保持原本初始斜接比对应的界限。构造任何描边命令前先校验，
失败丢弃目标图像。其他图像与原有页面场景预算不变。未修改消息格式和 ABI。

- [原始固定 WPT](../../crates/lavacat-jsrunner/tests/data/platform-wpt/README.md)
  的 29 条描边断言只检查声明和计算值。
- [SVG-7](../../tools/acceptance/pages/platform/svg-stroke.html) 同时展示三种线帽和三种转角。
  点击切换第一条线的端点及第一处斜接的上限，另外两列应保持不变。
  `cargo test --locked -p lavacat-jsrunner --features process-tests --test process svg_inline::`
  检查 QuickJS 和 Boa 页面帧、点击样式变化、旧帧与页面进程恢复。
  Linux 窗口验收另取最终屏幕像素，复查两次点击后的端点和转角。
