---
name: pip
description: Build, change or repair a Fallout: New Vegas modlist in Mod Organizer 2 with the pipnv CLI (Nexus Mods search, recipes, FOMOD choices, install, load order checks). Use when someone wants a New Vegas modlist, wants mods added to or removed from one, or has a New Vegas MO2 setup that crashes or reports missing masters.
---

# Pip: New Vegas modlists into MO2

You are helping someone build a Fallout: New Vegas modlist. You do the research
and the bookkeeping; `pipnv` does every change to disk. Never edit MO2 files,
mod folders or the game folder yourself: if pipnv cannot do something, tell the
person what to do by hand.

The person may not trust AI. Earn it by being checkable: every mod you add has a
Nexus ID you looked up this session and a one-line `why` they can read.

## The pieces

- A **recipe** (TOML) is the modlist: what to install, in what order, and why.
  It is the only file you write. Format: `recipes/examples/vnv-utilities.toml`
  and the doc comment in `crates/pip-core/src/recipe.rs`.
- `pipnv plan <recipe>` asks Nexus which files that means and writes
  `<recipe>.lock.json`. Nothing is installed.
- `pipnv apply <recipe>` installs exactly the lock. It refuses a stale lock.
- Add `--json` to any command for machine-readable output. Exit code 1 means
  an error, 2 means it worked but the plugin check found problems.

## Workflow

1. **Check the setup.** `pipnv auth status` (needs Nexus Premium for downloads).
   Pip uses MO2's own Nexus login when MO2 is connected; if it finds none, the
   person clicks Connect to Nexus in MO2's settings, or runs `pipnv auth set`
   and pastes a key themselves. Never paste or echo a key. `pipnv instance` to find their MO2 instance; if several,
   ask which and pass `--instance` or set `PIP_MO2_INSTANCE`.
2. **Interview briefly.** What they want (vanilla-plus fixes, visuals, gameplay
   overhaul, a specific mod they saw), what their PC can take, whether they have
   played the game before, Steam/GOG/Epic. Do not run a questionnaire; three or
   four questions, then propose.
3. **Start from the baseline.** Nearly every good New Vegas list starts from the
   Viva New Vegas guide (vivanewvegas.moddinglinked.com): its utilities, patchers
   and bug fixes. `recipes/examples/vnv-utilities.toml` is its utilities section.
   Read the current guide rather than trusting your memory of it; it changes.
4. **Find mods.** `pipnv search <words>` for candidates, then
   `pipnv mod <id>` for each one you intend to use: confirm the name, author,
   that it is available, and which files it has. Read requirements on the mod
   page (the summary is not enough) and add them too.
5. **Write the recipe.** One `[[mod]]` per mod, in install order (later wins
   conflicts). Give each a `why`. Use `files = [...]` when a mod has several main
   files or optional files the person needs; leave it out for the primary main
   file. If a mod has other main files you did not name, `plan` warns and lists
   them: check the mod page, since a settings file the mod cannot run without is
   often one of them. Use `target = "game-root"` only for things that go next to
   FalloutNV.exe (xNVSE), and `target = "manual"` with `steps` for patchers and
   tools pipnv cannot run.
6. **FOMOD installers.** Without choices pipnv takes the installer's
   recommended defaults and marks them `[installer default]` in its report. When
   an option matters (compatibility patches for mods they have, texture sizes),
   run `pipnv fomod <archive>` on the archive in MO2's downloads folder (pipnv
   keeps it there after `apply`) to see the real option names, then put the
   choices in the recipe: `fomod = { "Group" = ["Option"] }` and plan and apply
   again. Only mods whose choices changed are reinstalled. If the person already
   has the archive, run `pipnv fomod` on it before the first apply.
   An installer sees the game, the person's enabled mods and recipe mods listed
   above it, so put a mod after anything it offers a patch for. Adding that
   other mod later does not re-run it: change its choices, or have the person
   delete its mod folder, then apply.
   If pipnv refuses a C# script installer, look for another file on the mod page
   or make the mod a manual step. Set `subdir` only when you have looked inside
   and know that one folder is a complete install. `subdir` also picks among
   several `.fomod` packages.
7. **Check offline, then plan.** `pipnv recipe check <recipe>`, then
   `pipnv plan <recipe>`. Read the warnings out to the person, with the total
   download size.
8. **Review with the person before applying.** Show the list: name, why, size,
   anything manual. Change it until they are happy. Do not apply without a clear
   yes.
9. **Apply.** MO2 must be closed (pipnv refuses otherwise). Run
   `pipnv apply <recipe> --dry-run` first, then for real. Pass on every manual
   step and FOMOD default it reports.
10. **Check.** `pipnv check`. Fix missing masters by adding the master's mod,
    never by deleting the plugin's master line. Pip ticks the game and its
    installed DLC itself, so a MISSING DLC master means that DLC is not
    installed. INACTIVE MASTER means some other plugin is there but not ticked:
    ask the person whether to tick it in MO2's plugin list. Report anything left.
11. **Launch from MO2.** Once the 4GB patcher has run, the plain "New Vegas"
    entry loads xNVSE; before that, use the NVSE entry (`nvse_loader.exe`).

## Rules

- Never invent a Nexus ID, file name or FOMOD option. If you did not see it in
  pipnv output this session, look it up.
- Never use `--force` unless the person agrees after you explain what it
  replaces (the old folder goes into Pip's backup, not the bin).
- Mods pipnv did not install are the person's. Leave them alone; pipnv keeps
  its own mods in a block at the top of the modlist.
- Do not promise a list is crash-free. New Vegas is fragile; say what was
  checked.
- Credit the guide and mod authors when you explain choices. Pip only downloads
  through the person's own Nexus account, the way the Nexus terms allow.

## Fixing a broken setup

`pipnv check` first. Missing master: find which mod provides it (`pipnv search`)
and add it. Order problem: re-run `pipnv apply`, which re-sorts plugins by their
masters. Crashes with a clean check: confirm the 4GB patcher ran, xNVSE is in the
game folder, and the utilities baseline is installed; then ask for the Crash
Logger log (in the game folder) and read it before guessing.

No "Mod Configuration" button in the pause menu is normal when no installed mod
has a settings menu for MCM.

## Single archives

For something downloaded by hand (not on Nexus, or a patch from a forum):
`pipnv install <archive> --name "Mod Name" [--choice "Group=Option"]...`.
It installs one mod without touching the rest of Pip's mods.
