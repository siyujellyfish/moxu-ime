# W04 — resource provenance and license feasibility (2026-12-26)
DESIGN / screening only. No third-party corpus or model files committed. Exact artifact versions, hashes, complete notices, upstream data provenance and redistribution review are required before approval. This is not legal advice.
| Source | Published license evidence | Proposed treatment |
|---|---|---|
| MOE dictionaries | CC BY-ND 3.0 Taiwan, see https://language.moe.gov.tw/001/Upload/Files/site_content/M0001/respub/index.html | BLOCK modified/recompiled release until rights and permitted use are established; do not assume data conversion is permitted |
| Unicode Unihan/UCD/CLDR | https://www.unicode.org/license.txt and https://www.unicode.org/copyright.html (Unicode License v3 generally, artifact exceptions possible) | priority for character readings and emoji annotations; preserve notice, verify exact release and TW pronunciation coverage |
| McBopomofo | https://github.com/openvanilla/McBopomofo (MIT software), https://github.com/openvanilla/McBopomofo/wiki/詞庫開發說明 (multiple data sources) | hold compiled corpus pending source-level review; no dependency on existing IME |
| Rime terra-pinyin | https://github.com/rime/rime-terra-pinyin and AUTHORS (LGPL-3.0 and mixed provenance) | hold data extraction/redistribution pending obligation review; no Rime runtime |
| ESDB/SCOWL | https://github.com/en-wl/wordlist/blob/v2/Copyright (multiple notices) | evaluate exact word list and notices |
| OpenCC | https://github.com/BYVoid/OpenCC (Apache-2.0 project) | evaluate individual regional mapping data and notices; own compatible reader |
| Helsinki-NLP/opus-mt-zh-en | https://huggingface.co/Helsinki-NLP/opus-mt-zh-en current card CC-BY-4.0; older revision card may differ | candidate only; pin exact revision/license, training data provenance, tokenizer and export compatibility |
| Helsinki-NLP/opus-mt-en-zh | https://huggingface.co/Helsinki-NLP/opus-mt-en-zh current card Apache-2.0 | candidate only; confirm traditional Chinese target prefix, quality and exact revision |
| ONNX Runtime | https://github.com/microsoft/onnxruntime/blob/main/LICENSE and ThirdPartyNotices.txt | MIT runtime candidate; pin CPU build, verify notices, disable telemetry and measure offline behavior |
| GPUI | https://github.com/zed-industries/gpui (Apache-2.0), https://gpui.rs/docs/platforms/windows/ | upstream tracks latest stable with no MSRV guarantee; select exact commit and test separately before upgrading workspace; D3D11/DirectWrite on Windows |
| Inno Setup | https://jrsoftware.org/files/is/license.txt and https://jrsoftware.org/inno-setup/purchase | published license permits use with conditions; upstream requests commercial users purchase licenses; verify selected version and usage before installer distribution |
| CC-CEDICT | https://www.mdbg.net/chinese/dictionary?page=cc-cedict (CC BY-SA 4.0 current) | bilingual dictionary candidate, separate data module and retain attribution/share-alike obligations; no import before approval |
## Manifest requirements
id, exact version/commit, origin URL, sha256, file-level license, copyright notices, source and derivation provenance, modification and redistribution obligations, evidence location, approval state. Reject unknown/restricted inputs from production packaging. A model card is not proof of all rights.
## Fixture
resources/fixtures/lexicon.tsv is an independently authored tiny test fixture based on project examples, not a corpus; arbitrary weights are NOT frequencies and no quality claim is allowed. Format mode TAB key TAB surface TAB integer score, LF, UTF-8. Tests validate shape and key lookups. W06 deterministic trie/DAG and binary prototype verified; production FST and corpus remain pending.
## W09 benchmark prerequisite
For each pinned model: file hashes, tokenizer assets, target prefix, FP32/INT8 conversion reproducibility, CPU-only runtime, cold/warm latency distributions, peak private bytes, cancellation, separate worker crash and offline test. K targets from V1.0 preserved. No model fetched or executed here.

EN→ZH model card lists cmn_Hant; benchmark with >>cmn_Hant<< prefix, not assume TW idiom quality. Unicode 17.0.0 official Unihan ZIP was subsequently retrieved and hash-pinned; run 52031628754 verified 20/20 sampled kMandarin entries, including regional-reading selection. See engine-feasibility.md. Full production corpus and notices remain pending. No external file added. GPUI latest upstream compatibility with Rust 1.85.1 is not established; do not silently change pin.
