//! `LARP_SAVE_PROBE=1`, diagnostics: which of the title's code reads a save
//! after it is loaded. The big blob a read hands the title is guarded
//! (`PAGE_GUARD`); every access to it stops once, and the code that made it
//! is written down (its address, the argument registers, the image addresses
//! on its stack). A copy of the whole blob (a call with a source in the
//! range and a length near its size) moves the guard to the copy, a moment
//! later, so the trail goes on to the code that takes the data apart.
//!
//! The guard is put back after the access (one instruction later, by the
//! trap flag), so a loop over the data is seen at each new instruction
//! address, up to [`MAX_SITES`] of them.

use std::cell::Cell;
use std::collections::BTreeSet;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use windows_sys::Win32::System::Diagnostics::Debug::{
    AddVectoredExceptionHandler, EXCEPTION_CONTINUE_EXECUTION, EXCEPTION_CONTINUE_SEARCH, EXCEPTION_POINTERS,
};
use windows_sys::Win32::System::Memory::{PAGE_GUARD, PAGE_PROTECTION_FLAGS, VirtualProtect};

const PAGE: usize = 0x1000;
/// Instruction addresses written down, in all.
const MAX_SITES: usize = 150;
/// The save header the title reads field by field; accesses to it are not written down.
const HEADER: usize = 0x170;
/// Ranges followed (the blob and its copies).
const MAX_RANGES: usize = 6;
const GUARD_VIOLATION: i32 = 0x8000_0001_u32 as i32;
const SINGLE_STEP: i32 = 0x8000_0004_u32 as i32;

struct Range {
    start: usize,
    len: usize,
    what: String,
}

static RANGES: Mutex<Vec<Range>> = Mutex::new(Vec::new());
static SITES: Mutex<BTreeSet<u64>> = Mutex::new(BTreeSet::new());
static LOGGED: AtomicUsize = AtomicUsize::new(0);
/// The title copied the first blob; the first is no longer guarded again after that.
static COPIED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Where the title copies the blob to, until the copy returns.
static PENDING: AtomicUsize = AtomicUsize::new(0);
static PENDING_LEN: AtomicUsize = AtomicUsize::new(0);
/// The first blob guarded.
static FIRST: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    /// The page to guard again after this thread's next instruction.
    static REARM: Cell<usize> = const { Cell::new(0) };
}

pub fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("LARP_SAVE_PROBE").is_some_and(|v| v == "1"))
}

fn guard_page(page: usize) {
    let mut old: PAGE_PROTECTION_FLAGS = 0;
    // SAFETY: changes the protection of one committed page of the title's memory.
    unsafe {
        if VirtualProtect(page as *const _, PAGE, windows_sys::Win32::System::Memory::PAGE_READWRITE, &mut old) != 0 {
            let mut again = 0;
            VirtualProtect(page as *const _, PAGE, (old & !PAGE_GUARD) | PAGE_GUARD, &mut again);
        }
    }
}

fn find(addr: usize) -> Option<(usize, usize, String)> {
    let ranges = RANGES.lock().unwrap_or_else(|e| e.into_inner());
    ranges.iter().find(|r| addr >= r.start & !(PAGE - 1) && addr < (r.start + r.len).next_multiple_of(PAGE)).map(|r| (r.start, r.len, r.what.clone()))
}

/// Guards `[start, start + len)`, named `what`.
pub fn arm(start: usize, len: usize, what: String) {
    if start == 0 || len == 0 {
        return;
    }
    install();
    {
        let mut ranges = RANGES.lock().unwrap_or_else(|e| e.into_inner());
        if ranges.len() >= MAX_RANGES || ranges.iter().any(|r| r.start == start) {
            return;
        }
        if ranges.is_empty() {
            FIRST.store(start, Relaxed);
        }
        ranges.push(Range { start, len, what: what.clone() });
    }
    tracing::info!(start = format!("{start:#x}"), len, what, "save probe: guarded");
    let mut page = start & !(PAGE - 1);
    while page < start + len {
        guard_page(page);
        page += PAGE;
    }
}

fn install() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    // SAFETY: the handler only acts on guard and single-step exceptions of our pages.
    ONCE.call_once(|| unsafe {
        AddVectoredExceptionHandler(1, Some(on_exception));
    });
}

