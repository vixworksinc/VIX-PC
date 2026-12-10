//! The mod menu and its game features.
//!
//! Ported from Leonida-Buns-Menu (<https://github.com/FaZeBuns/Leonida-Buns-Menu>,
//! GPL-3.0-or-later); `NOTICE.md` lists what was taken, what was changed and
//! what was left out.
//!
//! * [`menu`]: pages, switches, choices, readouts, the config and profile
//!   files, and the lines a renderer draws. `victory-gpu` draws them
//!   (`host/modpanel.rs`) and ticks everything once per presented frame
//!   (`mods.rs`).
//! * [`keys`]: the presses the menu acts on; the host supplies them.
//! * The game features, for game version 1.0.2.1 (Xbox Series): [`pedpool`] (the
//!   people and the player, god mode, no-clip, teleports), [`vehicles`],
//!   [`weapons`], [`money`], [`weather`], [`wardrobe`], [`emotes`] and
//!   [`extras`] (world tools). They reach the title through [`scriptvm`] and
//!   [`natives`], whose addresses are each checked against the bytes or the
//!   handler id they must have before use; a build that does not match is
//!   refused and the feature says so on its readout.
//! * [`features`]: where further features plug in.

#[allow(unused, function_casts_as_integer)] // upstream's code, kept as it is
pub mod aim;
#[allow(unused, function_casts_as_integer)] // upstream's code, kept as it is
pub mod autobody;
#[allow(unused, function_casts_as_integer)] // upstream's code, kept as it is
pub mod codehook;
pub mod crashlog;
#[allow(unused, function_casts_as_integer)] // upstream's code, kept as it is
pub mod dump;
#[allow(unused, function_casts_as_integer)] // upstream's code, kept as it is
pub mod emotes;
pub mod esp;
#[allow(unused, function_casts_as_integer)] // upstream's code, kept as it is
pub mod extras;
pub mod gadgets;
pub mod arrange;
pub mod more;
pub mod kit;
pub mod kit2;
pub mod zombie;
pub mod ped_models;
pub mod tricks;
pub mod sticky;
pub mod camprobe;
pub mod fun;
pub mod fun2;
pub mod fun3;
pub mod features;
#[allow(unused, function_casts_as_integer)] // upstream's code, kept as it is
pub mod grenade;
pub mod hooks;
pub mod keys;
pub mod menu;
#[allow(unused, function_casts_as_integer)] // upstream's code, kept as it is
pub mod money;
#[allow(unused, function_casts_as_integer)] // upstream's code, kept as it is
pub mod native_ids;
#[allow(unused, function_casts_as_integer)] // upstream's code, kept as it is
pub mod natives;
#[allow(unused, function_casts_as_integer)] // upstream's code, kept as it is
pub mod pedpool;
#[allow(unused, function_casts_as_integer)] // upstream's code, kept as it is
pub mod pedpos;
#[allow(unused, function_casts_as_integer)] // upstream's code, kept as it is
pub mod player;
#[allow(unused, function_casts_as_integer)] // upstream's code, kept as it is
pub mod scan;
#[allow(unused, function_casts_as_integer)] // upstream's code, kept as it is
pub mod scriptlog;
pub mod scriptvm;
#[allow(unused, function_casts_as_integer)] // upstream's code, kept as it is
pub mod shvi_cmd;
#[allow(unused, function_casts_as_integer)] // upstream's code, kept as it is
pub mod vehicles;
#[allow(unused, function_casts_as_integer)] // upstream's code, kept as it is
pub mod wardrobe;
#[allow(unused, function_casts_as_integer)] // upstream's code, kept as it is
pub mod weapons;
#[allow(unused, function_casts_as_integer)] // upstream's code, kept as it is
pub mod weather;
pub mod writewatch;

/// `VICTORY_MOD_MENU=0`: the mod menu and its features are left out of the run
/// altogether: no hook in the title's script VM, no keys read, nothing drawn,
/// no tick. For an A/B against the same build.
pub fn enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var("VICTORY_MOD_MENU").map_or(true, |v| v.trim() != "0");
        if !on {
            tracing::info!("the F8 mod menu and its features are off (VICTORY_MOD_MENU=0)");
        }
        on
    })
}

static FRAMES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Counts one presented frame (the host's tick calls it).
pub fn frame() {
    FRAMES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

/// Frames presented so far, for a watch on stalls.
pub fn frames() -> u64 {
    FRAMES.load(std::sync::atomic::Ordering::Relaxed)
}

/// Tells the features where the title is mapped and hooks its script VM, before
/// any title code runs. Every address the hook and the natives use is checked
/// against the bytes it must hold first; a build that does not match is refused
/// and the features say so. Nothing happens with `VICTORY_MOD_MENU=0`.
pub fn attach(image_base: usize, image_size: usize) {
    if !enabled() {
        return;
    }
    scan::set_image_base(image_base);
    scriptvm::install(image_base, image_size);
    tracing::info!(image_base = format_args!("{image_base:#x}"), image_size, "mod menu features attached");
}

pub use codehook::RemapFn;
pub use dump::{Json, Snapshot, write_snapshot};
pub use features::Feature;
pub use hooks::{Code, Hook, ImportHook, Pattern};
pub use menu::{Entry, Kind, Line, Menu, Page};
