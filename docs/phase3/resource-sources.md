# M1 resource provenance inventory
Scope: exact source selection and distribution holds, not a legal opinion or a general corpus approval. Historical review: ../phase2/resource-feasibility.md. Keep third-party resources separate from MIT project code.

| Source | Version / location | Evidence / permitted development use | Distribution state |
|---|---|---|---|
| Original test fixture | resources/fixtures/lexicon.tsv at Phase 2 closure ed0ed6a50d0c3f0098e596baee13141ea9b435f92702727f19a9644a49c17ad9 | independently authored, MIT, arbitrary scores; test only | not a shipping corpus |
| Unihan readings | Unicode 17.0.0, https://www.unicode.org/Public/17.0.0/ucd/Unihan.zip | archive SHA-256 f7a48b2b545acfaa77b2d607ae28747404ce02baefee16396c5d2d7a8ef34b5e; Unihan_Readings.txt SHA-256 575e69c9ad85a4737a889a4f94cbd987042a90a1a6cc16dd3f4ed995c715b17c; pinned CI-only kMandarin experiment, UAX #38 regional reading selection, neutral weights | hold until exact file notices and derivation/packaging notice reviewed; not complete Taiwanese word corpus |
| MOE dictionary | exact artifact not selected | CC BY-ND 3.0 Taiwan screening; recompiled distribution not established | hold |
| McBopomofo / Rime | exact artifacts not selected | mixed data provenance; software license alone insufficient | hold |
| SCOWL/ESDB, OpenCC | exact artifacts not selected | multiple notices or individual mappings to review | hold |
| CLDR/UCD | exact annotation/property release not selected | Unicode data generally under Unicode-3.0; exact release exceptions/notice required | hold |
| Bilingual corpus/models | P3.3 | separate resource and model review | hold |

Official Unicode terms: https://www.unicode.org/copyright.html and https://www.unicode.org/license.txt ; FAQ https://www.unicode.org/faq/unicode_license.html ; UAX #38 https://www.unicode.org/reports/tr38/. The Unicode data license generally permits modification and distribution subject to notice and release-specific exceptions. No exact archive-specific shipping approval or notice copy has been established by this review. Pin 17.0.0 rather than silently upgrading.

For each shipping module require exact input hash, transformation/tool version, source and copyright notice, license text, output/manifest hash, approval state and expected coverage. Independently approved manifest hash remains a caller input; a self-declared label does not authorize distribution. The scale checkpoint only downloads into disposable runner storage, checks both hashes and removes files. No external corpus is committed or packaged. M1 resource format work and M2 importer/word-frequency/Unicode coverage must not turn this research-only data into a shipping resource by default.
