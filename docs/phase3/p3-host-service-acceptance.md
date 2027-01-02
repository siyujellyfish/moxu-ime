# P3.2 pre-PR acceptance review — 2027-01-02

Controlling criteria: [plan](plan.md), [M4–M6 execution](execution.md), [UI V1.0](ui-v1.0.md), [validation zones](test-zones.md), [P5 external handoff](win11-p5-handoff.md). This is an evidence inventory, not batch acceptance, release approval, a change of scope, or authority to activate the TIP.

## P32-01 — DONE-DEV

[Implementation `3e9c39acb79eb63a242e4c2fc9c05029f513ae782c69c5f9f8acb83076d79ab4`](https://github.com/siyujellyfish/moxu-ime/commit/3e9c39acb79eb63a242e4c2fc9c05029f513ae782c69c5f9f8acb83076d79ab4) passed [Windows Extended 53313098748, job 165104512782](https://github.com/siyujellyfish/moxu-ime/actions/runs/53313098748/job/165104512782). This resolves the transport finding in the historical reviews below. The log confirms the exact head, ancestor `498b29c`, interface risk and full T01–T07 selection. Formatting, Clippy with warnings denied, workspace Debug/Release, docs, selected zones, all four required Windows fixtures and offline resource reproducibility passed. The interface baseline advances to this tested commit.

| Evidence | Observed result |
|---|---|
| IPC (33 tests) and standalone TSF composition fixture | Two live Workers with the same connection have distinct cancellation state. A foreign Worker paired with the real runtime stop handle was rejected without sending a frame, scheduling an edit or changing the document. Both endpoints were reaped. The matching handoff returned 命 and focus loss skipped the deferred edit. |
| TSF (31 tests in each profile) and settings (11 tests) | Stale host session/generation and replaced settings rejected in the fixture. Startup focus loss prevented spawn. The staged attachment reached admission, rejected a denied cookie and rebuilt with fresh identity. |
| Learning (11 tests) and authenticated bridge | Service recovery and terminal failure checks passed in module_worker. Sensitive and disabled learning stayed denied. Retained COM/HWND composition, selection, commit, fresh preedit and cancel passed. The verified Runtime receipt produced stable SQLite count 1. |

Reproduce on Windows x64 at the implementation commit with Extended full scope. For the focused fixture use `cargo run --locked --release -p moxu-tsf --example tsf_composition_smoke` without arguments. The strict positive HostAttachment edit remains PENDING (desktop or activation metadata). This evidence covers the supervised transport binding only. P32-02/03 still own production trust, registration and integration. The installed TIP stays passive and external Win11 validation remains pending for P5.

## Historical evidence

| Head / run | Result and limits |
|---|---|
| `2e7b983321b452c0b44c677c35f0bcecf1f3c322969bc87a506b05537373aca4` / [53283511133](https://github.com/siyujellyfish/moxu-ime/actions/runs/53283511133), job 165011429595 | GPUI locked helper, pinned upstream build, independent HWND, save handler, TOML and independent strict watcher passed. Not a physical input test. |
| `5774b5cf116246659c0db686b7a9daa9f52c868e1d6289f43021f5138d9003d2` / [53286610254](https://github.com/siyujellyfish/moxu-ime/actions/runs/53286610254), job 165021404509 | Selected fmt/Clippy/Debug and required Windows fixtures, deterministic offline resource compiler. Verified executable pin/mutation, settings binding, synthetic TSF/HWND, service and reopened SQLite. Strict positive attachment PENDING. |
| `cae0e1d2737ddc7fe574bd0d84f7ad72c1b5bc5cc66d8c673a4f222474188987` / [53287570384](https://github.com/siyujellyfish/moxu-ime/actions/runs/53287570384), job 165024409109 | Selected lifecycle/source retirement regression passed. |
| `c8688630afb84ff9c0427d7cd28d3e9ae2907e216cc47f91289f037a7d65bddc` / [53288187545](https://github.com/siyujellyfish/moxu-ime/actions/runs/53288187545), job 165026323814 | Latest successful interface baseline. Selected fmt/Clippy/Debug and all four required Windows fixtures; core 25, TSF 25, learning 11, IPC 32 tests. Not full Workspace acceptance. |
| `9f0db743a59af1b83a1352820b662c7593c09411099b0c5f29cffb708f6dc1e4` / [53288814306](https://github.com/siyujellyfish/moxu-ime/actions/runs/53288814306), job 165028304523 | Startup focus/permit binding staged; one Rustfmt signature difference stopped before compilation. No evidence advance. |

## Acceptance matrix

| Existing requirement | Evidence | Remaining |
|---|---|---|
| A/C/D UI, candidate state, keyboard and mouse selection, stable presentation | Native UI and IPC/TSF fixture regressions on successful baseline chain | Representative synthetic coverage; audit outstanding UI V1.0 scenarios and real mixed DPI/accessibility/host behavior. Do not treat IPC-only latency as end-to-end performance. |
| COM registration and unregistration, key callbacks, composition and focus | Actual DLL factory/ABI/unload and synthetic COM document fixtures pass; tsf_profile example implements explicit disposable profile registration and cleanup, with documented manual COM registration | Production registration/transaction ownership and active processor integration not delivered. External standard-user execution belongs to P5.1; no production activation until acceptance. |
| Nonblocking authenticated service, deadlines, identity, cancellation and recovery | Worker/pipe/Runtime fixtures, settings revocation, bounded recovery, exit classification and malformed request regression at c868863 | Verify staged startup focus revocation; exact Worker identity binding remains unresolved. |
| Privacy and independent authorization | Missing scope/disabled compartment rejection, explicit ordinary metadata, actual focused-context checks; strict negative HostAttachment test and rebuild pass | Positive strict attachment reports PENDING on CI desktop/activation. Independent trusted user/field policy source still absent; no authorization from Ready, TOML or a cached scope hint. |
| Candidate rendering fallback and GPUI/TOML persistence | Actual HWND, D2D/software/GDI fallback, stale selection, and GPUI handler-to-file-to-watcher evidence | GPUI run is at 2e7b983; subsequent watcher lifecycle changes validated in selected zones, not a fresh upstream GUI run. Full real-host display/interaction remains P4/P5. |
| Applied receipt and service-owned SQLite | Retained synthetic COM/HWND and verified Runtime fixture reopened SQLite with stable count 1; rejected/retired cases tested | Production host-to-service learning activation is not demonstrated; keep fail-closed. |
| Trusted launch and install namespace | VerifiedExecutable test rejects wrong SHA-256 and mutation; retained file guard with fixed path; fixture-only resource pins | Independently approved production manifest, signed release artifacts, secure directory namespace/ACL and dependencies not proven. Installer feasibility spike is not a production installer. |
| Required performance | 100 typed IPC round trips at c868863: p50 29 us, p95 44 us on CI | Not keystroke-to-displayed-candidate latency. UI V1.0 P95 <=10 ms and P99 <=20 ms remain unchanged; record appropriate measurement and retain target-machine gate. |

## Blocking items at the original review

1. Restore canonical formatting and validate the staged startup-focus change. Latest source head is not a successful baseline.
2. Resolve the exact supervised transport/host identity mismatch found in review; require appropriate negative and positive regression. A prior write attempt was refused by the tool and did not change the remote branch. No implementation or new CI is claimed here.
3. Resolve independently implementable production registration, launch-policy and host integration work under the existing plan. Do not infer approval from fixture consent or a development digest. Review remaining UI V1.0 functional coverage and basic performance evidence.
4. Obtain exact cumulative Windows regression for the corrected head. Only advance validation-base from an applicable successful ancestor. Then conduct the existing pre-PR review, required full PR gate, squash merge and main Integration; no early PR or gate bypass.
5. P5.1 retains external Win11 execution (registered real host, sensitive fields, actual OS focus/key dispatch, physical mouse, DPI, install/update/rollback), and P5.2 retains release trust and quality gates. The strict positive fixture is not a pass on the current runner.

Main at review: `f98c4aa9f4ebda761f0131c2e95378af6ebae156c31b8418f489fc11694b6265`. No open PR. Normal active branches remain host/service and translation; historical model benchmark is not an active development branch. Do not change model profile, PR budget, CI, dependencies, formal TIP activation or original acceptance criteria as part of this review. This documentation-only review does not trigger a new checkpoint run or update validation-base.

## Subsequent verified checkpoint (2027-01-02)

Exact c62c0f9 / [53293367102](https://github.com/siyujellyfish/moxu-ime/actions/runs/53293367102), job 165042612252, passed selected Windows fmt/Clippy/Debug and all four required fixtures. The startup focus-revocation test passed; formatting and startup regression are no longer outstanding on that exact head. The interface baseline is advanced to c62c0f9. Strict positive attachment still explicitly PENDING. Identity binding and production authorization/registration/integration remain open. New diagnostic HOST_CANDIDATE_TIMING in the existing synthetic thread/pipe fixture records last key callback through first HWND presentation; no percentile, physical input or compositor claim. Results pending on the new commit. Existing full PR and P5 gates unchanged.

## Subsequent timing and profile transaction checkpoint (2027-01-02)

Exact c2dcd89 / [53294143915](https://github.com/siyujellyfish/moxu-ime/actions/runs/53294143915) passed selected Windows tests and fixtures. Four synthetic last-key-to-first-HWND samples: thread 33.759/6.465 ms, pipe 20.832/19.008 ms. First HWND stage dominates; no percentile or product performance pass. Baseline advances to c2dcd89. New disposable profile transaction ordering and rollback tests are staged, not a real registration success. Production ownership, standalone removal reconciliation, exact transport binding and actual host enablement still outstanding. P5 external remains pending.

## Registration reconciliation staging (2027-01-02)

Exact b765b1c / [53297898930](https://github.com/siyujellyfish/moxu-ime/actions/runs/53297898930), job 165056862426, passed full workspace Debug/Release, fmt/Clippy/docs, selected Windows fixtures and offline reproducibility; four registration/removal ordering and failure-injection tests passed. Strict positive attachment still PENDING. Verified interface baseline is b765b1c. Rendering factory change 498b29c / 53299015943 is still under selected validation (format passed at staging). Stage independent pure reconciliation classifier without checkpoint trigger to avoid cancelling that exact CI. Require independent observation of service, language profile, category, enabled state and ownership. Distinguish complete absence from partial, unknown and conflicting states; no execution or authority from classification. Tests exercise all four observations in every component, unknown in otherwise absent profile, orphan category, and missing/conflicting ownership. Actual observation provider, secure installation inventory, ownership-bound mutation and external P5 execution remain open. Worker identity write restriction unchanged. No new workflow, dependency, PR or model change; new code unvalidated.
