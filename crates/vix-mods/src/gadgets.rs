//! Physics gun (`extras.physgun`) and teleport to the mission objective
//! (`extras.tp.objective`). Both run on the script thread.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::menu;
use crate::natives::{call, is_bound};
use crate::pedpool::{camera_pos, camera_rot, entity_coords_native, notify, player_ped_ref};

// ---------------------------------------------------------------------------
// Physics gun
// ---------------------------------------------------------------------------

/// A body held by the physics gun: the body, the grab point in the body's own frame
/// (or from its centre, when the game's offset natives are missing), and how far in
/// front of the camera it is held.
struct Grab {
    ped: [u64; 2],
    local: [f32; 3],
    body_frame: bool,
    dist: f32,
    /// A living person: kept limp (ragdoll) while held, and when let go.
    alive: bool,
    ragdolled: Option<Instant>,
}

/// Lets a living person go limp by the game's own physics (nothing here knocks them out
/// or hurts them): ragdoll allowed, the ragdoll blocks cleared. Lifted off the ground,
/// they fall and flail as the game's falling does.
fn let_ragdoll(image: usize, ped: [u64; 2]) {
    if is_bound("SET_PED_CAN_RAGDOLL") {
        call(image, "SET_PED_CAN_RAGDOLL", &mut [ped[0], ped[1], 1], 0);
    }
    if is_bound("CLEAR_RAGDOLL_BLOCKING_FLAGS") {
        let _ = crate::natives::call_guarded(image, "CLEAR_RAGDOLL_BLOCKING_FLAGS", &mut [ped[0], ped[1], 0xFFFF_FFFF], 0);
    }
}


static GRAB: Mutex<Option<Grab>> = Mutex::new(None);
static PHYS_ON: AtomicBool = AtomicBool::new(false);
/// Whether the camera's rotation reads in degrees (decided from where the camera looks).
static ROT_DEGREES: Mutex<Option<bool>> = Mutex::new(None);

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn scale(a: [f32; 3], k: f32) -> [f32; 3] {
    [a[0] * k, a[1] * k, a[2] * k]
}
fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn len(a: [f32; 3]) -> f32 {
    dot(a, a).sqrt()
}
fn clamp_len(a: [f32; 3], most: f32) -> [f32; 3] {
    let l = len(a);
    if l > most { scale(a, most / l) } else { a }
}

fn forward_from(pitch: f32, yaw: f32) -> [f32; 3] {
    [-yaw.sin() * pitch.cos(), yaw.cos() * pitch.cos(), pitch.sin()]
}

/// Where the camera looks (the crosshair), as a unit vector. The rotation's units are
/// decided once, from the direction the camera looks at the player in third person.
fn aim_dir(image: usize, cam: [f32; 3]) -> Option<[f32; 3]> {
    let rot = camera_rot(image)?;
    let mut known = ROT_DEGREES.lock().unwrap_or_else(|e| e.into_inner());
    if known.is_none() {
        if rot[0].abs() > 6.3 || rot[2].abs() > 6.3 {
            *known = Some(true);
        } else if let Some(me) = player_ped_ref(image).and_then(|p| entity_coords_native(image, p)) {
            let to = sub(me, cam);
            let flat = (to[0] * to[0] + to[1] * to[1]).sqrt();
            if flat > 1.5 {
                let (tx, ty) = (to[0] / flat, to[1] / flat);
                let r = forward_from(0.0, rot[2]);
                let d = forward_from(0.0, rot[2].to_radians());
                let fit_r = r[0] * tx + r[1] * ty;
                let fit_d = d[0] * tx + d[1] * ty;
                // Only when one reading clearly fits better.
                if (fit_r - fit_d).abs() > 0.3 {
                    *known = Some(fit_d > fit_r);
                    crate::scan::log(&format!("physics gun: camera rotation reads in {}", if fit_d > fit_r { "degrees" } else { "radians" }));
                }
            }
        }
    }
    let degrees = known.unwrap_or(true);
    let (pitch, yaw) = if degrees { (rot[0].to_radians(), rot[2].to_radians()) } else { (rot[0], rot[2]) };
    let f = forward_from(pitch, yaw);
    (len(f) > 0.5).then_some(f)
}

