use std::path::{Path, PathBuf};
use std::time::Duration;

use sha2::{Digest, Sha256};

const HELPER_EXE_NAME: &str = "singboard.service";
const HELPER_VERSION_FILE: &str = "singboard.service.version";

// Development embeds the same payload so opening a dev panel cannot replace
// an installed release service with a debug build.
const EMBEDDED_HELPER: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/singboard.service"));

/// 服务实际注册使用的 helper 副本位置。
pub fn deployed_helper_path(data_dir: &Path) -> PathBuf {
    data_dir.join(HELPER_EXE_NAME)
}

/// 记录已部署副本版本的标记文件位置
pub fn deployed_version_path(data_dir: &Path) -> PathBuf {
    data_dir.join(HELPER_VERSION_FILE)
}

pub fn sha256_file(path: &Path) -> Result<String, String> {
    let content = std::fs::read(path).map_err(|e| format!("读取文件失败: {}", e))?;
    Ok(format!("{:x}", Sha256::digest(&content)))
}

fn deployed_version(data_dir: &Path) -> Option<String> {
    let path = deployed_version_path(data_dir);
    let text = std::fs::read_to_string(path).ok()?;
    Some(text.trim().to_string())
}

/// 把内嵌的 helper 释放到部署位置。调用方负责先停止服务。
pub fn deploy_helper(transaction: &mut Option<Deployment>) -> Result<PathBuf, String> {
    let directory = super::protected::Directory::open(true)?;
    stage_helper_at(directory.path(), Some(&directory), transaction)
}

pub struct Deployment {
    pub path: PathBuf,
    files: Vec<(PathBuf, Option<PathBuf>)>,
}

impl Deployment {
    fn replace(&mut self, staged: &Path, dest: &Path) -> Result<(), String> {
        let backup = if dest.try_exists().map_err(|e| e.to_string())? {
            let backup = dest.with_file_name(super::runtime::unique_name("helper-backup"));
            super::snapshot::retry_fs(3, Duration::from_millis(500), || std::fs::rename(dest, &backup))
                .map_err(|e| format!("备份服务组件失败: {e}"))?;
            Some(backup)
        } else {
            None
        };
        self.files.push((dest.to_owned(), backup));
        std::fs::rename(staged, dest).map_err(|e| format!("安装服务组件失败: {e}"))
    }

    pub fn commit(mut self) -> PathBuf {
        for (_, backup) in self.files.drain(..) {
            if let Some(path) = backup {
                let _ = std::fs::remove_file(path);
            }
        }
        self.path.clone()
    }

    pub fn abandon_cleanup(mut self) {
        self.files.clear();
    }

    pub fn rollback(&mut self) -> Result<(), String> {
        let mut errors = Vec::new();
        while let Some((dest, backup)) = self.files.pop() {
            let result = super::snapshot::retry_fs(3, Duration::from_millis(500), || {
                if let Some(path) = &backup {
                    std::fs::rename(path, &dest)
                } else {
                    std::fs::remove_file(&dest).or_else(|e| {
                        if e.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(e) }
                    })
                }
            });
            if let Err(e) = result {
                errors.push(format!("恢复服务组件 {} 失败: {e}", dest.display()));
            }
        }
        if errors.is_empty() { Ok(()) } else { Err(errors.join("; ")) }
    }
}

impl Drop for Deployment {
    fn drop(&mut self) {
        let _ = self.rollback();
    }
}

#[cfg(test)]
fn deploy_helper_at(data_dir: &Path, directory: Option<&super::protected::Directory>) -> Result<Deployment, String> {
    let mut transaction = None;
    stage_helper_at(data_dir, directory, &mut transaction)?;
    Ok(transaction.unwrap())
}

fn stage_helper_at(
    data_dir: &Path,
    directory: Option<&super::protected::Directory>,
    transaction: &mut Option<Deployment>,
) -> Result<PathBuf, String> {
    let dest = deployed_helper_path(data_dir);
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Failed to create app data dir: {}", e))?;
    }

    let staged = if let Some(directory) = directory {
        directory.write_new(&super::runtime::unique_name("helper-new"), EMBEDDED_HELPER)?
    } else {
        let staged = dest.with_extension("service.new");
        std::fs::write(&staged, EMBEDDED_HELPER).map_err(|e| format!("暂存服务组件失败: {e}"))?;
        staged
    };
    let deployment = transaction.insert(Deployment { path: dest.clone(), files: Vec::new() });
    let result = (|| {
        deployment.replace(&staged, &dest)?;
        let version = if let Some(directory) = directory {
            directory.write_new(
                &super::runtime::unique_name("version-new"),
                singboard_service::HELPER_VERSION.as_bytes(),
            )?
        } else {
            let version = data_dir.join(super::runtime::unique_name("version-new"));
            std::fs::write(&version, singboard_service::HELPER_VERSION).map_err(|e| e.to_string())?;
            version
        };
        let result = deployment.replace(&version, &deployed_version_path(data_dir));
        let _ = std::fs::remove_file(version);
        result
    })();
    let _ = std::fs::remove_file(staged);
    result.map(|_| dest)
}

