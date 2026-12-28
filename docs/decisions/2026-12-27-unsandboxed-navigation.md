# 未接入操作系统沙箱时的窗口导航策略（#26 T6）

2026-12-27，适用于 `lavacat-chrome` 的 `window` 入口。

## 边界和决定

当前独立二进制、帧校验与崩溃恢复并不能保证页面进程没有宿主能力。
单独的探针也无法证明随后启动、切换、提升和恢复的每个进程都已受限。
默认仅允许内部空白页和浏览器自己的固定提示。未授权的地址在取文档前被拒绝，
不会把原地址、响应或原始页面的脚本送给页面进程。历史保留用户输入，拒绝页
使用 `about:blank`，安全上下文为假，旧世代的完成通知仍按原流程丢弃。

[Secure Contexts §3.1](https://www.w3.org/TR/secure-contexts/#is-origin-trustworthy)
可判断某个源是否可能可信，但该判断不证明解析器或脚本执行环境已隔离。
只禁用 JavaScript 也不能隔离字体、图片、样式表与 HTML 解析。要放开公网，
须先验证当前进程和每条恢复路径的实际沙箱状态，再按安全上下文独立决定脚本权限。

## 本机验收

仅在 Cargo 开发配置且有调试断言时读取一次 `LAVACAT_ACCEPTANCE_ORIGIN`。
值必须恰为 `http://127.0.0.1:端口` 或 `http://localhost:端口`，端口为
1 至 65535 的十进制规范写法。两者互不替代。只在自己控制的本机服务上使用，
不要让该服务代理外部内容。未设置、值非法或 release 配置时一律关闭。
窗口向控制台提示验收状态，未授权导航显示“网络访问受限”。

* 网络 facade 复用 reqwest 的 URL 解析、显式解析器覆盖和重定向回调。
  [URL §4.7](https://url.spec.whatwg.org/#concept-url-origin) 负责规范化与源比较。
  现有库不决定浏览器的验收范围，`LocalAccess` 只保存获准的单个回环端点。
  本地客户端禁用代理，将 localhost 固定到 127.0.0.1，拒绝带凭据的地址。
* 主文档、图标、媒体 Range 与子资源代理按同一不可变策略构造客户端，各自保留
  原有超时、缓存和响应预算。每次首跳和 [Fetch §4.5](https://fetch.spec.whatwg.org/#http-redirect-fetch)
  重定向均在连接之前检查。安装文档时复核最终来源和安全上下文。
* 窗口不从页面、命令行 URL 或 IPC 接收策略。直接调用 `Worker::spawn`、
  `RunnerController`、通用 `ReqwestFetcher` 的嵌入方仍各自负责输入信任决策。
  [Linux 页面隔离](2026-12-28-linux-page-isolation.md)在窗口层另行验证，
  不会自动开放网络或使其他平台获得相同的系统级隔离。

## 回归

运行网络层 `access::tests` 和窗口 `app::tests_session`。在 Linux 的独立 Xvfb
下运行 [窗口验收流程](../../tools/acceptance/README.md)，检查默认零请求、
本机脚本执行与跨源脚本跳转被拒绝。发布包另查相同环境变量不会打开回环入口。
