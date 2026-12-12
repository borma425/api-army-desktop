use std::{
    collections::VecDeque,
    convert::Infallible,
    sync::{Arc, Mutex},
};

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, State, rejection::JsonRejection},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response, Sse, sse::Event},
    routing::{get, post},
};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tokio::{net::TcpListener, sync::watch, task::JoinHandle};
use zeroize::Zeroizing;

use crate::{
    army::{Army, Failure, Model, complete_message, ensure_model},
    protocol::{Messages, stream_events},
    responses,
    usage::{Tokens, Usage},
};

pub type Secret = Arc<Zeroizing<String>>;

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Diagnostic {
    at: String,
    model: String,
    code: String,
    request_id: Option<String>,
}

#[derive(Clone, Default)]
pub struct Journal(Arc<Mutex<VecDeque<Diagnostic>>>);

impl Journal {
    pub fn record(&self, model: &str, code: &str, request_id: Option<String>) {
        if let Ok(mut entries) = self.0.lock() {
            if entries.len() == 25 {
                entries.pop_back();
            }
            entries.push_front(Diagnostic {
                at: chrono::Utc::now().to_rfc3339(),
                model: model.to_owned(),
                code: code.to_owned(),
                request_id,
            });
        }
    }

    pub fn read(&self) -> Vec<Diagnostic> {
        self.0
            .lock()
            .map(|entries| entries.iter().cloned().collect())
            .unwrap_or_default()
    }

    pub fn clear(&self) {
        if let Ok(mut entries) = self.0.lock() {
            entries.clear();
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelRoute {
    pub model: Model,
    pub group: String,
}

const DESKTOP_MODEL_PREFIX: &str = "api-army/claude-sonnet-5-";

impl ModelRoute {
    pub fn reasoning_efforts(&self) -> &[String] {
        self.model.reasoning_efforts(&self.group)
    }

    pub fn claude_desktop_id(&self) -> String {
        if self.model.owned_by == "anthropic" {
            return self.model.id.clone();
        }

        // Desktop recognizes versioned Claude IDs in its picker. This ID stays local.
        let suffix = Sha256::digest(self.model.id.as_bytes());
        format!("{DESKTOP_MODEL_PREFIX}{suffix:x}")
    }
}

fn claude_route<'a>(routes: &'a [ModelRoute], id: &str) -> Option<&'a ModelRoute> {
    routes
        .iter()
        .find(|route| route.model.id == id)
        .or_else(|| {
            if id.starts_with(DESKTOP_MODEL_PREFIX) {
                routes.iter().find(|route| route.claude_desktop_id() == id)
            } else {
                None
            }
        })
}
#[derive(Clone)]
struct BridgeState {
    usage: Usage,
    army: Army,
    secret: Secret,
    journal: Journal,
    token: Secret,
    authority: String,
    models: watch::Receiver<Vec<ModelRoute>>,
    stopped: watch::Receiver<bool>,
}

pub struct Bridge {
    pub url: String,
    pub token: Secret,
    models: watch::Sender<Vec<ModelRoute>>,
    task: JoinHandle<()>,
    stop: watch::Sender<bool>,
}

#[derive(Clone, Copy)]
pub enum Client {
    Claude,
    Codex,
}

impl Bridge {
    pub async fn start(
        army: Army,
        secret: Secret,
        journal: Journal,
        models: Vec<ModelRoute>,
        client: Client,
        usage: Usage,
    ) -> Result<Self, Failure> {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|_| Failure::new("local_connection_failed", 503))?;
        let authority = listener
            .local_addr()
            .map_err(|_| Failure::new("local_connection_failed", 503))?
            .to_string();
        let token = Arc::new(Zeroizing::new(format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        )));
        let (stop, stopped) = watch::channel(false);
        let (models, current_models) = watch::channel(models);
        let state = BridgeState {
            usage,
            army,
            secret,
            journal,
            token: token.clone(),
            authority: authority.clone(),
            models: current_models,
            stopped,
        };

