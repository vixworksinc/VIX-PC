//! Weapons page for the game (Xbox build `1794606036`).
//!
//! The game has no `GIVE_WEAPON_TO_PED`. A weapon is an inventory item, and the
//! game itself hands the player a whole loadout with the synchronous
//! `_GIVE_WEAPON_COLLECTION_TO_PED(ped, collection, 0x066532DD "LoadOut")`
//! native (confirmed in game with the reference trainer). Ammo is managed with
//! the ped weapon natives. Everything here runs strictly on the idle game
//! script thread via [`script_thread_tick`]; the present thread only reads the
//! menu and queues a request.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::menu::{self, Entry, Page};
use crate::pedpool::{guid_of, invoke_slots, notify, player_ped, player_ped_ref};

// ---------------------------------------------------------------------------
// Verified build 1794606036 RVAs (native table)
// ---------------------------------------------------------------------------

/// `_GIVE_WEAPON_COLLECTION_TO_PED(ped, collectionHash, reasonHash)` -> void.
const GIVE_WEAPON_COLLECTION_RVA: usize = 0x4A8_7EA0;
/// `SET_PED_INFINITE_AMMO_CLIP(ped, bool)` -> void.
const SET_INFINITE_CLIP_RVA: usize = 0x4A9_0C30;
/// `SET_CURRENT_PED_WEAPON(ped, hash, equip, attach, p4, p5, p6)`.
const SET_CURRENT_WEAPON_RVA: usize = 0x4A8_ECA0;
/// `_REFILL_AMMO_IN_CURRENT_PED_WEAPON(ped)` -> bool.
const REFILL_AMMO_RVA: usize = 0x4A8_CA20;
/// `GET_BEST_PED_WEAPON(ped, bool, bool)` -> uint.
const GET_BEST_PED_WEAPON_RVA: usize = 0x4A8_21A0;
/// `GET_MAX_AMMO_IN_CLIP(ped, weaponHash)` -> int.
const GET_MAX_AMMO_IN_CLIP_RVA: usize = 0x4A8_4280;
/// `SET_AMMO_IN_CLIP(ped, weaponHash, ammo)` -> bool.
const SET_AMMO_IN_CLIP_RVA: usize = 0x4A8_E1C0;
/// `_REMOVE_ALL_PED_AMMO(ped)` -> void.
const REMOVE_ALL_AMMO_RVA: usize = 0x4A8_CD80;
/// `HAS_PED_GOT_WEAPON(ped, weaponHash, p2, onlyCheckPlayerInventory)` -> bool.
const HAS_PED_GOT_WEAPON_RVA: usize = 0x4A8_81D0;
// The rest of FurrVI's weapon page (`weapon.drop`, `weapon.hide`,
// `weapon.keepdrop`), same calls its trainer sends.
const MAKE_PED_DROP_WEAPON_RVA: usize = 0x4A8_BCE0;
const HIDE_PED_WEAPONS_RVA: usize = 0x4A8_85A0;
const SET_PED_DROPS_WEAPONS_WHEN_DEAD_RVA: usize = 0x4A9_0D10;
/// `GET_CURRENT_PED_WEAPON_ENTITY_INDEX(ped, attachPoint)` -> entity ref.
const CURRENT_WEAPON_ENTITY_RVA: usize = 0x4A8_2850;

/// Weapon hashes the shipped scripts pass (the trainer's 46-item read-back
/// list). A collection replaces the ped's loadout, so we count these after
/// each candidate to see which collection actually handed weapons over.
const KNOWN_WEAPONS: &[u32] = &[
    0x5595_784F, 0x5875_B5DC, 0x9C77_67FE, 0x9F8B_DBF9, 0x9B87_7501, 0x298D_4E30,
    0xEBA4_BBDE, 0xD17E_2826, 0x74FB_F8D2, 0x0555_971D, 0xF238_661C, 0x5AAE_9333,
    0x13A8_DC79, 0x25EA_E03C, 0x59AF_43D5, 0xF591_E1D5, 0x0208_AC5F, 0x1D1E_ABBB,
    0x2B14_D923, 0x6D3C_24F6, 0xD39B_ACD9, 0xE957_8D10, 0x241C_85A2, 0x517A_B3F0,
    0x25DC_BACC, 0x5DD5_E66D, 0xA0F6_D6A7, 0x362C_337E, 0x6EE1_85AC, 0xA120_AF7B,
    0xA602_3444, 0xF6F0_83A9, 0x163B_0DF6, 0x29E4_8687, 0x2F82_4957, 0x4E58_5B87,
    0x6B99_2EEE, 0x85E4_1350, 0xCECD_88AB, 0x1F1A_340C, 0x817F_229B, 0x42A2_194A,
    0x6AF5_3031, 0x82AC_E2D4, 0xC24E_18BF, 0xF2FB_85F4,
];

/// Collections to try for the full-loadout button. The first is the game's
/// generic default, which is *not* the big one; the rest are the collections
/// the shipped scripts use most after it.
const SCAN_ORDER: &[usize] = &[0, 1, 2, 3, 4, 5];

/// The reason hash every shipped script passes when it hands over a loadout
/// (`"LoadOut"`, 610 call sites in the scripts).
const LOADOUT_REASON: u64 = 0x0665_32DD;

// ---------------------------------------------------------------------------
// Loadout catalog (collection hashes seen in the shipped scripts)
// ---------------------------------------------------------------------------

pub struct Collection {
    pub label: &'static str,
    hash: u32,
}

pub const COLLECTIONS: &[Collection] = &[
    Collection {
        label: "Full loadout",
        hash: 0x0665_32DD,
    },
    Collection {
        label: "All weapons (32)",
        hash: 0x8DB3_5C42,
    },
    Collection {
        label: "All weapons (25)",
        hash: 0xADBC_0C67,
    },
    Collection {
        label: "Melee",
        hash: 0x3B8F_078A,
    },
    Collection {
        label: "Fists or knife",
        hash: 0x9D55_58E1,
    },
    Collection {
        label: "Default",
        hash: 0xE4DF_46D5,
    },
];

pub const COLLECTION_LABELS: &[&str] = &[
    "Full loadout",
    "All weapons (32)",
    "All weapons (25)",
    "Melee",
    "Fists or knife",
    "Default",
];

