@echo off
setlocal
rem VIX-PC's first-time setup: asks before each step, then builds VIX-PC from the source in this folder.
rem   1. Rust and Visual Studio's C++ build tools, if they are missing (installed with winget, Windows' own installer)
rem   2. the build: target\release\larp.exe
rem   3. frame generation on or off (AMD FSR's, any card: about 60 fps on screen from the game's 30)
rem   4. NVIDIA cards: the driver's shader memory raised for the game (prevents "device removed" crashes)
rem The answers are kept in vix-setup.txt; run this again to change them.
title VIX-PC setup
set "VIX_ROOT=%~dp0"
if "%VIX_ROOT:~-1%"=="\" set "VIX_ROOT=%VIX_ROOT:~0,-1%"
pushd "%VIX_ROOT%"
echo.
echo  ==== VIX-PC setup ====
echo  Each step asks first. Press Y for yes, N for no.
echo.

rem The prebuilt download (prebuilt.txt beside this file): larp.exe is already built, so steps 1 and 2 are skipped.
if exist "prebuilt.txt" if exist "target\release\larp.exe" (
  echo  [1/4] [2/4] Prebuilt download: nothing to install or build.
  goto frame_gen
)
rem ---- 1. Build tools ----
if exist "%USERPROFILE%\.cargo\bin\cargo.exe" set "PATH=%USERPROFILE%\.cargo\bin;%PATH%"
set "NEED_RUST="
set "NEED_VS="
where cargo >nul 2>nul || set "NEED_RUST=1"
set "VSWHERE=%ProgramFiles(x86)%\Microsoft Visual Studio\Installer\vswhere.exe"
set "VSPATH="
if exist "%VSWHERE%" for /f "usebackq delims=" %%i in (`"%VSWHERE%" -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath`) do set "VSPATH=%%i"
if not defined VSPATH set "NEED_VS=1"
if not defined NEED_RUST if not defined NEED_VS goto tools_ok
echo  [1/4] Building VIX-PC needs:
if defined NEED_RUST echo         - Rust (rust-lang.org), not found
if defined NEED_VS echo         - Visual Studio's C++ build tools with the Windows SDK (Microsoft, free), not found
echo         Both are free and come from their makers through winget. About 7 GB, 10-30 minutes.
where winget >nul 2>nul || goto no_winget
choice /c YN /m "        Install them now"
if errorlevel 2 goto tools_declined
if defined NEED_VS winget install -e --id Microsoft.VisualStudio.2022.BuildTools --accept-package-agreements --accept-source-agreements --override "--passive --wait --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
if defined NEED_RUST winget install -e --id Rustlang.Rustup --accept-package-agreements --accept-source-agreements
set "PATH=%USERPROFILE%\.cargo\bin;%PATH%"
where cargo >nul 2>nul || (echo  Rust did not install: see the messages above, then run this again. & goto fail)
goto tools_ok
:no_winget
echo  winget is not on this PC: install "App Installer" from the Microsoft Store, or install Rust from
echo  https://rustup.rs (it offers the C++ build tools too), then run this again.
goto fail
:tools_declined
echo  Skipped. Install Rust from https://rustup.rs (it offers the C++ build tools too), then run this again.
goto fail
:tools_ok
echo  [1/4] Build tools: ready.

rem ---- 2. Build ----
echo.
echo  [2/4] Building VIX-PC. The first build takes 5-15 minutes...
cargo build --locked --release -p larp
if errorlevel 1 (echo  The build failed: the first error above says why. & goto fail)
echo  [2/4] Built.

:frame_gen
rem ---- 3. Frame generation ----
echo.
echo  [3/4] Frame generation (AMD FSR, works on any card): makes a picture between each two of the game's,
echo        so about 60 fps on screen from the game's 30. Adds a little input delay. F10 in the game changes it later.
choice /c YN /m "        Turn frame generation on"
if errorlevel 2 (set "FG=0") else (set "FG=1")

rem ---- 4. NVIDIA shader memory ----
echo.
set "NV="
for /f "delims=" %%l in ('target\release\larp.exe nv-profile 2^>nul ^| findstr /i /c:"larp.exe:"') do set "NV=%%l"
if not defined NV (echo  [4/4] No NVIDIA card: nothing to do. & goto save)
echo %NV% | findstr /c:"2048 MiB" /c:"1024 MiB" >nul && (echo  [4/4] NVIDIA shader memory: already raised. & goto save)
echo  [4/4] NVIDIA card: the driver keeps 512 MB for compiled shaders, which this game fills ("device removed" crash).
echo        This raises it for the game only, in the driver's profile for larp.exe. Windows asks for administrator once.
choice /c YN /m "        Raise it now"
if errorlevel 2 (echo  Skipped: run this setup again if the game crashes with "device removed". & goto save)
powershell.exe -NoProfile -Command "$m = 0; Get-ItemProperty 'HKLM:\SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}\0*' -ErrorAction SilentlyContinue | ForEach-Object { $v = $_.'HardwareInformation.qwMemorySize'; if ($v -gt $m) { $m = $v } }; $mb = if ($m -ge 10GB) { 2048 } else { 1024 }; Write-Host ('        ' + $mb + ' MB for this card.'); Start-Process -FilePath (Resolve-Path 'target\release\larp.exe') -ArgumentList 'nv-profile','--mb',$mb,'--exe','game_scarlett_master.exe' -Verb RunAs -Wait"
for /f "delims=" %%l in ('target\release\larp.exe nv-profile 2^>nul ^| findstr /i /c:"larp.exe:"') do set "NV=%%l"
echo %NV% | findstr /c:"2048 MiB" /c:"1024 MiB" >nul && (echo  [4/4] Raised.) || (echo  [4/4] Not raised: Windows' prompt was refused or it failed. Run this setup again to retry.)

:save
> "vix-setup.txt" echo framegen=%FG%
echo.
echo  Setup done. Start the game with "Start VIX-PC.cmd".
popd
if not defined VIX_SETUP_FROM_START pause
exit /b 0

:fail
popd
if not defined VIX_SETUP_FROM_START pause
exit /b 1
