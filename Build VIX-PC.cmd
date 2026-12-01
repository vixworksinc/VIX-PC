@echo off
rem Builds the emulator from this folder's source: target\diag\victory.exe (what "Start VIX-PC.cmd"
rem runs), VIX-PC.exe (the launcher, from launcher\VixPc.cs: nothing prebuilt is shipped) and, with "Build VIX-PC.cmd all", target\timeline\victory.exe too (its memreport/timeline modes).
rem Needs Rust (https://rustup.rs, the "x86_64-pc-windows-msvc" toolchain; rust-toolchain.toml picks the
rem version) and Visual Studio's C++ build tools (rustup's installer offers them). Nothing else is downloaded
rem but the Rust crates listed in Cargo.lock. The first build takes 5-15 minutes.
setlocal
cd /d "%~dp0"
where cargo >nul 2>&1 || (echo Rust is not installed: get it from https://rustup.rs, then run this again. & pause & exit /b 1)
echo Building target\diag\victory.exe ...
cargo build --locked --profile diag -p victory || (echo The build failed. & pause & exit /b 1)
if /i "%~1"=="all" (
  echo Building target\timeline\victory.exe ^(memreport and timeline modes^) ...
  cargo build --locked --profile diag -p victory --features diagnostics --target-dir target\tl || (echo The diagnostics build failed. & pause & exit /b 1)
  if not exist target\timeline mkdir target\timeline
  copy /y target\tl\diag\victory.exe target\timeline\victory.exe >nul
)
echo Building VIX-PC.exe (the launcher) from launcher\VixPc.cs ...
powershell -NoProfile -ExecutionPolicy RemoteSigned -File "%~dp0launcher\build.ps1" || (echo The launcher did not build: run "Start VIX-PC.cmd" instead. )
echo.
echo Built. Start VIX-PC.exe (or "Start VIX-PC.cmd") and pick your own game_scarlett_master.exe.
echo The first start translates the game's shaders before it plays: that takes a while, and only happens once.
pause
