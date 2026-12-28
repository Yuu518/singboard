use serde::Serialize;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::root::{self, SERVICE_HOME, quote};

const SERVICE_SCRIPT: &str = include_str!("../../../scripts/service.sh");
const BOOT_SCRIPT: &str = include_str!("../../../scripts/boot.sh");
const BOOT_HOOK_DIR: &str = "/data/adb/service.d";
const BOOT_HOOK: &str = "/data/adb/service.d/singboard.sh";
const PAUSED_BOOT: &str = "/data/adb/singboard/boot.paused";
const CLOCK_TICKS: f64 = 100.0;
const QUICK_TIMEOUT: Duration = Duration::from_secs(10);
const STOP_TIMEOUT: Duration = Duration::from_secs(60);
const STOP_POLL: Duration = Duration::from_millis(250);
const STOP_QUERY_RETRIES: u32 = 3;
const START_VERIFY_DELAYS_MS: [u64; 2] = [250, 350];

static RUNTIME_OPERATION: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub(crate) async fn runtime_operation() -> tokio::sync::MutexGuard<'static, ()> {
    RUNTIME_OPERATION.lock().await
}

static LAST_CPU_SAMPLE: Mutex<Option<CpuSample>> = Mutex::new(None);

#[derive(Clone, Copy, PartialEq, Debug)]
struct CpuSample {
    pid: u32,
    cpu_seconds: f64,
    uptime: f64,
}

fn script_path() -> String {
    format!("{SERVICE_HOME}/singboard.sh")
}

fn env_path() -> String {
    format!("{SERVICE_HOME}/service.env")
}

fn lf(text: &str) -> String {
    text.replace("\r\n", "\n")
}

#[derive(Serialize, Default, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ServiceStatus {
    pub(crate) state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pid: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    uptime_seconds: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cpu_percent: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    memory_bytes: Option<u64>,
}

fn with_state(state: &str) -> ServiceStatus {
    ServiceStatus {
        state: state.into(),
        ..Default::default()
    }
}

fn cpu_percent(previous: Option<CpuSample>, current: CpuSample, cpus: f64) -> Option<f64> {
    let previous = previous.filter(|p| p.pid == current.pid)?;
    let wall = current.uptime - previous.uptime;
    let used = current.cpu_seconds - previous.cpu_seconds;
    if wall <= 0.0 || used < 0.0 {
        return None;
    }
    Some((used / wall / cpus.max(1.0) * 100.0).clamp(0.0, 100.0))
}

fn parse_status(output: &str, previous: Option<CpuSample>) -> (ServiceStatus, Option<CpuSample>) {
    let fields: Vec<&str> = output.split_whitespace().collect();
    match fields.first().copied() {
        Some("running") => {
            let number = |i: usize| fields.get(i).and_then(|v| v.parse::<f64>().ok());
            let pid = fields.get(1).and_then(|v| v.parse::<u32>().ok());
            let uptime_seconds = match (number(2), number(3)) {
                (Some(start), Some(now)) if now >= start / CLOCK_TICKS => {
                    Some((now - start / CLOCK_TICKS) as u64)
                }
                _ => None,
            };
            let sample = match (pid, number(3), number(4), number(5)) {
                (Some(pid), Some(uptime), Some(utime), Some(stime)) => Some(CpuSample {
                    pid,
                    cpu_seconds: (utime + stime) / CLOCK_TICKS,
                    uptime,
                }),
                _ => None,
            };
            let cpu = sample.and_then(|s| cpu_percent(previous, s, number(7).unwrap_or(1.0)));
            let status = ServiceStatus {
                state: "running".into(),
                pid,
                uptime_seconds,
                cpu_percent: cpu,
                memory_bytes: number(6).filter(|kb| *kb > 0.0).map(|kb| (kb * 1024.0) as u64),
            };
            (status, sample)
        }
        Some("stopped") => (with_state("stopped"), None),
        Some("not_installed") => (with_state("not_installed"), None),
        _ => (with_state("unknown"), None),
    }
}

fn action_script(action: &str) -> String {
    format!(
        "[ -f {s} ] || {{ echo '服务未安装'; exit 1; }}\nsh {s} {action}",
        s = quote(&script_path())
    )
}

