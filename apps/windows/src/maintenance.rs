use crate::service;
use singboard_core::{settings::Settings, update};
use std::{fs, path::Path, process::Command};

pub const APPLY: &str = "--apply-native-update";
pub const CLEANUP: &str = "--finish-native-update";

pub fn preferences() -> Result<Settings, String> {
    static CACHE: std::sync::Mutex<Option<(u64, Settings)>> = std::sync::Mutex::new(None);
    let rev = Settings::revision();
    if let Ok(guard) = CACHE.lock()
        && let Some((cached_rev, settings)) = guard.as_ref()
        && *cached_rev == rev
    {
        return Ok(settings.clone());
    }
    let loaded = Settings::load(&service::data_dir()?)?;
    if let Ok(mut guard) = CACHE.lock() {
        *guard = Some((rev, loaded.clone()));
    }
    Ok(loaded)
}

pub fn launch_installer(source: &Path, digest: &str) -> Result<(), String> {
    let target = std::env::current_exe().map_err(|e| e.to_string())?;
    let worker = source.with_file_name("singboard-updater.exe");
    fs::copy(&target, &worker).map_err(|e| e.to_string())?;
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let mut command = Command::new(worker);
    command
        .arg(APPLY)
        .arg(&target)
        .arg(std::process::id().to_string())
        .arg(digest);
    if let Some(path) = args
        .iter()
        .position(|a| a == "--wallpaper")
        .and_then(|i| args.get(i + 1))
    {
        command.arg("--wallpaper").arg(path);
    }
    command.spawn().map_err(|e| e.to_string())?;
    Ok(())
}

pub fn apply(
    target: &Path,
    pid: u32,
    digest: &str,
    restart_args: &[std::ffi::OsString],
) -> Result<(), String> {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, WAIT_OBJECT_0},
        System::Threading::{OpenProcess, WaitForSingleObject},
    };
    let worker = std::env::current_exe().map_err(|e| e.to_string())?;
    if digest.len() != 64
        || !digest.bytes().all(|c| c.is_ascii_hexdigit())
        || worker.parent() != Some(service::data_dir()?.join("updates").join(digest).as_path())
        || !target.is_absolute()
    {
        return Err("更新目录或校验信息无效".into());
    }
    let staged = worker.with_file_name(update::staged_filename());
    let handle = unsafe { OpenProcess(0x00100000, 0, pid) };
    if !handle.is_null() {
        let status = unsafe {
            let result = WaitForSingleObject(handle, 60000);
            CloseHandle(handle);
            result
        };
        if status != WAIT_OBJECT_0 {
            return Err("面板仍在运行，已取消替换".into());
        }
    }
    let before = fs::read(&worker).map_err(|e| e.to_string())?;
    let content = fs::read(&staged).map_err(|e| e.to_string())?;
    let mut elevated = false;
    let replaced = match replace_update(target, Some(&before), &content, digest) {
        Ok(()) => Ok(()),
        Err(first_err) => {
            let needs_elevation = target
                .parent()
                .and_then(|dir| tempfile::NamedTempFile::new_in(dir).err())
                .is_some_and(|e| e.kind() == std::io::ErrorKind::PermissionDenied);
            if needs_elevation {
                elevated = true;
                replace_elevated(&staged, target, digest, &before)
            } else {
                Err(first_err)
            }
        }
    };
    if let Err(e) = replaced {
        if fs::read(target).ok().as_ref() == Some(&before) {
            let _ = Command::new(target).args(restart_args).spawn();
        }
        return Err(format!("更新失败：{e}\n下载位置：{}", staged.display()));
    }
    if let Err(e) = Command::new(target)
        .args(restart_args)
        .arg(CLEANUP)
        .arg(digest)
        .spawn()
    {
        let restored = if elevated {
            replace_elevated(&worker, target, &panel_hash(&before), &content)
        } else {
            singboard_core::config_files::replace_without_backup(target, &before, Some(&content))
                .map(|_| ())
        };
        restored.map_err(|error| format!("启动失败：{e}。恢复旧版失败：{error}"))?;
        Command::new(target)
            .args(restart_args)
            .spawn()
            .map_err(|error| format!("已恢复旧版，请手动启动：{error}"))?;
        return Err(format!("新版启动失败，已恢复旧版：{e}"));
    }
    let _ = fs::remove_file(staged);
    Ok(())
}

