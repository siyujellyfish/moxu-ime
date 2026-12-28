# Query identity per candidate revision

The selection session now binds its current revision to the exact bounded query mode and key. Pagination may change offset and limit but cannot substitute another query with the same revision; a fresh revision may change both. Clear the bounded query identity when reserved or expired; the existing caller closes on invalid page requests. No persisted raw input or logging. Tests reject key/mode changes and reject old-page selection after fresh revision. A production immutable lexicon snapshot and session identity handshake are still required; this is a connection-local invariant only. Windows CI pending.

Windows run 52229466899 passed query identity tests, strict Clippy, Release build and real IPC smoke, including 804/804 candidate paging, deadline cancellation and reconnect. Exact rustfmt output committed and strict checks restored. No full host bridge claimed for this independent branch.
