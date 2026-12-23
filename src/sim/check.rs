//! Bounded schedule search. Replay prefixes on fresh files: the real Core owns
//! open descriptors, which cannot be cloned into independent worlds.
use super::*;
use Step::*;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Step { Read, Edit, Rewrite, Append, Close, Temp, End, Copy, Rename, Wait,
    /// Like `Edit` and `Temp`, but our new line takes the place of the one we wrote before.
    Swap, SwapTemp,
    /// Takes our line out again.
    Drop, DropTemp,
    /// Moves our line to the end.
    Move, MoveTemp,
    /// Takes out a line somebody else wrote.
    Cut, CutTemp }

#[derive(Default)]
struct Agent {
    read: String,
    writing: Option<(File, String, Instant, crate::Stamp)>,
    temp: Option<PathBuf>,
    mine: Option<String>,
    made: usize,
}

impl Agent {
    fn act(&mut self, i: usize, step: Step, pool: bool, s: &mut Sim, want: &mut Vec<String>) {
        let who: crate::daemon::Line = Arc::new([100 + i as i32]);
        let tid = if pool { (100 + i as i32) * 100 + self.made as i32 } else { who[0] };
        let stamp = crate::stamp(&s.file).unwrap();
        let mut text = self.read.clone();
        if matches!(step, Edit | Temp | End | Append) {
            self.made += 1;
            let tag = format!("edit {} by {i}", self.made);
            want.push(tag.clone());
            if step == Append {
                text = tag + "\n";
            } else if step == End {
                text.push_str(&(tag + "\n"));
            } else {
                let at = text.find(&format!("start {i}")).unwrap();
                text.insert_str(at, &(tag + "\n"));
            }
        }
        if matches!(step, Swap | SwapTemp | Drop | DropTemp) {
            // A line a peer wrote over on disk we never saw go, so we did not take it out.
            let old = self.mine.take().filter(|m| text.contains(&format!("{m}\n"))).map(|m| { want.retain(|w| *w != m); m + "\n" });
            self.made += 1;
            let new = matches!(step, Swap | SwapTemp).then(|| format!("edit {} by {i}", self.made));
            let line = new.as_ref().map_or(String::new(), |n| n.clone() + "\n");
            text = match old {
                Some(old) => text.replacen(&old, &line, 1),
                None => { let mut t = text; t.insert_str(t.find(&format!("start {i}")).unwrap(), &line); t }
            };
            want.extend(new.clone());
            self.mine = new;
        }
        // What we wrote we know, should we save again without reading.
        if matches!(step, Move | MoveTemp) {
            if let Some(line) = self.mine.as_ref().map(|m| format!("{m}\n")).filter(|l| text.contains(l)) {
                text = text.replacen(&line, "", 1) + &line;
            }
        }
        if matches!(step, Cut | CutTemp) {
            let theirs = format!("start {}\n", 4 - i);
            if text.contains(&theirs) {
                text = text.replacen(&theirs, "", 1);
                want.retain(|w| format!("{w}\n") != theirs);
            }
        }
        if matches!(step, Swap | SwapTemp | Drop | DropTemp | Move | MoveTemp | Cut | CutTemp) { self.read = text.clone() }
        match step {
            Read | Edit | Rewrite | Append | Swap | Drop | Move | Cut => {
                s.send(Ev::Opened { who, stamp, path: Some(s.file.clone()), again: false });
                if step == Read {
                    self.read = fs::read_to_string(&s.file).unwrap();
                } else {
                    let f = OpenOptions::new().read(true).write(true).truncate(step != Append).append(step == Append).open(&s.file).unwrap();
                    self.writing = Some((f, text, s.now, stamp));
                }
            }
            Close => {
                let (mut f, text, since, stamp) = self.writing.take().unwrap();
                f.write_all(text.as_bytes()).unwrap();
                s.close_as(f, who, tid, Some(stamp), since);
            }
            Temp | End | Copy | SwapTemp | DropTemp | MoveTemp | CutTemp => {
                let p = s.dir.join(format!("tmp{i}"));
                let mut f = File::options().read(true).write(true).create_new(true).open(&p).unwrap();
                drop(s.held.lock().unwrap().push(p.clone(), s.now, f.try_clone().unwrap(), f.metadata().unwrap().ino(), usize::MAX));
                f.write_all(text.as_bytes()).unwrap();
                s.close_as(f, who, tid, None, s.now);
                self.temp = Some(p);
            }
            Rename => {
                let p = self.temp.take().unwrap();
                fs::rename(&p, &s.file).unwrap();
                s.send(Ev::Moved { from: Some(p), to: Some(s.file.clone()), dir: false });
            }
            Wait => s.now += Duration::from_secs(3),
        }
    }
}

