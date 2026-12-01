//! Finding a value in memory when we do not know where it lives.
//!
//! The title runs inside this process, so no debugger and no `ReadProcessMemory`
//! are needed: the scan walks our own private, writable memory with
//! `VirtualQuery`, which is the same view the title has.
//!
//! Three presses of F9, in the shape of the classic unknown-value search:
//!
//! 1. **stand still, press F9** — notes a checksum for every private writable
//!    64 KiB page it can see, up to a cap;
//! 2. **walk a little, press F9** — re-checksums those pages, and collects every
//!    aligned float triple on a page that changed whose x and y moved by a
//!    walking distance and stayed sane in z;
//! 3. **walk more, press F9** — drops candidates that did not move the same way
//!    a second time.
//!
//! What is left is short enough to read. If exactly one survives it is handed to
//! [`crate::player`]; otherwise the log lists them with their addresses, and the
//! choice is a human's, because a wrong pick shows plausible numbers that do not
//! match the world.
//!
//! Expect each press to stall the frame for as long as it takes to read the
//! memory it looks at: that is a second or two, not a millisecond.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};

/// The address memory is walked in steps of.
const PAGE: usize = 64 * 1024;

/// How much private writable memory one press will look at, unless
/// `VICTORY_SCAN_MB` says otherwise. The walk used to stop at 384 MB, and the
/// log showed why that never found anything: only a handful of pages in that
/// range change while walking, so the object holding the player is further up.
const DEFAULT_CAP: usize = 8 * 1024 * 1024 * 1024;

/// The cap for this press: `VICTORY_SCAN_MB` overrides the default.
fn cap() -> usize {
    std::env::var("VICTORY_SCAN_MB")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .map(|mb| mb.saturating_mul(1024 * 1024))
        .unwrap_or(DEFAULT_CAP)
}

/// Bytes read before the scan yields to the title's threads.
const YIELD_EVERY: usize = 8 * 1024 * 1024;

/// How many candidates are kept between presses. A 64 KiB page can hold more
/// than eight thousand triples, so the old cap cut the list mid-page.
const MAX_CANDIDATES: usize = 262_144;

/// The furthest apart two z values can be and still be the same walker.
const Z_SLACK: f32 = 30.0;

/// One surviving position triple and where it is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Candidate {
    /// The address of its first float.
    pub address: usize,
    /// Its three floats, as read on the press that produced it.
    pub value: [f32; 3],
}

/// A page as the first press saw it.
#[derive(Debug, Clone, Copy)]
struct Page {
    base: usize,
    checksum: u64,
}

struct State {
    phase: u8,
    pages: Vec<Page>,
    candidates: Vec<Candidate>,
    /// How many of x, y and z moved for a surviving address: a position moves
    /// in two or three, a shifted window of the same array in one.
    axes: std::collections::HashMap<usize, u8>,
    /// The survivors of the last walk, before the standstill filter: the
    /// live position lives here even when it will not hold perfectly still.
    walk_candidates: Vec<Candidate>,
    /// What the last press did, for the panel and the log.
    note: String,
}

static STATE: OnceLock<Mutex<State>> = OnceLock::new();

fn state() -> MutexGuard<'static, State> {
    STATE
        .get_or_init(|| {
            Mutex::new(State {
                phase: 0,
                pages: Vec::new(),
                candidates: Vec::new(),
                axes: std::collections::HashMap::new(),
                walk_candidates: Vec::new(),
                note: String::new(),
            })
        })
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// What the menu shows: which press is next, or what the last one found.
pub fn status() -> String {
    if let Some(line) = probe_status() {
        return line;
    }
    let state = state();
    match state.phase {
        0 => "idle: F9 starts (stand still)".to_owned(),
        1 => "noted; walk a little, then F9".to_owned(),
        2 => "walked; walk again or stand still, then F9".to_owned(),
        3 => "narrowing; stand still, then F9".to_owned(),
        _ => state.note.clone(),
    }
}

/// The candidates the last completed scan left.
pub fn candidates() -> Vec<Candidate> {
    state().candidates.clone()
}

/// The next of the candidates a scan narrowed down to, for choosing by hand
/// when the automatic pick is the wrong copy of the position.
pub fn next_candidate() -> Option<Candidate> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let list = candidates();
    if list.is_empty() {
        return None;
    }
    let index = NEXT.fetch_add(1, Ordering::Relaxed) % list.len();
    Some(list[index])
}

/// Forgets everything: the next F9 starts a new search.
pub fn reset() {
    let mut state = state();
    state.phase = 0;
    state.pages.clear();
    state.candidates.clear();
    state.axes.clear();
    state.walk_candidates.clear();
    state.note.clear();
}

/// Set while a press is reading, so a second press is refused rather than
/// queueing up behind it.
static BUSY: AtomicBool = AtomicBool::new(false);

/// The title's own image, `(base, base + SizeOfImage)`, so an address found
/// anywhere in the process can be reported as a static RVA.
#[cfg(windows)]
pub fn image_range() -> Option<(usize, usize)> {
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    // SAFETY: the module handle of our own process, and a read of its headers.
    let base = unsafe { GetModuleHandleW(std::ptr::null()) } as usize;
    if base == 0 {
        return None;
    }
    let lfanew = unsafe { std::ptr::read_unaligned((base + 0x3C) as *const u32) } as usize;
    if lfanew == 0 || lfanew > 0x1000 {
        return None;
    }
    let size = unsafe { std::ptr::read_unaligned((base + lfanew + 0x50) as *const u32) } as usize;
    if size == 0 {
        return None;
    }
    Some((base, base + size))
}

#[cfg(not(windows))]
pub fn image_range() -> Option<(usize, usize)> {
    None
}

/// Appends one line to `%LOCALAPPDATA%\VIctory\vice-tay-mods\mod-menu\scan.log`, so a run that ends
/// badly still says how far the scan got.
pub fn log(line: &str) {
    use std::io::Write;
    let base = crate::menu::root_dir();
    let path = base.clone().join("scan.log");
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(file, "{line}");
    }
}

/// One press of F9. The read happens on its own thread: walking a gigabyte on
/// the present thread was the long freeze between pressing the key and the
/// panel answering. Returns the line to show straight away.
pub fn step() -> String {
    if matches!(state().phase, 2 | 3) && state().candidates.is_empty() {
        reset();
        return "scan reset: the list ran out. F9 starts again (stand still).".to_owned();
    }
    if BUSY.swap(true, Ordering::SeqCst) {
        return "scan: still reading the last press".to_owned();
    }
    std::thread::spawn(|| {
        let line = advance();
        {
            let mut state = state();
            state.note = line.clone();
        }
        BUSY.store(false, Ordering::SeqCst);
        log(&line);
        tracing::info!(target: "scan", "{line}");
    });
    "scan: reading memory in the background…".to_owned()
}

