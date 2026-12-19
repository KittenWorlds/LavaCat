# JSRT 与宿主异步操作（#4、#22、#23）

依据 [HTML 事件循环](https://html.spec.whatwg.org/multipage/webappapis.html#event-loops)、
[媒体元素任务](https://html.spec.whatwg.org/multipage/media.html#media-element-tasks) 与
[WebAuthn §5.1](https://www.w3.org/TR/webauthn-3/#public-key-credential)。

每个 JsrtRuntime 有独立的请求表。引擎适配器把 Promise 回调留在当前 realm，
经 JsrtGate 提交操作、有限长 JSON 与宿主输入派发期间的激活位，得到非零 ID。
最多 64 个未结请求，单包 128 KiB，待取队列总计 1 MiB。窗口根据当前导航确定
安全上下文、origin、操作目标和权限。脚本数据无法声明使用哪个设备或来自哪个源。
消息内容不参与日志。对跨进程消息要在接收端再校验。

异步 I/O 只持有可发送的自有数据。宿主在任务间隙提交 HostCompletion，
泵每消费一个结果就执行微任务检查点。检查 ID 后先出表再调用适配器，防止
重入、重复结算与超时后的迟到回调。媒体属性更新在派发对应事件前进入 realm。
导航或实例替换释放旧的回调表和接收端，调用方按页面代数丢弃晚到结果。
激活位只覆盖宿主确认的实际输入派发，脚本 dispatchEvent 不建立激活。

引擎没有可跨线程安全移动的 DOM 或 Promise。这里沿用现有任务泵与标准库
容器，避免引入第二套 executor 或让 DOM 引用引擎、认证器、FFmpeg 和 UI 类型。

## Multiple engines and process transport

The DOM registry now owns the common JavaScript binding source, including
the private Promise settlement receiver. An adapter installs native functions
and supplies a JsrtRuntime. The page session installs the same CSSOM hooks,
runs the HTML script list and pumps jobs independently of engine choice.
The session-only build has no QuickJS dependency.

Use the existing **serde 1** derive stack (MIT/Apache-2.0, already used for
the runner protocol) in the DOM jsrt feature for the four owned host message
types. Serializing operation, realm-local number, activation bit and data
directly avoids two manually synchronized Web IDL enums. There is no serde
type in public fields and no serialization of the arena, closures or device
objects. The deserialized payload remains untrusted at the receiving broker.
