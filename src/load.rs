//! Made-up agents for testing: a separate process that only uses ordinary file calls.
use super::*;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

pub struct Rng(pub u64);
impl Rng {
    pub fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
}

const FUNCS: usize = 40;

fn source(seed: usize) -> String {
    (0..FUNCS)
        .map(|f| format!("fn f{seed}_{f}() {{\n    // body {f}\n    let a = {f};\n    let b = a + 1;\n    let c = b * a;\n    println!(\"{{c}}\");\n    // end {f}\n}}\n\n"))
        .collect()
}

/// One agent edit: a uniquely tagged line inside a random function.
fn edit(body: &str, func: usize, tag: &str) -> String {
    let at = format!("    // body {func}\n");
    body.replacen(&at, &format!("{at}    // {tag}\n"), 1)
}

fn save(path: &Path, body: &str) {
    // Temp file plus rename: what editors and coding agents do.
    let tmp = path.with_extension(format!("tmp{}{:?}", std::process::id(), std::thread::current().id()));
    fs::write(&tmp, body).unwrap();
    fs::rename(&tmp, path).unwrap();
}

fn find_tracked(dir: &Path, i: usize, emptied: Option<&Mutex<std::collections::HashSet<PathBuf>>>) -> Option<(PathBuf, String)> {
    // Under churn the file moves between two names while others edit.
    let names = [dir.join(format!("f{i}.rs")), dir.join(format!("g{i}.rs"))];
    (0..200).find_map(|_| names.iter().find_map(|p| {
        let b = fs::read_to_string(p).ok()?;
        if b.is_empty() {
            if let Some(set) = emptied { set.lock().unwrap().insert(p.clone()); }
            return None;
        }
        Some((p.clone(), b))
    }).or_else(|| { std::thread::sleep(Duration::from_millis(1)); None }))
}

fn find(dir: &Path, i: usize) -> Option<(PathBuf, String)> {
    find_tracked(dir, i, None)
}

fn flip(dir: &Path, i: usize) {
    if let Some((p, _)) = find(dir, i) {
        let c = if p.ends_with(format!("f{i}.rs")) { 'g' } else { 'f' };
        fs::rename(&p, dir.join(format!("{c}{i}.rs"))).ok();
    }
}

/// One edit: read, think for `gap`, save. With TOOLS=1 each runs as its own
/// process, the way codemods and formatters do.
///
/// A `tag` of `new:old` puts the new line where the line tagged `old` is, and `:old` only
/// takes that one out. False when the file or that line is not there.
pub fn one(dir: &Path, i: usize, func: usize, tag: &str, style: &str, gap: Duration) -> bool {
    let Some((p, body)) = find(dir, i) else { return false };
    std::thread::sleep(gap);
    let new = match tag.split_once(':') {
        Some((tag, old)) => {
            let line = format!("    // {old}\n");
            if !body.contains(&line) { return false }
            body.replacen(&line, &if tag.is_empty() { String::new() } else { format!("    // {tag}\n") }, 1)
        }
        None => edit(&body, func, tag),
    };
    if style == "inplace" { fs::write(&p, new).unwrap() } else { save(&p, &new) }
    true
}

/// One agent's edits. With style `edit` also returns the lines it took out again.
pub fn agent(dir: &Path, a: usize, calls: usize, hot: usize, style: &str) -> (Vec<(usize, String)>, Vec<String>) {
    let (gap, pause) = (env_ms("GAP_MS", 2), env_ms("PAUSE_MS", 200));
    let tools = std::env::var_os("TOOLS").is_some();
    let mut r = Rng(0x9E37_79B9 ^ ((a as u64 + 1) * 7919));
    // With style `edit`, the lines of our own that should still be there, and those
    // that should not.
    let (mut mine, mut removed) = (Vec::<(usize, String)>::new(), vec![]);
    (0..calls).for_each(|k| {
        std::thread::sleep(pause / 2 + Duration::from_micros(r.below(pause.as_micros().max(1) as usize) as u64));
        let mut i = r.below(hot);
        let (func, tag) = (r.below(FUNCS), format!("TAG-{a}-{k}-"));
        if style == "churn" && k % 10 == 9 { return flip(dir, i) }
        // A quarter of the edits change or take out a line written before.
        let old = (style == "edit" && !mine.is_empty() && r.below(4) == 0).then(|| mine.swap_remove(r.below(mine.len())));
        let what = match &old {
            Some((at, old)) => { i = *at; if r.below(2) == 0 { format!("{tag}:{old}") } else { format!(":{old}") } }
            None => tag.clone(),
        };
        let how: &str = match style { "mixed" | "edit" => if a % 2 == 0 { "inplace" } else { "rename" }, s => s };
        let ok = if tools {
            let (i, f, g) = (i.to_string(), func.to_string(), gap.as_millis().to_string());
            std::process::Command::new("/proc/self/exe").arg("one").arg(dir).args([i.as_str(), &f, &what, how, &g]).status().unwrap().success()
        } else {
            one(dir, i, func, &what, how, gap)
        };
        // Not there to change: a merge that is late, or a loss. The end will tell.
        if !ok { return mine.extend(old) }
        removed.extend(old.map(|x| x.1));
        if !what.starts_with(':') { mine.push((i, tag)) }
    });
    (mine, removed)
}

/// Worker pools for POOL=1: open on the agent thread, write on a write-pool thread,
/// close (and rename) on a separate close-pool thread, all within one process.
struct IoPools {
    write: Option<std::sync::mpsc::Sender<(fs::File, String, std::sync::mpsc::Sender<fs::File>)>>,
    close: Option<std::sync::mpsc::Sender<(fs::File, Option<(PathBuf, PathBuf)>, std::sync::mpsc::Sender<()>)>>,
    threads: Vec<std::thread::JoinHandle<()>>,
}

impl IoPools {
    fn new(n: usize) -> Self {
        use std::io::Write;
        let (wtx, wrx) = std::sync::mpsc::channel::<(fs::File, String, std::sync::mpsc::Sender<fs::File>)>();
        let (ctx, crx) = std::sync::mpsc::channel::<(fs::File, Option<(PathBuf, PathBuf)>, std::sync::mpsc::Sender<()>)>();
        let (wrx, crx) = (Arc::new(Mutex::new(wrx)), Arc::new(Mutex::new(crx)));
        let mut threads = Vec::with_capacity(n * 2);
        for _ in 0..n {
            let rx = wrx.clone();
            threads.push(std::thread::spawn(move || loop {
                let job = rx.lock().unwrap().recv();
                let Ok((mut f, body, done)) = job else { break };
                f.write_all(body.as_bytes()).unwrap();
                done.send(f).ok();
            }));
            let rx = crx.clone();
            threads.push(std::thread::spawn(move || loop {
                let job = rx.lock().unwrap().recv();
                let Ok((f, mv, done)) = job else { break };
                drop(f);
                if let Some((tmp, path)) = mv { fs::rename(&tmp, &path).unwrap(); }
                done.send(()).ok();
            }));
        }
        Self { write: Some(wtx), close: Some(ctx), threads }
    }

    fn save(&self, path: &Path, body: String, inplace: bool) {
        let (f, mv) = if inplace {
            (fs::OpenOptions::new().write(true).create(true).truncate(true).open(path).unwrap(), None)
        } else {
            let tmp = path.with_extension(format!("tmp{}{:?}", std::process::id(), std::thread::current().id()));
            (fs::File::create(&tmp).unwrap(), Some((tmp, path.to_path_buf())))
        };
        let (wtx, wrx) = std::sync::mpsc::channel();
        self.write.as_ref().unwrap().send((f, body, wtx)).unwrap();
        let f = wrx.recv().unwrap();
        let (ctx, crx) = std::sync::mpsc::channel();
        self.close.as_ref().unwrap().send((f, mv, ctx)).unwrap();
        crx.recv().unwrap();
    }
}

impl Drop for IoPools {
    fn drop(&mut self) {
        self.write.take();
        self.close.take();
        for h in self.threads.drain(..) { h.join().ok(); }
    }
}

/// One shared worker pool for POOL=all (default 4 threads, 8 for style `claude`,
/// POOL_THREADS to change it). Every individual step (open, read, write, fsync, close, rename)
/// is submitted as its own job, so the same few threads serve many agents in turn.
struct SharedPool {
    tx: Option<std::sync::mpsc::Sender<Box<dyn FnOnce() + Send>>>,
    threads: Vec<std::thread::JoinHandle<()>>,
    seq: AtomicU64,
}

impl SharedPool {
    fn new(n: usize) -> Self {
        let (tx, rx) = std::sync::mpsc::channel::<Box<dyn FnOnce() + Send>>();
        let rx = Arc::new(Mutex::new(rx));
        let mut threads = Vec::with_capacity(n);
        for _ in 0..n {
            let rx = rx.clone();
            threads.push(std::thread::spawn(move || loop {
                let job = rx.lock().unwrap().recv();
                let Ok(f) = job else { break };
                f();
            }));
        }
        Self { tx: Some(tx), threads, seq: AtomicU64::new(1) }
    }

