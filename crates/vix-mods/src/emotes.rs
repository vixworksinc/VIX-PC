//! Emotes: the game has no `TASK_PLAY_ANIM`. A clip plays through
//! `PLAY_ENTITY_SCRIPTED_ANIM(entity, params)` where `params` is the scripts'
//! 0x90-byte class (viper `PlayAnimParams`): dictionary joaat at +0x08, clip
//! joaat at +0x0C, speeds 1.0 at +0x14/+0x18, 0.125 at +0x20/+0x24, `u32::MAX`
//! at +0x28 and -1.0 at +0x50, the 8-byte header zero.
//!
//! The dictionary is streamed first (`REQUEST_ANIM_DICT`, polled with
//! `HAS_ANIM_DICT_LOADED`), then the clip is started and
//! `IS_ENTITY_PLAYING_ANIM` reads back whether the game runs it. Only clips the
//! base game ships are listed; the ported emotes live in an asset pack.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::menu::{self, Entry, Page};
use crate::pedpool::{notify, player_ped_ref};

pub(crate) const REQUEST_ANIM_DICT_RVA: usize = 0x0446_9DE0;
pub(crate) const HAS_ANIM_DICT_LOADED_RVA: usize = 0x0446_9400;
pub(crate) const PLAY_ENTITY_SCRIPTED_ANIM_RVA: usize = 0x044C_15B0;
pub(crate) const STOP_ANIM_TASK_RVA: usize = 0x044C_41A0;
pub(crate) const IS_ENTITY_PLAYING_ANIM_RVA: usize = 0x03C0_E3E0;

struct Clip {
    label: &'static str,
    dict: &'static str,
    clip: &'static str,
}

const CLIPS: &[Clip] = &[
    // Ported emotes: they play the real dance only with the asset-port anim
    // package installed; on an original anim.rpf these rows are base-game clips.
    Clip {
        label: "Take the L",
        dict: "gameplay@locomotion@male_character@jason@special@dance@edm@relationship@with_lucia@style_a@loop",
        clip: "jason_0_loop_lf",
    },
    Clip {
        label: "Billy Bounce",
        dict: "scripted@non_interactive_events@group@workouts@tai_chi@4g",
        clip: "idle_01_taichi_ped_00",
    },
    Clip {
        label: "Twerk",
        dict: "scripted@non_interactive_events@group@workouts@tai_chi@4g",
        clip: "action_tai_chi_4g_ped_00",
    },
    Clip {
        label: "Dance (rock)",
        dict: "ambient@scenarios@stand@dance@rock@sexy@high@male_a@average@base",
        clip: "base",
    },
    Clip {
        label: "Dance (techno)",
        dict: "ambient@scenarios@stand@dance@techno@handsinair@max@male_a@average@base",
        clip: "base",
    },
    Clip {
        label: "Dance (latin)",
        dict: "ambient@scenarios@stand@dance@latin@sexy@high@male_a@average@base",
        clip: "base",
    },
    Clip {
        label: "Dance (hip-hop)",
        dict: "ambient@scenarios@stand@dance@hiphop@sexy@low@male_a@average@base",
        clip: "base",
    },
    Clip {
        label: "Dance (cringe)",
        dict: "ambient@scenarios@stand@dance@techno@cringe@max@male_a@average@base",
        clip: "base",
    },
    Clip {
        label: "Cheer",
        dict: "ambient@scenarios@stand@cheer@male_a@average@base",
        clip: "base",
    },
    Clip {
        label: "Push-ups",
        dict: "ambient@scenarios@kneel@pushups@ground@male_a@average@base",
        clip: "base",
    },
    Clip {
        label: "Sit-ups",
        dict: "ambient@scenarios@lying@ground@situps@male_a@average@base",
        clip: "base",
    },
    Clip {
        label: "Yoga",
        dict: "ambient@scenarios@sit@ground@yoga@male_a@average@base",
        clip: "base",
    },
    Clip {
        label: "Stretch",
        dict: "ambient@scenarios@stand@stretch@arms@male_a@average@base",
        clip: "base",
    },
    Clip {
        label: "Selfie",
        dict: "ambient@scenarios@stand@mirror@selfie@male_a@average@base",
        clip: "base",
    },
    Clip {
        label: "Smoke",
        dict: "ambient@scenarios@stand@smoke@male_a@average@base",
        clip: "base",
    },
];

