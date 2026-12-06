//! Redirecting a function's callers, and remapping one 32-bit argument on the
//! way through.
//!
//! This is the hook that model swaps need: the title's archetype lookup is a
//! static function called directly from many places, so instead of patching
//! inside it (which needs an instruction decoder to move the prologue) every
//! `call rel32` / `jmp rel32` whose target is that function is pointed at a
//! thunk. The thunk saves the argument registers and `xmm0-3`, passes one
//! 32-bit argument through a callback, restores everything else, writes the
//! callback's answer back into that argument and jumps to the original.
//!
//! The write-back touches only the low 32 bits. A first probe at `0x3854C0`
//! crashed because that function's `rcx` is a heap pointer: writing a 32-bit
//! answer into `ecx` zeroed the top half and the function dereferenced
//! `0x0C1492C4`. Preserving the upper half makes a wrong guess harmless — it
//! returns the same value it was given, so the pointer survives.
//!
//! Requirements this module keeps, because a wrong hook is a crash inside the
//! title and not an error at our call site:
//!
//! * the target must be code of the image, checked against its own section table;
//! * the thunk needs `UNWIND_INFO` and a `RUNTIME_FUNCTION`, or the unwinder
//!   takes it for a leaf and the first exception raised under it ends the run;
//! * the thunk must sit within 2 GiB of the call sites, because the redirect is
//!   a `rel32`;
//! * a byte that looks like `E8`/`E9` inside another instruction is only
//!   rewritten when its target is exactly the hooked function;
//! * install before the title's code runs. `run` does it right after mapping.
//!
//! Configured by environment, so candidates can be tried without a rebuild:
//!
//! ```text
//! VICTORY_ARCHETYPE_LOOKUP=0x1373140;0x3E2D30    RVAs, `;` separated; `RVA,1` remaps the second argument
//! VICTORY_REMAP=0xE472B687:0x9CB9BCC6            hash:hash pairs, `,` separated
//! ```
//!
//! Without `VICTORY_REMAP` the hook is log-only: every distinct hash reaching a
//! hooked function is written to `scan.log` with the function's RVA, and every
//! call returns unchanged.

#![cfg(windows)]

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

/// The callback a thunk calls: (the 32-bit argument, the target's RVA).
pub type RemapFn = extern "system" fn(u32, u32) -> u32;

/// How many distinct hashes are logged per target.
const MAX_LOGGED: usize = 64;

/// Where the thunk's `UNWIND_INFO` and `RUNTIME_FUNCTION` go in its page.
const UNWIND_AT: usize = 0x200;
const FUNCTION_AT: usize = 0x240;

/// The unwind data for the thunk: version 1, 10-byte prolog, five codes, the
/// four pushes modelled as four 8-byte allocations and the frame as one 0x68.
const UNWIND: [u8; 16] = [
    0x01, 10, 5, 0, 10, 0xC2, 6, 0x02, 4, 0x02, 2, 0x02, 1, 0x02, 0, 0,
];

static SEEN: AtomicU64 = AtomicU64::new(0);

/// How many entity windows have been dumped this session. One run should show
/// several structs, so a ped can be told apart from a flag object by shape.
static DUMPED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
const DUMP_LIMIT: u32 = 4;
static REMAPPED: AtomicU64 = AtomicU64::new(0);

static REMAP_TABLE: Mutex<Vec<(u32, u32)>> = Mutex::new(Vec::new());
static LOGGED: Mutex<Vec<(u32, u32)>> = Mutex::new(Vec::new());

unsafe extern "system" {
    /// Registers a function table so the unwinder knows how to walk the thunk.
    fn RtlAddFunctionTable(table: *const u8, count: u32, base: u64) -> u8;
}

/// Appends one line to `%LOCALAPPDATA%\VIctory\vice-tay-mods\mod-menu\scan.log`, next to the scans.
fn log(line: &str) {
    use std::io::Write;
    let base = crate::menu::root_dir();
    let path = base.clone().join("scan.log");
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "{line}");
    }
}

/// Calls seen, and calls whose value was rewritten.
pub fn counts() -> (u64, u64) {
    (SEEN.load(Ordering::Relaxed), REMAPPED.load(Ordering::Relaxed))
}

