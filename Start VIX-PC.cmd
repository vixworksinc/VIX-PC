@echo off
rem VIX-PC: Vice-Tay (TaynanGT/Vice-Tay 791648b) with VIX-PC's fixes, built here from source, for this PC:
rem RTX 4070 12 GB, i9-13900KF, 16 GB RAM. Put the full path of your game_scarlett_master.exe in game-path.txt
rem next to this file (one line), or set GAME_EXE before starting it.
rem Its own launcher (scripts\play.ps1) with:
rem   -Console series-s   the lighter console profile its measurements use
rem   -Machine 4070       its RTX 4070 preset (worker counts, card budgets for shader buffers)
rem   plus the RAM settings of its 16 GB preset (docs\laptop-16gb.md):
rem     VICTORY_DSTORAGE_IO=direct     game files read past Windows' file cache (gigabytes of RAM)
rem     VICTORY_WORKING_SET_MB         a ceiling on the game's own RAM: total RAM - 11.6 GB, at least 3 GB
rem     VICTORY_INPLACE=2              title buffers used in place, not copied
rem     VICTORY_WINDOW_KB=64 + TAILS   copies of game memory cut to what is read
rem     (not its VICTORY_LEVELS_ON_DEMAND=1: on a full card the levels without memory read as zeros, black
rem      patches on clothes; Vice-Tay's default and its 4070 preset leave it off)
rem   and VICTORY_OUTPUT=1920x1080: the game is told this screen's size, not 4K.
rem   Workers for this 24-core CPU, not the preset's 8-core one: 8 pipeline workers (its own default
rem   with limited RAM; the preset's 3 left 880 pipelines waiting and the picture frozen on the
rem   first run), and the 4090 preset's 12/8/6 list, memory and landing threads.
rem Options: Start VIX-PC.cmd safe   (its -Safe: without the newest, faster ways)
rem          Start VIX-PC.cmd dlss   (NVIDIA DLSS quality instead of the game's own upscaler)
rem          Start VIX-PC.cmd dlssfast (DLSS balanced: draws about 87% as wide and tall as dlss, faster in the city)
rem          Start VIX-PC.cmd window (a window instead of full screen)
rem          Start VIX-PC.cmd 720    (the game is told a 1280x720 screen: it draws about 480p inside and scales up;
rem                                       fewer pixels for the card, a softer picture)
rem          Start VIX-PC.cmd 4k     (the game is told a 3840x2160 screen: about 1440p inside, sharper,
rem                                       more work for the card and more of its memory: slower)
rem          Start VIX-PC.cmd brighter (bounce light floor 1.0 of the room's average light, not 0.6)
rem          Start VIX-PC.cmd shade    (corner and crease darkening back on; off by default since it
rem                                       blacked out floors and ceilings: VICTORY_AMBIENT_SHADE)
rem          Start VIX-PC.cmd fast     (the 4070 preset's 2.5 GB of card memory held for game buffers
rem                                       ahead of textures again: maybe faster, textures can go missing)
rem          Start VIX-PC.cmd more     (the game may keep 6 GB of its memory in RAM instead of ~4.5: its texture
rem                                       streaming pages less; a test for low-detail faces, RAM runs fuller)
rem          Start VIX-PC.cmd record (frame recorder ready: double-click 'Record frame now.cmd' to save the frame on
rem                                     screen, about 5 GB in %~dp0captures, for replaying it without the game;
rem                                     title buffers are copied, not used in place, so the replay can make them again)
rem          Start VIX-PC.cmd bigwin  (copies of game memory on Vice-Tay's 4 MB grid: more RAM; tried for the water squares, no change)
rem          Start VIX-PC.cmd waterlight (runs the water's tiled light again: green water with dark blocks, ~15 ms slower)
rem          Start VIX-PC.cmd times  (logs the card's time per game program every 5 s: VICTORY_PASS_TIMES=1;
rem                                     for finding what costs the most, a little slower while on)
rem          Start VIX-PC.cmd walk   (rays walk the never-built structures as before, instead of missing;
rem                                     also leaves the light probes' ray activation out, as before)
rem With rays missing, the light probes' rays are activated (VICTORY_ACTIVATE_RAYS=1): they end in the
rem game's fallback light, not the probes' stale memory (blocks on the water, magenta patches).
rem Textures may use 95% of the card (VICTORY_TEXTURE_ROOM_PERCENT; 90 left ~2,300 waiting at low
rem detail); the 97% line keeps the card from going over.
rem (Tried and dropped: card room for screen buffers 2 GB instead of 3: the card filled to its line and
rem face bakes and walls went black or to static.)
rem Rays miss (VICTORY_RAYS_MISS, VIX-PC, added to Vice-Tay's code; on while ray tracing is off): every ray
rem ends as a miss, so the game's own fallbacks light it (sky, screen-space reflections, probes) instead of
rem garbage memory: the black blocks, magenta and rainbow patches in reflections.
rem Brightness: with ray tracing off the game's bounced light is black; Vice-Tay puts an estimate of
rem it there (VICTORY_AMBIENT; its launcher uses 0.8: dark). This one uses 1.6 and a floor:
rem VICTORY_AMBIENT_FLOOR (VIX-PC, added to Vice-Tay's code): every point gets at least this share of the
rem room's average light (its windows and lamps), so floors, ceilings and lamp-lit rooms are not black.
rem Textures get the card first (VICTORY_CARD_RESERVE_BUDGETS=0): with the preset's reservation the card
rem had no room for them (rooms without textures, faces black but the eyes and mouth).
rem VICTORY_AMBIENT_AIR=1.5: the air indoors scatters at most 1.5x the light around it (off, the sky's
rem light stays in it: the orange/brown haze in rooms). VICTORY_BAKE_TEXTURES_MS=20000: skin bakes wait
rem up to 20 s for their textures (1.5 s: faces black except the eyes and mouth; cgbj's fix).
rem Stats panel at 55% of its size (VICTORY_PANEL_SIZE, added by VIX-PC; F3 hides it).
rem Water (from trustno1-coder/VIctory-NVIDIA 35c1560, GPL-3.0): the water's two tiled light programs
rem (water_shading:CS_TransmissionVolumetrics_Tiled 5dc3b25986622949, _Tiled_LocalLights 6f225b641c5b0708)
rem translate for 32-lane cards only in the wave-wide form, which leaves whole tiles of water dark; they are
rem skipped (VICTORY_SKIP_PIPELINES): no blocks, darker bluer water, ~15 ms of the card a frame saved.
rem Also skipped (from VIctory-NVIDIA 672442b): the decal heap's defragmentation, vfx_triangleClip:CS_DefragHeap_ComputeRelocations
rem 02384a60fda6f2d0 (11.85 ms of the card a frame on 32-lane cards; frame 51 -> 45 ms there), and the heat-haze pass
rem scattering_transmittance_system:CS_IndirectApplyDiffusionInScattering_HeatHaze 731a39171b568298 (smeared blocks).
rem VICTORY_EARLY_DEPTH=1 (VIctory-NVIDIA 41b4a05; in Vice-Tay, off by default): pixel programs keep the console's
rem early depth test, so glass behind a character no longer writes its depth over theirs.
rem VICTORY_LANE_CORE=1: the thread that prepares each frame for the card (the one a frame waits for) gets a fast
rem core of its own, shared with nothing else of the game. Off: it lowered fps here (27 Nov); 'lane' turns it on.
rem VICTORY_AMBIENT_SPECULAR=1 (VIctory-NVIDIA 2db59d4/9f6fb77): reflections whose rays find nothing take the room's
rem light along the reflected direction, not the sky's (no sky-blue floors and glowing eyes indoors); water keeps the sky.
rem 'skyreflect' turns it off.
rem The diffuse light stand-in now finds its depth (it never ran before 27 Nov evening): VIctory-NVIDIA's tested
rem VICTORY_AMBIENT=0.8, no floor, creases on; 'oldlight' sets the earlier 1.6 / floor 0.6 / no creases.
rem VICTORY_AMBIENT_SHADE=1.8,1.2: deeper and wider contact shadows (strength, metres) under furniture and in corners
rem of the light stand-in; 'softshade' gives the lighter 1,0.6.
rem timeline: the diagnostics build (target\timeline) records three frames each at 100, 125 and 150 seconds into
rem logs\timeline*.json/.txt: every thread's work and waits, for finding what holds the frame up. Slower while it runs.
rem VICTORY_READBACK_POOL=1 (64 MB): buffers for textures read back to the game are reused, not made and freed each
rem time (100-166 ms a second of making them on main roads, single ones up to 104 ms). 'nopool' turns it off.
rem VICTORY_WINDOWS_BAR_MB=3072: windows of game memory in the card's memory, written by the CPU through the bus (Resizable BAR,
rem on here: BAR1 16 GB): no copy of them in RAM, nothing to send or compare each frame. 'nobar' turns it off.
rem VICTORY_TEXTURE_STAGE_MB=32 on PCs under 24 GB ('stage48' gives 48, which added ~5 fps in the city): texture uploads staged per frame (was 128 MB); entering the city the staging held
rem ~1 GB more locked RAM and page faults went 7x (7-9 fps). 'fullstage' gives back the built-in amount.
rem The game's working set: RAM - 9 GB (about 7.2 GB on 16 GB; 'bigws' RAM - 7.8 GB measured worse: 0.6 GB free, 5,600 pages a second from disk; memory compression is on here; was RAM - 11.6 GB while the card's shared memory
rem held 5-6 GB of RAM, now 2.5 GB with the BAR windows). 'smallws' gives the earlier ceiling.
rem VICTORY_SUBMIT_FRAMES=2, VICTORY_SUBMIT_DEPTH=128: the game may record the next frame while ours is still being prepared
rem and sent (1: it waited about 100 ms a frame at each present on main roads). 'noahead' gives back 1 and 64.
rem default (noredirect turns it off): VICTORY_PLACED_ORDER=1 + VICTORY_PLACED_FILL_REDIRECT=1: a constants fill behind a copy at its place in a list reads
rem   that copy's source on the card instead of the whole submission waiting for the card (up to 34 ms a frame in the city).
rem noxwatch: large XMemAlloc blocks from the heap again, unwatched (as before 2026-11-28: a 21 MB buffer copied whole twice a frame).
rem default since 2026-11-28 (tails: as before): a window asked for without a length is its whole 4 MiB cell, not the cell's tail from the ask on, so the asks after it in
rem   the cell share it. At the world load 1.0 GB of windows held twice against 1.6, free RAM at least 468 MB against 333. win1m tested 2026-11-28: no better (2.9 GB of windows over 1.8 GB against 2.6 over 1.55 on 64 KiB).
rem win256 / win1m: windows of game memory cut on a 256 KiB / 1 MiB grid, not 64 KiB: overlapping asks share a window (memreport of
rem   2026-11-28: 2,935 MB of windows over 1,292 MB of game memory at the world load, spilling past the card's 2,560 MB for them).
rem port1: (tested 2026-11-28: the card went from ~0 to 90 ms a frame reading that heap over the bus; 7-14 fps, stutters)
rem port1: renderer port 1, the game's 32-bit graphics heap (its constants, the 174 MB buffer) read by the card where the game wrote it:
rem   nothing copied up, compared or merged back for it, no waits for flights to read it. More card time over the bus, much less CPU.
rem The game's memory also has a soft floor 2 GB under its ceiling (VICTORY_WORKING_SET_FLOOR_MB): under RAM pressure Windows
rem   trims other programs first instead of taking GBs of the game's at once (a 7.2 -> 4.6 GB cut was the worst hitch). 'nofloor': as before.
rem memlog: the memory and paging log (logs\run-*.csv, every 5 s) in a normal run, without the memreport build's slowdown.
rem memreport: the diagnostics build without the timeline: its log has what holds the RAM every few seconds (about 20% slower).
rem VICTORY_WIDE_THREADS=10, VICTORY_WIDE_SPIN=100: 10 helper threads (was 6 at most) for the submitting thread's refreshes,
rem fills and texture updates, kept awake 100 us for the next job instead of a 50 us+ wake-up. 'nowide' gives back 6 and 0.
rem VICTORY_WC_NO_BACK=1 (MIN_KB=1024): what shaders write into big write-combined game memory stays on the card, not compared
rem and copied back each frame (VIctory-NVIDIA). 'nowc' turns it off. VICTORY_HELPER_PRIORITY=1: the helper threads the
rem submitting thread waits on run above normal priority. 'noprio' turns it off.
rem VICTORY_PORT_GUARD=1 (renderer port #6): the game's write faults and our refreshes share the write trackers' lock, each
rem claiming only its own blocks (all threads waited 91 ms a frame for that one lock). 'noguardport' turns it off.
rem VICTORY_PLACED_ORDER=1: a submission with a copy at its place in a list that a step done on the card reads behind is cut
rem after that copy, instead of all of it waiting ~150 ms for the flights to land (0.3 a frame while driving). Measured worse:
rem off by default, 'placed' turns it on.
rem VICTORY_FRAME_INTERVAL_MS=0 with VICTORY_TITLE_FPS=30: our frame clock never makes the title sleep to a tick (it slept 11% of
rem its present thread's time); the title's own limiter keeps it at 30 at most. 'pace' gives back our 30 Hz clock.
rem VICTORY_ALLOCATOR_TRIM=1, VICTORY_BUDGET_PACK=1: command memory grown once is given back after 30 s, and the small
rem per-list buffers share 64 KB blocks (VIctory-NVIDIA). 'nomemtrim' turns both off. 'evict' adds VICTORY_SLOT_EVICT=1:
rem idle textures are let go when the card is over 85% full (untested; may make textures pop back in).
rem sample: where the submitting and relay threads spend their time, 1000 times a second, into logs\sample.txt (normal build).
rem VICTORY_TITLE_FAST_CORES=1: the game's own threads are asked to run on the i9's P-cores, as ours are (they were left
rem to Windows, which can put them on the E-cores). Off: no faster in the test (27 Nov); 'titlefast' turns it on.
rem Options: nopad (PlayStation pads off), bigpanel (the whole stats panel instead of the small bar; F3 hides either), times (per-shader card times: SLOWS the game a lot, for measuring only).
rem The first start translates the game's shaders before it launches: that takes a while.
setlocal
cd /d "%~dp0"
if not defined GAME_EXE if exist game-path.txt set /p GAME_EXE=<game-path.txt
if not exist "%GAME_EXE%" (echo Start VIX-PC.exe and pick your game_scarlett_master.exe, or put its full path in game-path.txt next to this file. & pause & exit /b 1)
set "AMB=0.8"
set "FLOOR=0"
set "RESERVE=0"
set "SHADE=1.8,1.2"
set "DS4=1"
set "COMPACT=1"
set "LANE=0"
set "SPEC=1"
set "RBPOOL=1"
set "BAR=3072"
set "WSGAP=9000"
set "WSFLOOR="
set "AHEAD=2"
set "DEPTH=128"
set "WIDE=10"
set "SPIN=100"
set "TFAST=0"
set "WCNB=1"
set "PRIO=1"
set "GPORT=1"
set "PLACED=1"
set "O_UI= VICTORY_UI_PLANE='0'; VICTORY_UI_VIEWBOX='1';"
set "O_PACE= VICTORY_FRAME_INTERVAL_MS='0'; VICTORY_TITLE_FPS='30';"
set "MEMTRIM=1"
rem Phone calls: the voice goes through the console's audio filter (convolution), else unfiltered; nophone: silent as before.
set "DSPCONV=1"
set "EVICT=0"
set "MISS="
set "ACTIVATE=1"
set "RESOLVE=0"
set "WSMB="
set "TIMES=0"
set "O_TL="
set "O_SAMPLE="
set "O_RT="
set "STAGE=48"
set "O_PANEL= -NoPanel"
set "O_FG= -FrameGen"
set "O_FGDIR="
set "BAR=2560"
rem This PC's graphics card, its memory and the RAM pick the profile (scripts\hardware.ps1; run it alone to see
rem what it finds): the maker's settings (NVIDIA: the RTX 4070 preset, AMD: the RX 7900 XTX one), how much card
rem memory the copies of game memory get, and below 10 GB a picture drawn smaller and scaled up by the game.
rem Under Wine/Proton (Linux) the extra write tracking and frame generation are off.
for /f "usebackq delims=" %%L in (`powershell -NoProfile -ExecutionPolicy RemoteSigned -File "%~dp0scripts\hardware.ps1" -Cmd`) do %%L
if not defined HW_MACHINE set "HW_MACHINE=auto"
if not defined HW_THIN (set "HW_THIN=8" & set "HW_UNDER=6" & set "HW_LAND=4" & set "HW_PIPE=4")
if defined HW_BAR set "BAR=%HW_BAR%"
set "O_HW="
if /i "%HW_VENDOR%"=="nvidia" set "O_HW= VICTORY_CARD_BUFFERS_MB='%HW_BUFFERS%'; VICTORY_CARD_WINDOWS_MB='%HW_WINDOWS%';"
if defined HW_SCALE set "O_HW=%O_HW% VICTORY_UPSCALER='6'; VICTORY_RENDER_SCALE='%HW_SCALE%';"
if "%HW_WINE%"=="1" set "O_HW=%O_HW% VICTORY_TITLE_WRITE_WATCH='0'; VICTORY_XMEM_WATCH_MIN_KB='0';"
if "%HW_WINE%"=="1" set "O_FG=" & set "O_FGDIR="
set "O_BUILD="
set "O_PORT= VICTORY_PLACED_FILL_REDIRECT='1';"
set "RECORD="
set "INPLACE=2"
set "O_BATCH="
set "OUTRES=1920x1080"
set "O_SKIP= VICTORY_SKIP_PIPELINES='5dc3b25986622949,6f225b641c5b0708,02384a60fda6f2d0,731a39171b568298'; VICTORY_EARLY_DEPTH='1';"
set "WINKB=64"
set "WINTAILS=0"
set "O_AB="
set "O_SAVE="
set "O_CARD="
for %%a in (%*) do (
  if /i "%%a"=="safe" set "O_SAFE= -Safe"
  if /i "%%a"=="dlss" set "O_DLSS= -Dlss quality"
  if /i "%%a"=="dlssfast" set "O_DLSS= -Dlss balanced"
  if /i "%%a"=="window" set "O_WIN= -Windowed"
  if /i "%%a"=="720" set "OUTRES=1280x720"
  if /i "%%a"=="4k" set "OUTRES=3840x2160"
  if /i "%%a"=="brighter" set "FLOOR=1.0"
  if /i "%%a"=="softshade" set "SHADE=1,0.6"
  if /i "%%a"=="oldlight" set "AMB=1.6" & set "FLOOR=0.6" & set "SHADE=0,0.6"
  if /i "%%a"=="fast" set "RESERVE=1"
  if /i "%%a"=="fps" set "O_PANEL="
  if /i "%%a"=="fullstage" set "STAGE="
  if /i "%%a"=="stage48" set "STAGE=48"
  if /i "%%a"=="more" set "WSMB=6144"
  if /i "%%a"=="times" set "TIMES=1"
  if /i "%%a"=="timeline" set "O_BUILD= -Build timeline" & set "O_TL= VICTORY_TIMELINE='80+95+110+125+140,4,%~dp0logs\timeline.json';"
  if /i "%%a"=="waterlight" set "O_SKIP= VICTORY_SKIP_PIPELINES='02384a60fda6f2d0,731a39171b568298'; VICTORY_EARLY_DEPTH='1';"
  if /i "%%a"=="noxwatch" set "O_PORT=%O_PORT% VICTORY_XMEM_WATCH_MIN_KB='0'; VICTORY_TITLE_WRITE_WATCH='0';"
  if /i "%%a"=="tails" set "WINTAILS=1"
  if /i "%%a"=="win256" set "WINKB=256"
  if /i "%%a"=="win1m" set "WINKB=1024"
  if /i "%%a"=="bigwin" set "WINKB=4096" & set "WINTAILS=0"
  if /i "%%a"=="record" set "RECORD=%~dp0captures" & set "INPLACE=0"
  if /i "%%a"=="walk" set "MISS=0" & set "ACTIVATE=0"
  if /i "%%a"=="nopad" set "DS4=0"
  if /i "%%a"=="bigpanel" set "COMPACT=0"
  if /i "%%a"=="lane" set "LANE=1"
  if /i "%%a"=="skyreflect" set "SPEC=0"
  if /i "%%a"=="nopool" set "RBPOOL=0"
  if /i "%%a"=="nobar" set "BAR=0"
  if /i "%%a"=="smallws" set "WSGAP=11624"
  if /i "%%a"=="midws" set "WSGAP=10000"
  if /i "%%a"=="bigws" set "WSGAP=7800"
  if /i "%%a"=="noahead" set "AHEAD=1" & set "DEPTH=64"
  if /i "%%a"=="nofloor" set "WSFLOOR=0"
  if /i "%%a"=="memlog" set "MEMSAMPLE=1"
  if /i "%%a"=="memreport" set "O_BUILD= -Build timeline" & set "MEMSAMPLE=1"
  if /i "%%a"=="nowide" set "WIDE=0" & set "SPIN=0"
  if /i "%%a"=="titlefast" set "TFAST=1"
  if /i "%%a"=="nowc" set "WCNB=0"
  if /i "%%a"=="skipa" set "SKA=1"
  if /i "%%a"=="skipb" set "SKB=1"
  if /i "%%a"=="aba" set "O_AB= VICTORY_AB_SKIP='a09dcf112c9345a7';"
  if /i "%%a"=="abb" set "O_AB= VICTORY_AB_SKIP='b611cae927f41d36';"
  if /i "%%a"=="ab" set "O_AB= VICTORY_AB_SKIP='a09dcf112c9345a7,b611cae927f41d36';"
  if /i "%%a"=="diagbuild" set "O_BUILD= -Build timeline"
  if /i "%%a"=="shadersave" set "O_SAVE= VICTORY_SHADER_SAVE='%~dp0logs\shaders';"
  if /i "%%a"=="cardall" set "O_CARD= VICTORY_CARD_ALL='1'; VICTORY_CARD_BUFFERS_MIN_KB='4'; VICTORY_CARD_BUFFERS_MB='3072';"
  if /i "%%a"=="noprio" set "PRIO=0"
  if /i "%%a"=="noguardport" set "GPORT=0"
  if /i "%%a"=="placed" set "PLACED=1"
  if /i "%%a"=="noredirect" set "PLACED=0" & set "O_PORT="
  if /i "%%a"=="port1" set "O_PORT=%O_PORT% VICTORY_PORT_CONSTANTS='1';"
  if /i "%%a"=="uiplane" set "O_UI="
  if /i "%%a"=="pace" set "O_PACE="
  if /i "%%a"=="nomemtrim" set "MEMTRIM=0"
  if /i "%%a"=="nophone" set "DSPCONV=0"
  if /i "%%a"=="evict" set "EVICT=1"
  if /i "%%a"=="noframegen" set "O_FG=" & set /a "BAR+=512" >nul & set "O_FGDIR="
  if /i "%%a"=="sample" set "O_SAMPLE= VICTORY_SAMPLE='%~dp0logs\sample.txt'; VICTORY_SAMPLE_AFTER_S='120';"
  if /i "%%a"=="sampleall" set "O_SAMPLE= VICTORY_SAMPLE='%~dp0logs\sample.txt'; VICTORY_SAMPLE_ALL='1'; VICTORY_SAMPLE_AFTER_S='120';"
  if /i "%%a"=="nolane" set "LANE=0"
)
rem Tests: skipa / skipb leave out the two programs that took most of the card in the city (pass times, 2026-12-01).
rem          aba / abb / ab: the same programs left out until F7 in the game brings them back (F7 again: out again).
if defined SKA set "O_SKIP=%O_SKIP:'; VICTORY_EARLY=,a09dcf112c9345a7'; VICTORY_EARLY%"
if defined SKB set "O_SKIP=%O_SKIP:'; VICTORY_EARLY=,b611cae927f41d36'; VICTORY_EARLY%"
rem cardall: every title buffer copy on the card (VICTORY_CARD_ALL), up to 3 GB; the hardware profile's own cap is renamed out of the way.
if defined O_CARD set "O_HW=%O_HW:VICTORY_CARD_BUFFERS_MB=VICTORY_CARD_BUFFERS_MB_PROFILE%"
rem Frame generation's DLLs: ffx\fg in this folder (they come with it).
set "FGDIR="
if exist "%~dp0ffx\fg\amd_fidelityfx_loader_dx12.dll" set "FGDIR=%~dp0ffx\fg"
if defined O_FG if not defined FGDIR echo Frame generation is OFF: its DLLs are not in "%~dp0ffx\fg". Frame generation is optional: see the README for AMD's official DLLs.
if defined O_FG if not defined FGDIR (set "O_FG=" & set "O_FGDIR=" & set /a "BAR+=512" >nul)
if defined O_FG set "O_FGDIR= VICTORY_FFX_FG_DIR='%FGDIR%';"
rem DLSS (the dlss option): NVIDIA's nvngx_dlss.dll in "dlss" next to this script, found by itself;
rem without it the launch would end at NVIDIA's startup, so the option is dropped with a note.
if defined O_DLSS if not exist "%~dp0dlss\nvngx_dlss.dll" (echo DLSS is OFF: put NVIDIA's nvngx_dlss.dll in "%~dp0dlss" ^(see README.md^). & set "O_DLSS=")
set "O_DLSSDIR="
if defined O_DLSS set "O_DLSSDIR= VICTORY_DLSS_DIR='%~dp0dlss';"
set "EXTRA=%O_SAFE%%O_DLSS%%O_WIN%%O_RT%%O_BUILD%%O_FG%%O_PANEL%"
if not exist logs mkdir logs
if not exist "%~dp0target\diag\victory.exe" (echo The emulator is not built yet. Run "Build VIX-PC.cmd" first ^(see README.md^). & pause & exit /b 1)
echo.
powershell -NoProfile -ExecutionPolicy RemoteSigned -File "%~dp0scripts\hardware.ps1"
echo.
for /f %%t in ('powershell -NoProfile -Command "Get-Date -Format yyyyMMdd-HHmmss"') do set "STAMP=%%t"
echo Starting VIX-PC; log: "%~dp0logs\run-%STAMP%.log"
if defined MEMSAMPLE if exist "%~dp0tools\memsample.ps1" start "memory sampler" powershell -NoProfile -ExecutionPolicy RemoteSigned -File "%~dp0tools\memsample.ps1" -Out "%~dp0logs\run-%STAMP%.csv"
powershell -NoProfile -ExecutionPolicy RemoteSigned -Command "$ws = [string][math]::Max(3072, [int64]((Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory / 1MB) - %WSGAP%); if ('%WSMB%' -ne '') { $ws = '%WSMB%' }; $floor = if ('%WSFLOOR%' -eq '0') { '0' } else { [string]([int64]$ws - 2048) }; $stage = if (((Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory / 1GB) -lt 24) { '%STAGE%' } else { '' }; & { & '%~dp0scripts\play.ps1' -Exe '%GAME_EXE%' -Console series-s -Machine %HW_MACHINE% %EXTRA% -More @{ VICTORY_LOG='info'; VICTORY_AMBIENT='%AMB%'; VICTORY_AMBIENT_FLOOR='%FLOOR%'; VICTORY_AMBIENT_SHADE='%SHADE%'; VICTORY_RAYS_MISS='%MISS%'; VICTORY_ACTIVATE_RAYS='%ACTIVATE%'; VICTORY_RT_RESOLVE='%RESOLVE%'; VICTORY_PASS_TIMES='%TIMES%';%O_BATCH%%O_PACE%%O_UI%%O_SKIP%%O_PORT%%O_HW%%O_TL%%O_SAMPLE%%O_FGDIR%%O_DLSSDIR%%O_AB%%O_SAVE%%O_CARD% VICTORY_RECORD='%RECORD%'; VICTORY_TEXTURE_ROOM_PERCENT='95'; VICTORY_CARD_RESERVE_BUDGETS='%RESERVE%'; VICTORY_AMBIENT_AIR='1.5'; VICTORY_BAKE_TEXTURES_MS='20000'; VICTORY_PIPELINE_WORKERS='%HW_PIPE%'; VICTORY_THIN_THREADS='%HW_THIN%'; VICTORY_UNDER_THREADS='%HW_UNDER%'; VICTORY_LAND_THREADS='%HW_LAND%'; VICTORY_DSTORAGE_IO='direct'; VICTORY_DSP_CONVOLUTION='%DSPCONV%'; VICTORY_DSP_MONO_PASSTHROUGH='%DSPCONV%'; VICTORY_WORKING_SET_MB=$ws; VICTORY_WORKING_SET_FLOOR_MB=$floor; VICTORY_TEXTURE_STAGE_MB=$stage; VICTORY_INPLACE='%INPLACE%'; VICTORY_WINDOW_KB='%WINKB%'; VICTORY_WINDOW_TAILS='%WINTAILS%'; VICTORY_LEVELS_ON_DEMAND='0'; VICTORY_OUTPUT='%OUTRES%'; VICTORY_PANEL_SIZE='55'; VICTORY_PANEL_COMPACT='%COMPACT%'; VICTORY_LANE_CORE='%LANE%'; VICTORY_AMBIENT_SPECULAR='%SPEC%'; VICTORY_READBACK_POOL='%RBPOOL%'; VICTORY_READBACK_POOL_MB='64'; VICTORY_WINDOWS_BAR_MB='%BAR%'; VICTORY_SUBMIT_FRAMES='%AHEAD%'; VICTORY_SUBMIT_DEPTH='%DEPTH%'; VICTORY_WIDE_THREADS='%WIDE%'; VICTORY_WIDE_SPIN='%SPIN%'; VICTORY_TITLE_FAST_CORES='%TFAST%'; VICTORY_WC_NO_BACK='%WCNB%'; VICTORY_WC_NO_BACK_MIN_KB='1024'; VICTORY_HELPER_PRIORITY='%PRIO%'; VICTORY_PORT_GUARD='%GPORT%'; VICTORY_PLACED_ORDER='%PLACED%'; VICTORY_ALLOCATOR_TRIM='%MEMTRIM%'; VICTORY_BUDGET_PACK='%MEMTRIM%'; VICTORY_SLOT_EVICT='%EVICT%'; VICTORY_KBM_PC='1'; VICTORY_DUALSHOCK4='%DS4%' } } 2>&1 | ForEach-Object { \"$_\" } | Tee-Object -FilePath '%~dp0logs\run-%STAMP%.log'; exit $LASTEXITCODE"
echo Exited with code %ERRORLEVEL%. Log: "%~dp0logs\run-%STAMP%.log"
pause
