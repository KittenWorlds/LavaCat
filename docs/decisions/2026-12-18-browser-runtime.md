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
