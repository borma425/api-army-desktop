use std::{
    collections::BTreeSet,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::Command,
};

use serde_json::Value;

use crate::army::Failure;

const EDITORS: &[(&str, &str)] = &[
    (".vscode", "Code"),
    (".vscode-insiders", "Code - Insiders"),
    (".vscode-oss", "Code - OSS"),
    (".vscode-oss", "VSCodium"),
    (".cursor", "Cursor"),
    (".windsurf", "Windsurf"),
    (".antigravity-ide", "Antigravity IDE"),
    (".antigravity", "Antigravity"),
];

pub fn claude_settings_paths(home: &Path, config: &Path) -> Vec<PathBuf> {
    let mut settings = BTreeSet::new();
    for config_name in claude_editors(home, config) {
        let config_path = config.join(config_name);
        let user = config_path.join("User");
        settings.insert(settings_path(&user));
        if let Ok(profiles) = fs::read_dir(user.join("profiles")) {
            for profile in profiles.flatten().filter(|entry| entry.path().is_dir()) {
                settings.insert(settings_path(&profile.path()));
            }
        }
    }
    settings.into_iter().collect()
}

pub fn claude_editors<'a>(
    home: &'a Path,
    config: &'a Path,
) -> impl Iterator<Item = &'static str> + 'a {
    EDITORS
        .iter()
        .filter_map(move |&(extension_home, config_name)| {
            // Code OSS and VSCodium can share extensions.
            if extension_home == ".vscode-oss" && !config.join(config_name).is_dir() {
                return None;
            }
            has_claude_extension(&home.join(extension_home).join("extensions"))
                .then_some(config_name)
        })
}

fn has_claude_extension(extensions: &Path) -> bool {
    fs::read_dir(extensions).is_ok_and(|contents| {
        contents.flatten().any(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .to_ascii_lowercase()
                .starts_with("anthropic.claude-code-")
                && fs::read(entry.path().join("package.json"))
                    .ok()
                    .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                    .is_some_and(|manifest| {
                        manifest["publisher"]
                            .as_str()
                            .is_some_and(|publisher| publisher.eq_ignore_ascii_case("anthropic"))
                            && manifest["name"] == "claude-code"
                    })
        })
    })
}

fn settings_path(directory: &Path) -> PathBuf {
    let path = directory.join("settings.json");
    path.canonicalize().unwrap_or_else(|_| {
        directory
            .canonicalize()
            .unwrap_or_else(|_| directory.into())
            .join("settings.json")
    })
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