/// `"0x3854C0"` or `"3854C0,1"` to an RVA and the argument index.
pub fn parse_target(text: &str) -> Option<(u32, u8)> {
    let text = text.trim();
    let (rva, arg) = match text.split_once(',') {
        Some((a, b)) => (a.trim(), b.trim()),
        None => (text, "0"),
    };
    let rva = u32::from_str_radix(rva.trim_start_matches("0x").trim_start_matches("0X"), 16).ok()?;
    if rva == 0 {
        return None;
    }
    let arg: u8 = arg.parse().ok()?;
    if arg > 1 {
        return None;
    }
    Some((rva, arg))
}

/// A whole `VICTORY_ARCHETYPE_LOOKUP` value: `;`-separated targets.
pub fn parse_targets(text: &str) -> Vec<(u32, u8)> {
    text.split(';').filter_map(parse_target).collect()
}

/// `"0xE472B687:0x9CB9BCC6,0xD7C0CDFF:0x9CB9BCC6"` to swap pairs.
pub fn parse_remaps(text: &str) -> Vec<(u32, u32)> {
    let hex = |s: &str| u32::from_str_radix(s.trim().trim_start_matches("0x").trim_start_matches("0X"), 16).ok();
    text.split(',')
        .filter_map(|pair| {
            let (from, to) = pair.split_once(':')?;
            Some((hex(from)?, hex(to)?))
        })
        .filter(|(from, to)| from != to)
        .collect()
}

/// The thunk's bytes. `arg` 0 remaps `ecx` (the first argument), 1 remaps `edx`.
/// `tag` reaches the callback in `edx` after the argument has been copied out,
/// so one callback can serve every target and say which one called.
pub fn thunk_code(callback: usize, original: usize, arg: u8, tag: u32) -> Vec<u8> {
    let mut v = Vec::with_capacity(112);
    // Save the argument registers, then make room for the shadow space and the
    // four saved vector registers: 8 (call) - 32 (pushes) - 104 = 16-aligned.
    v.extend_from_slice(&[0x51, 0x52, 0x41, 0x50, 0x41, 0x51]);
    v.extend_from_slice(&[0x48, 0x83, 0xEC, 0x68]);
    v.extend_from_slice(&[0xF3, 0x0F, 0x7F, 0x44, 0x24, 0x20]);
    v.extend_from_slice(&[0xF3, 0x0F, 0x7F, 0x4C, 0x24, 0x30]);
    v.extend_from_slice(&[0xF3, 0x0F, 0x7F, 0x54, 0x24, 0x40]);
    v.extend_from_slice(&[0xF3, 0x0F, 0x7F, 0x5C, 0x24, 0x50]);
    if arg == 1 {
        v.extend_from_slice(&[0x89, 0xD1]); // mov ecx, edx
    }
    v.push(0xBA); // mov edx, tag
    v.extend_from_slice(&tag.to_le_bytes());
    v.push(0x48);
    v.push(0xB8); // mov rax, callback
    v.extend_from_slice(&(callback as u64).to_le_bytes());
    v.extend_from_slice(&[0xFF, 0xD0]); // call rax
    v.extend_from_slice(&[0xF3, 0x0F, 0x6F, 0x44, 0x24, 0x20]);
    v.extend_from_slice(&[0xF3, 0x0F, 0x6F, 0x4C, 0x24, 0x30]);
    v.extend_from_slice(&[0xF3, 0x0F, 0x6F, 0x54, 0x24, 0x40]);
    v.extend_from_slice(&[0xF3, 0x0F, 0x6F, 0x5C, 0x24, 0x50]);
    v.extend_from_slice(&[0x48, 0x83, 0xC4, 0x68]); // add rsp, 0x68
    v.extend_from_slice(&[0x41, 0x59, 0x41, 0x58, 0x5A, 0x59]);
    // Write back only the low 32 bits: the upper half belongs to the caller.
    v.extend_from_slice(&[0x49, 0x89, if arg == 0 { 0xCA } else { 0xD2 }]); // mov r10, rcx|rdx
    v.extend_from_slice(&[0x49, 0xC1, 0xEA, 0x20]); // shr r10, 32
    v.extend_from_slice(&[0x49, 0xC1, 0xE2, 0x20]); // shl r10, 32
    v.push(0x89);
    v.push(if arg == 0 { 0xC1 } else { 0xC2 }); // mov ecx|edx, eax
    v.extend_from_slice(&[0x4C, 0x09, if arg == 0 { 0xD1 } else { 0xD2 }]); // or rcx|rdx, r10
    v.push(0x48);
    v.push(0xB8); // mov rax, original
    v.extend_from_slice(&(original as u64).to_le_bytes());
    v.extend_from_slice(&[0xFF, 0xE0]); // jmp rax
    v
}