pub fn finish(digest: &str) {
    if digest.len() != 64 || !digest.bytes().all(|c| c.is_ascii_hexdigit()) {
        return;
    }
    let Ok(root) = service::data_dir() else {
        return;
    };
    let dir = root.join("updates").join(digest);
    let worker = dir.join("singboard-updater.exe");
    std::thread::spawn(move || {
        if !std::env::current_exe()
            .ok()
            .and_then(|p| update::hash(&p).ok())
            .is_some_and(|hash| dir.file_name() == Some(hash.as_ref()))
        {
            return;
        }
        for _ in 0..20 {
            match fs::remove_file(&worker) {
                Ok(()) => break,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(250)),
            }
        }
        let _ = fs::remove_dir(dir);
    });
}

fn panel_hash(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(bytes))
}

fn replace_elevated(source: &Path, target: &Path, hash: &str, before: &[u8]) -> Result<(), String> {
    singboard_core::runtime().block_on(service::request(
        service::admin::Operation::ReplacePanel {
            source: source.to_path_buf(),
            target: target.to_path_buf(),
            hash: hash.to_owned(),
            expected: panel_hash(before),
        },
    ))
}

pub(crate) fn replace_checked(target: &Path, content: &[u8], hash: &str, expected: &str) -> Result<(), String> {
    let before = fs::read(target).map_err(|e| e.to_string())?;
    if !panel_hash(&before).eq_ignore_ascii_case(expected) {
        return Err("面板文件已发生变化，已取消替换".into());
    }
    replace_update(target, Some(&before), content, hash)
}

pub(crate) fn replace_update(
    target: &Path,
    before: Option<&[u8]>,
    content: &[u8],
    digest: &str,
) -> Result<(), String> {
    if !panel_hash(content).eq_ignore_ascii_case(digest) {
        return Err("下载的 EXE 已发生变化".into());
    }
    let mut last_error = None;
    for attempt in 0..5 {
        if attempt > 0 {
            std::thread::sleep(std::time::Duration::from_millis(300));
        }
        match singboard_core::config_files::replace_without_backup(target, content, before) {
            Ok(_) => return Ok(()),
            Err(e) => {
                if e.contains("磁盘上的配置已更改") {
                    return Err(e);
                }
                last_error = Some(e);
            }
        }
    }
    Err(last_error.unwrap())
}

#[cfg(test)]
mod tests {
    use super::replace_update;
    use std::fs;
    #[test]
    fn installation_preserves_the_old_executable_on_mismatch() {
        use sha2::{Digest, Sha256};
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("singboard.exe");
        fs::write(&exe, b"old").unwrap();
        let digest = format!("{:x}", Sha256::digest(b"new"));
        assert!(replace_update(&exe, Some(b"old"), b"wrong", &digest).is_err());
        assert!(replace_update(&exe, Some(b"stale"), b"new", &digest).is_err());
        assert_eq!(fs::read(&exe).unwrap(), b"old");
        assert_eq!(dir.path().read_dir().unwrap().count(), 1);
    }

    #[test]
    fn recovery_rejects_changed_panel() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("panel.exe");
        fs::write(&path, b"other").unwrap();
        let restore = || super::replace_checked(&path, b"old", &super::panel_hash(b"old"), &super::panel_hash(b"new"));
        assert!(restore().is_err());
        assert_eq!(fs::read(&path).unwrap(), b"other");
        fs::write(&path, b"new").unwrap();
        restore().unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"old");
    }

    #[test]
    fn panel_update_and_recovery_leave_no_backup() {
        use sha2::{Digest, Sha256};
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("singboard.exe");
        let digest = format!("{:x}", Sha256::digest(b"new"));
        for before in [Some(b"old".as_slice()), None] {
            fs::write(&exe, b"old").unwrap();
            replace_update(&exe, before, b"new", &digest).unwrap();
            assert_eq!(fs::read(&exe).unwrap(), b"new");
            assert!(!exe.with_extension("exe.bak").exists());
            singboard_core::config_files::replace_without_backup(&exe, b"old", Some(b"new"))
                .unwrap();
            assert_eq!(fs::read(&exe).unwrap(), b"old");
            assert!(!exe.with_extension("exe.bak").exists());
        }
    }

    #[test]
    fn panel_update_preserves_existing_backup() {
        use sha2::{Digest, Sha256};
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("singboard.exe");
        let backup = exe.with_extension("exe.bak");
        fs::write(&exe, b"old").unwrap();
        fs::write(&backup, b"existing").unwrap();
        let digest = format!("{:x}", Sha256::digest(b"new"));
        replace_update(&exe, Some(b"old"), b"new", &digest).unwrap();
        assert_eq!(fs::read(&backup).unwrap(), b"existing");
    }
}
