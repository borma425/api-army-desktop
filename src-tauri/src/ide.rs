use std::{
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use serde::Serialize;
use serde_json::{Value, json};

use crate::{army::Failure, bridge::ModelRoute};

const EXTENSION: &str = "anthropic.claude-code";
const MINIMUM: (u64, u64, u64) = (2, 1, 242);

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IdeStatus {
    pub executable: Option<PathBuf>,
    pub claude_executable: Option<PathBuf>,
    pub extension_version: Option<String>,
    pub extension_supported: bool,
}

struct Extension {
    source: PathBuf,
    version: String,
    number: (u64, u64, u64),
}

fn version_number(version: &str) -> Option<(u64, u64, u64)> {
    let mut parts = version.split('.');
    Some((
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next()?.split('-').next()?.parse().ok()?,
    ))
}

fn find_extension(home: &Path) -> Option<Extension> {
    [
        ".antigravity-ide",
        ".antigravity",
        ".vscode",
        ".vscode-insiders",
    ]
    .iter()
    .filter_map(|directory| fs::read_dir(home.join(directory).join("extensions")).ok())
    .flatten()
    .filter_map(Result::ok)
    .filter_map(|item| {
        let source = item.path();
        let name = item.file_name();
        if !name
            .to_str()?
            .to_ascii_lowercase()
            .starts_with(&format!("{EXTENSION}-"))
        {
            return None;
        }

        let bytes = fs::read(source.join("package.json")).ok()?;
        let manifest: Value = serde_json::from_slice(&bytes).ok()?;
        if !manifest["publisher"]
            .as_str()?
            .eq_ignore_ascii_case("anthropic")
            || manifest["name"] != "claude-code"
        {
            return None;
        }
        let version = manifest["version"].as_str()?.to_owned();
        let number = version_number(&version)?;
        Some(Extension {
            source,
            version,
            number,
        })
    })
    .max_by_key(|extension| extension.number)
}

fn find_executable(_home: &Path) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    #[cfg(target_os = "linux")]
    candidates.extend([
        _home.join(".local/bin/antigravity-ide"),
        "/usr/bin/antigravity-ide".into(),
        _home.join(".local/bin/antigravity"),
        "/usr/local/bin/antigravity".into(),
        "/usr/bin/antigravity".into(),
        "/opt/Antigravity/antigravity".into(),
    ]);
    #[cfg(target_os = "macos")]
    candidates.extend([
        "/Applications/Antigravity IDE.app/Contents/MacOS/Antigravity".into(),
        "/Applications/Antigravity.app/Contents/MacOS/Antigravity".into(),
        "/Applications/Antigravity IDE.app/Contents/Resources/app/bin/antigravity".into(),
        "/Applications/Antigravity.app/Contents/Resources/app/bin/antigravity".into(),
    ]);
    #[cfg(target_os = "windows")]
    if let Some(local) = env::var_os("LOCALAPPDATA") {
        let local = PathBuf::from(local).join("Programs");
        candidates.extend([
            local.join("Antigravity IDE").join("Antigravity.exe"),
            local.join("Antigravity").join("Antigravity.exe"),
        ]);
    }

    let names = if cfg!(target_os = "windows") {
        ["antigravity-ide.exe", "antigravity.exe"]
    } else {
        ["antigravity-ide", "antigravity"]
    };
    if let Some(path) = env::var_os("PATH") {
        for entry in env::split_paths(&path).filter(|path| path.is_absolute()) {
            candidates.extend(names.map(|name| entry.join(name)));
        }
    }
    candidates
        .into_iter()
        .find(|candidate: &PathBuf| candidate.is_file())
}

pub fn inspect(home: &Path) -> IdeStatus {
    let extension = find_extension(home);
    IdeStatus {
        executable: find_executable(home),
        claude_executable: crate::claude::find(home),
        extension_supported: extension
            .as_ref()
            .is_some_and(|extension| extension.number >= MINIMUM),
        extension_version: extension.map(|extension| extension.version),
    }
}

pub struct Launch<'a> {
    pub home: &'a Path,
    pub root: &'a Path,
    pub executable: Option<PathBuf>,
    pub workspace: Option<PathBuf>,
    pub url: &'a str,
    pub token: &'a str,
    pub selected: &'a str,
    pub models: &'a [ModelRoute],
}

