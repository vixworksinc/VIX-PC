//! Physics gun (`extras.physgun`) and teleport to the mission objective
//! (`extras.tp.objective`). Both run on the script thread.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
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
pub(crate) fn let_ragdoll(image: usize, ped: [u64; 2]) {
    if is_bound("SET_PED_CAN_RAGDOLL") {
        call(image, "SET_PED_CAN_RAGDOLL", &mut [ped[0], ped[1], 1], 0);
    }
    if is_bound("CLEAR_RAGDOLL_BLOCKING_FLAGS") {
        let _ = crate::natives::call_guarded(
            image,
            "CLEAR_RAGDOLL_BLOCKING_FLAGS",
            &mut [ped[0], ped[1], 0xFFFF_FFFF],
            0,
        );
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
    [
        -yaw.sin() * pitch.cos(),
        yaw.cos() * pitch.cos(),
        pitch.sin(),
    ]
}

/// Where the camera looks (the crosshair), as a unit vector. The rotation's units are
/// decided once, from the direction the camera looks at the player in third person.
pub(crate) fn aim_dir(image: usize, cam: [f32; 3]) -> Option<[f32; 3]> {
    let rot = camera_rot(image)?;
    let mut known = ROT_DEGREES.lock().unwrap_or_else(|e| e.into_inner());
    if known.is_none() {
        if rot[0].abs() > 6.3 || rot[2].abs() > 6.3 {
            *known = Some(true);
        } else if let Some(me) = player_ped_ref(image).and_then(|p| entity_coords_native(image, p))
        {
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
                    crate::scan::log(&format!(
                        "physics gun: camera rotation reads in {}",
                        if fit_d > fit_r { "degrees" } else { "radians" }
                    ));
                }
            }
        }
    }
    let degrees = known.unwrap_or(true);
    let (pitch, yaw) = if degrees {
        (rot[0].to_radians(), rot[2].to_radians())
    } else {
        (rot[0], rot[2])
    };
    let f = forward_from(pitch, yaw);
    (len(f) > 0.5).then_some(f)
}

