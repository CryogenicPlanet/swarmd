use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

struct Project(PathBuf);

impl Project {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("swarmd-{name} {}", std::process::id()));
        fs::create_dir_all(dir.join(".git")).unwrap();
        Self(dir)
    }

    fn script(&self, name: &str, body: &str) {
        let path = self.0.join(name);
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_swarmd"));
        // Never run the host's sudo, install or systemctl, even as root.
        cmd.current_dir(&self.0).env("PATH", &self.0).env("TZ", "UTC");
        cmd
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn service_uses_the_same_unit_for_relative_and_absolute_paths() {
    let p = Project::new("service");
    p.script("sudo", r#"test "$1" = -- || exit 1
shift
echo sudo >> calls
exec "$@""#);
    p.script("install", r#"echo "install $*" >> calls
if test "$3" = /dev/stdin; then while IFS= read -r l; do printf "%s\n" "$l"; done > template; fi"#);
    p.script("systemd-escape", r#"test "$4" = "$PWD" || exit 2
echo swarmd@project.service"#);
    p.script("systemctl", r#"echo "$*" >> calls
exit "${FAIL:-0}""#);
    assert!(p.command().arg("on").output().unwrap().status.success());
    assert!(p.command().arg("off").arg(&p.0).output().unwrap().status.success());
    let calls = fs::read_to_string(p.0.join("calls")).unwrap();
    if unsafe { libc::geteuid() } != 0 {
        assert!(calls.starts_with("sudo\n"));
    }
    assert!(calls.contains("/usr/local/bin/swarmd"));
    if !Path::new("/etc/systemd/system/swarmd@.service").exists() {
        assert_eq!(fs::read_to_string(p.0.join("template")).unwrap(),
                   include_str!("../service/swarmd@.service"));
    }
    assert!(calls.contains("daemon-reload"));
    assert!(calls.contains("enable --now swarmd@project.service"));
    assert!(calls.contains("disable --now swarmd@project.service"));
    assert!(!p.command().env("FAIL", "1").arg("off").output().unwrap().status.success());
}

#[test]
fn stays_off_outside_git() {
    let p = Project::new("bare");
    fs::remove_dir(p.0.join(".git")).unwrap();
    for (args, code) in [(["on", "."], 1), (["log", "."], 1), (["watch", "."], 3)] {
        let out = p.command().args(args).output().unwrap();
        assert_eq!(out.status.code(), Some(code), "{args:?}");
        assert!(String::from_utf8(out.stderr).unwrap().contains("not in a git project"));
    }
}

#[test]
fn log_keeps_spaces_and_skips_internal_events() {
    let p = Project::new("log");
    fs::create_dir(p.0.join(".git/swarmd")).unwrap();
    fs::write(p.0.join(".git/swarmd/log"), "0.1 rescan \n1.0 merged a b \n2.3 merged-as-code c.rs \n3.4 CONFLICT d e unsound, kept /tmp/save\n4.0 merged-both-insertions f \n").unwrap();
    let out = p.command().arg("log").output().unwrap();
    assert!(out.status.success());
    assert_eq!(String::from_utf8(out.stdout).unwrap(),
        "00:00:01  Merged edits in a b\n00:00:02  Merged code changes in c.rs\n00:00:03  Conflicting edits in d e\n00:00:04  Merged edits in f\n");
}

#[test]
fn help_status_and_invalid_arguments() {
    let p = Project::new("usage");
    let out = p.command().arg("--help").output().unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8(out.stdout).unwrap().contains("swarmd doctor"));
    let json = p.command().args(["status", "--json"]).output().unwrap();
    assert!(json.status.success());
    assert!(json.stdout.starts_with(br#"{"folders":["#));
    for args in [["status", "-f"], ["log", "-x"], ["on", "--json"], ["doctor", "extra"]] {
        assert_eq!(p.command().args(args).output().unwrap().status.code(), Some(2));
    }
    assert!(!p.command().args(["on", "/"]).output().unwrap().status.success());
}

#[test]
fn status_includes_services_without_snapshots() {
    let p = Project::new("status");
    p.script("systemctl", r#"test "$1" = show || exit 1
echo 'Id=swarmd@project.service
MainPID=1
ActiveState=active
UnitFileState=enabled

Id=swarmd@failed.service
MainPID=0
ActiveState=failed
UnitFileState=enabled'"#);
    p.script("systemd-escape", r#"test "$1" = --unescape || exit 1
echo "/$4 folder""#);
    let out = p.command().args(["status", "--json"]).output().unwrap();
    assert!(out.status.success());
    let json = String::from_utf8(out.stdout).unwrap();
    assert!(json.contains(r#""path":"/project folder","up":true,"managed":true,"enabled":true,"reporting":false"#));
    assert!(json.contains(r#""path":"/failed folder","up":false,"managed":false,"enabled":true"#));
    let report = String::from_utf8(p.command().arg("status").output().unwrap().stdout).unwrap();
    assert!(report.contains("counters unavailable"));
    assert!(report.contains("down  \"/failed folder\""));
}

#[test]
fn follow_drains_old_log_before_switching_files() {
    use std::io::Write;
    use std::time::Duration;

    let p = Project::new("follow");
    fs::create_dir(p.0.join(".git/swarmd")).unwrap();
    let log = p.0.join(".git/swarmd/log");
    let out = p.0.join("out");
    let mut writer = fs::File::create(&log).unwrap();
    writeln!(writer, "0.0 merged first ").unwrap();
    let mut child = p.command().args(["log", "-f"]).arg(&p.0)
        .stdout(fs::File::create(&out).unwrap()).spawn().unwrap();
    let wait_for = |text: &str| (0..100).any(|_| {
        std::thread::sleep(Duration::from_millis(20));
        fs::read_to_string(&out).unwrap().contains(text)
    });
    let ready = wait_for("first");
    writeln!(writer, "1.0 merged second ").unwrap();
    fs::rename(&log, log.with_extension("1")).unwrap();
    fs::write(&log, "2.0 merged third \n").unwrap();
    let followed = wait_for("third");
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(ready && followed);
    assert_eq!(fs::read_to_string(out).unwrap(),
        "00:00:00  Merged edits in first\n00:00:01  Merged edits in second\n00:00:02  Merged edits in third\n");
}
