//! The menu's final layout: the pages each feature module builds, sorted so every
//! row sits on one page that says what it is, without folders inside folders.
//!
//! Rows are addressed by name, so moving a row here changes nothing about what it
//! does. Rows left off every page (duplicates, the timed "chaos" copies of other
//! rows) still exist; they are only not shown.

use crate::menu::{Entry, Menu, Page};

use Entry::{Action as A, Choice as C, Note as N, Readout as R, Submenu as S, Toggle as T};

const HOME: &[Entry] = &[
    S("Player"),
    S("Teleport"),
    S("Vehicles"),
    S("Weapons"),
    S("NPC Torture"),
    S("Zombies"),
    S("Spawners"),
    S("Infinity Gauntlet"),
    S("World"),
    S("Time"),
    S("People"),
    S("Wardrobe"),
    S("Emotes"),
    S("Recovery"),
    S("Menu Settings"),
    A("menu.close"),
];

const PLAYER: &[Entry] = &[
    T("player.god"),
    T("player.fly"),
    C("player.noclip.speed"),
    T("extras.invisible"),
    // Health
    A("extras.heal"),
    T("extras.autoheal"),
    A("more.vitals"),
    T("more.keepvitals"),
    C("more.maxhealth"),
    A("more.maxhealth.apply"),
    C("more.regen"),
    A("more.regen.apply"),
    T("more.nodamage"),
    T("more.noragdoll"),
    T("more.seatbelt"),
    // Body
    R("extras.body.status"),
    A("extras.body.skinny"),
    A("extras.body.normal"),
    A("extras.body.buff"),
    A("extras.body.hulk"),
    C("kit.strength"),
    A("kit.strength.apply"),
    C("kit.height"),
    A("kit.height.apply"),
    T("kit.endless"),
    // Police
    A("extras.wanted.clear"),
    A("extras.wanted.profile"),
    T("extras.wanted.never"),
    C("more.maxwanted"),
    A("more.maxwanted.apply"),
    T("more.policeignore"),
    T("more.ignored"),
    T("kit.antiarrest"),
    T("kit.nodispatch"),
    A("kit2.solid"),
    T("kit2.fall"),
    C("kit2.fall.mult"),
    R("kit.status"),
    // Moving
    T("extras.fastrun"),
    C("extras.moverate"),
    T("tricks.superjump"),
    C("tricks.jump"),
    T("tricks.feather"),
    T("more.freeze"),
    T("more.nogravity"),
    T("more.autowalk"),
    A("more.jump"),
    A("extras.launch.me"),
    // Other
    A("tricks.panic"),
    A("more.clean"),
    A("more.extinguish"),
    C("more.accuracy"),
    A("more.accuracy.apply"),
    C("more.sweat"),
    A("more.sweat.apply"),
    A("more.die"),
    R("more.status"),
    N("keys: F5 god mode, F6 fly, F12 waypoint, F4 brings a car"),
];

const TELEPORT: &[Entry] = &[
    A("extras.chaos.teleport"),
    A("extras.tp.objective"),
    A("more.tp.waypoint.off"),
    A("extras.tp.forward"),
    C("skydive.height"),
    A("skydive.go"),
    T("skydive.nolimit"),
    A("skyjet.spawn"),
    A("skyjet.drop"),
    A("skyjet.save"),
    A("skyjet.reset"),
    C("more.tp.step"),
    A("more.tp.up"),
    A("more.tp.down"),
    C("more.tp.slot"),
    A("more.tp.save"),
    A("more.tp.load"),
    C("tricks.rewind.by"),
    A("tricks.rewind"),
    A("more.second.goto"),
    A("more.second.bring"),
    R("more.status"),
];

