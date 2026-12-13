//! Three rows, the game calls and their arguments read from Nod Menu (Copyright (c) 2026
//! Travers, MIT) where it has them, written again for this menu:
//!
//! * World: slow motion with the game's own slow-motion sound (`ACTIVATE_AUDIO_SLOWMO_MODE`,
//!   mode `0xB419D101`, as Nod Menu passes it). Bullet time uses the same sound.
//! * NPC Torture: an animal attack. A gator or a shark is spawned beside a person (or you),
//!   made wild and set on them in combat; once it reaches them it bites (a knockdown, a
//!   yank toward its jaws and damage), since the game's own charge only shoves people.
//! * Vehicles: a helicopter's tail rotor gives out: the game's "out of control" state
//!   (`SET_VEHICLE_OUT_OF_CONTROL`, as Nod Menu calls it), a smoking engine, and the yaw
//!   spin a lost tail rotor gives, held until it comes down. Yours, the nearest one, or
//!   every one around. The game has no named call that breaks the rotor part itself.
//!
//! * Player: fall speed. A fall starts at the game's own speed and gets faster the nearer
//!   the ground is: extra gravity grows with the square of how much of the drop is done,
//!   up to the chosen multiple at the ground. Off in vehicles, with the chute out and in
//!   no-clip.
//!
//! As elsewhere, the panel records what was asked; the game's script thread makes the
//! calls. Every call is guarded, and a native missing from this build is named, not called.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::menu::{self, Entry};
use crate::pedpool::{entity_coords_native, entity_model_key_ref, player_ped_ref, player_vehicle_guid};
use crate::scriptvm::pack_xy;

/// The slow-motion sound mode the game's scripts use (as Nod Menu passes it).
const SLOWMO_SOUND: u64 = 0xB419_D101;
const SLOW_SPEEDS: &[&str] = &["0.5x", "0.3x", "0.15x"];
const ANIMALS: &[(&str, u64)] = &[
    ("Gator", 0xD824_844D_21A1_8524),
    ("Big gator", 0x2BAC_3FDB_15AB_81A9),
    ("Legendary gator", 0x3B07_B997_653A_57C7),
    ("Two-headed gator", 0x16CE_7804_4EED_2B21),
    ("Tiger shark", 0xCBA3_6F16_F601_27AB),
    ("Bull shark", 0x8490_9668_0F87_9F41),
    ("Great hammerhead", 0x617D_EE7E_ADF9_B4E4),
];
const ANIMAL_LABELS: &[&str] = &[
    "Gator",
    "Big gator",
    "Legendary gator",
    "Two-headed gator",
    "Tiger shark",
    "Bull shark",
    "Great hammerhead",
];
const PREYS: &[&str] = &["nearest person", "me"];
/// How long an animal is kept on its prey, told again every few seconds.
const HUNT_FOR: Duration = Duration::from_secs(40);
const HUNT_RETASK: Duration = Duration::from_secs(3);
/// How long a broken heli keeps spinning (or until it lands).
const SPIN_FOR: Duration = Duration::from_secs(20);
/// Yaw rate of a heli with no tail rotor, radians a second.
const SPIN_RATE: f32 = 3.2;
const HELI_RANGE: f32 = 600.0;
const FALL_MULTS: &[&str] = &["1.5x", "2x", "3x", "5x"];
/// A fall: going down faster than this (m/s), higher than this above the ground (m).
const FALL_START_MPS: f32 = -3.0;
const FALL_START_M: f32 = 2.0;
/// Fastest fall this row makes (m/s), and gravity (m/s²).
const FALL_MOST_MPS: f32 = -110.0;
const GRAVITY: f32 = 9.8;

const ACTIONS: &[&str] = &["kit2.solid", "kit2.animal.go", "kit2.heli.mine", "kit2.heli.nearest", "kit2.heli.all"];

struct Hunt {
    animal: [u64; 2],
    prey: [u64; 2],
    until: Instant,
    told: Instant,
    bit: Option<Instant>,
}

