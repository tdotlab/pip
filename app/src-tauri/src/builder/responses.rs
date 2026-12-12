//! The Responses API as the ChatGPT-plan route takes it: `store: false`,
//! `stream: true`, the whole conversation in `input`, Pip's tools in one
//! namespace. Everything here is synchronous; the caller runs it on its own
//! thread.

use serde_json::{Value, json};
use std::io::{BufRead, BufReader};
use std::time::Duration;

/// Optional parts of a request. Each starts on and is switched off for the
/// session when the route says it does not take it.
#[derive(Clone, Debug)]
pub struct Features {
    pub reasoning: bool,
    /// Ask for encrypted reasoning so it can be sent back with the history.
    pub encrypted: bool,
    pub web_search: bool,
    pub tool_choice: bool,
    /// Send the tools as an `additional_tools` input item instead of in `tools`.
    pub inline_tools: bool,
}

impl Default for Features {
    fn default() -> Features {
        Features { reasoning: true, encrypted: true, web_search: true, tool_choice: true, inline_tools: false }
    }
}

impl Features {
    /// Switch off what an `unsupported_capability` error names. False when
    /// nothing is left to drop for that parameter.
    pub fn drop_for(&mut self, param: &str) -> bool {
        let p = param.to_ascii_lowercase();
        let flag = if p.starts_with("include") || p.contains("encrypted") {
            &mut self.encrypted
        } else if p.starts_with("reasoning") {
            &mut self.reasoning
        } else if p.contains("web_search") {
            &mut self.web_search
        } else if p.starts_with("tool_choice") || p.starts_with("parallel_tool_calls") {
            &mut self.tool_choice
        } else if p.starts_with("tools") {
            if self.web_search {
                &mut self.web_search
            } else if !self.inline_tools {
                self.inline_tools = true;
                return true;
            } else {
                return false;
            }
        } else if p.starts_with("input") && self.encrypted {
            // Old reasoning sent back; stop keeping it.
            &mut self.encrypted
        } else {
            return false;
        };
        std::mem::replace(flag, false)
    }
}

pub const NAMESPACE: &str = "pip";

pub struct Request<'a> {
    pub model: &'a str,
    pub effort: Option<&'a str>,
    pub instructions: &'a str,
    pub input: &'a [Value],
    /// Function tools: `{type: "function", name, description, strict, parameters}`.
    pub tools: &'a [Value],
}

pub fn body(r: &Request, f: &Features) -> Value {
    let namespace = json!({
        "type": "namespace",
        "name": NAMESPACE,
        "description": "Pip's tools: the open pack's recipe, Nexus Mods, the Mod Organizer setup.",
        "tools": r.tools,
    });
    let mut input: Vec<Value> = Vec::with_capacity(r.input.len() + 1);
    let mut tools = vec![];
    if f.inline_tools {
        input.push(json!({"type": "additional_tools", "role": "developer", "tools": [namespace]}));
    } else {
        tools.push(namespace);
    }
    if f.web_search {
        tools.push(json!({"type": "web_search"}));
    }
    // Reasoning goes back only as the encrypted copy; anything else would
    // point at a stored response, and nothing is stored.
    input.extend(
        r.input
            .iter()
            .filter(|i| i["type"] != "reasoning" || (f.encrypted && i["encrypted_content"].is_string()))
            .cloned(),
    );
    let mut b = json!({
        "model": r.model,
        "instructions": r.instructions,
        "input": input,
        "store": false,
        "stream": true,
    });
    if !tools.is_empty() {
        b["tools"] = Value::Array(tools);
        if f.tool_choice {
            b["tool_choice"] = json!("auto");
            b["parallel_tool_calls"] = json!(false);
        }
    }
    if f.reasoning {
        let mut reasoning = json!({"summary": "auto"});
        if let Some(e) = r.effort {
            reasoning["effort"] = json!(e);
        }
        b["reasoning"] = reasoning;
        if f.encrypted {
            b["include"] = json!(["reasoning.encrypted_content"]);
        }
    }
    b
}

