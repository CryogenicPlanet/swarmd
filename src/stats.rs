//! Small per-folder snapshots, published by the merge thread once a second.
use crate::daemon::quote;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{fs, time::Instant};

const RUN: &str = "/run/swarmd";

fn now() -> i64 {
    unsafe { libc::time(std::ptr::null_mut()) as i64 }
}

fn local(seconds: i64) -> libc::tm {
    unsafe {
        let mut tm = std::mem::zeroed();
        libc::localtime_r(&(seconds as libc::time_t), &mut tm);
        tm
    }
}

pub fn local_time(seconds: i64) -> String {
    let t = local(seconds);
    format!("{:02}:{:02}:{:02}", t.tm_hour, t.tm_min, t.tm_sec)
}

fn day(seconds: i64) -> i32 {
    let t = local(seconds);
    t.tm_year * 366 + t.tm_yday
}

// Linux /proc/PID/stat fields 22 and 24. Check the start time in case the
// kernel reused the PID after a service stopped.
fn process(pid: u32) -> Option<(u64, u64)> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let mut fields = stat.rsplit_once(") ")?.1.split_whitespace();
    if matches!(fields.next()?, "X" | "Z") {
        return None;
    }
    let start = fields.nth(18)?.parse().ok()?;
    let pages: u64 = fields.nth(1)?.parse().ok()?;
    Some((start, pages * unsafe { libc::sysconf(libc::_SC_PAGESIZE) as u64 }))
}

#[derive(Default)]
struct Totals {
    saves: u64,
    merges: u64,
    conflicts: u64,
    events: VecDeque<(i64, String, String)>,
}

#[derive(Default)]
struct Snapshot {
    path: String,
    pid: u32,
    start: u64,
    updated: i64,
    agents: usize,
    /// This many seconds behind with merging, and how many saves wait. 0 when it keeps up.
    behind: (u64, u64),
    totals: Totals,
}

impl Snapshot {
    fn advance(&mut self, seconds: i64) {
        if self.updated != seconds && day(self.updated) != day(seconds) {
            self.totals = Totals::default();
        }
        self.updated = seconds;
    }

    // NUL separates names, so spaces and newlines survive a restart.
    fn encode(&self) -> String {
        let t = &self.totals;
        let mut text = format!("{}\0{} {} {} {} {} {} {} {} {}", self.path, self.pid, self.start,
            self.updated, self.agents, t.saves, t.merges, t.conflicts, self.behind.0, self.behind.1);
        for (time, kind, file) in &t.events {
            text.push_str(&format!("\0{time} {kind} {file}"));
        }
        text
    }

    fn decode(text: &str) -> Option<Self> {
        let mut parts = text.split('\0');
        let path = parts.next()?.to_owned();
        let mut numbers = parts.next()?.split_whitespace();
        let mut snapshot = Self {
            path,
            pid: numbers.next()?.parse().ok()?,
            start: numbers.next()?.parse().ok()?,
            updated: numbers.next()?.parse().ok()?,
            agents: numbers.next()?.parse().ok()?,
            totals: Totals {
                saves: numbers.next()?.parse().ok()?,
                merges: numbers.next()?.parse().ok()?,
                conflicts: numbers.next()?.parse().ok()?,
                events: VecDeque::new(),
            },
            // An older swarmd does not say.
            behind: numbers.next().and_then(|a| Some((a.parse().ok()?, numbers.next()?.parse().ok()?))).unwrap_or_default(),
        };
        for event in parts {
            let mut fields = event.splitn(3, ' ');
            let time = fields.next()?.parse().ok()?;
            let kind = match fields.next()? {
                "merge" => "merge",
                "conflict" => "conflict",
                _ => return None,
            };
            snapshot.totals.events.push_back((time, kind.into(), fields.next()?.into()));
        }
        Some(snapshot)
    }

    fn read(file: &Path) -> Option<Self> {
        Self::decode(&fs::read_to_string(file).ok()?)
    }
}

pub struct Stats {
    file: PathBuf,
    snapshot: Snapshot,
    writers: HashMap<i32, Instant>,
}

impl Stats {
    pub fn start(root: &Path) -> io::Result<Self> {
        fs::create_dir_all(RUN)?;
        Self::open(root, place(root))
    }