        let router = match client {
            Client::Claude => Router::new()
                .route("/v1/models", get(list_models))
                .route("/v1/models/{*id}", get(find_model))
                .route("/v1/messages", post(messages)),
            Client::Codex => Router::new().route("/v1/responses", post(respond)),
        }
        .layer(DefaultBodyLimit::max(12 * 1024 * 1024))
        .with_state(state);
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });

        Ok(Self {
            url: format!("http://{authority}"),
            token,
            models,
            task,
            stop,
        })
    }

    pub fn models(&self) -> Vec<ModelRoute> {
        self.models.borrow().clone()
    }

    pub fn set_models(&self, models: Vec<ModelRoute>) {
        self.models.send_replace(models);
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        let _ = self.stop.send(true);
        self.task.abort();
    }
}

fn authorized(headers: &HeaderMap, state: &BridgeState) -> bool {
    if *state.stopped.borrow()
        || headers.contains_key(header::ORIGIN)
        || headers
            .get(header::HOST)
            .and_then(|host| host.to_str().ok())
            != Some(&state.authority)
    {
        return false;
    }
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok()?.strip_prefix("Bearer "));
    let api_key = headers
        .get("x-api-key")
        .and_then(|value| value.to_str().ok());
    bearer
        .or(api_key)
        .is_some_and(|candidate| bool::from(candidate.as_bytes().ct_eq(state.token.as_bytes())))
}

fn model_data(model: &Model) -> Value {
    let created = model
        .created
        .and_then(|timestamp| chrono::DateTime::from_timestamp(timestamp, 0));
    json!({
        "id":model.id, "type":"model", "display_name":model.id,
        "created_at":created.unwrap_or_default().to_rfc3339()
    })
}

async fn list_models(State(state): State<BridgeState>, headers: HeaderMap) -> Response {
    if !authorized(&headers, &state) {
        return failure_response(Failure::new("invalid_local_token", 401));
    }
    let items = state
        .models
        .borrow()
        .iter()
        .map(|route| model_data(&route.model))
        .collect::<Vec<_>>();
    Json(json!({
        "data":items, "has_more":false, "first_id":items.first().map(|item| &item["id"]),
        "last_id":items.last().map(|item| &item["id"])
    }))
    .into_response()
}

async fn find_model(
    State(state): State<BridgeState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if !authorized(&headers, &state) {
        return failure_response(Failure::new("invalid_local_token", 401));
    }
    match claude_route(&state.models.borrow(), &id) {
        Some(route) => {
            let mut item = model_data(&route.model);
            item["id"] = json!(id);
            Json(item).into_response()
        }
        None => failure_response(Failure::new("model_unavailable", 404)),
    }
}

async fn messages(
    State(state): State<BridgeState>,
    headers: HeaderMap,
    body: Result<Json<Messages>, JsonRejection>,
) -> Response {
    if !authorized(&headers, &state) {
        return failure_response(Failure::new("invalid_local_token", 401));
    }
    let mut request = match body {
        Ok(Json(request)) => request,
        Err(error) if error.status() == StatusCode::PAYLOAD_TOO_LARGE => {
            return failure_response(Failure::new("request_too_large", 413));
        }
        Err(_) => return failure_response(Failure::new("invalid_request", 400)),
    };
    let route = claude_route(&state.models.borrow(), &request.model).cloned();
    let Some(route) = route else {
        state
            .journal
            .record(&request.model, "model_unavailable", None);
        return failure_response(Failure::new("model_unavailable", 404));
    };
    let client_model = std::mem::replace(&mut request.model, route.model.id.clone());
    let efforts = route.reasoning_efforts();
    let effort = request
        .reasoning_effort()
        .filter(|effort| efforts.iter().any(|allowed| allowed == effort));
    let mut stopped = state.stopped.clone();
    let result = tokio::select! {
        _ = stopped.wait_for(|stopped| *stopped) => Err(Failure::new("local_connection_closed", 503)),
        result = complete_message(&state.army, &state.secret, &route.group, &request, effort) => result,
    };

    match result {
        Ok((mut message, id, tokens)) => {
            state.usage.record("Claude Code", &request.model, tokens);
            state
                .journal
                .record(&request.model, "completed", id.clone());
            message["model"] = json!(client_model);
            let mut response = if request.stream {
                let events = stream_events(&message).into_iter().map(|(name, data)| {
                    Ok::<_, Infallible>(Event::default().event(name).data(data.to_string()))
                });
                Sse::new(futures_util::stream::iter(events)).into_response()
            } else {
                Json(message).into_response()
            };
            add_request_id(&mut response, id.as_deref());
            response
        }
        Err(error) => {
            state
                .journal
                .record(&request.model, &error.code, error.request_id.clone());
            failure_response(error)
        }
    }
}

