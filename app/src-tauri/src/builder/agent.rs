//! One Builder turn: send the conversation, show what streams back, run the
//! tools the model asks for, and go round again until it answers without a
//! tool call. Conversations are saved per pack under
//! `%APPDATA%\pip\builder\threads`.
//!
//! The window follows a turn through notifications (`turn/started`,
//! `item/started`, `item/agentMessage/delta`, ..., `turn/completed`).

use super::responses::{Ev, Failure, for_history};
use super::tools::{self, Workspace};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// Model requests in one turn before Builder gives up.
pub const MAX_STEPS: usize = 40;

/// The model, as the loop sees it: the history in, the finished output
/// items back, with events along the way. `on` returns false to stop.
pub trait Model {
    fn call(&mut self, input: &[Value], on: &mut dyn FnMut(Ev) -> bool) -> Result<Vec<Value>, Failure>;
}

pub type Emit<'a> = &'a (dyn Fn(&str, Value) + Sync);

// --- Saved conversations ---------------------------------------------------------------

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Thread {
    pub id: String,
    /// The recipe it was about.
    pub recipe: PathBuf,
    pub preview: String,
    /// Unix seconds.
    pub created_at: u64,
    pub updated_at: u64,
    /// What the window shows: `{id, status, startedAt, completedAt, error, items}`.
    pub turns: Vec<Value>,
    /// What the model is sent: Responses input items.
    pub history: Vec<Value>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub id: String,
    pub preview: String,
    pub updated_at: u64,
}

pub struct Threads {
    dir: PathBuf,
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

impl Threads {
    pub fn new(dir: &Path) -> Threads {
        Threads { dir: dir.to_path_buf() }
    }

    fn path(&self, id: &str) -> Result<PathBuf> {
        if !valid_id(id) {
            bail!("not a Builder conversation: {id}");
        }
        Ok(self.dir.join(format!("{id}.json")))
    }

    pub fn load(&self, id: &str) -> Result<Thread> {
        let p = self.path(id)?;
        let text = std::fs::read_to_string(&p).with_context(|| format!("reading {}", p.display()))?;
        Ok(serde_json::from_str(&text)?)
    }

    pub fn save(&self, t: &Thread) -> Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        pip_core::mo2::write_atomic(&self.path(&t.id)?, &serde_json::to_string(t)?)
    }

    /// The conversations about one recipe, newest first.
    pub fn list(&self, recipe: &Path) -> Vec<Summary> {
        #[derive(Deserialize)]
        #[serde(default, rename_all = "camelCase")]
        struct Header {
            id: String,
            recipe: PathBuf,
            preview: String,
            updated_at: u64,
        }
        impl Default for Header {
            fn default() -> Self {
                Self { id: String::new(), recipe: PathBuf::new(), preview: String::new(), updated_at: 0 }
            }
        }
        let mut out: Vec<Summary> = std::fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
            .filter_map(|e| {
                let file = std::fs::File::open(e.path()).ok()?;
                serde_json::from_reader::<_, Header>(std::io::BufReader::new(file)).ok()
            })
            .filter(|t| !t.id.is_empty() && same_file(&t.recipe, recipe))
            .map(|t| Summary { id: t.id, preview: t.preview, updated_at: t.updated_at })
            .collect();
        out.sort_by_key(|s| std::cmp::Reverse(s.updated_at));
        out.truncate(50);
        out
    }
}

fn same_file(a: &Path, b: &Path) -> bool {
    a == b || a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy())
}

// --- The turn ------------------------------------------------------------------------

/// The window's copy of the turn, kept in step with what it was sent.
struct Ui<'a> {
    emit: Emit<'a>,
    thread: String,
    turn: String,
    items: Vec<Value>,
}