/// A bite: within this reach, this often, this much damage.
const BITE_REACH: f32 = 2.4;
const BITE_EVERY: Duration = Duration::from_millis(1100);
const BITE_DAMAGE: u64 = 34;

struct Pending {
    label: &'static str,
    prey: [u64; 2],
    before: Option<[u64; 2]>,
    since: Instant,
}

#[derive(Default)]
struct State {
    slow_on: bool,
    slow_at: Option<Instant>,
    sound_on: bool,
    pending: Option<Pending>,
    hunts: Vec<Hunt>,
    spinning: Vec<([u64; 2], Instant)>,
    fall: Option<Fall>,
}

/// The fall under way: the height it started from, the speed this row last gave (the
/// game may pull a fall back to its own top speed between ticks), and when.
struct Fall {
    top: f32,
    speed: f32,
    at: Instant,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
static ASKED: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());

pub fn install(menu: &mut menu::Menu) {
    use crate::more::add_rows;
    add_rows(menu, "World", None, &[
        Entry::Toggle("kit2.slowmo"),
        Entry::Choice("kit2.slowmo.speed"),
        Entry::Choice("kit2.animal"),
        Entry::Choice("kit2.animal.prey"),
        Entry::Action("kit2.animal.go"),
        Entry::Readout("kit2.status"),
    ]);
    add_rows(menu, "Player", None, &[
        Entry::Action("kit2.solid"),
        Entry::Toggle("kit2.fall"),
        Entry::Choice("kit2.fall.mult"),
    ]);
    add_rows(menu, "Vehicles", None, &[
        Entry::Action("kit2.heli.mine"),
        Entry::Action("kit2.heli.nearest"),
        Entry::Action("kit2.heli.all"),
    ]);
    menu.set_options("kit2.slowmo.speed", SLOW_SPEEDS);
    menu.set_choice("kit2.slowmo.speed", "0.3x");
    menu.set_options("kit2.fall.mult", FALL_MULTS);
    menu.set_choice("kit2.fall.mult", "2x");
    menu.set_options("kit2.animal", ANIMAL_LABELS);
    menu.set_choice("kit2.animal", "Gator");
    menu.set_options("kit2.animal.prey", PREYS);
    menu.set_choice("kit2.animal.prey", "nearest person");
    menu.set_readout("kit2.status", "ready".to_owned());
}

/// Present thread: hands the panel's actions to the script thread.
pub fn tick() {
    if !menu::visible() {
        return;
    }
    let mut menu = menu::global();
    for name in ACTIONS {
        if menu.take_action(name)
            && let Ok(mut asked) = ASKED.lock()
        {
            asked.push(name);
        }
    }
}

pub(crate) fn label(name: &str) -> Option<&'static str> {
    Some(match name {
        "kit2.slowmo" => "Slow-mo with sound",
        "kit2.slowmo.speed" => "Slow-mo speed",
        "kit2.fall" => "Faster falling",
        "kit2.fall.mult" => "Fall speed at the ground",
        "kit2.animal" => "Animal",
        "kit2.animal.prey" => "Attack who",
        "kit2.animal.go" => "Animal attack",
        "kit2.heli.mine" => "Break my heli's tail rotor",
        "kit2.heli.nearest" => "Break nearest heli's tail rotor",
        "kit2.heli.all" => "Break every heli's tail rotor",
        "kit2.status" => "Last result",
        "kit2.solid" => "Make me solid again",
        _ => return None,
    })
}

