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
- MO2 is read-only: the setup check, the downloads list, and reading
  `ModuleConfig.xml` from an archive in the downloads folder (in memory for
  zips, streamed via `7z e -so` for 7z/rar with a temporary fallback only when
  needed);
- Nexus search and mod info use the person's Nexus login, inside the app's
  process, so no key is ever in the conversation;
- `fetch_page` reads `https://` pages on `nexusmods.com` (including
  subdomains), `vivanewvegas.moddinglinked.com`, and `github.com` only, and does
  not follow redirects. The model's hosted web search, if the server offers it,
  runs at OpenAI and is not bound by that list.

Conversations are sent whole each time (`store: false`). Events are
`{method, params}`: `turn/started`, `item/started`, deltas, `item/completed`,
`error`, `turn/completed`, and two `account/*` events.

Before a turn the shell saves and flushes the original recipe, path and thread in
`%APPDATA%\pip\builder\proposal.json`. `proposal_check` diffs the recipe against
it after the turn; Accept removes the snapshot and Discard restores it first.
An unchanged recipe clears the snapshot. The snapshot survives a process exit
and is reloaded on the next start; an unreadable snapshot fails closed.

Desktop pack mutations and Builder use an OS file lock across processes. A turn
holds it until all edits end; install and pack switches hold it for their whole
operation and refuse while a snapshot exists. Recipe toggles, instance changes,
manual steps and load-order repair use the same gate. This coordinates Pip
desktop instances, not the separate CLI or arbitrary external editors. Recipe
edits are still visible on disk before approval.

## pip-core modules

| Module | Job |
|---|---|
| `recipe` | TOML schema (`[pack]`, `[[mod]]`), offline validation; `set_enabled` edits one mod in place (toml_edit, comments kept) and `diff` compares two versions for the app's proposals. Targets: `data` (MO2 mod), `game-root` (next to FalloutNV.exe), `manual` (steps shown to the user). |
| `lock` | `plan()` resolves a recipe through the `Remote` trait into a `Lock` (exact file IDs, names, sizes). `recipe_hash` makes stale locks detectable. Fingerprints per mod drive idempotent installs. |
| `nexus` | Nexus API: v1 REST (`apikey` header, redirects disabled) for user, mod, files, download links; v2 GraphQL for search. Downloads enforce `https://`, validate up to 5 redirect hops against loopback/private IPs, stream to `.part`, and enforce size limits. Implements `Remote`. |
| `config` | Nexus API key: non-empty `NEXUS_API_KEY`, else `%APPDATA%\pip\nexus.key` (DPAPI-encrypted `PIPDPAPI1:` on Windows, `0o600` on Unix, with plaintext migration on read), else MO2's stored login (Windows Credential Manager, `ModOrganizer2_APIKEY`, UTF-16). |
| `archive` | Unpack: zip natively (path-traversal, symlink, entry-count, and size safe), everything else through 7-Zip (with `-sns-` and extracted-tree sanitization), plus targeted FOMOD XML probing. |
| `layout` | Decide what in an extracted archive is the Data root: a FOMOD, a `Data` folder (preferring nested `Data/` over generic non-game top folders), a single wrapper folder, or files as-is. Unpacks FOMM `.fomod` packages; refuses C# script installers unless `subdir` names a folder. |
| `fomod` | Parse `ModuleConfig.xml` (UTF-8/UTF-16), resolve choices (recipe choices, else Required/Recommended defaults), evaluate flag/file dependencies (version ones are assumed met), copy files by priority. |
| `plugins` | Read plugin headers (esplugin), order plugins (TTW + base masters, masters, then the rest; stable topological sort over the user's existing order), check masters, master-before-plugin order, and limits, and the file date each load order position gets. |
| `mo2` | Find and read instances (`ModOrganizer.ini`, Qt INI values), validate profile/mod names, parse/merge/write `modlist.txt`, `plugins.txt`, `loadorder.txt`, `meta.ini`, download `.meta`; detect a running MO2 or game via fail-closed System32 `tasklist.exe`. |
| `apply` | The only writer. It validates lock mod folder names, relative subdirs, remote archive names, and local archive digests before work; fetches into `pip/cache` keyed by source identity and checked against a saved SHA-256, and publishes non-authoritative collision-safe copies (with Nexus `.meta`) into MO2's `downloads/`; unpacks to `pip/staging`; prepares replacements on the mods volume and retains old managed folders in `.pip-mod-backups` beside `mods/`; then transactionally copies game-root files with backup, saves state, backs up and updates the profile, and checks plugins. Granular `ignore_running` and `replace_foreign` flags allow targeted overrides (`force` implies both). `fix_order()` repairs the profile order, and `apply()`, `fix_order()`, and `health()` all fail closed if `pip/pending-mod-install.json` is present. |
| `view` | Read-only views for the app: the pack with each mod's install status (reflecting lock/recipe drift and missing `modlist.txt` entries), the load order with where each plugin comes from and whether `fix_order` would help, setup facts (game, 4GB patch, MO2, xNVSE). |
| `paths` | Case-insensitive path lookup and merge, path safety. |

## On-disk state

`<instance>/pip/state.json` records, per mod Pip installed, its fingerprint and
(for game-root mods) the files it placed. Replaced mod folders move to
`.pip-mod-backups/` beside `mods/`, while `pip/backups/<timestamp>/` holds the
profile files, any game-root file Pip replaced, and `plugin-dates.json` when it
changed plugin dates. `pip/staging/` is scratch and is removed after a run.
Remote archives are kept in source-keyed `pip/cache/` (SHA-256 verified) and also
published to MO2's `downloads/` as collision-safe copies (`.pip-{n}` on name
conflict) with Nexus `.meta` files. Existing downloads are never overwritten
and are reused only when a lock supplies a matching SHA-256.
Old managed mod folders are kept separately in `.pip-mod-backups/` beside the
configured mods directory; the app does not yet offer a cleanup or restore UI.
Local archive locks include SHA-256, so older locks without it must be replanned.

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
