//! Money page, using FurrVI's route: the player's money is the `currency_cash`
//! inventory item, not `SET_PED_MONEY` (that native is the cash a ped drops).
//!
//! The chain is copied from `viper-rt/src/engine.rs`:
//!   inventory(ped)  = INVENTORY_GET(entity_id(ped))            @ 0x50AB0D0
//!   item_count      = INV_ITEM_COUNT(inv + 0x190, hash)        @ 0x0D15860
//!   give_items      = INV_ADD_ITEMS_CHECKED(*(inv+0x198), ...) @ 0x11FC930
//! with the transaction id starting at the global INV_TXN_NONE and the pickup
//! reason `ITEM_ADD_REASON`. Every call is guarded: a failed guard reports and
//! changes nothing.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use crate::menu::{self, Entry, Page};
use crate::pedpool::{notify, player_ped_ref};

// Engine sites and layout, from viper-layout for build 1794606036.
const INVENTORY_GET_RVA: usize = 0x050A_B0D0;
const INV_ITEM_COUNT_RVA: usize = 0x00D1_5860;
const INV_ADD_ITEMS_CHECKED_RVA: usize = 0x011F_C930;
const INV_TXN_NONE_RVA: usize = 0x0AB3_CD80;
const ITEM_ADD_REASON: u32 = 0xBC94_03C8;
const ENTITY_ID_OFFSET: usize = 0x9C;
const INV_QUERY: usize = 0x190;

/// joaat("currency_cash").
const CASH_HASH: u32 = joaat("currency_cash");

const AMOUNTS: &[(&str, u64)] = &[
    ("$1,000", 1_000),
    ("$10,000", 10_000),
    ("$100,000", 100_000),
    ("$500,000", 500_000),
    ("$1,000,000", 1_000_000),
];

const LABELS: &[&str] = &[
    "$1,000",
    "$10,000",
    "$100,000",
    "$500,000",
    "$1,000,000",
];

#[derive(Debug, Clone, Copy)]
enum Request {
    Add(u64),
    Take(u64),
    Set(u64),
    Undo,
}

static PENDING_FLAG: AtomicBool = AtomicBool::new(false);
static PENDING: Mutex<Option<Request>> = Mutex::new(None);
static LAST_BEFORE: Mutex<Option<u32>> = Mutex::new(None);

pub fn install(menu: &mut menu::Menu) {
    menu.add_page(
        Page::new("Money")
            .with(Entry::Readout("money.status"))
            .with(Entry::Choice("money.amount"))
            .with(Entry::Action("money.add"))
            .with(Entry::Action("money.take"))
            .with(Entry::Action("money.set"))
            .with(Entry::Action("money.undo"))
            .with(Entry::Note(
                "wallet cash (currency_cash inventory item), read back after each change",
            )),
    );
    menu.set_options("money.amount", LABELS);
    menu.set_choice("money.amount", "$100,000");
    menu.set_readout("money.status", "wallet: read on first change".to_owned());
}

fn amount(menu: &menu::Menu) -> u64 {
    let label = menu.choice("money.amount").unwrap_or("$100,000");
    AMOUNTS
        .iter()
        .find(|(name, _)| *name == label)
        .map(|(_, value)| *value)
        .unwrap_or(100_000)
}

pub fn tick() {
    money_selftest();
    if !menu::visible() {
        return;
    }
    let mut req: Option<Request> = None;
    {
        let mut menu = menu::global();
        let value = amount(&menu);
        if menu.take_action("money.add") {
            req = Some(Request::Add(value));
        } else if menu.take_action("money.take") {
            req = Some(Request::Take(value));
        } else if menu.take_action("money.set") {
            req = Some(Request::Set(value));
        } else if menu.take_action("money.undo") {
            req = Some(Request::Undo);
        }
    }
    if let Some(request) = req {
        if let Ok(mut slot) = PENDING.lock() {
            *slot = Some(request);
            PENDING_FLAG.store(true, Ordering::Release);
        }
    }
}

