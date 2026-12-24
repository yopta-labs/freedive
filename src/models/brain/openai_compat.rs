//! Chat Completions framing shared by DeepSeek, Cerebras and compatible servers.
use serde_json::{Value, json};

use super::{ModelError, chat::Reply, transport::invalid_response};

fn call_index(
    reply: &Reply,
    part: &Value,
    id: Option<&str>,
    position: u64,
    count: usize,
) -> Result<u64, ModelError> {
    if !part["index"].is_null() {
        return part["index"].as_u64().ok_or_else(invalid_response);
    }
    if let Some(id) = id {
        let mut matched = reply
            .calls
            .iter()
            .filter(|(_, call)| call.id == id)
            .map(|(index, _)| *index);
        if let (Some(index), None) = (matched.next(), matched.next()) {
            return Ok(index);
        }
    }
    if count == 1
        && reply.calls.len() == 1
        && let Some((&index, call)) = reply.calls.first_key_value()
        && (call.id.is_empty() || id.is_none_or(|id| id == call.id))
    {
        return Ok(index);
    }
    // An unindexed fragment cannot identify one of several calls by position alone.
    if let Some(call) = reply.calls.get(&position)
        && count == reply.calls.len()
        && !call.id.is_empty()
        && id == Some(call.id.as_str())
    {
        return Ok(position);
    }
    if !reply.calls.contains_key(&position)
        && reply.calls.len() as u64 == position
        && (position == 0 || reply.calls.keys().next_back() == Some(&(position - 1)))
    {
        return Ok(position);
    }
    Err(invalid_response())
}

fn append_content(reply: &mut Reply, delta: &Value) -> Result<(), ModelError> {
    let start = reply.text.len();
    match &delta["content"] {
        Value::Null => {}
        Value::String(text) => reply.text.push_str(text),
        Value::Array(parts) => {
            for part in parts {
                match part["type"].as_str() {
                    Some("text" | "output_text") => {
                        reply
                            .text
                            .push_str(part["text"].as_str().ok_or_else(invalid_response)?);
                    }
                    Some("refusal") => {
                        reply.refused = true;
                        let text = part["refusal"].as_str().or_else(|| part["text"].as_str());
                        reply.text.push_str(text.ok_or_else(invalid_response)?);
                    }
                    // Скрытые рассуждения и служебные поля не являются текстом ответа.
                    _ => {}
                }
            }
        }
        _ => return Err(invalid_response()),
    }
    if !delta["refusal"].is_null() {
        let refusal = delta["refusal"].as_str().ok_or_else(invalid_response)?;
        reply.refused |= !refusal.is_empty();
        if &reply.text[start..] != refusal {
            reply.text.push_str(refusal);
        }
    }
    Ok(())
}

pub(super) fn absorb(reply: &mut Reply, record: &Value) -> Result<bool, ModelError> {
    // BoundedWire переносит usage в счётчик, оставляя в записи null.
    if record["choices"].is_null() && record.get("usage").is_some() {
        return Ok(false);
    }
    let choices = record["choices"].as_array().ok_or_else(invalid_response)?;
    let Some(choice) = choices
        .iter()
        .find(|c| c["index"].is_null() || c["index"] == 0)
    else {
        return Ok(false);
    };
    let delta = match &choice["delta"] {
        Value::Object(fields) if !fields.is_empty() => &choice["delta"],
        Value::Null | Value::Object(_) => &choice["message"],
        _ => return Err(invalid_response()),
    };
    if !delta["tool_calls"].is_null() && !delta["tool_calls"].is_array() {
        return Err(invalid_response());
    }
    append_content(reply, delta)?;
    if let Some(raw) = delta["reasoning_content"].as_str() {
        reply.reasoning.get_or_insert_default().push_str(raw);
    }
    if let Some(calls) = delta["tool_calls"].as_array() {
        for (position, part) in calls.iter().enumerate() {
            let id = match &part["id"] {
                Value::Null => None,
                Value::String(s) => (!s.is_empty()).then_some(s.as_str()),
                _ => return Err(invalid_response()),
            };
            let index = call_index(reply, part, id, position as u64, calls.len())?;
            let call = reply.calls.entry(index).or_default();
            if let Some(id) = id {
                if !call.id.is_empty() && call.id != id {
                    return Err(invalid_response());
                }
                call.id = id.to_owned();
            }
            if let Some(extra) = part.get("extra_content").filter(|v| !v.is_null()) {
                match &call.extra_content {
                    None => call.extra_content = Some(extra.clone()),
                    Some(previous) if previous != extra => return Err(invalid_response()),
                    Some(_) => {}
                }
            }
            let function = &part["function"];
            if let Some(name) = function["name"].as_str().filter(|s| !s.is_empty())
                && call.name != name
            {
                call.name.push_str(name);
            }
            match &function["arguments"] {
                Value::String(s) => call.arguments.push_str(s),
                args @ Value::Object(_) if call.arguments.is_empty() => {
                    call.arguments = args.to_string()
                }
                Value::Null => {}
                _ => return Err(invalid_response()),
            }
        }
    }
    match &choice["finish_reason"] {
        Value::String(reason)
            if reason == "stop"
                || (reason == "tool_calls" && !reply.calls.is_empty())
                || (reason == "content_filter" && reply.refused && reply.calls.is_empty()) =>
        {
            Ok(true)
        }
        Value::Null => Ok(choice["message"].is_object()),
        _ => {
            // A terminal choice can still be followed by a usage-only chunk.
            reply.truncated = true;
            Ok(true)
        }
    }
}

