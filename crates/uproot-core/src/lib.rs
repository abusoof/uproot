//! Engine of Uproot.
//!
//! The flow is always the same:
//!
//! 1. [`inventory::list`] finds installed programs, including hidden ones.
//! 2. [`fingerprint::Fingerprint::capture`] remembers everything that identifies a
//!    program *before* it is uninstalled, because the evidence disappears with it.
//! 3. [`uninstall::run_official`] runs the program's own uninstaller.
//! 4. [`scan::scan`] looks for what was left behind.
//! 5. [`remove::remove`] moves the chosen leftovers to a backup, from which
//!    [`backup::restore`] can bring them back.
//!
//! Every destructive step passes through [`safety`], which refuses paths and
//! registry keys that belong to Windows whatever the scanner claims.

#![cfg(windows)]

pub mod appx;
pub mod backup;
pub mod fingerprint;
pub mod inventory;
pub mod model;
pub mod names;
pub mod paths;
pub mod personal;
pub mod process;
pub mod registry;
pub mod remove;
pub mod safety;
pub mod scan;
pub mod services;
pub mod shell;
pub mod system;
pub mod uninstall;
