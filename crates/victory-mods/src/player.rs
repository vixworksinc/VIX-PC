//! The player's world position, once something has told us where it lives.
//!
//! Nothing here searches for the position: an address has to be found (by a
//! scan, or by a debugger session) and handed over with
//! `VICTORY_PLAYER_ADDR=0x...`. What this module adds is the reading: three
//! floats, checked before they are read, so a stale address shows `unreadable`
//! instead of taking the process down.
//!
//! The title stores positions as three `f32`, in world units, x and y in the
//! horizontal plane. That is the shape every RAGE title has used; the address is
//! the part that has to be found per build.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// Where the position triple is, or 0 for "not located".
static ADDRESS: AtomicUsize = AtomicUsize::new(0);

/// The spot marked for a return trip.
static SPOT: std::sync::Mutex<Option<[f32; 3]>> = std::sync::Mutex::new(None);

/// Whether the player is pinned to that spot every frame.
static HOLD: AtomicBool = AtomicBool::new(false);

/// How many bytes a position triple takes.
pub const LEN: usize = 12;

/// Sets where the position lives; `None` forgets it.
pub fn set_address(address: Option<usize>) {
    ADDRESS.store(address.unwrap_or(0), Ordering::Relaxed);
}

/// Where the position lives, if anything set it.
pub fn address() -> Option<usize> {
    let at = ADDRESS.load(Ordering::Relaxed);
    (at != 0).then_some(at)
}

/// The position, if it can be read and is three finite floats.
pub fn location() -> Option<[f32; 3]> {
    let at = address()?;
    let mut bytes = [0u8; LEN];
    // A raw read here raced the title freeing the page: the check passed and
    // the read faulted a moment later. The system call reports it instead.
    if !read(at, &mut bytes) {
        return None;
    }
    let position = [
        f32::from_le_bytes(bytes[0..4].try_into().ok()?),
        f32::from_le_bytes(bytes[4..8].try_into().ok()?),
        f32::from_le_bytes(bytes[8..12].try_into().ok()?),
    ];
    position.iter().all(|v| v.is_finite()).then_some(position)
}

/// Reads our own memory without faulting; false when the page is gone.
#[cfg(windows)]
/// A float at an offset from the position: negative offsets reach behind it.
pub fn field_f32(off: isize) -> Option<f32> {
    let at = (address()? as isize).checked_add(off)? as usize;
    let mut b = [0u8; 4];
    read(at, &mut b).then(|| f32::from_le_bytes(b))
}

pub fn read_raw(at: usize, out: &mut [u8]) -> bool {
    read(at, out)
}

/// Writes one `f32` through the system call, so a page that vanishes under a
/// long-running writer is a `false` and not an access violation.
pub fn write_f32(at: usize, value: f32) -> bool {
    write(at, &value.to_le_bytes())
}

/// Writes raw bytes (the HUD's formatted strings) the same safe way.
pub fn write_bytes(at: usize, bytes: &[u8]) -> bool {
    write(at, bytes)
}

fn read(at: usize, out: &mut [u8]) -> bool {
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut got = 0usize;
    // SAFETY: a read of this process's own address space into a buffer we own.
    let ok = unsafe {
        ReadProcessMemory(
            GetCurrentProcess(),
            at as *const core::ffi::c_void,
            out.as_mut_ptr().cast(),
            out.len(),
            &mut got,
        )
    };
    ok != 0 && got == out.len()
}

#[cfg(not(windows))]
fn read(_at: usize, _out: &mut [u8]) -> bool {
    false
}

/// Writes our own memory without faulting; false when the page is not writable.
#[cfg(windows)]
fn write(at: usize, from: &[u8]) -> bool {
    use windows_sys::Win32::System::Diagnostics::Debug::WriteProcessMemory;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut done = 0usize;
    // SAFETY: a write of this process's own address space from a buffer we own.
    let ok = unsafe {
        WriteProcessMemory(
            GetCurrentProcess(),
            at as *mut core::ffi::c_void,
            from.as_ptr().cast(),
            from.len(),
            &mut done,
        )
    };
    ok != 0 && done == from.len()
}

