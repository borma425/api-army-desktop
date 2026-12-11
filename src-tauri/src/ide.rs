use std::{
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use serde::Serialize;
use serde_json::Value;

use crate::army::Failure;

const EXTENSION: &str = "anthropic.claude-code";
const MINIMUM: (u64, u64, u64) = (2, 1, 242);

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IdeStatus {
    pub executable: Option<PathBuf>,
    pub claude_executable: Option<PathBuf>,
    pub extension_version: Option<String>,
    pub extension_supported: bool,
    pub codex_executable: Option<PathBuf>,
    pub codex_extension_version: Option<String>,
}

struct Extension {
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

fn find_extension(home: &Path, id: &str) -> Option<Extension> {
    let (publisher, extension_name) = id.split_once('.')?;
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
            .starts_with(&format!("{id}-"))
        {
            return None;
        }

        let bytes = fs::read(source.join("package.json")).ok()?;
        let manifest: Value = serde_json::from_slice(&bytes).ok()?;
        if !manifest["publisher"]
            .as_str()?
            .eq_ignore_ascii_case(publisher)
            || manifest["name"] != extension_name
        {
            return None;
        }
        let version = manifest["version"].as_str()?.to_owned();
        let number = version_number(&version)?;
        Some(Extension { version, number })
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

fn codex_executable(home: &Path) -> Option<PathBuf> {
    let name = if cfg!(windows) { "codex.exe" } else { "codex" };
    let path = env::var_os("PATH").unwrap_or_default();
    let system_paths = env::split_paths(&path).filter(|path| path.is_absolute());
    let mut candidates = vec![home.join(".local/bin"), home.join(".cargo/bin")];
    #[cfg(target_os = "macos")]
    candidates.push("/opt/homebrew/bin".into());
    #[cfg(target_os = "windows")]
    if let Some(app_data) = env::var_os("APPDATA") {
        candidates.push(PathBuf::from(app_data).join("npm"));
    }
    candidates.extend(system_paths);
    candidates.into_iter().find_map(|dir| {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
        #[cfg(target_os = "windows")]
        if dir.join("codex.cmd").is_file() {
            return Some(dir.join("codex.cmd"));
        }
        None
    })
}

pub fn inspect(home: &Path) -> IdeStatus {
    let extension = find_extension(home, EXTENSION);
    IdeStatus {
        executable: find_executable(home),
        codex_executable: codex_executable(home),
        codex_extension_version: find_extension(home, "openai.chatgpt").map(|item| item.version),
        claude_executable: crate::claude::find(home),
        extension_supported: extension
            .as_ref()
            .is_some_and(|extension| extension.number >= MINIMUM),
        extension_version: extension.map(|extension| extension.version),
    }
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

pub fn write_json(path: &Path, contents: &Value) -> io::Result<()> {
    write_file(path, &serde_json::to_string_pretty(contents)?)
}

pub fn write_file(path: &Path, contents: &str) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("missing parent"))?;
    fs::create_dir_all(parent)?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(contents.as_bytes())?;
    file.as_file_mut().flush()?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(|error| error.error)?;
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
