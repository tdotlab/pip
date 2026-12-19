# Decisions

**The core needs no agent of its own.** `pip-core` and `pipmod` are
deterministic, with a skill for existing agents (Claude Code, Codex, Hermes),
and a person can drive them with no AI at all. Judgment stays in a readable
recipe; the rest is code that can be tested. The desktop app's Builder (below)
is the one agent Pip ships, and the CLI does not depend on it.

**Rust.** One static `pipmod.exe`, no runtime to install on a gamer's PC, good
crates for the hard parts (`esplugin` from the LOOT project for plugin headers,
`zip`, `roxmltree`, `ureq`).

**The product is Pip, the command is `pipmod`.** Plain `pip` is Python's package
manager on PATH. The command was `pipnv` until 2026-12-05: it read as a typo of
`pipenv`, another Python package tool, and tied Pip to New Vegas. Nothing named
`pipmod` was found on PyPI, crates.io or npm that day, and GitHub showed only
small unrelated repos (not trademark clearance). The product name stays while
Pip is for private use. Revisit it before a public audience, since searches for
"pip" are crowded by Python. Pip-Boy is Bethesda's: keep the word and their art
out of Pip's branding.

**Recipe, then lock, then apply.** Planning talks to Nexus; applying installs only
what the lock says and refuses a stale one. The person can review a plan before
anything is downloaded, and the same lock installs the same files again.

**Zip natively, everything else through 7-Zip.** Bundling a RAR implementation
is not worth it; 7-Zip is free and most modders already have it.

**Pip's mods go in a block at the top of the modlist** (highest priority), in
reverse recipe order. The user's own mods stay where they are. Mods that leave
the recipe are disabled, not deleted.

**Plugin order is minimal, not LOOT.** Keep the existing order, add new plugins
in recipe order, move only what must move for masters. A recipe's order is the
author's intent.

**Pip dates plugin files to match the load order.** New Vegas goes by file
modification times, and MO2 2.5.2 sets them from its load order on every game
launch (day N after 2000-01-01 for the Nth plugin, `pluginlist.cpp`). Writing
only `loadorder.txt` and `plugins.txt` did not hold: Interior Lighting Overhaul
ships masters dated 1999, older than the DLC they need, and they came back above
it after MO2 had run. So Pip writes MO2's own dates after writing the lists. It
reaches every plugin in the order, the person's own mods and the game's Data
folder included, changes only the date, and records the old ones in
`plugin-dates.json` in the backup. It refuses while MO2 or the game runs.

**Repairing the order is its own command.** `pipmod sort` and the app's "Fix load
order" rewrite the profile's plugin files and dates and nothing else. Re-running
`apply` also repairs the order, but it brings the mod list in line with a recipe
too, which is the wrong side effect when the person only wants the order fixed.

**The app abbreviates account details.** The ChatGPT email is shown shortened and
folders under the Windows user as `%LOCALAPPDATA%` and the like, so the window
can be screen-shared. The Nexus account name still shows.

**Pip writes MO2's files; it does not drive MO2.** MO2 has no command line
for installing, and its plugin API (`installMod`) opens the same install dialogs
and FOMOD wizard a person clicks through, so recipe choices could not reach it.
Pip works like Wabbajack: MO2 closed, Pip builds the mods and profile files,
MO2 reads them on the next start. An MO2 plugin may come later for status or
convenience, not as the installer.

**Borrow MO2's Nexus login, not its OAuth tokens.** Released MO2 (2.5.x) keeps
the user's API key in Windows Credential Manager; Pip reads it when no key of
its own is set, so a person who connected MO2 to Nexus has nothing to set up.
MO2's development branch moves to OAuth tokens. Pip does not use those:
refreshing them would act as MO2 and could log MO2 out. With only tokens, Pip
asks for `pipmod auth set`. Proper fix later: Pip's own Nexus SSO/OAuth login.

**Pip places programs, it never runs them.** A patcher that works from the game
folder (the 4GB patcher) is installed with `target = "game-root"` and followed
by a manual step. Running a downloaded executable is the person's call.

**Pip refuses non-New Vegas instances, even with `--force`.** A wrong
`--instance` must not put New Vegas files, or xNVSE, into another game.

