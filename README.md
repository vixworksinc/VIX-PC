# VIX-PC

**Play your own Xbox Series copy of the game (version 1.0.2.1) on a Windows PC.** VIX-PC is an
emulator you build yourself from this source, a small launcher, and an in-game mod menu.

- **Source only.** There are no prebuilt programs or DLLs in this repository. `Build VIX-PC.cmd`
  compiles everything on your own PC.
- **No game files.** You need your own dump of the game. Nothing from the game is included or
  downloaded.
- **Work in progress.** It plays, but slowly, and with rendering problems (see
  [Where it stands](#where-it-stands)).

## Where it stands

### Frame rate

**Usually 30-45 fps on screen with frame generation, and about 60 at its best.** Test PC:
RTX 4070 12 GB, i9-13900KF, 16 GB RAM, 1920x1080, DLSS on.

| | On screen (frame generation on) | Rendered by the game |
|---|---|---|
| **Typical (median)** | **39 fps** | **19 fps** |
| Usual range (middle half of the time) | 30-45 fps | 15-23 fps |
| Best 5% of the time | 59 fps or more | 30 fps or more |
| Worst 5% of the time | 16 fps or less | 8 fps or less |

- **Frame generation shows twice as many frames** (measured: 1.99x). It makes the picture
  smoother; the game still reacts at the rendered speed.
- **How it was measured:** 4,577 one-second samples from five play sessions on 2 December
  2026. They include first-time loading and mod-menu testing (explosions, tornadoes, riots).
  In the slowest session, the typical speed on screen was 27 fps; in the fastest, 41.
- Below 10 rendered fps about 9% of the time, below 5 under 1%. The causes we know are below.

### Hitches and slowdowns

| What you see | What we know |
|---|---|
| Stutter when RAM is nearly full | **Cause confirmed.** The game needs more memory than 16 GB of RAM holds, so Windows moves part of it to the drive, which is much slower. Close other programs; more RAM should help |
| Slow when looking at the city from far away | **Cause confirmed.** Two programs that draw the lights on distant buildings took about 70 ms of each frame in one test. Not fixed |
| Drops after a teleport or in a new area | Seen. The cause isn't confirmed |
| The picture stops for 10 seconds or more | Seen in 3 of the 5 sessions above. The cause isn't confirmed |

### Crashes and other known problems

| Problem | What we know |
|---|---|
| Crashes during play | Seen, in many different places, so probably more than one bug. Causes not confirmed |
| "Not enough memory" crashes | **Cause confirmed:** memory ran out. None logged since 30 November 2026 |
| A crash inside NVIDIA's DLSS file | In the logs checked, it happened as the game closed or after the picture had already stopped. Not fixed |
| No ray tracing | **Off on purpose.** The game uses its own ray tracing code, written for the console's AMD chip. The emulator runs it without the card's ray tracing hardware. An earlier version ran it at 10-14 fps and used more memory |
| Lighting | An estimate replaces the ray-traced light. Some areas are too dark, and some lights have odd colours |
| Picture errors | Colour banding, flat-colour surfaces, blocky clouds and reflections in some scenes |
| Flying on foot (mod menu) | Sometimes 25-35 m/s, sometimes only 1-5 m/s. Not fixed; flying in a vehicle is steadier |

**The first start translates the game's shaders.** It takes a while, happens once, and is
kept in your cache folder. Let it finish, and don't start the game twice at once.

## How to play

1. **Get the source.** `git clone` this repository, or download the ZIP. If you download the
   ZIP, right-click it, open **Properties** and tick **Unblock** before extracting: Windows
   marks downloaded scripts and won't run them otherwise.
2. **Install Rust** from [rustup.rs](https://rustup.rs). It offers Visual Studio's C++ build
   tools if you don't have them.
3. **Double-click `Build VIX-PC.cmd`.** It builds the emulator and the launcher (`VIX-PC.exe`)
   on your PC. The first build takes 5–15 minutes.
4. **Start `VIX-PC.exe`.** The first time, it asks for your own dump's
   `game_scarlett_master.exe` and remembers it (in `game-path.txt`). Pick your options and
   press **PLAY**.

You can also run `Start VIX-PC.cmd` directly. Options go after it, for example
`Start VIX-PC.cmd window noframegen`; the full list is at the top of that file. The useful ones:

| Option | What it does |
|---|---|
| `window` | a window instead of full screen |
| `noframegen` | frame generation off |
| `720` / `4k` | a lower (faster, softer) or higher (sharper, slower) resolution |
| `dlss` | NVIDIA DLSS instead of the game's own upscaler (see DLSS below) |
| `safe` | the most conservative settings, for when something goes wrong |
| `nobar` | no Resizable BAR use, if your PC lacks it or it misbehaves |
| `nopad` | ignore controllers |

### Frame generation (optional)

AMD FSR 3 frame generation doubles the frames shown (typically 19 to 39 fps on the test PC). It isn't included here. To use
it, download AMD's official, signed **FidelityFX SDK** release from AMD's GitHub
(`GPUOpen-LibrariesAndSDKs/FidelityFX-SDK`), and copy `amd_fidelityfx_loader_dx12.dll` and
`amd_fidelityfx_framegeneration_dx12.dll` from its `signedbin` folder into `ffx\fg\` next to
the start script. Without them, frame generation stays off and everything else works.

### DLSS (optional, NVIDIA RTX cards)

NVIDIA DLSS can replace the game's own upscaler, running on the card's Tensor cores. On the
RTX 4070 test PC it took city roads from about 13 to 15 fps. It isn't included here: download
the official, NVIDIA-signed `nvngx_dlss.dll` from NVIDIA's DLSS repository on GitHub
(`NVIDIA/DLSS`, in `lib\Windows_x86_64\rel`) and put it in a folder named `dlss` next to
`Start VIX-PC.cmd`. Then switch on **DLSS** in the launcher, or start with
`Start VIX-PC.cmd dlss`. Without the file, the option turns itself off with a note.

## Controls

A controller works as on the console (DualSense, DualShock 4 and Xbox pads).

Keyboard and mouse:

| Key | Action |
|---|---|
| W A S D | move |
| Mouse | look (F2 or `~` locks and unlocks the mouse) |
| Left / right mouse | shoot / aim |
| Shift | sprint |
| Space | jump |
| Caps Lock (or Ctrl) | crouch |
| Tab (hold) | weapon wheel |
| R | reload, melee |
| F | enter or exit a vehicle |
| Q | cover, handbrake |
| E | interact |
| Esc / P | pause, map |
| F3 | performance numbers |
| F11 | full screen on or off |

## Mod menu

Press **F8** (or **LB + RB** on a controller) to open the menu. While it's open, you can
still walk, look around and fly (Menu Settings turns that off). Arrow keys or the D-pad move, Enter/A selects, Esc/B goes back. The mouse works
too.

| Page | What's in it |
|---|---|
| **Player** | god mode, fly (no-clip), teleport to your map marker or 10 m ahead, launch your vehicle, invisible, heal, wanted level, fast run |
| **Vehicles** | nitro (hold N), bring the nearest vehicle, enter, add a random passenger, repair (yours or every car nearby), hop, flip, boost, spawn vehicles (aircraft spawn in the air with you in them) |
| **Weapons** | your own set of guns (try them one by one, keep the ones you like, give only those), bullet power (your guns hit people up to 25 times harder), every gun at once, infinite clip, refills, loadouts |
| **Mayhem** | gang war (your bodyguard squad against 4 armed enemies, both sides starting at once), meteor shower, airstrike on your map marker, black hole, and everything around you, within a radius you pick: kill, pop heads, dismember (throw one frag grenade and the menu learns its blast), blow up people or cars, bring everyone to you, launch cars, car rain, explosion ring, hide or show people, timed chaos effects, plus a nuke, lightning, carpet bomb, fireworks, blast trail, chaos mode and quick keys on the number pad |
| **People** | riot, hands up, set on fire, drunk, attack you, come here, jump, stare, freeze, ghosts, out of their cars, dismember |
| **Car Tricks** | cars that circle you, follow you, float, bounce, shake, drift off without gravity or spin in a tornado; shockwave, launch, freeze, doors, engines |
| **Missions** | a script log (off until you turn it on) that records which of the game's scripts start and stop, with your own marks; it changes nothing |
| **World** | weather, time, game speed, how many cars and people there are, fast day, lightning storm |
| **Wardrobe** | outfits, strip (you or everyone nearby), character models |
| **Spawners** | save the model of any person or animal near you (an alligator in the swamp) and spawn it anywhere, bodyguards (armed, follow you and fight), clones, people and props |
| **Emotes**, **Money**, **Menu Settings** | animations, money, and the menu's own look, size and profiles |

Quick keys, while the menu is closed: **F5** god mode, **F6** fly (WASD to move, Space/Shift up
and down), **F12** teleport to your map marker, **F4** bring the nearest car.

Good to know:

- **Back up your save** before using Money or Wardrobe.
- The menu only works on game version 1.0.2.1. Before it hooks the game, it checks the exact
  bytes of what it patches, and every game function it calls is checked by its ID. On any
  mismatch it refuses and writes why to `scan.log`, instead of crashing.
- Its settings and logs are in `%LOCALAPPDATA%\VIctory\vice-tay-mods\mod-menu`.
- `VICTORY_MOD_MENU=0` turns the whole menu off.

## Your graphics card

Before it starts, the launcher checks your PC (`scripts\hardware.ps1`) and picks settings to
match:

| Your PC has | What the launcher does |
|---|---|
| an **NVIDIA** card | the settings the test PC was measured with |
| an **AMD** card | AMD settings (from an RX 7900 XTX); not tested with this build |
| **Intel Arc** | default settings; untested |
| 20 / 16 / 12 / 10 GB of graphics memory | 4.0 / 3.0 / 2.5 / 1.75 GB of game memory copied to the card (needs Resizable BAR) |
| 8 GB of graphics memory | 1.5 GB copied, and the picture drawn at 75% size and scaled up |
| 6 GB or less | 1 GB copied, and the picture drawn at half size |
| 16 GB of RAM or less | the game's memory use capped |

Only the RTX 4070 is measured; the other tiers are starting points. If your PC struggles, try
`noframegen`, `safe` and `nobar` first.

**Linux (Proton or Wine) is experimental** and much slower: the emulator tracks which memory the
game writes, which Windows does cheaply and Wine doesn't.

## Antivirus warnings

**This project contains no malware, and you can check that yourself:** everything is source
code you build on your own PC, and there are no prebuilt programs or DLLs in it. Antivirus
tools can still warn about emulators, because an emulator has to do things malware also does:

- it loads another program (the game) into its own memory and patches how it calls Windows;
- it changes memory protections and catches the faults, to see what the game wrote;
- the mod menu reads the keyboard for its hotkeys, and hooks the game's script engine.

| File | What it is |
|---|---|
| `target\diag\victory.exe` | the emulator, built by `Build VIX-PC.cmd` from `crates\` (Rust) |
| `VIX-PC.exe` | the launcher, built by the same script from `launcher\VixPc.cs` (C#). It reads which graphics card you have and runs `Start VIX-PC.cmd`, nothing else |
| `*.cmd`, `scripts\*.ps1`, `tools\*.ps1` | plain-text scripts you can read. PowerShell runs with `-ExecutionPolicy RemoteSigned`, Windows' standard setting |

Nothing here connects to the internet, runs at startup or installs anything. If your antivirus
flags a file, please open an issue with the file's name and the detection's name.

## Problems and logs

Each run writes a log to `logs\run-*.log`. When something goes wrong, open an
[issue](https://github.com/vixworksinc/VIX-PC/issues) with that log and your graphics card.

## Credits

VIX-PC builds on the work of many people. Imported work keeps its original authorship; the
[full credits](docs/credits.md) list more.

- [Marvisak/VIctory](https://github.com/Marvisak/VIctory) and its contributors: the loader,
  console runtime, Direct3D 12 backend and shader recompiler.
- [TaynanGT/Vice-Tay](https://github.com/TaynanGT/Vice-Tay), the build VIX-PC grew from, and
  the projects it credits: fxceless/victory-fork, avatarmanz/VIctory-7900XTX, codec-d/cool_fox,
  DexNom/VIctory, Belobug/VIctory-Belobug-AMD and others.
- [trustno1-coder/VIctory-NVIDIA](https://github.com/trustno1-coder/VIctory-NVIDIA): pipeline
  and reflection fixes.
- **FaZeBuns/Leonida-Buns-Menu** (GPL-3.0-or-later): the mod menu and its features
  (`crates/victory-mods/NOTICE.md` lists what changed).
- **RAGEngineer**'s native database (MIT): the IDs of the game functions the menu looks up.

## License

[GPL-3.0-or-later](LICENSE), inherited from VIctory. The [asset policy](docs/asset-policy.md)
records the separate BCPack format tables. VIX-PC is independent of the game's developer and
publisher, and includes none of its files.
