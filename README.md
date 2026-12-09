# VIX-PC

> [!IMPORTANT]
> **Notice to rights holders and users**
>
> - **Independent project.** VIX-PC is unofficial. No game or console company made, approved or
>   supports it. Any names used only say what it works with, and belong to their owners.
> - **No game included.** This repository holds no copy of a game, and no game art, sound, video
>   or story files. It has no links to any. Please don't post or ask for them here.
> - **Open source.** The code, which builds on other projects, is free under the [GPL-3.0](LICENSE), with
>   [credits](docs/credits.md). The small pieces needed to work with the game's file format and
>   program are limited to those the [asset policy](docs/asset-policy.md) describes, plus short
>   byte patterns used to check the game's version.
> - **Not for piracy.** VIX-PC isn't made to remove copy protection. Use it only with a copy of
>   the game you are legally allowed to use. You are responsible for following your local law.
> - **Free.** This repository sells nothing and asks for no money.
> - **Think something here infringes your rights?** Please
>   [open an issue](https://github.com/vixworksinc/VIX-PC/issues) titled "Rights request" naming
>   the file and the reason. It will be reviewed in good faith, and anything that shouldn't be
>   here will be removed.

**Play your own Xbox Series copy of the game (version 1.0.2.1) on a Windows PC.** VIX-PC is
[larp](https://github.com/larpcity/larp) (a VIctory-based runtime), plus VIX-PC's in-game F8
mod menu and keyboard layout.

> **Easiest way to play: download `VIX-PC-prebuilt.zip` from the
> [latest release](https://github.com/vixworksinc/VIX-PC/releases/latest), unzip it and
> double-click `Start VIX-PC.cmd`.** No coding, no build tools, nothing else to install.
> See [Play the prebuilt zip](#play-the-prebuilt-zip).

- **Prebuilt or built on your PC.** The release has a ready-to-play zip, built from this exact
  source. If you'd rather not run a program you didn't build, the setup compiles VIX-PC on your
  own PC instead. The other prebuilt files are AMD's and NVIDIA's own signed DLLs for frame
  generation and DLSS (`fsr\`, `dlss\`), unchanged.
- **One double-click.** `Start VIX-PC.cmd` runs a short setup the first time: it asks before it
  installs anything.
- **No game files.** You need your own copy of the game. No game files are included or
  downloaded.
- **Work in progress.** It plays well on the test PC (30 fps rendered, 60 on screen), with known problems (see
  [Where it stands](#where-it-stands)).

**New in this version (8 December 2026):**

- **Prebuilt zip:** play without building anything (see above).
- **Older cards:** GTX 16-series cards and others without full ray tracing now play in
  no-RT mode instead of stopping or going black indoors (see
  [Older cards](#older-cards-gtx-16-series)).
- **New menu pages:** NPC Torture, Spawners, Time and Recovery, so every row is easier to find.
- **Aimbot and ESP** (Weapons page): shots snap to the nearest person in your aim cone; ESP
  draws boxes around the people near you (people only, no animals).
- **Bodyguards:** they fight cops too instead of running, and when you ride as a passenger one
  of them takes the wheel. In a helicopter or plane they fly it on autopilot to your waypoint.
- **Switch seats** and **Destroy my engine** (Vehicles page): kill your own engine to crash a
  plane or spin a helicopter down.
- **Car crusher** (NPC Torture): two supercars with drivers smash into whoever you shoot, or
  aim at someone and press J.
- **Freeze time** (Time page): everyone and everything around you stops; you keep moving.
- **Sky jet plane:** stand by a plane and pick it as the sky jet used for skydiving.
- **No falling through floors:** with no-clip off, the floor of the room you're in is kept
  loaded, so you don't drop through interiors you didn't walk into.

**7 December 2026:**

- **larp brought up to date:** 288 newer larp changes are in. The biggest one: the game's
  pipelines are prepared before you leave the title screen, so new areas and effects no
  longer hitch the first time you see them.
- **Physics gun** (Weapons page): grab anyone, alive or dead, by the spot you aim at (E or
  middle mouse), carry them and throw them (left click). People you pick up stay alive and
  ragdoll in the air.
- **Teleport to the mission objective** (Player page, and Player → Teleport).
- **Bodyguards fight back:** they go after anyone who attacks you, you hit, or who is in the
  enemy gang.
- **Give weapons** now gives a shotgun, every pistol, a rifle, an SMG and the explosives, with
  no melee clutter, and no longer crashes.
- **New fun rows:** world gravity, people floating, rain and wind strength, more car power,
  wheelies, popped tyres and cars that explode on contact.
- **Menu tidied:** every row sits on the page it belongs to, and weather and time have their
  own submenu under World.

## Is it safe? (antivirus warnings)

**You should never turn off your antivirus for VIX-PC.** All of it is source code anyone can
read; the prebuilt zip is built from that same source. If you want to be sure, build it
yourself with the setup instead.

**Why an antivirus might still warn you.** Emulators do some things malware also does:

| What VIX-PC does | Why |
|---|---|
| Loads the game into its own memory, and changes that memory | to run the game and the mod menu. It doesn't change other programs |
| Reads the keyboard and mouse | for game controls and shortcuts. Its game controls only listen while the game's window is in front |
| Has no digital signature | you built it yourself, so Windows doesn't know who made it |

**Internet:** VIX-PC doesn't need it to play. Your graphics driver and the optional DLLs are made by
other companies and aren't controlled by this. Building downloads the Rust libraries listed in
`Cargo.lock`.

**The DLLs in `fsr\` and `dlss\`** (frame generation and DLSS) are AMD's and NVIDIA's own, unchanged
and signed by them. To check one, right-click it → **Properties** → **Digital Signatures**: the
signer is Advanced Micro Devices or NVIDIA Corporation.

**Your privacy:** log files stay on your PC, but can contain your PC's name and folder names.
Check them before sharing.

| File | What it is |
|---|---|
| `target\release\larp.exe` | the runtime with the mod menu, built on your PC from `crates\` and `apps\` |
| `Setup VIX-PC.cmd`, `Start VIX-PC.cmd`, `Build VIX-PC.cmd` | text scripts you can open and read |
| `fsr\` | AMD's signed FSR runtime: frame generation, and upscaling on cards without DLSS ([license](fsr/LICENSE.md)) |
| `dlss\` | NVIDIA's signed DLSS: upscaling on RTX cards ([notice](dlss/NOTICE.md)) |
| `vix-pc-controls.ini` | VIX-PC's key layout |

If your antivirus flags something, don't ignore it. Keep the file blocked and
[open an issue](https://github.com/vixworksinc/VIX-PC/issues) with the file's name and the warning.

## Where it stands

**It's the best VIX-PC has run:** a steady 30 fps rendered, with ray tracing on, through a
2½-hour session with no crash, into the story's second chapter. Measured on the test PC: RTX 4070 12 GB,
i9-13900KF, 16 GB RAM (one stick), 1920x1080 output, Series S settings, DLSS upscaling (from
960x544), AMD FSR frame generation (2x). The full numbers are in the
[performance report](docs/performance.md).

| | |
|---|---|
| Rendered by the game | **30 fps** (the game's own cap) in 92% of the 5-second reports; 28.2 or better 95% of the time; 24.6 in the slowest 1% |
| On screen, with frame generation (AMD FSR, 2x) | **about 60 fps** |
| Hitches | 39 freezes longer than 0.1 s in 2 hours 9 minutes of play, about one every 3 minutes; one of 3.1 s while the world loaded |
| Graphics card | about 74% busy (95% at the busiest); 8.2 GB of its 12 GB in use, 9.0 GB at most |
| Ray tracing | **on** (larp runs the game's ray tracing on the card's ray tracing hardware) |
| Longest session | **2 hours 24 minutes, no crash** (7 December 2026), story and free roam with the mod menu |
| Time played | about 12 hours over 8 sessions, 5-7 December 2026, about 2½ hours of it on this version |
| Story progress | **chapter 2 reached** |

### Known problems

| Problem | What we know |
|---|---|
| Long first start after an update | When larp changes how it prepares the game's shaders, the first start makes the missing ones again (a count at the top, about 89,700). On the test PC it took **about 14 minutes** after this update (26,474 made, 61,656 kept from before). Let it finish once; later starts are quick |
| Soft picture in close-ups (faces) | To hold 30 fps the game draws at half size (960x544) and DLSS scales it up to 1080p. **F10 → Upscaler sharpening** adds a light sharpening pass. **F10 → Upscaler scale** (balanced or quality) gives a sharper picture at a cost in frame rate. Full 1080p was tried: it looks much better but the frame rate is no longer steady on an RTX 4070 |
| Very dark scenes | Dark rooms are lit by ray tracing and can look very dark. **F10 → Exposure** (+0.5) brightens the picture at no cost |
| Hitches | About one short freeze every 3 minutes (see above). 16 GB of RAM is a likely factor: close other programs |
| Crash ("device removed", exit -2005270523) on NVIDIA cards | NVIDIA's shader memory is 512 MB by default and fills up, for example when flying fast with no-clip. **The setup fixes it** (see [NVIDIA cards](#nvidia-cards)). Not seen on the test PC since |
| Crash loading a save from the pause menu | Seen once on an earlier version. The menu's game features now wait while a save loads, until the new player has settled (about 10 seconds) |
| Slow start after a crash | Shaders the game made during a run are saved when it ends; after a crash, the next start makes those again, which can take several minutes. It's quick again after that |
| Objective teleport | The game has no direct "where is the objective" call, so the menu picks the newest mission marker on the map. Press it again within a minute for the next one |

**The first start prepares the game's shaders** (a count at the top of the screen, about
89,700). It takes a while, happens once, and is kept in your cache folder. Input is held until
it reaches 100%. Let it finish, and don't start the game twice at once.

## How to play

### Play the prebuilt zip

You need: a Windows 10 or 11 PC (64-bit), a DirectX 12 graphics card (best: NVIDIA RTX or AMD
Radeon RX 6000 or newer, see [Older cards](#older-cards-gtx-16-series)), about 15 GB free, and
your own copy of the game (its `game_scarlett_master.exe`). Nothing else: no coding, no build
tools.

#### Older cards (GTX 16-series)

Cards without full ray tracing, like the **GTX 1660 Super**, run in **no-RT mode**, which turns
on by itself. Ray-traced shadows and light are left out and the rest of the game draws as
usual, so the picture is flatter than on an RTX card but indoor places are not black. Cards
with 6 GB stream lower-detail textures by themselves. Expect 30 fps at best, with upscaling
from half size (FSR; DLSS needs an RTX card). This mode has not been tried on such a card yet:
if it crashes, send the newest log from `%LOCALAPPDATA%\VIX-PC\run\logs`.

1. **Download `VIX-PC-prebuilt.zip`** from the
   [latest release](https://github.com/vixworksinc/VIX-PC/releases/latest).
2. **Unblock it:** right-click the zip → **Properties** → tick **Unblock** → **OK**. (Windows
   marks downloaded files and asks about each one otherwise.)
3. **Unzip it** anywhere you like (right-click → **Extract All**), for example to
   `C:\Games\VIX-PC`. Not inside Program Files.
4. **Double-click `Start VIX-PC.cmd`.** The first time it asks two quick questions (Y or N):
   frame generation on or off, and, on NVIDIA cards, raising the driver's shader memory
   (Windows asks for administrator once; say yes, it prevents crashes).
5. **Pick your game's `game_scarlett_master.exe`** in the window that opens. It's remembered.
6. **Wait for the shaders** the first time (a count at the top of the screen). Input is held
   until it reaches 100%.

After that, `Start VIX-PC.cmd` starts the game straight away. To update, download the new zip
and unzip it over the old folder.

If Windows says *"Windows protected your PC"*, click **More info**, then **Run anyway**: the
program isn't signed, so Windows doesn't know who made it.

### Install in one click (builds on your PC)

You need: a Windows 10 or 11 PC, a DirectX 12 graphics card with ray tracing (NVIDIA RTX or
AMD Radeon RX 6000 or newer), about 30 GB free, an internet connection, and your own copy of
the game (its `game_scarlett_master.exe`).

1. **Download `VIX-PC.Setup.exe`** from the [latest release](https://github.com/vixworksinc/VIX-PC/releases/latest).
2. **Double-click it.** Windows may say *"Windows protected your PC"* because the file is not
   signed: click **More info**, then **Run anyway**.
3. **Click Browse** and pick your game's `game_scarlett_master.exe`.
4. **Click Install and play.** Then leave it alone. The first time takes about 20 to 60 minutes:
   it installs the free tools VIX-PC is built with, downloads VIX-PC and builds it on your PC.
   Windows asks for permission a few times: click **Yes**.
5. **The game starts by itself** when it is done. The first start prepares the game's shaders:
   wait for the count at the top to reach the end.

From then on, start the game with the **VIX-PC** icon on your desktop. To update, run
`VIX-PC Setup.exe` again: it downloads what is new and rebuilds.

**In game:** F8 mod menu, F10 settings, F9 overlay, F7 first person, F11 full screen.

**Something went wrong?** Press **Try again** in the setup window: finished steps are skipped.
If it still stops, send the file `%LOCALAPPDATA%\VIX-PC\setup.log` (paste that into the
Explorer address bar) to whoever helps you.

**NVIDIA or AMD:** the setup finds your card. NVIDIA cards get DLSS upscaling; AMD cards get
AMD FSR. Both get frame generation (about 60 fps on screen from the game's 30).

**Building the setup yourself:** double-click `installer\Build installer.cmd`. It uses the C#
compiler that comes with Windows and makes `installer\VIX-PC Setup.exe`.

### Install by hand

1. **Get the source.** `git clone` this repository, or download the ZIP. If you download the
   ZIP, right-click it, open **Properties** and tick **Unblock** before extracting: Windows
   marks downloaded scripts and won't run them otherwise.
2. **Double-click `Start VIX-PC.cmd`.** The first time, it runs `Setup VIX-PC.cmd`, which asks
   (Y or N) before each step:
   - **Build tools.** If Rust or Visual Studio's C++ build tools are missing, it offers to install
     them with winget, Windows' own installer (free, about 7 GB, 10–30 minutes).
   - **The build.** It compiles VIX-PC (5–15 minutes the first time).
   - **Frame generation.** On or off: about 60 fps on screen from the game's 30, on any card.
   - **NVIDIA cards.** It raises the driver's shader memory for the game, which prevents
     "device removed" crashes. Windows asks for administrator once.
3. **Pick your game.** It asks for your own dump's `game_scarlett_master.exe` and remembers it
   (in `game-path.txt`).
4. **Wait for the shaders.** The first start prepares the game's shaders (a count at the top of
   the screen). Input is held until it reaches 100%. It happens once.

After that, `Start VIX-PC.cmd` starts the game straight away. To change your answers, run
`Setup VIX-PC.cmd` again. After pulling new source, run `Build VIX-PC.cmd`.

Your shader cache, the game's saves and the logs go to `%LOCALAPPDATA%\VIX-PC\run` (set
`VIX_RUN` to put them elsewhere; it can't be inside the source folder). To bring saves over
from the console or another build, see [docs/setup-and-quickstart.md](docs/setup-and-quickstart.md).

### NVIDIA cards

NVIDIA's driver gives the game 512 MB for shaders by default, which isn't enough and ends in a
"device removed" crash. The setup raises it (2048 MB on cards with 10 GB or more, else 1024 MB),
for the game only. To do it by hand instead, open PowerShell **as administrator**, go to your
VIX-PC folder and run `.\target\release\larp.exe nv-profile --mb 2048` (`--mb 1024` on 8 GB
cards). `.\target\release\larp.exe nv-profile` shows the setting.

### Frame generation and upscaling

AMD FSR frame generation (`fsr\`) doubles the frames shown, on any graphics card. On NVIDIA RTX
cards DLSS (`dlss\`) upscales the picture; on other cards FSR does. **F10** in the game changes
both; F10 → Upscaler sharpening sharpens the upscaled picture (off by default).

### Let an AI coding assistant build it for you

If you use an AI coding assistant, paste this prompt into it. The assistant
checks your PC, builds VIX-PC and tells you when it's ready. You still need your own copy of the
game (version 1.0.2.1). Click the copy button in the corner of the box:

```text
Build VIX-PC on this Windows PC from its source code: https://github.com/vixworksinc/VIX-PC

Rules:
- Use only that repository. Do not download prebuilt programs of it from anywhere else.
- Do not search for or download the game. I use my own copy. If I don't have one, build
  VIX-PC anyway and tell me what I need.
- Do not turn off my antivirus, change Windows security settings, or move or delete my files.
- Ask me before you install anything. If an installer needs a password or asks me to accept
  terms, let me do that part.
- Explain what you are doing in short, plain sentences.

Steps:
1. Check my PC: Windows version, graphics card and its memory, RAM, and free disk space.
   Make sure there are at least 20 GB free for the build and the game's shader cache.
2. Read README.md, "Setup VIX-PC.cmd", "Start VIX-PC.cmd" and rust-toolchain.toml. Tell me in
   a few lines what they do, and stop if something looks unsafe.
3. Check for git, Rust (rustup) and Visual Studio's C++ build tools ("Desktop development
   with C++", which includes the Windows SDK). Tell me what is missing and install it only
   after I say yes. Official sources: git-scm.com, rustup.rs, visualstudio.microsoft.com.
4. Get the source: git clone https://github.com/vixworksinc/VIX-PC
   Ask me which folder to use. If the folder already exists, do not overwrite it.
5. Build, from inside the VIX-PC folder:
   cargo build --locked --release -p larp
   The first build takes 5-15 minutes, so run it in the background.
   ("Setup VIX-PC.cmd" does the same and asks the questions below; it waits for key presses.)
6. If it fails, show me the first real error, explain it, and fix the cause on my PC.
   Do not edit the source code without asking me.
7. Check that target\release\larp.exe exists.
8. Do not start the game yourself. Tell me how to: double-click "Start VIX-PC.cmd", answer
   its setup questions (frame generation, and on NVIDIA cards the shader memory fix, which I
   approve as administrator myself), pick my own game_scarlett_master.exe the first time, and
   wait for the shader count to finish.

Finish with a short summary: what was built, where it is, what was installed, and anything
that did not work.
```

## Controls

A controller works as on the console (DualSense, DualShock 4 and Xbox pads).

Keyboard and mouse (VIX-PC's layout; change it in `%LOCALAPPDATA%\VIX-PC\run\controls.ini`):

| Key | Action |
|---|---|
| W A S D | move (in a vehicle: gas and brake) |
| Mouse | look |
| Left / right mouse | shoot / aim |
| Shift | sprint |
| Space | jump, climb (in a vehicle: handbrake) |
| Caps Lock (or Ctrl) | crouch |
| Tab (hold) | weapon wheel |
| R | reload, melee |
| F | enter or exit a vehicle |
| Q | cover |
| E | interact, talk |
| C | look behind |
| V | change camera |
| M | phone |
| Z | character wheel, minimap |
| G | throw |
| Esc / P | pause, map |
| F10 | larp's settings (picture, frame generation, upscaling, controls) |
| F9 | performance numbers |
| F7 | first-person view |
| F11 or Alt+Enter | full screen or window |

## Mod menu

Press **F8** (or **LB + RB** on a controller) to open the menu. While it's open, you can
still walk, sprint, jump and look around (Menu Settings turns that off). Arrow keys or the
D-pad move, Enter/A selects, Esc/B goes back. The mouse works too.

| Page | What's in it |
|---|---|
| **Player** | god mode, fly (no-clip), teleport to your map marker, the mission objective or 10 m ahead, launch your vehicle, invisible, heal, wanted level, fast run |
| **Vehicles** | nitro (hold N), more engine power, wheelies, pop tyres, cars that explode on contact, bring the nearest vehicle, enter, add a random passenger, repair (yours or every car nearby), hop, flip, boost, spawn vehicles (aircraft spawn in the air with you in them) |
| **Weapons** | physics gun (grab, carry and throw anyone, alive or dead), give weapons (shotgun, pistols, rifle, SMG, explosives), your own set of guns (try them one by one, keep the ones you like, give only those), bullet power, every gun at once, infinite clip, refills, loadouts |
| **Mayhem** | gang war (your bodyguard squad against 4 armed enemies, both sides starting at once), meteor shower, airstrike on your map marker, black hole, and everything around you, within a radius you pick: kill, pop heads, blow up people or cars, bring everyone to you, launch cars, car rain, explosion ring, hide or show people, timed chaos effects, plus a nuke, lightning, carpet bomb, fireworks, blast trail, chaos mode and quick keys on the number pad |
| **People** | riot, hands up, set on fire, drunk, attack you, come here, jump, stare, freeze, ghosts, out of their cars, float away or back to the ground |
| **Car Tricks** | cars that circle you, follow you, float, bounce, shake, drift off without gravity or spin in a tornado; shockwave, launch, freeze, doors, engines |
| **World** | gravity, weather and time (with rain and wind strength), game speed, how many cars and people there are, fast day, lightning storm |
| **Wardrobe** | outfits, strip (you or everyone nearby) |
| **Spawners** | save the model of any person or animal near you and spawn it anywhere, bodyguards (armed, follow you and fight anyone who attacks you), clones, people and props |
| **Emotes**, **Money**, **Menu Settings** | animations, money, and the menu's own look, size and profiles |

Quick keys, while the menu is closed: **F5** god mode, **F6** fly (WASD to move, Space/Shift up
and down), **F12** teleport to your map marker, **F4** bring the nearest car.

Good to know:

- **Back up your save** before using Money or Wardrobe.
- The menu only works on game version 1.0.2.1. Before it hooks the game, it checks the exact
  bytes of what it patches, and every game function it calls is checked by its ID. On any
  mismatch it refuses and writes why to `scan.log`, instead of crashing.
- Its features wait while a save loads, and for about 10 seconds after you appear in the world.
- Its settings and logs are in `%LOCALAPPDATA%\VIctory\vice-tay-mods\mod-menu`.
- `VICTORY_MOD_MENU=0` turns the whole menu off.

## More

larp's own guides came along in `docs\`: [setup and saves](docs/setup-and-quickstart.md),
[troubleshooting and crash codes](docs/troubleshooting-and-crashes.md),
[controls](docs/controls-and-input.md), [FAQ](docs/faq.md) and
[every larp.exe command and setting](docs/environment-variables.md). They describe larp's own
folder layout and launchers; with VIX-PC, `Start VIX-PC.cmd` sets those up for you.

## Problems and logs

Each run writes a log to `%LOCALAPPDATA%\VIX-PC\run\logs`. When something goes wrong, open an
[issue](https://github.com/vixworksinc/VIX-PC/issues) with that log and your graphics card.

## Credits

VIX-PC is made by **VIX LABS**, and builds on the work of many people; the
[full credits](docs/credits.md) name every author.

- **VIX LABS**: VIX-PC itself. The setup, launcher and installer, the keyboard layout, the
  mod menu's port to larp and everything added to it since (physics gun, objective teleport,
  bodyguards that fight, weapon giving, the fun rows, the menu's layout), the merges of larp,
  and the testing and performance numbers in this README and the
  [performance report](docs/performance.md).
- [larpcity/larp](https://github.com/larpcity/larp) (formerly gamingwithhomie/larp) and its
  contributors: the runtime VIX-PC now runs on.
- [Marvisak/VIctory](https://github.com/Marvisak/VIctory) and its contributors: the loader,
  console runtime, Direct3D 12 backend and shader recompiler larp grew from.
- The earlier VIX-PC build and the trees it grew from:
  [TaynanGT/Vice-Tay](https://github.com/TaynanGT/Vice-Tay), fxceless/victory-fork,
  avatarmanz/VIctory-7900XTX, codec-d/cool_fox, DexNom/VIctory, Belobug/VIctory-Belobug-AMD,
  [trustno1-coder/VIctory-NVIDIA](https://github.com/trustno1-coder/VIctory-NVIDIA) and others.
- **FaZeBuns/Leonida-Buns-Menu** (GPL-3.0-or-later): the mod menu and its features
  (`crates/vix-mods/NOTICE.md` lists what changed).
- **RAGEngineer**'s native database (MIT): the IDs of the game functions the menu looks up.

## License

[GPL-3.0-or-later](LICENSE), inherited from VIctory and larp. The [asset policy](docs/asset-policy.md)
records the separate BCPack format tables. VIX-PC is independent of the game's developer and
publisher, and includes none of its files.
