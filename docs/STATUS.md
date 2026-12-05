# Status

Groundwork, live runs against Nexus, applies into real MO2 2.5.2 instances, a
first round with real FOMOD installers, and launches: New Vegas started a new
game from a Pip-built instance, passed the VNV utility checker and saved, and a
larger list with the guide's bug fixes and an MCM mod played into Goodsprings.
The desktop app is wired to both pip-core and Codex.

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

- Launch, 2026-12-05, Steam copy with all DLC: the VNV utilities example with
  xNVSE 6.4.9, MCM and two FOMOD mods, in a global MO2 2.5.2 instance, started
  with MO2's `run` on `nvse_loader.exe`. xNVSE added nine files to the real game
  folder and changed none. Pip ticked the nine official DLC plugins, `nvse.log`
  shows all 14 NVSE plugins loaded, and the game reached the main menu. The VNV
  ML Utilities Checker passed its ten utility checks; its two failures were the
  4GB patcher and FalloutCustom.ini, both manual. Saves and INIs under My Games
  were unchanged (the profile keeps its own).
- The first of those launches stopped at "NVTF.ini not found": the example
  recipe took only the primary file of a page with two main files (also true of
  ITR). The recipe names both now and `plan` warns about main files left behind.
- 4GB patcher, 2026-12-05, Steam copy: Pip downloaded it and put `FNVpatch.exe`
  in the game folder; running it by hand patched `FalloutNV.exe` and kept
  `FalloutNV_backup.exe`. With the guide's FalloutCustom.ini block pasted into
  the profile (fullscreen off for the test), MO2's `run` on `FalloutNV.exe`
  loaded xNVSE with all 14 plugins and the VNV ML Utilities Checker reported
  "All utilities installed!". A new game ran through character creation in Doc
  Mitchell's house; the autosave and a quicksave landed in the profile's own
  `saves` folder and the saves under My Games stayed byte-identical.
- The Mod Configuration Menu was injected into the pause menu by UI Organizer
  and its DLL loaded. No button showed: MCM's own script hides it until a mod
  registers a settings menu, and this list has none.
- A normal launch of the patched `FalloutNV.exe` without MO2 loaded xNVSE (no
  plugins, since those live in MO2) and reached the main menu with the user's
  saves offered.

- Content list, 2026-12-05: the utilities example plus the guide's bug fixes
  (YUP, NVSE Plus, Stewie Tweaks, WMIM, Iron Sights Aligned, NVMIM, SMIM and
  the rest), MCM, JAM with the guide's JAM config, and Interior Lighting
  Overhaul. 30 archives, 27 mods installed, `pipnv check` consistent with 23
  active plugins, a second apply a no-op. Mods dropped from the recipe (ML
  Utilities Checker, Weapon Animation Replacers) were disabled with folders
  kept. Iron Sights Aligned's installer defaulted to Vanilla meshes; the
  recipe now picks WMIM and the YUP patch and lists WMIM above it.
- The first launch of that list stopped at "nvse_stewie_tweaks.ini not found":
  Stewie Tweaks ships its INI as a second main file, and an earlier recipe note
  had claimed it ran on defaults. Naming both files fixed it.
- Vanilla BSAs Patcher, run by hand with the owner's agreement, into an empty
  MO2 mod as its Custom output path: hashes verified, all 9 archives
  processed. Its Vorbis upgrade still replaced `libvorbis.dll` and
  `libvorbisfile.dll` and added `ogg.dll` in the game folder. The output mod,
  enabled by hand outside Pip's block, stayed in place through later applies.
- Launch of that list: xNVSE and its plugins loaded, the pause menu showed Mod
  Configuration with JAM's pages working, an older test save loaded (warning
  only about the removed ML Utilities Checker.esm, then one popup per newly
  ticked DLC), the character walked out into Goodsprings and quicksaved into
  the profile's saves. The 27 saves and both INIs under My Games stayed
  byte-identical.

## Known limits

- FOMOD version requirements (game, script extender, mod manager) are assumed
  met.
- A FOMOD is evaluated when its mod is installed. If its fingerprint (files,
  choices, subdir) is unchanged, adding or removing other mods does not
  re-evaluate it; delete the mod folder to force that.
- Installers see the game, the profile's other enabled mods and the pack's mods
  listed earlier in the recipe, not later ones.