#[cfg(not(windows))]
fn write(_at: usize, _from: &[u8]) -> bool {
    false
}

/// Remembers a found address in `%LOCALAPPDATA%\VIctory\vice-tay-mods\mod-menu\player.addr`, so a
/// working address survives a restart without another scan.
pub fn remember_address(at: usize) {
    let base = crate::menu::root_dir();
    let dir = base.clone();
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(dir.join("player.addr"), format!("{at:#x}\n"));
}

/// Reads that file, if someone put one there or a scan wrote one.
pub fn load_saved_address() {
    let base = crate::menu::root_dir();
    let Ok(text) = std::fs::read_to_string(base.clone().join("player.addr")) else {
        return;
    };
    let text = text.trim();
    let digits = text
        .strip_prefix("0x")
        .or_else(|| text.strip_prefix("0X"))
        .unwrap_or(text);
    if let Ok(at) = usize::from_str_radix(digits, 16) {
        set_address(Some(at));
        // The heap moves between runs, so a saved address is a hint, not a
        // fact: use it only if it reads back as somewhere in the world.
        let plausible = location().is_some_and(|[x, y, z]| {
            x.abs() >= 200.0 && y.abs() >= 200.0 && (-100.0..=800.0).contains(&z)
        });
        if plausible {
            tracing::info!(address = format_args!("{at:#x}"), "player address from player.addr");
        } else {
            tracing::info!(address = format_args!("{at:#x}"), "saved player address is stale");
            set_address(None);
        }
    }
}

/// Looks at `player.addr` about once a second and adopts a rewrite.
///
/// A trainer outside this process can locate the record (it does not need the
/// mod's own scan) and drop it in that file; the mod then uses it without a
/// scan, which is what gives god mode a body to pin.
pub fn watch_saved_address() {
    use std::sync::Mutex;
    use std::time::{Duration, Instant, SystemTime};
    static NEXT: Mutex<Option<Instant>> = Mutex::new(None);
    static STAMP: Mutex<Option<SystemTime>> = Mutex::new(None);
    let now = Instant::now();
    {
        let mut next = NEXT.lock().unwrap_or_else(|e| e.into_inner());
        if next.is_some_and(|at| now < at) {
            return;
        }
        *next = Some(now + Duration::from_millis(1000));
    }
    let base = crate::menu::root_dir();
    let Ok(stamp) = std::fs::metadata(base.clone().join("player.addr"))
        .and_then(|meta| meta.modified())
    else {
        return;
    };
    let mut seen = STAMP.lock().unwrap_or_else(|e| e.into_inner());
    if *seen == Some(stamp) {
        return;
    }
    let first = seen.is_none();
    *seen = Some(stamp);
    drop(seen);
    // The first stamp is only a baseline: nothing was written by anyone yet.
    if !first {
        load_saved_address();
        tracing::info!("player.addr changed; adopted the address in it");
    }
}

/// Marks where the player is now as the spot to come back to.
pub fn mark_spot() -> Option<[f32; 3]> {
    let at = location()?;
    *SPOT.lock().unwrap_or_else(|e| e.into_inner()) = Some(at);
    Some(at)
}

/// The spot last marked, if any.
pub fn spot() -> Option<[f32; 3]> {
    *SPOT.lock().unwrap_or_else(|e| e.into_inner())
}

/// What the menu shows for the marked spot.
pub fn describe_spot() -> String {
    match spot() {
        Some([x, y, z]) => format!("{x:.1}, {y:.1}, {z:.1}"),
        None => "no spot marked".to_owned(),
    }
}

/// A move the title cannot win: the position is rewritten from physics (or a
/// script) every frame, so one write is gone before it is drawn. This keeps
/// pushing, by wall clock rather than by frames, because the frame rate here is
/// 12 to 20 a second and 30 frames is barely more than a second of holding.
static PUSH: std::sync::Mutex<Option<Push>> = std::sync::Mutex::new(None);

