use super::{protected, scm};
use singboard_service::params::{read_service_sources, write_service_sources};
use std::collections::HashSet;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

pub const RUNTIME_DIR_NAME: &str = "runtime";
pub const CONFIG_FILE_NAME: &str = "config.json";
pub(super) const FILE_LOCK_ATTEMPTS: usize = 6;
pub(super) const FILE_LOCK_RETRY_DELAY: Duration = Duration::from_millis(400);
const STAGED_PREFIX: &str = ".singboard-new";
const BACKUP_PREFIX: &str = ".singboard-backup";
const DAEMON_TEMP_PREFIX: &str = ".singboard-config-";

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

pub fn unique_name(prefix: &str) -> String {
    let time = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!(
        "{prefix}-{}-{time}-{}",
        std::process::id(),
        NEXT_ID.fetch_add(1, Ordering::Relaxed)
    )
}

#[derive(Clone)]
pub struct Snapshot {
    pub core: PathBuf,
    pub config: PathBuf,
    pub working_dir: String,
    pub source_core: PathBuf,
    pub source_config: PathBuf,
    pub config_pending: bool,
}

impl Snapshot {
    pub fn read(service: &str) -> Result<Self, String> {
        let (core, config, working_dir) = scm::read_service_params(service)?;
        let (source_core, source_config, config_pending) = read_service_sources(service)?;
        Ok(Self {
            core: core.into(),
            config: config.into(),
            working_dir,
            source_core: source_core.into(),
            source_config: source_config.into(),
            config_pending,
        })
    }

    pub fn publish(&self, service: &str) -> Result<(), String> {
        scm::write_service_params(
            service,
            &self.core.to_string_lossy(),
            &self.config.to_string_lossy(),
            &self.working_dir,
        )?;
        write_service_sources(
            service,
            &self.source_core.to_string_lossy(),
            &self.source_config.to_string_lossy(),
            self.config_pending,
        )
    }

    pub fn is_protected(&self) -> bool {
        self.is_valid_protected_in(is_fixed_runtime_path, true)
    }

    pub fn is_legacy_protected(&self) -> bool {
        self.is_valid_protected_in(is_legacy_runtime_path, false)
    }

    pub(super) fn has_protected_binaries(&self) -> bool {
        let Ok(root) = protected::Directory::open(false) else {
            return false;
        };
        let Some(parent) = self.core.parent() else {
            return false;
        };
        if !is_fixed_runtime_path(parent, root.path())
            || self.core.file_name().and_then(|name| name.to_str()) != Some("sing-box.exe")
        {
            return false;
        }
        let Ok(directory) = protected::Directory::pin(parent) else {
            return false;
        };
        directory.validate().is_ok()
            && directory.validate_file(&self.core).is_ok()
            && std::fs::read_dir(parent).is_ok_and(|entries| {
                entries.filter_map(Result::ok).all(|entry| {
                    !entry
                        .file_name()
                        .to_string_lossy()
                        .to_ascii_lowercase()
                        .ends_with(".dll")
                        || directory.validate_file(&entry.path()).is_ok()
                })
            })
    }

    fn is_valid_protected_in(
        &self,
        matcher: fn(&Path, &Path) -> bool,
        require_fixed_config: bool,
    ) -> bool {
        let Ok(root) = protected::Directory::open(false) else {
            return false;
        };
        let Some(parent) = self.core.parent() else {
            return false;
        };
        if !matcher(parent, root.path())
            || self.config.parent() != Some(parent)
            || self.core.file_name().and_then(|name| name.to_str()) != Some("sing-box.exe")
            || (require_fixed_config
                && !self
                    .config
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.eq_ignore_ascii_case(CONFIG_FILE_NAME)))
        {
            return false;
        }
        let Ok(directory) = protected::Directory::pin(parent) else {
            return false;
        };
        directory.validate().is_ok()
            && directory.validate_file(&self.core).is_ok()
            && directory.validate_file(&self.config).is_ok()
            && std::fs::read_dir(parent).is_ok_and(|entries| {
                entries.filter_map(Result::ok).all(|entry| {
                    !entry
                        .file_name()
                        .to_string_lossy()
                        .to_ascii_lowercase()
                        .ends_with(".dll")
                        || directory.validate_file(&entry.path()).is_ok()
                })
            })
    }

    pub fn plan_rollback(&self) -> Result<SnapshotPlan, String> {
        let mut plan = self.plan_refresh_with_config(&self.config)?;
        plan.source_config = self.source_config.clone();
        plan.config_pending = self.config_pending;
        Ok(plan)
    }

    pub fn plan_refresh_config(&self) -> Result<SnapshotPlan, String> {
        if self.config_pending {
            return self.plan_refresh_with_config(&self.source_config);
        }
        if self.is_protected() {
            let config_bytes = read_config_with_fallback(&self.source_config, Some(&self.config))?;
            return Ok(SnapshotPlan {
                binaries: BinaryUpdate::KeepExisting,
                config_bytes,
                working_dir: self.working_dir.clone(),
                source_core: self.source_core.clone(),
                source_config: self.source_config.clone(),
                config_pending: false,
            });
        }
        if self.has_protected_binaries() {
            let fallback = self
                .core
                .parent()
                .filter(|parent| self.config.parent() == Some(*parent))
                .and_then(|parent| protected::Directory::pin(parent).ok())
                .filter(|directory| directory.validate_file(&self.config).is_ok())
                .map(|_| self.config.as_path());
            let config_bytes = read_config_with_fallback(&self.source_config, fallback)?;
            return Ok(SnapshotPlan {
                binaries: BinaryUpdate::KeepExisting,
                config_bytes,
                working_dir: self.working_dir.clone(),
                source_core: self.source_core.clone(),
                source_config: self.source_config.clone(),
                config_pending: false,
            });
        }
        if self.is_legacy_protected() {
            let files = read_core_files(&self.core)?;
            let config_bytes = read_config_with_fallback(&self.source_config, Some(&self.config))?;
            return Ok(SnapshotPlan {
                binaries: BinaryUpdate::Replace(files),
                config_bytes,
                working_dir: self.working_dir.clone(),
                source_core: self.source_core.clone(),
                source_config: self.source_config.clone(),
                config_pending: false,
            });
        }
        let config = if self.config != self.source_config
            && !self.source_config.exists()
            && self.config.is_file()
        {
            &self.config
        } else {
            &self.source_config
        };
        SnapshotPlan::capture(&self.source_core, config, &self.working_dir)
    }

    pub fn plan_refresh_with_config(&self, config: &Path) -> Result<SnapshotPlan, String> {
        if self.is_protected() || self.has_protected_binaries() {
            require_regular_source(config)?;
            let config_bytes =
                std::fs::read(config).map_err(|e| format!("读取源配置失败: {e}"))?;
            return Ok(SnapshotPlan {
                binaries: BinaryUpdate::KeepExisting,
                config_bytes,
                working_dir: self.working_dir.clone(),
                source_core: self.source_core.clone(),
                source_config: config.to_path_buf(),
                config_pending: false,
            });
        }
        if self.is_legacy_protected() {
            require_regular_source(config)?;
            let files = read_core_files(&self.core)?;
            let config_bytes =
                std::fs::read(config).map_err(|e| format!("读取源配置失败: {e}"))?;
            return Ok(SnapshotPlan {
                binaries: BinaryUpdate::Replace(files),
                config_bytes,
                working_dir: self.working_dir.clone(),
                source_core: self.source_core.clone(),
                source_config: config.to_path_buf(),
                config_pending: false,
            });
        }
        SnapshotPlan::capture(&self.source_core, config, &self.working_dir)
    }
}

