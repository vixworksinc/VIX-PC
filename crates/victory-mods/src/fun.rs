//! More Mayhem: riot, hands up, set on fire, get drunk, lightning, shockwave, carpet bomb,
//! floating cars, and how many people and cars the game makes. Nothing runs until chosen.
//!
//! References to people and cars are made once per press (or when a switch goes on), never
//! every tick: making them over and over exhausts the game's reference pool.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::extras::{boom_at, forward_2d, is_ally};
use crate::menu::{self, Entry, Page};
use crate::natives::{call, is_bound};
use crate::pedpool::{
    entity_coords_native, guid_of, nearby_peds, nearby_vehicle_targets, player_ped_ref, set_velocity,
};

/// The most people one press acts on.
const MAX_PEOPLE: usize = 20;
/// The most cars one press acts on.
const MAX_CARS: usize = 12;
/// How many explosions a carpet bomb drops, how far apart, and how far ahead it starts.
const BOMBS: u32 = 10;
const BOMB_GAP: f32 = 9.0;
const BOMB_START: f32 = 15.0;

const CROWD: &[&str] = &["normal", "none", "half", "double"];

#[derive(Clone, Copy)]
enum Request {
    Riot,
    Fire,
    HandsUp,
    Drunk,
    Lightning,
    Shockwave,
    Carpet,
}

const ACTIONS: &[(&str, Request)] = &[
    ("fun.riot", Request::Riot),
    ("fun.fire", Request::Fire),
    ("fun.handsup", Request::HandsUp),
    ("fun.drunk", Request::Drunk),
    ("fun.lightning", Request::Lightning),
    ("fun.shockwave", Request::Shockwave),
    ("fun.carpet", Request::Carpet),
];

static PENDING: Mutex<Option<(Request, f32)>> = Mutex::new(None);
static PENDING_FLAG: AtomicBool = AtomicBool::new(false);

struct Carpet {
    from: [f32; 3],
    dir: [f32; 2],
    dropped: u32,
}
static CARPET: Mutex<Option<Carpet>> = Mutex::new(None);
/// The cars the Floating cars switch took when it went on, with the height each is held at.
static FLOATING: Mutex<Option<Vec<([u64; 2], f32)>>> = Mutex::new(None);

pub fn install(menu: &mut menu::Menu) {
    menu.add_page(
        Page::new("More Mayhem")
            .with(Entry::Choice("extras.radius"))
            .with(Entry::Action("fun.riot"))
            .with(Entry::Action("fun.handsup"))
            .with(Entry::Action("fun.fire"))
            .with(Entry::Action("fun.drunk"))
            .with(Entry::Action("fun.lightning"))
            .with(Entry::Action("fun.carpet"))
            .with(Entry::Action("fun.shockwave"))
            .with(Entry::Toggle("fun.floatcars"))
            .with(Entry::Readout("extras.status")),
    );
    menu.set_options("fun.traffic", CROWD);
    menu.set_options("fun.people", CROWD);
    if let Some(page) = menu.pages.iter_mut().find(|p| p.name == "World") {
        page.entries.push(Entry::Choice("fun.traffic"));
        page.entries.push(Entry::Choice("fun.people"));
    }
}

/// Takes a press of one of this page's actions (the menu's lock is held by the caller).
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

/// On the script thread, every tick.
pub fn script_thread_tick(image: usize) {
    if PENDING_FLAG.swap(false, Ordering::AcqRel) {
        let request = PENDING.lock().ok().and_then(|mut slot| slot.take());
        if let Some((request, radius)) = request {
            let line = run(image, request, radius);
            crate::scan::log(&format!("fun: {line}"));
            menu::set_readout("extras.status", line.clone());
            menu::notify(line);
        }
    }
    crowd(image);
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    {
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        if last.is_some_and(|t| t.elapsed() < Duration::from_millis(120)) {
            return;
        }
        *last = Some(Instant::now());
    }
    carpet_tick(image);
    float_tick(image);
}

/// How many people and cars the game makes; these calls last one frame, so they are asked
/// every tick while not "normal".
fn crowd(image: usize) {
    let (traffic, people) = {
        let m = menu::global();
        (crowd_factor(m.choice("fun.traffic")), crowd_factor(m.choice("fun.people")))
    };
    if let Some(f) = traffic {
        for name in [
            "SET_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME",
            "SET_RANDOM_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME",
            "SET_PARKED_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME",
        ] {
            call(image, name, &mut [u64::from(f.to_bits())], 0);
        }
    }
    if let Some(f) = people {
        for name in [
            "_SET_AMBIENT_PED_DENSITY_MULTIPLIER_THIS_FRAME",
            "SET_SCENARIO_PED_DENSITY_MULTIPLIER_THIS_FRAME",
        ] {
            call(image, name, &mut [u64::from(f.to_bits())], 0);
        }
    }
}

/// The factor for a choice; `None` leaves the game alone.
fn crowd_factor(choice: Option<&str>) -> Option<f32> {
    match choice {
        Some("none") => Some(0.0),
        Some("half") => Some(0.5),
        Some("double") => Some(2.0),
        _ => None,
    }
}

/// The people around the player: not the player, not anyone on the player's side.
pub(crate) fn people(image: usize, radius: f32) -> Vec<[u64; 2]> {
    let me = player_ped_ref(image);
    nearby_peds(image, radius, MAX_PEOPLE)
        .into_iter()
        .filter_map(|ped| guid_of(image, ped))
        .filter(|guid| Some(*guid) != me && !is_ally(*guid))
        .collect()
}

