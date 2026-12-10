//! Zombie mode. The game has no zombie natives and no zombie models (none of the 847
//! named ped models is one), so the zombies are made from behaviour: the people around
//! you stagger (the drunk walk), stop fleeing, drop to fists and hunt you, and keep
//! hunting. A horde spawns the game's junkie models around you, the closest look it has.
//!
//! As elsewhere, the panel only records what was asked; the game's script thread makes
//! the calls ([`script_thread_tick`]). Every call is guarded and skipped when its native
//! is not in this build. Allies (bodyguards, squad) are never turned.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::menu::{self, Entry};
use crate::pedpool::{entity_coords_native, invoke_slots, player_ped_ref, player_spawn_pose};

/// `SET_PED_MOVE_RATE_OVERRIDE(ped, rate)`: lasts one frame, so it is sent every tick.
const SET_PED_MOVE_RATE_RVA: usize = 0x4BD_6370;
/// The game's junkie models: the nearest thing it has to a zombie.
const HORDE_MODELS: [(&str, u64); 4] = [
    ("junkie", 0xF339_EE0B_E7E7_0B04),
    ("junkie", 0xF0CD_97BB_88DA_E7D4),
    ("junkie", 0x5E0A_58F9_B87B_072E),
    ("junkie", 0xA650_39ED_20DA_1F1F),
];
const HORDE_SIZES: &[&str] = &["4", "8", "12"];
const SPEEDS: &[&str] = &["shamble", "walk", "run"];
const RADII: &[&str] = &["30 m", "60 m", "100 m"];
/// The most zombies kept at once (each costs a few calls a tick).
const MAX_ZOMBIES: usize = 40;
/// New people turned per scan, so a crowd turns over a second or two, not in one frame.
const TURN_PER_SCAN: usize = 8;
const SCAN_EVERY: Duration = Duration::from_millis(1000);
/// How often a zombie is told again to hunt you (the game drops a combat task now and then).
const RETASK_EVERY: Duration = Duration::from_secs(5);

struct State {
    /// Turned people and when each was last told to hunt.
    zombies: HashMap<[u64; 2], Instant>,
    scanned: Option<Instant>,
    was_on: bool,
    self_on: bool,
    horde_left: u32,
    horde_next: Option<Instant>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
static ASKED: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
const ACTIONS: &[&str] = &["zombie.horde", "zombie.cure"];

pub fn install(menu: &mut menu::Menu) {
    menu.set_options("zombie.radius", RADII);
    menu.set_choice("zombie.radius", "60 m");
    menu.set_options("zombie.speed", SPEEDS);
    menu.set_choice("zombie.speed", "shamble");
    menu.set_options("zombie.horde.size", HORDE_SIZES);
    menu.set_choice("zombie.horde.size", "8");
    menu.set_readout("zombie.status", "ready".to_owned());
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
        "zombie.mode" => "Zombie outbreak",
        "zombie.radius" => "Outbreak radius",
        "zombie.speed" => "Zombie speed",
        "zombie.horde.size" => "Horde size",
        "zombie.horde" => "Spawn a zombie horde",
        "zombie.self" => "Walk like a zombie",
        "zombie.cure" => "Cure everyone",
        "zombie.status" => "Zombies",
        _ => return None,
    })
}

pub(crate) fn hint(entry: &Entry) -> Option<&'static str> {
    Some(match entry {
        Entry::Toggle("zombie.mode") => "People around you stagger, drop their guns and hunt you; your squad is spared",
        Entry::Choice("zombie.radius") => "How far out people turn",
        Entry::Choice("zombie.speed") => "Shamble is slow, run is a sprinting horde",
        Entry::Choice("zombie.horde.size") | Entry::Action("zombie.horde") => {
            "Spawns junkies around you, one by one, and turns them (switches the outbreak on)"
        }
        Entry::Toggle("zombie.self") => "You stagger like one; pick a cmp_junky model in Wardrobe for the look",
        Entry::Action("zombie.cure") => "Every zombie stops hunting and walks normally again",
        Entry::Readout("zombie.status") => "How many zombies there are now",
        _ => return None,
    })
}

fn call(image: usize, name: &str, args: &mut [u64]) -> bool {
    crate::natives::call_guarded(image, name, args, 0).is_ok()
}

fn f(v: f32) -> u64 {
    u64::from(v.to_bits())
}

fn radius() -> f32 {
    match menu::choice("zombie.radius") {
        Some("30 m") => 30.0,
        Some("100 m") => 100.0,
        _ => 60.0,
    }
}

fn speed() -> Option<f32> {
    match menu::choice("zombie.speed") {
        Some("walk") => None,
        Some("run") => Some(1.45),
        _ => Some(0.7),
    }
}

/// Makes one person a zombie: the drunk stagger, no fleeing, fists, and you as the target.
fn turn(image: usize, who: [u64; 2], me: [u64; 2]) {
    call(image, "_SET_PED_DRUNKNESS", &mut [who[0], who[1], 1, f(1.0)]);
    call(image, "SET_PED_FLEE_ATTRIBUTES", &mut [who[0], who[1], 0, 0]);
    crate::weapons::unarm(image, who);
    hunt(image, who, me);
}

