//! Random agents against the real save path, without the kernel or real time. The files are
//! real; the events a kernel would send are made up here. As in life, opens and closes come by
//! one queue and names by another: each keeps its order, but either may run behind the other.
//! Every line written is different, so in the end each must be in the file exactly once.
mod check;
mod packed;
mod bench;

use crate::daemon::{APPENDS, CloseMode, Core, EMPTIES, Ev, WRITE_ONLY, open_tree, openat_file, slurp, stamp_of};
use crate::load::Rng;
use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Debug)]
enum How { InPlace, Rename, Append }

enum Doing {
    Idle,
    /// Has read this text and will add a line to it.
    Thinking(String, How, crate::daemon::Line),
    /// Has the file open for writing. Only the bytes are missing.
    Writing(File, String, Instant, crate::Stamp, crate::daemon::Line, u8),
}

struct Sim { dir: PathBuf, file: PathBuf, core: Core, queues: [VecDeque<(Instant, Ev)>; 2], seen: std::collections::HashSet<String>, now: Instant, r: Rng, held: crate::daemon::Held, changing: bool }

impl Sim {
    fn send(&mut self, e: Ev) {
        self.queues[matches!(e, Ev::Moved { .. } | Ev::Gone(_) | Ev::NewDir(_) | Ev::Rescan) as usize].push_back((self.now, e))
    }

    /// Let the daemon handle all but the last `lag` events.
    fn work(&mut self, lag: usize) {
        while self.queues.iter().map(VecDeque::len).sum::<usize>() > lag {
            let k = if self.queues[0].is_empty() || self.queues[1].is_empty() { self.queues[0].is_empty() as usize } else { self.r.below(2) };
            self.deliver(k);
        }
    }

    fn deliver(&mut self, k: usize) {
        let (t, e) = self.queues[k].pop_front().unwrap();
        (self.core.now, self.core.at) = (self.core.now.max(t), t);
        let (swaps0, left0) = (self.core.swaps.clone(), self.core.left.clone());
        self.core.handle(e);
        if !self.changing && std::env::var_os("SWARM_DEBUG").is_some() {
            // Nobody here deletes, so a line that repeats or goes missing is the first mistake.
            let (body, mut seen) = (self.core.current(&self.file), std::collections::HashSet::new());
            let twice = body.lines().find(|l| !seen.insert(l.to_string())).map(str::to_string);
            if let Some(l) = twice.or_else(|| self.seen.difference(&seen).next().cloned()) {
                eprintln!("FIRST BAD {l}");
                self.core.show(&self.file);
                panic!("bad simulation")
            }
            self.seen = seen;
        }
        // Its own swaps and asides come back as events too.
        let added = |now: &std::collections::HashMap<PathBuf, u32>, was: &std::collections::HashMap<PathBuf, u32>| -> Vec<(PathBuf, u32)> {
            now.iter().filter_map(|(p, &n)| n.checked_sub(was.get(p).copied().unwrap_or(0)).filter(|&d| d > 0).map(|d| (p.clone(), d))).collect()
        };
        for (p, d) in added(&self.core.swaps, &swaps0) {
            for _ in 0..d { self.send(Ev::Moved { from: None, to: Some(p.clone()), dir: false }); }
        }
        for (p, d) in added(&self.core.left, &left0) {
            for _ in 0..d { self.send(Ev::Moved { from: Some(p.clone()), to: None, dir: false }); }
        }
    }

    /// Process `pid` reads the file.
    fn read(&mut self, pid: i32) -> String {
        let stamp = stamp_of(&fs::metadata(&self.file).unwrap());
        self.send(Ev::Opened { who: Arc::new([pid]), stamp, path: Some(self.file.clone()), again: false });
        fs::read_to_string(&self.file).unwrap()
    }

    /// Process `pid` writes a new file.
    fn write(&mut self, name: &str, pid: i32, text: &str) {
        self.now += Duration::from_millis(1);
        let (tmp, since) = (self.dir.join(name), self.now);
        let mut f = File::options().read(true).write(true).create_new(true).open(&tmp).unwrap();
        drop(self.held.lock().unwrap().push(tmp, since, f.try_clone().unwrap(), f.metadata().unwrap().ino(), usize::MAX));
        f.write_all(text.as_bytes()).unwrap();
        self.close(f, Arc::new([pid]), None, since);
    }

    /// The new file gets the name of the shared one.
    fn rename(&mut self, name: &str) {
        let tmp = self.dir.join(name);
        fs::rename(&tmp, &self.file).unwrap();
        self.send(Ev::Moved { from: Some(tmp), to: Some(self.file.clone()), dir: false });
    }

    /// Process `pid` saves the file, in place or by a new one with its name.
    fn save(&mut self, pid: i32, text: &str, by_rename: bool) {
        self.now += Duration::from_millis(1);
        let (who, since): (crate::daemon::Line, _) = (Arc::new([pid]), self.now);
        if by_rename {
            self.write("tmp", pid, text);
            self.rename("tmp");
        } else {
            let stamp = stamp_of(&fs::metadata(&self.file).unwrap());
            let mut f = OpenOptions::new().read(true).write(true).truncate(true).open(&self.file).unwrap();
            self.send(Ev::Opened { who: who.clone(), stamp, path: Some(self.file.clone()), again: false });
            f.write_all(text.as_bytes()).unwrap();
            self.close_as(f, who, pid, Some(stamp), since, EMPTIES);
        }
    }

    /// Thread `tid` of process `pid` saves by a new file.
    fn save_as(&mut self, tid: i32, pid: i32, text: &str) {
        self.save(pid, text, true);
        for (_, e) in self.queues.iter_mut().flatten() {
            if let Ev::Closed { tid: t, who, .. } = e { if who[0] == pid { *t = tid } }
        }
    }

    fn close(&mut self, f: File, who: crate::daemon::Line, opened: Option<crate::Stamp>, since: Instant) {
        let tid = who[0];
        self.close_as(f, who, tid, opened, since, 0);
    }

    /// `open` is what the gate saw of the open: `APPENDS`, `EMPTIES`, or 0 when it did not look.
    fn close_as(&mut self, f: File, who: crate::daemon::Line, tid: i32, opened: Option<crate::Stamp>, since: Instant, open: u8) {
        let fd_path = format!("/proc/self/fd/{}", f.as_raw_fd());
        let path = fs::read_link(&fd_path).unwrap();
        let (stamp, body) = slurp(&f).unwrap();
        // fanotify hands the daemon an O_RDONLY fd after the writer closes its writable fd.
        let pin = File::open(&fd_path).unwrap_or(f);
        self.send(Ev::Closed { path, tid, who, since, opened, stamp, body, pin, mode: CloseMode::Normal, reclosed: false, open });
    }
}

/// A folder with one file in it, known to a daemon.
fn sim(name: &str, text: &str, seed: u64, ino: i32) -> Sim {
    let dir = Path::new("/dev/shm").join(format!("swarmd-sim-{}-{:?}-{name}", std::process::id(), std::thread::current().id()));
    let staging = dir.join(".git/swarmd");
    fs::create_dir_all(&staging).unwrap();
    let file = dir.join("list.txt");
    fs::write(&file, text).unwrap();
    let held = crate::daemon::Held::default();
    let tree = open_tree(&dir, &staging).unwrap();
    let core = Core::new(dir.clone(), staging.clone(), tree, File::create(staging.join("log")).unwrap(), None, Default::default(), ino, Default::default(), held.clone());
    let mut s = Sim { now: core.now, core, queues: Default::default(), seen: Default::default(), r: Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1), dir, file, held, changing: false };
    if ino < 0 { s.core.found(&s.file) } else { s.core.adopt(&s.dir.clone()) }
    s
}

impl Drop for Sim {
    fn drop(&mut self) { fs::remove_dir_all(&self.dir).ok(); }
}

fn start(seed: u64, ino: i32) -> (Sim, Vec<String>) {
    let wrote: Vec<String> = (0..6).map(|i| format!("start {i}")).collect();
    (sim(&seed.to_string(), &(wrote.join("\n") + "\n"), seed, ino), wrote)
}

/// With `change`, agents also replace, delete and move lines, their own and others', and save
/// again from memory. What should come of it is kept alongside: each save's changes against
/// what its writer last read or wrote, applied in the order of the saves. A conflict will do
/// instead, as long as it hides nothing.
fn run(seed: u64, agents: usize, steps: usize, ways: &[How], change: Option<Change>) -> Result<(), String> {
    use std::os::fd::{FromRawFd, OwnedFd};
    let ino = unsafe { libc::inotify_init1(libc::IN_CLOEXEC) };
    assert!(ino >= 0);
    let ino = unsafe { OwnedFd::from_raw_fd(ino) };
    let (mut s, mut wrote) = start(seed, ino.as_raw_fd());
    let mut doing: Vec<Doing> = (0..agents).map(|_| Doing::Idle).collect();
    s.changing = change.is_some();
    // What each agent's own process last read or wrote, and what all the saves amount to.
    let mut memo: Vec<Option<String>> = vec![None; agents];
    let mut ideal = Ideal::new(&wrote);
    let (mut shown, mut steps) = (false, steps);
    let trace = std::env::var_os("SWARM_DEBUG").is_some();
    for step in 0.. {
        if change.is_some() && !shown && fs::read_to_string(&s.file).unwrap().contains("<<<<<<<") {
            (shown, steps) = (true, step);
        }
        if step >= steps && doing.iter().all(|d| matches!(d, Doing::Idle)) { break }
        // At the end, everybody finishes what they began.
        let a = if step < steps { s.r.below(agents) } else { step % agents };
        s.now += Duration::from_millis([1, 5, 40, 400, 1500][s.r.below(5)]);
        // An agent, or a tool it starts for this one step.
        let agent = 100 + a as i32;
        let tool: crate::daemon::Line = if s.r.below(2) == 0 { Arc::new([agent]) } else { Arc::new([10_000 + step as i32, agent]) };
        let on = |s: &Sim| fs::metadata(&s.file).unwrap();
        // The gate lets nobody in while somebody writes in place.
        let busy = doing.iter().any(|d| matches!(d, Doing::Writing(f, ..) if f.metadata().unwrap().ino() == on(&s).ino()));
        doing[a] = match std::mem::replace(&mut doing[a], Doing::Idle) {
            // Save again from memory, without looking.
            Doing::Idle if step < steps && !busy && change.is_some_and(|c| memo[a].is_some() && s.r.below(100) < c.again) => {
                Doing::Thinking(memo[a].clone().unwrap(), ways[s.r.below(ways.len())], Arc::new([agent]))
            }
            Doing::Idle if step < steps && !busy => {
                let (stamp, text) = (stamp_of(&on(&s)), fs::read_to_string(&s.file).unwrap());
                // Most programs open a file once to read it, then save it.
                let once = change.is_some_and(|c| !c.twice);
                if !once {
                    s.send(Ev::Opened { who: tool.clone(), stamp, path: Some(s.file.clone()), again: false });
                    if tool.len() > 1 || s.r.below(2) == 0 { s.send(Ev::Opened { who: Arc::new([agent]), stamp, path: Some(s.file.clone()), again: false }) }
                }
                let who = if s.r.below(2) == 0 { tool } else { Arc::new([agent]) };
                if once { s.send(Ev::Opened { who: who.clone(), stamp, path: Some(s.file.clone()), again: false }) }
                if trace && change.is_some() { eprintln!("step {step}: agent {a} read, saves as {who:?}:\n{text}") }
                Doing::Thinking(text, ways[s.r.below(ways.len())], who)
            }
            Doing::Thinking(text, how, who) if how != How::Rename && !busy => {
                let (stamp, line) = (stamp_of(&on(&s)), format!("line {step} by {a}"));
                // A tool that had nothing to change often saves the file all the same.
                let same = how != How::Append && s.r.below(4) == 0;
                let new = if how == How::Append { format!("{text}{line}\n") } else if same { text.clone() } else if let Some(c) = change { changed(&text, &line, a, c, &mut s.r) } else { with(&text, &line, &mut s.r) };
                if !same && change.is_none() { wrote.push(line.clone()) }
                let f = if how == How::Append { OpenOptions::new().read(true).append(true).open(&s.file) } else { OpenOptions::new().read(true).write(true).truncate(true).open(&s.file) }.unwrap();
                // The gate sees that this open is not for reading.
                s.send(Ev::Opened { who: who.clone(), stamp, path: Some(s.file.clone()), again: true });
                if trace && change.is_some() { eprintln!("step {step}: agent {a} writes {how:?} as {who:?}:\n{new}") }
                ideal.save(&text, &new);
                // What `>>` leaves behind is not something its writer has seen.
                memo[a] = (who.len() == 1 && how != How::Append).then(|| new.clone());
                let (text, open) = if how == How::Append { (line + "\n", APPENDS) } else { (new, EMPTIES) };
                Doing::Writing(f, text, s.now, stamp, who, open)
            }
            Doing::Thinking(text, How::Rename, who) => {
                let (line, tmp) = (format!("line {step} by {a}"), s.dir.join(format!("tmp{step}")));
                let same = s.r.below(4) == 0;
                let new = if same { text.clone() } else if let Some(c) = change { changed(&text, &line, a, c, &mut s.r) } else { with(&text, &line, &mut s.r) };
                if !same && change.is_none() { wrote.push(line.clone()) }
                if trace && change.is_some() { eprintln!("step {step}: agent {a} renames as {who:?}:\n{new}") }
                ideal.save(&text, &new);
                memo[a] = (who.len() == 1).then(|| new.clone());
                let mut f = File::options().read(true).write(true).create_new(true).open(&tmp).unwrap();
                drop(s.held.lock().unwrap().push(tmp.clone(), s.now, f.try_clone().unwrap(), f.metadata().unwrap().ino(), usize::MAX));
                f.write_all(new.as_bytes()).unwrap();
                let since = s.now;
                s.close(f, who, None, since);
                fs::rename(&tmp, &s.file).unwrap();
                let to = s.file.clone();
                s.send(Ev::Moved { from: Some(tmp), to: Some(to), dir: false });
                Doing::Idle
            }
            Doing::Writing(mut f, text, since, stamp, who, open) => {
                f.write_all(text.as_bytes()).unwrap();
                let tid = who[0];
                s.close_as(f, who, tid, Some(stamp), since, WRITE_ONLY | open);
                Doing::Idle
            }
            other => other,
        };
        let lag = s.r.below(4);
        s.work(lag);
    }
    s.work(0);
    let got = fs::read_to_string(&s.file).unwrap();
    if change.is_some() { return ideal.judge(&got, &s.dir).map_err(|e| format!("seed {seed}: {e}")) }
    match wrote.iter().map(|w| (w, got.lines().filter(|l| l == w).count())).find(|x| x.1 != 1) {
        None if got.lines().count() == wrote.len() => Ok(()),
        bad => Err(format!("seed {seed}: {bad:?}, {} lines for {}", got.lines().count(), wrote.len())),
    }
}

#[derive(Clone, Copy)]
struct Change {
    /// Out of 100: saves made from memory, without reading again.
    again: usize,
    /// Change lines others wrote, too.
    peers: bool,
    /// The file is opened twice for a read, as a tool and then the agent that ran it might.
    twice: bool,
}

/// One change to `text`: mostly to lines of agent `a`'s own, `line` being what is new.
fn changed(text: &str, line: &str, a: usize, c: Change, r: &mut Rng) -> String {
    let mut l: Vec<&str> = text.lines().collect();
    let by = format!(" by {a}");
    let kind = r.below(if c.peers { 9 } else { 6 });
    let hit: Vec<usize> = (0..l.len()).filter(|&i| l[i].ends_with(&by) == (kind < 6)).collect();
    let pick = if hit.is_empty() { None } else { Some(hit[r.below(hit.len())]) };
    match (kind, pick) {
        (2 | 3 | 6, Some(i)) => l[i] = line,
        (4 | 7, Some(i)) => { l.remove(i); }
        (5 | 8, Some(i)) => { let x = l.remove(i); l.insert(r.below(l.len() + 1), x) }
        _ => l.insert(r.below(l.len() + 1), line),
    }
    l.iter().map(|x| format!("{x}\n")).collect()
}

/// The lines the file should hold, from what each save changed.
struct Ideal {
    lines: std::collections::BTreeSet<String>,
    moved: std::collections::HashSet<String>,
    deleted: std::collections::HashSet<String>,
    /// Lines a correct merge may have either way.
    open: std::collections::HashSet<String>,
    /// Two saves changed one line. A merge can only show both.
    clash: bool,
}

impl Ideal {
    fn new(start: &[String]) -> Self {
        Ideal { lines: start.iter().cloned().collect(), moved: Default::default(), deleted: Default::default(), open: Default::default(), clash: false }
    }

    fn save(&mut self, base: &str, new: &str) {
        let (was, is): (Vec<&str>, Vec<&str>) = (base.lines().collect(), new.lines().collect());
        // Longest run of lines both have in the same order. The others both have were moved.
        let mut n = vec![vec![0u16; is.len() + 1]; was.len() + 1];
        for i in (0..was.len()).rev() {
            for j in (0..is.len()).rev() {
                n[i][j] = if was[i] == is[j] { n[i + 1][j + 1] + 1 } else { n[i + 1][j].max(n[i][j + 1]) };
            }
        }
        let (mut i, mut j, mut stayed) = (0, 0, std::collections::HashSet::new());
        while i < was.len() && j < is.len() {
            if was[i] == is[j] { stayed.insert(was[i]); (i, j) = (i + 1, j + 1) } else if n[i + 1][j] >= n[i][j + 1] { i += 1 } else { j += 1 }
        }
        let adds = is.iter().any(|x| !was.contains(x));
        for &x in &was {
            if !is.contains(&x) {
                // Two who only take a line away agree. Anything else done to it twice does not.
                let agreed = !adds && self.deleted.contains(x);
                self.clash |= !self.lines.remove(x) && !agreed && !self.moved.contains(x);
                if !adds { self.deleted.insert(x.into()); }
                // A line one moved and another removed may stay or go, as in any line merge.
                if self.moved.contains(x) { self.open.insert(x.into()); }
            } else if !stayed.contains(x) {
                if !self.lines.contains(x) {
                    self.clash |= !self.deleted.contains(x);
                    self.open.insert(x.into());
                }
                // Moved by two at once, it can be in both places.
                if !self.moved.insert(x.into()) { self.open.insert(x.into()); }
            }
        }
        self.lines.extend(is.iter().filter(|x| !was.contains(x)).map(|x| x.to_string()));
    }

    fn judge(&self, got: &str, dir: &Path) -> Result<(), String> {
        let kept: String = fs::read_dir(dir.join(".git/swarmd")).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with("conflict-")).filter_map(|e| fs::read_to_string(e.path()).ok()).collect();
        let lost: Vec<&String> = self.lines.iter().filter(|x| !self.open.contains(*x) && !got.lines().chain(kept.lines()).any(|l| l == *x)).collect();
        if got.contains("<<<<<<<") || !kept.is_empty() {
            return if lost.is_empty() { Ok(()) } else { Err(format!("LOST from a conflict {lost:?}")) };
        }
        let back: Vec<&str> = got.lines().filter(|l| !self.lines.contains(*l) && !self.open.contains(*l)).collect();
        let twice: Vec<&str> = got.lines().filter(|l| !self.open.contains(*l) && got.lines().filter(|x| x == l).count() > 1).collect();
        match () {
            _ if !lost.is_empty() => Err(format!("LOST {lost:?}")),
            _ if !back.is_empty() => Err(format!("BACK {back:?}")),
            _ if !twice.is_empty() => Err(format!("TWICE {twice:?}")),
            _ if self.clash => Err("two changes to one line, and no conflict".into()),
            _ => Ok(()),
        }
    }
}

fn with(text: &str, line: &str, r: &mut Rng) -> String {
    let mut l: Vec<&str> = text.lines().collect();
    let at = r.below(l.len() + 1);
    l.insert(at, line);
    l.join("\n") + "\n"
}

fn many(what: &str, ways: &[How]) {
    let (from, runs) = (env("SEED", 0), env("RUNS", 300));
    let bad: Vec<String> = (from..from + runs).filter_map(|s| run(s, env("AGENTS", 5) as usize, env("STEPS", 80) as usize, ways, None).err()).collect();
    assert!(bad.is_empty(), "{what}: {} of {runs} runs went wrong, first: {}", bad.len(), bad[0]);
}

/// An agent on its own, changing its lines in place, comes out right. With two, a few in
/// a thousand do not yet.
#[test]
#[ignore = "known gap 7: main and old-reads fail it too"]
fn changing_writers_in_place() {
    let change = Change { again: 50, peers: false, twice: false };
    let bad: Vec<String> = (0..env("RUNS", 300)).filter_map(|s| run(s, 1, 5, &[How::InPlace], Some(change)).err()).collect();
    assert!(bad.is_empty(), "{} runs went wrong, first: {}", bad.len(), bad[0]);
}

/// How often each way of going wrong turns up. Run with --nocapture.
#[test]
#[ignore]
fn changes_report() {
    let (from, runs) = (env("SEED", 0), env("RUNS", 2000));
    let (agents, steps) = (env("AGENTS", 3) as usize, env("STEPS", 20) as usize);
    for (name, ways) in [("in place", &[How::InPlace][..]), ("rename", &[How::Rename]), ("mixed", &[How::InPlace, How::Rename])] {
        for again in [0, 50] {
            for (peers, twice) in [(false, false), (true, false), (false, true), (true, true)] {
                let mut count = std::collections::BTreeMap::<String, (usize, u64)>::new();
                for seed in from..from + runs {
                    if let Err(e) = run(seed, agents, steps, ways, Some(Change { again, peers, twice })) {
                        let what = e.split_once(": ").unwrap().1;
                        let what = what.split(" [").next().unwrap().to_string();
                        count.entry(what).or_insert((0, seed)).0 += 1;
                    }
                }
                println!("{name:8} from memory {again:2}% peers {peers:5} read twice {twice:5}: of {runs}, {count:?}");
            }
        }
    }
}

/// One run, to look into: SEED=, WAY=inplace|rename|mixed, AGAIN=, PEERS=, SWARM_DEBUG=1.
#[test]
#[ignore]
fn changes_one() {
    let ways: &[How] = match std::env::var("WAY").as_deref() { Ok("inplace") => &[How::InPlace], Ok("rename") => &[How::Rename], _ => &[How::InPlace, How::Rename] };
    let change = Change { again: env("AGAIN", 0) as usize, peers: env("PEERS", 0) == 1, twice: env("TWICE", 0) == 1 };
    run(env("SEED", 0), env("AGENTS", 3) as usize, env("STEPS", 20) as usize, ways, Some(change)).unwrap();
}

fn env(k: &str, d: u64) -> u64 { std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d) }

/// A save that equals an old version, from someone who has read past that version, is not
/// a script putting it back: what was added since and not seen must stay.
#[test]
#[ignore = "known gap 7: main and old-reads fail it too"]
fn an_old_text_from_one_who_read_newer() {
    let change = Change { again: 0, peers: false, twice: false };
    run(256, 1, 5, &[How::Rename], Some(change)).unwrap();
    run(155, 3, 20, &[How::InPlace, How::Rename], Some(change)).unwrap();
}

/// Change a file, run the tests, put it back: what mutation testing and dry runs do.
#[test]
fn a_script_that_puts_a_file_back() {
    for (peer, by_rename) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut s = sim(&format!("back{peer}{by_rename}"), "one\ntwo\nthree\nfour\nfive\n", 1, -1);
        let was = s.read(500);
        s.save(500, "one\nBROKEN\nthree\nfour\nfive\n", by_rename);
        s.work(0);
        if peer {
            let t = s.read(600);
            s.save(600, &(t + "six\n"), false);
            s.work(0);
        }
        s.now += Duration::from_secs(5);
        s.save(500, &was, by_rename);
        s.work(0);
        assert_eq!(fs::read_to_string(&s.file).unwrap(), if peer { was + "six\n" } else { was }, "peer {peer}, by rename {by_rename}");
    }
}

/// One process, two saves by rename. The news of the first name comes after the whole second save,
/// which must not pass for something the first one undoes.
#[test]
fn late_news_of_an_earlier_save() {
    let mut s = sim("late", "one\ntwo\n", 1, -1);
    let was = s.read(500);
    s.write("tmp1", 500, &was); // saved unchanged, not renamed yet
    let t = s.read(600);
    s.save(600, &(t + "six\n"), false);
    let t = s.read(500);
    s.write("tmp2", 500, &(t + "seven\n"));
    s.rename("tmp2");
    s.work(0);
    s.rename("tmp1");
    s.work(0);
    assert_eq!(fs::read_to_string(&s.file).unwrap(), "one\ntwo\nsix\nseven\n");
}

impl Sim {
    fn mv(&mut self, from: &Path, to: &Path) {
        fs::rename(from, to).unwrap();
        self.send(Ev::Moved { from: Some(from.into()), to: Some(to.into()), dir: false });
    }

    fn remove(&mut self, p: &Path) {
        fs::remove_file(p).unwrap();
        self.send(Ev::Gone(p.into()));
    }
}

const FIVE: &str = "one\ntwo\nthree\nfour\nfive\n";

/// Vim, Emacs, `sed -i.bak` and `perl -i.bak` rename the file aside and write a new one in its
/// place. Both edits must be in the file, and it must still be there.
#[test]
fn an_editor_that_keeps_a_backup() {
    for (prompt, keep) in [(true, true), (false, true), (true, false), (false, false)] {
        let mut s = sim(&format!("bak{prompt}{keep}"), FIVE, 1, -1);
        let (file, bak) = (s.file.clone(), s.dir.join("list.txt~"));
        let was = s.read(500);
        let peer = s.read(600);
        s.save(600, &peer.replace("four\n", "four\nPEER\n"), true);
        s.work(0);
        s.mv(&file, &bak);
        // The daemon may hear of the rename before the new file is there, or after.
        if prompt { s.work(0) }
        s.write("list.txt", 500, &was.replace("one\n", "one\nMINE\n"));
        if !keep { s.remove(&bak) }
        s.work(0);
        assert_eq!(fs::read_to_string(&file).unwrap(), "one\nMINE\ntwo\nthree\nfour\nPEER\nfive\n", "prompt {prompt}, keep {keep}");
        assert_eq!(bak.exists(), keep);
    }
}

/// `perl -i`, `git checkout` and `git apply` delete a file and make it again. News of the
/// delete can be handled in between.
#[test]
fn a_file_deleted_and_made_again() {
    let mut s = sim("remade", FIVE, 1, -1);
    let file = s.file.clone();
    let was = s.read(500);
    let peer = s.read(600);
    s.save(600, &peer.replace("four\n", "four\nPEER\n"), true);
    s.work(0);
    s.remove(&file);
    s.work(0);
    s.write("list.txt", 500, &was.replace("one\n", "one\nMINE\n"));
    s.work(0);
    assert_eq!(fs::read_to_string(&file).unwrap(), "one\nMINE\ntwo\nthree\nfour\nPEER\nfive\n");
}

/// A file that stays deleted is forgotten: one made there later owes it nothing.
#[test]
fn a_file_that_stays_deleted_is_forgotten() {
    let mut s = sim("forgot", FIVE, 1, -1);
    let file = s.file.clone();
    s.remove(&file);
    s.work(0);
    s.now += Duration::from_secs(20);
    s.core.now = s.now;
    s.core.sweep();
    assert!(!s.core.knows(&file));
}

/// `git checkout` deletes and makes again too, and must get exactly what it wrote.
#[test]
fn a_new_file_by_someone_who_never_read_the_old_one_is_taken_as_is() {
    let mut s = sim("fresh", FIVE, 1, -1);
    let file = s.file.clone();
    let peer = s.read(600);
    s.save(600, &peer.replace("four\n", "four\nPEER\n"), true);
    s.work(0);
    s.remove(&file);
    s.work(0);
    s.write("list.txt", 500, "one\nTWO\nthree\nfour\nfive\n");
    s.work(0);
    assert_eq!(fs::read_to_string(&file).unwrap(), "one\nTWO\nthree\nfour\nfive\n");
}

