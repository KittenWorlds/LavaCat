# 本地页面兼容基线 · 2026-12-29

本页记录 [#30](https://github.com/KittenWorlds/LavaCat/issues/30) 首批固定语料。
Linux x86-64 上 QuickJS-NG 和 Boa 各跑 20 页，三轮均为 **40/40 ok**。
同机三轮对应的 PNG 逐字节相同，除耗时和内存外的观测值全部相同。
`ok` 只代表该页列出的断言通过。完整交互仍按[窗口验收清单](../tools/acceptance/README.md)执行。

## 复现

使用支持 [Linux 页面隔离](decisions/2026-12-28-linux-page-isolation.md) 的主机，
安装 Rust、Node.js、Python 3.9+、Noto CJK 和 [CI 所列系统库](../.github/workflows/compat.yml)。
在仓库根目录依次执行以下命令。脚本会启动仅监听 `127.0.0.1` 的验收站，使用系统分配的端口。

```sh
bash tools/acceptance/linux-probe.sh
python3 -B -m unittest discover -s tools/compat -v
python3 tools/compat/observe.py
```

最后一条命令会打印新建的 `.workbuddy/compat-*` 目录。
也可用 `--output DIR` 指定尚不存在的目录，防止误用旧截图。
`summary.md` 逐页列出结论和性能，`report.json` 保存原始计数，
`quickjs-ng/` 和 `boa/` 各含 20 张 1000 × 600 首屏 PNG。
[工作流](../.github/workflows/compat.yml) 在相关文件推送、面向 main 的 PR 和手动触发时运行。
进入默认分支后，每日 UTC 19:23 运行，Job Summary 和保留 14 天的 artifact 用于追溯退化。

## 断言和判定

[local.json](../tools/compat/local.json) 是路由、断言下限和预期等级的唯一清单。
目前没有豁免。降低某页的预期必须在清单中填写 `reason` 并接受代码审查。
任何实际等级低于清单的情况都会在写完报告后以非零状态退出。
缺少任一引擎的任一页面、重复记录或者采集进程中断都会使任务失败。

| 分组 | 固定页 ID | 关键观测 |
| --- | --- | --- |
| 导航与编码 | core、relative、gbk、redirect | 主页和跳转落点有图像，检查相对路径目标页及 GBK 中文 |
| 样式与浮动 | paint、decoration、zoom、float | 页面有绘制内容，特征文字进入布局树 |
| 字体 | font、font-missing、font-retry | 正常字体与 404 页面可读，缓存命中和重试次数另由窗口专项验证 |
| 图片 | raster | 首屏同时存在 PNG、JPEG、GIF 和 WebP 四个图片槽 |
| 滚动与裁剪 | nested、clip、scrollbar、tile-cache | 双层区域、裁剪页文本、滚动区域及长文重绘 |
| 脚本 | script、events | 脚本动态创建完整文本，事件示例页首屏可读、整页可滚动 |
| 浏览器资源代理 | broker、budget | 外部脚本更新文字、图片到达，超限资源被拒后内联脚本仍能更新结果 |

- **ok** 要求引擎握手与目标相符，首帧有非空绘制、完整计数和截图，
  页面布局含目标文本、图片及指定的滚动区域，并且脚本错误数为零。
- **degraded** 表示产帧成功，但缺文字、图片、滚动能力，或出现脚本错误。
  `script`、`broker`、`budget` 要求一个布局文本框的完整内容匹配。
  共享帧把各行可见文字拼接，折行处的 ASCII 空格可能丢失。匹配只允许省略预期里的
  ASCII 空格，不能更改其他字符或匹配一段说明的子串。K5 另测窄盒折行、取消插入和错误文字。
  预算页说明文字也引用“页面内脚本正常”。回归测试移除内联脚本并保留说明文字，
  两个引擎都必须报告 `degraded / missing text`。
- **broken** 包括 60 秒超时、探针失败、引擎不符、关键指标缺失、空白帧或截图不完整。
  脚本不上传页面日志、进程环境或用户文件。

## 观测范围与首轮数字

三个独立的 Cargo 构建分别生成两个引擎可执行文件和只启用 `window` 的调试示例。
[示例](../crates/lavacat-chrome/examples/local_compat.rs) 只在 Linux 调试构建中运行，
每页启动新的强制隔离进程。浏览器通过 `fetch_main` 和单源 `ResourceBroker` 供给页面，
用 `RenderThread` 绘制共享帧。没有授予设备、凭据或公网访问权限。
发行窗口不包含这个入口，现有[默认导航限制](decisions/2026-12-27-unsandboxed-navigation.md)保持生效。

| Linux 调试构建 | 首帧中位数 | 可滚动页数 | 单页滚动 p95 范围 | 最高页面 RSS |
| --- | ---: | ---: | ---: | ---: |
| QuickJS-NG | 970 ms | 5 | 278–445 ms | 141804 KiB |
| Boa | 930.5 ms | 5 | 231–429 ms | 143468 KiB |

首帧包括进程启动、隔离核验、导航、布局和首次 CPU 光栅化，截止到取回像素。
可滚动页对同一帧执行 20 次重绘，每步最多 96 CSS px，升序第 19 个样本为 p95。
无整页滚动时为 `null`。页面 RSS 读取已核验 PID 的 `VmHWM`，
不包含浏览器和 GPU 内存。耗时及 RSS 只记录，不作为门禁。

两端本轮均未报告脚本错误或水平越出视口超过 1 CSS px 的布局框。
`secondary_font_glyphs` 是首屏非零字体槽的 glyph 数，无法精确说明系统字体回退原因。
当前只记录脚本错误数，完整控制台事件和表格降级统计尚未接入。
此处未测窗口输入、浏览器像素一致性或公网可用率。

## 对后续任务排序的影响

1. [#26 可信边界](https://github.com/KittenWorlds/LavaCat/issues/26) 仍为 P0。
   本次样本全部来自受控回环源。Windows 页面进程接入与长时稳定性仍需独立证据。
2. [#28 WPT 和 CSS](https://github.com/KittenWorlds/LavaCat/issues/28) 优先添加细粒度断言。
   现有四页样式样本能证明首屏存在，无法检出级联值或动态伪类错误。
3. [#27 SVG](https://github.com/KittenWorlds/LavaCat/issues/27) 可与 WPT 并行。
   当前图片页只覆盖四种位图，后续要为内联图标、外部 SVG 和 favicon 分别设判据。

50 个公网页面的定版快照、表单和 RTL 等补充语料、连续两周的夜间记录仍待完成。
接入快照前要确认来源、再分发权限和离线资源边界，并保持公网脚本限制。