fn advance() -> String {
    let phase = state().phase;
    log(&format!(
        "press {}: phase {phase} starting on thread {:?}",
        phase + 1,
        std::thread::current().id()
    ));
    match phase {
        0 => {
            let at = std::time::Instant::now();
            let walked = capture();
            let mut state = state();
            state.pages = walked.pages;
            state.candidates.clear();
            state.phase = 1;
            let short = if walked.truncated {
                " (cap reached: set VICTORY_SCAN_MB higher)"
            } else {
                ""
            };
            format!(
                "scan 1/3: {} pages, {} MB{} in {} ms. Walk a little, then F9.",
                state.pages.len(),
                walked.bytes / (1024 * 1024),
                short,
                at.elapsed().as_millis()
            )
        }
        1 => {
            let at = std::time::Instant::now();
            let before = state().pages.clone();
            let walked = capture();
            let (changed, found) = compare(&before, &walked.pages);
            let kept = dedupe(found);
            let candidates = kept.len();
            let mut state = state();
            state.pages = walked.pages;
            state.candidates = kept;
            state.phase = 2;
            let short = if walked.truncated { " (cap)" } else { "" };
            format!(
                "scan 2/3: {} of {} pages moved{}; {} candidates in {} ms. Walk further, then F9.",
                changed,
                state.pages.len(),
                short,
                candidates,
                at.elapsed().as_millis()
            )
        }
        2 => {
            // A walk: the player's triple moves, most other moving values do
            // not move like a body on foot.
            let at = std::time::Instant::now();
            let before = state().candidates.clone();
            let (mut unreadable, mut still) = (0usize, 0usize);
            let mut survivors = Vec::new();
            let mut axes_of: std::collections::HashMap<usize, u8> = std::collections::HashMap::new();
            for candidate in &before {
                let Some(now) = read_triple(candidate.address) else {
                    unreadable += 1;
                    continue;
                };
                if looks_like_position(now) && moved_like_a_walker(candidate.value, now) {
                    let axes = (0..3)
                        .filter(|i| (now[*i] - candidate.value[*i]).abs() > 0.5)
                        .count() as u8;
                    survivors.push(Candidate {
                        address: candidate.address,
                        value: now,
                    });
                    axes_of.insert(candidate.address, axes);
                } else {
                    still += 1;
                }
            }
            let count = survivors.len();
            log(&format!(
                "walk: {count} moved, {still} stayed, {unreadable} unreadable"
            ));
            if count == 0 && !before.is_empty() {
                // Nothing moved: you did not walk far enough. That says
                // nothing about the list, so keep it and ask again.
                log("walk: no movement seen, list kept");
                return format!(
                    "scan: no movement seen ({} kept). Walk further, then F9.",
                    before.len()
                );
            }
            log_candidates("walk", &survivors);
            let mut state = state();
            for (at, axes) in axes_of {
                let slot = state.axes.entry(at).or_insert(0);
                *slot = (*slot).max(axes);
            }
            state.candidates = survivors.clone();
            state.walk_candidates = survivors;
            if count == 0 {
                state.phase = 4;
            } else if count == 1 {
                state.phase = 3;
            } else {
                // Narrow again from the other side: a world position holds
                // still when the player does, a timer does not.
                state.phase = 3;
            }
            drop(state);
            if count <= 1 {
                finish(count, at.elapsed().as_millis() as u64)
            } else {
                format!("scan: {count} moved. Stand still, then F9.")
            }
        }
        3 => {
            // Stand still: the survivors that do not change are positions.
            let at = std::time::Instant::now();
            let before = state().candidates.clone();
            let mut survivors = Vec::new();
            for candidate in &before {
                if let Some(now) = read_triple(candidate.address) {
                    if looks_like_position(now) && stayed_put(candidate.value, now) {
                        survivors.push(Candidate {
                            address: candidate.address,
                            value: now,
                        });
                    }
                }
            }
            let count = survivors.len();
            log(&format!("still: {count} held"));
            if count == 0 && !before.is_empty() {
                // Nothing held still while standing: those were clocks and
                // counters, not a body. Starting over beats looping on junk.
                log("still: nothing held, list discarded");
                reset();
                return "scan: nothing held still; that list was junk. F9 starts again (stand still)."
                    .to_owned();
            }
            log_candidates("still", &survivors);
            if let Some((best, copies)) = consensus_pick(&survivors) {
                crate::player::set_address(Some(best.address));
                crate::player::remember_address(best.address);
                // One dump a session: the struct does not change shape, and the
                // log should stay readable.
                if !DUMPED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                    for line in crate::player::dump_around() {
                        log(&line);
                    }
                    let hp = crate::player::field_f32(-0xf4);
                    log(&format!("hp: at -0xf4 = {hp:?}"));
                    // Then the entity that owns the matrix, which is where the
                    // health and model fields actually are.
                    let at = best.address;
                    std::thread::spawn(move || {
                        for line in crate::aim::owners_of(at) {
                            log(&line);
                        }
                    });
                }
                log(&format!(
                    "consensus: {copies} copies of {:#x} = {:.2}, {:.2}, {:.2}",
                    best.address, best.value[0], best.value[1], best.value[2]
                ));
                let mut state = state();
                state.candidates = survivors;
                state.phase = 2;
                drop(state);
                // Adopt it: until this line the scan could find the body and
                // still leave every teleport, hold and god-mode write with no
                // address to write to.
                crate::player::set_address(Some(best.address));
                crate::player::remember_address(best.address);
                return format!(
                    "scan: {copies} copies agree; using {:#x} ({:.1}, {:.1}, {:.1}).",
                    best.address, best.value[0], best.value[1], best.value[2]
                );
            }
            // Of a handful, only the ones that could be a place at all; of
            // those, the lowest, because the body's origin sits below the
            // camera that follows it. A triple that failed the test is never
            // picked just because its z happened to be small.
            let places = survivors.iter().filter(|c| worth_picking(c.value)).count();
            let axes: std::collections::HashMap<usize, u8> = state().axes.clone();
            let pick = (count > 1 && count <= 8)
                .then(|| {
                    survivors
                        .iter()
                        .filter(|candidate| worth_picking(candidate.value))
                        .filter(|candidate| axes.get(&candidate.address).copied().unwrap_or(0) >= 2)
                        .min_by(|a, b| a.value[2].total_cmp(&b.value[2]))
                        .copied()
                })
                .flatten();
            let mut state = state();
            state.candidates = survivors;
            state.phase = if count == 0 { 4 } else { 2 };
            drop(state);
            if count == 1 {
                finish(count, at.elapsed().as_millis() as u64)
            } else if count == 0 {
                "scan: none held still. F9 starts again (stand still).".to_owned()
            } else if let Some(best) = pick {
                crate::player::set_address(Some(best.address));
                crate::player::remember_address(best.address);
                log(&format!(
                    "picked {:#x} = {:.1}, {:.1}, {:.1} from {count}",
                    best.address, best.value[0], best.value[1], best.value[2]
                ));
                format!(
                    "scan: {count} held; using {:#x} ({:.1}, {:.1}, {:.1}).",
                    best.address, best.value[0], best.value[1], best.value[2]
                )
            } else {
                format!("scan: {count} held, {places} place-like. Walk again, then F9.")
            }
        }
        _ => {
            reset();
            "scan reset. F9 starts again (stand still).".to_owned()
        }
    }
}

