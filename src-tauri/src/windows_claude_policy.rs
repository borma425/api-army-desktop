use std::{
    collections::BTreeMap,
    fs, io,
    mem::size_of,
    path::{Path, PathBuf},
    ptr,
};

use serde_json::json;
use windows_sys::Win32::{
    Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, ERROR_UNSUPPORTED_TYPE},
    System::Registry::{
        HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ,
        RRF_RT_REG_SZ, RegCloseKey, RegCreateKeyW, RegDeleteValueW, RegGetValueW, RegOpenKeyExW,
        RegQueryInfoKeyW, RegSetValueExW,
    },
};

use crate::{army::Failure, bridge::ModelRoute, ide};

const POLICY: &str = r"SOFTWARE\Policies\Claude";
const NAMES: &[&str] = &[
    "deploymentMode",
    "inferenceProvider",
    "inferenceCredentialKind",
    "inferenceGatewayAuthScheme",
    "inferenceGatewayBaseUrl",
    "inferenceGatewayApiKey",
    "inferenceModels",
];
type Settings = BTreeMap<String, String>;

pub fn configuration(url: &str, token: &str, models: &[ModelRoute], selected: &str) -> Settings {
    let selected_first = |route: &&ModelRoute| route.model.id == selected;
    let catalog: Vec<_> = models
        .iter()
        .filter(selected_first)
        .chain(models.iter().filter(|route| !selected_first(route)))
        .map(|route| json!({"name":route.claude_desktop_id(),"labelOverride":route.model.id}))
        .collect();
    [
        ("deploymentMode", "3p"),
        ("inferenceProvider", "gateway"),
        ("inferenceCredentialKind", "static"),
        ("inferenceGatewayAuthScheme", "bearer"),
        ("inferenceGatewayBaseUrl", url),
        ("inferenceGatewayApiKey", token),
        ("inferenceModels", &json!(catalog).to_string()),
    ]
    .into_iter()
    .map(|(key, value)| (key.to_owned(), value.to_owned()))
    .collect()
}

pub struct DesktopPolicy {
    recovery: PathBuf,
}

impl DesktopPolicy {
    pub fn new(root: &Path) -> Self {
        Self {
            recovery: root.join("claude-desktop-recovery.json"),
        }
    }

    fn saved(&self) -> io::Result<Option<Settings>> {
        match fs::read(&self.recovery) {
            Ok(data) => serde_json::from_slice::<Settings>(&data)
                .map(Some)
                .map_err(Into::into),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn machine_has_policy() -> io::Result<bool> {
        RegistryKey::open(HKEY_LOCAL_MACHINE, false)?
            .map_or(Ok(false), |key| key.value_count().map(|count| count > 0))
    }

    pub fn check_available(&self) -> Result<(), Failure> {
        if Self::machine_has_policy().map_err(|_| settings_error())? {
            return Err(managed());
        }
        let Some(user) =
            RegistryKey::open(HKEY_CURRENT_USER, false).map_err(|_| settings_error())?
        else {
            return Ok(());
        };
        let count = user.value_count().map_err(|_| settings_error())?;
        if count == 0 {
            return Ok(());
        }
        let Some(ours) = self.saved().map_err(|_| settings_error())? else {
            return Err(managed());
        };
        if !matches(&user, &ours, count).map_err(|_| settings_error())? {
            return Err(managed());
        }
        Ok(())
    }

    pub fn is_applied(&self, values: &Settings) -> Result<bool, Failure> {
        let current = self.saved().map_err(|_| settings_error())?;
        if current.as_ref() != Some(values) {
            return Ok(false);
        }
        self.check_available()?;
        Ok(RegistryKey::open(HKEY_CURRENT_USER, false)
            .map_err(|_| settings_error())?
            .is_some_and(|key| key.value_count().ok() == Some(values.len() as u32)))
    }

    pub fn apply(&self, values: &Settings) -> Result<(), Failure> {
        self.check_available()?;
        self.restore()?;
        let key = RegistryKey::create().map_err(|_| settings_error())?;
        if key.value_count().map_err(|_| settings_error())? != 0 {
            return Err(managed());
        }
        ide::write_json(&self.recovery, &json!(values)).map_err(|_| settings_error())?;
        for (name, value) in values {
            if key.set(name, value).is_err() {
                self.restore()?;
                return Err(settings_error());
            }
        }
        Ok(())
    }

    pub fn restore(&self) -> Result<(), Failure> {
        let Some(values) = self.saved().map_err(|_| restore_error())? else {
            return Ok(());
        };
        if let Some(key) =
            RegistryKey::open(HKEY_CURRENT_USER, true).map_err(|_| restore_error())?
        {
            for name in NAMES {
                if values.get(*name) == key.get(name).map_err(|_| restore_error())?.as_ref()
                    && values.contains_key(*name)
                {
                    win_result(unsafe { RegDeleteValueW(key.0, wide(name).as_ptr()) })
                        .map_err(|_| restore_error())?;
                }
            }
        }
        fs::remove_file(&self.recovery).map_err(|_| restore_error())
    }
}

fn matches(key: &RegistryKey, values: &Settings, count: u32) -> io::Result<bool> {
    if count as usize != values.len() {
        return Ok(false);
    }
    for (name, expected) in values {
        if !NAMES.contains(&name.as_str()) || key.get(name)?.as_ref() != Some(expected) {
            return Ok(false);
        }
    }
    Ok(true)
}

fn managed() -> Failure {
    Failure::new("claude_desktop_managed", 409)
}

fn settings_error() -> Failure {
    Failure::new("claude_desktop_settings_failed", 500)
}

fn restore_error() -> Failure {
    Failure::new("claude_desktop_restore_failed", 500)
}

pub(super) fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn win_result(status: u32) -> io::Result<()> {
    if status != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(status as i32));
    }
    Ok(())
}

