mod army;
mod bridge;
mod claude_profile;
mod codex_profile;
mod ide;
mod protocol;
mod responses;
mod updater;
mod usage;
#[cfg(windows)]
mod windows_claude;
#[cfg(windows)]
mod windows_claude_policy;

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use army::{Army, Failure, KeyStatus, Model, ProbePace, valid_key, verify_model};
use bridge::{Bridge, Client, Diagnostic, Journal, ModelRoute, Secret};
use claude_profile::ClaudeProfile;
use codex_profile::CodexProfile;
use futures_util::{StreamExt, stream};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tauri::{Manager, State, ipc::Channel};
use tokio::sync::Mutex;
use zeroize::Zeroizing;

const CREDENTIAL_SERVICE: &str = "com.borminto.api-army";
const CREDENTIAL_ACCOUNT: &str = "army-key";

type Verified = BTreeMap<String, Vec<String>>;
type Checks = BTreeMap<String, BTreeMap<String, ModelCheck>>;

#[derive(Clone, Copy, Deserialize, Serialize)]
struct ModelCheck {
    verified_at: Option<i64>,
    next_check: i64,
}

impl ModelCheck {
    fn passed(at: i64) -> Self {
        Self {
            verified_at: Some(at),
            next_check: at + COMPATIBILITY_MAX_AGE,
        }
    }

    fn failed(previous: Option<Self>, at: i64, error: &Failure) -> Self {
        let temporary = matches!(error.status, 429 | 500..=599)
            && !matches!(
                error.code.as_str(),
                "unexpected_model" | "invalid_upstream_response"
            );
        if temporary {
            Self {
                verified_at: previous.and_then(|check| check.verified_at),
                next_check: at + 30 * 60,
            }
        } else {
            Self {
                verified_at: None,
                next_check: at + 6 * 60 * 60,
            }
        }
    }

    fn is_current(self, at: i64) -> bool {
        self.verified_at.is_some_and(|verified| {
            (0..COMPATIBILITY_MAX_AGE).contains(&at.saturating_sub(verified))
        })
    }
}

#[derive(Default, Deserialize, Serialize)]
struct RememberedModels {
    fingerprint: String,
    #[serde(default)]
    checked_at: i64,
    #[serde(default, skip_serializing)]
    verified: Verified,
    #[serde(default)]
    checks: Checks,
}

struct Connection {
    secret: Secret,
    key: KeyStatus,
    models: Vec<Model>,
    checks: Checks,
    checked_at: i64,
    remembered: bool,
    storage_warning: bool,
}

