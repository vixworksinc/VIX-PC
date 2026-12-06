//! Who writes a field: left out of this build.
//!
//! Upstream's `writewatch.rs` (Leonida-Buns-Menu) was a reverse-engineering
//! tool: it set hardware data breakpoints on every thread of the process
//! (`SetThreadContext` on DR0-DR3) and caught them in a vectored exception
//! handler. That is a debugger inside the game, not a feature, and it would
//! fight Broadside's own exception handling, so these calls do nothing and say
//! so.

const OFF: &str = "write watch: not in this build (a debugging tool, left out)";

/// Whether a watch has stopped the probes that wait for it: never.
pub fn paused() -> bool {
    false
}

/// Would watch writes to `fields`.
pub fn arm(_fields: &[usize], _label: &str) -> String {
    OFF.to_owned()
}

/// Would watch reads of `fields`.
pub fn arm_read(_fields: &[usize], _label: &str) -> String {
    OFF.to_owned()
}

/// Would watch a window of `fields`.
pub fn arm_window(_fields: &[usize], _label: &str) -> String {
    OFF.to_owned()
}

/// What the watch is doing.
pub fn status() -> String {
    OFF.to_owned()
}
