//! Finds the player's body without input, and arms god mode on it.
//!
//! The title never moves the ped while it stands at spawn, so the walk-based
//! scan cannot narrow to the player, and a cold sweep finds dozens of places
//! that look exactly like the record. What separates them is damage: only the
//! body the title simulates loses health when it is dropped. So this sweeps
//! private memory for places that carry a damage pool `0x8C` before them, keeps
//! the ones that sit on a spot another place also sits on (the record always
//! has copies), lifts each in turn and keeps the first whose pool falls.
//!
//! It runs once, on its own thread, a few seconds after the first frame, so a
//! plain launch has a body and god mode is armed with no keys, no walking and
//! no second program.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_PRIVATE, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READWRITE,
    PAGE_EXECUTE_WRITECOPY, PAGE_GUARD, PAGE_NOACCESS, PAGE_READWRITE, PAGE_WRITECOPY, VirtualQuery,
};

/// Health sits this far before the position field: the offset the in-process
/// fall test proved (`god test: health is body-0x8c`).
const HEALTH: isize = -0x8C;
/// A real place has copies on the same spot; a lone triple in a table does not.
const TWIN_RADIUS: f32 = 1.5;
/// How far the test lifts a body before letting physics take it: far enough to
/// hurt, not far enough to kill (a death re-creates the body and the address).
const LIFT: f32 = 10.0;
/// Null entries come first; no point sweeping the first 64 KB.
const FIRST: usize = 0x1_0000;
const CHUNK: usize = 4 << 20;
const CAP: usize = 3 << 30;
/// How long to wait for a lifted body to land before reading its pool.
const FALL: Duration = Duration::from_millis(2400);
/// At most this many candidate groups are dropped per attempt.
const TRIES: usize = 3;
/// After landing, wait this long and sample again: health stays down, a
/// velocity or a timer comes back.
const SETTLE: Duration = Duration::from_millis(2500);
/// The window sampled around a place triple: the place itself is the 16-byte
/// block at 0, so it is skipped.
const SCAN_FROM: isize = -0x100;
const SCAN_TO: isize = 0x40;
/// How many proved fields to pin at once: enough to cover the player and the
/// neighbours whose fields look identical, without touching half the world.
const ARMS: usize = 4;
/// God mode holds the field far above its resting value, so a hit that lands
/// between two writes cannot take it to zero and kill before the next write.
const PIN_FLOOR: f32 = 5000.0;
/// The world is not there at the first frame: the sweep is repeated, and the
/// title needs about half a minute before a body exists at all.
const FIRST_AT: Duration = Duration::from_secs(18);
const EVERY: Duration = Duration::from_secs(8);
const ATTEMPTS: usize = 20;

static START: OnceLock<Instant> = OnceLock::new();
static RUNNING: AtomicBool = AtomicBool::new(false);
static DONE: AtomicBool = AtomicBool::new(false);
static ATTEMPT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Called once a frame; does nothing until its turn, then does nothing again.
///
/// A sweep that finds no body is not a failure: the world streams in over the
/// first half minute, so it is retried until one turns up or the attempts run
/// out. Whichever attempt succeeds stops the rest.
pub fn tick() {
    let start = START.get_or_init(Instant::now);
    if DONE.load(Ordering::Relaxed) {
        return;
    }
    let attempt = ATTEMPT.load(Ordering::Relaxed);
    if attempt >= ATTEMPTS || start.elapsed() < FIRST_AT + EVERY * attempt as u32 {
        return;
    }
    if RUNNING.swap(true, Ordering::SeqCst) {
        return;
    }
    ATTEMPT.fetch_add(1, Ordering::Relaxed);
    let number = attempt + 1;
    std::thread::spawn(move || {
        let note = find();
        // The one line that matters is the one that names a body; the rest are
        // progress. Both go to the same log.
        crate::scan::log(&format!("autobody {number}/{ATTEMPTS}: {note}"));
        tracing::info!(target: "autobody", "{note}");
        if note.contains("proved by damage") {
            DONE.store(true, Ordering::Relaxed);
        }
        RUNNING.store(false, Ordering::SeqCst);
    });
}

