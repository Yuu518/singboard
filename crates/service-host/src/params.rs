use std::fs;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};

pub const SERVICE_ERROR_LOG_NAME: &str = "singbox_last_error.log";
pub const SERVICE_RETRY_LOG_NAME: &str = "singbox_startup_retry.log";
pub const DEFAULT_AUTOSTART_DELAY_SECONDS: u32 = 5;
pub const MAX_AUTOSTART_DELAY_SECONDS: u32 = 3600;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
const MAX_LOG_DIR_DEPTH: usize = 2;
const MAX_LOG_DIR_VISITS: usize = 128;

pub fn is_reparse_point(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .map(|meta| meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0)
        .unwrap_or(false)
}

pub fn write_panel_sid(service_name: &str, sid: &str) -> Result<(), String> {
    if !crate::ipc::valid_sid(sid) {
        return Err("无效的面板用户 SID".into());
    }
    let key = winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(
            format!(r"SYSTEM\CurrentControlSet\Services\{service_name}\Parameters"),
            winreg::enums::KEY_SET_VALUE,
        )
        .map_err(|e| e.to_string())?;
    key.set_value("PanelUserSid", &sid)
        .map_err(|e| e.to_string())
}

pub fn read_panel_sid(service_name: &str) -> Result<String, String> {
    winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
        .open_subkey(format!(
            r"SYSTEM\CurrentControlSet\Services\{service_name}\Parameters"
        ))
        .and_then(|key| key.get_value("PanelUserSid"))
        .map_err(|e| e.to_string())
}

fn is_log_dir_name(name: &str) -> bool {
    name.eq_ignore_ascii_case("log") || name.eq_ignore_ascii_case("logs")
}

fn find_log_dir(base_dir: &Path) -> Option<PathBuf> {
    if is_reparse_point(base_dir) {
        return None;
    }
    for candidate in ["log", "logs"] {
        let path = base_dir.join(candidate);
        if path.is_dir() && !is_reparse_point(&path) {
            return Some(path);
        }
    }

    let mut stack = vec![(base_dir.to_path_buf(), 0usize)];
    let mut visited = 0usize;
    while let Some((dir, depth)) = stack.pop() {
        if depth >= MAX_LOG_DIR_DEPTH || visited >= MAX_LOG_DIR_VISITS {
            continue;
        }
        visited += 1;
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(_) => continue,
        };

        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 || !meta.is_dir() {
                continue;
            }

            if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                if is_log_dir_name(name) {
                    return Some(path);
                }
            }
            if depth + 1 < MAX_LOG_DIR_DEPTH {
                stack.push((path, depth + 1));
            }
        }
    }

    None
}

fn resolve_service_base_dir(service_name: &str) -> Option<PathBuf> {
    let (singbox_path, config_path, working_dir) = read_service_params(service_name).ok()?;

    if !working_dir.trim().is_empty() {
        let path = PathBuf::from(working_dir.trim());
        if path.is_dir() {
            return Some(path);
        }
    }

    let config = Path::new(config_path.trim());
    if let Some(parent) = config.parent() {
        if parent.is_dir() {
            return Some(parent.to_path_buf());
        }
    }

    let singbox = Path::new(singbox_path.trim());
    if let Some(parent) = singbox.parent() {
        if parent.is_dir() {
            return Some(parent.to_path_buf());
        }
    }

    None
}

pub fn resolve_service_error_log_path(service_name: &str) -> PathBuf {
    let base_dir = resolve_service_base_dir(service_name)
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|exe| exe.parent().map(|p| p.to_path_buf()))
        })
        .unwrap_or_default();

    let log_dir = find_log_dir(&base_dir).unwrap_or(base_dir);
    log_dir.join(SERVICE_ERROR_LOG_NAME)
}

