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
pub mod chat;
pub mod responses;
pub mod tools;

use crate::pack::{Settings, blocking, pack_view};
use agent::{Thread, Threads};
use anyhow::{Context, anyhow};
use auth::{Endpoints, NotReady, Store};
use pip_core::recipe::{self, Recipe};
use pip_core::view::{ModView, PackView};
use responses::{Ev, Failure, Features, Kind};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::{AppHandle, Emitter, State};

const INSTRUCTIONS: &str = include_str!("instructions.md");
pub(crate) const EXAMPLE: &str = include_str!("../../../../recipes/examples/vnv-utilities.toml");

/// The port the sign-in callback asks for first (any free port works).
const LOGIN_PORT: u16 = 1460;

#[derive(Clone)]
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
    snapshot_file: PathBuf,
    /// Request parts the route turned down, dropped for the rest of the run.
    features: Mutex<Features>,
}

#[derive(Clone)]
struct Running {
    thread: String,
    turn: String,
    cancel: Arc<AtomicBool>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Snapshot {
    #[serde(default)]
    id: String,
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
            snapshot: Mutex::new(read_snapshot(&dir.join("proposal.json")).ok().flatten()),
            snapshot_file: dir.join("proposal.json"),
            features: Mutex::new(Features::default()),
        }))
    }
}

impl Builder {
    /// Acquire the boundary lock without checking for a pending snapshot.
    pub(crate) fn exclusive(&self) -> anyhow::Result<std::fs::File> {
        lock_boundary(&self.0)
    }

    /// Serialize desktop mutations with Builder, including across processes.
    pub(crate) fn idle(&self) -> anyhow::Result<std::fs::File> {
        let gate = self.exclusive()?;
        if read_snapshot(&self.0.snapshot_file)?.is_some() {
            anyhow::bail!("Accept or discard Builder's changes first");
        }
        Ok(gate)
    }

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
    /// While signed in: "chatgpt" or "apiKey".
    method: Option<&'static str>,
    /// With a key for another provider: its host, such as "openrouter.ai".
    provider: Option<String>,
    /// Non-secret identifier that changes when the active key, base URL path,
    /// or ChatGPT account changes, even on the same provider host.
    credential_id: Option<String>,
    email: Option<String>,
    name: Option<String>,
    /// The person has seen the "You're using your ChatGPT plan" notice.
    welcomed: bool,
    signing_in: bool,
    /// The turn still running, if the window was reloaded during one.
    running: Option<Value>,
}

fn status_of(b: &Inner) -> Status {
    let saved = b.store.load();
    let account = saved.active();
    let keyed = saved.api_key.is_some();
    let state_name = if keyed {
        "signedIn"
    } else {
        match account.map(|a| a.tokens.as_ref()) {
            None => "signedOut",
            Some(None) => "expired",
            Some(Some(t)) if !t.plan_enabled() => "noPlan",
            Some(Some(_)) => "signedIn",
        }
    };
    Status {
        state: state_name,
        method: match (keyed, state_name) {
            (true, _) => Some("apiKey"),
            (false, "signedIn") => Some("chatgpt"),
            _ => None,
        },
        provider: saved.api_base.as_deref().filter(|_| keyed).map(host_of),
        credential_id: auth::status_credential_id(&saved, &b.ep),
        email: if keyed { None } else { account.and_then(|a| a.email.clone()) },
        name: if keyed { None } else { account.and_then(|a| a.name.clone()) },
        // The plan notice has nothing to say about a key.
        welcomed: saved.welcomed || keyed,
        signing_in: b.login.lock().unwrap().is_some(),
        running: b.turn.lock().unwrap().as_ref().map(|r| json!({"threadId": r.thread, "turnId": r.turn})),
    }
}

