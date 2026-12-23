//! Tells the agents when swarmd stops. Claude Code tells its agent when a command it started in the
//! background ends, so `swarmd alert` waits until swarmd is gone, says what to do, and ends.
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::path::Path;
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::daemon::{chown_owner, openat_file};

/// swarmd holds a lock on this for as long as it runs. However it ends, Linux lets go of it.
const ON: &str = "on";
/// When it last stopped in good order, in seconds, and whether all was merged by then.
const STOPPED: &str = "stopped";

fn lock(f: &File, how: i32) -> bool {
    loop {
        if unsafe { libc::flock(f.as_raw_fd(), how) } == 0 { return true }
        if io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) { return false }
    }
}

fn now() -> u64 { SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() }

/// swarmd is on for this folder until the file is dropped. Two would undo each other's merges.
pub fn on(staging: RawFd, owner: (u32, u32)) -> io::Result<File> {
    let f = openat_file(staging, ON, libc::O_RDWR | libc::O_CREAT, 0o644)?;
    chown_owner(&f, owner);
    // One that was just killed may take a moment to go, and an alert holds the lock for a moment.
    for _ in 0..40 {
        if lock(&f, libc::LOCK_EX | libc::LOCK_NB) { return Ok(f) }
        std::thread::sleep(Duration::from_millis(50));
    }
    Err(io::Error::other("another swarmd already watches this folder"))
}

pub fn stopped(staging: RawFd, owner: (u32, u32), all: bool) {
    if let Ok(mut f) = openat_file(staging, STOPPED, libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC, 0o644) {
        chown_owner(&f, owner);
        f.write_all(format!("{} {}\n", now(), if all { "all" } else { "some" }).as_bytes()).ok();
    }
}

/// Files saved since `since`, that git would track.
fn saved(root: &Path, since: SystemTime) -> Vec<String> {
    let git = |args: &[&str]| Command::new("git").arg("-C").arg(root).args(args).output().map(|o| o.stdout).unwrap_or_default();
    let all = git(&["ls-files", "-z", "-c", "-o", "--exclude-standard"]);
    let mut v: Vec<String> = all.split(|&b| b == 0).filter(|p| !p.is_empty()).map(|p| String::from_utf8_lossy(p).into_owned())
        .filter(|p| fs::symlink_metadata(root.join(p)).and_then(|m| m.modified()).is_ok_and(|t| t >= since)).collect();
    v.sort();
    v.dedup();
    v
}

pub fn run(dir: &Path) -> io::Result<()> {
    let root = crate::project::root(dir)?;
    let state = crate::project::state(&root)?;
    let off = || io::Error::other(format!("swarmd is not on for {}", root.display()));
    let f = File::open(state.join(ON)).map_err(|_| off())?;
    if lock(&f, libc::LOCK_SH | libc::LOCK_NB) { return Err(off()) }
    println!("swarmd is on for {}. This ends when it stops.", root.display());
    let began = now();
    lock(&f, libc::LOCK_SH);
    let at = SystemTime::now();
    lock(&f, libc::LOCK_UN);
    let mut note = String::new();
    File::open(state.join(STOPPED)).and_then(|mut f| f.read_to_string(&mut note)).ok();
    let clean = note.split_once(' ').filter(|(t, _)| t.parse::<u64>().is_ok_and(|t| t >= began && t + 2 >= now())).map(|(_, how)| how.trim() == "all");
    // The service starts it again at once. It holds the lock before it reads the project.
    let back = (0..30).any(|_| {
        std::thread::sleep(Duration::from_millis(100));
        if lock(&f, libc::LOCK_SH | libc::LOCK_NB) { lock(&f, libc::LOCK_UN); false } else { true }
    });
    print!("{}", advice(clean, back, &saved(&root, at - Duration::from_secs(3))));
    Ok(())
}

/// `clean`: whether all was merged when it stopped in good order; nothing if it was killed.
fn advice(clean: Option<bool>, back: bool, files: &[String]) -> String {
    let mut s = String::from(match (clean, back) {
        (Some(_), true) => "swarmd was stopped and started again.",
        (None, true) => "swarmd was killed and started again.",
        (Some(_), false) => "swarmd was stopped. Saves in this folder are no longer merged.",
        (None, false) => "swarmd was killed. Saves in this folder are no longer merged.",
    });
    s += if clean == Some(true) { " Everything saved before that is merged.\n" } else { " Saves from the last moment before that may have replaced each other.\n" };
    s += if back {
        "It no longer knows who read what. Tell every agent that is still working, now:\n  Read a file again before you save it, also if you have read it before.\nThen start `swarmd alert` again.\n"
    } else {
        "Tell every agent that is still working, now:\n  Read a file again right before you save it, change it with small edits, and leave files that others work on alone.\nDon't start more agents in this folder. Ask the user to run `swarmd on` here (it needs sudo). After that, start `swarmd alert` again.\n"
    };
    if clean != Some(true) && !files.is_empty() {
        s += "Look whether everybody's work is still in these files, saved around that time:\n";
        files.iter().take(40).for_each(|f| s += &format!("  {f}\n"));
        if files.len() > 40 { s += &format!("  and {} more\n", files.len() - 40) }
    }
    s
}

#[test]
fn says_what_was_lost_only_when_something_can_be() {
    let files = vec!["src/a.rs".to_string()];
    let good = advice(Some(true), false, &files);
    assert!(good.contains("Everything saved before that is merged") && !good.contains("src/a.rs") && good.contains("swarmd on"));
    let killed = advice(None, true, &files);
    assert!(killed.contains("killed and started again") && killed.contains("src/a.rs") && !killed.contains("swarmd on"));
    assert!(advice(Some(false), false, &files).contains("src/a.rs"));
    let many: Vec<String> = (0..50).map(|i| format!("f{i}")).collect();
    assert!(advice(None, false, &many).contains("and 10 more"));
}

#[test]
fn only_one_at_a_time() {
    let dir = std::env::temp_dir().join(format!("swarmd-on-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let d = File::open(&dir).unwrap();
    let me = unsafe { (libc::geteuid(), libc::getegid()) };
    let first = on(d.as_raw_fd(), me).unwrap();
    assert!(on(d.as_raw_fd(), me).unwrap_err().to_string().contains("already watches"));
    drop(first);
    assert!(on(d.as_raw_fd(), me).is_ok());
    fs::remove_dir_all(dir).unwrap();
}
