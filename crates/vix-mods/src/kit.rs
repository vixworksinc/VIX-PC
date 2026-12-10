//! Ten rows from Nod Menu (Copyright (c) 2026 Travers, MIT): the natives it calls, with the
//! arguments it passes, written again for this menu. Nothing of its code was copied.
//!
//! * Player: strength rank, height, infinite stamina/breath/special ability.
//! * Police: never busted, no police dispatch or crime reports.
//! * Vehicles: autopilot to the map waypoint, the last car (get in, bring it here), car mods
//!   (the game's "recipes": bulletproof windows, nitro, tint, paint, neon).
//! * Weapons: infinite ammo for every type.
//! * World: reveal the whole map, calm city, clear a stuck loading spinner or screen.
//!
//! Every native is bound by its handler id (`natives::BY_ID`), checked against the game
//! at start: one that does not match binds nothing, and its row says so instead of acting.
//! Calls are guarded, so a native that reads memory it should not ends in a message, not a
//! crash. As elsewhere, the panel only records what was asked; the game's script thread
//! makes the calls ([`script_thread_tick`]).

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::menu::{self, Entry};
use crate::pedpool::{entity_coords_native, player_ped_ref, player_vehicle_guid, waypoint_coords};

/// How often a held switch is applied again (game scripts set the same state back).
const HOLD_EVERY: Duration = Duration::from_millis(750);

const STRENGTHS: &[&str] = &["0", "25", "50", "75", "100"];
const STRENGTH_VALUES: &[u64] = &[0, 25, 50, 75, 100];
/// Height in cm; 0 is the game's own height for the character (Nod Menu: 100..260).
const HEIGHTS: &[&str] = &["Default", "150 cm", "170 cm", "190 cm", "210 cm", "235 cm", "260 cm"];
const HEIGHT_VALUES: &[u64] = &[0, 150, 170, 190, 210, 235, 260];
const SPEEDS: &[&str] = &["50 km/h", "80 km/h", "120 km/h", "160 km/h", "200 km/h"];
const SPEED_VALUES: &[f32] = &[50.0, 80.0, 120.0, 160.0, 200.0];
/// Nod Menu's driving style for its autopilot (stops at lights off, avoids traffic).
const AUTOPILOT_STYLE: u64 = 0x000C_00AB;

/// Car mods: (label, recipe hash), from Nod Menu's recipe table. Nitro tries each kit the
/// game knows until one fits the car.
const MODS: &[(&str, u32)] = &[
    ("Nitro kit", 0),
    ("Bulletproof windows", 0xB8F2_3806),
    ("Blackout window tint", 0xA4BA_A01B),
    ("Red headlights", 0xAA30_5136),
    ("Carbon finish", 0x2DEF_39FA),
    ("Carbon finish 2", 0x1A73_A67A),
    ("Metallic finish", 0x1168_2522),
    ("Paint: black", 0xCD48_3452),
    ("Paint: white", 0x7607_D92B),
    ("Paint: hickory brown", 0x005D_8CA0),
    ("Second colour: black", 0x7D72_166D),
    ("Second colour: white", 0x9F1B_818E),
    ("Premix: sea green", 0xDBB5_378A),
    ("Front neon: cyan", 0xC2AE_7761),
    ("Front neon: green", 0xD545_7B3F),
    ("Front neon: purple", 0x3526_364F),
    ("Rear neon: blue", 0x1752_66E7),
    ("Rear neon: mint", 0x592E_305F),
    ("Rear neon: red", 0x3FF5_28DF),
];
/// [`MODS`]' labels, in the same order.
const MOD_LABELS: &[&str] = &[
    "Nitro kit",
    "Bulletproof windows",
    "Blackout window tint",
    "Red headlights",
    "Carbon finish",
    "Carbon finish 2",
    "Metallic finish",
    "Paint: black",
    "Paint: white",
    "Paint: hickory brown",
    "Second colour: black",
    "Second colour: white",
    "Premix: sea green",
    "Front neon: cyan",
    "Front neon: green",
    "Front neon: purple",
    "Rear neon: blue",
    "Rear neon: mint",
    "Rear neon: red",
];
const NITRO_KITS: &[u32] = &[
    0x1B6F_6504, 0x587B_20F4, 0x0BAF_33D1, 0xF9C2_70BB, 0x1DFB_7DD6, 0x1296_D630, 0x94DD_81F3,
    0x94B4_B4BC, 0x3A40_2C7E, 0xBCD8_A25F, 0x6CFD_DD3E, 0x499D_EBEC, 0x8BC8_BE8D,
];

