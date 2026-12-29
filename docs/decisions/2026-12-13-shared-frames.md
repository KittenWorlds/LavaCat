# JsRunner shared frames and resource lifetime (#4, ABI 2)

The [ABI 1 prototype](2026-11-15-jsrunner-process-prototype.md) carried
geometry and text only. ABI 2 includes a flat CSS painting sequence, canvas
background and scroll geometry. Retain ipc-channel for platform handles
and rkyv for fixed-endian, validated relative offsets. This answers OQ-3
and OQ-8. A runner owns both layout and hit testing.

A publisher has three credits, assigned in ring order. Each slot has a
sequence and an immutable mapping. Publication is one IPC message sent only
after the whole frame and asset batch exist. Concurrent readers pin a private
copy of the archive with Arc. The last reader queues a (slot, sequence) acknowledgement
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
Optional vertical tile intervals on both canvas and page must have finite
endpoints in ascending order. Equal endpoints and negative coordinates are
valid. Absence keeps a command in every band. A reversed interval rejects
the entire frame before its slot or assets are committed (#26 T8).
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
opaque, immutable archive up to 16 MiB, replaced only on successful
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

## Private browser storage with ABI 9 (#26 T4, T8)

Shared memory remains the cross-process transport. The controller checks the
16 MiB frame limit and copies the archive once into a process-private
`Arc<[u8]>` before rkyv validation. The format already uses unaligned fields.
All readers borrow these same validated bytes. Fonts and images already copy
once into their own stores. Credit accounting still bounds retained frames to
three per service. The transport and the copy can coexist during receipt.
An OS seal is unavailable through this version of ipc-channel's public API.

The controller holds opaque private bytes for DOM checkpoints, page state
(up to 16 MiB each) and the original response pack (up to 64 MiB). Only the
service decodes them. ABI 9 resends the pack on every save. A navigation's
first accepted packet supplies its contents. Subsequent packets must report
the same length and cannot replace the retained pack. This avoids scanning
or copying up to 64 MiB on each timer checkpoint. A failed periodic save
invalidates the state and keeps the pack. Opening a new document clears both.

Restoring a page, handing it off or parking it in a pool creates fresh IPC
mappings from the private bytes. A failed candidate never shares those
mappings with a later recovery. The service still validates each import.
This isolates retained data after receipt. Transport mapping, its initial
contents and concurrent changes during the copy remain outside that guarantee.
No Windows ACL or Linux sealing guarantee follows from this change.

The library tests check storage identity, pack reuse and invalidation.
The native process suite loads equally sized documents with distinct scripts,
restarts each page and checks both frames after the controller exits. Also
run the offline external script, background pool and last-reader tests.
