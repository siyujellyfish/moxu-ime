# P3.3 / M7 — translation batch checkpoint

Base: f98c4aa9f4ebda761f0131c2e95378af6ebae156c31b8418f489fc11694b6265 (main).
P3.2 remains on work/p3-host-service, blocked at real AdviseKeyEventSink and registered Win11 acceptance. Independent M7 work is permitted by plan.md and execution.md; no host code copied or active sink changed. Two work branches, Phase 3 PR budget unchanged.

## First implementation (pending Windows validation)

- Separate explicit ZhEn and EnZh UTF-8 dictionary resources, immutable shared MXD1/MXF1 lexicons. No inversion, network, implicit script conversion or NMT fallback.
- Bounded exact lookup (256 input bytes, 1–16 results), ASCII case folding for English, collapse ASCII spaces, reject control and other whitespace. Preserve Chinese source script. Distinguish miss from invalid query. Reject empty/mixed-mode dictionaries and noncanonical keys at startup.
- VerifiedDictionary requires two independently supplied directional manifest digests, validates existing MXR/MXD/MXF bytes and retains ordered pins; both must load before publication. Caller still owns trusted paths, correct direction and resource/license approval. No changes to existing dictionary format or learning registry.
- Extend existing core mode and resource integrity tests, no new test functions, external package, workflow or PR. Tiny original synthetic rows are not corpus or accuracy evidence. No approved production bilingual resource, measured dictionary K latency, worker transport, NMT model or host connection yet. Existing NMT memory/installer and license blockers remain; do not lower K.
- Validate existing T01/T02 and dependent interface zones with cumulative Extended; do not advance baseline on failure or cancellation.

2026-12-31: 52940177999 at 8a7a2b1 failed strict rustfmt before compilation. 7dcd971 retains all four canonical formatter outputs, no functional change. This substantive model feasibility review and checkpoint requests the existing cumulative Extended validation on the formatted sources. No baseline advance. See ../nmt-lightweight-evaluation.md for candidates; no shipping model selected, no third-party weights fetched/committed, no dependency or workflow added.

## 2026-12-31 — M7 model route selection and research handoff
Source-only cumulative Extended 52950887241 at 36b33c4c8644fad086452dd35eb9ece8a6579d716922f86a85a66ae5d881cfba succeeded; dictionary source regression evidence, not bilingual corpus or real inference. Baseline file deliberately unchanged pending cumulative new scope. User instructed to use new model as current phase mainline if superior at research closure. Relative evidence 52956538976 and 52959534519 supports choosing Bergamot for P3.3 development only. Full research history fast-forwarded into this batch (research parent eb800171a4f97e46d395cf8d374bce0d0e59029b6e57397eb346dfac747b2497); see ../nmt-model-selection.md. Prior host fixture CI 52950992217 passed; OS dispatch still P5. No new production NMT enablement, no authorized distribution, no new PR. Existing model milestone workflow retargeted to work/p3-translation, W16 only with phase memory and dependency audit; Extended checkpoint triggers ordinary cumulative gate. Need both exact runs and remaining gates before delivery. Temporary research branch can be retired after verifying transfer; connector may lack branch deletion.