async fn run_action(action: &str) -> Result<String, String> {
    root::run_async(action_script(action)).await
}

pub(crate) async fn query_status() -> Result<ServiceStatus, String> {
    let script = script_path();
    let output = root::run_async_within(
        format!(
            "if [ -f {s} ]; then sh {s} status; else echo not_installed; fi",
            s = quote(&script)
        ),
        QUICK_TIMEOUT,
    )
    .await?;
    let mut last = LAST_CPU_SAMPLE.lock().map_err(|_| "状态缓存异常".to_string())?;
    let (status, sample) = parse_status(&output, *last);
    *last = sample;
    Ok(status)
}

fn extract_startup_error(log: &str) -> Option<String> {
    let mut fallback = None;
    for line in log.lines().rev() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let is_wrapper_meta = trimmed.starts_with('[')
            && (trimmed.contains("] starting ")
                || trimmed.contains("] started pid ")
                || trimmed.contains("] stopping pid ")
                || trimmed.contains("] stopped pid "));
        if is_wrapper_meta {
            continue;
        }
        if fallback.is_none() {
            fallback = Some(trimmed.to_string());
        }
        let lower = trimmed.to_ascii_lowercase();
        if lower.contains("fatal") || lower.contains("error") {
            return Some(trimmed.to_string());
        }
    }
    fallback
}

pub(crate) async fn start() -> Result<(), String> {
    run_action("start").await?;
    for delay_ms in START_VERIFY_DELAYS_MS {
        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
        if let Ok(status) = query_status().await {
            if status.state == "stopped" {
                let log = service_error_log().await.unwrap_or_default();
                return Err(match extract_startup_error(&log) {
                    Some(detail) => format!("核心启动失败：{detail}"),
                    None => "核心启动后立即退出，请检查配置文件或服务日志".into(),
                });
            }
        }
    }
    Ok(())
}

pub(crate) async fn stop() -> Result<(), String> {
    let _ = sync_component().await;
    root::run_async_within(action_script("signal"), QUICK_TIMEOUT).await?;
    let deadline = Instant::now() + STOP_TIMEOUT;
    let mut failures = 0;
    loop {
        let failure = match query_status().await {
            Ok(status) if status.state == "running" => None,
            Ok(status) if status.state == "unknown" => Some("无法获取核心状态".to_string()),
            Ok(_) => return Ok(()),
            Err(e) => Some(e),
        };
        match failure {
            Some(e) => {
                failures += 1;
                if failures >= STOP_QUERY_RETRIES {
                    return Err(e);
                }
            }
            None => failures = 0,
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "sing-box 在 {} 秒内仍未退出；为保持网络规则一致，未强制结束",
                STOP_TIMEOUT.as_secs()
            ));
        }
        tokio::time::sleep(STOP_POLL).await;
    }
}

pub async fn service_status() -> Result<ServiceStatus, String> {
    if !root::enabled() {
        return Ok(with_state("unknown"));
    }
    query_status().await
}

pub async fn service_start() -> Result<(), String> {
    start().await
}

pub async fn service_stop() -> Result<(), String> {
    stop().await
}

pub async fn service_restart() -> Result<(), String> {
    stop().await?;
    start().await
}

fn env_content(core: &str, config: &str, working_dir: &str) -> String {
    format!(
        "CORE={}\nCONFIG={}\nWORKDIR={}\n",
        quote(core),
        quote(config),
        quote(working_dir),
    )
}

fn write_file_script(path: &str, content: &str, mode: &str) -> String {
    let body = if content.ends_with('\n') {
        content.to_string()
    } else {
        format!("{content}\n")
    };
    format!(
        "tmp={p}.tmp.$$\ncat > \"$tmp\" <<'__SINGBOARD_SCRIPT__'\n{body}__SINGBOARD_SCRIPT__\nchmod {mode} \"$tmp\"\nmv -f \"$tmp\" {p}\n",
        p = quote(path),
    )
}

fn boot_hook_script() -> String {
    format!(
        "mkdir -p {dir}\n{write}",
        dir = quote(BOOT_HOOK_DIR),
        write = write_file_script(BOOT_HOOK, &lf(BOOT_SCRIPT), "755")
    )
}