/// A thunk for a callback that needs both arguments: the entity in `rcx`, the
/// source matrix in `rdx`, and the target's RVA in `r8d`. Nothing is changed on
/// the way through, but the callback is free to edit the source matrix it is
/// handed — that is what the teleport hook does — and the argument registers are
/// restored from the same full-width pushes the pointer thunk uses.
pub fn pair_thunk_code(callback: usize, original: usize, tag: u32) -> Vec<u8> {
    let mut v = Vec::with_capacity(112);
    v.extend_from_slice(&[0x51, 0x52, 0x41, 0x50, 0x41, 0x51]);
    v.extend_from_slice(&[0x48, 0x83, 0xEC, 0x68]);
    v.extend_from_slice(&[0xF3, 0x0F, 0x7F, 0x44, 0x24, 0x20]);
    v.extend_from_slice(&[0xF3, 0x0F, 0x7F, 0x4C, 0x24, 0x30]);
    v.extend_from_slice(&[0xF3, 0x0F, 0x7F, 0x54, 0x24, 0x40]);
    v.extend_from_slice(&[0xF3, 0x0F, 0x7F, 0x5C, 0x24, 0x50]);
    v.extend_from_slice(&[0x41, 0xB8]); // mov r8d, tag
    v.extend_from_slice(&tag.to_le_bytes());
    v.push(0x48);
    v.push(0xB8); // mov rax, callback
    v.extend_from_slice(&(callback as u64).to_le_bytes());
    v.extend_from_slice(&[0xFF, 0xD0]); // call rax
    v.extend_from_slice(&[0xF3, 0x0F, 0x6F, 0x44, 0x24, 0x20]);
    v.extend_from_slice(&[0xF3, 0x0F, 0x6F, 0x4C, 0x24, 0x30]);
    v.extend_from_slice(&[0xF3, 0x0F, 0x6F, 0x54, 0x24, 0x40]);
    v.extend_from_slice(&[0xF3, 0x0F, 0x6F, 0x5C, 0x24, 0x50]);
    v.extend_from_slice(&[0x48, 0x83, 0xC4, 0x68]);
    v.extend_from_slice(&[0x41, 0x59, 0x41, 0x58, 0x5A, 0x59]);
    v.push(0x48);
    v.push(0xB8);
    v.extend_from_slice(&(original as u64).to_le_bytes());
    v.extend_from_slice(&[0xFF, 0xE0]);
    v
}

/// Installs [`pair_thunk_code`] over every direct call to `target_rva`.
pub fn install_pair(base: usize, target_rva: u32, callback: usize) -> Result<usize, String> {
    if base == 0 {
        return Err("no image mapped".to_owned());
    }
    let original = base + target_rva as usize;
    let code = pair_thunk_code(callback, original, target_rva);
    let page = alloc_near(base, 0x1000);
    if page == 0 {
        return Err("no memory within 2 GiB of the image for the thunk".to_owned());
    }
    // SAFETY: `page` is a whole writable page of our own.
    unsafe {
        std::ptr::copy_nonoverlapping(code.as_ptr(), page as *mut u8, code.len());
        std::ptr::copy_nonoverlapping(UNWIND.as_ptr(), (page + UNWIND_AT) as *mut u8, UNWIND.len());
        let f = (page + FUNCTION_AT) as *mut u32;
        *f = 0;
        *f.add(1) = code.len() as u32;
        *f.add(2) = UNWIND_AT as u32;
        if RtlAddFunctionTable((page + FUNCTION_AT) as *const u8, 1, page as u64) == 0 {
            log("codehook: the thunk's unwind data was refused; exceptions under it are unsafe");
        }
    }
    redirect(base, target_rva, page)
}

