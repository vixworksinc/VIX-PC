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

**Play your own Xbox Series copy of the game (version 1.0.2.1) on a Windows PC.** VIX-PC is an
emulator you build yourself from this source, a small launcher, and an in-game mod menu.

- **Source only.** There are no prebuilt programs or DLLs in this repository. `Build VIX-PC.cmd`
  compiles everything on your own PC.
- **No game files.** You need your own copy of the game. No game files are included or
  downloaded.
- **Work in progress.** It plays, but slowly, and with rendering problems (see
  [Where it stands](#where-it-stands)).

## Is it safe? (antivirus warnings)

**You don't need any suspicious files to use VIX-PC, and you should never turn off your
antivirus for it.** You build the programs yourself from source code anyone can read.

Checked on 2 December 2026:

| Check | Result |
|---|---|
| Microsoft Defender scan of the built programs, source code, scripts and optional DLLs | no threats found |
| The 91 outside Rust libraries, checked against a public list of known security holes (OSV) | none listed |
| Search of the code for password stealing, hidden downloads, starting with Windows, admin rights, or turning off antivirus | none found |

This is a check, not a guarantee.

**Why an antivirus might still warn you.** Emulators do some things malware also does:

| What VIX-PC does | Why |
|---|---|
| Loads the game into its own memory, and changes that memory | to run the game and the mod menu. It doesn't change other programs |
| Reads the keyboard and mouse | for game controls and shortcuts. Its game controls only listen while the game's window is in front |
| Starts other programs | itself (to restart or prepare shaders), its own scripts, and File Explorer (to open a folder) |
| Has no digital signature | you built it yourself, so Windows doesn't know who made it |

**Internet:** VIX-PC doesn't need it to play. The game tries to send crash reports, and VIX-PC
blocks the game's own internet connections. Your graphics driver and the optional DLLs are made by other
companies and aren't controlled by this. Building downloads the Rust libraries listed in `Cargo.lock`.

**Optional DLLs** (frame generation and DLSS): not included and not required. Get them only from
the official pages linked below. Before using one, right-click it → **Properties** → **Digital
Signatures**, and check that the signer is AMD or NVIDIA.

**Your privacy:** log files stay on your PC, but can contain your PC's name and folder names.
Check them before sharing.

| File | What it is |
|---|---|
| `target\diag\victory.exe` | the emulator, built on your PC from `crates\` |
| `VIX-PC.exe` | the launcher, built on your PC from `launcher\VixPc.cs` |
| `*.cmd`, `*.ps1`, `*.sh` | text scripts you can open and read |

If your antivirus flags something, don't ignore it. Keep the file blocked and
[open an issue](https://github.com/vixworksinc/VIX-PC/issues) with the file's name and the warning.

## Where it stands

### Frame rate

**It's playable.** The story works from the start through the end of **chapter 1**, which we've beaten.
On the test PC the game renders **17-20 fps** most of the time and **about 15 in crowded
areas**. With frame generation on, that is **30 fps or more on screen**, even in crowds (15 x 2).
The worst we've seen is **about 8 fps** (16 on screen), only during very heavy scenes such as
rings of explosions from the mod menu. Test PC:
RTX 4070 12 GB, i9-13900KF, 16 GB RAM (one stick), 1920x1080, DLSS on.

Measured over five sessions:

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

### Time played

On the test PC (16 GB RAM, 12 GB graphics memory), 30 November to 4 December 2026:

| | |
|---|---|
| Time in the game world | **about 8.5 hours**, from the logs of 82 starts (many were short tests) |
| Longest session | **50 minutes** in the world |
| Longest session with no crash | **45 minutes**, then closed by the player (it did freeze for 10 seconds or more at least once) |
| Story progress | **Chapter 1 beaten**, plus free roam |

### Hitches and slowdowns

| What you see | What we know |
|---|---|
| Stutter when RAM is nearly full | **Cause confirmed.** The game needs more memory than 16 GB of RAM holds, so Windows moves part of it to the drive, which is much slower. The test PC also has a single RAM stick, which is slower than two. Close other programs; more RAM (or two sticks) should help. This is the main stutter on the test PC |
| Slow when looking at the city from far away | **Cause confirmed.** Two programs that draw the lights on distant buildings took about 70 ms of each frame in one test. Not fixed |
| Drops after a teleport or in a new area | Seen. The cause isn't confirmed |
| The picture stops for 10 seconds or more | Seen in 3 of the 5 sessions above. The cause isn't confirmed |

### Crashes and other known problems

| Problem | What we know |
|---|---|
| Crashes from normal play | **None.** Playing the game without the mod menu has not crashed once |
| Crashes from the mod menu | All 26 crashes in these logs came from the **mod menu**: pressing a menu action many times quickly, or teleporting far away in the middle of a fight. Addressed in the newer menu: the player is moved with the game's own teleport, one at a time, and a repeated press runs an action once until it is done. Not yet confirmed in play |
| "Not enough memory" crashes | **Cause confirmed:** memory ran out. None logged since 30 November 2026 |
| A crash inside NVIDIA's DLSS file | In the logs checked, it happened as the game closed or after the picture had already stopped. Not fixed |
| No ray tracing | **Off on purpose.** The game uses its own ray tracing code, written for the console's AMD chip. The emulator runs it without the card's ray tracing hardware. An earlier version ran it at 10-14 fps and used more memory |
| Lighting | An estimate replaces the ray-traced light. Some areas are too dark, and some lights have odd colours |
| Picture errors | Some textures look wrong: colour banding, flat-colour surfaces, blocky clouds and reflections in some scenes |
| Indoors | Indoor places look bland, because the light that should fill them is missing. **Tip:** night looks best. In the mod menu's Weather page, pick a night hour in Time of day, choose Set time, then turn on Hold clock to keep it night |
| Flying on foot (mod menu) | Sometimes 25-35 m/s, sometimes only 1-5 m/s. Not fixed; flying in a vehicle is steadier |

### Visual problems and how we might fix them

How often each one happens is the player's estimate. **None of these fixes has been tested yet.**

| Problem | Likely cause | How we could fix it |
|---|---|---|
| **Beach sand turns black** where you walk | Not known. Maybe the footprint effect, or the material under it, isn't drawn correctly | Record one frame before and one after a step, find the draw that turns black, and check its textures and shader |
| **Some cars are fully green** (about 1 in 100-150) | Not known. Maybe the car's paint colour or texture is missing or read wrongly | Record a frame with a green car and a normal one, and compare their paint colours and textures |
| **Slow loading, and the first 2-3 runs play badly** (seconds to minutes) | The emulator is still preparing and saving shaders, which are small programs that draw the picture | Prepare more of them before the game starts, and show progress. **For now:** let loading finish, and don't delete the cache folder |
| **"Confetti" faces** (about 1 in 100 people) | Not known. Maybe the face texture is put together before all its parts have loaded | Log which parts are missing when it happens, then wait for them or build that face again. The game already waits up to 20 seconds, so a longer wait alone may not help |
| **Blue shine** on polished wood floors, eyes and sunglasses (daytime only) | With ray tracing off, some reflections show the blue sky. Our replacement light covers solid surfaces only, so see-through ones like glasses still show the sky. Why some floors still do isn't known | Extend the replacement light to eyes and glasses, limit how bright the sky reflection can get, and record a frame of an affected floor |
| **Some people look slightly low-poly**, less detailed than the final console version, and very similar to the Leeked gameplay released this year | Not known. Maybe the lighter console setting (Series S), or detailed models loading late | Compare the same person on the Series S and Series X settings, and log which model detail the game asks for. More detail would need more memory |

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
   Compare them with "Your graphics card" in the README and warn me about problems.
   Make sure there are at least 20 GB free for the build and the game's shader cache.
2. Read README.md, "Build VIX-PC.cmd", "Start VIX-PC.cmd", launcher\build.ps1 and
   rust-toolchain.toml. Tell me in a few lines what they do, and stop if something looks unsafe.
3. Check for git, Rust (rustup) and Visual Studio's C++ build tools ("Desktop development
   with C++"). Tell me what is missing and install it only after I say yes.
   Official sources: git-scm.com, rustup.rs, visualstudio.microsoft.com.
4. Get the source: git clone https://github.com/vixworksinc/VIX-PC
   Ask me which folder to use. If the folder already exists, do not overwrite it.
5. Build, from inside the VIX-PC folder:
   cargo build --locked --profile diag -p victory
   powershell -NoProfile -ExecutionPolicy RemoteSigned -File launcher\build.ps1
   The first build takes 5-15 minutes, so run it in the background.
   ("Build VIX-PC.cmd" does the same two steps, but waits for a key press at the end.)
6. If it fails, show me the first real error, explain it, and fix the cause on my PC.
   Do not edit the source code without asking me.
7. Check that target\diag\victory.exe and VIX-PC.exe both exist.
8. Do not start the game yourself. Tell me how to: open VIX-PC.exe, pick my own
   game_scarlett_master.exe the first time, choose options, and press PLAY. Remind me that
   the first start takes a while and must not be interrupted.
9. Tell me about the optional extras in the README (frame generation and DLSS): what each does
   and the official download it needs. Download them only if I say yes.

Finish with a short summary: what was built, where it is, what was installed, and anything
that did not work.
```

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
