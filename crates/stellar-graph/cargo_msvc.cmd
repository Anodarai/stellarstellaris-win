@echo off
rem cargo_msvc.cmd <cargo args> : cargo in this crate with the MSVC environment, which the vendored
rem LuaJIT of the oracle tests (mlua-sys, a dev-dependency) needs. Build mlua-sys with -j 1.
rem   set STELLARIS_DIR=H:\SteamLibrary\steamapps\common\Stellaris
rem   crates\stellar-graph\cargo_msvc.cmd test --release -j 1
setlocal
set NoDefaultCurrentDirectoryInExePath=
for /f "usebackq tokens=*" %%i in (`"%ProgramFiles(x86)%\Microsoft Visual Studio\Installer\vswhere.exe" -latest -property installationPath`) do set VS=%%i
call "%VS%\VC\Auxiliary\Build\vcvars64.bat" >nul || exit /b 1
set PATH=%USERPROFILE%\.cargo\bin;%PATH%
if not defined CARGO_TARGET_DIR set CARGO_TARGET_DIR=%LOCALAPPDATA%\stellarstellaris\graphtarget
cd /d "%~dp0" || exit /b 1
cargo %*
