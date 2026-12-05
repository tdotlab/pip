//! Builder: Pip's own agent on the person's ChatGPT plan.
//!
//! `auth` is the "Sign in with ChatGPT" flow OpenAI documents for local apps,
//! `responses` speaks the Responses route that sign-in opens, `tools` is
//! everything Builder can do (typed calls into pip-core, with the open recipe
//! as the only writable file), and `agent` runs a turn. This file holds the
//! Tauri commands and the proposal: the recipe's text before Builder's turn,
//! so the window can show the change and the person can accept or discard it.
//!
//! The window hears about everything on one `builder` event, `{method,
//! params}`: turn, item, error and account notifications.

pub mod agent;
pub mod auth;
pub mod responses;
pub mod tools;

use crate::pack::{Settings, blocking, pack_view};
use agent::{Thread, Threads};
use anyhow::{Context, anyhow};
use auth::{Endpoints, NotReady, Store};
use pip_core::mo2;
use pip_core::recipe::{self, Recipe};
use pip_core::view::{ModView, PackView};
use responses::{Ev, Failure, Features, Kind};
use serde::Serialize;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::{AppHandle, Emitter, State};

const INSTRUCTIONS: &str = include_str!("instructions.md");
const EXAMPLE: &str = include_str!("../../../../recipes/examples/vnv-utilities.toml");

/// The port the sign-in callback asks for first (any free port works).
const LOGIN_PORT: u16 = 1460;

pub struct Builder(Arc<Inner>);

struct Inner {
    ep: Endpoints,
    store: Store,
    threads: Threads,
    /// Serializes token refreshes and saves of the credential file.
    lock: Mutex<()>,
    /// The sign-in waiting for the browser, by its cancel flag.
    login: Mutex<Option<Arc<AtomicBool>>>,
    turn: Mutex<Option<Running>>,
    snapshot: Mutex<Option<Snapshot>>,
    /// Request parts the route turned down, dropped for the rest of the run.
    features: Mutex<Features>,
}

#[derive(Clone)]
struct Running {
    thread: String,
    turn: String,
    cancel: Arc<AtomicBool>,
}

#[derive(Clone)]
struct Snapshot {
    path: PathBuf,
    text: String,
    /// The Builder conversation whose turn changed it.
    thread: String,
}

impl Default for Builder {
    fn default() -> Builder {
        let dir = pip_core::config::config_dir()
            .map(|d| d.join("builder"))
            .unwrap_or_else(|_| std::env::temp_dir().join("pip-builder"));
        Builder(Arc::new(Inner {
            ep: Endpoints::openai(),
            store: Store::new(&dir),
            threads: Threads::new(&dir.join("threads")),
            lock: Mutex::new(()),
            login: Mutex::new(None),
            turn: Mutex::new(None),
            snapshot: Mutex::new(None),
            features: Mutex::new(Features::default()),
        }))
    }
}

impl Builder {
    /// Stop whatever is running (the app is closing).
    pub fn stop(&self) {
        if let Some(c) = self.0.login.lock().unwrap().take() {
            c.store(true, Ordering::Relaxed);
        }
        if let Some(r) = self.0.turn.lock().unwrap().as_ref() {
            r.cancel.store(true, Ordering::Relaxed);
        }
    }
}

fn notify(app: &AppHandle, method: &str, params: Value) {
    let _ = app.emit("builder", json!({"method": method, "params": params}));
}

// --- Account -------------------------------------------------------------------------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    /// "signedOut", "signedIn", "noPlan" (signed in without plan use) or
    /// "expired" (sign in again).
    state: &'static str,
    email: Option<String>,
    name: Option<String>,
    /// The person has seen the "You're using your ChatGPT plan" notice.
    welcomed: bool,
    signing_in: bool,
    /// The turn still running, if the window was reloaded during one.
    running: Option<Value>,
}