pub enum BinaryUpdate {
    KeepExisting,
    Replace(Vec<(String, Vec<u8>)>),
}

pub struct SnapshotPlan {
    pub binaries: BinaryUpdate,
    pub config_bytes: Vec<u8>,
    pub working_dir: String,
    pub source_core: PathBuf,
    pub source_config: PathBuf,
    pub config_pending: bool,
}

impl SnapshotPlan {
    pub fn capture(core: &Path, config: &Path, working_dir: &str) -> Result<Self, String> {
        let _directory = protected::Directory::pin(core.parent().ok_or("源核心目录无效")?)?;
        require_regular_source(core)?;
        require_regular_source(config)?;
        let files = read_core_files(core)?;
        let config_bytes = std::fs::read(config).map_err(|e| format!("读取源配置失败: {e}"))?;
        let working_dir = if working_dir.trim().is_empty() {
            config
                .parent()
                .ok_or("源配置目录无效")?
                .to_string_lossy()
                .to_string()
        } else {
            working_dir.to_string()
        };
        Ok(Self {
            binaries: BinaryUpdate::Replace(files),
            config_bytes,
            working_dir,
            source_core: core.to_path_buf(),
            source_config: config.to_path_buf(),
            config_pending: false,
        })
    }

    pub fn for_update(current: &Snapshot, files: &[(String, Vec<u8>)]) -> Result<Self, String> {
        let fallback = (!current.config_pending && (current.is_protected() || current.is_legacy_protected()))
            .then_some(current.config.as_path());
        let config_bytes = read_config_with_fallback(&current.source_config, fallback)?;
        Ok(Self {
            binaries: BinaryUpdate::Replace(files.to_vec()),
            config_bytes,
            working_dir: current.working_dir.clone(),
            source_core: current.source_core.clone(),
            source_config: current.source_config.clone(),
            config_pending: false,
        })
    }

    pub fn check_before_stop(&self) -> Result<(), String> {
        self.check_config()?
    }

    pub fn check_config(&self) -> Result<Result<(), String>, String> {
        let root = protected::Directory::open(true)?;
        let runtime = root.path().join(RUNTIME_DIR_NAME);
        let work_dir = if self.working_dir.trim().is_empty() {
            runtime.as_path()
        } else {
            Path::new(self.working_dir.trim())
        };
        let check = |dir: &protected::Directory| {
            let executable = dir.path().join("sing-box.exe");
            dir.validate()?;
            dir.validate_file(&executable)?;
            singboard_service::wrapper::check_config(
                &executable,
                work_dir,
                &self.config_bytes,
                &|| false,
            )
        };
        match &self.binaries {
            BinaryUpdate::KeepExisting => check(&protected::Directory::pin(&runtime)?),
            BinaryUpdate::Replace(files) => {
                validate_binary_files(files)?;
                let staged = root.create_child(&unique_name(".singboard-check"))?;
                let path = staged.path().to_path_buf();
                let result = files
                    .iter()
                    .try_for_each(|(name, bytes)| staged.write_new(name, bytes).map(|_| ()))
                    .and_then(|_| check(&staged));
                drop(staged);
                remove_dir_retry(&path);
                result
            }
        }
    }

    pub fn apply(
        &self,
        previous: Option<&Snapshot>,
        transaction: &mut Option<AppliedSnapshot>,
    ) -> Result<Snapshot, String> {
        let root = protected::Directory::open(true)?;
        let runtime_dir = root.open_or_create_child(RUNTIME_DIR_NAME)?;
        let storage = ProtectedStorage(&runtime_dir);
        stage_plan(
            transaction,
            &storage,
            Some(root.path().to_path_buf()),
            self,
            previous,
            FILE_LOCK_ATTEMPTS,
            FILE_LOCK_RETRY_DELAY,
        )
    }
}

struct FileReplacement {
    destination: PathBuf,
    backup: Option<PathBuf>,
}

struct StagedFile(Option<PathBuf>);