/// Reports the survivors, and hands over the address when there is only one.
/// Writes the candidates a round left into `scan.log`, with their coordinates.
fn log_neighbourhood(tag: &str, at: usize) {
    let base = at.saturating_sub(16);
    let mut bytes = [0u8; 40];
    if !read(base, &mut bytes) {
        return;
    }
    let values: Vec<String> = bytes
        .chunks_exact(4)
        .map(|word| format!("{:.2}", f32::from_le_bytes(word.try_into().unwrap_or([0; 4]))))
        .collect();
    log(&format!("{tag} around {at:#x}: {}", values.join(", ")));
}

fn log_candidates(tag: &str, list: &[Candidate]) {
    for candidate in list.iter().take(16) {
        let note = if worth_picking(candidate.value) {
            ""
        } else {
            "  (not a place: rejected)"
        };
        log(&format!(
            "{tag} candidate {:#x} = {:.2}, {:.2}, {:.2}{note}",
            candidate.address, candidate.value[0], candidate.value[1], candidate.value[2]
        ));
        log_neighbourhood(tag, candidate.address);
    }
}

fn finish(count: usize, took_ms: u64) -> String {
    let candidates = state().candidates.clone();
    if candidates.is_empty() {
        return format!("scan done: no candidates after {took_ms} ms. F9 starts again.");
    }
    for candidate in candidates.iter().take(8) {
        log(&format!(
            "candidate {:#x} = {:.2}, {:.2}, {:.2}",
            candidate.address, candidate.value[0], candidate.value[1], candidate.value[2]
        ));
        tracing::info!(
            target: "scan",
            address = format_args!("{:#x}", candidate.address),
            x = candidate.value[0],
            y = candidate.value[1],
            z = candidate.value[2],
            "scan candidate"
        );
    }
    if candidates.len() == 1 {
        let only = candidates[0];
        if !worth_picking(only.value) {
            // One survivor that is not somewhere in the world is a false
            // positive, not a find: say so rather than teleport into it.
            log(&format!(
                "one left at {:#x} = {:.2}, {:.2}, {:.2}, not a place",
                only.address, only.value[0], only.value[1], only.value[2]
            ));
            return format!(
                "scan: one left at {:#x} but it is not a place. F9 starts again.",
                only.address
            );
        }
        crate::player::set_address(Some(only.address));
        crate::player::remember_address(only.address);
        return format!(
            "scan done: {:#x} = {:.1}, {:.1}, {:.1}. Set as the player position.",
            only.address, only.value[0], only.value[1], only.value[2]
        );
    }
    format!(
        "scan done: {count} candidates in {took_ms} ms. See the log, then VICTORY_PLAYER_ADDR."
    )
}

/// One walk of memory: the pages, how many bytes were read, and whether the
/// cap stopped it before the end of the address space.
struct Captured {
    pages: Vec<Page>,
    bytes: usize,
    truncated: bool,
}

/// Where to look: private, writable, committed memory, up to the cap.
#[cfg(windows)]
fn capture() -> Captured {
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_PRIVATE, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READWRITE, PAGE_EXECUTE_WRITECOPY,
        PAGE_GUARD, PAGE_NOACCESS, PAGE_READWRITE, PAGE_WRITECOPY, VirtualQuery,
    };
    let limit = cap();
    let mut pages = Vec::new();
    let mut buffer = vec![0u8; PAGE];
    let mut at = 0x1_0000usize;
    let mut bytes = 0usize;
    while at < 0x0000_7fff_ffff_ffff && bytes < limit {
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
                != 0;
        if wanted {
            let mut page = base;
            while page < base + len && bytes < limit {
                // The title frees and re-maps pages while this walks; a page
                // that goes away between the query and the read is a miss here
                // rather than an access violation inside the game.
                if read(page, &mut buffer) {
                    pages.push(Page {
                        base: page,
                        checksum: checksum(&buffer),
                    });
                }
                bytes += PAGE;
                page += PAGE;
                if bytes % YIELD_EVERY == 0 {
                    // The title runs on the same memory bus: hand it back.
                    std::thread::yield_now();
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
            }
        }
        at = base.saturating_add(len);
    }
    Captured {
        truncated: bytes >= limit,
        bytes,
        pages,
    }
}

#[cfg(not(windows))]
fn capture() -> Captured {
    Captured {
        pages: Vec::new(),
        bytes: 0,
        truncated: false,
    }
}

/// Which pages changed, and every position-shaped triple on them.
fn compare(before: &[Page], after: &[Page]) -> (usize, Vec<Candidate>) {
    let mut changed = 0;
    let mut found = Vec::new();
    // Looking every page up by scanning the whole list was quadratic over tens
    // of thousands of pages: most of the freeze.
    let mut now: std::collections::HashMap<usize, u64> = after.iter().map(|p| (p.base, p.checksum)).collect();
    for old in before {
        let Some(checksum) = now.remove(&old.base) else {
            continue;
        };
        if checksum == old.checksum {
            continue;
        }
        changed += 1;
        if found.len() >= MAX_CANDIDATES {
            break;
        }
        for candidate in triples_on(old.base) {
            if found.len() >= MAX_CANDIDATES {
                break;
            }
            found.push(candidate);
        }
    }
    (changed, found)
}

/// Every aligned offset on a page whose three floats could be a position.
fn triples_on(base: usize) -> Vec<Candidate> {
    let mut out = Vec::new();
    let mut bytes = vec![0u8; PAGE];
    if !read(base, &mut bytes) {
        return out;
    }
    let floats: Vec<f32> = bytes
        .chunks_exact(4)
        .map(|word| f32::from_le_bytes(word.try_into().unwrap_or([0; 4])))
        .collect();
    for (i, window) in floats.windows(3).enumerate() {
        let value = [window[0], window[1], window[2]];
        if !looks_like_position(value) {
            continue;
        }
        // A place in this title is a Vector4 whose last float is exactly 1:
        // a timer, a matrix row, a history buffer or a window shifted four
        // bytes into an array never carries that. This is the test that
        // separates the player from its copies.
        let carries_w = matches!(floats.get(i + 3), Some(w) if (*w - 1.0).abs() <= 1e-6);
        if !carries_w {
            continue;
        }
        out.push(Candidate {
            address: base + i * 4,
            value,
        });
    }
    out
}

/// Drops candidates that are the same triple seen from a neighbouring offset.
fn dedupe(mut candidates: Vec<Candidate>) -> Vec<Candidate> {
    candidates.sort_by_key(|c| c.address);
    let mut out: Vec<Candidate> = Vec::with_capacity(candidates.len());
    for candidate in candidates {
        let overlapping = out.last().is_some_and(|last| {
            candidate.address < last.address + 12 && candidate.value == last.value
        });
        if !overlapping {
            out.push(candidate);
        }
    }
    out
}