#[derive(Clone, Copy)]
struct Push {
    target: [f32; 3],
    until: std::time::Instant,
    /// Pinned when the push starts. The scan adopts a different copy of the
    /// position on every cycle, so following `address()` meant writing one copy
    /// while the readback sampled another.
    at: usize,
}

/// What the last move ended as, for the panel: the proof the write landed.
static CHECK: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// How long a move is re-asserted before the title gets it back. Ten seconds is
/// long enough to outlast a scripted scene, and the push stops itself after a
/// dozen frames in a row where the title accepted the write, so a free-roam
/// move is done in half a second.
fn push_window() -> std::time::Duration {
    let secs = std::env::var("VICTORY_PUSH_SECS")
        .ok()
        .and_then(|v| v.trim().parse::<f32>().ok())
        .filter(|v| (0.5..=60.0).contains(v))
        .unwrap_or(10.0);
    std::time::Duration::from_secs_f32(secs)
}

/// Writes `position` at `at`, whether or not that is the player.
pub fn teleport_at(at: usize, position: [f32; 3]) -> bool {
    let mut bytes = [0u8; LEN];
    bytes[0..4].copy_from_slice(&position[0].to_le_bytes());
    bytes[4..8].copy_from_slice(&position[1].to_le_bytes());
    bytes[8..12].copy_from_slice(&position[2].to_le_bytes());
    write(at, &bytes)
}

/// Moves the player and holds the target for half a second, because the title
/// recomputes the position from physics every frame and would otherwise pull
/// them straight back.
pub fn teleport(position: [f32; 3]) -> bool {
    push_to(position, push_window())
}

/// The same write with its own window, for a correction that only has to
/// outlive the frame it lands in.
fn push_for(position: [f32; 3], window: std::time::Duration) -> bool {
    push_to(position, window)
}

fn push_to(position: [f32; 3], window: std::time::Duration) -> bool {
    let Some(at) = address() else { return false };
    if !teleport_at(at, position) {
        return false;
    }
    *PUSH.lock().unwrap_or_else(|e| e.into_inner()) = Some(Push {
        target: position,
        until: std::time::Instant::now() + window,
        at,
    });
    *CHECK.lock().unwrap_or_else(|e| e.into_inner()) = None;
    true
}

/// Lifts the player straight up, for getting out of geometry. While the hold
/// is on the spot moves up with them, so pressing it again keeps climbing.
pub fn lift(metres: f32) -> bool {
    let Some([x, y, z]) = location() else { return false };
    let target = [x, y, z + metres];
    if !push_to(target, push_window()) {
        return false;
    }
    if holding() {
        *SPOT.lock().unwrap_or_else(|e| e.into_inner()) = Some(target);
    }
    true
}

/// What the last move ended as: the proof the write was accepted.
pub fn last_check() -> String {
    CHECK
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .unwrap_or_else(|| "no move yet".to_owned())
}

/// Re-asserts a move for a moment, so physics cannot pull it straight back,
/// then records whether the title kept it.
fn push_tick() {
    let mut push = PUSH.lock().unwrap_or_else(|e| e.into_inner());
    let Some(mut state) = *push else { return };
    // A body that is re-created leaves the pinned copy holding zeros. The scan
    // adopts a fresh copy every cycle, so take that one and keep writing.
    let stale = match location_at(state.at) {
        None => true,
        Some(p) => p.iter().all(|v| v.abs() < 0.001),
    };
    if stale {
        if let Some(fresh) = address() {
            if fresh != state.at {
                state.at = fresh;
            }
        }
    }
    let target = state.target;
    if std::time::Instant::now() >= state.until {
        *push = None;
        let kept = location_at(state.at).is_some_and(|now| {
            (now[0] - target[0]).abs() < 0.25 && (now[1] - target[1]).abs() < 0.25
        });
        let line = if kept {
            format!("held at {:.1}, {:.1}, {:.1}", target[0], target[1], target[2])
        } else {
            "the title put it back".to_owned()
        };
        *CHECK.lock().unwrap_or_else(|e| e.into_inner()) = Some(line.clone());
        crate::scan::log(&format!("move: {line}"));
        return;
    }
    if !teleport_at(state.at, target) {
        *push = None;
        let _ = state;
        crate::scan::log("move: the pinned address stopped being writable");
    }
}

