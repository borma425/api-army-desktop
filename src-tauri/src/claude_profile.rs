use std::{
    fs::{self, File, OpenOptions},
    io,
    path::{Path, PathBuf},
};

use jsonc_parser::{
    cst::{CstInputValue, CstObject, CstRootNode},
    parse_to_serde_value,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    army::Failure,
    bridge::{Bridge, ModelRoute},
    ide,
};

const EDITOR_ENV: &str = "claudeCode.environmentVariables";

#[derive(Deserialize, Serialize)]
struct Edit {
    parent: Option<String>,
    name: String,
    before: Option<Value>,
    after: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    previous_after: Option<Value>,
}

#[derive(Deserialize, Serialize)]
struct FileEdit {
    path: PathBuf,
    before: Option<String>,
    after: String,
    entries: Vec<Edit>,
}

pub struct ClaudeProfile {
    recovery: PathBuf,
    _lock: File,
}

impl ClaudeProfile {
    pub fn recover(root: &Path) -> Result<(), Failure> {
        let recovery = root.join("claude-profile-recovery.json");
        if recovery.exists() {
            let _lock = lock(root)?;
            restore(&recovery).map_err(|_| restore_error())?;
        }
        Ok(())
    }

    pub fn activate(
        root: &Path,
        home: &Path,
        config: &Path,
        bridge: &Bridge,
        selected: &str,
    ) -> Result<Self, Failure> {
        let lock = lock(root)?;
        let recovery = root.join("claude-profile-recovery.json");
        restore(&recovery).map_err(|_| restore_error())?;
        let files = prepare(home, config, bridge, selected).map_err(|_| write_error())?;
        ide::write_json(
            &recovery,
            &serde_json::to_value(&files).map_err(|_| write_error())?,
        )
        .map_err(|_| write_error())?;
        let profile = Self {
            recovery,
            _lock: lock,
        };
        for file in files {
            if read(&file.path).map_err(|_| write_error())? != file.before {
                return Err(Failure::new("claude_settings_changed", 409));
            }
            ide::write_file(&file.path, &file.after).map_err(|_| write_error())?;
        }
        Ok(profile)
    }

    pub fn update_models(&self, routes: &[ModelRoute]) -> Result<(), Failure> {
        self.write_models(routes).map_err(|_| write_error())
    }

    fn write_models(&self, routes: &[ModelRoute]) -> io::Result<()> {
        let journal = read(&self.recovery)?.ok_or_else(invalid_settings)?;
        let mut files: Vec<FileEdit> = serde_json::from_str(&journal)?;
        let file = files.first_mut().ok_or_else(invalid_settings)?;
        let current = read(&file.path)?.ok_or_else(invalid_settings)?;
        let settings = parse(&current)?;
        let selected = settings["model"]
            .as_str()
            .filter(|model| routes.iter().any(|route| route.model.id == *model))
            .or_else(|| routes.first().map(|route| route.model.id.as_str()));
        let mut requested = Vec::from(picker_settings(routes));
        if let Some(selected) = selected {
            requested.extend(default_settings(selected));
        }
        let updated = prepare_file(&file.path, requested)?;
        if updated.entries.is_empty() {
            return Ok(());
        }
        if updated.before.as_deref() != Some(&current) {
            return Err(io::Error::other("Claude Code settings changed"));
        }
        for edit in updated.entries {
            if let Some(owned) = file
                .entries
                .iter_mut()
                .find(|owned| owned.parent == edit.parent && owned.name == edit.name)
            {
                let current = owned.parent.as_ref().map_or_else(
                    || settings.get(&owned.name),
                    |parent| {
                        settings
                            .get(parent)
                            .and_then(|value| value.get(&owned.name))
                    },
                );
                if current == Some(&owned.after) {
                    owned.previous_after = Some(owned.after.clone());
                }
                owned.after = edit.after;
            } else {
                file.entries.push(edit);
            }
        }
        file.after = if file.after == current {
            updated.after.clone()
        } else {
            String::new()
        };
        ide::write_json(&self.recovery, &serde_json::to_value(&files)?)?;
        if read(&updated.path)?.as_deref() != Some(&current) {
            return Err(io::Error::other("Claude Code settings changed"));
        }
        ide::write_file(&updated.path, &updated.after)
    }

