# Pip

Pip builds Fallout: New Vegas modlists into Mod Organizer 2. It is a plain
command-line tool, `pipmod`, that does everything deterministic: Nexus lookups,
downloads, unpacking, FOMOD installers, MO2's mod list and plugin order, and
checks. An AI agent (Claude Code, Codex, Hermes, anything that can run a
command) can drive it through the skill in `skills/pip/`. A person can also use
it directly with no AI involved.

The modlist itself is a readable TOML **recipe**: which mods, in what order, and
why each one is there. `pipmod plan` turns it into an exact lock file;
`pipmod apply` installs only what the lock says. Nothing touches disk until you
apply, and every apply backs up the MO2 profile first.

## Requirements

- Windows, Fallout: New Vegas, and Mod Organizer 2 (portable or global instance).
- A Nexus Mods account. Downloading through the API needs **Premium**.
- [7-Zip](https://www.7-zip.org/) for .7z and .rar archives (zip is built in).
  Pip finds it next to `pipmod.exe`, on PATH, in Program Files, or at
  `PIP_SEVENZIP`. The standalone `7za.exe` cannot open RAR; use the full `7z.exe`.

## Build

```powershell
cargo build --release
```

The binary is `target/release/pipmod.exe`, a single file.

## Use

Nexus login: if Mod Organizer 2 is connected to Nexus (Settings > Nexus >
Connect to Nexus), Pip uses that login and there is nothing to set up. Otherwise
`pipmod auth set` stores a key from https://www.nexusmods.com/settings/api-keys
in `%APPDATA%\pip\nexus.key`. `NEXUS_API_KEY` overrides both. Downloads through
the API need Nexus Premium.

```powershell
pipmod auth status                   # which Nexus login Pip found, and whether it is Premium
pipmod instance                      # which MO2 instance and profile Pip will use
pipmod search "tick fix"             # find mods
pipmod mod 66537                     # check a mod and its files before using it
pipmod recipe check my-list.toml     # validate a recipe offline
pipmod plan my-list.toml             # resolve against Nexus, write my-list.lock.json
pipmod apply my-list.toml --dry-run  # what would happen
pipmod apply my-list.toml            # do it (close MO2 and the game first)
pipmod check                         # masters, plugin order, xNVSE
pipmod sort                          # repair the load order; installs nothing
pipmod fomod some-archive.7z         # show an archive's installer options
pipmod install some-archive.7z --name "Some Mod" --choice "Version=Full"
```

Every command takes `--json`. Choose the instance with `--instance <path or
name>` or `PIP_MO2_INSTANCE`; Pip picks it alone when there is exactly one New
Vegas instance.

`recipes/examples/vnv-utilities.toml` is the utilities section of the Viva New
Vegas guide as a recipe, a starting point for real lists.

## What Pip changes

Mods go into MO2's `mods/` folder with a `meta.ini`. Remote archives (`url`
must be `https://`) are kept in Pip's source-keyed cache and copied to MO2's
`downloads/` for visibility, with `.meta` files for Nexus downloads. Manually
configured Nexus keys are stored encrypted with DPAPI in `%APPDATA%\pip\nexus.key`
on Windows (`0o600` on Unix). An existing filename is never overwritten:
Pip uses a different name for a collision. Existing downloads are reused only
when a trusted lock supplies a matching SHA-256; otherwise Pip re-downloads.
Pip's mods sit in a block at the top of `modlist.txt`; mods you installed
yourself are left alone unless `--replace-foreign` or `--force` is used (or
`--ignore-running` to bypass running-process checks).
The one exception: every plugin file in the load order, yours and the game's
included, gets the modification date that matches its position, as MO2 does when
it launches the game. The old dates are saved in the backup.
Game-root files (xNVSE) are copied into the game folder transactionally (backing
up replaced files and rolling back partial copies on error) and tracked. State,
staging and profile backups live in `<instance>/pip/`. Replaced mod folders,
including forced replacements, are kept in `.pip-mod-backups` beside the
physical mods directory. If an interrupted swap leaves
`pip/pending-mod-install.json`, inspect that file and the referenced folders,
reconcile them with `pip/state.json`, and remove the journal only after recovery.

For local archives in data mods and enabled game-root mods, Pip checks the
planned SHA-256 whenever the file is present. An unavailable archive can be
omitted only for an unchanged installed mod (or a disabled game-root entry);
an install or update still needs the archive.

## Desktop app (preview)

Windows builds are on the [releases page](https://github.com/tdotlab/pip/releases):
an installer and a portable zip, both with 7-Zip included. `docs/FRIEND.md`
is the getting-started guide for someone who is not building from source.

`app/` is a Tauri 2 + Svelte 5 desktop app: an MO2-style mod list over
`pip-core` (install, turn mods on and off, play through MO2) with Builder, an
assistant that drafts changes to the pack for you to accept or discard. Builder
is Pip's own agent running on your ChatGPT plan ("Continue with ChatGPT") or an
API key (OpenAI, OpenRouter, Meta's Llama API, or any Chat Completions
address); there is nothing else to install. It can change only the open recipe, reads MO2
without writing to it, and cannot run programs. The live sign-in has not been
tried yet. In a browser the front end runs on mock data. Design notes are in
`docs/DESIGN.md`; what has been checked is in `docs/STATUS.md`.

```powershell
cd app
npm install
npm run dev            # the window's front end in a browser, http://127.0.0.1:1430
npx tauri build --no-bundle   # app/src-tauri/target/release/pip-desktop.exe
```

The release installer bundles 7-Zip from `app/src-tauri/vendor/7zip/`
(`7z.exe`, `7z.dll`, `License.txt`, shipped as `7-Zip-License.txt`; not committed): `npx tauri
build --config src-tauri/tauri.release.conf.json`.

`#signed-out`, `#welcome` and `#new` on the dev URL show Builder's first-run
states. In that preview, a message containing "limit" shows the usage-limit card.

## Layout

```
crates/pip-core   the library: recipe, lock, nexus, archive, fomod, layout, mo2, plugins, apply
crates/pipmod      the CLI
app/              desktop app (Svelte front end, Tauri shell in app/src-tauri)
skills/pip        the agent skill
recipes/examples  example recipes
docs/             architecture, status, decisions, design
```

## License

MIT. See [LICENSE](LICENSE).
