# P3.3 NMT integration handoff to P3.2 host service

Status: development evidence only, not activation, branch merge, or distribution approval.

## Verified research scope

- 53050138518 (6083fcc): full Extended, five Supervisor tests and synthetic dual-stack WFP proof.
- 53051428034 (08fde67): normal and AppContainer Supervisor 40/40 per direction; isolated service two requests per direction with cold verification/launch and warm inference, prelaunch revocation and reap. Historical cross-run parity still fails (18/20, 19/20); native CI remains failure. Evidence: nmt-native-isolation-53051428034.json.
- Resource verification and model staging are synchronous on the service thread. Neither TSF callbacks nor host named-pipe framing may block on these operations. Actual service worker threading/publication wiring remains to be implemented.

## Integration boundary

The separately maintained host branch work/p3-host-service at 3b38637633acccb2c7e19ce249ca842241c893e385cb813fb0d47f91f3f19c40 currently has spikes/learning/src/bin/moxu-service.rs, spikes/learning/src/service.rs (Runtime, Lease, Connection), and query/snapshot_service.rs. Its disposable fixture transport is explicitly not production privacy authority. Do not treat its fixed fixture lease as an authoritative NMT permission.

After authorized synchronization of the P3.2 and P3.3 batches, own exactly one NmtService per owning service process, outside the TSF key/edit callback. Build Installation solely from approved installation configuration and locally provisioned profile SID; never from a request. The current facade uses AppContainer only. No dictionary-miss escalation or automatic retry. Do not start a replacement if the supervisor is Poisoned or if reap fails; shut down the owning service process.

Host policy must provide a fresh authoritative nmt::Context: nonzero authenticated session, current composition revision, monotonic host policy generation, explicitly enabled NMT, focused eligible field and independently established Normal sensitivity. Unknown/sensitive or revoked settings/focus must fail closed. Do not derive these from peer-controlled request fields alone. The existing settings Binding/Lease and host authenticated session are inputs to this mapping, not by themselves proof of Normal sensitivity. No fabricated fixture policy at production startup.

Service routes explicit translation requests only. Validate bounded text/direction and original absolute deadline (max 3 s) before any resource I/O; use NmtService::request with a live snapshot provider on the owning service thread. Retire and reap before direction replacement; never replay the old request. Poll with fresh context and revalidate authenticated host session/revision/focus/sensitivity and deadline again at TSF edit publication; results are suggestions, never an automatic document write or learning receipt. Revocation, disconnect, settings reload, composition changes and shutdown must retire the worker and discard unpublished results.

## Next verification

- Compile/retest latest facade and warm send-boundary revocation; run the latter against isolated native model on the next justified native milestone.
- Establish authenticated explicit NMT request/response route and independent host policy; test warm/cold, revocation during hashing/launch/IPC/publication, direction switch, disconnect, busy, crash and recovery in real service architecture.
- Measure actual TSF+service+worker concurrent memory, including direction switches and resource/learning modules; current paired test parent numbers cannot satisfy the product budget.
- Preserve strict historical output-difference gate and obtain independent H1 semantic review and redistribution clearance. Synthetic TCP loopback evidence is not complete LAN/internet/UDP denial. Registered Win11 desktop execution remains P5 final acceptance; no other engineering block is deferred merely because it involves Windows.

No new PR or branch. This handoff does not change either branch's activation state.

## Staged explicit route
`spikes/ipc/src/nmt_route.rs` provides non-cloneable HostTicket and a per-connection Route owning NmtService. Reuse MOXU kind 1/2 with MXN1 body; outer ID must match host identity, session/revision/generation checked against independent live trusted snapshot, deadline supplied by broker, no wire permission/path/SID. Burn accepted host IDs even on verification failure, one pending transaction, private worker ID mapped back to original host identity, reject stale/expired/failed response at both boundaries. Disconnect is terminal and retains owner for reap. Service request_bound checks original host snapshot before verification or launch. Four test groups cover identity remapping, spoofing, delayed/revoked publication, replay after failure and disconnect. No named-pipe or TSF wiring, no global singleton guarantee across independently constructed routes; service process must enforce one owner. New tests are synthetic and not yet run; integrate actual route into authorized host transport after branch synchronization.

## Staged native Named Pipe fixture
`server-nmt-native` is a CI-only explicit mode in the existing disposable IPC executable. Reuse current-user DACL, local-only first-instance pipe and verified spawned peer PIDs; independent client worker uses overlapped cancellable I/O. The server receives actual MOXU/MXN1 frames, owns one Route, runs verified isolated model and checks two frozen same-host outputs per direction. Client accepts first ticket and rejects second on changed focus, closes connection, server observes EOF and disconnects/reaps worker; require marker in existing native profile script. Original broker deadline covers read, verification, launch, inference and reply write. Client has explicit minimal environment, no installation parameters. This is not a production authenticated host: fixed synthetic context, client PID is fixture identity only, no independent disconnect observation while inference is pending, no real TSF publication. Native test has not run; no new checkpoint/native path change in this staging commit, to avoid interrupting current formatting repair Extended. Next justified native milestone executes it. Do not claim end-to-end product acceptance.

## Native pipe liveness checkpoint
53054894696 exact 4f01857 full Extended passed four route and three service groups. Native fixture now checks local overlapped pipe with PeekNamedPipe (windows 0.62.2 signature; https://learn.microsoft.com/en-us/windows/win32/api/namedpipeapi/nf-namedpipeapi-peeknamedpipe). Probe only between completed pipe operations; latch any probe failure or extra bytes during outstanding request as revocation; refresh at every service snapshot and before response write. A fixture-only acknowledgment for ID44 (not MXN1) proves route dispatch before client closes; hold back polling the result until real closure, require reject and reap. This tests outstanding transaction cancellation, not necessarily mid-computation. No real host authentication/TSF integration or simultaneous independent watcher during synchronous hashing. Next native test includes conventional/isolated parity, service and route pipe; historical parity unchanged.

## Three-process fixture measurement
Route::sample_triplet obtains service/worker counters and a borrowed owned Child for the already PID-verified host fixture. It never opens an arbitrary PID. In the next native milestone, NATIVE_PIPE_MEMORY will report peak sampled sum of all three live working sets, matching component values, independently sampled private-byte aggregate, sample count and maximum duration of sequential reads. Scope remains disposable fixture (no actual TSF, resource/learning runtime, continuous switch or full cold sampling); the actual 400,000,000-byte product gate is not satisfied by this measure. No new native trigger until substantive milestone.