fn body_point_to_world(image: usize, g: &Grab, center: [f32; 3]) -> [f32; 3] {
    if g.body_frame {
        let mut args = [
            g.ped[0],
            g.ped[1],
            crate::scriptvm::pack_xy(g.local[0], g.local[1]),
            u64::from(g.local[2].to_bits()),
        ];
        if let Some(r) = call(
            image,
            "GET_OFFSET_FROM_ENTITY_IN_WORLD_COORDS",
            &mut args,
            2,
        ) {
            let p = [
                f32::from_bits(r[0] as u32),
                f32::from_bits((r[0] >> 32) as u32),
                f32::from_bits(r[1] as u32),
            ];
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
    let Some(dir) = aim_dir(image, cam) else {
        return;
    };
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
    if g.alive
        && g.ragdolled
            .is_none_or(|t| t.elapsed() > Duration::from_secs(3))
    {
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
    let dead = |p: [u64; 2]| {
        is_bound("IS_ENTITY_DEAD")
            && call(image, "IS_ENTITY_DEAD", &mut [p[0], p[1]], 1).is_some_and(|r| r[0] & 0xFF != 0)
    };
    let mut best: Option<([u64; 2], [f32; 3], f32, f32)> = None;
    for ped in crate::pedpool::nearby_peds(image, 40.0, 24) {
        let Some(guid) = crate::pedpool::guid_of(image, ped) else {
            continue;
        };
        let Some(center) = entity_coords_native(image, guid) else {
            continue;
        };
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
    let mut args = [
        ped[0],
        ped[1],
        crate::scriptvm::pack_xy(point[0], point[1]),
        u64::from(point[2].to_bits()),
    ];
    let local = call(
        image,
        "GET_OFFSET_FROM_ENTITY_GIVEN_WORLD_COORDS",
        &mut args,
        2,
    )
    .map(|r| {
        [
            f32::from_bits(r[0] as u32),
            f32::from_bits((r[0] >> 32) as u32),
            f32::from_bits(r[1] as u32),
        ]
    })
    .filter(|l| l.iter().all(|v| v.is_finite()) && len(*l) < 3.0);
    crate::scan::log(&format!(
        "physics gun: grabbed {:016x}:{:016x} {along:.1} m away, {:.2} m from its middle ({})",
        ped[0],
        ped[1],
        len(world_off),
        if local.is_some() {
            "body frame"
        } else {
            "world frame"
        }
    ));
    crate::scan::log(&format!(
        "physics gun: {}",
        if dead(ped) {
            "a dead body"
        } else {
            "a living person"
        }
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
static OBJECTIVES: Mutex<(Vec<(i32, [f32; 3])>, usize, Option<Instant>)> =
    Mutex::new((Vec::new(), 0, None));
/// Blip handles seen before, and when each was first seen: newer markers are likelier
/// the current objective.
static SEEN: Mutex<Vec<(i32, Instant)>> = Mutex::new(Vec::new());

fn blip_exists(image: usize, h: i32) -> bool {
    // Guarded: most handles tried are not blips, and a check that faults on one must not
    // take the game down.
    crate::natives::call_guarded(image, "DOES_BLIP_EXIST", &mut [h as u32 as u64], 1)
        .is_ok_and(|r| r.is_some_and(|r| r[0] & 0xFF != 0))
}

fn blip_coords(image: usize, h: i32) -> Option<[f32; 3]> {
    let r = crate::natives::call_guarded(image, "GET_BLIP_COORDS", &mut [h as u32 as u64], 2)
        .ok()??;
    let p = [
        f32::from_bits(r[0] as u32),
        f32::from_bits((r[0] >> 32) as u32),
        f32::from_bits(r[1] as u32),
    ];
    (p.iter().all(|v| v.is_finite())
        && (p[0] != 0.0 || p[1] != 0.0)
        && p[0].abs() < 20_000.0
        && p[1].abs() < 20_000.0)
        .then_some(p)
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
            let Some(g) = crate::pedpool::guid_of(image, ped) else {
                continue;
            };
            let h = call(image, "GET_BLIP_FROM_ENTITY", &mut [g[0], g[1], 0], 1)
                .map_or(0, |r| r[0] as u32 as i32);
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
    let again = state
        .2
        .is_some_and(|t| t.elapsed() < Duration::from_secs(60))
        && state.0.len() > 1;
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
            let Some(p) = blip_coords(image, h) else {
                continue;
            };
            let flat =
                |a: [f32; 3], b: [f32; 3]| ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt();
            if here.is_some_and(|m| flat(m, p) < 20.0) || waypoint.is_some_and(|w| flat(w, p) < 5.0)
            {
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
            list.iter()
                .take(12)
                .map(|l| format!("{:#x}@{:.0},{:.0},{:.0}", l.0, l.1[0], l.1[1], l.1[2]))
                .collect::<Vec<_>>()
                .join(" ")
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
    crate::scan::log(&format!(
        "objective: to blip {h:#x} at {:.0}, {:.0}, {:.0}",
        p[0], p[1], p[2]
    ));
    format!(
        "objective: marker {} of {count}{}",
        state.1 + 1,
        if count > 1 {
            " (press again within a minute for the next)"
        } else {
            ""
        }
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
    menu.add_page(
        menu::Page::new("Infinity Gauntlet")
            .with(Entry::Action("gauntlet.power"))
            .with(Entry::Action("gauntlet.space"))
            .with(Entry::Toggle("gauntlet.reality"))
            .with(Entry::Action("gauntlet.soul"))
            .with(Entry::Toggle("gauntlet.time"))
            .with(Entry::Action("gauntlet.mind"))
            .with(Entry::Action("gauntlet.snap")),
    );
    if let Some(page) = menu.pages.iter_mut().find(|p| p.name == "Player") {
        page.entries.push(Entry::Toggle("extras.headpop"));
        page.entries.push(Entry::Toggle("extras.headpop.shots"));
        for id in [
            "supes.laser",
            "supes.chain",
            "supes.slam",
            "supes.cannon",
            "supes.carlauncher",
        ] {
            page.entries.push(Entry::Toggle(id));
        }
        page.entries.push(Entry::Choice("skydive.height"));
        page.entries.push(Entry::Action("skydive.go"));
        page.entries.push(Entry::Toggle("skydive.nolimit"));
        page.entries.push(Entry::Action("skyjet.spawn"));
        page.entries.push(Entry::Action("skyjet.drop"));
        page.entries.push(Entry::Action("skyjet.save"));
        page.entries.push(Entry::Action("skyjet.reset"));
        page.entries.push(Entry::Action("crusher.spawn"));
        page.entries.push(Entry::Toggle("crusher.on"));
        page.entries.push(Entry::Action("vehicle.switchseat"));
        page.entries.push(Entry::Toggle("aimbot.on"));
        page.entries.push(Entry::Choice("aimbot.cone"));
        page.entries.push(Entry::Toggle("esp.on"));
        page.entries.push(Entry::Choice("esp.range"));
    }
    menu.set_options("fun4.gravity", GRAVITY);
    menu.set_options("aimbot.cone", crate::esp::AIM_CONE);
    menu.set_options("esp.range", crate::esp::ESP_RANGE);
    menu.set_options("fun4.carpower", CAR_POWER);
    menu.set_options("fun4.rain", RAIN);
    menu.set_options("fun4.wind", WIND);
    menu.set_options("world.winddir", WIND_DIR);
    menu.set_options("world.sea", SEA);
    menu.set_options("world.impacts", IMPACTS);
    menu.set_options("world.daylength", DAY_LENGTH);
    menu.set_options("skydive.height", SKY_HEIGHTS);
    menu.set_choice("skydive.height", "2,500 m");
    if let Some(page) = menu.pages.iter_mut().find(|p| p.name == "World") {
        for e in [
            Entry::Choice("fun4.gravity"),
            Entry::Choice("fun4.rain"),
            Entry::Choice("fun4.wind"),
            Entry::Choice("world.winddir"),
            Entry::Choice("world.sea"),
            Entry::Choice("world.impacts"),
            Entry::Toggle("world.farlights"),
            Entry::Choice("world.daylength"),
            Entry::Toggle("freeze.time"),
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
    static APPLIED: Mutex<(
        Option<&'static str>,
        Option<&'static str>,
        Option<&'static str>,
    )> = Mutex::new((None, None, None));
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
        let level = GRAVITY
            .iter()
            .position(|g| Some(*g) == gravity)
            .unwrap_or(0) as u64;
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
                guarded(
                    image,
                    "SET_VEHICLE_CHEAT_POWER_INCREASE",
                    &mut [car[0], car[1], u64::from(x.to_bits())],
                );
            }
            if wheelie || was.2 {
                guarded(
                    image,
                    "SET_WHEELIE_ENABLED",
                    &mut [car[0], car[1], u64::from(wheelie)],
                );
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
        log_and_say(&format!(
            "float people: {} lose their gravity",
            people.len()
        ));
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
                    guarded(
                        image,
                        "SET_VEHICLE_TYRE_BURST",
                        &mut [c[0], c[1], wheel, 1, u64::from(1000.0f32.to_bits())],
                    );
                }
            }
            if boom {
                guarded(
                    image,
                    "SET_ALLOW_VEHICLE_EXPLODES_ON_CONTACT",
                    &mut [c[0], c[1], 1],
                );
            }
        }
        if tyres {
            log_and_say(&format!("tyres popped on {} cars", cars.len()));
        }
        if boom {
            log_and_say(&format!(
                "{} cars now blow up when anything hits them",
                cars.len()
            ));
        }
    }
}

fn log_and_say(line: &str) {
    crate::scan::log(&format!("more fun: {line}"));
    notify(line.to_owned());
}

// ---------------------------------------------------------------------------
// Head pop
// ---------------------------------------------------------------------------

/// Where `ped`'s head is: the bone named SKEL_Head (its index by name, the name as a C
/// string, then its place; both guarded), else 0.65 m above the body's position. A bone
/// place more than 1.5 m from the body is taken as wrong.
pub(crate) fn head_of(image: usize, ped: [u64; 2], center: [f32; 3]) -> [f32; 3] {
    use crate::natives::call_guarded;
    let by_bone = (|| {
        if !is_bound("GET_ENTITY_BONE_INDEX_BY_NAME")
            || !is_bound("GET_WORLD_POSITION_OF_ENTITY_BONE")
        {
            return None;
        }
        let name = std::ffi::CString::new("SKEL_Head").ok()?;
        let index = call_guarded(
            image,
            "GET_ENTITY_BONE_INDEX_BY_NAME",
            &mut [ped[0], ped[1], name.as_ptr() as u64],
            1,
        )
        .ok()
        .flatten()
        .map(|r| r[0] as u32 as i32)
        .filter(|i| *i > 0)?;
        let r = call_guarded(
            image,
            "GET_WORLD_POSITION_OF_ENTITY_BONE",
            &mut [ped[0], ped[1], index as u32 as u64],
            2,
        )
        .ok()
        .flatten()?;
        let p = [
            f32::from_bits(r[0] as u32),
            f32::from_bits((r[0] >> 32) as u32),
            f32::from_bits(r[1] as u32),
        ];
        (p.iter().all(|v| v.is_finite()) && len(sub(p, center)) < 1.5).then_some(p)
    })();
    by_bone.unwrap_or([center[0], center[1], center[2] + 0.65])
}

/// When each head was last popped, so one is not popped twice in a row.
static POPPED: Mutex<Vec<([u64; 2], Instant)>> = Mutex::new(Vec::new());

/// Pops `ped`'s head: the head's damage builds up from hits (seven to nine pistol rounds pop
/// it, as one close shotgun blast does), so twelve unseen, silent rounds of the player's gun
/// go into it at once from 0.25 m, credited to the player. A dead body takes no more head
/// damage, so it is brought back first (REVIVE_INJURED_PED, then RESURRECT_PED; guarded).
pub(crate) fn pop_head(image: usize, ped: [u64; 2], from_dir: [f32; 3]) -> bool {
    pop_head_with(image, ped, from_dir, None, POP_BURST)
}

/// How near Head pop power reaches: 3 m, about 10 feet.
const NEAR_POP_RADIUS: f32 = 3.0;

/// Shotgun rounds fired into a head at once.
pub(crate) const POP_BURST: u32 = 40;

/// The game's shotguns, as Give weapons found them (2026-12-06): used when the player
/// carries none.
const KNOWN_SHOTGUNS: &[u32] = &[0xF238_661C, 0x6EE1_85AC];

/// The shotgun the pops fire: one the player carries, else the game's first.
fn pop_shotgun(image: usize) -> u32 {
    carried_shotgun(image).unwrap_or(KNOWN_SHOTGUNS[0])
}

/// A shotgun the player carries, asked of the game (guarded).
pub(crate) fn carried_shotgun(image: usize) -> Option<u32> {
    crate::weapons::carried_weapons(image)
        .into_iter()
        .find(|w| {
            is_bound("IS_WEAPON_SHOTGUN")
                && crate::natives::call_guarded(image, "IS_WEAPON_SHOTGUN", &mut [u64::from(*w)], 1)
                    .ok()
                    .flatten()
                    .is_some_and(|r| r[0] & 0xFF != 0)
        })
}

/// A head being popped: the burst in one frame, then a last few rounds at 100 health.
struct PopJob {
    ped: [u64; 2],
    gun: u32,
    dir: [f32; 3],
    burst: u32,
    done_burst: bool,
}

static POP_JOBS: Mutex<Vec<PopJob>> = Mutex::new(Vec::new());

fn set_health(image: usize, ped: [u64; 2], health: u32) {
    if is_bound("SET_ENTITY_MAX_HEALTH") {
        call(
            image,
            "SET_ENTITY_MAX_HEALTH",
            &mut [ped[0], ped[1], u64::from(health)],
            0,
        );
    }
    if is_bound("SET_ENTITY_HEALTH") {
        call(
            image,
            "SET_ENTITY_HEALTH",
            &mut [ped[0], ped[1], u64::from(health), 0, 0, 0, 0],
            0,
        );
    }
}

/// [`pop_head`] with a chosen gun (else the player's best) and number of rounds. The
/// head's damage only builds up while the person lives (a body takes no more), and the
/// first round would kill them: so a dead body is brought back first, and the person is
/// given 5000 health while the whole burst of shotgun rounds goes in at once, in one frame
/// ([`pop_jobs_tick`]); in the next, four more at 100 health, so they die of it.
pub(crate) fn pop_head_with(
    image: usize,
    ped: [u64; 2],
    from_dir: [f32; 3],
    gun: Option<u32>,
    rounds: u32,
) -> bool {
    {
        let mut popped = POPPED.lock().unwrap_or_else(|e| e.into_inner());
        popped.retain(|p| p.1.elapsed() < Duration::from_secs(2));
        if popped.iter().any(|p| p.0 == ped) {
            return false;
        }
        popped.push((ped, Instant::now()));
    }
    let Some(me) = player_ped_ref(image) else {
        return false;
    };
    if ped == me || !is_bound("SHOOT_SINGLE_BULLET_BETWEEN_COORDS") {
        return false;
    }
    if !crate::extras::safe_to_kill(image, ped) {
        return false;
    }
    let gun = gun.unwrap_or_else(|| pop_shotgun(image));
    let dead = is_bound("IS_ENTITY_DEAD")
        && call(image, "IS_ENTITY_DEAD", &mut [ped[0], ped[1]], 1)
            .is_some_and(|r| r[0] & 0xFF != 0);
    if dead {
        for name in ["REVIVE_INJURED_PED", "RESURRECT_PED"] {
            if is_bound(name) {
                let _ = crate::natives::call_guarded(image, name, &mut [ped[0], ped[1]], 0);
            }
        }
    }
    set_health(image, ped, 5000);
    if is_bound("SET_BLOCKING_OF_NON_TEMPORARY_EVENTS") {
        call(
            image,
            "SET_BLOCKING_OF_NON_TEMPORARY_EVENTS",
            &mut [ped[0], ped[1], 1],
            0,
        );
    }
    POP_JOBS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(PopJob {
            ped,
            gun,
            dir: from_dir,
            burst: rounds,
            done_burst: false,
        });
    crate::scan::log(&format!(
        "head pop: {:016x}:{:016x}{}, shotgun 0x{gun:08X}, {rounds} rounds at once",
        ped[0],
        ped[1],
        if dead { " (was dead)" } else { "" }
    ));
    true
}

/// Every script frame: each head being popped takes its burst, then, the frame after, its last rounds.
fn pop_jobs_tick(image: usize) {
    let mut jobs = POP_JOBS.lock().unwrap_or_else(|e| e.into_inner());
    if jobs.is_empty() {
        return;
    }
    let Some(me) = player_ped_ref(image) else {
        jobs.clear();
        return;
    };
    // At most 160 rounds a frame, all heads together: a crowd goes over a few frames.
    let mut budget: u32 = 160;
    for job in jobs.iter_mut() {
        let need = if job.done_burst { 4 } else { job.burst };
        if need > budget {
            continue;
        }
        budget -= need;
        let Some(center) = entity_coords_native(image, job.ped) else {
            job.burst = 0;
            continue;
        };
        let rounds = if job.done_burst {
            set_health(image, job.ped, 100);
            4
        } else {
            job.burst
        };
        let head = head_of(image, job.ped, center);
        let from = sub(head, scale(job.dir, 0.25));
        for _ in 0..rounds {
            let mut args = [
                crate::scriptvm::pack_xy(from[0], from[1]),
                u64::from(from[2].to_bits()),
                crate::scriptvm::pack_xy(head[0], head[1]),
                u64::from(head[2].to_bits()),
                40,
                1,
                u64::from(job.gun),
                me[0],
                me[1],
                0,
                u64::from((-1.0f32).to_bits()),
                1,
            ];
            call(image, "SHOOT_SINGLE_BULLET_BETWEEN_COORDS", &mut args, 0);
        }
        if job.done_burst {
            job.burst = 0;
            chain_note(job.ped, head);
        }
        job.done_burst = true;
    }
    jobs.retain(|j| j.burst > 0);
}

/// The person (alive or dead) whose head is nearest the crosshair's line: within 0.45 m of
/// it (`reach`), 1 to 80 m away.
fn head_under_crosshair(
    image: usize,
    cam: [f32; 3],
    dir: [f32; 3],
    reach: f32,
) -> Option<[u64; 2]> {
    let me = player_ped_ref(image);
    let mut best: Option<([u64; 2], f32)> = None;
    for ped in crate::pedpool::nearby_peds(image, 80.0, 24) {
        let Some(guid) = crate::pedpool::guid_of(image, ped) else {
            continue;
        };
        if Some(guid) == me {
            continue;
        }
        let Some(center) = entity_coords_native(image, guid) else {
            continue;
        };
        let head = [center[0], center[1], center[2] + 0.65];
        let v = sub(head, cam);
        let along = dot(v, dir);
        if along < 1.0 {
            continue;
        }
        let off = len(sub(v, scale(dir, along)));
        if off <= reach && best.is_none_or(|b| off < b.1) {
            best = Some((guid, off));
        }
    }
    best.map(|b| b.0)
}

/// Every script frame: Head pop power (`extras.headpop`), B pops
/// the head of whoever is under the crosshair; Pop on headshot (`extras.headpop.shots`),
/// a shot of the player's with a head under the crosshair pops it.
pub(crate) fn headpop_tick(image: usize) {
    pop_jobs_tick(image);
    static ON: Mutex<(bool, bool, Option<Instant>)> = Mutex::new((false, false, None));
    static WAS: AtomicBool = AtomicBool::new(false);
    let (power, shots) = {
        let mut on = ON.lock().unwrap_or_else(|e| e.into_inner());
        if on
            .2
            .is_none_or(|t| t.elapsed() > Duration::from_millis(250))
        {
            *on = (
                menu::toggle("extras.headpop"),
                menu::toggle("extras.headpop.shots"),
                Some(Instant::now()),
            );
        }
        (on.0, on.1)
    };
    if !power && !shots {
        return;
    }
    let listen = crate::pedpool::ours_in_front() && !menu::visible();
    let key = listen && power && key_down(0x42);
    let pressed = key && !WAS.swap(key, Ordering::Relaxed);
    if !key {
        WAS.store(false, Ordering::Relaxed);
    }
    let fired = shots
        && listen
        && player_ped_ref(image).is_some_and(|me| {
            is_bound("IS_PED_SHOOTING")
                && call(image, "IS_PED_SHOOTING", &mut [me[0], me[1]], 1)
                    .is_some_and(|r| r[0] & 0xFF != 0)
        });
    // B: everyone within 3 m (about 10 feet) of the player, wherever the player looks.
    if pressed {
        let Some(me) = player_ped_ref(image) else { return };
        let Some(mine) = entity_coords_native(image, me) else { return };
        let mut popped = 0;
        for ped in crate::pedpool::nearby_peds(image, NEAR_POP_RADIUS, 12) {
            let Some(g) = crate::pedpool::guid_of(image, ped) else { continue };
            if g == me || crate::extras::is_ally(g) {
                continue;
            }
            let Some(at) = entity_coords_native(image, g) else { continue };
            let (dx, dy) = (at[0] - mine[0], at[1] - mine[1]);
            let l = (dx * dx + dy * dy).sqrt().max(0.01);
            if pop_head(image, g, [dx / l, dy / l, 0.0]) {
                popped += 1;
            }
        }
        if popped == 0 {
            notify("head pop: nobody within 3 m".to_owned());
        }
        return;
    }
    if !fired {
        return;
    }
    let Some(cam) = camera_pos(image) else { return };
    let Some(dir) = aim_dir(image, cam) else {
        return;
    };
    match head_under_crosshair(image, cam, dir, 0.35) {
        Some(ped) => {
            pop_head(image, ped, dir);
        }
        None => {}
    }
}

// ---------------------------------------------------------------------------
// Infinity Gauntlet
// ---------------------------------------------------------------------------

/// The Snap's people: fading out over [`SNAP_FADE`], then gone.
static SNAPPED: Mutex<Option<(Vec<[u64; 2]>, Instant)>> = Mutex::new(None);
const SNAP_FADE: Duration = Duration::from_millis(2500);

/// Reality and Time switches as last applied, and when Reality last lifted people.
static GAUNTLET: Mutex<(bool, bool, Option<Instant>)> = Mutex::new((false, false, None));

fn set_alpha(image: usize, ped: [u64; 2], alpha: u32) {
    if is_bound("SET_ENTITY_ALPHA") {
        call(image, "SET_ENTITY_ALPHA", &mut [ped[0], ped[1], u64::from(alpha), 0], 0);
    }
}

/// Space Stone: the player to where the crosshair meets the ground at their height (at most
/// 150 m away; looking up, 60 m ahead).
fn space_stone(image: usize) -> String {
    let (Some(me), Some(cam)) = (player_ped_ref(image), camera_pos(image)) else { return "space stone: no player yet".to_owned() };
    let Some(dir) = aim_dir(image, cam) else { return "space stone: no aim".to_owned() };
    let Some(at) = entity_coords_native(image, me) else { return "space stone: no position".to_owned() };
    let d = if dir[2] < -0.02 { ((cam[2] - at[2]) / -dir[2]).clamp(2.0, 150.0) } else { 60.0 };
    let to = add(cam, scale(dir, d));
    crate::pedpool::teleport_entity(image, me, [to[0], to[1], at[2].max(to[2]) + 1.0]);
    format!("space stone: {d:.0} m")
}

/// Soul Stone: up to four people nearby join the player, armed, as bodyguards.
fn soul_stone(image: usize) -> String {
    let people = crate::fun::people(image, 40.0);
    let mut bound = 0;
    for g in people.into_iter().filter(|g| crate::extras::safe_to_kill(image, *g)).take(4) {
        let dead = is_bound("IS_ENTITY_DEAD") && call(image, "IS_ENTITY_DEAD", &mut [g[0], g[1]], 1).is_some_and(|r| r[0] & 0xFF != 0);
        if dead {
            continue;
        }
        crate::weapons::arm_ped(image, g);
        crate::pedpool::make_bodyguard(image, g);
        crate::extras::note_guard(g);
        bound += 1;
    }
    format!("soul stone: {bound} souls bound to you")
}

/// The Snap: half of the people within 60 m (not the player's side, nobody at the wheel)
/// fade to nothing over 2.5 s, then die, unseen.
fn snap(image: usize) -> String {
    let people: Vec<[u64; 2]> = crate::fun::people(image, 60.0).into_iter().filter(|g| crate::extras::safe_to_kill(image, *g)).collect();
    let chosen: Vec<[u64; 2]> = people.iter().copied().enumerate().filter(|(i, _)| i % 2 == 0).map(|(_, g)| g).collect();
    let n = chosen.len();
    *SNAPPED.lock().unwrap_or_else(|e| e.into_inner()) = Some((chosen, Instant::now()));
    format!("snap: {n} of {} gone", people.len())
}

fn snap_tick(image: usize) {
    let mut slot = SNAPPED.lock().unwrap_or_else(|e| e.into_inner());
    let Some((people, since)) = slot.as_ref() else { return };
    let t = since.elapsed().as_secs_f32() / SNAP_FADE.as_secs_f32();
    if t < 1.0 {
        let alpha = (255.0 * (1.0 - t)) as u32;
        for g in people {
            set_alpha(image, *g, alpha);
        }
        return;
    }
    for g in people {
        if entity_coords_native(image, *g).is_none() || !crate::extras::safe_to_kill(image, *g) {
            continue;
        }
        let alive = !(is_bound("IS_ENTITY_DEAD") && call(image, "IS_ENTITY_DEAD", &mut [g[0], g[1]], 1).is_some_and(|r| r[0] & 0xFF != 0));
        if alive && is_bound("SET_ENTITY_HEALTH") {
            call(image, "SET_ENTITY_HEALTH", &mut [g[0], g[1], 0, 0, 0, 0, 0], 0);
        }
        set_alpha(image, *g, 0);
    }
    *slot = None;
}

/// From the script thread: the gauntlet's buttons and switches.
pub(crate) fn gauntlet_tick(image: usize) {
    snap_tick(image);
    let (power, space, soul, mind, snap_now, reality, time) = {
        let mut m = menu::global();
        (
            m.take_action("gauntlet.power"),
            m.take_action("gauntlet.space"),
            m.take_action("gauntlet.soul"),
            m.take_action("gauntlet.mind"),
            m.take_action("gauntlet.snap"),
            m.toggle("gauntlet.reality"),
            m.toggle("gauntlet.time"),
        )
    };
    let said = if power {
        Some(format!("power stone: {}", crate::fun::shockwave(image, 40.0)))
    } else if space {
        Some(space_stone(image))
    } else if soul {
        Some(soul_stone(image))
    } else if mind {
        Some(format!("mind stone: {}", crate::fun::riot(image, 60.0)))
    } else if snap_now {
        Some(snap(image))
    } else {
        None
    };
    if let Some(line) = said {
        crate::scan::log(&format!("gauntlet: {line}"));
        notify(line);
    }
    let mut g = GAUNTLET.lock().unwrap_or_else(|e| e.into_inner());
    if reality != g.0 {
        g.0 = reality;
        if is_bound("SET_GRAVITY_LEVEL") {
            call(image, "SET_GRAVITY_LEVEL", &mut [if reality { 2 } else { 0 }], 0);
        }
        notify(if reality { "reality stone: gravity is a suggestion" } else { "reality stone: back to normal" }.to_owned());
    }
    // While Reality is on, the people around drift up, once a second.
    if reality && g.2.is_none_or(|t| t.elapsed() > Duration::from_secs(1)) {
        g.2 = Some(Instant::now());
        for p in crate::fun::people(image, 40.0).into_iter().take(12) {
            let_ragdoll(image, p);
            crate::pedpool::set_velocity(image, p, [0.0, 0.0, 2.0]);
        }
    }
    if time != g.1 {
        g.1 = time;
        crate::extras::ask_time_scale(if time { 0.3 } else { 1.0 });
        notify(if time { "time stone: time slows" } else { "time stone: time flows again" }.to_owned());
    }
}

// ---------------------------------------------------------------------------
// Supes: laser eyes, chain reaction, Hulk slam, human cannon
// ---------------------------------------------------------------------------

/// The five switches (laser eyes, chain reaction, Hulk slam, human cannon, car launcher),
/// read four times a second.
static SUPES_ON: [AtomicBool; 5] = [
    AtomicBool::new(false),
    AtomicBool::new(false),
    AtomicBool::new(false),
    AtomicBool::new(false),
    AtomicBool::new(false),
];

/// Heads waiting to set off their nearest neighbour (where the head was, when the next
/// goes), who the chain has taken so it never goes back, and when it last moved.
static CHAIN: Mutex<(Vec<([f32; 3], Instant)>, Vec<[u64; 2]>, Option<Instant>)> =
    Mutex::new((Vec::new(), Vec::new(), None));
/// How far a chain reaction jumps: 5 m.
const CHAIN_RADIUS: f32 = 5.0;
const CHAIN_DELAY: Duration = Duration::from_millis(500);
/// The most heads one chain takes.
const CHAIN_MOST: usize = 40;

/// A head popped (its last rounds in): with Chain reaction on, the nearest person goes next.
fn chain_note(ped: [u64; 2], head: [f32; 3]) {
    if !SUPES_ON[1].load(Ordering::Relaxed) {
        return;
    }
    let mut c = CHAIN.lock().unwrap_or_else(|e| e.into_inner());
    // A chain at rest for 10 s is over: the next pop starts a new one.
    if c.2.is_none_or(|t| t.elapsed() > Duration::from_secs(10)) {
        c.1.clear();
    }
    c.2 = Some(Instant::now());
    if !c.1.contains(&ped) {
        c.1.push(ped);
    }
    if c.1.len() < CHAIN_MOST {
        c.0.push((head, Instant::now() + CHAIN_DELAY));
    }
}

fn chain_tick(image: usize) {
    let due: Vec<[f32; 3]> = {
        let mut c = CHAIN.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        let due = c.0.iter().filter(|j| j.1 <= now).map(|j| j.0).collect();
        c.0.retain(|j| j.1 > now);
        due
    };
    if due.is_empty() {
        return;
    }
    let Some(me) = player_ped_ref(image) else { return };
    for at in due {
        let taken = CHAIN.lock().unwrap_or_else(|e| e.into_inner()).1.clone();
        let mut near: Vec<([u64; 2], [f32; 3], f32)> = crate::pedpool::nearby_peds(image, 80.0, 48)
            .into_iter()
            .filter_map(|p| crate::pedpool::guid_of(image, p))
            .filter(|g| *g != me && !crate::extras::is_ally(*g) && !taken.contains(g))
            .filter_map(|g| {
                let c = entity_coords_native(image, g)?;
                let d = len(sub(c, at));
                (d <= CHAIN_RADIUS).then_some((g, c, d))
            })
            .collect();
        near.sort_by(|a, b| a.2.total_cmp(&b.2));
        for (g, c, _) in near {
            let (dx, dy) = (c[0] - at[0], c[1] - at[1]);
            let l = (dx * dx + dy * dy).sqrt().max(0.01);
            if pop_head(image, g, [dx / l, dy / l, 0.0]) {
                CHAIN.lock().unwrap_or_else(|e| e.into_inner()).1.push(g);
                break;
            }
        }
    }
}

/// Laser eyes: while H is held, the head nearest the crosshair (any distance to 80 m) pops,
/// and a person more than 4 m away catches fire. Two harmless rounds from the player's eyes
/// draw the beam.
fn laser_tick(image: usize, listen: bool) {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    if !(listen && key_down(0x48)) {
        return;
    }
    {
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        if last.is_some_and(|t| t.elapsed() < Duration::from_millis(120)) {
            return;
        }
        *last = Some(Instant::now());
    }
    let Some(me) = player_ped_ref(image) else { return };
    let Some(mine) = entity_coords_native(image, me) else { return };
    let Some(cam) = camera_pos(image) else { return };
    let Some(dir) = aim_dir(image, cam) else { return };
    let Some(target) = head_under_crosshair(image, cam, dir, 0.6) else {
        return;
    };
    let Some(center) = entity_coords_native(image, target) else { return };
    if !pop_head(image, target, dir) {
        return;
    }
    let head = head_of(image, target, center);
    let eyes = add([mine[0], mine[1], mine[2] + 0.65], scale(dir, 0.6));
    if is_bound("SHOOT_SINGLE_BULLET_BETWEEN_COORDS") {
        let gun = pop_shotgun(image);
        for _ in 0..2 {
            let mut args = [
                crate::scriptvm::pack_xy(eyes[0], eyes[1]),
                u64::from(eyes[2].to_bits()),
                crate::scriptvm::pack_xy(head[0], head[1]),
                u64::from(head[2].to_bits()),
                0,
                1,
                u64::from(gun),
                me[0],
                me[1],
                0,
                u64::from((-1.0f32).to_bits()),
                1,
            ];
            call(image, "SHOOT_SINGLE_BULLET_BETWEEN_COORDS", &mut args, 0);
        }
    }
    if len(sub(center, mine)) > 4.0 && is_bound("START_ENTITY_FIRE") {
        call(
            image,
            "START_ENTITY_FIRE",
            &mut [target[0], target[1], u64::from(1.0f32.to_bits()), 0, 0],
            0,
        );
    }
}

/// Hulk slam: since when the player has been off the ground, the highest point reached,
/// whether the player was made invincible for the landing, and when they landed.
#[derive(Default)]
struct Slam {
    since: Option<Instant>,
    top: f32,
    invincible: bool,
    landed: Option<Instant>,
}

static SLAM: Mutex<Option<Slam>> = Mutex::new(None);

fn set_invincible(image: usize, ped: [u64; 2], on: bool) {
    if is_bound("SET_ENTITY_INVINCIBLE") {
        call(image, "SET_ENTITY_INVINCIBLE", &mut [ped[0], ped[1], u64::from(on)], 0);
    }
}

/// While Hulk slam is on: the player is invincible from leaving the ground until just after
/// landing (no fall damage), and the landing throws people and cars, harder and further the
/// higher the fall. Not from a car.
fn slam_tick(image: usize, on: bool) {
    let mut slot = SLAM.lock().unwrap_or_else(|e| e.into_inner());
    let s = slot.get_or_insert_with(Slam::default);
    let Some(me) = player_ped_ref(image) else { return };
    // Invincibility given back (as timed God mode has it) after landing, or when switched off.
    if s.invincible && (!on || s.landed.is_some_and(|t| t.elapsed() > Duration::from_millis(800))) {
        set_invincible(image, me, crate::extras::god_applied());
        s.invincible = false;
        s.landed = None;
    }
    if !on || crate::pedpool::player_vehicle_guid(image).is_some() {
        s.since = None;
        return;
    }
    let Some(pos) = entity_coords_native(image, me) else { return };
    let flag = |name: &str| {
        is_bound(name)
            && call(image, name, &mut [me[0], me[1]], 1).is_some_and(|r| r[0] & 0xFF != 0)
    };
    let in_air = flag("IS_ENTITY_IN_AIR") || flag("IS_PED_JUMPING");
    if in_air {
        if s.since.is_none() {
            s.since = Some(Instant::now());
            s.top = pos[2];
        }
        s.top = s.top.max(pos[2]);
        if !s.invincible {
            set_invincible(image, me, true);
            s.invincible = true;
        }
        s.landed = None;
        return;
    }
    let Some(since) = s.since.take() else { return };
    s.landed = Some(Instant::now());
    if since.elapsed() < Duration::from_millis(250) {
        return;
    }
    let fell = (s.top - pos[2]).clamp(0.0, 30.0);
    drop(slot);
    slam(image, me, pos, fell);
}

fn slam(image: usize, me: [u64; 2], at: [f32; 3], fell: f32) {
    let radius = (8.0 + fell * 1.5).min(50.0);
    let push = (12.0 + fell * 1.5).min(55.0);
    let away = |c: [f32; 3]| {
        let (dx, dy) = (c[0] - at[0], c[1] - at[1]);
        let d = (dx * dx + dy * dy).sqrt().max(0.5);
        // Strongest at the middle, still a shove at the edge.
        let k = push * (1.0 - (d / radius).min(1.0) * 0.6);
        [dx / d * k, dy / d * k, k * 0.5]
    };
    let mut people = 0;
    for p in crate::pedpool::nearby_peds(image, radius, 32) {
        let Some(g) = crate::pedpool::guid_of(image, p) else { continue };
        if g == me || crate::extras::is_ally(g) || !crate::extras::safe_to_kill(image, g) {
            continue;
        }
        let Some(c) = entity_coords_native(image, g) else { continue };
        let_ragdoll(image, g);
        crate::pedpool::set_velocity(image, g, away(c));
        people += 1;
    }
    let mine = crate::pedpool::player_vehicle_guid(image);
    let mut cars = 0;
    for (car, c) in crate::pedpool::nearby_vehicle_targets(image, radius, 24) {
        if Some(car) == mine {
            continue;
        }
        crate::pedpool::set_velocity(image, car, scale(away(c), 0.8));
        cars += 1;
    }
    crate::scan::log(&format!(
        "hulk slam: fell {fell:.1} m, {people} people and {cars} cars within {radius:.0} m"
    ));
    if fell >= 3.0 {
        notify(format!("HULK SLAM: {people} people, {cars} cars"));
    }
}

/// Human cannon shots in flight: pushed again for a moment, as a move and a push in the
/// same frame can lose the push.
static CANNON: Mutex<Vec<([u64; 2], [f32; 3], Instant)>> = Mutex::new(Vec::new());

/// Human cannon: U fires the nearest person within 10 m (alive or dead) where the player
/// aims, at 45 m/s.
fn cannon_tick(image: usize, listen: bool) {
    static WAS: AtomicBool = AtomicBool::new(false);
    {
        let mut flying = CANNON.lock().unwrap_or_else(|e| e.into_inner());
        flying.retain(|f| f.2.elapsed() < Duration::from_millis(200));
        for (g, v, _) in flying.iter() {
            crate::pedpool::set_velocity(image, *g, *v);
        }
    }
    let key = listen && key_down(0x55);
    let pressed = key && !WAS.swap(key, Ordering::Relaxed);
    if !key {
        WAS.store(false, Ordering::Relaxed);
    }
    if !pressed {
        return;
    }
    let Some(me) = player_ped_ref(image) else { return };
    let Some(mine) = entity_coords_native(image, me) else { return };
    let Some(cam) = camera_pos(image) else { return };
    let Some(dir) = aim_dir(image, cam) else { return };
    let ammo = crate::pedpool::nearby_peds(image, 10.0, 8)
        .into_iter()
        .filter_map(|p| crate::pedpool::guid_of(image, p))
        .find(|g| *g != me && !crate::extras::is_ally(*g) && crate::extras::safe_to_kill(image, *g));
    let Some(g) = ammo else {
        notify("human cannon: nobody within 10 m".to_owned());
        return;
    };
    let start = [
        mine[0] + dir[0] * 1.5,
        mine[1] + dir[1] * 1.5,
        mine[2] + 0.8 + dir[2] * 1.5,
    ];
    crate::pedpool::teleport_entity(image, g, start);
    let_ragdoll(image, g);
    let v = add(scale(dir, 45.0), [0.0, 0.0, 2.0]);
    crate::pedpool::set_velocity(image, g, v);
    CANNON
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push((g, v, Instant::now()));
    notify("human cannon: fire!".to_owned());
}

/// Every script frame (from `extras::script_thread_tick`): the four Supes switches.
pub(crate) fn supes_tick(image: usize) {
    static READ: Mutex<Option<Instant>> = Mutex::new(None);
    {
        let mut read = READ.lock().unwrap_or_else(|e| e.into_inner());
        if read.is_none_or(|t| t.elapsed() > Duration::from_millis(250)) {
            *read = Some(Instant::now());
            for (i, id) in [
                "supes.laser",
                "supes.chain",
                "supes.slam",
                "supes.cannon",
                "supes.carlauncher",
            ]
            .iter()
                .enumerate()
            {
                SUPES_ON[i].store(menu::toggle(id), Ordering::Relaxed);
            }
        }
    }
    let on = |i: usize| SUPES_ON[i].load(Ordering::Relaxed);
    let listen = crate::pedpool::ours_in_front() && !menu::visible();
    if on(0) {
        laser_tick(image, listen);
    }
    chain_tick(image);
    slam_tick(image, on(2));
    if on(3) || on(4) {
        cannon_tick(image, listen && on(3));
    }
    if on(4) {
        car_launcher_tick(image, listen);
    }
}

/// Car launcher gun: each shot of the player's (at most every 0.4 s) fires the nearest empty
/// car within 40 m from 4 m in front of the player where they aim, at 60 m/s, made to blow up
/// on whatever it hits. Cars with anyone inside are left alone.
fn car_launcher_tick(image: usize, listen: bool) {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    let Some(me) = player_ped_ref(image) else { return };
    let fired = listen
        && is_bound("IS_PED_SHOOTING")
        && call(image, "IS_PED_SHOOTING", &mut [me[0], me[1]], 1).is_some_and(|r| r[0] & 0xFF != 0);
    if !fired {
        return;
    }
    {
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        if last.is_some_and(|t| t.elapsed() < Duration::from_millis(400)) {
            return;
        }
        *last = Some(Instant::now());
    }
    let Some(mine) = entity_coords_native(image, me) else { return };
    let Some(cam) = camera_pos(image) else { return };
    let Some(dir) = aim_dir(image, cam) else { return };
    let own = crate::pedpool::player_vehicle_guid(image);
    let launched: Vec<[u64; 2]> = CANNON
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .map(|f| f.0)
        .collect();
    let car = crate::pedpool::nearby_vehicle_targets(image, 40.0, 24)
        .into_iter()
        .map(|c| c.0)
        .find(|c| {
            Some(*c) != own
                && !launched.contains(c)
                && (-1..=2).all(|seat| crate::pedpool::is_vehicle_seat_free(image, *c, seat))
        });
    let Some(car) = car else {
        notify("car launcher: no empty car within 40 m".to_owned());
        return;
    };
    let start = [
        mine[0] + dir[0] * 4.0,
        mine[1] + dir[1] * 4.0,
        mine[2] + 1.2 + dir[2] * 4.0,
    ];
    crate::pedpool::teleport_entity(image, car, start);
    guarded(image, "SET_ALLOW_VEHICLE_EXPLODES_ON_CONTACT", &mut [car[0], car[1], 1]);
    let v = add(scale(dir, 60.0), [0.0, 0.0, 1.5]);
    crate::pedpool::set_velocity(image, car, v);
    CANNON
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push((car, v, Instant::now()));
}

// ---------------------------------------------------------------------------
// The world: sea, wind direction, bullet hits, far lights, day length
// ---------------------------------------------------------------------------

const SEA: &[&str] = &["Game's", "Glass calm", "Choppy", "Stormy", "Tsunami"];
const WIND_DIR: &[&str] = &["Game's", "North", "East", "South", "West", "Spinning"];
const IMPACTS: &[&str] = &["Normal", "Big", "Huge", "Massive"];
const DAY_LENGTH: &[&str] = &["Game's", "Real time", "Slow (x4)", "Fast (x10)"];

/// What was last applied (sea, wind direction, bullet hits, far lights, day length), the
/// game's own minute length, and the spinning wind's angle.
#[derive(Default)]
struct WorldSet {
    sea: Option<&'static str>,
    dir: Option<&'static str>,
    impacts: Option<&'static str>,
    dark: bool,
    day: Option<&'static str>,
    game_minute: Option<u32>,
    spin: f32,
}

static WORLD_SET: Mutex<Option<WorldSet>> = Mutex::new(None);

fn float_arg(v: f32) -> u64 {
    u64::from(v.to_bits())
}

/// Four times a second on the script thread: each world choice applied when it changes
/// (left alone until first changed), the spinning wind turned.
pub(crate) fn world_tick(image: usize) {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    {
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        if last.is_some_and(|t| t.elapsed() < Duration::from_millis(250)) {
            return;
        }
        *last = Some(Instant::now());
    }
    let (sea, dir, impacts, dark, day) = {
        let m = menu::global();
        (
            m.choice("world.sea"),
            m.choice("world.winddir"),
            m.choice("world.impacts"),
            m.toggle("world.farlights"),
            m.choice("world.daylength"),
        )
    };
    let mut slot = WORLD_SET.lock().unwrap_or_else(|e| e.into_inner());
    let w = slot.get_or_insert_with(WorldSet::default);

    if sea != w.sea && (w.sea.is_some() || sea != Some("Game's")) {
        let (strength, height) = match sea {
            Some("Glass calm") => (1.0, 0.0),
            Some("Choppy") => (1.0, 2.0),
            Some("Stormy") => (1.0, 4.0),
            Some("Tsunami") => (1.0, 10.0),
            _ => (0.0, 1.0),
        };
        guarded(image, "WATER_OVERRIDE_SET_STRENGTH", &mut [float_arg(strength)]);
        guarded(image, "SET_CALMED_WAVE_HEIGHT_SCALER", &mut [float_arg(height)]);
        log_and_say(&format!("sea: {}", sea.unwrap_or("Game's")));
    }
    w.sea = sea;

    let spinning = dir == Some("Spinning");
    if spinning || (dir != w.dir && dir != Some("Game's")) {
        let angle = match dir {
            Some("North") => 0.0,
            Some("East") => std::f32::consts::FRAC_PI_2,
            Some("South") => std::f32::consts::PI,
            Some("West") => 3.0 * std::f32::consts::FRAC_PI_2,
            _ => {
                // All the way round in 20 s, a quarter second at a time.
                w.spin = (w.spin + std::f32::consts::TAU / 80.0) % std::f32::consts::TAU;
                w.spin
            }
        };
        guarded(image, "SET_WIND_DIRECTION", &mut [float_arg(angle)]);
        if dir != w.dir {
            log_and_say(&format!("wind direction: {}", dir.unwrap_or("Game's")));
        }
    }
    w.dir = dir;

    if impacts != w.impacts && (w.impacts.is_some() || impacts != Some("Normal")) {
        let size: f32 = match impacts {
            Some("Big") => 3.0,
            Some("Huge") => 6.0,
            Some("Massive") => 12.0,
            _ => 1.0,
        };
        guarded(image, "SET_PARTICLE_FX_BULLET_IMPACT_SCALE", &mut [float_arg(size)]);
        log_and_say(&format!("bullet hits: {}", impacts.unwrap_or("Normal")));
    }
    w.impacts = impacts;

    if dark != w.dark {
        guarded(image, "_DISABLE_FAR_ARTIFICIAL_LIGHTS", &mut [u64::from(dark)]);
        log_and_say(if dark {
            "distant city lights: off"
        } else {
            "distant city lights: on"
        });
    }
    w.dark = dark;

    if day != w.day && (w.day.is_some() || day != Some("Game's")) {
        if w.game_minute.is_none() && is_bound("GET_MILLISECONDS_PER_GAME_MINUTE") {
            w.game_minute = crate::natives::call_guarded(
                image,
                "GET_MILLISECONDS_PER_GAME_MINUTE",
                &mut [],
                1,
            )
            .ok()
            .flatten()
            .map(|r| r[0] as u32)
            .filter(|ms| (100..=600_000).contains(ms));
        }
        let normal = w.game_minute.unwrap_or(2000);
        let ms = match day {
            Some("Real time") => 60_000,
            Some("Slow (x4)") => normal * 4,
            Some("Fast (x10)") => (normal / 10).max(100),
            _ => normal,
        };
        guarded(image, "_SET_MILLISECONDS_PER_GAME_MINUTE", &mut [u64::from(ms)]);
        log_and_say(&format!(
            "day length: {} ({ms} ms a game minute, the game's is {normal})",
            day.unwrap_or("Game's")
        ));
    }
    w.day = day;
}

// ---------------------------------------------------------------------------
// Skydive
// ---------------------------------------------------------------------------

const SKY_HEIGHTS: &[&str] = &[
    "500 m", "1,000 m", "2,500 m", "5,000 m", "10,000 m", "20,000 m", "50,000 m",
];

fn sky_height(label: Option<&str>) -> f32 {
    label
        .and_then(|l| l.trim_end_matches(" m").replace(',', "").parse::<f32>().ok())
        .unwrap_or(1000.0)
}

/// A skydive under way: where it should start, since when, whether the player has left
/// the ground and when they landed, the highest point read back, when the height was last
/// said, and whether the player was made invincible for it.
struct Dive {
    target: f32,
    started: Instant,
    airborne: bool,
    landed: Option<Instant>,
    highest: f32,
    said: Option<Instant>,
    lifting: bool,
}

static DIVE: Mutex<Option<Dive>> = Mutex::new(None);

/// Every script frame: Skydive's Go row puts the player the chosen height above where they
/// stand, falling, unhurt until just after landing. With Sky limit off, a teleport that the
/// game holds lower than asked is finished by flying the player straight up to the height.
/// The height is said every 5 s on the way down, and the highest reached is logged.
pub(crate) fn skydive_tick(image: usize) {
    let (go, height, no_limit) = {
        let mut m = menu::global();
        (
            m.take_action("skydive.go"),
            m.choice("skydive.height"),
            m.toggle("skydive.nolimit"),
        )
    };
    let Some(me) = player_ped_ref(image) else { return };
    let mut slot = DIVE.lock().unwrap_or_else(|e| e.into_inner());
    if go {
        if crate::pedpool::player_vehicle_guid(image).is_some() {
            notify("skydive: get out of the car first".to_owned());
            return;
        }
        let Some(here) = entity_coords_native(image, me) else { return };
        let target = here[2] + sky_height(height);
        set_invincible(image, me, true);
        crate::pedpool::teleport_player(image, [here[0], here[1], target]);
        crate::scan::log(&format!("skydive: up to {target:.0} m (from {:.0} m)", here[2]));
        notify(format!("skydive: going up {}", height.unwrap_or("1,000 m")));
        *slot = Some(Dive {
            target,
            started: Instant::now(),
            airborne: false,
            landed: None,
            highest: here[2],
            said: None,
            lifting: false,
        });
        return;
    }
    let Some(d) = slot.as_mut() else { return };
    let Some(pos) = entity_coords_native(image, me) else { return };
    d.highest = d.highest.max(pos[2]);
    let in_air = is_bound("IS_ENTITY_IN_AIR")
        && call(image, "IS_ENTITY_IN_AIR", &mut [me[0], me[1]], 1).is_some_and(|r| r[0] & 0xFF != 0);
    let age = d.started.elapsed();
    // Sky limit off: once the teleport has had its 4 s, if the player never came near the
    // height asked, they is flown up at 150 m/s until there (at most a minute).
    if no_limit && age > Duration::from_secs(4) && age < Duration::from_secs(64) {
        // Only when the player never got near the height (not on the way down from it).
        if pos[2] < d.target - 20.0 && (d.lifting || d.highest < d.target - 20.0) {
            if !d.lifting {
                d.lifting = true;
                crate::scan::log(&format!(
                    "skydive: held at {:.0} m, {:.0} m short; flying the rest",
                    pos[2],
                    d.target - pos[2]
                ));
            }
            let speed = (d.target - pos[2]).min(150.0).max(20.0);
            crate::pedpool::set_velocity(image, me, [0.0, 0.0, speed]);
            return;
        }
        if d.lifting {
            d.lifting = false;
            crate::pedpool::set_velocity(image, me, [0.0, 0.0, 0.0]);
            crate::scan::log(&format!("skydive: flown up to {:.0} m", pos[2]));
        }
    }
    if in_air {
        if !d.airborne && is_bound("TASK_SKY_DIVE") {
            let _ = crate::natives::call_guarded(image, "TASK_SKY_DIVE", &mut [me[0], me[1], 1], 0);
        }
        d.airborne = true;
        d.landed = None;
        if d.said.is_none_or(|t| t.elapsed() > Duration::from_secs(5)) {
            d.said = Some(Instant::now());
            notify(format!("skydive: {:.0} m", pos[2]));
        }
        return;
    }
    // On the ground: before the jump (the teleport still loading, up to 20 s), or landed.
    if !d.airborne && age < Duration::from_secs(20) {
        return;
    }
    let landed = *d.landed.get_or_insert_with(Instant::now);
    if landed.elapsed() > Duration::from_secs(1) {
        set_invincible(image, me, crate::extras::god_applied());
        crate::scan::log(&format!(
            "skydive: landed; highest {:.0} m of {:.0} m asked",
            d.highest, d.target
        ));
        notify(format!("skydive: landed (highest {:.0} m)", d.highest));
        *slot = None;
    }
}

// ---------------------------------------------------------------------------
// Sky jet
// ---------------------------------------------------------------------------

/// The Jet 2's model key (data/vehicles.txt).
const SKY_JET_KEY: u64 = 0xC4B9_3568_5524_5200;

/// The sky jet: being made (the last vehicle spawn seen before it, the height it goes to),
/// or made (where it hangs, whether it is still frozen), and whether the player was made
/// invincible for it and when they were last seen on the ground below.
enum SkyJet {
    Making { before: Option<[u64; 2]>, height: f32, since: Instant },
    Made { jet: [u64; 2], at: [f32; 3], frozen: bool, grounded: Option<Instant> },
}

static SKY_JET: Mutex<Option<SkyJet>> = Mutex::new(None);

/// The plane saved by "Save this plane" (`sky-plane.txt` in the menu's folder).
fn sky_plane_path() -> std::path::PathBuf {
    menu::root_dir().join("sky-plane.txt")
}

/// The sky jet's model: the saved plane if there is one, else the Jet 2.
fn sky_jet_key() -> u64 {
    std::fs::read_to_string(sky_plane_path())
        .ok()
        .and_then(|s| {
            let word = s.split_whitespace().next()?.trim_start_matches("0x").trim_start_matches("0X").to_owned();
            u64::from_str_radix(&word, 16).ok()
        })
        .filter(|k| *k != 0)
        .unwrap_or(SKY_JET_KEY)
}

/// A vehicle model's name from the spawner's list, or its key.
fn plane_name(key: u64) -> String {
    crate::vehicles::key(key).map_or_else(|| format!("{key:#018X}"), |(_, v)| v.name.to_owned())
}

/// Saves the plane the player is in or standing in/next to (the nearest plane within
/// 150 m, else the nearest vehicle of any kind) as the sky jet's model. Every vehicle and
/// prop model around is written to the log, so a plane that is part of the map (not a
/// vehicle) can be told apart.
fn save_sky_plane(image: usize) -> String {
    let near = crate::pedpool::nearby_vehicle_models(image, 150.0);
    for (d, key) in &near {
        let class = crate::vehicles::key(*key).map_or("?", |(c, _)| c.name);
        crate::scan::log(&format!(
            "sky jet: nearby vehicle {} ({class}) {key:#018X} at {d:.0} m",
            plane_name(*key)
        ));
    }
    crate::scan::log(&format!("sky jet: props around: {}", crate::pedpool::prop_model_list(image)));
    let pick = near
        .iter()
        .find(|(_, k)| crate::vehicles::key(*k).is_some_and(|(c, _)| c.name == "Planes"))
        .or_else(|| near.first());
    let Some((d, key)) = pick else {
        return "no vehicle within 150 m: this plane may be part of the map".to_owned();
    };
    if std::fs::write(sky_plane_path(), format!("{key:#018X} {}\n", plane_name(*key))).is_err() {
        return "could not write the save file".to_owned();
    }
    format!("saved {} ({d:.0} m away) as the sky jet", plane_name(*key))
}

fn freeze(image: usize, e: [u64; 2], on: bool) {
    if is_bound("FREEZE_ENTITY_POSITION") {
        let _ = crate::natives::call_guarded(image, "FREEZE_ENTITY_POSITION", &mut [e[0], e[1], u64::from(on)], 0);
    }
}

/// Every script frame: the Sky jet rows. Spawn makes a Jet 2 (on the ground, as aircraft
/// must be), hangs it frozen and solid the Skydive height above the player, and puts the
/// player on top of it; Drop unfreezes it so it falls. The player can take no damage from
/// then until back on the ground below.
pub(crate) fn sky_jet_tick(image: usize) {
    let (spawn, unfreeze, height, save, reset) = {
        let mut m = menu::global();
        (
            m.take_action("skyjet.spawn"),
            m.take_action("skyjet.drop"),
            m.choice("skydive.height"),
            m.take_action("skyjet.save"),
            m.take_action("skyjet.reset"),
        )
    };
    if save {
        let line = save_sky_plane(image);
        crate::scan::log(&format!("sky jet: {line}"));
        notify(format!("sky jet: {line}"));
    }
    if reset {
        let _ = std::fs::remove_file(sky_plane_path());
        notify("sky jet: back to the Jet 2".to_owned());
    }
    let Some(me) = player_ped_ref(image) else { return };
    let mut slot = SKY_JET.lock().unwrap_or_else(|e| e.into_inner());
    if spawn {
        if matches!(*slot, Some(SkyJet::Making { .. })) {
            notify("sky jet: already on its way".to_owned());
            return;
        }
        if crate::scriptvm::spawn_busy() {
            notify("sky jet: the spawner is busy, try again in a moment".to_owned());
            return;
        }
        if crate::pedpool::player_vehicle_guid(image).is_some() {
            notify("sky jet: get out of the car first".to_owned());
            return;
        }
        // An earlier one is let go of (it stays where it is).
        let Some((ahead, heading)) = crate::pedpool::player_spawn_pose(image, 30.0) else { return };
        let before = crate::scriptvm::last_vehicle_spawn();
        let key = sky_jet_key();
        let msg = crate::scriptvm::start_spawn(
            image,
            crate::scriptvm::SpawnKind::Vehicle { auto_enter: false },
            format!("Sky jet ({})", plane_name(key)),
            key,
            ahead,
            heading,
        );
        crate::scan::log(&format!("sky jet: {msg}"));
        *slot = Some(SkyJet::Making { before, height: sky_height(height), since: Instant::now() });
        notify("sky jet: on its way up".to_owned());
        return;
    }
    match slot.as_mut() {
        None => {}
        Some(SkyJet::Making { before, height, since }) => {
            if crate::scriptvm::spawn_busy() {
                return;
            }
            let now = crate::scriptvm::last_vehicle_spawn();
            if now.is_none() || now == *before {
                if since.elapsed() > Duration::from_secs(20) {
                    notify("sky jet: the game would not make it".to_owned());
                    *slot = None;
                }
                return;
            }
            let jet = now.unwrap_or_default();
            let Some(here) = entity_coords_native(image, me) else { return };
            let at = [here[0], here[1], here[2] + *height];
            crate::pedpool::warp_entity_ref_no_offset(image, jet, at);
            crate::pedpool::set_velocity(image, jet, [0.0; 3]);
            freeze(image, jet, true);
            set_invincible(image, jet, true);
            set_invincible(image, me, true);
            // Onto its back, dropped from a few metres.
            crate::pedpool::teleport_player(image, [at[0], at[1], at[2] + 4.0]);
            // Solid, so the player lands on the jet (after no-clip they fell through).
            crate::pedpool::restore_player_collision(image);
            let _ = crate::natives::call_guarded(image, "SET_ENTITY_COLLISION", &mut [jet[0], jet[1], 1, 1, 0], 0);
            crate::scan::log(&format!("sky jet: hung frozen at {:.0} m", at[2]));
            notify(format!("sky jet: frozen at {:.0} m. Drop the jet unfreezes it", at[2]));
            *slot = Some(SkyJet::Made { jet, at, frozen: true, grounded: None });
        }
        Some(SkyJet::Made { jet, at, frozen, grounded }) => {
            let jet = *jet;
            if unfreeze && *frozen {
                freeze(image, jet, false);
                *frozen = false;
                crate::scan::log("sky jet: let go");
                notify("sky jet: dropping!".to_owned());
            }
            // Keep it hung while frozen (the game may nudge it).
            if *frozen && let Some(p) = entity_coords_native(image, jet) && len(sub(p, *at)) > 2.0 {
                crate::pedpool::warp_entity_ref_no_offset(image, jet, *at);
            }
            // Unhurt until on the ground well below the jet's height for 1.5 s.
            let low = entity_coords_native(image, me).is_some_and(|p| p[2] < at[2] - 100.0);
            let in_air = is_bound("IS_ENTITY_IN_AIR")
                && call(image, "IS_ENTITY_IN_AIR", &mut [me[0], me[1]], 1)
                    .is_some_and(|r| r[0] & 0xFF != 0);
            if low && !in_air {
                let since = *grounded.get_or_insert_with(Instant::now);
                if since.elapsed() > Duration::from_millis(1500) {
                    set_invincible(image, me, crate::extras::god_applied());
                    crate::scan::log("sky jet: player down safe");
                    *slot = None;
                }
            } else {
                *grounded = None;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Car crusher: two super cars, each with a driver, slam into whoever you shoot
// ---------------------------------------------------------------------------

/// The crusher's cars: being made one by one (car, its driver, car, its driver), or
/// parked and ready.
enum Crusher {
    Making {
        cars: Vec<[u64; 2]>,
        drivers: Vec<[u64; 2]>,
        /// The last vehicle and ped spawns seen before the one now on its way.
        before_car: Option<[u64; 2]>,
        before_ped: Option<[u64; 2]>,
        started: bool,
        since: Instant,
    },
    Ready { cars: [[u64; 2]; 2] },
}

static CRUSHER: Mutex<Option<Crusher>> = Mutex::new(None);
/// Cars being slammed: (car, velocity, until when it is pushed).
static SLAMS: Mutex<Vec<([u64; 2], [f32; 3], Instant)>> = Mutex::new(Vec::new());

/// Two different super cars from the spawner's list, picked by the clock.
fn crusher_models() -> [u64; 2] {
    let keys: Vec<u64> = crate::vehicles::class_named("Super")
        .map(|c| c.models.iter().filter_map(|m| m.key).collect())
        .unwrap_or_default();
    if keys.len() < 2 {
        return [0x9132_B1FA_6B15_6C7C, 0x53A3_F4AE_497E_0C3B];
    }
    let seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos() as usize);
    let a = seed % keys.len();
    let b = (a + 1 + (seed >> 8) % (keys.len() - 1)) % keys.len();
    [keys[a], keys[b]]
}

fn heading_deg(d: [f32; 2]) -> f32 {
    (-d[0]).atan2(d[1]).to_degrees()
}

/// Every script frame: "Spawn crusher cars" makes two super cars with a driver in each,
/// parked in front of the player; once they are ready, shooting a person (with "Crush who I
/// shoot" on) or pressing J while aiming at one puts the cars 14 m either side of them and
/// drives both into them at 35 m/s. The cars stay for the next one.
pub(crate) fn crusher_tick(image: usize) {
    use crate::natives::call;
    let (spawn, on) = {
        let mut m = menu::global();
        (m.take_action("crusher.spawn"), m.toggle("crusher.on"))
    };
    // Pushes still going.
    {
        let mut slams = SLAMS.lock().unwrap_or_else(|e| e.into_inner());
        slams.retain(|(car, v, until)| {
            crate::pedpool::set_velocity(image, *car, *v);
            Instant::now() < *until
        });
    }
    let mut slot = CRUSHER.lock().unwrap_or_else(|e| e.into_inner());
    if spawn {
        if matches!(*slot, Some(Crusher::Making { .. })) {
            notify("crusher: already being made".to_owned());
        } else if crate::scriptvm::spawn_busy() {
            notify("crusher: the spawner is busy, try again in a moment".to_owned());
        } else {
            *slot = Some(Crusher::Making {
                cars: Vec::new(),
                drivers: Vec::new(),
                before_car: None,
                before_ped: None,
                started: false,
                since: Instant::now(),
            });
            notify("crusher: making two super cars with drivers".to_owned());
        }
    }
    match slot.as_mut() {
        None => {}
        Some(Crusher::Making { cars, drivers, before_car, before_ped, started, since }) => {
            if since.elapsed() > Duration::from_secs(60) {
                notify("crusher: the game would not make the cars".to_owned());
                *slot = None;
                return;
            }
            if crate::scriptvm::spawn_busy() {
                return;
            }
            let want_car = cars.len() == drivers.len();
            if *started {
                // Waiting for the one on its way.
                if want_car {
                    let now = crate::scriptvm::last_vehicle_spawn();
                    if now.is_none() || now == *before_car {
                        return;
                    }
                    cars.push(now.unwrap_or_default());
                } else {
                    let now = crate::scriptvm::last_ped_spawn();
                    if now.is_none() || now == *before_ped {
                        return;
                    }
                    let driver = now.unwrap_or_default();
                    let car = cars[cars.len() - 1];
                    crate::pedpool::seat_ped_in(image, driver, car, -1);
                    // Sits still at the wheel: no fleeing off when the shooting starts.
                    if is_bound("SET_BLOCKING_OF_NON_TEMPORARY_EVENTS") {
                        call(image, "SET_BLOCKING_OF_NON_TEMPORARY_EVENTS", &mut [driver[0], driver[1], 1], 0);
                    }
                    drivers.push(driver);
                }
                *started = false;
                if cars.len() == 2 && drivers.len() == 2 {
                    let ready = [cars[0], cars[1]];
                    crate::scan::log("crusher: both cars ready");
                    notify("crusher: ready. Shoot someone (or aim and press J)".to_owned());
                    *slot = Some(Crusher::Ready { cars: ready });
                }
                return;
            }
            let want_car = cars.len() == drivers.len();
            let Some((at, heading)) =
                crate::pedpool::player_spawn_pose(image, if cars.is_empty() { 8.0 } else { 14.0 })
            else {
                return;
            };
            let line = if want_car {
                *before_car = crate::scriptvm::last_vehicle_spawn();
                let key = crusher_models()[cars.len() % 2];
                crate::scriptvm::start_spawn(
                    image,
                    crate::scriptvm::SpawnKind::Vehicle { auto_enter: false },
                    "Crusher car".to_owned(),
                    key,
                    at,
                    heading,
                )
            } else {
                *before_ped = crate::scriptvm::last_ped_spawn();
                let named = crate::ped_models::NAMED;
                let pick = &named[(since.elapsed().as_nanos() as usize).wrapping_mul(2_654_435_761) % named.len()];
                crate::scriptvm::start_spawn(
                    image,
                    crate::scriptvm::SpawnKind::Ped,
                    format!("crusher driver {}", pick.label),
                    pick.key,
                    at,
                    heading,
                )
            };
            crate::scan::log(&format!("crusher: {line}"));
            *started = true;
        }
        Some(Crusher::Ready { cars }) => {
            let cars = *cars;
            if cars.iter().any(|c| entity_coords_native(image, *c).is_none()) {
                notify("crusher: a car is gone, spawn them again".to_owned());
                *slot = None;
                return;
            }
            let Some(me) = player_ped_ref(image) else { return };
            let shot = on
                && is_bound("IS_PED_SHOOTING")
                && call(image, "IS_PED_SHOOTING", &mut [me[0], me[1]], 1).is_some_and(|r| r[0] & 0xFF != 0);
            let pressed = {
                static WAS: AtomicBool = AtomicBool::new(false);
                let down = key_down(0x4A);
                !WAS.swap(down, Ordering::Relaxed) && down
            };
            if !(shot || pressed) {
                return;
            }
            static LAST: Mutex<Option<Instant>> = Mutex::new(None);
            {
                let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
                if last.is_some_and(|t| t.elapsed() < Duration::from_millis(1500)) {
                    return;
                }
                *last = Some(Instant::now());
            }
            let Some(cam) = camera_pos(image) else { return };
            let Some(dir) = aim_dir(image, cam) else { return };
            let Some(target) = head_under_crosshair(image, cam, dir, 1.5) else {
                if pressed {
                    notify("crusher: aim at someone first".to_owned());
                }
                return;
            };
            let Some(t) = entity_coords_native(image, target) else { return };
            // Across the line of fire, so the cars meet in front of the player.
            let flat = (dir[0] * dir[0] + dir[1] * dir[1]).sqrt().max(0.01);
            let side = [-dir[1] / flat, dir[0] / flat];
            if is_bound("TASK_PAUSE") {
                call(image, "TASK_PAUSE", &mut [target[0], target[1], 3000], 0);
            }
            let mut slams = SLAMS.lock().unwrap_or_else(|e| e.into_inner());
            for (i, car) in cars.iter().enumerate() {
                let s = if i == 0 { 1.0 } else { -1.0 };
                let from = [t[0] + side[0] * 14.0 * s, t[1] + side[1] * 14.0 * s, t[2] + 0.2];
                let toward = [-side[0] * s, -side[1] * s];
                crate::pedpool::warp_entity_ref_no_offset(image, *car, from);
                if is_bound("SET_ENTITY_HEADING") {
                    call(image, "SET_ENTITY_HEADING", &mut [car[0], car[1], heading_deg(toward).to_bits() as u64], 0);
                }
                let v = [toward[0] * 35.0, toward[1] * 35.0, 0.0];
                crate::pedpool::set_velocity(image, *car, v);
                slams.push((*car, v, Instant::now() + Duration::from_millis(350)));
            }
            crate::scan::log("crusher: slam!");
        }
    }
}

// ---------------------------------------------------------------------------
// Freeze time: everyone and everything around stops, the player still moves
// ---------------------------------------------------------------------------

/// What Freeze time stopped: (reference, is a person).
static TIME_FROZEN: Mutex<Vec<([u64; 2], bool)>> = Mutex::new(Vec::new());
static CLOCK_PAUSED: AtomicBool = AtomicBool::new(false);

/// Twice a second: while "Freeze time" is on, the clock stops and every person (held in
/// place, standing still) and vehicle within 120 m is frozen where it is, except the player,
/// the player's vehicle and whoever rides in it; new ones are caught as the player moves.
/// Off lets them all go.
pub(crate) fn freeze_time_tick(image: usize) {
    // Guarded: a call that faults here ends the step, not the game.
    let call = |image: usize, name: &str, args: &mut [u64], ret: u32| {
        crate::natives::call_guarded(image, name, args, ret).ok().flatten()
    };
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    {
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        if last.is_some_and(|t| t.elapsed() < Duration::from_millis(500)) {
            return;
        }
        *last = Some(Instant::now());
    }
    let on = menu::toggle("freeze.time");
    let mut frozen = TIME_FROZEN.lock().unwrap_or_else(|e| e.into_inner());
    if !on {
        if CLOCK_PAUSED.swap(false, Ordering::AcqRel) {
            for (e, person) in frozen.drain(..) {
                freeze(image, e, false);
                if person && is_bound("CLEAR_PED_TASKS") {
                    call(image, "CLEAR_PED_TASKS", &mut [e[0], e[1], 1, 0], 0);
                }
            }
            crate::weather::freeze_clock(image, false);
            log_and_say("time: running again");
        }
        return;
    }
    if !CLOCK_PAUSED.swap(true, Ordering::AcqRel) {
        log_and_say("time: frozen");
    }
    // The clock: held by setting it back (PAUSE_CLOCK crashes this build).
    crate::weather::freeze_clock(image, true);
    let Some(me) = player_ped_ref(image) else { return };
    let mine = crate::pedpool::player_vehicle_guid(image);
    for ped in crate::pedpool::nearby_peds(image, 120.0, 48) {
        let Some(p) = crate::pedpool::guid_of(image, ped) else { continue };
        if p == me || frozen.iter().any(|f| f.0 == p) {
            continue;
        }
        if mine.is_some() && crate::pedpool::vehicle_ped_is_using(image, p) == mine {
            continue;
        }
        freeze(image, p, true);
        if is_bound("TASK_PAUSE") {
            call(image, "TASK_PAUSE", &mut [p[0], p[1], 0x7FFF_FFFF], 0);
        }
        frozen.push((p, true));
    }
    for (car, _) in crate::pedpool::nearby_vehicle_targets(image, 120.0, 32) {
        if frozen.iter().any(|f| f.0 == car) {
            continue;
        }
        freeze(image, car, true);
        frozen.push((car, false));
    }
    // Long walks leave a trail of frozen things behind: the oldest are let go past 400.
    while frozen.len() > 400 {
        let (e, person) = frozen.remove(0);
        freeze(image, e, false);
        if person && is_bound("CLEAR_PED_TASKS") {
            call(image, "CLEAR_PED_TASKS", &mut [e[0], e[1], 1, 0], 0);
        }
    }
}

// ---------------------------------------------------------------------------
// Floors: never fall through a building's or a plane's interior
// ---------------------------------------------------------------------------

/// Twice a second while no-clip is off and the player is on foot: collision kept on, the
/// game told to load collision around the player, and the interior they stand in (if any)
/// pinned in memory. In an interior whose floor has not loaded yet, a player in the air is
/// held still (for up to 3 s) until it has, so they land on it instead of falling through.
pub(crate) fn floor_tick(image: usize) {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    static HELD: Mutex<Option<Instant>> = Mutex::new(None);
    static PINNED: Mutex<Vec<u64>> = Mutex::new(Vec::new());
    static FLAGGED: AtomicBool = AtomicBool::new(false);
    // Interiors the player was once held in: never held again there, so a floor that
    // never reports ready cannot hold them over and over.
    static HELD_IN: Mutex<Vec<u64>> = Mutex::new(Vec::new());
    {
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        if last.is_some_and(|t| t.elapsed() < Duration::from_millis(500)) {
            return;
        }
        *last = Some(Instant::now());
    }
    let mut held = HELD.lock().unwrap_or_else(|e| e.into_inner());
    let Some(me) = player_ped_ref(image) else { return };
    let let_go = |held: &mut Option<Instant>| {
        if held.take().is_some() {
            freeze(image, me, false);
        }
    };
    if crate::pedpool::noclip_on() || crate::pedpool::player_vehicle_guid(image).is_some() {
        let_go(&mut held);
        return;
    }
    crate::pedpool::keep_solid(image, me);
    if !FLAGGED.swap(true, Ordering::Relaxed) && is_bound("SET_ENTITY_LOAD_COLLISION_FLAG") {
        call(image, "SET_ENTITY_LOAD_COLLISION_FLAG", &mut [me[0], me[1], 1], 0);
    }
    let Some(p) = entity_coords_native(image, me) else { return };
    let at = [crate::scriptvm::pack_xy(p[0], p[1]), u64::from(p[2].to_bits())];
    if is_bound("REQUEST_COLLISION_AT_COORD") {
        call(image, "REQUEST_COLLISION_AT_COORD", &mut at.clone(), 0);
    }
    let interior = if is_bound("GET_INTERIOR_AT_COORDS") {
        call(image, "GET_INTERIOR_AT_COORDS", &mut at.clone(), 1).map_or(0, |r| r[0] & 0xFFFF_FFFF)
    } else {
        0
    };
    if interior == 0 {
        let_go(&mut held);
        return;
    }
    {
        let mut pinned = PINNED.lock().unwrap_or_else(|e| e.into_inner());
        if !pinned.contains(&interior) && is_bound("PIN_INTERIOR_IN_MEMORY") {
            call(image, "PIN_INTERIOR_IN_MEMORY", &mut [interior], 0);
            pinned.push(interior);
            if pinned.len() > 16 {
                pinned.remove(0);
            }
            crate::scan::log(&format!("floors: interior {interior:#x} held in memory"));
        }
    }
    let ready = (!is_bound("IS_INTERIOR_READY")
        || call(image, "IS_INTERIOR_READY", &mut [interior], 1).is_some_and(|r| r[0] & 0xFF != 0))
        && (!is_bound("HAS_COLLISION_LOADED_AROUND_ENTITY")
            || call(image, "HAS_COLLISION_LOADED_AROUND_ENTITY", &mut [me[0], me[1]], 1)
                .is_some_and(|r| r[0] & 0xFF != 0));
    let in_air = is_bound("IS_ENTITY_IN_AIR")
        && call(image, "IS_ENTITY_IN_AIR", &mut [me[0], me[1]], 1).is_some_and(|r| r[0] & 0xFF != 0);
    match *held {
        Some(since) if ready || since.elapsed() > Duration::from_secs(3) => let_go(&mut held),
        None if !ready && in_air && !HELD_IN.lock().unwrap_or_else(|e| e.into_inner()).contains(&interior) => {
            HELD_IN.lock().unwrap_or_else(|e| e.into_inner()).push(interior);
            freeze(image, me, true);
            *held = Some(Instant::now());
            crate::scan::log("floors: holding you until the interior's floor loads");
        }
        _ => {}
    }
}