**Downloads only through the user's own Nexus account.** No scraping, no
mirroring. Pip identifies itself with `Application-Name: Pip`. Before Pip is
shared beyond private testing it should be registered with Nexus as an
application (their API terms ask for that), and later move to their SSO flow
instead of pasted API keys.

**FOMOD defaults are allowed but reported.** Without recipe choices Pip takes
the installer's Required/Recommended options and labels them in the report, so a
person or agent can see what was assumed.

**C# script installers are refused, not guessed at.** Pip cannot run
`fomod/script.cs`, and installing the whole archive usually installs every
variant at once. The error says what to do instead; naming a folder with
`subdir` overrides it on purpose. FOMM `.fomod` packages inside a download are
unpacked, since they are only an archive in an archive.

**An installer's view follows recipe order.** File conditions see the game, the
profile's other enabled mods, and pack mods listed earlier, so a first apply and
a rebuild decide the same way. Pip ticks every plugin it installs, so those
count as active. When a group forces a pick with no recommendation, an Optional
option beats one marked only possibly usable.

**Pip ticks the official DLC.** Every apply ticks FalloutNV.esm and each
official DLC plugin found in the game folder, and names the ones it newly ticked.
Mods assume the DLC and a fresh MO2 profile ticks only the base game. Other
plugins the person left unticked stay that way. A DLC unticked on purpose is
ticked again by the next apply.

**Only the primary file by default, but say what was left.** Many Nexus pages
carry variants as extra main files, so taking all of them is wrong. Some carry a
required settings file that way, so `plan` lists the main files it did not take
when the recipe names none.

**Desktop app: Tauri 2 and Svelte 5 in plain JavaScript.** Same stack as Porch,
so the shell is a thin Rust layer that can call `pip-core` directly. No
TypeScript.

**Builder is Pip's own agent, on the person's ChatGPT plan.** It replaces Codex
app-server, so nothing else has to be installed and Pip decides exactly what the
model can do. Sign-in is OpenAI's official "Sign in with ChatGPT" for local
apps, which gives Pip its own registration and usage limit. Borrowing the Codex
CLI's client ID and private backend would also work today, but it poses as
another product and can be cut off without notice. Live browser sign-in has
now been verified (2026-12-18).

**Builder's permissions are its tool list.** Inside Codex's Windows sandbox,
Builder could not read MO2 or the Nexus login, and a looser sandbox would have
given it the whole disk. Typed Rust tools over `pip-core` run as the user but do
only what they implement: write the open recipe, read MO2 and its downloads,
query Nexus, read a few sites. There is no shell tool.

**Builder proposals are durable desktop decisions.** Builder edits the recipe
file itself. Pip saves the original before each turn, shows the difference as a
single decision, and restores it on Discard. A shared OS lock serializes turns
with desktop install and pack operations, and the saved snapshot gates those
operations until resolved, including after an application restart. This is not
isolation from the CLI or other programs reading or writing the recipe.

- *Revision tokens:* `proposal_accept` and `proposal_discard` require a
  `<proposal-id>:<recipe-sha256>` revision token (or `corrupt:<snapshot-sha256>`
  for set-aside) checked under the boundary lock so a stale window cannot
  resolve a newer proposal or clobber an external recipe edit.
- *Multi-window sync via peek polling:* Windows poll `proposal_peek` (lock-free
  revision check) every 4 s and on focus and re-run `proposal_check` when the
  revision changes, avoiding a cross-process IPC bus while keeping `idle` busy
  retries bounded.
- *Play gate:* `play` takes the boundary lock (`exclusive`) without requiring
  snapshot resolution (playing with unaccepted recipe edits is harmless since
  only Install applies the recipe), excluding concurrent desktop `install`.
- *Corrupt snapshots:* unreadable `proposal.json` files are moved aside to
  `proposal.corrupt-<unix>.json` rather than deleted, keeping recovery data
  available for manual inspection.

**Downloads use source-specific private cache entries.** A matching filename
and size in MO2's downloads directory is not evidence of origin; Pip now caches
by source identity and verifies a locally saved content digest. This detects
subsequent corruption, not an initially malicious or changed remote response.
Local archives instead record a SHA-256 in their lock; changing one requires a
new plan. Replaced managed folders are retained outside MO2's mod list so a
failed swap or later discovery of user-added files remains recoverable.

