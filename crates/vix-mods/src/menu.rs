//! The in-game menu: state, navigation and the lines a renderer draws.
//!
//! Ported from Leonida-Buns-Menu's `menu.rs` (GPL-3.0-or-later), cut to the
//! generic pages: Settings, Overlay, Config, Profiles and Diagnostics. The
//! game's own pages come from [`crate::features`].
//!
//! The menu is shared process-wide ([`global`]) so code anywhere can register a
//! page or set a readout, and the present thread can draw the result without
//! knowing who wrote it. Pages nest: one list at a time, a breadcrumb strip
//! above it and a description below. Every item is addressed by name, so a
//! feature reads its own switch ([`toggle`], [`choice`]) without knowing the
//! layout.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use crate::keys::Key;

/// The menu's own version, shown in the footer and written into its files.
pub const VERSION: &str = "1.0.0";

/// The header written into every config and profile. Upstream's name is kept,
/// so a config exported from Leonida-Buns-Menu imports here (keys this menu
/// does not have are skipped).
const CONFIG_FORMAT: &str = "buns-menu-config";

/// The title drawn in the panel's header band.
pub const TITLE: &str = "VIX-PC";

/// What an imported file actually changed.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ApplyReport {
    pub applied: usize,
    pub skipped: usize,
    pub version: Option<String>,
}

