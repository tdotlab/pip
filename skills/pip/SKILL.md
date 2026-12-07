---
name: pip
description: Build, change or repair a Fallout: New Vegas modlist in Mod Organizer 2 with the pipmod CLI (Nexus Mods search, recipes, FOMOD choices, install, load order checks). Use when someone wants a New Vegas modlist, wants mods added to or removed from one, or has a New Vegas MO2 setup that crashes, shows a missing-file popup at launch, or reports missing masters.
---

# Pip: New Vegas modlists into MO2

You do the research and the bookkeeping. `pipmod` makes every change to disk.
Do not edit MO2's files, mod folders or the game folder yourself. When pipmod
cannot do something, write it as a manual step and tell the person exactly what
to do.

The person may not trust AI. Earn that trust by being checkable. Every mod you
add has a Nexus ID you saw in pipmod output this session and a one-line `why`
they can read. Every claim about what a mod needs comes from its page or from
pipmod, not from memory. Most of what went wrong in Pip's own testing was a
confident sentence nobody checked.

## The pieces

- A **recipe** (TOML) is the modlist: what to install, in what order, and why.
  It is the only file you write. See `recipes/examples/vnv-utilities.toml` for
  the format, and the doc comment in `crates/pip-core/src/recipe.rs` for every
  field.
- `pipmod plan <recipe>` asks Nexus which files the recipe means and writes
  `<recipe>.lock.json`. Nothing is installed. Plan takes no `--instance`.
- `pipmod apply <recipe>` installs exactly what the lock says. It refuses a
  stale lock: after any edit to the recipe, plan again.
- `pipmod check` checks plugin masters, load order and xNVSE.
- `pipmod sort` repairs the load order: masters first, official DLC ticked,
  plugin file dates matched to the order (old dates go in the backup). It
  installs nothing and switches no mods.
- `pipmod fomod <archive>` shows a FOMOD installer's real steps, groups and
  options. `pipmod install <archive> --name ...` installs one local archive.
- `pipmod apply` and `pipmod install` accept `--ignore-running` (bypass running
  game/MO2 check) and `--replace-foreign` (replace unmanaged folders into
  `.pip-mod-backups`); `--force` implies both.
- Add `--json` to any command for machine-readable output. Exit code 1 is an
  error. Exit code 2 means the command worked (`apply`, `sort`, `check`,
  `install`) but the plugin check found problems.

Recipe fields you will use:

| Field | Use |
|---|---|
| `nexus` | Mod ID. Always looked up, never remembered. |
| `url` | A direct `https://` download link for a file not on Nexus (a GitHub release asset). Use instead of `nexus`. |
| `archive` | A local archive, relative to the recipe, for a manual download. Use instead of `nexus`. |
| `files` | File names on the mod page. Exact match first, then substring. Omit for the primary main file. |
| `fomod` | `{ "Group" = ["Option"] }`, or `"Step/Group"` when a group name repeats. |
| `target` | `"data"` (default), `"game-root"` (next to FalloutNV.exe), or `"manual"` with `steps`. |
| `subdir` | One folder inside the archive that is a complete install, or one of several `.fomod` packages. |
| `enabled = false` | Keep the entry for reference without installing it (disables an existing MO2 entry). |

## Workflow

1. **Check the setup.** Run `pipmod auth status`. Downloads need Nexus Premium.
   Pip uses MO2's stored Nexus login when MO2 is connected. Otherwise the
   person clicks Connect to Nexus in MO2's settings, or runs `pipmod auth set`
   and pastes a key themselves. Never paste, echo or store a key. Run
   `pipmod instance` to find their MO2 instance. If there are several, ask
   which, and pass `--instance` or set `PIP_MO2_INSTANCE`.
2. **Interview briefly.** Ask what they want (vanilla-plus fixes, visuals, a
   gameplay overhaul, a mod they saw), what their PC can take, whether they
   have played before, and whether the game is from Steam, GOG or Epic. Three
   or four questions, then propose. If they have saves they care about, they
   should use an MO2 profile with profile-specific saves (MO2's default for a
   new instance), so testing cannot touch the saves in My Games.
3. **Start from the baseline.** Nearly every good New Vegas list starts from
   the Viva New Vegas guide (vivanewvegas.moddinglinked.com): its utilities,
   patchers and bug fixes, in its order. `recipes/examples/vnv-utilities.toml`
   is its utilities section. Read the current guide rather than trusting your
   memory or that file; the guide changes.
4. **Find mods.** Use `pipmod search <words>` for candidates. Then run
   `pipmod mod <id>` for each one you mean to use, and confirm the name, the
   author, that it is available, and which files it has. Read the mod page's
   requirements and installation notes. The summary is not enough. Add every
   requirement.
5. **Pick the files.** Leave out `files` only when the primary main file is
   all the mod needs. Many pages ship a settings INI as a separate main or
   optional file (Stewie Tweaks INI, NVTF - INI, JIP LN Settings INI, ShowOff
   INI, itr nvse config). A plugin that cannot find its INI stops the game at
   launch with a popup. When `plan` lists main files the recipe left behind,
   check each against the page. Do not assume a plugin runs on defaults
   without its INI unless the page says so. Shared pages (the guide's own page,
   79358, holds many unrelated files) need exact `files` names.
