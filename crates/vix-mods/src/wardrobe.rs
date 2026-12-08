//! Ped spawner, local player model changer, and live wardrobe/clothing editor
//! for the game (Xbox Series build `1794606036`).
//!
//! Every game native call in this module runs strictly on the idle game script
//! thread via [`script_thread_tick`], invoked from [`crate::scriptvm`]. The
//! present thread ([`tick`]) only reads menu state and queues lightweight
//! requests.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::menu::{self, Entry, Page};
use crate::pedpool::{
    POOL_RVA, entity_model_hash, entity_model_key, entity_model_key_raw, entity_model_key_ref,
    entity_world_pos_raw, guid_of, invoke_slots, live_pool_items, notify, player_ped,
    player_spawn_pose, warp_entity_ref_no_offset,
};
use crate::player;
use crate::scriptvm::{SpawnKind, start_spawn};

// ---------------------------------------------------------------------------
// Verified build 1794606036 RVAs
// ---------------------------------------------------------------------------

/// `GET_PLAYER_INDEX()` -> `[0 -> 1]` (`int`).
const GET_PLAYER_INDEX_RVA: usize = 0x0450_1320;
/// `VI_GET_PLAYER_CHARACTER_HASH(playerIdx)` -> `[1 -> 1]` (`u32`).
const GET_PLAYER_CHAR_HASH_RVA: usize = 0x0450_0A90;
/// `SET_PLAYER_MODEL(playerIdx, modelKey64, bool p2)` -> `[3 -> 0]`.
const SET_PLAYER_MODEL_RVA: usize = 0x044F_CDC0;
/// `_0x19029EC4DFC9512D(playerIdx, characterHash)` -> `[2 -> 0]`. Records the
/// requested player character in the engine's character manager (the live
/// sibling of `SET_PLAYER_MODEL`'s abandoned request list).
const SET_PLAYER_CHARACTER_RVA: usize = 0x0450_5720;
/// `_GET_PERSCHAR_MODEL_NAME(perscharHash)` -> 32-bit model name hash.
const PERSCHAR_MODEL_NAME_RVA: usize = 0x04BC_DF30;
/// `VI_GET_SECONDARY_PLAYER_PED()` -> the other lead's ped.
const SECONDARY_PLAYER_PED_RVA: usize = 0x0450_0980;
/// `GET_ENTITY_MODEL(entity)` -> `uint`.
const GET_ENTITY_MODEL_RVA: usize = 0x03C0_A460;
/// `VI_GET_PERSCHAR_CHARACTER_HASH(ped)` -> the ped's character hash.
const PERSCHAR_CHARACTER_HASH_RVA: usize = 0x04BC_DE10;

/// `IS_MODEL_VALID(modelKey64)` -> `[1 -> 1]`.
const IS_MODEL_VALID_RVA: usize = 0x0445_F9B0;
/// `IS_MODEL_A_PED(modelKey64)` -> `[1 -> 1]`.
const IS_MODEL_A_PED_RVA: usize = 0x0446_04E0;
/// `IS_PED_MODEL(ped, modelHash)` -> `[3 -> 1]`.
const IS_PED_MODEL_RVA: usize = 0x04BD_11A0;
/// `REQUEST_MODEL(modelKey64, bool p1)` -> `[2 -> 0]`.
const REQUEST_MODEL_RVA: usize = 0x0446_1060;
/// `HAS_MODEL_LOADED(modelKey64)` -> `[1 -> 1]`.
const HAS_MODEL_LOADED_RVA: usize = 0x0446_95E0;
/// `SET_MODEL_AS_NO_LONGER_NEEDED(modelKey64)` -> `[1 -> 0]`.
const SET_MODEL_NO_LONGER_NEEDED_RVA: usize = 0x0446_0770;

/// `_CREATE_PERSISTENT_CHARACTER(charHash)` -> `[1 -> 2]`.
const CREATE_PERSCHAR_RVA: usize = 0x04BC_9120;
/// `_IS_PERSISTENT_CHARACTER_VALID(perschar)` -> `[2 -> 1]`.
const IS_PERSCHAR_VALID_RVA: usize = 0x04BD_1F90;
/// `_FORCE_SPAWN_PERSCHAR(perschar)` -> `[2 -> 2]`.
const FORCE_SPAWN_PERSCHAR_RVA: usize = 0x04BC_A310;
/// `_GET_PERSCHAR_PED_INDEX(perschar)` -> `[2 -> 2]`.
const GET_PERSCHAR_PED_RVA: usize = 0x04BC_E040;
/// `VI_GET_SCRIPT_PERSCHAR_BY_NAME(perscharHash)` -> `[1 -> 2]`.
const SCRIPT_PERSCHAR_BY_NAME_RVA: usize = 0x0446_74F0;
/// `_SET_PED_ACTIVE_PLAYER_TYPE(ped, uint)` -> `[3 -> 0]`.
const SET_PED_ACTIVE_PLAYER_TYPE_RVA: usize = 0x04BD_7860;
/// `TASK_PERSISTENT_CHARACTER(ped)` -> `[2 -> 0]`.
const TASK_PERSISTENT_CHARACTER_RVA: usize = 0x044C_7850;

/// `_GET_PERSCHAR_INDEX_FROM_PED_INDEX(ped)` -> `[2 -> 2]`.
const GET_PERSCHAR_FROM_PED_RVA: usize = 0x04BC_DD80;
/// `VI_GET_PERSCHAR_CHARACTER_HASH(perschar)` -> `[2 -> 1]`.
const GET_PERSCHAR_CHAR_HASH_RVA: usize = 0x04BC_DE10;
/// `_GET_PERSCHAR_MODEL_NAME(charHash)` -> `[1 -> 1]` (64-bit model key).
const GET_PERSCHAR_MODEL_NAME_RVA: usize = 0x04BC_DF30;
/// `_GET_PERSCHAR_OUTFIT(charHash)` -> `[1 -> 1]` (32-bit outfit hash).
const GET_PERSCHAR_OUTFIT_RVA: usize = 0x04BC_DFE0;
/// `_SET_PERSCHAR_OUTFIT(charHash, outfitHash)` -> `[2 -> 0]`.
const SET_PERSCHAR_OUTFIT_RVA: usize = 0x04BD_AE40;

/// `_0xD91AA37E72B91618(ped, itemOrCategoryHash)` -> `[3 -> 0]` (removes a
/// worn clothing item or category from `CPed` via `0x39989B0` / `0x3998A60`).
const REMOVE_PED_CLOTHING_ITEM_RVA: usize = 0x03E8_F1D0;
/// `_0x115D54F1C14FDA93(ped)` -> `[2 -> 1]` (resets/restores default ped outfit).
const RESET_PED_OUTFIT_RVA: usize = 0x03E8_F280;
/// `_0x96E960A6566F49B5(ped, outfitHash)` -> `[3 -> 1]` (applies outfit hash).
const APPLY_PED_OUTFIT_RVA: usize = 0x03E8_3DB0;
/// `_0x0D705C30D6E46F42(ped, outfitHash, p2, flags)` -> `[5 -> 1]` (resolves
/// model outfit via `0x027946F0` and applies directly to live `CPed` wardrobe
/// via `0x03997E50` + `0x03E987A0`).
const EQUIP_PED_OUTFIT_LIVE_RVA: usize = 0x03E8_F640;

/// `KNOCK_OFF_PED_PROP(ped, b1, b2, b3, b4)` -> `[6 -> 0]`.
const KNOCK_OFF_PED_PROP_RVA: usize = 0x04BD_25E0;
/// `CLEAR_PED_BLOOD_DAMAGE(ped)` -> `[2 -> 0]`.
const CLEAR_PED_BLOOD_RVA: usize = 0x04BC_7CA0;
/// `CLEAR_PED_ENV_DIRT(ped)` -> `[2 -> 0]`.
const CLEAR_PED_ENV_DIRT_RVA: usize = 0x04BC_7E70;
/// `CLEAR_PED_WETNESS(ped)` -> `[2 -> 0]`.
const CLEAR_PED_WETNESS_RVA: usize = 0x04BC_8650;

/// Global outfit hash table (`0x00DDDF80`): `{ u32 cap, u32 pad, *entries }`
/// where each bucket is `0x18` bytes (`+0x00 key`, `+0x0C count`, `+0x10 ptr`),
/// and each outfit entry is `0x20` bytes (`+0x00 outfit_hash`).
const OUTFIT_TABLE_PTR_RVA: usize = 0x078A_9640;

/// `CPedClothing` extension pool globals (`0x00FE83B0`):
/// `slot = *(u16*)(slot_table + ((ext_handle & 0x1FFFF) * stride_mult + 7) * 2)`
/// `ped_cloth = *(usize*)(pool + 0x70) + slot * *(usize*)(pool + 0x78)`
const PED_EXT_STRIDE_MULT_RVA: usize = 0x0ABB_EECC;
const PED_EXT_SLOT_TABLE_RVA: usize = 0x0ABB_EED8;
const PED_CLOTH_POOL_RVA: usize = 0x0ABB_EEE8;

/// Maximum time to wait for `REQUEST_MODEL` before giving up.
const MODEL_LOAD_TIMEOUT: Duration = Duration::from_secs(10);

// ---------------------------------------------------------------------------
// Story & persistent character catalog (verified hashes from trainer_data.inc)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
pub struct CharacterEntry {
    pub label: &'static str,
    pub perschar_hash: u32,
}

pub const CHARACTERS: &[CharacterEntry] = &[
    CharacterEntry {
        label: "Jason",
        perschar_hash: 0x072B_3FF4,
    },
    CharacterEntry {
        label: "Lucia",
        perschar_hash: 0xD058_819F,
    },
    CharacterEntry {
        label: "Chester",
        perschar_hash: 0x89F3_B0F2,
    },
    CharacterEntry {
        label: "Shanese",
        perschar_hash: 0xBF10_39AF,
    },
    CharacterEntry {
        label: "Vicki",
        perschar_hash: 0xE71C_90BB,
    },
    CharacterEntry {
        label: "Story Ped 01",
        perschar_hash: 0x04CE_19BF,
    },
    CharacterEntry {
        label: "Story Ped 02",
        perschar_hash: 0x1206_410C,
    },
    CharacterEntry {
        label: "Story Ped 03",
        perschar_hash: 0x154F_E4E5,
    },
    CharacterEntry {
        label: "Story Ped 04",
        perschar_hash: 0x20F1_6A88,
    },
    CharacterEntry {
        label: "Story Ped 05",
        perschar_hash: 0x35AE_1371,
    },
    CharacterEntry {
        label: "Story Ped 06",
        perschar_hash: 0x3A2E_D9BA,
    },
    CharacterEntry {
        label: "Story Ped 07",
        perschar_hash: 0x41F2_AEAF,
    },
    CharacterEntry {
        label: "Story Ped 08",
        perschar_hash: 0x52D8_D8E4,
    },
    CharacterEntry {
        label: "Story Ped 09",
        perschar_hash: 0x6280_1F3E,
    },
    CharacterEntry {
        label: "Story Ped 10",
        perschar_hash: 0x64F8_85D1,
    },
    CharacterEntry {
        label: "Story Ped 11",
        perschar_hash: 0x7A49_BF56,
    },
    CharacterEntry {
        label: "Story Ped 12",
        perschar_hash: 0x9B97_782D,
    },
    CharacterEntry {
        label: "Story Ped 13",
        perschar_hash: 0xB80E_976D,
    },
    CharacterEntry {
        label: "Story Ped 14",
        perschar_hash: 0xC109_5256,
    },
    CharacterEntry {
        label: "Story Ped 15",
        perschar_hash: 0xC8CC_714B,
    },
    CharacterEntry {
        label: "Story Ped 16",
        perschar_hash: 0xE991_A44D,
    },
    CharacterEntry {
        label: "Story Ped 17",
        perschar_hash: 0xF943_4EC9,
    },
];

pub const CHARACTER_LABELS: &[&str] = &[
    "Jason",
    "Lucia",
    "Chester",
    "Shanese",
    "Vicki",
    "Story Ped 01",
    "Story Ped 02",
    "Story Ped 03",
    "Story Ped 04",
    "Story Ped 05",
    "Story Ped 06",
    "Story Ped 07",
    "Story Ped 08",
    "Story Ped 09",
    "Story Ped 10",
    "Story Ped 11",
    "Story Ped 12",
    "Story Ped 13",
    "Story Ped 14",
    "Story Ped 15",
    "Story Ped 16",
    "Story Ped 17",
];

pub fn character_by_label(label: &str) -> Option<&'static CharacterEntry> {
    CHARACTERS.iter().find(|c| c.label == label)
}