// a, b, c advance one agent. F and N take the front of the gate or names
// queue. A dot drains both, gate first. Lowercase n models a late names poll.
fn play(scripts: &[&[Step]], prefix: &str, branch: impl FnMut(&str, char)) {
    play_with(scripts, prefix, false, branch);
}

fn play_with(scripts: &[&[Step]], prefix: &str, pool: bool, mut branch: impl FnMut(&str, char)) {
    let (mut s, mut want) = start(0, -1); // no inotify watch per replay
    let mut tasks = scripts.to_vec();
    let mut agents: Vec<_> = tasks.iter().map(|_| Agent::default()).collect();
    let mut trace = String::new();
    loop {
        let ino = fs::metadata(&s.file).unwrap().ino();
        let busy = agents.iter().filter_map(|a| a.writing.as_ref()).any(|w| w.0.metadata().unwrap().ino() == ino);
        let mut choices = String::new();
        for (i, task) in tasks.iter().enumerate() {
            if let Some(next) = task.first() {
                if !busy || !matches!(next, Read | Edit | Rewrite | Append | Swap | Drop | Move | Cut) { choices.push((b'a' + i as u8) as char); }
            }
        }
        if !s.queues[0].is_empty() { choices.push('F') }
        if !s.queues[1].is_empty() { choices.push('N') }
        let action = if let Some(&x) = prefix.as_bytes().get(trace.len()) {
            let c = x as char;
            assert!(c == '.' || c == 'n' && choices.contains('N') || choices.contains(c), "{prefix} after {trace}: {choices}");
            c
        } else {
            let mut it = choices.chars();
            let Some(c) = it.next() else { break };
            for other in it { branch(&trace, other) }
            c
        };
        trace.push(action);
        s.now += Duration::from_millis(1);
        match action {
            'F' => s.deliver(0),
            'N' => s.deliver(1),
            'n' => {
                for (at, _) in &mut s.queues[1] { *at = s.now; }
                s.deliver(1);
            }
            '.' => for k in 0..2 { while !s.queues[k].is_empty() { s.deliver(k); } },
            _ => {
                let i = (action as u8 - b'a') as usize;
                let (step, rest) = tasks[i].split_first().unwrap();
                tasks[i] = rest;
                agents[i].act(i, *step, pool, &mut s, &mut want);
            }
        }
    }
    assert!(tasks.iter().all(|t| t.is_empty()) && agents.iter().all(|a| a.writing.is_none() && a.temp.is_none()));
    let body = fs::read_to_string(&s.file).unwrap();
    let mut got: Vec<_> = body.lines().collect();
    got.sort_unstable();
    want.sort_unstable();
    assert_eq!(got, want, "{scripts:?} {trace}");
    assert_eq!(body, &*s.core.current(&s.file), "{scripts:?} {trace}");
    assert!(s.core.swaps.values().chain(s.core.left.values()).all(|n| *n == 0));
}

fn check(scripts: &[&[Step]], prefix: &str) -> usize {
    let mut todo = vec![prefix.to_string()];
    let mut count = 0;
    while let Some(path) = todo.pop() {
        play(scripts, &path, |trace, c| todo.push(format!("{trace}{c}")));
        count += 1;
    }
    if !prefix.is_empty() { eprintln!("{prefix}: {count} schedules") }
    count
}

#[test]
#[ignore]
fn pairs() {
    let ways: &[&[Step]] = &[&[Read, Edit, Close], &[Read, Temp, Rename], &[Append, Close], &[Read, Rewrite, Close], &[Read, Copy, Rename]];
    let mut total = 0;
    for a in ways {
        for b in ways {
            total += check(&[a, b], "");
        }
    }
    eprintln!("{total} schedules");
    assert!(total >= 110_552);
}

#[test]
fn future_read() {
    check(&[&[Read, Copy, Rename, Read], &[Read, Edit, Close]], "abbaab");
}

#[test]
fn later_save() {
    check(&[&[Read, Wait, Temp, Rename, Append, Close], &[Read, Edit, Close, Read, Copy, Rename]], "abbb.baaabbaaFFFF");
}

