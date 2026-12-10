//! Script VM hooks and asynchronous entity spawning (Xbox Series build `1794606036`).
//!
//! Why this exists:
//! * The game has no synchronous `CREATE_VEHICLE(model, x, y, z, heading)`. Every
//!   entity creation native (`VI_CREATE_VEHICLE_ASYNC`, `VI_CREATE_PED_ASYNC`,
//!   `VI_CREATE_OBJECT_ASYNC`) is asynchronous and returns a GC-managed script
//!   `Task<T>`.
//! * Calling script natives from the present thread or from transform-setter
//!   worker threads (`0x11D0A0`) has no valid script thread/heap context and
//!   freezes or crashes the engine.
//! * Calling `VI_CREATE_*_ASYNC` directly without a closed `Task<T>` type token
//!   from a linked script program crashes the garbage collector.
//! * Calling an async creator under script heap 0 faults in the pooled
//!   allocator; we enter script heap 2 (`0x644B10` / `0x644920`) around the
//!   VM call.
//! * The async native registers its `Task<T>` under a weak GC handle (table 0),
//!   so the runtime reclaims it within frames unless we take a strong table-2
//!   handle (`0x381A110` / `0x205D410`) until the entity reference arrives at
//!   `task + 0x28`.
//!
//! We hook two functions before title code starts (strictly verified against
//! build `1794606036` prologue bytes so other builds are untouched):
//! 1. `script_program_link` (`0x3E09470`) to record linked script programs
//!    (specifically module `0x48391B87`, `native`).
//! 2. `script_call` (`0x3DE1F10`) to run queued vehicle/ped/object actions and
//!    poll active async spawn tasks right after an outermost game `script_call`
//!    returns, on a genuine idle game script thread.

use std::cell::Cell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use crate::hooks::Hook;
use crate::player;

// ---------------------------------------------------------------------------
// Build 1794606036 (game version 1.0.2.1 Xbox Series) verified RVAs and constants
// ---------------------------------------------------------------------------

const MIN_IMAGE_SIZE: usize = 0x0500_0000;

/// `script_program_link(program: *mut u8)` — resolves imports/types on link.
const SCRIPT_PROGRAM_LINK_RVA: usize = 0x03E0_9470;
const SCRIPT_PROGRAM_LINK_PROLOGUE: [u8; 15] = [
    0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x30, 0x66, 0x83, 0x79, 0x18, 0x6F, 0x48, 0x89, 0xCE,
];

/// `script_call(thread, fn_ref, argc, args, ret, retc) -> i64` — VM entry.
const SCRIPT_CALL_RVA: usize = 0x03DE_1F10;
const SCRIPT_CALL_PROLOGUE: [u8; 14] = [
    0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x30,
];

/// `script_scope_leave` (`0x65FD0`): byte +10 is `mov rax, gs:[0x58]`, which
/// `victory-loader` rewrites to `E8 <rel32> 0F 1F 40 00` when the title's
/// static TLS index is non-zero.
const SCOPE_LEAVE_GS_READ_RVA: usize = 0x0006_5FD0 + 10;

/// Global table of 3 script heap pointers (`heap[2]` is at `+16`).
const SCRIPT_HEAP_TABLE_RVA: usize = 0x0ABC_3C20;
/// `enter_script_heap(saved: *mut [u32; 16], index: u32) -> *mut u32`.
const SCRIPT_HEAP_ENTER_RVA: usize = 0x0064_4B10;
/// `leave_script_heap(saved: *mut [u32; 16]) -> i64`.
const SCRIPT_HEAP_LEAVE_RVA: usize = 0x0064_4920;

/// Strong GC handle helpers (table 2):
/// `pin(holder: *mut [u32; 4], object: u64) -> u8`
/// `unpin(holder: *mut [u32; 4]) -> i64`
const SCRIPT_PIN_RVA: usize = 0x0381_A110;
const SCRIPT_UNPIN_RVA: usize = 0x0205_D410;

/// Offset in engine TLS block of the current script instance pointer.
const TLS_CURRENT_SCRIPT_INSTANCE: usize = 5240;

/// Module `native` (program name hash `0x48391B87`) metadata for build `1794606036`.
pub const NATIVE_PROGRAM_HASH: u32 = 0x4839_1B87;
const NATIVE_CODE_SIZE: u32 = 0x30528;
/// Shipped wrapper for `VI_CREATE_PED_ASYNC` (13 caller cells -> 1 `Task<Ped>`).
const PED_WRAPPER_OFFSET: u32 = 0x18247;
/// Shipped wrapper for `VI_CREATE_OBJECT_ASYNC` (10 caller cells -> 1 `Task<Object>`).
const OBJECT_WRAPPER_OFFSET: u32 = 0x1BE38;
/// Closed `Task<Vehicle>` type handle inside module `native`'s type table.
const VEHICLE_TASK_TYPE: u32 = 0x0AFA;
/// `VI_CREATE_VEHICLE_ASYNC` native handler offset relative to `script_native_base`.
const CREATE_VEHICLE_ASYNC_RVA: u32 = 0x04A8_0260;
/// `_GIVE_WEAPON_COLLECTION_TO_PED` native handler offset. Called through the
/// game's own script wrapper so the inventory grant runs inside a real script
/// program (a direct call from the tick is silently ignored by the engine).
const GIVE_COLLECTION_RVA: u32 = 0x04A8_7EA0;
/// `VI_GIVE_ITEM_TO_PED_ASYNC` native handler offset. The trainer's working
/// weapon route: a 48-byte item block plus a Task type token.
const ITEM_GIVE_RVA: u32 = 0x04A8_7F20;

/// Program struct offsets (`vi_script.h`).
const PROG_NAME_HASH: usize = 0x10;
const PROG_RESOURCE_VERSION: usize = 0x18;
const PROG_RESOURCE_VERSION_EXPECTED: u16 = 111;
const PROG_TYPE_COUNT: usize = 0x2C;
const PROG_TYPES: usize = 0x30;
const PROG_CODE_BASE: usize = 0xE8;
const PROG_CODE_SIZE: usize = 0xF8;
const PROG_IMPORT_COUNT: usize = 0x144;
const PROG_IMPORTS: usize = 0x148;
const TYPE_RECORD_STRIDE: usize = 136;
const IMPORT_ENTRY_STRIDE: usize = 24;

/// Thread layout offsets (`vi_script.h`).
const THREAD_STATE: usize = 0x10;
const THREAD_FRAMES_BASE: usize = 0x40;
const THREAD_FRAME: usize = 0x48;
const THREAD_FRAMES_END: usize = 0x58;
const THREAD_LOCALS_BASE: usize = 0x68;
const THREAD_LOCALS_TOP: usize = 0x70;
const THREAD_LOCALS_END: usize = 0x78;
const THREAD_STACK_BASE: usize = 0x80;
const THREAD_STACK_END: usize = 0x88;
const THREAD_STACK_TOP: usize = 0x90;
const THREAD_FRAME_SIZE: usize = 56;

/// Xbox build `1794606036` VM operand block-A XOR key and encode multiplier (`0x6D^-1 mod 256 = 0x65`).
const XBOX_KEY_A: [u8; 8] = [0x85, 0x94, 0xA7, 0xB6, 0xC1, 0xD0, 0xE3, 0xF2];
const XBOX_ENCODE_MUL: u8 = 0x65;
#[cfg(test)]
const XBOX_DECODE_MUL: u8 = 0x6D;

/// Exact 35-byte donor bytecode of `native + 0x18247` (`VI_CREATE_PED_ASYNC` wrapper).
/// Copies 13 caller cells, appends a closed `Task<T>` type token, invokes a 14-cell
/// async native, and returns the resulting `Task<T>`.
const PED_WRAPPER_DONOR: [u8; 35] = [
    0x37, 0xAB, 0x95, 0x7A, 0x08, 0xB0, 0x17, 0xE0, 0x5E, 0xA4, 0xEB, 0x85, 0xC2, 0x1C, 0xE0, 0xAB,
    0x9D, 0xAA, 0x66, 0x33, 0x47, 0x96, 0x6D, 0xA7, 0xB6, 0x1F, 0xCD, 0x35, 0xA8, 0x8B, 0x22, 0x47,
    0xB5, 0x8D, 0xE6,
];

/// Minimum spacing between script ticks (~66 Hz).
const TICK_INTERVAL_MS: u64 = 15;
/// Maximum retries when the borrowed thread has no entity-owning script instance.
const MAX_SPAWN_RETRIES: u32 = 12;
const RETRY_DELAY_MS: u64 = 200;
/// Timeout waiting for a pinned async task to yield an entity reference.
const TASK_TIMEOUT_MS: u64 = 25_000;

// ---------------------------------------------------------------------------
// Global runtime state
// ---------------------------------------------------------------------------

