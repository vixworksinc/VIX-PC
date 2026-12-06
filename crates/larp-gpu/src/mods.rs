//! The F8 mod menu, on the runtime side: its per-frame tick, its controller
//! input and the switch that keeps the title's input neutral while it is up.
//!
//! Ported from Leonida-Buns-Menu's `crates/victory-gpu/src/mods.rs`
//! (GPL-3.0-or-later); see `crates/victory-mods/NOTICE.md`. The menu's state
//! lives in `victory-mods`; the panel is drawn by `host/modpanel.rs`.
//!
//! Who calls what, and on which thread:
//!
//! - the present thread: [`tick`] once per presented frame (features, the
//!   frame-rate readouts, the settings flush), and the panel's draw, which
//!   reads the keyboard and the mouse;
//! - the input thread (`victory-hle`'s `gameinput`): [`pad`] at every poll,
//!   with the merged pad (XInput, DualSense, generic HID), and
//!   [`crate::overlay_has_input`] to decide whether the title gets neutral
//!   input.
//!
//! Nothing here touches the title's memory. Game features plug in through
//! [`vix_mods::features::register`]; [`register_builtin_features`] is
//! the place to list this game's own.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use vix_mods::keys::Key;
use vix_mods::menu;

/// The panel is open (mirrored from the menu after every key it takes).
static OPEN: AtomicBool = AtomicBool::new(false);
/// The panel closed while a key that drives it was still held: the title
/// does not see that key until it is let go (Esc would open its pause menu).
pub(crate) static KEYS_HELD: AtomicBool = AtomicBool::new(false);
/// The same for the pad's buttons (B closing the panel at the root).
static PAD_HELD: AtomicBool = AtomicBool::new(false);

/// `VICTORY_MOD_MENU=0`: the mod menu is left out of the run altogether (no
/// keys read, nothing drawn, no tick), for an A/B against the same build.
pub(crate) fn enabled() -> bool {
    vix_mods::enabled()
}

/// Whether the mod menu has the title's input now: open, or just closed with
/// one of its keys or buttons still held.
pub fn input_taken() -> bool {
    OPEN.load(Ordering::Relaxed)
        || KEYS_HELD.load(Ordering::Relaxed)
        || PAD_HELD.load(Ordering::Relaxed)
}

/// The player may walk and look around while the menu is open (its `menu.move` switch).
static MOVE: AtomicBool = AtomicBool::new(true);

/// Whether the title still gets movement while the menu has the rest of its input.
pub fn movement_allowed() -> bool {
    MOVE.load(Ordering::Relaxed)
}

/// Reads the menu's open state into [`OPEN`] after a key.
pub(crate) fn mirror_open() -> bool {
    let open = menu::visible();
    OPEN.store(open, Ordering::Relaxed);
    open
}

/// The pad buttons the menu reads, from the first connected pad as
/// `victory-hle` merged it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PadButtons {
    pub left_shoulder: bool,
    pub right_shoulder: bool,
    pub up: bool,
    pub down: bool,
    pub left: bool,
    pub right: bool,
    pub a: bool,
    pub b: bool,
}

impl PadButtons {
    fn any(self) -> bool {
        self != PadButtons::default()
    }

    fn chord(self) -> bool {
        self.left_shoulder && self.right_shoulder
    }

    /// The menu keys whose buttons went down since `was`.
    fn edges(self, was: PadButtons) -> Vec<Key> {
        [
            (self.up, was.up, Key::Up),
            (self.down, was.down, Key::Down),
            (self.left, was.left, Key::Left),
            (self.right, was.right, Key::Right),
            (self.a, was.a, Key::Enter),
            (self.b, was.b, Key::Esc),
        ]
        .into_iter()
        .filter(|(now, before, _)| *now && !*before)
        .map(|(_, _, key)| key)
        .collect()
    }
}

static PAD_WAS: Mutex<PadButtons> = Mutex::new(PadButtons {
    left_shoulder: false,
    right_shoulder: false,
    up: false,
    down: false,
    left: false,
    right: false,
    a: false,
    b: false,
});

