//! Camera probe (Menu Settings > Diagnostics): finds two things no name table has yet.
//!
//! 1. Where the arcade game's level is in the world. While an arcade game plays, its
//!    camera looks at a real 3D place. When the camera is far from the player, the probe
//!    remembers where it is; Teleport > Go to the arcade level then takes the player there
//!    (through the game's own teleport).
//! 2. Which camera call holds the first-person view. Once a second it logs the camera's
//!    place and turn and the answers of the camera namespace's unnamed getters that take
//!    nothing and return a number or yes/no (reads only), so a log taken while switching
//!    views shows which one follows the view.
//!
//! Costs nothing while off.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::menu::{self, Entry};

/// The camera this far from the player is looking at some other place, metres.
const AWAY: f32 = 300.0;
const EVERY: Duration = Duration::from_secs(1);

/// Read-only camera getters: (name, what it returns).
const GETTERS: &[(&str, Ret)] = &[
    ("IS_FIRST_PERSON_AIM_CAM_ACTIVE", Ret::Bool),
    ("_0x1E39988B8EE0911D", Ret::Int),
    ("_0xC632EEABCBB403C9", Ret::Int),
    ("_0x6E4F3215992D8BC6", Ret::Int),
    ("_0xDC063390A9407E47", Ret::Bool),
    ("_0x4772AFEDF55520CC", Ret::Bool),
    ("_0x3D5707022479A126", Ret::Bool),
    ("_0x6BA55EF6A2A154F5", Ret::Bool),
    ("_0x8F2AF5909D142522", Ret::Float),
    ("_0x5C1AA3DF0CD60C71", Ret::Float),
];

#[derive(Clone, Copy)]
enum Ret {
    Int,
    Bool,
    Float,
}

struct State {
    last: Option<Instant>,
    line: String,
}

static STATE: Mutex<State> = Mutex::new(State { last: None, line: String::new() });
static ASKED_GO: Mutex<bool> = Mutex::new(false);

fn spot_path() -> std::path::PathBuf {
    menu::root_dir().join("arcade-level.txt")
}

/// The remembered arcade level spot, if one was seen.
fn saved_spot() -> Option<[f32; 3]> {
    let text = std::fs::read_to_string(spot_path()).ok()?;
    let v: Vec<f32> = text.split_whitespace().filter_map(|s| s.parse().ok()).collect();
    (v.len() == 3 && v.iter().all(|f| f.is_finite())).then(|| [v[0], v[1], v[2]])
}

pub fn install(menu: &mut menu::Menu) {
    if let Some(page) = menu.pages.iter_mut().find(|p| p.name == "Diagnostics") {
        page.entries.push(Entry::Toggle("camprobe.on"));
        page.entries.push(Entry::Readout("camprobe.status"));
    }
    crate::more::add_rows(menu, "Teleport", Some(Entry::Action("more.second.bring")), &[Entry::Action("camprobe.go")]);
    menu.set_readout(
        "camprobe.status",
        match saved_spot() {
            Some(p) => format!("arcade level seen at {:.0} {:.0} {:.0}", p[0], p[1], p[2]),
            None => "switch on, then play an arcade game for a minute".to_owned(),
        },
    );
}

pub(crate) fn label(name: &str) -> Option<&'static str> {
    Some(match name {
        "camprobe.on" => "Camera probe",
        "camprobe.status" => "Probe",
        "camprobe.go" => "Go to the arcade level",
        _ => return None,
    })
}

pub(crate) fn hint(entry: &Entry) -> Option<&'static str> {
    Some(match entry {
        Entry::Toggle("camprobe.on") => "Logs the camera each second; play an arcade game to find its level",
        Entry::Action("camprobe.go") => "Walk the arcade game's level (found with the camera probe first)",
        _ => return None,
    })
}

/// Present thread.
pub fn tick() {
    if menu::visible() && menu::global().take_action("camprobe.go") {
        *ASKED_GO.lock().unwrap_or_else(|e| e.into_inner()) = true;
    }
}

/// Script thread.
pub fn script_thread_tick(image: usize) {
    if image == 0 {
        return;
    }
    if std::mem::take(&mut *ASKED_GO.lock().unwrap_or_else(|e| e.into_inner())) {
        let line = match saved_spot() {
            None => "Go to the arcade level: not found yet (Diagnostics > Camera probe, then play an arcade game)".to_owned(),
            Some(p) if crate::pedpool::teleport_player(image, [p[0], p[1], p[2] + 1.0]) => {
                format!("Go to the arcade level: going to {:.0} {:.0} {:.0}", p[0], p[1], p[2])
            }
            Some(_) => "Go to the arcade level: the game's teleport did not match this version".to_owned(),
        };
        crate::scan::log(&format!("camprobe: {line}"));
        menu::set_readout("more.status", line.clone());
        menu::notify(line);
    }
    if !menu::toggle("camprobe.on") {
        return;
    }
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    if state.last.is_some_and(|at| now.duration_since(at) < EVERY) {
        return;
    }
    state.last = Some(now);
    let cam = crate::pedpool::camera_pos(image);
    let rot = crate::pedpool::camera_rot(image);
    let me = crate::pedpool::player_ped_ref(image).and_then(|p| crate::pedpool::entity_coords_native(image, p));
    let mut line = String::new();
    for (name, ret) in GETTERS {
        let value = match crate::natives::call(image, name, &mut [], 1) {
            None => "-".to_owned(),
            Some(r) => match ret {
                Ret::Int => format!("{}", r[0] as u32 as i32),
                Ret::Bool => format!("{}", u8::from(r[0] & 0xFF != 0)),
                Ret::Float => format!("{:.2}", f32::from_bits(r[0] as u32)),
            },
        };
        line.push_str(&format!(" {}={value}", name.trim_start_matches("_0x").get(..6).unwrap_or(name)));
    }
    let far = match (cam, me) {
        (Some(c), Some(m)) => ((c[0] - m[0]).powi(2) + (c[1] - m[1]).powi(2) + (c[2] - m[2]).powi(2)).sqrt(),
        _ => 0.0,
    };
    let full = format!(
        "camprobe: cam {} rot {} player {} apart {far:.0} m |{line}",
        fmt3(cam),
        fmt3(rot),
        fmt3(me),
    );
    // Log changes only (and the far camera always), to keep the log small.
    if line != state.line || far > AWAY {
        crate::scan::log(&full);
        state.line = line;
    }
    if far > AWAY && let Some(c) = cam {
        let _ = std::fs::write(spot_path(), format!("{} {} {}", c[0], c[1], c[2]));
        menu::set_readout("camprobe.status", format!("arcade level seen at {:.0} {:.0} {:.0}", c[0], c[1], c[2]));
    }
}

fn fmt3(v: Option<[f32; 3]>) -> String {
    v.map_or("-".to_owned(), |v| format!("{:.1} {:.1} {:.1}", v[0], v[1], v[2]))
}

#[cfg(test)]
mod tests {
    #[test]
    fn its_natives_are_in_the_table() {
        for (need, _) in super::GETTERS {
            assert!(crate::native_ids::NATIVES.iter().any(|(n, ..)| n == need), "{need}");
        }
    }
}