type ProgramLinkFn = unsafe extern "system" fn(*mut u8);
type ScriptCallFn = unsafe extern "system" fn(
    *mut u8,
    *mut ScriptFnRef,
    u32,
    *const u64,
    *mut u64,
    u32,
) -> i64;
type TlsArrayThunk = unsafe extern "system" fn() -> usize;

#[repr(C)]
struct ScriptFnRef {
    offset: u32,
    pad: u32,
    program: usize,
}

static IMAGE_BASE: AtomicUsize = AtomicUsize::new(0);
static LINK_ORIG: AtomicUsize = AtomicUsize::new(0);
static CALL_ORIG: AtomicUsize = AtomicUsize::new(0);
static TLS_THUNK: AtomicUsize = AtomicUsize::new(0);
static NATIVE_PROGRAM: AtomicUsize = AtomicUsize::new(0);
static SCRIPT_TICKS: AtomicU64 = AtomicU64::new(0);
static LAST_TICK_MS: AtomicU64 = AtomicU64::new(0);
static TICK_BUSY: AtomicBool = AtomicBool::new(false);

/// The player's ped as last seen by [`settling`]; 0 while there is none.
static SEEN_PED: AtomicUsize = AtomicUsize::new(0);
/// Until when (`now_ms`) the features sit out after the player appeared or was replaced.
static SETTLE_UNTIL_MS: AtomicU64 = AtomicU64::new(0);
/// How long a new world gets to come up before the features touch it again.
const SETTLE_MS: u64 = 10_000;

/// Whether the world is between players: none yet, or one that appeared or was replaced
/// (a save loaded, a restart) less than [`SETTLE_MS`] ago. Loading a save takes the
/// title's scripts down and links them again; nothing of the menu's runs meanwhile.
fn settling(image: usize, now: u64) -> bool {
    let ped = crate::pedpool::player_ped(image).unwrap_or(0);
    let seen = SEEN_PED.swap(ped, Ordering::AcqRel);
    if ped == 0 {
        return true;
    }
    if seen != ped {
        SETTLE_UNTIL_MS.store(now + SETTLE_MS, Ordering::Release);
        crate::scan::log(&format!("scriptvm: the player is {ped:#x} (was {seen:#x}): features wait {SETTLE_MS} ms"));
        if seen != 0 {
            crate::pedpool::notify("Mods paused while the world loads");
        }
    }
    now < SETTLE_UNTIL_MS.load(Ordering::Acquire)
}

/// Whether the menu's game features should sit out now (see [`settling`]), for the
/// host's per-frame ticks.
pub fn world_settling() -> bool {
    SEEN_PED.load(Ordering::Acquire) == 0 || now_ms() < SETTLE_UNTIL_MS.load(Ordering::Acquire)
}
static INSTALLED: AtomicBool = AtomicBool::new(false);
/// True while an async spawn is waiting to retry on a *different* script thread
/// (e.g. a world/story script thread instead of a UI/HUD thread).
static SPAWN_RETRY_NEEDED: AtomicBool = AtomicBool::new(false);
/// Thread pointer of the last script thread whose `VI_CREATE_*_ASYNC` returned
/// status 5 (`failed_at_once`), so we skip it and catch a different thread.
static LAST_REJECTED_THREAD: AtomicUsize = AtomicUsize::new(0);

static EPOCH: OnceLock<Instant> = OnceLock::new();
/// Keep installed hooks alive for the lifetime of the process.
static HOOKS: OnceLock<(Hook, Hook)> = OnceLock::new();
static PROGRAMS: OnceLock<Mutex<HashMap<u32, usize>>> = OnceLock::new();
static VEHICLE_STUBS: OnceLock<Mutex<HashMap<(usize, u32), (usize, u32)>>> = OnceLock::new();

thread_local! {
    static CALL_DEPTH: Cell<u32> = const { Cell::new(0) };
    static CURRENT_TICK_THREAD: Cell<usize> = const { Cell::new(0) };
}

/// The script thread being ticked now (0 outside a tick), for item gives made from a
/// spawn finishing.
pub(crate) fn current_thread() -> usize {
    CURRENT_TICK_THREAD.with(Cell::get)
}

