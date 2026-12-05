//! Builder's back end: a child `codex app-server`, and the recipe snapshot
//! that turns Builder's edit into a proposal.
//!
//! The process is a pipe. Each line Codex writes to stdout goes to the window
//! as a `codex` event; `codex_send` writes one line to its stdin. Request IDs,
//! threads and turns are the window's business (`src/lib/codex.js`).
//!
//! Builder edits the recipe directly. Before a turn the window calls
//! `proposal_begin`, which keeps the recipe's text; after the turn
//! `proposal_check` compares it with the file and describes the change.
//! Accept keeps the file, discard writes the old text back.

use crate::pack::{Settings, blocking, pack_view};
use anyhow::{Context, Result, anyhow};
use pip_core::mo2::{self, quiet_command};
use pip_core::recipe::{self, Recipe};
use pip_core::view::{ModView, PackView};
use serde::Serialize;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::Mutex;
use tauri::{AppHandle, Emitter, State};

const SKILL: &str = include_str!("../../../skills/pip/SKILL.md");

#[derive(Default)]
pub struct Codex {
    child: Mutex<Option<Child>>,
    stdin: Mutex<Option<ChildStdin>>,
    /// The recipe as it was before Builder's turn.
    snapshot: Mutex<Option<Snapshot>>,
}

#[derive(Clone)]
struct Snapshot {
    path: PathBuf,
    text: String,
    /// The Builder conversation whose turn changed it.
    thread: String,
}

impl Codex {
    pub fn stop(&self) {
        self.stdin.lock().unwrap().take();
        if let Some(mut c) = self.child.lock().unwrap().take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

/// `codex.exe`: $PIP_CODEX, then the desktop app's newest copy, then PATH.
/// The copy under WindowsApps on PATH is an app alias that cannot be started
/// from another program, so it is skipped.
fn find_codex() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("PIP_CODEX").map(PathBuf::from).filter(|p| p.is_file()) {
        return Some(p);
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let bin = PathBuf::from(local).join("OpenAI").join("Codex").join("bin");
        let newest = std::fs::read_dir(bin)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path().join("codex.exe"))
            .filter(|p| p.is_file())
            .max_by_key(|p| p.metadata().and_then(|m| m.modified()).ok());
        if newest.is_some() {
            return newest;
        }
    }
    on_path(if cfg!(windows) { "codex.exe" } else { "codex" })
        .filter(|p| !p.to_string_lossy().to_lowercase().contains("windowsapps"))
}

fn on_path(exe: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(exe)).find(|p| p.is_file())
}

/// The folder holding `pipnv`, so Builder can run it: next to this app,
/// on PATH, or (in a development build) the workspace's own build.
fn pipnv_dir() -> Option<PathBuf> {
    let exe = if cfg!(windows) { "pipnv.exe" } else { "pipnv" };
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(d) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)) {
        dirs.push(d);
    }
    if cfg!(debug_assertions) {
        let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
        dirs.push(target.join("release"));
        dirs.push(target.join("debug"));
    }
    dirs.into_iter()
        .find(|d| d.join(exe).is_file())
        .or_else(|| on_path(exe).and_then(|p| p.parent().map(Path::to_path_buf)))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CodexInfo {
    /// "codex-cli 0.167.0", or None when Codex is not installed.
    version: Option<String>,
    pipnv: bool,
    error: Option<String>,
}

/// Start `codex app-server` if it is not running. Its output arrives as
/// `codex` events (one JSON-RPC message per event) and `codex-exit`.
#[tauri::command]
pub async fn codex_start(app: AppHandle, state: State<'_, Codex>) -> Result<CodexInfo, String> {
    let pipnv = pipnv_dir();
    let Some(exe) = find_codex() else {
        return Ok(CodexInfo { version: None, pipnv: pipnv.is_some(), error: None });
    };
    let version = quiet_command(&exe.to_string_lossy())
        .arg("--version")
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|v| !v.is_empty());
    if state.child.lock().unwrap().as_mut().is_some_and(|c| matches!(c.try_wait(), Ok(None))) {
        return Ok(CodexInfo { version, pipnv: pipnv.is_some(), error: None });
    }
    match spawn(&app, &exe, pipnv.as_deref(), &state) {
        Ok(()) => Ok(CodexInfo { version, pipnv: pipnv.is_some(), error: None }),
        Err(e) => Ok(CodexInfo { version, pipnv: pipnv.is_some(), error: Some(format!("{e:#}")) }),
    }
}

