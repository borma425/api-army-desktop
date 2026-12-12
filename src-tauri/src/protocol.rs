use serde::Deserialize;
use serde_json::{Value, json};

use crate::army::Failure;

const MAX_TOOL_DESCRIPTION_CHARS: usize = 4096;
const TOOL_DESCRIPTION_NOTE: &str =
    " … Full instructions are in the parameters schema description.";
const UNUSED_TOOL_PARAMETER: &str = "__api_army_unused";

#[derive(Deserialize)]
pub struct Messages {
    pub model: String,
    pub max_tokens: u64,
    #[serde(default)]
    pub stream: bool,
    #[serde(default)]
    system: Value,
    messages: Vec<InputMessage>,
    #[serde(default)]
    tools: Vec<InputTool>,
    #[serde(default)]
    tool_choice: Value,
    #[serde(default)]
    temperature: Option<f64>,
    #[serde(default)]
    top_p: Option<f64>,
    #[serde(default)]
    stop_sequences: Vec<String>,
    #[serde(default)]
    output_config: Value,
}

#[derive(Deserialize)]
struct InputMessage {
    role: String,
    content: Value,
    #[serde(default)]
    output_config: Value,
}

impl Messages {
    pub fn reasoning_effort(&self) -> Option<&str> {
        self.messages
            .iter()
            .rev()
            .filter(|message| message.role == "system")
            .find_map(|message| message.output_config["effort"].as_str())
            .or_else(|| self.output_config["effort"].as_str())
    }
}

#[derive(Deserialize)]
struct InputTool {
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    input_schema: Value,
    #[serde(rename = "type", default)]
    kind: Option<String>,
}

impl InputTool {
    fn takes_no_arguments(&self) -> bool {
        let schema = &self.input_schema;
        schema["type"] == "object"
            && schema["additionalProperties"] == false
            && schema["properties"]
                .as_object()
                .is_some_and(|properties| properties.is_empty())
            && schema.get("patternProperties").is_none()
    }
}

fn invalid() -> Failure {
    Failure::new("invalid_request", 400)
}

fn unsupported() -> Failure {
    Failure::new("unsupported_content", 400)
}

fn field_string<'a>(value: &'a Value, field: &str) -> Result<&'a str, Failure> {
    value.get(field).and_then(Value::as_str).ok_or_else(invalid)
}

fn plain_contents(content: &Value) -> Result<String, Failure> {
    match content {
        Value::String(text) => Ok(text.clone()),
        Value::Array(blocks) => blocks
            .iter()
            .map(|block| {
                if field_string(block, "type")? != "text" {
                    return Err(unsupported());
                }
                field_string(block, "text")
            })
            .collect::<Result<Vec<_>, _>>()
            .map(|parts| parts.join("\n")),
        _ => Err(invalid()),
    }
}

fn flush_text(messages: &mut Vec<Value>, role: &str, text: &mut Vec<&str>) {
    if !text.is_empty() {
        messages.push(json!({"role": role, "content": text.join("\n")}));
        text.clear();
    }
}

fn append_message(output: &mut Vec<Value>, message: &InputMessage) -> Result<(), Failure> {
    let role = message.role.as_str();
    if !matches!(role, "user" | "assistant" | "system") {
        return Err(invalid());
    }
    if let Some(text) = message.content.as_str() {
        output.push(json!({"role": role, "content": text}));
        return Ok(());
    }

    let mut text = Vec::new();
    let mut calls = Vec::new();
    for block in message.content.as_array().ok_or_else(invalid)? {
        match (role, field_string(block, "type")?) {
            (_, "text") => text.push(field_string(block, "text")?),
            ("assistant", "tool_use") => {
                let input = block
                    .get("input")
                    .filter(|input| input.is_object())
                    .ok_or_else(invalid)?;
                calls.push(json!({
                    "id": field_string(block, "id")?,
                    "type": "function",
                    "function": {"name":field_string(block, "name")?, "arguments":input.to_string()}
                }));
            }
            ("user", "tool_result") => {
                flush_text(output, role, &mut text);
                let mut content = match block.get("content") {
                    None | Some(Value::Null) => String::new(),
                    Some(value) => plain_contents(value)?,
                };
                if block.get("is_error").and_then(Value::as_bool) == Some(true) {
                    content = format!("Tool error: {content}");
                }
                output.push(json!({
                    "role":"tool",
                    "tool_call_id":field_string(block, "tool_use_id")?,
                    "content":content
                }));
            }
            ("assistant", "thinking" | "redacted_thinking") => {}
            _ => return Err(unsupported()),
        }
    }
    if calls.is_empty() {
        flush_text(output, role, &mut text);
    } else {
        let content = (!text.is_empty()).then(|| text.join("\n"));
        output.push(json!({"role":role, "content":content, "tool_calls":calls}));
    }
    Ok(())
}