pub fn resolve_service_retry_log_path(service_name: &str) -> PathBuf {
    let base_dir = resolve_service_base_dir(service_name)
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|exe| exe.parent().map(|p| p.to_path_buf()))
        })
        .unwrap_or_default();

    let log_dir = find_log_dir(&base_dir).unwrap_or(base_dir);
    log_dir.join(SERVICE_RETRY_LOG_NAME)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AutostartConfig {
    pub enabled: bool,
    pub delay_seconds: u32,
}

pub fn read_autostart_config(service_name: &str) -> Option<AutostartConfig> {
    let key = winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
        .open_subkey(format!(
            r"SYSTEM\CurrentControlSet\Services\{service_name}\Parameters"
        ))
        .ok()?;
    let enabled_raw: Option<u32> = key.get_value("AutostartEnabled").ok();
    let delay_raw: Option<u32> = key.get_value("AutostartDelaySeconds").ok();
    if enabled_raw.is_none() && delay_raw.is_none() {
        return None;
    }
    Some(AutostartConfig {
        enabled: enabled_raw.unwrap_or(1) != 0,
        delay_seconds: delay_raw
            .unwrap_or(DEFAULT_AUTOSTART_DELAY_SECONDS)
            .min(MAX_AUTOSTART_DELAY_SECONDS),
    })
}

pub fn write_autostart_config(
    service_name: &str,
    enabled: bool,
    delay_seconds: u32,
) -> Result<(), String> {
    let key = winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(
            format!(r"SYSTEM\CurrentControlSet\Services\{service_name}\Parameters"),
            winreg::enums::KEY_SET_VALUE,
        )
        .map_err(|e| e.to_string())?;
    let enabled_val: u32 = if enabled { 1 } else { 0 };
    let delay_val: u32 = delay_seconds.min(MAX_AUTOSTART_DELAY_SECONDS);
    key.set_value("AutostartEnabled", &enabled_val)
        .and_then(|_| key.set_value("AutostartDelaySeconds", &delay_val))
        .map_err(|e| e.to_string())
}

pub fn write_skip_initial_autostart(service_name: &str, skip: bool) -> Result<(), String> {
    let key = winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(
            format!(r"SYSTEM\CurrentControlSet\Services\{service_name}\Parameters"),
            winreg::enums::KEY_SET_VALUE,
        )
        .map_err(|e| e.to_string())?;
    let value: u32 = if skip { 1 } else { 0 };
    key.set_value("SkipInitialAutostart", &value)
        .map_err(|e| e.to_string())
}

pub fn take_skip_initial_autostart(service_name: &str) -> bool {
    let Ok(key) = winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE).open_subkey_with_flags(
        format!(r"SYSTEM\CurrentControlSet\Services\{service_name}\Parameters"),
        winreg::enums::KEY_QUERY_VALUE | winreg::enums::KEY_SET_VALUE,
    ) else {
        return false;
    };
    let skip = key.get_value::<u32, _>("SkipInitialAutostart").unwrap_or(0) != 0;
    if skip {
        let _ = key.set_value("SkipInitialAutostart", &0u32);
    }
    skip
}