async fn respond(
    State(state): State<BridgeState>,
    headers: HeaderMap,
    body: Result<Json<Value>, JsonRejection>,
) -> Response {
    if !authorized(&headers, &state) {
        return failure_response(Failure::new("invalid_local_token", 401));
    }
    let request = match body {
        Ok(Json(request)) if request["model"].is_string() => request,
        Err(error) if error.status() == StatusCode::PAYLOAD_TOO_LARGE => {
            return failure_response(Failure::new("request_too_large", 413));
        }
        _ => return failure_response(Failure::new("invalid_request", 400)),
    };
    let model = request["model"].as_str().unwrap_or_default();
    let route = state
        .models
        .borrow()
        .iter()
        .find(|route| route.model.id == model)
        .cloned();
    let Some(route) = route else {
        state.journal.record(model, "model_unavailable", None);
        return failure_response(Failure::new("model_unavailable", 404));
    };
    let mut stopped = state.stopped.clone();
    let result = tokio::select! {
        _ = stopped.wait_for(|stopped| *stopped) => Err(Failure::new("local_connection_closed", 503)),
        result = forward_response(&state, &request, &route) => result,
    };
    match result {
        Ok((reply, id)) => {
            state.journal.record(model, "completed", id.clone());
            let mut response = if request["stream"] == true {
                let events = responses::events(&reply).into_iter().map(|(name, data)| {
                    Ok::<_, Infallible>(Event::default().event(name).data(data.to_string()))
                });
                Sse::new(futures_util::stream::iter(events)).into_response()
            } else {
                Json(reply).into_response()
            };
            add_request_id(&mut response, id.as_deref());
            response
        }
        Err(error) => {
            state
                .journal
                .record(model, &error.code, error.request_id.clone());
            failure_response(error)
        }
    }
}

async fn forward_response(
    state: &BridgeState,
    request: &Value,
    route: &ModelRoute,
) -> Result<(Value, Option<String>), Failure> {
    let model = &route.model.id;
    let (mut body, names) = responses::to_chat(request, &route.group)?;
    if let Some(effort) = request.pointer("/reasoning/effort").and_then(Value::as_str) {
        if route
            .reasoning_efforts()
            .iter()
            .any(|allowed| allowed == effort)
        {
            body["reasoning_effort"] = json!(effort);
        } else if effort != "none" {
            return Err(Failure::new("unsupported_reasoning_effort", 400));
        }
    }
    let (reply, id) = state.army.complete(&state.secret, &body).await?;
    ensure_model(&reply, model, id.clone())?;
    state
        .usage
        .record("Codex", model, Tokens::from_upstream(&reply));
    let response = responses::from_chat(&reply, &names).map_err(|error| Failure {
        request_id: id.clone(),
        ..error
    })?;
    Ok((response, id))
}

fn add_request_id(response: &mut Response, id: Option<&str>) {
    if let Some(value) = id.and_then(|id| HeaderValue::from_str(id).ok()) {
        response.headers_mut().insert("x-request-id", value.clone());
        response.headers_mut().insert("request-id", value);
    }
}