/// Under load the two halves of a rename are heard one at a time, so the old name looks
/// deleted. When the file comes back to it, what happened under the other name must come too.
#[test]
fn a_file_renamed_back_brings_its_past() {
    let mut s = sim("back-again", FIVE, 1, -1);
    let (old, new) = (s.file.clone(), s.dir.join("other.txt"));
    fs::rename(&old, &new).unwrap();
    s.send(Ev::Moved { from: Some(old.clone()), to: None, dir: false });
    s.work(0);
    s.send(Ev::Moved { from: None, to: Some(new.clone()), dir: false });
    s.work(0);
    s.file = new.clone();
    let first = s.read(600);
    s.save(600, &first.replace("two\n", "TWO\n"), true);
    s.work(0);
    let was = s.read(500);
    let peer = s.read(700);
    s.save(700, &peer.replace("TWO\n", "2\n"), true);
    s.work(0);
    fs::rename(&new, &old).unwrap();
    s.send(Ev::Moved { from: Some(new), to: Some(old.clone()), dir: false });
    s.work(0);
    s.file = old.clone();
    s.save(500, &was.replace("four\n", "four\nMINE\n"), true);
    s.work(0);
    assert_eq!(fs::read_to_string(&old).unwrap(), "one\n2\nthree\nfour\nMINE\nfive\n");
}

/// The file moves and moves back before we hear of either, while a save lands under its first
/// name. Taking that one for a stray took the only copy there was.
#[test]
fn a_file_that_moved_back_already_is_not_a_stray() {
    let mut s = sim("flip-back", FIVE, 1, -1);
    let (f, g) = (s.file.clone(), s.dir.join("other.txt"));
    let was = s.read(500);
    s.mv(&f, &g);
    s.work(0);
    s.file = g.clone();
    let peer = s.read(600);
    s.save(600, &peer.replace("four\n", "four\nPEER\n"), true);
    s.work(0);
    s.file = f.clone();
    s.write("tmp", 500, &was.replace("one\n", "one\nMINE\n"));
    s.rename("tmp");
    s.mv(&f, &g);
    s.mv(&g, &f);
    s.work(0);
    assert_eq!(fs::read_to_string(&f).unwrap(), "one\nMINE\ntwo\nthree\nfour\nPEER\nfive\n");
    assert!(!g.exists());
}

/// `sed -i.bak` writes its temp file first, then renames twice. The temp is known under its
/// own name by then, and the file's history, waiting at the name, must outlast its arrival.
#[test]
fn sed_keeps_a_backup() {
    let mut s = sim("sedbak", FIVE, 1, -1);
    let (file, bak) = (s.file.clone(), s.dir.join("list.txt.bak"));
    let was = s.read(500);
    let text = s.read(600);
    s.write("sedXYZ", 600, &text.replace("four\n", "four\nSED\n"));
    s.work(0);
    s.mv(&file, &bak);
    s.work(0);
    s.mv(&s.dir.join("sedXYZ"), &file);
    s.work(0);
    s.write("tmp", 500, &was.replace("one\n", "one\nMINE\n"));
    s.mv(&s.dir.join("tmp"), &file);
    s.work(0);
    assert_eq!(fs::read_to_string(&file).unwrap(), "one\nMINE\ntwo\nthree\nfour\nSED\nfive\n");
}

/// A program kept waiting too long is let in while the writer is still at it, and reads what
/// is not yet a version. It read that save all the same, not whatever its parent once read.
#[test]
fn let_in_while_another_writes() {
    for own_line in ["", "r\n"] {
        let mut s = sim(&format!("midway{}", own_line.len()), FIVE, 1, -1);
        let was = s.read(9);
        s.work(0);
        let before = stamp_of(&fs::metadata(&s.file).unwrap());
        let w: crate::daemon::Line = Arc::new([1]);
        let mut f = OpenOptions::new().read(true).write(true).truncate(true).open(&s.file).unwrap();
        let since = s.now;
        s.send(Ev::Opened { who: w.clone(), stamp: before, path: Some(s.file.clone()), again: false });
        s.now += Duration::from_millis(3);
        let written = was.replace("one\n", "one\nw\n");
        f.write_all(written.as_bytes()).unwrap();
        // Let in now, by the writer's still open file.
        let midway = stamp_of(&f.metadata().unwrap());
        assert_ne!(midway.1.cmp(&before.1), std::cmp::Ordering::Less);
        s.send(Ev::Opened { who: Arc::new([2, 9]), stamp: midway, path: Some(s.file.clone()), again: false });
        // More is written, so that what was noted is no version's.
        f.write_all(b"tail\n").unwrap();
        let written = written + "tail\n";
        // A peer replaces the file before the writer closes its own.
        let peer = s.read(600);
        assert_eq!(peer, written);
        s.save(600, &was.replace("four\n", "four\nq\n"), true);
        s.work(0);
        s.close(f, w, Some(before), since);
        s.work(0);
        s.now += Duration::from_secs(5);
        let (tmp, file) = (s.dir.join("tmp"), s.file.clone());
        let mine = written.replace("five\n", &format!("five\n{own_line}"));
        s.write("tmp", 2, &mine);
        // Its parent is who has a read on record.
        if let Some((_, Ev::Closed { who, .. })) = s.queues[0].back_mut() { *who = Arc::new([2, 9]) }
        s.mv(&tmp, &file);
        s.work(0);
        let got = fs::read_to_string(&s.file).unwrap();
        for line in ["w", "q", "tail", own_line.trim()].iter().filter(|l| !l.is_empty()) {
            assert_eq!(got.lines().filter(|l| l == line).count(), 1, "{own_line:?} {line}: {got:?}");
        }
    }
}

/// A line of seven `=` is a heading in Markdown and reST, and stays behind in every conflict
/// we write. It is also how `diffy` separates the two sides.
#[test]
fn a_line_that_looks_like_a_marker() {
    let text = "Title\n=======\nbody\n";
    let mut s = sim("marker", text, 1, -1);
    let was = s.read(500);
    let peer = s.read(600);
    s.save(600, &peer.replace("=======", "-------"), true);
    s.work(0);
    s.save(500, &was.replace("=======", "~~~~~~~"), true);
    s.work(0);
    let got = fs::read_to_string(&s.file).unwrap();
    // Two answers to one line: ours to show, not to settle.
    let want = "Title\n<<<<<<< saved first\n-------\n||||||| before either\n=======\n=======\n~~~~~~~\n>>>>>>> saved second";
    assert!(got.starts_with(want), "{got:?}");
}

/// Markers go on lines of their own, final newline or not: that is how a reader, and
/// `service/resolve.sh`, find them.
#[test]
fn a_conflict_on_an_unfinished_last_line() {
    let text = "first\nlast";
    let mut s = sim("unfinished", text, 1, -1);
    let was = s.read(500);
    let peer = s.read(600);
    s.save(600, &peer.replace("last", "theirs"), true);
    s.work(0);
    s.save(500, &was.replace("last", "mine"), true);
    s.work(0);
    let got = fs::read_to_string(&s.file).unwrap();
    let want = "first\n<<<<<<< saved first\ntheirs\n||||||| before either\nlast\n=======\nmine\n>>>>>>> saved second";
    assert!(got.starts_with(want), "{got:?}");
}

#[test]
fn writing_in_place() { many("in place", &[How::InPlace]) }
#[test]
fn saving_by_rename() { many("rename", &[How::Rename]) }
#[test]
fn appending() { many("append", &[How::Append]) }
#[test]
fn everything_at_once() { many("mixed", &[How::InPlace, How::Rename, How::Append]) }

#[test]
fn displaced_temp_during_rename() {
    for after_move in [false, true] {
        for name in ["tmp", "other.txt", "list.txt", ".swarm/w", "other.txt (deleted)"] {
            flipped(after_move, name, false);
            flipped(after_move, name, true);
        }
    }
}

fn flipped(after_move: bool, name: &str, unchanged: bool) {
    let mut s = sim("flipped", "one\ntwo\nthree\n", 1, -1);
    let (one, two, three) = (s.read(100), s.read(200), s.read(300));
    s.work(0);
    s.save(100, &("A\n".to_owned() + &one), false);
    s.work(0);
    s.save(200, &(two + "B\n"), true);
    let first = std::mem::take(&mut s.queues);

    // The second rename has reached the disk, but its close and both
    // flips of the destination name are still in flight.
    let old = s.file.clone();
    s.file = s.dir.join("other.txt");
    fs::rename(&old, &s.file).unwrap();
    let edited = three.replace("two", "two\nC");
    s.save(300, if unchanged { &three } else { &edited }, true);
    fs::rename(&s.file, &old).unwrap();
    let next = std::mem::replace(&mut s.queues, first);
    let other = std::mem::replace(&mut s.file, old.clone());
    s.work(0); // merging A+B displaces C at the old name

    let moved = |a: &Path, b: &Path| Ev::Moved { from: Some(a.to_owned()), to: Some(b.to_owned()), dir: false };
    (s.core.now, s.core.at) = (s.now, s.now);
    s.core.handle(moved(&old, &other));
    let [mut closes, mut moves] = next;
    let mut close = closes.pop_front().unwrap().1;
    let rename = moves.pop_front().unwrap().1;
    if let Ev::Closed { path, who, .. } = &mut close {
        *path = s.dir.join(name);
        if unchanged { *who = Arc::new([301, 300]) }
    }
    if after_move {
        s.core.handle(rename);
        s.core.handle(close);
    } else {
        s.core.handle(close);
        s.core.handle(rename);
    }
    s.core.handle(moved(&other, &old));
    assert_eq!(fs::read_to_string(&s.file).unwrap(), if unchanged { "A\none\ntwo\nthree\nB\n" } else { "A\none\ntwo\nC\nthree\nB\n" },
        "{after_move} {name} {unchanged}");
}

#[test]
fn aside_and_restore_cannot_erase_later_history() {
    let mut s = sim("aside", "one\ntwo\nthree\n", 1, -1);
    let (p, q) = (s.file.clone(), s.dir.join("new.txt"));
    let moved = |a: &Path, b: &Path| Ev::Moved { from: Some(a.to_owned()), to: Some(b.to_owned()), dir: false };
    let text = s.read(100);
    s.work(0);
    fs::rename(&p, &q).unwrap();
    s.core.handle(moved(&p, &q));
    // Save to the old name. Before we can set it aside, it has already
    // been replaced, so aside must restore the file it picked up.
    s.save(100, &(text + "A\n"), true);
    fs::remove_file(&p).unwrap();
    fs::write(&p, "unrelated\n").unwrap();
    for (t, e) in std::mem::take(&mut s.queues).into_iter().flatten() {
        (s.core.now, s.core.at) = (t, t);
        s.core.handle(e);
    }
    assert_eq!(fs::read_to_string(&p).unwrap(), "unrelated\n");
    assert_eq!(s.core.swaps.get(&p), Some(&1));
    assert_eq!(s.core.left.get(&p), Some(&1));
}

#[test]
fn another_flip_is_not_an_undo() {
    let mut s = sim("undo-flip", "one\ntwo\n", 1, -1);
    let (p, q, pin) = (s.file.clone(), s.dir.join("other.txt"), s.dir.join("pin"));
    let moved = || Ev::Moved { from: Some(p.clone()), to: Some(q.clone()), dir: false };
    fs::hard_link(&p, &pin).unwrap();
    let text = s.read(1);
    s.save(1, &(text + "peer\n"), true);
    s.work(0);
    fs::rename(&p, &q).unwrap();
    s.core.handle(moved());
    // A delayed notification sees an older inode from this very history.
    fs::rename(&pin, &q).unwrap();
    s.core.handle(moved());
    assert_eq!(fs::read_to_string(&q).unwrap(), "one\ntwo\npeer\n");
}

#[test]
fn rename_cannot_read_a_future_save() {
    let mut s = sim("future", "start\nend\n", 1, -1);
    let _ = (s.read(100), s.read(200));
    s.save(100, "start\nleft\nend\n", false);
    s.work(0);
    let from = s.file.clone();
    s.file = s.dir.join("other.txt");
    fs::rename(&from, &s.file).unwrap();

    // By the time the name event reaches Core, the file holds B+C.
    // If we consume it here, merging B into left+B+C adds B twice.
    s.save(200, "start\nB\nend\n", true);
    s.read(300);
    s.save(300, "start\nB\nC\nend\n", true);
    s.core.handle(Ev::Moved { from: Some(from), to: Some(s.file.clone()), dir: false });
    s.work(0);
    assert_eq!(fs::read_to_string(&s.file).unwrap(), "start\nleft\nB\nC\nend\n");
}

#[test]
fn publication_at_a_name_already_moved() {
    let mut s = sim("published", "one\ntwo\nthree\n", 1, -1);
    let (p, q) = (s.file.clone(), s.dir.join("other.txt"));
    let (a, b, c) = (s.read(1), s.read(2), s.read(3));
    s.save(1, &("A\n".to_owned() + &a), false);
    s.work(0);
    s.save(2, &(b + "B\n"), true);
    let first = std::mem::take(&mut s.queues);

    // The flip and a stale save to p are on disk, but Core still thinks
    // p is current. Publishing A+B replaces that stale save at p.
    fs::rename(&p, &q).unwrap();
    s.save(3, &c.replace("two", "two\nC"), true);
    for (t, e) in first.into_iter().flatten() {
        (s.core.now, s.core.at) = (t, t);
        s.core.handle(e);
    }
    // The exchange's own notifications are behind the move.
    s.core.handle(Ev::Moved { from: Some(p.clone()), to: Some(q.clone()), dir: false });
    s.file = q;
    s.work(0);
    assert_eq!(fs::read_to_string(&s.file).unwrap(), "A\none\ntwo\nC\nthree\nB\n");
    assert!(!p.exists(), "left an extra copy under the old name");
}

#[test]
fn waiting_for_close_across_two_moves() {
    let mut s = sim("twomoves", "one\ntwo\n", 1, -1);
    let (a, b) = (s.read(1), s.read(2));
    s.save(1, &("A\n".to_owned() + &a), false);
    s.work(0);
    let p = std::mem::replace(&mut s.file, s.dir.join("other.txt"));
    s.save(2, &(b + "B\n"), true);
    fs::rename(&s.file, &p).unwrap();
    let (t, first) = s.queues[1].pop_front().unwrap();
    (s.core.at, s.core.now) = (t, t);
    s.core.handle(first);
    s.core.handle(Ev::Moved { from: Some(s.file.clone()), to: Some(p.clone()), dir: false });
    s.file = p;
    s.work(0);
    assert_eq!(fs::read_to_string(&s.file).unwrap(), "A\none\ntwo\nB\n");
}

#[test]
fn non_utf8_paths_do_not_panic() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let dir = Path::new("/dev/shm").join(format!("swarmd-sim-utf8-{}", std::process::id()));
    fs::remove_dir_all(&dir).ok();
    let staging = dir.join(".git/swarmd");
    fs::create_dir_all(&staging).unwrap();
    let sub = dir.join(OsStr::from_bytes(b"bad\xffdir"));
    fs::create_dir_all(&sub).unwrap();
    let file = sub.join(OsStr::from_bytes(b"bad\xff.txt"));
    fs::write(&file, "line1\nline2\nline3\nline4\n").unwrap();
    let ino = unsafe { libc::inotify_init1(libc::IN_CLOEXEC) };
    let tree = open_tree(&dir, &staging).unwrap();
    let mut core = Core::new(dir.clone(), staging.clone(), tree, File::create(staging.join("log")).unwrap(), None, Default::default(), ino, Default::default(), Default::default());
    core.adopt(&dir);
    let s0 = stamp_of(&fs::metadata(&file).unwrap());
    let (p1, p2): (crate::daemon::Line, crate::daemon::Line) = (Arc::new([101]), Arc::new([102]));
    core.handle(Ev::Opened { who: p1.clone(), stamp: s0, path: Some(file.clone()), again: false });
    core.handle(Ev::Opened { who: p2.clone(), stamp: s0, path: Some(file.clone()), again: false });
    fs::write(&file, "line1-A\nline2\nline3\nline4\n").unwrap();
    let f1 = File::open(&file).unwrap();
    let (s1, b1) = slurp(&f1).unwrap();
    core.handle(Ev::Closed { path: file.clone(), tid: 101, who: p1, since: core.now, opened: Some(s0), stamp: s1, body: b1, pin: f1, mode: CloseMode::Normal, reclosed: false, open: 0 });
    fs::write(&file, "line1\nline2\nline3\nline4-B\n").unwrap();
    let f2 = File::open(&file).unwrap();
    let (s2, b2) = slurp(&f2).unwrap();
    core.handle(Ev::Closed { path: file.clone(), tid: 102, who: p2, since: core.now, opened: Some(s0), stamp: s2, body: b2, pin: f2, mode: CloseMode::Normal, reclosed: false, open: 0 });
    let got = fs::read_to_string(&file).unwrap();
    fs::remove_dir_all(&dir).ok();
    unsafe { libc::close(ino) };
    assert_eq!(got, "line1-A\nline2\nline3\nline4-B\n");
}

#[test]
fn moved_out_dir_and_rescan_cleanup() {
    let dir = Path::new("/dev/shm").join(format!("swarmd-sim-mvout-{}", std::process::id()));
    fs::remove_dir_all(&dir).ok();
    let staging = dir.join(".git/swarmd");
    fs::create_dir_all(&staging).unwrap();
    let sub = dir.join("sub");
    fs::create_dir_all(&sub).unwrap();
    let file = sub.join("a.txt");
    fs::write(&file, "hello\n").unwrap();
    let ino = unsafe { libc::inotify_init1(libc::IN_CLOEXEC) };
    let watches = Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
    let tree = open_tree(&dir, &staging).unwrap();
    let mut core = Core::new(dir.clone(), staging.clone(), tree, File::create(staging.join("log")).unwrap(), None, Default::default(), ino, watches.clone(), Default::default());
    core.adopt(&dir);
    assert_eq!(watches.lock().unwrap().len(), 2);
    core.swaps.insert(file.clone(), 1);
    core.left.insert(file.clone(), 1);
    core.handle(Ev::Moved { from: Some(sub.clone()), to: None, dir: true });
    assert_eq!(watches.lock().unwrap().len(), 1);
    core.handle(Ev::Rescan);
    assert!(core.swaps.is_empty() && core.left.is_empty());
    fs::remove_dir_all(&dir).ok();
    unsafe { libc::close(ino) };
}

#[test]
fn planted_symlinks_and_files_in_staging_never_followed_or_overwritten() {
    use std::os::unix::fs::symlink;
    let dir = Path::new("/dev/shm").join(format!("swarmd-sim-plant-{}", std::process::id()));
    let outside = Path::new("/dev/shm").join(format!("swarmd-sim-out-{}", std::process::id()));
    fs::remove_dir_all(&dir).ok();
    fs::remove_dir_all(&outside).ok();
    fs::create_dir_all(dir.join(".git")).unwrap();
    fs::create_dir_all(&outside).unwrap();
    let victim = outside.join("victim.txt");
    fs::write(&victim, "UNTOUCHED\n").unwrap();

    // 1. State folder (or its `new` subfolder) replaced by a symlink is rejected.
    let staging = dir.join(".git/swarmd");
    symlink(&outside, &staging).unwrap();
    assert!(open_tree(&dir, &staging).is_err());
    fs::remove_file(&staging).unwrap();
    fs::create_dir_all(&staging).unwrap();
    symlink(&outside, staging.join("new")).unwrap();
    assert!(open_tree(&dir, &staging).is_err());
    fs::remove_file(staging.join("new")).unwrap();

    // 2. Planted symlink for log/trace inside real state folder is rejected (O_NOFOLLOW).
    let tree = open_tree(&dir, &staging).unwrap();
    let sfd = tree.staging_fd.as_raw_fd();
    symlink(&victim, staging.join("log")).unwrap();
    assert!(openat_file(sfd, "log", libc::O_WRONLY | libc::O_CREAT | libc::O_APPEND, 0o644).is_err());
    assert_eq!(fs::read_to_string(&victim).unwrap(), "UNTOUCHED\n");
    fs::remove_file(staging.join("log")).unwrap();

    // 3. Planted symlink at next conflict-<seq> and regular file at next w<seq> are neither followed nor overwritten.
    let log = openat_file(sfd, "log", libc::O_WRONLY | libc::O_CREAT | libc::O_APPEND, 0o644).unwrap();
    let file = dir.join("a.txt");
    fs::write(&file, "same\n").unwrap();
    let base_seq = std::process::id() as u64 * 1_000_000;
    symlink(&victim, staging.join(format!("conflict-{}", base_seq + 1))).unwrap();
    let planted = staging.join(format!("w{}", base_seq + 2));
    fs::write(&planted, "KEEP-ME\n").unwrap();
    let mut core = Core::new(dir.clone(), staging.clone(), tree, log, None, Default::default(), -1, Default::default(), Default::default());
    core.found(&file);
    let s0 = stamp_of(&fs::metadata(&file).unwrap());
    let (p1, p2): (crate::daemon::Line, crate::daemon::Line) = (Arc::new([101]), Arc::new([102]));
    core.handle(Ev::Opened { who: p1.clone(), stamp: s0, path: Some(file.clone()), again: false });
    core.handle(Ev::Opened { who: p2.clone(), stamp: s0, path: Some(file.clone()), again: false });
    fs::write(&file, "edit-one\n").unwrap();
    let f1 = File::open(&file).unwrap();
    let (s1, b1) = slurp(&f1).unwrap();
    core.handle(Ev::Closed { path: file.clone(), tid: 101, who: p1, since: core.now, opened: Some(s0), stamp: s1, body: b1, pin: f1, mode: CloseMode::Normal, reclosed: false, open: 0 });
    fs::write(&file, "edit-two\n").unwrap();
    let f2 = File::open(&file).unwrap();
    let (s2, b2) = slurp(&f2).unwrap();
    core.handle(Ev::Closed { path: file.clone(), tid: 102, who: p2, since: core.now, opened: Some(s0), stamp: s2, body: b2, pin: f2, mode: CloseMode::Normal, reclosed: false, open: 0 });
    assert_eq!(fs::read_to_string(&victim).unwrap(), "UNTOUCHED\n");
    assert_eq!(fs::read_to_string(&planted).unwrap(), "KEEP-ME\n");
    fs::remove_dir_all(&dir).ok();
    fs::remove_dir_all(&outside).ok();
}

/// A tool reads, waits while a peer saves, then saves what it read, unchanged. Two groups told us
/// of the open it saved with. It never read the peer's version, so this is no undo.
#[test]
fn an_open_told_twice_is_not_an_undo() {
    let mut s = sim("twice", FIVE, 1, -1);
    let v0 = s.read(100);
    let v1 = s.read(200);
    s.save(200, &v1.replace("four\n", "four\nPEER\n"), false);
    s.work(0);
    let stamp = stamp_of(&fs::metadata(&s.file).unwrap());
    for again in [false, true] { s.send(Ev::Opened { who: Arc::new([100]), stamp, path: Some(s.file.clone()), again }) }
    let since = s.now;
    let mut f = OpenOptions::new().read(true).write(true).truncate(true).open(&s.file).unwrap();
    f.write_all(v0.as_bytes()).unwrap();
    s.close(f, Arc::new([100]), Some(stamp), since);
    s.work(0);
    assert_eq!(fs::read_to_string(&s.file).unwrap(), "one\ntwo\nthree\nfour\nPEER\nfive\n");
}


#[test]
fn repeated_move_renews_the_old_name() {
    let mut s = sim("repeated", "one\ntwo\nthree\n", 1, -1);
    let (p, q) = (s.file.clone(), s.dir.join("other.txt"));
    let moved = || Ev::Moved { from: Some(p.clone()), to: Some(q.clone()), dir: false };
    let text = s.read(1);
    s.work(0);
    fs::rename(&p, &q).unwrap();
    s.core.handle(moved());

    // Another move arrives from the same old name, without a
    // separate history there. A stale save follows the second move.
    s.now += Duration::from_millis(1800);
    (s.core.now, s.core.at) = (s.now, s.now);
    fs::write(&p, &text).unwrap();
    fs::rename(&p, &q).unwrap();
    s.core.handle(moved());
    s.now += Duration::from_millis(300);
    s.save(1, &(text + "B\n"), true);
    s.file = q;
    s.work(0);
    assert_eq!(fs::read_to_string(&s.file).unwrap(), "one\ntwo\nthree\nB\n");
    assert!(!p.exists());
}

#[test]
fn pins_stay_under_their_cap() {
    let (mut pins, t, f) = (crate::daemon::Pins::default(), Instant::now(), File::open("/dev/null").unwrap());
    let gone: usize = (0..100u64).map(|i| pins.push(format!("f{i}").into(), t + Duration::from_millis(i), f.try_clone().unwrap(), i, 40).len()).sum();
    assert!((60..=80).contains(&gone), "{gone}");
}

/// Two agents save by a new file and a rename, both from the same text. We hold on to new files so
/// that a rename can't take one away unseen, but with thousands at once the oldest had to go. By the
/// time we hear of the first rename, the second file is in its place.
#[test]
fn a_replaced_save_we_no_longer_hold() {
    for seed in 0..20 {
        let mut s = sim("unheld", FIVE, seed, -1);
        let (a, b) = (s.read(100), s.read(200));
        s.write("a.tmp", 100, &a.replace("one\n", "one\nA\n"));
        let other = File::open("/dev/null").unwrap();
        assert_eq!(s.held.lock().unwrap().push("other".into(), s.now, other, 1, 1).len(), 1);
        s.rename("a.tmp");
        s.write("b.tmp", 200, &b.replace("four\n", "four\nB\n"));
        s.rename("b.tmp");
        s.work(0);
        assert_eq!(fs::read_to_string(&s.file).unwrap(), "one\nA\ntwo\nthree\nfour\nB\nfive\n", "seed {seed}");
    }
}

/// More saves wait for their rename than we may keep open, so the first is no longer among them.
/// Its close was heard, and must not be waited for once more.
#[test]
fn more_saves_under_way_than_we_can_hold() {
    let mut s = sim("many", FIVE, 1, -1);
    s.core.fd_cap = 1;
    let (a, b) = (s.read(100), s.read(200));
    s.write("a.tmp", 100, &a.replace("one\n", "one\nA\n"));
    s.write("b.tmp", 200, &b.replace("four\n", "four\nB\n"));
    s.work(0);
    s.rename("a.tmp");
    s.rename("b.tmp");
    s.work(0);
    assert_eq!(fs::read_to_string(&s.file).unwrap(), "one\nA\ntwo\nthree\nfour\nB\nfive\n");
}

/// Somebody was in the file while a peer's save came out. It may have read that, or the text
/// before. Saving the text before is no wish to undo the peer. After a real read it is (when the
/// process has saved something of its own since that old version).
#[test]
fn having_been_there_is_not_having_read() {
    for (again, want) in [
        (true, "one\ntwo\nPEER\nthree\nfour\nfive\n"),
        (false, FIVE),
    ] {
        let mut s = sim("there", FIVE, 1, -1);
        let was = s.read(100);
        s.save(100, &was.replace("four\n", "four\nMINE\n"), false);
        s.work(0);
        let cur = s.read(200);
        s.save(200, &cur.replace("two\n", "two\nPEER\n"), false);
        s.work(0);
        let stamp = stamp_of(&fs::metadata(&s.file).unwrap());
        s.send(Ev::Opened { who: Arc::new([100]), stamp, path: None, again });
        s.now += Duration::from_millis(100);
        s.save(100, &was, true);
        s.work(0);
        assert_eq!(fs::read_to_string(&s.file).unwrap(), want, "again {again}");
    }
}