fn now_ms() -> u64 {
    EPOCH.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// Whether the script VM hooks are installed and ready.
pub fn is_installed() -> bool {
    INSTALLED.load(Ordering::Acquire)
}

/// Whether the `native` script program (`0x48391B87`) has been linked yet.
pub fn is_ready() -> bool {
    is_installed() && NATIVE_PROGRAM.load(Ordering::Acquire) != 0
}

/// How many script-thread ticks have executed so far.
pub fn tick_count() -> u64 {
    SCRIPT_TICKS.load(Ordering::Relaxed)
}

// ---------------------------------------------------------------------------
// Installation (called before title threads start)
// ---------------------------------------------------------------------------

/// Installs the verified `script_program_link` and `script_call` hooks on the
/// mapped game image. Safe no-op if the image does not match build `1794606036`.
#[cfg(windows)]
pub fn install(image_base: usize, image_size: usize) {
    if INSTALLED.load(Ordering::Acquire) || image_base == 0 || image_size < MIN_IMAGE_SIZE {
        return;
    }
    IMAGE_BASE.store(image_base, Ordering::Release);
    resolve_tls_thunk(image_base);
    // Fingerprint the native table now, before any feature ticks.
    crate::natives::bind(image_base, image_size);

    let link_target = image_base + SCRIPT_PROGRAM_LINK_RVA;
    let call_target = image_base + SCRIPT_CALL_RVA;

    // SAFETY: called from `apps/victory/src/run.rs` after `load` and before
    // `spawn_main`, so no title threads are executing these prologues yet.
    let link_hook = unsafe {
        Hook::install_verified(
            "script_program_link",
            link_target,
            program_link_detour as *const () as usize,
            &SCRIPT_PROGRAM_LINK_PROLOGUE,
        )
    };
    let link_hook = match link_hook {
        Ok(h) => h,
        Err(err) => {
            tracing::warn!(error = %err, "scriptvm: program link hook skipped");
            crate::scan::log(&format!("scriptvm: program link hook skipped: {err}"));
            return;
        }
    };
    LINK_ORIG.store(link_hook.trampoline(), Ordering::Release);

    // SAFETY: same as above.
    let call_hook = unsafe {
        Hook::install_verified(
            "script_call",
            call_target,
            script_call_detour as *const () as usize,
            &SCRIPT_CALL_PROLOGUE,
        )
    };
    let call_hook = match call_hook {
        Ok(h) => h,
        Err(err) => {
            drop(link_hook);
            LINK_ORIG.store(0, Ordering::Release);
            tracing::warn!(error = %err, "scriptvm: script_call hook skipped");
            crate::scan::log(&format!("scriptvm: script_call hook skipped: {err}"));
            return;
        }
    };
    CALL_ORIG.store(call_hook.trampoline(), Ordering::Release);

    let _ = HOOKS.set((link_hook, call_hook));
    INSTALLED.store(true, Ordering::Release);
    let tls_mode = if TLS_THUNK.load(Ordering::Relaxed) != 0 {
        "host thunk"
    } else {
        "gs:[0x58]"
    };
    let msg = format!(
        "scriptvm: installed on image {image_base:#x} (TLS via {tls_mode}); async spawner active"
    );
    tracing::info!("{msg}");
    crate::scan::log(&msg);
}

#[cfg(not(windows))]
pub fn install(_image_base: usize, _image_size: usize) {}

/// Resolves the title TLS array thunk from `script_scope_leave + 10`, where
/// `victory-loader` rewrites `mov rax, gs:[0x58]` to `E8 <rel32> 0F 1F 40 00`.
#[cfg(windows)]
fn resolve_tls_thunk(image_base: usize) {
    let site = image_base + SCOPE_LEAVE_GS_READ_RVA;
    let mut bytes = [0u8; 5];
    if !player::read_raw(site, &mut bytes) || bytes[0] != 0xE8 {
        return;
    }
    let rel = i32::from_le_bytes([bytes[1], bytes[2], bytes[3], bytes[4]]) as isize;
    let thunk = (site as isize).wrapping_add(5).wrapping_add(rel) as usize;
    if thunk > 0x1_0000 {
        TLS_THUNK.store(thunk, Ordering::Release);
    }
}

/// Returns the title's engine TLS block (slot 0 of the title's TLS array).
#[cfg(windows)]
fn engine_tls_block() -> usize {
    let array = {
        let thunk = TLS_THUNK.load(Ordering::Acquire);
        if thunk != 0 {
            // SAFETY: resolved from `victory-loader`'s `mov rax, gs:[0x58]` thunk.
            let f: TlsArrayThunk = unsafe { std::mem::transmute(thunk) };
            unsafe { f() }
        } else {
            let arr: usize;
            // SAFETY: reads the current thread's TEB TLS array pointer.
            unsafe {
                std::arch::asm!("mov {}, gs:[0x58]", out(reg) arr, options(nostack, readonly));
            }
            arr
        }
    };
    if array < 0x1_0000 {
        return 0;
    }
    read_usize(array).unwrap_or(0)
}

#[cfg(not(windows))]
fn engine_tls_block() -> usize {
    0
}

/// Returns the current thread's active script instance pointer from engine TLS
/// (`+5240`), or `0` if this thread is not currently bound to a script instance.
fn current_script_instance() -> usize {
    let tls = engine_tls_block();
    if tls < 0x1_0000 {
        return 0;
    }
    read_usize(tls + TLS_CURRENT_SCRIPT_INSTANCE).unwrap_or(0)
}

// ---------------------------------------------------------------------------
// Detours
// ---------------------------------------------------------------------------

unsafe extern "system" fn program_link_detour(program: *mut u8) {
    let orig_addr = LINK_ORIG.load(Ordering::Acquire);
    if orig_addr != 0 {
        // SAFETY: trampoline built by `Hook::install_verified` for `script_program_link`.
        let orig: ProgramLinkFn = unsafe { std::mem::transmute(orig_addr) };
        unsafe { orig(program) };
    }
    let addr = program as usize;
    if addr < 0x1_0000 {
        return;
    }
    let version = read_u16(addr + PROG_RESOURCE_VERSION);
    let name_hash = read_u32(addr + PROG_NAME_HASH);
    if version == Some(PROG_RESOURCE_VERSION_EXPECTED)
        && let Some(hash) = name_hash
    {
        if hash == NATIVE_PROGRAM_HASH {
            NATIVE_PROGRAM.store(addr, Ordering::Release);
            crate::scan::log(&format!(
                "scriptvm: captured module native (0x{hash:08X}) at {addr:#x}"
            ));
        }
        if let Ok(mut map) = PROGRAMS.get_or_init(|| Mutex::new(HashMap::new())).lock() {
            map.insert(hash, addr);
        }
        crate::scriptlog::note_loaded(hash);
        dump_program(hash, addr);
    }
}

/// `VIX_SCRIPT_DUMP=1`: every script program the game links is written, decrypted as it
/// sits in memory, to `<menu folder>/script-dump/<hash>/` (its header, its code, and each
/// block its header points at), once per program. Off by default; only reads.
fn dump_program(hash: u32, program: usize) {
    static ON: OnceLock<bool> = OnceLock::new();
    if !*ON.get_or_init(|| std::env::var("VIX_SCRIPT_DUMP").is_ok_and(|v| v.trim() == "1")) {
        return;
    }
    static SEEN: Mutex<Option<std::collections::HashSet<u32>>> = Mutex::new(None);
    {
        let Ok(mut seen) = SEEN.lock() else { return };
        if !seen.get_or_insert_with(Default::default).insert(hash) {
            return;
        }
    }
    let dir = crate::menu::root_dir().join("script-dump").join(format!("{hash:08X}"));
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    const HEADER: usize = 0x400;
    const MAX_BLOCK: usize = 8 << 20;
    const PIECE: usize = 4096;
    // Reads up to `max` bytes from `at`, stopping at the first page that cannot be read.
    let grab = |at: usize, max: usize| -> Vec<u8> {
        let mut out = Vec::new();
        let mut buf = vec![0u8; PIECE];
        while out.len() < max {
            let n = (max - out.len()).min(PIECE);
            if !player::read_raw(at + out.len(), &mut buf[..n]) {
                break;
            }
            out.extend_from_slice(&buf[..n]);
        }
        out
    };
    let header = grab(program, HEADER);
    let _ = std::fs::write(dir.join("header.bin"), &header);
    if let (Some(code), Some(size)) =
        (read_usize(program + PROG_CODE_BASE), read_u32(program + PROG_CODE_SIZE))
        && code > 0x1_0000
    {
        let _ = std::fs::write(dir.join("code.bin"), grab(code, (size as usize).min(MAX_BLOCK)));
    }
    // Every pointer in the header: dumped up to the next header pointer above it (or 1 MiB).
    let mut ptrs: Vec<(usize, usize)> = header
        .chunks_exact(8)
        .enumerate()
        .map(|(i, c)| (i * 8, u64::from_le_bytes(c.try_into().unwrap()) as usize))
        .filter(|&(_, v)| v > 0x1_0000 && v < 0x7FFF_FFFF_FFFF && v != program)
        .collect();
    ptrs.sort_by_key(|&(_, v)| v);
    ptrs.dedup_by_key(|p| p.1);
    for i in 0..ptrs.len() {
        let (field, at) = ptrs[i];
        let limit = ptrs.get(i + 1).map_or(1 << 20, |n| (n.1 - at).min(MAX_BLOCK));
        let bytes = grab(at, limit.min(MAX_BLOCK));
        if !bytes.is_empty() {
            let _ = std::fs::write(dir.join(format!("field-{field:03X}-{at:X}.bin")), bytes);
        }
    }
    crate::scan::log(&format!("scriptvm: dumped program 0x{hash:08X} to {}", dir.display()));
}

unsafe extern "system" fn script_call_detour(
    thread: *mut u8,
    fn_ref: *mut ScriptFnRef,
    argc: u32,
    args: *const u64,
    ret: *mut u64,
    retc: u32,
) -> i64 {
    let orig_addr = CALL_ORIG.load(Ordering::Acquire);
    if orig_addr == 0 {
        return 0;
    }
    // SAFETY: trampoline built by `Hook::install_verified` for `script_call`.
    let orig: ScriptCallFn = unsafe { std::mem::transmute(orig_addr) };

    if !fn_ref.is_null() {
        // SAFETY: the game's own function reference, live for this call.
        let (program, offset) = unsafe { ((*fn_ref).program, (*fn_ref).offset) };
        crate::scriptlog::note_call(program, offset);
    }
    let prev_depth = CALL_DEPTH.with(|d| {
        let cur = d.get();
        d.set(cur.saturating_add(1));
        cur
    });
    let result = unsafe { orig(thread, fn_ref, argc, args, ret, retc) };
    CALL_DEPTH.with(|d| d.set(prev_depth));

    if prev_depth == 0 {
        maybe_tick(thread as usize);
    }
    result
}

/// The name hash of a linked program, or `None` when `program` is not one.
pub fn program_hash(program: usize) -> Option<u32> {
    if program < 0x1_0000
        || read_u16(program + PROG_RESOURCE_VERSION) != Some(PROG_RESOURCE_VERSION_EXPECTED)
    {
        return None;
    }
    read_u32(program + PROG_NAME_HASH)
}

fn maybe_tick(thread: usize) {
    if thread < 0x1_0000 {
        return;
    }
    let image = IMAGE_BASE.load(Ordering::Acquire);
    if image == 0 {
        return;
    }
    let now = now_ms();
    let last = LAST_TICK_MS.load(Ordering::Relaxed);
    // Fast-path: if an async spawn is waiting to retry and we just landed on a
    // *different* script thread than the one that rejected it, bypass the 15 ms
    // interval so we catch an entity-owning story thread instead of always
    // hitting the first UI/HUD thread every frame!
    let fast_retry = SPAWN_RETRY_NEEDED.load(Ordering::Acquire)
        && thread != LAST_REJECTED_THREAD.load(Ordering::Relaxed);
    if !fast_retry && now.saturating_sub(last) < TICK_INTERVAL_MS {
        return;
    }
    if TICK_BUSY.swap(true, Ordering::Acquire) {
        return;
    }
    let now = now_ms();
    if !fast_retry && now.saturating_sub(LAST_TICK_MS.load(Ordering::Relaxed)) < TICK_INTERVAL_MS {
        TICK_BUSY.store(false, Ordering::Release);
        return;
    }
    if !fast_retry {
        LAST_TICK_MS.store(now, Ordering::Relaxed);
    }
    if settling(image, now) {
        TICK_BUSY.store(false, Ordering::Release);
        return;
    }

    if thread_looks_valid(thread) {
        let tick = SCRIPT_TICKS.fetch_add(1, Ordering::Relaxed);
        if tick == 0 {
            crate::scan::log(&format!(
                "scriptvm: first script tick on idle thread {thread:#x}"
            ));
        }
        CURRENT_TICK_THREAD.with(|t| t.set(thread));
        if fast_retry {
            step_active_spawns(image, thread, now);
        } else {
            crate::pedpool::script_player_tick(image);
            step_active_spawns(image, thread, now);
            crate::vehicles::script_thread_tick(image);
            crate::wardrobe::script_thread_tick(image);
            crate::weapons::script_thread_tick(image, thread);
            crate::weather::script_thread_tick(image);
            crate::money::script_thread_tick(image);
            crate::emotes::script_thread_tick(image);
            crate::pedpool::object_selftest(image);
            crate::pedpool::poll_deletions(image);
            crate::pedpool::cpp_selftest(image);
            crate::extras::script_thread_tick(image);
            crate::more::script_thread_tick(image);
            crate::kit::script_thread_tick(image);
        crate::zombie::script_thread_tick(image);
        crate::kit2::script_thread_tick(image);
            crate::tricks::script_thread_tick(image);
            crate::sticky::script_thread_tick(image);
            crate::camprobe::script_thread_tick(image);
            crate::scriptlog::script_thread_tick(image, now);
        }
        CURRENT_TICK_THREAD.with(|t| t.set(0));
    }

    TICK_BUSY.store(false, Ordering::Release);
}

// ---------------------------------------------------------------------------
// Safe memory readers + layout validators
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

fn read_u8(at: usize) -> Option<u8> {
    let mut b = [0u8; 1];
    player::read_raw(at, &mut b).then(|| b[0])
}

/// Validates a `scrThread` layout (`ThreadView::LooksValid` from `vi_script.h`)
/// using fault-safe reads before we invoke `script_call` on it.
fn thread_looks_valid(thread: usize) -> bool {
    let (Some(fb), Some(cur), Some(fe)) = (
        read_usize(thread + THREAD_FRAMES_BASE),
        read_usize(thread + THREAD_FRAME),
        read_usize(thread + THREAD_FRAMES_END),
    ) else {
        return false;
    };
    let (Some(lb), Some(lt), Some(le)) = (
        read_usize(thread + THREAD_LOCALS_BASE),
        read_usize(thread + THREAD_LOCALS_TOP),
        read_usize(thread + THREAD_LOCALS_END),
    ) else {
        return false;
    };
    let (Some(sb), Some(st), Some(se)) = (
        read_usize(thread + THREAD_STACK_BASE),
        read_usize(thread + THREAD_STACK_TOP),
        read_usize(thread + THREAD_STACK_END),
    ) else {
        return false;
    };
    let Some(state) = read_u8(thread + THREAD_STATE) else {
        return false;
    };
    if fb == 0 || lb == 0 || sb == 0 {
        return false;
    }
    if !(lb <= lt && lt <= le && sb <= st && st <= se) {
        return false;
    }
    let next = cur.wrapping_add(THREAD_FRAME_SIZE);
    if next < fb || next > fe {
        return false;
    }
    if !(next - fb).is_multiple_of(THREAD_FRAME_SIZE) {
        return false;
    }
    if !(fe - fb).is_multiple_of(THREAD_FRAME_SIZE)
        || !(le - lb).is_multiple_of(8)
        || !(se - sb).is_multiple_of(8)
    {
        return false;
    }
    state <= 8
}

// ---------------------------------------------------------------------------
// Synthesized Vehicle VM Wrapper (port of `vi_vehicle_experiment.h`)
// ---------------------------------------------------------------------------

/// Validates the closed `Task<Vehicle>` type record in module `native`.
pub fn valid_vehicle_task_type(handle: u32, base_token: u32, base_handle: u32) -> bool {
    handle == VEHICLE_TASK_TYPE && base_token == 0x8000_002F && base_handle == 0x8000_002E
}

/// Encodes a 32-bit operand value into 4 obfuscated VM bytecode bytes using
/// Xbox build `1794606036`'s block-A XOR key and multiplier inverse `0x65`.
pub fn encode_operand_u32(value: u32) -> [u8; 4] {
    let mut out = [0u8; 4];
    for i in 0..4 {
        let byte = ((value >> (8 * i)) & 0xFF) as u8;
        out[i] = byte.wrapping_mul(XBOX_ENCODE_MUL) ^ XBOX_KEY_A[i];
    }
    out
}

/// Synthesizes the 35-byte `VI_CREATE_VEHICLE_ASYNC` VM wrapper from the 35-byte
/// `VI_CREATE_PED_ASYNC` donor wrapper (`native + 0x18247`). Returns `None` if
/// the donor bytes do not match verbatim.
pub fn build_vehicle_wrapper(donor: &[u8]) -> Option<[u8; 35]> {
    build_native_wrapper(donor, CREATE_VEHICLE_ASYNC_RVA)
}

/// Synthesizes the same 35-byte wrapper pointing at another synchronous native
/// handler. The donor's closed task type is kept: the wrapped native ignores it.
pub fn build_give_wrapper(donor: &[u8]) -> Option<[u8; 35]> {
    build_native_wrapper(donor, GIVE_COLLECTION_RVA)
}

/// The same 35-byte wrapper pointed at `VI_GIVE_ITEM_TO_PED_ASYNC`.
pub fn build_item_wrapper(donor: &[u8]) -> Option<[u8; 35]> {
    build_native_wrapper(donor, ITEM_GIVE_RVA)
}

fn build_native_wrapper(donor: &[u8], native_rva: u32) -> Option<[u8; 35]> {
    if donor != PED_WRAPPER_DONOR {
        return None;
    }
    let mut bytes = PED_WRAPPER_DONOR;
    bytes[19 + 2..19 + 6].copy_from_slice(&encode_operand_u32(VEHICLE_TASK_TYPE));
    bytes[25 + 2..25 + 6].copy_from_slice(&encode_operand_u32(native_rva));
    Some(bytes)
}

/// Validates module `native`'s type table and donor wrapper, then places the
/// synthesized 35-byte vehicle wrapper within `+u32::MAX` of `program.code`
/// without touching any existing game bytecode.
#[cfg(windows)]
fn resolve_wrapper_offset(program: usize, native_rva: u32) -> Result<u32, &'static str> {
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_FREE, MEM_RELEASE, MEM_RESERVE, MEMORY_BASIC_INFORMATION, PAGE_READONLY,
        PAGE_READWRITE, VirtualAlloc, VirtualFree, VirtualProtect, VirtualQuery,
    };

    const ALLOC_GRANULARITY: usize = 0x10000;
    const PAGE_SIZE: usize = 0x1000;

    let type_count = read_u32(program + PROG_TYPE_COUNT).ok_or("program metadata unreadable")?;
    let types = read_usize(program + PROG_TYPES).ok_or("program types pointer unreadable")?;
    let code_size = read_u32(program + PROG_CODE_SIZE).ok_or("program code size unreadable")?;
    if types < 0x1_0000 || type_count <= VEHICLE_TASK_TYPE || code_size != NATIVE_CODE_SIZE {
        return Err("module native layout mismatch");
    }

    let record = types + (VEHICLE_TASK_TYPE as usize) * TYPE_RECORD_STRIDE;
    let base = read_usize(record + 0x20).ok_or("task type base unreadable")?;
    let handle = read_u32(record + 0x1C).ok_or("task type handle unreadable")?;
    let base_token = read_u32(record + 0x34).ok_or("task type token unreadable")?;
    let base_handle = read_u32(base + 0x1C).ok_or("task base handle unreadable")?;
    if base < 0x1_0000 || !valid_vehicle_task_type(handle, base_token, base_handle) {
        return Err("Task<Vehicle> metadata validation failed");
    }

    let code = read_usize(program + PROG_CODE_BASE).ok_or("program code base unreadable")?;
    if code < 0x1_0000 {
        return Err("program code base is null");
    }

    let mut donor = [0u8; 35];
    if !player::read_raw(code + PED_WRAPPER_OFFSET as usize, &mut donor) {
        return Err("donor wrapper unreadable");
    }
    let wrapper = build_native_wrapper(&donor, native_rva).ok_or("donor wrapper bytes differ")?;

    // Check standalone cache first.
    let cache = VEHICLE_STUBS.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock()
        && let Some(&(cached_code, cached_off)) = guard.get(&(program, native_rva))
        && cached_code == code
    {
        return Ok(cached_off);
    }

    // Strategy 1: allocate a standalone MEM_FREE page within +u32::MAX of `code`.
    let max_end = code.saturating_add(u32::MAX as usize);
    let mut candidate =
        (code + NATIVE_CODE_SIZE as usize + ALLOC_GRANULARITY - 1) & !(ALLOC_GRANULARITY - 1);
    while candidate < max_end && max_end - candidate >= PAGE_SIZE {
        let mut mbi: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        let queried = unsafe {
            VirtualQuery(
                candidate as *const _,
                &mut mbi,
                std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        };
        if queried == 0 {
            break;
        }
        if mbi.State == MEM_FREE {
            let ptr = unsafe {
                VirtualAlloc(
                    candidate as *const _,
                    PAGE_SIZE,
                    MEM_COMMIT | MEM_RESERVE,
                    PAGE_READWRITE,
                )
            };
            if !ptr.is_null() {
                let addr = ptr as usize;
                if addr >= code && addr - code <= u32::MAX as usize {
                    unsafe {
                        std::ptr::copy_nonoverlapping(wrapper.as_ptr(), ptr.cast(), wrapper.len());
                    }
                    let mut old = 0u32;
                    if unsafe { VirtualProtect(ptr, PAGE_SIZE, PAGE_READONLY, &mut old) } != 0 {
                        let offset = (addr - code) as u32;
                        if let Ok(mut guard) = cache.lock() {
                            guard.insert((program, native_rva), (code, offset));
                        }
                        crate::scan::log(&format!(
                            "scriptvm: native wrapper 0x{native_rva:08X} placed at {addr:#x} (offset {offset:#x})"
                        ));
                        return Ok(offset);
                    }
                }
                unsafe { VirtualFree(ptr, 0, MEM_RELEASE) };
                break;
            }
        }
        let next = (mbi.BaseAddress as usize).saturating_add(mbi.RegionSize);
        if next <= candidate || next > max_end {
            break;
        }
        candidate = (next + ALLOC_GRANULARITY - 1) & !(ALLOC_GRANULARITY - 1);
    }

    // Strategy 2 (VIctory guest memory reserves the whole address window):
    // place the 35-byte wrapper in the verified zero tail of the committed
    // PAGE_READWRITE region ending the program, at least 4 KiB past both code
    // and import table. Re-validated on every call.
    let imports = read_usize(program + PROG_IMPORTS).unwrap_or(0);
    let import_count = read_u32(program + PROG_IMPORT_COUNT).unwrap_or(0);
    let mut last = code + NATIVE_CODE_SIZE as usize;
    if imports > last && import_count < 4096 {
        last = last.max(imports + (import_count as usize) * IMPORT_ENTRY_STRIDE);
    }

    let mut mbi: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    let queried = unsafe {
        VirtualQuery(
            last as *const _,
            &mut mbi,
            std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
        )
    };
    if queried == 0 || mbi.State != MEM_COMMIT || mbi.Protect != PAGE_READWRITE {
        return Err("no free page and no RW program tail");
    }
    let region_end = (mbi.BaseAddress as usize).saturating_add(mbi.RegionSize);
    if region_end < 0x100 {
        return Err("program tail region too small");
    }
    // One 0x100-byte slot per native wrapper, counted back from the region's end. Upstream
    // used the last slot for every wrapper, so once one native's wrapper sat there (giving
    // weapons) any other (making a vehicle) found the tail "not zeroed" and every vehicle
    // spawn after a weapon give failed. A slot is used when it already holds this wrapper, or
    // when it and the guard space before all slots are still zero.
    const SLOTS: usize = 8;
    if region_end < 0x100 * SLOTS + 0x1000 {
        return Err("program tail region too small");
    }
    let first = region_end - 0x100 * SLOTS;
    if first < last.saturating_add(0x1000) || first < code || region_end - code > u32::MAX as usize {
        return Err("program tail too close to code or out of u32 range");
    }
    let mut guard = vec![0u8; 0x1000];
    if !player::read_raw(first - 0x1000, &mut guard) {
        return Err("program tail guard window unreadable");
    }
    if !guard.iter().all(|&b| b == 0) {
        return Err("program tail is not zeroed");
    }
    let mut free = None;
    for k in 0..SLOTS {
        let stub = region_end - 0x100 * (k + 1);
        let mut slot = [0u8; 0x100];
        if !player::read_raw(stub, &mut slot) {
            return Err("program tail unreadable");
        }
        if slot[..wrapper.len()] == wrapper[..] {
            return Ok((stub - code) as u32);
        }
        if free.is_none() && slot.iter().all(|&b| b == 0) {
            free = Some(stub);
        }
    }
    let Some(stub) = free else {
        return Err("program tail has no free wrapper slot");
    };
    if !player::write_bytes(stub, &wrapper) {
        return Err("could not write native wrapper to tail");
    }
    crate::scan::log(&format!(
        "scriptvm: native wrapper 0x{native_rva:08X} placed in zero tail at {stub:#x} (offset {:#x})",
        stub - code
    ));
    Ok((stub - code) as u32)
}

