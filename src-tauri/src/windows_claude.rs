use std::{
    env,
    ffi::OsString,
    mem::size_of,
    os::windows::{
        ffi::OsStringExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::Command,
    ptr,
};

use windows_sys::Win32::{
    Foundation::{ERROR_SUCCESS, HWND, LPARAM, WAIT_OBJECT_0},
    System::{
        Registry::{
            HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ,
            RegGetValueW,
        },
        Threading::{
            CREATE_NEW_CONSOLE, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
            PROCESS_SYNCHRONIZE, QueryFullProcessImageNameW, WaitForSingleObject,
        },
    },
    UI::WindowsAndMessaging::{
        EnumWindows, GW_OWNER, GetWindow, GetWindowThreadProcessId, IsWindowVisible, PostMessageW,
        WM_CLOSE,
    },
};

use crate::{army::Failure, bridge::Secret, claude_profile::gateway_environment, ide};

const CLOSE_TIMEOUT_MS: u32 = 12_000;

struct Editor {
    executables: &'static [&'static str],
    install_dirs: &'static [&'static str],
}

fn editor(name: &str) -> Option<Editor> {
    let (executables, install_dirs): (&[_], &[_]) = match name {
        "Code" => (&["Code.exe"], &["Microsoft VS Code"]),
        "Code - Insiders" => (&["Code - Insiders.exe"], &["Microsoft VS Code Insiders"]),
        "Code - OSS" => (&["Code - OSS.exe"], &["Code - OSS"]),
        "VSCodium" => (&["VSCodium.exe"], &["VSCodium"]),
        "Cursor" => (&["Cursor.exe"], &["Cursor"]),
        "Windsurf" => (&["Windsurf.exe"], &["Windsurf"]),
        "Antigravity IDE" => (
            &["Antigravity IDE.exe", "antigravity-ide.exe"],
            &["Antigravity IDE", r"Google\Antigravity IDE"],
        ),
        "Antigravity" => (
            &["Antigravity.exe"],
            &["Antigravity", r"Google\Antigravity"],
        ),
        _ => return None,
    };
    Some(Editor {
        executables,
        install_dirs,
    })
}

#[derive(Clone, Copy)]
struct Window {
    hwnd: HWND,
    pid: u32,
}

fn windows() -> Result<Vec<Window>, Failure> {
    unsafe extern "system" fn collect(hwnd: HWND, data: LPARAM) -> i32 {
        unsafe {
            if IsWindowVisible(hwnd) != 0 && GetWindow(hwnd, GW_OWNER).is_null() {
                let mut pid = 0;
                GetWindowThreadProcessId(hwnd, &mut pid);
                if pid != 0 {
                    (&mut *(data as *mut Vec<Window>)).push(Window { hwnd, pid });
                }
            }
        }
        1
    }

    let mut windows = Vec::new();
    // EnumWindows calls collect synchronously with a pointer to this vector.
    let result =
        unsafe { EnumWindows(Some(collect), (&mut windows as *mut Vec<Window>) as LPARAM) };
    if result == 0 {
        return Err(Failure::new("claude_editor_discovery_failed", 500));
    }
    Ok(windows)
}

fn open_process(pid: u32) -> Option<OwnedHandle> {
    let handle = unsafe {
        OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
            0,
            pid,
        )
    };
    if handle.is_null() {
        return None;
    }
    Some(unsafe { OwnedHandle::from_raw_handle(handle) })
}

fn process_executable(process: &OwnedHandle) -> Option<PathBuf> {
    let mut buffer = vec![0_u16; 32_768];
    let mut length = buffer.len() as u32;
    let result = unsafe {
        QueryFullProcessImageNameW(process.as_raw_handle(), 0, buffer.as_mut_ptr(), &mut length)
    };
    (result != 0).then(|| PathBuf::from(OsString::from_wide(&buffer[..length as usize])))
}

