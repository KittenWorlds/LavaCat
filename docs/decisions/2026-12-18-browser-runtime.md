# Browser page transactions (#4, #22, #23)

A browser navigation starts with a decoded main response and its final URL.
The page process parses the document once with html5ever and owns the arena,
script realm, resource discovery, CSS, fonts, text map and hit tests. The
existing lavacat-network facade supplies bounded fetch timeouts and relative
URL resolution. Requests for media bytes and credentials stay with the browser.
The browser's secure context decision is provided before the first script.

The `page-v1` capability adds a transaction containing up to 256 native tasks
to the versioned ipc-channel contract. HTML §§8.1, 13 and UI Events §§5–6
determine task, microtask and cancellation order. The service pumps the realm
between events, refreshes styles after DOM mutations and lays out before the
next hit test. It publishes at most one frame for the batch. Pointer moves
without selection, viewport scrolling and time-only media updates normally
need no frame. The renderer correlates each keyboard result with its original
input before applying a shortcut or touching the clipboard. A copy response
has a one MiB text limit. The script receives transient activation only on
the native activation path. Broker payloads are never diagnostic strings.

Use the workspace's existing page, DOM, layout and network facades. Their
types are engine-independent and they already implement the document model,
selection, script scheduling and media slot semantics. Replicating those
algorithms in a controller would create a second authoritative copy.

## Replacement and recovery (OQ-4, OQ-5, OQ-7)

The in-memory resource pack holds the decoded navigation and successful
subresource bodies, including the exact scripts used by the page. It has a
64 MiB and 4096-entry ceiling. Only the service reads it. Reconstructing a
realm uses a closed resource table with no network fallback. Registration
code and lifecycle listeners run on the original document, then the saved
arena replaces that document and the binding discards pending requests.
This preserves deterministic registrations for stable node IDs. Unrecoverable
closures, listener changes after startup and nondeterministic initialization
remain limitations. The browser brokers own device sessions.

Each mutable checkpoint is capped at 16 MiB and contains the DOM, selection
endpoints, nested scroll offsets, viewport, media state and bounded same-engine
[execution data](2026-12-13-boa.md). Save after open, keys, pointer releases,
host replies and resize. Coalesce timer and continuous input snapshots to
250 ms, with a heartbeat flush. A budget failure leaves the live page usable,
invalidates stale data and requires a reload on failure. A blocked send or
script hits the same deadline and the controller terminates and reaps it.

For an engine switch the source remains suspended through candidate layout,
checkpoint validation and a renderer readiness callback. A rejection resumes
the source. A positive acknowledgement releases the old process immediately,
while retained frames stay valid until the final reader drops them. There is
no fixed two-second sleep. A crash restarts the same distribution, retaining
the previous committed checkpoint until a fresh frame and backup are ready.

## Inactive pages (OQ-2 and OQ-6)

A foreground tab has a dedicated process. On switching away, freeze the
active-document clock (HTML §8.6) and import a checkpoint into a shared
background process with up to four independent document arenas and realms.
The policy chooses the background executable when creating the pool. No
inputs, device operations or frame publications are scheduled there. The
source retires only after the destination acknowledges ownership. Failure
resumes the foreground clock and leaves the original process available.

The controller retains [private checkpoints](2026-12-13-shared-frames.md)
per tab. Under memory
pressure the pool can release its process and recreate it offline. A page
returning to the foreground uses its original distribution. If it is the
last page and that distribution matches the pool, the process can become
the dedicated foreground instance. Otherwise spawn a dedicated instance and
remove the old arena after success. Usage reports contain arena counts,
node counts, pinned paint asset bytes, outstanding frame slots and sequence,
without URLs, input data, credentials or document text.