/// What the panel shows.
pub fn status() -> String {
    if DONE.load(Ordering::Relaxed) {
        "body found".to_owned()
    } else if RUNNING.load(Ordering::Relaxed) {
        "reading memory…".to_owned()
    } else {
        format!(
            "attempt {}/{ATTEMPTS}",
            ATTEMPT.load(Ordering::Relaxed)
        )
    }
}

fn find() -> String {
    let began = Instant::now();
    let places = sweep();
    if places.is_empty() {
        return "no position-shaped place in private memory".to_owned();
    }
    let swept = places.len();
    // Only places with a damage pool in front of them: that is what a body has
    // and what an array of renderer data does not (well, usually).
    let mut pools: Vec<(usize, [f32; 3], f32)> = Vec::new();
    for (at, value) in places.iter().copied() {
        if let Some(pool) = read_f32(at.wrapping_add_signed(HEALTH)) {
            if pool.is_finite() && (20.0..=2000.0).contains(&pool) {
                pools.push((at, value, pool));
            }
        }
    }
    if pools.is_empty() {
        return format!("no place carried a damage pool ({swept} place(s) swept)");
    }
    // The player's spot is the one with the most copies of it, because that is
    // the body the title draws; ties go to the biggest pool. The counts are
    // taken first, so the sort borrows nothing it changes.
    let mut ranked: Vec<(usize, [f32; 3], f32, usize)> = pools
        .iter()
        .map(|(at, value, pool)| {
            let twins = pools
                .iter()
                .filter(|(other, place, _)| other != at && near(*place, *value))
                .count();
            (*at, *value, *pool, twins)
        })
        .collect();
    ranked.sort_by(|a, b| b.3.cmp(&a.3).then(b.2.total_cmp(&a.2)));

    // Which of these is the player cannot be known from the data alone: the
    // fields look alike. So every group that passes the drop test is pinned,
    // not just the first. Pinning an NPC's pool too is a cosmetic side effect;
    // pinning only the first is what left the player taking damage when the
    // first was someone else.
    let mut tried = 0;
    let mut armed = 0;
    let mut report = Vec::new();
    let mut fields: Vec<(usize, f32)> = Vec::new();
    // Every field the drop test moved, with what it measured, so the watch can
    // go on the one the damage actually took rather than on whichever was
    // largest.
    let mut proved: Vec<(usize, usize, f32, f32)> = Vec::new();
    for (at, value, pool, twins) in ranked.iter().copied() {
        if armed >= 1 || tried >= TRIES || began.elapsed() > Duration::from_secs(45) {
            break;
        }
        tried += 1;
        // The offset before the place triple is not health: the sweep finds the
        // 16-byte place block, and the title rewrites the block before it with a
        // 16-byte vector store, so a float read there is a neighbour that the
        // vector store happens to overwrite. Damage is found by behaviour
        // instead: drop the body, then keep the fields that went down and
        // stayed down. A velocity, a timer or a camera value comes back; health
        // does not.
        let before = window(at);
        lift(at, value);
        std::thread::sleep(FALL);
        let landed = window(at);
        std::thread::sleep(SETTLE);
        let later = window(at);
        let mut pick: Option<(isize, f32, f32, f32)> = None;
        for (index, offset) in offsets().iter().copied().enumerate() {
            let (Some(b), Some(l), Some(s)) = (before.get(index), landed.get(index), later.get(index))
            else {
                continue;
            };
            let (b, l, s) = (*b, *l, *s);
            if !(b.is_finite() && l.is_finite() && s.is_finite()) || b < 30.0 || s <= 0.0 {
                continue;
            }
            if l > b * 0.6 || s > b * 0.8 {
                continue;
            }
            let fell = (b - s) / b;
            if pick.is_none_or(|(_, _, _, best): (isize, f32, f32, f32)| fell > best) {
                pick = Some((offset, b, l, s));
            }
        }
        let Some((offset, b, l, s)) = pick else {
            continue;
        };
        let pin = b.max(PIN_FLOOR);
        let field = at.wrapping_add_signed(offset);
        // A ped carries its maximum next to its current health; if it is there,
        // the title clamps writes to that maximum and the pin is capped at the
        // resting value. Raise both.
        if let Some(max) = read_f32(field.wrapping_sub(4)) {
            if max.is_finite() && max >= b * 0.5 && max <= b * 2.0 {
                let ceil = field.wrapping_sub(4);
                std::thread::spawn(move || hold(ceil, pin));
            }
        }
        std::thread::spawn(move || hold(field, pin));
        fields.push((field, pin));
        proved.push((field, at, b, s));
        armed += 1;
        crate::player::set_address(Some(at));
        crate::player::remember_address(at);
        crate::scan::set_found_health(offset, pin);
        crate::menu::global().set_toggle("player.god", true);
        report.push(format!(
            "0x{at:x} ({:.1}, {:.1}, {:.1}; {pool:.1} pool; {twins} copies), field \
             {offset:+#x}: {b:.1} -> {l:.1} -> {s:.1} (down and still down)",
            value[0], value[1], value[2]
        ));
    }
    if armed == 0 {
        return format!(
            "{tried} group(s) of {swept} place(s) dropped, none lost health; no body yet"
        );
    }
    // Report what the title does with the pin, in the same line: a value far
    // above the resting one either stays or is clamped, and that decides what
    // the next step has to be.
    std::thread::sleep(Duration::from_millis(1200));
    let checked: Vec<String> = fields
        .iter()
        .map(|(at, pin)| match read_f32(*at) {
            Some(now) => format!("{at:#x} reads {now:.1} of {pin:.0}"),
            None => format!("{at:#x} unreadable"),
        })
        .collect();
    // Watch the field the drop took the most out of: that is the value damage
    // moved, so its writer is the damage path. Watching by size instead put the
    // breakpoint on a field that read 1.4-14.1 — a neighbouring float, not the
    // health the fall test moved — and its writer told us nothing.
    let best = proved
        .iter()
        .copied()
        .max_by(|a, b| (a.2 - a.3).total_cmp(&(b.2 - b.3)));
    let label = match best {
        Some((_, at, pool, after)) => format!(
            "body 0x{at:x}: pool {pool:.1} fell to {after:.1} in the drop test"
        ),
        None => "no drop test result".to_owned(),
    };
    let watch: Vec<usize> = best.map(|(field, ..)| vec![field]).unwrap_or_default();
    crate::scan::log(&crate::writewatch::arm(&watch, &label));
    format!(
        "{} body field(s) proved by damage, God mode pins them at {PIN_FLOOR:.0}: {}; \
         after 1.2 s: {}",
        armed,
        report.join(", "),
        checked.join(", ")
    )
}

