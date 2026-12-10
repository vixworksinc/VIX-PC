//! Tools the first feature pass did not have, matching FurrVI's Player,
//! Vehicle, World and Chaos pages.
//!
//! Everything here follows the same rule as the other pages: the panel only
//! queues work, and the genuine game script thread (see [`crate::scriptvm`])
//! performs the native calls with valid TLS and heap state. The RVAs are the
//! ones this project already resolved for build `1794606036`; no FurrVI code
//! or binary is involved.
//!
//! * **Player** gains heal, auto-heal, clear/never wanted, invisible and fast
//!   run.
//! * **Vehicles** gains boost, flip upright, invincible, burst-proof tyres,
//!   shut doors and knocked-out windows.
//! * **World** is new: slow motion, clear area and an explosion ahead.
//! * **Chaos** is new: FurrVI's one-shot effects, including the timed ones.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use crate::menu::{self, Entry, Page};
use crate::pedpool::{
    entity_coords_native, invoke_slots, notify, player_ped_ref, player_vehicle_guid,
    warp_entity_ref_no_offset, waypoint_coords,
};

const SET_ENTITY_HEALTH_RVA: usize = 0x3C1_3BE0;
const GET_ENTITY_MAX_HEALTH_RVA: usize = 0x3C0_A3E0;
const GET_ENTITY_HEALTH_RVA: usize = 0x3C0_9F50;
const SET_ENTITY_VISIBLE_RVA: usize = 0x3C1_4F80;
const SET_ENTITY_INVINCIBLE_RVA: usize = 0x3C1_4370;
const GET_ENTITY_FORWARD_RVA: usize = 0x3C0_9E60;

const CLEAR_PLAYER_WANTED_LEVEL_RVA: usize = 0x3E8_3400;
const SET_MAX_WANTED_LEVEL_RVA: usize = 0x3E9_0B70;
const GET_PLAYER_WANTED_LEVEL_RVA: usize = 0x3E8_85A0;

const SET_TIME_SCALE_RVA: usize = 0x3E9_1720;
const SET_PED_MOVE_RATE_RVA: usize = 0x4BD_6370;

const SET_VEHICLE_FORWARD_SPEED_RVA: usize = 0x4A9_33C0;
const SET_VEHICLE_ON_GROUND_RVA: usize = 0x4A9_4020;
const SET_VEHICLE_TYRES_CAN_BURST_RVA: usize = 0x4A9_4D40;
const SET_VEHICLE_DOORS_SHUT_RVA: usize = 0x4A9_3040;
const REMOVE_VEHICLE_WINDOW_RVA: usize = 0x4A8_D2D0;

const ADD_EXPLOSION_RVA: usize = 0x3C0_4930;
const CLEAR_AREA_RVA: usize = 0x3E8_2F40;
const SET_RANDOM_WEATHER_RVA: usize = 0x3E9_1440;

/// The mask shipped scripts pass to `CLEAR_AREA`; 0 clears nothing.
const CLEAR_AREA_MASK: u64 = 0x0B5C_0583;

const MOVE_RATES: &[&str] = &["1.2x", "1.5x", "2x", "3x"];
const TIME_SCALES: &[&str] = &["1x", "0.75x", "0.5x", "0.25x", "0.1x"];
const RADII: &[&str] = &["20 m", "40 m", "80 m", "150 m"];

/// How often the held switches are re-asserted on the script thread. The game
/// can clear invincibility or visibility on respawn or on a cutscene.
const HOLD_EVERY: Duration = Duration::from_millis(400);

#[derive(Debug, Clone, Copy)]
enum Request {
    Heal,
    ClearWanted,
    FixProfile,
    Body(BodyShape),
    Boost,
    Flip,
    ShutDoors,
    KnockWindows,
    TimeScale(f32),
    ClearArea(f32),
    ExplodeAhead,
    ExplodePeds(f32),
    PopHeads(f32),
    Dismember(f32),
    NextPopWeapon,
    Headshots(f32),
    HeadshotTest(f32),
    DropCars(f32),
    ExplosionRing,
    PeopleVisible(f32, bool),
    RepairAll,
    HopCar,
    SaveModel,
    SpawnSaved,
    Squad,
    GangWar,
    Airstrike,
    LaunchMe,
    LaunchCars(f32),
    ExplodeCars(f32),
    KillPeds(f32),
    TeleportForward,
    RainPeople(f32),
    BringPeople(f32),
    CarRain(f32),
    Timed(Timed),
    RandomWeather,
    TeleportWaypoint,
    TeleportObjective,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Timed {
    God,
    Invisible,
    Sprint,
}

static PENDING_FLAG: AtomicBool = AtomicBool::new(false);
static PENDING: Mutex<Option<Request>> = Mutex::new(None);

/// Timed chaos effects that are still running.
static TIMERS: Mutex<Vec<(Timed, Instant)>> = Mutex::new(Vec::new());

/// Last value pushed to each held native, so a tick that changes nothing does
/// no native calls.
static APPLIED_VISIBLE: AtomicU32 = AtomicU32::new(u32::MAX);
static APPLIED_GOD: AtomicBool = AtomicBool::new(false);

/// Whether timed God mode has the player invincible (Hulk slam gives it back after a landing).
pub(crate) fn god_applied() -> bool {
    APPLIED_GOD.load(Ordering::Acquire)
}
static APPLIED_RATE: AtomicU32 = AtomicU32::new(0);
static APPLIED_SCALE: AtomicU32 = AtomicU32::new(0);
static NEVER_WANTED: AtomicBool = AtomicBool::new(false);

static LAST_HOLD: Mutex<Option<Instant>> = Mutex::new(None);

/// `VICTORY_EXTRAS_TEST=<seconds>`: runs heal, clear wanted, clear area and an
/// air strike unattended, a few seconds apart, and logs each readback.
static TEST_STEP: AtomicUsize = AtomicUsize::new(0);
static TEST_START: Mutex<Option<Instant>> = Mutex::new(None);

/// Adds the pages and the extra Player/Vehicles items.
pub fn install(menu: &mut menu::Menu) {
    let player = [
        Entry::Readout("extras.status"),
        Entry::Action("extras.heal"),
        Entry::Toggle("extras.autoheal"),
        Entry::Action("extras.wanted.clear"),
        Entry::Action("extras.wanted.profile"),
        Entry::Toggle("extras.wanted.never"),
        Entry::Readout("extras.body.status"),
        Entry::Action("extras.body.skinny"),
        Entry::Action("extras.body.normal"),
        Entry::Action("extras.body.buff"),
        Entry::Action("extras.body.hulk"),
        Entry::Toggle("extras.invisible"),
        Entry::Choice("extras.moverate"),
        Entry::Toggle("extras.fastrun"),
    ];
    if let Some(page) = menu.pages.iter_mut().find(|page| page.name == "Self") {
        page.entries.splice(0..0, player);
    }
    let vehicles = [
        Entry::Readout("extras.vehicle.status"),
        Entry::Action("extras.vehicle.boost"),
        Entry::Action("extras.vehicle.flip"),
        Entry::Toggle("extras.vehicle.invincible"),
        Entry::Toggle("extras.vehicle.tyres"),
        Entry::Action("extras.vehicle.doors"),
        Entry::Action("extras.vehicle.windows"),
    ];
    if let Some(page) = menu.pages.iter_mut().find(|page| page.name == "Vehicles") {
        page.entries.splice(0..0, vehicles);
    }
    menu.add_page(
        Page::new("World")
            .with(Entry::Readout("extras.world.status"))
            .with(Entry::Choice("extras.radius"))
            .with(Entry::Action("extras.area.clear"))
            .with(Entry::Action("extras.explode.ahead"))
            .with(Entry::Action("extras.peds.kill"))
            .with(Entry::Action("extras.cars.launch"))
            .with(Entry::Action("extras.cars.explode"))
            .with(Entry::Action("extras.launch.me"))
            .with(Entry::Action("extras.explode.peds"))
            .with(Entry::Submenu("Weather"))
            .with(Entry::Note(
                "slow motion re-applies the chosen speed while switched on",
            )),
    );
    menu.add_page(
        Page::new("Chaos")
            .with(Entry::Readout("extras.chaos.status"))
            .with(Entry::Action("extras.chaos.heal"))
            .with(Entry::Action("extras.chaos.god"))
            .with(Entry::Action("extras.chaos.invisible"))
            .with(Entry::Action("extras.chaos.sprint"))
            .with(Entry::Action("extras.chaos.strike"))
            .with(Entry::Action("extras.chaos.sweep"))
            .with(Entry::Action("extras.chaos.wanted"))
            .with(Entry::Action("extras.chaos.weather"))
            .with(Entry::Action("extras.chaos.teleport"))
            .with(Entry::Note(
                "timed effects run for 20-30 s and then switch off",
            )),
    );
    menu.set_options("extras.moverate", MOVE_RATES);
    menu.set_options("extras.boom.type", BOOM_TYPES);
    menu.set_options("extras.boom.power", &["1x", "3x", "10x"]);
    menu.set_options("extras.bulletpower", &["1x", "2x", "5x", "10x", "25x"]);
    menu.set_options("extras.dismember.how", DISMEMBER_HOW);
    for page in menu.pages.iter_mut() {
        if page.name == "Weapons" {
            let at = 1.min(page.entries.len());
            page.entries.insert(at, Entry::Choice("extras.bulletpower"));
        }
    }
    menu.set_options("extras.timescale", TIME_SCALES);
    menu.set_options("extras.radius", RADII);
    menu.set_choice("extras.moverate", "1.5x");
    menu.set_choice("extras.radius", "80 m");
    menu.set_readout(
        "extras.status",
        "heal and wanted tools are ready".to_owned(),
    );
    menu.set_readout(
        "extras.vehicle.status",
        "vehicle tools: get in a vehicle".to_owned(),
    );
    menu.set_readout("extras.world.status", "world tools ready".to_owned());
    menu.set_readout("extras.body.status", "pick a body".to_owned());
    menu.set_readout("extras.chaos.status", "pick an effect".to_owned());
}

/// Present thread: turns the panel's actions into one queued request.
/// `VICTORY_SHVI_CMD="player.bringsecond"` sends one command 20 s after the
/// first tick, so the channel can be checked without opening the menu.
fn shvi_selftest() {
    use std::sync::OnceLock;
    static DONE: OnceLock<bool> = OnceLock::new();
    static START: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
    if DONE.get().is_some() {
        return;
    }
    let Ok(cmd) = std::env::var("VICTORY_SHVI_CMD") else {
        let _ = DONE.set(true);
        return;
    };
    if cmd.trim().is_empty() {
        let _ = DONE.set(true);
        return;
    }
    let mut start = match START.lock() {
        Ok(s) => s,
        Err(_) => return,
    };
    let at = *start.get_or_insert_with(std::time::Instant::now);
    if at.elapsed() >= std::time::Duration::from_secs(20) {
        drop(start);
        crate::shvi_cmd::send(&cmd);
        crate::scan::log(&format!("shvi: self-test queued {cmd}"));
        let _ = DONE.set(true);
    }
}

pub fn tick() {
    crate::shvi_cmd::tick();
    crate::emotes::tick();
    crate::more::tick();
    crate::kit::tick();
    crate::zombie::tick();
    crate::kit2::tick();
    crate::tricks::tick();
    crate::camprobe::tick();
    shvi_selftest();
    if let Some(request) = autotest() {
        queue(request);
        return;
    }
    if !menu::visible() {
        return;
    }
    let mut request: Option<Request> = None;
    {
        let mut menu = menu::global();
        let radius = radius_choice(&menu);
        crate::fun::poll(&mut menu, radius);
        crate::fun2::poll(&mut menu, radius);
        crate::fun3::poll(&mut menu, radius);
        if menu.take_action("extras.heal") || menu.take_action("extras.chaos.heal") {
            request = Some(Request::Heal);
        } else if menu.take_action("extras.wanted.clear") || menu.take_action("extras.chaos.wanted")
        {
            request = Some(Request::ClearWanted);
        } else if menu.take_action("extras.wanted.profile") {
            request = Some(Request::FixProfile);
        } else if let Some(shape) = BodyShape::ALL
            .iter()
            .copied()
            .find(|shape| menu.take_action(shape.action()))
        {
            request = Some(Request::Body(shape));
        } else if menu.take_action("extras.vehicle.boost") {
            request = Some(Request::Boost);
        } else if menu.take_action("extras.vehicle.flip") {
            request = Some(Request::Flip);
        } else if menu.take_action("extras.vehicle.doors") {
            request = Some(Request::ShutDoors);
        } else if menu.take_action("extras.vehicle.windows") {
            request = Some(Request::KnockWindows);
        } else if menu.take_action("extras.timescale.apply") {
            request = Some(Request::TimeScale(time_scale(&menu)));
        } else if menu.take_action("extras.area.clear") || menu.take_action("extras.chaos.sweep") {
            request = Some(Request::ClearArea(radius_choice(&menu)));
        } else if menu.take_action("extras.explode.ahead")
            || menu.take_action("extras.chaos.strike")
        {
            request = Some(Request::ExplodeAhead);
        } else if menu.take_action("extras.tp.forward") {
            request = Some(Request::TeleportForward);
        } else if menu.take_action("extras.tp.objective") {
            request = Some(Request::TeleportObjective);
        } else if menu.take_action("extras.peds.rain") {
            request = Some(Request::RainPeople(radius_choice(&menu)));
        } else if menu.take_action("extras.peds.bring") {
            request = Some(Request::BringPeople(radius_choice(&menu)));
        } else if menu.take_action("extras.cars.rain") {
            request = Some(Request::CarRain(radius_choice(&menu)));
        } else if menu.take_action("extras.launch.me") {
            request = Some(Request::LaunchMe);
        } else if menu.take_action("extras.cars.launch") {
            request = Some(Request::LaunchCars(radius_choice(&menu)));
        } else if menu.take_action("extras.cars.explode") {
            request = Some(Request::ExplodeCars(radius_choice(&menu)));
        } else if menu.take_action("extras.peds.kill") {
            request = Some(Request::KillPeds(radius_choice(&menu)));
        } else if menu.take_action("extras.airstrike") {
            request = Some(Request::Airstrike);
        } else if menu.take_action("extras.gangwar") {
            request = Some(Request::GangWar);
        } else if menu.take_action("spawner.squad") {
            request = Some(Request::Squad);
        } else if menu.take_action("extras.model.save") {
            request = Some(Request::SaveModel);
        } else if menu.take_action("extras.model.spawn") {
            request = Some(Request::SpawnSaved);
        } else if menu.take_action("extras.ring") {
            request = Some(Request::ExplosionRing);
        } else if menu.take_action("extras.peds.hide") {
            request = Some(Request::PeopleVisible(radius_choice(&menu), false));
        } else if menu.take_action("extras.peds.show") {
            request = Some(Request::PeopleVisible(radius_choice(&menu), true));
        } else if menu.take_action("extras.cars.repairall") {
            request = Some(Request::RepairAll);
        } else if menu.take_action("extras.car.hop") {
            request = Some(Request::HopCar);
        } else if menu.take_action("extras.cars.drop") {
            request = Some(Request::DropCars(radius_choice(&menu)));
        } else if menu.take_action("extras.headshots.test") {
            request = Some(Request::HeadshotTest(radius_choice(&menu)));
        } else if menu.take_action("extras.headshots") {
            request = Some(Request::Headshots(radius_choice(&menu)));
        } else if menu.take_action("extras.pop.cycle") {
            request = Some(Request::NextPopWeapon);
        } else if menu.take_action("extras.pop.heads") {
            request = Some(Request::PopHeads(radius_choice(&menu)));
        } else if menu.take_action("script.mark.start") {
            menu.notify(crate::scriptlog::mark("mission started"));
        } else if menu.take_action("script.mark.pass") {
            menu.notify(crate::scriptlog::mark("mission passed"));
        } else if menu.take_action("script.mark.fail") {
            menu.notify(crate::scriptlog::mark("mission failed"));
        } else if menu.take_action("extras.dismember") {
            request = Some(Request::Dismember(radius_choice(&menu)));
        } else if menu.take_action("extras.pop.relearn") {
            let _ = std::fs::remove_file(head_bone_path());
            notify(
                "pop heads: head bone forgotten; shoot someone in the head, then press Pop heads"
                    .to_owned(),
            );
        } else if menu.take_action("extras.explode.peds") {
            request = Some(Request::ExplodePeds(radius_choice(&menu)));
        } else if menu.take_action("extras.chaos.god") {
            request = Some(Request::Timed(Timed::God));
        } else if menu.take_action("extras.chaos.invisible") {
            request = Some(Request::Timed(Timed::Invisible));
        } else if menu.take_action("extras.chaos.sprint") {
            request = Some(Request::Timed(Timed::Sprint));
        } else if menu.take_action("extras.chaos.weather") {
            request = Some(Request::RandomWeather);
        } else if menu.take_action("extras.chaos.teleport") {
            request = Some(Request::TeleportWaypoint);
        }
    }
    if let Some(request) = request {
        queue(request);
    }
}

/// `VICTORY_EXTRAS_TEST`: one action every three seconds, starting at the
/// given second of the run, so a smoke test can prove the natives execute.
fn autotest() -> Option<Request> {
    let seconds = std::env::var("VICTORY_EXTRAS_TEST")
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()?;
    let start = {
        let mut slot = TEST_START.lock().ok()?;
        *slot.get_or_insert_with(Instant::now)
    };
    let step = TEST_STEP.load(Ordering::Relaxed);
    if step >= 4 {
        return None;
    }
    if start.elapsed() < Duration::from_secs(seconds + step as u64 * 3) {
        return None;
    }
    TEST_STEP.store(step + 1, Ordering::Relaxed);
    Some(match step {
        0 => Request::Heal,
        1 => Request::ClearWanted,
        2 => Request::ClearArea(40.0),
        _ => Request::ExplodeAhead,
    })
}

/// Dismember, from a quick key.
pub(crate) fn ask_dismember(radius: f32) {
    queue(Request::Dismember(radius));
}

/// The game's speed, from a quick key.
pub(crate) fn ask_time_scale(scale: f32) {
    queue(Request::TimeScale(scale));
}

pub(crate) fn radius_choice(menu: &menu::Menu) -> f32 {
    match menu.choice("extras.radius") {
        Some("20 m") => 20.0,
        Some("150 m") => 150.0,
        Some("40 m") => 40.0,
        _ => 80.0,
    }
}

fn move_rate(menu: &menu::Menu) -> f32 {
    match menu.choice("extras.moverate") {
        Some("1.2x") => 1.2,
        Some("2x") => 2.0,
        Some("3x") => 3.0,
        _ => 1.5,
    }
}

fn time_scale(menu: &menu::Menu) -> f32 {
    match menu.choice("extras.timescale") {
        Some("0.1x") => 0.1,
        Some("0.25x") => 0.25,
        Some("0.5x") => 0.5,
        Some("0.75x") => 0.75,
        _ => 1.0,
    }
}

fn queue(request: Request) {
    if let Ok(mut slot) = PENDING.lock() {
        *slot = Some(request);
        PENDING_FLAG.store(true, Ordering::Release);
    }
}

/// Script thread: performs the queued action, then re-asserts held switches.
/// Bodyguards still to spawn for a squad (`spawner.squad`): one starts each time the
/// spawner is free, each armed and put in the player's group like a single bodyguard.
static SQUAD_LEFT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

fn squad_tick(image: usize) {
    use std::sync::atomic::Ordering::AcqRel;
    if SQUAD_LEFT.load(std::sync::atomic::Ordering::Acquire) == 0
        || crate::scriptvm::spawn_busy()
        || !queue_ready()
    {
        return;
    }
    if SQUAD_LEFT
        .fetch_update(AcqRel, std::sync::atomic::Ordering::Acquire, |n| {
            n.checked_sub(1)
        })
        .is_ok()
    {
        expect_next();
        crate::scriptvm::arm_next_ped();
        let line = crate::pedpool::spawn_named_guard(image);
        crate::scan::log(&format!("squad: {line}"));
    }
}

/// Enemies still to spawn for a gang war (`extras.gangwar`), one each time the spawner is free.
static GANG_LEFT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

fn gang_tick(image: usize) {
    use std::sync::atomic::Ordering::{AcqRel, Acquire};
    if GANG_LEFT.load(Acquire) == 0
        || SQUAD_LEFT.load(Acquire) > 0
        || crate::scriptvm::spawn_busy()
        || !queue_ready()
    {
        return;
    }
    if GANG_LEFT
        .fetch_update(AcqRel, Acquire, |n| n.checked_sub(1))
        .is_err()
    {
        return;
    }
    // The saved model if there is one, else a random person's from around the player.
    let saved = std::fs::read_to_string(saved_model_path())
        .ok()
        .and_then(|s| {
            u64::from_str_radix(
                s.trim().trim_start_matches("0x").trim_start_matches("0X"),
                16,
            )
            .ok()
        })
        .filter(|k| *k != 0);
    let key = saved.or_else(|| {
        let keys: Vec<u64> = crate::pedpool::nearby_peds(image, 150.0, 32)
            .into_iter()
            .filter_map(|e| crate::pedpool::entity_model_key(image, e))
            .collect();
        let pick = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos() as usize);
        (!keys.is_empty()).then(|| keys[pick % keys.len()])
    });
    let Some(key) = key else {
        crate::scan::log("gang war: no model to spawn (save one, or stand near people)");
        GANG_LEFT.store(0, std::sync::atomic::Ordering::Release);
        return;
    };
    let Some((pos, heading)) = crate::pedpool::player_spawn_pose(image, 15.0) else {
        return;
    };
    expect_next();
    crate::scriptvm::hostile_next_ped();
    let line = crate::scriptvm::start_spawn(
        image,
        crate::scriptvm::SpawnKind::Ped,
        format!("enemy {key:#018X}"),
        key,
        pos,
        heading,
    );
    crate::scan::log(&format!("gang war: {line}"));
}
/// Gang war fighters as they are made: (bodyguards, enemies).
static FIGHTERS: std::sync::Mutex<(Vec<[u64; 2]>, Vec<[u64; 2]>)> =
    std::sync::Mutex::new((Vec::new(), Vec::new()));