/// An output item cut down to what can be sent back in `input`.
pub fn for_history(item: &Value) -> Option<Value> {
    let keep = |keys: &[&str]| {
        let mut o = serde_json::Map::new();
        for k in keys {
            if let Some(v) = item.get(*k).filter(|v| !v.is_null()) {
                o.insert((*k).to_string(), v.clone());
            }
        }
        Value::Object(o)
    };
    match item["type"].as_str()? {
        "message" => {
            let content: Vec<Value> = item["content"]
                .as_array()?
                .iter()
                .filter_map(|c| match c["type"].as_str()? {
                    t @ ("output_text" | "refusal") => {
                        let text = c["text"].as_str().or_else(|| c["refusal"].as_str()).unwrap_or("");
                        Some(if t == "refusal" {
                            json!({"type": "refusal", "refusal": text})
                        } else {
                            json!({"type": "output_text", "text": text})
                        })
                    }
                    _ => None,
                })
                .collect();
            let mut m = keep(&["type", "id", "role"]);
            m["content"] = Value::Array(content);
            Some(m)
        }
        "function_call" => Some(keep(&["type", "id", "call_id", "name", "namespace", "arguments"])),
        "reasoning" => Some(keep(&["type", "id", "summary", "encrypted_content"])),
        // Hosted search results are not needed again: the answer after them is.
        _ => None,
    }
}

// --- Errors ----------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    /// The plan's (or this app's) usage limit: point at ChatGPT's usage page.
    UsageLimit,
    /// Not available for this account or workspace; asking again will not help.
    NotAllowed,
    /// Temporary; worth a few more tries.
    Retry,
    /// A request part the route does not take (`param`).
    Unsupported,
    /// The sign-in is not accepted; refresh, then sign in again.
    Reauth,
    Other,
}

#[derive(Clone, Debug)]
pub struct ApiError {
    pub status: u16,
    pub code: String,
    pub param: Option<String>,
    pub message: String,
}

impl ApiError {
    /// From an error body: `{error: {code, message, param}}`, `{code, message}`
    /// or the admission layer's `{detail}`.
    pub fn parse(status: u16, body: &str) -> ApiError {
        let v: Value = serde_json::from_str(body).unwrap_or_default();
        let e = if v["error"].is_object() { &v["error"] } else { &v };
        let s = |k: &str| e[k].as_str().filter(|s| !s.is_empty()).map(str::to_string);
        ApiError {
            status,
            code: s("code").or_else(|| s("type")).unwrap_or_default(),
            param: s("param"),
            message: s("message")
                .or_else(|| v["detail"].as_str().map(str::to_string))
                .unwrap_or_else(|| body.chars().take(300).collect()),
        }
    }

    pub fn kind(&self) -> Kind {
        let c = self.code.as_str();
        match c {
            "subscription_sharing_usage_limit_exceeded" => Kind::UsageLimit,
            "subscription_sharing_usage_unavailable" | "subscription_sharing_user_unavailable" => Kind::Retry,
            "subscription_sharing_unsupported_capability" | "unsupported_parameter" | "unsupported_value" => {
                Kind::Unsupported
            }
            "subscription_sharing_invalid_user" => Kind::Reauth,
            "subscription_sharing_user_not_eligible"
            | "subscription_sharing_route_not_supported"
            | "chatpass_v2_scope_not_authorized"
            | "chatpass_v2_invalid_authorization_context" => Kind::NotAllowed,
            "rate_limit_exceeded" | "server_error" => Kind::Retry,
            _ => match self.status {
                401 => Kind::Reauth,
                403 => Kind::NotAllowed,
                429 | 500 | 502 | 503 | 504 => Kind::Retry,
                _ => Kind::Other,
            },
        }
    }

    /// What the window says.
    pub fn user_message(&self) -> String {
        match self.code.as_str() {
            "subscription_sharing_usage_limit_exceeded" => {
                "You've reached the usage limit for Pip on your ChatGPT plan. Manage usage in ChatGPT settings.".into()
            }
            "subscription_sharing_user_not_eligible" => {
                "ChatGPT plan use isn't available for this account or workspace.".into()
            }
            "subscription_sharing_usage_unavailable" | "subscription_sharing_user_unavailable" => {
                "ChatGPT couldn't check your plan just now. Try again in a minute.".into()
            }
            _ if self.status == 503 && self.code.is_empty() => format!(
                "ChatGPT plan use isn't available to Pip right now ({}). Try again later.",
                if self.message.is_empty() { "service unavailable" } else { &self.message }
            ),
            _ => {
                let what = if self.message.is_empty() { &self.code } else { &self.message };
                if self.code.is_empty() || what == &self.code {
                    format!("The model request failed ({}): {what}", self.status)
                } else {
                    format!("The model request failed ({}, {}): {what}", self.status, self.code)
                }
            }
        }
    }
}

