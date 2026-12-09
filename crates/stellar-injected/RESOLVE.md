# Offline resolution on every build

`stellar-resolve` (`src/bin/stellar-resolve.rs`) runs, for each exe, the same analysis,
resolution bundle and turn-tick locator as the DLL does in the game, without the game. Run on
2026-12-09 against every exe in `H:\dev\stellaris\executables\`:

```powershell
$x="H:\dev\stellaris\executables"; & "$env:LOCALAPPDATA\stellarstellaris\dlltarget\release\stellar-resolve.exe" --cache "$env:LOCALAPPDATA\stellarstellaris\fnmatch-cache" --pdb "$x\stellaris_452_gog.exe=$x\stellaris_452_gog.pdb" (Get-ChildItem $x\stellaris_4*.exe).FullName
```

`--details FILE` writes one row per (exe, function): address, round, the alternative that matched.

## Results

| executable | functions found | rounds | PDB check | turn tick | analysis (with cache) |
|---|---|---|---|---|---|
| stellaris_452_steam.exe | 71 / 72 | 2 | – | located (Update agrees) | 0.4 s, 128,949 functions |
| stellaris_452_gog.exe | 72 / 72 | 1 | 72 right, 0 wrong | located (Update agrees) | 0.4 s, 128,666 functions |
| stellaris_453_steam.exe | 71 / 72 | 2 | – | located (Update agrees) | 0.4 s, 128,979 functions |
| stellaris_453_gog.exe | 72 / 72 | 1 | – | located (Update agrees) | 0.4 s, 128,697 functions |
| stellaris_454_steam.exe | 71 / 72 | 2 | – | located (Update agrees) | 0.4 s, 129,000 functions |
| stellaris_454_gog.exe | 72 / 72 | 1 | – | located (Update agrees) | 0.4 s, 128,718 functions |
| stellaris_460_steam.exe | 67 / 72 | 2 | – | located (CheckTick only) | 0.5 s, 136,152 functions |
| stellaris_460_gog.exe | 67 / 72 | 2 | – | located (CheckTick only) | 0.4 s, 135,871 functions |
| stellaris_461_steam.exe | 67 / 72 | 2 | – | located (CheckTick only) | 0.5 s, 136,235 functions |
| stellaris_461_gog.exe | 67 / 72 | 2 | – | located (CheckTick only) | 0.5 s, 135,954 functions |
| stellaris_*_linux | – | – | – | – | not analysed: ELF; stellar-fnmatch reads PE only |

Not found:
- 4.5.x Steam: `CHashTable<CString,CNameSpace,...>::Find`.
- 4.6.0 / 4.6.1 (both stores): `CEffect::~CEffect`, `CEventManager::GetNameSpace`,
  `CHashTable<CString,CNameSpace,...>::Find`, `CInlineScriptDatabase::CreateInstance`,
  `CEffectDatabase::PostValidate`. The signature data has no 4.6 reference build (its references
  are 4.5.x), so these are gaps of the data, not of the port.
  `CInlineScriptDatabase::CreateInstance` is used by a live feature (`early`, piece D5); the others
  by experimental or diagnostic ones. Fix: signatures from a 4.6.1 reference (piece D1, from the
  names the stellaris project's redb has for 4.6.1).

## Cross-check against the stellaris project

Every found address on the Steam builds was compared with `H:\dev\stellaris\tools\redb.py`'s
named functions for that build: **346 agree, 0 disagree**; 73 have no redb name to compare with
(redb leaves them unpaired, or names them in another format); 6 are the 4.6 functions above that
we do not find.

## Turn tick

The turn-tick globals are located from `CInGameIdler::CheckTick` in every build (rule in
`DESIGN.md` 5.8) and equal redb's labels on every build. 4.6.1 Steam (image base `0x140000000`):

| | address |
|---|---|
| `CGameState::HandleTurnTick` | `0x1402ed5d0` |
| `g_AllowGlobalGameStateAccess` (the gate) | `0x14334d198` |
| `g_AllowGetPlayer` | `0x142a28848` |
| `g_CurrentGameState` | `0x14334c990` |

On 4.5.x the Lua's anchor in `CGameApplication::Update` still matches and names the same
globals ("Update agrees"). On 4.6.x `Update` no longer opens the gate (0 matches), so the Lua
original cannot hook the turn tick on 4.6; this port can.
