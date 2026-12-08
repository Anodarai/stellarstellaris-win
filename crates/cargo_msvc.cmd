@echo off
rem cargo_msvc.cmd <crate folder> <cargo args> : cargo in crates\<crate folder> with the MSVC
rem environment (stellar-fnmatch's zstd needs the C compiler). The three DLL crates share one target
rem folder on the local disk.
rem   crates\cargo_msvc.cmd stellar-injected build --release
setlocal
for /f "usebackq tokens=*" %%i in (`"%ProgramFiles(x86)%\Microsoft Visual Studio\Installer\vswhere.exe" -latest -property installationPath`) do set VS=%%i
call "%VS%\VC\Auxiliary\Build\vcvars64.bat" >nul || exit /b 1
set PATH=%USERPROFILE%\.cargo\bin;%PATH%
if not defined CARGO_TARGET_DIR set CARGO_TARGET_DIR=%LOCALAPPDATA%\stellarstellaris\dlltarget
cd /d "%~dp0%~1" || exit /b 1
shift
cargo %1 %2 %3 %4 %5 %6 %7 %8 %9