#[test]
fn deleting_a_new_file_at_an_old_name_does_not_change_the_renamed_file() {
    let mut s = sim("reuse", "keep\n", 1, -1);
    let old = s.file.clone();
    s.file = s.dir.join("moved.txt");
    fs::rename(&old, &s.file).unwrap();
    s.core.handle(Ev::Moved { from: Some(old.clone()), to: Some(s.file.clone()), dir: false });
    let mut f = File::options().create_new(true).read(true).write(true).open(&old).unwrap();
    f.write_all(b"unrelated\n").unwrap();
    fs::remove_file(&old).unwrap();
    s.core.handle(Ev::Gone(old));
    s.close(f, Arc::new([100]), None, s.now);
    s.work(0);
    assert_eq!(fs::read_to_string(&s.file).unwrap(), "keep\n");
}

/// Three agents in one process. One read, asked to write, and waited so long that its read is old
/// by the time it is let in. The others read and saved meanwhile. What counts is what was read
/// lately when it asked.
#[test]
fn a_save_that_waited_at_the_gate() {
    let mut s = sim("waited", FIVE, 1, -1);
    let (v0, v1) = (s.read(100), s.read(100));
    s.now += Duration::from_millis(5);
    let asked = s.now;
    s.save(100, &v1.replace("four\n", "four\nPEER\n"), false);
    s.work(0);
    s.now += Duration::from_millis(1);
    let v2 = s.read(100);
    s.save(100, &v2.replace("two\n", "two\nTHIRD\n"), false);
    s.work(0);
    s.now += Duration::from_secs(4);
    let stamp = stamp_of(&fs::metadata(&s.file).unwrap());
    s.send(Ev::Opened { who: Arc::new([100]), stamp, path: Some(s.file.clone()), again: false });
    let mut f = OpenOptions::new().read(true).write(true).truncate(true).open(&s.file).unwrap();
    f.write_all(v0.replace("one\n", "one\nMINE\n").as_bytes()).unwrap();
    s.close(f, Arc::new([100]), Some(stamp), asked);
    s.work(0);
    assert_eq!(fs::read_to_string(&s.file).unwrap(), "one\nMINE\ntwo\nTHIRD\nthree\nfour\nPEER\nfive\n");
}

/// A name that goes back and forth faster than the news of it. Saves pile up in memory, as there
/// is no file by that name to put them in, and then the file turns up with what it held long ago.
/// We know that content. It is not somebody going back to it.
#[test]
fn an_old_file_that_comes_back_to_a_split_history() {
    let mut s = sim("rejoin", FIVE, 1, -1);
    let (f, g, away) = (s.file.clone(), s.dir.join("other.txt"), s.dir.join("away.txt"));
    let v0 = s.read(100);
    s.read(200);
    s.work(0);
    for (from, to) in [(&f, &g), (&g, &f)] {
        fs::rename(from, to).unwrap();
        s.core.handle(Ev::Moved { from: Some(from.clone()), to: Some(to.clone()), dir: false });
    }
    // The other name still has a history of its own, from an earlier flip.
    fs::copy(&f, &g).unwrap();
    s.core.found(&g);
    fs::remove_file(&g).unwrap();
    fs::rename(&f, &away).unwrap();
    s.save(100, &v0.replace("two\n", "two\nA\n"), true);
    s.save(200, &v0.replace("four\n", "four\nB\n"), true);
    fs::remove_file(&f).unwrap();
    fs::rename(&away, &g).unwrap();
    s.work(0);
    let both = "one\ntwo\nA\nthree\nfour\nB\nfive\n";
    assert_eq!(&*s.core.current(&f), both);
    s.core.handle(Ev::Moved { from: Some(f), to: Some(g.clone()), dir: false });
    assert_eq!(fs::read_to_string(&g).unwrap(), both);
}

#[test]
fn temp_rename_onto_gone_keeps_history() {
    let mut s = sim("del-temp", FIVE, 1, -1);
    let file = s.file.clone();
    let was = s.read(500);
    let peer = s.read(600);
    s.save(600, &peer.replace("four\n", "four\nPEER\n"), true);
    s.work(0);
    s.remove(&file);
    s.work(0);
    s.write("tmp", 500, &was.replace("one\n", "one\nMINE\n"));
    s.work(0);
    s.rename("tmp");
    s.work(0);
    assert_eq!(fs::read_to_string(&file).unwrap(), "one\nMINE\ntwo\nthree\nfour\nPEER\nfive\n");
}

#[test]
fn fresh_rename_over_existing_file_keeps_edit() {
    let mut s = sim("over-fresh", FIVE, 1, -1);
    let (a, b) = (s.file.clone(), s.dir.join("other.txt"));
    fs::write(&b, "other 0\nother 1\nother 2\n").unwrap();
    s.core.found(&b);
    let was = s.read(100);
    s.work(0);
    s.save(100, &was.replace("one\n", "one\nMINE\n"), false);
    s.mv(&a, &b);
    while !s.queues[1].is_empty() { s.deliver(1); }
    s.work(0);
    assert_eq!(fs::read_to_string(&b).unwrap(), "one\nMINE\ntwo\nthree\nfour\nfive\n");
    assert_eq!(&*s.core.current(&b), "one\nMINE\ntwo\nthree\nfour\nfive\n");
    assert!(!a.exists());
}

#[test]
fn loose_not_swept_before_held() {
    let mut s = sim("loose-sweep", FIVE, 1, -1);
    let v0 = s.read(100);
    s.work(0);
    s.write("tmp100", 100, &v0.replace("one\n", "one\nMINE\n"));
    s.work(0);
    s.now += Duration::from_secs(1);
    let vb = s.read(200);
    s.work(0);
    s.save(200, &vb.replace("four\n", "four\nPEER\n"), false);
    s.work(0);
    // Sweep at 29.5s: held still keeps tmp100 until 30s, so loose must not drop it at 29s.
    s.now += Duration::from_millis(28_500);
    s.core.now = s.now;
    s.core.sweep();
    s.now += Duration::from_millis(100);
    s.rename("tmp100");
    s.work(0);
    assert_eq!(fs::read_to_string(&s.file).unwrap(), "one\nMINE\ntwo\nthree\nfour\nPEER\nfive\n");
}

#[test]
fn stale_move_to_missing_dst_keeps_history_at_live_src() {
    let mut s = sim("stale-move", FIVE, 1, -1);
    let (a, b) = (s.file.clone(), s.dir.join("other.txt"));
    let (v0, v1, v2) = (s.read(100), s.read(200), s.read(300));
    s.work(0);
    s.save(100, &v0.replace("one\n", "one\nONE\n"), true);
    s.save(200, &v1.replace("five\n", "five\nFIVE\n"), true);
    let saved = std::mem::take(&mut s.queues);
    s.save(300, &v2.replace("three\n", "three\nTHREE\n"), true);
    let late = std::mem::replace(&mut s.queues, saved);
    s.work(0);
    s.send(Ev::Moved { from: Some(a.clone()), to: Some(b.clone()), dir: false });
    s.work(0);
    s.queues = late;
    while !s.queues[1].is_empty() { s.deliver(1); }
    s.work(0);
    assert_eq!(fs::read_to_string(&a).unwrap(), "one\nONE\ntwo\nthree\nTHREE\nfour\nfive\nFIVE\n");
    assert!(!b.exists());
}

#[test]
fn inplace_write_renamed_to_backup_midwrite() {
    let mut s = sim("bak-inplace", FIVE, 1, -1);
    let (file, bak) = (s.file.clone(), s.dir.join("list.txt~"));
    let (a, b) = (s.read(100), s.read(200));
    s.work(0);
    let st = crate::stamp(&file).unwrap();
    s.send(Ev::Opened { who: Arc::new([100]), stamp: st, path: Some(file.clone()), again: false });
    let mut f = OpenOptions::new().read(true).write(true).truncate(true).open(&file).unwrap();
    let since = s.now;
    s.work(0);
    s.mv(&file, &bak);
    s.write("list.txt", 200, &b.replace("four\n", "four\nPEER\n"));
    f.write_all(a.replace("one\n", "one\nMINE\n").as_bytes()).unwrap();
    s.close(f, Arc::new([100]), Some(st), since);
    while !s.queues[0].is_empty() { s.deliver(0); }
    s.work(0);
    assert_eq!(fs::read_to_string(&file).unwrap(), "one\nMINE\ntwo\nthree\nfour\nPEER\nfive\n");
}

#[test]
fn rename_while_writing_skips_midwrite_slurp() {
    let mut s = sim("midwrite", FIVE, 1, -1);
    let (a, b) = (s.file.clone(), s.dir.join("other.txt"));
    let was = s.read(100);
    s.work(0);
    let st = stamp_of(&fs::metadata(&a).unwrap());
    s.send(Ev::Opened { who: Arc::new([100]), stamp: st, path: Some(a.clone()), again: false });
    let mut f = OpenOptions::new().read(true).write(true).truncate(true).open(&a).unwrap();
    let since = s.now;
    s.work(0);
    s.mv(&a, &b);
    s.work(0);
    f.write_all(was.replace("one\n", "one\nMINE\n").as_bytes()).unwrap();
    s.close(f, Arc::new([100]), Some(st), since);
    s.file = b.clone();
    s.work(0);
    assert_eq!(fs::read_to_string(&b).unwrap(), "one\nMINE\ntwo\nthree\nfour\nfive\n");
}

#[test]
fn rename_over_existing_file_follows_and_reconciles() {
    let mut s = sim("over-follow", FIVE, 1, -1);
    let (a, b) = (s.file.clone(), s.dir.join("other.txt"));
    fs::write(&b, "other 0\nother 1\nother 2\n").unwrap();
    s.core.found(&b);
    s.now += Duration::from_secs(3);
    s.core.now = s.now;
    let was = s.read(100);
    s.write("tmp", 100, &was.replace("one\n", "one\nMINE\n"));
    s.work(0);
    s.mv(&a, &b);
    s.rename("tmp");
    s.work(0);
    assert_eq!(fs::read_to_string(&b).unwrap(), "one\nMINE\ntwo\nthree\nfour\nfive\n");
    assert!(!a.exists());
}

#[test]
fn reads_survive_sweep_while_version_in_history() {
    let mut s = sim("reads-sweep", FIVE, 1, -1);
    let v0 = s.read(100);
    s.work(0);
    s.now += Duration::from_secs(595);
    let vb = s.read(200);
    s.work(0);
    s.save(200, &vb.replace("four\n", "four\nPEER\n"), true);
    s.work(0);
    s.now += Duration::from_secs(6);
    s.core.now = s.now;
    s.core.sweep();
    s.now += Duration::from_secs(1);
    s.save(100, &v0.replace("one\n", "one\nMINE\n"), true);
    s.work(0);
    assert_eq!(fs::read_to_string(&s.file).unwrap(), "one\nMINE\ntwo\nthree\nfour\nPEER\nfive\n");
}

#[test]
fn rename_does_not_steal_new_held_file_unlinked_at_source() {
    let mut s = sim("steal-rt", FIVE, 1, -1);
    let (a, b) = (s.file.clone(), s.dir.join("other.txt"));
    let was = s.read(100);
    s.work(0);
    s.mv(&a, &b);
    s.write("list.txt", 100, &was.replace("one\n", "one\nMINE\n"));
    s.mv(&b, &a);
    while !s.queues[0].is_empty() { s.deliver(0); }
    s.work(0);
    assert_eq!(fs::read_to_string(&a).unwrap(), "one\nMINE\ntwo\nthree\nfour\nfive\n");
    assert!(!b.exists());
}


/// Node and Tokio do file work on a pool of threads, so one of several agents in a process may
/// read on one thread and save on another, which last read the file for somebody else.
/// Going by the thread would take the wrong version here, so all go by the process.
/// (After `recent` this is lost: a save that lacks a line its own process wrote and looked at
/// since is what one agent changing its mind looks like too. Read again before you save.)
#[test]
fn a_pool_of_threads_mixes_the_agents_of_a_process() {
    let who: crate::daemon::Line = Arc::new([100]);
    for wait in [1, 1000] {
        let mut s = sim("pool", FIVE, 1, -1);
        let was = fs::read_to_string(&s.file).unwrap();
        let read = |s: &mut Sim| { let stamp = crate::stamp(&s.file).unwrap(); s.send(Ev::Opened { who: who.clone(), stamp, path: Some(s.file.clone()), again: false }); s.work(0); };
        let save = |s: &mut Sim, tid, text: &str| {
            s.now += Duration::from_millis(5);
            let tmp = s.dir.join(format!("tmp{tid}"));
            let mut f = File::options().read(true).write(true).create_new(true).open(&tmp).unwrap();
            let ino = f.metadata().unwrap().ino();
            drop(s.held.lock().unwrap().push(tmp.clone(), s.now, f.try_clone().unwrap(), ino, usize::MAX));
            f.write_all(text.as_bytes()).unwrap();
            let (stamp, body) = slurp(&f).unwrap();
            s.send(Ev::Closed { path: tmp.clone(), tid, who: who.clone(), since: s.now, opened: None, stamp, body, pin: f, mode: CloseMode::Normal, reclosed: false, open: 0 });
            fs::rename(&tmp, &s.file).unwrap();
            s.send(Ev::Moved { from: Some(tmp), to: Some(s.file.clone()), dir: false });
            s.work(0);
        };
        read(&mut s); // agent A
        read(&mut s); // agent B
        save(&mut s, 103, &was.replace("four\n", "four\nB\n"));
        s.now += Duration::from_millis(wait);
        read(&mut s); // agent B looks at its work
        save(&mut s, 102, &was.replace("one\n", "one\nA\n")); // agent A
        assert_eq!(fs::read_to_string(&s.file).unwrap(), "one\nA\ntwo\nthree\nfour\nB\nfive\n", "after {wait} ms");
    }
}

/// `infer` has two shortcuts, each checked against the long way wherever a test takes it.
/// This says that tests do take them.
#[test]
fn the_shortcuts_are_taken() {
    use std::sync::atomic::Ordering::Relaxed;
    let taken = || crate::daemon::TAKEN.each_ref().map(|x| x.load(Relaxed));
    let mut s = sim("short", FIVE, 1, -1);
    let was = taken();
    // One process reads and saves every five seconds: only its last reads matter.
    for round in 0..4 {
        s.now += Duration::from_secs(5);
        let text = s.read(500);
        s.work(0);
        s.save(500, &text.replace("five\n", &format!("five\n{round}\n")), false);
        s.work(0);
    }
    // It has two versions in mind, and changes a line of the newer that is in both.
    s.now += Duration::from_secs(5);
    s.read(500);
    s.work(0);
    let peer = s.read(600);
    s.save(600, &peer.replace("four\n", "four\nP\n"), false);
    s.work(0);
    s.now += Duration::from_millis(5);
    let text = s.read(500);
    s.work(0);
    s.save(500, &text.replace("one\n", "ONE\n"), false);
    s.work(0);
    assert_eq!(fs::read_to_string(&s.file).unwrap(), "ONE\ntwo\nthree\nfour\nP\nfive\n3\n2\n1\n0\n");
    // A tool started for one save: it has read the newest version, and it is younger than
    // every read of the others.
    s.now += Duration::from_secs(5);
    let text = s.read(700);
    s.work(0);
    s.save(700, &text.replace("two\n", "TWO\n"), false);
    s.work(0);
    assert_eq!(fs::read_to_string(&s.file).unwrap(), "ONE\nTWO\nthree\nfour\nP\nfive\n3\n2\n1\n0\n");
    let now = taken();
    assert!(now[0] > was[0] && now[1] > was[1] && now[5] > was[5], "stopped early {} times, took the newest {} times, stopped at a young reader {} times", now[0] - was[0], now[1] - was[1], now[5] - was[5]);
}

/// An agent that keeps changing its own line, as one does with a counter or a status.
#[test]
fn replacing_your_own_line_again() {
    for how in 0..8 {
        let mut s = sim("own", FIVE, 1, -1);
        let mut last = String::new();
        for round in 0..3 {
            s.now += Duration::from_secs(5);
            let was = s.read(500);
            s.work(0);
            let next = format!("two\nMINE {round}\n");
            let new = if round == 0 { was.replace("two\n", &next) } else { was.replace(&last, &next) };
            s.save(500, &new, how >> round & 1 == 1);
            s.work(0);
            last = next;
        }
        assert_eq!(fs::read_to_string(&s.file).unwrap(), "one\ntwo\nMINE 2\nthree\nfour\nfive\n", "{how:03b}");
    }
}

/// Two agents in one process, and a disk that stood still between reading and saving. The second
/// saves what it read before the first saved. That the process saved since must not count as its own.
#[test]
fn a_neighbour_in_the_same_process_saved_during_a_jam() {
    let mut s = sim("jampeer", FIVE, 1, -1);
    let was = s.read(500);
    s.save_as(1, 500, &was.replace("two\n", "two\nA\n"));
    s.work(0);
    s.read(500);
    s.now += Duration::from_secs(4);
    s.send(Ev::Jam);
    s.save_as(2, 500, &was.replace("two\n", "two\nB\n"));
    s.work(0);
    let body = fs::read_to_string(&s.file).unwrap();
    assert!(body.contains("A\n") && body.contains("B\n"), "{body}");
}

/// The machine was stuck for a while, so older reads count too. But not those from before this
/// agent's own last save: its old line would stay next to the new one.
#[test]
fn replacing_your_own_line_after_a_jam() {
    let mut s = sim("ownjam", FIVE, 1, -1);
    for n in 1..4 {
        let kept: String = s.read(500).split_inclusive('\n').filter(|l| !l.starts_with("mine")).collect();
        s.now += Duration::from_millis(5);
        s.save(500, &kept.replace("three\n", &format!("three\nmine {n}\n")), n % 2 == 0);
        s.work(0);
        s.now += Duration::from_secs(8);
        s.send(Ev::Jam);
        s.work(0);
    }
    assert_eq!(fs::read_to_string(&s.file).unwrap(), "one\ntwo\nthree\nmine 3\nfour\nfive\n");
}

/// An agent makes a file, a peer edits it, somebody renames it, all within seconds. A third agent
/// read it at the very start, and saves under the new name.
#[test]
fn a_young_file_keeps_its_past_when_renamed() {
    for (by_rename, merged) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut s = sim("young", FIVE, 1, -1);
        s.write("made.txt", 300, FIVE);
        s.file = s.dir.join("made.txt");
        s.work(0);
        let (was, peer, other) = (s.read(100), s.read(200), s.read(400));
        s.save(200, &peer.replace("four\n", "four\nPEER\n"), by_rename);
        s.work(0);
        if merged { s.save(400, &(other + "six\n"), by_rename) }
        s.work(0);
        let to = s.dir.join("other.txt");
        s.mv(&s.file.clone(), &to);
        s.file = to;
        s.work(0);
        s.save(100, &was.replace("one\n", "one\nMINE\n"), true);
        s.work(0);
        assert_eq!(fs::read_to_string(&s.file).unwrap(), FIVE.replace("one\n", "one\nMINE\n").replace("four\n", "four\nPEER\n") + if merged { "six\n" } else { "" }, "by rename {by_rename}, merged {merged}");
    }
}

/// A newly created file that was read or edited and then renamed still follows saves to its old name.
#[test]
fn a_young_file_renamed_still_catches_saves_to_its_old_name() {
    let mut s = sim("young-moved", FIVE, 1, -1);
    s.write("made.txt", 300, FIVE);
    s.file = s.dir.join("made.txt");
    s.work(0);
    let (was, peer) = (s.read(100), s.read(200));
    s.save(200, &peer.replace("four\n", "four\nPEER\n"), false);
    s.work(0);
    let to = s.dir.join("other.txt");
    s.mv(&s.file.clone(), &to);
    s.work(0);
    s.save(100, &was.replace("one\n", "one\nMINE\n"), true);
    s.work(0);
    assert_eq!(fs::read_to_string(&to).unwrap(), "one\nMINE\ntwo\nthree\nfour\nPEER\nfive\n");
}

/// Moves `list.txt` to `to` after 100 read it, waits, and saves `text` under the old name.
/// What is in the two files then?
fn saved_late(to: &str, wait: u64, saver: i32, text: &str) -> (Option<String>, String) {
    let mut s = sim("late-moved", FIVE, 1, -1);
    let (was, to) = (s.file.clone(), s.dir.join(to));
    s.read(100);
    let peer = s.read(200);
    s.work(0);
    fs::create_dir_all(to.parent().unwrap()).unwrap();
    s.mv(&was, &to);
    s.work(0);
    s.file = to.clone();
    s.save(200, &peer.replace("five\n", "five\nPEER\n"), true);
    s.now += Duration::from_secs(wait);
    s.work(0);
    s.write("list.txt", saver, text);
    s.work(0);
    (fs::read_to_string(&was).ok(), fs::read_to_string(&to).unwrap())
}

#[test]
fn a_late_edit_goes_into_the_moved_file() {
    let mine = FIVE.replace("one\n", "one\nMINE\n");
    for wait in [0, 5, 300] {
        assert_eq!(saved_late("other.txt", wait, 100, &mine), (None, "one\nMINE\ntwo\nthree\nfour\nfive\nPEER\n".into()), "{wait}");
    }
}

/// `mv f t; sed ... t > f; rm t`. Whoever read `f` before that still has edits of the same file.
#[test]
fn a_file_rewritten_by_way_of_another_name_keeps_its_past() {
    for (to, removed) in [("t", true), ("t", false), ("list.old.txt", false)] {
        for wait in [0, 30] {
            let mut s = sim("by-way-of", FIVE, 1, -1);
            let (f, t) = (s.file.clone(), s.dir.join(to));
            let text = s.read(100);
            s.work(0);
            s.mv(&f, &t);
            s.work(0);
            s.file = t.clone();
            let moved = s.read(200);
            s.file = f.clone();
            s.write("list.txt", 200, &moved.replace("five\n", "five\nSED\n"));
            if removed { s.remove(&t) }
            s.now += Duration::from_secs(wait);
            s.work(0);
            s.save(100, &text.replace("one\n", "one\nMINE\n"), true);
            s.work(0);
            assert_eq!(fs::read_to_string(&f).unwrap(), "one\nMINE\ntwo\nthree\nfour\nfive\nSED\n", "{to} {wait}");
            assert_eq!(fs::read_to_string(&t).ok(), (!removed).then(|| FIVE.into()), "{to} {wait}");
        }
    }
}

/// The old name got a short file that points to the new one. An edit of the old text is not a new
/// version of that.
#[test]
fn a_late_edit_goes_past_the_file_that_took_the_name() {
    for by_rename in [true, false] {
        let mut s = sim("late-shim", FIVE, 1, -1);
        let (was, to) = (s.file.clone(), s.dir.join("other.txt"));
        let text = s.read(100);
        s.work(0);
        s.mv(&was, &to);
        s.work(0);
        s.write("list.txt", 200, "see other.txt\n");
        s.now += Duration::from_secs(30);
        s.work(0);
        s.save(100, &text.replace("one\n", "one\nMINE\n"), by_rename);
        s.work(0);
        assert_eq!(fs::read_to_string(&to).unwrap(), "one\nMINE\ntwo\nthree\nfour\nfive\n");
        assert_eq!(fs::read_to_string(&was).unwrap(), "see other.txt\n");
        // Who has read the new file means that one.
        s.read(100);
        s.save(100, "see other.txt, line 5\n", by_rename);
        s.work(0);
        assert_eq!(fs::read_to_string(&was).unwrap(), "see other.txt, line 5\n");
    }
}

#[test]
fn anything_else_under_the_old_name_is_its_own_file() {
    let (mine, moved) = (FIVE.replace("one\n", "one\nMINE\n"), FIVE.replace("five\n", "five\nPEER\n"));
    for wait in [0, 5] {
        for (to, saver, text) in [
            ("other.txt", 300, &*mine),               // never read it
            ("other.txt", 100, "see other.txt\n"),    // another text
            ("other.txt", 100, FIVE),                 // put back as it was
            ("list.old.txt", 100, &mine),             // kept as a backup
            ("old/list.txt", 100, &mine),
        ] {
            assert_eq!(saved_late(to, wait, saver, text), (Some(text.into()), moved.clone()), "{to} {wait} {saver} {text}");
        }
    }
}

/// Unlinking a temp file and immediately reusing its name before Ev::Gone runs must not
/// leave the dead pin wedged ahead of the new temp file.
#[test]
fn unlinked_temp_pin_does_not_block_reused_temp_name() {
    let mut s = sim("del-pin", FIVE, 1, -1);
    let (a, b) = (s.read(100), s.read(200));
    s.work(0);
    let tmp = s.dir.join("a.tmp");
    {
        let f1 = File::options().read(true).write(true).create_new(true).open(&tmp).unwrap();
        let ino1 = f1.metadata().unwrap().ino();
        drop(s.held.lock().unwrap().push(tmp.clone(), s.now, f1, ino1, usize::MAX));
    }
    fs::remove_file(&tmp).unwrap();
    s.send(Ev::Gone(tmp.clone()));
    s.write("a.tmp", 100, &a.replace("one\n", "one\nA\n"));
    s.deliver(1); // Ev::Gone while the new a.tmp already exists
    s.rename("a.tmp");
    s.write("b.tmp", 200, &b.replace("four\n", "four\nB\n"));
    s.rename("b.tmp");
    s.deliver(1); // Moved("a.tmp" -> "list.txt") before Closed(a.tmp)
    s.work(0);
    assert_eq!(fs::read_to_string(&s.file).unwrap(), "one\nA\ntwo\nthree\nfour\nB\nfive\n");
}

/// Flushing a pending temp save from `loose` during a later Ev::Opened must measure
/// read recency from when the save began, not from when the later open arrived.
#[test]
fn opened_flushing_loose_save_uses_save_start_time() {
    let mut s = sim("opened-began", FIVE, 1, -1);
    let was = s.read(500);
    s.work(0);
    s.now += Duration::from_millis(200);
    s.save(600, &was.replace("four\n", "four\nPEER\n"), true);
    s.work(0);
    s.now += Duration::from_millis(300);
    let _ = s.read(500);
    s.work(0);
    s.now += Duration::from_millis(500);
    s.write("a.tmp", 500, &was.replace("one\n", "one\nMINE\n"));
    s.deliver(0); // Ev::Closed -> loose
    s.rename("a.tmp"); // Ev::Moved lags on N
    s.now += Duration::from_millis(2500);
    let _ = s.read(700);
    s.deliver(0); // Ev::Opened(700) flushes loose
    s.work(0);
    assert_eq!(fs::read_to_string(&s.file).unwrap(), "one\nMINE\ntwo\nthree\nfour\nPEER\nfive\n");
}

