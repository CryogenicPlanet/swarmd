//! Bounded schedule search. Replay prefixes on fresh files: the real Core owns
//! open descriptors, which cannot be cloned into independent worlds.
use super::*;
use Step::*;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Step { Read, Edit, Rewrite, Append, Close, Temp, End, Copy, Rename, Wait }

#[derive(Default)]
struct Agent {
    read: String,
    writing: Option<(File, String, Instant, crate::Stamp)>,
    temp: Option<PathBuf>,
}

impl Agent {
    fn act(&mut self, i: usize, step: Step, s: &mut Sim, want: &mut Vec<String>) {
        let who: crate::daemon::Line = Arc::new([100 + i as i32]);
        let stamp = crate::stamp(&s.file).unwrap();
        let mut text = self.read.clone();
        if matches!(step, Edit | Temp | End | Append) {
            let tag = format!("edit {} by {i}", want.len());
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
        match step {
            Read | Edit | Rewrite | Append => {
                s.send(Ev::Opened { tid: who[0], who, stamp, path: Some(s.file.clone()), again: false });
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
                s.close(f, who, Some(stamp), since);
            }
            Temp | End | Copy => {
                let p = s.dir.join(format!("tmp{i}"));
                let mut f = File::options().read(true).write(true).create_new(true).open(&p).unwrap();
                drop(s.held.lock().unwrap().push(p.clone(), s.now, f.try_clone().unwrap(), f.metadata().unwrap().ino(), false, usize::MAX));
                f.write_all(text.as_bytes()).unwrap();
                s.close(f, who, None, s.now);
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
fn play(scripts: &[&[Step]], prefix: &str, mut branch: impl FnMut(&str, char)) {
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
                if !busy || !matches!(next, Read | Edit | Rewrite | Append) { choices.push((b'a' + i as u8) as char); }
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
                agents[i].act(i, *step, &mut s, &mut want);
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
