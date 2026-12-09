//! Aimbot and ESP (Weapons page).
//!
//! * **Aimbot**: each shot of the player's also sends one rifle round into the head of the
//!   person nearest the crosshair, within the chosen reach and in plain sight. Never the
//!   player's bodyguards or anyone the game protects (`extras::safe_to_kill`).
//! * **ESP**: a box around every person within the chosen distance, through walls. The
//!   script thread works out where each box sits on screen ([`boxes`]); the overlay draws
//!   them (larp-gpu `modpanel::EspPanel`). People are looked up ten times a second, their
//!   places read every frame straight from memory (no game calls), so it costs next to
//!   nothing.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::menu;
use crate::natives::{call, is_bound};
use crate::pedpool::{camera_pos, entity_coords_native, player_ped_ref};

pub(crate) const AIM_CONE: &[&str] = &["Normal", "Tight", "Wide"];
pub(crate) const ESP_RANGE: &[&str] = &["100 m", "50 m", "200 m"];

/// The assault rifle the bodyguards carry: the aimbot's round.
const RIFLE: u32 = 0x298D_4E30;

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn len(a: [f32; 3]) -> f32 {
    dot(a, a).sqrt()
}

/// The switches, read four times a second: (aimbot, its reach as the tangent of the cone's
/// half angle, ESP, its distance).
struct Switches {
    aim: bool,
    cone: f32,
    esp: bool,
    range: f32,
    at: Option<Instant>,
}

static SWITCHES: Mutex<Switches> =
    Mutex::new(Switches { aim: false, cone: 0.1, esp: false, range: 100.0, at: None });

fn switches() -> (bool, f32, bool, f32) {
    let mut s = SWITCHES.lock().unwrap_or_else(|e| e.into_inner());
    if s.at.is_none_or(|t| t.elapsed() > Duration::from_millis(250)) {
        let m = menu::global();
        s.aim = m.toggle("aimbot.on");
        s.cone = match m.choice("aimbot.cone") {
            Some("Tight") => 0.05,
            Some("Wide") => 0.35,
            _ => 0.14,
        };
        s.esp = m.toggle("esp.on");
        s.range = match m.choice("esp.range") {
            Some("50 m") => 50.0,
            Some("200 m") => 200.0,
            _ => 100.0,
        };
        s.at = Some(Instant::now());
    }
    (s.aim, s.cone, s.esp, s.range)
}

/// Every script frame: the aimbot and the ESP boxes.
pub(crate) fn script_thread_tick(image: usize) {
    let (aim, cone, esp, range) = switches();
    if aim {
        aimbot(image, cone);
    }
    if esp {
        esp_tick(image, range);
    } else {
        let mut b = BOXES.lock().unwrap_or_else(|e| e.into_inner());
        if !b.is_empty() {
            b.clear();
        }
    }
}

fn yes(image: usize, name: &str, args: &mut [u64]) -> bool {
    is_bound(name) && call(image, name, args, 1).is_some_and(|r| r[0] & 0xFF != 0)
}

// ---------------------------------------------------------------------------
// Aimbot
// ---------------------------------------------------------------------------

