use std::collections::BTreeMap;

use serde_json::{Value, json};

use crate::{army::Failure, usage::Tokens};

#[derive(Default)]
pub struct ToolNames(BTreeMap<String, (Option<String>, String)>);

fn invalid() -> Failure {
    Failure::new("unsupported_content", 400)
}

fn upstream_error() -> Failure {
    Failure::new("invalid_upstream_response", 502)
}

fn string<'a>(value: &'a Value, key: &str) -> Result<&'a str, Failure> {
    value[key].as_str().ok_or_else(invalid)
}

impl ToolNames {
    fn register(
        &mut self,
        schemas: &mut Vec<Value>,
        supplied: &Value,
        namespace: Option<&str>,
    ) -> Result<(), Failure> {
        match supplied["type"].as_str() {
            Some("namespace") if namespace.is_none() => {
                let name = string(supplied, "name")?;
                for tool in supplied["tools"].as_array().ok_or_else(invalid)? {
                    self.register(schemas, tool, Some(name))?;
                }
                Ok(())
            }
            Some("function") => {
                let name = string(supplied, "name")?;
                let key = namespace.map_or_else(|| name.to_owned(), |ns| format!("{ns}__{name}"));
                let translated = if key.len() <= 64
                    && key
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
                {
                    key
                } else {
                    format!("tool_{}", self.0.len())
                };
                if self.0.contains_key(&translated) {
                    return Err(invalid());
                }
                let description: String = supplied["description"]
                    .as_str()
                    .unwrap_or_default()
                    .chars()
                    .take(4096)
                    .collect();
                let mut schema = supplied
                    .get("parameters")
                    .filter(|p| p.is_object())
                    .cloned()
                    .unwrap_or_else(|| json!({"type":"object","properties":{}}));
                if schema["additionalProperties"]
                    .as_object()
                    .is_some_and(|fields| fields.is_empty())
                {
                    schema["additionalProperties"] = json!(true);
                }
                if schema["properties"]
                    .as_object()
                    .is_some_and(|fields| fields.is_empty())
                {
                    schema["properties"]["__api_army_unused"] = json!({
                        "type":"string","description":"Unused. Omit this property."
                    });
                }
                self.0.insert(
                    translated.clone(),
                    (namespace.map(str::to_owned), name.to_owned()),
                );
                schemas.push(json!({"type":"function","function":{
                    "name":translated,"description":description,"parameters":schema
                }}));
                Ok(())
            }
            // Hosted and custom-text tools require provider support. The catalog
            // advertises ordinary client functions instead.
            _ => Ok(()),
        }
    }

    fn translated(&self, item: &Value) -> Result<String, Failure> {
        let name = string(item, "name")?;
        let namespace = item["namespace"].as_str();
        Ok(self
            .0
            .iter()
            .find(|(_, (ns, original))| ns.as_deref() == namespace && original == name)
            .map(|(key, _)| key.clone())
            .unwrap_or_else(|| {
                namespace.map_or_else(|| name.to_owned(), |ns| format!("{ns}__{name}"))
            }))
    }
}

fn message_content(content: &Value) -> Result<Value, Failure> {
    if content.is_string() {
        return Ok(content.clone());
    }
    let parts: Result<Vec<_>, _> = content
        .as_array()
        .ok_or_else(invalid)?
        .iter()
        .map(|part| match part["type"].as_str() {
            Some("input_text" | "output_text" | "text") => string(part, "text"),
            Some("refusal") => string(part, "refusal"),
            _ => Err(invalid()),
        })
        .collect();
    Ok(json!(parts?.join("\n")))
}