#[test]
fn unchanged_rename_overtakes_close() {
    play(&[&[Read, Edit, Close], &[Read, Copy, Rename]], "aFbaFFbabFNF", |_, _| {});
}

#[test]
fn late_poll() {
    play(&[&[Read, Copy, Rename, Read], &[Read, Edit, Close]], "abbaabFFFFFaFn.", |_, _| {});
}

#[test]
fn displaced_save() {
    check(&[&[Read, Edit, Close], &[Read, Copy, Rename], &[Read, Temp, Rename]], "baaa.cbbcc");
}

#[test]
fn append_after_old_read() {
    check(&[&[Read, Append, Close], &[Read, End, Rename], &[Read, End, Rename]], "abcccbbaaFFF");
}

#[test]
fn unchanged_stamp() {
    check(&[&[Read, Copy, Rename], &[Read, Rewrite, Close], &[Read, Edit, Close]], "aaa.bccc.");
}

#[test]
fn read_before_name() {
    check(&[&[Read, Copy, Rename], &[Read, Rewrite, Close], &[Read, Edit, Close]], "aaabccc");
}

#[test]
fn unchanged_rename_overtakes_temp_close() {
    play(&[&[Read, Temp, Rename], &[Read, Copy, Rename]], "aFbFbaabFNNF", |_, _| {});
}

#[test]
fn read_after_temp_close() {
    play(&[&[Read, Copy, Read, Rename], &[Read, Edit, Close], &[Read]], "aabbb.aac.", |_, _| {});
}

#[test]
fn reread_around_rename() {
    check(&[&[Read, Copy, Read, Rename, Read], &[Read, Edit, Close]], "aabbb.aa");
}

#[test]
fn append_displaced_by_peer_copy_and_swap() {
    play(&[&[Read, Edit, Close], &[Append, Close], &[Read, Copy, Rename]], "aFcaabFFFFcbcFNFNN", |_, _| {});
}

#[test]
fn delayed_temp_close_missed_loose() {
    play(&[&[Read, Wait, Temp, Rename], &[Read, Wait, Edit, Close], &[Read, Copy, Rename]], "aaaFFcFbFcbaNbFbFFNcNN", |_, _| {});
}

/// One agent changes its mind about its line while another adds one. RUNS schedules of each.
#[test]
#[ignore]
fn changes() {
    let mine: &[&[Step]] = &[
        &[Read, Swap, Close, Read, Swap, Close], &[Read, Swap, Close, Swap, Close],
        &[Read, SwapTemp, Rename, Read, SwapTemp, Rename], &[Read, SwapTemp, Rename, SwapTemp, Rename],
        &[Read, Swap, Close, Read, Drop, Close], &[Read, SwapTemp, Rename, Read, DropTemp, Rename],
        &[Read, Swap, Close, Read, Move, Close], &[Read, SwapTemp, Rename, Read, MoveTemp, Rename],
        &[Read, Cut, Close, Read, Swap, Close], &[Read, CutTemp, Rename, Read, SwapTemp, Rename],
        &[Read, Swap, Close, Read, Swap, Close, Read, Drop, Close],
    ];
    let peer: &[&[Step]] = &[&[Read, Edit, Close], &[Read, Temp, Rename]];
    let mut bad = vec![];
    for a in mine {
        for b in peer {
            // Too many to try them all: branch off the last one tried, at random.
            let (mut path, mut r) = (String::new(), 0x9E37_79B9_7F4A_7C15u64);
            let (count, mut wrong, mut first) = (std::env::var("RUNS").ok().and_then(|x| x.parse().ok()).unwrap_or(5_000), 0, String::new());
            for _ in 0..count {
                let mut off = vec![];
                let went = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| play(&[a, b], &path, |trace, c| off.push(format!("{trace}{c}")))));
                if went.is_err() { wrong += 1; if first.is_empty() || path.len() < first.len() { first = path.clone() } }
                r = r.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                path = if off.is_empty() { String::new() } else { off.swap_remove((r >> 33) as usize % off.len()) };
            }
            eprintln!("{a:?} with {b:?}: {wrong} of {count} schedules wrong, first {first:?}");
            // Known: two saves by rename and a peer's read and in-place save, all before the
            // daemon hears of the first rename. It cannot tell which text came first.
            let known = a[2] == Rename && a[3] == SwapTemp && b[1] == Edit;
            if wrong > 0 && !known { bad.push((a, b, wrong, count)) }
        }
    }
    assert!(bad.is_empty(), "{bad:?}");
}

