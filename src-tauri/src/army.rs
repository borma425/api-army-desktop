use std::{collections::BTreeMap, time::Duration};

use reqwest::{Client, Response, StatusCode, Url, header};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

const ARMY_BASE: &str = "https://borminto.com/api/v1/";
const MAX_RESPONSE: usize = 8 * 1024 * 1024;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Failure {
    pub code: String,
    pub status: u16,
    pub retry_after: Option<u64>,
    pub request_id: Option<String>,
}

impl Failure {
    pub fn new(code: &str, status: u16) -> Self {
        Self {
            code: code.into(),
            status,
            retry_after: None,
            request_id: None,
        }
    }

    fn from_response(response: &Response) -> Self {
        let status = response.status();
        let code = match status {
            StatusCode::UNAUTHORIZED => "invalid_api_key",
            StatusCode::PAYMENT_REQUIRED => "quota_exhausted",
            StatusCode::FORBIDDEN => "access_denied",
            StatusCode::NOT_FOUND => "model_unavailable",
            StatusCode::TOO_MANY_REQUESTS => "rate_limited",
            StatusCode::SERVICE_UNAVAILABLE => "upstream_unavailable",
            _ if status.is_client_error() => "invalid_request",
            _ => "upstream_error",
        };
        Self {
            code: code.into(),
            status: status.as_u16(),
            retry_after: response
                .headers()
                .get(header::RETRY_AFTER)
                .and_then(|value| value.to_str().ok()?.parse().ok()),
            request_id: request_id(response),
        }
    }
}

fn request_id(response: &Response) -> Option<String> {
    let candidate = response.headers().get("x-request-id")?.to_str().ok()?;
    safe_id(candidate).then(|| candidate.to_owned())
}

fn safe_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 210
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"/_.:-@".contains(&byte))
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Model {
    pub id: String,
    pub owned_by: String,
    pub created: Option<i64>,
    #[serde(default)]
    pub output_modalities: Vec<String>,
    #[serde(default)]
    pub groups: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub reasoning_efforts: BTreeMap<String, Vec<String>>,
}

impl Model {
    pub fn is_text(&self) -> bool {
        self.output_modalities.iter().any(|mode| mode == "text")
    }

