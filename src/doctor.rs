//! Check the current folder without starting a daemon or changing limits.
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::{fs, io};

fn owned(fd: i32) -> io::Result<OwnedFd> {
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // Both init calls give us a fresh descriptor.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

fn fanotify() -> io::Result<()> {
    // Match watch. Leave out FAN_EVENT_ON_CHILD and FAN_ONDIR so this
    // short-lived probe never gates other programs opening files.
    let group = owned(unsafe {
        libc::fanotify_init(
            libc::FAN_CLASS_CONTENT | libc::FAN_CLOEXEC | libc::FAN_NONBLOCK
                | libc::FAN_UNLIMITED_QUEUE | libc::FAN_UNLIMITED_MARKS | libc::FAN_REPORT_TID,
            (libc::O_RDONLY | libc::O_LARGEFILE | libc::O_CLOEXEC) as u32,
        )
    })?;
    let result = unsafe {
        libc::fanotify_mark(group.as_raw_fd(), libc::FAN_MARK_ADD, libc::FAN_OPEN_PERM,
                            libc::AT_FDCWD, c".".as_ptr())
    };
    if result < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn inotify() -> io::Result<()> {
    let group = owned(unsafe { libc::inotify_init1(libc::IN_CLOEXEC) })?;
    if unsafe { libc::inotify_add_watch(group.as_raw_fd(), c".".as_ptr(), libc::IN_CREATE) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn advice(err: &io::Error, fan: bool) -> &'static str {
    match err.raw_os_error() {
        Some(libc::EPERM | libc::EACCES) if fan =>
            "Run with sudo on the host. Allow CAP_SYS_ADMIN and fanotify calls.",
        Some(libc::EPERM | libc::EACCES) => "Check folder access and allow inotify calls.",
        Some(libc::EMFILE | libc::ENOSPC) if fan =>
            "Close unused watchers. Check open files and fs.fanotify.max_user_groups.",
        Some(libc::EMFILE | libc::ENOSPC) =>
            "Close unused watchers. Check open files, fs.inotify.max_user_instances and fs.inotify.max_user_watches.",
        Some(libc::ENFILE) => "Free system file handles or raise fs.file-max.",
        Some(libc::ENOSYS | libc::EINVAL) if fan =>
            "Use a recent Linux kernel with CONFIG_FANOTIFY and CONFIG_FANOTIFY_ACCESS_PERMISSIONS.",
        Some(libc::ENOSYS | libc::EINVAL) => "Use a kernel with CONFIG_INOTIFY_USER.",
        _ => "Check the kernel log and try a local btrfs folder.",
    }
}

fn filesystem(kind: libc::c_long) -> String {
    match kind as u32 {
        0x9123683e => "btrfs (preferred)".into(),
        0xef53 => "ext2/3/4 (tested on ext4). Prefer btrfs.".into(),
        0x794c7630 => "overlayfs. Bind mount a btrfs folder from the host.".into(),
        other => format!("untested type {other:#x}. Use a local btrfs folder."),
    }
}

fn check_folder() -> io::Result<()> {
    let mut info = std::mem::MaybeUninit::uninit();
    if unsafe { libc::statfs(c".".as_ptr(), info.as_mut_ptr()) } < 0 {
        return Err(io::Error::last_os_error());
    }
    println!("Filesystem of .: {}", filesystem(unsafe { info.assume_init() }.f_type));
    if unsafe { libc::access(c".".as_ptr(), libc::R_OK | libc::W_OK | libc::X_OK) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn limits() -> io::Result<()> {
    let mut files = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut files) } < 0 {
        return Err(io::Error::last_os_error());
    }
    println!("Open files: soft {}, hard {}. Each waiting open needs a file descriptor.",
             files.rlim_cur, files.rlim_max);
    if files.rlim_max < 1 << 19 {
        println!("watch tries to raise both to 524288. If that fails, set LimitNOFILE=524288 in the unit or raise the shell hard limit.");
    }
    Ok(())
}

pub fn run() -> io::Result<()> {
    if let Ok(version) = fs::read_to_string("/proc/sys/kernel/osrelease") {
        println!("Linux {}", version.trim());
    }
    let mut failed = false;
    if let Err(err) = check_folder() {
        println!("Folder: {err}. Choose a folder you can read, write and enter.");
        failed = true;
    }
    for (name, result) in [("fanotify", fanotify()), ("inotify", inotify())] {
        match result {
            Ok(()) => println!("{name}: ok"),
            Err(err) => {
                println!("{name}: {err}. {}", advice(&err, name == "fanotify"));
                failed = true;
            }
        }
    }
    if let Err(err) = limits() {
        println!("Open files: {err}. Check ulimit -Sn and ulimit -Hn.");
    }
    for (key, hint) in [
        ("inotify/max_user_watches", "Allow one watch per folder."),
        ("inotify/max_user_instances", "Allow one instance per daemon."),
        ("inotify/max_queued_events", "Raise this if events overflow."),
        ("fanotify/max_user_groups", "Leave room for extra groups during bursts."),
    ] {
        let path = format!("/proc/sys/fs/{key}");
        match fs::read_to_string(&path) {
            Ok(n) => println!("{path}: {}. {hint}", n.trim()),
            Err(err) => println!("{path}: {err}. Check this limit on the host. {hint}"),
        }
    }
    println!("Docker: prefer watch on the host. A daemon in Docker needs --cap-add SYS_ADMIN and --pid=host to see writers in other containers.");
    if failed {
        return Err(io::Error::other("Some checks failed. See above."));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_folder_accepts_an_inotify_watch() -> io::Result<()> {
        inotify()
    }

    #[test]
    fn permission_denied_does_not_mean_missing_kernel_support() {
        let hint = |n| advice(&io::Error::from_raw_os_error(n), true);
        assert!(hint(libc::EPERM).contains("CAP_SYS_ADMIN"));
        assert!(hint(libc::EINVAL).contains("CONFIG_FANOTIFY_ACCESS_PERMISSIONS"));
    }

    #[test]
    fn exhausted_watches_are_not_disk_space() {
        let err = io::Error::from_raw_os_error(libc::ENOSPC);
        assert!(advice(&err, false).contains("max_user_watches"));
        assert!(advice(&err, true).contains("max_user_groups"));
    }

    #[test]
    fn filesystem_hints_distinguish_container_storage() {
        assert!(filesystem(0x9123683e_u32 as libc::c_long).starts_with("btrfs"));
        assert!(filesystem(0xef53).contains("ext4"));
        assert!(filesystem(0x794c7630).contains("Bind mount"));
        assert!(filesystem(123).contains("untested"));
    }
}