/// Whether three floats could be a world position at all.
/// Whether a triple could be a place in the world rather than a matrix row or
/// a scale. City coordinates are hundreds to thousands of units from the
/// origin; the junk that survives a walk and a standstill is not.
fn worth_picking(v: [f32; 3]) -> bool {
    v.iter().all(|f| f.is_finite())
        && v[0].abs() >= 200.0
        && v[1].abs() >= 200.0
        && (-100.0..=800.0).contains(&v[2])
}

/// Whether a triple did not change while the player stood still.
fn stayed_put(before: [f32; 3], after: [f32; 3]) -> bool {
    before
        .iter()
        .zip(after.iter())
        .all(|(a, b)| (a - b).abs() < 0.5)
}

fn looks_like_position(v: [f32; 3]) -> bool {
    // Both ground axes are far from the origin in a city, and neither is
    // small: a timer, a velocity, a matrix row or a window shifted one float
    // into an array always has a small first or second number.
    v.iter().all(|f| f.is_finite())
        && (200.0..=20_000.0).contains(&v[0].abs())
        && (200.0..=20_000.0).contains(&v[1].abs())
        && v[2].abs() <= 800.0
        // A position with three round numbers is a table, not a walker.
        && v.iter().any(|f| f.fract() != 0.0)
}

/// Whether the move between two readings is one a walking body makes.
fn moved_like_a_walker(before: [f32; 3], after: [f32; 3]) -> bool {
    let (dx, dy, dz) = (
        (after[0] - before[0]).abs(),
        (after[1] - before[1]).abs(),
        (after[2] - before[2]).abs(),
    );
    let step = (dx * dx + dy * dy).sqrt();
    // Moved horizontally, and like a person walking: not a shuffle, not a
    // teleport, and not a fall through the map.
    step > 0.2 && step < 100.0 && dz < Z_SLACK
}

fn read_triple(address: usize) -> Option<[f32; 3]> {
    let mut bytes = [0u8; 12];
    if !read(address, &mut bytes) {
        return None;
    }
    Some([
        f32::from_le_bytes(bytes[0..4].try_into().ok()?),
        f32::from_le_bytes(bytes[4..8].try_into().ok()?),
        f32::from_le_bytes(bytes[8..12].try_into().ok()?),
    ])
}

