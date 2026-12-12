use std::{
    env,
    ffi::OsString,
    mem::size_of,
    os::windows::{
        ffi::OsStringExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    process::Command,
    ptr,
};

use windows_sys::Win32::{
    Foundation::{ERROR_SUCCESS, HWND, LPARAM, WAIT_OBJECT_0},
    Storage::Packaging::Appx::{GetPackageFamilyName, GetPackagesByPackageFamily},
    System::{
        Registry::{
            HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ,
            RegGetValueW,
        },
        Threading::{
            OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
            QueryFullProcessImageNameW, WaitForSingleObject,
        },
    },
    UI::WindowsAndMessaging::{
        EnumWindows, GW_OWNER, GetWindow, GetWindowThreadProcessId, IsWindowVisible, PostMessageW,
        WM_CLOSE,
    },
};

use crate::{
    army::Failure,
    bridge::ModelRoute,
    ide,
    windows_claude_policy::{DesktopPolicy, wide},
};

#[cfg(test)]
use crate::claude_profile::gateway_environment;

const CLOSE_TIMEOUT_MS: u32 = 12_000;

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
        return Err(Failure::new("claude_desktop_discovery_failed", 500));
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
            return Err(Failure::new("claude_desktop_still_open", 409));
        }
        if unsafe { WaitForSingleObject(process.as_raw_handle(), timeout_ms) } != WAIT_OBJECT_0 {
            return Err(Failure::new("claude_desktop_still_open", 409));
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

#[cfg(test)]
pub(crate) fn terminal_command(path: &Path, home: &Path, bridge_url: &str, token: &str) -> Command {
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::System::Threading::CREATE_NEW_CONSOLE;
    let mut command = Command::new(path);
    command
        .current_dir(home)
        .creation_flags(CREATE_NEW_CONSOLE)
        .envs(gateway_environment(bridge_url, token));
    command
}

const PACKAGE_FAMILY: &str = "Claude_pzs8sxrjxfjjc";
const APP_ID: &str = r"shell:AppsFolder\Claude_pzs8sxrjxfjjc!Claude";

enum Desktop {
    Packaged,
    Legacy(PathBuf),
}

impl Desktop {
    fn find() -> Result<Self, Failure> {
        let family = wide(PACKAGE_FAMILY);
        let mut count = 0;
        let mut buffer_len = 0;
        // A nonzero count means this package family is registered for the current Windows user.
        unsafe {
            GetPackagesByPackageFamily(
                family.as_ptr(),
                &mut count,
                ptr::null_mut(),
                &mut buffer_len,
                ptr::null_mut(),
            );
        }
        if count > 0 {
            return Ok(Self::Packaged);
        }
        let legacy = env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .filter(|root| root.is_absolute())
            .map(|root| root.join(r"AnthropicClaude\Claude.exe"))
            .filter(|path| path.is_file())
            .or_else(|| {
                app_path("Claude.exe").filter(|path| {
                    path.components()
                        .any(|part| part.as_os_str().eq_ignore_ascii_case("AnthropicClaude"))
                })
            });
        legacy
            .map(Self::Legacy)
            .ok_or_else(|| Failure::new("claude_desktop_missing", 404))
    }

    fn matches(&self, process: &OwnedHandle) -> bool {
        match self {
            Self::Packaged => {
                let mut family = [0_u16; 128];
                let mut len = family.len() as u32;
                let code = unsafe {
                    GetPackageFamilyName(process.as_raw_handle(), &mut len, family.as_mut_ptr())
                };
                code == ERROR_SUCCESS
                    && len > 0
                    && String::from_utf16_lossy(&family[..(len - 1) as usize])
                        .eq_ignore_ascii_case(PACKAGE_FAMILY)
            }
            Self::Legacy(executable) => process_executable(process)
                .is_some_and(|path| path.as_os_str().eq_ignore_ascii_case(executable)),
        }
    }

    fn close(&self) -> Result<(), Failure> {
        let running = windows()?;
        for &window in &running {
            let Some(process) = open_process(window.pid) else {
                continue;
            };
            if !self.matches(&process) {
                continue;
            }
            if running.iter().filter(|item| item.pid == window.pid).count() != 1 {
                return Err(Failure::new("claude_desktop_still_open", 409));
            }
            if let Err(error) = close_editor(window, &process, CLOSE_TIMEOUT_MS) {
                // Some Claude Desktop versions hide the window in the tray.
                // The next shell activation lets those versions load the new policy.
                if unsafe { IsWindowVisible(window.hwnd) } != 0 {
                    return Err(error);
                }
            }
        }
        Ok(())
    }

    fn open(&self) -> Result<(), Failure> {
        let command = match self {
            Self::Packaged => {
                let root = env::var_os("SystemRoot")
                    .map(PathBuf::from)
                    .filter(|root| root.is_absolute())
                    .ok_or_else(|| Failure::new("claude_launch_failed", 500))?;
                let mut command = Command::new(root.join("explorer.exe"));
                command.arg(APP_ID);
                command
            }
            Self::Legacy(executable) => Command::new(executable),
        };
        ide::spawn(command, "claude_launch_failed")
    }
}

pub fn launch(
    root: &Path,
    url: &str,
    token: &str,
    models: &[ModelRoute],
    selected: &str,
) -> Result<(), Failure> {
    let desktop = Desktop::find()?;
    let policy = DesktopPolicy::new(root);
    let values = super::windows_claude_policy::configuration(url, token, models, selected);
    if policy.is_applied(&values)? {
        return desktop.open();
    }
    policy.check_available()?;
    policy.apply(&values)?;
    if let Err(error) = desktop.close().and_then(|()| desktop.open()) {
        policy.restore()?;
        return Err(error);
    }
    Ok(())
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
                    assert_eq!(error.code, "claude_desktop_still_open");
                }
            }
        }
    }
}