pub fn to_army(request: &Messages, group: &str) -> Result<Value, Failure> {
    if request.max_tokens == 0 {
        return Err(unsupported());
    }
    let mut messages = Vec::new();
    if !request.system.is_null() {
        messages.push(json!({"role":"system", "content":plain_contents(&request.system)?}));
    }
    for message in &request.messages {
        append_message(&mut messages, message)?;
    }
    if messages.is_empty() || messages.len() > 256 || request.tools.len() > 64 {
        return Err(invalid());
    }

    let mut output = json!({
        "models": [request.model],
        "group": group,
        "messages": messages,
        "max_tokens": request.max_tokens.clamp(16, 32768),
        "stream": false
    });
    if let Some(format) = request
        .output_config
        .get("format")
        .filter(|format| !format.is_null())
    {
        let schema = format.get("schema").filter(|schema| schema.is_object());
        match (format["type"].as_str(), schema) {
            (Some("json_schema"), Some(schema)) => {
                output["response_format"] = json!({
                    "type":"json_schema",
                    "json_schema":{"name":"claude_result", "schema":schema, "strict":true}
                });
            }
            _ => return Err(unsupported()),
        }
    }
    if let Some(temperature) = request.temperature {
        output["temperature"] = json!(temperature);
    }
    if let Some(top_p) = request.top_p {
        output["top_p"] = json!(top_p);
    }
    if !request.stop_sequences.is_empty() {
        output["stop"] = json!(request.stop_sequences);
    }
    if !request.tools.is_empty() {
        let mut tools = Vec::new();
        for tool in &request.tools {
            if tool
                .kind
                .as_deref()
                .is_some_and(|kind| !matches!(kind, "custom" | "function"))
                || !tool.input_schema.is_object()
            {
                return Err(unsupported());
            }
            let mut description = tool.description.clone();
            let mut parameters = tool.input_schema.clone();
            if parameters["additionalProperties"]
                .as_object()
                .is_some_and(|schema| schema.is_empty())
            {
                parameters["additionalProperties"] = json!(true);
            }
            if description
                .char_indices()
                .nth(MAX_TOOL_DESCRIPTION_CHARS)
                .is_some()
            {
                let schema_description = match parameters["description"].as_str() {
                    Some(existing) => format!("{existing}\n\nTool instructions:\n{description}"),
                    None => description.clone(),
                };
                parameters["description"] = json!(schema_description);

                let preview_limit =
                    MAX_TOOL_DESCRIPTION_CHARS - TOOL_DESCRIPTION_NOTE.chars().count();
                let preview: String = description.chars().take(preview_limit).collect();
                description = preview + TOOL_DESCRIPTION_NOTE;
            }
            if tool.takes_no_arguments() {
                parameters["properties"][UNUSED_TOOL_PARAMETER] = json!({
                    "type":"string",
                    "description":"This tool takes no arguments. Leave this property omitted."
                });
            }
            tools.push(json!({
                "type":"function",
                "function": {
                    "name":tool.name, "description":description, "parameters":parameters
                }
            }));
        }
        output["tools"] = json!(tools);

        if !request.tool_choice.is_null() {
            output["tool_choice"] = match field_string(&request.tool_choice, "type")? {
                "auto" => json!("auto"),
                "none" => json!("none"),
                "any" => json!("required"),
                "tool" => json!({
                    "type":"function", "function":{"name":field_string(&request.tool_choice, "name")?}
                }),
                _ => return Err(invalid()),
            };
            if request.tool_choice["disable_parallel_tool_use"].as_bool() == Some(true) {
                output["parallel_tool_calls"] = json!(false);
            }
        }
    }
    Ok(output)
}

