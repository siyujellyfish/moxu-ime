# P3.1 → P3.2 integration handoff (2026-12-30)
This is an implementation handoff, not P3.1 closure or permission to activate TSF. Controlling gates remain plan.md and V1.4; do not create a PR until the batch is accepted.

## Verified development evidence
| Evidence | Scope |
|---|---|
| 52546570824 | Cross-shard physical-key correction, T01–T05, 79 tests plus existing fixtures |
| 52549029711 | Actual pinned Unicode 17.0 catalog: 44,348 Pinyin characters, 44,341 Zhuyin, 177,378 rows, 3,524,215 binary bytes, four shards |
| 52552120159 | Four-shard preload 70,179 us; first post-preload query 33 us; repeated query P95 16,700 ns; process peak WS 25,792,512 bytes |
| 52626680728 | Common-word adapter and worker integration, T01–T05, synthetic word fixtures |
| 52627904750 (0b3a4e5) | Full Windows regression and actual NAER workbook identity/schema inspection; last verified baseline |
| 52638938200 (7d69bf1) | All regular Windows gates passed; pinned NAER source hashes matched, raw frequency header check failed before compilation |
| 52639737367 (37f4f85) | Full Windows gates and actual pinned NAER normalization, compilation, load and six lookups passed |

Windows runner evidence is not a real Win11 desktop result or a production language quality metric. Two earlier NAER attempts stopped at formatting. The subsequent run passed the regular regression but failed the frequency header comparison; compilation/actual word pack acceptance later passed in 52639737367.

## Service contract
- Construct `ShardWorker::open` or `open_with_symbols` with independently approved digests and exclusive Registry; optionally attach approved common words with `with_words` before exposing readiness. Catalog/word/symbol combinations bind the snapshot generation; per-module dictionary IDs have their own generations.
- Service-side optional `preload` is bounded to four character shards. False means capacity refusal, not corruption; retain lazy worker path. An error is not readiness. Common-word and symbol modules are separate resident modules. No filesystem access or SQLite in the TSF key callback.
- `query_personalized` gives exact snapshots. `query_refined_personalized` adds shared Beam Search, bounded correction and related symbols before publication. Provider is query-local, keyed by module generation, at most ten weights. RefinedSnapshot.refinement_complete=false is a bounded fallback, not a fully searched result. Errors fail closed. No automatic correction commit.
- Service owns monotonic revisions and session/focus/privacy policy. Bind each published snapshot to session and revision. Do not replace a published snapshot in place under the same revision; if a refined result changes candidate order, publish with a new valid revision and invalidate stale selection. Cancel/drop stale or ineligible results at publication and commit. Stable dictionary identity is not a wire authorization token.
- Only reserve an item from the exact current CandidateSet; store the reservation service-side. Actual authenticated host Applied receipt plus matching initial/current CommitPolicy is required for Learning::confirm_reservation. No peer-supplied dictionary IDs, no retry of consumed reservation, no learning on Unknown/Sensitive/disabled/cancelled/indeterminate. Registry and SQLite backup histories must remain coupled.
- Current host branch d63ba54e remains unsynchronized with this core work; integrate after approved P3.1 merge, do not activate the passive sink on the basis of these worker tests.

## Remaining acceptance and release constraints
- Pinned NAER workbook compilation and six real pack lookups passed in 52639737367 at 37f4f85: 12,699 of 13,290 records accepted; 591 unsupported, 12,615 accepted words have frequency. Real combined catalog/word-worker scenarios remain to be measured. Official download page https://coct.naer.edu.tw/page.jsp?ID=41 explicitly labels TBCL 2026 and general frequency table CC BY (checked 2026-12-30), but does not state an exact license version in that notice. Preserve names, exact file hashes, attribution and transformation provenance. Do not mislabel data MIT, ship unreviewed derived packs or import the CC BY ND reference guides.
- Original baseline scenarios must distinguish synthetic fixtures from real corpus ranking. Unihan coverage is not word accuracy. Actual CLDR alias data approval, calibrated frequency/accuracy, installer notices and target hardware remain open as appropriate to controlling gates.
- Safe owned validated FST loader remains current. mmap/zero-copy is not delivered; explicit mapped backing, Windows fault isolation and memory measurement remain open. No weakened integrity checks or latency goal; no claim of P3.1 closure.
- Full batch Gate and synchronization with main remain necessary. This handoff has no checkpoint trigger and does not advance the verified SHA or start a redundant CI job.

52651970143 verified generation-scoped correction cache with T01–T05 (81 tests plus fixtures). Combined real-corpus worker milestone reuses the approved development digests from prior runs, verifies exact presence and English/privacy, and reports actual ranks and resource timing separately; pending evidence. No change to activation, quality or mmap requirements.

52666982234 combined corpus: 命 rank2 (名 first), 銀行 rank1, 今 and 天雨路滑 absent, Hello rank1. Full CI success is not linguistic acceptance. Worker startup 155.686 ms, exact P95 28.6 us, correction cold/warm 32.666 ms/59 us, sampled WS/private 35.05/38.90 MB. Correct per-key truncation bias and positive additive segmentation bias; opt-in word cost 1028 for NAER milli-ppm score policy via with_words_and_cost. Policy included in snapshot identity; zero-cost compatibility unchanged. Pending repeated evidence, no production policy calibration or mmap completion.