/// The callback a pointer thunk calls: the full 64-bit argument and the target's
/// RVA. Log only: the answer is discarded, so a wrong RVA cannot corrupt a
/// pointer the title is holding.
pub type PointerFn = extern "system" fn(u64, u32);

/// A thunk that shows the full-width argument to `callback` and passes it on
/// untouched.
///
/// The 32-bit thunk cannot do this: it writes its answer back into `ecx`, which
/// zeroes the top half of a heap pointer (that is what ended the v54 run). Here
/// nothing is written back at all — the four argument registers are already
/// saved at full width by the pushes, and the pops put them back exactly as the
/// caller left them, so the title sees its own pointer and the callback only
/// gets to look.
///
/// The frame is the same 0x68 and the prologue the same ten bytes as the 32-bit
/// thunk, so [`UNWIND`] describes this one too: four 8-byte pushes and one
/// 0x68 allocation, in that order.
pub fn pointer_thunk_code(callback: usize, original: usize, arg: u8, tag: u32) -> Vec<u8> {
    let mut v = Vec::with_capacity(112);
    // push rcx, rdx, r8, r9: 32 bytes, all 64-bit.
    v.extend_from_slice(&[0x51, 0x52, 0x41, 0x50, 0x41, 0x51]);
    v.extend_from_slice(&[0x48, 0x83, 0xEC, 0x68]);
    v.extend_from_slice(&[0xF3, 0x0F, 0x7F, 0x44, 0x24, 0x20]);
    v.extend_from_slice(&[0xF3, 0x0F, 0x7F, 0x4C, 0x24, 0x30]);
    v.extend_from_slice(&[0xF3, 0x0F, 0x7F, 0x54, 0x24, 0x40]);
    v.extend_from_slice(&[0xF3, 0x0F, 0x7F, 0x5C, 0x24, 0x50]);
    if arg == 1 {
        v.extend_from_slice(&[0x48, 0x89, 0xD1]); // mov rcx, rdx
    }
    v.push(0xBA); // mov edx, tag
    v.extend_from_slice(&tag.to_le_bytes());
    v.push(0x48);
    v.push(0xB8); // mov rax, callback
    v.extend_from_slice(&(callback as u64).to_le_bytes());
    v.extend_from_slice(&[0xFF, 0xD0]); // call rax
    v.extend_from_slice(&[0xF3, 0x0F, 0x6F, 0x44, 0x24, 0x20]);
    v.extend_from_slice(&[0xF3, 0x0F, 0x6F, 0x4C, 0x24, 0x30]);
    v.extend_from_slice(&[0xF3, 0x0F, 0x6F, 0x54, 0x24, 0x40]);
    v.extend_from_slice(&[0xF3, 0x0F, 0x6F, 0x5C, 0x24, 0x50]);
    v.extend_from_slice(&[0x48, 0x83, 0xC4, 0x68]); // add rsp, 0x68
    v.extend_from_slice(&[0x41, 0x59, 0x41, 0x58, 0x5A, 0x59]);
    // No write-back by design: the argument goes on exactly as it arrived.
    v.push(0x48);
    v.push(0xB8); // mov rax, original
    v.extend_from_slice(&(original as u64).to_le_bytes());
    v.extend_from_slice(&[0xFF, 0xE0]); // jmp rax
    v
}

/// What a pointer thunk calls: logs the first distinct values per target and
/// changes nothing.
extern "system" fn pointer_log(value: u64, tag: u32) {
    let mut seen = LOGGED.lock().unwrap_or_else(|e| e.into_inner());
    let fresh = !seen.contains(&(tag, value as u32))
        && seen.iter().filter(|(t, _)| *t == tag).count() < MAX_LOGGED;
    if fresh {
        seen.push((tag, value as u32));
    }
    let slot = DUMPED.fetch_add(1, Ordering::Relaxed);
    drop(seen);
    if !fresh {
        return;
    }
    log(&format!("codehook: 0x{tag:X} called with rcx=0x{value:016X}"));
    // The first pointer that lands in readable memory is the entity: dump its
    // window once, so health, armour, model and flags are read off a real
    // struct instead of searched for around the position copy.
    let at = value as usize;
    if slot < DUMP_LIMIT && at > 0x1_0000 && crate::player::is_readable(at, 0x200) {
        log(&format!("entity #{slot}: window for 0x{at:016X}"));
        for line in crate::player::dump_at(at) {
            log(&format!("entity #{slot}: {line}"));
        }
    }
}

