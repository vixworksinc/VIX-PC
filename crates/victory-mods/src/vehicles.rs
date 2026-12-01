//! The vehicle catalog, its class pages, and the async entity spawner actions.
//!
//! Each vehicle entry carries a display name, its 32-bit name hash, and—where
//! resolved for Xbox build `1794606036`—its 64-bit model key. Class order
//! follows the embedded table; group pages keep the menu readable.
//!
//! All world lookups, warps, repairs, and async spawns (`VI_CREATE_VEHICLE_ASYNC`,
//! `VI_CREATE_PED_ASYNC`, `VI_CREATE_OBJECT_ASYNC`) are only queued from the
//! present thread (`tick`) and drained exclusively on an idle game script thread
//! (`script_thread_tick`, driven by `crate::scriptvm`'s `script_call` detour).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::menu::{self, Entry, Page};

/// Class groups, in the order the panel shows them.
pub const GROUPS: &[&str] = &[
    "Cars",
    "Utility & work",
    "Two wheels & tracks",
    "Air & sea",
    "Emergency & service",
];

const SOURCE: &str = include_str!("../data/vehicles.txt");

#[derive(Debug, Clone, Copy)]
pub struct Vehicle {
    pub name: &'static str,
    /// The 32-bit joaat name hash.
    pub hash: u32,
    /// The 64-bit model key required by the game's creation/model natives.
    pub key: Option<u64>,
}

#[derive(Debug)]
pub struct VehicleClass {
    pub name: &'static str,
    pub group: &'static str,
    pub choice: &'static str,
    pub summon: &'static str,
    pub models: &'static [Vehicle],
    pub options: &'static [&'static str],
}

static CLASSES: OnceLock<Vec<VehicleClass>> = OnceLock::new();
/// Menu actions only queue work; the `script_call` detour runs it on a genuine
/// game script thread with heap 2 and valid TLS state.
static PENDING: Mutex<Option<Request>> = Mutex::new(None);
static PENDING_FLAG: AtomicBool = AtomicBool::new(false);
static IN_ACTION: AtomicBool = AtomicBool::new(false);

/// All classes, parsed once from the embedded table.
pub fn classes() -> &'static [VehicleClass] {
    CLASSES.get_or_init(build).as_slice()
}

fn build() -> Vec<VehicleClass> {
    let mut classes: Vec<VehicleClass> = Vec::new();
    for line in SOURCE.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let mut fields = line.split('|');
        let (Some(class), Some(name), Some(hash), Some(key)) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        let Some(hash) = u32::from_str_radix(hash.trim_start_matches("0x"), 16).ok() else {
            continue;
        };
        let key = key
            .trim()
            .strip_prefix("0x")
            .and_then(|value| u64::from_str_radix(value, 16).ok());
        let class_name = leak(class);
        let name = leak(name);

        let at = classes.iter().position(|c| c.name == class_name);
        let at = match at {
            Some(at) => at,
            None => {
                classes.push(VehicleClass {
                    name: class_name,
                    group: group_for(class_name),
                    choice: leak(&format!("vehicle.class.{}", slug(class_name))),
                    summon: leak(&format!("vehicle.summon.{}", slug(class_name))),
                    models: &[],
                    options: &[],
                });
                classes.len() - 1
            }
        };

        let mut models = classes[at].models.to_vec();
        models.push(Vehicle { name, hash, key });
        let options = models.iter().map(|model| model.name).collect::<Vec<_>>();
        classes[at].models = Box::leak(models.into_boxed_slice());
        classes[at].options = Box::leak(options.into_boxed_slice());
    }
    classes
}

fn group_for(class: &str) -> &'static str {
    match class {
        "Super" | "Sports" | "Sports Classics" | "Muscle" | "Coupes" | "Sedans"
        | "Compacts" | "SUVs" => "Cars",
        "Off-road" | "Pickups" | "Vans" | "Commercial" | "Industrial" | "Utility" => {
            "Utility & work"
        }
        "Motorcycles" | "Bicycles" | "Trailers" | "Trains" => "Two wheels & tracks",
        "Boats" | "Helicopters" | "Planes" => "Air & sea",
        _ => "Emergency & service",
    }
}

fn slug(class: &str) -> String {
    class
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect::<String>()
        .split('-')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-")
}

fn leak(text: &str) -> &'static str {
    Box::leak(text.to_owned().into_boxed_str())
}

/// The class a page names, if it is a class page.
pub fn class_named(name: &str) -> Option<&'static VehicleClass> {
    classes().iter().find(|class| class.name == name)
}