    pub fn deactivate(&self) -> Result<(), Failure> {
        restore(&self.recovery).map_err(|_| restore_error())
    }
}

impl Drop for ClaudeProfile {
    fn drop(&mut self) {
        let _ = self.deactivate();
    }
}

fn write_error() -> Failure {
    Failure::new("claude_settings_write_failed", 500)
}

fn restore_error() -> Failure {
    Failure::new("claude_settings_restore_failed", 500)
}

fn lock(root: &Path) -> Result<File, Failure> {
    fs::create_dir_all(root).map_err(|_| write_error())?;
    let file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join("claude-profile.lock"))
        .map_err(|_| write_error())?;
    file.try_lock()
        .map_err(|_| Failure::new("claude_settings_in_use", 409))?;
    Ok(file)
}

fn read(path: &Path) -> io::Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn prepare(
    home: &Path,
    config: &Path,
    bridge: &Bridge,
    selected: &str,
) -> io::Result<Vec<FileEdit>> {
    let mut env = vec![
        ("ANTHROPIC_BASE_URL", bridge.url.as_str()),
        ("ANTHROPIC_AUTH_TOKEN", bridge.token.as_str()),
        ("CLAUDE_CODE_USE_BEDROCK", "0"),
        ("CLAUDE_CODE_USE_VERTEX", "0"),
        ("CLAUDE_CODE_USE_FOUNDRY", "0"),
        ("CLAUDE_CODE_USE_MANTLE", "0"),
        ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1"),
        ("CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS", "1"),
        ("CLAUDE_CODE_ATTRIBUTION_HEADER", "0"),
        ("CLAUDE_CODE_ENABLE_GATEWAY_MODEL_DISCOVERY", "1"),
        ("ENABLE_TOOL_SEARCH", "false"),
    ];
    env.sort_unstable_by_key(|(name, _)| *name);
    let mut requested: Vec<_> = env
        .iter()
        .map(|(name, value)| (Some("env"), *name, json!(value)))
        .collect();
    requested.push((Some("env"), "ANTHROPIC_MODEL", json!("")));
    requested.extend(default_settings(selected));
    requested.extend(picker_settings(&bridge.models()));
    let claude = home.join(".claude/settings.json");
    let mut files = vec![prepare_file(&claude, requested)?];
    for (extension_home, name) in [
        (".antigravity-ide", "Antigravity IDE"),
        (".antigravity", "Antigravity"),
        (".vscode", "Code"),
        (".vscode-insiders", "Code - Insiders"),
        (".vscode-oss", "Code - OSS"),
        (".cursor", "Cursor"),
        (".windsurf", "Windsurf"),
        (".vscode", "VSCodium"),
    ] {
        let editor = config.join(name);
        let path = editor.join("User/settings.json");
        if !editor.is_dir() && !home.join(extension_home).join("extensions").is_dir() {
            continue;
        }
        // VS Code and VSCodium can share an extension directory. Only edit an
        // existing VSCodium profile in that case.
        if name == "VSCodium" && !editor.is_dir() {
            continue;
        }
        let source = read(&path)?;
        let current = parse(source.as_deref().unwrap_or("{}"))?;
        let current_env = array(&current, EDITOR_ENV)?;
        let mut variables: Vec<_> = current_env
            .iter()
            .filter(|item| !env.iter().any(|(name, _)| item["name"] == *name))
            .cloned()
            .collect();
        variables.extend(
            env.iter()
                .map(|(name, value)| json!({"name":name, "value":value})),
        );
        files.push(prepare_file(
            &path,
            vec![
                (None, EDITOR_ENV, json!(variables)),
                (None, "claudeCode.disableLoginPrompt", json!(true)),
            ],
        )?);
    }
    Ok(files)
}