/// Temp saves whose `loose` or `held` entry was evicted or expired before a slow rename (> 2s or > 30s)
/// must still be matched to their closed save and merged instead of waiting in `awaited` or wiping `to`.
#[test]
fn slow_temp_rename_after_loose_eviction_or_held_expiry() {
    // 1. `loose` evicted by fd_cap, then renamed > 2s after close.
    {
        let mut s = sim("loose-evict-3s", FIVE, 1, -1);
        s.core.fd_cap = 1;
        let (a, b) = (s.read(100), s.read(200));
        s.write("a.tmp", 100, &a.replace("one\n", "one\nA\n"));
        s.write("b.tmp", 200, &b.replace("four\n", "four\nB\n"));
        s.work(0);
        s.now += Duration::from_secs(3);
        s.rename("a.tmp");
        s.rename("b.tmp");
        s.work(0);
        assert_eq!(fs::read_to_string(&s.file).unwrap(), "one\nA\ntwo\nthree\nfour\nB\nfive\n");
    }
    // 2. `loose` evicted by fd_cap, writer reads peer's edit after close but before rename.
    {
        let mut s = sim("loose-evict-post-read", FIVE, 1, -1);
        s.core.fd_cap = 1;
        let (a, b) = (s.read(100), s.read(200));
        s.work(0);
        s.write("a.tmp", 100, &a);
        s.write("other.tmp", 300, "unrelated\n");
        s.work(0);
        s.now += Duration::from_millis(200);
        s.save(200, &b.replace("four\n", "four\nPEER\n"), true);
        s.work(0);
        s.now += Duration::from_millis(200);
        let _ = s.read(100);
        s.work(0);
        s.now += Duration::from_millis(200);
        s.rename("a.tmp");
        s.work(0);
        assert_eq!(fs::read_to_string(&s.file).unwrap(), "one\ntwo\nthree\nfour\nPEER\nfive\n");
    }
    // 3. `held` evicted by cap, > 2s later renamed and immediately replaced on disk by a peer.
    {
        let mut s = sim("held-evict-3s", FIVE, 1, -1);
        let (a, b) = (s.read(100), s.read(200));
        s.write("a.tmp", 100, &a.replace("one\n", "one\nA\n"));
        s.work(0);
        let other = File::open("/dev/null").unwrap();
        assert_eq!(s.held.lock().unwrap().push("other".into(), s.now, other, 1, 1).len(), 1);
        s.now += Duration::from_secs(3);
        s.rename("a.tmp");
        s.write("b.tmp", 200, &b.replace("four\n", "four\nB\n"));
        s.rename("b.tmp");
        s.work(0);
        assert_eq!(fs::read_to_string(&s.file).unwrap(), "one\nA\ntwo\nthree\nfour\nB\nfive\n");
    }
    // 4. `held` and `loose` expired after 31s sweep before a slow tool renames its temp file.
    {
        let mut s = sim("held-expire-31s", FIVE, 1, -1);
        let (a, b) = (s.read(100), s.read(200));
        s.work(0);
        s.write("a.tmp", 100, &a.replace("one\n", "one\nA\n"));
        s.work(0);
        s.now += Duration::from_secs(1);
        s.save(200, &b.replace("four\n", "four\nB\n"), true);
        s.work(0);
        s.now += Duration::from_secs(31);
        s.core.now = s.now;
        s.core.sweep();
        s.rename("a.tmp");
        s.work(0);
        assert_eq!(fs::read_to_string(&s.file).unwrap(), "one\nA\ntwo\nthree\nfour\nB\nfive\n");
    }
}

/// An in-place writer whose open file was unlinked and whose path was then renamed (once, twice,
/// or >10s ago after `moved` expired) must still merge into the renamed file via its opened stamp.
#[test]
fn late_unlinked_inplace_close_follows_renames_and_opened_stamp() {
    // 1. Renamed once, then closed after >10s (past both `recent` and `moved` expiry).
    {
        let mut s = sim("unlinked-11s", FIVE, 1, -1);
        let (a, b) = (s.read(100), s.read(200));
        s.work(0);
        let st0 = stamp_of(&fs::metadata(&s.file).unwrap());
        let mut f = OpenOptions::new().read(true).write(true).open(&s.file).unwrap();
        let since = s.now;
        s.send(Ev::Opened { who: Arc::new([100]), stamp: st0, path: Some(s.file.clone()), again: false });
        s.work(0);
        s.save(200, &b.replace("four\n", "four\nPEER\n"), true);
        s.work(0);
        let other = s.dir.join("other.txt");
        s.mv(&s.file.clone(), &other);
        s.work(0);
        s.now += Duration::from_secs(11);
        s.core.now = s.now;
        s.core.sweep();
        f.set_len(0).unwrap();
        f.write_all(a.replace("one\n", "one\nMINE\n").as_bytes()).unwrap();
        s.close(f, Arc::new([100]), Some(st0), since);
        s.work(0);
        assert_eq!(fs::read_to_string(&other).unwrap(), "one\nMINE\ntwo\nthree\nfour\nPEER\nfive\n");
    }
    // 2. Renamed twice (`list.txt -> mid.txt -> final.txt`) before the writer closes.
    {
        let mut s = sim("unlinked-2hop", FIVE, 1, -1);
        let (a, b) = (s.read(100), s.read(200));
        s.work(0);
        let st0 = stamp_of(&fs::metadata(&s.file).unwrap());
        let mut f = OpenOptions::new().read(true).write(true).open(&s.file).unwrap();
        let since = s.now;
        s.send(Ev::Opened { who: Arc::new([100]), stamp: st0, path: Some(s.file.clone()), again: false });
        s.work(0);
        s.save(200, &b.replace("four\n", "four\nPEER\n"), true);
        s.work(0);
        let (mid, fin) = (s.dir.join("mid.txt"), s.dir.join("final.txt"));
        s.mv(&s.file.clone(), &mid);
        s.work(0);
        s.mv(&mid, &fin);
        s.work(0);
        f.set_len(0).unwrap();
        f.write_all(a.replace("one\n", "one\nMINE\n").as_bytes()).unwrap();
        s.close(f, Arc::new([100]), Some(st0), since);
        s.work(0);
        assert_eq!(fs::read_to_string(&fin).unwrap(), "one\nMINE\ntwo\nthree\nfour\nPEER\nfive\n");
    }
}

/// A duplicate close of an already-recorded version arriving after `done` expires at 60s
/// (for instance when a child exits and closes an inherited fd) must not revert later edits.
#[test]
fn late_duplicate_close_after_done_expires_does_not_revert() {
    let mut s = sim("done-60s", FIVE, 1, -1);
    let a = s.read(100);
    s.work(0);
    let st0 = stamp_of(&fs::metadata(&s.file).unwrap());
    let mut f = OpenOptions::new().read(true).write(true).open(&s.file).unwrap();
    let since = s.now;
    s.send(Ev::Opened { who: Arc::new([100]), stamp: st0, path: Some(s.file.clone()), again: false });
    f.set_len(0).unwrap();
    f.write_all(a.replace("one\n", "one\nA\n").as_bytes()).unwrap();
    let child_copy = f.try_clone().unwrap();
    s.close(f, Arc::new([100]), Some(st0), since);
    s.work(0);
    let cur = s.read(200);
    s.now += Duration::from_secs(1);
    s.save(200, &cur.replace("four\n", "four\nPEER\n"), true);
    s.work(0);
    s.now += Duration::from_secs(61);
    s.core.now = s.now;
    s.core.sweep();
    s.close(child_copy, Arc::new([999, 100]), None, s.now);
    s.work(0);
    assert_eq!(fs::read_to_string(&s.file).unwrap(), "one\nA\ntwo\nthree\nfour\nPEER\nfive\n");
}

/// Renaming a folder while a temp save inside it is still awaited must move the awaited
/// destination too, so its late close merges under the new folder name.
#[test]
fn dir_rename_updates_awaited_path() {
    let mut s = sim("dir-awaited", FIVE, 1, -1);
    let d1 = s.dir.join("d1");
    let d2 = s.dir.join("d2");
    fs::create_dir(&d1).unwrap();
    let f1 = d1.join("a.txt");
    fs::write(&f1, FIVE).unwrap();
    s.core.found(&f1);
    s.file = f1.clone();
    let (a, b) = (s.read(100), s.read(200));
    s.work(0);
    let tmp = d1.join("a.tmp");
    let mut f = File::options().read(true).write(true).create_new(true).open(&tmp).unwrap();
    let ino = f.metadata().unwrap().ino();
    let since = s.now;
    drop(s.held.lock().unwrap().push(tmp.clone(), since, f.try_clone().unwrap(), ino, usize::MAX));
    f.write_all(a.replace("one\n", "one\nA\n").as_bytes()).unwrap();
    fs::rename(&tmp, &f1).unwrap();
    s.send(Ev::Moved { from: Some(tmp), to: Some(f1.clone()), dir: false });
    s.deliver(1); // Moved -> awaited[ino] = d1/a.txt
    s.write("d1/b.tmp", 200, &b.replace("four\n", "four\nB\n"));
    fs::rename(d1.join("b.tmp"), &f1).unwrap();
    s.send(Ev::Moved { from: Some(d1.join("b.tmp")), to: Some(f1.clone()), dir: false });
    s.work(0);
    fs::rename(&d1, &d2).unwrap();
    s.send(Ev::Moved { from: Some(d1), to: Some(d2.clone()), dir: true });
    s.work(0);
    s.now += Duration::from_secs(3);
    s.close(f, Arc::new([100]), None, since);
    s.work(0);
    assert_eq!(fs::read_to_string(d2.join("a.txt")).unwrap(), "one\nA\ntwo\nthree\nfour\nB\nfive\n");
}

/// Reusing one temp name several times while its pins were dropped must keep `went`
/// until every matching close has arrived.
#[test]
fn reused_temp_name_keeps_went_for_multiple_closes() {
    let mut s = sim("went-reuse", FIVE, 1, -1);
    let (a, b) = (s.read(100), s.read(200));
    s.work(0);
    let tmp = s.dir.join("a.tmp");
    let mut make = |pid: i32, text: &str| {
        s.now += Duration::from_millis(1);
        let since = s.now;
        let mut f = File::options().read(true).write(true).create_new(true).open(&tmp).unwrap();
        f.write_all(text.as_bytes()).unwrap();
        let (stamp, body) = slurp(&f).unwrap();
        let pin = File::open(format!("/proc/self/fd/{}", f.as_raw_fd())).unwrap();
        fs::rename(&tmp, &s.file).unwrap();
        s.send(Ev::Moved { from: Some(tmp.clone()), to: Some(s.file.clone()), dir: false });
        Ev::Closed { path: tmp.clone(), tid: pid, who: Arc::new([pid]), since, opened: None, stamp, body, pin, mode: CloseMode::Normal, reclosed: false, open: 0 }
    };
    let c1 = make(100, &a.replace("one\n", "one\nA\n"));
    let c2 = make(200, &b.replace("four\n", "four\nB\n"));
    let c3 = make(300, &b.replace("two\n", "two\nC\n"));
    s.deliver(1); s.deliver(1); s.deliver(1);
    s.send(c1); s.send(c2); s.send(c3);
    s.work(0);
    assert_eq!(fs::read_to_string(&s.file).unwrap(), "one\nA\ntwo\nC\nthree\nfour\nB\nfive\n");
}

/// Reading a file from more than 64 processes (e.g. many agents or short-lived tools)
/// must not evict an earlier reader's record and drop a peer's edit.
#[test]
fn many_readers_do_not_evict_active_reader() {
    let mut s = sim("many-readers", FIVE, 1, -1);
    let a = s.read(100);
    for pid in 101..166 { let _ = s.read(pid); }
    s.work(0);
    s.save(200, &a.replace("four\n", "four\nPEER\n"), true);
    s.work(0);
    s.now += Duration::from_secs(3);
    s.save(100, &a.replace("one\n", "one\nMINE\n"), true);
    s.work(0);
    assert_eq!(fs::read_to_string(&s.file).unwrap(), "one\nMINE\ntwo\nthree\nfour\nPEER\nfive\n");
}

/// Two agents in one process. One saving from a newer text does not use up the other's read.
#[test]
fn another_agent_of_the_process_saving_leaves_your_read() {
    for how in 0..4 {
        let mut s = sim("pool", FIVE, 1, -1);
        let mine = s.read(500);
        let peer = s.read(600);
        s.save(600, &peer.replace("one\n", "one\nPEER\n"), false);
        s.work(0);
        s.now += Duration::from_millis(100);
        let theirs = s.read(500);
        s.save(500, &theirs.replace("three\n", "three\nTHEIRS\n"), how & 1 == 1);
        s.work(0);
        s.save(500, &mine.replace("five\n", "five\nMINE\n"), how & 2 == 2);
        s.work(0);
        assert_eq!(fs::read_to_string(&s.file).unwrap(), "one\nPEER\ntwo\nthree\nTHEIRS\nfour\nfive\nMINE\n", "{how:02b}");
    }
}

/// An agent changes a line it added a moment ago, having looked at the file again.
#[test]
fn replacing_a_line_you_just_added() {
    for how in 0..4 {
        let mut s = sim("justadded", FIVE, 1, -1);
        let was = s.read(500);
        s.save(500, &was.replace("two\n", "two\nMINE 0\n"), how & 1 == 1);
        s.work(0);
        s.now += Duration::from_millis(300);
        let was = s.read(500);
        s.save(500, &was.replace("MINE 0\n", "MINE 1\n"), how & 2 == 2);
        s.work(0);
        assert_eq!(fs::read_to_string(&s.file).unwrap(), "one\ntwo\nMINE 1\nthree\nfour\nfive\n", "{how:02b}");
    }
}

/// The same, where a tool the agent started read and saved the first time.
#[test]
#[ignore = "known gap 7: main and old-reads fail it too"]
fn replacing_a_line_your_tool_added() {
    for how in 0..4 {
        let mut s = sim("tooladded", FIVE, 1, -1);
        let tool: crate::daemon::Line = Arc::new([501, 500]);
        let (stamp, was) = (stamp_of(&fs::metadata(&s.file).unwrap()), s.read(500));
        s.send(Ev::Opened { who: tool.clone(), stamp, path: Some(s.file.clone()), again: false });
        s.now += Duration::from_millis(1);
        let since = s.now;
        let mut f = File::options().read(true).write(true).create_new(true).open(s.dir.join("tmp")).unwrap();
        drop(s.held.lock().unwrap().push(s.dir.join("tmp"), since, f.try_clone().unwrap(), f.metadata().unwrap().ino(), usize::MAX));
        f.write_all(was.replace("two\n", "two\nMINE 0\n").as_bytes()).unwrap();
        s.close(f, tool, None, since);
        s.rename("tmp");
        s.work(0);
        s.now += Duration::from_millis(300);
        let was = s.read(500);
        s.save(500, &was.replace("MINE 0\n", "MINE 1\n"), how & 1 == 1);
        s.work(0);
        assert_eq!(fs::read_to_string(&s.file).unwrap(), "one\ntwo\nMINE 1\nthree\nfour\nfive\n", "{how:02b}");
    }
}

/// A second save without reading: what it wrote the first time it knows.
#[test]
#[ignore = "known gap 7: main and old-reads fail it too"]
fn changing_your_line_from_memory() {
    for how in 0..4 {
        let mut s = sim("memory", FIVE, 1, -1);
        let was = s.read(500);
        let mine = was.replace("two\n", "two\nMINE 0\n");
        s.save(500, &mine, how & 1 == 1);
        s.work(0);
        s.now += Duration::from_millis(300);
        s.save(500, &mine.replace("MINE 0\n", "MINE 1\n"), how & 2 == 2);
        s.work(0);
        assert_eq!(fs::read_to_string(&s.file).unwrap(), "one\ntwo\nMINE 1\nthree\nfour\nfive\n", "{how:02b}");
    }
}

/// A save that changes nothing uses up the read before it.
#[test]
#[ignore = "known gap 7: main and old-reads fail it too"]
fn a_save_that_changed_nothing_used_its_read() {
    for how in 0..4 {
        let mut s = sim("nothing", FIVE, 1, -1);
        let was = s.read(500);
        s.save(500, &was, how & 1 == 1);
        s.work(0);
        s.now += Duration::from_millis(100);
        let was = s.read(500);
        s.save(500, &was.replace("two\n", "two\nMINE 0\n"), how & 2 == 2);
        s.work(0);
        s.now += Duration::from_millis(300);
        let was = s.read(500);
        s.save(500, &was.replace("MINE 0\n", "MINE 1\n"), how & 2 == 2);
        s.work(0);
        assert_eq!(fs::read_to_string(&s.file).unwrap(), "one\ntwo\nMINE 1\nthree\nfour\nfive\n", "{how:02b}");
    }
}

/// A new file is renamed in and written again before the daemon hears of the rename.
#[test]
#[ignore = "known gap 7: main and old-reads fail it too"]
fn written_again_before_the_rename_is_heard_of() {
    let mut s = sim("early", FIVE, 1, -1);
    let was = s.read(500);
    s.work(0);
    s.now += Duration::from_millis(400);
    let mine = was.replace("two\n", "two\nMINE 0\n");
    s.save(500, &mine, true);
    s.now += Duration::from_millis(400);
    s.save(500, &mine.replace("MINE 0\n", "MINE 1\n"), false);
    while !s.queues[0].is_empty() { s.deliver(0) }
    s.work(0);
    assert_eq!(fs::read_to_string(&s.file).unwrap(), "one\ntwo\nMINE 1\nthree\nfour\nfive\n");
}

/// Somebody reads a save before we hear of its rename, and a peer replaces it just then. The kernel
/// now calls what was read `list.txt (deleted)`. It is still a save of list.txt.
#[test]
fn a_save_read_and_replaced_before_its_rename_is_told() {
    let mut s = sim("readgone", FIVE, 1, -1);
    let (one, two) = (s.read(100), s.read(200));
    s.work(0);
    s.save(100, &one.replace("one\n", "one\nA\n"), true);
    s.deliver(0);
    let stamp = crate::stamp(&s.file).unwrap();
    let gone = s.dir.join("list.txt (deleted)");
    s.send(Ev::Opened { who: Arc::new([300]), stamp, path: Some(gone.clone()), again: false });
    s.save(200, &two.replace("four\n", "four\nB\n"), true);
    s.deliver(0);
    let phantom = s.core.knows(&gone);
    s.work(0);
    assert_eq!(fs::read_to_string(&s.file).unwrap(), "one\nA\ntwo\nthree\nfour\nB\nfive\n");
    assert!(!phantom);
}

/// A file goes to another name and back. The news of the way back is late, so we learn it from a
/// save under the first name. Somebody who read it in between saves under the other one: still the
/// same file, not a new one that begins with that save.
#[test]
fn a_late_save_under_a_name_it_left_unannounced() {
    let mut s = sim("unannounced", FIVE, 1, -1);
    let (here, there) = (s.file.clone(), s.dir.join("other.txt"));
    let first = s.read(100);
    s.mv(&here, &there);
    s.work(0);
    s.file = there.clone();
    let (second, third) = (s.read(200), s.read(300));
    s.work(0);
    fs::rename(&there, &here).unwrap(); // told below
    s.file = here.clone();
    s.save(100, &first.replace("one\n", "one\nA\n"), false);
    s.deliver(0);
    s.deliver(0);
    s.write("other.txt", 200, &second.replace("four\n", "four\nB\n"));
    s.deliver(0);
    s.send(Ev::Moved { from: Some(there.clone()), to: Some(here.clone()), dir: false });
    s.work(0);
    // Now both names have a note that leads to the other. The file is still found.
    s.write("other.txt", 300, &third.replace("two\n", "two\nC\n"));
    s.work(0);
    assert_eq!(fs::read_to_string(&here).unwrap(), "one\nA\ntwo\nC\nthree\nfour\nB\nfive\n");
    assert!(!there.exists());
}

/// We are far behind, so a save that is seconds old to us was made just after a rename. As long as
/// it counts as late, we have to remember where the file went.
#[test]
fn a_late_save_under_the_old_name_after_a_jam() {
    let mut s = sim("latejam", FIVE, 1, -1);
    let (here, there) = (s.file.clone(), s.dir.join("other.txt"));
    let (first, second) = (s.read(100), s.read(200));
    s.mv(&here, &there);
    s.file = there.clone();
    s.save(100, &first.replace("one\n", "one\nA\n"), true);
    s.work(0);
    for _ in 0..3 {
        s.now += Duration::from_secs(5);
        s.send(Ev::Jam);
        s.work(0);
    }
    s.write("list.txt", 200, &second.replace("four\n", "four\nB\n"));
    s.work(0);
    assert_eq!(fs::read_to_string(&there).unwrap(), "one\nA\ntwo\nthree\nfour\nB\nfive\n");
    assert!(!here.exists());
}

/// Joining histories in `settle()` must not remove another file's entry from `Core.old`
/// without marking that other file's `late` as lost track.
#[test]
fn settle_does_not_drop_another_files_old_stamp() {
    let mut s = sim("settle-old", FIVE, 1, -1);
    let a = s.file.clone();
    let b = s.dir.join("b.txt");
    let c = s.dir.join("c.txt");
    fs::hard_link(&a, &b).unwrap();
    s.core.found(&b);
    let s0 = stamp_of(&fs::metadata(&b).unwrap());
    s.file = b.clone();
    s.save(200, &FIVE.replace("four\n", "four\nPEER\n"), true);
    s.work(0);
    fs::remove_file(&a).unwrap();
    s.send(Ev::Gone(a.clone()));
    s.work(0);
    fs::write(&c, "other\n").unwrap();
    s.core.found(&c);
    s.mv(&c, &a);
    s.work(0);
    s.send(Ev::Opened { who: Arc::new([100]), stamp: s0, path: None, again: false });
    s.work(0);
    s.now += Duration::from_secs(3);
    s.save(100, &FIVE.replace("one\n", "one\nMINE\n"), true);
    s.work(0);
    assert_eq!(fs::read_to_string(&b).unwrap(), "one\nMINE\ntwo\nthree\nfour\nPEER\nfive\n");
}

/// Several threads of one process have saves queued while the daemon falls behind and receives
/// Ev::Jam. When one older save falls back onto a newer version (because its own base was evicted
/// from history), it must not steal a sibling thread's read credit and trigger a cascade of wrong
/// bases, conflicts, and doubled lines on subsequent sibling saves.
#[test]
fn backlog_jam_does_not_cascade_used_up_across_threads() {
    let init = "L0\nL1\nL2\nL3\nL4\nL5\nL6\nL7\n";
    let mut s = sim("jam-cascade", init, 1, -1);
    let who: crate::daemon::Line = Arc::new([500]);
    let save_tid = |s: &mut Sim, tid: i32, name: &str, text: &str| {
        s.now += Duration::from_millis(1);
        let since = s.now;
        let tmp = s.dir.join(name);
        let mut f = File::options().read(true).write(true).create_new(true).open(&tmp).unwrap();
        drop(s.held.lock().unwrap().push(tmp.clone(), since, f.try_clone().unwrap(), f.metadata().unwrap().ino(), usize::MAX));
        f.write_all(text.as_bytes()).unwrap();
        let fd_path = format!("/proc/self/fd/{}", f.as_raw_fd());
        let path = fs::read_link(&fd_path).unwrap();
        let (stamp, body) = slurp(&f).unwrap();
        let pin = File::open(&fd_path).unwrap_or(f);
        s.send(Ev::Closed { path, tid, who: who.clone(), since, opened: None, stamp, body, pin, mode: CloseMode::Normal, reclosed: false, open: 0 });
        fs::rename(&tmp, &s.file).unwrap();
        s.send(Ev::Moved { from: Some(tmp), to: Some(s.file.clone()), dir: false });
    };
    let read_proc = |s: &mut Sim| -> String {
        let stamp = stamp_of(&fs::metadata(&s.file).unwrap());
        s.send(Ev::Opened { who: who.clone(), stamp, path: Some(s.file.clone()), again: false });
        fs::read_to_string(&s.file).unwrap()
    };

    // Thread 0 reads v0.
    let v0 = read_proc(&mut s);
    s.work(0);

    // Peers advance history by 9 versions so v0 is retired and eligible for eviction.
    for k in 0..9 {
        s.now += Duration::from_millis(2);
        let peer_read = s.read(600 + k);
        s.work(0);
        let cur = peer_read.replace("L1\n", &format!("L1\nP{k}\n"));
        s.save(600 + k, &cur, true);
        s.work(0);
    }

    // Now the daemon is far behind (past KEEP): v0 is evicted while new saves wait in the queue.
    s.now += Duration::from_secs(605);
    s.core.now = s.now;
    s.core.sweep();
    s.send(Ev::Jam);
    s.work(0);

    // Thread 1 reads v9. A peer then saves P9 (advancing head past v9), while Thread 0 (whose
    // base v0 was evicted), Thread 1, and Thread 2 all queue saves behind Ev::Jam.
    let v9 = read_proc(&mut s);
    s.work(0);
    let peer = s.read(700);
    s.work(0);
    s.save(700, &peer.replace("L1\n", "L1\nP9\n"), true);
    s.work(0);
    // Thread 0 saves from evicted v0 (adds T0 at L6). Its fallback onto v9 clashes at L1.
    save_tid(&mut s, 501, "t0.tmp", &v0.replace("L6\n", "L6\nT0\n"));
    // Thread 1 (which genuinely read v9!) saves from v9 (adds T1 at L3).
    save_tid(&mut s, 502, "t1.tmp", &v9.replace("L3\n", "L3\nT1\n"));
    // Thread 2 reads t1's save on disk and adds T2 at L5.
    let v10 = read_proc(&mut s);
    save_tid(&mut s, 503, "t2.tmp", &v10.replace("L5\n", "L5\nT2\n"));
    s.send(Ev::Jam);
    s.work(0);

    let got = fs::read_to_string(&s.file).unwrap();
    // T0's fallback onto v9 causes one clash around L1 (P0..P9), which is unavoidable after v0 was
    // evicted. T1 and T2 had their exact bases in history and must merge cleanly: neither T0, T1,
    // nor T2 may be lost, doubled, or dragged into extra conflicts.
    assert_eq!(got.matches("T0\n").count(), 1, "T0 wrong:\n{got}");
    assert_eq!(got.matches("T1\n").count(), 1, "T1 wrong:\n{got}");
    assert_eq!(got.matches("T2\n").count(), 1, "T2 wrong:\n{got}");
    assert_eq!(got.matches("P0\n").count(), 2, "P0 doubled outside conflict:\n{got}");
    assert_eq!(got.matches("<<<<<<<").count(), 1, "cascade caused extra conflicts:\n{got}");
}

/// Two threads of one process read the same version; one deletes a line, and the other edits
/// that same line without ever reading the deletion. The first thread's unread save must not
/// enter the second thread's `wrote` candidate and hide the delete-vs-edit conflict.
#[test]
fn sibling_thread_save_is_not_treated_as_own_from_memory() {
    let mut s = sim("sib-wrote", FIVE, 1, -1);
    let v0 = s.read(500);
    let _ = s.read(500);
    s.work(0);
    // Thread 501 deletes "three\n"; nobody reads the resulting version.
    s.save_as(501, 500, &v0.replace("three\n", ""));
    s.work(0);
    // Thread 502 replaces "three\n" with "THREE\n" from v0: must conflict with 501's deletion.
    s.save_as(502, 500, &v0.replace("three\n", "THREE\n"));
    s.work(0);
    let got = fs::read_to_string(&s.file).unwrap();
    assert!(got.contains("<<<<<<<"), "expected delete-vs-edit conflict, got:\n{got}");
}

/// Without Ev::Jam, overflowing HISTORY (256 MB) evicts unexpired versions early. A late save
/// whose base was evicted falls back onto a newer version (even cleanly, without Why::Clash)
/// and steals a sibling thread's read credit unless `used_up` stands down after early eviction.
#[test]
fn early_history_eviction_does_not_cascade_used_up() {
    let pad: String = (0..400).map(|i| format!("pad {i:03} {}\n", "x".repeat(10_000))).collect();
    let init = format!("L0\nL1\n{pad}L2\nL3\nL4\nL5\nL6\nL7\n");
    let mut s = sim("hist-evict", &init, 1, -1);
    let who: crate::daemon::Line = Arc::new([500]);
    let save_tid = |s: &mut Sim, tid: i32, name: &str, text: &str| {
        s.now += Duration::from_millis(1);
        let since = s.now;
        let tmp = s.dir.join(name);
        let mut f = File::options().read(true).write(true).create_new(true).open(&tmp).unwrap();
        drop(s.held.lock().unwrap().push(tmp.clone(), since, f.try_clone().unwrap(), f.metadata().unwrap().ino(), usize::MAX));
        f.write_all(text.as_bytes()).unwrap();
        let fd_path = format!("/proc/self/fd/{}", f.as_raw_fd());
        let path = fs::read_link(&fd_path).unwrap();
        let (stamp, body) = slurp(&f).unwrap();
        let pin = File::open(&fd_path).unwrap_or(f);
        s.send(Ev::Closed { path, tid, who: who.clone(), since, opened: None, stamp, body, pin, mode: CloseMode::Normal, reclosed: false, open: 0 });
        fs::rename(&tmp, &s.file).unwrap();
        s.send(Ev::Moved { from: Some(tmp), to: Some(s.file.clone()), dir: false });
    };
    let read_proc = |s: &mut Sim| -> String {
        let stamp = stamp_of(&fs::metadata(&s.file).unwrap());
        s.send(Ev::Opened { who: who.clone(), stamp, path: Some(s.file.clone()), again: false });
        fs::read_to_string(&s.file).unwrap()
    };

    // Thread 0 reads v0 (4 MB).
    let v0 = read_proc(&mut s);
    s.work(0);

    // Peers push 68 versions (~272 MB > HISTORY = 256 MB) within < 200ms and with no Ev::Jam,
    // forcing early eviction of v0 from history.
    for k in 0..68 {
        s.now += Duration::from_millis(1);
        let peer_read = s.read(600 + k);
        s.work(0);
        s.save(600 + k, &peer_read.replace("L1\n", &format!("L1\nP{k}\n")), true);
        s.work(0);
    }

    // Thread 1 reads current head (v68). Thread 0 then saves from evicted v0 (adding T0 at L6):
    // since base == head (v68), the save lands cleanly (not Why::Clash) and would steal v68's
    // read credit. Thread 1 then saves from v68 (adding T1 at L3).
    let v68 = read_proc(&mut s);
    s.work(0);
    save_tid(&mut s, 501, "t0.tmp", &v0.replace("L6\n", "L6\nT0\n"));
    s.work(0);
    // Thread 2 reads t0's version on disk, so process [500] now has a read newer than v68.
    let _ = read_proc(&mut s);
    s.work(0);
    save_tid(&mut s, 502, "t1.tmp", &v68.replace("L3\n", "L3\nT1\n"));
    s.work(0);

    let got = fs::read_to_string(&s.file).unwrap();
    assert_eq!(got.matches("T0\n").count(), 1, "T0 lost due to credit theft after early eviction");
    assert_eq!(got.matches("T1\n").count(), 1, "T1 wrong");
}

