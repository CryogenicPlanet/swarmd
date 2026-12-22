//! Packing old versions must change nothing. The same random days, once with a daemon that packs
//! and once with one that never does: every version comes back as it was (`Core::check`), every
//! save gets the same base, and the files end up the same.
use super::*;

/// Every version pushed with its base, what is on disk, and how many versions were packed.
type Day = (Vec<(u64, u64, Arc<str>)>, Vec<(std::ffi::OsString, String)>, usize);

fn end(s: &mut Sim) -> usize {
    s.work(0);
    s.core.now = s.now;
    s.core.sweep();
    s.core.check()
}

fn day(plain: bool, seed: u64, steps: usize, renames: bool) -> Day {
    let mut r = Rng((seed + 5000).wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let text: String = (0..30).map(|i| format!("start {i}\n")).collect();
    let mut s = sim(&format!("day{seed}{plain}{renames}"), &text, seed, -1);
    s.core.plain = plain;
    let (list, other, bak) = (s.file.clone(), s.dir.join("other.txt"), s.dir.join("list.txt~"));
    let mut mind: Vec<Vec<String>> = vec![vec![text]; 4]; // what each has read
    let mut packed = 0;
    for step in 0..steps {
        s.now += Duration::from_millis([1, 50, 800, 3000, 6000, 20_000][r.below(6)]);
        // The news of a rename can be late, and then a merge has the file under its other name.
        if !s.file.exists() { s.file = [&list, &other].into_iter().find(|p| p.exists()).unwrap_or(&list).clone() }
        if !s.file.exists() { s.write("list.txt", 99, "start again\n") }
        let a = r.below(4);
        let pid = 100 + a as i32;
        // Mostly what it read last, now and then something from long ago.
        let k = mind[a].len() - 1 - if r.below(4) == 0 { r.below(mind[a].len()) } else { 0 };
        let was = mind[a][k].clone();
        let mut text = was.clone();
        let at = text.find(&format!("start {}\n", r.below(30))).unwrap_or(text.len());
        text.insert_str(at, &format!("{step} by {a}\n"));
        if r.below(3) == 0 { text = text.replacen("start", "changed", 1) }
        if r.below(8) == 0 { text.truncate(text.trim_end().len()) } // no newline at the end
        match r.below(if renames { 11 } else { 7 }) {
            0..=2 => { let t = s.read(pid); mind[a].push(t) }
            3 | 4 => s.save(pid, &text, r.below(2) == 0),
            5 => s.save(pid, &was, r.below(2) == 0), // puts it back
            6 => {
                let (stamp, who): (_, crate::daemon::Line) = (crate::stamp(&s.file).unwrap(), Arc::new([pid]));
                let mut f = OpenOptions::new().read(true).append(true).open(&s.file).unwrap();
                s.send(Ev::Opened { who: who.clone(), stamp, path: Some(s.file.clone()), again: false });
                f.write_all(format!("{step} added by {a}\n").as_bytes()).unwrap();
                s.close(f, who, Some(stamp), s.now);
            }
            7 | 8 => {
                let from = s.file.clone();
                s.file = if from == list { other.clone() } else { list.clone() };
                s.mv(&from, &s.file.clone());
            }
            9 => {
                s.mv(&s.file.clone(), &bak);
                let name = s.file.file_name().unwrap().to_str().unwrap().to_string();
                s.write(&name, pid, &text);
            }
            _ => {
                s.remove(&s.file.clone());
                let name = s.file.file_name().unwrap().to_str().unwrap().to_string();
                s.write(&name, pid, &text);
            }
        }
        // Programs queue for us: every read on record counts as recent.
        if r.below(6) == 0 { s.send(Ev::Jam) }
        let lag = r.below(3);
        s.work(lag);
        if r.below(4) == 0 { packed += end(&mut s) }
    }
    packed += end(&mut s);
    let mut files: Vec<_> = fs::read_dir(&s.dir).unwrap().flatten().filter(|e| e.file_type().unwrap().is_file()).map(|e| (e.file_name(), fs::read_to_string(e.path()).unwrap())).collect();
    files.sort();
    (std::mem::take(&mut s.core.pushed), files, packed)
}

#[test]
fn packing_changes_nothing() {
    for seed in env("SEED", 0)..env("SEED", 0) + env("RUNS", 300) {
        for renames in [false, true] {
            let ((a, x, packed), (b, y, none)) = (day(false, seed, 60, renames), day(true, seed, 60, renames));
            // The very first version is there before the daemon is told not to pack.
            assert!(packed > none + 20, "seed {seed}: {packed} packed, {none}");
            if let Some((a, b)) = a.iter().zip(&b).find(|(a, b)| a != b) { panic!("seed {seed} {renames}: {a:?}\nwithout packing: {b:?}") }
            assert!(a.len() == b.len() && x == y, "seed {seed} {renames}");
        }
    }
}

/// One that somebody needs after all must not take as long as the file has been edited.
#[test]
fn an_old_version_is_never_far() {
    let mut s = sim("chain", "one\n", 1, -1);
    for n in 0..100 {
        s.now += Duration::from_secs(3);
        let text = s.read(500);
        s.save(500, &format!("{text}{n}\n"), n % 2 == 0);
        s.work(0);
        if n % 10 == 0 { end(&mut s); }
    }
    assert!((8..=32).contains(&s.core.longest()), "{}", s.core.longest());
}

/// Only files that were saved a moment ago are looked at each second. One that got another name
/// just then must be packed all the same.
#[test]
fn a_renamed_file_is_packed_too() {
    let mut s = sim("renamed", "one\n", 1, -1);
    for n in 0..6 {
        let text = s.read(500);
        s.save(500, &format!("{text}{n}\n"), false);
        s.work(0);
    }
    assert!(s.core.unpacked() > 2);
    let to = s.dir.join("other.txt");
    s.mv(&s.file.clone(), &to);
    for _ in 0..40 {
        s.now += Duration::from_secs(1);
        end(&mut s);
    }
    assert_eq!(s.core.unpacked(), 0);
}

/// The disk no longer gives back what we put there. The daemon goes on, nothing a peer wrote is
/// taken away, and the log says so.
#[test]
fn a_disk_that_fails_costs_no_edit_and_no_daemon() {
    let five: String = (0..60).map(|i| format!("line {i} of a file that is not small\n")).collect();
    // What it lost: the version A read, which is the oldest, or the current one, and with it all.
    for current in [false, true] {
        let mut s = sim(&format!("fails{current}"), &five, 1, -1);
        let was = s.read(100);
        for (pid, line) in [(200, "line 20 "), (300, "line 40 ")] {
            s.now += Duration::from_secs(5);
            let peer = s.read(pid);
            s.save(pid, &peer.replacen(line, &format!("by {pid}\n{line}"), 1), true);
            end(&mut s);
        }
        s.now += Duration::from_secs(5);
        assert_eq!(s.core.unpacked(), 0);
        s.core.lose(&s.file.clone(), current);
        s.save(100, &was.replacen("line 5 ", "by 100\nline 5 ", 1), true);
        s.work(0);
        let (text, log) = (fs::read_to_string(&s.file).unwrap(), fs::read_to_string(s.dir.join(".git/swarmd/log")).unwrap());
        assert!(text.contains("by 100\n") && log.contains("unreadable"), "{current}: {log}");
        // With the current text gone there is nothing to merge with but the file itself.
        assert!(current || text.contains("by 200\n") && text.contains("by 300\n"), "{text}");
        s.save(300, &format!("{text}more\n"), true);
        s.work(0);
        assert!(fs::read_to_string(&s.file).unwrap().ends_with("more\n"));
    }
}

/// Risk 5: if the spill disk loses every text stored on it, a later save from an older
/// version must never remove peers' edits (neither on an edited file nor after an untouched
/// adopted file is edited by two peers).
#[test]
fn spill_disk_loss_never_removes_peer_edits() {
    let five: String = (0..60).map(|i| format!("line {i} of a file that is not small\n")).collect();
    // 1. Two peers save, the history packs, the spill disk corrupts every spilled slot,
    //    then a third agent saves from the original version (by rename and in place).
    for by_rename in [true, false] {
        let mut s = sim(&format!("risk5-edited-{by_rename}"), &five, 1, -1);
        let was = s.read(100);
        for (pid, line) in [(200, "line 20 "), (300, "line 40 ")] {
            s.now += Duration::from_secs(5);
            let peer = s.read(pid);
            s.save(pid, &peer.replacen(line, &format!("by {pid}\n{line}"), 1), true);
            end(&mut s);
        }
        s.now += Duration::from_secs(5);
        assert_eq!(s.core.unpacked(), 0);
        s.core.spoil_disk(&s.file.clone());
        s.save(100, &was.replacen("line 5 ", "by 100\nline 5 ", 1), by_rename);
        s.work(0);
        let text = fs::read_to_string(&s.file).unwrap();
        assert!(text.contains("by 100\n") && text.contains("by 200\n") && text.contains("by 300\n"),
            "by_rename={by_rename} lost peer edit:\n{text}");
    }

    // 2. Untouched adopted file: A and B both read v0, spill disk corrupts v0,
    //    B saves v1, then A saves from v0 -> both B's and A's edits must survive.
    let mut s = sim("risk5-found", &five, 2, -1);
    let was_a = s.read(100);
    let was_b = s.read(200);
    s.work(0);
    assert_eq!(s.core.unpacked(), 0);
    s.core.spoil_disk(&s.file.clone());
    s.save(200, &was_b.replacen("line 20 ", "by 200\nline 20 ", 1), true);
    s.work(0);
    s.save(100, &was_a.replacen("line 5 ", "by 100\nline 5 ", 1), true);
    s.work(0);
    let text = fs::read_to_string(&s.file).unwrap();
    assert!(text.contains("by 100\n") && text.contains("by 200\n"), "lost B's edit:\n{text}");

    // 3. Defense-in-depth in mend(): if a current slot ever becomes unreadable while the
    //    user's file on disk still holds that version (e.g. displaced/late write), mend()
    //    reads the file back from disk instead of forgetting it.
    let mut s = sim("risk5-mend-disk", &five, 3, -1);
    let file = s.file.clone();
    let s0 = stamp_of(&fs::metadata(&file).unwrap());
    let was = s.read(100);
    let mut f = OpenOptions::new().read(true).write(true).open(&file).unwrap();
    let since = s.now;
    s.send(Ev::Opened { who: Arc::new([100]), stamp: s0, path: Some(file.clone()), again: false });
    s.work(0);
    for (pid, line) in [(200, "line 20 "), (300, "line 40 ")] {
        s.now += Duration::from_secs(5);
        let peer = s.read(pid);
        s.save(pid, &peer.replacen(line, &format!("by {pid}\n{line}"), 1), true);
        end(&mut s);
    }
    // `file` on disk still holds `by 200` + `by 300`, while `f` is the old unlinked inode.
    s.core.lose(&file, true);
    f.set_len(0).unwrap();
    use std::io::Seek;
    f.seek(std::io::SeekFrom::Start(0)).unwrap();
    f.write_all(was.replacen("line 5 ", "by 100\nline 5 ", 1).as_bytes()).unwrap();
    s.close(f, Arc::new([100]), Some(s0), since);
    s.work(0);
    let text = fs::read_to_string(&file).unwrap();
    assert!(text.contains("by 100\n") && text.contains("by 200\n") && text.contains("by 300\n"),
        "mend() did not recover current text from disk:\n{text}");
}
