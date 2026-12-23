//! What a save costs the merge thread: the events of `swarmd endure`, made up here, with no
//! kernel and no real time. Not a test of anything but that no edit is lost on the way.
//!   cargo test --release bench -- --ignored --nocapture
//! SAVES, FILES, AGENTS, RATE (saves per made-up second), STALE (percent of saves made from a
//! version a peer has replaced meanwhile), BENCH_DIR. TOOLS=1: every save is by a process of
//! its own, started by its agent's (`sed -i`, a formatter), and not by threads of one process.
use super::*;
use crate::daemon::{Held, Line};

struct Bench { core: Core, now: Instant, spent: Duration, events: u64, kinds: [(Duration, u64); 3] }

impl Bench {
    fn ev(&mut self, p: &Path, e: Ev) {
        let count = |c: &Core| (c.swaps.get(p).copied().unwrap_or(0), c.left.get(p).copied().unwrap_or(0));
        let was = count(&self.core);
        let kind = match e { Ev::Opened { .. } => 0, Ev::Closed { .. } => 1, _ => 2 };
        let t = Instant::now();
        (self.core.now, self.core.at) = (self.core.now.max(self.now), self.now);
        self.core.handle(e);
        let took = t.elapsed();
        self.spent += took;
        self.events += 1;
        (self.kinds[kind].0, self.kinds[kind].1) = (self.kinds[kind].0 + took, self.kinds[kind].1 + 1);
        // Its own swaps come back as events too.
        let is = count(&self.core);
        for _ in was.0..is.0 { self.ev(p, Ev::Moved { from: None, to: Some(p.into()), dir: false }) }
        for _ in was.1..is.1 { self.ev(p, Ev::Moved { from: Some(p.into()), to: None, dir: false }) }
    }
}

