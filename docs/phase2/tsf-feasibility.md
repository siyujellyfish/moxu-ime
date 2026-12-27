# Phase 2.1 / W02 — Rust TSF feasibility protocol

Status: PARTIAL, Windows Server CI runtime evidence below. Real Windows 11 desktop/profile and privacy gates remain open.

## Scope
Windows 11 x64 desktop, native in-process COM DLL using windows-rs. No GPUI, IPC, dictionaries or NMT in this spike. Test-only fixed composition (a → ㄅ, b → ㄆ, Enter commit, Esc cancel); not final keyboard layout. Unhandled keys pass through. No persistent input logging.

## Implementation sequence
1. Pin windows crate compatible with workspace MSRV after checking generated bindings. cdylib moxu-tsf, separate registration utility; stable project-owned CLSID/profile GUID, zh-TW LANGID 0x0404.
2. Export DllGetClassObject and DllCanUnloadNow with system ABI; IClassFactory CreateInstance rejects aggregation, QueryInterface follows COM identity, LockServer and live objects prevent unload. DllMain no initialization beyond necessary loader-safe work. No panic crosses ABI.
3. Implement ITfTextInputProcessorEx (including base Activate/Deactivate), ITfKeyEventSink. Retain thread manager/client ID only while active; AdviseKeyEventSink then Unadvise on teardown; unwind partial activation. Thread-affine state, no raw COM pointers across threads; avoid locks across callbacks.
4. OnTestKeyDown/Up pure eligibility, OnKeyDown handles only supported keys; use ITfContext::RequestEditSession, check both request and session HRESULT. ITfEditSession uses granted TfEditCookie only. Start composition via ITfContextComposition; update range and selection under write session; EndComposition on commit. Esc removes only owned preedit then ends. ITfCompositionSink handles external termination. No document mutation outside edit session.
5. Track context identity and generation; invalidate on focus loss/external edit/deactivation. Async results never commit stale context. Fail open before mutation; after partial mutation reconcile rather than replay key. Password/restricted fields bypass prototype.
6. Registration tool tests HKCU COM InprocServer32 with Apartment threading and absolute DLL path; ITfInputProcessorProfiles Register/AddLanguageProfile and ITfCategoryMgr keyboard category; verify actual per-user permissions, no silent elevation. Record exact changes and rollback reverse order. Remove only owned GUID entries; no deletion of unrelated profiles. Registration may require alternate supported API/permissions; report before changing install decision.
7. Build x86_64-pc-windows-msvc; inspect exports with dumpbin; test real Win11 Notepad then browser/Office/Electron where available. CI Windows Server is compile/smoke only.

## Evidence matrix
T01 build locked + fmt/clippy/test; T02 exports and class factory invalid CLSID/aggregation; T03 register standard user and enumerate profile; T04 switch IME and activate; T05 preedit a,b and Enter commit exactly once; T06 Esc removes only preedit; T07 unhandled keys pass; T08 focus/context switch and external termination no stale write; T09 repeated activation/deactivation and server lock accounting; T10 unregister and restart host, profile gone; T11 password bypass; T12 failure injection edit session denied, no swallowed unrelated keys. Record OS build, host version/bitness, commit, command, expected/actual, HRESULT, logs without text, PASS/FAIL/NOT RUN. Gate requires T01–T12 evidence or explicit approved scope exception. No real Windows evidence yet.

## References to verify during implementation
Microsoft Learn: https://learn.microsoft.com/en-us/windows/win32/tsf/text-services-framework ; https://learn.microsoft.com/en-us/windows/win32/api/msctf/nn-msctf-itftextinputprocessorex ; https://learn.microsoft.com/en-us/windows/win32/api/msctf/nf-msctf-itfcontext-requesteditsession ; https://learn.microsoft.com/en-us/windows/win32/api/msctf/nn-msctf-itfcomposition ; https://learn.microsoft.com/en-us/windows/win32/api/unknwn/nn-unknwn-iclassfactory . Binding signatures and licensing not yet checked.

## Build evidence batch
PR #1 merged and main integration passed (run 51952455388). Synchronize main once before Windows spike. Temporary branch-only CI resolves lockfile, prints it for review, compiles/tests and checks exports; no installation. Remove temporary workflow after spike and integrate locked crate into root workspace. No registration until activation build evidence exists.

## Evidence 91b32dc
Windows Server 2025 x64 runner, Rust 1.85.1, windows 0.62.2, run 51953415215: locked compile, 3 tests and DLL exports pass. T01 partial (fmt/clippy not yet run); T02 partial (aggregation and actual DLL load not yet tested). T03–T12 not passed. New passive sink and workspace changes require new evidence.

Root workspace build and passive sink bindings pass in 51954229576 (c3cbd65). This is compile evidence only for sink and probe, not real callbacks. Added one-shot edit session boundary with duplicate/error tests, profile registration helper and VM-only procedure; new CI runs read-only system probe/status. Registration and host editing remain untested.

Run 51955403357 (ba97b04) passed 7 workspace tests, system COM/profile query, DLL exports and actual independent-process LoadLibraryExW / aggregation / lock / unload checks. T02 is supported by runtime evidence. Added owned composition wrapper with empty-range guard, termination callback and poison-on-mutation-failure. Not connected to key interception; selection/caret, focus/eligibility, host edits and rollback require actual integration. References: https://learn.microsoft.com/en-us/windows/win32/tsf/compositions ; https://microsoft.github.io/windows-docs-rs/doc/windows/Win32/UI/TextServices/struct.ITfRange.html ; https://microsoft.github.io/windows-docs-rs/doc/windows/Win32/UI/TextServices/trait.ITfCompositionSink_Impl.html .

Run 52028204827 passed the Composition wrapper build. Added isolated ITextStoreACP test host with bounded UTF-16 buffer and actual TSF manager / RequestEditSession. Commit and cancel must preserve pre-existing synthetic text. No keyboard hook, real profile or third-party host, and no claimed result before CI. Test-only lock implementation intentionally rejects nested/async requests; not an application text store for production. Source: https://learn.microsoft.com/en-us/windows/win32/api/msctf/nf-msctf-itfcontext-requesteditsession ; https://microsoft.github.io/windows-docs-rs/doc/windows/Win32/UI/TextServices/trait.ITextStoreACP_Impl.html .

Run 52029226042 at cbf7a1f passed real TSF manager synthetic document commit and cancellation preserving preceding text. Next batch tests multiple independent edit sessions, context-owner termination and stale write rejection, and denied lock. No actual user keystrokes. https://learn.microsoft.com/en-us/windows/win32/api/msctf/nf-msctf-itfcontextownercompositionservices-terminatecomposition .

Run 52029983590 at e79703b passed real TSF multi-session updates, external owner termination with stale-write rejection and denied edit lock preserving text. Synchronize main before PR, run rustfmt normalization and strict Clippy review. Any formatting generated in CI must be committed and rechecked by the unmodified required PR gate; normalization is not a pass for T01. Actual registered service, password bypass and interactive hosts remain unverified.

Run 52030687301 on main-synchronized tree passed strict Clippy and all runtime checks after Rustfmt normalization. Committed the exact normalized Rust source and restored read-only fmt check. Final PR gate must pass on committed sources. This batch is a passive, unregistered research prototype, not a completed W02 gate.