// --- Streaming -------------------------------------------------------------------

/// What the stream says, as it arrives.
#[derive(Debug, PartialEq)]
pub enum Ev {
    Added(Value),
    TextDelta { item: String, delta: String },
    SummaryPart { item: String, index: usize },
    SummaryDelta { item: String, index: usize, delta: String },
    Done(Value),
}

#[derive(Debug)]
pub enum Failure {
    Api(ApiError),
    /// The connection failed or the stream ended without `response.completed`.
    Net(String),
    Incomplete(String),
    /// No usable ChatGPT sign-in (the message says what to do).
    SignIn(String),
    /// The receiver stopped listening.
    Stopped,
}

impl Failure {
    pub fn message(&self) -> String {
        match self {
            Failure::Api(e) => e.user_message(),
            Failure::Net(m) => format!("Lost the connection to ChatGPT: {m}"),
            Failure::Incomplete(r) => format!("The model stopped before finishing ({r})."),
            Failure::SignIn(m) => m.clone(),
            Failure::Stopped => "Stopped.".into(),
        }
    }
}

pub fn stream_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(20)))
        .timeout_recv_response(Some(Duration::from_secs(120)))
        .timeout_recv_body(Some(Duration::from_secs(300)))
        .http_status_as_error(false)
        .user_agent(format!("{}/{} (+https://github.com/tdotlab/pip)", pip_core::APP_NAME, pip_core::APP_VERSION))
        .build()
        .into()
}

/// POST one request and read its stream. `on` gets each event and returns
/// false to stop reading. Returns the finished output items.
pub fn send(
    agent: &ureq::Agent,
    api: &str,
    token: &str,
    body: &Value,
    on: &mut dyn FnMut(Ev) -> bool,
) -> Result<Vec<Value>, Failure> {
    let resp = agent
        .post(format!("{api}/responses"))
        .header("Authorization", format!("Bearer {token}"))
        .header("Accept", "text/event-stream")
        .send_json(body)
        .map_err(|e| Failure::Net(e.to_string()))?;
    let status = resp.status().as_u16();
    if !(200..300).contains(&status) {
        let text = resp.into_body().read_to_string().unwrap_or_default();
        return Err(Failure::Api(ApiError::parse(status, &text)));
    }
    read_stream(BufReader::new(resp.into_body().into_reader()), on)
}

const MAX_SSE_LINE_BYTES: usize = 2 * 1024 * 1024;
const MAX_SSE_EVENT_BYTES: usize = 4 * 1024 * 1024;
const MAX_SUMMARY_INDEX: usize = 64;

fn dispatch_sse_event(
    raw: &str,
    items: &mut Vec<Value>,
    on: &mut dyn FnMut(Ev) -> bool,
) -> std::result::Result<Option<Vec<Value>>, Failure> {
    let event: Value = match serde_json::from_str(raw) {
        Ok(v) => v,
        Err(_) => return Ok(None),
    };
    let s = |k: &str| event[k].as_str().unwrap_or("").to_string();
    let index = (event["summary_index"].as_u64().unwrap_or(0) as usize).min(MAX_SUMMARY_INDEX);
    let ev = match event["type"].as_str().unwrap_or("") {
        "response.output_item.added" => Ev::Added(event["item"].clone()),
        "response.output_text.delta" => Ev::TextDelta { item: s("item_id"), delta: s("delta") },
        "response.reasoning_summary_part.added" => Ev::SummaryPart { item: s("item_id"), index },
        "response.reasoning_summary_text.delta" => Ev::SummaryDelta { item: s("item_id"), index, delta: s("delta") },
        "response.output_item.done" => {
            items.push(event["item"].clone());
            Ev::Done(event["item"].clone())
        }
        "response.completed" => {
            // Some servers only list the output here: forward them through `on` too.
            if items.is_empty()
                && let Some(out) = event["response"]["output"].as_array()
            {
                for item in out {
                    if !on(Ev::Added(item.clone())) || !on(Ev::Done(item.clone())) {
                        return Err(Failure::Stopped);
                    }
                    items.push(item.clone());
                }
            }
            return Ok(Some(std::mem::take(items)));
        }
        "response.failed" => {
            let e = &event["response"]["error"];
            return Err(Failure::Api(ApiError {
                status: 200,
                code: e["code"].as_str().unwrap_or("response_failed").to_string(),
                param: e["param"].as_str().map(str::to_string),
                message: e["message"].as_str().unwrap_or("").to_string(),
            }));
        }
        "response.incomplete" => {
            let r = event["response"]["incomplete_details"]["reason"].as_str().unwrap_or("incomplete");
            return Err(Failure::Incomplete(r.to_string()));
        }
        "error" => {
            let e = if event["error"].is_object() { &event["error"] } else { &event };
            return Err(Failure::Api(ApiError {
                status: 200,
                code: e["code"].as_str().unwrap_or("error").to_string(),
                param: e["param"].as_str().map(str::to_string),
                message: e["message"].as_str().unwrap_or("").to_string(),
            }));
        }
        _ => return Ok(None),
    };
    if !on(ev) {
        return Err(Failure::Stopped);
    }
    Ok(None)
}

