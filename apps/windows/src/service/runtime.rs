pub use super::snapshot::{Snapshot, SnapshotPlan, remove_all_runtimes, unique_name};
use super::snapshot::{
    AppliedSnapshot, normalized_source_path, read_core_files, require_regular_source,
};
use super::source_files::SourceFiles;
use super::{helper, install, protected, scm};
use serde::{Deserialize, Serialize};
use singboard_service::control::CoreLifecycleState;
use std::path::Path;

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub enum CoreSync {
    ToService { stop_core: bool },
    ToSource,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct UpdateReport {
    pub restarted: bool,
    pub blocked: Option<String>,
    pub warnings: Vec<String>,
}

pub fn apply_update(
    user_sid: &str,
    service: &str,
    target: &Path,
    files: &[(String, Vec<u8>)],
    stop_core: bool,
    progress: &impl Fn(&str),
) -> Result<UpdateReport, String> {
    if scm::query_service_status(service)?.state == "not_installed" {
        progress("replace");
        let previous = std::fs::read(target).ok();
        SourceFiles::replace(target, files)?.commit();
        return Ok(UpdateReport {
            warnings: save_previous_core(target, previous.as_deref())
                .err()
                .into_iter()
                .collect(),
            ..Default::default()
        });
    }
    let current = Snapshot::read(service)?;
    let _target_directory = protected::Directory::pin(target.parent().ok_or("核心目标目录无效")?)?;
    require_regular_source(target)?;
    let source = normalized_source_path(&current.source_core)?;
    let resolved_target = normalized_source_path(target)?;
    if !source
        .to_string_lossy()
        .eq_ignore_ascii_case(&resolved_target.to_string_lossy())
    {
        return Err("所选核心路径与已安装服务的源路径不一致，请先重新安装服务".into());
    }
    install_core(user_sid, service, current, files, Some(target), stop_core, progress)
}

pub fn sync_core(
    user_sid: &str,
    service: &str,
    direction: CoreSync,
    expected: &[(String, String)],
    progress: &impl Fn(&str),
) -> Result<UpdateReport, String> {
    let current = Snapshot::read(service)?;
    let _source_directory =
        protected::Directory::pin(current.source_core.parent().ok_or("源核心目录无效")?)?;
    if let CoreSync::ToService { stop_core } = direction {
        let files = verified_files(read_core_files(&current.source_core)?, expected)?;
        return install_core(user_sid, service, current, &files, None, stop_core, progress);
    }
    if !current.has_protected_binaries() {
        return Err("服务运行目录中的核心无效，请改用工作目录的核心".into());
    }
    let files = verified_files(read_core_files(&current.core)?, expected)?;
    progress("replace");
    SourceFiles::replace(&current.source_core, &files)?.commit();
    Ok(UpdateReport::default())
}

fn verified_files(
    files: Vec<(String, Vec<u8>)>,
    expected: &[(String, String)],
) -> Result<Vec<(String, Vec<u8>)>, String> {
    use sha2::{Digest, Sha256};
    let unchanged = files.len() == expected.len()
        && files.iter().all(|(name, bytes)| {
            let hash = format!("{:x}", Sha256::digest(bytes));
            expected
                .iter()
                .any(|(other, known)| other == name && known.eq_ignore_ascii_case(&hash))
        });
    if unchanged {
        Ok(files)
    } else {
        Err("核心文件在确认后已发生变化，请重新检查".into())
    }
}

fn save_previous_core(target: &Path, previous: Option<&[u8]>) -> Result<(), String> {
    match previous {
        Some(bytes) => SourceFiles::save_backup(target, bytes)
            .map_err(|error| format!("旧核心备份失败：{error}")),
        None => Ok(()),
    }
}

fn install_core(
    user_sid: &str,
    service: &str,
    current: Snapshot,
    files: &[(String, Vec<u8>)],
    target: Option<&Path>,
    stop_core: bool,
    progress: &impl Fn(&str),
) -> Result<UpdateReport, String> {
    let status = scm::query_service_status(service)?;
    let _source_directory =
        protected::Directory::pin(current.source_core.parent().ok_or("源核心目录无效")?)?;
    require_regular_source(&current.source_core)?;
    let plan = SnapshotPlan::for_update(&current, files)?;
    let daemon_live = install::daemon_status(service);
    let was_running = match &daemon_live {
        Some(live) => matches!(
            live.core_state,
            CoreLifecycleState::Running | CoreLifecycleState::Starting
        ),
        None => matches!(status.state.as_str(), "running" | "starting"),
    };
    let start = was_running && !stop_core;
    progress("check");
    let check = plan.check_config()?;
    let mut warnings: Vec<String> =
        match crate::commands::update::accept_config_check(check, was_running, stop_core) {
            Ok(notice) => notice.into_iter().collect(),
            Err(reason) => {
                return Ok(UpdateReport {
                    blocked: Some(reason),
                    ..Default::default()
                });
            }
        };
    let previous_core = (!start)
        .then(|| std::fs::read(&current.core).ok())
        .flatten();
    progress("replace");
    let daemon_ready =
        daemon_live.is_some() && helper::sync_needed(service)? == helper::SyncNeed::UpToDate;
    let previous = if daemon_ready {
        install::stop_core(service)?;
        current
    } else {
        let baseline_plan = current.plan_refresh_config()?;
        if matches!(status.state.as_str(), "running" | "starting" | "stopping") {
            scm::stop_service(service)?;
        }
        if let Err(error) =
            super::managed::configure(service, &baseline_plan, user_sid, false, None)
        {
            if was_running {
                let _ = install::start_core_via_daemon(service);
            }
            return Err(error);
        }
        Snapshot::read(service)?
    };
    let mut steps = ServiceUpdate {
        service,
        plan: &plan,
        previous,
        was_running,
        files,
        target,
        applied: None,
    };
    warnings.extend(run_update(&mut steps, start, progress)?);
    if let Err(error) = save_previous_core(&steps.previous.source_core, previous_core.as_deref()) {
        warnings.push(error);
    }
    Ok(UpdateReport {
        restarted: start,
        blocked: None,
        warnings,
    })
}

trait UpdateSteps {
    fn replace_runtime(&mut self) -> Result<(), String>;
    fn start_core(&mut self) -> Result<(), String>;
    fn stop_core(&mut self) -> Result<(), String>;
    fn restore_previous(&mut self) -> Result<(), String>;
    fn keep_runtime(&mut self);
    fn commit_runtime(&mut self);
    fn replace_source(&mut self) -> Result<(), String>;
}

fn run_update(
    steps: &mut dyn UpdateSteps,
    start: bool,
    progress: &dyn Fn(&str),
) -> Result<Option<String>, String> {
    let result = steps.replace_runtime().and_then(|()| {
        if start {
            progress("restart");
            steps.start_core()
        } else {
            Ok(())
        }
    });
    if let Err(error) = result {
        progress("rollback");
        if let Err(stop) = steps.stop_core() {
            steps.keep_runtime();
            return Err(format!(
                "{error}; 停止核心失败，未能恢复服务原核心: {stop}。工作目录中的核心未改动，请重新检查核心更新以确认当前版本"
            ));
        }
        return Err(match steps.restore_previous() {
            Ok(()) => format!("更新失败，已恢复服务原核心，工作目录中的核心未改动: {error}"),
            Err(restore) => format!(
                "{error}; 恢复服务原核心失败: {restore}。工作目录中的核心未改动"
            ),
        });
    }
    steps.commit_runtime();
    Ok(steps.replace_source().err().map(|error| {
        format!("服务已使用新核心，但工作目录中的核心未能同步，可在服务参数中处理：{error}")
    }))
}

struct ServiceUpdate<'a> {
    service: &'a str,
    plan: &'a SnapshotPlan,
    previous: Snapshot,
    was_running: bool,
    files: &'a [(String, Vec<u8>)],
    target: Option<&'a Path>,
    applied: Option<AppliedSnapshot>,
}

