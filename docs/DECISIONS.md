# Decisions

**No custom agent.** Pip is a deterministic CLI plus a skill. Existing agents
(Claude Code, Codex, Hermes) drive it, and a person can drive it with no AI at
all. Judgment stays in a readable recipe; the rest is code that can be tested.

**Rust.** One static `pipnv.exe`, no runtime to install on a gamer's PC, good
crates for the hard parts (`esplugin` from the LOOT project for plugin headers,
`zip`, `roxmltree`, `ureq`).

**The binary is `pipnv`, not `pip`.** `pip` collides with Python's package
manager on PATH. Renaming is one line in `crates/pipnv/Cargo.toml` if that ever
stops mattering.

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
asks for `pipnv auth set`. Proper fix later: Pip's own Nexus SSO/OAuth login.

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

**Builder runs on Codex app-server.** People sign in with their ChatGPT account,
so Builder costs them nothing extra, and app-server already streams reasoning,
commands and file edits as typed items with approval requests. Pip names Codex
in sign-in and Setup and otherwise presents Builder as part of the app.

**Builder changes a pack only through a proposal.** Builder edits the recipe
file itself, inside Codex's workspace-write sandbox, with `approvalPolicy:
never`. Pip snapshots the recipe before each turn and shows the difference
afterwards as a modlist diff plus marked rows; Discard writes the snapshot back.
The mock first modelled Codex's own fileChange approvals, but those arrive per
command and per patch, not per change to the pack. A snapshot is simpler and
catches edits made any way (patch, script, `pipnv`). Installing stays a
separate, explicit step, and the instructions tell Builder never to run
`apply`, `install` or launch anything. The snapshot is held in memory only: if
Pip closes while a proposal waits, the edit stays as if accepted.

**The Rust side of Builder is a pipe.** `codex.rs` spawns app-server and
forwards lines; the JavaScript client owns ids, the handshake and every message
type. The protocol is still moving (the app-server schema is experimental), and
changing a JS module is cheaper than rebuilding the shell. Rust keeps only what
needs the disk: finding Codex and pipnv, the recipe snapshot and diff, opening
links.