pub fn write_service_config_paths(
    service_name: &str,
    config_path: &str,
    source_config_path: Option<&str>,
    pending: bool,
) -> Result<(), String> {
    let key = winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(
            format!(r"SYSTEM\CurrentControlSet\Services\{service_name}\Parameters"),
            winreg::enums::KEY_QUERY_VALUE | winreg::enums::KEY_SET_VALUE,
        )
        .map_err(|e| e.to_string())?;
    if pending {
        let (_, previous, already_pending) = read_service_sources(service_name)?;
        if !already_pending {
            key.set_value("ActiveSourceConfigPath", &previous).map_err(|e| e.to_string())?;
        }
        key.set_value("ConfigPending", &1u32).map_err(|e| e.to_string())?;
    }
    key.set_value("ConfigPath", &config_path)
        .map_err(|e| e.to_string())?;
    if let Some(source) = source_config_path {
        key.set_value("SourceConfigPath", &source)
            .map_err(|e| e.to_string())?;
    }
    if !pending {
        key.set_value("ConfigPending", &0u32).map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub fn write_service_params(
    service_name: &str,
    singbox_path: &str,
    config_path: &str,
    working_dir: &str,
) -> Result<(), String> {
    use winreg::RegKey;
    use winreg::enums::*;

    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let key_path = format!(
        "SYSTEM\\CurrentControlSet\\Services\\{}\\Parameters",
        service_name
    );
    let (key, _) = hklm
        .create_subkey(&key_path)
        .map_err(|e| format!("Failed to create registry key: {}", e))?;
    key.set_value("SingboxPath", &singbox_path)
        .map_err(|e| format!("Failed to write SingboxPath: {}", e))?;
    key.set_value("ConfigPath", &config_path)
        .map_err(|e| format!("Failed to write ConfigPath: {}", e))?;
    key.set_value("WorkingDir", &working_dir)
        .map_err(|e| format!("Failed to write WorkingDir: {}", e))?;
    Ok(())
}

pub fn read_service_params(service_name: &str) -> Result<(String, String, String), String> {
    use winreg::RegKey;
    use winreg::enums::*;

    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let key_path = format!(
        "SYSTEM\\CurrentControlSet\\Services\\{}\\Parameters",
        service_name
    );
    let key = hklm
        .open_subkey(&key_path)
        .map_err(|e| format!("Failed to open registry key: {}", e))?;
    let singbox_path: String = key
        .get_value("SingboxPath")
        .map_err(|e| format!("Failed to read SingboxPath: {}", e))?;
    let config_path: String = key
        .get_value("ConfigPath")
        .map_err(|e| format!("Failed to read ConfigPath: {}", e))?;
    let working_dir: String = key.get_value("WorkingDir").unwrap_or_default();
    Ok((singbox_path, config_path, working_dir))
}

pub fn write_source_config(service_name: &str, path: &str) -> Result<(), String> {
    let key = winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(
            format!(r"SYSTEM\CurrentControlSet\Services\{service_name}\Parameters"),
            winreg::enums::KEY_SET_VALUE,
        )
        .map_err(|e| e.to_string())?;
    key.set_value("SourceConfigPath", &path).map_err(|e| e.to_string())
}

pub fn write_service_sources(
    service_name: &str,
    singbox_path: &str,
    config_path: &str,
    pending: bool,
) -> Result<(), String> {
    let key = winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(
            format!(r"SYSTEM\CurrentControlSet\Services\{service_name}\Parameters"),
            winreg::enums::KEY_SET_VALUE,
        )
        .map_err(|e| e.to_string())?;
    key.set_value("SourceSingboxPath", &singbox_path)
        .and_then(|_| key.set_value("SourceConfigPath", &config_path))
        .and_then(|_| key.set_value("ConfigPending", &u32::from(pending)))
        .map_err(|e| e.to_string())
}

pub fn read_service_sources(service_name: &str) -> Result<(String, String, bool), String> {
    let key = winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
        .open_subkey(format!(
            r"SYSTEM\CurrentControlSet\Services\{service_name}\Parameters"
        ))
        .map_err(|e| e.to_string())?;
    let core = key
        .get_value("SourceSingboxPath")
        .or_else(|_| key.get_value("SingboxPath"))
        .map_err(|e| e.to_string())?;
    let config = key
        .get_value("SourceConfigPath")
        .or_else(|_| key.get_value("ConfigPath"))
        .map_err(|e| e.to_string())?;
    let pending = match key.get_value::<u32, _>("ConfigPending") {
        Ok(value) => value != 0,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => return Err(e.to_string()),
    };
    Ok((core, config, pending))
}

pub fn read_service_error_log(service_name: &str) -> Result<String, String> {
    let log_path = resolve_service_error_log_path(service_name);
    std::fs::read_to_string(&log_path).map_err(|e| format!("Failed to read error log: {}", e))
}
