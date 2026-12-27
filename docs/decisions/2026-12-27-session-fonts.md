# K4-3 · 页面进程更换后的字体复用

窗口每次导航建立独立的页面进程。原有 `FontOrchestrator` 的 URL 集合只能
阻止同一进程内的重复注册。用验收站打开 `/broker.html`，再打开 `/font`
并按 F5，原版依次请求同一字体 1、2、3 次。首次加载后，浏览器现在保留
已确认注册的字体字节，三个步骤的累计次数均为 1。

## 归属和限制

* 在[浏览器资源代理](2026-12-27-resource-broker.md)内复用字节。每页按自己
  的 [CSS Fonts §4](https://drafts.csswg.org/css-fonts-4/#font-face-rule)
  描述符重新注册，页面保留 fontique 校验与整形。浏览器不解析字体。
* 缓存键由浏览器取文档最终地址的 [HTTP(S) 源](https://url.spec.whatwg.org/#concept-url-origin)
  和规范化的字体 URL 组成。来源不透明、有凭据、响应重定向或正文为空时不入表。
  HTTP 缓存继续处理 Cache-Control、验证器、过期时间与 Vary。
  不对这些响应另加会话寿命。无显式策略时的会话复用是项目 K4-3 的有限策略。
* 原 HTTP 缓存无法知道子进程是否成功注册字体。为避免对所有无缓存头的资源
  推断新鲜度，用标准库 VecDeque 保存窗口会话内最近使用的字体。
  最多 32 项、合计 32 MiB，命中仍计入当前页面的传输预算。
  每次导航的暂存表单独遵守相同上限。达到上限或未命中时沿用普通字体抓取流程。
* ABI 9 的 `resource-broker-v2` 在每份合格字体正文旁附加一个候选位。
  页面仅在该 URL 注册成功时回传确认位。浏览器检查首帧后，从这次导航
  暂存的原始响应中选取条目。页面没有向缓存写入自定义 URL 或字节的接口。
  超时、未确认、404、损坏或被拒绝的字体不会进入会话表。
  切换引擎和恢复仍读取离线包，两套引擎与窗口须按相同 ABI 重建。

## 验收

`cargo test -p lavacat-jsrunner --lib controller::broker` 覆盖容量、逐出、
未确认条目、HTTP 策略和预算。`--features process-tests --test process`
验证两个独立引擎切换文档时的同源复用、跨源隔离与失败重试。
[窗口验收](../../tools/acceptance/README.md)在真实地址栏中复现 K4-3 至 K4-5。