fn body_point_to_world(image: usize, g: &Grab, center: [f32; 3]) -> [f32; 3] {
    if g.body_frame {
        let mut args = [g.ped[0], g.ped[1], crate::scriptvm::pack_xy(g.local[0], g.local[1]), u64::from(g.local[2].to_bits())];
        if let Some(r) = call(image, "GET_OFFSET_FROM_ENTITY_IN_WORLD_COORDS", &mut args, 2) {
            let p = [f32::from_bits(r[0] as u32), f32::from_bits((r[0] >> 32) as u32), f32::from_bits(r[1] as u32)];
            if p.iter().all(|v| v.is_finite()) && len(sub(p, center)) < 3.0 {
                return p;
            }
        }
    }
    add(center, g.local)
}

fn key_down(vk: i32) -> bool {
    // SAFETY: a plain key query.
    unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(vk) < 0 }
}

/// Every script frame while the physics gun is on: E (or the middle mouse button) grabs
/// the person or body under the crosshair at the spot looked at, or drops the held one; the
/// held body is pulled so that spot follows the crosshair; left click throws it.
pub(crate) fn physgun_tick(image: usize) {
    static LAST_READ: Mutex<Option<Instant>> = Mutex::new(None);
    static WAS: Mutex<(bool, bool)> = Mutex::new((false, false));
    {
        let mut last = LAST_READ.lock().unwrap_or_else(|e| e.into_inner());
        if last.is_none_or(|t| t.elapsed() > Duration::from_millis(250)) {
            *last = Some(Instant::now());
            PHYS_ON.store(menu::toggle("extras.physgun"), Ordering::Relaxed);
        }
    }
    if !PHYS_ON.load(Ordering::Relaxed) {
        if let Ok(mut g) = GRAB.lock() {
            *g = None;
        }
        return;
    }
    let listen = crate::pedpool::ours_in_front() && !menu::visible();
    let grab_key = listen && (key_down(0x45) || key_down(0x04));
    let throw_key = listen && key_down(0x01);
    let (grab_pressed, throw_pressed) = {
        let mut was = WAS.lock().unwrap_or_else(|e| e.into_inner());
        let out = (grab_key && !was.0, throw_key && !was.1);
        *was = (grab_key, throw_key);
        out
    };
    let Some(cam) = camera_pos(image) else { return };
    let Some(dir) = aim_dir(image, cam) else { return };
    let mut slot = GRAB.lock().unwrap_or_else(|e| e.into_inner());
    if grab_pressed {
        if slot.take().is_some() {
            notify("physics gun: dropped".to_owned());
            return;
        }
        *slot = pick_body(image, cam, dir);
        if slot.is_none() {
            notify("physics gun: nobody under the crosshair (within 40 m)".to_owned());
        } else {
            notify("physics gun: grabbed (E drops, left click throws)".to_owned());
        }
        return;
    }
    let Some(g) = slot.as_mut() else { return };
    // A living person stays free to go limp (told again every few seconds).
    if g.alive && g.ragdolled.is_none_or(|t| t.elapsed() > Duration::from_secs(3)) {
        let_ragdoll(image, g.ped);
        g.ragdolled = Some(Instant::now());
    }
    let g = &*g;
    let Some(center) = entity_coords_native(image, g.ped) else {
        *slot = None;
        return;
    };
    if len(sub(center, cam)) > 80.0 {
        *slot = None;
        notify("physics gun: the body got away".to_owned());
        return;
    }
    if throw_pressed {
        crate::pedpool::set_velocity(image, g.ped, scale(dir, 40.0));
        *slot = None;
        notify("physics gun: thrown".to_owned());
        return;
    }
    let point = body_point_to_world(image, g, center);
    let target = add(cam, scale(dir, g.dist));
    let error = sub(target, point);
    // The body moves so the grabbed spot heads for the crosshair, quick when far and
    // gentle when close.
    crate::pedpool::set_velocity(image, g.ped, clamp_len(scale(error, 7.0), 15.0));
    // A pull at the grabbed spot itself, so the body hangs from it.
    if is_bound("APPLY_FORCE_TO_ENTITY") {
        let off = if g.body_frame { g.local } else { [0.0; 3] };
        let f = clamp_len(scale(error, 4.0), 12.0);
        let mut args = [
            g.ped[0],
            g.ped[1],
            1,
            crate::scriptvm::pack_xy(f[0], f[1]),
            u64::from(f[2].to_bits()),
            crate::scriptvm::pack_xy(off[0], off[1]),
            u64::from(off[2].to_bits()),
            0,
            0,
            0,
            1,
            0,
            1,
        ];
        call(image, "APPLY_FORCE_TO_ENTITY", &mut args, 0);
    }
}