fn close_editor(window: Window, process: &OwnedHandle, timeout_ms: u32) -> Result<(), Failure> {
    if unsafe { WaitForSingleObject(process.as_raw_handle(), 0) } != WAIT_OBJECT_0 {
        let mut current_pid = 0;
        unsafe { GetWindowThreadProcessId(window.hwnd, &mut current_pid) };
        if current_pid != window.pid || unsafe { PostMessageW(window.hwnd, WM_CLOSE, 0, 0) } == 0 {
            return Err(Failure::new("claude_editor_still_open", 409));
        }
        if unsafe { WaitForSingleObject(process.as_raw_handle(), timeout_ms) } != WAIT_OBJECT_0 {
            return Err(Failure::new("claude_editor_still_open", 409));
        }
    }
    Ok(())
}

fn app_path(executable: &str) -> Option<PathBuf> {
    let key = format!(r"Software\Microsoft\Windows\CurrentVersion\App Paths\{executable}");
    let key: Vec<u16> = key.encode_utf16().chain([0]).collect();
    [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE]
        .into_iter()
        .find_map(|root| {
            let mut buffer = vec![0_u16; 32_768];
            let mut size = (buffer.len() * size_of::<u16>()) as u32;
            let status = unsafe {
                RegGetValueW(
                    root,
                    key.as_ptr(),
                    ptr::null(),
                    RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ,
                    ptr::null_mut(),
                    buffer.as_mut_ptr().cast(),
                    &mut size,
                )
            };
            if status != ERROR_SUCCESS {
                return None;
            }
            let length = buffer.iter().position(|&character| character == 0)?;
            let path = PathBuf::from(OsString::from_wide(&buffer[..length]));
            path.is_absolute()
                .then_some(path)
                .filter(|path| path.is_file())
        })
}

fn path_executable(executable: &str) -> Option<PathBuf> {
    env::var_os("PATH").and_then(|path| {
        env::split_paths(&path)
            .filter(|directory| directory.is_absolute())
            .map(|directory| directory.join(executable))
            .find(|path| path.is_file())
    })
}

fn installed_editor(editor: &Editor) -> Option<PathBuf> {
    editor
        .executables
        .iter()
        .find_map(|executable| editor_path(executable, editor.install_dirs))
}

fn editor_path(executable: &str, install_dirs: &[&str]) -> Option<PathBuf> {
    app_path(executable)
        .or_else(|| {
            [
                env::var_os("LOCALAPPDATA").map(|path| PathBuf::from(path).join("Programs")),
                env::var_os("ProgramFiles").map(PathBuf::from),
                env::var_os("ProgramFiles(x86)").map(PathBuf::from),
            ]
            .into_iter()
            .flatten()
            .filter(|root| root.is_absolute())
            .flat_map(|root| {
                install_dirs
                    .iter()
                    .map(move |dir| root.join(dir).join(executable))
            })
            .find(|path| path.is_file())
        })
        .or_else(|| path_executable(executable))
}

fn standalone(home: &Path, config: &Path) -> Option<PathBuf> {
    let native = home.join(".local/bin/claude.exe");
    let npm = config.join("npm/claude.cmd");
    [native, npm]
        .into_iter()
        .find(|path| path.is_file())
        .or_else(|| app_path("claude.exe"))
        .or_else(|| {
            env::var_os("LOCALAPPDATA")
                .map(|path| PathBuf::from(path).join("Microsoft/WinGet/Links/claude.exe"))
                .filter(|path| path.is_absolute() && path.is_file())
        })
        .or_else(|| path_executable("claude.exe"))
        .or_else(|| path_executable("claude.cmd"))
}

pub(crate) fn terminal_command(path: &Path, home: &Path, bridge_url: &str, token: &str) -> Command {
    let mut command = Command::new(path);
    command
        .current_dir(home)
        .creation_flags(CREATE_NEW_CONSOLE)
        .envs(gateway_environment(bridge_url, token));
    command
}

#[derive(serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Launch {
    OpenedEditor,
    RestartedEditor,
    OpenedTerminal,
}

