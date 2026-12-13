# HTML media presentation and task delivery (#23)

[HTML §4.8.11](https://html.spec.whatwg.org/multipage/media.html#media-elements)
defines resource selection, readiness, the playback timeline and pending
play promises. Keep DOM source discovery and replaced-element layout in the
page. Give the browser a generation-local node number, ordered HTTP(S) URLs,
poster availability and autoplay flags. Each source generation gets its own
bounded decoder and return channel. A navigation drops the entire host state.
The page can request actions but has no access to audio devices or file paths.

Use **lavacat-media** for the clock, decoder client and audio sinks and
**lavacat-page** for source selection and display geometry. Neither FFmpeg
nor CPAL types enter the host protocol. The browser maps events to the shared
[HTML task source](2026-12-13-async-host.md) and moves each due RGBA buffer
into one reference-counted image. Only display size and poster visibility
require layout updates. Keep a poster until playback or a seek reveals the
first available picture. Dropped or late pictures leave the last one visible.

**serde_json 1** (MIT / Apache-2.0) is already locked and maintained in the
WebAuthn path. Its safe value API works with the existing bounded JSON binding
payload and preserves finite numbers. Using another binary format here would
require an additional JS-side serializer. No new dependency subtree or local
unsafe is needed. Internal optimizations in the parser remain upstream.
Action, node, value type and range are checked after parsing. The source list
comes from the document and is never an argument of a script command.

A playing notification precedes settlement. Pause takes just the promises
pending at that call. Later play calls are independent. Disallow audible
autoplay and pause on an unactivated unmute. The first version accepts up to
64 elements and 16 candidate URLs per element, with at most eight concurrent
decoder workers. Resource selection tries the next candidate on open failure.
An error after selection is terminal for that load. Native controls, full
MIME/codec negotiation, live streams and playback rates other than 1 are out
of scope. The [audio decision](2026-12-13-media-audio.md) covers device loss.