#[tauri::command]
pub fn builder_status(state: State<'_, Builder>) -> Status {
    let b = &state.0;
    let saved = b.store.load();
    let account = saved.active();
    let state_name = match account.map(|a| a.tokens.as_ref()) {
        None => "signedOut",
        Some(None) => "expired",
        Some(Some(t)) if !t.plan_enabled() => "noPlan",
        Some(Some(_)) => "signedIn",
    };
    Status {
        state: state_name,
        email: account.and_then(|a| a.email.clone()),
        name: account.and_then(|a| a.name.clone()),
        welcomed: saved.welcomed,
        signing_in: b.login.lock().unwrap().is_some(),
        running: b.turn.lock().unwrap().as_ref().map(|r| json!({"threadId": r.thread, "turnId": r.turn})),
    }
}

/// Start "Sign in with ChatGPT": open the browser and wait for it in the
/// background. The result arrives as `account/login/completed`. `fresh`
/// registers anew instead of signing in to the last account again.
#[tauri::command]
pub async fn builder_login(app: AppHandle, state: State<'_, Builder>, fresh: Option<bool>) -> Result<String, String> {
    let b = state.0.clone();
    if let Some(old) = b.login.lock().unwrap().take() {
        old.store(true, Ordering::Relaxed);
    }
    let saved = b.store.load();
    let reuse = if fresh.unwrap_or(false) { None } else { saved.active().or(saved.accounts.last()) };
    let attempt = auth::begin(&b.ep, &saved, reuse, LOGIN_PORT).map_err(|e| format!("{e:#}"))?;
    let url = attempt.url.clone();
    let cancel = Arc::new(AtomicBool::new(false));
    *b.login.lock().unwrap() = Some(cancel.clone());

    let bg = b.clone();
    let bg_app = app.clone();
    std::thread::spawn(move || {
        let result = auth::finish(attempt, &bg.ep, &bg.store, &bg.lock, &cancel);
        {
            let mut slot = bg.login.lock().unwrap();
            if slot.as_ref().is_some_and(|c| Arc::ptr_eq(c, &cancel)) {
                slot.take();
            }
        }
        let (success, outcome, error) = match result {
            Ok(auth::Outcome::SignedIn) => (true, "signedIn", None),
            Ok(auth::Outcome::NoPlan) => {
                (false, "noPlan", Some("You signed in, but Pip may not use your ChatGPT plan.".to_string()))
            }
            Ok(auth::Outcome::Declined) => (false, "declined", None),
            Ok(auth::Outcome::Cancelled) => (false, "cancelled", None),
            Err(e) => (false, "failed", Some(format!("{e:#}"))),
        };
        if success {
            *bg.features.lock().unwrap() = Features::default();
        }
        notify(&bg_app, "account/login/completed", json!({"success": success, "outcome": outcome, "error": error}));
        notify(&bg_app, "account/updated", json!({}));
    });

    use tauri_plugin_opener::OpenerExt;
    if let Err(e) = app.opener().open_url(&url, None::<&str>) {
        // The window shows the link to copy instead.
        eprintln!("opening the sign-in page: {e}");
    }
    Ok(url)
}

#[tauri::command]
pub fn builder_cancel_login(state: State<'_, Builder>) {
    if let Some(c) = state.0.login.lock().unwrap().take() {
        c.store(true, Ordering::Relaxed);
    }
}

/// Sign out: revoke the refresh token and forget the tokens. Returns whether
/// OpenAI confirmed the revocation.
#[tauri::command]
pub async fn builder_logout(app: AppHandle, state: State<'_, Builder>) -> Result<bool, String> {
    let b = state.0.clone();
    if let Some(r) = b.turn.lock().unwrap().as_ref() {
        r.cancel.store(true, Ordering::Relaxed);
    }
    let confirmed = blocking(move || auth::sign_out(&b.ep, &b.store, &b.lock)).await?;
    notify(&app, "account/updated", json!({}));
    Ok(confirmed)
}

/// The person dismissed the "You're using your ChatGPT plan" notice.
#[tauri::command]
pub fn builder_welcomed(state: State<'_, Builder>) -> Result<(), String> {
    let b = &state.0;
    let _guard = b.lock.lock().unwrap();
    let mut saved = b.store.load();
    saved.welcomed = true;
    b.store.save(&saved).map_err(|e| format!("{e:#}"))
}

