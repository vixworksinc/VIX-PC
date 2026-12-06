//! The FurrVI command channel: `shvi\trainer_cmd.txt`.
//!
//! FurrVI's menu does not call natives for its features. It writes feature ids
//! to a command file and SHVI's tested trainer (`shvi\plugins\trainer.asi`)
//! reads and deletes it every half second, then runs the feature itself:
//!
//! ```text
//! player.bringsecond
//! veh.repair
//! call SET_PLAYER_MODEL i:0 i:... b:0
//! ```
//!
//! That is why every FurrVI feature works while hand-rolled native calls do
//! not. BunsMod uses the same channel, so an entry here behaves exactly like
//! the same entry in FurrVI's menu.

use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock};

static QUEUE: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());
static GAME_DIR: OnceLock<String> = OnceLock::new();

/// The folder that holds `game_scarlett_master.exe`; the channel lives in its
/// `shvi` subfolder. Call once at startup.
pub fn set_game_dir(dir: &str) {
    let _ = GAME_DIR.set(dir.to_owned());
}

/// Queues one SHVI trainer line (`<feature> [on|off|number]`, or `call ...`).
pub fn send(line: &str) {
    let line = line.trim();
    if line.is_empty() {
        return;
    }
    if let Ok(mut q) = QUEUE.lock() {
        q.push_back(line.to_owned());
    }
}

/// Writes the queue once SHVI has consumed the previous file. SHVI polls every
/// 500 ms, so a batch must be left alone until it disappears.
pub fn tick() {
    let Some(dir) = GAME_DIR.get() else { return };
    let path = std::path::Path::new(dir).join("shvi").join("trainer_cmd.txt");
    if path.exists() {
        return;
    }
    let body = match QUEUE.lock() {
        Ok(mut q) if !q.is_empty() => q.drain(..).fold(String::new(), |mut s, line| {
            s.push_str(&line);
            s.push_str("\r\n");
            s
        }),
        _ => return,
    };
    let lines = body.lines().count();
    match std::fs::write(&path, body) {
        Ok(()) => crate::scan::log(&format!("shvi: sent {lines} command(s)")),
        Err(err) => crate::scan::log(&format!("shvi: cannot write {}: {err}", path.display())),
    }
}
