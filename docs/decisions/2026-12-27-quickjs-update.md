# QuickJS 发行包的依赖与微任务检查点（#26）

2026-12-27，补充[引擎选型](2026-10-31-jsrt.md)。本轮变更限于
`lavacat-jsrt-rquickjs` 、JsRunner 发行包版本与依赖清单。退出条件是安全门禁恢复、脚本错误仍按
类别上抛、微任务顺序和两个引擎的进程测试及 HTML WPT 基线保持不变。

## 选型与边界

[RUSTSEC-2026-0709](https://rustsec.org/advisories/RUSTSEC-2026-0709.html)
要求使用 `rquickjs-sys >= 0.15.0`。该包随附 QuickJS-NG 源码，头文件报告的
引擎版本无法唯一标识其快照。用 Cargo.lock 中的包版本和校验和识别制品。
保持现有引擎与 ABI，采用上游同步发布的 `rquickjs`、`rquickjs-core`、
`rquickjs-sys` 0.15.0，避免维护私有 C 补丁或改换默认引擎。
[发行说明](https://github.com/DelSkayn/rquickjs/releases/tag/v0.15.0)
及仓库对应版本的 CHANGELOG 记录了本次接口变化。

三个包和随附的 QuickJS-NG 均为 MIT。默认仍只启用 std，顶层包声明 Rust
1.87，工作区下限仍为 1.90。锁文件没有新增包。检查新版本的 src 目录，
unsafe 仍集中在 core 的值和运行时封装、sys 的原生绑定中。适配层只调用
安全 API，DOM、页面和窗口不暴露引擎类型。该更新不提供 OS 沙箱。

## 微任务语义

[HTML §8.1 微任务检查点](https://html.spec.whatwg.org/multipage/webappapis.html#perform-a-microtask-checkpoint)
由 DOM 的任务泵调度。适配层在当前 Context 内调用 `Ctx::drain_jobs`。
Context 已持有 Runtime，失败时在同一上下文用 `JobError::into_value`
提取异常，避免嵌套获取运行时锁。引擎会持有少量最近的异常。
普通 Promise 拒绝仍由 Promise 处理。作业直接抛错时保留原有偏差，
报告首个运行时错误，余下作业留到下一检查点。异常缺少可读 message
或其 getter 抛错时使用固定消息，不把二次异常留在引擎中。

使用 `cargo test -p lavacat-jsrt-rquickjs --test jsrt_bindings` 验证异常、
后续作业和计时器顺序。JsRunner 版本提升为 0.1.11，让同引擎的新版按 SemVer 优先入选。
升级后必须重建独立 QuickJS 发行包并重新生成其清单。已经安装的旧二进制不会因为更新锁文件而改变。
