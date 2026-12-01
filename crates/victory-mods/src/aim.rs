//! A read-only hunt for the model table.
//!
//! The ids the title swaps models by are data, not code: `player_story000_00`
//! is `0xE472B687`, `cs_lucia` `0x95F1E309`, `cs_mandy` `0xD7C0CDFF`,
//! `cs_monalisa` `0x9CB9BCC6`. The first run showed they do not sit in an array
//! of `[id][pointer]` records; the bytes around them are other hashes and small
//! counters. Read as 32-bit words, the shape is a 12-byte record
//! `{hash, index, value}` with the hash column ascending and the index column
//! stepping by one — a sorted archetype table. This finds those tables, works
//! out the column order from the data, and logs every entry in them.
//!
//! Nothing here writes: it reads, logs, and stops.

use std::sync::atomic::{AtomicBool, Ordering};

/// `player_story000_00`, the story player's archetype.
const PLAYER: u32 = 0xE472_B687;

/// Cutscene peds that should sit in the same table as the player's id.
const OTHERS: [(u32, &str); 3] = [
    (0x95F1_E309, "cs_lucia"),
    (0xD7C0_CDFF, "cs_mandy"),
    (0x9CB9_BCC6, "cs_monalisa"),
];

/// How many records of one table to log.
const MAX_ARRAY: usize = 4096;

/// How many neighbourhoods to dump when no array is recognised.
const MAX_WINDOWS: usize = 32;

/// How many arrays to decode in one run.
const MAX_ARRAYS: usize = 6;

static STARTED: AtomicBool = AtomicBool::new(false);

/// Runs once, a little after the title is up, off the frame thread.
pub fn auto() {
    static AT: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let at = AT.get_or_init(std::time::Instant::now);
    if at.elapsed() < std::time::Duration::from_secs(25) {
        return;
    }
    if STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(|| {
        let line = hunt();
        crate::scan::log(&line);
    });
}

fn other_name(word: u32) -> Option<&'static str> {
    OTHERS.iter().find(|(h, _)| *h == word).map(|(_, n)| *n)
}

fn known(word: u32) -> Option<&'static str> {
    if word == PLAYER {
        Some("player_story000_00")
    } else {
        other_name(word)
    }
}

/// A hit: where the id sits and which id it is.
struct Hit {
    at: usize,
    word: u32,
}

/// One sorted table: where it starts, how its records are cut up, how many.
#[cfg(windows)]
struct Found {
    base: usize,
    stride: usize,
    hash_off: usize,
    idx_off: usize,
    val_off: usize,
    count: usize,
}

