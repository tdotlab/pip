# Status

Groundwork plus a first live run against Nexus. Nothing has been applied to a
real MO2 instance yet.

## Verified

- 44 offline tests (`cargo test --workspace`), clippy clean.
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

## Unverified (check before trusting)

- Downloads: the v1 download-link endpoint and the streamed, size-checked
  download have not run yet. Files Nexus gives no byte size for (JohnnyGuitar
  NVSE) download without the size check.
- MO2: `modlist.txt` top line = highest priority; `plugins.txt` for New Vegas
  listing `FalloutNV.esm` and DLC masters; `gameName=FalloutNV` in `meta.ini`
  and download `.meta`. Check against a real instance (open MO2 after an apply
  and see whether it agrees).
- MO2's newer OAuth login (development branch, not released): Pip detects it
  but cannot use it.
- RAR archives: need the full `7z.exe`; untested.
- Real FOMODs in the wild (conditional file installs, odd nesting) beyond the
  synthetic ones in tests.

## Next

- First real apply into a throwaway MO2 instance; fix what MO2 disagrees with.
- `pipnv fetch <recipe> [--mod NAME]`: download archives without installing, so
  an agent can inspect FOMOD options before the first apply.
- Removing game-folder files when a game-root mod is disabled or leaves the
  recipe (today they stay).
- Register Pip as a Nexus application, and later its own Nexus login (OAuth),
  before anyone beyond T and his friend uses it (see DECISIONS).
- Check the VNV example against the current guide (order, files, new entries).
- Later: an installer, a desktop UI, an MCP server over `pip-core`, an embedded
  agent.