/// The chosen model in a class, or the first one.
pub fn selected(class: &VehicleClass, choice: Option<&str>) -> Option<&'static Vehicle> {
    let name = choice
        .filter(|name| class.models.iter().any(|model| model.name == *name))
        .or_else(|| class.models.first().map(|model| model.name))?;
    class.models.iter().find(|model| model.name == name)
}

/// The class and model that own a 64-bit model key.
pub fn key(key: u64) -> Option<(&'static VehicleClass, &'static Vehicle)> {
    for class in classes() {
        if let Some(model) = class.models.iter().find(|model| model.key == Some(key)) {
            return Some((class, model));
        }
    }
    None
}

/// Adds the vehicle catalog pages and the entity spawners page to a menu.
pub fn install(menu: &mut menu::Menu) {
    let mut page = Page::new("Vehicles")
        .with(Entry::Readout("vehicle.nearest"))
        .with(Entry::Readout("vehicle.status"))
        .with(Entry::Toggle("vehicle.spawn.enter"))
        .with(Entry::Action("vehicle.spawn.copy"))
        .with(Entry::Action("vehicle.bring"))
        .with(Entry::Action("vehicle.repair"))
        .with(Entry::Action("vehicle.enter"))
        .with(Entry::Action("vehicle.refresh"))
        .with(Entry::Note("select a class, pick a ready model, press Spawn"));
    for group in GROUPS {
        page = page.with(Entry::Submenu(group));
    }
    menu.add_page(page);

    menu.add_page(
        Page::new("Spawners")
            .with(Entry::Readout("spawner.status"))
            .with(Entry::Action("spawner.guard"))
            .with(Entry::Action("spawner.clone_player"))
            .with(Entry::Action("spawner.copy_ped"))
            .with(Entry::Action("spawner.copy_vehicle"))
            .with(Entry::Choice("spawner.prop_choice"))
            .with(Entry::Action("spawner.spawn_prop"))
            .with(Entry::Action("spawner.list_props"))
            .with(Entry::Action("spawner.delete_props"))
            .with(Entry::Note("props are created from a model already in memory")),
    );
    menu.set_options("spawner.prop_choice", PROP_SLOTS);

    for group in GROUPS {
        let mut page = Page::new(group);
        for class in classes().iter().filter(|class| class.group == *group) {
            page = page.with(Entry::Submenu(class.name));
        }
        menu.add_page(page);
    }

    for class in classes() {
        let page = Page::new(class.name)
            .with(Entry::Readout("vehicle.nearest"))
            .with(Entry::Readout("vehicle.status"))
            .with(Entry::Choice(class.choice))
            .with(Entry::Readout("vehicle.picked"))
            .with(Entry::Action("vehicle.spawn"))
            .with(Entry::Action(class.summon))
            .with(Entry::Action("vehicle.bring"))
            .with(Entry::Action("vehicle.passenger"))
            .with(Entry::Action("vehicle.repair"))
            .with(Entry::Action("vehicle.enter"))
            .with(Entry::Note("spawn creates a fresh car via async VM; summon brings a loaded one"));
        menu.add_page(page);
        menu.set_options(class.choice, class.options);
    }
    menu.set_readout(
        "vehicle.status",
        "pick a class and model, then press Spawn selected".to_owned(),
    );
    menu.set_readout(
        "vehicle.nearest",
        "not scanned — press Refresh nearest".to_owned(),
    );
    menu.set_readout(
        "spawner.status",
        "ready — pick an entity to spawn ahead of you".to_owned(),
    );
}