impl StagedFile {
    fn new(path: PathBuf) -> Self {
        Self(Some(path))
    }

    fn path(&self) -> &Path {
        self.0.as_deref().unwrap()
    }

    fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for StagedFile {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

pub struct AppliedSnapshot {
    snapshot: Snapshot,
    runtime_dir: PathBuf,
    root_dir: Option<PathBuf>,
    previous_config: Option<PathBuf>,
    replacements: Vec<FileReplacement>,
    retry_attempts: usize,
    retry_delay: Duration,
    finished: bool,
}

impl AppliedSnapshot {
    pub fn snapshot(&self) -> &Snapshot {
        &self.snapshot
    }

    pub fn commit(mut self) {
        self.finished = true;
        for replacement in &self.replacements {
            if let Some(backup) = &replacement.backup {
                let _ = remove_file_retry(backup, self.retry_attempts, self.retry_delay);
            }
        }
        if let Some(previous_config) = &self.previous_config {
            if previous_config != &self.snapshot.config
                && previous_config.parent() == Some(self.runtime_dir.as_path())
            {
                let _ = remove_file_retry(previous_config, self.retry_attempts, self.retry_delay);
            }
        }
        cleanup_runtime_artifacts(&self.runtime_dir);
        if let Some(root) = &self.root_dir {
            cleanup_legacy_runtime_dirs(root);
        }
    }

    pub fn rollback(mut self) -> Result<(), String> {
        self.restore()
    }

    pub fn abandon_cleanup(mut self) {
        self.finished = true;
    }

    fn restore(&mut self) -> Result<(), String> {
        self.finished = true;
        let mut errors = Vec::new();
        for replacement in self.replacements.iter().rev() {
            let result = (|| {
                remove_file_retry(&replacement.destination, self.retry_attempts, self.retry_delay)?;
                if let Some(backup) = &replacement.backup {
                    retry_fs(self.retry_attempts, self.retry_delay, || {
                        std::fs::rename(backup, &replacement.destination)
                    })?;
                }
                Ok::<_, std::io::Error>(())
            })();
            if let Err(error) = result {
                errors.push(format!(
                    "恢复服务运行文件 {} 失败: {error}",
                    replacement.destination.display()
                ));
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    }
}

impl Drop for AppliedSnapshot {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self.restore();
        }
    }
}

trait RuntimeStorage {
    fn dir(&self) -> &Path;
    fn write_binary_temp(&self, name: &str, bytes: &[u8]) -> Result<PathBuf, String>;
    fn write_config_file(&self, name: &str, bytes: &[u8]) -> Result<PathBuf, String>;
}

struct ProtectedStorage<'a>(&'a protected::Directory);

impl RuntimeStorage for ProtectedStorage<'_> {
    fn dir(&self) -> &Path {
        self.0.path()
    }

    fn write_binary_temp(&self, name: &str, bytes: &[u8]) -> Result<PathBuf, String> {
        self.0.write_new(name, bytes)
    }

    fn write_config_file(&self, name: &str, bytes: &[u8]) -> Result<PathBuf, String> {
        self.0.write_new_config(name, bytes)
    }
}

#[cfg(test)]
fn apply_plan_in_storage(
    storage: &dyn RuntimeStorage,
    root_dir: Option<PathBuf>,
    plan: &SnapshotPlan,
    previous: Option<&Snapshot>,
    retry_attempts: usize,
    retry_delay: Duration,
) -> Result<AppliedSnapshot, String> {
    let mut transaction = None;
    stage_plan(&mut transaction, storage, root_dir, plan, previous, retry_attempts, retry_delay)?;
    Ok(transaction.unwrap())
}

