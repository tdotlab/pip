# Status

Groundwork. The core and CLI exist and pass their tests; nothing has been run
against a real MO2 instance or the real Nexus API yet.

## Verified

- 37 offline tests (`cargo test --workspace`), clippy clean.
- Full install into a fake MO2 instance in tests: game-root xNVSE, a manual step,
  a two-file mod, a patch plugin, a FOMOD mod; second run is a no-op.
- CLI smoke test with the real binary: `pipnv fomod` and `pipnv install` on a
  `.7z` made by 7-Zip 26.03 (`7za.exe`), with a UTF-16 FOMOD, a wrapper folder,
  default and explicit choices, reinstall with a changed choice, bad-choice
  error, `pipnv check`. Plugin order and MO2 files came out as expected.
- The VNV utilities example recipe validates.

## Unverified (check before trusting)

- Nexus: no API key has been used yet. The v1 response field names, the
  download-link endpoint and the v2 GraphQL search query are written from docs,
  not tested. First run of `pipnv auth status`, `search`, `mod`, `plan` will
  show it.
- MO2: `modlist.txt` top line = highest priority; `plugins.txt` for New Vegas
  listing `FalloutNV.esm` and DLC masters; `gameName=FalloutNV` in `meta.ini`
  and download `.meta`. Check against a real instance (open MO2 after an apply
  and see whether it agrees).
- RAR archives: need the full `7z.exe`; untested.
- Real FOMODs in the wild (conditional file installs, odd nesting) beyond the
  synthetic ones in tests.

## Next

- First real run with T's or the friend's Nexus key and a throwaway MO2
  instance; fix whatever the API returns differently.
- `pipnv fetch <recipe> [--mod NAME]`: download archives without installing, so
  an agent can inspect FOMOD options before the first apply.
- Register Pip as a Nexus application before anyone else uses it (see
  DECISIONS).
- Check the VNV example against the current guide (order, files, new entries).
- Later: an installer, a desktop UI, an embedded agent.