/// What an item is, for navigation and for the renderer's colours.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Entry {
    /// A switch: Enter flips it.
    Toggle(&'static str),
    /// One of a short list: Left and Right move through it.
    Choice(&'static str),
    /// A value someone else sets; the cursor skips it.
    Readout(&'static str),
    /// A line of explanation; the cursor skips it.
    Note(&'static str),
    /// Something done once: Enter runs it ([`take_action`] picks it up).
    Action(&'static str),
    /// Another page, opened by name: Enter goes into it.
    Submenu(&'static str),
}

impl Entry {
    fn name(&self) -> Option<&'static str> {
        match self {
            Entry::Toggle(name)
            | Entry::Choice(name)
            | Entry::Readout(name)
            | Entry::Action(name)
            | Entry::Submenu(name) => Some(name),
            Entry::Note(_) => None,
        }
    }
}

/// One page: a name and the items on it, top to bottom.
#[derive(Debug)]
pub struct Page {
    /// Shown in the breadcrumb and used by [`Entry::Submenu`].
    pub name: &'static str,
    /// Items in display order.
    pub entries: Vec<Entry>,
}

impl Page {
    /// A page with no items.
    pub fn new(name: &'static str) -> Self {
        Page {
            name,
            entries: Vec::new(),
        }
    }

    /// Adds an item and returns the page, for chaining.
    #[must_use]
    pub fn with(mut self, entry: Entry) -> Self {
        self.entries.push(entry);
        self
    }

    fn selectable(entry: &Entry) -> bool {
        matches!(
            entry,
            Entry::Toggle(_) | Entry::Choice(_) | Entry::Action(_) | Entry::Submenu(_)
        )
    }
}

/// How a drawn line should look.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    /// The menu's own title (and the FPS box's first line).
    Title,
    /// The breadcrumb strip above the list.
    Header,
    /// An unselected item.
    Item,
    /// The item under the cursor.
    Selected,
    /// A readout's name and value.
    Readout,
    /// Explanation text.
    Note,
    /// The strip below the items, with the version and the frame rate.
    Footer,
}

/// One line for the renderer: text, the value against the right edge, and
/// how to colour it.
#[derive(Debug, Clone)]
pub struct Line {
    pub text: String,
    pub right: String,
    pub kind: Kind,
    /// The page entry this line shows, for a click or a hover on it (a long
    /// page shows only a window of its entries, so a line's place is not its
    /// entry's).
    pub entry: Option<usize>,
}

impl Line {
    pub fn left(text: impl Into<String>, kind: Kind) -> Line {
        Line {
            text: text.into(),
            right: String::new(),
            kind,
            entry: None,
        }
    }

    pub fn both(text: impl Into<String>, right: impl Into<String>, kind: Kind) -> Line {
        Line {
            text: text.into(),
            right: right.into(),
            kind,
            entry: None,
        }
    }

    fn of(mut self, entry: usize) -> Line {
        self.entry = Some(entry);
        self
    }
}

/// How many entries of a page are shown at once; a longer page scrolls with
/// the cursor (Layout > Rows > Visible rows).
fn visible_rows(choice: Option<&str>) -> usize {
    match choice {
        Some("8") => 8,
        Some("12") => 12,
        Some("16") => 16,
        Some("all") => usize::MAX,
        _ => 10,
    }
}

/// The first and one-past-last entry shown of `total`, keeping `cursor` in
/// view and as near the middle as the page allows.
fn window(total: usize, cursor: usize, rows: usize) -> (usize, usize) {
    if total <= rows {
        return (0, total);
    }
    let start = cursor.saturating_sub(rows / 2).min(total - rows);
    (start, start + rows)
}

/// A file picker: the files found in a folder, as labels and full paths.
#[derive(Debug)]
struct FileChoice {
    labels: Vec<String>,
    paths: Vec<PathBuf>,
    index: usize,
}

/// The menu itself.
#[derive(Debug)]
pub struct Menu {
    /// Every page, root first.
    pub pages: Vec<Page>,
    /// The pages open now: the first is always the root.
    pub stack: Vec<usize>,
    /// Index of the item under the cursor, over the current page's entries.
    pub cursor: usize,
    /// Whether the panel is drawn and the keys are taken.
    pub open: bool,
    toggles: BTreeMap<&'static str, bool>,
    choices: BTreeMap<&'static str, (&'static [&'static str], usize)>,
    /// Pickers of files in a local folder; not saved (a path is only valid on
    /// the machine it was found on).
    file_choices: BTreeMap<&'static str, FileChoice>,
    readouts: BTreeMap<&'static str, String>,
    actions: BTreeMap<&'static str, bool>,
    /// When each game action last went through, and when any did (spam guard).
    fired: BTreeMap<&'static str, Instant>,
    last_fired: Option<Instant>,
    /// Set by anything a player changed, cleared by a write.
    dirty: bool,
    /// A short message drawn at the top of the screen, and until when.
    toast: Option<(String, Instant)>,
}

static MENU: OnceLock<Mutex<Menu>> = OnceLock::new();

/// The shared menu, built (empty) on first use.
pub fn global() -> MutexGuard<'static, Menu> {
    let menu = MENU.get_or_init(|| Mutex::new(Menu::new()));
    menu.lock().unwrap_or_else(|e| e.into_inner())
}

impl Menu {
    /// An empty menu.
    pub fn new() -> Self {
        Menu {
            pages: Vec::new(),
            stack: vec![0],
            cursor: 0,
            open: false,
            toggles: BTreeMap::new(),
            choices: BTreeMap::new(),
            file_choices: BTreeMap::new(),
            readouts: BTreeMap::new(),
            actions: BTreeMap::new(),
            fired: BTreeMap::new(),
            last_fired: None,
            dirty: false,
            toast: None,
        }
    }

    /// Adds a page. The first one added is the root.
    pub fn add_page(&mut self, page: Page) {
        self.pages.push(page);
    }

    /// Registers a choice's options; the first is selected until the player
    /// or a saved file picks another. Calling it again keeps the selection.
    pub fn set_options(&mut self, name: &'static str, options: &'static [&'static str]) {
        self.choices.entry(name).or_insert((options, 0));
    }

    /// Swaps a choice's options for another list (a list that depends on another
    /// choice). The selected label stays selected if the new list has it.
    pub fn replace_options(&mut self, name: &'static str, options: &'static [&'static str]) {
        let keep = self
            .choice(name)
            .and_then(|label| options.iter().position(|o| *o == label))
            .unwrap_or(0);
        self.choices.insert(name, (options, keep));
    }

    /// Points a choice at the option with this label.
    pub fn set_choice(&mut self, name: &'static str, label: &str) {
        if let Some((options, index)) = self.choices.get_mut(name)
            && let Some(at) = options.iter().position(|option| *option == label)
            && *index != at
        {
            *index = at;
            self.dirty = true;
        }
    }

    /// Replaces a folder picker's files. If the selected file is still there,
    /// the cursor stays on it; otherwise it starts at the first file.
    pub fn set_file_options(&mut self, name: &'static str, files: Vec<(String, PathBuf)>) {
        let previous = self
            .file_choices
            .get(name)
            .and_then(|choice| choice.paths.get(choice.index))
            .cloned();
        let mut labels = Vec::with_capacity(files.len());
        let mut paths = Vec::with_capacity(files.len());
        let mut index = 0;
        for (label, path) in files {
            if previous.as_ref().is_some_and(|current| current == &path) {
                index = labels.len();
            }
            labels.push(label);
            paths.push(path);
        }
        self.file_choices.insert(
            name,
            FileChoice {
                labels,
                paths,
                index,
            },
        );
    }

    /// The file selected in a folder picker.
    pub fn selected_file(&self, name: &str) -> Option<PathBuf> {
        let choice = self.file_choices.get(name)?;
        choice.paths.get(choice.index).cloned()
    }

    /// Adds an entry to the root page, above "Close panel".
    pub fn add_root(&mut self, entry: Entry) {
        if let Some(page) = self.pages.first_mut() {
            let at = page
                .entries
                .iter()
                .position(|e| *e == Entry::Action("menu.close"))
                .unwrap_or(page.entries.len());
            page.entries.insert(at, entry);
        }
    }

    /// The page being shown, if the menu has any.
    pub fn current(&self) -> Option<&Page> {
        self.pages.get(*self.stack.last()?)
    }

    /// How deep the open page is; the root is 1.
    pub fn depth(&self) -> usize {
        self.stack.len()
    }

    /// The breadcrumb: every open page's name.
    pub fn path(&self) -> String {
        self.stack
            .iter()
            .filter_map(|i| self.pages.get(*i))
            .map(|p| p.name)
            .collect::<Vec<_>>()
            .join(" > ")
    }

    fn selectable_at(&self, index: usize) -> bool {
        self.current()
            .and_then(|p| p.entries.get(index))
            .is_some_and(Page::selectable)
    }

    fn settle(&mut self) {
        self.cursor = 0;
        if !self.selectable_at(0) {
            self.move_cursor(1);
        }
    }

    /// Moves the cursor by `step`, staying on selectable items and wrapping.
    pub fn move_cursor(&mut self, step: isize) {
        let Some(page) = self.current() else { return };
        let count = page.entries.len();
        if count == 0 {
            return;
        }
        let mut index = self.cursor;
        for _ in 0..count {
            index = (index as isize + step).rem_euclid(count as isize) as usize;
            if self.selectable_at(index) {
                self.cursor = index;
                return;
            }
        }
    }

    /// Opens the submenu under the cursor, if it is one.
    pub fn enter(&mut self) {
        let Some(Entry::Submenu(name)) = self
            .current()
            .and_then(|p| p.entries.get(self.cursor))
            .copied()
        else {
            return;
        };
        let Some(index) = self.pages.iter().position(|p| p.name == name) else {
            tracing::warn!(page = name, "menu submenu has no page");
            return;
        };
        self.stack.push(index);
        self.settle();
    }

    /// Closes the open submenu; at the root it does nothing.
    pub fn back(&mut self) {
        if self.stack.len() > 1 {
            self.stack.pop();
            self.settle();
        }
    }

    /// Puts the cursor on `index`, if that item can take it.
    pub fn point_at(&mut self, index: usize) -> bool {
        if !self.selectable_at(index) {
            return false;
        }
        self.cursor = index;
        true
    }

    /// A click on the item at `index`: selects it, then does what Enter does
    /// (or steps a choice).
    pub fn click(&mut self, index: usize) -> bool {
        if !self.point_at(index) {
            return false;
        }
        if matches!(
            self.current().and_then(|p| p.entries.get(index)),
            Some(Entry::Choice(_))
        ) {
            self.turn(1);
        } else {
            self.activate();
        }
        true
    }

    /// Flips the toggle at the cursor, runs the action there, or opens the
    /// submenu there.
    pub fn activate(&mut self) {
        let Some(entry) = self
            .current()
            .and_then(|p| p.entries.get(self.cursor))
            .copied()
        else {
            return;
        };
        match entry {
            Entry::Toggle(name) => {
                let value = self.toggles.entry(name).or_insert(false);
                *value = !*value;
                self.dirty = true;
                tracing::info!(feature = name, on = *value, "mod menu toggle");
            }
            Entry::Action(name) => {
                if !name.starts_with("menu.") && !self.may_fire(name, Instant::now()) {
                    return;
                }
                match name {
                    "menu.close" => {
                        self.open = false;
                        return;
                    }
                    "menu.profile.save" => {
                        let line = self.save_profile();
                        self.set_readout("menu.profile.status", line);
                    }
                    "menu.profile.load" => {
                        let line = self.load_profile();
                        self.set_readout("menu.profile.status", line);
                    }
                    "menu.profile.export" => {
                        let line = self.export_profile();
                        self.set_readout("menu.profile.status", line);
                    }
                    "menu.profile.import" => {
                        let line = self.import_profile();
                        self.set_readout("menu.profile.status", line);
                    }
                    "menu.profile.open" => {
                        let line = open_folder(&profiles_dir());
                        self.set_readout("menu.profile.status", line);
                    }
                    "menu.config.export" => {
                        let line = self.export_config();
                        self.set_readout("menu.config.status", line);
                    }
                    "menu.config.import" => {
                        let line = self.import_config();
                        self.set_readout("menu.config.status", line);
                    }
                    "menu.config.open" => {
                        let line = open_folder(&config_dir());
                        self.set_readout("menu.config.status", line);
                    }
                    "menu.config.refresh" => {
                        let count = self.refresh_config_files();
                        let line = if count == 0 {
                            format!(
                                "no .cfg files in {} or {}",
                                config_dir().display(),
                                imports_dir().display()
                            )
                        } else {
                            format!("found {count} config(s); Left/Right chooses")
                        };
                        self.set_readout("menu.config.status", line);
                    }
                    "menu.config.reset" | "menu.theme.reset" => {
                        self.reset_theme();
                        self.set_readout("menu.config.status", "panel settings reset to defaults");
                    }
                    _ => {}
                }
                // Everything else is picked up by whoever owns it (take_action).
                self.actions.insert(name, true);
                tracing::info!(action = name, "mod menu action");
            }
            Entry::Submenu(_) => self.enter(),
            Entry::Choice(_) | Entry::Readout(_) | Entry::Note(_) => {}
        }
    }

    /// Spam guard for actions that reach the game: a press is dropped while the same
    /// action's last press is still waiting to be picked up, within SAME_GAP of it, or
    /// within ANY_GAP of any other game action. Rapid presses used to stack game work
    /// (spawns, explosions, teleports) faster than the game could take it.
    fn may_fire(&mut self, name: &'static str, now: Instant) -> bool {
        const SAME_GAP: Duration = Duration::from_millis(600);
        const ANY_GAP: Duration = Duration::from_millis(150);
        let waiting = self.actions.get(name).copied().unwrap_or(false);
        let same = self
            .fired
            .get(name)
            .is_some_and(|at| now.saturating_duration_since(*at) < SAME_GAP);
        let any = self
            .last_fired
            .is_some_and(|at| now.saturating_duration_since(at) < ANY_GAP);
        if waiting || same || any {
            return false;
        }
        self.fired.insert(name, now);
        self.last_fired = Some(now);
        true
    }

    fn refresh_config_files(&mut self) -> usize {
        ensure_dirs();
        let files = config_files();
        let count = files.len();
        let files = files
            .into_iter()
            .map(|path| (file_label(&path, &config_dir()), path))
            .collect();
        self.set_file_options("menu.config.file", files);
        count
    }

    fn profile_path(&self) -> PathBuf {
        let slot = self.choice("menu.profile").unwrap_or("1");
        profiles_dir().join(format!("slot{slot}.cfg"))
    }

    fn save_profile(&mut self) -> String {
        ensure_dirs();
        let path = self.profile_path();
        match std::fs::write(&path, self.settings_text()) {
            Ok(()) => format!("saved {}", path.display()),
            Err(e) => format!("save failed: {e}"),
        }
    }

    fn load_profile(&mut self) -> String {
        ensure_dirs();
        let path = self.profile_path();
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                let report = self.apply_settings(&text);
                self.dirty = true;
                self.autosave();
                format!(
                    "loaded {} ({} keys, {} skipped)",
                    path.display(),
                    report.applied,
                    report.skipped
                )
            }
            Err(e) => format!("no profile at {} ({e})", path.display()),
        }
    }

    fn export_profile(&mut self) -> String {
        ensure_dirs();
        let slot = self.choice("menu.profile").unwrap_or("1");
        let text =
            std::fs::read_to_string(self.profile_path()).unwrap_or_else(|_| self.settings_text());
        let plain = profiles_dir().join("export.cfg");
        let archive = exports_dir().join(format!("profile-slot{slot}-{}.cfg", stamp()));
        write_both(&plain, &archive, &text)
    }

    fn import_profile(&mut self) -> String {
        ensure_dirs();
        let source = [
            profiles_dir().join("import.cfg"),
            imports_dir().join("profile.cfg"),
        ]
        .into_iter()
        .find(|path| path.is_file())
        .or_else(|| newest_cfg(&imports_dir(), Some("profile")));
        let Some(source) = source else {
            return format!(
                "put a profile at {} or {}",
                profiles_dir().join("import.cfg").display(),
                imports_dir().join("profile.cfg").display()
            );
        };
        match std::fs::read_to_string(&source) {
            Ok(text) => {
                if !looks_like_config(&text) {
                    return format!("{} is not a menu profile", source.display());
                }
                let report = self.apply_settings(&text);
                self.dirty = true;
                let saved = self.save_profile();
                self.autosave();
                format!(
                    "imported {} ({} keys, {} skipped); {saved}",
                    source.display(),
                    report.applied,
                    report.skipped
                )
            }
            Err(e) => format!("read {}: {e}", source.display()),
        }
    }

    fn export_config(&mut self) -> String {
        ensure_dirs();
        let plain = config_dir().join("export.cfg");
        let archive = exports_dir().join(format!("menu-{}.cfg", stamp()));
        write_both(&plain, &archive, &self.settings_text())
    }

    fn import_config(&mut self) -> String {
        ensure_dirs();
        let source = self.selected_file("menu.config.file").or_else(|| {
            [
                config_dir().join("import.cfg"),
                imports_dir().join("import.cfg"),
            ]
            .into_iter()
            .find(|path| path.is_file())
            .or_else(|| newest_cfg(&imports_dir(), None))
        });
        let Some(source) = source else {
            return format!(
                "put a .cfg at {} or {}",
                config_dir().join("import.cfg").display(),
                imports_dir().join("import.cfg").display()
            );
        };
        let text = match std::fs::read_to_string(&source) {
            Ok(text) => text,
            Err(e) => return format!("read {}: {e}", source.display()),
        };
        if !looks_like_config(&text) {
            return format!("{} is not a menu config", source.display());
        }
        // Keep a copy of the current file before applying the import.
        if let Ok(current) = std::fs::read_to_string(settings_path()) {
            let _ = std::fs::write(
                exports_dir().join(format!("pre-import-{}.cfg", stamp())),
                current,
            );
        }
        let report = self.apply_settings(&text);
        self.dirty = true;
        self.autosave();
        format!(
            "imported {} ({} keys, {} skipped)",
            source.display(),
            report.applied,
            report.skipped
        )
    }

    fn reset_theme(&mut self) {
        for (name, value) in DEFAULT_CHOICES {
            self.set_choice(name, value);
        }
        for (name, on) in DEFAULT_TOGGLES {
            self.set_toggle(name, on);
        }
        self.dirty = true;
    }

    /// Every toggle and choice as text, one per line.
    pub fn settings_text(&self) -> String {
        let mut out = String::from("# mod menu settings\n");
        out.push_str(&format!(
            "format={CONFIG_FORMAT}\nversion={VERSION}\nschema=1\n"
        ));
        for (name, value) in &self.toggles {
            out.push_str(&format!("toggle {name}={}\n", u8::from(*value)));
        }
        for (name, (options, index)) in &self.choices {
            if let Some(label) = options.get(*index) {
                out.push_str(&format!("choice {name}={label}\n"));
            }
        }
        out
    }

    /// Applies text written by [`Menu::settings_text`]. Names this menu does
    /// not know are skipped, so a file from another version does no harm.
    pub fn apply_settings(&mut self, text: &str) -> ApplyReport {
        let mut report = ApplyReport::default();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some((key, value)) = line.split_once('=') {
                match key.trim() {
                    "version" => {
                        report.version = Some(value.trim().to_owned());
                        continue;
                    }
                    "format" | "schema" => continue,
                    _ => {}
                }
            }
            let Some((kind, rest)) = line.split_once(' ') else {
                report.skipped += 1;
                continue;
            };
            let Some((name, value)) = rest.split_once('=') else {
                report.skipped += 1;
                continue;
            };
            let applied = match kind {
                "toggle" => self
                    .toggles
                    .get_mut(name)
                    .map(|slot| *slot = value == "1")
                    .is_some(),
                "choice" => self
                    .choices
                    .get_mut(name)
                    .and_then(|(options, index)| {
                        options
                            .iter()
                            .position(|o| *o == value)
                            .map(|at| *index = at)
                    })
                    .is_some(),
                _ => false,
            };
            if applied {
                report.applied += 1;
            } else {
                report.skipped += 1;
            }
        }
        report
    }

    /// Reads the saved settings, if there are any.
    fn load(&mut self) {
        if let Ok(text) = std::fs::read_to_string(settings_path()) {
            let report = self.apply_settings(&text);
            if report.applied + report.skipped > 0 {
                self.set_readout(
                    "menu.config.status",
                    format!("loaded {} settings", report.applied),
                );
            }
        }
    }

    /// Writes the settings if anything changed since the last write.
    pub fn autosave(&mut self) {
        if !std::mem::take(&mut self.dirty) {
            return;
        }
        let path = settings_path();
        ensure_dirs();
        match std::fs::write(&path, self.settings_text()) {
            Ok(()) => tracing::debug!(path = %path.display(), "mod menu settings saved"),
            Err(e) => {
                tracing::warn!(error = %e, path = %path.display(), "mod menu settings not saved");
            }
        }
    }

    /// Takes a pending action, so it runs exactly once.
    pub fn take_action(&mut self, name: &str) -> bool {
        self.actions.remove(name).unwrap_or(false)
    }

    /// Moves the choice at the cursor, wrapping; does nothing elsewhere.
    pub fn turn(&mut self, step: isize) {
        let Some(Entry::Choice(name)) = self
            .current()
            .and_then(|p| p.entries.get(self.cursor))
            .copied()
        else {
            return;
        };
        if let Some((options, index)) = self.choices.get_mut(name) {
            let count = options.len();
            if count > 0 {
                *index = (*index as isize + step).rem_euclid(count as isize) as usize;
                self.dirty = true;
                tracing::info!(feature = name, option = options[*index], "mod menu choice");
            }
            return;
        }
        if let Some(choice) = self.file_choices.get_mut(name) {
            let count = choice.labels.len();
            if count > 0 {
                choice.index = (choice.index as isize + step).rem_euclid(count as isize) as usize;
            }
        }
    }

    /// Whether the toggle `name` is on (off until something turns it on).
    pub fn toggle(&self, name: &str) -> bool {
        self.toggles.get(name).copied().unwrap_or(false)
    }

    /// Sets a toggle from code; a real change is saved at the next autosave.
    pub fn set_toggle(&mut self, name: &'static str, value: bool) {
        if self.toggles.insert(name, value) != Some(value) {
            self.dirty = true;
        }
    }

    /// The selected option of a choice.
    pub fn choice(&self, name: &str) -> Option<&'static str> {
        let (options, index) = self.choices.get(name)?;
        options.get(*index).copied()
    }

    /// The options a choice offers now.
    pub fn options(&self, name: &str) -> Option<&'static [&'static str]> {
        self.choices.get(name).map(|(options, _)| *options)
    }

    /// A readout's current text, or empty.
    pub fn readout(&self, name: &str) -> &str {
        self.readouts.get(name).map(String::as_str).unwrap_or("")
    }

    /// Sets a readout from code; `""` clears it.
    pub fn set_readout(&mut self, name: &'static str, value: impl Into<String>) {
        self.readouts.insert(name, value.into());
    }

    /// Takes one key, returning whether the menu used it. F8 always toggles
    /// the panel; while it is open, the rest are consumed.
    pub fn key(&mut self, key: Key) -> bool {
        if key == Key::F8 {
            self.open = !self.open;
            return true;
        }
        if !self.open {
            return false;
        }
        match key {
            Key::Up => self.move_cursor(-1),
            Key::Down => self.move_cursor(1),
            Key::Left => {
                if self.on_choice() {
                    self.turn(-1);
                } else {
                    self.back();
                }
            }
            Key::Right => {
                if self.on_choice() {
                    self.turn(1);
                } else {
                    self.enter();
                }
            }
            Key::Enter => self.activate(),
            Key::Esc | Key::Delete => {
                if self.depth() > 1 {
                    self.back();
                } else {
                    self.open = false;
                }
            }
            Key::F8 => unreachable!("handled above"),
        }
        true
    }

    fn on_choice(&self) -> bool {
        matches!(
            self.current().and_then(|p| p.entries.get(self.cursor)),
            Some(Entry::Choice(_))
        )
    }

    /// Shows `text` at the top of the screen for the Overlay page's time.
    pub fn notify(&mut self, text: impl Into<String>) {
        let seconds: f32 = self
            .choice("overlay.toast.seconds")
            .and_then(|s| s.parse().ok())
            .unwrap_or(1.5);
        self.toast = Some((
            text.into(),
            Instant::now() + Duration::from_secs_f32(seconds),
        ));
    }

    /// The message to draw now, if one is showing.
    pub fn toast(&mut self) -> Option<String> {
        match &self.toast {
            Some((text, until)) if Instant::now() < *until => Some(text.clone()),
            Some(_) => {
                self.toast = None;
                None
            }
            None => None,
        }
    }

    /// The panel, line by line, as the renderer draws it: the breadcrumb with
    /// the count, the rows with their values, a footer and the hint.
    pub fn lines(&self) -> Vec<Line> {
        let mut out = Vec::new();
        let page = self.current();
        let total = page.map_or(0, |p| p.entries.len());
        let count = if total == 0 {
            "0/0".to_owned()
        } else {
            format!("{}/{}", (self.cursor + 1).min(total), total)
        };
        out.push(Line::both(self.path(), count, Kind::Header));
        if let Some(page) = page {
            let (start, end) = window(total, self.cursor, visible_rows(self.choice("menu.rows")));
            if start > 0 {
                out.push(Line::left(format!("^ {start} more"), Kind::Note));
            }
            for (i, entry) in page.entries.iter().enumerate().take(end).skip(start) {
                let kind = if i == self.cursor {
                    Kind::Selected
                } else {
                    Kind::Item
                };
                let line = match entry {
                    Entry::Toggle(name) => Line::both(
                        label(entry),
                        if self.toggle(name) { "ON" } else { "OFF" },
                        kind,
                    ),
                    Entry::Choice(name) => {
                        let option = self
                            .choices
                            .get(name)
                            .and_then(|(options, index)| options.get(*index).copied())
                            .or_else(|| {
                                self.file_choices.get(name).and_then(|choice| {
                                    choice.labels.get(choice.index).map(String::as_str)
                                })
                            })
                            .unwrap_or("none");
                        Line::both(label(entry), format!("‹ {} ›", fit(option, 28)), kind)
                    }
                    Entry::Readout(name) => {
                        Line::both(label(entry), fit(self.readout(name), 28), Kind::Readout)
                    }
                    Entry::Note(text) => Line::left(*text, Kind::Note),
                    Entry::Action(_) | Entry::Submenu(_) => Line::both(label(entry), "›", kind),
                };
                out.push(line.of(i));
            }
            if end < total {
                out.push(Line::left(format!("v {} more", total - end), Kind::Note));
            }
        }
        if self.toggles.get("menu.footer").copied().unwrap_or(true) {
            let fps = fit(self.readout("fps"), 18);
            out.push(Line::both(
                format!("mod menu v{VERSION}"),
                fps,
                Kind::Footer,
            ));
        }
        if self.toggles.get("menu.hints").copied().unwrap_or(true) {
            let hint = page
                .and_then(|p| p.entries.get(self.cursor))
                .map_or("", hint);
            out.push(Line::left(hint, Kind::Note));
        }
        out
    }
}