/// A gang war whose fight is not started yet, and when it may start.
static FIGHT_PENDING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static FIGHT_AT: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
/// The made-ped count the queue waits for before it starts the next spawn, and since when.
static EXPECT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
static EXPECT_SINCE: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);

pub(crate) fn note_guard(guid: [u64; 2]) {
    FIGHTERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .0
        .push(guid);
    note_ally(guid);
}

pub(crate) fn note_enemy(guid: [u64; 2]) {
    FIGHTERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .1
        .push(guid);
}

fn start_fight() {
    *FIGHTERS.lock().unwrap_or_else(|e| e.into_inner()) = (Vec::new(), Vec::new());
    *FIGHT_AT.lock().unwrap_or_else(|e| e.into_inner()) = None;
    FIGHT_PENDING.store(true, std::sync::atomic::Ordering::Release);
}

/// The spawner reads as free while a model streams; the queue waits instead until the ped
/// it last started is made (25 s at most), so one spawn's tags never land on the next.
fn queue_ready() -> bool {
    if crate::scriptvm::peds_made() >= EXPECT.load(std::sync::atomic::Ordering::Acquire) {
        return true;
    }
    let since = *EXPECT_SINCE.lock().unwrap_or_else(|e| e.into_inner());
    since.is_none_or(|t| t.elapsed() > std::time::Duration::from_secs(25))
}

fn expect_next() {
    EXPECT.store(
        crate::scriptvm::peds_made() + 1,
        std::sync::atomic::Ordering::Release,
    );
    *EXPECT_SINCE.lock().unwrap_or_else(|e| e.into_inner()) = Some(std::time::Instant::now());
}

/// Starts a gang war's fight once everyone is made: 3 s for the weapons to arrive, then a
/// gun in every hand, each enemy told to fight the player, each bodyguard an enemy.
fn fight_tick(image: usize) {
    use std::sync::atomic::Ordering::{Acquire, Release};
    if !FIGHT_PENDING.load(Acquire)
        || SQUAD_LEFT.load(Acquire) > 0
        || GANG_LEFT.load(Acquire) > 0
        || !queue_ready()
    {
        return;
    }
    let mut at = FIGHT_AT.lock().unwrap_or_else(|e| e.into_inner());
    let when =
        *at.get_or_insert_with(|| std::time::Instant::now() + std::time::Duration::from_secs(3));
    if std::time::Instant::now() < when {
        return;
    }
    *at = None;
    FIGHT_PENDING.store(false, Release);
    let (guards, enemies) = FIGHTERS.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let Some(me) = player_ped_ref(image) else {
        return;
    };
    let combat = |who: [u64; 2], target: [u64; 2]| {
        crate::natives::call(
            image,
            "TASK_COMBAT_PED",
            &mut [who[0], who[1], target[0], target[1], 0, 0, 0, 0],
            0,
        )
        .is_some()
    };
    // Both sides get their order in the same moment, with the game's own health and aim:
    // nobody has an edge. Each side spreads over the other (the enemies over the player
    // when there are no bodyguards).
    let mut ordered = 0;
    for guard in &guards {
        ready_to_fight(image, *guard);
        crate::weapons::equip_best(image, *guard);
    }
    for enemy in &enemies {
        ready_to_fight(image, *enemy);
        crate::weapons::equip_best(image, *enemy);
    }
    for i in 0..guards.len().max(enemies.len()) {
        if let (Some(guard), false) = (guards.get(i), enemies.is_empty()) {
            ordered += usize::from(combat(*guard, enemies[i % enemies.len()]));
        }
        if let Some(enemy) = enemies.get(i) {
            let target = if guards.is_empty() {
                me
            } else {
                guards[i % guards.len()]
            };
            ordered += usize::from(combat(*enemy, target));
        }
    }
    let line = format!(
        "gang war: fight on, {} bodyguards against {} enemies ({ordered} orders given)",
        guards.len(),
        enemies.len()
    );
    crate::scan::log(&line);
    menu::set_readout("extras.status", line.clone());
    notify(line);
}
/// People on the player's side (bodyguards) and their health when last
/// looked at: one who loses health fights back at whoever hurt them, out of the car first.
static ALLIES: std::sync::Mutex<Vec<([u64; 2], i32)>> = std::sync::Mutex::new(Vec::new());
/// Fight orders waiting for an ally to get out of a car: (ally, target, when).
static PENDING_FIGHTS: std::sync::Mutex<Vec<([u64; 2], [u64; 2], std::time::Instant)>> =
    std::sync::Mutex::new(Vec::new());

/// Puts `guid` on the player's side: it fights back when hurt (and, in a car, gets out
/// to do it).
pub(crate) fn note_ally(guid: [u64; 2]) {
    let mut allies = ALLIES.lock().unwrap_or_else(|e| e.into_inner());
    if !allies.iter().any(|a| a.0 == guid) {
        allies.push((guid, i32::MAX));
    }
}

/// Whether `guid` is on the player's side.
pub(crate) fn is_ally(guid: [u64; 2]) -> bool {
    ALLIES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .any(|a| a.0 == guid)
}

/// Which way an entity faces, level with the ground.
pub(crate) fn forward_2d(image: usize, guid: [u64; 2]) -> Option<[f32; 2]> {
    let f = invoke_slots(image, GET_ENTITY_FORWARD_RVA, &mut [guid[0], guid[1]], 2);
    let (x, y) = (
        f32::from_bits(f[0] as u32),
        f32::from_bits((f[0] >> 32) as u32),
    );
    let len = (x * x + y * y).sqrt();
    (len > 0.01).then(|| [x / len, y / len])
}

/// Allowed to leave a vehicle and shoot from one, always fights back, and kept on its
/// task. Health, aim and skill stay the game's own: nobody gets an edge.
pub(crate) fn ready_to_fight(image: usize, ped: [u64; 2]) {
    use crate::natives::{call, is_bound};
    // The same skill bodyguards are given (make_bodyguard), so both sides match.
    if is_bound("SET_PED_COMBAT_ABILITY") {
        call(image, "SET_PED_COMBAT_ABILITY", &mut [ped[0], ped[1], 2], 0);
    }
    if is_bound("SET_PED_COMBAT_ATTRIBUTES") {
        // 2: can shoot from a vehicle; 3: can leave a vehicle; 5: fights armed people;
        // 46: always fights; 58: never flees a fight.
        for attribute in [2u64, 3, 5, 46, 58] {
            call(
                image,
                "SET_PED_COMBAT_ATTRIBUTES",
                &mut [ped[0], ped[1], attribute, 1],
                0,
            );
        }
        // 17: always flee, off.
        call(
            image,
            "SET_PED_COMBAT_ATTRIBUTES",
            &mut [ped[0], ped[1], 17, 0],
            0,
        );
    }
    // Stands and shoots instead of running off at the first gunshot.
    if is_bound("SET_PED_FLEE_ATTRIBUTES") {
        call(
            image,
            "SET_PED_FLEE_ATTRIBUTES",
            &mut [ped[0], ped[1], 0, 0],
            0,
        );
    }
    if is_bound("SET_PED_KEEP_TASK") {
        call(image, "SET_PED_KEEP_TASK", &mut [ped[0], ped[1], 1], 0);
    }
}

/// People the bodyguards are fighting for the player: whoever is in combat with the
/// player, whoever hurt the player, and whoever the player hurt. Kept until dead or far.
static THREATS: std::sync::Mutex<Vec<[u64; 2]>> = std::sync::Mutex::new(Vec::new());
/// Each bodyguard's current target, and when it was told.
static GUARD_ORDERS: std::sync::Mutex<Vec<([u64; 2], [u64; 2], std::time::Instant)>> =
    std::sync::Mutex::new(Vec::new());

