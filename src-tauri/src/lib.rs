mod army;
mod bridge;
mod claude;
mod claude_profile;
mod ide;
mod protocol;
mod updater;

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use army::{Army, Failure, KeyStatus, Model, ProbePace, valid_key, verify_model};
use bridge::{Bridge, Diagnostic, Journal, ModelRoute, Secret};
use claude_profile::ClaudeProfile;
use futures_util::{StreamExt, stream};
use ide::{IdeStatus, StandardLaunch};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tauri::{Manager, State, ipc::Channel};
use tokio::sync::Mutex;
use zeroize::Zeroizing;

const CREDENTIAL_SERVICE: &str = "com.borminto.api-army";
const CREDENTIAL_ACCOUNT: &str = "army-key";

type Verified = BTreeMap<String, Vec<String>>;

#[derive(Default, Deserialize, Serialize)]
struct RememberedModels {
    fingerprint: String,
    #[serde(default)]
    checked_at: i64,
    verified: Verified,
}

struct Connection {
    secret: Secret,
    key: KeyStatus,
    models: Vec<Model>,
    verified: Verified,
    checked_at: i64,
    remembered: bool,
    storage_warning: bool,
}

impl Connection {
    fn view(&self) -> View {
        View {
            key: self.key.clone(),
            models: self.models.clone(),
            verified: self.verified.clone(),
            checked_at: self.checked_at,
            remembered: self.remembered,
            storage_warning: self.storage_warning,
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
}

#[derive(Default)]
struct Session {
    connection: Option<Connection>,
    claude: Option<ActiveClaude>,
    stored_key: bool,
}

struct ActiveClaude {
    profile: ClaudeProfile,
    _bridge: Bridge,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Harness {
    Antigravity,
    Claude,
}

struct App {
    army: Army,
    journal: Journal,
    session: Mutex<Session>,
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
            active.profile.deactivate()?;
            session.claude.take();
        } else {
            ClaudeProfile::recover(&self.root)?;
        }
        Ok(())
    }
}

fn fingerprint(secret: &str) -> String {
    format!("{:x}", Sha256::digest(secret.as_bytes()))
}

const COMPATIBILITY_MAX_AGE: i64 = 24 * 60 * 60;

fn get_saved_models(path: &Path, secret: &str) -> RememberedModels {
    fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<RememberedModels>(&bytes).ok())
        .filter(|saved| {
            let age = chrono::Utc::now()
                .timestamp()
                .saturating_sub(saved.checked_at);
            saved.fingerprint == fingerprint(secret) && (0..COMPATIBILITY_MAX_AGE).contains(&age)
        })
        .unwrap_or_default()
}