/// The callback the thunks call. Logs the first [`MAX_LOGGED`] distinct values
/// per target, applies the remap table when one is configured, and returns the
/// value to pass on.
extern "system" fn remap(value: u32, tag: u32) -> u32 {
    SEEN.fetch_add(1, Ordering::Relaxed);
    let to = REMAP_TABLE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|(from, _)| *from == value)
        .map(|(_, to)| *to);
    let mut seen = LOGGED.lock().unwrap_or_else(|e| e.into_inner());
    let fresh = !seen.contains(&(tag, value)) && seen.iter().filter(|(t, _)| *t == tag).count() < MAX_LOGGED;
    if fresh {
        seen.push((tag, value));
    }
    drop(seen);
    match to {
        Some(to) => {
            REMAPPED.fetch_add(1, Ordering::Relaxed);
            if fresh {
                log(&format!("codehook: 0x{tag:X} took 0x{value:08X} -> 0x{to:08X}"));
            }
            to
        }
        None => {
            if fresh {
                log(&format!("codehook: 0x{tag:X} took 0x{value:08X}"));
            }
            value
        }
    }
}

/// Allocates one page within 2 GiB of `close_to`, so a `rel32` reaches it.
fn alloc_near(close_to: usize, size: usize) -> usize {
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc};
    const GRAN: usize = 0x1_0000;
    const STEP: usize = 0x10_0000;
    const SPAN: usize = 0x7000_0000;
    let center = close_to & !(GRAN - 1);
    let mut delta = STEP;
    while delta < SPAN {
        for at in [center.checked_sub(delta), center.checked_add(delta)].into_iter().flatten() {
            // SAFETY: a page-aligned address and a size; nothing is written to it here.
            let p = unsafe {
                VirtualAlloc(at as *const _, size, MEM_RESERVE | MEM_COMMIT, PAGE_EXECUTE_READWRITE)
            };
            if !p.is_null() {
                return p as usize;
            }
        }
        delta += STEP;
    }
    0
}

/// Builds the thunk in a page near the image and registers its unwind data.
fn build_thunk(base: usize, original: usize, arg: u8, tag: u32) -> usize {
    build_thunk_kind(base, original, arg, tag, false)
}

fn build_pointer_thunk(base: usize, original: usize, arg: u8, tag: u32) -> usize {
    build_thunk_kind(base, original, arg, tag, true)
}

/// Both thunks share everything but their code: same page, same unwind data.
fn build_thunk_kind(base: usize, original: usize, arg: u8, tag: u32, pointer: bool) -> usize {
    let page = alloc_near(base, 0x1000);
    if page == 0 {
        return 0;
    }
    let code = if pointer {
        pointer_thunk_code(pointer_log as usize, original, arg, tag)
    } else {
        thunk_code(remap as usize, original, arg, tag)
    };
    // SAFETY: `page` is a whole writable page of our own.
    unsafe {
        std::ptr::copy_nonoverlapping(code.as_ptr(), page as *mut u8, code.len());
        std::ptr::copy_nonoverlapping(UNWIND.as_ptr(), (page + UNWIND_AT) as *mut u8, UNWIND.len());
        let f = (page + FUNCTION_AT) as *mut u32;
        *f = 0;
        *f.add(1) = code.len() as u32;
        *f.add(2) = UNWIND_AT as u32;
        if RtlAddFunctionTable((page + FUNCTION_AT) as *const u8, 1, page as u64) == 0 {
            log("codehook: the thunk's unwind data was refused; exceptions under it are unsafe");
        }
    }
    page
}