/// The scripts' animation parameter class, 16-aligned like the game's.
#[repr(C, align(16))]
pub(crate) struct Params(pub(crate) [u8; 0x90]);

impl Params {
    pub(crate) fn new(dict: u32, clip: u32) -> Self {
        let mut p = Params([0; 0x90]);
        p.put_u32(0x08, dict);
        p.put_u32(0x0C, clip);
        p.put_f32(0x14, 1.0);
        p.put_f32(0x18, 1.0);
        p.put_f32(0x20, 0.125);
        p.put_f32(0x24, 0.125);
        p.put_u32(0x28, u32::MAX);
        p.put_f32(0x50, -1.0);
        p
    }

    fn put_u32(&mut self, at: usize, value: u32) {
        self.0[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn put_f32(&mut self, at: usize, value: f32) {
        self.put_u32(at, value.to_bits());
    }
}

enum Stage {
    /// Asking the game to stream the dictionary.
    Loading { index: usize, since: Instant },
    /// The clip started; read back whether it plays.
    Verifying { index: usize, at: Instant },
}

static PENDING_FLAG: AtomicBool = AtomicBool::new(false);
static STAGE: Mutex<Option<Stage>> = Mutex::new(None);

pub fn install(menu: &mut menu::Menu) {
    menu.add_page(
        Page::new("Emotes")
            .with(Entry::Readout("emotes.status"))
            .with(Entry::Choice("emotes.clip"))
            .with(Entry::Action("emotes.play"))
            .with(Entry::Action("emotes.stop"))
            .with(Entry::Note(
                "clips are the base game's; the dictionary streams first",
            )),
    );
    menu.set_options("emotes.clip", LABELS);
    menu.set_choice("emotes.clip", "Dance (rock)");
    menu.set_readout("emotes.status", "pick a clip and press Play".to_owned());
}

const LABELS: &[&str] = &[
    "Take the L",
    "Billy Bounce",
    "Twerk",
    "Dance (rock)",
    "Dance (techno)",
    "Dance (latin)",
    "Dance (hip-hop)",
    "Dance (cringe)",
    "Cheer",
    "Push-ups",
    "Sit-ups",
    "Yoga",
    "Stretch",
    "Selfie",
    "Smoke",
];

/// `VICTORY_EMOTE_TEST=<seconds>`: plays the first clip once, unattended, so
/// the page can be checked without opening the menu.
fn selftest() {
    use std::sync::OnceLock;
    static DONE: OnceLock<bool> = OnceLock::new();
    static START: Mutex<Option<Instant>> = Mutex::new(None);
    if DONE.get().is_some() {
        return;
    }
    let Ok(value) = std::env::var("VICTORY_EMOTE_TEST") else {
        let _ = DONE.set(true);
        return;
    };
    let secs = value.trim().parse::<u64>().unwrap_or(50);
    let Ok(mut start) = START.lock() else { return };
    let at = *start.get_or_insert_with(Instant::now);
    if at.elapsed() >= Duration::from_secs(secs) {
        drop(start);
        if let Ok(mut slot) = STAGE.lock() {
            *slot = Some(Stage::Loading {
                index: 0,
                since: Instant::now(),
            });
        }
        crate::scan::log(&format!("emote: self-test at {secs} s"));
        let _ = DONE.set(true);
    }
}

pub fn tick() {
    selftest();
    if !menu::visible() {
        return;
    }
    let (index, play, stop_now) = {
        let mut menu = menu::global();
        let index = menu
            .choice("emotes.clip")
            .and_then(|label| CLIPS.iter().position(|c| c.label == label))
            .unwrap_or(0);
        (
            index,
            menu.take_action("emotes.play"),
            menu.take_action("emotes.stop"),
        )
    };
    if play {
        if let Ok(mut slot) = STAGE.lock() {
            *slot = Some(Stage::Loading {
                index,
                since: Instant::now(),
            });
        }
        set_status(&format!("{}: loading dictionary…", CLIPS[index].label));
    }
    if stop_now {
        if let Ok(mut slot) = STAGE.lock() {
            *slot = None;
        }
        stop();
    }
}

fn set_status(text: &str) {
    menu::set_readout("emotes.status", text.to_owned());
    notify(text.to_owned());
    crate::scan::log(&format!("emote: {text}"));
}

fn stop() {
    let image = crate::scan::image_base();
    if image == 0 {
        return;
    }
    let Some(ped) = player_ped_ref(image) else {
        return;
    };
    for clip in CLIPS {
        let mut args = [
            ped[0],
            ped[1],
            joaat(clip.dict) as u64,
            joaat(clip.clip) as u64,
            0.4f32.to_bits() as u64,
        ];
        crate::natives::call_or(image, "STOP_ANIM_TASK", STOP_ANIM_TASK_RVA, &mut args, 0);
    }
    set_status("stopped");
}

/// Runs on the script thread, where native calls are safe.
pub fn script_thread_tick(image: usize) {
    if image == 0 {
        return;
    }
    if PENDING_FLAG.swap(false, Ordering::AcqRel) {
        // Nothing queued from the menu: the stage machine below drives itself.
    }
    let Some(stage) = STAGE.lock().ok().and_then(|mut s| s.take()) else {
        return;
    };
    let Some(ped) = player_ped_ref(image) else {
        set_status("no player ped yet");
        return;
    };
    match stage {
        Stage::Loading { index, since } => {
            let clip = &CLIPS[index];
            let dict = joaat(clip.dict) as u64;
            let mut args = [dict];
            let loaded = crate::natives::call_or(
                image,
                "HAS_ANIM_DICT_LOADED",
                HAS_ANIM_DICT_LOADED_RVA,
                &mut args,
                1,
            )[0] & 0xFF
                != 0;
            if !loaded {
                if since.elapsed() >= Duration::from_secs(8) {
                    set_status(&format!(
                        "{}: dictionary not streaming in this build",
                        clip.label
                    ));
                    return;
                }
                let mut args = [dict];
                crate::natives::call_or(
                    image,
                    "REQUEST_ANIM_DICT",
                    REQUEST_ANIM_DICT_RVA,
                    &mut args,
                    0,
                );
                if let Ok(mut slot) = STAGE.lock() {
                    *slot = Some(Stage::Loading { index, since });
                }
                return;
            }
            let params = Params::new(joaat(clip.dict), joaat(clip.clip));
            let mut args = [ped[0], ped[1], params.0.as_ptr() as u64];
            crate::natives::call_or(
                image,
                "PLAY_ENTITY_SCRIPTED_ANIM",
                PLAY_ENTITY_SCRIPTED_ANIM_RVA,
                &mut args,
                0,
            );
            crate::scan::log(&format!(
                "emote: PLAY_ENTITY_SCRIPTED_ANIM {:016X}/{}{:016X} on {:X?}",
                joaat(clip.dict),
                clip.clip,
                joaat(clip.clip),
                ped
            ));
            if let Ok(mut slot) = STAGE.lock() {
                *slot = Some(Stage::Verifying {
                    index,
                    at: Instant::now() + Duration::from_millis(900),
                });
            }
        }
        Stage::Verifying { index, at } => {
            if Instant::now() < at {
                if let Ok(mut slot) = STAGE.lock() {
                    *slot = Some(Stage::Verifying { index, at });
                }
                return;
            }
            let clip = &CLIPS[index];
            let mut args = [
                ped[0],
                ped[1],
                joaat(clip.dict) as u64,
                joaat(clip.clip) as u64,
                1,
            ];
            let playing = crate::natives::call_or(
                image,
                "IS_ENTITY_PLAYING_ANIM",
                IS_ENTITY_PLAYING_ANIM_RVA,
                &mut args,
                1,
            )[0] & 0xFF
                != 0;
            set_status(&format!(
                "{}: {}",
                clip.label,
                if playing {
                    "plays (read back)"
                } else {
                    "did not start"
                }
            ));
        }
    }
}

/// The game's lowercase joaat, the hash space clip and dictionary names live in.
pub(crate) const fn joaat(text: &str) -> u32 {
    let bytes = text.as_bytes();
    let mut hash = 0u32;
    let mut i = 0;
    while i < bytes.len() {
        let mut c = bytes[i];
        if c.is_ascii_uppercase() {
            c += 32;
        }
        hash = hash.wrapping_add(c as u32);
        hash = hash.wrapping_add(hash << 10);
        hash ^= hash >> 6;
        i += 1;
    }
    hash = hash.wrapping_add(hash << 3);
    hash ^= hash >> 11;
    hash.wrapping_add(hash << 15)
}