/// The person or dead body nearest the crosshair's line (within 1.3 m of it, 40 m away at most),
/// grabbed at the spot on that line nearest its middle.
fn pick_body(image: usize, cam: [f32; 3], dir: [f32; 3]) -> Option<Grab> {
    let dead = |p: [u64; 2]| is_bound("IS_ENTITY_DEAD") && call(image, "IS_ENTITY_DEAD", &mut [p[0], p[1]], 1).is_some_and(|r| r[0] & 0xFF != 0);
    let mut best: Option<([u64; 2], [f32; 3], f32, f32)> = None;
    for ped in crate::pedpool::nearby_peds(image, 40.0, 24) {
        let Some(guid) = crate::pedpool::guid_of(image, ped) else { continue };
        let Some(center) = entity_coords_native(image, guid) else { continue };
        let v = sub(center, cam);
        let along = dot(v, dir);
        if along < 1.0 {
            continue;
        }
        let off_line = len(sub(v, scale(dir, along)));
        if off_line > 1.3 || best.is_some_and(|b| off_line > b.3 + 0.4 && along > b.2) {
            continue;
        }
        if best.is_none_or(|b| off_line < b.3) {
            best = Some((guid, center, along, off_line));
        }
    }
    let (ped, center, along, _) = best?;
    let alive = !dead(ped);
    if alive {
        // Free to go limp as they leave the ground; alive and hurtable as ever.
        let_ragdoll(image, ped);
    }
    // The spot looked at: the crosshair's line where it passes the body, at most 0.9 m
    // from the body's middle.
    let on_line = add(cam, scale(dir, along));
    let world_off = clamp_len(sub(on_line, center), 0.9);
    let point = add(center, world_off);
    let mut args = [ped[0], ped[1], crate::scriptvm::pack_xy(point[0], point[1]), u64::from(point[2].to_bits())];
    let local = call(image, "GET_OFFSET_FROM_ENTITY_GIVEN_WORLD_COORDS", &mut args, 2)
        .map(|r| [f32::from_bits(r[0] as u32), f32::from_bits((r[0] >> 32) as u32), f32::from_bits(r[1] as u32)])
        .filter(|l| l.iter().all(|v| v.is_finite()) && len(*l) < 3.0);
    crate::scan::log(&format!(
        "physics gun: grabbed {:016x}:{:016x} {along:.1} m away, {:.2} m from its middle ({})",
        ped[0],
        ped[1],
        len(world_off),
        if local.is_some() { "body frame" } else { "world frame" }
    ));
    crate::scan::log(&format!(
        "physics gun: {}",
        if dead(ped) { "a dead body" } else { "a living person" }
    ));
    Some(Grab {
        ped,
        local: local.unwrap_or(world_off),
        body_frame: local.is_some(),
        dist: len(sub(point, cam)).clamp(2.5, 15.0),
        alive,
        ragdolled: alive.then(Instant::now),
    })
}

// ---------------------------------------------------------------------------
// Teleport to the mission objective
// ---------------------------------------------------------------------------

/// The markers found by the last press, best guess first, and which one it went to.
static OBJECTIVES: Mutex<(Vec<(i32, [f32; 3])>, usize, Option<Instant>)> = Mutex::new((Vec::new(), 0, None));
/// Blip handles seen before, and when each was first seen: newer markers are likelier
/// the current objective.
static SEEN: Mutex<Vec<(i32, Instant)>> = Mutex::new(Vec::new());

fn blip_exists(image: usize, h: i32) -> bool {
    // Guarded: most handles tried are not blips, and a check that faults on one must not
    // take the game down.
    crate::natives::call_guarded(image, "DOES_BLIP_EXIST", &mut [h as u32 as u64], 1).is_ok_and(|r| r.is_some_and(|r| r[0] & 0xFF != 0))
}

