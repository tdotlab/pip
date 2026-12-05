# Status

Groundwork, a live run against Nexus, and a first apply into a real (throwaway)
MO2 2.5.2 instance that MO2 accepted. The game has not been launched from it.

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

## Unverified (check before trusting)

- A profile with DLC active, and an existing profile with the user's own mods
  (covered by offline tests only).
- In game: nothing has been launched from an instance Pip built, and xNVSE has
  not been put into a real game folder.
- MO2's Category column stays empty for Pip's mods (Pip writes no category).
- MO2's newer OAuth login (development branch, not released): Pip detects it
  but cannot use it.
- RAR archives: need the full `7z.exe`; untested.
- Real FOMODs in the wild (conditional file installs, odd nesting) beyond the
  synthetic ones in tests.

## Next

- Install xNVSE into a real game folder and launch the game from MO2.
- Try a real FOMOD mod and one with DLC masters.
- `pipnv fetch <recipe> [--mod NAME]`: download archives without installing, so
  an agent can inspect FOMOD options before the first apply.
- Removing game-folder files when a game-root mod is disabled or leaves the
  recipe (today they stay).
- Register Pip as a Nexus application, and later its own Nexus login (OAuth),
  before anyone beyond T and his friend uses it (see DECISIONS).
- Check the VNV example against the current guide (order, files, new entries).
- Later: an installer, a desktop UI, an MCP server over `pip-core`, an embedded
  agent.