/// The map's fog-of-war grid (Nod Menu): -16384..16384 m in 128 m steps on both axes.
const FOG_SIDE: u32 = 305;
const FOG_STEP: f32 = 128.0;
const FOG_ORIGIN: f32 = 16384.0;
const FOG_LAYER: u64 = 0x3654_8962;
/// Points revealed per script tick, so the reveal never holds a frame up for long.
const FOG_PER_TICK: u32 = 1500;

const ACTIONS: &[(&str, &[&str])] = &[
    ("kit.strength.apply", &["SET_ATTRIBUTE_BASE_RANK"]),
    ("kit.height.apply", &["SET_PED_HEIGHT_CM"]),
    ("kit.autopilot.go", &["TASK_VEHICLE_DRIVE_TO_COORD"]),
    ("kit.autopilot.stop", &["CLEAR_PED_TASKS"]),
    ("kit.lastcar.enter", &["GET_PLAYERS_LAST_VEHICLE", "SET_PED_INTO_VEHICLE"]),
    ("kit.lastcar.bring", &["GET_PLAYERS_LAST_VEHICLE", "GET_ENTITY_FORWARD_VECTOR"]),
    ("kit.map.reveal", &["SET_MINIMAP_FOW_REVEAL_COORDINATE"]),
    ("kit.carmod.apply", &["IS_RECIPE_AVAILABLE_FOR_VEHICLE", "ADD_VEHICLE_RECIPE"]),
    ("kit.unstick", &["BUSYSPINNER_OFF"]),
];

struct Held {
    name: &'static str,
    needs: &'static [&'static str],
    apply: fn(usize, bool) -> bool,
    every_tick: bool,
}

const HELD: &[Held] = &[
    Held { name: "kit.endless", needs: &["RESET_PED_STAMINA"], apply: endless, every_tick: false },
    Held {
        name: "kit.antiarrest",
        needs: &["IS_PLAYER_BEING_ARRESTED", "RESET_PLAYER_ARREST_STATE"],
        apply: anti_arrest,
        every_tick: true,
    },
    Held {
        name: "kit.nodispatch",
        needs: &["SET_POLICE_DISPATCH_DISABLED", "SET_CRIME_REPORTS_DISABLED"],
        apply: no_dispatch,
        every_tick: false,
    },
    Held { name: "kit.infammo", needs: &["SET_PED_INFINITE_AMMO_ALL"], apply: infinite_ammo, every_tick: false },
    Held { name: "kit.calm", needs: &["SUPPRESS_SHOCKING_EVENTS_NEXT_FRAME"], apply: calm_city, every_tick: true },
];

static ASKED: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());

