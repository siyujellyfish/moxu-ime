# P3.1 development resource bundle — 2026-12-30

This inventory is for reproducible development and P3.2 integration only. It does not authorize redistribution, install a pack, sign a manifest, or approve a release. All source pins and transformations are detailed in resource-sources.md. The registry is private local profile state; do not package it or provision it automatically after failure.

| Component | Expected approved digest (development) | Verified run |
|---|---|---|
| Unicode 17.0 catalog.mxu | eebfdeabaaf2d6020a2045cd74038ab1e08b0cb5e8a1a79cbeea43b0764255ff | 52730204700 |
| NAER common words manifest.mxr | 58a73369bcd86c5144c94c655e30da2ea45bcfee3c415c977ba36acccde4e6eb | 52639737367 |
| CLDR 48 / Emoji 17 manifest.mxr | d9ad79806737142a032c084450019f0e6432a00a3820e23451ca87f5b99cb539 | 52742314772 |
| Tatoeba derived context.tsv | 726d15e9bc1bab5db39d1c1b8b609fb73346a0c95d407761f3ac6d795af0cd10 | 52731086069 |

The new WorkerBundle / PinnedResource API accepts caller-selected paths and independent digests, plus explicit word cost (1028 for measured NAER policy) and optional preload. ShardWorker::open_bundle consumes an exclusive Registry, verifies the context, attaches symbols/words/model, and refuses readiness if any required module fails or requested preload exceeds capacity. For the measured four-shard catalog, request Auto preload to validate all character shards at startup. Without preload, character shard validation is lazy; ready does not imply every shard was read. No rollback of generation allocations after failure, no silent partial fallback, no network access. Service owns publication, session and privacy checks; no TSF hot-path filesystem access. Tests use disposable fixture bundles. No actual four-module bundle has been measured together yet.

## Required before distribution
- Unicode/CLDR: preserve exact applicable license/copyright notices and source attribution. Do not label data MIT.
- NAER: verify exact CC BY terms/version, source attribution and transformation notices; no unapproved reference guides.
- Tatoeba: preserve original pinned source and author/ID ledger and review CC BY 2.0 FR attribution obligations for derived data. A hash is not a preserved artifact. Upstream changes must fail closed rather than silently update.
- Keep data external to public code repository until approval; no generated pack or third-party source archived by this commit.
- Preserve original quality and architecture gates. Real corpus 今 rank41 and 天雨路滑 absent; product K accuracy not met. Persistent zero-copy mmap is not delivered; optional mapped-copy had no measured gain. Win11 host acceptance and actual commit-to-learning belong to P3.2. No change to these requirements.

Integration is not release approval or P3.1 closure.

52755858266 passed exact 44974dd: complete synthetic bundle startup, stable generations, real row identity within fixture, rejected invalid pins and preload refusal. No actual four-source combined run or release approval.