#[cfg(not(windows))]
fn resolve_wrapper_offset(_program: usize, _native_rva: u32) -> Result<u32, &'static str> {
    Err("Windows only")
}

// ---------------------------------------------------------------------------
// Heap 2 script calls & strong table-2 GC pins
// ---------------------------------------------------------------------------

/// Runs a script function inside `program` at bytecode `offset` on the current
/// idle script `thread`, temporarily switching to **script heap 2**.
#[cfg(windows)]
fn call_script_in_heap2(
    image: usize,
    thread: usize,
    program: usize,
    offset: u32,
    args: &[u64],
    ret: &mut [u64],
) -> Result<(), &'static str> {
    let orig_addr = CALL_ORIG.load(Ordering::Acquire);
    if orig_addr == 0 {
        return Err("script_call hook not installed");
    }
    // Verify heap 2 exists before switching into it.
    let heap2 = read_usize(image + SCRIPT_HEAP_TABLE_RVA + 16).unwrap_or(0);
    if heap2 < 0x1_0000 {
        return Err("script heap 2 not initialized yet");
    }

    type HeapEnterFn = unsafe extern "system" fn(*mut u32, u32) -> *mut u32;
    type HeapLeaveFn = unsafe extern "system" fn(*mut u32) -> i64;

    #[repr(C, align(16))]
    struct SavedHeap([u32; 16]);

    let enter: HeapEnterFn = unsafe { std::mem::transmute(image + SCRIPT_HEAP_ENTER_RVA) };
    let leave: HeapLeaveFn = unsafe { std::mem::transmute(image + SCRIPT_HEAP_LEAVE_RVA) };
    let orig: ScriptCallFn = unsafe { std::mem::transmute(orig_addr) };

    let mut saved = SavedHeap([0u32; 16]);
    let mut fn_ref = ScriptFnRef {
        offset,
        pad: 0,
        program,
    };

    // SAFETY: we are on an idle game script thread (`CALL_DEPTH == 0`), heap 2
    // is live, and we unconditionally restore the previous heap via `leave`.
    unsafe {
        enter(saved.0.as_mut_ptr(), 2);
        // The VM loop executes only while thread state (+0x10) is 1 (running).
        *((thread + THREAD_STATE) as *mut u8) = 1;
        orig(
            thread as *mut u8,
            &mut fn_ref,
            args.len() as u32,
            args.as_ptr(),
            ret.as_mut_ptr(),
            ret.len() as u32,
        );
        leave(saved.0.as_mut_ptr());
    }
    Ok(())
}