pub fn to_chat(request: &Value, group: &str) -> Result<(Value, ToolNames), Failure> {
    let model = string(request, "model")?;
    if request["previous_response_id"].is_string() {
        return Err(invalid());
    }
    let mut names = ToolNames::default();
    let mut schemas = Vec::new();
    if let Some(tools) = request["tools"].as_array() {
        for tool in tools {
            names.register(&mut schemas, tool, None)?;
        }
    }
    let inputs = request["input"].as_array();
    for item in inputs
        .into_iter()
        .flatten()
        .filter(|item| item["type"] == "additional_tools")
    {
        for tool in item["tools"].as_array().ok_or_else(invalid)? {
            names.register(&mut schemas, tool, None)?;
        }
    }
    let mut messages: Vec<Value> = Vec::new();
    if let Some(instructions) = request["instructions"]
        .as_str()
        .filter(|text| !text.is_empty())
    {
        messages.push(json!({"role":"system","content":instructions}));
    }
    if let Some(text) = request["input"].as_str() {
        messages.push(json!({"role":"user","content":text}));
    } else {
        for item in inputs.ok_or_else(invalid)? {
            match item["type"].as_str() {
                Some("message") | None => {
                    let role = match string(item, "role")? {
                        "developer" | "system" => "system",
                        role @ ("user" | "assistant") => role,
                        _ => return Err(invalid()),
                    };
                    messages
                        .push(json!({"role":role,"content":message_content(&item["content"])?}));
                }
                Some("function_call") => {
                    let call = json!({
                        "id":string(item,"call_id")?, "type":"function",
                        "function":{"name":names.translated(item)?,"arguments":string(item,"arguments")?}
                    });
                    if let Some(last) = messages.last_mut().filter(|msg| msg["role"] == "assistant")
                    {
                        if let Some(calls) = last["tool_calls"].as_array_mut() {
                            calls.push(call);
                        } else {
                            last["tool_calls"] = json!([call]);
                        }
                    } else {
                        messages
                            .push(json!({"role":"assistant","content":null,"tool_calls":[call]}));
                    }
                }
                Some("function_call_output") => {
                    let output = message_content(&item["output"])?;
                    messages.push(json!({"role":"tool","tool_call_id":string(item,"call_id")?,"content":output}));
                }
                Some("reasoning" | "additional_tools") => {}
                _ => return Err(invalid()),
            }
        }
    }
    if messages.is_empty() || messages.len() > 256 || schemas.len() > 64 {
        return Err(invalid());
    }
    let mut body = json!({
        "group":group,"models":[model],"messages":messages,
        "max_tokens":request["max_output_tokens"].as_u64().unwrap_or(8192).clamp(16, 32768),
        "stream":false
    });
    if !schemas.is_empty() {
        body["tools"] = json!(schemas);
        body["tool_choice"] = match request["tool_choice"].as_str() {
            Some(choice @ ("auto" | "none" | "required")) => json!(choice),
            _ => json!("auto"),
        };
        if request["parallel_tool_calls"] == false {
            body["parallel_tool_calls"] = json!(false);
        }
    }
    if let Some(text) = request
        .pointer("/text/format")
        .filter(|format| format["type"] == "json_schema")
    {
        body["response_format"] = json!({"type":"json_schema","json_schema":{
            "name":string(text,"name")?,"schema":text["schema"], "strict":text["strict"]
        }});
    }
    Ok((body, names))
}

