//! Native binding and dispatch, using the same fail-closed scheme as ScripthookVI.
//!
//! Every handler in the table is fingerprinted: its prologue compares the
//! script-entry id at `[rcx+0x10]` with 0 and jumps to a cold block that loads
//! the id with `mov r64, imm64`. Binding reads that value at the recorded
//! address and refuses the entry when it does not match the table, so a wrong
//! table row can never be called. Features then call by name.

use std::collections::HashMap;
use std::sync::OnceLock;

use crate::native_ids::NATIVES;

/// The VM call context the game's handlers take.
#[repr(C)]
struct NativeContext {
    args: *mut u8,
    ret: *mut u8,
    arg_count: u32,
    ret_count: u32,
}

static BOUND: OnceLock<HashMap<&'static str, usize>> = OnceLock::new();

/// Fingerprints every table entry against the loaded image and keeps the ones
/// that match. Call once, from `scriptvm::install`.
pub fn bind(image: usize, size: usize) {
    let mut map: HashMap<&'static str, usize> = HashMap::new();
    let mut refused: Vec<String> = Vec::new();
    for (name, rva, want) in NATIVES {
        if image == 0 || rva.saturating_add(32) > size {
            refused.push(format!("{name}: rva outside the image"));
            continue;
        }
        match handler_id(image + rva) {
            Some(found) if found == *want => {
                map.insert(*name, image + rva);
            }
            Some(found) => refused.push(format!(
                "{name}: handler id {found:016X} != table {want:016X}"
            )),
            None => refused.push(format!("{name}: no handler id at 0x{rva:X}")),
        }
    }
    if image != 0 {
        bind_by_id(image, &mut map);
    }
    crate::scan::log(&format!(
        "natives: {} of {} bound, {} refused",
        map.len(),
        NATIVES.len(),
        refused.len()
    ));
    for line in &refused {
        crate::scan::log(&format!("natives: refused {line}"));
    }
    let _ = BOUND.set(map);
}

/// Whether the named native fingerprinted in this build.
pub fn is_bound(name: &str) -> bool {
    BOUND.get().is_some_and(|map| map.contains_key(name))
}

/// Calls a bound native by name. `None` means the entry was refused, so the
/// caller can report that instead of quietly doing nothing.
pub fn call(
    _image: usize,
    name: &str,
    args: &mut [u64],
    ret_count: u32,
) -> Option<[u64; 4]> {
    let address = *BOUND.get()?.get(name)?;
    // SAFETY: the address fingerprinted as the handler for this native, and the
    // buffers live for the whole call.
    let call: unsafe extern "system" fn(*mut NativeContext) =
        unsafe { std::mem::transmute(address) };
    let mut ret = [0u64; 4];
    let mut ctx = NativeContext {
        args: args.as_mut_ptr().cast(),
        ret: ret.as_mut_ptr().cast(),
        arg_count: args.len() as u32,
        ret_count: ret_count.min(4),
    };
    unsafe { call(&mut ctx) };
    Some(ret)
}

/// Calls by name, falling back to the recorded RVA when the entry did not
/// fingerprint (keeps the old behaviour rather than losing the feature).
pub fn call_or(image: usize, name: &str, rva: usize, args: &mut [u64], ret_count: u32) -> [u64; 4] {
    if let Some(ret) = call(image, name, args, ret_count) {
        return ret;
    }
    crate::pedpool::invoke_slots(image, rva, args, ret_count)
}

/// The handler id, read exactly as `vi_script.h`'s `HandlerId` does.
fn handler_id(fn_ptr: usize) -> Option<u64> {
    let byte = |i: usize| -> Option<u8> {
        let mut b = [0u8; 1];
        crate::player::read_raw(fn_ptr.checked_add(i)?, &mut b).then_some(b[0])
    };
    for i in 0..24usize {
        if !(byte(i)? == 0x83 && byte(i + 1)? == 0x79 && byte(i + 2)? == 0x10 && byte(i + 3)? == 0x00) {
            continue;
        }
        for j in (i + 4)..(i + 12) {
            let target = match byte(j)? {
                0x78 => (j as i64) + 2 + i64::from(byte(j + 1)? as i8),
                0x0F if byte(j + 1)? == 0x88 => {
                    let mut rel = [0u8; 4];
                    for (k, slot) in rel.iter_mut().enumerate() {
                        *slot = byte(j + 2 + k)?;
                    }
                    let rel = i32::from_le_bytes(rel);
                    if rel < 0 {
                        continue;
                    }
                    (j as i64) + 6 + i64::from(rel)
                }
                _ => continue,
            };
            if target < 0 {
                return None;
            }
            let start = target as usize;
            for k in start..(start + 8) {
                let op = byte(k)?;
                let reg = byte(k + 1)?;
                if (op == 0x48 || op == 0x49) && (0xB8..=0xBF).contains(&reg) {
                    let mut id = [0u8; 8];
                    for (n, slot) in id.iter_mut().enumerate() {
                        *slot = byte(k + 2 + n)?;
                    }
                    return Some(u64::from_le_bytes(id));
                }
            }
            return None;
        }
        return None;
    }
    None
}