**Server-resolved folder opening (`open_folder`).** The desktop shell exposes a
closed enum (`downloads`, `mods`, `pack`) resolved on the Rust side from saved
`Settings` and verified `.is_dir()`, replacing an arbitrary `open_path` IPC, and
restricts Tauri capabilities to `core:default`.

**`https://`-only `url` sources and explicit Proposal diffs.** `Recipe::validate()`
and `nexus::download()` require `https://`, disallow userinfo and literal
loopback/private/link-local IPs across up to 5 redirects, and surface exact
before/after `source`, `target`, and `subdir` values (plus `archive` and
`subdir` on added mods) in `Proposal` diffs so reviewers can spot unexpected
external URLs or `game-root` targets.

**Consistent `enabled = false` semantics.** Disabled entries across `data`,
`game-root`, and `manual` targets are skipped cleanly during `plan` and `apply`
without requiring archive downloads, while already-installed MO2 entries are
disabled in `modlist.txt`.

**Granular override flags.** `pipmod apply` and `pipmod install` separate
`--ignore-running` (proceed when process checks detect MO2/game running or
unavailable `tasklist.exe`) and `--replace-foreign` (replace unmanaged folders),
with `--force` implying both.

**Targeted FOMOD probing (`read_fomod_config`).** Inspecting FOMOD options in
`pipmod fomod` and Builder's `installer_options` reads `ModuleConfig.xml`
in-memory for `.zip` archives and via streamed `7z e -so` (with a bounded temp
fallback) for `.7z`/`.rar`, avoiding full-archive extraction on untrusted files.

**Single asyncify ONNX WASM bundle for Whisper.** Local Whisper transcription
ships only `ort-wasm-simd-threaded.asyncify` (referenced via static Vite `?url`
import plus its `.mjs` glue in `dist/ort/`), trimming unused JSEP/basic variants
and duplicate `.wasm` copies from the desktop bundle.

**Builder takes an API key as well as a ChatGPT sign-in, and the key can be
another provider's.** A key is stored in the same DPAPI-encrypted file as the
sign-in (`api_key`, a type that never prints) and `access_token` returns it
first, with no refresh. With no address it is an OpenAI key on the Responses
API. With an address (`api_base`: OpenRouter, Meta's Llama API, a local server,
anything https or on this computer) Builder speaks Chat Completions instead:
`builder/chat.rs` turns the Responses-shaped history into `chat/completions`
messages and the streamed reply back into the same items, so the agent loop is
unchanged. Reasoning, hosted web search and the tool namespace are
Responses-only and are left out there. The key shape check is loose for other
providers (their keys vary); the real check is the model-list request. A key is checked against
`GET /v1/models` before it is kept; a fresh ChatGPT sign-in clears it, and
removing it brings a saved sign-in back. The model list from the plain OpenAI API is
filtered to chat models (no dated snapshots, audio, image, search or embedding
families); other providers' lists are used as given, minus models that say
they cannot call tools. There is no device-code ("enter this 9-digit code") sign-in: OpenAI's
documented flow for open-source apps is browser plus a loopback callback only,
and the code flow Codex CLI offers belongs to Codex's own client.

**A new pack can start from the bundled VNV Utilities recipe.** The desktop
app's empty state offered only an empty pack or a recipe file, so someone with
no recipe and no AI account had nothing to install. `new_pack` with
`starter` writes `recipes/examples/vnv-utilities.toml` (compiled in, the
same text Builder gets as its example) under the first free name, opened with
`create_new` so it never overwrites a pack. It is the list that has been
installed and played end to end; the larger content list stays out until it is
a recipe file in the repo.

**Desktop installs reuse unchanged Nexus entries from the lock.** Toggling a
mod off or on, editing notes or FOMOD choices, or reordering mods in the desktop
app should not trigger a full Nexus round trip. `LockedMod.nexus_files` records
the recipe's `files` selectors when a Nexus mod is resolved (omitted for
non-Nexus and legacy locks, excluded from `fingerprint()` so existing installs
stay current). Desktop installs call `lock::plan_reusing_lock`, which skips
Nexus when the mod ID, `files` selectors, and whether the mod expects files are
unchanged, and preserves locked Nexus data across disable/re-enable toggles.
`pipmod plan` continues to call `lock::plan`, refreshing all enabled Nexus mods.