/// A reader must not have the second of two saves filed before the first.
#[test]
#[ignore = "known gap 7 on main; deferred to old-reads"]
fn second_save_read_before_the_first_is_named() {
    play(&[&[Read, SwapTemp, Rename, SwapTemp, Rename], &[Read, Temp, Rename]], "", |_, _| {});
}

/// Nor may one already filed hold back the next, which its own writer is reading.
#[test]
#[ignore = "known gap 7 on main; deferred to old-reads"]
fn own_second_save_read_before_it_is_named() {
    play(&[&[Read, SwapTemp, Rename, Read, SwapTemp, Rename], &[Read, Edit, Close]], "", |_, _| {});
}

/// Same case when a thread pool (e.g. Node) runs each save on a different thread of the same process.
#[test]
#[ignore = "known gap 7 on main; deferred to old-reads"]
fn own_second_save_read_before_it_is_named_across_threads() {
    play_with(&[&[Read, SwapTemp, Rename, Read, SwapTemp, Rename], &[Read, Edit, Close]], "", true, |_, _| {});
}

/// In a thread pool, an agent reads its first save (e.g. `path: None` or on a shard group ahead of
/// `Ev::Closed`), then saves a second time from another thread of the same process. A peer opening
/// the second save before either rename arrives must not file the second save past the first.
#[test]
fn second_save_from_another_thread_does_not_overtake_unfiled_first() {
    let (mut s, _) = start(0, -1);
    let (who, peer): (crate::daemon::Line, crate::daemon::Line) = (Arc::new([100]), Arc::new([101]));
    let v0 = s.read(100);
    s.work(0);

    // Save 1 on tid 1001: replace "start 0" with "edit 1".
    let t1 = v0.replacen("start 0\n", "edit 1\n", 1);
    let p1 = s.dir.join("tmp1");
    let mut f1 = File::options().read(true).write(true).create_new(true).open(&p1).unwrap();
    drop(s.held.lock().unwrap().push(p1.clone(), s.now, f1.try_clone().unwrap(), f1.metadata().unwrap().ino(), usize::MAX));
    f1.write_all(t1.as_bytes()).unwrap();
    s.close_as(f1, who.clone(), 1001, None, s.now);
    s.now += Duration::from_millis(1);
    fs::rename(&p1, &s.file).unwrap();
    let stamp1 = crate::stamp(&s.file).unwrap();
    s.send(Ev::Moved { from: Some(p1), to: Some(s.file.clone()), dir: false });

    // Agent reads save 1 (with path: None, as after a parked/kept open, or on a shard ahead of close),
    // so save 1 is read by `who` while still unfiled in `loose`.
    s.now += Duration::from_millis(1);
    s.send(Ev::Opened { who: who.clone(), stamp: stamp1, path: None, again: true });

    // Save 2 on tid 1002 of the SAME process: replace "edit 1" with "edit 2".
    s.now += Duration::from_millis(1);
    let t2 = t1.replacen("edit 1\n", "edit 2\n", 1);
    let p2 = s.dir.join("tmp2");
    let mut f2 = File::options().read(true).write(true).create_new(true).open(&p2).unwrap();
    drop(s.held.lock().unwrap().push(p2.clone(), s.now, f2.try_clone().unwrap(), f2.metadata().unwrap().ino(), usize::MAX));
    f2.write_all(t2.as_bytes()).unwrap();
    s.close_as(f2, who.clone(), 1002, None, s.now);
    s.now += Duration::from_millis(1);
    fs::rename(&p2, &s.file).unwrap();
    let stamp2 = crate::stamp(&s.file).unwrap();
    s.send(Ev::Moved { from: Some(p2), to: Some(s.file.clone()), dir: false });

    // Peer opens save 2 with its real path before either Ev::Moved arrives.
    s.now += Duration::from_millis(1);
    s.send(Ev::Opened { who: peer, stamp: stamp2, path: Some(s.file.clone()), again: false });

    // Deliver all gate events first, then all names events.
    while !s.queues[0].is_empty() { s.deliver(0); }
    while !s.queues[1].is_empty() { s.deliver(1); }

    let body = fs::read_to_string(&s.file).unwrap();
    assert_eq!(body, t2, "first save must not come back over second save:\n{body}");
}