fn run(image: usize, request: Request, radius: f32) -> String {
    match request {
        Request::Riot => {
            if !is_bound("TASK_COMBAT_PED") {
                return "riot: not found in this game version".to_owned();
            }
            let crowd = people(image, radius);
            if crowd.len() < 2 {
                return format!("riot: needs 2 people within {radius:.0} m");
            }
            for (i, who) in crowd.iter().enumerate() {
                let target = crowd[(i + 1) % crowd.len()];
                call(image, "TASK_COMBAT_PED", &mut [who[0], who[1], target[0], target[1], 0, 0, 0, 0], 0);
            }
            format!("riot: {} people told to fight each other", crowd.len())
        }
        Request::HandsUp => each(image, radius, "hands up", "TASK_HANDS_UP", |g| {
            vec![g[0], g[1], 15_000, 0, 0, u64::from(u32::MAX), 0]
        }),
        Request::Fire => each(image, radius, "set on fire", "START_ENTITY_FIRE", |g| {
            vec![g[0], g[1], u64::from(1.0f32.to_bits()), 0, 0]
        }),
        Request::Drunk => each(image, radius, "drunk", "_SET_PED_DRUNKNESS", |g| {
            vec![g[0], g[1], 1, u64::from(1.0f32.to_bits())]
        }),
        Request::Lightning => {
            let Some(here) = player_ped_ref(image).and_then(|me| entity_coords_native(image, me)) else {
                return "lightning: no player yet".to_owned();
            };
            // Nobody closer than 8 m, so the blast spares the player.
            let Some(at) = crate::pedpool::nearby_ped_positions(image, radius, 8.0, 1).first().copied() else {
                return format!("lightning: nobody between 8 m and {radius:.0} m");
            };
            let flash = call(
                image,
                "_FORCE_LIGHTNING_FLASH_AT_COORDS",
                &mut [crate::scriptvm::pack_xy(at[0], at[1]), u64::from(at[2].to_bits())],
                0,
            )
            .is_some();
            boom_at(image, at);
            let away = ((at[0] - here[0]).powi(2) + (at[1] - here[1]).powi(2)).sqrt();
            format!("lightning: struck someone {away:.0} m away{}", if flash { "" } else { " (no flash in this version)" })
        }
        Request::Shockwave => {
            let Some(here) = player_ped_ref(image).and_then(|me| entity_coords_native(image, me)) else {
                return "shockwave: no player yet".to_owned();
            };
            let cars = nearby_vehicle_targets(image, radius, MAX_CARS);
            for (car, at) in &cars {
                let (dx, dy) = (at[0] - here[0], at[1] - here[1]);
                let d = (dx * dx + dy * dy).sqrt().max(0.5);
                set_velocity(image, *car, [dx / d * 35.0, dy / d * 35.0, 12.0]);
            }
            format!("shockwave: threw {} cars away from you", cars.len())
        }
        Request::Carpet => {
            let start = player_ped_ref(image)
                .and_then(|me| Some((entity_coords_native(image, me)?, forward_2d(image, me)?)));
            let Some((from, dir)) = start else {
                return "carpet bomb: no player yet".to_owned();
            };
            *CARPET.lock().unwrap_or_else(|e| e.into_inner()) = Some(Carpet { from, dir, dropped: 0 });
            "carpet bomb: on its way, straight ahead".to_owned()
        }
    }
}

pub(crate) fn riot(image: usize, radius: f32) -> String {
    run(image, Request::Riot, radius)
}

pub(crate) fn shockwave(image: usize, radius: f32) -> String {
    run(image, Request::Shockwave, radius)
}

pub(crate) fn lightning(image: usize, radius: f32) -> String {
    run(image, Request::Lightning, radius)
}

pub(crate) fn carpet(image: usize) -> String {
    run(image, Request::Carpet, 0.0)
}

/// Calls `native` on each person around the player.
fn each(
    image: usize,
    radius: f32,
    what: &str,
    native: &'static str,
    args: impl Fn([u64; 2]) -> Vec<u64>,
) -> String {
    if !is_bound(native) {
        return format!("{what}: not found in this game version");
    }
    let crowd = people(image, radius);
    for guid in &crowd {
        call(image, native, &mut args(*guid), 0);
    }
    format!("{what}: {} people within {radius:.0} m", crowd.len())
}

/// One bomb a tick, in a line away from where the player stood.
fn carpet_tick(image: usize) {
    let mut slot = CARPET.lock().unwrap_or_else(|e| e.into_inner());
    let Some(c) = slot.as_mut() else {
        return;
    };
    let d = BOMB_START + c.dropped as f32 * BOMB_GAP;
    let at = [c.from[0] + c.dir[0] * d, c.from[1] + c.dir[1] * d, c.from[2]];
    c.dropped += 1;
    let done = c.dropped >= BOMBS;
    if done {
        *slot = None;
    }
    drop(slot);
    boom_at(image, at);
}

/// Holds the cars taken when the switch went on 6 m above where they were; off, they fall.
fn float_tick(image: usize) {
    let on = menu::toggle("fun.floatcars");
    let mut slot = FLOATING.lock().unwrap_or_else(|e| e.into_inner());
    if !on {
        *slot = None;
        return;
    }
    let cars = slot.get_or_insert_with(|| {
        nearby_vehicle_targets(image, 80.0, MAX_CARS).into_iter().map(|(car, at)| (car, at[2] + 6.0)).collect()
    });
    for (car, height) in cars.iter() {
        if let Some(p) = entity_coords_native(image, *car) {
            let up = ((height - p[2]) * 2.0).clamp(-6.0, 6.0);
            set_velocity(image, *car, [0.0, 0.0, up]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normal_leaves_the_game_alone() {
        assert_eq!(crowd_factor(Some("normal")), None);
        assert_eq!(crowd_factor(None), None);
        assert_eq!(crowd_factor(Some("none")), Some(0.0));
    }
}