pub(crate) fn hint(entry: &Entry) -> Option<&'static str> {
    Some(match entry {
        Entry::Toggle("kit2.slowmo") | Entry::Choice("kit2.slowmo.speed") => {
            "The game slows down and its sound drags with it, like the game's own slow motion"
        }
        Entry::Choice("kit2.animal") | Entry::Action("kit2.animal.go") => {
            "Spawns it beside the target; it hunts them and bites (knockdown + damage); sharks need water"
        }
        Entry::Toggle("kit2.fall") => "Falls start at normal speed and speed up the nearer you get to the ground. Off in vehicles, with the parachute out and in no-clip",
        Entry::Choice("kit2.fall.mult") => "How strong gravity gets by the time you reach the ground (the game's own is 1x)",
        Entry::Choice("kit2.animal.prey") => "The nearest person around you, or you",
        Entry::Action("kit2.heli.mine") => "The heli you are in spins out and goes down (you are in it!)",
        Entry::Action("kit2.heli.nearest") => "The closest heli flying near you spins out and goes down",
        Entry::Action("kit2.heli.all") => "Every heli within 600 m spins out",
        Entry::Readout("kit2.status") => "What the last of these rows did",
        Entry::Action("kit2.solid") => "Walking through walls or falling through cars after no-clip? This turns your collision fully back on",
        _ => return None,
    })
}

fn call(image: usize, name: &str, args: &mut [u64], ret: u32) -> Option<[u64; 4]> {
    crate::natives::call_guarded(image, name, args, ret).ok().flatten()
}

fn f(v: f32) -> u64 {
    u64::from(v.to_bits())
}

fn report(line: String) {
    crate::scan::log(&format!("kit2: {line}"));
    menu::set_readout("kit2.status", line);
}

/// Turns the game's slow-motion sound on or off. Shared with bullet time; a repeat of the
/// same state is not sent again.
pub(crate) fn slow_sound(image: usize, on: bool) {
    static SOUND: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    use std::sync::atomic::Ordering;
    if SOUND.swap(on, Ordering::AcqRel) == on {
        return;
    }
    let name = if on { "ACTIVATE_AUDIO_SLOWMO_MODE" } else { "DEACTIVATE_AUDIO_SLOWMO_MODE" };
    call(image, name, &mut [SLOWMO_SOUND], 0);
}

fn fall_mult() -> f32 {
    match menu::choice("kit2.fall.mult") {
        Some("1.5x") => 1.5,
        Some("3x") => 3.0,
        Some("5x") => 5.0,
        _ => 2.0,
    }
}

/// The player's velocity (m/s), from the game.
fn velocity(image: usize, guid: [u64; 2]) -> Option<[f32; 3]> {
    let r = call(image, "GET_ENTITY_VELOCITY", &mut [guid[0], guid[1], 0], 2)?;
    let v = [f32::from_bits(r[0] as u32), f32::from_bits((r[0] >> 32) as u32), f32::from_bits(r[1] as u32)];
    v.iter().all(|x| x.is_finite()).then_some(v)
}

/// One tick of faster falling (see the top of this file).
fn fall_tick(image: usize, st: &mut State, me: [u64; 2], now: Instant) {
    let wanted = menu::toggle("kit2.fall")
        && !crate::pedpool::noclip_on()
        && crate::pedpool::vehicle_ped_is_using(image, me).is_none()
        // 1 opening, 2 open: the chute does the slowing then.
        && !call(image, "GET_PED_PARACHUTE_STATE", &mut [me[0], me[1]], 1)
            .is_some_and(|r| matches!(r[0] as u32 as i32, 1 | 2));
    let reading = if wanted { velocity(image, me) } else { None };
    let height = call(image, "GET_ENTITY_HEIGHT_ABOVE_GROUND", &mut [me[0], me[1], 1], 1)
        .map(|r| f32::from_bits(r[0] as u32))
        .filter(|h| h.is_finite());
    let (Some(v), Some(h)) = (reading, height) else {
        st.fall = None;
        return;
    };
    // A landing, a climb, or a hold in mid-air ends it; a new drop starts one.
    if h < 0.8 || v[2] > -1.0 {
        st.fall = None;
        return;
    }
    let fall = match st.fall.as_mut() {
        Some(fall) => fall,
        None if v[2] < FALL_START_MPS && h > FALL_START_M => {
            st.fall.insert(Fall { top: h, speed: v[2], at: now })
        }
        None => return,
    };
    // Stopped hard (water, a roof the height check missed, a grab): no more pushing.
    if fall.speed < -10.0 && v[2] > fall.speed * 0.5 {
        st.fall = None;
        return;
    }
    fall.top = fall.top.max(h);
    let dt = now.duration_since(fall.at).as_secs_f32().min(0.1);
    fall.at = now;
    // How much of the drop is done, squared: no change at the top, all of it at the ground.
    let done = (1.0 - h / fall.top).clamp(0.0, 1.0);
    let extra = GRAVITY * (fall_mult() - 1.0) * done * done * dt;
    // From the faster of the game's speed and the one this row gave last.
    let speed = (v[2].min(fall.speed) - extra).max(FALL_MOST_MPS);
    fall.speed = speed;
    if extra > 0.0 {
        crate::pedpool::set_entity_velocity_ref(image, me, [v[0], v[1], speed]);
    }
}

