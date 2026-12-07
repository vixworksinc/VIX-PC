//! `LARP_SAVE_EDIT=1`: the title's story save, unpacked and replaceable.
//!
//! The title loads a save as: checksums, a check over the data, an XOR
//! keystream, padding, then an LZ4 block (`LZ4_decompress_safe(src, dst,
//! src_size, dst_capacity)` at image+0x2220A50, called only by the save
//! code). A breakpoint on that function's first instruction sees the data
//! packed but no longer locked:
//!
//! * every story save loaded is unpacked here too and written to
//!   `%LOCALAPPDATA%\VIX-PC\saveedit\load-<bytes>.bin` (export);
//! * while `import.bin` is in that folder, a story save's unpacking is
//!   answered with its bytes instead (import). The title then runs from the
//!   edited data, and its next save is its own, locked and signed as always.
//!
//! The breakpoint is an `int3` over the function's `push r15`, which the
//! handler does itself when it lets the call go on.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use windows_sys::Win32::System::Diagnostics::Debug::{
    AddVectoredExceptionHandler, EXCEPTION_CONTINUE_EXECUTION, EXCEPTION_CONTINUE_SEARCH, EXCEPTION_POINTERS,
    FlushInstructionCache,
};
use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, PAGE_PROTECTION_FLAGS, VirtualProtect};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

const LZ4_RVA: usize = 0x222_0A50;
/// `push r15; push r14`, the function's first bytes in this build.
const PROLOGUE: [u8; 4] = [0x41, 0x57, 0x41, 0x56];
/// Smaller packed blobs (the profile, settings) are left alone.
const STORY_MIN: usize = 100_000;
const BREAKPOINT: i32 = 0x8000_0003_u32 as i32;

static AT: AtomicUsize = AtomicUsize::new(0);

pub fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("LARP_SAVE_EDIT").is_some_and(|v| v == "1"))
}

fn dir() -> Option<PathBuf> {
    let d = PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("VIX-PC").join("saveedit");
    std::fs::create_dir_all(&d).ok()?;
    Some(d)
}

/// Puts the breakpoint in, once, if the image is the build it was found in.
pub fn install() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let Some(base) = crate::runtime::main_image() else { return };
        let at = base + LZ4_RVA;
        // SAFETY: four bytes of the mapped image's code.
        let bytes = unsafe { std::slice::from_raw_parts(at as *const u8, 4) };
        if bytes != PROLOGUE {
            tracing::warn!(?bytes, "save edit: not the build it knows; left off");
            return;
        }
        // SAFETY: the handler is in place before the byte that raises it.
        unsafe { AddVectoredExceptionHandler(1, Some(on_exception)) };
        AT.store(at, Relaxed);
        let mut old: PAGE_PROTECTION_FLAGS = 0;
        // SAFETY: one byte of the image's code, its protection put back after.
        unsafe {
            if VirtualProtect(at as *const _, 1, PAGE_EXECUTE_READWRITE, &mut old) != 0 {
                (at as *mut u8).write_volatile(0xCC);
                let mut again = 0;
                VirtualProtect(at as *const _, 1, old, &mut again);
                FlushInstructionCache(GetCurrentProcess(), at as *const _, 1);
            }
        }
        tracing::info!(folder = ?dir(), "save edit: on (story saves are written out as they load; import.bin replaces them)");
    });
}

/// An LZ4 block, unpacked (at most `cap` bytes), or `None` if it is not one.
fn lz4(src: &[u8], cap: usize) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(cap);
    let mut i = 0;
    while i < src.len() {
        let token = src[i];
        i += 1;
        let mut lit = (token >> 4) as usize;
        if lit == 15 {
            loop {
                let b = *src.get(i)?;
                i += 1;
                lit += b as usize;
                if b != 255 {
                    break;
                }
            }
        }
        out.extend_from_slice(src.get(i..i + lit)?);
        i += lit;
        if i >= src.len() {
            break;
        }
        let offset = u16::from_le_bytes([*src.get(i)?, *src.get(i + 1)?]) as usize;
        i += 2;
        if offset == 0 || offset > out.len() {
            return None;
        }
        let mut len = (token & 15) as usize;
        if len == 15 {
            loop {
                let b = *src.get(i)?;
                i += 1;
                len += b as usize;
                if b != 255 {
                    break;
                }
            }
        }
        len += 4;
        let from = out.len() - offset;
        for k in 0..len {
            let b = out[from + k];
            out.push(b);
        }
        if out.len() > cap {
            return None;
        }
    }
    Some(out)
}

unsafe extern "system" fn on_exception(info: *mut EXCEPTION_POINTERS) -> i32 {
    // SAFETY: the system passes the exception being dispatched and the thread's context.
    let (record, context) = unsafe { (&*(*info).ExceptionRecord, &mut *(*info).ContextRecord) };
    let at = AT.load(Relaxed);
    if record.ExceptionCode != BREAKPOINT || at == 0 || context.Rip as usize != at {
        return EXCEPTION_CONTINUE_SEARCH;
    }
    let (src, dst, n, cap) = (context.Rcx as usize, context.Rdx as usize, context.R8 as u32 as i32, context.R9 as u32 as i32);
    if n as usize >= STORY_MIN && cap > 0 && src != 0 && dst != 0 {
        // SAFETY: the call's own source, `n` bytes.
        let packed = unsafe { std::slice::from_raw_parts(src as *const u8, n as usize) };
        if let Some(folder) = dir() {
            let import = folder.join("import.bin");
            if let Ok(data) = std::fs::read(&import) {
                if data.len() <= cap as usize {
                    // SAFETY: the call's destination holds `cap` bytes.
                    unsafe { std::ptr::copy_nonoverlapping(data.as_ptr(), dst as *mut u8, data.len()) };
                    tracing::info!(bytes = data.len(), "save edit: the story save loaded from import.bin");
                    // Return as the function would: the length unpacked.
                    context.Rax = data.len() as u64;
                    // SAFETY: the return address the call pushed.
                    context.Rip = unsafe { (context.Rsp as *const u64).read() };
                    context.Rsp += 8;
                    return EXCEPTION_CONTINUE_EXECUTION;
                }
                tracing::warn!(bytes = data.len(), cap, "save edit: import.bin is larger than the title's buffer; not used");
            }
            match lz4(packed, cap as usize) {
                Some(plain) => {
                    let file = folder.join(format!("load-{}.bin", plain.len()));
                    let _ = std::fs::write(&file, &plain);
                    let _ = std::fs::write(folder.join(format!("load-{}.lz4", plain.len())), packed);
                    tracing::info!(bytes = plain.len(), file = %file.display(), "save edit: story save written out");
                }
                None => tracing::warn!(n, "save edit: not an LZ4 block as expected"),
            }
        }
    }
    // The instruction the breakpoint stands on: push r15.
    context.Rsp -= 8;
    // SAFETY: the thread's stack, one slot below its top.
    unsafe { (context.Rsp as *mut u64).write(context.R15) };
    context.Rip += 2;
    EXCEPTION_CONTINUE_EXECUTION
}