pub fn from_army(reply: &Value, request: &Messages) -> Result<Value, Failure> {
    let incompatible = || Failure::new("invalid_upstream_response", 502);
    let choice = reply.pointer("/choices/0").ok_or_else(incompatible)?;
    let message = choice.get("message").ok_or_else(incompatible)?;
    let model = reply
        .get("model")
        .and_then(Value::as_str)
        .ok_or_else(incompatible)?;
    let mut content = Vec::new();

    if let Some(text) = message["content"].as_str().filter(|text| !text.is_empty()) {
        content.push(json!({"type":"text", "text":text}));
    }
    if let Some(calls) = message["tool_calls"].as_array() {
        for call in calls {
            let mut input: Value = serde_json::from_str(
                call.pointer("/function/arguments")
                    .and_then(Value::as_str)
                    .ok_or_else(incompatible)?,
            )
            .map_err(|_| incompatible())?;
            let arguments = input.as_object_mut().ok_or_else(incompatible)?;
            let id = call["id"].as_str().ok_or_else(incompatible)?;
            let name = call
                .pointer("/function/name")
                .and_then(Value::as_str)
                .ok_or_else(incompatible)?;
            if request
                .tools
                .iter()
                .any(|tool| tool.name == name && tool.takes_no_arguments())
            {
                arguments.remove(UNUSED_TOOL_PARAMETER);
            }
            content.push(json!({"type":"tool_use", "id":id, "name":name, "input":input}));
        }
    }
    let stop = match choice["finish_reason"].as_str() {
        Some("tool_calls") if content.iter().any(|block| block["type"] == "tool_use") => "tool_use",
        Some("tool_calls") => return Err(incompatible()),
        Some("length") => "max_tokens",
        Some("content_filter") => "refusal",
        Some("stop") | None => "end_turn",
        _ => return Err(incompatible()),
    };
    if content.is_empty() && stop == "end_turn" {
        return Err(incompatible());
    }
    let id = reply["id"].as_str().ok_or_else(incompatible)?;

    Ok(json!({
        "id":id, "type":"message", "role":"assistant", "model":model, "content":content,
        "stop_reason":stop, "stop_sequence":null, "usage":{
            "input_tokens":reply.pointer("/usage/prompt_tokens").and_then(Value::as_u64).unwrap_or_default(),
            "output_tokens":reply.pointer("/usage/completion_tokens").and_then(Value::as_u64).unwrap_or_default()
        }
    }))
}

