# 静态 SVG 图标的路径与隔离边界（#27）

2026-12-30，依据 [SVG 2](https://github.com/w3c/svgwg/tree/d34127e2c13bd29b46735ec152617db995210cd6/master)
的 [secure static mode](https://www.w3.org/TR/SVG2/conform.html#secure-static-mode)、
[路径](https://www.w3.org/TR/SVG2/paths.html)、[坐标](https://www.w3.org/TR/SVG2/coords.html)和
[绘制](https://www.w3.org/TR/SVG2/painting.html)。

## 决策

`lavacat-paint` 的 `svg` 特性启用 `svgtypes` 和已有的 CPU 后端。
头一个补丁接收已选定颜色的路径数据，不接收文档、URL 或文件名。
`svgtypes::PathParser` 处理语法、相对指令和隐式重复的分词。
本层把逐条指令映射为 kurbo 路径，使用 kurbo 的弧线转换和 vello_cpu 的填充、描边。
所有依赖类型留在 paint 内。独立工作线程隔离光栅化，失败只报告错误类别。
只输出自有的非预乘 RGBA8 图像，后续可经已有 DrawImage 和受预算约束的图片资源传输。
共享帧 ABI、浏览器权限、地址栏网络限制保持不变。

使用流式映射是为了在弧线细分之前限制换算后的半径，在每次追加时限制段数。
`svgtypes` 0.16.2 的 `SimplifyingPathParser` 在返回首个细分结果前已将整条弧线
写入私有缓冲，`kurbo::BezPath::from_svg` 一次构造完整路径，两者均不提供中途限额回调。
此处只维护当前点、子路径起点和光滑曲线的控制点，数字、指令语法和曲线算法仍交给依赖。

## 比选与复核

在项目 `a1cd176` 锁文件的副本上用两个独立最小清单运行 `cargo tree -e normal`。
按各自生成的锁文件对比包名和版本，计数包含平台条件依赖，不等同于最终二进制大小。

| 方案 | 维护和许可 | 依赖差异及边界 |
| --- | --- | --- |
| [svgtypes 0.16.2](https://github.com/linebender/svgtypes/tree/90a7f12f898dc69cabe98f6c2fd105ae52747919) 加已有 kurbo、vello_cpu，后续 XML 候选 roxmltree 0.21.1 | Linebender，2026-11-04 发布，MSRV 1.85。MIT 或 Apache-2.0 | 最小清单加入 svgtypes 和 roxmltree 后共 11 个依赖包版本，仅新增 svgtypes。使用已锁定的 kurbo 0.13.1 和 siphasher 1.0.4。本次尚不添加直接 XML 依赖。 |
| [resvg / usvg 0.51.0](https://github.com/linebender/resvg/tree/b923c756ac3fbbbac9d456a1485bdd8158438b7f) | Linebender，MSRV 1.89，MIT 或 Apache-2.0 | 关闭 resvg 默认特性后 41 个依赖包版本，其中 16 个新增或版本不同，包括 tiny-skia 0.12 和 filtra。独立图片可利用完整转换，但需另行接入宿主 DOM 的选择器、继承和 currentColor。 |

两套直接解析依赖及 roxmltree 均声明 `forbid(unsafe_code)`，传递依赖仍有 unsafe。
对候选包的 src 目录做源码核对，既有 arrayvec、smallvec、siphasher 等使用底层内存操作，
另一方案的 tiny-skia、rgb 和 SIMD 库也包含 unsafe。新增包许可均在现有白名单内，
包括 tiny-skia 的 BSD-3-Clause。项目的 cargo-deny、cargo-about 和声明注入流程照常执行。

usvg 的常规字符串入口启用 DTD，默认图片字符串解析器会尝试读取路径。
使用时需要显式替换资源解析器、关闭系统字体和压缩输入，并提前验证 XML 与复杂度。
本轮只支持静态图标，复用已有的栅格管线能避免在浏览器内引入另一套资源请求规则。

## 接入条件与偏差

- 未来外部图片依然只由浏览器代理取字节。XML 在页面侧按 UTF-8 解析，禁用 DTD、
  实体解析器、脚本、事件属性、链接、外部资源和嵌套图片。先限制字节、节点、深度和总输出。
  图标也须遵守此边界，不能简单在浏览器侧的通用图片解码器开启 XML。
- 内联 SVG 使用现有命名空间 DOM，表现属性排在普通作者规则之前且优先级为零，
  currentColor 取元素计算色。保留独立的 viewBox、布局、样式和失效验收。
- 首批只提供单一图标坐标系中的实色填充、两种填充规则和默认平头尖角描边。
  非法路径整条丢弃，不呈现错误点之前的片段。外部 SVG、favicon、DOM、
  CSS 接入、变换、线段样式、文本、动画和滤镜均不由本补丁实现。
- 单图标路径源总量最多 256 KiB，每个展开段及隐式移动各计一段，
  起终点重合而省略的弧仍计一段，图标内所有路径合计最多 4096 段。
  各坐标绝对值与换算半径最多 16384，线宽最多 1024。渲染目标每边最多 4096px，
  面积最多 1,048,576 像素。
- 预算是实现上限，不能据此推断公网内容已可用。后续绑定到页面时还需设置跨图标的总预算。