/// A token for the model route, as a `Failure` when there is none.
fn token(b: &Inner, force: bool) -> Result<String, Failure> {
    auth::access_token(&b.ep, &b.store, &b.lock, force).map_err(|e| match e.downcast_ref::<NotReady>() {
        Some(n) => Failure::SignIn(n.to_string()),
        None => Failure::Net(format!("{e:#}")),
    })
}

/// The models this ChatGPT account may use with Pip, in OpenAI's order.
#[tauri::command]
pub async fn builder_models(state: State<'_, Builder>) -> Result<Vec<responses::Model>, String> {
    let b = state.0.clone();
    blocking(move || {
        let agent = auth::agent();
        let mut force = false;
        loop {
            match responses::models(&agent, &b.ep.api, &token(&b, force).map_err(|f| anyhow!(f.message()))?) {
                Err(Failure::Api(e)) if e.kind() == Kind::Reauth && !force => force = true,
                r => return r.map_err(|f| anyhow!(f.message())),
            }
        }
    })
    .await
}

// --- Conversations -------------------------------------------------------------------

fn current_recipe() -> anyhow::Result<PathBuf> {
    Settings::load().current.ok_or_else(|| anyhow!("open a pack first"))
}

#[tauri::command]
pub async fn builder_threads(state: State<'_, Builder>) -> Result<Vec<agent::Summary>, String> {
    let b = state.0.clone();
    blocking(move || Ok(b.threads.list(&current_recipe()?))).await
}

/// One conversation as the window shows it.
#[tauri::command]
pub async fn builder_thread(state: State<'_, Builder>, id: String) -> Result<Value, String> {
    let b = state.0.clone();
    blocking(move || {
        let t = b.threads.load(&id)?;
        Ok(json!({"id": t.id, "preview": t.preview, "turns": t.turns}))
    })
    .await
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Started {
    thread_id: String,
    turn_id: String,
}

fn instructions(ws: &tools::Workspace) -> String {
    let file = ws.recipe.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mo2 = match &ws.instance {
        Some(_) => "A Mod Organizer 2 instance is set up, so `check_setup` and the downloads tools work.",
        None => "No Mod Organizer 2 instance is set up yet, so `check_setup` and the downloads tools will say so.",
    };
    format!(
        "{}\n\n## This session\n\nThe open pack's recipe is `{file}`. {mo2}\n",
        INSTRUCTIONS.replace("{example}", EXAMPLE.trim())
    )
}

/// Send a message to Builder. Starts a new conversation when `thread_id` is
/// None. The turn runs in the background; its events arrive on `builder`.
#[tauri::command]
pub async fn builder_send(
    app: AppHandle,
    state: State<'_, Builder>,
    thread_id: Option<String>,
    text: String,
    model: String,
    effort: Option<String>,
) -> Result<Started, String> {
    let b = state.0.clone();
    if text.trim().is_empty() {
        return Err("write a message first".into());
    }
    if model.is_empty() {
        return Err("choose a model first".into());
    }
    if b.turn.lock().unwrap().is_some() {
        return Err("Builder is still working on the last message".into());
    }
    let prep = b.clone();
    let preview: String = text.trim().chars().take(80).collect();
    let (mut thread, ws) = blocking(move || {
        let s = Settings::load();
        let recipe = s.current.clone().ok_or_else(|| anyhow!("open a pack first"))?;
        let thread = match &thread_id {
            Some(id) => prep.threads.load(id)?,
            None => Thread {
                id: auth::random_id("thr"),
                recipe: recipe.clone(),
                preview,
                created_at: auth::now(),
                updated_at: auth::now(),
                ..Default::default()
            },
        };
        begin_proposal(&prep, &recipe, &thread.id)?;
        prep.threads.save(&thread)?;
        let ws = tools::Workspace { recipe, instance: s.instance().ok(), profile: s.profile.clone() };
        Ok((thread, ws))
    })
    .await?;

    let turn_id = auth::random_id("turn");
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let mut slot = b.turn.lock().unwrap();
        if slot.is_some() {
            return Err("Builder is still working on the last message".into());
        }
        *slot = Some(Running { thread: thread.id.clone(), turn: turn_id.clone(), cancel: cancel.clone() });
    }
    let started = Started { thread_id: thread.id.clone(), turn_id: turn_id.clone() };
    let user_text = text;
    std::thread::spawn(move || {
        let emit_app = app.clone();
        let emit = move |method: &str, params: Value| notify(&emit_app, method, params);
        let mut model = Live {
            b: b.clone(),
            model,
            effort,
            instructions: instructions(&ws),
            tools: tools::definitions(),
            cancel: cancel.clone(),
        };
        let account_app = app.clone();
        let mut on_failure = |f: &Failure| {
            let signed_out =
                matches!(f, Failure::SignIn(_)) || matches!(f, Failure::Api(e) if e.kind() == Kind::Reauth);
            if signed_out {
                notify(&account_app, "account/updated", json!({}));
            }
        };
        agent::run_turn(&mut model, &ws, &mut thread, &turn_id, &user_text, &emit, &cancel, &mut on_failure);
        if let Err(e) = b.threads.save(&thread) {
            eprintln!("saving the Builder conversation: {e:#}");
        }
        b.turn.lock().unwrap().take();
    });
    Ok(started)
}