fn slow_speed() -> f32 {
    match menu::choice("kit2.slowmo.speed") {
        Some("0.5x") => 0.5,
        Some("0.15x") => 0.15,
        _ => 0.3,
    }
}

fn dist(a: [f32; 3], b: [f32; 3]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

/// The person nearest the player (not the player, not an ally).
fn nearest_person(image: usize, me: [u64; 2]) -> Option<[u64; 2]> {
    let here = entity_coords_native(image, me)?;
    crate::fun::people(image, 80.0)
        .into_iter()
        .filter_map(|p| Some((p, dist(entity_coords_native(image, p)?, here))))
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(p, _)| p)
}

fn start_animal(image: usize, st: &mut State, me: [u64; 2]) -> String {
    let pick = menu::choice("kit2.animal").unwrap_or("Gator");
    let Some(&(label, key)) = ANIMALS.iter().find(|(l, _)| *l == pick) else {
        return "animal attack: pick an animal".to_owned();
    };
    let prey = if menu::choice("kit2.animal.prey") == Some("me") {
        me
    } else {
        match nearest_person(image, me) {
            Some(p) => p,
            None => return "animal attack: nobody within 80 m".to_owned(),
        }
    };
    if !crate::pedpool::model_valid_key(image, key) {
        return format!("animal attack: the {label} is not in this game version");
    }
    if crate::scriptvm::spawn_busy() {
        return "animal attack: another spawn is under way, try again in a moment".to_owned();
    }
    let (Some(at), Some(mine)) = (entity_coords_native(image, prey), entity_coords_native(image, me)) else {
        return "animal attack: no position yet".to_owned();
    };
    // Six metres from the prey, on the side away from the player (unless the prey is you).
    let (mut dx, mut dy) = (at[0] - mine[0], at[1] - mine[1]);
    let len = (dx * dx + dy * dy).sqrt();
    if len < 0.5 {
        (dx, dy) = (1.0, 0.0);
    } else {
        (dx, dy) = (dx / len, dy / len);
    }
    let pos = [at[0] + dx * 6.0, at[1] + dy * 6.0, at[2]];
    let heading = (-dx).atan2(dy) + std::f32::consts::PI;
    let line = crate::scriptvm::start_spawn(image, crate::scriptvm::SpawnKind::Ped, label.to_owned(), key, pos, heading);
    crate::scan::log(&format!("kit2: animal spawn: {line}"));
    st.pending = Some(Pending { label, prey, before: crate::scriptvm::last_ped_spawn(), since: Instant::now() });
    format!("animal attack: {label} on its way")
}

/// Sets the animal on its prey: wild, never fleeing, always fighting, in combat with it.
/// (The game's "charge" task alone only shoves people, so it is the fallback.)
fn set_on(image: usize, animal: [u64; 2], prey: [u64; 2]) {
    call(image, "_SET_ANIMAL_IS_WILD", &mut [animal[0], animal[1], 1], 0);
    call(image, "SET_PED_FLEE_ATTRIBUTES", &mut [animal[0], animal[1], 0, 0], 0);
    // 5: fights armed people; 46: always fights; 58: never flees; 17 (always flee) off.
    for attribute in [5u64, 46, 58] {
        call(image, "SET_PED_COMBAT_ATTRIBUTES", &mut [animal[0], animal[1], attribute, 1], 0);
    }
    call(image, "SET_PED_COMBAT_ATTRIBUTES", &mut [animal[0], animal[1], 17, 0], 0);
    if call(image, "TASK_COMBAT_PED", &mut [animal[0], animal[1], prey[0], prey[1], 0, 0, 0, 0], 0).is_none() {
        call(image, "TASK_COMBAT_ANIMAL_CHARGE_PED", &mut [animal[0], animal[1], prey[0], prey[1]], 0);
    }
}

