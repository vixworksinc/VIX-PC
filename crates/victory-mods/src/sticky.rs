//! Sticky grenades: a grenade the player throws sticks to the first person,
//! vehicle or surface it hits, the way sticky bombs do.
//!
//! Costs nothing while off. While on, one game call a tick asks whether a
//! projectile of the player's is in the air nearby; only then are the
//! objects around read (from memory) to find it. The player's own grenades
//! only: nobody else's throws are touched.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::menu::{self, Entry};
use crate::pedpool::{PoolKind, entity_position, guid_of, player_ped_ref, pool_positions_near};

/// How far around the player a thrown grenade is looked for, metres.
const REACH: f32 = 60.0;
/// A new object is the player's grenade when first seen this close to the player...
const THROWN_FROM: f32 = 6.0;
/// ...and moving at least this fast, metres a second.
const THROWN_SPEED: f32 = 4.0;
/// How close a grenade must be to a person's middle to stick to them, metres.
const PERSON_REACH: f32 = 1.3;
/// How close to a vehicle's middle, metres.
const VEHICLE_REACH: f32 = 3.0;
/// Followed at most this long (a frag's fuse is a few seconds).
const FOLLOW: Duration = Duration::from_secs(12);

const NEEDS: &[&str] = &[
    "IS_PROJECTILE_IN_AREA",
    "HAS_ENTITY_COLLIDED_WITH_ANYTHING",
    "ATTACH_ENTITY_TO_ENTITY",
    "FREEZE_ENTITY_POSITION",
    "GET_ENTITY_HEADING",
];

struct Flying {
    guid: [u64; 2],
    last: [f32; 3],
    since: Instant,
}

#[derive(Default)]
struct State {
    /// Object positions from the last look, for their speed.
    seen: HashMap<usize, ([f32; 3], Instant)>,
    /// The player's grenades in the air: pool entry -> state.
    flying: HashMap<usize, Flying>,
    /// Stuck already (not touched again).
    stuck: Vec<(usize, Instant)>,
    warned: bool,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

pub fn install(menu: &mut menu::Menu) {
    crate::more::add_rows(menu, "Weapons", Some(Entry::Toggle("tricks.bullettime")), &[Entry::Toggle("sticky.grenades")]);
}

pub(crate) fn label(name: &str) -> Option<&'static str> {
    (name == "sticky.grenades").then_some("Sticky grenades")
}

pub(crate) fn hint(entry: &Entry) -> Option<&'static str> {
    (*entry == Entry::Toggle("sticky.grenades"))
        .then_some("Your thrown grenades stick to the first person, vehicle or wall they hit")
}

fn call(image: usize, name: &str, args: &mut [u64], ret: u32) -> Option<[u64; 4]> {
    crate::natives::call(image, name, args, ret)
}

