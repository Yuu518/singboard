use crate::root::quote;

pub(super) fn check_install_target(target: &str) -> String {
    check_target(&quote(target))
}

fn check_target(path: &str) -> String {
    format!(
        "[ ! -L {path} ] && {{ [ ! -e {path} ] || [ -f {path} ]; }} || {{ echo '核心文件路径已被目录或其他文件占用'; exit 1; }}"
    )
}

fn checked_move(from: &str, to: &str) -> String {
    let check = check_target(to);
    format!(
        "[ -f {from} ] && [ ! -L {from} ] || exit 1\nid=$(stat -c '%d:%i' {from})\n{check}\nmv -f {from} {to}\n[ -f {to} ] && [ ! -L {to} ] && [ \"$(stat -c '%d:%i' {to})\" = \"$id\" ] || exit 1"
    )
}

fn copy_executable(source: &str, target: &str) -> String {
    let check = check_target(target);
    let install = checked_move("\"$tmp\"", target);
    format!(
        "{check}\ntmp=$(mktemp {target}.new.XXXXXX)\ntrap 'rm -f \"$tmp\"' EXIT\ncp -f {source} \"$tmp\"\nchmod 755 \"$tmp\"\n{install}"
    )
}

pub(super) fn backup_script(target: &str, backup: &str, was_running: bool) -> String {
    let missing = if was_running {
        "echo '正在运行的原核心文件不存在，已取消更新'; exit 1"
    } else {
        "exit 0"
    };
    let target = quote(target);
    let check = check_target(&target);
    let save = copy_executable(&target, &quote(backup));
    format!("set -e\n{check}\n[ -f {target} ] || {{ {missing}; }}\n{save}\necho backed_up")
}

pub(super) fn replacement_script(target: &str, pending: &str) -> String {
    let target = quote(target);
    let install = copy_executable(&quote(pending), &target);
    format!("set -e\nmkdir -p \"$(dirname {target})\"\n{install}")
}

pub(super) fn restore_script(target: &str, backup: &str) -> String {
    let restore = checked_move(&quote(backup), &quote(target));
    format!("set -e\n{restore}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_script(dir: &tempfile::TempDir, script: String) -> bool {
        std::process::Command::new(crate::root::test_shell())
            .current_dir(dir.path()).args(["-c", &script]).output().unwrap().status.success()
    }

    #[test]
    fn running_core_requires_a_fresh_backup() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("sing-box");
        let backup = dir.path().join("sing-box.bak");
        let save = |running| run_script(&dir, backup_script("sing-box", "sing-box.bak", running));
        std::fs::write(&backup, b"stale").unwrap();
        assert!(!save(true));
        assert_eq!(std::fs::read(&backup).unwrap(), b"stale");
        assert!(save(false));
        std::fs::write(&target, b"current").unwrap();
        assert!(save(true));
        assert_eq!(std::fs::read(&backup).unwrap(), b"current");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
        std::fs::write(&target, b"broken").unwrap();
        assert!(run_script(&dir, restore_script("sing-box", "sing-box.bak")));
        assert_eq!(std::fs::read(&target).unwrap(), b"current");
    }

    #[test]
    fn install_refuses_directories_even_when_they_appear_after_backup() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("sing-box");
        let run = |script| run_script(&dir, script);
        std::fs::write(dir.path().join("pending"), b"new").unwrap();
        assert!(run(backup_script("sing-box", "sing-box.bak", false)));
        std::fs::create_dir(&target).unwrap();
        assert!(!run(replacement_script("sing-box", "pending")));
        assert!(!run(backup_script("sing-box", "sing-box.bak", false)));
        assert_eq!(std::fs::read_dir(&target).unwrap().count(), 0);
        std::fs::remove_dir(&target).unwrap();
        assert!(run(replacement_script("sing-box", "pending")));
        assert_eq!(std::fs::read(&target).unwrap(), b"new");
        std::fs::write(dir.path().join("pending"), b"updated").unwrap();
        assert!(run(replacement_script("sing-box", "pending")));
        assert_eq!(std::fs::read(&target).unwrap(), b"updated");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[test]
    fn install_checks_the_exact_target_beyond_the_scan_depth() {
        let dir = tempfile::tempdir().unwrap();
        let target = "a/b/c/bin/sing-box";
        let run = |script| run_script(&dir, script);
        assert!(run(check_install_target(target)));
        std::fs::create_dir_all(dir.path().join(target)).unwrap();
        assert!(!run(check_install_target(target)));
        std::fs::write(dir.path().join("pending"), b"new").unwrap();
        std::fs::write(dir.path().join("old"), b"old").unwrap();
        let replace = replacement_script("old", "pending");
        assert!(!run(format!("mv() {{ return 0; }}\n{replace}")));
        assert_eq!(std::fs::read(dir.path().join("old")).unwrap(), b"old");
    }

    #[test]
    fn failed_post_move_check_restores_the_verified_backup() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("sing-box");
        std::fs::write(&target, b"old").unwrap();
        std::fs::write(dir.path().join("pending"), b"new").unwrap();
        assert!(run_script(&dir, backup_script("sing-box", "backup", true)));
        let replace = replacement_script("sing-box", "pending");
        let fail = "stat() { [ \"$3\" != sing-box ] && command stat \"$@\"; }";
        assert!(!run_script(&dir, format!("{fail}\n{replace}")));
        assert_eq!(std::fs::read(&target).unwrap(), b"new");
        assert!(run_script(&dir, restore_script("sing-box", "backup")));
        assert_eq!(std::fs::read(&target).unwrap(), b"old");
    }
}
