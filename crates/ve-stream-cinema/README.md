# ve-stream-cinema

Use [Client::open_tv] on the browser worker. [Client::sign_in] establishes
a shared session. [Client::select_profile] scopes history to one viewer.
[Client::home] and [Client::enter] load one selected directory. Only a
movie selection calls [Client::streams]. Pass one chosen source to
[Client::resolve].

Use [Client::open_with_storage] to share the metadata cache and poster
files between profiles. Keep the profile database private. It owns
session tokens, watch history, shelf snapshots and request deadlines.
[Client::cached_artwork] reads a poster without a request.
[Client::cache_artwork] downloads only a missing cover. Stream lists
are session-only and each selection resolves a fresh source.
[Client::series_list] and [Client::stream_list] reuse responses for up to
30 seconds, respecting shorter provider lifetimes. Pass `true` for an
immediate refresh. Check [Listing::warning] before showing cached rows
after a temporary service failure.

## Kodi service

This unpublished crate includes the VideoEngine 0.1.9 Stream Cinema client
and its original protocol tests. The TV command handling and shelf discovery
in `src/kodi.rs` and `src/kodi/` are adapted from VideoEngine's
`apps/ve-tv/src/stream_cinema.rs` and its setup, artwork, pictures and
details modules. The helper lifecycle and verified sandbox launcher
are adapted from `apps/ve-tv/src/platform/helper.rs` and
`platform/linux/sc-helper.py`. The source checkout supplied no separate
license or copyright file for this crate. See the workspace
`fixtures/README.md` for the test artwork attribution.

The `stream-cinema` binary takes an absolute private directory and optionally
an absolute legacy profile directory. It serves one request and one reply
per JSON line on private pipes. Only the login command accepts credentials.
The control channel does not listen on a socket. Only an explicit play
command opens a short-lived loopback listener for the selected original.
It accepts GET and HEAD with an optional single byte range. Signed URLs
never leave the worker for Kodi. The first run imports
the device, authentication state, request deadline, viewers and libraries
from a quiescent legacy SQLite database. An existing database always wins,
including after sign-out. Phone grants, passwords, old settings, caches
and viewing history stay on the original device profile.
