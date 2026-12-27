# 浏览器代理页面子资源（#26 T4）

接续[页面进程边界](2026-12-13-page-boundary.md)和
[响应预算](2026-12-27-response-budgets.md)。本轮只迁移 CSS、脚本、图片和
字体的 HTTP(S) 抓取。窗口仍负责导航、favicon、媒体 Range、剪贴板与认证器。
页面保留 DOM、脚本、布局、解码与系统字体匹配。此变更不提供 OS 沙箱。

## 能力与契约

以前每次打开页面都由子进程新建 reqwest client 和缓存。现在窗口的
控制线程持有 `ResourceBroker`，跨前台页面进程复用 HTTP 缓存。沿用
`NetworkFetcher`、ipc-channel 和现有的资源编排。在浏览器端另解析一遍
HTML/CSS 会引入两个加载清单和两套 URL 决策，也会破坏离线恢复的精确回放。
现有通用传输库不理解本项目的一次性 Open 事务与帧信用额，新增代码仅负责
授权通道、检查预算及转发字节。

* ABI 8 要求 `resource-broker-v1`。窗口和两套 runner 必须一起重建，分发
  时用最终二进制的 `--manifest` 重建 sidecar。ABI 7 包在握手时被拒绝。
* 每次 Open 由浏览器创建八对单向通道，对应页面现有的八路并发。
  子进程不能提交传输对象或回复通道。它只能发送带种类的 URL，
  浏览器根据 [Fetch 请求 destination](https://fetch.spec.whatwg.org/#concept-request-destination)
  构造无自定义头的 GET。响应只区分失败和成功正文，空正文也可成功。
  没有 header、Cookie、错误文本或重定向目标回传。
* 输入 URL 和规范化结果各限 64 KiB。浏览器检查 HTTP(S)、主机和 URL 凭据。
  [HTTP-redirect fetch](https://fetch.spec.whatwg.org/#http-redirect-fetch)
  处理非 HTTP(S) 和跨源凭据。这里使用更严格的项目策略，所有重定向都
  拒绝嵌入凭据，沿用十跳上限和环检测。自定义后端是受信的浏览器代码，
  也须检查中间跳并限制读取时间。
* 每次打开最多受理 4096 个描述符。URL 字节与已交付正文共用 256 MiB，
  并发结束时在创建映射前扣减，缓存命中也计入。单项限制为样式和脚本
  各 10 MiB、字体 20 MiB、图片 50 MiB，网络读取和映射前分别检查。
  总量约束交付量，不包含并发中的临时缓冲、HTTP 缓存或解码后像素。
* 打开成功、失败或超时都会撤销本次授权。每个工作线程只允许一个排队的
  后继事务。已在进行的 HTTP 读取可运行到十秒 deadline，过期则丢弃结果。
  恢复和切换引擎只从以资源种类和 URL 为键的原有离线资源包读取。
  仍沿用 64 MiB 恢复表上限，超限页面需要重新加载。

## 可核验范围

`lavacat-network/request` 只提供自有类型与接口。`fetch` 增加 reqwest。
CI 分别检查两个独立 runner 的 normal 依赖图和独立窗口的依赖图。
启用所有特性的测试程序与单文件调试后备程序会合并 Cargo 特性，不能用它们
证明操作系统拒绝网络访问。IPC 的底层消息存储也先于应用层描述符检查。
系统字体、环境、文件与系统调用隔离、站点策略和 SOP/CORS 仍需单独验证。

运行 `cargo test -p lavacat-jsrunner --features process-tests --test process`，
用浏览器进程内的测试传输检查两套引擎的四种请求和离线恢复。
本地验收站 `/broker.html` 加载后按 F6，比较切换前后 `/stats`。
`/budget.html` 用于确认超额子资源不会妨碍其余页面工作。