unsafe extern "system" fn on_exception(info: *mut EXCEPTION_POINTERS) -> i32 {
    // SAFETY: the system passes the exception being dispatched and the thread's context.
    let (record, context) = unsafe { (&*(*info).ExceptionRecord, &mut *(*info).ContextRecord) };
    match record.ExceptionCode {
        SINGLE_STEP => {
            // The hardware breakpoint on the copy's return: the copy is whole now.
            if context.Dr6 & 1 != 0 && PENDING.load(Relaxed) != 0 {
                let dst = PENDING.swap(0, Relaxed);
                context.Dr7 &= !1;
                context.Dr0 = 0;
                context.Dr6 = 0;
                let len = PENDING_LEN.load(Relaxed);
                arm(dst, len, "the title's load buffer (copy of the save blob)".to_owned());
                return EXCEPTION_CONTINUE_EXECUTION;
            }
            let page = REARM.with(|r| r.replace(0));
            if page == 0 {
                return EXCEPTION_CONTINUE_SEARCH;
            }
            guard_page(page);
            EXCEPTION_CONTINUE_EXECUTION
        }
        GUARD_VIOLATION => {
            let addr = record.ExceptionInformation[1];
            let Some((start, len, what)) = find(addr) else {
                return EXCEPTION_CONTINUE_SEARCH;
            };
            let inside = addr >= start && addr < start + len;
            let rip = context.Rip;
            let new_site = inside && addr - start >= HEADER && SITES.lock().unwrap_or_else(|e| e.into_inner()).insert(rip);
            let logged = LOGGED.load(Relaxed);
            if new_site && logged < MAX_SITES {
                LOGGED.fetch_add(1, Relaxed);
                let mut callers = Vec::new();
                for i in 0..96 {
                    // SAFETY: the faulting thread's stack, read below its top.
                    let v = unsafe { ((context.Rsp as usize + i * 8) as *const usize).read() };
                    let place = larp_loader::locate(v);
                    if place.contains("larp-image") && callers.len() < 10 {
                        callers.push(place);
                    }
                }
                tracing::info!(
                    at = %larp_loader::locate(rip as usize),
                    what,
                    offset = addr - start,
                    write = record.ExceptionInformation[0],
                    rcx = format!("{:#x}", context.Rcx),
                    rdx = format!("{:#x}", context.Rdx),
                    r8 = format!("{:#x}", context.R8),
                    r9 = format!("{:#x}", context.R9),
                    stack = callers.join(" < "),
                    "save probe: read"
                );
            }
            // The title's copy of the loaded blob (`memcpy([rbp+0x650], data, size)`
            // called at image+0x28d35b4, returning to +0x28d35b9): its rbp is the
            // caller's inside the C runtime's memcpy. Followed once.
            if inside && !COPIED.load(Relaxed) && !larp_loader::locate(rip as usize).contains("larp-image") {
                let back = (0..16).find_map(|i| {
                    // SAFETY: the faulting thread's stack, read below its top.
                    let v = unsafe { ((context.Rsp as usize + i * 8) as *const usize).read() };
                    larp_loader::locate(v).ends_with("+0x28d35b9").then_some(v)
                });
                if let Some(back) = back
                    && !COPIED.swap(true, Relaxed)
                {
                    // SAFETY: the caller's frame object, live during its call.
                    let dst = unsafe { ((context.Rbp as usize + 0x650) as *const usize).read() };
                    tracing::info!(what, dst = format!("{dst:#x}"), len, "save probe: copy");
                    // An execute breakpoint (debug register 0) where the copy returns.
                    PENDING.store(dst, Relaxed);
                    PENDING_LEN.store(len, Relaxed);
                    context.Dr0 = back as u64;
                    context.Dr7 = (context.Dr7 & !0xF_0003) | 1;
                }
            }
            if LOGGED.load(Relaxed) < MAX_SITES && !(COPIED.load(Relaxed) && start == FIRST.load(Relaxed)) {
                REARM.with(|r| r.set(addr & !(PAGE - 1)));
                context.EFlags |= 0x100;
            }
            EXCEPTION_CONTINUE_EXECUTION
        }
        _ => EXCEPTION_CONTINUE_SEARCH,
    }
}