/// The image's executable sections, as (rva, length).
fn exec_sections(base: usize) -> Result<Vec<(usize, usize)>, String> {
    // SAFETY: `base` is the image the loader mapped in this process.
    unsafe {
        let lfanew = std::ptr::read_unaligned((base + 0x3C) as *const u32) as usize;
        if lfanew == 0 || lfanew > 0x1000 {
            return Err("not a PE image".to_owned());
        }
        let nt = base + lfanew;
        if std::ptr::read_unaligned(nt as *const u32) != 0x0000_4550 {
            return Err("not a PE image".to_owned());
        }
        let count = std::ptr::read_unaligned((nt + 6) as *const u16) as usize;
        let opt_size = std::ptr::read_unaligned((nt + 20) as *const u16) as usize;
        let image_size = std::ptr::read_unaligned((nt + 0x50) as *const u32) as usize;
        let first = nt + 24 + opt_size;
        let mut out = Vec::new();
        for i in 0..count {
            let s = first + 40 * i;
            let vsize = std::ptr::read_unaligned((s + 8) as *const u32) as usize;
            let rva = std::ptr::read_unaligned((s + 12) as *const u32) as usize;
            let rsize = std::ptr::read_unaligned((s + 16) as *const u32) as usize;
            let flags = std::ptr::read_unaligned((s + 36) as *const u32);
            if flags & 0x2000_0000 == 0 || rva >= image_size {
                continue;
            }
            let len = if vsize != 0 { vsize } else { rsize }.min(image_size - rva);
            if len != 0 {
                out.push((rva, len));
            }
        }
        Ok(out)
    }
}

/// Points every direct `call`/`jmp` to `target` in the image's code at `thunk`.
fn redirect(base: usize, target_rva: u32, thunk: usize) -> Result<usize, String> {
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    let sections = exec_sections(base)?;
    let t = target_rva as usize;
    if !sections.iter().any(|(rva, len)| *rva <= t && t < rva + len) {
        return Err(format!("0x{target_rva:X} is not in an executable section"));
    }
    let target = base + t;
    let mut total = 0usize;
    let mut failed = 0usize;
    for (rva, len) in sections {
        let begin = (base + rva) as *mut u8;
        let mut old = 0u32;
        // SAFETY: a mapped, committed section of this image.
        if unsafe { VirtualProtect(begin as *const _, len, PAGE_EXECUTE_READWRITE, &mut old) } == 0 {
            failed += 1;
            continue;
        }
        let mut i = 0usize;
        while i + 5 <= len {
            // SAFETY: within the section.
            let op = unsafe { *begin.add(i) };
            if op != 0xE8 && op != 0xE9 {
                i += 1;
                continue;
            }
            let rel = unsafe { std::ptr::read_unaligned(begin.add(i + 1) as *const i32) } as isize;
            let next = (begin as usize) + i + 5;
            if (next as isize + rel) as usize != target {
                i += 1;
                continue;
            }
            let to = thunk as isize - next as isize;
            if !(i32::MIN as isize..=i32::MAX as isize).contains(&to) {
                i += 5;
                continue;
            }
            unsafe { std::ptr::write_unaligned(begin.add(i + 1) as *mut i32, to as i32) };
            total += 1;
            i += 5;
        }
        let mut ignored = 0u32;
        // SAFETY: restoring the protection the section had.
        unsafe {
            VirtualProtect(begin as *const _, len, old, &mut ignored);
            FlushInstructionCache(GetCurrentProcess(), begin as *const _, len);
        }
    }
    if failed > 0 {
        return Err(format!("{failed} executable section(s) could not be made writable"));
    }
    Ok(total)
}

/// Installs what the environment asks for. Returns the lines to print, or `None`
/// when nothing was asked for.
pub fn install_from_env(base: usize) -> Option<String> {
    let raw = std::env::var("VICTORY_ARCHETYPE_LOOKUP").ok()?;
    let targets = parse_targets(&raw);
    if targets.is_empty() {
        return Some(format!("VICTORY_ARCHETYPE_LOOKUP={raw}: no RVA in it, nothing hooked"));
    }
    let remaps = std::env::var("VICTORY_REMAP").map(|t| parse_remaps(&t)).unwrap_or_default();
    *REMAP_TABLE.lock().unwrap_or_else(|e| e.into_inner()) = remaps.clone();
    let swaps = if remaps.is_empty() {
        "log-only".to_owned()
    } else {
        remaps.iter().map(|(f, t)| format!("0x{f:08X}->0x{t:08X}")).collect::<Vec<_>>().join(", ")
    };
    let mut out = String::new();
    for (rva, arg) in targets {
        let line = match install(base, rva, arg) {
            Ok(sites) => format!("codehook: 0x{rva:X} arg{arg}: {sites} call site(s) redirected, {swaps}"),
            Err(e) => format!("codehook: 0x{rva:X} not hooked: {e}"),
        };
        log(&line);
        if !out.is_empty() {
            out.push_str(" | ");
        }
        out.push_str(&line);
    }
    Some(out)
}