pub fn stream_events(message: &Value) -> Vec<(&'static str, Value)> {
    let mut start = message.clone();
    start["content"] = json!([]);
    start["stop_reason"] = Value::Null;
    start["usage"]["output_tokens"] = json!(0);
    let mut events = vec![(
        "message_start",
        json!({"type":"message_start", "message":start}),
    )];

    if let Some(blocks) = message["content"].as_array() {
        for (index, block) in blocks.iter().enumerate() {
            let (start, delta) = if block["type"] == "tool_use" {
                (
                    json!({"type":"tool_use", "id":block["id"], "name":block["name"], "input":{}}),
                    json!({"type":"input_json_delta", "partial_json":block["input"].to_string()}),
                )
            } else {
                (
                    json!({"type":"text", "text":""}),
                    json!({"type":"text_delta", "text":block["text"]}),
                )
            };
            events.extend([
                (
                    "content_block_start",
                    json!({"type":"content_block_start", "index":index, "content_block":start}),
                ),
                (
                    "content_block_delta",
                    json!({"type":"content_block_delta", "index":index, "delta":delta}),
                ),
                (
                    "content_block_stop",
                    json!({"type":"content_block_stop", "index":index}),
                ),
            ]);
        }
    }
    events.extend([
        ("message_delta", json!({
            "type":"message_delta",
            "delta":{"stop_reason":message["stop_reason"], "stop_sequence":message["stop_sequence"]},
            "usage":{"output_tokens":message["usage"]["output_tokens"]}
        })),
        ("message_stop", json!({"type":"message_stop"})),
    ]);
    events
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_claude_json_schema_output_to_the_army_contract() {
        let schema = json!({
            "type":"object", "properties":{"result":{"type":"string"}},
            "required":["result"], "additionalProperties":false
        });
        let request: Messages = serde_json::from_value(json!({
            "model":"openai/test", "max_tokens":128,
            "messages":[{"role":"user","content":"Return the result."}],
            "output_config":{"format":{"type":"json_schema","schema":schema}}
        }))
        .unwrap();
        let body = to_army(&request, "group-1").unwrap();
        assert_eq!(
            body["response_format"],
            json!({
                "type":"json_schema",
                "json_schema":{"name":"claude_result","schema":schema,"strict":true}
            })
        );
    }

    #[test]
    fn keeps_model_and_group_with_tool_round_trip() {
        let request: Messages = serde_json::from_value(json!({
            "model":"openai/example", "max_tokens":50000, "stream":true,
            "system":[{"type":"text", "text":"Use local tools."}],
            "messages":[
                {"role":"user", "content":"Read the file."},
                {"role":"assistant", "content":[{"type":"tool_use","id":"call_1","name":"Read","input":{"path":"example.txt"}}]},
                {"role":"user", "content":[{"type":"tool_result","tool_use_id":"call_1","content":"sample"}]}
            ],
            "tools":[{"name":"Read","input_schema":{"type":"object"}}],
            "tool_choice":{"type":"tool","name":"Read","disable_parallel_tool_use":true}
        })).unwrap();
        let body = to_army(&request, "coding").unwrap();
        assert_eq!(body["models"], json!(["openai/example"]));
        assert_eq!(body["group"], "coding");
        assert_eq!(body["max_tokens"], 32768);
        assert_eq!(body["stream"], false);
        assert_eq!(body["messages"][0]["role"], "system");
        assert_eq!(
            body["messages"][2]["tool_calls"][0]["function"]["arguments"],
            r#"{"path":"example.txt"}"#
        );
        assert_eq!(
            body["messages"][3],
            json!({"role":"tool","tool_call_id":"call_1","content":"sample"})
        );
        assert_eq!(body["tool_choice"]["function"]["name"], "Read");
        assert_eq!(body["parallel_tool_calls"], false);
    }

    #[test]
    fn keeps_long_tool_instructions_within_the_army_description_limit() {
        let short_description = "é".repeat(MAX_TOOL_DESCRIPTION_CHARS);
        let long_description = format!("{short_description}\nUse only the requested file.");
        let request: Messages = serde_json::from_value(json!({
            "model":"openai/example", "max_tokens":128,
            "messages":[{"role":"user", "content":"Read the file."}],
            "tools":[
                {"name":"Read", "description":long_description, "input_schema":{
                    "type":"object", "description":"File selection.", "properties":{"path":{"type":"string"}}
                }},
                {"name":"List", "description":short_description, "input_schema":{"type":"object"}}
            ]
        })).unwrap();
        let body = to_army(&request, "coding").unwrap();
        let long_tool = &body["tools"][0]["function"];
        let preview = long_tool["description"].as_str().unwrap();
        assert_eq!(preview.chars().count(), MAX_TOOL_DESCRIPTION_CHARS);
        assert!(preview.ends_with(TOOL_DESCRIPTION_NOTE));
        assert_eq!(
            long_tool["parameters"]["description"],
            format!("File selection.\n\nTool instructions:\n{long_description}")
        );
        assert_eq!(
            long_tool["parameters"]["properties"]["path"]["type"],
            "string"
        );

        let short_tool = &body["tools"][1]["function"];
        assert_eq!(short_tool["description"], short_description);
        assert_eq!(short_tool["parameters"], json!({"type":"object"}));
    }

    #[test]
    fn sends_and_restores_a_tool_with_no_arguments() {
        let request: Messages = serde_json::from_value(json!({
            "model":"openai/example", "max_tokens":128,
            "messages":[{"role":"user", "content":"List the items."}],
            "tools":[{"name":"List", "input_schema":{"type":"object","properties":{},"additionalProperties":false}}]
        })).unwrap();
        let body = to_army(&request, "coding").unwrap();
        let schema = &body["tools"][0]["function"]["parameters"];
        assert_eq!(
            schema["properties"][UNUSED_TOOL_PARAMETER]["type"],
            "string"
        );
        assert!(schema.get("required").is_none());
        assert_eq!(schema["additionalProperties"], false);

        let message = from_army(
            &json!({
                "id":"gen-test", "model":"openai/example",
                "choices":[{"finish_reason":"tool_calls", "message":{
                    "tool_calls":[{"id":"call_1","function":{
                        "name":"List","arguments":json!({(UNUSED_TOOL_PARAMETER):""}).to_string()
                    }}]
                }}]
            }),
            &request,
        )
        .unwrap();
        assert_eq!(message["content"][0]["input"], json!({}));
    }

    #[test]
    fn normalizes_unrestricted_additional_tool_properties() {
        let constrained = json!({"type":"string"});
        let request: Messages = serde_json::from_value(json!({
            "model":"openai/example", "max_tokens":128,
            "messages":[{"role":"user", "content":"Review the plan."}],
            "tools":[
                {"name":"ExitPlanMode","input_schema":{"type":"object","properties":{},"additionalProperties":{}}},
                {"name":"Constrained","input_schema":{"type":"object","additionalProperties":constrained}}
            ]
        })).unwrap();
        let body = to_army(&request, "coding").unwrap();
        assert_eq!(
            body["tools"][0]["function"]["parameters"]["additionalProperties"],
            true
        );
        assert_eq!(
            body["tools"][1]["function"]["parameters"]["additionalProperties"],
            constrained
        );
    }

    #[test]
    fn converts_tool_use_and_closes_sse_once() {
        let request: Messages = serde_json::from_value(json!({
            "model":"anthropic/example", "max_tokens":128,
            "messages":[{"role":"user", "content":"Read the file."}]
        }))
        .unwrap();
        let message = from_army(&json!({
            "id":"gen-test", "model":"anthropic/example",
            "choices":[{"finish_reason":"tool_calls", "message":{
                "content":"Reading the file.",
                "tool_calls":[{"id":"call_1","function":{"name":"Read","arguments":"{\"path\":\"example.txt\"}"}}]
            }}],
            "usage":{"prompt_tokens":12,"completion_tokens":8}
        }), &request).unwrap();
        assert_eq!(message["stop_reason"], "tool_use");
        assert_eq!(message["content"][1]["input"]["path"], "example.txt");
        let events = stream_events(&message);
        assert_eq!(events[0].0, "message_start");
        assert_eq!(events[5].1["delta"]["type"], "input_json_delta");
        assert_eq!(events[7].1["usage"]["output_tokens"], 8);
        assert_eq!(events.last().unwrap().0, "message_stop");
        assert_eq!(
            events
                .iter()
                .filter(|(event, _)| *event == "message_stop")
                .count(),
            1
        );
    }

    #[test]
    fn declines_content_without_a_supported_translation() {
        let request: Messages = serde_json::from_value(json!({
            "model":"model", "max_tokens":128,
            "messages":[{"role":"user", "content":[{"type":"document","source":{}}]}]
        }))
        .unwrap();
        assert_eq!(
            to_army(&request, "coding").unwrap_err().code,
            "unsupported_content"
        );
        assert!(
            from_army(
                &json!({
                    "id":"gen-test","model":"model",
                    "choices":[{"finish_reason":"tool_calls","message":{"content":null}}]
                }),
                &request
            )
            .is_err()
        );
    }
}
