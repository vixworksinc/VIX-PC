//! Weather page for the game (Xbox build `1794606036`).
//!
//! The reference trainer's verified call is
//! `SET_WEATHER_TYPE(hash, true, true, false, 0.0f, false, true)`. The game
//! reports a resolved hash through `GET_NEXT_WEATHER_TYPE_HASH_NAME` /
//! `GET_PREV_WEATHER_TYPE_HASH_NAME`, so every set is read back.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::menu::{self, Entry, Page};
use crate::pedpool::{invoke_slots, notify};

const SET_WEATHER_TYPE_RVA: usize = 0x3E9_20D0;
const SET_RANDOM_WEATHER_RVA: usize = 0x3E9_1440;
const CLEAR_OVERRIDE_WEATHER_RVA: usize = 0x3E8_30B0;
const CLEAR_WEATHER_PERSIST_RVA: usize = 0x3E8_3470;
const GET_NEXT_WEATHER_RVA: usize = 0x3E8_6810;
const GET_PREV_WEATHER_RVA: usize = 0x3E8_6EC0;
const SET_WEATHER_FROZEN_RVA: usize = 0x3E9_1FC0;
const SET_CLOCK_TIME_RVA: usize = 0x3CD_69A0;
const GET_CLOCK_HOURS_RVA: usize = 0x3CD_0E10;
const GET_CLOCK_MINUTES_RVA: usize = 0x3CD_0E60;

/// Weather hashes the shipped scripts pass (trainer's list, build 1794606036).
const WEATHERS: &[(&str, u32)] = &[
    ("0xCF3A0F21", 0xCF3A_0F21),
    ("Sunny", 0x614A_1F91),
    ("0x57F53C65", 0x57F5_3C65),
    ("Fog", 0xD61B_DE01),
    ("0x6563BA05", 0x6563_BA05),
    ("0xF1444588", 0xF144_4588),
    ("0x9033FF87", 0x9033_FF87),
    ("Overcast", 0xBB89_8D2D),
    ("Hurricane", 0x320D_0951),
    ("0xA0730CC0", 0xA073_0CC0),
    ("0xE606165B", 0xE606_165B),
    ("0x03653F47", 0x0365_3F47),
    ("0x5EBC0DF0", 0x5EBC_0DF0),
    ("Thunderstorm", 0x7C1C_4A13),
];

const LABELS: &[&str] = &[
    "0xCF3A0F21",
    "Sunny",
    "0x57F53C65",
    "Fog",
    "0x6563BA05",
    "0xF1444588",
    "0x9033FF87",
    "Overcast",
    "Hurricane",
    "0xA0730CC0",
    "0xE606165B",
    "0x03653F47",
    "0x5EBC0DF0",
    "Thunderstorm",
];

/// Times the menu offers. The clock is held by re-setting it, not by
/// `PAUSE_CLOCK`: the project's bridge records that native dereferencing a null
/// clock on this build.
const TIMES: &[(&str, u32, u32)] = &[
    ("06:00", 6, 0),
    ("09:00", 9, 0),
    ("12:00", 12, 0),
    ("15:00", 15, 0),
    ("18:00", 18, 0),
    ("21:00", 21, 0),
    ("00:00", 0, 0),
];
const TIME_LABELS: &[&str] = &["06:00", "09:00", "12:00", "15:00", "18:00", "21:00", "00:00"];

#[derive(Debug, Clone, Copy)]
enum Request {
    Set(u32),
    Random,
    Clear,
    Freeze(bool),
    Time(u32, u32),
    Hold(bool, u32, u32),
}

static PENDING_FLAG: AtomicBool = AtomicBool::new(false);
static PENDING: Mutex<Option<Request>> = Mutex::new(None);
static CHECK_AT: Mutex<Option<(Instant, u32)>> = Mutex::new(None);
static SECOND_SET: Mutex<Option<Instant>> = Mutex::new(None);
static CLOCK_HOLD: AtomicBool = AtomicBool::new(false);
static CLOCK_HOLD_AT: Mutex<Option<(Instant, u32, u32)>> = Mutex::new(None);
static CLOCK_SETS: AtomicU32 = AtomicU32::new(0);