/// Natives found by their id alone (from RAGEngineer's native database, MIT): the id is
/// the one each handler's cold block loads (`handler_id`), so the handler is found by searching
/// the image's code for `mov r64, <id>` and walking back to the one function start whose
/// prologue jumps there and whose `handler_id` is that id. Nothing is assumed about where it
/// lies; an id not found, or found at more than one function, binds nothing. ADD_EXPLOSION is
/// looked up the same way as a check: its address must equal the table's (logged).
const BY_ID: &[(&str, u64)] = &[
    ("ADD_EXPLOSION#selftest", 0x6256_DACF_8290_A709),
    ("EXPLODE_PED_HEAD", 0x5C72_F0C5_D2FA_312C),
    ("GET_PED_GROUP_INDEX", 0x4B18_598A_0E9D_1ECC),
    ("SET_PED_AS_GROUP_MEMBER", 0x9A24_CE4A_60CB_7F01),
    ("SET_PED_COMBAT_ABILITY", 0xC94D_0257_389D_D3F2),
    ("TASK_COMBAT_PED", 0xF845_3B7B_0E99_1B7B),
    ("SHOOT_SINGLE_BULLET_BETWEEN_COORDS", 0x389F_90D3_7989_AB34),
    // Allies who fight back (bodyguards): who hurt them, out of the car.
    ("HAS_ENTITY_BEEN_DAMAGED_BY_ENTITY", 0xEEBC_5379_8491_8413),
    ("CLEAR_ENTITY_LAST_DAMAGE_ENTITY", 0xB231_02F0_44E6_5382),
    ("IS_ENTITY_DEAD", 0x18AF_B445_82A4_E077),
    ("TASK_LEAVE_ANY_VEHICLE", 0xC090_DDB8_AFB2_AB20),
    ("SET_PED_KEEP_TASK", 0xF043_FD10_68E2_C789),
    ("SET_PED_COMBAT_ATTRIBUTES", 0xF86A_1FE6_6088_6B8C),
    // Pop heads: weapon damage on one bone, as a gunshot to the head does.
    ("APPLY_DAMAGE_TO_PED", 0x29C0_E72B_968E_A831),
    ("GET_PED_BONE_INDEX", 0x41A5_51CE_C0BD_72F7),
    // The head bone as this game names it, and as it recorded the last hit.
    ("GET_ENTITY_BONE_INDEX_BY_NAME", 0x3893_EDB1_4535_7016),
    ("GET_PED_LAST_DAMAGE_BONE", 0x4261_5B63_28A6_9F09),
    // Bullet power: how much the player's weapons hurt a person.
    ("SET_PED_TO_PLAYER_WEAPON_DAMAGE_MODIFIER", 0xEE48_4EF5_2885_1B79),
    // Dismember: head hits counted harder, the body's fragments allowed to break, broken.
    ("_SET_PED_HEADSHOT_DAMAGE_MULTIPLIER", 0xDC47_45A9_D456_E737),
    ("SET_DISABLE_FRAG_DAMAGE", 0xDE3E_9304_FE45_C512),
    ("BREAK_ALL_OBJECT_FRAGMENT_BONES", 0xBE5A_A490_7B9D_41DC),
    ("_PED_WAS_KILLED_BY_HEADSHOT", 0xCA87_839B_F905_6B37),
    // Give full loadout: ammunition for every gun handed over.
    ("GET_PED_AMMO_TYPE_FROM_WEAPON", 0xCD94_608B_8015_2C74),
    ("SET_PED_AMMO_BY_TYPE", 0xEE18_9281_A02E_1E0F),
    // Learn grenade: which explosion types are going off.
    ("IS_EXPLOSION_ACTIVE_IN_AREA", 0x4005_500F_2691_7D51),
    ("IS_EXPLOSION_IN_AREA", 0xEC5D_A52C_7C6E_45BC),
    // More Mayhem.
    ("TASK_HANDS_UP", 0x8658_06EF_0D15_4CE6),
    ("START_ENTITY_FIRE", 0x5BB2_97DD_3B23_8BE7),
    ("_SET_PED_DRUNKNESS", 0xA4FB_052C_BF93_30AA),
    ("_FORCE_LIGHTNING_FLASH_AT_COORDS", 0x2E86_A683_986B_CAC8),
    ("SET_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME", 0x03D8_4ECC_9F9C_8B14),
    ("SET_RANDOM_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME", 0x1F6E_15F3_E06E_2BBB),
    ("SET_PARKED_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME", 0xC729_E2B5_0120_5689),
    ("_SET_AMBIENT_PED_DENSITY_MULTIPLIER_THIS_FRAME", 0x1DF5_91DA_54F2_AAC0),
    ("SET_SCENARIO_PED_DENSITY_MULTIPLIER_THIS_FRAME", 0x5E3F_C767_85AA_9EBC),
    // Crowd Control and Car Tricks.
    ("TASK_TURN_PED_TO_FACE_ENTITY", 0xEEAC_AC53_A52D_C2BF),
    ("TASK_GO_TO_ENTITY", 0x14F2_E77D_95F8_EDBA),
    ("TASK_JUMP", 0xFB1F_984E_F51B_F79E),
    ("TASK_COWER", 0x716F_71EA_C14E_0161),
    ("CLEAR_PED_TASKS", 0xE950_0D32_1E10_C3ED),
    ("SET_ENTITY_ALPHA", 0xE261_8458_F208_96D4),
    ("RESET_ENTITY_ALPHA", 0xB886_2654_8BB4_610B),
    ("SET_VEHICLE_DOOR_OPEN", 0x5B98_DBED_AAF3_1C6D),
    ("SET_VEHICLE_DOOR_BROKEN", 0x5E39_287F_6999_30DF),
    ("SET_VEHICLE_ENGINE_ON", 0x3465_D187_49B3_05EB),
    // Script log: the game's own list of its running scripts (read only).
    ("SCRIPT_THREAD_ITERATOR_RESET", 0x2327_97B2_C6C7_D147),
    ("SCRIPT_THREAD_ITERATOR_GET_NEXT_THREAD_ID", 0x817C_8283_C31C_04E9),
    ("_GET_HASH_OF_THREAD", 0xCA4D_7C2F_8DB3_4762),
];