pub fn from_chat(reply: &Value, names: &ToolNames) -> Result<Value, Failure> {
    let choice = reply.pointer("/choices/0").ok_or_else(upstream_error)?;
    let message = choice.get("message").ok_or_else(upstream_error)?;
    let suffix = uuid::Uuid::new_v4().simple().to_string();
    let mut output = Vec::new();
    if let Some(text) = message["content"].as_str().filter(|text| !text.is_empty()) {
        output.push(json!({
            "type":"message","id":format!("msg_{suffix}"),"role":"assistant","status":"completed",
            "content":[{"type":"output_text","text":text,"annotations":[]}]
        }));
    }
    for (index, call) in message["tool_calls"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
    {
        let key = call["function"]["name"]
            .as_str()
            .ok_or_else(upstream_error)?;
        let (namespace, original) = names.0.get(key).ok_or_else(upstream_error)?;
        let mut arguments: Value = serde_json::from_str(
            call["function"]["arguments"]
                .as_str()
                .ok_or_else(upstream_error)?,
        )
        .map_err(|_| upstream_error())?;
        let fields = arguments.as_object_mut().ok_or_else(upstream_error)?;
        fields.remove("__api_army_unused");
        let mut item = json!({
            "type":"function_call","id":format!("fc_{suffix}_{index}"),
            "call_id":call["id"].as_str().ok_or_else(upstream_error)?,"name":original,
            "arguments":arguments.to_string(),"status":"completed"
        });
        if let Some(namespace) = namespace {
            item["namespace"] = json!(namespace);
        }
        output.push(item);
    }
    if output.is_empty() {
        return Err(upstream_error());
    }
    let tokens = Tokens::from_upstream(reply);
    let status = if choice["finish_reason"] == "length" {
        "incomplete"
    } else {
        "completed"
    };
    Ok(json!({
        "id":format!("resp_{suffix}"),"object":"response","created_at":chrono::Utc::now().timestamp(),
        "status":status,"model":reply["model"],"output":output,
        "incomplete_details":(status=="incomplete").then(|| json!({"reason":"max_output_tokens"})),
        "usage":tokens.map(|tokens| json!({
            "input_tokens":tokens.input,
            "input_tokens_details":{"cached_tokens":tokens.cached,"cache_write_tokens":tokens.cache_write},
            "output_tokens":tokens.output,
            "output_tokens_details":{"reasoning_tokens":reply.pointer("/usage/completion_tokens_details/reasoning_tokens").and_then(Value::as_u64).unwrap_or_default()},
            "total_tokens":tokens.input.saturating_add(tokens.output)
        }))
    }))
}

pub fn events(response: &Value) -> Vec<(&'static str, Value)> {
    let mut created = response.clone();
    created["status"] = json!("in_progress");
    created["output"] = json!([]);
    created["usage"] = Value::Null;
    let mut events = vec![("response.created", json!({"response":created}))];
    for (index, item) in response["output"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
    {
        let mut started = item.clone();
        started["status"] = json!("in_progress");
        if item["type"] == "message" {
            started["content"] = json!([]);
        } else {
            started["arguments"] = json!("");
        }
        events.push((
            "response.output_item.added",
            json!({"output_index":index,"item":started}),
        ));
        if item["type"] == "message" {
            let text = &item["content"][0]["text"];
            events.push((
                "response.content_part.added",
                json!({
                    "output_index":index,"item_id":item["id"],"content_index":0,
                    "part":{"type":"output_text","text":"","annotations":[]}
                }),
            ));
            events.push((
                "response.output_text.delta",
                json!({
                    "output_index":index,"item_id":item["id"],"content_index":0,"delta":text
                }),
            ));
            events.push((
                "response.output_text.done",
                json!({
                    "output_index":index,"item_id":item["id"],"content_index":0,"text":text
                }),
            ));
        } else {
            events.push((
                "response.function_call_arguments.delta",
                json!({
                    "output_index":index,"item_id":item["id"],"delta":item["arguments"]
                }),
            ));
            events.push((
                "response.function_call_arguments.done",
                json!({
                    "output_index":index,"item_id":item["id"],"arguments":item["arguments"]
                }),
            ));
        }
        events.push((
            "response.output_item.done",
            json!({"output_index":index,"item":item}),
        ));
    }
    let last = if response["status"] == "incomplete" {
        "response.incomplete"
    } else {
        "response.completed"
    };
    events.push((last, json!({"response":response})));
    for (index, (event, data)) in events.iter_mut().enumerate() {
        data["type"] = json!(event);
        data["sequence_number"] = json!(index);
    }
    events
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn namespace_calls_and_results_keep_the_client_tool_identity() {
        let tools = json!([{"type":"namespace", "name":"project", "tools":[{
            "type":"function","name":"read","description":"Read the fixture.",
            "parameters":{"type":"object","properties":{"path":{"type":"string"}},"required":["path"]}
        }]}]);
        let request = json!({"model":"provider/model","input":"Read the fixture.","tools":tools});
        let (chat, names) = to_chat(&request, "group-1").unwrap();
        assert_eq!(chat["models"], json!(["provider/model"]));
        assert_eq!(chat["group"], "group-1");
        assert_eq!(chat["tools"][0]["function"]["name"], "project__read");
        let reply = json!({
            "model":"provider/model","choices":[{"message":{"tool_calls":[{
                "id":"call_fixture","function":{"name":"project__read","arguments":"{\"path\":\"fixture.txt\"}"}
            }]}}]
        });
        let result = from_chat(&reply, &names).unwrap();
        let call = &result["output"][0];
        assert_eq!(call["namespace"], "project");
        assert_eq!(call["name"], "read");
        let replay = json!({"model":"provider/model","tools":tools,"input":[
            {"type":"message","role":"user","content":"Read the fixture."},
            call,
            {"type":"function_call_output","call_id":"call_fixture","output":"fixture marker"}
        ]});
        let (chat, _) = to_chat(&replay, "group-1").unwrap();
        assert_eq!(
            chat["messages"][1]["tool_calls"][0]["function"]["name"],
            "project__read"
        );
        assert_eq!(chat["messages"][2]["tool_call_id"], "call_fixture");
        assert_eq!(chat["messages"][2]["content"], "fixture marker");
        assert_eq!(events(&result).last().unwrap().0, "response.completed");
    }
}
