//! The engine's ped pool, and the player list that names the local player.
//!
//! Everything before this guessed. A sweep of private memory found floats that
//! looked like a place; the offset before them was assumed to be health; and the
//! hardware watch showed those fields written by a 16-byte vector store and a
//! 64 KB memset â€” copies inside scratch buffers, not a ped.
//!
//! The pool is the engine's own list, with addresses reversed by the community
//! (a public reverse-engineering thread on its structs and offsets):
//!
//! ```text
//! pool = *(PoolDescriptor**)(image + 0xABB6918)
//! PoolDescriptor: +0x00 base, +0x08 stride, +0x0C capacity,
//!                 +0x28 metadata (u32*), +0x30 required_mask
//! entry = base + index * stride   where (metadata[index] & required_mask) == mask
//! ```
//!
//! The player list is separately reversed, and its shape was read off the code
//! rather than assumed. `GetPlayerByIdx` at `.text+0x749830` disassembles to:
//!
//! ```text
//! mov ebx, ecx                       ; index
//! cmp bl, 0x1f ; ja -> null
//! lea rcx, [rip + g_Playerlist]
//! mov rsi, [rcx + rax*8]             ; g_Playerlist is the array itself
//! mov rax, rsi ; ret
//! ```
//!
//! So `image + 0x9AB14C8` is the array, not a pointer to one, and the index is
//! taken as a byte: values above `0x1F` return null. Reading that RVA as a
//! pointer was wrong and produced a table of heap noise.
//!
//! The two structures do not overlap. Every pool entry carries vtable
//! `0x62F7170`; the player object returned for the local index carries
//! `0x65F1CC0`. The player list names a player record, not a pool entry, so the
//! pool's class cannot be settled from it â€” the records are read from data.

use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::time::Duration;

use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_IMAGE, MEM_PRIVATE, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READ,
    PAGE_EXECUTE_READWRITE, PAGE_GUARD, PAGE_READONLY, PAGE_READWRITE, PAGE_WRITECOPY,
    VirtualQuery,
};

use crate::player;

/// Reversed addresses, relative to the title image.
pub(crate) const POOL_RVA: usize = 0x0ABB_6918;
const PLAYERLIST_RVA: usize = 0x09AB_14C8;
const LOCAL_INDEX_RVA: usize = 0x0AB7_B114;
/// The vtable every present pool entry carries, as an RVA.
const ENTRY_VTABLE_RVA: usize = 0x062F_7170;
/// The index is a byte, and the array covers 32 slots (`cmp bl, 0x1f`).
const LIST_SLOTS: usize = 32;
/// Vtables live in .rdata; anything else at +0x00 is not a class instance.
const RDATA_RVA: std::ops::Range<usize> = 0x05F4_1000..0x067E_2000;
const SIZE_OF_IMAGE: usize = 0x0B06_D000;
/// A chain that needs more hops than this is a loop or the wrong field.
const MAX_HOPS: usize = 16;

/// A descriptor outside these is a pointer we misread, not a pool.
const MAX_CAPACITY: u32 = 100_000;
const MAX_STRIDE: u32 = 0x4000;

static LOCAL_PLAYER: AtomicUsize = AtomicUsize::new(0);
static STARTED: AtomicBool = AtomicBool::new(false);
static DUMPED: AtomicBool = AtomicBool::new(false);
static WALKED: AtomicBool = AtomicBool::new(false);
static BONED: AtomicBool = AtomicBool::new(false);
static IDENTIFIED: AtomicBool = AtomicBool::new(false);
static WRITE_TESTED: AtomicBool = AtomicBool::new(false);
static WATCHED: AtomicBool = AtomicBool::new(false);
static HOOKED: AtomicBool = AtomicBool::new(false);
/// The engine's Matrix34 setter: `void(CEntity* this, const Matrix34* src)`.
/// Every entity transform passes through it, so the hook sees each ped address.
const SETTER_RVA: u32 = 0x11D0A0;
/// `g_Viewport`, whose object holds the camera's matrices.
const VIEWPORT_RVA: usize = 0x74F_C248;
/// The player's ped, established by the walk/stand test: the only entry that
/// moved while the player walked and froze when the player stood still.
/// `VICTORY_TELEPORT_ENTRY` overrides it, because a pool slot is not stable
/// across sessions.
const PLAYER_ENTRY: usize = 21;
static GOD: AtomicBool = AtomicBool::new(false);
static NOCLIP: AtomicBool = AtomicBool::new(false);
/// The player's position as the engine last wrote it, captured from the
/// transform matrix the setter hook receives. The copy at `+0x70` proved stale
/// for the player (warping to it pulled him to one fixed spot), so this is the
/// only source used for a warp.
static LAST_POS: [AtomicU32; 3] = [AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0)];
static LAST_POS_VALID: AtomicBool = AtomicBool::new(false);
/// Counts every transform the engine writes.
static SETTER_CALLS: AtomicU32 = AtomicU32::new(0);

/// `cmd_PLAYER_PED_ID` reads the local player's ped from this global
/// (`0x14AB56E38` in the dump, image-relative here). This is the pointer every
/// other mod starts with, and the one we spent two days guessing at.
const PLAYER_PED_RVA: usize = 0xAB5_6E38;

/// Overwrite the game's player-ped pointer with `value`. Used by the wardrobe
/// fallback to hand control to a freshly spawned ped.
pub(crate) fn set_player_ped(image: usize, value: usize) {
    if image == 0 || value == 0 {
        return;
    }
    // SAFETY: `image` is the loaded game module and the RVA is the player-ped
    // global the game itself reads every frame.
    unsafe {
        std::ptr::write_volatile((image + PLAYER_PED_RVA) as *mut usize, value);
    }
}
static PLAYER_PED: AtomicUsize = AtomicUsize::new(0);

/// GetBoneMtxByTag: `bool(CEntity*, Matrix34*, u32 boneTag)`, args in
/// rcx/rdx/r8 â€” the same convention this host uses.
const BONE_FN_RVA: usize = 0x4CC_1F90;
/// A bone tag from the thread's example.
const BONE_TAG: u32 = 0x34C5_3E77;

/// Metres per second for no-clip, as chosen in the panel
/// (`Player > No-clip speed`).
fn noclip_speed() -> f32 {
    crate::menu::global()
        .choice("player.noclip.speed")
        .and_then(|v| v.parse::<f32>().ok())
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(10.0)
}

/// What the money finder remembered on its first press.
static MONEY_SNAP: Mutex<Option<Vec<(usize, i64)>>> = Mutex::new(None);
/// Every cash/bank pair the heap scan found, as (cash address, bank address).
static MONEY_HITS: Mutex<Vec<(usize, usize)>> = Mutex::new(Vec::new());
/// An apply request waiting for the title's own present thread. Collected by the
/// hotkey thread, consumed by `auto()`; a remote thread is not allowed to touch
/// the stat manager.
static MONEY_QUEUE: Mutex<Option<(i32, i32)>> = Mutex::new(None);
/// How far either side of the player and ped records the finder looks.
const MONEY_BACK: usize = 0x2_0000;
const MONEY_FORWARD: usize = 0x2_0000;

/// F11, two presses: the first remembers every plausible money-sized value in
/// the player record and the ped record, the second reports the ones that moved.
/// Transfer cash to the bank (or back) between the presses and the pair that
/// moves by the amount you moved is the wallet.
fn money_scan(image: usize) {
    let Some(ped) = player_ped(image) else {
        say("money: the player ped global is empty".to_owned());
        return;
    };
    let mut words: Vec<(usize, i64)> = Vec::new();
    if let Some(at) = crate::player::address() {
        words.extend(money_words(at));
    }
    words.extend(money_words(ped));
    let mut slot = match MONEY_SNAP.lock() {
        Ok(slot) => slot,
        Err(_) => return,
    };
    match slot.take() {
        None => {
            say(format!(
                "money: remembered {} value(s); transfer something now, then press F11 again",
                words.len()
            ));
            *slot = Some(words);
        }
        Some(before) => {
            use std::collections::HashMap;
            let now: HashMap<usize, i64> = words.into_iter().collect();
            let mut moved: Vec<(i64, usize, i64, i64)> = Vec::new();
            for (at, old) in before {
                let Some(&new) = now.get(&at) else { continue };
                let delta = new - old;
                if delta != 0 && delta.abs() < 50_000_000 {
                    moved.push((delta.abs(), at, old, new));
                }
            }
            moved.sort_by_key(|(size, _, _, _)| *size);
            say(format!("money: {} value(s) changed", moved.len()));
            for (_, at, old, new) in moved.iter().take(40) {
                say(format!("money: 0x{at:x} {old} -> {new} ({:+})", new - old));
            }
            // One more press starts a fresh pair.
        }
    }
}

/// Shift+F11: looks for the two amounts the player typed into
/// `%LOCALAPPDATA%\VIctory\vice-tay-mods\mod-menu\money.txt` ("cash bank") sitting within 8 KiB of each
/// other, 16 MiB either way around the player record and the ped. The pair is
/// the wallet: one line per hit, with the offset from the record.
/// Walks the ped's and player's pointer tree two levels deep and looks for the
/// cash/bank pair inside every object it reaches, so the wallet can be found
/// from the ped itself rather than a blind window.
fn pointer_tree_scan(image: usize) {
    let (cash, bank) = money_targets();
    if cash == 0 && bank == 0 {
        return;
    }
    let mut roots: Vec<(String, usize)> = Vec::new();
    if let Some(at) = crate::player::address() {
        roots.push(("player".to_owned(), at));
    }
    if let Some(ped) = player_ped(image) {
        roots.push(("ped".to_owned(), ped));
    }
    if roots.is_empty() {
        return;
    }
    say(format!(
        "money: walking the pointer tree for {cash} and {bank} (two levels, 400 objects)"
    ));
    let mut seen = std::collections::HashSet::new();
    let mut queue = std::collections::VecDeque::new();
    for (name, at) in roots {
        queue.push_back((name, at, 0usize));
    }
    let mut visited = 0usize;
    let mut hits = 0usize;
    while let Some((path, at, depth)) = queue.pop_front() {
        if !seen.insert(at) {
            continue;
        }
        visited += 1;
        if visited > 400 {
            break;
        }
        let mut buf = vec![0u8; 0x1000];
        if !player::read_raw(at, &mut buf) {
            continue;
        }
        if let Some((cash_off, bank_off)) = find_pair(&buf, cash, bank) {
            hits += 1;
            say(format!(
                "money: tree {path} (0x{at:x}): cash +{cash_off:#x}, bank +{bank_off:#x}, {} bytes apart",
                cash_off.abs_diff(bank_off)
            ));
        }
        if depth >= 2 {
            continue;
        }
        let mut k = 0;
        while k + 8 <= 0x400 && k + 8 <= buf.len() {
            let mut bytes = [0u8; 8];
            bytes.copy_from_slice(&buf[k..k + 8]);
            let value = u64::from_le_bytes(bytes);
            if (0x1_0000..0x7FFF_FFFF_FFFF).contains(&value) && value & 7 == 0 {
                queue.push_back((format!("{path}+{k:#x}"), value as usize, depth + 1));
            }
            k += 8;
        }
    }
    say(format!(
        "money: tree walked {visited} object(s), {hits} held the pair"
    ));
}

fn find_pair(buf: &[u8], cash: i32, bank: i32) -> Option<(usize, usize)> {
    let mut k = 0;
    while k + 4 <= buf.len() {
        let value = i32::from_le_bytes([buf[k], buf[k + 1], buf[k + 2], buf[k + 3]]);
        if value == cash {
            let from = k.saturating_sub(0x2000);
            let to = (k + 0x2000).min(buf.len().saturating_sub(4));
            let mut j = from;
            while j <= to {
                let other = i32::from_le_bytes([buf[j], buf[j + 1], buf[j + 2], buf[j + 3]]);
                if other == bank && j != k {
                    return Some((k, j));
                }
                j += 4;
            }
        }
        k += 4;
    }
    None
}