// ---------------------------------------------------------------------------
// Menu installation & present-thread polling
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
enum Request {
    ScanWardrobe,
    PrevOutfit,
    NextOutfit,
    StripNearby,
    ResetOutfit,
    StripClothes(bool),
    RemoveNextItem,
    DropProps,
    CleanPed,
    SwapToCharacter(&'static CharacterEntry),
    SpawnCharacter(&'static CharacterEntry),
    SwapToNearestPed,
    RestoreOriginalModel,
    SwapToModel(&'static crate::ped_models::PedModel),
    SpawnModel(&'static crate::ped_models::PedModel),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SwapStage {
    /// Waiting for `HAS_MODEL_LOADED(model_key)` to become true.
    Loading,
    /// `SET_PLAYER_MODEL` has been enqueued into the engine's ring buffer
    /// (`0x06D31698`); hold the model resident until the swap lands (or 2 s)
    /// before calling `SET_MODEL_AS_NO_LONGER_NEEDED`.
    WaitingApply(Instant),
}

struct PendingModelSwap {
    label: String,
    /// Full 64-bit key used to stream the model; `0` when only a 32-bit model
    /// hash is known (story characters are exposed as a hash in this build).
    model_key: u64,
    /// 32-bit model-name hash `SET_PLAYER_MODEL` takes.
    model_hash: Option<u32>,
    requested_at: Instant,
    stage: SwapStage,
    /// How many `SET_PLAYER_MODEL` requests have been sent; the engine can drop
    /// a queued swap, so it is re-issued a couple of times before giving up.
    attempts: u8,
}

/// A "become this character" request whose 64-bit model key is not exposed by
/// `_GET_PERSCHAR_MODEL_NAME` (that native returns a 32-bit model hash). We
/// spawn the character, wait for its ped, and use the ped's real key.
struct PendingCharacterSwap {
    label: String,
    model_hash: u32,
    deadline: Instant,
    next_check: Instant,
}

static PENDING_CHARACTER_SWAP: Mutex<Option<PendingCharacterSwap>> = Mutex::new(None);

/// A character switch the engine has been asked for, waiting to be confirmed
/// by `VI_GET_PLAYER_CHARACTER_HASH`.
struct PendingCharacterChange {
    label: String,
    char_hash: u32,
    target_model_key: u64,
    deadline: Instant,
    next_check: Instant,
    fallback_started: bool,
}

static PENDING_CHARACTER_CHANGE: Mutex<Option<PendingCharacterChange>> = Mutex::new(None);

/// Hand control of the player to the ped the fallback spawn created, so the
/// new character can be driven while the old ped is left standing.
struct PendingControlSwap {
    label: String,
    deadline: Instant,
    next_check: Instant,
}

static PENDING_CONTROL_SWAP: Mutex<Option<PendingControlSwap>> = Mutex::new(None);

/// A character brought in as a persistent character, waiting for the player to
/// take control of its ped. This is the route FurrVI uses for "set model": the
/// target is a real player-capable character, not a plain spawned ped, so the
/// camera and controls follow it.
struct PendingPerscharControl {
    label: String,
    perschar: [u64; 2],
    deadline: Instant,
    next_check: Instant,
    attempts: u8,
}

static PENDING_PERSCHAR_CONTROL: Mutex<Option<PendingPerscharControl>> = Mutex::new(None);
/// The player ped the run started on, so "restore" can hand control back.
static ORIGINAL_PLAYER_REF: Mutex<Option<[u64; 2]>> = Mutex::new(None);

/// Peds left behind by a switch: their reference and the spot they were taken
/// from. FurrVI keeps them out of the world, 2,000 m up, re-applied every
/// 250 ms, so they can't walk or drive off while you play as someone else.
static PARKED: Mutex<Vec<([u64; 2], [f32; 3])>> = Mutex::new(Vec::new());
const PARK_UP_M: f32 = 2_000.0;
const PARK_MS: u64 = 250;

struct WardrobeState {
    original_model_key: Option<u64>,
    original_model_hash: Option<u32>,
    last_model_key: u64,
    outfits: Vec<u32>,
    outfit_index: usize,
    saved_perschar_hash: Option<u32>,
    saved_outfit_hash: Option<u32>,
    stripped: bool,
    remove_cursor: usize,
    pending_swap: Option<PendingModelSwap>,
}

impl WardrobeState {
    fn new() -> Self {
        Self {
            original_model_key: None,
            original_model_hash: None,
            last_model_key: 0,
            outfits: Vec::new(),
            outfit_index: 0,
            saved_perschar_hash: None,
            saved_outfit_hash: None,
            stripped: false,
            remove_cursor: 0,
            pending_swap: None,
        }
    }
}

static PENDING_FLAG: AtomicBool = AtomicBool::new(false);
static PENDING: Mutex<Option<Request>> = Mutex::new(None);
static STATE: OnceLock<Mutex<WardrobeState>> = OnceLock::new();
static LAST_STRIP_TOGGLE: AtomicBool = AtomicBool::new(false);

fn state() -> &'static Mutex<WardrobeState> {
    STATE.get_or_init(|| Mutex::new(WardrobeState::new()))
}

fn queue(req: Request) {
    if let Ok(mut slot) = PENDING.lock() {
        *slot = Some(req);
        PENDING_FLAG.store(true, Ordering::Release);
    }
}

/// `VICTORY_MODEL_TEST=<seconds>:<character>`: one unattended character swap,
/// used to test the character-manager route without a keyboard.
fn autotest() {
    static DONE: AtomicBool = AtomicBool::new(false);
    static FIRST: OnceLock<Instant> = OnceLock::new();
    if DONE.load(Ordering::Relaxed) {
        return;
    }
    let Some(spec) = std::env::var("VICTORY_MODEL_TEST").ok() else {
        return;
    };
    let Some((secs, label)) = spec.split_once(':') else {
        return;
    };
    let Ok(secs) = secs.trim().parse::<u64>() else {
        return;
    };
    let first = *FIRST.get_or_init(Instant::now);
    if first.elapsed() < Duration::from_secs(secs) {
        return;
    }
    DONE.store(true, Ordering::Relaxed);
    match character_by_label(label.trim()) {
        Some(ch) => {
            crate::scan::log(&format!("wardrobe: autotest switching to {}", ch.label));
            queue(Request::SwapToCharacter(ch));
        }
        None => crate::scan::log(&format!(
            "wardrobe: autotest does not know character '{}'",
            label.trim()
        )),
    }
}

/// Registers the `Wardrobe` submenu (clothing, strip/naked toggle, model
/// changer, and character ped spawner) on the in-game menu.
pub fn install(menu: &mut menu::Menu) {
    menu.add_page(
        Page::new("Wardrobe")
            .with(Entry::Readout("wardrobe.status"))
            .with(Entry::Readout("wardrobe.outfit"))
            .with(Entry::Readout("wardrobe.worn"))
            .with(Entry::Toggle("wardrobe.strip"))
            .with(Entry::Action("wardrobe.outfit.next"))
            .with(Entry::Action("wardrobe.outfit.prev"))
            .with(Entry::Action("wardrobe.outfit.reset"))
            .with(Entry::Action("wardrobe.item.remove"))
            .with(Entry::Action("wardrobe.props.drop"))
            .with(Entry::Action("wardrobe.clean"))
            .with(Entry::Action("wardrobe.scan"))
            .with(Entry::Choice("wardrobe.character"))
            .with(Entry::Action("wardrobe.model.swap"))
            .with(Entry::Action("wardrobe.model.nearest"))
            .with(Entry::Action("wardrobe.model.restore"))
            .with(Entry::Action("wardrobe.ped.spawn"))
            .with(Entry::Choice("wardrobe.pedgroup"))
            .with(Entry::Choice("wardrobe.pedmodel"))
            .with(Entry::Action("wardrobe.pedmodel.become"))
            .with(Entry::Action("wardrobe.pedmodel.spawn"))
            .with(Entry::Note(
                "clothing, naked/strip toggle, model swap & ped spawner",
            )),
    );
    menu.set_options("wardrobe.character", CHARACTER_LABELS);
    menu.set_options("wardrobe.pedgroup", crate::ped_models::GROUP_LABELS);
    menu.set_options("wardrobe.pedmodel", crate::ped_models::GROUPS[0].2);
    menu.set_readout(
        "wardrobe.status",
        "ready — press Scan wardrobe or toggle Strip".to_owned(),
    );
    menu.set_readout("wardrobe.outfit", "not scanned".to_owned());
    menu.set_readout("wardrobe.worn", "not scanned".to_owned());
}

/// Polled on the present thread: reads menu actions/toggles and queues work
/// for the script thread without invoking any game native directly.
/// Parks the ped being left and keeps it parked.
fn park_ped(image: usize, reference: [u64; 2]) {
    let Some(home) = crate::pedpool::entity_coords_native(image, reference) else {
        return;
    };
    if let Ok(mut list) = PARKED.lock() {
        list.retain(|(r, _)| *r != reference);
        list.push((reference, home));
    }
    let up = [home[0], home[1], home[2] + PARK_UP_M];
    crate::pedpool::warp_entity_ref_no_offset(image, reference, up);
    crate::scan::log(&format!(
        "wardrobe: parked the ped you left 2000 m up ({:.0}, {:.0})",
        home[0], home[1]
    ));
}

fn unpark(reference: [u64; 2]) {
    if let Ok(mut list) = PARKED.lock() {
        list.retain(|(r, _)| *r != reference);
    }
}

/// Re-applies the park every 250 ms, whether or not the panel is open.
fn keep_parked(image: usize) {
    use std::time::{Duration, Instant};
    static LAST: OnceLock<Mutex<Option<Instant>>> = OnceLock::new();
    let last = LAST.get_or_init(|| Mutex::new(None));
    let Ok(mut guard) = last.lock() else { return };
    if guard.is_some_and(|at| at.elapsed() < Duration::from_millis(PARK_MS)) {
        return;
    }
    *guard = Some(Instant::now());
    drop(guard);
    let list = PARKED.lock().map(|list| list.clone()).unwrap_or_default();
    for (reference, home) in list {
        let up = [home[0], home[1], home[2] + PARK_UP_M];
        crate::pedpool::warp_entity_ref_no_offset(image, reference, up);
    }
}

pub fn tick() {
    autotest();
    let image = crate::scan::image_base();
    if image != 0 {
        keep_parked(image);
    }
    if !menu::visible() {
        return;
    }
    let image = crate::scan::image_base();
    if image == 0 {
        return;
    }

    let mut req: Option<Request> = None;
    {
        let mut menu = menu::global();
        let strip_now = menu.toggle("wardrobe.strip");
        let strip_was = LAST_STRIP_TOGGLE.swap(strip_now, Ordering::AcqRel);
        if strip_now != strip_was {
            req = Some(Request::StripClothes(strip_now));
            *STRIP_CHANGED.lock().unwrap_or_else(|e| e.into_inner()) =
                Some(std::time::Instant::now());
        }

        let picked_char = menu
            .choice("wardrobe.character")
            .and_then(character_by_label)
            .unwrap_or(&CHARACTERS[0]);

        if menu.take_action("wardrobe.scan") {
            req = Some(Request::ScanWardrobe);
        } else if menu.take_action("wardrobe.strip.nearby") {
            req = Some(Request::StripNearby);
        } else if menu.take_action("wardrobe.outfit.next") {
            req = Some(Request::NextOutfit);
        } else if menu.take_action("wardrobe.outfit.prev") {
            req = Some(Request::PrevOutfit);
        } else if menu.take_action("wardrobe.outfit.reset") {
            req = Some(Request::ResetOutfit);
        } else if menu.take_action("wardrobe.item.remove") {
            req = Some(Request::RemoveNextItem);
        } else if menu.take_action("wardrobe.props.drop") {
            req = Some(Request::DropProps);
        } else if menu.take_action("wardrobe.clean") {
            req = Some(Request::CleanPed);
        } else if menu.take_action("wardrobe.model.swap") {
            req = Some(Request::SwapToCharacter(picked_char));
        } else if menu.take_action("wardrobe.model.nearest") {
            req = Some(Request::SwapToNearestPed);
        } else if menu.take_action("wardrobe.model.restore") {
            req = Some(Request::RestoreOriginalModel);
        } else if menu.take_action("wardrobe.ped.spawn") {
            req = Some(Request::SpawnCharacter(picked_char));
        }

        // The model list follows the chosen group.
        let group = picked_group(menu.choice("wardrobe.pedgroup"));
        let labels = crate::ped_models::GROUPS[group].2;
        if !menu
            .options("wardrobe.pedmodel")
            .is_some_and(|now| std::ptr::eq(now, labels))
        {
            menu.replace_options("wardrobe.pedmodel", labels);
        }
        let picked_model = menu.choice("wardrobe.pedmodel").and_then(|label| {
            crate::ped_models::GROUPS[group]
                .1
                .iter()
                .find(|m| m.label == label)
        });
        if menu.take_action("wardrobe.pedmodel.become") {
            req = picked_model.map(Request::SwapToModel);
        } else if menu.take_action("wardrobe.pedmodel.spawn") {
            req = picked_model.map(Request::SpawnModel);
        }
    }

    if let Some(r) = req {
        menu::set_readout("wardrobe.status", "queued for script thread...".to_owned());
        queue(r);
    }
}

// ---------------------------------------------------------------------------
// Script-thread execution (safe game thread only)
// ---------------------------------------------------------------------------

/// Runs queued wardrobe, clothing, ped spawn, and async player model-swap work
/// strictly on the genuine idle game script thread (`scriptvm::maybe_tick`).
pub fn script_thread_tick(image: usize) {
    if image == 0 {
        return;
    }

    // 1. Advance a requested character switch, then any in-flight asynchronous
    //    `SET_PLAYER_MODEL` request, and resolve a story-character swap that is
    //    waiting for its spawned ped.
    step_pending_character_change(image);
    step_pending_control_swap(image);
    step_perschar_control(image);
    if pointer_test() {
        swap_player_pointer(image);
    }
    if pool_probe_test() {
        pool_probe(image);
    }
    if hash_test() {
        start_hash_test(image);
    }
    step_hash_test(image);
    if player_type_test() {
        start_player_type_test();
    }
    step_player_type_test(image);
    if model_info_swap_test() {
        let _ = swap_model_info(image);
    }
    step_pending_character_swap(image);
    step_pending_model_swap(image);
    poll_strip(image);

    // 2. Process one queued menu request if present.
    if !PENDING_FLAG.swap(false, Ordering::AcqRel) {
        return;
    }
    let req = match PENDING.lock() {
        Ok(mut slot) => slot.take(),
        Err(_) => None,
    };
    let Some(req) = req else {
        return;
    };

    let msg = match req {
        Request::ScanWardrobe => handle_scan(image),
        Request::NextOutfit => handle_cycle_outfit(image, 1),
        Request::StripNearby => handle_strip_nearby(image),
        Request::PrevOutfit => handle_cycle_outfit(image, -1),
        Request::ResetOutfit => handle_reset_outfit(image),
        Request::StripClothes(strip) => handle_strip_toggle(image, strip),
        Request::RemoveNextItem => handle_remove_next_item(image),
        Request::DropProps => handle_drop_props(image),
        Request::CleanPed => handle_clean_ped(image),
        Request::SwapToCharacter(ch) => handle_swap_character(image, ch),
        Request::SpawnCharacter(ch) => handle_spawn_character(image, ch),
        Request::SwapToNearestPed => handle_swap_nearest_ped(image),
        Request::RestoreOriginalModel => handle_restore_original_model(image),
        Request::SwapToModel(model) => {
            begin_model_swap(image, model.label.to_owned(), model.key, None)
        }
        Request::SpawnModel(model) => handle_spawn_model(image, model),
    };
    menu::set_readout("wardrobe.status", msg);
}

// ---------------------------------------------------------------------------
// Safe memory & native helpers
// ---------------------------------------------------------------------------

fn read_u16(at: usize) -> Option<u16> {
    let mut b = [0u8; 2];
    player::read_raw(at, &mut b).then(|| u16::from_le_bytes(b))
}

fn read_u32(at: usize) -> Option<u32> {
    let mut b = [0u8; 4];
    player::read_raw(at, &mut b).then(|| u32::from_le_bytes(b))
}

fn read_u64(at: usize) -> Option<u64> {
    let mut b = [0u8; 8];
    player::read_raw(at, &mut b).then(|| u64::from_le_bytes(b))
}

fn read_usize(at: usize) -> Option<usize> {
    read_u64(at).map(|v| v as usize)
}

/// Resolves the `CPedClothing` extension object for a `CPed*` using the exact
/// lookup from `0x00FE83B0` (`image + 0xABBEECC / 0xABBEED8 / 0xABBEEE8`).
fn ped_cloth_ptr(image: usize, ped: usize) -> Option<usize> {
    let ext_handle = read_u32(ped + 0x9C)?;
    if (ext_handle & 0x003E_0000) != 0x0006_0000 {
        return None;
    }
    let idx = (ext_handle & 0x1_FFFF) as usize;
    let stride_mult = read_u32(image + PED_EXT_STRIDE_MULT_RVA)? as usize;
    let slot_table = read_usize(image + PED_EXT_SLOT_TABLE_RVA)?;
    if slot_table < 0x1_0000 || stride_mult == 0 || stride_mult > 0x1000 {
        return None;
    }
    let slot_idx = idx.checked_mul(stride_mult)?.checked_add(7)?;
    let slot = read_u16(slot_table.checked_add(slot_idx.checked_mul(2)?)?)?;
    if slot == 0xFFFF {
        return None;
    }
    let pool = read_usize(image + PED_CLOTH_POOL_RVA)?;
    if pool < 0x1_0000 {
        return None;
    }
    let base = read_usize(pool + 0x70)?;
    let elem_size = read_usize(pool + 0x78)?;
    if base < 0x1_0000 || elem_size == 0 || elem_size > 0x10_0000 {
        return None;
    }
    base.checked_add((slot as usize).checked_mul(elem_size)?)
}

/// The engine's Jenkins one-at-a-time 32-bit hash (lowercase ASCII).
pub fn joaat(name: &str) -> u32 {
    let mut hash = 0u32;
    for b in name.bytes() {
        hash = hash.wrapping_add(b.to_ascii_lowercase() as u32);
        hash = hash.wrapping_add(hash << 10);
        hash ^= hash >> 6;
    }
    hash = hash.wrapping_add(hash << 3);
    hash ^= hash >> 11;
    hash = hash.wrapping_add(hash << 15);
    hash
}

/// Core metaped body-part category names that must NEVER be stripped (removing
/// them makes the player's head, torso, arms, or legs invisible while leaving
/// floating clothes behind).
/// Upper/lower body garment categories are deliberately NOT protected: the
/// shirt/top slot lives there, and protecting it is why Strip left the top on.
const PROTECTED_BODY_CATEGORIES: &[&str] = &[
    "heads",
    "head",
    "face",
    "body",
    "bodies_upper",
    "bodies_lower",
    "skin",
    "arms",
    "hands",
    "legs",
    "feet",
    "hair",
    "head_hair",
    "facial_hair",
    "beards_complete",
    "beards",
    "beard",
    "mustaches",
    "mustache",
    "eyes",
    "teeth",
    "eyebrows",
    "eyelashes",
    "nails",
    "body_hair",
    "chest_hair",
    "pubic_hair",
    "skeleton",
    "ped_head",
    "ped_body",
    "ped_upper",
    "ped_lower",
];

/// Returns `true` if `hash` matches a known body-part category that should
/// never be removed when stripping clothing.
pub fn is_protected_body_category(hash: u32) -> bool {
    PROTECTED_BODY_CATEGORIES
        .iter()
        .any(|&name| joaat(name) == hash)
}

#[derive(Debug, Clone, Copy)]
struct EquippedSlot {
    cat_hash: u32,
    item_hash: u32,
}

/// Reads equipped `(category_hash, item_hash)` pairs from `ped_cloth + 0xC8 + 0x98 / +0xA0`.
fn read_equipped_slots(image: usize, ped: usize) -> Vec<EquippedSlot> {
    let Some(cloth) = ped_cloth_ptr(image, ped) else {
        return Vec::new();
    };
    let mut slots = Vec::new();
    let mgr = cloth + 0xC8;
    if let Some(slot_count) = read_u32(mgr + 0x98)
        && slot_count > 0
        && slot_count <= 256
    {
        for i in 0..(slot_count as usize) {
            let chunk_idx = i / 3;
            let in_chunk = i % 3;
            let Some(chunk_ptr) = read_usize(mgr + 0xA0 + chunk_idx * 8) else {
                break;
            };
            if chunk_ptr < 0x1_0000 {
                continue;
            }
            let slot_base = chunk_ptr + in_chunk * 0x28;
            let cat_hash = read_usize(slot_base)
                .filter(|&p| p >= 0x1_0000)
                .and_then(|p| read_u32(p + 0x50))
                .unwrap_or(0);
            let item_hash = read_usize(slot_base + 8)
                .filter(|&p| p >= 0x1_0000)
                .and_then(|p| read_u32(p))
                .unwrap_or(0);
            if cat_hash != 0 || item_hash != 0 {
                slots.push(EquippedSlot {
                    cat_hash,
                    item_hash,
                });
            }
        }
    }
    slots
}

/// Reads all removable 32-bit clothing category & item hashes currently equipped
/// on `ped`, automatically skipping protected body-part categories so the ped's
/// head, torso, arms, and legs stay visible!
fn read_worn_items(image: usize, ped: usize) -> Vec<u32> {
    let mut items = Vec::new();
    for slot in read_equipped_slots(image, ped) {
        if slot.cat_hash != 0 && is_protected_body_category(slot.cat_hash) {
            continue;
        }
        if slot.cat_hash != 0 && !items.contains(&slot.cat_hash) {
            items.push(slot.cat_hash);
        }
        if slot.item_hash != 0
            && !is_protected_body_category(slot.item_hash)
            && !items.contains(&slot.item_hash)
        {
            items.push(slot.item_hash);
        }
    }

    // Also include outfit/garment hashes at `ped_cloth + 0x2C4 / +0x2C8`.
    if let Some(cloth) = ped_cloth_ptr(image, ped)
        && let Some(count) = read_u32(cloth + 0x2C4)
        && count > 0
        && count <= 256
        && let Some(ptrs_base) = read_usize(cloth + 0x2C8)
        && ptrs_base >= 0x1_0000
    {
        for i in 0..(count as usize) {
            let Some(item_ptr) = read_usize(ptrs_base + i * 8) else {
                break;
            };
            if item_ptr < 0x1_0000 {
                continue;
            }
            if let Some(hash) = read_u32(item_ptr)
                && hash != 0
                && !is_protected_body_category(hash)
                && !items.contains(&hash)
            {
                items.push(hash);
            }
        }
    }

    items
}

/// Reads all valid 32-bit outfit hashes for `ped`'s model from the engine's
/// live outfit table (`image + 0x078A9640`, reversed from `0x00DDDF80`).
pub(crate) fn read_model_outfits(image: usize, ped: usize) -> Vec<u32> {
    let Some(model_info) = read_usize(ped + 0x20) else {
        return Vec::new();
    };
    if model_info < 0x1_0000 {
        return Vec::new();
    }
    let Some(outfit_key) = read_u32(model_info + 0x21C) else {
        return Vec::new();
    };
    if outfit_key == 0 {
        return Vec::new();
    }
    let Some(table) = read_usize(image + OUTFIT_TABLE_PTR_RVA) else {
        return Vec::new();
    };
    if table < 0x1_0000 {
        return Vec::new();
    }
    let Some(cap) = read_u32(table) else {
        return Vec::new();
    };
    let Some(buckets) = read_usize(table + 8) else {
        return Vec::new();
    };
    if cap == 0 || cap > 65_536 || !cap.is_power_of_two() || buckets < 0x1_0000 {
        return Vec::new();
    }

    let mask = cap - 1;
    let mut idx = outfit_key & mask;
    for _ in 0..cap {
        let bucket = buckets + (idx as usize) * 0x18;
        let Some(key) = read_u32(bucket) else {
            return Vec::new();
        };
        if key == 0 {
            return Vec::new();
        }
        if key == outfit_key {
            let Some(count) = read_u32(bucket + 0x0C) else {
                return Vec::new();
            };
            let Some(entries) = read_usize(bucket + 0x10) else {
                return Vec::new();
            };
            if count == 0 || count > 512 || entries < 0x1_0000 {
                return Vec::new();
            }
            let mut out = Vec::with_capacity(count as usize);
            for i in 0..(count as usize) {
                if let Some(hash) = read_u32(entries + i * 0x20)
                    && hash != 0
                {
                    out.push(hash);
                }
            }
            return out;
        }
        idx = idx.wrapping_add(1) & mask;
    }
    Vec::new()
}

fn player_perschar_hash(image: usize, ped_guid: [u64; 2]) -> Option<u32> {
    let mut args = [ped_guid[0], ped_guid[1]];
    let perschar = invoke_slots(image, GET_PERSCHAR_FROM_PED_RVA, &mut args, 2);
    if perschar[0] != 0 || perschar[1] != 0 {
        let mut h_args = [perschar[0], perschar[1]];
        let hash = invoke_slots(image, GET_PERSCHAR_CHAR_HASH_RVA, &mut h_args, 1)[0] as u32;
        if hash != 0 {
            return Some(hash);
        }
    }
    // Fallback: query the local player's story character hash directly.
    let mut idx_args = [];
    let player_idx = invoke_slots(image, GET_PLAYER_INDEX_RVA, &mut idx_args, 1)[0] as u32;
    let mut c_args = [player_idx as u64];
    let ch = invoke_slots(image, GET_PLAYER_CHAR_HASH_RVA, &mut c_args, 1)[0] as u32;
    (ch != 0).then_some(ch)
}

fn perschar_current_outfit(image: usize, char_hash: u32) -> Option<u32> {
    let mut args = [char_hash as u64];
    let outfit = invoke_slots(image, GET_PERSCHAR_OUTFIT_RVA, &mut args, 1)[0] as u32;
    (outfit != 0).then_some(outfit)
}

fn perschar_model_key(image: usize, char_hash: u32) -> Option<u64> {
    let mut args = [char_hash as u64];
    let key = invoke_slots(image, GET_PERSCHAR_MODEL_NAME_RVA, &mut args, 1)[0];
    (key != 0).then_some(key)
}

/// When Strip clothes last changed. The game re-dresses the ped over the next
/// moments, and changing the outfit meanwhile is what crashed a run.
static STRIP_CHANGED: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);

/// How long an outfit change waits after Strip clothes changed.
const STRIP_SETTLE: Duration = Duration::from_secs(3);

fn apply_outfit_hash(image: usize, ped_guid: [u64; 2], outfit_hash: u32) -> bool {
    let mut ok = false;
    // 1. Broadside: upstream first called the unnamed native `_0x0D705C30D6E46F42`
    // (EQUIP_PED_OUTFIT_LIVE_RVA, "[unnamed]" in native_ids.rs) to put the outfit on the
    // live ped. On 2026-12-01 that call crashed the game: its applier (rva 0x3E987A0) read
    // through a null at +0x148 for the outfit picked, right after Strip clothes was turned
    // off (crash-20261201-030044-20760). It is not called; the two named paths below apply
    // the outfit instead.
    let live_res = 0u64;
    // 2. Also update the persistent character outfit & fallback applier.
    if let Some(char_hash) = player_perschar_hash(image, ped_guid) {
        let mut args = [char_hash as u64, outfit_hash as u64];
        invoke_slots(image, SET_PERSCHAR_OUTFIT_RVA, &mut args, 0);
        crate::scan::log(&format!(
            "wardrobe: applied outfit 0x{outfit_hash:08X} (live={live_res:#x}, perschar=0x{char_hash:08X})"
        ));
        ok = true;
    }
    let mut args = [ped_guid[0], ped_guid[1], outfit_hash as u64];
    let direct = (invoke_slots(image, APPLY_PED_OUTFIT_RVA, &mut args, 1)[0] & 0xFF) != 0;
    ok || direct
}

fn remove_clothing_item(image: usize, ped_guid: [u64; 2], item_hash: u32) {
    let mut args = [ped_guid[0], ped_guid[1], item_hash as u64];
    invoke_slots(image, REMOVE_PED_CLOTHING_ITEM_RVA, &mut args, 0);
}

fn knock_off_props(image: usize, ped_guid: [u64; 2]) {
    let mut args = [ped_guid[0], ped_guid[1], 1, 1, 1, 1];
    invoke_slots(image, KNOCK_OFF_PED_PROP_RVA, &mut args, 0);
}

fn refresh_readouts(image: usize, ped: usize, st: &mut WardrobeState) {
    let model = entity_model_key(image, ped).unwrap_or(0);
    if model != 0 && model != st.last_model_key {
        st.last_model_key = model;
        st.outfits = read_model_outfits(image, ped);
        st.outfit_index = 0;
        st.remove_cursor = 0;
    } else if st.outfits.is_empty() {
        st.outfits = read_model_outfits(image, ped);
    }

    let worn = read_worn_items(image, ped);
    let outfit_text = if st.outfits.is_empty() {
        "none for this ped".to_owned()
    } else {
        let cur = st.outfits[st.outfit_index % st.outfits.len()];
        format!(
            "{}/{} (0x{cur:08X})",
            (st.outfit_index % st.outfits.len()) + 1,
            st.outfits.len()
        )
    };
    menu::set_readout("wardrobe.outfit", outfit_text);
    menu::set_readout("wardrobe.worn", format!("{} item(s) worn", worn.len()));
}

/// Pure helper for wrapping outfit cycling (unit-tested).
pub fn step_index(current: usize, len: usize, delta: isize) -> usize {
    if len == 0 {
        return 0;
    }
    ((current as isize) + delta).rem_euclid(len as isize) as usize
}

// ---------------------------------------------------------------------------
// Action handlers
// ---------------------------------------------------------------------------

fn handle_scan(image: usize) -> String {
    let Some(ped) = player_ped(image) else {
        return "no player ped yet".to_owned();
    };
    let Ok(mut st) = state().lock() else {
        return "wardrobe state busy".to_owned();
    };
    st.last_model_key = 0;
    refresh_readouts(image, ped, &mut st);
    let slots = read_equipped_slots(image, ped);
    for (idx, s) in slots.iter().enumerate() {
        let prot = if is_protected_body_category(s.cat_hash) {
            " [BODY-PROTECTED]"
        } else {
            ""
        };
        crate::scan::log(&format!(
            "wardrobe: slot[{idx:02}] cat=0x{:08X} item=0x{:08X}{prot}",
            s.cat_hash, s.item_hash
        ));
    }
    let worn = read_worn_items(image, ped);
    let msg = format!(
        "found {} outfit(s), {} slot(s), {} removable",
        st.outfits.len(),
        slots.len(),
        worn.len()
    );
    crate::scan::log(&format!("wardrobe: {msg}"));
    msg
}

/// Strips everyone within 40 m (not the player): three passes of taking off every worn item
/// (an outer garment can hide the one under it, such as a shirt under a jacket), then props.
fn handle_strip_nearby(image: usize) -> String {
    let peds = crate::pedpool::nearby_peds(image, 40.0, 24);
    if peds.is_empty() {
        return "strip nearby: nobody within 40 m".to_owned();
    }
    let (mut removed, mut kept) = (0usize, 0usize);
    for (n, &ped) in peds.iter().enumerate() {
        let Some(guid) = guid_of(image, ped) else {
            continue;
        };
        // The first three people's clothing, before and after, for what the game refuses.
        let before = (n < 3).then(|| read_equipped_slots(image, ped));
        for _pass in 0..3 {
            let worn = read_worn_items(image, ped);
            if worn.is_empty() {
                break;
            }
            removed += worn.len();
            for &hash in &worn {
                remove_clothing_item(image, guid, hash);
            }
        }
        // No KNOCK_OFF_PED_PROP here: on NPCs it read through a null and crashed the game
        // (crash 2026-12-01 07:13, frame KNOCK_OFF_PED_PROP+0x65).
        kept += read_worn_items(image, ped).len();
        if let Some(before) = before {
            let after = read_equipped_slots(image, ped);
            let list = |slots: &[EquippedSlot]| {
                slots
                    .iter()
                    .map(|s| format!("{:08X}", s.cat_hash))
                    .collect::<Vec<_>>()
                    .join(" ")
            };
            let gone: Vec<String> = before
                .iter()
                .filter(|b| !after.iter().any(|a| a.cat_hash == b.cat_hash))
                .map(|b| format!("{:08X}", b.cat_hash))
                .collect();
            crate::scan::log(&format!(
                "wardrobe: strip nearby person {n}: {} slots before, {} after; came off: [{}]; stayed: [{}]",
                before.len(),
                after.len(),
                gone.join(" "),
                list(&after)
            ));
        }
    }
    let msg = format!(
        "strip nearby: {} peds, {removed} items off, {kept} the game kept",
        peds.len()
    );
    crate::scan::log(&format!("wardrobe: {msg}"));
    msg
}

fn handle_cycle_outfit(image: usize, delta: isize) -> String {
    if STRIP_CHANGED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_some_and(|at| at.elapsed() < STRIP_SETTLE)
    {
        return "wait a moment: the game is still re-dressing after Strip clothes".to_owned();
    }
    let Some(ped) = player_ped(image) else {
        return "no player ped yet".to_owned();
    };
    let Some(ped_guid) = guid_of(image, ped) else {
        return "could not resolve player ped ref".to_owned();
    };
    let Ok(mut st) = state().lock() else {
        return "wardrobe state busy".to_owned();
    };
    refresh_readouts(image, ped, &mut st);
    if st.outfits.is_empty() {
        return "no outfit presets listed for this ped model".to_owned();
    }
    st.outfit_index = step_index(st.outfit_index, st.outfits.len(), delta);
    let hash = st.outfits[st.outfit_index];
    st.stripped = false;
    let applied = apply_outfit_hash(image, ped_guid, hash);
    refresh_readouts(image, ped, &mut st);
    let msg = if applied {
        format!(
            "applied outfit {}/{} (0x{hash:08X})",
            st.outfit_index + 1,
            st.outfits.len()
        )
    } else {
        format!("requested outfit 0x{hash:08X}")
    };
    notify(msg.clone());
    msg
}

fn handle_reset_outfit(image: usize) -> String {
    let Some(ped) = player_ped(image) else {
        return "no player ped yet".to_owned();
    };
    let Some(ped_guid) = guid_of(image, ped) else {
        return "could not resolve player ped ref".to_owned();
    };
    // Stop the strip watch BEFORE the game rebuilds the outfit: removing a
    // garment while the restore is rebuilding the ped crashed the game.
    let saved_outfit = if let Ok(mut st) = state().lock() {
        st.stripped = false;
        st.remove_cursor = 0;
        st.saved_outfit_hash
    } else {
        None
    };
    if let Ok(mut w) = STRIP_WATCH.lock() {
        *w = None;
    }
    if let Ok(mut c) = STRIP_CURSOR.lock() {
        *c = 0;
    }

    let mut args = [ped_guid[0], ped_guid[1]];
    invoke_slots(image, RESET_PED_OUTFIT_RVA, &mut args, 1);
    // Only the outfit this ped wore before the strip is safe to re-apply; an
    // arbitrary table entry can belong to another model.
    if let Some(outfit) = saved_outfit {
        apply_outfit_hash(image, ped_guid, outfit);
    }
    if let Ok(mut st) = state().lock() {
        refresh_readouts(image, ped, &mut st);
    }
    menu::global().set_toggle("wardrobe.strip", false);
    LAST_STRIP_TOGGLE.store(false, Ordering::Release);
    let msg = "restored default ped outfit".to_owned();
    notify(msg.clone());
    msg
}

fn handle_strip_toggle(image: usize, strip: bool) -> String {
    let Some(ped) = player_ped(image) else {
        return "no player ped yet".to_owned();
    };
    let Some(ped_guid) = guid_of(image, ped) else {
        return "could not resolve player ped ref".to_owned();
    };

    if !strip {
        return handle_reset_outfit(image);
    }

    let Ok(mut st) = state().lock() else {
        return "wardrobe state busy".to_owned();
    };
    if let Some(ch) = player_perschar_hash(image, ped_guid) {
        st.saved_perschar_hash = Some(ch);
        if st.saved_outfit_hash.is_none() {
            st.saved_outfit_hash = perschar_current_outfit(image, ch);
        }
    }

    // Run two passes: removing an outer garment/category can expose an inner
    // layer (such as Jason's shirt) on the second read.
    let mut total_removed = 0usize;
    for _pass in 0..2 {
        let worn = read_worn_items(image, ped);
        if worn.is_empty() {
            break;
        }
        total_removed += worn.len();
        for &hash in &worn {
            remove_clothing_item(image, ped_guid, hash);
        }
    }
    knock_off_props(image, ped_guid);
    st.stripped = true;
    if let Ok(mut w) = STRIP_WATCH.lock() {
        *w = None;
    }
    if let Ok(mut c) = STRIP_CURSOR.lock() {
        *c = 0;
    }
    refresh_readouts(image, ped, &mut st);

    // Read back after the passes: anything still worn is an item the game
    // refused to take off, so say so instead of reporting a clean strip.
    let remaining = read_worn_items(image, ped);
    let msg = if remaining.is_empty() {
        format!("stripped {total_removed} clothing slot(s)/item(s) + props (toggle OFF to restore)")
    } else {
        let list: Vec<String> = remaining
            .iter()
            .take(4)
            .map(|h| format!("0x{h:08X}"))
            .collect();
        format!(
            "stripped {total_removed} slot(s), but the game kept {} item(s): {} (toggle OFF to restore)",
            remaining.len(),
            list.join(", ")
        )
    };
    crate::scan::log(&format!("wardrobe: {msg}"));
    notify(msg.clone());
    msg
}

/// The last re-strip attempt: when, and the item set seen then.
static STRIP_WATCH: Mutex<Option<(std::time::Instant, Vec<u32>)>> = Mutex::new(None);
/// How far through FurrVI's garment table the strip sweep has got.
static STRIP_CURSOR: Mutex<usize> = Mutex::new(0);

/// Re-strips garments the game puts back on a stripped ped (a ped rebuild after
/// moving re-applies the outfit, which is why the top came back). Runs every
/// tick but touches the ped at most every 1.5 s, or 6 s for an unchanged set.
pub fn poll_strip(image: usize) {
    if !state().lock().map(|st| st.stripped).unwrap_or(false) {
        return;
    }
    let Some(ped) = player_ped(image) else {
        return;
    };
    let Some(ped_guid) = guid_of(image, ped) else {
        return;
    };
    let worn = read_worn_items(image, ped);
    if worn.is_empty() {
        if let Ok(mut w) = STRIP_WATCH.lock() {
            *w = None;
        }
        return;
    }
    {
        let Ok(mut w) = STRIP_WATCH.lock() else {
            return;
        };
        if let Some((at, seen)) = w.as_ref() {
            let wait = if *seen == worn { 6_000 } else { 1_500 };
            if at.elapsed().as_millis() < wait {
                return;
            }
        }
        *w = Some((std::time::Instant::now(), worn.clone()));
    }
    for &hash in &worn {
        remove_clothing_item(image, ped_guid, hash);
    }
    let list: Vec<String> = worn.iter().take(4).map(|h| format!("0x{h:08X}")).collect();
    crate::scan::log(&format!(
        "wardrobe: the game re-dressed {} item(s) ({}); removed again",
        worn.len(),
        list.join(", ")
    ));
}

fn handle_remove_next_item(image: usize) -> String {
    let Some(ped) = player_ped(image) else {
        return "no player ped yet".to_owned();
    };
    let Some(ped_guid) = guid_of(image, ped) else {
        return "could not resolve player ped ref".to_owned();
    };
    let Ok(mut st) = state().lock() else {
        return "wardrobe state busy".to_owned();
    };
    let worn = read_worn_items(image, ped);
    if worn.is_empty() {
        refresh_readouts(image, ped, &mut st);
        return "no removable clothing items worn".to_owned();
    }
    let idx = st.remove_cursor % worn.len();
    let item_hash = worn[idx];
    remove_clothing_item(image, ped_guid, item_hash);
    st.remove_cursor = idx.wrapping_add(1);
    refresh_readouts(image, ped, &mut st);
    let msg = format!(
        "removed clothing item 0x{item_hash:08X} ({} left)",
        worn.len().saturating_sub(1)
    );
    notify(msg.clone());
    msg
}

fn handle_drop_props(image: usize) -> String {
    let Some(ped) = player_ped(image) else {
        return "no player ped yet".to_owned();
    };
    let Some(ped_guid) = guid_of(image, ped) else {
        return "could not resolve player ped ref".to_owned();
    };
    knock_off_props(image, ped_guid);
    let msg = "knocked off hats & props".to_owned();
    notify(msg.clone());
    msg
}

fn handle_clean_ped(image: usize) -> String {
    let Some(ped) = player_ped(image) else {
        return "no player ped yet".to_owned();
    };
    let Some(ped_guid) = guid_of(image, ped) else {
        return "could not resolve player ped ref".to_owned();
    };
    let mut a1 = [ped_guid[0], ped_guid[1]];
    invoke_slots(image, CLEAR_PED_BLOOD_RVA, &mut a1, 0);
    let mut a2 = [ped_guid[0], ped_guid[1]];
    invoke_slots(image, CLEAR_PED_ENV_DIRT_RVA, &mut a2, 0);
    let mut a3 = [ped_guid[0], ped_guid[1]];
    invoke_slots(image, CLEAR_PED_WETNESS_RVA, &mut a3, 0);
    let msg = "cleaned blood, dirt & wetness".to_owned();
    notify(msg.clone());
    msg
}

// ---------------------------------------------------------------------------
// Ped spawning & async player model swapping
// ---------------------------------------------------------------------------

/// Spawns a fresh story-character ped through the async ped creator.
///
/// The `PERSCHAR` path is deliberately not used for normal spawning: a
/// persistent character is unique, so the first Lucia is the only one the
/// engine will ever create — every later press returned the same ped and the
/// button looked broken. Creating from the character's 64-bit model key makes
/// each press a separate entity. `PERSCHAR` remains only as a fallback when the
/// character's model is not registered in this chapter.
/// Which group of [`crate::ped_models::GROUPS`] the menu shows.
fn picked_group(label: Option<&str>) -> usize {
    crate::ped_models::GROUPS
        .iter()
        .position(|(title, ..)| Some(*title) == label)
        .unwrap_or(0)
}

/// Spawns a ped of one listed model in front of the player.
fn handle_spawn_model(image: usize, model: &'static crate::ped_models::PedModel) -> String {
    let Some((pos, heading)) = player_spawn_pose(image, 4.0) else {
        return "no player ped yet".to_owned();
    };
    if !crate::pedpool::model_valid_key(image, model.key) {
        return format!(
            "{} ({}) is not in this game version",
            model.label, model.name
        );
    }
    crate::scan::log(&format!(
        "wardrobe: async ped spawn '{}' key 0x{:016X}",
        model.name, model.key
    ));
    start_spawn(
        image,
        SpawnKind::Ped,
        model.label.to_owned(),
        model.key,
        pos,
        heading,
    )
}

fn handle_spawn_character(image: usize, ch: &'static CharacterEntry) -> String {
    let Some((pos, heading)) = player_spawn_pose(image, 4.0) else {
        return "no player ped yet".to_owned();
    };

    if let Some(model_key) = perschar_model_key(image, ch.perschar_hash)
        && crate::pedpool::model_valid_key(image, model_key)
    {
        crate::scan::log(&format!(
            "wardrobe: async ped spawn '{}' (0x{:08X}) key 0x{model_key:016X}",
            ch.label, ch.perschar_hash
        ));
        return start_spawn(
            image,
            SpawnKind::Ped,
            ch.label.to_owned(),
            model_key,
            pos,
            heading,
        );
    }

    // Fallback: force the persistent character itself. This can only produce
    // one instance per character, but keeps story characters usable when their
    // model key is not exposed by this chapter.
    let mut c_args = [ch.perschar_hash as u64];
    let pc = invoke_slots(image, CREATE_PERSCHAR_RVA, &mut c_args, 2);
    if pc[0] != 0 || pc[1] != 0 {
        let mut v_args = [pc[0], pc[1]];
        let valid = (invoke_slots(image, IS_PERSCHAR_VALID_RVA, &mut v_args, 1)[0] & 0xFF) != 0;
        if valid {
            // If this character already has a live ped, spawn a *new* copy from
            // its model key instead of forcing the same persistent ped again.
            // That is the difference between one Lucia and as many as you want.
            let mut p_args = [pc[0], pc[1]];
            let existing = invoke_slots(image, GET_PERSCHAR_PED_RVA, &mut p_args, 2);
            if (existing[0] != 0 || existing[1] != 0)
                && let Some(key) =
                    crate::pedpool::entity_model_key_ref(image, [existing[0], existing[1]])
                && crate::pedpool::model_valid_key(image, key)
            {
                crate::scan::log(&format!(
                    "wardrobe: perschar copy '{}' key 0x{key:016X} from {:016x}:{:016x}",
                    ch.label, existing[0], existing[1]
                ));
                return start_spawn(
                    image,
                    SpawnKind::Ped,
                    ch.label.to_owned(),
                    key,
                    pos,
                    heading,
                );
            }

            let mut f_args = [pc[0], pc[1]];
            invoke_slots(image, FORCE_SPAWN_PERSCHAR_RVA, &mut f_args, 2);
            let mut p_args = [pc[0], pc[1]];
            let ped_ref = invoke_slots(image, GET_PERSCHAR_PED_RVA, &mut p_args, 2);
            if ped_ref[0] != 0 || ped_ref[1] != 0 {
                warp_entity_ref_no_offset(image, [ped_ref[0], ped_ref[1]], pos);
                let msg = format!(
                    "spawned {} (persistent character — model not registered for copies)",
                    ch.label
                );
                crate::scan::log(&format!(
                    "wardrobe: perschar fallback '{}' (0x{:08X}) -> ped {:016x}:{:016x}",
                    ch.label, ch.perschar_hash, ped_ref[0], ped_ref[1]
                ));
                notify(msg.clone());
                return msg;
            }
        }
    }

    format!("{} is not registered in this chapter/area", ch.label)
}

fn begin_model_swap(
    image: usize,
    label: String,
    model_key: u64,
    model_hash: Option<u32>,
) -> String {
    // A value that fits in 32 bits is a model-name hash, not a 64-bit entity
    // key. `SET_PLAYER_MODEL` is typed `uint`, so that is exactly what it
    // wants; requesting the "model" with it would fail the model check.
    let hash_only = model_key <= u32::MAX as u64;
    if !hash_only {
        let mut v_args = [model_key];
        let valid = (invoke_slots(image, IS_MODEL_VALID_RVA, &mut v_args, 1)[0] & 0xFF) != 0;
        if !valid {
            return format!("{label} model 0x{model_key:016X} is not valid in this build");
        }
        let mut p_args = [model_key];
        let is_ped = (invoke_slots(image, IS_MODEL_A_PED_RVA, &mut p_args, 1)[0] & 0xFF) != 0;
        if !is_ped {
            return format!("{label} model 0x{model_key:016X} is not a ped model");
        }
    }

    if hash_only {
        let hash = model_hash.unwrap_or(model_key as u32);
        if let Ok(mut st) = state().lock() {
            if st.original_model_key.is_none()
                && let Some(ped) = player_ped(image)
            {
                st.original_model_key = entity_model_key(image, ped);
                st.original_model_hash = entity_model_hash(ped);
            }
            st.pending_swap = Some(PendingModelSwap {
                label: label.clone(),
                model_key: 0,
                model_hash: Some(hash),
                requested_at: Instant::now(),
                stage: SwapStage::WaitingApply(Instant::now()),
                attempts: 1,
            });
        }
        apply_player_model(image, 0, Some(hash));
        let msg = format!("changing player model to {label}...");
        notify(msg.clone());
        return msg;
    }

    if let Ok(mut st) = state().lock() {
        if st.original_model_key.is_none()
            && let Some(ped) = player_ped(image)
        {
            st.original_model_key = entity_model_key(image, ped);
            st.original_model_hash = entity_model_hash(ped);
        }
        st.pending_swap = Some(PendingModelSwap {
            label: label.clone(),
            model_key,
            model_hash,
            requested_at: Instant::now(),
            stage: SwapStage::Loading,
            attempts: 0,
        });
    }

    let mut req_args = [model_key, 0];
    invoke_slots(image, REQUEST_MODEL_RVA, &mut req_args, 0);
    let msg = format!("loading model {label}...");
    notify(msg.clone());
    msg
}

fn apply_player_model(image: usize, model_key: u64, model_hash: Option<u32>) {
    // The table gives `SET_PLAYER_MODEL(int, **uint**, bool)`: the model slot is
    // 32-bit. Writing the 64-bit key there made the engine read a truncated
    // value and refuse the swap, which is why every attempt logged "refused".
    // Prefer the id the engine itself holds for the other lead's ped, which is
    // the exact 32-bit value that helper expects, then fall back to the low
    // word of the key and to the table hash.
    let ped_model = other_lead_model(image).map(|m| m as u32);
    let value = ped_model
        .map(u64::from)
        .or_else(|| (model_key != 0).then(|| model_key as u32 as u64))
        .or_else(|| model_hash.map(u64::from))
        .unwrap_or(0);
    if value == 0 {
        return;
    }
    let mut idx_args = [];
    let player_idx = invoke_slots(image, GET_PLAYER_INDEX_RVA, &mut idx_args, 1)[0] as u32;
    let mut set_args = [player_idx as u64, value, 0];
    crate::natives::call_or(
        image,
        "SET_PLAYER_MODEL",
        SET_PLAYER_MODEL_RVA,
        &mut set_args,
        0,
    );
    crate::scan::log(&format!(
        "wardrobe: SET_PLAYER_MODEL(idx={player_idx}, model=0x{value:08X}, from={})",
        if ped_model.is_some() {
            "ped"
        } else if model_key != 0 {
            "key-low"
        } else {
            "table-hash"
        }
    ));
}

/// The 32-bit model id of the other lead's ped, read from the engine.
fn other_lead_model(image: usize) -> Option<u64> {
    let mut args = [];
    let ped = invoke_slots(image, SECONDARY_PLAYER_PED_RVA, &mut args, 2);
    if ped[0] == 0 && ped[1] == 0 {
        return None;
    }
    let mut model_args = [ped[0], ped[1]];
    let model = invoke_slots(image, GET_ENTITY_MODEL_RVA, &mut model_args, 1)[0];
    (model != 0).then_some(model)
}

fn store_pending_swap(swap: PendingModelSwap) {
    if let Ok(mut st) = state().lock()
        && st.pending_swap.is_none()
    {
        st.pending_swap = Some(swap);
    }
}

fn step_pending_model_swap(image: usize) {
    let pending = match state().lock() {
        Ok(mut st) => st.pending_swap.take(),
        Err(_) => return,
    };
    let Some(mut swap) = pending else {
        return;
    };

    match swap.stage {
        SwapStage::Loading => {
            let mut load_args = [swap.model_key];
            let loaded =
                (invoke_slots(image, HAS_MODEL_LOADED_RVA, &mut load_args, 1)[0] & 0xFF) != 0;
            if loaded {
                apply_player_model(image, swap.model_key, swap.model_hash);
                swap.stage = SwapStage::WaitingApply(Instant::now());
                swap.attempts = swap.attempts.saturating_add(1);
                store_pending_swap(swap);
                return;
            }

            if swap.requested_at.elapsed() >= MODEL_LOAD_TIMEOUT {
                // Leave the model resident: a spawned-ped swap may be the only
                // reference keeping it loaded.
                let msg = format!("timed out loading model {}", swap.label);
                menu::set_readout("wardrobe.status", msg.clone());
                notify(msg);
                return;
            }

            store_pending_swap(swap);
        }
        SwapStage::WaitingApply(applied_at) => {
            let ped = player_ped(image);
            let cur_key = ped.and_then(|p| entity_model_key(image, p)).unwrap_or(0);
            let cur_hash = ped.and_then(entity_model_hash);
            // `GET_ENTITY_MODEL` returns a 32-bit model id, so compare the same
            // width the setter takes; the high word is not part of the id.
            let done = (swap.model_key != 0 && (cur_key as u32) == (swap.model_key as u32))
                || (swap.model_hash.is_some() && cur_hash == swap.model_hash);
            if done || applied_at.elapsed() >= Duration::from_secs(8) {
                // Do not release the model here. When the swap came from the
                // spawned-ped fallback, this request's reference can be the
                // only one keeping the new model loaded; releasing it crashed
                // the renderer on the first frame after the swap.
                if let Ok(mut st) = state().lock() {
                    st.last_model_key = 0;
                    st.outfits.clear();
                    st.stripped = false;
                }
                let msg = if done {
                    format!("changed player model to {}", swap.label)
                } else {
                    format!(
                        "model change refused by the engine (kept 0x{cur_key:016X}/0x{:08X})",
                        cur_hash.unwrap_or(0)
                    )
                };
                crate::scan::log(&format!(
                    "wardrobe: {msg} (target key 0x{:016X}, hash {:08X})",
                    swap.model_key,
                    swap.model_hash.unwrap_or(0)
                ));
                menu::set_readout("wardrobe.status", msg.clone());
                notify(msg);
                return;
            }

            // A queued swap can be dropped; the reference sequence sends it
            // once the model is resident, and re-sending is harmless.
            if applied_at.elapsed() >= Duration::from_millis(1200) && swap.attempts < 3 {
                apply_player_model(image, swap.model_key, swap.model_hash);
                swap.attempts = swap.attempts.saturating_add(1);
                swap.stage = SwapStage::WaitingApply(Instant::now());
                store_pending_swap(swap);
                return;
            }

            store_pending_swap(swap);
        }
    }
}

fn handle_swap_character(image: usize, ch: &'static CharacterEntry) -> String {
    // The other lead already exists in the world as a real player ped (parked
    // off-world), so taking control of it is the route this build accepts.
    // `SET_PLAYER_MODEL` and `SET_PLAYER_CHARACTER` are both refused at runtime;
    // FurrVI's "bring the character, then you take control" does the same thing.
    if player_character_hash(image) != Some(ch.perschar_hash)
        && let Some(msg) = take_control_of_lead(image, ch)
    {
        return msg;
    }

    // Fall back to the engine's character manager, then confirm it through
    // `VI_GET_PLAYER_CHARACTER_HASH`.
    let before = player_character_hash(image);
    let model_before = player_model_key(image);
    set_player_character(image, ch.perschar_hash);
    // `SET_PLAYER_CHARACTER` may want the model name hash rather than the
    // persistent-character hash; try both and log which one is which.
    let model_hash = perschar_model_hash(image, ch.perschar_hash);
    if model_hash != 0 && model_hash != ch.perschar_hash {
        set_player_character(image, model_hash);
        crate::scan::log(&format!(
            "wardrobe: also asked for model-name hash 0x{model_hash:08X}"
        ));
    }
    let secondary = secondary_character_hash(image);
    crate::scan::log(&format!(
        "wardrobe: character hash before {} after {}, ped model {:X?} -> {:X?}, target char {:08X} model-name {:08X}, secondary char {:X?}",
        before
            .map(|h| format!("{h:08X}"))
            .unwrap_or_else(|| "none".to_owned()),
        player_character_hash(image)
            .map(|h| format!("{h:08X}"))
            .unwrap_or_else(|| "none".to_owned()),
        model_before,
        player_model_key(image),
        ch.perschar_hash,
        model_hash,
        secondary
    ));
    let after = player_character_hash(image);
    if after == Some(ch.perschar_hash) && before != after {
        let msg = format!("switched player character to {}", ch.label);
        crate::scan::log(&format!("wardrobe: {msg}"));
        notify(msg.clone());
        return msg;
    }
    if let Ok(mut slot) = PENDING_CHARACTER_CHANGE.lock() {
        *slot = Some(PendingCharacterChange {
            label: ch.label.to_owned(),
            char_hash: ch.perschar_hash,
            target_model_key: perschar_model_key(image, ch.perschar_hash).unwrap_or(0),
            deadline: Instant::now() + Duration::from_secs(5),
            next_check: Instant::now() + Duration::from_millis(250),
            fallback_started: false,
        });
    }
    let msg = format!("asked the engine to switch to {} — waiting...", ch.label);
    notify(msg.clone());
    msg
}

const POOL_MULT_RVA: usize = 0x0ABB_EECC;
const POOL_TABLE_RVA: usize = 0x0ABB_EED8;
const POOL_MANAGER_RVA: usize = 0x0ABB_EEE8;

fn pool_probe_test() -> bool {
    static DONE: AtomicBool = AtomicBool::new(false);
    static FIRST: OnceLock<Instant> = OnceLock::new();
    if DONE.load(Ordering::Relaxed) {
        return false;
    }
    let Some(secs) = std::env::var("VICTORY_POOL_PROBE")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
    else {
        return false;
    };
    let first = *FIRST.get_or_init(Instant::now);
    if first.elapsed() < Duration::from_secs(secs) {
        return false;
    }
    DONE.store(true, Ordering::Relaxed);
    true
}

/// Read-only: map a ped reference to a pool entry the same way the game's own
/// handle resolver does, so a later control swap can write a real pointer.
fn pool_probe(image: usize) {
    use crate::pedpool::{player_ped, player_ped_ref, u16_at, u32_at, u64_at};
    let Some(ped) = player_ped(image) else {
        crate::scan::log("wardrobe: pool probe has no player ped");
        return;
    };
    let Some(reference) = player_ped_ref(image) else {
        crate::scan::log("wardrobe: pool probe has no player ped ref");
        return;
    };
    let handle = u32_at(ped + 0x9c).unwrap_or(0);
    let slot = ((reference[1] >> 32) & 0xFFFF) as usize;
    let mult = u32_at(image + POOL_MULT_RVA).unwrap_or(0) as usize;
    let table = u64_at(image + POOL_TABLE_RVA).unwrap_or(0) as usize;
    let manager = u64_at(image + POOL_MANAGER_RVA).unwrap_or(0) as usize;
    let base = u64_at(manager.wrapping_add(0x260)).unwrap_or(0) as usize;
    let stride = u64_at(manager.wrapping_add(0x268)).unwrap_or(1) as usize;
    let row = u16_at(table.wrapping_add((slot.wrapping_mul(mult).wrapping_add(0x26)) * 2))
        .unwrap_or(0xFFFF) as usize;
    let entry = base.wrapping_add(row.wrapping_mul(stride));
    let found = u64_at(entry.wrapping_add(0x18)).unwrap_or(0) as usize;
    let mut target_line = String::from("no spawned ped");
    if let Some(target) = crate::scriptvm::last_ped_spawn() {
        let tslot = ((target[1] >> 32) & 0xFFFF) as usize;
        let trow = u16_at(table.wrapping_add((tslot.wrapping_mul(mult).wrapping_add(0x26)) * 2))
            .unwrap_or(0xFFFF) as usize;
        let tentry = base.wrapping_add(trow.wrapping_mul(stride));
        let tfound = u64_at(tentry.wrapping_add(0x18)).unwrap_or(0) as usize;
        target_line = format!(
            "target {target:016X?} slot {tslot:X} row {trow:X} entry {tentry:X} entry+18 {tfound:X}"
        );
    }
    crate::scan::log(&format!(
        "wardrobe: pool probe ped {ped:X} handle {handle:X} ref {reference:X?} slot {slot:X} mult {mult:X} table {table:X} manager {manager:X} base {base:X} stride {stride:X} row {row:X} entry {entry:X} entry+18 {found:X} | {target_line}"
    ));
}

fn model_info_swap_test() -> bool {
    static DONE: AtomicBool = AtomicBool::new(false);
    static FIRST: OnceLock<Instant> = OnceLock::new();
    if DONE.load(Ordering::Relaxed) {
        return false;
    }
    let Some(secs) = std::env::var("VICTORY_MODEL_INFO_SWAP")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
    else {
        return false;
    };
    let first = *FIRST.get_or_init(Instant::now);
    if first.elapsed() < Duration::from_secs(secs) {
        return false;
    }
    DONE.store(true, Ordering::Relaxed);
    true
}

/// Swap only the existing player ped's model-info pointer for the spawned
/// character's. The player object, camera and controls keep their own ped, so
/// this is the one model change that does not replace the player entity.
static SWAPPED_INFO: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static SWAPPED_AT: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

pub(crate) fn swapped_model_info() -> usize {
    SWAPPED_INFO.load(Ordering::Acquire)
}

pub(crate) fn swapped_at() -> Option<std::time::Instant> {
    SWAPPED_AT.get().copied()
}

fn swap_model_info(image: usize) -> bool {
    let Some(target) = crate::scriptvm::last_ped_spawn() else {
        crate::scan::log("wardrobe: model-info swap has no spawned ped yet");
        return false;
    };
    let Some(player) = crate::pedpool::player_ped(image) else {
        crate::scan::log("wardrobe: model-info swap has no player ped");
        return false;
    };
    let target_ptr = resolve_ref(image, target);
    if target_ptr == 0 {
        crate::scan::log("wardrobe: model-info swap target did not resolve");
        return false;
    }
    use crate::pedpool::{entity_model_key_raw, u64_at};
    let Some(target_info) = u64_at(target_ptr.wrapping_add(0x20)) else {
        return false;
    };
    let Some(old_info) = u64_at(player.wrapping_add(0x20)) else {
        return false;
    };
    crate::scan::log(&format!(
        "wardrobe: model-info swap player {player:X} info {old_info:X} key {:X?}, target {target_ptr:X} info {target_info:X} key {:X?}",
        entity_model_key_raw(player),
        entity_model_key_raw(target_ptr)
    ));
    if target_info == 0 || target_info == old_info {
        crate::scan::log("wardrobe: model-info swap target has no distinct model info");
        return false;
    }
    // SAFETY: `player + 0x20` is the ped's live model-info pointer; the target
    // model info belongs to the spawned ped and stays loaded with it.
    unsafe {
        std::ptr::write_volatile(
            player.wrapping_add(0x20) as *mut usize,
            target_info as usize,
        );
    }
    SWAPPED_INFO.store(target_info as usize, Ordering::Release);
    let _ = SWAPPED_AT.set(std::time::Instant::now());
    // The source ped is left spawned for the life of the process (nothing here
    // deletes it), and the model info is a shared game asset rather than the
    // ped's own allocation, so the player's pointer stays valid.
    let key = entity_model_key_raw(player);
    let ch = player_character_hash(image);
    crate::scan::log(&format!(
        "wardrobe: model-info swap done: player model {:X?}, character {:X?}, source ped left spawned for the process",
        key, ch
    ));
    let msg = format!("model info -> {:X?}, character {:X?}", key, ch);
    menu::set_readout("wardrobe.status", msg.clone());
    notify(msg);
    true
}

struct PlayerTypeTest {
    start: Instant,
    next: Instant,
    attempts: u8,
}

static PLAYER_TYPE_TEST: Mutex<Option<PlayerTypeTest>> = Mutex::new(None);

fn player_type_test() -> bool {
    static DONE: AtomicBool = AtomicBool::new(false);
    static FIRST: OnceLock<Instant> = OnceLock::new();
    if DONE.load(Ordering::Relaxed) {
        return false;
    }
    let Some(secs) = std::env::var("VICTORY_PLAYER_TYPE_TEST")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
    else {
        return false;
    };
    let first = *FIRST.get_or_init(Instant::now);
    if first.elapsed() < Duration::from_secs(secs) {
        return false;
    }
    DONE.store(true, Ordering::Relaxed);
    true
}

fn start_player_type_test() {
    if let Ok(mut slot) = PLAYER_TYPE_TEST.lock() {
        *slot = Some(PlayerTypeTest {
            start: Instant::now(),
            next: Instant::now(),
            attempts: 0,
        });
    }
}

/// Mark the spawned ped as an active player type and a persistent character,
/// then hand the player global to it. These are the two engine-side hooks that
/// might give a plain ped the component the camera needs.
fn step_player_type_test(image: usize) {
    let pending = match PLAYER_TYPE_TEST.lock() {
        Ok(mut slot) => slot.take(),
        Err(_) => None,
    };
    let Some(mut pending) = pending else {
        return;
    };
    let now = Instant::now();
    if now < pending.next {
        if let Ok(mut slot) = PLAYER_TYPE_TEST.lock() {
            *slot = Some(pending);
        }
        return;
    }
    if pending.start.elapsed() > Duration::from_secs(25) {
        crate::scan::log("wardrobe: player type test timed out");
        return;
    }
    let Some(target) = crate::scriptvm::last_ped_spawn() else {
        pending.next = now + Duration::from_millis(500);
        if let Ok(mut slot) = PLAYER_TYPE_TEST.lock() {
            *slot = Some(pending);
        }
        return;
    };
    if pending.attempts == 0 {
        let mut type_args = [target[0], target[1], 0];
        invoke_slots(image, SET_PED_ACTIVE_PLAYER_TYPE_RVA, &mut type_args, 0);
        let mut task_args = [target[0], target[1]];
        invoke_slots(image, TASK_PERSISTENT_CHARACTER_RVA, &mut task_args, 0);
        crate::scan::log(&format!(
            "wardrobe: marked spawned ped {:016X}:{:016X} as active player type + persistent character",
            target[0], target[1]
        ));
        pending.attempts = 1;
        pending.next = now + Duration::from_millis(1500);
        if let Ok(mut slot) = PLAYER_TYPE_TEST.lock() {
            *slot = Some(pending);
        }
        return;
    }
    let Some(old_ref) = crate::pedpool::player_ped_ref(image) else {
        return;
    };
    let Some(old) = crate::pedpool::player_ped(image) else {
        return;
    };
    if resolve_ref(image, old_ref) != old {
        crate::scan::log("wardrobe: player type resolver mismatch; not swapping");
        return;
    }
    let target_ptr = resolve_ref(image, target);
    if target_ptr == 0 || target_ptr == old {
        crate::scan::log("wardrobe: player type target did not resolve; not swapping");
        return;
    }
    crate::pedpool::set_player_ped(image, target_ptr);
    crate::scan::log(&format!(
        "wardrobe: player-type swap global {target_ptr:X}, id {:X?}, model {:X?}",
        crate::pedpool::player_ped_ref(image),
        player_model_key(image)
    ));
    let msg = "player-type swap applied".to_owned();
    menu::set_readout("wardrobe.status", msg.clone());
    notify(msg);
}

struct HashTest {
    label: String,
    hash: u32,
    key: u64,
    phase: u8,
    at: Instant,
}

static HASH_TEST: Mutex<Option<HashTest>> = Mutex::new(None);

fn hash_test() -> bool {
    static DONE: AtomicBool = AtomicBool::new(false);
    static FIRST: OnceLock<Instant> = OnceLock::new();
    if DONE.load(Ordering::Relaxed) {
        return false;
    }
    let Some(secs) = std::env::var("VICTORY_MODEL_HASH_TEST")
        .ok()
        .and_then(|value| value.split(':').next()?.trim().parse::<u64>().ok())
    else {
        return false;
    };
    let first = *FIRST.get_or_init(Instant::now);
    if first.elapsed() < Duration::from_secs(secs) {
        return false;
    }
    DONE.store(true, Ordering::Relaxed);
    true
}

fn start_hash_test(image: usize) {
    let label = std::env::var("VICTORY_MODEL_HASH_TEST")
        .ok()
        .and_then(|value| value.split(':').nth(1).map(str::to_owned))
        .unwrap_or_else(|| "Lucia".to_owned());
    let Some(ch) = character_by_label(&label) else {
        crate::scan::log(&format!("wardrobe: hash test has no character '{label}'"));
        return;
    };
    let hash = perschar_model_hash(image, ch.perschar_hash);
    if hash == 0 {
        crate::scan::log("wardrobe: hash test found no model name hash");
        return;
    }
    // Spawn keys in this build are the perschar prefix plus the name hash.
    let key = (0x6B13_B6B4u64 << 32) | u64::from(hash);
    let mut req = [u64::from(key), 0];
    invoke_slots(image, REQUEST_MODEL_RVA, &mut req, 0);
    crate::scan::log(&format!(
        "wardrobe: hash test {label}: name hash 0x{hash:08X}, key 0x{key:016X}, requested"
    ));
    if let Ok(mut slot) = HASH_TEST.lock() {
        *slot = Some(HashTest {
            label: ch.label.to_owned(),
            hash,
            key,
            phase: 0,
            at: Instant::now() + Duration::from_millis(500),
        });
    }
}

fn step_hash_test(image: usize) {
    let pending = match HASH_TEST.lock() {
        Ok(mut slot) => slot.take(),
        Err(_) => None,
    };
    let Some(mut pending) = pending else {
        return;
    };
    let now = Instant::now();
    if now < pending.at {
        if let Ok(mut slot) = HASH_TEST.lock() {
            *slot = Some(pending);
        }
        return;
    }
    match pending.phase {
        0 => {
            let mut args = [pending.key];
            let loaded = (invoke_slots(image, HAS_MODEL_LOADED_RVA, &mut args, 1)[0] & 0xFF) != 0;
            crate::scan::log(&format!(
                "wardrobe: hash test HAS_MODEL_LOADED(0x{:016X}) = {loaded}",
                pending.key
            ));
            if loaded {
                let mut idx_args = [];
                let idx = invoke_slots(image, GET_PLAYER_INDEX_RVA, &mut idx_args, 1)[0];
                // The task's explicit form: the truncated 32-bit model hash.
                let mut set = [idx, u64::from(pending.hash), 0];
                invoke_slots(image, SET_PLAYER_MODEL_RVA, &mut set, 0);
                crate::scan::log(&format!(
                    "wardrobe: hash test SET_PLAYER_MODEL({idx}, 0x{:08X}, false)",
                    pending.hash
                ));
                pending.phase = 1;
                pending.at = now + Duration::from_secs(1);
            } else if now.duration_since(pending.at) > Duration::from_secs(6) {
                crate::scan::log("wardrobe: hash test model never loaded; stopping");
                return;
            }
        }
        1 => {
            let key = player_model_key(image);
            let ch = player_character_hash(image);
            crate::scan::log(&format!(
                "wardrobe: hash test {} result model {:X?}, character {:X?}, target hash 0x{:08X}",
                pending.label, key, ch, pending.hash
            ));
            let msg = format!(
                "32-bit SET_PLAYER_MODEL: model {:X?}, character {:X?}",
                key, ch
            );
            menu::set_readout("wardrobe.status", msg.clone());
            notify(msg);
            return;
        }
        _ => return,
    }
    if let Ok(mut slot) = HASH_TEST.lock() {
        *slot = Some(pending);
    }
}

struct PerscharSwap {
    label: String,
    perschar_hash: u32,
    deadline: Instant,
    next: Instant,
    phase: u8,
    perschar: Option<[u64; 2]>,
    ped: Option<[u64; 2]>,
}

static PERSCHAR_SWAP: Mutex<Option<PerscharSwap>> = Mutex::new(None);

fn perschar_swap_test() -> bool {
    static DONE: AtomicBool = AtomicBool::new(false);
    static FIRST: OnceLock<Instant> = OnceLock::new();
    if DONE.load(Ordering::Relaxed) {
        return false;
    }
    let Some(secs) = std::env::var("VICTORY_PERSCHAR_SWAP_TEST")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
    else {
        return false;
    };
    let first = *FIRST.get_or_init(Instant::now);
    if first.elapsed() < Duration::from_secs(secs) {
        return false;
    }
    DONE.store(true, Ordering::Relaxed);
    true
}

/// The game's own persistent-character spawn: `VI_GET_SCRIPT_PERSCHAR_BY_NAME`
/// returns the story character, `_FORCE_SPAWN_PERSCHAR` gives her ped. Then (and
/// only then) point the player global at that ped.
fn start_perschar_swap(image: usize) {
    let label = std::env::var("VICTORY_MODEL_HASH_TEST")
        .ok()
        .and_then(|value| value.split(':').nth(1).map(str::to_owned))
        .unwrap_or_else(|| "Lucia".to_owned());
    let Some(ch) = character_by_label(&label) else {
        crate::scan::log(&format!(
            "wardrobe: perschar swap has no character '{label}'"
        ));
        return;
    };
    if let Ok(mut slot) = PERSCHAR_SWAP.lock() {
        *slot = Some(PerscharSwap {
            label: ch.label.to_owned(),
            perschar_hash: ch.perschar_hash,
            deadline: Instant::now() + Duration::from_secs(25),
            next: Instant::now(),
            phase: 0,
            perschar: None,
            ped: None,
        });
    }
    crate::scan::log(&format!(
        "wardrobe: perschar swap for {} (hash 0x{:08X}) started",
        ch.label, ch.perschar_hash
    ));
}

fn step_perschar_swap(image: usize) {
    let pending = match PERSCHAR_SWAP.lock() {
        Ok(mut slot) => slot.take(),
        Err(_) => None,
    };
    let Some(mut pending) = pending else {
        return;
    };
    let now = Instant::now();
    if now < pending.next {
        if let Ok(mut slot) = PERSCHAR_SWAP.lock() {
            *slot = Some(pending);
        }
        return;
    }
    if now >= pending.deadline {
        crate::scan::log(&format!(
            "wardrobe: perschar swap for {} timed out",
            pending.label
        ));
        return;
    }

    match pending.phase {
        0 => {
            let mut by_name = [u64::from(pending.perschar_hash)];
            let mut perschar = invoke_slots(image, SCRIPT_PERSCHAR_BY_NAME_RVA, &mut by_name, 2);
            crate::scan::log(&format!(
                "wardrobe: perschar by name 0x{:08X} -> {:016X}:{:016X}",
                pending.perschar_hash, perschar[0], perschar[1]
            ));
            if perschar[0] == 0 && perschar[1] == 0 {
                let mut create = [u64::from(pending.perschar_hash)];
                perschar = invoke_slots(image, CREATE_PERSCHAR_RVA, &mut create, 2);
                crate::scan::log(&format!(
                    "wardrobe: created perschar -> {:016X}:{:016X}",
                    perschar[0], perschar[1]
                ));
            }
            if perschar[0] == 0 && perschar[1] == 0 {
                crate::scan::log("wardrobe: no perschar for this character; stopping");
                return;
            }
            pending.perschar = Some([perschar[0], perschar[1]]);
            pending.phase = 1;
            pending.next = now + Duration::from_millis(300);
            if let Ok(mut slot) = PERSCHAR_SWAP.lock() {
                *slot = Some(pending);
            }
        }
        1 => {
            let Some(perschar) = pending.perschar else {
                return;
            };
            let mut args = [perschar[0], perschar[1]];
            let ped = invoke_slots(image, FORCE_SPAWN_PERSCHAR_RVA, &mut args, 2);
            crate::scan::log(&format!(
                "wardrobe: force spawn perschar -> {:016X}:{:016X}",
                ped[0], ped[1]
            ));
            if ped[0] == 0 && ped[1] == 0 {
                crate::scan::log("wardrobe: perschar did not produce a ped; stopping");
                return;
            }
            pending.ped = Some([ped[0], ped[1]]);
            pending.phase = 2;
            pending.next = now + Duration::from_secs(1);
            if let Ok(mut slot) = PERSCHAR_SWAP.lock() {
                *slot = Some(pending);
            }
        }
        _ => {
            let Some(target) = pending.ped else {
                return;
            };
            let Some(old_ref) = crate::pedpool::player_ped_ref(image) else {
                return;
            };
            let Some(old) = crate::pedpool::player_ped(image) else {
                return;
            };
            if resolve_ref(image, old_ref) != old {
                crate::scan::log("wardrobe: perschar resolver mismatch; not swapping");
                return;
            }
            let target_ptr = resolve_ref(image, target);
            if target_ptr == 0 || target_ptr == old {
                crate::scan::log(&format!(
                    "wardrobe: perschar ped {:016X}:{:016X} did not resolve; not swapping",
                    target[0], target[1]
                ));
                return;
            }
            crate::pedpool::set_player_ped(image, target_ptr);
            crate::scan::log(&format!(
                "wardrobe: perschar player global {target_ptr:X}, id {:X?}, model {:X?}",
                crate::pedpool::player_ped_ref(image),
                player_model_key(image)
            ));
            let msg = format!(
                "perschar swap: controlling {} ({target_ptr:X})",
                pending.label
            );
            menu::set_readout("wardrobe.status", msg.clone());
            notify(msg);
        }
    }
}

fn pointer_test() -> bool {
    static DONE: AtomicBool = AtomicBool::new(false);
    static FIRST: OnceLock<Instant> = OnceLock::new();
    if DONE.load(Ordering::Relaxed) {
        return false;
    }
    let Some(secs) = std::env::var("VICTORY_PLAYER_POINTER_TEST")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
    else {
        return false;
    };
    let first = *FIRST.get_or_init(Instant::now);
    if first.elapsed() < Duration::from_secs(secs) {
        return false;
    }
    DONE.store(true, Ordering::Relaxed);
    true
}

/// `0x350170(ref*)` -> entity pointer. This is the resolver every entity
/// native uses, so it works for any ped reference.
const RESOLVE_REF_RVA: usize = 0x0350_170;

pub(crate) fn resolve_ref(image: usize, reference: [u64; 2]) -> usize {
    if image == 0 {
        return 0;
    }
    // SAFETY: the RVA is the game's own ref-to-pointer resolver and `reference`
    // lives for the whole call.
    let resolve: unsafe extern "system" fn(*const [u64; 2]) -> usize =
        unsafe { std::mem::transmute(image + RESOLVE_REF_RVA) };
    unsafe { resolve(&reference) }
}

/// Point the game's player-ped global at the spawned character's ped and read
/// back both the pointer and the native ped id.
fn swap_player_pointer(image: usize) {
    let Some(old_ref) = crate::pedpool::player_ped_ref(image) else {
        crate::scan::log("wardrobe: pointer swap has no player ped ref");
        return;
    };
    let Some(old) = crate::pedpool::player_ped(image) else {
        crate::scan::log("wardrobe: pointer swap has no player ped");
        return;
    };
    let resolved_old = resolve_ref(image, old_ref);
    crate::scan::log(&format!(
        "wardrobe: ref resolver player {old:X} -> {resolved_old:X} (ref {old_ref:X?})"
    ));
    if resolved_old != old {
        crate::scan::log("wardrobe: ref resolver disagrees with the player global; not writing");
        return;
    }
    let Some(target) = crate::scriptvm::last_ped_spawn() else {
        crate::scan::log("wardrobe: pointer swap has no spawned ped yet");
        return;
    };
    let target_ptr = resolve_ref(image, target);
    crate::scan::log(&format!(
        "wardrobe: ref resolver spawned {target:016X?} -> {target_ptr:X}"
    ));
    if target_ptr == 0 || target_ptr == old {
        crate::scan::log("wardrobe: spawned ped did not resolve to a pointer; not writing");
        return;
    }
    crate::pedpool::set_player_ped(image, target_ptr);
    crate::scan::log(&format!(
        "wardrobe: player global now {:X?}, ped id {:X?}, model {:X?}",
        crate::pedpool::player_ped(image),
        crate::pedpool::player_ped_ref(image),
        player_model_key(image)
    ));
}

fn step_pending_control_swap(image: usize) {
    let pending = match PENDING_CONTROL_SWAP.lock() {
        Ok(mut slot) => slot.take(),
        Err(_) => None,
    };
    let Some(mut pending) = pending else {
        return;
    };
    let now = Instant::now();
    if now < pending.next_check {
        if let Ok(mut slot) = PENDING_CONTROL_SWAP.lock() {
            *slot = Some(pending);
        }
        return;
    }

    let Some(target) = crate::scriptvm::last_ped_spawn() else {
        crate::scan::log(&format!(
            "wardrobe: control swap for {} is waiting for the spawned ped",
            pending.label
        ));
        if now < pending.deadline
            && let Ok(mut slot) = PENDING_CONTROL_SWAP.lock()
        {
            pending.next_check = now + Duration::from_millis(500);
            *slot = Some(pending);
        }
        return;
    };

    // The spawned ped is a plain ped, not a player ped: pointing the game's
    // player global at it changes the reported model but leaves the player
    // object/camera on the old ped, and the game faults on the next frames.
    // Keep the old, working player ped and report the spawn instead. The
    // pointer-swap probe below stays opt-in for experiments only.
    // Swap the existing player ped's model info for the spawned character's.
    // The player entity (and therefore camera/controls) is unchanged, which is
    // the stable counterpart of the crashing global-ped swap.
    let swapped = swap_model_info(image);
    let msg = if swapped {
        format!(
            "swapped the player model to {} (model {:X?}); character id {:X?}",
            pending.label,
            player_model_key(image),
            player_character_hash(image)
        )
    } else {
        format!(
            "spawned {} at {:016X}:{:016X}; the game kept the old player model",
            pending.label, target[0], target[1]
        )
    };
    crate::scan::log(&format!("wardrobe: {msg}"));
    menu::set_readout("wardrobe.status", msg.clone());
    notify(msg);
}

fn player_model_key(image: usize) -> Option<u64> {
    crate::pedpool::entity_model_key(image, crate::pedpool::player_ped(image)?)
}

fn perschar_model_hash(image: usize, perschar_hash: u32) -> u32 {
    let mut args = [u64::from(perschar_hash)];
    invoke_slots(image, PERSCHAR_MODEL_NAME_RVA, &mut args, 1)[0] as u32
}

fn secondary_character_hash(image: usize) -> Option<u32> {
    let mut args = [];
    let ped = invoke_slots(image, SECONDARY_PLAYER_PED_RVA, &mut args, 2);
    if ped[0] == 0 && ped[1] == 0 {
        return None;
    }
    let mut args = [ped[0], ped[1]];
    let hash = invoke_slots(image, PERSCHAR_CHARACTER_HASH_RVA, &mut args, 1)[0] as u32;
    (hash != 0).then_some(hash)
}

fn player_character_hash(image: usize) -> Option<u32> {
    let mut idx_args = [];
    let player_idx = invoke_slots(image, GET_PLAYER_INDEX_RVA, &mut idx_args, 1)[0];
    let mut args = [player_idx];
    let hash = invoke_slots(image, GET_PLAYER_CHAR_HASH_RVA, &mut args, 1)[0] as u32;
    (hash != 0).then_some(hash)
}

fn set_player_character(image: usize, char_hash: u32) {
    let mut idx_args = [];
    let player_idx = invoke_slots(image, GET_PLAYER_INDEX_RVA, &mut idx_args, 1)[0] as u32;
    let mut args = [u64::from(player_idx), u64::from(char_hash)];
    invoke_slots(image, SET_PLAYER_CHARACTER_RVA, &mut args, 0);
    crate::scan::log(&format!(
        "wardrobe: SET_PLAYER_CHARACTER(idx={player_idx}, char=0x{char_hash:08X})"
    ));
}

/// Takes control of the other lead's existing player ped, after moving it to
/// where the player stands. Returns `None` when that ped is not the requested
/// character, so the caller can fall back to the engine's own routes.
fn take_control_of_lead(image: usize, ch: &'static CharacterEntry) -> Option<String> {
    let mut args = [];
    let secondary = invoke_slots(image, SECONDARY_PLAYER_PED_RVA, &mut args, 2);
    if secondary[0] == 0 && secondary[1] == 0 {
        return None;
    }
    let target = [secondary[0], secondary[1]];
    let mut hash_args = [target[0], target[1]];
    let hash = invoke_slots(image, GET_PERSCHAR_CHAR_HASH_RVA, &mut hash_args, 1)[0] as u32;
    if hash != ch.perschar_hash {
        crate::scan::log(&format!(
            "wardrobe: other lead is 0x{hash:08X}, not {} (0x{:08X})",
            ch.label, ch.perschar_hash
        ));
        return None;
    }
    let Some(old_ref) = crate::pedpool::player_ped_ref(image) else {
        return None;
    };
    let ptr = resolve_ref(image, target);
    if ptr == 0 {
        return None;
    }
    // Park the incoming lead where the player stands, then make it the ped the
    // camera and controls follow.
    if let Some(here) = crate::pedpool::entity_coords_native(image, old_ref) {
        crate::pedpool::warp_entity_ref_no_offset(image, target, here);
    }
    if let Ok(mut slot) = ORIGINAL_PLAYER_REF.lock()
        && slot.is_none()
    {
        *slot = Some(old_ref);
    }
    // FurrVI's own player switch: `CHANGE_PLAYER_PED(0, ped, false, false, false)`.
    // The old native routes (active-player-type + persistent character) crashed.
    if !crate::pedpool::change_player_ped_to(image, ptr) {
        return Some(format!("{}: the game refused the player switch", ch.label));
    }
    if crate::pedpool::player_ped_ref(image) != Some(target) {
        return Some(format!(
            "{}: switch returned but the player ped is still {:X?}",
            ch.label,
            crate::pedpool::player_ped_ref(image)
        ));
    }
    // FurrVI parks the ped it leaves rather than deleting it.
    park_ped(image, old_ref);
    let msg = format!(
        "Now playing as {} (ped {:X?}, model {:X?})",
        ch.label,
        crate::pedpool::player_ped_ref(image),
        player_model_key(image)
    );
    crate::scan::log(&format!("wardrobe: {msg}"));
    notify(msg.clone());
    Some(msg)
}

/// Brings a story character in as a persistent character, marks its ped as a
/// player-capable ped, then hands control to it. This is the "bring the
/// character, then you take control" route FurrVI's menu uses; a plain spawned
/// ped cannot carry the camera.
fn begin_perschar_control(image: usize, ch: &'static CharacterEntry) -> String {
    let mut args = [ch.perschar_hash as u64];
    let pc = invoke_slots(image, CREATE_PERSCHAR_RVA, &mut args, 2);
    if pc[0] == 0 && pc[1] == 0 {
        return format!("{} has no persistent character right now", ch.label);
    }
    let mut valid_args = [pc[0], pc[1]];
    if (invoke_slots(image, IS_PERSCHAR_VALID_RVA, &mut valid_args, 1)[0] & 0xFF) == 0 {
        return format!("{} is not available in this chapter", ch.label);
    }
    let mut ped_args = [pc[0], pc[1]];
    let mut ped = invoke_slots(image, GET_PERSCHAR_PED_RVA, &mut ped_args, 2);
    if ped[0] == 0 && ped[1] == 0 {
        let mut force_args = [pc[0], pc[1]];
        invoke_slots(image, FORCE_SPAWN_PERSCHAR_RVA, &mut force_args, 2);
        let mut ped_args = [pc[0], pc[1]];
        ped = invoke_slots(image, GET_PERSCHAR_PED_RVA, &mut ped_args, 2);
    }
    if let Ok(mut slot) = ORIGINAL_PLAYER_REF.lock()
        && slot.is_none()
    {
        *slot = crate::pedpool::player_ped_ref(image);
    }
    if let Ok(mut slot) = PENDING_PERSCHAR_CONTROL.lock() {
        *slot = Some(PendingPerscharControl {
            label: ch.label.to_owned(),
            perschar: [pc[0], pc[1]],
            deadline: Instant::now() + Duration::from_secs(20),
            next_check: Instant::now() + Duration::from_millis(600),
            attempts: 0,
        });
    }
    crate::scan::log(&format!(
        "wardrobe: brought {} in as perschar {:016X}:{:016X}, ped {:016X}:{:016X}; taking control next",
        ch.label, pc[0], pc[1], ped[0], ped[1]
    ));
    let msg = format!("Brought {} in; taking control...", ch.label);
    notify(msg.clone());
    msg
}

fn step_perschar_control(image: usize) {
    let pending = match PENDING_PERSCHAR_CONTROL.lock() {
        Ok(mut slot) => slot.take(),
        Err(_) => None,
    };
    let Some(mut pending) = pending else {
        return;
    };
    let now = Instant::now();
    if now < pending.next_check {
        if let Ok(mut slot) = PENDING_PERSCHAR_CONTROL.lock() {
            *slot = Some(pending);
        }
        return;
    }
    if now > pending.deadline {
        crate::scan::log(&format!(
            "wardrobe: taking control of {} timed out",
            pending.label
        ));
        return;
    }
    let mut ped_args = [pending.perschar[0], pending.perschar[1]];
    let ped = invoke_slots(image, GET_PERSCHAR_PED_RVA, &mut ped_args, 2);
    if ped[0] == 0 && ped[1] == 0 {
        pending.next_check = now + Duration::from_millis(500);
        if let Ok(mut slot) = PENDING_PERSCHAR_CONTROL.lock() {
            *slot = Some(pending);
        }
        return;
    }
    if pending.attempts == 0 {
        let mut type_args = [ped[0], ped[1], 0];
        invoke_slots(image, SET_PED_ACTIVE_PLAYER_TYPE_RVA, &mut type_args, 0);
        let mut task_args = [ped[0], ped[1]];
        invoke_slots(image, TASK_PERSISTENT_CHARACTER_RVA, &mut task_args, 0);
        crate::scan::log(
            "wardrobe: perschar ped marked as active player type + persistent character",
        );
        pending.attempts = 1;
        pending.next_check = now + Duration::from_millis(900);
        if let Ok(mut slot) = PENDING_PERSCHAR_CONTROL.lock() {
            *slot = Some(pending);
        }
        return;
    }
    let target = [ped[0], ped[1]];
    let ptr = resolve_ref(image, target);
    if ptr == 0 {
        pending.next_check = now + Duration::from_millis(500);
        if let Ok(mut slot) = PENDING_PERSCHAR_CONTROL.lock() {
            *slot = Some(pending);
        }
        return;
    }
    crate::pedpool::set_player_ped(image, ptr);
    let msg = format!(
        "Now playing as {} (ped {:X?}, model {:X?})",
        pending.label,
        crate::pedpool::player_ped_ref(image),
        player_model_key(image)
    );
    crate::scan::log(&format!("wardrobe: {msg}"));
    menu::set_readout("wardrobe.status", msg.clone());
    notify(msg);
}

fn step_pending_character_change(image: usize) {
    let pending = match PENDING_CHARACTER_CHANGE.lock() {
        Ok(mut slot) => slot.take(),
        Err(_) => None,
    };
    let Some(mut pending) = pending else {
        return;
    };

    let now = Instant::now();
    if now < pending.next_check {
        if let Ok(mut slot) = PENDING_CHARACTER_CHANGE.lock() {
            *slot = Some(pending);
        }
        return;
    }
    pending.next_check = now + Duration::from_millis(250);

    let character_changed = player_character_hash(image) == Some(pending.char_hash);
    let model_changed =
        pending.target_model_key != 0 && player_model_key(image) == Some(pending.target_model_key);
    if character_changed || model_changed {
        let msg = format!(
            "switched player character to {} (hash changed: {character_changed}, model changed: {model_changed})",
            pending.label
        );
        crate::scan::log(&format!("wardrobe: {msg}"));
        menu::set_readout("wardrobe.status", msg.clone());
        notify(msg);
        return;
    }

    if now >= pending.deadline && !pending.fallback_started {
        crate::scan::log(&format!(
            "wardrobe: character request for '{}' did not apply in 5 s; spawning a controllable ped",
            pending.label
        ));
        pending.fallback_started = true;
        if let Some(ch) = character_by_label(&pending.label) {
            // The character manager refused. Bring the character in as a real
            // persistent character and take control of that ped, the way
            // FurrVI does, instead of pointing the player at a plain ped.
            let msg = begin_perschar_control(image, ch);
            menu::set_readout("wardrobe.status", msg.clone());
            notify(msg);
        }
        return;
    }

    if let Ok(mut slot) = PENDING_CHARACTER_CHANGE.lock() {
        *slot = Some(pending);
    }
}

/// The model-key route kept as a timeout fallback for a character the engine's
/// character manager refuses.
fn begin_character_model_swap(image: usize, ch: &'static CharacterEntry) -> String {
    let Some(model_value) = perschar_model_key(image, ch.perschar_hash) else {
        return format!("{} has no resolved model hash right now", ch.label);
    };
    if crate::pedpool::model_valid_key(image, model_value) {
        // Some chapters expose the full key here.
        return begin_model_swap(image, ch.label.to_owned(), model_value, None);
    }

    // `_GET_PERSCHAR_MODEL_NAME` returns the 32-bit model hash in this build.
    // Use a live ped of that character to read its real 64-bit model key; the
    // hash alone cannot be validated or streamed.
    let model_hash = model_value as u32;
    // The persistent-character table can give us the character's live ped ref
    // directly; its model key is the exact 64-bit key SET_PLAYER_MODEL wants.
    if let Some(key) = perschar_live_model_key(image, ch.perschar_hash) {
        return begin_model_swap(image, ch.label.to_owned(), key, Some(model_hash));
    }
    if let Some(key) = find_ped_model_key(image, model_hash) {
        return begin_model_swap(image, ch.label.to_owned(), key, Some(model_hash));
    }

    // No copy exists yet: spawn the selected character and finish the swap as
    // soon as its ped shows up.
    let spawn_msg = handle_spawn_character(image, ch);
    if let Ok(mut slot) = PENDING_CHARACTER_SWAP.lock() {
        *slot = Some(PendingCharacterSwap {
            label: ch.label.to_owned(),
            model_hash,
            deadline: Instant::now() + Duration::from_secs(15),
            next_check: Instant::now(),
        });
    }
    let msg = format!(
        "{spawn_msg}; changing model once {} is in the world",
        ch.label
    );
    notify(msg.clone());
    msg
}

/// Returns the full model key of a persistent character's live ped. If the
/// character has no ped yet, force-spawn it once; the key is all we need.
fn perschar_live_model_key(image: usize, char_hash: u32) -> Option<u64> {
    let mut c_args = [char_hash as u64];
    let pc = invoke_slots(image, CREATE_PERSCHAR_RVA, &mut c_args, 2);
    if pc[0] == 0 && pc[1] == 0 {
        return None;
    }
    let mut v_args = [pc[0], pc[1]];
    if (invoke_slots(image, IS_PERSCHAR_VALID_RVA, &mut v_args, 1)[0] & 0xFF) == 0 {
        return None;
    }

    let mut p_args = [pc[0], pc[1]];
    let mut ped = invoke_slots(image, GET_PERSCHAR_PED_RVA, &mut p_args, 2);
    if ped[0] == 0 && ped[1] == 0 {
        let mut f_args = [pc[0], pc[1]];
        invoke_slots(image, FORCE_SPAWN_PERSCHAR_RVA, &mut f_args, 2);
        let mut p_args = [pc[0], pc[1]];
        ped = invoke_slots(image, GET_PERSCHAR_PED_RVA, &mut p_args, 2);
    }
    if ped[0] == 0 && ped[1] == 0 {
        return None;
    }
    entity_model_key_ref(image, [ped[0], ped[1]])
}

/// Finds a live ped of the given 32-bit model hash and returns its full model
/// key. `IS_PED_MODEL` covers chapters where the model-info hash does not line
/// up with the perschar model name.
fn find_ped_model_key(image: usize, model_hash: u32) -> Option<u64> {
    let player = player_ped(image);
    let player_pos = player.and_then(|p| entity_world_pos_raw(image, p));
    for ped in live_pool_items(image, POOL_RVA) {
        if Some(ped) == player {
            continue;
        }
        let matches = entity_model_hash(ped) == Some(model_hash) || {
            // `guid_of` is expensive and the guid pool is small; only look up
            // peds near the player (the spawn point is four metres ahead).
            let near = player_pos
                .and_then(|pp| {
                    entity_world_pos_raw(image, ped).map(|p| {
                        ((p[0] - pp[0]).powi(2) + (p[1] - pp[1]).powi(2) + (p[2] - pp[2]).powi(2))
                            .sqrt()
                            < 25.0
                    })
                })
                .unwrap_or(false);
            if !near {
                continue;
            }
            let Some(guid) = guid_of(image, ped) else {
                continue;
            };
            let mut args = [guid[0], guid[1], model_hash as u64];
            (invoke_slots(image, IS_PED_MODEL_RVA, &mut args, 1)[0] & 0xFF) != 0
        };
        if matches
            && let Some(key) = entity_model_key_raw(ped)
            && crate::pedpool::model_valid_key(image, key)
        {
            return Some(key);
        }
    }
    None
}

fn step_pending_character_swap(image: usize) {
    let pending = match PENDING_CHARACTER_SWAP.lock() {
        Ok(mut slot) => slot.take(),
        Err(_) => None,
    };
    let Some(mut pending) = pending else {
        return;
    };

    let now = Instant::now();
    let expired = now >= pending.deadline;
    if !expired && now < pending.next_check {
        if let Ok(mut slot) = PENDING_CHARACTER_SWAP.lock() {
            *slot = Some(pending);
        }
        return;
    }
    pending.next_check = now + Duration::from_millis(500);

    let key = find_ped_model_key(image, pending.model_hash);
    if key.is_none() && !expired {
        if let Ok(mut slot) = PENDING_CHARACTER_SWAP.lock() {
            *slot = Some(pending);
        }
        return;
    }

    let msg = match key {
        Some(key) => begin_model_swap(image, pending.label.clone(), key, Some(pending.model_hash)),
        // Last resort for a character whose ped never appeared: let the engine
        // try the 32-bit hash on its own.
        None => begin_model_swap(
            image,
            pending.label.clone(),
            pending.model_hash as u64,
            Some(pending.model_hash),
        ),
    };
    menu::set_readout("wardrobe.status", msg.clone());
    notify(msg);
}

fn handle_swap_nearest_ped(image: usize) -> String {
    let Some(player) = player_ped(image) else {
        return "no player ped yet".to_owned();
    };
    let Some(p_pos) = entity_world_pos_raw(image, player) else {
        return "could not read player position".to_owned();
    };

    // Never call `guid_of` inside the ped pool loop (avoids exhausting the
    // `fwScriptGuid` pool at `0x098F84A0`).
    let mut best: Option<(f32, usize)> = None;
    for ped in live_pool_items(image, POOL_RVA) {
        if ped == player {
            continue;
        }
        let Some(pos) = entity_world_pos_raw(image, ped) else {
            continue;
        };
        let d = ((pos[0] - p_pos[0]).powi(2)
            + (pos[1] - p_pos[1]).powi(2)
            + (pos[2] - p_pos[2]).powi(2))
        .sqrt();
        if d.is_finite() && d > 0.5 && best.map(|(bd, _)| d < bd).unwrap_or(true) {
            best = Some((d, ped));
        }
    }

    let Some((dist, target)) = best else {
        return "no nearby NPC ped found".to_owned();
    };
    // Take control through the game's own switch (`CHANGE_PLAYER_PED`); the old
    // model-swap route never moved the camera, which is why it looked dead.
    let Some(old_ref) = crate::pedpool::player_ped_ref(image) else {
        return "the player ped has no script GUID".to_owned();
    };
    let Some(target_ref) = crate::pedpool::guid_of(image, target) else {
        return "the nearest ped has no script GUID".to_owned();
    };
    if let Ok(mut slot) = ORIGINAL_PLAYER_REF.lock()
        && slot.is_none()
    {
        *slot = Some(old_ref);
    }
    if !crate::pedpool::change_player_ped_to(image, target) {
        return format!("the game refused the switch to the ped {dist:.0} m away");
    }
    if crate::pedpool::player_ped_ref(image) != Some(target_ref) {
        return "switch returned, but the player ped did not change".to_owned();
    }
    park_ped(image, old_ref);
    let msg = format!("Now controlling the ped {dist:.0} m away (was {old_ref:X?})");
    crate::scan::log(&format!("wardrobe: {msg}"));
    notify(msg.clone());
    msg
}

fn handle_restore_original_model(image: usize) -> String {
    // If control was handed to a brought-in character, give it back first.
    let original = ORIGINAL_PLAYER_REF.lock().ok().and_then(|slot| *slot);
    if let Some(original) = original {
        let ptr = resolve_ref(image, original);
        if ptr != 0 {
            unpark(original);
            crate::pedpool::set_player_ped(image, ptr);
            if let Ok(mut slot) = ORIGINAL_PLAYER_REF.lock() {
                *slot = None;
            }
            let msg = format!(
                "restored the original character (model {:X?})",
                player_model_key(image)
            );
            crate::scan::log(&format!("wardrobe: {msg}"));
            menu::set_readout("wardrobe.status", msg.clone());
            notify(msg.clone());
            return msg;
        }
    }
    let orig = state().lock().ok().and_then(|st| {
        st.original_model_key
            .map(|key| (key, st.original_model_hash))
    });
    let Some((key, hash)) = orig else {
        return "original model was not changed yet".to_owned();
    };
    begin_model_swap(image, "original player model".to_owned(), key, hash)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn character_catalog_matches_labels_and_has_story_leads() {
        assert_eq!(CHARACTERS.len(), CHARACTER_LABELS.len());
        assert_eq!(
            character_by_label("Jason").map(|c| c.perschar_hash),
            Some(0x072B_3FF4)
        );
        assert_eq!(
            character_by_label("Lucia").map(|c| c.perschar_hash),
            Some(0xD058_819F)
        );
        assert!(character_by_label("Unknown").is_none());
    }

    #[test]
    fn step_index_wraps_in_both_directions() {
        assert_eq!(step_index(0, 0, 1), 0);
        assert_eq!(step_index(0, 5, 1), 1);
        assert_eq!(step_index(4, 5, 1), 0);
        assert_eq!(step_index(0, 5, -1), 4);
        assert_eq!(step_index(2, 5, 0), 2);
    }

    #[test]
    fn body_part_categories_are_protected_from_stripping() {
        assert!(is_protected_body_category(joaat("heads")));
        assert!(is_protected_body_category(joaat("bodies_upper")));
        assert!(is_protected_body_category(joaat("bodies_lower")));
        assert!(is_protected_body_category(joaat("hair")));
        assert!(!is_protected_body_category(joaat("shirts_full")));
        assert!(!is_protected_body_category(joaat("pants")));
    }
}
