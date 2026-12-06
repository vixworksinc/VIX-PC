//! Recent mod events, kept for the log.
//!
//! Upstream's `crashlog.rs` (Leonida-Buns-Menu) installed its own vectored
//! exception handler and replaced the process's unhandled-exception filter, which
//! would take over Broadside's own crash reporting. This stand-in keeps the same
//! calls but installs nothing: an event goes to the log as it happens, and a
//! crash is reported by Broadside as before.

/// Faults seen by a handler of ours: always 0, since none is installed.
pub fn faults() -> usize {
    0
}

/// Records one event.
pub fn note(line: &str) {
    tracing::debug!(target: "mods", "{line}");
}

/// Upstream installed its exception handlers here; Broadside keeps its own.
pub fn install() {}
