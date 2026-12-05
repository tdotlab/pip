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

**Downloads only through the user's own Nexus account.** No scraping, no
mirroring. Pip identifies itself with `Application-Name: Pip`. Before Pip is
shared beyond T and his friend it should be registered with Nexus as an
application (their API terms ask for that), and later move to their SSO flow
instead of pasted API keys.

**FOMOD defaults are allowed but reported.** Without recipe choices Pip takes
the installer's Required/Recommended options and labels them in the report, so a
person or agent can see what was assumed.