#[test]
#[ignore]
fn bench() {
    // UNCHECKED=1: without the cross-checks of the test build, as a release runs.
    if std::env::var_os("UNCHECKED").is_some() { crate::daemon::UNCHECKED.store(true, std::sync::atomic::Ordering::Relaxed) }
    const HOMES: usize = 4;
    let n = |k, d| env(k, d) as usize;
    let (saves, files, agents, rate, stale) = (n("SAVES", 100_000), n("FILES", 2500), n("AGENTS", 10_000), env("RATE", 670), n("STALE", 10));
    let dir = PathBuf::from(std::env::var("BENCH_DIR").unwrap_or("/dev/shm".into())).join(format!("swarmd-bench-{}", std::process::id()));
    let (staging, src) = (dir.join(".git/swarmd"), dir.join("src"));
    fs::create_dir_all(&staging).unwrap();
    crate::load::seed(&dir, files);
    // Long under way: every agent has its line in its four files already.
    let place = |a: usize, h: usize| ((a * HOMES + h) % files, (a * HOMES + h) / files * 2);
    let mut texts: Vec<String> = (0..files).map(|i| fs::read_to_string(src.join(format!("f{i}.rs"))).unwrap()).collect();
    for (a, h) in (0..agents).flat_map(|a| (0..HOMES).map(move |h| (a, h))) {
        let (i, func) = place(a, h);
        let at = format!("    // body {func}\n");
        texts[i] = texts[i].replacen(&at, &format!("{at}    // E{a}-1\n"), 1);
    }
    texts.iter().enumerate().for_each(|(i, t)| fs::write(src.join(format!("f{i}.rs")), t).unwrap());
    let ino = unsafe { libc::inotify_init1(libc::IN_CLOEXEC) };
    let held = Held::default();
    let mut core = Core::new(dir.clone(), staging.clone(), open_tree(&dir, &staging).unwrap(), File::create(staging.join("log")).unwrap(), None, Default::default(), ino, Default::default(), held.clone());
    core.adopt(&dir);
    let mut b = Bench { now: core.now, core, spent: Duration::ZERO, events: 0, kinds: Default::default() };
    let mut r = Rng(0x9E37_79B9);
    // One process hosts every agent, as in `endure`: only the thread tells them apart.
    let shared: Line = Arc::new([4242, 4000]);
    let (tools, mut started) = (std::env::var_os("TOOLS").is_some(), 0i32);
    let mut line = |a: usize| -> Line {
        started += 1;
        if tools { Arc::new([1_000_000 + started, 500_000 + a as i32, 4000]) } else { shared.clone() }
    };
    let mut last = vec![[1u64; HOMES]; agents];
    let mut visits = vec![0usize; agents];
    let mut changed = vec![b.now; files];
    let mut late: Vec<Option<(usize, usize, String, Line)>> = vec![None; files];
    let (mut swept, mut sweeps, mut sweeping, mut made_stale, mut merging) = (b.now, 0u32, Duration::ZERO, 0usize, Duration::ZERO);
    let t0 = Instant::now();
    let write = |b: &mut Bench, last: &mut Vec<[u64; HOMES]>, changed: &mut Vec<Instant>, a: usize, h: usize, body: &str, who: Line| {
        let (i, func) = place(a, h);
        let (p, tid) = (src.join(format!("f{i}.rs")), 100_000 + a as i32);
        last[a][h] += 1;
        let (mark, line) = (format!("    // E{a}-"), format!("    // E{a}-{}\n", last[a][h]));
        let kept: String = body.split_inclusive('\n').filter(|l| !l.starts_with(&mark)).collect();
        let at = format!("    // body {func}\n");
        let new = kept.replacen(&at, &format!("{at}{line}"), 1);
        b.now += Duration::from_micros(200);
        let since = b.now;
        if a % 2 == 0 {
            let stamp = stamp_of(&fs::metadata(&p).unwrap());
            let mut f = OpenOptions::new().read(true).write(true).truncate(true).open(&p).unwrap();
            b.ev(&p, Ev::Opened { who: who.clone(), stamp, path: Some(p.clone()), again: false });
            f.write_all(new.as_bytes()).unwrap();
            let (stamp_now, body) = slurp(&f).unwrap();
            b.ev(&p, Ev::Closed { path: p.clone(), tid, who: who.clone(), since, opened: Some(stamp), stamp: stamp_now, body, pin: f, mode: CloseMode::Normal, reclosed: false, write_only: false });
        } else {
            let tmp = src.join(format!("f{i}.tmp{tid}"));
            let mut f = File::options().read(true).write(true).create_new(true).open(&tmp).unwrap();
            let empty = stamp_of(&f.metadata().unwrap());
            drop(held.lock().unwrap().push(tmp.clone(), since, f.try_clone().unwrap(), empty.0, usize::MAX));
            f.write_all(new.as_bytes()).unwrap();
            let (stamp, body) = slurp(&f).unwrap();
            b.ev(&tmp, Ev::Closed { path: tmp.clone(), tid, who: who.clone(), since, opened: Some(empty), stamp, body, pin: f, mode: CloseMode::Normal, reclosed: false, write_only: false });
            fs::rename(&tmp, &p).unwrap();
            b.ev(&p, Ev::Moved { from: Some(tmp), to: Some(p.clone()), dir: false });
        }
        changed[i] = b.now;
    };
    for _ in 0..saves {
        b.now += Duration::from_micros(1_000_000 / rate);
        if b.now.duration_since(swept) > Duration::from_secs(1) {
            let t = Instant::now();
            b.core.now = b.core.now.max(b.now);
            b.core.sweep();
            (swept, sweeps, sweeping) = (b.now, sweeps + 1, sweeping + t.elapsed());
        }
        let a = r.below(agents);
        let h = visits[a] % HOMES;
        visits[a] += 1;
        let i = place(a, h).0;
        if late[i].as_ref().is_some_and(|x| x.0 == a) { continue }
        let p = src.join(format!("f{i}.rs"));
        let stamp = stamp_of(&fs::metadata(&p).unwrap());
        // The gate asks for the name only of a file that changed in the last two seconds.
        let fresh = b.now.duration_since(changed[i]) <= Duration::from_secs(2);
        let who = line(a);
        b.ev(&p, Ev::Opened { who: who.clone(), stamp, path: fresh.then(|| p.clone()), again: false });
        let body = fs::read_to_string(&p).unwrap();
        if late[i].is_none() && r.below(100) < stale {
            late[i] = Some((a, h, body, who));
            continue;
        }
        write(&mut b, &mut last, &mut changed, a, h, &body, who);
        if let Some((a, h, body, who)) = late[i].take() {
            made_stale += 1;
            let was = b.spent;
            write(&mut b, &mut last, &mut changed, a, h, &body, who);
            merging += b.spent - was;
        }
    }
    for i in 0..files {
        if let Some((a, h, body, who)) = late[i].take() {
            made_stale += 1;
            let was = b.spent;
            write(&mut b, &mut last, &mut changed, a, h, &body, who);
            merging += b.spent - was;
        }
    }
    let done: u64 = last.iter().flatten().map(|n| n - 1).sum();
    let bodies: Vec<String> = (0..files).map(|i| fs::read_to_string(src.join(format!("f{i}.rs"))).unwrap()).collect();
    let mine = |body: &str, a: usize| {
        let mark = format!("    // E{a}-");
        body.lines().filter_map(|l| l.strip_prefix(&mark)?.parse::<u64>().ok()).fold((0, 0), |(n, c), x| (x.max(n), c + 1))
    };
    let wrong = (0..agents).flat_map(|a| (0..HOMES).map(move |h| (a, h))).filter(|&(a, h)| mine(&bodies[place(a, h).0], a) != (last[a][h], (last[a][h] > 0) as usize)).count();
    let clashes = bodies.iter().filter(|b| b.contains("<<<<<<<")).count();
    let us = |d: Duration, n: usize| d.as_secs_f64() * 1e6 / n.max(1) as f64;
    println!("bench: {done} saves ({made_stale} stale), {} events, {:.1} us of handle() per save ({:.1} on the head, {:.1} stale), {sweeps} sweeps of {:.0} us each, {:.1} s in all; wrong {wrong}, files with conflicts {clashes}",
        b.events, us(b.spent, done as usize), us(b.spent - merging, done as usize - made_stale), us(merging, made_stale), us(sweeping, sweeps as usize), t0.elapsed().as_secs_f64());
    // A move that brings a save takes the time of the save: it is counted with the moves.
    let [o, c, m] = b.kinds.map(|(d, n)| format!("{n} of {:.2} us", us(d, n as usize)));
    println!("bench: by event: opened {o}, closed {c}, moved {m}");
    drop(b);
    fs::remove_dir_all(&dir).ok();
    assert_eq!((wrong, clashes), (0, 0));
}