/// A bite: the prey goes down, is yanked toward the jaws, and takes damage from the animal.
fn bite(image: usize, animal: [u64; 2], prey: [u64; 2], from: [f32; 3], to: [f32; 3]) {
    crate::gadgets::let_ragdoll(image, prey);
    let (dx, dy) = (from[0] - to[0], from[1] - to[1]);
    let len = (dx * dx + dy * dy).sqrt().max(0.1);
    let mut push = [
        prey[0],
        prey[1],
        1,
        pack_xy(dx / len * 260.0, dy / len * 260.0),
        f(40.0),
        pack_xy(0.0, 0.0),
        f(0.0),
        0,
        0,
        0,
        1,
        0,
        1,
    ];
    call(image, "APPLY_FORCE_TO_ENTITY", &mut push, 0);
    let weapon = crate::wardrobe::joaat("WEAPON_RUN_OVER_BY_CAR");
    let leg = crate::wardrobe::joaat("SKEL_L_Calf");
    call(
        image,
        "APPLY_DAMAGE_TO_PED",
        &mut [prey[0], prey[1], BITE_DAMAGE, 0, animal[0], animal[1], u64::from(weapon), u64::from(leg)],
        0,
    );
}

fn is_heli(image: usize, car: [u64; 2]) -> bool {
    if crate::natives::is_bound("IS_THIS_MODEL_A_HELI") {
        return entity_model_key_ref(image, car)
            .and_then(|key| call(image, "IS_THIS_MODEL_A_HELI", &mut [key], 1))
            .is_some_and(|r| r[0] & 0xFF != 0);
    }
    // Without the model check: anything high in the air counts.
    call(image, "GET_ENTITY_HEIGHT_ABOVE_GROUND", &mut [car[0], car[1], 1], 1)
        .is_some_and(|r| f32::from_bits(r[0] as u32) > 5.0)
}

/// Kills a heli's tail rotor: out of control, a smoking engine, and the spin.
fn break_tail(image: usize, st: &mut State, heli: [u64; 2], me: [u64; 2]) {
    call(image, "SET_VEHICLE_OUT_OF_CONTROL", &mut [heli[0], heli[1], 0, 0, me[0], me[1]], 0);
    call(image, "SET_VEHICLE_ENGINE_HEALTH", &mut [heli[0], heli[1], f(250.0)], 0);
    st.spinning.retain(|(h, _)| *h != heli);
    st.spinning.push((heli, Instant::now() + SPIN_FOR));
}

fn helis_near(image: usize, me: [u64; 2]) -> Vec<([u64; 2], f32)> {
    let mine = player_vehicle_guid(image);
    let Some(here) = entity_coords_native(image, me) else { return Vec::new() };
    let mut found: Vec<([u64; 2], f32)> = crate::pedpool::nearby_vehicle_targets(image, HELI_RANGE, 64)
        .into_iter()
        .filter(|(car, _)| Some(*car) != mine && is_heli(image, *car))
        .map(|(car, at)| (car, dist(at, here)))
        .collect();
    found.sort_by(|a, b| a.1.total_cmp(&b.1));
    found
}

