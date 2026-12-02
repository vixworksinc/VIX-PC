//! Script log: which of the game's scripts start and stop, with the player's own marks in
//! between ("mission started", "passed", "failed"), so the script behind a mission can be
//! told apart. Off until `script.log` is switched on. It only reads: nothing here starts,
//! stops or changes a script.

use std::collections::{BTreeMap, HashMap};
use std::io::Write;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Instant;

use crate::menu;
use crate::natives;

/// How often the running scripts are compared with the last look.
const LOOK_MS: u64 = 1000;
/// A program nobody called for this long counts as quiet.
const QUIET_MS: u64 = 10_000;
/// A function not called for this long is written down again at its next call.
const FUNCTION_QUIET_MS: u64 = 60_000;
/// A bound on the walk over the game's threads.
const MAX_THREADS: usize = 1024;
/// The file stops growing here.
const MAX_BYTES: u64 = 16 << 20;

static ON: AtomicBool = AtomicBool::new(false);
static LAST_LOOK: AtomicU64 = AtomicU64::new(0);
static CALLS: Mutex<Option<HashMap<(usize, u32), u64>>> = Mutex::new(None);
static STATE: Mutex<Option<State>> = Mutex::new(None);

struct State {
    began: Instant,
    /// Thread id -> the hash of its script.
    threads: BTreeMap<u32, u32>,
    /// Program hash -> when it was last called (ms since the log began).
    active: BTreeMap<u32, u64>,
    /// Function (program hash, offset) -> when it was last called.
    functions: BTreeMap<(u32, u32), u64>,
}

fn path() -> std::path::PathBuf {
    menu::root_dir().join("script-log.txt")
}

fn write(lines: &[String]) {
    if lines.is_empty() {
        return;
    }
    let path = path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > MAX_BYTES) {
        return;
    }
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = file.write_all((lines.join("\n") + "\n").as_bytes());
    }
}

/// Called for every script call; costs one load while the log is off.
#[inline]
pub fn note_call(program: usize, offset: u32) {
    if !ON.load(Ordering::Relaxed) {
        return;
    }
    if let Ok(mut calls) = CALLS.lock() {
        *calls.get_or_insert_with(HashMap::new).entry((program, offset)).or_insert(0) += 1;
    }
}

/// A script program the game just loaded.
pub fn note_loaded(hash: u32) {
    if !ON.load(Ordering::Relaxed) {
        return;
    }
    let at = STATE.lock().ok().and_then(|s| s.as_ref().map(|s| s.began.elapsed().as_secs_f32()));
    if let Some(at) = at {
        write(&[format!("{at:9.1}s load   program {hash:08X}")]);
    }
}

/// The player's own mark.
pub fn mark(what: &str) -> String {
    let Ok(state) = STATE.lock() else {
        return "script log: could not mark".to_owned();
    };
    let Some(state) = state.as_ref() else {
        return "script log: switch Script log on first".to_owned();
    };
    let threads: Vec<String> = state.threads.values().map(|h| format!("{h:08X}")).collect();
    let programs: Vec<String> = state.active.keys().map(|h| format!("{h:08X}")).collect();
    write(&[
        format!("{:9.1}s ===== MARK: {what} =====", state.began.elapsed().as_secs_f32()),
        format!("           threads  {}", threads.join(" ")),
        format!("           programs {}", programs.join(" ")),
    ]);
    format!("script log: marked {what}")
}

/// Every thread the game lists, with its script's hash; `None` without the natives.
fn threads(image: usize) -> Option<BTreeMap<u32, u32>> {
    natives::call(image, "SCRIPT_THREAD_ITERATOR_RESET", &mut [], 0)?;
    let mut found = BTreeMap::new();
    for _ in 0..MAX_THREADS {
        let next = natives::call(image, "SCRIPT_THREAD_ITERATOR_GET_NEXT_THREAD_ID", &mut [], 1)?;
        let id = next[0] as u32;
        if id == 0 || found.contains_key(&id) {
            break;
        }
        let hash = natives::call(image, "_GET_HASH_OF_THREAD", &mut [u64::from(id)], 1)?;
        found.insert(id, hash[0] as u32);
    }
    Some(found)
}

/// On a script thread, every tick.
pub fn script_thread_tick(image: usize, now_ms: u64) {
    if now_ms.saturating_sub(LAST_LOOK.load(Ordering::Relaxed)) < LOOK_MS {
        return;
    }
    LAST_LOOK.store(now_ms, Ordering::Relaxed);
    let on = menu::toggle("script.log");
    let was = ON.swap(on, Ordering::Relaxed);
    if !on {
        if was {
            if let Ok(mut state) = STATE.lock() {
                *state = None;
            }
            write(&["--- log off ---".to_owned()]);
            menu::set_readout("script.status", "off");
        }
        return;
    }
    let listed = threads(image);
    let called = CALLS.lock().ok().and_then(|mut c| c.take()).unwrap_or_default();
    let mut lines = Vec::new();
    let Ok(mut guard) = STATE.lock() else {
        return;
    };
    let fresh = guard.is_none();
    let state = guard.get_or_insert_with(|| State {
        began: Instant::now(),
        threads: BTreeMap::new(),
        active: BTreeMap::new(),
        functions: BTreeMap::new(),
    });
    let ms = state.began.elapsed().as_millis() as u64;
    let at = format!("{:9.1}s", ms as f32 / 1000.0);
    let found = listed.is_some();
    if fresh {
        let how = if found { "found" } else { "NOT found (program calls only)" };
        lines.push(format!("--- log on; thread list {how} ---"));
    }
    if let Some(now) = listed {
        for (id, hash) in &now {
            if state.threads.get(id) != Some(hash) {
                lines.push(format!("{at} start  thread {id} script {hash:08X}"));
            }
        }
        for (id, hash) in &state.threads {
            if now.get(id) != Some(hash) {
                lines.push(format!("{at} stop   thread {id} script {hash:08X}"));
            }
        }
        state.threads = now;
    }
    for ((program, offset), count) in called {
        let Some(hash) = crate::scriptvm::program_hash(program) else {
            continue;
        };
        if state.active.insert(hash, ms).is_none() {
            lines.push(format!("{at} active program {hash:08X} ({count} calls)"));
        }
        // A function's first call, and again after a minute without one.
        let last = state.functions.insert((hash, offset), ms);
        if last.is_none_or(|last| ms.saturating_sub(last) > FUNCTION_QUIET_MS) {
            lines.push(format!("{at} func   {hash:08X}+{offset:05X} ({count} calls)"));
        }
    }
    state.active.retain(|hash, last| {
        let keep = ms.saturating_sub(*last) < QUIET_MS;
        if !keep {
            lines.push(format!("{at} quiet  program {hash:08X}"));
        }
        keep
    });
    let status = format!(
        "on: {} scripts{}, {} programs busy",
        state.threads.len(),
        if found { "" } else { " (list not found)" },
        state.active.len()
    );
    drop(guard);
    write(&lines);
    menu::set_readout("script.status", status);
}