    fn open(root: &Path, file: PathBuf) -> io::Result<Self> {
        let path = root.to_string_lossy().into_owned();
        let mut snapshot = Snapshot::read(&file).filter(|s| s.path == path).unwrap_or_default();
        snapshot.path = path;
        snapshot.pid = std::process::id();
        snapshot.start = process(snapshot.pid).map_or(0, |p| p.0);
        let mut stats = Self { file, snapshot, writers: HashMap::new() };
        stats.publish()?;
        Ok(stats)
    }

    pub fn save(&mut self, writer: i32) {
        self.snapshot.advance(now());
        self.snapshot.totals.saves += 1;
        if writer > 0 {
            self.writers.insert(writer, Instant::now());
        }
    }

    pub fn behind(&mut self, seconds: u64, to_merge: u64) { self.snapshot.behind = (seconds, to_merge); }

    pub fn note(&mut self, time: i64, kind: &str, path: &Path) {
        self.snapshot.advance(time);
        let t = &mut self.snapshot.totals;
        let kind = match kind {
            "CONFLICT" => { t.conflicts += 1; "conflict" }
            k if k.starts_with("merged") => { t.merges += 1; "merge" }
            _ => return,
        };
        if t.events.len() == 20 {
            t.events.pop_front();
        }
        t.events.push_back((time, kind.into(), path.to_string_lossy().into_owned()));
    }

    pub fn publish(&mut self) -> io::Result<()> {
        self.writers.retain(|_, last| last.elapsed().as_secs() < 60);
        self.snapshot.agents = self.writers.len();
        self.snapshot.advance(now());
        let tmp = self.file.with_extension("tmp");
        fs::write(&tmp, self.snapshot.encode())?;
        fs::rename(tmp, &self.file)
    }
}

#[derive(Default)]
struct Folder {
    snapshot: Snapshot,
    managed: bool,
    enabled: bool,
    up: bool,
    memory: u64,
    reporting: bool,
}

impl Folder {
    fn load(mut snapshot: Snapshot) -> Self {
        let live = process(snapshot.pid).filter(|p| p.0 == snapshot.start && now() - snapshot.updated < 5);
        snapshot.advance(now());
        if live.is_none() {
            snapshot.agents = 0;
            snapshot.behind = (0, 0);
        }
        Self { up: live.is_some(), memory: live.map_or(0, |p| p.1), snapshot, reporting: true, ..Self::default() }
    }