const NEW_LOOK: &str = "claudeCode.newLook";

fn appearance_path(home: &Path, config: &Path) -> PathBuf {
    let name = if config.join("Antigravity IDE").is_dir()
        || home.join(".antigravity-ide/extensions").is_dir()
    {
        "Antigravity IDE"
    } else {
        "Antigravity"
    };
    config.join(name).join("User/settings.json")
}

pub fn appearance(home: &Path, config: &Path) -> Result<Option<bool>, Failure> {
    let path = appearance_path(home, config);
    let source = read(&path).map_err(|_| write_error())?;
    let settings = parse(source.as_deref().unwrap_or("{}")).map_err(|_| write_error())?;
    Ok(settings[NEW_LOOK].as_bool())
}

pub fn set_appearance(home: &Path, config: &Path, enabled: Option<bool>) -> Result<(), Failure> {
    let path = appearance_path(home, config);
    let before = read(&path).map_err(|_| write_error())?;
    if before.is_none() && enabled.is_none() {
        return Ok(());
    }
    let document = document(before.as_deref().unwrap_or("{}")).map_err(|_| write_error())?;
    let root = document.object_value_or_create().ok_or_else(write_error)?;
    let value = enabled.map(Value::Bool);
    set(&root, NEW_LOOK, value.as_ref());
    if read(&path).map_err(|_| write_error())? != before {
        return Err(Failure::new("claude_settings_changed", 409));
    }
    ide::write_file(&path, &document.to_string()).map_err(|_| write_error())
}

fn default_settings(selected: &str) -> [(Option<&'static str>, &'static str, Value); 6] {
    [
        (None, "model", json!(selected)),
        (Some("env"), "ANTHROPIC_DEFAULT_OPUS_MODEL", json!(selected)),
        (
            Some("env"),
            "ANTHROPIC_DEFAULT_SONNET_MODEL",
            json!(selected),
        ),
        (
            Some("env"),
            "ANTHROPIC_DEFAULT_HAIKU_MODEL",
            json!(selected),
        ),
        (
            Some("env"),
            "ANTHROPIC_DEFAULT_FABLE_MODEL",
            json!(selected),
        ),
        (Some("env"), "ANTHROPIC_SMALL_FAST_MODEL", json!(selected)),
    ]
}

fn picker_settings(routes: &[ModelRoute]) -> [(Option<&'static str>, &'static str, Value); 2] {
    let menu: Vec<_> = routes
        .iter()
        .map(|route| {
            json!({
                "model":route.model.id, "label":route.model.id,
                "description":format!("API Army · {}", route.group)
            })
        })
        .collect();
    let models: Vec<_> = routes.iter().map(|route| &route.model.id).collect();
    [
        (None, "availableModels", json!(models)),
        (
            None,
            "modelPicker",
            json!({"replaceBuiltInOptions":true, "options":menu}),
        ),
    ]
}

fn array<'a>(settings: &'a Value, key: &str) -> io::Result<&'a [Value]> {
    match settings.get(key) {
        None => Ok(&[]),
        Some(Value::Array(entries)) => Ok(entries),
        _ => Err(io::Error::other("expected an array in editor settings")),
    }
}

fn prepare_file(path: &Path, requested: Vec<(Option<&str>, &str, Value)>) -> io::Result<FileEdit> {
    let path = if path.exists() {
        path.canonicalize()?
    } else {
        path.to_owned()
    };
    let before = read(&path)?;
    let source = before.as_deref().unwrap_or("{}");
    let parsed = parse(source)?;
    let document = document(source)?;
    let root = document
        .object_value_or_create()
        .ok_or_else(invalid_settings)?;
    let mut entries = Vec::new();
    for (parent, name, after) in requested {
        let original = match parent {
            Some(parent) => match parsed.get(parent) {
                Some(Value::Object(fields)) => fields.get(name),
                None => None,
                _ => return Err(invalid_settings()),
            },
            None => parsed.get(name),
        };
        if original == Some(&after) {
            continue;
        }
        let object = match parent {
            Some(parent) => root
                .object_value_or_create(parent)
                .ok_or_else(invalid_settings)?,
            None => root.clone(),
        };
        set(&object, name, Some(&after));
        entries.push(Edit {
            parent: parent.map(str::to_owned),
            name: name.into(),
            before: original.cloned(),
            after,
            previous_after: None,
        });
    }
    Ok(FileEdit {
        path,
        before,
        after: document.to_string(),
        entries,
    })
}