/// Once a second while there are bodyguards: finds who is fighting the player and sends
/// every bodyguard without a live target at the nearest one, gun out (`TASK_COMBAT_PED`,
/// with events blocked so gunfire does not send them running). A guard whose fight died
/// down is told again. Health, aim and skill stay the game's own.
fn protect_player(image: usize, guards: &[[u64; 2]], me: [u64; 2]) {
    use crate::natives::{call, is_bound};
    static LAST: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
    {
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        if last.is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(1000)) {
            return;
        }
        *last = Some(std::time::Instant::now());
    }
    if guards.is_empty() || !is_bound("TASK_COMBAT_PED") {
        return;
    }
    let yes = |name: &str, args: &mut [u64]| {
        is_bound(name) && call(image, name, args, 1).is_some_and(|r| r[0] & 0xFF != 0)
    };
    let dead = |p: [u64; 2]| yes("IS_ENTITY_DEAD", &mut [p[0], p[1]]);
    let Some(here) = entity_coords_native(image, me) else {
        return;
    };
    let far = |p: [u64; 2], limit: f32| {
        entity_coords_native(image, p).is_none_or(|c| {
            (c[0] - here[0]).powi(2) + (c[1] - here[1]).powi(2) + (c[2] - here[2]).powi(2)
                > limit * limit
        })
    };
    let mut threats = THREATS.lock().unwrap_or_else(|e| e.into_inner());
    threats.retain(|t| !dead(*t) && !far(*t, 120.0));
    let enemies = FIGHTERS.lock().unwrap_or_else(|e| e.into_inner()).1.clone();
    for ped in crate::pedpool::nearby_peds(image, 60.0, 12) {
        let Some(s) = crate::pedpool::guid_of(image, ped) else {
            continue;
        };
        if s == me || guards.contains(&s) || is_ally(s) || threats.contains(&s) || dead(s) {
            continue;
        }
        let hostile = enemies.contains(&s)
            || yes("IS_PED_IN_COMBAT", &mut [s[0], s[1], me[0], me[1]])
            || yes(
                "HAS_ENTITY_BEEN_DAMAGED_BY_ENTITY",
                &mut [me[0], me[1], s[0], s[1], 1, 1],
            )
            || yes(
                "HAS_ENTITY_BEEN_DAMAGED_BY_ENTITY",
                &mut [s[0], s[1], me[0], me[1], 1, 1],
            )
            // Anyone fighting a bodyguard (the police included, once they go for them).
            || guards
                .iter()
                .any(|g| yes("IS_PED_IN_COMBAT", &mut [s[0], s[1], g[0], g[1]]));
        if hostile {
            threats.push(s);
        }
    }
    let threats = threats.clone();
    let mut orders = GUARD_ORDERS.lock().unwrap_or_else(|e| e.into_inner());
    orders.retain(|o| guards.contains(&o.0));
    let block = |g: [u64; 2], on: bool| {
        if is_bound("SET_BLOCKING_OF_NON_TEMPORARY_EVENTS") {
            call(
                image,
                "SET_BLOCKING_OF_NON_TEMPORARY_EVENTS",
                &mut [g[0], g[1], u64::from(on)],
                0,
            );
        }
    };
    for &guard in guards {
        let at = orders.iter().position(|o| o.0 == guard);
        if let Some(i) = at {
            let (_, target, when) = orders[i];
            if !threats.contains(&target) {
                // The fight is over: back to following the player.
                // Events stay blocked: a bodyguard never runs from gunfire or the police.
                orders.remove(i);
                continue;
            }
            let fighting = yes(
                "IS_PED_IN_COMBAT",
                &mut [guard[0], guard[1], target[0], target[1]],
            );
            if fighting || when.elapsed() < std::time::Duration::from_secs(5) {
                continue;
            }
            orders.remove(i);
        }
        let Some(spot) = entity_coords_native(image, guard) else {
            continue;
        };
        let nearest = threats
            .iter()
            .filter_map(|t| {
                entity_coords_native(image, *t).map(|c| {
                    (
                        *t,
                        (c[0] - spot[0]).powi(2)
                            + (c[1] - spot[1]).powi(2)
                            + (c[2] - spot[2]).powi(2),
                    )
                })
            })
            .min_by(|a, b| a.1.total_cmp(&b.1));
        let Some((target, _)) = nearest else { continue };
        ready_to_fight(image, guard);
        crate::weapons::equip_best(image, guard);
        block(guard, true);
        call(
            image,
            "TASK_COMBAT_PED",
            &mut [guard[0], guard[1], target[0], target[1], 0, 0, 0, 0],
            0,
        );
        orders.push((guard, target, std::time::Instant::now()));
        crate::scan::log(&format!(
            "bodyguard {:016x}:{:016x} fights {:016x}:{:016x} for the player",
            guard[0], guard[1], target[0], target[1]
        ));
    }
    // Fresh damage records for the next look (who is a threat is remembered above).
    if is_bound("CLEAR_ENTITY_LAST_DAMAGE_ENTITY") {
        call(
            image,
            "CLEAR_ENTITY_LAST_DAMAGE_ENTITY",
            &mut [me[0], me[1]],
            0,
        );
    }
}

/// Every half second: an ally who lost health finds who hurt them among the gang war's
/// enemies and the people within 60 m, gets out of a car if in one, and fights them.
fn defend_tick(image: usize) {
    use crate::natives::{call, is_bound};
    static LAST: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
    {
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        if last.is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(500)) {
            return;
        }
        *last = Some(std::time::Instant::now());
    }
    let combat = |who: [u64; 2], target: [u64; 2]| {
        call(
            image,
            "TASK_COMBAT_PED",
            &mut [who[0], who[1], target[0], target[1], 0, 0, 0, 0],
            0,
        )
        .is_some()
    };
    // Fight orders whose ally has had time to get out of the car.
    {
        let mut pending = PENDING_FIGHTS.lock().unwrap_or_else(|e| e.into_inner());
        let now = std::time::Instant::now();
        pending.retain(|&(ally, target, when)| {
            if now < when {
                return true;
            }
            crate::weapons::equip_best(image, ally);
            combat(ally, target);
            false
        });
    }
    let mut allies = std::mem::take(&mut *ALLIES.lock().unwrap_or_else(|e| e.into_inner()));
    if allies.is_empty()
        || !is_bound("HAS_ENTITY_BEEN_DAMAGED_BY_ENTITY")
        || !is_bound("TASK_COMBAT_PED")
    {
        let mut kept = ALLIES.lock().unwrap_or_else(|e| e.into_inner());
        kept.append(&mut allies);
        return;
    }
    let me = player_ped_ref(image);
    let dead = |ped: [u64; 2]| {
        is_bound("IS_ENTITY_DEAD")
            && call(image, "IS_ENTITY_DEAD", &mut [ped[0], ped[1]], 1)
                .is_some_and(|r| r[0] & 0xFF != 0)
    };
    let ally_ids: Vec<[u64; 2]> = allies.iter().map(|a| a.0).collect();
    allies.retain(|a| !dead(a.0));
    // Who could have done it, made once per look: the gang war's enemies first, then the
    // people around (references only for these few).
    let mut suspects: Option<Vec<[u64; 2]>> = None;
    for (ally, last_health) in allies.iter_mut() {
        let mut args = [ally[0], ally[1]];
        let health = invoke_slots(image, GET_ENTITY_HEALTH_RVA, &mut args, 1)[0] as i32;
        let hurt = health < *last_health;
        *last_health = health;
        if !hurt {
            continue;
        }
        let list = suspects.get_or_insert_with(|| {
            let mut list = FIGHTERS.lock().unwrap_or_else(|e| e.into_inner()).1.clone();
            for ped in crate::pedpool::nearby_peds(image, 60.0, 16) {
                if let Some(guid) = crate::pedpool::guid_of(image, ped)
                    && Some(guid) != me
                    && !ally_ids.contains(&guid)
                    && !list.contains(&guid)
                {
                    list.push(guid);
                }
            }
            list
        });
        let attacker = list.iter().copied().find(|s| {
            !dead(*s)
                && call(
                    image,
                    "HAS_ENTITY_BEEN_DAMAGED_BY_ENTITY",
                    &mut [ally[0], ally[1], s[0], s[1], 1, 1],
                    1,
                )
                .is_some_and(|r| r[0] & 0xFF != 0)
        });
        if is_bound("CLEAR_ENTITY_LAST_DAMAGE_ENTITY") {
            call(
                image,
                "CLEAR_ENTITY_LAST_DAMAGE_ENTITY",
                &mut [ally[0], ally[1]],
                0,
            );
        }
        let Some(attacker) = attacker else {
            continue;
        };
        {
            let mut threats = THREATS.lock().unwrap_or_else(|e| e.into_inner());
            if !threats.contains(&attacker) {
                threats.push(attacker);
            }
        }
        let in_car = call(
            image,
            "IS_PED_IN_ANY_VEHICLE",
            &mut [ally[0], ally[1], 0],
            1,
        )
        .is_some_and(|r| r[0] & 0xFF != 0);
        if in_car && is_bound("TASK_LEAVE_ANY_VEHICLE") {
            call(
                image,
                "TASK_LEAVE_ANY_VEHICLE",
                &mut [ally[0], ally[1], 0, 0],
                0,
            );
            PENDING_FIGHTS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push((
                    *ally,
                    attacker,
                    std::time::Instant::now() + std::time::Duration::from_millis(1500),
                ));
        } else {
            crate::weapons::equip_best(image, *ally);
            combat(*ally, attacker);
        }
        crate::scan::log(&format!(
            "ally {:016x}:{:016x} hurt by {:016x}:{:016x}: fights back{}",
            ally[0],
            ally[1],
            attacker[0],
            attacker[1],
            if in_car {
                " (out of the car first)"
            } else {
                ""
            }
        ));
    }
    if let Some(me) = me {
        let guards: Vec<[u64; 2]> = allies.iter().map(|a| a.0).collect();
        protect_player(image, &guards, me);
    }
    let mut kept = ALLIES.lock().unwrap_or_else(|e| e.into_inner());
    allies.append(&mut kept);
    *kept = allies;
}

// ---------------------------------------------------------------------------
// Bodyguard at the wheel
// ---------------------------------------------------------------------------

/// A bodyguard driving the player's vehicle while the player rides as a passenger: the
/// guard, the vehicle, and for aircraft the climb (`Flight`).
struct Chauffeur {
    guard: [u64; 2],
    car: [u64; 2],
    flight: Option<Flight>,
}

/// An aircraft a bodyguard flies on the game's own autopilot (`TASK_HELI_MISSION` /
/// `TASK_PLANE_MISSION`): to the map marker if there is one, else a long way ahead, a new
/// point picked as each is reached. Only if the game will not fly it (it has hardly moved
/// after 6 s) is it pushed along instead, gently, climbing to 150 m above where it started
/// and then cruising. Nothing holds it up once its engine is dead: it falls.
struct Flight {
    heli: bool,
    /// Where it was when the bodyguard took over, and when.
    start: [f32; 3],
    since: Instant,
    /// Where the autopilot is taking it.
    dest: [f32; 3],
    /// The autopilot did not fly it: pushed along instead.
    push: bool,
    /// Heading in degrees for the pushed cruise.
    heading: f32,
}

/// The vehicle's engine health (this game's 0..1); 1 when it cannot be read.
fn engine_health(image: usize, car: [u64; 2]) -> f32 {
    use crate::natives::{call, is_bound};
    if !is_bound("GET_VEHICLE_ENGINE_HEALTH") {
        return 1.0;
    }
    call(image, "GET_VEHICLE_ENGINE_HEALTH", &mut [car[0], car[1]], 1)
        .map_or(1.0, |r| f32::from_bits(r[0] as u32))
}

/// Where an aircraft should head: the map marker, else 2.5 km on along `heading_deg`,
/// at `height` metres above `from`.
fn flight_dest(image: usize, from: [f32; 3], heading_deg: f32, height: f32) -> [f32; 3] {
    if let Some(w) = waypoint_coords(image) {
        return [w[0], w[1], from[2].max(w[2]) + height];
    }
    let r = heading_deg.to_radians();
    [from[0] - r.sin() * 2500.0, from[1] + r.cos() * 2500.0, from[2] + height]
}

/// Gives the bodyguard at the controls the game's autopilot to `dest`.
fn autopilot(image: usize, pilot: [u64; 2], craft: [u64; 2], heli: bool, dest: [f32; 3]) -> bool {
    use crate::natives::{call_guarded, is_bound};
    let f = |v: f32| u64::from(v.to_bits());
    let xy = crate::scriptvm::pack_xy(dest[0], dest[1]);
    // pilot, aircraft, no target vehicle, no target ped, the place, 4 (go to), then the
    // mission's speeds and heights; spare zero slots after.
    let mut args: [u64; 24] = [0; 24];
    let head = [pilot[0], pilot[1], craft[0], craft[1], 0, 0, 0, 0, xy, f(dest[2]), 4];
    args[..head.len()].copy_from_slice(&head);
    let (name, tail): (&str, [u64; 6]) = if heli {
        // speed 40 m/s, 30 m radius, any heading, 400 m ceiling, 60 m floor, no slow-down.
        ("TASK_HELI_MISSION", [f(40.0), f(30.0), f(-1.0), 400, 60, f(-1.0)])
    } else {
        // speed 70, 50 m radius, any heading, 1000 m ceiling, 150 m floor.
        ("TASK_PLANE_MISSION", [f(70.0), f(50.0), f(-1.0), 1000, f(150.0), 0])
    };
    args[head.len()..head.len() + tail.len()].copy_from_slice(&tail);
    is_bound(name) && call_guarded(image, name, &mut args, 0).is_ok_and(|r| r.is_some())
}

/// One frame of a bodyguard's flight (see `Flight`).
fn fly(image: usize, pilot: [u64; 2], car: [u64; 2], f: &mut Flight) {
    use crate::natives::{call, is_bound};
    // A dead engine is never held up.
    if engine_health(image, car) <= 0.05 {
        return;
    }
    let Some(p) = entity_coords_native(image, car) else {
        return;
    };
    if !f.push {
        static CHECK: Mutex<Option<Instant>> = Mutex::new(None);
        {
            let mut last = CHECK.lock().unwrap_or_else(|e| e.into_inner());
            if last.is_some_and(|t| t.elapsed() < Duration::from_secs(1)) {
                return;
            }
            *last = Some(Instant::now());
        }
        let moved = ((p[0] - f.start[0]).powi(2) + (p[1] - f.start[1]).powi(2) + (p[2] - f.start[2]).powi(2)).sqrt();
        if f.since.elapsed() > Duration::from_secs(6) && moved < 15.0 {
            f.push = true;
            f.heading = forward_2d(image, car).map_or(0.0, |d| (-d[0]).atan2(d[1]).to_degrees());
            crate::scan::log("chauffeur: the autopilot did not fly it; pushing it along instead");
            return;
        }
        // A new point once near this one (or when the map marker moves).
        let near = ((p[0] - f.dest[0]).powi(2) + (p[1] - f.dest[1]).powi(2)).sqrt() < 300.0;
        let marker = waypoint_coords(image)
            .is_some_and(|w| ((w[0] - f.dest[0]).powi(2) + (w[1] - f.dest[1]).powi(2)).sqrt() > 50.0);
        if near || marker {
            let heading = forward_2d(image, car).map_or(0.0, |d| (-d[0]).atan2(d[1]).to_degrees());
            let turn = if near && !marker { 45.0 } else { 0.0 };
            f.dest = flight_dest(image, p, heading + turn, if f.heli { 120.0 } else { 250.0 });
            autopilot(image, pilot, car, f.heli, f.dest);
        }
        return;
    }
    // Pushed along: up to 150 m above the start, then level, a plane circling slowly.
    let climb = if p[2] < f.start[2] + 150.0 { 8.0 } else { 0.0 };
    let vel = if f.heli {
        let d = forward_2d(image, car).unwrap_or([0.0, 1.0]);
        [d[0] * 20.0, d[1] * 20.0, climb]
    } else {
        f.heading += 0.05;
        if is_bound("SET_ENTITY_HEADING") {
            call(image, "SET_ENTITY_HEADING", &mut [car[0], car[1], f.heading.to_bits() as u64], 0);
        }
        let r = f.heading.to_radians();
        [-r.sin() * 50.0, r.cos() * 50.0, climb]
    };
    crate::pedpool::set_velocity(image, car, vel);
}

static CHAUFFEUR: Mutex<Option<Chauffeur>> = Mutex::new(None);
/// Since when the driver's seat has been empty with the player as a passenger.
static EMPTY_SEAT_SINCE: Mutex<Option<Instant>> = Mutex::new(None);