/// Keeps `field` at `full` for the rest of the run, faster than the title
/// rewrites it. Stops when the memory goes away (the body was re-created).
fn hold(field: usize, full: f32) {
    let mut misses = 0usize;
    let mut announced = false;
    loop {
        if crate::writewatch::paused() {
            std::thread::sleep(Duration::from_millis(10));
            continue;
        }
        // Through the system call: a body that dies has its page freed under
        // this loop, and a raw write there is an access violation (that is what
        // crashed the run). WriteProcessMemory reports it instead.
        if crate::player::write_f32(field, full) {
            misses = 0;
            if !announced {
                announced = true;
                crate::scan::log(&format!(
                    "autobody: holding {field:#x} at {full:.1} (god mode armed)"
                ));
            }
        } else {
            misses += 1;
            if misses > 25 {
                crate::scan::log(&format!("autobody: hold on {field:#x} lost the field"));
                return;
            }
        }
        std::thread::sleep(Duration::from_millis(12));
    }
}

/// Every offset sampled around a place triple, in a fixed order, so two window
/// samples line up index for index.
fn offsets() -> Vec<isize> {
    let mut out = Vec::new();
    let mut off = SCAN_FROM;
    while off < SCAN_TO {
        if off >= 0 && off < 0x10 {
            off += 4;
            continue;
        }
        out.push(off);
        off += 4;
    }
    out
}

fn window(at: usize) -> Vec<f32> {
    offsets()
        .into_iter()
        .map(|off| read_f32(at.wrapping_add_signed(off)).unwrap_or(f32::NAN))
        .collect()
}

