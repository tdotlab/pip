# Architecture

## Shape

```
recipe.toml  --pipmod plan-->  recipe.lock.json  --pipmod apply-->  MO2 instance
 (human/agent)  (Nexus API)    (exact files)       (download, unpack, install)
```

Judgment (which mods, which options) lives in the recipe and is made by a person
or an agent. Everything after the recipe is deterministic code. The agent never
writes MO2 files directly; the skill tells it to go through `pipmod`.

## Desktop app

`app/` is a Svelte 5 front end (plain JavaScript, runes) in a Tauri 2 window.
In a browser (`npm run dev`) it runs on mocks in `src/lib/mock/`, shaped like
the real data; inside the app it talks to two real back ends.

- `src/lib/backend.js` calls Tauri commands in `app/src-tauri/src/pack.rs`:
  load and pick packs, setup facts, plugins, fix the load order, turn a mod on or
  off, mark a manual step done, install (plan if the lock is stale, then `apply`,
  with `install-progress` events), play through MO2. They call `pip-core` directly;
  read-only views come from `pip_core::view`. The app's own settings (current
  recipe, instance) are in `%APPDATA%\pip\desktop.json`.
- `src/lib/agent.js` calls the `builder_*` and `proposal_*` commands and listens
  for the shell's `builder` events.

App state lives in `src/lib/state.svelte.js`.

## Builder

Pip's own agent, in `app/src-tauri/src/builder/`:

| File | Job |
|---|---|
| `auth` | "Sign in with ChatGPT" for local apps: dynamic client registration, PKCE with a loopback redirect, ID token check against OpenAI's JWKS, refresh, revocation. Accounts and tokens are in `%APPDATA%\pip\builder`, DPAPI-encrypted. |
| `responses` | The streaming Responses call on the person's plan, the model list, and error classes. Drops an optional request feature when the server says it is unsupported. |
| `agent` | The turn loop (at most 40 model requests), the events the window follows, and saved conversations, one JSON file each, listed per recipe. |
| `tools` | Everything Builder can do. |
| `mod` | Tauri commands, retries and Stop, proposals. |
| `instructions.md` | Builder's role; the example recipe is inserted at run time. |

`auth` and `responses` are the only OpenAI-specific parts.

Permissions are the tool list. There is no shell and no general file access:

- the open recipe is the only user file it can write, and only if the result
  still parses and validates;
- MO2 is read-only: the setup check, the downloads list, and the installer of an
  archive in the downloads folder (unpacked to a temporary folder);
- Nexus search and mod info use the person's Nexus login, inside the app's
  process, so no key is ever in the conversation;
- `fetch_page` reads https pages on Nexus Mods, the Viva New Vegas guide and
  GitHub only, and does not follow redirects. The model's hosted web search, if
  the server offers it, runs at OpenAI and is not bound by that list.

Conversations are sent whole each time (`store: false`). Events are
`{method, params}`: `turn/started`, `item/started`, deltas, `item/completed`,
`error`, `turn/completed`, and two `account/*` events.

Before each turn the shell snapshots the recipe text in memory, and after
`turn/completed` `proposal_check` diffs the file against it (`recipe::diff`:
adds with their position, removes, changes in plain words). Accept drops the
snapshot; Discard writes it back. While a proposal waits, the mod list, manual
steps and Install are locked.

## pip-core modules

| Module | Job |
|---|---|
| `recipe` | TOML schema (`[pack]`, `[[mod]]`), offline validation; `set_enabled` edits one mod in place (toml_edit, comments kept) and `diff` compares two versions for the app's proposals. Targets: `data` (MO2 mod), `game-root` (next to FalloutNV.exe), `manual` (steps shown to the user). |
| `lock` | `plan()` resolves a recipe through the `Remote` trait into a `Lock` (exact file IDs, names, sizes). `recipe_hash` makes stale locks detectable. Fingerprints per mod drive idempotent installs. |
| `nexus` | Nexus API: v1 REST (`apikey` header) for user, mod, files, download links; v2 GraphQL for search. Downloads stream to `.part` and are size-checked. Implements `Remote`. |
| `config` | Nexus API key: `NEXUS_API_KEY`, else `%APPDATA%\pip\nexus.key`, else MO2's stored login (Windows Credential Manager, `ModOrganizer2_APIKEY`, UTF-16). |
| `archive` | Unpack: zip natively (path-traversal safe), everything else through 7-Zip. |
| `layout` | Decide what in an extracted archive is the Data root: a FOMOD, a `Data` folder, a single wrapper folder, or files as-is. Unpacks FOMM `.fomod` packages; refuses C# script installers unless `subdir` names a folder. |
| `fomod` | Parse `ModuleConfig.xml` (UTF-8/UTF-16), resolve choices (recipe choices, else Required/Recommended defaults), evaluate flag/file dependencies (version ones are assumed met), copy files by priority. |
| `plugins` | Read plugin headers (esplugin), order plugins (base masters, masters, then the rest; stable topological sort over the user's existing order), check masters and limits, and the file date each load order position gets. |
| `mo2` | Find and read instances (`ModOrganizer.ini`, Qt INI values), parse/merge/write `modlist.txt`, `plugins.txt`, `loadorder.txt`, `meta.ini`, download `.meta`; detect a running MO2 or game. |
| `apply` | The only writer. Order per run: refuse if MO2 or the game runs; for each changed mod fetch, unpack to `pip/staging`, build the folder, swap it into `mods/`; copy game-root files with backup; save state after each mod; back up the profile; merge the modlist; rewrite plugin files and date the plugins to match; run the check. `fix_order()` does only the profile backup, the plugin files, the dates and the check. Also `health()` for `pipmod check` and `single_archive_lock()` for `pipmod install`. |
| `view` | Read-only views for the app: the pack with each mod's install status, the load order with where each plugin comes from and whether `fix_order` would help, setup facts (game, 4GB patch, MO2, xNVSE). |
| `paths` | Case-insensitive path lookup and merge, path safety. |

## On-disk state

`<instance>/pip/state.json` records, per mod Pip installed, its fingerprint and
(for game-root mods) the files it placed. `pip/backups/<timestamp>/` holds the
profile files, any folder or game file Pip replaced, and `plugin-dates.json` when
it changed plugin dates. `pip/staging/` is scratch and is removed after a run.

## Modlist placement

MO2's `modlist.txt` lists the highest-priority mod first. Pip writes its mods as
a block at the top, in reverse recipe order, so later recipe entries win
conflicts and Pip's pack overrides the user's own mods. A mod Pip installed
earlier that has left the recipe is disabled (its folder is kept). `pipmod
install` uses partial mode, which adds one mod without disabling the rest.

## Testing

Everything is testable offline: `lock::tests::FakeRemote` stands in for Nexus,
`archive::tests::make_zip` and `plugins::tests::write_plugin` build fixtures,
and `apply::tests` runs a full install into a fake MO2 instance (game-root,
manual, multi-file, FOMOD, patch plugin), then checks idempotence.
