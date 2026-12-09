@echo off
rem cargo_msvc.cmd <cargo args> : cargo in this crate with the MSVC environment, which the oracle
rem test's vendored LuaJIT (mlua-sys) needs. Same as sim\cargo_msvc.cmd, with its own target folder.
setlocal
set NoDefaultCurrentDirectoryInExePath=
for /f "usebackq tokens=*" %%i in (`"%ProgramFiles(x86)%\Microsoft Visual Studio\Installer\vswhere.exe" -latest -property installationPath`) do set VS=%%i
call "%VS%\VC\Auxiliary\Build\vcvars64.bat" >nul || exit /b 1
set PATH=%USERPROFILE%\.cargo\bin;%PATH%
if not defined CARGO_TARGET_DIR set CARGO_TARGET_DIR=%LOCALAPPDATA%\stellarstellaris\newgametarget
cd /d "%~dp0" || exit /b 1
cargo %*
