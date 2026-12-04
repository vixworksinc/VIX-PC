//! More rows for the Player, Vehicles, World and Weather pages: features taken from scripthook-vi's sample trainer
//! (<https://github.com/modpapi/scripthook-vi>, `samples/trainer/trainer.hpp`,
//! GPL-3.0-or-later), written again for this menu.
//!
//! Only features whose natives scripthook-vi names with good confidence
//! (behaviour-checked, `corroborated` by the code layout, or `inferred-high`)
//! are here, with the arguments that trainer passes. Each native is bound by
//! name through [`crate::natives`], which checks the handler id at its
//! address first: a feature whose native did not match this game build says
//! so and does nothing.
//!
//! As everywhere in this crate, the panel only records what was asked; the
//! game's script thread makes the calls ([`script_thread_tick`]).

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::menu::{self, Entry};
use crate::pedpool::{entity_coords_native, player_ped_ref, player_vehicle_guid};

/// How often a switched-on toggle is applied again: game scripts set the same
/// state back (scripthook-vi re-applies every 750 ms).
const HOLD_EVERY: Duration = Duration::from_millis(750);

/// Held switches: the menu name, the natives it needs, and what it calls.
struct Held {
    name: &'static str,
    needs: &'static [&'static str],
    apply: fn(usize, bool) -> bool,
    /// Called every script tick while on, not every [`HOLD_EVERY`].
    every_tick: bool,
}

const HELD: &[Held] = &[
    Held { name: "more.noragdoll", needs: &["SET_PED_CAN_RAGDOLL"], apply: no_ragdoll, every_tick: false },
    Held { name: "more.policeignore", needs: &["SET_POLICE_IGNORE_PLAYER"], apply: police_ignore, every_tick: false },
    Held { name: "more.ignored", needs: &["SET_EVERYONE_IGNORE_PLAYER"], apply: everyone_ignores, every_tick: false },
    Held { name: "more.nodamage", needs: &["SET_ENTITY_CAN_BE_DAMAGED"], apply: no_damage, every_tick: false },
    Held { name: "more.seatbelt", needs: &["SET_PED_CAN_BE_KNOCKED_OFF_VEHICLE"], apply: seatbelt, every_tick: false },
    Held { name: "more.handbrake", needs: &["SET_VEHICLE_HANDBRAKE"], apply: handbrake, every_tick: false },
    Held { name: "more.time.freeze", needs: &["PAUSE_CLOCK"], apply: freeze_clock, every_tick: false },
    Held { name: "more.time.pc", needs: &["SET_CLOCK_TIME"], apply: follow_pc_clock, every_tick: false },
    Held { name: "more.nocops", needs: &["SET_CREATE_RANDOM_COPS"], apply: no_cops, every_tick: false },
    Held { name: "more.notrains", needs: &["SET_RANDOM_TRAINS"], apply: no_trains, every_tick: false },
    Held { name: "more.noboats", needs: &["SET_RANDOM_BOATS"], apply: no_boats, every_tick: false },
    Held { name: "more.flee", needs: &["SET_ALL_RANDOM_PEDS_FLEE_THIS_FRAME"], apply: everyone_flees, every_tick: true },
];