/// The position at one address, whatever the scan has adopted since.
pub fn location_at(at: usize) -> Option<[f32; 3]> {
    let mut bytes = [0u8; LEN];
    if !read(at, &mut bytes) {
        return None;
    }
    let v = [
        f32::from_le_bytes(bytes[0..4].try_into().ok()?),
        f32::from_le_bytes(bytes[4..8].try_into().ok()?),
        f32::from_le_bytes(bytes[8..12].try_into().ok()?),
    ];
    v.iter().all(|c| c.is_finite()).then_some(v)
}

/// The 0x200 bytes around the position, sixteen a line with each line's floats,
/// plus the floats and pointers worth a second look: this is how a health field
/// and a model pointer are found without a disassembler.
pub fn dump_around() -> Vec<String> {
    match address() {
        Some(at) => dump_at(at),
        None => vec!["dump: no player address to dump around".to_owned()],
    }
}

/// The same window around any address: used on the struct that points at the
/// position, which is where health and the model live.
pub fn dump_at(at: usize) -> Vec<String> {
    let base = at.wrapping_sub(0x100);
    let mut bytes = [0u8; 0x200];
    if !read(base, &mut bytes) {
        return vec![format!("dump: unreadable around {at:#x}")];
    }
    let mut out = vec![format!(
        "dump: 0x200 bytes around {at:#x}, offsets from the position"
    )];
    for (i, chunk) in bytes.chunks(16).enumerate() {
        let off = i as isize * 16 - 0x100;
        let hex: Vec<String> = chunk.iter().map(|b| format!("{b:02x}")).collect();
        let mut floats = String::new();
        for c in chunk.chunks_exact(4) {
            let v = f32::from_le_bytes([c[0], c[1], c[2], c[3]]);
            floats.push_str(&format!("{v:>9.2}"));
        }
        // isize formats negatives as two's complement; write the sign myself.
        let tag = if off < 0 { format!("-0x{:02x}", -off) } else { format!("+0x{off:02x}") };
        out.push(format!("dump: {tag}  {} |{floats}", hex.join(" ")));
    }
    let mut health = Vec::new();
    for i in (0..0x200 - 4).step_by(4) {
        let v = f32::from_le_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]);
        let off = i as isize - 0x100;
        // Skip the position itself; keep small positive values, which is what a
        // health or armour pool looks like next to a body.
        if off.abs() < 12 {
            continue;
        }
        if v.is_finite() && v > 0.5 && v <= 1000.0 && health.len() < 16 {
            let tag = if off < 0 { format!("-0x{:x}", -off) } else { format!("+0x{off:x}") };
            health.push(format!("{tag}={v:.1}"));
        }
    }
    out.push(format!(
        "dump: floats worth pinning: {}",
        if health.is_empty() { "none".to_owned() } else { health.join(" ") }
    ));
    let mut ptrs = Vec::new();
    for i in (0..0x200 - 8).step_by(8) {
        let v = u64::from_le_bytes(bytes[i..i + 8].try_into().unwrap_or([0; 8]));
        let off = i as isize - 0x100;
        if v > 0x10000 && v < 0x0000_7fff_ffff_ffff && (v & 7) == 0 && is_readable(v as usize, 8) {
            if ptrs.len() < 16 {
                let tag = if off < 0 { format!("-0x{:x}", -off) } else { format!("+0x{off:x}") };
                ptrs.push(format!("{tag}={v:#x}"));
            }
        }
    }
    out.push(format!(
        "dump: pointers nearby: {}",
        if ptrs.is_empty() { "none".to_owned() } else { ptrs.join(" ") }
    ));
    out
}