impl Default for Menu {
    fn default() -> Self {
        Menu::new()
    }
}

// ---------------------------------------------------------------------------
// Files

/// Where the menu keeps its settings, profiles and exports:
/// `VICTORY_MOD_MENU_DIR`, or `%LOCALAPPDATA%\VIctory\vice-tay-mods\mod-menu`. Outside the
/// build, so a new build opens with the same settings.
pub fn root_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("VICTORY_MOD_MENU_DIR").filter(|d| !d.is_empty()) {
        return PathBuf::from(dir);
    }
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("VIctory")
        .join("vice-tay-mods")
        .join("mod-menu")
}

pub fn config_dir() -> PathBuf {
    root_dir().join("config")
}

pub fn profiles_dir() -> PathBuf {
    config_dir().join("profiles")
}

pub fn imports_dir() -> PathBuf {
    config_dir().join("imports")
}

pub fn exports_dir() -> PathBuf {
    config_dir().join("exports")
}

fn settings_path() -> PathBuf {
    config_dir().join("menu.cfg")
}

fn ensure_dirs() {
    for dir in [config_dir(), profiles_dir(), imports_dir(), exports_dir()] {
        let _ = std::fs::create_dir_all(dir);
    }
}

/// Every `.cfg` a person put in the config folder or its imports folder,
/// newest first; the menu's own `menu.cfg` and `export.cfg` stay out.
fn config_files() -> Vec<PathBuf> {
    let mut files = Vec::new();
    for dir in [config_dir(), imports_dir()] {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file()
                && is_cfg(&path)
                && path != settings_path()
                && path != config_dir().join("export.cfg")
            {
                files.push(path);
            }
        }
    }
    files.sort_by(|a, b| {
        let modified = |path: &Path| path.metadata().and_then(|m| m.modified()).ok();
        modified(b)
            .cmp(&modified(a))
            .then_with(|| a.file_name().cmp(&b.file_name()))
    });
    files.dedup();
    files
}

fn is_cfg(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("cfg"))
}

fn file_label(path: &Path, root: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

fn newest_cfg(dir: &Path, prefix: Option<&str>) -> Option<PathBuf> {
    std::fs::read_dir(dir)
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            is_cfg(path)
                && prefix.is_none_or(|prefix| {
                    path.file_name()
                        .and_then(|name| name.to_str())
                        .is_some_and(|name| name.starts_with(prefix))
                })
        })
        .max_by_key(|path| path.metadata().and_then(|m| m.modified()).ok())
}

fn write_both(plain: &Path, archive: &Path, text: &str) -> String {
    let errors: Vec<String> = [plain, archive]
        .into_iter()
        .filter_map(|path| {
            std::fs::write(path, text)
                .err()
                .map(|e| format!("{}: {e}", path.display()))
        })
        .collect();
    if errors.is_empty() {
        format!("exported {} and {}", plain.display(), archive.display())
    } else {
        format!("export failed: {}", errors.join("; "))
    }
}

fn stamp() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Opens one of the menu's own folders in Explorer. The only program the menu
/// ever starts, and only on a folder it made.
fn open_folder(path: &Path) -> String {
    let _ = std::fs::create_dir_all(path);
    #[cfg(windows)]
    {
        match std::process::Command::new("explorer.exe").arg(path).spawn() {
            Ok(_) => format!("opened {}", path.display()),
            Err(e) => format!("open failed: {e}"),
        }
    }
    #[cfg(not(windows))]
    {
        format!("folder: {}", path.display())
    }
}

/// A header from this menu (or upstream's), or the headerless `toggle` and
/// `choice` lines older files had. Refuses an unrelated `.cfg`.
fn looks_like_config(text: &str) -> bool {
    let mut settings = false;
    for line in text.lines() {
        let line = line.trim();
        if let Some(format) = line.strip_prefix("format=") {
            return format.trim() == CONFIG_FORMAT;
        }
        if line.starts_with("toggle ") || line.starts_with("choice ") {
            settings = true;
        }
    }
    settings
}

// ---------------------------------------------------------------------------
// Names a person reads

/// A feature's name as a person reads it. Names not listed are made from the
/// key: `clock.show` reads "Clock Show".
fn label(entry: &Entry) -> String {
    let Some(name) = entry.name() else {
        return String::new();
    };
    if matches!(entry, Entry::Submenu(_)) {
        return name.to_owned();
    }
    if name.starts_with("vehicle.class.") {
        return "Model".to_owned();
    }
    if name.starts_with("vehicle.summon.") {
        return "Summon selected".to_owned();
    }
    if let Some(known) = crate::more::label(name)
        .or_else(|| crate::kit::label(name))
        .or_else(|| crate::zombie::label(name))
        .or_else(|| crate::kit2::label(name))
        .or_else(|| crate::tricks::label(name))
        .or_else(|| crate::sticky::label(name))
        .or_else(|| crate::camprobe::label(name))
    {
        return known.to_owned();
    }
    let known = match name {
        // The game features' rows (upstream's names).
        "vehicle.spawn" => "Spawn selected",
        "vehicle.spawn.enter" => "Spawn into driver seat",
        "vehicle.spawn.copy" => "Spawn copy of nearest",
        "vehicle.nearest" => "Nearest vehicle",
        "vehicle.picked" => "Selected",
        "vehicle.bring" => "Bring nearest",
        "vehicle.repair" => "Repair & wash",
        "vehicle.enter" => "Enter nearest",
        "vehicle.refresh" => "Refresh nearest",
        "spawner.guard" => "Spawn bodyguard",
        "spawner.squad" => "Spawn bodyguard squad (3)",
        "extras.gangwar" => "Gang war",
        "extras.meteor" => "Meteor shower",
        "extras.airstrike" => "Airstrike on map marker",
        "extras.blackhole" => "Black hole",
        "extras.nitro" => "Nitro (hold N)",
        "spawner.clone_player" => "Clone player ped",
        "spawner.copy_ped" => "Spawn copy of nearest ped",
        "spawner.copy_vehicle" => "Spawn copy of nearest car",
        "spawner.copy_object" => "Spawn prop (nearest model)",
        "spawner.prop_choice" => "Prop to spawn",
        "spawner.spawn_prop" => "Spawn chosen prop",
        "spawner.list_props" => "List nearby prop models",
        "spawner.delete_props" => "Delete spawned props",
        "wardrobe.outfit" => "Outfit",
        "wardrobe.worn" => "Worn items",
        "wardrobe.strip" => "Strip clothes",
        "wardrobe.outfit.next" => "Next outfit",
        "wardrobe.strip.nearby" => "Strip everyone nearby",
        "vehicle.passenger" => "Add random passenger",
        "wardrobe.outfit.prev" => "Previous outfit",
        "wardrobe.outfit.reset" => "Reset default outfit",
        "wardrobe.item.remove" => "Remove next clothing item",
        "wardrobe.props.drop" => "Drop hats & props",
        "wardrobe.clean" => "Clean blood & dirt",
        "wardrobe.scan" => "Scan wardrobe",
        "wardrobe.character" => "Character",
        "wardrobe.model.swap" => "Become selected character",
        "wardrobe.model.nearest" => "Become nearest ped",
        "wardrobe.model.restore" => "Restore original model",
        "wardrobe.ped.spawn" => "Spawn selected character",
        "wardrobe.pedgroup" => "Model group",
        "wardrobe.pedmodel" => "Model",
        "wardrobe.pedmodel.become" => "Become this model",
        "wardrobe.pedmodel.spawn" => "Spawn this model",
        "weather.type" => "Weather",
        "weather.set" => "Set weather",
        "weather.random" => "Random weather",
        "weather.clear" => "Clear weather override",
        "weather.freeze" => "Freeze weather",
        "weather.time" => "Time of day",
        "weather.time.set" => "Set time",
        "weather.time.hold" => "Hold clock",
        "weather.time.status" => "Clock",
        "money.amount" => "Amount",
        "money.add" => "Add cash",
        "money.take" => "Take cash",
        "money.set" => "Set exact cash",
        "money.undo" => "Undo last change",
        "weapons.collection" => "Loadout",
        "weapons.give.collection" => "Give selected loadout",
        "weapons.give.set" => "Give my set",
        "weapons.try.next" => "Try next gun",
        "weapons.keep.this" => "Keep this gun in my set",
        "weapons.clear.set" => "Empty my set",
        "weapons.give.full" => "Give weapons (guns + explosives)",
        "weapons.infinite.clip" => "Infinite clip",
        "weapons.refill" => "Refill current weapon",
        "weapons.fillclip" => "Fill current clip",
        "weapons.removeammo" => "Remove all ammo",
        "player.hold" => "Hold position",
        "player.fly" => "Fly (no-clip)",
        "player.noclip.speed" => "Fly speed",
        "player.god" => "God mode",
        "extras.heal" => "Heal",
        "extras.autoheal" => "Keep health full",
        "extras.wanted.clear" => "Clear wanted level",
        "extras.wanted.profile" => "Fix criminal profile",
        "extras.body.status" => "Body",
        "extras.body.skinny" => "Body: skinny",
        "extras.body.normal" => "Body: normal",
        "extras.body.buff" => "Body: buff",
        "extras.body.hulk" => "Body: Hulk",
        "extras.wanted.never" => "Never wanted",
        "extras.invisible" => "Invisible",
        "extras.moverate" => "Fast-run speed",
        "extras.fastrun" => "Fast run",
        "extras.vehicle.boost" => "Boost",
        "extras.vehicle.flip" => "Flip upright",
        "extras.vehicle.invincible" => "Invincible vehicle",
        "extras.vehicle.tyres" => "Bulletproof tyres",
        "extras.vehicle.doors" => "Close all doors",
        "extras.vehicle.windows" => "Remove windows",
        "extras.timescale" => "Slow motion",
        "extras.timescale.apply" => "Set game speed",
        "extras.timescale.hold" => "Hold game speed",
        "extras.radius" => "Radius",
        "extras.area.clear" => "Clear area",
        "extras.explode.ahead" => "Explosion ahead",
        "extras.explode.peds" => "Blow up nearby peds",
        "extras.headshots" => "Pop heads (real hits)",
        "extras.headshots.test" => "Pop heads: visible test",
        "extras.pop.heads" => "Pop heads nearby",
        "extras.pop.cycle" => "Pop heads: next weapon",
        "extras.pop.relearn" => "Pop heads: learn the head again",
        "fun.riot" => "Riot",
        "fun.handsup" => "Hands up",
        "fun.fire" => "Set people on fire",
        "fun.drunk" => "Get everyone drunk",
        "fun.lightning" => "Lightning strike",
        "fun.carpet" => "Carpet bomb",
        "fun.shockwave" => "Shockwave",
        "fun.floatcars" => "Floating cars",
        "fun.traffic" => "Traffic",
        "fun.people" => "People",
        "fun.attackme" => "Everyone attacks you",
        "fun.come" => "Everyone come here",
        "fun.jump" => "Everyone jump",
        "fun.cower" => "Everyone cower",
        "fun.calm" => "Everyone calm down",
        "fun.freeze" => "Freeze people",
        "fun.unfreeze" => "Unfreeze people",
        "fun.ghost" => "Ghost people",
        "fun.solid" => "Undo ghost people",
        "fun.orbit" => "Cars circle you",
        "fun.follow" => "Cars follow you",
        "fun.bounce" => "Bouncing cars",
        "fun.quake" => "Earthquake",
        "fun.cars.go" => "Launch cars forward",
        "fun.cars.back" => "Launch cars backwards",
        "fun.cars.freeze" => "Freeze cars",
        "fun.cars.unfreeze" => "Unfreeze cars",
        "fun.cars.doors" => "Open all doors",
        "fun.cars.doorsoff" => "Break all doors off",
        "fun.cars.engines" => "Kill engines",
        "fun.fireworks" => "Fireworks",
        "fun.chaos" => "Chaos mode",
        "fun.fastday" => "Fast day",
        "fun.storm" => "Lightning storm",
        "grenade.learn" => "Learn grenade",
        "grenade.status" => "Grenade",
        "fun.quickkeys" => "Quick keys (number pad)",
        "fun.nuke" => "Nuke",
        "fun.trail" => "Blast trail",
        "fun.stare" => "Everyone stare at you",
        "fun.outcars" => "Everyone out of their cars",
        "fun.tornado" => "Car tornado",
        "fun.nogravity" => "No gravity cars",
        "menu.move" => "Move while menu is open",
        "script.log" => "Script log",
        "script.status" => "Status",
        "script.mark.start" => "Mark: mission started",
        "script.mark.pass" => "Mark: mission passed",
        "script.mark.fail" => "Mark: mission failed",
        "extras.dismember" => "Dismember nearby",
        "extras.dismember.how" => "Dismember: method",
        "extras.bulletpower" => "Bullet power",
        "extras.cars.drop" => "Drop cars on people",
        "extras.pop.weapon" => "Pop heads weapon",
        "extras.peds.kill" => "Kill everyone nearby",
        "extras.cars.launch" => "Launch nearby cars",
        "extras.cars.explode" => "Blow up nearby cars",
        "extras.launch.me" => "Launch my vehicle",
        "extras.ring" => "Explosion ring",
        "extras.boom.type" => "Explosion type",
        "extras.boom.power" => "Explosion power",
        "extras.peds.hide" => "Hide nearby people",
        "extras.peds.show" => "Show nearby people",
        "extras.cars.repairall" => "Repair all nearby cars",
        "extras.car.hop" => "Hop my car",
        "extras.model.save" => "Save nearest model",
        "extras.model.spawn" => "Spawn saved model",
        "extras.model.saved" => "Saved model",
        "extras.tp.forward" => "Teleport forward",
        "extras.tp.objective" => "Teleport to mission objective",
        "extras.physgun" => "Physics gun (E grabs someone)",
        "extras.headpop" => "Head pop power (B)",
        "gauntlet.power" => "Power Stone: shockwave",
        "gauntlet.space" => "Space Stone: teleport where you look",
        "gauntlet.reality" => "Reality Stone: bend gravity",
        "gauntlet.soul" => "Soul Stone: bind souls",
        "gauntlet.time" => "Time Stone: slow time",
        "gauntlet.mind" => "Mind Stone: turn them on each other",
        "gauntlet.snap" => "The Snap",
        "extras.headpop.shots" => "Pop on headshot",
        "fun4.gravity" => "World gravity",
        "fun4.rain" => "Rain",
        "fun4.wind" => "Wind",
        "world.winddir" => "Wind direction",
        "world.sea" => "Sea",
        "world.impacts" => "Bullet hit size",
        "world.farlights" => "Distant city lights off",
        "world.daylength" => "Day length",
        "supes.laser" => "Laser eyes (hold H)",
        "supes.chain" => "Chain reaction pops",
        "supes.slam" => "Hulk slam",
        "supes.cannon" => "Human cannon (U)",
        "supes.carlauncher" => "Car launcher gun",
        "skydive.height" => "Skydive height",
        "skydive.go" => "Skydive!",
        "skydive.nolimit" => "Sky limit off",
        "skyjet.spawn" => "Spawn frozen jet in the sky",
        "skyjet.drop" => "Drop the jet",
        "skyjet.save" => "Save this plane as the sky jet",
        "skyjet.reset" => "Sky jet back to the Jet 2",
        "crusher.spawn" => "Spawn crusher cars",
        "crusher.on" => "Crush who I shoot",
        "freeze.time" => "Freeze time (you still move)",
        "aimbot.on" => "Aimbot",
        "vehicle.switchseat" => "Switch seats",
        "aimbot.cone" => "Aimbot reach",
        "esp.on" => "ESP boxes",
        "esp.range" => "ESP distance",
        "fun4.float" => "Float people",
        "fun4.ground" => "Give people gravity back",
        "fun4.carpower" => "Car power",
        "fun4.wheelie" => "Wheelies",
        "fun4.tyres" => "Pop nearby tyres",
        "fun4.touchboom" => "Cars explode on contact",
        "extras.peds.rain" => "Rain people",
        "extras.peds.bring" => "Bring everyone to me",
        "extras.cars.rain" => "Car rain",
        "extras.chaos.heal" => "Full heal",
        "extras.chaos.god" => "God mode (30 s)",
        "extras.chaos.invisible" => "Invisible (20 s)",
        "extras.chaos.sprint" => "Super sprint (30 s)",
        "extras.chaos.strike" => "Air strike",
        "extras.chaos.sweep" => "Clean sweep",
        "extras.chaos.wanted" => "Cops forgive you",
        "extras.chaos.weather" => "Random weather",
        "extras.chaos.teleport" => "Teleport to waypoint",
        n if n.ends_with(".status") && !n.starts_with("menu.") => "Result",
        "render.stats" => "Stats panel (F3)",
        "render.scale" => "Menu scale",
        "frame.size" => "Picture size",
        "overlay.fps" => "FPS box",
        "overlay.corner" => "Corner",
        "overlay.size" => "Size",
        "overlay.toast.scale" => "Notification size",
        "overlay.toast.seconds" => "Notification time",
        "overlay.frame" => "Frame time",
        "menu.banner" => "Header band",
        "menu.border" => "Border",
        "menu.particles" => "Particles",
        "menu.motion" => "Animations",
        "menu.theme" => "Theme",
        "menu.opacity" => "Opacity",
        "menu.color.sel.a" => "Highlight A",
        "menu.color.sel.b" => "Highlight B",
        "menu.color.edge.a" => "Border A",
        "menu.color.edge.b" => "Border B",
        "menu.color.ink" => "Background",
        "menu.color.text" => "Text",
        "menu.color.title" => "Bright title",
        "menu.color.header" => "Breadcrumb",
        "menu.color.strip" => "Header strip",
        "menu.color.selected" => "Selected text",
        "menu.color.value" => "Values",
        "menu.color.readout" => "Readouts",
        "menu.color.note" => "Hints",
        "menu.color.footer" => "Footer text",
        "menu.font" => "Font",
        "menu.titlefont" => "Title font",
        "menu.text" => "Text size",
        "menu.width" => "Menu width",
        "menu.pos.x" => "Position X",
        "menu.pos.y" => "Position Y",
        "menu.header" => "Header height",
        "menu.spacing" => "Row spacing",
        "menu.rows" => "Visible rows",
        "menu.border.width" => "Border width",
        "menu.border.speed" => "Border speed",
        "menu.particles.amount" => "Particle amount",
        "menu.particles.speed" => "Particle speed",
        "menu.hints" => "Hints",
        "menu.footer" => "Footer",
        "menu.theme.reset" => "Reset look",
        "menu.profile" => "Profile slot",
        "menu.profile.save" => "Save profile",
        "menu.profile.load" => "Load profile",
        "menu.profile.export" => "Export profile",
        "menu.profile.import" => "Import profile",
        "menu.profile.open" => "Open profiles folder",
        "menu.profile.status" => "Profile",
        "menu.config.file" => "Config file",
        "menu.config.export" => "Export config",
        "menu.config.import" => "Import selected config",
        "menu.config.refresh" => "Refresh config folder",
        "menu.config.open" => "Open config folder",
        "menu.config.reset" => "Reset all settings",
        "menu.config.status" => "Config",
        "menu.close" => "Close panel",
        "box.reset" => "Reset panel position",
        "fps" => "Frame rate",
        "frame" => "Frame time",
        "uptime" => "Uptime",
        "build" => "Menu version",
        "diag.memory" => "Process memory",
        "diag.features" => "Game features",
        "diag.folder" => "Settings folder",
        _ => "",
    };
    if !known.is_empty() {
        return known.to_owned();
    }
    let mut out = String::new();
    for word in name.split(['.', '-', '_']).filter(|w| !w.is_empty()) {
        if !out.is_empty() {
            out.push(' ');
        }
        let mut chars = word.chars();
        if let Some(first) = chars.next() {
            out.extend(first.to_uppercase());
            out.push_str(chars.as_str());
        }
    }
    out
}