- C# script installers cannot be run.
- Pip does not write INI settings, so a guide's INI block is a manual step.
- `plan` shows a blank size for files Nexus reports no size for (JohnnyGuitar
  NVSE, itr nvse config, NVMIM YUP Patch), and its total leaves them out.

## Unverified (check before trusting)

- An existing profile with the user's own mods (offline tests only).
- Stability over a long session, and loading a save made with the full list
  (only an older save was loaded).
- The UEESM Fixes step has not been carried out; its step text comes from
  reading the installer. The patchers have only been run on the Steam copy.
- The game folder has not been re-hashed against its pre-patcher listing since
  the BSA patcher ran (expected: the three Vorbis DLLs, plus game logs).
- `url` and `archive` mod sources (files not on Nexus) are tested offline
  only. The guide's Stewie Tweaks preset, a GitHub release, is still a manual
  step in the test list.
- MO2's Category column stays empty for Pip's mods (Pip writes no category).
- MO2's newer OAuth login (development branch, not released): Pip detects it
  but cannot use it.
- RAR archives: need the full `7z.exe`; untested.
- Large conditional installers (many pages, many flags): only three real XML
  installers tried.

## Desktop app

Wired to `pip-core` and to Codex app-server. The browser build still runs on
the mocks in `app/src/lib/mock/`.

Verified, 2026-12-05, in the debug exe against the PipTest instance with the
content list, driven over the WebView2 debug port:

- The pack, plugins, downloads and setup tabs show the real instance. The
  Plugins tab flagged Interior Lighting Overhaul's Core.esm loading above its
  DLC masters after MO2 had run (cause unknown); Pip's next apply put it back.
- Turning a mod off writes one line to the recipe (comments and layout kept);
  Apply re-planned the stale lock against Nexus (about 30 s), disabled the mod
  in MO2 and the check passed. Turning it back on and applying again left the
  recipe byte-identical and the lock different only in its timestamp.
- Builder: codex-cli 0.167 started from the Codex app's install, ChatGPT login
  read, real models, effort levels and rate limits shown, earlier threads
  listed and resumed. A read-only turn streamed reasoning, commands and the
  reply. An edit turn changed one mod's `why`; the proposal showed "1 mod
  changed", the mod list, manual steps and Install locked, and Discard put the
  recipe back byte-identical.

Found: Builder cannot use `pipnv` for anything that needs the user's data. In
Codex's Windows sandbox (elevated mode) `pipnv check` finds no MO2 instance,
even with `--instance` pointing at it, and `pipnv auth status` finds no Nexus
login: the sandbox account cannot read the user's AppData or Credential
Manager. So Builder cannot search Nexus or read the instance today, which is
most of its job. Options are in Next.

Not checked:

- Play (MO2 `-i <instance> run`) from the app.
- Sign-in and sign-out from the app (the account was already signed in).
- Accepting a proposal that adds or removes mods (only a changed `why` was
  tried), and a proposal left waiting when the app closes (the snapshot is in
  memory, so the edit stays).
- What Codex's Windows sandbox actually blocks beyond the two reads above.
- The release build (`npx tauri build`) since the wiring.

## Next

- Run UEESM Fixes; fetch the Stewie Tweaks preset through a `url` entry.
- Show unknown file sizes as unknown in `plan` and say the total is partial.
- Decide whether a recipe should be able to set INI values in the profile
  (FalloutCustom.ini).
- `pipnv fetch <recipe> [--mod NAME]`: download archives without installing, so
  an agent can inspect FOMOD options before the first apply.
- Removing game-folder files when a game-root mod is disabled or leaves the
  recipe (today they stay).
- Register Pip as a Nexus application, and later its own Nexus login (OAuth),
  before Pip is shared beyond private testing (see DECISIONS).
- Check the VNV example against the current guide (order, files, new entries).
- Builder needs Nexus and the instance from inside the sandbox. Likely fix: a
  read-only `pipnv mcp` server (search, mod, fomod, check) passed to the thread
  as an MCP server, if Codex runs MCP servers outside the sandbox as the user
  (unverified). Running Builder with `danger-full-access` would work but drops
  the sandbox; putting the Nexus key in its environment could leak it into
  transcripts.
- Desktop app: re-planning after a single toggle costs a Nexus round trip;
  reuse the lock for mods whose entries did not change.
- Later: an installer.