fn invalid_settings() -> io::Error {
    io::Error::other("cannot read Claude Code settings")
}

fn parse(text: &str) -> io::Result<Value> {
    let settings = parse_to_serde_value::<Option<Value>>(text, &Default::default())
        .map_err(|_| invalid_settings())?
        .unwrap_or_else(|| json!({}));
    if !settings.is_object() {
        return Err(invalid_settings());
    }
    Ok(settings)
}

fn document(text: &str) -> io::Result<CstRootNode> {
    CstRootNode::parse(text, &Default::default()).map_err(|_| invalid_settings())
}

fn set(object: &CstObject, name: &str, value: Option<&Value>) {
    match (object.get(name), value) {
        (Some(field), Some(value)) => field.set_value(input(value)),
        (Some(field), None) => field.remove(),
        (None, Some(value)) => {
            object.append(name, input(value));
        }
        (None, None) => {}
    }
}

fn input(value: &Value) -> CstInputValue {
    match value {
        Value::Null => CstInputValue::Null,
        Value::Bool(value) => (*value).into(),
        Value::String(value) => value.clone().into(),
        Value::Number(value) => CstInputValue::Number(value.to_string()),
        Value::Array(values) => CstInputValue::Array(values.iter().map(input).collect()),
        Value::Object(fields) => CstInputValue::Object(
            fields
                .iter()
                .map(|(name, value)| (name.clone(), input(value)))
                .collect(),
        ),
    }
}

fn restore(recovery: &Path) -> io::Result<()> {
    let Some(journal) = read(recovery)? else {
        return Ok(());
    };
    let files: Vec<FileEdit> = serde_json::from_str(&journal)?;
    for file in files {
        let current = read(&file.path)?;
        if current == file.before || current.is_none() {
            continue;
        }
        let current = current.unwrap_or_default();
        if current == file.after {
            if let Some(before) = file.before {
                ide::write_file(&file.path, &before)?;
            } else {
                fs::remove_file(&file.path)?;
            }
        } else {
            restore_edits(&file, &current)?;
        }
    }
    fs::remove_file(recovery)
}

fn restore_edits(file: &FileEdit, source: &str) -> io::Result<()> {
    let settings = parse(source)?;
    let document = document(source)?;
    let root = document.object_value().ok_or_else(invalid_settings)?;
    for entry in &file.entries {
        let (current, object) = match &entry.parent {
            Some(parent) => (
                settings
                    .get(parent)
                    .and_then(|value| value.get(&entry.name)),
                root.object_value(parent),
            ),
            None => (settings.get(&entry.name), Some(root.clone())),
        };
        if let Some(object) = object {
            let selected_from_menu = entry.parent.is_none()
                && entry.name == "model"
                && file
                    .entries
                    .iter()
                    .find(|field| field.name == "availableModels")
                    .and_then(|field| field.after.as_array())
                    .is_some_and(|models| current.is_some_and(|value| models.contains(value)));
            if current == Some(&entry.after)
                || entry
                    .previous_after
                    .as_ref()
                    .is_some_and(|previous| current == Some(previous))
                || selected_from_menu
            {
                set(&object, &entry.name, entry.before.as_ref());
            } else if entry.name == EDITOR_ENV
                && let Some(current) = current.and_then(Value::as_array)
            {
                let restored = restore_editor_env(entry, current);
                set(&object, EDITOR_ENV, Some(&json!(restored)));
            }
        }
    }
    let previous = parse(file.before.as_deref().unwrap_or("{}"))?;
    if previous.get("env").is_none()
        && root
            .object_value("env")
            .is_some_and(|env| env.properties().is_empty())
        && let Some(property) = root.get("env")
    {
        property.remove();
    }
    let restored = document.to_string();
    if restored != source {
        ide::write_file(&file.path, &restored)?;
    }
    Ok(())
}