    fn run<R: Send + 'static>(&self, f: impl FnOnce() -> R + Send + 'static) -> R {
        let (rtx, rrx) = std::sync::mpsc::channel();
        self.tx.as_ref().unwrap().send(Box::new(move || { rtx.send(f()).ok(); })).unwrap();
        rrx.recv().unwrap()
    }

    fn read_file(&self, p: PathBuf) -> Option<String> {
        let f = self.run(move || fs::File::open(&p).ok())?;
        let (f, body) = self.run(move || {
            use std::io::Read;
            let mut f = f;
            let mut s = String::new();
            let ok = f.read_to_string(&mut s).is_ok();
            (f, ok.then_some(s))
        });
        self.run(move || drop(f));
        body
    }

    fn find(&self, dir: &Path, i: usize, emptied: Option<&Mutex<std::collections::HashSet<PathBuf>>>) -> Option<(PathBuf, String)> {
        let names = [dir.join(format!("f{i}.rs")), dir.join(format!("g{i}.rs"))];
        (0..200).find_map(|_| {
            names.iter()
                .find_map(|p| {
                    let b = self.read_file(p.clone())?;
                    if b.is_empty() {
                        if let Some(set) = emptied { set.lock().unwrap().insert(p.clone()); }
                        return None;
                    }
                    Some((p.clone(), b))
                })
                .or_else(|| { std::thread::sleep(Duration::from_millis(1)); None })
        })
    }

    /// Mimic Claude Code's exact file-edit sequence on one shared thread pool:
    /// extra O_RDONLY|O_NONBLOCK|O_NOFOLLOW open+close probes, then temp file opened through
    /// `/proc/self/fd/<dirfd>/<name>.tmp.<pid>.<12hex>` with O_WRONLY|O_CREAT|O_EXCL|O_NOFOLLOW,
    /// write, fsync, close, and rename — each step a separate pool job.
    fn save_claude(&self, path: &Path, body: String) {
        use std::os::fd::{AsRawFd, FromRawFd};
        use std::os::unix::ffi::OsStrExt;
        for _ in 0..2 {
            let p = path.to_path_buf();
            let f = self.run(move || {
                let c = CString::new(p.as_os_str().as_bytes()).ok()?;
                let fd = unsafe { libc::open(c.as_ptr(), libc::O_RDONLY | libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_CLOEXEC) };
                (fd >= 0).then(|| unsafe { fs::File::from_raw_fd(fd) })
            });
            if let Some(f) = f {
                self.run(move || drop(f));
            }
        }
        let parent = path.parent().unwrap_or(Path::new(".")).to_path_buf();
        let dir = self.run(move || {
            let c = CString::new(parent.as_os_str().as_bytes()).unwrap();
            let fd = unsafe { libc::open(c.as_ptr(), libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC) };
            assert!(fd >= 0, "open dir {}: {}", parent.display(), std::io::Error::last_os_error());
            unsafe { fs::File::from_raw_fd(fd) }
        });
        let base = path.file_name().unwrap().to_string_lossy();
        let n = self.seq.fetch_add(1, Ordering::Relaxed);
        let hex = n.wrapping_mul(0x9E37_79B9_7F4A_7C15) & 0xFFFF_FFFF_FFFF;
        let tmp_name = format!("{base}.tmp.{}.{hex:012x}", std::process::id());
        let tmp = path.with_file_name(&tmp_name);
        let proc_path = format!("/proc/self/fd/{}/{tmp_name}", dir.as_raw_fd());
        let f = self.run(move || {
            let c = CString::new(proc_path.as_bytes()).unwrap();
            let fd = unsafe {
                libc::open(
                    c.as_ptr(),
                    libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                    0o644 as libc::c_uint,
                )
            };
            assert!(fd >= 0, "open {proc_path}: {}", std::io::Error::last_os_error());
            drop(dir);
            unsafe { fs::File::from_raw_fd(fd) }
        });
        let f = self.run(move || {
            use std::io::Write;
            let mut f = f;
            f.write_all(body.as_bytes()).unwrap();
            f
        });
        let f = self.run(move || {
            let rc = unsafe { libc::fsync(f.as_raw_fd()) };
            assert_eq!(rc, 0, "fsync: {}", std::io::Error::last_os_error());
            f
        });
        self.run(move || drop(f));
        let dst = path.to_path_buf();
        self.run(move || {
            fs::rename(&tmp, &dst).unwrap();
        });
    }

    fn save(&self, path: &Path, body: String, inplace: bool) {
        if inplace {
            let p = path.to_path_buf();
            let f = self.run(move || fs::OpenOptions::new().write(true).create(true).truncate(true).open(&p).unwrap());
            let f = self.run(move || { use std::io::Write; let mut f = f; f.write_all(body.as_bytes()).unwrap(); f });
            self.run(move || drop(f));
        } else {
            let tmp = path.with_extension(format!("tmp{}{:?}", std::process::id(), std::thread::current().id()));
            let t = tmp.clone();
            let f = self.run(move || fs::File::create(&t).unwrap());
            let f = self.run(move || { use std::io::Write; let mut f = f; f.write_all(body.as_bytes()).unwrap(); f });
            self.run(move || drop(f));
            let dst = path.to_path_buf();
            self.run(move || fs::rename(&tmp, &dst).unwrap());
        }
    }
}

impl Drop for SharedPool {
    fn drop(&mut self) {
        self.tx.take();
        for h in self.threads.drain(..) { h.join().ok(); }
    }
}

enum PoolMode {
    Split(IoPools),
    Shared(SharedPool),
}

impl PoolMode {
    fn from_env(claude: bool) -> Option<Arc<Self>> {
        if claude {
            let n = std::env::var("POOL_THREADS").ok().and_then(|s| s.parse().ok()).filter(|&n| n > 0).unwrap_or(8);
            return Some(Arc::new(Self::Shared(SharedPool::new(n))));
        }
        let v = std::env::var("POOL").ok()?;
        if v == "0" || v.is_empty() { return None }
        if v == "all" {
            let n = std::env::var("POOL_THREADS").ok().and_then(|s| s.parse().ok()).filter(|&n| n > 0).unwrap_or(4);
            Some(Arc::new(Self::Shared(SharedPool::new(n))))
        } else {
            Some(Arc::new(Self::Split(IoPools::new(16))))
        }
    }

    fn find(&self, dir: &Path, i: usize, emptied: Option<&Mutex<std::collections::HashSet<PathBuf>>>) -> Option<(PathBuf, String)> {
        match self {
            Self::Split(_) => find_tracked(dir, i, emptied),
            Self::Shared(p) => p.find(dir, i, emptied),
        }
    }

    fn save(&self, path: &Path, body: String, style: &str) {
        match self {
            Self::Split(p) => p.save(path, body, style == "inplace"),
            Self::Shared(p) if style == "claude" => p.save_claude(path, body),
            Self::Shared(p) => p.save(path, body, style == "inplace"),
        }
    }
}

/// Raise `RLIMIT_NOFILE` up to the hard limit so high-agent hammer runs do not die mid-run with
/// `EMFILE` when the soft limit is 1024; fail fast with a clear message if the hard limit is still too low.
fn ensure_nofile(agents: usize, style: &str) {
    let need = (agents * if style == "claude" { 2 } else { 1 } + 128) as libc::rlim_t;
    let mut rl = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut rl) } != 0 {
        return;
    }
    let want = need.max(65536).min(rl.rlim_max);
    if rl.rlim_cur < want {
        rl.rlim_cur = want;
        let _ = unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &rl) };
        let _ = unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut rl) };
    }
    if rl.rlim_cur < need {
        eprintln!(
            "hammer: open file limit ({}, hard {}) is too low for {} agents (need at least {}); raise ulimit -n",
            rl.rlim_cur, rl.rlim_max, agents, need
        );
        std::process::exit(2);
    }
}

/// Agents as a separate process from the daemon, using plain file I/O.
pub fn hammer(root: &Path, agents: usize, calls: usize, hot: usize, style: &str) {
    ensure_nofile(agents, style);
    let dir = root.join("src");
    let gap = env_ms("GAP_MS", 2);
    let pause = env_ms("PAUSE_MS", 200);
    let tools = std::env::var_os("TOOLS").is_some();
    let pools = PoolMode::from_env(style == "claude");
    let emptied = Arc::new(Mutex::new(std::collections::HashSet::<PathBuf>::new()));
    let t0 = Instant::now();
    let hs: Vec<_> = (0..agents).map(|a| {
        let (dir, style, pools, emptied) = (dir.clone(), style.to_string(), pools.clone(), emptied.clone());
        std::thread::spawn(move || {
            if style == "edit" {
                // Changing a line of one's own is only told apart from a peer's work when
                // each agent is a process of its own, as agents are.
                let (a, calls, hot) = (a.to_string(), calls.to_string(), hot.to_string());
                let out = std::process::Command::new("/proc/self/exe").arg("agent").arg(&dir).args([a, calls, hot, style]).stderr(std::process::Stdio::inherit()).output().unwrap();
                assert!(out.status.success(), "agent failed");
                let (mut mine, mut removed) = (vec![], vec![]);
                String::from_utf8_lossy(&out.stdout).lines().for_each(|l| match l.split_once(' ') {
                    Some(("-", t)) => removed.push(t.to_string()),
                    Some((i, t)) => mine.push((i.parse().unwrap(), t.to_string())),
                    None => {}
                });
                return (mine, removed);
            }
            let mut r = Rng(0x9E37_79B9 ^ ((a as u64 + 1) * 7919));
            let mine: Vec<(usize, String)> = (0..calls).filter_map(|k| {
                std::thread::sleep(pause / 2 + Duration::from_micros(r.below(pause.as_micros().max(1) as usize) as u64));
                let i = r.below(hot);
                let (func, tag) = (r.below(FUNCS), format!("TAG-{a}-{k}-"));
                if style == "churn" && k % 10 == 9 {
                    flip(&dir, i);
                    return None;
                }
                let how: &str = if a % 2 == 0 && style == "mixed" { "inplace" } else { &style };
                let ok = if tools {
                    let (i, f, g) = (i.to_string(), func.to_string(), gap.as_millis().to_string());
                    std::process::Command::new("/proc/self/exe").arg("one").arg(&dir).args([i.as_str(), &f, &tag, how, &g]).status().unwrap().success()
                } else if let Some(pools) = &pools {
                    match pools.find(&dir, i, Some(&emptied)) {
                        Some((p, body)) => {
                            std::thread::sleep(gap);
                            let new = edit(&body, func, &tag);
                            pools.save(&p, new, how);
                            true
                        }
                        None => false,
                    }
                } else {
                    match find_tracked(&dir, i, Some(&emptied)) {
                        Some((p, body)) => {
                            std::thread::sleep(gap);
                            let new = edit(&body, func, &tag);
                            if how == "inplace" { fs::write(&p, new).unwrap() } else { save(&p, &new) }
                            true
                        }
                        None => false,
                    }
                };
                if !ok { return None }
                Some((i, tag))
            }).collect();
            (mine, vec![])
        })
    }).collect();
    let done: Vec<_> = hs.into_iter().map(|h| h.join().unwrap()).collect();
    drop(pools);
    let wrote: Vec<String> = done.iter().flat_map(|x| x.0.iter().map(|x| x.1.clone())).collect();
    let removed: Vec<&String> = done.iter().flat_map(|x| &x.1).collect();
    let wall = t0.elapsed().as_secs_f64();
    // Wait for the daemon to get through it all, then until nothing has changed for a second.
    let done = Instant::now();
    let through = !watched(root) || fence(root);
    let looks = || -> Vec<_> { fs::read_dir(&dir).into_iter().flatten().flatten().filter_map(|e| stamp(&e.path())).collect() };
    let (mut last, mut quiet) = (looks(), Instant::now());
    // A long backlog of files merely read, not yet merged, can look quiet for over a second.
    while quiet.elapsed() < env_ms("QUIET_MS", 1000) && done.elapsed() < Duration::from_secs(90) {
        std::thread::sleep(Duration::from_millis(5));
        let now = looks();
        if now != last { (last, quiet) = (now, Instant::now()) }
    }
    let behind = quiet.duration_since(done).as_millis();
    let read = |p: &Path| -> String {
        fs::read_dir(p).into_iter().flatten().flatten().filter_map(|e| {
            let path = e.path();
            let s = fs::read_to_string(&path).ok()?;
            if s.is_empty() { emptied.lock().unwrap().insert(path); }
            Some(s)
        }).collect()
    };
    let all = read(&dir);
    let kept: String = fs::read_dir(root.join(".git/swarmd")).into_iter().flatten().flatten().filter(|e| e.file_name().to_string_lossy().starts_with("conflict-")).filter_map(|e| fs::read_to_string(e.path()).ok()).collect();
    let notes = |s: &str| s.split_inclusive('\n').filter(|l| l.ends_with('\n')).filter_map(|l| l.rfind("// ").map(|i| l[i + 3..l.len() - 1].to_string())).fold(HashMap::<String, usize>::new(), |mut m, t| { *m.entry(t).or_default() += 1; m });
    let (there, aside) = (notes(&all), notes(&kept));
    let missing: Vec<_> = wrote.iter().filter(|t| !there.contains_key(*t)).collect();
    let refused = missing.iter().filter(|t| aside.contains_key(**t)).count();
    let dup = wrote.iter().filter(|t| there.get(*t).is_some_and(|n| *n > 1)).count();
    let shrunk = emptied.lock().unwrap().len();
    // Inside a conflict a line may show that one side took out. Elsewhere it has come back.
    let plain = notes(&outside_conflicts(&all));
    let back = removed.iter().filter(|t| plain.contains_key(**t)).count();
    if missing.len() > refused || back > 0 { fs::write(root.with_extension("missing"), missing.iter().map(|t| format!("// {t}\n")).chain(removed.iter().filter(|t| plain.contains_key(**t)).map(|t| format!("back {t}\n"))).collect::<String>()).ok(); }
    if !through { println!("UNFINISHED: the daemon is still busy with these saves, so LOST below means nothing") }
    println!("{style:8} agents={agents:3} hot={hot} gap={gap:?} pause={pause:?} edits={} LOST={} kept-aside={refused} duplicated={dup} back={back} markers={} emptied={shrunk} files={} {:.0} edits/s behind={behind}ms", wrote.len() + removed.len(), missing.len() - refused, all.matches("<<<<<<<").count(), fs::read_dir(&dir).unwrap().count(), (wrote.len() + removed.len()) as f64 / wall);
}