fn stage_plan(
    transaction: &mut Option<AppliedSnapshot>,
    storage: &dyn RuntimeStorage,
    root_dir: Option<PathBuf>,
    plan: &SnapshotPlan,
    previous: Option<&Snapshot>,
    retry_attempts: usize,
    retry_delay: Duration,
) -> Result<Snapshot, String> {
    let runtime_dir = storage.dir().to_path_buf();
    let core_path = runtime_dir.join("sing-box.exe");
    let applied = transaction.insert(AppliedSnapshot {
        snapshot: Snapshot {
            core: core_path.clone(),
            config: PathBuf::new(),
            working_dir: plan.working_dir.clone(),
            source_core: plan.source_core.clone(),
            source_config: plan.source_config.clone(),
            config_pending: plan.config_pending,
        },
        runtime_dir: runtime_dir.clone(),
        root_dir,
        previous_config: previous.map(|item| item.config.clone()),
        replacements: Vec::new(),
        retry_attempts,
        retry_delay,
        finished: false,
    });

    match &plan.binaries {
        BinaryUpdate::KeepExisting => {
            if !is_regular_file(&core_path)? {
                applied.finished = true;
                return Err("受保护运行目录缺少 sing-box.exe".into());
            }
        }
        BinaryUpdate::Replace(files) => {
            let normalized_names = validate_binary_files(files)?;
            let obsolete_dlls = collect_obsolete_dlls(&runtime_dir, &normalized_names)?;
            for (name, bytes) in files {
                let destination = runtime_dir.join(name);
                let had_old = check_existing_regular_file(&destination)?;
                let mut staged = StagedFile::new(
                    storage.write_binary_temp(&unique_name(STAGED_PREFIX), bytes)?,
                );
                let backup = if had_old {
                    let backup = runtime_dir.join(unique_name(BACKUP_PREFIX));
                    if let Err(error) = retry_fs(retry_attempts, retry_delay, || {
                        std::fs::rename(&destination, &backup)
                    }) {
                        drop(staged);
                        return Err(format!("备份服务运行文件 {} 失败: {error}", destination.display()));
                    }
                    Some(backup)
                } else {
                    None
                };
                applied.replacements.push(FileReplacement {
                    destination: destination.clone(),
                    backup,
                });
                if let Err(error) = retry_fs(retry_attempts, retry_delay, || {
                    std::fs::rename(staged.path(), &destination)
                }) {
                    drop(staged);
                    return Err(format!("替换服务运行文件 {} 失败: {error}", destination.display()));
                }
                staged.disarm();
            }
            for obsolete in obsolete_dlls {
                let backup = runtime_dir.join(unique_name(BACKUP_PREFIX));
                if let Err(error) = retry_fs(retry_attempts, retry_delay, || {
                    std::fs::rename(&obsolete, &backup)
                }) {
                    return Err(format!("清理旧核心依赖 {} 失败: {error}", obsolete.display()));
                }
                applied.replacements.push(FileReplacement {
                    destination: obsolete,
                    backup: Some(backup),
                });
            }
        }
    }

    let config_dest = runtime_dir.join(CONFIG_FILE_NAME);
    let had_old_config = match check_existing_regular_file(&config_dest) {
        Ok(exists) => exists,
        Err(error) => return Err(error),
    };
    let mut staged_config = match storage
        .write_config_file(&unique_name(STAGED_PREFIX), &plan.config_bytes)
    {
        Ok(path) => StagedFile::new(path),
        Err(error) => return Err(error),
    };
    let config_backup = if had_old_config {
        let backup = runtime_dir.join(unique_name(BACKUP_PREFIX));
        if let Err(error) = retry_fs(retry_attempts, retry_delay, || {
            std::fs::rename(&config_dest, &backup)
        }) {
            drop(staged_config);
            return Err(format!("备份服务运行配置 {} 失败: {error}", config_dest.display()));
        }
        Some(backup)
    } else {
        None
    };
    applied.replacements.push(FileReplacement {
        destination: config_dest.clone(),
        backup: config_backup,
    });
    if let Err(error) = retry_fs(retry_attempts, retry_delay, || {
        std::fs::rename(staged_config.path(), &config_dest)
    }) {
        drop(staged_config);
        return Err(format!("替换服务运行配置 {} 失败: {error}", config_dest.display()));
    }
    staged_config.disarm();
    applied.snapshot.config = config_dest;
    Ok(applied.snapshot.clone())
}

fn validate_binary_files(files: &[(String, Vec<u8>)]) -> Result<HashSet<String>, String> {
    let mut names = HashSet::new();
    let mut has_core = false;
    for (name, _) in files {
        if name.is_empty()
            || name.ends_with(['.', ' '])
            || name.chars().any(|c| {
                c.is_control() || matches!(c, '/' | '\\' | ':' | '"' | '<' | '>' | '|' | '?' | '*')
            })
        {
            return Err("服务运行文件名称无效".into());
        }
        let lower = name.to_ascii_lowercase();
        if lower == "sing-box.exe" {
            has_core = true;
        } else if !lower.ends_with(".dll") {
            return Err("服务运行文件名称无效".into());
        }
        if !names.insert(lower) {
            return Err("服务运行文件包含重复项".into());
        }
    }
    if !has_core {
        return Err("服务运行文件缺少 sing-box.exe".into());
    }
    Ok(names)
}

fn collect_obsolete_dlls(
    runtime_dir: &Path,
    keep_names: &HashSet<String>,
) -> Result<Vec<PathBuf>, String> {
    let mut obsolete = Vec::new();
    let entries = match std::fs::read_dir(runtime_dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(obsolete),
        Err(error) => return Err(format!("读取服务运行目录失败: {error}")),
    };
    for entry in entries {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name().to_string_lossy().to_string();
        let lower = name.to_ascii_lowercase();
        if lower.ends_with(".dll") && !keep_names.contains(&lower) {
            let path = entry.path();
            if check_existing_regular_file(&path)? {
                obsolete.push(path);
            }
        }
    }
    Ok(obsolete)
}

fn check_existing_regular_file(path: &Path) -> Result<bool, String> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) => {
            if !metadata.is_file() || metadata.file_attributes() & 0x400 != 0 {
                return Err(format!("服务运行文件不能是目录或重解析点: {}", path.display()));
            }
            Ok(true)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(format!("读取服务运行文件信息失败: {error}")),
    }
}

fn is_regular_file(path: &Path) -> Result<bool, String> {
    check_existing_regular_file(path)
}

pub(super) fn retry_fs<T>(
    attempts: usize,
    delay: Duration,
    mut op: impl FnMut() -> std::io::Result<T>,
) -> std::io::Result<T> {
    let attempts = attempts.max(1);
    let mut last_error = None;
    for attempt in 0..attempts {
        if attempt > 0 && !delay.is_zero() {
            std::thread::sleep(delay);
        }
        match op() {
            Ok(value) => return Ok(value),
            Err(error) => last_error = Some(error),
        }
    }
    Err(last_error.unwrap())
}

fn remove_file_retry(path: &Path, attempts: usize, delay: Duration) -> std::io::Result<()> {
    if path.as_os_str().is_empty() {
        return Ok(());
    }
    retry_fs(attempts, delay, || match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    })
}

fn cleanup_runtime_artifacts(runtime_dir: &Path) {
    let Ok(entries) = std::fs::read_dir(runtime_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        let lower = name.to_ascii_lowercase();
        let is_temp = name.starts_with(STAGED_PREFIX)
            || name.starts_with(BACKUP_PREFIX)
            || name.starts_with(DAEMON_TEMP_PREFIX);
        let is_legacy_config = lower.starts_with("config-") && lower.ends_with(".json");
        if is_temp || is_legacy_config {
            if let Ok(meta) = std::fs::symlink_metadata(&path)
                && meta.is_file()
                && meta.file_attributes() & 0x400 == 0
            {
                let _ = std::fs::remove_file(&path);
            }
        }
    }
}

