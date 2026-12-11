mod army;
mod bridge;
mod claude;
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

use army::{Army, Failure, KeyStatus, Model, valid_key, verify_model};
use bridge::{Bridge, Diagnostic, Journal, ModelRoute, Secret};
use ide::{IdeStatus, Launch, StandardLaunch};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tauri::{Manager, State};
use tokio::sync::Mutex;
use zeroize::Zeroizing;

const CREDENTIAL_SERVICE: &str = "com.borminto.api-army";
const CREDENTIAL_ACCOUNT: &str = "army-key";

type Verified = BTreeMap<String, Vec<String>>;

#[derive(Default, Deserialize, Serialize)]
struct RememberedModels {
    fingerprint: String,
    verified: Verified,
}

struct Connection {
    secret: Secret,
    key: KeyStatus,
    models: Vec<Model>,
    verified: Verified,
    remembered: bool,
    storage_warning: bool,
}

impl Connection {
    fn view(&self) -> View {
        View {
            key: self.key.clone(),
            models: self.models.clone(),
            verified: self.verified.clone(),
            remembered: self.remembered,
            storage_warning: self.storage_warning,
        }
    }

    fn accepts_group(&self, group: &str) -> bool {
        self.key
            .group
            .as_deref()
            .is_none_or(|current| current == group)
            && self
                .models
                .iter()
                .any(|model| model.groups.iter().any(|entry| entry == group))
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct View {
    key: KeyStatus,
    models: Vec<Model>,
    verified: Verified,
    remembered: bool,
    storage_warning: bool,
}

#[derive(Default)]
struct Session {
    connection: Option<Connection>,
    bridge: Option<Bridge>,
    stored_key: bool,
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
    root: PathBuf,
}

impl App {
    fn models_file(&self) -> PathBuf {
        self.root.join("verified-models.json")
    }

    fn stop_bridge(&self, session: &mut Session) {
        if session.bridge.take().is_some() {
            ide::clear_profile_token(&self.root);
        }
    }
}

fn fingerprint(secret: &str) -> String {
    format!("{:x}", Sha256::digest(secret.as_bytes()))
}

fn get_saved_models(path: &Path, secret: &str) -> Verified {
    fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<RememberedModels>(&bytes).ok())
        .filter(|saved| saved.fingerprint == fingerprint(secret))
        .map(|saved| saved.verified)
        .unwrap_or_default()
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
    Ok(Connection {
        verified: get_saved_models(&app.models_file(), &secret),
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
    app.stop_bridge(&mut session);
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
    connection.key = key;
    connection.models = models;
    Ok(connection.view())
}

#[tauri::command]
async fn disconnect(app: State<'_, App>) -> Result<(), Failure> {
    let mut session = app.session.lock().await;
    app.stop_bridge(&mut session);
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

#[tauri::command]
async fn test_model(app: State<'_, App>, group: String, model: String) -> Result<View, Failure> {
    let mut session = app.session.lock().await;
    let connection = session.connection.as_mut().ok_or_else(disconnected)?;
    validate_selection(connection, &group, &model)?;

    match verify_model(&app.army, &connection.secret, &group, &model).await {
        Ok(id) => {
            app.journal.record(&model, "verified", id);
            let verified = connection.verified.entry(group).or_default();
            if !verified.contains(&model) {
                verified.push(model);
            }
            if connection.remembered {
                let saved = RememberedModels {
                    fingerprint: fingerprint(&connection.secret),
                    verified: connection.verified.clone(),
                };
                if let Ok(value) = serde_json::to_value(saved) {
                    let _ = ide::write_json(&app.models_file(), &value);
                }
            }
            if let Ok(key) = app.army.key(&connection.secret).await {
                connection.key = key;
            }
            Ok(connection.view())
        }
        Err(error) => {
            app.journal
                .record(&model, &error.code, error.request_id.clone());
            Err(error)
        }
    }
}

fn disconnected() -> Failure {
    Failure::new("not_connected", 401)
}

fn validate_selection(connection: &Connection, group: &str, model: &str) -> Result<(), Failure> {
    if !connection.accepts_group(group) {
        return Err(Failure::new("group_unavailable", 404));
    }
    if !connection.models.iter().any(|entry| {
        entry.id == model && entry.is_text() && entry.groups.iter().any(|entry| entry == group)
    }) {
        return Err(Failure::new("model_unavailable", 404));
    }
    Ok(())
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
            let eligible = |group: &&String| key_group.is_none_or(|scope| scope == group.as_str());
            let group = model
                .groups
                .iter()
                .filter(eligible)
                .find(|group| group.as_str() == preferred_group)
                .or_else(|| model.groups.iter().filter(eligible).min())?;
            Some(ModelRoute {
                verified: verified
                    .get(group)
                    .is_some_and(|models| models.contains(&model.id)),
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
async fn open_ide(
    app: State<'_, App>,
    harness: Harness,
    group: String,
    model: String,
    executable: Option<PathBuf>,
    workspace: Option<PathBuf>,
) -> Result<(), Failure> {
    let mut session = app.session.lock().await;
    let connection = session.connection.as_ref().ok_or_else(disconnected)?;
    validate_selection(connection, &group, &model)?;
    let models = catalog_routes(
        &connection.models,
        connection.key.group.as_deref(),
        &group,
        &connection.verified,
    );
    let next = if session
        .bridge
        .as_ref()
        .is_some_and(|bridge| bridge.models == models)
    {
        None
    } else {
        Some(
            Bridge::start(
                app.army.clone(),
                connection.secret.clone(),
                app.journal.clone(),
                models.clone(),
            )
            .await?,
        )
    };
    let bridge = next
        .as_ref()
        .or(session.bridge.as_ref())
        .ok_or_else(|| Failure::new("local_connection_failed", 503))?;
    let url = bridge.url.clone();
    let token = bridge.token.clone();
    let home = app.home.clone();
    let root = app.root.clone();
    let selected = model.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let options = Launch {
            home: &home,
            root: &root,
            executable,
            workspace,
            url: &url,
            token: &token,
            selected: &selected,
            models: &models,
        };
        ide::validate_workspace(options.workspace.as_deref())?;
        match harness {
            Harness::Antigravity => ide::launch(options),
            Harness::Claude => claude::launch(options),
        }
    })
    .await
    .map_err(|_| Failure::new("ide_launch_failed", 500))??;

    if let Some(bridge) = next {
        session.bridge.replace(bridge);
    }
    app.journal.record(&model, "session_started", None);
    Ok(())
}

#[tauri::command]
async fn open_standard(
    app: State<'_, App>,
    harness: Harness,
    executable: Option<PathBuf>,
    workspace: Option<PathBuf>,
) -> Result<(), Failure> {
    {
        let mut session = app.session.lock().await;
        app.stop_bridge(&mut session);
    }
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
async fn stop_ide(app: State<'_, App>) -> Result<(), Failure> {
    let mut session = app.session.lock().await;
    app.stop_bridge(&mut session);
    Ok(())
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
            ide::clear_profile_token(&root);
            app.manage(App {
                army: Army::new()?,
                session: Mutex::new(Session::default()),
                journal: Journal::default(),
                home,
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
            test_model,
            inspect_ide,
            open_ide,
            open_standard,
            stop_ide,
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
                ide::clear_profile_token(&app.root);
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_routes_include_every_text_provider_and_respect_key_scope() {
        let catalog: Vec<Model> = serde_json::from_value(serde_json::json!([
            {"id":"anthropic/claude", "owned_by":"anthropic", "output_modalities":["text"], "groups":["group-3"]},
            {"id":"openai/gpt", "owned_by":"openai", "output_modalities":["text"], "groups":["group-2","group-1"]},
            {"id":"openai/image", "owned_by":"openai", "output_modalities":["image"], "groups":["group-1"]}
        ])).unwrap();
        let verified = Verified::from([("group-3".into(), vec!["anthropic/claude".into()])]);

        let routes = catalog_routes(&catalog, None, "group-3", &verified);
        assert_eq!(routes.len(), 2);
        assert_eq!(routes[0].model.id, "anthropic/claude");
        assert_eq!(routes[0].group, "group-3");
        assert!(routes[0].verified);
        assert_eq!(routes[1].model.id, "openai/gpt");
        assert_eq!(routes[1].group, "group-1");
        assert!(!routes[1].verified);

        let routes = catalog_routes(&catalog, None, "group-2", &verified);
        assert_eq!(routes[1].group, "group-2");

        let routes = catalog_routes(&catalog, Some("group-2"), "group-2", &verified);
        assert_eq!(routes.len(), 1);
        assert_eq!(routes[0].model.id, "openai/gpt");
        assert_eq!(routes[0].group, "group-2");
    }
}
