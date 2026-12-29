# Page ownership and media slots (#4, #22, #23)

For the current navigation policy, platform coverage and recovery limits, see
[the window security model](../page-security.md).

The page crate moves the existing resource, script and layout modules together.
This lets the child own the arena and the engine without depending on winit,
the compositor or device brokers. Chrome re-exports the existing entry points
for headless callers and benchmarks. The existing image test dependency stays
with its PNG fixture builders.

Use serde 1 (MIT/Apache-2.0) for the typed descriptors shared with the existing
ipc-channel transport. Deriving the records keeps the same codec on both ends
and avoids a second field parser. Its unsafe implementation details stay inside
serde. The records contain owned data only. A node number is meaningful only
inside a document generation. Page content cannot set the executable path.

HTML §§4.8.8, 4.8.11.2 and 4.8.11.5 determine resource selection. A present
src wins even if empty. Resolve eligible children against the final URL. Cap
the document list at 64 elements and 16 candidates each. The host enforces
the smaller concurrent decoder limit. The page gets dimensions corrected for
sample aspect ratio and poster visibility. The display list keeps normal image
ordering and clipping. The browser substitutes the latest image for each slot
without reparsing or laying out content on each frame.
