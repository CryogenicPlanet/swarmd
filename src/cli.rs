//! Service control and a human-readable view of the daemon's append-only log.
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

const USAGE: &str = "usage: swarmd on [dir]       install and start watching, including at boot
       swarmd off [--now] [dir]  merge what was saved, stop watching and disable at boot
       swarmd status [--json]
       swarmd log [-f] [dir] show merges and conflicts (-f keeps following)
       swarmd alert [dir]    wait until swarmd stops here, then say what to do
       swarmd doctor         check this machine and the current folder
       swarmd watch <dir>    run in the foreground (as root)
       swarmd --version
Folders default to the current directory. swarmd only runs in git projects.
testing: swarmd seed|hammer|endure ..., see src/main.rs";

pub fn run(args: &[&str]) -> io::Result<()> {
    fn folder<'a>(dir: &[&'a str]) -> io::Result<&'a Path> {
        match dir {
            [] => Ok(Path::new(".")),
            [path] if !path.starts_with('-') => Ok(Path::new(*path)),
            _ => Err(io::Error::new(io::ErrorKind::InvalidInput, USAGE)),
        }
    }
    // `swarmd log | head` ends quietly.
    unsafe { libc::signal(libc::SIGPIPE, libc::SIG_DFL) };
    match args {
        ["--version" | "-V"] => println!("swarmd {}{}", env!("CARGO_PKG_VERSION"), option_env!("SWARMD_COMMIT").map_or(String::new(), |c| format!(" ({})", c.get(..7).unwrap_or(c)))),
        ["--help" | "-h" | "help"] => println!("{USAGE}"),
        ["on", dir @ ..] => service(folder(dir)?, true)?,
        ["off", "--now", dir @ ..] => service(folder(dir)?, false)?,
        ["off", dir @ ..] => { ask(folder(dir)?)?; service(folder(dir)?, false)? }
        ["alert", dir @ ..] => crate::alert::run(folder(dir)?)?,
        ["log", "-f", dir @ ..] => log(folder(dir)?, true)?,
        ["log", dir @ ..] => log(folder(dir)?, false)?,
        ["status"] | ["status", "--json"] => crate::stats::status(args.len() == 2)?,
        ["doctor"] => crate::doctor::run()?,
        _ => return Err(io::Error::new(io::ErrorKind::InvalidInput, USAGE)),
    }
    Ok(())
}

fn privileged(program: &str, args: &[&str], input: Option<&str>) -> io::Result<()> {
    let mut cmd = if unsafe { libc::geteuid() } == 0 {
        Command::new(program)
    } else {
        let mut sudo = Command::new("sudo");
        sudo.arg("--").arg(program);
        sudo
    };
    cmd.args(args);
    if input.is_some() {
        cmd.stdin(Stdio::piped());
    }
    let mut child = cmd.spawn().map_err(|e| io::Error::other(format!("{cmd:?}: {e}")))?;
    let write = input.map(|s| child.stdin.take().unwrap().write_all(s.as_bytes()));
    let status = child.wait()?;
    if !status.success() {
        return Err(io::Error::other(format!("{cmd:?} failed ({status})")));
    }
    write.transpose()?;
    Ok(())
}

/// Agents at work hold texts they read earlier. Without swarmd their next save wipes what others saved since.
fn ask(dir: &Path) -> io::Result<()> {
    let Ok(root) = crate::project::root(dir) else { return Ok(()) };
    let n = crate::stats::agents(&root);
    if n == 0 { return Ok(()) }
    let what = format!("{n} agent{} saved in {} in the last minute. Once swarmd is off, their next saves can replace each other's work.", if n == 1 { "" } else { "s" }, root.display());
    if !io::IsTerminal::is_terminal(&io::stdin()) {
        return Err(io::Error::other(format!("{what} Let them finish first, or run `swarmd off --now`.")));
    }
    eprint!("{what}\nStop it anyway? [y/N] ");
    let mut said = String::new();
    io::stdin().read_line(&mut said)?;
    if matches!(said.trim(), "y" | "Y" | "yes") { Ok(()) } else { Err(io::Error::other("left on")) }
}

