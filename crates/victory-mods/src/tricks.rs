//! This menu's own tricks, built on the game functions the menu already trusts:
//! super jump, slow falling, slow motion while aiming or in big car jumps,
//! rewinding your position, a panic button, car hop and cruise control.
//!
//! The rows sit on the Player, Weapons and Vehicles pages. As everywhere in
//! this crate, the panel only records what was asked; the game's script
//! thread makes the calls ([`script_thread_tick`]). A switch costs nothing
//! while off: each tick only reads the toggles.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::menu::{self, Entry};
use crate::pedpool::{entity_coords_native, player_ped_ref, player_vehicle_guid};

const JUMPS: &[&str] = &["Big", "Huge", "Insane"];
/// Upward speed for [`JUMPS`], metres a second (a normal jump is about 5).
const JUMP_SPEEDS: &[f32] = &[10.0, 16.0, 25.0];
/// Fastest fall with slow falling on, metres a second.
const FEATHER_FALL: f32 = 4.0;
const REWINDS: &[&str] = &["5 s", "10 s", "30 s", "60 s"];
const REWIND_SECONDS: &[usize] = &[5, 10, 30, 60];
/// One remembered spot a second, a minute back.
const REWIND_EVERY: Duration = Duration::from_secs(1);
const REWIND_KEEP: usize = 61;
const CRUISES: &[&str] = &["Speed when switched on", "50 km/h", "80 km/h", "120 km/h", "200 km/h"];
const CRUISE_KMH: &[f32] = &[0.0, 50.0, 80.0, 120.0, 200.0];
/// Game speed while slowed by bullet time or stunt slow motion.
const SLOW: f32 = 0.35;
/// How high a car must be off the ground for stunt slow motion, metres.
const STUNT_HEIGHT: f32 = 3.0;
/// Upward speed a car hop gives, metres a second.
const HOP_SPEED: f32 = 8.0;

/// Held switches: the menu name and the natives it needs.
const SWITCHES: &[(&str, &[&str])] = &[
    ("tricks.superjump", &["IS_PED_JUMPING", "GET_ENTITY_FORWARD_VECTOR", "GET_ENTITY_SPEED", "SET_ENTITY_VELOCITY"]),
    ("tricks.feather", &["IS_PED_FALLING", "SET_ENTITY_VELOCITY"]),
    ("tricks.bullettime", &["IS_PLAYER_FREE_AIMING", "GET_PLAYER_INDEX", "SET_TIME_SCALE"]),
    ("tricks.stuntslowmo", &["IS_ENTITY_IN_AIR", "GET_ENTITY_HEIGHT_ABOVE_GROUND", "SET_TIME_SCALE"]),
    ("tricks.cruise", &["GET_ENTITY_SPEED", "IS_ENTITY_IN_AIR", "SET_VEHICLE_FORWARD_SPEED"]),
];

/// One-off actions: the menu name and the natives it needs.
const ACTIONS: &[(&str, &[&str])] = &[
    ("tricks.rewind", &["SET_ENTITY_COORDS", "SET_ENTITY_HEADING"]),
    (
        "tricks.panic",
        &["CLEAR_PLAYER_WANTED_LEVEL", "GET_ENTITY_MAX_HEALTH", "SET_ENTITY_HEALTH", "STOP_ENTITY_FIRE", "CLEAR_PED_BLOOD_DAMAGE"],
    ),
    ("tricks.hop", &["GET_ENTITY_FORWARD_VECTOR", "GET_ENTITY_SPEED", "SET_ENTITY_VELOCITY"]),
];

static ASKED: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());