fn outside_conflicts(text: &str) -> String {
    let mut depth = 0usize;
    text.split_inclusive('\n').filter(|l| {
        if l.starts_with("<<<<<<< ") { depth += 1 }
        if l.starts_with(">>>>>>> ") { depth = depth.saturating_sub(1); return false }
        depth == 0
    }).collect()
}

/// Is a daemon at work on this folder?
fn watched(root: &Path) -> bool {
    let end = format!("\0watch\0{}\0", root.canonicalize().unwrap().display());
    fs::read_dir("/proc").unwrap().flatten().any(|e| fs::read(e.path().join("cmdline")).is_ok_and(|c| c.ends_with(end.as_bytes())))
}

/// Two saves that collide on purpose, after all others. Saves are handled in order, so once
/// both are in the file the daemon has been through everything before them. On a busy
/// machine it can go for seconds without a turn, which looks just like being finished.
fn fence(root: &Path) -> bool {
    let p = root.join("fence.txt");
    fs::write(&p, "one\ntwo\nthree\nfour\n").unwrap();
    let both = std::sync::Barrier::new(2);
    std::thread::scope(|s| for (at, mine) in [("one\n", "one\nfirst\n"), ("four\n", "four\nlast\n")] {
        let (p, both) = (&p, &both);
        s.spawn(move || {
            let body = fs::read_to_string(p).unwrap();
            both.wait();
            save(p, &body.replace(at, mine));
        });
    });
    let t = Instant::now();
    let met = || fs::read_to_string(&p).is_ok_and(|b| b.contains("first\n") && b.contains("last\n"));
    while !met() {
        if t.elapsed() > Duration::from_secs(90) { return false }
        std::thread::sleep(Duration::from_millis(5));
    }
    fs::remove_file(&p).ok();
    true
}

/// Read a file and save it as it is, as a formatter with nothing to do might.
pub fn again(p: &Path, how: &str) {
    let Ok(body) = fs::read_to_string(p) else { return };
    if how == "inplace" { fs::write(p, body).unwrap() } else { save(p, &body) }
}

pub fn seed(root: &Path, n: usize) {
    for d in ["src", ".git"] { fs::create_dir_all(root.join(d)).unwrap() }
    (0..n).for_each(|i| fs::write(root.join(format!("src/f{i}.rs")), source(i)).unwrap());
}

fn mine(body: &str, a: usize) -> (u64, usize) {
    let mark = format!("    // E{a}-");
    body.lines().filter_map(|l| l.strip_prefix(&mark)?.parse::<u64>().ok()).fold((0, 0), |(n, c), x| (x.max(n), c + 1))
}

fn replace_mine(body: &str, a: usize, func: usize, next: u64) -> String {
    let (mark, line) = (format!("    // E{a}-"), format!("    // E{a}-{next}\n"));
    let kept: String = body.split_inclusive('\n').filter(|l| !l.starts_with(&mark)).collect();
    let at = format!("    // body {func}\n");
    kept.replacen(&at, &format!("{at}{line}"), 1)
}

/// One `endure` edit as its own process (like `sed -i` or an in-place formatter).
/// Returns 0 on success, 2 if the file does not yet hold `expect` (or is unreadable) so the
/// caller can run its retry / LOST / DOUBLED check.
pub fn step(p: &Path, a: usize, func: usize, expect: Option<u64>, next: u64, how: &str) -> i32 {
    let Some(body) = (0..200).find_map(|_| {
        fs::read_to_string(p).ok().filter(|b| !b.is_empty())
            .or_else(|| { std::thread::sleep(Duration::from_millis(1)); None })
    }) else { return 2 };
    if let Some(want) = expect {
        if mine(&body, a) != (want, (want > 0) as usize) {
            return 2;
        }
    }
    let new = replace_mine(&body, a, func, next);
    if how == "inplace" { fs::write(p, new).unwrap() } else { save(p, &new) }
    0
}