fn spawn(app: &AppHandle, exe: &Path, pipnv: Option<&Path>, state: &Codex) -> Result<()> {
    let mut cmd = quiet_command(&exe.to_string_lossy());
    cmd.arg("app-server").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    if let Some(dir) = pipnv {
        let mut paths = vec![dir.to_path_buf()];
        paths.extend(
            std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect::<Vec<_>>()).unwrap_or_default(),
        );
        cmd.env("PATH", std::env::join_paths(paths)?);
    }
    let mut child = cmd.spawn().with_context(|| format!("starting {}", exe.display()))?;
    let stdout = child.stdout.take().ok_or_else(|| anyhow!("no stdout"))?;
    let stderr = child.stderr.take().ok_or_else(|| anyhow!("no stderr"))?;
    *state.stdin.lock().unwrap() = child.stdin.take();
    *state.child.lock().unwrap() = Some(child);

    let out_app = app.clone();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            let _ = out_app.emit("codex", line);
        }
        let _ = out_app.emit("codex-exit", ());
    });
    let err_app = app.clone();
    std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            let _ = err_app.emit("codex-log", line);
        }
    });
    Ok(())
}

/// Write one JSON-RPC message to Codex.
#[tauri::command]
pub fn codex_send(state: State<'_, Codex>, line: String) -> Result<(), String> {
    let mut guard = state.stdin.lock().unwrap();
    let stdin = guard.as_mut().ok_or("Codex is not running")?;
    stdin
        .write_all(line.as_bytes())
        .and_then(|_| stdin.write_all(b"\n"))
        .and_then(|_| stdin.flush())
        .map_err(|e| format!("writing to Codex: {e}"))
}

#[tauri::command]
pub fn codex_stop(state: State<'_, Codex>) {
    state.stop();
}

/// Where Builder works and what it is told, for `thread/start` and
/// `thread/resume`.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CodexContext {
    cwd: PathBuf,
    instructions: String,
}

#[tauri::command]
pub async fn codex_context() -> Result<CodexContext, String> {
    blocking(|| {
        let s = Settings::load();
        let recipe = s.current.clone().ok_or_else(|| anyhow!("open a pack first"))?;
        let cwd = recipe.parent().map(Path::to_path_buf).ok_or_else(|| anyhow!("the recipe has no folder"))?;
        let file = recipe.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        Ok(CodexContext { cwd, instructions: instructions(&file) })
    })
    .await
}

fn instructions(recipe_file: &str) -> String {
    let skill = SKILL.split_once("\n---\n").map(|(_, body)| body).unwrap_or(SKILL);
    format!(
        "You are Builder, inside the Pip desktop app. The person reads your messages in a side panel \
next to their mod list and is not watching a terminal.

The open pack's recipe is `{recipe_file}` in the current folder. To change the list, edit that file \
directly; it is the only file you change. When your turn ends the app shows your edit as a proposal \
that the person accepts or discards, so make the whole change before you finish, then say in a few \
sentences what you changed and why.

Never run `pipnv apply` or `pipnv install`, and never start the game or Mod Organizer: installing \
happens when the person presses Install in the app. Read-only pipnv commands (search, mod, fomod, \
check, recipe check) and `pipnv plan` are fine.

The skill below mentions files in Pip's source repository, such as recipes/examples; they are not \
here. `pipnv --help` and the recipe itself show the format. If pipnv says it has no Nexus key or \
cannot reach Nexus, tell the person; do not work around it.

{skill}"
    )
}

