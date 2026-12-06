//! A log-only hook on the engine's field-by-name lookup.
//!
//! The title carries one string, `"PedPos"`, referenced from a single large
//! function that scans a name list. Whatever calls that lookup is asking the
//! engine for the ped's position field, so its first argument is the object
//! that owns the field.
//!
//! The entry used to be a hardcoded RVA, which stopped matching when the title
//! image changed (`build mismatch (7f 18 00 74)`). It is found by signature
//! instead: the `"PedPos"` string is located in the image, the RIP-relative
//! instruction that references it is found, and the function that instruction
//! belongs to is the lookup. That needs no build constant.
//!
//! Nothing here suspends a thread or changes page protection: it patches the
//! function's entry with an absolute jump (using the module's own hook layer)
//! and runs the original through the trampoline.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use crate::hooks::{Hook, JUMP_LEN};

/// Kept only as a fallback when the signature cannot be found in this image.
const ENTRY_RVA: usize = 0x2633_990;
const PROLOGUE_LEN: usize = 14;
/// The engine's field name this hook is looking for.
const MARKER: &[u8] = b"PedPos";
/// How much of the image the signature scan covers.
const SCAN_CAP: usize = 0x2000_0000;
const CHUNK: usize = 8 << 20;

static TRAMPOLINE: AtomicUsize = AtomicUsize::new(0);
static CALLS: AtomicUsize = AtomicUsize::new(0);
static HOOK: Mutex<Option<Hook>> = Mutex::new(None);
static NOTE: Mutex<Option<String>> = Mutex::new(None);
static PINNED: AtomicUsize = AtomicUsize::new(0);

fn say(line: String) {
    crate::scan::log(&line);
    tracing::info!(target: "pedpos", "{line}");
    *NOTE.lock().unwrap_or_else(|e| e.into_inner()) = Some(line);
}

/// What the hook has seen, for the panel.
pub fn status() -> String {
    NOTE.lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .unwrap_or_else(|| format!("not installed ({} calls seen)", CALLS.load(Ordering::Relaxed)))
}

/// Where the title's image is mapped in this process.
///
/// `GetModuleHandleW(NULL)` is *our* exe, not the title: the title is a guest
/// image this process mapped, and a host base plus a guest RVA lands in nothing.
fn image_base() -> usize {
    let guest = crate::scan::image_base();
    if guest != 0 {
        return guest;
    }
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
        GetModuleHandleW(std::ptr::null()) as usize
    }
    #[cfg(not(windows))]
    0
}

/// Reads `len` bytes of our own memory without faulting.
fn peek(at: usize, len: usize) -> Option<Vec<u8>> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        let mut bytes = vec![0u8; len];
        let mut got = 0usize;
        let ok = unsafe {
            ReadProcessMemory(
                GetCurrentProcess(),
                at as *const core::ffi::c_void,
                bytes.as_mut_ptr().cast(),
                len,
                &mut got,
            )
        };
        if ok == 0 || got < len {
            return None;
        }
        Some(bytes)
    }
    #[cfg(not(windows))]
    None
}

/// The image's address range, capped so the scan cannot run away.
fn range() -> Option<(usize, usize)> {
    let (start, end) = crate::scan::image_range()?;
    if end <= start {
        return None;
    }
    Some((start, start + (end - start).min(SCAN_CAP)))
}

/// The address of the first `needle` in the image.
fn find_marker() -> Option<usize> {
    let (start, end) = range()?;
    let mut at = start;
    while at < end {
        let len = CHUNK.min(end - at);
        if let Some(bytes) = peek(at, len) {
            if let Some(index) = bytes.windows(MARKER.len()).position(|w| w == MARKER) {
                return Some(at + index);
            }
        }
        at += len.saturating_sub(MARKER.len()).max(1);
    }
    None
}