    fn render(&self, path: &str, json: bool) -> String {
        let s = &self.snapshot;
        let t = &s.totals;
        if json {
            let events = t.events.iter().map(|(time, kind, file)| {
                format!(r#"{{"time":"{}","kind":"{kind}","file":{}}}"#, local_time(*time), quote(file))
            }).collect::<Vec<_>>().join(",");
            format!(r#"{{"path":{},"up":{},"managed":{},"enabled":{},"reporting":{},"agents":{},"saves":{},"merges":{},"conflicts":{},"behind_seconds":{},"to_merge":{},"memory_bytes":{},"events":[{events}]}}"#,
                quote(path), self.up, self.managed, self.enabled, self.reporting, s.agents, t.saves, t.merges, t.conflicts, s.behind.0, s.behind.1, self.memory)
        } else {
            let state = if self.up { "up" } else { "down" };
            let counts = if self.reporting {
                format!("{} agents in the last minute, {} saves, {} merges, {} conflicts today",
                    s.agents, t.saves, t.merges, t.conflicts)
            } else {
                "counters unavailable".into()
            };
            let behind = if s.behind.0 > 0 {
                format!("\n      BEHIND by {} seconds, {} saves wait to be merged. Use fewer agents at a time.", s.behind.0, s.behind.1)
            } else {
                String::new()
            };
            format!("{state:4}  {}  {counts}  {:.1} MiB{behind}", quote(path), self.memory as f64 / 1048576.0)
        }
    }
}

// Add services which have not reported yet, including older builds.
// Foreground daemons and containers can run without systemd.
fn services(folders: &mut BTreeMap<String, Folder>) {
    let Ok(output) = Command::new("systemctl").args(["show", "swarmd@*.service", "--property=Id,MainPID,ActiveState,UnitFileState"]).output() else { return };
    for unit in String::from_utf8_lossy(&output.stdout).split("\n\n") {
        let field = |name: &str| unit.lines().find_map(|l| l.strip_prefix(name)).unwrap_or("");
        let Some(instance) = field("Id=").strip_prefix("swarmd@").and_then(|s| s.strip_suffix(".service")) else { continue };
        let Ok(path) = Command::new("systemd-escape").args(["--unescape", "--path", "--", instance]).output() else { continue };
        if !path.status.success() { continue; }
        let path = String::from_utf8_lossy(&path.stdout);
        let folder = folders.entry(path.strip_suffix('\n').unwrap_or(&path).into()).or_default();
        folder.enabled = matches!(field("UnitFileState="), "enabled" | "enabled-runtime");
        let pid = field("MainPID=").parse().unwrap_or(0);
        folder.managed = field("ActiveState=") == "active";
        if folder.managed && pid != folder.snapshot.pid {
            folder.up = true;
            folder.snapshot = Snapshot::default();
            folder.reporting = false;
            folder.memory = process(pid).map_or(0, |p| p.1);
        }
    }
}

fn place(root: &Path) -> PathBuf {
    let mut hash = DefaultHasher::new();
    root.hash(&mut hash);
    Path::new(RUN).join(format!("{:016x}.state", hash.finish()))
}

/// How many agents saved in `root` in the last minute, if swarmd is on there.
pub fn agents(root: &Path) -> usize {
    Snapshot::read(&place(root)).filter(|s| Path::new(&s.path) == root).map(Folder::load).filter(|f| f.up).map_or(0, |f| f.snapshot.agents)
}

pub fn status(json: bool) -> io::Result<()> {
    let mut folders = BTreeMap::new();
    match fs::read_dir(RUN) {
        Ok(dir) => for entry in dir {
            let path = entry?.path();
            if path.extension().is_some_and(|s| s == "state") {
                if let Some(snapshot) = Snapshot::read(&path) {
                    folders.insert(snapshot.path.clone(), Folder::load(snapshot));
                }
            }
        },
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    services(&mut folders);
    folders.retain(|path, f| f.up || f.enabled || Path::new(path).is_dir());
    let lines = folders.iter().map(|(path, folder)| folder.render(path, json)).collect::<Vec<_>>();
    let mut out = io::stdout().lock();
    if json {
        writeln!(out, r#"{{"folders":[{}]}}"#, lines.join(","))
    } else if lines.is_empty() {
        writeln!(out, "No folders. Run swarmd on to watch this folder.")
    } else {
        writeln!(out, "{}", lines.join("\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writers_events_and_restart() {
        let dir = std::env::temp_dir().join(format!("swarmd-stats-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let path = Path::new("/project with space\nand a quote \"");
        let file = dir.join("test.state");
        let mut stats = Stats::open(path, file.clone()).unwrap();
        for writer in [1, 1, 2] {
            stats.save(writer);
        }
        stats.writers.insert(3, Instant::now() - std::time::Duration::from_secs(65));
        for _ in 0..22 {
            stats.note(now(), "merged-as-code", Path::new("code.rs"));
        }
        stats.note(now(), "rescan", path);
        stats.note(now(), "CONFLICT", Path::new("a b\n\".txt"));
        stats.behind(8, 5000);
        stats.publish().unwrap();
        let folder = Folder::load(Snapshot::read(&file).unwrap());
        assert!(folder.up);
        assert_eq!(folder.snapshot.path, path.to_str().unwrap());
        assert_eq!(folder.snapshot.agents, 2);
        let json = folder.render(&folder.snapshot.path, true);
        assert!(json.contains(r#""file":"a b\n\".txt""#));
        assert!(json.contains(r#""saves":3,"merges":22,"conflicts":1"#));
        assert!(json.contains(r#""behind_seconds":8,"to_merge":5000"#));
        assert!(folder.render("/x", false).contains("BEHIND by 8 seconds, 5000 saves"));
        assert_eq!(folder.snapshot.totals.events.len(), 20);
        let restarted = Stats::open(path, file.clone()).unwrap();
        assert_eq!(restarted.snapshot.totals.saves, 3);
        assert_eq!(restarted.snapshot.agents, 0);
        fs::remove_file(file).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn daily_totals_and_liveness() {
        let pid = std::process::id();
        let mut s = Snapshot {
            pid, start: process(pid).unwrap().0, agents: 3, updated: now() - 10, ..Snapshot::default()
        };
        s.totals.saves = 5;
        let mut stale = Folder::load(s);
        assert!(!stale.up);
        assert_eq!(stale.snapshot.agents, 0);
        stale.snapshot.advance(now() + 2 * 86400);
        assert_eq!(stale.snapshot.totals.saves, 0);
        stale.snapshot.start += 1;
        stale.snapshot.updated = now();
        assert!(!Folder::load(stale.snapshot).up);
        assert!(Snapshot::decode("/invalid\0partial").is_none());
    }
}