/// Keep the recipe's text before Builder's turn.
#[tauri::command]
pub async fn proposal_begin(state: State<'_, Codex>, thread_id: String) -> Result<(), String> {
    let s = Settings::load();
    let path = s.current.clone().ok_or("open a pack first")?;
    let text = std::fs::read_to_string(&path).map_err(|e| format!("reading {}: {e}", path.display()))?;
    let mut snap = state.snapshot.lock().unwrap();
    // A proposal still waiting keeps its original text.
    match snap.as_mut() {
        Some(old) if old.path == path => old.thread = thread_id,
        _ => *snap = Some(Snapshot { path, text, thread: thread_id }),
    }
    Ok(())
}

#[derive(Serialize)]
pub struct Added {
    after: Option<String>,
    #[serde(rename = "mod")]
    mod_: ModView,
}

#[derive(Serialize)]
pub struct Changed {
    name: String,
    what: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Proposal {
    /// The Builder conversation it came from.
    thread_id: String,
    adds: Vec<Added>,
    removes: Vec<String>,
    changes: Vec<Changed>,
    /// Builder left the recipe unreadable; only Discard makes sense.
    error: Option<String>,
}

/// After a turn: what Builder changed in the recipe, or None.
#[tauri::command]
pub async fn proposal_check(state: State<'_, Codex>) -> Result<Option<Proposal>, String> {
    let Some(Snapshot { path, text: before, thread: thread_id }) = state.snapshot.lock().unwrap().clone() else {
        return Ok(None);
    };
    let after = std::fs::read_to_string(&path).map_err(|e| format!("reading {}: {e}", path.display()))?;
    if after == before {
        state.snapshot.lock().unwrap().take();
        return Ok(None);
    }
    let result = blocking(move || {
        let old = Recipe::parse(&before).context("the recipe before Builder's turn")?;
        let new = match Recipe::parse(&after).and_then(|r| r.validate().map(|_| r)) {
            Ok(r) => r,
            Err(e) => {
                return Ok(Proposal {
                    thread_id,
                    adds: vec![],
                    removes: vec![],
                    changes: vec![],
                    error: Some(format!("Builder left the recipe with a problem: {e:#}")),
                });
            }
        };
        let d = recipe::diff(&old, &new);
        let s = Settings::load();
        let mut view = pack_view(&s, &path)?;
        let adds = d
            .adds
            .into_iter()
            .filter_map(|(after, name)| {
                let i = view.mods.iter().position(|m| m.name == name)?;
                Some(Added { after, mod_: view.mods.remove(i) })
            })
            .collect();
        Ok(Proposal {
            thread_id,
            adds,
            removes: d.removes,
            changes: d.changes.into_iter().map(|(name, what)| Changed { name, what }).collect(),
            error: None,
        })
    })
    .await?;
    Ok(Some(result))
}

/// Keep Builder's edit. Returns the pack as it now is.
#[tauri::command]
pub async fn proposal_accept(state: State<'_, Codex>) -> Result<PackView, String> {
    state.snapshot.lock().unwrap().take();
    blocking(|| {
        let s = Settings::load();
        pack_view(&s, &s.current.clone().ok_or_else(|| anyhow!("no pack is open"))?)
    })
    .await
}

/// Put the recipe back as it was before Builder's turn.
#[tauri::command]
pub async fn proposal_discard(state: State<'_, Codex>) -> Result<PackView, String> {
    let snap = state.snapshot.lock().unwrap().take();
    blocking(move || {
        let s = Settings::load();
        if let Some(Snapshot { path, text, .. }) = snap {
            mo2::write_atomic(&path, &text)?;
        }
        pack_view(&s, &s.current.clone().ok_or_else(|| anyhow!("no pack is open"))?)
    })
    .await
}

/// Open a web page (the ChatGPT sign-in) in the default browser.
#[tauri::command]
pub fn open_url(app: AppHandle, url: String) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    if !url.starts_with("https://") {
        return Err("only https links open from Builder".into());
    }
    app.opener().open_url(url, None::<&str>).map_err(|e| e.to_string())
}