/// Drain both simulator queues in timestamp order into a single batch, matching `run()`.
fn drain_batch(s: &mut Sim) -> Vec<(Instant, Ev)> {
    let mut batch = Vec::new();
    while !s.queues[0].is_empty() || !s.queues[1].is_empty() {
        let take0 = match (s.queues[0].front(), s.queues[1].front()) {
            (Some(a), Some(b)) => a.0 <= b.0,
            (Some(_), None) => true,
            _ => false,
        };
        batch.push(s.queues[if take0 { 0 } else { 1 }].pop_front().unwrap());
    }
    batch
}

/// Multiple colliding saves queued for one file in a single batch coalesce in memory
/// and perform only one swap to disk while preserving every edit.
#[test]
fn coalesced_saves_write_once() {
    let mut s = sim("coal-once", FIVE, 1, -1);
    let v0 = s.read(100);
    let v1 = s.read(200);
    let v2 = s.read(300);
    let v3 = s.read(400);
    s.work(0);
    s.save(100, &v0.replace("one\n", "one\nA\n"), true);
    s.save(200, &v1.replace("two\n", "two\nB\n"), false);
    s.save(300, &v2.replace("four\n", "four\nC\n"), true);
    s.save(400, &v3.replace("five\n", "five\nD\n"), false);
    let batch = drain_batch(&mut s);
    s.core.handle_batch(batch, None);
    let body = fs::read_to_string(&s.file).unwrap();
    assert_eq!(body, "one\nA\ntwo\nB\nthree\nfour\nC\nfive\nD\n");
    assert_eq!(s.core.swaps.get(&s.file).copied().unwrap_or(0), 1, "expected 1 coalesced put");
}

/// A chain of non-colliding saves queued together skips intermediate disk writes when
/// the newest save is already on disk.
#[test]
fn coalesced_non_colliding_chain_skips_put() {
    let mut s = sim("coal-chain", FIVE, 1, -1);
    let v0 = s.read(100);
    s.save(100, &v0.replace("one\n", "one\nA\n"), false);
    let v1 = s.read(200);
    s.save(200, &v1.replace("three\n", "three\nB\n"), false);
    let v2 = s.read(300);
    s.save(300, &v2.replace("five\n", "five\nC\n"), false);
    let batch = drain_batch(&mut s);
    s.core.handle_batch(batch, None);
    let body = fs::read_to_string(&s.file).unwrap();
    assert_eq!(body, "one\nA\ntwo\nthree\nB\nfour\nfive\nC\n");
    assert_eq!(s.core.swaps.get(&s.file).copied().unwrap_or(0), 0, "expected 0 puts on non-colliding chain");
}

/// Regression test for S1 under batch coalescing: if save 1 defers a merged head `AB`
/// while disk holds stale `B`, and save 2 arrives with content `AB` (`*head == *new`)
/// whose stamp is NOT on disk, the pending put must NOT be dropped.
#[test]
fn coalesced_s1_head_equals_new_not_on_disk() {
    let mut s = sim("coal-s1", FIVE, 1, -1);
    let v0 = s.read(100);
    let v1 = s.read(200);
    s.work(0);
    // Peer saves B first (published on disk).
    s.save(200, &v1.replace("four\n", "four\nB\n"), false);
    s.work(0);
    // Agent 100 saves A (collides with B -> merged AB, deferred in batch).
    s.save(100, &v0.replace("one\n", "one\nA\n"), false);
    // Agent 300 writes AB to a temp file and closes it, then disk is overwritten with stale B before flush!
    let ab = "one\nA\ntwo\nthree\nfour\nB\nfive\n";
    let tmp = s.dir.join("tmp_ab");
    fs::write(&tmp, ab).unwrap();
    let f = File::open(&tmp).unwrap();
    let (st_ab, body_ab) = slurp(&f).unwrap();
    fs::remove_file(&tmp).unwrap();
    // Overwrite disk with stale B (different stamp from st_ab!).
    fs::write(&s.file, &v1.replace("four\n", "four\nB\n")).unwrap();
    s.queues[0].push_back((s.now, Ev::Closed {
        path: s.file.clone(), tid: 300, who: Arc::new([300]),
        since: s.now, opened: None, stamp: st_ab, body: body_ab, pin: f,
        mode: CloseMode::Normal, reclosed: false, open: 0,
    }));
    let batch = drain_batch(&mut s);
    s.core.handle_batch(batch, None);
    assert_eq!(fs::read_to_string(&s.file).unwrap(), ab, "S1: stale disk must be overwritten with AB");
}

/// Batch coalescing across rename barriers preserves all edits under the new name.
#[test]
fn coalesced_across_rename_barrier() {
    let mut s = sim("coal-mv", FIVE, 1, -1);
    let (a, b) = (s.file.clone(), s.dir.join("moved.txt"));
    let v0 = s.read(100);
    let v1 = s.read(200);
    s.work(0);
    s.save(100, &v0.replace("one\n", "one\nA\n"), true);
    s.save(200, &v1.replace("four\n", "four\nB\n"), true);
    s.mv(&a, &b);
    let batch = drain_batch(&mut s);
    s.core.handle_batch(batch, None);
    assert_eq!(fs::read_to_string(&b).unwrap(), "one\nA\ntwo\nthree\nfour\nB\nfive\n");
    assert!(!a.exists());
}

/// A failed `put()` keeps the merged head pending and retries in `sweep()`; after repeated
/// failures it saves the unpublishable merge as a conflict in staging so nothing is lost silently.
#[test]
fn put_failed_retries_in_sweep_and_falls_back_to_conflict() {
    use std::os::unix::fs::PermissionsExt;
    if unsafe { libc::geteuid() } == 0 { return } // root bypasses chmod 0555
    let mut s = sim("put-retry", FIVE, 1, -1);
    let sub = s.dir.join("sub");
    fs::create_dir_all(&sub).unwrap();
    let fpath = sub.join("x.txt");
    fs::write(&fpath, FIVE).unwrap();
    s.file = fpath.clone();
    s.core.found(&fpath);

    let v0 = s.read(100);
    let v1 = s.read(200);
    s.work(0);
    s.save(100, &v0.replace("one\n", "one\nA\n"), false);
    s.work(0);
    s.save(200, &v1.replace("four\n", "four\nB\n"), false);
    // Block renameat2 into `sub` so put() fails with EACCES.
    fs::set_permissions(&sub, fs::Permissions::from_mode(0o555)).unwrap();
    s.work(0);
    assert_eq!(fs::read_to_string(&fpath).unwrap(), v1.replace("four\n", "four\nB\n"));
    // Restore permissions and sweep: the retried put must publish the merged head.
    fs::set_permissions(&sub, fs::Permissions::from_mode(0o755)).unwrap();
    s.core.sweep();
    assert_eq!(fs::read_to_string(&fpath).unwrap(), "one\nA\ntwo\nthree\nfour\nB\nfive\n");

    // Now fail 5 times in a row: must write a conflict-* file in staging with the merged text.
    let v2 = s.read(300);
    let v3 = s.read(400);
    s.work(0);
    s.save(300, &v2.replace("two\n", "two\nC\n"), false);
    s.work(0);
    s.save(400, &v3.replace("five\n", "five\nD\n"), false);
    fs::set_permissions(&sub, fs::Permissions::from_mode(0o555)).unwrap();
    s.work(0); // attempt 1
    for _ in 0..4 { s.core.sweep(); } // attempts 2..5 -> writes conflict-*
    fs::set_permissions(&sub, fs::Permissions::from_mode(0o755)).unwrap();
    let staging = s.dir.join(".git/swarmd");
    let conflict = fs::read_dir(&staging).unwrap().flatten()
        .find(|e| e.file_name().to_string_lossy().starts_with("conflict-"))
        .expect("expected conflict-* after repeated PUT-FAILED");
    let body = fs::read_to_string(conflict.path()).unwrap();
    assert!(body.contains("C\n") && body.contains("D\n"), "conflict body: {body}");
}

/// If a newer version is pushed before a deferred put flushes, flushing must not attach
/// the new disk stamp to a version with different text.
#[test]
fn coalesced_flush_matches_version_body() {
    let mut s = sim("coal-ver", FIVE, 1, -1);
    let v0 = s.read(100);
    let v1 = s.read(200);
    let v2 = s.read(300);
    s.work(0);
    // Queue 3 colliding saves in one batch; after flushing, a subsequent reader must
    // infer the exact merged head as its base.
    s.save(100, &v0.replace("one\n", "one\nA\n"), false);
    s.save(200, &v1.replace("three\n", "three\nB\n"), false);
    s.save(300, &v2.replace("five\n", "five\nC\n"), false);
    let batch = drain_batch(&mut s);
    s.core.handle_batch(batch, None);
    let merged = fs::read_to_string(&s.file).unwrap();
    assert_eq!(merged, "one\nA\ntwo\nthree\nB\nfour\nfive\nC\n");
    let v3 = s.read(400);
    assert_eq!(v3, merged);
    s.work(0);
    s.save(400, &v3.replace("two\n", "two\nD\n"), false);
    s.work(0);
    assert_eq!(fs::read_to_string(&s.file).unwrap(), "one\nA\ntwo\nD\nthree\nB\nfour\nfive\nC\n");
}

/// A late close from a writer that had another writer admitted beside it merges only if sound;
/// empty, NUL-corrupted, truncated, or conflicting writes keep the live file intact and save the
/// other text in staging.
#[test]
fn shared_close_merges_when_sound_and_keeps_aside_when_not() {
    let mut s = sim("shared-close", FIVE, 1, -1);
    let f = s.file.clone();
    let s0 = stamp_of(&fs::metadata(&f).unwrap());
    let (p1, p2): (crate::daemon::Line, crate::daemon::Line) = (Arc::new([101]), Arc::new([102]));
    s.core.handle(Ev::Opened { who: p1.clone(), stamp: s0, path: Some(f.clone()), again: false });
    s.core.handle(Ev::Opened { who: p1.clone(), stamp: s0, path: Some(f.clone()), again: false });
    s.core.handle(Ev::Opened { who: p2.clone(), stamp: s0, path: Some(f.clone()), again: false });

    // Initial snapshot of W1 taken before admitting W2, then W2 saves EDIT2.
    let e1 = FIVE.replace("one\n", "one\nE1\n");
    fs::write(&f, &e1).unwrap();
    let h1 = File::open(&f).unwrap();
    let (s1, b1) = slurp(&h1).unwrap();
    s.core.handle(Ev::Closed { path: f.clone(), tid: 101, who: p1.clone(), since: s.now, opened: Some(s0), stamp: s1, body: b1, pin: h1, mode: CloseMode::Snapshot, reclosed: false, open: 0 });

    let e2 = FIVE.replace("five\n", "five\nE2\n");
    fs::write(&f, &e2).unwrap();
    let h2 = File::open(&f).unwrap();
    let (s2, b2) = slurp(&h2).unwrap();
    s.core.handle(Ev::Closed { path: f.clone(), tid: 102, who: p2, since: s.now, opened: Some(s0), stamp: s2, body: b2, pin: h2, mode: CloseMode::Normal, reclosed: false, open: 0 });
    let merged12 = "one\nE1\ntwo\nthree\nfour\nfive\nE2\n";
    assert_eq!(fs::read_to_string(&f).unwrap(), merged12);

    // 1. Unsound shared close with NUL bytes: live file stays intact, garbled text kept in staging.
    let nul_pin = File::open(&f).unwrap();
    s.core.handle(Ev::Closed { path: f.clone(), tid: 101, who: p1.clone(), since: s.now, opened: Some(s0), stamp: (s0.0, 99_000_000_001, 9), body: "\0\0bad\n".into(), pin: nul_pin, mode: CloseMode::Shared, reclosed: true, open: 0 });
    assert_eq!(fs::read_to_string(&f).unwrap(), merged12);

    // 2. Empty shared close: never empties the live file.
    let empty_pin = File::open(&f).unwrap();
    s.core.handle(Ev::Closed { path: f.clone(), tid: 101, who: p1.clone(), since: s.now, opened: Some(s0), stamp: (s0.0, 99_000_000_002, 0), body: "".into(), pin: empty_pin, mode: CloseMode::Shared, reclosed: true, open: 0 });
    assert_eq!(fs::read_to_string(&f).unwrap(), merged12);

    // 3. Sound shared close adding E1B: merges cleanly with E1 and E2.
    let e1b = FIVE.replace("one\n", "one\nE1\n").replace("three\n", "three\nE1B\n");
    let sound_pin = File::open(&f).unwrap();
    s.core.handle(Ev::Closed { path: f.clone(), tid: 101, who: p1, since: s.now, opened: Some(s0), stamp: (s0.0, 99_000_000_003, e1b.len() as u64), body: e1b.into(), pin: sound_pin, mode: CloseMode::Shared, reclosed: true, open: 0 });
    assert_eq!(fs::read_to_string(&f).unwrap(), "one\nE1\ntwo\nthree\nE1B\nfour\nfive\nE2\n");

    let log = fs::read_to_string(s.dir.join(".git/swarmd/log")).unwrap();
    assert!(log.contains("CONFLICT list.txt concurrent write with nul bytes, kept "));
    assert!(log.contains("CONFLICT list.txt concurrent empty close"));
}

/// A mid-open snapshot treats missing trailing lines as not written yet, rejects unbalanced or
/// newline-less snapshots by keeping them aside with live file intact, and RawBackup saves
/// non-UTF-8 bytes in staging and logs CONFLICT.
#[test]
fn snapshot_tail_unbalanced_and_raw_backup() {
    let base: String = (0..20).map(|i| format!("line {i}\n")).collect();
    let mut s = sim("snap-rules", &base, 1, -1);
    let f = s.file.clone();
    let s0 = stamp_of(&fs::metadata(&f).unwrap());
    let (p1, p2): (crate::daemon::Line, crate::daemon::Line) = (Arc::new([101]), Arc::new([102]));
    s.core.handle(Ev::Opened { who: p1.clone(), stamp: s0, path: Some(f.clone()), again: false });
    s.core.handle(Ev::Opened { who: p2.clone(), stamp: s0, path: Some(f.clone()), again: false });

    // Half-written snapshot (lines 0..10 with EDIT1 at line 5) must preserve lines 10..20.
    let half = (0..10).map(|i| format!("line {i}\n")).collect::<String>().replace("line 5\n", "line 5\nEDIT1\n");
    fs::write(&f, &half).unwrap();
    let h1 = File::open(&f).unwrap();
    let (s1, b1) = slurp(&h1).unwrap();
    s.core.handle(Ev::Closed { path: f.clone(), tid: 101, who: p1.clone(), since: s.now, opened: Some(s0), stamp: s1, body: b1, pin: h1, mode: CloseMode::Snapshot, reclosed: false, open: 0 });
    let after_half = fs::read_to_string(&f).unwrap();
    assert!(after_half.contains("EDIT1\n") && after_half.contains("line 19\n"));

    // Unbalanced code snapshot on a .rs file must leave live file untouched and keep snapshot aside.
    let rs = s.dir.join("code.rs");
    let code = "fn a() {\n    let x = 1;\n}\n";
    fs::write(&rs, code).unwrap();
    s.core.found(&rs);
    let rs0 = stamp_of(&fs::metadata(&rs).unwrap());
    s.core.handle(Ev::Opened { who: p2.clone(), stamp: rs0, path: Some(rs.clone()), again: false });
    let broken = "fn a() {\n    let x = 2;\n";
    fs::write(&rs, broken).unwrap();
    let h_rs = File::open(&rs).unwrap();
    let (rs1, b_rs) = slurp(&h_rs).unwrap();
    s.core.handle(Ev::Closed { path: rs.clone(), tid: 102, who: p2, since: s.now, opened: Some(rs0), stamp: rs1, body: b_rs, pin: h_rs, mode: CloseMode::Snapshot, reclosed: false, open: 0 });
    assert_eq!(fs::read_to_string(&rs).unwrap(), code);

    // Non-UTF-8 RawBackup saves raw bytes in staging and logs CONFLICT.
    let bin = s.dir.join("blob.bin");
    s.core.handle(Ev::RawBackup { path: bin.clone(), stamp: (999, 1_000_000_001, 6), data: Some(vec![0xff, 0xfe, 1, 2, 3, 4]), reason: "non-utf8 write before admit" });
    let log = fs::read_to_string(s.dir.join(".git/swarmd/log")).unwrap();
    assert!(log.contains("CONFLICT code.rs unbalanced snapshot, kept "));
    assert!(log.contains("CONFLICT blob.bin non-utf8 write before admit, kept "));
}

/// Two threads of one process (writer from an older read, reader with a newer read) produce a
/// `SharedSnapshot` with empty lineage. If `infer` picks the wrong base and the merge would remove
/// any line from `head`, it must keep the snapshot aside instead of deleting from `head`.
#[test]
fn shared_snapshot_never_deletes_from_head() {
    let base: String = (0..10).map(|i| format!("line {i}\n")).collect();
    let mut s = sim("shared-snap-nodel", &base, 1, -1);
    let f = s.file.clone();
    let s0 = stamp_of(&fs::metadata(&f).unwrap());
    let proc1: crate::daemon::Line = Arc::new([100]);
    let peer: crate::daemon::Line = Arc::new([200]);

    // Writer thread (in process 100) reads V0.
    s.core.handle(Ev::Opened { who: proc1.clone(), stamp: s0, path: Some(f.clone()), again: false });
    // Peer saves V1 adding PEER_LINE.
    let v1 = base.replace("line 7\n", "line 7\nPEER_LINE\n");
    fs::write(&f, &v1).unwrap();
    let h1 = File::open(&f).unwrap();
    let (s1, b1) = slurp(&h1).unwrap();
    s.core.handle(Ev::Closed { path: f.clone(), tid: 200, who: peer, since: s.now, opened: Some(s0), stamp: s1, body: b1, pin: h1, mode: CloseMode::Normal, reclosed: false, open: 0 });
    assert_eq!(fs::read_to_string(&f).unwrap(), v1);

    // Advance past `recent` so V0 is no longer recent; reader thread (same process 100) opens V1.
    s.now += Duration::from_secs(3);
    s.core.now = s.now;
    s.core.at = s.now;
    s.core.handle(Ev::Opened { who: proc1, stamp: s1, path: Some(f.clone()), again: false });

    // Writer writes from V0 (missing PEER_LINE) and pauses -> ambiguous SharedSnapshot (who=[]).
    let snap = base.replace("line 2\n", "line 2\nEDIT1\n");
    fs::write(&f, &snap).unwrap();
    let hs = File::open(&f).unwrap();
    let (ss, bs) = slurp(&hs).unwrap();
    s.core.handle(Ev::Closed { path: f.clone(), tid: 0, who: Arc::new([]), since: s.now, opened: None, stamp: ss, body: bs, pin: hs, mode: CloseMode::SharedSnapshot, reclosed: true, open: 0 });

    // PEER_LINE must survive on disk; snapshot kept aside with CONFLICT.
    let after = fs::read_to_string(&f).unwrap();
    assert!(after.contains("PEER_LINE\n"), "PEER_LINE deleted: {after}");
    assert_eq!(after, v1);
    let log = fs::read_to_string(s.dir.join(".git/swarmd/log")).unwrap();
    assert!(log.contains("CONFLICT list.txt"), "expected CONFLICT in log: {log}");

    // Pure addition on a SharedSnapshot (keeps every line of head) is still allowed.
    let add_only = v1.replace("line 3\n", "line 3\nADD_ONLY\n");
    fs::write(&f, &add_only).unwrap();
    let ha = File::open(&f).unwrap();
    let (sa, ba) = slurp(&ha).unwrap();
    s.core.handle(Ev::Closed { path: f.clone(), tid: 0, who: Arc::new([]), since: s.now, opened: None, stamp: sa, body: ba, pin: ha, mode: CloseMode::SharedSnapshot, reclosed: true, open: 0 });
    assert_eq!(fs::read_to_string(&f).unwrap(), add_only);
}

/// When a mid-open half-snapshot is completed or kept aside, its raw text must remain known under
/// its stamp (unpublished) so a writer let in next via `r+` that reads the half text gets that
/// half text as its base instead of deleting the unseen tail.
#[test]
fn rplus_reading_half_snapshot_preserves_tail() {
    let base: String = (0..40).map(|i| format!("line {i}\n")).collect();
    let mut s = sim("rplus-half", &base, 1, -1);
    let f = s.file.clone();
    let s0 = stamp_of(&fs::metadata(&f).unwrap());
    let (p1, p2): (crate::daemon::Line, crate::daemon::Line) = (Arc::new([101]), Arc::new([102]));
    s.core.handle(Ev::Opened { who: p1.clone(), stamp: s0, path: Some(f.clone()), again: false });

    // W1 writes only lines 0..20 (with EDIT1) and pauses -> Snapshot completed to 40+EDIT1.
    let half = (0..20).map(|i| format!("line {i}\n")).collect::<String>().replace("line 5\n", "line 5\nEDIT1\n");
    fs::write(&f, &half).unwrap();
    let h_half = File::open(&f).unwrap();
    let (s_half, b_half) = slurp(&h_half).unwrap();
    s.core.handle(Ev::Closed { path: f.clone(), tid: 101, who: p1, since: s.now, opened: Some(s0), stamp: s_half, body: b_half, pin: h_half, mode: CloseMode::Snapshot, reclosed: false, open: 0 });

    // W2 opens r+ at `s_half` (reads the half text), adds EDIT2 at line 10, writes back.
    s.core.handle(Ev::Opened { who: p2.clone(), stamp: s_half, path: Some(f.clone()), again: false });
    let w2_body = half.replace("line 10\n", "line 10\nEDIT2\n");
    let pin2 = File::open(&f).unwrap();
    s.core.handle(Ev::Closed { path: f.clone(), tid: 102, who: p2, since: s.now, opened: Some(s_half), stamp: (s_half.0, s_half.1 + 1_000_000_001, w2_body.len() as u64), body: w2_body.into(), pin: pin2, mode: CloseMode::Normal, reclosed: false, open: 0 });

    let final_txt = fs::read_to_string(&f).unwrap();
    assert!(final_txt.contains("EDIT1\n"), "EDIT1 missing");
    assert!(final_txt.contains("EDIT2\n"), "EDIT2 missing");
    assert!(final_txt.contains("line 39\n"), "tail deleted: {final_txt}");
}

/// (a) Snapshot handled after W2 already wrote and W2's file was displaced:
/// keeping the snapshot behind head must never steal W2's on-disk stamp for head and drop W2's edit.
#[test]
fn snapshot_behind_head_does_not_steal_w2_stamp() {
    let base: String = (0..20).map(|i| format!("line {i}\n")).collect();
    let mut s = sim("snap-w2-stamp", &base, 1, -1);
    let f = s.file.clone();
    let s0 = stamp_of(&fs::metadata(&f).unwrap());
    let (p1, p2): (crate::daemon::Line, crate::daemon::Line) = (Arc::new([101]), Arc::new([102]));
    s.core.handle(Ev::Opened { who: p1.clone(), stamp: s0, path: Some(f.clone()), again: false });
    s.core.handle(Ev::Opened { who: p2.clone(), stamp: s0, path: Some(f.clone()), again: false });

    // W1 wrote an incomplete mid-line half (captured as a snapshot), then BEFORE Core handles that
    // snapshot, W2 wrote EDIT2 to disk (same path, new stamp s2).
    let half = "line 0\nline 1\nCUT_MIDLINE";
    let s_half: crate::Stamp = (s0.0, s0.1 + 1_000_000_001, half.len() as u64);
    let w2_body = base.replace("line 10\n", "line 10\nEDIT2\n");
    fs::write(&f, &w2_body).unwrap();
    let h2 = File::open(&f).unwrap();
    let (s2, b2) = slurp(&h2).unwrap();

    // Core handles W1's kept-aside snapshot while disk already holds W2's stamp `s2`.
    let pin1 = File::open(&f).unwrap();
    s.core.handle(Ev::Closed { path: f.clone(), tid: 101, who: p1, since: s.now, opened: Some(s0), stamp: s_half, body: half.into(), pin: pin1, mode: CloseMode::Snapshot, reclosed: false, open: 0 });

    // W2's inode was displaced by a peer rename before W2's close arrived.
    let tmp = s.dir.join("peer.tmp");
    let p3_body = base.replace("line 2\n", "line 2\nPEER3\n");
    fs::write(&tmp, &p3_body).unwrap();
    fs::rename(&tmp, &f).unwrap();
    s.core.handle(Ev::Moved { from: Some(tmp), to: Some(f.clone()), dir: false });
    let del_path = PathBuf::from(format!("{} (deleted)", f.display()));
    s.core.handle(Ev::Closed { path: del_path, tid: 102, who: p2, since: s.now, opened: Some(s0), stamp: s2, body: b2, pin: h2, mode: CloseMode::Normal, reclosed: false, open: 0 });

    let final_txt = fs::read_to_string(&f).unwrap();
    assert!(final_txt.contains("EDIT2\n"), "W2 edit dropped because snapshot stole W2 stamp: {final_txt}");
    assert!(final_txt.contains("PEER3\n"), "PEER3 missing: {final_txt}");
    assert!(final_txt.contains("line 19\n"), "tail missing: {final_txt}");
}

/// (b) If `put()` fails after remembering a partial snapshot, `head` must stay the whole file,
/// never the half-written snapshot.
#[test]
fn snapshot_put_failure_keeps_head_whole() {
    let base: String = (0..20).map(|i| format!("line {i}\n")).collect();
    let mut s = sim("snap-put-fail", &base, 1, -1);
    let f = s.file.clone();
    let s0 = stamp_of(&fs::metadata(&f).unwrap());
    let p1: crate::daemon::Line = Arc::new([101]);
    s.core.handle(Ev::Opened { who: p1.clone(), stamp: s0, path: Some(f.clone()), again: false });

    // Plant w<next_seq> in staging so `put()`'s `RENAME_NOREPLACE` fails with PUT-FAILED.
    let next_seq = std::process::id() as u64 * 1_000_000 + 1;
    fs::write(s.dir.join(format!(".git/swarmd/w{next_seq}")), "blocker\n").unwrap();

    let half = (0..10).map(|i| format!("line {i}\n")).collect::<String>().replace("line 5\n", "line 5\nEDIT1\n");
    fs::write(&f, &half).unwrap();
    let h1 = File::open(&f).unwrap();
    let (s1, b1) = slurp(&h1).unwrap();
    s.core.handle(Ev::Closed { path: f.clone(), tid: 101, who: p1, since: s.now, opened: Some(s0), stamp: s1, body: b1, pin: h1, mode: CloseMode::Snapshot, reclosed: false, open: 0 });

    let head = s.core.current(&f);
    assert!(head.contains("line 19\n"), "head became half-written snapshot after PUT-FAILED: {head}");
}

