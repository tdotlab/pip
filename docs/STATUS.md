# Status

Groundwork, a live run against Nexus, a first apply into a real (throwaway)
MO2 2.5.2 instance that MO2 accepted, and a first round with real FOMOD
installers. The game has not been launched from any of it.

## Verified

- Offline tests (`cargo test --workspace`), clippy clean.
- Full install into a fake MO2 instance in tests: game-root xNVSE, a manual step,
  a two-file mod, a patch plugin, a FOMOD mod; second run is a no-op. Refuses
  non-New Vegas instances; a disabled game-root mod places nothing.
- CLI smoke test with the real binary: `pipnv fomod` and `pipnv install` on a
  `.7z` made by 7-Zip 26.03 (`7za.exe`), with a UTF-16 FOMOD, a wrapper folder,
  default and explicit choices, reinstall with a changed choice, bad-choice
  error, `pipnv check`.
- Live Nexus, 2026-12-05, using MO2 2.5's stored login (read from Windows
  Credential Manager; a test also round-trips a credential written the way MO2
  writes it): `auth status` (v1 `users/validate`), `mod` (v1 mod info and
  files), `search` (v2 GraphQL), and `plan` on the VNV utilities example (all
  22 mods resolved, 22.6 MB). Nexus sends `category_name: null` for deleted
  files; Pip falls back to `category_id`.

- Real apply, 2026-12-05: the VNV utilities example without xNVSE into a fresh
  global MO2 2.5.2 instance made by MO2's wizard. 18 Premium downloads (zip and
  7z), 17 mods installed, `pipnv check` consistent, a second apply a no-op, game
  folder untouched. Nexus download links carry raw spaces in the file name; Pip
  percent-encodes them. JohnnyGuitar NVSE, which has no byte size, installed.
- MO2 2.5.2 opened that instance: mods enabled in recipe order (top line of
  `modlist.txt` is the highest priority, shown at the bottom of MO2's list), the
  INI preset winning its conflict, the new plugin ticked and the inactive DLC
  left unticked, no mod or game warnings in the window. After MO2 closed,
  `modlist.txt`, `plugins.txt`, `loadorder.txt`, every `meta.ini` and download
  `.meta` read the same as Pip wrote them, and a third apply was a no-op.

- Real installers from Nexus, 2026-12-05. Clean Vanilla Hud (XML FOMOD)
  matched its defaults file for file (116 files), The Mod Configuration Menu
  too (24). Interior Lighting Overhaul (an XML FOMOD inside a FOMM `.fomod`
  package inside a wrapper folder) was unpacked and chose its Ultimate Edition
  with DLC ticked and its Standard Edition without; installed files were
  identical to their sources. Weapon Animation Replacers (C# script installer)
  is refused. The test found, and led to fixes for: the script and package
  cases being installed raw, installers not seeing unticked or earlier-installed
  files, and unticked masters being reported as missing.
- In the throwaway MO2 instance: a changed choice reinstalled only that mod, a
  mod dropped from the recipe was disabled with its folder kept, a plugin with
  unticked DLC masters was reported INACTIVE MASTER, a second apply was a no-op.

## Known limits

- FOMOD version requirements (game, script extender, mod manager) are assumed
  met.
- A FOMOD is evaluated when its mod is installed. If its fingerprint (files,
  choices, subdir) is unchanged, adding or removing other mods does not
  re-evaluate it; delete the mod folder to force that.
- Installers see the game, the profile's other enabled mods and the pack's mods
  listed earlier in the recipe, not later ones.
- C# script installers cannot be run.

## Unverified (check before trusting)

- A MO2-made profile with DLC ticked (only a hand-made sandbox instance so far),
  and an existing profile with the user's own mods (offline tests only).
- MO2's window has not been opened on the FOMOD test installs.
- In game: nothing has been launched from an instance Pip built, and xNVSE has
  not been put into a real game folder.
- MO2's Category column stays empty for Pip's mods (Pip writes no category).
- MO2's newer OAuth login (development branch, not released): Pip detects it
  but cannot use it.
- RAR archives: need the full `7z.exe`; untested.
- Large conditional installers (many pages, many flags): only three real XML
  installers tried.

## Next

- Install xNVSE into a real game folder and launch the game from MO2.
- Decide whether Pip should tick the official DLC plugins itself (a fresh MO2
  profile ticks only FalloutNV.esm).
- `pipnv fetch <recipe> [--mod NAME]`: download archives without installing, so
  an agent can inspect FOMOD options before the first apply.
- Removing game-folder files when a game-root mod is disabled or leaves the
  recipe (today they stay).
- Register Pip as a Nexus application, and later its own Nexus login (OAuth),
  before Pip is shared beyond private testing (see DECISIONS).
- Check the VNV example against the current guide (order, files, new entries).
- Later: an installer, a desktop UI, an MCP server over `pip-core`, an embedded
  agent.