/// Every script frame: when the player sits in a vehicle but not in the driver's seat, a
/// bodyguard in that vehicle takes the wheel (moved over if the seat is free for a second)
/// and drives around; a plane or helicopter they fly on the game's autopilot (to the map
/// marker if there is one, see `Flight`). Ends when the player takes the wheel or gets out.
fn chauffeur_tick(image: usize) {
    use crate::natives::{call, is_bound};
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    let mut slot = CHAUFFEUR.lock().unwrap_or_else(|e| e.into_inner());
    // Flying is steered every frame; the rest is looked at four times a second.
    if let Some(ch) = slot.as_mut()
        && let Some(flight) = ch.flight.as_mut()
    {
        fly(image, ch.guard, ch.car, flight);
    }
    {
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        if last.is_some_and(|t| t.elapsed() < Duration::from_millis(250)) {
            return;
        }
        *last = Some(Instant::now());
    }
    let release = |slot: &mut Option<Chauffeur>| {
        if let Some(ch) = slot.take() {
            if is_bound("SET_BLOCKING_OF_NON_TEMPORARY_EVENTS") {
                call(
                    image,
                    "SET_BLOCKING_OF_NON_TEMPORARY_EVENTS",
                    &mut [ch.guard[0], ch.guard[1], 1],
                    0,
                );
            }
            if is_bound("CLEAR_PED_TASKS") {
                call(image, "CLEAR_PED_TASKS", &mut [ch.guard[0], ch.guard[1], 1, 0], 0);
            }
            crate::scan::log("chauffeur: bodyguard off the wheel");
        }
    };
    let (Some(me), Some(car)) = (player_ped_ref(image), player_vehicle_guid(image)) else {
        release(&mut slot);
        *EMPTY_SEAT_SINCE.lock().unwrap_or_else(|e| e.into_inner()) = None;
        return;
    };
    if !is_bound("GET_PED_IN_VEHICLE_SEAT") {
        return;
    }
    let driver = call(image, "GET_PED_IN_VEHICLE_SEAT", &mut [car[0], car[1], u64::MAX >> 32, 0], 2)
        .map(|r| [r[0], r[1]])
        .filter(|d| d[0] != 0 || d[1] != 0);
    if driver == Some(me) {
        release(&mut slot);
        *EMPTY_SEAT_SINCE.lock().unwrap_or_else(|e| e.into_inner()) = None;
        return;
    }
    let guards: Vec<[u64; 2]> = ALLIES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .map(|a| a.0)
        .collect();
    let Some(driver) = driver else {
        // The wheel is free: a bodyguard riding along moves over after a second.
        release(&mut slot);
        let mut since = EMPTY_SEAT_SINCE.lock().unwrap_or_else(|e| e.into_inner());
        let t = *since.get_or_insert_with(Instant::now);
        if t.elapsed() < Duration::from_secs(1) {
            return;
        }
        *since = None;
        if let Some(guard) = guards
            .iter()
            .copied()
            .find(|g| crate::pedpool::vehicle_ped_is_using(image, *g) == Some(car))
        {
            crate::pedpool::seat_ped_in(image, guard, car, -1);
            crate::scan::log("chauffeur: bodyguard moved to the driver's seat");
        }
        return;
    };
    *EMPTY_SEAT_SINCE.lock().unwrap_or_else(|e| e.into_inner()) = None;
    if !guards.contains(&driver) {
        release(&mut slot);
        return;
    }
    if slot.as_ref().is_some_and(|c| c.guard == driver && c.car == car) {
        return;
    }
    release(&mut slot);
    let class = crate::pedpool::entity_model_key_ref(image, car)
        .and_then(crate::vehicles::key)
        .map(|(c, _)| c.name);
    let heli = class == Some("Helicopters");
    let air = heli || class == Some("Planes");
    if is_bound("SET_BLOCKING_OF_NON_TEMPORARY_EVENTS") {
        call(image, "SET_BLOCKING_OF_NON_TEMPORARY_EVENTS", &mut [driver[0], driver[1], 1], 0);
    }
    if is_bound("SET_PED_KEEP_TASK") {
        call(image, "SET_PED_KEEP_TASK", &mut [driver[0], driver[1], 1], 0);
    }
    if is_bound("SET_VEHICLE_ENGINE_ON") {
        call(image, "SET_VEHICLE_ENGINE_ON", &mut [car[0], car[1], 1, 1, 0], 0);
    }
    let flight = if air {
        let start = entity_coords_native(image, car).unwrap_or([0.0; 3]);
        let heading = forward_2d(image, car).map_or(0.0, |d| (-d[0]).atan2(d[1]).to_degrees());
        let dest = flight_dest(image, start, heading, if heli { 120.0 } else { 250.0 });
        let ok = autopilot(image, driver, car, heli, dest);
        crate::scan::log(&format!(
            "chauffeur: bodyguard flies the {} on autopilot (task given: {ok})",
            if heli { "helicopter" } else { "plane" }
        ));
        notify(if waypoint_coords(image).is_some() {
            "bodyguard: flying you to your marker".to_owned()
        } else {
            "bodyguard: flying you around".to_owned()
        });
        Some(Flight { heli, start, since: Instant::now(), dest, push: !ok, heading })
    } else {
        if is_bound("SET_DRIVER_ABILITY") {
            call(image, "SET_DRIVER_ABILITY", &mut [driver[0], driver[1], 1.0f32.to_bits() as u64], 0);
        }
        // 786603: the game's normal careful driving (stops at lights, goes round cars).
        let ok = is_bound("TASK_VEHICLE_DRIVE_WANDER")
            && call(
                image,
                "TASK_VEHICLE_DRIVE_WANDER",
                &mut [driver[0], driver[1], car[0], car[1], 25.0f32.to_bits() as u64, 786_603, 0],
                0,
            )
            .is_some();
        crate::scan::log(&format!("chauffeur: bodyguard drives (task given: {ok})"));
        notify("bodyguard: driving you around".to_owned());
        None
    };
    *slot = Some(Chauffeur { guard: driver, car, flight });
}

/// One explosion at `at`, with the Mayhem page's explosion type and power.
pub(crate) fn boom_at(image: usize, at: [f32; 3]) {
    let mut args = [
        crate::scriptvm::pack_xy(at[0], at[1]),
        at[2].to_bits() as u64,
        boom_type(),
        boom_power().to_bits() as u64,
        1,
        0,
        1.0f32.to_bits() as u64,
    ];
    invoke_slots(image, ADD_EXPLOSION_RVA, &mut args, 0);
}

/// A small pseudo-random number in 0..1 (xorshift on the clock).
pub(crate) fn rand01() -> f32 {
    static SEED: std::sync::atomic::AtomicU64 =
        std::sync::atomic::AtomicU64::new(0x9E37_79B9_7F4A_7C15);
    let mut x = SEED.load(std::sync::atomic::Ordering::Relaxed)
        ^ std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() as u64);
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    SEED.store(x, std::sync::atomic::Ordering::Relaxed);
    (x >> 40) as f32 / (1u64 << 24) as f32
}

/// Explosions on the map marker: one in the middle and eight in a 10 m ring.
fn airstrike(image: usize) -> String {
    let Some(mark) = waypoint_coords(image) else {
        return "airstrike: set a marker on the map first".to_owned();
    };
    let z = if mark[2].abs() > 1.0 {
        mark[2]
    } else {
        player_ped_ref(image)
            .and_then(|me| entity_coords_native(image, me))
            .map_or(mark[2], |p| p[2])
    };
    boom_at(image, [mark[0], mark[1], z]);
    for i in 0..8 {
        let a = i as f32 / 8.0 * std::f32::consts::TAU;
        boom_at(
            image,
            [mark[0] + a.cos() * 10.0, mark[1] + a.sin() * 10.0, z],
        );
    }
    format!("airstrike on the marker ({:.0}, {:.0})", mark[0], mark[1])
}

/// The black hole: its centre and the cars it took when it was switched on.
static HOLE: std::sync::Mutex<Option<([f32; 3], Vec<[u64; 2]>)>> = std::sync::Mutex::new(None);
/// The car nitro pushes while N is held (taken when N goes down).
static NITRO_CAR: std::sync::Mutex<Option<[u64; 2]>> = std::sync::Mutex::new(None);

/// Meteor shower, black hole and nitro, about eight times a second. Car references are made
/// once (when the hole opens, when N goes down), never every tick: making them for many
/// vehicles over and over is what once exhausted the game's reference pool.
fn fx_tick(image: usize) {
    static LAST: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
    {
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        if last.is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(120)) {
            return;
        }
        *last = Some(std::time::Instant::now());
    }
    let (meteor, hole_on, nitro_on, menu_open) = {
        let m = menu::global();
        (
            m.toggle("extras.meteor"),
            m.toggle("extras.blackhole"),
            m.toggle("extras.nitro"),
            m.open,
        )
    };
    let me = player_ped_ref(image);
    let here = me.and_then(|g| entity_coords_native(image, g));

    if meteor && let Some(p) = here {
        let a = rand01() * std::f32::consts::TAU;
        let d = 10.0 + rand01() * 45.0;
        boom_at(image, [p[0] + a.cos() * d, p[1] + a.sin() * d, p[2]]);
    }

    let mut hole = HOLE.lock().unwrap_or_else(|e| e.into_inner());
    if !hole_on {
        *hole = None;
    } else if hole.is_none()
        && let (Some(me), Some(p)) = (me, here)
    {
        let mut args = [me[0], me[1]];
        let f = invoke_slots(image, GET_ENTITY_FORWARD_RVA, &mut args, 2);
        let (fx, fy) = (
            f32::from_bits(f[0] as u32),
            f32::from_bits((f[0] >> 32) as u32),
        );
        let len = (fx * fx + fy * fy).sqrt().max(0.01);
        let centre = [p[0] + fx / len * 25.0, p[1] + fy / len * 25.0, p[2] + 6.0];
        let cars: Vec<[u64; 2]> = crate::pedpool::nearby_vehicle_targets(image, 90.0, 12)
            .into_iter()
            .map(|c| c.0)
            .collect();
        notify(format!("black hole: pulling {} cars", cars.len()));
        *hole = Some((centre, cars));
    }
    if let Some((c, cars)) = hole.as_ref() {
        for car in cars {
            let Some(p) = entity_coords_native(image, *car) else {
                continue;
            };
            let (dx, dy, dz) = (c[0] - p[0], c[1] - p[1], c[2] - p[2]);
            let d = (dx * dx + dy * dy + dz * dz).sqrt().max(0.5);
            let pull = if d > 4.0 { 18.0 } else { 4.0 };
            let vel = [
                dx / d * pull - dy / d * 10.0,
                dy / d * pull + dx / d * 10.0,
                dz / d * pull,
            ];
            crate::pedpool::set_velocity(image, *car, vel);
        }
    }
    drop(hole);

    // Nitro: N held, the menu closed, the game's window in front.
    // SAFETY: a plain key query.
    let n_down = unsafe {
        windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(i32::from(b'N'))
    } < 0;
    let mut car = NITRO_CAR.lock().unwrap_or_else(|e| e.into_inner());
    if nitro_on && n_down && !menu_open && crate::pedpool::ours_in_front() {
        if car.is_none() {
            *car = player_vehicle_guid(image);
        }
        if let Some(v) = *car {
            set_forward_speed(image, v, 60.0);
        }
    } else {
        *car = None;
    }
}
pub fn script_thread_tick(image: usize) {
    if image == 0 {
        return;
    }
    squad_tick(image);
    gang_tick(image);
    fight_tick(image);
    defend_tick(image);
    chauffeur_tick(image);
    switch_seat_tick(image);
    crate::gadgets::physgun_tick(image);
    crate::gadgets::headpop_tick(image);
    crate::gadgets::supes_tick(image);
    crate::gadgets::skydive_tick(image);
    crate::gadgets::sky_jet_tick(image);
    crate::gadgets::crusher_tick(image);
    crate::gadgets::freeze_time_tick(image);
    crate::esp::script_thread_tick(image);
    crate::gadgets::floor_tick(image);
    crate::gadgets::world_tick(image);
    crate::gadgets::gauntlet_tick(image);
    return_hidden_hitters(image);
    crate::gadgets::fun_tick(image);
    if PENDING_FLAG.swap(false, Ordering::AcqRel) {
        let request = match PENDING.lock() {
            Ok(mut slot) => slot.take(),
            Err(_) => None,
        };
        if let Some(request) = request {
            let line = run(image, request);
            crate::scan::log(&format!("extras: {line}"));
            if matches!(request, Request::Body(_)) {
                menu::set_readout("extras.body.status", line.clone());
            }
            menu::set_readout("extras.status", line.clone());
            notify(line);
        }
    }
    expire_timers();
    hold_move_rate(image);
    fx_tick(image);
    bullet_power_tick(image);
    crate::fun::script_thread_tick(image);
    crate::fun2::script_thread_tick(image);
    crate::fun3::script_thread_tick(image);
    crate::grenade::script_thread_tick(image);
    hold_switches(image);
}

/// Fast run, on every script tick. `SET_PED_MOVE_RATE_OVERRIDE` lasts one frame
/// in this engine's script API, so a single call at the switch (upstream's way)
/// was gone before the player took a step. While a rate other than 1x is wanted
/// it is asked again each tick; once it goes back to 1x it is asked once more.
fn hold_move_rate(image: usize) {
    let (fast, rate) = {
        let menu = menu::global();
        (menu.toggle("extras.fastrun"), move_rate(&menu))
    };
    let want_rate = if let Some(flying) = crate::pedpool::noclip_walk_rate() {
        flying
    } else if fast {
        rate
    } else if timed_active(Timed::Sprint) {
        1.6
    } else {
        1.0
    };
    let bits = want_rate.to_bits();
    let normal = 1.0f32.to_bits();
    if bits == normal && APPLIED_RATE.swap(normal, Ordering::AcqRel) == normal {
        return;
    }
    let Some(ped) = player_ped_ref(image) else {
        return;
    };
    APPLIED_RATE.store(bits, Ordering::Release);
    let mut args = [ped[0], ped[1], u64::from(bits)];
    invoke_slots(image, SET_PED_MOVE_RATE_RVA, &mut args, 0);
}

fn run(image: usize, request: Request) -> String {
    match request {
        Request::Heal => heal(image),
        Request::ClearWanted => clear_wanted(image),
        Request::FixProfile => fix_profile(image),
        Request::Body(shape) => set_body(image, shape),
        Request::Boost => boost(image),
        Request::Flip => flip(image),
        Request::ShutDoors => shut_doors(image),
        Request::KnockWindows => knock_windows(image),
        Request::TimeScale(scale) => {
            set_time_scale(image, scale);
            format!("time scale: {scale:.2}x")
        }
        Request::ClearArea(radius) => clear_area(image, radius),
        Request::ExplodeAhead => explode_ahead(image),
        Request::ExplodePeds(radius) => explode_peds(image, radius),
        Request::PopHeads(radius) => pop_heads(image, radius),
        Request::Dismember(radius) => dismember(image, radius),
        Request::NextPopWeapon => next_pop_weapon(image),
        Request::Headshots(radius) => headshot_everyone(image, radius, false),
        Request::HeadshotTest(radius) => headshot_everyone(image, radius, true),
        Request::DropCars(radius) => drop_cars_on_people(image, radius),
        Request::ExplosionRing => explosion_ring(image),
        Request::PeopleVisible(radius, on) => set_people_visible(image, radius, on),
        Request::RepairAll => repair_all(image),
        Request::HopCar => hop_car(image),
        Request::SaveModel => save_nearest_model(image),
        Request::SpawnSaved => spawn_saved_model(image),
        Request::Airstrike => airstrike(image),
        Request::GangWar => {
            start_fight();
            SQUAD_LEFT.store(3, std::sync::atomic::Ordering::Release);
            GANG_LEFT.store(4, std::sync::atomic::Ordering::Release);
            "gang war: your squad of 3, then 4 enemies 15 m ahead".to_owned()
        }
        Request::Squad => {
            SQUAD_LEFT.store(3, std::sync::atomic::Ordering::Release);
            "bodyguard squad: 3 on the way".to_owned()
        }
        Request::LaunchMe => launch_me(image),
        Request::LaunchCars(radius) => launch_cars(image, radius),
        Request::ExplodeCars(radius) => explode_cars(image, radius),
        Request::KillPeds(radius) => kill_peds(image, radius),
        Request::TeleportForward => teleport_forward(image),
        Request::RainPeople(radius) => rain_people(image, radius),
        Request::BringPeople(radius) => bring_people(image, radius),
        Request::CarRain(radius) => car_rain(image, radius),
        Request::Timed(kind) => start_timed(kind),
        Request::RandomWeather => {
            invoke_slots(image, SET_RANDOM_WEATHER_RVA, &mut [], 0);
            "chaos: random weather".to_owned()
        }
        Request::TeleportWaypoint => teleport_waypoint(image),
        Request::TeleportObjective => crate::gadgets::teleport_objective(image),
    }
}