/// The position a running push is writing to, else the current one: the
/// readback has to sample the copy the push owns or it proves nothing.
pub fn pushed_location() -> Option<[f32; 3]> {
    match *PUSH.lock().unwrap_or_else(|e| e.into_inner()) {
        Some(state) => location_at(state.at).or_else(location),
        None => location(),
    }
}

/// A blunt test of the current address: pushes the player twenty metres up and
/// keeps it there for two seconds. If it takes, the address is a body. If the
/// read-back never holds, the title owns that value and cannot be moved there.
pub fn hold_up(metres: f32) -> bool {
    let Some([x, y, z]) = location() else { return false };
    push_to([x, y, z + metres], push_window())
}

/// Positions to pin: the mirrors the scan found, plus every position-like
/// triple in memory around where the title keeps them. The camera anchor and
/// the body live near each other, and pinning only the anchor lifts the camera
/// while the ped stays on the ground.
static PINS: std::sync::Mutex<Option<(Vec<(usize, [f32; 3])>, [f32; 3], usize)>> =
    std::sync::Mutex::new(None);

fn now_ms() -> usize {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as usize)
        .unwrap_or(0)
}

/// Every position-like triple within 16 KB of `centre`, as the title stores it:
/// three coordinates and a trailing 1.0.
fn nearby(centre: usize, anchor: [f32; 3]) -> Vec<(usize, [f32; 3])> {
    const SPAN: usize = 0x4000;
    let base = centre.saturating_sub(SPAN);
    let mut bytes = vec![0u8; SPAN * 2];
    if !read(base, &mut bytes) {
        return Vec::new();
    }
    let floats: Vec<f32> = bytes
        .chunks_exact(4)
        .map(|word| f32::from_le_bytes(word.try_into().unwrap_or([0; 4])))
        .collect();
    let mut out = Vec::new();
    for (i, window) in floats.windows(4).enumerate() {
        let value = [window[0], window[1], window[2]];
        if (window[3] - 1.0).abs() > 1e-6 {
            continue;
        }
        if value.iter().any(|v| !v.is_finite()) {
            continue;
        }
        if value[0].abs() < 200.0 || value[1].abs() < 200.0 || value[2].abs() > 800.0 {
            continue;
        }
        if (value[0] - anchor[0]).abs() < 12.0
            && (value[1] - anchor[1]).abs() < 12.0
            && (value[2] - anchor[2]).abs() < 12.0
        {
            out.push((base + i * 4, value));
        }
    }
    out
}

/// Pins the mirrors and everything near them `metres` up for a moment.
pub fn pin_all(metres: f32) -> usize {
    let Some(anchor) = location() else { return 0 };
    let target = [anchor[0], anchor[1], anchor[2] + metres];
    let mut pins: Vec<(usize, [f32; 3])> = Vec::new();
    if let Some(at) = address() {
        pins.push((at, anchor));
        pins.extend(nearby(at, anchor));
    }
    for candidate in crate::scan::candidates().iter().take(64) {
        pins.push((candidate.address, candidate.value));
    }
    pins.sort_by_key(|(at, _)| *at);
    pins.dedup_by_key(|(at, _)| *at);
    let count = pins.len();
    if count == 0 {
        return 0;
    }
    // A second and a half is enough to see it, and short enough that a slow
    // frame cannot leave the title pinned for a minute.
    *PINS.lock().unwrap_or_else(|e| e.into_inner()) = Some((pins, target, now_ms() + 1500));
    count
}