/// One line about what the entry under the cursor does.
fn hint(entry: &Entry) -> &'static str {
    if let Some(line) = feature_hint(entry) {
        return line;
    }
    if let Some(line) = crate::more::hint(entry)
        .or_else(|| crate::kit::hint(entry))
        .or_else(|| crate::zombie::hint(entry))
        .or_else(|| crate::kit2::hint(entry))
        .or_else(|| crate::tricks::hint(entry))
        .or_else(|| crate::sticky::hint(entry))
        .or_else(|| crate::camprobe::hint(entry))
    {
        return line;
    }
    match entry {
        Entry::Action("extras.pop.relearn") => {
            "Forgets the head bone; shoot someone in the head, then press Pop heads"
        }
        Entry::Action("extras.dismember") => {
            "Pops the heads of everyone around you (Head pop), or the method chosen below"
        }
        Entry::Choice("extras.dismember.how") => {
            "Head pop: 40 shotgun rounds at once into each head. Shotgun blast: the same with your own shotgun. Unseen car: a hidden parked car dropped on the head. Force blow: a push, no collision. The rest: older tries"
        }
        Entry::Choice("extras.bulletpower") => {
            "Your guns hit people this many times harder (one shot counts as several)"
        }
        Entry::Action("extras.gangwar") => {
            "Your squad of 3 against 4 armed enemies (your saved model, or random people)"
        }
        Entry::Choice("extras.boom.type") => {
            "Which kind of blast every explosion here makes; try others for gore"
        }
        Entry::Choice("extras.boom.power") => "How strong every explosion here is",
        Entry::Toggle("extras.meteor") => "Explosions rain down around you (never within 10 m)",
        Entry::Toggle("extras.blackhole") => {
            "Up to 12 nearby cars swirl into a vortex in front of you"
        }
        Entry::Action("extras.airstrike") => "A carpet of explosions on your map marker",
        Entry::Toggle("extras.nitro") => "In a vehicle, hold N for a rocket boost",
        Entry::Choice("fun4.gravity") => {
            "How hard everything falls: the game's gravity, low, very low, or none"
        }
        Entry::Choice("fun4.rain") => "Makes it rain this hard (Game's gives the weather back)",
        Entry::Choice("fun4.wind") => "Makes the wind blow this hard (Game's gives it back)",
        Entry::Choice("world.winddir") => "Which way the wind blows; Spinning turns it all the way round every 20 s",
        Entry::Choice("world.sea") => "How rough the sea is, from glass calm to tsunami waves (Game's gives it back)",
        Entry::Choice("world.impacts") => "How big the dust and sparks are where bullets hit",
        Entry::Toggle("world.farlights") => "Turns off the lights of the far-away city, so the skyline goes dark at night",
        Entry::Choice("world.daylength") => "How long a game day takes, from real time (24 hours) to ten times faster",
        Entry::Toggle("supes.laser") => "Hold H and look at anyone, however far: their head pops and they catch fire",
        Entry::Toggle("supes.chain") => "Every head that pops sets off the nearest person within 5 m half a second later",
        Entry::Toggle("supes.slam") => "Land from a jump or a fall and everyone and every car around you is thrown; the higher, the bigger. No fall damage",
        Entry::Choice("skydive.height") => "How high above you the skydive starts",
        Entry::Action("skydive.go") => "Puts you the chosen height up, falling. No fall damage until just after you land",
        Entry::Action("skyjet.spawn") => "The sky jet (a Jet 2, or the plane you saved) hangs frozen and solid at the Skydive height above you, and you land on top of it. No fall damage until you are back on the ground",
        Entry::Action("skyjet.drop") => "Unfreezes the sky jet: it falls, with you on it if you stay",
        Entry::Action("skyjet.save") => "Stand in or next to a plane (the airport one) and press: it becomes the sky jet. Every vehicle and prop around goes in the log",
        Entry::Action("skyjet.reset") => "Forgets the saved plane: the sky jet is a Jet 2 again",
        Entry::Action("crusher.spawn") => "Two super cars with a driver in each park in front of you, ready to crush",
        Entry::Toggle("crusher.on") => "Shoot a person and the crusher cars slam into them from both sides. J does it to whoever you aim at",
        Entry::Toggle("freeze.time") => "Everyone and every vehicle within 120 m stops dead and the clock stops; you move freely. Off lets them go",
        Entry::Toggle("aimbot.on") => "Every shot you fire also lands on the head of the person nearest your crosshair (within the reach, in plain sight). Never your bodyguards",
        Entry::Action("vehicle.switchseat") => "Moves you to the next free seat of the vehicle you are in. Leave the wheel with a bodyguard aboard and they drive (or fly) you",
        Entry::Choice("aimbot.cone") => "How far from the crosshair the aimbot will pick someone",
        Entry::Toggle("esp.on") => "A box around every person nearby, through walls: red if they are fighting you, green on your side, white for everyone else",
        Entry::Choice("esp.range") => "How far away people get a box",
        Entry::Action("more.veh.engine.kill") => "Kills the engine of the vehicle you are in: planes glide down, helicopters lose power and spin. Fix vehicle brings it back",
        Entry::Toggle("skydive.nolimit") => "If the game stops you short of the height, you are flown the rest of the way up",
        Entry::Toggle("supes.carlauncher") => "Every shot you fire also fires the nearest empty car where you aim; it blows up on whatever it hits",
        Entry::Toggle("supes.cannon") => "Press U: the nearest person is fired where you aim, like a missile",
        Entry::Action("fun4.float") => "The people around you lose their gravity and drift up",
        Entry::Action("fun4.ground") => "Gives the floating people their gravity back",
        Entry::Choice("fun4.carpower") => "Engine power of the car you are in, held while chosen",
        Entry::Toggle("fun4.wheelie") => "The car you are in can pull wheelies",
        Entry::Action("fun4.tyres") => "Bursts every tyre on the cars around you",
        Entry::Action("fun4.touchboom") => "The cars around you blow up when anything hits them",
        Entry::Action("gauntlet.power") => "Blasts everyone within 40 m away from you",
        Entry::Action("gauntlet.space") => "Takes you to where your crosshair meets the ground, up to 150 m",
        Entry::Toggle("gauntlet.reality") => "Gravity nearly off; the people around you float up",
        Entry::Action("gauntlet.soul") => "Up to four people near you join you, armed, as bodyguards",
        Entry::Toggle("gauntlet.time") => "Everything slows to a third of its speed",
        Entry::Action("gauntlet.mind") => "Everyone within 60 m turns on each other",
        Entry::Action("gauntlet.snap") => "Half the people within 60 m fade to dust",
        Entry::Toggle("extras.headpop") => {
            "Press B: everyone within 10 feet of you, alive or dead, has their head popped. No aiming, no gun shown"
        }
        Entry::Toggle("extras.headpop.shots") => {
            "Any headshot of yours pops the head in one hit, dead bodies too"
        }
        Entry::Toggle("extras.physgun") => {
            "Look at anyone, alive or dead, and press E (or the middle mouse button) to grab them where you look; they follow your aim and stay alive. E drops, left click throws"
        }
        Entry::Action("extras.tp.objective") => {
            "To the mission's marker on the map; press again for the next marker if it picked the wrong one"
        }
        Entry::Action("fun.riot") => "The people around you fight each other",
        Entry::Action("fun.handsup") => "The people around you put their hands up for 15 s",
        Entry::Action("fun.fire") => "Sets the people around you on fire",
        Entry::Action("fun.drunk") => "Makes the people around you drunk",
        Entry::Action("fun.lightning") => {
            "Lightning and a blast on the nearest person (8 m away or more)"
        }
        Entry::Action("fun.carpet") => "Ten explosions in a line straight ahead of you",
        Entry::Action("fun.shockwave") => "Throws the cars around you away from you",
        Entry::Toggle("fun.floatcars") => {
            "Up to 12 nearby cars hang in the air until you switch it off"
        }
        Entry::Choice("fun.traffic") => "How many cars the game makes",
        Entry::Choice("fun.people") => "How many people the game makes",
        Entry::Submenu("People") => {
            "Spawn people and animals, and give orders to the people around you"
        }
        Entry::Submenu("Teleport") => "Waypoint, saved spots, steps, rewind, the other character",
        Entry::Submenu("Car Tricks") => "Cars that circle you, follow you, bounce, shake and more",
        Entry::Action("fun.attackme") => "The people around you attack you",
        Entry::Action("fun.come") => "The people around you walk over to you",
        Entry::Action("fun.jump") => "The people around you jump",
        Entry::Action("fun.cower") => "The people around you cower for 15 s",
        Entry::Action("fun.calm") => "The people around you stop what they are doing",
        Entry::Action("fun.freeze") => "The people around you cannot move",
        Entry::Action("fun.unfreeze") => "Lets everyone you froze move again",
        Entry::Action("fun.ghost") => "Makes the people around you see-through",
        Entry::Action("fun.solid") => "Makes the people around you look normal again",
        Entry::Toggle("fun.orbit") => "Up to 12 nearby cars fly in a circle around you",
        Entry::Toggle("fun.follow") => {
            "Up to 12 nearby cars slide after you (never closer than 10 m)"
        }
        Entry::Toggle("fun.bounce") => "Up to 12 nearby cars hop up and down",
        Entry::Toggle("fun.quake") => "Up to 12 nearby cars shake about",
        Entry::Action("fun.cars.go") => "Nearby cars shoot forward",
        Entry::Action("fun.cars.back") => "Nearby cars shoot backwards",
        Entry::Action("fun.cars.freeze") => "Nearby cars cannot move",
        Entry::Action("fun.cars.unfreeze") => "Lets every car you froze move again",
        Entry::Action("fun.cars.doors") => "Opens every door on nearby cars",
        Entry::Action("fun.cars.doorsoff") => "Breaks every door off nearby cars",
        Entry::Action("fun.cars.engines") => "Switches off the engines of nearby cars",
        Entry::Toggle("fun.fireworks") => "Explosions high in the sky around you",
        Entry::Toggle("fun.chaos") => "Something random happens every 12 s",
        Entry::Toggle("fun.fastday") => "A whole day goes by in about a minute and a half",
        Entry::Toggle("fun.storm") => "Lightning flashes all around you",
        Entry::Toggle("grenade.learn") => {
            "Switch on, throw one frag grenade: the menu learns its blast"
        }
        Entry::Toggle("fun.quickkeys") => {
            "Number pad: 1 lightning 2 carpet 3 nuke 4 shockwave 5 riot 6 launch 7/8 freeze 9 dismember 0 slow"
        }
        Entry::Action("fun.nuke") => "A huge blast 60 m ahead of you, spreading outwards",
        Entry::Toggle("fun.trail") => "Explosions follow behind you (never within 15 m)",
        Entry::Action("fun.stare") => "The people around you turn and look at you",
        Entry::Action("fun.outcars") => "The people around you get out of their cars",
        Entry::Toggle("fun.tornado") => "A tornado of up to 12 cars moves away ahead of you",
        Entry::Toggle("fun.nogravity") => "Up to 12 nearby cars drift away until you switch it off",
        Entry::Toggle("menu.move") => "Walk, look around and fly while this menu is open",
        Entry::Submenu("Missions") => "Records the game's scripts, to work out a mission skip",
        Entry::Toggle("script.log") => {
            "Writes down which scripts start and stop (off at every start)"
        }
        Entry::Action("script.mark.start") => "Press right after a mission begins",
        Entry::Action("script.mark.pass") => "Press right after a mission is passed",
        Entry::Action("script.mark.fail") => "Press right after a mission is failed",
        Entry::Submenu("Mayhem") => "Nuke, carpet bomb, lightning, meteors, chaos mode, quick keys",
        Entry::Submenu("Player") => {
            "God mode, fly, teleport, invisible, health, wanted level, fast run"
        }
        Entry::Submenu("Menu Settings") => {
            "This panel: look, overlay, profiles, config, diagnostics"
        }
        Entry::Submenu("Chaos") => {
            "Timed effects: 20-30 s of god mode, sprint, invisibility and more"
        }
        Entry::Choice("menu.rows") => "How many rows a page shows before it scrolls",
        Entry::Submenu("Settings") => "Theme, layout, text and colours of this panel",
        Entry::Submenu("Overlay") => "The FPS box, notifications and the panel's size",
        Entry::Submenu("Config") => "Pick, import, export, refresh, open and reset the config",
        Entry::Submenu("Profiles") => "Ten local slots for the whole look",
        Entry::Submenu("Diagnostics") => "Frame rate, memory, uptime and loaded features",
        Entry::Submenu("Appearance") => "Theme, header band, effects and backdrop opacity",
        Entry::Submenu("Theme") => "The palette; custom unlocks the colour pages",
        Entry::Submenu("Effects") => "Border, particles and the hint band",
        Entry::Submenu("Layout") => "Position, size and row spacing",
        Entry::Submenu("Position") => "Free placement and the snap rows",
        Entry::Submenu("Size") => "Panel width, opacity and header height",
        Entry::Submenu("Rows") => "Row spacing, hints and footer",
        Entry::Submenu("Text") => "Typeface and glyph size",
        Entry::Submenu("Colors") => "Selection, border, chrome and text colour pages",
        Entry::Submenu("Selection Colors") => "Highlighted rows and their gradient",
        Entry::Submenu("Border Colors") => "The animated edge palette",
        Entry::Submenu("Chrome Colors") => "Backdrop, strip, title and header band",
        Entry::Submenu("Text Colors") => "Labels, values, readouts, notes and footer",
        Entry::Submenu(_) => "Opens another page",
        Entry::Toggle("overlay.fps") => "A small frame-rate box drawn over the game",
        Entry::Toggle("overlay.frame") => "The frame time under the frame rate",
        Entry::Choice("overlay.corner") => "Which corner the FPS box sits in",
        Entry::Choice("overlay.size") => "How large the FPS box is drawn",
        Entry::Choice("overlay.toast.scale") => "How large a notification is drawn",
        Entry::Choice("overlay.toast.seconds") => "How long a notification stays on screen",
        Entry::Choice("render.scale") => "How large this panel is drawn",
        Entry::Toggle("render.stats") => "The numbers panel, the same as F3",
        Entry::Toggle("menu.banner") => "The coloured band with the title over the list",
        Entry::Toggle("menu.border") => "The animated frame around the panel",
        Entry::Toggle("menu.particles") => "The drifting specks over the header band",
        Entry::Toggle("menu.motion") => "Gliding selection, rows sliding in, light sweeps and switches",
        Entry::Toggle("menu.hints") => "The one-line description under the list",
        Entry::Toggle("menu.footer") => "The version and frame-rate line under the list",
        Entry::Choice("menu.theme") => {
            "A whole palette: vix (the default, purple dusk), sunset, vice, mono or custom"
        }
        Entry::Choice("menu.opacity") => "How solid the panel's backdrop is",
        Entry::Choice("menu.pos.x") => "Free keeps the dragged box; left, center or right snaps it",
        Entry::Choice("menu.pos.y") => "Free keeps the dragged box; top, middle or bottom snaps it",
        Entry::Choice("menu.header") => "How tall the header band is",
        Entry::Choice("menu.spacing") => "Air between two rows",
        Entry::Choice("menu.border.width") => "Thickness of the animated edge",
        Entry::Choice("menu.border.speed") => "How fast the border gradient travels",
        Entry::Choice("menu.particles.amount") => "How many particles drift over the header",
        Entry::Choice("menu.particles.speed") => "How fast the particles drift",
        Entry::Choice("menu.font") => "The typeface the panel draws with",
        Entry::Choice("menu.titlefont") => "The typeface of the big title in the header band",
        Entry::Choice("menu.text") => "Row height and font size",
        Entry::Choice("menu.width") => "How wide the panel is drawn",
        Entry::Choice(name) if name.starts_with("menu.color.") => {
            "Set Theme to custom for this colour to show"
        }
        Entry::Choice("menu.profile") => "Which profile file Save and Load use",
        Entry::Action("menu.profile.save") => "Writes every setting to the chosen slot",
        Entry::Action("menu.profile.load") => "Reads the chosen slot back into the panel",
        Entry::Action("menu.profile.export") => {
            "Copies the slot to profiles\\export.cfg and exports"
        }
        Entry::Action("menu.profile.import") => {
            "Loads profiles\\import.cfg or config\\imports\\profile.cfg"
        }
        Entry::Action("menu.profile.open") => "Opens the profile folder in Explorer",
        Entry::Choice("menu.config.file") => "Left/Right picks one of the .cfg files found",
        Entry::Action("menu.config.import") => "Applies the selected config and saves it",
        Entry::Action("menu.config.refresh") => "Rescans config and config\\imports",
        Entry::Action("menu.config.export") => "Writes config\\export.cfg and a dated copy",
        Entry::Action("menu.config.open") => "Opens the config folder in Explorer",
        Entry::Action("menu.config.reset") | Entry::Action("menu.theme.reset") => {
            "Puts every panel setting back to its default"
        }
        Entry::Action("box.reset") => "Puts the panel back near the top left corner",
        Entry::Action("menu.close") => "Closes this panel (F8, or LB+RB on a pad)",
        Entry::Readout("fps") => "Frames presented each second",
        Entry::Readout("frame") => "Milliseconds for the last frame",
        Entry::Readout("frame.size") => "The size of the picture the game presents",
        Entry::Readout("diag.memory") => "This process's memory: in RAM / committed",
        Entry::Readout("diag.features") => "Game features registered with the menu",
        Entry::Readout("diag.folder") => "Where settings and profiles are written",
        Entry::Readout("uptime") => "How long this run has lasted",
        Entry::Readout("build") => "This menu's version",
        Entry::Readout(name) if name.ends_with(".status") => "What the last action did",
        Entry::Note(_) => "",
        _ => "",
    }
}