fn heal(image: usize) -> String {
    let Some(ped) = player_ped_ref(image) else {
        return "heal: no player ped yet".to_owned();
    };
    let mut args = [ped[0], ped[1], 1];
    let max = invoke_slots(image, GET_ENTITY_MAX_HEALTH_RVA, &mut args, 1)[0] as i32;
    let health = if max > 0 { max } else { 200 };
    let mut args = [ped[0], ped[1], health as u64, 0, 0, 0, 0];
    invoke_slots(image, SET_ENTITY_HEALTH_RVA, &mut args, 0);
    let mut args = [ped[0], ped[1]];
    let after = invoke_slots(image, GET_ENTITY_HEALTH_RVA, &mut args, 1)[0];
    format!("healed to {health} (reads {after})")
}

fn clear_wanted(image: usize) -> String {
    let Some(ped) = player_ped_ref(image) else {
        return "wanted: no player ped yet".to_owned();
    };
    let mut args = [ped[0], ped[1]];
    let before = invoke_slots(image, GET_PLAYER_WANTED_LEVEL_RVA, &mut args, 1)[0];
    let mut args = [ped[0], ped[1]];
    invoke_slots(image, CLEAR_PLAYER_WANTED_LEVEL_RVA, &mut args, 0);
    let mut args = [ped[0], ped[1]];
    let after = invoke_slots(image, GET_PLAYER_WANTED_LEVEL_RVA, &mut args, 1)[0];
    format!("wanted {before} -> {after}")
}

/// A body the protagonist can be given in one press: the game's weight and muscle ranks
/// (attributes 14 and 29, normally 0 to 100, the ones working out and eating move).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BodyShape {
    Skinny,
    Normal,
    Buff,
    Hulk,
}

impl BodyShape {
    const ALL: [BodyShape; 4] = [Self::Skinny, Self::Normal, Self::Buff, Self::Hulk];

    fn action(self) -> &'static str {
        match self {
            Self::Skinny => "extras.body.skinny",
            Self::Normal => "extras.body.normal",
            Self::Buff => "extras.body.buff",
            Self::Hulk => "extras.body.hulk",
        }
    }

    /// (weight, muscle).
    fn ranks(self) -> (u32, u32) {
        match self {
            Self::Skinny => (0, 0),
            Self::Normal => (50, 50),
            Self::Buff => (35, 100),
            // Past the game's own 100: what the game keeps is read back and shown.
            Self::Hulk => (100, 100),
        }
    }
}

const ATTR_WEIGHT: u64 = 14;
const ATTR_MUSCLE: u64 = 29;

fn body_rank(image: usize, ped: [u64; 2], attr: u64) -> Option<u32> {
    let mut args = [ped[0], ped[1], attr];
    match crate::natives::call_guarded(image, "GET_ATTRIBUTE_RANK", &mut args, 1) {
        Ok(Some(ret)) => Some(ret[0] as u32),
        _ => None,
    }
}

/// Sets the protagonist's weight and muscle ranks, then reads back what the game kept.
fn set_body(image: usize, shape: BodyShape) -> String {
    let Some(ped) = player_ped_ref(image) else {
        return "body: no player ped yet".to_owned();
    };
    if !crate::natives::is_bound("SET_ATTRIBUTE_BASE_RANK") {
        return "body: the body setter was not found in this game build".to_owned();
    }
    let (weight, muscle) = shape.ranks();
    for (attr, rank) in [(ATTR_WEIGHT, weight), (ATTR_MUSCLE, muscle)] {
        let mut args = [ped[0], ped[1], attr, u64::from(rank)];
        if crate::natives::call_guarded(image, "SET_ATTRIBUTE_BASE_RANK", &mut args, 0).is_err() {
            return "body: the game refused the change".to_owned();
        }
    }
    let refreshed = refresh_body(image, ped);
    let show = |v: Option<u32>| v.map_or("?".to_owned(), |v| v.to_string());
    format!(
        "body {:?}: weight {}, muscle {} ({refreshed})",
        shape,
        show(body_rank(image, ped, ATTR_WEIGHT)),
        show(body_rank(image, ped, ATTR_MUSCLE))
    )
}

/// Asks the game to rebuild the player's look so new ranks show now, not at the next
/// load: the character's own outfit put back on, then a ped variation update. Each step
/// is guarded and skipped when its native is not in this build; the answer names what ran.
fn refresh_body(image: usize, ped: [u64; 2]) -> String {
    use crate::natives::{call_guarded, is_bound};
    let mut done: Vec<&str> = Vec::new();
    if is_bound("_GET_PERSCHAR_INDEX_FROM_PED_INDEX") && is_bound("_GET_PERSCHAR_OUTFIT") && is_bound("_SET_PERSCHAR_OUTFIT") {
        if let Ok(Some(r)) = call_guarded(image, "_GET_PERSCHAR_INDEX_FROM_PED_INDEX", &mut [ped[0], ped[1]], 1) {
            let index = r[0] & 0xFFFF_FFFF;
            if index != 0xFFFF_FFFF {
                if let Ok(Some(o)) = call_guarded(image, "_GET_PERSCHAR_OUTFIT", &mut [index], 1) {
                    let outfit = o[0] & 0xFFFF_FFFF;
                    if outfit != 0xFFFF_FFFF && call_guarded(image, "_SET_PERSCHAR_OUTFIT", &mut [index, outfit], 0).is_ok() {
                        done.push("outfit re-applied");
                    }
                }
            }
        }
    }
    if is_bound("_UPDATE_PED_VARIATION") {
        let mut args = [ped[0], ped[1], 0, 1, 1, 1, 0];
        if call_guarded(image, "_UPDATE_PED_VARIATION", &mut args, 0).is_ok() {
            done.push("look updated");
        }
    }
    if done.is_empty() {
        "no live refresh in this build; shows after a save reload".to_owned()
    } else {
        done.join(", ")
    }
}

/// Wipes the player's criminal profile clean: the stars, every open police report, and
/// the wanted difficulty the game has built up against you. Each step is a game native;
/// one that did not bind in this build, or faults, is skipped and named in the status.
fn fix_profile(image: usize) -> String {
    let Some(ped) = player_ped_ref(image) else {
        return "criminal profile: no player ped yet".to_owned();
    };
    let mut args = [ped[0], ped[1]];
    invoke_slots(image, CLEAR_PLAYER_WANTED_LEVEL_RVA, &mut args, 0);
    let mut skipped: Vec<&str> = Vec::new();
    for (name, takes_player) in [
        ("CANCEL_ALL_POLICE_REPORTS", false),
        ("RESET_WANTED_LEVEL_DIFFICULTY", true),
    ] {
        let mut args = [ped[0], ped[1]];
        let args: &mut [u64] = if takes_player { &mut args } else { &mut [] };
        if !matches!(crate::natives::call_guarded(image, name, args, 0), Ok(Some(_))) {
            skipped.push(name);
        }
    }
    let mut args = [ped[0], ped[1]];
    let after = invoke_slots(image, GET_PLAYER_WANTED_LEVEL_RVA, &mut args, 1)[0];
    if skipped.is_empty() {
        format!("criminal profile wiped: wanted {after}, reports cancelled, difficulty reset")
    } else {
        format!("criminal profile: wanted {after}; not available here: {}", skipped.join(", "))
    }
}

/// `SET_VEHICLE_FORWARD_SPEED` on a vehicle reference (a plane spawned in the air).
pub(crate) fn set_forward_speed(image: usize, vehicle: [u64; 2], speed: f32) {
    let mut args = [vehicle[0], vehicle[1], speed.to_bits() as u64, 0];
    invoke_slots(image, SET_VEHICLE_FORWARD_SPEED_RVA, &mut args, 0);
}

fn boost(image: usize) -> String {
    let Some(vehicle) = player_vehicle_guid(image) else {
        return "boost: get in a vehicle first".to_owned();
    };
    let mut args = [vehicle[0], vehicle[1], 40.0f32.to_bits() as u64, 0];
    invoke_slots(image, SET_VEHICLE_FORWARD_SPEED_RVA, &mut args, 0);
    "boost: 40 m/s".to_owned()
}

fn flip(image: usize) -> String {
    let Some(vehicle) = player_vehicle_guid(image) else {
        return "flip: get in a vehicle first".to_owned();
    };
    let mut args = [vehicle[0], vehicle[1], 1, 0, 0];
    let ok = invoke_slots(image, SET_VEHICLE_ON_GROUND_RVA, &mut args, 1)[0] & 0xFF;
    if ok != 0 {
        "flip: back on its wheels".to_owned()
    } else {
        "flip: the game refused".to_owned()
    }
}

fn shut_doors(image: usize) -> String {
    let Some(vehicle) = player_vehicle_guid(image) else {
        return "doors: get in a vehicle first".to_owned();
    };
    let mut args = [vehicle[0], vehicle[1], 1];
    invoke_slots(image, SET_VEHICLE_DOORS_SHUT_RVA, &mut args, 0);
    "doors: shut".to_owned()
}

fn knock_windows(image: usize) -> String {
    let Some(vehicle) = player_vehicle_guid(image) else {
        return "windows: get in a vehicle first".to_owned();
    };
    for window in 0..6u64 {
        let mut args = [vehicle[0], vehicle[1], window];
        invoke_slots(image, REMOVE_VEHICLE_WINDOW_RVA, &mut args, 0);
    }
    "windows: knocked out".to_owned()
}

fn clear_area(image: usize, radius: f32) -> String {
    // Off: right after CLEAR_AREA the game stopped on its own assertion (ud2 at +0x21b9c40,
    // 2026-12-01 08:07). Not called until its flags are understood.
    if radius >= 0.0 {
        return "clear area: off for now (it crashed the game)".to_owned();
    }
    let Some(ped) = player_ped_ref(image) else {
        return "clear area: no player ped yet".to_owned();
    };
    let Some(pos) = entity_coords_native(image, ped) else {
        return "clear area: no position".to_owned();
    };
    let mut args = [
        crate::scriptvm::pack_xy(pos[0], pos[1]),
        pos[2].to_bits() as u64,
        radius.to_bits() as u64,
        CLEAR_AREA_MASK,
    ];
    invoke_slots(image, CLEAR_AREA_RVA, &mut args, 0);
    format!("cleared {radius:.0} m around you")
}

/// Blows up the peds around the player: an explosion on each within the World page's radius
/// (at most 16, none within 6 m of the player, so the blasts spare the player). The same
/// `ADD_EXPLOSION` call as "Explosion ahead".
/// Pops the heads of the people around the player (`EXPLODE_PED_HEAD`, bound by id; up to 24
/// within the World page's radius). Does nothing when that native was not found.
/// Throws the player's vehicle up at 35 m/s.
fn launch_me(image: usize) -> String {
    if let Some(car) = player_vehicle_guid(image) {
        crate::pedpool::set_velocity(image, car, [0.0, 0.0, 35.0]);
        return "launch: up you go".to_owned();
    }
    // On foot it does nothing: a velocity push is undone by the walk animation, and
    // SET_ENTITY_COORDS_NO_OFFSET with a person put into mid-air never returned (the game
    // froze, 2026-12-01 08:19; the same as no-clip's old freeze).
    "launch: get in a vehicle first".to_owned()
}

/// Moves the player (or the player's vehicle) 10 m ahead.
fn teleport_forward(image: usize) -> String {
    let Some(me) = player_vehicle_guid(image).or_else(|| player_ped_ref(image)) else {
        return "teleport: no player yet".to_owned();
    };
    let Some(at) = entity_coords_native(image, me) else {
        return "teleport: no position".to_owned();
    };
    let mut args = [me[0], me[1]];
    let forward = invoke_slots(image, GET_ENTITY_FORWARD_RVA, &mut args, 2);
    let fx = f32::from_bits(forward[0] as u32);
    let fy = f32::from_bits((forward[0] >> 32) as u32);
    let len = (fx * fx + fy * fy).sqrt();
    if !(len > 0.01) {
        return "teleport: no heading".to_owned();
    }
    crate::pedpool::teleport_entity(
        image,
        me,
        [at[0] + fx / len * 10.0, at[1] + fy / len * 10.0, at[2]],
    );
    "teleport: 10 m ahead".to_owned()
}

/// The people around the player as references with their positions (up to `max`).
fn people_near(image: usize, radius: f32, max: usize) -> Vec<([u64; 2], [f32; 3])> {
    crate::pedpool::nearby_peds(image, radius, max)
        .into_iter()
        .filter_map(|ped| {
            let guid = crate::pedpool::guid_of(image, ped)?;
            Some((guid, entity_coords_native(image, guid)?))
        })
        .collect()
}

/// Off: putting a person into mid-air with SET_ENTITY_COORDS_NO_OFFSET froze the game.
#[allow(dead_code)]
fn rain_people(image: usize, radius: f32) -> String {
    let people = people_near(image, radius, 24);
    for (guid, at) in &people {
        warp_entity_ref_no_offset(image, *guid, [at[0], at[1], at[2] + 40.0]);
    }
    format!("rain people: {} within {radius:.0} m", people.len())
}

/// Eight explosions in a 12 m ring around the player.
fn explosion_ring(image: usize) -> String {
    let Some(me) = player_ped_ref(image) else {
        return "ring: no player yet".to_owned();
    };
    let Some(c) = entity_coords_native(image, me) else {
        return "ring: no position".to_owned();
    };
    for i in 0..8 {
        let a = i as f32 / 8.0 * std::f32::consts::TAU;
        let mut args = [
            crate::scriptvm::pack_xy(c[0] + a.cos() * 12.0, c[1] + a.sin() * 12.0),
            c[2].to_bits() as u64,
            boom_type(),
            boom_power().to_bits() as u64,
            1,
            0,
            1.0f32.to_bits() as u64,
        ];
        invoke_slots(image, ADD_EXPLOSION_RVA, &mut args, 0);
    }
    "explosion ring: 8 around you".to_owned()
}

/// Hides or shows the people around the player (the Invisible switch's call, on them).
fn set_people_visible(image: usize, radius: f32, visible: bool) -> String {
    let people = people_near(image, radius, 24);
    for (guid, _) in &people {
        let mut args = [guid[0], guid[1], u64::from(visible)];
        invoke_slots(image, SET_ENTITY_VISIBLE_RVA, &mut args, 0);
    }
    format!(
        "{} {} people",
        if visible { "showed" } else { "hid" },
        people.len()
    )
}

/// Repairs and washes the player's vehicle and up to 12 around it.
fn repair_all(image: usize) -> String {
    let mut cars: Vec<[u64; 2]> = crate::pedpool::nearby_vehicle_targets(image, 80.0, 12)
        .into_iter()
        .map(|c| c.0)
        .collect();
    if let Some(mine) = player_vehicle_guid(image) {
        cars.push(mine);
    }
    for car in &cars {
        crate::pedpool::repair_vehicle_ref(image, *car);
    }
    format!("repaired {} cars", cars.len())
}