/// Your vehicle first, then the cars around you (the old Car Tricks page), then spawning.
const VEHICLES: &[Entry] = &[
    A("vehicle.bring"),
    A("vehicle.enter"),
    A("vehicle.switchseat"),
    A("vehicle.repair"),
    T("more.veh.autorepair"),
    T("extras.vehicle.invincible"),
    T("extras.vehicle.tyres"),
    A("extras.vehicle.flip"),
    A("extras.vehicle.boost"),
    T("extras.nitro"),
    C("fun4.carpower"),
    T("fun4.wheelie"),
    A("extras.car.hop"),
    A("more.veh.stop"),
    T("tricks.cruise"),
    C("tricks.cruise.speed"),
    A("kit2.heli.mine"),
    A("kit2.heli.nearest"),
    A("kit2.heli.all"),
    R("kit2.status"),
    C("kit.autopilot.speed"),
    A("kit.autopilot.go"),
    A("kit.autopilot.stop"),
    A("kit.lastcar.enter"),
    A("kit.lastcar.bring"),
    C("kit.carmod"),
    A("kit.carmod.apply"),
    T("more.handbrake"),
    A("more.veh.engine.on"),
    A("more.veh.engine.off"),
    A("more.veh.engine.kill"),
    A("more.veh.wash"),
    A("more.veh.doors.open"),
    A("more.veh.doors.close"),
    A("more.veh.doors.break"),
    A("extras.vehicle.doors"),
    A("extras.vehicle.windows"),
    C("more.veh.locks"),
    A("more.veh.locks.apply"),
    C("more.veh.lights"),
    A("more.veh.lights.apply"),
    T("more.veh.interior"),
    C("more.veh.steer"),
    A("more.veh.steer.apply"),
    A("more.radio.next"),
    // Cars around you
    C("extras.radius"),
    A("extras.cars.repairall"),
    A("more.cars.repair"),
    T("fun.orbit"),
    T("fun.follow"),
    T("fun.tornado"),
    T("extras.blackhole"),
    T("fun.floatcars"),
    T("fun.nogravity"),
    T("fun.bounce"),
    T("fun.quake"),
    A("extras.cars.launch"),
    A("extras.cars.rain"),
    A("extras.cars.explode"),
    A("fun4.tyres"),
    A("fun4.touchboom"),
    A("fun.cars.go"),
    A("fun.cars.back"),
    A("fun.cars.freeze"),
    A("fun.cars.unfreeze"),
    A("fun.cars.doors"),
    A("fun.cars.doorsoff"),
    A("fun.cars.engines"),
    R("kit.status"),
    R("more.status"),
    R("extras.vehicle.status"),
    R("extras.status"),
];

/// The world, and everything that hurts or kills: people, explosions, fire.
const WORLD: &[Entry] = &[
    S("Weather"),
    C("fun.traffic"),
    C("fun.people"),
    T("more.nocops"),
    T("more.notrains"),
    T("more.noboats"),
    T("more.flee"),
    T("kit.calm"),
    A("kit.map.reveal"),
    A("kit.unstick"),
    T("kit2.slowmo"),
    C("kit2.slowmo.speed"),
    R("kit2.status"),
    C("fun4.gravity"),
    C("world.sea"),
    C("world.impacts"),
    T("world.farlights"),
    // Explosions and fire
    C("extras.boom.type"),
    C("extras.boom.power"),
    A("extras.explode.ahead"),
    A("extras.ring"),
    A("extras.airstrike"),
    T("extras.meteor"),
    A("fun.nuke"),
    A("fun.carpet"),
    A("fun.lightning"),
    T("fun.chaos"),
    T("fun.fireworks"),
    T("fun.trail"),
    A("more.fires.out"),
    // Screen
    A("more.fx.clear"),
    A("more.shake.stop"),
    C("more.shake"),
    A("more.shake.apply"),
    C("more.filter"),
    A("more.filter.apply"),
    R("extras.world.status"),
    R("kit.status"),
    R("more.status"),
    R("extras.status"),
];

/// Spawning people, and telling the ones around you what to do (nothing lethal: that is World).
const PEOPLE: &[Entry] = &[
    C("extras.radius"),
    A("fun.come"),
    A("extras.peds.bring"),
    A("fun.freeze"),
    A("fun.unfreeze"),
    A("fun.handsup"),
    A("fun.cower"),
    A("fun.jump"),
    A("fun.stare"),
    A("fun.outcars"),
    A("fun.ghost"),
    A("fun.solid"),
    A("extras.peds.hide"),
    A("extras.peds.show"),
    A("fun.calm"),
    R("extras.status"),
];

/// Guns first, then loadouts, then putting weapons away, then the one-gun-at-a-time set.
const WEAPONS: &[Entry] = &[
    A("weapons.give.full"),
    A("weapons.refill"),
    A("weapons.fillclip"),
    T("weapons.infinite.clip"),
    T("kit.infammo"),
    C("extras.bulletpower"),
    T("sticky.grenades"),
    T("supes.carlauncher"),
    // Aim
    T("aimbot.on"),
    C("aimbot.cone"),
    T("esp.on"),
    C("esp.range"),
    // Loadouts
    C("weapons.collection"),
    A("weapons.give.collection"),
    // Putting weapons away
    A("weapons.drop"),
    T("weapons.hide"),
    T("weapons.keepdrop"),
    A("weapons.removeammo"),
    // Your own set, one gun at a time
    A("weapons.try.next"),
    A("weapons.keep.this"),
    A("weapons.give.set"),
    A("weapons.clear.set"),
    R("weapons.status"),
    R("kit.status"),
    N("loadouts replace carried weapons; ammo options act on the current weapon"),
];

