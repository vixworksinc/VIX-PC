# vix-mods: where it came from

This crate and the panel that draws it (`crates/larp-gpu/src/host/modpanel.rs`,
`crates/larp-gpu/src/host/modart.rs`, `crates/larp-gpu/src/mods.rs`) are
ported from **Leonida-Buns-Menu**:

- Upstream: <https://github.com/FaZeBuns/Leonida-Buns-Menu>
- Commit read: `d6ff94292a8107a0828dd0c8ecdb99bb340bbe78` (2026-11-30)
- License: GNU General Public License v3.0 or later, the same as this
  repository (see `LICENSE` at the root). Upstream's copyright notices stay
  with the code taken from it; the changes are this repository's, also under
  GPL-3.0-or-later.
- Changes and additions: **VIX LABS** (the port to larp, the menu's layout,
  and the features added since, among them the physics gun, the objective
  teleport, bodyguards that fight, weapon giving and the fun rows in
  `src/gadgets.rs`).

## Taken

| Upstream | Here | Changes |
| :--- | :--- | :--- |
| `src/menu.rs` | `src/menu.rs` | Rewritten around upstream's: banner, Discord link, Hydra pages and debug pages gone; config folder `%LOCALAPPDATA%\VIctory\vice-tay-mods\mod-menu` (`VICTORY_MOD_MENU_DIR`). Feature pages, labels and hints as upstream has them. |
| `src/keys.rs` | `src/keys.rs` | Only the menu's own keys; the host feeds them. |
| `src/pedpool.rs` | same | The hotkey thread keeps F4/F5/F6/F12 and WASD only, and only while our window is in front and no menu of ours has the keyboard. Upstream's developer keys (F3, F7, F9, F10, F11) and its money-file and test switches are gone (they clashed with Broadside's F3, F7 and F9). Files go to the menu folder. |
| `src/scriptvm.rs`, `natives.rs`, `native_ids.rs`, `hooks.rs`, `codehook.rs`, `scan.rs`, `player.rs`, `pedpos.rs`, `aim.rs`, `autobody.rs`, `dump.rs` | same | As upstream, but files go to the menu folder. |
| `src/vehicles.rs` (+ `data/vehicles.txt`), `weapons.rs`, `money.rs`, `weather.rs`, `wardrobe.rs`, `emotes.rs`, `extras.rs`, `shvi_cmd.rs` | same | As upstream. `shvi_cmd.rs` (commands for an outside SHVI trainer plugin) stays inert: Broadside never sets the game folder it writes to, and loads no such plugin. |
| `crates/victory-gpu/src/host/modart.rs`, `modpanel.rs`, `mods.rs` | same paths | Broadside's `Host`, barrier counter, swap chain formats (8-bit, 10-bit SDR/HDR10, FP16); F8 or LB+RB through `victory-hle`'s merged pad (DualSense too); no banner image. |

All feature addresses are for game version 1.0.2.1 (Xbox Series), the build
Broadside runs. The two hooks in the title's script VM are put in only if the
prologue bytes match exactly, and each native is bound only if its handler id
matches the table; otherwise the feature is refused and says so in
`scan.log` and on its readout.

## Stand-ins

- `crashlog.rs`: upstream installed its own vectored exception handler and
  replaced the unhandled-exception filter, which would take over Broadside's
  crash reporting. Here `note` logs and `install` does nothing.
- `writewatch.rs`: upstream set hardware breakpoints on every thread to find
  who writes a field (a debugger, not a feature). Here every call says it is
  not in this build.

## Left out

`banner.rs` and `assets/banner.bin` (and the `image` dependency), `build.rs`,
`perf.rs`, `selfdrive.rs` (a scripted walk through upstream's own menu layout),
`examples/`, upstream's Hydra settings pages (`modsettings.rs`), and all of
upstream's scripts, launchers, setup files and release downloads
(`BunsMod.exe`): nothing prebuilt is used.

## Off switch

`VICTORY_MOD_MENU=0` leaves all of it out of a run: no script-VM hook, no key
thread, nothing drawn.

## In vice-tay

This copy came over from the Broadside port, so comments that
say "Broadside" describe that port. Here the panel opens on F8 (or LB+RB) and draws into
the frame-generation UI layer when there is one; its folder is
`%LOCALAPPDATA%\VIctory\vice-tay-mods\mod-menu`.

## scripthook-vi

`src/more.rs`, `src/ped_models.rs` and the rows of `src/native_ids.rs` marked `(scripthook-vi)`
come from **scripthook-vi**:

- Upstream: <https://github.com/modpapi/scripthook-vi>
- Commit read: `78032d4` (2026-12-02)
- License: GNU General Public License v3.0 or later, as this repository.

Taken: the native names, addresses and handler ids from
`nativedb/db/1794606036/native_table_full.json`, and the arguments its sample
trainer (`samples/trainer/trainer.hpp`) passes for these features: no ragdoll,
cannot be damaged, police ignore, everyone ignores, never fall off, clean,
put out fire; fix, wash, engine on/off, handbrake, open doors, door locks,
headlights; saved spots, step up/down; time of day, freeze clock, follow the
PC's clock; no random police, trains or boats, everyone flees, put out fires,
next radio station, clear screen effects, stop camera shake. Only natives it
names with good confidence (behaviour-checked, corroborated or inferred-high).
Rewritten in Rust for this menu; the rows sit on the Player, Teleport, Vehicles,
World and Weather pages. The later rows (vitals, max health, recharge, most stars,
freeze, no gravity, auto-walk, the other character, auto repair, stop dead, doors,
steering pull, hour forward/back, nearby repair, shake and filter strength) and the
waypoint teleport's `SET_ENTITY_COORDS` call follow the same trainer.

`src/ped_models.rs` is generated from its name table
`nativedb/db/1794606036/names/ped_models.tsv` (model names and 64-bit model keys).

## On larp

VIX-PC now runs on [larp](https://github.com/gamingwithhomie/larp) (GPL-3.0). The
crate came over unchanged apart from its name (`victory-mods` to `vix-mods`); the
host side was fitted to larp: the panel is drawn at larp's present (and before
DLSS frame generation's own present), the pad and keyboard reach it through
`larp-hle`'s game input, larp's F10 menu takes the place of Broadside's F1, and
movement still reaches the game while the menu is open. Two guards were added:
the features wait while a save loads (until the new player has settled), and
"Kill everyone nearby" leaves alone peds at the wheel or not yet streamed in.

## Nod Menu

The body buttons (`extras.rs`) and the rows in `src/kit.rs` (strength, height, infinite
stamina/breath/ability, never busted, no police dispatch, autopilot, last car, car mods,
infinite ammo, reveal map, calm city, clear stuck screens) call the natives Nod Menu calls,
with the native ids, arguments, recipe hashes and map grid found in Nod Menu and its
ScriptHookVI SDK (Copyright (c) 2026 Travers, MIT). No code was copied.

`src/kit2.rs` (slow motion with sound, animal attack, heli tail rotor) uses the slow-motion sound mode, the native ids and the argument layouts Nod Menu passes (MIT, Copyright (c) 2026 Travers). No code was copied.