pub fn install(menu: &mut menu::Menu) {
    menu.add_page(
        Page::new("Weather")
            .with(Entry::Readout("weather.status"))
            .with(Entry::Choice("weather.type"))
            .with(Entry::Action("weather.set"))
            .with(Entry::Action("weather.random"))
            .with(Entry::Action("weather.clear"))
            .with(Entry::Toggle("weather.freeze"))
            .with(Entry::Choice("weather.time"))
            .with(Entry::Action("weather.time.set"))
            .with(Entry::Toggle("weather.time.hold"))
            .with(Entry::Readout("weather.time.status"))
            .with(Entry::Note(
                "the read-back names the weather the game resolved to, not the requested hash",
            )),
    );
    menu.set_options("weather.type", LABELS);
    menu.set_options("weather.time", TIME_LABELS);
    menu.set_readout("weather.time.status", "clock: read on first set".to_owned());
    menu.set_readout(
        "weather.status",
        "pick a weather type and press Set".to_owned(),
    );
}

pub fn tick() {
    if autotest() {
        menu::set_readout("weather.status", "autotest: storm then fog".to_owned());
        queue(Request::Set(0x7C1C_4A13));
        if let Ok(mut slot) = SECOND_SET.lock() {
            *slot = Some(Instant::now() + Duration::from_secs(18));
        }
    }
    if let Ok(mut slot) = SECOND_SET.lock()
        && let Some(at) = *slot
        && Instant::now() >= at
    {
        *slot = None;
        drop(slot);
        queue(Request::Set(0xD61B_DE01));
    }
    if !menu::visible() {
        return;
    }
    let mut req: Option<Request> = None;
    {
        let mut menu = menu::global();
        let frozen = menu.toggle("weather.freeze");
        let held = menu.toggle("weather.time.hold");
        let time = time_choice(&menu);
        if menu.take_action("weather.set") {
            if let Some(label) = menu.choice("weather.type")
                && let Some((_, hash)) = WEATHERS.iter().find(|(name, _)| *name == label)
            {
                req = Some(Request::Set(*hash));
            }
        } else if menu.take_action("weather.random") {
            req = Some(Request::Random);
        } else if menu.take_action("weather.clear") {
            req = Some(Request::Clear);
        } else if menu.take_action("weather.time.set") {
            if let Some((hour, minute)) = time {
                req = Some(Request::Time(hour, minute));
            }
        } else if frozen != FROZEN.load(Ordering::Acquire) {
            req = Some(Request::Freeze(frozen));
        } else if held != CLOCK_HOLD.load(Ordering::Acquire) {
            if let Some((hour, minute)) = time {
                req = Some(Request::Hold(held, hour, minute));
            }
        }
    }
    if let Some(request) = req {
        queue(request);
    }
}

static FROZEN: AtomicBool = AtomicBool::new(false);

fn queue(request: Request) {
    if let Ok(mut slot) = PENDING.lock() {
        *slot = Some(request);
        PENDING_FLAG.store(true, Ordering::Release);
    }
}

/// `VICTORY_WEATHER_TEST=<seconds>`: set a thunderstorm unattended.
fn autotest() -> bool {
    static DONE: AtomicBool = AtomicBool::new(false);
    static FIRST: OnceLock<Instant> = OnceLock::new();
    if DONE.load(Ordering::Relaxed) {
        return false;
    }
    let Some(secs) = std::env::var("VICTORY_WEATHER_TEST")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
    else {
        return false;
    };
    let first = *FIRST.get_or_init(Instant::now);
    if first.elapsed() < Duration::from_secs(secs) {
        return false;
    }
    DONE.store(true, Ordering::Relaxed);
    crate::scan::log(&format!("weather: autotest storm at {secs} s"));
    true
}