#[cfg(not(windows))]
fn call_script_in_heap2(
    _image: usize,
    _thread: usize,
    _program: usize,
    _offset: u32,
    _args: &[u64],
    _ret: &mut [u64],
) -> Result<(), &'static str> {
    Err("Windows only")
}

/// Hands a weapon collection to a ped through the game's own `native` script
/// wrapper. The collection native only takes effect when it runs inside a
/// script program; a direct handler call from the tick is silently ignored.
pub fn give_weapon_collection(
    image: usize,
    thread: usize,
    ped: [u64; 2],
    collection: u32,
    reason: u32,
) -> Result<(), String> {
    let program = NATIVE_PROGRAM.load(Ordering::Acquire);
    if program == 0 {
        return Err("native script program is not linked yet".to_owned());
    }
    let offset = resolve_wrapper_offset(program, GIVE_COLLECTION_RVA).map_err(str::to_owned)?;
    let mut args = [0u64; 13];
    args[0] = ped[0];
    args[1] = ped[1];
    args[2] = u64::from(collection);
    args[3] = u64::from(reason);
    let mut ret = [0u64; 1];
    call_script_in_heap2(image, thread, program, offset, &args, &mut ret).map_err(str::to_owned)?;
    crate::scan::log(&format!(
        "scriptvm: give collection 0x{collection:08X} through the script VM (offset {offset:#x}, ret {:#x})",
        ret[0]
    ));
    Ok(())
}

/// Hands one inventory item (a weapon hash is an item id) to a ped through the
/// game's async item native, using the trainer's exact 6-cell block:
/// `b0,b1=0`, `b2=item`, `b3=count | -1<<32`, `b4=reason 0xE4DF46D5<<32`,
/// `b5=1`, then `0` and the item Task token `0x8000002E`.
pub fn give_item_to_ped(
    image: usize,
    thread: usize,
    ped: [u64; 2],
    item: u32,
    count: i32,
) -> Result<u64, String> {
    let program = NATIVE_PROGRAM.load(Ordering::Acquire);
    if program == 0 {
        return Err("native script program is not linked yet".to_owned());
    }
    let offset = resolve_wrapper_offset(program, ITEM_GIVE_RVA).map_err(str::to_owned)?;
    let mut args = [0u64; 13];
    args[0] = ped[0];
    args[1] = ped[1];
    args[4] = u64::from(item);
    args[5] = u64::from(count as u32) | (0xFFFF_FFFFu64 << 32);
    args[6] = 0xE4DF46_D5u64 << 32;
    args[7] = 1;
    args[9] = 0x8000_002E;
    let mut ret = [0u64; 1];
    call_script_in_heap2(image, thread, program, offset, &args, &mut ret).map_err(str::to_owned)?;
    let task = ret[0];
    let pin = pin_object(image, task).unwrap_or(0);
    crate::scan::log(&format!(
        "scriptvm: give item 0x{item:08X} x{count} via item wrapper (offset {offset:#x}, task {task:#x}, pin {pin})"
    ));
    Ok(task)
}