struct State {
    applied: HashMap<&'static str, (bool, Instant)>,
    /// The next fog-of-war grid point to reveal, while a reveal runs.
    fog_next: Option<u32>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

pub fn install(menu: &mut menu::Menu) {
    use crate::more::add_rows;
    add_rows(menu, "Player", None, &[
        Entry::Choice("kit.strength"),
        Entry::Action("kit.strength.apply"),
        Entry::Choice("kit.height"),
        Entry::Action("kit.height.apply"),
        Entry::Toggle("kit.endless"),
        Entry::Toggle("kit.antiarrest"),
        Entry::Toggle("kit.nodispatch"),
        Entry::Readout("kit.status"),
    ]);
    add_rows(menu, "Vehicles", None, &[
        Entry::Choice("kit.autopilot.speed"),
        Entry::Action("kit.autopilot.go"),
        Entry::Action("kit.autopilot.stop"),
        Entry::Action("kit.lastcar.enter"),
        Entry::Action("kit.lastcar.bring"),
        Entry::Choice("kit.carmod"),
        Entry::Action("kit.carmod.apply"),
        Entry::Readout("kit.status"),
    ]);
    add_rows(menu, "Weapons", None, &[Entry::Toggle("kit.infammo"), Entry::Readout("kit.status")]);
    add_rows(menu, "World", None, &[
        Entry::Action("kit.map.reveal"),
        Entry::Toggle("kit.calm"),
        Entry::Action("kit.unstick"),
        Entry::Readout("kit.status"),
    ]);
    menu.set_options("kit.strength", STRENGTHS);
    menu.set_choice("kit.strength", "100");
    menu.set_options("kit.height", HEIGHTS);
    menu.set_choice("kit.height", "Default");
    menu.set_options("kit.autopilot.speed", SPEEDS);
    menu.set_choice("kit.autopilot.speed", "80 km/h");
    menu.set_options("kit.carmod", MOD_LABELS);
    menu.set_choice("kit.carmod", "Nitro kit");
    menu.set_readout("kit.status", "ready".to_owned());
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
        "kit.status" => "Last result",
        "kit.strength" => "Strength",
        "kit.strength.apply" => "Set strength",
        "kit.height" => "Height",
        "kit.height.apply" => "Set height",
        "kit.endless" => "Infinite stamina, breath & ability",
        "kit.antiarrest" => "Never busted",
        "kit.nodispatch" => "No police dispatch",
        "kit.autopilot.speed" => "Autopilot speed",
        "kit.autopilot.go" => "Autopilot to waypoint",
        "kit.autopilot.stop" => "Stop autopilot",
        "kit.lastcar.enter" => "Get in last car",
        "kit.lastcar.bring" => "Bring last car here",
        "kit.carmod" => "Car mod",
        "kit.carmod.apply" => "Install car mod",
        "kit.infammo" => "Infinite ammo (all types)",
        "kit.map.reveal" => "Reveal whole map",
        "kit.calm" => "Calm city",
        "kit.unstick" => "Clear stuck loading / screen",
        _ => return None,
    })
}

pub(crate) fn hint(entry: &Entry) -> Option<&'static str> {
    Some(match entry {
        Entry::Choice("kit.strength") | Entry::Action("kit.strength.apply") => {
            "Your character's strength rank, 0 to 100; saved with your game"
        }
        Entry::Choice("kit.height") | Entry::Action("kit.height.apply") => {
            "Scales your character's skeleton; Default puts the game's height back"
        }
        Entry::Toggle("kit.endless") => "Stamina, underwater breath and all three ability bars stay full",
        Entry::Toggle("kit.antiarrest") => "An arrest is cancelled the moment it starts",
        Entry::Toggle("kit.nodispatch") => "No police are sent and crimes are not reported while on",
        Entry::Choice("kit.autopilot.speed") | Entry::Action("kit.autopilot.go") => {
            "Set a map waypoint, sit in the driver seat, then press: the car drives itself there"
        }
        Entry::Action("kit.autopilot.stop") => "Hands the wheel back to you",
        Entry::Action("kit.lastcar.enter") => "Puts you in the driver seat of the last car you drove",
        Entry::Action("kit.lastcar.bring") => "Moves the last car you drove to just in front of you",
        Entry::Choice("kit.carmod") | Entry::Action("kit.carmod.apply") => {
            "Pick a mod, then press Install; says so if the car cannot take it"
        }
        Entry::Toggle("kit.infammo") => "Every gun and throwable never runs out while on",
        Entry::Action("kit.map.reveal") => "Clears the fog over the whole map, a little each frame",
        Entry::Toggle("kit.calm") => "People stop reacting to crashes, shots and explosions",
        Entry::Action("kit.unstick") => "Turns off a stuck loading spinner and closes stuck phone/UI screens",
        Entry::Readout("kit.status") => "What the last of these rows did",
        _ => return None,
    })
}

