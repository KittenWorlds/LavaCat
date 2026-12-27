# Trust boundary for untrusted page processes (#26)

Date: 2026-12-27. Status: proposed (round scope in `goal.md`, tracked by #31 / `todo.md`).

## Context

The current runner architecture isolates one page per process and publishes
immutable shared frames with three acknowledged credits
([page ownership](2026-12-13-page-boundary.md),
[browser transactions](2026-12-18-browser-runtime.md),
[shared frames](2026-12-13-shared-frames.md)). This is **crash isolation
between trusted processes**, not a security boundary: the shared-memory mapping
has no OS seal, `RunnerController::spawn` launches the distribution with
inherited environment and no OS sandbox, and
`crates/lavacat-jsrunner/src/runtime/browser.rs` constructs a
`CachedFetcher<ReqwestFetcher>` **inside the page process**. Script, HTML/CSS
parsing, font shaping and image decoding all execute on untrusted input in that
same process with ambient network, filesystem and environment access.

Existing size ceilings (10 MiB document, 50 MiB image, 20 MiB font, 16 MiB frame
and checkpoint, 64 MiB / 4096-entry resource pack, three frame credits) are
resource-hygiene defenses, not an isolation mechanism. Every limit that relies
on the page process policing itself is bypassable once content escapes the
script realm.

## Trust levels

| Level | Principal | Privileges |
| --- | --- | --- |
| T0 | Browser process (`lavacat-chrome` UI + orchestration worker) | Full host access: network, clipboard, WebAuthn/CTAP, media decoder, window, process spawning |
| T1 | Page service binary (QuickJS / Boa distribution) | Verified local executable selected by `distribution::verify_installed`; **no ambient OS capability** once sandboxed |
| T2 | Web content (HTML, CSS, JS, fonts, images, media metadata) | Runs inside T1 only; can influence T0 solely through validated, bounded IPC requests |
| T3 | Device sessions (platform authenticator, CTAP HID, audio output) | Owned and brokered by T0; never handed to T1 |

T2 is untrusted by default, including localhost and accepted local files. T1's
binary identity is established before spawn; content cannot choose or rewrite
the executable path (already enforced by the page-boundary ADR).

## Assets

- **Credentials and identity**: cookies, WebAuthn credentials, origin/secure
  context, network identity (IP, TLS decisions), clipboard contents.
- **Host resources**: local filesystem, environment variables, child processes,
  system font files (read-only), GPU/window surface, CPU time, memory, FDs.
- **Page integrity**: arena DOM, JS heap, shared frame and checkpoint mappings,
  event/transaction ordering, frame credit accounting.

## Capability audit (current state)

| Capability | Current owner | Target after #26 |
| --- | --- | --- |
| HTTP fetch (`ReqwestFetcher`, `CachedFetcher`) | T1 (`runtime/browser.rs`) + T0 (`app.rs`) | **T0 broker only**; T1 receives an IPC-backed `NetworkFetcher` implementation |
| Clipboard (`arboard`) | T0 (`selection.rs`) | T0, unchanged |
| WebAuthn / CTAP / device sessions | T0 (`webauthn.rs`, broker) | T0, unchanged |
| Media decode | External native worker spawned by T0 | T0, unchanged; T1 only receives slot IDs |
| Filesystem / env | Inherited by T1 at spawn | Denied, except explicitly passed read-only font bytes or allowlisted system font directories |
| Fonts / shaping | T1 (`fontique` system font lookup) | T1 reads only sandboxed allowlisted system font bytes or broker-supplied faces |
| Shared memory frames / checkpoints | T1 publishes, T0 maps | Explicit handles passed by T0; OS seal via sandbox handle rules + existing rkyv validation |
| Process / memory / CPU / FD | Unbounded by OS | T0-enforced hard ceilings via OS primitives |

`lavacat-page` itself is generic over `dyn NetworkFetcher` and holds no direct
`reqwest` dependency, so moving egress out of T1 does not duplicate its resource
orchestration: the service swaps the concrete fetcher, and T0 enforces budgets,
scheme policy, redirect cap and charset on every brokered request.

## Decisions

### D1 — OS sandbox is mandatory for untrusted content; no silent fallback

On startup T0 probes the platform sandbox backend before spawning T1. If the
probe fails, T0 **refuses to load untrusted content** and displays an explicit
error state; it never silently continues with an unsandboxed runner. A site
allowlist for sandboxed-off debugging may exist only in explicitly flagged
development builds and must be absent from release builds. This supersedes the
"trusted runner binaries" caveat in the shared-frames ADR.

### D2 — Sandbox backends and placement

- **Windows**: AppContainer (capability-sid / explicit allowlist) plus a Job
  object bounding process count, committed memory, CPU time and handle count.
- **Linux**: seccomp-bpf allowlist plus user / mount / pid / net namespaces;
  net namespace has no egress (network is brokered over IPC).

OS FFI must not enter `#![forbid(unsafe_code)]` crates. Following the
`lavacat-webauthn-native` precedent, the platform primitives live in a
non-facade `lavacat-sandbox-native` member with `SAFETY` comments at every FFI
boundary and a platform ADR; `lavacat-jsrunner` calls its safe API only.
Any new crate or dependency goes through its own selection ADR,
`cargo deny check` and `cargo about` before merge.

### D3 — Network egress via browser broker

T1 has no socket capability at the OS level. Resource requests travel over the
existing versioned `ipc-channel` contract as bounded descriptors; T0 performs
the fetch with its existing `CachedFetcher<ReqwestFetcher>`, applies the same
document/font/image/script byte budgets (10 / 20 / 50 / 10 MiB), redirect cap
(≤10), scheme policy and four-layer decoding, and returns bounded bytes. Broker
payloads carry no diagnostic strings. The service's offline resource pack and
recovery table continue to work unchanged because they already store the exact
response bytes.

### D4 — Resource ceilings and failure handling

T0 enforces RSS, CPU, FD and child-process ceilings through the OS primitives of
D2; existing in-process ceilings are retained as defense in depth. Crossing a
ceiling, hanging past the transaction deadline, or crashing terminates and reaps
the child and resumes from the last committed opaque checkpoint
([recovery](2026-12-18-browser-runtime.md)). A budget failure leaves the live
page usable only if it is recoverable; otherwise reload is required.

### D5 — Default script and content policy

Public-network content executes scripts **only when the sandbox is active** and
the browser's secure-context decision is provided before the first script. With
sandbox inactive, loading is refused per D1 (no degraded script-off mode masquerading
as a working browser). The UI must state the active policy explicitly; no
silent whitelist in release builds.

### D6 — Continuous parser and IPC fuzzing

Four `cargo-fuzz` targets cover the untrusted entry points:
`parse_document`, stylesheet parsing, image/font decoding, and IPC frame +
checkpoint archives. Regression tests cover malformed IPC (out-of-range node
indices, illegal tiles, stale or duplicated credits, double release) and
malformed content (deep nesting, huge attributes, broken CSS/images). A nightly
workflow runs the fuzzers; 24 consecutive hours without abort is the round's
exit criterion.

## Non-goals

Site isolation, a full Chromium sandbox policy, macOS sandboxing, rendering
performance optimizations, SVG (#27), WPT/CSS/layout conformance (#28), forms /
cookies / SOP / CORS (#29) and nightly site baselines (#30). Expanding scope
requires updating `goal.md` and `todo.md` first.

## Consequences

T1 can no longer open sockets, read arbitrary files or inherit ambient
environment variables; every broker request adds one IPC round trip, so
subresource loading must keep its existing bounded concurrency. The sandbox
probe becomes a hard navigation precondition, which makes OS-specific probing
part of acceptance and CI rather than an optional hardening step.