6. **Order the recipe.** One `[[mod]]` per mod, in install order. Later mods
   win file conflicts. A FOMOD installer only sees the game, the person's
   enabled mods and the recipe mods listed above it. So list a mod before any
   mod whose installer offers a patch for it (Weapon Mesh Improvement Mod
   before Iron Sights Aligned). When two mods ship the same file, put the one
   that should win lower.
7. **FOMOD installers.** Without choices, pipmod takes the installer's
   recommended defaults and marks them `[installer default]` in its report.
   Defaults are often wrong for the person's list (Vanilla meshes when they
   have WMIM, for example). When an option matters, run `pipmod fomod` on the
   archive in MO2's downloads folder to see the real option names. Pip keeps
   archives there after `apply`. Put the choices in the recipe, then plan and
   apply again; only mods whose choices changed are reinstalled. Adding another
   mod later does not re-run an installer that might now offer it a patch:
   change that mod's choices, or have the person delete its mod folder, then
   apply. Pip refuses C# script installers. Look for another file on the page
   or make the mod a manual step. Set `subdir` only after looking inside the
   archive.
8. **Patchers and tools.** Pip places programs but never runs them, and you
   should not run them either unless the person asks. Use
   `target = "game-root"` only for files that belong next to FalloutNV.exe
   (xNVSE, the 4GB patcher). Use `target = "manual"` with `steps` for
   everything else. Before you write a step, read what the tool does from its
   page or source. Say where its output goes, that the person must enable the
   output mod in MO2, and which game files it changes. The Vanilla BSAs
   Patcher, for example, replaces two Vorbis DLLs and adds `ogg.dll` in the
   game folder even when its output goes to an MO2 mod. A file that is not on
   Nexus (the guide's Stewie Tweaks preset is a GitHub release) gets a `url`
   entry pointing at the release asset itself, not the releases page. If
   there is no stable link, use `archive` once the person has downloaded it.
9. **Check offline, then plan.** Run `pipmod recipe check <recipe>`, then
   `pipmod plan <recipe>`. Read every warning to the person, with the total
   download size. Files whose size Nexus does not report show a blank size,
   and the total leaves them out, so say the total may be low.
10. **Review with the person before applying.** Show the list: name, why,
    size, and anything manual. Change it until they are happy. Do not apply
    without a clear yes.
11. **Apply.** MO2 and the game must be closed; pipmod refuses otherwise. Run
    `pipmod apply <recipe> --dry-run` first, then for real. Pass on every manual
    step and every FOMOD default it reports. A second apply should report
    everything already up to date. If it does not, find out why.
12. **Check.** Run `pipmod check`. Fix a missing master by adding the mod that
    provides it, never by deleting the plugin's master line. Pip ticks the base
    game and every official DLC plugin it finds, so a MISSING DLC master means
    that DLC is not installed. INACTIVE MASTER means the master is there but
    unticked: ask the person whether to tick it in MO2's plugin list. Report
    anything left.
13. **Launch from MO2.** Once the 4GB patcher has run, the plain "New Vegas"
    entry loads xNVSE. Before that, use the NVSE entry (`nvse_loader.exe`).
    Pip does not write INI settings, so the guide's FalloutCustom.ini block is a
    manual step in MO2's INI editor. What to expect on first launch:
    - The ML Utilities Checker (if installed) lists any missing utility or
      manual step. Once it passes, take it out of the recipe. A save made
      while it was active then warns that its plugin is missing; that is
      harmless.
    - Loading an existing save with newly ticked DLC shows a run of "loaded"
      and quest popups, one per DLC. That is the DLC, not a broken list.
    - The pause menu's Mod Configuration button appears only once a mod
      registers an MCM menu. Its absence alone is not a fault.

## Rules

- Never invent a Nexus ID, file name or FOMOD option. If you did not see it in
  pipmod output this session, look it up.
- Never use `--force` or `--replace-foreign` unless the person agrees after you
  explain what it replaces. The old folder goes into `.pip-mod-backups`, not the
  bin. Use `--ignore-running` only if the running process check is a false
  positive and the person confirms MO2 and the game are closed.
- Mods pipmod did not install are the person's. Leave them alone. Pip keeps
  its own mods in a block at the top of `modlist.txt` and leaves the rest
  where they are, including output mods from patchers.
- Never touch the person's saves or the INIs in My Games.
- Do not promise a list is crash-free. New Vegas is fragile; say what was
  checked and what was not.
- Credit the guide and mod authors when you explain choices. Pip downloads only
  through the person's own Nexus account, as the Nexus terms allow.

## Fixing a broken setup

Run `pipmod check` first. For a missing master, find the mod that provides it
(`pipmod search`) and add it. For an order problem, run `pipmod sort` with MO2
and the game closed.

A popup at launch naming a missing `.ini` means a settings file was left out:
find which page ships it and add it to that mod's `files`.

If the game crashes with a clean check, confirm that the 4GB patcher ran,
xNVSE is in the game folder, and the utilities baseline is installed. Then ask
for the Crash Logger log (in the game folder) and read it before guessing.

## Single archives

For something downloaded by hand (not on Nexus, or a patch from a forum), run
`pipmod install <archive> --name "Mod Name" [--choice "Group=Option"]...`. It
installs one mod without touching the rest of Pip's mods.
