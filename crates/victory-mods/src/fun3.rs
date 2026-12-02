//! Quick keys on the number pad, the nuke, the blast trail, cars without gravity, and two
//! more orders for the crowd. Nothing runs until chosen.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;

use crate::extras::{boom_at, forward_2d};
use crate::fun::people;
use crate::menu;
use crate::natives::{call, is_bound};
use crate::pedpool::{
    entity_coords_native, nearby_vehicle_targets, player_ped_ref, set_entity_gravity_ref,
};

/// How far ahead of the player a nuke lands.
const NUKE_AHEAD: f32 = 60.0;
/// A nuke's rings: how far out, and how many blasts.
const NUKE_RINGS: [(f32, u32); 4] = [(0.0, 1), (8.0, 6), (16.0, 8), (24.0, 10)];

#[derive(Clone, Copy)]
enum Request {
    Nuke,
    Stare,
    OutOfCars,
}

const ACTIONS: &[(&str, Request)] = &[
    ("fun.nuke", Request::Nuke),
    ("fun.stare", Request::Stare),
    ("fun.outcars", Request::OutOfCars),
];

/// Number pad 0 to 9, and the action each presses (0 and 9 are handled on their own).
const KEYS: [(i32, &str); 10] = [
    (0x60, "slowmo"),
    (0x61, "fun.lightning"),
    (0x62, "fun.carpet"),
    (0x63, "fun.nuke"),
    (0x64, "fun.shockwave"),
    (0x65, "fun.riot"),
    (0x66, "fun.cars.go"),
    (0x67, "fun.freeze"),
    (0x68, "fun.unfreeze"),
    (0x69, "dismember"),
];

static PENDING: Mutex<Option<(Request, f32)>> = Mutex::new(None);
static PENDING_FLAG: AtomicBool = AtomicBool::new(false);
/// A nuke on its way: its centre and the next ring.
static NUKE: Mutex<Option<([f32; 3], usize)>> = Mutex::new(None);
/// The cars whose gravity was switched off.
static WEIGHTLESS: Mutex<Option<Vec<[u64; 2]>>> = Mutex::new(None);
static SLOW: AtomicBool = AtomicBool::new(false);

/// Presses the action `name` (a menu row or a quick key).
pub fn press(name: &str, radius: f32) -> bool {
    let Some((_, request)) = ACTIONS.iter().find(|a| a.0 == name) else {
        return false;
    };
    if let Ok(mut slot) = PENDING.lock() {
        *slot = Some((*request, radius));
        PENDING_FLAG.store(true, Ordering::Release);
    }
    true
}

/// Takes a press of one of these actions (the menu's lock is held by the caller).
pub fn poll(menu: &mut menu::Menu, radius: f32) {
    for (name, _) in ACTIONS {
        if menu.take_action(name) {
            press(name, radius);
            return;
        }
    }
}

pub(crate) fn say(line: String) {
    crate::scan::log(&format!("fun: {line}"));
    menu::set_readout("extras.status", line.clone());
    menu::notify(line);
}

/// On the script thread, every tick.
pub fn script_thread_tick(image: usize) {
    let (quick, trail, weightless) = {
        let m = menu::global();
        (m.toggle("fun.quickkeys"), m.toggle("fun.trail"), m.toggle("fun.nogravity"))
    };
    quick_keys(quick);
    if PENDING_FLAG.swap(false, Ordering::AcqRel) {
        let request = PENDING.lock().ok().and_then(|mut slot| slot.take());
        if let Some((request, radius)) = request {
            say(run(image, request, radius));
        }
    }
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    {
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        if last.is_some_and(|t| t.elapsed() < Duration::from_millis(250)) {
            return;
        }
        *last = Some(Instant::now());
    }
    nuke_tick(image);
    trail_tick(image, trail);
    weightless_tick(image, weightless);
}

/// Presses on the number pad, once each, only with the game in front.
fn quick_keys(on: bool) {
    static WAS: Mutex<[bool; 10]> = Mutex::new([false; 10]);
    let mut was = WAS.lock().unwrap_or_else(|e| e.into_inner());
    let listen = on && crate::pedpool::ours_in_front();
    for (i, (key, action)) in KEYS.into_iter().enumerate() {
        // SAFETY: a plain key query.
        let down = listen && unsafe { GetAsyncKeyState(key) } < 0;
        let pressed = down && !was[i];
        was[i] = down;
        if !pressed {
            continue;
        }
        let radius = crate::extras::radius_choice(&menu::global());
        match action {
            "slowmo" => {
                let slow = !SLOW.fetch_xor(true, Ordering::Relaxed);
                crate::extras::ask_time_scale(if slow { 0.25 } else { 1.0 });
            }
            "dismember" => crate::extras::ask_dismember(radius),
            _ => {
                let _ = crate::fun::press(action, radius)
                    || crate::fun2::press(action, radius)
                    || press(action, radius);
            }
        }
    }
}