/// The sky and the clock.
const WEATHER: &[Entry] = &[
    C("weather.type"),
    A("weather.set"),
    A("weather.random"),
    A("weather.clear"),
    T("weather.freeze"),
    C("fun4.rain"),
    C("fun4.wind"),
    C("world.winddir"),
    T("fun.storm"),
    R("weather.status"),
    R("more.status"),
];

/// Everything that hurts the people around you.
const TORTURE: &[Entry] = &[
    T("extras.headpop"),
    T("extras.headpop.shots"),
    T("supes.laser"),
    T("supes.chain"),
    T("supes.slam"),
    T("supes.cannon"),
    T("extras.physgun"),
    A("crusher.spawn"),
    T("crusher.on"),
    // Everyone within the radius
    C("extras.radius"),
    A("extras.peds.kill"),
    A("extras.explode.peds"),
    A("fun.fire"),
    A("fun.riot"),
    A("fun.attackme"),
    C("kit2.animal"),
    C("kit2.animal.prey"),
    A("kit2.animal.go"),
    R("kit2.status"),
    A("fun.drunk"),
    A("fun4.float"),
    A("fun4.ground"),
    R("extras.status"),
];

/// Zombie mode: the outbreak, a horde, and you.
const ZOMBIES: &[Entry] = &[
    T("zombie.mode"),
    C("zombie.radius"),
    C("zombie.speed"),
    C("zombie.horde.size"),
    A("zombie.horde"),
    T("zombie.self"),
    A("zombie.cure"),
    R("zombie.status"),
    N("no zombie models in this game: the horde uses its junkies"),
];

/// Making people, vehicles and props.
const SPAWNERS: &[Entry] = &[
    // People
    C("wardrobe.pedgroup"),
    C("wardrobe.pedmodel"),
    A("wardrobe.pedmodel.spawn"),
    A("extras.model.save"),
    A("extras.model.spawn"),
    R("extras.model.saved"),
    A("spawner.guard"),
    A("spawner.squad"),
    A("extras.gangwar"),
    A("spawner.clone_player"),
    A("spawner.copy_ped"),
    R("spawner.status"),
    // Vehicles
    S("Cars"),
    S("Utility & work"),
    S("Two wheels & tracks"),
    S("Air & sea"),
    S("Emergency & service"),
    T("vehicle.spawn.enter"),
    A("vehicle.spawn.copy"),
    A("spawner.copy_vehicle"),
    A("vehicle.refresh"),
    R("vehicle.nearest"),
    R("vehicle.status"),
    // Props
    C("spawner.prop_choice"),
    A("spawner.spawn_prop"),
    A("spawner.list_props"),
    A("spawner.delete_props"),
    N("props are made from a model already in memory"),
];

/// The clock and the speed of time.
const TIME: &[Entry] = &[
    T("freeze.time"),
    C("weather.time"),
    A("weather.time.set"),
    T("weather.time.hold"),
    A("more.time.plus"),
    A("more.time.minus"),
    T("more.time.pc"),
    C("world.daylength"),
    T("tricks.bullettime"),
    T("tricks.stuntslowmo"),
    R("weather.time.status"),
];

/// Money, and getting yourself back to full.
const RECOVERY: &[Entry] = &[
    R("money.status"),
    C("money.amount"),
    A("money.add"),
    A("money.take"),
    A("money.set"),
    A("money.undo"),
    A("extras.heal"),
    A("more.vitals"),
    A("vehicle.repair"),
    A("extras.wanted.clear"),
    A("extras.wanted.profile"),
];

/// Your own looks only; spawning people moved to People.
const WARDROBE: &[Entry] = &[
    R("wardrobe.status"),
    R("wardrobe.outfit"),
    R("wardrobe.worn"),
    T("wardrobe.strip"),
    A("wardrobe.outfit.next"),
    A("wardrobe.outfit.prev"),
    A("wardrobe.outfit.reset"),
    A("wardrobe.item.remove"),
    A("wardrobe.props.drop"),
    A("wardrobe.clean"),
    C("wardrobe.character"),
    A("wardrobe.model.swap"),
    C("wardrobe.pedgroup"),
    C("wardrobe.pedmodel"),
    A("wardrobe.pedmodel.become"),
    A("wardrobe.model.nearest"),
    A("wardrobe.model.restore"),
];

