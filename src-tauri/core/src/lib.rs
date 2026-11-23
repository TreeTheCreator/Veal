//! What the desktop app and the daemon share (plan-19). Nothing here depends
//! on Tauri, so all of it can run without a window.

pub mod agents;
pub mod integration;
pub mod client;
pub mod log;
pub mod orchestra;
pub mod pipe;
pub mod protocol;
pub mod proxy;
pub mod pty;
pub mod session;
pub mod sysproxy;
pub mod userenv;
pub mod waiters;
pub mod worktree;