/// Strong table-2 GC handle pool (`0x381A110` / `0x205D410`).
const PIN_SLOTS: usize = 64;

#[repr(C, align(16))]
#[derive(Clone, Copy)]
struct PinHolder {
    w: [u32; 4],
}

struct PinTable {
    holders: [PinHolder; PIN_SLOTS],
    used: [bool; PIN_SLOTS],
}

static PINS: Mutex<PinTable> = Mutex::new(PinTable {
    holders: [PinHolder { w: [0; 4] }; PIN_SLOTS],
    used: [false; PIN_SLOTS],
});

/// Takes a strong table-2 GC pin on `object` (a `Task<T>`), keeping the runtime
/// from collecting it before async entity creation finishes.
#[cfg(windows)]
fn pin_object(image: usize, object: u64) -> Option<usize> {
    if object < 0x1_0000 {
        return None;
    }
    let tls = engine_tls_block();
    if tls < 0x1_0000 {
        return None;
    }
    // `0x381A110` registers the handle with the current script instance at TLS +5240.
    let instance = read_usize(tls + TLS_CURRENT_SCRIPT_INSTANCE).unwrap_or(0);
    if instance < 0x1_0000 {
        return None;
    }

    type PinFn = unsafe extern "system" fn(*mut u32, u64) -> u8;
    type UnpinFn = unsafe extern "system" fn(*mut u32) -> i64;
    let pin_fn: PinFn = unsafe { std::mem::transmute(image + SCRIPT_PIN_RVA) };
    let unpin_fn: UnpinFn = unsafe { std::mem::transmute(image + SCRIPT_UNPIN_RVA) };

    let mut table = PINS.lock().ok()?;
    let slot = table.used.iter().position(|&u| !u)?;
    table.holders[slot] = PinHolder { w: [0; 4] };
    // SAFETY: valid script thread with live TLS script instance; holder is 16-byte aligned.
    unsafe { pin_fn(table.holders[slot].w.as_mut_ptr(), object) };
    let handle = table.holders[slot].w[0];
    if handle == 0 || (handle & 0xF) != 2 {
        crate::scan::log(&format!(
            "scriptvm: pin_object rejected handle {handle:#x} for task {object:#x}"
        ));
        if handle != 0 {
            unsafe { unpin_fn(table.holders[slot].w.as_mut_ptr()) };
        }
        table.holders[slot] = PinHolder { w: [0; 4] };
        return None;
    }
    table.used[slot] = true;
    Some(slot + 1)
}

#[cfg(not(windows))]
fn pin_object(_image: usize, _object: u64) -> Option<usize> {
    None
}

#[cfg(windows)]
fn unpin_object(image: usize, pin: usize) {
    if pin == 0 || pin > PIN_SLOTS {
        return;
    }
    type UnpinFn = unsafe extern "system" fn(*mut u32) -> i64;
    let unpin_fn: UnpinFn = unsafe { std::mem::transmute(image + SCRIPT_UNPIN_RVA) };
    let Ok(mut table) = PINS.lock() else { return };
    let idx = pin - 1;
    if !table.used[idx] {
        return;
    }
    // SAFETY: valid table-2 holder obtained from `pin_object`.
    unsafe { unpin_fn(table.holders[idx].w.as_mut_ptr()) };
    table.holders[idx] = PinHolder { w: [0; 4] };
    table.used[idx] = false;
}

#[cfg(not(windows))]
fn unpin_object(_image: usize, _pin: usize) {}

// ---------------------------------------------------------------------------
// Argument builders (unit-tested pure helpers)
// ---------------------------------------------------------------------------

/// Packs `(x, y)` into one 64-bit script cell (`lo = x`, `hi = y`).
pub fn pack_xy(x: f32, y: f32) -> u64 {
    (x.to_bits() as u64) | ((y.to_bits() as u64) << 32)
}

/// Builds the 13-cell argument array for the synthesized `VI_CREATE_VEHICLE_ASYNC`
/// wrapper, matching the engine's own `native.func_00D151` 96-byte vehicle block:
/// * `0x00`: 64-bit model key
/// * `0x1C`: `-1` (`i32`)
/// * `0x20`: position `(x, y, z)`
/// * `0x30`: heading in radians
/// * `0x3A`: `1u8`, `0x45`: `1u8`
/// * `0x54`: `-1.0f32`
/// * cell 12: cancellation token (`0`)
pub fn build_vehicle_spawn_args(model_key: u64, pos: [f32; 3], heading_rad: f32) -> [u64; 13] {
    let mut a = [0u64; 13];
    a[0] = model_key;
    a[3] = 0xFFFF_FFFFu64 << 32;
    a[4] = pack_xy(pos[0], pos[1]);
    a[5] = pos[2].to_bits() as u64;
    a[6] = heading_rad.to_bits() as u64;
    a[7] = 1u64 << 16;
    a[8] = 1u64 << 40;
    a[10] = ((-1.0f32).to_bits() as u64) << 32;
    a[12] = 0;
    a
}

/// Builds the 13-cell argument array for `native + 0x18247` (`VI_CREATE_PED_ASYNC`).
pub fn build_ped_spawn_args(model_key: u64, pos: [f32; 3], heading_rad: f32) -> [u64; 13] {
    let mut a = [0u64; 13];
    a[0] = model_key;
    a[1] = pack_xy(pos[0], pos[1]);
    a[2] = pos[2].to_bits() as u64;
    a[3] = heading_rad.to_bits() as u64;
    a[6] = 1;
    a[10] = 1;
    a
}

/// Builds the 10-cell argument array for `native + 0x1BE38` (`VI_CREATE_OBJECT_ASYNC`).
pub fn build_object_spawn_args(model_key: u64, pos: [f32; 3]) -> [u64; 10] {
    let mut a = [0u64; 10];
    a[0] = model_key;
    a[1] = pack_xy(pos[0], pos[1]);
    a[2] = pos[2].to_bits() as u64;
    a
}

// ---------------------------------------------------------------------------
// Async spawn manager (runs strictly on the idle script_call thread)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpawnKind {
    Vehicle { auto_enter: bool },
    Ped,
    Object,
}

impl SpawnKind {
    fn status_readout(self) -> &'static str {
        match self {
            SpawnKind::Vehicle { .. } => "vehicle.status",
            SpawnKind::Ped | SpawnKind::Object => "spawner.status",
        }
    }

    fn noun(self) -> &'static str {
        match self {
            SpawnKind::Vehicle { .. } => "vehicle",
            SpawnKind::Ped => "ped",
            SpawnKind::Object => "prop",
        }
    }
}

struct ActiveSpawn {
    kind: SpawnKind,
    label: String,
    model_key: u64,
    pos: [f32; 3],
    heading_rad: f32,
    /// When `task != 0`, we are polling `task + 0x28` for the entity ref.
    task: u64,
    pin: usize,
    /// Set once a non-failed `Task<T>` has been returned by the VM so we NEVER
    /// re-invoke `VI_CREATE_*_ASYNC` a second time for one user click.
    dispatched: bool,
    started_ms: u64,
    attempts: u32,
    next_retry_ms: u64,
}

static ACTIVE_SPAWN: Mutex<Option<ActiveSpawn>> = Mutex::new(None);

/// Whether a spawn is under way (the spawner makes one entity at a time).
pub(crate) fn spawn_busy() -> bool {
    ACTIVE_SPAWN.lock().map_or(true, |slot| slot.is_some())
}
/// The reference of the most recent successful ped spawn, for the wardrobe's
/// "spawn then control" fallback.
static LAST_PED_SPAWN: Mutex<Option<[u64; 2]>> = Mutex::new(None);

pub fn last_ped_spawn() -> Option<[u64; 2]> {
    LAST_PED_SPAWN.lock().ok().and_then(|slot| *slot)
}

/// The reference of the most recent successful vehicle spawn (the sky jet waits on it).
static LAST_VEHICLE_SPAWN: Mutex<Option<[u64; 2]>> = Mutex::new(None);

pub(crate) fn last_vehicle_spawn() -> Option<[u64; 2]> {
    LAST_VEHICLE_SPAWN.lock().ok().and_then(|slot| *slot)
}