/// (c) An unpublished snapshot behind head may only be used as a base for someone who was let in
/// on its stamp or read it — never picked by likeness for an unknown lineage or as an undo.
#[test]
fn unknown_lineage_never_uses_snapshot_as_base() {
    let base: String = (0..20).map(|i| format!("line {i}\n")).collect();
    let mut s = sim("snap-unknown-lin", &base, 1, -1);
    let f = s.file.clone();
    let s0 = stamp_of(&fs::metadata(&f).unwrap());
    let p1: crate::daemon::Line = Arc::new([101]);
    s.core.handle(Ev::Opened { who: p1.clone(), stamp: s0, path: Some(f.clone()), again: false });

    // W1 writes lines 0..10 (half snapshot), remembered behind head.
    let half: String = (0..10).map(|i| format!("line {i}\n")).collect();
    fs::write(&f, &half).unwrap();
    let h1 = File::open(&f).unwrap();
    let (s1, b1) = slurp(&h1).unwrap();
    s.core.handle(Ev::Closed { path: f.clone(), tid: 101, who: p1, since: s.now, opened: Some(s0), stamp: s1, body: b1, pin: h1, mode: CloseMode::Snapshot, reclosed: false, open: 0 });

    // Unknown-lineage writer (never read or opened on s1) saves lines 0..12 + EXTRA, much closer
    // to the 10-line half than to the 20-line head. It must NOT pick the half as its base and
    // double lines 10..12.
    let unk_body = format!("{}EXTRA\n", (0..12).map(|i| format!("line {i}\n")).collect::<String>());
    fs::write(&f, &unk_body).unwrap();
    let hu = File::open(&f).unwrap();
    let (su, bu) = slurp(&hu).unwrap();
    s.core.handle(Ev::Closed { path: f.clone(), tid: 999, who: Arc::new([]), since: s.now, opened: None, stamp: su, body: bu, pin: hu, mode: CloseMode::Normal, reclosed: false, open: 0 });

    let final_txt = fs::read_to_string(&f).unwrap();
    assert_eq!(final_txt.matches("line 10\n").count(), 1, "line 10 doubled: {final_txt}");
    assert_eq!(final_txt.matches("line 11\n").count(), 1, "line 11 doubled: {final_txt}");
    assert!(!final_txt.contains("<<<<"), "unexpected conflict: {final_txt}");
}

/// After history trims down to a single version (whose `upto` is far above its own length),
/// remembering a snapshot behind it must preserve the exact running byte count (`checked()`).
#[test]
fn remember_snapshot_after_trim_preserves_running_bytes() {
    let base: String = (0..20).map(|i| format!("line {i}\n")).collect();
    let mut s = sim("snap-trim-upto", &base, 1, -1);
    let f = s.file.clone();
    // Push 12 versions aged past KEEP so trimming pops earlier versions and shifts `upto`.
    for i in 1..=12 {
        s.now += Duration::from_secs(700);
        s.core.now = s.now;
        s.core.at = s.now;
        let body = format!("{base}extra-{i}\n");
        fs::write(&f, &body).unwrap();
        let h = File::open(&f).unwrap();
        let (st, b) = slurp(&h).unwrap();
        let p: crate::daemon::Line = Arc::new([100 + i]);
        s.core.handle(Ev::Opened { who: p.clone(), stamp: st, path: Some(f.clone()), again: false });
        s.core.handle(Ev::Closed { path: f.clone(), tid: 100 + i, who: p, since: s.now, opened: None, stamp: st, body: b, pin: h, mode: CloseMode::Normal, reclosed: false, open: 0 });
    }
    // Sweep trims history down to 1 version whose `upto` >> `body.len()`.
    s.now += Duration::from_secs(700);
    s.core.now = s.now;
    s.core.at = s.now;
    s.core.sweep();

    // Now remember a half-snapshot behind that sole version, then push another save (which runs
    // `checked()` comparing the running `bytes` formula against the real sum of `q`).
    let s_head = stamp_of(&fs::metadata(&f).unwrap());
    let p1: crate::daemon::Line = Arc::new([500]);
    s.core.handle(Ev::Opened { who: p1.clone(), stamp: s_head, path: Some(f.clone()), again: false });
    let half = "line 0\nline 1\nCUT_MIDLINE";
    let h_pin = File::open(&f).unwrap();
    s.core.handle(Ev::Closed { path: f.clone(), tid: 500, who: p1.clone(), since: s.now, opened: Some(s_head), stamp: (s_head.0, s_head.1 + 1_000_000_001, half.len() as u64), body: half.into(), pin: h_pin, mode: CloseMode::Snapshot, reclosed: false, open: 0 });

    let next_body = format!("{base}extra-12\nafter-snap\n");
    fs::write(&f, &next_body).unwrap();
    let h_next = File::open(&f).unwrap();
    let (s_next, b_next) = slurp(&h_next).unwrap();
    s.core.handle(Ev::Closed { path: f.clone(), tid: 501, who: Arc::new([501]), since: s.now, opened: Some(s_head), stamp: s_next, body: b_next, pin: h_next, mode: CloseMode::Normal, reclosed: false, open: 0 });
    assert_eq!(fs::read_to_string(&f).unwrap(), next_body);
}

/// P reads v1; peers make v2..v5; P opens v5 for writing and the open is reported twice with
/// `again=false`; P closes with v1's text. Because P read v1 and saved nothing since, it has
/// nothing of its own to undo, so all peers' edits (v2..v5) must survive.
#[test]
fn stale_old_text_with_nothing_to_undo_keeps_peer_edits() {
    let mut s = sim("stale-no-undo", FIVE, 1, -1);
    let v1 = s.read(100);
    s.work(0);
    let mut cur = v1.clone();
    for (k, (anchor, tag)) in [
        ("one\n", "PEER2"),
        ("two\n", "PEER3"),
        ("three\n", "PEER4"),
        ("four\n", "PEER5"),
    ].into_iter().enumerate() {
        let pid = 200 + k as i32;
        let _ = s.read(pid);
        cur = cur.replace(anchor, &format!("{anchor}{tag}\n"));
        s.save(pid, &cur, false);
        s.work(0);
    }
    let stamp = stamp_of(&fs::metadata(&s.file).unwrap());
    // Double report with again=false (e.g. call() returned "running" on first report).
    for _ in 0..2 {
        s.send(Ev::Opened { who: Arc::new([100]), stamp, path: Some(s.file.clone()), again: false });
    }
    let since = s.now;
    let mut f = OpenOptions::new().read(true).write(true).truncate(true).open(&s.file).unwrap();
    f.write_all(v1.as_bytes()).unwrap();
    s.close(f, Arc::new([100]), Some(stamp), since);
    s.work(0);
    let final_body = fs::read_to_string(&s.file).unwrap();
    for tag in ["PEER2", "PEER3", "PEER4", "PEER5"] {
        assert!(final_body.contains(&format!("{tag}\n")), "lost {tag}: {final_body:?}");
    }
}

/// 1. A write-only open (`O_WRONLY`/`O_TRUNC`) sends `again=true` and closes with `WRITE_ONLY`,
///    preserving a real prior read of head (so an intentional undo after a real read still works)
///    while never counting as a read on its own.
/// 2. A doubtful second report (`again=true`, `write_only=false`) on a single-PID runtime must never
///    count as proof of a read of head even when the same PID saved head.
#[test]
fn write_only_close_preserves_prior_read_and_doubtful_does_not_read() {
    // Part 1: real prior read of head + write-only save preserves undo after own edit.
    let mut s = sim("wo-preserves", FIVE, 1, -1);
    let v0 = s.read(100);
    s.save(100, &v0.replace("two\n", "two\nMINE\n"), false);
    s.work(0);
    let _v1 = s.read(100); // real read of head
    let stamp = stamp_of(&fs::metadata(&s.file).unwrap());
    // Now open head with O_WRONLY|O_TRUNC (`again=true`) and save `v0` (`write_only=true`).
    s.send(Ev::Opened { who: Arc::new([100]), stamp, path: Some(s.file.clone()), again: true });
    let since = s.now;
    let mut f = OpenOptions::new().read(true).write(true).truncate(true).open(&s.file).unwrap();
    f.write_all(v0.as_bytes()).unwrap();
    let (st, body) = slurp(&f).unwrap();
    s.send(Ev::Closed { path: s.file.clone(), tid: 100, who: Arc::new([100]), since, opened: Some(stamp), stamp: st, body, pin: f, mode: CloseMode::Normal, reclosed: false, open: WRITE_ONLY });
    s.work(0);
    assert_eq!(fs::read_to_string(&s.file).unwrap(), FIVE, "real prior read must survive write_only close");

    // Part 2: single-PID runtime (thread 101 reads v0, thread 102 of same PID 100 saves PEER,
    // thread 101 opens head with a doubtful second report -> again=true, write_only=false):
    // saving v0 must NOT undo PEER.
    let mut s = sim("doubtful-no-read", FIVE, 1, -1);
    let v0 = s.read(100);
    s.work(0);
    let peer_body = v0.replace("two\n", "two\nPEER\n");
    let tmp = s.dir.join("p.tmp");
    let mut pf = OpenOptions::new().create_new(true).read(true).write(true).open(&tmp).unwrap();
    pf.write_all(peer_body.as_bytes()).unwrap();
    let (ps, pb) = slurp(&pf).unwrap();
    s.send(Ev::Closed { path: tmp.clone(), tid: 102, who: Arc::new([100]), since: s.now, opened: None, stamp: ps, body: pb, pin: pf, mode: CloseMode::Normal, reclosed: false, open: 0 });
    fs::rename(&tmp, &s.file).unwrap();
    s.send(Ev::Moved { from: Some(tmp), to: Some(s.file.clone()), dir: false });
    s.work(0);
    let head_stamp = stamp_of(&fs::metadata(&s.file).unwrap());
    // Report 1 (normal O_RDWR): again=false; Report 2 (doubtful): again=true.
    s.send(Ev::Opened { who: Arc::new([100]), stamp: head_stamp, path: Some(s.file.clone()), again: false });
    s.send(Ev::Opened { who: Arc::new([100]), stamp: head_stamp, path: Some(s.file.clone()), again: true });
    let since = s.now;
    let mut f = OpenOptions::new().read(true).write(true).truncate(true).open(&s.file).unwrap();
    f.write_all(v0.as_bytes()).unwrap();
    let (st, body) = slurp(&f).unwrap();
    s.send(Ev::Closed { path: s.file.clone(), tid: 101, who: Arc::new([100]), since, opened: Some(head_stamp), stamp: st, body, pin: f, mode: CloseMode::Normal, reclosed: false, open: 0 });
    s.work(0);
    assert!(fs::read_to_string(&s.file).unwrap().contains("PEER\n"), "doubtful second report must not count as proof of a read");
}

#[test]
fn rescued_known_stamp_after_done_expires_is_noop() {
    let mut s = sim("rescued-after-done", FIVE, 1, -1);
    let v0 = s.read(10);
    s.work(0);
    // Agent 10 saves v1 in place.
    let b1 = v0.replace("one\n", "one\nA1\n");
    let mut f1 = OpenOptions::new().read(true).write(true).truncate(true).open(&s.file).unwrap();
    f1.write_all(b1.as_bytes()).unwrap();
    let (s1, body1) = slurp(&f1).unwrap();
    let pin1a = f1.try_clone().unwrap();
    let pin1b = f1.try_clone().unwrap();
    s.send(Ev::Closed { path: s.file.clone(), tid: 10, who: Arc::new([10]), since: s.now, opened: None, stamp: s1, body: body1.clone(), pin: f1, mode: CloseMode::Normal, reclosed: false, open: 0 });
    s.work(0);
    assert!(fs::read_to_string(&s.file).unwrap().contains("A1\n"));

    // Agent 10 reads v1 and saves v2 in place (adds A2), then reads v2.
    let v1 = s.read(10);
    s.work(0);
    let b2 = v1.replace("five\n", "five\nA2\n");
    let mut f2 = OpenOptions::new().read(true).write(true).truncate(true).open(&s.file).unwrap();
    f2.write_all(b2.as_bytes()).unwrap();
    let (s2, body2) = slurp(&f2).unwrap();
    s.send(Ev::Closed { path: s.file.clone(), tid: 10, who: Arc::new([10]), since: s.now, opened: None, stamp: s2, body: body2, pin: f2, mode: CloseMode::Normal, reclosed: false, open: 0 });
    s.work(0);
    let _v2 = s.read(10);
    s.work(0);
    let after_v2 = fs::read_to_string(&s.file).unwrap();
    assert!(after_v2.contains("A1\n") && after_v2.contains("A2\n"));

    // Advance past Core::done's 60s expiry and sweep.
    s.now += Duration::from_secs(75);
    s.core.now = s.now;
    s.core.at = s.now;
    s.core.sweep();

    // 1. Rescued duplicate close of s1 with empty lineage (who = []).
    s.send(Ev::Closed { path: s.file.clone(), tid: 0, who: Arc::new([]), since: s.now, opened: None, stamp: s1, body: body1.clone(), pin: pin1a, mode: CloseMode::Normal, reclosed: false, open: 0 });
    s.work(0);
    assert_eq!(fs::read_to_string(&s.file).unwrap(), after_v2, "rescued known stamp (empty lineage) after done expired must be a no-op");

    // Expire `done` again so case 2 also exercises the `v.stamps` check rather than `done`.
    s.now += Duration::from_secs(75);
    s.core.now = s.now;
    s.core.at = s.now;
    s.core.sweep();

    // 2. Rescued duplicate close of s1 attributed to agent 10 (who read and saved v2).
    // Without checking v.stamps in Core::save, `undone` treats s1 as an intentional undo of A2!
    s.send(Ev::Closed { path: s.file.clone(), tid: 10, who: Arc::new([10]), since: s.now, opened: None, stamp: s1, body: body1, pin: pin1b, mode: CloseMode::Normal, reclosed: false, open: 0 });
    s.work(0);
    assert_eq!(fs::read_to_string(&s.file).unwrap(), after_v2, "rescued known stamp (known lineage) after done expired must be a no-op");
}

#[test]
fn empty_close_from_displaced_or_deleted_inode_is_ignored() {
    let mut s = sim("empty-displaced", FIVE, 1, -1);
    let _v0 = s.read(10);
    s.work(0);
    let old_file = OpenOptions::new().read(true).write(true).open(&s.file).unwrap();
    let old_stamp = stamp_of(&old_file.metadata().unwrap());

    // Peer replaces `s.file` via rename so `old_file` is now unlinked (deleted).
    let peer = FIVE.replace("two\n", "two\nPEER\n");
    let tmp = s.dir.join("peer.tmp");
    let mut tf = OpenOptions::new().create_new(true).read(true).write(true).open(&tmp).unwrap();
    tf.write_all(peer.as_bytes()).unwrap();
    let (ts, tb) = slurp(&tf).unwrap();
    s.send(Ev::Closed { path: tmp.clone(), tid: 20, who: Arc::new([20]), since: s.now, opened: None, stamp: ts, body: tb, pin: tf, mode: CloseMode::Normal, reclosed: false, open: 0 });
    fs::rename(&tmp, &s.file).unwrap();
    s.send(Ev::Moved { from: Some(tmp), to: Some(s.file.clone()), dir: false });
    s.work(0);
    assert_eq!(fs::read_to_string(&s.file).unwrap(), peer);

    // Now an empty close arrives from the unlinked/deleted old inode.
    old_file.set_len(0).unwrap();
    let (es, eb) = slurp(&old_file).unwrap();
    assert!(eb.is_empty());
    let del_path = PathBuf::from(format!("{} (deleted)", s.file.display()));
    s.send(Ev::Closed { path: del_path, tid: 10, who: Arc::new([10]), since: s.now, opened: Some(old_stamp), stamp: es, body: eb, pin: old_file, mode: CloseMode::Normal, reclosed: false, open: 0 });
    s.work(0);
    assert_eq!(fs::read_to_string(&s.file).unwrap(), peer, "empty close from deleted inode must not empty live file");
    let log = fs::read_to_string(s.dir.join(".git/swarmd/log")).unwrap();
    assert!(log.contains("ignored-empty"), "ignored empty close must be logged: {log}");

    // Conversely, genuinely truncating the live inode on disk (`on_disk == true`) still empties it.
    let live = OpenOptions::new().read(true).write(true).truncate(true).open(&s.file).unwrap();
    let (ls, lb) = slurp(&live).unwrap();
    assert!(lb.is_empty());
    s.send(Ev::Closed { path: s.file.clone(), tid: 30, who: Arc::new([30]), since: s.now, opened: None, stamp: ls, body: lb, pin: live, mode: CloseMode::Normal, reclosed: false, open: 0 });
    s.work(0);
    assert_eq!(fs::read_to_string(&s.file).unwrap(), "", "live in-place empty close must still take effect");
}

#[test]
fn stale_read_in_multi_agent_process_survives_long_gap() {
    let who: crate::daemon::Line = Arc::new([100]);
    for wait_secs in [1u64, 5, 30, 120] {
        let mut s = sim("old-read-gap", FIVE, 1, -1);
        let was = fs::read_to_string(&s.file).unwrap();
        let read = |s: &mut Sim| {
            let stamp = crate::stamp(&s.file).unwrap();
            s.send(Ev::Opened { who: who.clone(), stamp, path: Some(s.file.clone()), again: false });
            s.work(0);
        };
        let save = |s: &mut Sim, tid, text: &str| {
            s.now += Duration::from_millis(5);
            let tmp = s.dir.join(format!("tmp{tid}-{}", s.now.elapsed().as_nanos()));
            let mut f = File::options().read(true).write(true).create_new(true).open(&tmp).unwrap();
            let ino = f.metadata().unwrap().ino();
            drop(s.held.lock().unwrap().push(tmp.clone(), s.now, f.try_clone().unwrap(), ino, usize::MAX));
            f.write_all(text.as_bytes()).unwrap();
            let (stamp, body) = slurp(&f).unwrap();
            s.send(Ev::Closed { path: tmp.clone(), tid, who: who.clone(), since: s.now, opened: None, stamp, body, pin: f, mode: CloseMode::Normal, reclosed: false, open: 0 });
            fs::rename(&tmp, &s.file).unwrap();
            s.send(Ev::Moved { from: Some(tmp), to: Some(s.file.clone()), dir: false });
            s.work(0);
        };
        read(&mut s); // agent A reads V0
        read(&mut s); // agent B reads V0
        save(&mut s, 103, &was.replace("four\n", "four\nB\n")); // agent B saves V1
        s.now += Duration::from_secs(wait_secs);
        read(&mut s); // agent C reads V1 right before A saves
        save(&mut s, 102, &was.replace("one\n", "one\nA\n")); // agent A saves from V0 after wait_secs
        assert_eq!(
            fs::read_to_string(&s.file).unwrap(),
            "one\nA\ntwo\nthree\nfour\nB\nfive\n",
            "lost peer edit after {wait_secs}s gap"
        );
    }
}

#[test]
fn single_thread_async_coroutines_both_reading_v0_keep_both_edits() {
    let who: crate::daemon::Line = Arc::new([500]);
    let mut s = sim("async-coro", FIVE, 1, -1);
    let was = fs::read_to_string(&s.file).unwrap();
    let read = |s: &mut Sim| {
        let stamp = crate::stamp(&s.file).unwrap();
        s.send(Ev::Opened { who: who.clone(), stamp, path: Some(s.file.clone()), again: false });
        s.work(0);
    };
    read(&mut s); // coroutine A reads V0
    read(&mut s); // coroutine B reads V0 (count = 2 on V0)
    s.save_as(500, 500, &was.replace("four\n", "four\nB\n"));
    s.work(0);
    s.now += Duration::from_secs(30);
    read(&mut s); // coroutine B reads V1
    // Coroutine A saves from V0 on the SAME thread (tid 500) 30 s later.
    s.save_as(500, 500, &was.replace("one\n", "one\nA\n"));
    s.work(0);
    assert_eq!(fs::read_to_string(&s.file).unwrap(), "one\nA\ntwo\nthree\nfour\nB\nfive\n");
}

#[test]
fn single_thread_agent_replacing_own_line_fast_and_slow() {
    for gap_ms in [100u64, 5_000, 70_000] {
        let mut s = sim("own-fast-slow", FIVE, 1, -1);
        let mut last = String::new();
        for round in 0..3 {
            s.now += Duration::from_millis(gap_ms);
            let was = s.read(500);
            s.work(0);
            let next = format!("two\nMINE {round}\n");
            let new = if round == 0 { was.replace("two\n", &next) } else { was.replace(&last, &next) };
            s.save(500, &new, round % 2 == 1);
            s.work(0);
            last = next;
        }
        assert_eq!(
            fs::read_to_string(&s.file).unwrap(),
            "one\ntwo\nMINE 2\nthree\nfour\nfive\n",
            "gap={gap_ms}ms"
        );
    }
}

#[test]
fn multi_agent_pool_same_tid_collision_keeps_both_edits() {
    let who: crate::daemon::Line = Arc::new([100]);
    let mut s = sim("pool-same-tid", FIVE, 1, -1);
    let was = fs::read_to_string(&s.file).unwrap();
    let read = |s: &mut Sim| {
        let stamp = crate::stamp(&s.file).unwrap();
        s.send(Ev::Opened { who: who.clone(), stamp, path: Some(s.file.clone()), again: false });
        s.work(0);
    };
    read(&mut s); // agent A reads V0
    read(&mut s); // agent B reads V0
    s.save_as(103, 100, &was.replace("four\n", "four\nB\n"));
    s.work(0);
    s.now += Duration::from_secs(30);
    read(&mut s); // agent C reads V1
    // Agent A happens to close on the exact same pool thread tid 103.
    s.save_as(103, 100, &was.replace("one\n", "one\nA\n"));
    s.work(0);
    assert_eq!(fs::read_to_string(&s.file).unwrap(), "one\nA\ntwo\nthree\nfour\nB\nfive\n");
}

#[test]
fn pool_process_survives_20001_other_pids() {
    let mut s = sim("pool-20k", FIVE, 1, -1);
    // Process 100 saves from two different threads -> established as a pool process.
    let was = s.read(100);
    s.save_as(101, 100, &was.replace("one\n", "one\nINIT1\n"));
    s.work(0);
    let was = s.read(100);
    s.save_as(102, 100, &was.replace("two\n", "two\nINIT2\n"));
    s.work(0);

    // 20,001 short-lived tool processes save files (exceeds the 20,000 cap).
    for pid in 10_000..30_001i32 {
        s.core.note_proc_tid(pid, pid);
    }

    // Now on a fresh file, process 100 reads V0 once (shared/cached read), and two agents
    // of process 100 happen to close on the exact same pool thread tid 103.
    let f2 = s.dir.join("fresh.txt");
    s.write("fresh.txt", 9001, FIVE);
    s.work(0);
    s.file = f2.clone();
    let v0 = s.read(100);
    s.save_as(103, 100, &v0.replace("four\n", "four\nB\n"));
    s.work(0);
    s.now += Duration::from_secs(10);
    s.read(100);
    s.save_as(103, 100, &v0.replace("one\n", "one\nA\n"));
    s.work(0);
    assert_eq!(fs::read_to_string(&f2).unwrap(), "one\nA\ntwo\nthree\nfour\nB\nfive\n");
}

#[test]
fn pool_agent_replacing_own_line_after_5s_and_30s_is_clean() {
    for gap_s in [5u64, 30] {
        // Case 1: fresh multi-thread process (1 open per read, samples < 8).
        let mut s = sim("ki7-pool-fresh", FIVE, 1, -1);
        let was = s.read(100);
        s.now += Duration::from_millis(5);
        s.save_as(101, 100, &was.replace("two\n", "two\nMINE 0\n"));
        s.work(0);

        s.now += Duration::from_secs(gap_s);
        let was = s.read(100);
        s.now += Duration::from_millis(5);
        s.save_as(102, 100, &was.replace("MINE 0\n", "MINE 1\n"));
        s.work(0);

        s.now += Duration::from_secs(gap_s);
        let was = s.read(100);
        s.now += Duration::from_millis(5);
        s.save_as(103, 100, &was.replace("MINE 1\n", "MINE 2\n"));
        s.work(0);

        assert_eq!(
            fs::read_to_string(&s.file).unwrap(),
            "one\ntwo\nMINE 2\nthree\nfour\nfive\n",
            "ki7-pool fresh should be clean at {gap_s}s"
        );

        // Case 2: warmed-up Claude-like pool (10 quick saves on another file, then double-open
        // before saving so rc=2 > uses=1): learned 2 s window still keeps ki7-pool clean.
        let mut s = sim("ki7-pool-warm", FIVE, 1, -1);
        let side = s.dir.join("side.txt");
        s.write("side.txt", 9000, "top\n");
        s.work(0);
        let main_f = s.file.clone();
        s.file = side;
        for k in 0..10 {
            let w = s.read(100);
            s.now += Duration::from_millis(20);
            s.save_as(101 + (k % 4), 100, &format!("{w}s{k}\n"));
            s.work(0);
        }
        s.file = main_f;
        let was = s.read(100);
        let _ = s.read(100); // extra O_RDONLY open like Claude Code
        s.now += Duration::from_millis(20);
        s.save_as(101, 100, &was.replace("two\n", "two\nMINE 0\n"));
        s.work(0);

        s.now += Duration::from_secs(gap_s);
        let was = s.read(100);
        let _ = s.read(100);
        s.now += Duration::from_millis(20);
        s.save_as(102, 100, &was.replace("MINE 0\n", "MINE 1\n"));
        s.work(0);

        assert_eq!(
            fs::read_to_string(&s.file).unwrap(),
            "one\ntwo\nMINE 1\nthree\nfour\nfive\n",
            "ki7-pool warmed double-open should be clean at {gap_s}s"
        );
    }
}

#[test]
fn pool_sudden_queue_after_200_quick_saves_keeps_same_spot_edit() {
    let mut s = sim("sudden-queue", FIVE, 1, -1);
    let qfile = s.dir.join("quick.txt");
    s.write("quick.txt", 9000, "top\n");
    s.work(0);
    let main_file = s.file.clone();
    s.file = qfile;
    // 200 quick saves (5 ms gap, 2 ms temp close) across pool threads 101..108.
    for k in 0..200 {
        let was = s.read(100);
        s.now += Duration::from_millis(5);
        let tid = 101 + (k % 8);
        s.save_as(tid, 100, &format!("{was}q{k}\n"));
        s.work(0);
    }
    s.file = main_file;
    // Suddenly a pool queue builds up: two agents read V0, agent B saves +B at line 2 with
    // temp-file open-to-close delay = 600 ms, agent C reads V1, and 4 s later agent A saves +A
    // at the EXACT SAME SPOT (line 2) with temp-file open-to-close delay = 600 ms.
    let v0 = s.read(100);
    s.read(100);
    let save_queued = |s: &mut Sim, tid: i32, text: &str, queue_ms: u64| {
        let born = s.now;
        let tmp = s.dir.join(format!("qtmp-{tid}-{}", born.elapsed().as_nanos()));
        let mut f = File::options().read(true).write(true).create_new(true).open(&tmp).unwrap();
        let ino = f.metadata().unwrap().ino();
        drop(s.held.lock().unwrap().push(tmp.clone(), born, f.try_clone().unwrap(), ino, usize::MAX));
        f.write_all(text.as_bytes()).unwrap();
        let (stamp, body) = slurp(&f).unwrap();
        s.now += Duration::from_millis(queue_ms);
        s.send(Ev::Closed {
            path: tmp.clone(), tid, who: Arc::new([100]), since: born,
            opened: None, stamp, body, pin: f, mode: CloseMode::Normal, reclosed: false, open: 0,
        });
        fs::rename(&tmp, &s.file).unwrap();
        s.send(Ev::Moved { from: Some(tmp), to: Some(s.file.clone()), dir: false });
        s.work(0);
    };
    save_queued(&mut s, 101, &v0.replace("two\n", "two\nB\n"), 600);
    s.now += Duration::from_secs(3);
    s.read(100); // agent C reads V1 right before A saves
    s.now += Duration::from_secs(1);
    save_queued(&mut s, 102, &v0.replace("two\n", "two\nA\n"), 600);
    let body = fs::read_to_string(&s.file).unwrap();
    assert!(body.contains("A\n") && body.contains("B\n"), "same-spot edit lost under sudden queue: {body:?}");
}