/// Reads menu actions on the present thread and queues them for the script VM.
/// Never invokes game natives directly from the present thread.
pub fn tick() {
    if !menu::visible() {
        return;
    }
    let image = crate::scan::image_base();
    if image == 0 {
        menu::set_readout("vehicle.nearest", "game image not ready".to_owned());
        return;
    }

    let mut requested = None;
    let mut refresh = false;
    {
        let mut menu = menu::global();
        let auto_enter = menu.toggle("vehicle.spawn.enter");
        let current_class = menu.current().and_then(|page| class_named(page.name));
        if let Some(class) = current_class {
            if let Some(model) = selected(class, menu.choice(class.choice)) {
                let status = if model.key.is_some() {
                    "ready"
                } else {
                    "no key"
                };
                menu.set_readout(
                    "vehicle.picked",
                    format!("{} · {status}", model.name),
                );
            }
        }
        if menu.take_action("vehicle.bring") {
            requested = Some(Action::Bring);
        }
        if menu.take_action("vehicle.repair") {
            requested = Some(Action::Repair);
        }
        if menu.take_action("vehicle.enter") {
            requested = Some(Action::Enter);
        }
        if menu.take_action("vehicle.spawn.copy") {
            requested = Some(Action::SpawnVehicleCopy {
                auto_enter,
                to_spawner_readout: false,
            });
        }
        if menu.take_action("vehicle.spawn") {
            if let Some(class) = current_class {
                if let Some(model) = selected(class, menu.choice(class.choice)) {
                    requested = Some(Action::Spawn(class, model, auto_enter));
                }
            }
        }
        if menu.take_action("spawner.clone_player") {
            requested = Some(Action::ClonePlayerPed);
        }
        if menu.take_action("vehicle.passenger") {
            requested = Some(Action::SpawnPassenger);
        }
        if menu.take_action("spawner.guard") {
            requested = Some(Action::SpawnGuard);
        }
        if menu.take_action("spawner.copy_ped") {
            requested = Some(Action::SpawnNearestPedCopy);
        }
        if menu.take_action("spawner.copy_vehicle") {
            requested = Some(Action::SpawnVehicleCopy {
                auto_enter,
                to_spawner_readout: true,
            });
        }
        if menu.take_action("spawner.copy_object") {
            requested = Some(Action::SpawnNearestObjectCopy);
        }
        if menu.take_action("spawner.spawn_prop") {
            let slot = menu
                .choice("spawner.prop_choice")
                .and_then(|label| PROP_SLOTS.iter().position(|s| *s == label))
                .unwrap_or(0);
            requested = Some(Action::SpawnPropSlot(slot));
        }
        if menu.take_action("spawner.list_props") {
            requested = Some(Action::ListProps);
        }
        if menu.take_action("spawner.delete_props") {
            requested = Some(Action::DeleteSpawnedProps);
        }
        if menu.take_action("vehicle.refresh") {
            refresh = true;
        }
        for class in classes() {
            if menu.take_action(class.summon) {
                if let Some(model) = selected(class, menu.choice(class.choice)) {
                    requested = Some(Action::Summon(class, model));
                }
                break;
            }
        }
    }

    if let Some(action) = requested {
        let target_readout = action.status_readout();
        let queued_msg = if !crate::scriptvm::is_installed() {
            "script VM hook inactive on this build".to_owned()
        } else if !crate::scriptvm::is_ready() {
            "queued — waiting for game scripts to finish loading".to_owned()
        } else {
            "queued for script VM...".to_owned()
        };
        menu::set_readout(target_readout, queued_msg);
        queue(Request::Action(action));
    } else if refresh {
        queue(Request::Nearest);
    }
}

/// Runs queued vehicle and entity spawner actions on an idle game script thread.
/// Called exclusively from `crate::scriptvm`'s `script_call` detour after an
/// outermost script call returns.
pub fn script_thread_tick(image: usize) {
    if image == 0 || !PENDING_FLAG.load(Ordering::Relaxed) {
        return;
    }
    if IN_ACTION.swap(true, Ordering::SeqCst) {
        return;
    }
    PENDING_FLAG.store(false, Ordering::Relaxed);
    let request = PENDING.lock().unwrap_or_else(|e| e.into_inner()).take();
    let Some(request) = request else {
        IN_ACTION.store(false, Ordering::SeqCst);
        return;
    };

    match request {
        Request::Nearest => {
            let nearest = crate::pedpool::vehicle_nearest(image);
            menu::set_readout("vehicle.nearest", nearest);
        }
        Request::Action(action) => {
            let readout = action.status_readout();
            let result = match action {
                Action::Bring => crate::pedpool::vehicle_bring(image),
                Action::Repair => crate::pedpool::vehicle_repair(image),
                Action::Enter => crate::pedpool::vehicle_enter(image),
                Action::Summon(class, model) => {
                    crate::pedpool::vehicle_summon(image, class.name, model.name, model.key)
                }
                Action::Spawn(class, model, auto_enter) => crate::pedpool::vehicle_spawn(
                    image,
                    class.name,
                    model.name,
                    model.key,
                    auto_enter,
                ),
                Action::SpawnVehicleCopy { auto_enter, .. } => {
                    crate::pedpool::spawn_vehicle_copy(image, auto_enter)
                }
                Action::ClonePlayerPed => crate::pedpool::spawn_player_clone(image),
                Action::SpawnPassenger => crate::pedpool::spawn_random_passenger(image),
                // A copy of the player that gets the Weapons page's loadout once it is made.
                Action::SpawnGuard => {
                    crate::scriptvm::arm_next_ped();
                    crate::pedpool::spawn_player_clone(image)
                }
                Action::SpawnNearestPedCopy => crate::pedpool::spawn_nearest_ped_copy(image),
                Action::SpawnNearestObjectCopy => crate::pedpool::spawn_object_native(image),
                Action::SpawnPropSlot(slot) => crate::pedpool::spawn_prop_slot(image, slot),
                Action::ListProps => crate::pedpool::prop_model_list(image),
                Action::DeleteSpawnedProps => crate::pedpool::delete_spawned_props(image),
            };
            menu::set_readout(readout, result);
            if readout == "vehicle.status" {
                menu::set_readout(
                    "vehicle.nearest",
                    "action done — press Refresh nearest".to_owned(),
                );
            }
        }
    }

    IN_ACTION.store(false, Ordering::SeqCst);
}