impl Ui<'_> {
    fn send(&self, method: &str, mut params: Value) {
        params["threadId"] = json!(self.thread);
        params["turnId"] = json!(self.turn);
        (self.emit)(method, params);
    }

    fn started(&mut self, item: Value) {
        self.send("item/started", json!({"item": item}));
        self.items.push(item);
    }

    fn find(&mut self, id: &str) -> Option<&mut Value> {
        self.items.iter_mut().find(|i| i["id"] == id)
    }

    fn completed(&mut self, item: Value) {
        self.send("item/completed", json!({"item": item}));
        let id = item["id"].as_str().unwrap_or("").to_string();
        match self.find(&id) {
            Some(old) => {
                if let (Some(o), Some(n)) = (old.as_object_mut(), item.as_object()) {
                    o.extend(n.clone());
                }
            }
            None => self.items.push(item),
        }
    }

    fn delta(&mut self, ev: &Ev) {
        match ev {
            Ev::TextDelta { item, delta } => {
                self.send("item/agentMessage/delta", json!({"itemId": item, "delta": delta}));
                if let Some(i) = self.find(item) {
                    i["text"] = json!(format!("{}{delta}", i["text"].as_str().unwrap_or("")));
                }
            }
            Ev::SummaryPart { item, index } => {
                self.send("item/reasoning/summaryPartAdded", json!({"itemId": item, "summaryIndex": index}));
            }
            Ev::SummaryDelta { item, index, delta } => {
                if *index > 64 {
                    return;
                }
                self.send(
                    "item/reasoning/summaryTextDelta",
                    json!({"itemId": item, "summaryIndex": index, "delta": delta}),
                );
                if let Some(i) = self.find(item) {
                    let s = i["summary"].as_array_mut();
                    if let Some(s) = s {
                        while s.len() <= *index {
                            s.push(json!(""));
                        }
                        s[*index] = json!(format!("{}{delta}", s[*index].as_str().unwrap_or("")));
                    }
                }
            }
            _ => {}
        }
    }
}