/// One-off actions: the menu name and the natives it needs.
const ACTIONS: &[(&str, &[&str])] = &[
    ("more.clean", &["CLEAR_PED_BLOOD_DAMAGE", "CLEAR_PED_WETNESS"]),
    ("more.extinguish", &["STOP_ENTITY_FIRE"]),
    ("more.veh.fix", &["SET_VEHICLE_FIXED"]),
    ("more.veh.wash", &["SET_VEHICLE_DIRT_LEVEL"]),
    ("more.veh.engine.on", &["SET_VEHICLE_ENGINE_ON"]),
    ("more.veh.engine.off", &["SET_VEHICLE_ENGINE_ON"]),
    ("more.veh.doors.open", &["SET_VEHICLE_DOOR_OPEN"]),
    ("more.veh.locks.apply", &["SET_VEHICLE_DOORS_LOCKED"]),
    ("more.veh.lights.apply", &["SET_VEHICLE_LIGHTS"]),
    ("more.tp.save", &["GET_ENTITY_HEADING"]),
    ("more.tp.load", &["SET_ENTITY_COORDS", "SET_ENTITY_HEADING"]),
    ("more.tp.up", &["SET_ENTITY_COORDS"]),
    ("more.tp.down", &["SET_ENTITY_COORDS"]),
    ("more.time.apply", &["SET_CLOCK_TIME"]),
    ("more.fires.out", &["STOP_FIRE_IN_RANGE"]),
    ("more.radio.next", &["SKIP_RADIO_FORWARD"]),
    ("more.fx.clear", &["ANIMPOSTFX_STOP_ALL", "CLEAR_TIMECYCLE_MODIFIER"]),
    ("more.shake.stop", &["STOP_GAMEPLAY_CAM_SHAKING"]),
];

const SLOTS: &[&str] = &["Slot 1", "Slot 2", "Slot 3", "Slot 4", "Slot 5"];
const STEPS: &[&str] = &["2 m", "5 m", "10 m", "25 m", "50 m"];
const LOCKS: &[&str] = &["Unlocked", "Locked", "Locked for player"];
/// `SET_VEHICLE_DOORS_LOCKED` values for [`LOCKS`] (scripthook-vi's list: 1, 2, 3).
const LOCK_VALUES: &[u64] = &[1, 2, 3];
const LIGHTS: &[&str] = &["Normal", "Off", "On"];
const PRESETS: &[&str] = &["Dawn 06:00", "Morning 09:00", "Noon 12:00", "Afternoon 16:00", "Dusk 19:30", "Midnight 00:00"];
const PRESET_TIMES: &[(u64, u64)] = &[(6, 0), (9, 0), (12, 0), (16, 0), (19, 30), (0, 0)];

/// What the panel asked for, for the script thread.
static ASKED: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());

