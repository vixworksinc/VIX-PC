//! Learn grenade: a thrown frag grenade tears people apart, so the menu watches the explosion
//! types that go off around the player and remembers the thrown grenade's. Only reads.

use std::sync::Mutex;
use std::sync::atomic::{AtomicI32, Ordering};

use crate::menu;
use crate::natives::{call, is_bound};
use crate::pedpool::{entity_coords_native, player_ped_ref};

/// Explosion types looked for.
const TYPES: u32 = 100;
/// Half the size of the box looked in, metres.
const REACH: f32 = 80.0;

/// The learned type: -2 not read from the file yet, -1 none.
static KIND: AtomicI32 = AtomicI32::new(-2);
/// Types already going off when learning began; `None` while not learning.
static BEFORE: Mutex<Option<Vec<u32>>> = Mutex::new(None);

fn path() -> std::path::PathBuf {
    menu::root_dir().join("grenade-type.txt")
}

/// The thrown grenade's explosion type, once learned (kept between starts).
pub fn kind() -> Option<u32> {
    let mut kind = KIND.load(Ordering::Relaxed);
    if kind == -2 {
        kind = std::fs::read_to_string(path())
            .ok()
            .and_then(|s| s.trim().parse::<i32>().ok())
            .filter(|k| (0..TYPES as i32).contains(k))
            .unwrap_or(-1);
        KIND.store(kind, Ordering::Relaxed);
    }
    u32::try_from(kind).ok()
}

/// On the script thread, every tick (an explosion can be over within a few).
pub fn script_thread_tick(image: usize) {
    let mut before = BEFORE.lock().unwrap_or_else(|e| e.into_inner());
    if !menu::toggle("grenade.learn") {
        *before = None;
        return;
    }
    let native = ["IS_EXPLOSION_ACTIVE_IN_AREA", "IS_EXPLOSION_IN_AREA"].into_iter().find(|n| is_bound(n));
    let Some(native) = native else {
        menu::set_toggle("grenade.learn", false);
        menu::set_readout("grenade.status", "cannot learn: not found in this game version");
        return;
    };
    let Some(p) = player_ped_ref(image).and_then(|me| entity_coords_native(image, me)) else {
        return;
    };
    let active: Vec<u32> = (0..TYPES)
        .filter(|kind| {
            let mut args = [
                u64::from(*kind),
                crate::scriptvm::pack_xy(p[0] - REACH, p[1] - REACH),
                u64::from((p[2] - REACH).to_bits()),
                crate::scriptvm::pack_xy(p[0] + REACH, p[1] + REACH),
                u64::from((p[2] + REACH).to_bits()),
            ];
            call(image, native, &mut args, 1).is_some_and(|r| r[0] & 0xFF != 0)
        })
        .collect();
    let Some(seen) = before.as_mut() else {
        menu::set_readout("grenade.status", "throw one frag grenade now");
        *before = Some(active);
        return;
    };
    // One that stopped may be thrown again.
    seen.retain(|kind| active.contains(kind));
    let new: Vec<u32> = active.iter().copied().filter(|kind| !seen.contains(kind)).collect();
    let Some(kind) = new.first().copied() else {
        return;
    };
    *before = None;
    drop(before);
    KIND.store(kind as i32, Ordering::Relaxed);
    let _ = std::fs::write(path(), kind.to_string());
    crate::scan::log(&format!("grenade: explosion types seen {new:?} ({native}); learned {kind}"));
    menu::set_toggle("grenade.learn", false);
    menu::set_readout("grenade.status", format!("learned: explosion type {kind}"));
    menu::notify(format!("grenade learned: explosion type {kind}"));
}