/// Script-thread state.
#[derive(Default)]
struct State {
    /// This jump already got its boost.
    boosted: bool,
    /// Last tick's player position and when, for the fall speed.
    last_pos: Option<([f32; 3], Instant)>,
    /// The game is slowed by this module (so it puts the speed back).
    slowed: bool,
    /// Cruise target in metres a second, set when switched on.
    cruise: Option<f32>,
    /// Remembered spots, newest last: (position, heading).
    trail: VecDeque<([f32; 3], f32)>,
    trail_at: Option<Instant>,
    /// Switches already told about a native that did not match.
    warned: Vec<&'static str>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

/// Puts the rows on the Player, Weapons and Vehicles pages.
pub fn install(menu: &mut menu::Menu) {
    crate::more::add_rows(menu, "Player", Some(Entry::Choice("extras.moverate")), &[
        Entry::Toggle("tricks.superjump"),
        Entry::Choice("tricks.jump"),
        Entry::Toggle("tricks.feather"),
        Entry::Choice("tricks.rewind.by"),
        Entry::Action("tricks.rewind"),
        Entry::Action("tricks.panic"),
    ]);
    crate::more::add_rows(menu, "Weapons", Some(Entry::Toggle("weapons.infinite.clip")), &[Entry::Toggle("tricks.bullettime")]);
    crate::more::add_rows(menu, "Vehicles", Some(Entry::Action("more.veh.stop")), &[
        Entry::Action("tricks.hop"),
        Entry::Toggle("tricks.cruise"),
        Entry::Choice("tricks.cruise.speed"),
        Entry::Toggle("tricks.stuntslowmo"),
    ]);
    menu.set_options("tricks.jump", JUMPS);
    menu.set_choice("tricks.jump", "Huge");
    menu.set_options("tricks.rewind.by", REWINDS);
    menu.set_choice("tricks.rewind.by", "10 s");
    menu.set_options("tricks.cruise.speed", CRUISES);
}

/// Present thread: hands the panel's actions to the script thread.
pub fn tick() {
    if !menu::visible() {
        return;
    }
    let mut menu = menu::global();
    for (name, _) in ACTIONS {
        if menu.take_action(name)
            && let Ok(mut asked) = ASKED.lock()
        {
            asked.push(name);
        }
    }
}

pub(crate) fn label(name: &str) -> Option<&'static str> {
    Some(match name {
        "tricks.superjump" => "Super jump",
        "tricks.jump" => "Jump height",
        "tricks.feather" => "Slow falling",
        "tricks.rewind.by" => "Rewind by",
        "tricks.rewind" => "Rewind",
        "tricks.panic" => "Panic button",
        "tricks.bullettime" => "Bullet time when aiming",
        "tricks.hop" => "Car hop",
        "tricks.cruise" => "Cruise control",
        "tricks.cruise.speed" => "Cruise speed",
        "tricks.stuntslowmo" => "Slow motion in big jumps",
        _ => return None,
    })
}

pub(crate) fn hint(entry: &Entry) -> Option<&'static str> {
    Some(match entry {
        Entry::Toggle("tricks.superjump") | Entry::Choice("tricks.jump") => "Every jump goes much higher, and keeps your run",
        Entry::Toggle("tricks.feather") => "You drift down slowly instead of falling hard",
        Entry::Choice("tricks.rewind.by") | Entry::Action("tricks.rewind") => {
            "Takes you, or your vehicle, back to where you were that long ago"
        }
        Entry::Action("tricks.panic") => "Clears your stars, heals you, puts out fire and fixes your vehicle",
        Entry::Toggle("tricks.bullettime") => "The game slows down while you aim",
        Entry::Action("tricks.hop") => "Your vehicle jumps, keeping its speed",
        Entry::Toggle("tricks.cruise") | Entry::Choice("tricks.cruise.speed") => {
            "Keeps your vehicle at the chosen speed; switch off to brake"
        }
        Entry::Toggle("tricks.stuntslowmo") => "The game slows down while your vehicle is high in the air",
        _ => return None,
    })
}

fn call(image: usize, name: &str, args: &mut [u64], ret: u32) -> Option<[u64; 4]> {
    crate::natives::call(image, name, args, ret)
}

fn float(value: f32) -> u64 {
    u64::from(value.to_bits())
}

fn ret_float(r: [u64; 4]) -> f32 {
    f32::from_bits(r[0] as u32)
}

fn ret_bool(r: Option<[u64; 4]>) -> bool {
    r.is_some_and(|r| r[0] & 0xFF != 0)
}