pub fn script_thread_tick(image: usize) {
    if image == 0 || !PENDING_FLAG.swap(false, Ordering::AcqRel) {
        return;
    }
    let request = match PENDING.lock() {
        Ok(mut slot) => slot.take(),
        Err(_) => None,
    };
    let Some(request) = request else {
        return;
    };
    let Some(ped) = player_ped_ref(image) else {
        report("no player ped yet");
        return;
    };
    let Some(before) = balance(image, ped) else {
        report("wallet not readable here (inventory rejected the call)");
        return;
    };
    let target = match request {
        Request::Add(value) => before.saturating_add(value as u32),
        Request::Take(value) => before.saturating_sub(value as u32),
        Request::Set(value) => value as u32,
        Request::Undo => match LAST_BEFORE.lock().ok().and_then(|s| *s) {
            Some(value) => value,
            None => {
                report("nothing to undo yet");
                return;
            }
        },
    };
    if target == before {
        report(&format!("wallet already {before}"));
        return;
    }
    // Giving goes through the inventory's own add transaction. Taking needs the
    // remove transaction (`remove_item`); until that is wired this says so
    // instead of pretending.
    let msg = if target > before {
        let delta = target - before;
        if give(image, ped, delta) {
            if !matches!(request, Request::Undo)
                && let Ok(mut slot) = LAST_BEFORE.lock()
            {
                *slot = Some(before);
            }
            format!("wallet {before} -> asked {target}: +{delta} queued")
        } else {
            format!("wallet {before}: the inventory refused +{delta}")
        }
    } else {
        let delta = before - target;
        // FurrVI's `take_items`: the inventory's own remove request.
        if take(image, ped, delta) {
            if !matches!(request, Request::Undo)
                && let Ok(mut slot) = LAST_BEFORE.lock()
            {
                *slot = Some(before);
            }
            format!("wallet {before} -> asked {target}: -{delta} queued")
        } else {
            format!("wallet {before}: the inventory refused -{delta}")
        }
    };
    let after = balance(image, ped).unwrap_or(0);
    let msg = format!("{msg}; reads {after}");
    crate::scan::log(&format!("money: {msg}"));
    report(&msg);
}

/// `VICTORY_MONEY_TEST=1`: adds $1,000 25 s in and logs what the wallet reads
/// back, so the engine route can be checked without opening the menu.
fn money_selftest() {
    use std::sync::OnceLock;
    use std::time::{Duration, Instant};
    static DONE: OnceLock<bool> = OnceLock::new();
    static START: Mutex<Option<Instant>> = Mutex::new(None);
    if DONE.get().is_some() {
        return;
    }
    if std::env::var_os("VICTORY_MONEY_TEST").is_none() {
        let _ = DONE.set(true);
        return;
    }
    let Ok(mut start) = START.lock() else { return };
    let at = *start.get_or_insert_with(Instant::now);
    if at.elapsed() >= Duration::from_secs(25) {
        drop(start);
        if let Ok(mut slot) = PENDING.lock() {
            *slot = Some(Request::Add(1_000));
            PENDING_FLAG.store(true, Ordering::Release);
        }
        let _ = DONE.set(true);
    }
}

fn report(msg: &str) {
    menu::set_readout("money.status", msg.to_owned());
    notify(msg.to_owned());
    crate::scan::log(&format!("money: {msg}"));
}

fn rd_u32(at: usize) -> Option<u32> {
    let mut b = [0u8; 4];
    crate::player::read_raw(at, &mut b).then(|| u32::from_le_bytes(b))
}

fn rd_usize(at: usize) -> Option<usize> {
    let mut b = [0u8; 8];
    crate::player::read_raw(at, &mut b).then(|| usize::from_le_bytes(b))
}

