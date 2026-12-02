//! Crowd Control and Car Tricks: orders for the people around the player, shows with the cars
//! around the player, and the world's clock, storm, fireworks and chaos switches.
//!
//! References to people and cars are made once per press (or when a switch goes on), never
//! every tick: making them over and over exhausts the game's reference pool.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::extras::{boom_at, rand01, set_forward_speed};
use crate::fun::people;
use crate::menu::{self, Entry, Page};
use crate::natives::{call, is_bound};
use crate::pedpool::{
    entity_coords_native, freeze_entity_ref, nearby_vehicle_targets, player_ped_ref, set_velocity,
};

const MAX_CARS: usize = 12;
/// Every switch here that moves cars; the first one on wins.
const SHOWS: [&str; 4] = ["fun.orbit", "fun.follow", "fun.bounce", "fun.quake"];
/// How often chaos mode does something.
const CHAOS_EVERY: Duration = Duration::from_secs(12);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Request {
    AttackMe,
    Come,
    Jump,
    Cower,
    Calm,
    Ghost,
    Solid,
    Freeze,
    Unfreeze,
    CarsGo,
    CarsBack,
    DoorsOpen,
    DoorsOff,
    EnginesOff,
    FreezeCars,
    UnfreezeCars,
}

const ACTIONS: &[(&str, Request)] = &[
    ("fun.attackme", Request::AttackMe),
    ("fun.come", Request::Come),
    ("fun.jump", Request::Jump),
    ("fun.cower", Request::Cower),
    ("fun.calm", Request::Calm),
    ("fun.ghost", Request::Ghost),
    ("fun.solid", Request::Solid),
    ("fun.freeze", Request::Freeze),
    ("fun.unfreeze", Request::Unfreeze),
    ("fun.cars.go", Request::CarsGo),
    ("fun.cars.back", Request::CarsBack),
    ("fun.cars.doors", Request::DoorsOpen),
    ("fun.cars.doorsoff", Request::DoorsOff),
    ("fun.cars.engines", Request::EnginesOff),
    ("fun.cars.freeze", Request::FreezeCars),
    ("fun.cars.unfreeze", Request::UnfreezeCars),
];

