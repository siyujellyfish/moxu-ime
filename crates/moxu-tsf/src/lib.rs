//! Activation-only COM spike. Not a usable IME yet.
#[cfg(windows)]
mod server;
pub mod preedit;
#[cfg(windows)]
mod key_sink;
