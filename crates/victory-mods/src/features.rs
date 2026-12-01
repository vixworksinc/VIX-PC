//! Where this game's own features plug into the menu.
//!
//! The menu ships with only its own pages (Settings, Overlay, Config,
//! Profiles, Diagnostics). A feature adds a page of its own and gets a call
//! once per presented frame, on the present thread:
//!
//! ```
//! use victory_mods::menu::{self, Entry, Menu, Page};
//! use victory_mods::Feature;
//!
//! struct Clock;
//!
//! impl Feature for Clock {
//!     fn name(&self) -> &'static str {
//!         "Clock"
//!     }
//!     fn install(&self, menu: &mut Menu) {
//!         menu.add_page(
//!             Page::new("Clock")
//!                 .with(Entry::Toggle("clock.show"))
//!                 .with(Entry::Action("clock.reset"))
//!                 .with(Entry::Readout("clock.status")),
//!         );
//!     }
//!     fn tick(&self) {
//!         if menu::take_action("clock.reset") {
//!             menu::set_readout("clock.status", "reset");
//!         }
//!     }
//! }
//!
//! static CLOCK: Clock = Clock;
//! victory_mods::features::register(&CLOCK);
//! ```
//!
//! The page's name becomes a row on the root page, above "Close panel".
//! Its switches and choices are saved with the rest of the menu.
//!
//! # Rules for a feature that touches the title
//!
//! The menu itself never reads or writes the title's memory. A feature that
//! does must:
//!
//! - take every address from something checked at run time: a byte
//!   signature found in the loaded image, or a value `victory-game` already
//!   identifies for this build. No address copied from a log, another fork
//!   or a guess;
//! - read through the loader's guarded reads, never through a raw pointer
//!   that may not be mapped;
//! - leave the title alone until the player asks (a switch or an action),
//!   and say on its readout what it did or why it did nothing;
//! - do its work in [`Feature::tick`] or on a thread of its own, not inside
//!   [`Feature::install`], which runs before the title's first frame.

use std::sync::Mutex;

use crate::menu::Menu;

/// One of this game's features, as the menu sees it.
pub trait Feature: Send + Sync {
    /// The page this feature adds; also its row on the root page.
    fn name(&self) -> &'static str;

    /// Adds the feature's page and registers its choices. Called once, while
    /// the menu builds its pages, with the menu locked: do not call the
    /// `menu::` free functions here (they lock it again); use `menu`.
    fn install(&self, menu: &mut Menu);

    /// Called once per presented frame, on the present thread, with the menu
    /// unlocked. Keep it cheap: it is part of every frame's time.
    fn tick(&self) {}
}

static FEATURES: Mutex<Vec<&'static dyn Feature>> = Mutex::new(Vec::new());

/// Adds a feature. Before the menu is built, its page is added with the
/// others; after, it is added at once.
pub fn register(feature: &'static dyn Feature) {
    {
        let mut all = FEATURES.lock().unwrap_or_else(|e| e.into_inner());
        if all.iter().any(|f| f.name() == feature.name()) {
            tracing::warn!(feature = feature.name(), "mod menu feature registered twice");
            return;
        }
        all.push(feature);
    }
    crate::menu::install_late(feature);
}

/// Every registered feature, in the order registered.
pub fn all() -> Vec<&'static dyn Feature> {
    FEATURES.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Calls every feature's [`Feature::tick`].
pub fn tick() {
    for feature in all() {
        feature.tick();
    }
}