fn near(a: [f32; 3], b: [f32; 3]) -> bool {
    (a[0] - b[0]).abs() <= TWIN_RADIUS && (a[1] - b[1]).abs() <= TWIN_RADIUS
}

fn lift(at: usize, value: [f32; 3]) {
    let target = [value[0], value[1], value[2] + LIFT];
    let until = Instant::now() + Duration::from_millis(380);
    while Instant::now() < until {
        crate::player::teleport_at(at, target);
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn read_f32(at: usize) -> Option<f32> {
    let mut word = [0u8; 4];
    read(at, &mut word).then(|| f32::from_le_bytes(word))
}

fn read(at: usize, out: &mut [u8]) -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        let mut got = 0usize;
        // SAFETY: a plain read into a local buffer; a page that goes away is a
        // failed read, not a fault.
        let ok = unsafe {
            ReadProcessMemory(
                GetCurrentProcess(),
                at as *const core::ffi::c_void,
                out.as_mut_ptr().cast(),
                out.len(),
                &mut got,
            )
        };
        return ok != 0 && got == out.len();
    }
    #[cfg(not(windows))]
    {
        let _ = (at, out);
        false
    }
}

/// Every `(x, y, z)` that is written as a place: `w == 1.0`, both ground
/// coordinates in the world's range, and at least one fractional component.
fn sweep() -> Vec<(usize, [f32; 3])> {
    #[cfg(windows)]
    {
        let mut found = Vec::new();
        let mut at = FIRST;
        let mut bytes = 0usize;
        while at < 0x0000_7fff_ffff_ffff && bytes < CAP {
            let mut info = MEMORY_BASIC_INFORMATION::default();
            // SAFETY: a plain query; `info` is a local, sized as passed.
            let written = unsafe {
                VirtualQuery(
                    at as *const _,
                    &mut info as *mut MEMORY_BASIC_INFORMATION,
                    std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
                )
            };
            if written == 0 {
                break;
            }
            let base = info.BaseAddress as usize;
            let len = info.RegionSize;
            if len == 0 {
                break;
            }
            let wanted = info.State == MEM_COMMIT
                && info.Type == MEM_PRIVATE
                && info.Protect & (PAGE_NOACCESS | PAGE_GUARD) == 0
                && info.Protect
                    & (PAGE_READWRITE | PAGE_WRITECOPY | PAGE_EXECUTE_READWRITE | PAGE_EXECUTE_WRITECOPY)
                    != 0
                && len <= (1 << 30);
            if wanted {
                let mut page = base;
                while page < base + len && bytes < CAP {
                    let size = CHUNK.min(base + len - page);
                    let mut buffer = vec![0u8; size];
                    if read(page, &mut buffer) {
                        harvest(page, &buffer, &mut found);
                    }
                    bytes += size;
                    page += size;
                }
            }
            at = base.saturating_add(len);
        }
        return found;
    }
    #[cfg(not(windows))]
    Vec::new()
}

fn harvest(base: usize, buffer: &[u8], out: &mut Vec<(usize, [f32; 3])>) {
    let one = 1.0f32.to_le_bytes();
    if buffer.len() < 16 {
        return;
    }
    let mut i = 0;
    while i + 16 <= buffer.len() {
        if buffer[i + 12..i + 16] != one {
            i += 4;
            continue;
        }
        let x = f32::from_le_bytes(buffer[i..i + 4].try_into().unwrap_or([0; 4]));
        let y = f32::from_le_bytes(buffer[i + 4..i + 8].try_into().unwrap_or([0; 4]));
        let z = f32::from_le_bytes(buffer[i + 8..i + 12].try_into().unwrap_or([0; 4]));
        if x.is_finite()
            && y.is_finite()
            && z.is_finite()
            && (50.0..=20000.0).contains(&x.abs())
            && (50.0..=20000.0).contains(&y.abs())
            && (-200.0..=1000.0).contains(&z)
            && (x.fract() != 0.0 || y.fract() != 0.0 || z.fract() != 0.0)
            && out.len() < 200_000
        {
            out.push((base + i, [x, y, z]));
        }
        i += 4;
    }
}
