@echo off
setlocal
rem VIX-PC: larp built from source in this folder, plus the F8 mod menu.
rem Series S settings (1080p picture), DLSS upscaling, frame generation 2x (AMD FSR's), VIX-PC's keyboard layout.
rem
rem   game-path.txt   the full path of your own game_scarlett_master.exe (asked for the first time)
rem   dlss\           optional: NVIDIA's nvngx_dlss.dll (see README)
rem   ffx\fg\         optional: AMD's amd_fidelityfx_loader_dx12.dll and amd_fidelityfx_framegeneration_dx12.dll
rem   VIX_RUN         where the shader cache, the copy of your saves and the logs go
rem                   (default %LOCALAPPDATA%\VIX-PC\run; larp refuses a folder inside this one)
rem   VICTORY_MOD_MENU=0   the mod menu and its game hooks left out
title VIX-PC (Series S, 1080p)
set "VIX_ROOT=%~dp0"
if "%VIX_ROOT:~-1%"=="\" set "VIX_ROOT=%VIX_ROOT:~0,-1%"
set "LARP_EXE=%VIX_ROOT%\target\release\larp.exe"
if not exist "%LARP_EXE%" (echo VIX-PC is not built yet: double-click "Build VIX-PC.cmd" first. & pause & exit /b 1)

rem Your game: game-path.txt, or picked once in a file dialog and kept there.
if not exist "%VIX_ROOT%\game-path.txt" (
  echo Pick your own game_scarlett_master.exe in the window that opens.
  powershell.exe -NoProfile -STA -Command "Add-Type -AssemblyName System.Windows.Forms; $d = New-Object System.Windows.Forms.OpenFileDialog; $d.Title = 'Your game_scarlett_master.exe'; $d.Filter = 'game_scarlett_master.exe|game_scarlett_master.exe'; if ($d.ShowDialog() -eq 'OK') { Set-Content -LiteralPath (Join-Path $env:VIX_ROOT 'game-path.txt') -Value $d.FileName -Encoding ASCII }"
)
if not exist "%VIX_ROOT%\game-path.txt" (echo No game picked. & pause & exit /b 1)
set /p "LARP_GAME_EXE="<"%VIX_ROOT%\game-path.txt"
set "LARP_GAME_EXE=%LARP_GAME_EXE:"=%"
if not exist "%LARP_GAME_EXE%" (echo "%LARP_GAME_EXE%" is not there: fix or delete game-path.txt. & pause & exit /b 1)

rem Cache, data and logs, outside the source folder.
if not defined VIX_RUN set "VIX_RUN=%LOCALAPPDATA%\VIX-PC\run"
if not exist "%VIX_RUN%\logs" mkdir "%VIX_RUN%\logs"
set "LARP_CACHE_DIR=%VIX_RUN%\cache"
set "LARP_DATA_DIR=%VIX_RUN%\data"
set "LARP_SHADER_REPLACE=%VIX_ROOT%\target\shader-replace"

rem Optional DLLs: DLSS upscaling, and AMD FSR frame generation (2x on the 30 fps cap: 60 on screen).
if exist "%VIX_ROOT%\dlss\nvngx_dlss.dll" set "LARP_DLSS_PATH=%VIX_ROOT%\dlss"
if exist "%VIX_ROOT%\ffx\fg\amd_fidelityfx_loader_dx12.dll" (
  set "LARP_FSR_PATH=%VIX_ROOT%\ffx\fg"
) else (
  echo Frame generation by FSR is off: its DLLs are not in "%VIX_ROOT%\ffx\fg" ^(see README^).
)

rem Keyboard and mouse with VIX-PC's keys: copied to the run folder once, then that copy is the one to edit.
set "LARP_CONTROLS=mnk"
set "LARP_PROMPTS=keys"
set "LARP_MOUSE_CAMERA=direct"
set "LARP_KEYBOARD_DRIVING=1"
set "LARP_CONTROLS_INI=%VIX_RUN%\controls.ini"
if not exist "%LARP_CONTROLS_INI%" copy /y "%VIX_ROOT%\vix-pc-controls.ini" "%LARP_CONTROLS_INI%" >nul
set "LARP_DISPLAY_MODE=windowed"
set "LARP_PRELOAD_THREADS=high"

echo Starting VIX-PC (Series S: 1080p picture, DLSS, frame generation 2x)...
echo In game: F8 = mod menu, F10 = settings, F9 = overlay, F7 = first person, Alt+Enter = fullscreen or window
echo The first start prepares the game's shaders: wait for the count at the top to reach 100%%; input is held until then.
pushd "%VIX_ROOT%"
powershell.exe -NoProfile -ExecutionPolicy Bypass -Command "$log = Join-Path (Join-Path $env:VIX_RUN 'logs') ('vix-pc-{0:yyyyMMdd-HHmmss}.log' -f (Get-Date)); Write-Host ('Log: ' + $log); & $env:LARP_EXE run $env:LARP_GAME_EXE --console series-s --execute 2>&1 | Tee-Object -FilePath $log; exit $LASTEXITCODE"
set "RC=%ERRORLEVEL%"
popd
if not "%RC%"=="0" pause
exit /b %RC%
