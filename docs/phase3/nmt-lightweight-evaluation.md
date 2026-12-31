# NMT 輕量化候選評估（2026-12-31）
Status: research/metadata, not measured Windows inference or model approval. Original Full EXE <=300 MB, installed <=600 MB, memory <=400 MB (decimal MB), dictionary P95 <=5 ms, warm NMT <=3 s and original quality/offline/safety K remain. P5 external hardware acceptance only; P3.3 must establish basic evidence before model selection.

## Prior measured baseline
52033599587: phased OPUS-MT ONNX INT8 zh-en/en-zh peak WS 412,737,536/411,807,744 B; peak private 625,729,536/658,423,808 B; P95 warm incl. phased session loads 974,975/977,384 us. Two per-direction LZMA2 proxies total 398,893,470 B (not a Full installer). Script smoke not semantic quality; 天雨路滑 loses meaning. Do not reuse as production model.

## Candidate ranking (desk review)
1. Mozilla Firefox Translations Marian/Bergamot INT8 direct zh-Hant↔en, base-memory or released variant. Mozilla project documents MPL-2.0 model files and CPU optimized Bergamot. A third-party byte-mirror listing reports released 2.0 zh-Hant→en 51.8 MB, en→zh-Hant 49.5 MB (101.3 MB total); verify official registry versions, all compressed/uncompressed hashes, asset sizes and notices before use. ~74.6% smaller than historical 398.9 MB proxy numerically but NOT a like-for-like package or RAM measurement. Primary investigation: native x64 CPU worker (no browser/Python runtime), one direction resident, bounded cache and threads, kill/reap on timeout; evaluate native build/ABI/toolchain, license of runtime and models. One external en→zh (script not verified Hant) benchmark reports ~50 MB assets but peak RSS 446 MB under WSL, so disk savings do NOT prove 400 MB budget. Test actual total Windows memory before selection.
2. Helsinki-NLP opus-mt_tiny_zho-eng (Apache-2.0 card), distilled tiny Marian student. Existing ONNX Rust path may be reusable with an independently reviewed export, original tokenizer and verified decoder. Reverse tiny eng-zho not verified, Traditional Chinese target fidelity unverified; not a complete replacement. Do not assume equivalent quality or exact size from family name.
3. Re-export existing directional Marian weights using shared/tied tensors, decoder-with-past or merged decoder, CTranslate2 int8 CPU as alternate runtime (MIT project; verify exact runtime dependencies and model rights). Reduces duplication, not automatically a smaller architecture. Compare actual native binary+assets and private/working set, tokenizer parity, source fidelity. Retain as fallback, do not ship old ONNX pair.
4. Haidass-Translate2.0-143M card advertises 146M actual params, 145 MiB INT8 / 94 MiB INT4 checkpoints, English↔Simplified Chinese, custom architecture/PyTorch inference. Size attractive but no verified supported native CPU runtime or traditional output; do not introduce Python or remote custom code. Low priority. No use of unreviewed third-party assets.

Sources:
- https://github.com/mozilla/translations
- https://github.com/mozilla/firefox-translations-models
- https://storage.googleapis.com/moz-fx-translations-data--303e-prod-translations-data/db/models.json (official registry, exact pins not obtained in this review)
- https://huggingface.co/assafvayner/translatte-pair-models (third-party inventory, not approval)
- https://github.com/Arimacose/ScreenTranslation/blob/main/docs/MODEL_BENCHMARK_2026-07-28.md (external en-zh benchmark, not MoXu)
- https://huggingface.co/Helsinki-NLP/opus-mt_tiny_zho-eng
- https://opennmt.net/CTranslate2/quantization.html
- https://huggingface.co/DALabCommunity/Haidass-Translate2.0-143M

## Proposed engineering screening (not new product requirements)
A. Pin official model/asset identity, source rights and notices. Verify file hashes independently in temporary research staging; do not commit weights. Native reproducible locked CPU build; no installer/runtime network acquisition.
B. Compare same two directions and fixed input set: 50/100/256 UTF-8 short cases as appropriate, independently labeled Traditional Chinese/English and Taiwan terms, digits, names, negation, idiom and omission; include 天雨路滑 and mixed punctuation. Use BLEU/chrF and human semantic/critical error review, not script smoke alone. Include original K quality thresholds (no substitution). Greedy vs beam 2/4; bound tokens and deadlines.
C. Measure actual full compressed/installed artifact, cold setup/direction switch, P50/P95/P99 warm, peak WS and private bytes, concurrent idle core+worker, worker termination/restart, cancellation, network denied. Do not add non-comparable process peaks; sample aggregate simultaneously. Proposed engineering headroom: model assets <=150 MB combined, worker peak <=250 MB WS, warm P95 <=1.5 s (screening targets only; exact original K remain authoritative).
D. Keep dictionary separate; one isolated worker and one resident direction, unload old direction before opening next. Terminate idle process to reclaim memory if allocator holds pages. No raw text log or learning; no implicit NMT on dictionary miss; cancel stale generation and never block key callback.
E. Reuse existing explicit model milestone workflow only after review of native build and pinned input contract. No per-model workflow, no new branch/PR. If no candidate meets gate, leave NMT unapproved, continue dictionary and isolation work, do not silently relax targets or replace full installer with download-only.