fn save_models(app: &App, connection: &Connection) {
    if connection.remembered {
        let saved = RememberedModels {
            fingerprint: fingerprint(&connection.secret),
            checked_at: connection.checked_at,
            verified: connection.verified.clone(),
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
    Ok(Connection {
        verified: saved.verified,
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
    app.stop_claude(&mut session)?;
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
    let view = connection.view();
    session.connection = Some(connection);
    Ok(view)
}

#[tauri::command]
async fn refresh(app: State<'_, App>) -> Result<View, Failure> {
    let mut session = app.session.lock().await;
    let connection = session.connection.as_mut().ok_or_else(disconnected)?;
    let (key, models) = tokio::try_join!(
        app.army.key(&connection.secret),
        app.army.models(&connection.secret)
    )?;
    let routes_changed =
        connection.models != models || !key.is_enabled || key.group != connection.key.group;
    if routes_changed && session.claude.is_some() {
        app.stop_claude(&mut session)?;
    }
    let connection = session.connection.as_mut().ok_or_else(disconnected)?;
    if routes_changed {
        connection.verified.clear();
        connection.checked_at = 0;
        save_models(&app, connection);
    }
    connection.key = key;
    connection.models = models;
    Ok(connection.view())
}

#[tauri::command]
async fn disconnect(app: State<'_, App>) -> Result<(), Failure> {
    let mut session = app.session.lock().await;
    app.stop_claude(&mut session)?;
    session.connection.take();
    app.journal.clear();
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

#[tauri::command]
async fn check_models(
    app: State<'_, App>,
    progress: Channel<CheckProgress>,
) -> Result<View, Failure> {
    let mut session = app.session.lock().await;
    if session.claude.is_some() {
        return Err(Failure::new("stop_claude_to_check", 409));
    }
    let connection = session.connection.as_mut().ok_or_else(disconnected)?;
    if !connection.key.is_enabled {
        return Err(Failure::new("key_disabled", 403));
    }
    let candidates: Vec<_> = connection
        .models
        .iter()
        .filter(|model| model.is_text())
        .flat_map(|model| {
            model
                .groups
                .iter()
                .filter(|group| {
                    connection
                        .key
                        .group
                        .as_deref()
                        .is_none_or(|scope| scope == group.as_str())
                })
                .map(|group| (group.clone(), model.id.clone()))
        })
        .collect();
    let concurrency = connection
        .key
        .limits
        .concurrent_requests
        .unwrap_or(3)
        .clamp(1, 3) as usize;
    let rpm = connection.key.limits.requests_per_minute;
    let secret = connection.secret.clone();

    let total = candidates.len();
    let _ = progress.send(CheckProgress { tested: 0, total });
    let pace = Arc::new(ProbePace::new(rpm));
    let requests = stream::iter(candidates)
        .map(|(group, model)| {
            let army = app.army.clone();
            let secret = secret.clone();
            let pace = pace.clone();
            async move {
                let result = verify_model(&army, &secret, &group, &model, &pace).await;
                (group, model, result)
            }
        })
        .buffer_unordered(concurrency);
    futures_util::pin_mut!(requests);
    let mut verified = Verified::new();
    let mut tested = 0;
    let mut interrupted = None;
    while let Some((group, model, result)) = requests.next().await {
        match result {
            Ok(id) => {
                app.journal.record(&model, "verified", id);
                verified.entry(group).or_default().push(model);
            }
            Err(error) => {
                app.journal
                    .record(&model, &error.code, error.request_id.clone());
                if key_blocks_model_checks(&error) {
                    interrupted = Some(error);
                    break;
                }
            }
        }
        tested += 1;
        let _ = progress.send(CheckProgress { tested, total });
    }

    if verified.is_empty()
        && let Some(error) = interrupted
    {
        return Err(error);
    }
    connection.verified = verified;
    connection.checked_at = chrono::Utc::now().timestamp();
    save_models(&app, connection);
    Ok(connection.view())
}

fn disconnected() -> Failure {
    Failure::new("not_connected", 401)
}

fn key_blocks_model_checks(error: &Failure) -> bool {
    matches!(
        error.code.as_str(),
        "invalid_api_key"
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
async fn inspect_ide(app: State<'_, App>) -> Result<IdeStatus, Failure> {
    let home = app.home.clone();
    tauri::async_runtime::spawn_blocking(move || ide::inspect(&home))
        .await
        .map_err(|_| Failure::new("ide_inspection_failed", 500))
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
    if !(0..COMPATIBILITY_MAX_AGE).contains(
        &chrono::Utc::now()
            .timestamp()
            .saturating_sub(connection.checked_at),
    ) {
        return Err(Failure::new("check_models_again", 409));
    }
    let routes = catalog_routes(
        &connection.models,
        connection.key.group.as_deref(),
        group.as_deref().unwrap_or_default(),
        &connection.verified,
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
    )
    .await?;
    let profile = ClaudeProfile::activate(&app.root, &app.home, &app.config, &bridge, &selected)?;
    session.claude = Some(ActiveClaude {
        profile,
        _bridge: bridge,
    });
    app.journal.record(&selected, "session_started", None);
    Ok(true)
}

#[tauri::command]
async fn claude_enabled(app: State<'_, App>) -> Result<bool, Failure> {
    let session = app.session.lock().await;
    if session.claude.is_none() {
        ClaudeProfile::recover(&app.root)?;
    }
    Ok(session.claude.is_some())
}

#[tauri::command]
async fn open_client(
    app: State<'_, App>,
    harness: Harness,
    executable: Option<PathBuf>,
    workspace: Option<PathBuf>,
) -> Result<(), Failure> {
    let home = app.home.clone();
    tauri::async_runtime::spawn_blocking(move || {
        ide::validate_workspace(workspace.as_deref())?;
        let options = StandardLaunch {
            home: &home,
            executable,
            workspace,
        };
        match harness {
            Harness::Antigravity => ide::open_standard(options),
            Harness::Claude => claude::open_standard(options),
        }
    })
    .await
    .map_err(|_| Failure::new("ide_launch_failed", 500))?
}

#[tauri::command]
fn diagnostics(app: State<'_, App>) -> Vec<Diagnostic> {
    app.journal.read()
}

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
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
                journal: Journal::default(),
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
            refresh,
            disconnect,
            check_models,
            inspect_ide,
            claude_enabled,
            set_claude_enabled,
            open_client,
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
                    let _ = app.stop_claude(&mut session);
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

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