pub fn script_thread_tick(image: usize) {
    if image == 0 {
        return;
    }
    step_check(image);
    hold_clock(image);
    if !PENDING_FLAG.swap(false, Ordering::AcqRel) {
        return;
    }
    let request = match PENDING.lock() {
        Ok(mut slot) => slot.take(),
        Err(_) => None,
    };
    let Some(request) = request else {
        return;
    };
    match request {
        Request::Set(hash) => set_weather(image, hash),
        Request::Random => {
            let mut args = [0u64, 0];
            invoke_slots(image, SET_RANDOM_WEATHER_RVA, &mut args, 0);
            schedule_check(image, 0);
            let msg = "random weather requested".to_owned();
            menu::set_readout("weather.status", msg.clone());
            notify(msg);
        }
        Request::Clear => {
            invoke_slots(image, CLEAR_OVERRIDE_WEATHER_RVA, &mut [], 0);
            invoke_slots(image, CLEAR_WEATHER_PERSIST_RVA, &mut [], 0);
            let msg = "weather override cleared".to_owned();
            menu::set_readout("weather.status", msg.clone());
            notify(msg);
        }
        Request::Freeze(on) => {
            let mut args = [u64::from(on)];
            invoke_slots(image, SET_WEATHER_FROZEN_RVA, &mut args, 0);
            FROZEN.store(on, Ordering::Release);
            let msg = if on {
                "weather frozen".to_owned()
            } else {
                "weather unfrozen".to_owned()
            };
            menu::set_readout("weather.status", msg.clone());
            notify(msg);
        }
        Request::Time(hour, minute) => {
            set_clock(image, hour, minute, true);
            if CLOCK_HOLD.load(Ordering::Acquire) {
                if let Ok(mut slot) = CLOCK_HOLD_AT.lock() {
                    *slot = Some((Instant::now() + Duration::from_secs(1), hour, minute));
                }
            }
        }
        Request::Hold(on, hour, minute) => {
            CLOCK_HOLD.store(on, Ordering::Release);
            if on {
                if let Ok(mut slot) = CLOCK_HOLD_AT.lock() {
                    *slot = Some((Instant::now() + Duration::from_secs(1), hour, minute));
                }
                set_clock(image, hour, minute, true);
            } else if let Ok(mut slot) = CLOCK_HOLD_AT.lock() {
                *slot = None;
            }
            let msg = if on {
                format!("clock holding {hour:02}:{minute:02}")
            } else {
                "clock released".to_owned()
            };
            menu::set_readout("weather.time.status", msg.clone());
            notify(msg);
        }
    }
}

fn time_choice(menu: &menu::Menu) -> Option<(u32, u32)> {
    let label = menu.choice("weather.time")?;
    TIMES
        .iter()
        .find(|(name, _, _)| *name == label)
        .map(|(_, hour, minute)| (*hour, *minute))
}

/// Writes the clock and reads the hour and minute back. `log` is false for the
/// once-a-second hold, so the log gets the first set and every tenth after.
fn set_clock(image: usize, hour: u32, minute: u32, log: bool) -> (u64, u64) {
    let mut args = [u64::from(hour), u64::from(minute), 0, 0];
    invoke_slots(image, SET_CLOCK_TIME_RVA, &mut args, 0);
    let mut hour_args = [];
    let read_hour = invoke_slots(image, GET_CLOCK_HOURS_RVA, &mut hour_args, 1)[0];
    let mut minute_args = [];
    let read_minute = invoke_slots(image, GET_CLOCK_MINUTES_RVA, &mut minute_args, 1)[0];
    let msg = format!("time: set {hour:02}:{minute:02} -> reads {read_hour:02}:{read_minute:02}");
    menu::set_readout("weather.time.status", msg.clone());
    if log {
        crate::scan::log(&format!("weather: {msg}"));
    }
    (read_hour, read_minute)
}

/// Moves the clock on by `minutes` (the Fast day switch).
pub(crate) fn advance_clock(image: usize, minutes: u64) {
    let hour = invoke_slots(image, GET_CLOCK_HOURS_RVA, &mut [], 1)[0] & 0xFFFF;
    let minute = invoke_slots(image, GET_CLOCK_MINUTES_RVA, &mut [], 1)[0] & 0xFFFF;
    if hour > 23 || minute > 59 {
        return;
    }
    let at = (hour * 60 + minute + minutes) % 1440;
    invoke_slots(image, SET_CLOCK_TIME_RVA, &mut [at / 60, at % 60, 0, 0], 0);
}