/// Script-thread state: what each held switch was last applied as, and when.
struct State {
    applied: HashMap<&'static str, (bool, Instant)>,
    slots: [Option<([f32; 3], f32)>; 5],
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

/// Puts the rows on the pages they belong to (one menu, nothing tucked away):
/// Player, Vehicles, World and Weather. Called last, once those pages exist.
pub fn install(menu: &mut menu::Menu) {
    add_rows(menu, "Player", Some(Entry::Action("extras.tp.forward")), &[
        Entry::Choice("more.tp.slot"),
        Entry::Action("more.tp.save"),
        Entry::Action("more.tp.load"),
        Entry::Choice("more.tp.step"),
        Entry::Action("more.tp.up"),
        Entry::Action("more.tp.down"),
    ]);
    add_rows(menu, "Player", Some(Entry::Toggle("extras.wanted.never")), &[
        Entry::Toggle("more.policeignore"),
        Entry::Toggle("more.ignored"),
        Entry::Toggle("more.nodamage"),
        Entry::Toggle("more.noragdoll"),
        Entry::Toggle("more.seatbelt"),
        Entry::Action("more.clean"),
        Entry::Action("more.extinguish"),
        Entry::Readout("more.status"),
    ]);
    add_rows(menu, "Vehicles", Some(Entry::Toggle("extras.vehicle.tyres")), &[
        Entry::Action("more.veh.fix"),
        Entry::Action("more.veh.wash"),
        Entry::Action("more.veh.engine.on"),
        Entry::Action("more.veh.engine.off"),
        Entry::Toggle("more.handbrake"),
        Entry::Action("more.veh.doors.open"),
        Entry::Choice("more.veh.locks"),
        Entry::Action("more.veh.locks.apply"),
        Entry::Choice("more.veh.lights"),
        Entry::Action("more.veh.lights.apply"),
        Entry::Readout("more.status"),
    ]);
    add_rows(menu, "World", None, &[
        Entry::Toggle("more.nocops"),
        Entry::Toggle("more.notrains"),
        Entry::Toggle("more.noboats"),
        Entry::Toggle("more.flee"),
        Entry::Action("more.fires.out"),
        Entry::Action("more.radio.next"),
        Entry::Action("more.fx.clear"),
        Entry::Action("more.shake.stop"),
        Entry::Readout("more.status"),
    ]);
    add_rows(menu, "Weather", None, &[
        Entry::Choice("more.time.preset"),
        Entry::Action("more.time.apply"),
        Entry::Toggle("more.time.freeze"),
        Entry::Toggle("more.time.pc"),
        Entry::Readout("more.status"),
    ]);
    menu.set_options("more.tp.slot", SLOTS);
    menu.set_options("more.tp.step", STEPS);
    menu.set_choice("more.tp.step", "5 m");
    menu.set_options("more.veh.locks", LOCKS);
    menu.set_options("more.veh.lights", LIGHTS);
    menu.set_options("more.time.preset", PRESETS);
    menu.set_choice("more.time.preset", "Noon 12:00");
    menu.set_readout("more.status", "ready".to_owned());
}

/// Puts `rows` on page `page` after the row `after` (or at the end, before a
/// closing note), leaving out any the page has already.
fn add_rows(menu: &mut menu::Menu, page: &str, after: Option<Entry>, rows: &[Entry]) {
    let Some(page) = menu.pages.iter_mut().find(|p| p.name == page) else {
        return;
    };
    let mut at = after
        .and_then(|after| page.entries.iter().position(|e| *e == after).map(|i| i + 1))
        .unwrap_or_else(|| {
            let end = page.entries.len();
            if matches!(page.entries.last(), Some(Entry::Note(_))) { end - 1 } else { end }
        });
    for row in rows {
        if !page.entries.contains(row) {
            page.entries.insert(at, *row);
            at += 1;
        }
    }
}

/// Present thread: hands the panel's actions to the script thread.
pub fn tick() {
    if !menu::visible() {
        return;
    }
    let mut menu = menu::global();
    for (name, _) in ACTIONS {
        if menu.take_action(name) {
            if let Ok(mut asked) = ASKED.lock() {
                asked.push(name);
            }
        }
    }
}

/// The menu's label for one of these rows.
pub(crate) fn label(name: &str) -> Option<&'static str> {
    Some(match name {
        "more.status" => "Last result",
        "more.noragdoll" => "No ragdoll",
        "more.nodamage" => "Cannot be damaged",
        "more.policeignore" => "Police ignore you",
        "more.ignored" => "Everyone ignores you",
        "more.seatbelt" => "Never fall off bikes or out of cars",
        "more.clean" => "Clean blood and water",
        "more.extinguish" => "Put out fire on you",
        "more.veh.fix" => "Fix vehicle",
        "more.veh.wash" => "Wash vehicle",
        "more.veh.engine.on" => "Engine on",
        "more.veh.engine.off" => "Engine off",
        "more.handbrake" => "Hold handbrake",
        "more.veh.doors.open" => "Open all doors",
        "more.veh.locks" => "Door locks",
        "more.veh.locks.apply" => "Set door locks",
        "more.veh.lights" => "Headlights",
        "more.veh.lights.apply" => "Set headlights",
        "more.tp.slot" => "Saved spot",
        "more.tp.save" => "Save this spot",
        "more.tp.load" => "Go to saved spot",
        "more.tp.step" => "Step",
        "more.tp.up" => "Step up",
        "more.tp.down" => "Step down",
        "more.time.preset" => "Time of day",
        "more.time.apply" => "Set time of day",
        "more.time.freeze" => "Freeze clock",
        "more.time.pc" => "Follow your PC's clock",
        "more.nocops" => "No random police",
        "more.notrains" => "No random trains",
        "more.noboats" => "No random boats",
        "more.flee" => "Everyone runs from you",
        "more.fires.out" => "Put out fires nearby",
        "more.radio.next" => "Next radio station",
        "more.fx.clear" => "Clear screen effects",
        "more.shake.stop" => "Stop camera shake",
        _ => return None,
    })
}