/// On a shot of the player's (at most every 0.1 s): the living person nearest the crosshair
/// within the reach, 2 to 150 m away and in plain sight, takes a rifle round in the head.
fn aimbot(image: usize, cone: f32) {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    let Some(me) = player_ped_ref(image) else { return };
    if !yes(image, "IS_PED_SHOOTING", &mut [me[0], me[1]])
        || !is_bound("SHOOT_SINGLE_BULLET_BETWEEN_COORDS")
    {
        return;
    }
    {
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        if last.is_some_and(|t| t.elapsed() < Duration::from_millis(100)) {
            return;
        }
        *last = Some(Instant::now());
    }
    let Some(cam) = camera_pos(image) else { return };
    let Some(dir) = crate::gadgets::aim_dir(image, cam) else { return };
    let mut best: Option<([u64; 2], f32)> = None;
    for ped in crate::pedpool::nearby_peds(image, 150.0, 32) {
        let Some(guid) = crate::pedpool::guid_of(image, ped) else { continue };
        if guid == me || crate::extras::is_ally(guid) {
            continue;
        }
        let Some(center) = entity_coords_native(image, guid) else { continue };
        let v = sub([center[0], center[1], center[2] + 0.65], cam);
        let along = dot(v, dir);
        if along < 2.0 {
            continue;
        }
        let off = len(sub(v, [dir[0] * along, dir[1] * along, dir[2] * along])) / along;
        if off > cone || best.is_some_and(|b| off >= b.1) {
            continue;
        }
        if yes(image, "IS_ENTITY_DEAD", &mut [guid[0], guid[1]])
            || (is_bound("IS_PED_HUMAN") && !yes(image, "IS_PED_HUMAN", &mut [guid[0], guid[1]]))
        {
            continue;
        }
        best = Some((guid, off));
    }
    let Some((target, _)) = best else { return };
    // In plain sight only: not through walls.
    if is_bound("HAS_ENTITY_CLEAR_LOS_TO_ENTITY")
        && !yes(image, "HAS_ENTITY_CLEAR_LOS_TO_ENTITY", &mut [me[0], me[1], target[0], target[1], 17, 0])
    {
        return;
    }
    if !crate::extras::safe_to_kill(image, target) {
        return;
    }
    let Some(center) = entity_coords_native(image, target) else { return };
    let head = crate::gadgets::head_of(image, target, center);
    let to = sub(head, cam);
    let d = len(to).max(0.01);
    let from = [head[0] - to[0] / d * 0.4, head[1] - to[1] / d * 0.4, head[2] - to[2] / d * 0.4];
    let mut args = [
        crate::scriptvm::pack_xy(from[0], from[1]),
        u64::from(from[2].to_bits()),
        crate::scriptvm::pack_xy(head[0], head[1]),
        u64::from(head[2].to_bits()),
        60,
        1,
        u64::from(RIFLE),
        me[0],
        me[1],
        0,
        u64::from((-1.0f32).to_bits()),
        1,
    ];
    call(image, "SHOOT_SINGLE_BULLET_BETWEEN_COORDS", &mut args, 0);
}

// ---------------------------------------------------------------------------
// ESP
// ---------------------------------------------------------------------------

/// One box on screen. `top` and `bottom` are the head and feet in view units: x right and y
/// up from the screen's middle, where 1.0 is half the screen's height. The overlay scales
/// them to pixels.
#[derive(Clone, Copy, Debug)]
pub struct EspBox {
    pub top: [f32; 2],
    pub bottom: [f32; 2],
    /// 0 everyone else (white), 1 fighting the player (red), 2 on the player's side (green).
    pub color: u8,
}

static BOXES: Mutex<Vec<EspBox>> = Mutex::new(Vec::new());

