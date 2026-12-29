# 文档源与跨源访问的归属（#29 T3）

本决策约束后续实现。现有窗口继续执行[受限导航](2026-12-27-unsandboxed-navigation.md)。
默认网络关闭。调试时也只允许一个显式回环源。当前没有面向脚本的 fetch、XHR、
Cookie jar 或 CORS 许可路径。本决策不改变 ABI 9、传输配置或页面权限。

## 浏览器确定源

依照 [HTML 源模型](https://html.spec.whatwg.org/multipage/browsers.html#origins)
和 [URL §4.7](https://url.spec.whatwg.org/#concept-url-origin)，浏览器持有
每个已提交文档的源和访问策略。页面进程保管该文档的 DOM、脚本环境和布局。
同一进程可容纳多份互相独立的文档。不能用进程号、节点编号或资源缓存命中来证明同源。

* 浏览器检查首跳、每个重定向和最终响应。成功提交的网络文档使用最终 URL 的
  scheme、规范化 host 和 port。默认端口归一化。路径、查询和片段不参与比较。
  地址栏编辑文本、最初请求的 URL、页面报告的 base URL 和 HTML 的 base 元素
  都不能改写授权依据。嵌入用户名或密码的网络地址按项目策略拒绝。
* 复用 [lavacat-network 的 Url::anonymous_http_origin](../../crates/lavacat-network/src/lib.rs)
  和已有 [url 依赖](2026-10-31-url.md)。仅当两边都有有效的 HTTP(S) 元组且相等时
  才可据此认定同源。两个缺失值、两个字符串 `null` 都不能证明同源。
  当前没有父窗口或 opener 继承关系。内建空白页、拒绝页和失败页不取得原请求的
  权限，彼此独立。未实现 blob URL 仓库与创建者校验前，不接受其内嵌地址作为文档授权。
* [会话安装](../../crates/lavacat-chrome/src/app/session.rs)已按导航代次丢弃过期通知，
  清空旧任务与设备状态，检查最终 URL。接受文档后，凭据服务从浏览器保管的地址重新绑定。
  后续异步脚本请求也须绑定浏览器持有的文档和执行环境代次。换页、关闭、失败安装、
  替换执行环境时撤销旧请求和回包权限。恢复只使用此前提交的文档资料，
  不接受来自检查点的授权，不重发有副作用的操作。
* 单文档查询只访问当前运行时绑定的树。脚本不能指定另一文档或直接取得宿主对象。
  增加跨文档引用之前，须在宿主校验目标文档身份、有效代次和同源关系。即使在同一
  调试站点，文档之间也不能借用设备批准或用户激活。

## 网络与脚本可见性

[匿名子资源代理](2026-12-27-resource-broker.md)只服务装载阶段的指定资源。
它把正文交给页面解码，不提供可供脚本读取的通用响应。现有窗口的单源约束
仍然优先。未来扩大网络范围前，须分开检查发送权限、请求模式和响应可见性。

| 用途 | 开放前的条件 |
| --- | --- |
| 脚本同源读取 | 浏览器依据已提交源与请求 URL 校验。same-origin 模式拒绝跨源，重定向逐跳重新检查 |
| 脚本跨源读取 | 按 [Fetch 的 CORS 协议](https://fetch.spec.whatwg.org/#http-cors-protocol) 检查请求、预检和实际响应。页面不能自行指定 Origin、Cookie 或传输凭据 |
| 图片、经典脚本、样式表 | 按 destination 和 crossorigin 选择模式。no-cors 的跨源响应不得变成脚本可读的正文、像素、规则或响应头 |
| 字体 | 按 [CSS Fonts 字体获取](https://drafts.csswg.org/css-fonts/#font-fetching-requirements) 使用匿名 CORS。缓存复用也必须满足当前来源与请求模式 |
| 登录、表单、Cookie | 浏览器独占 Cookie 存取和凭据策略。站点、Cookie 域与源分别判断。不得把匿名缓存直接复用于带凭据的请求 |

[预检](https://fetch.spec.whatwg.org/#cors-preflight-fetch)由浏览器生成，
校验状态、允许源、方法和请求头后才能发送需要许可的实际请求。简单请求可能已经到达服务端，
其响应仍需通过 [CORS 检查](https://fetch.spec.whatwg.org/#cors-check)。
携带凭据的模式要求精确允许源和 `Access-Control-Allow-Credentials: true`，
不接受通配源。响应头按可见列表过滤，Set-Cookie 不向脚本暴露。失败向脚本返回
网络错误，不回传后台诊断或受保护正文。CORS 不能替代发送前的网络限制。

## 验收顺序

现有元组与导航测试在本地运行，引用的测试域名只传入 URL 解析器。

```sh
cargo test --locked -p lavacat-network --no-default-features --features resolve
cargo test --locked -p lavacat-network access::tests
cargo test --locked -p lavacat-chrome --features test-authenticator --lib app::tests_session
```

后续先用浏览器侧可记录的受控传输核对不同协议、主机、端口、跨源重定向、
凭据与通配源、预检允许和拒绝、普通响应拒绝、缓存分区及过期回包。分别统计
实际请求次数和可读结果，不能只检查脚本报错。保持窗口默认拒绝网络的反例。
这组矩阵完成前不接入脚本 fetch 或 XHR，也不对外宣称有完整同源隔离或 CORS 支持。