fn pause_boot_script(hook: &str, paused: &str) -> String {
    let hook = quote(hook);
    let paused = quote(paused);
    format!("set -e\nif [ -f {hook} ]; then mv -f {hook} {paused}; echo moved; fi\n")
}

fn undo_pause_script(hook: &str, paused: &str) -> String {
    format!("mv -f {} {}", quote(paused), quote(hook))
}

async fn pause_boot_for_install() -> Result<bool, String> {
    Ok(root::run_async(pause_boot_script(BOOT_HOOK, PAUSED_BOOT)).await?.trim() == "moved")
}

pub(crate) async fn save_selection(
    pending: bool,
    require_idle: bool,
    save: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    let moved = pending && pause_boot_for_install().await?;
    let result = if pending && require_idle {
        confirm_selection_idle().await.and_then(|_| save())
    } else {
        save()
    };
    if moved && let Err(error) = &result {
        root::run_async(undo_pause_script(BOOT_HOOK, PAUSED_BOOT))
            .await.map_err(|e| format!("{error}，恢复原开机启动失败：{e}"))?;
    }
    result
}

fn prepare_boot_script(paused: &str, hook_script: &str) -> String {
    format!("if [ -f {} ]; then\n{hook_script}\nfi\n", quote(paused))
}

fn resume_boot_script(paused: &str, hook_script: &str) -> String {
    format!("set -e\n{}rm -f {}\n", prepare_boot_script(paused, hook_script), quote(paused))
}

fn commit_registration(home: &str, paused: &str) -> String {
    format!("set -e\nrm -f {paused}\nrm -f {home}/singboard.sh.previous {home}/service.env.previous\n",
        paused = quote(paused), home = quote(home))
}

fn check_install_state(state: &str) -> Result<(), String> {
    match state {
        "stopped" | "not_installed" => Ok(()),
        _ => Err("请先停止核心再修改服务路径".into()),
    }
}

fn boot_barrier(home: &str) -> String {
    format!("if [ -d {home} ]; then ( flock -n 8 ) 8>{home}/.boot.lock || {{ echo '开机任务正在启动核心，请稍后重试'; exit 1; }}; fi\n", home = quote(home))
}

async fn confirm_selection_idle() -> Result<(), String> {
    root::run_async(boot_barrier(SERVICE_HOME)).await?;
    check_install_state(&query_status().await?.state)
}

pub(crate) async fn save_detected(
    pending: bool,
    registration: Option<&crate::commands::config::Runtime>,
    save: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    if let Some(runtime) = registration {
        service_install(runtime, save).await
    } else {
        save_selection(pending, true, save).await
    }
}

fn registration_backup(home: &str) -> String {
    format!(
        "set -e\nmkdir -p {home}/run {home}/logs\ncd {home}\n{barrier}if [ -f singboard.sh ]; then [ \"$(sh ./singboard.sh status)\" = stopped ] || {{ echo '请先停止核心再修改服务路径'; exit 1; }}; fi\nfor f in service.env singboard.sh; do rm -f \"$f.previous\"; if [ -f \"$f\" ]; then cp -p \"$f\" \"$f.previous\"; fi; done",
        home = quote(home), barrier = boot_barrier(home)
    )
}

fn restore_registration(home: &str) -> String {
    format!("set -e\ncd {}\nfor f in service.env singboard.sh; do if [ -f \"$f.previous\" ]; then mv -f \"$f.previous\" \"$f\"; else rm -f \"$f\"; fi; done", quote(home))
}