fn run(image: usize, request: Request, radius: f32) -> String {
    let Some(me) = player_ped_ref(image) else {
        return "no player yet".to_owned();
    };
    match request {
        Request::Nuke => {
            let (Some(p), Some(dir)) = (entity_coords_native(image, me), forward_2d(image, me)) else {
                return "nuke: no position".to_owned();
            };
            let centre = [p[0] + dir[0] * NUKE_AHEAD, p[1] + dir[1] * NUKE_AHEAD, p[2]];
            *NUKE.lock().unwrap_or_else(|e| e.into_inner()) = Some((centre, 0));
            format!("nuke: {NUKE_AHEAD:.0} m ahead")
        }
        Request::Stare => {
            if !is_bound("TASK_TURN_PED_TO_FACE_ENTITY") {
                return "stare: not found in this game version".to_owned();
            }
            let crowd = people(image, radius);
            for g in &crowd {
                call(
                    image,
                    "TASK_TURN_PED_TO_FACE_ENTITY",
                    &mut [g[0], g[1], me[0], me[1], 15_000, 0, 0, 0],
                    0,
                );
            }
            format!("stare: {} people", crowd.len())
        }
        Request::OutOfCars => {
            if !is_bound("TASK_LEAVE_ANY_VEHICLE") {
                return "out of cars: not found in this game version".to_owned();
            }
            let crowd = people(image, radius);
            for g in &crowd {
                call(image, "TASK_LEAVE_ANY_VEHICLE", &mut [g[0], g[1], 0, 0], 0);
            }
            format!("out of cars: told {} people", crowd.len())
        }
    }
}

/// The next ring of a nuke, four times a second.
fn nuke_tick(image: usize) {
    let mut slot = NUKE.lock().unwrap_or_else(|e| e.into_inner());
    let Some((centre, ring)) = *slot else {
        return;
    };
    *slot = (ring + 1 < NUKE_RINGS.len()).then_some((centre, ring + 1));
    drop(slot);
    let (out, count) = NUKE_RINGS[ring];
    for i in 0..count {
        let a = i as f32 / count as f32 * std::f32::consts::TAU;
        boom_at(image, [centre[0] + a.cos() * out, centre[1] + a.sin() * out, centre[2]]);
    }
}

/// Explosions where the player was, never within 15 m of where they are.
fn trail_tick(image: usize, on: bool) {
    static PATH: Mutex<Vec<[f32; 3]>> = Mutex::new(Vec::new());
    let mut path = PATH.lock().unwrap_or_else(|e| e.into_inner());
    if !on {
        path.clear();
        return;
    }
    let Some(p) = player_ped_ref(image).and_then(|me| entity_coords_native(image, me)) else {
        return;
    };
    if path.last().is_none_or(|q| apart(*q, p) > 6.0) {
        path.push(p);
    }
    if path.first().is_some_and(|q| apart(*q, p) > 15.0) {
        let at = path.remove(0);
        drop(path);
        boom_at(image, at);
    } else if path.len() > 40 {
        path.remove(0);
    }
}

fn apart(a: [f32; 3], b: [f32; 3]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

/// Gravity off for the cars taken when the switch went on, with a push up; on again after.
fn weightless_tick(image: usize, on: bool) {
    let mut slot = WEIGHTLESS.lock().unwrap_or_else(|e| e.into_inner());
    if !on {
        if let Some(cars) = slot.take() {
            for car in cars {
                set_entity_gravity_ref(image, car, true);
            }
        }
    } else if slot.is_none() {
        let cars: Vec<[u64; 2]> = nearby_vehicle_targets(image, 80.0, 12).into_iter().map(|c| c.0).collect();
        for car in &cars {
            set_entity_gravity_ref(image, *car, false);
            crate::pedpool::set_velocity(image, *car, [0.0, 0.0, 1.5]);
        }
        *slot = Some(cars);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_quick_key_does_something() {
        for (_, action) in KEYS {
            let known = action == "slowmo"
                || action == "dismember"
                || ACTIONS.iter().any(|a| a.0 == action)
                || crate::fun::ACTIONS.iter().any(|a| a.0 == action)
                || crate::fun2::ACTIONS.iter().any(|a| a.0 == action);
            assert!(known, "{action}");
        }
    }
}
