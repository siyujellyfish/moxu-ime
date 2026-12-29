# P3.1 / M1 — initial implementation checkpoint
- Base: Phase 2 closure main ed0ed6a; confirmed UI branch stays separate.
- Refactor existing candidate ranking to retain true row identity; keep existing 16-item compatibility API. New versioned engine validates canonical MXD1 and returns immutable bounded snapshots, 64-item maximum page, up to 4096 items with explicit truncation, one-shot reservation. Generated paths/literals have no fabricated row ID. Existing correction search remains its own bounded heuristic (not exhaustive).
- Test fixtures cover deep 804-entry group, stable selected row, stale generation/revision, invalid binary, explicit bound, synthesized path and correction provenance.
- Resource hash and persistent non-reused generation registry, formal FST/posting lists and manifest, source/rights, unified input-session/learning integration still pending. Caller must validate eligibility/session/presentation version; no host edits. No third-party data added.
- M1 not complete; initial Windows batch prevalidation requested through shared extended checkpoint workflow. Do not count tests as passed until logs and exact head verified.

Initial run 52437440897 failed strict rustfmt; compilation and tests did not run. Exact formatter output committed for the two modified Rust files. No gate skipped; retry the shared checkpoint workflow on the committed formatted sources.

Strict run 52437834102 passed 40 workspace tests in Debug and Release, Clippy and docs at fae9a16. New M1 resource-integrity commit adds Windows CNG hash/manifest, offline compiler and persistent generation registry; see resource-integrity.md. Exact new head pending Windows prevalidation.

Resource run 52441045121 stopped at strict rustfmt, no compilation/test evidence. Canonical output committed. Add compiler CLI smoke to shared Extended validation: compare emitted source/binary SHA-256 to PowerShell Get-FileHash, compile same fixture twice, compare manifest and binary hashes, and reject an existing output directory. No extra workflow or PR.

Strict run 52441365044 passed 43 workspace tests (Debug and Release), Clippy, docs and deterministic compiler CLI with independent file SHA-256. Added minimal ordinal-output FST and flat ranked postings; see fst-index.md. MXD1 compatibility preserved. Exact new head pending Windows validation.

FST run 52445441208 failed strict rustfmt before compilation; canonical formatted source committed. Reuse original pinned Unihan scale harness for one explicit [resource-scale] Extended checkpoint, including state/transition counts and original query workload. The opt-in marker does not trigger a run by itself: normal checkpoint path filter still applies. No persistent third-party data or new workflow. See resource-sources.md for current provenance and release holds.

Run 52445735836 passed 44 tests and pinned 88,688 rows. M1 implements MXF1 validated direct loading and MXR2 binding row and index digests; compiler emits both files, loader owns validated immutable lexicon and reuses it on activation. Legacy MXR1 remains supported. Shared Extended checks the index hash and repeatability. Pinned scale benchmark now uses direct indexed load; exact new head pending. Private bounded file reads are deliberate rather than claiming unsafe zero-copy mmap of a mutable file. Actual immutable mapping lifecycle remains open; no corpus approval added.

Run 52446641474 stopped at strict rustfmt before compilation. Committed exact formatted sources for six files; repeat shared scale checkpoint. No gate skipped.

52446882561 passed 46 tests, indexed compiler hash/reproducibility and pinned corpus. MXF1 383816 bytes, load 47610 us, peak WS 18878464 bytes. M1 functional resource path verified; immutable mapping, shipping corpus approval remain open (not waived). Begin M2: validated custom Zhuyin layout, exact tone lookup then explicitly toneless fallback, related symbol candidates with real row IDs, original raw literal retained. Custom layout correction disabled until physical-key distance integration; fallback tone is not guaranteed pronunciation. Symbol origin 5 in research R1 adapter; production IPC versioning remains P3.2. Existing IPC fixture test added to shared checkpoint. No external corpus or new workflow. Exact new head pending CI.