#[test]
#[ignore]
fn many_readers_bench() {
    if std::env::var_os("UNCHECKED").is_some() { crate::daemon::UNCHECKED.store(true, std::sync::atomic::Ordering::Relaxed) }
    let dir = PathBuf::from(std::env::var("BENCH_DIR").unwrap_or("/dev/shm".into())).join(format!("swarmd-mr-{}", std::process::id()));
    let (staging, src) = (dir.join(".git/swarmd"), dir.join("src"));
    fs::create_dir_all(&staging).unwrap();
    crate::load::seed(&dir, 6);
    let ino = unsafe { libc::inotify_init1(libc::IN_CLOEXEC) };
    let held = Held::default();
    let mut core = Core::new(dir.clone(), staging.clone(), open_tree(&dir, &staging).unwrap(), File::create(staging.join("log")).unwrap(), None, Default::default(), ino, Default::default(), held);
    core.adopt(&dir);
    let mut now = core.now;
    let ops = env("OPS", 20_000) as usize;
    for (idx, (label, readers, evict)) in [
        ("1-reader", 1usize, false),
        ("32-readers", 32, false),
        ("33-readers", 33, false),
        ("1000-readers", 1000, false),
        ("4096-readers", 4096, false),
        ("4096-evict", 4096, true),
    ].into_iter().enumerate() {
        let p = src.join(format!("f{idx}.rs"));
        let stamp = stamp_of(&fs::metadata(&p).unwrap());
        let lines: Vec<Line> = (0..readers).map(|i| Arc::from([100_000 + (idx as i32) * 10_000 + i as i32, 4000])).collect();
        // Warm up the reader table to `readers` entries.
        for who in &lines {
            now += Duration::from_micros(1);
            (core.now, core.at) = (now, now);
            core.handle(Ev::Opened { who: who.clone(), stamp, path: None, again: false });
        }
        let mut next_pid = 500_000 + (idx as i32) * 100_000;
        let t0 = Instant::now();
        for k in 0..ops {
            now += Duration::from_micros(1);
            (core.now, core.at) = (now, now);
            let who = if evict {
                next_pid += 1;
                Arc::from([next_pid, 4000])
            } else {
                lines[k % readers].clone()
            };
            core.handle(Ev::Opened { who, stamp, path: None, again: false });
        }
        let us = t0.elapsed().as_secs_f64() * 1e6 / ops as f64;
        println!("many_readers {label:12}: {ops} opens, {us:.2} us/open");
    }
    fs::remove_dir_all(&dir).ok();
}

