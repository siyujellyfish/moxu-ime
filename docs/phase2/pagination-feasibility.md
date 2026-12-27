# Exact-key pagination
Addresses 425 capped homophone groups observed in full Unihan experiment. Rank exact-key IDs once at lexicon construction, preserve existing lookup order and binary format; expose total and next offset, bounded 64-entry page, no per-page sort. Test 804 synthetic distinct characters, score ties, roundtrip, oversized offset and limit, absent keys. Immutable lexicon required across pages. Does not yet expose pages through mixed engine, IPC or UI; prefix pagination and generation binding remain open. No external data added.

Run 52082345853 passed 16 workspace tests and strict Clippy after formatting; 804 synthetic candidates accessible without omission. No IPC/UI integration yet.
