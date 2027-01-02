//! Activation-only COM spike. Not a usable IME yet.
#[cfg(windows)]
pub mod async_edit;
#[cfg(windows)]
pub mod authority;
#[cfg(windows)]
pub mod candidate_popup;
#[cfg(windows)]
pub mod composition;
#[cfg(windows)]
pub mod edit_session;
#[cfg(windows)]
pub mod host_attachment;
#[cfg(windows)]
pub mod host_controller;
#[cfg(windows)]
pub mod host_edit;
#[cfg(windows)]
pub mod key_driver;
#[cfg(windows)]
pub mod key_sink;
#[cfg(windows)]
pub mod layout;
pub mod preedit;
#[cfg(windows)]
pub mod privacy;
pub mod profile_transaction;
#[cfg(windows)]
pub mod registration;
#[cfg(windows)]
pub mod reserved_edit;
#[cfg(windows)]
mod server;
#[cfg(windows)]
pub use server::ActivationRuntime;
#[cfg(windows)]
pub mod session_gate;