pub fn script_thread_tick(image: usize) {
    if image == 0 {
        return;
    }
    let mut guard = match STATE.lock() {
        Ok(g) => g,
        Err(e) => e.into_inner(),
    };
    let state = guard.get_or_insert_with(|| State { applied: HashMap::new(), fog_next: None });
    let asked: Vec<&'static str> = match ASKED.lock() {
        Ok(mut a) => std::mem::take(&mut *a),
        Err(_) => Vec::new(),
    };
    for name in asked {
        let line = run(image, state, name);
        report(line);
    }
    if let Some(next) = state.fog_next {
        state.fog_next = reveal_some(image, next);
        if state.fog_next.is_none() {
            report("Reveal whole map: done".to_owned());
        }
    }
    let now = Instant::now();
    for held in HELD {
        let on = menu::toggle(held.name);
        let last = state.applied.get(held.name).copied();
        let due = match last {
            None => on,
            Some((was, at)) => was != on || (on && (held.every_tick || now.duration_since(at) >= HOLD_EVERY)),
        };
        if !due {
            continue;
        }
        let changed = last.is_none_or(|(was, _)| was != on);
        if let Some(missing) = missing(held.needs) {
            if changed {
                report(format!("{}: {missing} is not in this game version", label(held.name).unwrap_or(held.name)));
            }
            state.applied.insert(held.name, (on, now));
            continue;
        }
        let done = (held.apply)(image, on);
        if changed {
            menu::set_readout(
                "kit.status",
                format!("{}: {}", label(held.name).unwrap_or(held.name), if on { "on" } else { "off" }),
            );
        }
        if done || !on {
            state.applied.insert(held.name, (on, now));
        }
    }
}

fn report(line: String) {
    crate::scan::log(&format!("kit: {line}"));
    menu::set_readout("kit.status", line.clone());
    menu::notify(line);
}

