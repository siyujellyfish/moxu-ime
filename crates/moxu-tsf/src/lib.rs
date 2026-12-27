//! Activation-only COM spike. Not a usable IME yet.
#[cfg(windows)]
pub mod composition;
#[cfg(windows)]
pub mod edit_session;
#[cfg(windows)]
mod key_sink;
pub mod preedit;
#[cfg(windows)]
pub mod privacy;
#[cfg(windows)]
pub mod layout;
#[cfg(windows)]
mod server;