fn queue(request: Request) {
    if let Ok(mut pending) = PENDING.lock() {
        *pending = Some(request);
        PENDING_FLAG.store(true, Ordering::Relaxed);
    }
}

/// F4's nearest-vehicle action also goes through the script thread.
pub fn request_bring() {
    menu::set_readout("vehicle.status", "queued for script VM...".to_owned());
    queue(Request::Action(Action::Bring));
}

enum Request {
    Nearest,
    Action(Action),
}

/// The prop-picker slots: the nearby prop models, nearest first.
pub(crate) const PROP_SLOTS: &[&str] = &["1 (nearest)", "2", "3", "4", "5", "6", "7", "8"];

enum Action {
    Bring,
    Repair,
    Enter,
    Summon(&'static VehicleClass, &'static Vehicle),
    Spawn(&'static VehicleClass, &'static Vehicle, bool),
    SpawnVehicleCopy {
        auto_enter: bool,
        to_spawner_readout: bool,
    },
    ClonePlayerPed,
    SpawnPassenger,
    SpawnGuard,
    SpawnNearestPedCopy,
    SpawnNearestObjectCopy,
    SpawnPropSlot(usize),
    ListProps,
    DeleteSpawnedProps,
}

impl Action {
    fn status_readout(&self) -> &'static str {
        match self {
            Action::ClonePlayerPed
            | Action::SpawnGuard
            | Action::SpawnNearestPedCopy
            | Action::SpawnNearestObjectCopy
            | Action::SpawnVehicleCopy {
                to_spawner_readout: true,
                ..
            } => "spawner.status",
            _ => "vehicle.status",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_supplied_catalog_is_complete_and_classified() {
        let classes = classes();
        let models = classes.iter().map(|class| class.models.len()).sum::<usize>();
        assert_eq!(models, 318, "every supplied model + 5 verified planes is in one class");
        let with_key = classes
            .iter()
            .flat_map(|class| class.models.iter())
            .filter(|model| model.key.is_some())
            .count();
        assert!(with_key >= 185, "expected at least 185 verified 64-bit vehicle keys, got {with_key}");
        assert!(classes.len() >= 21, "the source table has 24 classes including Planes");
        for group in GROUPS {
            assert!(
                classes.iter().any(|class| class.group == *group),
                "empty group: {group}"
            );
        }
        for class in classes {
            assert!(!class.models.is_empty(), "empty class: {}", class.name);
            assert_eq!(class.options.len(), class.models.len());
            assert!(class.models.iter().all(|model| model.hash != 0));
        }
    }

    #[test]
    fn the_supplied_hashes_and_keys_stay_paired() {
        let emerus = class_named("Super")
            .and_then(|class| selected(class, Some("Emerus")))
            .expect("Emerus is in Super");
        assert_eq!(emerus.hash, 0x4EE7_4355);
        assert_eq!(emerus.key, Some(0x9132_B1FA_6B15_6C7C));

        let (class, model) = key(0x9132_B1FA_6B15_6C7C).expect("the 64-bit key resolves");
        assert_eq!((class.name, model.name), ("Super", "Emerus"));
        assert!(key(0).is_none());

        let shamal = class_named("Planes")
            .and_then(|class| selected(class, Some("Shamal")))
            .expect("Shamal is in Planes");
        assert_eq!(shamal.key, Some(0xA12D_0ADF_B58E_0BC1));
    }

    #[test]
    fn the_vehicle_and_spawner_pages_are_installed() {
        let mut menu = menu::Menu::new();
        install(&mut menu);
        let names: Vec<&str> = menu.pages.iter().map(|page| page.name).collect();
        assert!(names.contains(&"Vehicles"));
        assert!(names.contains(&"Spawners"));
        for group in GROUPS {
            assert!(names.contains(group), "missing group page: {group}");
        }
        assert!(names.contains(&"Super"));
        assert!(names.contains(&"Helicopters"));
        assert!(names.contains(&"Planes"));
        assert_eq!(
            menu.readout("vehicle.nearest"),
            "not scanned — press Refresh nearest",
            "opening the catalog must not start a world scan"
        );

        let super_class = class_named("Super").unwrap();
        assert_eq!(menu.choice(super_class.choice), Some("Emerus"));
        assert_eq!(
            selected(super_class, Some("not a model")).map(|model| model.name),
            Some("Emerus"),
            "an invalid saved choice falls back to the first model"
        );
    }
}