/// Installs one redirect. Returns how many call sites it rewrote.
/// Hooks a function with the pointer thunk: every call shows its `rcx` in the
/// log and passes it on untouched. Used for the ped update, where the argument
/// is a heap pointer and a 32-bit write-back would corrupt it.
pub fn install_pointer(base: usize, target_rva: u32, arg: u8) -> Result<usize, String> {
    if base == 0 {
        return Err("no image mapped".to_owned());
    }
    if arg > 1 {
        return Err("only argument 0 or 1 can be logged".to_owned());
    }
    let original = base + target_rva as usize;
    let thunk = build_pointer_thunk(base, original, arg, target_rva);
    if thunk == 0 {
        return Err("no memory within 2 GiB of the image for the thunk".to_owned());
    }
    redirect(base, target_rva, thunk)
}

/// `VICTORY_PED_UPDATE=0xC884B0` hooks that function to log the entity pointer.
pub fn install_pointer_from_env(base: usize) -> Option<String> {
    let raw = std::env::var("VICTORY_PED_UPDATE").ok()?;
    let digits = raw.trim().trim_start_matches("0x");
    let Ok(rva) = u32::from_str_radix(digits, 16) else {
        return Some(format!("VICTORY_PED_UPDATE={raw}: not a hex RVA, nothing hooked"));
    };
    Some(match install_pointer(base, rva, 0) {
        Ok(sites) => format!("ped update 0x{rva:X}: {sites} call sites now log rcx"),
        Err(e) => format!("ped update 0x{rva:X}: {e}"),
    })
}

