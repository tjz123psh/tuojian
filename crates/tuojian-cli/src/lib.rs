//! Command line surface for tuojian, plus the pieces that only the CLI needs.
//!
//! The daemon lives in `tuojian-ipc` and is reachable through the `daemon`
//! subcommand of the `tuojian` binary, so there is exactly one executable to
//! keep in sync when the service re-executes itself.
//!
//! This crate must not link GTK: the `tuojian` binary is what niri ends up
//! spawning when the thin client cannot reach the service, and the GUI is a
//! separate executable invoked from here.

pub mod diagnostics;
pub mod release;
pub mod shortcuts;
pub mod ui;