fn message_text(item: &Value) -> String {
    item["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| c["text"].as_str().or_else(|| c["refusal"].as_str()))
        .collect()
}

fn summary_texts(item: &Value) -> Vec<Value> {
    item["summary"].as_array().into_iter().flatten().filter_map(|s| s["text"].as_str()).map(|s| json!(s)).collect()
}

/// The window's form of an output item, if it shows one.
fn shown(item: &Value, done: bool) -> Option<Value> {
    let id = item["id"].as_str()?;
    match item["type"].as_str()? {
        "message" => Some(
            json!({"type": "agentMessage", "id": id, "text": if done { message_text(item) } else { String::new() }}),
        ),
        "reasoning" => {
            Some(json!({"type": "reasoning", "id": id, "summary": if done { summary_texts(item) } else { vec![] }}))
        }
        "web_search_call" => Some(json!({"type": "webSearch", "id": id,
            "query": item["action"]["query"].as_str().unwrap_or(""), "status": if done { "completed" } else { "inProgress" }})),
        _ => None,
    }
}

pub struct TurnResult {
    pub status: &'static str,
    pub error: Option<String>,
    pub edited: bool,
}

/// Run one turn of `thread`, appending to its history and turns.
#[allow(clippy::too_many_arguments)]
pub fn run_turn(
    model: &mut dyn Model,
    ws: &Workspace,
    thread: &mut Thread,
    turn_id: &str,
    text: &str,
    emit: Emit,
    cancel: &AtomicBool,
    on_failure: &mut dyn FnMut(&Failure),
) -> TurnResult {
    let started_at = now_ms();
    let mut ui = Ui { emit, thread: thread.id.clone(), turn: turn_id.to_string(), items: vec![] };
    emit("turn/started", json!({"threadId": thread.id, "turn": {"id": turn_id, "status": "inProgress"}}));
    ui.started(
        json!({"type": "userMessage", "id": format!("user_{turn_id}"), "content": [{"type": "text", "text": text}]}),
    );
    thread.history.push(json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": text}]}));

    let mut result = TurnResult { status: "completed", error: None, edited: false };
    let stopped = || cancel.load(Ordering::Relaxed);
    let mut finished = false;
    // The failure was the plan's usage limit; the window offers "Manage usage".
    let mut manage_usage = false;
    for _ in 0..MAX_STEPS {
        if stopped() {
            result.status = "interrupted";
            finished = true;
            break;
        }
        let output = model.call(&thread.history, &mut |ev| {
            if stopped() {
                return false;
            }
            match &ev {
                Ev::Added(item) => {
                    if let Some(i) = shown(item, false) {
                        ui.started(i);
                    }
                }
                Ev::Done(item) => {
                    if let Some(i) = shown(item, true) {
                        ui.completed(i);
                    }
                }
                other => ui.delta(other),
            }
            true
        });
        let output = match output {
            Ok(o) => o,
            Err(Failure::Stopped) => {
                result.status = "interrupted";
                finished = true;
                break;
            }
            Err(f) => {
                on_failure(&f);
                manage_usage = matches!(&f, Failure::Api(e) if e.kind() == super::responses::Kind::UsageLimit);
                let message = f.message();
                ui.send(
                    "error",
                    json!({"error": {"message": message, "manageUsage": manage_usage}, "willRetry": false}),
                );
                result = TurnResult { status: "failed", error: Some(message), edited: result.edited };
                finished = true;
                break;
            }
        };

        let mut calls = vec![];
        for item in &output {
            if let Some(h) = for_history(item) {
                thread.history.push(h);
            }
            if item["type"] == "function_call" {
                calls.push(item.clone());
            }
        }
        if calls.is_empty() {
            finished = true;
            break;
        }
        for call in calls {
            let call_id = call["call_id"].as_str().unwrap_or("").to_string();
            let name = call["name"].as_str().unwrap_or("").to_string();
            let item_id = call["id"].as_str().map(str::to_string).unwrap_or_else(|| format!("tool_{call_id}"));
            let output = if stopped() {
                "The person stopped this turn before the tool ran.".to_string()
            } else {
                let arguments = call["arguments"].as_str().unwrap_or("{}");
                let edits = tools::edits(&name);
                ui.started(json!({"type": "toolCall", "id": item_id, "tool": name, "label": "",
                    "arguments": arguments, "status": "inProgress", "edits": edits}));
                let out = tools::run(ws, &name, arguments);
                result.edited |= out.edited;
                ui.completed(json!({"type": "toolCall", "id": item_id, "tool": name, "label": out.label,
                    "status": if out.ok { "completed" } else { "failed" },
                    "output": preview(&out.output), "edits": edits && out.edited}));
                out.output
            };
            thread.history.push(json!({"type": "function_call_output", "call_id": call_id, "output": output}));
        }
    }
    if !finished {
        if stopped() {
            result.status = "interrupted";
        } else {
            let message = format!("Builder stopped after {MAX_STEPS} steps without finishing. Ask it to continue.");
            ui.send("error", json!({"error": {"message": message}, "willRetry": false}));
            result.status = "failed";
            result.error = Some(message);
        }
    }

    let error = result.error.as_ref().map(|m| json!({"message": m, "manageUsage": manage_usage}));
    emit(
        "turn/completed",
        json!({"threadId": thread.id, "turn": {"id": turn_id, "status": result.status, "error": error}}),
    );
    thread.turns.push(json!({
        "id": turn_id, "status": result.status, "startedAt": started_at, "completedAt": now_ms(),
        "error": error, "items": ui.items,
    }));
    thread.updated_at = now_ms() / 1000;
    result
}

/// The start of a tool's output, for the window.
fn preview(s: &str) -> String {
    let mut t: String = s.chars().take(1500).collect();
    if t.len() < s.len() {
        t.push_str("...");
    }
    t
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// Plays back prepared outputs and records what it was sent.
    struct Script {
        outputs: Vec<Result<Vec<Value>, Failure>>,
        seen: Vec<Vec<Value>>,
    }

    impl Model for Script {
        fn call(&mut self, input: &[Value], on: &mut dyn FnMut(Ev) -> bool) -> Result<Vec<Value>, Failure> {
            self.seen.push(input.to_vec());
            let out = self.outputs.remove(0)?;
            for item in &out {
                on(Ev::Added(item.clone()));
                if item["type"] == "message" {
                    on(Ev::TextDelta { item: item["id"].as_str().unwrap().into(), delta: message_text(item) });
                }
                on(Ev::Done(item.clone()));
            }
            Ok(out)
        }
    }

    fn workspace(dir: &Path) -> Workspace {
        let recipe = dir.join("p.toml");
        std::fs::write(&recipe, "[pack]\nname = \"P\"\n\n[[mod]]\nname = \"A\"\nnexus = 1\n").unwrap();
        Workspace { recipe, instance: None, profile: None }
    }

    fn msg(id: &str, text: &str) -> Value {
        json!({"type": "message", "id": id, "role": "assistant", "status": "completed",
            "content": [{"type": "output_text", "text": text, "annotations": []}]})
    }

    #[test]
    fn a_turn_runs_tools_until_the_model_answers() {
        let dir = tempfile::tempdir().unwrap();
        let ws = workspace(dir.path());
        let call = json!({"type": "function_call", "id": "fc_1", "call_id": "call_1", "namespace": "pip",
            "name": "edit_recipe", "arguments": json!({"old_text": "nexus = 1", "new_text": "nexus = 2"}).to_string()});
        let mut model = Script {
            outputs: vec![
                Ok(vec![json!({"type": "reasoning", "id": "rs_1", "summary": [], "encrypted_content": "e"}), call]),
                Ok(vec![msg("msg_1", "Done.")]),
            ],
            seen: vec![],
        };
        let events = Mutex::new(vec![]);
        let emit = |m: &str, p: Value| events.lock().unwrap().push((m.to_string(), p));
        let mut thread = Thread { id: "thr_1".into(), ..Default::default() };
        let r = run_turn(&mut model, &ws, &mut thread, "turn_1", "bump A", &emit, &AtomicBool::new(false), &mut |_| {});

        assert_eq!(r.status, "completed");
        assert!(r.edited);
        assert!(std::fs::read_to_string(&ws.recipe).unwrap().contains("nexus = 2"));
        // The second request carried the call and its result.
        let second = &model.seen[1];
        assert_eq!(second.last().unwrap()["type"], "function_call_output");
        assert_eq!(second.last().unwrap()["call_id"], "call_1");
        assert!(second.iter().any(|i| i["type"] == "function_call" && i["namespace"] == "pip"));
        // The window saw the turn start and finish, the tool, and the answer.
        let ev = events.lock().unwrap();
        let methods: Vec<&str> = ev.iter().map(|(m, _)| m.as_str()).collect();
        assert_eq!(methods.first(), Some(&"turn/started"));
        assert_eq!(methods.last(), Some(&"turn/completed"));
        assert!(
            ev.iter()
                .any(|(m, p)| m == "item/completed" && p["item"]["type"] == "toolCall" && p["item"]["edits"] == true)
        );
        let turn = &thread.turns[0];
        assert_eq!(turn["items"].as_array().unwrap().last().unwrap()["text"], "Done.");
        assert_eq!(thread.history.len(), 5, "user, reasoning, call, output, answer");
    }

    #[test]
    fn failures_and_stops_end_the_turn_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let ws = workspace(dir.path());
        let emit = |_: &str, _: Value| {};
        let mut thread = Thread { id: "thr_2".into(), ..Default::default() };

        let limit = super::super::responses::ApiError::parse(
            429,
            r#"{"error":{"code":"subscription_sharing_usage_limit_exceeded","message":"x"}}"#,
        );
        let mut model = Script { outputs: vec![Err(Failure::Api(limit))], seen: vec![] };
        let mut failures = 0;
        let r =
            run_turn(&mut model, &ws, &mut thread, "t1", "hi", &emit, &AtomicBool::new(false), &mut |_| failures += 1);
        assert_eq!((r.status, failures), ("failed", 1));
        assert!(r.error.unwrap().contains("usage limit"));
        assert_eq!(thread.turns[0]["error"]["manageUsage"], true, "a reload keeps the usage card");

        let mut model = Script { outputs: vec![], seen: vec![] };
        let r = run_turn(&mut model, &ws, &mut thread, "t2", "hi", &emit, &AtomicBool::new(true), &mut |_| {});
        assert_eq!(r.status, "interrupted");
        assert_eq!(thread.turns.len(), 2);
    }

    #[test]
    fn conversations_are_listed_per_recipe() {
        let dir = tempfile::tempdir().unwrap();
        let threads = Threads::new(dir.path());
        let a = Path::new("C:\\Packs\\a.toml");
        for (id, recipe, at) in [("t1", a, 1), ("t2", Path::new("C:\\Packs\\b.toml"), 2), ("t3", a, 3)] {
            threads
                .save(&Thread { id: id.into(), recipe: recipe.into(), updated_at: at, ..Default::default() })
                .unwrap();
        }
        let ids: Vec<String> = threads.list(a).into_iter().map(|s| s.id).collect();
        assert_eq!(ids, ["t3", "t1"]);
        assert!(threads.load("../escape").is_err());
        assert_eq!(threads.load("t2").unwrap().recipe, Path::new("C:\\Packs\\b.toml"));
    }
}