#[test]
fn step_edits_in_place_and_by_rename_and_checks_expected() {
    let dir = std::env::temp_dir().join(format!("swarmd-step-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let p = dir.join("f0.rs");
    fs::write(&p, source(0)).unwrap();
    // Mismatch returns 2 without modifying the file.
    assert_eq!(step(&p, 3, 2, Some(1), 2, "inplace"), 2);
    assert_eq!(mine(&fs::read_to_string(&p).unwrap(), 3), (0, 0));
    // Initial inplace edit succeeds and advances 0 -> 1.
    assert_eq!(step(&p, 3, 2, Some(0), 1, "inplace"), 0);
    assert_eq!(mine(&fs::read_to_string(&p).unwrap(), 3), (1, 1));
    // Subsequent rename edit checks 1 and advances 1 -> 2.
    assert_eq!(step(&p, 3, 2, Some(1), 2, "rename"), 0);
    assert_eq!(mine(&fs::read_to_string(&p).unwrap(), 3), (2, 1));
    // `expect = None` writes unconditionally.
    assert_eq!(step(&p, 3, 2, None, 3, "rename"), 0);
    assert_eq!(mine(&fs::read_to_string(&p).unwrap(), 3), (3, 1));
    fs::remove_dir_all(&dir).ok();
}

/// Runs for hours. Every agent owns one line in each of four files and keeps raising its
/// number, so files do not grow. Each visit first checks that the last edit is still there.
/// With TOOLS=1 each edit runs as a child process of its own (half in-place, half temp+rename).
/// With EACH=64 there is a program for every 64 agents, as with Claude Code, and not one for all.
/// None of its agents share a file. With TOGETHER=16 as well, all 16 agents of a file are in one program.
/// One visit in eight saves the file as it was, which can undo what a peer just did if the same program
/// read that (known gap 7). With FORMATTER=1 a program of its own does it.
pub fn endure(root: &Path, agents: usize, files: usize, minutes: usize, pause: usize, style: Option<&str>) {
    const HOMES: usize = 4;
    crate::daemon::allow_many_files(); // systemd-inhibit sets it back to 1,024
    if let Some(each) = std::env::var("EACH").ok().and_then(|n| n.parse().ok()) { return programs(root, agents, files, minutes, pause, style, each) }
    // Which agents of the many are ours, if we are one of those programs.
    let ours = std::env::var("FIRST").ok().and_then(|n| n.parse::<usize>().ok()).map(|n| n..n + agents);
    let (alone, ours) = (ours.is_none(), ours.unwrap_or(0..agents));
    let (dir, t0) = (root.join("src"), Instant::now());
    let (pause, end) = (Duration::from_secs(pause as u64), Duration::from_secs(minutes as u64 * 60));
    assert!(ours.end * HOMES <= files * FUNCS / 2, "too many agents for that many files");
    let tools = std::env::var_os("TOOLS").is_some();
    // Agents that follow each other have different files, or with TOGETHER=16 the same ones, 16 on each.
    let together = std::env::var("TOGETHER").ok().and_then(|n| n.parse::<usize>().ok()).filter(|n| (1..=FUNCS / 2).contains(n));
    let place = move |a: usize, h: usize| match together {
        Some(n) => ((a / n * HOMES + h) % files, a % n * 2),
        None => ((a * HOMES + h) % files, (a * HOMES + h) / files * 2),
    };
    let (edits, lost, doubled, late, gone, stop) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)), Arc::new(AtomicBool::new(false)));
    let gone_files: Arc<std::sync::Mutex<std::collections::HashSet<usize>>> = Arc::new(std::sync::Mutex::new(std::collections::HashSet::new()));
    let claude = style == Some("claude")
        || std::env::var("STYLE").as_deref() == Ok("claude")
        || std::env::var("POOL").as_deref() == Ok("claude");
    let all_inplace = !claude && std::env::var_os("INPLACE").is_some();
    let all_rename = std::env::var_os("RENAME").is_some();
    let formatter = std::env::var_os("FORMATTER").is_some();
    let pools = PoolMode::from_env(claude);
    let hs: Vec<_> = ours.clone().map(|a| {
        let (dir, edits, lost, doubled, late, gone, gone_files, stop, pools) = (dir.clone(), edits.clone(), lost.clone(), doubled.clone(), late.clone(), gone.clone(), gone_files.clone(), stop.clone(), pools.clone());
        std::thread::Builder::new().stack_size(128 << 10).spawn(move || {
            let mut r = Rng(0x9E37_79B9 ^ ((a as u64 + 1) * 7919));
            let mut last = [0u64; HOMES];
            let read_it = |i: usize| match &pools {
                Some(p) => p.find(&dir, i, None),
                None => find(&dir, i),
            };
            for h in (0..HOMES).cycle() {
                let until = Instant::now() + pause / 2 + Duration::from_micros(r.below(pause.as_micros().max(1) as usize) as u64);
                while Instant::now() < until {
                    if stop.load(Ordering::Relaxed) { return last }
                    std::thread::sleep(until.saturating_duration_since(Instant::now()).min(Duration::from_secs(1)));
                }
                let (i, func) = place(a, h);
                let p = dir.join(format!("f{i}.rs"));
                let inplace = !claude && !all_rename && (all_inplace || a % 2 == 0);
                let save_style = if claude { "claude" } else if inplace { "inplace" } else { "rename" };
                if tools && pools.is_none() {
                    // Formatters often save a file they had nothing to change in.
                    if r.below(8) == 0 {
                        std::process::Command::new("/proc/self/exe").args(["again", p.to_str().unwrap(), save_style]).status().unwrap();
                    }
                    let next = last[h] + 1;
                    let (a_s, f_s, e_s, n_s) = (a.to_string(), func.to_string(), last[h].to_string(), next.to_string());
                    let st = std::process::Command::new("/proc/self/exe")
                        .args(["step", p.to_str().unwrap(), &a_s, &f_s, &e_s, &n_s, save_style])
                        .status().unwrap();
                    if st.success() {
                        last[h] = next;
                        edits.fetch_add(1, Ordering::Relaxed);
                        continue;
                    }
                }
                let mut body = match read_it(i) {
                    Some((_, b)) => b,
                    None => {
                        let gt = Instant::now();
                        let mut got = None;
                        while gt.elapsed() < Duration::from_secs(5) && !stop.load(Ordering::Relaxed) {
                            if let Some((_, b)) = read_it(i) { got = Some(b); break }
                        }
                        match got {
                            Some(b) => b,
                            None => {
                                if !stop.load(Ordering::Relaxed) && gone_files.lock().unwrap().insert(i) {
                                    gone.fetch_add(1, Ordering::Relaxed);
                                    match fs::metadata(&p) {
                                        Ok(m) => println!("GONE at {:?}: f{i}.rs, exists=true len={}", t0.elapsed(), m.len()),
                                        Err(e) => println!("GONE at {:?}: f{i}.rs, exists=false ({e})", t0.elapsed()),
                                    }
                                }
                                continue;
                            }
                        }
                    }
                };
                if mine(&body, a) != (last[h], (last[h] > 0) as usize) {
                    // A merge may be on its way. Usually that takes milliseconds, but on a slow disk
                    // seconds. What never comes is lost; what comes after two seconds is late.
                    let t = Instant::now();
                    let first = mine(&body, a);
                    let (mut n, mut count) = (0, 0);
                    while t.elapsed() < Duration::from_secs(20) && !stop.load(Ordering::Relaxed) {
                        std::thread::sleep(Duration::from_millis(500));
                        let Some((_, again)) = read_it(i) else { continue };
                        body = again;
                        (n, count) = mine(&body, a);
                        if (n, count) == (last[h], 1) { break }
                    }
                    if stop.load(Ordering::Relaxed) && (n, count) != (last[h], 1) { return last }
                    if t.elapsed() > Duration::from_secs(2) {
                        late.fetch_add(1, Ordering::Relaxed);
                        println!("LATE at {:?}: agent {a}, f{i}.rs, wrote {}, found {first:?} {:?} ago", t0.elapsed(), last[h], t.elapsed());
                    }
                    if n != last[h] {
                        lost.fetch_add(1, Ordering::Relaxed);
                        println!("LOST at {:?}: agent {a}, f{i}.rs, wrote {}, found {n}", t0.elapsed(), last[h]);
                    }
                    if count > 1 {
                        doubled.fetch_add(1, Ordering::Relaxed);
                        println!("DOUBLED at {:?}: agent {a}, f{i}.rs, {count} times", t0.elapsed());
                    }
                }
                // Formatters often save a file they had nothing to change in.
                if !(tools && pools.is_none()) && r.below(8) == 0 {
                    if let Some(pools) = &pools {
                        if !formatter && (claude || r.below(2) == 0) {
                            pools.save(&p, body.clone(), save_style);
                        } else {
                            std::process::Command::new("/proc/self/exe").args(["again", p.to_str().unwrap(), save_style]).status().unwrap();
                        }
                    } else {
                        std::process::Command::new("/proc/self/exe").args(["again", p.to_str().unwrap(), save_style]).status().unwrap();
                    }
                }
                if tools && pools.is_none() {
                    let next = last[h] + 1;
                    let (a_s, f_s, n_s) = (a.to_string(), func.to_string(), next.to_string());
                    if std::process::Command::new("/proc/self/exe")
                        .args(["step", p.to_str().unwrap(), &a_s, &f_s, "any", &n_s, save_style])
                        .status().unwrap().success()
                    {
                        last[h] = next;
                        edits.fetch_add(1, Ordering::Relaxed);
                    }
                } else {
                    last[h] += 1;
                    let new = replace_mine(&body, a, func, last[h]);
                    if let Some(pools) = &pools {
                        pools.save(&p, new, save_style);
                    } else if inplace {
                        fs::write(&p, new).unwrap();
                    } else {
                        save(&p, &new);
                    }
                    edits.fetch_add(1, Ordering::Relaxed);
                }
            }
            last
        }).unwrap()
    }).collect();
    let daemon = std::env::var("DAEMON_PID").unwrap_or_default();
    let cost = || {
        let mb = fs::read_to_string(format!("/proc/{daemon}/status")).ok().and_then(|s| s.lines().find_map(|l| l.strip_prefix("VmRSS:")?.trim().split(' ').next()?.parse::<u64>().ok())).unwrap_or(0) / 1024;
        let cpu = fs::read_to_string(format!("/proc/{daemon}/stat")).ok().and_then(|s| Some(s.rsplit(") ").next()?.split(' ').skip(11).take(2).filter_map(|x| x.parse::<u64>().ok()).sum::<u64>())).unwrap_or(0) / 100;
        format!("{mb} MB, cpu {cpu} s")
    };
    let clashes = || (0..if alone { files } else { 0 }).filter(|i| fs::read_to_string(dir.join(format!("f{i}.rs"))).is_ok_and(|b| b.contains("<<<<<<<"))).count();
    let report = |what: &str| println!("{what} {} min: edits {} LOST {} doubled {} gone {} files with conflicts {} late {}, daemon {}", t0.elapsed().as_secs() / 60,
        edits.load(Ordering::Relaxed), lost.load(Ordering::Relaxed), doubled.load(Ordering::Relaxed), gone.load(Ordering::Relaxed), clashes(), late.load(Ordering::Relaxed), cost());
    while t0.elapsed() < end {
        std::thread::sleep(Duration::from_secs(60).min(end.saturating_sub(t0.elapsed())));
        report("at");
    }
    stop.store(true, Ordering::Relaxed);
    let last: Vec<_> = hs.into_iter().map(|h| h.join().unwrap()).collect();
    drop(pools);
    let needed: std::collections::HashSet<usize> = ours.clone().flat_map(|a| (0..HOMES).map(move |h| place(a, h).0)).collect();
    // Behind is not lost: look until all is there, or nothing has changed for ten seconds.
    let (t, mut same, mut wrong, mut bodies) = (Instant::now(), Instant::now(), usize::MAX, vec![]);
    while wrong > 0 && same.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_secs(1));
        bodies = (0..files).map(|i| if needed.contains(&i) { fs::read_to_string(dir.join(format!("f{i}.rs"))).unwrap_or_default() } else { String::new() }).collect();
        let now = ours.clone().zip(&last).flat_map(|(a, l)| l.iter().enumerate().map(move |(h, &n)| (a, h, n)))
            .filter(|&(a, h, n)| mine(&bodies[place(a, h).0], a) != (n, (n > 0) as usize)).count();
        if now != wrong { (wrong, same) = (now, Instant::now()) }
    }
    report("end");
    let (mut missing, mut dup) = (0usize, 0usize);
    for (a, l) in ours.clone().zip(&last) {
        for (h, &n) in l.iter().enumerate() {
            let f = place(a, h).0;
            let got = mine(&bodies[f], a);
            if got.0 < n { missing += 1; }
            if got.1 > 1 { dup += 1; }
        }
    }
    let count_checks = |p: &Path| fs::read_to_string(p).map_or(0usize, |s| s.lines().filter(|l| l.contains(" CHECK ")).count());
    let checks = count_checks(&root.join(".git/swarmd/log"))
        + std::env::var_os("DAEMON_LOG").map_or(0, |p| count_checks(Path::new(&p)));
    println!("final check: {wrong} of {} last edits ({missing} missing, {dup} doubled), settled after {} s, check={checks}", agents * HOMES, t.elapsed().as_secs());
    if wrong > 0 {
        let mut shown = 0usize;
        let mut files_bad: Vec<usize> = vec![];
        for (a, l) in ours.clone().zip(&last) {
            for (h, &n) in l.iter().enumerate() {
                let f = place(a, h).0;
                let got = mine(&bodies[f], a);
                if got != (n, (n > 0) as usize) {
                    if !files_bad.contains(&f) { files_bad.push(f); }
                    if shown < 20 {
                        println!("WRONG agent {a} f{f}.rs wanted {n} found {} (count {})", got.0, got.1);
                        shown += 1;
                    }
                }
            }
        }
        for f in files_bad {
            let p = dir.join(format!("f{f}.rs"));
            match fs::metadata(&p) {
                Ok(m) => println!("WRONG-FILE f{f}.rs exists=true len={}", m.len()),
                Err(e) => println!("WRONG-FILE f{f}.rs exists=false err={e}"),
            }
        }
    }
    if checks > 0 {
        std::process::exit(1);
    }
}

/// `endure` as many programs of `each` agents. Passes on what they find, and adds up what they count.
fn programs(root: &Path, agents: usize, files: usize, minutes: usize, pause: usize, style: Option<&str>, each: usize) {
    use std::io::{BufRead, BufReader};
    let t0 = Instant::now();
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    let firsts: Vec<usize> = (0..agents).step_by(each).collect();
    let kids: Vec<_> = firsts.iter().map(|&first| {
        let mut c = std::process::Command::new("/proc/self/exe");
        c.arg("endure").arg(root).args([each.min(agents - first), files, minutes, pause].map(|n| n.to_string())).args(style)
            .env_remove("EACH").env("FIRST", first.to_string()).stdout(std::process::Stdio::piped());
        let mut kid = c.spawn().unwrap();
        let (out, tx) = (kid.stdout.take().unwrap(), tx.clone());
        std::thread::spawn(move || BufReader::new(out).lines().map_while(Result::ok).for_each(|l| { tx.send(l).ok(); }));
        kid
    }).collect();
    drop(tx);
    // Of each kind of report: how many came, and the sum of their numbers.
    let mut sums = HashMap::<String, (usize, Vec<u64>)>::new();
    for l in rx {
        let kind = ["at ", "end ", "final check"].iter().any(|k| l.starts_with(k));
        if !kind { println!("{l}"); continue }
        let (key, rest) = l.split_once(':').unwrap();
        // What `daemon` costs is the same for all of them: the last one counts.
        let (counts, daemon) = rest.split_once(", daemon").unwrap_or((rest, ""));
        let numbers: Vec<u64> = counts.split(|c: char| !c.is_ascii_digit()).filter_map(|n| n.parse().ok()).collect();
        let e = sums.entry(key.to_string()).or_insert((0, vec![0; numbers.len()]));
        e.0 += 1;
        e.1.iter_mut().zip(&numbers).for_each(|(a, b)| *a += b);
        if e.0 < firsts.len() { continue }
        let n = &e.1;
        if key == "final check" {
            println!("final check: {} of {} last edits ({} missing, {} doubled), {} programs", n[0], n[1], n[2], n[3], firsts.len());
        } else {
            println!("{key}: edits {} LOST {} doubled {} gone {} files with conflicts - late {}, daemon{daemon}, after {} s", n[0], n[1], n[2], n[3], n[5], t0.elapsed().as_secs());
        }
    }
    for mut k in kids { k.wait().ok(); }
}

// --- High-scale event-driven load generator ---

const SCALE_DIR_FANOUT: usize = 128;

fn env_usize(k: &str, d: usize) -> usize {
    std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d)
}

/// Zeroed memory that processes made by fork() share with us. Only for atomics: all zero is
/// a value of theirs.
fn shared<T: Sync>(n: usize) -> &'static [T] {
    let len = (n * size_of::<T>()).max(1);
    let p = unsafe { libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED | libc::MAP_ANONYMOUS, -1, 0) };
    assert!(p != libc::MAP_FAILED, "mmap of {len} bytes");
    unsafe { std::slice::from_raw_parts(p.cast(), n) }
}

fn scale_config(agents: usize, files: usize) -> (usize, usize, usize) {
    let mode = std::env::var("MODE").unwrap_or_else(|_| "normal".into());
    let burst_avg = env_usize("BURST", 3).max(1);
    let default_homes = if mode == "solo" { 1 } else { (burst_avg * 2 - 1).clamp(2, 4) };
    let homes = env_usize("HOMES", default_homes).max(1);
    let (hot_files, hot_pct) = if mode == "hot" {
        let hf = env_usize("HOT_FILES", 32.min(files.saturating_sub(1))).min(files.saturating_sub(1));
        let hp = env_usize("HOT_PCT", 80).min(100);
        (if homes >= 2 { hf } else { 0 }, hp)
    } else {
        let hf = env_usize("HOT_FILES", 0).min(files.saturating_sub(1));
        let hp = env_usize("HOT_PCT", 0).min(100);
        (if homes >= 2 && hp > 0 { hf } else { 0 }, hp)
    };
    let _ = agents;
    (homes, hot_files, hot_pct)
}

