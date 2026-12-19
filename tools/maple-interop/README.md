# MapleScenary 互操作验收（#16）

[MapleScenary](https://github.com/KittenWorlds/MapleScenary/tree/e4ce6e87c0aa92800fe80c8358b5a3555e36530a)
独立维护 Rust crate、动态库及 C 头文件，许可证为 LGPL-3.0-or-later。
按 #16 的仓库边界，LavaCat 只保留 Zig 消费端与验收配置。产品不链接或再分发该库。
JsRunner 的控制通道还需传递操作系统句柄，继续使用 ipc-channel。

在 Linux 上将上述提交检出到同级目录，安装 Zig 0.14.1 后运行：

```sh
MAPLE="$(cd ../MapleScenary && pwd)"
(cd "$MAPLE" && cargo build --release && cargo test --all-features)
zig build-exe tools/maple-interop/consumer.zig -I "$MAPLE/include" \
  "$MAPLE/target/release/libmaple_scenary.so" -lc -femit-bin=./consumer
LD_LIBRARY_PATH="$MAPLE/target/release" ./consumer
(cd "$MAPLE" && cargo bench --bench roundtrip -- --repeats 3)
```

验收覆盖 ABI 版本、消息类型与长度、借用载荷生命周期、环回绕和流式降级。
本次 Linux x86_64 实测两种模式各 1,025 次往返，库的 roundtrip 基准三次中位数如下。
结果受主机负载影响，不作为跨机阈值。

| 实现 | 64 B 延迟 (ns/op) | 64 KiB 吞吐量 (MiB/s) |
| --- | ---: | ---: |
| MapleScenary | 473 | 6030 |
| MapleScenary reserve | 377 | 7419 |
| MapleScenary 双进程 | 919 | 8342 |
| MapleScenary stream | 2780 | 2741 |
| ipc-channel | 1664 | 575 |

互操作 CI 在 Linux 实际收发，同时对 Apple Silicon、Windows GNU 和 Android arm64
做 Rust 交叉检查。桌面原生测试矩阵与发布归属上游；交叉检查未运行目标设备上的二进制。