pub fn launch(options: Launch<'_>) -> Result<(), Failure> {
    let executable = resolve_executable(
        options.executable.clone(),
        || find_executable(options.home),
        "ide_missing",
    )?;
    let extension =
        find_extension(options.home).ok_or_else(|| Failure::new("extension_missing", 404))?;
    if extension.number < MINIMUM {
        return Err(Failure::new("extension_update_required", 422));
    }
    let profile = options.root.join("antigravity");
    let user_data = profile.join("editor");
    let user_settings = user_data.join("User").join("settings.json");
    let claude = profile.join("claude");
    let extensions = profile
        .join("extensions")
        .join(format!("{EXTENSION}-{}", extension.version));
    copy_extension(&extension.source, &extensions)
        .map_err(|_| Failure::new("profile_write_failed", 500))?;

    write_claude_settings(&options, &claude)?;
    let variables = session_variables(&options, &claude);
    write_json(&user_settings, &json!({
        "claudeCode.disableLoginPrompt":true,
            "claudeCode.initialPermissionMode":"default",
        "claudeCode.environmentVariables":variables.iter().map(|(name, value)| json!({"name":name, "value":value})).collect::<Vec<_>>(),
        "extensions.autoUpdate":false,
        "extensions.autoCheckUpdates":false,
        "update.mode":"none",
        "telemetry.telemetryLevel":"off",
        "workbench.startupEditor":"none"
    })).map_err(|_| Failure::new("profile_write_failed", 500))?;

    let mut command = Command::new(executable);
    command
        .arg("--user-data-dir")
        .arg(user_data)
        .arg("--extensions-dir")
        .arg(
            extensions
                .parent()
                .ok_or_else(|| Failure::new("profile_write_failed", 500))?,
        )
        .arg("--reuse-window")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(workspace) = options.workspace {
        command.arg(workspace);
    }
    configure_session(&mut command, variables);
    spawn(command, "ide_launch_failed")
}

pub fn open_standard(options: StandardLaunch<'_>) -> Result<(), Failure> {
    let executable = resolve_executable(
        options.executable,
        || find_executable(options.home),
        "ide_missing",
    )?;
    let mut command = Command::new(executable);
    command
        .arg("--reuse-window")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(workspace) = options.workspace {
        command.arg(workspace);
    }
    spawn(command, "ide_launch_failed")
}

pub struct StandardLaunch<'a> {
    pub home: &'a Path,
    pub executable: Option<PathBuf>,
    pub workspace: Option<PathBuf>,
}

pub fn resolve_executable(
    executable: Option<PathBuf>,
    detected: impl FnOnce() -> Option<PathBuf>,
    missing: &str,
) -> Result<PathBuf, Failure> {
    executable
        .or_else(detected)
        .filter(|path| path.is_absolute() && path.is_file())
        .ok_or_else(|| Failure::new(missing, 404))
}

pub fn validate_workspace(workspace: Option<&Path>) -> Result<(), Failure> {
    if workspace.is_some_and(|path| !path.is_absolute() || !path.is_dir()) {
        return Err(Failure::new("invalid_workspace", 422));
    }
    Ok(())
}

pub fn spawn(mut command: Command, failure: &str) -> Result<(), Failure> {
    let mut child = command.spawn().map_err(|_| Failure::new(failure, 500))?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

pub fn configure_session(command: &mut Command, variables: [(&str, String); 13]) {
    command
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("CLAUDE_CODE_OAUTH_TOKEN")
        .env_remove("CLAUDE_CODE_USE_BEDROCK")
        .env_remove("CLAUDE_CODE_USE_VERTEX")
        .env_remove("CLAUDE_CODE_USE_FOUNDRY")
        .envs(variables);
}

pub fn session_variables(options: &Launch<'_>, profile: &Path) -> [(&'static str, String); 13] {
    [
        ("ANTHROPIC_AUTH_TOKEN", options.token.to_owned()),
        ("ANTHROPIC_BASE_URL", options.url.to_owned()),
        ("ANTHROPIC_MODEL", options.selected.to_owned()),
        ("ANTHROPIC_DEFAULT_OPUS_MODEL", options.selected.to_owned()),
        (
            "ANTHROPIC_DEFAULT_SONNET_MODEL",
            options.selected.to_owned(),
        ),
        ("ANTHROPIC_DEFAULT_HAIKU_MODEL", options.selected.to_owned()),
        ("ANTHROPIC_DEFAULT_FABLE_MODEL", options.selected.to_owned()),
        ("ANTHROPIC_SMALL_FAST_MODEL", options.selected.to_owned()),
        ("CLAUDE_CONFIG_DIR", profile.to_string_lossy().into_owned()),
        ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1".into()),
        ("CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS", "1".into()),
        ("DISABLE_AUTOUPDATER", "1".into()),
        ("ENABLE_TOOL_SEARCH", "false".into()),
    ]
}

