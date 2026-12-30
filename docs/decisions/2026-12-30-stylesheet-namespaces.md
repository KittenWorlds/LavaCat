# 样式表内的 SVG 命名空间选择器（#27）

2026-12-30。依据 [CSS Namespaces 3 §2–3](https://www.w3.org/TR/css-namespaces-3/)
和 [Selectors 4 §5.3](https://www.w3.org/TR/selectors-4/#type-nmsp)。

## 作用域

`@namespace s "http://www.w3.org/2000/svg";` 让同一份样式表随后的
`s|circle` 仅匹配 SVG 圆形。前缀区分大小写。未声明的前缀继续按错误恢复处理，
无效选择器所在的样式规则被舍弃。HTML 中的同名元素不会命中以上规则。
无前缀声明设置默认命名空间，影响类型和隐式通配选择器，不改变无前缀属性的含义。
同一前缀或默认绑定以最后一次有效声明为准。

- 复用 cssparser 的 at-rule、标识符与 URL 或字符串令牌。仅在完整无块规则解析成功后绑定，
  允许前置注释与空白。有效样式规则、`@media` 或 `@font-face` 后不再接受绑定。
  既有 `@import` 仍跳过，不引入任何请求。
- 每份样式表有独立解析器。通过 selectors 的命名空间回调提供名称，
  命中的 `@media` 块继承外层绑定。嵌套声明继续拒绝。DOM 查询使用空绑定。
- 包括 `url(...)` 在内的名称均按原始字符串标识，不解析相对地址、不规范化、
  不访问文件或网络。长名称使用共享字符串，避免同一绑定在大量选择器中重复分配。
  沿用 `selectors` 和 `stylesheets` 两项特性，未引入外部依赖。

## 验证边界

CSS 单测使用 HTML 解析器实际生成的 HTML、SVG 和 XLink 命名空间。
[WPT 门禁](../../crates/lavacat-jsrunner/tests/data/platform-wpt/README.md)
取固定输入中的原样式表，按已核对的目标元素命名空间检查背景计算值。
独立 XML 导航、CSSOM 规则编辑、外部样式表导入与渲染像素不在此补丁范围。