fn blip_coords(image: usize, h: i32) -> Option<[f32; 3]> {
    let r = crate::natives::call_guarded(image, "GET_BLIP_COORDS", &mut [h as u32 as u64], 2).ok()??;
    let p = [f32::from_bits(r[0] as u32), f32::from_bits((r[0] >> 32) as u32), f32::from_bits(r[1] as u32)];
    (p.iter().all(|v| v.is_finite()) && (p[0] != 0.0 || p[1] != 0.0) && p[0].abs() < 20_000.0 && p[1].abs() < 20_000.0).then_some(p)
}

/// Every blip handle on the map: the handle ranges the game hands out (low numbers,
/// and a generation in the upper half), and the blips on the people around.
fn all_blips(image: usize) -> Vec<i32> {
    let mut found = Vec::new();
    for h in 1..=0xFFFF {
        if blip_exists(image, h) {
            found.push(h);
        }
    }
    for era in 1..=15 {
        for idx in 0..0x1000 {
            let h = (era << 16) | idx;
            if blip_exists(image, h) && !found.contains(&h) {
                found.push(h);
            }
        }
    }
    if is_bound("GET_BLIP_FROM_ENTITY") {
        for ped in crate::pedpool::nearby_peds(image, 150.0, 24) {
            let Some(g) = crate::pedpool::guid_of(image, ped) else { continue };
            let h = call(image, "GET_BLIP_FROM_ENTITY", &mut [g[0], g[1], 0], 1).map_or(0, |r| r[0] as u32 as i32);
            if h != 0 && !found.contains(&h) && blip_exists(image, h) {
                found.push(h);
            }
        }
    }
    found
}

/// Takes the player to the mission's marker. The game has no call that says which blip
/// is the objective, so every marker is read, and the newest ones away from the player
/// and the map waypoint come first; pressing again within a minute goes to the next.
pub(crate) fn teleport_objective(image: usize) -> String {
    if !is_bound("DOES_BLIP_EXIST") || !is_bound("GET_BLIP_COORDS") {
        return "objective: the blip functions were not found in this build".to_owned();
    }
    let Some(me) = player_ped_ref(image) else {
        return "objective: no player yet".to_owned();
    };
    let here = entity_coords_native(image, me);
    let mut state = OBJECTIVES.lock().unwrap_or_else(|e| e.into_inner());
    let again = state.2.is_some_and(|t| t.elapsed() < Duration::from_secs(60)) && state.0.len() > 1;
    if again {
        state.1 = (state.1 + 1) % state.0.len();
    } else {
        let began = Instant::now();
        let handles = all_blips(image);
        let waypoint = crate::pedpool::waypoint_coords(image);
        let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
        seen.retain(|s| handles.contains(&s.0));
        let now = Instant::now();
        let mut list: Vec<(i32, [f32; 3], Instant)> = Vec::new();
        for &h in &handles {
            let first = match seen.iter().find(|s| s.0 == h) {
                Some(s) => s.1,
                None => {
                    seen.push((h, now));
                    now
                }
            };
            let Some(p) = blip_coords(image, h) else { continue };
            let flat = |a: [f32; 3], b: [f32; 3]| ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt();
            if here.is_some_and(|m| flat(m, p) < 20.0) || waypoint.is_some_and(|w| flat(w, p) < 5.0) {
                continue;
            }
            list.push((h, p, first));
        }
        // Newest first; among markers seen together, the higher handle (made later).
        list.sort_by(|a, b| b.2.cmp(&a.2).then(b.0.cmp(&a.0)));
        crate::scan::log(&format!(
            "objective: {} blips, {} away from you and the waypoint, in {} ms: {}",
            handles.len(),
            list.len(),
            began.elapsed().as_millis(),
            list.iter().take(12).map(|l| format!("{:#x}@{:.0},{:.0},{:.0}", l.0, l.1[0], l.1[1], l.1[2])).collect::<Vec<_>>().join(" ")
        ));
        state.0 = list.into_iter().map(|l| (l.0, l.1)).collect();
        state.1 = 0;
    }
    state.2 = Some(Instant::now());
    let count = state.0.len();
    let Some(&(h, p)) = state.0.get(state.1) else {
        return "objective: no mission marker on the map".to_owned();
    };
    let who = crate::pedpool::player_vehicle_guid(image).unwrap_or(me);
    let target = crate::pedpool::waypoint_landing(p, here.map(|m| m[2]));
    if !crate::pedpool::teleport_entity(image, who, target) {
        return "objective: the move did not match this game version".to_owned();
    }
    crate::scan::log(&format!("objective: to blip {h:#x} at {:.0}, {:.0}, {:.0}", p[0], p[1], p[2]));
    format!(
        "objective: marker {} of {count}{}",
        state.1 + 1,
        if count > 1 { " (press again within a minute for the next)" } else { "" }
    )
}