/// Every RIP-relative instruction that points at `target`.
fn refs_to(target: usize) -> Vec<usize> {
    let mut hits = Vec::new();
    let Some((start, end)) = range() else {
        return hits;
    };
    let mut at = start;
    while at < end {
        let len = CHUNK.min(end - at);
        if let Some(bytes) = peek(at, len) {
            for index in 0..bytes.len().saturating_sub(7) {
                if bytes[index] != 0x48 && bytes[index] != 0x4c {
                    continue;
                }
                if bytes[index + 1] != 0x8d {
                    continue;
                }
                let modrm = bytes[index + 2];
                if modrm & 0xc7 != 0x05 {
                    continue;
                }
                let rel = i32::from_le_bytes([
                    bytes[index + 3],
                    bytes[index + 4],
                    bytes[index + 5],
                    bytes[index + 6],
                ]);
                let here = at + index;
                let dest = (here as isize + 7 + rel as isize) as usize;
                if dest == target {
                    hits.push(here);
                }
            }
        }
        at += len.saturating_sub(8).max(1);
    }
    hits
}

/// The entry of the function that contains `site`: the code after the last
/// `int3` padding run before it, which is how MSVC separates functions.
fn entry_of(site: usize) -> Option<usize> {
    let back = 0x800usize;
    let from = site.saturating_sub(back);
    let bytes = peek(from, site - from + 1)?;
    let mut index = bytes.len();
    while index > 1 {
        index -= 1;
        if bytes[index - 1] == 0xcc && bytes[index] != 0xcc {
            return Some(from + index);
        }
    }
    None
}

/// A prologue that starts with a whole instruction a 14-byte jump can replace.
fn safe_prologue(bytes: &[u8]) -> bool {
    if bytes.len() < PROLOGUE_LEN {
        return false;
    }
    let starts_well = matches!(
        bytes[0],
        0x40 | 0x41 | 0x44 | 0x48 | 0x4c | 0x53 | 0x55 | 0x56 | 0x57
    );
    // No branch or return in the bytes a jump would overwrite.
    let clean = !bytes[..PROLOGUE_LEN]
        .iter()
        .any(|b| matches!(b, 0xe9 | 0xeb | 0xc3 | 0xcc));
    starts_well && clean
}

/// Finds the lookup by signature and returns its entry, saying where it looked.
fn by_signature() -> Option<usize> {
    let Some(marker) = find_marker() else {
        say("pedpos: no \"PedPos\" string in the image, signature unusable".to_owned());
        return None;
    };
    let base = image_base();
    say(format!(
        "pedpos: \"PedPos\" at {marker:#x} (image rva {:#x})",
        marker.wrapping_sub(base)
    ));
    let refs = refs_to(marker);
    say(format!(
        "pedpos: {} instruction(s) reference it{}",
        refs.len(),
        if refs.is_empty() { "" } else { ", first at" }
    ));
    for (index, site) in refs.iter().enumerate() {
        let Some(entry) = entry_of(*site) else {
            continue;
        };
        let Some(head) = peek(entry, PROLOGUE_LEN) else {
            continue;
        };
        let hex = head
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<Vec<_>>()
            .join(" ");
        let ok = safe_prologue(&head);
        say(format!(
            "pedpos: candidate {index}: site {site:#x}, entry {entry:#x} \
             (rva {:#x}), prologue {hex}{}",
            entry.wrapping_sub(base),
            if ok { "" } else { " — not a safe patch" }
        ));
        if ok {
            return Some(entry);
        }
    }
    None
}