/// Starts an asynchronous vehicle, ped, or object spawn.
/// Must be called from the script thread (inside `vehicles::script_thread_tick`).
pub fn start_spawn(
    image: usize,
    kind: SpawnKind,
    label: String,
    model_key: u64,
    pos: [f32; 3],
    heading_rad: f32,
) -> String {
    if !is_installed() {
        return "script VM hook is not active on this build".to_owned();
    }
    let thread = CURRENT_TICK_THREAD.with(Cell::get);
    if thread == 0 {
        return "not on the script thread yet — try again in a moment".to_owned();
    }
    if NATIVE_PROGRAM.load(Ordering::Acquire) == 0 {
        return "game scripts are still loading — wait until in-world".to_owned();
    }
    if model_key == 0 {
        return format!("{label} has no 64-bit model key in this build");
    }

    // Release any previous unfinished spawn's pin before starting a new one.
    if let Ok(mut slot) = ACTIVE_SPAWN.lock()
        && let Some(prev) = slot.take()
        && prev.pin != 0
    {
        unpin_object(image, prev.pin);
    }

    let now = now_ms();
    let mut active = ActiveSpawn {
        kind,
        label: label.clone(),
        model_key,
        pos,
        heading_rad,
        task: 0,
        pin: 0,
        dispatched: false,
        started_ms: now,
        attempts: 0,
        next_retry_ms: 0,
    };

    let msg = attempt_dispatch(image, thread, &mut active, now);
    if active.task != 0 || active.next_retry_ms != 0 {
        if let Ok(mut slot) = ACTIVE_SPAWN.lock() {
            *slot = Some(active);
        }
    }
    msg
}

fn read_task_result(task: u64) -> Option<[u64; 2]> {
    let mut buf = [0u8; 16];
    if !player::read_raw((task as usize).checked_add(0x28)?, &mut buf) {
        return None;
    }
    let lo = u64::from_le_bytes(buf[0..8].try_into().ok()?);
    let hi = u64::from_le_bytes(buf[8..16].try_into().ok()?);
    Some([lo, hi])
}

/// Checks whether a creation task was refused immediately (status 5 with null ref)
/// because the borrowed script thread had no entity-owning script instance.
fn failed_at_once(task: u64) -> bool {
    let Some(q2) = read_u64((task as usize).saturating_add(0x10)) else {
        return false;
    };
    let status = (q2 >> 16) & 0xFF;
    let made = read_task_result(task).unwrap_or([0, 0]);
    status == 5 && made[0] == 0 && made[1] == 0
}

fn attempt_dispatch(image: usize, thread: usize, active: &mut ActiveSpawn, now: u64) -> String {
    let program = NATIVE_PROGRAM.load(Ordering::Acquire);
    if program == 0 {
        return "native script program is not linked yet".to_owned();
    }
    active.attempts = active.attempts.saturating_add(1);

    // Both `VI_CREATE_*_ASYNC` (owner gate `0x4F61E80`) and table-2 GC pinning
    // (`0x381A110`) require a live script instance at TLS +5240. If this
    // borrowed thread has none, defer without calling the creator.
    if current_script_instance() < 0x1_0000 {
        if active.attempts < MAX_SPAWN_RETRIES {
            active.task = 0;
            active.next_retry_ms = now + RETRY_DELAY_MS;
            return format!("spawning {} — waiting for script thread...", active.label);
        }
        active.task = 0;
        active.next_retry_ms = 0;
        let msg = format!(
            "no active script instance found for {} — try in story free-roam",
            active.label
        );
        crate::pedpool::notify(msg.clone());
        return msg;
    }

    let mut ret = [0u64; 1];
    let call_res = match active.kind {
        SpawnKind::Vehicle { .. } => match resolve_wrapper_offset(program, CREATE_VEHICLE_ASYNC_RVA) {
            Ok(offset) => {
                let args = build_vehicle_spawn_args(active.model_key, active.pos, active.heading_rad);
                call_script_in_heap2(image, thread, program, offset, &args, &mut ret)
            }
            Err(err) => Err(err),
        },
        SpawnKind::Ped => {
            let args = build_ped_spawn_args(active.model_key, active.pos, active.heading_rad);
            call_script_in_heap2(image, thread, program, PED_WRAPPER_OFFSET, &args, &mut ret)
        }
        SpawnKind::Object => {
            let args = build_object_spawn_args(active.model_key, active.pos);
            call_script_in_heap2(image, thread, program, OBJECT_WRAPPER_OFFSET, &args, &mut ret)
        }
    };

    if let Err(err) = call_res {
        let msg = format!("could not spawn {}: {err}", active.label);
        crate::scan::log(&format!("scriptvm: {msg}"));
        crate::pedpool::notify(msg.clone());
        return msg;
    }

    let task = ret[0];
    crate::scan::log(&format!(
        "scriptvm: {} spawn '{}' key {:#018X} try {} -> task {task:#x}",
        active.kind.noun(),
        active.label,
        active.model_key,
        active.attempts
    ));

    if task < 0x1_0000 || failed_at_once(task) {
        LAST_REJECTED_THREAD.store(thread, Ordering::Relaxed);
        if active.attempts < MAX_SPAWN_RETRIES {
            active.task = 0;
            active.next_retry_ms = now + RETRY_DELAY_MS;
            SPAWN_RETRY_NEEDED.store(true, Ordering::Release);
            if active.attempts == 1 {
                return format!("spawning {} — waiting for script owner...", active.label);
            }
            return format!(
                "spawning {} — retrying ({}/{MAX_SPAWN_RETRIES})...",
                active.label, active.attempts
            );
        }
        active.task = 0;
        active.next_retry_ms = 0;
        SPAWN_RETRY_NEEDED.store(false, Ordering::Release);
        let msg = format!(
            "engine refused {} (model unavailable here or pool full)",
            active.label
        );
        crate::pedpool::notify(msg.clone());
        return msg;
    }

    SPAWN_RETRY_NEEDED.store(false, Ordering::Release);

    // Check if the task already completed synchronously before even pinning.
    if let Some(made) = read_task_result(task)
        && (made[0] != 0 || made[1] != 0)
    {
        active.dispatched = true;
        return finish_spawn(image, active, made);
    }

    // The engine has already accepted this async creation task (`task` is valid
    // and not status-5 failed). Mark `dispatched = true` and NEVER call
    // `VI_CREATE_*_ASYNC` again for this request, even if table-2 pinning fails;
    // otherwise retrying would queue dozens of duplicate vehicles.
    active.dispatched = true;
    active.task = task;
    active.started_ms = now;
    active.next_retry_ms = 0;

    if let Some(pin) = pin_object(image, task) {
        active.pin = pin;
    } else {
        active.pin = 0;
        crate::scan::log(&format!(
            "scriptvm: polling unpinned task {task:#x} for '{}' (no re-dispatch)",
            active.label
        ));
    }

    let msg = format!("spawning {} — streaming model...", active.label);
    crate::pedpool::notify(msg.clone());
    msg
}

/// Peds still to be armed as they are made (`spawner.guards`, `arm_next_ped`).
static ARM_NEXT_PEDS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// The next ped this spawner makes is an armed enemy that attacks the player (`gang war`).
static HOSTILE_NEXT_PED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(crate) fn hostile_next_ped() {
    HOSTILE_NEXT_PED.store(true, Ordering::Release);
}

/// The next ped this spawner makes is seated in the player's vehicle.
static SEAT_NEXT_PED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(crate) fn seat_next_ped() {
    SEAT_NEXT_PED.store(true, Ordering::Release);
}

/// The next ped this spawner makes gets the Weapons page's loadout. Set, not counted: a spawn
/// that never starts leaves at most one later ped armed.
pub(crate) fn arm_next_ped() {
    ARM_NEXT_PEDS.store(1, Ordering::Release);
}

/// People this spawner has made since the start (the menu's spawn queue waits on it).
static PEDS_MADE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

pub(crate) fn peds_made() -> u32 {
    PEDS_MADE.load(Ordering::Acquire)
}

