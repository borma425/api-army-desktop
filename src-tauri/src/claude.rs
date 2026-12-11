use std::{
    env,
    path::{Path, PathBuf},
    process::Command,
};

use crate::{army::Failure, ide};

pub fn find(home: &Path) -> Option<PathBuf> {
    if cfg!(target_os = "macos") {
        return None;
    }
    let names = if cfg!(windows) {
        &["claude.exe", "claude.cmd"][..]
    } else {
        &["claude"][..]
    };
    let mut directories = vec![home.join(".local/bin"), home.join(".claude/local")];
    #[cfg(windows)]
    if let Some(app_data) = env::var_os("APPDATA") {
        directories.push(PathBuf::from(app_data).join("npm"));
    }
    if let Some(path) = env::var_os("PATH") {
        directories.extend(env::split_paths(&path).filter(|dir| dir.is_absolute()));
    }
    directories
        .into_iter()
        .flat_map(|dir| names.iter().map(move |name| dir.join(name)))
        .find(|path| path.is_absolute() && path.is_file())
}

#[cfg(any(windows, target_os = "linux"))]
fn terminal_command(executable: &Path, workspace: Option<&Path>) -> Result<Command, Failure> {
    #[cfg(windows)]
    let mut command = {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
        let mut command = Command::new(executable);
        command.creation_flags(CREATE_NEW_CONSOLE);
        command
    };
    #[cfg(target_os = "linux")]
    let mut command = {
        let options = [
            ("/usr/bin/gnome-terminal", "--"),
            ("/usr/bin/konsole", "-e"),
            ("/usr/bin/x-terminal-emulator", "-e"),
            ("/usr/bin/xterm", "-e"),
        ];
        let (terminal, separator) = options
            .into_iter()
            .find(|(path, _)| Path::new(path).is_file())
            .ok_or_else(|| Failure::new("terminal_missing", 404))?;
        let mut command = Command::new(terminal);
        command.arg(separator).arg(executable);
        command
    };
    if let Some(workspace) = workspace {
        command.current_dir(workspace);
    }
    Ok(command)
}

#[cfg(not(any(windows, target_os = "linux")))]
fn terminal_command(_: &Path, _: Option<&Path>) -> Result<Command, Failure> {
    Err(Failure::new("terminal_missing", 404))
}

pub fn launch(options: ide::Launch<'_>) -> Result<(), Failure> {
    let executable = ide::resolve_executable(
        options.executable.clone(),
        || find(options.home),
        "claude_missing",
    )?;
    let profile = options.root.join("claude-cli");
    let mut command = terminal_command(
        &executable,
        options.workspace.as_deref().or(Some(options.home)),
    )?;
    ide::write_claude_settings(&options, &profile)?;
    command.args(["--setting-sources", "user", "--permission-mode", "default"]);
    ide::configure_session(&mut command, ide::session_variables(&options, &profile));
    ide::spawn(command, "claude_launch_failed")
}

pub fn open_standard(options: ide::StandardLaunch<'_>) -> Result<(), Failure> {
    let executable =
        ide::resolve_executable(options.executable, || find(options.home), "claude_missing")?;
    let command = terminal_command(
        &executable,
        options.workspace.as_deref().or(Some(options.home)),
    )?;
    ide::spawn(command, "claude_launch_failed")
}