52683932178 actual correction now includes 今 at rank41, sentence first 天與路話 rather than prior oversegmentation; target 天雨路滑 still absent. Next bounded resource-policy N-best decoder retains up to eight alternatives per mask, eight postings and eight hypotheses per mask, same global expansion limit. Stable sort preserves decoder ties through zero-clamp and symbol merge. Nonzero policy identity includes algorithm revision. No change to legacy zero-cost semantics, no claim of trained model or final quality. Pending validation.

52694967193 passed N-best and crowded correction regression at 36aa3ae; actual target 今 remains rank41 and 天雨路滑 remains absent. Startup 138.412 ms, exact P95 26.6 us, warm correction 173 us, mixed phonetic query 395 us, sampled WS/private 35.02/37.98 MB. Offline context compiler/verified loader introduced in 8042735, no new external dependencies or approved corpus; production session must bind context digest and policy before publication. No change to mmap or batch gates.

Worker now supports consuming with_context(VerifiedContext) after words/symbols, with full prior resource-scope digest + model digest as snapshot identity; bound model overrides legacy WorkerRefinement.model only for this configured worker. Reopen to change model; row IDs/learning generations unchanged. Caller still owns session revision and publication. Model verification is not corpus approval. Pending Windows regression.

52702980771 passed 82 scoped tests including context compiler and worker-bound digest/row ID/reopen evidence. Added offline detailed Mandarin export preparation interface; no runtime corpus dependency or actual trained model. Source pin, coverage, attribution and held-out evaluation remain open.

52718770443 actual context milestone: 12,046 train sentences, 1,384 holdout, 11,245 recurring ngrams; paired 256 cases Top1 40.23% -> 59.38%, Top9 75% -> 86.72%, P95 0.989 -> 2.124 ms. Development evidence only: corpus filtered to about 15%, no final distribution or product quality approval. Pin exact observed source bytes; durable source and attribution preservation open. 14df71d introduces owned byte-backed MXF1 lookup with no retained native index graph; same on-disk format and IDs. This is a prerequisite for mapped storage, not actual mmap. FST change awaiting validation. Do not relax P3.1 or host activation gates.

52724178587 validated canonical byte-backed FST at 7bbea5e. 61f5a7a adds opt-in mapped staging with bounded read-only view and private copy; runtime still owned, default loader unchanged, no direct mapped pointer in key path. Pending Windows validation; actual paging fault isolation, benchmark, and zero-copy adoption remain open. No gate relaxation.

52727233148 passed exact 6971b8f with 83 scoped tests, mapped-copy integrity/identity regression and compiler reproducibility. Advance verified baseline. Explicit Unicode scale milestone compares identical verified shard loads, default vs mapped-copy; no claim of persistent zero-copy. Plan.md controls P3.1 basic functional delivery and later product quality gates; no relaxation of original K targets, mmap architecture requirement, shipping or host activation constraints.

Add derived artifact hash checks and actual pre/post context original-case probes to existing context milestone. These are intentionally separate from holdout metrics. No new workflow, test function, corpus acquisition or source/attribution publication. Pending verification, no change to language quality or release gates.

52730204700 passed exact 7880d4e: same Unicode catalog digest and 3,524,215 bytes; exact P95 24 us, preloaded first query 27 us, whole process peak WS 27.02 MB. Normal versus mapped-copy staging P50 7.192/7.236 ms, P95 49.668/49.989 ms (32 samples each). Retain normal default; no measured advantage for optional mapped-copy; no claim of persistent zero-copy or separate per-policy RAM. Next existing context checkpoint enforces derived hashes and reports original cases with and without bound model. No changes to P3.1/Win11 activation/release gates.

52731086069 full regression and pinned context reproducibility passed. Bound context preserves same metrics, original 今 rank41 and 天雨路滑 absent. New explicit real symbol-source milestone uses Unicode 17 and CLDR 48 zh_Hant annotations, verified complete sequences and independent star aliases; pending source/coverage evidence, no release approval. No changes to P3.1 gates.

52736985096 actual CLDR/Emoji milestone passed (3944/3944 fully-qualified sequences, 8466 aliases, 776 unmatched annotations); source/derived identity pins recorded. Add real symbol-module candidate merge and row identity smoke with original phonetic fixture, not a real phonetic-corpus claim. No new workflow or dependency, no authorization to ship or activate TSF. Pending pinned repeat.

52742314772 passed pinned symbol source and related candidate merge at d4f7018. See development-bundle.md for independent measured module pins and startup contract. New ShardWorker::open_bundle consumes required catalog/word/symbol/context configuration and Registry; preload refusal fails instead of partial readiness. Pending scoped Windows validation. No release approval or claim of all four actual modules jointly measured. Original quality/mmap/host gates unchanged.

P3.1 pre-PR acceptance: 52757768029 at 4f20807 passed 83 scoped tests, including representative shared snapshot context ranking with independently authored synthetic weights. 52742314772 full gate and source milestones remain evidence for unchanged resource/CI paths. Review p3-core-acceptance.md before the single planned P3.1 PR. Code batch pre-validation is complete; protected PR gate, squash merge and main Integration are required for closure. P3.2 must synchronize after the merged main passes; no TSF activation or resource shipping approved. Real corpus quality, persistent zero-copy and durable corpus/notice preservation remain tracked, not waived.
