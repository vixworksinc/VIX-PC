//! A sampling profile of threads of ours (`VICTORY_SAMPLE=<file>`; VIX-PC).
//!
//! The timeline says which of our spans a frame waits for; it does not say
//! which functions inside them take the time. About a thousand times a
//! second a thread of its own suspends each thread asked for, reads where it
//! is and unwinds nine callers, and resumes it. Every ten seconds the counts
//! go to `<file>`: one line a place, most first: the count, the thread's
//! name, then each frame as `victory+<offset>` (the program, at its preferred
//! base) or `<module>+<offset>`. The offsets are named afterwards from the
//! program's symbols. Without the variable nothing is made.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use windows_sys::Win32::Foundation::{CloseHandle, DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE, HMODULE};
use windows_sys::Win32::System::Diagnostics::Debug::{
    CONTEXT, CONTEXT_CONTROL_AMD64, CONTEXT_INTEGER_AMD64, GetThreadContext, RtlLookupFunctionEntry, RtlVirtualUnwind,
    UNW_FLAG_NHANDLER,
};
use windows_sys::Win32::System::LibraryLoader::{
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, GetModuleFileNameW,
    GetModuleHandleExW, GetModuleHandleW,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetCurrentThread, ResumeThread, SuspendThread};

/// Frames kept a sample: where it is and three callers.
const DEPTH: usize = 10;

struct Watched {
    name: &'static str,
    handle: usize,
}

#[derive(Default)]
struct Counts {
    by_place: HashMap<(usize, [usize; DEPTH]), u64>,
    samples: u64,
}

fn file() -> Option<&'static std::path::Path> {
    static FILE: OnceLock<Option<std::path::PathBuf>> = OnceLock::new();
    FILE.get_or_init(|| std::env::var_os("VICTORY_SAMPLE").filter(|v| !v.is_empty()).map(Into::into)).as_deref()
}

static WATCHED: Mutex<Vec<Watched>> = Mutex::new(Vec::new());
/// Thread ids watched already (by [`watch_this`] or the scan of them all).
static SEEN: Mutex<Option<std::collections::HashSet<u32>>> = Mutex::new(None);
static COUNTS: Mutex<Option<Counts>> = Mutex::new(None);

/// Asks for the calling thread to be sampled, under `name` (once a thread).
pub(crate) fn watch_this(name: &'static str) {
    if file().is_none() {
        return;
    }
    let mut handle: HANDLE = std::ptr::null_mut();
    // SAFETY: a real handle to the calling thread, for the sampler to suspend.
    let ok = unsafe {
        DuplicateHandle(GetCurrentProcess(), GetCurrentThread(), GetCurrentProcess(), &mut handle, 0, 0, DUPLICATE_SAME_ACCESS)
    };
    if ok == 0 {
        return;
    }
    // SAFETY: the calling thread's id.
    let tid = unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() };
    SEEN.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(Default::default).insert(tid);
    WATCHED.lock().unwrap_or_else(|e| e.into_inner()).push(Watched { name, handle: handle as usize });
    start();
}

fn start() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        let _ = std::thread::Builder::new().name("victory-sampler".into()).spawn(|| {
            let mut last_write = std::time::Instant::now();
            // Made here, once: nothing may take the heap's lock while a thread is
            // suspended, which may hold it (the first version froze the game so).
            let mut context: Box<Aligned> = Box::new(Aligned(unsafe { std::mem::zeroed() }));
            // (`VICTORY_SAMPLE_AFTER_S`: nothing is counted before so many seconds,
            // so that the menus and the world's loading are left out.)
            let began = std::time::Instant::now();
            let after = std::env::var("VICTORY_SAMPLE_AFTER_S").ok().and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(0);
            let mut last_scan: Option<std::time::Instant> = None;
            loop {
                std::thread::sleep(std::time::Duration::from_millis(1));
                if began.elapsed().as_secs() < after {
                    continue;
                }
                if all_threads() && last_scan.is_none_or(|t| t.elapsed().as_secs() >= 1) {
                    last_scan = Some(std::time::Instant::now());
                    watch_the_rest();
                }
                let watched: Vec<(usize, &'static str)> =
                    WATCHED.lock().unwrap_or_else(|e| e.into_inner()).iter().map(|w| (w.handle, w.name)).collect();
                for (i, (handle, _)) in watched.iter().enumerate() {
                    if let Some(frames) = sample(*handle as HANDLE, &mut context) {
                        let mut counts = COUNTS.lock().unwrap_or_else(|e| e.into_inner());
                        let counts = counts.get_or_insert_with(Counts::default);
                        *counts.by_place.entry((i, frames)).or_default() += 1;
                        counts.samples += 1;
                    }
                }
                if last_write.elapsed().as_secs() >= 10 {
                    last_write = std::time::Instant::now();
                    let names: Vec<&'static str> = watched.iter().map(|w| w.1).collect();
                    write(&names);
                }
            }
        });
        tracing::info!(file = %file().map_or(String::new(), |f| f.display().to_string()), "threads of ours are sampled (VICTORY_SAMPLE)");
    });
}