fn scale_file_path(dir: &Path, file: usize) -> PathBuf {
    dir.join(format!("d{}/f{file}.rs", file / SCALE_DIR_FANOUT))
}

/// Deterministic unique (file_idx, slot_idx) for agent `a` and home `h`.
fn scale_place(a: usize, h: usize, files: usize, homes: usize, hot_files: usize) -> (usize, usize) {
    if hot_files > 0 && hot_files < files && homes >= 2 {
        if h == 0 {
            (a % hot_files, a / hot_files)
        } else {
            let rest = files - hot_files;
            let g = a * (homes - 1) + (h - 1);
            (hot_files + g % rest, g / rest)
        }
    } else {
        let g = a * homes + h;
        (g % files, g / files)
    }
}

fn scale_source(file: usize, slots: &[(usize, usize)]) -> String {
    let mut s = String::with_capacity(slots.len() * 42 + 32);
    s.push_str(&format!("// file {file}\n"));
    for (slot, &(a, h)) in slots.iter().enumerate() {
        s.push_str(&format!("// s{slot}\n// E{a}_{h}-000000\nlet _ = {slot};\n"));
    }
    s
}

pub fn seed_scale(root: &Path, agents: usize, files: usize) {
    let (homes, hot_files, _) = scale_config(agents, files);
    let src = root.join("src");
    fs::create_dir_all(root.join(".git")).unwrap();
    fs::create_dir_all(&src).unwrap();
    let dirs = (files + SCALE_DIR_FANOUT - 1) / SCALE_DIR_FANOUT;
    for d in 0..dirs {
        fs::create_dir_all(src.join(format!("d{d}"))).unwrap();
    }
    let mut owners: Vec<Vec<(usize, usize)>> = vec![Vec::new(); files];
    for a in 0..agents {
        for h in 0..homes {
            let (f, slot) = scale_place(a, h, files, homes, hot_files);
            if owners[f].len() <= slot { owners[f].resize(slot + 1, (usize::MAX, 0)); }
            owners[f][slot] = (a, h);
        }
    }
    let owners = Arc::new(owners);
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).min(8).max(1);
    let hs: Vec<_> = (0..threads).map(|t| {
        let (src, owners) = (src.clone(), owners.clone());
        std::thread::spawn(move || {
            for f in (t..files).step_by(threads) {
                fs::write(scale_file_path(&src, f), scale_source(f, &owners[f])).unwrap();
            }
        })
    }).collect();
    for h in hs { h.join().unwrap(); }
}

fn apply_slot_edit(body: &str, slot: usize, prefix: &str, new_line: &str) -> String {
    let anchor = format!("// s{slot}\n");
    let mut out = String::with_capacity(body.len() + new_line.len() + 16);
    let mut inserted = false;
    for l in body.split_inclusive('\n') {
        if l.starts_with(prefix) {
            continue;
        }
        out.push_str(l);
        if !inserted && l == anchor {
            out.push_str(new_line);
            inserted = true;
        }
    }
    if !inserted {
        out.push_str(&anchor);
        out.push_str(new_line);
    }
    out
}

fn find_agent_line(body: &str, prefix: &str) -> (u32, u32) {
    let (mut max_seq, mut count) = (0u32, 0u32);
    for (idx, _) in body.match_indices(prefix) {
        let rest = &body[idx + prefix.len()..];
        let end = rest.find('\n').unwrap_or(rest.len());
        if let Ok(n) = rest[..end].parse::<u32>() {
            max_seq = max_seq.max(n);
            count += 1;
        }
    }
    (max_seq, count)
}

fn save_scale(path: &Path, body: &str, style: &str, nonce: u64) -> std::io::Result<()> {
    if style == "inplace" {
        fs::write(path, body)
    } else {
        let tmp = path.with_extension(format!("t{}_{nonce}", std::process::id()));
        fs::write(&tmp, body)?;
        fs::rename(&tmp, path)
    }
}

/// Short-lived process helper (models sed / formatter / codemod tool).
pub fn scale_tool(file: &Path, slot: usize, prefix: &str, new_line: &str, style: &str, think: Duration) -> bool {
    let Ok(body) = fs::read_to_string(file) else { return false };
    if !think.is_zero() {
        std::thread::sleep(think);
    }
    let line = if new_line.ends_with('\n') { new_line.to_string() } else { format!("{new_line}\n") };
    let new = apply_slot_edit(&body, slot, prefix, &line);
    save_scale(file, &new, style, std::process::id() as u64).is_ok()
}

/// Compact log-linear microsecond histogram for p50/p99 without heap growth.
struct Hist {
    buckets: Vec<u64>,
    count: u64,
    sum_us: u64,
    max_us: u64,
}

impl Hist {
    const LEN: usize = 461;
    fn new() -> Self { Self { buckets: vec![0; Self::LEN], count: 0, sum_us: 0, max_us: 0 } }
    fn idx(us: u64) -> usize {
        if us < 1_000 { (us / 10) as usize }
        else if us < 10_000 { 100 + ((us - 1_000) / 100) as usize }
        else if us < 100_000 { 190 + ((us - 10_000) / 1_000) as usize }
        else if us < 1_000_000 { 280 + ((us - 100_000) / 10_000) as usize }
        else if us < 10_000_000 { 370 + ((us - 1_000_000) / 100_000) as usize }
        else { 460 }
    }
    fn upper_us(i: usize) -> u64 {
        if i < 100 { (i as u64 + 1) * 10 }
        else if i < 190 { 1_000 + ((i - 100) as u64 + 1) * 100 }
        else if i < 280 { 10_000 + ((i - 190) as u64 + 1) * 1_000 }
        else if i < 370 { 100_000 + ((i - 280) as u64 + 1) * 10_000 }
        else if i < 460 { 1_000_000 + ((i - 370) as u64 + 1) * 100_000 }
        else { 10_000_000 }
    }
    fn add(&mut self, us: u64) {
        self.buckets[Self::idx(us)] += 1;
        self.count += 1;
        self.sum_us += us;
        self.max_us = self.max_us.max(us);
    }
    fn merge(&mut self, other: &Hist) {
        for (a, b) in self.buckets.iter_mut().zip(&other.buckets) { *a += *b; }
        self.count += other.count;
        self.sum_us += other.sum_us;
        self.max_us = self.max_us.max(other.max_us);
    }
    fn pct(&self, p: f64) -> f64 {
        if self.count == 0 { return 0.0; }
        let target = ((self.count as f64 * p).ceil() as u64).max(1);
        let mut seen = 0u64;
        for (i, &c) in self.buckets.iter().enumerate() {
            seen += c;
            if seen >= target { return Self::upper_us(i) as f64 / 1000.0; }
        }
        Self::upper_us(Self::LEN - 1) as f64 / 1000.0
    }
}

fn mem_available_mb() -> u64 {
    fs::read_to_string("/proc/meminfo").ok()
        .and_then(|s| s.lines().find_map(|l| l.strip_prefix("MemAvailable:")?.split_whitespace().next()?.parse::<u64>().ok()))
        .map_or(u64::MAX, |kb| kb / 1024)
}

fn daemon_proc_kb(pid: &str) -> (u64, f64, usize) {
    if pid.is_empty() || pid == "0" { return (0, 0.0, 0); }
    let kb = fs::read_to_string(format!("/proc/{pid}/status")).ok()
        .and_then(|s| s.lines().find_map(|l| l.strip_prefix("VmRSS:")?.split_whitespace().next()?.parse::<u64>().ok()))
        .unwrap_or(0);
    let ticks = fs::read_to_string(format!("/proc/{pid}/stat")).ok()
        .and_then(|s| Some(s.rsplit(") ").next()?.split(' ').skip(11).take(2).filter_map(|x| x.parse::<u64>().ok()).sum::<u64>()))
        .unwrap_or(0);
    let fds = fs::read_dir(format!("/proc/{pid}/fd")).map_or(0, |d| d.count());
    (kb, ticks as f64 / 100.0, fds)
}

/// CPU seconds by thread name, summed over threads of one name.
fn daemon_threads(pid: &str) -> std::collections::BTreeMap<String, f64> {
    let mut out = std::collections::BTreeMap::new();
    if pid.is_empty() || pid == "0" { return out }
    for t in fs::read_dir(format!("/proc/{pid}/task")).into_iter().flatten().flatten() {
        let Ok(stat) = fs::read_to_string(t.path().join("stat")) else { continue };
        let Some((head, rest)) = stat.rsplit_once(") ") else { continue };
        let name = head.split_once('(').map_or("", |x| x.1).to_string();
        let ticks: u64 = rest.split(' ').skip(11).take(2).filter_map(|x| x.parse::<u64>().ok()).sum();
        *out.entry(name).or_default() += ticks as f64 / 100.0;
    }
    out
}

fn cgroup_mem_mb(cg_dir: &str) -> (u64, u64, u64, u64) {
    if cg_dir.is_empty() { return (0, 0, 0, 0); }
    let cur = fs::read_to_string(format!("{cg_dir}/memory.current")).ok()
        .and_then(|s| s.trim().parse::<u64>().ok()).unwrap_or(0) / (1024 * 1024);
    let (mut anon, mut file, mut kern) = (0u64, 0u64, 0u64);
    if let Ok(stat) = fs::read_to_string(format!("{cg_dir}/memory.stat")) {
        for l in stat.lines() {
            if let Some((k, v)) = l.split_once(' ') {
                let mb = v.trim().parse::<u64>().unwrap_or(0) / (1024 * 1024);
                match k {
                    "anon" => anon = mb,
                    "file" => file = mb,
                    "kernel" => kern = mb,
                    _ => {}
                }
            }
        }
    }
    (cur, anon, file, kern)
}

/// Our time on a processor, and that of the processes we started and waited for.
fn self_cpu_s() -> f64 {
    fs::read_to_string("/proc/self/stat").ok()
        .and_then(|s| Some(s.rsplit(") ").next()?.split(' ').skip(11).take(4).filter_map(|x| x.parse::<u64>().ok()).sum::<u64>()))
        .unwrap_or(0) as f64 / 100.0
}

struct ThinkJob {
    agent: u32,
    home: u8,
    owner: u8,
    file: u32,
    slot: u32,
    read_gen: u64,
    next_seq: u32,
    read_at: Instant,
    save_at: Instant,
    body: String,
    inplace: bool,
    noop: bool,
}

struct ToolJob {
    agent: u32,
    home: u8,
    owner: u8,
    file: u32,
    slot: u32,
    next_seq: u32,
    inplace: bool,
    think: Duration,
}

struct DoneNotice {
    agent: u32,
    home: u8,
    seq_written: u32,
    ok: bool,
}

#[derive(Eq, PartialEq)]
struct Timer {
    at: Instant,
    kind: u8, // 0 = wake agent, 1 = save think job, 2 = recheck (agent, home)
    id: u32,
    extra: u32,
}
impl Ord for Timer {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        other.at.cmp(&self.at).then_with(|| self.id.cmp(&other.id))
    }
}
impl PartialOrd for Timer {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> { Some(self.cmp(other)) }
}