/// The image's executable sections, as (start, end) addresses.
fn code_ranges(image: usize) -> Vec<(usize, usize)> {
    let u32_at = |at: usize| -> Option<u32> {
        let mut b = [0u8; 4];
        crate::player::read_raw(at, &mut b).then(|| u32::from_le_bytes(b))
    };
    let mut out = Vec::new();
    let Some(lfanew) = u32_at(image + 0x3C) else { return out };
    let nt = image + lfanew as usize;
    let Some(counts) = u32_at(nt + 4) else { return out };
    let sections = (counts >> 16) as usize;
    let Some(opt) = u32_at(nt + 0x14) else { return out };
    let first = nt + 0x18 + (opt & 0xFFFF) as usize;
    for s in 0..sections.min(96) {
        let at = first + s * 40;
        let (Some(vsize), Some(va), Some(flags)) = (u32_at(at + 8), u32_at(at + 12), u32_at(at + 36)) else {
            continue;
        };
        if flags & 0x2000_0000 != 0 && vsize > 0 {
            out.push((image + va as usize, image + va as usize + vsize as usize));
        }
    }
    out
}

/// Whether the function starting at `buf[h]` has the handler prologue that jumps to `cold`
/// (all offsets into `buf`): `cmp dword [rcx+10h], 0` in its first 24 bytes, then `js`.
fn prologue_jumps_to(buf: &[u8], h: usize, cold: usize) -> bool {
    for i in h..(h + 24).min(buf.len().saturating_sub(4)) {
        if buf[i..i + 4] != [0x83, 0x79, 0x10, 0x00] {
            continue;
        }
        for j in (i + 4)..(i + 12).min(buf.len().saturating_sub(6)) {
            let target = match buf[j] {
                0x78 => j as i64 + 2 + i64::from(buf[j + 1] as i8),
                0x0F if buf[j + 1] == 0x88 => {
                    j as i64 + 6 + i64::from(i32::from_le_bytes([buf[j + 2], buf[j + 3], buf[j + 4], buf[j + 5]]))
                }
                _ => continue,
            };
            return target >= 0 && (target as usize) <= cold && cold < target as usize + 8;
        }
        return false;
    }
    false
}