fn needs_of(name: &str) -> &'static [&'static str] {
    SWITCHES.iter().chain(ACTIONS).find(|(n, _)| *n == name).map_or(&[], |(_, needs)| *needs)
}

fn missing(name: &str) -> Option<&'static str> {
    needs_of(name).iter().copied().find(|n| !crate::natives::is_bound(n))
}

fn choice_index(name: &str, options: &[&str]) -> usize {
    let picked = menu::choice(name);
    options.iter().position(|o| Some(*o) == picked).unwrap_or(0)
}

/// A switch that is on and whose natives all matched; says once if one did not.
fn active(state: &mut State, name: &'static str) -> bool {
    if !menu::toggle(name) {
        state.warned.retain(|n| *n != name);
        return false;
    }
    let Some(gone) = missing(name) else {
        return true;
    };
    if !state.warned.contains(&name) {
        state.warned.push(name);
        let line = format!("{}: {gone} did not match this game version, so it is off", label(name).unwrap_or(name));
        crate::scan::log(&format!("tricks: {line}"));
        menu::set_readout("more.status", line);
    }
    false
}

/// Horizontal velocity of `who` from its facing and speed.
fn ground_velocity(image: usize, who: [u64; 2]) -> Option<[f32; 2]> {
    let f = call(image, "GET_ENTITY_FORWARD_VECTOR", &mut [who[0], who[1]], 2)?;
    let (fx, fy) = (f32::from_bits(f[0] as u32), f32::from_bits((f[0] >> 32) as u32));
    let speed = call(image, "GET_ENTITY_SPEED", &mut [who[0], who[1]], 1).map_or(0.0, ret_float);
    (fx.is_finite() && fy.is_finite() && speed.is_finite()).then_some([fx * speed, fy * speed])
}

fn set_velocity(image: usize, who: [u64; 2], v: [f32; 3]) -> bool {
    call(image, "SET_ENTITY_VELOCITY", &mut [who[0], who[1], crate::scriptvm::pack_xy(v[0], v[1]), float(v[2])], 0).is_some()
}

/// The player, or the vehicle the player is in.
fn target(image: usize) -> Option<[u64; 2]> {
    player_vehicle_guid(image).or_else(|| player_ped_ref(image))
}