impl UpdateSteps for ServiceUpdate<'_> {
    fn replace_runtime(&mut self) -> Result<(), String> {
        let applied = self.plan.apply(Some(&self.previous))?;
        applied.snapshot().publish(self.service)?;
        self.applied = Some(applied);
        Ok(())
    }

    fn start_core(&mut self) -> Result<(), String> {
        install::start_core_via_daemon(self.service)?;
        std::thread::sleep(std::time::Duration::from_secs(2));
        let live = install::daemon_status(self.service)
            .ok_or_else(|| "更新后的守护服务未保持运行".to_string())?;
        if live.core_state != CoreLifecycleState::Running {
            return Err("更新后的核心未保持运行".into());
        }
        Ok(())
    }

    fn stop_core(&mut self) -> Result<(), String> {
        install::stop_core(self.service)
    }

    fn restore_previous(&mut self) -> Result<(), String> {
        let mut errors = Vec::new();
        if let Some(applied) = self.applied.take()
            && let Err(error) = applied.rollback()
        {
            errors.push(error);
        }
        let restarted = self.previous.publish(self.service).and_then(|_| {
            if self.was_running {
                install::start_core_via_daemon(self.service)
            } else {
                Ok(())
            }
        });
        if let Err(error) = restarted {
            errors.push(error);
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    }

    fn keep_runtime(&mut self) {
        if let Some(applied) = self.applied.take() {
            applied.abandon_cleanup();
        }
    }

    fn commit_runtime(&mut self) {
        if let Some(applied) = self.applied.take() {
            applied.commit();
        }
    }

    fn replace_source(&mut self) -> Result<(), String> {
        if let Some(target) = self.target {
            SourceFiles::replace(target, self.files)?.commit();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct FakeUpdate {
        fail: &'static [&'static str],
        calls: Vec<&'static str>,
    }

    impl FakeUpdate {
        fn step(&mut self, name: &'static str) -> Result<(), String> {
            self.calls.push(name);
            if self.fail.contains(&name) {
                Err(format!("{name} failed"))
            } else {
                Ok(())
            }
        }
    }

    impl UpdateSteps for FakeUpdate {
        fn replace_runtime(&mut self) -> Result<(), String> {
            self.step("runtime")
        }
        fn start_core(&mut self) -> Result<(), String> {
            self.step("start")
        }
        fn stop_core(&mut self) -> Result<(), String> {
            self.step("stop")
        }
        fn restore_previous(&mut self) -> Result<(), String> {
            self.step("restore")
        }
        fn keep_runtime(&mut self) {
            self.calls.push("keep");
        }
        fn commit_runtime(&mut self) {
            self.calls.push("commit");
        }
        fn replace_source(&mut self) -> Result<(), String> {
            self.step("source")
        }
    }

    fn run(
        fail: &'static [&'static str],
        start: bool,
    ) -> (Result<Option<String>, String>, Vec<&'static str>) {
        let mut steps = FakeUpdate {
            fail,
            ..Default::default()
        };
        let result = run_update(&mut steps, start, &|_| {});
        (result, steps.calls)
    }

    #[test]
    fn source_core_is_replaced_only_after_the_new_core_is_verified() {
        let (result, calls) = run(&[], true);
        assert_eq!(result.unwrap(), None);
        assert_eq!(calls, ["runtime", "start", "commit", "source"]);

        let (result, calls) = run(&[], false);
        assert_eq!(result.unwrap(), None);
        assert_eq!(calls, ["runtime", "commit", "source"]);
    }

    #[test]
    fn failed_updates_restore_the_service_and_never_touch_the_source_core() {
        let (result, calls) = run(&["start"], true);
        assert!(result.unwrap_err().contains("已恢复服务原核心"));
        assert_eq!(calls, ["runtime", "start", "stop", "restore"]);

        let (result, calls) = run(&["runtime"], true);
        assert!(result.is_err());
        assert_eq!(calls, ["runtime", "stop", "restore"]);

        let (result, calls) = run(&["start", "restore"], true);
        let error = result.unwrap_err();
        assert!(error.contains("start failed") && error.contains("restore failed"));
        assert!(!error.contains("已恢复"));
        assert!(!calls.contains(&"source"));
    }

    #[test]
    fn failing_to_stop_the_new_core_is_not_reported_as_a_rollback() {
        let (result, calls) = run(&["start", "stop"], true);
        let error = result.unwrap_err();
        assert!(error.contains("未能恢复服务原核心"));
        assert_eq!(calls, ["runtime", "start", "stop", "keep"]);
    }

    #[test]
    fn source_failure_keeps_the_verified_core_and_returns_a_warning() {
        let (result, calls) = run(&["source"], true);
        assert!(result.unwrap().unwrap().contains("source failed"));
        assert_eq!(calls, ["runtime", "start", "commit", "source"]);
    }

    #[test]
    fn files_changed_after_confirmation_are_rejected() {
        use sha2::{Digest, Sha256};
        let files = vec![
            ("sing-box.exe".to_string(), b"core".to_vec()),
            ("libcronet.dll".to_string(), b"dll".to_vec()),
        ];
        let expected: Vec<_> = files
            .iter()
            .map(|(name, bytes)| (name.clone(), format!("{:x}", Sha256::digest(bytes))))
            .collect();
        assert!(verified_files(files.clone(), &expected).is_ok());
        assert!(verified_files(files.clone(), &expected[..1]).is_err());
        let mut changed = files;
        changed[1].1 = b"other".to_vec();
        assert!(verified_files(changed, &expected).is_err());
    }
}