// ---------------------------------------------------------------------------
// Menu installation & present-thread polling
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
enum Request {
    GiveSelected,
    GiveFull,
    GiveItems,
    Refill,
    FillClip,
    RemoveAmmo,
    DropWeapon,
    HideWeapons(bool),
    KeepWeapons(bool),
    TryNext,
    KeepThis,
    GiveSet,
    ClearSet,
}

/// Last state of the two switches, so a change is what sends the call.
static LAST_HIDE: AtomicBool = AtomicBool::new(false);
static LAST_KEEP: AtomicBool = AtomicBool::new(false);

static PENDING_FLAG: AtomicBool = AtomicBool::new(false);
static PENDING: Mutex<Option<Request>> = Mutex::new(None);
/// Whether the menu's infinite-clip switch is on, mirrored for the script
/// thread (reading the menu lock from the script thread is unnecessary).
static INFINITE_WANTED: AtomicBool = AtomicBool::new(false);
static LAST_INFINITE: OnceLock<Mutex<Option<(bool, Instant)>>> = OnceLock::new();

struct CollectionScan {
    /// Index into [`SCAN_ORDER`] to apply next.
    next: usize,
    next_at: Instant,
    best: Option<(usize, u32)>,
}

static SCAN: Mutex<Option<CollectionScan>> = Mutex::new(None);

/// A pending read-back after the trainer-style item grants.
static ITEM_CHECK: Mutex<Option<(Instant, Vec<u32>)>> = Mutex::new(None);
/// The gun put in the player's hands after a give (the rifle, else the shotgun): never
/// a melee weapon, which the game would not let go of.
static EQUIP_AFTER: Mutex<Option<u32>> = Mutex::new(None);
/// How long the engine needs before a handed-over loadout is readable.
const SCAN_STEP: Duration = Duration::from_millis(3500);

/// Registers the Weapons page on the in-game menu.
pub fn install(menu: &mut menu::Menu) {
    menu.add_page(
        Page::new("Weapons")
            .with(Entry::Readout("weapons.status"))
            .with(Entry::Choice("weapons.collection"))
            .with(Entry::Action("weapons.give.collection"))
            .with(Entry::Action("weapons.give.set"))
            .with(Entry::Action("weapons.try.next"))
            .with(Entry::Action("weapons.keep.this"))
            .with(Entry::Action("weapons.clear.set"))
            .with(Entry::Action("weapons.give.full"))
            .with(Entry::Toggle("weapons.infinite.clip"))
            .with(Entry::Action("weapons.refill"))
            .with(Entry::Action("weapons.fillclip"))
            .with(Entry::Action("weapons.removeammo"))
            .with(Entry::Action("weapons.drop"))
            .with(Entry::Toggle("weapons.hide"))
            .with(Entry::Toggle("weapons.keepdrop"))
            .with(Entry::Note(
                "loadouts replace carried weapons; ammo options act on the current weapon",
            )),
    );
    menu.set_options("weapons.collection", COLLECTION_LABELS);
    menu.set_readout(
        "weapons.status",
        "pick a loadout, or press Give full to test them all".to_owned(),
    );
}

/// Reads menu actions on the present thread and queues them for the script VM.
pub fn tick() {
    if autotest() {
        menu::set_readout("weapons.status", "autotest: giving full loadout".to_owned());
        queue(Request::GiveFull);
    }
    if grant_test() {
        let image = crate::scan::image_base();
        grant_all_weapons(image);
    }
    if item_test() {
        menu::set_readout("weapons.status", "autotest: giving items".to_owned());
        queue(Request::GiveItems);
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
        INFINITE_WANTED.store(menu.toggle("weapons.infinite.clip"), Ordering::Release);
        if menu.take_action("weapons.give.full") {
            // The game's item path, one weapon at a time: it hands the story character
            // the guns (6 -> 22 owned when found). The loadouts gave it 1 to 4.
            req = Some(Request::GiveItems);
        } else if menu.take_action("weapons.give.collection") {
            // The whole-arsenal loadouts go the item path too: given as a collection they
            // reported done and the player got nothing (2026-12-04).
            req = Some(if gives_everything(menu.choice("weapons.collection")) {
                Request::GiveItems
            } else {
                Request::GiveSelected
            });
        } else if menu.take_action("weapons.refill") {
            req = Some(Request::Refill);
        } else if menu.take_action("weapons.fillclip") {
            req = Some(Request::FillClip);
        } else if menu.take_action("weapons.removeammo") {
            req = Some(Request::RemoveAmmo);
        } else if menu.take_action("weapons.drop") {
            req = Some(Request::DropWeapon);
        } else if menu.take_action("weapons.try.next") {
            req = Some(Request::TryNext);
        } else if menu.take_action("weapons.keep.this") {
            req = Some(Request::KeepThis);
        } else if menu.take_action("weapons.give.set") {
            req = Some(Request::GiveSet);
        } else if menu.take_action("weapons.clear.set") {
            req = Some(Request::ClearSet);
        }
        let hide = menu.toggle("weapons.hide");
        if hide != LAST_HIDE.swap(hide, Ordering::AcqRel) {
            req = Some(Request::HideWeapons(hide));
        }
        let keep = menu.toggle("weapons.keepdrop");
        if keep != LAST_KEEP.swap(keep, Ordering::AcqRel) {
            req = Some(Request::KeepWeapons(keep));
        }
    }

    if let Some(request) = req {
        menu::set_readout("weapons.status", "queued for script thread...".to_owned());
        queue(request);
    }
}

/// The loadouts meant as "every weapon", which the item path gives for real.
fn gives_everything(choice: Option<&str>) -> bool {
    matches!(choice, Some("Full loadout" | "All weapons (32)" | "All weapons (25)"))
}

fn queue(request: Request) {
    if let Ok(mut slot) = PENDING.lock() {
        *slot = Some(request);
        PENDING_FLAG.store(true, Ordering::Release);
    }
}

