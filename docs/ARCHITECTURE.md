# Architecture

## Shape

```
recipe.toml  --pipnv plan-->  recipe.lock.json  --pipnv apply-->  MO2 instance
 (human/agent)  (Nexus API)    (exact files)       (download, unpack, install)
```

Judgment (which mods, which options) lives in the recipe and is made by a person
or an agent. Everything after the recipe is deterministic code. The agent never
writes MO2 files directly; the skill tells it to go through `pipnv`.

## Desktop app

`app/` is a Svelte 5 front end (plain JavaScript, runes) in a Tauri 2 window.
The window talks to two things, both mocked for now with the shapes the real
ones return:

- `src/lib/backend.js`: the pack, plugins, setup and install. These become
  Tauri commands that call `pip-core`.
- `src/lib/codex.js`: Builder. The shell will spawn `codex app-server` and
  forward its JSON-RPC both ways. The mock uses the same method names
  (`account/login/start`, `model/list`, `thread/start`, `turn/start`,
  `item/*` notifications) and item types (reasoning, commandExecution,
  webSearch, fileChange, agentMessage).

App state lives in `src/lib/state.svelte.js`. Builder's edits arrive as a
fileChange approval on the recipe; the window shows it as a proposal and as
amber rows in the mod list, and answers the approval when the person accepts or
discards.

## pip-core modules

| Module | Job |
|---|---|
| `recipe` | TOML schema (`[pack]`, `[[mod]]`), offline validation. Targets: `data` (MO2 mod), `game-root` (next to FalloutNV.exe), `manual` (steps shown to the user). |
| `lock` | `plan()` resolves a recipe through the `Remote` trait into a `Lock` (exact file IDs, names, sizes). `recipe_hash` makes stale locks detectable. Fingerprints per mod drive idempotent installs. |
| `nexus` | Nexus API: v1 REST (`apikey` header) for user, mod, files, download links; v2 GraphQL for search. Downloads stream to `.part` and are size-checked. Implements `Remote`. |
| `config` | Nexus API key: `NEXUS_API_KEY`, else `%APPDATA%\pip\nexus.key`, else MO2's stored login (Windows Credential Manager, `ModOrganizer2_APIKEY`, UTF-16). |
| `archive` | Unpack: zip natively (path-traversal safe), everything else through 7-Zip. |
| `layout` | Decide what in an extracted archive is the Data root: a FOMOD, a `Data` folder, a single wrapper folder, or files as-is. Unpacks FOMM `.fomod` packages; refuses C# script installers unless `subdir` names a folder. |
| `fomod` | Parse `ModuleConfig.xml` (UTF-8/UTF-16), resolve choices (recipe choices, else Required/Recommended defaults), evaluate flag/file dependencies (version ones are assumed met), copy files by priority. |
| `plugins` | Read plugin headers (esplugin), order plugins (base masters, masters, then the rest; stable topological sort over the user's existing order), check masters and limits. |
| `mo2` | Find and read instances (`ModOrganizer.ini`, Qt INI values), parse/merge/write `modlist.txt`, `plugins.txt`, `loadorder.txt`, `meta.ini`, download `.meta`; detect a running MO2. |
| `apply` | The only writer. Order per run: refuse if MO2 runs; for each changed mod fetch, unpack to `pip/staging`, build the folder, swap it into `mods/`; copy game-root files with backup; save state after each mod; back up the profile; merge the modlist; rewrite plugin files; run the check. Also `health()` for `pipnv check` and `single_archive_lock()` for `pipnv install`. |
| `paths` | Case-insensitive path lookup and merge, path safety. |

## On-disk state

`<instance>/pip/state.json` records, per mod Pip installed, its fingerprint and
(for game-root mods) the files it placed. `pip/backups/<timestamp>/` holds the
profile files and any folder or game file Pip replaced. `pip/staging/` is
scratch and is removed after a run.

## Modlist placement

MO2's `modlist.txt` lists the highest-priority mod first. Pip writes its mods as
a block at the top, in reverse recipe order, so later recipe entries win
conflicts and Pip's pack overrides the user's own mods. A mod Pip installed
earlier that has left the recipe is disabled (its folder is kept). `pipnv
install` uses partial mode, which adds one mod without disabling the rest.

## Testing

Everything is testable offline: `lock::tests::FakeRemote` stands in for Nexus,
`archive::tests::make_zip` and `plugins::tests::write_plugin` build fixtures,
and `apply::tests` runs a full install into a fake MO2 instance (game-root,
manual, multi-file, FOMOD, patch plugin), then checks idempotence.