/// The hint of a game feature's row (upstream's lines), if it is one.
fn feature_hint(entry: &Entry) -> Option<&'static str> {
    Some(match entry {
        Entry::Submenu("Self") => "God mode, no-clip, hover and hold",
        Entry::Submenu("Vehicles") => "Your vehicle, the cars around you, and spawning",
        Entry::Submenu("Spawners") => "Clone player, spawn nearby peds, cars and props",
        Entry::Submenu("Infinity Gauntlet") => "The six stones and the Snap",
        Entry::Submenu("Wardrobe") => "Outfits, strip clothes, model changer & ped spawner",
        Entry::Submenu("Weather") => "Weather type, time of day and the held clock",
        Entry::Submenu("Money") => "Cash on the player ped, with a read-back",
        Entry::Submenu("Weapons") => "Loadouts, ammunition and infinite clip",
        Entry::Submenu("World") => {
            "Weather, time, traffic, and everything that hurts: kills, explosions, fire"
        }
        Entry::Submenu("Emotes") => "Animations for the player",
        Entry::Choice("weapons.collection") => "Loadout the game hands over; left/right changes it",
        Entry::Action("weapons.give.collection") => {
            "Gives the selected loadout (replaces carried weapons)"
        }
        Entry::Action("weapons.give.set") => {
            "Clears your guns, then gives only the ones you kept (with ammo)"
        }
        Entry::Action("weapons.try.next") => {
            "Hands you the next gun the game knows and puts it in your hands"
        }
        Entry::Action("weapons.keep.this") => "Adds the gun you are trying to your set",
        Entry::Action("weapons.clear.set") => "Forgets every gun in your set",
        Entry::Action("weapons.give.full") => {
            "A shotgun, every pistol, an assault rifle, an SMG and every explosive, full ammo. No melee"
        }
        Entry::Toggle("weapons.infinite.clip") => "Holds infinite ammunition in the current clip",
        Entry::Action("weapons.refill") => "Refills ammunition for the weapon in hand",
        Entry::Action("weapons.fillclip") => "Fills the best carried weapon's clip to its maximum",
        Entry::Action("weapons.removeammo") => "Removes all carried ammunition",
        Entry::Readout("wardrobe.outfit") => "Current outfit preset from the live outfit table",
        Entry::Readout("wardrobe.worn") => "Number of removable clothing items currently worn",
        Entry::Toggle("wardrobe.strip") => {
            "Strips worn clothing items & props; OFF restores outfit"
        }
        Entry::Action("wardrobe.outfit.next") => {
            "Applies the next outfit preset for your current ped"
        }
        Entry::Action("wardrobe.outfit.prev") => {
            "Applies the previous outfit preset for your current ped"
        }
        Entry::Action("wardrobe.outfit.reset") => "Restores your ped's default outfit and clothing",
        Entry::Action("wardrobe.item.remove") => "Removes one worn clothing item at a time",
        Entry::Action("wardrobe.props.drop") => "Knocks off hats, glasses and headwear props",
        Entry::Action("wardrobe.clean") => "Clears blood, dirt and wetness from your ped",
        Entry::Action("wardrobe.scan") => "Scans the live outfit table and worn clothing slots",
        Entry::Choice("wardrobe.character") => {
            "Story character to become or spawn; left/right changes it"
        }
        Entry::Action("wardrobe.model.swap") => {
            "Changes your player model to the selected character"
        }
        Entry::Action("wardrobe.model.nearest") => {
            "Changes your player model to the nearest NPC ped"
        }
        Entry::Action("wardrobe.model.restore") => "Restores your original player model",
        Entry::Action("wardrobe.ped.spawn") => {
            "Spawns the selected story character in front of you"
        }
        Entry::Choice("weather.type") => "Weather type to request; left/right changes it",
        Entry::Action("weather.set") => "Requests the selected weather and reads it back",
        Entry::Action("weather.random") => "Lets the game pick the next weather",
        Entry::Action("weather.clear") => "Removes the scripted weather override",
        Entry::Toggle("weather.freeze") => "Holds the current weather in place",
        Entry::Choice("weather.time") => "Hour to set; left/right changes it",
        Entry::Action("weather.time.set") => "Sets the clock and reads the hour/minute back",
        Entry::Toggle("weather.time.hold") => "Sets the clock again once a second",
        Entry::Readout("weather.time.status") => "The clock the game reports after the last set",
        Entry::Choice("money.amount") => "Amount added, taken or set; left/right changes it",
        Entry::Action("money.add") => "Adds the chosen amount to the player's cash",
        Entry::Action("money.take") => "Takes the chosen amount from the player's cash",
        Entry::Action("money.set") => "Sets the player's cash to the chosen amount",
        Entry::Action("money.undo") => "Puts the cash back to what it was before the last change",
        Entry::Choice(name) if name.starts_with("vehicle.class.") => {
            "Model to spawn or summon; left and right change it"
        }
        Entry::Action(name) if name.starts_with("vehicle.summon.") => {
            "Finds a loaded copy of that model and brings it to you"
        }
        Entry::Action("vehicle.spawn") => "Spawns the selected model ahead of you",
        Entry::Toggle("vehicle.spawn.enter") => "Warps into the driver seat when a car spawns",
        Entry::Action("vehicle.spawn.copy") => "Spawns a copy of the nearest loaded vehicle",
        Entry::Readout("vehicle.nearest") => "The nearest vehicle, its class and distance",
        Entry::Readout("vehicle.picked") => "Selected model and whether it is ready",
        Entry::Action("spawner.guard") => {
            "A random named character, armed with a pistol, an assault rifle and a shotgun the moment they appear, that follows and fights for you"
        }
        Entry::Action("spawner.clone_player") => {
            "Spawns a ped with your player's model in front of you"
        }
        Entry::Action("spawner.copy_ped") => "Spawns a copy of the nearest NPC ped in front of you",
        Entry::Action("spawner.copy_vehicle") => "Spawns a fresh copy of the nearest vehicle",
        Entry::Action("spawner.copy_object") => {
            "Creates a prop of the nearest prop's model in front of you"
        }
        Entry::Choice("spawner.prop_choice") => {
            "Which of the nearby prop models to create (1 = nearest)"
        }
        Entry::Action("spawner.spawn_prop") => "Creates the chosen prop model",
        Entry::Action("spawner.list_props") => "Shows the model keys of the nearby props",
        Entry::Action("spawner.delete_props") => "Removes the props this menu created",
        Entry::Action("vehicle.bring") => "Brings the nearest vehicle to your feet (also F4)",
        Entry::Action("vehicle.repair") => "Repairs and cleans the nearest vehicle",
        Entry::Action("vehicle.enter") => "Puts you in the nearest vehicle's driver seat",
        Entry::Action("vehicle.refresh") => "Looks again for the nearest vehicle right now",
        Entry::Action("extras.explode.peds") => {
            "An explosion on each person within Radius (up to 16; none within 6 m of you)"
        }
        Entry::Toggle("player.hold") => "Pins you where you stand until switched off",
        Entry::Toggle("player.fly") => {
            "Fly with WASD, Space/Shift up and down; no collision (also F6)"
        }
        Entry::Choice("player.noclip.speed") => "Metres per second while flying",
        Entry::Toggle("player.god") => "Keeps your health full (also F5)",
        Entry::Readout(name) if name.ends_with(".status") && !name.starts_with("menu.") => {
            "What the last action on this page did"
        }
        other => return crate::extras::describe(other),
    })
}