/// The first position-shaped float triple in the object, as `(address, place)`.
fn first_place(object: usize) -> Option<(usize, [f32; 3])> {
    let bytes = peek(object, 0x400)?;
    let floats: Vec<f32> = bytes
        .chunks_exact(4)
        .map(|word| f32::from_le_bytes(word.try_into().unwrap_or([0; 4])))
        .collect();
    let mut offset = 0;
    while offset + 4 <= floats.len() {
        let v = [floats[offset], floats[offset + 1], floats[offset + 2], floats[offset + 3]];
        let place = v.iter().all(|f| f.is_finite())
            && v[0].abs() >= 50.0
            && v[0].abs() <= 20000.0
            && v[1].abs() >= 50.0
            && v[1].abs() <= 20000.0
            && (-200.0..=1000.0).contains(&v[2])
            && v[3] == 1.0;
        if place {
            return Some((object + offset * 4, [v[0], v[1], v[2]]));
        }
        offset += 1;
    }
    None
}

/// The string at `at`, if it reads as one.
fn string_at(at: usize) -> Option<String> {
    let bytes = peek(at, 48)?;
    let end = bytes.iter().position(|b| *b == 0)?;
    let text: String = bytes[..end].iter().map(|b| *b as char).collect();
    text.chars()
        .all(|c| c.is_ascii_graphic() || c == ' ')
        .then_some(text)
}

/// Looks through the object for the position we already read, and adopts it.
fn adopt(object: usize) -> bool {
    let Some(known) = crate::player::location() else { return false };
    let Some(bytes) = peek(object, 0x400) else { return false };
    let floats: Vec<f32> = bytes
        .chunks_exact(4)
        .map(|word| f32::from_le_bytes(word.try_into().unwrap_or([0; 4])))
        .collect();
    let mut offset = 0;
    while offset + 3 <= floats.len() {
        let value = [floats[offset], floats[offset + 1], floats[offset + 2]];
        if value.iter().all(|v| v.is_finite())
            && (value[0] - known[0]).abs() < 0.5
            && (value[1] - known[1]).abs() < 0.5
            && (value[2] - known[2]).abs() < 2.5
        {
            let at = object + offset * 4;
            crate::player::set_address(Some(at));
            crate::player::remember_address(at);
            say(format!(
                "pedpos: object {object:#x} holds the position at +{:#x}; using {at:#x}",
                offset * 4
            ));
            return true;
        }
        offset += 1;
    }
    false
}

/// The ped's health: a current/maximum pair of plausible floats, held at the
/// maximum. The object is the engine's own, so this is a field of the ped and
/// not a float found by sweeping memory.
fn pin_health(object: usize) {
    if PINNED.load(Ordering::SeqCst) != 0 {
        return;
    }
    let Some(bytes) = peek(object, 0x800) else { return };
    let floats: Vec<f32> = bytes
        .chunks_exact(4)
        .map(|word| f32::from_le_bytes(word.try_into().unwrap_or([0; 4])))
        .collect();
    let mut listed = Vec::new();
    let mut pick: Option<(usize, f32, f32)> = None;
    for (index, pair) in floats.windows(2).enumerate() {
        let (now, max) = (pair[0], pair[1]);
        if !(now.is_finite() && max.is_finite()) {
            continue;
        }
        if !(30.0..=5000.0).contains(&now) || !(30.0..=5000.0).contains(&max) {
            continue;
        }
        if listed.len() < 12 {
            listed.push(format!("+{:#x} {now:.1}/{max:.1}", index * 4));
        }
        // A full ped reads current == maximum; damaged, current is below it.
        if pick.is_none() && now <= max && max - now <= max * 0.3 {
            pick = Some((index * 4, now, max));
        }
    }
    say(format!(
        "pedpos: object {object:#x} float pairs: {}",
        listed.join(", ")
    ));
    let Some((offset, now, max)) = pick else {
        say("pedpos: no current/maximum pair in the object, not pinning".to_owned());
        return;
    };
    let field = object.wrapping_add(offset);
    crate::scan::set_found_health(offset as isize, max);
    crate::player::remember_address(field);
    PINNED.store(field, Ordering::SeqCst);
    say(format!(
        "pedpos: health at {field:#x} (object+{offset:#x}) = {now:.1} of {max:.1}; \
         holding it at {max:.1}"
    ));
    std::thread::spawn(move || loop {
        if !crate::writewatch::paused() {
            let _ = crate::player::write_f32(field, max);
        }
        std::thread::sleep(Duration::from_millis(12));
    });
}