/// A quick hop of the player's vehicle (12 m/s up).
fn hop_car(image: usize) -> String {
    let Some(car) = player_vehicle_guid(image) else {
        return "hop: get in a vehicle first".to_owned();
    };
    crate::pedpool::set_velocity(image, car, [0.0, 0.0, 12.0]);
    "hop!".to_owned()
}

/// The model saved by "Save nearest model" (`saved-model.txt` in the menu's folder).
fn saved_model_path() -> std::path::PathBuf {
    menu::root_dir().join("saved-model.txt")
}

/// Saves the model of the nearest person or animal, to spawn it anywhere later.
fn save_nearest_model(image: usize) -> String {
    let Some(ped) = crate::pedpool::nearby_peds(image, 120.0, 1)
        .into_iter()
        .next()
    else {
        return "save model: nobody within 120 m".to_owned();
    };
    let Some(key) = crate::pedpool::entity_model_key(image, ped) else {
        return "save model: its model could not be read".to_owned();
    };
    if std::fs::write(saved_model_path(), format!("{key:#018X}\n")).is_err() {
        return "save model: could not write the file".to_owned();
    }
    menu::set_readout("extras.model.saved", format!("{key:#018X}"));
    format!("saved model {key:#018X}")
}

/// Spawns the saved model in front of the player (the same spawn as "copy nearest ped").
fn spawn_saved_model(image: usize) -> String {
    let key = std::fs::read_to_string(saved_model_path())
        .ok()
        .and_then(|s| {
            u64::from_str_radix(
                s.trim().trim_start_matches("0x").trim_start_matches("0X"),
                16,
            )
            .ok()
        });
    let Some(key) = key.filter(|k| *k != 0) else {
        return "spawn saved: save a model first".to_owned();
    };
    let Some((pos, heading)) = crate::pedpool::player_spawn_pose(image, 4.0) else {
        return "spawn saved: no player position".to_owned();
    };
    crate::scriptvm::start_spawn(
        image,
        crate::scriptvm::SpawnKind::Ped,
        format!("saved model {key:#018X}"),
        key,
        pos,
        heading,
    )
}

/// Brings the people around the player into a ring 3 m around the player.
fn bring_people(image: usize, radius: f32) -> String {
    let Some(me) = player_ped_ref(image) else {
        return "bring: no player yet".to_owned();
    };
    let Some(center) = entity_coords_native(image, me) else {
        return "bring: no position".to_owned();
    };
    let people = people_near(image, radius, 16);
    let n = people.len().max(1) as f32;
    for (i, (guid, _)) in people.iter().enumerate() {
        let a = i as f32 / n * std::f32::consts::TAU;
        warp_entity_ref_no_offset(
            image,
            *guid,
            [
                center[0] + a.cos() * 3.0,
                center[1] + a.sin() * 3.0,
                center[2],
            ],
        );
    }
    format!("bring: {} people to you", people.len())
}

/// Drops the vehicles around the player from 25 m up, in a ring 8 m around the player.
fn car_rain(image: usize, radius: f32) -> String {
    let Some(me) = player_ped_ref(image) else {
        return "car rain: no player yet".to_owned();
    };
    let Some(center) = entity_coords_native(image, me) else {
        return "car rain: no position".to_owned();
    };
    let cars = crate::pedpool::nearby_vehicle_targets(image, radius, 12);
    let n = cars.len().max(1) as f32;
    for (i, (guid, _)) in cars.iter().enumerate() {
        let a = i as f32 / n * std::f32::consts::TAU;
        warp_entity_ref_no_offset(
            image,
            *guid,
            [
                center[0] + a.cos() * 8.0,
                center[1] + a.sin() * 8.0,
                center[2] + 25.0,
            ],
        );
    }
    format!("car rain: {} cars", cars.len())
}
/// Sends the vehicles around the player flying (up to 12 within the radius).
fn launch_cars(image: usize, radius: f32) -> String {
    let cars = crate::pedpool::nearby_vehicle_targets(image, radius, 12);
    for (guid, _) in &cars {
        crate::pedpool::set_velocity(image, *guid, [0.0, 0.0, 25.0]);
    }
    format!("launch cars: {} within {radius:.0} m", cars.len())
}

/// An explosion on each vehicle around the player (up to 12 within the radius).
fn explode_cars(image: usize, radius: f32) -> String {
    let cars = crate::pedpool::nearby_vehicle_targets(image, radius, 12);
    for (_, at) in &cars {
        let mut args = [
            crate::scriptvm::pack_xy(at[0], at[1]),
            at[2].to_bits() as u64,
            boom_type(),
            boom_power().to_bits() as u64,
            1,
            0,
            1.0f32.to_bits() as u64,
        ];
        invoke_slots(image, ADD_EXPLOSION_RVA, &mut args, 0);
    }
    format!("blow up cars: {} within {radius:.0} m", cars.len())
}

/// Health to zero for the people around the player (up to 24 within the radius).
fn kill_peds(image: usize, radius: f32) -> String {
    let mut killed = 0;
    let mut skipped = 0;
    for ped in crate::pedpool::nearby_peds(image, radius, 24) {
        let Some(guid) = crate::pedpool::guid_of(image, ped) else {
            continue;
        };
        // Already dead (an explosion's victims): killing a body again sends the game's death
        // code after a ped it has let go of, and it crashes reading a null pointer.
        let mut args = [guid[0], guid[1]];
        if invoke_slots(image, GET_ENTITY_HEALTH_RVA, &mut args, 1)[0] as i32 <= 0 {
            continue;
        }
        if !safe_to_kill(image, guid) {
            skipped += 1;
            continue;
        }
        let mut args = [guid[0], guid[1], 0, 0, 0, 0, 0];
        invoke_slots(image, SET_ENTITY_HEALTH_RVA, &mut args, 0);
        killed += 1;
    }
    format!("kill nearby: {killed} within {radius:.0} m ({skipped} left alone)")
}

/// Whether the game's death code can likely take `ped` now. Kill nearby once took the game down
/// with a null read inside SET_ENTITY_HEALTH; the suspects are peds at the wheel (a far
/// car's driver has no physics of its own) and peds whose body is not streamed in yet,
/// so those are left alone. A check that is not bound counts as passed.
pub(crate) fn safe_to_kill(image: usize, ped: [u64; 2]) -> bool {
    use crate::natives::call;
    let yes = |r: Option<[u64; 4]>, default: bool| r.map_or(default, |r| r[0] & 0xFF != 0);
    !yes(
        call(image, "IS_PED_IN_ANY_VEHICLE", &mut [ped[0], ped[1], 0], 1),
        false,
    ) && yes(
        call(image, "DOES_ENTITY_HAVE_DRAWABLE", &mut [ped[0], ped[1]], 1),
        true,
    ) && yes(
        call(image, "IS_PED_READY_TO_RENDER", &mut [ped[0], ped[1]], 1),
        true,
    )
}

/// Which carried weapon Pop heads credits (`extras.pop.cycle` steps it). The game picks how
/// a head death looks from the weapon: credited to a pistol the ped just drops; the shotgun's
/// id in this game is not known, so the player steps through what they carry.
static POP_WEAPON: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// The weapon Pop heads uses now, and its place among those carried.
fn pop_weapon(image: usize) -> Option<(u32, usize, usize)> {
    let carried = crate::weapons::carried_weapons(image);
    if carried.is_empty() {
        return None;
    }
    let at = POP_WEAPON.load(std::sync::atomic::Ordering::Relaxed) % carried.len();
    Some((carried[at], at + 1, carried.len()))
}

/// Steps Pop heads to the next carried weapon and shows it.
fn next_pop_weapon(image: usize) -> String {
    POP_WEAPON.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let line = match pop_weapon(image) {
        Some((hash, at, of)) => format!("weapon {at} of {of} (0x{hash:08X})"),
        None => "no weapons carried: give a loadout first".to_owned(),
    };
    menu::set_readout("extras.pop.weapon", line.clone());
    format!("pop heads: {line}")
}

/// Fires real bullets into the heads of the people around the player: six each, from 0.3 m, silent and unseen,
/// with the Pop heads weapon, credited to the player (`SHOOT_SINGLE_BULLET_BETWEEN_COORDS`,
/// bound by id). Gore in this game builds up from bullet hits on the head (a pistol popped a
/// head after five), which a kill call such as EXPLODE_PED_HEAD never makes.
#[allow(dead_code)]
fn headshot_everyone(image: usize, radius: f32, test: bool) -> String {
    if !crate::natives::is_bound("SHOOT_SINGLE_BULLET_BETWEEN_COORDS") {
        return "headshots: the bullet function was not found in this build".to_owned();
    }
    let Some(me) = player_ped_ref(image) else {
        return "headshots: no player yet".to_owned();
    };
    let Some(mine) = entity_coords_native(image, me) else {
        return "headshots: no position".to_owned();
    };
    let Some(weapon) = pop_weapon(image)
        .map(|w| w.0)
        .or_else(|| crate::weapons::player_best_weapon(image))
    else {
        return "headshots: carry a gun first".to_owned();
    };
    let people = people_near(image, radius, if test { 1 } else { 12 });
    let (back, shots, quiet) = if test {
        (2.0, 3, false)
    } else {
        (0.3, 6, true)
    };
    let mut fired = 0;
    for (_, at) in &people {
        let head = [at[0], at[1], at[2] + 0.65];
        let (dx, dy) = (head[0] - mine[0], head[1] - mine[1]);
        let len = (dx * dx + dy * dy).sqrt().max(0.01);
        let from = [
            head[0] - dx / len * back,
            head[1] - dy / len * back,
            head[2],
        ];
        for _ in 0..shots {
            let mut args = [
                crate::scriptvm::pack_xy(from[0], from[1]),
                from[2].to_bits() as u64,
                crate::scriptvm::pack_xy(head[0], head[1]),
                head[2].to_bits() as u64,
                100,
                1,
                u64::from(weapon),
                me[0],
                me[1],
                u64::from(!quiet),
                (-1.0f32).to_bits() as u64,
                u64::from(quiet),
            ];
            if crate::natives::call(image, "SHOOT_SINGLE_BULLET_BETWEEN_COORDS", &mut args, 0)
                .is_some()
            {
                fired += 1;
            }
        }
    }
    crate::scan::log(&format!(
        "headshots{}: {fired} bullets at {} people, weapon 0x{weapon:08X}, from {back} m",
        if test { " (visible test)" } else { "" },
        people.len()
    ));
    format!("headshots: {fired} bullets at {} people", people.len())
}
fn pop_heads(image: usize, radius: f32) -> String {
    // The weapon the game credits: a pump shotgun, by its joaat name.
    let weapon = "weapon_pumpshotgun".bytes().fold(0u32, |mut h, c| {
        h = h.wrapping_add(u32::from(c));
        h = h.wrapping_add(h << 10);
        h ^ (h >> 6)
    });
    let weapon = {
        let mut h = weapon.wrapping_add(weapon << 3);
        h ^= h >> 11;
        h.wrapping_add(h << 15)
    };
    // The weapon the player carries: a weapon id the game knows. The pump shotgun's hash
    // (a name from older games) did nothing.
    let weapon = pop_weapon(image)
        .map(|w| w.0)
        .or_else(|| crate::weapons::player_best_weapon(image))
        .unwrap_or(weapon);
    use crate::natives::{call, is_bound};
    // Gunshot damage on the head bone, credited to the player and their gun
    // (APPLY_DAMAGE_TO_PED: ped, damage, armour first, source, weapon, bone): the head-hit
    // gore builds up from such hits (a pistol popped a head after five), which a plain kill
    // never makes. Eight hits of 60, the head by its bone tag (31086 in this engine's
    // games), checked to exist on each person first.
    if !is_bound("APPLY_DAMAGE_TO_PED") {
        return "pop heads: the damage function was not found in this build (scan.log says why)"
            .to_owned();
    }
    let Some(me) = player_ped_ref(image) else {
        return "pop heads: no player yet".to_owned();
    };
    let people: Vec<[u64; 2]> = crate::pedpool::nearby_peds(image, radius, 24)
        .into_iter()
        .filter_map(|ped| crate::pedpool::guid_of(image, ped))
        .filter(|g| *g != me)
        .collect();
    // The head bone: 31086 (the old engine's tag) is not this game's (every body said it
    // has no such bone). Learned instead from the game itself: anyone the player shot in
    // the head has it as their last damaged bone (GET_PED_LAST_DAMAGE_BONE), saved to
    // head-bone.txt for later; else the bone named SKEL_Head (GET_ENTITY_BONE_INDEX_BY_NAME).
    let learned = learn_head_bone(image, &people);
    let by_name = |guid: [u64; 2]| {
        is_bound("GET_ENTITY_BONE_INDEX_BY_NAME")
            .then(|| {
                call(
                    image,
                    "GET_ENTITY_BONE_INDEX_BY_NAME",
                    &mut [guid[0], guid[1], u64::from(joaat("SKEL_Head"))],
                    1,
                )
            })
            .flatten()
            .map(|r| r[0] as u32 as i32)
            .filter(|i| *i >= 0)
    };
    let mut popped = 0;
    let mut no_head = 0;
    let mut first = None;
    for guid in &people {
        // The head by its name hash, as this game names bones (what a hit records was a body
        // bone: 0x8133F919, learned 2026-12-02). The index by name is only looked at.
        let _ = by_name(*guid);
        let Some(bone) = Some(joaat("SKEL_Head")) else {
            no_head += 1;
            continue;
        };
        for _ in 0..8 {
            call(
                image,
                "APPLY_DAMAGE_TO_PED",
                &mut [
                    guid[0],
                    guid[1],
                    60,
                    0,
                    me[0],
                    me[1],
                    u64::from(weapon),
                    u64::from(bone),
                ],
                0,
            );
        }
        popped += 1;
        first.get_or_insert(bone);
    }
    let source = format!("SKEL_Head by name; last hit bones read: {learned:?}");
    crate::scan::log(&format!(
        "pop heads: bone {first:?} ({source}), weapon 0x{weapon:08X}, {popped} hit, {no_head} without the bone"
    ));
    let hint = "";
    format!(
        "pop heads: {popped} within {radius:.0} m{}{hint}",
        if no_head > 0 {
            format!(" ({no_head} without a head bone)")
        } else {
            String::new()
        }
    )
}

/// Dismember's ways (`extras.dismember.how`), each tried on its own so one that does nothing
/// (or worse) leaves the others usable.
const DISMEMBER_HOW: &[&str] = &[
    "Head pop",
    "Shotgun blast",
    "Unseen car",
    "Force blow",
    "Explode head",
    "Head shots",
    "Grenade",
    "Break apart",
];