/// `text` cut to `max` characters with a trailing mark.
fn fit(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max.saturating_sub(2)).collect();
    out.push_str("..");
    out
}

// ---------------------------------------------------------------------------
// The pages

/// The named colours the colour pages offer.
const COLORS: &[&str] = &[
    "pink", "magenta", "orange", "gold", "lime", "cyan", "blue", "purple", "red", "white", "ink",
];

/// Every choice: its options and its default.
const CHOICES: &[(&str, &[&str], &str)] = &[
    (
        "render.scale",
        &["0.5x", "0.75x", "1x", "1.25x", "1.5x", "2x"],
        "1x",
    ),
    (
        "overlay.corner",
        &["top left", "top right", "bottom left", "bottom right"],
        "top right",
    ),
    (
        "overlay.size",
        &["small", "normal", "large", "extra large"],
        "normal",
    ),
    (
        "overlay.toast.scale",
        &["small", "medium", "large"],
        "medium",
    ),
    (
        "overlay.toast.seconds",
        &["0.5", "1", "1.5", "2", "3"],
        "1.5",
    ),
    (
        "menu.theme",
        &["neon", "vix", "sunset", "vice", "mono", "custom"],
        "neon",
    ),
    ("menu.opacity", &["solid", "glass", "clear"], "solid"),
    ("menu.pos.x", &["free", "left", "center", "right"], "free"),
    ("menu.pos.y", &["free", "top", "middle", "bottom"], "free"),
    (
        "menu.header",
        &["small", "normal", "large", "tall"],
        "normal",
    ),
    ("menu.spacing", &["compact", "normal", "airy"], "normal"),
    ("menu.border.width", &["thin", "normal", "thick"], "normal"),
    ("menu.border.speed", &["slow", "normal", "fast"], "normal"),
    (
        "menu.particles.amount",
        &["low", "normal", "high"],
        "normal",
    ),
    (
        "menu.particles.speed",
        &["slow", "normal", "fast"],
        "normal",
    ),
    ("menu.color.sel.a", COLORS, "orange"),
    ("menu.color.sel.b", COLORS, "gold"),
    ("menu.color.edge.a", COLORS, "pink"),
    ("menu.color.edge.b", COLORS, "orange"),
    ("menu.color.ink", COLORS, "ink"),
    ("menu.color.text", COLORS, "white"),
    ("menu.color.strip", COLORS, "ink"),
    ("menu.color.title", COLORS, "white"),
    ("menu.color.header", COLORS, "orange"),
    ("menu.color.selected", COLORS, "ink"),
    ("menu.color.value", COLORS, "gold"),
    ("menu.color.readout", COLORS, "cyan"),
    ("menu.color.note", COLORS, "white"),
    ("menu.color.footer", COLORS, "gold"),
    (
        "menu.font",
        &[
            "bahnschrift",
            "condensed",
            "segoe",
            "franklin",
            "corbel",
            "candara",
            "tahoma",
            "verdana",
            "georgia",
            "consolas",
            "cascadia",
            "trebuchet",
        ],
        "bahnschrift",
    ),
    (
        "menu.titlefont",
        &["black", "impact", "condensed", "franklin", "arial black", "same as rows"],
        "black",
    ),
    (
        "menu.text",
        &["small", "normal", "large", "extra large"],
        "normal",
    ),
    (
        "menu.width",
        &["narrow", "normal", "wide", "extra wide"],
        "normal",
    ),
    ("menu.rows", &["8", "10", "12", "16", "all"], "10"),
    (
        "menu.profile",
        &["1", "2", "3", "4", "5", "6", "7", "8", "9", "10"],
        "1",
    ),
];

/// The defaults "Reset" puts back (every choice but the profile slot).
const DEFAULT_CHOICES: [(&str, &str); 34] = {
    let mut out = [("", ""); 34];
    let mut i = 0;
    while i < 34 {
        out[i] = (CHOICES[i].0, CHOICES[i].2);
        i += 1;
    }
    out
};

/// Every switch and its default. The FPS box is off: Broadside already has
/// its own frame-rate line, and the menu should cost nothing while closed.
const DEFAULT_TOGGLES: [(&str, bool); 11] = [
    ("menu.move", true),
    ("overlay.fps", false),
    ("overlay.frame", true),
    ("menu.banner", true),
    ("menu.border", false),
    ("menu.particles", false),
    // Set once the VIX-PC look has been applied over older saved settings.
    ("menu.styled", false),
    // Set once the neon look (2026-12-10) has been applied over older saved settings.
    ("menu.styled.neon", false),
    ("menu.motion", true),
    ("menu.hints", true),
    ("menu.footer", true),
];