fn failure_response(error: Failure) -> Response {
    let status = StatusCode::from_u16(error.status).unwrap_or(StatusCode::BAD_GATEWAY);
    let kind = match error.status {
        400 | 402 | 413 | 422 => "invalid_request_error",
        401 => "authentication_error",
        403 => "permission_error",
        404 => "not_found_error",
        429 => "rate_limit_error",
        503 => "overloaded_error",
        _ => "api_error",
    };
    let message = match error.code.as_str() {
        "invalid_local_token" => "Restart your client after enabling its integration in API Army.",
        "invalid_api_key" => "Reconnect with a valid API Army key.",
        "model_unavailable" => {
            "This model is outside the current API Army catalog. Refresh the catalog and restart your client."
        }
        "tools_unsupported" | "unsupported_content" => {
            "The request uses a capability unavailable through the selected API Army model."
        }
        "unsupported_reasoning_effort" => {
            "Select a reasoning effort supported by this model. If the catalog changed, restart Codex and start a new chat."
        }
        "upstream_timeout" => "API Army timed out while waiting for the selected model.",
        "request_too_large" => "The request exceeds the API Army desktop size limit.",
        _ => "API Army could not complete the request. Check Logs for details.",
    };
    let mut response = (
        status,
        Json(json!({
            "type":"error", "error":{"type":kind, "message":message},
            "request_id":error.request_id
        })),
    )
        .into_response();
    add_request_id(&mut response, error.request_id.as_deref());
    if let Some(value) = error
        .retry_after
        .and_then(|seconds| HeaderValue::from_str(&seconds.to_string()).ok())
    {
        response.headers_mut().insert(header::RETRY_AFTER, value);
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn authenticates_locally_and_routes_models_to_their_own_groups() {
        let fake = Router::new().route(
            "/api/v1/chat/completions",
            post(|headers: HeaderMap, Json(body): Json<Value>| async move {
                assert_eq!(headers[header::AUTHORIZATION], "Bearer qa-upstream");
                let model = body["models"][0].as_str().unwrap();
                let group = match model {
                    "anthropic/qa-model" => "qa-claude",
                    "openai/qa-model" => "qa-chatgpt",
                    _ => panic!("unexpected model {model}"),
                };
                assert_eq!(body["models"], json!([model]));
                assert_eq!(body["group"], group);
                assert_eq!(body["stream"], false);
                assert_eq!(body["reasoning_effort"], "xhigh");
                (
                    [("x-request-id", "qa-reply")],
                    Json(json!({
                        "id":"gen-qa", "model":model,
                        "choices":[{"finish_reason":"stop","message":{"content":"All set."}}],
                        "usage":{"prompt_tokens":4,"completion_tokens":3}
                    })),
                )
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/api/v1/", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, fake).await.unwrap() });
        let journal = Journal::default();
        let bridge = Bridge::start(
            Army::for_test(base.parse().unwrap()),
            Arc::new(Zeroizing::new("qa-upstream".into())),
            journal.clone(),
            [("anthropic", "qa-claude"), ("openai", "qa-chatgpt")]
                .into_iter()
                .map(|(provider, group)| ModelRoute {
                    model: Model {
                        id: format!("{provider}/qa-model"),
                        owned_by: provider.into(),
                        created: None,
                        output_modalities: vec!["text".into()],
                        groups: vec![group.into()],
                        reasoning_efforts: [(group.into(), vec!["xhigh".into()])].into(),
                    },
                    group: group.into(),
                })
                .collect(),
            Client::Claude,
            Usage::default(),
        )
        .await
        .unwrap();
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let list = format!("{}/v1/models", bridge.url);
        assert_eq!(client.get(&list).send().await.unwrap().status(), 401);
        assert_eq!(
            client
                .get(&list)
                .bearer_auth(bridge.token.as_str())
                .header(header::ORIGIN, "http://localhost")
                .send()
                .await
                .unwrap()
                .status(),
            401
        );
        assert_eq!(
            client
                .get(format!("{list}/anthropic%2Fqa-model"))
                .bearer_auth(bridge.token.as_str())
                .send()
                .await
                .unwrap()
                .status(),
            200
        );

        let endpoint = format!("{}/v1/messages", bridge.url);
        let mut request = json!({
            "model":"other/model","max_tokens":64,"stream":true,
            "output_config":{"effort":"medium"},
            "messages":[{"role":"user","content":"Hello"},{"role":"system","content":[],"output_config":{"effort":"xhigh"}}]
        });
        let response = client
            .post(&endpoint)
            .bearer_auth(bridge.token.as_str())
            .json(&request)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 404);

        let desktop_id = bridge.models()[1].claude_desktop_id();
        let model_details: Value = client
            .get(format!("{list}/{desktop_id}"))
            .bearer_auth(bridge.token.as_str())
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(model_details["id"], desktop_id);
        assert_eq!(model_details["display_name"], "openai/qa-model");

        for (client_model, upstream_model) in [
            ("anthropic/qa-model", "anthropic/qa-model"),
            ("openai/qa-model", "openai/qa-model"),
            (&desktop_id, "openai/qa-model"),
        ] {
            request["model"] = json!(client_model);
            let response = client
                .post(&endpoint)
                .bearer_auth(bridge.token.as_str())
                .json(&request)
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), 200);
            assert_eq!(response.headers()["x-request-id"], "qa-reply");
            let events = response.text().await.unwrap();
            assert!(events.contains("event: message_start"));
            assert!(events.contains(client_model));
            assert!(events.contains("All set."));
            assert!(events.contains("event: message_stop"));
            assert_eq!(journal.read()[0].request_id.as_deref(), Some("qa-reply"));
            assert_eq!(journal.read()[0].model, upstream_model);
        }

        let openai = bridge
            .models()
            .into_iter()
            .find(|route| route.group == "qa-chatgpt")
            .unwrap();
        bridge.set_models(vec![openai]);
        let refreshed: Value = client
            .get(&list)
            .bearer_auth(bridge.token.as_str())
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(refreshed["data"].as_array().unwrap().len(), 1);
        assert_eq!(refreshed["data"][0]["id"], "openai/qa-model");
        request["model"] = json!("anthropic/qa-model");
        let removed = client
            .post(&endpoint)
            .bearer_auth(bridge.token.as_str())
            .json(&request)
            .send()
            .await
            .unwrap();
        assert_eq!(removed.status(), 404);
        assert_eq!(journal.read()[0].code, "model_unavailable");
        let codex = Bridge::start(
            Army::for_test(base.parse().unwrap()),
            Arc::new(Zeroizing::new("qa-upstream".into())),
            journal.clone(),
            bridge.models(),
            Client::Codex,
            Usage::default(),
        )
        .await
        .unwrap();
        let endpoint = format!("{}/v1/responses", codex.url);
        let mut request = json!({"model":"openai/qa-model","input":"Hello","reasoning":{"effort":"xhigh"},"stream":true});
        let response = client
            .post(&endpoint)
            .bearer_auth(codex.token.as_str())
            .json(&request)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        assert!(response.text().await.unwrap().contains("All set."));
        request["reasoning"]["effort"] = json!("ultra");
        let response = client
            .post(endpoint)
            .bearer_auth(codex.token.as_str())
            .json(&request)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 400);
        assert_eq!(journal.read()[0].code, "unsupported_reasoning_effort");
        #[cfg(windows)]
        if let Some(binary) = std::env::var_os("API_ARMY_QA_CLAUDE_CLI") {
            let home = tempfile::tempdir().unwrap();
            let path = std::path::PathBuf::from(binary);
            let url = bridge.url.clone();
            let token = bridge.token.clone();
            let output = tokio::task::spawn_blocking(move || {
                crate::windows_claude::terminal_command(&path, home.path(), &url, token.as_str())
                    .env("USERPROFILE", home.path())
                    .env("CLAUDE_CONFIG_DIR", home.path().join(".claude"))
                    .args([
                        "--print",
                        "--tools",
                        "",
                        "--effort",
                        "xhigh",
                        "--model",
                        "openai/qa-model",
                        "Reply briefly.",
                    ])
                    .output()
                    .unwrap()
            })
            .await
            .unwrap();
            assert!(
                output.status.success()
                    && String::from_utf8_lossy(&output.stdout).contains("All set."),
                "The Windows Claude CLI did not receive the fixture reply: {} {}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr),
            );
            println!(
                "The official Windows Claude CLI used the API Army gateway with a fresh profile."
            );
        }
        drop(bridge);
        server.abort();
    }
}