pub(crate) async fn service_install(
    runtime: &crate::commands::config::Runtime,
    save: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    let working_dir = runtime.dir.trim().trim_end_matches('/');
    let core = runtime.core.trim();
    let config = runtime.config.trim();
    if [working_dir, core, config].iter().any(|p| !p.starts_with('/') || p.chars().any(char::is_control)) {
        return Err("无效的服务路径".into());
    }
    crate::commands::config::validate_target(core)?;
    check_install_state(&query_status().await?.state)?;
    let mut script = format!(
        "set -e\n[ -f {core} ] || {{ echo '找不到核心文件'; exit 1; }}\n[ -f {config} ] || {{ echo '找不到配置文件'; exit 1; }}\n",
        core = quote(core),
        config = quote(config),
    );
    script.push_str(&write_file_script(&script_path(), &lf(SERVICE_SCRIPT), "755"));
    script.push_str(&write_file_script(&env_path(), &env_content(core, config, working_dir), "600"));
    script.push_str(&prepare_boot_script(PAUSED_BOOT, &boot_hook_script()));
    let moved = pause_boot_for_install().await?;
    let restore_hook = |error: String| async move {
        if moved && let Err(e) = root::run_async(undo_pause_script(BOOT_HOOK, PAUSED_BOOT)).await {
            return format!("{error}，恢复原开机启动失败：{e}");
        }
        error
    };
    if let Err(error) = root::run_async(registration_backup(SERVICE_HOME)).await {
        return Err(restore_hook(error).await);
    }
    if let Err(error) = root::run_async(script).await.and_then(|_| save()) {
        if let Err(e) = root::run_async(restore_registration(SERVICE_HOME)).await {
            return Err(format!("{error}，恢复原服务登记失败：{e}"));
        }
        if !moved {
            root::run_async(format!("if [ -f {} ]; then rm -f {}; fi", quote(PAUSED_BOOT), quote(BOOT_HOOK)))
                .await.map_err(|e| format!("{error}，撤销开机入口失败：{e}"))?;
        }
        return Err(restore_hook(error).await);
    }
    root::run_async(commit_registration(SERVICE_HOME, PAUSED_BOOT)).await.map(|_| ())
}

fn recover_registration(home: &str, expected: &str) -> String {
    format!("set -e\ncd {home}\nif [ \"$(cat service.env 2>/dev/null)\" != {expected} ]; then\n[ -f singboard.sh.previous ] && [ \"$(cat service.env.previous 2>/dev/null)\" = {expected} ] || {{ echo '服务登记与已保存目录不一致，请重新识别工作目录'; exit 1; }}\n{restore}\nfi",
        home = quote(home), expected = quote(expected.trim_end()), restore = restore_registration("."))
}

pub async fn service_component_sync(prefs: &crate::settings::Settings) -> Result<String, String> {
    let pending = prefs.root_install_pending;
    let paused = !pending && service_boot_paused().await;
    if pending {
        pause_boot_for_install().await?;
    } else if paused {
        let saved = crate::commands::config::Runtime::from_settings(prefs)?;
        let expected = env_content(&saved.core, &saved.config, saved.dir.trim_end_matches('/'));
        root::run_async(recover_registration(SERVICE_HOME, &expected)).await?;
    }
    let outcome = sync_component().await?;
    if paused && outcome != "not_installed" {
        root::run_async(resume_boot_script(PAUSED_BOOT, &boot_hook_script())).await?;
        root::run_async(commit_registration(SERVICE_HOME, PAUSED_BOOT)).await?;
        return Ok("updated".into());
    }
    Ok(outcome)
}

async fn sync_component() -> Result<String, String> {
    if !root::enabled() {
        return Ok("not_installed".into());
    }
    let script = script_path();
    let installed = root::run_async(format!(
        "[ -f {s} ] || {{ echo __missing__; exit 0; }}\ncat {s}",
        s = quote(&script)
    ))
    .await?;
    if installed.trim() == "__missing__" {
        return Ok("not_installed".into());
    }
    let expected = lf(SERVICE_SCRIPT);
    let expected_boot = lf(BOOT_SCRIPT);
    let installed_boot = root::run_async(format!(
        "[ -f {hook} ] || {{ echo __absent__; exit 0; }}\ncat {hook}",
        hook = quote(BOOT_HOOK)
    ))
    .await?;
    let service_current = installed.trim() == expected.trim();
    let boot_present = installed_boot.trim() != "__absent__";
    let boot_current = !boot_present || installed_boot.trim() == expected_boot.trim();
    if service_current && boot_current {
        return Ok("ok".into());
    }
    let mut update = String::from("set -e\n");
    if !service_current {
        update.push_str(&write_file_script(&script, &expected, "755"));
    }
    if !boot_current {
        update.push_str(&write_file_script(BOOT_HOOK, &expected_boot, "755"));
    }
    root::run_async(update).await?;
    Ok("updated".into())
}

