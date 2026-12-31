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

## oneMKL clarification and observed build inventory (2026-12-31)
Intel's official oneMKL License FAQ (updated 2019-12-11) explicitly allows redistribution subject to ISSL, no royalties and no copy-count limit. Intel's 2017 redistributables guidance includes static libraries. These are positive general publisher statements, not a substitute for the exact 2025.2.0 component license: newer binary-only terms and third-party notices must be matched to the actual package. Sources:
- https://www.intel.com/content/www/us/en/developer/articles/tool/onemkl-license-faq.html
- https://www.intel.com/content/www/us/en/developer/articles/technical/which-intel-math-kernel-library-intel-mkl-libraries-are-redistributables.html
- https://www.intel.com/content/www/us/en/docs/dpcpp-cpp-compiler/developer-guide-reference/2025-2/redistribute-libraries-when-deploying-apps.html

Verified from successful run 52956538976 / job 163958838757 (head 7e6f86e9544dc1fc2775751ceef285001ea5ca2a80243191b808cd9e40d3c226): vcpkg installed intel-mkl:x64-windows-static@2025.2.0#1 (package ABI ad8fb1308a2b72e2355a159f85bec2bd0b211965e3405f832f8d7625921d8bfb). CMake Found MKL line names mkl_intel_ilp64.lib, mkl_sequential.lib and mkl_core.lib. Installer copied share/intel-mkl/licensing/license.rtf, copyright, third-party-programs.txt and component-specific notices; PCRE2 copyright was copied. These are actual configure/install observations, not a complete final linker list or recovered license text. Keep MKL as primary research configuration; OpenBLAS only if exact terms or performance fail, not merely because the port license field is null.

Added tools/nmt-research/audit-native.ps1 for the next substantive research milestone: collect installed package identities/ABIs, exact notice and library SHA-256s, actual DLL link command library names and generated DLL/fixture PE dependencies. Fail on missing expected evidence; hashes are not legal review and no vendor code or license contents are uploaded. This source-only checkpoint intentionally lies outside the model workflow push-path filter, so it does not cancel the active allocator run 52959534519. Script is not yet executed; integration into the next exact-head CI and review of actual component terms remain pending. Need source/patch availability for MPL components, actual linked vendored library inventory and model provenance, all necessary notices, and original K gates before distribution.

## Actual inventory milestone 52965731979
Audit script completed metadata collection despite parity failure of job. Actual installed intel-mkl 2025.2.0#1 and pcre2 10.49, linker tlog includes MARIAN, BERGAMOT-TRANSLATOR, INTGEMM, MKL_CORE/INTEL_ILP64/SEQUENTIAL, PCRE2-8, SENTENCEPIECE(_TRAIN), SSPLIT and Windows libraries. PE dependent DLLs KERNEL32, SHELL32, ole32, dbghelp; fixture also bergamot.dll. Exact notice/link inputs and hashes in nmt-phase-memory-52965731979.json. Link command input inventory does not prove all transitive code included. Exact Intel license text/terms, PCRE2 license and vendored/CRT attribution, model provenance, MPL covered source delivery remain unresolved. No redistribution approval.