#[derive(PartialEq)]
pub enum SyncNeed {
    UpToDate,
    /// 服务仍指向旧的面板 exe，需要改指向
    Migrate,
    /// 部署副本缺失或版本与内嵌 helper 不一致
    Update,
}

pub fn service_image_path(service_name: &str) -> Option<String> {
    use winreg::RegKey;
    use winreg::enums::*;

    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let key = hklm
        .open_subkey(format!(
            "SYSTEM\\CurrentControlSet\\Services\\{}",
            service_name
        ))
        .ok()?;
    key.get_value("ImagePath").ok()
}

pub fn sync_needed(service_name: &str) -> Result<SyncNeed, String> {
    let protected = super::protected::path()?;
    let deployed = deployed_helper_path(&protected);
    let image_path = service_image_path(service_name).unwrap_or_default();
    let points_at_deployed = image_points_to(&image_path, &deployed);
    if !points_at_deployed {
        return Ok(SyncNeed::Migrate);
    }

    if deployed_helper_needs_update(&protected)
        || !super::protected::Directory::open(false)
            .is_ok_and(|directory| directory.validate_file(&deployed).is_ok())
        || !super::runtime::Snapshot::read(service_name)
            .is_ok_and(|snapshot| snapshot.is_protected())
    {
        return Ok(SyncNeed::Update);
    }
    let sid = singboard_service::ipc::current_user_sid().map_err(|e| e.to_string())?;
    if singboard_service::params::read_panel_sid(service_name)
        .ok()
        .as_deref()
        != Some(&sid)
    {
        return Ok(SyncNeed::Update);
    }
    Ok(SyncNeed::UpToDate)
}

fn deployed_helper_needs_update(data_dir: &Path) -> bool {
    !deployed_helper_path(data_dir).is_file()
        || deployed_version(data_dir).as_deref() != Some(singboard_service::HELPER_VERSION)
}

fn image_executable(image: &str) -> &str {
    let image = image.trim();
    if let Some(quoted) = image.strip_prefix('"') {
        quoted.split('"').next().unwrap_or_default()
    } else {
        image.split_whitespace().next().unwrap_or_default()
    }
}

pub fn image_points_to(image: &str, path: &Path) -> bool {
    image_executable(image).eq_ignore_ascii_case(&path.to_string_lossy())
}

