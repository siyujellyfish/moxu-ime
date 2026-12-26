# Disposable Windows 11 VM procedure (not production installer)
The profile helper only manipulates TSF profile metadata, not COM registry. Use a snapshot, standard user, x64 PowerShell. Never elevate or change the default IME to work around a failed test. No automated registration in CI.
1. Build the workspace with --locked and the x64 target. Build the tsf_profile example and run status. Stop if the project CLSID is already present.
2. Confirm both HKCU and HKLM Software\Classes\CLSID\{73BB6C39-2D4E-4DB9-92C1-5847A65F19C3} do not exist. Add only HKCU own CLSID/InprocServer32 default value with the absolute path to the built moxu_tsf.dll and ThreadingModel=Apartment. No HKLM changes.
3. Run tsf_profile register --disposable-vm. Verify status from a fresh process. Record exact HRESULT/permissions. If failure, run unregister --disposable-vm and verify absence before removing own registry entry.
4. Switch manually to the profile in Notepad; currently passive only, no keys consumed. Do not test private text. Switch back before cleanup.
5. Run unregister --disposable-vm, verify absence in a new process, remove only the exact own HKCU CLSID entry created in step 2 after verifying DLL path. Restart host and check profile is gone. Restore VM snapshot if incomplete.
No permission, registration, or rollback success claimed until this procedure is executed. GUI host interaction and real edit sessions remain pending.
