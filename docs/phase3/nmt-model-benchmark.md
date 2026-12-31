# Independent NMT replacement benchmark (2026-12-31)

## Scope and branch exception
The maintainer explicitly requested an independent branch for model replacement performance analysis on 2026-12-31. `work/nmt-model-benchmark` is a temporary third active branch within the absolute cap of three, not a permanent branch or extra delivery PR. It is based on `work/p3-translation` at 36b33c4c8644fad086452dd35eb9ece8a6579d716922f86a85a66ae5d881cfba, Windows Extended run 52950887241 success. That run validated source/regression, not model inference. Existing P3.2 and P3.3 remain independent; no model selection or production activation authorized. Return to two active branches after the report and integration decision; transfer only reviewed evidence/code to the existing P3.3 batch. No merge into main from this branch, no new dedicated workflow, no new PR budget, no protected gate changes.

## Comparison candidates and prior reference
A: pinned existing OPUS-MT ONNX INT8 (spikes/marian/models.json), phased profile. Run 52033599587 historical: zh-en/en-zh P95 974975/977384 us, peak WS 412737536/411807744 B, sampled peak private 625729536/658423808 B, combined separate LZMA2 proxy 398893470 B. Not comparable to a new run without rerunning on the same host and input set.
B: official Mozilla Bergamot/Marian INT8 zh-Hant↔en, first priority. Pin exact official registry/model revisions and all artifacts before downloading; third-party mirror ~101.3 MB is metadata only, not measured package size or RAM.
C: CTranslate2 INT8 conversion of reviewed Marian baseline, fallback; Tiny models only if both directions and Traditional Chinese quality/rights can be established. No unapproved runtime or weights in Git.
See docs/phase3/nmt-lightweight-evaluation.md for background.

## Benchmark protocol
1. Windows x64 hosted runner only; record exact branch SHA, OS build, CPU, RAM, runtime version/hash, model direction and all asset hashes, compiler flags, thread count (start 2), batch=1, max input/output tokens, beam and cache policy. Measure both engines on same runner job; repeat in alternating order with distinct fresh processes; no network fetch during inference. Actual external Win11 remains P5.
2. Use the same independently authored or rights-cleared bilingual short-sentence set in both directions. Freeze source/reference hashes before measurement; include Taiwan terms, mixed punctuation, numbers, names, negation, omissions, and 天雨路滑. Separate tuning and holdout; report chrF/BLEU as applicable and semantic review/critical errors, not merely target-script success. Do not hard-code expected translation into engine. Report failures and missing outputs rather than excluding them.
3. For each engine/direction measure cold startup to readiness, first request, warm P50/P95/P99 (>=100 requests per direction for latency screening), direction switch, cancellation, worker crash recovery, idle unload and remaining memory. Measure peak WS, sampled private bytes, and aggregate simultaneous service+worker memory separately; do not add unrelated peaks. Record sample cadence and timeout/exit status. Benchmark engine latency separately from transport and full end-to-end. Use same decoder policies where supported and explicitly identify differences; compare equal-quality operating points too.
4. Measure exact on-disk bytes by asset/runtime, identical compression settings for both candidates, separately report Full EXE and installed size only if actually produced. Use decimal MB; no mixing archive proxy with installer or MiB.
5. Preserve original hard gates (Full EXE <=300 MB, installed <=600 MB, memory <=400 MB, NMT warm <=3 s and original quality/offline/safety K). Proposed engineering screening only: two model assets <=150 MB, worker peak WS <=250 MB, warm P95 <=1.5 s. Do not treat screening as actual acceptance or lower original requirements.
6. Reuse existing explicitly triggered milestone execution after verifying build/asset contract. Existing marian-spike.yml is historical branch-only; a new branch does not automatically trigger it. Any reusable invocation change needs review within existing CI policy. No automated TIP registration, no permanent per-model workflow or non-Windows runner. Store evidence by exact SHA/run ID with PASS/FAIL/PENDING and limitations.

## Deliverables / status
- [x] Research branch from verified P3.3 source baseline; compare plan and historical reference recorded.
- [ ] Official asset manifests, rights/notice review and native Windows build path for candidate B.
- [ ] Shared frozen corpus and comparison harness; equal-condition baseline rerun.
- [ ] Candidate runtime measurements and quality results; relative changes, per-direction and combined budget checks.
- [ ] Decision: accept candidate for P3.3 integration, iterate or reject; no shipping claim until original product gates.
No candidate inference or new benchmark run was executed by branch initialization.