/// Pages folded into others.
/// Missions was a script-logging test page; it and the test rows below are not shown.
const GONE: &[&str] = &[
    "Car Tricks",
    "Mayhem",
    "Chaos",
    "Money",
    "Self",
    "Missions",
];

/// Rows taken off the pages they were built on: duplicates and notes about how a feature works inside.
const HIDDEN: &[(&str, Entry)] = &[
    ("Weather", C("more.time.preset")),
    ("Weather", A("more.time.apply")),
    ("Weather", T("more.time.freeze")),
    (
        "Weather",
        N("the read-back names the weather the game resolved to, not the requested hash"),
    ),
    (
        "Emotes",
        N("clips are the base game's; the dictionary streams first"),
    ),
];

/// Rows placed here that no module had put on any page (a mistyped name).
static UNKNOWN: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// Puts every page in its final shape. Called once all modules have built theirs.
pub fn arrange(menu: &mut Menu) {
    let known: std::collections::HashSet<Entry> = menu
        .pages
        .iter()
        .flat_map(|p| p.entries.iter().copied())
        .collect();
    let unknown: Vec<String> = [
        PLAYER, TELEPORT, VEHICLES, WEAPONS, WORLD, WEATHER, PEOPLE, WARDROBE, TORTURE,
        SPAWNERS, TIME, RECOVERY,
    ]
    .iter()
    .flat_map(|rows| rows.iter())
    .filter(|row| !matches!(row, N(_) | S(_)) && !known.contains(row))
    .map(|row| format!("{row:?}"))
    .collect();
    for row in &unknown {
        crate::scan::log(&format!("menu: {row} is placed but no feature made it"));
    }
    *UNKNOWN.lock().unwrap_or_else(|e| e.into_inner()) = unknown;
    for (name, rows) in [
        ("Home", HOME),
        ("Player", PLAYER),
        ("Teleport", TELEPORT),
        ("Vehicles", VEHICLES),
        ("Weapons", WEAPONS),
        ("World", WORLD),
        ("Weather", WEATHER),
        ("People", PEOPLE),
        ("Wardrobe", WARDROBE),
        ("NPC Torture", TORTURE),
        ("Zombies", ZOMBIES),
        ("Spawners", SPAWNERS),
        ("Time", TIME),
        ("Recovery", RECOVERY),
    ] {
        set_page(menu, name, rows);
    }
    menu.pages.retain(|p| !GONE.contains(&p.name));
    for (page, row) in HIDDEN {
        if let Some(p) = menu.pages.iter_mut().find(|p| p.name == *page) {
            p.entries.retain(|e| e != row);
        }
    }
    // Number pad quick keys are a setting, not mayhem.
    if let Some(page) = menu.pages.iter_mut().find(|p| p.name == "Menu Settings")
        && !page.entries.contains(&T("fun.quickkeys"))
    {
        page.entries
            .insert(1.min(page.entries.len()), T("fun.quickkeys"));
    }
}

fn set_page(menu: &mut Menu, name: &'static str, rows: &[Entry]) {
    let entries: Vec<Entry> = rows.to_vec();
    match menu.pages.iter_mut().find(|p| p.name == name) {
        Some(page) => page.entries = entries,
        None => {
            let mut page = Page::new(name);
            page.entries = entries;
            // Home stays the first page (the root).
            menu.add_page(page);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every row placed here was made by some module (none mistyped), and every
    /// submenu named leads to a page.
    #[test]
    fn every_row_exists_and_every_folder_opens() {
        crate::menu::install_default();
        let menu = crate::menu::global();
        for page in &menu.pages {
            for row in &page.entries {
                if let S(target) = row {
                    assert!(
                        menu.pages.iter().any(|p| p.name == *target),
                        "{} opens missing {target}",
                        page.name
                    );
                }
            }
        }
        for gone in GONE {
            assert!(
                !menu.pages.iter().any(|p| p.name == *gone),
                "{gone} still there"
            );
        }
        assert_eq!(menu.pages[0].name, "Home");
        let unknown = UNKNOWN.lock().unwrap().clone();
        assert!(unknown.is_empty(), "rows no feature made: {unknown:?}");
    }
}
