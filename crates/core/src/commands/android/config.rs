use serde::Serialize;
use std::collections::{HashMap, HashSet};

use crate::root::{self, quote};

const SCAN_DEPTH: u32 = 4;
const MAX_CONFIG_CANDIDATES: usize = 64;
const RULE_DIR_NAMES: [&str; 8] = [
    "rules", "rule", "ruleset", "rulesets", "rule-set", "rule-sets", "rule_set", "rule_sets",
];
const NON_BINARY_EXTENSIONS: [&str; 12] = [
    "json", "db", "srs", "log", "txt", "gz", "zip", "tar", "sh", "yaml", "yml", "bak",
];

#[derive(Serialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DetectedRuntimeFiles {
    pub base_dir: String,
    pub singbox_path: Option<String>,
    pub core_install_path: Option<String>,
    pub config_path: Option<String>,
    pub rules_dir: Option<String>,
    pub found: bool,
}

#[derive(Clone, PartialEq)]
pub(crate) struct Runtime {
    pub config: String,
    pub core: String,
    pub dir: String,
}

impl Runtime {
    pub(crate) fn from_settings(prefs: &crate::settings::Settings) -> Result<Self, String> {
        let dir = prefs.working_dir.trim();
        let core = prefs.singbox_path.trim();
        let config = prefs.config_path.trim();
        if [dir, core, config].iter().any(|p| !p.starts_with('/') || p.chars().any(char::is_control)) {
            return Err("请先在设置中识别工作目录".into());
        }
        Ok(Self { config: config.into(), core: core.into(), dir: dir.into() })
    }
}

impl DetectedRuntimeFiles {
    pub(crate) fn save_selection(&self, prefs: &mut crate::settings::Settings) -> Result<(), String> {
        let (core, config) = self.selected_paths()?;
        prefs.working_dir = self.base_dir.clone();
        prefs.singbox_path = core.into();
        prefs.config_path = config.into();
        prefs.root_install_pending = !self.found;
        Ok(())
    }

    pub(crate) fn selected_paths(&self) -> Result<(&str, &str), String> {
        let config = self.config_path.as_deref().ok_or("所选目录中没有找到配置文件")?;
        let core = self.singbox_path.as_deref().or(self.core_install_path.as_deref())
            .ok_or("核心安装路径已被同名目录占用，请重新选择工作目录")?;
        validate_target(core)?;
        Ok((core, config))
    }
}

pub(crate) fn validate_target(path: &str) -> Result<(), String> {
    let path = std::path::Path::new(path);
    if path.starts_with(std::path::Path::new(root::SERVICE_HOME).join(".staging"))
        || path.components().any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err("不能使用更新暂存目录作为核心路径，请重新选择工作目录".into());
    }
    Ok(())
}

fn depth(path: &str) -> usize {
    path.matches('/').count()
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn parent(path: &str) -> &str {
    path.rsplit_once('/').map(|(dir, _)| dir).unwrap_or(".")
}

fn extension(path: &str) -> Option<String> {
    let name = file_name(path);
    name.rsplit_once('.')
        .filter(|(stem, _)| !stem.is_empty())
        .map(|(_, ext)| ext.to_ascii_lowercase())
}

fn in_bin_dir(path: &str) -> bool {
    file_name(parent(path)) == "bin"
}

fn named_like_core(path: &str) -> bool {
    let name = file_name(path).to_ascii_lowercase();
    name.starts_with("sing-box") || name.starts_with("singbox")
}

fn core_candidate(path: &str) -> bool {
    if file_name(path).rsplit_once('.').is_some_and(|(stem, suffix)| {
        (stem.ends_with(".new") || stem.ends_with(".bak")) && suffix.len() == 6
    }) {
        return false;
    }
    let binary_like = extension(path)
        .map(|ext| !NON_BINARY_EXTENSIONS.contains(&ext.as_str()))
        .unwrap_or(true);
    binary_like && (in_bin_dir(path) || named_like_core(path))
}

fn config_candidate(path: &str) -> bool {
    extension(path).as_deref() == Some("json")
}

fn shallowest<'a>(items: impl Iterator<Item = &'a String>) -> Option<&'a String> {
    items.min_by(|a, b| depth(a).cmp(&depth(b)).then_with(|| a.cmp(b)))
}

