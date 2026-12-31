//! Full syncs of the real engine with the bundled rclone, in a test folder.
//!
//! `host.rs` runs the engine in its own process for each test, and
//! `support.rs` makes the account, the online side, and the checks. A failed
//! test prints the events and keeps its folder.
//!
//! Each change of sync code adds or changes a test here (AGENTS.md).

mod host;
#[cfg(unix)]
mod sign_in;
mod support;
mod update;

mod accounts;
mod all_changed;
mod failures;
mod folders;
mod generated;
mod interrupted;
mod issues;
mod letter_case;
mod placeholders;
mod resync;
mod smb;
mod speed_limit;