struct RegistryKey(HKEY);

impl RegistryKey {
    fn open(root: HKEY, write: bool) -> io::Result<Option<Self>> {
        let mut handle = ptr::null_mut();
        let access = KEY_QUERY_VALUE | if write { KEY_SET_VALUE } else { 0 };
        let status = unsafe { RegOpenKeyExW(root, wide(POLICY).as_ptr(), 0, access, &mut handle) };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        win_result(status)?;
        Ok(Some(Self(handle)))
    }

    fn create() -> io::Result<Self> {
        let mut handle = ptr::null_mut();
        win_result(unsafe {
            RegCreateKeyW(HKEY_CURRENT_USER, wide(POLICY).as_ptr(), &mut handle)
        })?;
        Ok(Self(handle))
    }

    fn value_count(&self) -> io::Result<u32> {
        let mut count = 0;
        win_result(unsafe {
            RegQueryInfoKeyW(
                self.0,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                &mut count,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
            )
        })?;
        Ok(count)
    }

    fn get(&self, name: &str) -> io::Result<Option<String>> {
        let name = wide(name);
        let mut size = 0;
        let status = unsafe {
            RegGetValueW(
                self.0,
                ptr::null(),
                name.as_ptr(),
                RRF_RT_REG_SZ,
                ptr::null_mut(),
                ptr::null_mut(),
                &mut size,
            )
        };
        if status == ERROR_FILE_NOT_FOUND || status == ERROR_UNSUPPORTED_TYPE {
            return Ok(None);
        }
        win_result(status)?;
        let mut buffer = vec![0_u16; (size as usize).div_ceil(size_of::<u16>())];
        win_result(unsafe {
            RegGetValueW(
                self.0,
                ptr::null(),
                name.as_ptr(),
                RRF_RT_REG_SZ,
                ptr::null_mut(),
                buffer.as_mut_ptr().cast(),
                &mut size,
            )
        })?;
        let length = buffer
            .iter()
            .position(|&item| item == 0)
            .unwrap_or(buffer.len());
        Ok(Some(String::from_utf16_lossy(&buffer[..length])))
    }

    fn set(&self, name: &str, value: &str) -> io::Result<()> {
        let value = wide(value);
        win_result(unsafe {
            RegSetValueExW(
                self.0,
                wide(name).as_ptr(),
                0,
                REG_SZ,
                value.as_ptr().cast(),
                u32::try_from(value.len() * size_of::<u16>()).map_err(io::Error::other)?,
            )
        })
    }
}

impl Drop for RegistryKey {
    fn drop(&mut self) {
        unsafe { RegCloseKey(self.0) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_policy_uses_the_loopback_gateway_and_keeps_all_verified_models() {
        let route = |id: &str, provider: &str| ModelRoute {
            model: serde_json::from_value(json!({"id":id,"owned_by":provider})).unwrap(),
            group: "test".into(),
        };
        let models = [
            route("anthropic/claude-fable-5", "anthropic"),
            route("openai/gpt-6.3-astra", "openai"),
        ];
        let values = configuration(
            "http://127.0.0.1:1234",
            "fixture-token",
            &models,
            "openai/gpt-6.3-astra",
        );
        assert_eq!(values["deploymentMode"], "3p");
        assert_eq!(values["inferenceProvider"], "gateway");
        assert_eq!(values["inferenceCredentialKind"], "static");
        assert_eq!(values["inferenceGatewayAuthScheme"], "bearer");
        assert_eq!(values["inferenceGatewayBaseUrl"], "http://127.0.0.1:1234");
        assert_eq!(values["inferenceGatewayApiKey"], "fixture-token");
        let catalog: serde_json::Value = serde_json::from_str(&values["inferenceModels"]).unwrap();
        assert_eq!(catalog[0]["name"], models[1].claude_desktop_id());
        assert_eq!(catalog[0]["labelOverride"], "openai/gpt-6.3-astra");
        assert_eq!(catalog[1]["name"], "anthropic/claude-fable-5");
    }
}