/// One line about what the row does.
pub(crate) fn hint(entry: &Entry) -> Option<&'static str> {
    Some(match entry {
        Entry::Toggle("more.noragdoll") => "You stay on your feet when hit or knocked",
        Entry::Toggle("more.nodamage") => "Nothing can hurt you while on",
        Entry::Toggle("more.policeignore") => "Police leave you alone while on",
        Entry::Toggle("more.ignored") => "People and police ignore you while on",
        Entry::Toggle("more.seatbelt") => "Crashes do not throw you off a bike or out of a car",
        Entry::Toggle("more.handbrake") => "Holds the handbrake of the vehicle you are in",
        Entry::Choice("more.veh.locks") | Entry::Action("more.veh.locks.apply") => "Pick a lock state, then press Set door locks",
        Entry::Choice("more.veh.lights") | Entry::Action("more.veh.lights.apply") => "Pick a light setting, then press Set headlights",
        Entry::Choice("more.tp.slot") => "Which of five spots Save and Go use",
        Entry::Action("more.tp.load") => "Takes you, or your vehicle, to the saved spot",
        Entry::Choice("more.time.preset") | Entry::Action("more.time.apply") => "Pick a time, then press Set time of day",
        Entry::Toggle("more.time.pc") => "The game's clock follows the time on your PC",
        Entry::Toggle("more.flee") => "People around you run away while on",
        Entry::Action("more.fires.out") => "Puts out fires within the radius above",
        _ => return None,
    })
}

/// Script thread: runs what was asked and keeps the held switches applied.
pub fn script_thread_tick(image: usize) {
    if image == 0 {
        return;
    }
    let mut guard = match STATE.lock() {
        Ok(g) => g,
        Err(e) => e.into_inner(),
    };
    let state = guard.get_or_insert_with(|| State { applied: HashMap::new(), slots: [None; 5] });
    let asked: Vec<&'static str> = match ASKED.lock() {
        Ok(mut a) => std::mem::take(&mut *a),
        Err(_) => Vec::new(),
    };
    for name in asked {
        let line = run(image, state, name);
        crate::scan::log(&format!("extra tools: {line}"));
        menu::set_readout("more.status", line.clone());
        menu::notify(line);
    }
    let now = Instant::now();
    for held in HELD {
        let on = menu::toggle(held.name);
        let last = state.applied.get(held.name).copied();
        let due = match last {
            // Never applied: only once switched on (off is the game's own state).
            None => on,
            Some((was, at)) => was != on || (on && (held.every_tick || now.duration_since(at) >= HOLD_EVERY)),
        };
        if !due {
            continue;
        }
        if let Some(missing) = missing(held.needs) {
            if last.is_none_or(|(was, _)| was != on) {
                let line = format!("{}: {missing} did not match this game version, so it is off", label(held.name).unwrap_or(held.name));
                crate::scan::log(&format!("extra tools: {line}"));
                menu::set_readout("more.status", line);
            }
            state.applied.insert(held.name, (on, now));
            continue;
        }
        let changed = last.is_none_or(|(was, _)| was != on);
        let done = (held.apply)(image, on);
        if changed {
            let line = format!(
                "{}: {}{}",
                label(held.name).unwrap_or(held.name),
                if on { "on" } else { "off" },
                if done { "" } else { " (waiting for the player)" }
            );
            menu::set_readout("more.status", line);
        }
        if done || !on {
            state.applied.insert(held.name, (on, now));
        }
    }
}