/// Event-driven scalable load generator: agents are small structs with timers, not threads.
pub fn scale(root: &Path, agents: usize, files: usize, secs: usize, cadence: f64) {
    use std::collections::BinaryHeap;
    crate::daemon::allow_many_files();
    let (homes, hot_files, hot_pct) = scale_config(agents, files);
    let burst_avg = env_usize("BURST", 3).max(1);
    let think_ms = env_usize("THINK_MS", 50) as u64;
    let workers = env_usize("WORKERS", std::thread::available_parallelism().map_or(4, |n| n.get()).min(8)).max(1).min(64);
    // PROCS > 1: that many processes play the agents, WORKERS threads each. The daemon tells
    // agents apart by process, as it can real ones, and only those of one process by content.
    let procs = env_usize("PROCS", 1).max(1);
    let lanes = procs * workers;
    let cross_thread = env_usize("CROSS_THREAD", 1) != 0 && workers > 1;
    let tool_pm = std::env::var("TOOL_PCT").ok().and_then(|v| v.parse::<usize>().ok()).map(|p| p * 10)
        .unwrap_or_else(|| env_usize("TOOL_PER_MILLE", 10));
    let noop_pct = env_usize("NOOP_PCT", 0).min(100);
    let style = std::env::var("STYLE").unwrap_or_else(|_| "mixed".into());
    let min_free_mb = env_usize("MIN_FREE_MB", 1536) as u64;
    let daemon_pid = std::env::var("DAEMON_PID").unwrap_or_default();
    let daemon_cgroup = std::env::var("DAEMON_CGROUP").unwrap_or_default();

    let src = root.join("src");
    let paths: Arc<Vec<PathBuf>> = Arc::new((0..files).map(|f| scale_file_path(&src, f)).collect());
    // What all the processes count together. `inflight` is each one's own.
    let file_gen: &'static [AtomicU64] = shared(files);
    let expected: &'static [AtomicU64] = shared(agents * homes);

    let flags: &'static [AtomicBool] = shared(2);
    let (stop, low_mem) = (&flags[0], &flags[1]);
    let counts: &'static [AtomicU64] = shared(9);
    let [done_edits, collisions, tool_edits, noop_edits, io_errs, live_lost, live_doubled, reread, nonce_gen] = std::array::from_fn(|i| &counts[i]);
    nonce_gen.store(1, Ordering::Relaxed);
    let hists: &'static [AtomicU64] = shared(3 * (Hist::LEN + 3));
    let inflight = Arc::new(AtomicU64::new(0));
    // All agents here share one process, and the daemon tells a process's reads apart by content
    // only for RECENT_MS (2 s). A simulated agent whose save comes later than STALE_MS after its
    // read (its thread was held at the gate, or the machine is too busy) reads again first, as a
    // tool does that was stalled. Counted, so a run made of these is seen for what it is.
    let stale = Duration::from_millis(env_usize("STALE_MS", 1500) as u64);

    let think_inboxes: Arc<Vec<Mutex<Vec<ThinkJob>>>> = Arc::new((0..workers).map(|_| Mutex::new(Vec::new())).collect());
    let done_inboxes: Arc<Vec<Mutex<Vec<DoneNotice>>>> = Arc::new((0..workers).map(|_| Mutex::new(Vec::new())).collect());

    // Which share of the agents this process plays: none if others do it for us.
    let (mut part, mut kids) = ((procs == 1).then_some(0usize), vec![]);
    for p in 0..if procs > 1 { procs } else { 0 } {
        match unsafe { libc::fork() } {
            0 => {
                unsafe { libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) };
                (part, kids) = (Some(p), vec![]);
                break;
            }
            pid => { assert!(pid > 0, "fork"); kids.push(pid) }
        }
    }
    let child = procs > 1 && part.is_some();

    let (tool_tx, tool_rx) = std::sync::mpsc::sync_channel::<ToolJob>(256);
    let tool_rx = Arc::new(Mutex::new(tool_rx));
    let tool_threads = if tool_pm > 0 && part.is_some() { env_usize("TOOL_WORKERS", 8).max(1) } else { 0 };
    let mut tool_hs = Vec::with_capacity(tool_threads);
    for _ in 0..tool_threads {
        let (rx, paths, file_gen, done_inboxes, done_edits, collisions, tool_edits, io_errs, inflight) = (
            tool_rx.clone(), paths.clone(), file_gen, done_inboxes.clone(),
            done_edits, collisions, tool_edits, io_errs, inflight.clone(),
        );
        tool_hs.push(std::thread::spawn(move || {
            loop {
                let job = match rx.lock().unwrap().recv() {
                    Ok(j) => j,
                    Err(_) => break,
                };
                let p = &paths[job.file as usize];
                let g0 = file_gen[job.file as usize].load(Ordering::Relaxed);
                let prefix = format!("// E{}_{}-", job.agent, job.home);
                let line = format!("{prefix}{:06}", job.next_seq);
                let how = if job.inplace { "inplace" } else { "rename" };
                let ok = std::process::Command::new("/proc/self/exe")
                    .args([
                        "scale-tool",
                        p.to_str().unwrap(),
                        &job.slot.to_string(),
                        &prefix,
                        &line,
                        how,
                        &job.think.as_millis().to_string(),
                    ])
                    .status()
                    .is_ok_and(|s| s.success());
                if ok {
                    let g1 = file_gen[job.file as usize].fetch_add(1, Ordering::Relaxed);
                    if g1 != g0 { collisions.fetch_add(1, Ordering::Relaxed); }
                    done_edits.fetch_add(1, Ordering::Relaxed);
                    tool_edits.fetch_add(1, Ordering::Relaxed);
                } else {
                    io_errs.fetch_add(1, Ordering::Relaxed);
                }
                done_inboxes[job.owner as usize].lock().unwrap().push(DoneNotice {
                    agent: job.agent,
                    home: job.home,
                    seq_written: job.next_seq,
                    ok,
                });
                inflight.fetch_sub(1, Ordering::Relaxed);
            }
        }));
    }

    let max_burst = (burst_avg * 2 - 1).min(homes).max(1);
    let mean_burst = (1 + max_burst) as f64 / 2.0;
    let mean_inter_burst_us = (mean_burst * 60_000_000.0 / cadence.max(0.001)) as u64;
    let asked_rate = agents as f64 * cadence / 60.0;
    let t0 = Instant::now();
    let end_at = t0 + Duration::from_secs(secs as u64);

    let mut worker_hs = Vec::with_capacity(workers);
    for w in 0..if part.is_some() { workers } else { 0 } {
        let lane = part.unwrap_or(0) * workers + w;
        let (paths, file_gen, expected, stop, done_edits, collisions, noop_edits, io_errs, live_lost, live_doubled, inflight, nonce_gen) = (
            paths.clone(), file_gen, expected, stop,
            done_edits, collisions, noop_edits, io_errs,
            live_lost, live_doubled, inflight.clone(), nonce_gen,
        );
        let (think_inboxes, done_inboxes, tool_tx, style) = (
            think_inboxes.clone(), done_inboxes.clone(), tool_tx.clone(), style.clone(),
        );
        worker_hs.push(std::thread::spawn(move || {
            let mut open_hist = Hist::new();
            let mut save_hist = Hist::new();
            let mut think_hist = Hist::new();
            let mut rng = Rng(0x9E37_79B9_7F4A_7C15 ^ ((lane as u64 + 1) * 0xBF58_476D_1CE4_E5B9));
            let local_n = (agents + lanes - 1 - lane) / lanes;
            let mut burst_left = vec![0u8; local_n];
            let mut burst_hot = vec![false; local_n];
            let mut next_home = vec![0u8; local_n];
            let mut wake_heap: BinaryHeap<Timer> = BinaryHeap::with_capacity(local_n + 16);
            let mut save_heap: BinaryHeap<Timer> = BinaryHeap::with_capacity(256);
            let mut thinking: HashMap<u32, ThinkJob> = HashMap::new();
            let mut think_id_seq = 0u32;

            let start = Instant::now();
            for li in 0..local_n {
                let jitter_us = rng.below(mean_inter_burst_us.max(1) as usize) as u64;
                wake_heap.push(Timer { at: start + Duration::from_micros(jitter_us), kind: 0, id: li as u32, extra: 0 });
            }

            let pick_inplace = |style: &str, a: usize, rng: &mut Rng| -> bool {
                match style {
                    "inplace" => true,
                    "rename" => false,
                    _ => (a + rng.below(2)) % 2 == 0,
                }
            };

            let schedule_next = |li: usize, burst_left: &mut [u8], wake_heap: &mut BinaryHeap<Timer>, rng: &mut Rng, now: Instant| {
                let delay = if burst_left[li] > 0 {
                    Duration::from_millis(5 + rng.below(16) as u64)
                } else {
                    let half = (mean_inter_burst_us / 2).max(1) as usize;
                    Duration::from_micros(half as u64 + rng.below(half * 2) as u64)
                };
                wake_heap.push(Timer { at: now + delay, kind: 0, id: li as u32, extra: 0 });
            };

            loop {
                {
                    let mut inbox = think_inboxes[w].lock().unwrap();
                    if !inbox.is_empty() {
                        for job in inbox.drain(..) {
                            think_id_seq = think_id_seq.wrapping_add(1);
                            save_heap.push(Timer { at: job.save_at, kind: 1, id: think_id_seq, extra: 0 });
                            thinking.insert(think_id_seq, job);
                        }
                    }
                }
                {
                    let mut inbox = done_inboxes[w].lock().unwrap();
                    if !inbox.is_empty() {
                        let now = Instant::now();
                        for n in inbox.drain(..) {
                            let a = n.agent as usize;
                            let li = (a - lane) / lanes;
                            if n.ok && n.seq_written > 0 {
                                expected[a * homes + n.home as usize].store(n.seq_written as u64, Ordering::Relaxed);
                            }
                            if !stop.load(Ordering::Relaxed) {
                                schedule_next(li, &mut burst_left, &mut wake_heap, &mut rng, now);
                            }
                        }
                    }
                }

                let stopping = stop.load(Ordering::Relaxed);
                if stopping && thinking.is_empty() && inflight.load(Ordering::Relaxed) == 0 {
                    break;
                }

                let now = Instant::now();
                let ev = if save_heap.peek().is_some_and(|t| t.at <= now || stopping) {
                    save_heap.pop().unwrap()
                } else if !stopping && wake_heap.peek().is_some_and(|t| t.at <= now) {
                    wake_heap.pop().unwrap()
                } else {
                    let next_save = save_heap.peek().map(|t| t.at);
                    let next_wake = if stopping { None } else { wake_heap.peek().map(|t| t.at) };
                    let soonest = match (next_save, next_wake) {
                        (Some(a), Some(b)) => Some(a.min(b)),
                        (a, b) => a.or(b),
                    };
                    let wait = soonest.map_or(Duration::from_millis(1), |t| t.saturating_duration_since(now));
                    std::thread::sleep(wait.min(Duration::from_millis(1)));
                    continue;
                };

                match ev.kind {
                    0 => {
                        if stopping { continue; }
                        let li = ev.id as usize;
                        let a = lane + li * lanes;
                        if burst_left[li] == 0 {
                            if hot_files > 0 && homes >= 2 {
                                let use_hot = rng.below(100) < hot_pct;
                                burst_hot[li] = use_hot;
                                // Guarantee every save in a burst hits a distinct (agent, home) slot.
                                let cap = if use_hot { homes } else { homes - 1 };
                                let max_b = (burst_avg * 2 - 1).min(cap).max(1);
                                burst_left[li] = (1 + rng.below(max_b)) as u8;
                            } else {
                                let max_b = (burst_avg * 2 - 1).min(homes).max(1);
                                burst_left[li] = (1 + rng.below(max_b)) as u8;
                            }
                        }
                        burst_left[li] -= 1;
                        let h = if hot_files > 0 && homes >= 2 {
                            if burst_left[li] == 0 && burst_hot[li] {
                                0usize
                            } else {
                                let cur = next_home[li] as usize;
                                next_home[li] = ((cur + 1) % (homes - 1)) as u8;
                                1 + cur
                            }
                        } else {
                            let cur = next_home[li] as usize;
                            next_home[li] = ((cur + 1) % homes) as u8;
                            cur
                        };
                        let (file, slot) = scale_place(a, h, files, homes, hot_files);
                        let prev_seq = expected[a * homes + h].load(Ordering::Relaxed) as u32;
                        let is_noop = noop_pct > 0 && prev_seq > 0 && rng.below(100) < noop_pct;
                        let next_seq = if is_noop { prev_seq } else { prev_seq + 1 };
                        let inplace = pick_inplace(&style, a, &mut rng);
                        let think = if think_ms == 0 {
                            Duration::ZERO
                        } else {
                            let half = (think_ms / 2).max(1) as usize;
                            Duration::from_millis(half as u64 + rng.below(half * 2) as u64)
                        };

                        if !is_noop && tool_pm > 0 && rng.below(1000) < tool_pm {
                            let job = ToolJob {
                                agent: a as u32, home: h as u8, owner: w as u8,
                                file: file as u32, slot: slot as u32, next_seq, inplace, think,
                            };
                            inflight.fetch_add(1, Ordering::Relaxed);
                            if tool_tx.try_send(job).is_ok() {
                                continue;
                            }
                            inflight.fetch_sub(1, Ordering::Relaxed);
                        }

                        let p = &paths[file];
                        let read_gen = file_gen[file].load(Ordering::Relaxed);
                        let t_open = Instant::now();
                        let opened = fs::File::open(p);
                        let open_us = t_open.elapsed().as_micros() as u64;
                        open_hist.add(open_us);
                        let body = match opened.and_then(|mut f| {
                            use std::io::Read;
                            let mut s = String::new();
                            f.read_to_string(&mut s).map(|_| s)
                        }) {
                            Ok(b) => b,
                            Err(_) => {
                                io_errs.fetch_add(1, Ordering::Relaxed);
                                schedule_next(li, &mut burst_left, &mut wake_heap, &mut rng, Instant::now());
                                continue;
                            }
                        };

                        if prev_seq > 0 {
                            let prefix = format!("// E{a}_{h}-");
                            let (found, count) = find_agent_line(&body, &prefix);
                            if found != prev_seq || count != 1 {
                                save_heap.push(Timer {
                                    at: Instant::now() + Duration::from_secs(2),
                                    kind: 2,
                                    id: a as u32,
                                    extra: ((h as u32) << 24) | (prev_seq & 0x00ff_ffff),
                                });
                            }
                        }

                        let now_r = Instant::now();
                        let job = ThinkJob {
                            agent: a as u32, home: h as u8, owner: w as u8,
                            file: file as u32, slot: slot as u32, read_gen,
                            next_seq, read_at: now_r, save_at: now_r + think, body, inplace, noop: is_noop,
                        };
                        inflight.fetch_add(1, Ordering::Relaxed);
                        if cross_thread {
                            let target = (w + 1 + rng.below(workers - 1)) % workers;
                            think_inboxes[target].lock().unwrap().push(job);
                        } else {
                            think_id_seq = think_id_seq.wrapping_add(1);
                            save_heap.push(Timer { at: job.save_at, kind: 1, id: think_id_seq, extra: 0 });
                            thinking.insert(think_id_seq, job);
                        }
                    }
                    1 => {
                        let Some(mut job) = thinking.remove(&ev.id) else { continue };
                        let p = &paths[job.file as usize];
                        if job.read_at.elapsed() > stale {
                            if let Ok(b) = fs::read_to_string(p) {
                                (job.body, job.read_gen) = (b, file_gen[job.file as usize].load(Ordering::Relaxed));
                                reread.fetch_add(1, Ordering::Relaxed);
                            }
                        }
                        let new_body = if job.noop {
                            job.body
                        } else {
                            let prefix = format!("// E{}_{}-", job.agent, job.home);
                            let line = format!("{prefix}{:06}\n", job.next_seq);
                            apply_slot_edit(&job.body, job.slot as usize, &prefix, &line)
                        };
                        let how = if job.inplace { "inplace" } else { "rename" };
                        let nonce = nonce_gen.fetch_add(1, Ordering::Relaxed);
                        let t_save = Instant::now();
                        let res = save_scale(p, &new_body, how, nonce);
                        let save_us = t_save.elapsed().as_micros() as u64;
                        save_hist.add(save_us);
                        think_hist.add(job.read_at.elapsed().as_micros() as u64);
                        let ok = res.is_ok();
                        if ok {
                            let g1 = file_gen[job.file as usize].fetch_add(1, Ordering::Relaxed);
                            if g1 != job.read_gen { collisions.fetch_add(1, Ordering::Relaxed); }
                            if job.noop {
                                noop_edits.fetch_add(1, Ordering::Relaxed);
                            } else {
                                done_edits.fetch_add(1, Ordering::Relaxed);
                            }
                        } else {
                            io_errs.fetch_add(1, Ordering::Relaxed);
                        }
                        let notice = DoneNotice {
                            agent: job.agent, home: job.home,
                            seq_written: if job.noop { 0 } else { job.next_seq }, ok,
                        };
                        if job.owner as usize == w {
                            let a = job.agent as usize;
                            let li = (a - lane) / lanes;
                            if notice.ok && notice.seq_written > 0 {
                                expected[a * homes + job.home as usize].store(notice.seq_written as u64, Ordering::Relaxed);
                            }
                            if !stop.load(Ordering::Relaxed) {
                                schedule_next(li, &mut burst_left, &mut wake_heap, &mut rng, Instant::now());
                            }
                        } else {
                            done_inboxes[job.owner as usize].lock().unwrap().push(notice);
                        }
                        inflight.fetch_sub(1, Ordering::Relaxed);
                    }
                    2 => {
                        if stopping { continue; }
                        let a = ev.id as usize;
                        let h = (ev.extra >> 24) as usize;
                        let want = ev.extra & 0x00ff_ffff;
                        let cur = expected[a * homes + h].load(Ordering::Relaxed) as u32;
                        if cur > want { continue; }
                        let (file, _) = scale_place(a, h, files, homes, hot_files);
                        if let Ok(body) = fs::read_to_string(&paths[file]) {
                            let prefix = format!("// E{a}_{h}-");
                            let (found, count) = find_agent_line(&body, &prefix);
                            if found < want { live_lost.fetch_add(1, Ordering::Relaxed); }
                            if count > 1 { live_doubled.fetch_add(1, Ordering::Relaxed); }
                        }
                    }
                    _ => {}
                }
            }
            (open_hist, save_hist, think_hist)
        }));
    }

    drop(tool_tx);

    let (mut peak_rss_kb, mut peak_fds, mut min_avail) = (0u64, 0usize, u64::MAX);
    let (mut peak_cg, mut peak_anon, mut peak_file, mut peak_kern) = (0u64, 0u64, 0u64, 0u64);
    let (_, cpu0, _) = daemon_proc_kb(&daemon_pid);
    let threads0 = daemon_threads(&daemon_pid);
    let load_cpu0 = self_cpu_s();
    while child && !stop.load(Ordering::Relaxed) { std::thread::sleep(Duration::from_millis(20)) }
    while Instant::now() < end_at && !child {
        std::thread::sleep(Duration::from_millis(500).min(end_at.saturating_duration_since(Instant::now())));
        let avail = mem_available_mb();
        min_avail = min_avail.min(avail);
        let (rss_kb, _, fds) = daemon_proc_kb(&daemon_pid);
        peak_rss_kb = peak_rss_kb.max(rss_kb);
        peak_fds = peak_fds.max(fds);
        let (cg, an, fl, kn) = cgroup_mem_mb(&daemon_cgroup);
        if cg > peak_cg { (peak_cg, peak_anon, peak_file, peak_kern) = (cg, an, fl, kn); }
        if avail < min_free_mb {
            low_mem.store(true, Ordering::Relaxed);
            stop.store(true, Ordering::Relaxed);
            break;
        }
    }
    stop.store(true, Ordering::Relaxed);
    let wall = t0.elapsed().as_secs_f64();

    let mut open_hist = Hist::new();
    let mut save_hist = Hist::new();
    let mut think_hist = Hist::new();
    for h in worker_hs {
        let (oh, sh, th) = h.join().unwrap();
        open_hist.merge(&oh);
        save_hist.merge(&sh);
        think_hist.merge(&th);
    }
    for h in tool_hs { h.join().unwrap(); }
    if procs > 1 {
        // Each process adds what it measured, and we read the sum.
        let all = [&mut open_hist, &mut save_hist, &mut think_hist];
        if child {
            for (k, h) in all.iter().enumerate() {
                let at = &hists[k * (Hist::LEN + 3)..];
                for (i, b) in h.buckets.iter().enumerate() { at[i].fetch_add(*b, Ordering::Relaxed); }
                at[Hist::LEN].fetch_add(h.count, Ordering::Relaxed);
                at[Hist::LEN + 1].fetch_add(h.sum_us, Ordering::Relaxed);
                at[Hist::LEN + 2].fetch_max(h.max_us, Ordering::Relaxed);
            }
            unsafe { libc::_exit(0) }
        }
        for &k in &kids {
            let mut how = 0;
            unsafe { libc::waitpid(k, &mut how, 0) };
            if how != 0 { io_errs.fetch_add(1, Ordering::Relaxed); eprintln!("scale: process {k} ended with {how}"); }
        }
        for (k, h) in all.into_iter().enumerate() {
            let at = &hists[k * (Hist::LEN + 3)..];
            for (i, b) in h.buckets.iter_mut().enumerate() { *b = at[i].load(Ordering::Relaxed); }
            (h.count, h.sum_us, h.max_us) = (at[Hist::LEN].load(Ordering::Relaxed), at[Hist::LEN + 1].load(Ordering::Relaxed), at[Hist::LEN + 2].load(Ordering::Relaxed));
        }
    }

    let quiet_ms = env_ms("QUIET_MS", 2500).as_millis() as u64;
    let settle_start = Instant::now();
    let scan_all = |paths: &Arc<Vec<PathBuf>>, expected: &[AtomicU64]| -> (usize, usize, usize, usize, Vec<String>) {
        let n_slots = agents * homes;
        let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).min(8).max(1);
        let hs: Vec<_> = (0..threads).map(|t| {
            let paths = paths.clone();
            std::thread::spawn(move || {
                let mut found: Vec<(usize, u32)> = Vec::new();
                let mut conflicts = 0usize;
                for f in (t..files).step_by(threads) {
                    let Ok(body) = fs::read_to_string(&paths[f]) else { continue };
                    if body.contains("<<<<<<<") { conflicts += 1; }
                    for l in body.lines() {
                        if let Some(rest) = l.strip_prefix("// E") {
                            if let Some((ah, seq_s)) = rest.split_once('-') {
                                if let (Some((a_s, h_s)), Ok(seq)) = (ah.split_once('_'), seq_s.parse::<u32>()) {
                                    if let (Ok(a), Ok(h)) = (a_s.parse::<usize>(), h_s.parse::<usize>()) {
                                        if a < agents && h < homes {
                                            found.push((a * homes + h, seq));
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                (found, conflicts)
            })
        }).collect();
        let mut max_seq = vec![0u32; n_slots];
        let mut counts = vec![0u32; n_slots];
        let mut conflicts = 0usize;
        for h in hs {
            let (found, c) = h.join().unwrap();
            conflicts += c;
            for (idx, seq) in found {
                max_seq[idx] = max_seq[idx].max(seq);
                counts[idx] += 1;
            }
        }
        let (mut lost, mut doubled, mut checked) = (0usize, 0usize, 0usize);
        let mut samples = Vec::new();
        for idx in 0..n_slots {
            let want = expected[idx].load(Ordering::Relaxed) as u32;
            if want > 0 {
                checked += 1;
                if max_seq[idx] != want {
                    lost += 1;
                    if samples.len() < 5 {
                        let (a, h) = (idx / homes, idx % homes);
                        let (f, _) = scale_place(a, h, files, homes, hot_files);
                        samples.push(format!("a={a} h={h} f={f} want={want} got={} cnt={}", max_seq[idx], counts[idx]));
                    }
                }
                if counts[idx] > 1 { doubled += 1; }
            } else if counts[idx] > 1 || max_seq[idx] != 0 {
                doubled += 1;
            }
        }
        (lost, doubled, conflicts, checked, samples)
    };

    // Judge only once nothing changes any more: a daemon that is behind still has merges to
    // land, and those can add a line back or add it twice. Quiet means no file changed and Core
    // (merge/gate/names, excluding the background `unlink` thread expiring 10 s displaced files)
    // used next to no CPU for QUIET_MS.
    let print = |paths: &Arc<Vec<PathBuf>>| -> u64 {
        use std::os::unix::fs::MetadataExt;
        paths.iter().filter_map(|p| fs::metadata(p).ok()).fold(0u64, |h, m| {
            (h ^ m.ino() ^ (m.mtime() as u64).rotate_left(20) ^ (m.mtime_nsec() as u64).rotate_left(40) ^ m.size().rotate_left(7)).wrapping_mul(0x100_0000_01b3)
        })
    };
    let core_cpu = || -> f64 {
        let thr = daemon_threads(&daemon_pid);
        if thr.is_empty() {
            daemon_proc_kb(&daemon_pid).1
        } else {
            thr.iter().filter(|(n, _)| *n != "unlink").map(|(_, s)| *s).sum()
        }
    };
    let displaced_left = || -> usize {
        fs::read_dir(root.join(".git/swarmd")).into_iter().flatten().flatten()
            .filter(|e| {
                let n = e.file_name();
                let b = n.as_encoded_bytes();
                b.len() >= 2 && b[0] == b'w' && b[1..].iter().all(u8::is_ascii_digit)
            })
            .count()
    };
    let settle_max = Duration::from_secs(env_usize("SETTLE_MAX_S", 120) as u64);
    let (mut seen, mut last_change) = ((print(&paths), core_cpu()), Instant::now());
    let mut behind_ms = 0u128;
    while settle_start.elapsed() < settle_max && (last_change.elapsed().as_millis() as u64) < quiet_ms {
        std::thread::sleep(Duration::from_millis(100));
        let now = (print(&paths), core_cpu());
        if now.0 != seen.0 || now.1 - seen.1 > 0.021 {
            behind_ms = settle_start.elapsed().as_millis();
            last_change = Instant::now();
        }
        seen = now;
    }
    let settled = (last_change.elapsed().as_millis() as u64) >= quiet_ms;
    let w_left = displaced_left();
    let cleanup_str = if std::env::var_os("WAIT_CLEANUP").is_some() && w_left > 0 {
        while settle_start.elapsed() < settle_max && displaced_left() > 0 {
            std::thread::sleep(Duration::from_millis(200));
        }
        let rem = displaced_left();
        if rem == 0 {
            format!("cleanup_after={}ms", settle_start.elapsed().as_millis())
        } else {
            format!("cleanup_left={rem}")
        }
    } else if w_left == 0 {
        "cleanup=done".into()
    } else {
        format!("cleanup_left={w_left}")
    };
    let (lost, doubled, conflicts, checked, samples) = scan_all(&paths, expected);

    // Give the daemon 1s sweep a chance to flush final metrics if needed.
    let metrics = fs::read_to_string(root.join(".git/swarmd/metrics")).ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "merge_p50=n/a merge_p99=n/a".into());

    let (rss1_kb, cpu1, fds1) = daemon_proc_kb(&daemon_pid);
    // The main thread is the one that merges.
    let threads: String = daemon_threads(&daemon_pid).iter().map(|(name, s)| {
        format!(" cpu_{}={:.2}s", if *name == "swarmd" { "merge" } else { name }, s - threads0.get(name).copied().unwrap_or(0.0))
    }).collect();
    peak_rss_kb = peak_rss_kb.max(rss1_kb);
    let peak_rss = peak_rss_kb / 1024;
    peak_fds = peak_fds.max(fds1);
    let (cg1, an1, fl1, kn1) = cgroup_mem_mb(&daemon_cgroup);
    if cg1 > peak_cg { (peak_cg, peak_anon, peak_file, peak_kern) = (cg1, an1, fl1, kn1); }
    let d_cpu = (cpu1 - cpu0).max(0.0);
    let load_cpu = (self_cpu_s() - load_cpu0).max(0.0);
    let edits = done_edits.load(Ordering::Relaxed);
    let rereads = reread.load(Ordering::Relaxed);
    let col = collisions.load(Ordering::Relaxed);
    let tools = tool_edits.load(Ordering::Relaxed);
    let noops = noop_edits.load(Ordering::Relaxed);
    let errs = io_errs.load(Ordering::Relaxed);
    let ll = live_lost.load(Ordering::Relaxed);
    let ld = live_doubled.load(Ordering::Relaxed);
    let done_rate = edits as f64 / wall.max(0.001);
    let col_pct = if edits + noops > 0 { 100.0 * col as f64 / (edits + noops) as f64 } else { 0.0 };
    let loadavg = fs::read_to_string("/proc/loadavg").ok()
        .and_then(|s| s.split_whitespace().next().map(str::to_string))
        .unwrap_or_else(|| "0".into());

    println!(
        "scale agents={agents} procs={procs} files={files} cadence={cadence} wall={wall:.1}s asked={asked_rate:.1}/s done={done_rate:.1}/s \
         edits={edits} checked={checked} tools={tools} noops={noops} col_pct={col_pct:.2}% \
         LOST={lost} doubled={doubled} live_lost={ll} live_doubled={ld} conflicts={conflicts} io_errs={errs} \
         open_p50={:.2}ms open_p99={:.2}ms open_max={:.1}ms save_p50={:.2}ms save_p99={:.2}ms save_max={:.1}ms think_max={:.1}ms reread={rereads} \
         settled_after={behind_ms}ms{} {cleanup_str} {metrics} \
         daemon_cpu={d_cpu:.2}s{threads} load_cpu={load_cpu:.2}s daemon_rss={peak_rss}MB cgroup_mb={peak_cg}MB(anon={peak_anon},file={peak_file},kern={peak_kern}) \
         daemon_fds={peak_fds} free_mem={min_avail}MB load={loadavg} \
         eq_1pm={:.0} eq_5pm={:.0} eq_15pm={:.0}{}",
        open_hist.pct(0.50), open_hist.pct(0.99), open_hist.max_us as f64 / 1000.0,
        save_hist.pct(0.50), save_hist.pct(0.99), save_hist.max_us as f64 / 1000.0,
        think_hist.max_us as f64 / 1000.0,
        if settled { "" } else { " NEVER_QUIET" },
        done_rate * 60.0, done_rate * 12.0, done_rate * 4.0,
        if low_mem.load(Ordering::Relaxed) { " ABORT_LOW_MEM" } else { "" },
    );
    if !samples.is_empty() && std::env::var_os("PRINT_LOST").is_some() {
        eprintln!("lost samples: {}", samples.join("; "));
    }
    if low_mem.load(Ordering::Relaxed) {
        std::process::exit(3);
    }
    if lost > 0 || doubled > 0 || errs > 0 {
        std::process::exit(2);
    }
}

/// What idle costs. First the project alone: the daemon watches `files` files and nothing
/// happens. Then `agents` real processes each read four files and sleep. Per-agent figures are
/// what the daemon holds and burns for them while they do nothing.
pub fn idle_cost(root: &Path, agents: usize, files: usize, secs: usize) {
    let daemon_pid = std::env::var("DAEMON_PID").unwrap_or_default();
    let src = root.join("src");
    let wait = Duration::from_secs(secs as u64);
    let (rss0, cpu0, _) = daemon_proc_kb(&daemon_pid);
    std::thread::sleep(wait);
    let (rss1, cpu1, fds1) = daemon_proc_kb(&daemon_pid);
    let paths: Vec<CString> = (0..files).map(|f| CString::new(scale_file_path(&src, f).to_str().unwrap()).unwrap()).collect();
    let t0 = Instant::now();
    let mut kids = Vec::with_capacity(agents);
    for a in 0..agents {
        // Only plain system calls in the child: this process has one thread here.
        match unsafe { libc::fork() } {
            0 => unsafe {
                let mut buf = [0u8; 4096];
                for h in 0..4 {
                    let fd = libc::open(paths[(a * 4 + h) % files].as_ptr(), libc::O_RDONLY);
                    if fd >= 0 {
                        while libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) > 0 {}
                        libc::close(fd);
                    }
                }
                loop { libc::pause(); }
            },
            pid if pid > 0 => kids.push(pid),
            _ => break,
        }
    }
    let started = t0.elapsed();
    std::thread::sleep(Duration::from_secs(3));
    let (rss2, cpu2, fds2) = daemon_proc_kb(&daemon_pid);
    std::thread::sleep(wait);
    let (rss3, cpu3, fds3) = daemon_proc_kb(&daemon_pid);
    for &k in &kids { unsafe { libc::kill(k, libc::SIGKILL); } }
    for &k in &kids { unsafe { libc::waitpid(k, std::ptr::null_mut(), 0); } }
    let n = kids.len().max(1) as f64;
    println!(
        "idle files={files} agents={} project: rss={rss1}KB cpu={:.1}ms/s fds={fds1} (rss at start {rss0}KB) | \
         agents started in {:.1}s, daemon cpu for that {:.2}s ({:.0}us per agent) | \
         idle agents: rss={rss3}KB ({:.0} bytes per agent, {rss2}KB just after reading) cpu={:.1}ms/s ({:.3}us/s per agent) fds={fds2}->{fds3}",
        kids.len(), (cpu1 - cpu0) * 1000.0 / secs.max(1) as f64,
        started.as_secs_f64(), cpu2 - cpu1, (cpu2 - cpu1) * 1e6 / n,
        (rss3.saturating_sub(rss1)) as f64 * 1024.0 / n,
        (cpu3 - cpu2) * 1000.0 / secs.max(1) as f64, (cpu3 - cpu2) * 1e6 / secs.max(1) as f64 / n,
    );
}
