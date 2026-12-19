# Status

Groundwork, live runs against Nexus, applies into real MO2 2.5.2 instances, a
first round with real FOMOD installers, and launches: New Vegas started a new
game from a Pip-built instance, passed the VNV utility checker and saved, and a
larger list with the guide's bug fixes and an MCM mod played into Goodsprings.
The desktop app is wired to pip-core, and Builder runs on Pip's own agent; its
live ChatGPT sign-in works (2026-12-18).

## Verified

The CLI was called `pipnv` during the live runs below.

- Offline tests (`cargo test --workspace`), clippy clean.
- Full install into a fake MO2 instance in tests: game-root xNVSE, a manual step,
  a two-file mod, a patch plugin, a FOMOD mod; second run is a no-op. Refuses
  non-New Vegas instances; a disabled game-root mod places nothing.
- CLI smoke test with the real binary: `pipmod fomod` and `pipmod install` on a
  `.7z` made by 7-Zip 26.03 (`7za.exe`), with a UTF-16 FOMOD, a wrapper folder,
  default and explicit choices, reinstall with a changed choice, bad-choice
  error, `pipmod check`.
- Live Nexus, 2026-12-05, using MO2 2.5's stored login (read from Windows
  Credential Manager; a test also round-trips a credential written the way MO2
  writes it): `auth status` (v1 `users/validate`), `mod` (v1 mod info and
  files), `search` (v2 GraphQL), and `plan` on the VNV utilities example (all
  22 mods resolved, 22.6 MB). Nexus sends `category_name: null` for deleted
  files; Pip falls back to `category_id`.

- Real apply, 2026-12-05: the VNV utilities example without xNVSE into a fresh
  global MO2 2.5.2 instance made by MO2's wizard. 18 Premium downloads (zip and
  7z), 17 mods installed, `pipmod check` consistent, a second apply a no-op, game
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
  Overhaul. 30 archives, 27 mods installed, `pipmod check` consistent with 23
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

- Builder edits the recipe itself before approval. The desktop gate does not
  prevent the CLI or another program from reading, installing from, or changing
  the recipe while a turn or proposal is pending. A corrupted snapshot fails
  closed and is set aside into `.corrupt.*` on discard so editing can resume.
- Local archive digest checks and source-keyed caching are offline-tested only;
  they do not provide atomic protection against another process changing files
  during an install. Cache checks do not authenticate a server's first response.
- Old managed mod folders accumulate in `.pip-mod-backups` next to the mods
  directory. Rollback after a failed final rename has not been fault-injected;
  the old folder is retained if automatic restore itself fails.
- `validate_url` blocks literal loopback/private IPs and HTTP downgrades on
  redirects, but DNS hostnames are not resolved and pinned at connect time
  (DNS rebinding is not prevented).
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