#[tauri::command]
pub fn builder_stop(state: State<'_, Builder>) {
    if let Some(r) = state.0.turn.lock().unwrap().as_ref() {
        r.cancel.store(true, Ordering::Relaxed);
    }
}

// --- The model, live ------------------------------------------------------------------

/// Calls the Responses route. Each request runs on its own thread so Stop
/// works even while a read is blocked; a stopped request finishes reading on
/// its own and its result is dropped.
struct Live {
    b: Arc<Inner>,
    model: String,
    effort: Option<String>,
    instructions: String,
    tools: Vec<Value>,
    cancel: Arc<AtomicBool>,
}

enum Msg {
    Ev(Ev),
    Done(Result<Vec<Value>, Failure>),
}

/// Waits after temporary failures, before anything was shown.
const BACKOFF: [u64; 2] = [2, 6];
/// Request parts the route may turn down, one at a time.
const MAX_DEGRADE: usize = 4;

impl Live {
    /// Sleep, waking early when the turn is stopped. False if it was.
    fn wait(&self, secs: u64) -> bool {
        for _ in 0..secs * 5 {
            if self.cancel.load(Ordering::Relaxed) {
                return false;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        true
    }
}

impl agent::Model for Live {
    fn call(&mut self, input: &[Value], on: &mut dyn FnMut(Ev) -> bool) -> Result<Vec<Value>, Failure> {
        let (mut retries, mut degraded, mut force) = (0, 0, false);
        loop {
            let token = token(&self.b, force)?;
            let features = self.b.features.lock().unwrap().clone();
            let body = responses::body(
                &responses::Request {
                    model: &self.model,
                    effort: self.effort.as_deref(),
                    instructions: &self.instructions,
                    input,
                    tools: &self.tools,
                },
                &features,
            );
            let (tx, rx) = mpsc::channel();
            let api = self.b.ep.api.clone();
            let stop = self.cancel.clone();
            std::thread::spawn(move || {
                let agent = responses::stream_agent();
                let r = responses::send(&agent, &api, &token, &body, &mut |ev| {
                    !stop.load(Ordering::Relaxed) && tx.send(Msg::Ev(ev)).is_ok()
                });
                let _ = tx.send(Msg::Done(r));
            });

            let mut shown = false;
            let result = loop {
                match rx.recv_timeout(Duration::from_millis(200)) {
                    Ok(Msg::Ev(ev)) => {
                        shown = true;
                        if !on(ev) {
                            self.cancel.store(true, Ordering::Relaxed);
                            break Err(Failure::Stopped);
                        }
                    }
                    Ok(Msg::Done(r)) => break r,
                    Err(RecvTimeoutError::Timeout) if self.cancel.load(Ordering::Relaxed) => {
                        break Err(Failure::Stopped);
                    }
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => {
                        break Err(Failure::Net("the request ended unexpectedly".into()));
                    }
                }
            };
            if shown {
                return result;
            }
            match result {
                Err(Failure::Api(e)) => match e.kind() {
                    Kind::Unsupported if degraded < MAX_DEGRADE => {
                        let dropped = e.param.as_deref().is_some_and(|p| self.b.features.lock().unwrap().drop_for(p));
                        if !dropped {
                            return Err(Failure::Api(e));
                        }
                        degraded += 1;
                    }
                    Kind::Retry if retries < BACKOFF.len() => {
                        if !self.wait(BACKOFF[retries]) {
                            return Err(Failure::Stopped);
                        }
                        retries += 1;
                    }
                    Kind::Reauth if !force => force = true,
                    _ => return Err(Failure::Api(e)),
                },
                Err(Failure::Net(_)) if retries < BACKOFF.len() => {
                    if !self.wait(BACKOFF[retries]) {
                        return Err(Failure::Stopped);
                    }
                    retries += 1;
                }
                other => return other,
            }
        }
    }
}

// --- The proposal ----------------------------------------------------------------------

/// Keep the recipe's text before Builder's turn. A proposal still waiting
/// keeps its original text, so accepting or discarding covers every turn since.
fn begin_proposal(b: &Inner, path: &Path, thread: &str) -> anyhow::Result<()> {
    let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let mut snap = b.snapshot.lock().unwrap();
    match snap.as_mut() {
        Some(old) if old.path == path => old.thread = thread.to_string(),
        _ => *snap = Some(Snapshot { path: path.to_path_buf(), text, thread: thread.to_string() }),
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
    /// The recipe does not read; only Discard makes sense. (Builder's own
    /// edits are checked, so this means the file changed some other way.)
    error: Option<String>,
}

/// After a turn: what Builder changed in the recipe, or None.
#[tauri::command]
pub async fn proposal_check(state: State<'_, Builder>) -> Result<Option<Proposal>, String> {
    let Some(Snapshot { path, text: before, thread: thread_id }) = state.0.snapshot.lock().unwrap().clone() else {
        return Ok(None);
    };
    let after = std::fs::read_to_string(&path).map_err(|e| format!("reading {}: {e}", path.display()))?;
    if after == before {
        state.0.snapshot.lock().unwrap().take();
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
                    error: Some(format!("The recipe has a problem: {e:#}")),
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
pub async fn proposal_accept(state: State<'_, Builder>) -> Result<PackView, String> {
    state.0.snapshot.lock().unwrap().take();
    blocking(|| {
        let s = Settings::load();
        pack_view(&s, &s.current.clone().ok_or_else(|| anyhow!("no pack is open"))?)
    })
    .await
}

/// Put the recipe back as it was before Builder's turn.
#[tauri::command]
pub async fn proposal_discard(state: State<'_, Builder>) -> Result<PackView, String> {
    let snap = state.0.snapshot.lock().unwrap().take();
    blocking(move || {
        let s = Settings::load();
        if let Some(Snapshot { path, text, .. }) = snap {
            mo2::write_atomic(&path, &text)?;
        }
        pack_view(&s, &s.current.clone().ok_or_else(|| anyhow!("no pack is open"))?)
    })
    .await
}

/// Open a web page (ChatGPT's usage settings, a mod page) in the default browser.
#[tauri::command]
pub fn open_url(app: AppHandle, url: String) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    if !url.starts_with("https://") {
        return Err("only https links open from Builder".into());
    }
    app.opener().open_url(url, None::<&str>).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_instructions_carry_the_example_and_the_session() {
        let ws = tools::Workspace { recipe: PathBuf::from("C:\\Packs\\mine.toml"), instance: None, profile: None };
        let text = instructions(&ws);
        assert!(!text.contains("{example}"));
        assert!(text.contains("[[mod]]"));
        assert!(text.contains("`mine.toml`"));
        assert!(text.contains("No Mod Organizer 2 instance"));
    }
}