fn join(base: &str, relative: &str) -> String {
    let relative = relative.trim_start_matches("./");
    if relative.is_empty() || relative == "." {
        base.to_string()
    } else {
        format!("{}/{}", base.trim_end_matches('/'), relative)
    }
}

fn pick(
    base: &str,
    dirs: &[String],
    files: &[String],
    elf: &HashSet<String>,
    configs: &HashSet<String>,
) -> DetectedRuntimeFiles {
    let core = files
        .iter()
        .filter(|f| elf.contains(*f) && validate_target(&join(base, f)).is_ok())
        .min_by_key(|f| {
            (
                !in_bin_dir(f),
                !matches!(file_name(f).to_ascii_lowercase().as_str(), "sing-box" | "singbox"),
                !named_like_core(f),
                depth(f),
                (*f).clone(),
            )
        });

    let config = files
        .iter()
        .filter(|f| configs.contains(*f) || file_name(f) == "config.json")
        .min_by_key(|f| (!configs.contains(*f), file_name(f) != "config.json", depth(f), (*f).clone()));

    let named_dir = |names: &[&str]| {
        names
            .iter()
            .find_map(|name| shallowest(dirs.iter().filter(|d| file_name(d).eq_ignore_ascii_case(name))))
    };

    let rules_dir = named_dir(&RULE_DIR_NAMES).map(|d| join(base, d)).or_else(|| {
        let mut counts: HashMap<&str, usize> = HashMap::new();
        for file in files.iter().filter(|f| extension(f).as_deref() == Some("srs")) {
            *counts.entry(parent(file)).or_default() += 1;
        }
        counts
            .into_iter()
            .max_by(|a, b| a.1.cmp(&b.1).then_with(|| depth(b.0).cmp(&depth(a.0))))
            .map(|(dir, _)| join(base, dir))
    });

    let bin_dir = shallowest(dirs.iter().filter(|d| file_name(d) == "bin"));
    let core_install_path = match (core, bin_dir) {
        (Some(core), _) => join(base, core),
        (None, Some(bin)) => join(base, &format!("{bin}/sing-box")),
        (None, None) => join(base, "sing-box"),
    };

    let core_install_path = (!dirs.iter().any(|d| join(base, d) == core_install_path))
        .then_some(core_install_path);
    let singbox_path = core.map(|f| join(base, f));
    let config_path = config.map(|f| join(base, f));
    DetectedRuntimeFiles {
        base_dir: base.to_string(),
        found: singbox_path.is_some() && config_path.is_some(),
        singbox_path,
        core_install_path,
        config_path,
        rules_dir,
    }
}

fn split_listing(output: &str) -> (Vec<String>, Vec<String>) {
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    for line in output.lines() {
        if let Some(path) = line.strip_prefix("d ") {
            dirs.push(path.to_string());
        } else if let Some(path) = line.strip_prefix("f ") {
            files.push(path.to_string());
        }
    }
    (dirs, files)
}

fn quoted_list<'a>(paths: impl Iterator<Item = &'a String>) -> String {
    paths.map(|p| quote(p)).collect::<Vec<_>>().join(" ")
}