/// Like `pin_all`, but only what sits just below the anchor: the camera rests
/// a couple of metres above the feet it follows, and pinning the feet alone is
/// how a body is told apart from the camera it hangs from.
pub fn pin_body(metres: f32) -> usize {
    let Some(anchor) = location() else { return 0 };
    let Some(at) = address() else { return 0 };
    const SPAN: usize = 0x100000;
    let base = at.saturating_sub(SPAN);
    let mut bytes = vec![0u8; SPAN * 2];
    if !read(base, &mut bytes) {
        return 0;
    }
    let floats: Vec<f32> = bytes
        .chunks_exact(4)
        .map(|word| f32::from_le_bytes(word.try_into().unwrap_or([0; 4])))
        .collect();
    let target = [anchor[0], anchor[1], anchor[2] + metres];
    let mut pins: Vec<(usize, [f32; 3])> = Vec::new();
    for (i, window) in floats.windows(4).enumerate() {
        let value = [window[0], window[1], window[2]];
        if (window[3] - 1.0).abs() > 1e-6 || value.iter().any(|v| !v.is_finite()) {
            continue;
        }
        if value[0].abs() < 200.0 || value[1].abs() < 200.0 || value[2].abs() > 800.0 {
            continue;
        }
        let near_ground = (value[0] - anchor[0]).abs() < 4.0
            && (value[1] - anchor[1]).abs() < 4.0
            && value[2] < anchor[2] + 0.5
            && value[2] > anchor[2] - 4.0;
        if near_ground {
            pins.push((base + i * 4, value));
        }
    }
    pins.sort_by_key(|(at, _)| *at);
    pins.dedup_by_key(|(at, _)| *at);
    pins.truncate(200);
    let count = pins.len();
    if count == 0 {
        return 0;
    }
    *PINS.lock().unwrap_or_else(|e| e.into_inner()) = Some((pins, target, now_ms() + 1500));
    count
}

/// Keeps the pins on until the deadline, then puts every one of them back.
fn pin_tick() {
    let mut pins = PINS.lock().unwrap_or_else(|e| e.into_inner());
    let Some((list, target, until)) = pins.as_mut() else { return };
    if now_ms() >= *until {
        for (at, original) in list.iter() {
            teleport_at(*at, *original);
        }
        *pins = None;
        return;
    }
    for (at, _) in list.iter() {
        teleport_at(*at, *target);
    }
}

/// Teleports back to the marked spot.
pub fn to_spot() -> bool {
    match spot() {
        Some(spot) => teleport(spot),
        None => false,
    }
}

/// Pins the player to the marked spot every frame, or releases them.
pub fn set_hold(on: bool) {
    HOLD.store(on, Ordering::Relaxed);
}

/// Flying: a body put back on the same point every frame neither falls nor
/// walks, which is a hover. It needs nothing but the position write that
/// teleport already proved, so it works before the object graph is known.
static FLY: AtomicBool = AtomicBool::new(false);
static FLY_AT: std::sync::Mutex<Option<[f32; 3]>> = std::sync::Mutex::new(None);

/// Turns flying on, remembering where it started, or off.
pub fn set_fly(on: bool) {
    let was = FLY.swap(on, Ordering::Relaxed);
    if on && !was {
        let at = location();
        *FLY_AT.lock().unwrap_or_else(|e| e.into_inner()) = at;
        crate::scan::note(&format!("fly: on, holding at {at:?}"));
    } else if !on && was {
        crate::scan::note("fly: off");
    }
}

/// Whether flying is on.
pub fn flying() -> bool {
    FLY.load(Ordering::Relaxed)
}

/// Raises (or lowers, with a negative) where flying holds the player.
pub fn fly_shift(metres: f32) {
    let mut at = FLY_AT.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(p) = at.as_mut() {
        p[2] += metres;
        crate::scan::note(&format!("fly: holding at {p:?}"));
    }
}

/// Where flying holds the player.
pub fn fly_at() -> Option<[f32; 3]> {
    *FLY_AT.lock().unwrap_or_else(|e| e.into_inner())
}

/// One frame of flying: put the body back where flying holds it.
pub fn fly_step() {
    if !FLY.load(Ordering::Relaxed) {
        return;
    }
    let (Some(at), Some(p)) = (address(), fly_at()) else { return };
    teleport_at(at, p);
}