// ---------------------------------------------------------------------------
// More fun: functions found in the game's own list (2026-12-06), each called only when
// chosen, and guarded, as none had been used here before.
// ---------------------------------------------------------------------------

const GRAVITY: &[&str] = &["Normal", "Low", "Very low", "None"];
const CAR_POWER: &[&str] = &["Normal", "x2", "x5", "x10", "x25"];
const RAIN: &[&str] = &["Game's", "Light", "Heavy", "Downpour"];
const WIND: &[&str] = &["Game's", "Strong", "Storm", "Hurricane"];

/// Adds this page's rows (placed by `arrange`).
pub fn install(menu: &mut menu::Menu) {
    use crate::menu::Entry;
    menu.set_options("fun4.gravity", GRAVITY);
    menu.set_options("fun4.carpower", CAR_POWER);
    menu.set_options("fun4.rain", RAIN);
    menu.set_options("fun4.wind", WIND);
    if let Some(page) = menu.pages.iter_mut().find(|p| p.name == "World") {
        for e in [
            Entry::Choice("fun4.gravity"),
            Entry::Choice("fun4.rain"),
            Entry::Choice("fun4.wind"),
            Entry::Action("fun4.float"),
            Entry::Action("fun4.ground"),
            Entry::Choice("fun4.carpower"),
            Entry::Toggle("fun4.wheelie"),
            Entry::Action("fun4.tyres"),
            Entry::Action("fun4.touchboom"),
        ] {
            page.entries.push(e);
        }
    }
}

fn guarded(image: usize, name: &str, args: &mut [u64]) -> bool {
    is_bound(name) && crate::natives::call_guarded(image, name, args, 0).is_ok_and(|r| r.is_some())
}

/// People made weightless by "Float people", to give their gravity back.
static FLOATED: Mutex<Vec<[u64; 2]>> = Mutex::new(Vec::new());

