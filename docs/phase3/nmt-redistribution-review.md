# NMT candidate redistribution review — preliminary (2026-12-31)
This is an inventory and blocker register, not approval or legal advice. Existing research builds are temporary CI-only, with no checked-in weights or released binary. MoXu own code remains MIT; do not relicense third-party source.

| Component | Exact source evidence | License / treatment |
|---|---|---|
| Mozilla Release 2.0 zh-Hant↔en, 8 files | `spikes/nmt-benchmark/mozilla-models.json`; Mozilla translations README blob 830b840c2ae286d684f193be3cf75f572a3452c1 | Publisher explicitly states model files MPL-2.0. Include notice, original model identities, unmodified source/model availability; confirm model-specific provenance and training-data notices. |
| BergamotTranslatorSharp native wrapper | 70944256e6d425467e1bb56cd4f06059c0bb4aa5 LICENSE blob a612ad9813b006ce81d1ee438dd784da99a54007 | MPL-2.0. Preserve notices; provide corresponding covered source including modified files and reproducible patch set. |
| Bergamot translator | 9271618ebbdc5d21ac4dc4df9e72beb7ce644774 LICENSE blob a612ad9813b006ce81d1ee438dd784da99a54007 | MPL-2.0; same source availability obligations. |
| Marian fork | 2781d735d4a10dca876d61be587afdab2726293c LICENSE.md blob 878908214b517318c946a7d97b2239397c739181 | MIT; include copyright and permission notice. |
| intgemm | f7401513da71758dacce52fed1c7855549abee59 LICENSE blob 0d57f7b94017084fa8e42e6d65649fa6dea51155 | MIT; include notice. |
| SentencePiece fork | ae41b7740d7006596bb9257e83340b2620db9d00 LICENSE blob d645695673349e3947e8e5ae42332d0ac3164cd7 | Apache-2.0; include applicable notices and modification notices. |
| ssplit-cpp | a311f9865ade34db1e8e080e6cc146f55dafb067 LICENSE.md blob a2dfa77b7b56a014c36a223c632589d477dccd3a | Apache-2.0 code; optional nonbreaking_prefixes are separately LGPL-2.1, file-based. Determine actual inclusion; do not bundle those files implicitly. |
| Intel oneMKL | vcpkg baseline 9eec002df1cd109f8f104cd966a763daf9751489, ports/intel-mkl/vcpkg.json blob 26b63c4749b89f0fb009e6773bd762d0c55e105c | Port version 2025.2.0#1; license field null. Static CRT/static sequential link in port design. Exact build log/link inventory and Intel supplied license/redist terms required; port does not itself grant rights. **Open blocker.** |
| Other compiled/transitive dependencies | Pinned gitlinks and vcpkg manifest, build-time link commands | Pending complete linked-component inventory (including PCRE2 and vendored libs if linked), license texts/notice hashes, compiler CRT and runtime dependency inspection. Cloned submodule does not prove inclusion in DLL. |

Sources:
- https://github.com/mozilla/translations/blob/main/README.md (publisher model license)
- https://github.com/Freeesia/BergamotTranslatorSharp/blob/70944256e6d425467e1bb56cd4f06059c0bb4aa5/LICENSE
- https://github.com/browsermt/bergamot-translator/blob/9271618ebbdc5d21ac4dc4df9e72beb7ce644774/LICENSE
- https://github.com/browsermt/marian-dev/blob/2781d735d4a10dca876d61be587afdab2726293c/LICENSE.md
- https://github.com/kpu/intgemm/blob/f7401513da71758dacce52fed1c7855549abee59/LICENSE
- https://github.com/browsermt/sentencepiece/blob/ae41b7740d7006596bb9257e83340b2620db9d00/LICENSE
- https://github.com/browsermt/ssplit-cpp/blob/a311f9865ade34db1e8e080e6cc146f55dafb067/LICENSE.md
- https://github.com/microsoft/vcpkg/blob/9eec002df1cd109f8f104cd966a763daf9751489/ports/intel-mkl/portfile.cmake

Next evidence: in the next substantive research CI revision, collect exact vcpkg installed status, license hashes and link libraries/PE imports, source version/patch inventory, model-specific rights and redistribution conditions. Do not upload unapproved model/binary or vendor license artifacts to Git. If Intel redistribution cannot be cleared, evaluate a separately reviewed OpenBLAS native x64 build (not assumed equivalent in latency/memory or already supported by the wrapper). No production model approval solely from public license labels.