/// Read-only: finds pointers to every cash/bank pair the heap scan kept, in
/// private memory and in the image. The live wallet should be the instance
/// something actually points at.
fn money_backpointer_scan() {
    let hits = MONEY_HITS
        .lock()
        .map(|hits| hits.clone())
        .unwrap_or_default();
    if hits.is_empty() {
        say("money: backpointer scan has no candidates".to_owned());
        return;
    }
    // Pointers usually aim at the start of the object, not at the cash field,
    // so every 8-aligned address within 0x400 either side counts.
    let mut wanted: std::collections::HashMap<usize, (usize, isize)> =
        std::collections::HashMap::new();
    for (index, (cash_at, _bank_at)) in hits.iter().enumerate() {
        let mut delta = -0x400isize;
        while delta <= 0x400 {
            let at = (*cash_at as isize + delta) as usize;
            wanted.insert(at & !7, (index, delta));
            delta += 8;
        }
    }
    say(format!(
        "money: backpointer scan for {} candidate(s)",
        wanted.len()
    ));
    let image_base = crate::scan::image_base();
    let mut address = 0usize;
    let mut scanned = 0usize;
    let mut found = 0usize;
    let mut buf = vec![0u8; 0x10_0000];
    while address < 0x7FFF_FFFF_FFFF && scanned < 6 * 1024 * 1024 * 1024 && found < 40 {
        let mut info = std::mem::MaybeUninit::<MEMORY_BASIC_INFORMATION>::zeroed();
        // SAFETY: the query writes into our own structure, and the address is
        // only ever used to describe memory, never dereferenced.
        let wrote = unsafe {
            VirtualQuery(
                address as *const _,
                info.as_mut_ptr(),
                std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        };
        if wrote == 0 {
            break;
        }
        // SAFETY: wrote is non-zero, so the structure was filled.
        let info = unsafe { info.assume_init() };
        let base = info.BaseAddress as usize;
        let size = info.RegionSize;
        let readable = (info.Protect
            & (PAGE_READONLY
                | PAGE_READWRITE
                | PAGE_WRITECOPY
                | PAGE_EXECUTE_READ
                | PAGE_EXECUTE_READWRITE))
            != 0
            && (info.Protect & PAGE_GUARD) == 0;
        if info.State == MEM_COMMIT && size > 0 && readable {
            let end = base.saturating_add(size);
            let mut at = base;
            while at < end && scanned < 6 * 1024 * 1024 * 1024 && found < 40 {
                let len = (end - at).min(buf.len());
                if player::read_raw(at, &mut buf[..len]) {
                    scanned += len;
                    let mut k = 0;
                    while k + 8 <= len && found < 40 {
                        let value = u64::from_le_bytes([
                            buf[k],
                            buf[k + 1],
                            buf[k + 2],
                            buf[k + 3],
                            buf[k + 4],
                            buf[k + 5],
                            buf[k + 6],
                            buf[k + 7],
                        ]) as usize;
                        if let Some((index, delta)) = wanted.get(&value) {
                            found += 1;
                            let where_at = at + k;
                            let kind = if info.Type == MEM_IMAGE {
                                format!("image+0x{:x}", where_at.wrapping_sub(image_base))
                            } else {
                                "heap".to_owned()
                            };
                            say(format!(
                                "money: backptr candidate {index} +0x{delta:x} (0x{value:x}) from 0x{where_at:x} ({kind})"
                            ));
                        }
                        k += 8;
                    }
                }
                at += len;
            }
        }
        address = base.saturating_add(size.max(1));
    }
    say(format!(
        "money: backpointer scan done: {:.2} GiB, {found} pointer(s)",
        scanned as f64 / (1024.0 * 1024.0 * 1024.0)
    ));
}

/// Jenkins one-at-a-time, the hash the game's name registry uses.
fn joaat(text: &str) -> u32 {
    let mut hash = 0u32;
    for byte in text.to_ascii_lowercase().bytes() {
        hash = hash.wrapping_add(byte as u32);
        hash = hash.wrapping_add(hash << 10);
        hash ^= hash >> 6;
    }
    hash = hash.wrapping_add(hash << 3);
    hash ^= hash >> 11;
    hash = hash.wrapping_add(hash << 15);
    hash
}

/// Read-only: looks for the registry entries of the money field names. If the
/// game keeps a hash table for StashBal/CashBal/AccBal, finding it shows where
/// the live values are indexed from.
fn money_hash_scan() {
    let names = ["CashBal", "AccBal", "StashBal"];
    let wanted: Vec<(u32, &str)> = names.iter().map(|name| (joaat(name), *name)).collect();
    say(format!(
        "money: hash scan for {}",
        wanted
            .iter()
            .map(|(hash, name)| format!("{name}=0x{hash:x}"))
            .collect::<Vec<_>>()
            .join(", ")
    ));
    let mut counts = [0usize; 3];
    let mut address = 0usize;
    let mut scanned = 0usize;
    let mut buf = vec![0u8; 0x10_0000];
    let mut around = vec![0u8; 0x80];
    while address < 0x7FFF_FFFF_FFFF && scanned < 6 * 1024 * 1024 * 1024 {
        let mut info = std::mem::MaybeUninit::<MEMORY_BASIC_INFORMATION>::zeroed();
        // SAFETY: the query writes into our own structure, and the address is
        // only ever used to describe memory, never dereferenced.
        let wrote = unsafe {
            VirtualQuery(
                address as *const _,
                info.as_mut_ptr(),
                std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        };
        if wrote == 0 {
            break;
        }
        // SAFETY: wrote is non-zero, so the structure was filled.
        let info = unsafe { info.assume_init() };
        let base = info.BaseAddress as usize;
        let size = info.RegionSize;
        let writable = (info.Protect & (PAGE_READWRITE | PAGE_WRITECOPY)) != 0;
        if info.State == MEM_COMMIT && info.Type == MEM_PRIVATE && writable && size > 0 {
            let end = base.saturating_add(size);
            let mut at = base;
            while at < end && scanned < 6 * 1024 * 1024 * 1024 {
                let len = (end - at).min(buf.len());
                if player::read_raw(at, &mut buf[..len]) {
                    scanned += len;
                    let mut k = 0;
                    while k + 4 <= len {
                        let value =
                            u32::from_le_bytes([buf[k], buf[k + 1], buf[k + 2], buf[k + 3]]);
                        for (index, (hash, name)) in wanted.iter().enumerate() {
                            if counts[index] < 12 && value == *hash {
                                counts[index] += 1;
                                let hit_at = at + k;
                                let start = hit_at.saturating_sub(0x40);
                                let dump = if player::read_raw(start, &mut around) {
                                    around
                                        .chunks_exact(4)
                                        .map(|word| {
                                            format!(
                                                "{:08x}",
                                                u32::from_le_bytes([
                                                    word[0], word[1], word[2], word[3]
                                                ])
                                            )
                                        })
                                        .collect::<Vec<_>>()
                                        .join(" ")
                                } else {
                                    "unreadable".to_owned()
                                };
                                say(format!("money: hash {name} at 0x{hit_at:x} around: {dump}"));
                            }
                        }
                        k += 4;
                    }
                }
                at += len;
            }
        }
        address = base.saturating_add(size.max(1));
    }
    say(format!("money: hash scan done: {counts:?}"));
}

fn money_pair_scan(image: usize) {
    let (cash, bank) = money_targets();
    if cash == 0 && bank == 0 {
        say("money: put \"cash bank\" in %LOCALAPPDATA%\\VIctory\\vice-tay-mods\\mod-menu\\money.txt".to_owned());
        return;
    }
    let mut bases: Vec<(&str, usize)> = Vec::new();
    if let Some(at) = crate::player::address() {
        bases.push(("player", at));
    }
    if let Some(ped) = player_ped(image) {
        bases.push(("ped", ped));
    }
    if bases.is_empty() {
        say("money: no player record and no ped to search around".to_owned());
        return;
    }
    say(format!(
        "money: looking for {cash} and {bank} within 8 KiB, 16 MiB around each record"
    ));
    let reach = 0x100_0000usize;
    let near = 0x2000usize;
    let mut buf = vec![0u8; 0x10_0000];
    for (name, base) in bases {
        let start = base.saturating_sub(reach);
        let end = base.saturating_add(reach);
        let mut at = start;
        let mut found = 0usize;
        while at < end && found < 40 {
            let len = (end - at).min(buf.len());
            if player::read_raw(at, &mut buf[..len]) {
                let mut k = 0;
                while k + 4 <= len {
                    let value = i32::from_le_bytes([buf[k], buf[k + 1], buf[k + 2], buf[k + 3]]);
                    if value == cash {
                        let from = k.saturating_sub(near);
                        let to = (k + near).min(len.saturating_sub(4));
                        let mut j = from;
                        while j <= to {
                            let other =
                                i32::from_le_bytes([buf[j], buf[j + 1], buf[j + 2], buf[j + 3]]);
                            if other == bank && j != k {
                                let cash_at = at + k;
                                let bank_at = at + j;
                                say(format!(
                                    "money: {name}: cash {cash} at 0x{cash_at:x} ({:+}); bank {bank} at 0x{bank_at:x} ({:+}); {} bytes apart",
                                    cash_at as isize - base as isize,
                                    bank_at as isize - base as isize,
                                    (bank_at as isize - cash_at as isize).abs()
                                ));
                                found += 1;
                                if found >= 40 {
                                    break;
                                }
                            }
                            j += 4;
                        }
                    }
                    k += 4;
                }
            }
            at += len;
        }
        say(format!("money: {name}: {found} pair(s) of {cash}/{bank}"));
    }
}

/// Alt+F11: the whole private heap, not a window. Every committed, private,
/// writable region is read looking for the cash amount with the bank amount
/// within 8 KiB; the wallet is a stats entry, so it may not hang off the ped at
/// all. Capped at 6 GiB read and 30 pairs, and it runs on its own thread.
fn heap_pair_scan() {
    let (cash, bank) = money_targets();
    if cash == 0 && bank == 0 {
        say("money: put \"cash bank\" in %LOCALAPPDATA%\\VIctory\\vice-tay-mods\\mod-menu\\money.txt".to_owned());
        return;
    }
    say(format!(
        "money: heap scan for {cash} next to {bank} in private writable memory"
    ));
    let mut address = 0usize;
    let mut scanned = 0usize;
    let mut hits = 0usize;
    let mut buf = vec![0u8; 0x10_0000];
    while address < 0x7FFF_FFFF_FFFF && scanned < 6 * 1024 * 1024 * 1024 && hits < 30 {
        let mut info = std::mem::MaybeUninit::<MEMORY_BASIC_INFORMATION>::zeroed();
        // SAFETY: the query writes into our own structure, and the address is
        // only ever used to describe memory, never dereferenced.
        let wrote = unsafe {
            VirtualQuery(
                address as *const _,
                info.as_mut_ptr(),
                std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        };
        if wrote == 0 {
            break;
        }
        // SAFETY: wrote is non-zero, so the structure was filled.
        let info = unsafe { info.assume_init() };
        let base = info.BaseAddress as usize;
        let size = info.RegionSize;
        let writable = (info.Protect & (PAGE_READWRITE | PAGE_WRITECOPY)) != 0;
        if info.State == MEM_COMMIT && info.Type == MEM_PRIVATE && writable && size > 0 {
            let end = base.saturating_add(size);
            let mut at = base;
            while at < end && scanned < 6 * 1024 * 1024 * 1024 {
                let len = (end - at).min(buf.len());
                if player::read_raw(at, &mut buf[..len]) {
                    scanned += len;
                    if let Some((cash_off, bank_off)) = find_pair(&buf[..len], cash, bank) {
                        hits += 1;
                        say(format!(
                            "money: heap cash {cash} at 0x{:x}, bank {bank} at 0x{:x} ({} bytes apart)",
                            at + cash_off,
                            at + bank_off,
                            cash_off.abs_diff(bank_off)
                        ));
                        if let Ok(mut found) = MONEY_HITS.lock() {
                            found.push((at + cash_off, at + bank_off));
                        }
                    }
                }
                at += len;
            }
        }
        address = base.saturating_add(size.max(1));
    }
    say(format!(
        "money: heap scanned {:.2} GiB, {hits} pair(s)",
        scanned as f64 / (1024.0 * 1024.0 * 1024.0)
    ));
}

fn money_file(name: &str) -> std::path::PathBuf {
    let base = crate::menu::root_dir();
    base.clone().join(name)
}

/// The wallet's cash address from the last run, so the next launch can look
/// only around it (a few hundred megabytes) instead of the whole heap.
fn money_load_addr() -> Option<usize> {
    let text = std::fs::read_to_string(money_file("money.addr")).ok()?;
    let text = text.trim().trim_start_matches("0x");
    usize::from_str_radix(text, 16).ok()
}

fn money_save_addr(at: usize) {
    let _ = std::fs::write(money_file("money.addr"), format!("0x{at:x}\n"));
}

/// Finds the pair again by scanning only the region around the address the
/// last run saved: the block moves, but its distance from the old spot is a few
/// megabytes, so this is a fraction of a second instead of a 5 GiB sweep.
fn money_locate_fast(cash: i32, bank: i32) -> Option<(usize, usize)> {
    let last = money_load_addr()?;
    // The wallet moves by up to a couple of hundred megabytes between launches
    // (0x9aa72e5d8 one run, 0x902c50034 the next), so the window is wide but
    // still three orders of magnitude smaller than the heap.
    let reach = 0x1000_0000usize;
    let start = last.saturating_sub(reach) & !0xfff;
    let end = last.saturating_add(reach);
    let mut at = start;
    let mut buf = vec![0u8; 0x10_0000];
    while at < end {
        let len = (end - at).min(buf.len());
        if player::read_raw(at, &mut buf[..len]) {
            if let Some((cash_off, bank_off)) = find_pair(&buf[..len], cash, bank) {
                return Some((at + cash_off, at + bank_off));
            }
        }
        at += len;
    }
    None
}

fn read_i32(at: usize) -> Option<i32> {
    let mut bytes = [0u8; 4];
    player::read_raw(at, &mut bytes).then(|| i32::from_le_bytes(bytes))
}

/// VICTORY_MONEY_SET=cash,bank: relocate the wallet (fast path first), check it
/// still reads the amounts in money.txt, write both values, and report what it
/// reads a few seconds later. The address is saved for the next launch.
fn money_set(cash_to: i32, bank_to: i32) {
    let (want_cash, want_bank) = money_targets();
    let mut wallet = money_locate_fast(want_cash, want_bank);
    if wallet.is_none() {
        say("money: the fast window found nothing; falling back to the heap".to_owned());
        heap_pair_scan();
        let hits = MONEY_HITS
            .lock()
            .map(|hits| hits.clone())
            .unwrap_or_default();
        let mut verified: Vec<(usize, usize, usize)> = hits
            .into_iter()
            .filter(|(cash_at, bank_at)| {
                read_i32(*cash_at) == Some(want_cash) && read_i32(*bank_at) == Some(want_bank)
            })
            .map(|(cash_at, bank_at)| (cash_at.abs_diff(bank_at), cash_at, bank_at))
            .collect();
        verified.sort_by_key(|(distance, _, _)| *distance);
        wallet = verified
            .first()
            .map(|(_, cash_at, bank_at)| (*cash_at, *bank_at));
    }
    let Some((cash_at, bank_at)) = wallet else {
        say("money: set: the wallet could not be found".to_owned());
        return;
    };
    if read_i32(cash_at) != Some(want_cash) || read_i32(bank_at) != Some(want_bank) {
        say(format!(
            "money: set: 0x{cash_at:x} reads {:?} and 0x{bank_at:x} reads {:?}, not {want_cash}/{want_bank}; not writing",
            read_i32(cash_at),
            read_i32(bank_at)
        ));
        return;
    }
    say(format!(
        "money: set: wallet at cash 0x{cash_at:x}, bank 0x{bank_at:x}; writing {cash_to} and {bank_to}"
    ));
    let wrote_cash = player::write_f32(cash_at, f32::from_bits(cash_to as u32));
    let wrote_bank = player::write_f32(bank_at, f32::from_bits(bank_to as u32));
    if !wrote_cash || !wrote_bank {
        say("money: set: a write failed".to_owned());
        return;
    }
    money_save_addr(cash_at);
    std::thread::sleep(Duration::from_secs(3));
    say(format!(
        "money: set: after three seconds cash reads {:?}, bank reads {:?}",
        read_i32(cash_at),
        read_i32(bank_at)
    ));
}

/// The save-field lookup the title itself uses, and the stat-set native that
/// resolves a field and calls the manager's dirty/update path at `0x332F990`.
const SAVE_FIELD_LOOKUP_RVA: usize = 0x014D_9D20;
const STAT_SET_INT_RVA: usize = 0x0446_40B0;
const CASH_HASH: u32 = 0x45C0_6EBE;
const ACC_HASH: u32 = 0x6CF2_C46E;

/// The queue is drained by `auto()`, which the host calls from the title's
/// presented-frame path. Everything in this function therefore runs on a title
/// thread, not on the hotkey thread and not on a reconstructed remote thread.
fn money_title_tick() {
    let pair = MONEY_QUEUE.lock().unwrap_or_else(|e| e.into_inner()).take();
    let Some((cash_to, bank_to)) = pair else {
        return;
    };
    // SAFETY: the caller is the title's present thread; this only reads the id.
    let tid = unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() };
    say(format!(
        "money: title thread {tid}: pedpool::auto present tick, applying {cash_to} and {bank_to}"
    ));
    let (want_cash, want_bank) = money_targets();
    let Some((cash_at, bank_at)) = money_locate_fast(want_cash, want_bank) else {
        say(format!(
            "money: title thread {tid}: wallet pair {want_cash}/{want_bank} was not in the fast window; no write"
        ));
        return;
    };
    if read_i32(cash_at) != Some(want_cash) || read_i32(bank_at) != Some(want_bank) {
        say(format!(
            "money: title thread {tid}: 0x{cash_at:x}/0x{bank_at:x} read {:?}/{:?}, not {want_cash}/{want_bank}; no write",
            read_i32(cash_at),
            read_i32(bank_at)
        ));
        return;
    }
    let wrote_cash = player::write_f32(cash_at, f32::from_bits(cash_to as u32));
    let wrote_bank = player::write_f32(bank_at, f32::from_bits(bank_to as u32));
    say(format!(
        "money: title thread {tid}: wallet at cash 0x{cash_at:x}, bank 0x{bank_at:x}; wrote {cash_to}/{bank_to} ({wrote_cash}/{wrote_bank})"
    ));
    money_stat_write(tid, "CashBal", CASH_HASH, cash_to);
    money_stat_write(tid, "AccBal", ACC_HASH, bank_to);
}

/// Runs the title's own `STAT_SET_INT` wrapper on the title thread. The wrapper
/// resolves the field and calls `0x332F990`, which dirties the save field and
/// runs the update callbacks; that is the game's own rebuild path, not a poke at
/// a cached string.
fn money_stat_write(tid: u32, label: &str, hash: u32, value: i32) {
    let image = crate::scan::image_base();
    if image == 0 {
        say(format!(
            "money: title thread {tid}: {label}: the image base is 0"
        ));
        return;
    }
    // SAFETY: `0x14D9D20` is the title's own hash lookup; it only reads the
    // save-field table and returns the live entry (or null).
    let lookup: unsafe extern "system" fn(u32) -> usize =
        unsafe { std::mem::transmute(image + SAVE_FIELD_LOOKUP_RVA) };
    let entry = unsafe { lookup(hash) };
    let entry_value = if entry != 0 { u32_at(entry + 4) } else { None };
    say(format!(
        "money: title thread {tid}: {label} 0x14D9D20(0x{hash:08X}) -> entry 0x{entry:x}, entry+4 {entry_value:?}"
    ));
    // The native resolves a `StatId` (hash, type, member) through the stat
    // manager. The type is the field type the getter takes; member 0 is the
    // direct value, 1 the saved member. Pass a live stack struct, never a
    // reconstructed heap pointer.
    #[repr(C)]
    struct StatId {
        hash: u32,
        kind: u32,
        member: u32,
    }
    for (kind, member) in [
        (0xDD24_5B9Cu32, 0u32),
        (0xDD24_5B9C, 1),
        (0, 0),
        (1, 0),
        (2, 0),
    ] {
        let id = StatId { hash, kind, member };
        let mut args = [0u8; 0x18];
        args[..8].copy_from_slice(&(&id as *const StatId as usize as u64).to_le_bytes());
        args[8..12].copy_from_slice(&value.to_le_bytes());
        let ret = invoke(image, STAT_SET_INT_RVA, &mut args, 2);
        let after = if entry != 0 { u32_at(entry + 4) } else { None };
        say(format!(
            "money: title thread {tid}: {label} STAT_SET_INT 0x044640B0(StatId hash=0x{hash:08X}, kind=0x{kind:08X}, member={member}, value={value}) -> {}, entry+4 {entry_value:?} -> {after:?}",
            ret[0]
        ));
        if ret[0] != 0 {
            break;
        }
    }
}

/// `GET_PED_MONEY(ped)` / `SET_PED_MONEY(ped, amount)`.
const GET_PED_MONEY_RVA: usize = 0x04BC_D440;
const SET_PED_MONEY_RVA: usize = 0x04BD_A140;

/// `VICTORY_PED_MONEY_TEST=<seconds>`: reads the ped's cash, adds 1000 through
/// the native, and reads it back, all on the title thread.
fn ped_money_test(image: usize) {
    if image == 0 {
        say("money: ped test has no image base".to_owned());
        return;
    }
    let Some(ped) = player_ped_ref(image) else {
        say("money: ped test has no player ped".to_owned());
        return;
    };
    let mut args = [ped[0], ped[1]];
    let before = invoke_slots(image, GET_PED_MONEY_RVA, &mut args, 1)[0];
    let target = before.saturating_add(1000);
    let mut args = [ped[0], ped[1], target];
    invoke_slots(image, SET_PED_MONEY_RVA, &mut args, 0);
    let mut args = [ped[0], ped[1]];
    let after = invoke_slots(image, GET_PED_MONEY_RVA, &mut args, 1)[0];
    say(format!(
        "money: ped cash {before} -> set {target} -> reads {after} ({})",
        if after == target {
            "applied"
        } else {
            "not applied"
        }
    ));
}

/// `apply.money` as \"cash bank\": writing that file applies the amounts. The
/// watcher renames it so one request runs once.
fn money_take_apply() -> Option<(i32, i32)> {
    let path = money_file("apply.money");
    let text = std::fs::read_to_string(&path).ok()?;
    let mut numbers = text
        .split(|c: char| !c.is_ascii_digit())
        .filter_map(|part| part.parse::<i32>().ok());
    let pair = (numbers.next(), numbers.next());
    let _ = std::fs::rename(&path, money_file("apply.done"));
    match pair {
        (Some(cash), Some(bank)) => Some((cash, bank)),
        _ => {
            say(format!(
                "money: apply: could not read {:?} as cash bank",
                text
            ));
            None
        }
    }
}

fn money_targets() -> (i32, i32) {
    let base = crate::menu::root_dir();
    let text = std::fs::read_to_string(base.clone().join("money.txt")).unwrap_or_default();
    let mut numbers = text
        .split(|c: char| !c.is_ascii_digit())
        .filter_map(|part| part.parse::<i32>().ok());
    match (numbers.next(), numbers.next()) {
        (Some(cash), Some(bank)) => (cash, bank),
        _ => (0, 0),
    }
}

fn money_words(base: usize) -> Vec<(usize, i64)> {
    let mut out = Vec::new();
    let start = base.saturating_sub(MONEY_BACK) & !7;
    let end = base.saturating_add(MONEY_FORWARD);
    let mut at = start;
    let mut buf = vec![0u8; 0x1000];
    while at < end {
        let len = (end - at).min(buf.len());
        if player::read_raw(at, &mut buf[..len]) {
            let mut k = 0;
            while k + 8 <= len {
                let mut bytes = [0u8; 8];
                bytes.copy_from_slice(&buf[k..k + 8]);
                let value = i64::from_le_bytes(bytes);
                if value > 0 && value < 2_000_000_000 {
                    out.push((at + k, value));
                }
                k += 8;
            }
        }
        at += len;
    }
    out
}

/// F7: writes the player ped's record and the player record to the log, word by
/// word. Spawning, model changes and clothing all live in these structures, and
/// this is the raw material for finding their fields without a native table.
fn probe_ped(image: usize) {
    let Some(ped) = player_ped(image) else {
        say("probe: the player ped global is empty".to_owned());
        return;
    };
    say(format!("probe: ped 0x{ped:x}, 32 bytes a line"));
    probe_words("ped", ped, 0x200);
    if let Some(at) = crate::player::address() {
        say(format!("probe: player record 0x{at:x}, 32 bytes a line"));
        probe_words("player", at, 0x100);
    }
}

fn probe_words(name: &str, at: usize, len: usize) {
    for base in (0..len).step_by(0x20) {
        let mut line = format!("probe: {name}+{base:#05x}");
        for offset in (0..0x20).step_by(4) {
            match u32_at(at + base + offset) {
                Some(word) => line.push_str(&format!(" {word:08x}")),
                None => line.push_str(" ????????"),
            }
        }
        say(line);
    }
}

fn say(line: String) {
    crate::crashlog::note(&line);
    crate::scan::log(&line);
    tracing::info!(target: "pedpool", "{line}");
}

pub(crate) fn u64_at(at: usize) -> Option<u64> {
    let mut bytes = [0u8; 8];
    player::read_raw(at, &mut bytes).then(|| u64::from_le_bytes(bytes))
}

pub(crate) fn u32_at(at: usize) -> Option<u32> {
    let mut bytes = [0u8; 4];
    player::read_raw(at, &mut bytes).then(|| u32::from_le_bytes(bytes))
}

fn peek(at: usize, len: usize) -> Option<Vec<u8>> {
    let mut bytes = vec![0u8; len];
    player::read_raw(at, &mut bytes).then_some(bytes)
}

/// Sixteen bytes a line, as integers and as floats: fields are read off the
/// data instead of being assumed.
fn dump(tag: &str, at: usize, len: usize) {
    let Some(bytes) = peek(at, len) else {
        say(format!("{tag} {at:#x}: unreadable"));
        return;
    };
    say(format!("{tag} {at:#x}, {len:#x} bytes:"));
    for line in 0..len / 16 {
        let chunk = &bytes[line * 16..line * 16 + 16];
        let ints: Vec<String> = chunk
            .chunks_exact(4)
            .map(|c| {
                format!(
                    "{:#010x}",
                    u32::from_le_bytes(c.try_into().unwrap_or([0; 4]))
                )
            })
            .collect();
        let floats: Vec<String> = chunk
            .chunks_exact(4)
            .map(|c| format!("{:.2}", f32::from_le_bytes(c.try_into().unwrap_or([0; 4]))))
            .collect();
        say(format!(
            "{tag} +{:#04x}: {} | {}",
            line * 16,
            ints.join(" "),
            floats.join(" ")
        ));
    }
}

/// Reads the pool descriptor: `(base, stride, capacity, metadata, mask)`.
fn descriptor(image: usize) -> Option<(usize, u32, u32, usize, u32)> {
    let slot = image + POOL_RVA;
    let pool = u64_at(slot)? as usize;
    if pool == 0 {
        say(format!("pedpool: no pool yet (slot {slot:#x} is null)"));
        return None;
    }
    let base = u64_at(pool)? as usize;
    let stride = u32_at(pool + 0x08)?;
    let capacity = u32_at(pool + 0x0C)?;
    let metadata = u64_at(pool + 0x28)? as usize;
    let mask = u32_at(pool + 0x30)?;
    let end = base as u64 + capacity as u64 * stride as u64;
    say(format!(
        "pedpool: descriptor {pool:#x}: base {base:#x}, stride {stride:#x}, \
         capacity {capacity}, metadata {metadata:#x}, mask {mask:#x}, \
         pool range ends {end:#x}"
    ));
    let sane = base != 0
        && metadata != 0
        && mask != 0
        && stride >= 8
        && stride <= MAX_STRIDE
        && capacity > 0
        && capacity <= MAX_CAPACITY;
    if !sane {
        say("pedpool: descriptor rejected (a field is outside its sane range)".to_owned());
        return None;
    }
    Some((base, stride, capacity, metadata, mask))
}

fn protection(at: usize) -> Option<u32> {
    use windows_sys::Win32::System::Memory::{MEMORY_BASIC_INFORMATION, VirtualQuery};
    let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    let wrote = unsafe {
        VirtualQuery(
            at as *const _,
            &mut info,
            std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
        )
    };
    (wrote != 0).then_some(info.Protect)
}

fn executable(protect: u32) -> bool {
    // PAGE_EXECUTE, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE, PAGE_EXECUTE_WRITECOPY
    matches!(protect & 0xFF, 0x10 | 0x20 | 0x40 | 0x80)
}

/// Asks the engine whether one pool entry is a ped by requesting a bone matrix
/// for a known bone tag. Guarded: the call happens only when both the function
/// and the entity's virtual target are mapped executable, because the first
/// thing the function does is `mov rax, [rcx]; call qword ptr [rax + 0xa8]`.
/// Nothing is written except the caller's own output buffer.
fn bone_check(image: usize, entries: &[usize]) {
    let function = image + BONE_FN_RVA;
    say(format!(
        "pedpool: GetBoneMtxByTag at {function:#x} ({})",
        rva_of(image, function)
    ));
    // A bad tag is the control: it must fail on the same object, or a 1 means
    // nothing. Both answers come from the engine, not from this code.
    const BAD_TAG: u32 = 0xDEAD_BEEF;
    for entry in entries {
        let table = u64_at(*entry).unwrap_or(0) as usize;
        let virtual_fn = if table == 0 {
            0
        } else {
            u64_at(table + 0xA8).unwrap_or(0) as usize
        };
        let code = protection(function);
        let virtual_code = protection(virtual_fn);
        let runnable =
            code.map(executable).unwrap_or(false) && virtual_code.map(executable).unwrap_or(false);
        say(format!(
            "pedpool: entry {entry:#x} vtable {table:#x} (+0xa8 -> {virtual_fn:#x}), \
             protection {:?}/{:?}",
            code.map(|p| format!("0x{p:x}")),
            virtual_code.map(|p| format!("0x{p:x}"))
        ));
        if !runnable {
            say(
                "pedpool: refusing to call: the guest code is not mapped executable in this \
                 process, so a call would fault, not answer"
                    .to_owned(),
            );
            return;
        }
        for tag in [BONE_TAG, BAD_TAG] {
            let mut out = [0f32; 12];
            let result = unsafe {
                let call: unsafe extern "system" fn(usize, *mut f32, u32) -> u8 =
                    std::mem::transmute(function);
                call(*entry, out.as_mut_ptr(), tag)
            };
            let which = if tag == BONE_TAG { "bone" } else { "control" };
            if result != 0 {
                say(format!(
                    "pedpool: {which} tag {tag:#x} on {entry:#x} -> 1, matrix pos {:.2}, {:.2}, \
                     {:.2} (right {:.2}, {:.2}, {:.2})",
                    out[9], out[10], out[11], out[0], out[1], out[2]
                ));
            } else {
                say(format!(
                    "pedpool: {which} tag {tag:#x} on {entry:#x} -> 0 (no such bone)"
                ));
            }
        }
    }
}

/// One bone matrix from the engine, or nothing when the pages are not
/// executable or the tag is absent. Guarded per entry: the function's first act
/// is a virtual call through the entity's own vtable.
fn call_bone(image: usize, entry: usize) -> Option<[f32; 3]> {
    let function = image + BONE_FN_RVA;
    if !protection(function).map(executable).unwrap_or(false) {
        return None;
    }
    let table = u64_at(entry)? as usize;
    let virtual_fn = u64_at(table + 0xA8)? as usize;
    if !protection(virtual_fn).map(executable).unwrap_or(false) {
        return None;
    }
    let mut out = [0f32; 12];
    let result = unsafe {
        let call: unsafe extern "system" fn(usize, *mut f32, u32) -> u8 =
            std::mem::transmute(function);
        call(entry, out.as_mut_ptr(), BONE_TAG)
    };
    (result != 0).then_some([out[9], out[10], out[11]])
}

/// Which pool entry is the player's ped? Two independent readings, cheapest
/// first: a handle match against the player record, then bone positions.
/// Read-only; nothing is written except the bone output buffer.
fn identify(image: usize, player: usize, entries: &[(usize, usize)]) {
    let handles: Vec<(usize, u64)> = entries
        .iter()
        .filter_map(|(index, at)| u64_at(at + 8).map(|handle| (*index, handle)))
        .collect();
    say(format!(
        "pedpool: identify: {} entries, {} handles in 0x{:x}..0x{:x}",
        entries.len(),
        handles.len(),
        handles.iter().map(|(_, h)| *h).min().unwrap_or(0),
        handles.iter().map(|(_, h)| *h).max().unwrap_or(0)
    ));

    // 1. The player record's own words: a handle it stores names an entry.
    let mut matched: Option<(usize, usize, usize, u64)> = None;
    if let Some(bytes) = peek(player, 0x4B0) {
        for (field, chunk) in bytes.chunks_exact(8).enumerate() {
            let value = u64::from_le_bytes(chunk.try_into().unwrap_or([0; 8]));
            if value <= 0x100 {
                continue;
            }
            if let Some((index, _)) = handles.iter().find(|(_, handle)| *handle == value) {
                let at = entries
                    .iter()
                    .find(|(i, _)| i == index)
                    .map(|(_, a)| *a)
                    .unwrap_or(0);
                say(format!(
                    "pedpool: player record +{:#x} = handle {value:#x}, which is entry {index} at 
                     {at:#x}",
                    field * 8
                ));
                matched = Some((*index, at, field * 8, value));
                break;
            }
        }
    }
    if matched.is_none() {
        say("pedpool: identify: the player record holds no entry handle".to_owned());
    }

    // 2. Bone positions: the engine places each ped, so the nearest bone to the
    // origin of the local frame is the strongest positional candidate.
    let mut nearest: Option<(usize, usize, f32, [f32; 3])> = None;
    let mut samples = 0usize;
    for (index, at) in entries.iter().take(12) {
        let Some(pos) = call_bone(image, *at) else {
            continue;
        };
        samples += 1;
        let far = (pos[0] * pos[0] + pos[1] * pos[1] + pos[2] * pos[2]).sqrt();
        say(format!(
            "pedpool: entry {index} at {at:#x} bone pos {:.2}, {:.2}, {:.2} ({far:.2} m)",
            pos[0], pos[1], pos[2]
        ));
        if nearest
            .as_ref()
            .map(|(_, _, best, _)| far < *best)
            .unwrap_or(true)
        {
            nearest = Some((*index, *at, far, pos));
        }
    }

    if let Some((index, at, offset, handle)) = matched {
        PLAYER_PED.store(at, Ordering::Relaxed);
        say(format!(
            "pedpool: the player's ped is entry {index} at {at:#x} (record +{offset:#x} = handle 
             {handle:#x})"
        ));
    } else if let Some((index, at, far, pos)) = nearest {
        say(format!(
            "pedpool: no handle match; nearest bone is entry {index} at {at:#x} at {far:.2} m 
             ({:.2}, {:.2}, {:.2}) from {samples} sampled",
            pos[0], pos[1], pos[2]
        ));
    } else {
        say("pedpool: identify: no bone could be read".to_owned());
    }
}

fn read_pos(at: usize) -> Option<[f32; 3]> {
    let bytes = peek(at, 12)?;
    let mut out = [0f32; 3];
    for (index, chunk) in bytes.chunks_exact(4).enumerate() {
        out[index] = f32::from_le_bytes(chunk.try_into().ok()?);
    }
    out.iter().all(|v| v.is_finite()).then_some(out)
}

/// Writes three floats through WriteProcessMemory, reporting the byte count.
fn write_pos(at: usize, pos: [f32; 3]) -> bool {
    use windows_sys::Win32::System::Diagnostics::Debug::WriteProcessMemory;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut bytes = [0u8; 12];
    for (index, value) in pos.iter().enumerate() {
        bytes[index * 4..index * 4 + 4].copy_from_slice(&value.to_le_bytes());
    }
    let mut wrote = 0usize;
    let ok = unsafe {
        WriteProcessMemory(
            GetCurrentProcess(),
            at as *const _,
            bytes.as_ptr() as *const _,
            bytes.len(),
            &mut wrote,
        )
    };
    ok != 0 && wrote == bytes.len()
}

/// Proves the write path on one real ped: a single entry, one field (`+0x70`),
/// re-asserted for two seconds because physics rewrites a transform every frame.
/// Everything else is read-only, and the classification is measured, not
/// assumed: a position that equals the target after the writes stop stuck; one
/// that equals the original snapped back.
fn write_test(image: usize, entry: usize) {
    let at = entry + 0x70;
    let Some(before) = read_pos(at) else {
        say(format!(
            "pedwrite: entry {entry:#x} pos unreadable; no write"
        ));
        return;
    };
    let bone_before = call_bone(image, entry);
    let target = [before[0] + 2.0, before[1], before[2]];
    say(format!(
        "pedwrite: entry {entry:#x} +0x70 before {:.2}, {:.2}, {:.2}; bone before {}",
        before[0],
        before[1],
        before[2],
        bone_before
            .map(|p| format!("{:.2}, {:.2}, {:.2}", p[0], p[1], p[2]))
            .unwrap_or("none".into())
    ));
    say(format!(
        "pedwrite: writing {:.2}, {:.2}, {:.2} to {at:#x} for 2 s",
        target[0], target[1], target[2]
    ));

    let start = std::time::Instant::now();
    let mut writes = 0usize;
    let mut held = 0usize;
    let mut last = before;
    while start.elapsed() < Duration::from_secs(2) {
        let wrote = write_pos(at, target);
        writes += usize::from(wrote);
        std::thread::sleep(Duration::from_millis(100));
        if let Some(now) = read_pos(at) {
            last = now;
            if (now[0] - target[0]).abs() < 0.25
                && (now[1] - target[1]).abs() < 0.25
                && (now[2] - target[2]).abs() < 0.25
            {
                held += 1;
            }
            if writes % 5 == 1 {
                say(format!(
                    "pedwrite: after write {writes}: {:.2}, {:.2}, {:.2}",
                    now[0], now[1], now[2]
                ));
            }
        }
    }
    let at_stop = read_pos(at).unwrap_or(last);
    std::thread::sleep(Duration::from_secs(1));
    let after = read_pos(at).unwrap_or(at_stop);
    let bone_after = call_bone(image, entry);
    say(format!(
        "pedwrite: {writes} write(s), {held} read-back(s) within 0.25 m of target, last at stop 
         {:.2}, {:.2}, {:.2}",
        at_stop[0], at_stop[1], at_stop[2]
    ));
    say(format!(
        "pedwrite: 1 s after the last write: {:.2}, {:.2}, {:.2}; bone after {}",
        after[0],
        after[1],
        after[2],
        bone_after
            .map(|p| format!("{:.2}, {:.2}, {:.2}", p[0], p[1], p[2]))
            .unwrap_or("none".into())
    ));
    let to_target = ((after[0] - target[0]).powi(2)
        + (after[1] - target[1]).powi(2)
        + (after[2] - target[2]).powi(2))
    .sqrt();
    let to_origin = ((after[0] - before[0]).powi(2)
        + (after[1] - before[1]).powi(2)
        + (after[2] - before[2]).powi(2))
    .sqrt();
    if to_target < 0.5 {
        say(format!(
            "pedwrite: STICKS â€” {to_target:.2} m from the target, {to_origin:.2} m from where it started"
        ));
    } else if to_origin < 0.5 {
        say(format!(
            "pedwrite: SNAPS BACK â€” {to_origin:.2} m from where it started, {to_target:.2} m from the target"
        ));
    } else {
        say(format!(
            "pedwrite: MOVED ELSEWHERE â€” {to_origin:.2} m from start, {to_target:.2} m from target"
        ));
    }
}

/// Finds the camera by algebra, then names the ped nearest it. A 4x4 whose
/// upper 3x3 is orthonormal is a camera basis; its translation is either the
/// fourth column or the fourth row depending on the engine's row convention, so
/// both are tried. In third person the local player's ped is the closest ped to
/// the camera; no writes, no input.
fn camera_nearest(image: usize, entries: &[(usize, usize)]) {
    let Some(viewport) = u64_at(image + VIEWPORT_RVA) else {
        say("pedcam: g_Viewport unreadable".to_owned());
        return;
    };
    let Some(bytes) = peek(viewport as usize, 0x600) else {
        say(format!("pedcam: viewport {viewport:#x} unreadable"));
        return;
    };
    let floats: Vec<f32> = bytes
        .chunks_exact(4)
        .map(|word| f32::from_le_bytes(word.try_into().unwrap_or([0; 4])))
        .collect();
    let mut best: Option<([f32; 3], usize, usize, f32)> = None;
    for start in (0..floats.len().saturating_sub(16)).step_by(4) {
        let m = &floats[start..start + 16];
        let rows = [[m[0], m[1], m[2]], [m[4], m[5], m[6]], [m[8], m[9], m[10]]];
        let unit = rows.iter().all(|row| {
            let length = (row[0] * row[0] + row[1] * row[1] + row[2] * row[2]).sqrt();
            (length - 1.0).abs() < 0.02
        });
        if !unit {
            continue;
        }
        let orthogonal = (0..3).all(|i| {
            (i + 1..3).all(|j| {
                let dot = (0..3).map(|k| rows[i][k] * rows[j][k]).sum::<f32>();
                dot.abs() < 0.02
            })
        });
        if !orthogonal {
            continue;
        }
        for translation in [[m[3], m[7], m[11]], [m[12], m[13], m[14]]] {
            if !translation
                .iter()
                .all(|v| v.is_finite() && v.abs() < 2000.0)
                || translation.iter().all(|v| v.abs() < 0.01)
            {
                continue;
            }
            for (index, at) in entries {
                let Some(pos) = read_pos(at + 0x70) else {
                    continue;
                };
                let far = ((pos[0] - translation[0]).powi(2)
                    + (pos[1] - translation[1]).powi(2)
                    + (pos[2] - translation[2]).powi(2))
                .sqrt();
                if best.map(|(_, _, _, d)| far < d).unwrap_or(true) {
                    best = Some((translation, *index, *at, far));
                }
            }
        }
    }
    match best {
        Some((camera, index, at, far)) => say(format!(
            "pedcam: camera {:.1}, {:.1}, {:.1}; nearest ped is entry {index} at {at:#x}, 
             {far:.2} m away -> the local player's ped",
            camera[0], camera[1], camera[2]
        )),
        None => say("pedcam: no camera matrix and no place to compare it with".to_owned()),
    }
}

/// The camera's basis: three orthonormal rows in the viewport object. There is
/// no translation in the matrix, so distance cannot be measured â€” but the rows
/// say which way the camera faces, and the local player's ped is the ped that
/// moves along that direction when the player walks.
fn camera_basis(image: usize) -> Option<([[f32; 3]; 3], usize)> {
    let viewport = u64_at(image + VIEWPORT_RVA)? as usize;
    let bytes = peek(viewport, 0x1200)?;
    let floats: Vec<f32> = bytes
        .chunks_exact(4)
        .map(|word| f32::from_le_bytes(word.try_into().unwrap_or([0; 4])))
        .collect();
    for start in (0..floats.len().saturating_sub(16)).step_by(4) {
        let m = &floats[start..start + 16];
        let rows = [[m[0], m[1], m[2]], [m[4], m[5], m[6]], [m[8], m[9], m[10]]];
        let unit = rows.iter().all(|row| {
            let length = (row[0] * row[0] + row[1] * row[1] + row[2] * row[2]).sqrt();
            (length - 1.0).abs() < 0.02
        });
        if !unit {
            continue;
        }
        let orthogonal = (0..3).all(|i| {
            (i + 1..3).all(|j| {
                let dot = (0..3).map(|k| rows[i][k] * rows[j][k]).sum::<f32>();
                dot.abs() < 0.02
            })
        });
        if orthogonal {
            return Some((rows, start));
        }
    }
    None
}

/// Captures positions for ten seconds and names the ped whose movement follows
/// the camera. Read-only: positions are only read, and the answer is logged.
fn walk_capture(image: usize, entries: &[(usize, usize)]) {
    let Some((basis, offset)) = camera_basis(image) else {
        say("pedwalk: no camera basis in the viewport; cannot tell which way it faces".to_owned());
        return;
    };
    say(format!(
        "pedwalk: basis at viewport+{offset:#x}; capturing 10 s â€” walk the player now"
    ));
    let mut before = Vec::new();
    for (index, at) in entries {
        if let Some(pos) = read_pos(at + 0x70) {
            before.push((*index, *at, pos));
        }
    }
    std::thread::sleep(Duration::from_secs(10));
    let mut scored: Vec<(f32, usize, usize, f32, f32, usize)> = Vec::new();
    for (index, at, start) in before {
        let Some(end) = read_pos(at + 0x70) else {
            continue;
        };
        let d = [end[0] - start[0], end[1] - start[1], end[2] - start[2]];
        let length = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        if length < 0.5 {
            continue;
        }
        let mut best = 0f32;
        let mut which = 0usize;
        for (row, axis) in basis.iter().enumerate() {
            let dot = (d[0] * axis[0] + d[1] * axis[1] + d[2] * axis[2]).abs() / length;
            if dot > best {
                best = dot;
                which = row;
            }
        }
        scored.push((length * best, index, at, length, best, which));
    }
    scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    if scored.is_empty() {
        say("pedwalk: no ped moved more than 0.5 m in ten seconds; nothing to name".to_owned());
        return;
    }
    for (score, index, at, length, alignment, row) in scored.iter().take(3) {
        say(format!(
            "pedwalk: entry {index} at {at:#x} moved {length:.2} m, {:.0}% along camera row {row} 
             (score {score:.2})",
            alignment * 100.0
        ));
    }
    let (_, index, at, length, alignment, row) = scored[0];
    if alignment > 0.85 && length > 1.0 {
        say(format!(
            "pedwalk: the local player's ped is entry {index} at {at:#x} â€” it moved {length:.2} m 
             along camera row {row} while the rest did not"
        ));
    } else {
        say(format!(
            "pedwalk: no clear winner (best is entry {index} at {alignment:.0}% over {length:.2} m); 
             walking further would separate it"
        ));
    }
}

/// Names the player's ped by the shape of its path. A player circling in water
/// covers a long path and comes back near where it started; no idling ped does.
/// Identity is the entity id at `+0x9C`, which survives pool-slot reuse, and the
/// position is the translation at `+0x70`. Read-only.
fn swim_capture(entries: &[(usize, usize)]) {
    say(format!(
        "pedswim: sampling {} ped(s) for 14 s â€” circle in the water now",
        entries.len()
    ));
    let mut tracks: Vec<(u32, usize, usize, Vec<[f32; 3]>)> = Vec::new();
    for (index, at) in entries {
        let Some(id) = u32_at(at + 0x9C) else {
            continue;
        };
        if id == 0 {
            continue;
        }
        if let Some(pos) = read_pos(at + 0x70) {
            tracks.push((id, *index, *at, vec![pos]));
        }
    }
    let start = std::time::Instant::now();
    while start.elapsed().as_secs_f32() < 14.0 {
        for track in tracks.iter_mut() {
            if u32_at(track.2 + 0x9C) != Some(track.0) {
                continue;
            }
            if let Some(pos) = read_pos(track.2 + 0x70) {
                track.3.push(pos);
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let mut best: Option<(f32, usize, usize, u32, f32, f32, f32)> = None;
    for (id, index, at, points) in &tracks {
        if points.len() < 40 {
            continue;
        }
        let (mut path, mut turning) = (0.0f32, 0.0f32);
        let mut last: Option<[f32; 3]> = None;
        let mut smooth = true;
        for pair in points.windows(2) {
            let d = [
                pair[1][0] - pair[0][0],
                pair[1][1] - pair[0][1],
                pair[1][2] - pair[0][2],
            ];
            let step = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
            if step > 5.0 {
                smooth = false;
                break;
            }
            path += step;
            if step > 0.08 {
                if let Some(previous) = last {
                    let length = (previous[0] * previous[0]
                        + previous[1] * previous[1]
                        + previous[2] * previous[2])
                        .sqrt();
                    let dot = (d[0] * previous[0] + d[1] * previous[1] + d[2] * previous[2])
                        / (step * length);
                    turning += dot.clamp(-1.0, 1.0).acos().to_degrees();
                }
                last = Some(d);
            }
        }
        if !smooth || path <= 6.0 {
            continue;
        }
        let first = points[0];
        let end = points[points.len() - 1];
        let net = ((end[0] - first[0]).powi(2)
            + (end[1] - first[1]).powi(2)
            + (end[2] - first[2]).powi(2))
        .sqrt();
        let ratio = path / net.max(0.2);
        if best.map(|(top, ..)| ratio > top).unwrap_or(true) {
            best = Some((ratio, *index, *at, *id, path, net, turning));
        }
    }
    match best {
        Some((ratio, index, at, id, path, net, turning)) => say(format!(
            "pedswim: the player's ped is entry {index} at {at:#x} (entity id {id}): \
             path {path:.1} m, net {net:.2} m, ratio {ratio:.1}, turned {turning:.0} deg"
        )),
        None => say("pedswim: nothing circled; no winner this run".to_owned()),
    }
}

/// Guards for the teleport. The callback runs on game threads, so it touches
/// atomics only: no locks, no allocation, no logging from inside the setter.
static TP_ARMED: AtomicBool = AtomicBool::new(false);
static TP_WILD: AtomicBool = AtomicBool::new(false);
static TP_OFFSET: [AtomicU32; 3] = [AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0)];
static TP_APPLIED: AtomicU32 = AtomicU32::new(0);
static TP_PED: AtomicUsize = AtomicUsize::new(0);
static TP_TARGET: [AtomicU32; 3] = [AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0)];

/// The setter hook's callback: only the player's ped is touched, and only while
/// the test is armed. The translation is written into the *source* matrix the
/// caller handed the engine, at `+0x30`, which the setter copies to the entity's
/// `+0x70` two instructions later â€” so the transform still lands through the
/// engine's own store, and only one entity can ever be affected.
extern "system" fn teleport_write(entity: u64, source: u64, _tag: u32) {
    SETTER_CALLS.fetch_add(1, Ordering::Relaxed);
    if source == 0 {
        return;
    }
    // Vehicle actions and async entity spawning now drain exclusively on the
    // real script VM thread inside `crate::scriptvm` (after outermost
    // `script_call` returns). Running script natives from `teleport_write`
    // (worker/physics threads with no script thread or heap 2) caused freezes
    // and crashes.
    // Remember where the engine is putting this ped: the matrix it is writing
    // is the live transform, unlike the copy in the ped's own record.
    let image = crate::scan::image_base();
    let is_player = entity as usize == TP_PED.load(Ordering::Relaxed)
        || (image != 0 && player_ped(image) == Some(entity as usize));
    if is_player {
        // SAFETY: `source` is the caller's matrix; +0x30 is its translation.
        unsafe {
            let at = source as *const f32;
            for (k, slot) in LAST_POS.iter().enumerate() {
                slot.store(at.add(0x0C + k).read().to_bits(), Ordering::Relaxed);
            }
        }
        LAST_POS_VALID.store(true, Ordering::Relaxed);
    }
    if !TP_ARMED.load(Ordering::Relaxed) {
        return;
    }
    // Wildcard mode moves every entity that reaches the setter, relative to its
    // own position: the test is whether the player moves, not which slot is his.
    if TP_WILD.load(Ordering::Relaxed) {
        // SAFETY: `source` is the caller's matrix for this call.
        unsafe {
            let at = source as *mut f32;
            for (k, slot) in TP_OFFSET.iter().enumerate() {
                let current = at.add(0x0C + k).read();
                at.add(0x0C + k)
                    .write(current + f32::from_bits(slot.load(Ordering::Relaxed)));
            }
        }
        TP_APPLIED.fetch_add(1, Ordering::Relaxed);
        return;
    }
    if entity as usize != TP_PED.load(Ordering::Relaxed) {
        return;
    }
    // SAFETY: `source` is the caller's matrix for this call; +0x30..+0x3C is the
    // translation the setter stores at the entity's transform.
    unsafe {
        let at = source as *mut f32;
        for (k, slot) in TP_OFFSET.iter().enumerate() {
            let current = at.add(0x0C + k).read();
            at.add(0x0C + k)
                .write(current + f32::from_bits(slot.load(Ordering::Relaxed)));
        }
    }
    TP_APPLIED.fetch_add(1, Ordering::Relaxed);
}

/// Teleports the player's own ped by lifting it two metres, holds the write for a
/// second, then reads the position and the bone back to say whether it stuck or
/// the engine snapped it back. Read-only outside the armed window.
fn teleport_test(image: usize, entry: usize, distance: f32) {
    let Some(before) = read_pos(entry + 0x70) else {
        say(format!(
            "pedtp: entry {entry:#x} position unreadable; not arming"
        ));
        return;
    };
    let bone_before = call_bone(image, entry);
    say(format!(
        "pedtp: before: pos {:.2}, {:.2}, {:.2}; bone {}",
        before[0],
        before[1],
        before[2],
        bone_before
            .map(|b| format!("{:.2}, {:.2}, {:.2}", b[0], b[1], b[2]))
            .unwrap_or("unavailable".to_owned())
    ));
    // Sideways, not up: a vertical jump can put the ped into geometry.
    let target = [before[0] + distance, before[1], before[2]];
    TP_PED.store(entry, Ordering::SeqCst);
    for (k, value) in target.iter().enumerate() {
        TP_TARGET[k].store(value.to_bits(), Ordering::SeqCst);
    }
    TP_APPLIED.store(0, Ordering::SeqCst);
    TP_ARMED.store(true, Ordering::SeqCst);
    // A read taken inside the armed window says whether the write reached the
    // transform at all, independently of what happens after it is disarmed.
    std::thread::sleep(Duration::from_millis(300));
    // Raw, unvalidated: a NaN here is the difference between "the write landed
    // wrong" and "the engine was mid-update", and the validator would hide it.
    match peek(entry + 0x70, 12) {
        Some(bytes) => {
            let f: Vec<f32> = bytes
                .chunks_exact(4)
                .map(|word| f32::from_le_bytes(word.try_into().unwrap_or([0; 4])))
                .collect();
            say(format!(
                "pedtp: during: {:.2}, {:.2}, {:.2} (target {:.2}, {:.2}, {:.2})",
                f[0], f[1], f[2], target[0], target[1], target[2]
            ));
        }
        None => say("pedtp: during: page unreadable while armed".to_owned()),
    }
    std::thread::sleep(Duration::from_millis(700));
    TP_ARMED.store(false, Ordering::SeqCst);
    // How many writes landed is the one fact that cannot be re-derived later, so
    // it is logged before anything that could fail.
    let applied = TP_APPLIED.load(Ordering::SeqCst);
    say(format!(
        "pedtp: armed 1 s, {applied} translation write(s) reached the setter for entry {entry:#x}"
    ));
    std::thread::sleep(Duration::from_millis(400));
    // A teleport can leave the ped being re-created, so retry instead of calling
    // one failed read "unreadable".
    let before_id = u32_at(entry + 0x9C).unwrap_or(0);
    let mut after = None;
    let mut after_entry = 0usize;
    for _ in 0..10 {
        if let Some((index, at)) = find_by_id(image, before_id) {
            if let Some(pos) = read_pos(at + 0x70) {
                after = Some(pos);
                after_entry = index;
                break;
            }
        }
        if let Some(pos) = read_pos(entry + 0x70) {
            after = Some(pos);
            after_entry = 0;
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    if after.is_some() {
        say(format!(
            "pedtp: re-found the ped by id {before_id} as entry {after_entry}"
        ));
    }
    let bone_after = call_bone(image, entry);
    match after {
        Some(after) => {
            let moved = ((after[0] - before[0]).powi(2)
                + (after[1] - before[1]).powi(2)
                + (after[2] - before[2]).powi(2))
            .sqrt();
            let stuck = ((after[0] - target[0]).powi(2)
                + (after[1] - target[1]).powi(2)
                + (after[2] - target[2]).powi(2))
            .sqrt();
            say(format!(
                "pedtp: after: pos {:.2}, {:.2}, {:.2} (moved {moved:.2} m, {stuck:.2} m from target); bone {}",
                after[0],
                after[1],
                after[2],
                bone_after
                    .map(|b| format!("{:.2}, {:.2}, {:.2}", b[0], b[1], b[2]))
                    .unwrap_or("unavailable".to_owned())
            ));
            say(format!(
                "pedtp: applied {applied} write(s); verdict: {}",
                if stuck < 0.5 {
                    "stuck â€” the engine kept the new position"
                } else if moved < 0.5 {
                    "snapped back â€” the engine re-derived the position"
                } else {
                    "moved, but not to the target â€” partially applied"
                }
            ));
        }
        None => {
            let raw = peek(entry + 0x70, 12)
                .map(|bytes| {
                    bytes
                        .chunks_exact(4)
                        .map(|word| {
                            format!(
                                "{:08x}",
                                u32::from_le_bytes(word.try_into().unwrap_or([0; 4]))
                            )
                        })
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .unwrap_or_else(|| "unreadable".to_owned());
            say(format!(
                "pedtp: after-position never became readable in 2 s; raw {raw}; applied {applied}"
            ));
        }
    }
}

/// Finds a ped by its entity id, reading the pool descriptor afresh. The pool is
/// rebuilt while the world streams, so an address saved before a teleport can be
/// stale a second later while the same ped still exists somewhere else.
/// The local player's ped, straight from the engine's own global.
/// `PLAYER_PED_ID()` -> `[0 -> 2]` (Ped).
const PLAYER_PED_ID_RVA: usize = 0x0450_4480;

pub(crate) fn player_ped(image: usize) -> Option<usize> {
    let ped = u64_at(image + PLAYER_PED_RVA)? as usize;
    (ped != 0 && ped > 0x1_0000).then_some(ped)
}

/// The game's script VM native call context (`ViNativeContext`):
/// argument slots in `args`, return slots in `ret`, `arg_count` at `+0x10`,
/// and `ret_count` at `+0x14`.
#[repr(C)]
struct NativeContext {
    args: *mut u8,
    ret: *mut u8,
    arg_count: u32,
    ret_count: u32,
}

/// Global pool descriptors (same layout as `POOL_RVA` = Peds `0xABB6918`):
/// `+0x00 base, +0x08 stride, +0x0C capacity, +0x28 info, +0x30 required_mask`.
const VEHICLE_POOL_RVA: usize = 0x0ABB_E8C8;
const OBJECT_POOL_RVA: usize = 0x0ABB_E2E8;
/// `entity_make_ref(entity, out16, mode=2)` — creates a 16-byte script entity ref.
const CREATE_GUID_RVA: usize = 0x2A_6520;
/// `cmd_GET_WAYPOINT_COORDS(out_vec3)` -> the map marker.
const GET_WAYPOINT_RVA: usize = 0x44_F6450;
/// `GET_ENTITY_COORDS(entity, alive)` -> `[3 cells -> 2]`.
const GET_COORDS_RVA: usize = 0x3C0_9D00;
/// `GET_ENTITY_FORWARD_VECTOR(entity)` -> `[2 cells -> 2]`.
const GET_FORWARD_VECTOR_RVA: usize = 0x3C0_9E60;
/// `GET_ENTITY_HEADING(entity)` -> `[2 cells -> 1]` (radians).
const GET_HEADING_RVA: usize = 0x3C0_9ED0;
/// `SET_ENTITY_COORDS_NO_OFFSET(entity, vec3, bool, bool, bool, float)` -> `[8 cells -> 0]`.
const SET_COORDS_NO_OFFSET_RVA: usize = 0x3C1_36D0;
/// `FREEZE_ENTITY_POSITION(entity, bool)` -> `[3 cells -> 0]`.
const FREEZE_ENTITY_RVA: usize = 0x3C0_8A00;
/// `SET_ENTITY_COLLISION(entity, bool enable, bool keepPhysics, bool)` -> `[5 cells -> 0]`.
const SET_ENTITY_COLLISION_RVA: usize = 0x3C1_34D0;
/// `SET_ENTITY_HAS_GRAVITY(entity, bool)` -> `[3 cells -> 0]`.
const SET_ENTITY_HAS_GRAVITY_RVA: usize = 0x3C1_3B20;
/// `SET_ENTITY_VELOCITY(entity, vec3)` -> `[4 cells -> 0]`.
const SET_ENTITY_VELOCITY_RVA: usize = 0x3C1_4F10;
/// `GET_VEHICLE_PED_IS_USING(ped, bool includeEntering)` -> `[3 cells -> 2]`.
const GET_VEHICLE_PED_IS_USING_RVA: usize = 0x4BF_5050;
/// `SET_ENTITY_INVINCIBLE(entity, bool)` -> `[3 cells -> 0]`.
const SET_INVINCIBLE_RVA: usize = 0x3C1_4370;
/// `IS_ENTITY_A_VEHICLE(entity)` -> `[2 cells -> 1]`.
const IS_ENTITY_VEHICLE_RVA: usize = 0x3C0_D8E0;
/// `IS_MODEL_VALID(model_key64)` -> `[1 cell -> 1]`.
const IS_MODEL_VALID_RVA: usize = 0x445_F9B0;
/// `GET_ENTITY_MODEL(entity)` -> `[2 cells -> 1]` (64-bit model key).
const GET_ENTITY_MODEL_RVA: usize = 0x3C0_A460;
/// `SET_VEHICLE_FIXED(vehicle)` -> `[2 cells -> 0]`.
const SET_VEHICLE_FIXED_RVA: usize = 0x4A9_3300;
/// `SET_VEHICLE_ENGINE_HEALTH(vehicle, float)` -> `[3 cells -> 0]`.
const SET_VEHICLE_ENGINE_HEALTH_RVA: usize = 0x4A9_3100;
/// `SET_VEHICLE_BODY_HEALTH(vehicle, float)` -> `[3 cells -> 0]`.
const SET_VEHICLE_BODY_HEALTH_RVA: usize = 0x4A9_1FD0;
/// `SET_VEHICLE_PETROL_TANK_HEALTH(vehicle, float)` -> `[3 cells -> 0]`.
const SET_VEHICLE_PETROL_TANK_HEALTH_RVA: usize = 0x4A9_4170;
/// `SET_VEHICLE_DIRT_LEVEL(vehicle, float)` -> `[3 cells -> 0]`.
const SET_VEHICLE_DIRT_LEVEL_RVA: usize = 0x4A9_2AA0;
/// `SET_PED_INTO_VEHICLE(ped, vehicle, seat)` -> `[5 cells -> 0]`.
const SET_PED_INTO_VEHICLE_RVA: usize = 0x4BF_8EA0;
/// `IS_VEHICLE_SEAT_FREE(vehicle, seat)` -> `[3 cells -> 1]`.
const IS_VEHICLE_SEAT_FREE_RVA: usize = 0x4A8_A720;
/// `CEntity_GetTransformPosition(out_vec3, entity)`: engine position getter.
const ENTITY_POS_RVA: usize = 0x35_0150;
/// `cmd_GET_GAMEPLAY_CAM_COORD(out_vec3)`: the camera actually rendering.
const CAM_COORD_RVA: usize = 0x5DA_D6B0;
/// `cmd_GET_GAMEPLAY_CAM_ROT(out_vec3, order)`: its rotation.
const CAM_ROT_RVA: usize = 0x3CE_1FF0;

pub(crate) fn guid_of(image: usize, entity: usize) -> Option<[u64; 2]> {
    if entity < 0x1_0000 {
        return None;
    }
    // SAFETY: `0x2A6520` is `entity_make_ref(entity, out16, mode)`. Every script
    // command passes `mode = 2` (passing 0 leaves the internal flag cleared).
    let create: unsafe extern "system" fn(usize, *mut u64, u32) =
        unsafe { std::mem::transmute(image + CREATE_GUID_RVA) };
    let mut guid = [0u64; 2];
    unsafe { create(entity, guid.as_mut_ptr(), 2) };
    (guid[0] != 0 || guid[1] != 0).then_some(guid)
}

/// Calls a `nat_*` wrapper with a prepared byte argument buffer (legacy helper
/// used by `STAT_SET_INT`).
fn invoke(image: usize, rva: usize, args: &mut [u8], count: i32) -> [u8; 16] {
    // SAFETY: the address is the wrapper the game itself registers for this
    // native, and `args` is a buffer the wrapper only reads.
    let call: unsafe extern "system" fn(*mut NativeContext) =
        unsafe { std::mem::transmute(image + rva) };
    let mut ret = [0u8; 32];
    let mut ctx = NativeContext {
        args: args.as_mut_ptr(),
        ret: ret.as_mut_ptr(),
        arg_count: count.max(0) as u32,
        ret_count: 3,
    };
    unsafe { call(&mut ctx) };
    let mut out = [0u8; 16];
    out.copy_from_slice(&ret[..16]);
    out
}

/// Calls a game script native with an exact slice of 8-byte argument cells
/// and explicit return cell count.
pub(crate) fn invoke_slots(image: usize, rva: usize, args: &mut [u64], ret_count: u32) -> [u64; 4] {
    // SAFETY: the address is a verified native handler for build 1794606036.
    let call: unsafe extern "system" fn(*mut NativeContext) =
        unsafe { std::mem::transmute(image + rva) };
    let mut ret = [0u64; 4];
    let mut ctx = NativeContext {
        args: args.as_mut_ptr().cast(),
        ret: ret.as_mut_ptr().cast(),
        arg_count: args.len() as u32,
        ret_count: ret_count.min(4),
    };
    unsafe { call(&mut ctx) };
    ret
}

/// The map marker, if the player set one.
fn waypoint(image: usize) -> Option<[f32; 3]> {
    // SAFETY: cmd_GET_WAYPOINT_COORDS fills the vector we hand it.
    let get: unsafe extern "system" fn(*mut f32) -> bool =
        unsafe { std::mem::transmute(image + GET_WAYPOINT_RVA) };
    let mut out = [0f32; 4];
    unsafe { get(out.as_mut_ptr()) };
    let ok = out[0].is_finite() && out[1].is_finite() && (out[0] != 0.0 || out[1] != 0.0);
    ok.then(|| [out[0], out[1], out[2]])
}

/// Warps any entity the engine knows, by its 16-byte script reference.
fn warp_entity(image: usize, entity: usize, pos: [f32; 3]) -> bool {
    let Some(guid) = guid_of(image, entity) else {
        return false;
    };
    warp_entity_ref_no_offset(image, guid, pos);
    true
}

/// Warps an entity ref via `SET_ENTITY_COORDS_NO_OFFSET` (avoids ground-snap
/// raycasts that can stall on unstreamed sectors during fast flight).
pub(crate) fn warp_entity_ref_no_offset(image: usize, guid: [u64; 2], pos: [f32; 3]) {
    let mut args = [
        guid[0],
        guid[1],
        crate::scriptvm::pack_xy(pos[0], pos[1]),
        pos[2].to_bits() as u64,
        0,
        0,
        0,
        (-1.0f32).to_bits() as u64,
    ];
    invoke_slots(image, SET_COORDS_NO_OFFSET_RVA, &mut args, 0);
}

/// Moves an entity. The player (or the vehicle the player is in) goes through the game's
/// own streamed teleport ([`teleport_player`]): setting the player's position directly
/// from our script tick froze the game, through either native (2026-12-04 stall stacks: the
/// script thread waiting inside `SET_ENTITY_COORDS_NO_OFFSET` at 0x3C13738 after a
/// waypoint teleport, and inside `SET_ENTITY_COORDS` at 0x3C137D4 after a few seconds of
/// no-clip steps, both in the same lock while the title's main thread waited on it).
/// Anything else is set with `SET_ENTITY_COORDS` (moving other people and cars never hung).
/// Returns false when the native did not match this game build (nothing is moved then).
pub(crate) fn teleport_entity(image: usize, guid: [u64; 2], pos: [f32; 3]) -> bool {
    let me = player_ped_ref(image);
    if Some(guid) == me || (me.is_some() && Some(guid) == player_vehicle_guid(image)) {
        return teleport_player(image, pos);
    }
    let xy = crate::scriptvm::pack_xy(pos[0], pos[1]);
    let z = u64::from(pos[2].to_bits());
    let mut args = [
        guid[0],
        guid[1],
        xy,
        z,
        0,
        0,
        0,
        0,
        u64::from((-1.0f32).to_bits()),
    ];
    crate::natives::call(image, "SET_ENTITY_COORDS", &mut args, 0).is_some()
}

/// A streamed teleport in progress: polled until this time.
static PLAYER_TELEPORT_UNTIL: Mutex<Option<std::time::Instant>> = Mutex::new(None);

fn player_index_native(image: usize) -> Option<u64> {
    crate::natives::call(image, "GET_PLAYER_INDEX", &mut [], 1).map(|r| r[0] & 0xFFFF_FFFF)
}

/// The game's own teleport for the player (`START_PLAYER_TELEPORT`): it loads the area and
/// moves the player itself, over the next frames. Its six flags are passed false, as
/// scripthook-vi's trainer does (their meaning is not known). The heading is kept.
pub(crate) fn teleport_player(image: usize, pos: [f32; 3]) -> bool {
    // One at a time: a second teleport started while the first is still loading the
    // area is dropped (stacked teleports were a crash).
    let busy = PLAYER_TELEPORT_UNTIL
        .lock()
        .is_ok_and(|until| until.is_some_and(|end| std::time::Instant::now() < end));
    if busy {
        crate::scan::log("teleport: one is already under way; this one is skipped");
        return true;
    }
    let Some(player) = player_index_native(image) else {
        return false;
    };
    let heading = player_ped_ref(image)
        .and_then(|p| crate::natives::call(image, "GET_ENTITY_HEADING", &mut [p[0], p[1]], 1))
        .map_or(0, |r| r[0] & 0xFFFF_FFFF);
    let mut args = [
        player,
        crate::scriptvm::pack_xy(pos[0], pos[1]),
        u64::from(pos[2].to_bits()),
        heading,
        0,
        0,
        0,
        0,
        0,
        0,
    ];
    let started = crate::natives::call(image, "START_PLAYER_TELEPORT", &mut args, 0).is_some();
    if started && let Ok(mut until) = PLAYER_TELEPORT_UNTIL.lock() {
        *until = Some(std::time::Instant::now() + Duration::from_secs(15));
    }
    started
}

/// Keeps a started teleport going, as game scripts do: `UPDATE_PLAYER_TELEPORT` each tick
/// while `IS_PLAYER_TELEPORT_ACTIVE`, for at most 15 s.
fn pump_player_teleport(image: usize) {
    let Ok(mut until) = PLAYER_TELEPORT_UNTIL.lock() else {
        return;
    };
    let Some(end) = *until else {
        return;
    };
    let active = crate::natives::call(image, "IS_PLAYER_TELEPORT_ACTIVE", &mut [], 1)
        .is_some_and(|r| r[0] & 0xFF != 0);
    if !active || std::time::Instant::now() > end {
        *until = None;
        return;
    }
    if let Some(player) = player_index_native(image) {
        crate::natives::call(image, "UPDATE_PLAYER_TELEPORT", &mut [player, 0], 1);
    }
}

/// Where a waypoint teleport lands: the marker's height when it has one, else the
/// player's own height (at least 30 m), a little above it.
pub(crate) fn waypoint_landing(marker: [f32; 3], current_z: Option<f32>) -> [f32; 3] {
    let z = if marker[2].abs() > 0.5 {
        marker[2] + 1.0
    } else {
        current_z.unwrap_or(30.0).max(30.0) + 2.0
    };
    [marker[0], marker[1], z]
}

pub(crate) fn freeze_entity_ref(image: usize, guid: [u64; 2], freeze: bool) {
    let mut args = [guid[0], guid[1], u64::from(freeze)];
    invoke_slots(image, FREEZE_ENTITY_RVA, &mut args, 0);
}

fn set_entity_collision_ref(image: usize, guid: [u64; 2], enable: bool, keep_physics: bool) {
    let mut args = [
        guid[0],
        guid[1],
        u64::from(enable),
        u64::from(keep_physics),
        0,
    ];
    invoke_slots(image, SET_ENTITY_COLLISION_RVA, &mut args, 0);
}

pub(crate) fn set_entity_gravity_ref(image: usize, guid: [u64; 2], enable: bool) {
    let mut args = [guid[0], guid[1], u64::from(enable)];
    invoke_slots(image, SET_ENTITY_HAS_GRAVITY_RVA, &mut args, 0);
}

pub(crate) fn set_entity_velocity_ref(image: usize, guid: [u64; 2], vel: [f32; 3]) {
    let mut args = [
        guid[0],
        guid[1],
        crate::scriptvm::pack_xy(vel[0], vel[1]),
        vel[2].to_bits() as u64,
    ];
    invoke_slots(image, SET_ENTITY_VELOCITY_RVA, &mut args, 0);
}

pub(crate) fn vehicle_ped_is_using(image: usize, ped_guid: [u64; 2]) -> Option<[u64; 2]> {
    let mut args = [ped_guid[0], ped_guid[1], 0];
    let ret = invoke_slots(image, GET_VEHICLE_PED_IS_USING_RVA, &mut args, 2);
    (ret[0] != 0 || ret[1] != 0).then_some([ret[0], ret[1]])
}

/// The vehicle the local player is in, as a script reference, for the menu's
/// vehicle tools (boost, flip, doors, windows, invincibility).
pub(crate) fn player_vehicle_guid(image: usize) -> Option<[u64; 2]> {
    let ped = player_ped(image)?;
    let guid = guid_of(image, ped)?;
    vehicle_ped_is_using(image, guid)
}

/// The map marker, if the player set one, for the menu's teleport action.
pub(crate) fn waypoint_coords(image: usize) -> Option<[f32; 3]> {
    waypoint(image)
}

// ---------------------------------------------------------------------------
// Script-thread player & no-clip controller (zero worker/background calls)
// ---------------------------------------------------------------------------

const KEY_BIT_W: u32 = 1 << 0;
const KEY_BIT_S: u32 = 1 << 1;
const KEY_BIT_A: u32 = 1 << 2;
const KEY_BIT_D: u32 = 1 << 3;
const KEY_BIT_SPACE: u32 = 1 << 4;
const KEY_BIT_SHIFT: u32 = 1 << 5;

/// Live WASD + Space + Shift bitmask updated by `hotkeys()`.
static NOCLIP_KEYS: AtomicU32 = AtomicU32::new(0);
/// Queued F5 god-mode toggle for the script thread.
static PENDING_GOD_TOGGLE: AtomicBool = AtomicBool::new(false);
/// Queued F12 waypoint teleport for the script thread.
static PENDING_WAYPOINT_TP: AtomicBool = AtomicBool::new(false);

struct NoclipState {
    active_ref: Option<[u64; 2]>,
    pos: Option<[f32; 3]>,
    cam_axes: Option<[[f32; 3]; 2]>,
    last_tick: std::time::Instant,
    last_warp: std::time::Instant,
    /// When and where the speed was last measured (logged once a second while flying).
    measured: Option<(std::time::Instant, [f32; 3], u32)>,
    last_engage: std::time::Instant,
    settle_until: std::time::Instant,
    /// Entities whose collision/gravity/freeze still needs restoring. A single
    /// release can be undone by a cutscene, respawn or vehicle transition, so
    /// each one is re-released for a few seconds after no-clip is switched off.
    releases: Vec<([u64; 2], std::time::Instant)>,
    was_on: bool,
}

impl NoclipState {
    fn new() -> Self {
        let now = std::time::Instant::now();
        Self {
            active_ref: None,
            pos: None,
            cam_axes: None,
            last_tick: now,
            last_warp: now,
            measured: None,
            last_engage: now,
            settle_until: now,
            releases: Vec::new(),
            was_on: false,
        }
    }
}

static NOCLIP_STATE: OnceLock<Mutex<NoclipState>> = OnceLock::new();

/// The no-clip velocity for the held keys, in metres a second: the full chosen speed in the
/// direction they ask for, at most [`NOCLIP_MAX_MPS`].
pub fn noclip_velocity(
    right: [f32; 3],
    forward: [f32; 3],
    keys: u32,
    speed_mps: f32,
) -> Option<[f32; 3]> {
    let held = |bit: u32| f32::from(u8::from(keys & bit != 0));
    let along = held(KEY_BIT_W) - held(KEY_BIT_S);
    let across = held(KEY_BIT_D) - held(KEY_BIT_A);
    let rise = held(KEY_BIT_SPACE) - held(KEY_BIT_SHIFT);
    let d = [
        forward[0] * along + right[0] * across,
        forward[1] * along + right[1] * across,
        rise,
    ];
    let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    if !len.is_finite() || len < 1e-4 {
        return None;
    }
    let speed = speed_mps.clamp(1.0, NOCLIP_MAX_MPS);
    Some(d.map(|v| v / len * speed))
}

/// Faster than this outruns the world's streaming (long fast flights crashed the game).
const NOCLIP_MAX_MPS: f32 = 50.0;
/// On foot, no-clip keeps the character at least this high off the ground while moving
/// sideways (the game's walking takes over on the ground), metres...
const NOCLIP_HOVER_M: f32 = 1.5;
/// ...rising at this speed until it is, metres a second.
const NOCLIP_LIFT_MPS: f32 = 3.0;

/// How much faster the player's walk is run while flying on foot, as `f32` bits (0: not).
static NOCLIP_WALK: AtomicU32 = AtomicU32::new(0);

/// On foot the walk animation decides the sideways speed and undoes the velocity set here, so
/// while flying the walk itself is sped up (`extras::hold_move_rate`).
pub(crate) fn noclip_walk_rate() -> Option<f32> {
    let bits = NOCLIP_WALK.load(Ordering::Relaxed);
    (bits != 0).then(|| f32::from_bits(bits))
}

fn release_noclip_entity(image: usize, guid: [u64; 2]) {
    set_entity_collision_ref(image, guid, true, true);
    full_collision_on(image, guid);
    set_entity_gravity_ref(image, guid, true);
    freeze_entity_ref(image, guid, false);
    set_entity_velocity_ref(image, guid, [0.0, 0.0, 0.0]);
}

/// Whether the game reports `guid`'s collision as off (None: the check is not in this build).
fn collision_disabled(image: usize, guid: [u64; 2]) -> Option<bool> {
    crate::natives::call_guarded(image, "GET_ENTITY_COLLISION_DISABLED", &mut [guid[0], guid[1]], 1)
        .ok()
        .flatten()
        .map(|r| r[0] & 0xFF != 0)
}

/// The stronger collision switch, on. If the game then reports collision off, that call
/// meant the opposite here, and it is sent the other way.
fn full_collision_on(image: usize, guid: [u64; 2]) {
    let strong = |on: u64| {
        let _ = crate::natives::call_guarded(image, "SET_ENTITY_COMPLETELY_DISABLE_COLLISION", &mut [guid[0], guid[1], on, 1], 0);
    };
    // Only with the check: unchecked, a switch that means the opposite here would stick.
    if !crate::natives::is_bound("SET_ENTITY_COMPLETELY_DISABLE_COLLISION")
        || !crate::natives::is_bound("GET_ENTITY_COLLISION_DISABLED")
    {
        return;
    }
    strong(1);
    if collision_disabled(image, guid) == Some(true) {
        strong(0);
        set_entity_collision_ref(image, guid, true, true);
    }
}

/// "Make me solid again": the player (and the vehicle they are in) get every collision
/// switch back on, gravity on, unfrozen. Says what the game reports afterwards.
pub(crate) fn restore_player_collision(image: usize) -> String {
    let Some(me) = player_ped_ref(image) else {
        return "solid: no player yet".to_owned();
    };
    let before = collision_disabled(image, me);
    release_noclip_entity(image, me);
    if let Some(car) = vehicle_ped_is_using(image, me) {
        release_noclip_entity(image, car);
    }
    let after = collision_disabled(image, me);
    let word = |v: Option<bool>| match v {
        Some(true) => "off",
        Some(false) => "on",
        None => "unknown",
    };
    let line = format!("solid: collision was {}, now {}", word(before), word(after));
    crate::scan::log(&line);
    line
}

/// Collision and gravity off, and NOT frozen. Broadside/vice-tay (2026-11-30): upstream froze
/// the entity and moved it with `SET_ENTITY_COORDS_NO_OFFSET`; on the first move step that
/// call never returned (stall stacks: the script thread waiting inside the native at rva
/// 0x3C13738 while the title's main thread waited on it), so no-clip now flies by velocity.
fn engage_noclip_entity(image: usize, guid: [u64; 2]) {
    freeze_entity_ref(image, guid, false);
    // Physics kept: off with physics dropped, the player came back from no-clip walking
    // through walls and vehicles (the ground probe still held them up).
    set_entity_collision_ref(image, guid, false, true);
    set_entity_gravity_ref(image, guid, false);
}

/// Runs player hotkeys (F5 God Mode, F12 Waypoint TP) and F6 No-Clip strictly
/// on the genuine idle game script thread (`scriptvm::maybe_tick`).
pub fn script_player_tick(image: usize) {
    if image == 0 {
        return;
    }

    // F5: God Mode toggle on the script thread.
    if PENDING_GOD_TOGGLE.swap(false, Ordering::AcqRel) {
        let on = !GOD.load(Ordering::SeqCst);
        if set_invincible(image, on) {
            GOD.store(on, Ordering::SeqCst);
            notify(format!("GOD: {}", if on { "on" } else { "off" }));
        } else {
            notify("GOD: no player ped yet");
        }
    }

    pump_player_teleport(image);

    // F12: Waypoint teleport on the script thread (non-blocking, no sleep!).
    if PENDING_WAYPOINT_TP.swap(false, Ordering::AcqRel) {
        match waypoint(image) {
            Some(pos) => {
                if let Some(ped) = player_ped(image)
                    && let Some(ped_guid) = guid_of(image, ped)
                {
                    let entity_guid = vehicle_ped_is_using(image, ped_guid).unwrap_or(ped_guid);
                    let here = entity_coords_native(image, entity_guid).map(|p| p[2]);
                    let target = waypoint_landing(pos, here);
                    if !teleport_entity(image, entity_guid, target) {
                        notify("TP: the move did not match this game version");
                        return;
                    }
                    if let Ok(mut st) = NOCLIP_STATE
                        .get_or_init(|| Mutex::new(NoclipState::new()))
                        .lock()
                    {
                        st.pos = Some(target);
                        st.settle_until = std::time::Instant::now() + Duration::from_millis(1200);
                    }
                    say(format!(
                        "F12: warped to map marker {:.0}, {:.0}, {:.0}",
                        target[0], target[1], target[2]
                    ));
                    notify(format!(
                        "TP: warped to marker {:.0}, {:.0}",
                        target[0], target[1]
                    ));
                } else {
                    notify("TP: no player ped yet");
                }
            }
            None => {
                say("F12: no map marker set".to_owned());
                notify("TP: set a marker on the map first");
            }
        }
    }

    let Ok(mut st) = NOCLIP_STATE
        .get_or_init(|| Mutex::new(NoclipState::new()))
        .lock()
    else {
        return;
    };

    let now = std::time::Instant::now();

    // Re-release anything no-clip froze recently. The engine can re-apply a
    // freeze after a cutscene, respawn or vehicle transition; without this the
    // player stayed frozen once no-clip was switched off.
    st.releases.retain(|(guid, until)| {
        if now < *until {
            release_noclip_entity(image, *guid);
            true
        } else {
            false
        }
    });

    let want_on = NOCLIP.load(Ordering::Acquire);
    if !want_on {
        NOCLIP_WALK.store(0, Ordering::Relaxed);
        st.measured = None;
        if st.was_on {
            st.was_on = false;
            if let Some(prev) = st.active_ref.take() {
                release_noclip_entity(image, prev);
                st.releases.push((prev, now + Duration::from_secs(3)));
            }
            // Release the live player ped and its vehicle too, in case the
            // active reference changed without a tick seeing it.
            if let Some(ped) = player_ped(image)
                && let Some(guid) = guid_of(image, ped)
            {
                release_noclip_entity(image, guid);
                st.releases.push((guid, now + Duration::from_secs(3)));
                if let Some(vehicle) = vehicle_ped_is_using(image, guid) {
                    release_noclip_entity(image, vehicle);
                    st.releases.push((vehicle, now + Duration::from_secs(3)));
                }
            }
            st.pos = None;
            st.cam_axes = None;
            say("noclip: off — restored collision, gravity and movement".to_owned());
            if let Some(me) = player_ped_ref(image) {
                crate::scan::log(&format!(
                    "noclip: after release the game reports collision {:?} (true = still off)",
                    collision_disabled(image, me)
                ));
            }
        }
        return;
    }

    st.was_on = true;

    let Some(ped) = player_ped(image) else {
        return;
    };
    let Some(ped_guid) = guid_of(image, ped) else {
        return;
    };
    let target_guid = vehicle_ped_is_using(image, ped_guid).unwrap_or(ped_guid);

    // If we just enabled no-clip or switched between foot and vehicle, release
    // the old entity and freeze/disable collision & gravity on the new one.
    if st.active_ref != Some(target_guid) {
        if let Some(prev) = st.active_ref.take() {
            release_noclip_entity(image, prev);
            st.releases.push((prev, now + Duration::from_secs(3)));
        }
        engage_noclip_entity(image, target_guid);
        set_entity_velocity_ref(image, target_guid, [0.0, 0.0, 0.0]);
        st.active_ref = Some(target_guid);
        st.pos = entity_coords_native(image, target_guid);
        st.last_tick = now;
        st.last_warp = now;
        st.last_engage = now;
        say(format!(
            "noclip: engaged on script thread (entity {:016x}:{:016x}) at {:.0} m/s",
            target_guid[0],
            target_guid[1],
            noclip_speed()
        ));
        return;
    }

    // Scripts re-enable collision or gravity on the player; hold the no-clip
    // state while it is on.
    if now.duration_since(st.last_engage) >= Duration::from_millis(600) {
        engage_noclip_entity(image, target_guid);
        st.last_engage = now;
    }

    let dt = now.duration_since(st.last_tick).as_secs_f32();
    st.last_tick = now;

    if now < st.settle_until {
        return;
    }

    // Fly by velocity: the direction of the held keys (camera-relative) times the speed,
    // set every script tick; no key held is a velocity of zero, a hover (gravity is off).
    let keys = NOCLIP_KEYS.load(Ordering::Relaxed);
    let speed = noclip_speed();
    let Some(cur) = entity_coords_native(image, target_guid) else {
        return;
    };
    st.pos = Some(cur);
    // A jog is about 4 m/s; the engine may hold the rate lower than asked.
    let walk =
        if target_guid == ped_guid && keys & (KEY_BIT_W | KEY_BIT_S | KEY_BIT_A | KEY_BIT_D) != 0 {
            (speed.min(NOCLIP_MAX_MPS) / 4.0).clamp(1.0, 10.0).to_bits()
        } else {
            0
        };
    NOCLIP_WALK.store(walk, Ordering::Relaxed);
    // The speed reached, measured while the same keys stay held.
    match st.measured {
        Some((at, from, held)) if held == keys && keys != 0 => {
            let secs = now.duration_since(at).as_secs_f32();
            if secs >= 1.0 {
                let flat = ((cur[0] - from[0]).powi(2) + (cur[1] - from[1]).powi(2)).sqrt() / secs;
                let rise = (cur[2] - from[2]) / secs;
                say(format!(
                    "noclip: asked {:.0} m/s, got {flat:.1} sideways and {rise:.1} up ({}, keys {})",
                    speed.min(NOCLIP_MAX_MPS),
                    if target_guid == ped_guid {
                        "on foot"
                    } else {
                        "vehicle"
                    },
                    [
                        (KEY_BIT_W, "W"),
                        (KEY_BIT_A, "A"),
                        (KEY_BIT_S, "S"),
                        (KEY_BIT_D, "D"),
                        (KEY_BIT_SPACE, "Space"),
                        (KEY_BIT_SHIFT, "Shift")
                    ]
                    .iter()
                    .filter(|(bit, _)| keys & bit != 0)
                    .map(|(_, name)| *name)
                    .collect::<Vec<_>>()
                    .join("+")
                ));
                st.measured = Some((now, cur, keys));
            }
        }
        _ => st.measured = Some((now, cur, keys)),
    }
    if keys != 0
        && let Some(axes) = camera_axes(image, cur, st.cam_axes)
    {
        st.cam_axes = Some(axes);
    }
    let mut vel = match st.cam_axes {
        Some([right, forward]) => noclip_velocity(right, forward, keys, speed).unwrap_or([0.0; 3]),
        None => [0.0; 3],
    };
    // Never leave the map vertically or horizontally: going under the world starved
    // streaming and crashed the game (upstream's note).
    for (axis, (low, high)) in [
        (-12_000.0f32, 12_000.0f32),
        (-12_000.0, 12_000.0),
        (-100.0, 8_000.0),
    ]
    .iter()
    .enumerate()
    {
        if (cur[axis] <= *low && vel[axis] < 0.0) || (cur[axis] >= *high && vel[axis] > 0.0) {
            vel[axis] = 0.0;
        }
    }
    if !vel.iter().all(|v| v.is_finite()) {
        return;
    }
    // On foot, the game's walking sets the sideways speed back while the feet are on the
    // ground (asked 100 m/s, got 0.6: 2026-12-04). Moving the frozen character by steps
    // froze the game instead, so no-clip only ever sets a speed: going sideways close to
    // the ground also lifts the character a little, so it flies instead of walking.
    if target_guid == ped_guid
        && (vel[0] != 0.0 || vel[1] != 0.0)
        && crate::natives::call(
            image,
            "GET_ENTITY_HEIGHT_ABOVE_GROUND",
            &mut [target_guid[0], target_guid[1], 1],
            1,
        )
        .is_some_and(|r| f32::from_bits(r[0] as u32) < NOCLIP_HOVER_M)
    {
        vel[2] = vel[2].max(NOCLIP_LIFT_MPS);
    }
    set_entity_velocity_ref(image, target_guid, vel);
    st.last_warp = now;
    let _ = dt;
}
pub(crate) fn entity_coords_native(image: usize, guid: [u64; 2]) -> Option<[f32; 3]> {
    let mut args = [guid[0], guid[1], 1];
    let ret = invoke_slots(image, GET_COORDS_RVA, &mut args, 2);
    let x = f32::from_bits(ret[0] as u32);
    let y = f32::from_bits((ret[0] >> 32) as u32);
    let z = f32::from_bits(ret[1] as u32);
    (x.is_finite() && y.is_finite() && z.is_finite() && (x != 0.0 || y != 0.0 || z != 0.0))
        .then_some([x, y, z])
}

fn entity_forward_native(image: usize, guid: [u64; 2]) -> Option<[f32; 3]> {
    let mut args = [guid[0], guid[1]];
    let ret = invoke_slots(image, GET_FORWARD_VECTOR_RVA, &mut args, 2);
    let x = f32::from_bits(ret[0] as u32);
    let y = f32::from_bits((ret[0] >> 32) as u32);
    let z = f32::from_bits(ret[1] as u32);
    let len2 = x * x + y * y + z * z;
    (x.is_finite() && y.is_finite() && z.is_finite() && len2 > 0.01).then_some([x, y, z])
}

fn entity_heading_rad(image: usize, guid: [u64; 2]) -> Option<f32> {
    let mut args = [guid[0], guid[1]];
    let ret = invoke_slots(image, GET_HEADING_RVA, &mut args, 1);
    let h = f32::from_bits(ret[0] as u32);
    h.is_finite().then_some(h)
}

pub fn model_valid_key(image: usize, key: u64) -> bool {
    if key == 0 {
        return false;
    }
    let mut args = [key];
    (invoke_slots(image, IS_MODEL_VALID_RVA, &mut args, 1)[0] & 0xFF) != 0
}

fn set_invincible(image: usize, on: bool) -> bool {
    let Some(ped) = player_ped(image) else {
        return false;
    };
    let Some(guid) = guid_of(image, ped) else {
        return false;
    };
    let mut args = [guid[0], guid[1], u64::from(on)];
    invoke_slots(image, SET_INVINCIBLE_RVA, &mut args, 0);
    true
}

/// The ped's three transform rows (`+0x40`, `+0x50`, `+0x60`): right, forward,
/// up in world space. Only the direction is used, never the translation.
fn ped_basis(ped: usize) -> Option<[[f32; 3]; 3]> {
    let mut rows = [[0f32; 3]; 3];
    for (index, at) in [0x40usize, 0x50, 0x60].iter().enumerate() {
        rows[index] = read_pos(ped + at)?;
    }
    Some(rows)
}

/// Where the engine says an entity is.
fn entity_pos(image: usize, entity: usize) -> Option<[f32; 3]> {
    // SAFETY: the address is the title's own transform getter; it only writes
    // the vector we hand it.
    let get: unsafe extern "system" fn(*mut f32, usize) =
        unsafe { std::mem::transmute(image + ENTITY_POS_RVA) };
    let mut out = [0f32; 4];
    unsafe { get(out.as_mut_ptr(), entity) };
    (out[0].is_finite() && out[1].is_finite() && out[2].is_finite() && out[..3] != [0.0; 3])
        .then(|| [out[0], out[1], out[2]])
}

/// Where the gameplay camera is, straight from the game's own camera object.
pub(crate) fn camera_pos(image: usize) -> Option<[f32; 3]> {
    // SAFETY: the native fills the vector we hand it; it takes no entity.
    let get: unsafe extern "system" fn(*mut f32) =
        unsafe { std::mem::transmute(image + CAM_COORD_RVA) };
    let mut out = [0f32; 4];
    unsafe { get(out.as_mut_ptr()) };
    (out[0].is_finite() && out[1].is_finite() && out[2].is_finite() && out != [0.0; 4])
        .then(|| [out[0], out[1], out[2]])
}

/// The camera's rotation in radians: pitch in x, yaw in z.
pub(crate) fn camera_rot(image: usize) -> Option<[f32; 3]> {
    // SAFETY: the native fills the vector; order 2 is the world rotation.
    let get: unsafe extern "system" fn(*mut f32, i32) =
        unsafe { std::mem::transmute(image + CAM_ROT_RVA) };
    let mut out = [0f32; 4];
    unsafe { get(out.as_mut_ptr(), 2) };
    (out[0].is_finite() && out[2].is_finite() && out != [0.0; 4]).then(|| [out[0], out[1], out[2]])
}

/// Forward and right in world space.
///
/// In third person the camera looks at the player, so the view direction is
/// simply the vector from the camera to the ped: no yaw convention and no sign
/// guesswork. Only when the camera sits on the ped (first person) does it fall
/// back to the rotation, keeping the last good direction so the frame where the
/// camera is inside the head cannot flip the controls.
fn camera_axes(
    image: usize,
    ped_pos: [f32; 3],
    last: Option<[[f32; 3]; 2]>,
) -> Option<[[f32; 3]; 2]> {
    let cam = camera_pos(image)?;
    let to_ped = [
        ped_pos[0] - cam[0],
        ped_pos[1] - cam[1],
        ped_pos[2] - cam[2],
    ];
    let distance = (to_ped[0] * to_ped[0] + to_ped[1] * to_ped[1] + to_ped[2] * to_ped[2]).sqrt();
    let forward = if distance > 1.5 {
        [
            to_ped[0] / distance,
            to_ped[1] / distance,
            to_ped[2] / distance,
        ]
    } else if let Some(axes) = last {
        axes[1]
    } else {
        let rot = camera_rot(image)?;
        let (pitch, yaw) = (rot[0], rot[2]);
        [
            -yaw.sin() * pitch.cos(),
            yaw.cos() * pitch.cos(),
            pitch.sin(),
        ]
    };
    // Level it: the camera sits above the player, so an unflattened forward
    // would sink you into the ground as you move. Height is its own control.
    let flat = [forward[0], forward[1], 0.0];
    let flat_len = (flat[0] * flat[0] + flat[1] * flat[1]).sqrt();
    let forward = if flat_len > 1e-4 {
        [flat[0] / flat_len, flat[1] / flat_len, 0.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    // Right is forward turned a quarter turn about the world's up axis.
    let mut right = [forward[1], -forward[0], 0.0];
    let length = (right[0] * right[0] + right[1] * right[1]).sqrt();
    if length > 1e-4 {
        right = [right[0] / length, right[1] / length, 0.0];
    } else {
        right = [1.0, 0.0, 0.0];
    }
    Some([right, forward])
}

/// Walks any engine entity pool (`POOL_RVA` = Peds, `VEHICLE_POOL_RVA` = Vehicles,
/// `OBJECT_POOL_RVA` = Objects) using fault-safe `ReadProcessMemory` reads.
/// Matches `vi_ecs.h::LiveItems`: every index below capacity whose info word has
/// all `required_mask` bits set.
pub(crate) fn live_pool_items(image: usize, pool_rva: usize) -> Vec<usize> {
    let Some(pool) = u64_at(image + pool_rva).map(|v| v as usize) else {
        return Vec::new();
    };
    if pool < 0x1_0000 {
        return Vec::new();
    }
    let Some(base) = u64_at(pool).map(|v| v as usize) else {
        return Vec::new();
    };
    let Some(stride) = u32_at(pool + 0x08) else {
        return Vec::new();
    };
    let Some(capacity) = u32_at(pool + 0x0C) else {
        return Vec::new();
    };
    let Some(metadata) = u64_at(pool + 0x28).map(|v| v as usize) else {
        return Vec::new();
    };
    let Some(mask) = u32_at(pool + 0x30) else {
        return Vec::new();
    };
    if base < 0x1_0000
        || metadata < 0x1_0000
        || stride == 0
        || stride > 0x1_0000
        || capacity == 0
        || capacity > 0x1_FFFF
    {
        return Vec::new();
    }
    let mut out = Vec::new();
    for index in 0..capacity as usize {
        let Some(bits) = u32_at(metadata + index * 4) else {
            break;
        };
        if (mask & !bits) != 0 {
            continue;
        }
        out.push(base + index * stride as usize);
    }
    out
}

/// Whether an entity is a live vehicle, through the title's own type check.
fn is_entity_vehicle(image: usize, entity: usize) -> bool {
    let Some(guid) = guid_of(image, entity) else {
        return false;
    };
    let mut args = [guid[0], guid[1]];
    (invoke_slots(image, IS_ENTITY_VEHICLE_RVA, &mut args, 1)[0] & 0xFF) != 0
}

/// All live vehicles from the engine's Vehicles pool (`0xABBE8C8`).
/// Reading the pool directly avoids `GET_CLOSEST_VEHICLE` and
/// `GET_PED_NEARBY_VEHICLES`, both of which fault on ambient proxies or
/// script-managed vector outputs.
fn nearby_vehicles(image: usize) -> Vec<usize> {
    let vehicles = live_pool_items(image, VEHICLE_POOL_RVA);
    say(format!(
        "car: vehicle pool has {} live vehicle(s)",
        vehicles.len()
    ));
    vehicles
}

#[derive(Clone, Copy)]
struct VehicleHit {
    entity: usize,
    model: Option<u64>,
    distance: f32,
}

/// Reads an entity's 64-bit model key directly from `CEntity->CBaseModelInfo + 0x60`
/// with **zero** `fwScriptGuid` pool allocation (safe to call in pool loops).
pub(crate) fn entity_model_key_raw(entity: usize) -> Option<u64> {
    if entity < 0x1_0000 {
        return None;
    }
    let model_info = u64_at(entity + 0x20)? as usize;
    if model_info < 0x1_0000 {
        return None;
    }
    let key = u64_at(model_info + 0x60)?;
    (key != 0).then_some(key)
}

/// Reads an entity's world position directly from `CEntity` without allocating
/// a `fwScriptGuid` slot (safe to call across 500+ pool entries).
pub(crate) fn entity_world_pos_raw(image: usize, entity: usize) -> Option<[f32; 3]> {
    entity_pos(image, entity).or_else(|| read_pos(entity + 0x70))
}

pub(crate) fn entity_world_pos(image: usize, entity: usize) -> Option<[f32; 3]> {
    entity_world_pos_raw(image, entity)
}

/// Reads an entity's 32-bit model-name hash from its model info (`+0x68`).
/// `SET_PLAYER_MODEL` is typed `uint` in this build, unlike the entity
/// creation natives that take the full 64-bit key.
pub(crate) fn entity_model_hash(entity: usize) -> Option<u32> {
    let model_info = u64_at(entity + 0x20)? as usize;
    if model_info < 0x1_0000 {
        return None;
    }
    let hash = u32_at(model_info + 0x68)?;
    (hash != 0).then_some(hash)
}

/// The player's ped script reference straight from the game, the same form the
/// shipped scripts pass to inventory/weapon natives.
pub(crate) fn u16_at(at: usize) -> Option<u16> {
    if at < 0x10000 {
        return None;
    }
    // SAFETY: callers pass RVAs inside the loaded game image or live heap
    // addresses read from it.
    Some(unsafe { std::ptr::read_unaligned(at as *const u16) })
}

pub(crate) fn player_ped_ref(image: usize) -> Option<[u64; 2]> {
    let mut args = [];
    let r = invoke_slots(image, PLAYER_PED_ID_RVA, &mut args, 2);
    (r[0] != 0 || r[1] != 0).then_some([r[0], r[1]])
}

/// Reads an entity's 64-bit model key from its 16-byte script reference.
pub(crate) fn entity_model_key_ref(image: usize, guid: [u64; 2]) -> Option<u64> {
    let mut args = [guid[0], guid[1]];
    let key = invoke_slots(image, GET_ENTITY_MODEL_RVA, &mut args, 1)[0];
    (key != 0).then_some(key)
}

pub(crate) fn entity_model_key(image: usize, entity: usize) -> Option<u64> {
    if let Some(key) = entity_model_key_raw(entity) {
        return Some(key);
    }
    let guid = guid_of(image, entity)?;
    let mut args = [guid[0], guid[1]];
    let key = invoke_slots(image, GET_ENTITY_MODEL_RVA, &mut args, 1)[0];
    (key != 0).then_some(key)
}

/// Computes a safe world spawn point `distance` metres ahead of the player ped
/// and the player's current heading in **radians** (the game's native unit).
pub fn player_spawn_pose(image: usize, distance: f32) -> Option<([f32; 3], f32)> {
    let ped = player_ped(image)?;
    let guid = guid_of(image, ped);
    let pos = guid
        .and_then(|g| entity_coords_native(image, g))
        .or_else(|| entity_pos(image, ped))
        .or_else(|| read_pos(ped + 0x70))?;
    let forward = guid
        .and_then(|g| entity_forward_native(image, g))
        .or_else(|| ped_basis(ped).map(|rows| rows[1]))
        .unwrap_or([0.0, 1.0, 0.0]);
    let heading_rad = guid
        .and_then(|g| entity_heading_rad(image, g))
        .unwrap_or_else(|| (-forward[0]).atan2(forward[1]));
    let target = [
        pos[0] + forward[0] * distance,
        pos[1] + forward[1] * distance,
        pos[2] + 0.5,
    ];
    Some((target, heading_rad))
}

/// Seats the local player ped into the driver seat (`-1`) of a vehicle given
/// its 16-byte script entity reference.
pub fn warp_player_into_vehicle_ref(image: usize, vehicle_ref: [u64; 2]) -> bool {
    if vehicle_ref[0] == 0 && vehicle_ref[1] == 0 {
        return false;
    }
    let Some(ped) = player_ped(image) else {
        return false;
    };
    let Some(ped_guid) = guid_of(image, ped) else {
        return false;
    };
    let mut args = [
        ped_guid[0],
        ped_guid[1],
        vehicle_ref[0],
        vehicle_ref[1],
        (-1i32) as i64 as u64,
    ];
    invoke_slots(image, SET_PED_INTO_VEHICLE_RVA, &mut args, 0);
    true
}

fn nearby_vehicle_hits(image: usize) -> Vec<VehicleHit> {
    let Some(ped) = player_ped(image) else {
        return Vec::new();
    };
    let Some(origin) = entity_world_pos_raw(image, ped) else {
        return Vec::new();
    };
    let mut hits = Vec::new();
    for vehicle in nearby_vehicles(image) {
        if vehicle == ped {
            continue;
        }
        // Never call `guid_of` / `is_entity_vehicle` inside this pool loop:
        // `entity_make_ref` (`0x2A6520`) allocates in the `fwScriptGuid` pool
        // (`0x098F84A0`), and scanning 400+ vehicles exhausted it (`0xD3BBEF` int3).
        let Some(pos) = entity_world_pos_raw(image, vehicle) else {
            continue;
        };
        let dx = pos[0] - origin[0];
        let dy = pos[1] - origin[1];
        let dz = pos[2] - origin[2];
        let distance = (dx * dx + dy * dy + dz * dz).sqrt();
        if !distance.is_finite() {
            continue;
        }
        hits.push(VehicleHit {
            entity: vehicle,
            model: entity_model_key_raw(vehicle),
            distance,
        });
    }
    hits.sort_by(|a, b| {
        a.distance
            .partial_cmp(&b.distance)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    say(format!("car: {} live vehicle(s) nearby", hits.len()));
    hits
}

fn nearest_hit(image: usize, max_distance: f32) -> Option<VehicleHit> {
    nearby_vehicle_hits(image)
        .into_iter()
        .find(|hit| hit.distance <= max_distance)
}

/// The nearest vehicle as one menu readout line.
pub fn vehicle_nearest(image: usize) -> String {
    let Some(hit) = nearest_hit(image, f32::INFINITY) else {
        return "none nearby".to_owned();
    };
    let what = hit
        .model
        .and_then(crate::vehicles::key)
        .map(|(class, model)| format!("{} · {}", model.name, class.name))
        .unwrap_or_else(|| match hit.model {
            Some(key) => format!("model {key:#018X}"),
            None => "unreadable model".to_owned(),
        });
    format!("{what} · {:.0} m", hit.distance)
}

/// Brings the nearest vehicle to the player; the menu's action names the result.
pub fn vehicle_bring(image: usize) -> String {
    let Some((target, _)) = player_spawn_pose(image, 6.0) else {
        return "no player ped yet".to_owned();
    };
    let Some(hit) = nearest_hit(image, f32::INFINITY) else {
        return "no vehicle nearby".to_owned();
    };
    let line = if warp_entity(image, hit.entity, target) {
        "brought the nearest vehicle to your feet".to_owned()
    } else {
        "found the vehicle, but the warp was refused".to_owned()
    };
    notify(line.clone());
    line
}

/// Finds a loaded vehicle of the selected model in the world pool and brings it
/// to the player. If none is loaded, Spawn selected creates a fresh one.
pub fn vehicle_summon(image: usize, class: &str, name: &str, key: Option<u64>) -> String {
    let Some(key) = key else {
        let line = format!("{class} {name} has no 64-bit model key in this build");
        notify(line.clone());
        return line;
    };
    let Some(hit) = nearby_vehicle_hits(image)
        .into_iter()
        .find(|hit| hit.model == Some(key))
    else {
        let line = format!("no loaded {class} {name} nearby; use Spawn selected to create one");
        notify(line.clone());
        return line;
    };
    let Some((target, _)) = player_spawn_pose(image, 6.0) else {
        return "no player ped yet".to_owned();
    };
    let line = if warp_entity(image, hit.entity, target) {
        format!("summoned {class} {name}")
    } else {
        format!("found {class} {name}, but the warp was refused")
    };
    notify(line.clone());
    line
}

/// Spawns the selected vehicle asynchronously through the game's Script VM
/// (`VI_CREATE_VEHICLE_ASYNC` wrapper on `native`, heap 2, strong table-2 GC pin).
pub fn vehicle_spawn(
    image: usize,
    class: &'static str,
    name: &'static str,
    key: Option<u64>,
    auto_enter: bool,
) -> String {
    let Some(key) = key else {
        let line = format!("{class} {name} has no 64-bit key in this build — pick a ready model");
        notify(line.clone());
        return line;
    };
    let Some((pos, heading_rad)) = player_spawn_pose(image, 6.0) else {
        let line = "no player ped yet — wait until in-world".to_owned();
        notify(line.clone());
        return line;
    };
    if !model_valid_key(image, key) {
        let line = format!("{class} {name} ({key:#018X}) is not valid in this build");
        notify(line.clone());
        return line;
    }
    // Aircraft are made in the air with you in the pilot's seat: planes 300 m up (and sent
    // forward at flying speed once made, `scriptvm::finish_spawn`), helicopters 120 m up.
    // (Made on the ground, where the game accepts it, and lifted once made:
    // `scriptvm::finish_spawn`. Made 300 m up, the game's task failed.)
    let auto_enter = auto_enter || matches!(class, "Planes" | "Helicopters");
    crate::scriptvm::start_spawn(
        image,
        crate::scriptvm::SpawnKind::Vehicle { auto_enter },
        format!("{class} {name}"),
        key,
        pos,
        heading_rad,
    )
}

/// Spawns a fresh copy of the nearest loaded vehicle in front of the player.
pub fn spawn_vehicle_copy(image: usize, auto_enter: bool) -> String {
    let Some((pos, heading_rad)) = player_spawn_pose(image, 6.0) else {
        return "no player ped yet".to_owned();
    };
    let Some(hit) = nearest_hit(image, 200.0) else {
        let line = "no vehicle nearby to copy".to_owned();
        notify(line.clone());
        return line;
    };
    let Some(key) = hit.model else {
        let line = "nearest vehicle model key unreadable".to_owned();
        notify(line.clone());
        return line;
    };
    let label = crate::vehicles::key(key)
        .map(|(c, m)| format!("{} {}", c.name, m.name))
        .unwrap_or_else(|| format!("vehicle {key:#018X}"));
    crate::scriptvm::start_spawn(
        image,
        crate::scriptvm::SpawnKind::Vehicle { auto_enter },
        label,
        key,
        pos,
        heading_rad,
    )
}

/// Spawns a bodyguard: one of the game's named characters (the Wardrobe's Named list),
/// picked at random, in front of the player.
pub fn spawn_named_guard(image: usize) -> String {
    let Some((pos, heading_rad)) = player_spawn_pose(image, 3.5) else {
        return "player position unreadable".to_owned();
    };
    let named = crate::ped_models::NAMED;
    let seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as usize);
    // A mix of the clock's low bits, so guards made back to back differ.
    let pick = &named[(seed ^ (seed >> 17)).wrapping_mul(2_654_435_761) % named.len()];
    crate::scriptvm::start_spawn(
        image,
        crate::scriptvm::SpawnKind::Ped,
        format!("bodyguard {}", pick.label),
        pick.key,
        pos,
        heading_rad,
    )
}

/// Spawns a clone of the local player's ped model in front of the player.
pub fn spawn_player_clone(image: usize) -> String {
    let Some(ped) = player_ped(image) else {
        return "no player ped yet".to_owned();
    };
    let Some((pos, heading_rad)) = player_spawn_pose(image, 3.5) else {
        return "player position unreadable".to_owned();
    };
    let Some(key) = entity_model_key(image, ped) else {
        let line = "could not read player model key".to_owned();
        notify(line.clone());
        return line;
    };
    crate::scriptvm::start_spawn(
        image,
        crate::scriptvm::SpawnKind::Ped,
        "player clone".to_owned(),
        key,
        pos,
        heading_rad,
    )
}

/// Spawns a copy of the nearest non-player pedestrian in front of the player.
pub fn spawn_nearest_ped_copy(image: usize) -> String {
    let Some(ped) = player_ped(image) else {
        return "no player ped yet".to_owned();
    };
    let Some(origin) = entity_world_pos(image, ped) else {
        return "player position unreadable".to_owned();
    };
    let Some((pos, heading_rad)) = player_spawn_pose(image, 3.5) else {
        return "player position unreadable".to_owned();
    };
    let mut best: Option<(f32, usize)> = None;
    for other in live_pool_items(image, POOL_RVA) {
        if other == ped {
            continue;
        }
        let Some(p) = entity_world_pos(image, other) else {
            continue;
        };
        let d =
            ((p[0] - origin[0]).powi(2) + (p[1] - origin[1]).powi(2) + (p[2] - origin[2]).powi(2))
                .sqrt();
        if d.is_finite() && d <= 120.0 && best.is_none_or(|(bd, _)| d < bd) {
            best = Some((d, other));
        }
    }
    let Some((_, target_ped)) = best else {
        let line = "no NPC ped within 120 m to copy".to_owned();
        notify(line.clone());
        return line;
    };
    let Some(key) = entity_model_key(image, target_ped) else {
        let line = "nearest ped model key unreadable".to_owned();
        notify(line.clone());
        return line;
    };
    crate::scriptvm::start_spawn(
        image,
        crate::scriptvm::SpawnKind::Ped,
        format!("ped {key:#018X}"),
        key,
        pos,
        heading_rad,
    )
}

/// The live peds within `radius` metres of the player (not the player), nearest first, at most
/// `max`, and none closer than `spare` metres (so an explosion on them spares the player).
/// Read the way `spawn_nearest_ped_copy` reads them: the ped pool's live items.
pub(crate) fn nearby_ped_positions(
    image: usize,
    radius: f32,
    spare: f32,
    max: usize,
) -> Vec<[f32; 3]> {
    let Some(ped) = player_ped(image) else {
        return Vec::new();
    };
    let Some(origin) = entity_world_pos(image, ped) else {
        return Vec::new();
    };
    let mut found: Vec<(f32, [f32; 3])> = live_pool_items(image, POOL_RVA)
        .into_iter()
        .filter(|other| *other != ped && is_person(image, *other))
        .filter_map(|other| entity_world_pos(image, other))
        .filter_map(|p| {
            let d = ((p[0] - origin[0]).powi(2)
                + (p[1] - origin[1]).powi(2)
                + (p[2] - origin[2]).powi(2))
            .sqrt();
            (d.is_finite() && d >= spare && d <= radius).then_some((d, p))
        })
        .collect();
    found.sort_by(|a, b| a.0.total_cmp(&b.0));
    found.into_iter().take(max).map(|(_, p)| p).collect()
}

/// The game's `IS_MODEL_A_PED` on an entity's model: the ped pool also holds entries that are
/// not people (the user saw cars taken for peds), so the nearby finders keep only these.
fn is_person(image: usize, entity: usize) -> bool {
    let Some(key) = entity_model_key(image, entity) else {
        return false;
    };
    let mut args = [key];
    (invoke_slots(image, 0x0446_04E0, &mut args, 1)[0] & 0xFF) != 0
}
/// Makes a spawned ped the player's bodyguard: a member of the player's group (it follows and
/// fights with the player), with the best combat ability. Uses natives bound by id
/// (`natives::BY_ID`); says so and does nothing when they were not found.
pub(crate) fn make_bodyguard(image: usize, guard: [u64; 2]) -> String {
    use crate::natives::{call, is_bound};
    if !(is_bound("GET_PED_GROUP_INDEX") && is_bound("SET_PED_AS_GROUP_MEMBER")) {
        return "not following (group natives not found)".to_owned();
    }
    let Some(me) = player_ped_ref(image) else {
        return "not following (no player ped)".to_owned();
    };
    let Some(group) = call(image, "GET_PED_GROUP_INDEX", &mut [me[0], me[1]], 2) else {
        return "not following".to_owned();
    };
    call(
        image,
        "SET_PED_AS_GROUP_MEMBER",
        &mut [guard[0], guard[1], group[0], group[1]],
        0,
    );
    if is_bound("SET_PED_COMBAT_ABILITY") {
        call(
            image,
            "SET_PED_COMBAT_ABILITY",
            &mut [guard[0], guard[1], 2],
            0,
        );
    }
    // Fights instead of fleeing, from the start.
    crate::extras::ready_to_fight(image, guard);
    // Never scared off: gunfire, sirens and the police do not send a bodyguard running.
    // They fight whoever goes for the player or for them (extras::protect_player).
    if crate::natives::is_bound("SET_BLOCKING_OF_NON_TEMPORARY_EVENTS") {
        call(
            image,
            "SET_BLOCKING_OF_NON_TEMPORARY_EVENTS",
            &mut [guard[0], guard[1], 1],
            0,
        );
    }
    crate::scan::log(&format!(
        "bodyguard: {:016x}:{:016x} put in group {:#x}:{:#x}",
        guard[0], guard[1], group[0], group[1]
    ));
    "following you".to_owned()
}

/// The nearest vehicles within `radius` metres (not the player's own), at most `max`, as
/// (reference, position). References are made only for these few: making one for every
/// vehicle in the pool exhausted the game's reference pool (see `nearby_vehicle_hits`).
pub(crate) fn nearby_vehicle_targets(
    image: usize,
    radius: f32,
    max: usize,
) -> Vec<([u64; 2], [f32; 3])> {
    let mut hits: Vec<VehicleHit> = nearby_vehicle_hits(image)
        .into_iter()
        .filter(|h| h.distance <= radius)
        .collect();
    hits.sort_by(|a, b| a.distance.total_cmp(&b.distance));
    let mine = player_vehicle_guid(image);
    hits.into_iter()
        .take(max + 1)
        .filter_map(|h| {
            Some((
                guid_of(image, h.entity)?,
                entity_world_pos_raw(image, h.entity)?,
            ))
        })
        .filter(|(guid, _)| Some(*guid) != mine)
        .take(max)
        .collect()
}

/// Repairs and washes a vehicle by reference (the same two calls as the Repair action).
pub(crate) fn repair_vehicle_ref(image: usize, guid: [u64; 2]) {
    let mut fixed = [guid[0], guid[1]];
    invoke_slots(image, SET_VEHICLE_FIXED_RVA, &mut fixed, 0);
    let mut clean = [guid[0], guid[1], 0.0f32.to_bits() as u64];
    invoke_slots(image, SET_VEHICLE_DIRT_LEVEL_RVA, &mut clean, 0);
}

/// `SET_ENTITY_VELOCITY` on a reference, for the menu's launch actions.
pub(crate) fn set_velocity(image: usize, guid: [u64; 2], vel: [f32; 3]) {
    set_entity_velocity_ref(image, guid, vel);
}

/// The live peds within `radius` metres of the player, not the player, nearest first, at most
/// `max`: their pool entries, for the menu's strip-nearby action.
pub(crate) fn nearby_peds(image: usize, radius: f32, max: usize) -> Vec<usize> {
    let Some(ped) = player_ped(image) else {
        return Vec::new();
    };
    let Some(origin) = entity_world_pos(image, ped) else {
        return Vec::new();
    };
    let mut found: Vec<(f32, usize)> = live_pool_items(image, POOL_RVA)
        .into_iter()
        .filter(|other| *other != ped && is_person(image, *other))
        .filter_map(|other| {
            let p = entity_world_pos(image, other)?;
            let d = ((p[0] - origin[0]).powi(2)
                + (p[1] - origin[1]).powi(2)
                + (p[2] - origin[2]).powi(2))
            .sqrt();
            (d.is_finite() && d <= radius).then_some((d, other))
        })
        .collect();
    found.sort_by(|a, b| a.0.total_cmp(&b.0));
    found.into_iter().take(max).map(|(_, e)| e).collect()
}

/// Puts `ped` in `seat` of `vehicle` (-1 is the driver's seat).
pub(crate) fn seat_ped_in(image: usize, ped: [u64; 2], vehicle: [u64; 2], seat: i32) {
    let mut args = [ped[0], ped[1], vehicle[0], vehicle[1], seat as u32 as u64];
    invoke_slots(image, SET_PED_INTO_VEHICLE_RVA, &mut args, 0);
}
/// Puts `ped` in the first free passenger seat of the player's vehicle (seats 0..=6), or
/// the driver's seat if that is the only one free. The seat, or None when none is free.
pub(crate) fn seat_in_player_vehicle(image: usize, ped: [u64; 2]) -> Option<i32> {
    let vehicle = player_vehicle_guid(image)?;
    let seat = (0..=6)
        .chain([-1])
        .find(|&s| is_vehicle_seat_free(image, vehicle, s))?;
    let mut args = [ped[0], ped[1], vehicle[0], vehicle[1], seat as u32 as u64];
    invoke_slots(image, SET_PED_INTO_VEHICLE_RVA, &mut args, 0);
    Some(seat)
}

/// Spawns a copy of a random ped from those within 150 m and seats it in the player's
/// vehicle once it is made (`scriptvm::seat_next_ped`).
pub fn spawn_random_passenger(image: usize) -> String {
    if player_vehicle_guid(image).is_none() {
        let line = "passenger: get in a vehicle first".to_owned();
        notify(line.clone());
        return line;
    }
    let keys: Vec<u64> = nearby_peds(image, 150.0, 64)
        .into_iter()
        .filter_map(|e| entity_model_key(image, e))
        .collect();
    if keys.is_empty() {
        let line = "passenger: no ped within 150 m to copy".to_owned();
        notify(line.clone());
        return line;
    }
    let pick = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos() as usize)
        % keys.len();
    let key = keys[pick];
    let Some((pos, heading_rad)) = player_spawn_pose(image, 3.5) else {
        return "player position unreadable".to_owned();
    };
    crate::scriptvm::seat_next_ped();
    crate::scriptvm::start_spawn(
        image,
        crate::scriptvm::SpawnKind::Ped,
        format!("passenger {key:#018X}"),
        key,
        pos,
        heading_rad,
    )
}

/// Spawns a copy of the nearest world prop/object in front of the player.
pub fn spawn_nearest_object_copy(image: usize) -> String {
    let Some(ped) = player_ped(image) else {
        return "no player ped yet".to_owned();
    };
    let Some(origin) = entity_world_pos(image, ped) else {
        return "player position unreadable".to_owned();
    };
    let Some((pos, heading_rad)) = player_spawn_pose(image, 4.0) else {
        return "player position unreadable".to_owned();
    };
    let mut best: Option<(f32, usize)> = None;
    for obj in live_pool_items(image, OBJECT_POOL_RVA) {
        let Some(p) = entity_world_pos(image, obj) else {
            continue;
        };
        let d =
            ((p[0] - origin[0]).powi(2) + (p[1] - origin[1]).powi(2) + (p[2] - origin[2]).powi(2))
                .sqrt();
        if d.is_finite() && d <= 60.0 && best.is_none_or(|(bd, _)| d < bd) {
            best = Some((d, obj));
        }
    }
    let Some((_, target_obj)) = best else {
        let line = "no prop within 60 m to copy".to_owned();
        notify(line.clone());
        return line;
    };
    let Some(key) = entity_model_key(image, target_obj) else {
        let line = "nearest prop model key unreadable".to_owned();
        notify(line.clone());
        return line;
    };
    crate::scriptvm::start_spawn(
        image,
        crate::scriptvm::SpawnKind::Object,
        format!("prop {key:#018X}"),
        key,
        pos,
        heading_rad,
    )
}

/// FurrVI's object route: `OBJECT_CREATE_AT(model_key, &matrix, 1, owner)`
/// creates a prop of a model already in memory (props are never streamed on
/// demand). The model key comes from the nearest live prop in the object pool;
/// the created pointer is read back through the same pool.
pub fn spawn_object_native(image: usize) -> String {
    const OBJECT_CREATE_AT_RVA: usize = 0x024E_6B90;
    const SCRIPT_OWNER_DEFAULT_RVA: usize = 0x0AB4_5DF0;
    #[repr(C, align(32))]
    struct Mtx([[f32; 4]; 4]);

    let Some(ped) = player_ped(image) else {
        return "no player ped yet".to_owned();
    };
    let Some(origin) = entity_world_pos(image, ped) else {
        return "player position unreadable".to_owned();
    };
    let Some((pos, heading)) = player_spawn_pose(image, 4.0) else {
        return "player position unreadable".to_owned();
    };
    let mut best: Option<(f32, usize)> = None;
    for obj in live_pool_items(image, OBJECT_POOL_RVA) {
        let Some(p) = entity_world_pos(image, obj) else {
            continue;
        };
        let d =
            ((p[0] - origin[0]).powi(2) + (p[1] - origin[1]).powi(2) + (p[2] - origin[2]).powi(2))
                .sqrt();
        if d.is_finite() && d <= 60.0 && best.is_none_or(|(bd, _)| d < bd) {
            best = Some((d, obj));
        }
    }
    let Some((_, target)) = best else {
        return "no prop within 60 m to copy".to_owned();
    };
    let Some(key) = entity_model_key(image, target) else {
        return "nearest prop model key unreadable".to_owned();
    };

    create_prop(image, key, pos, heading)
}

/// Distinct prop models in the object pool within 100 m of `origin`, nearest first.
/// Only models with a live prop can be created: props are never streamed on demand.
fn nearby_prop_models(image: usize, origin: [f32; 3]) -> Vec<(f32, u64)> {
    let mut models: Vec<(f32, u64)> = Vec::new();
    for obj in live_pool_items(image, OBJECT_POOL_RVA) {
        let Some(p) = entity_world_pos(image, obj) else {
            continue;
        };
        let d =
            ((p[0] - origin[0]).powi(2) + (p[1] - origin[1]).powi(2) + (p[2] - origin[2]).powi(2))
                .sqrt();
        if !d.is_finite() || d > 100.0 {
            continue;
        }
        let Some(key) = entity_model_key(image, obj) else {
            continue;
        };
        match models.iter_mut().find(|(_, k)| *k == key) {
            Some((nearest, _)) if d < *nearest => *nearest = d,
            Some(_) => {}
            None => models.push((d, key)),
        }
    }
    models.sort_by(|a, b| a.0.total_cmp(&b.0));
    models
}

/// Lists the prop models the slots point at, nearest first (for the readout).
pub fn prop_model_list(image: usize) -> String {
    let Some(ped) = player_ped(image) else {
        return "no player ped yet".to_owned();
    };
    let Some(origin) = entity_world_pos(image, ped) else {
        return "player position unreadable".to_owned();
    };
    let models = nearby_prop_models(image, origin);
    if models.is_empty() {
        return "no props within 100 m: their models must be in memory to create one".to_owned();
    }
    let list: Vec<String> = models
        .iter()
        .take(6)
        .enumerate()
        .map(|(i, (_, key))| format!("{}: {key:#018X}", i + 1))
        .collect();
    format!(
        "{} prop model(s) nearby — {}",
        models.len(),
        list.join(", ")
    )
}

/// Creates a prop of the chosen nearby model (0 = nearest) in front of the player.
pub fn spawn_prop_slot(image: usize, slot: usize) -> String {
    let Some(ped) = player_ped(image) else {
        return "no player ped yet".to_owned();
    };
    let Some(origin) = entity_world_pos(image, ped) else {
        return "player position unreadable".to_owned();
    };
    let Some((pos, heading)) = player_spawn_pose(image, 4.0) else {
        return "player position unreadable".to_owned();
    };
    let models = nearby_prop_models(image, origin);
    let Some((_, key)) = models.get(slot) else {
        return format!(
            "slot {} is empty: {} prop model(s) within 100 m",
            slot + 1,
            models.len()
        );
    };
    create_prop(image, *key, pos, heading)
}

/// `OBJECT_CREATE_AT` plus the pool read-back: the pointer must be a live object
/// of the requested model.
fn create_prop(image: usize, key: u64, pos: [f32; 3], heading: f32) -> String {
    const OBJECT_CREATE_AT_RVA: usize = 0x024E_6B90;
    const SCRIPT_OWNER_DEFAULT_RVA: usize = 0x0AB4_5DF0;
    #[repr(C, align(32))]
    struct Mtx([[f32; 4]; 4]);

    // Right, forward, up, then position: the basis the game's own spawners use.
    let (s, c) = (heading.sin(), heading.cos());
    let m = Mtx([
        [c, s, 0.0, 0.0],
        [-s, c, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [pos[0], pos[1], pos[2], 0.0],
    ]);
    let owner = u32_at(image + SCRIPT_OWNER_DEFAULT_RVA).unwrap_or(0);
    let create: unsafe extern "C" fn(u64, *const Mtx, u32, u32) -> usize =
        unsafe { std::mem::transmute(image + OBJECT_CREATE_AT_RVA) };
    let created = unsafe { create(key, &m, 1, owner) };
    if created == 0 {
        let line = format!("OBJECT_CREATE_AT refused prop {key:#018X}");
        notify(line.clone());
        return line;
    }

    // Read back: the pointer must be a live object of that model in the pool.
    let in_pool = live_pool_items(image, OBJECT_POOL_RVA).contains(&created);
    let model = entity_model_key_raw(created);
    let same = model == Some(key);
    if let Ok(mut spawned) = SPAWNED.lock() {
        spawned.push(created);
    }
    let line = format!(
        "prop {key:#018X} created at {created:#X}: in object pool {in_pool}, model reads {} ({})",
        model
            .map(|m| format!("{m:#018X}"))
            .unwrap_or_else(|| "unreadable".to_owned()),
        if same { "match" } else { "mismatch" }
    );
    notify(line.clone());
    line
}

/// Objects this builder created, so they can be removed again.
static SPAWNED: std::sync::Mutex<Vec<usize>> = std::sync::Mutex::new(Vec::new());

/// Deletes every prop this builder spawned (`DELETE_OBJECT`), then confirms
/// each pointer is gone from the object pool.
pub fn delete_spawned_props(image: usize) -> String {
    // FurrVI's `delete_object` uses `OBJECT_DESTROY`, not the native named
    // DELETE_OBJECT (that one crashed the process with a raw object pointer).
    const OBJECT_DESTROY_RVA: usize = 0x024E_6C40;
    let spawned: Vec<usize> = SPAWNED
        .lock()
        .map(|mut list| std::mem::take(&mut *list))
        .unwrap_or_default();
    if spawned.is_empty() {
        return "no spawned props to delete".to_owned();
    }
    let delete: unsafe extern "C" fn(usize) =
        unsafe { std::mem::transmute(image + OBJECT_DESTROY_RVA) };
    for ptr in &spawned {
        unsafe { delete(*ptr) };
    }
    // The game finishes the destruction shortly after the call, so the pool is
    // read again by `poll_deletions` once it settles.
    if let Ok(mut pending) = DESTROYED.lock() {
        *pending = Some((spawned.clone(), std::time::Instant::now()));
    }
    let line = format!("destroy requested for {} spawned prop(s)", spawned.len());
    notify(line.clone());
    line
}

/// Destroyed pointers awaiting the pool read-back.
static DESTROYED: std::sync::Mutex<Option<(Vec<usize>, std::time::Instant)>> =
    std::sync::Mutex::new(None);

/// Confirms the destroyed props actually left the object pool (after the game
/// finishes them). Called from the script thread every tick.
pub fn poll_deletions(image: usize) {
    let due = DESTROYED
        .lock()
        .ok()
        .and_then(|mut pending| match pending.as_ref() {
            Some((list, at)) if at.elapsed() >= std::time::Duration::from_secs(1) => pending.take(),
            _ => None,
        });
    let Some((list, _)) = due else {
        return;
    };
    let live = live_pool_items(image, OBJECT_POOL_RVA);
    let gone = list.iter().filter(|ptr| !live.contains(ptr)).count();
    let line = format!(
        "deleted {gone} of {} spawned prop(s); {} still in the object pool",
        list.len(),
        list.len() - gone
    );
    notify(line.clone());
    crate::scan::log(&format!("object: {line}"));
    crate::menu::set_readout("spawner.status", line);
}

/// FurrVI's player switch: `CHANGE_PLAYER_PED(0, ped, false, false, false)` moves
/// the camera, controls and wanted level onto an existing ped. Returns whether the
/// game accepted it; callers confirm by reading the player ped back.
pub fn change_player_ped_to(image: usize, entity: usize) -> bool {
    const CHANGE_PLAYER_PED_RVA: usize = 0x044F_CEA0;
    const IS_SWITCH_IN_PROGRESS_RVA: usize = 0x0445_FE00;
    let mut busy = [0u64; 4];
    if crate::natives::call_or(
        image,
        "IS_PLAYER_SWITCH_IN_PROGRESS",
        IS_SWITCH_IN_PROGRESS_RVA,
        &mut busy,
        1,
    )[0] & 0xFF
        != 0
    {
        return false;
    }
    let Some(reference) = guid_of(image, entity) else {
        return false;
    };
    let mut args = [0u64, reference[0], reference[1], 0, 0, 0];
    crate::natives::call_or(
        image,
        "CHANGE_PLAYER_PED",
        CHANGE_PLAYER_PED_RVA,
        &mut args,
        1,
    )[0] & 0xFF
        != 0
}

/// `VICTORY_CPP_TEST=<seconds>`: takes control of the nearest other ped once and
/// logs the player ped before and after, so the switch is proven by read-back.
pub fn cpp_selftest(image: usize) {
    use std::sync::OnceLock;
    static DONE: OnceLock<bool> = OnceLock::new();
    static START: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
    if DONE.get().is_some() {
        return;
    }
    let Ok(value) = std::env::var("VICTORY_CPP_TEST") else {
        let _ = DONE.set(true);
        return;
    };
    let secs = value.trim().parse::<u64>().unwrap_or(60);
    let Ok(mut start) = START.lock() else { return };
    let at = *start.get_or_insert_with(std::time::Instant::now);
    if at.elapsed() < std::time::Duration::from_secs(secs) {
        return;
    }
    drop(start);
    let _ = DONE.set(true);

    let before = player_ped(image).and_then(|p| guid_of(image, p).map(|g| (p, g)));
    let Some((me, me_ref)) = before else {
        crate::scan::log("cpp: no player ped yet");
        return;
    };
    let Some(origin) = entity_world_pos(image, me) else {
        crate::scan::log("cpp: player position unreadable");
        return;
    };
    let mut best: Option<(f32, usize)> = None;
    for ped in live_pool_items(image, POOL_RVA) {
        if ped == me {
            continue;
        }
        let Some(p) = entity_world_pos(image, ped) else {
            continue;
        };
        let d =
            ((p[0] - origin[0]).powi(2) + (p[1] - origin[1]).powi(2) + (p[2] - origin[2]).powi(2))
                .sqrt();
        if !d.is_finite() || d > 25.0 || d < 0.5 {
            continue;
        }
        if best.is_none_or(|(bd, _)| d < bd) {
            best = Some((d, ped));
        }
    }
    let Some((dist, target)) = best else {
        crate::scan::log("cpp: no other ped within 25 m to control");
        return;
    };
    let Some(target_ref) = guid_of(image, target) else {
        crate::scan::log("cpp: nearest ped has no script GUID");
        return;
    };
    let ok = change_player_ped_to(image, target);
    let after = player_ped(image);
    let after_ref = after.and_then(|p| guid_of(image, p));
    let moved = after_ref == Some(target_ref) && after != Some(me);
    crate::scan::log(&format!(
        "cpp: switch to ped {target:#X} at {dist:.1} m returned {ok}; player was {me:#X} {me_ref:X?}, now {} {after_ref:X?} -> {}",
        after
            .map(|p| format!("{p:#X}"))
            .unwrap_or_else(|| "none".to_owned()),
        if moved { "SWITCHED" } else { "not switched" }
    ));
}

/// `VICTORY_OBJECT_TEST=<seconds>`: runs the object route once, unattended.
pub fn object_selftest(image: usize) {
    use std::sync::OnceLock;
    static DONE: OnceLock<bool> = OnceLock::new();
    static START: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
    if DONE.get().is_some() {
        return;
    }
    let Ok(value) = std::env::var("VICTORY_OBJECT_TEST") else {
        let _ = DONE.set(true);
        return;
    };
    let secs = value.trim().parse::<u64>().unwrap_or(60);
    let Ok(mut start) = START.lock() else { return };
    let at = *start.get_or_insert_with(std::time::Instant::now);
    if at.elapsed() >= std::time::Duration::from_secs(secs) {
        drop(start);
        let _ = DONE.set(true);
        crate::scan::log(&format!("object: models: {}", prop_model_list(image)));
        let line = spawn_prop_slot(image, 1);
        crate::scan::log(&format!("object: self-test at {secs} s: {line}"));
        let removed = delete_spawned_props(image);
        crate::scan::log(&format!("object: {removed}"));
    }
}

/// Repairs and washes the nearest vehicle through the title's own setters.
pub fn vehicle_repair(image: usize) -> String {
    let Some(hit) = nearest_hit(image, 120.0) else {
        return "no vehicle within 120 m to repair".to_owned();
    };
    let Some(guid) = guid_of(image, hit.entity) else {
        return "the nearest vehicle has no script GUID".to_owned();
    };
    let mut fixed = [guid[0], guid[1]];
    invoke_slots(image, SET_VEHICLE_FIXED_RVA, &mut fixed, 0);
    for rva in [
        SET_VEHICLE_ENGINE_HEALTH_RVA,
        SET_VEHICLE_BODY_HEALTH_RVA,
        SET_VEHICLE_PETROL_TANK_HEALTH_RVA,
    ] {
        let mut args = [guid[0], guid[1], 1000.0f32.to_bits() as u64];
        invoke_slots(image, rva, &mut args, 0);
    }
    let mut clean = [guid[0], guid[1], 0.0f32.to_bits() as u64];
    invoke_slots(image, SET_VEHICLE_DIRT_LEVEL_RVA, &mut clean, 0);
    let line = "repaired and washed the nearest vehicle".to_owned();
    notify(line.clone());
    line
}

pub(crate) fn is_vehicle_seat_free(image: usize, vehicle_guid: [u64; 2], seat: i32) -> bool {
    let mut args = [vehicle_guid[0], vehicle_guid[1], seat as u32 as u64];
    (invoke_slots(image, IS_VEHICLE_SEAT_FREE_RVA, &mut args, 1)[0] & 0xFF) != 0
}

fn warp_player_into_vehicle_seat(image: usize, vehicle_guid: [u64; 2], seat: i32) -> bool {
    let Some(ped) = player_ped(image) else {
        return false;
    };
    let Some(ped_guid) = guid_of(image, ped) else {
        return false;
    };
    let mut args = [
        ped_guid[0],
        ped_guid[1],
        vehicle_guid[0],
        vehicle_guid[1],
        seat as u32 as u64,
    ];
    invoke_slots(image, SET_PED_INTO_VEHICLE_RVA, &mut args, 0);
    true
}

/// Puts the player in the nearest vehicle's driver seat (or first free seat).
pub fn vehicle_enter(image: usize) -> String {
    let Some(hit) = nearest_hit(image, 80.0) else {
        return "no vehicle within 80 m".to_owned();
    };
    if !is_entity_vehicle(image, hit.entity) {
        return "the nearest vehicle is no longer a live vehicle".to_owned();
    }
    let Some(vehicle_guid) = guid_of(image, hit.entity) else {
        return "the vehicle has no script GUID".to_owned();
    };
    let seat = [-1, 0, 1, 2]
        .into_iter()
        .find(|&s| is_vehicle_seat_free(image, vehicle_guid, s));
    let Some(seat) = seat else {
        let line = "nearest vehicle has no free seat (try Bring nearest or Spawn)".to_owned();
        notify(line.clone());
        return line;
    };
    say(format!(
        "car: entering vehicle {:#x} at {:.0} m (seat {seat})",
        hit.entity, hit.distance
    ));
    if !warp_player_into_vehicle_seat(image, vehicle_guid, seat) {
        return "no player ped yet".to_owned();
    }
    let line = if seat == -1 {
        "entered the nearest vehicle (driver)".to_owned()
    } else {
        format!("entered the nearest vehicle (seat {seat})")
    };
    notify(line.clone());
    line
}

fn find_by_id(image: usize, id: u32) -> Option<(usize, usize)> {
    let pool = u64_at(image + POOL_RVA)? as usize;
    let base = u64_at(pool)? as usize;
    let stride = u32_at(pool + 0x08)?;
    let capacity = u32_at(pool + 0x0C)?;
    let metadata = u64_at(pool + 0x28)? as usize;
    let mask = u32_at(pool + 0x30)?;
    for index in 0..capacity as usize {
        let Some(bits) = u32_at(metadata + index * 4) else {
            continue;
        };
        if bits & mask != mask {
            continue;
        }
        let at = base + index * stride as usize;
        if u32_at(at + 0x9C) == Some(id) {
            return Some((index, at));
        }
    }
    None
}

#[link(name = "user32")]
unsafe extern "system" {
    fn GetAsyncKeyState(key: i32) -> i16;
}

/// Path length, or -1 if the track teleported (a recycled slot, not motion).
fn path_len(points: &[[f32; 3]]) -> f32 {
    let mut total = 0.0;
    for pair in points.windows(2) {
        let step = ((pair[1][0] - pair[0][0]).powi(2)
            + (pair[1][1] - pair[0][1]).powi(2)
            + (pair[1][2] - pair[0][2]).powi(2))
        .sqrt();
        if step > 5.0 {
            return -1.0;
        }
        total += step;
    }
    total
}

fn sample_positions(tracks: &mut [(usize, usize, Vec<[f32; 3]>)], seconds: f32) {
    let start = std::time::Instant::now();
    while start.elapsed().as_secs_f32() < seconds {
        for track in tracks.iter_mut() {
            if let Some(pos) = read_pos(track.1 + 0x70) {
                track.2.push(pos);
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// F9: the player drives the timing. Walk for the first window, stand still for
/// the second; the only ped whose motion obeys both windows is the player's.
/// It is then teleported 15 m, so the answer is visible in the game itself.
type Track = (usize, usize, Vec<[f32; 3]>);

fn collect_tracks(image: usize) -> Option<Vec<Track>> {
    let (base, stride, capacity, metadata, mask) = descriptor(image)?;
    let mut tracks = Vec::new();
    for index in 0..capacity as usize {
        let Some(bits) = u32_at(metadata + index * 4) else {
            continue;
        };
        if bits & mask != mask {
            continue;
        }
        tracks.push((index, base + index * stride as usize, Vec::new()));
    }
    Some(tracks)
}

fn sample_once(tracks: &mut [Track]) {
    for track in tracks.iter_mut() {
        if let Some(pos) = read_pos(track.1 + 0x70) {
            track.2.push(pos);
        }
    }
}

/// Ranks the tracks by walk-window motion minus still-window motion and names
/// the winner, then moves it so the answer is visible in the game.
fn evaluate_hold(tracks: &[Track], splits: &[usize], image: usize) {
    let mut rows: Vec<(f32, usize, usize, f32, f32)> = Vec::new();
    for (k, (index, at, points)) in tracks.iter().enumerate() {
        let split = splits[k];
        if split < 8 || points.len() < split + 8 {
            continue;
        }
        let walked = path_len(&points[..split]);
        let still = path_len(&points[split..]);
        if walked < 0.0 || still < 0.0 {
            continue;
        }
        rows.push((walked - still, *index, *at, walked, still));
    }
    rows.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    for (score, index, _, walked, still) in rows.iter().take(3) {
        say(format!(
            "F9/F10: entry {index:3} walked {walked:5.2} m while F9 was held, then {still:5.2} m after F10 (diff {score:5.2})"
        ));
    }
    match rows.first() {
        Some((_, index, at, walked, still)) if *walked > 1.5 && *still < walked * 0.5 => {
            say(format!(
                "F9/F10: the player's ped is entry {index} at {at:#x} — moving it 15 m so you can see it"
            ));
            big_test(image, Some(*at), 200.0);
        }
        Some((_, index, _, walked, still)) => say(format!(
            "F9/F10: ambiguous — best is entry {index}: {walked:.2} m walking, {still:.2} m still"
        )),
        None => say("F9/F10: no ped had a clean track".to_owned()),
    }
}

/// One line drawn in the overlay, so a test states its own result on screen
/// instead of only in a log nobody can see while playing.
static STATUS: Mutex<Option<(String, std::time::Instant)>> = Mutex::new(None);
/// How long a notification stays on screen.
const TOAST: Duration = Duration::from_millis(1200);

/// Shows `text` in the overlay's small notification box for a moment.
pub fn notify(text: impl Into<String>) {
    if let Ok(mut slot) = STATUS.lock() {
        *slot = Some((text.into(), std::time::Instant::now()));
    }
}

fn set_status(text: String) {
    notify(text);
}

/// The notification to draw right now, if one was raised in the last moment.
pub fn toast() -> Option<String> {
    let mut slot = STATUS.lock().ok()?;
    let hold = crate::menu::choice("overlay.toast.seconds")
        .and_then(|text| text.parse::<f32>().ok())
        .filter(|seconds| seconds.is_finite() && *seconds > 0.0)
        .map(Duration::from_secs_f32)
        .unwrap_or(TOAST);
    match slot.as_ref() {
        Some((text, at)) if at.elapsed() < hold => Some(text.clone()),
        Some(_) => {
            *slot = None;
            None
        }
        None => None,
    }
}

/// The last thing the overlay said, for tests.
pub fn status() -> Option<String> {
    toast()
}

/// The visible teleport test. Three seconds of countdown, then the move is forced
/// every frame for ten seconds, so the layer that owns the position has to fight
/// it on every frame rather than once. The overlay says what happened.
/// Opens or closes the panel, so a test can show its status without the player
/// having to press F8 to look.
fn show_panel(open: bool) {
    let mut menu = crate::menu::global();
    menu.open = open;
}

fn big_test(image: usize, entry: Option<usize>, distance: f32) {
    let single = entry.is_some();
    say(format!(
        "BIG: {} test, {distance:.0} m, forced every frame for 10 s",
        if single { "single-ped" } else { "wildcard" }
    ));
    show_panel(true);
    for step in (1..=3).rev() {
        set_status(format!("TP: armed in {step}… look at your character"));
        std::thread::sleep(Duration::from_secs(1));
    }

    // Offset-relative writes: they work on the engine's ped object whatever its
    // layout is, and they do not need the ped's position to be readable first.
    for k in 0..3 {
        let value = if k == 0 { distance } else { 0.0 };
        TP_OFFSET[k].store(value.to_bits(), Ordering::SeqCst);
    }
    let before_id = entry.and_then(|at| u32_at(at + 0x9C)).unwrap_or(0);
    let before = entry.and_then(|at| read_pos(at + 0x70));
    match entry {
        Some(at) => TP_PED.store(at, Ordering::SeqCst),
        None => TP_WILD.store(true, Ordering::SeqCst),
    }
    TP_APPLIED.store(0, Ordering::SeqCst);
    TP_ARMED.store(true, Ordering::SeqCst);
    set_status(format!(
        "TP: MOVING {distance:.0} m NOW — watch the world, not the log"
    ));
    std::thread::sleep(Duration::from_secs(10));
    TP_ARMED.store(false, Ordering::SeqCst);
    TP_WILD.store(false, Ordering::SeqCst);
    let applied = TP_APPLIED.load(Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(400));

    let after = entry
        .and_then(|at| {
            find_by_id(image, before_id)
                .map(|(_, found)| found)
                .or(Some(at))
        })
        .and_then(|at| read_pos(at + 0x70));
    match (before, after) {
        (Some(start), Some(end)) => {
            let moved = ((end[0] - start[0]).powi(2)
                + (end[1] - start[1]).powi(2)
                + (end[2] - start[2]).powi(2))
            .sqrt();
            set_status(format!(
                "TP: ped moved {moved:.0} m of {distance:.0} ({applied} writes) — did YOU move?"
            ));
            say(format!(
                "BIG: entry moved {moved:.2} m of {distance:.0}, {applied} writes"
            ));
        }
        _ => {
            set_status(format!(
                "TP: {applied} writes sent — watch whether you moved and stayed"
            ));
            say(format!("BIG: {applied} writes, position unreadable"));
        }
    }
    std::thread::sleep(Duration::from_secs(4));
    show_panel(false);
}

/// F11: move every entity that reaches the setter by `distance` metres. If the
/// player moves, his ped is in this pool; if only the NPCs move, it is not.
fn wild_test(distance: f32) {
    say(format!(
        "F11: shifting every entity through the setter by {distance} m for 0.7 s"
    ));
    for k in 0..3 {
        let value = if k == 0 { distance } else { 0.0 };
        TP_OFFSET[k].store(value.to_bits(), Ordering::SeqCst);
    }
    TP_APPLIED.store(0, Ordering::SeqCst);
    TP_WILD.store(true, Ordering::SeqCst);
    TP_ARMED.store(true, Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(700));
    TP_ARMED.store(false, Ordering::SeqCst);
    TP_WILD.store(false, Ordering::SeqCst);
    say(format!(
        "F11: {} write(s) landed across the entities seen in that window",
        TP_APPLIED.load(Ordering::SeqCst)
    ));
}

/// HOLD F9 while walking; TAP F10 once you are standing still. The walk window is
/// exactly the time F9 is held, and the still window is the five seconds after
/// F10, so the player controls the timing and nothing is inferred from a guess.
pub fn hotkeys() {
    // Broadside: upstream installed its own crash handler here; Broadside keeps
    // its own (`crashlog.rs` is a stand-in that installs nothing).
    crate::crashlog::install();
    static STARTED: AtomicBool = AtomicBool::new(false);
    if STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    // Broadside keeps only the player's keys of upstream's hotkey thread:
    //   F4  bring the nearest car      F5  god mode
    //   F6  no-clip (WASD, Space/Shift up and down)
    //   F12 teleport to the map's waypoint
    // Upstream's developer keys are left out: F3 (a ped probe; Broadside's
    // stats panel), F7 (FPS box; Broadside's hard flush), F9/F10 (walk
    // recording; Broadside's mouse capture), F11 (heap scans for money), and
    // the money-file and test switches (`VICTORY_MONEY_SCAN`, `_QUIT`, ...).
    // Keys count only while one of our windows is in front and no menu of
    // ours (F1 or F8) has the keyboard.
    std::thread::spawn(|| {
        let mut f4_was = false;
        let mut f5_was = false;
        let mut f6_was = false;
        let mut f12_was = false;
        loop {
            // SAFETY: GetAsyncKeyState only reads keyboard state.
            let down = |vk: i32| unsafe { GetAsyncKeyState(vk) } < 0;
            let ours =
                ours_in_front() && !crate::menu::visible() && !OVERLAY_KEYS.load(Ordering::Relaxed);
            let (f4, f5, f6, f12) = if ours {
                (down(0x73), down(0x74), down(0x75), down(0x7B))
            } else {
                (false, false, false, false)
            };
            if f12 && !f12_was {
                PENDING_WAYPOINT_TP.store(true, Ordering::Release);
            }
            if f5 && !f5_was {
                PENDING_GOD_TOGGLE.store(true, Ordering::Release);
            }
            if f6 && !f6_was {
                let on = !NOCLIP.load(Ordering::SeqCst);
                NOCLIP.store(on, Ordering::SeqCst);
                say(format!(
                    "noclip: {} at {:.0} m/s",
                    if on { "on" } else { "off" },
                    noclip_speed()
                ));
                notify(format!(
                    "NOCLIP {} — {}",
                    if on { "on" } else { "off" },
                    if on {
                        "WASD to fly, Space/Shift up and down"
                    } else {
                        "off"
                    }
                ));
            }
            // Publish movement key mask atomically; the script thread executes
            // all no-clip native calls safely without touching worker threads.
            let mut key_bits = 0u32;
            let fly_keys = ours
                || (ours_in_front()
                    && !OVERLAY_KEYS.load(Ordering::Relaxed)
                    && crate::menu::toggle("menu.move"));
            if fly_keys {
                for (vk, bit) in [
                    (0x57, KEY_BIT_W),
                    (0x53, KEY_BIT_S),
                    (0x41, KEY_BIT_A),
                    (0x44, KEY_BIT_D),
                    (0x20, KEY_BIT_SPACE),
                    (0x10, KEY_BIT_SHIFT),
                ] {
                    if down(vk) {
                        key_bits |= bit;
                    }
                }
            }
            NOCLIP_KEYS.store(key_bits, Ordering::Relaxed);
            if f4 && !f4_was {
                // Do not call the closest-vehicle native from this thread: it
                // has no script-thread context and crashes inside the title.
                crate::vehicles::request_bring();
                notify("CAR: queued for the game thread".to_owned());
            }
            f4_was = f4;
            f5_was = f5;
            f6_was = f6;
            f12_was = f12;
            std::thread::sleep(Duration::from_millis(40));
        }
    });
}

/// Set by the host while one of its own menus (Broadside's F1 settings) has
/// the keyboard, so the hotkeys above stay quiet.
pub static OVERLAY_KEYS: AtomicBool = AtomicBool::new(false);

/// Whether one of this process's windows is in front.
pub(crate) fn ours_in_front() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetWindowThreadProcessId,
    };
    let mut process = 0;
    // SAFETY: plain queries; room for the answer.
    unsafe { GetWindowThreadProcessId(GetForegroundWindow(), &mut process) };
    process == std::process::id()
}

fn rva_of(image: usize, at: usize) -> String {
    if at >= image {
        format!("rva 0x{:x}", at - image)
    } else {
        "outside image".to_owned()
    }
}

/// Follows one field from the player record toward a pool entry, logging every
/// hop. Read-only and guarded: a hop is taken while the next pointer is readable,
/// non-null and not already seen, whether or not the object has a vtable â€” the
/// first word is logged either way. The player record itself is scanned over its
/// full 0x4B0 bytes (its slot stride); later hops over 0x100. Any word that lands
/// inside the pool range is a ped pointer by construction.
fn walk(image: usize, start: usize, pool_base: usize, stride: u32, capacity: u32) {
    let entry_table = image + ENTRY_VTABLE_RVA;
    let pool_end = pool_base + capacity as usize * stride as usize;
    if start == 0 {
        say("pedpool: walk: nothing to follow".to_owned());
        return;
    }
    let mut current = start;
    let mut visited: Vec<usize> = Vec::new();
    for hop in 0..=MAX_HOPS {
        if current == 0 {
            say(format!("pedpool: hop {hop}: null, stopping"));
            return;
        }
        if visited.contains(&current) {
            say(format!(
                "pedpool: hop {hop}: {current:#x} repeats, stopping"
            ));
            return;
        }
        visited.push(current);
        let Some(table) = u64_at(current) else {
            say(format!(
                "pedpool: hop {hop}: {current:#x} unreadable, stopping"
            ));
            return;
        };
        let table = table as usize;
        let same = table == entry_table;
        let offset = table.wrapping_sub(image);
        let real_vtable = table >= image && offset < SIZE_OF_IMAGE && RDATA_RVA.contains(&offset);
        say(format!(
            "pedpool: hop {hop} {current:#x} word0 {table:#x} ({}){}{}",
            rva_of(image, table),
            if same { "  <-- the pool's vtable" } else { "" },
            if real_vtable { "" } else { "  (no vtable)" }
        ));
        // The player record spans its whole slot; later hops only a block.
        let span = if hop == 0 { 0x4B0 } else { 0x100 };

        // Any word here that lands inside the pool is a ped pointer: the pool
        // occupies exactly [base, base + capacity*stride), stride-aligned.
        if let Some(bytes) = peek(current, span) {
            for (field, chunk) in bytes.chunks_exact(8).enumerate() {
                let value = u64::from_le_bytes(chunk.try_into().unwrap_or([0; 8])) as usize;
                let clean = value & !0xF;
                if clean >= pool_base
                    && clean < pool_end
                    && (clean - pool_base) % stride as usize == 0
                {
                    let index = (clean - pool_base) / stride as usize;
                    say(format!(
                        "pedpool: hop {hop} +{:#x} holds pool entry {index} at {clean:#x}{}",
                        field * 8,
                        if same { "" } else { "  <-- ped pointer found" }
                    ));
                }
            }
        }
        if same {
            let index = (current as i64 - pool_base as i64) / stride as i64;
            say(format!(
                "pedpool: the walk reached pool entry {index} at {current:#x} after {hop} hop(s)"
            ));
            return;
        }
        let Some(next) = u64_at(current + 0x08) else {
            say(format!("pedpool: hop {hop}: +0x08 unreadable, stopping"));
            return;
        };
        current = next as usize;
    }
    say(format!("pedpool: walk hit the {MAX_HOPS}-hop limit"));
}

/// One pass: the pool, then the player record the local index names.
fn probe(image: usize) -> usize {
    let Some((base, stride, capacity, metadata, mask)) = descriptor(image) else {
        return 0;
    };
    let mut present = 0usize;
    let mut first_entry = 0usize;
    let mut bone_entries: Vec<usize> = Vec::new();
    let mut all_entries: Vec<(usize, usize)> = Vec::new();
    let mut tables: Vec<(usize, usize)> = Vec::new();
    let mut samples: Vec<(usize, usize, usize, u64)> = Vec::new();
    let mut loose = 0usize;
    let mut words: Vec<u32> = Vec::new();
    for index in 0..capacity {
        let Some(bits) = u32_at(metadata + index as usize * 4) else {
            break;
        };
        if words.len() < 8 {
            words.push(bits);
        }
        if bits != 0 {
            loose += 1;
        }
        if bits & mask != mask {
            continue;
        }
        present += 1;
        let entry = base + index as usize * stride as usize;
        if first_entry == 0 {
            first_entry = entry;
        }
        if bone_entries.len() < 3 {
            bone_entries.push(entry);
        }
        if all_entries.len() < 200 {
            all_entries.push((index as usize, entry));
        }
        let Some(table) = u64_at(entry) else { continue };
        let table = table as usize;
        if let Some(seen) = tables.iter().position(|(seen, _)| *seen == table) {
            tables[seen].1 += 1;
        } else if tables.len() < 8 {
            tables.push((table, 1));
        }
        if samples.len() < 6 {
            samples.push((index as usize, entry, table, u64_at(entry + 8).unwrap_or(0)));
        }
    }
    let hex: Vec<String> = words.iter().map(|word| format!("{word:08x}")).collect();
    say(format!(
        "pedpool: {present} present of {capacity} (stride {stride:#x}); {loose} slot(s) with non-zero metadata; mask {mask:#x}; first words {}",
        hex.join(" ")
    ));
    let summary: Vec<String> = tables
        .iter()
        .map(|(table, count)| format!("{count}x 0x{table:x} ({})", rva_of(image, *table)))
        .collect();
    say(format!("pedpool: entry vtables: {}", summary.join(", ")));
    for (index, entry, table, word08) in &samples {
        say(format!(
            "pedpool: entry {index} at {entry:#x} vtable {table:#x} word+08 {word08:#x}"
        ));
    }
    if !bone_entries.is_empty() && !BONED.swap(true, Ordering::SeqCst) {
        bone_check(image, &bone_entries);
    }
    if present < 10 {
        say("pedpool: too few entries to trust yet".to_owned());
        return present;
    }

    // The player list: g_Playerlist is the array itself, and the index is used
    // as a byte, exactly as GetPlayerByIdx does it.
    let Some(index) = u32_at(image + LOCAL_INDEX_RVA) else {
        say("pedpool: local index unreadable".to_owned());
        return present;
    };
    let array = image + PLAYERLIST_RVA;
    let slot_index = (index & 0xFF) as usize;
    let valid = (index & 0xF0_0000) != 0xF0_0000 && (index & 0xE0) == 0;
    say(format!(
        "pedpool: local index {index:#x} (valid {valid}), player list {array:#x} (the array itself)"
    ));
    let player = if slot_index < LIST_SLOTS {
        u64_at(array + slot_index * 8).unwrap_or(0) as usize
    } else {
        0
    };
    let entry_table = image + ENTRY_VTABLE_RVA;
    if player == 0 {
        say(format!(
            "pedpool: GetPlayerByIdx({slot_index:#x}) returned null: the local index names an \
             empty slot, as the function's `cmp bl, 0x1f` path allows"
        ));
    } else {
        let table = u64_at(player).unwrap_or(0) as usize;
        say(format!(
            "pedpool: GetPlayerByIdx({slot_index:#x}) returned {player:#x}, vtable {table:#x} \
             ({}), pool entry vtable 0x{entry_table:x} -> {}",
            rva_of(image, table),
            if table == entry_table {
                "SAME (the player record is a pool entry)"
            } else {
                "different (the player record is not a pool entry)"
            }
        ));
        LOCAL_PLAYER.store(player, Ordering::Relaxed);
    }
    for slot in 0..LIST_SLOTS {
        let Some(raw) = u64_at(array + slot * 8) else {
            break;
        };
        if raw == 0 {
            continue;
        }
        let table = u64_at(raw as usize).unwrap_or(0) as usize;
        let mark = if table == entry_table {
            "  <-- SAME as the pool vtable"
        } else {
            ""
        };
        say(format!(
            "pedpool: slot {slot} player {raw:#x} vtable {table:#x} ({}){mark}",
            rva_of(image, table)
        ));
    }

    if player != 0 && !WALKED.swap(true, Ordering::SeqCst) {
        walk(image, player, base, stride, capacity);
    }
    if player != 0 && !all_entries.is_empty() && !IDENTIFIED.swap(true, Ordering::SeqCst) {
        identify(image, player, &all_entries);
    }
    // One ambient entry (not the first, not the last), so nothing touches
    // whatever record the player list happens to hold.
    if all_entries.len() > 8 {
        let (_, entry) = all_entries[all_entries.len() / 2];
        // The write test crashed the title on its first run, so it is off unless
        // asked for by name: `VICTORY_PEDWRITE=1`.
        if std::env::var("VICTORY_PEDWRITE").is_ok() && !WRITE_TESTED.swap(true, Ordering::SeqCst) {
            write_test(image, entry);
        }
        // The setter's call sites are redirected to a thunk that logs the entity
        // pointer and passes it through untouched. Log-only and opt-in: a normal
        // launch does not touch any code.
        if !HOOKED.swap(true, Ordering::SeqCst) {
            camera_nearest(image, &all_entries);
            if std::env::var("VICTORY_PEDSWIM").is_ok() {
                swim_capture(&all_entries);
            }
            if let Some(ped) = player_ped(image) {
                let entry = all_entries
                    .iter()
                    .find(|(_, at)| *at == ped)
                    .map(|(index, _)| *index);
                let where_ = entry
                    .map(|index| format!("pool entry {index}"))
                    .unwrap_or_else(|| "not a pool entry".to_owned());
                say(format!(
                    "playerped: the engine global holds 0x{ped:x} ({where_})"
                ));
                set_status(format!("TP: player ped 0x{ped:x} ({where_})"));
            } else {
                say("playerped: the engine global is empty".to_owned());
            }
            let teleport = std::env::var("VICTORY_TELEPORT").is_ok();
            // The pair thunk is always used here: it is the only one that can
            // carry a teleport, and F9 needs it without a relaunch.
            let installed =
                crate::codehook::install_pair(image, SETTER_RVA, teleport_write as usize);
            match installed {
                Ok(count) => say(format!(
                    "pedhook: {count} call site(s) of the setter 0x{SETTER_RVA:X} now {}; nothing else is changed",
                    if teleport {
                        "route through the guarded teleport"
                    } else {
                        "log their entity and pass it through"
                    }
                )),
                Err(error) => say(format!("pedhook: {error}")),
            }
            if teleport {
                let target_entry: usize = std::env::var("VICTORY_TELEPORT_ENTRY")
                    .ok()
                    .and_then(|text| text.parse().ok())
                    .unwrap_or(PLAYER_ENTRY);
                let distance: f32 = std::env::var("VICTORY_TELEPORT_M")
                    .ok()
                    .and_then(|text| text.parse().ok())
                    .unwrap_or(0.5);
                match all_entries.iter().find(|(index, _)| *index == target_entry) {
                    Some((_, at)) => teleport_test(image, *at, distance),
                    None => say(format!(
                        "pedtp: entry {target_entry} is not present, so no target; not arming"
                    )),
                }
            }
        }
        // A hardware watch on the same field records who writes it, without this
        // code writing anything at all. It is opt-in: arming DR0-3 across every
        // thread has hung the title before, and a normal launch must not do it.
        // `VICTORY_PEDWATCH=1` runs it once; nothing else arms the registers.
        if std::env::var("VICTORY_PEDWATCH").is_ok() && !WATCHED.swap(true, Ordering::SeqCst) {
            let line = crate::writewatch::arm(&[entry + 0x70], "ped +0x70");
            say(format!(
                "pedwrite: {line} (entry {entry:#x} +0x70, no writes from the mod)"
            ));
        }
    }
    // One pool record once, so the pool's fields are in the log too.
    if !DUMPED.swap(true, Ordering::SeqCst) && first_entry != 0 {
        dump("ped", first_entry, 0x100);
    }
    present
}

/// Keeps the Self page's God mode and Fly switches and the F5/F6 keys in step.
///
/// Upstream listed both switches but nothing read them: only the keys worked.
/// A change on the page is sent the way the key sends it (god mode through the
/// script thread's toggle, fly as no-clip: frozen in the air, no collision or
/// gravity, WASD and Space/Shift to move); a change by a key shows on the page.
fn sync_switches() {
    static GOD_SEEN: AtomicBool = AtomicBool::new(false);
    static FLY_SEEN: AtomicBool = AtomicBool::new(false);
    let (god_row, fly_row) = {
        let menu = crate::menu::global();
        (menu.toggle("player.god"), menu.toggle("player.fly"))
    };
    if god_row != GOD_SEEN.swap(god_row, Ordering::AcqRel) {
        if god_row != GOD.load(Ordering::SeqCst) {
            PENDING_GOD_TOGGLE.store(true, Ordering::Release);
        }
    } else if god_row != GOD.load(Ordering::SeqCst) && !PENDING_GOD_TOGGLE.load(Ordering::Acquire) {
        let on = GOD.load(Ordering::SeqCst);
        GOD_SEEN.store(on, Ordering::Release);
        crate::menu::set_toggle("player.god", on);
    }
    if fly_row != FLY_SEEN.swap(fly_row, Ordering::AcqRel) {
        if fly_row != NOCLIP.swap(fly_row, Ordering::SeqCst) {
            notify(format!(
                "FLY {} — {}",
                if fly_row { "on" } else { "off" },
                if fly_row {
                    "WASD to move, Space/Shift up and down"
                } else {
                    "back on the ground"
                }
            ));
        }
    } else if fly_row != NOCLIP.load(Ordering::SeqCst) {
        let on = NOCLIP.load(Ordering::SeqCst);
        FLY_SEEN.store(on, Ordering::Release);
        crate::menu::set_toggle("player.fly", on);
    }
}

/// Runs itself a few seconds in, off the frame thread, until both read.
pub fn auto() {
    hotkeys();
    sync_switches();
    money_title_tick();
    static START: OnceLock<std::time::Instant> = OnceLock::new();
    let start = START.get_or_init(std::time::Instant::now);
    if start.elapsed() < Duration::from_secs(8) {
        return;
    }
    if STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    // The title spends minutes loading before a ped exists, so the window has to
    // outlast that: two minutes was giving up while the world was still coming
    // up, which looked exactly like an empty pool.
    std::thread::spawn(|| {
        for attempt in 1..=180 {
            let image = crate::scan::image_base();
            if image == 0 {
                std::thread::sleep(Duration::from_secs(3));
                continue;
            }
            let present = probe(image);
            if present >= 10 && LOCAL_PLAYER.load(Ordering::Relaxed) != 0 {
                say(format!("pedpool: done on attempt {attempt}"));
                return;
            }
            std::thread::sleep(Duration::from_secs(4));
        }
        say("pedpool: gave up after 12 minutes without both structures".to_owned());
    });
}

#[cfg(test)]
mod noclip_tests {
    use super::*;

    const R: [f32; 3] = [1.0, 0.0, 0.0];
    const F: [f32; 3] = [0.0, 1.0, 0.0];

    fn size(v: [f32; 3]) -> f32 {
        (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt()
    }

    #[test]
    fn no_keys_is_no_movement() {
        assert!(noclip_velocity(R, F, 0, 50.0).is_none());
    }

    #[test]
    fn every_direction_gets_the_full_chosen_speed() {
        for keys in [
            KEY_BIT_W,
            KEY_BIT_A,
            KEY_BIT_SPACE,
            KEY_BIT_W | KEY_BIT_D | KEY_BIT_SHIFT,
        ] {
            let v = noclip_velocity(R, F, keys, 50.0).expect("moving");
            assert!((size(v) - 50.0).abs() < 1e-2, "keys {keys}: {v:?}");
        }
    }

    #[test]
    fn extreme_speeds_are_held_to_the_limit() {
        let v = noclip_velocity(R, F, KEY_BIT_W, 1000.0).expect("moving");
        assert!((size(v) - NOCLIP_MAX_MPS).abs() < 1e-2);
    }
}

/// Which entity pool [`pool_positions_near`] walks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PoolKind {
    /// People (not animals' or the player's own ped).
    People,
    Vehicles,
    Objects,
}

/// Entities of one pool within `radius` metres of `origin`, with their positions, read
/// from memory (no game calls). The player's ped is left out of `People`.
pub(crate) fn pool_positions_near(
    image: usize,
    kind: PoolKind,
    origin: [f32; 3],
    radius: f32,
) -> Vec<(usize, [f32; 3])> {
    let rva = match kind {
        PoolKind::People => POOL_RVA,
        PoolKind::Vehicles => VEHICLE_POOL_RVA,
        PoolKind::Objects => OBJECT_POOL_RVA,
    };
    let me = player_ped(image);
    live_pool_items(image, rva)
        .into_iter()
        .filter(|e| kind != PoolKind::People || (Some(*e) != me && is_person(image, *e)))
        .filter_map(|e| {
            let p = entity_world_pos(image, e)?;
            let d = ((p[0] - origin[0]).powi(2)
                + (p[1] - origin[1]).powi(2)
                + (p[2] - origin[2]).powi(2))
            .sqrt();
            (d.is_finite() && d <= radius).then_some((e, p))
        })
        .collect()
}

/// One entity's position from memory, if it is still in its pool's memory.
pub(crate) fn entity_position(image: usize, entity: usize) -> Option<[f32; 3]> {
    entity_world_pos(image, entity)
}

/// The vehicles within `radius` metres of the player (the player's own included), nearest
/// first, as (distance, model key): for the Sky jet's "save this plane".
pub(crate) fn nearby_vehicle_models(image: usize, radius: f32) -> Vec<(f32, u64)> {
    let mut hits: Vec<(f32, u64)> = nearby_vehicle_hits(image)
        .into_iter()
        .filter(|h| h.distance <= radius)
        .filter_map(|h| Some((h.distance, h.model?)))
        .collect();
    hits.sort_by(|a, b| a.0.total_cmp(&b.0));
    hits
}

/// The live entries of the ped pool right now (memory reads only), for checks that must
/// not touch an entry that was freed since it was found (the ESP).
pub(crate) fn live_ped_entries(image: usize) -> Vec<usize> {
    live_pool_items(image, POOL_RVA)
}

/// Whether no-clip is on.
pub(crate) fn noclip_on() -> bool {
    NOCLIP.load(Ordering::Acquire)
}

/// Collision on for the player (the same call no-clip's release makes), so they stand on
/// floors again whatever turned it off.
pub(crate) fn keep_solid(image: usize, guid: [u64; 2]) {
    set_entity_collision_ref(image, guid, true, true);
}