fn restore_editor_env(entry: &Edit, current: &[Value]) -> Vec<Value> {
    let previous = entry
        .before
        .as_ref()
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let installed = entry
        .after
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let mut output = current.to_vec();
    for added in installed.iter().filter(|value| !previous.contains(value)) {
        if let Some(index) = output.iter().position(|value| value == added) {
            output.splice(
                index..=index,
                previous
                    .iter()
                    .filter(|value| value["name"] == added["name"])
                    .cloned(),
            );
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[tokio::test]
    async fn updates_picker_without_replacing_the_gateway_or_original_user_settings() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let settings = home.join(".claude/settings.json");
        let original = "{\n  // User's preference\n  \"model\": \"sonnet\"\n}\n";
        ide::write_file(&settings, original).unwrap();
        let route = |id: &str| ModelRoute {
            model: serde_json::from_value(json!({
                "id":id, "owned_by":id.split('/').next().unwrap(),
                "output_modalities":["text"], "groups":["one"]
            }))
            .unwrap(),
            group: "one".into(),
        };
        let bridge = Bridge::start(
            crate::army::Army::for_test("http://127.0.0.1:1/api/v1/".parse().unwrap()),
            Arc::new(zeroize::Zeroizing::new("test".into())),
            crate::bridge::Journal::default(),
            vec![route("old/model")],
            crate::bridge::Client::Claude,
            crate::usage::Usage::default(),
        )
        .await
        .unwrap();
        let profile = ClaudeProfile::activate(home, home, home, &bridge, "old/model").unwrap();
        let mut current = parse(&fs::read_to_string(&settings).unwrap()).unwrap();
        current["theme"] = json!("dark");
        ide::write_json(&settings, &current).unwrap();
        profile
            .update_models(&[route("google/gemini"), route("new-source/model")])
            .unwrap();
        let updated = parse(&fs::read_to_string(&settings).unwrap()).unwrap();
        assert_eq!(updated["model"], "google/gemini");
        assert_eq!(
            updated["availableModels"],
            json!(["google/gemini", "new-source/model"])
        );
        assert_eq!(updated["env"]["ANTHROPIC_BASE_URL"], bridge.url);
        assert_eq!(updated["theme"], "dark");
        profile.deactivate().unwrap();
        assert_eq!(
            parse(&fs::read_to_string(&settings).unwrap()).unwrap(),
            json!({"model":"sonnet","theme":"dark"})
        );
    }

    #[test]
    fn restores_owned_settings_and_keeps_comments_and_concurrent_user_edits() {
        let tmp = tempfile::tempdir().unwrap();
        let settings = tmp.path().join("settings.json");
        let journal = tmp.path().join("recovery.json");
        let original = "{\n  // User's preference\n  \"model\": \"sonnet\",\n  \"env\": {\"USER_FLAG\": \"yes\"},\n}\n";
        fs::write(&settings, original).unwrap();
        let edit = prepare_file(
            &settings,
            vec![
                (None, "model", json!("openai/test")),
                (
                    Some("env"),
                    "ANTHROPIC_BASE_URL",
                    json!("http://127.0.0.1:42"),
                ),
            ],
        )
        .unwrap();
        ide::write_json(&journal, &json!([&edit])).unwrap();
        fs::write(&settings, edit.after.replace("yes", "edited")).unwrap();
        restore(&journal).unwrap();
        let text = fs::read_to_string(&settings).unwrap();
        assert!(text.contains("// User's preference"));
        assert_eq!(
            parse(&text).unwrap(),
            json!({"model":"sonnet", "env":{"USER_FLAG":"edited"}})
        );
    }
}
