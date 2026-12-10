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
    Held { name: "more.time.freeze", needs: &[], apply: freeze_clock, every_tick: false },
    Held { name: "more.time.pc", needs: &["SET_CLOCK_TIME"], apply: follow_pc_clock, every_tick: false },
    Held { name: "more.nocops", needs: &["SET_CREATE_RANDOM_COPS"], apply: no_cops, every_tick: false },
    Held { name: "more.notrains", needs: &["SET_RANDOM_TRAINS"], apply: no_trains, every_tick: false },
    Held { name: "more.noboats", needs: &["SET_RANDOM_BOATS"], apply: no_boats, every_tick: false },
    Held { name: "more.flee", needs: &["SET_ALL_RANDOM_PEDS_FLEE_THIS_FRAME"], apply: everyone_flees, every_tick: true },
    Held { name: "more.freeze", needs: &["FREEZE_ENTITY_POSITION"], apply: freeze_me, every_tick: false },
    Held { name: "more.nogravity", needs: &["SET_ENTITY_HAS_GRAVITY"], apply: no_gravity, every_tick: false },
    Held { name: "more.autowalk", needs: &["SIMULATE_PLAYER_INPUT_GAIT", "GET_PLAYER_INDEX"], apply: auto_walk, every_tick: false },
    Held {
        name: "more.keepvitals",
        needs: &["VI_SET_PED_VITAL", "VI_GET_PED_VITAL_MAX", "VI_GET_PED_VITAL"],
        apply: keep_vitals,
        every_tick: false,
    },
    Held {
        name: "more.veh.autorepair",
        needs: &["SET_VEHICLE_FIXED", "GET_VEHICLE_ENGINE_HEALTH", "GET_VEHICLE_BODY_HEALTH"],
        apply: auto_repair,
        every_tick: false,
    },
    Held { name: "more.veh.interior", needs: &["SET_VEHICLE_INTERIORLIGHT"], apply: interior_light, every_tick: false },
    Held {
        name: "more.traffic.hold",
        needs: &[
            "SET_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME",
            "SET_RANDOM_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME",
            "SET_PARKED_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME",
        ],
        apply: hold_traffic,
        every_tick: true,
    },
];