#[test]
fn daemon_behind_backlog_widens_window_before_first_save() {
    // 1. Calibrated fast multi-thread pool (20 quick saves -> learned 2 s window), then swarmd
    //    falls 6 s behind before merging the first backlog save (same-spot collision with 4 s gap).
    let mut s = sim("behind-pool", FIVE, 1, -1);
    let qfile = s.dir.join("quick.txt");
    s.write("quick.txt", 9000, "top\n");
    s.work(0);
    let main_file = s.file.clone();
    s.file = qfile;
    for k in 0..20 {
        let was = s.read(100);
        s.now += Duration::from_millis(5);
        s.save_as(101 + (k % 4), 100, &format!("{was}q{k}\n"));
        s.work(0);
    }
    s.file = main_file;
    let v0 = s.read(100);
    s.read(100);
    s.now += Duration::from_millis(5);
    s.save_as(101, 100, &v0.replace("two\n", "two\nB\n"));
    s.work(0);
    s.now += Duration::from_secs(4);
    let _ = s.read(100); // another thread reads V1
    // Agent A began saving at t_began (4 s after reading V0), temp close took 2 ms,
    // and Core only processes the event 6 s later (self.now - began = 6 s).
    let began = s.now;
    let tmp = s.dir.join("backlog-a.tmp");
    let mut f = File::options().read(true).write(true).create_new(true).open(&tmp).unwrap();
    let ino = f.metadata().unwrap().ino();
    drop(s.held.lock().unwrap().push(tmp.clone(), began, f.try_clone().unwrap(), ino, usize::MAX));
    f.write_all(v0.replace("two\n", "two\nA\n").as_bytes()).unwrap();
    let (stamp, body) = slurp(&f).unwrap();
    s.now += Duration::from_secs(6);
    s.send(Ev::Closed {
        path: tmp.clone(), tid: 102, who: Arc::new([100]), since: began,
        opened: None, stamp, body, pin: f, mode: CloseMode::Normal, reclosed: false, open: 0,
    });
    fs::rename(&tmp, &s.file).unwrap();
    s.send(Ev::Moved { from: Some(tmp), to: Some(s.file.clone()), dir: false });
    s.work(0);
    let body = fs::read_to_string(&s.file).unwrap();
    assert!(body.contains("A\n") && body.contains("B\n"), "backlog save lost peer edit: {body:?}");

    // 2. Empty-lineage rescued close (who = []) arriving 6 s behind after V0 was retired > 2 s
    //    before `began`: `behind` updates `jam` before `lately()` runs so V0 stays a candidate.
    let mut s = sim("behind-unknown", FIVE, 1, -1);
    let v0 = fs::read_to_string(&s.file).unwrap();
    s.save_as(200, 200, &v0.replace("four\n", "four\nP1\n"));
    s.work(0);
    s.now += Duration::from_secs(3); // V0 is now retired 3 s (> 2 s MOVE_WINDOW) ago
    let began = s.now;
    let tmp = s.dir.join("rescued-unknown.tmp");
    let mut f = File::options().read(true).write(true).create_new(true).open(&tmp).unwrap();
    let ino = f.metadata().unwrap().ino();
    drop(s.held.lock().unwrap().push(tmp.clone(), began, f.try_clone().unwrap(), ino, usize::MAX));
    f.write_all(v0.replace("one\n", "one\nR1\n").as_bytes()).unwrap();
    let (stamp, body) = slurp(&f).unwrap();
    s.now += Duration::from_secs(6); // daemon is 6 s behind when merging the rescued close
    s.send(Ev::Closed {
        path: tmp.clone(), tid: 0, who: Arc::new([]), since: began,
        opened: None, stamp, body, pin: f, mode: CloseMode::Normal, reclosed: false, open: 0,
    });
    fs::rename(&tmp, &s.file).unwrap();
    s.send(Ev::Moved { from: Some(tmp), to: Some(s.file.clone()), dir: false });
    s.work(0);
    let body = fs::read_to_string(&s.file).unwrap();
    assert!(body.contains("P1\n") && body.contains("R1\n"), "rescued empty-lineage backlog save lost edit: {body:?}");
}

#[test]
fn slow_process_gap_factor_protects_variance() {
    // A slow process makes one certain 3 s save on its own file, then two agents edit the same
    // spot on a shared file with a 9 s think gap (3x the observed 3 s max). GAP_FACTOR = 4
    // widens the window to 12 s > 9 s so the peer's edit survives (fails with GAP_FACTOR <= 2).
    let mut s = sim("slow-factor", FIVE, 1, -1);
    let own = s.dir.join("own.txt");
    s.write("own.txt", 9000, "top\n");
    s.work(0);
    let shared = s.file.clone();
    s.file = own;
    let w = s.read(100);
    s.now += Duration::from_secs(3);
    s.save_as(101, 100, &format!("{w}x\n"));
    s.work(0);

    s.file = shared;
    let v0 = s.read(100);
    s.read(100);
    s.now += Duration::from_secs(3);
    s.save_as(102, 100, &v0.replace("two\n", "two\nB\n"));
    s.work(0);
    s.now += Duration::from_secs(5);
    let _ = s.read(100); // another thread reads V1
    s.now += Duration::from_secs(1); // total gap from V0 = 9 s (< 4 * 3 s = 12 s)
    s.save_as(103, 100, &v0.replace("two\n", "two\nA\n"));
    s.work(0);
    let body = fs::read_to_string(&s.file).unwrap();
    assert!(body.contains("A\n") && body.contains("B\n"), "9 s edit lost under 3 s slow process: {body:?}");
}

#[test]
fn lead_async_b_saves_twice() {
    let who: crate::daemon::Line = Arc::new([500]);
    for gap_ms in [50u64, 500, 5_000] {
        for reread in [true, false] {
            let mut s = sim("lead-async", FIVE, 1, -1);
            let was = fs::read_to_string(&s.file).unwrap();
            let read = |s: &mut Sim| {
                let stamp = crate::stamp(&s.file).unwrap();
                s.send(Ev::Opened { who: who.clone(), stamp, path: Some(s.file.clone()), again: false });
                s.work(0);
            };
            read(&mut s); // agent A reads V0
            read(&mut s); // agent B reads V0
            s.save_as(500, 500, &was.replace("four\n", "four\nB1\n"));
            s.work(0);
            s.now += Duration::from_millis(gap_ms);
            if reread { read(&mut s); } // B reads its own V1
            let v1 = fs::read_to_string(&s.file).unwrap();
            s.save_as(500, 500, &v1.replace("five\n", "five\nB2\n"));
            s.work(0);
            s.now += Duration::from_millis(gap_ms);
            s.save_as(500, 500, &was.replace("one\n", "one\nA\n")); // A, still from V0
            s.work(0);
            let body = fs::read_to_string(&s.file).unwrap();
            assert!(
                body.contains("A\n") && body.contains("B1\n") && body.contains("B2\n"),
                "gap={gap_ms} reread={reread} lost edit: {body:?}"
            );
        }
    }
}

/// The same run twice: once every read stays on record, once those of ended commands are folded.
/// Agents 2.. read and save themselves, through a command, or through a command's child, from
/// what they read seconds or many minutes ago, while checks read everything all the time.
/// After every save both must have the same file.
#[test]
fn folding_reads_of_ended_commands_changes_nothing() {
    let (mut most, mut least, mut saves) = (0, 0, 0);
    for seed in 0..env("FOLD_SEEDS", 60) {
        let text: String = (0..12).map(|i| format!("top {i}\nbody {i}\nend {i}\n\n")).collect();
        let mut two = [sim("fold-off", &text, seed, -1), sim("fold-on", &text, seed, -1)];
        two[1].core.always_fold(|pid| pid < 100);
        let agents = 2 + seed as usize % 4;
        let mut r = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let (mut next, mut known, mut mine) = (1000, vec![None::<String>; agents], vec![Vec::<String>::new(); agents]);
        for step in 0..70 {
            let a = r.below(agents);
            let me = 2 + a as i32;
            next += 3;
            let line: crate::daemon::Line = match r.below(4) { 0 | 1 => Arc::new([me, 1]), 2 => Arc::new([next, me, 1]), _ => Arc::new([next + 1, next, me, 1]) };
            let dt = Duration::from_millis([5, 80, 900, 7_000, 25_000, 70_000, 200_000][r.below(7)]);
            let (what, checks, at) = (r.below(10), 5 + r.below(40), r.below(12));
            let own = mine[a].last().cloned().filter(|_| r.below(3) == 0);
            // Taking out what someone added looks like never having seen it: only the reads tell.
            let cut = r.below(2) == 0;
            let mut new = None;
            for (k, s) in two.iter_mut().enumerate() {
                s.now += dt;
                s.core.now = s.now;
                s.core.at = s.now;
                s.core.sweep();
                let stamp = stamp_of(&fs::metadata(&s.file).unwrap());
                let open = |s: &mut Sim, who: crate::daemon::Line| s.send(Ev::Opened { who, stamp, path: Some(s.file.clone()), again: false });
                if what < 4 {
                    // `npm run check` of some agent: a shell, npm, and the program that reads.
                    for c in 0..checks as i32 { open(s, Arc::new([next + 10 + 3 * c, next + 11 + 3 * c, 2 + (me + c) % agents as i32, 1])) }
                } else if what < 7 || known[a].is_none() {
                    open(s, line.clone());
                    if k == 1 { known[a] = Some(fs::read_to_string(&s.file).unwrap()) }
                } else {
                    let was = known[a].as_ref().unwrap();
                    let theirs = was.lines().filter(|l| l.starts_with('A')).max_by_key(|l| l.split('S').nth(1).unwrap().trim_end_matches('x').parse::<u32>().unwrap());
                    let text = match &own {
                        _ if cut && theirs.is_some() => was.replace(&format!("{}\n", theirs.unwrap()), ""),
                        Some(l) if was.contains(l) => was.replace(l, &format!("{}x\n", l.trim_end())),
                        _ => was.replace(&format!("body {at}\n"), &format!("body {at}\nA{a} S{step}\n")),
                    };
                    let tmp = s.dir.join(format!("t{step}"));
                    let mut f = File::options().read(true).write(true).create_new(true).open(&tmp).unwrap();
                    drop(s.held.lock().unwrap().push(tmp.clone(), s.now, f.try_clone().unwrap(), f.metadata().unwrap().ino(), usize::MAX));
                    f.write_all(text.as_bytes()).unwrap();
                    let now = s.now;
                    s.close(f, line.clone(), None, now);
                    s.rename(&format!("t{step}"));
                    new = Some(text);
                }
                s.work(0);
            }
            next += 3 * 50;
            if let Some(text) = new {
                saves += 1;
                if cut { }
                else if let Some(l) = own.filter(|l| known[a].as_ref().unwrap().contains(l)) { *mine[a].last_mut().unwrap() = format!("{}x\n", l.trim_end()) }
                else { mine[a].push(format!("A{a} S{step}\n")) }
                // Often it goes on from what it wrote, not from what is there now.
                known[a] = (r.below(3) > 0).then_some(text);
            }
            let [x, y] = two.each_ref().map(|s| fs::read_to_string(&s.file).unwrap());
            assert_eq!(x, y, "seed {seed} step {step}: folding changed the outcome");
        }
        (most, least) = (most + two[0].core.readers(), least + two[1].core.readers());
    }
    assert!(saves > 300 && least * 2 < most, "folded too little to tell: {most} reads, {least} after folding, {saves} saves");
}

/// A command that just ended may have a save on its way to us, so its reads stay its own for a
/// minute. Then those of all 50 become one, and those of one that still runs stay.
#[test]
fn reads_of_a_command_that_just_ended_stay_its_own() {
    let mut s = sim("fold-when", "one\n", 1, -1);
    s.core.always_fold(|pid| pid < 100 || pid == 1049);
    let stamp = stamp_of(&fs::metadata(&s.file).unwrap());
    for pid in 1000..1050 { s.send(Ev::Opened { who: Arc::new([pid, 2, 1]), stamp, path: Some(s.file.clone()), again: false }) }
    s.work(0);
    let mut at = |secs: u64| {
        for _ in 0..secs / 5 {
            s.now += Duration::from_secs(5);
            (s.core.now, s.core.at) = (s.now, s.now);
            s.core.sweep();
        }
        s.core.readers()
    };
    assert_eq!(at(60), 50);
    assert_eq!(at(40), 2);
}

/// Randomized multi-agent model for single-process read-candidate rules:
/// 1 process, 1..=3 threads, 2..=5 agents, 0..=3 versions behind, adds marked lines or replaces
/// own earlier lines, gaps 10 ms..60 s, double reads and reads without saving.
#[test]
fn random_old_reads_model() {
    use std::collections::{HashMap, HashSet};
    let seeds_per_mode: usize = std::env::var("RAND_SEEDS").ok().and_then(|s| s.parse().ok()).unwrap_or(200);
    // Use release-path infer speed when sweeping thousands of seeds via RAND_SEEDS.
    let unchecked_sweep = seeds_per_mode > 400;
    let prev_unchecked = crate::daemon::UNCHECKED.swap(unchecked_sweep, std::sync::atomic::Ordering::Relaxed);

    #[derive(Clone, Copy)]
    enum Mode { General, PoolQuick, PoolSlow, PoolSudden, SlowBusy, SingleAdversarial }

    let section_doc = || -> String {
        (0..10).map(|i| format!("// sec {i} top\n// sec {i} body\n// sec {i} end\n\n")).collect()
    };

    let run_mode = |label: &str, mode: Mode, count: usize| {
        let mut total_saves = 0usize;
        let mut lost_peer = 0usize;
        let mut own_replacements = 0usize;
        let mut own_stayed = 0usize;
        let mut wrong_base = 0usize;
        let mut wrong_base_then_loss = 0usize;
        let mut first_loss: Option<String> = None;

        for seed in 0..count {
            let mut rng = crate::load::Rng(0xCAFE_BABEu64 ^ ((seed as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15)));
            let n_threads = match mode {
                Mode::General => 1 + rng.below(3), // 1..=3
                Mode::SingleAdversarial => 1,
                _ => 3,
            };
            let n_agents = match mode {
                Mode::General | Mode::PoolSlow | Mode::PoolSudden | Mode::SlowBusy | Mode::SingleAdversarial => 2 + rng.below(4), // 2..=5
                Mode::PoolQuick => 2 + rng.below(3), // 2..=4
            };
            let opens_per_look = match mode {
                Mode::General | Mode::PoolQuick | Mode::PoolSlow | Mode::PoolSudden | Mode::SlowBusy => 1 + rng.below(3), // 1..=3
                Mode::SingleAdversarial => 1,
            };
            let mut s = sim("rand-or", &section_doc(), 1, -1);
            let who: crate::daemon::Line = Arc::new([500]);
            let read_head = |s: &mut Sim| -> (u64, String) {
                let stamp = crate::stamp(&s.file).unwrap();
                let id = s.core.head_id(&s.file);
                let txt = fs::read_to_string(&s.file).unwrap();
                for _ in 0..opens_per_look {
                    s.send(Ev::Opened { who: who.clone(), stamp, path: Some(s.file.clone()), again: false });
                }
                s.work(0);
                (id, txt)
            };
            let mut save_seq = 0u64;
            let mut do_save = |s: &mut Sim, tid: i32, text: &str, queue_ms: u64| {
                save_seq += 1;
                let born = s.now;
                let tmp = s.dir.join(format!("rtmp-{save_seq}"));
                let mut f = File::options().read(true).write(true).create_new(true).open(&tmp).unwrap();
                let ino = f.metadata().unwrap().ino();
                drop(s.held.lock().unwrap().push(tmp.clone(), born, f.try_clone().unwrap(), ino, usize::MAX));
                f.write_all(text.as_bytes()).unwrap();
                let (stamp, body) = slurp(&f).unwrap();
                s.now += Duration::from_millis(queue_ms);
                s.send(Ev::Closed {
                    path: tmp.clone(), tid, who: who.clone(), since: born,
                    opened: None, stamp, body, pin: f, mode: CloseMode::Normal, reclosed: false, open: 0,
                });
                fs::rename(&tmp, &s.file).unwrap();
                s.send(Ev::Moved { from: Some(tmp), to: Some(s.file.clone()), dir: false });
                s.work(0);
            };

            // For PoolSudden, warm up the process with 20 quick saves on a side file first.
            if matches!(mode, Mode::PoolSudden) {
                let main_f = s.file.clone();
                let qf = s.dir.join("warmup.txt");
                s.write("warmup.txt", 9000, "top\n");
                s.work(0);
                s.file = qf;
                for k in 0..20 {
                    let (_, txt) = read_head(&mut s);
                    s.now += Duration::from_millis(5 + rng.below(45) as u64);
                    let tid = 500 + (k % n_threads) as i32;
                    do_save(&mut s, tid, &format!("{txt}w{k}\n"), 2);
                }
                s.file = main_f;
            }

            // Track each agent's buffered (version_id, version_seq, text) and own lines.
            let mut ver_seq = 0usize;
            let mut bufs: Vec<Option<(u64, usize, String)>> = vec![None; n_agents];
            let mut agent_lines: Vec<Vec<String>> = vec![vec![]; n_agents];
            let mut live_by_agent: HashMap<String, usize> = HashMap::new();
            let mut history_texts: Vec<String> = vec![fs::read_to_string(&s.file).unwrap()];
            let mut seed_had_wrong_base = false;
            let mut next_tag = 0usize;

            // Initial reads by a subset of agents.
            for slot in bufs.iter_mut().take(n_agents) {
                if rng.below(3) != 0 {
                    let (id, txt) = read_head(&mut s);
                    *slot = Some((id, ver_seq, txt));
                    if rng.below(4) == 0 {
                        // Double read.
                        let _ = read_head(&mut s);
                    }
                }
            }

            let gaps_general = [10u64, 50, 200, 800, 1_500, 3_000, 10_000, 30_000, 60_000];
            let steps = 14;
            for _ in 0..steps {
                let a = rng.below(n_agents);
                let action = rng.below(10);
                // Advance time according to mode.
                let dt_ms = match mode {
                    Mode::General | Mode::SingleAdversarial => gaps_general[rng.below(gaps_general.len())],
                    // Quick-save pool: 5..30 s idle pauses between turns (when no agent holds an
                    // open read in flight), and 5..100 ms read-to-save gaps during active edits.
                    Mode::PoolQuick => if bufs.iter().all(|b| b.is_none()) { 5_000 + rng.below(25_000) as u64 } else { 5 + rng.below(95) as u64 },
                    Mode::PoolSlow => 3_000 + rng.below(27_000) as u64,
                    Mode::PoolSudden => 3_000 + rng.below(7_000) as u64,
                    Mode::SlowBusy => 5_000 + rng.below(5_000) as u64,
                };
                if matches!(mode, Mode::SlowBusy) {
                    // Busy reader opens the current file every 500 ms during the slow think, so
                    // `latest_at` on head is always fresh even though the saving agent thought 5-10 s.
                    let ticks = (dt_ms / 500).max(1);
                    let step_ms = dt_ms / ticks;
                    for _ in 0..ticks {
                        s.now += Duration::from_millis(step_ms);
                        let _ = read_head(&mut s);
                    }
                } else {
                    s.now += Duration::from_millis(dt_ms);
                }

                // Read (possibly twice, or read without saving).
                if action < 4 || bufs[a].is_none() {
                    let (id, txt) = read_head(&mut s);
                    bufs[a] = Some((id, ver_seq, txt));
                    if rng.below(4) == 0 {
                        let _ = read_head(&mut s);
                    }
                    continue;
                }

                // Only save when 0..=3 versions behind head (per spec); otherwise re-read.
                let (true_base, read_ver, ref text) = *bufs[a].as_ref().unwrap();
                if ver_seq.saturating_sub(read_ver) > 3 {
                    let (id, txt) = read_head(&mut s);
                    bufs[a] = Some((id, ver_seq, txt));
                    continue;
                }

                // Decide: replace one of agent `a`'s own lines (if present in `text`) or add a new line.
                let replaceable = agent_lines[a].iter().rev().find(|l| text.contains(l.as_str())).cloned();
                let do_revert = matches!(mode, Mode::SingleAdversarial) && history_texts.len() >= 2 && rng.below(7) == 0;
                let do_dup_line = matches!(mode, Mode::SingleAdversarial) && !do_revert && rng.below(4) == 0;
                let do_replace = !do_revert && !do_dup_line && replaceable.is_some() && rng.below(3) == 0;
                next_tag += 1;
                let new_tag = if do_dup_line {
                    "// SHARED-DUP-LINE\n".to_string()
                } else {
                    format!("// A{a}-{next_tag}\n")
                };
                let (new_text, replaced_old, track_tag) = if do_revert {
                    let old_idx = rng.below(history_texts.len() - 1);
                    (history_texts[old_idx].clone(), None, false)
                } else if do_replace {
                    let old_ln = replaceable.unwrap();
                    (text.replacen(&old_ln, &new_tag, 1), Some(old_ln), true)
                } else {
                    // General gives each agent its own section; pool modes also exercise 20%
                    // same-spot collisions in shared section 0 (50% in SlowBusy).
                    let sec = if do_dup_line
                        || matches!(mode, Mode::SlowBusy) && rng.below(2) == 0
                        || matches!(mode, Mode::PoolQuick | Mode::PoolSlow | Mode::PoolSudden) && rng.below(5) == 0
                    {
                        0
                    } else {
                        1 + a
                    };
                    let anchor = format!("// sec {sec} body\n");
                    (text.replacen(&anchor, &format!("{anchor}{new_tag}"), 1), None, !do_dup_line)
                };

                let tid = 500 + rng.below(n_threads) as i32;
                let queue_ms = match mode {
                    Mode::PoolSudden => 400 + rng.below(400) as u64,
                    Mode::PoolSlow => 200 + rng.below(400) as u64,
                    _ => 2,
                };
                do_save(&mut s, tid, &new_text, queue_ms);
                ver_seq += 1;
                total_saves += 1;
                bufs[a] = None;

                let chosen_base = s.core.last_saved_base(&s.file);
                let prev_had_wrong = seed_had_wrong_base;
                if !do_revert && chosen_base != true_base {
                    wrong_base += 1;
                    seed_had_wrong_base = true;
                }

                let on_disk = fs::read_to_string(&s.file).unwrap();
                history_texts.push(on_disk.clone());
                if do_revert {
                    // Explicit revert resets expected live lines to what is on disk after revert.
                    live_by_agent.retain(|ln, _| on_disk.contains(ln.as_str()));
                    for v in &mut agent_lines {
                        v.retain(|ln| on_disk.contains(ln.as_str()));
                    }
                    continue;
                }
                if let Some(ref old_ln) = replaced_old {
                    own_replacements += 1;
                    live_by_agent.remove(old_ln);
                    agent_lines[a].retain(|x| x != old_ln);
                    if on_disk.contains(old_ln.as_str()) {
                        own_stayed += 1;
                    }
                }
                if track_tag {
                    live_by_agent.insert(new_tag.clone(), a);
                    agent_lines[a].push(new_tag);
                }

                // Check every live line (peer AND unreplaced own) is still on disk.
                let mut missing_now: HashSet<String> = HashSet::new();
                for ln in live_by_agent.keys() {
                    if !on_disk.contains(ln.as_str()) {
                        missing_now.insert(ln.clone());
                    }
                }
                if !missing_now.is_empty() {
                    lost_peer += missing_now.len();
                    if prev_had_wrong {
                        wrong_base_then_loss += 1;
                    }
                    if first_loss.is_none() {
                        first_loss = Some(format!("mode={label} seed={seed} threads={n_threads} agents={n_agents} missing={missing_now:?} true_base={true_base} chosen={chosen_base}"));
                    }
                    // Don't double-count the same lost line on subsequent steps.
                    for ln in missing_now {
                        live_by_agent.remove(&ln);
                    }
                }
            }
        }
        let share = if own_replacements > 0 { 100.0 * own_stayed as f64 / own_replacements as f64 } else { 0.0 };
        eprintln!(
            "MODEL {label:<12} seeds={count} saves={total_saves} lost_peer={lost_peer} own_stayed={own_stayed}/{own_replacements} ({share:.1}%) wrong_base={wrong_base} prior_wrong_then_loss={wrong_base_then_loss}"
        );
        if !matches!(mode, Mode::SingleAdversarial) {
            if let Some(msg) = first_loss {
                panic!("lost peer edit in random model: {msg}");
            }
        }
    };

    run_mode("general", Mode::General, seeds_per_mode);
    run_mode("pool-quick", Mode::PoolQuick, seeds_per_mode / 2);
    run_mode("pool-slow", Mode::PoolSlow, seeds_per_mode / 2);
    run_mode("pool-sudden", Mode::PoolSudden, seeds_per_mode / 2);
    run_mode("slow-busy", Mode::SlowBusy, seeds_per_mode / 2);
    run_mode("1t-adversar", Mode::SingleAdversarial, seeds_per_mode / 2);

    crate::daemon::UNCHECKED.store(prev_unchecked, std::sync::atomic::Ordering::Relaxed);
}

/// Many agents of one process think 5 to 10 s between reading and saving, and somebody reads the file every
/// 100 ms. Half of them add a line at the same spot. Each line must be there after every save.
#[test]
fn lead_slow_thinkers_busy_readers() {
    let who: crate::daemon::Line = Arc::new([500]);
    let seeds = std::env::var("RAND_SEEDS").ok().and_then(|s| s.parse().ok()).unwrap_or(20u64);
    let prev_unchecked = crate::daemon::UNCHECKED.swap(seeds > 40, std::sync::atomic::Ordering::Relaxed);
    let (mut lost, mut saves, mut wrong, mut first) = (0, 0, 0, String::new());
    for seed in 0..seeds {
        for threads in [1usize, 3] {
            let mut rng = crate::load::Rng(0xBEEF ^ (seed + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15));
            let doc: String = (0..30).map(|i| format!("// sec {i} top\n// sec {i} body\n// sec {i} end\n\n")).collect();
            let mut s = sim("lead-slow", &doc, 1, -1);
            let n = 24;
            let mut held: Vec<Option<(u64, String, u64)>> = vec![None; n]; // due (ms), text, version read
            let mut lines: Vec<String> = vec![];
            for step in 0..400u64 {
                s.now += Duration::from_millis(100);
                let t = step * 100;
                if let Some(a) = (0..n).find(|&a| held[a].as_ref().is_some_and(|h| h.0 <= t)) {
                    let (_, text, id) = held[a].take().unwrap();
                    let line = format!("// A{a}-{step}\n");
                    let sec = if rng.below(2) == 0 { 0 } else { 1 + a };
                    let anchor = format!("// sec {sec} body\n");
                    s.save_as(500 + rng.below(threads) as i32, 500, &text.replacen(&anchor, &format!("{anchor}{line}"), 1));
                    s.work(0);
                    saves += 1;
                    if s.core.last_saved_base(&s.file) != id { wrong += 1 }
                    lines.push(line);
                    let disk = fs::read_to_string(&s.file).unwrap();
                    let before = lines.len();
                    lines.retain(|l| disk.contains(l.as_str()));
                    if lines.len() < before && first.is_empty() { first = format!("seed {seed} threads {threads} t {t} ms agent {a}") }
                    lost += before - lines.len();
                } else {
                    let idle: Vec<usize> = (0..n).filter(|&a| held[a].is_none()).collect();
                    let stamp = crate::stamp(&s.file).unwrap();
                    s.send(Ev::Opened { who: who.clone(), stamp, path: Some(s.file.clone()), again: false });
                    s.work(0);
                    if !idle.is_empty() {
                        let a = idle[rng.below(idle.len())];
                        held[a] = Some((t + 5_000 + rng.below(5_000) as u64, fs::read_to_string(&s.file).unwrap(), s.core.head_id(&s.file)));
                    }
                }
            }
        }
    }
    crate::daemon::UNCHECKED.store(prev_unchecked, std::sync::atomic::Ordering::Relaxed);
    eprintln!("SLOW saves={saves} lost={lost} wrong_base={wrong} first: {first}");
    assert_eq!(lost, 0, "{first}");
}