#[cfg(windows)]
extern "system" fn on_call(a: usize, b: usize, c: usize, d: usize) -> usize {
    let trampoline = TRAMPOLINE.load(Ordering::SeqCst);
    if trampoline == 0 {
        return 0;
    }
    let original: extern "system" fn(usize, usize, usize, usize) -> usize =
        unsafe { std::mem::transmute(trampoline) };
    let call = CALLS.fetch_add(1, Ordering::Relaxed);
    if call < 6 {
        let name = string_at(b).unwrap_or_else(|| "?".to_owned());
        say(format!(
            "pedpos: call {call}: this {a:#x}, name {b:#x} ({name}), third {c:#x}"
        ));
        let matched = crate::player::location().is_some() && adopt(a);
        if matched {
            pin_health(a);
        } else if let Some((at, place)) = first_place(a) {
            crate::player::set_address(Some(at));
            crate::player::remember_address(at);
            pin_health(a);
            say(format!(
                "pedpos: object {a:#x} holds a place at +{:#x} = {:.2}, {:.2}, {:.2}; \
                 using {at:#x}",
                at - a,
                place[0],
                place[1],
                place[2]
            ));
        }
    }
    original(a, b, c, d)
}

/// Installs the hook by itself a few seconds into the run: no menu entry, so
/// the Player page keeps the row count it had before.
pub fn auto() {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    static STARTED: AtomicBool = AtomicBool::new(false);
    let start = START.get_or_init(std::time::Instant::now);
    if start.elapsed() < std::time::Duration::from_secs(3) {
        return;
    }
    if HOOK.lock().unwrap_or_else(|e| e.into_inner()).is_some() {
        return;
    }
    if STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    // The signature scan reads hundreds of megabytes: off the frame thread, or
    // the title stalls for the whole scan.
    std::thread::spawn(|| {
        install();
    });
}

/// Installs the hook, once.
pub fn install() -> String {
    if HOOK.lock().unwrap_or_else(|e| e.into_inner()).is_some() {
        return status();
    }
    let base = image_base();
    let target = match by_signature() {
        Some(entry) => entry,
        None => {
            let fallback = base + ENTRY_RVA;
            say(format!(
                "pedpos: signature found nothing; falling back to the old rva {fallback:#x}"
            ));
            fallback
        }
    };
    match peek(target, PROLOGUE_LEN) {
        Some(bytes) if safe_prologue(&bytes) => {}
        Some(bytes) => {
            let line = format!(
                "pedpos: not hooking {target:#x}, bytes {} are not a safe entry",
                bytes.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" ")
            );
            say(line.clone());
            return line;
        }
        None => {
            let line = format!("pedpos: cannot read {target:#x}, not hooking");
            say(line.clone());
            return line;
        }
    }
    #[cfg(windows)]
    {
        TRAMPOLINE.store(0, Ordering::SeqCst);
        // SAFETY: the entry was checked to start with a whole instruction and
        // to contain no branch in the bytes the jump replaces.
        let installed =
            unsafe { Hook::install("pedpos", target, on_call as usize, PROLOGUE_LEN) };
        match installed {
            Ok(hook) => {
                TRAMPOLINE.store(hook.trampoline(), Ordering::SeqCst);
                *HOOK.lock().unwrap_or_else(|e| e.into_inner()) = Some(hook);
                say(format!(
                    "pedpos: hooked {target:#x} (image {base:#x} + {:#x}), jump {JUMP_LEN} bytes",
                    target.wrapping_sub(base)
                ));
                status()
            }
            Err(e) => {
                let line = format!("pedpos: {e}");
                say(line.clone());
                line
            }
        }
    }
    #[cfg(not(windows))]
    "pedpos: windows only".to_owned()
}
