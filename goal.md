# 2026-12-06 — Issue #23 M0: verified FFmpeg boundary

Scope: prerequisite ADR/provisioning probes, not media playback. Keep #23 open
for M1–M5. An ordinary reviewable PR is the delivery; do not merge unrelated PRs.
PR #16 cannot be identified in LavaCat/MapleScenary; request its exact URL.

Exit criteria:

- Choose a whitelist-compatible binding and explicit dynamic LGPL build strategy;
  document native ownership/Send/callback failure boundaries and native notices.
- Register the development tool in the workspace. Keep facade unsafe/default
  policy intact; do not introduce a dormant product media implementation.
- Fail closed on GPL/nonfree/version3, ABI mismatch, network/protocol-enabled
  builds; validate custom AVIO EOF/seek and malformed/container-rejected input.
- Pin source/digest; provide native Linux/macOS/Windows check/test/smoke CI.
- Default/no-default feature checks; format/Clippy; root regression CI,
  deny/about (including the optional native graph), native provenance artifacts.
- Architecture review of source/API boundaries; no WPT claim for this tool.
- Non-draft PR with all relevant checks green and mergeable status verified.

CI uncovered RUSTSEC-2026-0592 in the existing url 2.5.8 lock. Fix with
url >=2.5.9, bump network to 0.1.7, test the upstream URL Standard origin
vectors (including deep nesting), regenerate notices and rerun safety gates.