fn hunt(image: usize, who: [u64; 2], me: [u64; 2]) {
    call(image, "TASK_COMBAT_PED", &mut [who[0], who[1], me[0], me[1], 0, 0, 0, 0]);
}

fn cure(image: usize, who: [u64; 2]) {
    call(image, "CLEAR_PED_TASKS", &mut [who[0], who[1], 1, 0]);
    call(image, "_SET_PED_DRUNKNESS", &mut [who[0], who[1], 0, f(0.0)]);
}

fn alive_near(image: usize, who: [u64; 2], here: [f32; 3], range: f32) -> bool {
    let Some(at) = entity_coords_native(image, who) else { return false };
    let d = ((at[0] - here[0]).powi(2) + (at[1] - here[1]).powi(2)).sqrt();
    d <= range * 1.5
}

pub fn script_thread_tick(image: usize) {
    if image == 0 {
        return;
    }
    let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let st = guard.get_or_insert_with(|| State {
        zombies: HashMap::new(),
        scanned: None,
        was_on: false,
        self_on: false,
        horde_left: 0,
        horde_next: None,
    });
    let asked: Vec<&'static str> = ASKED.lock().map(|mut a| std::mem::take(&mut *a)).unwrap_or_default();
    let Some(me) = player_ped_ref(image) else { return };
    let now = Instant::now();

    for name in asked {
        match name {
            "zombie.horde" => {
                let size = menu::choice("zombie.horde.size").and_then(|s| s.parse().ok()).unwrap_or(8);
                st.horde_left = size;
                st.horde_next = Some(now);
                menu::set_toggle("zombie.mode", true);
                report(format!("horde: spawning {size} around you"));
            }
            "zombie.cure" => {
                let n = st.zombies.len();
                for who in st.zombies.keys() {
                    cure(image, *who);
                }
                st.zombies.clear();
                st.horde_left = 0;
                menu::set_toggle("zombie.mode", false);
                st.was_on = false;
                report(format!("cured {n}"));
            }
            _ => {}
        }
    }

    // You, staggering.
    let self_on = menu::toggle("zombie.self");
    if self_on != st.self_on {
        let level = if self_on { (1, 1.0) } else { (0, 0.0) };
        call(image, "_SET_PED_DRUNKNESS", &mut [me[0], me[1], level.0, f(level.1)]);
        st.self_on = self_on;
    }

    // The horde: one spawn at a time, a little in front and around you.
    if st.horde_left > 0
        && st.horde_next.is_some_and(|t| now >= t)
        && !crate::scriptvm::spawn_busy()
        && let Some((pos, heading)) = player_spawn_pose(image, 9.0)
    {
        let i = st.horde_left as usize;
        let angle = i as f32 * 2.4;
        let at = [pos[0] + angle.cos() * 4.0, pos[1] + angle.sin() * 4.0, pos[2]];
        let (name, key) = HORDE_MODELS[i % HORDE_MODELS.len()];
        if crate::pedpool::model_valid_key(image, key) {
            let line = crate::scriptvm::start_spawn(
                image,
                crate::scriptvm::SpawnKind::Ped,
                format!("zombie {name}"),
                key,
                at,
                heading + std::f32::consts::PI,
            );
            crate::scan::log(&format!("zombie: horde spawn: {line}"));
        }
        st.horde_left -= 1;
        st.horde_next = Some(now + Duration::from_millis(700));
        if st.horde_left == 0 {
            report("horde: all spawned".to_owned());
        }
    }

    let on = menu::toggle("zombie.mode");
    if !on {
        if st.was_on {
            let n = st.zombies.len();
            for who in st.zombies.keys() {
                cure(image, *who);
            }
            st.zombies.clear();
            report(format!("outbreak over, {n} cured"));
        }
        st.was_on = false;
        return;
    }
    if !st.was_on {
        report("outbreak on".to_owned());
    }
    st.was_on = true;
    if !crate::natives::is_bound("TASK_COMBAT_PED") {
        return;
    }

    // Every frame: the shamble (or sprint).
    if let Some(rate) = speed() {
        for who in st.zombies.keys() {
            let mut args = [who[0], who[1], f(rate)];
            invoke_slots(image, SET_PED_MOVE_RATE_RVA, &mut args, 0);
        }
    }

    // Once a second: drop the gone, turn new people, re-send the hunt.
    if st.scanned.is_some_and(|t| now.duration_since(t) < SCAN_EVERY) {
        return;
    }
    st.scanned = Some(now);
    let range = radius();
    let Some(here) = entity_coords_native(image, me) else { return };
    st.zombies.retain(|who, _| alive_near(image, *who, here, range));
    let mut turned = 0;
    for who in crate::fun::people(image, range) {
        if st.zombies.len() >= MAX_ZOMBIES || turned >= TURN_PER_SCAN {
            break;
        }
        if st.zombies.contains_key(&who) {
            continue;
        }
        turn(image, who, me);
        st.zombies.insert(who, now);
        turned += 1;
    }
    for (who, told) in st.zombies.iter_mut() {
        if now.duration_since(*told) >= RETASK_EVERY {
            hunt(image, *who, me);
            *told = now;
        }
    }
    menu::set_readout("zombie.status", format!("{} hunting you", st.zombies.len()));
}

fn report(line: String) {
    crate::scan::log(&format!("zombie: {line}"));
    menu::set_readout("zombie.status", line);
}