#[cfg(windows)]
fn hunt() -> String {
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_GUARD, PAGE_NOACCESS, VirtualQuery,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetCurrentProcessId};

    fn read(at: usize, out: &mut [u8]) -> bool {
        let mut got = 0usize;
        // SAFETY: a read into our own buffer; a page freed mid-walk is a miss.
        let ok = unsafe {
            ReadProcessMemory(
                GetCurrentProcess(),
                at as *const _,
                out.as_mut_ptr() as *mut _,
                out.len(),
                &mut got,
            )
        };
        ok != 0 && got == out.len()
    }

    let pid = unsafe { GetCurrentProcessId() };
    crate::scan::log(&format!("aim: hunting model ids in process {pid}"));

    // The title's own image, so a hit can be reported as a static RVA.
    let image = crate::scan::image_range();

    const CHUNK: usize = 4 << 20;
    const CAP: usize = 6 << 30;
    let mut buffer = vec![0u8; CHUNK];
    let mut hits: Vec<Hit> = Vec::new();
    let mut bytes = 0usize;
    let mut at = 0x1_0000usize;
    'walk: while at < 0x0000_7fff_ffff_ffff && bytes < CAP {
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
        let base = info.BaseAddress as usize;
        let len = info.RegionSize;
        if len == 0 {
            break;
        }
        let readable = info.State == MEM_COMMIT && info.Protect & (PAGE_NOACCESS | PAGE_GUARD) == 0;
        if readable {
            let mut page = base;
            while page < base + len && bytes < CAP {
                let take = CHUNK.min(base + len - page);
                if take >= 4 && read(page, &mut buffer[..take]) {
                    // SAFETY: the buffer is live and the cast only re-reads its bytes.
                    let (_, words, _) = unsafe { buffer[..take].align_to::<u32>() };
                    for (i, &w) in words.iter().enumerate() {
                        if w == PLAYER || other_name(w).is_some() {
                            hits.push(Hit { at: page + i * 4, word: w });
                            if hits.len() >= 400 {
                                break 'walk;
                            }
                        }
                    }
                }
                bytes += take;
                page += take;
                if bytes % (256 << 20) < CHUNK {
                    // The title shares the memory bus.
                    std::thread::yield_now();
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
            }
        }
        at = base.saturating_add(len);
    }

    let where_at = |a: usize| match image {
        Some((lo, hi)) if a >= lo && a < hi => format!("title +0x{:X}", a - lo),
        _ => "heap".to_owned(),
    };

    let mut out = format!(
        "aim: scanned {:.1} GB, {} model-id hits",
        bytes as f64 / (1u64 << 30) as f64,
        hits.len()
    );
    let mut players: Vec<&Hit> = hits.iter().filter(|h| h.word == PLAYER).collect();
    players.sort_by_key(|h| h.at);
    out.push_str(&format!(", {} of them the player's", players.len()));

    // Every hit is a possible entry of a sorted table: decode the ones that are.
    let mut arrays: Vec<usize> = Vec::new();
    let mut traced = 0usize;
    let mut missed = 0;
    for h in hits.iter() {
        if arrays.len() >= MAX_ARRAYS {
            break;
        }
        let Some(f) = find_array(&read, h.at, h.word) else {
            missed += 1;
            continue;
        };
        if arrays.iter().any(|b| b.abs_diff(f.base) < f.stride) {
            continue;
        }
        arrays.push(f.base);
        out.push_str(&format!(
            "\naim: array 0x{:X} ({}): {} entries, stride 0x{:X}, hash +0x{:X}, index +0x{:X}, value +0x{:X}",
            f.base,
            where_at(f.base),
            f.count,
            f.stride,
            f.hash_off,
            f.idx_off,
            f.val_off
        ));
        dump_array(&read, &f, &where_at, &mut out);
        if traced == 0 {
            traced += 1;
            let lines = trace_table(&read, f.base, image);
            out.push_str(&lines);
            let owners = find_owners(&read, f.base, f.count * f.stride + 0x1000);
            out.push_str(&owners);
        }
    }
    out.push_str(&format!(
        "\naim: {} arrays decoded, {missed} hits were not table entries",
        arrays.len()
    ));

    if arrays.is_empty() {
        windows(&read, &hits, &where_at, &mut out);
    }

    for p in players.iter().take(8) {
        out.push_str(&format!("\naim: player id at 0x{:X} ({})", p.at, where_at(p.at)));
    }
    out
}

#[cfg(windows)]
fn rd_u32(read: &dyn Fn(usize, &mut [u8]) -> bool, at: usize) -> Option<u32> {
    let mut b = [0u8; 4];
    if !read(at, &mut b) {
        return None;
    }
    Some(u32::from_le_bytes(b))
}