/// Re-sets the held time about once a second. The game's own clock advances
/// between sets, so the minute stays put without touching PAUSE_CLOCK.
fn hold_clock(image: usize) {
    if !CLOCK_HOLD.load(Ordering::Acquire) {
        return;
    }
    let now = Instant::now();
    let (hour, minute) = {
        let Ok(mut slot) = CLOCK_HOLD_AT.lock() else {
            return;
        };
        let Some((next, hour, minute)) = *slot else {
            return;
        };
        if now < next {
            return;
        }
        *slot = Some((now + Duration::from_secs(1), hour, minute));
        (hour, minute)
    };
    let sets = CLOCK_SETS.fetch_add(1, Ordering::Relaxed);
    let _ = set_clock(image, hour, minute, sets % 10 == 0);
}

fn set_weather(image: usize, hash: u32) {
    let mut before_next_args = [];
    let before_next =
        invoke_slots(image, GET_NEXT_WEATHER_RVA, &mut before_next_args, 1)[0] as u32;
    let mut before_prev_args = [];
    let before_prev =
        invoke_slots(image, GET_PREV_WEATHER_RVA, &mut before_prev_args, 1)[0] as u32;
    let mut args = [
        u64::from(hash),
        1,
        1,
        0,
        u64::from(0.0f32.to_bits()),
        0,
        1,
    ];
    invoke_slots(image, SET_WEATHER_TYPE_RVA, &mut args, 0);
    let msg = format!(
        "asked for weather 0x{hash:08X} (before next 0x{before_next:08X} prev 0x{before_prev:08X})"
    );
    crate::scan::log(&format!("weather: {msg}"));
    menu::set_readout("weather.status", msg);
    schedule_check(image, hash);
}

fn schedule_check(image: usize, hash: u32) {
    let _ = image;
    if let Ok(mut slot) = CHECK_AT.lock() {
        *slot = Some((Instant::now() + Duration::from_secs(2), hash));
    }
}

fn step_check(image: usize) {
    let pending = match CHECK_AT.lock() {
        Ok(mut slot) => slot.take(),
        Err(_) => None,
    };
    let Some((at, requested)) = pending else {
        return;
    };
    if Instant::now() < at {
        if let Ok(mut slot) = CHECK_AT.lock() {
            *slot = Some((at, requested));
        }
        return;
    }
    let mut next_args = [];
    let next = invoke_slots(image, GET_NEXT_WEATHER_RVA, &mut next_args, 1)[0] as u32;
    let mut prev_args = [];
    let prev = invoke_slots(image, GET_PREV_WEATHER_RVA, &mut prev_args, 1)[0] as u32;
    let msg = format!(
        "weather 0x{requested:08X} -> next 0x{next:08X}, prev 0x{prev:08X}"
    );
    crate::scan::log(&format!("weather: {msg}"));
    menu::set_readout("weather.status", msg.clone());
    notify(msg);
}

/// The time a "freeze" caught, re-set on every call while on (PAUSE_CLOCK reads a null
/// clock on this build and takes the game down, so the clock is held by setting it).
static FROZEN_CLOCK: Mutex<Option<(u32, u32)>> = Mutex::new(None);

/// Holds the clock where it is while `on`: the first call reads the time, every later
/// call puts it back. Off forgets it, and the clock runs on from there.
pub(crate) fn freeze_clock(image: usize, on: bool) -> bool {
    let mut slot = FROZEN_CLOCK.lock().unwrap_or_else(|e| e.into_inner());
    if !on {
        *slot = None;
        return true;
    }
    if slot.is_none() {
        let hour = (invoke_slots(image, GET_CLOCK_HOURS_RVA, &mut [], 1)[0] & 0xFFFF) as u32;
        let minute = (invoke_slots(image, GET_CLOCK_MINUTES_RVA, &mut [], 1)[0] & 0xFFFF) as u32;
        if hour > 23 || minute > 59 {
            return false;
        }
        *slot = Some((hour, minute));
    }
    if let Some((hour, minute)) = *slot {
        invoke_slots(image, SET_CLOCK_TIME_RVA, &mut [u64::from(hour), u64::from(minute), 0, 0], 0);
    }
    true
}