/// A hold with an end: what a return-to-spot asks for, so coming back sticks
/// for a while and then lets go instead of pinning forever.
static HOLD_UNTIL: std::sync::Mutex<Option<std::time::Instant>> =
    std::sync::Mutex::new(None);

/// Keeps the player on the spot for `secs` seconds from now.
pub fn hold_until(secs: f32) {
    *HOLD_UNTIL.lock().unwrap_or_else(|e| e.into_inner()) =
        Some(std::time::Instant::now() + std::time::Duration::from_secs_f32(secs));
}

/// After a return the body can be re-created seconds later; the guard puts the
/// spot back when that happens, instead of pinning every frame meanwhile.
static GUARD_UNTIL: std::sync::Mutex<Option<std::time::Instant>> =
    std::sync::Mutex::new(None);

/// Watches the position for `secs` after a return, and restores the spot if the
/// body is re-created, then leaves the player alone.
pub fn guard_spot(secs: f32) {
    *GUARD_UNTIL.lock().unwrap_or_else(|e| e.into_inner()) =
        Some(std::time::Instant::now() + std::time::Duration::from_secs_f32(secs));
}

fn guarded() -> bool {
    let mut until = GUARD_UNTIL.lock().unwrap_or_else(|e| e.into_inner());
    match *until {
        Some(end) if std::time::Instant::now() < end => true,
        Some(_) => {
            *until = None;
            false
        }
        None => false,
    }
}

fn timed_hold() -> bool {
    let mut until = HOLD_UNTIL.lock().unwrap_or_else(|e| e.into_inner());
    match *until {
        Some(end) if std::time::Instant::now() < end => true,
        Some(_) => {
            *until = None;
            false
        }
        None => false,
    }
}

/// Whether the player is being pinned.
pub fn holding() -> bool {
    HOLD.load(Ordering::Relaxed)
}

/// Puts the player back on the spot while the hold is on; cheap to call every
/// frame, and does nothing when there is no spot or no address.
pub fn tick() {
    watch_saved_address();
    push_tick();
    pin_tick();
    // Body re-created: the position reads zeros. Put the spot back once, with a
    // write that only has to survive a frame, and carry on not pinning.
    if guarded() {
        if let Some(spot) = spot() {
            let dead = match location() {
                None => true,
                Some(p) => p.iter().all(|v| v.abs() < 0.001),
            };
            if dead {
                push_for(spot, std::time::Duration::from_millis(1500));
                return;
            }
        }
    }
    if !holding() && !timed_hold() {
        return;
    }
    let Some(spot) = spot() else { return };
    teleport(spot);
}

/// What the menu shows: the position, why it is missing, or why it is off.
pub fn describe() -> String {
    match location() {
        Some([x, y, z]) => format!("{x:.1}, {y:.1}, {z:.1}"),
        None if address().is_some() => "unreadable at that address".to_owned(),
        None => "not located (VICTORY_PLAYER_ADDR)".to_owned(),
    }
}

/// Whether `len` bytes at `at` are committed and writable, inside one region.
#[cfg(windows)]
pub fn is_writable(at: usize, len: usize) -> bool {
    use windows_sys::Win32::System::Memory::{
        MEMORY_BASIC_INFORMATION, MEM_COMMIT, PAGE_EXECUTE_READWRITE, PAGE_EXECUTE_WRITECOPY,
        PAGE_GUARD, PAGE_NOACCESS, PAGE_READWRITE, PAGE_WRITECOPY, VirtualQuery,
    };
    let mut info = MEMORY_BASIC_INFORMATION::default();
    // SAFETY: a plain query; `info` is a local of the size we pass.
    let written = unsafe {
        VirtualQuery(
            at as *const _,
            &mut info as *mut MEMORY_BASIC_INFORMATION,
            std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
        )
    };
    if written == 0 || info.State != MEM_COMMIT {
        return false;
    }
    if info.Protect & (PAGE_NOACCESS | PAGE_GUARD) != 0 {
        return false;
    }
    let writable =
        PAGE_READWRITE | PAGE_EXECUTE_READWRITE | PAGE_WRITECOPY | PAGE_EXECUTE_WRITECOPY;
    if info.Protect & writable == 0 {
        return false;
    }
    let start = info.BaseAddress as usize;
    let end = start.saturating_add(info.RegionSize);
    at >= start && at.saturating_add(len) <= end
}