/// `VICTORY_WEAPONS_TEST=<seconds>`: one unattended give-full, used to test the
/// script-VM route without a keyboard.
fn grant_test() -> bool {
    static DONE: AtomicBool = AtomicBool::new(false);
    static FIRST: OnceLock<Instant> = OnceLock::new();
    if DONE.load(Ordering::Relaxed) {
        return false;
    }
    let Some(secs) = std::env::var("VICTORY_WEAPON_GRANT_TEST")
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

/// `VICTORY_WEAPON_ITEM_TEST=<seconds>`: grant weapons through the trainer's
/// async `VI_GIVE_ITEM_TO_PED_ASYNC` item path, then read ownership back.
fn item_test() -> bool {
    static DONE: AtomicBool = AtomicBool::new(false);
    static FIRST: OnceLock<Instant> = OnceLock::new();
    if DONE.load(Ordering::Relaxed) {
        return false;
    }
    let Some(secs) = std::env::var("VICTORY_WEAPON_ITEM_TEST")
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
    crate::scan::log(&format!("weapons: item autotest at {secs} s"));
    true
}

/// Equips every listed weapon once. `SET_CURRENT_PED_WEAPON` is the trainer's
/// working "equip" native; if it grants on a ped that does not own the weapon,
/// this is a complete loadout without the collection native.
fn grant_all_weapons(image: usize) {
    let Some(guid) = inventory_ped_ref(image) else {
        crate::scan::log("weapons: grant test has no ped");
        return;
    };
    let before = present_weapon_hashes(image);
    let mut granted = 0usize;
    for &weapon in KNOWN_WEAPONS {
        let mut args = [
            guid[0],
            guid[1],
            u64::from(weapon),
            1,
            0,
            0,
            0,
            4,
        ];
        invoke_slots(image, SET_CURRENT_WEAPON_RVA, &mut args, 0);
        if (invoke_slots(
            image,
            HAS_PED_GOT_WEAPON_RVA,
            &mut [guid[0], guid[1], u64::from(weapon), 0],
            1,
        )[0]
            & 0xFF)
            != 0
        {
            granted += 1;
        }
    }
    let after = present_weapon_hashes(image);
    crate::scan::log(&format!(
        "weapons: grant test {} -> {} weapons ({} of {} equipped) [{}]",
        before.len(),
        after.len(),
        granted,
        KNOWN_WEAPONS.len(),
        weapon_list(&after)
    ));
}

fn autotest() -> bool {
    static DONE: AtomicBool = AtomicBool::new(false);
    static FIRST: OnceLock<Instant> = OnceLock::new();
    if DONE.load(Ordering::Relaxed) {
        return false;
    }
    let Some(secs) = std::env::var("VICTORY_WEAPONS_TEST")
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
    crate::scan::log(&format!("weapons: autotest give full at {secs} s"));
    true
}

// ---------------------------------------------------------------------------
// Script-thread execution (safe game thread only)
// ---------------------------------------------------------------------------

/// Runs queued weapon actions and the infinite-clip hold strictly on the
/// genuine idle game script thread (`scriptvm::maybe_tick`).
pub fn script_thread_tick(image: usize, thread: usize) {
    if image == 0 {
        return;
    }

    hold_infinite_clip(image);
    step_collection_scan(image, thread);
    step_item_check(image);
    step_my_set(image, thread);
    step_guard_ammo(image);

    if !PENDING_FLAG.swap(false, Ordering::AcqRel) {
        return;
    }
    let request = match PENDING.lock() {

        Ok(mut slot) => slot.take(),
        Err(_) => None,
    };
    let Some(request) = request else {
        return;
    };

    let msg = match request {
        Request::GiveSelected => give_selected(image, thread),
        Request::GiveFull => start_collection_scan(image, thread),
        Request::GiveItems => give_items(image, thread),
        Request::Refill => refill(image),
        Request::FillClip => fill_clip(image),
        Request::RemoveAmmo => remove_ammo(image),
        Request::DropWeapon => drop_weapon(image),
        Request::HideWeapons(on) => hide_weapons(image, on),
        Request::KeepWeapons(on) => keep_weapons(image, on),
        Request::TryNext => try_next_gun(image, thread),
        Request::KeepThis => keep_this_gun(),
        Request::GiveSet => give_my_set(image, thread),
        Request::ClearSet => {
            let _ = std::fs::remove_file(my_set_path());
            "your set is empty now".to_owned()
        }
    };
    menu::set_readout("weapons.status", msg.clone());
    notify(msg);
}

fn player_ref(image: usize) -> Result<[u64; 2], String> {
    crate::pedpool::player_ped_ref(image).ok_or_else(|| "no player ped".to_owned())
}

/// `weapon.drop`: `MAKE_PED_DROP_WEAPON(ped, true, 0, false, false)`.
fn drop_weapon(image: usize) -> String {
    let Ok(ped) = player_ref(image) else {
        return "no player ped".to_owned();
    };
    let mut args = [ped[0], ped[1], 1, 0, 0, 0];
    crate::natives::call_or(
        image,
        "MAKE_PED_DROP_WEAPON",
        MAKE_PED_DROP_WEAPON_RVA,
        &mut args,
        0,
    );
    "dropped the current weapon".to_owned()
}

/// `weapon.hide`: `_HIDE_PED_WEAPONS(ped, 2, on)`.
fn hide_weapons(image: usize, on: bool) -> String {
    let Ok(ped) = player_ref(image) else {
        return "no player ped".to_owned();
    };
    let mut args = [ped[0], ped[1], 2, u64::from(on)];
    crate::natives::call_or(
        image,
        "_HIDE_PED_WEAPONS",
        HIDE_PED_WEAPONS_RVA,
        &mut args,
        0,
    );
    if on { "weapons hidden".to_owned() } else { "weapons shown".to_owned() }
}

/// `weapon.keepdrop`: `SET_PED_DROPS_WEAPONS_WHEN_DEAD(ped, 0, !on)`.
fn keep_weapons(image: usize, on: bool) -> String {
    let Ok(ped) = player_ref(image) else {
        return "no player ped".to_owned();
    };
    let mut args = [ped[0], ped[1], 0, u64::from(!on)];
    crate::natives::call_or(
        image,
        "SET_PED_DROPS_WEAPONS_WHEN_DEAD",
        SET_PED_DROPS_WEAPONS_WHEN_DEAD_RVA,
        &mut args,
        0,
    );
    if on { "weapons kept when dead".to_owned() } else { "weapons drop when dead".to_owned() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collection_catalog_matches_labels_and_is_not_empty() {
        assert_eq!(COLLECTIONS.len(), COLLECTION_LABELS.len());
        assert!(COLLECTIONS.iter().all(|c| c.hash != 0));
        assert_eq!(COLLECTIONS[0].label, "Full loadout");
        assert_eq!(COLLECTIONS[0].hash, 0x0665_32DD);
    }

    #[test]
    fn the_full_loadout_scan_only_uses_known_collections() {
        assert!(!SCAN_ORDER.is_empty());
        assert!(SCAN_ORDER.iter().all(|&i| i < COLLECTIONS.len()));
        assert_eq!(SCAN_ORDER[0], 0);
        assert!(!KNOWN_WEAPONS.is_empty());
    }
}

fn player_guid(image: usize) -> Option<[u64; 2]> {
    let ped = player_ped(image)?;
    guid_of(image, ped)
}

/// Inventory natives get the game's own `PLAYER_PED_ID` reference first.
fn inventory_ped_ref(image: usize) -> Option<[u64; 2]> {
    player_ped_ref(image).or_else(|| player_guid(image))
}

/// Gives the Weapons page's selected loadout (the first one when none is picked) to a ped
/// that is not the player: an armed guard (`spawner.guards`). The same handler call as the
/// player's loadouts, with the spawned ped's reference.
/// The guard loadout: a pistol, an assault rifle and a shotgun, as the game itself files
/// them (pistol group 0x18D5FA97, rifle group 0x39D5C192, shotgun group 0x33431399 in the
/// give-weapons scan, 2026-12-06). The rifle is put in their hands.
const GUARD_PISTOL: u32 = 0x5875_B5DC;
const GUARD_RIFLE: u32 = 0x298D_4E30;
const GUARD_SHOTGUN: u32 = 0xF238_661C;
const GUARD_GUNS: [u32; 3] = [GUARD_PISTOL, GUARD_RIFLE, GUARD_SHOTGUN];

/// Armed people waiting for their ammunition and the rifle in hand (the items arrive a
/// frame or two after the give): each is seen to twice, 0.3 s and 1.5 s after.
static GUARD_AMMO: Mutex<Vec<([u64; 2], Instant, u8)>> = Mutex::new(Vec::new());

fn step_guard_ammo(image: usize) {
    let now = Instant::now();
    let mut list = GUARD_AMMO.lock().unwrap_or_else(|e| e.into_inner());
    for (guid, at, done) in list.iter_mut() {
        let due = *at + if *done == 0 { Duration::from_millis(300) } else { Duration::from_millis(1500) };
        if now >= due {
            fill_ammo(image, *guid, &GUARD_GUNS);
            equip(image, *guid, GUARD_RIFLE);
            *done += 1;
        }
    }
    list.retain(|g| g.2 < 2);
}

/// Arms a bodyguard (or, so neither side has the edge, a gang-war enemy, or a Soul Stone
/// guard): the pistol, assault rifle and shotgun at once through the game's item give, then
/// ammunition and the rifle in hand. Outside a script tick, the Weapons page's loadout instead.
pub(crate) fn arm_ped(image: usize, guid: [u64; 2]) -> String {
    let thread = crate::scriptvm::current_thread();
    if thread != 0 {
        let given = GUARD_GUNS
            .iter()
            .filter(|&&w| crate::scriptvm::give_item_to_ped(image, thread, guid, w, 1).is_ok())
            .count();
        if given > 0 {
            GUARD_AMMO
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push((guid, Instant::now(), 0));
            crate::scan::log(&format!(
                "weapons: guard {:016x}:{:016x} given {given} of 3 guns (pistol, rifle, shotgun)",
                guid[0], guid[1]
            ));
            return "a pistol, an assault rifle and a shotgun".to_owned();
        }
    }
    arm_with_collection(image, guid)
}

fn arm_with_collection(image: usize, guid: [u64; 2]) -> String {
    let picked = menu::global().choice("weapons.collection");
    let Some(entry) = picked
        .and_then(|label| COLLECTIONS.iter().find(|c| c.label == label))
        .or_else(|| COLLECTIONS.first())
    else {
        return "no loadout known".to_owned();
    };
    let mut args = [guid[0], guid[1], entry.hash as u64, LOADOUT_REASON];
    crate::natives::call_or(
        image,
        "_GIVE_WEAPON_COLLECTION_TO_PED",
        GIVE_WEAPON_COLLECTION_RVA,
        &mut args,
        0,
    );
    crate::scan::log(&format!(
        "weapons: guard {:016x}:{:016x} given '{}' (0x{:08X})",
        guid[0], guid[1], entry.label, entry.hash
    ));
    entry.label.to_owned()
}

/// The weapon the player carries (`GET_BEST_PED_WEAPON`), for natives that credit a weapon.
pub(crate) fn player_best_weapon(image: usize) -> Option<u32> {
    let guid = inventory_ped_ref(image)?;
    let mut args = [guid[0], guid[1], 0, 1];
    let weapon = invoke_slots(image, GET_BEST_PED_WEAPON_RVA, &mut args, 1)[0] as u32;
    (weapon != 0).then_some(weapon)
}

fn give_selected(image: usize, thread: usize) -> String {
    let Some(label) = menu::global().choice("weapons.collection") else {
        return "no loadout selected".to_owned();
    };
    let Some(entry) = COLLECTIONS.iter().find(|c| c.label == label) else {
        return "no loadout selected".to_owned();
    };
    give_collection(image, thread, entry.hash, entry.label)
}

fn give_collection(image: usize, thread: usize, collection: u32, label: &str) -> String {
    if !give_collection_now(image, thread, collection, label) {
        return "no player ped yet".to_owned();
    }
    format!("gave {label} — weapons arrive over a few seconds")
}

/// Sends one collection to the game through the script VM, falling back to a
/// direct handler call when the script wrapper is unavailable. Returns false
/// when there is no ped ref.
fn give_collection_now(image: usize, thread: usize, collection: u32, label: &str) -> bool {
    let Some(guid) = inventory_ped_ref(image) else {
        return false;
    };
    // The handler call always fires. The script wrapper is an extra path, not a
    // gate: when it failed, nothing reached the game and the page looked dead.
    if let Err(err) =
        crate::scriptvm::give_weapon_collection(image, thread, guid, collection, LOADOUT_REASON as u32)
    {
        crate::scan::log(&format!(
            "weapons: script wrapper for '{label}' failed: {err}; handler call still sent"
        ));
    }
    let mut args = [guid[0], guid[1], collection as u64, LOADOUT_REASON];
    crate::natives::call_or(
        image,
        "_GIVE_WEAPON_COLLECTION_TO_PED",
        GIVE_WEAPON_COLLECTION_RVA,
        &mut args,
        0,
    );
    crate::scan::log(&format!(
        "weapons: gave collection 0x{collection:08X} ({label}) to ped {:X?}",
        guid
    ));
    crate::scan::log(&format!(
        "weapons: collection '{label}' (0x{collection:08X}) on {:016x}:{:016x} via handler",
        guid[0], guid[1]
    ));
    true
}

/// Counts the shipped-script weapons the player currently carries.
fn carried_weapon_count(image: usize) -> u32 {
    present_weapon_hashes(image).len() as u32
}

fn present_weapon_hashes(image: usize) -> Vec<u32> {
    let Some(guid) = inventory_ped_ref(image) else {
        return Vec::new();
    };
    KNOWN_WEAPONS
        .iter()
        .copied()
        .filter(|&weapon| {
            let mut args = [guid[0], guid[1], u64::from(weapon), 0];
            (invoke_slots(image, HAS_PED_GOT_WEAPON_RVA, &mut args, 1)[0] & 0xFF) != 0
        })
        .collect()
}

/// Puts the best weapon a ped carries in its hands (`SET_CURRENT_PED_WEAPON`).
pub(crate) fn equip_best(image: usize, guid: [u64; 2]) {
    let mut best = [guid[0], guid[1], 0, 1];
    let weapon = invoke_slots(image, GET_BEST_PED_WEAPON_RVA, &mut best, 1)[0] as u32;
    if weapon != 0 {
        let mut args = [guid[0], guid[1], u64::from(weapon), 1, 0, 0, 0, 4];
        invoke_slots(image, SET_CURRENT_WEAPON_RVA, &mut args, 0);
    }
}
/// The weapons the player carries, from the shipped scripts' list (`KNOWN_WEAPONS`).
pub(crate) fn carried_weapons(image: usize) -> Vec<u32> {
    present_weapon_hashes(image)
}

fn weapon_list(hashes: &[u32]) -> String {
    hashes
        .iter()
        .map(|hash| format!("0x{hash:08X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// The default collection is not the full one. The reference trainer proves
/// collections work in game by applying each and counting the weapons that
/// follow, so do the same here and finish on the largest one found.
fn start_collection_scan(image: usize, thread: usize) -> String {
    if inventory_ped_ref(image).is_none() {
        return "no player ped yet".to_owned();
    }
    let first = SCAN_ORDER[0];
    give_collection_now(image, thread, COLLECTIONS[first].hash, COLLECTIONS[first].label);
    if let Ok(mut scan) = SCAN.lock() {
        *scan = Some(CollectionScan {
            next: 1,
            next_at: Instant::now() + SCAN_STEP,
            best: None,
        });
    }
    let msg = format!(
        "trying {} loadouts — first {}, give it a few seconds",
        SCAN_ORDER.len(),
        COLLECTIONS[first].label
    );
    crate::scan::log(&format!("weapons: {msg}"));
    msg
}

fn step_collection_scan(image: usize, thread: usize) {
    let mut scan = match SCAN.lock() {
        Ok(mut slot) => slot.take(),
        Err(_) => None,
    };
    let Some(mut scan) = scan.take() else {
        return;
    };
    if Instant::now() < scan.next_at {
        if let Ok(mut slot) = SCAN.lock() {
            *slot = Some(scan);
        }
        return;
    }

    // The collection applied at the previous step has had time to arrive.
    let prev = SCAN_ORDER[scan.next - 1];
    let present = present_weapon_hashes(image);
    let count = present.len() as u32;
    if scan.best.map(|(_, best)| count > best).unwrap_or(true) {
        scan.best = Some((prev, count));
    }
    crate::scan::log(&format!(
        "weapons: collection '{}' -> {count} known weapons [{}]",
        COLLECTIONS[prev].label,
        weapon_list(&present)
    ));

    if scan.next < SCAN_ORDER.len() {
        let idx = SCAN_ORDER[scan.next];
        let entry = &COLLECTIONS[idx];
        give_collection_now(image, thread, entry.hash, entry.label);
        scan.next += 1;
        scan.next_at = Instant::now() + SCAN_STEP;
        let msg = format!(
            "trying {} ({}/{}) — {count} weapons on the last try",
            entry.label,
            scan.next,
            SCAN_ORDER.len()
        );
        menu::set_readout("weapons.status", msg.clone());
        if let Ok(mut slot) = SCAN.lock() {
            *slot = Some(scan);
        }
        return;
    }

    let present = present_weapon_hashes(image);
    crate::scan::log(&format!(
        "weapons: after the scan the ped has {} known weapons [{}]",
        present.len(),
        weapon_list(&present)
    ));
    let (best_idx, best_count) = scan.best.unwrap_or((SCAN_ORDER[0], 0));
    let best = &COLLECTIONS[best_idx];
    give_collection_now(image, thread, best.hash, best.label);
    let msg = if best_count > 0 {
        format!(
            "gave {} — {best_count} known weapons carried (loadout settles now)",
            best.label
        )
    } else {
        format!(
            "no known weapon appeared — engine kept the old loadout (try Give selected)"
        )
    };
    crate::scan::log(&format!("weapons: scan done, best '{}' with {best_count}", best.label));
    menu::set_readout("weapons.status", msg.clone());
    notify(msg);
}

/// Hands every known weapon over through the game's own async item native,
/// exactly as the reference trainer's `GiveItem` does: a 48-byte item block
/// (item hash, count + -1, reason 0xE4DF46D5, flag) followed by the Task type
/// token, all shoved through the `native` module's script wrapper.
fn give_items(image: usize, thread: usize) -> String {
    let Some(guid) = player_guid(image) else {
        return "no player ped yet".to_owned();
    };
    let before = present_weapon_hashes(image);
    let (wanted, summary, equip) = match pick_loadout(image) {
        Ok(pick) => pick,
        Err(why) => return why,
    };
    if let Ok(mut slot) = EQUIP_AFTER.lock() {
        *slot = equip;
    }
    // The async item native through the script-VM wrapper: this is the form
    // that actually granted weapons (6 -> 22 owned). The inventory transaction
    // route did not.
    let mut queued = 0usize;
    let mut last_err = String::new();
    for &weapon in &wanted {
        match crate::scriptvm::give_item_to_ped(image, thread, guid, weapon, 1) {
            Ok(_) => queued += 1,
            Err(err) => {
                last_err = err;
                break;
            }
        }
    }
    crate::scan::log(&format!(
        "weapons: item give queued {queued} of {} tasks ({summary}){}",
        wanted.len(),
        if last_err.is_empty() {
            String::new()
        } else {
            format!(" (last error: {last_err})")
        }
    ));
    if let Ok(mut slot) = ITEM_CHECK.lock() {
        *slot = Some((Instant::now() + Duration::from_secs(5), before));
    }
    format!("giving {summary} — in your hands in 5 s")
}

fn joaat(name: &str) -> u32 {
    let mut h = 0u32;
    for c in name.bytes() {
        h = h.wrapping_add(u32::from(c.to_ascii_lowercase()));
        h = h.wrapping_add(h << 10);
        h ^= h >> 6;
    }
    h = h.wrapping_add(h << 3);
    h ^= h >> 11;
    h.wrapping_add(h << 15)
}

/// The weapons the give button hands over, asked of the game itself weapon by weapon
/// (`IS_WEAPON_PISTOL`, `IS_WEAPON_SHOTGUN`, ... and the weapon's group): every pistol
/// and revolver, one shotgun, one assault rifle, one SMG and every explosive. No melee
/// weapon, no sniper, no tool. Also the gun to hold afterwards (the rifle, else the
/// shotgun, else a pistol). Every weapon's answers are logged once, so a wrong pick shows.
fn pick_loadout(image: usize) -> Result<(Vec<u32>, String, Option<u32>), String> {
    use crate::natives::is_bound;
    for name in ["IS_WEAPON_PISTOL", "IS_WEAPON_SHOTGUN", "IS_WEAPON_MELEE_WEAPON", "_IS_WEAPON_THROWABLE"] {
        if !is_bound(name) {
            return Err(format!("give weapons: {name} was not found in this build, so nothing was given"));
        }
    }
    // Some of these checks fault on some of the items in the list (the shotgun check took
    // the game down, 2026-12-06): each is asked through the guarded call, and a fault counts
    // as "no" for that weapon.
    let faults = std::cell::RefCell::new(Vec::<String>::new());
    let ask = |name: &str, weapon: u32| -> Option<u64> {
        if !is_bound(name) {
            return None;
        }
        match crate::natives::call_guarded(image, name, &mut [u64::from(weapon)], 1) {
            Ok(r) => r.map(|r| r[0]),
            Err(()) => {
                faults.borrow_mut().push(format!("{name}({weapon:08X})"));
                None
            }
        }
    };
    let is = |name: &str, weapon: u32| -> bool {
        ask(name, weapon).is_some_and(|r| r & 0xFF != 0)
    };
    let group_of = |weapon: u32| -> u32 { ask("GET_WEAPONTYPE_GROUP", weapon).map_or(0, |r| r as u32) };
    let (g_smg, g_rifle, g_heavy, g_thrown, g_shotgun) =
        (joaat("GROUP_SMG"), joaat("GROUP_RIFLE"), joaat("GROUP_HEAVY"), joaat("GROUP_THROWN"), joaat("GROUP_SHOTGUN"));
    let mut pistols = Vec::new();
    let mut shotguns = Vec::new();
    let mut rifles: Vec<(bool, u32)> = Vec::new();
    let mut smgs: Vec<(bool, u32)> = Vec::new();
    let mut explosives = Vec::new();
    let mut seen = Vec::new();
    for &w in KNOWN_WEAPONS {
        if is_bound("IS_WEAPON_VALID") && !is("IS_WEAPON_VALID", w) {
            seen.push(format!("{w:08X}:invalid"));
            continue;
        }
        let group = group_of(w);
        let kind = if is("IS_WEAPON_MELEE_WEAPON", w) || is("_IS_WEAPON_KIT", w) || is("_IS_WEAPON_BINOCULARS", w) {
            "skip"
        } else if is("_IS_WEAPON_THROWABLE", w) || group == g_heavy || group == g_thrown {
            explosives.push(w);
            "explosive"
        } else if is("IS_WEAPON_PISTOL", w) || is("IS_WEAPON_REVOLVER", w) {
            pistols.push(w);
            "pistol"
        } else if group == g_shotgun || is("IS_WEAPON_SHOTGUN", w) {
            shotguns.push(w);
            "shotgun"
        } else if is("_IS_WEAPON_SNIPER", w) || is("IS_WEAPON_REPEATER", w) {
            "skip"
        } else if group == g_rifle || is("IS_WEAPON_RIFLE", w) {
            rifles.push((group == g_rifle, w));
            "rifle"
        } else if group == g_smg || is("IS_WEAPON_A_GUN", w) {
            smgs.push((group == g_smg, w));
            "smg"
        } else {
            "skip"
        };
        seen.push(format!("{w:08X}:{kind}:g{group:08X}"));
    }
    crate::scan::log(&format!("weapons: kinds [{}]; faulted (counted as no): [{}]", seen.join(" "), faults.borrow().join(" ")));
    // The one rifle and SMG: one the game files under that group first.
    let best = |list: &[(bool, u32)]| list.iter().find(|c| c.0).or(list.first()).map(|c| c.1);
    let rifle = best(&rifles);
    let smg = best(&smgs);
    let shotgun = shotguns.first().copied();
    let mut wanted: Vec<u32> = Vec::new();
    wanted.extend(shotgun);
    wanted.extend(pistols.iter().copied());
    wanted.extend(rifle);
    wanted.extend(smg);
    wanted.extend(explosives.iter().copied());
    if wanted.is_empty() {
        return Err("give weapons: the game named none of its weapons a gun or an explosive".to_owned());
    }
    let summary = format!(
        "{} shotgun, {} pistols, {} rifle, {} SMG, {} explosives",
        usize::from(shotgun.is_some()),
        pistols.len(),
        usize::from(rifle.is_some()),
        usize::from(smg.is_some()),
        explosives.len()
    );
    Ok((wanted, summary, rifle.or(shotgun).or(smg).or(pistols.first().copied())))
}

fn step_item_check(image: usize) {
    let pending = match ITEM_CHECK.lock() {
        Ok(mut slot) => slot.take(),
        Err(_) => None,
    };
    let Some((due, before)) = pending else {
        return;
    };
    if Instant::now() < due {
        if let Ok(mut slot) = ITEM_CHECK.lock() {
            *slot = Some((due, before));
        }
        return;
    }
    let after = present_weapon_hashes(image);
    let new: Vec<u32> = after
        .iter()
        .copied()
        .filter(|weapon| !before.contains(weapon))
        .collect();
    crate::scan::log(&format!(
        "weapons: item check {} -> {} owned, new [{}]",
        before.len(),
        after.len(),
        weapon_list(&new)
    ));
    let Some(guid) = player_guid(image) else {
        return;
    };
    // Ammunition for every gun owned: each gun's ammo type set to 9999.
    if crate::natives::is_bound("GET_PED_AMMO_TYPE_FROM_WEAPON") && crate::natives::is_bound("SET_PED_AMMO_BY_TYPE") {
        let mut types: Vec<u64> = Vec::new();
        for &weapon in &after {
            let kind = crate::natives::call(image, "GET_PED_AMMO_TYPE_FROM_WEAPON", &mut [guid[0], guid[1], u64::from(weapon)], 1)
                .map(|r| r[0] & 0xFFFF_FFFF)
                .unwrap_or(0);
            if kind != 0 && !types.contains(&kind) {
                types.push(kind);
                crate::natives::call(image, "SET_PED_AMMO_BY_TYPE", &mut [guid[0], guid[1], kind, 9999, 0], 0);
            }
        }
        crate::scan::log(&format!("weapons: ammo set to 9999 for {} ammo types", types.len()));
    }
    // The gun picked at give time (never a melee weapon: one equipped this way could not
    // be dropped or put away).
    let equip = EQUIP_AFTER.lock().ok().and_then(|mut s| s.take()).filter(|w| after.contains(w));
    if let Some(weapon) = equip {
        let mut args = [guid[0], guid[1], u64::from(weapon), 1, 0, 0, 0, 4];
        invoke_slots(image, SET_CURRENT_WEAPON_RVA, &mut args, 0);
        let mut best = [guid[0], guid[1], 0, 1];
        let held = invoke_slots(image, GET_BEST_PED_WEAPON_RVA, &mut best, 1)[0] as u32;
        let mut held_args = [guid[0], guid[1], 0];
        let held_entity = invoke_slots(image, CURRENT_WEAPON_ENTITY_RVA, &mut held_args, 2);
        crate::scan::log(&format!(
            "weapons: equipped new item 0x{weapon:08X}; best weapon now 0x{held:08X}; held weapon entity {:016X}:{:016X}",
            held_entity[0], held_entity[1]
        ));
        let msg = format!(
            "{} weapons owned ({} new), holding 0x{weapon:08X}",
            after.len(),
            new.len()
        );
        menu::set_readout("weapons.status", msg.clone());
        notify(msg);
    } else {
        let msg = format!("weapons: {} owned ({} new)", after.len(), new.len());
        menu::set_readout("weapons.status", msg.clone());
        notify(msg);
    }
}

fn refill(image: usize) -> String {
    let Some(guid) = player_guid(image) else {
        return "no player ped yet".to_owned();
    };
    let mut args = [guid[0], guid[1]];
    let ok = (invoke_slots(image, REFILL_AMMO_RVA, &mut args, 1)[0] & 0xFF) != 0;
    if ok {
        "refilled the current weapon".to_owned()
    } else {
        "refill was refused — hold a weapon first".to_owned()
    }
}

fn fill_clip(image: usize) -> String {
    let Some(guid) = player_guid(image) else {
        return "no player ped yet".to_owned();
    };
    let mut best_args = [guid[0], guid[1], 0, 1];
    let weapon = invoke_slots(image, GET_BEST_PED_WEAPON_RVA, &mut best_args, 1)[0] as u32;
    if weapon == 0 {
        return "no weapon in hand to fill".to_owned();
    }
    let mut max_args = [guid[0], guid[1], weapon as u64];
    let max = invoke_slots(image, GET_MAX_AMMO_IN_CLIP_RVA, &mut max_args, 1)[0] as u32;
    if max == 0 {
        return "this weapon reports no clip size".to_owned();
    }
    let mut set_args = [guid[0], guid[1], weapon as u64, max as u64];
    let ok = (invoke_slots(image, SET_AMMO_IN_CLIP_RVA, &mut set_args, 1)[0] & 0xFF) != 0;
    if ok {
        format!("filled the clip to {max}")
    } else {
        "the clip fill was refused".to_owned()
    }
}

fn remove_ammo(image: usize) -> String {
    let Some(guid) = player_guid(image) else {
        return "no player ped yet".to_owned();
    };
    let mut args = [guid[0], guid[1]];
    invoke_slots(image, REMOVE_ALL_AMMO_RVA, &mut args, 0);
    "removed all carried ammo".to_owned()
}

fn hold_infinite_clip(image: usize) {
    let want = INFINITE_WANTED.load(Ordering::Acquire);
    let state = LAST_INFINITE.get_or_init(|| Mutex::new(None));
    let Ok(mut last) = state.lock() else {
        return;
    };
    let now = Instant::now();
    let due = match *last {
        Some((applied, at)) => applied != want || now.duration_since(at) >= Duration::from_millis(750),
        None => true,
    };
    if !due {
        return;
    }
    let Some(guid) = player_guid(image) else {
        return;
    };
    let mut args = [guid[0], guid[1], u64::from(want)];
    invoke_slots(image, SET_INFINITE_CLIP_RVA, &mut args, 0);
    *last = Some((want, now));
}

// ---------------------------------------------------------------------------
// My set: guns tried one at a time, the ones kept given on their own
// ---------------------------------------------------------------------------

/// The gun being tried (an index into `KNOWN_WEAPONS`, +1; 0: none yet).
static TRYING: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
/// A gun to put in the player's hands once it has arrived.
static EQUIP_AT: Mutex<Option<(Instant, u32)>> = Mutex::new(None);
/// The kept guns to hand over once the clearing loadout has settled.
static SET_AT: Mutex<Option<(Instant, Vec<u32>)>> = Mutex::new(None);
/// After the set arrived: its ammunition, and the first gun in hand.
static SET_AMMO_AT: Mutex<Option<(Instant, Vec<u32>)>> = Mutex::new(None);

fn my_set_path() -> std::path::PathBuf {
    menu::root_dir().join("my-guns.txt")
}

fn my_set() -> Vec<u32> {
    std::fs::read_to_string(my_set_path())
        .unwrap_or_default()
        .split_whitespace()
        .filter_map(|s| u32::from_str_radix(s.trim_start_matches("0x"), 16).ok())
        .collect()
}

fn equip(image: usize, guid: [u64; 2], weapon: u32) {
    let mut args = [guid[0], guid[1], u64::from(weapon), 1, 0, 0, 0, 4];
    invoke_slots(image, SET_CURRENT_WEAPON_RVA, &mut args, 0);
}

/// Each gun's ammunition type filled to 9999.
fn fill_ammo(image: usize, guid: [u64; 2], weapons: &[u32]) -> usize {
    if !crate::natives::is_bound("GET_PED_AMMO_TYPE_FROM_WEAPON") || !crate::natives::is_bound("SET_PED_AMMO_BY_TYPE") {
        return 0;
    }
    let mut types: Vec<u64> = Vec::new();
    for &weapon in weapons {
        let kind = crate::natives::call(image, "GET_PED_AMMO_TYPE_FROM_WEAPON", &mut [guid[0], guid[1], u64::from(weapon)], 1)
            .map(|r| r[0] & 0xFFFF_FFFF)
            .unwrap_or(0);
        if kind != 0 && !types.contains(&kind) {
            types.push(kind);
            crate::natives::call(image, "SET_PED_AMMO_BY_TYPE", &mut [guid[0], guid[1], kind, 9999, 0], 0);
        }
    }
    types.len()
}

/// Hands over the next known gun (the game's item path) and puts it in the player's hands
/// two seconds later, when it has arrived.
fn try_next_gun(image: usize, thread: usize) -> String {
    let Some(guid) = player_guid(image) else {
        return "no player ped yet".to_owned();
    };
    let at = TRYING.load(Ordering::Relaxed) % KNOWN_WEAPONS.len();
    TRYING.store(at + 1, Ordering::Relaxed);
    let weapon = KNOWN_WEAPONS[at];
    if let Err(err) = crate::scriptvm::give_item_to_ped(image, thread, guid, weapon, 1) {
        return format!("gun {} of {}: not given ({err})", at + 1, KNOWN_WEAPONS.len());
    }
    *EQUIP_AT.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now() + Duration::from_secs(2), weapon));
    let kept = if my_set().contains(&weapon) { " (in your set)" } else { "" };
    format!("gun {} of {} (0x{weapon:08X}){kept}: in your hands in a moment", at + 1, KNOWN_WEAPONS.len())
}

fn keep_this_gun() -> String {
    let at = TRYING.load(Ordering::Relaxed);
    if at == 0 {
        return "try a gun first (Try next gun)".to_owned();
    }
    let weapon = KNOWN_WEAPONS[(at - 1) % KNOWN_WEAPONS.len()];
    let mut set = my_set();
    if !set.contains(&weapon) {
        set.push(weapon);
    }
    let text = set.iter().map(|w| format!("{w:08X}")).collect::<Vec<_>>().join(" ");
    let _ = std::fs::write(my_set_path(), text);
    format!("kept gun {at}: {} guns in your set", set.len())
}

/// Clears the player's guns (the near-empty "Fists or knife" loadout replaces them), then,
/// once that has settled, hands over only the kept guns, then their ammunition.
fn give_my_set(image: usize, thread: usize) -> String {
    let set = my_set();
    if set.is_empty() {
        return "your set is empty: Try next gun, then Keep this gun".to_owned();
    }
    let clear = COLLECTIONS.iter().find(|c| c.label == "Fists or knife").map_or(0x9D55_58E1, |c| c.hash);
    if !give_collection_now(image, thread, clear, "Fists or knife") {
        return "no player ped yet".to_owned();
    }
    *SET_AT.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now() + SCAN_STEP, set.clone()));
    format!("clearing your guns, then giving your {} ...", set.len())
}

fn step_my_set(image: usize, thread: usize) {
    let now = Instant::now();
    let due = |slot: &Mutex<Option<(Instant, Vec<u32>)>>| {
        let mut s = slot.lock().unwrap_or_else(|e| e.into_inner());
        if s.as_ref().is_some_and(|(at, _)| now >= *at) { s.take().map(|(_, v)| v) } else { None }
    };
    if let Some((at, weapon)) = *EQUIP_AT.lock().unwrap_or_else(|e| e.into_inner())
        && now >= at
    {
        *EQUIP_AT.lock().unwrap_or_else(|e| e.into_inner()) = None;
        if let Some(guid) = player_guid(image) {
            fill_ammo(image, guid, &[weapon]);
            equip(image, guid, weapon);
        }
    }
    if let Some(set) = due(&SET_AT) {
        let Some(guid) = player_guid(image) else { return };
        let mut given = 0;
        for &weapon in &set {
            if crate::scriptvm::give_item_to_ped(image, thread, guid, weapon, 1).is_ok() {
                given += 1;
            }
        }
        crate::scan::log(&format!("weapons: my set, {given} of {} guns given", set.len()));
        *SET_AMMO_AT.lock().unwrap_or_else(|e| e.into_inner()) = Some((now + Duration::from_secs(3), set));
    }
    if let Some(set) = due(&SET_AMMO_AT) {
        let Some(guid) = player_guid(image) else { return };
        let types = fill_ammo(image, guid, &set);
        if let Some(&first) = set.first() {
            equip(image, guid, first);
        }
        let owned = present_weapon_hashes(image).len();
        let msg = format!("your set is in: {owned} guns carried, ammo for {types} kinds");
        crate::scan::log(&format!("weapons: {msg}"));
        menu::set_readout("weapons.status", msg.clone());
        notify(msg);
    }
}

/// Leaves a ped with fists (or a knife): the near-empty "Fists or knife" collection,
/// which replaces what it carries, then that in its hands. Used by zombie mode.
pub(crate) fn unarm(image: usize, guid: [u64; 2]) {
    let clear = COLLECTIONS.iter().find(|c| c.label == "Fists or knife").map_or(0x9D55_58E1, |c| c.hash);
    let mut args = [guid[0], guid[1], u64::from(clear), LOADOUT_REASON];
    crate::natives::call_or(image, "_GIVE_WEAPON_COLLECTION_TO_PED", GIVE_WEAPON_COLLECTION_RVA, &mut args, 0);
    equip_best(image, guid);
}