/// Script thread: runs what was asked and keeps the switches working.
pub fn script_thread_tick(image: usize) {
    if image == 0 {
        return;
    }
    let mut guard = match STATE.lock() {
        Ok(g) => g,
        Err(e) => e.into_inner(),
    };
    let state = guard.get_or_insert_with(State::default);
    let asked: Vec<&'static str> = match ASKED.lock() {
        Ok(mut a) => std::mem::take(&mut *a),
        Err(_) => Vec::new(),
    };
    for name in asked {
        let line = run(image, state, name);
        crate::scan::log(&format!("tricks: {line}"));
        menu::set_readout("more.status", line.clone());
        menu::notify(line);
    }
    let now = Instant::now();
    remember(image, state, now);
    let ped = player_ped_ref(image);
    let car = player_vehicle_guid(image);

    // Super jump: one push up per jump, keeping the run.
    if active(state, "tricks.superjump")
        && let Some(p) = ped
        && car.is_none()
    {
        let jumping = ret_bool(call(image, "IS_PED_JUMPING", &mut [p[0], p[1]], 1));
        if jumping && !state.boosted {
            let up = JUMP_SPEEDS[choice_index("tricks.jump", JUMPS)];
            let [vx, vy] = ground_velocity(image, p).unwrap_or([0.0, 0.0]);
            state.boosted = set_velocity(image, p, [vx * 1.3, vy * 1.3, up]);
        } else if !jumping {
            state.boosted = false;
        }
    }

    // Slow falling: caps the fall speed while falling on foot.
    let feather = active(state, "tricks.feather");
    if feather && let Some(p) = ped && car.is_none() {
        let pos = entity_coords_native(image, p);
        let fall = match (pos, state.last_pos) {
            (Some(now_at), Some((was, at))) => {
                let dt = now.duration_since(at).as_secs_f32();
                (dt > 0.001 && dt < 0.5).then(|| (now_at[2] - was[2]) / dt)
            }
            _ => None,
        };
        state.last_pos = pos.map(|p| (p, now));
        if let Some(vz) = fall
            && vz < -FEATHER_FALL
            && ret_bool(call(image, "IS_PED_FALLING", &mut [p[0], p[1]], 1))
        {
            let [vx, vy] = ground_velocity(image, p).unwrap_or([0.0, 0.0]);
            set_velocity(image, p, [vx, vy, -FEATHER_FALL]);
        }
    } else {
        state.last_pos = None;
    }

    // Bullet time and stunt slow motion share the game speed.
    let mut slow = false;
    if active(state, "tricks.bullettime")
        && let Some(player) = call(image, "GET_PLAYER_INDEX", &mut [], 1).map(|r| r[0] & 0xFFFF_FFFF)
    {
        slow |= ret_bool(call(image, "IS_PLAYER_FREE_AIMING", &mut [player], 1));
    }
    if active(state, "tricks.stuntslowmo") && let Some(c) = car {
        let in_air = ret_bool(call(image, "IS_ENTITY_IN_AIR", &mut [c[0], c[1]], 1));
        slow |= in_air
            && call(image, "GET_ENTITY_HEIGHT_ABOVE_GROUND", &mut [c[0], c[1], 1], 1).is_some_and(|r| ret_float(r) > STUNT_HEIGHT);
    }
    // The World page's held game speed wins over both.
    if menu::toggle("extras.timescale.hold") {
        state.slowed = false;
    } else if slow {
        state.slowed = call(image, "SET_TIME_SCALE", &mut [float(SLOW)], 0).is_some();
    } else if state.slowed {
        call(image, "SET_TIME_SCALE", &mut [float(1.0)], 0);
        state.slowed = false;
    }

    // Cruise control: holds the speed while the wheels are down.
    if active(state, "tricks.cruise") {
        if let Some(c) = car {
            let speed = call(image, "GET_ENTITY_SPEED", &mut [c[0], c[1]], 1).map_or(0.0, ret_float);
            let goal = *state.cruise.get_or_insert_with(|| {
                let kmh = CRUISE_KMH[choice_index("tricks.cruise.speed", CRUISES)];
                let goal = if kmh > 0.0 { kmh / 3.6 } else { speed };
                menu::set_readout("more.status", format!("Cruise control: {:.0} km/h", goal * 3.6));
                goal
            });
            let in_air = ret_bool(call(image, "IS_ENTITY_IN_AIR", &mut [c[0], c[1]], 1));
            if goal > 1.0 && speed < goal - 0.5 && !in_air {
                call(image, "SET_VEHICLE_FORWARD_SPEED", &mut [c[0], c[1], float(goal), 0], 0);
            }
        }
    } else {
        state.cruise = None;
    }
}

/// Keeps one spot a second for Rewind.
fn remember(image: usize, state: &mut State, now: Instant) {
    if state.trail_at.is_some_and(|at| now.duration_since(at) < REWIND_EVERY) {
        return;
    }
    state.trail_at = Some(now);
    let Some(who) = target(image) else { return };
    let Some(at) = entity_coords_native(image, who) else { return };
    let heading = call(image, "GET_ENTITY_HEADING", &mut [who[0], who[1]], 1).map_or(0.0, ret_float);
    if state.trail.len() == REWIND_KEEP {
        state.trail.pop_front();
    }
    state.trail.push_back((at, heading));
}