/// Read server-sent events until `response.completed` or a failure.
pub fn read_stream(mut reader: impl BufRead, on: &mut dyn FnMut(Ev) -> bool) -> Result<Vec<Value>, Failure> {
    let mut items = vec![];
    let mut data = String::new();
    let mut buf = Vec::new();
    loop {
        buf.clear();
        let n = std::io::Read::take(&mut reader, MAX_SSE_LINE_BYTES as u64 + 1)
            .read_until(b'\n', &mut buf)
            .map_err(|e| Failure::Net(e.to_string()))?;
        if n == 0 {
            if !data.is_empty()
                && let Some(done) = dispatch_sse_event(&std::mem::take(&mut data), &mut items, on)?
            {
                return Ok(done);
            }
            break;
        }
        if buf.len() > MAX_SSE_LINE_BYTES {
            return Err(Failure::Net("SSE line exceeded maximum size".into()));
        }
        let line = String::from_utf8_lossy(&buf);
        let line = line.trim_end_matches(['\r', '\n']);
        if let Some(rest) = line.strip_prefix("data:") {
            let piece = rest.strip_prefix(' ').unwrap_or(rest);
            if data.len() + piece.len() + 1 > MAX_SSE_EVENT_BYTES {
                return Err(Failure::Net("SSE event exceeded maximum size".into()));
            }
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(piece);
            continue;
        }
        if !line.is_empty() || data.is_empty() {
            continue;
        }
        if let Some(done) = dispatch_sse_event(&std::mem::take(&mut data), &mut items, on)? {
            return Ok(done);
        }
    }
    Err(Failure::Net("the stream ended before the response was complete".into()))
}

// --- Models ----------------------------------------------------------------------

#[derive(Clone, Debug, serde::Serialize, PartialEq)]
pub struct Model {
    pub id: String,
    pub name: String,
}

/// The models this account may use, in the server's order.
pub fn models(agent: &ureq::Agent, api: &str, token: &str) -> Result<Vec<Model>, Failure> {
    let resp = agent
        .get(format!("{api}/models"))
        .header("Authorization", format!("Bearer {token}"))
        .call()
        .map_err(|e| Failure::Net(e.to_string()))?;
    let status = resp.status().as_u16();
    let text = resp.into_body().read_to_string().map_err(|e| Failure::Net(e.to_string()))?;
    if !(200..300).contains(&status) {
        return Err(Failure::Api(ApiError::parse(status, &text)));
    }
    let v: Value = serde_json::from_str(&text).map_err(|e| Failure::Net(e.to_string()))?;
    Ok(parse_models(&v))
}