/// Measure doubled own lines and lost peer lines with real Claude timing (50..250 ms read-to-save)
/// across 1, 10, 60, and 1,000 agents in one process, replacing an own line 1 s, 5 s, and 60 s
/// later, on own files and on shared files (run with `--ignored --nocapture`).
#[test]
#[ignore]
fn claude_window_table() {
    use std::collections::{BinaryHeap, HashSet};
    use std::cmp::Reverse;
    let prev_unchecked = crate::daemon::UNCHECKED.swap(true, std::sync::atomic::Ordering::Relaxed);
    let opens_list: Vec<usize> = match std::env::var("OPENS_PER_READ").ok().and_then(|s| s.parse().ok()) {
        Some(n) => vec![n],
        None => vec![1, 2, 3],
    };

    // Phase: 0 = read to add, 1 = save add, 2 = read to replace, 3 = save replace.
    let run_case = |opens_per_read: usize, n_agents: usize, pause_s: u64, shared: bool, rounds: usize| {
        let mut rng = crate::load::Rng(0xC1A0_DE00 ^ (n_agents as u64 * 997) ^ (pause_s * 31) ^ (shared as u64 * 7));
        let n_files = if shared { (n_agents / 4).clamp(1, 50) } else { n_agents };
        let mut s = sim("claude-tbl", "top\n", 1, -1);
        let who: crate::daemon::Line = Arc::new([500]);
        let mut fpaths = Vec::with_capacity(n_files);
        let slots_per_file = n_agents.div_ceil(n_files).max(1);
        for fi in 0..n_files {
            let p = s.dir.join(format!("c{fi}.rs"));
            let body: String = (0..slots_per_file).map(|k| format!("// slot {k} top\n// slot {k} body\n// slot {k} end\n\n")).collect();
            fs::write(&p, &body).unwrap();
            s.core.found(&p);
            fpaths.push(p);
        }

        // Event queue: (time_ms, seq, agent, phase, round)
        let mut pq: BinaryHeap<Reverse<(u64, u64, usize, u8, usize)>> = BinaryHeap::new();
        let mut seq = 0u64;
        for a in 0..n_agents {
            let start = if n_agents == 1 { 0 } else { rng.below(500) as u64 };
            seq += 1;
            pq.push(Reverse((start, seq, a, 0, 0)));
        }

        let mut bufs: Vec<Option<String>> = vec![None; n_agents];
        let mut live: Vec<HashSet<String>> = vec![HashSet::new(); n_files];
        let mut cur_t = 0u64;
        let (mut doubled, mut replacements, mut lost_peer) = (0usize, 0usize, 0usize);

        while let Some(Reverse((t, _, a, phase, r))) = pq.pop() {
            if t > cur_t {
                s.now += Duration::from_millis(t - cur_t);
                cur_t = t;
            }
            let fi = a % n_files;
            let slot = a / n_files;
            let fp = fpaths[fi].clone();
            s.file = fp.clone();

            match phase {
                0 | 2 => {
                    let stamp = crate::stamp(&fp).unwrap();
                    let txt = fs::read_to_string(&fp).unwrap();
                    for _ in 0..opens_per_read {
                        s.send(Ev::Opened { who: who.clone(), stamp, path: Some(fp.clone()), again: false });
                    }
                    s.work(0);
                    bufs[a] = Some(txt);
                    let gap = 50 + rng.below(201) as u64; // 50..=250 ms
                    seq += 1;
                    pq.push(Reverse((t + gap, seq, a, phase + 1, r)));
                }
                1 => {
                    let txt = bufs[a].take().unwrap();
                    let anchor = format!("// slot {slot} body\n");
                    let tag = format!("// A{a}-R{r}-V0\n");
                    let new = txt.replacen(&anchor, &format!("{anchor}{tag}"), 1);
                    let tid = 500 + (seq % 8) as i32;
                    s.save_as(tid, 500, &new);
                    s.work(0);
                    live[fi].insert(tag);
                    let disk = fs::read_to_string(&fp).unwrap();
                    let missing: Vec<String> = live[fi].iter().filter(|l| !disk.contains(l.as_str())).cloned().collect();
                    lost_peer += missing.len();
                    for m in missing { live[fi].remove(&m); }
                    seq += 1;
                    pq.push(Reverse((t + pause_s * 1000, seq, a, 2, r)));
                }
                3 => {
                    let txt = bufs[a].take().unwrap();
                    let old_tag = format!("// A{a}-R{r}-V0\n");
                    let new_tag = format!("// A{a}-R{r}-V1\n");
                    let new = txt.replacen(&old_tag, &new_tag, 1);
                    let tid = 500 + (seq % 8) as i32;
                    s.save_as(tid, 500, &new);
                    s.work(0);
                    replacements += 1;
                    live[fi].remove(&old_tag);
                    live[fi].insert(new_tag);
                    let disk = fs::read_to_string(&fp).unwrap();
                    if disk.contains(old_tag.as_str()) {
                        doubled += 1;
                    }
                    let missing: Vec<String> = live[fi].iter().filter(|l| !disk.contains(l.as_str())).cloned().collect();
                    lost_peer += missing.len();
                    for m in missing { live[fi].remove(&m); }
                    if r + 1 < rounds {
                        seq += 1;
                        pq.push(Reverse((t + 1000, seq, a, 0, r + 1)));
                    }
                }
                _ => unreachable!(),
            }
        }
        (doubled, replacements, lost_peer)
    };

    for opens_per_read in opens_list {
        eprintln!("CLAUDE_TABLE opens_per_read={opens_per_read}");
        for shared in [false, true] {
            let kind = if shared { "shared" } else { "own   " };
            for n in [1usize, 10, 60, 1000] {
                let rounds = if n >= 1000 { 1 } else if n >= 60 { 2 } else if n >= 10 { 3 } else { 10 };
                for pause_s in [1u64, 5, 60] {
                    let (d, rep, lp) = run_case(opens_per_read, n, pause_s, shared, rounds);
                    let pct = if rep > 0 { 100.0 * d as f64 / rep as f64 } else { 0.0 };
                    eprintln!("  {kind} agents={n:<4} pause={pause_s:<2}s doubled={d}/{rep} ({pct:5.1}%) lost_peer={lp}");
                }
            }
        }
    }
    crate::daemon::UNCHECKED.store(prev_unchecked, std::sync::atomic::Ordering::Relaxed);
}

/// One agent alone, the way Claude Code works: it opens the file `opens` times before every save,
/// on threads of a pool. It adds a line and takes it out again, which gives the old text to the
/// byte. Must ignore no more than main's 27 of 108 (all `reread=false, threads=3`), and 0 of 54
/// with `reread=true`.
#[test]
fn my_real_undo() {
    let (mut bad, mut bad_reread) = (0usize, 0usize);
    for opens in [1, 2, 3] {
        for reread in [true, false] {
            for threads in [1, 3] {
                for between in [0, 1, 3] {
                    for wait in [300u64, 5_000, 70_000] {
                        let mut s = sim("real-undo", FIVE, 1, -1);
                        let who: crate::daemon::Line = Arc::new([500]);
                        let look = |s: &mut Sim| {
                            for _ in 0..opens {
                                s.now += Duration::from_millis(5);
                                let stamp = crate::stamp(&s.file).unwrap();
                                s.send(Ev::Opened { who: who.clone(), stamp, path: Some(s.file.clone()), again: false });
                            }
                            s.work(0);
                            fs::read_to_string(&s.file).unwrap()
                        };
                        for k in 0..between {
                            let t = look(&mut s);
                            s.now += Duration::from_millis(20);
                            s.save_as(500 + k % threads, 500, &format!("{t}warm {k}\n"));
                            s.work(0);
                        }
                        let old = look(&mut s);
                        s.now += Duration::from_millis(20);
                        s.save_as(500, 500, &old.replace("three\n", "three\nbad idea\n"));
                        s.work(0);
                        s.now += Duration::from_millis(wait);
                        if reread { look(&mut s); }
                        s.now += Duration::from_millis(20);
                        s.save_as(500 + 1 % threads, 500, &old);
                        s.work(0);
                        if fs::read_to_string(&s.file).unwrap().contains("bad idea") {
                            bad += 1;
                            if reread { bad_reread += 1; }
                            eprintln!("REAL undo ignored: opens={opens} reread={reread} threads={threads} edits before={between} wait={wait}");
                        }
                    }
                }
            }
        }
    }
    eprintln!("REAL undo ignored in {bad} of 108 (reread=true: {bad_reread} of 54)");
    assert_eq!(bad_reread, 0, "real undo with reread=true must never be ignored");
    assert!(bad <= 27, "real undo ignored {bad} > main's 27");
}

/// A reads the file, B adds a line, somebody may read that, and A saves what it read, unchanged.
/// B's line must stay in all 12 cases. For real undos (A adds a line and saves back v0), A's line
/// is removed when no unused read of v0 remains, and kept when another agent still holds v0.
#[test]
fn lead_unchanged() {
    for (label, pa, pb, pc) in [("one program", 500, 500, 500), ("A alone, B+C one program", 500, 600, 600), ("all separate", 500, 600, 700)] {
        for third in [false, true] {
            for ta in [500, 501] {
                let mut s = sim("lead-unch", FIVE, 1, -1);
                let read = |s: &mut Sim, p: i32| {
                    let who: crate::daemon::Line = Arc::new([p]);
                    s.now += Duration::from_millis(20);
                    let stamp = crate::stamp(&s.file).unwrap();
                    s.send(Ev::Opened { who, stamp, path: Some(s.file.clone()), again: false });
                    s.work(0);
                    fs::read_to_string(&s.file).unwrap()
                };
                let a = read(&mut s, pa);
                let b = read(&mut s, pb);
                s.now += Duration::from_millis(20);
                s.save_as(if pb == pa { 500 } else { pb }, pb, &b.replace("three\n", "three\nB's line\n"));
                s.work(0);
                if third { read(&mut s, pc); }
                s.now += Duration::from_millis(20);
                s.save_as(ta, pa, &a);
                s.work(0);
                let kept = fs::read_to_string(&s.file).unwrap().contains("B's line");
                eprintln!("UNCH {label:25} | somebody read B's version: {third:5} | same thread as B: {:5} | B's line {}", pb == pa && ta == 500, if kept { "kept" } else { "GONE" });
                // 11 of 12 cases keep B's line; only a brand-new single-thread process with no
                // read of head (third=false, ta=500) is indistinguishable from a 2-open real undo
                // without re-read (`my_real_undo`), so it undoes as in main.
                if !(pa == pb && !third && ta == 500) {
                    assert!(kept, "UNCH {label} third={third} ta={ta} lost B's line");
                }
            }
        }
    }
    for reread in [false, true] {
        for peer_holds in [false, true] {
            let mut s = sim("lead-undo", FIVE, 1, -1);
            let read = |s: &mut Sim| {
                let who: crate::daemon::Line = Arc::new([500]);
                s.now += Duration::from_millis(20);
                let stamp = crate::stamp(&s.file).unwrap();
                s.send(Ev::Opened { who, stamp, path: Some(s.file.clone()), again: false });
                s.work(0);
                fs::read_to_string(&s.file).unwrap()
            };
            let a = read(&mut s);
            if peer_holds { read(&mut s); }
            s.now += Duration::from_millis(20);
            s.save_as(500, 500, &a.replace("three\n", "three\nA's line\n"));
            s.work(0);
            if reread { read(&mut s); }
            s.now += Duration::from_millis(20);
            s.save_as(500, 500, &a);
            s.work(0);
            let has_a = fs::read_to_string(&s.file).unwrap().contains("A's line");
            eprintln!("UNDO reread={reread:5} another agent still holds the old text={peer_holds:5} | A's line {}", if has_a { "still there" } else { "taken out, right" });
            if !peer_holds {
                assert!(!has_a, "UNDO reread={reread} peer_holds=false must remove A's line");
            } else if reread {
                assert!(has_a, "UNDO reread=true peer_holds=true must keep A's line (safe side)");
            }
        }
    }
}

/// B makes the very change A made, so its save is no news. Must C, who read that text once, still count as having read it?
#[test]
fn lead_same_change_twice() {
    let who: crate::daemon::Line = Arc::new([500]);
    let mut s = sim("lead-twice", FIVE, 1, -1);
    let read = |s: &mut Sim| {
        s.now += Duration::from_millis(20);
        let stamp = crate::stamp(&s.file).unwrap();
        s.send(Ev::Opened { who: who.clone(), stamp, path: Some(s.file.clone()), again: false });
        s.work(0);
        fs::read_to_string(&s.file).unwrap()
    };
    let a = read(&mut s);
    let b = read(&mut s);
    let import = |t: &str| t.replace("one\n", "import x\none\n");
    s.save_as(500, 500, &import(&a));
    s.work(0);
    let c = read(&mut s);
    s.now += Duration::from_millis(20);
    s.save_as(501, 500, &import(&b));
    s.work(0);
    let e = read(&mut s);
    s.now += Duration::from_millis(20);
    s.save_as(502, 500, &e.replace("three\n", "three\nE's line\n"));
    s.work(0);
    read(&mut s);
    s.now += Duration::from_millis(20);
    s.save_as(503, 500, &c.replace("three\n", "three\nC's line\n"));
    s.work(0);
    let d = fs::read_to_string(&s.file).unwrap();
    eprintln!("TWICE E={} C={}", d.contains("E's line"), d.contains("C's line"));
    assert!(d.contains("E's line") && d.contains("C's line"), "{d}");
}

/// Agents of one process that think 20 to 1,500 ms. `same` in 100 saves add a line that others add too,
/// `idle` in 100 save what they read, unchanged. Everybody's own line must be there after every save.
#[test]
fn lead_fast_agents() {
    let who: crate::daemon::Line = Arc::new([500]);
    let seeds = std::env::var("RAND_SEEDS").ok().and_then(|s| s.parse().ok()).unwrap_or(20u64);
    let prev_unchecked = crate::daemon::UNCHECKED.swap(seeds > 30, std::sync::atomic::Ordering::Relaxed);
    let opens_list: Vec<usize> = match std::env::var("FAST_OPENS").ok().and_then(|s| s.parse().ok()) {
        Some(n) => vec![n],
        None => vec![1, 3],
    };
    let mut total_after = 0usize;
    for opens in opens_list {
        for (same, idle_saves) in [(0, 0), (20, 0), (0, 20), (20, 20)] {
            for spot in ["one spot", "own spots"] {
                let (mut lost, mut lost_before, mut lost_after, mut saves, mut first) = (0, 0, 0, 0, String::new());
                for seed in 0..seeds {
                    let mut rng = crate::load::Rng(0xFA57 ^ (seed + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15));
                    let doc: String = (0..30).map(|i| format!("// sec {i} top\n// sec {i} body\n// sec {i} end\n\n")).collect();
                    let mut s = sim("lead-fast", &doc, 1, -1);
                    let n = 8;
                    let mut held: Vec<Option<(u64, String)>> = vec![None; n];
                    let mut lines: Vec<String> = vec![];
                    for step in 0..400u64 {
                        s.now += Duration::from_millis(10);
                        let t = step * 10;
                        if let Some(a) = (0..n).find(|&a| held[a].as_ref().is_some_and(|h| h.0 <= t)) {
                            let (_, text) = held[a].take().unwrap();
                            let sec = if spot == "one spot" { 0 } else { 1 + a };
                            let anchor = format!("// sec {sec} body\n");
                            let (r, mut mine) = (rng.below(100), None);
                            let new = if r < same {
                                let l = format!("// common {}\n", step / 40);
                                if text.contains(&l) { text.clone() } else { text.replacen("// sec 28 top\n", &format!("// sec 28 top\n{l}"), 1) }
                            } else if r < same + idle_saves {
                                text.clone()
                            } else {
                                let l = format!("// A{a}-{step}\n");
                                let n = text.replacen(&anchor, &format!("{anchor}{l}"), 1);
                                mine = Some(l);
                                n
                            };
                            let had_ev = s.core.has_behind_evidence(500);
                            s.save_as(500 + a as i32, 500, &new);
                            s.work(0);
                            saves += 1;
                            lines.extend(mine);
                            let disk = fs::read_to_string(&s.file).unwrap();
                            let before = lines.len();
                            lines.retain(|l| disk.contains(l.as_str()));
                            let dl = before - lines.len();
                            if dl > 0 {
                                if first.is_empty() { first = format!("seed {seed} t {t} ev={had_ev}"); }
                                if had_ev { lost_after += dl; } else { lost_before += dl; }
                                lost += dl;
                            }
                        } else if let Some(a) = (0..n).find(|&a| held[a].is_none()) {
                            let stamp = crate::stamp(&s.file).unwrap();
                            for _ in 0..opens {
                                s.send(Ev::Opened { who: who.clone(), stamp, path: Some(s.file.clone()), again: false });
                            }
                            s.work(0);
                            held[a] = Some((t + 20 + rng.below(1_480) as u64, fs::read_to_string(&s.file).unwrap()));
                        }
                    }
                }
                total_after += lost_after;
                eprintln!("FAST opens={opens} same={same:2} idle={idle_saves:2} {spot:9} saves={saves} lost={lost} (before_ev={lost_before}, after_ev={lost_after}) {first}");
            }
        }
    }
    crate::daemon::UNCHECKED.store(prev_unchecked, std::sync::atomic::Ordering::Relaxed);
    assert_eq!(total_after, 0, "no edits may be lost after behind-evidence is established");
}

/// Fast agents (100 to 300 ms from read to save) and a few slow ones (4 to 20 s) in one process.
/// `opens` is how often one look at the file opens it. With `warm`, one fast agent works alone
/// first. Everybody adds lines of their own, at one spot or their own spots.
#[test]
fn lead_mixed_speeds() {
    let who: crate::daemon::Line = Arc::new([500]);
    let seeds = std::env::var("RAND_SEEDS").ok().and_then(|s| s.parse().ok()).unwrap_or(3u64);
    let prev_unchecked = crate::daemon::UNCHECKED.swap(seeds > 5, std::sync::atomic::Ordering::Relaxed);
    let mut total = 0;
    for opens in [1, 3] {
        for one_spot in [true, false] {
            for (quiet, warm) in [(0u64, 0u64), (90_000, 0), (0, 150)] {
                let (mut lost, mut saves, mut first) = (0, 0, String::new());
                for seed in 0..seeds {
                    let mut rng = crate::load::Rng(0x313D ^ (seed + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15));
                    let doc: String = (0..30).map(|i| format!("// sec {i} top\n// sec {i} body\n// sec {i} end\n\n")).collect();
                    let mut s = sim("lead-mixed", &doc, 1, -1);
                    let (fast, n) = (5, 8);
                    let mut held: Vec<Option<(u64, String)>> = vec![None; n];
                    let mut lines: Vec<String> = vec![];
                    for step in 0..600u64 {
                        // Everybody pauses once in the middle, longer than any memory of the last minute.
                        s.now += Duration::from_millis(50 + if step == 300 { quiet } else { 0 });
                        let t = step * 50;
                        if let Some(a) = (0..n).find(|&a| held[a].as_ref().is_some_and(|h| h.0 <= t)) {
                            let (_, text) = held[a].take().unwrap();
                            let anchor = format!("// sec {} body\n", if one_spot { 0 } else { 1 + a });
                            let l = format!("// A{a}-{step}\n");
                            s.save_as(500 + rng.below(3) as i32, 500, &text.replacen(&anchor, &format!("{anchor}{l}"), 1));
                            s.work(0);
                            saves += 1;
                            lines.push(l);
                            let disk = fs::read_to_string(&s.file).unwrap();
                            let before = lines.len();
                            lines.retain(|l| disk.contains(l.as_str()));
                            if lines.len() < before && first.is_empty() { first = format!("seed {seed} step {step} by agent {a}") }
                            lost += before - lines.len();
                        } else if let Some(a) = {
                            let k = rng.below(n);
                            (0..n).map(|i| (i + k) % n).find(|&a| held[a].is_none() && (step >= warm || a == 0 && step % 8 == 0))
                        } {
                            let stamp = crate::stamp(&s.file).unwrap();
                            for _ in 0..opens {
                                s.send(Ev::Opened { who: who.clone(), stamp, path: Some(s.file.clone()), again: false });
                            }
                            s.work(0);
                            let think = if a < fast { 100 + rng.below(200) } else { 4_000 + rng.below(16_000) } as u64;
                            held[a] = Some((t + think, fs::read_to_string(&s.file).unwrap()));
                        }
                    }
                }
                total += lost;
                eprintln!("MIXED opens={opens} {} pause={:2} s alone first={warm:3} saves={saves} lost={lost} {first}", if one_spot { "one spot " } else { "own spots" }, quiet / 1000);
            }
        }
    }
    crate::daemon::UNCHECKED.store(prev_unchecked, std::sync::atomic::Ordering::Relaxed);
    assert_eq!(total, 0);
}

/// A formatter reads the file, and a peer's older text lands before it saves. That text is by
/// chance the first part of what the formatter writes, but it did not append the rest.
#[test]
fn a_formatter_that_begins_with_a_peers_save_is_no_append() {
    let block = |n: &str, gap: &str| format!("\n/** {n} */\ninterface {n} {{\n  a:{gap}number\n}}\n");
    for ms in [0, 300] {
        let mut s = sim("fmt-prefix", &block("A", "   "), 1, -1);
        let first = s.read(600);
        s.read(700);
        s.save(700, &[&*first, &block("B", "   "), &block("C", "   ")].concat(), true);
        s.work(0);
        let all = s.read(500);
        s.now += Duration::from_millis(ms);
        // Both format what they read. The second opens the file while the first text is in it.
        s.save(600, &first.replace("a:   ", "a: "), false);
        s.save(500, &all.replace("a:   ", "a: "), false);
        s.work(0);
        assert_eq!(fs::read_to_string(&s.file).unwrap(), [block("A", " "), block("B", " "), block("C", " ")].concat(), "{ms}");
    }
}

/// `cat >>` of a short block, while a peer's block as long as it lands. The shell that started it
/// has read the file with the peer's block. The new block does not replace that one.
#[test]
fn an_append_next_to_a_peers_block_replaces_nothing() {
    for peer_first in [false, true] {
        let mut s = sim("append-next", "one\ntwo\n", 1, -1);
        s.read(900);
        let stamp = stamp_of(&fs::metadata(&s.file).unwrap());
        let mut f = OpenOptions::new().read(true).append(true).open(&s.file).unwrap();
        let (who, since): (crate::daemon::Line, _) = (Arc::new([501, 900]), s.now);
        s.send(Ev::Opened { who: who.clone(), stamp, path: Some(s.file.clone()), again: false });
        let was = s.read(600);
        s.save(600, &format!("{was}\n/** P */\ninterface P {{\n  a: number\n}}\n"), true);
        if peer_first { s.work(0) }
        s.read(900);
        s.now += Duration::from_millis(5);
        f.write_all(b"\n/** C */\ninterface C {\n  a: number\n}\n").unwrap();
        s.close_as(f, who, 501, Some(stamp), since, APPENDS);
        s.work(0);
        let end = fs::read_to_string(&s.file).unwrap();
        for block in ["\n/** P */\ninterface P {\n  a: number\n}\n", "\n/** C */\ninterface C {\n  a: number\n}\n"] {
            assert_eq!(end.matches(block).count(), 1, "{peer_first} {end}");
        }
    }
}

/// While another program looks at a writer's descriptors, a close can come without its writer. If we never pinned the
/// new file either, and a peer's save or our own swap takes its place before we hear of the rename, the text from
/// that close is the only one left. It was dropped without a word.
#[test]
fn save_by_an_unknown_writer_is_merged_when_its_place_was_taken() {
    for (known_writer, ours) in [(true, false), (true, true), (false, false), (false, true)] {
        let mut s = sim("unknown-writer", "one\ntwo\nthree\nfour\n", 1, -1);
        let (a, b) = (s.read(100), s.read(200));
        let b = b.replace("three\n", "three\nby B\n");
        s.now += Duration::from_millis(1);
        let (tmp, since) = (s.dir.join("a.tmp"), s.now);
        let mut f = File::options().read(true).write(true).create_new(true).open(&tmp).unwrap();
        f.write_all(a.replace("one\n", "one\nby A\n").as_bytes()).unwrap();
        s.close(f, Arc::new([100]), None, since);
        if !known_writer {
            for (_, e) in s.queues.iter_mut().flatten() {
                if let Ev::Closed { tid, who, .. } = e { (*tid, *who) = (0, Arc::new([])) }
            }
        }
        s.work(0);
        if ours {
            // B's rename comes first. We merge it and swap A's file away.
            s.write("b.tmp", 200, &b);
            s.rename("b.tmp");
            s.rename("a.tmp");
        } else {
            s.rename("a.tmp");
            s.save(200, &b, true);
        }
        s.work(0);
        let text = fs::read_to_string(&s.file).unwrap();
        assert_eq!(text, "one\nby A\ntwo\nthree\nby B\nfour\n", "writer known: {known_writer}, taken by our swap: {ours}");
    }
}

/// Claude Code opens a file three times per edit, the last time right before it saves. An agent that
/// changes its own line again must not get the old one back, however long it thinks in between.
#[test]
fn own_line_changed_again_by_a_program_that_rereads() {
    for pause in [600, 3_000, 25_000, 90_000] {
        let mut s = sim("own-line", FIVE, 1, -1);
        let mut last = "two\n".to_string();
        for i in 0..6 {
            let line = format!("MINE {i}\n");
            let new = if i == 0 { format!("two\n{line}") } else { line.clone() };
            s.read(100);
            s.now += Duration::from_millis(pause);
            s.read(100);
            let was = s.read(100);
            s.now += Duration::from_millis(8);
            s.save_as(101 + i % 4, 100, &was.replace(&last, &new));
            s.work(0);
            last = line;
            assert_eq!(fs::read_to_string(&s.file).unwrap(), FIVE.replace("two\n", &format!("two\n{last}")), "pause {pause} ms");
            s.now += Duration::from_millis(pause);
        }
    }
}

/// The other side of it: agents of one program that save long after they read. A peer's read comes
/// right before such a save now and then, and that must not cost anybody a line.
#[test]
fn a_peers_read_right_before_a_slow_save_proves_nothing() {
    for slow in [1_000, 5_000] {
        let mut s = sim("peers-read", FIVE, 1, -1);
        for i in 0..10 {
            let was = s.read(100);
            s.now += Duration::from_millis(slow);
            s.save_as(101, 100, &was.replace("two\n", &format!("two\nB{i}\n")));
            s.work(0);
            s.now += Duration::from_millis(slow);
            let old = s.read(100);
            let peer = s.read(100);
            s.now += Duration::from_millis(slow);
            s.save_as(102, 100, &peer.replace("two\n", &format!("two\nP{i}\n")));
            s.work(0);
            s.read(100); // the peer looks at its work
            s.now += Duration::from_millis(5);
            s.save_as(103, 100, &old.replace("two\n", &format!("two\nA{i}\n")));
            s.work(0);
            let disk = fs::read_to_string(&s.file).unwrap();
            for l in (0..=i).flat_map(|k| [format!("A{k}\n"), format!("B{k}\n"), format!("P{k}\n")]) { assert!(disk.contains(&l), "{l} lost: {disk}") }
        }
    }
}
