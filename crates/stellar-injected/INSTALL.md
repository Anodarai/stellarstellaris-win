# Trying the Rust core in the game

The Rust core (piece D0) replaces the C++ proxy and DLL and the Lua. It only analyses the game,
resolves the functions and logs the turn tick: no feature of the Lua version is there yet
(lexer, databases, profiler, ...), so this is a test of the start-up chain, not a replacement.

## Build

From `crates\`:

```powershell
cmd /c ".\cargo_msvc.cmd stellar-proxy build --release"
```
```powershell
cmd /c ".\cargo_msvc.cmd stellar-injected build --release"
```

Outputs are in `%LOCALAPPDATA%\stellarstellaris\dlltarget\release\`: `version.dll` (the proxy),
`stellar_injected.dll`, and `stellar-loader.exe` (`stellar-loader` crate) for injecting into a
running game instead.

## Install (game closed)

Check the game is not running (`tasklist /fi "imagename eq stellaris.exe"`). Keep copies of the
files you replace (an existing `version.dll` and `stellarstellaris\stellar-injected.dll`).

1. `version.dll` → `<Stellaris>\version.dll`.
2. `stellar_injected.dll` → `<Stellaris>\stellarstellaris\stellar-injected.dll` (note the rename:
   underscore → hyphen).

Uninstall: delete `<Stellaris>\version.dll` (or put the old one back).

The first start analyses the exe (a few seconds) and keeps the result in
`<Stellaris>\stellarstellaris\cache\<md5>.fnx`; later starts take about half a second.

## What to check

The log is `%USERPROFILE%\Documents\Paradox Interactive\Stellaris\logs\stellarstellaris-debug.log`.
In order, expect:

1. `StellarStellaris initialization git hash - ...` and `Base module: 0x...` (DllMain).
2. `stellar-injected <hash> (Rust) at ...` (the init thread started).
3. `... analysed in N s, ... functions, md5 ...`.
4. `resolve: 67 of 72 functions found ...` on 4.6.x (72 or 71 on 4.5.x), then one
   `resolve: X not found` line per missing function (the five listed in `RESOLVE.md` on 4.6).
5. `game: CGameState::HandleTurnTick 0x..., CGameApplication::Update 0x..., CInGameIdler::CheckTick 0x...`
   and `game: g_AllowGlobalGameStateAccess 0x..., g_AllowGetPlayer 0x..., g_CurrentGameState 0x...`.
   On 4.6.1 Steam, minus the `Base module` value, these should be `HandleTurnTick` RVA `0x2ed5d0`,
   gate `0x334d198`, `g_AllowGetPlayer` `0x2a28848`, `g_CurrentGameState` `0x334c990`.
6. `game: turn tick hooked`, then `heartbeat`.
7. After loading a save and unpausing: `tick 1 (...)`, `tick 2`, `tick 3`, each with
   `(= g_CurrentGameState)`; `NOT` there means the game-state global is wrong.
8. On the 1st of each month: `new month <date>: its first tick took N ms, T ticks since the last one
   (skipped by us: 0)`. Skipped ticks above 0 mean a callback held the lock across a tick.

Anything else worth reporting: a `game: cannot hook the turn tick: ...` line, a `game: the gate was
closed ...` line, a panic message, or a crash (with the last log lines).

## Risks

- **`version.dll` may never load** when Windows compatibility layers are active for
  `stellaris.exe`: `AcGenral.dll` then loads System32's `version.dll` first, and our proxy is
  silently ignored (seen by the stellaris project, which uses `winmm.dll` for that reason). If the
  log stays empty, check the exe's Properties → Compatibility, or inject with `stellar-loader.exe`.
- The proxy starts a thread from `DllMain`, like the C++ proxy. The stellaris project saw a crash
  from a thread started this early (the new thread runs the exe's TLS callback before the CRT has
  made its lock). The C++ proxy has done the same without reported trouble, but if the game crashes
  at start-up, this is the first suspect.
- The database pointer handed to tick callbacks is read at `gamestate+0x930` (4.5.2 PDB); it is
  not verified on 4.6. Nothing in the core dereferences it.
- Untested in the game: the hook on `HandleTurnTick` itself was tested only on hand-assembled
  functions (`tests/code_hook.rs`), and the gate handling only offline.