/// A listing from the plain API (`{data: [{id, created}]}`): the chat models,
/// newest first, without dated snapshots and the audio, image, search and
/// embedding families.
fn parse_api_models(v: &Value) -> Vec<Model> {
    const NOT_CHAT: [&str; 12] = [
        "audio",
        "realtime",
        "transcribe",
        "tts",
        "image",
        "search",
        "embedding",
        "moderation",
        "instruct",
        "whisper",
        "dall-e",
        "davinci",
    ];
    let dated = |id: &str| {
        let b = id.as_bytes();
        b.len() > 11
            && b[b.len() - 11] == b'-'
            && b[b.len() - 3] == b'-'
            && b[b.len() - 6] == b'-'
            && id[id.len() - 10..].bytes().enumerate().all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
    };
    let mut found: Vec<(i64, String)> = v["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| Some((m["created"].as_i64().unwrap_or(0), m["id"].as_str()?.to_string())))
        .filter(|(_, id)| {
            let chat =
                id.starts_with("gpt-") || (id.starts_with('o') && id[1..].starts_with(|c: char| c.is_ascii_digit()));
            chat && !NOT_CHAT.iter().any(|n| id.contains(n)) && !dated(id)
        })
        .collect();
    found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    found.into_iter().map(|(_, id)| Model { name: id.clone(), id }).collect()
}

pub fn parse_models(v: &Value) -> Vec<Model> {
    if v["data"].is_array() {
        return parse_api_models(v);
    }
    v["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| m["visibility"].as_str().is_none_or(|x| x == "list"))
        .filter_map(|m| {
            let id = m["slug"].as_str()?.to_string();
            let name = m["display_name"].as_str().unwrap_or(&id).to_string();
            Some(Model { id, name })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sse(events: &[Value]) -> String {
        events.iter().map(|e| format!("event: {}\ndata: {e}\n\n", e["type"].as_str().unwrap())).collect()
    }

    #[test]
    fn a_stream_yields_its_items_and_deltas() {
        let text = sse(&[
            json!({"type": "response.created", "response": {}}),
            json!({"type": "response.output_item.added", "item": {"type": "message", "id": "msg_1"}}),
            json!({"type": "response.output_text.delta", "item_id": "msg_1", "delta": "Hel"}),
            json!({"type": "response.output_text.delta", "item_id": "msg_1", "delta": "lo"}),
            json!({"type": "response.output_item.done", "item": {"type": "message", "id": "msg_1", "role": "assistant",
                "content": [{"type": "output_text", "text": "Hello", "annotations": []}]}}),
            json!({"type": "response.completed", "response": {"output": []}}),
        ]);
        let mut seen = vec![];
        let items = read_stream(text.as_bytes(), &mut |e| {
            seen.push(e);
            true
        })
        .unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(seen[1], Ev::TextDelta { item: "msg_1".into(), delta: "Hel".into() });
        assert_eq!(seen.len(), 4);
    }

    #[test]
    fn failures_mid_stream_and_cut_streams_are_errors() {
        let failed = sse(&[json!({"type": "response.failed", "response": {"error": {
            "code": "subscription_sharing_usage_limit_exceeded", "message": "limit"}}})]);
        match read_stream(failed.as_bytes(), &mut |_| true) {
            Err(Failure::Api(e)) => assert_eq!(e.kind(), Kind::UsageLimit),
            other => panic!("{other:?}"),
        }
        let cut = sse(&[json!({"type": "response.output_item.added", "item": {"type": "message", "id": "m"}})]);
        assert!(matches!(read_stream(cut.as_bytes(), &mut |_| true), Err(Failure::Net(_))));
        let ok = sse(&[json!({"type": "response.output_item.added", "item": {}})]);
        assert!(matches!(read_stream(ok.as_bytes(), &mut |_| false), Err(Failure::Stopped)));
    }

    #[test]
    fn errors_are_read_from_each_shape() {
        let e = ApiError::parse(
            400,
            r#"{"error":{"code":"subscription_sharing_unsupported_capability","param":"reasoning.summary","message":"no"}}"#,
        );
        assert_eq!(e.kind(), Kind::Unsupported);
        assert_eq!(e.param.as_deref(), Some("reasoning.summary"));
        let e = ApiError::parse(503, r#"{"detail":"Direct routing is not enabled"}"#);
        assert_eq!(e.kind(), Kind::Retry);
        assert!(e.user_message().contains("Direct routing is not enabled"));
        assert_eq!(ApiError::parse(401, "").kind(), Kind::Reauth);
        assert_eq!(
            ApiError::parse(403, r#"{"error":{"code":"subscription_sharing_user_not_eligible"}}"#).kind(),
            Kind::NotAllowed
        );
    }

    #[test]
    fn the_body_follows_the_route_rules_and_degrades() {
        let input = vec![
            json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": "hi"}]}),
            json!({"type": "reasoning", "id": "rs_1", "summary": [], "encrypted_content": "x"}),
            json!({"type": "reasoning", "id": "rs_2", "summary": []}),
        ];
        let tools = vec![json!({"type": "function", "name": "read_recipe", "description": "d", "strict": false,
            "parameters": {"type": "object", "properties": {}}})];
        let r = Request { model: "m", effort: Some("low"), instructions: "be good", input: &input, tools: &tools };
        let mut f = Features::default();
        let b = body(&r, &f);
        assert_eq!(b["store"], false);
        assert_eq!(b["stream"], true);
        assert_eq!(b["tools"][0]["type"], "namespace");
        assert_eq!(b["tools"][0]["tools"][0]["name"], "read_recipe");
        assert_eq!(b["tools"][1]["type"], "web_search");
        assert_eq!(b["reasoning"]["effort"], "low");
        assert_eq!(b["input"].as_array().unwrap().len(), 2, "reasoning without encrypted content is not sent back");
        for banned in ["previous_response_id", "temperature", "max_output_tokens", "metadata", "user", "truncation"] {
            assert!(b.get(banned).is_none(), "{banned}");
        }

        assert!(f.drop_for("include"));
        assert!(f.drop_for("reasoning.summary"));
        assert!(f.drop_for("tools[1]"));
        assert!(f.drop_for("tools[0]"));
        assert!(!f.drop_for("tools[0]"));
        assert!(!f.drop_for("model"));
        let b = body(&r, &f);
        assert!(b.get("reasoning").is_none() && b.get("include").is_none() && b.get("tools").is_none());
        assert_eq!(b["input"][0]["type"], "additional_tools");
        assert_eq!(b["input"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn history_keeps_only_what_can_be_sent_back() {
        let call = json!({"type": "function_call", "id": "fc_1", "call_id": "c1", "name": "read_recipe",
            "namespace": "pip", "arguments": "{}", "status": "completed"});
        let h = for_history(&call).unwrap();
        assert_eq!(h["namespace"], "pip");
        assert!(h.get("status").is_none());
        assert!(for_history(&json!({"type": "web_search_call", "id": "ws_1"})).is_none());
    }

    #[test]
    fn api_models_are_the_chat_ones_newest_first() {
        let v = json!({"data": [
            {"id": "text-embedding-3-small", "created": 5},
            {"id": "gpt-5", "created": 100},
            {"id": "gpt-5-2025-08-07", "created": 100},
            {"id": "gpt-5-mini", "created": 90},
            {"id": "gpt-4o-audio-preview", "created": 80},
            {"id": "o3", "created": 120},
            {"id": "whisper-1", "created": 1},
            {"id": "omni-moderation-latest", "created": 2},
        ]});
        let ids: Vec<String> = parse_models(&v).into_iter().map(|m| m.id).collect();
        assert_eq!(ids, ["o3", "gpt-5", "gpt-5-mini"]);
    }

    #[test]
    fn plain_api_parameter_errors_degrade_like_the_plan_route() {
        let e = ApiError::parse(
            400,
            r#"{"error": {"message": "Unsupported parameter", "type": "invalid_request_error", "param": "include", "code": "unsupported_parameter"}}"#,
        );
        assert_eq!(e.kind(), Kind::Unsupported);
    }

    #[test]
    fn listed_models_keep_the_server_order() {
        let v = json!({"models": [
            {"slug": "b", "display_name": "B", "visibility": "list"},
            {"slug": "hidden", "display_name": "H", "visibility": "hide"},
            {"slug": "a", "display_name": "A", "visibility": "list"},
        ]});
        let m = parse_models(&v);
        assert_eq!(m.iter().map(|x| x.id.as_str()).collect::<Vec<_>>(), ["b", "a"]);
    }

    #[test]
    fn handles_trailing_completed_without_blank_line_and_forwards_fallback_output() {
        let text = "data: {\"type\":\"response.completed\",\"response\":{\"output\":[{\"type\":\"message\",\"id\":\"m1\",\"content\":[{\"type\":\"output_text\",\"text\":\"hi\"}]}]}}";
        let mut seen = vec![];
        let items = read_stream(text.as_bytes(), &mut |e| {
            seen.push(e);
            true
        })
        .unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(seen.len(), 2);
    }
}