pub fn install(base: usize, target_rva: u32, arg: u8) -> Result<usize, String> {
    if base == 0 {
        return Err("no image mapped".to_owned());
    }
    if arg > 1 {
        return Err("only argument 0 or 1 can be remapped".to_owned());
    }
    let original = base + target_rva as usize;
    let thunk = build_thunk(base, original, arg, target_rva);
    if thunk == 0 {
        return Err("no memory within 2 GiB of the image for the thunk".to_owned());
    }
    redirect(base, target_rva, thunk)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The pointer thunk must end in a tail jump to the original, carry the
    /// callback and the original as immediates, and contain no write-back into
    /// the argument register.
    #[test]
    fn a_pointer_thunk_passes_the_argument_through_untouched() {
        let callback = 0x1111_2222_3333_4444u64;
        let original = 0x5555_6666_7777_8888u64;
        let t = pointer_thunk_code(callback as usize, original as usize, 0, 0x3E2D30);
        assert!(
            t.windows(8).any(|w| w == callback.to_le_bytes()),
            "the callback is an immediate"
        );
        assert!(
            t.windows(8).any(|w| w == original.to_le_bytes()),
            "the original is an immediate"
        );
        assert_eq!(&t[t.len() - 2..], &[0xFF, 0xE0], "ends in jmp rax");
        // 49 89 CA/D2 is the 32-bit thunk's write-back; it must not appear.
        assert!(
            !t.windows(3).any(|w| w == [0x49, 0x89, 0xCA] || w == [0x49, 0x89, 0xD2]),
            "no write-back into rcx or rdx"
        );
        assert!(
            !t.windows(3).any(|w| w == [0x49, 0xC1, 0xEA] || w == [0x49, 0xC1, 0xE2]),
            "no upper-half juggling"
        );
        assert_eq!(t[0..6], [0x51, 0x52, 0x41, 0x50, 0x41, 0x51], "four full-width pushes");
        assert_eq!(t[6..10], [0x48, 0x83, 0xEC, 0x68], "same frame as the 32-bit thunk");
    }

    /// The RAX-form prologue is ten bytes and the unwind data must describe it.
    #[test]
    fn the_pointer_thunk_prologue_matches_the_unwind_info() {
        let t = pointer_thunk_code(1, 2, 0, 1);
        // The unwind data covers the pushes and the frame allocation only; the
        // xmm stores after them are outside the declared prologue, as in the
        // 32-bit thunk, which is why UNWIND fits both.
        assert_eq!(UNWIND[1] as usize, 10, "prologue: six push bytes and a 4-byte sub");
        assert_eq!(t[6..10], [0x48, 0x83, 0xEC, 0x68], "sub rsp, 0x68 inside the prologue");
        assert_eq!(UNWIND[2], 5, "five unwind codes: four pushes and the frame");
    }

    use super::*;

    #[test]
    fn a_target_is_an_rva_and_an_argument() {
        assert_eq!(parse_target("0x3854C0"), Some((0x3854C0, 0)));
        assert_eq!(parse_target("3854c0,1"), Some((0x3854C0, 1)));
        assert_eq!(parse_target("0"), None);
        assert_eq!(parse_target("0x3854C0,2"), None);
        assert_eq!(parse_target("nonsense"), None);
    }

    #[test]
    fn targets_are_a_list() {
        assert_eq!(parse_targets("0x100;0x200,1"), vec![(0x100, 0), (0x200, 1)]);
        assert_eq!(parse_targets("0x100;;zz"), vec![(0x100, 0)]);
        // "bad" is hex, so it is a target like any other.
        assert_eq!(parse_targets("bad"), vec![(0xBAD, 0)]);
        assert!(parse_targets("nothing").is_empty());
    }

    #[test]
    fn remap_pairs_are_hex_and_skip_no_ops() {
        let pairs = parse_remaps("0xE472B687:0x9CB9BCC6, 0xD7C0CDFF:0x9CB9BCC6,0x1:0x1");
        assert_eq!(pairs, vec![(0xE472_B687, 0x9CB9_BCC6), (0xD7C0_CDFF, 0x9CB9_BCC6)]);
        assert!(parse_remaps("").is_empty());
        assert!(parse_remaps("junk").is_empty());
    }

    #[test]
    fn the_thunk_moves_the_right_argument() {
        let a = thunk_code(0x1111_2222_3333_4444, 0x5555_6666_7777_8888, 0, 0x3854C0);
        let b = thunk_code(0x1111_2222_3333_4444, 0x5555_6666_7777_8888, 1, 0x3854C0);
        // Arg 1 needs one extra instruction: mov ecx, edx before the call.
        assert_eq!(b.len(), a.len() + 2);
        // Both start by saving rcx, rdx, r8, r9 and end by jumping to the original.
        assert_eq!(&a[..6], &[0x51, 0x52, 0x41, 0x50, 0x41, 0x51]);
        assert_eq!(&a[a.len() - 2..], &[0xFF, 0xE0]);
        // The frame is 0x68, which is what the unwind data says.
        assert!(a.windows(4).any(|w| w == [0x48, 0x83, 0xEC, 0x68]));
    }

    #[test]
    fn the_thunk_keeps_the_upper_half_of_the_argument() {
        for (arg, mov_op) in [(0u8, 0xCAu8), (1, 0xD2)] {
            let t = thunk_code(0x1111, 0x2222, arg, 7);
            // mov r10, rcx|rdx; shr r10, 32; shl r10, 32 ... or rcx|rdx, r10
            assert!(t.windows(3).any(|w| w == [0x49, 0x89, mov_op]), "arg {arg} saves the full register");
            assert!(t.windows(4).any(|w| w == [0x49, 0xC1, 0xEA, 0x20]));
            assert!(t.windows(3).any(|w| w == [0x4C, 0x09, if arg == 0 { 0xD1 } else { 0xD2 }]));
            // The answer is written into the low half only.
            assert!(t.windows(2).any(|w| w == [0x89, if arg == 0 { 0xC1 } else { 0xC2 }]));
        }
    }

    #[test]
    fn the_thunk_carries_its_tag() {
        let t = thunk_code(0x1111, 0x2222, 0, 0x3854C0);
        let at = t.windows(5).position(|w| w[0] == 0xBA && w[1..] == [0xC0, 0x54, 0x38, 0x00]);
        assert!(at.is_some(), "mov edx, tag is in the thunk");
    }
}
