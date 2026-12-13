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
pub fn call(_image: usize, name: &str, args: &mut [u64], ret_count: u32) -> Option<[u64; 4]> {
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

thread_local! {
    /// Where a faulting guarded call resumes (the context captured before it), or null.
    static RESUME: std::cell::Cell<*mut windows_sys::Win32::System::Diagnostics::Debug::CONTEXT> =
        const { std::cell::Cell::new(std::ptr::null_mut()) };
    /// Set when a guarded call faulted.
    static FAULTED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Turns an access violation inside a guarded call on this thread into a return to the
/// point captured before it; every other exception goes on to the other handlers.
unsafe extern "system" fn guard_handler(
    info: *mut windows_sys::Win32::System::Diagnostics::Debug::EXCEPTION_POINTERS,
) -> i32 {
    const ACCESS_VIOLATION: i32 = 0xC000_0005_u32 as i32;
    // SAFETY: the system hands a valid record and context.
    unsafe {
        if (*(*info).ExceptionRecord).ExceptionCode != ACCESS_VIOLATION {
            return 0;
        }
        let resume = RESUME
            .try_with(|r| r.replace(std::ptr::null_mut()))
            .unwrap_or(std::ptr::null_mut());
        if resume.is_null() {
            return 0;
        }
        let _ = FAULTED.try_with(|f| f.set(true));
        *(*info).ContextRecord = *resume;
    }
    -1
}

/// [`call`], except that a native which faults (reads memory that is not there) does not
/// take the game down: the call returns `Err` instead. For asking the game questions it
/// may not expect, such as what kind of weapon an item is.
#[inline(never)]
pub fn call_guarded(
    image: usize,
    name: &str,
    args: &mut [u64],
    ret_count: u32,
) -> Result<Option<[u64; 4]>, ()> {
    use windows_sys::Win32::System::Diagnostics::Debug::{
        AddVectoredExceptionHandler, CONTEXT, RtlCaptureContext,
    };
    static INSTALLED: OnceLock<()> = OnceLock::new();
    INSTALLED.get_or_init(|| {
        // SAFETY: registers a handler that only acts while a guarded call is running.
        unsafe { AddVectoredExceptionHandler(1, Some(guard_handler)) };
    });
    // SAFETY: CONTEXT is plain data; zero is a valid start.
    let mut resume: Box<CONTEXT> = Box::new(unsafe { std::mem::zeroed() });
    FAULTED.with(|f| f.set(false));
    // SAFETY: fills the context with this point's registers. A fault in the call below
    // comes back here a second time, with FAULTED set.
    unsafe { RtlCaptureContext(&mut *resume) };
    // SAFETY: a plain read; volatile so the second arrival here reads it again.
    if FAULTED.with(|f| unsafe { std::ptr::read_volatile(f.as_ptr()) }) {
        return Err(());
    }
    RESUME.with(|r| r.set(&mut *resume));
    let ret = call(image, name, args, ret_count);
    RESUME.with(|r| r.set(std::ptr::null_mut()));
    Ok(ret)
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
        if !(byte(i)? == 0x83
            && byte(i + 1)? == 0x79
            && byte(i + 2)? == 0x10
            && byte(i + 3)? == 0x00)
        {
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
    // Fix criminal profile: the police's open reports and how hard they come at you.
    ("CANCEL_ALL_POLICE_REPORTS", 0x898F_4E90_4B06_F050),
    ("RESET_WANTED_LEVEL_DIFFICULTY", 0x7174_F351_F9D2_EB0E),
    // Body: the protagonist's weight, muscle and strength ranks (ids from Nod Menu, MIT).
    ("SET_ATTRIBUTE_BASE_RANK", 0xA2B8_2B1A_A25E_D1FD),
    ("GET_ATTRIBUTE_RANK", 0xD6FB_F21F_5B37_1DC1),
    // A body refresh after the ranks change (tried in order; any may be absent).
    ("_GET_PERSCHAR_INDEX_FROM_PED_INDEX", 0xC2AF_EF69_CD5E_1C47),
    ("_GET_PERSCHAR_OUTFIT", 0x8213_FCAC_2369_AA2B),
    ("_SET_PERSCHAR_OUTFIT", 0x12E2_F421_D207_632D),
    ("_UPDATE_PED_VARIATION", 0xCC8C_A3E8_8256_E58F),
    // kit2: slow-mo sound, animal attack, heli tail rotor.
    ("ACTIVATE_AUDIO_SLOWMO_MODE", 0x45D1_4887_2FEF_FA2D),
    ("DEACTIVATE_AUDIO_SLOWMO_MODE", 0x4CD9_D3A9_2239_CA2A),
    ("_SET_ANIMAL_IS_WILD", 0x320C_3FF4_5146_827B),
    ("TASK_COMBAT_ANIMAL_CHARGE_PED", 0x3066_0C97_11C5_5BEB),
    ("SET_VEHICLE_OUT_OF_CONTROL", 0x6F3C_6EA7_5E7D_4D13),
    ("SET_ENTITY_ANGULAR_VELOCITY", 0x6C02_4422_F1CA_C1EA),
    ("IS_THIS_MODEL_A_HELI", 0x6241_EB3F_464A_92E9),
    // Collision checks and the full restore after no-clip.
    ("GET_ENTITY_COLLISION_DISABLED", 0xF0BA_5625_55D0_522C),
    ("SET_ENTITY_COMPLETELY_DISABLE_COLLISION", 0xB7EC_78A5_1FA7_F137),
    // Fall speed: how fast the player falls, and whether the chute is out.
    ("GET_ENTITY_VELOCITY", 0x2730_6B56_B7FA_2D4E),
    ("GET_PED_PARACHUTE_STATE", 0x8336_8649_8630_267D),
    // kit.rs (ids and arguments from Nod Menu's SDK, MIT).
    ("SET_PED_HEIGHT_CM", 0x895D_CFB4_6986_74C9),
    ("RESET_PED_STAMINA", 0x38FC_39F2_C9AE_C500),
    ("SET_PLAYER_UNDERWATER_BREATH_PERCENT", 0x16CA_1E25_4AE0_61BD),
    ("VI_FILL_PLAYER_SPECIAL_ABILITY_PART", 0xFBAE_C255_4BC0_3245),
    ("IS_PLAYER_BEING_ARRESTED", 0x9C3A_7C8B_37E7_C516),
    ("RESET_PLAYER_ARREST_STATE", 0x3CE0_E8AF_ED6E_86CE),
    ("SET_POLICE_DISPATCH_DISABLED", 0xBD98_CF67_6638_B3A1),
    ("SET_CRIME_REPORTS_DISABLED", 0xD41C_3E86_7A5D_4652),
    ("TASK_VEHICLE_DRIVE_TO_COORD", 0x9A62_8858_1D5D_55D0),
    ("SET_PED_INFINITE_AMMO_ALL", 0xB974_9640_0434_A90C),
    ("GET_PLAYERS_LAST_VEHICLE", 0xF4F4_E615_D069_188D),
    ("SET_MINIMAP_FOW_REVEAL_COORDINATE", 0xA991_3491_8CCB_7BFD),
    ("IS_RECIPE_AVAILABLE_FOR_VEHICLE", 0x2A3E_F9B7_C56C_783A),
    ("ADD_VEHICLE_RECIPE", 0xF8D9_720A_B963_3C40),
    ("BUSYSPINNER_OFF", 0xF157_B2F9_A70B_BE46),
    ("_CLOSE_ALL_UIAPPS", 0xDCF3_A5ED_5284_8F08),
    ("SUPPRESS_SHOCKING_EVENTS_NEXT_FRAME", 0xB1B1_B196_7B66_B052),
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
    (
        "SET_PED_TO_PLAYER_WEAPON_DAMAGE_MODIFIER",
        0xEE48_4EF5_2885_1B79,
    ),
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
    (
        "SET_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME",
        0x03D8_4ECC_9F9C_8B14,
    ),
    (
        "SET_RANDOM_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME",
        0x1F6E_15F3_E06E_2BBB,
    ),
    (
        "SET_PARKED_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME",
        0xC729_E2B5_0120_5689,
    ),
    (
        "_SET_AMBIENT_PED_DENSITY_MULTIPLIER_THIS_FRAME",
        0x1DF5_91DA_54F2_AAC0,
    ),
    (
        "SET_SCENARIO_PED_DENSITY_MULTIPLIER_THIS_FRAME",
        0x5E3F_C767_85AA_9EBC,
    ),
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
    (
        "SCRIPT_THREAD_ITERATOR_GET_NEXT_THREAD_ID",
        0x817C_8283_C31C_04E9,
    ),
    ("_GET_HASH_OF_THREAD", 0xCA4D_7C2F_8DB3_4762),
    // Give weapons: which kind each weapon is, so only guns and explosives are handed over.
    ("IS_WEAPON_VALID", 0xA30C_CB4C_6C83_8EE9),
    ("IS_WEAPON_A_GUN", 0x1142_46A2_8FA4_1D68),
    ("IS_WEAPON_MELEE_WEAPON", 0x2BDF_BF25_6A6C_7C23),
    ("IS_WEAPON_PISTOL", 0xCE11_2549_2239_B0A1),
    ("IS_WEAPON_REVOLVER", 0xA57D_CD44_3DED_0E2F),
    ("IS_WEAPON_RIFLE", 0x8140_3BDF_F57D_CE84),
    ("IS_WEAPON_SHOTGUN", 0xB131_6A2A_38AC_79E8),
    ("IS_WEAPON_REPEATER", 0x4FF5_6462_2CF5_23FA),
    ("_IS_WEAPON_SNIPER", 0x7BFB_8D1A_9529_9AB7),
    ("_IS_WEAPON_THROWABLE", 0xED25_7DEE_CF18_3E94),
    ("_IS_WEAPON_KIT", 0x57AB_0704_9545_284F),
    ("_IS_WEAPON_BINOCULARS", 0x895E_AD20_37AC_DCF1),
    ("GET_WEAPONTYPE_GROUP", 0xAE66_00DA_1235_EB35),
    // Bodyguards: who is fighting the player, and no running away.
    ("IS_PED_IN_COMBAT", 0x9959_D871_B7A6_0E03),
    ("SET_PED_FLEE_ATTRIBUTES", 0x8371_2836_8F5D_2EEC),
    (
        "SET_BLOCKING_OF_NON_TEMPORARY_EVENTS",
        0x9268_240B_6075_56B2,
    ),
    ("SET_PED_COMBAT_MOVEMENT", 0x6504_2FA8_B263_5EFF),
    // Physics gun: where the grab point is on the body, and a pull at that point.
    (
        "GET_OFFSET_FROM_ENTITY_GIVEN_WORLD_COORDS",
        0xD365_1963_B683_94E5,
    ),
    (
        "GET_OFFSET_FROM_ENTITY_IN_WORLD_COORDS",
        0x4F1E_D7B7_E766_0CD7,
    ),
    ("APPLY_FORCE_TO_ENTITY", 0xCCC0_F63B_0EA1_70A2),
    // Head pop: where the head is, whether the player fired, and a dead body brought back
    // so its head takes hits again.
    ("GET_WORLD_POSITION_OF_ENTITY_BONE", 0xCB97_E35A_7D30_5AF1),
    ("IS_PED_SHOOTING", 0x32F8_0E5E_CB9E_97D7),
    ("REVIVE_INJURED_PED", 0x7732_6631_7275_327C),
    ("RESURRECT_PED", 0x7463_9FCA_8E43_717C),
    ("SET_ENTITY_MAX_HEALTH", 0x7A68_274A_E991_8309),
    ("SET_ENTITY_HEALTH", 0x7420_54EA_53D8_9812),
    // Hulk slam: whether the player is off the ground.
    ("IS_ENTITY_IN_AIR", 0xB68D_FF49_7791_C813),
    // Skydive: the free-fall pose.
    ("TASK_SKY_DIVE", 0x1AC9_4F5F_9FE8_C930),
    // The world (the game's own list): sea, wind direction, far lights, bullet hits, clock.
    ("WATER_OVERRIDE_SET_STRENGTH", 0x4D39_395F_74FB_E457),
    ("SET_CALMED_WAVE_HEIGHT_SCALER", 0x7231_1B09_CC69_CACF),
    ("SET_WIND_DIRECTION", 0xA0A8_2DD5_D52B_BF6E),
    ("_DISABLE_FAR_ARTIFICIAL_LIGHTS", 0x953D_8116_32D7_B1D0),
    ("SET_PARTICLE_FX_BULLET_IMPACT_SCALE", 0xF073_8B2F_5AC3_7282),
    ("GET_MILLISECONDS_PER_GAME_MINUTE", 0x9AFE_13AD_1B34_72ED),
    ("_SET_MILLISECONDS_PER_GAME_MINUTE", 0xB725_3097_FB11_24C7),
    // Bodyguards at the wheel.
    ("GET_PED_IN_VEHICLE_SEAT", 0x8F49_AC99_44BF_22DD),
    ("TASK_VEHICLE_DRIVE_WANDER", 0x62CC_82FF_B7FE_BD6A),
    ("TASK_HELI_MISSION", 0x785D_414B_252F_D61E),
    ("TASK_PLANE_MISSION", 0xAB17_C477_DC8F_C32E),
    // Interior floors (falling through a building or plane interior entered by no-clip).
    ("GET_INTERIOR_AT_COORDS", 0xA3B9_6F8F_322C_9361),
    ("PIN_INTERIOR_IN_MEMORY", 0x4097_FE97_42C2_CC15),
    ("IS_INTERIOR_READY", 0x2BA2_4037_6BEA_9F2D),
    ("HAS_COLLISION_LOADED_AROUND_ENTITY", 0xAD46_30A3_414E_9FF6),
    ("SET_ENTITY_LOAD_COLLISION_FLAG", 0x12B7_F8D1_6461_1CE5),
    ("SET_DRIVER_ABILITY", 0xFBD0_3A3C_4E6A_0057),
    ("SET_ENTITY_HEADING", 0xBA3B_9AE4_30D4_63F9),
    ("TASK_PAUSE", 0x4F35_6FBD_18C5_D992),
    ("HAS_ENTITY_CLEAR_LOS_TO_ENTITY", 0xD2DC_5E53_0320_0848),
    ("GET_GAMEPLAY_CAM_FOV", 0x3113_91AF_0956_91A5),
    ("IS_PED_HUMAN", 0x566D_8862_467F_F9E2),
    // Physics gun on living people: free to go limp by the game's own falling.
    ("CLEAR_RAGDOLL_BLOCKING_FLAGS", 0x302F_F5B4_2792_EFE0),
    // More fun (found in the game's own list, 2026-12-06).
    ("SET_GRAVITY_LEVEL", 0x469B_4D71_49A5_CD26),
    ("SET_RAIN", 0xD97C_F029_E6C2_03FA),
    ("SET_WIND_SPEED", 0x23FB_5660_2FF3_D27D),
    ("SET_PED_GRAVITY", 0x4952_69F5_600B_B849),
    ("SET_VEHICLE_CHEAT_POWER_INCREASE", 0xAD41_E5E7_3182_066B),
    ("SET_WHEELIE_ENABLED", 0x8FB5_0530_6D7A_104C),
    ("SET_VEHICLE_TYRE_BURST", 0x7EBE_F0D1_E7E8_8C8D),
    (
        "SET_ALLOW_VEHICLE_EXPLODES_ON_CONTACT",
        0x1282_1C60_72CD_CF5F,
    ),
    // Teleport to the mission objective: the blips on the map.
    ("DOES_BLIP_EXIST", 0xBF7F_4C4E_327D_05E8),
    ("GET_BLIP_COORDS", 0x6842_59FC_DFE3_CE68),
    ("GET_BLIP_FROM_ENTITY", 0x4292_902F_92D3_BE57),
];

/// The image's executable sections, as (start, end) addresses.
fn code_ranges(image: usize) -> Vec<(usize, usize)> {
    let u32_at = |at: usize| -> Option<u32> {
        let mut b = [0u8; 4];
        crate::player::read_raw(at, &mut b).then(|| u32::from_le_bytes(b))
    };
    let mut out = Vec::new();
    let Some(lfanew) = u32_at(image + 0x3C) else {
        return out;
    };
    let nt = image + lfanew as usize;
    let Some(counts) = u32_at(nt + 4) else {
        return out;
    };
    let sections = (counts >> 16) as usize;
    let Some(opt) = u32_at(nt + 0x14) else {
        return out;
    };
    let first = nt + 0x18 + (opt & 0xFFFF) as usize;
    for s in 0..sections.min(96) {
        let at = first + s * 40;
        let (Some(vsize), Some(va), Some(flags)) =
            (u32_at(at + 8), u32_at(at + 12), u32_at(at + 36))
        else {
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
                    j as i64
                        + 6
                        + i64::from(i32::from_le_bytes([
                            buf[j + 2],
                            buf[j + 3],
                            buf[j + 4],
                            buf[j + 5],
                        ]))
                }
                _ => continue,
            };
            return target >= 0 && (target as usize) <= cold && cold < target as usize + 8;
        }
        return false;
    }
    false
}

/// For each of `ids`: how many `mov r64, <id>` the code holds, and the handlers whose cold
/// block loads it. One pass over the code for every id (it was one pass per id, ~70 ms each).
fn find_all_by_id(
    image: usize,
    ranges: &[(usize, usize)],
    ids: &[u64],
) -> HashMap<u64, (usize, Vec<usize>)> {
    const CHUNK: usize = 4 << 20;
    const BACK: usize = 0x4000;
    let mut out: HashMap<u64, (usize, Vec<usize>)> =
        ids.iter().map(|id| (*id, (0, Vec::new()))).collect();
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
                if !(0xB8..=0xBF).contains(&buf[k - 1]) || !(buf[k - 2] == 0x48 || buf[k - 2] == 0x49) {
                    continue;
                }
                let value = u64::from_le_bytes(buf[k..k + 8].try_into().unwrap_or_default());
                let Some((hits, found)) = out.get_mut(&value) else {
                    continue;
                };
                let id = value;
                *hits += 1;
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
    out
}

/// The handler for `id` from [`find_all_by_id`]'s result, if exactly one function is it.
fn found_by_id(all: &HashMap<u64, (usize, Vec<usize>)>, id: u64) -> Option<usize> {
    let (hits, found) = all.get(&id)?;
    if found.len() != 1 {
        crate::scan::log(&format!(
            "natives: id {id:016X}: {hits} id match(es) in code, {} function(s) found",
            found.len()
        ));
    }
    (found.len() == 1).then(|| found[0])
}

/// Bytes of code the by-id search could not read (logged after it).
static UNREAD: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Looks up [`BY_ID`] and adds what is found to `map`.
fn bind_by_id(image: usize, map: &mut HashMap<&'static str, usize>) {
    let ranges = code_ranges(image);
    let began = std::time::Instant::now();
    let ids: Vec<u64> = BY_ID.iter().map(|(_, id)| *id).collect();
    let all = find_all_by_id(image, &ranges, &ids);
    for (name, id) in BY_ID {
        match found_by_id(&all, *id) {
            Some(addr) if name.ends_with("#selftest") => {
                let table = NATIVES
                    .iter()
                    .find(|n| n.0 == "ADD_EXPLOSION")
                    .map(|n| image + n.1);
                crate::scan::log(&format!(
                    "natives: by-id self-test ADD_EXPLOSION found at rva 0x{:X}, table rva 0x{:X}: {}",
                    addr - image,
                    table.map_or(0, |t| t - image),
                    if Some(addr) == table {
                        "MATCH"
                    } else {
                        "MISMATCH"
                    }
                ));
            }
            Some(addr) => {
                map.insert(*name, addr);
                crate::scan::log(&format!(
                    "natives: {name} (id {id:016X}) bound by id at rva 0x{:X}",
                    addr - image
                ));
            }
            None => crate::scan::log(&format!(
                "natives: {name} (id {id:016X}) not found by id; not bound"
            )),
        }
    }
    crate::scan::log(&format!(
        "natives: by-id lookup took {} ms over {} code range(s), {} KB unreadable",
        began.elapsed().as_millis(),
        ranges.len(),
        UNREAD.load(std::sync::atomic::Ordering::Relaxed) / 1024
    ));
}