pub(super) fn assistant(reply: &Reply) -> Value {
    let mut message = json!({"role":"assistant","content":reply.text});
    if !reply.calls.is_empty() {
        message["tool_calls"] = Value::Array(
            reply
                .calls
                .values()
                .map(|call| {
                    let mut part = json!({"id":call.id,"type":"function",
                        "function":{"name":call.name,"arguments":call.arguments}});
                    if let Some(extra) = &call.extra_content {
                        part["extra_content"] = extra.clone();
                    }
                    part
                })
                .collect(),
        );
    }
    message
}

pub(in crate::models) fn cache(body: &mut Value, config: &crate::config::ProviderCacheConfig) {
    if let Some(key) = &config.prompt_cache_key {
        body["prompt_cache_key"] = json!(key);
    }
    if let Some(slot) = config.id_slot {
        body["id_slot"] = json!(slot);
    }
    if let Some(enabled) = config.cache_prompt.or(config.id_slot.map(|_| true)) {
        body["cache_prompt"] = json!(enabled);
    }
}

#[tokio::test]
async fn explicit_cache_opt_out_survives_live_frame_replacement() {
    let body = crate::models::exchange::bounded::tests::two_frames(
        "openai-compat",
        &[json!({"choices":[{"finish_reason":"stop","delta":{"content":"ok"}}]})],
    )
    .await;
    assert_eq!(body["id_slot"], 3);
    assert_eq!(body["cache_prompt"], false);
    assert_eq!(body["messages"][0]["content"], "first");
    assert_eq!(body["messages"][2]["content"][1]["type"], "image_url");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{
        brain::chat::Protocol,
        exchange::bounded::{Assistant, Codec},
    };

    fn read(chunks: Vec<Value>, done: bool) -> Result<Assistant, ModelError> {
        let protocol = Protocol::OpenAI {
            effort: None,
            disable_thinking: false,
        };
        let mut reply = Reply::default();
        let mut completed = false;
        for chunk in chunks {
            completed = protocol.absorb(&mut reply, chunk).map_err(|e| e.error)?;
            if completed {
                break;
            }
        }
        protocol.finish(reply, completed, done)
    }

    #[test]
    fn chat_stream_reads_visible_parts_of_one_choice_and_ignores_usage() {
        let reply = read(
            vec![
                json!({"choices":[{"index":0,"delta":{"role":"assistant","content":null}}]}),
                json!({"usage":null}),
                json!({"choices":[{"index":1,"delta":{"content":"other"},"finish_reason":"stop"}]}),
                json!({"choices":[{"index":0,"delta":{"content":"Открыл "}}]}),
                json!({"choices":[{"index":0,"delta":{"content":[
                    {"type":"reasoning","text":"hidden"},
                    {"type":"text","text":"окно"},
                    {"type":"output_text","text":"."}
                ]},"finish_reason":"stop"}]}),
            ],
            true,
        )
        .unwrap();
        assert_eq!(reply.text, "Открыл окно.");
        assert_eq!(
            reply.items,
            [json!({"role":"assistant","content":"Открыл окно."})]
        );
        let reply = read(
            vec![json!({"choices":[{"delta":{}, "message":{
                "content":[{"type":"text","text":"Ответ"}]
            }}]})],
            false,
        )
        .unwrap();
        assert_eq!(reply.text, "Ответ");
    }

    #[test]
    fn chat_stream_keeps_refusals_visible_and_never_dispatches_refused_calls() {
        let refusal = json!({"choices":[{"delta":{"content":null,"refusal":"Не могу"}}]});
        let end = json!({"choices":[{"delta":{"content":[
            {"type":"refusal","refusal":" выполнить."}
        ]},"finish_reason":"content_filter"}]});
        let reply = read(vec![refusal.clone(), end], true).unwrap();
        assert_eq!(reply.text, "Не могу выполнить.");
        assert!(reply.calls.is_empty());

        let call = json!({"choices":[{"delta":{"tool_calls":[{
            "index":0,"id":"call_1","function":{"name":"key","arguments":"{}"}
        }]}}]});
        for order in [vec![call.clone(), refusal.clone()], vec![refusal, call]] {
            assert!(matches!(read(order, true), Err(ModelError::Protocol(_))));
        }
        let single = json!({"choices":[{"message":{"content":"Отказ","refusal":"Отказ"}}]});
        assert_eq!(read(vec![single], false).unwrap().text, "Отказ");
    }

    #[test]
    fn chat_stream_rejects_empty_completions_but_allows_tools_without_text() {
        for delta in [
            json!({}),
            json!({"content":"  "}),
            json!({"reasoning_content":"hidden"}),
            json!({"content":"ok","tool_calls":{}}),
        ] {
            let chunk = json!({"choices":[{"delta":delta,"finish_reason":"stop"}]});
            assert!(matches!(
                read(vec![chunk], true),
                Err(ModelError::Protocol(_))
            ));
        }
        let reply = read(
            vec![
                json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1",
                "function":{"name":"key","arguments":"{\"chord\":"}}]}}]}),
                json!({"choices":[{"delta":{"tool_calls":[{"index":0,
                "function":{"arguments":"[\"Tab\"]}"}}]},"finish_reason":"tool_calls"}]}),
            ],
            true,
        )
        .unwrap();
        assert_eq!(reply.calls.len(), 1);
        assert_eq!(reply.calls[0].args().unwrap(), json!({"chord":["Tab"]}));
    }
}