/// Reads the table a hit belongs to: a stride and column order such that the
/// index column steps by one and the hash column ascends, both ways.
#[cfg(windows)]
fn find_array(read: &dyn Fn(usize, &mut [u8]) -> bool, hit_at: usize, id: u32) -> Option<Found> {
    if rd_u32(read, hit_at) != Some(id) {
        return None;
    }
    for stride in [12usize, 16, 20, 24, 8] {
        for hash_off in (0..stride).step_by(4) {
            let Some(base0) = hit_at.checked_sub(hash_off) else {
                continue;
            };
            for idx_off in (0..stride).step_by(4) {
                if idx_off == hash_off {
                    continue;
                }
                // Four records is not a table; three in a row with the index
                // stepping by one is.
                let mut ok = true;
                let mut prev = match rd_u32(read, base0 + idx_off) {
                    Some(v) => v,
                    None => continue,
                };
                for k in 1..4 {
                    match rd_u32(read, base0 + k * stride + idx_off) {
                        Some(v) if v == prev.wrapping_add(1) => prev = v,
                        _ => {
                            ok = false;
                            break;
                        }
                    }
                }
                if !ok {
                    continue;
                }
                let val_off = (0..stride)
                    .step_by(4)
                    .find(|o| *o != hash_off && *o != idx_off)
                    .unwrap_or(hash_off);
                // Bounds: the index keeps stepping and the hash keeps ascending.
                let mut up = 0usize;
                let mut last = id;
                loop {
                    let a = base0 + up * stride;
                    let Some(idx) = rd_u32(read, a + idx_off) else { break };
                    let Some(h) = rd_u32(read, a + hash_off) else { break };
                    let want = rd_u32(read, base0 + idx_off)
                        .map(|s| s.wrapping_add(up as u32))
                        .unwrap_or(idx);
                    if idx != want || (up > 0 && h <= last) {
                        break;
                    }
                    last = h;
                    up += 1;
                    if up >= MAX_ARRAY {
                        break;
                    }
                }
                let mut down = 0usize;
                let mut first = id;
                loop {
                    let Some(a) = base0.checked_sub((down + 1) * stride) else { break };
                    let Some(idx) = rd_u32(read, a + idx_off) else { break };
                    let Some(h) = rd_u32(read, a + hash_off) else { break };
                    let want = rd_u32(read, base0 + idx_off)
                        .map(|s| s.wrapping_sub((down + 1) as u32))
                        .unwrap_or(idx);
                    if idx != want || h >= first {
                        break;
                    }
                    first = h;
                    down += 1;
                    if down >= MAX_ARRAY {
                        break;
                    }
                }
                if up < 4 {
                    continue;
                }
                return Some(Found {
                    base: base0 - down * stride,
                    stride,
                    hash_off,
                    idx_off,
                    val_off,
                    count: up + down,
                });
            }
        }
    }
    None
}

