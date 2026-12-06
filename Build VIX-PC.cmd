@echo off
setlocal
rem Rebuilds VIX-PC (larp plus the mod menu) from the source in this folder: target\release\larp.exe.
rem The first time, "Start VIX-PC.cmd" runs "Setup VIX-PC.cmd", which installs what is missing and builds.
rem Needs Rust (rustup.rs, with Visual Studio's C++ build tools) and the Windows SDK's dxc for the replacement shaders.
title Build VIX-PC
pushd "%~dp0"
where cargo >nul 2>nul || (echo Rust is not installed: get it from https://rustup.rs and run this again. & popd & pause & exit /b 1)
echo Building VIX-PC. The first build takes 5-15 minutes...
cargo build --locked --release -p larp
set "RC=%ERRORLEVEL%"
popd
if "%RC%"=="0" (echo Built. Start the game with "Start VIX-PC.cmd".) else (echo The build failed: the first error above says why.)
pause
exit /b %RC%
