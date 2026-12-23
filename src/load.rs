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
pub fn one(dir: &Path, i: usize, func: usize, tag: &str, style: &str, gap: Duration) -> bool {
    let Some((p, body)) = find(dir, i) else { return false };
    std::thread::sleep(gap);
    let new = edit(&body, func, tag);
    if style == "inplace" { fs::write(&p, new).unwrap() } else { save(&p, &new) }
    true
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
            let mut r = Rng(0x9E37_79B9 ^ ((a as u64 + 1) * 7919));
            (0..calls).filter_map(|k| {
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
                Some(tag)
            }).collect::<Vec<_>>()
        })
    }).collect();
    let wrote: Vec<String> = hs.into_iter().flat_map(|h| h.join().unwrap()).collect();
    drop(pools);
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
    if missing.len() > refused { fs::write(root.with_extension("missing"), missing.iter().map(|t| format!("// {t}\n")).collect::<String>()).ok(); }
    if !through { println!("UNFINISHED: the daemon is still busy with these saves, so LOST below means nothing") }
    println!("{style:8} agents={agents:3} hot={hot} gap={gap:?} pause={pause:?} edits={} LOST={} kept-aside={refused} duplicated={dup} markers={} emptied={shrunk} files={} {:.0} edits/s behind={behind}ms", wrote.len(), missing.len() - refused, all.matches("<<<<<<<").count(), fs::read_dir(&dir).unwrap().count(), wrote.len() as f64 / wall);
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

/// Runs for hours. Every agent owns one line in each of four files and keeps raising its
/// number, so files do not grow. Each visit first checks that the last edit is still there.
pub fn endure(root: &Path, agents: usize, files: usize, minutes: usize, pause: usize, style: Option<&str>) {
    const HOMES: usize = 4;
    crate::daemon::allow_many_files(); // systemd-inhibit sets it back to 1,024
    assert!(agents * HOMES <= files * FUNCS / 2, "too many agents for that many files");
    let (dir, t0) = (root.join("src"), Instant::now());
    let (pause, end) = (Duration::from_secs(pause as u64), Duration::from_secs(minutes as u64 * 60));
    let place = move |a: usize, h: usize| ((a * HOMES + h) % files, (a * HOMES + h) / files * 2);
    // What agent `a` finds of its own line: its number, and how often it is there.
    let mine = move |body: &str, a: usize| {
        let mark = format!("    // E{a}-");
        body.lines().filter_map(|l| l.strip_prefix(&mark)?.parse::<u64>().ok()).fold((0, 0), |(n, c), x| (x.max(n), c + 1))
    };
    let (edits, lost, doubled, late, gone, stop) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)), Arc::new(AtomicBool::new(false)));
    let gone_files: Arc<std::sync::Mutex<std::collections::HashSet<usize>>> = Arc::new(std::sync::Mutex::new(std::collections::HashSet::new()));
    let claude = style == Some("claude")
        || std::env::var("STYLE").as_deref() == Ok("claude")
        || std::env::var("POOL").as_deref() == Ok("claude");
    let all_inplace = !claude && std::env::var_os("INPLACE").is_some();
    let pools = PoolMode::from_env(claude);
    let hs: Vec<_> = (0..agents).map(|a| {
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
                    let (mut n, mut count) = (0, 0);
                    while t.elapsed() < Duration::from_secs(20) && !stop.load(Ordering::Relaxed) {
                        std::thread::sleep(Duration::from_millis(500));
                        let Some((_, again)) = read_it(i) else { continue };
                        body = again;
                        (n, count) = mine(&body, a);
                        if (n, count) == (last[h], 1) { break }
                    }
                    if stop.load(Ordering::Relaxed) && (n, count) != (last[h], 1) { return last }
                    if t.elapsed() > Duration::from_secs(2) { late.fetch_add(1, Ordering::Relaxed); }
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
                let inplace = !claude && (all_inplace || a % 2 == 0);
                let save_style = if claude { "claude" } else if inplace { "inplace" } else { "rename" };
                if r.below(8) == 0 {
                    if let Some(pools) = &pools {
                        if claude || r.below(2) == 0 {
                            pools.save(&p, body.clone(), save_style);
                        } else {
                            std::process::Command::new("/proc/self/exe").args(["again", p.to_str().unwrap(), save_style]).status().unwrap();
                        }
                    } else {
                        std::process::Command::new("/proc/self/exe").args(["again", p.to_str().unwrap(), save_style]).status().unwrap();
                    }
                }
                last[h] += 1;
                let (mark, line) = (format!("    // E{a}-"), format!("    // E{a}-{}\n", last[h]));
                let kept: String = body.split_inclusive('\n').filter(|l| !l.starts_with(&mark)).collect();
                let at = format!("    // body {func}\n");
                let new = kept.replacen(&at, &format!("{at}{line}"), 1);
                if let Some(pools) = &pools {
                    pools.save(&p, new, save_style);
                } else if inplace {
                    fs::write(&p, new).unwrap();
                } else {
                    save(&p, &new);
                }
                edits.fetch_add(1, Ordering::Relaxed);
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
    let clashes = || (0..files).filter(|i| fs::read_to_string(dir.join(format!("f{i}.rs"))).is_ok_and(|b| b.contains("<<<<<<<"))).count();
    let report = |what: &str| println!("{what} {} min: edits {} LOST {} doubled {} gone {} files with conflicts {} late {}, daemon {}", t0.elapsed().as_secs() / 60,
        edits.load(Ordering::Relaxed), lost.load(Ordering::Relaxed), doubled.load(Ordering::Relaxed), gone.load(Ordering::Relaxed), clashes(), late.load(Ordering::Relaxed), cost());
    while t0.elapsed() < end {
        std::thread::sleep(Duration::from_secs(60).min(end.saturating_sub(t0.elapsed())));
        report("at");
    }
    stop.store(true, Ordering::Relaxed);
    let last: Vec<_> = hs.into_iter().map(|h| h.join().unwrap()).collect();
    drop(pools);
    // Behind is not lost: look until all is there, or nothing has changed for ten seconds.
    let (t, mut same, mut wrong, mut bodies) = (Instant::now(), Instant::now(), usize::MAX, vec![]);
    while wrong > 0 && same.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_secs(1));
        bodies = (0..files).map(|i| fs::read_to_string(dir.join(format!("f{i}.rs"))).unwrap_or_default()).collect();
        let now = last.iter().enumerate().flat_map(|(a, l)| l.iter().enumerate().map(move |(h, &n)| (a, h, n)))
            .filter(|&(a, h, n)| mine(&bodies[place(a, h).0], a) != (n, (n > 0) as usize)).count();
        if now != wrong { (wrong, same) = (now, Instant::now()) }
    }
    report("end");
    let (mut missing, mut dup) = (0usize, 0usize);
    for (a, l) in last.iter().enumerate() {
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
        for (a, l) in last.iter().enumerate() {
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