pub async fn detect_runtime_files(base_dir: Option<String>) -> Result<DetectedRuntimeFiles, String> {
    let base = base_dir
        .map(|dir| dir.trim().trim_end_matches('/').to_string())
        .filter(|dir| !dir.is_empty())
        .ok_or("请先填写 sing-box 工作目录")?;
    if !base.starts_with('/') {
        return Err("工作目录需要是绝对路径".into());
    }
    if !root::enabled() {
        return Err("识别工作目录需要启用 root 模式".into());
    }

    let base = root::run_async(format!("cd {} && pwd -P", quote(&base))).await?;
    let base = base.trim_end().to_owned();
    if !base.starts_with('/') || base.chars().any(char::is_control) {
        return Err("无法确认工作目录的实际路径".into());
    }
    validate_target(&base)?;
    let listing = root::run_async(format!(
        "cd {dir} || {{ echo '工作目录不存在: '{dir}; exit 1; }}\nfind . -maxdepth {SCAN_DEPTH} -mindepth 1 -type d 2>/dev/null | sed 's/^/d /'\nfind . -maxdepth {SCAN_DEPTH} -type f 2>/dev/null | sed 's/^/f /'",
        dir = quote(&base)
    ))
    .await?;
    let (mut dirs, mut files) = split_listing(&listing);
    dirs.retain(|path| validate_target(&join(&base, path)).is_ok());
    files.retain(|path| validate_target(&join(&base, path)).is_ok());

    let cores: Vec<&String> = files.iter().filter(|f| core_candidate(f)).collect();
    let jsons: Vec<&String> = files
        .iter()
        .filter(|f| config_candidate(f))
        .take(MAX_CONFIG_CANDIDATES)
        .collect();

    let mut elf = HashSet::new();
    let mut configs = HashSet::new();
    if !cores.is_empty() || !jsons.is_empty() {
        let checks = root::run_async(format!(
            "cd {dir} || exit 1\nfor f in {cores}; do [ \"$(head -c 4 \"$f\" 2>/dev/null | tail -c 3)\" = ELF ] && echo \"elf $f\"; done\nfor f in {jsons}; do grep -q '\"outbounds\"' \"$f\" 2>/dev/null && echo \"cfg $f\"; done\nexit 0",
            dir = quote(&base),
            cores = quoted_list(cores.iter().copied()),
            jsons = quoted_list(jsons.iter().copied()),
        ))
        .await?;
        for line in checks.lines() {
            if let Some(path) = line.strip_prefix("elf ") {
                elf.insert(path.to_string());
            } else if let Some(path) = line.strip_prefix("cfg ") {
                configs.insert(path.to_string());
            }
        }
    }

    let detected = pick(&base, &dirs, &files, &elf, &configs);
    if detected.singbox_path.is_none() && let Some(path) = &detected.core_install_path {
        root::run_async(super::android_files::check_install_target(path)).await?;
    }
    Ok(detected)
}

pub(crate) async fn run_singbox_check(
    singbox_path: &str,
    config_path: &str,
    working_dir: Option<&str>,
) -> Result<String, String> {
    check_config(singbox_path, config_path, working_dir).await??;
    Ok("Configuration is valid".into())
}

pub(crate) async fn check_config(
    singbox_path: &str,
    config_path: &str,
    working_dir: Option<&str>,
) -> Result<Result<(), String>, String> {
    if singbox_path.trim().is_empty() {
        return Err("未在工作目录中找到 sing-box 核心".into());
    }
    if config_path.trim().is_empty() {
        return Err("未在工作目录中找到配置文件".into());
    }
    if !root::enabled() {
        return Err("校验配置需要启用 root 模式".into());
    }
    let cwd = working_dir
        .map(str::trim)
        .filter(|dir| !dir.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| parent(config_path).to_string());
    let script = format!(
        "[ -f {core} ] || {{ echo 'sing-box 核心不存在: '{core}; exit 125; }}\n[ -f {config} ] || {{ echo '配置文件不存在: '{config}; exit 125; }}\ncd {cwd} || exit 125\ntimeout 60 {core} check -c {config} --disable-color",
        core = quote(singbox_path),
        cwd = quote(&cwd),
        config = quote(config_path)
    );
    let (code, output) = tokio::task::spawn_blocking(move || root::exec(&script))
        .await
        .map_err(|e| e.to_string())??;
    check_result(code, String::from_utf8_lossy(&output).trim())
}

fn check_result(code: i32, detail: &str) -> Result<Result<(), String>, String> {
    match code {
        0 => Ok(Ok(())),
        1 if !detail.is_empty() => Ok(Err(detail.into())),
        _ if detail.is_empty() => Err(format!("sing-box 校验进程退出（退出码 {code}）")),
        _ => Err(format!("sing-box 校验失败（退出码 {code}）：{detail}")),
    }
}

pub(crate) fn validation_script(core: &str, text: &str, prefs: &crate::settings::Settings) -> Result<String, String> {
    crate::profiles::validate_jsonc(text)?;
    Ok(editor_check_script(core, prefs.root_install_pending && prefs.singbox_path == core))
}