#[cfg(not(windows))]
pub fn is_writable(_at: usize, _len: usize) -> bool {
    false
}

/// Whether `len` bytes at `at` are committed, readable, and inside one region.
///
/// Shared with [`crate::scan`], which reads addresses it has just found.
#[cfg(windows)]
pub fn is_readable(at: usize, len: usize) -> bool {
    use windows_sys::Win32::System::Memory::{
        MEMORY_BASIC_INFORMATION, MEM_COMMIT, PAGE_GUARD, PAGE_NOACCESS, VirtualQuery,
    };
    let mut info = MEMORY_BASIC_INFORMATION::default();
    // SAFETY: a plain query; `info` is a local of the size we pass.
    let written = unsafe {
        VirtualQuery(
            at as *const _,
            &mut info as *mut MEMORY_BASIC_INFORMATION,
            std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
        )
    };
    if written == 0 || info.State != MEM_COMMIT {
        return false;
    }
    if info.Protect & (PAGE_NOACCESS | PAGE_GUARD) != 0 {
        return false;
    }
    let start = info.BaseAddress as usize;
    let end = start.saturating_add(info.RegionSize);
    at >= start && at.saturating_add(len) <= end
}

#[cfg(not(windows))]
pub fn is_readable(_at: usize, _len: usize) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The address is one global, which is the point of the module, so these
    /// tests take turns rather than clobbering each other.
    static TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn turn() -> std::sync::MutexGuard<'static, ()> {
        TURN.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[test]
    fn a_located_player_can_be_marked_moved_and_held() {
        let _turn = turn();
        set_hold(false);
        let mut position = [1.0f32, 2.0, 3.0];
        set_address(Some(position.as_ptr() as usize));
        assert_eq!(mark_spot(), Some([1.0, 2.0, 3.0]));
        assert_eq!(describe_spot(), "1.0, 2.0, 3.0");
        assert!(teleport([10.0, 20.0, 30.0]));
        assert_eq!(location(), Some([10.0, 20.0, 30.0]));
        assert!(lift(5.0), "up, out of geometry");
        assert_eq!(location(), Some([10.0, 20.0, 35.0]));
        assert_eq!(spot(), Some([1.0, 2.0, 3.0]), "the mark stays put while free");
        assert!(to_spot(), "back to the mark");
        assert_eq!(location(), Some([1.0, 2.0, 3.0]));
        set_hold(true);
        assert!(teleport([7.0, 7.0, 7.0]));
        tick();
        assert_eq!(location(), Some([1.0, 2.0, 3.0]), "held at the spot");
        set_hold(false);
        set_address(None);
        assert!(!teleport([0.0; 3]), "nothing located, nothing written");
        let _ = &mut position;
    }

    #[test]
    fn with_no_address_there_is_nothing_to_show() {
        let _turn = turn();
        set_address(None);
        assert_eq!(location(), None);
        assert!(describe().contains("not located"));
    }

    #[test]
    fn a_position_triple_is_read_and_rounded_for_the_panel() {
        let _turn = turn();
        let mut position = [1234.5f32, -876.25, 31.5];
        set_address(Some(position.as_ptr() as usize));
        assert_eq!(location(), Some([1234.5, -876.25, 31.5]));
        assert_eq!(describe(), "1234.5, -876.2, 31.5");
        // A triple that is not three finite floats is not a position.
        position[1] = f32::NAN;
        assert_eq!(location(), None);
        assert!(describe().contains("unreadable"));
        set_address(None);
    }

    #[test]
    fn a_null_address_is_not_a_location() {
        let _turn = turn();
        set_address(Some(0));
        assert_eq!(address(), None);
        set_address(None);
    }
}