static PENDING: Mutex<Option<(Request, f32)>> = Mutex::new(None);
static PENDING_FLAG: AtomicBool = AtomicBool::new(false);
/// Everything frozen here, so unfreezing reaches all of it however far away it is.
static FROZEN_PEOPLE: Mutex<Vec<[u64; 2]>> = Mutex::new(Vec::new());
static FROZEN_CARS: Mutex<Vec<[u64; 2]>> = Mutex::new(Vec::new());
/// The running car show: its switch and the cars it took when it went on.
static SHOW: Mutex<Option<(&'static str, Vec<[u64; 2]>)>> = Mutex::new(None);
static TICKS: AtomicU64 = AtomicU64::new(0);

pub fn install(menu: &mut menu::Menu) {
    menu.add_page(
        Page::new("Crowd Control")
            .with(Entry::Choice("extras.radius"))
            .with(Entry::Action("fun.attackme"))
            .with(Entry::Action("fun.come"))
            .with(Entry::Action("fun.jump"))
            .with(Entry::Action("fun.cower"))
            .with(Entry::Action("fun.calm"))
            .with(Entry::Action("fun.freeze"))
            .with(Entry::Action("fun.unfreeze"))
            .with(Entry::Action("fun.ghost"))
            .with(Entry::Action("fun.solid"))
            .with(Entry::Readout("extras.status")),
    );
    menu.add_page(
        Page::new("Car Tricks")
            .with(Entry::Toggle("fun.orbit"))
            .with(Entry::Toggle("fun.follow"))
            .with(Entry::Toggle("fun.bounce"))
            .with(Entry::Toggle("fun.quake"))
            .with(Entry::Choice("extras.radius"))
            .with(Entry::Action("fun.cars.go"))
            .with(Entry::Action("fun.cars.back"))
            .with(Entry::Action("fun.cars.freeze"))
            .with(Entry::Action("fun.cars.unfreeze"))
            .with(Entry::Action("fun.cars.doors"))
            .with(Entry::Action("fun.cars.doorsoff"))
            .with(Entry::Action("fun.cars.engines"))
            .with(Entry::Readout("extras.status")),
    );
    for page in menu.pages.iter_mut() {
        match page.name {
            "More Mayhem" => {
                let at = page.entries.len().saturating_sub(1);
                page.entries.insert(at, Entry::Toggle("fun.fireworks"));
                page.entries.insert(at, Entry::Toggle("fun.chaos"));
            }
            "World" => {
                page.entries.push(Entry::Toggle("fun.fastday"));
                page.entries.push(Entry::Toggle("fun.storm"));
            }
            _ => {}
        }
    }
}

/// Takes a press of one of these pages' actions (the menu's lock is held by the caller).
pub fn poll(menu: &mut menu::Menu, radius: f32) {
    for (name, request) in ACTIONS {
        if menu.take_action(name) {
            if let Ok(mut slot) = PENDING.lock() {
                *slot = Some((*request, radius));
                PENDING_FLAG.store(true, Ordering::Release);
            }
            return;
        }
    }
}

fn say(line: String) {
    crate::scan::log(&format!("fun: {line}"));
    menu::set_readout("extras.status", line.clone());
    menu::notify(line);
}

/// On the script thread, every tick.
pub fn script_thread_tick(image: usize) {
    if PENDING_FLAG.swap(false, Ordering::AcqRel) {
        let request = PENDING.lock().ok().and_then(|mut slot| slot.take());
        if let Some((request, radius)) = request {
            say(run(image, request, radius));
        }
    }
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    {
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        if last.is_some_and(|t| t.elapsed() < Duration::from_millis(120)) {
            return;
        }
        *last = Some(Instant::now());
    }
    let tick = TICKS.fetch_add(1, Ordering::Relaxed);
    let (show, fireworks, chaos, fast_day, storm) = {
        let m = menu::global();
        (
            SHOWS.into_iter().find(|name| m.toggle(name)),
            m.toggle("fun.fireworks"),
            m.toggle("fun.chaos"),
            m.toggle("fun.fastday"),
            m.toggle("fun.storm"),
        )
    };
    show_tick(image, show, tick);
    if fireworks && tick.is_multiple_of(4) {
        fireworks_tick(image);
    }
    if storm && tick.is_multiple_of(10) && rand01() < 0.5 {
        storm_tick(image);
    }
    if fast_day {
        crate::weather::advance_clock(image, 2);
    }
    chaos_tick(image, chaos);
}

fn here(image: usize) -> Option<[f32; 3]> {
    entity_coords_native(image, player_ped_ref(image)?)
}

fn cars(image: usize, radius: f32) -> Vec<[u64; 2]> {
    nearby_vehicle_targets(image, radius, MAX_CARS).into_iter().map(|c| c.0).collect()
}

/// Calls `native` on each person around the player.
fn each(image: usize, radius: f32, what: &str, native: &'static str, args: impl Fn([u64; 2]) -> Vec<u64>) -> String {
    if !is_bound(native) {
        return format!("{what}: not found in this game version");
    }
    let crowd = people(image, radius);
    for guid in &crowd {
        call(image, native, &mut args(*guid), 0);
    }
    format!("{what}: {} people", crowd.len())
}

/// Calls `native` on each car around the player, once for each of `parts`.
fn each_car(
    image: usize,
    radius: f32,
    what: &str,
    native: &'static str,
    parts: u64,
    args: impl Fn([u64; 2], u64) -> Vec<u64>,
) -> String {
    if !is_bound(native) {
        return format!("{what}: not found in this game version");
    }
    let found = cars(image, radius);
    for car in &found {
        for part in 0..parts {
            call(image, native, &mut args(*car, part), 0);
        }
    }
    format!("{what}: {} cars", found.len())
}

fn thaw(image: usize, list: &Mutex<Vec<[u64; 2]>>) -> usize {
    let held = std::mem::take(&mut *list.lock().unwrap_or_else(|e| e.into_inner()));
    for guid in &held {
        freeze_entity_ref(image, *guid, false);
    }
    held.len()
}

fn freeze(image: usize, list: &Mutex<Vec<[u64; 2]>>, what: &[[u64; 2]]) {
    let mut held = list.lock().unwrap_or_else(|e| e.into_inner());
    for guid in what {
        freeze_entity_ref(image, *guid, true);
        if !held.contains(guid) {
            held.push(*guid);
        }
    }
}

fn run(image: usize, request: Request, radius: f32) -> String {
    let Some(me) = player_ped_ref(image) else {
        return "no player yet".to_owned();
    };
    let f = |v: f32| u64::from(v.to_bits());
    match request {
        Request::AttackMe => each(image, radius, "attack me", "TASK_COMBAT_PED", |g| {
            vec![g[0], g[1], me[0], me[1], 0, 0, 0, 0]
        }),
        Request::Come => each(image, radius, "come here", "TASK_GO_TO_ENTITY", |g| {
            vec![g[0], g[1], me[0], me[1], 30_000, f(2.0), f(2.0)]
        }),
        Request::Jump => each(image, radius, "jump", "TASK_JUMP", |g| vec![g[0], g[1], 0]),
        Request::Cower => each(image, radius, "cower", "TASK_COWER", |g| vec![g[0], g[1], 15_000, 0, 0, 0]),
        Request::Calm => each(image, radius, "calm down", "CLEAR_PED_TASKS", |g| vec![g[0], g[1], 1, 0]),
        Request::Ghost => each(image, radius, "ghosts", "SET_ENTITY_ALPHA", |g| vec![g[0], g[1], 90, 0]),
        Request::Solid => each(image, radius, "solid again", "RESET_ENTITY_ALPHA", |g| vec![g[0], g[1]]),
        Request::Freeze => {
            let crowd = people(image, radius);
            freeze(image, &FROZEN_PEOPLE, &crowd);
            format!("froze {} people", crowd.len())
        }
        Request::Unfreeze => format!("unfroze {} people", thaw(image, &FROZEN_PEOPLE)),
        Request::FreezeCars => {
            let found = cars(image, radius);
            freeze(image, &FROZEN_CARS, &found);
            format!("froze {} cars", found.len())
        }
        Request::UnfreezeCars => format!("unfroze {} cars", thaw(image, &FROZEN_CARS)),
        Request::CarsGo | Request::CarsBack => {
            let found = cars(image, radius);
            let speed = if request == Request::CarsGo { 45.0 } else { -25.0 };
            for car in &found {
                set_forward_speed(image, *car, speed);
            }
            format!("sent {} cars {}", found.len(), if speed > 0.0 { "flying forward" } else { "backwards" })
        }
        Request::DoorsOpen => each_car(image, radius, "doors open", "SET_VEHICLE_DOOR_OPEN", 6, |c, door| {
            vec![c[0], c[1], door, 0, 0]
        }),
        Request::DoorsOff => each_car(image, radius, "doors off", "SET_VEHICLE_DOOR_BROKEN", 6, |c, door| {
            vec![c[0], c[1], door, 0]
        }),
        Request::EnginesOff => each_car(image, radius, "engines off", "SET_VEHICLE_ENGINE_ON", 1, |c, _| {
            vec![c[0], c[1], 0, 1, 1]
        }),
    }
}

/// Moves the cars of the running show.
fn show_tick(image: usize, show: Option<&'static str>, tick: u64) {
    let mut slot = SHOW.lock().unwrap_or_else(|e| e.into_inner());
    let Some(name) = show else {
        *slot = None;
        return;
    };
    if slot.as_ref().is_none_or(|s| s.0 != name) {
        *slot = Some((name, cars(image, 80.0)));
    }
    let (Some((_, held)), Some(me)) = (slot.as_ref(), here(image)) else {
        return;
    };
    for (i, car) in held.iter().enumerate() {
        let Some(p) = entity_coords_native(image, *car) else {
            continue;
        };
        match name {
            "fun.orbit" => {
                let turn = tick as f32 * 0.12 * 1.2 + i as f32 / held.len() as f32 * std::f32::consts::TAU;
                let want = [me[0] + turn.cos() * 14.0, me[1] + turn.sin() * 14.0, me[2] + 4.0];
                set_velocity(image, *car, toward(p, want, 2.5, 30.0));
            }
            "fun.follow" => {
                // Stops 10 m away, so the cars do not run the player over.
                let (dx, dy) = (me[0] - p[0], me[1] - p[1]);
                let away = (dx * dx + dy * dy).sqrt();
                if away > 10.0 {
                    let want = [me[0] - dx / away * 8.0, me[1] - dy / away * 8.0, me[2] + 0.5];
                    set_velocity(image, *car, toward(p, want, 1.5, 22.0));
                }
            }
            // A hop every 1.4 s, the cars taking turns.
            "fun.bounce" if (tick + i as u64 * 3).is_multiple_of(12) => {
                set_velocity(image, *car, [0.0, 0.0, 6.0]);
            }
            "fun.quake" if tick.is_multiple_of(2) => {
                set_velocity(image, *car, [rand01() * 6.0 - 3.0, rand01() * 6.0 - 3.0, rand01() * 2.5]);
            }
            _ => {}
        }
    }
}

/// The velocity from `from` to `to`: `pull` times the distance, at most `max`.
fn toward(from: [f32; 3], to: [f32; 3], pull: f32, max: f32) -> [f32; 3] {
    let d = [to[0] - from[0], to[1] - from[1], to[2] - from[2]];
    let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    if len < 0.01 {
        return [0.0; 3];
    }
    let speed = (len * pull).min(max);
    d.map(|v| v / len * speed)
}

/// One blast high up, somewhere around the player.
fn fireworks_tick(image: usize) {
    if let Some(p) = here(image) {
        let a = rand01() * std::f32::consts::TAU;
        let d = 30.0 + rand01() * 40.0;
        boom_at(image, [p[0] + a.cos() * d, p[1] + a.sin() * d, p[2] + 45.0 + rand01() * 25.0]);
    }
}

fn storm_tick(image: usize) {
    if let Some(p) = here(image) {
        let a = rand01() * std::f32::consts::TAU;
        let d = 60.0 + rand01() * 150.0;
        let at = [p[0] + a.cos() * d, p[1] + a.sin() * d, p[2]];
        call(
            image,
            "_FORCE_LIGHTNING_FLASH_AT_COORDS",
            &mut [crate::scriptvm::pack_xy(at[0], at[1]), u64::from(at[2].to_bits())],
            0,
        );
    }
}

/// A random effect now and then while the switch is on.
fn chaos_tick(image: usize, on: bool) {
    static NEXT: Mutex<Option<Instant>> = Mutex::new(None);
    let mut next = NEXT.lock().unwrap_or_else(|e| e.into_inner());
    if !on {
        *next = None;
        return;
    }
    let now = Instant::now();
    match *next {
        Some(at) if now < at => return,
        Some(_) => {}
        // Just switched on: two seconds of warning.
        None => {
            *next = Some(now + Duration::from_secs(2));
            return;
        }
    }
    *next = Some(now + CHAOS_EVERY);
    drop(next);
    let line = match (rand01() * 7.0) as u32 {
        0 => crate::fun::riot(image, 80.0),
        1 => crate::fun::shockwave(image, 80.0),
        2 => crate::fun::carpet(image),
        3 => crate::fun::lightning(image, 80.0),
        4 => run(image, Request::CarsGo, 80.0),
        5 => run(image, Request::Jump, 80.0),
        _ => run(image, Request::DoorsOpen, 80.0),
    };
    say(format!("chaos: {line}"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toward_is_capped_and_stops_at_the_target() {
        assert_eq!(toward([0.0; 3], [0.0; 3], 2.0, 30.0), [0.0; 3]);
        assert_eq!(toward([0.0; 3], [100.0, 0.0, 0.0], 2.0, 30.0), [30.0, 0.0, 0.0]);
        assert_eq!(toward([0.0; 3], [0.0, 2.0, 0.0], 2.0, 30.0), [0.0, 4.0, 0.0]);
    }
}