fn run(image: usize, state: &mut State, name: &'static str) -> String {
    let title = label(name).unwrap_or(name);
    if let Some(gone) = missing(name) {
        return format!("{title}: {gone} did not match this game version, so it is off");
    }
    let ped = player_ped_ref(image);
    let car = player_vehicle_guid(image);
    match name {
        "tricks.rewind" => {
            let back = REWIND_SECONDS[choice_index("tricks.rewind.by", REWINDS)];
            if state.trail.len() < 2 {
                return format!("{title}: nothing remembered yet");
            }
            // The newest spot is now; `back` seconds is that many spots before it.
            let index = state.trail.len().saturating_sub(1 + back);
            let (at, heading) = state.trail[index];
            let Some(who) = target(image) else { return format!("{title}: no player yet") };
            let mut args = [who[0], who[1], crate::scriptvm::pack_xy(at[0], at[1]), float(at[2]), 0, 0, 0, 0, float(-1.0)];
            if call(image, "SET_ENTITY_COORDS", &mut args, 0).is_none() {
                return format!("{title}: the move did not run");
            }
            call(image, "SET_ENTITY_HEADING", &mut [who[0], who[1], float(heading)], 0);
            let went = state.trail.len() - 1 - index;
            state.trail.truncate(index + 1);
            format!("{title}: back {went} s")
        }
        "tricks.panic" => {
            let Some(p) = ped else { return format!("{title}: no player yet") };
            call(image, "CLEAR_PLAYER_WANTED_LEVEL", &mut [p[0], p[1]], 0);
            let max = call(image, "GET_ENTITY_MAX_HEALTH", &mut [p[0], p[1], 1], 1).map_or(0, |r| r[0] as i32);
            let health = if max > 0 { max as u64 } else { 200 };
            call(image, "SET_ENTITY_HEALTH", &mut [p[0], p[1], health, 0, 0, 0, 0], 0);
            call(image, "STOP_ENTITY_FIRE", &mut [p[0], p[1], 0, 1], 0);
            call(image, "CLEAR_PED_BLOOD_DAMAGE", &mut [p[0], p[1]], 0);
            let mut fixed = "";
            if let Some(c) = car {
                if call(image, "SET_VEHICLE_FIXED", &mut [c[0], c[1]], 0).is_some() {
                    fixed = ", vehicle fixed";
                }
                call(image, "SET_VEHICLE_DIRT_LEVEL", &mut [c[0], c[1], float(0.0)], 0);
            }
            format!("{title}: stars cleared, healed{fixed}")
        }
        "tricks.hop" => {
            let Some(c) = car else { return format!("{title}: get in a vehicle first") };
            let [vx, vy] = ground_velocity(image, c).unwrap_or([0.0, 0.0]);
            if set_velocity(image, c, [vx, vy, HOP_SPEED]) { format!("{title}: up") } else { format!("{title}: did not run") }
        }
        _ => format!("{name}: unknown"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_row_has_a_label_and_every_native_is_in_the_table() {
        for (name, needs) in SWITCHES.iter().chain(ACTIONS) {
            assert!(label(name).is_some(), "{name}");
            for need in *needs {
                assert!(crate::native_ids::NATIVES.iter().any(|(n, ..)| n == need), "{need}");
            }
        }
        for need in ["GET_ENTITY_HEADING", "SET_VEHICLE_FIXED", "SET_VEHICLE_DIRT_LEVEL", "GET_ENTITY_COORDS"] {
            assert!(crate::native_ids::NATIVES.iter().any(|(n, ..)| *n == need), "{need}");
        }
        assert_eq!(JUMPS.len(), JUMP_SPEEDS.len());
        assert_eq!(REWINDS.len(), REWIND_SECONDS.len());
        assert_eq!(CRUISES.len(), CRUISE_KMH.len());
        assert!(REWIND_SECONDS.iter().all(|s| *s < REWIND_KEEP));
    }

    #[test]
    fn the_rows_sit_on_the_existing_pages() {
        crate::menu::install_default();
        let menu = crate::menu::global();
        let has = |page: &str, row: Entry| menu.pages.iter().find(|p| p.name == page).is_some_and(|p| p.entries.contains(&row));
        assert!(has("Player", Entry::Toggle("tricks.superjump")));
        assert!(has("Teleport", Entry::Action("tricks.rewind")));
        assert!(has("Weapons", Entry::Toggle("tricks.bullettime")));
        assert!(has("Vehicles", Entry::Toggle("tricks.cruise")));
    }
}
