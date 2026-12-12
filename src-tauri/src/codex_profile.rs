use std::{
    fs::{self, File, OpenOptions},
    io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use toml_edit::{DocumentMut, Item, Table, value};

use crate::{
    army::Failure,
    bridge::{Bridge, ModelRoute},
    ide,
};

const PROVIDER: &str = "api_army";
const FIELDS: [&str; 5] = [
    "model_provider",
    "model",
    "model_catalog_json",
    "model_reasoning_effort",
    "web_search",
];

#[derive(Serialize, Deserialize)]
struct Recovery {
    config: PathBuf,
    catalog: PathBuf,
    original: Option<String>,
    installed: String,
    #[serde(default)]
    previous_install: Option<String>,
}

pub struct CodexProfile {
    recovery: PathBuf,
    catalog: PathBuf,
    _lock: File,
}

impl CodexProfile {
    pub fn activate(
        root: &Path,
        home: &Path,
        bridge: &Bridge,
        selected: &str,
    ) -> Result<Self, Failure> {
        Self::apply(root, home, bridge, selected).map_err(|_| settings_error())
    }

    fn apply(root: &Path, home: &Path, bridge: &Bridge, selected: &str) -> io::Result<Self> {
        let lock = lock(root)?;
        let recovery = root.join("codex-profile-recovery.json");
        restore(&recovery)?;
        let home = std::env::var_os("CODEX_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .unwrap_or_else(|| home.join(".codex"));
        let config = home.join("config.toml");
        let config = if config.exists() {
            config.canonicalize()?
        } else {
            config
        };
        let original = read(&config)?;
        let mut settings = parse(original.as_deref().unwrap_or_default())?;
        let catalog = root.join("codex-models.json");
        let mut provider = Table::new();
        provider.insert("name", value("API Army"));
        provider.insert("wire_api", value("responses"));
        provider.insert("base_url", value(format!("{}/v1", bridge.url)));
        provider.insert("requires_openai_auth", value(false));
        provider.insert("supports_websockets", value(false));
        provider.insert("experimental_bearer_token", value(bridge.token.as_str()));
        let mut capabilities = Table::new();
        capabilities.insert("remote_compaction", value("unsupported"));
        capabilities.insert("external_web_access", value(false));
        provider.insert("capabilities", Item::Table(capabilities));

        settings["model_provider"] = value(PROVIDER);
        settings["model"] = value(selected);
        if let Some(selected) = bridge
            .models()
            .iter()
            .find(|route| route.model.id == selected)
        {
            align_reasoning(&mut settings, selected);
        }
        settings["model_catalog_json"] = value(catalog.to_string_lossy().as_ref());
        settings["web_search"] = value("disabled");
        if !settings.contains_key("model_providers") {
            settings["model_providers"] = Item::Table(Table::new());
        }
        let providers = settings["model_providers"]
            .as_table_like_mut()
            .ok_or_else(invalid_toml)?;
        if providers.contains_key(PROVIDER) {
            return Err(invalid_toml());
        }
        providers.insert(PROVIDER, Item::Table(provider));
        let installed = settings.to_string();
        let data = Recovery {
            config,
            catalog: catalog.clone(),
            original,
            installed,
            previous_install: None,
        };
        ide::write_json(&recovery, &serde_json::to_value(&data)?)?;
        let profile = Self {
            recovery,
            catalog,
            _lock: lock,
        };
        if read(&data.config)? != data.original {
            return Err(invalid_toml());
        }
        write_models(&profile.catalog, &bridge.models(), Some(selected))?;
        ide::write_file(&data.config, &data.installed)?;
        Ok(profile)
    }

    pub fn update_models(&self, routes: &[ModelRoute]) -> Result<(), Failure> {
        self.write_models(routes, None)
            .map_err(|_| settings_error())
    }

    pub fn set_default(&self, routes: &[ModelRoute], model: &str) -> Result<(), Failure> {
        self.write_models(routes, Some(model))
            .map_err(|_| settings_error())
    }

    fn write_models(&self, routes: &[ModelRoute], requested: Option<&str>) -> io::Result<()> {
        let journal = read(&self.recovery)?.ok_or_else(invalid_toml)?;
        let mut backup: Recovery = serde_json::from_str(&journal)?;
        let current = read(&backup.config)?.ok_or_else(invalid_toml)?;
        let mut active = parse(&current)?;
        let selected = active.get("model").and_then(Item::as_str);
        let next = routes
            .iter()
            .find(|route| Some(route.model.id.as_str()) == requested.or(selected))
            .or_else(|| routes.first());
        let managed = active.get("model_provider").and_then(Item::as_str) == Some(PROVIDER);
        if requested.is_some() && !managed {
            return Err(invalid_toml());
        }
        if managed && let Some(route) = next {
            let next_model = route.model.id.as_str();
            let model_changed = Some(next_model) != selected;
            if model_changed {
                active["model"] = value(next_model);
            }
            align_reasoning(&mut active, route);
            let next = active.to_string();
            if next != current && backup.installed == current {
                backup.previous_install =
                    Some(std::mem::replace(&mut backup.installed, next.clone()));
                ide::write_json(&self.recovery, &serde_json::to_value(&backup)?)?;
            }
            if next != current {
                if read(&backup.config)?.as_deref() != Some(&current) {
                    return Err(invalid_toml());
                }
                ide::write_file(&backup.config, &next)?;
            }
        }
        write_models(
            &self.catalog,
            routes,
            next.map(|route| route.model.id.as_str()),
        )
    }

    pub fn recover(root: &Path) -> Result<(), Failure> {
        let recovery = root.join("codex-profile-recovery.json");
        if recovery.exists() {
            let _lock = lock(root).map_err(|_| settings_error())?;
            restore(&recovery).map_err(|_| restore_error())?;
        }
        Ok(())
    }

    pub fn deactivate(&self) -> Result<(), Failure> {
        restore(&self.recovery).map_err(|_| restore_error())
    }
}

impl Drop for CodexProfile {
    fn drop(&mut self) {
        let _ = self.deactivate();
    }
}

fn settings_error() -> Failure {
    Failure::new("codex_settings_write_failed", 500)
}

fn restore_error() -> Failure {
    Failure::new("codex_settings_restore_failed", 500)
}

fn invalid_toml() -> io::Error {
    io::Error::other("Codex configuration is not editable")
}

fn lock(root: &Path) -> io::Result<File> {
    fs::create_dir_all(root)?;
    let file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join("codex-profile.lock"))?;
    file.try_lock().map_err(io::Error::other)?;
    Ok(file)
}

fn read(path: &Path) -> io::Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(source) => Ok(Some(source)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn parse(source: &str) -> io::Result<DocumentMut> {
    source.parse().map_err(io::Error::other)
}

fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn restore(journal: &Path) -> io::Result<()> {
    let Some(source) = read(journal)? else {
        return Ok(());
    };
    let backup: Recovery = serde_json::from_str(&source)?;
    if let Some(current) = read(&backup.config)?
        && Some(&current) != backup.original.as_ref()
    {
        if current == backup.installed || backup.previous_install.as_ref() == Some(&current) {
            if let Some(original) = &backup.original {
                ide::write_file(&backup.config, original)?;
            } else {
                remove(&backup.config)?;
            }
        } else {
            let mut active = parse(&current)?;
            let previous = parse(backup.original.as_deref().unwrap_or_default())?;
            let applied = parse(&backup.installed)?;
            let installed_provider = &applied["model_providers"][PROVIDER];
            let has_army_credentials = active
                .get("model_providers")
                .and_then(|providers| providers.get(PROVIDER))
                .is_some_and(|provider| {
                    ["base_url", "experimental_bearer_token"]
                        .iter()
                        .any(|field| {
                            let installed = installed_provider.get(field).and_then(Item::as_str);
                            installed.is_some()
                                && provider.get(field).and_then(Item::as_str) == installed
                        })
                });
            let still_managed = has_army_credentials
                && active.get("model_provider").and_then(Item::as_str) == Some(PROVIDER);
            for name in FIELDS {
                let current = active.get(name).and_then(Item::as_str);
                let installed = applied.get(name).and_then(Item::as_str);
                if current == installed || (name == "model" && still_managed) {
                    if let Some(original) = previous.get(name) {
                        active[name] = original.clone();
                    } else {
                        active.remove(name);
                    }
                }
            }
            if let Some(providers) = active
                .get_mut("model_providers")
                .and_then(Item::as_table_like_mut)
            {
                if has_army_credentials {
                    providers.remove(PROVIDER);
                }
                if providers.is_empty() && !previous.contains_key("model_providers") {
                    active.remove("model_providers");
                }
            }
            if read(&backup.config)?.as_deref() != Some(&current) {
                return Err(invalid_toml());
            }
            ide::write_file(&backup.config, &active.to_string())?;
        }
    }
    remove(&backup.catalog)?;
    remove(journal)
}

pub fn catalog(routes: &[ModelRoute], selected: Option<&str>) -> Value {
    let matches_default = |route: &&ModelRoute| Some(route.model.id.as_str()) == selected;
    let ordered = routes
        .iter()
        .filter(matches_default)
        .chain(routes.iter().filter(|route| !matches_default(route)));
    let models: Vec<_> = ordered.enumerate().map(|(index, route)| {
        let id = &route.model.id;
        let efforts: Vec<_> = route.reasoning_efforts().iter()
            .filter_map(|effort| Some(json!({"effort":effort,"description":effort_label(effort)?})))
            .collect();
        json!({
            "slug":id, "display_name":id,
            "description":format!("API Army · {}", route.group),
            "base_instructions":"You are a coding assistant. Use the tools available in the current workspace and follow the user’s instructions.",
            "default_reasoning_level":default_effort(route),
            "supported_reasoning_levels": efforts,
            "shell_type":"shell_command",
            "visibility":"list", "supported_in_api":true, "priority":index,
            "support_verbosity":false,
            "truncation_policy":{"mode":"tokens","limit":10000}, "experimental_supported_tools":[],
            "supports_parallel_tool_calls":true,"input_modalities":["text"],
            "include_apps_usage_instructions":false,"supports_reasoning_summary_parameter":false,
            "supports_search_tool":false
        })
    }).collect();
    json!({"models":models})
}

fn effort_label(effort: &str) -> Option<&'static str> {
    match effort {
        "none" => Some("No reasoning"),
        "low" => Some("Low"),
        "medium" => Some("Medium"),
        "high" => Some("High"),
        "xhigh" => Some("Extra high"),
        "max" => Some("Maximum"),
        _ => None,
    }
}

fn default_effort(route: &ModelRoute) -> &str {
    let efforts = route.reasoning_efforts();
    efforts
        .iter()
        .map(String::as_str)
        .find(|effort| *effort == "medium")
        .or_else(|| {
            efforts
                .iter()
                .map(String::as_str)
                .find(|effort| effort_label(effort).is_some())
        })
        .unwrap_or("none")
}

fn align_reasoning(settings: &mut DocumentMut, route: &ModelRoute) {
    if let Some(current) = settings
        .get("model_reasoning_effort")
        .and_then(Item::as_str)
        && !route
            .reasoning_efforts()
            .iter()
            .any(|effort| effort == current)
    {
        settings["model_reasoning_effort"] = value(default_effort(route));
    }
}

fn write_models(path: &Path, routes: &[ModelRoute], selected: Option<&str>) -> io::Result<()> {
    ide::write_json(path, &catalog(routes, selected))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_lists_the_selected_model_first_and_declares_only_group_efforts() {
        let routes: Vec<ModelRoute> = [
            (json!({"id":"openai/sol","owned_by":"openai","groups":["one"],"output_modalities":["text"]}), "one"),
            (json!({"id":"openai/astra","owned_by":"openai","groups":["one","two"],"output_modalities":["text"],
                "reasoning_efforts":{"one":["low","medium","high","xhigh","max"],"two":["low"]}}), "one"),
        ].into_iter().map(|(model, group)| ModelRoute {
            model: serde_json::from_value(model).unwrap(), group: group.into(),
        }).collect();
        let entry = &catalog(&routes, Some("openai/astra"))["models"][0];
        assert_eq!(entry["slug"], "openai/astra");
        assert_eq!(entry["default_reasoning_level"], "medium");
        assert_eq!(entry["supported_reasoning_levels"][3]["effort"], "xhigh");
        assert_eq!(
            entry["supported_reasoning_levels"]
                .as_array()
                .unwrap()
                .len(),
            5
        );
        let mut config = parse("model_reasoning_effort = 'none'").unwrap();
        align_reasoning(&mut config, &routes[1]);
        assert_eq!(config["model_reasoning_effort"].as_str(), Some("medium"));
    }

    #[test]
    fn selecting_a_new_default_keeps_all_models_and_restores_the_original_config() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        let profile = CodexProfile {
            recovery: root.join("recovery.json"),
            catalog: root.join("models.json"),
            _lock: lock(root).unwrap(),
        };
        let config = root.join("config.toml");
        let original = "model = 'previous'\nmodel_reasoning_effort = 'none'\n";
        let installed =
            "model = 'openai/sol'\nmodel_provider = 'api_army'\nmodel_reasoning_effort = 'none'\n";
        ide::write_file(&config, installed).unwrap();
        ide::write_json(
            &profile.recovery,
            &json!(Recovery {
                config: config.clone(),
                catalog: profile.catalog.clone(),
                original: Some(original.into()),
                installed: installed.into(),
                previous_install: None,
            }),
        )
        .unwrap();
        let routes: Vec<ModelRoute> = [
            json!({"id":"openai/sol","owned_by":"openai","groups":["one"],"output_modalities":["text"]}),
            json!({"id":"openai/astra","owned_by":"openai","groups":["one"],"output_modalities":["text"],
                "reasoning_efforts":{"one":["low","medium","high","xhigh","max"]}}),
        ].into_iter().map(|model| ModelRoute {
            model: serde_json::from_value(model).unwrap(), group: "one".into(),
        }).collect();

        profile.set_default(&routes, "openai/astra").unwrap();

        let settings = parse(&fs::read_to_string(&config).unwrap()).unwrap();
        assert_eq!(settings["model"].as_str(), Some("openai/astra"));
        assert_eq!(settings["model_reasoning_effort"].as_str(), Some("medium"));
        let catalog: Value =
            serde_json::from_str(&fs::read_to_string(&profile.catalog).unwrap()).unwrap();
        assert_eq!(catalog["models"][0]["slug"], "openai/astra");
        assert_eq!(catalog["models"][1]["slug"], "openai/sol");
        profile.deactivate().unwrap();
        assert_eq!(fs::read_to_string(&config).unwrap(), original);
    }

    #[test]
    fn restoring_the_gateway_leaves_user_changes_and_auth_intact() {
        let folder = tempfile::tempdir().unwrap();
        let config = folder.path().join("config.toml");
        let catalog = folder.path().join("models.json");
        let journal = folder.path().join("recovery.json");
        let auth = folder.path().join("auth.json");
        let original =
            "model = \"usual-model\"\n# Original provider\nmodel_provider = \"openai\"\n";
        let installed = concat!(
            "model = \"provider/model\"\nmodel_provider = \"api_army\"\n",
            "model_catalog_json = \"models.json\"\nweb_search = \"disabled\"\n",
            "[model_providers.api_army]\nbase_url = \"http://127.0.0.1:39101/v1\"\n",
            "experimental_bearer_token = \"example-local-token\"\n"
        );
        let current = installed.replace(
            "model = \"provider/model\"",
            "model = \"other/model\"\n# Keep this\nmodel_reasoning_effort = \"high\"",
        );
        ide::write_file(&config, &current).unwrap();
        ide::write_file(&catalog, "{}").unwrap();
        ide::write_file(&auth, "existing-auth-state").unwrap();
        let backup = Recovery {
            config: config.clone(),
            catalog: catalog.clone(),
            original: Some(original.into()),
            installed: installed.into(),
            previous_install: None,
        };
        ide::write_json(&journal, &serde_json::to_value(backup).unwrap()).unwrap();
        restore(&journal).unwrap();
        let source = fs::read_to_string(config).unwrap();
        let settings = parse(&source).unwrap();
        assert_eq!(settings["model"].as_str(), Some("usual-model"));
        assert_eq!(settings["model_provider"].as_str(), Some("openai"));
        assert_eq!(settings["model_reasoning_effort"].as_str(), Some("high"));
        assert!(source.contains("# Keep this"));
        assert!(!settings.contains_key("model_catalog_json"));
        assert!(!settings.contains_key("model_providers"));
        assert!(!catalog.exists());
        assert_eq!(fs::read_to_string(auth).unwrap(), "existing-auth-state");
    }
}
