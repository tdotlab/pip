# Status

Groundwork, a live run against Nexus, and a first apply into a real (throwaway)
MO2 2.5.2 instance. Whether MO2 agrees with the result is still to be checked.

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

## Unverified (check before trusting)

- MO2: `modlist.txt` top line = highest priority; `plugins.txt` for New Vegas
  listing `FalloutNV.esm` and DLC masters; `gameName=FalloutNV` in `meta.ini`
  and download `.meta`. Open MO2 after an apply and see whether it agrees.
- Pip rewrites `loadorder.txt` with the DLC masters in its own fixed order,
  which differed from the fresh instance's (all DLC inactive there).
- MO2's newer OAuth login (development branch, not released): Pip detects it
  but cannot use it.
- RAR archives: need the full `7z.exe`; untested.
- Real FOMODs in the wild (conditional file installs, odd nesting) beyond the
  synthetic ones in tests.

## Next

- Open the applied instance in MO2; fix what it disagrees with.
- `pipnv fetch <recipe> [--mod NAME]`: download archives without installing, so
  an agent can inspect FOMOD options before the first apply.
- Removing game-folder files when a game-root mod is disabled or leaves the
  recipe (today they stay).
- Register Pip as a Nexus application, and later its own Nexus login (OAuth),
  before anyone beyond T and his friend uses it (see DECISIONS).
- Check the VNV example against the current guide (order, files, new entries).
- Later: an installer, a desktop UI, an MCP server over `pip-core`, an embedded
  agent.
