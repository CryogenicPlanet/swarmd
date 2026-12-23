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
    let utf8 = ["", " é ©", " 日 本", " → 👍", " è ©", " → 👌"];
    let text: String = (0..30).map(|i| format!("start {i}{}\n", utf8[i % utf8.len()])).collect();
    let mut s = sim(&format!("day{seed}{plain}{renames}"), &text, seed, -1);
    s.core.plain = plain;
    let (list, other, bak) = (s.file.clone(), s.dir.join("other.txt"), s.dir.join("list.txt~"));
    let mut mind: Vec<Vec<String>> = vec![vec![text]; 4]; // what each has read
    let mut packed = 0;
    for step in 0..steps {
        s.now += Duration::from_millis([1, 50, 800, 3000, 6000, 20_000][r.below(6)]);
        // The news of a rename can be late, and then a merge has the file under its other name.
        if !s.file.exists() { s.file = [&list, &other].into_iter().find(|p| p.exists()).unwrap_or(&list).clone() }
        if !s.file.exists() { s.write("list.txt", 99, "start again é © 日 本 → 👍\n") }
        let a = r.below(4);
        let pid = 100 + a as i32;
        // Mostly what it read last, now and then something from long ago.
        let k = mind[a].len() - 1 - if r.below(4) == 0 { r.below(mind[a].len()) } else { 0 };
        let was = mind[a][k].clone();
        let mut text = was.clone();
        let pick = r.below(30);
        let at = text.find(&format!("start {pick}")).unwrap_or(text.len());
        let tag = utf8[r.below(utf8.len())];
        text.insert_str(at, &format!("{step} by {a}{tag}\n"));
        if r.below(3) == 0 { text = text.replacen("start", if r.below(2) == 0 { "changed" } else { "é日→" }, 1) }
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
    // Test both in place (`merge()` calls `mend()`) and by rename (`Ev::Moved` calls `mend()`).
    for by_rename in [false, true] {
        for current in [false, true] {
            let mut s = sim(&format!("fails-{by_rename}-{current}"), &five, 1, -1);
            let was = s.read(100);
            for (pid, line) in [(200, "line 20 "), (300, "line 40 ")] {
                s.now += Duration::from_secs(5);
                let peer = s.read(pid);
                s.save(pid, &peer.replacen(line, &format!("by {pid}\n{line}"), 1), true);
                end(&mut s);
            }
            s.now += Duration::from_secs(5);
            assert_eq!(s.core.unpacked(), 0);
            let lost_before = crate::daemon::LOST_UNREADABLE_HEAD.load(std::sync::atomic::Ordering::Relaxed);
            s.core.lose(&s.file.clone(), current);
            s.save(100, &was.replacen("line 5 ", "by 100\nline 5 ", 1), by_rename);
            s.work(0);
            let lost_after = crate::daemon::LOST_UNREADABLE_HEAD.load(std::sync::atomic::Ordering::Relaxed);
            let (text, log) = (fs::read_to_string(&s.file).unwrap(), fs::read_to_string(s.dir.join(".git/swarmd/log")).unwrap());
            assert!(text.contains("by 100\n") && log.contains("unreadable"), "by_rename={by_rename} current={current}: {log}");
            // With the current text gone there is nothing to merge with: mend() must shout LOST and count it.
            if current {
                assert!(log.contains("LOST") && log.contains("unreadable head"), "by_rename={by_rename}: expected LOST in log: {log}");
                assert_eq!(lost_after, lost_before + 1, "by_rename={by_rename}: expected LOST_UNREADABLE_HEAD to increment");
            } else {
                assert!(!log.contains("LOST"), "by_rename={by_rename}: unexpected LOST in log when head was intact: {log}");
                assert_eq!(lost_after, lost_before, "by_rename={by_rename}: head was intact; LOST_UNREADABLE_HEAD must not increment");
                assert!(text.contains("by 200\n") && text.contains("by 300\n"), "{text}");
            }
            s.save(300, &format!("{text}more\n"), true);
            s.work(0);
            assert!(fs::read_to_string(&s.file).unwrap().ends_with("more\n"));
        }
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

/// Concurrent version reads (`infer` and `undo`) at the exact instant the background packer
/// holds a head that is only half packed (LZ4 bytes computed, state not yet swapped).
#[test]
fn concurrent_infer_and_undo_while_head_is_half_packed() {
    let base: String = (0..80).map(|i| format!("line {i} of a file that compresses well\n")).collect();
    let mut s = sim("halfpack-read", &base, 11, -1);
    let file = s.file.clone();
    let v0 = s.read(100);
    let v0_b = s.read(200);
    s.now += Duration::from_secs(5);
    s.save(200, &v0_b.replacen("line 20 ", "by 200\nline 20 ", 1), true);
    end(&mut s);

    // Freeze a packer thread halfway through LZ4-packing the current head (v1).
    let h1 = s.core.head_of(&file).expect("saved head should be Raw::Mem");
    let entered1 = Arc::new(std::sync::Barrier::new(2));
    let resume1 = Arc::new(std::sync::Barrier::new(2));
    let (h1_t, e1, r1) = (h1.clone(), entered1.clone(), resume1.clone());
    let t1 = std::thread::spawn(move || h1_t.pack_with_pause(&e1, &r1));
    entered1.wait();

    // 1. While v1 is half-packed, a colliding save from v0 runs `infer` and merges against v1.
    s.now += Duration::from_secs(5);
    s.save(100, &v0.replacen("line 5 ", "by 100\nline 5 ", 1), true);
    end(&mut s);
    let merged = fs::read_to_string(&file).unwrap();
    assert!(merged.contains("by 100\n") && merged.contains("by 200\n"), "infer/merge failed mid-pack:\n{merged}");

    // 2. Now freeze a second packer thread halfway through packing the new merged head (v2),
    //    then have agent 300 read v2 and save exact v0 (undo) while v2 is half-packed.
    let h2 = s.core.head_of(&file).expect("merged head should be Raw::Mem");
    let entered2 = Arc::new(std::sync::Barrier::new(2));
    let resume2 = Arc::new(std::sync::Barrier::new(2));
    let (h2_t, e2, r2) = (h2.clone(), entered2.clone(), resume2.clone());
    let t2 = std::thread::spawn(move || h2_t.pack_with_pause(&e2, &r2));
    entered2.wait();

    let seen_v2 = s.read(300);
    assert_eq!(seen_v2, merged);
    s.now += Duration::from_secs(5);
    s.save(300, &v0, true);
    end(&mut s);
    assert_eq!(fs::read_to_string(&file).unwrap(), v0, "undo failed while head was half-packed");

    // Let both half-packed heads finish swapping to LZ4 and verify everything still unpacks cleanly.
    resume1.wait();
    resume2.wait();
    t1.join().unwrap();
    t2.join().unwrap();
    assert!(h1.ram_bytes() < base.len() / 2 && h2.ram_bytes() < base.len() / 2,
        "heads did not compress after resume: {} / {}", h1.ram_bytes(), h2.ram_bytes());
    s.core.check();

    // 3. Hammer concurrent packing while running colliding saves and undos.
    let mut s = sim("halfpack-race", &base, 12, -1);
    let file = s.file.clone();
    let orig = s.read(100);
    for step in 0..80 {
        s.now += Duration::from_secs(3);
        let cur = s.read(200);
        let next = if step % 5 == 4 { orig.clone() } else { cur.replacen("line 40 ", &format!("r{step}\nline 40 "), 1) };
        let h = s.core.head_of(&file);
        let packer = h.map(|h| std::thread::spawn(move || h.pack_now()));
        s.save(200, &next, step % 2 == 0);
        end(&mut s);
        if let Some(p) = packer { p.join().unwrap(); }
        assert_eq!(fs::read_to_string(&file).unwrap(), next, "mismatch at step {step}");
    }
    s.core.check();
}

/// A real crash (`SIGKILL`) while a packer thread holds a head that is only half packed must
/// leave every user file intact on disk, leave no `old-*` spill files in `.git/swarmd`, and
/// allow a fresh daemon to adopt the directory and merge subsequent edits cleanly.
#[test]
fn crash_while_old_thread_holds_half_packed_head() {
    const ENV: &str = "SWARM_TEST_CRASH_MIDPACK_DIR";
    let base: String = (0..80).map(|i| format!("line {i} of a file that compresses well\n")).collect();

    if let Ok(dir_str) = std::env::var(ENV) {
        // Child process: merge two colliding edits, then freeze mid-pack and wait to be SIGKILLed.
        let dir = PathBuf::from(&dir_str);
        let staging = dir.join(".git/swarmd");
        let file = dir.join("list.txt");
        let ino = unsafe { libc::inotify_init1(libc::IN_CLOEXEC) };
        let held = crate::daemon::Held::default();
        let mut core = Core::new(
            dir.clone(), staging.clone(), open_tree(&dir, &staging).unwrap(),
            File::create(staging.join("log")).unwrap(), None, Default::default(), ino, Default::default(), held.clone(),
        );
        core.adopt(&dir);
        let now = core.now;
        let mut s = Sim { dir, file: file.clone(), core, queues: [VecDeque::new(), VecDeque::new()], seen: Default::default(), now, r: Rng(13), held, changing: false };
        let v0_a = s.read(100);
        let v0_b = s.read(200);
        s.now += Duration::from_secs(5);
        s.save(200, &v0_b.replacen("line 20 ", "by 200\nline 20 ", 1), true);
        end(&mut s);
        s.now += Duration::from_secs(5);
        s.save(100, &v0_a.replacen("line 5 ", "by 100\nline 5 ", 1), true);
        end(&mut s);
        let h = s.core.head_of(&file).expect("head should be Raw::Mem");
        let entered = Arc::new(std::sync::Barrier::new(2));
        let resume = Arc::new(std::sync::Barrier::new(2));
        let (h_t, e_t, r_t) = (h.clone(), entered.clone(), resume.clone());
        let _t = std::thread::spawn(move || h_t.pack_with_pause(&e_t, &r_t));
        entered.wait();
        // Signal parent that the head is currently half-packed, then park until SIGKILL
        // (leaving `_t` frozen on `resume.wait()` holding the half-packed head).
        println!("MIDPACK_READY");
        let _ = std::io::stdout().flush();
        std::thread::park();
        return;
    }

    // Parent process: prepare project, spawn child, SIGKILL it mid-pack, then verify recovery.
    let dir = PathBuf::from("/dev/shm").join(format!("swarmd-crash-midpack-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let staging = dir.join(".git/swarmd");
    fs::create_dir_all(&staging).unwrap();
    let file = dir.join("list.txt");
    fs::write(&file, &base).unwrap();

    let exe = std::env::current_exe().unwrap();
    let mut child = std::process::Command::new(exe)
        .args(["--exact", "sim::packed::crash_while_old_thread_holds_half_packed_head", "--nocapture"])
        .env(ENV, &dir)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();

    use std::io::{BufRead, BufReader};
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    let mut ready = false;
    while reader.read_line(&mut line).unwrap_or(0) > 0 {
        if line.contains("MIDPACK_READY") { ready = true; break; }
        line.clear();
    }
    assert!(ready, "child never reached MIDPACK_READY");

    // Kill the child hard while its packer holds the half-packed head and open unlinked spill file.
    unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGKILL); }
    let status = child.wait().unwrap();
    assert!(!status.success(), "child should have been terminated by SIGKILL");

    // 1. User file on disk is completely intact with both merged edits.
    let on_disk = fs::read_to_string(&file).unwrap();
    assert!(on_disk.contains("by 100\n") && on_disk.contains("by 200\n"),
        "file damaged after mid-pack SIGKILL:\n{on_disk}");

    // 2. No leftover `old-*` spill files remain in `.git/swarmd`.
    let leftovers: Vec<_> = fs::read_dir(&staging).unwrap().flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("old-"))
        .collect();
    assert!(leftovers.is_empty(), "leftover spill files after SIGKILL: {leftovers:?}");

    // 3. A fresh daemon cleanly adopts the directory and merges new colliding edits on top.
    let ino = unsafe { libc::inotify_init1(libc::IN_CLOEXEC) };
    let held = crate::daemon::Held::default();
    let mut core = Core::new(
        dir.clone(), staging.clone(), open_tree(&dir, &staging).unwrap(),
        File::create(staging.join("log")).unwrap(), None, Default::default(), ino, Default::default(), held.clone(),
    );
    core.adopt(&dir);
    let now = core.now;
    let mut s = Sim { dir: dir.clone(), file: file.clone(), core, queues: [VecDeque::new(), VecDeque::new()], seen: Default::default(), now, r: Rng(14), held, changing: false };
    let r3 = s.read(300);
    let r4 = s.read(400);
    s.now += Duration::from_secs(5);
    s.save(300, &r3.replacen("line 40 ", "by 300\nline 40 ", 1), true);
    end(&mut s);
    s.now += Duration::from_secs(5);
    s.save(400, &r4.replacen("line 60 ", "by 400\nline 60 ", 1), true);
    end(&mut s);
    let after = fs::read_to_string(&file).unwrap();
    assert!(after.contains("by 100\n") && after.contains("by 200\n") && after.contains("by 300\n") && after.contains("by 400\n"),
        "post-crash restart lost edits:\n{after}");
    s.core.check();
    let _ = fs::remove_dir_all(&dir);
}

/// When the pending-delta queue bound is 0 (always full) OR the `"old"` thread dies mid-run,
/// `Core` computes deltas and head compression synchronously on the merge thread without
/// dropping versions, panicking, or losing any colliding edit or undo.
#[test]
fn dead_old_thread_and_full_queue_never_lose_edits() {
    let base: String = (0..80).map(|i| format!("line {i} of a compressible file\n")).collect();
    for mode in ["full_queue", "dead_thread"] {
        let mut s = sim(&format!("fallback-{mode}"), &base, 21, -1);
        let file = s.file.clone();
        if mode == "full_queue" { s.core.set_pending_cap(0); } else { s.core.kill_old_thread(); }
        let v0_a = s.read(100);
        let v0_b = s.read(200);
        s.now += Duration::from_secs(5);
        s.save(200, &v0_b.replacen("line 20 ", "by 200\nline 20 ", 1), true);
        end(&mut s);
        assert_eq!(s.core.pending_count(&file), 0, "{mode} must not queue pending cells");
        assert_eq!(s.core.unpacked(), 0, "{mode} must pack synchronously");
        s.now += Duration::from_secs(5);
        s.save(100, &v0_a.replacen("line 5 ", "by 100\nline 5 ", 1), false);
        end(&mut s);
        let merged = fs::read_to_string(&file).unwrap();
        assert!(merged.contains("by 100\n") && merged.contains("by 200\n"), "{mode} lost edit:\n{merged}");
        // Undo still works too.
        let _ = s.read(300);
        s.now += Duration::from_secs(5);
        s.save(300, &v0_a, true);
        end(&mut s);
        assert_eq!(fs::read_to_string(&file).unwrap(), v0_a, "{mode} undo failed");
        assert_eq!(s.core.pending_count(&file), 0);
        s.core.check();
    }
}

/// Concurrent `infer` and `undo` at the exact instant `"old"` is halfway through computing a
/// reverse delta (`DeltaCell` has computed the delta bytes, state not yet swapped to `Done`).
#[test]
fn concurrent_infer_and_undo_while_delta_is_under_way() {
    let base: String = (0..80).map(|i| format!("line {i} of a file with enough lines\n")).collect();
    let mut s = sim("middelta-read", &base, 22, -1);
    let file = s.file.clone();
    let v0_a = s.read(100);
    let v0_b = s.read(200);
    s.now += Duration::from_secs(5);
    s.save(200, &v0_b.replacen("line 20 ", "by 200\nline 20 ", 1), true);
    end(&mut s);

    // Put v0 into a controlled pending delta state and freeze a worker halfway through delta().
    let (cell, next) = s.core.make_pending(&file, 0).expect("v0 should exist");
    let entered = Arc::new(std::sync::Barrier::new(2));
    let resume = Arc::new(std::sync::Barrier::new(2));
    let (c_t, n_t, e_t, r_t) = (cell.clone(), next.clone(), entered.clone(), resume.clone());
    let worker = std::thread::spawn(move || c_t.finish_with_pause(&n_t, &e_t, &r_t));
    entered.wait();

    // 1. While v0's delta is in flight, agent 100 saves from v0 -> `infer` reads v0 through Pending.
    s.now += Duration::from_secs(5);
    s.save(100, &v0_a.replacen("line 5 ", "by 100\nline 5 ", 1), true);
    end(&mut s);
    let merged = fs::read_to_string(&file).unwrap();
    assert!(merged.contains("by 100\n") && merged.contains("by 200\n"), "infer/merge failed mid-delta:\n{merged}");

    // 2. While v0's delta is STILL in flight, agent 300 reads head and undoes back to exact v0.
    let seen = s.read(300);
    assert_eq!(seen, merged);
    s.now += Duration::from_secs(5);
    s.save(300, &v0_a, true);
    end(&mut s);
    assert_eq!(fs::read_to_string(&file).unwrap(), v0_a, "undo failed mid-delta");

    // 3. Release the worker so the delta finishes, then sweep and confirm `Raw::Pending` unwraps inline.
    resume.wait();
    worker.join().unwrap();
    assert!(cell.is_done() && cell.ram_bytes() < 200, "delta should be small: {}", cell.ram_bytes());
    let deadline = Instant::now() + Duration::from_secs(5);
    while s.core.pending_count(&file) > 0 && Instant::now() < deadline {
        s.now += Duration::from_secs(1);
        end(&mut s);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(s.core.pending_count(&file), 0, "sweep should unwrap finished Raw::Pending cells");
    s.core.check();
}

/// Real `SIGKILL` crash while a worker thread holds a retired version halfway through computing
/// its reverse delta: disk stays intact, no `old-*` spill files remain, and restart merges cleanly.
#[test]
fn crash_while_old_thread_computes_delta() {
    const ENV: &str = "SWARM_TEST_CRASH_MIDDELTA_DIR";
    let base: String = (0..80).map(|i| format!("line {i} of a file with enough lines\n")).collect();

    if let Ok(dir_str) = std::env::var(ENV) {
        let dir = PathBuf::from(&dir_str);
        let staging = dir.join(".git/swarmd");
        let file = dir.join("list.txt");
        let ino = unsafe { libc::inotify_init1(libc::IN_CLOEXEC) };
        let held = crate::daemon::Held::default();
        let mut core = Core::new(
            dir.clone(), staging.clone(), open_tree(&dir, &staging).unwrap(),
            File::create(staging.join("log")).unwrap(), None, Default::default(), ino, Default::default(), held.clone(),
        );
        core.adopt(&dir);
        let now = core.now;
        let mut s = Sim { dir, file: file.clone(), core, queues: [VecDeque::new(), VecDeque::new()], seen: Default::default(), now, r: Rng(23), held, changing: false };
        let v0_a = s.read(100);
        let v0_b = s.read(200);
        s.now += Duration::from_secs(5);
        s.save(200, &v0_b.replacen("line 20 ", "by 200\nline 20 ", 1), true);
        end(&mut s);
        s.now += Duration::from_secs(5);
        s.save(100, &v0_a.replacen("line 5 ", "by 100\nline 5 ", 1), true);
        end(&mut s);
        let (cell, next) = s.core.make_pending(&file, 0).expect("v0 should exist");
        let entered = Arc::new(std::sync::Barrier::new(2));
        let resume = Arc::new(std::sync::Barrier::new(2));
        let (c_t, n_t, e_t, r_t) = (cell, next, entered.clone(), resume);
        let _t = std::thread::spawn(move || c_t.finish_with_pause(&n_t, &e_t, &r_t));
        entered.wait();
        println!("MIDDELTA_READY");
        let _ = std::io::stdout().flush();
        std::thread::park();
        return;
    }

    let dir = PathBuf::from("/dev/shm").join(format!("swarmd-crash-middelta-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let staging = dir.join(".git/swarmd");
    fs::create_dir_all(&staging).unwrap();
    let file = dir.join("list.txt");
    fs::write(&file, &base).unwrap();

    let exe = std::env::current_exe().unwrap();
    let mut child = std::process::Command::new(exe)
        .args(["--exact", "sim::packed::crash_while_old_thread_computes_delta", "--nocapture"])
        .env(ENV, &dir)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();

    use std::io::{BufRead, BufReader};
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    let mut ready = false;
    while reader.read_line(&mut line).unwrap_or(0) > 0 {
        if line.contains("MIDDELTA_READY") { ready = true; break; }
        line.clear();
    }
    assert!(ready, "child never reached MIDDELTA_READY");

    unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGKILL); }
    let status = child.wait().unwrap();
    assert!(!status.success(), "child should have been terminated by SIGKILL");

    let on_disk = fs::read_to_string(&file).unwrap();
    assert!(on_disk.contains("by 100\n") && on_disk.contains("by 200\n"),
        "file damaged after mid-delta SIGKILL:\n{on_disk}");

    let leftovers: Vec<_> = fs::read_dir(&staging).unwrap().flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("old-"))
        .collect();
    assert!(leftovers.is_empty(), "leftover spill files after SIGKILL: {leftovers:?}");

    let ino = unsafe { libc::inotify_init1(libc::IN_CLOEXEC) };
    let held = crate::daemon::Held::default();
    let mut core = Core::new(
        dir.clone(), staging.clone(), open_tree(&dir, &staging).unwrap(),
        File::create(staging.join("log")).unwrap(), None, Default::default(), ino, Default::default(), held.clone(),
    );
    core.adopt(&dir);
    let now = core.now;
    let mut s = Sim { dir: dir.clone(), file: file.clone(), core, queues: [VecDeque::new(), VecDeque::new()], seen: Default::default(), now, r: Rng(24), held, changing: false };
    let r3 = s.read(300);
    let r4 = s.read(400);
    s.now += Duration::from_secs(5);
    s.save(300, &r3.replacen("line 40 ", "by 300\nline 40 ", 1), true);
    end(&mut s);
    s.now += Duration::from_secs(5);
    s.save(400, &r4.replacen("line 60 ", "by 400\nline 60 ", 1), true);
    end(&mut s);
    let after = fs::read_to_string(&file).unwrap();
    assert!(after.contains("by 100\n") && after.contains("by 200\n") && after.contains("by 300\n") && after.contains("by 400\n"),
        "post-crash restart lost edits:\n{after}");
    s.core.check();
    let _ = fs::remove_dir_all(&dir);
}

/// Setting a warm file aside as a backup (`list.txt` -> `list.txt~`) and renaming a file onto a
/// previously warm name must not alias `Hist.warm` or hide either file from being packed.
#[test]
fn backup_and_rename_do_not_hide_file_from_warm_pack() {
    let base: String = (0..60).map(|i| format!("line {i}\n")).collect();
    let mut s = sim("warm-alias", &base, 25, -1);
    let file = s.file.clone();
    let bak = s.dir.join("list.txt~");
    let other = s.dir.join("other.txt");

    // Rapid saves leave `file` unpacked and marked warm=true.
    for k in 0..4 {
        let t = s.read(100);
        s.save(100, &format!("{t}edit {k}\n"), false);
        s.work(0);
    }
    assert!(s.core.unpacked() > 0);

    // 1. Set aside `list.txt` -> `list.txt~` while `list.txt` is warm, then write a new `list.txt`.
    s.mv(&file, &bak);
    s.write("list.txt", 100, &format!("{base}fresh\n"));
    s.work(0);
    // Original keeps its own `Hist` (with `by_pid_ok == true`), backup has its own `Hist` (`by_pid_ok == false`).
    assert!(s.core.by_pid_enabled(&file), "original should keep by_pid after set_aside");
    assert!(!s.core.by_pid_enabled(&bak), "backup copy should run without by_pid after set_aside");
    // Advance past WARM (2 s) and sweep: BOTH `list.txt` and `list.txt~` must be packed promptly
    // (well before the 30 s full scan).
    for _ in 0..5 {
        s.now += Duration::from_secs(1);
        end(&mut s);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(s.core.unpacked(), 0, "backup or original stayed unpacked after warm sweep");
    assert_eq!(s.core.pending_count(&file), 0);
    assert_eq!(s.core.pending_count(&bak), 0);

    // 2. Make `other.txt` warm with rapid saves, then rename `other.txt` onto `list.txt`.
    s.write("other.txt", 200, &format!("{base}o0\n"));
    s.work(0);
    for k in 1..4 {
        s.file = other.clone();
        let t = s.read(200);
        s.save(200, &format!("{t}o{k}\n"), false);
        s.work(0);
    }
    s.mv(&other, &file);
    s.work(0);
    for _ in 0..5 {
        s.now += Duration::from_secs(1);
        end(&mut s);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(s.core.unpacked(), 0, "renamed file onto warm name stayed unpacked");
    assert_eq!(s.core.pending_count(&file), 0);
    s.core.check();
}

/// Seam 1: `remember_snapshot` inserts an unpublished snapshot at `pos = q.len() - 1` (behind
/// `head`). If `q[pos - 1]` is a reverse `Text::Delta` anchored on `head`, shifting `head` to
/// `pos + 1` must not leave `q[pos - 1]` applying its delta against the snapshot instead of `head`.
#[test]
fn remember_snapshot_on_packed_delta_preserves_every_version() {
    let base: String = (0..60).map(|i| format!("line {i} of a compressible file for snapshot delta test\n")).collect();
    let mut s = sim("seam1-snap-delta", &base, 31, -1);
    let f = s.file.clone();

    // Build a packed history where versions before `head` are reverse `Text::Delta`s anchored on `head`.
    let mut cur = base.clone();
    let mut saved_v1 = String::new();
    let mut s_v1 = stamp_of(&fs::metadata(&f).unwrap());
    for k in 1..=5 {
        let r = s.read(100 + k);
        cur = r.replacen(&format!("line {} ", k * 5), &format!("edit-{k}\nline {} ", k * 5), 1);
        s.save(100 + k, &cur, false);
        s.now += Duration::from_secs(3);
        end(&mut s);
        std::thread::sleep(Duration::from_millis(10));
        if k == 1 {
            saved_v1 = cur.clone();
            s_v1 = stamp_of(&fs::metadata(&f).unwrap());
        }
    }
    // Settle all pending deltas so `q[head - 1]` is a materialized `Text::Delta`.
    for _ in 0..10 {
        s.now += Duration::from_secs(1);
        end(&mut s);
        if s.core.pending_count(&f) == 0 && s.core.longest() > 0 { break }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(s.core.longest() > 0, "expected reverse delta chain before snapshot");

    // Reader 500 opens current head, writes only the first 25 lines with SNAP_EDIT, and pauses ->
    // `CloseMode::Snapshot` triggers `remember_snapshot` directly behind `head`.
    let s_head = stamp_of(&fs::metadata(&f).unwrap());
    let p500: crate::daemon::Line = Arc::new([500]);
    s.core.handle(Ev::Opened { who: p500.clone(), stamp: s_head, path: Some(f.clone()), again: false });
    let half: String = cur.lines().take(25).map(|l| format!("{l}\n")).collect::<String>()
        .replacen("line 3 ", "SNAP_EDIT\nline 3 ", 1);
    fs::write(&f, &half).unwrap();
    let h_snap = File::open(&f).unwrap();
    let (s_snap, b_snap) = slurp(&h_snap).unwrap();
    s.core.now = s.now;
    s.core.at = s.now;
    s.core.handle(Ev::Closed {
        path: f.clone(), tid: 500, who: p500, since: s.now, opened: Some(s_head),
        stamp: s_snap, body: b_snap, pin: h_snap, mode: CloseMode::Snapshot, reclosed: false, write_only: false,
    });

    // Every single version in history (including all pre-snapshot versions and the snapshot) must
    // unpack byte-for-byte identically to its recorded plain text.
    s.core.check();

    // Follow up with both an `r+` edit from the snapshot AND a colliding edit from packed `v1`.
    let p501: crate::daemon::Line = Arc::new([501]);
    s.core.handle(Ev::Opened { who: p501.clone(), stamp: s_snap, path: Some(f.clone()), again: false });
    let rplus_body = half.replacen("line 12 ", "RPLUS_EDIT\nline 12 ", 1);
    let pin501 = File::open(&f).unwrap();
    s.core.handle(Ev::Closed {
        path: f.clone(), tid: 501, who: p501, since: s.now, opened: Some(s_snap),
        stamp: (s_snap.0, s_snap.1 + 1_000_000_001, rplus_body.len() as u64), body: rplus_body.into(),
        pin: pin501, mode: CloseMode::Normal, reclosed: false, write_only: false,
    });

    let p502: crate::daemon::Line = Arc::new([502]);
    s.core.handle(Ev::Opened { who: p502.clone(), stamp: s_v1, path: Some(f.clone()), again: false });
    let old_edit = saved_v1.replacen("line 45 ", "FROM_PACKED_V1\nline 45 ", 1);
    let pin502 = File::open(&f).unwrap();
    s.core.handle(Ev::Closed {
        path: f.clone(), tid: 502, who: p502, since: s.now, opened: None,
        stamp: (s_v1.0, s_v1.1 + 2_000_000_002, old_edit.len() as u64), body: old_edit.into(),
        pin: pin502, mode: CloseMode::Normal, reclosed: false, write_only: false,
    });

    for _ in 0..5 {
        s.now += Duration::from_secs(3);
        end(&mut s);
        std::thread::sleep(Duration::from_millis(10));
    }
    s.core.check();
    let final_txt = fs::read_to_string(&f).unwrap();
    for needle in ["edit-1\n", "edit-5\n", "SNAP_EDIT\n", "RPLUS_EDIT\n", "FROM_PACKED_V1\n", "line 59 "] {
        assert!(final_txt.contains(needle), "missing {needle:?} in:\n{final_txt}");
    }
}

/// Seam 2: `remember_snapshot` assigns `id = self.ids > head.id` and inserts behind `head`,
/// breaking `q`'s strictly ascending `id` order required by `q.binary_search_by_key` in
/// `by_pid_seen`. On a history with `by_pid` active (and packed deltas), triggering
/// `remember_snapshot` must still unpack every version identically and infer exact bases.
#[test]
fn remember_snapshot_with_active_by_pid_preserves_infer_and_versions() {
    let base: String = (0..60).map(|i| format!("line {i} of a file for by_pid snapshot test\n")).collect();
    let mut s = sim("seam2-bypid-snap", &base, 32, -1);
    let f = s.file.clone();

    // Push 28 versions (> INDEX_AT = 24) so `by_pid` promotes to Active and older versions pack.
    let mut cur = base.clone();
    let mut v10_text = String::new();
    let mut v10_stamp = stamp_of(&fs::metadata(&f).unwrap());
    for k in 1..=28 {
        let r = s.read(1000 + k);
        cur = r.replacen("line 30 ", &format!("v{k}\nline 30 "), 1);
        s.save(1000 + k, &cur, false);
        s.now += Duration::from_secs(3);
        end(&mut s);
        if k == 10 {
            v10_text = cur.clone();
            v10_stamp = stamp_of(&fs::metadata(&f).unwrap());
        }
    }
    for _ in 0..10 {
        s.now += Duration::from_secs(1);
        end(&mut s);
        if s.core.pending_count(&f) == 0 && s.core.longest() > 0 { break }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(s.core.by_pid_active(&f), "expected by_pid Active after 28 versions");
    assert!(s.core.longest() > 0, "expected packed reverse deltas before snapshot");

    // Reader 700 reads current `head` (whose id will be shifted right of the snapshot's higher id);
    // Reader 701 reads `v10`.
    let s_head = stamp_of(&fs::metadata(&f).unwrap());
    let p700: crate::daemon::Line = Arc::new([700]);
    let p701: crate::daemon::Line = Arc::new([701]);
    let p500: crate::daemon::Line = Arc::new([500]);
    s.core.now = s.now;
    s.core.at = s.now;
    s.core.handle(Ev::Opened { who: p700.clone(), stamp: s_head, path: Some(f.clone()), again: false });
    s.core.handle(Ev::Opened { who: p701.clone(), stamp: v10_stamp, path: Some(f.clone()), again: false });
    s.core.handle(Ev::Opened { who: p500.clone(), stamp: s_head, path: Some(f.clone()), again: false });

    // Writer 500 writes an incomplete mid-line snapshot (kept aside via `remember_snapshot` behind
    // `head`), leaving `head` at `q.len() - 1` with `q[pos].id > q[pos + 1].id`.
    let cut = "line 0 of a file for by_pid snapshot test\nline 1 CUT_MIDLINE";
    let s_snap: crate::Stamp = (s_head.0, s_head.1 + 1_000_000_001, cut.len() as u64);
    let pin500 = File::open(&f).unwrap();
    s.core.handle(Ev::Closed {
        path: f.clone(), tid: 500, who: p500, since: s.now, opened: Some(s_head),
        stamp: s_snap, body: cut.into(), pin: pin500, mode: CloseMode::Snapshot, reclosed: false, write_only: false,
    });
    s.core.check();

    // Now reader 700 (who read `head` BEFORE the snapshot!) saves an edit. If `by_pid` stayed
    // Active, `q.binary_search_by_key(&head_id)` fails on the out-of-order `[..., snap_id, head_id]`
    // deque and disagrees with the full walk in `checked()`!
    let edit700 = cur.replacen("line 5 ", "BY_700\nline 5 ", 1);
    let pin700 = File::open(&f).unwrap();
    s.core.handle(Ev::Closed {
        path: f.clone(), tid: 700, who: p700, since: s.now, opened: None,
        stamp: (s_head.0, s_head.1 + 2_000_000_002, edit700.len() as u64), body: edit700.into(),
        pin: pin700, mode: CloseMode::Normal, reclosed: false, write_only: false,
    });

    // Reader 701 (who read `v10`) also saves an edit.
    let edit701 = v10_text.replacen("line 50 ", "BY_701\nline 50 ", 1);
    let pin701 = File::open(&f).unwrap();
    s.core.handle(Ev::Closed {
        path: f.clone(), tid: 701, who: p701, since: s.now, opened: None,
        stamp: (s_head.0, s_head.1 + 3_000_000_003, edit701.len() as u64), body: edit701.into(),
        pin: pin701, mode: CloseMode::Normal, reclosed: false, write_only: false,
    });

    assert!(!s.core.by_pid_enabled(&f), "by_pid must be disabled after remember_snapshot breaks id order");
    s.core.check();
    let final_txt = fs::read_to_string(&f).unwrap();
    for needle in ["v1\n", "v28\n", "BY_700\n", "BY_701\n", "line 59 "] {
        assert!(final_txt.contains(needle), "missing {needle:?} in:\n{final_txt}");
    }
}