pub fn remove_all_runtimes() {
    let Ok(root) = protected::Directory::open(false) else {
        return;
    };
    remove_runtimes_in_root(root.path());
}

fn remove_runtimes_in_root(root: &Path) {
    let fixed = root.join(RUNTIME_DIR_NAME);
    if let Ok(meta) = std::fs::symlink_metadata(&fixed)
        && meta.is_dir()
        && meta.file_attributes() & 0x400 == 0
    {
        remove_dir_retry(&fixed);
    }
    cleanup_legacy_runtime_dirs(root);
}

fn cleanup_legacy_runtime_dirs(root: &Path) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if is_legacy_runtime_path(&path, root) {
            if let Ok(meta) = std::fs::symlink_metadata(&path)
                && meta.is_dir()
                && meta.file_attributes() & 0x400 == 0
            {
                remove_dir_retry(&path);
            }
        }
    }
}

fn remove_dir_retry(path: &Path) {
    for attempt in 0..5 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(200));
        }
        if std::fs::remove_dir_all(path).is_ok() || !path.exists() {
            break;
        }
    }
}

fn is_fixed_runtime_path(path: &Path, root: &Path) -> bool {
    path.parent() == Some(root)
        && path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.eq_ignore_ascii_case(RUNTIME_DIR_NAME))
}

fn is_legacy_runtime_path(path: &Path, root: &Path) -> bool {
    path.parent() == Some(root)
        && path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| {
                name.strip_prefix("runtime-").is_some_and(|value| {
                    let parts: Vec<_> = value.split('-').collect();
                    parts.len() == 3
                        && parts.iter().all(|part| {
                            !part.is_empty() && part.chars().all(|c| c.is_ascii_digit())
                        })
                })
            })
}

pub(super) fn read_core_files(core: &Path) -> Result<Vec<(String, Vec<u8>)>, String> {
    core_file_paths(core)?
        .into_iter()
        .map(|(name, path)| {
            let bytes = std::fs::read(&path).map_err(|e| format!("读取核心失败: {e}"))?;
            Ok((name, bytes))
        })
        .collect()
}

pub(super) fn core_file_paths(core: &Path) -> Result<Vec<(String, PathBuf)>, String> {
    let parent = core.parent().ok_or("核心目录无效")?;
    require_regular_source(core)?;
    let mut files = vec![("sing-box.exe".to_string(), core.to_path_buf())];
    for entry in std::fs::read_dir(parent).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name().to_string_lossy().to_string();
        let path = entry.path();
        if name.to_ascii_lowercase().ends_with(".dll") {
            let meta = std::fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
            if !meta.is_file() || meta.file_attributes() & 0x400 != 0 {
                return Err(format!("核心依赖不能是目录或重解析点: {}", path.display()));
            }
            files.push((name, path));
        }
    }
    Ok(files)
}

pub(super) fn require_regular_source(path: &Path) -> Result<(), String> {
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.to_string()),
    };
    if !metadata.is_file() || metadata.file_attributes() & 0x400 != 0 {
        return Err("核心源文件不能是目录或重解析点".into());
    }
    Ok(())
}

pub(super) fn normalized_source_path(path: &Path) -> Result<PathBuf, String> {
    let parent = path.parent().ok_or("源核心目录无效")?;
    let name = path.file_name().ok_or("源核心文件名无效")?;
    Ok(std::fs::canonicalize(parent)
        .map_err(|e| e.to_string())?
        .join(name))
}