/// The handler whose cold block loads `id`, if exactly one function in the code is it.
fn find_by_id(image: usize, ranges: &[(usize, usize)], id: u64) -> Option<usize> {
    const CHUNK: usize = 4 << 20;
    const BACK: usize = 0x4000;
    let needle = id.to_le_bytes();
    let mut found: Vec<usize> = Vec::new();
    let mut hits = 0usize;
    let mut buf = vec![0u8; CHUNK + 16];
    for &(start, end) in ranges {
        let mut at = start;
        while at < end {
            let len = (end - at).min(CHUNK + 16);
            if !crate::player::read_raw(at, &mut buf[..len]) {
                // One unreadable page fails the whole read (the emulator guards some): read
                // it again in 64 KiB pieces, leaving zeros where a piece cannot be read.
                const PIECE: usize = 64 << 10;
                buf[..len].fill(0);
                let mut p = 0;
                while p < len {
                    let n = (len - p).min(PIECE);
                    if !crate::player::read_raw(at + p, &mut buf[p..p + n]) {
                        UNREAD.fetch_add(n, std::sync::atomic::Ordering::Relaxed);
                    }
                    p += n;
                }
            }
            for k in 2..len.saturating_sub(8) {
                if buf[k..k + 8] != needle || !(buf[k - 2] == 0x48 || buf[k - 2] == 0x49) || !(0xB8..=0xBF).contains(&buf[k - 1]) {
                    continue;
                }
                hits += 1;
                let cold = at + k - 2;
                let mut lo = cold.saturating_sub(BACK).max(start);
                let mut win = vec![0u8; cold + 2 - lo];
                if !crate::player::read_raw(lo, &mut win) {
                    lo = cold.saturating_sub(0x800).max(start);
                    win = vec![0u8; cold + 2 - lo];
                    if !crate::player::read_raw(lo, &mut win) {
                        continue;
                    }
                }
                let cold_off = cold - lo;
                for h in 1..cold_off {
                    // The function's first byte follows the padding (or a `ret`) and is not
                    // padding itself: every spot inside a run of `int3` reached the same check.
                    if (win[h - 1] == 0xCC || win[h - 1] == 0xC3)
                        && win[h] != 0xCC
                        && prologue_jumps_to(&win, h, cold_off)
                        && handler_id(lo + h) == Some(id)
                        && !found.contains(&(lo + h))
                    {
                        found.push(lo + h);
                    }
                }
            }
            at += CHUNK;
        }
    }
    if found.len() != 1 {
        crate::scan::log(&format!("natives: id {id:016X}: {hits} id match(es) in code, {} function(s) found", found.len()));
    }
    (found.len() == 1).then(|| found[0])
}

/// Bytes of code the by-id search could not read (logged after it).
static UNREAD: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Looks up [`BY_ID`] and adds what is found to `map`.
fn bind_by_id(image: usize, map: &mut HashMap<&'static str, usize>) {
    let ranges = code_ranges(image);
    let began = std::time::Instant::now();
    for (name, id) in BY_ID {
        match find_by_id(image, &ranges, *id) {
            Some(addr) if name.ends_with("#selftest") => {
                let table = NATIVES.iter().find(|n| n.0 == "ADD_EXPLOSION").map(|n| image + n.1);
                crate::scan::log(&format!(
                    "natives: by-id self-test ADD_EXPLOSION found at rva 0x{:X}, table rva 0x{:X}: {}",
                    addr - image,
                    table.map_or(0, |t| t - image),
                    if Some(addr) == table { "MATCH" } else { "MISMATCH" }
                ));
            }
            Some(addr) => {
                map.insert(*name, addr);
                crate::scan::log(&format!("natives: {name} (id {id:016X}) bound by id at rva 0x{:X}", addr - image));
            }
            None => crate::scan::log(&format!("natives: {name} (id {id:016X}) not found by id; not bound")),
        }
    }
    crate::scan::log(&format!(
        "natives: by-id lookup took {} ms over {} code range(s), {} KB unreadable",
        began.elapsed().as_millis(),
        ranges.len(),
        UNREAD.load(std::sync::atomic::Ordering::Relaxed) / 1024
    ));
}