pub fn launch(
    home: &Path,
    config: &Path,
    editor_names: &[&str],
    bridge_url: &str,
    token: &Secret,
) -> Result<Launch, Failure> {
    let editors: Vec<_> = editor_names
        .iter()
        .filter_map(|name| editor(name))
        .collect();
    if !editors.is_empty() {
        let windows = windows()?;
        for &window in &windows {
            let Some(process) = open_process(window.pid) else {
                continue;
            };
            let Some(path) = process_executable(&process) else {
                continue;
            };
            let Some(name) = path.file_name() else {
                continue;
            };
            if !editors
                .iter()
                .flat_map(|editor| editor.executables)
                .any(|executable| name.to_string_lossy().eq_ignore_ascii_case(executable))
            {
                continue;
            }
            if windows.iter().filter(|item| item.pid == window.pid).count() != 1 {
                return Err(Failure::new("claude_editor_multiple_windows", 409));
            }
            close_editor(window, &process, CLOSE_TIMEOUT_MS)?;
            ide::spawn(Command::new(path), "claude_launch_failed")?;
            return Ok(Launch::RestartedEditor);
        }
    }
    if let Some(path) = editors.iter().find_map(installed_editor) {
        ide::spawn(Command::new(path), "claude_launch_failed")?;
        return Ok(Launch::OpenedEditor);
    }
    let path =
        standalone(home, config).ok_or_else(|| Failure::new("claude_client_missing", 404))?;
    let command = terminal_command(&path, home, bridge_url, token.as_str());
    ide::spawn(command, "claude_launch_failed")?;
    Ok(Launch::OpenedTerminal)
}

#[cfg(test)]
mod tests {
    use std::{fs, os::windows::process::CommandExt, process::Stdio, thread, time::Duration};

    use super::*;
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

    #[test]
    fn launches_the_windows_cli_shim_with_gateway_credentials() {
        let profile = tempfile::tempdir().unwrap();
        let npm = profile.path().join("npm");
        fs::create_dir(&npm).unwrap();
        let shim = npm.join("claude.cmd");
        fs::write(
            &shim,
            concat!(
                "@if not \"%ANTHROPIC_BASE_URL%\"==\"http://127.0.0.1:1234\" exit /b 21\r\n",
                "@if not \"%ANTHROPIC_AUTH_TOKEN%\"==\"fixture-token\" exit /b 22\r\n",
                "@if defined ANTHROPIC_API_KEY exit /b 23\r\n",
                "@exit /b 0\r\n",
            ),
        )
        .unwrap();
        assert_eq!(
            standalone(profile.path(), profile.path()),
            Some(shim.clone())
        );
        assert!(
            terminal_command(
                &shim,
                profile.path(),
                "http://127.0.0.1:1234",
                "fixture-token"
            )
            .status()
            .unwrap()
            .success()
        );
    }

    #[test]
    fn waits_for_a_clean_exit_and_preserves_a_window_that_cancels_close() {
        let system = PathBuf::from(env::var_os("SystemRoot").unwrap());
        let powershell = system.join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        for cancel in [false, true] {
            let mut script = String::from(
                "Add-Type -AssemblyName System.Windows.Forms; \
                $form = New-Object System.Windows.Forms.Form; \
                $form.Text = 'API Army test editor'; ",
            );
            if cancel {
                script.push_str("$form.Add_FormClosing({ param($sender, $eventArgs) $eventArgs.Cancel = $true }); ");
            }
            script.push_str("[System.Windows.Forms.Application]::Run($form)");
            let mut child = Command::new(&powershell)
                .creation_flags(CREATE_NO_WINDOW)
                .args(["-NoProfile", "-NonInteractive", "-STA", "-Command", &script])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            let pid = child.id();
            let window = (0..100).find_map(|_| {
                thread::sleep(Duration::from_millis(100));
                windows().ok()?.into_iter().find(|window| window.pid == pid)
            });
            let result = window.and_then(|window| {
                let process = open_process(pid)?;
                Some(close_editor(window, &process, 2000))
            });
            let stopped = child.try_wait().unwrap().is_some();
            if !stopped {
                child.kill().unwrap();
                child.wait().unwrap();
            }
            assert_eq!(stopped, !cancel);
            match result.expect("the test editor opened a top-level window") {
                Ok(()) => assert!(!cancel),
                Err(error) => {
                    assert!(cancel);
                    assert_eq!(error.code, "claude_editor_still_open");
                }
            }
        }
    }
}