/// Tries to break the people around the player apart, by the chosen way:
/// - Head shots: head hits counted 100 times harder (_SET_PED_HEADSHOT_DAMAGE_MULTIPLIER),
///   the body's fragments allowed to break (SET_DISABLE_FRAG_DAMAGE off), then gunshot
///   damage on the head bone (as Pop heads).
/// - Explode head: EXPLODE_PED_HEAD with each gun the player carries in turn; the game pops
///   a head only for weapons made to (a sniper rifle in this engine's older games).
/// - Break apart: fragments allowed to break, then every fragment bone broken
///   (BREAK_ALL_OBJECT_FRAGMENT_BONES): made for breakable objects; bodies are fragments too.
/// What each did is logged.
fn dismember(image: usize, radius: f32) -> String {
    use crate::natives::{call, is_bound};
    let how = menu::choice("extras.dismember.how")
        .unwrap_or("Head pop")
        .to_owned();
    let Some(me) = player_ped_ref(image) else {
        return "dismember: no player yet".to_owned();
    };
    let people: Vec<[u64; 2]> = crate::pedpool::nearby_peds(image, radius, 16)
        .into_iter()
        .filter_map(|ped| crate::pedpool::guid_of(image, ped))
        .filter(|g| *g != me)
        .collect();
    if people.is_empty() {
        return format!("dismember: nobody within {radius:.0} m");
    }
    let allow_breaking = |g: [u64; 2]| {
        if is_bound("SET_DISABLE_FRAG_DAMAGE") {
            call(image, "SET_DISABLE_FRAG_DAMAGE", &mut [g[0], g[1], 0], 0);
        }
    };
    let mut done = 0;
    match how.as_str() {
        "Head pop" => return dismember_by_head_pop(image, me, &people),
        "Shotgun blast" => return dismember_by_shotgun(image, me, &people),
        "Unseen car" => return dismember_by_unseen_car(image, me, &people),
        "Force blow" => return dismember_by_force(image, me, &people),
        "Grenade" => {
            let Some(mine) = entity_coords_native(image, me) else {
                return "dismember: no position".to_owned();
            };
            let kind = crate::grenade::kind();
            for g in &people {
                if is_ally(*g) {
                    continue;
                }
                let Some(at) = entity_coords_native(image, *g) else {
                    continue;
                };
                let away = ((at[0] - mine[0]).powi(2)
                    + (at[1] - mine[1]).powi(2)
                    + (at[2] - mine[2]).powi(2))
                .sqrt();
                if away < 8.0 {
                    continue;
                }
                allow_breaking(*g);
                // On the ground beside their feet, where a thrown grenade lies.
                let mut args = [
                    crate::scriptvm::pack_xy(at[0] + 0.2, at[1]),
                    u64::from((at[2] - 0.8).to_bits()),
                    u64::from(kind.unwrap_or(0)),
                    u64::from(1.0f32.to_bits()),
                    1,
                    0,
                    u64::from(1.0f32.to_bits()),
                ];
                invoke_slots(image, ADD_EXPLOSION_RVA, &mut args, 0);
                done += 1;
            }
            crate::scan::log(&format!(
                "dismember (grenade): {done} people, explosion type {kind:?}"
            ));
            if kind.is_none() {
                return format!(
                    "dismember: {done} grenades of a guessed kind; use Learn grenade first"
                );
            }
        }
        "Explode head" => {
            if !is_bound("EXPLODE_PED_HEAD") {
                return "dismember: the head function was not found in this build".to_owned();
            }
            let guns = crate::weapons::carried_weapons(image);
            if guns.is_empty() {
                return "dismember: carry some guns first (Weapons: give full loadout)".to_owned();
            }
            for g in &people {
                allow_breaking(*g);
                for gun in &guns {
                    call(
                        image,
                        "EXPLODE_PED_HEAD",
                        &mut [g[0], g[1], u64::from(*gun)],
                        0,
                    );
                }
                done += 1;
            }
            crate::scan::log(&format!(
                "dismember (explode head): {done} people, {} guns each",
                guns.len()
            ));
        }
        "Break apart" => {
            if !is_bound("BREAK_ALL_OBJECT_FRAGMENT_BONES") {
                return "dismember: the break function was not found in this build".to_owned();
            }
            for g in &people {
                allow_breaking(*g);
                call(
                    image,
                    "BREAK_ALL_OBJECT_FRAGMENT_BONES",
                    &mut [g[0], g[1]],
                    0,
                );
                done += 1;
            }
            crate::scan::log(&format!("dismember (break apart): {done} people"));
        }
        _ => {
            if !is_bound("APPLY_DAMAGE_TO_PED") {
                return "dismember: the damage function was not found in this build".to_owned();
            }
            let weapon = pop_weapon(image)
                .map(|w| w.0)
                .or_else(|| crate::weapons::player_best_weapon(image))
                .unwrap_or(0);
            let learned = learn_head_bone(image, &people);
            for g in &people {
                allow_breaking(*g);
                if is_bound("_SET_PED_HEADSHOT_DAMAGE_MULTIPLIER") {
                    call(
                        image,
                        "_SET_PED_HEADSHOT_DAMAGE_MULTIPLIER",
                        &mut [g[0], g[1], u64::from(100.0f32.to_bits())],
                        0,
                    );
                }
                // The head by its name hash (see Pop heads).
                let bone = joaat("SKEL_Head");
                for _ in 0..8 {
                    call(
                        image,
                        "APPLY_DAMAGE_TO_PED",
                        &mut [
                            g[0],
                            g[1],
                            100,
                            0,
                            me[0],
                            me[1],
                            u64::from(weapon),
                            u64::from(bone),
                        ],
                        0,
                    );
                }
                done += 1;
            }
            let by_headshot = people
                .iter()
                .filter(|g| {
                    is_bound("_PED_WAS_KILLED_BY_HEADSHOT")
                        && call(image, "_PED_WAS_KILLED_BY_HEADSHOT", &mut [g[0], g[1]], 1)
                            .is_some_and(|r| r[0] & 0xFF != 0)
                })
                .count();
            crate::scan::log(&format!(
                "dismember (head shots): {done} people, bone {learned:?}, weapon 0x{weapon:08X}, {by_headshot} counted as killed by a headshot"
            ));
        }
    }
    format!("dismember ({how}): {done} within {radius:.0} m")
}

/// Direction from the player to `at`, flat.
fn flat_dir_from_player(image: usize, me: [u64; 2], at: [f32; 3]) -> [f32; 3] {
    match entity_coords_native(image, me) {
        Some(m) => {
            let (dx, dy) = (at[0] - m[0], at[1] - m[1]);
            let l = (dx * dx + dy * dy).sqrt().max(0.01);
            [dx / l, dy / l, 0.0]
        }
        None => [0.0, 1.0, 0.0],
    }
}

/// Dismember by shotgun blast: three unseen point-blank rounds of the player's shotgun into
/// each head (one close shotgun blast popped a head in the game). Needs a shotgun carried.
fn dismember_by_shotgun(image: usize, me: [u64; 2], people: &[[u64; 2]]) -> String {
    let Some(shotgun) = crate::gadgets::carried_shotgun(image) else {
        return "dismember: carry a shotgun first (Weapons: Give weapons)".to_owned();
    };
    let mut popped = 0;
    for g in people
        .iter()
        .filter(|g| !is_ally(**g) && **g != me)
        .take(16)
    {
        let Some(at) = entity_coords_native(image, *g) else {
            continue;
        };
        if crate::gadgets::pop_head_with(
            image,
            *g,
            flat_dir_from_player(image, me, at),
            Some(shotgun),
            crate::gadgets::POP_BURST,
        ) {
            popped += 1;
        }
    }
    crate::scan::log(&format!(
        "dismember (shotgun blast): {popped} people, shotgun 0x{shotgun:08X}"
    ));
    format!("dismember: shotgun blast on {popped} heads")
}

/// Cars Unseen car borrowed: put back where they were, and shown again, once their time is up.
static HIDDEN_HITTERS: Mutex<Vec<([u64; 2], [f32; 3], Instant)>> = Mutex::new(Vec::new());

fn set_entity_visible(image: usize, guid: [u64; 2], visible: bool) {
    let mut args = [guid[0], guid[1], u64::from(visible)];
    invoke_slots(image, SET_ENTITY_VISIBLE_RVA, &mut args, 0);
}

/// Puts back the cars Unseen car borrowed, 1.2 s after (from the script thread).
fn return_hidden_hitters(image: usize) {
    let due: Vec<([u64; 2], [f32; 3])> = {
        let mut list = HIDDEN_HITTERS.lock().unwrap_or_else(|e| e.into_inner());
        if list.is_empty() {
            return;
        }
        let (due, wait): (Vec<_>, Vec<_>) = list
            .drain(..)
            .partition(|h| h.2.elapsed() >= Duration::from_millis(1200));
        *list = wait;
        due.into_iter().map(|h| (h.0, h.1)).collect()
    };
    for (car, home) in due {
        crate::pedpool::set_velocity(image, car, [0.0; 3]);
        warp_entity_ref_no_offset(image, car, home);
        crate::pedpool::set_velocity(image, car, [0.0; 3]);
        set_entity_visible(image, car, true);
    }
}

/// Dismember by an unseen car: an empty parked car nearby (no driver, not the player's) is
/// hidden, put just above each head and sent down at 60 m/s while the person stands, then
/// put back and shown 1.2 s later. At most 8 people, one car each.
fn dismember_by_unseen_car(image: usize, me: [u64; 2], people: &[[u64; 2]]) -> String {
    let targets: Vec<[u64; 2]> = people
        .iter()
        .copied()
        .filter(|g| !is_ally(*g) && *g != me)
        .take(8)
        .collect();
    let busy: Vec<[u64; 2]> = HIDDEN_HITTERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .map(|h| h.0)
        .collect();
    let cars: Vec<([u64; 2], [f32; 3])> = crate::pedpool::nearby_vehicle_targets(image, 120.0, 24)
        .into_iter()
        .filter(|(car, _)| {
            !busy.contains(car) && crate::pedpool::is_vehicle_seat_free(image, *car, -1)
        })
        .collect();
    if cars.is_empty() {
        return "dismember: no empty parked car within 120 m to borrow".to_owned();
    }
    let mut hit = 0;
    for (g, (car, home)) in targets.iter().zip(cars.iter()) {
        let Some(at) = entity_coords_native(image, *g) else {
            continue;
        };
        set_entity_visible(image, *car, false);
        warp_entity_ref_no_offset(image, *car, [at[0], at[1], at[2] + 0.65 + 0.25 + 0.9]);
        crate::pedpool::set_velocity(image, *car, [0.0, 0.0, -60.0]);
        HIDDEN_HITTERS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((*car, *home, Instant::now()));
        hit += 1;
    }
    crate::scan::log(&format!(
        "dismember (unseen car): {hit} heads hit, {} people, {} empty cars near",
        targets.len(),
        cars.len()
    ));
    format!("dismember: unseen car on {hit} heads")
}

