//! The keys the menu understands.
//!
//! Ported from Leonida-Buns-Menu's `keys.rs` (GPL-3.0-or-later). This crate
//! reads no key state: the host turns the keyboard and the pad into these
//! edges (`victory-gpu`'s `host/modpanel.rs` and `mods.rs`) and hands them to
//! [`crate::menu::key`], so a press is handled exactly once.

/// One press the menu acts on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    /// Previous item.
    Up,
    /// Next item.
    Down,
    /// Previous option on a choice, or back one page.
    Left,
    /// Next option on a choice, or into a submenu.
    Right,
    /// Flip the switch, run the action or open the page under the cursor.
    Enter,
    /// Back one page, or close at the root.
    Esc,
    /// The same as [`Key::Esc`] (Backspace and Delete).
    Delete,
    /// Show or hide the panel (F8, or LB+RB on a pad).
    F8,
}
