# Passive TSF spike
Not installable. The initial COM DLL passed Windows x64 build, three tests and two exports in run 51953415215 (91b32dc). New changes integrate the root workspace, add passive sink registration and a read-only TSF environment probe. No input interception or host edits. No actual profile registration yet.
Build: cargo test --workspace --locked; cargo build --workspace --all-targets --locked --target x86_64-pc-windows-msvc.
On a Windows 11 test machine: cargo run -p moxu-tsf --example tsf_probe --locked. This probes system COM classes without changing profiles.
References: https://learn.microsoft.com/en-us/windows/win32/tsf/text-service-registration ; https://microsoft.github.io/windows-docs-rs/doc/windows/Win32/UI/TextServices/trait.ITfKeyEventSink_Impl.html ; https://microsoft.github.io/windows-docs-rs/doc/windows/Win32/UI/TextServices/struct.ITfKeystrokeMgr.html . Actual callback lifecycle, reentrancy, cleanup on failed activation, sensitive contexts and edit sessions require further testing.

Profile helper and explicit VM procedure: ../../tools/tsf-register/README.md. Read-only status is safe for CI; registration is not run by CI. Edit-session helper does not perform host writes until composition integration.