/// Whether every thread of the process is sampled (`VICTORY_SAMPLE_ALL=1`),
/// the title's own too, not only those asked for.
fn all_threads() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_SAMPLE_ALL").is_some_and(|v| v == "1"))
}

/// Adds the process's threads not watched yet, under their description (or
/// "title" without one). Runs on the sampler's thread with nothing suspended.
fn watch_the_rest() {
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
    };
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcessId, GetCurrentThreadId, GetThreadDescription, OpenThread, THREAD_GET_CONTEXT,
        THREAD_QUERY_LIMITED_INFORMATION, THREAD_SUSPEND_RESUME,
    };
    static NAMES: Mutex<Option<HashMap<String, &'static str>>> = Mutex::new(None);
    // SAFETY: plain snapshot of this process's threads.
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if snap.is_null() || snap as isize == -1 {
            return;
        }
        let me = GetCurrentProcessId();
        let sampler = GetCurrentThreadId();
        let mut entry: THREADENTRY32 = std::mem::zeroed();
        entry.dwSize = size_of::<THREADENTRY32>() as u32;
        let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
        let seen = seen.get_or_insert_with(Default::default);
        let mut more = Thread32First(snap, &mut entry) != 0;
        while more {
            let tid = entry.th32ThreadID;
            if entry.th32OwnerProcessID == me && tid != sampler && seen.insert(tid) {
                let handle =
                    OpenThread(THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT | THREAD_QUERY_LIMITED_INFORMATION, 0, tid);
                if !handle.is_null() {
                    let mut text: windows_sys::core::PWSTR = std::ptr::null_mut();
                    let mut name = String::new();
                    if GetThreadDescription(handle, &mut text) >= 0 && !text.is_null() {
                        let mut n = 0;
                        while *text.add(n) != 0 {
                            n += 1;
                        }
                        name = String::from_utf16_lossy(std::slice::from_raw_parts(text, n));
                        windows_sys::Win32::Foundation::LocalFree(text.cast());
                    }
                    let mut watched = WATCHED.lock().unwrap_or_else(|e| e.into_inner());
                    // Threads asked for by name already are left to that.
                    if !name.is_empty() && watched.iter().any(|w| w.name == name) {
                        CloseHandle(handle);
                    } else {
                        if name.is_empty() {
                            name = "title".into();
                        }
                        let mut names = NAMES.lock().unwrap_or_else(|e| e.into_inner());
                        let names = names.get_or_insert_with(Default::default);
                        let len = names.len();
                        let fixed: &'static str = match names.get(&name) {
                            Some(s) => s,
                            None if len < 256 => {
                                let s: &'static str = Box::leak(name.clone().into_boxed_str());
                                names.insert(name, s);
                                s
                            }
                            None => "other",
                        };
                        watched.push(Watched { name: fixed, handle: handle as usize });
                    }
                }
            }
            more = Thread32Next(snap, &mut entry) != 0;
        }
        CloseHandle(snap);
    }
}