pub async fn service_error_log() -> Result<String, String> {
    run_action("log").await.or_else(|_| Ok(String::new()))
}

pub async fn service_boot_hook_exists() -> bool {
    if !root::enabled() {
        return false;
    }
    root::run_async(format!("[ -f {} ]", quote(BOOT_HOOK)))
        .await
        .is_ok()
}

pub async fn service_boot_paused() -> bool {
    root::run_async(format!("[ -f {} ]", quote(PAUSED_BOOT))).await.is_ok()
}

pub async fn service_create_boot_hook() -> Result<(), String> {
    root::run_async(format!(
        "set -e\n[ -f {s} ] || {{ echo '服务未安装'; exit 1; }}\n{hook}\nrm -f {paused}",
        s = quote(&script_path()),
        hook = boot_hook_script(),
        paused = quote(PAUSED_BOOT)
    ))
    .await
    .map(|_| ())
}

pub async fn service_delete_boot_hook() -> Result<(), String> {
    root::run_async(format!("rm -f {} {}", quote(BOOT_HOOK), quote(PAUSED_BOOT)))
        .await
        .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn running_status_reports_uptime_memory_and_cpu_between_samples() {
        let (first, sample) = parse_status("running 1234 50000 1000.50 300 100 20480 8", None);
        assert_eq!(first.state, "running");
        assert_eq!(first.pid, Some(1234));
        assert_eq!(first.uptime_seconds, Some(500));
        assert_eq!(first.memory_bytes, Some(20480 * 1024));
        assert_eq!(first.cpu_percent, None);

        let (second, _) = parse_status("running 1234 50000 1002.50 460 100 20480 8", sample);
        let cpu = second.cpu_percent.unwrap();
        assert!((cpu - 10.0).abs() < 1e-9, "cpu was {cpu}");
    }

    #[test]
    fn cpu_is_not_reported_across_a_restarted_process() {
        let (_, sample) = parse_status("running 1 0 10 100 0 1 1", None);
        let (status, _) = parse_status("running 2 0 12 100 0 1 1", sample);
        assert_eq!(status.cpu_percent, None);
    }

    #[test]
    fn detecting_a_directory_cannot_stop_or_reconfigure_a_running_service() {
        assert!(check_install_state("running").is_err());
        assert!(check_install_state("unknown").is_err());
        assert!(check_install_state("stopped").is_ok());
        assert!(check_install_state("not_installed").is_ok());
    }

    #[test]
    fn unknown_output_maps_to_unknown_state() {
        assert_eq!(parse_status("", None).0.state, "unknown");
        assert_eq!(parse_status("stopped", None).0.state, "stopped");
        assert_eq!(parse_status("not_installed", None).0.state, "not_installed");
    }

    #[test]
    fn env_keeps_core_logging_to_the_core_config() {
        let env = env_content("/w/bin/sing-box", "/w/config.json", "/w");
        assert_eq!(env, "CORE='/w/bin/sing-box'\nCONFIG='/w/config.json'\nWORKDIR='/w'\n");
    }

    #[test]
    fn startup_error_extraction_skips_wrapper_lines_and_prefers_fatal_detail() {
        let log = "\
[2026-12-04 11:00:00] starting /data/adb/sing-box/sing-box run -c /data/adb/sing-box/config.json -D /data/adb/sing-box
[2026-12-04 11:00:00] started pid 4201
FATAL[0000] decode config: invalid character '}' looking for beginning of object key string
some trailing hint";
        assert_eq!(
            extract_startup_error(log).as_deref(),
            Some("FATAL[0000] decode config: invalid character '}' looking for beginning of object key string")
        );
        assert_eq!(
            extract_startup_error("[2026-12-04 11:00:00] started pid 4201\n"),
            None
        );
    }

    #[test]
    fn service_script_does_not_redirect_proc_directly_into_tr() {
        let script = lf(SERVICE_SCRIPT);
        assert!(script.contains("cat \"/proc/$pid/cmdline\" 2>/dev/null | tr '\\0' ' '"));
        assert!(!script.contains("tr '\\0' ' ' < \"/proc/"));
    }

    #[test]
    fn pending_install_suspends_existing_boot_until_registration() {
        let dir = tempfile::tempdir().unwrap();
        let run = |script: String| std::process::Command::new(root::test_shell())
            .current_dir(dir.path()).args(["-c", &script]).status();
        let hook = dir.path().join("boot.sh");
        let paused = dir.path().join("boot.paused");
        let pause = || run(pause_boot_script("boot.sh", "boot.paused"));
        let resume = || run(resume_boot_script("boot.paused", "echo new > boot.sh"));
        let result = resume().unwrap();
        assert!(result.success());
        assert!(!hook.exists());
        std::fs::write(&hook, "old").unwrap();
        assert!(pause().unwrap().success());
        assert!(pause().unwrap().success());
        assert!(!hook.exists());
        assert!(paused.exists());
        assert!(resume().unwrap().success());
        assert_eq!(std::fs::read_to_string(hook).unwrap().trim(), "new");
        assert!(!paused.exists());
    }

    #[tokio::test]
    async fn registration_and_start_cannot_overlap() {
        assert_eq!(save_detected(false, None, || Err("save".into())).await, Err("save".into()));
        let active = runtime_operation().await;
        let next = tokio::spawn(async { runtime_operation().await });
        tokio::task::yield_now().await;
        assert!(!next.is_finished());
        drop(active);
        drop(tokio::time::timeout(Duration::from_secs(2), next).await.unwrap().unwrap());
    }

    #[test]
    fn in_flight_boot_rechecks_the_hook_before_launch() {
        for cancel in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let script = lf(BOOT_SCRIPT)
                .replace(SERVICE_HOME, "home")
                .replace(BOOT_HOOK, "boot.sh");
            std::fs::create_dir(dir.path().join("home")).unwrap();
            std::fs::write(dir.path().join("boot.sh"), script).unwrap();
            std::fs::write(dir.path().join("home/service.env"), "WORKDIR=home\n").unwrap();
            std::fs::write(dir.path().join("home/singboard.sh"),
                "case \"$1\" in start) touch started;; status) echo 'running 1';; esac\n").unwrap();
            let cancel = if cancel { "mv boot.sh home/boot.paused" } else { ":" };
            let driver = format!("flock() {{ :; }}\ngetprop() {{ echo 1; }}\nsleep() {{ if [ \"$1\" = 2 ]; then {cancel}; touch home/sing-box home/config.json; fi; }}\n. ./boot.sh\nwait");
            let result = std::process::Command::new(root::test_shell()).current_dir(dir.path())
                .args(["-c", &driver]).status().unwrap();
            assert!(result.success());
            assert_eq!(dir.path().join("started").exists(), cancel == ":");
        }
    }

    #[test]
    fn failed_selection_only_undoes_its_own_pause() {
        for previous in ["enabled", "paused", "off"] {
            let dir = tempfile::tempdir().unwrap();
            if previous != "off" {
                std::fs::write(dir.path().join(if previous == "enabled" { "hook" } else { "paused" }), "original").unwrap();
            }
            let run = |script: String| std::process::Command::new(root::test_shell()).current_dir(dir.path())
                .args(["-c", &script]).output().unwrap();
            let result = run(pause_boot_script("hook", "paused"));
            assert!(result.status.success());
            if String::from_utf8_lossy(&result.stdout).trim() == "moved" {
                assert!(run(undo_pause_script("hook", "paused")).status.success());
            }
            assert_eq!(dir.path().join("hook").exists(), previous == "enabled");
            assert_eq!(dir.path().join("paused").exists(), previous == "paused");
        }
    }

    #[test]
    fn registration_rechecks_boot_and_restores_both_files_after_save_failure() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let run = |script: String| std::process::Command::new(root::test_shell()).current_dir(home)
            .args(["-c", &script]).output().unwrap().status.success();
        let register = |busy: bool| format!("flock() {{ return {}; }}\n{}", u8::from(busy), registration_backup("."));
        assert!(!run(register(true)));
        std::fs::write(home.join("singboard.sh"), "echo running 10\n").unwrap();
        assert!(!run(register(false)));
        std::fs::write(home.join("singboard.sh"), "echo stopped\n").unwrap();
        std::fs::write(home.join("service.env"), "CORE=A\n").unwrap();
        assert!(run(register(false)));
        std::fs::write(home.join("service.env"), "CORE=B\n").unwrap();
        std::fs::write(home.join("singboard.sh"), "echo new\n").unwrap();
        assert!(run(restore_registration(".")));
        assert_eq!(std::fs::read_to_string(home.join("service.env")).unwrap(), "CORE=A\n");
        assert_eq!(std::fs::read_to_string(home.join("singboard.sh")).unwrap(), "echo stopped\n");
    }

    #[test]
    fn stale_boot_directory_does_not_block_the_next_boot_or_registration() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir_all(home.join(".boot-start")).unwrap();
        let script = lf(BOOT_SCRIPT).replace(SERVICE_HOME, "home").replace(BOOT_HOOK, "boot.sh");
        std::fs::write(dir.path().join("boot.sh"), script).unwrap();
        std::fs::write(home.join("service.env"), "WORKDIR=home\n").unwrap();
        std::fs::write(home.join("singboard.sh"),
            "case \"$1\" in start) touch started;; status) echo 'running 1';; esac\n").unwrap();
        let driver = "getprop() { echo 1; }\nsleep() { :; }\nflock() { :; }\ntouch home/sing-box home/config.json\n. ./boot.sh\nwait";
        assert!(std::process::Command::new(root::test_shell()).current_dir(dir.path())
            .args(["-c", driver]).status().unwrap().success());
        assert!(dir.path().join("started").exists());
        std::fs::write(home.join("singboard.sh"), "echo stopped\n").unwrap();
        let register = format!("flock() {{ :; }}\n{}", registration_backup("."));
        assert!(std::process::Command::new(root::test_shell()).current_dir(&home)
            .args(["-c", &register]).status().unwrap().success());
    }

    #[test]
    fn registration_cannot_commit_before_the_paused_hook_is_writable() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let run = |script: String| std::process::Command::new(root::test_shell()).current_dir(home)
            .args(["-c", &script]).output().unwrap().status.success();
        std::fs::write(home.join("boot.paused"), "old").unwrap();
        std::fs::write(home.join("service.env"), "CORE=A\n").unwrap();
        std::fs::write(home.join("invalid"), "file").unwrap();
        assert!(run(format!("flock() {{ :; }}\n{}", registration_backup("."))));
        let prepare = prepare_boot_script("boot.paused", &write_file_script("invalid/hook", "new", "755"));
        assert!(!run(format!("set -e\necho CORE=B > service.env\n{prepare}")));
        assert!(run(restore_registration(".")));
        assert_eq!(std::fs::read_to_string(home.join("service.env")).unwrap(), "CORE=A\n");
        assert!(home.join("boot.paused").exists());
        let prepare = prepare_boot_script("boot.paused", "echo new > boot.sh");
        assert!(run(format!("set -e\n{prepare}")));
        assert!(home.join("boot.paused").exists());
        assert!(run(commit_registration(".", "boot.paused")));
        assert!(!home.join("boot.paused").exists());
        assert!(home.join("boot.sh").exists());
    }

    #[test]
    fn interrupted_registration_only_restores_the_saved_directory() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let run = |expected| std::process::Command::new(root::test_shell()).current_dir(home)
            .args(["-c", &recover_registration(".", expected)]).output().unwrap().status.success();
        std::fs::write(home.join("service.env"), "CORE=B\n").unwrap();
        std::fs::write(home.join("service.env.previous"), "CORE=A\n").unwrap();
        std::fs::write(home.join("singboard.sh.previous"), "old").unwrap();
        assert!(!run("CORE=C\n"));
        assert!(run("CORE=B\n"));
        assert_eq!(std::fs::read_to_string(home.join("service.env")).unwrap(), "CORE=B\n");
        assert!(run("CORE=A\n"));
        assert_eq!(std::fs::read_to_string(home.join("service.env")).unwrap(), "CORE=A\n");
        assert_eq!(std::fs::read_to_string(home.join("singboard.sh")).unwrap(), "old");
    }
}