/// Four times a second on the script thread: the choices applied when they change (car
/// power and wheelies held on the player's car), and the actions run once.
pub(crate) fn fun_tick(image: usize) {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    static APPLIED: Mutex<(Option<&'static str>, Option<&'static str>, Option<&'static str>)> = Mutex::new((None, None, None));
    {
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        if last.is_some_and(|t| t.elapsed() < Duration::from_millis(250)) {
            return;
        }
        *last = Some(Instant::now());
    }
    let (gravity, power, rain, wind, wheelie, float, ground, tyres, boom) = {
        let mut m = menu::global();
        (
            m.choice("fun4.gravity"),
            m.choice("fun4.carpower"),
            m.choice("fun4.rain"),
            m.choice("fun4.wind"),
            m.toggle("fun4.wheelie"),
            m.take_action("fun4.float"),
            m.take_action("fun4.ground"),
            m.take_action("fun4.tyres"),
            m.take_action("fun4.touchboom"),
        )
    };
    let mut applied = APPLIED.lock().unwrap_or_else(|e| e.into_inner());
    // World gravity: 0 normal to 3 none. Left alone until first changed.
    if gravity != applied.0 && (applied.0.is_some() || gravity != Some("Normal")) {
        let level = GRAVITY.iter().position(|g| Some(*g) == gravity).unwrap_or(0) as u64;
        guarded(image, "SET_GRAVITY_LEVEL", &mut [level]);
        log_and_say(&format!("gravity: {}", gravity.unwrap_or("Normal")));
    }
    applied.0 = gravity;
    if rain != applied.1 && (applied.1.is_some() || rain != Some("Game's")) {
        let amount: f32 = match rain {
            Some("Light") => 0.3,
            Some("Heavy") => 0.7,
            Some("Downpour") => 1.0,
            _ => -1.0,
        };
        guarded(image, "SET_RAIN", &mut [u64::from(amount.to_bits())]);
        log_and_say(&format!("rain: {}", rain.unwrap_or("Game's")));
    }
    applied.1 = rain;
    if wind != applied.2 && (applied.2.is_some() || wind != Some("Game's")) {
        let speed: f32 = match wind {
            Some("Strong") => 8.0,
            Some("Storm") => 12.0,
            Some("Hurricane") => 30.0,
            _ => -1.0,
        };
        guarded(image, "SET_WIND_SPEED", &mut [u64::from(speed.to_bits())]);
        log_and_say(&format!("wind: {}", wind.unwrap_or("Game's")));
    }
    applied.2 = wind;
    drop(applied);

    // The player's car: power and wheelies, held while chosen.
    static CAR_WAS: Mutex<(Option<[u64; 2]>, bool, bool)> = Mutex::new((None, false, false));
    let mut was = CAR_WAS.lock().unwrap_or_else(|e| e.into_inner());
    let boosted = power.is_some_and(|p| p != "Normal");
    if boosted || wheelie || was.1 || was.2 {
        let car = crate::pedpool::player_vehicle_guid(image);
        if let Some(car) = car {
            let x: f32 = match power {
                Some("x2") => 2.0,
                Some("x5") => 5.0,
                Some("x10") => 10.0,
                Some("x25") => 25.0,
                _ => 1.0,
            };
            if boosted || was.1 {
                guarded(image, "SET_VEHICLE_CHEAT_POWER_INCREASE", &mut [car[0], car[1], u64::from(x.to_bits())]);
            }
            if wheelie || was.2 {
                guarded(image, "SET_WHEELIE_ENABLED", &mut [car[0], car[1], u64::from(wheelie)]);
            }
        }
        *was = (car, boosted, wheelie);
    }
    drop(was);

    let radius = crate::extras::radius_choice(&menu::global());
    if float {
        let people: Vec<[u64; 2]> = crate::pedpool::nearby_peds(image, radius, 16)
            .into_iter()
            .filter_map(|p| crate::pedpool::guid_of(image, p))
            .collect();
        let mut floated = FLOATED.lock().unwrap_or_else(|e| e.into_inner());
        for p in &people {
            guarded(image, "SET_PED_GRAVITY", &mut [p[0], p[1], 0]);
            crate::pedpool::set_velocity(image, *p, [0.0, 0.0, 2.5]);
            if !floated.contains(p) {
                floated.push(*p);
            }
        }
        log_and_say(&format!("float people: {} lose their gravity", people.len()));
    }
    if ground {
        let floated = std::mem::take(&mut *FLOATED.lock().unwrap_or_else(|e| e.into_inner()));
        for p in &floated {
            guarded(image, "SET_PED_GRAVITY", &mut [p[0], p[1], 1]);
        }
        log_and_say(&format!("gravity back for {} people", floated.len()));
    }
    if tyres || boom {
        let mine = crate::pedpool::player_vehicle_guid(image);
        let cars: Vec<[u64; 2]> = crate::pedpool::nearby_vehicle_targets(image, radius, 16)
            .into_iter()
            .map(|c| c.0)
            .filter(|c| Some(*c) != mine)
            .collect();
        for c in &cars {
            if tyres {
                for wheel in [0u64, 1, 2, 3, 4, 5] {
                    guarded(image, "SET_VEHICLE_TYRE_BURST", &mut [c[0], c[1], wheel, 1, u64::from(1000.0f32.to_bits())]);
                }
            }
            if boom {
                guarded(image, "SET_ALLOW_VEHICLE_EXPLODES_ON_CONTACT", &mut [c[0], c[1], 1]);
            }
        }
        if tyres {
            log_and_say(&format!("tyres popped on {} cars", cars.len()));
        }
        if boom {
            log_and_say(&format!("{} cars now blow up when anything hits them", cars.len()));
        }
    }
}

fn log_and_say(line: &str) {
    crate::scan::log(&format!("more fun: {line}"));
    notify(line.to_owned());
}