/// Dismember by a force blow: each person (at most 12) let ragdoll, then three downward
/// impulses of 600 at the head and damage at the head credited as being run over by a car.
fn dismember_by_force(image: usize, me: [u64; 2], people: &[[u64; 2]]) -> String {
    use crate::natives::{call, is_bound};
    let targets: Vec<[u64; 2]> = people
        .iter()
        .copied()
        .filter(|g| !is_ally(*g) && *g != me)
        .take(12)
        .collect();
    let (run_over, head) = (joaat("WEAPON_RUN_OVER_BY_CAR"), joaat("SKEL_Head"));
    for g in &targets {
        crate::gadgets::let_ragdoll(image, *g);
        if is_bound("APPLY_FORCE_TO_ENTITY") {
            for _ in 0..3 {
                let mut args = [
                    g[0],
                    g[1],
                    1,
                    crate::scriptvm::pack_xy(0.0, 0.0),
                    u64::from((-600.0f32).to_bits()),
                    crate::scriptvm::pack_xy(0.0, 0.0),
                    u64::from(0.65f32.to_bits()),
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
        if is_bound("APPLY_DAMAGE_TO_PED") {
            call(
                image,
                "APPLY_DAMAGE_TO_PED",
                &mut [
                    g[0],
                    g[1],
                    1000,
                    0,
                    me[0],
                    me[1],
                    u64::from(run_over),
                    u64::from(head),
                ],
                0,
            );
        }
    }
    crate::scan::log(&format!("dismember (force blow): {} people", targets.len()));
    format!("dismember: force blow on {} people", targets.len())
}

/// Dismember by head pop: every person around (at most 16, not the player's allies) has
/// their head popped (`gadgets::pop_head`), as Head pop power does to one.
fn dismember_by_head_pop(image: usize, me: [u64; 2], people: &[[u64; 2]]) -> String {
    let mine = entity_coords_native(image, me);
    let mut popped = 0;
    for g in people
        .iter()
        .filter(|g| !is_ally(**g) && **g != me)
        .take(16)
    {
        let dir = match (mine, entity_coords_native(image, *g)) {
            (Some(m), Some(at)) => {
                let (dx, dy) = (at[0] - m[0], at[1] - m[1]);
                let l = (dx * dx + dy * dy).sqrt().max(0.01);
                [dx / l, dy / l, 0.0]
            }
            _ => [0.0, 1.0, 0.0],
        };
        if crate::gadgets::pop_head(image, *g, dir) {
            popped += 1;
        }
    }
    crate::scan::log(&format!(
        "dismember (head pop): {popped} of {} people",
        people.len()
    ));
    format!("dismember: popped {popped} heads")
}

/// `extras.cars.drop` (a developer row): Dismember's head pop on the people within `radius`.
fn drop_cars_on_people(image: usize, radius: f32) -> String {
    let Some(me) = player_ped_ref(image) else {
        return "drop cars: no player yet".to_owned();
    };
    let people: Vec<[u64; 2]> = people_near(image, radius, 8)
        .into_iter()
        .map(|(g, _)| g)
        .collect();
    dismember_by_head_pop(image, me, &people)
}

/// Bullet power (`extras.bulletpower`): every person within 120 m takes the chosen times
/// more damage from the player's weapons (SET_PED_TO_PLAYER_WEAPON_DAMAGE_MODIFIER), so one
/// shot counts as several. Checked every second; a person is set once (by their body's
/// address, so no reference is made for people already set), and everyone again when the
/// choice changes.
fn bullet_power_tick(image: usize) {
    use crate::natives::{call, is_bound};
    static LAST: std::sync::Mutex<(Option<std::time::Instant>, f32, Vec<usize>)> =
        std::sync::Mutex::new((None, 1.0, Vec::new()));
    let mut state = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if state
        .0
        .is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(1))
    {
        return;
    }
    state.0 = Some(std::time::Instant::now());
    if !is_bound("SET_PED_TO_PLAYER_WEAPON_DAMAGE_MODIFIER") {
        return;
    }
    let power: f32 = match menu::choice("extras.bulletpower") {
        Some("2x") => 2.0,
        Some("5x") => 5.0,
        Some("10x") => 10.0,
        Some("25x") => 25.0,
        _ => 1.0,
    };
    if (power - state.1).abs() > f32::EPSILON {
        // A new choice: everyone again (back to 1x included).
        state.1 = power;
        state.2.clear();
    } else if power == 1.0 {
        return;
    }
    for ped in crate::pedpool::nearby_peds(image, 120.0, 32) {
        if state.2.contains(&ped) {
            continue;
        }
        let Some(guid) = crate::pedpool::guid_of(image, ped) else {
            continue;
        };
        call(
            image,
            "SET_PED_TO_PLAYER_WEAPON_DAMAGE_MODIFIER",
            &mut [guid[0], guid[1], u64::from(power.to_bits())],
            0,
        );
        // Head hits counted as hard, and the body allowed to break.
        if is_bound("_SET_PED_HEADSHOT_DAMAGE_MULTIPLIER") {
            call(
                image,
                "_SET_PED_HEADSHOT_DAMAGE_MULTIPLIER",
                &mut [guid[0], guid[1], u64::from(power.to_bits())],
                0,
            );
        }
        if power > 1.0 && is_bound("SET_DISABLE_FRAG_DAMAGE") {
            call(
                image,
                "SET_DISABLE_FRAG_DAMAGE",
                &mut [guid[0], guid[1], 0],
                0,
            );
        }
        state.2.push(ped);
    }
    // People long gone: forgotten (their bodies' addresses come back for new people).
    if state.2.len() > 512 {
        state.2.drain(..256);
    }
}

/// The game's name hash (one-at-a-time, of the lower-case name).
fn joaat(name: &str) -> u32 {
    let mut h = 0u32;
    for c in name.bytes() {
        h = h.wrapping_add(u32::from(c.to_ascii_lowercase()));
        h = h.wrapping_add(h << 10);
        h ^= h >> 6;
    }
    h = h.wrapping_add(h << 3);
    h ^= h >> 11;
    h.wrapping_add(h << 15)
}

fn head_bone_path() -> std::path::PathBuf {
    menu::root_dir().join("head-bone.txt")
}

/// The head bone as the game records it: saved from an earlier press, or read now from the
/// people the player shot (their last damaged bone, the one most of them share). Logged
/// with everything read, so a wrong pick shows.
fn learn_head_bone(image: usize, people: &[[u64; 2]]) -> Option<u32> {
    use crate::natives::{call, is_bound};
    if !is_bound("GET_PED_LAST_DAMAGE_BONE") {
        return None;
    }
    let mut seen: Vec<(u32, u32)> = Vec::new();
    for guid in people {
        // The out value: written by the game into this buffer.
        let mut out = Box::new([0u64; 4]);
        let ptr = out.as_mut_ptr() as u64;
        let hit = call(
            image,
            "GET_PED_LAST_DAMAGE_BONE",
            &mut [guid[0], guid[1], ptr],
            1,
        )
        .is_some_and(|r| r[0] & 0xFF != 0);
        let bone = out[0] as u32;
        if hit && bone != 0 {
            match seen.iter_mut().find(|s| s.0 == bone) {
                Some(s) => s.1 += 1,
                None => seen.push((bone, 1)),
            }
        }
    }
    crate::scan::log(&format!(
        "pop heads: last damaged bones seen (bone, people): {seen:?}"
    ));
    let best = seen.iter().max_by_key(|s| s.1).map(|s| s.0)?;
    Some(best)
}

fn explode_peds(image: usize, radius: f32) -> String {
    let targets = crate::pedpool::nearby_ped_positions(image, radius, 6.0, 16);
    if targets.is_empty() {
        return format!("blow up peds: nobody between 6 m and {radius:.0} m");
    }
    for at in &targets {
        let mut args = [
            crate::scriptvm::pack_xy(at[0], at[1]),
            at[2].to_bits() as u64,
            boom_type(),
            boom_power().to_bits() as u64,
            1,
            0,
            1.0f32.to_bits() as u64,
        ];
        invoke_slots(image, ADD_EXPLOSION_RVA, &mut args, 0);
    }
    format!("blow up peds: {} within {radius:.0} m", targets.len())
}

fn explode_ahead(image: usize) -> String {
    let Some(ped) = player_ped_ref(image) else {
        return "strike: no player ped yet".to_owned();
    };
    let Some(pos) = entity_coords_native(image, ped) else {
        return "strike: no position".to_owned();
    };
    let mut args = [ped[0], ped[1]];
    let forward = invoke_slots(image, GET_ENTITY_FORWARD_RVA, &mut args, 2);
    let fx = f32::from_bits(forward[0] as u32);
    let fy = f32::from_bits((forward[0] >> 32) as u32);
    let len = (fx * fx + fy * fy).sqrt();
    let (dx, dy) = if len > 0.01 {
        (fx / len * 12.0, fy / len * 12.0)
    } else {
        (12.0, 0.0)
    };
    let at = [pos[0] + dx, pos[1] + dy, pos[2]];
    let mut args = [
        crate::scriptvm::pack_xy(at[0], at[1]),
        at[2].to_bits() as u64,
        boom_type(),
        boom_power().to_bits() as u64,
        1,
        0,
        1.0f32.to_bits() as u64,
    ];
    invoke_slots(image, ADD_EXPLOSION_RVA, &mut args, 0);
    "air strike: 12 m ahead".to_owned()
}

fn teleport_waypoint(image: usize) -> String {
    let Some(marker) = waypoint_coords(image) else {
        return "teleport: no map waypoint set".to_owned();
    };
    let Some(ped) = player_ped_ref(image) else {
        return "teleport: no player ped yet".to_owned();
    };
    // The vehicle the player is in goes with them.
    let who = crate::pedpool::player_vehicle_guid(image).unwrap_or(ped);
    let here = crate::pedpool::entity_coords_native(image, who).map(|p| p[2]);
    let target = crate::pedpool::waypoint_landing(marker, here);
    if !crate::pedpool::teleport_entity(image, who, target) {
        return "teleport: the move did not match this game version".to_owned();
    }
    format!("teleported to {:.0}, {:.0}", target[0], target[1])
}

fn set_time_scale(image: usize, scale: f32) {
    APPLIED_SCALE.store(scale.to_bits(), Ordering::Release);
    let mut args = [scale.to_bits() as u64];
    invoke_slots(image, SET_TIME_SCALE_RVA, &mut args, 0);
}

fn start_timed(kind: Timed) -> String {
    let seconds = match kind {
        Timed::God => 30,
        Timed::Invisible => 20,
        Timed::Sprint => 30,
    };
    let until = Instant::now() + Duration::from_secs(seconds);
    if let Ok(mut timers) = TIMERS.lock() {
        timers.retain(|(running, _)| *running != kind);
        timers.push((kind, until));
    }
    let name = match kind {
        Timed::God => "god mode",
        Timed::Invisible => "invisible",
        Timed::Sprint => "super sprint",
    };
    format!("chaos: {name} for {seconds} s")
}

fn expire_timers() {
    let Ok(mut timers) = TIMERS.lock() else {
        return;
    };
    let now = Instant::now();
    timers.retain(|(_, until)| *until > now);
}

fn timed_active(kind: Timed) -> bool {
    let Ok(timers) = TIMERS.lock() else {
        return false;
    };
    timers.iter().any(|(running, _)| *running == kind)
}

/// Re-asserts every switch that is on. Skipped unless [`HOLD_EVERY`] passed, so
/// a quiet frame costs one lock and no native calls.
fn hold_switches(image: usize) {
    {
        let Ok(mut last) = LAST_HOLD.lock() else {
            return;
        };
        let now = Instant::now();
        if let Some(at) = *last
            && now.duration_since(at) < HOLD_EVERY
        {
            return;
        }
        *last = Some(now);
    }
    let Some(ped) = player_ped_ref(image) else {
        return;
    };
    let (autoheal, never, hidden, fast, rate) = {
        let menu = menu::global();
        (
            menu.toggle("extras.autoheal"),
            menu.toggle("extras.wanted.never"),
            menu.toggle("extras.invisible"),
            menu.toggle("extras.fastrun"),
            move_rate(&menu),
        )
    };

    if autoheal {
        let mut args = [ped[0], ped[1], 1];
        let max = invoke_slots(image, GET_ENTITY_MAX_HEALTH_RVA, &mut args, 1)[0] as i32;
        let mut args = [ped[0], ped[1]];
        let health = invoke_slots(image, GET_ENTITY_HEALTH_RVA, &mut args, 1)[0] as i32;
        if max > 0 && health < max {
            let mut args = [ped[0], ped[1], max as u64, 0, 0, 0, 0];
            invoke_slots(image, SET_ENTITY_HEALTH_RVA, &mut args, 0);
        }
    }

    if never {
        if !NEVER_WANTED.swap(true, Ordering::AcqRel) {
            let mut args = [0];
            invoke_slots(image, SET_MAX_WANTED_LEVEL_RVA, &mut args, 0);
        }
        let mut args = [ped[0], ped[1]];
        let wanted = invoke_slots(image, GET_PLAYER_WANTED_LEVEL_RVA, &mut args, 1)[0];
        if wanted > 0 {
            let mut args = [ped[0], ped[1]];
            invoke_slots(image, CLEAR_PLAYER_WANTED_LEVEL_RVA, &mut args, 0);
        }
    } else if NEVER_WANTED.swap(false, Ordering::AcqRel) {
        let mut args = [5];
        invoke_slots(image, SET_MAX_WANTED_LEVEL_RVA, &mut args, 0);
    }

    let want_visible = !(hidden || timed_active(Timed::Invisible));
    let visible_bit = u32::from(want_visible);
    if APPLIED_VISIBLE.load(Ordering::Acquire) != visible_bit {
        APPLIED_VISIBLE.store(visible_bit, Ordering::Release);
        let mut args = [ped[0], ped[1], u64::from(want_visible)];
        invoke_slots(image, SET_ENTITY_VISIBLE_RVA, &mut args, 0);
    }

    let want_god = timed_active(Timed::God);
    if APPLIED_GOD.load(Ordering::Acquire) != want_god {
        APPLIED_GOD.store(want_god, Ordering::Release);
        let mut args = [ped[0], ped[1], u64::from(want_god)];
        invoke_slots(image, SET_ENTITY_INVINCIBLE_RVA, &mut args, 0);
    }

    // Fast run is held every script tick (`hold_move_rate`), not here.
    let _ = (fast, rate);

    if menu::toggle("extras.timescale.hold") {
        let scale = {
            let menu = menu::global();
            time_scale(&menu)
        };
        if APPLIED_SCALE.load(Ordering::Acquire) != scale.to_bits() {
            set_time_scale(image, scale);
        }
    }

    if let Some(vehicle) = player_vehicle_guid(image) {
        let (invincible, tyres) = {
            let menu = menu::global();
            (
                menu.toggle("extras.vehicle.invincible"),
                menu.toggle("extras.vehicle.tyres"),
            )
        };
        if invincible {
            let mut args = [vehicle[0], vehicle[1], 1];
            invoke_slots(image, SET_ENTITY_INVINCIBLE_RVA, &mut args, 0);
        }
        if tyres {
            let mut args = [vehicle[0], vehicle[1], 0];
            invoke_slots(image, SET_VEHICLE_TYRES_CAN_BURST_RVA, &mut args, 0);
        }
    }
}

/// The menu entry descriptions for this module's items.
pub fn describe(entry: &Entry) -> Option<&'static str> {
    Some(match entry {
        Entry::Readout("extras.status") => "What the last player or wanted action did",
        Entry::Action("extras.heal") => "Full health; gets you up if you are down",
        Entry::Toggle("extras.autoheal") => "Puts your health back to maximum when it drops",
        Entry::Action("extras.wanted.clear") => "Clears the stars you have now",
        Entry::Readout("extras.body.status") => "What the last body button did, and what the game kept",
        Entry::Action("extras.body.skinny") => "Weight and muscle to zero: as thin as the game goes",
        Entry::Action("extras.body.normal") => "Weight and muscle back to the middle",
        Entry::Action("extras.body.buff") => "Full muscle, low weight; saved with your game",
        Entry::Action("extras.body.hulk") => {
            "Muscle pushed past the game's maximum; shows what the game kept"
        }
        Entry::Action("extras.wanted.profile") => {
            "Wipes your record clean: stars, open police reports and how hard the police come at you"
        }
        Entry::Toggle("extras.wanted.never") => {
            "Clears new stars and caps the wanted level at zero"
        }
        Entry::Toggle("extras.invisible") => "Your character stops being drawn",
        Entry::Choice("extras.moverate") => "How fast the fast-run switch moves you",
        Entry::Toggle("extras.fastrun") => "Sprint, swim and walk faster than normal",
        Entry::Readout("extras.vehicle.status") => "What the last vehicle tool did",
        Entry::Action("extras.vehicle.boost") => "Shoots the vehicle you are in forward at 40 m/s",
        Entry::Action("extras.vehicle.flip") => "Puts the vehicle back on its wheels",
        Entry::Toggle("extras.vehicle.invincible") => "The vehicle you are in takes no damage",
        Entry::Toggle("extras.vehicle.tyres") => "Tyres can no longer burst",
        Entry::Action("extras.vehicle.doors") => "Shuts every door of the vehicle you are in",
        Entry::Action("extras.vehicle.windows") => {
            "Knocks the windows out of the vehicle you are in"
        }
        Entry::Readout("extras.world.status") => "What the last world action did",
        Entry::Choice("extras.timescale") => "How fast the game runs; 1x is normal",
        Entry::Action("extras.timescale.apply") => "Sets the game speed to the chosen value",
        Entry::Toggle("extras.timescale.hold") => "Keeps re-applying the chosen game speed",
        Entry::Choice("extras.radius") => "How far clear area and the sweep reach",
        Entry::Action("extras.area.clear") => "Removes the traffic and people around you",
        Entry::Action("extras.explode.ahead") => {
            "Sets off an explosion twelve metres in front of you"
        }
        Entry::Readout("extras.chaos.status") => "What the last chaos effect did",
        Entry::Action("extras.chaos.heal") => "Full heal, one press",
        Entry::Action("extras.chaos.god") => "No damage for thirty seconds",
        Entry::Action("extras.chaos.invisible") => "Invisible for twenty seconds",
        Entry::Action("extras.chaos.sprint") => "Super sprint for thirty seconds",
        Entry::Action("extras.chaos.strike") => "Air strike twelve metres ahead",
        Entry::Action("extras.chaos.sweep") => "Clears the area at the chosen radius",
        Entry::Action("extras.chaos.wanted") => "Cops forgive you: stars cleared",
        Entry::Action("extras.chaos.weather") => "Lets the title pick new weather",
        Entry::Action("extras.chaos.teleport") => "Warp to the map waypoint",
        _ => return None,
    })
}

/// Explosion types to try (Mayhem > Explosion type). Each type has its own settings in the
/// game, among them whether it dismembers; type 0 only burns and kills.
const BOOM_TYPES: &[&str] = &[
    "0", "1", "2", "3", "4", "5", "6", "7", "8", "9", "10", "11", "12", "13", "14", "15", "16",
    "17", "18", "19", "20", "21", "22", "23", "24", "25", "26", "27", "28", "29", "30", "31", "32",
    "33", "34", "35", "36", "37", "38", "39",
];

/// The explosion type every Mayhem explosion uses.
fn boom_type() -> u64 {
    menu::choice("extras.boom.type")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0)
}

/// The power every Mayhem explosion uses.
fn boom_power() -> f32 {
    match menu::choice("extras.boom.power") {
        Some("3x") => 3.0,
        Some("10x") => 10.0,
        _ => 1.0,
    }
}

/// Vehicles > Switch seats: moves the player to the next free seat of the vehicle they are
/// in (driver, then passengers, round again). With a bodyguard riding along, leaving the
/// wheel hands it to them (`chauffeur_tick`).
fn switch_seat_tick(image: usize) {
    use crate::natives::{call, is_bound};
    if !menu::global().take_action("vehicle.switchseat") {
        return;
    }
    let (Some(me), Some(car)) = (player_ped_ref(image), player_vehicle_guid(image)) else {
        notify("switch seats: get in a vehicle first".to_owned());
        return;
    };
    if !is_bound("GET_PED_IN_VEHICLE_SEAT") {
        return;
    }
    let who = |seat: i32| {
        call(image, "GET_PED_IN_VEHICLE_SEAT", &mut [car[0], car[1], seat as u32 as u64, 0], 2)
            .map(|r| [r[0], r[1]])
            .filter(|p| p[0] != 0 || p[1] != 0)
    };
    // Seats -1 (driver) to 6, as 0..8.
    let mine = (-1..=6).find(|s| who(*s) == Some(me)).unwrap_or(-1);
    let next = (1..8)
        .map(|k| ((mine + 1 + k) % 8) - 1)
        .find(|s| crate::pedpool::is_vehicle_seat_free(image, car, *s));
    let Some(seat) = next else {
        notify("switch seats: no free seat".to_owned());
        return;
    };
    crate::pedpool::seat_ped_in(image, me, car, seat);
    let name = if seat == -1 { "the driver's seat".to_owned() } else { format!("seat {}", seat + 2) };
    crate::scan::log(&format!("switch seats: {mine} -> {seat}"));
    notify(format!("switch seats: {name}"));
}
