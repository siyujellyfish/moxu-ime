# Native candidate mouse selection

The no-activate popup now returns MA_NOACTIVATE rather than eating the click. WM_LBUTTONUP maps client coordinates to deterministic horizontal/vertical candidate cells, highlights the hovered/selected cell, and stores a single-use selection index. The host consumes that index through take_mouse_intent and resolves text from its own candidate model; the UI still never writes the document. The IPC fixture synchronously dispatches WM_MOUSEACTIVATE/WM_LBUTTONUP, checks outside/invalid clicks do not hide or select, then selects absolute index 803 (local page index 3) exactly once without changing the foreground window. D2D and GDI render the same per-cell layout. This is a WndProc hit-test fixture; a live message pump in the production service and real hardware mouse/host dispatch remain separate acceptance work.

First Windows Clippy run caught three exact binding issues: SetTextColor requires COLORREF, SendMessageW requires Option<WPARAM>/Option<LPARAM>, and a no-longer-used DIP height. Corrected the windows-rs 0.62.2 types and removed the unused value; no lint suppression. Exact rustfmt output committed and strict formatting restored.

First Windows Clippy pass caught one idiomatic Option guard; replaced the explicit `is_none` return with `?`. No lint suppression. Rustfmt output committed and strict format check restored.