fn service(dir: &Path, on: bool) -> io::Result<()> {
    let path = match dir.canonicalize() {
        // `off` must still work after someone deletes `.git`.
        Ok(p) => match crate::project::root(&p) { Err(e) if on => return Err(e), r => r.unwrap_or(p) },
        Err(e) if !on && e.kind() == io::ErrorKind::NotFound => std::path::absolute(dir)?,
        Err(e) => return Err(io::Error::other(format!("{}: {e}", dir.display()))),
    };
    if path == Path::new("/") || (on && !path.is_dir()) {
        return Err(io::Error::other("choose a project directory below /"));
    }
    let out = Command::new("systemd-escape")
        .args(["--path", "--template=swarmd@.service", "--"])
        .arg(&path)
        .output()
        .map_err(|e| io::Error::other(format!("need systemd-escape: {e}")))?;
    if !out.status.success() {
        return Err(io::Error::other(String::from_utf8_lossy(&out.stderr)));
    }
    let name = String::from_utf8_lossy(&out.stdout);
    let unit = name.trim();
    if on {
        let exe = std::env::current_exe()?;
        const LOCAL: &str = "/usr/local/bin/swarmd";
        const TEMPLATE: &str = "/etc/systemd/system/swarmd@.service";
        let packaged = exe == Path::new("/usr/bin/swarmd")
            && Path::new("/usr/lib/systemd/system/swarmd@.service").exists();
        if !packaged {
            if exe != Path::new(LOCAL) {
                let src = exe.to_str().ok_or_else(|| io::Error::other("invalid binary path"))?;
                privileged("install", &["-D", "-m755", src, LOCAL], None)?;
            }
            if !Path::new(TEMPLATE).try_exists()? {
                privileged("install", &["-D", "-m644", "/dev/stdin", TEMPLATE],
                    Some(include_str!("../service/swarmd@.service")))?;
            }
        }
        privileged("systemctl", &["daemon-reload"], None)?;
    }
    let action = if on { "enable" } else { "disable" };
    privileged("systemctl", &[action, "--now", unit], None)?;
    println!("{} {}", if on { "Watching" } else { "Stopped watching" }, path.display());
    Ok(())
}

fn report(line: &str) -> Option<String> {
    let (time, event) = line.split_once(' ')?;
    let seconds = time.split('.').next()?.parse().ok()?;
    let (kind, rest) = event.split_once(' ')?;
    let (what, file) = match kind {
        "merged" | "merged-both-insertions" => ("Merged edits in", rest.trim_end()),
        "merged-as-code" => ("Merged code changes in", rest.trim_end()),
        "CONFLICT" => {
            let (path, _) = rest.split_once(" kept /")?;
            ("Conflicting edits in", path.strip_suffix(" unsound,").unwrap_or(path))
        }
        _ => return None,
    };
    let file = file.replace(char::is_control, "�");
    Some(format!("{}  {what} {file}", crate::stats::local_time(seconds)))
}

fn log(dir: &Path, follow: bool) -> io::Result<()> {
    let path = crate::project::state(&crate::project::root(dir)?)?.join("log");
    let mut lines = BufReader::new(File::open(&path)
        .map_err(|e| io::Error::other(format!("{}: {e}", path.display())))?);
    let mut line = String::new();
    let mut output = io::stdout().lock();
    loop {
        if lines.read_line(&mut line)? != 0 {
            if !follow || line.ends_with('\n') {
                if let Some(message) = report(&line) {
                    writeln!(output, "{message}")?;
                }
                line.clear();
            }
        } else if !follow {
            return Ok(());
        } else {
            std::thread::sleep(Duration::from_millis(250));
            // The daemon rotates log to log.1 and opens a fresh file.
            let old = lines.get_ref().metadata()?;
            if fs::metadata(&path).is_ok_and(|m| m.ino() != old.ino())
                && lines.fill_buf()?.is_empty()
            {
                lines = BufReader::new(File::open(&path)?);
                line.clear();
            }
        }
    }
}