/// Many programs that all read the same few files, and now and then save one: what an open costs.
/// AGENTS, FILES, ROUNDS.
#[test]
#[ignore]
fn readers() {
    if std::env::var_os("UNCHECKED").is_some() { crate::daemon::UNCHECKED.store(true, std::sync::atomic::Ordering::Relaxed) }
    let (agents, files, rounds) = (env("AGENTS", 10_000) as i32, env("FILES", 4) as usize, env("ROUNDS", 5) as usize);
    let rss = || fs::read_to_string("/proc/self/statm").unwrap().split(' ').nth(1).unwrap().parse::<usize>().unwrap() * 4 / 1024;
    let mut s = sim("readers", FIVE, 1, -1);
    let text: String = (0..200).map(|i| format!("line {i} of a file that everybody reads\n")).collect();
    let paths: Vec<PathBuf> = (0..files).map(|i| { s.write(&format!("f{i}"), 1, &text); s.dir.join(format!("f{i}")) }).collect();
    s.work(0);
    let was = rss();
    let (mut opens, mut saves) = (Duration::ZERO, Duration::ZERO);
    for round in 0..rounds {
        for a in 0..agents {
            for p in &paths {
                let stamp = stamp_of(&fs::metadata(p).unwrap());
                s.core.now += Duration::from_micros(300);
                s.core.at = s.core.now;
                let (t, e) = (Instant::now(), Ev::Opened { who: Arc::new([1000 + a, 1]), stamp, path: None, again: false });
                s.core.handle(e);
                opens += t.elapsed();
            }
        }
        s.now = s.core.now;
        s.core.sweep();
        for (i, p) in paths.iter().enumerate() {
            s.file = p.clone();
            s.save(1000 + round as i32, &fs::read_to_string(p).unwrap().replacen("line", &format!("by {round}\nline"), 1), i % 2 == 0);
            let t = Instant::now();
            s.work(0);
            saves += t.elapsed();
        }
    }
    println!("readers: {agents} programs, {files} files, {rounds} rounds: {:.2} us per open, {:.0} us per save, {} MB more in memory",
        opens.as_secs_f64() * 1e6 / (agents as usize * files * rounds) as f64, saves.as_secs_f64() * 1e6 / (files * rounds) as f64, rss() - was);
}