/// One input poll's pad (`None`: no pad). LB+RB opens and closes the panel;
/// while it is open the D-pad moves, A selects and B goes back. Returns
/// whether the title should get neutral input this poll.
///
/// While the F1 settings menu is open it owns the pad, so nothing here acts.
pub fn pad(buttons: Option<PadButtons>) -> bool {
    if !enabled() {
        return false;
    }
    let now = buttons.unwrap_or_default();
    let mut was = PAD_WAS.lock().unwrap_or_else(|e| e.into_inner());
    if !crate::overlay::middle_shown() {
        if now.chord() && !was.chord() {
            menu::key(Key::F8);
        } else if OPEN.load(Ordering::Relaxed) {
            for key in now.edges(*was) {
                menu::key(key);
            }
        }
    }
    *was = now;
    let open = mirror_open();
    // Held through the close (the chord, or B at the root): kept from the
    // title until every button is let go.
    let held = if open { now.any() } else { PAD_HELD.load(Ordering::Relaxed) && now.any() };
    PAD_HELD.store(held, Ordering::Relaxed);
    input_taken()
}

/// This game's own features. Each one is a `vix_mods::Feature` (a page
/// in the menu and a call per frame); list it here, or call
/// `vix_mods::features::register` from wherever it is built. See
/// `crates/victory-mods/src/features.rs` for the rules a feature that reads
/// or writes the title's memory must follow (no guessed addresses).
fn register_builtin_features() {
    // None yet.
}

/// Builds the menu once, before the first frame that can draw it.
pub(crate) fn install() {
    static DONE: std::sync::Once = std::sync::Once::new();
    DONE.call_once(|| {
        if !enabled() {
            return;
        }
        register_builtin_features();
        menu::install_default();
    });
}

/// Frame timing for the readouts, refreshed four times a second.
struct Timing {
    last: Option<Instant>,
    since: Instant,
    frames: u32,
    worst: Duration,
}

static TIMING: Mutex<Option<Timing>> = Mutex::new(None);

/// Called once per presented frame, on the present thread.
pub(crate) fn tick() {
    if !enabled() {
        return;
    }
    vix_mods::frame();
    MOVE.store(menu::toggle("menu.move"), Ordering::Relaxed);
    // The game features, as upstream ticks them: on the present thread, once a frame.
    // `pedpool::auto` starts the F4/F5/F6/F12 key thread and finds the player once the
    // world is up; each feature throttles its own work.
    vix_mods::pedpool::OVERLAY_KEYS.store(crate::overlay::middle_shown(), Ordering::Relaxed);
    vix_mods::pedpool::auto();
    // A save loading (or the first world coming up): the game features wait for the new
    // player to settle (`vix_mods::scriptvm::world_settling`); the menu itself stays up.
    if !vix_mods::scriptvm::world_settling() {
        vix_mods::vehicles::tick();
        vix_mods::wardrobe::tick();
        vix_mods::weapons::tick();
        vix_mods::weather::tick();
        vix_mods::money::tick();
        vix_mods::extras::tick();
        vix_mods::features::tick();
    }
    let now = Instant::now();
    let mut slot = TIMING.lock().unwrap_or_else(|e| e.into_inner());
    let t = slot.get_or_insert(Timing {
        last: None,
        since: now,
        frames: 0,
        worst: Duration::ZERO,
    });
    if let Some(last) = t.last {
        t.frames += 1;
        t.worst = t.worst.max(now - last);
    }
    t.last = Some(now);
    let window = now - t.since;
    if window >= Duration::from_millis(250) && t.frames > 0 {
        let fps = f64::from(t.frames) / window.as_secs_f64();
        let mut m = menu::global();
        m.set_readout("fps", format!("{fps:.1} fps"));
        m.set_readout(
            "frame",
            format!("{:.1} ms, worst {:.0} ms", 1000.0 / fps, t.worst.as_secs_f64() * 1000.0),
        );
        m.set_readout("uptime", menu::uptime());
        // Switches and choices only mark the menu dirty; writing them here, on
        // the present thread, means a crash cannot lose the last change.
        m.autosave();
        drop(m);
        *t = Timing {
            last: Some(now),
            since: now,
            frames: 0,
            worst: Duration::ZERO,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pad_edges_map_to_menu_keys_once() {
        let all = PadButtons {
            up: true,
            down: true,
            left: true,
            right: true,
            a: true,
            b: true,
            ..Default::default()
        };
        assert_eq!(
            all.edges(PadButtons::default()),
            vec![Key::Up, Key::Down, Key::Left, Key::Right, Key::Enter, Key::Esc]
        );
        assert!(all.edges(all).is_empty(), "held buttons do not repeat");
    }

    #[test]
    fn the_chord_needs_both_shoulders() {
        let lb = PadButtons {
            left_shoulder: true,
            ..Default::default()
        };
        assert!(!lb.chord());
        assert!(PadButtons {
            right_shoulder: true,
            ..lb
        }
        .chord());
    }
}