#[cfg(windows)]
/// Finds the static pointer that holds the table's base, then every
/// instruction that loads through it. The table itself is heap; the pointer to
/// it is not, so the reference sites are the functions that use it — the lookup
/// and whatever calls the lookup to spawn something. Read-only.
#[cfg(windows)]
fn trace_table(
    read: &dyn Fn(usize, &mut [u8]) -> bool,
    base: usize,
    image: Option<(usize, usize)>,
) -> String {
    let mut out = String::new();
    let Some((lo, hi)) = image else {
        return out;
    };
    const CHUNK: usize = 8 << 20;
    let mut buf = vec![0u8; CHUNK + 8];

    let mut globals: Vec<usize> = Vec::new();
    let mut at = lo;
    while at < hi && globals.len() < 4 {
        let take = CHUNK.min(hi - at);
        if read(at, &mut buf[..take]) {
            let mut k = 0;
            while k + 8 <= take {
                let q = u64::from_le_bytes(buf[k..k + 8].try_into().unwrap());
                if q as usize == base {
                    globals.push(at + k);
                    if globals.len() >= 4 {
                        break;
                    }
                }
                k += 8;
            }
        }
        at += take;
    }
    if globals.is_empty() {
        out.push_str("
aim: no image pointer holds the table base: it is passed in registers");
        return out;
    }
    for g in globals.iter() {
        out.push_str(&format!("
aim: table base 0x{base:X} is held at image 0x{g:X}"));
    }

    let mut refs: Vec<usize> = Vec::new();
    let mut at = lo;
    while at < hi && refs.len() < 8 {
        let take = CHUNK.min(hi - at);
        let want = (take + 8).min(hi - at);
        if read(at, &mut buf[..want]) {
            let mut i = 0;
            while i + 5 <= want {
                // A mod=00 rm=101 operand is a plain RIP-relative displacement.
                if buf[i] & 0xC7 == 0x05 {
                    let disp = i32::from_le_bytes(buf[i + 1..i + 5].try_into().unwrap()) as isize;
                    if globals.iter().any(|g| *g as isize == (at + i + 5) as isize + disp) {
                        refs.push(at + i - lo);
                        if refs.len() >= 8 {
                            break;
                        }
                    }
                }
                i += 1;
            }
        }
        at += take;
    }
    if refs.is_empty() {
        out.push_str("
aim: nothing in the image addresses that pointer");
    } else {
        out.push_str(&format!("
aim: {} instruction(s) address it:", refs.len()));
        for r in refs.iter() {
            out.push_str(&format!(" rva 0x{r:X}"));
        }
    }
    out
}

/// Finds what holds the table's base anywhere in memory. The image holds no
/// pointer to it (v53 proved that), so the owner is a heap object — the manager
/// that built the table. Its first qword is its vtable, which is in the image,
/// so the object can be named and its methods resolved.
#[cfg(windows)]
/// The structs that point at `target`, then the window around each: the entity
/// that owns a position matrix has health and a model in it, which the matrix
/// itself never does.
pub fn owners_of(target: usize) -> Vec<String> {
    let read = |at: usize, out: &mut [u8]| crate::player::read_raw(at, out);
    let text = find_owners(&read, target, 0x10);
    let mut out: Vec<String> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| format!("own: {}", l.trim()))
        .collect();
    let mut owners = Vec::new();
    for word in text.split(|c: char| !c.is_ascii_alphanumeric()) {
        if word.len() >= 6 && word.starts_with("0x") {
            if let Ok(v) = usize::from_str_radix(&word[2..], 16) {
                if v > 0x1_0000 && crate::player::is_writable(v, 8) {
                    owners.push(v);
                }
            }
        }
    }
    owners.sort_unstable();
    owners.dedup();
    for owner in owners.into_iter().take(2) {
        for line in crate::player::dump_at(owner) {
            out.push(format!("own: {line}"));
        }
    }
    out
}

fn find_owners(read: &dyn Fn(usize, &mut [u8]) -> bool, base: usize, span: usize) -> String {
    use windows_sys::Win32::System::Memory::{
        MEMORY_BASIC_INFORMATION, MEM_COMMIT, PAGE_GUARD, PAGE_NOACCESS, VirtualQuery,
    };
    const CHUNK: usize = 4 << 20;
    const CAP: usize = 6 << 30;
    let mut buf = vec![0u8; CHUNK];
    let mut hits: Vec<usize> = Vec::new();
    let mut bytes = 0usize;
    let mut at = 0x1_0000usize;
    while at < 0x0000_7fff_ffff_ffff && bytes < CAP && hits.len() < 6 {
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
            while page < region + len && bytes < CAP && hits.len() < 6 {
                let take = CHUNK.min(region + len - page);
                if take >= 8 && read(page, &mut buf[..take]) {
                    let mut k = 0;
                    while k + 8 <= take {
                        let q = u64::from_le_bytes(buf[k..k + 8].try_into().unwrap());
                        // Any pointer into the table, not just to its start: a
                        // container that precedes it, or a pointer to an entry.
                        let lo = base.saturating_sub(0x1_0000);
                        if (q as usize) >= lo && (q as usize) < base + span {
                            hits.push(page + k);
                            if hits.len() >= 6 {
                                break;
                            }
                        }
                        k += 8;
                    }
                    bytes += take;
                }
                page += take;
            }
        }
        at = region + len;
    }
    let mut out = String::new();
    if hits.is_empty() {
        out.push_str("
aim: nothing in memory points at the table base either");
        return out;
    }
    for h in hits {
        out.push_str(&format!("
aim: the table is pointed at from 0x{h:X}"));
        let start = h.saturating_sub(0x40);
        let mut window = [0u8; 0x60];
        if read(start, &mut window) {
            let mut words = String::new();
            for k in (0..0x60).step_by(8) {
                let q = u64::from_le_bytes(window[k..k + 8].try_into().unwrap());
                words.push_str(&format!(" {q:016X}"));
            }
            out.push_str(&format!("
    -0x40..+0x20:{words}"));
        }
    }
    out
}

fn dump_array(
    read: &dyn Fn(usize, &mut [u8]) -> bool,
    f: &Found,
    where_at: &dyn Fn(usize) -> String,
    out: &mut String,
) {
    let mut shown = 0usize;
    for k in 0..f.count.min(MAX_ARRAY) {
        let a = f.base + k * f.stride;
        let (Some(h), Some(idx), Some(val)) = (
            rd_u32(read, a + f.hash_off),
            rd_u32(read, a + f.idx_off),
            rd_u32(read, a + f.val_off),
        ) else {
            break;
        };
        remember(h, a, val);
        let tag = match known(h) {
            Some(n) => format!("  <- {n}"),
            None => String::new(),
        };
        out.push_str(&format!(
            "\naim: 0x{a:X} ({}) idx {idx}  0x{h:08X}  val 0x{val:X}{tag}",
            where_at(a)
        ));
        shown += 1;
    }
    if f.count > shown {
        out.push_str(&format!("\naim: ... {} more entries", f.count - shown));
    }
}

/// Dumps the bytes around a hit that is not part of any table.
#[cfg(windows)]
fn windows(
    read: &dyn Fn(usize, &mut [u8]) -> bool,
    hits: &[Hit],
    where_at: &dyn Fn(usize) -> String,
    out: &mut String,
) {
    let mut shown = 0;
    let mut derefed = 0;
    let mut seen: Vec<usize> = Vec::new();
    for h in hits.iter() {
        let at = h.at & !7usize;
        if seen.iter().any(|s| at.abs_diff(*s) < 0x40) {
            continue;
        }
        seen.push(at);
        if shown >= MAX_WINDOWS {
            break;
        }
        shown += 1;
        let tag = known(h.word).unwrap_or("?");
        out.push_str(&format!("\naim: --- 0x{:X} ({}) {tag}", h.at, where_at(h.at)));
        let start = at.saturating_sub(0x20);
        let mut buf = [0u8; 0x60];
        if !read(start, &mut buf) {
            out.push_str("\n    unreadable");
            continue;
        }
        for k in (0..0x60).step_by(8) {
            let a = start + k;
            let lo = u32::from_le_bytes(buf[k..k + 4].try_into().unwrap());
            let hi = u32::from_le_bytes(buf[k + 4..k + 8].try_into().unwrap());
            let q = u64::from_le_bytes(buf[k..k + 8].try_into().unwrap());
            let kind = if q > 0x1_0000 && q < 0x0000_7fff_ffff_ffff {
                format!("ptr 0x{q:X} ({})", where_at(q as usize))
            } else if hi == 0 {
                format!("int {lo}")
            } else {
                format!("0x{lo:08X} 0x{hi:08X}")
            };
            let mark = if a <= h.at && h.at < a + 8 { "  <= id" } else { "" };
            out.push_str(&format!("\n    0x{a:X}  {kind}{mark}"));
            // A heap pointer beside a model id is the model-info object. What
            // is inside it says whether it is: a vtable, a hash, a handle, sizes.
            if (0xD000_0000_0000..0x0000_7fff_ffff_ffff).contains(&q) && derefed < 8 {
                let mut inner = [0u8; 0x20];
                if read(q as usize, &mut inner) {
                    derefed += 1;
                    let mut w = String::new();
                    for k in (0..0x20).step_by(4) {
                        let v = u32::from_le_bytes(inner[k..k + 4].try_into().unwrap());
                        w.push_str(&format!("{v:08X} "));
                    }
                    out.push_str(&format!(" at 0x{q:X}: {w}"));
                }
            }
        }
    }
}

#[cfg(not(windows))]
fn hunt() -> String {
    "aim: not on windows".to_owned()
}

use std::sync::atomic::Ordering::Relaxed;

/// Where the player's entry sits in the table, the handle it resolves to now,
/// and the handle `cs_monalisa` resolves to. All zero until the scan runs.
static ENTRY: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static ORIGINAL: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
static MONA: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Called as each table is walked, to keep the two entries a swap needs.
///
/// Only a live handle counts. The player's id appears in three tables per run;
/// the main one resolves it to a handle (`0x156`) and the per-scene copies hold
/// `0xFFFFFFFF`. Taking the last copy seen — which is what this did at first —
/// meant the swap wrote into a table nothing reads.
fn remember(hash: u32, at: usize, val: u32) {
    if val == u32::MAX {
        return;
    }
    if hash == PLAYER {
        if ENTRY.load(Relaxed) == 0 {
            ENTRY.store(at, Relaxed);
            ORIGINAL.store(val, Relaxed);
        }
    } else if hash == OTHERS[2].0 && MONA.load(Relaxed) == 0 {
        MONA.store(val, Relaxed);
    }
}

/// What the table gave, for the panel.
pub fn status() -> String {
    let entry = ENTRY.load(Relaxed);
    if entry == 0 {
        return "not found yet: the scan runs 25 s in".to_owned();
    }
    let original = ORIGINAL.load(Relaxed);
    let mona = MONA.load(Relaxed);
    format!("entry 0x{entry:X}: handle 0x{original:X}, monalisa 0x{mona:X}")
}


/// `cs_monalisa`'s own id, and the player's, for the hash rewrite.
const MONA_HASH: u32 = OTHERS[2].0;

/// Rewrites the player's table entry to carry Monalisa's id, so a lookup for
/// the player's archetype lands on her record. Reversible; the sorted order is
/// disturbed, which is the experiment: a binary search may miss it, a hash
/// table will not.
pub fn swap_hash() -> String {
    let entry = ENTRY.load(Relaxed);
    if entry == 0 {
        return "aim: no table yet: play a moment, then reopen".to_owned();
    }
    if write_u32(entry, MONA_HASH) {
        format!("aim: player id at 0x{entry:X} -> 0x{MONA_HASH:08X}; reload the checkpoint")
    } else {
        "aim: the write was refused".to_owned()
    }
}

/// Puts the player's own id back into its table entry.
pub fn restore_hash() -> String {
    let entry = ENTRY.load(Relaxed);
    if entry == 0 {
        return "aim: no table yet".to_owned();
    }
    if write_u32(entry, PLAYER) {
        format!("aim: player id at 0x{entry:X} back to 0x{PLAYER:08X}")
    } else {
        "aim: the write was refused".to_owned()
    }
}

/// Points the player's model entry at `cs_monalisa`'s handle. One 4-byte write
/// into the table, nothing else; [`restore`] puts the old value back.
pub fn swap_monalisa() -> String {
    let entry = ENTRY.load(Relaxed);
    let mona = MONA.load(Relaxed);
    if entry == 0 {
        return "aim: no table yet: play a moment, then reopen".to_owned();
    }
    if mona == 0 || mona == u32::MAX {
        return "aim: cs_monalisa is not loaded in this scene".to_owned();
    }
    if write_u32(entry + 8, mona) {
        format!("aim: player handle -> 0x{mona:X}; look at Lucia")
    } else {
        "aim: the write was refused".to_owned()
    }
}

/// Puts the handle the table had back.
pub fn restore() -> String {
    let entry = ENTRY.load(Relaxed);
    if entry == 0 {
        return "aim: no table yet".to_owned();
    }
    let original = ORIGINAL.load(Relaxed);
    if write_u32(entry + 8, original) {
        format!("aim: player handle back to 0x{original:X}")
    } else {
        "aim: the write was refused".to_owned()
    }
}

#[cfg(windows)]
fn write_u32(at: usize, value: u32) -> bool {
    use windows_sys::Win32::System::Diagnostics::Debug::WriteProcessMemory;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let bytes = value.to_le_bytes();
    let mut wrote = 0usize;
    // SAFETY: a write of four bytes into our own process, at an address the
    // scan read this run.
    let ok = unsafe {
        WriteProcessMemory(
            GetCurrentProcess(),
            at as *mut _,
            bytes.as_ptr() as *const _,
            bytes.len(),
            &mut wrote,
        )
    };
    ok != 0 && wrote == bytes.len()
}

#[cfg(not(windows))]
fn write_u32(_at: usize, _value: u32) -> bool {
    false
}
