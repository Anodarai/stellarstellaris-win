@echo off
rem cargo_msvc.cmd <cargo args> : cargo in this crate with the MSVC environment (the `lua` feature's
rem vendored LuaJIT needs it). Same as sim\cargo_msvc.cmd, with its own target folder.
setlocal
set NoDefaultCurrentDirectoryInExePath=
for /f "usebackq tokens=*" %%i in (`"%ProgramFiles(x86)%\Microsoft Visual Studio\Installer\vswhere.exe" -latest -property installationPath`) do set VS=%%i
call "%VS%\VC\Auxiliary\Build\vcvars64.bat" >nul || exit /b 1
set PATH=%USERPROFILE%\.cargo\bin;%PATH%
if not defined CARGO_TARGET_DIR set CARGO_TARGET_DIR=%LOCALAPPDATA%\stellarstellaris\scripttarget
cd /d "%~dp0" || exit /b 1
cargo %*
