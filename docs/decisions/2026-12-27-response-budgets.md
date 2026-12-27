# #26 · 页面响应体预算的执行位置

页面已有每类资源的大小上限。以前在 `Response` 返回后才做检查，
超大正文会先被整读、缓存和录入恢复表。验收站 `/budget/large.html`
声明 10 MiB + 1 字节后关连接。之前页面将它归为网络错误，现在在读正文前报告超限。

## 选择

复用 reqwest 的阻塞响应和 `std::io::Read`，通过
`NetworkFetcher::fetch_bounded` 将页面预算传到网络层。
[Fetch 的 body 增量读取](https://fetch.spec.whatwg.org/#body-incrementally-read)
与 [RFC 9110 §8.6](https://www.rfc-editor.org/rfc/rfc9110#section-8.6)
允许对已知长度先做判断。HEAD 等无正文响应以传输层所知的实际 body 长度为准。
对未知长度、分块响应，在预算耗尽后只读一个探测字节以区分刚好到限与超限。
拒绝整份超限响应，避免把前缀当成完整资源执行。请求 deadline 覆盖读取期。

HTTP 缓存命中和 304 再验证都在克隆前检查本次预算。录制器将限制传给下层，
只记录成功响应。离线恢复按当前消费者的预算检查后才复制。Range 继续使用自己的接口。
请求 URL、上游错误文本和正文不进入错误类别。

## 兼容与限制

保留 `fetch`。已有内存实现可复用默认检查，任何新网络后端都须覆盖有界方法，
以免默认方法等到整读之后才拒绝。启用 fetch 的下游若穷举匹配 `NetworkError`，
需处理新增的 `TooLarge`。上限约束响应体的有效字节数，未覆盖解码后像素、分配器
容量、跨请求总量或进程 RSS。后续浏览器代理仍需独立执行每次请求与会话总量限制。

验证入口为 `cargo test -p lavacat-network -p lavacat-page -p lavacat-jsrunner`
及本地验收站 `/budget.html`。页面应继续执行页内脚本，超限文档应显示
“响应体超出预算”，后退后原页面仍可使用。