fn missing(needs: &[&'static str]) -> Option<&'static str> {
    needs.iter().copied().find(|name| !crate::natives::is_bound(name))
}

/// A guarded call: `None` when the native is not bound or faulted.
fn call(image: usize, name: &str, args: &mut [u64], ret: u32) -> Option<[u64; 4]> {
    crate::natives::call_guarded(image, name, args, ret).ok().flatten()
}

#[cfg(test)]
mod tests {
    #[test]
    fn mod_labels_match_the_table() {
        let table: Vec<&str> = super::MODS.iter().map(|(l, _)| *l).collect();
        assert_eq!(table, super::MOD_LABELS);
    }

    #[test]
    fn a_position_packs_as_the_game_reads_it() {
        let p = super::vec3(1.0, -2.0, 3.0);
        assert_eq!(f32::from_bits(p[0] as u32), 1.0);
        assert_eq!(f32::from_bits((p[0] >> 32) as u32), -2.0);
        assert_eq!(f32::from_bits(p[1] as u32), 3.0);
    }
}

fn float(value: f32) -> u64 {
    u64::from(value.to_bits())
}

/// A position as the two slots natives take a `Vector3` in.
fn vec3(x: f32, y: f32, z: f32) -> [u64; 2] {
    [u64::from(x.to_bits()) | (u64::from(y.to_bits()) << 32), u64::from(z.to_bits())]
}

fn pick<T: Copy>(name: &str, labels: &[&str], values: &[T]) -> Option<T> {
    let chosen = menu::choice(name)?;
    labels.iter().position(|l| *l == chosen).and_then(|i| values.get(i).copied())
}

fn run(image: usize, state: &mut State, name: &'static str) -> String {
    let title = label(name).unwrap_or(name);
    let needs = ACTIONS.iter().find(|(n, _)| *n == name).map_or(&[][..], |(_, needs)| *needs);
    if let Some(missing) = missing(needs) {
        return format!("{title}: {missing} is not in this game version");
    }
    let Some(ped) = player_ped_ref(image) else {
        return format!("{title}: no player yet");
    };
    match name {
        "kit.strength.apply" => {
            let value = pick("kit.strength", STRENGTHS, STRENGTH_VALUES).unwrap_or(100);
            match call(image, "SET_ATTRIBUTE_BASE_RANK", &mut [ped[0], ped[1], 19, value], 0) {
                Some(_) => format!("strength set to {value}"),
                None => format!("{title}: the game refused it"),
            }
        }
        "kit.height.apply" => {
            let cm = pick("kit.height", HEIGHTS, HEIGHT_VALUES).unwrap_or(0);
            match call(image, "SET_PED_HEIGHT_CM", &mut [ped[0], ped[1], cm], 1) {
                Some(_) if cm == 0 => "height back to the game's own".to_owned(),
                Some(_) => format!("height set to {cm} cm"),
                None => format!("{title}: the game refused it"),
            }
        }
        "kit.autopilot.go" => autopilot(image, ped),
        "kit.autopilot.stop" => {
            call(image, "CLEAR_PED_TASKS", &mut [ped[0], ped[1], 0], 0);
            "autopilot off: the wheel is yours".to_owned()
        }
        "kit.lastcar.enter" => {
            let Some(car) = last_car(image) else { return "no last car found".to_owned() };
            match call(image, "SET_PED_INTO_VEHICLE", &mut [ped[0], ped[1], car[0], car[1], u64::MAX], 0) {
                Some(_) => "in your last car".to_owned(),
                None => format!("{title}: the game refused it"),
            }
        }
        "kit.lastcar.bring" => bring_last_car(image, ped),
        "kit.map.reveal" => {
            state.fog_next = Some(0);
            "revealing the map...".to_owned()
        }
        "kit.carmod.apply" => install_mod(image),
        "kit.unstick" => {
            call(image, "BUSYSPINNER_OFF", &mut [], 0);
            if crate::natives::is_bound("_CLOSE_ALL_UIAPPS") {
                call(image, "_CLOSE_ALL_UIAPPS", &mut [], 1);
            }
            "loading spinner off, stuck screens closed".to_owned()
        }
        _ => format!("{title}: nothing to do"),
    }
}

fn last_car(image: usize) -> Option<[u64; 2]> {
    let ret = call(image, "GET_PLAYERS_LAST_VEHICLE", &mut [], 2)?;
    (ret[0] != 0 || ret[1] != 0).then_some([ret[0], ret[1]])
}

fn bring_last_car(image: usize, ped: [u64; 2]) -> String {
    let Some(car) = last_car(image) else { return "no last car found".to_owned() };
    let Some(at) = entity_coords_native(image, ped) else { return "no position yet".to_owned() };
    let forward = call(image, "GET_ENTITY_FORWARD_VECTOR", &mut [ped[0], ped[1]], 2).unwrap_or_default();
    let fx = f32::from_bits(forward[0] as u32);
    let fy = f32::from_bits((forward[0] >> 32) as u32);
    let len = (fx * fx + fy * fy).sqrt();
    let (dx, dy) = if len > 0.01 { (fx / len * 6.0, fy / len * 6.0) } else { (6.0, 0.0) };
    if crate::pedpool::teleport_entity(image, car, [at[0] + dx, at[1] + dy, at[2]]) {
        "last car brought in front of you".to_owned()
    } else {
        "bring last car: the move did not match this game version".to_owned()
    }
}

fn autopilot(image: usize, ped: [u64; 2]) -> String {
    let Some(car) = player_vehicle_guid(image) else {
        return "autopilot: get in the driver seat first".to_owned();
    };
    let Some(target) = waypoint_coords(image) else {
        return "autopilot: set a map waypoint first".to_owned();
    };
    let kmh = pick("kit.autopilot.speed", SPEEDS, SPEED_VALUES).unwrap_or(80.0);
    let dest = vec3(target[0], target[1], target[2]);
    let mut args = [
        ped[0],
        ped[1],
        car[0],
        car[1],
        dest[0],
        dest[1],
        float(kmh / 3.6),
        0,
        0,
        AUTOPILOT_STYLE,
        float(8.0),
        float(-1.0),
    ];
    match call(image, "TASK_VEHICLE_DRIVE_TO_COORD", &mut args, 0) {
        Some(_) => format!("autopilot on at {kmh:.0} km/h: press Stop autopilot to take over"),
        None => "autopilot: the game refused it".to_owned(),
    }
}

fn install_mod(image: usize) -> String {
    let Some(car) = player_vehicle_guid(image) else {
        return "car mod: get in a car first".to_owned();
    };
    let chosen = menu::choice("kit.carmod").unwrap_or("Nitro kit");
    let Some(&(label, hash)) = MODS.iter().find(|(l, _)| *l == chosen) else {
        return "car mod: pick a mod".to_owned();
    };
    let candidates: Vec<u32> = if hash == 0 { NITRO_KITS.to_vec() } else { vec![hash] };
    for recipe in candidates {
        let fits = call(image, "IS_RECIPE_AVAILABLE_FOR_VEHICLE", &mut [car[0], car[1], u64::from(recipe)], 1)
            .is_some_and(|r| r[0] as u8 != 0);
        if !fits {
            continue;
        }
        return match call(image, "ADD_VEHICLE_RECIPE", &mut [car[0], car[1], u64::from(recipe)], 0) {
            Some(_) => format!("{label} installed"),
            None => format!("{label}: the game refused it"),
        };
    }
    format!("{label}: this car cannot take it")
}

/// Reveals up to [`FOG_PER_TICK`] grid points from `next`; the next point, or `None` when done.
fn reveal_some(image: usize, next: u32) -> Option<u32> {
    let total = FOG_SIDE * FOG_SIDE;
    let end = (next + FOG_PER_TICK).min(total);
    for i in next..end {
        let x = (i % FOG_SIDE) as f32 * FOG_STEP - FOG_ORIGIN;
        let y = (i / FOG_SIDE) as f32 * FOG_STEP - FOG_ORIGIN;
        let p = vec3(x, y, 0.0);
        if call(image, "SET_MINIMAP_FOW_REVEAL_COORDINATE", &mut [p[0], p[1], FOG_LAYER], 0).is_none() {
            return None;
        }
    }
    (end < total).then_some(end)
}

fn endless(image: usize, on: bool) -> bool {
    if !on {
        return true;
    }
    let Some(ped) = player_ped_ref(image) else { return false };
    call(image, "RESET_PED_STAMINA", &mut [ped[0], ped[1]], 0);
    if crate::natives::is_bound("SET_PLAYER_UNDERWATER_BREATH_PERCENT")
        && let Some(player) = crate::natives::call(image, "GET_PLAYER_INDEX", &mut [], 1)
    {
        call(image, "SET_PLAYER_UNDERWATER_BREATH_PERCENT", &mut [player[0], float(100.0)], 0);
    }
    if crate::natives::is_bound("VI_FILL_PLAYER_SPECIAL_ABILITY_PART") {
        for bar in 0..3 {
            call(image, "VI_FILL_PLAYER_SPECIAL_ABILITY_PART", &mut [ped[0], ped[1], 0, bar], 0);
        }
    }
    true
}

fn anti_arrest(image: usize, on: bool) -> bool {
    if !on {
        return true;
    }
    let Some(ped) = player_ped_ref(image) else { return false };
    let arrested = call(image, "IS_PLAYER_BEING_ARRESTED", &mut [ped[0], ped[1], 0], 1).is_some_and(|r| r[0] as u8 != 0);
    if arrested {
        call(image, "RESET_PLAYER_ARREST_STATE", &mut [ped[0], ped[1]], 0);
    }
    true
}

fn no_dispatch(image: usize, on: bool) -> bool {
    let a = call(image, "SET_POLICE_DISPATCH_DISABLED", &mut [u64::from(on)], 0).is_some();
    let b = call(image, "SET_CRIME_REPORTS_DISABLED", &mut [u64::from(on)], 0).is_some();
    a && b
}

fn infinite_ammo(image: usize, on: bool) -> bool {
    let Some(ped) = player_ped_ref(image) else { return !on };
    call(image, "SET_PED_INFINITE_AMMO_ALL", &mut [ped[0], ped[1], u64::from(on)], 0).is_some()
}

fn calm_city(image: usize, on: bool) -> bool {
    if !on {
        return true;
    }
    call(image, "SUPPRESS_SHOCKING_EVENTS_NEXT_FRAME", &mut [], 0).is_some()
}