fn run(image: usize, st: &mut State, name: &str, me: [u64; 2]) -> String {
    match name {
        "kit2.solid" => crate::pedpool::restore_player_collision(image),
        "kit2.animal.go" => start_animal(image, st, me),
        "kit2.heli.mine" => match player_vehicle_guid(image) {
            Some(heli) if is_heli(image, heli) => {
                break_tail(image, st, heli, me);
                "tail rotor: yours is gone, hold on".to_owned()
            }
            Some(_) => "tail rotor: you are not in a heli".to_owned(),
            None => "tail rotor: get in a heli first".to_owned(),
        },
        "kit2.heli.nearest" => match helis_near(image, me).first() {
            Some((heli, d)) => {
                break_tail(image, st, *heli, me);
                format!("tail rotor: broke the heli {d:.0} m away")
            }
            None => "tail rotor: no other heli within 600 m".to_owned(),
        },
        "kit2.heli.all" => {
            let helis = helis_near(image, me);
            for (heli, _) in &helis {
                break_tail(image, st, *heli, me);
            }
            format!("tail rotor: broke {} helis", helis.len())
        }
        _ => String::new(),
    }
}

pub fn script_thread_tick(image: usize) {
    if image == 0 {
        return;
    }
    let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let st = guard.get_or_insert_with(State::default);
    let asked: Vec<&'static str> = ASKED.lock().map(|mut a| std::mem::take(&mut *a)).unwrap_or_default();
    let Some(me) = player_ped_ref(image) else { return };
    let now = Instant::now();
    for name in asked {
        let line = run(image, st, name, me);
        if !line.is_empty() {
            report(line);
        }
    }

    // Slow-mo with sound: held while on (other rows may set the speed back).
    let slow = menu::toggle("kit2.slowmo");
    if slow {
        if !st.slow_on || st.slow_at.is_none_or(|t| now.duration_since(t) >= Duration::from_millis(400)) {
            call(image, "SET_TIME_SCALE", &mut [f(slow_speed())], 0);
            slow_sound(image, true);
            st.slow_at = Some(now);
            st.sound_on = true;
        }
    } else if st.slow_on {
        call(image, "SET_TIME_SCALE", &mut [f(1.0)], 0);
        slow_sound(image, false);
        st.sound_on = false;
    }
    st.slow_on = slow;

    fall_tick(image, st, me, now);

    // The animal: once it exists, set it on the prey and keep it there.
    if let Some(p) = &st.pending {
        let spawned = crate::scriptvm::last_ped_spawn().filter(|s| Some(*s) != p.before);
        if let Some(animal) = spawned.filter(|_| !crate::scriptvm::spawn_busy()) {
            set_on(image, animal, p.prey);
            st.hunts.push(Hunt { animal, prey: p.prey, until: now + HUNT_FOR, told: now, bit: None });
            report(format!("animal attack: the {} is on them", p.label));
            st.pending = None;
        } else if now.duration_since(p.since) > Duration::from_secs(15) {
            report(format!("animal attack: the {} did not spawn (water only for sharks)", p.label));
            st.pending = None;
        }
    }
    st.hunts.retain(|h| now < h.until && entity_coords_native(image, h.animal).is_some());
    for h in &mut st.hunts {
        if now.duration_since(h.told) >= HUNT_RETASK {
            set_on(image, h.animal, h.prey);
            h.told = now;
        }
        if h.bit.is_some_and(|t| now.duration_since(t) < BITE_EVERY) {
            continue;
        }
        if let (Some(a), Some(p)) = (entity_coords_native(image, h.animal), entity_coords_native(image, h.prey))
            && dist(a, p) <= BITE_REACH
        {
            bite(image, h.animal, h.prey, a, p);
            h.bit = Some(now);
        }
    }

    // Broken tail rotors: the yaw spin every tick, until it lands or time runs out.
    st.spinning.retain(|(heli, until)| {
        if now >= *until {
            return false;
        }
        let airborne = call(image, "GET_ENTITY_HEIGHT_ABOVE_GROUND", &mut [heli[0], heli[1], 1], 1)
            .is_some_and(|r| f32::from_bits(r[0] as u32) > 2.0);
        if !airborne {
            return false;
        }
        call(image, "SET_ENTITY_ANGULAR_VELOCITY", &mut [heli[0], heli[1], pack_xy(0.0, 0.0), f(SPIN_RATE)], 0)
            .is_some()
    });
}