/// One-off actions: the menu name and the natives it needs.
const ACTIONS: &[(&str, &[&str])] = &[
    ("more.clean", &["CLEAR_PED_BLOOD_DAMAGE", "CLEAR_PED_WETNESS"]),
    ("more.extinguish", &["STOP_ENTITY_FIRE"]),
    ("more.veh.fix", &["SET_VEHICLE_FIXED"]),
    ("more.veh.wash", &["SET_VEHICLE_DIRT_LEVEL"]),
    ("more.veh.engine.on", &["SET_VEHICLE_ENGINE_ON"]),
    ("more.veh.engine.off", &["SET_VEHICLE_ENGINE_ON"]),
    ("more.veh.engine.kill", &["SET_VEHICLE_ENGINE_HEALTH", "SET_VEHICLE_ENGINE_ON"]),
    ("more.veh.doors.open", &["SET_VEHICLE_DOOR_OPEN"]),
    ("more.veh.locks.apply", &["SET_VEHICLE_DOORS_LOCKED"]),
    ("more.veh.lights.apply", &["SET_VEHICLE_LIGHTS"]),
    ("more.tp.save", &["GET_ENTITY_HEADING"]),
    ("more.tp.load", &["START_PLAYER_TELEPORT", "GET_PLAYER_INDEX"]),
    ("more.tp.up", &["START_PLAYER_TELEPORT", "GET_PLAYER_INDEX"]),
    ("more.tp.down", &["START_PLAYER_TELEPORT", "GET_PLAYER_INDEX"]),
    ("more.time.apply", &["SET_CLOCK_TIME"]),
    ("more.fires.out", &["STOP_FIRE_IN_RANGE"]),
    ("more.radio.next", &["SKIP_RADIO_FORWARD"]),
    ("more.fx.clear", &["ANIMPOSTFX_STOP_ALL", "CLEAR_TIMECYCLE_MODIFIER"]),
    ("more.shake.stop", &["STOP_GAMEPLAY_CAM_SHAKING"]),
    ("more.maxhealth.apply", &["SET_PED_MAX_HEALTH", "SET_ENTITY_HEALTH"]),
    ("more.regen.apply", &["SET_PLAYER_HEALTH_RECHARGE_MULTIPLIER", "GET_PLAYER_INDEX"]),
    ("more.maxwanted.apply", &["SET_MAX_WANTED_LEVEL"]),
    ("more.accuracy.apply", &["SET_PED_ACCURACY"]),
    ("more.sweat.apply", &["SET_PED_SWEAT"]),
    ("more.vitals", &["VI_SET_PED_VITAL", "VI_GET_PED_VITAL_MAX"]),
    ("more.jump", &["TASK_JUMP"]),
    ("more.die", &["SET_ENTITY_HEALTH"]),
    ("more.second.bring", &["VI_GET_SECONDARY_PLAYER_PED", "SET_ENTITY_COORDS"]),
    ("more.second.goto", &["VI_GET_SECONDARY_PLAYER_PED", "START_PLAYER_TELEPORT", "GET_PLAYER_INDEX"]),
    ("more.tp.waypoint.off", &["SET_WAYPOINT_OFF"]),
    ("more.veh.stop", &["SET_VEHICLE_FORWARD_SPEED"]),
    ("more.veh.doors.close", &["SET_VEHICLE_DOORS_SHUT"]),
    ("more.veh.doors.break", &["SET_VEHICLE_DOOR_BROKEN"]),
    ("more.veh.steer.apply", &["SET_VEHICLE_STEER_BIAS"]),
    ("more.time.plus", &["ADD_TO_CLOCK_TIME"]),
    ("more.time.minus", &["SET_CLOCK_TIME", "GET_CLOCK_HOURS", "GET_CLOCK_MINUTES"]),
    ("more.cars.repair", &["SET_VEHICLE_FIXED"]),
    ("more.shake.apply", &["SET_GAMEPLAY_CAM_SHAKE_AMPLITUDE"]),
    ("more.filter.apply", &["SET_TIMECYCLE_MODIFIER_STRENGTH"]),
];