fn read_config_with_fallback(
    source_config: &Path,
    protected_fallback: Option<&Path>,
) -> Result<Vec<u8>, String> {
    require_regular_source(source_config)?;
    match std::fs::read(source_config) {
        Ok(bytes) => Ok(bytes),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if let Some(fallback) = protected_fallback {
                std::fs::read(fallback).map_err(|e| format!("读取运行配置副本失败: {e}"))
            } else {
                Err(format!("读取源配置失败: {error}"))
            }
        }
        Err(error) => Err(format!("读取源配置失败: {error}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::os::windows::fs::OpenOptionsExt;

    struct TempStorage(PathBuf);

    impl RuntimeStorage for TempStorage {
        fn dir(&self) -> &Path {
            &self.0
        }

        fn write_binary_temp(&self, name: &str, bytes: &[u8]) -> Result<PathBuf, String> {
            let path = self.0.join(name);
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
                .map_err(|e| e.to_string())?;
            file.write_all(bytes)
                .and_then(|_| file.sync_all())
                .map_err(|e| e.to_string())?;
            Ok(path)
        }

        fn write_config_file(&self, name: &str, bytes: &[u8]) -> Result<PathBuf, String> {
            self.write_binary_temp(name, bytes)
        }
    }

    fn plan_replace(files: Vec<(String, Vec<u8>)>, config: &[u8]) -> SnapshotPlan {
        SnapshotPlan {
            binaries: BinaryUpdate::Replace(files),
            config_bytes: config.to_vec(),
            working_dir: r"C:\work".into(),
            source_core: PathBuf::from(r"C:\src\sing-box.exe"),
            source_config: PathBuf::from(r"C:\src\config.json"),
            config_pending: false,
        }
    }

    #[test]
    fn rollback_keeps_the_running_config_across_layouts() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.json");
        std::fs::write(&source, b"new").unwrap();
        for (folder, file) in [("runtime", "config-old.json"), ("runtime-12-345-0", "config.json")] {
            let runtime = dir.path().join(folder);
            std::fs::create_dir(&runtime).unwrap();
            let core = runtime.join("sing-box.exe");
            let config = runtime.join(file);
            std::fs::write(&core, b"old-core").unwrap();
            std::fs::write(&config, b"running").unwrap();
            let snapshot = Snapshot {
                core: core.clone(),
                source_core: core,
                config,
                source_config: source.clone(),
                config_pending: false,
                working_dir: dir.path().to_string_lossy().into_owned(),
            };
            let plan = snapshot.plan_rollback().unwrap();
            assert_eq!(plan.config_bytes, b"running");
            assert_eq!(plan.source_config, source);
            let pending = Snapshot { config_pending: true, source_config: dir.path().join("missing.json"), ..snapshot };
            assert!(pending.plan_refresh_config().is_err());
            assert!(SnapshotPlan::for_update(&pending, &[]).is_err());
            let rollback = pending.plan_rollback().unwrap();
            assert!(rollback.config_pending);
            assert_eq!(rollback.config_bytes, b"running");
        }
    }

    #[test]
    fn distinguishes_fixed_and_legacy_runtime_paths() {
        let root = Path::new(r"C:\Program Files\singboard-service");
        assert!(is_fixed_runtime_path(&root.join("runtime"), root));
        assert!(is_fixed_runtime_path(&root.join("RUNTIME"), root));
        assert!(!is_fixed_runtime_path(&root.join("runtime-12-345-0"), root));
        assert!(!is_fixed_runtime_path(
            &root.join("runtime").join("child"),
            root
        ));
        assert!(!is_fixed_runtime_path(
            Path::new(r"C:\Users\Public\runtime"),
            root
        ));

        assert!(is_legacy_runtime_path(&root.join("runtime-12-345-0"), root));
        assert!(!is_legacy_runtime_path(&root.join("runtime"), root));
        assert!(!is_legacy_runtime_path(
            &root.join("runtime-12-345-0").join("child"),
            root
        ));
        assert!(!is_legacy_runtime_path(
            Path::new(r"C:\Users\Public\runtime-12-345-0"),
            root
        ));
        assert!(!is_legacy_runtime_path(
            &root.join("runtime-user-files"),
            root
        ));
        assert!(!is_legacy_runtime_path(&root.join("runtime-"), root));
    }

    #[test]
    fn missing_source_config_falls_back_to_protected_snapshot_config() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing.json");
        let existing = dir.path().join("source.json");
        let snapshot_cfg = dir.path().join("runtime-config.json");
        std::fs::write(&existing, b"{\"from\":\"source\"}").unwrap();
        std::fs::write(&snapshot_cfg, b"{\"from\":\"snapshot\"}").unwrap();

        assert_eq!(
            read_config_with_fallback(&existing, Some(&snapshot_cfg)).unwrap(),
            b"{\"from\":\"source\"}"
        );
        assert_eq!(
            read_config_with_fallback(&missing, Some(&snapshot_cfg)).unwrap(),
            b"{\"from\":\"snapshot\"}"
        );
        assert!(read_config_with_fallback(&missing, None).is_err());
    }

    #[test]
    fn replaces_binaries_in_place_removes_obsolete_dlls_and_cleans_legacy_dirs() {
        let root = tempfile::tempdir().unwrap();
        let runtime_dir = root.path().join(RUNTIME_DIR_NAME);
        let legacy_dir = root.path().join("runtime-12-345-0");
        std::fs::create_dir(&runtime_dir).unwrap();
        std::fs::create_dir(&legacy_dir).unwrap();
        std::fs::write(legacy_dir.join("sing-box.exe"), b"legacy").unwrap();
        let old_config = runtime_dir.join("config-1-2-0.json");
        std::fs::write(runtime_dir.join("sing-box.exe"), b"old core").unwrap();
        std::fs::write(runtime_dir.join("keep.dll"), b"old keep").unwrap();
        std::fs::write(runtime_dir.join("obsolete.dll"), b"old obsolete").unwrap();
        std::fs::write(&old_config, b"{\"v\":1}").unwrap();

        let previous = Snapshot {
            core: runtime_dir.join("sing-box.exe"),
            config: old_config.clone(),
            working_dir: r"C:\work".into(),
            source_core: PathBuf::from(r"C:\src\sing-box.exe"),
            source_config: PathBuf::from(r"C:\src\config.json"),
            config_pending: false,
        };
        let plan = plan_replace(
            vec![
                ("sing-box.exe".into(), b"new core".to_vec()),
                ("keep.dll".into(), b"new keep".to_vec()),
                ("added.dll".into(), b"new added".to_vec()),
            ],
            b"{\"v\":2}",
        );
        let storage = TempStorage(runtime_dir.clone());
        let applied = apply_plan_in_storage(
            &storage,
            Some(root.path().to_path_buf()),
            &plan,
            Some(&previous),
            3,
            Duration::from_millis(5),
        )
        .unwrap();
        let new_config = applied.snapshot().config.clone();
        applied.commit();

        assert_eq!(std::fs::read(runtime_dir.join("sing-box.exe")).unwrap(), b"new core");
        assert_eq!(std::fs::read(runtime_dir.join("keep.dll")).unwrap(), b"new keep");
        assert_eq!(std::fs::read(runtime_dir.join("added.dll")).unwrap(), b"new added");
        assert!(!runtime_dir.join("obsolete.dll").exists());
        assert!(!old_config.exists());
        assert_eq!(new_config, runtime_dir.join(CONFIG_FILE_NAME));
        assert_eq!(std::fs::read(&new_config).unwrap(), b"{\"v\":2}");
        assert!(!legacy_dir.exists());
        assert!(std::fs::read_dir(&runtime_dir).unwrap().all(|entry| {
            let name = entry.unwrap().file_name().to_string_lossy().to_string();
            !name.starts_with(STAGED_PREFIX) && !name.starts_with(BACKUP_PREFIX)
        }));
    }

    #[test]
    fn rollback_restores_replaced_and_obsolete_files_and_previous_config() {
        let root = tempfile::tempdir().unwrap();
        let runtime_dir = root.path().join(RUNTIME_DIR_NAME);
        std::fs::create_dir(&runtime_dir).unwrap();
        let old_config = runtime_dir.join(CONFIG_FILE_NAME);
        std::fs::write(runtime_dir.join("sing-box.exe"), b"old core").unwrap();
        std::fs::write(runtime_dir.join("obsolete.dll"), b"old obsolete").unwrap();
        std::fs::write(&old_config, b"{\"v\":1}").unwrap();

        let previous = Snapshot {
            core: runtime_dir.join("sing-box.exe"),
            config: old_config.clone(),
            working_dir: r"C:\work".into(),
            source_core: PathBuf::from(r"C:\src\sing-box.exe"),
            source_config: PathBuf::from(r"C:\src\config.json"),
            config_pending: false,
        };
        let plan = plan_replace(
            vec![
                ("sing-box.exe".into(), b"new core".to_vec()),
                ("added.dll".into(), b"new added".to_vec()),
            ],
            b"{\"v\":2}",
        );
        let storage = TempStorage(runtime_dir.clone());
        let applied = apply_plan_in_storage(
            &storage,
            Some(root.path().to_path_buf()),
            &plan,
            Some(&previous),
            3,
            Duration::from_millis(5),
        )
        .unwrap();
        assert_eq!(applied.snapshot().config, old_config);
        assert_eq!(std::fs::read(&old_config).unwrap(), b"{\"v\":2}");
        applied.rollback().unwrap();

        assert_eq!(std::fs::read(runtime_dir.join("sing-box.exe")).unwrap(), b"old core");
        assert_eq!(
            std::fs::read(runtime_dir.join("obsolete.dll")).unwrap(),
            b"old obsolete"
        );
        assert!(!runtime_dir.join("added.dll").exists());
        assert_eq!(std::fs::read(&old_config).unwrap(), b"{\"v\":1}");
    }

    #[test]
    fn locked_dll_fails_after_retries_and_rolls_back_already_replaced_core() {
        let root = tempfile::tempdir().unwrap();
        let runtime_dir = root.path().join(RUNTIME_DIR_NAME);
        std::fs::create_dir(&runtime_dir).unwrap();
        let core = runtime_dir.join("sing-box.exe");
        let dll = runtime_dir.join("libcronet.dll");
        std::fs::write(&core, b"old core").unwrap();
        std::fs::write(&dll, b"old dll").unwrap();
        let locked = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&dll)
            .unwrap();

        let plan = plan_replace(
            vec![
                ("sing-box.exe".into(), b"new core".to_vec()),
                ("libcronet.dll".into(), b"new dll".to_vec()),
            ],
            b"{}",
        );
        let storage = TempStorage(runtime_dir.clone());
        let result = apply_plan_in_storage(
            &storage,
            None,
            &plan,
            None,
            3,
            Duration::from_millis(5),
        );
        assert!(result.is_err());
        assert_eq!(std::fs::read(&core).unwrap(), b"old core");
        assert_eq!(std::fs::read(&dll).unwrap(), b"old dll");
        drop(locked);
    }

    #[test]
    fn keep_existing_only_rotates_config_without_touching_core_binary() {
        let root = tempfile::tempdir().unwrap();
        let runtime_dir = root.path().join(RUNTIME_DIR_NAME);
        std::fs::create_dir(&runtime_dir).unwrap();
        let core = runtime_dir.join("sing-box.exe");
        let old_config = runtime_dir.join("config-1-2-0.json");
        std::fs::write(&core, b"existing core").unwrap();
        std::fs::write(&old_config, b"{\"v\":1}").unwrap();
        let locked_core = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&core)
            .unwrap();

        let previous = Snapshot {
            core: core.clone(),
            config: old_config.clone(),
            working_dir: r"C:\work".into(),
            source_core: PathBuf::from(r"C:\src\sing-box.exe"),
            source_config: PathBuf::from(r"C:\src\config.json"),
            config_pending: false,
        };
        let plan = SnapshotPlan {
            binaries: BinaryUpdate::KeepExisting,
            config_bytes: b"{\"v\":2}".to_vec(),
            working_dir: r"C:\work".into(),
            source_core: PathBuf::from(r"C:\src\sing-box.exe"),
            source_config: PathBuf::from(r"C:\src\config.json"),
            config_pending: false,
        };
        let storage = TempStorage(runtime_dir.clone());
        let applied = apply_plan_in_storage(
            &storage,
            Some(root.path().to_path_buf()),
            &plan,
            Some(&previous),
            3,
            Duration::from_millis(5),
        )
        .unwrap();
        let new_config = applied.snapshot().config.clone();
        applied.commit();

        assert_eq!(std::fs::read(&core).unwrap(), b"existing core");
        assert!(!old_config.exists());
        assert_eq!(std::fs::read(&new_config).unwrap(), b"{\"v\":2}");
        drop(locked_core);
    }

    #[test]
    fn remove_runtimes_cleans_fixed_and_legacy_without_touching_other_files() {
        let root = tempfile::tempdir().unwrap();
        let fixed = root.path().join(RUNTIME_DIR_NAME);
        let legacy = root.path().join("runtime-12-345-0");
        let helper = root.path().join("singboard.service");
        std::fs::create_dir(&fixed).unwrap();
        std::fs::create_dir(&legacy).unwrap();
        std::fs::write(fixed.join("sing-box.exe"), b"core").unwrap();
        std::fs::write(legacy.join("sing-box.exe"), b"old").unwrap();
        std::fs::write(&helper, b"helper").unwrap();

        remove_runtimes_in_root(root.path());

        assert!(!fixed.exists());
        assert!(!legacy.exists());
        assert!(helper.is_file());
    }

    #[test]
    fn transient_lock_succeeds_after_retry() {
        let root = tempfile::tempdir().unwrap();
        let runtime_dir = root.path().join(RUNTIME_DIR_NAME);
        std::fs::create_dir(&runtime_dir).unwrap();
        let core = runtime_dir.join("sing-box.exe");
        std::fs::write(&core, b"old core").unwrap();
        let locked = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&core)
            .unwrap();
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(40));
            drop(locked);
        });

        let plan = plan_replace(vec![("sing-box.exe".into(), b"new core".to_vec())], b"{}");
        let storage = TempStorage(runtime_dir.clone());
        let applied = apply_plan_in_storage(
            &storage,
            None,
            &plan,
            None,
            6,
            Duration::from_millis(25),
        )
        .unwrap();
        applied.commit();
        releaser.join().unwrap();

        assert_eq!(std::fs::read(&core).unwrap(), b"new core");
    }

    #[test]
    fn dropping_uncommitted_applied_snapshot_restores_previous_files() {
        let root = tempfile::tempdir().unwrap();
        let runtime_dir = root.path().join(RUNTIME_DIR_NAME);
        std::fs::create_dir(&runtime_dir).unwrap();
        let core = runtime_dir.join("sing-box.exe");
        std::fs::write(&core, b"old core").unwrap();

        let plan = plan_replace(
            vec![
                ("sing-box.exe".into(), b"new core".to_vec()),
                ("added.dll".into(), b"new dll".to_vec()),
            ],
            b"{}",
        );
        let storage = TempStorage(runtime_dir.clone());
        let new_config = {
            let applied = apply_plan_in_storage(
                &storage,
                None,
                &plan,
                None,
                3,
                Duration::from_millis(5),
            )
            .unwrap();
            applied.snapshot().config.clone()
        };

        assert_eq!(std::fs::read(&core).unwrap(), b"old core");
        assert!(!runtime_dir.join("added.dll").exists());
        assert!(!new_config.exists());
    }

    #[test]
    fn rejects_invalid_or_duplicate_runtime_binary_names() {
        assert!(validate_binary_files(&[("libcronet.dll".into(), b"x".to_vec())]).is_err());
        assert!(
            validate_binary_files(&[
                ("sing-box.exe".into(), b"x".to_vec()),
                ("../evil.dll".into(), b"y".to_vec()),
            ])
            .is_err()
        );
        assert!(
            validate_binary_files(&[
                ("sing-box.exe".into(), b"x".to_vec()),
                ("lib.dll".into(), b"y".to_vec()),
                ("LIB.DLL".into(), b"z".to_vec()),
            ])
            .is_err()
        );
    }

    #[test]
    fn commit_preserves_fixed_config_updated_by_daemon_and_cleans_legacy_configs() {
        let root = tempfile::tempdir().unwrap();
        let runtime_dir = root.path().join(RUNTIME_DIR_NAME);
        std::fs::create_dir(&runtime_dir).unwrap();
        let core = runtime_dir.join("sing-box.exe");
        let old_config = runtime_dir.join("config-1-2-0.json");
        let extra_legacy = runtime_dir.join("config-99999-1-0.json");
        let stray_temp = runtime_dir.join(".singboard-backup-stale");
        let stray_daemon_temp = runtime_dir.join(".singboard-config-1-2-0.tmp");
        std::fs::write(&core, b"core").unwrap();
        std::fs::write(&old_config, b"{\"v\":1}").unwrap();
        std::fs::write(&extra_legacy, b"{\"v\":0}").unwrap();
        std::fs::write(&stray_temp, b"stale").unwrap();
        std::fs::write(&stray_daemon_temp, b"stale").unwrap();

        let previous = Snapshot {
            core: core.clone(),
            config: old_config.clone(),
            working_dir: r"C:\work".into(),
            source_core: PathBuf::from(r"C:\src\sing-box.exe"),
            source_config: PathBuf::from(r"C:\src\config.json"),
            config_pending: false,
        };
        let plan = SnapshotPlan {
            binaries: BinaryUpdate::KeepExisting,
            config_bytes: b"{\"v\":2}".to_vec(),
            working_dir: r"C:\work".into(),
            source_core: PathBuf::from(r"C:\src\sing-box.exe"),
            source_config: PathBuf::from(r"C:\src\config.json"),
            config_pending: false,
        };
        let storage = TempStorage(runtime_dir.clone());
        let applied = apply_plan_in_storage(
            &storage,
            Some(root.path().to_path_buf()),
            &plan,
            Some(&previous),
            3,
            Duration::from_millis(5),
        )
        .unwrap();
        let fixed_config = applied.snapshot().config.clone();
        assert_eq!(fixed_config, runtime_dir.join(CONFIG_FILE_NAME));
        std::fs::write(&fixed_config, b"{\"v\":3}").unwrap();

        applied.commit();

        assert_eq!(std::fs::read(&fixed_config).unwrap(), b"{\"v\":3}");
        assert!(!old_config.exists());
        assert!(!extra_legacy.exists());
        assert!(!stray_temp.exists());
        assert!(!stray_daemon_temp.exists());
    }

    #[test]
    fn locked_replacement_blocks_publication_and_restart() {
        let root = tempfile::tempdir().unwrap();
        let storage = TempStorage(root.path().into());
        let core = root.path().join("sing-box.exe");
        std::fs::write(&core, b"old").unwrap();
        let plan = plan_replace(vec![("sing-box.exe".into(), b"new".to_vec())], b"{}");
        let tx = apply_plan_in_storage(&storage, None, &plan, None, 1, Duration::ZERO).unwrap();
        let lock = std::fs::OpenOptions::new().read(true).share_mode(1).open(&core).unwrap();
        let mut restarted = false;
        let result = super::super::runtime::restore_runtime(Some(tx), || {
            restarted = true;
            Ok(())
        });
        assert!(result.is_err());
        assert!(!restarted);
        drop(lock);
        assert_eq!(std::fs::read(&core).unwrap(), b"new");
    }
}