/// Where the thread is, and nine callers (0 where the unwind stopped).
fn sample(thread: HANDLE, context: &mut Aligned) -> Option<[usize; DEPTH]> {
    // SAFETY: a handle of ours; the thread is resumed below whatever happens.
    if unsafe { SuspendThread(thread) } == u32::MAX {
        return None;
    }
    // Nothing below allocates or takes a lock of ours until the resume.
    context.0 = unsafe { std::mem::zeroed() };
    context.0.ContextFlags = CONTEXT_CONTROL_AMD64 | CONTEXT_INTEGER_AMD64;
    // SAFETY: an aligned CONTEXT of ours for a suspended thread.
    let got = unsafe { GetThreadContext(thread, &mut context.0) } != 0;
    let mut frames = [0usize; DEPTH];
    if got {
        let c = &mut context.0;
        for (depth, frame) in frames.iter_mut().enumerate() {
            let pc = c.Rip;
            if pc == 0 {
                break;
            }
            *frame = pc as usize;
            let mut base = 0u64;
            // SAFETY: looks up the unwind data of the code at `pc`.
            let entry = unsafe { RtlLookupFunctionEntry(pc, &mut base, std::ptr::null_mut()) };
            if entry.is_null() {
                // Only where it was stopped can code without unwind data be
                // taken for a leaf; deeper, a guess could read anywhere.
                if depth > 0 {
                    break;
                }
                // A leaf: the return address is at the top of the stack.
                // SAFETY: the suspended thread's own stack, in this process.
                c.Rip = unsafe { *(c.Rsp as *const u64) };
                c.Rsp += 8;
            } else {
                let mut handler_data = std::ptr::null_mut();
                let mut frame_pointer = 0u64;
                // SAFETY: unwinds one frame of the suspended thread's context.
                unsafe {
                    RtlVirtualUnwind(
                        UNW_FLAG_NHANDLER,
                        base,
                        pc,
                        entry,
                        c,
                        &mut handler_data,
                        &mut frame_pointer,
                        std::ptr::null_mut(),
                    );
                }
            }
        }
    }
    // SAFETY: suspended above.
    unsafe { ResumeThread(thread) };
    got.then_some(frames)
}

#[repr(C, align(16))]
struct Aligned(CONTEXT);

/// The program's own base, and its preferred one (where the symbols put it).
fn program_base() -> usize {
    // SAFETY: the process's own module.
    unsafe { GetModuleHandleW(std::ptr::null()) as usize }
}

/// `victory+<offset>` for the program, `<module>+<offset>` for another.
fn place(at: usize, modules: &mut HashMap<usize, String>) -> String {
    if at == 0 {
        return "-".into();
    }
    let mut module: HMODULE = std::ptr::null_mut();
    // SAFETY: looks up the module holding `at`, without a reference.
    let ok = unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            at as *const u16,
            &mut module,
        )
    };
    if ok == 0 {
        return format!("?{at:#x}");
    }
    let base = module as usize;
    if base == program_base() {
        return format!("victory+{:#x}", at - base);
    }
    let name = modules.entry(base).or_insert_with(|| {
        let mut buf = [0u16; 260];
        // SAFETY: room for the name.
        let n = unsafe { GetModuleFileNameW(module, buf.as_mut_ptr(), buf.len() as u32) } as usize;
        let path = String::from_utf16_lossy(&buf[..n]);
        path.rsplit('\\').next().unwrap_or("?").to_owned()
    });
    format!("{name}+{:#x}", at - base)
}

fn write(names: &[&'static str]) {
    let Some(file) = file() else { return };
    let (entries, samples) = {
        let counts = COUNTS.lock().unwrap_or_else(|e| e.into_inner());
        let Some(counts) = counts.as_ref() else { return };
        let mut entries: Vec<((usize, [usize; DEPTH]), u64)> = counts.by_place.iter().map(|(k, v)| (*k, *v)).collect();
        entries.sort_unstable_by(|a, b| b.1.cmp(&a.1));
        entries.truncate(4000);
        (entries, counts.samples)
    };
    let mut modules = HashMap::new();
    let mut text = format!("{samples} samples\n");
    for ((thread, frames), count) in entries {
        let name = names.get(thread).copied().unwrap_or("?");
        let places: Vec<String> = frames.iter().map(|&f| place(f, &mut modules)).collect();
        text.push_str(&format!("{count} {name} {}\n", places.join(" ")));
    }
    let _ = std::fs::write(file, text);
}

/// Lets go of the handles (not needed before the process ends).
#[allow(dead_code)]
pub(crate) fn stop() {
    for w in WATCHED.lock().unwrap_or_else(|e| e.into_inner()).drain(..) {
        // SAFETY: a handle of ours.
        unsafe { CloseHandle(w.handle as HANDLE) };
    }
}

/// [`watch_this`], once for the calling thread (for a title's thread seen at
/// a call of ours).
pub(crate) fn watch_once(name: &'static str) {
    if file().is_none() {
        return;
    }
    thread_local! {
        static WATCHED_HERE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    if !WATCHED_HERE.with(|w| w.replace(true)) {
        watch_this(name);
    }
}
