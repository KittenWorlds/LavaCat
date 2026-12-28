# JsRunner shared frames and resource lifetime (#4, ABI 2)

The [ABI 1 prototype](2026-11-15-jsrunner-process-prototype.md) carried
geometry and text only. ABI 2 includes a flat CSS painting sequence, canvas
background and scroll geometry. Retain ipc-channel for platform handles
and rkyv for fixed-endian, validated relative offsets. This answers OQ-3
and OQ-8. A runner owns both layout and hit testing.

A publisher has three credits, assigned in ring order. Each slot has a
sequence and an immutable mapping. Publication is one IPC message sent only
after the whole frame and asset batch exist. Concurrent readers pin their
mapping with Arc. The last reader queues a (slot, sequence) acknowledgement
in a process-local channel. The next command carries the credits back, even
for a heartbeat. Duplicated or stale releases fail. A fourth publication
while three frames remain live returns backpressure. The publisher reuses
the slot with a fresh mapping. Old readers can survive process death without
locking or depending on a mutable buffer. No sleep determines reader safety.
The threat model still requires trusted runner binaries. Shared memory here
has no OS seal and no claim of general process sandboxing.

Each frame has a 16 MiB cap, 100,000 layout nodes and validated parent indices.
The renderer reads the archive in place. CSS painting order, scroll coordinates,
glyph indices, image references and clip transitions are checked before use.
Only visible commands are submitted to the rasterizer. The rasterizer's tile
scratch space contains paint operations, never a rebuilt layout or DOM tree.

The workspace **lavacat-paint** facade supplies the display list and exact
outline-aware tile bounds. **lavacat-text** validates the original font face
with its existing skrifa parser so a fallback run cannot pick another system
font. Using these facades avoids cloning CSS, shaping or backend behavior in
the IPC layer. One shared asset batch per publication avoids exhausting OS
message handle limits. Font files and static image pixels are copied once
into the renderer's existing Arc storage, indexed on subsequent frames.
The per-process resource table is limited to 16,384 entries and 256 MiB.
Encoded video slots reference the browser's current image by node number.

Tests exercise all paint operations, clipped/offscreen tiles, asset reuse,
invalid resource sizes, stale/duplicate credits, three retained frames,
last-clone release, replacement and child termination.

## ABI 3 checkpoint transport

The DOM IR definition and graph validator are now private to the service build.
Only that process serializes or reconstructs nodes. The controller retains an
opaque, immutable shared mapping up to 16 MiB, replaced only on successful
export. The receiving process checks the rkyv archive and graph invariants
before constructing any DOM nodes. A single bounded writer per child handles
backpressure. The deadline covers the entire transaction, including a blocked
send. A missed deadline invalidates the channel and reaps the child. A stale
reply cannot complete the next transaction.

## ABI 9 credit checks on both endpoints (#26 T8)

The browser and publisher each own a three-slot ring for one service
generation. Each verifies the next free slot and a strictly increasing
nonzero sequence. Failed layouts can leave gaps in that sequence. Only
the final reader queues a release. Reuse becomes possible when a request
carries that release to the service. The receiver of a retired service's
queue is dropped, so an old reader cannot release a replacement's slot.

A release batch is validated on a copy of the ring. The operation commits
only if every pair matches once. New images and fonts are staged separately
until the entire batch, frame and credit check have succeeded. The next
status response must agree with local retained slots, asset bytes and the
highest accepted sequence. A divergent peer is stopped. The wire format
and OS mapping permissions are unchanged.

Run the library tests for invalid batches, sequence reuse, malformed frames
and late acknowledgements, then run the native process and shared-frame
pixel tests. The process test retains all three frames, checks backpressure,
drops the final clone, and checks slot counts again before and after reuse.