impl Connection {
    fn view(&self) -> View {
        View {
            key: self.key.clone(),
            models: self.models.clone(),
            verified: verified_models(&self.checks),
            checked_at: self.checked_at,
            remembered: self.remembered,
            storage_warning: self.storage_warning,
            codex_catalog_changed: false,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct View {
    key: KeyStatus,
    models: Vec<Model>,
    verified: Verified,
    checked_at: i64,
    remembered: bool,
    storage_warning: bool,
    codex_catalog_changed: bool,
}

#[derive(Default)]
struct Session {
    connection: Option<Connection>,
    claude: Option<ActiveClaude>,
    codex: Option<ActiveCodex>,
    stored_key: bool,
}

struct ActiveClaude {
    profile: ClaudeProfile,
    bridge: Bridge,
    preferred_group: String,
    picker_synced: bool,
}

struct ActiveCodex {
    profile: CodexProfile,
    bridge: Bridge,
    preferred_group: String,
    picker_synced: bool,
}

struct App {
    army: Army,
    journal: Journal,
    usage: usage::Usage,
    session: Mutex<Session>,
    catalog_sync: Mutex<()>,
    home: PathBuf,
    config: PathBuf,
    root: PathBuf,
}

impl App {
    fn models_file(&self) -> PathBuf {
        self.root.join("claude-model-checks.json")
    }

    fn stop_claude(&self, session: &mut Session) -> Result<(), Failure> {
        if let Some(active) = &session.claude {
            #[cfg(windows)]
            windows_claude_policy::DesktopPolicy::new(&self.root).restore()?;
            active.profile.deactivate()?;
            session.claude.take();
        } else {
            ClaudeProfile::recover(&self.root)?;
            #[cfg(windows)]
            windows_claude_policy::DesktopPolicy::new(&self.root).restore()?;
        }
        Ok(())
    }
    fn stop_codex(&self, session: &mut Session) -> Result<(), Failure> {
        if let Some(active) = &session.codex {
            active.profile.deactivate()?;
            session.codex.take();
        } else {
            CodexProfile::recover(&self.root)?;
        }
        Ok(())
    }

    fn stop_integrations(&self, session: &mut Session) -> Result<(), Failure> {
        let claude = self.stop_claude(session);
        claude.and(self.stop_codex(session))
    }
}

fn fingerprint(secret: &str) -> String {
    format!("{:x}", Sha256::digest(secret.as_bytes()))
}

const COMPATIBILITY_MAX_AGE: i64 = 24 * 60 * 60;

fn get_saved_models(path: &Path, secret: &str) -> RememberedModels {
    let mut saved = fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<RememberedModels>(&bytes).ok())
        .filter(|saved| saved.fingerprint == fingerprint(secret))
        .unwrap_or_default();
    for (group, models) in std::mem::take(&mut saved.verified) {
        let checks = saved.checks.entry(group).or_default();
        for model in models {
            checks
                .entry(model)
                .or_insert_with(|| ModelCheck::passed(saved.checked_at));
        }
    }
    saved
}

fn verified_models(checks: &Checks) -> Verified {
    let now = chrono::Utc::now().timestamp();
    checks
        .iter()
        .map(|(group, models)| {
            (
                group.clone(),
                models
                    .iter()
                    .filter(|(_, check)| check.is_current(now))
                    .map(|(model, _)| model.clone())
                    .collect(),
            )
        })
        .collect()
}

fn candidates(models: &[Model], scope: Option<&str>) -> Vec<(String, String)> {
    let mut pairs: Vec<_> = models
        .iter()
        .filter(|model| model.is_text())
        .flat_map(|model| {
            model
                .groups
                .iter()
                .filter(move |group| scope.is_none_or(|scope| scope == group.as_str()))
                .map(|group| (group.clone(), model.id.clone()))
        })
        .collect();
    pairs.sort_unstable();
    pairs.dedup();
    pairs
}

fn save_models(app: &App, connection: &Connection) {
    if connection.remembered {
        let saved = RememberedModels {
            fingerprint: fingerprint(&connection.secret),
            checked_at: connection.checked_at,
            verified: Verified::new(),
            checks: connection.checks.clone(),
        };
        if let Ok(value) = serde_json::to_value(saved) {
            let _ = ide::write_json(&app.models_file(), &value);
        }
    }
}

fn entry() -> keyring::Result<keyring::Entry> {
    keyring::Entry::new(CREDENTIAL_SERVICE, CREDENTIAL_ACCOUNT)
}

fn delete_credential() -> keyring::Result<()> {
    match entry()?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(error) => Err(error),
    }
}

async fn read_connection(app: &App, secret: Secret) -> Result<Connection, Failure> {
    if !valid_key(&secret) {
        return Err(Failure::new("invalid_api_key", 401));
    }

    let key = app.army.key(&secret).await?;
    if !key.is_enabled {
        return Err(Failure::new("key_disabled", 403));
    }
    let models = app.army.models(&secret).await?;
    let saved = get_saved_models(&app.models_file(), &secret);
    let checks = catalog_checks(saved.checks, &candidates(&models, key.group.as_deref()));
    Ok(Connection {
        checks,
        checked_at: saved.checked_at,
        secret,
        key,
        models,
        remembered: false,
        storage_warning: false,
    })
}

#[tauri::command]
async fn initialize(app: State<'_, App>) -> Result<Option<View>, Failure> {
    let mut session = app.session.lock().await;
    if let Some(connection) = &session.connection {
        return Ok(Some(connection.view()));
    }
    let stored = tokio::time::timeout(
        Duration::from_secs(3),
        tauri::async_runtime::spawn_blocking(|| entry()?.get_password()),
    )
    .await;
    let Ok(Ok(Ok(secret))) = stored else {
        return Ok(None);
    };
    session.stored_key = true;
    let mut connection = read_connection(&app, Arc::new(Zeroizing::new(secret))).await?;
    connection.remembered = true;
    let view = connection.view();
    session.connection = Some(connection);
    Ok(Some(view))
}

#[tauri::command]
async fn connect(app: State<'_, App>, key: String, remember: bool) -> Result<View, Failure> {
    let key = Zeroizing::new(key);
    let secret = Arc::new(Zeroizing::new(key.trim().to_owned()));
    let mut session = app.session.lock().await;
    let mut connection = read_connection(&app, secret.clone()).await?;
    app.stop_integrations(&mut session)?;
    let saved = if remember || session.stored_key {
        let result = tauri::async_runtime::spawn_blocking(move || {
            if remember {
                entry()?.set_password(&secret)
            } else {
                delete_credential()
            }
        })
        .await;
        matches!(result, Ok(Ok(())))
    } else {
        true
    };
    if saved {
        session.stored_key = remember;
    }
    connection.remembered = remember && saved;
    connection.storage_warning = !saved;
    if !connection.remembered {
        let _ = fs::remove_file(app.models_file());
    }
    app.journal.clear();
    app.usage.clear();
    let view = connection.view();
    session.connection = Some(connection);
    Ok(view)
}

#[tauri::command]
async fn disconnect(app: State<'_, App>) -> Result<(), Failure> {
    let mut session = app.session.lock().await;
    app.stop_integrations(&mut session)?;
    session.connection.take();
    app.journal.clear();
    app.usage.clear();
    let _ = fs::remove_file(app.models_file());
    if !session.stored_key {
        return Ok(());
    }

    let result = tauri::async_runtime::spawn_blocking(delete_credential).await;
    if matches!(result, Ok(Ok(()))) {
        session.stored_key = false;
        Ok(())
    } else {
        Err(Failure::new("secure_store_remove_failed", 500))
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct CheckProgress {
    tested: usize,
    total: usize,
}

fn catalog_checks(mut previous: Checks, pairs: &[(String, String)]) -> Checks {
    previous.retain(|group, models| {
        models.retain(|model, _| pairs.binary_search(&(group.clone(), model.clone())).is_ok());
        !models.is_empty()
    });
    previous
}

#[tauri::command]
async fn check_models(
    app: State<'_, App>,
    progress: Channel<CheckProgress>,
    force: bool,
) -> Result<View, Failure> {
    sync_models(&app, Some(progress), force).await
}

#[tauri::command]
async fn sync_catalog(app: State<'_, App>) -> Result<View, Failure> {
    sync_models(&app, None, false).await
}

async fn sync_models(
    app: &App,
    progress: Option<Channel<CheckProgress>>,
    force: bool,
) -> Result<View, Failure> {
    let _scan = app.catalog_sync.lock().await;
    let (secret, previous) = {
        let session = app.session.lock().await;
        let connection = session.connection.as_ref().ok_or_else(disconnected)?;
        (connection.secret.clone(), connection.checks.clone())
    };
    let (key, models) = tokio::try_join!(app.army.key(&secret), app.army.models(&secret))?;
    if !key.is_enabled {
        let mut session = app.session.lock().await;
        if session
            .connection
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(&current.secret, &secret))
        {
            app.stop_integrations(&mut session)?;
        }
        return Err(Failure::new("key_disabled", 403));
    }
    let pairs = candidates(&models, key.group.as_deref());
    let mut checks = catalog_checks(previous, &pairs);
    let now = chrono::Utc::now().timestamp();
    let pending: Vec<_> = pairs
        .into_iter()
        .filter(|(group, model)| {
            force
                || checks
                    .get(group)
                    .and_then(|items| items.get(model))
                    .is_none_or(|result| result.next_check <= now)
        })
        .collect();
    let concurrency = key.limits.concurrent_requests.unwrap_or(3).clamp(1, 3) as usize;
    let total = pending.len();
    let pace = Arc::new(ProbePace::new(key.limits.requests_per_minute));
    let requests = stream::iter(pending)
        .map(|(group, model)| {
            let army = app.army.clone();
            let secret = secret.clone();
            let pace = pace.clone();
            async move {
                let connected = app
                    .session
                    .lock()
                    .await
                    .connection
                    .as_ref()
                    .is_some_and(|connection| Arc::ptr_eq(&connection.secret, &secret));
                let result = if connected {
                    verify_model(&army, &secret, &group, &model, &pace).await
                } else {
                    Err(disconnected())
                };
                (group, model, result)
            }
        })
        .buffer_unordered(concurrency);
    futures_util::pin_mut!(requests);
    let mut tested = 0;
    let mut interrupted = None;
    if total > 0
        && let Some(progress) = &progress
    {
        let _ = progress.send(CheckProgress { tested, total });
    }
    while let Some((group, model, result)) = requests.next().await {
        let at = chrono::Utc::now().timestamp();
        let models = checks.entry(group).or_default();
        match result {
            Ok(id) => {
                app.journal.record(&model, "verified", id);
                models.insert(model, ModelCheck::passed(at));
            }
            Err(error) => {
                app.journal
                    .record(&model, &error.code, error.request_id.clone());
                if key_blocks_model_checks(&error) {
                    interrupted = Some(error);
                    break;
                }
                let check = ModelCheck::failed(models.get(&model).copied(), at, &error);
                models.insert(model, check);
            }
        }
        tested += 1;
        if let Some(progress) = &progress {
            let _ = progress.send(CheckProgress { tested, total });
        }
    }

    let mut session = app.session.lock().await;
    let connection = session
        .connection
        .as_mut()
        .filter(|current| Arc::ptr_eq(&current.secret, &secret))
        .ok_or_else(disconnected)?;
    connection.key = key;
    connection.models = models;
    connection.checks = checks;
    if tested > 0 {
        connection.checked_at = chrono::Utc::now().timestamp();
    }
    save_models(app, connection);
    let mut view = connection.view();
    let claude_update = (|| {
        if let Some(active) = &mut session.claude {
            let routes = catalog_routes(
                &view.models,
                view.key.group.as_deref(),
                &active.preferred_group,
                &view.verified,
            );
            if routes != active.bridge.models() || !active.picker_synced {
                active.bridge.set_models(routes.clone());
                active.picker_synced = false;
                active.profile.update_models(&routes)?;
                active.picker_synced = true;
            }
        }
        Ok(())
    })();
    let codex_update = (|| {
        if let Some(active) = &mut session.codex {
            let routes = catalog_routes(
                &view.models,
                view.key.group.as_deref(),
                &active.preferred_group,
                &view.verified,
            );
            if routes != active.bridge.models() || !active.picker_synced {
                active.bridge.set_models(routes.clone());
                active.picker_synced = false;
                if routes.is_empty() {
                    app.stop_codex(&mut session)?;
                } else {
                    active.profile.update_models(&routes)?;
                    active.picker_synced = true;
                    view.codex_catalog_changed = true;
                }
            }
        }
        Ok(())
    })();
    claude_update.and(codex_update)?;
    if let Some(error) = interrupted
        && view.verified.values().all(Vec::is_empty)
    {
        return Err(error);
    }
    Ok(view)
}

fn disconnected() -> Failure {
    Failure::new("not_connected", 401)
}

fn key_blocks_model_checks(error: &Failure) -> bool {
    matches!(
        error.code.as_str(),
        "not_connected"
            | "invalid_api_key"
            | "key_disabled"
            | "application_disabled"
            | "quota_exhausted"
            | "rate_limited"
    )
}

fn catalog_routes(
    catalog: &[Model],
    key_group: Option<&str>,
    preferred_group: &str,
    verified: &Verified,
) -> Vec<ModelRoute> {
    catalog
        .iter()
        .filter(|model| model.is_text())
        .filter_map(|model| {
            let eligible = |group: &&String| {
                key_group.is_none_or(|scope| scope == group.as_str())
                    && verified
                        .get(*group)
                        .is_some_and(|models| models.contains(&model.id))
            };
            let group = model
                .groups
                .iter()
                .filter(eligible)
                .find(|group| group.as_str() == preferred_group)
                .or_else(|| model.groups.iter().filter(eligible).min())?;
            Some(ModelRoute {
                model: model.clone(),
                group: group.clone(),
            })
        })
        .collect()
}

#[tauri::command]
async fn set_claude_enabled(
    app: State<'_, App>,
    enabled: bool,
    model: Option<String>,
    group: Option<String>,
) -> Result<bool, Failure> {
    let mut session = app.session.lock().await;
    if !enabled {
        app.stop_claude(&mut session)?;
        return Ok(false);
    }
    if session.claude.is_some() {
        return Ok(true);
    }
    let connection = session.connection.as_ref().ok_or_else(disconnected)?;
    if !connection.key.is_enabled {
        return Err(Failure::new("key_disabled", 403));
    }
    let preferred_group = group.unwrap_or_default();
    let routes = catalog_routes(
        &connection.models,
        connection.key.group.as_deref(),
        &preferred_group,
        &verified_models(&connection.checks),
    );
    let best = model
        .as_deref()
        .and_then(|model| routes.iter().find(|route| route.model.id == model))
        .or_else(|| {
            routes
                .iter()
                .find(|route| route.model.owned_by == "anthropic")
        })
        .or_else(|| routes.first())
        .ok_or_else(|| Failure::new("no_compatible_models", 422))?;
    let selected = best.model.id.clone();
    let bridge = Bridge::start(
        app.army.clone(),
        connection.secret.clone(),
        app.journal.clone(),
        routes,
        Client::Claude,
        app.usage.clone(),
    )
    .await?;
    let profile = ClaudeProfile::activate(&app.root, &app.home, &app.config, &bridge, &selected)?;
    session.claude = Some(ActiveClaude {
        profile,
        bridge,
        preferred_group,
        picker_synced: true,
    });
    app.journal.record(&selected, "session_started", None);
    Ok(true)
}

#[tauri::command]
async fn claude_enabled(app: State<'_, App>) -> Result<bool, Failure> {
    let session = app.session.lock().await;
    if session.claude.is_none() {
        ClaudeProfile::recover(&app.root)?;
        #[cfg(windows)]
        windows_claude_policy::DesktopPolicy::new(&app.root).restore()?;
    }
    Ok(session.claude.is_some())
}

#[cfg(windows)]
#[tauri::command]
async fn launch_claude(app: State<'_, App>, model: Option<String>) -> Result<(), Failure> {
    let session = app.session.lock().await;
    let active = session
        .claude
        .as_ref()
        .ok_or_else(|| Failure::new("claude_integration_off", 409))?;
    let models = active.bridge.models();
    let selected = models
        .iter()
        .find(|route| Some(&route.model.id) == model.as_ref())
        .or_else(|| {
            models
                .iter()
                .find(|route| route.model.owned_by == "anthropic")
        })
        .or_else(|| models.first())
        .ok_or_else(|| Failure::new("no_compatible_models", 422))?
        .model
        .id
        .clone();
    let root = app.root.clone();
    let url = active.bridge.url.clone();
    let token = active.bridge.token.clone();
    tauri::async_runtime::spawn_blocking(move || {
        windows_claude::launch(&root, &url, token.as_str(), &models, &selected)
    })
    .await
    .map_err(|_| Failure::new("claude_launch_failed", 500))?
}

#[cfg(not(windows))]
#[tauri::command]
fn launch_claude() -> Result<(), Failure> {
    Err(Failure::new("unsupported_platform", 400))
}

#[tauri::command]
async fn set_codex_enabled(
    app: State<'_, App>,
    enabled: bool,
    model: Option<String>,
    group: Option<String>,
) -> Result<bool, Failure> {
    let mut session = app.session.lock().await;
    if !enabled {
        app.stop_codex(&mut session)?;
        return Ok(false);
    }
    if session.codex.is_some() {
        return Ok(true);
    }
    let connection = session.connection.as_ref().ok_or_else(disconnected)?;
    if !connection.key.is_enabled {
        return Err(Failure::new("key_disabled", 403));
    }
    let preferred_group = group.unwrap_or_default();
    let routes = catalog_routes(
        &connection.models,
        connection.key.group.as_deref(),
        &preferred_group,
        &verified_models(&connection.checks),
    );
    let best = model
        .as_deref()
        .and_then(|model| routes.iter().find(|route| route.model.id == model))
        .or_else(|| {
            routes
                .iter()
                .find(|route| route.model.id == "openai/gpt-6.1-sol")
        })
        .or_else(|| routes.iter().find(|route| route.model.owned_by == "openai"))
        .or_else(|| routes.first())
        .ok_or_else(|| Failure::new("no_compatible_models", 422))?;
    let selected = best.model.id.clone();
    let bridge = Bridge::start(
        app.army.clone(),
        connection.secret.clone(),
        app.journal.clone(),
        routes,
        Client::Codex,
        app.usage.clone(),
    )
    .await?;
    let profile = CodexProfile::activate(&app.root, &app.home, &bridge, &selected)?;
    session.codex = Some(ActiveCodex {
        profile,
        bridge,
        preferred_group,
        picker_synced: true,
    });
    app.journal.record(&selected, "codex_started", None);
    Ok(true)
}

#[tauri::command]
async fn set_codex_default(
    app: State<'_, App>,
    model: String,
    group: String,
) -> Result<(), Failure> {
    let mut session = app.session.lock().await;
    let connection = session.connection.as_ref().ok_or_else(disconnected)?;
    let routes = catalog_routes(
        &connection.models,
        connection.key.group.as_deref(),
        &group,
        &verified_models(&connection.checks),
    );
    if !routes
        .iter()
        .any(|route| route.model.id == model && route.group == group)
    {
        return Err(Failure::new("model_unavailable", 404));
    }
    let active = session.codex.as_mut().ok_or_else(disconnected)?;
    active.profile.set_default(&routes, &model)?;
    active.bridge.set_models(routes);
    active.preferred_group = group;
    active.picker_synced = true;
    Ok(())
}

#[tauri::command]
async fn codex_enabled(app: State<'_, App>) -> Result<bool, Failure> {
    let session = app.session.lock().await;
    if session.codex.is_none() {
        CodexProfile::recover(&app.root)?;
    }
    Ok(session.codex.is_some())
}

#[tauri::command]
fn session_usage(app: State<'_, App>) -> Vec<usage::Row> {
    app.usage.rows()
}

#[tauri::command]
async fn claude_appearance(app: State<'_, App>) -> Result<claude_profile::Appearance, Failure> {
    let _session = app.session.lock().await;
    claude_profile::appearance(&app.home, &app.config)
}

#[tauri::command]
async fn set_claude_appearance(
    app: State<'_, App>,
    new_look: Option<bool>,
) -> Result<claude_profile::Appearance, Failure> {
    let _session = app.session.lock().await;
    claude_profile::set_appearance(&app.home, &app.config, new_look)
}

#[tauri::command]
fn diagnostics(app: State<'_, App>) -> Vec<Diagnostic> {
    app.journal.read()
}

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(|app| {
            let home = app.path().home_dir()?;
            let root = app.path().app_data_dir()?;
            #[cfg(target_os = "macos")]
            let config = home.join("Library/Application Support");
            #[cfg(not(target_os = "macos"))]
            let config = app.path().config_dir()?;
            ide::clear_profile_token(&root);
            app.manage(App {
                army: Army::new()?,
                session: Mutex::new(Session::default()),
                catalog_sync: Mutex::new(()),
                journal: Journal::default(),
                usage: usage::Usage::default(),
                home,
                config,
                root,
            });
            app.manage(updater::Updates::default());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            initialize,
            connect,
            disconnect,
            check_models,
            sync_catalog,
            claude_enabled,
            set_claude_enabled,
            launch_claude,
            codex_enabled,
            set_codex_enabled,
            set_codex_default,
            claude_appearance,
            set_claude_appearance,
            session_usage,
            diagnostics,
            updater::check_update,
            updater::apply_update,
            updater::open_releases
        ])
        .build(tauri::generate_context!())
        .expect("API Army desktop setup")
        .run(|handle, event| {
            if let tauri::RunEvent::Exit = event {
                let app = handle.state::<App>();
                if let Ok(mut session) = app.session.try_lock() {
                    let _ = app.stop_integrations(&mut session);
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_providers_are_candidates_and_only_current_successes_are_routable() {
        let models: Vec<Model> = serde_json::from_value(serde_json::json!([
            {"id":"google/gemini", "owned_by":"google", "output_modalities":["text"], "groups":["one"]},
            {"id":"new-source/agent", "owned_by":"new-source", "output_modalities":["text"], "groups":["one","one"]},
            {"id":"new-source/image", "owned_by":"new-source", "output_modalities":["image"], "groups":["one"]}
        ])).unwrap();
        let pairs = candidates(&models, None);
        assert_eq!(pairs.len(), 2);
        let now = chrono::Utc::now().timestamp();
        let gemini = ModelCheck::failed(None, now, &Failure::new("tools_unsupported", 400));
        let previous = ModelCheck::passed(now);
        let agent = ModelCheck::failed(Some(previous), now, &Failure::new("pool_exhausted", 429));
        assert_eq!(agent.verified_at, previous.verified_at);
        assert!(agent.next_check > now);
        assert!(!agent.is_current(now + COMPATIBILITY_MAX_AGE));
        let checks = catalog_checks(
            Checks::from([(
                "one".into(),
                BTreeMap::from([
                    ("google/gemini".into(), gemini),
                    ("new-source/agent".into(), agent),
                    ("gone/model".into(), previous),
                ]),
            )]),
            &pairs,
        );
        assert_eq!(verified_models(&checks)["one"], vec!["new-source/agent"]);
        assert_eq!(checks["one"].len(), 2);
    }

    #[test]
    fn a_model_pool_limit_does_not_stop_checks_for_other_models() {
        assert!(!key_blocks_model_checks(&Failure::new(
            "pool_exhausted",
            429
        )));
        assert!(key_blocks_model_checks(&Failure::new("rate_limited", 429)));
        assert!(key_blocks_model_checks(&Failure::new(
            "invalid_api_key",
            401
        )));
        assert!(key_blocks_model_checks(&Failure::new(
            "quota_exhausted",
            402
        )));
    }

    #[test]
    fn catalog_routes_offer_only_verified_pairs_and_respect_key_scope() {
        let catalog: Vec<Model> = serde_json::from_value(serde_json::json!([
            {"id":"anthropic/claude", "owned_by":"anthropic", "output_modalities":["text"], "groups":["group-3"]},
            {"id":"openai/gpt", "owned_by":"openai", "output_modalities":["text"], "groups":["group-2","group-1"]},
            {"id":"openai/unchecked", "owned_by":"openai", "output_modalities":["text"], "groups":["group-1"]},
            {"id":"openai/image", "owned_by":"openai", "output_modalities":["image"], "groups":["group-1"]}
        ])).unwrap();
        let verified = Verified::from([
            ("group-3".into(), vec!["anthropic/claude".into()]),
            ("group-2".into(), vec!["openai/gpt".into()]),
            ("group-1".into(), vec!["openai/image".into()]),
        ]);

        let routes = catalog_routes(&catalog, None, "group-1", &verified);
        assert_eq!(routes.len(), 2);
        assert_eq!(routes[0].model.id, "anthropic/claude");
        assert_eq!(routes[1].model.id, "openai/gpt");
        assert_eq!(routes[1].group, "group-2");
        assert!(catalog_routes(&catalog, Some("group-1"), "group-1", &verified).is_empty());
    }
}