/// Reads our own memory without faulting.
///
/// A raw pointer read of a page the title frees between [`VirtualQuery`] and
/// the read is an access violation, which is the crash the scan caused. The
/// system call reports that as an error instead, so the walk can carry on.
#[cfg(windows)]
fn read(at: usize, out: &mut [u8]) -> bool {
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut got = 0usize;
    // SAFETY: a read of this process's own address space into a buffer we own;
    // a bad address is reported in the return value.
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

/// A 64-bit checksum of one page: enough to notice a change, cheap enough to run
/// over gigabytes.
fn checksum(bytes: &[u8]) -> u64 {
    let mut x = 0u64;
    let mut sum = 0u64;
    for (i, word) in bytes.chunks_exact(8).enumerate() {
        let value = u64::from_le_bytes(word.try_into().unwrap_or([0; 8]));
        x ^= value.rotate_left((i % 64) as u32);
        sum = sum.wrapping_add(value);
    }
    x ^ sum.wrapping_mul(0x9e37_79b9_7f4a_7c15)
}

/// The body is the position the title keeps in several places at once; a
/// coincidence appears once. Grouping the survivors by value finds it without
/// any more walking, and hands back every copy of it.
fn consensus_pick(list: &[Candidate]) -> Option<(Candidate, usize)> {
    let mut groups: std::collections::HashMap<[i64; 3], (usize, Candidate)> =
        std::collections::HashMap::new();
    for candidate in list {
        let key = [
            (candidate.value[0] * 2.0).round() as i64,
            (candidate.value[1] * 2.0).round() as i64,
            (candidate.value[2] * 2.0).round() as i64,
        ];
        let entry = groups.entry(key).or_insert((0, *candidate));
        entry.0 += 1;
    }
    let mut best: Option<(usize, Candidate)> = None;
    let mut second = 0usize;
    for (_, (count, candidate)) in groups {
        match best {
            Some((top, _)) if count <= top => second = second.max(count),
            _ => {
                second = best.map_or(0, |(top, _)| top);
                best = Some((count, candidate));
            }
        }
    }
    match best {
        Some((count, candidate)) if count >= 3 && count > second => Some((candidate, count)),
        _ => None,
    }
}

// ---------------------------------------------------------------- probe all

/// Every candidate is nudged three metres up and left alone for a few frames.
/// The title rewrites what it owns; a value that keeps our number is a dead
/// snapshot. The owned ones are the live state, and the player is among them.
struct CandidateProbe {
    list: Vec<Candidate>,
    owned: Vec<bool>,
    index: usize,
    wait: u8,
    written: [f32; 3],
    done: bool,
}

static PROBE_ALL: Mutex<Option<CandidateProbe>> = Mutex::new(None);
static PROBE_ALL_NOTE: Mutex<Option<String>> = Mutex::new(None);

/// Frames to leave a nudged value alone before asking whether it survived.
const OWN_WAIT: u8 = 4;
const OWN_LIFT: f32 = 3.0;
const PROBE_ALL_MAX: usize = 120;

/// Starts finding out which candidates the title itself maintains.
pub fn probe_start() -> String {
    let list: Vec<Candidate> = {
        let state = state();
        if state.walk_candidates.is_empty() {
            state.candidates.clone()
        } else {
            state.walk_candidates.clone()
        }
    };
    let list: Vec<Candidate> = list
        .into_iter()
        .filter(|candidate| worth_picking(candidate.value))
        .take(PROBE_ALL_MAX)
        .collect();
    if list.is_empty() {
        return "test all: no candidates yet; run F9 rounds first".to_owned();
    }
    let count = list.len();
    let owned = vec![false; count];
    *PROBE_ALL.lock().unwrap_or_else(|e| e.into_inner()) = Some(CandidateProbe {
        list,
        owned,
        index: 0,
        wait: 0,
        written: [0.0; 3],
        done: false,
    });
    *PROBE_ALL_NOTE.lock().unwrap_or_else(|e| e.into_inner()) = None;
    format!("testing {count}: which does the title keep rewriting?")
}

/// Where the pass has got to, for the panel.
pub fn probe_status() -> Option<String> {
    if let Some(note) = PROBE_ALL_NOTE.lock().unwrap_or_else(|e| e.into_inner()).clone() {
        return Some(note);
    }
    let guard = PROBE_ALL.lock().unwrap_or_else(|e| e.into_inner());
    let probe = guard.as_ref()?;
    Some(format!(
        "testing {}/{}",
        probe.index + 1,
        probe.list.len()
    ))
}

/// One frame of the pass; a no-op when nothing is being tested.
pub fn probe_tick() {
    let mut guard = PROBE_ALL.lock().unwrap_or_else(|e| e.into_inner());
    let Some(probe) = guard.as_mut() else { return };
    if probe.done {
        return;
    }
    if probe.index >= probe.list.len() {
        probe.done = true;
        let owned: Vec<Candidate> = probe
            .list
            .iter()
            .zip(probe.owned.iter())
            .filter(|(_, owned)| **owned)
            .map(|(candidate, _)| *candidate)
            .collect();
        for (candidate, is_owned) in probe.list.iter().zip(probe.owned.iter()) {
            log(&format!(
                "probe {:#x}: {}",
                candidate.address,
                if *is_owned { "owned by the title" } else { "dead snapshot" }
            ));
        }
        let note = match consensus_pick(&owned) {
            Some((best, copies)) => {
                crate::player::set_address(Some(best.address));
                crate::player::remember_address(best.address);
                log(&format!(
                    "probe: {copies} owned copies of {:#x} = {:.2}, {:.2}, {:.2}",
                    best.address, best.value[0], best.value[1], best.value[2]
                ));
                format!(
                    "tested all: {copies} owned copies agree on {:#x}; using it",
                    best.address
                )
            }
            None if !owned.is_empty() => {
                let best = owned[0];
                crate::player::set_address(Some(best.address));
                crate::player::remember_address(best.address);
                log(&format!("probe: owned {:#x}, no consensus", best.address));
                format!(
                    "tested all: 1+ owned, using {:#x} ({:.1}, {:.1}, {:.1})",
                    best.address, best.value[0], best.value[1], best.value[2]
                )
            }
            None => {
                log("probe: not one candidate is maintained by the title");
                "tested all: all snapshots; none is maintained by the title".to_owned()
            }
        };
        *PROBE_ALL_NOTE.lock().unwrap_or_else(|e| e.into_inner()) = Some(note);
        return;
    }
    let candidate = probe.list[probe.index];
    if probe.wait == 0 {
        probe.written = [
            candidate.value[0],
            candidate.value[1],
            candidate.value[2] + OWN_LIFT,
        ];
        crate::player::teleport_at(candidate.address, probe.written);
        probe.wait = 1;
        return;
    }
    if probe.wait <= OWN_WAIT {
        probe.wait += 1;
        return;
    }
    let owned = read_triple(candidate.address).is_some_and(|now| {
        (now[0] - probe.written[0]).abs() > 0.5
            || (now[1] - probe.written[1]).abs() > 0.5
            || (now[2] - probe.written[2]).abs() > 0.5
    });
    probe.owned[probe.index] = owned;
    // Put it back the way we found it before moving on.
    crate::player::teleport_at(candidate.address, candidate.value);
    probe.index += 1;
    probe.wait = 0;
}

// ---------------------------------------------------------------- health probe

/// How far either side of the player's position the probe looks: health lives
/// in the same object as the position.
const HEALTH_SPAN: usize = 0x8000;

/// The health float, once the probe has chosen one.
static HEALTH: AtomicUsize = AtomicUsize::new(0);

/// The value to hold it at while god mode is on, as `f32` bits.
static HEALTH_MAX: AtomicU32 = AtomicU32::new(0);

struct Probe {
    /// Addresses still in the running: `(address, highest seen, lowest seen)`.
    candidates: Vec<(usize, f32, f32)>,
    note: String,
}

static PROBE: OnceLock<Mutex<Probe>> = OnceLock::new();

fn probe() -> MutexGuard<'static, Probe> {
    PROBE
        .get_or_init(|| {
            Mutex::new(Probe {
                candidates: Vec::new(),
                note: "idle: stand at full health, press F10".to_owned(),
            })
        })
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

static HEALTH_BUSY: AtomicBool = AtomicBool::new(false);

/// The chosen health address, if the probe has one.
pub fn health_address() -> Option<usize> {
    let at = HEALTH.load(Ordering::Relaxed);
    (at != 0).then_some(at)
}

/// The full value the probe saw before damage.
fn health_max() -> Option<f32> {
    let bits = HEALTH_MAX.load(Ordering::Relaxed);
    (bits != 0).then(|| f32::from_bits(bits))
}

fn health_now() -> Option<f32> {
    let at = health_address()?;
    let mut bytes = [0u8; 4];
    read(at, &mut bytes).then(|| f32::from_le_bytes(bytes))
}

/// What the menu shows for the probe.
pub fn health_status() -> String {
    match (health_address(), health_max()) {
        (Some(at), Some(max)) => match health_now() {
            Some(now) => format!("{now:.0} of {max:.0} at {at:#x}"),
            None => format!("unreadable at {at:#x}"),
        },
        _ => probe().note.clone(),
    }
}

/// One press of F10: note the values near the player, then keep the ones that
/// fall when they take damage. Runs off the present thread, like F9.
pub fn health_step() -> String {
    if HEALTH_BUSY.swap(true, Ordering::SeqCst) {
        return "health probe: still reading".to_owned();
    }
    std::thread::spawn(|| {
        log("health: press starting");
        let line = health_advance();
        {
            let mut probe = probe();
            probe.note = line.clone();
        }
        HEALTH_BUSY.store(false, Ordering::SeqCst);
        log(&line);
        tracing::info!(target: "scan", "{line}");
    });
    "health probe: reading the window around the player…".to_owned()
}

fn health_advance() -> String {
    let Some(anchor) = crate::player::address() else {
        return "health probe: locate the player first (F9)".to_owned();
    };
    let start = anchor.saturating_sub(HEALTH_SPAN);
    let len = HEALTH_SPAN * 2;
    let mut live: Vec<(usize, f32)> = Vec::new();
    let mut whole = vec![0u8; len];
    if read(start, &mut whole) {
        health_floats(start, &whole, &mut live);
    } else {
        // One unreadable page must not cost the whole window.
        let mut piece = vec![0u8; 4096];
        let mut offset = 0;
        while offset < len {
            if read(start + offset, &mut piece) {
                health_floats(start + offset, &piece, &mut live);
            }
            offset += 4096;
        }
    }
    let mut probe = probe();
    if probe.candidates.is_empty() {
        let count = live.len();
        probe.candidates = live.into_iter().map(|(at, v)| (at, v, v)).collect();
        return format!("health probe 1/3: {count} values near the player. Take damage, then F10.");
    }
    let before = std::mem::take(&mut probe.candidates);
    let mut survivors = Vec::new();
    for (at, high, low) in before {
        if let Some((_, now)) = live.iter().find(|(address, _)| *address == at) {
            let high = high.max(*now);
            let low = low.min(*now);
            // A real hit takes a visible bite out of health; drift does not.
            if low < high - (high * 0.05).max(2.0) {
                survivors.push((at, high, low));
            }
        }
    }
    if survivors.is_empty() {
        return "health probe: nothing fell. Take real damage, then F10.".to_owned();
    }
    let best = *survivors
        .iter()
        .max_by(|a, b| (a.1 - a.2).total_cmp(&(b.1 - b.2)))
        .unwrap_or(&survivors[0]);
    HEALTH.store(best.0, Ordering::Relaxed);
    HEALTH_MAX.store(best.1.to_bits(), Ordering::Relaxed);
    let count = survivors.len();
    probe.candidates = survivors;
    if count == 1 {
        format!(
            "health probe: {:.0} at {:#x}. God mode can hold it there.",
            best.1, best.0
        )
    } else {
        format!(
            "health probe: {count} fell; using the biggest drop ({:.0} at {:#x}). More damage + F10 narrows.",
            best.1, best.0
        )
    }
}

/// Every plausible health value in a block: finite, positive, not a huge number.
fn health_floats(base: usize, bytes: &[u8], out: &mut Vec<(usize, f32)>) {
    for (i, word) in bytes.chunks_exact(4).enumerate() {
        let value = f32::from_le_bytes(word.try_into().unwrap_or([0; 4]));
        if value.is_finite() && (1.0..=100_000.0).contains(&value) {
            out.push((base + i * 4, value));
        }
    }
}

/// `VICTORY_GOD_TEST=1`: four falls of the same height, sampled every 50 ms
/// from the moment of the lift, so a field that recovers is told from one that
/// does not. The first fall finds the field; then god off, god on, god off.
/// The pin goes through the menu's own toggle, so the feature is what is tested.
pub fn god_test() {
    static STARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if std::env::var_os("VICTORY_GOD_TEST").is_none() || STARTED.swap(true, Ordering::Relaxed) {
        return;
    }
    std::thread::spawn(|| {
        use std::time::{Duration, Instant};
        let nap = |ms: u64| std::thread::sleep(Duration::from_millis(ms));
        let mut found = false;
        for _ in 0..240 {
            if crate::player::address().is_some() {
                found = true;
                break;
            }
            nap(500);
        }
        if !found {
            log("god test: no player address, gave up");
            return;
        }
        nap(2000);
        let value = |off: isize| -> Option<f32> {
            let base = crate::player::address()?;
            let at = base.wrapping_add_signed(off);
            let mut b = [0u8; 4];
            read(at, &mut b).then(|| f32::from_le_bytes(b))
        };
        // Lowest and last value across a fall, read while it happens.
        let fall = |off: isize, ms: u64| -> (f32, f32, f32) {
            let began = Instant::now();
            let mut low = f32::MAX;
            let mut high = f32::MIN;
            let mut last = 0.0f32;
            while began.elapsed() < Duration::from_millis(ms) {
                if let Some(v) = value(off).filter(|v| v.is_finite()) {
                    low = low.min(v);
                    high = high.max(v);
                    last = v;
                }
                nap(50);
            }
            (low, last, high)
        };
        let window = |base: usize| -> Vec<(isize, f32)> {
            let mut out = Vec::new();
            let mut bytes = vec![0u8; 0x1800];
            if !read(base.saturating_sub(0x800), &mut bytes) {
                return out;
            }
            for (i, word) in bytes.chunks_exact(4).enumerate() {
                let v = f32::from_le_bytes(word.try_into().unwrap_or([0; 4]));
                if v.is_finite() && (20.0..=2000.0).contains(&v) {
                    out.push((i as isize * 4 - 0x800, v));
                }
            }
            out
        };
        let base = crate::player::address().unwrap_or(0);
        let before = window(base);
        log(&format!("god test: {} values between 20 and 2000 around the body", before.len()));
        // The same lift fly uses, four times over: each fall is the same height.
        crate::player::lift(60.0);
        nap(8000);
        let after = window(crate::player::address().unwrap_or(base));
        let mut fell: Vec<(isize, f32, f32)> = Vec::new();
        for (off, was) in &before {
            if let Some((_, now)) = after.iter().find(|(o, _)| o == off) {
                if *now < was * 0.97 && was - now > 3.0 {
                    fell.push((*off, *was, *now));
                }
            }
        }
        log(&format!("god test: the finding fall took something out of {} values", fell.len()));
        let Some(best) = fell.iter().max_by(|a, b| (a.1 - a.2).total_cmp(&(b.1 - b.2))).cloned() else {
            log("god test: the fall changed nothing, no field to test");
            return;
        };
        let (off, full, hurt) = best;
        log(&format!("god test: testing body{off:+#x}: full {full:.1}, after a fall {hurt:.1}"));
        // Every phase starts from full, so each fall is the same fall.
        let restore = |v: f32| {
            if let Some(base) = crate::player::address() {
                let at = base.wrapping_add_signed(off);
                if crate::player::is_writable(at, 4) {
                    // SAFETY: the field under test, four writable bytes.
                    unsafe { std::ptr::write_unaligned(at as *mut f32, v) };
                }
            }
        };
        let god = |on: bool| crate::menu::global().set_toggle("player.god", on);
        god(false);
        restore(full);
        nap(1200);
        crate::player::lift(60.0);
        let (low_off1, last_off1, _) = fall(off, 9000);
        log(&format!("god test: OFF  fall 1: full {full:.1}, lowest {low_off1:.1}, settled {last_off1:.1}"));
        god(true);
        restore(full);
        nap(1200);
        crate::player::lift(60.0);
        let (low_on, last_on, _) = fall(off, 9000);
        log(&format!("god test: ON   fall 2: full {full:.1}, lowest {low_on:.1}, settled {last_on:.1}"));
        god(false);
        restore(full);
        nap(1200);
        crate::player::lift(60.0);
        let (low_off2, last_off2, _) = fall(off, 9000);
        log(&format!("god test: OFF  fall 3: full {full:.1}, lowest {low_off2:.1}, settled {last_off2:.1}"));
        if low_off1 < full - 1.0 && low_on > full - 1.0 && low_off2 < full - 1.0 {
            set_found_health(off, full);
            log(&format!(
                "god test: PROVED health at body{off:+#x}: {full:.1} -> {low_off1:.1} off, {low_on:.1} on, {low_off2:.1} off. God mode can hold it."
            ));
        } else {
            log(&format!(
                "god test: not health: off {low_off1:.1}, on {low_on:.1}, off again {low_off2:.1} against full {full:.1}"
            ));
        }
    });
}

/// Holds the chosen health at its full value while god mode is on.
/// The title image's base in this process, so a root can be printed as an image
/// offset: an offset survives a restart, an address does not.
static IMAGE_BASE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Records the image base for the chain walk.
pub fn set_image_base(base: usize) {
    IMAGE_BASE.store(base, std::sync::atomic::Ordering::Relaxed);
}

/// The image base recorded by the run, or 0.
pub fn image_base() -> usize {
    IMAGE_BASE.load(std::sync::atomic::Ordering::Relaxed)
}

/// The trainer's foundation: a static pointer chain from the module to the
/// player's position. One pass builds a reverse index of every 8-byte pointer in
/// memory; then every copy of the position is walked upwards until a holder sits
/// in the module's own range. That is the tree a trainer needs, and it needs no
/// symbol and no guessed function address.
///
/// `chain: root 0x7fffef5f1234 (+0x18) -> 0x91edb000 (+0x40) -> pos 0x91edb0a0
/// (+0xc0) (2033.1, 5673.9, -3.3)`
pub fn chain_scan() -> Vec<String> {
    use std::collections::HashMap;
    use windows_sys::Win32::System::Memory::{
        MEMORY_BASIC_INFORMATION, MEM_COMMIT, PAGE_GUARD, PAGE_NOACCESS, VirtualQuery,
    };
    const CHUNK: usize = 4 << 20;
    const CAP: usize = 30 << 30;
    const MAX_POINTERS: usize = 160_000_000;
    let mut out = Vec::new();
    let Some(pos) = crate::player::location() else {
        return vec!["chain: no player position yet (F9 first)".to_owned()];
    };
    // Exact bytes miss: the player drifts between the read and the pass, so the
    // match below has three metres of slack.
    let mut buf = vec![0u8; CHUNK];
    // (pointer value, where it is held), sorted after the pass: a hash map of
    // twelve million entries costs more than the scan it serves.
    let mut back: Vec<(usize, usize)> = Vec::with_capacity(1 << 22);
    let mut copies: Vec<usize> = Vec::new();
    let mut at = 0x1_0000usize;
    let mut bytes = 0usize;
    while at < 0x0000_7fff_ffff_ffff && bytes < CAP && back.len() < MAX_POINTERS {
        let mut info = MEMORY_BASIC_INFORMATION::default();
        // SAFETY: a plain query; `info` is local and sized as passed.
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
        let region = info.BaseAddress as usize;
        let len = info.RegionSize;
        if len == 0 {
            break;
        }
        let readable = info.State == MEM_COMMIT && info.Protect & (PAGE_NOACCESS | PAGE_GUARD) == 0;
        if readable {
            let mut page = region;
            while page < region + len && bytes < CAP {
                let take = CHUNK.min(region + len - page);
                if take >= 8 && crate::player::read_raw(page, &mut buf[..take]) {
                    bytes += take;
                    let mut k = 0usize;
                    while k + 8 <= take {
                        let v = u64::from_le_bytes(buf[k..k + 8].try_into().unwrap_or([0; 8])) as usize;
                        // A pointer into this process's own memory: heap, stacks,
                        // modules. Anything else is data that happens to look big.
                        if v > 0x1_0000 && v < 0x0000_7fff_ffff_ffff && (v & 7) == 0 {
                            back.push((v, page + k));
                        }
                        k += 8;
                    }
                    // Copies of the position itself, on a 4-byte boundary.
                    let mut j = 0usize;
                    while j + 12 <= take {
                        let a = f32::from_le_bytes(buf[j..j + 4].try_into().unwrap_or([0; 4]));
                        let b = f32::from_le_bytes(buf[j + 4..j + 8].try_into().unwrap_or([0; 4]));
                        let c = f32::from_le_bytes(buf[j + 8..j + 12].try_into().unwrap_or([0; 4]));
                        if (a - pos[0]).abs() < 3.0
                            && (b - pos[1]).abs() < 3.0
                            && (c - pos[2]).abs() < 3.0
                            && !copies.contains(&(page + j))
                        {
                            copies.push(page + j);
                            if copies.len() > 24 {
                                copies.remove(0);
                            }
                        }
                        j += 4;
                    }
                } else {
                    bytes += take;
                }
                page += take;
            }
        }
        at = region + len;
    }
    back.sort_unstable();
    out.push(format!(
        "chain: {} pointers indexed, {} copies of the position, {} MB read",
        back.len(),
        copies.len(),
        bytes / (1 << 20)
    ));
    // Walk every copy upwards. A pointer points at an object, and the position
    // sits inside that object at an offset, so a holder is any pointer within
    // 0x400 bytes below the address we are standing on.
    const SPAN: usize = 0x400;
    let find_holder = |target: usize| -> Option<(usize, usize)> {
        let lo = back.partition_point(|e| e.0 < target.saturating_sub(SPAN));
        let hi = back.partition_point(|e| e.0 <= target);
        back[lo..hi]
            .iter()
            .map(|&(v, holder)| (holder, target - v))
            .min_by_key(|&(_, off)| off)
    };
    for &copy in copies.iter().rev().take(6) {
        let mut here = copy;
        let mut path: Vec<String> = Vec::new();
        let mut seen: Vec<usize> = Vec::new();
        let mut root = 0usize;
        let mut depth = 0;
        while depth < 16 {
            let Some((holder, off)) = find_holder(here) else { break };
            path.push(format!("0x{holder:x}+0x{off:x}"));
            // A parent link points at itself; without this the walk spins.
            if seen.contains(&holder) {
                path.push("(cycle)".to_owned());
                break;
            }
            seen.push(holder);
            depth += 1;
            if holder >= 0x0000_7ff0_0000_0000 {
                root = holder;
                break;
            }
            here = holder;
        }
        if root != 0 {
            let base = image_base();
            let named = if base != 0 && root >= base && root - base < 0x2000_0000 {
                format!("image+0x{:x}", root - base)
            } else {
                format!("0x{root:x}")
            };
            out.push(format!(
                "chain: STATIC ROOT {named} -> {} -> pos 0x{copy:x} ({:.1}, {:.1}, {:.1})",
                path.iter().rev().cloned().collect::<Vec<_>>().join(" -> "),
                pos[0], pos[1], pos[2]
            ));
        } else {
            out.push(format!(
                "chain: pos 0x{copy:x} has no static root ({} hops: {})",
                path.len(),
                path.iter().rev().cloned().collect::<Vec<_>>().join(" -> ")
            ));
        }
    }
    out
}

/// Finds peds by shape instead of by code: a world-position triple with a
/// small positive float near it. Heavy, so it runs once, in the background, and
/// stops at four matches or four gigabytes read.
pub fn shape_scan() {
    use windows_sys::Win32::System::Memory::{
        MEMORY_BASIC_INFORMATION, MEM_COMMIT, PAGE_GUARD, PAGE_NOACCESS, VirtualQuery,
    };
    const CHUNK: usize = 1 << 20;
    const CAP: usize = 4 << 30;
    let mut buf = vec![0u8; CHUNK];
    let mut at = 0x1_0000usize;
    let mut found = 0usize;
    let mut bytes = 0usize;
    while at < 0x0000_7fff_ffff_ffff && found < 4 && bytes < CAP {
        let mut info = MEMORY_BASIC_INFORMATION::default();
        // SAFETY: a plain query; `info` is a local of the size passed.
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
        let region = info.BaseAddress as usize;
        let len = info.RegionSize;
        if len == 0 {
            break;
        }
        let readable = info.State == MEM_COMMIT && info.Protect & (PAGE_NOACCESS | PAGE_GUARD) == 0;
        if readable {
            let mut page = region;
            while page < region + len && found < 4 && bytes < CAP {
                let take = CHUNK.min(region + len - page);
                if take >= 16 && crate::player::read_raw(page, &mut buf[..take]) {
                    bytes += take;
                    let mut i = 0usize;
                    while i + 16 <= take {
                        let a = f32::from_le_bytes(buf[i..i + 4].try_into().unwrap_or([0; 4]));
                        let b = f32::from_le_bytes(buf[i + 4..i + 8].try_into().unwrap_or([0; 4]));
                        let c = f32::from_le_bytes(buf[i + 8..i + 12].try_into().unwrap_or([0; 4]));
                        if looks_like_position([a, b, c]) {
                            let mut near = None;
                            for off in (-0x40i32..0x40).step_by(4) {
                                let q = i as i32 + off;
                                if q < 0 || (q as usize) + 4 > take || q as usize == i {
                                    continue;
                                }
                                let v = f32::from_le_bytes(
                                    buf[q as usize..q as usize + 4].try_into().unwrap_or([0; 4]),
                                );
                                if v.is_finite() && v > 1.0 && v <= 500.0 {
                                    near = Some((off, v));
                                    break;
                                }
                            }
                            if let Some((off, v)) = near {
                                found += 1;
                                log(&format!(
                                    "shape: pos at 0x{:x} ({a:.1}, {b:.1}, {c:.1}) small float {:+#x}={v:.1}",
                                    page + i, off
                                ));
                                for line in crate::player::dump_at(page + i) {
                                    log(&format!("shape: {line}"));
                                }
                                if found >= 4 {
                                    break;
                                }
                            }
                        }
                        i += 4;
                    }
                } else {
                    bytes += take;
                }
                page += take;
            }
        }
        at = region + len;
    }
    log(&format!("shape: finished with {found} matches after {bytes} bytes"));
}

/// `VICTORY_HEALTH_OFF=38` pins the float at position+0x38 every frame.
fn health_offset() -> Option<isize> {
    let raw = std::env::var("VICTORY_HEALTH_OFF").ok()?;
    let text = raw.trim();
    let negative = text.starts_with('-');
    let digits = text.trim_start_matches(['-', '+']).trim_start_matches("0x");
    let v = isize::from_str_radix(digits, 16).ok()?;
    let v = if negative { -v } else { v };
    (v.abs() < 0x1000 && v != 0).then_some(v)
}

/// Whether the one structural dump has been taken this session.
static DUMPED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The field the damage test found is health: its offset from the body and the
/// value it holds at full. `NONE` until a test proves one.
static GOD_OFF: AtomicUsize = AtomicUsize::new(usize::MAX);
static GOD_FULL: AtomicU32 = AtomicU32::new(0);

/// The proven health field, `(offset from the body, full value)`.
pub fn found_health() -> Option<(isize, f32)> {
    let off = GOD_OFF.load(Ordering::Relaxed);
    if off == usize::MAX {
        return None;
    }
    Some((off as isize, f32::from_bits(GOD_FULL.load(Ordering::Relaxed))))
}

/// Records a field the damage test proved is health.
pub fn set_found_health(off: isize, full: f32) {
    GOD_FULL.store(full.to_bits(), Ordering::Relaxed);
    GOD_OFF.store(off as usize, Ordering::Relaxed);
}

pub fn god_tick(on: bool) {
    if !on {
        return;
    }
    // A field the damage test proved: pinned each tick from the body, so it
    // follows a body that is re-created.
    if let Some((off, full)) = found_health() {
        if let Some(base) = crate::player::address() {
            let at = base.wrapping_add_signed(off);
            if crate::player::is_writable(at, 4) {
                // SAFETY: the proven field, four writable bytes.
                unsafe { std::ptr::write_unaligned(at as *mut f32, full) };
            }
        }
        return;
    }
    // A field found in the dump: pin it by its offset from the position, which
    // needs no second scan and works on any body the address points at.
    if let Some(off) = health_offset() {
        if let Some(at) = crate::player::address() {
            let field = at.wrapping_add_signed(off);
            if crate::player::is_writable(field, 4) {
                let max = std::env::var("VICTORY_HEALTH_MAX")
                    .ok()
                    .and_then(|v| v.trim().parse::<f32>().ok())
                    .unwrap_or(200.0);
                // SAFETY: four writable bytes at a field of the body's own struct.
                unsafe { std::ptr::write_unaligned(field as *mut f32, max) }
            }
        }
        return;
    }
    let (Some(at), Some(max)) = (health_address(), health_max()) else {
        return;
    };
    if !crate::player::is_writable(at, 4) {
        return;
    }
    // SAFETY: four writable bytes at an address the probe chose.
    unsafe { std::ptr::write_unaligned(at as *mut f32, max) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_world_position_is_recognised_and_a_table_is_not() {
        assert!(looks_like_position([1234.5, -876.25, 31.5]));
        assert!(!looks_like_position([1.0, 2.0, 3.0]), "all round: a table");
        assert!(!looks_like_position([f32::NAN, 1.0, 2.0]));
        assert!(!looks_like_position([1e9, 0.0, 0.5]));
        assert!(!looks_like_position([10.5, 10.5, 5000.0]), "z out of range");
    }

    #[test]
    fn a_step_is_a_step_and_a_teleport_is_not() {
        assert!(moved_like_a_walker([100.0, 100.0, 5.0], [100.6, 100.8, 5.0]));
        assert!(!moved_like_a_walker([100.0, 100.0, 5.0], [100.0, 100.0, 5.0]), "no move");
        assert!(!moved_like_a_walker([0.0, 0.0, 5.0], [900.0, 0.0, 5.0]), "teleport");
        assert!(!moved_like_a_walker([0.0, 0.0, 5.0], [1.0, 0.0, 900.0]), "fell through the map");
    }

    #[test]
    fn the_checksum_changes_when_a_byte_does() {
        let mut page = vec![0u8; 4096];
        let before = checksum(&page);
        assert_eq!(before, checksum(&page), "stable for the same bytes");
        page[4095] = 1;
        assert_ne!(before, checksum(&page));
        let other = vec![0u8; 4096];
        assert_eq!(before, checksum(&other));
    }

    #[test]
    fn the_same_triple_from_two_offsets_is_one_candidate() {
        let triple = [12.5f32, 34.25, 5.5];
        let candidates = vec![
            Candidate { address: 0x1000, value: triple },
            Candidate { address: 0x1004, value: triple },
            Candidate { address: 0x2000, value: [1.5, 2.5, 3.5] },
        ];
        let kept = dedupe(candidates);
        assert_eq!(kept.len(), 2);
        assert_eq!(kept[0].address, 0x1000);
    }

    #[test]
    fn the_status_counts_the_presses() {
        reset();
        assert!(status().contains("F9 starts"));
    }
}

/// Whether a snapshot is still being read, so a timer can skip its turn
/// instead of stacking reads that all return "still reading".
pub fn busy() -> bool {
    BUSY.load(std::sync::atomic::Ordering::SeqCst)
}

/// Writes a line to `scan.log` from outside this crate (the auto-scan timer).
pub fn note(line: &str) {
    log(line);
}
