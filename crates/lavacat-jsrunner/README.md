# JsRunner process prototype

The page process owns DOM, script execution and layout. The controller receives
frames over shared memory, then validates and retains a bounded private copy.
Readers share that copy until the last one releases the frame credit.

```rust,no_run
use lavacat_jsrunner::RunnerController;
use std::time::Duration;
let mut runner = RunnerController::spawn("target/debug/lavacat-jsrunner-quickjs", Duration::from_secs(5))?;
runner.create_context("<p id='message'>before</p>", "p{line-height:24px}")?;
runner.evaluate("document.getElementById('message').textContent = 'after'")?;
let frame = runner.layout(400.0, 300.0)?;
for node in frame.nodes() {
    println!("{:?}: {}", node.rect(), node.text());
}
# Ok::<(), lavacat_jsrunner::RunnerError>(())
```

Build with `cargo build -p lavacat-jsrunner`. Run native IPC tests with
`cargo test -p lavacat-jsrunner --features process-tests --test process`.
Controller-only builds use `--no-default-features --features controller`.
The executable's stdout is private bootstrap data, not a user CLI.

The context API above restores DOM data without replaying scripts. Browser pages
use an offline resource pack and bounded [page checkpoints](../../docs/decisions/2026-12-18-browser-runtime.md).
The [shared frame protocol](../../docs/decisions/2026-12-13-shared-frames.md)
keeps the controller's recovery copy private across process replacement.
`RunnerController::spawn` assumes a trusted process. The Linux window requires
[OS isolation](../../docs/decisions/2026-12-28-linux-page-isolation.md).