fn finish_spawn(image: usize, active: &mut ActiveSpawn, made: [u64; 2]) -> String {
    if matches!(active.kind, SpawnKind::Ped) {
        PEDS_MADE.fetch_add(1, Ordering::AcqRel);
    }
    if active.pin != 0 {
        unpin_object(image, active.pin);
        active.pin = 0;
    }
    active.task = 0;
    active.next_retry_ms = 0;

    // Aircraft are made on the ground (the game refused them in the air) and lifted here,
    // before the player is seated: planes 300 m up, helicopters 120 m.
    let lift = if active.label.starts_with("Planes ") {
        300.0
    } else if active.label.starts_with("Helicopters ") {
        120.0
    } else {
        0.0
    };
    if lift > 0.0 {
        let p = active.pos;
        crate::pedpool::warp_entity_ref_no_offset(image, made, [p[0], p[1], p[2] + lift]);
    }
    let entered = matches!(active.kind, SpawnKind::Vehicle { auto_enter: true })
        && crate::pedpool::warp_player_into_vehicle_ref(image, made);
    // A plane made in the air flies off at 70 m/s instead of falling (`pedpool::vehicle_spawn`).
    if active.label.starts_with("Planes ") {
        crate::extras::set_forward_speed(image, made, 70.0);
    }

    let msg = if entered {
        format!("spawned {} and put you in the driver seat", active.label)
    } else {
        format!("spawned {} in front of you", active.label)
    };
    if matches!(active.kind, SpawnKind::Vehicle { .. })
        && let Ok(mut slot) = LAST_VEHICLE_SPAWN.lock()
    {
        *slot = Some(made);
    }
    if matches!(active.kind, SpawnKind::Ped)
        && let Ok(mut slot) = LAST_PED_SPAWN.lock()
    {
        *slot = Some(made);
    }
    // An enemy (gang war): armed and noted. It is told to fight only when the whole war
    // starts (`extras::fight_tick`), in the same moment as the bodyguards: told here, it got
    // the first shots while the rest were still being made.
    let msg = if matches!(active.kind, SpawnKind::Ped) && HOSTILE_NEXT_PED.swap(false, Ordering::AcqRel) {
        let loadout = crate::weapons::arm_ped(image, made);
        crate::extras::note_enemy(made);
        format!("{msg}, enemy armed with {loadout}, waiting for the fight to start")
    } else {
        msg
    };
    // A random passenger (`vehicle.passenger`): the ped just made sits in the player's vehicle.
    let msg = if matches!(active.kind, SpawnKind::Ped) && SEAT_NEXT_PED.swap(false, Ordering::AcqRel) {
        match crate::pedpool::seat_in_player_vehicle(image, made) {
            Some(seat) => format!("{msg}, seated in your vehicle (seat {seat})"),
            None => format!("{msg}, but your vehicle has no free seat"),
        }
    } else {
        msg
    };
    // An armed guard (`spawner.guards`): the ped just made gets the selected loadout.
    let msg = if matches!(active.kind, SpawnKind::Ped)
        && ARM_NEXT_PEDS
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_sub(1))
            .is_ok()
    {
        let loadout = crate::weapons::arm_ped(image, made);
        let follow = crate::pedpool::make_bodyguard(image, made);
        crate::extras::note_guard(made);
        format!("{msg}, armed with {loadout}, {follow}")
    } else {
        msg
    };
    crate::scan::log(&format!(
        "scriptvm: {} ref {:016X}:{:016X}",
        msg, made[0], made[1]
    ));
    crate::menu::set_readout(active.kind.status_readout(), msg.clone());
    crate::pedpool::notify(msg.clone());
    msg
}

fn step_active_spawns(image: usize, thread: usize, now: u64) {
    let mut active = match ACTIVE_SPAWN.lock() {
        Ok(mut slot) => match slot.take() {
            Some(a) => a,
            None => return,
        },
        Err(_) => return,
    };

    if active.task != 0 {
        if let Some(made) = read_task_result(active.task)
            && (made[0] != 0 || made[1] != 0)
        {
            finish_spawn(image, &mut active, made);
            return;
        }
        // Check if task transitioned to failed/cancelled (status 5) with null ref.
        if failed_at_once(active.task) {
            if active.pin != 0 {
                unpin_object(image, active.pin);
                active.pin = 0;
            }
            active.task = 0;
            // Only retry if it was NOT already accepted and dispatched; otherwise stop
            // cleanly so we never flood the world with duplicate entities.
            if !active.dispatched && active.attempts < MAX_SPAWN_RETRIES {
                active.next_retry_ms = now + RETRY_DELAY_MS;
            } else {
                let msg = format!("spawn failed for {} (model not streamable here)", active.label);
                crate::menu::set_readout(active.kind.status_readout(), msg.clone());
                crate::pedpool::notify(msg);
                return;
            }
        } else if now.saturating_sub(active.started_ms) >= TASK_TIMEOUT_MS {
            unpin_object(image, active.pin);
            active.pin = 0;
            active.task = 0;
            let msg = format!("spawn timed out for {} after 25 s", active.label);
            crate::scan::log(&format!("scriptvm: {msg}"));
            crate::menu::set_readout(active.kind.status_readout(), msg.clone());
            crate::pedpool::notify(msg);
            return;
        }
    } else if active.next_retry_ms != 0
        && (now >= active.next_retry_ms || thread != LAST_REJECTED_THREAD.load(Ordering::Relaxed))
    {
        // Refresh player spawn pose before retry so the entity lands in front of where the
        // player currently stands if they moved during retry.
        if let Some((pos, heading)) = crate::pedpool::player_spawn_pose(image, 6.0) {
            active.pos = pos;
            active.heading_rad = heading;
        }
        let msg = attempt_dispatch(image, thread, &mut active, now);
        crate::menu::set_readout(active.kind.status_readout(), msg);
    }

    if active.task != 0 || active.next_retry_ms != 0 {
        if let Ok(mut slot) = ACTIVE_SPAWN.lock() {
            if slot.is_none() {
                *slot = Some(active);
            } else if active.pin != 0 {
                unpin_object(image, active.pin);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode_operand_u32(bytes: &[u8]) -> u32 {
        let mut out = 0u32;
        for i in 0..4 {
            let decoded = (bytes[i] ^ XBOX_KEY_A[i]).wrapping_mul(XBOX_DECODE_MUL);
            out |= (decoded as u32) << (8 * i);
        }
        out
    }

    #[test]
    fn donor_wrapper_decodes_to_ped_create_async() {
        assert_eq!(
            decode_operand_u32(&PED_WRAPPER_DONOR[25 + 2..25 + 6]),
            0x04BC_8CF0,
            "donor native operand must be VI_CREATE_PED_ASYNC"
        );
    }

    #[test]
    fn vehicle_wrapper_synthesis_patches_task_type_and_native_rva() {
        let built = build_vehicle_wrapper(&PED_WRAPPER_DONOR).expect("valid donor");
        assert_eq!(
            decode_operand_u32(&built[19 + 2..19 + 6]),
            VEHICLE_TASK_TYPE,
            "closed Task<Vehicle> type token"
        );
        assert_eq!(
            decode_operand_u32(&built[25 + 2..25 + 6]),
            CREATE_VEHICLE_ASYNC_RVA,
            "VI_CREATE_VEHICLE_ASYNC RVA"
        );
        // Every byte outside the two 4-byte operands stays identical to the donor.
        for i in 0..35 {
            if (21..25).contains(&i) || (27..31).contains(&i) {
                continue;
            }
            assert_eq!(built[i], PED_WRAPPER_DONOR[i], "byte {i} should be untouched");
        }
    }

    #[test]
    fn vehicle_wrapper_refuses_mismatched_donor() {
        let mut wrong = PED_WRAPPER_DONOR;
        wrong[0] ^= 0xFF;
        assert!(build_vehicle_wrapper(&wrong).is_none());
        assert!(build_vehicle_wrapper(&PED_WRAPPER_DONOR[..34]).is_none());
    }

    #[test]
    fn task_type_validator_accepts_only_expected_closed_task_vehicle() {
        assert!(valid_vehicle_task_type(0x0AFA, 0x8000_002F, 0x8000_002E));
        assert!(!valid_vehicle_task_type(0x0AFB, 0x8000_002F, 0x8000_002E));
        assert!(!valid_vehicle_task_type(0x0AFA, 0x8000_002E, 0x8000_002E));
        assert!(!valid_vehicle_task_type(0x0AFA, 0x8000_002F, 0x8000_002F));
    }

    #[test]
    fn vehicle_spawn_args_match_96_byte_engine_initializer_layout() {
        let key = 0x9132_B1FA_6B15_6C7C;
        let pos = [123.5f32, -456.25f32, 32.0f32];
        let heading = 1.5707964f32;
        let args = build_vehicle_spawn_args(key, pos, heading);
        assert_eq!(args[0], key);
        assert_eq!(args[3], 0xFFFF_FFFF_0000_0000);
        assert_eq!(args[4] as u32, pos[0].to_bits());
        assert_eq!((args[4] >> 32) as u32, pos[1].to_bits());
        assert_eq!(args[5], pos[2].to_bits() as u64);
        assert_eq!(args[6], heading.to_bits() as u64);
        assert_eq!(args[7], 1u64 << 16);
        assert_eq!(args[8], 1u64 << 40);
        assert_eq!((args[10] >> 32) as u32, (-1.0f32).to_bits());
        assert_eq!(args[12], 0);
    }

    #[test]
    fn ped_and_object_spawn_args_pack_position_and_flags() {
        let pos = [10.0f32, 20.0f32, 30.0f32];
        let ped = build_ped_spawn_args(0x1122_3344_5566_7788, pos, 2.5);
        assert_eq!(ped[0], 0x1122_3344_5566_7788);
        assert_eq!(ped[1], pack_xy(10.0, 20.0));
        assert_eq!(ped[2], 30.0f32.to_bits() as u64);
        assert_eq!(ped[3], 2.5f32.to_bits() as u64);
        assert_eq!(ped[6], 1);
        assert_eq!(ped[10], 1);

        let obj = build_object_spawn_args(0xAABB_CCDD_EEFF_0011, pos);
        assert_eq!(obj[0], 0xAABB_CCDD_EEFF_0011);
        assert_eq!(obj[1], pack_xy(10.0, 20.0));
        assert_eq!(obj[2], 30.0f32.to_bits() as u64);
        assert_eq!(obj[3..], [0; 7]);
    }
}