/// Pick lists and the values each label stands for.
const MAX_HEALTHS: &[&str] = &["200", "500", "1000", "5000", "10000"];
const MAX_HEALTH_VALUES: &[u64] = &[200, 500, 1000, 5000, 10000];
const REGENS: &[&str] = &["Off", "Half", "Normal", "Double", "5x", "10x"];
const REGEN_VALUES: &[f32] = &[0.0, 0.5, 1.0, 2.0, 5.0, 10.0];
const WANTED_MAX: &[&str] = &["0 stars", "1 star", "2 stars", "3 stars", "4 stars", "5 stars"];
const ACCURACIES: &[&str] = &["0%", "25%", "50%", "75%", "100%"];
const ACCURACY_VALUES: &[u64] = &[0, 25, 50, 75, 100];
const SWEATS: &[&str] = &["Dry", "Damp", "Sweaty", "Soaked"];
const SWEAT_VALUES: &[f32] = &[0.0, 33.0, 66.0, 100.0];
const STEERS: &[&str] = &["-1.0", "-0.5", "Straight", "+0.5", "+1.0"];
const STEER_VALUES: &[f32] = &[-1.0, -0.5, 0.0, 0.5, 1.0];
const TRAFFIC: &[&str] = &["None", "Light", "Normal", "Busy", "Packed"];
const TRAFFIC_VALUES: &[f32] = &[0.0, 0.5, 1.0, 2.0, 3.0];
const SHAKES: &[&str] = &["0", "0.5", "1", "2", "5"];
const SHAKE_VALUES: &[f32] = &[0.0, 0.5, 1.0, 2.0, 5.0];
const FILTERS: &[&str] = &["Off", "Half", "Normal", "Strong", "Double"];
const FILTER_VALUES: &[f32] = &[0.0, 0.5, 1.0, 1.5, 2.0];
/// The vital slots the game takes (scripthook-vi: index 0..5).
const VITALS: u64 = 6;
/// Most nearby vehicles one Repair press touches.
const REPAIR_MAX: usize = 24;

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
        Entry::Action("more.veh.engine.kill"),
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
    add_rows(menu, "Player", Some(Entry::Action("more.tp.down")), &[
        Entry::Action("more.tp.waypoint.off"),
        Entry::Action("more.second.goto"),
        Entry::Action("more.second.bring"),
    ]);
    add_rows(menu, "Player", Some(Entry::Toggle("extras.wanted.never")), &[
        Entry::Choice("more.maxwanted"),
        Entry::Action("more.maxwanted.apply"),
    ]);
    add_rows(menu, "Player", Some(Entry::Action("more.extinguish")), &[
        Entry::Action("more.vitals"),
        Entry::Toggle("more.keepvitals"),
        Entry::Choice("more.maxhealth"),
        Entry::Action("more.maxhealth.apply"),
        Entry::Choice("more.regen"),
        Entry::Action("more.regen.apply"),
        Entry::Toggle("more.freeze"),
        Entry::Toggle("more.nogravity"),
        Entry::Toggle("more.autowalk"),
        Entry::Action("more.jump"),
        Entry::Choice("more.accuracy"),
        Entry::Action("more.accuracy.apply"),
        Entry::Choice("more.sweat"),
        Entry::Action("more.sweat.apply"),
        Entry::Action("more.die"),
    ]);
    add_rows(menu, "Vehicles", Some(Entry::Action("more.veh.fix")), &[Entry::Toggle("more.veh.autorepair")]);
    add_rows(menu, "Vehicles", Some(Entry::Action("more.veh.engine.off")), &[Entry::Action("more.veh.stop")]);
    add_rows(menu, "Vehicles", Some(Entry::Action("more.veh.doors.open")), &[
        Entry::Action("more.veh.doors.close"),
        Entry::Action("more.veh.doors.break"),
    ]);
    add_rows(menu, "Vehicles", Some(Entry::Action("more.veh.lights.apply")), &[
        Entry::Toggle("more.veh.interior"),
        Entry::Choice("more.veh.steer"),
        Entry::Action("more.veh.steer.apply"),
    ]);
    add_rows(menu, "Weather", Some(Entry::Action("more.time.apply")), &[
        Entry::Action("more.time.plus"),
        Entry::Action("more.time.minus"),
    ]);
    add_rows(menu, "World", Some(Entry::Action("more.shake.stop")), &[
        Entry::Choice("more.traffic"),
        Entry::Toggle("more.traffic.hold"),
        Entry::Action("more.cars.repair"),
        Entry::Choice("more.shake"),
        Entry::Action("more.shake.apply"),
        Entry::Choice("more.filter"),
        Entry::Action("more.filter.apply"),
    ]);
    menu.set_options("more.maxhealth", MAX_HEALTHS);
    menu.set_choice("more.maxhealth", "1000");
    menu.set_options("more.regen", REGENS);
    menu.set_choice("more.regen", "Normal");
    menu.set_options("more.maxwanted", WANTED_MAX);
    menu.set_choice("more.maxwanted", "5 stars");
    menu.set_options("more.accuracy", ACCURACIES);
    menu.set_choice("more.accuracy", "100%");
    menu.set_options("more.sweat", SWEATS);
    menu.set_options("more.veh.steer", STEERS);
    menu.set_choice("more.veh.steer", "Straight");
    menu.set_options("more.traffic", TRAFFIC);
    menu.set_choice("more.traffic", "Normal");
    menu.set_options("more.shake", SHAKES);
    menu.set_options("more.filter", FILTERS);
    menu.set_choice("more.filter", "Normal");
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
pub(crate) fn add_rows(menu: &mut menu::Menu, page: &str, after: Option<Entry>, rows: &[Entry]) {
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
        "more.veh.engine.kill" => "Destroy my engine",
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
        "more.maxhealth" => "Max health",
        "more.maxhealth.apply" => "Set max health",
        "more.regen" => "Health recharge",
        "more.regen.apply" => "Set health recharge",
        "more.maxwanted" => "Most stars allowed",
        "more.maxwanted.apply" => "Set most stars",
        "more.accuracy" => "Aim accuracy",
        "more.accuracy.apply" => "Set aim accuracy",
        "more.sweat" => "Sweat",
        "more.sweat.apply" => "Set sweat",
        "more.vitals" => "Fill all vitals",
        "more.keepvitals" => "Keep all vitals full",
        "more.freeze" => "Freeze in place",
        "more.nogravity" => "No gravity on you",
        "more.autowalk" => "Walk forward by itself",
        "more.jump" => "Jump",
        "more.die" => "Die and respawn",
        "more.second.bring" => "Bring the other character here",
        "more.second.goto" => "Go to the other character",
        "more.tp.waypoint.off" => "Remove map waypoint",
        "more.veh.autorepair" => "Auto repair",
        "more.veh.stop" => "Stop dead",
        "more.veh.doors.close" => "Close all doors",
        "more.veh.doors.break" => "Break off doors",
        "more.veh.interior" => "Interior light",
        "more.veh.steer" => "Steering pull",
        "more.veh.steer.apply" => "Set steering pull",
        "more.time.plus" => "Forward one hour",
        "more.time.minus" => "Back one hour",
        "more.traffic" => "Traffic amount",
        "more.traffic.hold" => "Hold traffic amount",
        "more.cars.repair" => "Repair nearby vehicles",
        "more.shake" => "Camera shake strength",
        "more.shake.apply" => "Set camera shake strength",
        "more.filter" => "Colour filter strength",
        "more.filter.apply" => "Set colour filter strength",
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
        Entry::Choice("more.maxhealth") | Entry::Action("more.maxhealth.apply") => "Raises your health cap and fills you to it",
        Entry::Choice("more.regen") | Entry::Action("more.regen.apply") => "How fast health comes back by itself",
        Entry::Choice("more.maxwanted") | Entry::Action("more.maxwanted.apply") => "The most stars the police can give you",
        Entry::Choice("more.accuracy") | Entry::Action("more.accuracy.apply") => "Your character's aim accuracy",
        Entry::Toggle("more.keepvitals") | Entry::Action("more.vitals") => "Health, armour and the other vital bars",
        Entry::Toggle("more.autowalk") => "Your character walks forward until switched off",
        Entry::Action("more.second.bring") | Entry::Action("more.second.goto") => "The other lead character in story mode",
        Entry::Toggle("more.veh.autorepair") => "Fixes your vehicle whenever it takes damage",
        Entry::Choice("more.veh.steer") | Entry::Action("more.veh.steer.apply") => "Makes your vehicle pull to one side",
        Entry::Choice("more.traffic") | Entry::Toggle("more.traffic.hold") => "Pick an amount, then switch Hold on",
        Entry::Action("more.cars.repair") => "Fixes vehicles within the radius above",
        Entry::Choice("more.shake") | Entry::Action("more.shake.apply") => "Strength of a camera shake that is already going",
        Entry::Choice("more.filter") | Entry::Action("more.filter.apply") => "Strength of the current colour filter",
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
    // PAUSE_CLOCK reads a null clock on this build and crashes; hold it by setting it.
    crate::weather::freeze_clock(image, on)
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

fn freeze_me(image: usize, on: bool) -> bool {
    ped_call(image, "FREEZE_ENTITY_POSITION", flag(on))
}

fn no_gravity(image: usize, on: bool) -> bool {
    ped_call(image, "SET_ENTITY_HAS_GRAVITY", flag(!on))
}

fn player_index(image: usize) -> Option<u64> {
    call(image, "GET_PLAYER_INDEX", &mut [], 1).map(|r| r[0] & 0xFFFF_FFFF)
}

/// scripthook-vi re-sends one second of forward walking while on.
fn auto_walk(image: usize, on: bool) -> bool {
    if !on {
        return true;
    }
    let Some(player) = player_index(image) else {
        return false;
    };
    call(image, "SIMULATE_PLAYER_INPUT_GAIT", &mut [player, float(1.0), 1000, float(0.0), 0, 0], 0).is_some()
}

fn ret_float(r: [u64; 4]) -> f32 {
    f32::from_bits(r[0] as u32)
}

/// Fills each vital to its max; with `only_low`, only those below it.
fn fill_vitals(image: usize, ped: [u64; 2], only_low: bool) -> bool {
    let mut any = false;
    for i in 0..VITALS {
        let Some(max) = call(image, "VI_GET_PED_VITAL_MAX", &mut [ped[0], ped[1], i], 1).map(ret_float) else {
            return false;
        };
        if max <= 0.0 {
            continue;
        }
        if only_low {
            let now = call(image, "VI_GET_PED_VITAL", &mut [ped[0], ped[1], i], 1).map_or(max, ret_float);
            if now >= max {
                continue;
            }
        }
        any |= call(image, "VI_SET_PED_VITAL", &mut [ped[0], ped[1], float(max), i], 0).is_some();
    }
    any || only_low
}

fn keep_vitals(image: usize, on: bool) -> bool {
    if !on {
        return true;
    }
    let Some(ped) = player_ped_ref(image) else {
        return false;
    };
    fill_vitals(image, ped, true)
}

fn auto_repair(image: usize, on: bool) -> bool {
    if !on {
        return true;
    }
    // On foot there is nothing to fix.
    let Some(car) = player_vehicle_guid(image) else {
        return true;
    };
    let engine = call(image, "GET_VEHICLE_ENGINE_HEALTH", &mut [car[0], car[1]], 1).map_or(0.0, ret_float);
    let body = call(image, "GET_VEHICLE_BODY_HEALTH", &mut [car[0], car[1]], 1).map_or(0.0, ret_float);
    // scripthook-vi fixes below 900 of 1000; this build has read 0..1 healths too.
    let low = |h: f32| if h > 1.5 { h < 900.0 } else { h < 0.9 };
    if low(engine) || low(body) {
        return call(image, "SET_VEHICLE_FIXED", &mut [car[0], car[1]], 0).is_some();
    }
    true
}

fn interior_light(image: usize, on: bool) -> bool {
    let Some(car) = player_vehicle_guid(image) else {
        return true;
    };
    call(image, "SET_VEHICLE_INTERIORLIGHT", &mut [car[0], car[1], flag(on)], 0).is_some()
}

fn hold_traffic(image: usize, on: bool) -> bool {
    if !on {
        return true;
    }
    let amount = float(TRAFFIC_VALUES[choice_index("more.traffic", TRAFFIC)]);
    [
        "SET_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME",
        "SET_RANDOM_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME",
        "SET_PARKED_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME",
    ]
    .iter()
    .all(|name| call(image, name, &mut [amount], 0).is_some())
}

/// The other lead's ped, if there is one and it is not the player.
fn second_ped(image: usize, me: [u64; 2]) -> Option<[u64; 2]> {
    let r = call(image, "VI_GET_SECONDARY_PLAYER_PED", &mut [], 2)?;
    let other = [r[0], r[1]];
    (other != [0, 0] && other != me).then_some(other)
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

/// scripthook-vi's `MoveTo` for other people; the player goes through the game's own
/// teleport (see [`crate::pedpool::teleport_entity`]).
fn move_to(image: usize, who: [u64; 2], at: [f32; 3]) -> bool {
    crate::pedpool::teleport_entity(image, who, at)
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
        "more.veh.engine.kill" => {
            // Engine health to 0 (this game's healths are 0..1): dead and smoking, but not
            // on fire, so a plane glides down and a helicopter loses power and spins.
            // Engine off with no restart; Fix vehicle brings it back.
            let Some(c) = car else { return format!("{title}: get in a vehicle first") };
            call(image, "SET_VEHICLE_ENGINE_HEALTH", &mut [c[0], c[1], float(0.0)], 0);
            call(image, "SET_VEHICLE_ENGINE_ON", &mut [c[0], c[1], 0, 1, 1], 0).is_some()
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
            { let _ = heading; move_to(image, who, at) }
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
        "more.maxhealth.apply" => {
            let Some(p) = ped else { return format!("{title}: no player yet") };
            let value = MAX_HEALTH_VALUES[choice_index("more.maxhealth", MAX_HEALTHS)];
            call(image, "SET_PED_MAX_HEALTH", &mut [p[0], p[1], value], 0).is_some()
                && call(image, "SET_ENTITY_HEALTH", &mut [p[0], p[1], value, 0, 0, 0, 0], 0).is_some()
        }
        "more.regen.apply" => {
            let Some(player) = player_index(image) else { return format!("{title}: no player yet") };
            let value = float(REGEN_VALUES[choice_index("more.regen", REGENS)]);
            call(image, "SET_PLAYER_HEALTH_RECHARGE_MULTIPLIER", &mut [player, value], 0).is_some()
        }
        "more.maxwanted.apply" => {
            let value = choice_index("more.maxwanted", WANTED_MAX) as u64;
            call(image, "SET_MAX_WANTED_LEVEL", &mut [value], 0).is_some()
        }
        "more.accuracy.apply" => {
            let Some(p) = ped else { return format!("{title}: no player yet") };
            let value = ACCURACY_VALUES[choice_index("more.accuracy", ACCURACIES)];
            call(image, "SET_PED_ACCURACY", &mut [p[0], p[1], value], 0).is_some()
        }
        "more.sweat.apply" => {
            let Some(p) = ped else { return format!("{title}: no player yet") };
            let value = float(SWEAT_VALUES[choice_index("more.sweat", SWEATS)]);
            call(image, "SET_PED_SWEAT", &mut [p[0], p[1], value], 0).is_some()
        }
        "more.vitals" => ped.is_some_and(|p| fill_vitals(image, p, false)),
        "more.jump" => ped.is_some_and(|p| call(image, "TASK_JUMP", &mut [p[0], p[1], 1], 0).is_some()),
        "more.die" => ped.is_some_and(|p| call(image, "SET_ENTITY_HEALTH", &mut [p[0], p[1], 0, 0, 0, 0, 0], 0).is_some()),
        "more.second.bring" | "more.second.goto" => {
            let Some(p) = ped else { return format!("{title}: no player yet") };
            let Some(other) = second_ped(image, p) else { return format!("{title}: there is no other character now") };
            if name == "more.second.bring" {
                let Some(at) = entity_coords_native(image, p) else { return format!("{title}: no position yet") };
                move_to(image, other, [at[0] + 1.5, at[1], at[2]])
            } else {
                let Some(at) = entity_coords_native(image, other) else { return format!("{title}: no position yet") };
                // scripthook-vi: a lead parked off the map sits high above it.
                if at[2] > 2000.0 {
                    return format!("{title}: the other character is off the map; bring them here instead");
                }
                let Some(who) = target(image) else { return format!("{title}: no player yet") };
                move_to(image, who, [at[0] + 1.0, at[1], at[2]])
            }
        }
        "more.tp.waypoint.off" => call(image, "SET_WAYPOINT_OFF", &mut [], 0).is_some(),
        "more.veh.stop" => {
            let Some(c) = car else { return format!("{title}: get in a vehicle first") };
            call(image, "SET_VEHICLE_FORWARD_SPEED", &mut [c[0], c[1], float(0.0), 0], 0).is_some()
        }
        "more.veh.doors.close" => {
            let Some(c) = car else { return format!("{title}: get in a vehicle first") };
            call(image, "SET_VEHICLE_DOORS_SHUT", &mut [c[0], c[1], 1], 0).is_some()
        }
        "more.veh.doors.break" => {
            let Some(c) = car else { return format!("{title}: get in a vehicle first") };
            (0..6).all(|door| call(image, "SET_VEHICLE_DOOR_BROKEN", &mut [c[0], c[1], door, 0], 0).is_some())
        }
        "more.veh.steer.apply" => {
            let Some(c) = car else { return format!("{title}: get in a vehicle first") };
            let value = float(STEER_VALUES[choice_index("more.veh.steer", STEERS)]);
            call(image, "SET_VEHICLE_STEER_BIAS", &mut [c[0], c[1], value], 0).is_some()
        }
        "more.time.plus" => call(image, "ADD_TO_CLOCK_TIME", &mut [1, 0, 0], 0).is_some(),
        "more.time.minus" => {
            let Some(h) = call(image, "GET_CLOCK_HOURS", &mut [], 1).map(|r| (r[0] & 0xFFFF_FFFF) % 24) else {
                return format!("{title}: the clock did not answer");
            };
            let m = call(image, "GET_CLOCK_MINUTES", &mut [], 1).map_or(0, |r| (r[0] & 0xFFFF_FFFF) % 60);
            call(image, "SET_CLOCK_TIME", &mut [(h + 23) % 24, m, 0, 0], 0).is_some()
        }
        "more.cars.repair" => {
            let radius = crate::extras::radius_choice(&menu::global());
            let cars = crate::pedpool::nearby_vehicle_targets(image, radius, REPAIR_MAX);
            let fixed = cars.iter().filter(|(c, _)| call(image, "SET_VEHICLE_FIXED", &mut [c[0], c[1]], 0).is_some()).count();
            return format!("{title}: {fixed} fixed");
        }
        "more.shake.apply" => {
            let value = float(SHAKE_VALUES[choice_index("more.shake", SHAKES)]);
            call(image, "SET_GAMEPLAY_CAM_SHAKE_AMPLITUDE", &mut [value], 0).is_some()
        }
        "more.filter.apply" => {
            let value = float(FILTER_VALUES[choice_index("more.filter", FILTERS)]);
            call(image, "SET_TIMECYCLE_MODIFIER_STRENGTH", &mut [value], 0).is_some()
        }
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
        assert_eq!(MAX_HEALTHS.len(), MAX_HEALTH_VALUES.len());
        assert_eq!(REGENS.len(), REGEN_VALUES.len());
        assert_eq!(ACCURACIES.len(), ACCURACY_VALUES.len());
        assert_eq!(SWEATS.len(), SWEAT_VALUES.len());
        assert_eq!(STEERS.len(), STEER_VALUES.len());
        assert_eq!(TRAFFIC.len(), TRAFFIC_VALUES.len());
        assert_eq!(SHAKES.len(), SHAKE_VALUES.len());
        assert_eq!(FILTERS.len(), FILTER_VALUES.len());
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
        assert!(has("Teleport", Entry::Action("more.tp.load")));
        assert!(has("Player", Entry::Toggle("more.policeignore")));
        assert!(has("Vehicles", Entry::Action("more.veh.wash")));
        assert!(has("World", Entry::Toggle("more.nocops")));
        assert!(has("Time", Entry::Action("more.time.plus")));
        assert!(has("Player", Entry::Action("more.vitals")));
        assert!(has("Teleport", Entry::Action("more.tp.waypoint.off")));
        assert!(has("Player", Entry::Action("more.maxwanted.apply")));
        assert!(has("Vehicles", Entry::Toggle("more.veh.autorepair")));
        assert!(has("Vehicles", Entry::Action("more.veh.doors.close")));
        assert!(has("Time", Entry::Action("more.time.minus")));
        assert!(has("World", Entry::Toggle("more.noboats")));
        assert!(!menu.pages.iter().any(|p| p.name == "Extra Tools"));
    }
}
