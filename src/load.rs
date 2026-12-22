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

fn find(dir: &Path, i: usize) -> Option<(PathBuf, String)> {
    // Under churn the file moves between two names while others edit.
    let names = [dir.join(format!("f{i}.rs")), dir.join(format!("g{i}.rs"))];
    (0..200).find_map(|_| names.iter().find_map(|p| fs::read_to_string(p).ok().filter(|b| !b.is_empty()).map(|b| (p.clone(), b))).or_else(|| { std::thread::sleep(Duration::from_millis(1)); None }))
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

/// Agents as a separate process from the daemon, using plain file I/O.
pub fn hammer(root: &Path, agents: usize, calls: usize, hot: usize, style: &str) {
    let dir = root.join("src");
    let gap = env_ms("GAP_MS", 2);
    let pause = env_ms("PAUSE_MS", 200);
    let t0 = Instant::now();
    let hs: Vec<_> = (0..agents).map(|a| {
        let (dir, style) = (dir.clone(), style.to_string());
        std::thread::spawn(move || {
            if style != "edit" { return agent(&dir, a, calls, hot, &style) }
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
            (mine, removed)
        })
    }).collect();
    let done: Vec<_> = hs.into_iter().map(|h| h.join().unwrap()).collect();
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
    let read = |p: &Path| -> String { fs::read_dir(p).into_iter().flatten().flatten().filter_map(|e| fs::read_to_string(e.path()).ok()).collect() };
    let all = read(&dir);
    let kept: String = fs::read_dir(root.join(".git/swarmd")).into_iter().flatten().flatten().filter(|e| e.file_name().to_string_lossy().starts_with("conflict-")).filter_map(|e| fs::read_to_string(e.path()).ok()).collect();
    let notes = |s: &str| s.split_inclusive('\n').filter(|l| l.ends_with('\n')).filter_map(|l| l.rfind("// ").map(|i| l[i + 3..l.len() - 1].to_string())).fold(HashMap::<String, usize>::new(), |mut m, t| { *m.entry(t).or_default() += 1; m });
    let (there, aside) = (notes(&all), notes(&kept));
    let missing: Vec<_> = wrote.iter().filter(|t| !there.contains_key(*t)).collect();
    let refused = missing.iter().filter(|t| aside.contains_key(**t)).count();
    let dup = wrote.iter().filter(|t| there.get(*t).is_some_and(|n| *n > 1)).count();
    // Inside a conflict a line may show that one side took out. Elsewhere it has come back.
    let plain = notes(&outside_conflicts(&all));
    let back = removed.iter().filter(|t| plain.contains_key(**t)).count();
    if missing.len() > refused || back > 0 { fs::write(root.with_extension("missing"), missing.iter().map(|t| format!("// {t}\n")).chain(removed.iter().filter(|t| plain.contains_key(**t)).map(|t| format!("back {t}\n"))).collect::<String>()).ok(); }
    if !through { println!("UNFINISHED: the daemon is still busy with these saves, so LOST below means nothing") }
    println!("{style:8} agents={agents:3} hot={hot} gap={gap:?} pause={pause:?} edits={} LOST={} kept-aside={refused} duplicated={dup} back={back} markers={} files={} {:.0} edits/s behind={behind}ms", wrote.len() + removed.len(), missing.len() - refused, all.matches("<<<<<<<").count(), fs::read_dir(&dir).unwrap().count(), (wrote.len() + removed.len()) as f64 / wall);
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
pub fn endure(root: &Path, agents: usize, files: usize, minutes: usize, pause: usize) {
    const HOMES: usize = 4;
    crate::daemon::allow_many_files(); // systemd-inhibit sets it back to 1,024
    assert!(agents * HOMES <= files * FUNCS / 2, "too many agents for that many files");
    let (dir, t0) = (root.join("src"), Instant::now());
    let (pause, end) = (Duration::from_secs(pause as u64), Duration::from_secs(minutes as u64 * 60));
    let tools = std::env::var_os("TOOLS").is_some();
    let place = move |a: usize, h: usize| ((a * HOMES + h) % files, (a * HOMES + h) / files * 2);
    let (edits, lost, doubled, late, stop) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)), Arc::new(AtomicBool::new(false)));
    let hs: Vec<_> = (0..agents).map(|a| {
        let (dir, edits, lost, doubled, late, stop) = (dir.clone(), edits.clone(), lost.clone(), doubled.clone(), late.clone(), stop.clone());
        std::thread::Builder::new().stack_size(128 << 10).spawn(move || {
            let mut r = Rng(0x9E37_79B9 ^ ((a as u64 + 1) * 7919));
            let mut last = [0u64; HOMES];
            for h in (0..HOMES).cycle() {
                let until = Instant::now() + pause / 2 + Duration::from_micros(r.below(pause.as_micros().max(1) as usize) as u64);
                while Instant::now() < until {
                    if stop.load(Ordering::Relaxed) { return last }
                    std::thread::sleep(until.saturating_duration_since(Instant::now()).min(Duration::from_secs(1)));
                }
                let (i, func) = place(a, h);
                let p = dir.join(format!("f{i}.rs"));
                let how = if a % 2 == 0 { "inplace" } else { "rename" };
                if tools {
                    // Formatters often save a file they had nothing to change in.
                    if r.below(8) == 0 {
                        std::process::Command::new("/proc/self/exe").args(["again", p.to_str().unwrap(), how]).status().unwrap();
                    }
                    let next = last[h] + 1;
                    let (a_s, f_s, e_s, n_s) = (a.to_string(), func.to_string(), last[h].to_string(), next.to_string());
                    let st = std::process::Command::new("/proc/self/exe")
                        .args(["step", p.to_str().unwrap(), &a_s, &f_s, &e_s, &n_s, how])
                        .status().unwrap();
                    if st.success() {
                        last[h] = next;
                        edits.fetch_add(1, Ordering::Relaxed);
                        continue;
                    }
                }
                let Some((_, mut body)) = find(&dir, i) else { continue };
                if mine(&body, a) != (last[h], (last[h] > 0) as usize) {
                    // A merge may be on its way. Usually that takes milliseconds, but on a slow disk
                    // seconds. What never comes is lost; what comes after two seconds is late.
                    let t = Instant::now();
                    let (mut n, mut count) = (0, 0);
                    while t.elapsed() < Duration::from_secs(20) && !stop.load(Ordering::Relaxed) {
                        std::thread::sleep(Duration::from_millis(500));
                        let Some((_, again)) = find(&dir, i) else { continue };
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
                if !tools && r.below(8) == 0 {
                    std::process::Command::new("/proc/self/exe").args(["again", p.to_str().unwrap(), how]).status().unwrap();
                }
                if tools {
                    let next = last[h] + 1;
                    let (a_s, f_s, n_s) = (a.to_string(), func.to_string(), next.to_string());
                    if std::process::Command::new("/proc/self/exe")
                        .args(["step", p.to_str().unwrap(), &a_s, &f_s, "any", &n_s, how])
                        .status().unwrap().success()
                    {
                        last[h] = next;
                        edits.fetch_add(1, Ordering::Relaxed);
                    }
                } else {
                    last[h] += 1;
                    let new = replace_mine(&body, a, func, last[h]);
                    if a % 2 == 0 { fs::write(&p, new).unwrap() } else { save(&p, &new) }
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
    let clashes = || (0..files).filter(|i| fs::read_to_string(dir.join(format!("f{i}.rs"))).is_ok_and(|b| b.contains("<<<<<<<"))).count();
    let report = |what: &str| println!("{what} {} min: edits {} LOST {} doubled {} files with conflicts {} late {}, daemon {}", t0.elapsed().as_secs() / 60,
        edits.load(Ordering::Relaxed), lost.load(Ordering::Relaxed), doubled.load(Ordering::Relaxed), clashes(), late.load(Ordering::Relaxed), cost());
    while t0.elapsed() < end {
        std::thread::sleep(Duration::from_secs(60).min(end.saturating_sub(t0.elapsed())));
        report("at");
    }
    stop.store(true, Ordering::Relaxed);
    let last: Vec<_> = hs.into_iter().map(|h| h.join().unwrap()).collect();
    // Behind is not lost: look until all is there, or nothing has changed for ten seconds.
    let (t, mut same, mut wrong) = (Instant::now(), Instant::now(), usize::MAX);
    while wrong > 0 && same.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_secs(1));
        let bodies: Vec<String> = (0..files).map(|i| fs::read_to_string(dir.join(format!("f{i}.rs"))).unwrap_or_default()).collect();
        let now = last.iter().enumerate().flat_map(|(a, l)| l.iter().enumerate().map(move |(h, &n)| (a, h, n)))
            .filter(|&(a, h, n)| mine(&bodies[place(a, h).0], a) != (n, (n > 0) as usize)).count();
        if now != wrong { (wrong, same) = (now, Instant::now()) }
    }
    report("end");
    println!("final check: {wrong} of {} last edits missing or doubled, settled after {} s", agents * HOMES, t.elapsed().as_secs());
}