/// Builds the menu's own pages, then each registered feature's. Call once
/// before the first frame that draws the panel; later calls do nothing.
pub fn install_default() {
    let features = crate::features::all();
    let mut menu = global();
    if !menu.pages.is_empty() {
        return;
    }
    // The root, most used first: the player, cars and guns, then the world and the
    // rest; the panel's own pages are one row down in Menu Settings.
    menu.add_page(
        Page::new("Home")
            .with(Entry::Submenu("Player"))
            .with(Entry::Submenu("Vehicles"))
            .with(Entry::Submenu("Weapons"))
            .with(Entry::Submenu("Mayhem"))
            .with(Entry::Submenu("People"))
            .with(Entry::Submenu("Car Tricks"))
            .with(Entry::Submenu("World"))
            .with(Entry::Submenu("Missions"))
            .with(Entry::Submenu("Wardrobe"))
            .with(Entry::Submenu("Spawners"))
            .with(Entry::Submenu("Emotes"))
            .with(Entry::Submenu("Money"))
            .with(Entry::Submenu("Menu Settings"))
            .with(Entry::Action("menu.close")),
    );
    menu.add_page(
        Page::new("Menu Settings")
            .with(Entry::Toggle("menu.move"))
            .with(Entry::Submenu("Settings"))
            .with(Entry::Submenu("Overlay"))
            .with(Entry::Submenu("Profiles"))
            .with(Entry::Submenu("Config"))
            .with(Entry::Submenu("Diagnostics")),
    );
    menu.add_page(
        Page::new("Settings")
            .with(Entry::Submenu("Appearance"))
            .with(Entry::Submenu("Layout"))
            .with(Entry::Submenu("Text"))
            .with(Entry::Submenu("Colors"))
            .with(Entry::Action("menu.theme.reset"))
            .with(Entry::Readout("menu.config.status")),
    );
    menu.add_page(
        Page::new("Appearance")
            .with(Entry::Submenu("Theme"))
            .with(Entry::Submenu("Effects"))
            .with(Entry::Choice("menu.opacity")),
    );
    menu.add_page(
        Page::new("Theme")
            .with(Entry::Choice("menu.theme"))
            .with(Entry::Note(
                "set Theme to custom, then open Colors for every palette row",
            )),
    );
    menu.add_page(
        Page::new("Effects")
            .with(Entry::Toggle("menu.motion"))
            .with(Entry::Toggle("menu.banner"))
            .with(Entry::Toggle("menu.border"))
            .with(Entry::Choice("menu.border.width"))
            .with(Entry::Choice("menu.border.speed"))
            .with(Entry::Toggle("menu.particles"))
            .with(Entry::Choice("menu.particles.amount"))
            .with(Entry::Choice("menu.particles.speed"))
            .with(Entry::Note(
                "the border and particles redraw the panel a few times a second",
            )),
    );
    menu.add_page(
        Page::new("Layout")
            .with(Entry::Submenu("Position"))
            .with(Entry::Submenu("Size"))
            .with(Entry::Submenu("Rows")),
    );
    menu.add_page(
        Page::new("Position")
            .with(Entry::Choice("menu.pos.x"))
            .with(Entry::Choice("menu.pos.y"))
            .with(Entry::Action("box.reset"))
            .with(Entry::Note(
                "drag the panel with the mouse to place it freely",
            )),
    );
    menu.add_page(
        Page::new("Size")
            .with(Entry::Choice("render.scale"))
            .with(Entry::Choice("menu.width"))
            .with(Entry::Choice("menu.header")),
    );
    menu.add_page(
        Page::new("Rows")
            .with(Entry::Choice("menu.rows"))
            .with(Entry::Choice("menu.spacing"))
            .with(Entry::Toggle("menu.hints"))
            .with(Entry::Toggle("menu.footer")),
    );
    menu.add_page(
        Page::new("Text")
            .with(Entry::Choice("menu.font"))
            .with(Entry::Choice("menu.titlefont"))
            .with(Entry::Choice("menu.text")),
    );
    menu.add_page(
        Page::new("Colors")
            .with(Entry::Submenu("Selection Colors"))
            .with(Entry::Submenu("Border Colors"))
            .with(Entry::Submenu("Chrome Colors"))
            .with(Entry::Submenu("Text Colors"))
            .with(Entry::Note("set Theme to custom for these colours")),
    );
    menu.add_page(
        Page::new("Selection Colors")
            .with(Entry::Choice("menu.color.sel.a"))
            .with(Entry::Choice("menu.color.sel.b"))
            .with(Entry::Choice("menu.color.selected")),
    );
    menu.add_page(
        Page::new("Border Colors")
            .with(Entry::Choice("menu.color.edge.a"))
            .with(Entry::Choice("menu.color.edge.b")),
    );
    menu.add_page(
        Page::new("Chrome Colors")
            .with(Entry::Choice("menu.color.ink"))
            .with(Entry::Choice("menu.color.strip"))
            .with(Entry::Choice("menu.color.title"))
            .with(Entry::Choice("menu.color.header")),
    );
    menu.add_page(
        Page::new("Text Colors")
            .with(Entry::Choice("menu.color.text"))
            .with(Entry::Choice("menu.color.value"))
            .with(Entry::Choice("menu.color.readout"))
            .with(Entry::Choice("menu.color.note"))
            .with(Entry::Choice("menu.color.footer")),
    );
    menu.add_page(
        Page::new("Overlay")
            .with(Entry::Toggle("overlay.fps"))
            .with(Entry::Toggle("overlay.frame"))
            .with(Entry::Choice("overlay.size"))
            .with(Entry::Choice("overlay.corner"))
            .with(Entry::Choice("overlay.toast.scale"))
            .with(Entry::Choice("overlay.toast.seconds"))
            .with(Entry::Choice("render.scale"))
            .with(Entry::Note(
                "menu scale resizes this panel; the rest is the FPS box and notifications",
            )),
    );
    menu.add_page(
        Page::new("Config")
            .with(Entry::Choice("menu.config.file"))
            .with(Entry::Action("menu.config.import"))
            .with(Entry::Action("menu.config.refresh"))
            .with(Entry::Action("menu.config.export"))
            .with(Entry::Action("menu.config.open"))
            .with(Entry::Action("menu.config.reset"))
            .with(Entry::Readout("menu.config.status"))
            .with(Entry::Note(
                "drop .cfg files in config or config\\imports, Refresh, then Left/Right and Import",
            )),
    );
    menu.add_page(
        Page::new("Profiles")
            .with(Entry::Choice("menu.profile"))
            .with(Entry::Action("menu.profile.save"))
            .with(Entry::Action("menu.profile.load"))
            .with(Entry::Action("menu.profile.export"))
            .with(Entry::Action("menu.profile.import"))
            .with(Entry::Action("menu.profile.open"))
            .with(Entry::Readout("menu.profile.status")),
    );
    menu.add_page(
        Page::new("Diagnostics")
            .with(Entry::Readout("fps"))
            .with(Entry::Readout("frame"))
            .with(Entry::Readout("frame.size"))
            .with(Entry::Readout("diag.memory"))
            .with(Entry::Readout("uptime"))
            .with(Entry::Readout("diag.features"))
            .with(Entry::Readout("diag.folder"))
            .with(Entry::Readout("build"))
            .with(Entry::Toggle("render.stats")),
    );
    // The game's own pages (upstream's), for game version 1.0.2.1.
    menu.add_page(
        Page::new("Self")
            .with(Entry::Toggle("player.hold"))
            .with(Entry::Toggle("player.fly"))
            .with(Entry::Choice("player.noclip.speed"))
            .with(Entry::Toggle("player.god"))
            .with(Entry::Note(
                "F5 god mode, F6 no-clip (WASD, Space/Shift), F12 to the waypoint, F4 brings a car",
            )),
    );
    crate::vehicles::install(&mut menu);
    crate::wardrobe::install(&mut menu);
    crate::weapons::install(&mut menu);
    crate::weather::install(&mut menu);
    crate::money::install(&mut menu);
    crate::extras::install(&mut menu);
    crate::emotes::install(&mut menu);
    // Broadside's grouping. A row is addressed by name, so the Player page shows the same
    // switches the feature modules put on their own pages (Self, World's extras).
    menu.add_page(
        Page::new("Player")
            .with(Entry::Toggle("player.god"))
            .with(Entry::Toggle("player.fly"))
            .with(Entry::Choice("player.noclip.speed"))
            .with(Entry::Action("extras.chaos.teleport"))
            .with(Entry::Action("extras.tp.forward"))
            .with(Entry::Action("extras.tp.objective"))
            .with(Entry::Toggle("extras.physgun"))
            .with(Entry::Action("extras.launch.me"))
            .with(Entry::Toggle("extras.invisible"))
            .with(Entry::Action("extras.heal"))
            .with(Entry::Toggle("extras.autoheal"))
            .with(Entry::Action("extras.wanted.clear"))
            .with(Entry::Action("extras.wanted.profile"))
            .with(Entry::Toggle("extras.wanted.never"))
            .with(Entry::Toggle("extras.fastrun"))
            .with(Entry::Choice("extras.moverate"))
            .with(Entry::Readout("extras.status"))
            .with(Entry::Note(
                "keys: F5 god mode, F6 fly, F12 waypoint, F4 brings a car",
            )),
    );
    promote(
        &mut menu,
        "Vehicles",
        &[
            Entry::Action("vehicle.bring"),
            Entry::Action("vehicle.enter"),
            Entry::Action("vehicle.passenger"),
            Entry::Action("vehicle.repair"),
            Entry::Action("extras.vehicle.flip"),
            Entry::Action("extras.vehicle.boost"),
            Entry::Toggle("extras.vehicle.invincible"),
            Entry::Toggle("extras.vehicle.tyres"),
        ],
    );
    promote(
        &mut menu,
        "Weapons",
        &[
            Entry::Action("weapons.give.full"),
            Entry::Toggle("weapons.infinite.clip"),
            Entry::Action("weapons.refill"),
            Entry::Action("weapons.fillclip"),
            Entry::Choice("weapons.collection"),
            Entry::Action("weapons.give.collection"),
        ],
    );
    // Mayhem: everything that acts on the people and cars around the player, the radius
    // first; the timed Chaos effects (upstream's, never linked) inside it.
    menu.add_page(
        Page::new("Missions")
            .with(Entry::Toggle("script.log"))
            .with(Entry::Action("script.mark.start"))
            .with(Entry::Action("script.mark.pass"))
            .with(Entry::Action("script.mark.fail"))
            .with(Entry::Readout("script.status")),
    );
    menu.add_page(
        Page::new("Mayhem")
            .with(Entry::Toggle("fun.quickkeys"))
            .with(Entry::Toggle("fun.chaos"))
            .with(Entry::Action("fun.nuke"))
            .with(Entry::Action("fun.carpet"))
            .with(Entry::Action("fun.lightning"))
            .with(Entry::Action("extras.airstrike"))
            .with(Entry::Toggle("extras.meteor"))
            .with(Entry::Toggle("fun.fireworks"))
            .with(Entry::Toggle("fun.trail"))
            .with(Entry::Action("extras.gangwar"))
            .with(Entry::Action("extras.explode.ahead"))
            .with(Entry::Action("extras.ring"))
            .with(Entry::Choice("extras.radius"))
            .with(Entry::Choice("extras.boom.type"))
            .with(Entry::Choice("extras.boom.power"))
            .with(Entry::Submenu("Chaos"))
            .with(Entry::Readout("extras.status")),
    );
    menu.add_page(
        Page::new("People")
            .with(Entry::Choice("extras.radius"))
            .with(Entry::Toggle("grenade.learn"))
            .with(Entry::Readout("grenade.status"))
            .with(Entry::Action("fun.riot"))
            .with(Entry::Action("fun.attackme"))
            .with(Entry::Action("fun.come"))
            .with(Entry::Action("extras.peds.bring"))
            .with(Entry::Action("fun.freeze"))
            .with(Entry::Action("fun.unfreeze"))
            .with(Entry::Action("fun.handsup"))
            .with(Entry::Action("fun.cower"))
            .with(Entry::Action("fun.jump"))
            .with(Entry::Action("fun.stare"))
            .with(Entry::Action("fun.outcars"))
            .with(Entry::Action("fun.drunk"))
            .with(Entry::Action("fun.fire"))
            .with(Entry::Action("extras.peds.kill"))
            .with(Entry::Action("extras.explode.peds"))
            .with(Entry::Action("fun.ghost"))
            .with(Entry::Action("fun.solid"))
            .with(Entry::Action("extras.peds.hide"))
            .with(Entry::Action("extras.peds.show"))
            .with(Entry::Action("fun.calm"))
            .with(Entry::Readout("extras.status")),
    );
    menu.add_page(
        Page::new("Car Tricks")
            .with(Entry::Toggle("fun.orbit"))
            .with(Entry::Toggle("fun.follow"))
            .with(Entry::Toggle("fun.tornado"))
            .with(Entry::Toggle("extras.blackhole"))
            .with(Entry::Toggle("fun.floatcars"))
            .with(Entry::Toggle("fun.nogravity"))
            .with(Entry::Toggle("fun.bounce"))
            .with(Entry::Toggle("fun.quake"))
            .with(Entry::Choice("extras.radius"))
            .with(Entry::Action("extras.cars.launch"))
            .with(Entry::Action("extras.cars.rain"))
            .with(Entry::Action("extras.cars.explode"))
            .with(Entry::Action("fun.cars.go"))
            .with(Entry::Action("fun.cars.back"))
            .with(Entry::Action("fun.cars.freeze"))
            .with(Entry::Action("fun.cars.unfreeze"))
            .with(Entry::Action("fun.cars.doors"))
            .with(Entry::Action("fun.cars.doorsoff"))
            .with(Entry::Action("fun.cars.engines"))
            .with(Entry::Readout("extras.status")),
    );
    // World keeps weather, time and game speed; clear area and sweep are off (they crashed).
    for page in menu.pages.iter_mut() {
        if page.name == "World" {
            page.entries.retain(|e| {
                !matches!(
                    e,
                    Entry::Action(
                        "extras.area.clear"
                            | "extras.explode.ahead"
                            | "extras.pop.heads"
                            | "extras.peds.kill"
                            | "extras.cars.launch"
                            | "extras.cars.explode"
                            | "extras.launch.me"
                            | "extras.explode.peds"
                    ) | Entry::Choice("extras.radius")
                )
            });
        }
        if page.name == "Chaos" {
            page.entries
                .retain(|e| *e != Entry::Action("extras.chaos.sweep"));
        }
    }
    crate::fun::install(&mut menu);
    crate::fun2::install(&mut menu);
    crate::gadgets::install(&mut menu);
    promote(&mut menu, "World", &[Entry::Submenu("Weather")]);
    // Two more on the Vehicles page, after Repair.
    if let Some(page) = menu.pages.iter_mut().find(|p| p.name == "Vehicles") {
        let at = page
            .entries
            .iter()
            .position(|e| *e == Entry::Action("vehicle.repair"))
            .map_or(page.entries.len(), |i| i + 1);
        page.entries.insert(at, Entry::Action("extras.car.hop"));
        page.entries.insert(0, Entry::Toggle("extras.nitro"));
        page.entries
            .insert(at, Entry::Action("extras.cars.repairall"));
    }
    // Save any person or animal near you (an alligator in the swamp), spawn it anywhere.
    if let Some(page) = menu.pages.iter_mut().find(|p| p.name == "Spawners") {
        page.entries.insert(0, Entry::Readout("extras.model.saved"));
        let at = page
            .entries
            .iter()
            .position(|e| *e == Entry::Action("spawner.guard"))
            .map_or(0, |i| i + 1);
        page.entries.insert(at, Entry::Action("spawner.squad"));
        page.entries.insert(0, Entry::Action("extras.model.spawn"));
        page.entries.insert(0, Entry::Action("extras.model.save"));
    }
    menu.set_options("player.noclip.speed", &["2", "5", "10", "20", "35", "50"]);
    menu.set_choice("player.noclip.speed", "10");
    for name in [
        "player.hold",
        "player.fly",
        "player.god",
        "vehicle.spawn.enter",
    ] {
        menu.set_toggle(name, false);
    }
    for (name, options, default) in CHOICES {
        menu.set_options(name, options);
        menu.set_choice(name, default);
    }
    for (name, on) in DEFAULT_TOGGLES {
        menu.set_toggle(name, on);
    }
    menu.set_toggle("render.stats", false);
    for feature in &features {
        install_feature(&mut menu, *feature);
    }
    ensure_dirs();
    menu.load();
    // Saved settings from before the VIX-PC look keep the old gradients and sparkles:
    // switch them to the clean look once; later choices are kept.
    if !menu.toggle("menu.styled") {
        menu.set_choice("menu.theme", "vix");
        menu.set_choice("menu.opacity", "solid");
        menu.set_toggle("menu.border", false);
        menu.set_toggle("menu.particles", false);
        menu.set_toggle("menu.styled", true);
    }
    // The neon look and its motion, once, over any older saved look.
    if !menu.toggle("menu.styled.neon") {
        menu.set_choice("menu.theme", "neon");
        menu.set_toggle("menu.banner", true);
        menu.set_toggle("menu.motion", true);
        menu.set_toggle("menu.styled.neon", true);
    }
    crate::more::install(&mut menu);
    crate::kit::install(&mut menu);
    crate::zombie::install(&mut menu);
    crate::kit2::install(&mut menu);
    crate::tricks::install(&mut menu);
    crate::sticky::install(&mut menu);
    crate::arrange::arrange(&mut menu);
    crate::camprobe::install(&mut menu);
    for name in START_OFF {
        menu.set_toggle(name, false);
    }
    menu.refresh_config_files();
    menu.set_readout("menu.profile.status", "no profile loaded");
    menu.set_readout("build", format!("v{VERSION}"));
    menu.set_readout("diag.folder", root_dir().display().to_string());
    menu.set_readout("diag.features", features_line(&features));
    menu.dirty = false;
    drop(menu);
    crate::player::load_saved_address();
}

/// Switches that act on the player at once and are not carried over from the last run:
/// a saved Fly switched no-clip on while the world was still loading.
const START_OFF: [&str; 33] = [
    "kit2.slowmo",
    "kit2.fall",
    "zombie.mode",
    "zombie.self",
    "camprobe.on",
    "tricks.superjump",
    "tricks.feather",
    "tricks.cruise",
    "tricks.stuntslowmo",
    "more.freeze",
    "more.nogravity",
    "more.autowalk",
    "more.traffic.hold",
    "more.flee",
    "more.handbrake",
    "fun.trail",
    "fun.tornado",
    "fun.nogravity",
    "grenade.learn",
    "player.fly",
    "player.god",
    "extras.meteor",
    "extras.blackhole",
    "fun.floatcars",
    "fun.orbit",
    "fun.follow",
    "fun.bounce",
    "fun.quake",
    "fun.fireworks",
    "fun.chaos",
    "fun.fastday",
    "fun.storm",
    "script.log",
];