/// FurrVI's `add_weapon_item`: the inventory's own weapon give request
/// (`INV_ADD_WEAPON(inv + 0x190, &txn, req, cb)`), the way a pickup adds one.
pub(crate) fn give_weapon(image: usize, ped: [u64; 2], hash: u32, ammo: u32) -> bool {
    const INV_ADD_WEAPON_RVA: usize = 0x02EE_4C60;
    const GIVE_REQ_SIZE: usize = 0x88;
    const GIVE_WEAPON_HASH: usize = 0x64;
    const GIVE_REASON: usize = 0x70;
    const GIVE_AMMO: usize = 0x74;
    const GIVE_SLOT_HINT: usize = 0x78;
    const REASON_PICKUP: u32 = 0xBC93_F7C8;
    const SLOT_NONE: u32 = 0xA121_2100;
    let Some(inv) = inventory_of(image, ped) else {
        return false;
    };
    let mut req = [0u8; GIVE_REQ_SIZE];
    req[GIVE_WEAPON_HASH..GIVE_WEAPON_HASH + 4].copy_from_slice(&hash.to_le_bytes());
    req[GIVE_REASON..GIVE_REASON + 4].copy_from_slice(&REASON_PICKUP.to_le_bytes());
    let ammo = (ammo.min(i32::MAX as u32) as i32).to_le_bytes();
    req[GIVE_AMMO..GIVE_AMMO + 4].copy_from_slice(&ammo);
    req[GIVE_SLOT_HINT..GIVE_SLOT_HINT + 4].copy_from_slice(&SLOT_NONE.to_le_bytes());
    let mut cb = [0u8; 0x70];
    let mut txn = 0u32;
    let add: unsafe extern "C" fn(usize, *mut u32, *const u8, *const u8) =
        unsafe { std::mem::transmute(image + INV_ADD_WEAPON_RVA) };
    unsafe { add(inv + INV_QUERY, &mut txn, req.as_ptr(), cb.as_ptr()) };
    txn != 0
}

/// `take_items(inv, currency_cash, count)`: FurrVI's `INV_REMOVE_ITEMS`
/// request, the same shape as the give.
fn take(image: usize, ped: [u64; 2], count: u32) -> bool {
    const INV_REMOVE_ITEMS_RVA: usize = 0x011F_C840;
    const ITEM_REMOVE_REASON: u32 = 0x3B8F_078A;
    if count == 0 {
        return false;
    }
    let Some(inv) = inventory_of(image, ped) else {
        return false;
    };
    let Some(none) = rd_u32(image + INV_TXN_NONE_RVA) else {
        return false;
    };
    let mut txn = none;
    let remove: unsafe extern "C" fn(usize, *mut u32, u32, i64, u32, i32) =
        unsafe { std::mem::transmute(image + INV_REMOVE_ITEMS_RVA) };
    unsafe {
        remove(
            inv + INV_QUERY,
            &mut txn,
            CASH_HASH,
            i64::from(count),
            ITEM_REMOVE_REASON,
            0,
        )
    };
    txn != none
}

/// `INVENTORY_GET(entity_id(ped))`, the ped's live inventory.
pub(crate) fn inventory_of(image: usize, ped: [u64; 2]) -> Option<usize> {
    let ped_ptr = crate::wardrobe::resolve_ref(image, ped);
    if ped_ptr == 0 {
        return None;
    }
    let id = rd_u32(ped_ptr.checked_add(ENTITY_ID_OFFSET)?)?;
    let get: unsafe extern "C" fn(u32) -> usize =
        unsafe { std::mem::transmute(image + INVENTORY_GET_RVA) };
    let inv = unsafe { get(id) };
    (inv != 0).then_some(inv)
}

/// `item_count(inv, currency_cash)`.
fn balance(image: usize, ped: [u64; 2]) -> Option<u32> {
    let inv = inventory_of(image, ped)?;
    let query = inv.checked_add(INV_QUERY)?;
    let count: unsafe extern "C" fn(usize, u32) -> i32 =
        unsafe { std::mem::transmute(image + INV_ITEM_COUNT_RVA) };
    let n = unsafe { count(query, CASH_HASH) };
    (n >= 0).then_some(n as u32)
}

/// `give_items(inv, currency_cash, count)`.
fn give(image: usize, ped: [u64; 2], count: u32) -> bool {
    let Some(inv) = inventory_of(image, ped) else {
        return false;
    };
    let Some(query2) = rd_usize(inv + INV_QUERY + 8) else {
        return false;
    };
    if query2 == 0 {
        return false;
    }
    let Some(none) = rd_u32(image + INV_TXN_NONE_RVA) else {
        return false;
    };
    let mut txn = none;
    let flag = 0u8;
    let add: unsafe extern "C" fn(usize, *mut u32, u32, i64, u32, *const u8) =
        unsafe { std::mem::transmute(image + INV_ADD_ITEMS_CHECKED_RVA) };
    unsafe { add(query2, &mut txn, CASH_HASH, i64::from(count), ITEM_ADD_REASON, &flag) };
    txn != none
}

/// The game's lowercase joaat, the hash space item names live in.
const fn joaat(text: &str) -> u32 {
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
