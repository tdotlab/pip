# Pip: getting started

Pip builds a Fallout: New Vegas modlist into Mod Organizer 2 (MO2) for you.
You pick a pack, Pip downloads and installs the mods in the right order, and
you press Play. Your own saves and your game's settings are left alone.

## Before you install

1. Fallout: New Vegas, installed and started at least once.
2. Mod Organizer 2, with a New Vegas instance already created (open MO2 and
   choose Fallout: New Vegas when it asks which game to manage).
3. A Nexus Mods account with Premium. In MO2, open Settings > Nexus and click
   Connect to Nexus. Pip borrows that login, so there is no key to copy.
4. Optional, for Builder (the assistant that drafts changes to your pack):
   a ChatGPT account (Continue with ChatGPT opens your browser) or an API
   key (Use an API key instead: OpenAI, OpenRouter or Meta's Llama API; billed
   to that account).
   Everything else works without either.

## Install

Download from https://github.com/tdotlab/pip/releases, one of:

- `Pip_0.1.1_x64-setup.exe`: a normal installer with a Start menu entry and
  an uninstaller.
- `Pip-0.1.1-portable.zip`: no install. Unzip it anywhere and run
  `pip-desktop.exe`. Keep `7z.exe` and `7z.dll` in the same folder; Pip
  unpacks mods with them.

Windows will say the publisher is unknown, because Pip is not signed. Click
More info, then Run anyway. 7-Zip comes with both; you do not need to install
it yourself.

## First run

Open the Setup tab. It shows which MO2 instance Pip found and whether Nexus is
connected and Premium. Fix anything flagged there.

Then, on the Mods tab, press Start from VNV Utilities. That is the engine
fixes and script extenders from the Viva New Vegas guide, the list Pip has been
tested with from install to a new game. Press Install. Close MO2 and the game
first. Pip backs up your MO2 profile before it changes anything.

A few entries are steps for you rather than files, such as running the 4GB
patcher once; the list marks them, and you tick them off when they are done.
Then press Play. Add mods yourself, or ask Builder.

## If something goes wrong

Pip never touches mod folders it did not create, and every install backs up the
profile first. Send the author what the Setup tab shows and what the error
said.