fn dist(a: [f32; 3], b: [f32; 3]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

/// Script thread, every tick.
pub fn script_thread_tick(image: usize) {
    let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let state = guard.get_or_insert_with(State::default);
    if image == 0 || !menu::toggle("sticky.grenades") {
        state.seen.clear();
        state.flying.clear();
        state.warned = false;
        return;
    }
    if let Some(gone) = NEEDS.iter().find(|n| !crate::natives::is_bound(n)) {
        if !state.warned {
            state.warned = true;
            let line = format!("Sticky grenades: {gone} did not match this game version, so it is off");
            crate::scan::log(&format!("sticky: {line}"));
            menu::set_readout("more.status", line);
        }
        return;
    }
    let Some(me) = player_ped_ref(image) else { return };
    let Some(at) = crate::pedpool::entity_coords_native(image, me) else { return };
    let now = Instant::now();
    state.stuck.retain(|(_, when)| now.duration_since(*when) < FOLLOW);

    // One call: is a projectile of the player's in the air around? (true: player's own only)
    if state.flying.is_empty() {
        let mut args = [
            crate::scriptvm::pack_xy(at[0] - REACH, at[1] - REACH),
            u64::from((at[2] - REACH).to_bits()),
            crate::scriptvm::pack_xy(at[0] + REACH, at[1] + REACH),
            u64::from((at[2] + REACH).to_bits()),
            1,
        ];
        let any = call(image, "IS_PROJECTILE_IN_AREA", &mut args, 1).is_some_and(|r| r[0] & 0xFF != 0);
        if !any {
            state.seen.clear();
            return;
        }
        // Find it: a fresh object close to the player and moving fast.
        let objects = pool_positions_near(image, PoolKind::Objects, at, THROWN_FROM * 2.0);
        let mut next = HashMap::with_capacity(objects.len());
        for (entity, pos) in objects {
            if let Some((was, when)) = state.seen.get(&entity) {
                let dt = now.duration_since(*when).as_secs_f32();
                if dt > 0.0
                    && dt < 0.5
                    && dist(pos, *was) / dt >= THROWN_SPEED
                    && dist(*was, at) <= THROWN_FROM
                    && !state.stuck.iter().any(|(e, _)| *e == entity)
                    && let Some(guid) = guid_of(image, entity)
                {
                    crate::scan::log(&format!("sticky: following a thrown object {guid:X?}"));
                    state.flying.insert(entity, Flying { guid, last: pos, since: now });
                }
            }
            next.insert(entity, (pos, now));
        }
        state.seen = next;
        return;
    }

    // Follow the grenades in the air; stick each where it first hits.
    let mut done = Vec::new();
    for (entity, flying) in state.flying.iter_mut() {
        let Some(pos) = entity_position(image, *entity) else {
            done.push(*entity); // gone: it went off
            continue;
        };
        if now.duration_since(flying.since) > FOLLOW {
            done.push(*entity);
            continue;
        }
        flying.last = pos;
        let g = flying.guid;
        let person = pool_positions_near(image, PoolKind::People, pos, PERSON_REACH)
            .into_iter()
            .min_by(|a, b| dist(a.1, pos).total_cmp(&dist(b.1, pos)));
        let hit = call(image, "HAS_ENTITY_COLLIDED_WITH_ANYTHING", &mut [g[0], g[1]], 1).is_some_and(|r| r[0] & 0xFF != 0);
        if person.is_none() && !hit {
            continue;
        }
        let onto = person.map(|p| (p, "a person")).or_else(|| {
            pool_positions_near(image, PoolKind::Vehicles, pos, VEHICLE_REACH)
                .into_iter()
                .min_by(|a, b| dist(a.1, pos).total_cmp(&dist(b.1, pos)))
                .map(|v| (v, "a vehicle"))
        });
        let line = match onto.and_then(|((e, centre), what)| Some((guid_of(image, e)?, centre, what))) {
            Some((target, centre, what)) => {
                attach(image, g, target, pos, centre);
                format!("sticky: stuck to {what}")
            }
            None => {
                call(image, "FREEZE_ENTITY_POSITION", &mut [g[0], g[1], 1], 0);
                "sticky: stuck where it hit".to_owned()
            }
        };
        crate::scan::log(&line);
        done.push(*entity);
        state.stuck.push((*entity, now));
    }
    for entity in done {
        state.flying.remove(&entity);
    }
    if state.flying.is_empty() {
        state.seen.clear();
    }
}

/// Attaches the grenade to `target` where it touched, in the target's own frame
/// (rotated by its heading), at most 0.4 m from its middle.
fn attach(image: usize, grenade: [u64; 2], target: [u64; 2], at: [f32; 3], centre: [f32; 3]) {
    let heading = call(image, "GET_ENTITY_HEADING", &mut [target[0], target[1]], 1)
        .map_or(0.0, |r| f32::from_bits(r[0] as u32));
    let (s, c) = heading.sin_cos();
    let d = [at[0] - centre[0], at[1] - centre[1], at[2] - centre[2]];
    let mut local = [d[0] * c + d[1] * s, -d[0] * s + d[1] * c, d[2]];
    let len = dist(local, [0.0; 3]);
    if len > 0.4 {
        local = local.map(|v| v * 0.4 / len);
    }
    let mut args = [
        grenade[0],
        grenade[1],
        target[0],
        target[1],
        0, // root bone
        crate::scriptvm::pack_xy(local[0], local[1]),
        u64::from(local[2].to_bits()),
        crate::scriptvm::pack_xy(0.0, 0.0),
        0,
        0,
        0,
        0,
        0,
        2,
    ];
    call(image, "ATTACH_ENTITY_TO_ENTITY", &mut args, 0);
}

#[cfg(test)]
mod tests {
    #[test]
    fn its_natives_are_in_the_table() {
        for need in super::NEEDS {
            assert!(crate::native_ids::NATIVES.iter().any(|(n, ..)| n == need), "{need}");
        }
    }
}
