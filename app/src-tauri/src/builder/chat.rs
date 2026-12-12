//! Builder over Chat Completions, for providers that are not OpenAI's
//! Responses API (OpenRouter, Meta's Llama API, Ollama, most others).
//!
//! The agent loop works on Responses-shaped items. This module turns that
//! history into a `chat/completions` request and turns the streamed reply
//! back into the same items, so nothing else has to know which protocol ran.
//! Reasoning, hosted web search and the tool namespace are Responses-only and
//! are left out.

use super::responses::{ApiError, Ev, Failure, Model, Request};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read};
use std::sync::atomic::{AtomicU64, Ordering};

const MAX_LINE_BYTES: usize = 2 * 1024 * 1024;
static IDS: AtomicU64 = AtomicU64::new(1);

/// The request for one model call.
pub fn body(r: &Request) -> Value {
    let mut messages = vec![json!({"role": "system", "content": r.instructions})];
    for item in r.input {
        match item["type"].as_str().unwrap_or("") {
            "message" => {
                let role = match item["role"].as_str().unwrap_or("user") {
                    "developer" | "system" => "system",
                    "assistant" => "assistant",
                    _ => "user",
                };
                let text = item["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|c| c["text"].as_str().or_else(|| c["refusal"].as_str()))
                    .collect::<Vec<_>>()
                    .join("\n");
                messages.push(json!({"role": role, "content": text}));
            }
            "function_call" => {
                let call = json!({
                    "id": item["call_id"],
                    "type": "function",
                    "function": {"name": item["name"], "arguments": item["arguments"].as_str().unwrap_or("{}")},
                });
                if messages.last().is_some_and(|m| m["role"] == "assistant") {
                    let m = messages.last_mut().unwrap();
                    match m.get_mut("tool_calls").and_then(Value::as_array_mut) {
                        Some(calls) => calls.push(call),
                        None => m["tool_calls"] = json!([call]),
                    }
                } else {
                    messages.push(json!({"role": "assistant", "content": "", "tool_calls": [call]}));
                }
            }
            "function_call_output" => messages.push(json!({
                "role": "tool",
                "tool_call_id": item["call_id"],
                "content": item["output"].as_str().unwrap_or(""),
            })),
            _ => {}
        }
    }
    let mut b = json!({"model": r.model, "messages": messages, "stream": true});
    if !r.tools.is_empty() {
        b["tools"] = r
            .tools
            .iter()
            .map(|t| {
                json!({"type": "function", "function": {
                    "name": t["name"], "description": t["description"], "parameters": t["parameters"],
                }})
            })
            .collect();
        b["tool_choice"] = json!("auto");
    }
    b
}

/// POST one request and read its stream, like `responses::send`.
pub fn send(
    agent: &ureq::Agent,
    api: &str,
    token: &str,
    body: &Value,
    on: &mut dyn FnMut(Ev) -> bool,
) -> Result<Vec<Value>, Failure> {
    let resp = agent
        .post(format!("{api}/chat/completions"))
        .header("Authorization", format!("Bearer {token}"))
        .header("Accept", "text/event-stream")
        .header("X-Title", "Pip")
        .send_json(body)
        .map_err(|e| Failure::Net(e.to_string()))?;
    let status = resp.status().as_u16();
    if !(200..300).contains(&status) {
        let text = resp.into_body().read_to_string().unwrap_or_default();
        return Err(Failure::Api(ApiError::parse(status, &text)));
    }
    read_stream(BufReader::new(resp.into_body().into_reader()), on)
}

fn error_of(v: &Value) -> ApiError {
    let e = &v["error"];
    let code = match &e["code"] {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    };
    ApiError {
        status: e["code"].as_u64().filter(|c| *c >= 400).unwrap_or(200) as u16,
        code,
        param: e["param"].as_str().map(str::to_string),
        message: e["message"].as_str().unwrap_or("").to_string(),
    }
}

/// Read `data:` lines until `[DONE]` (or the end, after a finish reason).
pub fn read_stream(mut reader: impl BufRead, on: &mut dyn FnMut(Ev) -> bool) -> Result<Vec<Value>, Failure> {
    let n = IDS.fetch_add(1, Ordering::Relaxed);
    let msg_id = format!("msg_chat_{n}");
    let (mut text, mut started, mut done) = (String::new(), false, false);
    let mut finish: Option<String> = None;
    // index -> (call id, name, arguments)
    let mut calls: BTreeMap<u64, (String, String, String)> = BTreeMap::new();
    let mut buf = Vec::new();
    loop {
        buf.clear();
        let read = Read::take(&mut reader, MAX_LINE_BYTES as u64 + 1)
            .read_until(b'\n', &mut buf)
            .map_err(|e| Failure::Net(e.to_string()))?;
        if read == 0 {
            break;
        }
        if buf.len() > MAX_LINE_BYTES {
            return Err(Failure::Net("a line of the reply was too long".into()));
        }
        let line = String::from_utf8_lossy(&buf);
        let Some(data) = line.trim_end_matches(['\r', '\n']).strip_prefix("data:") else { continue };
        let data = data.trim();
        if data == "[DONE]" {
            done = true;
            break;
        }
        let Ok(v) = serde_json::from_str::<Value>(data) else { continue };
        if v["error"].is_object() {
            return Err(Failure::Api(error_of(&v)));
        }
        let choice = &v["choices"][0];
        if let Some(t) = choice["delta"]["content"].as_str().filter(|t| !t.is_empty()) {
            if !started {
                started = true;
                let item = json!({"type": "message", "id": msg_id, "role": "assistant", "content": []});
                if !on(Ev::Added(item)) {
                    return Err(Failure::Stopped);
                }
            }
            text.push_str(t);
            if !on(Ev::TextDelta { item: msg_id.clone(), delta: t.to_string() }) {
                return Err(Failure::Stopped);
            }
        }
        for c in choice["delta"]["tool_calls"].as_array().into_iter().flatten() {
            let entry = calls.entry(c["index"].as_u64().unwrap_or(0)).or_default();
            if let Some(id) = c["id"].as_str().filter(|s| !s.is_empty()) {
                entry.0 = id.to_string();
            }
            // The name arrives whole, once; some servers repeat it.
            if let Some(name) = c["function"]["name"].as_str().filter(|_| entry.1.is_empty()) {
                entry.1 = name.to_string();
            }
            if let Some(args) = c["function"]["arguments"].as_str() {
                entry.2.push_str(args);
            }
        }
        if let Some(f) = choice["finish_reason"].as_str() {
            finish = Some(f.to_string());
        }
    }
    if !done && finish.is_none() {
        return Err(Failure::Net("the stream ended before the response was complete".into()));
    }

    let mut items = vec![];
    if started {
        let item = json!({"type": "message", "id": msg_id, "role": "assistant",
            "content": [{"type": "output_text", "text": text}]});
        items.push(item.clone());
        if !on(Ev::Done(item)) {
            return Err(Failure::Stopped);
        }
    }
    for (i, (id, name, args)) in calls {
        if name.is_empty() {
            continue;
        }
        let call_id = if id.is_empty() { format!("call_{n}_{i}") } else { id };
        let arguments = if args.trim().is_empty() { "{}".to_string() } else { args };
        let item = json!({"type": "function_call", "id": format!("fc_{n}_{i}"), "call_id": call_id,
            "name": name, "arguments": arguments});
        if !on(Ev::Added(item.clone())) || !on(Ev::Done(item.clone())) {
            return Err(Failure::Stopped);
        }
        items.push(item);
    }
    if items.is_empty() {
        return Err(Failure::Incomplete(finish.unwrap_or_else(|| "empty reply".into())));
    }
    Ok(items)
}

/// The models a provider lists, by name. Where a listing says what each model
/// supports (OpenRouter does), those that cannot call tools are left out.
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

pub fn parse_models(v: &Value) -> Vec<Model> {
    let mut found: Vec<Model> = v["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| m["supported_parameters"].as_array().is_none_or(|p| p.iter().any(|x| x == "tools")))
        .filter_map(|m| {
            let id = m["id"].as_str()?.to_string();
            let name = m["name"].as_str().filter(|n| !n.is_empty()).unwrap_or(&id).to_string();
            Some(Model { id, name })
        })
        .collect();
    found.sort_by_key(|m| m.name.to_lowercase());
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sse(chunks: &[Value]) -> String {
        let mut s: String = chunks.iter().map(|c| format!("data: {c}\n\n")).collect();
        s.push_str("data: [DONE]\n\n");
        s
    }

    #[test]
    fn history_becomes_chat_messages_with_tool_calls_on_the_assistant() {
        let input = vec![
            json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": "add a fix"}]}),
            json!({"type": "reasoning", "id": "r1", "summary": []}),
            json!({"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "Looking."}]}),
            json!({"type": "function_call", "call_id": "c1", "name": "search_nexus", "namespace": "pip", "arguments": "{\"q\":\"x\"}"}),
            json!({"type": "function_call", "call_id": "c2", "name": "mod_info", "arguments": "{}"}),
            json!({"type": "function_call_output", "call_id": "c1", "output": "[]"}),
            json!({"type": "function_call_output", "call_id": "c2", "output": "{}"}),
        ];
        let tools = vec![json!({"type": "function", "name": "search_nexus", "description": "d", "strict": true,
            "parameters": {"type": "object"}})];
        let b =
            body(&Request { model: "m", effort: Some("high"), instructions: "be brief", input: &input, tools: &tools });
        assert_eq!(b["stream"], true);
        assert_eq!(b["tools"][0]["function"]["name"], "search_nexus");
        assert!(b["tools"][0]["function"].get("strict").is_none());
        let m = b["messages"].as_array().unwrap();
        assert_eq!(m.len(), 5, "system, user, assistant with both calls, two tool results");
        assert_eq!(m[0]["role"], "system");
        assert_eq!(m[2]["content"], "Looking.");
        assert_eq!(m[2]["tool_calls"].as_array().unwrap().len(), 2);
        assert_eq!(m[2]["tool_calls"][1]["id"], "c2");
        assert_eq!(m[3]["tool_call_id"], "c1");
        assert!(b.get("reasoning").is_none());
    }

    #[test]
    fn a_call_with_no_text_before_it_gets_its_own_assistant_message() {
        let input = vec![
            json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": "go"}]}),
            json!({"type": "function_call", "call_id": "c1", "name": "t", "arguments": "{}"}),
        ];
        let b = body(&Request { model: "m", effort: None, instructions: "", input: &input, tools: &[] });
        let m = b["messages"].as_array().unwrap();
        assert_eq!(m[2]["role"], "assistant");
        assert_eq!(m[2]["tool_calls"][0]["function"]["name"], "t");
        assert!(b.get("tools").is_none());
    }

    #[test]
    fn text_and_split_tool_calls_stream_into_items() {
        let reply = sse(&[
            json!({"choices": [{"delta": {"role": "assistant", "content": "Hel"}}]}),
            json!({"choices": [{"delta": {"content": "lo"}}]}),
            json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": "call_a", "function": {"name": "search_nexus", "arguments": "{\"q\":"}}]}}]}),
            json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "function": {"name": "search_nexus", "arguments": "\"sky\"}"}}]}}]}),
            json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}),
        ]);
        let mut events = vec![];
        let items = read_stream(reply.as_bytes(), &mut |e| {
            events.push(e);
            true
        })
        .unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0]["content"][0]["text"], "Hello");
        assert_eq!(items[1]["type"], "function_call");
        assert_eq!(items[1]["call_id"], "call_a");
        assert_eq!(items[1]["name"], "search_nexus");
        assert_eq!(items[1]["arguments"], "{\"q\":\"sky\"}");
        assert!(matches!(events[0], Ev::Added(_)));
        assert!(events.iter().any(|e| matches!(e, Ev::TextDelta { delta, .. } if delta == "lo")));
    }

    #[test]
    fn errors_cut_streams_and_empty_replies_fail() {
        let e = read_stream(
            br#"data: {"error": {"code": 402, "message": "Insufficient credits"}}
"#
            .as_slice(),
            &mut |_| true,
        )
        .unwrap_err();
        assert!(matches!(&e, Failure::Api(a) if a.status == 402 && a.message == "Insufficient credits"));
        let cut =
            read_stream(b"data: {\"choices\": [{\"delta\": {\"content\": \"hi\"}}]}\n\n".as_slice(), &mut |_| true);
        assert!(matches!(cut, Err(Failure::Net(_))));
        let empty =
            read_stream(sse(&[json!({"choices": [{"delta": {}, "finish_reason": "length"}]})]).as_bytes(), &mut |_| {
                true
            });
        assert!(matches!(empty, Err(Failure::Incomplete(r)) if r == "length"));
    }

    #[test]
    fn listings_are_sorted_and_keep_only_tool_capable_models_when_they_say() {
        let v = json!({"data": [
            {"id": "z/b", "name": "Zed B", "supported_parameters": ["tools", "temperature"]},
            {"id": "a/no-tools", "name": "Alpha", "supported_parameters": ["temperature"]},
            {"id": "plain-model"},
            {"id": "a/c", "name": "alpha C", "supported_parameters": ["tools"]},
        ]});
        let ids: Vec<String> = parse_models(&v).into_iter().map(|m| m.id).collect();
        assert_eq!(ids, ["a/c", "plain-model", "z/b"]);
    }
}