/// The boxes to draw this frame (none while ESP is off).
pub fn boxes() -> Vec<EspBox> {
    BOXES.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Someone being boxed: their pool entry, their reference (made once, when first seen),
/// and colour (0 white, 1 red, 2 green; 255 dead, 254 not a person: an animal or bird).
#[derive(Clone, Copy)]
struct Person {
    entity: usize,
    guid: Option<[u64; 2]>,
    color: u8,
    /// When first seen: someone is only looked at (reference, person or animal) once they
    /// have existed a full second, never while the game is still making them.
    seen: Instant,
}

/// The people being boxed, and when they were last looked up and coloured; the camera's
/// field of view.
struct Tracked {
    people: Vec<Person>,
    found: Option<Instant>,
    coloured: Option<Instant>,
    fov: f32,
}

static TRACKED: Mutex<Tracked> =
    Mutex::new(Tracked { people: Vec::new(), found: None, coloured: None, fov: 50.0 });

fn esp_tick(image: usize, range: f32) {
    let mut t = TRACKED.lock().unwrap_or_else(|e| e.into_inner());
    let me = player_ped_ref(image);
    let mine = crate::pedpool::player_ped(image);
    // Only entries alive this frame are touched: a freed one is never read or asked about.
    let live: std::collections::HashSet<usize> =
        crate::pedpool::live_ped_entries(image).into_iter().collect();
    if t.found.is_none_or(|f| f.elapsed() > Duration::from_millis(100)) {
        let old = std::mem::take(&mut t.people);
        t.people = crate::pedpool::nearby_peds(image, range, 48)
            .into_iter()
            .filter(|e| Some(*e) != mine)
            .map(|e| {
                old.iter().copied().find(|o| o.entity == e).unwrap_or(Person {
                    entity: e,
                    guid: None,
                    color: 253,
                    seen: Instant::now(),
                })
            })
            .collect();
        t.found = Some(Instant::now());
    }
    if t.coloured.is_none_or(|c| c.elapsed() > Duration::from_millis(500)) {
        if is_bound("GET_GAMEPLAY_CAM_FOV")
            && let Some(r) = call(image, "GET_GAMEPLAY_CAM_FOV", &mut [0], 1)
        {
            let fov = f32::from_bits(r[0] as u32);
            if fov.is_finite() && (5.0..=130.0).contains(&fov) {
                t.fov = fov;
            }
        }
        for person in t.people.iter_mut() {
            if person.color == 254 || !live.contains(&person.entity) {
                continue;
            }
            if person.color == 253 {
                // A second old: its reference once, and animals and birds left out for good.
                if person.seen.elapsed() < Duration::from_secs(1) {
                    continue;
                }
                person.guid = crate::pedpool::guid_of(image, person.entity);
                let human = person.guid.is_some_and(|g| {
                    !is_bound("IS_PED_HUMAN") || yes(image, "IS_PED_HUMAN", &mut [g[0], g[1]])
                });
                if !human {
                    person.color = 254;
                    continue;
                }
            }
            let Some(guid) = person.guid else { continue };
            person.color = if yes(image, "IS_ENTITY_DEAD", &mut [guid[0], guid[1]]) {
                255
            } else if crate::extras::is_ally(guid) {
                2
            } else if me.is_some_and(|m| yes(image, "IS_PED_IN_COMBAT", &mut [guid[0], guid[1], m[0], m[1]])) {
                1
            } else {
                0
            };
        }
        t.coloured = Some(Instant::now());
    }
    let Some(cam) = camera_pos(image) else { return };
    let Some(fwd) = crate::gadgets::aim_dir(image, cam) else { return };
    let flat = (fwd[0] * fwd[0] + fwd[1] * fwd[1]).sqrt();
    if flat < 0.01 {
        return;
    }
    let right = [fwd[1] / flat, -fwd[0] / flat, 0.0];
    let up = [
        right[1] * fwd[2] - right[2] * fwd[1],
        right[2] * fwd[0] - right[0] * fwd[2],
        right[0] * fwd[1] - right[1] * fwd[0],
    ];
    let tan = (t.fov.to_radians() / 2.0).tan().max(0.01);
    let project = |p: [f32; 3]| -> Option<[f32; 2]> {
        let v = sub(p, cam);
        let z = dot(v, fwd);
        (z > 0.5).then(|| [dot(v, right) / z / tan, dot(v, up) / z / tan])
    };
    let mut out = Vec::with_capacity(t.people.len());
    for &Person { entity, color, .. } in &t.people {
        if color > 2 || !live.contains(&entity) {
            continue;
        }
        let Some(p) = crate::pedpool::entity_world_pos(image, entity) else { continue };
        if !p.iter().all(|c| c.is_finite()) {
            continue;
        }
        if let (Some(top), Some(bottom)) =
            (project([p[0], p[1], p[2] + 0.85]), project([p[0], p[1], p[2] - 1.0]))
        {
            out.push(EspBox { top, bottom, color });
        }
    }
    *BOXES.lock().unwrap_or_else(|e| e.into_inner()) = out;
}