    pub fn reasoning_efforts(&self, group: &str) -> &[String] {
        self.reasoning_efforts.get(group).map_or(&[], Vec::as_slice)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct KeyStatus {
    pub application: String,
    pub group: Option<String>,
    pub is_enabled: bool,
    pub limits: Limits,
    pub usage: Usage,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Limits {
    pub requests_per_minute: Option<u64>,
    pub concurrent_requests: Option<u64>,
    pub monthly_tokens: Option<u64>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Usage {
    pub requests_last_minute: u64,
    pub running_requests: u64,
    pub monthly_tokens_used: u64,
    pub monthly_tokens_reserved: u64,
    pub monthly_tokens_remaining: Option<u64>,
    pub resets_at: Option<String>,
}

#[derive(Deserialize)]
struct Data<T> {
    data: T,
}

#[derive(Clone)]
pub struct Army {
    client: Client,
    base: Url,
}

impl Army {
    pub fn new() -> Result<Self, reqwest::Error> {
        let client = Client::builder()
            .connect_timeout(Duration::from_secs(8))
            .timeout(Duration::from_secs(102))
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(concat!("API-Army-Desktop/", env!("CARGO_PKG_VERSION")))
            .build()?;
        let base = Url::parse(ARMY_BASE).expect("fixed HTTPS API endpoint");
        #[cfg(feature = "qa")]
        let base = match std::env::var("API_ARMY_QA_BASE") {
            Ok(value) => {
                let candidate = Url::parse(&value).expect("valid QA endpoint");
                assert_eq!(candidate.scheme(), "http");
                assert_eq!(candidate.host_str(), Some("127.0.0.1"));
                assert_eq!(candidate.path(), "/api/v1/");
                candidate
            }
            Err(_) => base,
        };
        Ok(Self { client, base })
    }

    #[cfg(test)]
    pub(crate) fn for_test(base: Url) -> Self {
        Self {
            client: Client::builder().no_proxy().build().unwrap(),
            base,
        }
    }

    pub async fn key(&self, secret: &str) -> Result<KeyStatus, Failure> {
        let request = self.client.get(self.endpoint("key"));
        let (reply, _) = self.send::<Data<KeyStatus>>(request, secret).await?;
        Ok(reply.data)
    }

    pub async fn models(&self, secret: &str) -> Result<Vec<Model>, Failure> {
        let request = self.client.get(self.endpoint("models"));
        let (reply, _) = self.send::<Data<Vec<Model>>>(request, secret).await?;
        Ok(reply
            .data
            .into_iter()
            .filter(|model| safe_id(&model.id))
            .collect())
    }

    pub async fn complete(
        &self,
        secret: &str,
        body: &Value,
    ) -> Result<(Value, Option<String>), Failure> {
        let request = self
            .client
            .post(self.endpoint("chat/completions"))
            .json(body);
        self.send(request, secret).await
    }

    fn endpoint(&self, path: &str) -> Url {
        self.base.join(path).expect("fixed API path")
    }

    async fn send<T: DeserializeOwned>(
        &self,
        request: reqwest::RequestBuilder,
        secret: &str,
    ) -> Result<(T, Option<String>), Failure> {
        let mut response = request
            .bearer_auth(secret)
            .header(header::ACCEPT, "application/json")
            .send()
            .await
            .map_err(network_failure)?;
        let mut failure =
            (!response.status().is_success()).then(|| Failure::from_response(&response));
        let id = request_id(&response);

        let limit = if failure.is_some() {
            16 * 1024
        } else {
            MAX_RESPONSE
        };
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(network_failure)? {
            if body.len() + chunk.len() > limit {
                return Err(failure.unwrap_or_else(|| Failure::new("response_too_large", 502)));
            }
            body.extend_from_slice(&chunk);
        }

        if let Some(ref mut failure) = failure {
            if let Ok(value) = serde_json::from_slice::<Value>(&body)
                && let Some(code) = value
                    .pointer("/error/code")
                    .and_then(Value::as_str)
                    .filter(|code| safe_id(code) && code.len() <= 64 && !code.starts_with("army_"))
            {
                failure.code = code.into();
            }
            return Err(failure.clone());
        }

        let parsed = serde_json::from_slice(&body).map_err(|_| Failure {
            request_id: id.clone(),
            ..Failure::new("invalid_upstream_response", 502)
        })?;
        Ok((parsed, id))
    }
}

fn network_failure(error: reqwest::Error) -> Failure {
    if error.is_timeout() {
        Failure::new("upstream_timeout", 504)
    } else {
        Failure::new("connection_failed", 503)
    }
}

pub fn valid_key(key: &str) -> bool {
    key.strip_prefix("army_").is_some_and(|value| {
        value.len() == 64
            && value
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    })
}

pub async fn complete_message(
    army: &Army,
    secret: &str,
    group: &str,
    request: &crate::protocol::Messages,
    effort: Option<&str>,
) -> Result<(Value, Option<String>, Option<crate::usage::Tokens>), Failure> {
    let mut body = crate::protocol::to_army(request, group)?;
    if let Some(effort) = effort {
        body["reasoning_effort"] = json!(effort);
    }
    let (reply, id) = army.complete(secret, &body).await?;
    ensure_model(&reply, &request.model, id.clone())?;
    let message = crate::protocol::from_army(&reply, request).map_err(|error| Failure {
        request_id: id.clone(),
        ..error
    })?;
    Ok((message, id, crate::usage::Tokens::from_upstream(&reply)))
}

pub struct ProbePace {
    interval: Duration,
    next: tokio::sync::Mutex<tokio::time::Instant>,
}

impl ProbePace {
    pub fn new(requests_per_minute: Option<u64>) -> Self {
        let interval = requests_per_minute
            .filter(|limit| *limit != 0)
            .map(|limit| Duration::from_millis(60_100_u64.div_ceil(limit)))
            .unwrap_or_default();
        Self {
            interval,
            next: tokio::sync::Mutex::new(tokio::time::Instant::now()),
        }
    }

    async fn complete(
        &self,
        army: &Army,
        secret: &str,
        group: &str,
        request: &crate::protocol::Messages,
    ) -> Result<(Value, Option<String>), Failure> {
        let start = {
            let mut next = self.next.lock().await;
            let start = (*next).max(tokio::time::Instant::now());
            *next = start + self.interval;
            start
        };
        tokio::time::sleep_until(start).await;
        tokio::time::timeout(Duration::from_secs(35), async {
            let (message, request_id, _) =
                complete_message(army, secret, group, request, None).await?;
            Ok((message, request_id))
        })
        .await
        .unwrap_or_else(|_| Err(Failure::new("upstream_timeout", 503)))
    }
}

pub async fn verify_model(
    army: &Army,
    secret: &str,
    group: &str,
    model: &str,
    pace: &ProbePace,
) -> Result<Option<String>, Failure> {
    let mut request = json!({
        "model": model,
        "max_tokens": 640,
        "stream": true,
        "system": [{"type":"text", "text":"This is a minimal Claude Code tool round trip."}],
        "messages": [
            {"role": "user", "content": [{"type":"text", "text":"Call army_connection_check once with label check. Once it returns, reply with only its marker."}]}
        ],
        "tools": [{
            "name": "army_connection_check",
            "description": "Returns a short connectivity marker for a QA label.",
            "input_schema": {
                "type": "object",
                "properties": {"label": {"type": "string"}},
                "required": ["label"],
                "additionalProperties": false
            }
        }],
        "tool_choice": {"type": "auto"}
    });
    let convert = |request: Value| {
        serde_json::from_value(request).map_err(|_| Failure::new("invalid_request", 400))
    };
    let (reply, id) = pace
        .complete(army, secret, group, &convert(request.clone())?)
        .await?;
    let content = reply["content"].as_array().ok_or_else(|| Failure {
        request_id: id.clone(),
        ..Failure::new("tool_call_missing", 422)
    })?;
    let calls: Vec<_> = content
        .iter()
        .filter(|block| block["type"] == "tool_use")
        .collect();
    if calls.len() != 1
        || calls[0]["name"] != "army_connection_check"
        || calls[0]["input"]["label"] != "check"
        || !calls[0]["id"].as_str().is_some_and(safe_id)
        || reply["stop_reason"] != "tool_use"
    {
        return Err(Failure {
            request_id: id,
            ..Failure::new("tool_call_missing", 422)
        });
    }
    let marker = format!("ARMY-{}", uuid::Uuid::new_v4().simple());
    let messages = request["messages"]
        .as_array_mut()
        .expect("fixed probe messages");
    messages.push(json!({"role":"assistant", "content":content}));
    messages.push(json!({"role":"user", "content":[{
        "type":"tool_result","tool_use_id":calls[0]["id"],
        "content":[{"type":"text","text":marker}]
    }]}));
    let (reply, id) = pace
        .complete(army, secret, group, &convert(request)?)
        .await?;
    if reply["stop_reason"] != "end_turn"
        || !reply["content"].as_array().is_some_and(|content| {
            content.iter().any(|block| {
                block["type"] == "text"
                    && block["text"]
                        .as_str()
                        .is_some_and(|text| text.contains(&marker))
            })
        })
    {
        return Err(Failure {
            request_id: id,
            ..Failure::new("tool_result_missing", 422)
        });
    }
    Ok(id)
}

pub fn ensure_model(value: &Value, model: &str, request_id: Option<String>) -> Result<(), Failure> {
    if value.get("model").and_then(Value::as_str) == Some(model) {
        Ok(())
    } else {
        Err(Failure {
            request_id,
            ..Failure::new("unexpected_model", 502)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Json, Router, routing::post};
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn uses_a_typed_tool_and_accepts_only_the_expected_tool_result() {
        let model = "openai/qa-model";
        let router = Router::new().route(
            "/api/v1/chat/completions",
            post(move |Json(body): Json<Value>| async move {
                assert_eq!(body["models"], json!([model]));
                assert_eq!(body["group"], "qa-tools");
                assert_eq!(body["tool_choice"], "auto");
                assert!(body.get("parallel_tool_calls").is_none());
                assert_eq!(
                    body.pointer("/tools/0/function/parameters/required"),
                    Some(&json!(["label"]))
                );
                let messages = body["messages"].as_array().unwrap();
                let result = if messages.len() == 2 {
                    json!({"tool_calls":[{
                        "id":"call_qa", "type":"function",
                        "function":{"name":"army_connection_check","arguments":"{\"label\":\"check\"}"}
                    }]})
                } else {
                    assert_eq!(messages[3]["tool_call_id"], "call_qa");
                    json!({"content":messages[3]["content"]})
                };
                (
                    [("x-request-id", "qa-tool-check")],
                    Json(json!({
                        "id":"qa-reply", "model":model,
                        "choices":[{
                            "finish_reason":if messages.len() == 2 { "tool_calls" } else { "stop" },
                            "message":result
                        }]
                    })),
                )
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/api/v1/", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let result = verify_model(
            &Army::for_test(base.parse().unwrap()),
            "qa-upstream",
            "qa-tools",
            model,
            &ProbePace::new(None),
        )
        .await;

        assert_eq!(result.unwrap().as_deref(), Some("qa-tool-check"));
        server.abort();
    }
}