fn editor_check_script(core: &str, pending: bool) -> String {
    let executable = quote(core);
    let check = format!("timeout 60 {executable} check -c \"$tmp\" --disable-color\n");
    if pending {
        format!("if [ ! -e {executable} ] && [ ! -L {executable} ]; then echo __json_only__; else\n{check}fi\n")
    } else {
        check
    }
}

pub async fn validate_config(
    singbox_path: String,
    config_path: String,
    working_dir: Option<String>,
) -> Result<String, String> {
    run_singbox_check(&singbox_path, &config_path, working_dir.as_deref()).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_config_rejections_can_be_overridden() {
        assert_eq!(check_result(0, ""), Ok(Ok(())));
        assert_eq!(check_result(1, "unknown field"), Ok(Err("unknown field".into())));
        assert!(check_result(1, "").is_err());
        for code in [124, 125, 126, 127, 137, 139] {
            assert!(check_result(code, "check failed").is_err());
        }
    }

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    fn set(items: &[&str]) -> HashSet<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn prefers_binaries_in_bin_and_configs_with_outbounds() {
        let dirs = strings(&["./bin", "./logs", "./rules", "./ui"]);
        let files = strings(&[
            "./sing-box.old",
            "./bin/sing-box",
            "./bin/yq",
            "./config.json",
            "./confs/work.json",
            "./ui/package.json",
            "./rules/geosite-cn.srs",
        ]);
        let elf = set(&["./sing-box.old", "./bin/sing-box", "./bin/yq"]);
        let configs = set(&["./confs/work.json"]);
        let detected = pick("/data/adb/box", &dirs, &files, &elf, &configs);
        assert_eq!(detected.singbox_path.as_deref(), Some("/data/adb/box/bin/sing-box"));
        assert_eq!(detected.config_path.as_deref(), Some("/data/adb/box/confs/work.json"));
        assert_eq!(detected.rules_dir.as_deref(), Some("/data/adb/box/rules"));
        assert_eq!(detected.core_install_path.as_deref(), Some("/data/adb/box/bin/sing-box"));
        assert!(detected.found);
    }

    #[test]
    fn falls_back_to_working_directory_when_folders_are_missing() {
        let dirs = strings(&["./data"]);
        let files = strings(&["./data/cn.srs", "./data/ads.srs", "./config.json", "./singbox-arm64"]);
        let elf = set(&["./singbox-arm64"]);
        let detected = pick("/data/adb/sb", &dirs, &files, &elf, &HashSet::new());
        assert_eq!(detected.singbox_path.as_deref(), Some("/data/adb/sb/singbox-arm64"));
        assert_eq!(detected.config_path.as_deref(), Some("/data/adb/sb/config.json"));
        assert_eq!(detected.rules_dir.as_deref(), Some("/data/adb/sb/data"));
    }

    #[test]
    fn config_only_directory_can_be_selected_for_first_install() {
        let files = strings(&["./config.json"]);
        let detected = pick("/w", &strings(&["./bin"]), &files, &HashSet::new(), &HashSet::new());
        assert_eq!(detected.selected_paths().unwrap(), ("/w/bin/sing-box", "/w/config.json"));
        assert!(!detected.found);
        let mut prefs = crate::settings::Settings::default();
        detected.save_selection(&mut prefs).unwrap();
        assert!(prefs.root_install_pending);
        let selected = Runtime::from_settings(&prefs).unwrap();
        assert_eq!(selected.core, "/w/bin/sing-box");
        assert_eq!(selected.config, "/w/config.json");
        assert_eq!(selected.dir, "/w");
        let saved = serde_json::to_vec(&prefs).unwrap();
        let mut restored: crate::settings::Settings = serde_json::from_slice(&saved).unwrap();
        assert!(restored.root_install_pending);
        let installed = pick(
            "/w", &strings(&["./bin"]), &strings(&["./config.json", "./bin/sing-box"]),
            &set(&["./bin/sing-box"]), &HashSet::new(),
        );
        installed.save_selection(&mut restored).unwrap();
        assert!(!restored.root_install_pending);
        assert!(Runtime::from_settings(&restored).unwrap() == selected);
        let empty = pick("/w", &[], &[], &HashSet::new(), &HashSet::new());
        assert!(empty.selected_paths().is_err());
    }

    #[test]
    fn suggests_an_install_path_when_no_core_exists() {
        let with_bin = pick("/w", &strings(&["./bin"]), &[], &HashSet::new(), &HashSet::new());
        assert_eq!(with_bin.singbox_path, None);
        assert_eq!(with_bin.core_install_path.as_deref(), Some("/w/bin/sing-box"));
        assert!(!with_bin.found);
        let bare = pick("/w", &[], &[], &HashSet::new(), &HashSet::new());
        assert_eq!(bare.core_install_path.as_deref(), Some("/w/sing-box"));
        assert_eq!(bare.rules_dir, None);
    }

    #[test]
    fn only_binary_looking_files_are_core_candidates() {
        assert!(core_candidate("./bin/anything"));
        assert!(core_candidate("./sing-box"));
        assert!(!core_candidate("./sing-box.json"));
        assert!(!core_candidate("./bin/start.sh"));
        assert!(!core_candidate("./sing-box.new.T5thOT"));
        assert!(!core_candidate("./bin/alt.bak.ab12cd"));
        assert!(!core_candidate("./tools/clash"));
    }

    #[test]
    fn only_missing_pending_core_allows_syntax_only_editing() {
        let dir = tempfile::tempdir().unwrap();
        let run = |pending| std::process::Command::new(root::test_shell())
            .current_dir(dir.path())
            .args(["-c", &editor_check_script("./missing core", pending)])
            .output();
        let result = run(true).unwrap();
        assert!(result.status.success());
        assert_eq!(String::from_utf8_lossy(&result.stdout).trim(), "__json_only__");
        assert!(!run(false).unwrap().status.success());
        std::fs::write(dir.path().join("missing core"), b"exit 1\n").unwrap();
        assert!(!run(true).unwrap().status.success());
    }

    #[test]
    fn staged_download_is_never_a_detected_core_or_install_target() {
        let base = root::SERVICE_HOME;
        let stage = format!("{base}/.staging");
        let paths = strings(&["./config.json", "./.staging/sing-box"]);
        let files = pick(base, &[], &paths, &set(&["./.staging/sing-box"]), &HashSet::new());
        assert!(!files.found);
        assert_eq!(files.core_install_path, Some(format!("{base}/sing-box")));
        assert!(pick(&stage, &[], &strings(&["./config.json"]), &HashSet::new(), &HashSet::new()).selected_paths().is_err());
        assert!(pick("/work", &[], &strings(&["./config.json"]), &HashSet::new(), &HashSet::new()).selected_paths().is_ok());
    }

    #[test]
    fn pending_subscription_requires_valid_json_and_checks_an_existing_core() {
        let mut prefs = crate::settings::Settings::default();
        prefs.root_install_pending = true;
        prefs.singbox_path = "./sing-box".into();
        let dir = tempfile::tempdir().unwrap();
        let run = |text: &str| -> Result<_, String> {
            let script = validation_script("./sing-box", text, &prefs)?;
            std::process::Command::new(root::test_shell()).current_dir(dir.path())
                .args(["-c", &script]).output().map_err(|e| e.to_string())
        };
        assert!(run("{").is_err());
        let output = run("{/*valid*/}").unwrap();
        assert!(output.status.success());
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "__json_only__");
        std::fs::write(dir.path().join("sing-box"), b"exit 1\n").unwrap();
        assert!(!run("{}").unwrap().status.success());
    }

    #[test]
    fn first_install_rejects_a_directory_at_the_suggested_target() {
        for dirs in [strings(&["./sing-box"]), strings(&["./bin", "./bin/sing-box"])] {
            let files = strings(&["./sing-box/config.json"]);
            let detected = pick("/w", &dirs, &files, &HashSet::new(), &HashSet::new());
            assert!(detected.selected_paths().is_err());
            let mut prefs = crate::settings::Settings::default();
            assert!(detected.save_selection(&mut prefs).is_err());
            assert!(!prefs.root_install_pending);
        }
    }
}