- The load order fix: that real MO2 keeps Pip's order after opening and
  launching now that Pip dates the plugin files (added 2026-12-05; offline tests
  against MO2's formula, read from its source). Also `pipmod sort` and the app's
  Fix load order against a real instance, and the refusal while the game runs.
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

Wired to `pip-core`; Builder is Pip's own agent (`app/src-tauri/src/builder/`).
The browser build runs on the mocks in `app/src/lib/mock/`.

Verified, 2026-12-05, in the debug exe against the PipTest instance with the
content list, driven over the WebView2 debug port (before Builder was
rewritten; the pack side has not changed since):

- The pack, plugins, downloads and setup tabs show the real instance. The
  Plugins tab flagged Interior Lighting Overhaul's Core.esm loading above its
  DLC masters after MO2 had run; Pip's next apply put it back. The likely cause
  is that mod's 1999 file date (see DECISIONS, plugin dates).
- Turning a mod off writes one line to the recipe (comments and layout kept);
  Apply re-planned the stale lock against Nexus (about 30 s), disabled the mod
  in MO2 and the check passed. Turning it back on and applying again left the
  recipe byte-identical and the lock different only in its timestamp.

Verified for the new Builder, 2026-12-05:

- Offline tests (`cargo test` in `app/src-tauri`, 21): sign-in, refresh, expiry
  and revocation against a local fake issuer (which signs with a symmetric test
  key, not RS256), stream and error parsing, the tool loop including Stop and the
  usage limit, the recipe-only writes and the site list. Clippy clean.
- Browser preview on the mock: signed out, sign-in, the first-sign-in notice, a
  turn with tool calls and a proposal, the usage-limit card, Setup.
- Release build: starts signed out with no errors, `builder_models` refuses
  without a sign-in, `open_url` refuses a non-https address.

Verified for Builder's approval boundary, 2026-12-06:

- Desktop offline tests (`cargo test` in `app/src-tauri`, 39): revision-bound
  proposal accept and discard (rejecting stale revisions after external edits),
  discard after a missing recipe, corrupt-snapshot set-aside with revision
  matching and file preservation, pack-level change summaries, `proposal_peek`
  revision parity, and the Play gate excluding desktop install across instances.

Also on the browser mock, 2026-12-05: the plugin problem count on the tab, Fix
load order from the banner and the top bar, the sign-in waiting state with Copy
the link, and the shortened email and folders in Setup.

Not checked:

- Play (MO2 `-i <instance> run`) from the app, and its exclusion with Install.
- Accepting a proposal that adds or removes mods (only a changed `why` was
  tried with the old Builder), or recovering a pending proposal, the standalone
  recovery card, multi-window peek/refresh, or corrupt-snapshot set-aside in the
  actual desktop UI (offline unit tests only).

Known limits of the desktop approval boundary:

- The boundary lock is cooperative across desktop instances: the CLI, external
  editors, and an MO2 launched outside Pip do not take it.
- The revision check catches recipe edits made between review and decision,
  not edits made between Accept and a later Install.
- File writes sync contents before rename, and Unix builds best-effort sync the
  parent directory, while Windows directory entries are not explicitly flushed;
  abrupt process exit is tested, not power loss.
- A recipe whose pre-turn text did not parse can only be discarded.
- Desktop app: UI/Whisper voice pipeline fixes and theme updates checked via
  production build only; end-to-end mic recording, WebGPU/WASM fallback, and live
  Builder thread recovery need runtime verification in the desktop app.

Verified after audit hardening, 2026-12-07:

- Root offline workspace (`cargo test --workspace`): `pip-core` (109) + `pipmod`
  (2), covering hardened `https://`/path/archive/profile validation, DPAPI
  `nexus.key` round-trip, zip entry/size/symlink limits, targeted FOMOD XML
  probing, TTW master ordering + `master_after_plugin`, disabled `manual`/`data`
  mods, transactional `game-root` rollback, and CLI exit code 2 on `install`.
- Desktop offline tests (`cargo test` in `app/src-tauri`, 43): `open_folder`
  allowlist/validation, trimmed capabilities, corrupted-settings guard, strict
  OAuth/refresh/host-ID/SSE bounds, targeted FOMOD reading, and `MAX_DEGRADE`
  bounds.
- Frontend production build (`npm.cmd run build` in `app/`): clean single-WASM
  bundle (`ort-wasm-simd-threaded.asyncify-*.wasm` at ~26.86 MB + `.mjs` glue,
  no duplicate variants).

### Release 0.1.0

2026-12-18: tagged `v0.1.0` with an NSIS installer and a portable zip, both
carrying 7-Zip. Offline tests, clippy and the front-end tests pass; the
installer was unpacked and its files checked. Not checked: installing or
running it on a computer other than the author's, or with a fresh Windows
account (SmartScreen, WebView2 already present on Windows 11). The "Start from
VNV Utilities" button is offline-tested (valid recipe, never overwrites) and
seen on the browser mock, not yet clicked in the desktop app.

### Builder live ChatGPT sign-in and incremental lock reuse

- Live ChatGPT sign-in ("Continue with ChatGPT") in the desktop app,
  2026-12-18: browser sign-in worked and Builder ran against OpenAI.
- Incremental lock reuse for desktop installs (`lock::plan_reusing_lock` and
  `pack::resolve_install_lock`), 2026-12-18: offline-tested across toggling mods
  off/on, changing FOMOD choices or notes, adding or changing a single Nexus
  mod, legacy locks without `nexus_files`, and removing `files` selectors.

### Builder on an API key, unverified

Added 2026-12-12: offline tests cover the key's shape check, storage, use in
place of the sign-in, the provider address check, the OpenAI model listing, and
the Chat Completions translation (history to messages, streamed text and split
tool calls back to items, errors, model listings). The browser preview runs the
picker on the mock. Not tried against any real service:

- An OpenAI key on the Responses API: the request uses a `namespace` tool and
  `web_search`; a model that rejects either should drop it (`unsupported_parameter`
  is treated like the plan route's unsupported capability), tested offline only.
- OpenRouter (`https://openrouter.ai/api/v1`) and Meta's Llama API
  (`https://api.llama.com/compat/v1`) over Chat Completions. Tool calling
  quality varies by model (Llama API tool calls have had reported problems), and
  a model that cannot call tools can read the pack but not change it.
- No retry or degrade path on Chat Completions beyond the shared backoff; a
  provider with no `/models` list is refused when the key is saved.

### Builder on ChatGPT plan, remaining unverified details

Built from OpenAI's "Sign in with ChatGPT" documentation. Live browser sign-in
and running Builder worked on 2026-12-18. These specific details have not yet
been explicitly checked:

- Token refresh and revocation paths.
- The tool namespace, reasoning summaries, replaying encrypted reasoning, and
  hosted web search. The request drops a feature the server names as
  unsupported.
- The error codes for the usage limit and eligibility.
- Whether Nexus pages answer `fetch_page` or block it as a bot.
- Builder's tools against a real MO2 instance and Nexus from inside the app.
- The button does not carry OpenAI's logo; the documentation asks for approved
  ChatGPT branding. Check this before sharing Pip.

## Next

- On PipTest, with the game closed: run Fix load order or `pipmod sort`, launch
  through MO2, and confirm the order survives.
- Run UEESM Fixes; fetch the Stewie Tweaks preset through a `url` entry.
- Show unknown file sizes as unknown in `plan` and say the total is partial.
- Decide whether a recipe should be able to set INI values in the profile
  (FalloutCustom.ini).
- `pipmod fetch <recipe> [--mod NAME]`: download archives without installing, so
  an agent can inspect FOMOD options before the first apply.
- Removing game-folder files when a game-root mod is disabled or leaves the
  recipe (today they stay).
- Register Pip as a Nexus application, and later its own Nexus login (OAuth),
  before Pip is shared beyond private testing (see DECISIONS).
- Check the VNV example against the current guide (order, files, new entries).
- Check `fetch_page` against Nexus and try Builder's API-key providers live.
- Later: an installer.