pub fn write_claude_settings(options: &Launch<'_>, claude: &Path) -> Result<(), Failure> {
    let entries = options
        .models
        .iter()
        .map(|route| {
            let model = &route.model;
            let compatibility = if model.owned_by != "anthropic" && !model.id.starts_with("claude-")
            {
                "Experimental"
            } else if route.verified {
                "Tools verified"
            } else {
                "Tools unverified"
            };
            let description = format!("API Army · {} · {compatibility}", route.group);
            json!({"model":model.id, "label":model.id, "description":description})
        })
        .collect::<Vec<_>>();

    write_json(
        &claude.join("settings.json"),
        &json!({
            "model":options.selected,
            "modelPicker":{"replaceBuiltInOptions":true, "options":entries}
        }),
    )
    .map_err(|_| Failure::new("profile_write_failed", 500))
}

pub fn write_json(path: &Path, contents: &Value) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("missing parent"))?;
    fs::create_dir_all(parent)?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer_pretty(file.as_file_mut(), contents)?;
    file.as_file_mut().flush()?;
    file.persist(path).map_err(|error| error.error)?;
    Ok(())
}

fn copy_extension(source: &Path, destination: &Path) -> io::Result<()> {
    if destination.join("package.json").is_file() {
        return Ok(());
    }
    let parent = destination
        .parent()
        .ok_or_else(|| io::Error::other("missing parent"))?;
    fs::create_dir_all(parent)?;
    let staging = tempfile::tempdir_in(parent)?;
    copy_files(source, staging.path())?;
    fs::rename(staging.path(), destination)?;
    Ok(())
}

fn copy_files(source: &Path, destination: &Path) -> io::Result<()> {
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let target = destination.join(entry.file_name());
        if kind.is_dir() {
            fs::create_dir(&target)?;
            copy_files(&entry.path(), &target)?;
        } else if kind.is_file() {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

pub fn clear_profile_token(root: &Path) {
    let settings = root.join("antigravity/editor/User/settings.json");
    let Some(mut profile) = fs::read(&settings)
        .ok()
        .and_then(|data| serde_json::from_slice::<Value>(&data).ok())
    else {
        return;
    };
    if let Some(variables) = profile["claudeCode.environmentVariables"].as_array_mut() {
        variables.retain(|entry| entry["name"] != "ANTHROPIC_AUTH_TOKEN");
        let _ = write_json(&settings, &profile);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn managed_claude_configuration_keeps_the_standard_profile_intact() {
        let sandbox = tempfile::tempdir().unwrap();
        let home = sandbox.path();
        let standard = home.join(".claude/settings.json");
        let original = json!({"model":"sonnet"});
        write_json(&standard, &original).unwrap();
        let managed = home.join("army/claude-cli");
        let options = Launch {
            home,
            root: home,
            executable: None,
            workspace: None,
            url: "http://127.0.0.1:8000",
            token: "local-session-test",
            selected: "openai/example",
            models: &[],
        };
        write_claude_settings(&options, &managed).unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(&standard).unwrap()).unwrap(),
            original
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(managed.join("settings.json")).unwrap())
                .unwrap()["model"],
            "openai/example"
        );
        let mut command = Command::new("claude");
        configure_session(&mut command, session_variables(&options, &managed));
        assert!(
            command.get_envs().any(
                |(key, value)| key == "CLAUDE_CONFIG_DIR" && value == Some(managed.as_os_str())
            )
        );
        assert!(
            command
                .get_envs()
                .any(|(key, value)| key == "ANTHROPIC_API_KEY" && value.is_none())
        );
    }
}