/// The first of `needs` that did not bind.
fn missing(needs: &[&'static str]) -> Option<&'static str> {
    needs.iter().copied().find(|name| !crate::natives::is_bound(name))
}

fn call(image: usize, name: &str, args: &mut [u64], ret: u32) -> Option<[u64; 4]> {
    crate::natives::call(image, name, args, ret)
}

fn flag(on: bool) -> u64 {
    u64::from(on)
}

fn float(value: f32) -> u64 {
    u64::from(value.to_bits())
}

fn ped_call(image: usize, name: &str, value: u64) -> bool {
    let Some(ped) = player_ped_ref(image) else {
        return false;
    };
    call(image, name, &mut [ped[0], ped[1], value], 0).is_some()
}

fn no_ragdoll(image: usize, on: bool) -> bool {
    ped_call(image, "SET_PED_CAN_RAGDOLL", flag(!on))
}

fn police_ignore(image: usize, on: bool) -> bool {
    ped_call(image, "SET_POLICE_IGNORE_PLAYER", flag(on))
}

fn everyone_ignores(image: usize, on: bool) -> bool {
    ped_call(image, "SET_EVERYONE_IGNORE_PLAYER", flag(on))
}

fn no_damage(image: usize, on: bool) -> bool {
    ped_call(image, "SET_ENTITY_CAN_BE_DAMAGED", flag(!on))
}

fn seatbelt(image: usize, on: bool) -> bool {
    ped_call(image, "SET_PED_CAN_BE_KNOCKED_OFF_VEHICLE", flag(on))
}

fn handbrake(image: usize, on: bool) -> bool {
    let Some(car) = player_vehicle_guid(image) else {
        // Off with no vehicle: nothing holds it.
        return !on;
    };
    call(image, "SET_VEHICLE_HANDBRAKE", &mut [car[0], car[1], flag(on)], 0).is_some()
}

fn freeze_clock(image: usize, on: bool) -> bool {
    call(image, "PAUSE_CLOCK", &mut [flag(on), 0], 0).is_some()
}

fn follow_pc_clock(image: usize, on: bool) -> bool {
    if !on {
        return true;
    }
    let (h, m, s) = pc_time();
    call(image, "SET_CLOCK_TIME", &mut [h, m, s, 0], 0).is_some()
}

fn no_cops(image: usize, on: bool) -> bool {
    call(image, "SET_CREATE_RANDOM_COPS", &mut [flag(!on)], 0).is_some()
}

fn no_trains(image: usize, on: bool) -> bool {
    call(image, "SET_RANDOM_TRAINS", &mut [flag(!on)], 0).is_some()
}

fn no_boats(image: usize, on: bool) -> bool {
    call(image, "SET_RANDOM_BOATS", &mut [flag(!on)], 0).is_some()
}

fn everyone_flees(image: usize, on: bool) -> bool {
    if !on {
        return true;
    }
    let Some(ped) = player_ped_ref(image) else {
        return false;
    };
    call(image, "SET_ALL_RANDOM_PEDS_FLEE_THIS_FRAME", &mut [ped[0], ped[1]], 0).is_some()
}

/// The PC's local time as (hours, minutes, seconds).
#[cfg(windows)]
fn pc_time() -> (u64, u64, u64) {
    // SAFETY: fills the structure it is given.
    let t = unsafe {
        let mut t = std::mem::zeroed::<windows_sys::Win32::Foundation::SYSTEMTIME>();
        windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t);
        t
    };
    (u64::from(t.wHour), u64::from(t.wMinute), u64::from(t.wSecond))
}

#[cfg(not(windows))]
fn pc_time() -> (u64, u64, u64) {
    let s = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    ((s / 3600) % 24, (s / 60) % 60, s % 60)
}

fn choice_index(name: &str, options: &[&str]) -> usize {
    let picked = menu::choice(name);
    options.iter().position(|o| Some(*o) == picked).unwrap_or(0)
}

fn step_metres() -> f32 {
    [2.0, 5.0, 10.0, 25.0, 50.0][choice_index("more.tp.step", STEPS)]
}

/// The player, or the vehicle the player is in: what a teleport moves.
fn target(image: usize) -> Option<[u64; 2]> {
    player_vehicle_guid(image).or_else(|| player_ped_ref(image))
}

/// scripthook-vi's `MoveTo`: `SET_ENTITY_COORDS` with the flags false and -1.0.
fn move_to(image: usize, who: [u64; 2], at: [f32; 3]) -> bool {
    let mut args = [who[0], who[1], crate::scriptvm::pack_xy(at[0], at[1]), float(at[2]), 0, 0, 0, 0, float(-1.0)];
    call(image, "SET_ENTITY_COORDS", &mut args, 0).is_some()
}

fn run(image: usize, state: &mut State, name: &'static str) -> String {
    let title = label(name).unwrap_or(name);
    let needs = ACTIONS.iter().find(|(n, _)| *n == name).map_or(&[][..], |(_, needs)| *needs);
    if let Some(missing) = missing(needs) {
        return format!("{title}: {missing} did not match this game version, so it is off");
    }
    let ped = player_ped_ref(image);
    let car = player_vehicle_guid(image);
    let done = match name {
        "more.clean" => ped.is_some_and(|p| {
            call(image, "CLEAR_PED_BLOOD_DAMAGE", &mut [p[0], p[1]], 0).is_some()
                && call(image, "CLEAR_PED_WETNESS", &mut [p[0], p[1]], 0).is_some()
        }),
        "more.extinguish" => ped.is_some_and(|p| call(image, "STOP_ENTITY_FIRE", &mut [p[0], p[1], 0, 1], 0).is_some()),
        "more.veh.fix" => {
            let Some(c) = car else { return format!("{title}: get in a vehicle first") };
            let fixed = call(image, "SET_VEHICLE_FIXED", &mut [c[0], c[1]], 0).is_some();
            // This game's vehicle healths are 0..1 (scripthook-vi read 1 / 1 / 1 on a new car).
            for health in ["SET_VEHICLE_ENGINE_HEALTH", "SET_VEHICLE_BODY_HEALTH", "SET_VEHICLE_PETROL_TANK_HEALTH"] {
                call(image, health, &mut [c[0], c[1], float(1.0)], 0);
            }
            fixed
        }
        "more.veh.wash" => {
            let Some(c) = car else { return format!("{title}: get in a vehicle first") };
            call(image, "SET_VEHICLE_DIRT_LEVEL", &mut [c[0], c[1], float(0.0)], 0).is_some()
        }
        "more.veh.engine.on" | "more.veh.engine.off" => {
            let Some(c) = car else { return format!("{title}: get in a vehicle first") };
            let on = name == "more.veh.engine.on";
            call(image, "SET_VEHICLE_ENGINE_ON", &mut [c[0], c[1], flag(on), 1, 0], 0).is_some()
        }
        "more.veh.doors.open" => {
            let Some(c) = car else { return format!("{title}: get in a vehicle first") };
            (0..6).all(|door| call(image, "SET_VEHICLE_DOOR_OPEN", &mut [c[0], c[1], door, 0, 1], 0).is_some())
        }
        "more.veh.locks.apply" => {
            let Some(c) = car else { return format!("{title}: get in a vehicle first") };
            let value = LOCK_VALUES[choice_index("more.veh.locks", LOCKS)];
            call(image, "SET_VEHICLE_DOORS_LOCKED", &mut [c[0], c[1], value], 0).is_some()
        }
        "more.veh.lights.apply" => {
            let Some(c) = car else { return format!("{title}: get in a vehicle first") };
            let value = choice_index("more.veh.lights", LIGHTS) as u64;
            call(image, "SET_VEHICLE_LIGHTS", &mut [c[0], c[1], value], 0).is_some()
        }
        "more.tp.save" => {
            let Some(who) = target(image) else { return format!("{title}: no player yet") };
            let Some(at) = entity_coords_native(image, who) else { return format!("{title}: no position yet") };
            let heading = call(image, "GET_ENTITY_HEADING", &mut [who[0], who[1]], 1)
                .map_or(0.0, |r| f32::from_bits(r[0] as u32));
            let slot = choice_index("more.tp.slot", SLOTS);
            state.slots[slot] = Some((at, heading));
            return format!("{title}: slot {} at {:.0} {:.0} {:.0}", slot + 1, at[0], at[1], at[2]);
        }
        "more.tp.load" => {
            let slot = choice_index("more.tp.slot", SLOTS);
            let Some((at, heading)) = state.slots[slot] else { return format!("{title}: slot {} is empty", slot + 1) };
            let Some(who) = target(image) else { return format!("{title}: no player yet") };
            move_to(image, who, at) && call(image, "SET_ENTITY_HEADING", &mut [who[0], who[1], float(heading)], 0).is_some()
        }
        "more.tp.up" | "more.tp.down" => {
            let Some(who) = target(image) else { return format!("{title}: no player yet") };
            let Some(at) = entity_coords_native(image, who) else { return format!("{title}: no position yet") };
            let step = if name == "more.tp.up" { step_metres() } else { -step_metres() };
            move_to(image, who, [at[0], at[1], at[2] + step])
        }
        "more.time.apply" => {
            let (h, m) = PRESET_TIMES[choice_index("more.time.preset", PRESETS)];
            call(image, "SET_CLOCK_TIME", &mut [h, m, 0, 0], 0).is_some()
        }
        "more.fires.out" => {
            let Some(p) = ped else { return format!("{title}: no player yet") };
            let Some(at) = entity_coords_native(image, p) else { return format!("{title}: no position yet") };
            let radius = crate::extras::radius_choice(&menu::global());
            call(image, "STOP_FIRE_IN_RANGE", &mut [crate::scriptvm::pack_xy(at[0], at[1]), float(at[2]), float(radius)], 0).is_some()
        }
        "more.radio.next" => call(image, "SKIP_RADIO_FORWARD", &mut [], 0).is_some(),
        "more.fx.clear" => {
            call(image, "ANIMPOSTFX_STOP_ALL", &mut [], 0).is_some() && call(image, "CLEAR_TIMECYCLE_MODIFIER", &mut [], 0).is_some()
        }
        "more.shake.stop" => call(image, "STOP_GAMEPLAY_CAM_SHAKING", &mut [1], 0).is_some(),
        _ => return format!("{name}: unknown"),
    };
    if done { format!("{title}: done") } else { format!("{title}: no player yet") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_row_has_a_label_and_every_native_is_in_the_table() {
        for held in HELD {
            assert!(label(held.name).is_some(), "{}", held.name);
            for need in held.needs {
                assert!(crate::native_ids::NATIVES.iter().any(|(n, ..)| n == need), "{need}");
            }
        }
        for (name, needs) in ACTIONS {
            assert!(label(name).is_some(), "{name}");
            for need in *needs {
                assert!(crate::native_ids::NATIVES.iter().any(|(n, ..)| n == need), "{need}");
            }
        }
        assert_eq!(LOCKS.len(), LOCK_VALUES.len());
        assert_eq!(PRESETS.len(), PRESET_TIMES.len());
        assert_eq!(SLOTS.len(), 5);
    }
}

#[cfg(test)]
mod placed {
    #[test]
    fn the_rows_sit_on_the_existing_pages() {
        crate::menu::install_default();
        let menu = crate::menu::global();
        let has = |page: &str, row: crate::menu::Entry| {
            menu.pages.iter().find(|p| p.name == page).is_some_and(|p| p.entries.contains(&row))
        };
        use crate::menu::Entry;
        assert!(has("Player", Entry::Action("more.tp.load")));
        assert!(has("Player", Entry::Toggle("more.policeignore")));
        assert!(has("Vehicles", Entry::Action("more.veh.fix")));
        assert!(has("World", Entry::Toggle("more.nocops")));
        assert!(has("Weather", Entry::Toggle("more.time.freeze")));
        assert!(!menu.pages.iter().any(|p| p.name == "Extra Tools"));
    }
}