#[tauri::command]
pub fn builder_status(state: State<'_, Builder>) -> Status {
    status_of(&state.0)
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
    let attempt = blocking({
        let b = b.clone();
        move || {
            let saved = b.store.ensure_host_id(&b.lock)?;
            let reuse = if fresh.unwrap_or(false) { None } else { saved.active().or(saved.accounts.last()) };
            auth::begin(&b.ep, &saved, reuse, LOGIN_PORT)
        }
    })
    .await?;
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
            if let Some(r) = bg.turn.lock().unwrap().as_ref() {
                r.cancel.store(true, Ordering::Relaxed);
            }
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

/// Use an OpenAI API key for Builder instead of a ChatGPT plan. The key is
/// checked against the API first and kept only when OpenAI accepts it.
#[tauri::command]
pub async fn builder_set_api_key(
    app: AppHandle,
    state: State<'_, Builder>,
    key: String,
    base_url: Option<String>,
) -> Result<(), String> {
    let b = state.0.clone();
    blocking({
        let b = b.clone();
        move || {
            let base = auth::normalize_base(base_url.as_deref().unwrap_or(""))?;
            let key = auth::check_key_shape(&key, base.is_some())?.to_string();
            let who = base.as_deref().map_or("OpenAI".to_string(), host_of);
            let found = match &base {
                None => responses::models(&auth::agent(), &b.ep.api, &key),
                Some(base) => chat::models(&auth::agent(), base, &key),
            };
            match found {
                Ok(_) => {}
                Err(Failure::Api(e)) if e.status == 401 => {
                    anyhow::bail!("{who} didn't accept that key. Check it and try again.")
                }
                Err(Failure::Api(e)) if e.status == 403 => {
                    anyhow::bail!("That key isn't allowed to list models. Give it read access to Models, or use an unrestricted key.")
                }
                Err(f) => anyhow::bail!(f.message()),
            }
            auth::set_api_key(&b.store, &b.lock, &key, base.as_deref())
        }
    })
    .await?;
    if let Some(r) = b.turn.lock().unwrap().as_ref() {
        r.cancel.store(true, Ordering::Relaxed);
    }
    *b.features.lock().unwrap() = Features::default();
    notify(&app, "account/updated", json!({}));
    Ok(())
}

/// Forget the API key (a saved ChatGPT sign-in, if any, is used again).
#[tauri::command]
pub async fn builder_clear_api_key(app: AppHandle, state: State<'_, Builder>) -> Result<(), String> {
    let b = state.0.clone();
    if let Some(r) = b.turn.lock().unwrap().as_ref() {
        r.cancel.store(true, Ordering::Relaxed);
    }
    blocking({
        let b = b.clone();
        move || auth::clear_api_key(&b.store, &b.lock)
    })
    .await?;
    *b.features.lock().unwrap() = Features::default();
    notify(&app, "account/updated", json!({}));
    Ok(())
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
    let confirmed = blocking({
        let b = b.clone();
        move || auth::sign_out(&b.ep, &b.store, &b.lock)
    })
    .await?;
    *b.features.lock().unwrap() = Features::default();
    notify(&app, "account/updated", json!({}));
    Ok(confirmed)
}

/// The person dismissed the "You're using your ChatGPT plan" notice.
#[tauri::command]
pub async fn builder_welcomed(state: State<'_, Builder>) -> Result<(), String> {
    let b = state.0.clone();
    blocking(move || {
        let _guard = b.lock.lock().unwrap();
        let _file_lock = b.store.lock_file()?;
        let mut saved = b.store.load_strict()?;
        saved.welcomed = true;
        b.store.save(&saved)
    })
    .await
}

/// An atomic token + route snapshot for the model call, as a `Failure` when there is none.
fn credentials(b: &Inner, force: bool) -> Result<auth::Credentials, Failure> {
    auth::access_credentials(&b.ep, &b.store, &b.lock, force).map_err(|e| match e.downcast_ref::<NotReady>() {
        Some(n) => Failure::SignIn(n.to_string()),
        None => Failure::Net(format!("{e:#}")),
    })
}

/// A provider's address as a short name: `https://openrouter.ai/api/v1` is `openrouter.ai`.
fn host_of(base: &str) -> String {
    let rest = base.split("://").nth(1).unwrap_or(base);
    rest.split('/').next().unwrap_or(rest).to_string()
}

/// The models this account or key may use with Pip, in the provider's order.
#[tauri::command]
pub async fn builder_models(state: State<'_, Builder>) -> Result<Vec<responses::Model>, String> {
    let b = state.0.clone();
    blocking(move || {
        let agent = auth::agent();
        let mut force = false;
        loop {
            let creds = credentials(&b, force).map_err(|f| anyhow!(f.message()))?;
            let listed = if creds.via_chat {
                chat::models(&agent, &creds.api, &creds.token)
            } else {
                responses::models(&agent, &creds.api, &creds.token)
            };
            match listed {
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
    let (mut thread, ws, gate) = blocking(move || {
        let gate = lock_boundary(&prep)?;
        if read_snapshot(&prep.snapshot_file)?.is_some() {
            anyhow::bail!("Accept or discard Builder's changes first");
        }
        if prep.turn.lock().unwrap().is_some() {
            anyhow::bail!("Builder is still working on the last message");
        }
        let s = Settings::load();
        let recipe = s.current.clone().ok_or_else(|| anyhow!("open a pack first"))?;
        let thread = match &thread_id {
            Some(id) => {
                let t = prep.threads.load(id)?;
                if !(t.recipe == recipe || t.recipe.to_string_lossy().eq_ignore_ascii_case(&recipe.to_string_lossy())) {
                    anyhow::bail!("that conversation belongs to a different pack");
                }
                t
            }
            None => Thread {
                id: auth::random_id("thr"),
                recipe: recipe.clone(),
                preview,
                created_at: auth::now(),
                updated_at: auth::now(),
                ..Default::default()
            },
        };
        prep.threads.save(&thread)?;
        begin_proposal(&prep, &recipe, &thread.id)?;
        let ws = tools::Workspace { recipe, instance: s.instance().ok(), profile: s.profile.clone() };
        Ok((thread, ws, gate))
    })
    .await?;

    let turn_id = auth::random_id("turn");
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let mut slot = b.turn.lock().unwrap();
        if slot.is_some() {
            let _ = std::fs::remove_file(&b.snapshot_file);
            b.snapshot.lock().unwrap().take();
            return Err("Builder is still working on the last message".into());
        }
        *slot = Some(Running { thread: thread.id.clone(), turn: turn_id.clone(), cancel: cancel.clone() });
    }
    let bound = credentials(&b, false).ok().map(|c| c.identity);
    let started = Started { thread_id: thread.id.clone(), turn_id: turn_id.clone() };
    let user_text = text;
    std::thread::spawn(move || {
        let emit_app = app.clone();
        let completed = Mutex::new(None);
        let emit = |method: &str, params: Value| {
            if method == "turn/completed" {
                *completed.lock().unwrap() = Some(params);
            } else {
                notify(&emit_app, method, params);
            }
        };
        let mut model = Live {
            b: b.clone(),
            model,
            effort,
            instructions: instructions(&ws),
            tools: tools::definitions(),
            cancel: cancel.clone(),
            bound,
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
        drop(gate);
        if let Some(params) = completed.into_inner().unwrap() {
            notify(&app, "turn/completed", params);
        }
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
    /// Credential/provider identity bound to this turn. If credentials switch
    /// to another provider, key, or account mid-turn, subsequent calls fail
    /// closed instead of sending existing turn context to the new provider.
    bound: Option<auth::CredentialIdentity>,
}

enum Msg {
    Ev(Ev),
    Done(Result<Vec<Value>, Failure>),
}

/// Waits after temporary failures, before anything was shown.
const BACKOFF: [u64; 2] = [2, 6];
/// Request parts the route may turn down, one at a time.
const MAX_DEGRADE: usize = 5;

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
        let (mut retries, mut degraded, mut force, mut reauthed) = (0, 0, false, false);
        loop {
            let auth::Credentials { token, api, via_chat, identity } =
                credentials(&self.b, std::mem::take(&mut force))?;
            match &self.bound {
                Some(expected) if *expected != identity => {
                    return Err(Failure::SignIn(
                        "Your AI account or provider changed during this turn. Start a new turn with the selected provider.".into(),
                    ));
                }
                None => self.bound = Some(identity),
                Some(_) => {}
            }
            let features = self.b.features.lock().unwrap().clone();
            let request = responses::Request {
                model: &self.model,
                effort: self.effort.as_deref(),
                instructions: &self.instructions,
                input,
                tools: &self.tools,
            };
            let body = if via_chat { chat::body(&request) } else { responses::body(&request, &features) };
            let (tx, rx) = mpsc::channel();
            let stop = self.cancel.clone();
            std::thread::spawn(move || {
                let agent = responses::stream_agent();
                let mut forward = |ev| !stop.load(Ordering::Relaxed) && tx.send(Msg::Ev(ev)).is_ok();
                let r = if via_chat {
                    chat::send(&agent, &api, &token, &body, &mut forward)
                } else {
                    responses::send(&agent, &api, &token, &body, &mut forward)
                };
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
                    Kind::Reauth if !reauthed => {
                        force = true;
                        reauthed = true;
                    }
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

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

fn sync_parent_dir(path: &Path) {
    #[cfg(unix)]
    if let Some(parent) = path.parent() {
        let _ = std::fs::File::open(parent).and_then(|d| d.sync_all());
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// Write via a synced unique sibling temp file and rename over `path`.
fn write_synced(path: &Path, text: &str) -> anyhow::Result<()> {
    use std::io::Write;
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let stem = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "recipe".into());
    let mut n = 0u64;
    let (tmp, mut file) = loop {
        let candidate = parent.join(format!(".{stem}.{}-{n}.pip-tmp", auth::random_id("tmp")));
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&candidate) {
            Ok(f) => break (candidate, f),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => n += 1,
            Err(e) => return Err(e).with_context(|| format!("creating {}", candidate.display())),
        }
    };
    let res = file
        .write_all(text.as_bytes())
        .with_context(|| format!("writing {}", tmp.display()))
        .and_then(|()| file.sync_all().with_context(|| format!("syncing {}", tmp.display())));
    drop(file);
    if let Err(e) = res {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    if let Err(e) = std::fs::rename(&tmp, path).with_context(|| format!("replacing {}", path.display())) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    sync_parent_dir(path);
    Ok(())
}

enum SnapshotState {
    None,
    Valid(Snapshot),
    Corrupt { revision: String, error: String },
}

fn read_snapshot(path: &Path) -> anyhow::Result<Option<Snapshot>> {
    match std::fs::read(path) {
        Ok(data) => Ok(Some(serde_json::from_slice(&data).context("reading Builder's saved proposal")?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn inspect_snapshot(path: &Path) -> anyhow::Result<SnapshotState> {
    match std::fs::read(path) {
        Ok(data) => match serde_json::from_slice::<Snapshot>(&data) {
            Ok(snap) => Ok(SnapshotState::Valid(snap)),
            Err(e) => {
                Ok(SnapshotState::Corrupt { revision: format!("corrupt:{}", sha256_hex(&data)), error: e.to_string() })
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(SnapshotState::None),
        Err(e) => Err(e.into()),
    }
}

fn revision_of(snap: &Snapshot) -> String {
    let content_part = match std::fs::read(&snap.path) {
        Ok(bytes) => sha256_hex(&bytes),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => "missing".to_string(),
        Err(e) => format!("unreadable-{:?}", e.kind()),
    };
    format!("{}:{}", snap.id, content_part)
}

#[cfg(test)]
fn proposal_revision(b: &Inner) -> anyhow::Result<String> {
    let _gate = lock_boundary(b)?;
    match inspect_snapshot(&b.snapshot_file)? {
        SnapshotState::None => anyhow::bail!("no Builder proposal is pending"),
        SnapshotState::Valid(snap) => Ok(revision_of(&snap)),
        SnapshotState::Corrupt { revision, .. } => Ok(revision),
    }
}

fn peek_revision(b: &Inner) -> anyhow::Result<Option<String>> {
    match inspect_snapshot(&b.snapshot_file)? {
        SnapshotState::None => Ok(None),
        SnapshotState::Valid(snap) => Ok(Some(revision_of(&snap))),
        SnapshotState::Corrupt { revision, .. } => Ok(Some(revision)),
    }
}

fn lock_boundary(b: &Inner) -> anyhow::Result<std::fs::File> {
    let path = b.snapshot_file.with_extension("lock");
    std::fs::create_dir_all(path.parent().unwrap())?;
    let file = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(path)?;
    file.try_lock().map_err(|e| anyhow!("Builder or another pack operation is in progress: {e}"))?;
    Ok(file)
}

/// Keep the recipe's text before Builder's turn until it is resolved.
fn begin_proposal(b: &Inner, path: &Path, thread: &str) -> anyhow::Result<()> {
    let mut snap = b.snapshot.lock().unwrap();
    if read_snapshot(&b.snapshot_file)?.is_some() {
        anyhow::bail!("Accept or discard Builder's changes before starting another turn");
    }
    let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let snapshot = Snapshot { id: auth::random_id("prop"), path: path.to_path_buf(), text, thread: thread.to_string() };
    std::fs::create_dir_all(b.snapshot_file.parent().unwrap())?;
    let mut n = 0u64;
    let tmp = loop {
        let candidate = b.snapshot_file.with_extension(format!("tmp-{n}"));
        if !candidate.exists() {
            break candidate;
        }
        n += 1;
    };
    let bytes = serde_json::to_vec(&snapshot)?;
    let write_res: anyhow::Result<()> = (|| {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp, &b.snapshot_file).context("creating Builder's proposal snapshot")?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    sync_parent_dir(&b.snapshot_file);
    *snap = Some(snapshot);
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
    id: String,
    revision: String,
    /// The Builder conversation it came from.
    thread_id: String,
    pack_changes: Vec<String>,
    adds: Vec<Added>,
    removes: Vec<String>,
    /// Pre-removal metadata so the Mods table can still render removed rows after reload.
    removed_mods: Vec<Added>,
    changes: Vec<Changed>,
    can_accept: bool,
    corrupt: bool,
    /// The recipe does not read; only Discard makes sense. (Builder's own
    /// edits are checked, so this means the file changed some other way.)
    error: Option<String>,
}

fn error_proposal(id: String, revision: String, thread_id: String, corrupt: bool, message: String) -> Proposal {
    Proposal {
        id,
        revision,
        thread_id,
        pack_changes: vec![],
        adds: vec![],
        removes: vec![],
        removed_mods: vec![],
        changes: vec![],
        can_accept: false,
        corrupt,
        error: Some(message),
    }
}

fn removed_mod_view(m: &recipe::ModEntry) -> ModView {
    ModView {
        name: m.name.clone(),
        category: m.category.clone(),
        target: m.target,
        enabled: m.enabled,
        why: m.why.clone(),
        steps: m.steps.clone(),
        nexus: m.nexus,
        url: m.url.clone(),
        archive: m.archive.clone(),
        subdir: m.subdir.clone(),
        fomod: m.fomod.clone(),
        nexus_name: None,
        author: None,
        version: None,
        files: vec![],
        plugins: vec![],
        status: if m.enabled { pip_core::view::Status::Installed } else { pip_core::view::Status::Disabled },
        changed: false,
        warnings: vec![],
    }
}

fn diff_pack(old: &Recipe, new: &Recipe) -> Vec<String> {
    let mut out = Vec::new();
    if old.pack.name != new.pack.name {
        out.push(format!("pack name: \"{}\" -> \"{}\"", old.pack.name, new.pack.name));
    }
    if old.pack.game != new.pack.game {
        out.push(format!("pack game: \"{}\" -> \"{}\"", old.pack.game, new.pack.game));
    }
    if old.pack.description != new.pack.description {
        out.push("description changed".into());
    }
    if old.pack.author != new.pack.author {
        out.push("author changed".into());
    }
    out
}

fn check_proposal(b: &Inner, view: impl FnOnce(&Path) -> anyhow::Result<PackView>) -> anyhow::Result<Option<Proposal>> {
    let _gate = lock_boundary(b)?;
    let snap = match inspect_snapshot(&b.snapshot_file)? {
        SnapshotState::None => return Ok(None),
        SnapshotState::Corrupt { revision, error } => {
            return Ok(Some(error_proposal(
                String::new(),
                revision,
                String::new(),
                true,
                format!(
                    "Builder's saved proposal ({}) can't be read: {error}. Pip won't change the pack until it is dealt with. Check the recipe by hand, then set the saved proposal aside (it is moved, not deleted).",
                    b.snapshot_file.display()
                ),
            )));
        }
        SnapshotState::Valid(s) => s,
    };
    let revision = revision_of(&snap);
    let after = match std::fs::read_to_string(&snap.path) {
        Ok(s) => s,
        Err(e) => {
            return Ok(Some(error_proposal(
                snap.id,
                revision,
                snap.thread,
                false,
                format!(
                    "Couldn't read {} ({e}). Discard puts back the version from before Builder's turn.",
                    snap.path.display()
                ),
            )));
        }
    };
    if after == snap.text {
        std::fs::remove_file(&b.snapshot_file)?;
        b.snapshot.lock().unwrap().take();
        return Ok(None);
    }
    let old = match Recipe::parse(&snap.text) {
        Ok(r) => r,
        Err(e) => {
            return Ok(Some(error_proposal(
                snap.id,
                revision,
                snap.thread,
                false,
                format!("The recipe before Builder's turn couldn't be parsed ({e:#}). Discard puts that file back."),
            )));
        }
    };
    let new = match Recipe::parse(&after).and_then(|r| r.validate().map(|_| r)) {
        Ok(r) => r,
        Err(e) => {
            return Ok(Some(error_proposal(
                snap.id,
                revision,
                snap.thread,
                false,
                format!("The recipe has a problem: {e:#}"),
            )));
        }
    };
    let pack_changes = diff_pack(&old, &new);
    let d = recipe::diff(&old, &new);
    let adds = if d.adds.is_empty() {
        vec![]
    } else {
        let mut v = match view(&snap.path) {
            Ok(v) => v,
            Err(e) => {
                return Ok(Some(error_proposal(
                    snap.id,
                    revision,
                    snap.thread,
                    false,
                    format!("Couldn't read the pack to list the changes: {e:#}"),
                )));
            }
        };
        d.adds
            .into_iter()
            .filter_map(|(after, name)| {
                let i = v.mods.iter().position(|m| m.name == name)?;
                Some(Added { after, mod_: v.mods.remove(i) })
            })
            .collect()
    };
    let removed_mods: Vec<Added> = d
        .removes
        .iter()
        .filter_map(|name| {
            let idx = old.mods.iter().position(|m| m.name == *name)?;
            let after = idx.checked_sub(1).map(|i| old.mods[i].name.clone());
            Some(Added { after, mod_: removed_mod_view(&old.mods[idx]) })
        })
        .collect();
    Ok(Some(Proposal {
        id: snap.id,
        revision,
        thread_id: snap.thread,
        pack_changes,
        adds,
        removes: d.removes,
        removed_mods,
        changes: d.changes.into_iter().map(|(name, what)| Changed { name, what }).collect(),
        can_accept: true,
        corrupt: false,
        error: None,
    }))
}

/// After a turn: what Builder changed in the recipe, or None.
#[tauri::command]
pub async fn proposal_check(state: State<'_, Builder>) -> Result<Option<Proposal>, String> {
    let b = state.0.clone();
    blocking(move || check_proposal(&b, |path| pack_view(&Settings::load(), path))).await
}

/// Lightweight check for whether a proposal snapshot exists and its current revision.
#[tauri::command]
pub async fn proposal_peek(state: State<'_, Builder>) -> Result<Option<String>, String> {
    let b = state.0.clone();
    blocking(move || peek_revision(&b)).await
}

fn resolve_proposal<T>(
    b: &Inner,
    accept: bool,
    revision: &str,
    view: impl FnOnce(&Path) -> anyhow::Result<T>,
) -> anyhow::Result<Option<T>> {
    let _gate = lock_boundary(b)?;
    let snap = read_snapshot(&b.snapshot_file)?.ok_or_else(|| anyhow!("no Builder proposal is pending"))?;
    if revision_of(&snap) != revision {
        anyhow::bail!(
            "The recipe or Builder's proposal changed since you reviewed it. Look at it again before deciding."
        );
    }
    if accept {
        Recipe::load(&snap.path)?.validate()?;
        let result = view(&snap.path)?;
        std::fs::remove_file(&b.snapshot_file)?;
        b.snapshot.lock().unwrap().take();
        return Ok(Some(result));
    }
    write_synced(&snap.path, &snap.text)?;
    std::fs::remove_file(&b.snapshot_file)?;
    b.snapshot.lock().unwrap().take();
    Ok(view(&snap.path).ok())
}

fn set_aside(b: &Inner, revision: &str) -> anyhow::Result<()> {
    let _gate = lock_boundary(b)?;
    match inspect_snapshot(&b.snapshot_file)? {
        SnapshotState::None => anyhow::bail!("no Builder proposal is pending"),
        SnapshotState::Valid(_) => anyhow::bail!("The saved proposal is readable; accept or discard it instead."),
        SnapshotState::Corrupt { revision: current, .. } => {
            if current != revision {
                anyhow::bail!(
                    "The saved proposal changed since you checked it. Look at it again before setting it aside."
                );
            }
            let backup = b.snapshot_file.with_file_name(format!("proposal.corrupt-{}.json", auth::now()));
            std::fs::rename(&b.snapshot_file, &backup)
                .with_context(|| format!("moving {} to {}", b.snapshot_file.display(), backup.display()))?;
            sync_parent_dir(&backup);
            b.snapshot.lock().unwrap().take();
            Ok(())
        }
    }
}

/// Keep Builder's edit. Returns the pack as it now is.
#[tauri::command]
pub async fn proposal_accept(state: State<'_, Builder>, revision: String) -> Result<PackView, String> {
    let b = state.0.clone();
    blocking(move || {
        resolve_proposal(&b, true, &revision, |path| pack_view(&Settings::load(), path))?
            .ok_or_else(|| anyhow!("could not reload the pack"))
    })
    .await
}

/// Put the recipe back as it was before Builder's turn.
#[tauri::command]
pub async fn proposal_discard(state: State<'_, Builder>, revision: String) -> Result<Option<PackView>, String> {
    let b = state.0.clone();
    blocking(move || resolve_proposal(&b, false, &revision, |path| pack_view(&Settings::load(), path))).await
}

/// Move a corrupt saved proposal aside so the pack can be used again.
#[tauri::command]
pub async fn proposal_set_aside(state: State<'_, Builder>, revision: String) -> Result<(), String> {
    let b = state.0.clone();
    blocking(move || set_aside(&b, &revision)).await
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
    fn stale_decision_cannot_discard_a_new_revision_or_proposal() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("recipe.toml");
        std::fs::write(&path, "original").unwrap();
        let b = test_builder(t.path());
        begin_proposal(&b, &path, "thread").unwrap();
        std::fs::write(&path, "first edit").unwrap();
        let first = proposal_revision(&b).unwrap();
        std::fs::write(&path, "external edit").unwrap();
        assert!(resolve_proposal(&b, false, &first, |_| Ok(())).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "external edit");
        let second = proposal_revision(&b).unwrap();
        resolve_proposal(&b, false, &second, |_| Ok(())).unwrap();
        begin_proposal(&b, &path, "thread").unwrap();
        std::fs::write(&path, "first edit").unwrap();
        assert!(resolve_proposal(&b, false, &first, |_| Ok(())).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "first edit");
    }

    #[test]
    fn a_pending_proposal_cannot_be_overwritten_by_another_pack() {
        let t = tempfile::tempdir().unwrap();
        let a = t.path().join("a.toml");
        let b = t.path().join("b.toml");
        std::fs::write(&a, "original a").unwrap();
        std::fs::write(&b, "original b").unwrap();
        let builder = test_builder(t.path());
        begin_proposal(&builder, &a, "one").unwrap();
        std::fs::write(&a, "edited a").unwrap();
        assert!(begin_proposal(&builder, &b, "two").is_err());
        let snapshot = builder.snapshot.lock().unwrap().clone().unwrap();
        assert_eq!(snapshot.path, a);
        assert_eq!(snapshot.text, "original a");
    }

    fn test_builder(dir: &Path) -> Inner {
        Inner {
            ep: Endpoints::openai(),
            store: Store::new(dir),
            threads: Threads::new(&dir.join("threads")),
            lock: Mutex::new(()),
            login: Mutex::new(None),
            turn: Mutex::new(None),
            snapshot: Mutex::new(read_snapshot(&dir.join("proposal.json")).unwrap()),
            snapshot_file: dir.join("proposal.json"),
            features: Mutex::new(Features::default()),
        }
    }

    #[test]
    fn a_turn_snapshots_the_original_on_disk_before_edits() {
        let t = tempfile::tempdir().unwrap();
        let recipe = t.path().join("recipe.toml");
        std::fs::write(&recipe, "original").unwrap();
        let b = test_builder(t.path());
        begin_proposal(&b, &recipe, "thread").unwrap();
        assert!(t.path().join("proposal.json").is_file(), "the original must survive a crash before Builder edits");
    }

    #[test]
    fn restarting_recovers_the_pending_snapshot() {
        let t = tempfile::tempdir().unwrap();
        let recipe = t.path().join("recipe.toml");
        std::fs::write(&recipe, "original").unwrap();
        begin_proposal(&test_builder(t.path()), &recipe, "thread").unwrap();
        std::fs::write(&recipe, "unaccepted").unwrap();
        let restarted = test_builder(t.path());
        let recovered = restarted.snapshot.lock().unwrap().clone().expect("pending proposal must survive restart");
        assert_eq!(recovered.text, "original");
        assert_eq!(recovered.path, recipe);
    }

    #[test]
    fn pending_proposal_blocks_pack_mutations_even_after_restart() {
        let t = tempfile::tempdir().unwrap();
        let recipe = t.path().join("recipe.toml");
        std::fs::write(&recipe, "original").unwrap();
        let builder = Builder(Arc::new(test_builder(t.path())));
        begin_proposal(&builder.0, &recipe, "thread").unwrap();
        assert!(builder.idle().is_err());
        let restarted = Builder(Arc::new(test_builder(t.path())));
        assert!(restarted.idle().is_err());
        std::fs::write(&builder.0.snapshot_file, "corrupt").unwrap();
        assert!(restarted.idle().is_err(), "unreadable snapshots must fail closed");
    }

    #[test]
    fn pack_operations_and_turns_exclude_each_other_across_instances() {
        let t = tempfile::tempdir().unwrap();
        let a = Builder(Arc::new(test_builder(t.path())));
        let b = Builder(Arc::new(test_builder(t.path())));
        let install = a.idle().unwrap();
        assert!(lock_boundary(&b.0).is_err(), "turn must not start during install");
        drop(install);
        let turn = lock_boundary(&a.0).unwrap();
        assert!(b.idle().is_err(), "install or pack switch must not start during turn");
        drop(turn);
        assert!(b.idle().is_ok());
    }

    #[test]
    fn recovered_proposal_can_be_discarded_and_releases_the_gate() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("recipe.toml");
        std::fs::write(&path, "[pack]\nname = 'Before'\n").unwrap();
        let before = test_builder(t.path());
        begin_proposal(&before, &path, "thread").unwrap();
        std::fs::write(&path, "[pack]\nname = 'After'\n").unwrap();
        drop(before);
        let after = Builder(Arc::new(test_builder(t.path())));
        let rev = proposal_revision(&after.0).unwrap();
        resolve_proposal(&after.0, false, &rev, |p| Ok(std::fs::read_to_string(p)?)).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "[pack]\nname = 'Before'\n");
        assert!(!after.0.snapshot_file.exists());
        assert!(after.idle().is_ok());
    }

    #[test]
    fn failed_resolution_retains_snapshot_and_blocks_pack_operations() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("recipe.toml");
        std::fs::write(&path, "[pack]\nname = 'Before'\n").unwrap();
        let builder = Builder(Arc::new(test_builder(t.path())));
        begin_proposal(&builder.0, &path, "thread").unwrap();
        std::fs::write(&path, "[pack]\nname = 'After'\n").unwrap();
        let rev = proposal_revision(&builder.0).unwrap();
        assert!(
            resolve_proposal(&builder.0, true, &rev, |_| -> anyhow::Result<()> { anyhow::bail!("view failed") })
                .is_err()
        );
        assert!(builder.0.snapshot_file.exists());
        assert!(builder.idle().is_err());
        resolve_proposal(&builder.0, true, &rev, |_| Ok(())).unwrap();
        assert_eq!(std::fs::read_to_string(path).unwrap(), "[pack]\nname = 'After'\n");
        assert!(builder.idle().is_ok());
    }

    #[test]
    fn boundary_lock_child() {
        let Some(dir) = std::env::var_os("PIP_TEST_LOCK_CHILD") else { return };
        let builder = Builder(Arc::new(test_builder(Path::new(&dir))));
        assert!(builder.idle().is_err(), "another process holds the turn gate");
    }

    #[test]
    fn turn_gate_blocks_a_separate_process() {
        let t = tempfile::tempdir().unwrap();
        let builder = test_builder(t.path());
        let _turn = lock_boundary(&builder).unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "builder::tests::boundary_lock_child", "--nocapture"])
            .env("PIP_TEST_LOCK_CHILD", t.path())
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[test]
    fn crash_recovery_child() {
        let Some(dir) = std::env::var_os("PIP_TEST_CRASH_CHILD") else { return };
        let dir = Path::new(&dir);
        let b = test_builder(dir);
        let _gate = lock_boundary(&b).unwrap();
        begin_proposal(&b, &dir.join("recipe.toml"), "thread").unwrap();
        std::fs::write(dir.join("recipe.toml"), "[pack]\nname = 'Unaccepted'\n").unwrap();
        // Exit without dropping the gate or returning through the test harness.
        std::process::exit(0);
    }

    #[test]
    fn abrupt_process_exit_preserves_a_discardable_proposal() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("recipe.toml");
        std::fs::write(&path, "[pack]\nname = 'Original'\n").unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "builder::tests::crash_recovery_child", "--nocapture"])
            .env("PIP_TEST_CRASH_CHILD", t.path())
            .status()
            .unwrap();
        assert!(status.success());
        let restarted = Builder(Arc::new(test_builder(t.path())));
        assert!(restarted.idle().is_err());
        let rev = proposal_revision(&restarted.0).unwrap();
        resolve_proposal(&restarted.0, false, &rev, |_| Ok(())).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "[pack]\nname = 'Original'\n");
        assert!(restarted.idle().is_ok());
    }

    #[test]
    fn accept_rejects_a_revision_from_before_an_external_edit() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("recipe.toml");
        std::fs::write(&path, "[pack]\nname = 'Before'\n").unwrap();
        let b = test_builder(t.path());
        begin_proposal(&b, &path, "thread").unwrap();
        std::fs::write(&path, "[pack]\nname = 'Reviewed'\n").unwrap();
        let reviewed = proposal_revision(&b).unwrap();
        std::fs::write(&path, "[pack]\nname = 'External'\n").unwrap();
        assert!(resolve_proposal(&b, true, &reviewed, |_| Ok(())).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "[pack]\nname = 'External'\n");
    }

    #[test]
    fn missing_recipe_yields_a_discardable_error_proposal() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("recipe.toml");
        std::fs::write(&path, "[pack]\nname = 'Before'\n").unwrap();
        let b = Builder(Arc::new(test_builder(t.path())));
        begin_proposal(&b.0, &path, "thread").unwrap();
        std::fs::remove_file(&path).unwrap();
        let p = check_proposal(&b.0, |_| anyhow::bail!("should not read view")).unwrap().unwrap();
        assert!(!p.can_accept);
        assert!(!p.corrupt);
        assert!(p.error.as_deref().unwrap_or("").contains("Discard"));
        resolve_proposal(&b.0, false, &p.revision, |_| Ok(())).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "[pack]\nname = 'Before'\n");
        assert!(b.idle().is_ok());
    }

    #[test]
    fn corrupt_snapshot_can_only_be_set_aside_with_its_revision() {
        let t = tempfile::tempdir().unwrap();
        let b = Builder(Arc::new(test_builder(t.path())));
        std::fs::write(&b.0.snapshot_file, "{not valid json").unwrap();
        let p = check_proposal(&b.0, |_| anyhow::bail!("should not read view")).unwrap().unwrap();
        assert!(p.corrupt);
        assert!(!p.can_accept);
        assert!(p.revision.starts_with("corrupt:"));
        assert!(set_aside(&b.0, "corrupt:wrong").is_err());
        assert!(b.0.snapshot_file.exists());
        set_aside(&b.0, &p.revision).unwrap();
        assert!(!b.0.snapshot_file.exists());
        assert!(b.idle().is_ok());
        let moved: Vec<_> = std::fs::read_dir(t.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().starts_with("proposal.corrupt-"))
            .collect();
        assert_eq!(moved.len(), 1);
        assert_eq!(std::fs::read_to_string(moved[0].path()).unwrap(), "{not valid json");
    }

    #[test]
    fn pack_level_changes_are_listed() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("recipe.toml");
        std::fs::write(&path, "[pack]\nname = 'Before'\n").unwrap();
        let b = test_builder(t.path());
        begin_proposal(&b, &path, "thread").unwrap();
        std::fs::write(&path, "[pack]\nname = 'After'\ndescription = 'Updated'\n").unwrap();
        let p = check_proposal(&b, |_| anyhow::bail!("no adds, view should not be called")).unwrap().unwrap();
        assert!(p.can_accept);
        assert!(p.pack_changes.iter().any(|c| c.contains("Before") && c.contains("After")));
        assert!(p.pack_changes.iter().any(|c| c.contains("description")));
    }

    #[test]
    fn peek_matches_check() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("recipe.toml");
        std::fs::write(&path, "[pack]\nname = 'Before'\n").unwrap();
        let b = test_builder(t.path());
        assert_eq!(peek_revision(&b).unwrap(), None);
        begin_proposal(&b, &path, "thread").unwrap();
        std::fs::write(&path, "[pack]\nname = 'After'\n").unwrap();
        let checked = check_proposal(&b, |_| anyhow::bail!("no adds")).unwrap().unwrap();
        assert_eq!(peek_revision(&b).unwrap().as_deref(), Some(checked.revision.as_str()));

        std::fs::write(&b.snapshot_file, "corrupt!").unwrap();
        let corrupt = check_proposal(&b, |_| anyhow::bail!("corrupt")).unwrap().unwrap();
        assert_eq!(peek_revision(&b).unwrap().as_deref(), Some(corrupt.revision.as_str()));
    }

    #[test]
    fn play_gate_excludes_install_across_instances() {
        let t = tempfile::tempdir().unwrap();
        let a = Builder(Arc::new(test_builder(t.path())));
        let b = Builder(Arc::new(test_builder(t.path())));
        let install = a.idle().unwrap();
        assert!(b.exclusive().is_err(), "Play must not start during install");
        drop(install);
        let play = b.exclusive().unwrap();
        assert!(a.idle().is_err(), "install must not start while Play holds the gate");
        drop(play);
        assert!(a.idle().is_ok());
    }

    #[test]
    fn discarding_unparseable_preturn_recipe_clears_proposal() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("recipe.toml");
        std::fs::write(&path, "not valid toml = =").unwrap();
        let b = test_builder(t.path());
        begin_proposal(&b, &path, "thread").unwrap();
        std::fs::write(&path, "[pack]\nname = 'Edited'\n").unwrap();
        let rev = proposal_revision(&b).unwrap();
        let view =
            resolve_proposal(&b, false, &rev, |_| -> anyhow::Result<()> { anyhow::bail!("parse fail") }).unwrap();
        assert!(view.is_none());
        assert!(!b.snapshot_file.exists());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "not valid toml = =");
    }

    #[test]
    fn the_instructions_carry_the_example_and_the_session() {
        let ws = tools::Workspace { recipe: PathBuf::from("C:\\Packs\\mine.toml"), instance: None, profile: None };
        let text = instructions(&ws);
        assert!(!text.contains("{example}"));
        assert!(text.contains("[[mod]]"));
        assert!(text.contains("`mine.toml`"));
        assert!(text.contains("No Mod Organizer 2 instance"));
    }

    #[test]
    fn write_synced_does_not_clobber_sibling_pip_tmp_file() {
        let t = tempfile::tempdir().unwrap();
        let recipe = t.path().join("recipe.toml");
        let existing_tmp = t.path().join("recipe.pip-tmp");
        std::fs::write(&recipe, "old").unwrap();
        std::fs::write(&existing_tmp, "keep-me").unwrap();
        write_synced(&recipe, "new").unwrap();
        assert_eq!(std::fs::read_to_string(&recipe).unwrap(), "new");
        assert_eq!(std::fs::read_to_string(&existing_tmp).unwrap(), "keep-me");
    }

    #[test]
    fn check_proposal_includes_removed_mod_details_for_reload_recovery() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("recipe.toml");
        std::fs::write(
            &path,
            "[pack]\nname = 'P'\n\
             [[mod]]\nname = 'Keep'\nnexus = 1\ncategory = 'Core'\n\
             [[mod]]\nname = 'DropMe'\nnexus = 2\ncategory = 'Fixes'\nwhy = 'old fix'\n",
        )
        .unwrap();
        let b = test_builder(t.path());
        begin_proposal(&b, &path, "thread").unwrap();
        std::fs::write(&path, "[pack]\nname = 'P'\n[[mod]]\nname = 'Keep'\nnexus = 1\ncategory = 'Core'\n").unwrap();
        let p = check_proposal(&b, |_| anyhow::bail!("no adds")).unwrap().unwrap();
        assert_eq!(p.removes, vec!["DropMe"]);
        assert_eq!(p.removed_mods.len(), 1);
        assert_eq!(p.removed_mods[0].after.as_deref(), Some("Keep"));
        assert_eq!(p.removed_mods[0].mod_.name, "DropMe");
        assert_eq!(p.removed_mods[0].mod_.category.as_deref(), Some("Fixes"));
    }

    #[test]
    fn check_proposal_preserves_order_of_adjacent_removed_mods() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("recipe.toml");
        std::fs::write(
            &path,
            "[pack]\nname = 'P'\n\
             [[mod]]\nname = 'Keep'\nnexus = 1\n\
             [[mod]]\nname = 'Drop1'\nnexus = 2\n\
             [[mod]]\nname = 'Drop2'\nnexus = 3\n",
        )
        .unwrap();
        let b = test_builder(t.path());
        begin_proposal(&b, &path, "thread").unwrap();
        std::fs::write(&path, "[pack]\nname = 'P'\n[[mod]]\nname = 'Keep'\nnexus = 1\n").unwrap();
        let p = check_proposal(&b, |_| anyhow::bail!("no adds")).unwrap().unwrap();
        assert_eq!(p.removes, vec!["Drop1", "Drop2"]);
        assert_eq!(p.removed_mods[0].after.as_deref(), Some("Keep"));
        assert_eq!(p.removed_mods[1].after.as_deref(), Some("Drop1"));

        // Also when adjacent mods are removed at the very top of the list.
        let t2 = tempfile::tempdir().unwrap();
        let path2 = t2.path().join("recipe.toml");
        std::fs::write(
            &path2,
            "[pack]\nname = 'P'\n\
             [[mod]]\nname = 'Top1'\nnexus = 1\n\
             [[mod]]\nname = 'Top2'\nnexus = 2\n\
             [[mod]]\nname = 'Keep'\nnexus = 3\n",
        )
        .unwrap();
        let b2 = test_builder(t2.path());
        begin_proposal(&b2, &path2, "thread").unwrap();
        std::fs::write(&path2, "[pack]\nname = 'P'\n[[mod]]\nname = 'Keep'\nnexus = 3\n").unwrap();
        let p2 = check_proposal(&b2, |_| anyhow::bail!("no adds")).unwrap().unwrap();
        assert_eq!(p2.removes, vec!["Top1", "Top2"]);
        assert_eq!(p2.removed_mods[0].after, None);
        assert_eq!(p2.removed_mods[1].after.as_deref(), Some("Top1"));
    }

    #[test]
    fn live_turn_fails_closed_without_leaking_context_if_provider_switches_mid_turn() {
        use agent::Model;
        use std::io::{BufRead, BufReader, Read, Write};
        use std::sync::atomic::AtomicUsize;

        fn spawn_chat_stub() -> (String, Arc<AtomicUsize>) {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let hits = Arc::new(AtomicUsize::new(0));
            let counter = hits.clone();
            std::thread::spawn(move || {
                for stream in listener.incoming().flatten() {
                    counter.fetch_add(1, Ordering::SeqCst);
                    let mut r = BufReader::new(&stream);
                    let mut content_len = 0usize;
                    loop {
                        let mut line = String::new();
                        if r.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" || line == "\n" {
                            break;
                        }
                        if let Some((k, v)) = line.split_once(':')
                            && k.eq_ignore_ascii_case("content-length")
                        {
                            content_len = v.trim().parse().unwrap_or(0);
                        }
                    }
                    let mut req_body = vec![0u8; content_len];
                    let _ = r.read_exact(&mut req_body);
                    let body = "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
                    let _ = write!(
                        &stream,
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                }
            });
            (format!("http://127.0.0.1:{port}/v1"), hits)
        }

        let (base_a, hits_a) = spawn_chat_stub();
        let (base_b, hits_b) = spawn_chat_stub();
        let t = tempfile::tempdir().unwrap();
        let b = Arc::new(test_builder(t.path()));
        auth::set_api_key(&b.store, &b.lock, "key-provider-a-123456", Some(&base_a)).unwrap();

        let mut live = Live {
            b: b.clone(),
            model: "model-a".into(),
            effort: None,
            instructions: "inst".into(),
            tools: vec![],
            cancel: Arc::new(AtomicBool::new(false)),
            bound: None,
        };

        // Call 1 in the turn goes to Provider A.
        let r1 = live.call(&[json!({"role":"user","content":"secret context"})], &mut |_| true);
        assert!(r1.is_ok(), "{r1:?}");
        assert_eq!(hits_a.load(Ordering::SeqCst), 1);
        assert_eq!(hits_b.load(Ordering::SeqCst), 0);

        // User switches credentials to Provider B while this turn is still active.
        auth::set_api_key(&b.store, &b.lock, "key-provider-b-987654", Some(&base_b)).unwrap();

        // Call 2 in the SAME turn must fail closed and NEVER send context to Provider B.
        let r2 = live.call(&[json!({"role":"user","content":"secret context"})], &mut |_| true);
        assert!(matches!(r2, Err(Failure::SignIn(_))), "expected fail-closed SignIn error, got {r2:?}");
        assert_eq!(hits_b.load(Ordering::SeqCst), 0, "turn context leaked to newly selected provider B!");
    }

    #[test]
    fn status_credential_id_changes_on_new_key_or_changed_base_path_same_host() {
        let t = tempfile::tempdir().unwrap();
        let b = test_builder(t.path());

        let key1 = "proxy-secret-key-one-123456";
        let key2 = "proxy-secret-key-two-654321";

        auth::set_api_key(&b.store, &b.lock, key1, Some("https://proxy.example.com/v1")).unwrap();
        let s1 = status_of(&b);
        assert_eq!(s1.provider.as_deref(), Some("proxy.example.com"));
        let id1 = s1.credential_id.clone().expect("credential_id should be present");
        assert!(!id1.contains(key1), "credential_id must not expose the raw API key");

        // Changing API base path on the SAME host must produce a different credential_id.
        auth::set_api_key(&b.store, &b.lock, key1, Some("https://proxy.example.com/team-b/v1")).unwrap();
        let s2 = status_of(&b);
        assert_eq!(s2.provider.as_deref(), Some("proxy.example.com"));
        let id2 = s2.credential_id.clone().unwrap();
        assert_ne!(id1, id2, "changed base path on same host must invalidate cached models");

        // Replacing the API key on the SAME host and path must also change credential_id.
        auth::set_api_key(&b.store, &b.lock, key2, Some("https://proxy.example.com/team-b/v1")).unwrap();
        let s3 = status_of(&b);
        let id3 = s3.credential_id.clone().unwrap();
        assert_ne!(id2, id3, "new key on same provider must invalidate cached models");
        assert!(!id3.contains(key2));
    }
}