pub(super) fn legacy_image(image: &str) -> bool {
    let path = Path::new(image_executable(image));
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else { return false };
    let Some(dir) = path.parent().filter(|dir| dir.is_absolute()) else { return false };
    let version = if name.eq_ignore_ascii_case(HELPER_EXE_NAME) {
        deployed_version(dir)
    } else if name.eq_ignore_ascii_case("singboard-service.exe") {
        std::fs::read_to_string(dir.join("singboard-service.version")).ok()
    } else {
        None
    };
    version.is_some_and(|version| {
        let mut parts = version.trim().split('.');
        parts.next() == Some("1")
            && parts.next().is_some_and(|p| p.parse::<u32>().is_ok())
            && parts.next().is_some_and(|p| p.parse::<u32>().is_ok())
            && parts.next().is_none()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::fs::OpenOptionsExt;

    #[test]
    fn unchanged_service_version_does_not_require_redeployment_after_panel_update() {
        let dir =
            std::env::temp_dir().join(format!("singboard-helper-version-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let dest = deploy_helper_at(&dir, None).unwrap().commit();
        let same_payload = deployed_helper_needs_update(&dir);
        let mut rebuilt = EMBEDDED_HELPER.to_vec();
        rebuilt.extend_from_slice(b"different release signature");
        std::fs::write(dest, rebuilt).unwrap();
        let rebuilt_payload = deployed_helper_needs_update(&dir);
        std::fs::remove_dir_all(&dir).unwrap();

        assert!(!same_payload);
        assert!(
            !rebuilt_payload,
            "an unchanged service version must survive panel-only updates"
        );
    }

    #[test]
    fn missing_or_outdated_service_components_require_redeployment() {
        let dir =
            std::env::temp_dir().join(format!("singboard-helper-outdated-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let dest = deploy_helper_at(&dir, None).unwrap().commit();
        std::fs::write(deployed_version_path(&dir), "old-version").unwrap();
        let outdated_version = deployed_helper_needs_update(&dir);
        std::fs::remove_file(deployed_version_path(&dir)).unwrap();
        let missing_version = deployed_helper_needs_update(&dir);
        std::fs::write(
            deployed_version_path(&dir),
            singboard_service::HELPER_VERSION,
        )
        .unwrap();
        std::fs::remove_file(dest).unwrap();
        let missing_payload = deployed_helper_needs_update(&dir);
        std::fs::remove_dir_all(&dir).unwrap();

        assert!(outdated_version);
        assert!(missing_version);
        assert!(missing_payload);
    }

    #[test]
    fn locked_host_is_preserved_when_component_deployment_fails() {
        let dir =
            std::env::temp_dir().join(format!("singboard-helper-lock-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let dest = deployed_helper_path(&dir);
        std::fs::write(&dest, b"original host").unwrap();
        std::fs::write(deployed_version_path(&dir), "old-version").unwrap();
        let locked = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&dest)
            .unwrap();
        assert!(deploy_helper_at(&dir, None).is_err());
        assert_eq!(std::fs::read(&dest).unwrap(), b"original host");
        assert_eq!(deployed_version(&dir).as_deref(), Some("old-version"));
        assert!(!dest.with_extension("service.new").exists());
        drop(locked);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn service_image_matching_uses_the_executable_not_arguments_or_prefixes() {
        let path = Path::new(r"C:\App Data\singboard.service");
        assert!(image_points_to(
            r#""c:\app data\singboard.service" service "singboard.service""#,
            path
        ));
        assert!(!image_points_to(
            r#""C:\App Data\singboard.service.old""#,
            path
        ));
        assert!(!image_points_to(
            r#""C:\other.exe" "C:\App Data\singboard.service""#,
            path
        ));
    }

    #[test]
    fn failed_start_restores_helper_and_version_at_the_same_path() {
        let dir = tempfile::tempdir().unwrap();
        let host = deployed_helper_path(dir.path());
        let version = deployed_version_path(dir.path());
        std::fs::write(&host, b"original").unwrap();
        std::fs::write(&version, "old").unwrap();
        let staged = deploy_helper_at(dir.path(), None).unwrap();
        drop(staged);
        assert!(std::fs::read(&host).unwrap() == b"original");
        assert_eq!(std::fs::read_to_string(&version).unwrap(), "old");
    }

    #[test]
    fn rollback_retries_a_temporarily_locked_helper() {
        let dir = tempfile::tempdir().unwrap();
        let host = deployed_helper_path(dir.path());
        std::fs::write(&host, b"original").unwrap();
        let mut deployment = deploy_helper_at(dir.path(), None).unwrap();
        let lock = std::fs::OpenOptions::new().read(true).share_mode(1).open(&host).unwrap();
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            drop(lock);
        });
        deployment.rollback().unwrap();
        release.join().unwrap();
        assert!(std::fs::read(&host).unwrap() == b"original");
        assert!(!deployed_version_path(dir.path()).exists());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn uncertain_service_stop_preserves_new_pair_and_previous_files() {
        let dir = tempfile::tempdir().unwrap();
        let host = deployed_helper_path(dir.path());
        let version = deployed_version_path(dir.path());
        std::fs::write(&host, b"original").unwrap();
        std::fs::write(&version, "old").unwrap();
        deploy_helper_at(dir.path(), None).unwrap().abandon_cleanup();
        assert!(std::fs::read(host).unwrap() == EMBEDDED_HELPER);
        assert_eq!(std::fs::read_to_string(version).unwrap(), singboard_service::HELPER_VERSION);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 4);
    }

    #[test]
    fn failed_version_deployment_keeps_the_host_in_the_outer_transaction() {
        let dir = tempfile::tempdir().unwrap();
        let host = deployed_helper_path(dir.path());
        let version = deployed_version_path(dir.path());
        std::fs::write(&host, b"original").unwrap();
        std::fs::write(&version, "old").unwrap();
        let lock = |path: &Path| std::fs::OpenOptions::new().read(true).share_mode(1).open(path).unwrap();
        let _version_lock = lock(&version);
        let mut transaction = None;
        assert!(stage_helper_at(dir.path(), None, &mut transaction).is_err());
        let _host_lock = lock(&host);
        assert!(transaction.is_some());
        let errors = super::super::install::recover_install(transaction, None, |_| {}, |_| panic!());
        assert!(errors.iter().any(|error| error.contains("恢复服务组件")));
        assert_eq!(deployed_version(dir.path()).as_deref(), Some("old"));
        assert!(std::fs::read_dir(dir.path()).unwrap().flatten().any(|entry| {
            entry.path() != host && std::fs::read(entry.path()).is_ok_and(|bytes| bytes == b"original")
        }));
    }
}
