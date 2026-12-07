# Desktop app design

The desktop app (`app/`) should feel like a mod manager, not a chat app with a
list attached. Mod Organizer 2 is the reference: dense rows, category
separators, a detail pane. Pip is friendlier in its words and states, not in
decoration.

## Layout

```
+-------------------------------------------------------------+-----------------+
| Pip  [pack v] into <instance>, profile <p>   Play  Install  |                 |
| Mods  Plugins  Downloads  Setup                             |  Builder        |
| filter                     47 mods  804 MB  2 steps to do   |  thread [v]     |
| # [x] Name            Source   Version  Size  Status        |  turns...       |
| > Category separator                                        |  changes card   |
| ...                                                         |                 |
| detail pane for the selected row                            |  composer       |
+-------------------------------------------------------------+-----------------+
| status bar: Nexus, MO2, xNVSE                   Builder: model, effort       |
```

Builder is a resizable side column (340 to 720 px, remembered). Under 1100 px it
becomes an overlay. Everything Builder suggests shows up in the main list, so the
list stays the place where decisions are made.

## Colour: one meaning each

| Token | Hex | Means |
|---|---|---|
| `--accent` | `#d9534f` | Needs your decision: primary action, suggested changes, steps to do, focus, active tab |
| `--ok` | `#4cc38a` | A check passed (plugin check, Setup items) |
| `--error` | `#f0645a` | Something failed |
| `--weak` | `#8c8c8c` | Normal, settled state (Installed, Downloaded, Done) |

Normal state stays quiet. A list where every row says "Installed" in green is
noise; colour marks only what is different. The base is neutral ash charcoal
(`--bg #161616`, `--side #121212`, `--well #0d0d0d`).

## Type

Barlow for the UI, Barlow Semi Condensed for headings and tabs (MO2 and Fallout
signage are both condensed and utilitarian), JetBrains Mono only for commands
and paths. Body 14 px, tabular numbers. No all-caps labels.

## Builder

Builder is Pip's own agent on the person's ChatGPT plan. The panel is part of
the app, not a pasted chat window.

- Sign-in is "Continue with ChatGPT" through the browser. There is no API-key
  path in the app.
- OpenAI's rules for plan use: a one-time notice after the first sign-in
  ("You're using your ChatGPT plan"), "Using ChatGPT plan" with Manage usage
  under the composer, and a "Usage limit reached" card with Manage usage as its
  main action.
- Model and reasoning effort sit in the composer, alongside local Whisper
  dictation (`Alt+M`, with live level bars in place while recording). Account
  actions (usage, another account, sign out) sit in the panel header.
- Tool use is one collapsible "Worked for Xs" box per turn: tool calls, web
  searches and edits, with output on click.
- Builder edits the pack only through a proposal ("Changes to <pack>"): a
  modlist diff the person accepts or discards. Accepting edits the recipe;
  nothing downloads until Install. While a proposal waits, the mod list,
  manual steps and Install are locked ("Accept or discard Builder's changes
  first").

## Copy

Plain verbs, sentence case, no taglines. Buttons say what happens ("Accept
changes", "Install 2 mods"), and the result uses the same words ("Accepted").
Empty states say what to do next.

## Icon

A die face with one pip: the name, and a nod to the New Vegas casinos.