/// Moves `first` (those the page has, in that order) to the top of page `name`,
/// the rest keeping their order beneath.
fn promote(menu: &mut Menu, name: &str, first: &[Entry]) {
    let Some(page) = menu.pages.iter_mut().find(|p| p.name == name) else {
        return;
    };
    let mut top: Vec<Entry> = first
        .iter()
        .filter(|e| page.entries.contains(e))
        .copied()
        .collect();
    let rest = page.entries.iter().filter(|e| !first.contains(e)).copied();
    top.extend(rest);
    page.entries = top;
}

fn features_line(features: &[&'static dyn crate::Feature]) -> String {
    if features.is_empty() {
        "none".to_owned()
    } else {
        features
            .iter()
            .map(|f| f.name())
            .collect::<Vec<_>>()
            .join(", ")
    }
}

fn install_feature(menu: &mut Menu, feature: &'static dyn crate::Feature) {
    let name = feature.name();
    if menu.pages.iter().any(|p| p.name == name) {
        return;
    }
    feature.install(menu);
    if !menu.pages.iter().any(|p| p.name == name) {
        tracing::warn!(
            feature = name,
            "mod menu feature added no page of its own name"
        );
        return;
    }
    menu.add_root(Entry::Submenu(name));
    tracing::info!(feature = name, "mod menu feature installed");
}

/// A feature registered after the menu was built: its page goes in now, and
/// its saved switches are read back.
pub(crate) fn install_late(feature: &'static dyn crate::Feature) {
    let mut menu = global();
    if menu.pages.is_empty() {
        return;
    }
    install_feature(&mut menu, feature);
    let dirty = menu.dirty;
    let kept: Vec<(&'static str, bool)> = START_OFF.iter().map(|n| (*n, menu.toggle(n))).collect();
    menu.load();
    for (name, on) in kept {
        menu.set_toggle(name, on);
    }
    menu.dirty = dirty;
    let line = features_line(&crate::features::all());
    menu.set_readout("diag.features", line);
}

// ---------------------------------------------------------------------------
// The shared menu, for code that does not hold it

/// Saves the settings if anything changed; safe to call every frame.
pub fn autosave() {
    global().autosave();
}

/// How long this process has been running, as minutes and seconds.
pub fn uptime() -> String {
    static START: OnceLock<Instant> = OnceLock::new();
    let seconds = START.get_or_init(Instant::now).elapsed().as_secs();
    format!(
        "{}:{:02}:{:02}",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    )
}

/// The panel, line by line, with the game features' own status under it.
pub fn lines() -> Vec<Line> {
    let mut out = global().lines();
    if let Some(status) = crate::pedpool::status() {
        out.push(Line::left(status, Kind::Note));
    }
    out
}

/// Whether the panel is being shown.
pub fn visible() -> bool {
    global().open
}

/// Shows or hides the panel.
pub fn set_visible(open: bool) {
    global().open = open;
}

/// The toggle `name`.
pub fn toggle(name: &str) -> bool {
    global().toggle(name)
}

/// Sets the toggle `name` from code.
pub fn set_toggle(name: &'static str, value: bool) {
    global().set_toggle(name, value);
}

/// The option `name` is set to.
pub fn choice(name: &str) -> Option<&'static str> {
    global().choice(name)
}

/// The readout `name`.
pub fn readout(name: &str) -> String {
    global().readout(name).to_owned()
}

/// Sets the readout `name`.
pub fn set_readout(name: &'static str, value: impl Into<String>) {
    global().set_readout(name, value);
}

/// Takes a pending action, so it runs exactly once.
pub fn take_action(name: &str) -> bool {
    global().take_action(name)
}

/// Shows a short message at the top of the screen.
pub fn notify(text: impl Into<String>) {
    global().notify(text);
}

/// The message to draw now, if one is showing.
pub fn toast() -> Option<String> {
    global().toast()
}

/// A click on the item at `index`.
pub fn click(index: usize) -> bool {
    global().click(index)
}

/// Puts the cursor on the item at `index`, if it can take it.
pub fn point_at(index: usize) -> bool {
    global().point_at(index)
}

/// Offers one key to the shared menu.
pub fn key(key: Key) -> bool {
    global().key(key)
}

/// The typeface the panel draws with.
pub fn font_face() -> &'static str {
    match choice("menu.font") {
        Some("segoe") => "Segoe UI Semibold",
        Some("condensed") => "Bahnschrift SemiBold SemiConden",
        Some("franklin") => "Franklin Gothic Medium",
        Some("corbel") => "Corbel",
        Some("candara") => "Candara",
        Some("cascadia") => "Cascadia Mono",
        Some("tahoma") => "Tahoma",
        Some("verdana") => "Verdana",
        Some("georgia") => "Georgia",
        Some("consolas") => "Consolas",
        Some("trebuchet") => "Trebuchet MS",
        _ => "Bahnschrift SemiBold",
    }
}

/// The title's typeface and weight (the big name in the header band).
pub fn title_font() -> (&'static str, i32) {
    match choice("menu.titlefont") {
        Some("impact") => ("Impact", 400),
        Some("condensed") => ("Bahnschrift Bold SemiCondensed", 700),
        Some("franklin") => ("Franklin Gothic Medium", 400),
        Some("arial black") => ("Arial Black", 900),
        Some("same as rows") => (font_face(), 700),
        _ => ("Segoe UI Black", 900),
    }
}

/// Row-height multiplier from Text size.
pub fn text_scale() -> f32 {
    match choice("menu.text") {
        Some("small") => 0.85,
        Some("large") => 1.15,
        Some("extra large") => 1.3,
        _ => 1.0,
    }
}

/// Panel-width multiplier from Menu width.
pub fn width_factor() -> f32 {
    match choice("menu.width") {
        Some("narrow") => 0.85,
        Some("wide") => 1.15,
        Some("extra wide") => 1.3,
        _ => 1.0,
    }
}

/// Header-band multiplier from Header height.
pub fn header_factor() -> f32 {
    match choice("menu.header") {
        Some("small") => 0.7,
        Some("large") => 1.25,
        Some("tall") => 1.5,
        _ => 1.0,
    }
}

/// Row-spacing multiplier.
pub fn spacing_factor() -> f32 {
    match choice("menu.spacing") {
        Some("compact") => 0.85,
        Some("airy") => 1.2,
        _ => 1.0,
    }
}

/// Animated border thickness in pixels.
pub fn border_width() -> i32 {
    match choice("menu.border.width") {
        Some("thin") => 1,
        Some("thick") => 4,
        _ => 2,
    }
}

/// How fast the border gradient travels.
pub fn border_speed() -> f32 {
    match choice("menu.border.speed") {
        Some("slow") => 0.05,
        Some("fast") => 0.25,
        _ => 0.12,
    }
}

/// How many particles drift over the header band.
pub fn particle_amount() -> u32 {
    match choice("menu.particles.amount") {
        Some("low") => 14,
        Some("high") => 64,
        _ => 34,
    }
}

/// Particle drift speed.
pub fn particle_speed() -> f32 {
    match choice("menu.particles.speed") {
        Some("slow") => 0.2,
        Some("fast") => 0.8,
        _ => 0.4,
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn rapid_presses_of_a_game_action_go_through_once() {
        let mut m = Menu::new();
        let t0 = Instant::now();
        assert!(m.may_fire("a.go", t0));
        // Still waiting to be picked up: dropped.
        m.actions.insert("a.go", true);
        assert!(!m.may_fire("a.go", t0 + Duration::from_secs(5)));
        m.actions.clear();
        // Too soon after itself, or after any other action: dropped.
        assert!(!m.may_fire("a.go", t0 + Duration::from_millis(300)));
        assert!(!m.may_fire("b.go", t0 + Duration::from_millis(100)));
        // Later presses go through.
        assert!(m.may_fire("b.go", t0 + Duration::from_millis(200)));
        assert!(m.may_fire("a.go", t0 + Duration::from_millis(700)));
    }
    use super::*;

    fn menu() -> Menu {
        let mut menu = Menu::new();
        menu.add_page(
            Page::new("Home")
                .with(Entry::Submenu("Sub"))
                .with(Entry::Toggle("a"))
                .with(Entry::Note("note"))
                .with(Entry::Choice("c"))
                .with(Entry::Action("menu.close")),
        );
        menu.add_page(Page::new("Sub").with(Entry::Action("go")));
        menu.set_options("c", &["x", "y", "z"]);
        menu.set_toggle("a", false);
        menu.dirty = false;
        menu.open = true;
        menu
    }

    #[test]
    fn f8_opens_and_esc_closes_at_the_root() {
        let mut m = menu();
        m.open = false;
        assert!(!m.key(Key::Down), "closed: arrows are not taken");
        assert!(m.key(Key::F8));
        assert!(m.open);
        m.key(Key::Esc);
        assert!(!m.open);
    }

    #[test]
    fn cursor_skips_notes_and_wraps() {
        let mut m = menu();
        m.key(Key::Down);
        assert_eq!(m.cursor, 1);
        m.key(Key::Down);
        assert_eq!(m.cursor, 3, "the note is skipped");
        m.key(Key::Down);
        m.key(Key::Down);
        assert_eq!(m.cursor, 0, "wraps to the top");
    }

    #[test]
    fn enter_flips_a_toggle_and_marks_it_dirty() {
        let mut m = menu();
        m.point_at(1);
        m.key(Key::Enter);
        assert!(m.toggle("a"));
        assert!(m.dirty);
    }

    #[test]
    fn left_right_turn_a_choice() {
        let mut m = menu();
        m.point_at(3);
        m.key(Key::Right);
        assert_eq!(m.choice("c"), Some("y"));
        m.key(Key::Left);
        m.key(Key::Left);
        assert_eq!(m.choice("c"), Some("z"));
    }

    #[test]
    fn submenus_nest_and_actions_are_taken_once() {
        let mut m = menu();
        m.key(Key::Enter);
        assert_eq!(m.path(), "Home > Sub");
        m.key(Key::Enter);
        assert!(m.take_action("go"));
        assert!(!m.take_action("go"));
        m.key(Key::Delete);
        assert_eq!(m.depth(), 1);
        assert!(m.open, "back from a page does not close the panel");
    }

    #[test]
    fn settings_round_trip_and_unknown_keys_are_skipped() {
        let mut m = menu();
        m.set_toggle("a", true);
        m.set_choice("c", "z");
        let text = m.settings_text();
        let mut fresh = menu();
        let report = fresh.apply_settings(&format!("{text}toggle nope=1\nchoice c=bogus\n"));
        assert!(fresh.toggle("a"));
        assert_eq!(fresh.choice("c"), Some("z"));
        assert_eq!(report.applied, 2);
        assert_eq!(report.skipped, 2);
        assert!(looks_like_config(&text));
        assert!(!looks_like_config("[section]\nkey=value\n"));
    }

    #[test]
    fn root_entries_go_above_close() {
        let mut m = menu();
        m.add_root(Entry::Submenu("Game"));
        let root = &m.pages[0].entries;
        assert_eq!(root[root.len() - 2], Entry::Submenu("Game"));
        assert_eq!(root[root.len() - 1], Entry::Action("menu.close"));
    }

    #[test]
    fn lines_have_header_rows_footer_and_hint() {
        let m = menu();
        let lines = m.lines();
        assert_eq!(lines[0].kind, Kind::Header);
        assert_eq!(lines[0].right, "1/5");
        assert_eq!(lines[1].kind, Kind::Selected);
        assert_eq!(lines[2].right, "OFF");
        assert_eq!(lines[4].right, "‹ x ›");
        assert!(lines.iter().any(|l| l.kind == Kind::Footer));
    }

    #[test]
    fn defaults_cover_every_choice_but_the_profile_slot() {
        assert_eq!(CHOICES.len(), DEFAULT_CHOICES.len() + 1);
        assert_eq!(CHOICES[CHOICES.len() - 1].0, "menu.profile");
        for (name, options, default) in CHOICES {
            assert!(
                options.contains(default),
                "{name}: default {default} is an option"
            );
        }
    }

    #[test]
    fn labels_read_as_words() {
        assert_eq!(label(&Entry::Toggle("overlay.fps")), "FPS box");
        assert_eq!(label(&Entry::Toggle("clock.show_all")), "Clock Show All");
        assert_eq!(label(&Entry::Submenu("Vehicles")), "Vehicles");
    }

    #[test]
    fn a_long_page_scrolls_with_the_cursor() {
        assert_eq!(window(5, 4, 10), (0, 5), "a short page shows whole");
        assert_eq!(window(30, 0, 10), (0, 10));
        assert_eq!(window(30, 15, 10), (10, 20), "the cursor sits mid-window");
        assert_eq!(window(30, 29, 10), (20, 30), "the last rows end the window");
        let mut m = Menu::new();
        let mut page = Page::new("Long");
        for _ in 0..30 {
            page = page.with(Entry::Action("go"));
        }
        m.add_page(page);
        m.set_options("menu.rows", &["8", "10", "12", "16", "all"]);
        m.set_choice("menu.rows", "10");
        m.cursor = 15;
        let lines = m.lines();
        let shown: Vec<usize> = lines.iter().filter_map(|l| l.entry).collect();
        assert_eq!(
            shown,
            (10..20).collect::<Vec<_>>(),
            "a line knows its entry"
        );
        assert!(lines.iter().any(|l| l.text == "^ 10 more"));
        assert!(lines.iter().any(|l| l.text == "v 10 more"));
    }

    #[test]
    fn promote_moves_named_rows_to_the_top_in_order() {
        let mut m = Menu::new();
        m.add_page(
            Page::new("P")
                .with(Entry::Action("a"))
                .with(Entry::Action("b"))
                .with(Entry::Action("c")),
        );
        promote(
            &mut m,
            "P",
            &[
                Entry::Action("c"),
                Entry::Action("missing"),
                Entry::Action("a"),
            ],
        );
        assert_eq!(
            m.pages[0].entries,
            vec![Entry::Action("c"), Entry::Action("a"), Entry::Action("b")]
        );
    }
}
