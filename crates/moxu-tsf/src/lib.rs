//! Activation-only COM spike. Not a usable IME yet.
#[cfg(windows)]
mod server;
pub mod preedit;
#[cfg(windows)]
mod key_sink;
#[cfg(windows)]
pub mod edit_session;
#[cfg(windows)]
pub mod composition;
