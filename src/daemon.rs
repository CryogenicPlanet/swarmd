//! The daemon: many writers, ONE directory, no hooks, nothing for agents to know.
//! Needs CAP_SYS_ADMIN.
//!
//! Creates, deletes, renames and mkdirs are left to the filesystem: there is one
//! directory, so everyone sees them at once. Only file CONTENT needs help, when
//! two saves start from the same version.
//!
//! Losing a save means its bytes vanished before we read them. fanotify closes
//! that: OPEN_PERM pauses each open until we answer and hands us an fd, so
//!   - a temp file's bytes outlive another rename landing on top of it, and
//!   - an in-place writer cannot truncate until the previous save is read.
use super::*;
use crate::{alert, pack::{self, Spill, Text}};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::cell::OnceCell;
use std::collections::{BTreeSet, HashSet, VecDeque};
use std::fs::File;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileExt, MetadataExt};
use std::sync::mpsc::{RecvTimeoutError, Sender, SyncSender, TrySendError, channel, sync_channel};

fn skipped(d: &Path) -> bool { d.file_name().and_then(|n| n.to_str()).is_some_and(|n| SKIP.contains(&n)) }

fn has_skipped(root: &Path, p: &Path) -> bool {
    p.strip_prefix(root).ok().is_some_and(|r| r.components().any(|c| c.as_os_str().to_str().is_some_and(|n| SKIP.contains(&n))))
}

const SKIP: [&str; 8] = [".git", "node_modules", "target", "dist", ".next", ".venv", "__pycache__", ".cache"];
const MAX: u64 = 8 << 20;
/// History kept per file, in bytes. Big files keep fewer versions.
const HISTORY: usize = 256 << 20;
/// How long a slow tool may sit on what it read.
const KEEP: Duration = Duration::from_secs(600);
/// A version is packed once it has not been current, or has been current and left alone, for this
/// long. Most of what `infer` compares is then still unpacked.
const WARM: Duration = Duration::from_secs(2);
/// To get one version back, unpack at most this many.
const CHAIN: usize = 32;
/// How long rename-following (`moved`), echo detection, settled-file checks, and the
/// unknown-lineage fallback treat a recent move/version as fresh.
const MOVE_WINDOW: Duration = Duration::from_secs(2);
/// Claude Code reads a file again right before it saves: 5 to 16 ms before, a bit more on a busy
/// machine. A program that always does so made its save from the version it read last.
const REREAD: Duration = Duration::from_millis(100);
/// How long we remember which versions a program opened. One opened that lately can be what a
/// save was made from, whatever the program usually does.
const LOOKS: Duration = Duration::from_millis(500);

pub fn stamp_of(m: &fs::Metadata) -> Stamp {
    (m.ino(), nanos(m.mtime(), m.mtime_nsec()), m.size())
}

fn stamp_of_stat(st: &libc::stat) -> Stamp {
    (st.st_ino, nanos(st.st_mtime, st.st_mtime_nsec), st.st_size as u64)
}

/// Two times are the same here only if they are, or 584 years apart.
/// The time in a file's stamp can be this much too early: Linux takes it from a clock that ticks.
const TICK: Duration = Duration::from_millis(20);

/// When it was last written to, going by its stamp. A program can set that, so check it.
#[cfg_attr(test, allow(dead_code))]
fn last_write(s: Stamp) -> Option<Instant> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?;
    Instant::now().checked_sub(now.checked_sub(Duration::from_nanos(u64::try_from(s.1).ok()?))?)
}

fn nanos(s: i64, ns: i64) -> i64 { s.wrapping_mul(1_000_000_000).wrapping_add(ns) }

/// File generation number (`FS_IOC_GETVERSION`), which changes whenever ext4/xfs/btrfs
/// recycles an inode number for a newly allocated file. Returns `None` on filesystems
/// without it (such as tmpfs).
fn inode_gen_fd(fd: RawFd) -> Option<u64> {
    const FS_IOC_GETVERSION: libc::Ioctl = ((2u32 << 30)
        | ((std::mem::size_of::<libc::c_long>() as u32) << 16)
        | ((b'v' as u32) << 8)
        | 1) as libc::Ioctl;
    let mut ver: libc::c_long = 0;
    if unsafe { libc::ioctl(fd, FS_IOC_GETVERSION, &mut ver) } == 0 {
        Some(ver as u64)
    } else {
        None
    }
}

fn inode_gen(f: &File) -> Option<u64> {
    inode_gen_fd(f.as_raw_fd())
}

/// True when the file's birth time is strictly newer than an earlier stamp's mtime,
/// proving the inode number was recycled even if coarse btime vs fine `SystemTime::now()`
/// makes `created().elapsed()` larger than the holder's age.
fn born_after_stamp(m: &fs::Metadata, s: Stamp) -> bool {
    let Ok(created) = m.created() else { return false };
    let Ok(dur) = created.duration_since(std::time::UNIX_EPOCH) else { return false };
    nanos(dur.as_secs() as i64, dur.subsec_nanos() as i64) > s.1
}

/// Record or refresh the inode generation when admitting the first active holder
/// (`inside` and `kept` are both empty). Always overwrites any stale entry left behind
/// by `rescue_owed` or expiry so a second open of the same recycled file never sees
/// `old != cur` and evicts a live writer.
fn record_ino_gen(ino_gen: &mut HashMap<u64, u64>, ino: u64, cur_gen: Option<u64>, had_holders: bool) {
    if !had_holders {
        match cur_gen {
            Some(g) => { ino_gen.insert(ino, g); }
            None => { ino_gen.remove(&ino); }
        }
    }
}

// Note: forcing the live sequence from outside on a normal build requires a real dropped
// write-close so `rescue_owed` drains the last holder from `inside` right before ext4
// recycles the inode; all known false drops are closed (`rescued=0` across normal runs),
// while the `chaos` build exercises `rescue_owed` draining `inside` under active reuse.
#[test]
fn stale_ino_gen_is_overwritten_when_admitting_recycled_inode() {
    let mut ino_gen = HashMap::new();
    // Stale entry left after old file's holders drained (e.g. via rescue_owed) before sweep.
    ino_gen.insert(42, 100);
    // Recycled inode 42 now has generation 200 and no holders in inside/kept: must overwrite 100 -> 200.
    record_ino_gen(&mut ino_gen, 42, Some(200), false);
    assert_eq!(ino_gen.get(&42), Some(&200), "stale generation must be overwritten so next open does not evict live holder");
    // While holders exist, keep current generation.
    record_ino_gen(&mut ino_gen, 42, Some(999), true);
    assert_eq!(ino_gen.get(&42), Some(&200));
    // Filesystem without generation numbers removes any stale entry on fresh admit.
    record_ino_gen(&mut ino_gen, 42, None, false);
    assert_eq!(ino_gen.get(&42), None);
}

enum RawSlurp {
    Utf8(Stamp, Bytes),
    Binary(Stamp, Vec<u8>),
    TooBig(Stamp),
    Changing,
    Unreadable,
}

fn slurp_raw(f: &File) -> RawSlurp {
    for _ in 0..3 {
        let Ok(m1) = f.metadata() else { return RawSlurp::Unreadable };
        if !m1.is_file() { return RawSlurp::Unreadable }
        let stamp = stamp_of(&m1);
        if m1.len() > MAX { return RawSlurp::TooBig(stamp) }
        let want = m1.len() as usize;
        let mut b = vec![0u8; want];
        let mut off = 0usize;
        while off < want {
            match f.read_at(&mut b[off..], off as u64) {
                Ok(0) => break,
                Ok(n) => off += n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => return RawSlurp::Unreadable,
            }
        }
        let Ok(m2) = f.metadata() else { return RawSlurp::Unreadable };
        if !m2.is_file() { return RawSlurp::Unreadable }
        if off == want && stamp_of(&m2) == stamp {
            return match String::from_utf8(b) {
                Ok(s) => RawSlurp::Utf8(stamp, s.into()),
                Err(e) => RawSlurp::Binary(stamp, e.into_bytes()),
            };
        }
    }
    RawSlurp::Changing
}

pub fn slurp(f: &File) -> Option<(Stamp, Bytes)> {
    match slurp_raw(f) {
        RawSlurp::Utf8(s, b) => Some((s, b)),
        _ => None,
    }
}

#[test]
fn slurp_raw_never_mismatches_stamp_and_body_len() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let dir = std::env::temp_dir().join(format!("swarmd-slurp-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let p = dir.join("f.txt");
    let big = "a".repeat(8192);
    fs::write(&p, &big).unwrap();
    let reader = File::open(&p).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_w = stop.clone();
    let pw = p.clone();
    let h = std::thread::spawn(move || {
        let w = fs::OpenOptions::new().read(true).write(true).open(&pw).unwrap();
        let data = vec![b'x'; 8192];
        while !stop_w.load(Ordering::Relaxed) {
            let _ = w.set_len(0);
            let _ = std::os::unix::fs::FileExt::write_all_at(&w, &data, 0);
        }
    });
    let t0 = Instant::now();
    let mut reads = 0usize;
    let mut changing = 0usize;
    while t0.elapsed() < Duration::from_millis(200) {
        reads += 1;
        match slurp_raw(&reader) {
            RawSlurp::Utf8(st, body) => {
                assert_eq!(body.len() as u64, st.2, "short/mismatched utf8 slurp after {reads} reads: body={} stamp={st:?}", body.len());
            }
            RawSlurp::Binary(st, bytes) => {
                assert_eq!(bytes.len() as u64, st.2, "short/mismatched binary slurp after {reads} reads");
            }
            RawSlurp::Changing => { changing += 1; }
            RawSlurp::TooBig(_) => {}
            RawSlurp::Unreadable => panic!("concurrently changing regular file must report Changing, not Unreadable"),
        }
    }
    stop.store(true, Ordering::Relaxed);
    h.join().unwrap();
    let _ = fs::remove_dir_all(&dir);
    let _ = changing;
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CloseMode {
    /// Ordinary close of a file written exclusively.
    Normal,
    /// Close from a holder that had another writer admitted beside it.
    Shared,
    /// Mid-open snapshot taken before admitting another writer, attributed to one writable holder.
    Snapshot,
    /// Mid-open snapshot with zero or multiple writable holders (do not guess).
    SharedSnapshot,
}

pub enum Ev {
    /// Programs are queuing for the gate.
    Jam,
    /// Someone was let in to a file holding this version.
    Opened { who: Line, stamp: Stamp,
        /// Its name just then, if it changed a moment ago.
        path: Option<PathBuf>,
        /// Perhaps the same open as one we heard of already.
        again: bool },
    /// A writer closed a file. `path` is where it was when we looked, `opened`
    /// the version it held when they were let in.
    Closed { path: PathBuf, tid: i32, who: Line, since: Instant, opened: Option<Stamp>, stamp: Stamp, body: Bytes,
        /// Held open so the inode number still means this file when we get to it.
        /// ext4 hands a freed number to the next new file at once.
        pin: File,
        mode: CloseMode,
        /// An earlier snapshot of this open was already sent to Core (do not double-decrement `reads`).
        reclosed: bool,
        /// The open was write-only/truncating (`O_WRONLY`/`O_TRUNC`), so `Ev::Opened` incremented
        /// `reads.4` as well; decrement both counters so a real earlier read is preserved.
        /// `WRITE_ONLY`, `APPENDS`, and `EMPTIES`; 0 when we did not look.
        open: u8 },
    /// A file changed before another writer was admitted, but could not be read as UTF-8 text.
    RawBackup { path: PathBuf, stamp: Stamp, data: Option<Vec<u8>>, reason: &'static str },
    Moved { from: Option<PathBuf>, to: Option<PathBuf>, dir: bool },
    NewDir(PathBuf),
    Gone(PathBuf),
    /// The kernel dropped name events: look at the disk again.
    Rescan,
}

/// A process and its ancestors, nearest first.
pub type Line = Arc<[i32]>;

/// Ancestors by process, so a crowd under one parent is looked up once a second.
type Kin = HashMap<i32, (Instant, Vec<i32>)>;

fn line_of(tid: i32, kin: &mut Kin) -> Line {
    let field = |s: &str, k: &str| s.lines().find_map(|l| l.strip_prefix(k)).and_then(|v| v.trim().parse::<i32>().ok());
    let status = |p: i32| fs::read_to_string(format!("/proc/{p}/status")).ok();
    let Some(s) = status(tid) else { return Arc::new([]) };
    let mut out: Vec<i32> = field(&s, "Tgid:").into_iter().collect();
    let Some(parent) = field(&s, "PPid:").filter(|&p| p > 1) else { return out.into() };
    if kin.get(&parent).is_none_or(|k| k.0.elapsed() > Duration::from_secs(1)) {
        if kin.len() > 20_000 { kin.clear() }
        let up = std::iter::successors(Some(parent), |&p| status(p).and_then(|s| field(&s, "PPid:")).filter(|&p| p > 1));
        kin.insert(parent, (Instant::now(), up.take(7).collect()));
    }
    out.extend(&kin[&parent].1);
    out.into()
}

/// Temp files by the name they were created under: name -> open handle.
/// A queue, because a program may reuse one temp name before we catch up.
pub type Held = Arc<Mutex<Pins>>;

/// Read `/proc/self/fd/<fd>` into a stack buffer with zero heap allocations.
/// Returns `None` if `readlink` fails or fills the entire buffer (paths >= 4096 bytes).
fn fd_link<'a>(fd: RawFd, buf: &'a mut [u8; 4096]) -> Option<&'a [u8]> {
    let mut path = [0u8; 32];
    let prefix = b"/proc/self/fd/";
    path[..prefix.len()].copy_from_slice(prefix);
    let mut n = fd as u32;
    let mut digits = [0u8; 10];
    let mut d = 0;
    loop {
        digits[d] = b'0' + (n % 10) as u8;
        d += 1;
        n /= 10;
        if n == 0 { break }
    }
    let mut len = prefix.len();
    for i in (0..d).rev() {
        path[len] = digits[i];
        len += 1;
    }
    path[len] = 0;
    let got = unsafe { libc::readlink(path.as_ptr().cast(), buf.as_mut_ptr().cast(), buf.len()) };
    if got <= 0 || got as usize >= buf.len() { return None }
    Some(&buf[..got as usize])
}

#[derive(Default)]
pub struct Pins {
    names: HashMap<PathBuf, VecDeque<(Instant, File, u64)>>,
    // A plain rename must not scan all temp files while holding up the gate.
    counts: HashMap<u64, usize>,
}

fn unpin(counts: &mut HashMap<u64, usize>, ino: u64) {
    let n = counts.get_mut(&ino).unwrap();
    *n -= 1;
    if *n == 0 { counts.remove(&ino); }
}

impl Pins {
    /// Holds at most about `cap` files. Returns what had to go, for the caller to close.
    #[must_use]
    pub fn push(&mut self, p: PathBuf, t: Instant, f: File, ino: u64, cap: usize) -> Vec<File> {
        let mut dropped = vec![];
        if self.counts.len() >= cap {
            let mut old: Vec<Instant> = self.names.values().flatten().map(|x| x.0).collect();
            let n = old.len() / 4;
            let upto = *old.select_nth_unstable(n).1;
            dropped = self.drain(|x| x.0 <= upto);
        }
        let q = self.names.entry(p).or_default();
        // Told twice of one open, or opened again while still empty. What is pinned keeps its number,
        // so this is the same file. A second pin would be taken for the next one of this name.
        if q.iter().any(|x| x.2 == ino) { return dropped }
        q.push_back((t, f, ino));
        *self.counts.entry(ino).or_default() += 1;
        dropped
    }

    fn drain(&mut self, old: impl Fn(&(Instant, File, u64)) -> bool) -> Vec<File> {
        let mut dropped = vec![];
        self.names.retain(|_, q| {
            while q.front().is_some_and(&old) {
                let x = q.pop_front().unwrap();
                unpin(&mut self.counts, x.2);
                dropped.push(x.1);
            }
            !q.is_empty()
        });
        dropped
    }

    /// Is the file made as `p` still somewhere in the tree?
    fn inside(&self, p: &Path, root: &Path) -> bool {
        let Some(x) = self.names.get(p).and_then(|q| q.front()) else { return false };
        let mut buf = [0u8; 4096];
        let Some(now) = fd_link(x.1.as_raw_fd(), &mut buf) else {
            return fs::read_link(format!("/proc/self/fd/{}", x.1.as_raw_fd())).ok()
                .is_some_and(|now| now.starts_with(root) && !now.as_os_str().as_bytes().ends_with(b" (deleted)"));
        };
        now.starts_with(root.as_os_str().as_bytes()) && !now.ends_with(b" (deleted)")
    }

    #[must_use]
    fn take(&mut self, p: &Path, moved: bool, root: &Path) -> Option<(Instant, File, u64)> {
        let q = self.names.get_mut(p)?;
        // A file still under this name (or unlinked while still under it) is not the one that
        // moved away: an editor that renames the old file aside has often made a new one already.
        let front = q.front()?;
        let pb = p.as_os_str().as_bytes();
        let rb = root.as_os_str().as_bytes();
        let mut buf = [0u8; 4096];
        let link = fd_link(front.1.as_raw_fd(), &mut buf);
        // One lockless /proc/self/fd readlink answers both "still at p?" and "unlinked at p?"
        // without touching the parent directory's i_rwsem via symlink_metadata(p). Fall back to
        // symlink_metadata only if readlink failed or returned a path outside `root` (e.g. a
        // container mount namespace remap or move outside the tree).
        if let Some(now) = link {
            if now == pb {
                return None;
            }
            if moved && now.strip_suffix(b" (deleted)") == Some(pb) {
                return None;
            }
            if !now.starts_with(rb) && fs::symlink_metadata(p).ok().map(|m| m.ino()) == Some(front.2) {
                return None;
            }
        } else {
            if fs::symlink_metadata(p).ok().map(|m| m.ino()) == Some(front.2) {
                return None;
            }
            if moved && fs::read_link(format!("/proc/self/fd/{}", front.1.as_raw_fd())).ok()
                .is_some_and(|c| c.as_os_str().as_bytes().strip_suffix(b" (deleted)") == Some(pb))
            {
                return None;
            }
        }
        let x = q.pop_front()?;
        if q.is_empty() { self.names.remove(p); }
        unpin(&mut self.counts, x.2);
        Some(x)
    }

    /// Drop the oldest pin for `p` if it was unlinked while still under `p`.
    #[must_use]
    fn take_unlinked(&mut self, p: &Path) -> Option<(Instant, File, u64)> {
        let q = self.names.get_mut(p)?;
        let front = q.front()?;
        let pb = p.as_os_str().as_bytes();
        let mut buf = [0u8; 4096];
        let dead = match fd_link(front.1.as_raw_fd(), &mut buf) {
            Some(c) => c.strip_suffix(b" (deleted)") == Some(pb),
            None => fs::read_link(format!("/proc/self/fd/{}", front.1.as_raw_fd())).ok()
                .is_some_and(|c| c.as_os_str().as_bytes().strip_suffix(b" (deleted)") == Some(pb)),
        };
        if !dead { return None }
        let x = q.pop_front()?;
        if q.is_empty() { self.names.remove(p); }
        unpin(&mut self.counts, x.2);
        Some(x)
    }

    /// The file made as `p` is no longer the one there, so it is not what a rename of `p` moves.
    #[must_use]
    fn release(&mut self, p: &Path, ino: u64) -> Option<File> {
        let q = self.names.get_mut(p)?;
        let (_, f, _) = q.remove(q.iter().position(|x| x.2 == ino)?)?;
        if q.is_empty() { self.names.remove(p); }
        unpin(&mut self.counts, ino);
        Some(f)
    }

    #[must_use]
    fn expire(&mut self, now: Instant, keep: Duration) -> Vec<File> {
        self.drain(|x| ago(now, x.0) >= keep)
    }
}

#[test]
fn pins_take_distinguishes_live_unlinked_and_renamed() {
    let dir = PathBuf::from(format!("/dev/shm/swarmd-pins-take-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let mut pins = Pins::default();

    // 1. Live file still at `p` must not be taken.
    let p1 = dir.join("live.tmp");
    fs::write(&p1, "a").unwrap();
    let f1 = File::open(&p1).unwrap();
    let ino1 = f1.metadata().unwrap().ino();
    drop(pins.push(p1.clone(), Instant::now(), f1, ino1, 16));
    assert!(pins.take(&p1, true, &dir).is_none());
    assert!(pins.take(&p1, false, &dir).is_none());

    // 2. Unlinked at `p`: not taken by `moved=true`, taken by `take_unlinked` (or `moved=false`).
    fs::remove_file(&p1).unwrap();
    assert!(pins.take(&p1, true, &dir).is_none());
    let taken = pins.take_unlinked(&p1);
    assert_eq!(taken.as_ref().map(|x| x.2), Some(ino1));
    drop(taken);

    // 3. Renamed to `dst` (even after a brand-new file is created at `p`): taken by `moved=true`.
    let p2 = dir.join("ren.tmp");
    let dst = dir.join("dst.rs");
    fs::write(&p2, "b").unwrap();
    let f2 = File::open(&p2).unwrap();
    let ino2 = f2.metadata().unwrap().ino();
    drop(pins.push(p2.clone(), Instant::now(), f2, ino2, 16));
    fs::rename(&p2, &dst).unwrap();
    fs::write(&p2, "fresh").unwrap();
    let taken = pins.take(&p2, true, &dir);
    assert_eq!(taken.as_ref().map(|x| x.2), Some(ino2));
    drop(taken);

    let _ = fs::remove_dir_all(&dir);
}

#[derive(Default)]
struct Swapped {
    pending: AtomicBool,
    inos: Mutex<Vec<u64>>,
}

impl Swapped {
    fn push(&self, ino: u64) {
        self.inos.lock().unwrap().push(ino);
        self.pending.store(true, Ordering::Release);
    }

    fn drain_into(&self, dst: &mut HashMap<u64, Instant>) {
        if !self.pending.load(Ordering::Acquire) { return }
        let now = Instant::now();
        let mut g = self.inos.lock().unwrap();
        for ino in g.drain(..) { dst.insert(ino, now); }
        self.pending.store(false, Ordering::Release);
    }
}

/// Tell systemd we are alive (WatchdogSec). If this thread hangs, every open in the
/// tree hangs with it, so only this thread may say so.
fn alive(what: &str) {
    if let Some(p) = std::env::var_os("NOTIFY_SOCKET") {
        if let Ok(s) = std::os::unix::net::UnixDatagram::unbound() { s.send_to(what.as_bytes(), p).ok(); }
    }
}

/// A group of permission events. Everything in the tree reports to the first one.
/// No access times: writing those waits for the disk, and everybody would wait with us.
fn group() -> RawFd {
    unsafe { libc::fanotify_init(libc::FAN_CLASS_CONTENT | libc::FAN_CLOEXEC | libc::FAN_NONBLOCK | libc::FAN_UNLIMITED_QUEUE | libc::FAN_UNLIMITED_MARKS | libc::FAN_REPORT_TID, (libc::O_RDONLY | libc::O_LARGEFILE | libc::O_CLOEXEC | libc::O_NOATIME) as u32) }
}

const EVENTS: u64 = libc::FAN_OPEN_PERM | libc::FAN_CLOSE_NOWRITE | libc::FAN_CLOSE_WRITE;
const CROWD: usize = 64;
/// This many waiting on one group: replace it, which lets them all go at once.
const JAM: usize = 256;

/// Persistent shard groups created at startup, bounded by the kernel group limit.
fn init_shards() -> Vec<AtomicI32> {
    let lim = fs::read_to_string("/proc/sys/fs/fanotify/max_user_groups")
        .ok().and_then(|s| s.trim().parse::<usize>().ok()).unwrap_or(128);
    let want = std::env::var("SWARM_SHARDS").ok().and_then(|v| v.parse().ok())
        .unwrap_or_else(|| (lim / 8).clamp(4, 32));
    (0..want).map(|_| group()).take_while(|&g| g >= 0).map(AtomicI32::new).collect()
}

/// Pin one inode onto its shard group, then ignore it on the directory group so
/// events for that file always stay ordered in one small group.
fn shard_mark(main: RawFd, shards: &[AtomicI32], dirfd: RawFd, path: *const libc::c_char, ino: u64) {
    if shards.is_empty() { return }
    let own = shards[ino as usize % shards.len()].load(Ordering::SeqCst);
    if own < 0 { return }
    let df = if path.is_null() { 0 } else { libc::FAN_MARK_DONT_FOLLOW };
    let mark = |fan, how, what| unsafe { libc::fanotify_mark(fan, libc::FAN_MARK_ADD | df | how, what, dirfd, path) };
    if mark(own, 0, EVENTS) == 0 {
        mark(main, libc::FAN_MARK_IGNORED_MASK | libc::FAN_MARK_IGNORED_SURV_MODIFY, EVENTS);
    }
}

fn flush_group(fan: RawFd) {
    unsafe { libc::fanotify_mark(fan, libc::FAN_MARK_FLUSH, 0, libc::AT_FDCWD, std::ptr::null()) };
}

/// The kernel names a file as its opener's side sees it: a container that has the project
/// at `/app` opens `/app/x`. This turns that into our own name for it.
struct Mounts { root: PathBuf, home: u64, known: HashMap<u64, Vec<(PathBuf, PathBuf)>> }

impl Mounts {
    fn new(root: PathBuf) -> Mounts {
        Mounts { home: File::open(&root).map_or(0, |f| mount_of(&f)), root, known: HashMap::new() }
    }

    fn name(&self, f: &File) -> PathBuf {
        let p = fs::read_link(format!("/proc/self/fd/{}", std::os::fd::AsRawFd::as_raw_fd(f))).unwrap_or_default();
        let Some(k) = self.known.get(&mount_of(f)) else { return p };
        k.iter().find_map(|(there, here)| Some(here.join(p.strip_prefix(there).ok()?))).unwrap_or(p)
    }

    /// Called while the opener waits for us, so it cannot have gone away yet.
    fn learn(&mut self, f: &File, tid: i32, watches: &Mutex<HashMap<i32, PathBuf>>) {
        let id = mount_of(f);
        if id == self.home { return }
        let Ok(p) = fs::read_link(format!("/proc/self/fd/{}", std::os::fd::AsRawFd::as_raw_fd(f))) else { return };
        if self.known.get(&id).is_some_and(|k| k.iter().any(|x| p.starts_with(&x.0))) { return }
        let is = |p: &Path| fs::metadata(p).ok().map(|m| (m.dev(), m.ino()));
        let theirs = |p: &Path| is(&Path::new(&format!("/proc/{tid}/root")).join(p.strip_prefix("/").unwrap_or(p)));
        let Some(mut there) = p.parent().map(Path::to_path_buf) else { return };
        let mut here = match theirs(&there) {
            Some(d) => watches.lock().unwrap().values().find(|w| is(w) == Some(d)).cloned(),
            // Its process is out of our sight (another pid namespace). Try the end of the name.
            None => is(Path::new(&format!("/proc/self/fd/{}", std::os::fd::AsRawFd::as_raw_fd(f)))).and_then(|me| {
                let parts: Vec<_> = p.components().skip(1).collect();
                (0..parts.len()).map(|k| self.root.join(parts[k..].iter().collect::<PathBuf>())).find(|q| is(q) == Some(me)).and_then(|q| q.parent().map(Path::to_path_buf))
            }),
        };
        // The highest folder that is the same on both sides covers the most files.
        while let Some(h) = here.as_ref().filter(|h| **h != self.root && h.file_name() == there.file_name()) {
            let (Some(a), Some(b)) = (there.parent().map(Path::to_path_buf), h.parent().map(Path::to_path_buf)) else { break };
            (there, here) = (a, Some(b));
        }
        if let Some(here) = here { self.known.entry(id).or_default().push((there, here)) }
    }
}

fn mount_of(f: &File) -> u64 {
    // STATX_MNT_ID_UNIQUE (Linux 6.8): numbers that are never used again.
    let mut x: libc::statx = unsafe { std::mem::zeroed() };
    unsafe { libc::statx(std::os::fd::AsRawFd::as_raw_fd(f), c"".as_ptr(), libc::AT_EMPTY_PATH, 0x4000, &mut x) };
    x.stx_mnt_id
}

fn fd_budget() -> usize {
    let mut l: libc::rlimit = unsafe { std::mem::zeroed() };
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &raw mut l) } == 0 && l.rlim_cur > 0 {
        ((l.rlim_cur as usize) / 8).clamp(32, 65_536)
    } else {
        1024
    }
}

fn cpath(p: &Path) -> Option<CString> {
    CString::new(p.as_os_str().as_bytes()).ok()
}

fn open_dir(at: RawFd, name: &CString) -> Option<File> {
    let fd = unsafe { libc::openat(at, name.as_ptr(), libc::O_PATH | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC) };
    (fd >= 0).then(|| unsafe { File::from_raw_fd(fd) })
}

pub struct Tree {
    root_fd: File,
    root_dev: u64,
    owner: (u32, u32),
    pub staging_fd: Arc<File>,
    /// Unwatched subdirectory (`.git/swarmd/new`) where Core writes new staging files
    /// before moving them into watched `staging_fd` via rename, avoiding `FAN_OPEN_PERM`
    /// waits on Core while keeping full `FAN_OPEN_PERM` coverage on displaced files.
    pub new_fd: File,
}

/// Remove expired `w<seq>` regular files created by THIS daemon run (`min_seq < seq <= max_seq`)
/// from `.git/swarmd/new` while running (in `sweep`, once older than `min_age`). Startup leftovers
/// from earlier runs (including any `keep_leftovers` could not move) are never touched here.
fn clean_new_dir(new_fd: RawFd, min_age: Duration, min_seq: u64, max_seq: u64) {
    if max_seq <= min_seq { return }
    let fd = unsafe { libc::openat(new_fd, c".".as_ptr(), libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC) };
    if fd < 0 { return }
    let dir = unsafe { libc::fdopendir(fd) };
    if dir.is_null() {
        unsafe { libc::close(fd) };
        return;
    }
    struct DirGuard(*mut libc::DIR);
    impl Drop for DirGuard { fn drop(&mut self) { unsafe { libc::closedir(self.0) }; } }
    let _g = DirGuard(dir);
    let Some(cutoff) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()
        .map(|n| n.as_secs().saturating_sub(min_age.as_secs()) as i64) else { return };
    loop {
        let ent = unsafe { libc::readdir(dir) };
        if ent.is_null() { break }
        let name = unsafe { (*ent).d_name.as_ptr() };
        let bytes = unsafe { std::ffi::CStr::from_ptr(name).to_bytes() };
        if bytes.len() < 2 || bytes[0] != b'w' { continue }
        let Ok(s) = std::str::from_utf8(&bytes[1..]) else { continue };
        let Ok(n) = s.parse::<u64>() else { continue };
        if n <= min_seq || n > max_seq { continue }
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        if unsafe { libc::fstatat(new_fd, name, &raw mut st, libc::AT_SYMLINK_NOFOLLOW) } != 0 { continue }
        if (st.st_mode & libc::S_IFMT) != libc::S_IFREG { continue }
        if st.st_mtime > cutoff { continue }
        unsafe { libc::unlinkat(new_fd, name, 0) };
    }
}

pub fn open_tree(root: &Path, staging: &Path) -> std::io::Result<Tree> {
    let rc = cpath(root).ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid root path"))?;
    let rfd = unsafe { libc::openat(libc::AT_FDCWD, rc.as_ptr(), libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC) };
    if rfd < 0 { return Err(std::io::Error::last_os_error()); }
    let root_fd = unsafe { File::from_raw_fd(rfd) };
    let rm = root_fd.metadata()?;
    let (root_dev, owner) = (rm.dev(), (rm.uid(), rm.gid()));
    let parent = staging.parent().ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid staging path"))?;
    let sname = staging.file_name().and_then(|n| CString::new(n.as_bytes()).ok())
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid staging name"))?;
    let pc = cpath(parent).ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid staging parent"))?;
    let pfd = unsafe { libc::openat(libc::AT_FDCWD, pc.as_ptr(), libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC) };
    if pfd < 0 { return Err(std::io::Error::last_os_error()); }
    let parent_fd = unsafe { File::from_raw_fd(pfd) };
    let r = unsafe { libc::mkdirat(parent_fd.as_raw_fd(), sname.as_ptr(), 0o755) };
    if r < 0 && std::io::Error::last_os_error().raw_os_error() != Some(libc::EEXIST) {
        return Err(std::io::Error::last_os_error());
    }
    let sfd = unsafe { libc::openat(parent_fd.as_raw_fd(), sname.as_ptr(), libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC) };
    if sfd < 0 { return Err(std::io::Error::last_os_error()); }
    let staging_fd = unsafe { File::from_raw_fd(sfd) };
    let m = staging_fd.metadata()?;
    if m.dev() != root_dev {
        return Err(std::io::Error::new(std::io::ErrorKind::CrossesDevices, "staging folder is on another filesystem"));
    }
    let nr = unsafe { libc::mkdirat(staging_fd.as_raw_fd(), c"new".as_ptr(), 0o755) };
    if nr < 0 && std::io::Error::last_os_error().raw_os_error() != Some(libc::EEXIST) {
        return Err(std::io::Error::last_os_error());
    }
    let nfd = unsafe { libc::openat(staging_fd.as_raw_fd(), c"new".as_ptr(), libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC) };
    if nfd < 0 { return Err(std::io::Error::last_os_error()); }
    let new_fd = unsafe { File::from_raw_fd(nfd) };
    if new_fd.metadata()?.dev() != root_dev {
        return Err(std::io::Error::new(std::io::ErrorKind::CrossesDevices, "staging/new folder is on another filesystem"));
    }
    // Give the state folder to the project's owner so `rm -rf project` works without sudo.
    if unsafe { libc::geteuid() } == 0 {
        unsafe {
            libc::fchown(staging_fd.as_raw_fd(), owner.0, owner.1);
            libc::fchown(new_fd.as_raw_fd(), owner.0, owner.1);
        }
    }
    Ok(Tree { root_fd, root_dev, owner, staging_fd: Arc::new(staging_fd), new_fd })
}

pub fn openat_file(dir_fd: RawFd, name: &str, flags: i32, mode: u32) -> std::io::Result<File> {
    let c = CString::new(name).map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid name"))?;
    let fd = unsafe { libc::openat(dir_fd, c.as_ptr(), flags | libc::O_NOFOLLOW | libc::O_CLOEXEC, mode) };
    if fd < 0 { return Err(std::io::Error::last_os_error()); }
    Ok(unsafe { File::from_raw_fd(fd) })
}

pub fn chown_owner(f: &File, owner: (u32, u32)) {
    if unsafe { libc::geteuid() } == 0 {
        unsafe { libc::fchown(f.as_raw_fd(), owner.0, owner.1) };
    }
}

fn fstatat_nofollow(dir_fd: RawFd, name: &CString) -> Option<libc::stat> {
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    let r = unsafe { libc::fstatat(dir_fd, name.as_ptr(), &raw mut st, libc::AT_SYMLINK_NOFOLLOW) };
    (r == 0).then_some(st)
}

fn write_staging(staging_fd: RawFd, name: &str, data: &[u8], mode: u32) -> std::io::Result<File> {
    use std::io::Write;
    let mut f = openat_file(staging_fd, name, libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL, mode)?;
    if let Err(e) = f.write_all(data) {
        drop(f);
        if let Ok(c) = CString::new(name) { unsafe { libc::unlinkat(staging_fd, c.as_ptr(), 0) }; }
        return Err(e);
    }
    Ok(f)
}

/// Read `f`'s stamp once and only call `fchown` / `fchmod` if owner or mode differ
/// from `(uid, gid, mode)`. Neither syscall changes `stamp_of` (ino, mtime, size).
fn match_owner_mode(f: &File, uid: u32, gid: u32, mode: u32) -> Option<Stamp> {
    let want = mode & 0o777;
    let Ok(m) = f.metadata() else {
        unsafe {
            libc::fchown(f.as_raw_fd(), uid, gid);
            libc::fchmod(f.as_raw_fd(), want);
        }
        return None;
    };
    if m.uid() != uid || m.gid() != gid {
        unsafe { libc::fchown(f.as_raw_fd(), uid, gid); }
    }
    if (m.mode() & 0o777) != want {
        unsafe { libc::fchmod(f.as_raw_fd(), want); }
    }
    Some(stamp_of(&m))
}

#[test]
fn match_owner_mode_preserves_exact_mode_and_stamp() {
    let dir = PathBuf::from(format!("/dev/shm/swarmd-mode-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let dfd = File::open(&dir).unwrap();
    let uid = unsafe { libc::geteuid() };
    let gid = unsafe { libc::getegid() };
    for (i, want) in [0o600u32, 0o644, 0o664, 0o755, 0o777].into_iter().enumerate() {
        let name = format!("w{i}");
        let f = write_staging(dfd.as_raw_fd(), &name, b"hello\n", want).unwrap();
        let s = match_owner_mode(&f, uid, gid, want).unwrap();
        let after = f.metadata().unwrap();
        assert_eq!(after.mode() & 0o777, want, "mode mismatch for {want:#o}");
        assert_eq!(stamp_of(&after), s, "stamp changed after match_owner_mode for {want:#o}");
    }
    let _ = fs::remove_dir_all(&dir);
}

fn parent_of(root_fd: RawFd, root_dev: u64, root: &Path, p: &Path) -> Option<(File, CString)> {
    use std::path::Component;
    let rel = p.strip_prefix(root).ok()?;
    let mut comps = rel.components().peekable();
    let mut cur: Option<File> = None;
    while let Some(comp) = comps.next() {
        let Component::Normal(s) = comp else { return None };
        let c = CString::new(s.as_bytes()).ok()?;
        if comps.peek().is_none() {
            let dir = match cur {
                Some(f) => f,
                None => {
                    let fd = unsafe { libc::fcntl(root_fd, libc::F_DUPFD_CLOEXEC, 0) };
                    if fd < 0 { return None; }
                    unsafe { File::from_raw_fd(fd) }
                }
            };
            return Some((dir, c));
        }
        let next = open_dir(cur.as_ref().map_or(root_fd, |f| f.as_raw_fd()), &c)?;
        if next.metadata().ok()?.dev() != root_dev { return None; }
        cur = Some(next);
    }
    None
}

fn open_regular(root_fd: RawFd, root_dev: u64, root: &Path, p: &Path) -> Option<File> {
    let (dir, name) = parent_of(root_fd, root_dev, root, p)?;
    let fd = unsafe { libc::openat(dir.as_raw_fd(), name.as_ptr(), libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC) };
    if fd < 0 { return None; }
    let f = unsafe { File::from_raw_fd(fd) };
    let m = f.metadata().ok()?;
    (m.is_file() && m.dev() == root_dev).then_some(f)
}

fn watch_dir(fan: RawFd, d: &Path) {
    let Some(c) = cpath(d) else { return };
    unsafe { libc::fanotify_mark(fan, libc::FAN_MARK_ADD | libc::FAN_MARK_DONT_FOLLOW, EVENTS | libc::FAN_EVENT_ON_CHILD, libc::AT_FDCWD, c.as_ptr()) };
}

fn watch_fd(fan: RawFd, dir_fd: RawFd) {
    unsafe { libc::fanotify_mark(fan, libc::FAN_MARK_ADD, EVENTS | libc::FAN_EVENT_ON_CHILD, dir_fd, std::ptr::null()) };
}

#[test]
fn rename_exchange_never_misses_open_perm_when_staging_is_watched() {
    use std::sync::atomic::{AtomicBool, AtomicUsize};
    let dir = std::env::temp_dir().join(format!("swarmd-exch-{}", std::process::id()));
    fs::remove_dir_all(&dir).ok();
    let staging = dir.join(".git/swarmd");
    fs::create_dir_all(staging.join("new")).unwrap();
    // Crash recovery: open_tree must NOT blindly delete leftover w* in staging/new;
    // Core::sweep_staging() inspects them after adopt() and preserves unique ones.
    fs::write(staging.join("new/w999"), "stale\n").unwrap();
    let tree = open_tree(&dir, &staging).unwrap();
    assert!(staging.join("new/w999").exists(), "open_tree must not blindly delete leftover w* in staging/new");

    let fan = group();
    if fan < 0 {
        assert_eq!(std::io::Error::last_os_error().raw_os_error(), Some(libc::EPERM));
        fs::remove_dir_all(&dir).ok();
        return;
    }
    struct Fd(RawFd);
    impl Drop for Fd { fn drop(&mut self) { unsafe { libc::close(self.0) }; } }
    let _fan = Fd(fan);
    let target = dir.join("a.txt");
    fs::write(&target, "v0\n").unwrap();
    watch_dir(fan, &dir);
    watch_fd(fan, tree.staging_fd.as_raw_fd());

    let stop = Arc::new(AtomicBool::new(false));
    let opener_tid = Arc::new(AtomicI32::new(0));
    let swapper_tid = Arc::new(AtomicI32::new(0));
    let seen_opener = Arc::new(AtomicUsize::new(0));
    let seen_swapper = Arc::new(AtomicUsize::new(0));
    let (st_r, ot_r, sw_r, so_r, ss_r) = (stop.clone(), opener_tid.clone(), swapper_tid.clone(), seen_opener.clone(), seen_swapper.clone());
    let reader = std::thread::spawn(move || {
        let mut buf = vec![0u8; 1 << 16];
        let sz = size_of::<libc::fanotify_event_metadata>();
        while !st_r.load(Ordering::Relaxed) {
            let mut p = libc::pollfd { fd: fan, events: libc::POLLIN, revents: 0 };
            if unsafe { libc::poll(&mut p, 1, 5) } <= 0 { continue }
            let n = unsafe { libc::read(fan, buf.as_mut_ptr().cast(), buf.len()) };
            let mut o = 0usize;
            while n > 0 && o + sz <= n as usize {
                let ev = unsafe { buf.as_ptr().add(o).cast::<libc::fanotify_event_metadata>().read_unaligned() };
                if (ev.event_len as usize) < sz { break }
                o += ev.event_len as usize;
                if ev.fd < 0 { continue }
                if ev.mask & libc::FAN_OPEN_PERM != 0 {
                    if ev.pid == ot_r.load(Ordering::Relaxed) { so_r.fetch_add(1, Ordering::Relaxed); }
                    if ev.pid == sw_r.load(Ordering::Relaxed) { ss_r.fetch_add(1, Ordering::Relaxed); }
                    let r = libc::fanotify_response { fd: ev.fd, response: libc::FAN_ALLOW };
                    unsafe { libc::write(fan, (&raw const r).cast(), size_of_val(&r)) };
                }
                unsafe { libc::close(ev.fd) };
            }
        }
    });

    let made = 4000usize;
    let ready = Arc::new(std::sync::Barrier::new(2));
    let (r1, ot1, target1) = (ready.clone(), opener_tid.clone(), target.clone());
    let opener = std::thread::spawn(move || {
        ot1.store(unsafe { libc::gettid() }, Ordering::Relaxed);
        r1.wait();
        let mut ok = 0usize;
        for _ in 0..made {
            if let Ok(f) = File::open(&target1) { ok += 1; drop(f); }
        }
        ok
    });
    let (r2, sw2, done_open) = (ready.clone(), swapper_tid.clone(), Arc::new(AtomicBool::new(false)));
    let done2 = done_open.clone();
    let df = File::open(&dir).unwrap();
    let swapper = std::thread::spawn(move || {
        sw2.store(unsafe { libc::gettid() }, Ordering::Relaxed);
        r2.wait();
        let (nfd, sfd, dfd) = (tree.new_fd.as_raw_fd(), tree.staging_fd.as_raw_fd(), df.as_raw_fd());
        let ac = CString::new("a.txt").unwrap();
        let mut seq = 0u64;
        while !done2.load(Ordering::Relaxed) {
            seq += 1;
            let wname = format!("w{seq}");
            let wc = CString::new(wname.as_str()).unwrap();
            let f = write_staging(nfd, &wname, b"v\n", 0o600).unwrap();
            drop(f);
            assert_eq!(unsafe { libc::renameat2(nfd, wc.as_ptr(), sfd, wc.as_ptr(), libc::RENAME_NOREPLACE) }, 0);
            assert_eq!(unsafe { libc::renameat2(sfd, wc.as_ptr(), dfd, ac.as_ptr(), libc::RENAME_EXCHANGE) }, 0);
            unsafe { libc::unlinkat(sfd, wc.as_ptr(), 0) };
        }
    });
    let ok = opener.join().unwrap();
    done_open.store(true, Ordering::Relaxed);
    swapper.join().unwrap();
    std::thread::sleep(Duration::from_millis(20));
    stop.store(true, Ordering::Relaxed);
    reader.join().unwrap();
    fs::remove_dir_all(&dir).ok();
    let seen = seen_opener.load(Ordering::Relaxed);
    let swapper_opens = seen_swapper.load(Ordering::Relaxed);
    assert_eq!(seen, ok, "missed FAN_OPEN_PERM during RENAME_EXCHANGE: seen {seen} of {ok}");
    assert_eq!(swapper_opens, 0, "write_staging in unwatched staging/new must not trigger FAN_OPEN_PERM");
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WriterCheck {
    /// Kernel returned `EAGAIN`: at least one writable descriptor exists (`i_writecount > 0`).
    Yes,
    /// `F_SETLEASE(F_RDLCK)` was genuinely granted (and immediately unlocked): `i_writecount == 0`.
    No,
    /// `F_SETLEASE` failed for another reason (`EINVAL`, `EACCES`, `EOPNOTSUPP`, `EBADF`, ...).
    Unknown,
}

fn writer_check(f: &File) -> WriterCheck {
    if unsafe { libc::fcntl(f.as_raw_fd(), libc::F_SETLEASE, libc::F_RDLCK) } == 0 {
        unsafe { libc::fcntl(f.as_raw_fd(), libc::F_SETLEASE, libc::F_UNLCK) };
        WriterCheck::No
    } else {
        match std::io::Error::last_os_error().raw_os_error() {
            Some(libc::EAGAIN) => WriterCheck::Yes,
            _ => WriterCheck::Unknown,
        }
    }
}

fn has_writer(f: &File) -> bool {
    writer_check(f) != WriterCheck::No
}

/// True when a cross-thread `FAN_CLOSE_WRITE` from another thread of the sole holder's process
/// provably closes that holder's sole descriptor without reading `/proc/<pid>/fdinfo`:
///  1. `wrote_ev`: event is `FAN_CLOSE_WRITE` (never `FAN_CLOSE_NOWRITE`).
///  2. `sole_inside`: `inside[ino].len() == 1 && !kept.contains_key(&ino)` (`all.len() == 1`).
///  3. `sole_answered`: holder was answered (`owed == 0`) and `cur_stamp != opened_stamp`.
///  4. `opened_empty`: `opened_stamp.3 == 0` (never an `O_RDONLY` read of prior content, and
///     `shard_mark` did not run on it).
///  5. `same_proc`: `mp > 0 && mp == holder_pid` (excludes `gate_tid`, children, and lookers).
///  6. `!had`: no matching entry in `taken`.
///  7. `same_epoch`: `!overlap && holder_epoch == switch_epoch`.
///  8. `nlink <= 1`: no hardlink outside the watched tree.
///  9. `born_after_watches`: file `btime` is strictly after `watches_ready` (no pre-daemon fd).
/// 10. `writer == WriterCheck::No`: `F_SETLEASE(F_RDLCK)` was genuinely granted and unlocked,
///     proving `inode->i_writecount == 0` (zero writable fds anywhere: no `dup()`, no second
///     writable open, no child holding a writable fd). `Yes` and `Unknown` both go to `/proc`.
///
/// Note (residual edge case): if a process opened an unwatched `O_RDONLY` fd via
/// `/proc/self/fd/N` or in an unwatched same-FS directory while the file was still 0 bytes and
/// renamed it into the watched tree before opening it for writing, `i_writecount == 0` still
/// proves the write is complete and `all[0]` (`opened = 0`) was the closed writer, so
/// `Ev::Closed` is exact; the only difference vs `/proc` is that `all[0]` does not linger in
/// `inside` while that unwatched `O_RDONLY` fd remains open.
#[allow(clippy::too_many_arguments)]
fn same_proc_sole_new_close(
    wrote_ev: bool,
    sole_inside: bool,
    sole_answered: bool,
    opened_len: u64,
    mp: i32,
    holder_pid: i32,
    had: bool,
    overlap: bool,
    holder_epoch: u64,
    switch_epoch: u64,
    nlink: u64,
    born_after_watches: bool,
    writer: WriterCheck,
) -> bool {
    wrote_ev
        && sole_inside
        && sole_answered
        && opened_len == 0
        && mp > 0
        && mp == holder_pid
        && !had
        && !overlap
        && holder_epoch == switch_epoch
        && nlink <= 1
        && born_after_watches
        && writer == WriterCheck::No
}

/// Serializes tests that `fork()` a child process against tests that check `F_SETLEASE`
/// (`writer_check` / `has_writer` / `ready_to_rescue`), because between `fork()` and `exec()`
/// the child briefly holds a duplicate of every open writable fd in the test process.
#[cfg(test)]
static LEASE_FORK_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn writer_check_three_states_and_g2_rule() {
    let _lease_guard = LEASE_FORK_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let p = std::env::temp_dir().join(format!("swarmd-wcheck-{}", std::process::id()));
    fs::write(&p, "hello\n").unwrap();
    let r = File::open(&p).unwrap();
    assert_eq!(writer_check(&r), WriterCheck::No);
    assert!(!has_writer(&r));
    let w = fs::OpenOptions::new().read(true).write(true).open(&p).unwrap();
    assert_eq!(writer_check(&r), WriterCheck::Yes);
    assert!(has_writer(&r));
    drop(w);
    assert_eq!(writer_check(&r), WriterCheck::No);
    drop(r);
    fs::remove_file(&p).ok();

    // Non-regular fd (/dev/null): F_SETLEASE fails with EINVAL -> Unknown (not No, not Yes).
    let devnull = File::open("/dev/null").unwrap();
    assert_eq!(writer_check(&devnull), WriterCheck::Unknown);
    assert!(has_writer(&devnull));

    // All 10 conditions satisfied -> true.
    assert!(same_proc_sole_new_close(true, true, true, 0, 100, 100, false, false, 5, 5, 1, true, WriterCheck::No));
    // Unlinked temp file (nlink == 0) -> still true.
    assert!(same_proc_sole_new_close(true, true, true, 0, 100, 100, false, false, 5, 5, 0, true, WriterCheck::No));
    // Flipping any single condition must reject and send to /proc:
    assert!(!same_proc_sole_new_close(false, true, true, 0, 100, 100, false, false, 5, 5, 1, true, WriterCheck::No));
    assert!(!same_proc_sole_new_close(true, false, true, 0, 100, 100, false, false, 5, 5, 1, true, WriterCheck::No));
    assert!(!same_proc_sole_new_close(true, true, false, 0, 100, 100, false, false, 5, 5, 1, true, WriterCheck::No));
    assert!(!same_proc_sole_new_close(true, true, true, 1, 100, 100, false, false, 5, 5, 1, true, WriterCheck::No));
    assert!(!same_proc_sole_new_close(true, true, true, 0, 0, 100, false, false, 5, 5, 1, true, WriterCheck::No));
    assert!(!same_proc_sole_new_close(true, true, true, 0, 101, 100, false, false, 5, 5, 1, true, WriterCheck::No));
    assert!(!same_proc_sole_new_close(true, true, true, 0, 100, 100, true, false, 5, 5, 1, true, WriterCheck::No));
    assert!(!same_proc_sole_new_close(true, true, true, 0, 100, 100, false, true, 5, 5, 1, true, WriterCheck::No));
    assert!(!same_proc_sole_new_close(true, true, true, 0, 100, 100, false, false, 4, 5, 1, true, WriterCheck::No));
    assert!(!same_proc_sole_new_close(true, true, true, 0, 100, 100, false, false, 5, 5, 2, true, WriterCheck::No));
    assert!(!same_proc_sole_new_close(true, true, true, 0, 100, 100, false, false, 5, 5, 1, false, WriterCheck::No));
    assert!(!same_proc_sole_new_close(true, true, true, 0, 100, 100, false, false, 5, 5, 1, true, WriterCheck::Yes));
    assert!(!same_proc_sole_new_close(true, true, true, 0, 100, 100, false, false, 5, 5, 1, true, WriterCheck::Unknown));
}

/// Note everybody in this file, and the one about to be let in to them.
fn mix(mixed: &mut HashMap<u64, Vec<(i32, Line)>>, inside: &HashMap<u64, Vec<Inside>>, kept: &HashMap<u64, Vec<Kept>>, ino: u64, tid: i32, who: &Line) {
    let v = mixed.entry(ino).or_default();
    let there = inside.get(&ino).into_iter().flatten().map(|x| (x.0, x.7.clone()))
        .chain(kept.get(&ino).into_iter().flatten().map(|x| (x.0, x.4.clone())));
    for x in there.chain([(tid, who.clone())]) {
        if v.len() < 64 && !v.iter().any(|y| y.0 == x.0) { v.push(x) }
    }
}

/// Flags on an `Inside`/`Kept` record:
/// - `SHARED`: another writer was admitted beside this holder while it still held the file open.
/// - `SNAPPED`: we already took a mid-open snapshot of this holder's write into Core.
/// - `WRITE_ONLY`: `/proc/<tid>/syscall` showed `O_WRONLY`, `O_TRUNC`, or `creat` (not a read).
/// - `DOUBTFUL`: second report with unknown syscall identity while contended (not proof of a read).
/// - `APPENDS`: the same line showed `O_APPEND` (`>>`): what it writes goes after what is there.
/// - `EMPTIES`: it showed `O_TRUNC` or `creat`: nothing of what was there stays.
const SHARED: u8 = 1;
const SNAPPED: u8 = 2;
pub(crate) const WRITE_ONLY: u8 = 4;
const DOUBTFUL: u8 = 8;
pub(crate) const APPENDS: u8 = 16;
pub(crate) const EMPTIES: u8 = 32;

/// Who has a file open: (thread, when last answered, stamp, which group reported it, when it asked,
/// whether we found it at rest: it had its chance to write, and keeps the file open, like a log,
/// the system call it was in, where a second group may report the same open, its lineage,
/// how many permission answers are still owed for this open, `SHARED`/`SNAPPED` flags, the
/// group-switch epoch when it was admitted, and the per-gate event sequence of this open).
/// An opener counts as a writer before we hear of it, but only starts writing after we answer, so
/// "others are in there, and someone is a writer" means wait. It can wait here for longer than we
/// remember what it read.
type Inside = (i32, Instant, Stamp, RawFd, Instant, bool, Option<String>, Line, u32, u8, u64, u64);

/// We wait no longer than this for a thread to go to sleep in its open, to see what the open is for.
/// It can't go on before it had its turn on the processor, so this delays nobody but on a machine
/// with far too much to do.
const EARLY: Duration = Duration::from_millis(500);

/// Nobody waits longer than this for somebody else to come out of a file.
const LONGEST: Duration = Duration::from_secs(10);
/// A thread that waits for the disk has not had its chance to write: others go on waiting for it,
/// for this long at most after it was let in.
const STUCK: Duration = Duration::from_secs(60);

/// Let in so long ago that nobody waits for it any more: (thread, the version it was let in to,
/// when it asked, when it was let in, its lineage, when we found that it had left, flags, the
/// group-switch epoch when it was admitted, and the event sequence of this open). Kept until it
/// closes, however long that takes: a close without this would count as a read of the newest
/// version, and a save made from an older one would then take out what others saved meanwhile.
/// Whoever has left a file without a close may have handed it to a program it started (as in
/// `exec > file`, or a child given the open file as its output): the close then comes later, under
/// that program's number. Or the close is on its way to us, or it came as one for two. Nothing
/// says which, so the record stays for `KEEP` after it left: the version it names is not kept
/// for longer either.
type Kept = (i32, Stamp, Instant, Instant, Line, Option<Instant>, u8, u64, u64);

/// Does it wait for us, or for somebody who froze the file system? That one waits for every
/// open(O_TRUNC) under way, and so for those we keep waiting here.
fn waits_for_us(tid: i32) -> bool {
    fs::read_to_string(format!("/proc/{tid}/wchan")).is_ok_and(|w| w.starts_with("fanotify") || w.starts_with("percpu_rwsem"))
}

/// Does it wait for the disk? Then it has not had its chance to write, however long it has been in.
fn on_disk(tid: i32) -> bool { running(tid).0 == 'D' && !waits_for_us(tid) }

/// Others stop waiting for whoever was let in longer ago than `ttl`: it keeps the file open, or
/// its close went missing. Not for one that waits for the disk. What it was let in to is kept.
fn expire(v: &mut Vec<Inside>, kept: &mut HashMap<u64, Vec<Kept>>, ino: u64, ttl: Duration) {
    v.retain_mut(|x| {
        let age = x.1.elapsed();
        if x.8 > 0 {
            if age < STUCK { return true }
            eprintln!("swarmd: unanswered {} ino {} owed {} for {:?}", x.0, ino, x.8, age);
            x.8 = 0;
        }
        if age < ttl || age < STUCK && on_disk(x.0) { return true }
        kept.entry(ino).or_default().push((x.0, x.2, x.4, x.1, x.7.clone(), None, x.9, x.10, x.11));
        false
    });
}

#[test]
fn unanswered_record_stays_until_stuck() {
    let now = Instant::now();
    let stamp: Stamp = (1, 1_000_000_000, 10);
    let mut v: Vec<Inside> = vec![
        (101, now - Duration::from_secs(20), stamp, 3, now - Duration::from_secs(20), false, None, vec![101].into(), 2, 0, 0, 0),
        (102, now - STUCK - Duration::from_secs(1), stamp, 3, now - STUCK - Duration::from_secs(1), false, None, vec![102].into(), 1, 0, 0, 0),
    ];
    let mut kept = HashMap::new();
    expire(&mut v, &mut kept, 42, LONGEST);
    assert_eq!(v.len(), 1);
    assert_eq!(v[0].0, 101);
    assert_eq!(v[0].8, 2);
    assert_eq!(kept.get(&42).map(|k| k.iter().map(|x| x.0).collect::<Vec<_>>()), Some(vec![102]));
}
/// By thread: when we last looked, its time on a processor by then, how many looks in a row found
/// it at rest, and its state (for debugging).
type Looks = HashMap<i32, (Instant, u64, u8, char)>;

/// Is this thread, which we believe has a file open, neither waiting for the disk nor for a
/// processor? Then it had its chance to finish writing: it keeps the file open for long, or it
/// left and we were not told. Only true if two looks in a row say so. A thread that writes for
/// others (Node does that) is at rest only if the main thread of its process is.
fn at_rest(tid: i32, who: &[i32], looks: &mut Looks) -> bool {
    let main = who.first().copied().filter(|&m| m != tid);
    std::iter::once(tid).chain(main).fold(true, |all, t| {
        let (state, ran) = running(t);
        let was = looks.insert(t, (Instant::now(), ran, 0, state));
        let calm = match state {
            // Queued for a processor, or hardly ever on one.
            'R' => was.is_some_and(|w| Duration::from_nanos(ran.saturating_sub(w.1)) * 4 > w.0.elapsed()),
            'D' => waits_for_us(t),
            _ => true,
        };
        let row = if calm { was.map_or(0, |w| w.2).saturating_add(1) } else { 0 };
        looks.get_mut(&t).unwrap().2 = row;
        all & (row >= 2)
    })
}

/// Parse a `/proc/<tid>/syscall` line into a stable syscall identity.
/// Returns `None` for `"running"` or `"-1 ..."` (not parked in a syscall), so a running thread
/// is never stored or compared as an open identity.
fn parse_call(s: String) -> Option<String> {
    let t = s.trim();
    if t.is_empty() || t == "running" || t.starts_with("-1") {
        return None;
    }
    Some(s)
}

/// The system call a waiting thread is in, with its arguments: the same for as long as it waits.
fn call(tid: i32) -> Option<String> {
    fs::read_to_string(format!("/proc/{tid}/syscall")).ok().and_then(parse_call)
}

/// What a `/proc/<tid>/syscall` line says about an open: `WRITE_ONLY` when its flags cannot read
/// prior file contents (`O_WRONLY`, `O_TRUNC`, or `creat`), `APPENDS`, and `EMPTIES`.
fn open_call(s: &str) -> u8 {
    let mut it = s.split_whitespace();
    let Some(nr) = it.next().and_then(|x| x.parse::<i64>().ok()) else { return 0 };
    let flag_arg = match nr {
        #[cfg(target_arch = "x86_64")]
        libc::SYS_creat => return WRITE_ONLY | EMPTIES,
        8 => return WRITE_ONLY | EMPTIES, // 32-bit creat
        #[cfg(target_arch = "x86_64")]
        libc::SYS_open => it.nth(1),
        5 => it.nth(1), // 32-bit open
        libc::SYS_openat | 295 => it.nth(2),
        _ => return 0,
    };
    let Some(hex) = flag_arg.and_then(|x| x.strip_prefix("0x")) else { return 0 };
    let Ok(flags) = u64::from_str_radix(hex, 16) else { return 0 };
    let (acc, has) = ((flags as i32) & libc::O_ACCMODE, |f: i32| (flags as i32) & f != 0);
    if acc == libc::O_RDONLY && !has(libc::O_TRUNC) { return 0 }
    (if acc == libc::O_WRONLY || has(libc::O_TRUNC) { WRITE_ONLY } else { 0 })
        | (if has(libc::O_TRUNC) { EMPTIES } else if has(libc::O_APPEND) { APPENDS } else { 0 })
}

/// An open that only reads, or one that runs a program.
fn starts_work(s: &str) -> bool {
    let mut it = s.split_whitespace();
    let Some(nr) = it.next().and_then(|x| x.parse::<i64>().ok()) else { return false };
    let flags = match nr {
        libc::SYS_execve | libc::SYS_execveat => return true,
        #[cfg(target_arch = "x86_64")]
        libc::SYS_open => it.nth(1),
        libc::SYS_openat => it.nth(2),
        _ => return false,
    };
    flags.and_then(|x| u64::from_str_radix(x.strip_prefix("0x")?, 16).ok())
        .is_some_and(|f| f as i32 & (libc::O_ACCMODE | libc::O_CREAT | libc::O_TRUNC) == 0)
}

#[test]
fn only_reads_wait_while_we_stop() {
    let open = |flags: i32| starts_work(&format!("{} 0xffffff9c 0x7fff {flags:#x} 0x1b6 0x0 0x0 0x1 0x2\n", libc::SYS_openat));
    assert!(open(libc::O_RDONLY) && open(libc::O_CLOEXEC));
    assert!(!open(libc::O_WRONLY) && !open(libc::O_RDWR) && !open(libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC) && !open(libc::O_CREAT));
    assert!(starts_work(&format!("{} 0x1 0x2 0x3 0x0 0x0 0x0 0x1 0x2\n", libc::SYS_execve)));
}

#[test]
fn syscall_identity_and_open_flags() {
    let write_only = |s: &str| open_call(s) & WRITE_ONLY != 0;
    assert_eq!(parse_call("running\n".into()), None);
    assert_eq!(parse_call("-1 0x7fff 0x7f00\n".into()), None);
    assert_eq!(parse_call("".into()), None);
    let ro = format!("{} 0xffffff9c 0x7fff 0x0 0x0 0x0 0x0 0x1 0x2\n", libc::SYS_openat);
    let rw = format!("{} 0xffffff9c 0x7fff 0x80002 0x0 0x0 0x0 0x1 0x2\n", libc::SYS_openat);
    let wo = format!("{} 0xffffff9c 0x7fff 0x1 0x0 0x0 0x0 0x1 0x2\n", libc::SYS_openat);
    let rwt = format!("{} 0xffffff9c 0x7fff 0x202 0x1b6 0x0 0x0 0x1 0x2\n", libc::SYS_openat);
    assert!(parse_call(ro.clone()).is_some());
    assert!(!write_only(&ro));
    assert!(!write_only(&rw));
    assert!(write_only(&wo));
    assert!(write_only(&rwt));
    #[cfg(target_arch = "x86_64")]
    {
        let o_wo = format!("{} 0x7fff 0x241 0x1b6 0x0 0x0 0x0 0x1 0x2\n", libc::SYS_open);
        let o_ro = format!("{} 0x7fff 0x0 0x0 0x0 0x0 0x0 0x1 0x2\n", libc::SYS_open);
        let cr = format!("{} 0x7fff 0x1b6 0x0 0x0 0x0 0x0 0x1 0x2\n", libc::SYS_creat);
        assert!(write_only(&o_wo));
        assert!(!write_only(&o_ro));
        assert!(write_only(&cr));
    }
    let oa2 = format!("{} 0xffffff9c 0x7fff 0x7ffe 0x18 0x0 0x0 0x1 0x2\n", libc::SYS_openat2);
    assert!(!write_only(&oa2));
    // `cat >> f`, `open(f, "a+")`, `cat > f`, and a log opened with both: it is empty then.
    for (flags, want) in [
        (libc::O_WRONLY | libc::O_CREAT | libc::O_APPEND, WRITE_ONLY | APPENDS),
        (libc::O_RDWR | libc::O_CREAT | libc::O_APPEND, APPENDS),
        (libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC, WRITE_ONLY | EMPTIES),
        (libc::O_WRONLY | libc::O_TRUNC | libc::O_APPEND, WRITE_ONLY | EMPTIES),
        (libc::O_RDONLY | libc::O_APPEND, 0),
        (libc::O_RDWR, 0),
    ] {
        assert_eq!(open_call(&format!("{} 0xffffff9c 0x7fff {flags:#x} 0x1b6 0x0 0x0 0x1 0x2\n", libc::SYS_openat)), want, "{flags:#x}");
    }
}

/// True when an open must read `/proc/<tid>/syscall` to recognize a duplicate report from a
/// second group (active/recent group switch, or `shard_mark` on a non-empty `main` open) or to
/// classify `O_WRONLY`/`O_TRUNC`/`O_APPEND` opens on a non-empty file that was written lately.
///
/// A brand-new empty file (`len == 0 && !had_holders`) when `!doubled` needs neither:
/// - `shard_mark` only runs when `m.len() > 0`, so no shard mark is added for this open,
/// - `Ev::Opened` is only sent when `len >= 1`, so `WRITE_ONLY` has no `reads` entry to update,
/// - `answer()` re-stats fresh and re-checks right before `allow(f)` if the file grew meanwhile.
fn need_open_syscall(doubled: bool, on_main: bool, len: u64, had_holders: bool, lately: bool) -> bool {
    doubled || (on_main && (len > 0 || had_holders)) || lately
}

#[test]
fn empty_new_file_skips_open_syscall_only_when_not_doubled() {
    // Quiet brand-new empty file on main: no shard_mark, no Ev::Opened, no retiring groups.
    assert!(!need_open_syscall(false, true, 0, false, false));
    // Group switch / retiring groups active: MUST check syscall even for empty new file.
    assert!(need_open_syscall(true, true, 0, false, false));
    assert!(need_open_syscall(true, false, 0, false, false));
    // Non-empty file on main: shard_mark runs and can double-report.
    assert!(need_open_syscall(false, true, 1, false, false));
    // Contended empty file (existing holder in inside/kept): keep syscall identity.
    assert!(need_open_syscall(false, true, 0, true, false));
    // Sharded open of a file written lately: must classify O_WRONLY/O_TRUNC/O_APPEND.
    assert!(need_open_syscall(false, false, 10, false, true));
    // Quiet sharded open of any other file: already skipped.
    assert!(!need_open_syscall(false, false, 10, false, false));
}

/// Classify a `FAN_OPEN_PERM` that matches an existing `inside` record on a different group.
/// Returns `(again, doubtful)`.
fn classify_reopen(
    mine_diff_group: bool,
    owed: u32,
    x_call: Option<&str>,
    c2: Option<&str>,
    others: bool,
    waited: bool,
) -> (bool, bool) {
    let again = mine_diff_group && (owed > 0 || match (x_call, c2) {
        (Some(a), Some(b)) => a == b,
        _ => !others && !waited,
    });
    let doubtful = !again && mine_diff_group && (x_call.is_none() || c2.is_none());
    (again, doubtful)
}

/// True when an incoming open should park behind existing holders or waiters.
fn should_park_open(again: bool, others: bool, waited: bool, has_mine: bool, watch: bool, has_writer: bool) -> bool {
    !again && (others || waited && !has_mine) && !watch && has_writer
}

#[test]
fn empty_reopen_without_identity_across_switch_window() {
    // T opened a brand-new empty file without syscall identity (x_call = None), was answered
    // (owed = 0), and a switch starts before T leaves fsnotify() so new_main reports T again.
    let c2 = Some("257 0xffffff9c 0x7fff 0x241 0x1b6");

    // 1. Private temp file (no other thread opened it): recognized as again=true, not parked.
    let (again, doubtful) = classify_reopen(true, 0, None, c2, false, false);
    assert!((again, doubtful) == (true, false));
    assert!(!should_park_open(again, false, false, true, false, true));

    // 2. Two-thread contention (T writable or B writable): B parked behind T, so waited=true
    //    and others=false (only T is in `inside`). T's second report gets again=false,
    //    doubtful=true, but is NOT parked because `has_mine` is true and `others` is false.
    let (again, doubtful) = classify_reopen(true, 0, None, c2, false, true);
    assert!((again, doubtful) == (false, true));
    assert!(!should_park_open(again, false, true, true, false, true));

    // 3a. Two read-only openers (T O_RDONLY, B O_RDONLY): B entered `inside` (others=true),
    //     no writer exists (has_writer=false): T's second report is NOT parked.
    let (again, doubtful) = classify_reopen(true, 0, None, c2, true, false);
    assert!((again, doubtful) == (false, true));
    assert!(!should_park_open(again, true, false, true, false, false));

    // 3b. Three-thread case (T O_RDONLY, B O_RDONLY in `inside` so others=true, plus a 3rd
    //     writer C arriving so has_writer=true): T's second report DOES park behind B (for at
    //     most `patience`, never losing an edit; quiet sharded opens already share this path).
    assert!(should_park_open(again, true, false, true, false, true));
}

/// The process of a thread, as far as we know.
fn main_of(tid: i32, who: &[i32]) -> i32 {
    who.first().copied().unwrap_or(tid)
}

/// State of a thread, and its nanoseconds on a processor so far. 'X' if it is no more.
fn running(tid: i32) -> (char, u64) {
    let read = |n: &str| fs::read_to_string(format!("/proc/{tid}/{n}")).unwrap_or_default();
    let state = read("stat").rsplit_once(") ").and_then(|x| x.1.chars().next()).unwrap_or('X');
    (state, read("schedstat").split(' ').next().and_then(|x| x.parse().ok()).unwrap_or(0))
}

/// May we see what other programs have open? Without this right, left() never has an answer.
fn may_look() -> bool {
    const SYS_PTRACE: u64 = 1 << 19;
    let s = fs::read_to_string("/proc/self/status").unwrap_or_default();
    s.lines().find_map(|l| l.strip_prefix("CapEff:")).and_then(|x| u64::from_str_radix(x.trim(), 16).ok()).is_some_and(|c| c & SYS_PTRACE != 0)
}

/// Past its open()? Until that returns, the file is not in its list of open files yet. No answer
/// if it is on a processor just now. A thread that is no more is past everything.
fn past_open(tid: i32) -> Option<bool> {
    const OPENS: &[i64] = &[
        #[cfg(target_arch = "x86_64")] libc::SYS_open, #[cfg(target_arch = "x86_64")] libc::SYS_creat,
        5, 8, 295, // open, creat and openat of 32-bit programs
        libc::SYS_openat, libc::SYS_openat2, libc::SYS_execve, libc::SYS_execveat, libc::SYS_io_uring_enter,
    ];
    match fs::read_to_string(format!("/proc/{tid}/syscall")) {
        Ok(s) => s.split(' ').next()?.trim().parse::<i64>().ok().filter(|&n| n >= 0).map(|n| !OPENS.contains(&n)),
        Err(e) => gone(&e).then_some(true),
    }
}

fn gone(e: &std::io::Error) -> bool { matches!(e.raw_os_error(), Some(libc::ENOENT | libc::ESRCH)) }

/// The inodes a process has open, and whether any handle on each is writable.
/// Only reads /proc, so it never waits for a disk. No answer if we may not look,
/// or if there are so many that everybody would wait for us.
fn open_files(pid: i32) -> Option<HashMap<u64, bool>> {
    let dir = match fs::read_dir(format!("/proc/{pid}/fdinfo")) {
        Ok(d) => d,
        Err(e) => return gone(&e).then(HashMap::new),
    };
    let mut all = HashMap::new();
    for (n, e) in dir.enumerate() {
        if n >= 4096 { return None }
        match e.and_then(|e| fs::read_to_string(e.path())) {
            Ok(s) => {
                let ino: u64 = s.lines().find_map(|l| l.strip_prefix("ino:"))?.trim().parse().ok()?;
                let w = s.lines().find_map(|l| l.strip_prefix("flags:"))
                    .and_then(|f| u32::from_str_radix(f.trim(), 8).ok())
                    .is_none_or(|f| f & 3 != 0);
                *all.entry(ino).or_insert(false) |= w;
            }
            Err(e) if gone(&e) => {} // closed just now
            Err(_) => return None,
        }
    }
    Some(all)
}

#[cfg(feature = "chaos")]
struct ChaosDrop {
    state: u64,
    every: u64,
    dropped: u64,
    real_dropped: u64,
    by_reason: [u64; 5],
    last_log: Instant,
    last_snapshot: (u64, u64, u64),
}

#[cfg(feature = "chaos")]
impl ChaosDrop {
    const REASONS: [&'static str; 5] = ["repeat", "had", "somebody is writing", "shared late", "changing"];

    fn from_env() -> Self {
        let every = std::env::var("CHAOS_DROP").ok().and_then(|s| s.parse::<u64>().ok()).unwrap_or(20);
        let seed = std::env::var("CHAOS_SEED").ok().and_then(|s| s.parse::<u64>().ok()).unwrap_or_else(|| {
            let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos() as u64;
            t ^ (std::process::id() as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15)
        });
        let state = if seed == 0 { 0xdead_beef_cafe_babe } else { seed };
        eprintln!("swarmd: chaos seed={seed} drop=1/{every}");
        Self { state, every, dropped: 0, real_dropped: 0, by_reason: [0; 5], last_log: Instant::now(), last_snapshot: (0, 0, 0) }
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.state = x;
        x.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn pick(&mut self) -> Option<usize> {
        if self.every == 0 { return None }
        let r = self.next_u64();
        if r % self.every != 0 { return None }
        Some(((r / self.every) % 5) as usize)
    }
}

/// Safety net under every gate rule that drops a `FAN_CLOSE_WRITE` (`repeat`, `had`,
/// `somebody is writing`, or `SHARED` `late`).
///
/// Whenever a write-close is dropped whose stamp has not yet been sent to Core (`sent`),
/// we pin its `File` here (in memory, bounded by `cap`) so even a temporary file that is
/// renamed or unlinked meanwhile stays readable and resolvable through `/proc/self/fd`.
///
/// Why this cannot turn a half-written file into a version:
/// - On the periodic sweep (`incoming_tid = None`), we only read when `has_writer(&f)` is
///   `false`. `has_writer` requests `F_SETLEASE(F_RDLCK)`, which the kernel grants if and
///   only if `inode->i_writecount == 0` (zero writable descriptors anywhere on the system),
///   proving every writer has closed the file.
/// - Right before a new `FAN_OPEN_PERM` (`incoming_tid = Some(tid)`) is admitted, that
///   incoming writer's `open()` has already incremented `i_writecount` before `O_TRUNC` runs.
///   If `has_writer(&f)` is `false` (read-only opener), zero writers exist. If `has_writer`
///   is `true`, we only rescue when the file is non-empty and no other holder in `inside` or
///   `kept` still owes an answer (`x.8 > 0`) or holds a writable fd in `/proc/<pid>/fdinfo`.
///
/// What happens when a new writer is already inside:
/// - Its writable fd keeps `has_writer(&f) == true` (and `open_files` reports writable), so
///   `OwedWrites` skips the inode and leaves it pinned. When that writer closes normally and
///   updates `sent[ino]`, the next check sees `sent[ino] == now_stamp` and drops the entry
///   silently. If that writer's close were also dropped, we rescue once `has_writer` clears.
///
/// `sent` is only a short-lived shortcut (30 s, capped at 65,536 entries oldest-first) so it stays
/// bounded under heavy rename churn; Core itself drops any rescued stamp it already holds in
/// `done` or in `files[p]`'s version stamps.
/// Known holder metadata captured at defer time so a rescued close retains its lineage and
/// start time whenever the file was not overwritten before rescue.
struct OwedMeta {
    by: i32,
    who: Line,
    opened: Option<Stamp>,
    since: Instant,
    flags: u8,
}

type OwedRescued = (u64, Instant, Stamp, Bytes, File, &'static str, Option<OwedMeta>);

struct OwedWrites {
    entries: HashMap<u64, (Instant, Stamp, File, &'static str, Option<OwedMeta>)>,
    sent: HashMap<u64, (Instant, u64, Stamp, Option<u64>)>,
    sent_order: VecDeque<(u64, Instant, u64)>,
    sent_seq: u64,
    cap: usize,
    sent_cap: usize,
    rescued: u64,
    #[cfg(feature = "chaos")]
    covered: u64,
    #[cfg(feature = "chaos")]
    replaced: u64,
    #[cfg(feature = "chaos")]
    failed: u64,
}

impl OwedWrites {
    const SENT_TTL: Duration = Duration::from_secs(30);
    const SENT_CAP: usize = 65_536;

    fn new(cap: usize) -> Self {
        Self::with_sent_cap(cap, Self::SENT_CAP)
    }

    fn with_sent_cap(cap: usize, sent_cap: usize) -> Self {
        Self {
            entries: HashMap::new(),
            sent: HashMap::new(),
            sent_order: VecDeque::new(),
            sent_seq: 0,
            cap: cap.max(1),
            sent_cap: sent_cap.max(1),
            rescued: 0,
            #[cfg(feature = "chaos")]
            covered: 0,
            #[cfg(feature = "chaos")]
            replaced: 0,
            #[cfg(feature = "chaos")]
            failed: 0,
        }
    }

    fn has_sent(&self, ino: u64, stamp: Stamp, gen_ver: Option<u64>) -> bool {
        self.sent.get(&ino).is_some_and(|x| x.2 == stamp && x.3 == gen_ver && x.0.elapsed() < Self::SENT_TTL)
    }

    fn note_sent(&mut self, ino: u64, stamp: Stamp, gen_ver: Option<u64>) {
        let now = Instant::now();
        self.sent_seq += 1;
        let seq = self.sent_seq;
        self.sent.insert(ino, (now, seq, stamp, gen_ver));
        self.sent_order.push_back((ino, now, seq));
        while self.sent.len() > self.sent_cap {
            let Some((old_ino, _, old_seq)) = self.sent_order.pop_front() else { break };
            if self.sent.get(&old_ino).is_some_and(|x| x.1 == old_seq) {
                self.sent.remove(&old_ino);
            }
        }
        if self.sent_order.len() > self.sent_cap.saturating_mul(2) {
            self.sent_order.retain(|&(i, _, s)| self.sent.get(&i).is_some_and(|x| x.1 == s));
        }
        if self.entries.get(&ino).is_some_and(|(_, _, f, _, _)| f.metadata().ok().map(|m| stamp_of(&m)) == Some(stamp) && inode_gen(f) == gen_ver) {
            self.entries.remove(&ino);
            #[cfg(feature = "chaos")]
            { self.covered += 1; }
        }
    }

    /// Free one descriptor slot under fd pressure: prefer rescuing an idle entry (`!has_writer`)
    /// so we deliver it instead of losing it; only drop (logging `LOST`) if every entry still
    /// has an active writer or cannot be read.
    fn evict_or_rescue_oldest(&mut self) -> Option<OwedRescued> {
        let idle_ino = self.entries.iter()
            .filter(|(_, (_, _, f, _, _))| !has_writer(f))
            .min_by_key(|(_, x)| x.0)
            .map(|(&k, _)| k);
        if let Some(ino) = idle_ino {
            if let Some((when, stamp, body, pin, reason, meta)) = self.ready_to_rescue(ino, || true, false) {
                return Some((ino, when, stamp, body, pin, reason, meta));
            }
            if !self.entries.contains_key(&ino) {
                return None; // covered or already removed
            }
        }
        if let Some((&old_ino, old_reason)) = self.entries.iter().min_by_key(|(_, x)| x.0).map(|(k, x)| (k, x.3)) {
            self.entries.remove(&old_ino);
            #[cfg(feature = "chaos")]
            { self.failed += 1; }
            eprintln!("swarmd: LOST owed close (fd pressure) ino {old_ino} ({old_reason})");
        }
        None
    }

    fn defer(&mut self, ino: u64, cur_stamp: Stamp, f: File, reason: &'static str, meta: Option<OwedMeta>) -> Option<OwedRescued> {
        if self.has_sent(ino, cur_stamp, inode_gen(&f)) {
            #[cfg(feature = "chaos")]
            { self.covered += 1; }
            return None;
        }
        let mut overflow = None;
        if !self.entries.contains_key(&ino) && self.entries.len() >= self.cap {
            overflow = self.evict_or_rescue_oldest();
        }
        #[cfg(feature = "chaos")]
        if self.entries.contains_key(&ino) {
            self.replaced += 1;
        }
        self.entries.insert(ino, (Instant::now(), cur_stamp, f, reason, meta));
        overflow
    }

    /// Inspect `ino` if pinned. Returns `Some((when, stamp, body, pin, reason, meta))` when the
    /// inode has an unsent, closed save ready to rescue.
    fn ready_to_rescue(&mut self, ino: u64, other_writing: impl FnOnce() -> bool, before_admit: bool) -> Option<(Instant, Stamp, Bytes, File, &'static str, Option<OwedMeta>)> {
        let (when, _, ref f, reason, _) = *self.entries.get(&ino)?;
        let Ok(m) = f.metadata() else {
            self.entries.remove(&ino);
            #[cfg(feature = "chaos")]
            { self.failed += 1; }
            eprintln!("swarmd: dropped owed close (stat failed) ino {ino} ({reason})");
            return None;
        };
        let now_stamp = stamp_of(&m);
        let cur_gen = inode_gen(f);
        if self.has_sent(ino, now_stamp, cur_gen) {
            self.entries.remove(&ino);
            #[cfg(feature = "chaos")]
            { self.covered += 1; }
            return None;
        }
        if has_writer(f) && (!before_admit || now_stamp.2 == 0 || other_writing()) {
            if when.elapsed() > KEEP {
                self.entries.remove(&ino);
                #[cfg(feature = "chaos")]
                { self.failed += 1; }
                eprintln!("swarmd: dropped owed close (still open after KEEP) ino {ino} ({reason})");
            }
            return None;
        }
        let (when, deferred_stamp, f, reason, meta) = self.entries.remove(&ino)?;
        let (stamp, body) = match slurp_raw(&f) {
            RawSlurp::Utf8(stamp, body) => (stamp, body),
            sl @ (RawSlurp::Changing | RawSlurp::Unreadable) => {
                let kind = if matches!(sl, RawSlurp::Changing) { "changing" } else { "unreadable" };
                if when.elapsed() > KEEP {
                    #[cfg(feature = "chaos")]
                    { self.failed += 1; }
                    eprintln!("swarmd: dropped owed close (still {kind} after KEEP) ino {ino} ({reason})");
                } else {
                    self.entries.insert(ino, (when, deferred_stamp, f, reason, meta));
                }
                return None;
            }
            RawSlurp::Binary(_, _) | RawSlurp::TooBig(_) => {
                #[cfg(feature = "chaos")]
                { self.failed += 1; }
                eprintln!("swarmd: dropped owed close (non-text/too-big) ino {ino} ({reason})");
                return None;
            }
        };
        if self.has_sent(ino, stamp, cur_gen) {
            #[cfg(feature = "chaos")]
            { self.covered += 1; }
            return None;
        }
        self.rescued += 1;
        // Retain captured holder metadata only if the file was not modified after defer.
        let meta = meta.filter(|_| stamp == deferred_stamp);
        Some((when, stamp, body, f, reason, meta))
    }

    fn sweep(&mut self) {
        while let Some(&(old_ino, ts, old_seq)) = self.sent_order.front() {
            if ts.elapsed() < Self::SENT_TTL { break }
            self.sent_order.pop_front();
            if self.sent.get(&old_ino).is_some_and(|x| x.1 == old_seq) {
                self.sent.remove(&old_ino);
            }
        }
        #[cfg(feature = "chaos")]
        let failed = &mut self.failed;
        self.entries.retain(|&ino, x| {
            if x.0.elapsed() < KEEP { return true }
            #[cfg(feature = "chaos")]
            { *failed += 1; }
            eprintln!("swarmd: dropped owed close (expired after KEEP) ino {ino} ({})", x.3);
            false
        });
    }
}

#[test]
fn owed_writes_waits_for_writer_and_rescues_renamed_temp() {
    let _lease_guard = LEASE_FORK_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    use std::io::Write;
    let dir = std::env::temp_dir().join(format!("swarmd-owed-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let tmp = dir.join("f.tmp");
    let dst = dir.join("f.txt");
    let mut w = fs::OpenOptions::new().read(true).write(true).create(true).truncate(true).open(&tmp).unwrap();
    w.write_all(b"half").unwrap();
    let pin = fs::File::open(&tmp).unwrap();
    let m = pin.metadata().unwrap();
    let ino = m.ino();
    let mut owed = OwedWrites::new(4);
    owed.defer(ino, stamp_of(&m), pin, "somebody is writing", None);
    // While the writer still holds `w`, has_writer is true -> must NOT rescue half-written text.
    assert!(owed.ready_to_rescue(ino, || true, false).is_none());
    // Finish writing, rename tmp -> dst, then close `w`.
    w.write_all(b"-complete\n").unwrap();
    fs::rename(&tmp, &dst).unwrap();
    drop(w);
    // Now has_writer is false -> rescues the complete renamed file via the pinned fd.
    let (_, stamp, body, rescued_pin, reason, _) = owed.ready_to_rescue(ino, || false, false).expect("should rescue");
    assert_eq!(&*body, "half-complete\n");
    assert_eq!(reason, "somebody is writing");
    assert_eq!(owed.rescued, 1);
    let resolved = fs::read_link(format!("/proc/self/fd/{}", rescued_pin.as_raw_fd())).unwrap();
    assert_eq!(resolved, dst);
    // Recording `sent` makes a repeat defer for the same stamp + generation a no-op.
    owed.note_sent(ino, stamp, inode_gen(&rescued_pin));
    owed.defer(ino, stamp, fs::File::open(&dst).unwrap(), "repeat", None);
    assert!(owed.entries.is_empty());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn owed_writes_caps_sent_oldest_first_and_rescues_empty_file() {
    let _lease_guard = LEASE_FORK_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut owed = OwedWrites::with_sent_cap(4, 3);
    let s = |ino: u64, n: u64| -> Stamp { (ino, n as i64, n) };
    owed.note_sent(1, s(1, 1), Some(10));
    owed.note_sent(2, s(2, 1), Some(20));
    owed.note_sent(3, s(3, 1), Some(30));
    assert_eq!(owed.sent.len(), 3);
    // Refresh inode 2, then insert inode 4: oldest is 1, so 1 is evicted.
    owed.note_sent(2, s(2, 2), Some(20));
    owed.note_sent(4, s(4, 1), Some(40));
    assert_eq!(owed.sent.len(), 3);
    assert!(!owed.has_sent(1, s(1, 1), Some(10)), "oldest entry 1 should be evicted");
    assert!(owed.has_sent(2, s(2, 2), Some(20)));
    assert!(!owed.has_sent(2, s(2, 2), Some(21)), "recycled inode with same stamp in 4 ms tick must not match old generation");
    assert!(owed.has_sent(3, s(3, 1), Some(30)));
    assert!(owed.has_sent(4, s(4, 1), Some(40)));
    // Insert inode 5: oldest is now 3 (since 2 was refreshed after 3).
    owed.note_sent(5, s(5, 1), Some(50));
    assert!(!owed.has_sent(3, s(3, 1), Some(30)), "next oldest entry 3 should be evicted");
    assert!(owed.has_sent(2, s(2, 2), Some(20)));
    assert!(owed.has_sent(4, s(4, 1), Some(40)));
    assert!(owed.has_sent(5, s(5, 1), Some(50)));

    // Empty file (len == 0): must NOT rescue while writer is open, MUST rescue once closed.
    let dir = std::env::temp_dir().join(format!("swarmd-owed-empty-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let fpath = dir.join("empty.txt");
    let w = fs::OpenOptions::new().read(true).write(true).create(true).truncate(true).open(&fpath).unwrap();
    let pin = fs::File::open(&fpath).unwrap();
    let m = pin.metadata().unwrap();
    let ino = m.ino();
    owed.defer(ino, stamp_of(&m), pin, "shared late", None);
    assert!(owed.ready_to_rescue(ino, || false, true).is_none(), "must not rescue empty file while writer is open");
    drop(w);
    let (_, stamp, body, _, reason, _) = owed.ready_to_rescue(ino, || false, false).expect("must rescue closed empty file");
    assert_eq!(stamp.2, 0);
    assert!(body.is_empty());
    assert_eq!(reason, "shared late");
    let _ = fs::remove_dir_all(&dir);
}

/// Only wake a parked waiter after the 10 ms `OwedWrites` sweep if the owed entry was actually
/// resolved (rescued or covered) AND `inside` is clear. If a writer without an `inside` record
/// still holds a writable fd (`has_writer == true`), the entry stays in `owed_writes` and the
/// waiter must stay parked until `patience` or that writer's close.
fn should_wake_after_owed_sweep(still_owed: bool, inside_clear: bool) -> bool {
    !still_owed && inside_clear
}

#[test]
fn owed_sweep_waits_while_untracked_writer_holds_file() {
    let _lease_guard = LEASE_FORK_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    use std::io::Write;
    let dir = std::env::temp_dir().join(format!("swarmd-owed-wake-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let fpath = dir.join("f.txt");
    let mut w = fs::OpenOptions::new().read(true).write(true).create(true).truncate(true).open(&fpath).unwrap();
    w.write_all(b"half").unwrap();
    let pin = fs::File::open(&fpath).unwrap();
    let m = pin.metadata().unwrap();
    let ino = m.ino();
    let mut owed = OwedWrites::new(4);
    owed.defer(ino, stamp_of(&m), pin, "somebody is writing", None);
    // Writer without an `inside` record (`inside_clear == true`) still holds `w`:
    // sweep does nothing, entry stays owed, waiter must NOT be woken early.
    assert!(owed.ready_to_rescue(ino, || false, false).is_none());
    assert!(owed.entries.contains_key(&ino));
    assert!(!should_wake_after_owed_sweep(owed.entries.contains_key(&ino), true));
    // Once the writer finishes and closes, the sweep rescues and removes the entry -> wake allowed.
    w.write_all(b"-done\n").unwrap();
    drop(w);
    assert!(owed.ready_to_rescue(ino, || false, false).is_some());
    assert!(!owed.entries.contains_key(&ino));
    assert!(should_wake_after_owed_sweep(owed.entries.contains_key(&ino), true));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn owed_writes_cap_rescues_idle_entries_instead_of_dropping() {
    let _lease_guard = LEASE_FORK_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!("swarmd-owed-cap-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let mut owed = OwedWrites::new(4);
    let mut arrived = Vec::new();
    for k in 0..10 {
        let p = dir.join(format!("f{k}.txt"));
        let body = format!("save-{k}\n");
        fs::write(&p, &body).unwrap();
        let pin = fs::File::open(&p).unwrap();
        let m = pin.metadata().unwrap();
        if let Some((_, _, _, b, _, _, _)) = owed.defer(m.ino(), stamp_of(&m), pin, "repeat", None) {
            arrived.push(b.to_string());
        }
    }
    let rest: Vec<u64> = owed.entries.keys().copied().collect();
    for ino in rest {
        if let Some((_, _, b, _, _, _)) = owed.ready_to_rescue(ino, || false, false) {
            arrived.push(b.to_string());
        }
    }
    arrived.sort();
    let mut expected: Vec<String> = (0..10).map(|k| format!("save-{k}\n")).collect();
    expected.sort();
    assert_eq!(arrived, expected, "all 10 idle owed closes must arrive even with cap=4");
    let _ = fs::remove_dir_all(&dir);
}

/// A sole answered holder on an inode receiving a `FAN_CLOSE_WRITE` whose stamp already moved
/// past what it was let in to (`cur_stamp != opened_stamp`) must have already finished its
/// `open()` and written, even if it has since entered `open()` on another file. Requiring a
/// changed stamp prevents an earlier writer's late close (with the same stamp) from stealing a
/// newly admitted holder's record while it is still opening.
fn sole_answered_wrote(wrote: bool, entries: usize, owed: u32, cur_stamp: Stamp, opened_stamp: Stamp) -> bool {
    wrote && entries == 1 && owed == 0 && cur_stamp != opened_stamp
}

#[test]
fn sole_answered_requires_changed_stamp() {
    let s1: Stamp = (42, 100_000_000_000, 50);
    let s2: Stamp = (42, 101_000_000_000, 60);
    assert!(!sole_answered_wrote(true, 1, 0, s1, s1), "same stamp may be an earlier writer's late close");
    assert!(sole_answered_wrote(true, 1, 0, s2, s1), "changed stamp on sole answered holder");
    assert!(!sole_answered_wrote(true, 1, 1, s2, s1), "answer still owed");
    assert!(!sole_answered_wrote(true, 2, 0, s2, s1), "multiple holders");
    assert!(!sole_answered_wrote(false, 1, 0, s2, s1), "not a write close");
}

/// Which of these (thread, its process, inode, known_past_open) have certainly left the file we
/// let them in to?
///
/// The close does not always say so. A program started by another thread of that process gets a copy
/// of every open file, and lets go of it only when it starts running (or never). If it is the last to
/// let go, the one close there is carries its number. Several such closes come as one event.
/// When `known_past` is true (we already saw a later fanotify event from that thread), the thread
/// has definitely returned from its open() of this inode even if it is now in open() on another file.
fn left_with(who: &[(i32, i32, u64, bool)]) -> Vec<bool> {
    // In this order: whoever was past its open() then had the file in the list, or has closed it.
    let past: Vec<bool> = who.iter().map(|x| x.3 || past_open(x.0) == Some(true)).collect();
    let mut open: HashMap<i32, Option<HashMap<u64, bool>>> = HashMap::new();
    who.iter().zip(past).map(|(x, past)| past && open.entry(x.1).or_insert_with(|| open_files(x.1)).as_ref().is_some_and(|o| !o.contains_key(&x.2))).collect()
}

#[cfg(test)]
fn left(who: &[(i32, i32, u64)]) -> Vec<bool> {
    let ext: Vec<_> = who.iter().map(|&(t, m, i)| (t, m, i, false)).collect();
    left_with(&ext)
}

/// Who left, when somebody we never let in closed the file and left() can't say, because the thread
/// is on a processor just now? Whoever closed it had a copy, and only its own ancestors can have given
/// it one. So if one thread alone among the closer's ancestors was let in, and its process no longer
/// has the file open, then it was that one. `open` answers whether a process still has the file.
fn heir(let_in: &[(i32, i32, u64)], closer: &[i32], past: impl Fn(i32) -> Option<bool>, open: impl Fn(i32) -> Option<bool>) -> Option<usize> {
    let mut opens: HashMap<i32, Option<bool>> = HashMap::new();
    // A closer that is no more has no ancestors to look at, so only match if one thread alone left.
    // An ancestor whose process still has the file open has not left it.
    let mut hits = let_in.iter().enumerate()
        .filter(|(_, x)| closer.is_empty() || closer.iter().skip(1).any(|&p| p == x.1))
        .filter(|(_, x)| *opens.entry(x.1).or_insert_with(|| open(x.1)) != Some(true));
    let (first_i, &(tid, main, _)) = hits.next()?;
    let (mut prev_i, mut last_i) = (None, first_i);
    for (i, x) in hits {
        if x.0 != tid { return None }
        (prev_i, last_i) = (Some(last_i), i);
    }
    if opens[&main] != Some(false) { return None }
    // On its way in for another time: then it was the time before.
    if past(tid) == Some(false) { prev_i } else { Some(last_i) }
}

#[test]
fn a_copy_closed_while_its_owner_is_busy() {
    let (a, other, outer, closed, held) = ((11, 10, 7), (99, 90, 7), (5, 5, 7), |_| Some(false), |_| Some(true));
    let kid = [20, 10, 5, 1];
    assert_eq!(heir(&[a], &kid, |_| None, closed), Some(0));
    assert_eq!(heir(&[a], &[], |_| None, closed), Some(0), "the closer is no more");
    assert_eq!(heir(&[a, a], &kid, |_| None, closed), Some(1));
    assert_eq!(heir(&[a, a], &kid, |_| Some(false), closed), Some(0), "it is opening the file again");
    assert_eq!(heir(&[a], &kid, |_| Some(false), closed), None, "it is not in yet");
    assert_eq!(heir(&[a], &kid, |_| None, held), None, "its process still has the file");
    assert_eq!(heir(&[a], &kid, |_| None, |_| None), None, "we may not look");
    assert_eq!(heir(&[a], &[20, 30], |_| None, closed), None, "no child of it");
    assert_eq!(heir(&[a], &[10, 1], |_| None, closed), None, "the process itself, not a child");
    assert_eq!(heir(&[a, (12, 10, 7)], &kid, |_| None, closed), None, "it may be either");
    assert_eq!(heir(&[other, a], &kid, |_| None, closed), Some(1), "an unrelated holder stays out of it");
    assert_eq!(heir(&[other, a, a], &kid, |_| Some(false), closed), Some(1));
    assert_eq!(heir(&[outer, a], &kid, |_| None, |p| Some(p == 5)), Some(1), "an outer ancestor still holding the file does not block a child that closed it");
    assert_eq!(heir(&[outer, a], &kid, |_| None, closed), None, "both ancestors left, could be either");
    assert_eq!(heir(&[outer, a], &kid, |_| None, |p| (p != 5).then_some(false)), None, "unreadable outer ancestor cannot be ruled out");
    assert_eq!(heir(&[other, a], &[], |_| None, closed), None, "without ancestors, could be either");
    assert_eq!(heir(&[], &kid, |_| None, closed), None);
}

#[test]
fn a_copy_of_an_open_file_is_closed_last() {
    use std::os::fd::{AsRawFd, IntoRawFd};
    let p = std::env::temp_dir().join(format!("swarmd-left-{}", std::process::id()));
    fs::write(&p, "x").unwrap();
    let (say, heard) = channel::<i32>();
    let (go, wait) = channel::<()>();
    let f = File::open(&p).unwrap();
    let (ino, fd) = (f.metadata().unwrap().ino(), f.as_raw_fd());
    let t = std::thread::spawn(move || { say.send(unsafe { libc::gettid() }).unwrap(); wait.recv().ok(); });
    let (tid, me) = (heard.recv().unwrap(), std::process::id() as i32);
    // On a busy machine there may be no answer yet.
    let soon = |ok: &dyn Fn() -> bool| (0..1000).any(|_| ok() || { std::thread::sleep(Duration::from_millis(5)); false });
    assert!(soon(&|| past_open(tid) == Some(true)));
    // A program with a copy of our open files, without O_CLOEXEC on this one.
    unsafe { libc::fcntl(fd, libc::F_SETFD, 0) };
    let mut child = {
        let _lease_guard = LEASE_FORK_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        std::process::Command::new("sleep").arg("5").spawn().unwrap()
    };
    assert_eq!(left(&[(tid, me, ino)]), [false]);
    unsafe { libc::close(f.into_raw_fd()) };
    assert!(open_files(child.id() as i32).is_some_and(|o| o.contains_key(&ino)), "the copy is still open");
    assert!(soon(&|| left(&[(tid, me, ino)]) == [true]));
    child.kill().ok(); child.wait().ok();
    go.send(()).ok(); t.join().unwrap();
    // The thread is gone, the process is not.
    let f = File::open(&p).unwrap();
    assert_eq!(open_files(me).and_then(|o| o.get(&ino).copied()), Some(false));
    let w = std::fs::OpenOptions::new().write(true).open(&p).unwrap();
    assert_eq!(open_files(me).and_then(|o| o.get(&ino).copied()), Some(true));
    drop(w);
    assert_eq!(left(&[(tid, me, ino)]), [false]);
    drop(f);
    assert!(soon(&|| left(&[(tid, me, ino)]) == [true]));
    fs::remove_file(&p).ok();
}

/// A clean stop. Whoever starts to read a file now waits. Those who read one before can still save
/// it, and all that is merged. Then we exit, and Linux lets in those who waited, to the merged text.
#[derive(Default)]
pub struct Stop { asked: std::sync::OnceLock<Instant>, quiet: AtomicBool, cut_short: AtomicBool }

/// We wait so long for programs that have a file open for writing. One of them may itself wait for
/// a file that we hold back.
const LAST_WRITES: Duration = Duration::from_secs(3);
/// After this we go, whatever is left. `docker stop` kills after 10 seconds.
const LAST_MERGES: Duration = Duration::from_secs(8);

impl Stop {
    fn asked(&self) -> Option<Duration> { self.asked.get().map(Instant::elapsed) }

    /// SIGTERM, SIGINT (Ctrl-C) and SIGHUP stop cleanly. The second one stops at once, unless it
    /// comes so soon that it must be the same one: under sudo, one Ctrl-C can arrive twice.
    /// Call it before any other thread starts: they take over that these are blocked.
    fn listen(self: &Arc<Self>) {
        let me = self.clone();
        let set = unsafe {
            let mut set: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut set);
            // `nohup`, and a shell that starts us in the background, have some of them ignored. Leave it so.
            for s in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
                let mut now: libc::sigaction = std::mem::zeroed();
                libc::sigaction(s, std::ptr::null(), &mut now);
                if now.sa_sigaction != libc::SIG_IGN { libc::sigaddset(&mut set, s); }
            }
            libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
            set
        };
        std::thread::Builder::new().name("stop".into()).spawn(move || loop {
            let second = libc::timespec { tv_sec: 1, tv_nsec: 0 };
            if unsafe { libc::sigtimedwait(&set, std::ptr::null_mut(), &second) } < 0 {
                // The merge thread ends us. If it can't, we go all the same: nobody may wait on us forever.
                if me.asked().is_some_and(|since| since > LAST_MERGES + Duration::from_secs(1)) {
                    eprintln!("swarmd: stopped, but merging hung, so not everything saved is merged");
                    std::process::exit(1)
                }
                continue
            }
            match me.asked() {
                None => { me.asked.set(Instant::now()).ok(); alive("STOPPING=1"); }
                Some(since) if since < Duration::from_millis(300) => {}
                Some(_) => { eprintln!("swarmd: stopped at once"); std::process::exit(1) }
            }
        }).unwrap();
    }
}

/// How far behind the merge thread is, for the warning and the profile. The gate counts the saves it
/// sends, and the merge thread those it is done with.
pub struct Load {
    t0: Instant,
    /// When it was last done with a save, in microseconds since `t0`.
    done: AtomicU64,
    /// Saves sent to it and merged by it, and how long one took lately, in microseconds.
    sent: AtomicU64,
    merged: AtomicU64,
    each: AtomicU64,
}

impl Load {
    pub fn new() -> Load {
        Load { t0: Instant::now(), done: Default::default(), sent: Default::default(), merged: Default::default(), each: Default::default() }
    }

    fn us(&self) -> u64 { self.t0.elapsed().as_micros() as u64 }

    /// It had nothing to do until now, which does not count for how long a save takes.
    pub fn idle(&self) { self.done.store(self.us(), Ordering::Relaxed); }

    /// It has merged a save. All it did since the one before counts, such as writing files.
    fn merged(&self) {
        let now = self.us();
        let (took, each) = (now.saturating_sub(self.done.swap(now, Ordering::Relaxed)), self.each.load(Ordering::Relaxed));
        self.each.store((each * 31 + took).div_ceil(32), Ordering::Relaxed);
        self.merged.fetch_add(1, Ordering::Relaxed);
    }

    /// So many saves wait to be merged.
    pub fn to_merge(&self) -> u64 { self.sent.load(Ordering::Relaxed).saturating_sub(self.merged.load(Ordering::Relaxed)) }

    /// For the profile's line.
    pub fn line(&self) -> String { format!("to_merge={} us_each={}", self.to_merge(), self.each.load(Ordering::Relaxed)) }
}

/// From here on we say that we are behind: agents may come back before their last edit is merged.
const BEHIND: Duration = Duration::from_secs(5);

/// What to say about being this far behind, at once and then every minute, and once when it is over.
fn behind(lag: Duration, to_merge: u64, complained: &mut Option<Instant>) -> Option<String> {
    if lag <= BEHIND {
        let over = to_merge == 0 && complained.take().is_some();
        return over.then(|| "caught up again, everything is merged".into());
    }
    if complained.is_some_and(|t| t.elapsed() < Duration::from_secs(60)) { return None }
    *complained = Some(Instant::now());
    Some(format!("WARNING: {} seconds behind, {to_merge} saves wait to be merged. More is saved here than this machine can merge. \
        If it stays that way, agents will miss their own edits and edits can get lost. Use fewer agents at a time.", lag.as_secs()))
}

#[test]
fn says_that_it_is_behind_and_when_that_is_over() {
    let (mut c, s) = (None, Duration::from_secs);
    assert_eq!(behind(s(1), 500, &mut c), None);
    assert!(behind(s(8), 5000, &mut c).unwrap().starts_with("WARNING: 8 seconds behind, 5000 saves"));
    assert_eq!(behind(s(9), 5000, &mut c), None, "not every second");
    c = Instant::now().checked_sub(s(61));
    assert!(behind(s(70), 9000, &mut c).is_some(), "but every minute");
    assert_eq!(behind(s(0), 10, &mut c), None, "not over yet");
    assert_eq!(behind(s(0), 0, &mut c).unwrap(), "caught up again, everything is merged");
    assert_eq!(behind(s(0), 0, &mut c), None);
}

/// The gate's way to the merge thread.
struct Out { tx: Sender<(Instant, Ev)>, load: Arc<Load> }

impl Out {
    fn send(&self, e: (Instant, Ev)) -> Result<(), std::sync::mpsc::SendError<(Instant, Ev)>> {
        if matches!(e.1, Ev::Closed { .. }) {
            self.load.sent.fetch_add(1, Ordering::Relaxed);
        }
        self.tx.send(e)
    }
}

/// Answers permission events. Must never wait on the merge thread.
#[allow(clippy::too_many_arguments)]
fn gate(main: Arc<AtomicI32>, shards: Arc<Vec<AtomicI32>>, watches: Arc<Mutex<HashMap<i32, PathBuf>>>, root: PathBuf, staging_fd: Arc<File>, held: Held, swapped: Arc<Swapped>, stop: Arc<Stop>, load: Arc<Load>, watches_ready: Arc<std::sync::OnceLock<std::time::SystemTime>>, tx: Sender<(Instant, Ev)>) {
    let out = Out { tx, load };
    // If this thread ever panics, raw fanotify fds would stay open and hang every open in the tree.
    struct ExitOnDrop;
    impl Drop for ExitOnDrop {
        fn drop(&mut self) {
            eprintln!("swarmd: gate thread stopped, exiting to unblock opens");
            std::process::exit(1);
        }
    }
    let _guard = ExitOnDrop;
    // Events carry thread ids: sub-agents of one process are only told apart that way.
    let me = std::process::id() as i32;
    let gate_tid = unsafe { libc::gettid() };
    let mut kin = Kin::new();
    let mounts = std::cell::RefCell::new(Mounts::new(root));
    let debug = std::env::var_os("SWARM_DEBUG").is_some();
    let watch = std::env::var_os("SWARM_WATCH").is_some();
    let mut lines: HashMap<i32, (Instant, Line)> = HashMap::new();
    let patience = env_ms("HOLD_MS", 500);
    let mut inside: HashMap<u64, Vec<Inside>> = HashMap::new();
    // (last progress on that file, thread, inode, file, process, when it asked, doubtful second report, open_seq)
    type Parked = (Instant, i32, u64, (RawFd, File), Line, Instant, bool, u64);
    let mut parked: Vec<Parked> = vec![];
    // Monotonic new-open sequence per thread: a thread cannot issue a second FAN_OPEN_PERM
    // before returning from the first, so last_ev[t] > open_seq proves it is past that open().
    // Never advance on closes (which arrive out of order across shards) or on again/doubtful opens.
    let mut ev_seq: u64 = 0;
    let mut last_ev: HashMap<i32, u64> = HashMap::new();
    let mut last_ev_cap: usize = 20_000;
    let limit = patience * 4;
    // Files that somebody closed whom we never let in: whom did we let in who is not in there any more?
    let (mut doubt, mut doubted, mut again) = (HashSet::<u64>::new(), Instant::now(), Duration::ZERO);
    // Saves we took before their close came: inode -> (when, main_pid, taken_stamp, inode_gen).
    let mut taken: HashMap<u64, (Instant, i32, Stamp, Option<u64>)> = HashMap::new();
    // Safety net for dropped FAN_CLOSE_WRITE events (repeat, had, somebody is writing, SHARED late).
    let mut owed_writes = OwedWrites::new((fd_budget() / 4).clamp(64, 512));
    #[cfg(feature = "chaos")]
    let mut chaos = ChaosDrop::from_env();
    #[cfg(feature = "chaos")]
    let stat_delay = env_ms("CHAOS_STAT_DELAY_MS", 0);
    let fail_mark = cfg!(feature = "chaos") && std::env::var_os("CHAOS_FAIL_MARK").is_some();
    let jam = if fail_mark { 12 } else { JAM };
    let mut owed_checked = Instant::now();
    // Files somebody wrote lately, and those Core put in place. Only there can the version a file
    // was opened on differ from what its writer read, so only there do quiet sharded opens look at
    // /proc/<tid>/syscall, to tell a read from a `>` and a `>>`. Other files cost nothing.
    struct Written {
        at: HashMap<u64, Instant>,
        swapped: Arc<Swapped>,
    }
    impl Written {
        fn record(&mut self, ino: u64) { self.at.insert(ino, Instant::now()); }
        fn lately(&mut self, ino: u64) -> bool {
            self.swapped.drain_into(&mut self.at);
            self.at.get(&ino).is_some_and(|when| when.elapsed() < KEEP)
        }
        fn sweep(&mut self) {
            self.swapped.drain_into(&mut self.at);
            self.at.retain(|_, when| when.elapsed() < KEEP);
        }
    }
    let mut written = Written { at: HashMap::new(), swapped };
    // Last stamp Core knows for each open inode, so we detect unseen writes before admitting beside a holder.
    let mut known: HashMap<u64, Stamp> = HashMap::new();
    // File generation number (FS_IOC_GETVERSION) for each inode tracked in `inside`/`kept`,
    // so recycled inode numbers evict stale holders immediately even within one 4 ms btime tick.
    let mut ino_gen: HashMap<u64, u64> = HashMap::new();
    // By file: who was let in long ago and has not closed yet.
    let (mut kept, mut turn, can_look) = (HashMap::<u64, Vec<Kept>>::new(), 0usize, may_look());
    let (mut looks, mut looked, mut held_up) = (Looks::new(), Instant::now(), Instant::now());
    // By file: who was in there together with a writer. We noted the version they were let in to,
    // but they may read what the writer leaves, so they are noted for that one too when it closes.
    let mut mixed: HashMap<u64, Vec<(i32, Line)>> = HashMap::new();
    let allow = |(fan, f): (RawFd, File)| {
        use std::os::fd::AsRawFd;
        let r = libc::fanotify_response { fd: f.as_raw_fd(), response: libc::FAN_ALLOW };
        while unsafe { libc::write(fan, (&raw const r).cast(), size_of_val(&r)) } < 0
            && std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {}
    };
    // Let in, but not told yet. Linux wakes everybody who waits on us for every
    // single answer. Answering one by one, a few thousand waiting programs cost more
    // than new ones arriving, and the queue never clears again. So answer in bursts.
    let doubled = std::cell::Cell::new(false);
    let overlap = std::cell::Cell::new(false);
    // (thread, inode, file, who), and whether another group told us of the same open already.
    type Ready = (i32, u64, (RawFd, File), Option<Line>, bool);
    let mut ready: Vec<Ready> = vec![];
    let admit = |inside: &mut HashMap<u64, Vec<Inside>>, kept: &HashMap<u64, Vec<Kept>>, known: &mut HashMap<u64, Stamp>, ino_gen: &mut HashMap<u64, u64>, ready: &mut Vec<Ready>, written: &mut Written, proc_opened: &mut HashMap<(i32, u64), Instant>, tid: i32, f: (RawFd, File), who: Line, asked: Instant, again: bool, doubtful: bool, open_epoch: u64, open_seq: u64, ev_stamp: Option<Stamp>| {
        let got = ev_stamp.or_else(|| f.1.metadata().ok().map(|m| stamp_of(&m)));
        let ino = got.map_or(0, |stamp| {
            let ino = stamp.0;
            let len = stamp.2;
            let v = inside.entry(ino).or_default();
            // While one group replaces another, or shards onto one, a second may tell us of this again.
            // Also check syscall flags on quiet sharded opens of a file written lately, so that an
            // O_WRONLY/O_TRUNC open never counts as a read, and `>>` is known for what it is.
            let mp = main_of(tid, &who);
            let lately = len > 0 && written.lately(ino);
            if again {
                if let Some(x) = v.iter_mut().rev().find(|x| x.0 == tid) {
                    x.3 = f.0;
                    x.8 += 1;
                }
            } else {
                if mp > 0 && overlap.get() { proc_opened.insert((mp, ino), Instant::now()); }
                let had_holders = !v.is_empty() || kept.contains_key(&ino);
                if v.is_empty() { known.entry(ino).or_insert(stamp); }
                if !had_holders { record_ino_gen(ino_gen, ino, inode_gen(&f.1), false); }
                let sc = need_open_syscall(doubled.get(), f.0 == main.load(Ordering::SeqCst), len, had_holders, lately)
                    .then(|| call(tid)).flatten();
                let mut fl = if doubtful { DOUBTFUL } else { 0 };
                if !doubtful { fl |= sc.as_deref().map_or(0, open_call); }
                v.push((tid, Instant::now(), stamp, f.0, asked, false, sc, who.clone(), 1, fl, open_epoch, open_seq));
            }
            ino
        });
        ready.push((tid, ino, f, Some(who), again));
    };
    let take_before_admit = |inside: &mut HashMap<u64, Vec<Inside>>, known: &mut HashMap<u64, Stamp>, taken: &mut HashMap<u64, (Instant, i32, Stamp, Option<u64>)>, owed_writes: &mut OwedWrites, written: &mut Written, mixed: &HashMap<u64, Vec<(i32, Line)>>, ino: u64, incoming_tid: i32, f: &File| {
        let Some(v) = inside.get_mut(&ino) else { return };
        if !v.iter().any(|h| h.0 != incoming_tid) { return }
        let Ok(now) = f.metadata().map(|m| stamp_of(&m)) else { return };
        if known.get(&ino) != Some(&now) && v.iter().any(|h| h.0 != incoming_tid && h.2 != now) {
            let path = mounts.borrow().name(f);
            match slurp_raw(f) {
                RawSlurp::Utf8(stamp, body) if !body.is_empty() => {
                    if let Ok(pin) = f.try_clone() {
                        // Attribute the snapshot only to a holder that actually has `ino` open for
                        // writing (never a reader such as `tail -f` with a newer read).
                        let mut fds: HashMap<i32, Option<HashMap<u64, bool>>> = HashMap::new();
                        let writers: Vec<usize> = v.iter().enumerate()
                            .filter(|(_, h)| h.0 != incoming_tid && h.2 != now)
                            .filter(|(_, h)| {
                                let pid = main_of(h.0, &h.7);
                                fds.entry(pid).or_insert_with(|| open_files(pid))
                                    .as_ref().and_then(|o| o.get(&ino).copied()) == Some(true)
                            })
                            .map(|(i, _)| i)
                            .collect();
                        let unique_tids: HashSet<i32> = writers.iter().map(|&i| v[i].0).collect();
                        let count = v.len();
                        if unique_tids.len() == 1 {
                            let idx = *writers.last().unwrap();
                            let x = &mut v[idx];
                            let (tid, opened, since, who, open) = (x.0, x.2, x.4, x.7.clone(), x.9);
                            let main_pid = main_of(tid, &who);
                            x.9 |= SNAPPED | SHARED;
                            if debug { eprintln!("taken-admit {tid} ino {ino} of {count} {stamp:?}"); }
                            let cur_gen = inode_gen(f);
                            out.send((Instant::now(), Ev::Closed { path, tid, who, opened: Some(opened), since, stamp, body, pin, mode: CloseMode::Snapshot, reclosed: false, open })).ok();
                            owed_writes.note_sent(ino, stamp, cur_gen);
                            for (_, w) in mixed.get(&ino).into_iter().flatten().filter(|y| y.0 != tid && stamp.2 > 0) {
                                out.send((Instant::now(), Ev::Opened { who: w.clone(), stamp, path: None, again: true })).ok();
                            }
                            known.insert(ino, stamp);
                            taken.insert(ino, (Instant::now(), main_pid, stamp, cur_gen));
                            written.record(ino);
                        } else {
                            let cur_gen = inode_gen(f);
                            let since = v.iter().filter(|h| h.0 != incoming_tid).map(|h| h.4).min().unwrap_or_else(Instant::now);
                            if debug { eprintln!("taken-admit ambiguous ({} writers) ino {ino} of {count} {stamp:?}", unique_tids.len()); }
                            out.send((Instant::now(), Ev::Closed { path, tid: 0, who: Arc::new([]), opened: None, since, stamp, body, pin, mode: CloseMode::SharedSnapshot, reclosed: true, open: 0 })).ok();
                            owed_writes.note_sent(ino, stamp, cur_gen);
                            for (_, w) in mixed.get(&ino).into_iter().flatten().filter(|y| !unique_tids.contains(&y.0) && stamp.2 > 0) {
                                out.send((Instant::now(), Ev::Opened { who: w.clone(), stamp, path: None, again: true })).ok();
                            }
                            known.insert(ino, stamp);
                        }
                    }
                }
                RawSlurp::Utf8(..) => {}
                RawSlurp::Binary(stamp, bytes) => {
                    if !bytes.is_empty() {
                        if debug { eprintln!("taken-admit binary ino {ino} len {}", bytes.len()); }
                        out.send((Instant::now(), Ev::RawBackup { path, stamp, data: Some(bytes), reason: "non-utf8 write before admit" })).ok();
                        known.insert(ino, stamp);
                    }
                }
                RawSlurp::TooBig(stamp) => {
                    if debug { eprintln!("taken-admit too-big ino {ino} len {}", stamp.2); }
                    out.send((Instant::now(), Ev::RawBackup { path, stamp, data: None, reason: "file too large to snapshot before admit" })).ok();
                    known.insert(ino, stamp);
                }
                RawSlurp::Changing => {
                    // File changed while reading: do not mark it taken or update `known`,
                    // and leave holder records intact.
                    if debug { eprintln!("taken-admit changing ino {ino}"); }
                }
                RawSlurp::Unreadable => {
                    if debug { eprintln!("taken-admit unreadable ino {ino}"); }
                    out.send((Instant::now(), Ev::RawBackup { path, stamp: now, data: None, reason: "unreadable before admit" })).ok();
                    known.insert(ino, now);
                }
            }
        }
        for h in v.iter_mut().filter(|h| h.0 != incoming_tid) {
            h.9 |= SHARED;
        }
    };
    let emit_owed = |owed_writes: &mut OwedWrites, known: &mut HashMap<u64, Stamp>, rescued: OwedRescued, why: &str| {
        let (e_ino, e_when, e_stamp, e_body, e_pin, e_reason, e_meta) = rescued;
        let e_path = mounts.borrow().name(&e_pin);
        let e_gen = inode_gen(&e_pin);
        let (by, who, opened, since, flags) = match e_meta {
            Some(m) => (m.by, m.who, m.opened, m.since, m.flags),
            None => (0i32, Arc::new([]) as Line, None, e_when, 0u8),
        };
        eprintln!("swarmd: rescued dropped close #{} ({e_reason}, {why}) ino {e_ino} len {} holder {by}", owed_writes.rescued, e_stamp.2);
        owed_writes.note_sent(e_ino, e_stamp, e_gen);
        known.insert(e_ino, e_stamp);
        out.send((Instant::now(), Ev::Closed { path: e_path, tid: by, who, opened, since, stamp: e_stamp, body: e_body, pin: e_pin, mode: CloseMode::Normal, reclosed: false, open: flags })).ok();
    };
    let rescue_owed = |owed_writes: &mut OwedWrites, inside: &mut HashMap<u64, Vec<Inside>>, kept: &mut HashMap<u64, Vec<Kept>>, known: &mut HashMap<u64, Stamp>, ino_gen: &mut HashMap<u64, u64>, doubt: &mut HashSet<u64>, mixed: &HashMap<u64, Vec<(i32, Line)>>, written: &mut Written, last_ev: &HashMap<i32, u64>, ino: u64, incoming_tid: Option<i32>| {
        if !owed_writes.entries.contains_key(&ino) { return }
        let other_writing = || {
            let mut opens: HashMap<i32, Option<HashMap<u64, bool>>> = HashMap::new();
            let has_writable = |opens: &mut HashMap<i32, Option<HashMap<u64, bool>>>, pid: i32| {
                opens.entry(pid).or_insert_with(|| open_files(pid))
                    .as_ref().is_none_or(|o| o.get(&ino) == Some(&true))
            };
            inside.get(&ino).is_some_and(|v| v.iter().any(|h| Some(h.0) != incoming_tid && (h.8 > 0 || has_writable(&mut opens, main_of(h.0, &h.7)))))
                || kept.get(&ino).is_some_and(|v| v.iter().any(|h| Some(h.0) != incoming_tid && has_writable(&mut opens, main_of(h.0, &h.4))))
        };
        let Some((when, stamp, body, pin, reason, meta)) = owed_writes.ready_to_rescue(ino, other_writing, incoming_tid.is_some()) else { return };
        // Prefer metadata captured when the close was deferred (if the file was not modified
        // since); otherwise attribute to the newest departed holder on record, or tid 0.
        let (mut by, mut who, mut opened, mut since, mut flags) = match meta {
            Some(m) => (m.by, m.who, m.opened, m.since, m.flags),
            None => (0i32, Arc::new([]) as Line, None, when, 0u8),
        };
        if by == 0 && who.is_empty() {
            if let Some(v) = inside.get_mut(&ino) {
                let probe: Vec<_> = v.iter().map(|x| (x.0, main_of(x.0, &x.7), ino, x.8 == 0 && last_ev.get(&x.0).is_some_and(|&s| s > x.11))).collect();
                let gone = left_with(&probe).iter().enumerate().rposition(|(i, &l)| l && Some(v[i].0) != incoming_tid);
                if let Some(i) = gone {
                    let x = v.remove(i);
                    (by, who, opened, since, flags) = (x.0, x.7, Some(x.2), x.4, x.9);
                    if v.is_empty() {
                        inside.remove(&ino);
                        doubt.remove(&ino);
                    }
                }
            }
            if by == 0 {
                if let Some(v) = kept.get_mut(&ino) {
                    let probe: Vec<_> = v.iter().map(|x| (x.0, main_of(x.0, &x.4), ino, last_ev.get(&x.0).is_some_and(|&s| s > x.8))).collect();
                    let gone = left_with(&probe).iter().enumerate().rposition(|(_, &l)| l);
                    if let Some(i) = gone {
                        let x = v.remove(i);
                        (by, who, opened, since, flags) = (x.0, x.4, Some(x.1), x.2, x.6);
                        if v.is_empty() { kept.remove(&ino); }
                    }
                }
            }
        }
        if !inside.contains_key(&ino) && !kept.contains_key(&ino) {
            ino_gen.remove(&ino);
        }
        let path = mounts.borrow().name(&pin);
        let cur_gen = inode_gen(&pin);
        eprintln!("swarmd: rescued dropped close #{} ({reason}) ino {ino} len {} holder {by}", owed_writes.rescued, stamp.2);
        if by != 0 { written.record(ino); }
        owed_writes.note_sent(ino, stamp, cur_gen);
        known.insert(ino, stamp);
        out.send((Instant::now(), Ev::Closed { path, tid: by, who: who.clone(), opened, since, stamp, body, pin, mode: CloseMode::Normal, reclosed: false, open: flags })).ok();
        for (_, w) in mixed.get(&ino).into_iter().flatten().filter(|y| y.0 != by && stamp.2 > 0) {
            out.send((Instant::now(), Ev::Opened { who: w.clone(), stamp, path: None, again: true })).ok();
        }
    };
    let mark_answered = |inside: &mut HashMap<u64, Vec<Inside>>, tid: i32, ino: u64| {
        if let Some(x) = inside.get_mut(&ino).and_then(|v| v.iter_mut().rev().find(|x| x.0 == tid && x.8 > 0)) {
            x.8 -= 1;
            if x.8 == 0 {
                x.1 = Instant::now();
            }
        }
    };
    // Groups being replaced: (fan, owed answers, switch epoch when retired, unmigrated (tid, ino)
    // holders that keep this group open until they leave inside/kept).
    type Retiring = (RawFd, Vec<(i32, u64, (RawFd, File), bool)>, u64, Vec<(i32, u64)>);
    let mut retiring: Vec<Retiring> = vec![];
    let mut switch_epoch: u64 = 0;
    let answer = |inside: &mut HashMap<u64, Vec<Inside>>, kept: &HashMap<u64, Vec<Kept>>, known: &mut HashMap<u64, Stamp>, ready: &mut Vec<Ready>, retiring: &mut Vec<Retiring>, written: &mut Written| {
        // A read starts new work, so it waits until we are gone. Whoever read before that and saves now
        // still gets merged. What an open is for we only learn once its thread sleeps.
        let mut later: Vec<Ready> = vec![];
        if stop.asked().is_some() {
            (later, *ready) = std::mem::take(ready).into_iter().partition(|(tid, _, _, who, _)| who.is_some() && call(*tid).is_none_or(|c| starts_work(&c)));
        }
        // A thread that has only just asked is still "running", and Linux won't tell yet what its
        // open is for. It goes to sleep soon, as it needs our answer to go on, so look again then.
        let mut early: Vec<Ready> = vec![];
        if retiring.is_empty() && !doubled.get() {
            let few = ready.len() < 8;
            (early, *ready) = std::mem::take(ready).into_iter().partition(|(tid, ino, f, who, again)| {
                if who.is_none() || *again { return false }
                let Ok(len) = f.1.metadata().map(|m| m.len()) else { return false };
                let Some(v) = inside.get_mut(ino) else { return false };
                let contended = v.len() > 1 || kept.contains_key(ino);
                let Some(x) = v.iter_mut().rev().find(|x| x.0 == *tid && x.6.is_none()) else { return false };
                if !need_open_syscall(false, f.0 == main.load(Ordering::SeqCst), len, contended, len > 0 && written.lately(*ino)) { return false }
                x.6 = call(*tid);
                if x.6.is_none() && few { std::thread::yield_now(); x.6 = call(*tid) }
                x.6.is_none() && x.1.elapsed() < EARLY
            });
        }
        // Read the version at the moment they are let in, not when they asked.
        for (tid, ino, f, who, again) in ready.iter() {
            let Some(who) = who else { continue };
            let Ok(m) = f.1.metadata() else { continue };
            let stamp = stamp_of(&m);
            let (mut same_stamp, mut no_read) = (false, false);
            if let Some(v) = inside.get_mut(ino) {
                let sole = v.len() == 1;
                if let Some(x) = v.iter_mut().rev().find(|x| x.0 == *tid) {
                    same_stamp = *again && x.2 == stamp;
                    // If the thread was still "running" at the first report (or the file grew /
                    // became contended before allow(f)), look now right before allowing it.
                    let lately = m.len() > 0 && written.lately(m.ino());
                    if x.6.is_none() && need_open_syscall(
                        doubled.get(),
                        f.0 == main.load(Ordering::SeqCst),
                        m.len(),
                        !sole || kept.contains_key(ino),
                        lately,
                    ) {
                        x.6 = call(*tid);
                    }
                    if !*again && (x.9 & DOUBTFUL) == 0 {
                        x.9 |= x.6.as_deref().map_or(0, open_call);
                    }
                    no_read = (x.9 & (WRITE_ONLY | DOUBTFUL)) != 0;
                    (x.1, x.2) = (Instant::now(), stamp);
                    if sole && (x.9 & (SHARED | SNAPPED)) == 0 { known.insert(*ino, stamp); }
                }
            }
            mounts.borrow_mut().learn(&f.1, *tid, &watches);
            if (1..=MAX).contains(&m.len()) && !same_stamp {
                // A rename changes ctime, so only a file renamed (or written) just now needs asking for its name.
                let fresh = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).is_ok_and(|n| n.as_secs() as i64 - m.ctime() <= 2);
                let path = fresh.then(|| mounts.borrow().name(&f.1));
                out.send((Instant::now(), Ev::Opened { who: who.clone(), stamp, path, again: *again || no_read })).ok();
            }
        }
        for (tid, ino, f, who, ..) in ready.drain(..) {
            let fan = f.0;
            let tracked = who.is_some() && ino != 0;
            match retiring.iter_mut().find(|x| x.0 == fan) {
                // Closing the group will answer. Unless it stays open for somebody: that may be the very
                // one who waits here. And our own opens never wait, or everybody waits for us.
                Some(x) if tracked && x.3.is_empty() => x.1.push((tid, ino, f, tracked)),
                _ => {
                    allow(f);
                    if tracked { mark_answered(inside, tid, ino); }
                }
            }
        }
        ready.append(&mut early);
        ready.append(&mut later);
    };
    // Has this admitted thread not yet received our final answer for THIS open?
    // A thread with an owed answer, or waiting on a second group that has not yet been read for the
    // same open, has not started writing and must not count as at rest. A thread that already holds
    // this file open and waits for us on another open has `ino` in its open files, so it stays calm.
    let still_opening = |h: &Inside, ino: u64| -> bool {
        if h.8 > 0 { return h.1.elapsed() < STUCK }
        let Some(ref c) = h.6 else { return false };
        h.1.elapsed() < STUCK && call(h.0).as_ref() == Some(c) && waits_for_us(h.0)
            && !open_files(main_of(h.0, &h.7)).is_some_and(|o| o.contains_key(&ino))
    };
    // Linux wakes everybody who waits on a group for every answer in it.
    // Start with many persistent shard groups so files stay split by inode.
    let mut fans: Vec<RawFd> = std::iter::once(main.load(Ordering::SeqCst))
        .chain(shards.iter().map(|s| s.load(Ordering::SeqCst)))
        .collect();
    let (mut rotated, mut queued, mut busy) = (Instant::now(), Instant::now(), Instant::now());
    let mut bufs: Vec<Vec<u8>> = vec![];
    // Straggler permission events caught when draining a retiring group right before closing it.
    let mut carry: Vec<(RawFd, Vec<u8>, isize)> = vec![];
    // Closes heard while groups overlap: (thread, file) -> (was_write, stamp at close, inode_gen, when).
    let mut heard: HashMap<(i32, u64), (bool, Stamp, Option<u64>, Instant)> = HashMap::new();
    // Last admission per (process, file), so cross-thread opens in a worker pool (open on one
    // thread, close on another) invalidate an older `heard` entry for that process.
    let mut proc_opened: HashMap<(i32, u64), Instant> = HashMap::new();
    let (mut g2_fast, mut g2_proc, mut g2_logged): (u64, u64, (u64, u64)) = (0, 0, (0, 0));
    let (mut told, mut swept) = (Instant::now(), Instant::now());
    let (mut more, mut more_skips) = (false, 0u8);
    let inside_ttl = patience.max(LONGEST);
    let held_cap = fd_budget();
    // While we stop: who still writes, and since when nobody told us anything.
    let (mut writing, mut still) = (None::<Vec<(i32, u64)>>, Instant::now());
    loop {
        if told.elapsed() > Duration::from_millis(500) {
            alive("WATCHDOG=1");
            told = Instant::now();
        }
        if swept.elapsed() > Duration::from_secs(5) {
            inside.retain(|ino, v| { expire(v, &mut kept, *ino, inside_ttl); !v.is_empty() });
            // Memory is bounded by looking: some 256 of them each time, all in turn.
            if !kept.is_empty() {
                turn += 1;
                let k = kept.values().map(Vec::len).sum::<usize>() / 256 + 1;
                let some: Vec<_> = kept.iter().filter(|x| (*x.0 as usize).wrapping_add(turn) % k == 0)
                    .flat_map(|(ino, v)| v.iter().map(|x| (x.0, main_of(x.0, &x.4), *ino, last_ev.get(&x.0).is_some_and(|&s| s > x.8)))).collect();
                // Where we may not look at open files, a thread that is no more has left.
                let no_more = |tid: i32| !can_look && fs::metadata(format!("/proc/{tid}")).is_err_and(|e| gone(&e));
                let away: HashSet<(i32, u64)> = some.iter().zip(left_with(&some)).filter(|(x, l)| *l || no_more(x.0)).map(|(x, _)| (x.0, x.2)).collect();
                if debug && !away.is_empty() { eprintln!("left long after: {} of {}", away.len(), some.len()); }
                kept.retain(|ino, v| { v.retain_mut(|x| !away.contains(&(x.0, *ino)) || x.5.get_or_insert_with(Instant::now).elapsed() < KEEP); !v.is_empty() });
            }
            mixed.retain(|ino, _| inside.contains_key(ino) || kept.contains_key(ino));
            known.retain(|ino, _| inside.contains_key(ino) || kept.contains_key(ino));
            ino_gen.retain(|ino, _| inside.contains_key(ino) || kept.contains_key(ino));
            doubt.retain(|ino| inside.contains_key(ino));
            taken.retain(|_, x| x.0.elapsed() < KEEP);
            owed_writes.sweep();
            written.sweep();
            if retiring.is_empty() && rotated.elapsed() > Duration::from_secs(5) {
                heard.clear();
                proc_opened.clear();
                overlap.set(false);
            }
            if debug && (g2_fast, g2_proc) != g2_logged {
                g2_logged = (g2_fast, g2_proc);
                eprintln!("g2-close fast={g2_fast} proc={g2_proc}");
            }
            swept = Instant::now();
        }
        answer(&mut inside, &kept, &mut known, &mut ready, &mut retiring, &mut written);
        let wait = if !carry.is_empty() || more { 0 } else if stop.asked().is_some() { 5 } else if !ready.is_empty() { 1 } else if parked.is_empty() && retiring.is_empty() && owed_writes.entries.is_empty() { 500 } else { 5 };
        let from: Vec<RawFd> = fans.iter().copied().chain(retiring.iter().map(|x| x.0)).collect();
        let active = fans.len();
        let old = retiring.len();
        doubled.set(old > 0 || rotated.elapsed() < Duration::from_millis(200));
        overlap.set(old > 0 || !heard.is_empty());
        let mut p: Vec<_> = from.iter().map(|&fd| libc::pollfd { fd, events: libc::POLLIN, revents: 0 }).collect();
        // Something held us up, and with us everybody who waits here.
        if busy.elapsed() > Duration::from_millis(100) { out.send((Instant::now(), Ev::Jam)).ok(); }
        unsafe { libc::poll(p.as_mut_ptr(), p.len() as u64, wait) };
        busy = Instant::now();
        let idle = carry.is_empty() && p.iter().all(|x| x.revents == 0);
        if !idle || more { (still, writing) = (Instant::now(), None) }
        if let Some(since) = stop.asked().filter(|_| !stop.quiet.load(Ordering::SeqCst)) {
            // Those we let in last may not have the file open yet, so look a moment later.
            if since > Duration::from_millis(20) {
                let now = writing.take().unwrap_or_else(|| {
                    let all = inside.iter().flat_map(|(ino, v)| v.iter().map(|x| (main_of(x.0, &x.7), *ino)))
                        .chain(kept.iter().flat_map(|(ino, v)| v.iter().map(|x| (main_of(x.0, &x.4), *ino))));
                    all.collect::<HashSet<_>>().into_iter().collect()
                });
                let mut open = HashMap::new();
                let now: Vec<_> = now.into_iter().filter(|(pid, ino)| open.entry(*pid).or_insert_with(|| open_files(*pid)).as_ref()
                    .is_some_and(|o| o.get(ino).copied().unwrap_or(false))).collect();
                let done = now.is_empty() && idle && still.elapsed() > Duration::from_millis(100) && owed_writes.entries.is_empty() && retiring.is_empty();
                if done || since > LAST_WRITES {
                    if !done {
                        stop.cut_short.store(true, Ordering::SeqCst);
                        eprintln!("swarmd: not waiting any longer, {} programs still have a file open for writing", now.len());
                    }
                    stop.quiet.store(true, Ordering::SeqCst);
                }
                // Closing a group lets in those who waited on it, so ask everybody again after that.
                if retiring.is_empty() { writing = Some(now) }
            }
        }
        // Retiring groups polled this round are dry of permission events if their read was not
        // truncated and held no FAN_OPEN_PERM (skipped repeat closes must not keep them open).
        let (mut polled_old, mut old_busy) = (HashSet::<RawFd>::new(), HashSet::<RawFd>::new());
        let sz = size_of::<libc::fanotify_event_metadata>();
        let read = |fan: RawFd, mut buf: Vec<u8>| {
            let n = unsafe { libc::read(fan, buf.as_mut_ptr().cast(), buf.len()) };
            if debug && n < 0 { let e = std::io::Error::last_os_error(); if e.raw_os_error() != Some(libc::EAGAIN) { eprintln!("read-error fan {fan} {e}"); } }
            (buf, n)
        };
        more = false;
        if !idle || !retiring.is_empty() {
        // Read shards, then main, then retiring; handle retiring first, then main,
        // then shards so closes in older groups never land after opens in newer ones.
        bufs.resize_with(from.len(), || vec![0u8; 1 << 16]);
        let order: Vec<usize> = (active..from.len()).chain(0..active).collect();
        // (place, group, what it said)
        let mut got: Vec<(usize, RawFd, (Vec<u8>, isize))> = order.iter().rev().copied()
            .filter(|&g| g == 0 || g >= active || p[g].revents != 0)
            .map(|g| (g, from[g], read(from[g], std::mem::take(&mut bufs[g]))))
            .collect();
        got.reverse();
        if !carry.is_empty() {
            let mut pre: Vec<(usize, RawFd, (Vec<u8>, isize))> = carry.drain(..)
                .filter_map(|(fan, buf, n)| from.iter().rposition(|&f| f == fan).map(|g| (g, fan, (buf, n))))
                .collect();
            pre.append(&mut got);
            got = pre;
        }
        let crowd = got.iter().map(|x| x.2.1.max(0) as usize / sz).sum::<usize>() > CROWD;
        if crowd && queued.elapsed() > Duration::from_millis(100) {
            queued = Instant::now();
            out.send((queued, Ev::Jam)).ok();
        }
        // Too many wait on one of them. Replace them all: one that stays would tell of the same closes
        // as the new main group.
        let mut switched = usize::MAX; // from here on in `got`, the new main group speaks
        if stop.asked().is_none() && got.iter().any(|x| x.0 < active && x.2.1.max(0) as usize / sz > jam) {
            let new_main = group();
            if new_main >= 0 {
                // The shards before main: nobody may tell the new main group to leave a file to a
                // shard that is going away. Without a new one its files stay with main.
                switch_epoch += 1;
                for g in 1..active {
                    fans[g] = group();
                    shards[g - 1].store(fans[g], Ordering::SeqCst);
                }
                main.store(new_main, Ordering::SeqCst); // before the list is read: see adopt()
                fans[0] = new_main;
                let dirs: Vec<PathBuf> = watches.lock().unwrap().values().cloned().collect();
                dirs.iter().for_each(|d| watch_dir(new_main, d));
                watch_fd(new_main, staging_fd.as_raw_fd());
                // Put an inode mark on `new_main` for every open file in `inside`/`kept` that is no
                // longer under a watched folder (unlinked, moved out, or its folder replaced),
                // before flushing the old groups. If marking fails, keep the old group until the
                // holder leaves.
                let mut failed_pin: Vec<(i32, u64)> = vec![];
                if !inside.is_empty() || !kept.is_empty() {
                    let scan_t0 = Instant::now();
                    let (mut scan_pids, mut scan_fds, mut scan_marked) = (0usize, 0usize, 0usize);
                    let dir_set: HashSet<&Path> = dirs.iter().map(|d| d.as_path()).collect();
                    let is_unwatched = |m: &fs::Metadata, link: Option<PathBuf>| -> bool {
                        m.nlink() == 0 || link.is_none_or(|p| {
                            p.as_os_str().as_bytes().ends_with(b" (deleted)")
                                || p.parent().is_none_or(|d| !dir_set.contains(d))
                        })
                    };
                    let mut covered: HashSet<u64> = HashSet::new();
                    let mut failed_inos: HashSet<u64> = HashSet::new();
                    // First inspect fds we already hold for pending opens (before fd_install).
                    let held_open = ready.iter().map(|r| (r.1, &r.2.1))
                        .chain(parked.iter().map(|p| (p.2, &p.3.1)))
                        .chain(retiring.iter().flat_map(|r| r.1.iter().map(|o| (o.1, &o.2.1))));
                    for (ino, f) in held_open {
                        if ino == 0 || covered.contains(&ino) || !(inside.contains_key(&ino) || kept.contains_key(&ino)) { continue }
                        let Ok(m) = f.metadata() else { continue };
                        let link = fs::read_link(format!("/proc/self/fd/{}", f.as_raw_fd())).ok();
                        if is_unwatched(&m, link) {
                            if !fail_mark && unsafe { libc::fanotify_mark(new_main, libc::FAN_MARK_ADD, EVENTS, f.as_raw_fd(), std::ptr::null()) } == 0 {
                                covered.insert(ino);
                                scan_marked += 1;
                                if debug { eprintln!("switch-mark ino {ino} via held fd"); }
                            } else {
                                eprintln!("swarmd: switch-mark failed ino {ino}: {}", std::io::Error::last_os_error());
                                failed_inos.insert(ino);
                            }
                        } else {
                            covered.insert(ino);
                        }
                    }
                    // Scan each holder process's /proc/<pid>/fd at most once per switch.
                    let mut by_pid: HashMap<i32, HashSet<u64>> = HashMap::new();
                    for (&ino, v) in &inside {
                        if covered.contains(&ino) { continue }
                        for x in v { by_pid.entry(main_of(x.0, &x.7)).or_default().insert(ino); }
                    }
                    for (&ino, v) in &kept {
                        if covered.contains(&ino) { continue }
                        for x in v {
                            if x.5.is_none() { by_pid.entry(main_of(x.0, &x.4)).or_default().insert(ino); }
                        }
                    }
                    for (pid, want) in by_pid {
                        if want.iter().all(|ino| covered.contains(ino)) { continue }
                        scan_pids += 1;
                        let rd = match fs::read_dir(format!("/proc/{pid}/fd")) {
                            Ok(rd) => rd,
                            Err(e) => {
                                if !gone(&e) {
                                    eprintln!("swarmd: switch-mark scan /proc/{pid}/fd failed: {e}");
                                    for ino in want { if !covered.contains(&ino) { failed_inos.insert(ino); } }
                                }
                                continue;
                            }
                        };
                        for entry in rd.flatten() {
                            scan_fds += 1;
                            let ep = entry.path();
                            let Ok(m) = fs::metadata(&ep) else { continue };
                            if !m.is_file() { continue }
                            let ino = m.ino();
                            if !want.contains(&ino) || covered.contains(&ino) { continue }
                            let link = if m.nlink() == 0 { None } else { fs::read_link(&ep).ok() };
                            if is_unwatched(&m, link) {
                                let ok = cpath(&ep).is_some_and(|c| {
                                    !fail_mark && unsafe { libc::fanotify_mark(new_main, libc::FAN_MARK_ADD, EVENTS, libc::AT_FDCWD, c.as_ptr()) == 0 }
                                });
                                if ok {
                                    covered.insert(ino);
                                    scan_marked += 1;
                                    if debug { eprintln!("switch-mark ino {ino} via {}", ep.display()); }
                                } else {
                                    let e = std::io::Error::last_os_error();
                                    if !fail_mark && gone(&e) { continue } // closed just now
                                    eprintln!("swarmd: switch-mark failed ino {ino} via {}: {e}", ep.display());
                                    failed_inos.insert(ino);
                                }
                            } else {
                                covered.insert(ino);
                            }
                            if want.iter().all(|i| covered.contains(i)) { break }
                        }
                    }
                    if debug { eprintln!("switch-scan {:?} pids={scan_pids} fds={scan_fds} marked={scan_marked}", scan_t0.elapsed()); }
                    for ino in failed_inos {
                        if covered.contains(&ino) { continue }
                        for x in inside.get(&ino).into_iter().flatten() { failed_pin.push((x.0, ino)); }
                        for x in kept.get(&ino).into_iter().flatten() { if x.5.is_none() { failed_pin.push((x.0, ino)); } }
                    }
                }
                // What the old ones have to say up to now. After this their closes are only repeats
                // unless an older open still waits in `inside`/`kept`.
                let all = |g, fan| std::iter::repeat_with(move || (g, fan, read(fan, vec![0u8; 1 << 16]))).take_while(|x| x.2.1 > 0);
                for g in (0..active).filter(|&g| from[g] >= 0) {
                    flush_group(from[g]);
                    retiring.push((from[g], vec![], switch_epoch, failed_pin.clone()));
                    got.extend(all(g, from[g]));
                }
                // Before anybody is answered, so what both tell of is the same close.
                switched = got.len();
                got.extend(all(0, new_main));
                rotated = Instant::now();
                doubled.set(true);
                overlap.set(true);
                if debug { eprintln!("groups: main {new_main}, {} shards", fans[1..].iter().filter(|&&g| g >= 0).count()); }
            }
        }
        for (k, (g, fan, (buf, n))) in got.into_iter().enumerate() {
        if g >= active {
            polled_old.insert(fan);
            if n > 0 && (n as usize) + sz > buf.len() { old_busy.insert(fan); }
        } else if switched == usize::MAX && n > 0 && (n as usize) + sz > buf.len() {
            more = true;
        }
        let (mut o, parting) = (0usize, switched < usize::MAX && k < switched);
        while n > 0 && o + sz <= n as usize {
            let ev = unsafe { buf.as_ptr().add(o).cast::<libc::fanotify_event_metadata>().read_unaligned() };
            if (ev.event_len as usize) < sz { break; }
            o += ev.event_len as usize;
            if ev.fd < 0 {
                if debug { eprintln!("skip nofd mask {:x} pid {}", ev.mask, ev.pid); }
                continue;
            }
            let f = unsafe { File::from_raw_fd(ev.fd) };
            let perm = ev.mask & libc::FAN_OPEN_PERM != 0;
            if perm && g >= active { old_busy.insert(fan); }
            if ready.len() >= 512 { answer(&mut inside, &kept, &mut known, &mut ready, &mut retiring, &mut written) }
            let Ok(m) = f.metadata() else {
                if perm { ready.push((ev.pid, 0, (fan, f), None, false)) }
                continue;
            };
            // Ids get reused, so look again now and then (only while they wait on us).
            if lines.get(&ev.pid).is_none_or(|x| perm && x.0.elapsed() > Duration::from_secs(1)) {
                if lines.len() > 20_000 { lines.clear() }
                lines.insert(ev.pid, (Instant::now(), line_of(ev.pid, &mut kin)));
            }
            let who = lines[&ev.pid].1.clone();
            let closed = ev.mask & (libc::FAN_CLOSE_WRITE | libc::FAN_CLOSE_NOWRITE) != 0;
            let wrote = ev.mask & libc::FAN_CLOSE_WRITE != 0;
            // Reading /proc/<pid>/fdinfo (open_files) or /proc/<pid>/fd (switch-scan) on this
            // thread briefly pins another process's struct file via fget_task(). If that process
            // closes the fd just then, __fput() runs in gate_tid and fanotify reports the close
            // as our own tid. Gate never opens watched files directly (event fds have
            // FMODE_NONOTIFY; Core's startup adopt and staging writes run on the main thread), so
            // every FAN_CLOSE_WRITE from gate_tid belongs to somebody else even if no inside/kept
            // record exists. For CLOSE_NOWRITE, act only when a record exists to clear.
            let own_fput = ev.pid == gate_tid && (wrote
                || closed && (inside.contains_key(&m.ino()) || kept.contains_key(&m.ino())));
            if (who.first() == Some(&me) && !own_fput) || !m.is_file() {
                if perm && who.first() != Some(&me) {
                    ev_seq += 1;
                    last_ev.insert(ev.pid, ev_seq);
                }
                if perm { ready.push((ev.pid, 0, (fan, f), None, false)) }
                continue;
            }
            if last_ev.len() > last_ev_cap {
                let live: HashSet<i32> = inside.values().flatten().map(|x| x.0)
                    .chain(kept.values().flatten().map(|x| x.0)).collect();
                last_ev.retain(|t, _| live.contains(t));
                last_ev_cap = (last_ev.len() * 2).max(20_000);
            }
            let who = if own_fput { Arc::new([]) } else { who };
            if debug { eprintln!("gate {:x} group {g} fan {fan} tid {} ino {} len {} inside {} t {:?}", ev.mask, ev.pid, m.ino(), m.len(), inside.get(&m.ino()).map_or(0, |v| v.len()), busy); }
            // Were we told of this close already? By now somebody else may be writing.
            let (of, cur_stamp) = ((ev.pid, m.ino()), stamp_of(&m));
            let mp = if own_fput { 0 } else { main_of(ev.pid, &who) };
            #[cfg(feature = "chaos")]
            let mut chaos_pick: Option<usize> = None;
            if closed {
                let repeat = if g >= active {
                    // A close on a retiring group can still be the only report for an open from
                    // before that group was retired (for example an unlinked inode or an in-flight
                    // close across flush_group). Skip it only if no matching older open remains or
                    // we already handled it.
                    let ret_epoch = retiring.iter().find(|r| r.0 == fan).map_or(0, |r| r.2);
                    let open_here = inside.get(&of.1).is_some_and(|v| v.iter().any(|x| x.10 < ret_epoch && (x.0 == of.0 || wrote || own_fput)))
                        || kept.get(&of.1).is_some_and(|v| v.iter().any(|x| x.7 < ret_epoch && (x.0 == of.0 || wrote || own_fput)));
                    // Requiring cur_stamp == pstamp cannot turn a half-written save into a version:
                    // (1) on a retiring group, any post-switch open has x.10 >= ret_epoch so
                    // open_here is false; (2) on an active group, a repeat stands ahead of any
                    // post-switch open it could be confused with; and (3) if another thread of the
                    // same process already holds a writable fd and is mid-write, the has_writer
                    // ("somebody is writing") check below marks the close late and drops it.
                    let already = heard.get(&of).is_some_and(|&(pw, pstamp, pgen, _)| (pw || !wrote) && cur_stamp == pstamp && pgen == inode_gen(&f));
                    !open_here || already
                } else {
                    !parting && heard.get(&of).is_some_and(|&(pw, pstamp, pgen, when)| {
                        let opened_after = mp > 0 && proc_opened.get(&(mp, of.1)).is_some_and(|&t| t >= when);
                        (pw || !wrote) && cur_stamp == pstamp && pgen == inode_gen(&f) && !opened_after
                    }) && (k >= switched || {
                        heard.remove(&of);
                        // Late. Not if it has yet to close what it was let in to. With nobody in there, reading it does no harm.
                        inside.get(&of.1).is_some_and(|v| v.iter().all(|x| x.0 != of.0))
                            && kept.get(&of.1).is_none_or(|v| v.iter().all(|x| x.0 != of.0))
                    })
                };
                #[cfg(feature = "chaos")]
                if !repeat && wrote { chaos_pick = chaos.pick(); }
                if repeat {
                    if debug { eprintln!("told twice: close {} ino {} fan {fan}", of.0, of.1); }
                    if wrote {
                        #[cfg(feature = "chaos")]
                        { chaos.real_dropped += 1; }
                        if let Some(evicted) = owed_writes.defer(of.1, cur_stamp, f, "repeat", None) {
                            emit_owed(&mut owed_writes, &mut known, evicted, "cap");
                        }
                    }
                    continue;
                }
                #[cfg(feature = "chaos")]
                if chaos_pick == Some(0) {
                    chaos.dropped += 1;
                    chaos.by_reason[0] += 1;
                    if let Some(evicted) = owed_writes.defer(of.1, cur_stamp, f, ChaosDrop::REASONS[0], None) {
                        emit_owed(&mut owed_writes, &mut known, evicted, "cap");
                    }
                    continue;
                }
                if parting || g >= active || !retiring.is_empty() {
                    let now = Instant::now();
                    let cur_gen = inode_gen(&f);
                    heard.entry(of)
                        .and_modify(|e| {
                            if wrote || !e.0 {
                                e.0 |= wrote;
                                e.1 = cur_stamp;
                                e.2 = cur_gen;
                                e.3 = now;
                            }
                        })
                        .or_insert((wrote, cur_stamp, cur_gen, now));
                }
            } else if g < active && !parting { heard.remove(&of); }
            let (mut opened, mut since, mut flags) = (None, Instant::now(), 0u8);
            // Who closed it, unless that was a copy of somebody else's open file.
            let (mut by, mut who, mut late, mut late_why) = (ev.pid, who, false, "");
            if closed {
                let ino = m.ino();
                if owed_writes.entries.contains_key(&ino) && !wrote {
                    rescue_owed(&mut owed_writes, &mut inside, &mut kept, &mut known, &mut ino_gen, &mut doubt, &mixed, &mut written, &last_ev, ino, None);
                }
                let of = |t: i32| inside.get(&ino).is_some_and(|v| v.iter().any(|x| x.0 == t)) || kept.get(&ino).is_some_and(|v| v.iter().any(|x| x.0 == t));
                if own_fput && wrote && !inside.contains_key(&ino) && !kept.contains_key(&ino) {
                    by = 0;
                    who = Arc::new([]);
                    eprintln!("swarmd: close without holder (gate fput) ino {ino}");
                }
                if !of(ev.pid) && (inside.contains_key(&ino) || kept.contains_key(&ino)) {
                    let mut fast_close = false;
                    if ev.mask & libc::FAN_CLOSE_WRITE != 0 || own_fput {
                        let wrote_ev = ev.mask & libc::FAN_CLOSE_WRITE != 0;
                        let all: Vec<_> = kept.get(&ino).into_iter().flatten().map(|x| (x.0, main_of(x.0, &x.4), ino, &x.4, last_ev.get(&x.0).is_some_and(|&s| s > x.8), 0u32, x.1))
                            .chain(inside.get(&ino).into_iter().flatten().map(|x| (x.0, main_of(x.0, &x.7), ino, &x.7, x.8 == 0 && last_ev.get(&x.0).is_some_and(|&s| s > x.11), x.8, x.2)))
                            .collect();
                        let sole_answered = !all.is_empty() && sole_answered_wrote(wrote_ev, all.len(), all[0].5, cur_stamp, all[0].6);
                        let probe: Vec<_> = all.iter().map(|x| (x.0, x.1, x.2)).collect();
                        let probe_left: Vec<_> = all.iter().map(|x| (x.0, x.1, x.2, x.4 || sole_answered)).collect();
                        let past_for = |tid: i32| {
                            if sole_answered || all.iter().filter(|x| x.0 == tid).all(|x| x.4) {
                                Some(true)
                            } else {
                                past_open(tid)
                            }
                        };
                        let kin = |main: i32| who.contains(&main);
                        let any_kin = all.iter().any(|y| kin(y.1));
                        // The last one let in, if more than one left since.
                        // Only a program that one started can have a copy of its files; if that
                        // parent has exited, Linux reparents the child to PID 1 (`who.len() == 1`).
                        // A foreign /proc/*/fd looker (lsof, fuser, htop, another swarmd) or our
                        // own gate_tid has no kin in inside/kept.
                        let had = wrote_ev && taken.get(&ino).is_some_and(|x| who.first() != Some(&x.1)
                            && x.3 == inode_gen(&f)
                            && (cur_stamp == x.2 || has_writer(&f))
                            && (who.is_empty() || who.contains(&x.1) || !any_kin && cur_stamp == x.2
                                || who.len() == 1 && fs::metadata(format!("/proc/{}", x.1)).is_err_and(|e| gone(&e))));
                        // Prefer a holder in the closer's own lineage (via left() or heir()) so
                        // stale exited entries in inside/kept never hijack a live helper's close.
                        // When the closer has no kin in inside/kept (own_fput, reparented child,
                        // or a foreign /proc/*/fd looker), any holder that has left is eligible.
                        let orphan = |_main: i32| who.is_empty() || who.len() >= 8 || !any_kin;
                        let sole_inside = all.len() == 1 && !kept.contains_key(&ino)
                            && inside.get(&ino).is_some_and(|v| v.len() == 1);
                        let born_after = watches_ready.get()
                            .is_some_and(|&t| m.created().is_ok_and(|b| b > t));
                        let fast_pre = sole_inside && same_proc_sole_new_close(
                            wrote_ev,
                            sole_inside,
                            sole_answered,
                            all[0].6.2,
                            mp,
                            all[0].1,
                            had,
                            overlap.get(),
                            inside[&ino][0].10,
                            switch_epoch,
                            m.nlink(),
                            born_after,
                            WriterCheck::No,
                        );
                        fast_close = fast_pre && writer_check(&f) == WriterCheck::No;
                        if fast_close { g2_fast += 1; } else { g2_proc += 1; }
                        let gone = if fast_close && !cfg!(feature = "checked") {
                            Some(0)
                        } else {
                            let left_all = left_with(&probe_left);
                            let proc_gone = left_all.iter().enumerate().rposition(|(i, &l)| l && kin(all[i].1))
                                .or_else(|| (!had).then(|| heir(&probe, &who, past_for, |p| open_files(p).map(|o| o.contains_key(&ino)))).flatten())
                                .or_else(|| (!had).then(|| left_all.iter().enumerate().rposition(|(i, &l)| l && orphan(all[i].1))).flatten())
                                .or_else(|| (!had && !any_kin && !who.is_empty()).then(|| heir(&probe, &[], past_for, |p| open_files(p).map(|o| o.contains_key(&ino)))).flatten());
                            #[cfg(feature = "checked")]
                            if fast_close && proc_gone != Some(0) {
                                eprintln!(
                                    "0.0000 CHECK gate g2-close ino {ino} tid {} holder {} mp {mp}: took Some(0), the long way {proc_gone:?}",
                                    ev.pid, all[0].0
                                );
                            }
                            proc_gone
                        };
                        if let Some(i) = gone {
                            by = all[i].0;
                            who = all[i].3.clone();
                            if debug { eprintln!("on-behalf {} closed what {by} {}, ino {ino}, of {}", ev.pid, if wrote_ev { "wrote" } else { "read" }, all.len()); }
                        } else if had {
                            // We have that save. What is there now is somebody else's, perhaps half done.
                            late = true;
                            late_why = "had";
                            taken.remove(&ino);
                            if debug { eprintln!("had it already: {} ino {ino}", ev.pid); }
                        } else if wrote_ev && has_writer(&f) && all.iter().any(|x| (!(x.4 || sole_answered) && past_open(x.0) == Some(false)) || open_files(x.1).is_some_and(|o| o.get(&ino) == Some(&true))) {
                            // Somebody we let in is writing: this may be half of it, and its close
                            // will come. The closer itself can still count as a writer, so look who
                            // has a writable handle on the file too.
                            late = true;
                            late_why = "somebody is writing";
                            if debug { eprintln!("somebody is writing: {} ino {ino}", ev.pid); }
                        } else if wrote_ev && (own_fput || !any_kin) {
                            // Stolen fput when the writer has already moved into another open()
                            // (so past_open is false while !contains_key(&ino)) or another thread
                            // of the writer's process still holds a read-only fd on the same inode:
                            // pick the last holder whose process no longer has a writable handle.
                            let mut opens: HashMap<i32, Option<HashMap<u64, bool>>> = HashMap::new();
                            if let Some(i) = all.iter().enumerate().rposition(|(_, x)| {
                                opens.entry(x.1).or_insert_with(|| open_files(x.1)).as_ref().is_some_and(|o| {
                                    !o.contains_key(&ino)
                                        || o.get(&ino) == Some(&false)
                                            && (own_fput || all.iter().filter(|y| y.1 == x.1).count() >= 2)
                                })
                            }) {
                                by = all[i].0;
                                who = all[i].3.clone();
                                if debug { eprintln!("on-behalf-looker {} closed what {by} wrote, ino {ino}, of {}", ev.pid, all.len()); }
                            } else {
                                // Better nobody (tid 0, empty lineage) than our own gate_tid or a
                                // foreign looker (lsof/htop): infer falls back to content similarity.
                                by = 0;
                                who = Arc::new([]);
                                if own_fput {
                                    eprintln!("swarmd: close without holder (gate fput) ino {ino}");
                                } else if debug {
                                    eprintln!("close without holder (tid {}) ino {ino}", ev.pid);
                                }
                            }
                        } else if own_fput {
                            by = 0;
                        }
                    }
                    if !fast_close && inside.contains_key(&ino) {
                        doubt.insert(ino);
                        again = again.min(Duration::from_millis(5));
                    }
                }
                if let Some(v) = inside.get_mut(&ino) {
                    // A thread may still hold the file open from when it read it. The close is
                    // most likely of what it opened last, and it must not take back the read.
                    if let Some(i) = v.iter().rposition(|x| x.0 == by && x.8 == 0)
                        .or_else(|| v.iter().rposition(|x| x.0 == by)) {
                        let x = v.remove(i);
                        (opened, since, flags) = (Some(x.2), x.4, x.9);
                    }
                    expire(v, &mut kept, ino, inside_ttl);
                    if v.is_empty() {
                        inside.remove(&ino);
                        doubt.remove(&ino);
                    }
                }
                // Let in long ago: nobody waits for it any more, but this is still what it was let in to.
                if opened.is_none() && !kept.is_empty() {
                    if let Some(v) = kept.get_mut(&ino) {
                        if let Some(i) = v.iter().rposition(|x| x.0 == by) {
                            let x = v.remove(i);
                            (opened, since, flags) = (Some(x.1), x.2, x.6);
                            if debug { eprintln!("kept {by} ino {ino} for {:?}", x.3.elapsed()); }
                        }
                        if v.is_empty() { kept.remove(&ino); }
                    }
                }
                if (flags & SHARED) != 0 && ev.mask & libc::FAN_CLOSE_WRITE != 0 {
                    // Already recorded by `take_before_admit` or a peer's save, or caught mid-truncate.
                    if known.get(&ino) == Some(&stamp_of(&m))
                        || m.len() == 0 && inside.contains_key(&ino) && has_writer(&f) {
                        late = true;
                        late_why = "shared late";
                    }
                }
            }
            #[cfg(feature = "chaos")]
            let mut chaos_changing = false;
            #[cfg(feature = "chaos")]
            if ev.mask & libc::FAN_CLOSE_WRITE != 0 && !late {
                if let Some(r) = chaos_pick {
                    if r == 4 {
                        chaos_changing = true;
                        chaos.dropped += 1;
                        chaos.by_reason[4] += 1;
                    } else {
                        late = true;
                        late_why = ChaosDrop::REASONS[r];
                        chaos.dropped += 1;
                        chaos.by_reason[r] += 1;
                    }
                }
            } else if ev.mask & libc::FAN_CLOSE_WRITE != 0 && late {
                chaos.real_dropped += 1;
            }
            let mut f = Some(f);
            let take_pin = |f: &mut Option<File>, owed_writes: &mut OwedWrites, known: &mut HashMap<u64, Stamp>, what: &str, path: &Path, ino: u64| -> Option<File> {
                if !perm {
                    return f.take();
                }
                let rf = f.as_ref()?;
                match rf.try_clone() {
                    Ok(pin) => Some(pin),
                    Err(_) => {
                        if let Some(evicted) = owed_writes.evict_or_rescue_oldest() {
                            emit_owed(owed_writes, known, evicted, "fd pressure");
                        }
                        match rf.try_clone() {
                            Ok(pin) => Some(pin),
                            Err(e) => {
                                eprintln!("swarmd: LOST {what} (no fd: {e}) {} ino {ino}", path.display());
                                None
                            }
                        }
                    }
                }
            };
            let capture_meta = || (by != 0 || !who.is_empty()).then(|| OwedMeta { by, who: who.clone(), opened, since, flags });
            if ev.mask & libc::FAN_CLOSE_WRITE != 0 && late {
                let path = mounts.borrow().name(f.as_ref().unwrap());
                if let Some(pin) = take_pin(&mut f, &mut owed_writes, &mut known, "late close", &path, m.ino()) {
                    if let Some(evicted) = owed_writes.defer(m.ino(), cur_stamp, pin, late_why, capture_meta()) {
                        emit_owed(&mut owed_writes, &mut known, evicted, "cap");
                    }
                }
            }
            if ev.mask & libc::FAN_CLOSE_WRITE != 0 && !late {
                if by != 0 {
                    written.record(m.ino());
                }
                // Nobody should wait while we read something big.
                if m.len() > 1 << 18 { answer(&mut inside, &kept, &mut known, &mut ready, &mut retiring, &mut written) }
                let path = mounts.borrow().name(f.as_ref().unwrap());
                let sl = {
                    #[cfg(feature = "chaos")]
                    { if chaos_changing { RawSlurp::Changing } else { slurp_raw(f.as_ref().unwrap()) } }
                    #[cfg(not(feature = "chaos"))]
                    { slurp_raw(f.as_ref().unwrap()) }
                };
                if debug { eprintln!("gate-close {} ino {} pid {} {}", path.display(), m.ino(), ev.pid, matches!(sl, RawSlurp::Utf8(_, _))); }
                match sl {
                    RawSlurp::Utf8(stamp, body) => {
                        if let Some(pin) = take_pin(&mut f, &mut owed_writes, &mut known, "close", &path, m.ino()) {
                            if debug && body.is_empty() { eprintln!("empty {} ino {} inside {:?} parked {:?}", ev.pid, m.ino(), inside.get(&m.ino()).map(|v| v.iter().map(|x| (x.0, x.1.elapsed())).collect::<Vec<_>>()), parked.iter().filter(|x| x.2 == m.ino()).map(|x| x.1).collect::<Vec<_>>()); }
                            let mode = if (flags & SHARED) != 0 { CloseMode::Shared } else { CloseMode::Normal };
                            let reclosed = (flags & SNAPPED) != 0;
                            let cur_gen = inode_gen(&pin);
                            out.send((Instant::now(), Ev::Closed { path, tid: by, who: who.clone(), opened, since, stamp, body, pin, mode, reclosed, open: flags })).ok();
                            owed_writes.note_sent(m.ino(), stamp, cur_gen);
                            if known.insert(m.ino(), stamp) != Some(stamp) {
                                for (tid, w) in mixed.get(&m.ino()).into_iter().flatten().filter(|x| x.0 != by && stamp.2 > 0) {
                                    if debug { eprintln!("mixed {tid} {stamp:?}"); }
                                    out.send((Instant::now(), Ev::Opened { who: w.clone(), stamp, path: None, again: true })).ok();
                                }
                            }
                        }
                    }
                    RawSlurp::Changing => {
                        #[cfg(feature = "chaos")]
                        if !chaos_changing { chaos.real_dropped += 1; }
                        if debug { eprintln!("changing on close: {} ino {}", ev.pid, m.ino()); }
                        if let Some(pin) = take_pin(&mut f, &mut owed_writes, &mut known, "changing close", &path, m.ino()) {
                            if let Some(evicted) = owed_writes.defer(m.ino(), cur_stamp, pin, "changing", capture_meta()) {
                                emit_owed(&mut owed_writes, &mut known, evicted, "cap");
                            }
                        }
                    }
                    RawSlurp::Unreadable => {
                        #[cfg(feature = "chaos")]
                        { chaos.real_dropped += 1; }
                        eprintln!("swarmd: unreadable on close {} ino {}, deferring", path.display(), m.ino());
                        if let Some(pin) = take_pin(&mut f, &mut owed_writes, &mut known, "unreadable close", &path, m.ino()) {
                            if let Some(evicted) = owed_writes.defer(m.ino(), cur_stamp, pin, "unreadable", capture_meta()) {
                                emit_owed(&mut owed_writes, &mut known, evicted, "cap");
                            }
                        }
                    }
                    RawSlurp::Binary(_, _) | RawSlurp::TooBig(_) => {}
                }
            }
            if closed && !inside.contains_key(&m.ino()) && !kept.contains_key(&m.ino()) {
                mixed.remove(&m.ino());
                known.remove(&m.ino());
                ino_gen.remove(&m.ino());
            }
            if closed && inside.get(&m.ino()).is_none_or(|v| v.iter().all(|x| x.5 && x.8 == 0)) {
                // One at a time: the next in line may be a writer too.
                if let Some(i) = parked.iter().position(|x| x.2 == m.ino()) {
                    let (_, tid, ino, f, who, asked, doubtful, open_seq) = parked.remove(i);
                    rescue_owed(&mut owed_writes, &mut inside, &mut kept, &mut known, &mut ino_gen, &mut doubt, &mixed, &mut written, &last_ev, ino, Some(tid));
                    take_before_admit(&mut inside, &mut known, &mut taken, &mut owed_writes, &mut written, &mixed, ino, tid, &f.1);
                    // Whoever stays in there at rest may still read what this one writes.
                    if inside.contains_key(&ino) || kept.contains_key(&ino) { mix(&mut mixed, &inside, &kept, ino, tid, &who) }
                    let ep = retiring.iter().find(|r| r.0 == f.0).map_or(switch_epoch, |r| r.2.saturating_sub(1));
                    admit(&mut inside, &kept, &mut known, &mut ino_gen, &mut ready, &mut written, &mut proc_opened, tid, f, who, asked, false, doubtful, ep, open_seq, None);
                    // The line moved, so the rest wait for this one from now.
                    parked.iter_mut().filter(|x| x.2 == ino).for_each(|x| x.0 = Instant::now());
                }
            }
            if !perm { continue }
            let f = f.unwrap();
            if perm && (parting || g >= active) {
                // An open arriving on a replaced/retiring group was not yet in `inside` during the
                // switch scan: if unlinked or moved out of watched dirs, mark it on `fans[0]` now.
                let unwatched = m.nlink() == 0 || fs::read_link(format!("/proc/self/fd/{}", f.as_raw_fd())).map_or(true, |p| {
                    p.as_os_str().as_bytes().ends_with(b" (deleted)")
                        || p.parent().is_none_or(|d| !watches.lock().unwrap().values().any(|w| w == d))
                });
                if unwatched && unsafe { libc::fanotify_mark(fans[0], libc::FAN_MARK_ADD, EVENTS, f.as_raw_fd(), std::ptr::null()) } != 0 {
                    eprintln!("swarmd: switch-mark failed ino {} on parting open: {}", m.ino(), std::io::Error::last_os_error());
                }
            }
            if perm && fan == fans[0] && m.len() > 0 && !shards.is_empty() {
                // Report to the shard group first, so no open goes unseen.
                shard_mark(fan, &shards, ev.fd, std::ptr::null(), m.ino());
            }
            if perm {
                // ext4/xfs/btrfs reuse the inode number of a deleted file at once. A changed
                // FS_IOC_GETVERSION proves this is a brand-new inode even within one 4 ms coarse
                // btime tick; fall back to btime on filesystems without generation numbers.
                if inside.contains_key(&m.ino()) || kept.contains_key(&m.ino()) {
                    let cur_gen = inode_gen(&f);
                    let old_gen = ino_gen.get(&m.ino()).copied();
                    if let (Some(old), Some(cur)) = (old_gen, cur_gen) {
                        if old != cur {
                            inside.remove(&m.ino());
                            kept.remove(&m.ino());
                            known.remove(&m.ino());
                            mixed.remove(&m.ino());
                            taken.remove(&m.ino());
                            doubt.remove(&m.ino());
                            ino_gen.insert(m.ino(), cur);
                        }
                    } else if m.len() == 0 {
                        let age = m.created().ok().and_then(|t| t.elapsed().ok());
                        if let Some(v) = inside.get_mut(&m.ino()) {
                            v.retain(|x| x.8 > 0 || !born_after_stamp(&m, x.2) && age.is_none_or(|a| x.1.elapsed() <= a));
                            if v.is_empty() { inside.remove(&m.ino()); }
                        }
                        if let Some(v) = kept.get_mut(&m.ino()) {
                            v.retain(|x| !born_after_stamp(&m, x.1) && age.is_none_or(|a| x.3.elapsed() <= a));
                            if v.is_empty() { kept.remove(&m.ino()); }
                        }
                        if !inside.contains_key(&m.ino()) && !kept.contains_key(&m.ino()) {
                            known.remove(&m.ino());
                            mixed.remove(&m.ino());
                            taken.remove(&m.ino());
                            doubt.remove(&m.ino());
                            ino_gen.remove(&m.ino());
                        }
                    }
                }
                // Whoever has been in there for long keeps it open (a log): do not wait,
                // unless they have not been answered yet or are actively writing a new stamp.
                let now = stamp_of(&m);
                let others = inside.get_mut(&m.ino()).is_some_and(|v| v.iter_mut().any(|x| x.0 != ev.pid && (x.8 > 0 && x.1.elapsed() < STUCK || x.1.elapsed() < patience || {
                    let fresh_write = known.get(&m.ino()) != Some(&now) && x.2 != now;
                    if fresh_write && [Some(x.0), x.7.first().copied()].into_iter().flatten().any(|t| matches!(running(t).0, 'R' | 'D')) {
                        x.5 = false;
                    }
                    !x.5 && {
                        x.5 = x.2 == now && !still_opening(x, m.ino()) && [Some(x.0), x.7.first().copied()].into_iter().flatten().all(|t| !matches!(running(t).0, 'R' | 'D'));
                        !x.5
                    }
                })));
                // Empty with nobody in it: just created, not caught mid-truncate.
                if m.len() == 0 && !others {
                    let path = mounts.borrow().name(&f);
                    if let Ok(k) = f.try_clone() {
                        // The oldest go first when there are too many. Closing can wait for the disk: not under the lock.
                        let dropped = held.lock().unwrap().push(path, Instant::now(), k, m.ino(), held_cap);
                        drop(dropped);
                    }
                }
                let waited = parked.iter().any(|x| x.2 == m.ino());
                // Two groups report the same open while one replaces or shards onto another. On a
                // busy machine the second report can take seconds. It was let in: were it to wait
                // for others now, they would wait for it. But it may also be another open, of a
                // thread whose close we were not told of: that one waits like everybody.
                let mine = inside.get(&m.ino()).and_then(|v| v.iter().rev().find(|x| x.0 == ev.pid));
                let c2 = mine.filter(|x| x.3 != fan).and_then(|_| call(ev.pid));
                let (again, doubtful) = match mine {
                    Some(x) => classify_reopen(x.3 != fan, x.8, x.6.as_deref(), c2.as_deref(), others, waited),
                    None => (false, false),
                };
                let open_seq = if again || doubtful {
                    last_ev.get(&ev.pid).copied().unwrap_or(0)
                } else {
                    ev_seq += 1;
                    last_ev.insert(ev.pid, ev_seq);
                    ev_seq
                };
                // Someone else is part-way through writing this very file. Whoever is in there
                // already does not queue behind those who wait for it to come out.
                #[cfg(feature = "chaos")]
                if !stat_delay.is_zero() && !again && others && m.len() > 0 {
                    std::thread::sleep(stat_delay);
                }
                let mut hw: Option<bool> = None;
                let has_wr = |hw: &mut Option<bool>, f: &File| *hw.get_or_insert_with(|| has_writer(f));
                if should_park_open(again, others, waited, mine.is_some(), watch, true) && has_wr(&mut hw, &f) {
                    parked.push((Instant::now(), ev.pid, m.ino(), (fan, f), who, Instant::now(), doubtful, open_seq));
                } else {
                    let other_inside = inside.get(&m.ino()).is_some_and(|v| v.iter().any(|x| x.0 != ev.pid));
                    let other_any = other_inside || kept.get(&m.ino()).is_some_and(|v| v.iter().any(|x| x.0 != ev.pid));
                    let had_owed = owed_writes.entries.contains_key(&m.ino());
                    if !again && had_owed {
                        rescue_owed(&mut owed_writes, &mut inside, &mut kept, &mut known, &mut ino_gen, &mut doubt, &mixed, &mut written, &last_ev, m.ino(), Some(ev.pid));
                    }
                    if other_any && has_wr(&mut hw, &f) {
                        if !again && other_inside {
                            take_before_admit(&mut inside, &mut known, &mut taken, &mut owed_writes, &mut written, &mixed, m.ino(), ev.pid, &f);
                        }
                        mix(&mut mixed, &inside, &kept, m.ino(), ev.pid, &who);
                    }
                    let ep = retiring.iter().find(|r| r.0 == fan).map_or(switch_epoch, |r| r.2.saturating_sub(1));
                    // answer() always re-stats fresh right before allow(f) and overwrites x.2 and
                    // known, so immediate unparked admission can reuse ev_stat's stamp here.
                    let admit_stamp = (!again && !had_owed && (!other_any || hw == Some(false))).then_some(cur_stamp);
                    admit(&mut inside, &kept, &mut known, &mut ino_gen, &mut ready, &mut written, &mut proc_opened, ev.pid, (fan, f), who, Instant::now(), again, doubtful, ep, open_seq, admit_stamp);
                }
            }
        }
        bufs[g] = buf;
        }
        } // end if !idle || !retiring.is_empty()
        // `doubt` is only read when `parked` is non-empty (below and in the patience check);
        // `inside.remove` and the 5 s sweep already keep it a subset of `inside`, so skip the
        // per-poll scan while nobody is parked.
        if !parked.is_empty() && !doubt.is_empty() {
            doubt.retain(|ino| inside.contains_key(ino));
        }
        if !doubt.is_empty() && !parked.is_empty() && doubted.elapsed() >= again {
            (doubted, again) = (Instant::now(), Duration::from_millis(50));
            let wanted: HashSet<u64> = parked.iter().map(|x| x.2).filter(|ino| doubt.contains(ino)).collect();
            let all: Vec<_> = wanted.iter().flat_map(|ino| inside[ino].iter().map(|x| (x.0, main_of(x.0, &x.7), *ino, x.8 == 0 && last_ev.get(&x.0).is_some_and(|&s| s > x.11)))).take(1024).collect();
            let away: HashSet<(i32, u64)> = all.iter().zip(left_with(&all)).filter(|x| x.1).map(|(x, _)| (x.0, x.2)).collect();
            for ino in wanted {
                let i = parked.iter().position(|x| x.2 == ino).unwrap();
                let (f, waits) = (&parked[i].3.1, parked[i].0.elapsed());
                let Ok(now) = f.metadata().map(|m| stamp_of(&m)) else { continue };
                let v = inside.get_mut(&ino).unwrap();
                if known.get(&ino) != Some(&now) && v.iter().any(|x| x.2 != now) {
                    // One of them wrote, and the next one may empty the file at once: take what is
                    // there first. Only if nobody can be in the middle of it. The program that has the
                    // copy could be (it was started to write there), so give it the usual time.
                    if waits < patience || !v.iter().all(|x| away.contains(&(x.0, ino))) { continue }
                    // Pick the last holder admitted before the file reached `now`; a reader
                    // admitted after the write already saw `now` and could not have written it.
                    let x = v.iter().rfind(|x| x.2 != now).unwrap().clone();
                    let (Some((stamp, body)), Ok(pin)) = (slurp(f), f.try_clone()) else { continue };
                    let who = x.7.clone();
                    if debug { eprintln!("taken {} ino {ino} of {} {stamp:?}", x.0, v.len()); }
                    let path = mounts.borrow().name(f);
                    let cur_gen = inode_gen(f);
                    out.send((Instant::now(), Ev::Closed { path, tid: x.0, who, opened: Some(x.2), since: x.4, stamp, body, pin, mode: CloseMode::Normal, reclosed: false, open: x.9 })).ok();
                    owed_writes.note_sent(ino, stamp, cur_gen);
                    known.insert(ino, stamp);
                    for (_, w) in mixed.get(&ino).into_iter().flatten().filter(|y| y.0 != x.0 && stamp.2 > 0) {
                        out.send((Instant::now(), Ev::Opened { who: w.clone(), stamp, path: None, again: true })).ok();
                    }
                    taken.insert(ino, (Instant::now(), main_of(x.0, &x.7), stamp, cur_gen));
                    v.clear();
                }
                let was = v.len();
                v.retain(|x| x.8 > 0 || !away.contains(&(x.0, ino)));
                if v.len() < was { again = Duration::from_millis(5) }
                if debug && v.len() < was { eprintln!("left ino {ino}: {} of {was}", was - v.len()); }
                if !v.is_empty() { continue }
                inside.remove(&ino);
                doubt.remove(&ino);
                if !kept.contains_key(&ino) {
                    mixed.remove(&ino);
                    known.remove(&ino);
                    ino_gen.remove(&ino);
                }
                let (_, tid, ino, f, who, asked, doubtful, open_seq) = parked.remove(i);
                rescue_owed(&mut owed_writes, &mut inside, &mut kept, &mut known, &mut ino_gen, &mut doubt, &mixed, &mut written, &last_ev, ino, Some(tid));
                if kept.contains_key(&ino) { mix(&mut mixed, &inside, &kept, ino, tid, &who); }
                let ep = retiring.iter().find(|r| r.0 == f.0).map_or(switch_epoch, |r| r.2.saturating_sub(1));
                admit(&mut inside, &kept, &mut known, &mut ino_gen, &mut ready, &mut written, &mut proc_opened, tid, f, who, asked, false, doubtful, ep, open_seq, None);
                parked.iter_mut().filter(|x| x.2 == ino).for_each(|x| x.0 = Instant::now());
            }
        }
        if !owed_writes.entries.is_empty() && owed_checked.elapsed() >= Duration::from_millis(10) {
            owed_checked = Instant::now();
            let inos: Vec<u64> = owed_writes.entries.keys().copied().collect();
            for ino in inos {
                rescue_owed(&mut owed_writes, &mut inside, &mut kept, &mut known, &mut ino_gen, &mut doubt, &mixed, &mut written, &last_ev, ino, None);
                let inside_clear = inside.get(&ino).is_none_or(|v| v.iter().all(|x| x.5 && x.8 == 0));
                if should_wake_after_owed_sweep(owed_writes.entries.contains_key(&ino), inside_clear) {
                    if let Some(i) = parked.iter().position(|x| x.2 == ino) {
                        let (_, tid, ino, f, who, asked, doubtful, open_seq) = parked.remove(i);
                        take_before_admit(&mut inside, &mut known, &mut taken, &mut owed_writes, &mut written, &mixed, ino, tid, &f.1);
                        if inside.contains_key(&ino) || kept.contains_key(&ino) { mix(&mut mixed, &inside, &kept, ino, tid, &who) }
                        let ep = retiring.iter().find(|r| r.0 == f.0).map_or(switch_epoch, |r| r.2.saturating_sub(1));
                        admit(&mut inside, &kept, &mut known, &mut ino_gen, &mut ready, &mut written, &mut proc_opened, tid, f, who, asked, false, doubtful, ep, open_seq, None);
                        parked.iter_mut().filter(|x| x.2 == ino).for_each(|x| x.0 = Instant::now());
                    }
                }
            }
        }
        #[cfg(feature = "chaos")]
        {
            let snap = (chaos.dropped + chaos.real_dropped, owed_writes.rescued, owed_writes.covered);
            if snap != chaos.last_snapshot && (owed_writes.entries.is_empty() && idle || chaos.last_log.elapsed() >= Duration::from_millis(500)) {
                chaos.last_snapshot = snap;
                chaos.last_log = Instant::now();
                eprintln!(
                    "swarmd: chaos stats dropped={} (real={}) rescued={} covered={} replaced={} failed={} pending={} reasons=[repeat={} had={} writing={} shared={} changing={}]",
                    chaos.dropped, chaos.real_dropped, owed_writes.rescued, owed_writes.covered,
                    owed_writes.replaced, owed_writes.failed, owed_writes.entries.len(),
                    chaos.by_reason[0], chaos.by_reason[1], chaos.by_reason[2], chaos.by_reason[3], chaos.by_reason[4],
                );
            }
        }
        // Out of patience with whoever is in there. Runs only after all waiting events have been
        // read so a queued close is never overtaken, and takes any unseen write before admitting.
        if parked.is_empty() { looks.clear() }
        if more && more_skips < 4 {
            more_skips += 1;
        } else if !parked.is_empty() && looked.elapsed() > Duration::from_millis(50) {
            more_skips = 0;
            looked = Instant::now();
            if !ready.is_empty() { answer(&mut inside, &kept, &mut known, &mut ready, &mut retiring, &mut written); }
            // By file, so that one look answers for everybody who waits for it.
            // At most one waiter per file is ever admitted per round, whatever the clock says.
            let (mut calm, mut admitted, mut left, mut i) = (HashMap::new(), HashSet::new(), 256, 0);
            while i < parked.len() {
                let x = &parked[i];
                if admitted.contains(&x.2) { i += 1; continue }
                let due = x.0.elapsed() > limit || idle && x.0.elapsed() > patience;
                if !due { i += 1; continue }
                if doubt.insert(x.2) { again = Duration::ZERO; i += 1; continue }
                // Never let anybody past a holder whose answer is still ours to send: answer it first.
                let owed_holder = inside.get(&x.2).is_some_and(|v| v.iter().any(|h| h.0 != x.1 && h.8 > 0 && h.1.elapsed() < STUCK));
                if owed_holder {
                    let ino = x.2;
                    let tids: HashSet<i32> = inside.get(&ino).into_iter().flatten()
                        .filter(|h| h.8 > 0).map(|h| h.0).collect();
                    for (_, owed, _, _) in &mut retiring {
                        let mut keep = Vec::new();
                        for (tid, oino, f, tracked) in owed.drain(..) {
                            if oino == ino || tids.contains(&tid) {
                                allow(f);
                                if tracked { mark_answered(&mut inside, tid, oino); }
                            } else {
                                keep.push((tid, oino, f, tracked));
                            }
                        }
                        *owed = keep;
                    }
                    i += 1;
                    continue;
                }
                if x.0.elapsed() < LONGEST && !*calm.entry(x.2).or_insert_with(|| {
                    inside.get(&x.2).into_iter().flatten().all(|h| h.0 == x.1 || {
                        left -= 1;
                        left > 0 && !still_opening(h, x.2) && h.1.elapsed() >= patience && at_rest(h.0, &h.7, &mut looks)
                    })
                }) {
                    // The disk or the processor holds them all up, so tools are slower than usual too.
                    if held_up.elapsed() > Duration::from_millis(100) {
                        held_up = Instant::now();
                        out.send((held_up, Ev::Jam)).ok();
                    }
                    i += 1;
                    continue;
                }
                let (wait_since, tid, ino, f, who, asked, doubtful, open_seq) = parked.remove(i);
                admitted.insert(ino);
                calm.insert(ino, false);
                // Nobody waits for these again: they were found at rest, or somebody waited for as long
                // as anybody does. Except for one that waits for the disk: it is no log, it is
                // half-way through a save, and the next one waits for it and looks again.
                let forced = wait_since.elapsed() >= LONGEST;
                inside.get_mut(&ino).into_iter().flatten().for_each(|h| h.5 = h.5 || !(forced && on_disk(h.0)));
                rescue_owed(&mut owed_writes, &mut inside, &mut kept, &mut known, &mut ino_gen, &mut doubt, &mixed, &mut written, &last_ev, ino, Some(tid));
                take_before_admit(&mut inside, &mut known, &mut taken, &mut owed_writes, &mut written, &mixed, ino, tid, &f.1);
                mix(&mut mixed, &inside, &kept, ino, tid, &who);
                if debug { eprintln!("late {tid} ino {ino} inside {:?}", inside.get(&ino).map(|v| v.iter().map(|x| (x.0, x.1.elapsed(), looks.get(&x.0).map(|l| l.3))).collect::<Vec<_>>())); }
                let ep = retiring.iter().find(|r| r.0 == f.0).map_or(switch_epoch, |r| r.2.saturating_sub(1));
                admit(&mut inside, &kept, &mut known, &mut ino_gen, &mut ready, &mut written, &mut proc_opened, tid, f, who, asked, false, doubtful, ep, open_seq, None);
                parked.iter_mut().filter(|x| x.2 == ino).for_each(|x| x.0 = Instant::now());
            }
        }
        answer(&mut inside, &kept, &mut known, &mut ready, &mut retiring, &mut written);
        if !retiring.is_empty() {
            let parked_fans: std::collections::HashSet<RawFd> = parked.iter().map(|x| x.3.0).collect();
            let parked_inos: std::collections::HashSet<u64> = parked.iter().map(|x| x.2).collect();
            let holder_tids: std::collections::HashSet<i32> = parked_inos.iter()
                .filter_map(|ino| inside.get(ino)).flatten().map(|x| x.0).collect();
            retiring.retain_mut(|(fan, owed, ret_epoch, pinned)| {
                pinned.retain(|&(tid, ino)| {
                    inside.get(&ino).is_some_and(|v| v.iter().any(|x| x.0 == tid))
                        || kept.get(&ino).is_some_and(|v| v.iter().any(|x| x.0 == tid))
                });
                let is_parked = parked_fans.contains(fan);
                let mut can_close = !is_parked && pinned.is_empty() && polled_old.contains(fan) && !old_busy.contains(fan);
                if can_close {
                    // Drain right before closing so a straggler FAN_OPEN_PERM or a live close for
                    // an older open is carried over and handled instead of dropped on close(fan).
                    let mut reads = 0usize;
                    loop {
                        let (buf, n) = read(*fan, vec![0u8; 1 << 16]);
                        if n <= 0 { break; }
                        let (mut o, mut keep_buf) = (0usize, false);
                        while o + sz <= n as usize {
                            let ev = unsafe { buf.as_ptr().add(o).cast::<libc::fanotify_event_metadata>().read_unaligned() };
                            if (ev.event_len as usize) < sz { break; }
                            o += ev.event_len as usize;
                            if ev.mask & libc::FAN_OPEN_PERM != 0 { keep_buf = true; break; }
                            if ev.mask & (libc::FAN_CLOSE_WRITE | libc::FAN_CLOSE_NOWRITE) != 0 && ev.fd >= 0 {
                                let mut st: libc::stat = unsafe { std::mem::zeroed() };
                                if unsafe { libc::fstat(ev.fd, &raw mut st) } == 0 {
                                    let ino = st.st_ino;
                                    let wrote = ev.mask & libc::FAN_CLOSE_WRITE != 0;
                                    let open_here = inside.get(&ino).is_some_and(|v| v.iter().any(|x| x.10 < *ret_epoch && (x.0 == ev.pid || wrote || ev.pid == gate_tid)))
                                        || kept.get(&ino).is_some_and(|v| v.iter().any(|x| x.7 < *ret_epoch && (x.0 == ev.pid || wrote || ev.pid == gate_tid)));
                                    let cur_stamp = stamp_of_stat(&st);
                                    if open_here && !heard.get(&(ev.pid, ino)).is_some_and(|&(pw, pstamp, pgen, _)| (pw || !wrote) && cur_stamp == pstamp && pgen == inode_gen_fd(ev.fd)) {
                                        keep_buf = true;
                                        break;
                                    }
                                }
                            }
                        }
                        if keep_buf {
                            carry.push((*fan, buf, n));
                            can_close = false;
                            break;
                        }
                        o = 0;
                        while o + sz <= n as usize {
                            let ev = unsafe { buf.as_ptr().add(o).cast::<libc::fanotify_event_metadata>().read_unaligned() };
                            if (ev.event_len as usize) < sz { break; }
                            o += ev.event_len as usize;
                            if ev.fd >= 0 { unsafe { libc::close(ev.fd) }; }
                        }
                        reads += 1;
                        if reads >= 16 {
                            if (n as usize) + sz > buf.len() { can_close = false; }
                            break;
                        }
                    }
                }
                if !can_close {
                    // Answer openers that a parked waiter depends on right away, even if this
                    // retiring group cannot be closed yet.
                    let small = is_parked && owed.len() <= 32;
                    let mut keep = Vec::new();
                    for (tid, ino, f, tracked) in owed.drain(..) {
                        if small || !pinned.is_empty() || parked_inos.contains(&ino) || holder_tids.contains(&tid) {
                            allow(f);
                            if tracked { mark_answered(&mut inside, tid, ino); }
                        } else {
                            keep.push((tid, ino, f, tracked));
                        }
                    }
                    *owed = keep;
                    return true;
                }
                let (fan, owed) = (*fan, std::mem::take(owed));
                for &(tid, ino, _, tracked) in &owed {
                    if tracked { mark_answered(&mut inside, tid, ino); }
                }
                // Closing lets them go first and then tidies up, which can take a while.
                if std::thread::Builder::new().spawn(move || { unsafe { libc::close(fan) }; drop(owed) }).is_err() {
                    unsafe { libc::close(fan) };
                }
                false
            });
        }
    }
}

// Two renames can interleave. A move out of the tree has no other half.
#[derive(Default)]
struct Moves(VecDeque<(u32, PathBuf, bool, Instant)>);

impl Moves {
    fn take(&mut self, cookie: u32) -> Option<PathBuf> {
        let i = self.0.iter().rposition(|x| x.0 == cookie)?;
        Some(self.0.remove(i)?.1)
    }

    /// Report the ones whose other half never came, however busy the tree is. Somebody who
    /// loses the processor or waits for the disk can take seconds between the two halves.
    fn expire(&mut self, held: &Held, root: &Path, out: &Sender<(Instant, Ev)>) {
        let mut i = 0;
        while i < self.0.len() {
            let (_, p, dir, since) = &self.0[i];
            let wait = if *dir { 1 } else { 3 };
            // We hold temp files open, so the kernel can tell where they went.
            let over = since.elapsed() > Duration::from_secs(wait)
                && (since.elapsed() > Duration::from_secs(60) || !held.lock().unwrap().inside(p, root));
            if over || self.0.len() > 1 << 16 {
                let (_, p, dir, _) = self.0.remove(i).unwrap();
                out.send((Instant::now(), Ev::Moved { from: Some(p), to: None, dir })).ok();
            } else { i += 1 }
        }
    }
}

#[test]
fn a_slow_move_is_still_a_move() {
    let dir = Path::new("/dev/shm").join(format!("swarmd-slow-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let (tmp, held, (tx, rx)) = (dir.join("a.tmp"), Held::default(), channel());
    fs::write(&tmp, "x").unwrap();
    let f = File::open(&tmp).unwrap();
    drop(held.lock().unwrap().push(tmp.clone(), Instant::now(), f, 1, 9));
    fs::rename(&tmp, dir.join("a")).unwrap();
    let mut moves = Moves::default();
    // A hundred agents stuck half-way at once, and one file that really left.
    let long_ago = Instant::now() - Duration::from_secs(5);
    (0..100).for_each(|i| moves.0.push_back((i, format!("f{i}").into(), false, Instant::now())));
    moves.0.push_back((200, tmp.clone(), false, long_ago));
    moves.0.push_back((201, dir.join("left"), false, long_ago));
    moves.expire(&held, &dir, &tx);
    assert!(matches!(rx.try_recv().unwrap().1, Ev::Moved { from: Some(p), to: None, .. } if p == dir.join("left")));
    assert!(rx.try_recv().is_err());
    assert_eq!(moves.take(200), Some(tmp));
    fs::remove_dir_all(&dir).ok();
}

/// Who sleeps with the file open will not write soon. One look can't tell. And one that is gone can't write.
#[test]
fn at_rest_takes_a_second_look() {
    let mut child = {
        let _lease_guard = LEASE_FORK_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        std::process::Command::new("sleep").arg("60").spawn().unwrap()
    };
    let (mut looks, tid) = (Looks::new(), child.id() as i32);
    std::thread::sleep(Duration::from_millis(300));
    let seen: Vec<bool> = (0..2).map(|_| { std::thread::sleep(Duration::from_millis(20)); at_rest(tid, &[], &mut looks) }).collect();
    child.kill().unwrap();
    child.wait().unwrap();
    assert_eq!(seen, [false, true]);
    assert_eq!(running(tid).0, 'X');
}

#[test]
fn a_file_is_pinned_once() {
    let dir = Path::new("/dev/shm").join(format!("swarmd-pins-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let (tmp, mut pins) = (dir.join("a.tmp"), Pins::default());
    // A tool uses the same temp name again and again. We may be told of each open twice, with others in between.
    for _ in 0..3 {
        fs::write(&tmp, "x").unwrap();
        let ino = fs::metadata(&tmp).unwrap().ino();
        for _ in 0..2 { drop(pins.push(tmp.clone(), Instant::now(), File::open(&tmp).unwrap(), ino, 9)); }
        fs::rename(&tmp, dir.join("a")).unwrap();
        assert_eq!(pins.take(&tmp, true, &dir).map(|x| x.2), Some(ino));
    }
    assert!(pins.names.is_empty() && pins.counts.is_empty());
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn interleaved_moves() {
    let mut moves = Moves::default();
    moves.0.push_back((81, "left".into(), false, Instant::now()));
    moves.0.push_back((82, "right".into(), false, Instant::now()));
    assert_eq!(moves.take(81), Some("left".into()));
    assert_eq!(moves.take(83), None);
    assert_eq!(moves.take(82), Some("right".into()));
}

/// Names. fanotify cannot report renames alongside permission events.
fn names(ino: RawFd, watches: Arc<Mutex<HashMap<i32, PathBuf>>>, held: Held, root: PathBuf, out: Sender<(Instant, Ev)>) {
    let mut buf = vec![0u8; 1 << 16];
    let mut looked = Instant::now();
    let mut moves = Moves::default();
    loop {
        let mut p = libc::pollfd { fd: ino, events: libc::POLLIN, revents: 0 };
        let ready = unsafe { libc::poll(&mut p, 1, if moves.0.is_empty() { -1 } else { 100 }) };
        if ready < 0 { continue; }
        if ready == 0 {
            moves.expire(&held, &root, &out);
            looked = Instant::now();
            continue;
        }
        let n = unsafe { libc::read(ino, buf.as_mut_ptr().cast(), buf.len()) };
        if n < 0 {
            let err = std::io::Error::last_os_error().raw_os_error();
            if err != Some(libc::EINTR) && err != Some(libc::EAGAIN) { break; }
            continue;
        }
        let mut o = 0usize;
        let isz = size_of::<libc::inotify_event>();
        while n > 0 && o + isz <= n as usize {
            let ev = unsafe { buf.as_ptr().add(o).cast::<libc::inotify_event>().read_unaligned() };
            let s = o + isz;
            let end = s.saturating_add(ev.len as usize);
            if end > n as usize { break; }
            let raw = &buf[s..end];
            let raw = &raw[..raw.iter().position(|&b| b == 0).unwrap_or(raw.len())];
            let name = std::ffi::OsStr::from_bytes(raw);
            o = end;
            if ev.mask & libc::IN_Q_OVERFLOW != 0 {
                out.send((Instant::now(), Ev::Rescan)).ok();
                continue;
            }
            if ev.mask & libc::IN_IGNORED != 0 {
                watches.lock().unwrap().remove(&ev.wd);
                continue;
            }
            let Some(d) = watches.lock().unwrap().get(&ev.wd).cloned() else { continue };
            let (path, dir) = (d.join(&name), ev.mask & libc::IN_ISDIR != 0);
            if ev.mask & libc::IN_MOVED_FROM != 0 {
                moves.0.push_back((ev.cookie, path, dir, Instant::now()));
            } else if ev.mask & libc::IN_MOVED_TO != 0 {
                let f = moves.take(ev.cookie);
                out.send((Instant::now(), Ev::Moved { from: f, to: Some(path), dir })).ok();
            } else if ev.mask & libc::IN_CREATE != 0 && dir {
                out.send((Instant::now(), Ev::NewDir(path))).ok();
            } else if ev.mask & libc::IN_DELETE != 0 && !dir {
                out.send((Instant::now(), Ev::Gone(path))).ok();
            }
        }
        // Even a tree that is never quiet has to hear of files that left.
        if looked.elapsed() > Duration::from_secs(2) {
            moves.expire(&held, &root, &out);
            looked = Instant::now();
        }
    }
}

/// Complete a mid-open snapshot by treating everything in `base` missing after the last line of
/// `snap` that matches `base` as not written yet, never as deleted. Returns `None` if `snap`
/// stopped on an edited/inserted line with a missing tail after it (ambiguous).
fn complete_snapshot(base: &str, snap: &str) -> Option<String> {
    if base.is_empty() || snap.is_empty() || base == snap {
        return Some(snap.to_string());
    }
    let b: Vec<&str> = base.split_inclusive('\n').collect();
    let n: Vec<&str> = snap.split_inclusive('\n').collect();
    let mut o = diffy::DiffOptions::new();
    o.set_context_len(0);
    let patch = o.create_patch(base, snap);
    // Reconstruct matched (bi, ni) pairs from 0-context hunks, then slide each match
    // to the earliest matching line in `b` after the previous match so repeated lines
    // (like `}\n`) cannot steal the end of the file.
    let mut pairs: Vec<(usize, usize)> = Vec::with_capacity(n.len());
    let (mut bi, mut ni) = (0usize, 0usize);
    for h in patch.hunks() {
        let (mut del, mut ins) = (0usize, 0usize);
        for l in h.lines() {
            match l {
                diffy::Line::Delete(_) => del += 1,
                diffy::Line::Insert(_) => ins += 1,
                _ => {}
            }
        }
        let h_old = if del == 0 { h.old_range().start() } else { h.old_range().start() - 1 };
        let h_new = if ins == 0 { h.new_range().start() } else { h.new_range().start() - 1 };
        let eq = h_old.saturating_sub(bi).min(h_new.saturating_sub(ni));
        for k in 0..eq {
            pairs.push((bi + k, ni + k));
        }
        bi = h_old + del;
        ni = h_new + ins;
    }
    let eq = b.len().saturating_sub(bi).min(n.len().saturating_sub(ni));
    for k in 0..eq {
        pairs.push((bi + k, ni + k));
    }
    let mut prev_b = 0usize;
    for p in &mut pairs {
        if let Some(off) = b[prev_b..p.0].iter().position(|&l| l == n[p.1]) {
            p.0 = prev_b + off;
        }
        prev_b = p.0 + 1;
    }
    let &(last_b, last_n) = pairs.last()?;
    let tail_b = &b[last_b + 1..];
    let tail_n = n.len() - (last_n + 1);
    if tail_b.is_empty() {
        return Some(snap.to_string());
    }
    if tail_n == 0 {
        let mut out = String::with_capacity(snap.len() + tail_b.iter().map(|s| s.len()).sum::<usize>());
        out.push_str(snap);
        for t in tail_b { out.push_str(t); }
        return Some(out);
    }
    // While the file is still open we cannot tell whether trailing new lines replaced `tail_b`
    // or stopped before `tail_b` was written: keep the snapshot aside, live file whole.
    None
}

fn removes_from(head: &str, out: &str) -> bool {
    if head == out { return false }
    let mut o = diffy::DiffOptions::new();
    o.set_context_len(0);
    o.create_patch(head, out).hunks().iter()
        .flat_map(|h| h.lines())
        .any(|l| matches!(l, diffy::Line::Delete(_)))
}

#[test]
fn complete_snapshot_preserves_unwritten_tail() {
    let base: String = (0..20).map(|i| format!("line {i}\n")).collect();
    // 1. Half-written with an edit in the first half -> preserves lines 10..20.
    let half = (0..10).map(|i| format!("line {i}\n")).collect::<String>().replace("line 5\n", "line 5\nEDIT1\n");
    let got = complete_snapshot(&base, &half).unwrap();
    assert_eq!(got, base.replace("line 5\n", "line 5\nEDIT1\n"));
    // 2. Replacing the very last line while still open is indistinguishable from stopping before it -> None.
    let last_mod = base.replace("line 19\n", "line 19 MOD\n");
    assert_eq!(complete_snapshot(&base, &last_mod), None);
    // 3. Stopped on a new line with a missing tail -> ambiguous (None).
    let ambig = format!("{half}NEW_AT_CUT\n");
    assert_eq!(complete_snapshot(&base, &ambig), None);
    // 4. Repeated closing brace does not steal EOF.
    let code = "fn a() {\n}\nfn b() {\n}\n";
    let half_code = "fn a_edit() {\n}\n";
    assert_eq!(complete_snapshot(code, half_code).unwrap(), "fn a_edit() {\n}\nfn b() {\n}\n");
    // 5. Inserting 5 lines before the last 3 lines and stopping (tail_b=3 <= tail_n=5) is ambiguous (None).
    let five_before_end = format!(
        "{}NEW0\nNEW1\nNEW2\nNEW3\nNEW4\n",
        (0..17).map(|i| format!("line {i}\n")).collect::<String>()
    );
    assert_eq!(complete_snapshot(&base, &five_before_end), None);
}

/// `a.js` to `a.js~`, `a.js.bak` or `.a.js.~1~`: an editor setting the old file aside to
/// write a new one in its place.
fn set_aside(from: &Path, to: &Path) -> bool {
    let (Some(a), Some(b)) = (from.file_name(), to.file_name()) else { return false };
    let (a, b) = (a.as_encoded_bytes(), b.as_encoded_bytes());
    [b.strip_prefix(a), b.strip_prefix(b".").and_then(|b| b.strip_prefix(a))].into_iter().flatten().any(|rest| rest.starts_with(b".") || rest.starts_with(b"~"))
}

/// Did somebody keep the old file as `to`, to write a new one at `from`? By an editor's name for it
/// (`set_aside`), or by a word such as in `a.old.js`, `a-backup.js` and `old/a.js`.
fn kept_as(from: &Path, to: &Path) -> bool {
    const WORDS: [&str; 12] = ["old", "bak", "backup", "backups", "orig", "original", "prev", "previous", "save", "saved", "legacy", "archive"];
    let words = |p: &Path| -> Vec<String> {
        p.to_string_lossy().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase).collect()
    };
    let shared = from.components().zip(to.components()).take_while(|(a, b)| a == b).count();
    let own = |p: &Path| words(&p.components().skip(shared).collect::<PathBuf>());
    let was = own(from);
    set_aside(from, to) || own(to).iter().any(|w| WORDS.contains(&w.as_str()) && !was.contains(w))
}

#[test]
fn names_of_kept_files() {
    let kept = |a: &str, b: &str| kept_as(Path::new(a), Path::new(b));
    for b in ["/d/a.js.bak", "/d/a.js~", "/d/a.old.js", "/d/a-backup.js", "/d/old/a.js", "/d/bak/a.js", "/d/a.js.orig"] { assert!(kept("/d/a.js", b), "{b}") }
    for b in ["/d/b.js", "/d/a.ts", "/d/lib/a.js", "/d/golden.js", "/d/a2.js"] { assert!(!kept("/d/a.js", b), "{b}") }
    assert!(!kept("/d/old/a.js", "/d/old/b.js"));
}

/// See `Core::past_of`.
enum Past { Late(PathBuf), Copy(PathBuf, Instant) }

/// The names `path` may be a backup of: each `x` for which `set_aside(x, path)`.
fn backup_of(path: &Path) -> impl Iterator<Item = PathBuf> + '_ {
    let name = path.file_name().unwrap_or_default().as_bytes();
    [Some(name), name.strip_prefix(b".")].into_iter().flatten()
        .flat_map(|n| (1..n.len()).filter(|&i| matches!(n[i], b'.' | b'~')).map(|i| &n[..i]))
        .map(|n| path.with_file_name(std::ffi::OsStr::from_bytes(n)))
}

#[test]
fn backups_and_their_originals() {
    for b in ["/d/a.js~", "/d/a.js.bak", "/d/.a.js.swp", "/d/.a~", "/d/a", "/d/.a"] {
        for a in backup_of(Path::new(b)) { assert!(set_aside(&a, Path::new(b)), "{a:?} {b}") }
    }
    let has = |b: &str, a: &str| backup_of(Path::new(b)).any(|x| x == Path::new(a));
    assert!(has("/d/a.js~", "/d/a.js") && has("/d/a.js.bak", "/d/a.js") && has("/d/.a.js.swp", "/d/a.js") && !has("/d/a.js", "/d/b.js"));
}

/// Does `b` begin or end with all the lines of `a`? A lone bracket does not count.
fn within(a: &str, b: &str) -> bool {
    let start = b.strip_prefix(a).is_some_and(|rest| a.ends_with('\n') || rest.starts_with('\n'));
    let end = b.strip_suffix(a).is_some_and(|rest| rest.is_empty() || rest.ends_with('\n'));
    a.chars().filter(|c| c.is_alphanumeric()).count() > 2 && (start || end) || a == b
}

#[test]
fn insertions_that_repeat_each_other() {
    let both = |a: &str, b: &str| union(&format!("top\n<<<<<<< ours\n{a}||||||| original\n=======\n{b}>>>>>>> theirs\nend\n")).0;
    assert!(!within("aaa", "aaaa\n"));
    assert!(within("aaa", "aaa\nnext\n"));
    assert_eq!(both("- one\n", "- two\n"), "top\n- one\n- two\nend\n");
    assert_eq!(both("- one\n", "- one\n"), "top\n- one\nend\n");
    assert_eq!(both("- one\n", "- one\n- two\n"), "top\n- one\n- two\nend\n");
    assert_eq!(both("- one\n- two\n", "- two\n"), "top\n- one\n- two\nend\n");
    assert_eq!(both("two\n", "all two\n"), "top\ntwo\nall two\nend\n");
    assert_eq!(both("}\n", "a {\n}\n"), "top\n}\na {\n}\nend\n");
}

const MARKERS: [&str; 4] = ["<<<<<<< ours", "||||||| original", "=======", ">>>>>>> theirs"];

/// `diffy` marks conflicts with lines a file may hold already, such as the `=======` under a
/// heading. Those are hidden from the merge, and `unhide` brings them back.
fn hide(text: &str) -> std::borrow::Cow<'_, str> {
    if !MARKERS.iter().any(|m| text.contains(m)) { return text.into() }
    text.split_inclusive('\n').map(|l| if MARKERS.contains(&l.trim_start_matches('\u{1}').trim_end()) { format!("\u{1}{l}") } else { l.to_string() }).collect::<String>().into()
}

pub fn unhide(text: &str) -> std::borrow::Cow<'_, str> {
    if !text.contains('\u{1}') { return text.into() }
    let ours = |l: &str| MARKERS.iter().any(|m| l.trim_start_matches('\u{1}').starts_with(m));
    text.split_inclusive('\n').map(|l| l.strip_prefix('\u{1}').filter(|rest| ours(rest)).unwrap_or(l)).collect::<String>().into()
}

/// A line merge, with what `neighbours` can settle already settled. Still to be unhidden.
pub fn line_merge(base: &str, head: &str, new: &str) -> Result<String, String> {
    let (base, head, new) = (hide(base), hide(head), hide(new));
    // Most saves change a line or two: merge only where the three differ.
    let merged = match lines::between(&base, &[&head, &new]) {
        Some((before, after)) => {
            let cut = |t: &str| t[before..t.len() - after].to_string();
            let whole = |m: String| [&base[..before], &m, &base[base.len() - after..]].concat();
            diffy::merge(&cut(&base), &cut(&head), &cut(&new)).map(whole).map_err(whole)
        }
        None => diffy::merge(&base, &head, &new),
    };
    merged.or_else(|m| neighbours(&m))
}

#[test]
fn merging_only_where_they_differ_changes_nothing() {
    let texts = lines::small(3);
    for base in &texts {
        for head in &texts {
            for new in &texts {
                assert_eq!(line_merge(base, head, new), diffy::merge(base, head, new).or_else(|m| neighbours(&m)), "{base:?} {head:?} {new:?}");
            }
        }
    }
}

/// Line merges call it a conflict when one side changed a line and the other the line next to it,
/// such as two rows of a table. Take those line by line. What both changed stays a conflict.
pub fn neighbours(marked: &str) -> Result<String, String> {
    let (mut out, mut left) = (String::new(), false);
    let mut part = [vec![], vec![], vec![]]; // ours, original, theirs
    let mut side = 0;
    for l in marked.split_inclusive('\n') {
        match (side, l.trim_end()) {
            (0, "<<<<<<< ours") | (1, "||||||| original") | (2, "=======") => side += 1,
            (3, ">>>>>>> theirs") => {
                side = 0;
                let [a, o, b] = std::mem::take(&mut part);
                // A line that moved, or a different number of them: which belongs to which is a guess.
                let aligned = |x: &[&str]| x.len() == o.len() && x.iter().zip(&o).all(|(l, was)| l == was || !o.contains(l));
                let whole = !o.is_empty() && aligned(&a) && aligned(&b);
                let rows: Vec<_> = if whole { (0..o.len()).map(|i| (vec![a[i]], vec![o[i]], vec![b[i]])).collect() } else { vec![(a, o, b)] };
                for (a, o, b) in rows {
                    if whole && (a == o || a == b) { out += b[0]; continue }
                    if whole && b == o { out += a[0]; continue }
                    left = true;
                    out += &format!("<<<<<<< ours\n{}||||||| original\n{}=======\n{}>>>>>>> theirs\n", a.concat(), o.concat(), b.concat());
                }
            }
            (0, _) => out += l,
            _ => part[side - 1].push(l),
        }
    }
    // An unfinished block: a last line without a newline swallowed its end.
    if side != 0 { return Err(marked.to_string()) }
    if left { Err(out) } else { Ok(out) }
}

#[test]
fn neighbouring_rows() {
    let table = |rows: [&str; 4]| rows.map(|r| format!("| {r} |\n")).concat();
    let base = table(["a | todo", "b | todo", "c | todo", "d | todo"]);
    let merge = |x: &str, y: &str| diffy::merge(&base, x, y).or_else(|m| neighbours(&m));
    let one = table(["a | todo", "b | done", "c | todo", "d | done"]);
    let two = table(["a | done", "b | todo", "c | done", "d | todo"]);
    assert_eq!(merge(&one, &two).unwrap(), table(["a | done", "b | done", "c | done", "d | done"]));
    // The same row done twice is only once a conflict, and does not take the others with it.
    let three = table(["a | done", "b | mine", "c | done", "d | todo"]);
    let left = merge(&one, &three).unwrap_err();
    assert_eq!(left.matches("<<<<<<< ours").count(), 1);
    assert!(left.starts_with("| a | done |\n<<<<<<< ours\n| b | done |\n||||||| original\n| b | todo |\n"), "{left}");
    // Two rows swapped, and one of them changed by the other: not ours to decide.
    let swapped = table(["b | todo", "a | todo", "c | todo", "d | todo"]);
    assert!(merge(&swapped, &two).is_err());
    // No newline at the end.
    for (x, y) in [("a\nB", "A\nb"), ("A\nb", "a\nB")] {
        let m = diffy::merge("a\nb", x, y).or_else(|m| neighbours(&m));
        assert!(m == Ok("A\nB".into()) || m.as_ref().is_err_and(|m| m.contains('A') && m.contains('B')), "{m:?}");
    }
}

/// Two insertions at the same spot do not contradict each other: keep both.
/// Returns the text and how many real conflicts are left in it.
pub fn union(marked: &str) -> (String, usize) {
    let (mut out, mut left) = (String::new(), 0);
    let (mut ours, mut orig, mut theirs) = (String::new(), String::new(), String::new());
    let mut side = 0;
    for l in marked.split_inclusive('\n') {
        match side {
            0 if l.trim_end() == "<<<<<<< ours" => side = 1,
            1 if l.trim_end() == "||||||| original" => side = 2,
            2 if l.trim_end() == "=======" => side = 3,
            3 if l.trim_end() == ">>>>>>> theirs" => {
                if orig.is_empty() {
                    // One may hold the other already. Saying it twice helps nobody, and when
                    // saves build on each other it doubles the file every time.
                    out += if within(&ours, &theirs) { "" } else { &ours };
                    out += if within(&theirs, &ours) && ours != theirs { "" } else { &theirs };
                } else {
                    left += 1;
                    out += &format!("<<<<<<< ours\n{ours}||||||| original\n{orig}=======\n{theirs}>>>>>>> theirs\n");
                }
                ours.clear();
                orig.clear();
                theirs.clear();
                side = 0;
            }
            0 => out += l,
            1 => ours += l,
            2 => orig += l,
            _ => theirs += l,
        }
    }
    // Without a final newline diffy can glue a marker to the last line.
    // Never report a clean merge after swallowing an unfinished conflict.
    if side != 0 { return (marked.to_string(), left + 1) }
    (out, left)
}

#[test]
fn unfinished_conflict() {
    for a in ["left", "left\n"] {
        for b in ["right", "right\n"] {
            let marked = diffy::merge("", a, b).unwrap_err();
            let (text, left) = union(&marked);
            assert!(text.contains(a) && text.contains(b));
            assert_eq!(left, usize::from(!a.ends_with('\n') || !b.ends_with('\n')));
        }
    }
}

/// How a version came to be, for the trace.
#[derive(Clone, Copy)]
enum Why { Found, Saved, Merged, Both, Clash }

/// A moment, in half the room an `Instant` takes: nanoseconds since an hour before we started.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct At(std::num::NonZeroU64);

static ZERO: std::sync::LazyLock<Instant> = std::sync::LazyLock::new(|| Instant::now() - Duration::from_secs(3600));

impl At {
    /// `d` before `now`. To compare with this is quicker than to ask how long ago each was.
    fn before(now: Instant, d: Duration) -> At {
        At(std::num::NonZeroU64::new(At::from(now).0.get().saturating_sub(d.as_nanos() as u64)).unwrap_or(std::num::NonZeroU64::MIN))
    }
}

impl From<Instant> for At {
    fn from(t: Instant) -> At { At(std::num::NonZeroU64::new(ago(t, *ZERO).as_nanos() as u64).unwrap_or(std::num::NonZeroU64::MIN)) }
}

impl From<At> for Instant {
    fn from(t: At) -> Instant { *ZERO + Duration::from_nanos(t.0.get()) }
}

impl PartialEq<Instant> for At {
    fn eq(&self, t: &Instant) -> bool { Instant::from(*self) == *t }
}

impl PartialOrd<Instant> for At {
    fn partial_cmp(&self, t: &Instant) -> Option<std::cmp::Ordering> { Instant::from(*self).partial_cmp(t) }
}

/// Who was let in to a version, when last, how often, when first, and how many of those times
/// may be one open told twice.
type Read = (Line, At, u32, At, u32);

/// A list that is mostly one long: the files that held a version. There are as many of these as
/// versions; unpublished deferred versions start empty without allocating.
#[derive(Clone)]
enum Few<T> { One([T; 1]), Many(Vec<T>) }

impl<T: Clone> Few<T> {
    fn empty() -> Self { Few::Many(Vec::new()) }

    /// Of more than `most` the first goes, returned so callers can unindex it.
    fn push(&mut self, x: T, most: usize) -> Option<T> {
        match self {
            Few::One([a]) => { *self = Few::Many(vec![a.clone(), x]); None }
            Few::Many(v) if v.is_empty() => { *self = Few::One([x]); None }
            Few::Many(v) => {
                let ev = if v.len() >= most { Some(v.remove(0)) } else { None };
                v.push(x);
                ev
            }
        }
    }
}

impl<T> std::ops::Deref for Few<T> {
    type Target = [T];
    fn deref(&self) -> &[T] { match self { Few::One(x) => x, Few::Many(v) => v } }
}

impl<T> std::ops::DerefMut for Few<T> {
    fn deref_mut(&mut self) -> &mut [T] { match self { Few::One(x) => x, Few::Many(v) => v } }
}

/// So many bytes of line hashes of old versions we keep between two sweeps. A process that read
/// hundreds of versions of a file has its saves compared with all of them.
const HASHES: usize = 64 << 20;
const MAX_READERS: usize = 4096;
/// Below this many reads (about 500 KB) it is not worth asking which commands have ended.
const FOLD_AT: usize = 10_000;
const BIG_READERS: usize = 32;

/// Slot indices in `BigReads` sharing a PID in their ancestry line.
enum PidSlots {
    Small(Vec<u32>),
    Big(HashSet<u32>),
}

impl PidSlots {
    fn insert(&mut self, id: u32) {
        match self {
            PidSlots::Small(v) => {
                if v.contains(&id) { return }
                if v.len() >= 16 {
                    let mut s: HashSet<u32> = v.drain(..).collect();
                    s.insert(id);
                    *self = PidSlots::Big(s);
                } else {
                    v.push(id);
                }
            }
            PidSlots::Big(s) => { s.insert(id); }
        }
    }

    fn remove(&mut self, id: u32) -> bool {
        match self {
            PidSlots::Small(v) => {
                if let Some(i) = v.iter().position(|&x| x == id) { v.swap_remove(i); }
                v.is_empty()
            }
            PidSlots::Big(s) => {
                s.remove(&id);
                s.is_empty()
            }
        }
    }
}

impl Default for PidSlots {
    fn default() -> Self { PidSlots::Small(Vec::new()) }
}

/// The readers of one version once there are more than `BIG_READERS`. A type check reads the
/// whole project, so in a long run most files have hundreds, and nearly none of those files is
/// ever saved. So this holds little beside the reads themselves (about 50 bytes for each), and
/// what only a save asks for, the readers by process, is made when the first save asks.
struct BigReads {
    entries: Vec<Option<Read>>,
    free: Vec<u32>,
    /// Where in `entries` a line is: open addressing, at most three quarters full.
    slots: Vec<u32>,
    filled: usize,
    /// No read here is older than this. Exact after a look at all of them.
    oldest: std::cell::Cell<At>,
    /// Which to drop first. Only kept near `MAX_READERS`.
    order: Option<std::collections::BTreeSet<(At, u32)>>,
    by_pid: std::cell::OnceCell<FastMap<i32, PidSlots>>,
    asked: std::cell::Cell<bool>,
}

/// Stands first in the line of a read for all the commands that ended. No process has it.
const ENDED: i32 = i32::MIN;
/// So long after a command ended nothing it did is still on its way to us.
const LONG_GONE: Duration = Duration::from_secs(60);

const NONE: u32 = u32::MAX;
const TAKEN_OUT: u32 = u32::MAX - 1;

impl BigReads {
    fn new(first: Vec<Read>) -> Self {
        let mut b = BigReads {
            oldest: std::cell::Cell::new(first.iter().map(|x| x.1.min(x.3)).min().unwrap()),
            entries: Vec::with_capacity(first.len() * 2), free: Vec::new(), slots: Vec::new(), filled: 0,
            order: None, by_pid: Default::default(), asked: Default::default(),
        };
        b.rehash(first.len());
        for x in first { b.insert_entry(x); }
        b
    }

    fn len(&self) -> usize { self.entries.len() - self.free.len() }

    fn bytes(&self) -> usize {
        self.entries.capacity() * size_of::<Option<Read>>() + self.slots.len() * 4
            + self.order.as_ref().map_or(0, |o| o.len() * 24) + self.by_pid.get().map_or(0, |m| m.capacity() * 48 + self.len() * 64)
    }

    fn spot(&self, who: &[i32]) -> usize {
        use std::hash::{Hash, Hasher};
        let mut h = FastHash::default();
        who.hash(&mut h);
        (h.finish() >> 20) as usize & (self.slots.len() - 1)
    }

    /// Room for `n` readers, and none of the slots that were taken out.
    fn rehash(&mut self, n: usize) {
        self.slots = vec![NONE; ((n + 1) * 2).next_power_of_two()];
        self.filled = 0;
        for id in 0..self.entries.len() { if self.entries[id].is_some() { self.place(id as u32) } }
    }

    fn place(&mut self, id: u32) {
        let mut i = self.spot(&self.entries[id as usize].as_ref().unwrap().0);
        while self.slots[i] != NONE { i = (i + 1) & (self.slots.len() - 1) }
        self.slots[i] = id;
        self.filled += 1;
    }

    fn slot_of(&self, who: &[i32]) -> Option<usize> {
        let mut i = self.spot(who);
        loop {
            match self.slots[i] {
                NONE => return None,
                TAKEN_OUT => {}
                id => if *self.entries[id as usize].as_ref().unwrap().0 == *who { return Some(i) },
            }
            i = (i + 1) & (self.slots.len() - 1);
        }
    }

    fn find(&self, who: &[i32]) -> Option<u32> { self.slot_of(who).map(|i| self.slots[i]) }

    fn insert_entry(&mut self, entry: Read) {
        self.oldest.set(self.oldest.get().min(entry.1));
        let id = match self.free.pop() {
            Some(i) => { self.entries[i as usize] = Some(entry); i }
            None => {
                if self.entries.len() == self.entries.capacity() { self.entries.reserve_exact(self.entries.len() / 4 + 8) }
                self.entries.push(Some(entry));
                self.entries.len() as u32 - 1
            }
        };
        if (self.filled + 1) * 4 > self.slots.len() * 3 { self.rehash(self.len()) } else { self.place(id) }
        let x = self.entries[id as usize].as_ref().unwrap();
        if let Some(m) = self.by_pid.get_mut() { for &pid in x.0.iter() { m.entry(pid).or_default().insert(id) } }
        let at = x.1;
        if let Some(o) = &mut self.order { o.insert((at, id)); }
        else if self.len() > MAX_READERS / 2 { self.order = Some(self.all().map(|(id, x)| (x.1, id)).collect()) }
    }

    fn all(&self) -> impl Iterator<Item = (u32, &Read)> {
        self.entries.iter().enumerate().filter_map(|(i, x)| Some((i as u32, x.as_ref()?)))
    }

    fn moved(&mut self, id: u32, from: At, to: At) {
        if from == to { return }
        self.oldest.set(self.oldest.get().min(to));
        if let Some(o) = &mut self.order { o.remove(&(from, id)); o.insert((to, id)); }
    }

    fn remove(&mut self, id: u32) {
        let i = self.slot_of(&self.entries[id as usize].as_ref().unwrap().0).unwrap();
        self.slots[i] = TAKEN_OUT;
        let x = self.entries[id as usize].take().unwrap();
        if let Some(o) = &mut self.order { o.remove(&(x.1, id)); }
        if let Some(m) = self.by_pid.get_mut() {
            for pid in x.0.iter() {
                if m.get_mut(pid).is_some_and(|s| s.remove(id)) { m.remove(pid); }
            }
        }
        self.free.push(id);
    }

    fn of_pid(&self, pid: i32) -> impl Iterator<Item = &Read> {
        self.asked.set(true);
        let m = self.by_pid.get_or_init(|| {
            let mut m: FastMap<i32, PidSlots> = FastMap::default();
            for (id, x) in self.all() { for &pid in x.0.iter() { m.entry(pid).or_default().insert(id) } }
            m
        });
        let (small, big) = match m.get(&pid) {
            None => (None, None),
            Some(PidSlots::Small(v)) => (Some(v.iter()), None),
            Some(PidSlots::Big(s)) => (None, Some(s.iter())),
        };
        small.into_iter().flatten().chain(big.into_iter().flatten()).map(|&id| self.entries[id as usize].as_ref().unwrap())
    }

    /// Make one of all reads by commands that ended. `left` gives a line without the processes
    /// that are gone, or nothing if they are all there. Whoever is left gets the same answers:
    /// when it last read this and how often, itself or through a command. Reads after `cut` stay.
    fn fold(&mut self, cut: At, left: &mut impl FnMut(&Line) -> Option<Line>) {
        let mut sums: HashMap<Line, (At, u32, At)> = HashMap::new();
        let mut gone = Vec::new();
        for (id, x) in self.all().filter(|x| x.1.1 <= cut) {
            let Some(to) = left(&x.0) else { continue };
            let n = x.2.saturating_sub(x.4);
            sums.entry(to).and_modify(|e| *e = (e.0.max(x.1), e.1.saturating_add(n), e.2.min(x.3))).or_insert((x.1, n, x.3));
            gone.push(id);
        }
        if gone.len() <= sums.len() { return }
        gone.into_iter().for_each(|id| self.remove(id));
        for (to, (last, n, first)) in sums {
            match self.find(&to) {
                Some(id) => {
                    let x = self.entries[id as usize].as_mut().unwrap();
                    let was = x.1;
                    (x.1, x.2, x.3) = (was.max(last), x.2.saturating_add(n), x.3.min(first));
                    let now = x.1;
                    self.moved(id, was, now);
                }
                None => self.insert_entry((to, last, n, first, 0)),
            }
        }
    }

    /// No save asked for a while: let go of what can be made again, and of room no longer used.
    fn rest(&mut self) {
        if !self.asked.take() { self.by_pid.take(); }
        if self.len() < MAX_READERS / 4 { self.order = None }
        if self.entries.len() > 64 && self.len() < self.entries.len() / 2 {
            let old = std::mem::take(&mut self.entries);
            self.entries = old.into_iter().flatten().map(Some).collect();
            self.entries.shrink_to_fit();
            (self.free, self.order) = (Vec::new(), None);
            self.by_pid.take();
            self.rehash(self.entries.len());
        }
    }
}

/// Readers of one version stamp: inline for the common 1-reader case (zero heap allocation),
/// a small flat `Vec` up to `BIG_READERS`, promoted to `BigReads` past that.
enum Reads {
    One(Read),
    Small(Vec<Read>),
    Big(Box<BigReads>),
}

impl Default for Reads {
    fn default() -> Self { Reads::Small(Vec::new()) }
}

impl Reads {
    fn len(&self) -> usize {
        match self {
            Reads::One(_) => 1,
            Reads::Small(v) => v.len(),
            Reads::Big(b) => b.len(),
        }
    }

    fn is_empty(&self) -> bool { self.len() == 0 }

    fn record(&mut self, who: Line, at: Instant, again: bool, heard: &mut impl FnMut(&Line)) {
        let at_c: At = at.into();
        match self {
            Reads::One(x) => {
                if x.0 == who {
                    if at_c < x.3 { heard(&who) }
                    (x.1, x.2, x.4) = (at_c, x.2 + 1, x.4 + again as u32);
                    return;
                }
                heard(&who);
                let first = x.clone();
                *self = Reads::Small(vec![first, (who, at_c, 1, at_c, again as u32)]);
            }
            Reads::Small(v) => {
                if v.is_empty() {
                    heard(&who);
                    *self = Reads::One((who, at_c, 1, at_c, again as u32));
                    return;
                }
                if let Some(x) = v.iter_mut().find(|x| x.0 == who) {
                    if at_c < x.3 { heard(&who) }
                    (x.1, x.2, x.4) = (at_c, x.2 + 1, x.4 + again as u32);
                    return;
                }
                heard(&who);
                if v.len() >= BIG_READERS {
                    let mut b = Box::new(BigReads::new(std::mem::take(v)));
                    b.insert_entry((who, at_c, 1, at_c, again as u32));
                    *self = Reads::Big(b);
                } else {
                    v.push((who, at_c, 1, at_c, again as u32));
                }
            }
            Reads::Big(b) => {
                if let Some(id) = b.find(&who) {
                    let x = b.entries[id as usize].as_mut().unwrap();
                    if at_c < x.3 { heard(&who) }
                    let was = x.1;
                    (x.1, x.2, x.4) = (at_c, x.2 + 1, x.4 + again as u32);
                    b.moved(id, was, at_c);
                } else {
                    heard(&who);
                    if b.len() >= MAX_READERS {
                        if let Some(&(_, id)) = b.order.as_ref().and_then(|o| o.first()) { b.remove(id) }
                    }
                    b.insert_entry((who, at_c, 1, at_c, again as u32));
                }
            }
        }
    }

    fn close_one(&mut self, who: &Line, write_only: bool) -> Option<Instant> {
        match self {
            Reads::One(x) => {
                if x.0 != *who { return None }
                let entered = Instant::from(x.1) + Duration::from_nanos(1);
                x.2 -= 1;
                if write_only { x.4 = x.4.saturating_sub(1); }
                if x.2 == 0 { *self = Reads::Small(Vec::new()); }
                Some(entered)
            }
            Reads::Small(v) => {
                let i = v.iter().position(|x| x.0 == *who)?;
                let entered = Instant::from(v[i].1) + Duration::from_nanos(1);
                v[i].2 -= 1;
                if write_only { v[i].4 = v[i].4.saturating_sub(1); }
                if v[i].2 == 0 {
                    v.swap_remove(i);
                    if v.len() == 1 { *self = Reads::One(v.pop().unwrap()); }
                }
                Some(entered)
            }
            Reads::Big(b) => {
                let id = b.find(who)?;
                let x = b.entries[id as usize].as_mut().unwrap();
                let entered = Instant::from(x.1) + Duration::from_nanos(1);
                x.2 -= 1;
                if write_only { x.4 = x.4.saturating_sub(1); }
                if x.2 == 0 { b.remove(id) }
                Some(entered)
            }
        }
    }

    /// When `up` last read it, as far as we know at `at`, and how many real reads that were.
    fn seen_pid(&self, up: i32, at: Instant) -> Option<(Instant, u32)> {
        let at_c: At = at.into();
        let mut best: Option<(At, u32)> = None;
        let mut add = |x: &Read| if x.3 <= at_c {
            let (t, n) = (x.1.min(at_c), x.2.saturating_sub(x.4));
            best = Some(best.map_or((t, n), |b| (b.0.max(t), b.1.saturating_add(n))));
        };
        match self {
            Reads::One(x) => if x.0.contains(&up) { add(x) },
            Reads::Small(v) => v.iter().filter(|x| x.0.contains(&up)).for_each(add),
            Reads::Big(b) => b.of_pid(up).for_each(add),
        }
        best.map(|(t, n)| (t.into(), n))
    }

    /// When `pid` itself first read it.
    fn first_read(&self, pid: i32) -> Option<Instant> {
        let mut first: Option<At> = None;
        let mut add = |x: &Read| if x.0.first() == Some(&pid) && x.2 > x.4 { first = Some(first.map_or(x.3, |f| f.min(x.3))) };
        match self {
            Reads::One(x) => if x.0.contains(&pid) { add(x) },
            Reads::Small(v) => v.iter().filter(|x| x.0.contains(&pid)).for_each(add),
            Reads::Big(b) => b.of_pid(pid).for_each(add),
        }
        first.map(Instant::from)
    }

    fn sure_read(&self, pid: i32, at: Instant) -> bool {
        let at_c: At = at.into();
        match self {
            Reads::One(x) => x.0.contains(&pid) && x.3 <= at_c && x.2 > x.4,
            Reads::Small(v) => v.iter().any(|x| x.0.contains(&pid) && x.3 <= at_c && x.2 > x.4),
            Reads::Big(b) => b.of_pid(pid).any(|x| x.3 <= at_c && x.2 > x.4),
        }
    }

    fn has_pid(&self, pid: i32) -> bool {
        match self {
            Reads::One(x) => x.0.contains(&pid),
            Reads::Small(v) => v.iter().any(|x| x.0.contains(&pid)),
            Reads::Big(b) => b.of_pid(pid).next().is_some(),
        }
    }

    fn get_line(&self, who: &Line) -> Option<&Read> {
        match self {
            Reads::One(x) => (x.0 == *who).then_some(x),
            Reads::Small(v) => v.iter().find(|x| x.0 == *who),
            Reads::Big(b) => b.find(who).and_then(|id| b.entries[id as usize].as_ref()),
        }
    }

    fn max_last(&self) -> Option<Instant> {
        match self {
            Reads::One(x) => Some(x.1.into()),
            Reads::Small(v) => v.iter().map(|x| x.1).max().map(Instant::from),
            Reads::Big(b) => b.all().map(|x| x.1.1).max().map(Instant::from),
        }
    }

    fn has_older(&self, now: Instant, keep: Duration) -> bool {
        let cut = At::before(now, keep);
        match self {
            Reads::One(x) => x.1 <= cut,
            Reads::Small(v) => v.iter().any(|x| x.1 <= cut),
            Reads::Big(b) => b.oldest.get() <= cut && {
                b.oldest.set(b.all().map(|x| x.1.1).min().unwrap_or(At::from(now)));
                b.oldest.get() <= cut
            },
        }
    }

    fn retain_recent(&mut self, now: Instant, most: Duration) {
        let cut = At::before(now, most);
        match self {
            Reads::One(x) => if x.1 <= cut { *self = Reads::Small(Vec::new()); },
            Reads::Small(v) => {
                v.retain(|x| x.1 > cut);
                if v.len() == 1 { *self = Reads::One(v.pop().unwrap()); }
            }
            Reads::Big(b) => {
                let old: Vec<u32> = b.all().filter(|x| x.1.1 <= cut).map(|x| x.0).collect();
                old.into_iter().for_each(|id| b.remove(id));
            }
        }
    }

    fn for_each(&self, mut f: impl FnMut(&Read)) {
        match self {
            Reads::One(x) => f(x),
            Reads::Small(v) => v.iter().for_each(f),
            Reads::Big(b) => b.entries.iter().flatten().for_each(f),
        }
    }

    fn bytes(&self) -> usize {
        match self {
            Reads::One(_) => 64,
            Reads::Small(v) => v.capacity() * size_of::<Read>() + 64,
            Reads::Big(b) => b.bytes() + 64,
        }
    }
}

#[test]
fn big_reads_matches_linear_list_across_promotion_and_eviction() {
    // Inline `Reads::One` path: 1 reader -> close -> empty, and 1 -> 2 -> Small -> close -> One.
    let mut one = Reads::default();
    let t0 = Instant::now();
    let w1: Line = Arc::from([1, 9999]);
    let w2: Line = Arc::from([2, 9999]);
    one.record(w1.clone(), t0, false, &mut |_| {});
    assert!(matches!(one, Reads::One(_)));
    assert_eq!(one.close_one(&w1, false), Some(t0 + Duration::from_nanos(1)));
    assert!(one.is_empty());
    one.record(w1.clone(), t0, false, &mut |_| {});
    one.record(w2.clone(), t0 + Duration::from_micros(1), false, &mut |_| {});
    assert!(matches!(one, Reads::Small(_)));
    assert_eq!(one.close_one(&w2, false), Some(t0 + Duration::from_micros(1) + Duration::from_nanos(1)));
    assert!(matches!(one, Reads::One(_)));

    let mut r = Reads::default();
    let mut linear: Vec<Read> = Vec::new();
    let mut heard_r = 0usize;
    let mut heard_l = 0usize;
    let mut record = |r: &mut Reads, l: &mut Vec<Read>, who: Line, at: Instant, again: bool| {
        let at_c: At = at.into();
        r.record(who.clone(), at, again, &mut |_| { heard_r += 1; });
        match l.iter_mut().find(|x| x.0 == who) {
            Some(x) => {
                if at_c < x.3 { heard_l += 1; }
                (x.1, x.2, x.4) = (at_c, x.2 + 1, x.4 + again as u32);
            }
            None => {
                heard_l += 1;
                if l.len() >= MAX_READERS {
                    let oldest = l.iter().enumerate().min_by_key(|(_, x)| x.1).unwrap().0;
                    l.swap_remove(oldest);
                }
                l.push((who, at_c, 1, at_c, again as u32));
            }
        }
    };
    // Promote past BIG_READERS and evict past MAX_READERS, with shared parent PID 9999.
    for i in 0..(MAX_READERS + 250) {
        let who: Line = Arc::from([10_000 + i as i32, 9999]);
        let at = t0 + Duration::from_micros(i as u64 * 10);
        record(&mut r, &mut linear, who.clone(), at, i % 7 == 0);
        if i % 11 == 0 {
            // Re-open same reader (including one out-of-order earlier timestamp).
            let at2 = if i % 22 == 0 { t0 + Duration::from_micros(i as u64 * 5) } else { at + Duration::from_micros(3) };
            record(&mut r, &mut linear, who, at2, false);
        }
    }
    assert!(matches!(r, Reads::Big(_)));
    assert_eq!(r.len(), linear.len());
    assert_eq!(heard_r, heard_l);
    assert_eq!(r.max_last(), linear.iter().map(|x| x.1).max().map(Instant::from));
    // Close several readers (some down to 0, some remaining > 0).
    for i in (MAX_READERS - 50)..(MAX_READERS + 50) {
        let who: Line = Arc::from([10_000 + i as i32, 9999]);
        let er = r.close_one(&who, false);
        let el = linear.iter().find(|x| x.0 == who).map(|x| Instant::from(x.1) + Duration::from_nanos(1));
        linear.iter_mut().filter(|x| x.0 == who).for_each(|x| x.2 -= 1);
        linear.retain(|x| x.2 > 0);
        assert_eq!(er, el);
    }
    // Check queries for both individual children and shared parent 9999.
    let probe = t0 + Duration::from_micros((MAX_READERS as u64 + 100) * 10);
    let probe_c: At = probe.into();
    for pid in [9999, 10_000, 10_000 + MAX_READERS as i32, 10_000 + MAX_READERS as i32 + 240] {
        assert_eq!(r.has_pid(pid), linear.iter().any(|x| x.0.contains(&pid)));
        assert_eq!(r.seen_pid(pid, probe), linear.iter().filter(|x| x.0.contains(&pid) && x.3 <= probe_c).map(|x| (x.1.min(probe_c), x.2 - x.4)).reduce(|a, b| (a.0.max(b.0), a.1 + b.1)).map(|(t, n)| (Instant::from(t), n)));
        assert_eq!(r.sure_read(pid, probe), linear.iter().any(|x| x.0.contains(&pid) && x.3 <= probe_c && x.2 > x.4));
    }
    // Sweep retention matches linear retain.
    let now = t0 + Duration::from_millis(60);
    let keep = Duration::from_millis(25);
    assert_eq!(r.has_older(now, keep), linear.iter().any(|x| ago(now, x.1) >= keep));
    r.retain_recent(now, keep);
    linear.retain(|x| ago(now, x.1) < keep);
    assert_eq!(r.len(), linear.len());
    assert_eq!(r.max_last(), linear.iter().map(|x| x.1).max().map(Instant::from));
}

/// 500 type checks of a project of 5,000 files are 2.5 million reads.
#[test]
fn a_read_costs_little_until_someone_asks() {
    let (mut r, t0) = (Reads::default(), Instant::now());
    let mut most = 0;
    for i in 0..4000 {
        r.record(Arc::from([1000 + i, 500, 400 + i % 9, 100, 1]), t0 + Duration::from_micros(i as u64), false, &mut |_| {});
        if i > 100 { most = most.max(r.bytes() / r.len()) }
    }
    assert!(most <= 100, "{most} bytes for each read");
    r.has_pid(500);
    let Reads::Big(b) = &mut r else { panic!("not many readers") };
    let asked = b.bytes();
    (b.rest(), b.rest());
    assert!(b.bytes() < asked / 2, "{asked} bytes, then {}", b.bytes());
    r.retain_recent(t0 + Duration::from_micros(4000), Duration::from_micros(200));
    if let Reads::Big(b) = &mut r { b.rest() }
    assert!(r.bytes() / r.len() <= 100, "{} bytes for {}", r.bytes(), r.len());
}

/// Any mix of reads, closes, sweeps, rests and questions gives what a plain list gives.
#[test]
fn many_readers_answer_like_a_plain_list() {
    let mut z = 88172645463325252u64;
    let mut rnd = |n: u64| { z ^= z << 13; z ^= z >> 7; z ^= z << 17; z % n };
    let (t0, mut folded) = (Instant::now(), 0);
    for round in 0..60 {
        let (mut r, mut list): (Reads, Vec<Read>) = Default::default();
        let (people, mut big) = (20 + rnd(400), 0);
        let mut t = 0;
        for step in 0..4000 {
            t += rnd(50);
            let at = t0 + Duration::from_micros(if rnd(10) == 0 { t.saturating_sub(rnd(500)) } else { t });
            let at_c = At::from(at);
            let i = rnd(people) as i32;
            let who: Line = if i % 5 == 0 { Arc::from([1000 + i, 1]) } else { Arc::from([1000 + i, 100 + i % 7, 10 + i % 3, 1]) };
            match rnd(100) {
                0..60 => {
                    let again = rnd(4) == 0;
                    let (mut a, mut b) = (0, 0);
                    r.record(who.clone(), at, again, &mut |_| a += 1);
                    match list.iter_mut().find(|x| x.0 == who) {
                        Some(x) => { b += (at_c < x.3) as i32; (x.1, x.2, x.4) = (at_c, x.2 + 1, x.4 + again as u32) }
                        None => { b += 1; list.push((who, at_c, 1, at_c, again as u32)) }
                    }
                    assert_eq!(a, b);
                }
                60..90 => {
                    let had = list.iter().position(|x| x.0 == who).map(|i| {
                        let at = Instant::from(list[i].1) + Duration::from_nanos(1);
                        list[i].2 -= 1;
                        if list[i].2 == 0 { list.remove(i); }
                        at
                    });
                    assert_eq!(r.close_one(&who, false), had);
                }
                90 => {
                    let (now, keep) = (t0 + Duration::from_micros(t), Duration::from_micros(5000 + rnd(20000)));
                    let cut = At::before(now, keep);
                    assert_eq!(r.has_older(now, keep), list.iter().any(|x| x.1 <= cut));
                    r.retain_recent(now, keep);
                    list.retain(|x| x.1 > cut);
                }
                91 => if let Reads::Big(b) = &mut r { b.rest() },
                // Commands 1000.. below `t / 200` and their shells 100.. are gone for good.
                92 => {
                    let cut = At::before(t0 + Duration::from_micros(t), Duration::from_micros(rnd(3000)));
                    let gone = 1000 + (people / 3) as i32;
                    let left = |w: &Line| {
                        let k = w.iter().take_while(|&&p| p == ENDED || (1000..gone).contains(&p) || (100..103).contains(&p) && w[0] < gone).count();
                        (k > 0 && w[..k] != [ENDED]).then(|| std::iter::once(ENDED).chain(w[k..].iter().copied()).collect::<Line>())
                    };
                    let before = r.len();
                    if let Reads::Big(b) = &mut r { b.fold(cut, &mut { left }) }
                    folded += before - r.len();
                    if r.len() < before {
                        // The same questions, by those who are left, at any moment from now on.
                        let at = t0 + Duration::from_micros(t);
                        for pid in [1, 10, 11, 12, 103, 106, gone, gone + 3] {
                            let mine = || list.iter().filter(|x| x.0.contains(&pid));
                            assert_eq!(r.has_pid(pid), mine().next().is_some());
                            assert_eq!(r.sure_read(pid, at), mine().any(|x| x.3 <= at && x.2 > x.4));
                            assert_eq!(r.seen_pid(pid, at), mine().filter(|x| x.3 <= at).map(|x| (x.1.min(at.into()), x.2.saturating_sub(x.4))).reduce(|a, b| (a.0.max(b.0), a.1 + b.1)).map(|x| (x.0.into(), x.1)));
                            assert_eq!(r.first_read(pid), mine().filter(|x| x.0[0] == pid && x.2 > x.4).map(|x| x.3).min().map(Instant::from));
                        }
                        assert_eq!(r.max_last(), list.iter().map(|x| x.1).max().map(Instant::from));
                        // The list cannot fold, so start again from what the table holds now.
                        list.clear();
                        r.for_each(|x| list.push(x.clone()));
                    }
                }
                _ => {
                    let pid = [1, 10, 12, 100, 103, 1000 + i][rnd(6) as usize];
                    let mine = || list.iter().filter(|x| x.0.contains(&pid));
                    assert_eq!(r.has_pid(pid), mine().next().is_some());
                    assert_eq!(r.sure_read(pid, at), mine().any(|x| x.3 <= at_c && x.2 > x.4));
                    assert_eq!(r.seen_pid(pid, at), mine().filter(|x| x.3 <= at_c).map(|x| (x.1.min(at_c), x.2.saturating_sub(x.4))).reduce(|a, b| (a.0.max(b.0), a.1 + b.1)).map(|x| (x.0.into(), x.1)));
                    assert_eq!(r.first_read(pid), mine().filter(|x| x.0[0] == pid && x.2 > x.4).map(|x| x.3).min().map(Instant::from));
                    assert!(r.get_line(&who) == list.iter().find(|x| x.0 == who));
                }
            }
            assert_eq!(r.len(), list.len(), "round {round} step {step}");
            assert_eq!(r.max_last(), list.iter().map(|x| x.1).max().map(Instant::from));
            big += matches!(r, Reads::Big(_)) as i32;
        }
        assert!(people < 100 || big > 1000, "never many readers at once: {people} {big}");
    }
    assert!(folded > 1000, "hardly ever folded: {folded}");
}

#[derive(Clone)]
struct Version {
    id: u64,
    text: Text,
    len: u32,
    /// Newlines in it, and whether it ends with one.
    count: u32,
    ends: bool,
    /// Every file on disk that held this version: saving a file unchanged makes another.
    stamps: Few<Stamp>,
    published: bool,
    found: bool,
    /// Unpublished raw half-snapshot kept only so an opener that read it (e.g. `r+`) gets it as base.
    snapshot: bool,
    by: Line,
    hash: OnceCell<Box<[u64]>>,
    born: At,
    /// When its writer began to write it, and which thread that was.
    begun: At,
    /// Just after it was let in to write in place, which we have as the last time it read the
    /// version before. By rename: as above.
    entered: At,
    tid: i32,
    /// When it stopped being current. None: still current.
    retired: Option<At>,
    /// The bytes of every version of this file up to and with this one, wrapping around.
    upto: u32,
    /// No read of this version or of an older one was later, by what was known when it
    /// stopped being current. None: none at all.
    peak: Option<At>,
    /// The `Version::id` that `infer` chose as base when saving this version (`0` for non-saves).
    base: u64,
    /// Prefix summary for single-threaded early stop in `newest()`:
    /// - `None`: prefix `0..=i` may contain an unconsumed read or multiple processes/threads.
    /// - `Some((0, 0, _))`: every version `0..=i` had zero reads at retirement.
    /// - `Some((pid, tid, max_begun))`: every version `0..=i` had either zero reads at retirement
    ///   or `<= 1` real read by `pid` that was consumed by a `Why::Saved` from `(pid, tid)` with
    ///   `base == q[k].id`, `entered > last_read`, and `begun <= max_begun`.
    prefix_used: Option<(i32, i32, At)>,
    /// Reads that come in after that leave their time here: one place for the whole history.
    late: Late,
    /// What must come back.
    #[cfg(test)]
    plain: Bytes,
}

/// The versions of one file. The last one is current.
type History = VecDeque<Version>;

/// The text of version `i`. `near` is one unpacked before: going from new to old, each then
/// takes one step instead of starting over. None: the disk failed.
fn read_text(q: &History, i: usize, near: &mut Option<(usize, Bytes)>) -> Option<Bytes> {
    if let Some((_, b)) = near.as_ref().filter(|n| n.0 == i) { return Some(b.clone()) }
    if let Some(b) = q[i].text.try_pending_plain() {
        #[cfg(test)]
        assert!(!checked() || *b == *q[i].plain, "version {}", q[i].id);
        *near = Some((i, b.clone()));
        return Some(b);
    }
    let from = (i..q.len()).find(|&j| !matches!(q[j].text, Text::Delta(..)) || near.as_ref().is_some_and(|n| n.0 == j))?;
    let start = match near.take().filter(|n| n.0 == from) { Some(n) => n.1, None => q[from].text.unpack(q[from].len as usize, None)? };
    let b = (i..from).rev().try_fold(start, |next, j| q[j].text.unpack(q[j].len as usize, Some(next)))?;
    #[cfg(test)]
    assert!(!checked() || *b == *q[i].plain, "version {}", q[i].id);
    *near = Some((i, b.clone()));
    Some(b)
}

/// As above. If the disk failed, the oldest text we still have: `mend` has seen to it that there is
/// one, and `merge` looks whether it will do.
fn text(q: &History, i: usize, near: &mut Option<(usize, Bytes)>) -> Bytes {
    read_text(q, i, near).or_else(|| (0..q.len()).find_map(|j| read_text(q, j, &mut None))).unwrap_or_else(|| "".into())
}

fn body(q: &History, i: usize) -> Bytes { text(q, i, &mut None) }

/// Count `\n` bytes in branchless 32-byte chunks so LLVM auto-vectorizes it.
fn count_newlines(b: &[u8]) -> u32 {
    let mut total = 0u32;
    let mut chunks = b.chunks_exact(32);
    for c in chunks.by_ref() {
        let mut n = 0u8;
        for &x in c { n += (x == b'\n') as u8; }
        total += n as u32;
    }
    for &x in chunks.remainder() { total += (x == b'\n') as u32; }
    total
}

/// Is version `i` exactly `new`, whose `pack::sum` is `sum`?
fn is(q: &History, i: usize, new: &str, sum: u32) -> bool {
    q[i].len as usize == new.len() && match &q[i].text {
        Text::Plain(b) => **b == *new,
        Text::Whole(s, _) | Text::Delta(s, _) => (*s == 0 || *s == sum) && read_text(q, i, &mut None).is_some_and(|b| *b == *new),
    }
}

/// Pack version `i`. Returns how many bytes that freed.
/// The current version (`head`) stays in memory (plain while hot, LZ4 once quiet) rather than
/// going to the spill disk, so a disk error can never lose a file's current text or the deltas
/// anchored on it. Retired heads become reverse deltas against the next version while `chain < CHAIN`,
/// computed on the `"old"` thread within `PENDING_CAP` (and synchronously if the queue is full or dead).
fn pack_one(q: &mut History, i: usize, spill: Option<&Arc<Spill>>, batch: &mut pack::Batch) -> usize {
    if i + 1 == q.len() {
        if !matches!(q[i].text, Text::Plain(_)) { return 0 }
        let soon = !q[i].found;
        return q[i].pack_head(soon, spill, batch);
    }
    if matches!(q[i].text, Text::Delta(..)) { return 0 }
    let delta = |j: &usize| matches!(q[*j].text, Text::Delta(..));
    let chain = (0..i).rev().take_while(delta).count() + (i + 1..q.len()).take_while(delta).count();
    let is_plain = matches!(q[i].text, Text::Plain(_));
    if !is_plain && chain >= CHAIN { return 0 }
    // Fast path: offload reverse delta computation to the `"old"` thread when within the queue bound.
    if chain < CHAIN && !matches!(q[i].text, Text::Whole(_, pack::Raw::Disk(_))) {
        if let Some(sp) = spill {
            let next_text = if !matches!(q[i + 1].text, Text::Delta(..)) {
                Some(q[i + 1].text.clone())
            } else {
                read_text(q, i + 1, &mut None).map(Text::Plain)
            };
            if let Some(next_text) = next_text {
                let sum_old = match &q[i].text {
                    Text::Whole(s, _) => *s,
                    Text::Plain(_) => 0,
                    Text::Delta(..) => unreachable!(),
                };
                let (old_len, next_len) = (q[i].len as usize, q[i + 1].len as usize);
                let prev = std::mem::replace(&mut q[i].text, Text::Plain(Bytes::from("")));
                match Text::pack_delta_batched(prev, old_len, sum_old, next_text, next_len, sp, Some(batch)) {
                    Ok(pending) => {
                        q[i].text = pending;
                        return 0;
                    }
                    Err(prev) => { q[i].text = prev; }
                }
            }
        }
    }
    let body = match &q[i].text {
        Text::Plain(b) => b.clone(),
        Text::Whole(_, pack::Raw::Mem(_) | pack::Raw::Lz4(_) | pack::Raw::Ram(_) | pack::Raw::Pending(_)) => {
            let Some(b) = q[i].text.unpack(q[i].len as usize, None) else { return 0 };
            b
        }
        Text::Whole(_, pack::Raw::Disk(_)) => return 0,
        Text::Delta(..) => unreachable!(),
    };
    let next = (chain < CHAIN).then(|| read_text(q, i + 1, &mut None)).flatten();
    let before = q[i].text.ram();
    let Some(t) = Text::pack(&body, next.as_deref(), false, spill) else { return 0 };
    if !is_plain && !matches!(t, Text::Delta(..)) { return 0 }
    let after = t.ram();
    q[i].text = t;
    before.saturating_sub(after)
}

/// Pack what nobody is likely to look at soon. Returns how many bytes that freed.
fn pack(q: &mut History, now: Instant, spill: Option<&Arc<Spill>>, batch: &mut pack::Batch) -> usize {
    let (mut freed, cold) = (0, At::before(now, WARM));
    for i in 0..q.len() {
        if q[i].retired.unwrap_or(q[i].born) > cold { continue }
        freed += pack_one(q, i, spill, batch);
        // Made again when needed, and then kept for a moment too.
        q[i].hash.take();
    }
    freed
}

/// Every shortcut is checked against the long way in the tests. The benchmark, which runs
/// in the test build, turns that off to time what a release does.
#[cfg(test)]
pub static UNCHECKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
// And only for one test, as others run at the same time.
#[cfg(test)]
thread_local! { static UNCHECKED_HERE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
#[cfg(test)]
fn checked() -> bool { !UNCHECKED.load(Ordering::Relaxed) && !UNCHECKED_HERE.get() }
/// With the feature `checked` a release checks them as well, and carries on with the long
/// way's answer where the two differ.
#[cfg(all(feature = "checked", not(test)))]
fn checked() -> bool { true }
/// How often `infer` stopped before the oldest version that this reader had read, and how often
/// it took the newest candidate without comparing the others: a check that is never run proves
/// nothing. Then how often the candidates, the undo and the bytes were checked, and how often
/// `infer` stopped because the reader was younger than every read of the older versions.
#[cfg(any(test, feature = "checked"))]
pub static TAKEN: [std::sync::atomic::AtomicUsize; 6] = [const { std::sync::atomic::AtomicUsize::new(0) }; 6];

/// Count of saves where `merge()` had a tracked file in `self.files` whose head could not be
/// unpacked even after `mend()` attempted disk recovery, forcing a push without merging.
/// In normal operation the head never leaves RAM, so this must stay 0 outside synthetic corrupt-head tests.
#[cfg(any(test, feature = "checked"))]
pub static LOST_UNREADABLE_HEAD: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// A shortcut and the long way differ. In a test that is the end; a checked release writes
/// both down.
#[cfg(any(test, feature = "checked"))]
fn differ(log: &std::io::BufWriter<File>, root: &Path, what: &str, p: &Path, short: &dyn std::fmt::Debug, long: &dyn std::fmt::Debug) {
    if cfg!(test) { panic!("{what} of {}: {short:?}, the long way {long:?}", p.display()) }
    use std::io::Write;
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs_f64();
    let mut log = log.get_ref();
    writeln!(log, "{t:.4} CHECK {} {what}: took {short:?}, the long way {long:?}", p.strip_prefix(root).unwrap_or(p).display()).ok();
}

/// One more check made. Every ten thousandth time a checked release says how many.
#[cfg(any(test, feature = "checked"))]
fn count(log: &std::io::BufWriter<File>, which: usize) {
    let n = TAKEN[which].fetch_add(1, Ordering::Relaxed) + 1;
    if cfg!(test) || which < 2 || n % 10_000 != 0 { return }
    use std::io::Write;
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs_f64();
    let [early, settled, candidates, undo, bytes, young] = TAKEN.each_ref().map(|x| x.load(Ordering::Relaxed));
    let mut log = log.get_ref();
    writeln!(log, "{t:.4} CHECKS - candidates {candidates} (stopped early {early}, at a young reader {young}), settled {settled}, undo {undo}, bytes {bytes}").ok();
}

/// Sorted list of version ids in one history read by a given pid/ancestor.
/// Inline for the common 1-read case (e.g. one-shot tools), avoiding a heap Vec.
enum VidList {
    One(u64),
    Many(Vec<u64>),
}

impl VidList {
    fn len(&self) -> usize {
        match self {
            VidList::One(_) => 1,
            VidList::Many(v) => v.len(),
        }
    }

    fn insert(&mut self, vid: u64) {
        match self {
            VidList::One(a) => {
                if *a == vid { return }
                let (lo, hi) = if *a < vid { (*a, vid) } else { (vid, *a) };
                *self = VidList::Many(vec![lo, hi]);
            }
            VidList::Many(v) => match v.last().copied() {
                None => v.push(vid),
                Some(last) if last < vid => v.push(vid),
                Some(last) if last == vid => {}
                Some(_) => {
                    if let Err(pos) = v.binary_search(&vid) { v.insert(pos, vid); }
                }
            },
        }
    }

    fn prune_below(&mut self, min_id: u64) -> bool {
        match self {
            VidList::One(a) => *a < min_id,
            VidList::Many(v) => {
                let drop_n = v.partition_point(|&id| id < min_id);
                if drop_n > 0 { v.drain(..drop_n); }
                if v.is_empty() {
                    true
                } else if v.len() == 1 {
                    *self = VidList::One(v[0]);
                    false
                } else {
                    if v.capacity() > v.len() * 4 + 16 { v.shrink_to_fit(); }
                    false
                }
            }
        }
    }

    fn heap_bytes(&self) -> usize {
        match self {
            VidList::One(_) => 0,
            VidList::Many(v) => v.capacity() * size_of::<u64>(),
        }
    }
}

/// Build `Hist::by_pid` (and index its stamps in `Core::stamp_ver`) only once a file's history
/// exceeds this many versions; demote back to `Lazy` when trimming brings it down to `UNINDEX_AT`.
/// Ordinary files with short histories are already fast to scan directly, so tens of thousands of
/// quiet or steady-state files pay 0 bytes for `stamp_ver` and `by_pid`.
const INDEX_AT: usize = 24;
const UNINDEX_AT: usize = 8;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum IndexState {
    #[default]
    Lazy,
    Active,
    Disabled,
}

/// Per-history metadata shared by all versions of one file:
/// - `late`: latest read of any version after it stopped being current (`true` = lost track / copied).
/// - `path`: current path of this history in `Core.files`, updated on rename so late closes
///   find a renamed file from `Core.old` in O(1) without scanning all files.
/// - `index` / `by_pid`: when `index == Active` (promoted once `q.len() > INDEX_AT`), versions in
///   the deque are strictly sorted by `id`, and `by_pid[up]` holds a sorted superset of version
///   ids read by any `Line` containing `up`.
#[derive(Default)]
struct Hist {
    late: std::cell::Cell<(bool, Option<At>)>,
    warm: std::cell::Cell<bool>,
    path: std::cell::RefCell<PathBuf>,
    index: std::cell::Cell<IndexState>,
    evicted: std::cell::Cell<u32>,
    by_pid: std::cell::RefCell<Option<Box<FastMap<i32, VidList>>>>,
}

impl Hist {
    fn new(p: PathBuf) -> Late {
        std::rc::Rc::new(Hist {
            late: Default::default(),
            warm: Default::default(),
            path: std::cell::RefCell::new(p),
            index: std::cell::Cell::new(IndexState::Lazy),
            evicted: std::cell::Cell::new(0),
            by_pid: std::cell::RefCell::new(None),
        })
    }

    #[inline]
    fn is_active(&self) -> bool { self.index.get() == IndexState::Active }

    fn clear_index(&self, state: IndexState) {
        self.index.set(state);
        self.evicted.set(0);
        *self.by_pid.borrow_mut() = None;
    }

    fn note_read(&self, who: &[i32], vid: u64) {
        if !self.is_active() { return }
        let mut guard = self.by_pid.borrow_mut();
        let map = guard.get_or_insert_with(|| Box::new(FastMap::default()));
        for &up in who {
            match map.get_mut(&up) {
                Some(v) => v.insert(vid),
                None => { map.insert(up, VidList::One(vid)); }
            }
        }
    }

    fn prune_below(&self, min_id: u64) {
        self.evicted.set(0);
        let mut guard = self.by_pid.borrow_mut();
        let Some(map) = guard.as_deref_mut() else { return };
        if map.is_empty() { return }
        map.retain(|_, v| !v.prune_below(min_id));
        if map.capacity() > map.len() * 4 + 32 { map.shrink_to_fit(); }
    }

    fn by_pid_bytes(&self) -> usize {
        let guard = self.by_pid.borrow();
        let Some(map) = guard.as_deref() else { return 0 };
        if map.is_empty() { return 0 }
        size_of::<FastMap<i32, VidList>>()
            + map.capacity() * (size_of::<i32>() + size_of::<VidList>() + 8)
            + map.values().map(VidList::heap_bytes).sum::<usize>()
    }
}

/// Fast non-cryptographic hasher for internal kernel-keyed maps (inodes, pids, stamps).
/// Never used for attacker-controlled strings or paths.
#[derive(Default)]
struct FastHash(u64);

impl std::hash::Hasher for FastHash {
    #[inline]
    fn finish(&self) -> u64 {
        let mut h = self.0;
        h ^= h >> 33;
        h.wrapping_mul(0xff51_afd7_ed55_8ccd)
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let mut h = self.0;
        let mut chunks = bytes.chunks_exact(8);
        for c in chunks.by_ref() {
            h = (h.rotate_left(5) ^ u64::from_le_bytes(c.try_into().unwrap())).wrapping_mul(0x517c_c1b7_2722_0a95);
        }
        for &b in chunks.remainder() {
            h = (h.rotate_left(5) ^ b as u64).wrapping_mul(0x517c_c1b7_2722_0a95);
        }
        self.0 = h;
    }

    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.0 = (self.0.rotate_left(5) ^ i).wrapping_mul(0x517c_c1b7_2722_0a95);
    }

    #[inline]
    fn write_i64(&mut self, i: i64) {
        self.write_u64(i as u64);
    }

    #[inline]
    fn write_i32(&mut self, i: i32) {
        self.write_u64(i as u64);
    }
}

type FastMap<K, V> = HashMap<K, V, std::hash::BuildHasherDefault<FastHash>>;

type Late = std::rc::Rc<Hist>;
type WeakLate = std::rc::Weak<Hist>;

enum StampOwners {
    One(WeakLate, u64, u32),
    Many(Vec<(WeakLate, u64, u32)>),
}

impl StampOwners {
    fn note_read(&self, who: &[i32]) {
        match self {
            StampOwners::One(h, vid, _) => if let Some(h) = h.upgrade() { h.note_read(who, *vid) },
            StampOwners::Many(v) => for (h, vid, _) in v {
                if let Some(h) = h.upgrade() { h.note_read(who, *vid) }
            },
        }
    }

    fn add(&mut self, hist: &Late, vid: u64) {
        let w = std::rc::Rc::downgrade(hist);
        match self {
            StampOwners::One(h, id, c) if h.ptr_eq(&w) && *id == vid => *c += 1,
            StampOwners::One(h, _, _) if h.strong_count() == 0 => *self = StampOwners::One(w, vid, 1),
            StampOwners::One(h, id, c) => {
                let first = (h.clone(), *id, *c);
                *self = StampOwners::Many(vec![first, (w, vid, 1)]);
            }
            StampOwners::Many(v) => {
                if let Some(e) = v.iter_mut().find(|(h, id, _)| h.ptr_eq(&w) && *id == vid) {
                    e.2 += 1;
                } else {
                    v.push((w, vid, 1));
                }
            }
        }
    }

    fn remove(&mut self, hist: &Late, vid: u64) -> bool {
        let w = std::rc::Rc::downgrade(hist);
        match self {
            StampOwners::One(h, id, c) => {
                if h.ptr_eq(&w) && *id == vid { *c = c.saturating_sub(1); *c == 0 } else { h.strong_count() == 0 }
            }
            StampOwners::Many(v) => {
                if let Some(i) = v.iter().position(|(h, id, _)| h.ptr_eq(&w) && *id == vid) {
                    v[i].2 = v[i].2.saturating_sub(1);
                    if v[i].2 == 0 { v.swap_remove(i); }
                }
                v.is_empty()
            }
        }
    }

    fn retain_live(&mut self) -> bool {
        match self {
            StampOwners::One(h, _, _) => h.strong_count() > 0,
            StampOwners::Many(v) => { v.retain(|(h, _, _)| h.strong_count() > 0); !v.is_empty() }
        }
    }
}

fn index_stamp(stamp_ver: &mut FastMap<Stamp, StampOwners>, reads: &FastMap<Stamp, Reads>, stamp: Stamp, hist: &Late, vid: u64) {
    if stamp == (0, 0, 0) || !hist.is_active() { return }
    match stamp_ver.get_mut(&stamp) {
        Some(o) => o.add(hist, vid),
        None => { stamp_ver.insert(stamp, StampOwners::One(std::rc::Rc::downgrade(hist), vid, 1)); }
    }
    if let Some(rs) = reads.get(&stamp) {
        rs.for_each(|r| hist.note_read(&r.0, vid));
    }
}

fn unindex_stamp(stamp_ver: &mut FastMap<Stamp, StampOwners>, stamp: Stamp, hist: &Late, vid: u64) {
    if stamp_ver.is_empty() { return }
    if stamp_ver.get_mut(&stamp).is_some_and(|o| o.remove(hist, vid)) {
        stamp_ver.remove(&stamp);
    }
}

fn unindex_version(v: &Version, stamp_ver: &mut FastMap<Stamp, StampOwners>) {
    if !v.late.is_active() || stamp_ver.is_empty() { return }
    for &s in v.stamps.iter() { unindex_stamp(stamp_ver, s, &v.late, v.id); }
}

fn set_path(q: &History, p: &Path) {
    if let Some(v) = q.back() {
        *v.late.path.borrow_mut() = p.to_path_buf();
        v.late.warm.set(false);
    }
}

fn mark_warm(warm: &mut HashSet<Box<Path>>, q: &History, p: &Path) {
    if q.iter().any(|v| matches!(v.text, Text::Plain(_) | Text::Delta(_, pack::Raw::Pending(_))) || v.hash.get().is_some()) {
        if let Some(v) = q.back() { v.late.warm.set(true); }
        warm.insert(p.into());
    }
}

/// `q[i]` is no longer current. Note how late it was read, whether the prefix `0..=i` is
/// completely consumed by single-thread saves referencing each version's `id`, and send later
/// reads to `late`.
fn retire(
    q: &mut History,
    i: usize,
    reads: &FastMap<Stamp, Reads>,
    old: &mut FastMap<Stamp, (WeakLate, u32)>,
    next_save: Option<(Option<i32>, i32, u64, At, At)>,
) {
    let (mut last, mut total, mut single_pid, mut all_same_pid) = (None::<At>, 0u32, None::<i32>, true);
    for r in q[i].stamps.iter().filter_map(|s| reads.get(s)) {
        last = last.max(r.max_last().map(At::from));
        // With this many readers it is not one thread's file. Don't walk through them all.
        if r.len() > BIG_READERS { total = u32::MAX; continue }
        r.for_each(|x| {
            total = total.saturating_add(x.2.saturating_sub(x.4));
            match (single_pid, x.0.first().copied()) {
                (_, None) => all_same_pid = false,
                (None, Some(p)) => single_pid = Some(p),
                (Some(a), Some(b)) if a != b => all_same_pid = false,
                _ => {}
            }
        });
    }
    q[i].peak = last.max(if i > 0 { q[i - 1].peak } else { None });
    let prev = if i > 0 { q[i - 1].prefix_used } else { Some((0, 0, q[0].born)) };
    q[i].prefix_used = match prev {
        None => None,
        Some(p) if last.is_none() => Some(p),
        Some((pp, pt, pb)) => {
            if let (true, Some(rpid), Some(lt), Some((Some(npid), ntid, nbase, nentered, nbegun))) =
                (all_same_pid && total <= 1, single_pid, last, next_save)
            {
                if ntid != 0 && npid == rpid && nbase == q[i].id && nentered > lt
                    && (pp == 0 || (pp == npid && pt == ntid))
                {
                    let mb = if pp == 0 { nbegun } else { pb.max(nbegun) };
                    Some((npid, ntid, mb))
                } else {
                    None
                }
            } else {
                None
            }
        }
    };
    point(&q[i], old);
}

/// From now on a read of `v` leaves its time in `v.late`.
fn point(v: &Version, old: &mut FastMap<Stamp, (WeakLate, u32)>) {
    let w = std::rc::Rc::downgrade(&v.late);
    for s in v.stamps.iter() {
        let e = old.entry(*s).or_insert_with(|| (w.clone(), 0));
        // Two versions of one history can have had the same stamp: counted, so that it stays
        // until both have gone. One file in two histories: neither can tell what the other missed.
        if e.0.ptr_eq(&w) {
            e.1 += 1;
        } else if let Some(other) = e.0.upgrade() {
            other.late.set((true, None));
            v.late.late.set((true, None));
        } else {
            *e = (w.clone(), 1);
        }
    }
}

/// Nobody's read of `s` is on record any more.
fn unlist(inos: &mut FastMap<u64, Few<Stamp>>, s: &Stamp) {
    let Some(l) = inos.get_mut(&s.0) else { return };
    match l {
        Few::One(_) => { inos.remove(&s.0); }
        Few::Many(v) => {
            v.retain(|x| x != s);
            if v.is_empty() { inos.remove(&s.0); }
        }
    }
}

/// `v` is dropped from its history: the opposite.
fn forget(v: &Version, old: &mut FastMap<Stamp, (WeakLate, u32)>) {
    let w = std::rc::Rc::downgrade(&v.late);
    for s in v.stamps.iter() {
        let Some(e) = old.get_mut(s).filter(|e| e.0.ptr_eq(&w)) else { continue };
        e.1 = e.1.saturating_sub(1);
        if e.1 == 0 { old.remove(s); }
    }
}

/// Two histories were made one: count the bytes again, and note the reads of all but the current.
fn settle(q: &mut History, reads: &FastMap<Stamp, Reads>, old: &mut FastMap<Stamp, (WeakLate, u32)>, stamp_ver: &mut FastMap<Stamp, StampOwners>) {
    let Some(late) = q.back().map(|v| v.late.clone()) else { return };
    q.iter().for_each(|v| { unindex_version(v, stamp_ver); forget(v, old); });
    q.iter().for_each(|v| v.late.clear_index(IndexState::Disabled));
    late.clear_index(IndexState::Disabled);
    // Whichever half lost track, the whole has.
    if q.iter().any(|v| v.late.late.get().0) { late.late.set((true, None)) }
    late.late.set((late.late.get().0, q.iter().map(|v| v.late.late.get().1).max().flatten()));
    let mut upto = 0u32;
    for i in 0..q.len() {
        upto = upto.wrapping_add(q[i].len);
        (q[i].upto, q[i].late) = (upto, late.clone());
        if i + 1 < q.len() { retire(q, i, reads, old, None) }
    }
}

impl Version {
    fn pack_head(&mut self, soon: bool, spill: Option<&Arc<Spill>>, batch: &mut pack::Batch) -> usize {
        let Text::Plain(b) = &self.text else { return 0 };
        let was = b.len();
        self.text = Text::pack_head_batched(b, soon, spill, Some(batch));
        was.saturating_sub(self.text.ram())
    }

    /// How many `lines` it has.
    fn count(&self) -> usize {
        self.hash.get().map_or_else(|| self.count as usize + (self.len > 0 && !self.ends) as usize, |h| h.len())
    }
}

/// The line hashes of version `i`.
fn hashes<'a>(q: &'a History, i: usize, near: &mut Option<(usize, Bytes)>) -> &'a [u64] {
    q[i].hash.get_or_init(|| {
        let h = lines::lines(&text(q, i, near));
        #[cfg(test)]
        assert!(!checked() || q[i].count() == h.len());
        h.into()
    })
}

struct Loose {
    closed: Instant,
    stamp: Stamp,
    body: Bytes,
    who: Line,
    _pin: File,
    tid: i32,
    began: Instant,
    filed: bool,
}

/// Where the merge thread's time goes, and how long a save waits for it (SWARM_PROFILE=1).
/// Written to `metrics` in the state folder once a second. Off: one branch per event.
#[derive(Default)]
pub struct Prof {
    /// Events and nanoseconds by kind: opened, closed, moved, other.
    kinds: [(u64, u64); 4],
    /// Calls and nanoseconds: infer, stat, three, stage, swap, rest of put, log.
    parts: [(u64, u64); 7],
    /// From the close or rename until we were done with it, in quarter powers of two of a microsecond.
    lag: Vec<u64>,
    behind: u64,
    /// The once-a-second sweep: times, nanoseconds, the longest.
    pub sweep: (u64, u64, u64),
    /// The part of `infer` that looks up who read what: bookkeeping, not comparing text.
    seen: std::cell::Cell<(u64, u64)>,
    /// Fast-path vs fallback count in `three()`, deferred/skipped `put()` calls, and batch flush time.
    three_fast: u64,
    three_slow: u64,
    coalesced: u64,
    flush: (u64, u64),
}

const PARTS: [&str; 7] = ["infer", "stat", "three", "stage", "swap", "put_rest", "log"];

impl Prof {
    fn lap(&mut self, k: usize, t: Instant) -> Instant {
        let now = Instant::now();
        self.parts[k].0 += 1;
        self.parts[k].1 += (now - t).as_nanos() as u64;
        now
    }

    fn bucket(us: u64) -> usize {
        if us < 4 { return us as usize }
        let top = 63 - us.leading_zeros() as usize;
        top * 4 + ((us >> (top - 2)) & 3) as usize - 4
    }

    fn edge(b: usize) -> u64 {
        if b < 4 { return b as u64 + 1 }
        let (top, q) = ((b + 4) / 4, (b + 4) % 4);
        (1u64 << top) + ((q as u64 + 1) << (top - 2))
    }

    fn pct(&self, p: f64) -> u64 {
        let n: u64 = self.lag.iter().sum();
        let want = ((n as f64 * p).ceil() as u64).max(1);
        let mut seen = 0;
        self.lag.iter().position(|c| { seen += c; seen >= want }).map_or(0, Prof::edge)
    }

    pub fn event(&mut self, kind: usize, sent: Instant, start: Instant) {
        let now = Instant::now();
        self.kinds[kind].0 += 1;
        self.kinds[kind].1 += (now - start).as_nanos() as u64;
        if kind == 1 || kind == 2 {
            let us = (now - sent).as_micros() as u64;
            if self.lag.is_empty() { self.lag = vec![0; 256] }
            self.lag[Prof::bucket(us).min(255)] += 1;
            self.behind = us;
        }
    }

    fn line(&self) -> String {
        let per = |x: &(u64, u64)| if x.0 == 0 { 0.0 } else { x.1 as f64 / x.0 as f64 / 1000.0 };
        let mut s = format!("merge_p50={}us merge_p99={}us merge_max_bucket={}us behind_now={}us", self.pct(0.5), self.pct(0.99), self.pct(1.0), self.behind);
        for (name, x) in ["opened", "closed", "moved", "other"].iter().zip(&self.kinds) {
            s += &format!(" {name}={}x{:.2}us", x.0, per(x));
        }
        for (name, x) in PARTS.iter().zip(&self.parts) {
            s += &format!(" {name}={}x{:.2}us", x.0, per(x));
        }
        s += &format!(" infer_seen={}x{:.2}us three_fast={} three_slow={} coalesced={} flush={}x{:.0}us", self.seen.get().0, per(&self.seen.get()), self.three_fast, self.three_slow, self.coalesced, self.flush.0, per(&self.flush));
        s + &format!(" sweep={}x{:.0}us sweep_max={}us owner_ns={}", self.sweep.0, per(&(self.sweep.0, self.sweep.1)), self.sweep.2 / 1000, self.kinds.iter().map(|x| x.1).sum::<u64>() + self.flush.1 + self.sweep.1)
    }
}

#[test]
fn lag_buckets() {
    for us in [0, 1, 3, 4, 5, 7, 8, 100, 1000, 123_456, 10_000_000] {
        let b = Prof::bucket(us);
        assert!(us < Prof::edge(b) && (b == 0 || Prof::edge(b - 1) <= us), "{us} {b}");
    }
}

/// Pending deferred put within a batch: `(body, base_id, why, version_id)`.
type PendingPut = (Bytes, u64, Why, u64);
/// Failed put waiting for retry in `sweep()`: `(body, base_id, why, version_id, attempts)`.
type RetryPut = (Bytes, u64, Why, u64, u8);
const MAX_PUT_RETRIES: u8 = 5;

/// Per-process tracking keyed by main PID (`who[0]`).
/// Tracks:
/// - `first_tid` / `multi`: whether a process has ever saved from multiple threads; live
///   multi-thread processes are never evicted by short-lived single-threaded tools, and unknown
///   PIDs default to `multi` so eviction or PID reuse can never mark a pool's reads as consumed.
/// - `certain`: saves where `best` had exactly one unused read and no older version had any.
struct ProcInfo {
    first_tid: i32,
    multi: bool,
    last_seen: Instant,
    certain: u32,
    /// True once content has proven this process saved from an older base while holding a newer
    /// read (disjoint-hunk evidence in `record_slow`), indicating concurrent agents that save
    /// without re-reading head.
    saves_behind: bool,
    /// Saves made from a version it read within `REREAD`, while it did not open the file for
    /// anything else, since the last save that was not. And whether there was such a save.
    rereads: u32,
    slow: bool,
}

impl ProcInfo {
    fn new(first_tid: i32, multi: bool, now: Instant) -> Self {
        Self {
            first_tid,
            multi,
            last_seen: now,
            certain: 0,
            saves_behind: false,
            rereads: 0,
            slow: false,
        }
    }

    /// It always reads a file again right before it saves, as far as we have seen. In a crowd
    /// (not `alone`) any peer's read can come right before a save, so that takes more proof.
    fn rereads(&self, alone: bool) -> bool {
        self.rereads >= if alone && !self.slow { 1 } else { 8 }
    }

    /// A save made from a version with exactly one unused read, and no older one with any.
    fn record_certain(&mut self, now: Instant) {
        self.last_seen = now;
        self.certain = self.certain.saturating_add(1);
    }

    /// Changes in fewer places compared with an older version than with the newest it read: this
    /// process holds versions while it reads newer ones, and saves from them.
    fn record_slow(&mut self, now: Instant) {
        self.last_seen = now;
        self.saves_behind = true;
    }
}

pub struct Core {
    pub prof: Option<Box<Prof>>,
    stats: Option<stats::Stats>,
    root: PathBuf,
    root_fd: File,
    root_dev: u64,
    owner: (u32, u32),
    staging: PathBuf,
    staging_fd: Arc<File>,
    new_fd: File,
    /// Flushed whenever the merge thread has nothing waiting, so a busy one writes it in blocks.
    pub log: std::io::BufWriter<File>,
    /// The group that watches the tree. The gate thread replaces it under load.
    fan: Arc<AtomicI32>,
    shards: Arc<Vec<AtomicI32>>,
    swapped: Arc<Swapped>,
    ino: RawFd,
    watches: Arc<Mutex<HashMap<i32, PathBuf>>>,
    held: Held,
    files: HashMap<PathBuf, History>, // back() is current
    /// Where old versions go. None: they stay in memory.
    spill: Option<Arc<Spill>>,
    /// Merge-thread local batch of background jobs for the `"old"` thread.
    batch: pack::Batch,
    /// Never pack, to compare with. And every version pushed: number, base, text.
    #[cfg(test)]
    pub plain: bool,
    /// Bytes that lay in memory for a while and were packed since the allocator last gave memory back to the system, and when it did.
    freed: usize,
    returned: Instant,
    #[cfg(test)]
    pub pushed: Vec<(u64, u64, Bytes)>,
    /// Each line of processes once, however many versions it read or wrote.
    lines: std::collections::HashSet<Line>,
    /// Most recent `Line` returned by `same()`, avoiding a hash lookup on repeated events.
    last_who: Line,
    /// Files with versions that are not packed yet.
    warm: HashSet<Box<Path>>,
    /// More than this: leave out those no longer in use.
    lines_most: usize,
    /// Who has been let in to each version: (who, last time, times).
    reads: FastMap<Stamp, Reads>,
    /// When the save at hand was last written to, if its file says so and it can be true.
    wrote: Option<Instant>,
    /// So many bytes of line hashes of old versions may still be kept until the next sweep.
    hash_room: std::cell::Cell<usize>,
    /// For the profile: what we last weighed, and of that the texts, their line hashes, and who read what.
    parts: [usize; 4],
    /// The keys of `reads` by inode. `infer` asks what was read of one file, and there can be a million reads.
    read_inos: FastMap<u64, Few<Stamp>>,
    trace: Option<File>,
    t0: Instant,
    ids: u64,
    /// Contents already dealt with, and as which file.
    done: FastMap<Stamp, (At, Box<Path>)>,
    displaced: FastMap<u64, (Instant, String, PathBuf, bool)>,
    moved: HashMap<PathBuf, (Instant, PathBuf)>,
    /// Files that programs had read before they were moved: old name -> when, and where to. Somebody
    /// may still save what they read, as long as we keep what they read.
    left_for: HashMap<PathBuf, (Instant, PathBuf)>,
    /// Reads under a name we did not know yet, or just after a move: when, who, which name.
    /// News of the move itself comes another way, and can be later.
    named: VecDeque<(Instant, i32, PathBuf)>,
    last_move: Instant,
    /// Where a file went that we neither held nor had heard of. News of its close may still come.
    went: HashMap<PathBuf, (Instant, PathBuf, u32)>,
    /// Deleted, or set aside. Many tools save by making the file again, so the history
    /// waits a while for that.
    gone: HashMap<PathBuf, Instant>,
    /// Swaps we made whose events (arrived, left) have not come back yet.
    pub swaps: HashMap<PathBuf, u32>,
    pub left: HashMap<PathBuf, u32>,
    /// Renamed into place before we heard its writer close it: inode -> where.
    /// The open file keeps the number from being reused (ext4 does so at once).
    awaited: FastMap<u64, (Instant, PathBuf, File, Instant)>,
    /// New files as their writer left them, by inode. A save by rename uses
    /// this, not the file: a peer may already be writing over it.
    loose: FastMap<u64, Loose>,
    /// Unfiled entries in `loose`, ordered by close time per process, for O(1) ordering checks.
    loose_wait: HashMap<Line, BTreeSet<(Instant, u64)>>,
    /// When the event being handled happened, not when we got to it.
    pub now: Instant,
    /// The thread that made the save being handled.
    tid: i32,
    /// When the event being handled happened. The two kinds come by separate ways, so this
    /// can lie before `now`.
    pub at: Instant,
    debug: bool,
    /// Record only: never change a file.
    watch: bool,
    seq_start: u64,
    seq: u64,
    /// How long old versions are kept: KEEP, or less when memory runs short.
    keep: Duration,
    /// Whose save is being merged.
    saver: Line,
    /// Per-process saving thread tracking keyed by main PID (`who[0]`).
    procs: HashMap<i32, ProcInfo>,
    /// What each process opened to read in the last moments (`LOOKS`), oldest first.
    looks: HashMap<i32, VecDeque<(Stamp, Instant)>>,
    /// When we last dropped the processes that opened nothing lately.
    looks_swept: Instant,
    /// When programs last had to queue for us in numbers. Their reads are old because
    /// we were slow, so the clock on them starts here.
    jam: Instant,
    /// Until when we do not trust how long before a save something was read, after we ran 100 ms behind.
    lag_until: Option<Instant>,
    /// When the writer of the save in hand opened its file, so after it had read.
    began: Instant,
    /// When the save at hand was let in, if it wrote in place.
    entered: Option<Instant>,
    /// The version the file held when the writer of this save was let in, if it wrote in place.
    opened: Option<Stamp>,
    /// What that open was for: `APPENDS`, `EMPTIES`. 0 when we do not know.
    open: u8,
    /// Mode of the save at hand (normal, shared/overlapped close, or mid-open snapshot).
    close_mode: CloseMode,
    /// Max FDs pinned in `loose` or `awaited`.
    pub fd_cap: usize,
    /// Bytes of versions added since all history was last added up, and when that was.
    grown: usize,
    weighed: Instant,
    /// When reads were last looked through for old ones.
    aged: Instant,
    /// Processes that have ended, and when we first saw that.
    ended: HashMap<i32, Instant>,
    there: fn(i32) -> bool,
    fold_all: bool,
    /// Every version that is no longer current, by the files that held it: see `Version::late`.
    old: FastMap<Stamp, (WeakLate, u32)>,
    /// For every process, a time before which it has read nothing that is on record: when we
    /// first heard of it. `infer` need not look for its reads among versions last read before.
    /// Then how many there were when the list was last made anew.
    born: FastMap<i32, Instant>,
    known: usize,
    /// Live version stamps -> owning `(hist, version_id, refcount)` for O(1) per-history pid indexing.
    stamp_ver: FastMap<Stamp, StampOwners>,
    /// Optional bounded background thread to unlink expired displaced staging files off the merge thread.
    unlinker: Option<SyncSender<Vec<String>>>,
    /// Merged heads deferred within an already-queued batch of events (always empty outside `handle_batch`).
    pending_puts: HashMap<PathBuf, PendingPut>,
    /// Puts that failed (`PUT-FAILED`) and will be retried in `sweep()`, or saved as conflicts.
    retry_puts: HashMap<PathBuf, RetryPut>,
    /// Remaining save events per target path in the current batch (empty for single-event batches).
    batch_saves: HashMap<PathBuf, usize>,
    /// Maximum wall time merged heads may stay deferred in memory before flushing.
    batch_ms: Duration,
}

fn ago(now: Instant, t: impl Into<Instant>) -> Duration {
    now.saturating_duration_since(t.into())
}

impl Core {
    #[cfg(test)]
    pub fn current(&self, p: &Path) -> Bytes { self.head(p) }
    #[cfg(test)]
    pub fn knows(&self, p: &Path) -> bool { self.files.contains_key(p) }
    /// For debugging a failed run: the last versions of a file.
    #[cfg(test)]
    pub fn show(&self, p: &Path) {
        for v in self.files[p].iter().rev().take(12) { eprintln!("--- version {} by {:?}\n{}", v.id, v.by, v.plain) }
    }

    /// Read every version back: `text` compares each with what it was. How many are packed?
    #[cfg(test)]
    pub fn check(&self) -> usize {
        self.files.values().map(|q| {
            let mut near = None;
            (0..q.len()).rev().for_each(|i| { (text(q, i, &mut near), body(q, i)); });
            q.iter().filter(|v| !matches!(v.text, Text::Plain(_))).count()
        }).sum()
    }

    /// How many versions lie in memory as they are.
    #[cfg(test)]
    pub fn unpacked(&self) -> usize { self.files.values().flatten().filter(|v| matches!(v.text, Text::Plain(_))).count() }

    /// The disk loses the current text of `p`, or that of the oldest version.
    #[cfg(test)]
    pub fn lose(&mut self, p: &Path, current: bool) {
        let q = self.files.get_mut(p).unwrap();
        let v = if current { q.back_mut() } else { q.front_mut() }.unwrap();
        v.text = Text::pack(&v.plain, None, false, self.spill.as_ref()).unwrap();
        v.text.slot().unwrap().spoil();
    }

    /// Corrupt every version of `p` that currently lives on the spill disk.
    #[cfg(test)]
    pub fn spoil_disk(&mut self, p: &Path) {
        if let Some(sp) = &self.spill { sp.flush(&mut self.batch); }
        let q = self.files.get_mut(p).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while q.iter().any(|v| v.text.pending().is_some_and(|c| !c.is_done())) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        for v in q.iter_mut() {
            v.text.settle();
            if let Some(s) = v.text.slot() { s.spoil_now(); }
        }
    }

    /// The current head handle of `p`, if it is held in `Raw::Mem`.
    #[cfg(test)]
    pub fn head_of(&self, p: &Path) -> Option<Arc<pack::Head>> {
        self.files.get(p)?.back()?.text.head().cloned()
    }

    /// Replace `Core`'s spill with a dead-thread spill (for testing dead-`"old"`-thread fallback).
    #[cfg(test)]
    pub fn kill_old_thread(&mut self) {
        if let Some(sp) = &self.spill { sp.flush(&mut self.batch); }
        self.spill = pack::Spill::dead_for_test(&self.staging_fd);
    }

    /// Install a `Raw::Pending` delta cell on version `idx` of `p` without sending it to `"old"`,
    /// so tests can drive `finish_with_pause` deterministically.
    #[cfg(test)]
    pub fn make_pending(&mut self, p: &Path, idx: usize) -> Option<(Arc<pack::DeltaCell>, Bytes)> {
        let q = self.files.get_mut(p)?;
        let next = read_text(q, idx + 1, &mut None)?;
        let old = read_text(q, idx, &mut None)?;
        let sum_old = pack::sum(old.as_bytes());
        let old_len = q[idx].len as usize;
        let (t, cell) = Text::make_pending_for_test(Text::Plain(old), old_len, sum_old);
        q[idx].text = t;
        if !q.back().unwrap().late.warm.replace(true) { self.warm.insert(p.into()); }
        Some((cell, next))
    }

    #[cfg(test)]
    pub fn set_pending_cap(&self, cap: usize) {
        if let Some(sp) = &self.spill { sp.pending_cap.store(cap, Ordering::Relaxed); }
    }

    #[cfg(test)]
    pub fn pending_count(&self, p: &Path) -> usize {
        self.files.get(p).map_or(0, |q| q.iter().filter(|v| v.text.pending().is_some()).count())
    }

    #[cfg(test)]
    pub fn by_pid_enabled(&self, p: &Path) -> bool {
        self.files.get(p).and_then(|q| q.back()).is_some_and(|v| v.late.index.get() != IndexState::Disabled)
    }

    #[cfg(test)]
    pub fn by_pid_active(&self, p: &Path) -> bool {
        self.files.get(p).and_then(|q| q.back()).is_some_and(|v| v.late.is_active())
    }

    /// The most versions to unpack for one.
    #[cfg(test)]
    pub fn longest(&self) -> usize {
        self.files.values().flat_map(|q| q.iter().scan(0, |n, v| { *n = if matches!(v.text, Text::Delta(..)) { *n + 1 } else { 0 }; Some(*n) })).max().unwrap_or(0)
    }

    /// The current text of `p` must be there, or we would put back an older one. If a disk slot
    /// failed while `p` still holds that version on disk, read it back first; otherwise forget
    /// unreadable tail versions. Returns the current text if the file still has one.
    fn mend(&mut self, p: &Path) -> Option<Bytes> {
        let q = self.files.get_mut(p)?;
        if let Some(b) = q.back().and_then(|_| read_text(q, q.len() - 1, &mut None)) {
            return Some(b);
        }
        if q.back().is_some() {
            if let Some((s, b)) = open_regular(self.root_fd.as_raw_fd(), self.root_dev, &self.root, p).and_then(|f| slurp(&f)) {
                let last = q.back_mut().unwrap();
                if last.stamps.contains(&s) || last.len as usize == b.len() && last.text.whole_sum() == Some(pack::sum(b.as_bytes())) {
                    last.text = Text::Plain(b.clone());
                    if let Some(sp) = &self.spill { sp.lost.store(0, Ordering::Relaxed); }
                    self.note("recovered", p, "current text from disk");
                    return Some(b);
                }
            }
        }
        let was = q.len();
        let mut head = None;
        while q.back().is_some() {
            if let Some(b) = read_text(q, q.len() - 1, &mut None) { head = Some(b); break; }
            let x = q.pop_back().unwrap();
            forget(&x, &mut self.old);
            unindex_version(&x, &mut self.stamp_ver);
        }
        if let Some(b) = q.back_mut() { b.retired = None }
        let lost = was - q.len();
        if head.is_none() {
            self.files.remove(p);
            self.note("LOST", p, &format!("unreadable head ({lost} versions); history dropped"));
            eprintln!("swarmd: LOST unreadable head for {} ({lost} versions); history dropped", p.display());
            #[cfg(any(test, feature = "checked"))]
            LOST_UNREADABLE_HEAD.fetch_add(1, Ordering::Relaxed);
        }
        if lost > 0 {
            if let Some(s) = &self.spill { s.lost.store(0, Ordering::Relaxed); }
            self.note("unreadable", p, &format!("{lost} versions, the current one too"));
            use std::io::Write;
            self.log.flush().ok();
        }
        head
    }

    /// The current text of a file.
    #[cfg(test)]
    fn head(&self, p: &Path) -> Bytes {
        let q = &self.files[p];
        body(q, q.len() - 1)
    }

    pub fn new(root: PathBuf, staging: PathBuf, tree: Tree, log: File, trace: Option<File>, fan: Arc<AtomicI32>, ino: RawFd, watches: Arc<Mutex<HashMap<i32, PathBuf>>>, held: Held) -> Core {
        let t0 = Instant::now();
        let seq_start = std::process::id() as u64 * 1_000_000;
        Core {
            prof: std::env::var_os("SWARM_PROFILE").map(|_| Box::default()),
            stats: None,
            spill: Spill::new(&tree.staging_fd),
            batch: pack::Batch::default(),
            #[cfg(test)]
            plain: false,
            freed: 0,
            returned: t0,
            #[cfg(test)]
            pushed: vec![],
            root, root_fd: tree.root_fd, root_dev: tree.root_dev, owner: tree.owner, staging, staging_fd: tree.staging_fd, new_fd: tree.new_fd, log: std::io::BufWriter::new(log), trace, fan, shards: Arc::new(vec![]), swapped: Default::default(), ino, watches, held,
            files: HashMap::new(), lines: Default::default(), last_who: Arc::new([]), lines_most: 1000, warm: Default::default(), reads: FastMap::default(), read_inos: FastMap::default(), wrote: None, hash_room: std::cell::Cell::new(HASHES), parts: [0; 4], t0, ids: 0, done: FastMap::default(), displaced: FastMap::default(), moved: HashMap::new(), left_for: HashMap::new(), named: VecDeque::new(), last_move: t0, went: HashMap::new(), gone: HashMap::new(), swaps: HashMap::new(), left: HashMap::new(), awaited: FastMap::default(), now: t0, tid: 0, at: t0, loose: FastMap::default(), loose_wait: HashMap::new(), debug: std::env::var_os("SWARM_DEBUG").is_some(), watch: std::env::var_os("SWARM_WATCH").is_some(), seq_start, seq: seq_start, procs: HashMap::new(), looks: HashMap::new(), looks_swept: Instant::now(), jam: t0, lag_until: None, began: t0, entered: None, opened: None, open: 0, close_mode: CloseMode::Normal, saver: Arc::new([]), keep: KEEP, fd_cap: fd_budget(), grown: 0, weighed: t0, aged: t0, ended: HashMap::new(), there: |pid| unsafe { libc::kill(pid, 0) } == 0, fold_all: false, old: FastMap::default(), born: FastMap::default(), known: 0, stamp_ver: FastMap::default(), unlinker: None, pending_puts: HashMap::new(), retry_puts: HashMap::new(), batch_saves: HashMap::new(), batch_ms: env_ms("SWARM_BATCH_MS", 50),
        }
    }

    /// Current wall clock (or simulated `self.now` in tests), used to measure how far behind
    /// `Core` is relative to `self.began` before merging a backlog save.
    fn wall_now(&self) -> Instant {
        #[cfg(not(test))]
        { self.now.max(Instant::now()) }
        #[cfg(test)]
        { self.now }
    }

    /// Record how far behind the daemon/queue is on the save being merged (`wall_now - self.began`).
    /// Updates `self.jam` (> 50 ms, matching `put()`) and `self.lag_until` (>= 100 ms -> 10 s hold)
    /// before the first save of a backlog or pool queue is merged.
    fn record_lag(&mut self, behind: Duration) {
        let wnow = self.wall_now();
        if behind > Duration::from_millis(50) {
            self.jam = self.jam.max(wnow);
        }
        if behind >= Duration::from_millis(100) {
            let until = wnow + Duration::from_secs(10);
            self.lag_until = Some(self.lag_until.map_or(until, |u| u.max(until)));
        }
    }

    fn daemon_behind(&self) -> bool {
        self.lag_until.is_some_and(|u| self.wall_now() < u)
    }

    /// How long ago, leaving out the time programs were stuck waiting for us.
    fn age(&self, t: impl Into<Instant>) -> Duration {
        ago(self.now, t.into().max(self.jam))
    }

    fn note(&mut self, kind: &str, p: &Path, extra: &str) {
        use std::io::Write;
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs_f64();
        let path = p.strip_prefix(&self.root).unwrap_or(p);
        if let Some(stats) = &mut self.stats { stats.note(t as i64, kind, path); }
        let t0 = self.prof.as_ref().map(|_| Instant::now());
        writeln!(self.log, "{t:.4} {kind} {} {extra}", path.display()).ok();
        if matches!(kind, "CONFLICT" | "LOST" | "ignored-empty" | "PUT-FAILED" | "NOT-WATCHED" | "LEFTOVER") {
            self.log.flush().ok();
        }
        if let (Some(pr), Some(t0)) = (&mut self.prof, t0) { pr.lap(6, t0); }
    }

    pub fn adopt(&mut self, d: &Path) {
        let Some(c) = cpath(d) else { return };
        let dir_fd = if d == self.root {
            unsafe { libc::fcntl(self.root_fd.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 0) }
        } else {
            let Some((parent, name)) = parent_of(self.root_fd.as_raw_fd(), self.root_dev, &self.root, d) else { return };
            unsafe { libc::openat(parent.as_raw_fd(), name.as_ptr(), libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC) }
        };
        if dir_fd < 0 { return }
        let dir_file = unsafe { File::from_raw_fd(dir_fd) };
        if !dir_file.metadata().is_ok_and(|m| m.is_dir() && m.dev() == self.root_dev) { return }
        let wd = unsafe { libc::inotify_add_watch(self.ino, c.as_ptr(), libc::IN_MOVED_FROM | libc::IN_MOVED_TO | libc::IN_CREATE | libc::IN_DELETE | libc::IN_ONLYDIR | libc::IN_DONT_FOLLOW) };
        if wd < 0 {
            // Gone already is fine. Anything else (the limit in fs.inotify.max_user_watches)
            // leaves a folder where edits can be lost, so say it loudly.
            let why = std::io::Error::last_os_error();
            if why.raw_os_error() != Some(libc::ENOENT) {
                eprintln!("swarmd: NOT WATCHING {}: {why}", d.display());
                self.note("NOT-WATCHED", d, &why.to_string());
            }
            return;
        }
        self.watches.lock().unwrap().insert(wd, d.to_path_buf());
        // After the insert above: a group made meanwhile takes its list from there.
        watch_fd(self.fan.load(Ordering::SeqCst), dir_file.as_raw_fd());
        for e in fs::read_dir(d).into_iter().flatten().flatten() {
            let (p, Ok(t)) = (e.path(), e.file_type()) else { continue };
            if t.is_dir() {
                if !skipped(&p) { self.adopt(&p) }
            } else if t.is_file() && (self.gone.remove(&p).is_some() || !self.files.contains_key(&p)) {
                let Some(nc) = CString::new(e.file_name().as_bytes()).ok() else { continue };
                let fd = unsafe { libc::openat(dir_file.as_raw_fd(), nc.as_ptr(), libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC) };
                if fd < 0 { continue }
                let f = unsafe { File::from_raw_fd(fd) };
                if let Some((s, b)) = f.metadata().ok().filter(|m| m.is_file() && m.dev() == self.root_dev).and_then(|_| slurp(&f)) {
                    if self.files.len() < 16_384 {
                        shard_mark(self.fan.load(Ordering::SeqCst), &self.shards, f.as_raw_fd(), std::ptr::null(), s.0);
                    }
                    self.dealt(s, &p);
                    self.push(&p, b, s, Arc::new([]), 0, Why::Found);
                }
            }
        }
    }

    /// Stop watching a folder: it left the tree or is now one we skip.
    fn forget(&mut self, d: &Path) {
        if !self.shards.is_empty() {
            for (p, q) in &self.files {
                if !p.starts_with(d) { continue }
                if let Some(s) = q.back().and_then(|v| v.stamps.last()) {
                    let own = self.shards[s.0 as usize % self.shards.len()].load(Ordering::SeqCst);
                    if own >= 0 {
                        if let Some(c) = cpath(p) {
                            unsafe { libc::fanotify_mark(own, libc::FAN_MARK_REMOVE | libc::FAN_MARK_DONT_FOLLOW, EVENTS, libc::AT_FDCWD, c.as_ptr()) };
                        }
                    }
                }
            }
        }
        self.files.retain(|p, _| !p.starts_with(d));
        self.retry_puts.retain(|p, _| !p.starts_with(d));
        let fan = self.fan.load(Ordering::SeqCst);
        self.watches.lock().unwrap().retain(|&wd, p| {
            if !p.starts_with(d) { return true }
            unsafe {
                libc::inotify_rm_watch(self.ino, wd);
                if let Some(c) = cpath(p) {
                    libc::fanotify_mark(fan, libc::FAN_MARK_REMOVE | libc::FAN_MARK_DONT_FOLLOW, EVENTS | libc::FAN_EVENT_ON_CHILD, libc::AT_FDCWD, c.as_ptr());
                }
            }
            false
        });
    }

    #[cfg(test)]
    pub fn found(&mut self, p: &Path) {
        if let Some(f) = open_regular(self.root_fd.as_raw_fd(), self.root_dev, &self.root, p) {
            if let Some((s, b)) = slurp(&f) {
                if self.files.len() < 16_384 {
                    shard_mark(self.fan.load(Ordering::SeqCst), &self.shards, f.as_raw_fd(), std::ptr::null(), s.0);
                }
                self.dealt(s, p);
                self.push(p, b, s, Arc::new([]), 0, Why::Found);
            }
        }
    }

    /// This content is dealt with, as this file. Was it already?
    fn dealt(&mut self, s: Stamp, p: &Path) -> bool {
        self.done.insert(s, (self.now.into(), p.into())).is_some_and(|x| *x.1 == *p)
    }

    /// The one copy we keep of this.
    /// A long run starts thousands of type checks, and each reads every file. Once a command is
    /// gone, only what it tells about those who started it still counts, so keep it once for them.
    fn fold_ended(&mut self) {
        let many = self.reads.values().map(|v| if let Reads::Big(b) = v { b.len() } else { 0 }).sum::<usize>();
        if many < FOLD_AT && !self.fold_all { return }
        let at = self.at;
        // Someone it started can outlive it, and still asks about it.
        let (mut ended, mut needed) = (HashSet::new(), HashSet::new());
        for w in &self.lines {
            let Some(&pid) = w.first() else { continue };
            let there = pid != ENDED && !ended.contains(&pid) && (self.there)(pid);
            if there { needed.extend(w[1..].iter().copied()) } else { ended.insert(pid); }
        }
        // Parents that never read anything themselves have no line of their own.
        for w in &self.lines { for &pid in w.iter().skip(1) { if !needed.contains(&pid) && !ended.contains(&pid) && !(self.there)(pid) { ended.insert(pid); } } }
        self.ended.retain(|pid, _| ended.contains(pid) && !needed.contains(pid));
        for pid in ended { if !needed.contains(&pid) { self.ended.entry(pid).or_insert(at); } }
        let long = |pid: &i32| *pid == ENDED || self.ended.get(pid).is_some_and(|t| ago(at, *t) >= LONG_GONE);
        let mut known: HashMap<Line, Option<Line>> = HashMap::new();
        let lines = &mut self.lines;
        let mut left = |w: &Line| known.entry(w.clone()).or_insert_with(|| {
            let k = w.iter().take_while(|pid| long(pid)).count();
            if k == 0 || (k == 1 && w[0] == ENDED) { return None }
            let to: Line = std::iter::once(ENDED).chain(w[k..].iter().copied()).collect();
            Some(lines.get(&*to).cloned().unwrap_or_else(|| { lines.insert(to.clone()); to }))
        }).clone();
        let cut = At::before(at, LONG_GONE);
        for v in self.reads.values_mut() { if let Reads::Big(b) = v { b.fold(cut, &mut left) } }
    }

    /// Fold however few reads there are. `there` says which processes still run.
    #[cfg(test)]
    pub fn always_fold(&mut self, there: fn(i32) -> bool) { (self.there, self.fold_all) = (there, true) }

    /// How many reads are on record.
    #[cfg(test)]
    pub fn readers(&self) -> usize { self.reads.values().map(Reads::len).sum() }

    fn same(&mut self, who: Line) -> Line {
        if *self.last_who == *who { return self.last_who.clone() }
        let w = if let Some(w) = self.lines.get(&*who) {
            w.clone()
        } else {
            // Not `who` itself. The gate thread made it, in memory that also holds what it read for
            // events, and one small thing left behind there keeps a whole page.
            let w: Line = (&*who).into();
            self.lines.insert(w.clone());
            w
        };
        self.last_who = w.clone();
        w
    }

    fn prune_procs(&mut self, keep_pid: i32) {
        if self.procs.len() <= 20_000 { return }
        let (now, keep) = (self.now, self.keep);
        // 1. Drop expired entries and dead OS processes first.
        self.procs.retain(|&pid, info| {
            if pid == keep_pid { return true }
            if ago(now, info.last_seen) > keep { return false }
            #[cfg(not(test))]
            if !Path::new(&format!("/proc/{pid}")).exists() { return false }
            true
        });
        if self.procs.len() <= 20_000 { return }
        // 2. Evict oldest single-threaded entries before ever touching live multi-thread pools.
        let mut single: Vec<(Instant, i32)> = self.procs.iter()
            .filter(|&(&pid, info)| pid != keep_pid && !info.multi)
            .map(|(&pid, info)| (info.last_seen, pid))
            .collect();
        single.sort_unstable_by_key(|x| x.0);
        let over = self.procs.len().saturating_sub(15_000);
        for (_, pid) in single.into_iter().take(over) {
            self.procs.remove(&pid);
        }
        if self.procs.len() <= 20_000 { return }
        let mut rest: Vec<(Instant, i32)> = self.procs.iter()
            .filter(|&(&pid, _)| pid != keep_pid)
            .map(|(&pid, info)| (info.last_seen, pid))
            .collect();
        rest.sort_unstable_by_key(|x| x.0);
        let over = self.procs.len().saturating_sub(15_000);
        for (_, pid) in rest.into_iter().take(over) {
            self.procs.remove(&pid);
        }
    }

    #[cfg(test)]
    pub fn note_proc_tid(&mut self, pid: i32, tid: i32) {
        self.note_proc_tid_for(pid, tid, None);
    }

    #[cfg(test)]
    pub fn head_id(&self, p: &Path) -> u64 {
        self.files.get(p).and_then(|q| q.back()).map_or(0, |v| v.id)
    }

    #[cfg(test)]
    pub fn last_saved_base(&self, p: &Path) -> u64 {
        self.files.get(p).and_then(|q| q.iter().rev().find(|v| v.base != 0)).map_or(0, |v| v.base)
    }

    #[cfg(test)]
    pub fn has_behind_evidence(&self, pid: i32) -> bool {
        self.procs.get(&pid).is_some_and(|e| e.saves_behind || e.certain > 0)
    }

    fn note_proc_tid_for(&mut self, pid: i32, tid: i32, p: Option<&Path>) {
        if tid == 0 { return }
        if self.procs.len() > 20_000 && !self.procs.contains_key(&pid) {
            self.prune_procs(pid);
        }
        let now = self.now;
        let seen_other_tid = || p.and_then(|p| self.files.get(p))
            .is_some_and(|q| q.iter().any(|v| v.by.first() == Some(&pid) && v.tid != 0 && v.tid != tid));
        self.procs.entry(pid)
            .and_modify(|e| {
                e.last_seen = now;
                if e.first_tid != tid { e.multi = true; }
            })
            .or_insert_with(|| ProcInfo::new(tid, seen_other_tid(), now));
    }

    fn push(&mut self, p: &Path, body: Bytes, stamp: Stamp, by: Line, base: u64, why: Why) {
        self.ids += 1;
        #[cfg(test)]
        if checked() { self.pushed.push((self.ids, base, body.clone())); }
        let by = self.same(by);
        if let Some(f) = &mut self.trace {
            use std::io::Write;
            let why = match why { Why::Found => "found", Why::Saved => "saved", Why::Merged => "merged", Why::Both => "both", Why::Clash => "clash" };
            writeln!(f, r#"{{"t":{:.4},"file":{},"id":{},"base":{base},"why":"{why}","by":{:?},"stamp":{:?},"body":{}}}"#,
                self.t0.elapsed().as_secs_f64(), quote(&p.strip_prefix(&self.root).unwrap_or(p).to_string_lossy()), self.ids, by, [stamp.0 as i64, stamp.1.div_euclid(1_000_000_000), stamp.1.rem_euclid(1_000_000_000), stamp.2 as i64], quote(&body)).ok();
        }
        if let Some(&pid) = by.first() {
            self.note_proc_tid_for(pid, self.tid, Some(p));
        }
        let q = if let Some(q) = self.files.get_mut(p) {
            q
        } else {
            self.files.entry(p.to_path_buf()).or_insert_with(|| VecDeque::with_capacity(1))
        };
        let now = self.now;
        // Grow modestly (idle files stay at 1; active files grow by 25%, min 4, avoiding per-save reallocs).
        if q.len() == q.capacity() { q.reserve_exact((q.len() / 4).max(if q.len() >= 4 { 4 } else { 1 })) }
        // Most files are saved now and then, and their texts need not stay in memory at all. Keep
        // them where this is the third version in a moment (a save that is merged makes two), and
        // for a new file, which is mostly about to be renamed.
        let quiet = match q.len() { 0 => matches!(why, Why::Found), 1 => true, n => ago(now, q[n - 2].born) > WARM };
        if let Some(b) = q.back_mut() {
            b.retired = Some(now.into());
            let next_save = matches!(why, Why::Saved).then(|| (by.first().copied(), self.tid, base, self.entered.unwrap_or(self.began).into(), self.began.into()));
            retire(q, q.len() - 1, &self.reads, &mut self.old, next_save);
        }
        let (upto, late) = q.back().map_or_else(
            || (0, Hist::new(p.to_path_buf())),
            |b| (b.upto, b.late.clone()),
        );
        let saved_base = if matches!(why, Why::Saved) { base } else { 0 };
        let stamps = if stamp == (0, 0, 0) { Few::empty() } else { Few::One([stamp]) };
        index_stamp(&mut self.stamp_ver, &self.reads, stamp, &late, self.ids);
        q.push_back(Version { id: self.ids, published: false, found: matches!(why, Why::Found), snapshot: false, hash: OnceCell::new(), upto: upto.wrapping_add(body.len() as u32), peak: None, late, len: body.len() as u32, count: count_newlines(body.as_bytes()), ends: body.ends_with('\n'), #[cfg(test)] plain: if checked() { body.clone() } else { Bytes::from("") }, text: Text::Plain(body), stamps, by, born: now.into(), begun: self.began.into(), entered: self.entered.unwrap_or(self.began).into(), tid: self.tid, retired: None, base: saved_base, prefix_used: None });
        #[cfg(test)]
        let quiet = quiet && !self.plain;
        if quiet {
            let n = q.len();
            if n > 1 { pack_one(q, n - 2, self.spill.as_ref(), &mut self.batch); }
            pack_one(q, n - 1, self.spill.as_ref(), &mut self.batch);
            if n > 1 && matches!(q[n - 2].text, Text::Delta(_, pack::Raw::Pending(_))) && !q[n - 1].late.warm.replace(true) {
                self.warm.insert(p.into());
            }
        } else {
            let back = q.back().unwrap();
            self.grown = self.grown.saturating_add(back.len as usize);
            if !back.late.warm.replace(true) { self.warm.insert(p.into()); }
        }
        // Keep whatever could still be somebody's starting point. The running count saves
        // adding up a long history at every save.
        let mut bytes = (q[q.len() - 1].upto.wrapping_sub(q[0].upto).wrapping_add(q[0].len)) as usize;
        #[cfg(any(test, feature = "checked"))]
        if checked() {
            let long = q.iter().map(|v| v.len as usize).sum::<usize>();
            count(&self.log, 4);
            if bytes != long { differ(&self.log, &self.root, "bytes", p, &bytes, &long) }
            bytes = long;
        }
        let mut popped = 0u32;
        while q.len() > 8 && (q.len() > 8192 || q[0].retired.is_some_and(|t| ago(self.now, t) > self.keep)) || q.len() > 3 && bytes > HISTORY {
            let x = q.pop_front().unwrap();
            forget(&x, &mut self.old);
            unindex_version(&x, &mut self.stamp_ver);
            bytes -= x.len as usize;
            popped += 1;
        }
        if popped > 0 {
            if let Some(first) = q.front() {
                if first.late.is_active() {
                    let n = first.late.evicted.get().saturating_add(popped);
                    if n >= 32 { first.late.prune_below(first.id); } else { first.late.evicted.set(n); }
                }
            }
        }
        if q.len() > INDEX_AT {
            if let Some(back) = q.back() {
                if back.late.index.get() == IndexState::Lazy {
                    back.late.index.set(IndexState::Active);
                    for v in q.iter() {
                        for &s in v.stamps.iter() {
                            index_stamp(&mut self.stamp_ver, &self.reads, s, &v.late, v.id);
                        }
                    }
                }
            }
        }
    }

    /// Insert an unpublished raw half-snapshot directly behind `head` (`q.len() - 1`), never as
    /// `back()`. `head` stays intact (no re-push, no invented stamp, safe if `put` fails).
    fn remember_snapshot(&mut self, p: &Path, body: Bytes, stamp: Stamp, base: u64) {
        self.ids += 1;
        if let Some(f) = &mut self.trace {
            use std::io::Write;
            writeln!(f, r#"{{"t":{:.4},"file":{},"id":{},"base":{base},"why":"snapshot","by":[],"stamp":{:?},"body":{}}}"#,
                self.t0.elapsed().as_secs_f64(), quote(&p.strip_prefix(&self.root).unwrap_or(p).to_string_lossy()), self.ids, [stamp.0 as i64, stamp.1.div_euclid(1_000_000_000), stamp.1.rem_euclid(1_000_000_000), stamp.2 as i64], quote(&body)).ok();
        }
        let Some(q) = self.files.get_mut(p) else { return };
        if q.is_empty() { return }
        let len = body.len() as u32;
        self.grown = self.grown.saturating_add(len as usize);
        let pos = q.len() - 1;
        // Seam 1: `q[pos - 1]` may be a reverse `Text::Delta` (materialized or pending) anchored
        // on `q[pos]` (`head`). Shifting `head` to `pos + 1` would leave `q[pos - 1]` applying its
        // delta against the inserted snapshot instead of `head`. Unpack `q[pos - 1]` first.
        if pos > 0 && matches!(q[pos - 1].text, Text::Delta(..)) {
            if let Some(b) = read_text(q, pos - 1, &mut None) {
                q[pos - 1].text = Text::Plain(b);
            }
        }
        let prev_upto = q[pos].upto.wrapping_sub(q[pos].len);
        let late = q[pos].late.clone();
        // Seam 2: inserting `id = self.ids > head.id` behind `head` breaks `q`'s strictly
        // ascending `id` order required by `binary_search_by_key` in `by_pid_seen`. Unindex
        // `q`'s stamps from `stamp_ver` and disable `by_pid` on this history (same as `settle`).
        for v in q.iter() { unindex_version(v, &mut self.stamp_ver); }
        late.clear_index(IndexState::Disabled);
        q[pos].upto = q[pos].upto.wrapping_add(len);
        let now = self.now;
        let stamps = if stamp == (0, 0, 0) { Few::empty() } else { Few::One([stamp]) };
        q.insert(pos, Version {
            id: self.ids,
            published: false,
            found: false,
            snapshot: true,
            hash: OnceCell::new(),
            upto: prev_upto.wrapping_add(len),
            peak: None,
            base: 0,
            prefix_used: None,
            late,
            len,
            count: count_newlines(body.as_bytes()),
            ends: body.ends_with('\n'),
            #[cfg(test)]
            plain: if checked() { body.clone() } else { Bytes::from("") },
            text: Text::Plain(body),
            stamps,
            by: Arc::new([]),
            born: now.into(),
            begun: self.began.into(),
            entered: self.entered.unwrap_or(self.began).into(),
            tid: 0,
            retired: Some(now.into()),
        });
        retire(q, pos, &self.reads, &mut self.old, None);
        if !q.back().unwrap().late.warm.replace(true) { self.warm.insert(p.into()); }
    }

    /// The version `new` was made from. The kernel told us which versions the
    /// writer was let in to, so pick among those; the content decides when
    /// there are several (one process can host many agents). With no record,
    /// pick among everything that was current lately.
    fn infer(&mut self, p: &Path, new: &str, who: &Line, undo: bool) -> (Bytes, u64) {
        // Measure how far behind the daemon or pool queue is BEFORE merging this save: widens
        // `self.jam` (unknown-lineage saves) and stops us from judging by time, before the
        // first save of a backlog or sudden pool queue is merged.
        let behind = ago(self.wall_now(), self.began);
        self.record_lag(behind);
        let q = &self.files[p];
        let head = q.len() - 1;
        // `>>` adds to what it was opened on, whatever this process and its parents have read.
        let on = self.opened.and_then(|s| q.iter().rposition(|v| v.stamps.contains(&s)));
        if let Some(i) = on.filter(|&i| self.open & APPENDS != 0 && !q[i].snapshot && new.starts_with(&*body(q, i))) {
            return (body(q, i), q[i].id);
        }
        // Fallback window for unknown lineage (no read record at all). Counted from when this save
        // was started, not from when it landed: a slow disk or a queue for the directory can put
        // many seconds in between.
        let lately = |t: Instant| ago(self.began, t.max(self.jam)) < MOVE_WINDOW;
        // Nearest first: the process itself, then whoever started it. News comes by two ways,
        // so we can already know of things it read after this save. Those do not count.
        // Nor does what was first read after the last write: news of the close can be far behind that.
        let upto = std::cell::Cell::new(self.wrote.map_or(self.at, |t| self.at.min(t + TICK)));
        let seen = |up: i32, i: usize| {
            let (mut latest, mut rc) = (None::<Instant>, 0u32);
            for (t, n) in q[i].stamps.iter().filter_map(|s| self.reads.get(s)?.seen_pid(up, upto.get())) {
                latest = latest.max(Some(t));
                rc = rc.saturating_add(n);
            }
            latest.map(|t| (i, t, rc))
        };
        #[cfg(any(test, feature = "checked"))]
        let all = |up: i32| -> Vec<(usize, Instant, u32)> { (0..q.len()).filter_map(|i| seen(up, i)).collect() };
        // The same length, then the same hash, then the same text: most are not even the first.
        let sum = OnceCell::new();
        let same = |i: usize| q[i].len as usize == new.len() && is(q, i, new, *sum.get_or_init(|| pack::sum(new.as_bytes())));
        let undone = (0..head).rev().find(|&i| undo && !q[i].snapshot && same(i));
        #[cfg(any(test, feature = "checked"))]
        let undone = if checked() {
            let long = (0..head).rev().find(|&i| undo && !q[i].snapshot && *body(q, i) == *new);
            count(&self.log, 3);
            if undone != long { differ(&self.log, &self.root, "undo", p, &undone.map(|i| q[i].id), &long.map(|i| q[i].id)) }
            long
        } else { undone };
        // Unknown / evicted PIDs default to `multi_tid = true` (fail-safe: never consume reads).
        let multi_tid = who.first().is_some_and(|&pid| {
            self.procs.get(&pid).is_none_or(|e| e.multi || (self.tid != 0 && e.first_tid != self.tid))
                || q.iter().any(|v| v.by.first() == Some(&pid) && v.tid != 0 && v.tid != self.tid)
        });
        // For a single-threaded process, once we have an unconsumed read and the older prefix was
        // completely consumed by saves referencing each version's `id` as `base` (and no late
        // reads arrived), nothing older can be a candidate. Multi-thread/pool processes and undos
        // keep all reads in history.
        let late = q[head].late.late.get();
        let indexed = q[head].late.is_active();
        let short = !late.0 && late.1.is_none() && !self.debug && undone.is_none() && !multi_tid && self.tid != 0;
        // As `all`, but it stops where nothing older can count.
        let newest = |up: i32| -> Vec<(usize, Instant, u32)> {
            // Older versions were last read before we first heard of this process.
            let young = self.born.get(&up);
            let unread = |i: usize| !late.0 && !self.debug
                && q[i].peak.max(late.1).map(Instant::from).is_none_or(|b| young.is_none_or(|y| b < *y));
            let short = short && who.first() == Some(&up);
            let (mut v, mut has_unconsumed) = (vec![], false);
            for i in (0..q.len()).rev() {
                if i < head && unread(i) {
                    #[cfg(any(test, feature = "checked"))]
                    if q[i].peak.max(late.1).is_some() { count(&self.log, 5) }
                    break;
                }
                if short && has_unconsumed && i < head
                    && q[i].prefix_used.is_some_and(|(pp, pt, pb)| pp == 0 || (pp == up && pt == self.tid && pb < self.began))
                {
                    break;
                }
                if let Some(x) = seen(up, i) {
                    if short && !has_unconsumed {
                        let uses = q.iter()
                            .filter(|w| w.base == q[i].id && w.tid == self.tid && w.entered > x.1 && w.begun < self.began && w.by.first() == Some(&up))
                            .count();
                        has_unconsumed = uses == 0 || (x.2 as usize) > uses;
                    }
                    v.push(x);
                }
            }
            v.reverse();
            v
        };
        let by_pid_seen = |up: i32| -> Option<Vec<(usize, Instant, u32)>> {
            let guard = q[head].late.by_pid.borrow();
            let Some(vids) = guard.as_deref().and_then(|m| m.get(&up)) else { return Some(vec![]) };
            // When one process read most versions of a hot file (e.g. single-process `hot=1`),
            // walking `q` directly avoids per-version binary searches.
            if vids.len() * 4 >= q.len() && q.len() > 8 { return None }
            let min_id = q[0].id;
            let mut v = vec![];
            let mut visit = |vid: u64| -> bool {
                if vid < min_id { return false }
                let Ok(i) = q.binary_search_by_key(&vid, |x| x.id) else { return true };
                if let Some(x) = seen(up, i) {
                    v.push(x);
                }
                true
            };
            match vids {
                VidList::One(vid) => { visit(*vid); }
                VidList::Many(list) => {
                    for &vid in list.iter().rev() { if !visit(vid) { break } }
                }
            }
            v.reverse();
            Some(v)
        };
        let seen = |up: i32| {
            if indexed {
                if let Some(v) = by_pid_seen(up) {
                    #[cfg(any(test, feature = "checked"))]
                    if checked() {
                        let long = all(up);
                        if v != long { differ(&self.log, &self.root, "by_pid", p, &v.len(), &long.len()); return long }
                    }
                    return v
                }
            }
            newest(up)
        };
        // How often this process has saved from version `i` already.
        let used = OnceCell::new();
        let uses = |i: usize| -> u32 {
            let m: &HashMap<u64, u32> = used.get_or_init(|| {
                let mut m = HashMap::new();
                q.iter().filter(|v| v.base != 0 && v.by.first() == who.first() && v.begun <= self.began)
                    .for_each(|v| *m.entry(v.base).or_default() += 1);
                m
            });
            m.get(&q[i].id).copied().unwrap_or(0)
        };
        let t0 = self.prof.as_ref().map(|_| Instant::now());
        let nearest = || who.iter().map(|&up| seen(up)).enumerate().find(|x| !x.1.is_empty()).unwrap_or((0, vec![]));
        let (mut level, mut saw) = nearest();
        if upto.get() < self.at && (level > 0 || saw.is_empty()) {
            // Then all it read came later, and that is still more than knowing nothing.
            upto.set(self.at);
            (level, saw) = nearest();
        }
        if let (Some(pr), Some(t0)) = (&self.prof, t0) { pr.seen.set((pr.seen.get().0 + 1, pr.seen.get().1 + t0.elapsed().as_nanos() as u64)); }
        if let Some(i) = undone {
            // Exactly an older version. If this process read some version but
            // not the newest, it is just behind: carry on below. Otherwise it
            // means it (an agent undoing its edits, git checkout, git stash).
            let own = level == 0 && !saw.is_empty();
            // Only let in to write, and told of it twice: that is not reading either.
            let read = |s: &Stamp| self.reads.get(s).is_some_and(|v| v.sure_read(who[0], self.at));
            // Of a version that came out while it was in there we only know that it may have read it.
            let sure = |x: &(usize, Instant, u32)| q[x.0].stamps.iter().any(read);
            if own && !saw.iter().any(sure) { return (body(q, i), q[i].id) }
            // It last read the file while someone was still writing it, so what it saw is on
            // no version. It is behind, not undoing anything.
            let unfinished = |s: &Stamp, v: &Reads| v.get_line(who).is_some_and(|x| x.1 <= self.at
                    && saw.iter().all(|y| x.1 >= y.1 || !sure(y)) && !q.iter().any(|w| w.entered > x.1 && w.begun < self.began && w.by.first() == who.first()))
                && q.iter().any(|w| w.stamps.iter().any(|t| t.0 == s.0)) && !q.iter().any(|w| w.stamps.contains(s));
            let midway = || {
                let inos: HashSet<u64> = q.iter().flat_map(|w| w.stamps.iter().map(|t| t.0)).collect();
                let found = inos.iter().filter_map(|i| self.read_inos.get(i)).flat_map(|l| l.iter()).any(|s| self.reads.get(s).is_some_and(|v| unfinished(s, v)));
                #[cfg(any(test, feature = "checked"))]
                if checked() {
                    let long = self.reads.iter().any(|(s, v)| unfinished(s, v));
                    if found != long { differ(&self.log, &self.root, "midway", p, &found, &long); return long }
                }
                found
            };
            if midway() { return (body(q, i), q[i].id) }
            // Only override an explicit undo when this process has either been proven by content
            // to save from older bases while holding newer reads (`saves_behind`), or proven to
            // open once per look (`certain > 0` or `rc(head) == 1`). A single agent that opens a
            // file 2-3 times per edit (e.g. Claude Code) has none of these signals, so real undos
            // continue to work as in main instead of being silently dropped.
            let trust_unused = who.first()
                .and_then(|pid| self.procs.get(pid))
                .is_some_and(|e| e.saves_behind || e.certain > 0)
                || saw.iter().any(|&(k, _, rc)| k == head && rc == 1);
            if own && trust_unused && saw.iter().any(|&(k, _, rc)| {
                k <= i && rc > uses(k)
            }) {
                return (body(q, i), q[i].id);
            }
            // An exact old text from a process that read `i` and has not saved since has nothing
            // of its own to undo: it is behind (e.g. a formatter saving an older copy), not an undo.
            if own && saw.iter().any(|x| x.0 == i && sure(x))
                && !(i + 1..=head).any(|j| q[j].by.first() == who.first()) {
                return (body(q, i), q[i].id);
            }
            if !own || saw.iter().any(|x| x.0 == head) && q[head].stamps.iter().any(read) {
                return (body(q, head), q[head].id);
            }
            if let Some(x) = saw.iter().find(|x| x.0 == i) {
                // A script that changes a file, runs the tests and puts it back never reads its
                // own change. Undo that one, and keep what peers did meanwhile. News of this
                // save can be late, so one it made afterwards does not count.
                let own = (i + 1..=head).rev().find(|&j| self.tid != 0 && q[j].tid == self.tid && q[j].by.first() == who.first() && (q[j].entered > x.1 || q[j].begun >= x.1) && q[j].begun < self.began);
                let j = own.unwrap_or(i);
                return (body(q, j), q[j].id);
            }
        }
        let pick = |level: usize, saw: &[(usize, Instant, u32)]| -> Vec<usize> {
            // Clock-free candidate rule: every version this process read stays a candidate for
            // as long as it remains in history, unless this single-threaded process has provably
            // already saved from that exact version (`v.base == q[i].id`) at least as many times
            // as it read it. A save based on a newer version does not consume an older read.
            let mut from = Vec::with_capacity(saw.len());
            for &(i, t, rc) in saw {
                let consumed = level == 0 && !multi_tid && self.tid != 0 && {
                    let uses = q.iter()
                        .filter(|v| v.base == q[i].id && v.tid == self.tid && v.entered > t && v.begun < self.began && v.by.first() == who.first())
                        .count();
                    uses > 0 && (rc as usize) <= uses
                };
                if !consumed {
                    from.push(i);
                }
            }
            // If every read was consumed (e.g. a second save without re-reading), keep the newest.
            if from.is_empty() {
                if let Some(&(i, _, _)) = saw.iter().max_by_key(|x| x.1) {
                    from.push(i);
                }
            }
            from
        };
        #[allow(unused_mut)]
        let mut from = pick(level, &saw);
        #[cfg(any(test, feature = "checked"))]
        let (level, saw, mut from) = if checked() {
            let (l, s) = who.iter().map(|&up| all(up)).enumerate().find(|x| !x.1.is_empty()).unwrap_or((0, vec![]));
            let long = pick(l, &s);
            count(&self.log, 2);
            if s.len() > saw.len() { count(&self.log, 0) }
            let ids = |v: &[usize]| v.iter().map(|&i| q[i].id).collect::<Vec<_>>();
            if (level, &from) != (l, &long) { differ(&self.log, &self.root, "candidates", p, &(level, ids(&from), saw.len()), &(l, ids(&long), s.len())) }
            (l, s, long)
        } else { (level, saw, from) };
        if self.debug {
            eprintln!("infer next={} who={who:?} level={level} saw={:?} from={:?}", self.ids + 1, saw.iter().map(|x| (q[x.0].id, ago(self.now, x.1).as_millis())).collect::<Vec<_>>(), from.iter().map(|&i| q[i].id).collect::<Vec<_>>());
        }
        if from.is_empty() {
            from.extend((0..q.len()).rev().filter(|&i| !q[i].snapshot && q[i].retired.is_none_or(|t| lately(t.into()))));
        }
        // Nobody could tell us how it was opened. If this begins with all of the version it was
        // opened on, it can be a `>>`. Not if the file was emptied first: a formatter writes all
        // of what it read, and that can begin with a peer's save by chance. Opened on an
        // unpublished half-snapshot (e.g. `r+`), that version counts as well.
        if let Some(i) = on.filter(|i| !from.contains(i)) {
            if q[i].snapshot || self.open & EMPTIES == 0 && new.starts_with(&*body(q, i)) { from.push(i) }
        }
        // Rank a non-empty candidate list using the exact-insertion, settled, and top-3 shortcuts.
        let choose = |cands: &[usize]| -> usize {
            if let [i] = cands[..] { return i }
            // From new to old: see `text`.
            let mut cands = cands.to_vec();
            cands.sort_unstable_by_key(|&i| std::cmp::Reverse(i));
            let last = cands[0];
            let (v, newest) = (&q[last], body(q, last));
            // A whole line added to the latest read is distance 1. If all other candidates have
            // no more lines, none can be closer. With complete lines and no more bytes, none can
            // beat its cost either.
            let exact = lines::insertion(&newest, new).is_some() && cands.iter().all(|&i| {
                q[i].len <= v.len && q[i].ends && q[i].count <= v.count
            });
            // On an equal line-count distance (`d == score.0`) between a newer base that
            // deletes lines (`q[best].len > new.len`) and an older base with an unused read
            // that adds lines (`q[i].len < new.len`), do not let byte-length tie-breaking
            // choose the deletion over the addition (e.g. two agents adding the same line).
            let tie = |best: usize, i: usize, d: usize, least: usize| level == 0 && d == least
                && q[best].len as usize > new.len()
                && (q[i].len as usize) < new.len()
                && saw.iter().find(|x| x.0 == i).is_some_and(|x| x.2 > uses(i));
            // What it comes to without any shortcut.
            #[cfg(test)]
            let slow = || {
                let n = lines::lines(new);
                let mut c: Vec<_> = cands.iter().map(|&i| (lines::apart(&lines::lines(&q[i].plain), &n), std::cmp::Reverse(i))).collect();
                c.sort();
                let mut best = c[0].1.0;
                let mut score = lines::cost(&q[best].plain, new);
                for &(d, std::cmp::Reverse(i)) in c.iter().take(3).skip(1) {
                    let cost = lines::cost(&q[i].plain, new);
                    if cost < score || tie(best, i, d, score.0) && cost.0 == score.0 { (best, score) = (i, cost) }
                }
                best
            };
            if exact {
                #[cfg(test)]
                assert!(!checked() || last == slow());
                return last;
            }
            let ranked = || {
                // Keep the closest three, newest first on a tie. Visit candidates with the
                // smallest line-count difference first so `c[2]` tightens early and lets the
                // lower bound break out of the loop without hashing distant versions.
                let (n, count) = (OnceCell::new(), lines::count(new));
                let mut order: Vec<(usize, std::cmp::Reverse<usize>)> = cands.iter()
                    .map(|&i| (q[i].count().abs_diff(count), std::cmp::Reverse(i)))
                    .collect();
                order.sort_unstable();
                let mut c = [(usize::MAX, std::cmp::Reverse(0)); 3];
                let mut near = Some((last, newest.clone()));
                for (lb, rev) in order {
                    if (lb, rev) >= c[2] { break }
                    let i = rev.0;
                    let apart = lines::apart_by_text(&text(q, i, &mut near), new).unwrap_or_else(|| {
                        let n = n.get_or_init(|| lines::lines(new));
                        // They are bigger than all else we keep of an old version. The next sweep forgets them.
                        let room = self.hash_room.get();
                        if q[i].hash.get().is_none() {
                            if room == 0 { return lines::apart(&lines::lines(&text(q, i, &mut near)), n) }
                            self.hash_room.set(room.saturating_sub(q[i].count() * 8));
                        }
                        lines::apart(hashes(q, i, &mut near), n)
                    });
                    let key = (apart, rev);
                    if key < c[2] {
                        c[2] = key;
                        c.sort_unstable();
                    }
                }
                let mut best = c[0].1.0;
                let mut score = lines::cost(&body(q, best), new);
                for (d, std::cmp::Reverse(i)) in c.into_iter().skip(1) {
                    if d == usize::MAX { continue }
                    let (keep_tie, other) = (tie(best, i, d, score.0), body(q, i));
                    if !keep_tie && !lines::contender(&other, new, d, score) { continue }
                    let cost = lines::cost(&other, new);
                    if cost < score || (keep_tie && cost.0 == score.0) { (best, score) = (i, cost) }
                }
                best
            };
            // One change in one place to the newest, of lines that are nowhere else: comparing it
            // with the others could only find the same change and more. See `lines::settled`.
            let mut near = Some((last, newest.clone()));
            if lines::settled(new, &newest, cands[1..].iter().map(|&i| text(q, i, &mut near))) {
                #[cfg(any(test, feature = "checked"))]
                {
                    count(&self.log, 1);
                    if checked() {
                        let long = ranked();
                        if long != last {
                            differ(&self.log, &self.root, "settled", p, &v.id, &q[long].id);
                            return long;
                        }
                        #[cfg(test)]
                        assert_eq!(slow(), last, "settled too soon: {new:?} from {:?}", cands.iter().map(|&i| &*q[i].plain).collect::<Vec<_>>());
                    }
                }
                return last;
            }
            let best = ranked();
            #[cfg(test)]
            assert!(!checked() || best == slow());
            best
        };

        let mut best = choose(&from);
        let mut learn: Option<bool> = None; // a certain sample, or proof that it saves behind
        let mut mark_behind = false;
        let mut sample = None; // was it made from a version read right before?
        if level == 0 && !saw.is_empty() {
            let read_at = |idx: usize| saw.iter().find(|x| x.0 == idx).map(|x| x.1);
            let unused_reads = |idx: usize| -> u32 {
                let rc = saw.iter().find(|x| x.0 == idx).map_or(0, |x| x.2);
                rc.saturating_sub(uses(idx))
            };
            let newest_read = *from.iter().max().unwrap();
            // Asked for two versions, several times.
            let counted = std::cell::RefCell::new(Vec::<(usize, usize)>::new());
            let hunks = |i: usize| -> usize {
                if let Some(x) = counted.borrow().iter().find(|x| x.0 == i) { return x.1 }
                let n = lines::hunk_count(&body(q, i), new);
                counted.borrow_mut().push((i, n));
                n
            };
            // How long before this save it opened version `i` to read it, if that was a moment ago.
            let looked = |i: usize| self.looks.get(&who[0]).and_then(|v| v.iter().rev()
                .find(|x| x.1 < self.began && q[i].stamps.contains(&x.0))).map(|x| ago(self.began, x.1)).filter(|t| *t < LOOKS);
            // Nothing else in this process opened the file shortly before.
            let alone = || !self.looks.get(&who[0]).is_some_and(|v| v.iter().rev().take_while(|x| ago(self.began, x.1) < LOOKS)
                .filter(|x| x.1 < self.began && ago(self.began, x.1) >= REREAD)
                .any(|x| q.iter().rev().take_while(|v| v.retired.is_none_or(|t| ago(self.began, Instant::from(t)) < 2 * LOOKS)).any(|v| v.stamps.contains(&x.0))));
            // One change in one place, compared with both: an agent that changed its own line again,
            // or a peer's line next to it. It is the first if this process always reads a file
            // again right before it saves, and did not look at the older one lately. A process that
            // has shown it often may take longer once: a busy machine stops a program now and then.
            let own = best != newest_read && !self.daemon_behind()
                && self.procs.get(&who[0]).is_some_and(|e| match (looked(newest_read), looked(best)) {
                    (Some(n), None) => e.rereads(false) || n < REREAD && e.rereads(alone()),
                    (Some(n), Some(o)) => n < REREAD && o >= REREAD && e.rereads(false),
                    _ => false,
                })
                && hunks(newest_read) <= hunks(best);
            if own { best = newest_read }
            if best == newest_read {
                match looked(best) {
                    None => sample = Some(false),
                    Some(t) if t < REREAD && alone() => sample = Some(true),
                    _ => {}
                }
            } else if hunks(best) < hunks(newest_read) && (looked(newest_read).is_none() || looked(best).is_some()) {
                sample = Some(false);
            }
            if !own && best == newest_read {
                // Certain sample ONLY when `best` has exactly one unused real read by this process
                // and no older version in `saw` has an unused real read. Anything else teaches nothing.
                if unused_reads(best) == 1 && saw.iter().all(|&(i, _, _)| i >= best || unused_reads(i) == 0) { learn = Some(true) }
            } else if !own {
                // An older read beat a newer one, and the changes are in fewer places.
                if read_at(best).is_some() && hunks(best) < hunks(newest_read) { learn = Some(false) }
                // Content proves that this process saves from older bases while holding newer
                // reads (fewer places, or >= 2 lines closer than `newest_read`). The `undone`
                // branch has to know that.
                mark_behind = best < newest_read && (hunks(best) < hunks(newest_read)
                    || lines::cost(&body(q, best), new).0 + 1 < lines::cost(&body(q, newest_read), new).0);
            }
        }
        let result = (body(q, best), q[best].id);
        if let Some(&pid) = who.first() {
            if learn.is_some() || mark_behind || sample.is_some() {
                if self.procs.len() > 20_000 && !self.procs.contains_key(&pid) {
                    self.prune_procs(pid);
                }
                let now = self.now;
                let tid = self.tid;
                let info = self.procs.entry(pid).or_insert_with(|| ProcInfo::new(tid, false, now));
                match sample {
                    Some(true) => info.rereads = info.rereads.saturating_add(1),
                    Some(false) => (info.rereads, info.slow) = (0, true),
                    None => {}
                }
                match learn {
                    Some(true) => info.record_certain(now),
                    Some(false) => info.record_slow(now),
                    None => {}
                }
                if mark_behind {
                    info.saves_behind = true;
                    info.last_seen = now;
                }
            }
        }
        result
    }

    fn save(&mut self, p: PathBuf, stamp: Stamp, new: Bytes, who: Line) {
        if self.dealt(stamp, &p) {
            return;
        }
        if self.files.get(&p).is_some_and(|q| q.iter().any(|v| v.stamps.contains(&stamp))) {
            return;
        }
        // Made again by someone who never read it: take it as it is, as a plain folder would.
        // `git checkout` does this, and so does a script that starts a log afresh.
        if self.gone.remove(&p).is_some() && !self.has_read(&p, &who) {
            self.push(&p, new, stamp, who, 0, Why::Saved);
            return;
        }
        // Written to a name that was renamed away: follow the rename.
        let past = if self.watch { None } else { self.past_of(&p, &new, &who) };
        let copied = matches!(past, Some(Past::Copy(..)));
        if let Some(Past::Copy(g, when)) = &past { self.copy_past(g, &p, *when) }
        if let Some(Past::Late(g)) = past {
            self.note("followed-rename", &g, &format!("from {}", p.display()));
            // Another file has that name by now. It stays as it was.
            if let Some(q) = self.files.get(&p) {
                let head = read_text(q, q.len() - 1, &mut None).map(|b| (b, q.back().unwrap().id));
                self.merge(g.clone(), new, stamp, who, true);
                if let Some((head, id)) = head.filter(|_| crate::stamp(&p) == Some(stamp)) {
                    self.put(&p, &head, id, Why::Merged);
                    // Whoever saved it may still have it open.
                    if let Some(x) = self.displaced.get_mut(&stamp.0) { x.2 = g }
                }
                return;
            }
            // Renamed back already, with the news still on the way: this is the file itself.
            if fs::symlink_metadata(&g).is_err() {
                let q = self.files.remove(&g).unwrap();
                set_path(&q, &p);
                mark_warm(&mut self.warm, &q, &p);
                self.files.insert(p.clone(), q);
                if let Some(x) = self.pending_puts.remove(&g) {
                    self.pending_puts.insert(p.clone(), x);
                }
                if let Some(x) = self.retry_puts.remove(&g) {
                    self.retry_puts.insert(p.clone(), x);
                }
                // Whoever read it there may save it there before that news.
                self.note_move(g, p.clone());
                self.merge(p, new, stamp, who, true);
                return;
            }
            self.aside(&p, stamp, &g, false);
            self.merge(g.clone(), new, stamp, who, true);
            self.homeless(p, &g);
            return;
        }
        if copied || !self.files.contains_key(&p) {
            if self.debug {
                eprintln!("new {} id {} moved={:?}", p.display(), self.ids + 1, self.moved.get(&p).map(|(t, g)| (ago(self.now, *t), g, self.files.contains_key(g))));
            }
            self.push(&p, new, stamp, who, 0, Why::Saved);
            return;
        }
        self.merge(p, new, stamp, who, self.displaced.contains_key(&stamp.0));
    }

    /// Its past went from `from` to `to`.
    fn note_move(&mut self, from: PathBuf, to: PathBuf) {
        self.last_move = self.now;
        if self.files.get(&to).is_some_and(|q| q.iter().flat_map(|v| v.stamps.iter()).any(|s| self.reads.contains_key(s))) {
            self.left_for.insert(from.clone(), (self.now, to.clone()));
        }
        self.moved.insert(from, (self.now, to));
    }

    /// A new folder is read as soon as we hear of it, so a save in it can be found before we know who
    /// made it, or before it was all written. If a file went away from that name, forget it again: the
    /// save may belong to that file. All we forget is the save itself, or how it began.
    fn unfind(&mut self, p: &Path, stamp: &Stamp, body: &str) {
        if !self.left_for.contains_key(p) { return }
        let begins = |q: &VecDeque<Version>| q.len() == 1 && q[0].found
            && (q[0].stamps.contains(stamp) || q[0].stamps.iter().any(|s| s.0 == stamp.0) && read_text(q, 0, &mut None).is_some_and(|t| body.starts_with(&*t)));
        if self.files.get(p).is_some_and(begins) {
            self.files.remove(p);
            self.done.remove(stamp);
        }
    }

    /// What a save to `p` has to do with a file that was there and has moved. As in a git merge:
    /// - It is an edit of the moved file, if whoever made it read that file before it was moved, and the
    ///   text is clearly an edit of it. There may be another file at `p` by now, such as one that only
    ///   says `export * from './new'`.
    /// - A new file at `p` with nearly the same text, such as by `mv f t; sed ... t > f; rm t`, by
    ///   `git checkout` or next to a backup: then nothing has moved. It is a copy, with the same past.
    fn past_of(&self, p: &Path, new: &str, who: &Line) -> Option<Past> {
        let mut to = self.left_for.get(p).or_else(|| self.moved.get(p))?;
        let when = to.0;
        for _ in 0..16 {
            if self.files.contains_key(&to.1) { break }
            to = self.left_for.get(&to.1)?;
        }
        let g = to.1.clone();
        let q = self.files.get(&g)?;
        if g == p { return None }
        // The program itself, not who started it: an agent that read `p` may run `git checkout` on it.
        // `cp g f` read it at its new name, and so did `sed g > f`.
        let read = who.first().and_then(|&pid| Some((pid, q.iter().flat_map(|v| v.stamps.iter()).filter_map(|s| self.reads.get(s)?.first_read(pid)).min()?)));
        let late = !kept_as(p, &g) && match read {
            Some((pid, first)) => first <= when && !self.named.iter().any(|x| x.1 == pid && x.0 <= first && x.2 != p),
            None => who.is_empty() && self.age(when) < MOVE_WINDOW,
        };
        let now = self.files.get(p);
        if now.is_some() && (!late || read.is_none() || self.close_mode != CloseMode::Normal || self.has_read(p, who) || fs::symlink_metadata(&g).is_err()) { return None }
        let n = lines::lines(new);
        let nearest = |q: &VecDeque<Version>| {
            let mut near = None;
            (0..q.len()).rev().map(|i| lines::apart(hashes(q, i, &mut near), &n)).min()
        };
        let d = nearest(q)?;
        if d * 2 >= n.len() || now.and_then(nearest).is_some_and(|other| other <= d) { return None }
        // The very text of some version is nobody's edit: somebody put the file back.
        let sum = pack::sum(new.as_bytes());
        let edit = late && !(0..q.len()).any(|i| is(q, i, new, sum));
        if edit { Some(Past::Late(g)) } else if now.is_none() { Some(Past::Copy(g, when)) } else { None }
    }

    /// Whoever read `g` before it was moved, and saves at `p`, means what they read.
    fn copy_past(&mut self, g: &Path, p: &Path, when: Instant) {
        let Some(q) = self.files.get(g) else { return };
        let mut near = None;
        let seen: Vec<(Bytes, Stamp)> = (0..q.len()).filter(|&i| Instant::from(q[i].born) <= when && !q[i].snapshot)
            .filter_map(|i| Some((i, *q[i].stamps.iter().find(|s| self.reads.contains_key(s))?)))
            .filter_map(|(i, s)| Some((read_text(q, i, &mut near)?, s))).collect();
        for (b, s) in seen.into_iter().rev().take(64).rev() { self.push(p, b, s, Arc::new([]), 0, Why::Found) }
    }

    fn has_read(&self, p: &Path, who: &Line) -> bool {
        let (Some(q), Some(&me)) = (self.files.get(p), who.first()) else { return false };
        q.iter().flat_map(|v| v.stamps.iter()).filter_map(|s| self.reads.get(s)).any(|v| v.has_pid(me))
    }

    fn defer_put(&self, p: &Path) -> bool {
        self.batch_saves.get(p).copied().unwrap_or(0) > 0
    }

    fn flush_put(&mut self, p: &Path) {
        if let Some((body, base, why, vid)) = self.pending_puts.remove(p) {
            self.put_disk(p, &body, base, why, Some(vid), 0);
        }
    }

    fn flush_all_puts(&mut self) {
        if self.pending_puts.is_empty() { return }
        let t0 = self.prof.as_ref().map(|_| Instant::now());
        let pending: Vec<_> = self.pending_puts.drain().collect();
        let n = pending.len() as u64;
        for (p, (body, base, why, vid)) in pending {
            self.put_disk(&p, &body, base, why, Some(vid), 0);
        }
        if let (Some(pr), Some(t0)) = (&mut self.prof, t0) {
            pr.flush.0 += n;
            pr.flush.1 += t0.elapsed().as_nanos() as u64;
        }
    }

    fn batch_key(&self, e: &Ev) -> Option<PathBuf> {
        match e {
            Ev::Closed { path, stamp, .. } => {
                if let Some(raw) = path.as_os_str().as_bytes().strip_suffix(b" (deleted)") {
                    Some(PathBuf::from(std::ffi::OsStr::from_bytes(raw)))
                } else if let Some(x) = self.displaced.get(&stamp.0) {
                    Some(x.2.clone())
                } else {
                    Some(path.clone())
                }
            }
            Ev::Moved { to: Some(to), dir: false, .. } => Some(to.clone()),
            _ => None,
        }
    }

    /// Fast path for a single event with no queued backlog (zero heap allocation).
    pub fn handle_one(&mut self, (t, e): (Instant, Ev), load: Option<&Load>) {
        (self.now, self.at) = (self.now.max(t), t);
        let kind = match &e { Ev::Opened { .. } => 0, Ev::Closed { .. } => 1, Ev::Moved { .. } => 2, _ => 3 };
        let start = self.prof.as_ref().map(|_| Instant::now());
        self.handle(e);
        #[cfg(feature = "chaos")]
        if kind == 1 { self.chaos_slow() }
        if let Some(l) = load.filter(|_| kind == 1) { l.merged(); }
        if let (Some(pr), Some(start)) = (&mut self.prof, start) { pr.event(kind, t, start) }
    }

    /// As if each save took this long to merge, as on a machine with far too much to do.
    #[cfg(feature = "chaos")]
    fn chaos_slow(&self) {
        static US: std::sync::LazyLock<u64> = std::sync::LazyLock::new(|| std::env::var("CHAOS_SLOW_US").ok().and_then(|v| v.parse().ok()).unwrap_or(0));
        if *US > 0 { std::thread::sleep(Duration::from_micros(*US)) }
        // And as if the disk stood still for this long, once a second.
        static STALL: std::sync::LazyLock<(Duration, Mutex<Instant>)> = std::sync::LazyLock::new(|| (env_ms("CHAOS_STALL_MS", 0), Mutex::new(Instant::now())));
        let mut last = STALL.1.lock().unwrap();
        if !STALL.0.is_zero() && last.elapsed() > Duration::from_secs(1) {
            std::thread::sleep(STALL.0);
            *last = Instant::now();
        }
    }

    /// Process a batch of already-queued events in strict FIFO order, coalescing multiple
    /// merges to the same file within the batch so `put()` runs once per file per batch.
    pub fn handle_batch(&mut self, batch: Vec<(Instant, Ev)>, load: Option<&Load>) {
        if batch.len() <= 1 {
            if let Some(ev) = batch.into_iter().next() { self.handle_one(ev, load); }
            return;
        }
        let mut keys = Vec::with_capacity(batch.len());
        self.batch_saves.clear();
        for (_, e) in &batch {
            let k = self.batch_key(e);
            if let Some(p) = &k {
                *self.batch_saves.entry(p.clone()).or_default() += 1;
            }
            keys.push(k);
        }
        let mut window_start = Instant::now();
        for ((t, e), key) in batch.into_iter().zip(keys) {
            if let Some(p) = key {
                if let Some(n) = self.batch_saves.get_mut(&p) {
                    *n = n.saturating_sub(1);
                    if *n == 0 { self.batch_saves.remove(&p); }
                }
            }
            (self.now, self.at) = (self.now.max(t), t);
            let kind = match &e { Ev::Opened { .. } => 0, Ev::Closed { .. } => 1, Ev::Moved { .. } => 2, _ => 3 };
            let start = self.prof.as_ref().map(|_| Instant::now());
            if !self.pending_puts.is_empty() {
                match &e {
                    Ev::Moved { dir: true, .. } | Ev::Rescan | Ev::NewDir(_) => self.flush_all_puts(),
                    Ev::Moved { from: Some(from), to: Some(to), dir: false } if set_aside(from, to) => {
                        self.flush_put(from);
                        self.flush_put(to);
                    }
                    Ev::Moved { from: Some(from), to: Some(_), dir: false } => self.flush_put(from),
                    Ev::Moved { from: Some(p), to: None, dir: false } | Ev::Gone(p) => {
                        if p.exists() { self.flush_put(p); } else { self.pending_puts.remove(p); }
                    }
                    _ => {}
                }
            }
            self.handle(e);
            #[cfg(feature = "chaos")]
            if kind == 1 { self.chaos_slow() }
            if let Some(l) = load.filter(|_| kind == 1) { l.merged(); }
            if let (Some(pr), Some(start)) = (&mut self.prof, start) { pr.event(kind, t, start) }
            if !self.pending_puts.is_empty() && !self.batch_ms.is_zero() && window_start.elapsed() >= self.batch_ms {
                self.flush_all_puts();
                window_start = Instant::now();
            }
        }
        self.batch_saves.clear();
        self.flush_all_puts();
    }

    fn merge(&mut self, p: PathBuf, new: Bytes, stamp: Stamp, who: Line, force: bool) {
        let who = self.same(who);
        #[cfg(not(test))]
        { self.wrote = last_write(stamp).filter(|t| *t >= self.began && *t <= self.at); }
        enum HeadCheck { Unchanged(u64, Late, Option<Stamp>), Changed(Bytes, u64) }
        // Fast path: head is readable in memory — check unchanged & unpack in one HashMap lookup.
        let (head, head_id) = match self.files.get_mut(&p).and_then(|q| {
            let b = read_text(q, q.len().checked_sub(1)?, &mut None)?;
            let v = q.back_mut()?;
            if *b == *new {
                let ev = v.stamps.push(stamp, 64);
                let (id, hist) = (v.id, v.late.clone());
                return Some(HeadCheck::Unchanged(id, hist, ev));
            }
            v.text = Text::Plain(b.clone());
            Some(HeadCheck::Changed(b, v.id))
        }) {
            Some(HeadCheck::Unchanged(id, hist, evicted)) => {
                if let Some(ev) = evicted { unindex_stamp(&mut self.stamp_ver, ev, &hist, id); }
                index_stamp(&mut self.stamp_ver, &self.reads, stamp, &hist, id);
                if self.pending_puts.contains_key(&p) || self.retry_puts.contains_key(&p) {
                    let on_disk = !force && !self.displaced.contains_key(&stamp.0) && crate::stamp(&p) == Some(stamp);
                    if on_disk {
                        if self.pending_puts.remove(&p).is_some() {
                            if let Some(pr) = &mut self.prof { pr.coalesced += 1; }
                        }
                        self.retry_puts.remove(&p);
                        self.files.get_mut(&p).unwrap().back_mut().unwrap().published = true;
                    } else if self.pending_puts.contains_key(&p) && !self.defer_put(&p) {
                        self.flush_put(&p);
                    }
                }
                return;
            }
            Some(HeadCheck::Changed(head, head_id)) => (head, head_id),
            None => {
                let Some(head) = self.mend(&p) else {
                    self.pending_puts.remove(&p);
                    self.retry_puts.remove(&p);
                    self.push(&p, new, stamp, who, 0, Why::Saved);
                    return;
                };
                if *head == *new {
                    let (id, hist, evicted) = {
                        let q = self.files.get_mut(&p).unwrap();
                        let v = q.back_mut().unwrap();
                        let ev = v.stamps.push(stamp, 64);
                        let (id, hist) = (v.id, v.late.clone());
                        (id, hist, ev)
                    };
                    if let Some(ev) = evicted { unindex_stamp(&mut self.stamp_ver, ev, &hist, id); }
                    index_stamp(&mut self.stamp_ver, &self.reads, stamp, &hist, id);
                    if self.pending_puts.contains_key(&p) || self.retry_puts.contains_key(&p) {
                        let on_disk = !force && !self.displaced.contains_key(&stamp.0) && crate::stamp(&p) == Some(stamp);
                        if on_disk {
                            if self.pending_puts.remove(&p).is_some() {
                                if let Some(pr) = &mut self.prof { pr.coalesced += 1; }
                            }
                            self.retry_puts.remove(&p);
                            self.files.get_mut(&p).unwrap().back_mut().unwrap().published = true;
                        } else if self.pending_puts.contains_key(&p) && !self.defer_put(&p) {
                            self.flush_put(&p);
                        }
                    }
                    return;
                }
                let v = self.files.get_mut(&p).unwrap().back_mut().unwrap();
                v.text = Text::Plain(head.clone());
                (head, v.id)
            }
        };
        // `: > file` then refill, or an emptied file: not an edit to merge.
        if self.close_mode != CloseMode::Normal {
            return self.merge_guarded(p, head, head_id, new, stamp, who, force);
        }
        // Our swap can displace a save. So can a peer renaming an unchanged
        // copy over it: the head stayed the same but the inode changed.
        let t_stat = self.prof.as_ref().map(|_| Instant::now());
        let on_disk = !force && !self.displaced.contains_key(&stamp.0) && crate::stamp(&p) == Some(stamp);
        if let Some(t) = t_stat { self.prof.as_mut().unwrap().lap(1, t); }
        if new.is_empty() && !on_disk {
            self.note("ignored-empty", &p, &format!("from displaced or deleted inode {}", stamp.0));
            return;
        }
        let t0 = self.prof.as_ref().map(|_| Instant::now());
        let (mut base, base_id) = if new.is_empty() { (head.clone(), head_id) } else { self.infer(&p, &new, &who, !force) };
        if let Some(n) = self.spill.as_ref().map(|s| s.lost.swap(0, Ordering::Relaxed)).filter(|&n| n > 0) {
            self.note("unreadable", &p, &format!("{n} old versions"));
            use std::io::Write;
            self.log.flush().ok();
            let q = &self.files[&p];
            if q.iter().rposition(|v| v.id == base_id).is_none_or(|i| read_text(q, i, &mut None).is_none()) {
                // From an older one, a save only seems to add what peers added since as well. From a
                // newer one it would seem to take that away. Better that a line comes back.
                base = Some(q[0].id).filter(|&id| id < base_id).and_then(|_| read_text(q, 0, &mut None)).unwrap_or_else(|| lines::common(&head, &new).into());
            }
        }
        let t0 = t0.map(|t| self.prof.as_mut().unwrap().lap(0, t));
        if self.watch || (*base == *head && on_disk) {
            if self.pending_puts.remove(&p).is_some() {
                if let Some(pr) = &mut self.prof { pr.coalesced += 1; }
            }
            self.retry_puts.remove(&p);
            self.push(&p, new, stamp, who, base_id, Why::Saved);
            return;
        }
        let defer = self.defer_put(&p);
        if *base == *head {
            self.push(&p, new.clone(), stamp, who, base_id, Why::Saved);
            let vid = self.files[&p].back().unwrap().id;
            if defer {
                if self.pending_puts.insert(p, (new, head_id, Why::Merged, vid)).is_some() {
                    if let Some(pr) = &mut self.prof { pr.coalesced += 1; }
                }
                if let Some(pr) = &mut self.prof { pr.coalesced += 1; }
            } else {
                self.pending_puts.remove(&p);
                self.retry_puts.remove(&p);
                self.put_disk(&p, &new, head_id, Why::Merged, Some(vid), 0);
            }
            return;
        }
        self.saver = who.clone();
        let (out, why) = self.three(&p, &base, &head, &new);
        if let Some(t) = t0 { self.prof.as_mut().unwrap().lap(2, t); }
        self.push(&p, new, stamp, who, base_id, Why::Saved); // peers may already have read it
        if defer {
            let none: Stamp = (0, 0, 0);
            self.push(&p, out.clone(), none, Arc::new([]), head_id, why);
            let vid = self.files[&p].back().unwrap().id;
            if self.pending_puts.insert(p, (out, head_id, why, vid)).is_some() {
                if let Some(pr) = &mut self.prof { pr.coalesced += 1; }
            }
        } else {
            self.pending_puts.remove(&p);
            self.put(&p, &out, head_id, why);
        }
    }

    /// A mid-open snapshot or a close from a holder that had another writer admitted beside it.
    /// Never takes a partial/unsound write as an ordinary whole-file save: for snapshots, treats
    /// anything in `base` missing after the last matching line as not written yet; rejects missing
    /// trailing newlines, NULs, unbalanced syntax, or conflicts by keeping the live file whole and
    /// saving the other text aside under `.git/swarmd`.
    fn merge_guarded(&mut self, p: PathBuf, head: Bytes, head_id: u64, new: Bytes, stamp: Stamp, who: Line, force: bool) {
        self.flush_put(&p);
        let mode = self.close_mode;
        let is_snap = matches!(mode, CloseMode::Snapshot | CloseMode::SharedSnapshot);
        let on_disk = !force && !self.displaced.contains_key(&stamp.0) && crate::stamp(&p) == Some(stamp);
        let keep_aside = |this: &mut Self, reason: &str| {
            this.seq += 1;
            let cname = format!("conflict-{}", this.seq);
            if !new.is_empty() {
                if let Ok(f) = write_staging(this.staging_fd.as_raw_fd(), &cname, new.as_bytes(), 0o644) {
                    chown_owner(&f, this.owner);
                }
                this.note("CONFLICT", &p, &format!("{reason}, kept {}", this.staging.join(&cname).display()));
            } else {
                this.note("CONFLICT", &p, reason);
            }
            if is_snap && !new.is_empty() {
                // Keep the raw half-text behind `head` under its stamp (unpublished) so anyone let
                // in next who reads it (e.g. `r+`) gets it as their base, without touching `head`.
                this.remember_snapshot(&p, new.clone(), stamp, head_id);
            }
            if !this.watch && on_disk {
                this.put(&p, &head, head_id, Why::Clash);
            }
        };
        if new.is_empty() {
            keep_aside(self, "concurrent empty close");
            return;
        }
        if new.contains('\0') && !head.contains('\0') {
            keep_aside(self, "concurrent write with nul bytes");
            return;
        }
        if head.ends_with('\n') && !new.ends_with('\n') {
            keep_aside(self, if is_snap { "incomplete snapshot" } else { "concurrent truncated write" });
            return;
        }
        let head_unbalanced = layout::balanced(&p, &head) == Some(false);
        if layout::balanced(&p, &new) == Some(false) && !head_unbalanced {
            keep_aside(self, if is_snap { "unbalanced snapshot" } else { "concurrent unbalanced write" });
            return;
        }
        let (mut base, base_id) = self.infer(&p, &new, &who, false);
        if let Some(n) = self.spill.as_ref().map(|s| s.lost.swap(0, Ordering::Relaxed)).filter(|&n| n > 0) {
            self.note("unreadable", &p, &format!("{n} old versions"));
            use std::io::Write;
            self.log.flush().ok();
            let q = &self.files[&p];
            if q.iter().rposition(|v| v.id == base_id).is_none_or(|i| read_text(q, i, &mut None).is_none()) {
                base = Some(q[0].id).filter(|&id| id < base_id).and_then(|_| read_text(q, 0, &mut None)).unwrap_or_else(|| lines::common(&head, &new).into());
            }
        }
        let balanced = |t: &str| layout::balanced(&p, t) != Some(false)
            || layout::balanced(&p, &base) == Some(false)
            || head_unbalanced;
        let completed: Bytes = if is_snap {
            match complete_snapshot(&base, &new) {
                Some(t) => t.into(),
                None => {
                    keep_aside(self, "ambiguous partial snapshot");
                    return;
                }
            }
        } else {
            new.clone()
        };
        let partial_snap = is_snap && *completed != *new;
        if *completed == *head {
            if !partial_snap {
                let (id, hist, evicted) = {
                    let q = self.files.get_mut(&p).unwrap();
                    let v = q.back_mut().unwrap();
                    let ev = v.stamps.push(stamp, 64);
                    (v.id, v.late.clone(), ev)
                };
                if let Some(ev) = evicted { unindex_stamp(&mut self.stamp_ver, ev, &hist, id); }
                index_stamp(&mut self.stamp_ver, &self.reads, stamp, &hist, id);
            } else {
                self.remember_snapshot(&p, new, stamp, base_id);
                if !self.watch && on_disk {
                    self.put(&p, &head, head_id, Why::Merged);
                }
            }
            return;
        }
        if !balanced(&completed) {
            keep_aside(self, if is_snap { "unbalanced snapshot" } else { "concurrent unbalanced write" });
            return;
        }
        if self.watch {
            if partial_snap {
                self.remember_snapshot(&p, new, stamp, base_id);
            } else {
                self.push(&p, completed, stamp, who, base_id, Why::Saved);
            }
            return;
        }
        if *base == *head {
            if mode == CloseMode::SharedSnapshot && removes_from(&head, &completed) {
                keep_aside(self, "ambiguous snapshot would remove lines");
                return;
            }
            if partial_snap {
                self.remember_snapshot(&p, new, stamp, base_id);
                self.put(&p, &completed, head_id, Why::Merged);
            } else {
                self.push(&p, completed.clone(), stamp, who, base_id, Why::Saved);
                if !on_disk {
                    self.put(&p, &completed, head_id, Why::Merged);
                }
            }
            return;
        }
        let merged = if let Some(t) = lines::add_line(&base, &head, &completed).map(|x| x.0).filter(|m| balanced(m)) {
            Some((Bytes::from(t), Why::Merged, "merged"))
        } else {
            match line_merge(&base, &head, &completed) {
                Ok(m) => {
                    let t = unhide(&m);
                    balanced(&t).then(|| (Bytes::from(t), Why::Merged, "merged"))
                }
                Err(marked) => {
                    let (t, left) = union(&marked);
                    if left == 0 {
                        let t = unhide(&t);
                        balanced(&t).then(|| (Bytes::from(t), Why::Both, "merged-both-insertions"))
                    } else {
                        layout::merge(&p, &base, &head, &completed).filter(|t| balanced(t))
                            .map(|t| (Bytes::from(t), Why::Merged, "merged-as-code"))
                    }
                }
            }
        };
        if let Some((out, why, kind)) = merged {
            if mode == CloseMode::SharedSnapshot && removes_from(&head, &out) {
                keep_aside(self, "ambiguous snapshot would remove lines");
                return;
            }
            self.note(kind, &p, "");
            if partial_snap {
                self.remember_snapshot(&p, new, stamp, base_id);
            } else {
                self.push(&p, completed, stamp, who, base_id, Why::Saved);
            }
            self.put(&p, &out, head_id, why);
        } else {
            keep_aside(self, if is_snap { "snapshot conflict" } else { "concurrent write" });
        }
    }

    /// Take the file `p` away, but only if it is still the one we mean. Checking
    /// first would leave a gap, so move it, look, and put it back if wrong.
    fn aside(&mut self, p: &Path, want: Stamp, stands_for: &Path, published: bool) {
        let Some((dir, name)) = parent_of(self.root_fd.as_raw_fd(), self.root_dev, &self.root, p) else { return };
        self.seq += 1;
        let wname = format!("w{}", self.seq);
        let wc = CString::new(wname.as_str()).unwrap();
        let sfd = self.staging_fd.as_raw_fd();
        if unsafe { libc::renameat(dir.as_raw_fd(), name.as_ptr(), sfd, wc.as_ptr()) } != 0 {
            return;
        }
        // Its MOVED_FROM can arrive after a different history took this
        // name. Pair it even if we immediately restore the wrong pickup.
        *self.left.entry(p.to_path_buf()).or_default() += 1;
        if let Some(st) = fstatat_nofollow(sfd, &wc).filter(|st| {
            (st.st_mode & libc::S_IFMT) == libc::S_IFREG && st.st_ino == want.0
                && (!published || stamp_of_stat(st) == want && st.st_nlink == 1)
        }) {
            if self.debug { eprintln!("aside ({}, for {} at {}/{wname}", want.0, stands_for.display(), self.staging.display()); }
            self.replace_displaced(want.0, wname, stands_for.to_path_buf(), st.st_nlink > 1);
            return;
        }
        if unsafe { libc::renameat2(sfd, wc.as_ptr(), dir.as_raw_fd(), name.as_ptr(), libc::RENAME_NOREPLACE) } == 0 {
            *self.swaps.entry(p.to_path_buf()).or_default() += 1;
        } else {
            // Someone made a new one meanwhile. Never delete what we did not mean to take.
            let cname = format!("conflict-{}", self.seq);
            self.note("CONFLICT", p, &format!("kept {}", self.staging.join(&cname).display()));
            if let Ok(cc) = CString::new(cname) {
                unsafe { libc::renameat2(sfd, wc.as_ptr(), sfd, cc.as_ptr(), libc::RENAME_NOREPLACE) };
            }
        }
    }

    /// We took a stray from `p` for the file at `g`. If that one moved back in the meantime,
    /// neither name has a file now. Never leave it so: put the merge at `p`.
    fn homeless(&mut self, p: PathBuf, g: &Path) {
        let Some((p_dir, p_name)) = parent_of(self.root_fd.as_raw_fd(), self.root_dev, &self.root, &p) else { return };
        if fstatat_nofollow(p_dir.as_raw_fd(), &p_name).is_some() { return }
        if let Some((g_dir, g_name)) = parent_of(self.root_fd.as_raw_fd(), self.root_dev, &self.root, g) {
            if fstatat_nofollow(g_dir.as_raw_fd(), &g_name).is_some() { return }
        }
        let (sfd, nfd) = (self.staging_fd.as_raw_fd(), self.new_fd.as_raw_fd());
        let Some(was) = self.displaced.values().filter(|x| x.2 == *g).max_by_key(|x| x.0).map(|x| x.1.clone()) else { return };
        let Some(m) = CString::new(was.as_str()).ok().and_then(|c| fstatat_nofollow(sfd, &c)) else { return };
        let Some(body) = self.mend(g) else { return };
        self.seq += 1;
        let wname = format!("w{}", self.seq);
        let Ok(tmp) = write_staging(nfd, &wname, body.as_bytes(), m.st_mode & 0o777) else { return };
        let wc = CString::new(wname.as_str()).unwrap();
        let Some(s) = match_owner_mode(&tmp, m.st_uid, m.st_gid, m.st_mode) else {
            drop(tmp);
            unsafe { libc::unlinkat(nfd, wc.as_ptr(), 0) };
            return;
        };
        drop(tmp);
        shard_mark(self.fan.load(Ordering::SeqCst), &self.shards, nfd, wc.as_ptr(), s.0);
        if unsafe { libc::renameat2(nfd, wc.as_ptr(), p_dir.as_raw_fd(), p_name.as_ptr(), libc::RENAME_NOREPLACE) } != 0 {
            unsafe { libc::unlinkat(nfd, wc.as_ptr(), 0) }; // somebody saved there just now
            return;
        }
        let q = self.files.remove(g).unwrap();
        self.pending_puts.remove(g);
        self.retry_puts.remove(g);
        set_path(&q, &p);
        mark_warm(&mut self.warm, &q, &p);
        self.files.insert(p.clone(), q);
        self.note("restored", &p, "");
        self.dealt(s, &p);
        let q = self.files.get_mut(&p).unwrap();
        for v in q.iter() { unindex_version(v, &mut self.stamp_ver); }
        let v = q.back_mut().unwrap();
        v.late.clear_index(IndexState::Disabled);
        (v.stamps, v.published) = (Few::One([s]), true);
        *self.swaps.entry(p).or_default() += 1;
    }

    fn three(&mut self, p: &Path, base: &str, head: &str, new: &str) -> (Bytes, Why) {
        // A merge can be clean line by line and still drop half a pair of brackets.
        let sound = |m: &str| layout::balanced(p, m) != Some(false) || [base, head, new].iter().any(|x| layout::balanced(p, x) == Some(false));
        if let Some((text, splice_at, line)) = lines::add_line(base, head, new) {
            let ok = layout::neutral_splice(&text, splice_at, "", line) || sound(&text);
            #[cfg(any(test, feature = "checked"))]
            if checked() {
                let slow = match line_merge(base, head, new) {
                    Ok(m) => Some(unhide(&m).into_owned()),
                    Err(m) => {
                        let (t, left) = union(&m);
                        (left == 0).then(|| unhide(&t).into_owned())
                    }
                };
                if slow.as_deref() != Some(text.as_str()) {
                    differ(&self.log, &self.root, "add_line", p, &text.len(), &slow.as_ref().map(String::len));
                }
                if ok != sound(&text) {
                    differ(&self.log, &self.root, "neutral_add", p, &ok, &sound(&text));
                }
            }
            if ok {
                if let Some(pr) = &mut self.prof { pr.three_fast += 1; }
                self.note("merged", p, "");
                return (text.into(), Why::Merged);
            }
        }
        if let Some((text, old_mid, new_mid, splice_at)) = lines::splice_merge(base, head, new) {
            let ok = layout::neutral_splice(&text, splice_at, old_mid, new_mid) || sound(&text);
            #[cfg(any(test, feature = "checked"))]
            if checked() {
                let slow = match line_merge(base, head, new) {
                    Ok(m) => Some(unhide(&m).into_owned()),
                    Err(m) => {
                        let (t, left) = union(&m);
                        (left == 0).then(|| unhide(&t).into_owned())
                    }
                };
                if slow.as_deref() != Some(text.as_str()) {
                    differ(&self.log, &self.root, "splice", p, &text.len(), &slow.as_ref().map(String::len));
                }
                if ok != sound(&text) {
                    differ(&self.log, &self.root, "neutral", p, &ok, &sound(&text));
                }
            }
            if ok {
                if let Some(pr) = &mut self.prof { pr.three_fast += 1; }
                self.note("merged", p, "");
                return (text.into(), Why::Merged);
            }
        }
        if let Some(pr) = &mut self.prof { pr.three_slow += 1; }
        let lines = line_merge(base, head, new);
        {
            let (Ok(m) | Err(m)) = &lines;
            let clean = match &lines { Ok(m) => sound(&unhide(m)), Err(m) => { let (text, left) = union(m); left == 0 && sound(&unhide(&text)) } };
            if !clean {
                if let Some(text) = layout::merge(p, base, head, new).filter(|t| sound(t)) {
                    self.note("merged-as-code", p, "");
                    return (text.into(), Why::Merged);
                }
                if !m.contains("<<<<<<< ours") || union(m).1 == 0 {
                    // Would not parse. Keep the current file whole and the other aside.
                    self.seq += 1;
                    let cname = format!("conflict-{}", self.seq);
                    if let Ok(f) = write_staging(self.staging_fd.as_raw_fd(), &cname, new.as_bytes(), 0o644) { chown_owner(&f, self.owner); }
                    self.note("CONFLICT", p, &format!("unsound, kept {}", self.staging.join(&cname).display()));
                    return (head.into(), Why::Clash);
                }
            }
        }
        match lines {
            Ok(m) => {
                self.note("merged", p, "");
                let out = if m.contains('\u{1}') { unhide(&m).into_owned() } else { m };
                (out.into(), Why::Merged)
            }
            Err(marked) => match union(&marked) {
                (text, 0) => {
                    self.note("merged-both-insertions", p, "");
                    let out = if text.contains('\u{1}') { unhide(&text).into_owned() } else { text };
                    (out.into(), Why::Both)
                }
                (marked, _) => {
                // `diffy` glues its markers to a last line that has no newline.
                let pad = |t: &str| if t.is_empty() || t.ends_with('\n') { t.to_string() } else { format!("{t}\n") };
                let unfinished = [base, head, new].iter().any(|t| !t.ends_with('\n'));
                let padded = unfinished.then(|| line_merge(&pad(base), &pad(head), &pad(new)).err().map(|m| union(&m))).flatten();
                let marked = padded.filter(|(_, left)| *left > 0).map_or(marked, |(text, _)| text);
                self.seq += 1;
                let cname = format!("conflict-{}", self.seq);
                if let Ok(f) = write_staging(self.staging_fd.as_raw_fd(), &cname, new.as_bytes(), 0o644) { chown_owner(&f, self.owner); }
                self.note("CONFLICT", p, &format!("kept {}", self.staging.join(&cname).display()));
                // Asking the reader to resolve it does not work: agents rightly do not
                // take orders from file contents (0 of 3). service/resolve.sh does it.
                let by = self.saver.iter().find_map(|p| fs::read_to_string(format!("/proc/{p}/comm")).ok().filter(|c| !["sh", "bash", "node", "zsh", "env"].contains(&c.trim())).map(|c| format!("{} pid {p}", c.trim()))).unwrap_or("an agent that has exited".into());
                let label = |l: &str| if l.starts_with('\u{1}') { l.to_string() } else {
                    l.replace("<<<<<<< ours\n", "<<<<<<< saved first\n").replace("||||||| original\n", "||||||| before either\n")
                        .replace(">>>>>>> theirs\n", &format!(">>>>>>> saved second, by {by}\n"))
                };
                let marked = unhide(&marked.split_inclusive('\n').map(label).collect::<String>()).into_owned();
                (marked.into(), Why::Clash)
                }
            },
        }
    }

    /// Add to the current version whatever `other` changed since `fork`.
    fn bring(&mut self, p: &Path, fork: Bytes, fork_id: u64, other: &Bytes) {
        if self.watch { return }
        let Some(head) = self.mend(p) else { return };
        if *fork != **other && *head != **other {
            let (out, why) = self.three(p, &fork, &head, other);
            if *out != *head {
                self.put(p, &out, fork_id, why);
            }
        }
    }

    /// Make `body` the current version, in the history and on disk.
    fn put(&mut self, p: &Path, body: &Bytes, base: u64, why: Why) {
        self.put_disk(p, body, base, why, None, 0);
    }

    fn record_put_failure(&mut self, p: &Path, body: Bytes, base: u64, why: Why, vid: Option<u64>, attempt: u8, err: &std::io::Error) {
        self.note("PUT-FAILED", p, &err.to_string());
        let none: Stamp = (0, 0, 0);
        let target_id = match vid {
            Some(id) => id,
            None => {
                self.push(p, body.clone(), none, Arc::new([]), base, why);
                self.files[p].back().unwrap().id
            }
        };
        let next = attempt.saturating_add(1);
        if next >= MAX_PUT_RETRIES {
            self.seq += 1;
            let cname = format!("conflict-{}", self.seq);
            let sfd = self.staging_fd.as_raw_fd();
            let kept = match write_staging(sfd, &cname, body.as_bytes(), 0o644) {
                Ok(f) => { chown_owner(&f, self.owner); self.staging.join(&cname).display().to_string() }
                Err(e) => format!("failed to write conflict ({e})"),
            };
            self.note("CONFLICT", p, &format!("put-failed after {next} tries, kept {kept}"));
        } else {
            self.retry_puts.insert(p.to_path_buf(), (body, base, why, target_id, next));
        }
    }

    fn put_disk(&mut self, p: &Path, body: &Bytes, base: u64, why: Why, pushed_id: Option<u64>, attempt: u8) {
        if pushed_id.is_none() {
            self.pending_puts.remove(p);
            self.retry_puts.remove(p);
        }
        // When flushing an already-pushed version, verify the head still matches it. If a newer
        // version was pushed since, write that newer head (unless it is already published) and
        // always attach the new stamp to the exact version id whose bytes were written.
        // Never treat an unreadable head (`None`) as matching or as a reason to skip writing `body`.
        let (write_body, target_id): (Bytes, Option<u64>) = match pushed_id {
            Some(vid) => {
                let Some(q) = self.files.get(p) else { return };
                let Some(back) = q.back() else { return };
                let cur = read_text(q, q.len() - 1, &mut None);
                if back.id == vid && cur.as_deref() == Some(&**body) {
                    (body.clone(), Some(vid))
                } else if back.id != vid && back.published {
                    return;
                } else if let Some(cur) = cur {
                    (cur, Some(back.id))
                } else {
                    (body.clone(), Some(vid))
                }
            }
            None => (body.clone(), None),
        };
        let none: Stamp = (0, 0, 0);
        let t0 = self.prof.as_ref().map(|_| Instant::now());
        let Some((dir, name)) = parent_of(self.root_fd.as_raw_fd(), self.root_dev, &self.root, p) else { return };
        let Some(old) = fstatat_nofollow(dir.as_raw_fd(), &name) else {
            // Deleted or renamed meanwhile: keep the merged head so Ev::Moved can apply it.
            if target_id.is_none() && std::io::Error::last_os_error().raw_os_error() == Some(libc::ENOENT) {
                self.push(p, write_body, none, Arc::new([]), base, why);
            }
            return;
        };
        if (old.st_mode & libc::S_IFMT) != libc::S_IFREG || old.st_dev != self.root_dev {
            return;
        }
        self.seq += 1;
        let wname = format!("w{}", self.seq);
        let (sfd, nfd) = (self.staging_fd.as_raw_fd(), self.new_fd.as_raw_fd());
        let t = Instant::now();
        let tmp = match write_staging(nfd, &wname, write_body.as_bytes(), old.st_mode & 0o777) {
            Ok(f) => f,
            Err(e) => {
                self.record_put_failure(p, write_body, base, why, target_id, attempt, &e);
                return;
            }
        };
        let wc = CString::new(wname.as_str()).unwrap();
        let s = match_owner_mode(&tmp, old.st_uid, old.st_gid, old.st_mode);
        drop(tmp);
        let t0 = t0.map(|t| self.prof.as_mut().unwrap().lap(3, t));
        if let Some(s) = s {
            shard_mark(self.fan.load(Ordering::SeqCst), &self.shards, nfd, wc.as_ptr(), s.0);
            self.swapped.push(s.0);
            self.dealt(s, p);
        }
        // Move into the watched staging folder (a rename asks nobody), then exchange so the
        // displaced file lands in the watched folder and still reports FAN_OPEN_PERM.
        if unsafe { libc::renameat2(nfd, wc.as_ptr(), sfd, wc.as_ptr(), libc::RENAME_NOREPLACE) } != 0 {
            let err = std::io::Error::last_os_error();
            unsafe { libc::unlinkat(nfd, wc.as_ptr(), 0) };
            self.record_put_failure(p, write_body, base, why, target_id, attempt, &err);
            return;
        }
        let swapped = unsafe {
            libc::renameat2(sfd, wc.as_ptr(), dir.as_raw_fd(), name.as_ptr(), libc::RENAME_EXCHANGE)
        } == 0;
        let t0 = t0.map(|t| self.prof.as_mut().unwrap().lap(4, t));
        // We queue for the disk and the folder's lock like everybody else. If that is slow, so are
        // the programs' saves, and their reads are older than they look.
        if t.elapsed() > Duration::from_millis(50) { self.jam = Instant::now(); }
        if !swapped {
            let err = std::io::Error::last_os_error();
            unsafe { libc::unlinkat(sfd, wc.as_ptr(), 0) };
            if err.raw_os_error() == Some(libc::ENOENT) {
                if target_id.is_none() {
                    self.push(p, write_body, none, Arc::new([]), base, why);
                }
            } else {
                self.record_put_failure(p, write_body, base, why, target_id, attempt, &err);
            }
            return;
        }
        self.retry_puts.remove(p);
        if let Some(vid) = target_id {
            let added = self.files.get_mut(p).and_then(|q| {
                let i = q.iter().rposition(|v| v.id == vid)?;
                if !read_text(q, i, &mut None).is_some_and(|b| *b == *write_body) { return None }
                let v = &mut q[i];
                let evicted = s.and_then(|s| v.stamps.push(s, 64));
                v.published = true;
                Some((v.late.clone(), evicted))
            });
            if let Some((hist, evicted)) = added {
                if let Some(ev) = evicted { unindex_stamp(&mut self.stamp_ver, ev, &hist, vid); }
                if let Some(s) = s { index_stamp(&mut self.stamp_ver, &self.reads, s, &hist, vid); }
            }
        } else {
            self.push(p, write_body, s.unwrap_or(none), Arc::new([]), base, why);
            self.files.get_mut(p).unwrap().back_mut().unwrap().published = true;
        }
        *self.swaps.entry(p.to_path_buf()).or_default() += 1;
        *self.left.entry(p.to_path_buf()).or_default() += 1;
        // Someone may still hold the old file open and write to it. Keep it, so
        // their close reaches us, and remember which path it stands for.
        if let Some(st) = fstatat_nofollow(sfd, &wc) {
            if self.debug { eprintln!("displaced ({} from {} at {}/{wname}", st.st_ino, p.display(), self.staging.display()); }
            let pin = self.held.lock().unwrap().release(p, st.st_ino);
            drop(pin);
            // By the clock, not `now`: events about it may still be far down the queue.
            self.replace_displaced(st.st_ino, wname, p.to_path_buf(), old.st_nlink > 1);
        }
        if let Some(t) = t0 { self.prof.as_mut().unwrap().lap(5, t); }
    }

    fn unwait_loose(&mut self, who: &Line, closed: Instant, ino: u64) {
        if let Some(s) = self.loose_wait.get_mut(who) {
            s.remove(&(closed, ino));
            if s.is_empty() { self.loose_wait.remove(who); }
        }
    }

    fn take_loose(&mut self, ino: u64) -> Option<Loose> {
        let x = self.loose.remove(&ino)?;
        if !x.filed { self.unwait_loose(&x.who, x.closed, ino); }
        Some(x)
    }

    fn pin_loose(&mut self, ino: u64, entry: Loose) {
        if let Some(old) = self.loose.remove(&ino) {
            if !old.filed { self.unwait_loose(&old.who, old.closed, ino); }
        }
        if self.loose.len() >= self.fd_cap {
            let mut by_age: Vec<(Instant, u64)> = self.loose.iter().map(|(&k, v)| (v.closed, k)).collect();
            by_age.sort_unstable_by_key(|x| x.0);
            for (_, k) in by_age.into_iter().take((self.fd_cap / 4).max(1)) { self.take_loose(k); }
        }
        if !entry.filed {
            self.loose_wait.entry(entry.who.clone()).or_default().insert((entry.closed, ino));
        }
        self.loose.insert(ino, entry);
    }

    pub fn handle(&mut self, e: Ev) {
        self.began = self.now;
        (self.opened, self.tid, self.entered, self.close_mode) = (None, 0, None, CloseMode::Normal);
        match e {
            Ev::Opened { who, stamp, path, again } => {
                // Content we only know under a temp name: it was renamed to here, and the news
                // of that is still on the way. File it now, or a save made from it looks odd.
                // Replaced since, it is named `x (deleted)`, and was a save of `x` all the same.
                let path = path.map(|p| p.as_os_str().as_bytes().strip_suffix(b" (deleted)").map(|x| std::ffi::OsStr::from_bytes(x).into()).unwrap_or(p));
                // Not past an earlier one of the same writer still waiting for its name:
                // filed after this one, its older text would come back.
                if let (Some(p), Some(&pid), false) = (&path, who.first(), again) {
                    while self.named.len() > 4096 || self.named.front().is_some_and(|x| ago(self.at, x.0) > 5 * MOVE_WINDOW) { self.named.pop_front(); }
                    if ago(self.at, self.last_move) < 5 * MOVE_WINDOW || !self.files.contains_key(p) { self.named.push_back((self.at, pid, p.clone())) }
                }
                if let Some(p) = path.filter(|p| !p.starts_with(&self.staging)
                    && self.loose.get(&stamp.0).is_some_and(|x| x.stamp == stamp && !x.filed
                        && !self.loose_wait.get(&x.who).and_then(|s| s.first()).is_some_and(|&(t, _)| t < x.closed))
                    && self.files.get(p).is_none_or(|q| q.iter().rev().all(|v| !v.stamps.contains(&stamp)))) {
                    let x = self.loose.get_mut(&stamp.0).unwrap();
                    x.filed = true;
                    let (closed, b, w, tid, began) = (x.closed, x.body.clone(), x.who.clone(), x.tid, x.began);
                    self.unwait_loose(&w, closed, stamp.0);
                    // The save was complete at close. A later read cannot turn it into an undo.
                    let (at, was_began) = (self.at, self.began);
                    (self.at, self.began, self.tid) = (closed, began, tid);
                    self.save(p, stamp, b, w);
                    (self.at, self.began, self.tid) = (at, was_began, 0);
                }
                if self.debug { eprintln!("opened {:?} {stamp:?}", who.first()); }
                if let Some(c) = self.old.get(&stamp).and_then(|(c, _)| c.upgrade()) { c.late.set((c.late.get().0, c.late.get().1.max(Some(self.at.into())))) }
                let who = self.same(who);
                if !self.stamp_ver.is_empty() {
                    if let Some(owners) = self.stamp_ver.get(&stamp) { owners.note_read(&who); }
                }
                if let Some(&pid) = who.first().filter(|_| !again) {
                    if ago(self.at, self.looks_swept) > 10 * LOOKS {
                        let now = self.at;
                        self.looks_swept = now;
                        self.looks.retain(|_, v| v.back().is_some_and(|x| ago(now, x.1) < LOOKS));
                    }
                    let v = self.looks.entry(pid).or_default();
                    while v.front().is_some_and(|x| ago(self.at, x.1) > LOOKS) { v.pop_front(); }
                    v.push_back((stamp, self.at));
                }
                let v = self.reads.entry(stamp).or_insert_with(|| {
                    self.read_inos.entry(stamp.0).or_insert_with(Few::empty).push(stamp, usize::MAX);
                    Reads::default()
                });
                let at = self.at;
                let mut heard = |who: &Line| who.iter().for_each(|&pid| { self.born.entry(pid).and_modify(|t| *t = at.min(*t)).or_insert(at); });
                v.record(who, at, again, &mut heard);
            }
            Ev::RawBackup { path, stamp, data, reason } => {
                if self.dealt(stamp, &path) {
                    return;
                }
                if let Some(bytes) = data {
                    self.seq += 1;
                    let cname = format!("conflict-{}", self.seq);
                    if let Ok(f) = write_staging(self.staging_fd.as_raw_fd(), &cname, &bytes, 0o644) {
                        chown_owner(&f, self.owner);
                        self.note("CONFLICT", &path, &format!("{reason}, kept {}", self.staging.join(&cname).display()));
                    } else {
                        self.note("CONFLICT", &path, reason);
                    }
                } else {
                    self.note("CONFLICT", &path, reason);
                }
            }
            Ev::Closed { path, tid, who, opened, since, stamp, body, pin, mode, reclosed, open } => {
                // Count closes once. A rename can turn one close into two version records.
                if let Some(stats) = &mut self.stats {
                    stats.save(who.first().copied().unwrap_or(tid));
                }
                self.tid = tid;
                self.close_mode = mode;
                if self.debug {
                    eprintln!("closed {} {stamp:?} done={:?} displaced={} mode={mode:?} tags={:?}", path.display(), self.done.get(&stamp).map(|x| &x.1), self.displaced.contains_key(&stamp.0), body.lines().filter(|l| l.contains("TAG")).count());
                }
                // Being let in to write is not reading.
                if !reclosed {
                    if let Some((s, v)) = opened.and_then(|s| Some((s, self.reads.get_mut(&s)?))) {
                        self.entered = v.close_one(&who, open & WRITE_ONLY != 0);
                        if v.is_empty() { self.reads.remove(&s); unlist(&mut self.read_inos, &s); }
                    }
                }
                self.began = since;
                (self.opened, self.open) = (opened, open);
                self.unfind(&path, &stamp, &body);
                let awaited = self.awaited.remove(&stamp.0).map(|x| { self.began = x.3; x.1 });
                let deleted = path.as_os_str().as_bytes().strip_suffix(b" (deleted)");
                let gone = deleted.is_some();
                let displaced = self.displaced.get(&stamp.0)
                    .filter(|x| !x.3 || gone || path.starts_with(&self.staging))
                    .map(|x| x.2.clone());
                if gone || displaced.is_some() {
                    if self.done.contains_key(&stamp) { return }
                    // A close can name the temp, its destination, a file since
                    // deleted, or our staging copy. The move owns the name.
                    let pending = awaited.is_none() && displaced.as_ref().is_some_and(|p| *p != path)
                        && self.held.lock().unwrap().names.get(&path).is_some_and(|q| q.iter().any(|x| x.2 == stamp.0));
                    let known = awaited.or(displaced);
                    let ours = known.is_some();
                    let mut real = known.unwrap_or_else(|| PathBuf::from(std::ffi::OsStr::from_bytes(deleted.unwrap())));
                    if !self.files.contains_key(&real) {
                        // The name alone proves nothing: it may be a new file, made and deleted
                        // under the old name. The one that moved held a version we know.
                        let was = |q: &VecDeque<Version>| opened.is_some_and(|o| q.iter().any(|v| v.stamps.contains(&o)));
                        let mut cur = real.clone();
                        for _ in 0..16 {
                            let Some((_, dst)) = self.moved.get(&cur) else { break };
                            cur = dst.clone();
                            if self.files.contains_key(&cur) { break }
                        }
                        if cur != real && (ours || self.files.get(&cur).is_some_and(was)) {
                            real = cur;
                        } else if let Some(dst) = opened.and_then(|o| self.old.get(&o))
                            .and_then(|(h, _)| h.upgrade())
                            .filter(|h| !h.late.get().0)
                            .map(|h| h.path.borrow().clone())
                            .filter(|p| self.files.get(p).is_some_and(was))
                        {
                            real = dst;
                        }
                    }
                    if pending || !self.files.contains_key(&real) {
                        // The destination is still queued. Keep the pin until
                        // its move supplies the matching inode.
                        self.pin_loose(stamp.0, Loose { closed: self.now, stamp, body, who, _pin: pin, tid, began: self.began, filed: false });
                    } else if !real.starts_with(&self.staging) {
                        // A duplicate close (e.g. a child holding an inherited fd) can arrive
                        // after `done` expires at 60s while the stamp is still in `files`.
                        if self.files[&real].iter().any(|v| v.stamps.contains(&stamp)) { return }
                        self.dealt(stamp, &real);
                        self.note(if gone { "replaced-while-writing" } else { "late-write" }, &real, "");
                        self.merge(real, body, stamp, who, true);
                    }
                } else if let Some(real) = awaited.filter(|real| path != *real && !path.starts_with(&self.staging)) {
                    self.save(real, stamp, body, who);
                } else if let Some(real) = opened.and_then(|st| {
                    backup_of(&path).find(|p| self.files.get(p).is_some_and(|q| q.iter().any(|v| v.stamps.contains(&st))))
                }) {
                    if !self.done.contains_key(&stamp) && self.files[&real].iter().all(|v| !v.stamps.contains(&stamp)) {
                        self.dealt(stamp, &real);
                        self.note("replaced-while-writing", &real, "");
                        self.merge(real, body, stamp, who, true);
                    }
                } else if self.done.contains_key(&stamp) {
                    // The rename that followed this close got here first.
                } else if path.starts_with(&self.root) && !path.starts_with(&self.staging) && !has_skipped(&self.root, &path) {
                    let fresh = self.held.lock().unwrap().names.get(&path).is_some_and(|q| q.iter().any(|x| x.2 == stamp.0));
                    if fresh {
                        // A temp name used again before we saw the first one move. The same
                        // inode (pinned, so not reused) is just a new file edited in place.
                        if self.files.get(&path).is_some_and(|q| q.len() == 1 && q[0].stamps.iter().all(|s| s.0 != stamp.0 && self.loose.contains_key(&s.0))) {
                            self.files.remove(&path);
                        }
                        self.pin_loose(stamp.0, Loose { closed: self.at, stamp, body: body.clone(), who: who.clone(), _pin: pin, tid, began: self.began, filed: false });
                    }
                    // Moved on before we heard of this save, and replaced there since.
                    let went = self.went.get(&path).map(|x| x.1.clone()).filter(|to| !fresh && self.files.contains_key(to)
                        && crate::stamp(&path).is_none_or(|s| s.0 != stamp.0));
                    if let Some(to) = went {
                        if let Some(x) = self.went.get_mut(&path) {
                            x.2 -= 1;
                            if x.2 == 0 { self.went.remove(&path); }
                        }
                        if self.files[&to].iter().any(|v| v.stamps.contains(&stamp)) {
                            return;
                        }
                        self.dealt(stamp, &to);
                        self.note("replaced-while-writing", &to, "");
                        self.merge(to, body, stamp, who, true);
                    } else {
                        self.save(path, stamp, body, who);
                    }
                }
            }
            Ev::Moved { from, to: Some(to), dir: true } => {
                if let Some(from) = from {
                    let swap = |p: &Path| p.strip_prefix(&from).ok().map(|r| to.join(r));
                    self.watches.lock().unwrap().values_mut().for_each(|p| if let Some(n) = swap(p) { *p = n });
                    let hit: Vec<PathBuf> = self.files.keys().filter(|p| p.starts_with(&from)).cloned().collect();
                    for p in hit {
                        let (q, n) = (self.files.remove(&p).unwrap(), swap(&p).unwrap());
                        set_path(&q, &n);
                        mark_warm(&mut self.warm, &q, &n);
                        self.files.insert(n.clone(), q);
                        self.note_move(p, n);
                    }
                    self.awaited.values_mut().for_each(|x| if let Some(n) = swap(&x.1) { x.1 = n });
                    self.displaced.values_mut().for_each(|x| if let Some(n) = swap(&x.2) { x.2 = n });
                    let rekey = |m: &mut HashMap<PathBuf, u32>| {
                        for p in m.keys().filter(|p| p.starts_with(&from)).cloned().collect::<Vec<_>>() {
                            let v = m.remove(&p).unwrap();
                            *m.entry(swap(&p).unwrap()).or_default() += v;
                        }
                    };
                    rekey(&mut self.swaps);
                    rekey(&mut self.left);
                    for p in self.retry_puts.keys().filter(|p| p.starts_with(&from)).cloned().collect::<Vec<_>>() {
                        let v = self.retry_puts.remove(&p).unwrap();
                        self.retry_puts.insert(swap(&p).unwrap(), v);
                    }
                    for p in self.gone.keys().filter(|p| p.starts_with(&from)).cloned().collect::<Vec<_>>() {
                        let t = self.gone.remove(&p).unwrap();
                        self.gone.insert(swap(&p).unwrap(), t);
                    }
                    self.went.values_mut().for_each(|x| if let Some(n) = swap(&x.1) { x.1 = n });
                    for p in self.went.keys().filter(|p| p.starts_with(&from)).cloned().collect::<Vec<_>>() {
                        let v = self.went.remove(&p).unwrap();
                        self.went.insert(swap(&p).unwrap(), v);
                    }
                    let mut h = self.held.lock().unwrap();
                    for p in h.names.keys().filter(|p| p.starts_with(&from)).cloned().collect::<Vec<_>>() {
                        let q = h.names.remove(&p).unwrap();
                        h.names.entry(swap(&p).unwrap()).or_default().extend(q);
                    }
                }
                // Cargo makes `target` under another name first.
                if skipped(&to) { self.forget(&to) } else { self.adopt(&to) }
            }
            Ev::Moved { from: Some(from), to: None, dir: true } => self.forget(&from),
            // Our own swap, not a save. Reading the file now could catch a writer mid-way.
            Ev::Moved { from: None, to: Some(to), dir: false } if self.swaps.get(&to).is_some_and(|n| *n > 0) => {
                *self.swaps.get_mut(&to).unwrap() -= 1;
            }
            // The name keeps its past for the new file, and the backup gets a copy of it.
            Ev::Moved { from: Some(from), to: Some(to), dir: false } if set_aside(&from, &to) && self.files.contains_key(&from) => {
                let pin = self.held.lock().unwrap().take(&from, true, &self.root);
                drop(pin);
                if !from.exists() { self.gone.insert(from.clone(), self.now); }
                self.gone.remove(&to);
                self.grown = usize::MAX; // a whole history more
                // Both histories lose track of late reads, and the backup gets its own `Hist` so
                // `warm` and `path` never alias between `from` and `to`. The original keeps its
                // `by_pid` index (all its stamps stay indexed under `from`'s `Hist`); only the
                // backup copy runs without `by_pid`.
                self.files[&from].iter().for_each(|v| v.late.late.set((true, None)));
                let mut copy = self.files[&from].clone();
                let copy_hist = std::rc::Rc::new(Hist {
                    late: std::cell::Cell::new((true, None)),
                    warm: std::cell::Cell::new(false),
                    path: std::cell::RefCell::new(to.clone()),
                    index: std::cell::Cell::new(IndexState::Disabled),
                    evicted: std::cell::Cell::new(0),
                    by_pid: std::cell::RefCell::new(None),
                });
                for v in &mut copy { v.late = copy_hist.clone(); }
                mark_warm(&mut self.warm, &copy, &to);
                self.files.insert(to, copy);
            }
            Ev::Moved { from, to: Some(to), dir: false } => {
                if self.debug { eprintln!("moved {from:?} -> {to:?} next id {} known={:?}", self.ids + 1, from.as_ref().and_then(|f| self.files.get(f)).map(|q| (q.len(), ago(self.now, q[0].born)))); }
                for p in from.iter().chain([&to]) { self.mend(p); }
                let held = from.as_ref().and_then(|f| self.held.lock().unwrap().take(f, true, &self.root));
                let mut who: Line = Arc::new([]);
                // What was deleted at `from` is not the past of what arrives from there now.
                let known = from.as_ref().and_then(|f| self.files.remove(f).filter(|_| self.gone.remove(f).is_none()));
                let read_disk = held.is_none();
                if let (Some(f), None, None) = (&from, &held, &known) {
                    match self.went.get_mut(f) {
                        Some(x) if x.1 == to => (x.0, x.2) = (self.now, x.2 + 1),
                        _ => { self.went.insert(f.clone(), (self.now, to.clone(), 1)); }
                    }
                }
                // The save it holds, if it was closed under the name it came from.
                // We may not know whose it was. The first version is a save even so, and not our own merge.
                let temp_save = known.as_ref().is_some_and(|q| q.len() == 1 && !q[0].found);
                let closed_at_from = known.as_ref().and_then(|q| Some((q, q.back()?))).filter(|(_, v)| temp_save || !v.by.is_empty())
                    .and_then(|(q, v)| Some((*v.stamps.last()?, read_text(q, q.len() - 1, &mut None)?, v.by.clone(), v.tid, Instant::from(v.begun), Instant::from(v.born))));
                let saved = closed_at_from.as_ref()
                    .filter(|x| self.age(x.5) < MOVE_WINDOW || temp_save && self.has_read(&to, &x.2))
                    .cloned();
                let got = match held {
                    Some((born, f, ino)) => {
                        // Older than the file itself: left by an earlier owner of the number.
                        let closed = self.take_loose(ino).filter(|x| x.closed >= born).map(|x| (x.closed, x.stamp, x.body, x.who, x.tid))
                            .or_else(|| closed_at_from.clone().filter(|x| f.metadata().is_ok_and(|m| stamp_of(&m) == x.0)).map(|(s, b, w, tid, _, closed)| (closed, s, b, w, tid)));
                        let Some((closed, s, b, w, tid)) = closed else {
                            // Its close event is still on the way, naming either path.
                            if self.awaited.len() >= self.fd_cap && !self.awaited.contains_key(&ino) {
                                let mut by_age: Vec<(Instant, u64)> = self.awaited.iter().map(|(&k, v)| (v.0, k)).collect();
                                by_age.sort_unstable_by_key(|x| x.0);
                                for (_, k) in by_age.into_iter().take((self.fd_cap / 4).max(1)) { self.awaited.remove(&k); }
                            }
                            self.awaited.insert(ino, (self.now, to.clone(), f, born));
                            if let Some(q) = known { set_path(&q, &to); mark_warm(&mut self.warm, &q, &to); self.files.entry(to).or_insert(q); }
                            return;
                        };
                        who = w;
                        self.tid = tid;
                        self.at = self.at.min(closed);
                        self.began = born;
                        Some((s, b))
                    }
                    None => open_regular(self.root_fd.as_raw_fd(), self.root_dev, &self.root, &to).and_then(|f| {
                        // A later save may already occupy the destination.
                        // Its own rename and close must place it, in order.
                        let ino = f.metadata().ok()?.ino();
                        if let Some(waiting) = self.awaited.get_mut(&ino) {
                            if from.as_ref() == Some(&waiting.1) {
                                waiting.1 = to.clone();
                            }
                            return None;
                        }
                        if from.is_some() && self.held.lock().unwrap().counts.contains_key(&ino) { return None }
                        if has_writer(&f) { return None }
                        slurp(&f)
                    }),
                };
                // A temp save whose pin was evicted or expired before the rename: restore its
                // writer and times so it merges with `to` instead of wiping `to`'s history.
                if read_disk && who.is_empty() && temp_save {
                    if let Some((_, _, w, tid, begun, closed)) = saved.as_ref().filter(|x| got.as_ref().is_some_and(|g| g.0 == x.0) && self.has_read(&to, &x.2)) {
                        who = w.clone();
                        self.tid = *tid;
                        self.at = self.at.min(*closed);
                        self.began = *begun;
                    }
                }
                // A file we saw being written, now moved into place, is a save and has no past,
                // however long the move took. Unless it turns out to be a file of its own.
                let (known, past) = if who.is_empty() { (known, None) } else { (None, known) };
                // We had no pin for it, and somebody else's save is at its place already. It was
                // there in between, and nobody may have seen it: merge it like any late save.
                if let Some((s, b, w, tid, begun, closed)) = saved.filter(|x| read_disk && got.as_ref().is_none_or(|g| g.0 != x.0)) {
                    if self.files.get(&to).is_some_and(|q| q.iter().all(|v| !v.stamps.contains(&s))) {
                        (self.at, self.tid, self.began) = (self.at.min(closed), tid, begun);
                        self.dealt(s, &to);
                        self.note("replaced-while-writing", &to, "");
                        self.merge(to, b, s, w, true);
                        return;
                    }
                }
                // A history that arrives where another waits for its file: that file is both. Left
                // apart, the waiting one counts as a file in the way, and the arriving one is dropped.
                let known = known.map(|mut k| {
                    let waiting = self.gone.remove(&to).and_then(|_| { self.pending_puts.remove(&to); self.retry_puts.remove(&to); self.files.remove(&to) });
                    let Some(mut q) = waiting else { return k };
                    q.iter_mut().for_each(|v| v.retired = v.retired.or(Some(self.now.into())));
                    q.append(&mut k);
                    settle(&mut q, &self.reads, &mut self.old, &mut self.stamp_ver);
                    q
                });
                let echo = |a: &Path, b: &Path| self.moved.get(a).is_some_and(|(t, x)| x == b && self.age(*t) < MOVE_WINDOW);
                let echoed = from.as_ref().is_some_and(|p| echo(p, &to));
                let same = known.is_some() && from.as_ref().is_some_and(|f| echoed || echo(&to, f));
                let settled = known.as_ref().is_some_and(|q| self.age(q[0].born) > MOVE_WINDOW || q[0].found);
                if settled && !same && self.files.contains_key(&to) {
                    // `mv new.js old.js`: drop old destination history and follow `known` below.
                    self.gone.remove(&to);
                    self.pending_puts.remove(&to);
                    self.retry_puts.remove(&to);
                    self.files.remove(&to);
                    if let Some((s, _)) = &got { self.done.remove(s); }
                }
                if same && self.files.contains_key(&to) {
                    self.flush_put(&to);
                    // One file that had split in two (saved under its old name
                    // after a rename) is whole again. The arriving half is on
                    // disk; bring over what only the other half had.
                    let (known, mut q) = (known.unwrap(), self.files.remove(&to).unwrap());
                    let (end, mut near) = (q.len() - 1, None);
                    let far = |i: usize, near: &mut _| (lines::apart(hashes(&known, i, near), hashes(&q, end, &mut None)), i);
                    let fork = (0..known.len()).rev().map(|i| far(i, &mut near)).min().unwrap().1;
                    let (fork, fork_id, other) = (body(&known, fork), known[fork].id, body(&q, end));
                    q.iter_mut().for_each(|v| v.retired = v.retired.or(Some(self.now.into())));
                    q.extend(known);
                    settle(&mut q, &self.reads, &mut self.old, &mut self.stamp_ver);
                    set_path(&q, &to);
                    mark_warm(&mut self.warm, &q, &to);
                    self.files.insert(to.clone(), q);
                    self.note("rejoined", &to, "");
                    if let Some((s, b)) = got {
                        // As below: content we already know has only turned up again.
                        let q = &self.files[&to];
                        let head = read_text(q, q.len() - 1, &mut None);
                        let id = q.back().unwrap().id;
                        if let Some(head) = head.filter(|h| read_disk && !self.watch && *h != b && q.iter().any(|v| v.stamps.contains(&s))) {
                            self.put(&to, &head, id, Why::Merged);
                        } else {
                            self.save(to.clone(), s, b, who);
                        }
                    }
                    self.bring(&to, fork, fork_id, &other);
                } else if let Some(q) = self.files.get(&to) {
                    // Count the stale-save window from the latest move,
                    // even if its source had no history of its own.
                    let repeated = from.as_ref().filter(|_| read_disk && echoed);
                    if let Some(p) = repeated { self.moved.get_mut(p).unwrap().0 = self.now }
                    if let Some((s, b)) = got {
                        // Seeing an old inode after the name flipped again is
                        // not an undo. A real save has its own close event.
                        let head = read_text(q, q.len() - 1, &mut None);
                        let id = q.back().unwrap().id;
                        if let Some(head) = head.filter(|h| repeated.is_some() && !self.watch && **h != *b && q.iter().any(|v| v.stamps.contains(&s))) {
                            self.put(&to, &head, id, Why::Merged);
                        } else {
                            self.save(to, s, b, who);
                        }
                    }
                } else if let Some(q) = known {
                    let from = from.unwrap();
                    // A stale move whose destination is already gone while `from` still holds
                    // the current version on disk: keep history at `from` so later puts succeed.
                    if got.is_none() && fs::symlink_metadata(&to).is_err()
                        && stamp(&from).is_some_and(|s| q.back().unwrap().stamps.contains(&s))
                    {
                        self.awaited.values_mut().filter(|x| x.1 == to).for_each(|x| x.1 = from.clone());
                        self.moved.insert(to, (self.now, from.clone()));
                        set_path(&q, &from);
                        mark_warm(&mut self.warm, &q, &from);
                        self.files.insert(from, q);
                        return;
                    }
                    if let Some(x) = self.retry_puts.remove(&from) {
                        self.retry_puts.insert(to.clone(), x);
                    }
                    let was = from.clone();
                    let head = read_text(&q, q.len() - 1, &mut None);
                    let seen = got.as_ref().is_some_and(|(_, b)| { let sum = pack::sum(b.as_bytes()); (0..q.len()).any(|i| is(&q, i, b, sum)) });
                    let old = q.back().filter(|v| v.published && v.stamps.len() == 1).map(|v| v.stamps[0]);
                    set_path(&q, &to);
                    mark_warm(&mut self.warm, &q, &to);
                    self.files.insert(to.clone(), q);
                    self.note_move(was, to.clone());
                    // A merge may have been ready just as the file was renamed.
                    match (got, head) {
                        (Some((_, b)), Some(head)) if *b != *head && seen && !self.watch => {
                            self.put(&to, &head, 0, Why::Merged);
                            // Our exchange raced the rename and landed on a
                            // stale save under the old name. Retire only our
                            // own copy, after installing it at the new name.
                            if let Some(s) = old {
                                if self.swaps.get(&from).is_some_and(|&n| n > 0)
                                    && self.files[&to].back().unwrap().published && stamp(&from) == Some(s) {
                                    self.aside(&from, s, &to, true);
                                }
                            }
                        }
                        (Some((s, b)), Some(head)) if *b != *head => self.save(to, s, b, who),
                        (Some((s, b)), None) => self.save(to, s, b, who),
                        _ => {}
                    }
                } else if let Some((s, b)) = got {
                    self.save(to.clone(), s, b, who);
                    // Not a late save of anything. Peers may have worked on it under its old name.
                    if let (Some(mut past), Some(q)) = (past, self.files.get_mut(&to)) {
                        if let Some(from) = from.filter(|_| past.len() > 1 || past.iter().flat_map(|v| v.stamps.iter()).any(|s| self.reads.contains_key(s))) {
                            self.moved.insert(from.clone(), (self.now, to.clone()));
                            self.left_for.insert(from, (self.now, to.clone()));
                            self.last_move = self.now;
                        }
                        past.iter_mut().for_each(|v| v.retired = v.retired.or(Some(self.now.into())));
                        past.append(q);
                        settle(&mut past, &self.reads, &mut self.old, &mut self.stamp_ver);
                        set_path(&past, &to);
                        mark_warm(&mut self.warm, &past, &to);
                        *q = past;
                    }
                }
            }
            Ev::Moved { from: Some(p), to: None, dir: false } if self.left.get(&p).is_some_and(|n| *n > 0) => {
                *self.left.get_mut(&p).unwrap() -= 1;
            }
            Ev::Moved { from: Some(p), to: None, .. } | Ev::Gone(p) => {
                if !p.exists() {
                    self.retry_puts.remove(&p);
                    if self.files.contains_key(&p) { self.gone.insert(p.clone(), self.now); }
                    let taken = self.held.lock().unwrap().take(&p, false, &self.root);
                    if let Some((_, _, ino)) = taken {
                        self.take_loose(ino);
                    }
                } else {
                    let taken = self.held.lock().unwrap().take_unlinked(&p);
                    if let Some((_, _, ino)) = taken {
                        self.take_loose(ino);
                    }
                }
            }
            Ev::Moved { .. } => {}
            Ev::Jam => self.jam = self.jam.max(self.now),
            Ev::Rescan => {
                self.note("rescan", &self.root.clone(), "");
                self.swaps.clear();
                self.left.clear();
                self.watches.lock().unwrap().retain(|_, p| p.exists());
                let gone: Vec<PathBuf> = self.files.keys().filter(|p| !p.exists()).cloned().collect();
                gone.iter().for_each(|p| { self.files.remove(p); });
                self.adopt(&self.root.clone());
                let known: Vec<PathBuf> = self.files.keys().cloned().collect();
                for p in known {
                    if let Some((s, b)) = open_regular(self.root_fd.as_raw_fd(), self.root_dev, &self.root, &p).and_then(|f| slurp(&f)) {
                        self.save(p, s, b, Arc::new([]));
                    }
                }
            }
            Ev::NewDir(d) => {
                if !skipped(&d) { self.adopt(&d) }
            }
        }
    }

    /// Hold all history to one budget (MEMORY_MB). Short of room, slow tools get
    /// less time before their starting version is forgotten, never under 10 s.
    fn trim(&mut self) {
        let budget = env_ms("MEMORY_MB", 1024).as_millis() as usize * (1 << 20);
        let (now, keep) = (self.now, self.keep);
        for q in self.files.values_mut() {
            let mut popped = 0u32;
            while q.len() > 1 && q[0].retired.is_some_and(|t| ago(now, t) > keep) {
                let x = q.pop_front().unwrap();
                forget(&x, &mut self.old);
                unindex_version(&x, &mut self.stamp_ver);
                popped += 1;
            }
            if let Some(first) = q.front() {
                if first.late.is_active() {
                    if q.len() <= UNINDEX_AT {
                        for v in q.iter() { unindex_version(v, &mut self.stamp_ver); }
                        first.late.clear_index(IndexState::Lazy);
                    } else if popped > 0 || first.late.evicted.get() > 0 {
                        first.late.prune_below(first.id);
                    }
                }
            }
        }
        #[cfg(test)]
        if self.plain {
            for q in self.files.values() {
                if let Some(v) = q.back() { v.late.warm.set(false); }
            }
            self.warm.clear();
        }
        self.hash_room.set(HASHES);
        if let Some(sp) = &self.spill { sp.flush(&mut self.batch); }
        // Only files saved a moment ago have anything to pack or pending deltas to unwrap.
        // Settle first so any abandoned Pending delta from a dead `"old"` thread restores its
        // prior `Text` and gets packed synchronously right here.
        let (files, spill, batch, freed) = (&mut self.files, self.spill.as_ref(), &mut self.batch, &mut self.freed);
        self.warm.retain(|p| files.get_mut(&**p).is_some_and(|q| {
            for v in q.iter_mut() { v.text.settle(); }
            *freed += pack(q, now, spill, batch);
            for v in q.iter_mut() { v.text.settle(); }
            let keep_warm = q.iter().any(|v| matches!(v.text, Text::Plain(_) | Text::Delta(_, pack::Raw::Pending(_))) || v.hash.get().is_some());
            if !keep_warm { if let Some(v) = q.back() { v.late.warm.set(false); } }
            keep_warm
        }));
        if let Some(sp) = &self.spill { sp.flush(&mut self.batch); }
        // Adding it all up means going through every version of every file. With room to
        // spare that waits until enough has been added to matter: the line hashes come on
        // top of the text, so a sixty-fourth. An idle daemon looks twice a minute.
        if keep == KEEP && self.grown < budget / 64 && ago(now, self.weighed) < Duration::from_secs(30) { return }
        (self.grown, self.weighed) = (0, now);
        // Histories that went as a whole (a file deleted for good) left theirs behind.
        self.old.retain(|_, e| e.0.strong_count() > 0);
        if self.old.capacity() > self.old.len() * 4 + 1000 { self.old.shrink_to(self.old.len() * 2) }
        self.stamp_ver.retain(|_, o| o.retain_live());
        if self.stamp_ver.capacity() > self.stamp_ver.len() * 4 + 1000 { self.stamp_ver.shrink_to(self.stamp_ver.len() * 2) }
        loop {
            let (now, keep) = (self.now, self.keep);
            let readers = self.reads.values().map(Reads::bytes).sum::<usize>();
            let (mut used, mut texts, mut hashed) = (readers + self.stamp_ver.len() * 80, 0, 0);
            for q in self.files.values_mut() {
                let mut popped = 0u32;
                while q.len() > 1 && q[0].retired.is_some_and(|t| ago(now, t) > keep) {
                    let x = q.pop_front().unwrap();
                    forget(&x, &mut self.old);
                    unindex_version(&x, &mut self.stamp_ver);
                    popped += 1;
                }
                if let Some(first) = q.front() {
                    if first.late.is_active() {
                        if q.len() <= UNINDEX_AT {
                            for v in q.iter() { unindex_version(v, &mut self.stamp_ver); }
                            first.late.clear_index(IndexState::Lazy);
                        } else if popped > 0 || first.late.evicted.get() > 0 {
                            first.late.prune_below(first.id);
                        }
                        used += first.late.by_pid_bytes();
                    }
                }
                #[cfg(test)]
                if self.plain { continue }
                // Again for all: a file that was renamed is not in `warm`.
                self.freed += pack(q, now, self.spill.as_ref(), &mut self.batch);
                for v in q.iter_mut() { v.text.settle(); }
                if self.prof.is_some() {
                    texts += q.iter().map(|v| v.text.ram()).sum::<usize>();
                    hashed += q.iter().filter_map(|v| v.hash.get()).map(|h| h.len() * 8).sum::<usize>();
                }
                used += q.iter().map(|v| {
                    v.text.ram() + v.hash.get().map_or(0, |h| h.len() * 8) + 200
                }).sum::<usize>();
            }
            if let Some(sp) = &self.spill { sp.flush(&mut self.batch); }
            self.parts = [used, texts, hashed, readers];
            if used <= budget || keep <= Duration::from_secs(10) {
                if used < budget / 2 { self.keep = (keep * 5 / 4).min(KEEP); }
                return;
            }
            self.keep = (keep * 3 / 4).max(Duration::from_secs(10));
        }
    }

    fn replace_displaced(&mut self, ino: u64, wname: String, path: PathBuf, linked: bool) {
        if let Some((_, old_w, _, _)) = self.displaced.insert(ino, (Instant::now(), wname, path, linked)) {
            let sfd = self.staging_fd.as_raw_fd();
            if let Ok(oc) = CString::new(old_w.as_str()) {
                if let Some(os) = fstatat_nofollow(sfd, &oc) {
                    if os.st_ino == ino {
                        // Same inode is still kept alive under the new `wname` in `displaced`.
                        self.unlink_staging(vec![old_w]);
                    } else {
                        // Different inode under `old_w`: never delete an unread file.
                        let dst = old_w.clone();
                        self.keep_leftovers(&[(sfd, old_w, dst, os.st_size.max(0) as u64)]);
                    }
                }
            }
        }
    }

    fn keep_leftovers(&mut self, items: &[(RawFd, String, String, u64)]) -> Option<PathBuf> {
        if items.is_empty() { return None }
        let sfd = self.staging_fd.as_raw_fd();
        let start_secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let mut dir_name = format!("left-{start_secs}");
        let mut created = false;
        let mut dir_err: Option<std::io::Error> = None;
        for attempt in 0u32..1000 {
            if attempt > 0 { dir_name = format!("left-{start_secs}-{attempt}"); }
            let c = CString::new(dir_name.as_str()).unwrap();
            if unsafe { libc::mkdirat(sfd, c.as_ptr(), 0o755) } == 0 {
                created = true;
                break;
            }
            let e = std::io::Error::last_os_error();
            if e.raw_os_error() != Some(libc::EEXIST) {
                dir_err = Some(e);
                break;
            }
        }
        let left_path = self.staging.join(&dir_name);
        let left_fd = if created {
            let c = CString::new(dir_name.as_str()).unwrap();
            let fd = unsafe { libc::openat(sfd, c.as_ptr(), libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC) };
            if fd >= 0 {
                let f = unsafe { File::from_raw_fd(fd) };
                chown_owner(&f, self.owner);
                Some(f)
            } else {
                dir_err = Some(std::io::Error::last_os_error());
                None
            }
        } else { None };
        let (mut kept, mut total_bytes, mut move_errs) = (0usize, 0u64, 0usize);
        let mut last_err: Option<std::io::Error> = dir_err;
        for (src_fd, src_name, dst_name, bytes) in items {
            let (Ok(sc), Ok(dc)) = (CString::new(src_name.as_str()), CString::new(dst_name.as_str())) else { continue };
            if let Some(lfd) = &left_fd {
                if unsafe { libc::renameat2(*src_fd, sc.as_ptr(), lfd.as_raw_fd(), dc.as_ptr(), libc::RENAME_NOREPLACE) } != 0 {
                    move_errs += 1;
                    last_err = Some(std::io::Error::last_os_error());
                }
            } else {
                move_errs += 1;
            }
            kept += 1;
            total_bytes = total_bytes.saturating_add(*bytes);
        }
        let folder = if left_fd.is_some() { left_path } else { self.staging.clone() };
        let detail = if move_errs > 0 {
            let why = last_err.map_or_else(|| "unknown error".into(), |e| e.to_string());
            format!("{kept} files ({total_bytes} bytes; {move_errs} left in place: {why})")
        } else {
            format!("{kept} files ({total_bytes} bytes)")
        };
        self.note("LEFTOVER", &folder, &detail);
        use std::io::Write;
        self.log.flush().ok();
        Some(folder)
    }

    /// Inspect leftover `w<digits>` staging/displaced files in both `.git/swarmd/` and
    /// `.git/swarmd/new/` from a previous killed daemon run. Never deletes anything that could
    /// be the only copy of an edit: only empty files or files byte-for-byte identical to a file
    /// currently in the tree are unlinked. Everything else is moved into
    /// `.git/swarmd/left-<start_time>/` (with `new-` prefix for `new/` so names never collide)
    /// and logged in one `LEFTOVER` line.
    pub fn sweep_staging(&mut self) {
        let (sfd, nfd) = (self.staging_fd.as_raw_fd(), self.new_fd.as_raw_fd());
        let dirs = [(self.staging.clone(), sfd, ""), (self.staging.join("new"), nfd, "new-")];
        let mut candidates: Vec<(RawFd, String, String, u64)> = Vec::new();
        for (dir_path, dir_fd, prefix) in dirs {
            let Ok(rd) = fs::read_dir(&dir_path) else { continue };
            for e in rd.flatten() {
                let name = e.file_name();
                let bytes = name.as_bytes();
                if bytes.len() < 2 || bytes[0] != b'w' || !bytes[1..].iter().all(|b| b.is_ascii_digit()) {
                    continue;
                }
                let Ok(name_str) = name.into_string() else { continue };
                let Ok(c) = CString::new(name_str.as_str()) else { continue };
                let Some(st) = fstatat_nofollow(dir_fd, &c) else { continue };
                if (st.st_mode & libc::S_IFMT) != libc::S_IFREG { continue }
                if st.st_size == 0 {
                    unsafe { libc::unlinkat(dir_fd, c.as_ptr(), 0) };
                    continue;
                }
                let dst_name = if prefix.is_empty() { name_str.clone() } else { format!("{prefix}{name_str}") };
                candidates.push((dir_fd, name_str, dst_name, st.st_size.max(0) as u64));
            }
        }
        if candidates.is_empty() { return }
        let sizes: HashSet<usize> = candidates.iter().filter(|c| c.3 <= MAX).map(|c| c.3 as usize).collect();
        let mut tree_bodies: HashMap<(usize, u64), Vec<Bytes>> = HashMap::new();
        for q in self.files.values() {
            let Some(v) = q.back() else { continue };
            let len = v.len as usize;
            if !sizes.contains(&len) { continue }
            // Never treat an unreadable head (`None`) as identical to a leftover staging file:
            // omitting it guarantees the leftover is preserved in `left-<ts>/`.
            let Some(b) = read_text(q, q.len() - 1, &mut None) else { continue };
            let s = lines::sum(b.as_bytes());
            tree_bodies.entry((len, s)).or_default().push(b);
        }
        let mut keep: Vec<(RawFd, String, String, u64)> = Vec::new();
        for (dir_fd, name, dst_name, size) in candidates {
            let identical = size <= MAX && openat_file(dir_fd, &name, libc::O_RDONLY | libc::O_NONBLOCK, 0).ok().and_then(|mut f| {
                use std::io::Read;
                let mut buf = Vec::with_capacity(size as usize);
                f.read_to_end(&mut buf).ok()?;
                if buf.is_empty() { return Some(true) }
                let text = std::str::from_utf8(&buf).ok()?;
                let key = (text.len(), lines::sum(text.as_bytes()));
                Some(tree_bodies.get(&key).is_some_and(|vs| vs.iter().any(|b| &**b == text)))
            }).unwrap_or(false);
            if identical {
                if let Ok(c) = CString::new(name.as_str()) {
                    unsafe { libc::unlinkat(dir_fd, c.as_ptr(), 0) };
                }
            } else {
                keep.push((dir_fd, name, dst_name, size));
            }
        }
        self.keep_leftovers(&keep);
    }

    fn unlink_staging(&self, names: Vec<String>) {
        if names.is_empty() { return }
        let sync_unlink = |batch: Vec<String>| {
            let sfd = self.staging_fd.as_raw_fd();
            for name in batch {
                if let Ok(c) = CString::new(name) {
                    unsafe { libc::unlinkat(sfd, c.as_ptr(), 0) };
                }
            }
        };
        if let Some(tx) = &self.unlinker {
            // Bound total queued filenames (64 batches x <=256 names). If the thread fell
            // behind or exited, fall back to unlinking synchronously so nothing piles up.
            for chunk in names.chunks(256) {
                match tx.try_send(chunk.to_vec()) {
                    Ok(()) => {}
                    Err(TrySendError::Full(v) | TrySendError::Disconnected(v)) => sync_unlink(v),
                }
            }
            return;
        }
        sync_unlink(names);
    }

    pub fn sweep(&mut self) {
        if !self.retry_puts.is_empty() {
            let retries: Vec<_> = self.retry_puts.drain().collect();
            for (p, (body, base, why, vid, attempt)) in retries {
                if !self.files.contains_key(&p) { continue }
                self.put_disk(&p, &body, base, why, Some(vid), attempt);
            }
        }
        self.trim();
        if let Some(s) = self.spill.as_ref().filter(|_| std::env::var_os("SWARM_COUNT").is_some()) {
            let sv_bytes = self.stamp_ver.capacity() * (size_of::<Stamp>() + size_of::<StampOwners>() + 8);
            if self.weighed == self.now {
                let (mut bp_bytes, mut bp_entries, mut active_files) = (0usize, 0usize, 0usize);
                for q in self.files.values() {
                    if let Some(v) = q.front() {
                        if v.late.is_active() {
                            active_files += 1;
                            bp_bytes += v.late.by_pid_bytes();
                            bp_entries += v.late.by_pid.borrow().as_deref().map_or(0, HashMap::len);
                        }
                    }
                }
                eprintln!("old texts read back {}, of those waited for the disk {}; stamp_ver {} ({} KB), by_pid {} entries in {} files ({} KB)",
                    s.missed.load(Ordering::Relaxed), s.waited.load(Ordering::Relaxed),
                    self.stamp_ver.len(), sv_bytes / 1024, bp_entries, active_files, bp_bytes / 1024);
            } else {
                eprintln!("old texts read back {}, of those waited for the disk {}; stamp_ver {} ({} KB)",
                    s.missed.load(Ordering::Relaxed), s.waited.load(Ordering::Relaxed),
                    self.stamp_ver.len(), sv_bytes / 1024);
            }
        }
        // It keeps what was freed for itself. That is a lot after we packed much, or after a jam.
        #[cfg(target_env = "gnu")]
        if self.freed > 8 << 20 || ago(self.now, self.returned) > Duration::from_secs(10) {
            unsafe { libc::malloc_trim(0) };
            (self.freed, self.returned) = (0, self.now);
        }
        // Runs of days: keep one old log.
        let sfd = self.staging_fd.as_raw_fd();
        use std::io::Write;
        self.log.flush().ok();
        if self.log.get_ref().metadata().is_ok_and(|m| m.len() > 16 << 20) {
            let (a, b) = (CString::new("log").unwrap(), CString::new("log.1").unwrap());
            if unsafe { libc::renameat(sfd, a.as_ptr(), sfd, b.as_ptr()) } == 0 {
                if let Ok(f) = openat_file(sfd, "log", libc::O_WRONLY | libc::O_CREAT | libc::O_APPEND, 0o644) {
                    chown_owner(&f, self.owner);
                    self.log = std::io::BufWriter::new(f);
                }
            }
        }
        let old = Duration::from_secs(10);
        let (dropped, pinned) = {
            let mut h = self.held.lock().unwrap();
            let dropped = h.expire(self.now, old * 3);
            let pinned: std::collections::HashSet<u64> = h.counts.keys().copied().collect();
            (dropped, pinned)
        };
        drop(dropped);
        // By `age`: after a jam a late save still looks for where its file went.
        let jam = self.jam;
        self.moved.retain(|_, x| ago(self.now, x.0.max(jam)) < old);
        self.left_for.retain(|_, x| ago(self.now, x.0.max(jam)) < KEEP);
        self.went.retain(|_, x| ago(self.now, x.0.max(jam)) < old);
        let now = self.now;
        self.gone.retain(|p, t| ago(now, *t) < old || {
            if !p.exists() { self.files.remove(p); }
            false
        });
        let minute = At::before(self.now, old * 6);
        self.done.retain(|_, t| t.0 > minute);
        // At the start every file is in here.
        if self.done.capacity() > self.done.len() * 4 + 1000 { self.done.shrink_to(self.done.len() * 2) }
        self.awaited.retain(|_, x| ago(self.now, x.0) < old * 3);
        let mut gone_loose = vec![];
        self.loose.retain(|&ino, x| {
            let keep = ago(self.now, x.closed) < old * 3 || pinned.contains(&ino);
            if !keep && !x.filed { gone_loose.push((x.who.clone(), x.closed, ino)); }
            keep
        });
        for (who, closed, ino) in gone_loose { self.unwait_loose(&who, closed, ino); }
        self.swaps.retain(|_, n| *n > 0);
        self.left.retain(|_, n| *n > 0);
        if self.lines.len() > self.lines_most {
            self.lines.retain(|w| Arc::strong_count(w) > 1);
            self.lines_most = self.lines.len() * 2 + 1000;
        }
        // What was read long ago counts for longer while we remember that version: a slow agent
        // may save after ten minutes, and a peer may have saved in the ninth.
        // A read counts for `keep` at least, so looking forty times in that span is often enough.
        let (now, keep) = (self.now, self.keep);
        let due = ago(now, self.aged) >= keep / 40;
        if due {
            self.aged = now;
            self.fold_ended();
            for v in self.reads.values_mut() { if let Reads::Big(b) = v { b.rest() } }
        }
        let mut aged: std::collections::HashSet<Stamp> = if due { self.reads.iter().filter(|(_, v)| v.has_older(now, keep)).map(|x| *x.0).collect() } else { Default::default() };
        if !aged.is_empty() {
            let live: std::collections::HashSet<Stamp> = self.files.values().flatten().flat_map(|v| v.stamps.iter()).filter(|s| aged.remove(s)).copied().collect();
            self.reads.retain(|s, v| {
                let most = if live.contains(s) { keep * 6 } else { keep };
                v.retain_recent(now, most);
                if v.is_empty() { unlist(&mut self.read_inos, s); }
                !v.is_empty()
            });
        }
        // Processes come and go, and nothing says when one has gone. When the list has doubled,
        // make it anew from the reads that are still on record.
        if due && self.born.len() > 2 * self.known + 4096 {
            self.born.clear();
            for v in self.reads.values() {
                v.for_each(|x| {
                    let t: Instant = x.1.min(x.3).into();
                    x.0.iter().for_each(|&pid| { self.born.entry(pid).and_modify(|b| *b = t.min(*b)).or_insert(t); });
                });
            }
            self.known = self.born.len();
        }
        let mut expired = Vec::new();
        self.displaced.retain(|_, x| ago(self.now, x.0) < old || {
            expired.push(std::mem::take(&mut x.1));
            false
        });
        self.unlink_staging(expired);
        clean_new_dir(self.new_fd.as_raw_fd(), old, self.seq_start, self.seq);
    }
}

pub(crate) fn quote(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + s.len() / 16 + 2);
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o += "\\\"",
            '\\' => o += "\\\\",
            '\n' => o += "\\n",
            c if (c as u32) < 32 => o += &format!("\\u{:04x}", c as u32),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

/// Raise the limit on open files as far as we may.
pub fn allow_many_files() {
    unsafe {
        let mut l: libc::rlimit = std::mem::zeroed();
        libc::getrlimit(libc::RLIMIT_NOFILE, &mut l);
        l.rlim_cur = l.rlim_max.max(1 << 19);
        // Above the hard limit needs a privilege the service does not have.
        if libc::setrlimit(libc::RLIMIT_NOFILE, &libc::rlimit { rlim_max: l.rlim_cur, ..l }) != 0 {
            l.rlim_cur = l.rlim_max;
            libc::setrlimit(libc::RLIMIT_NOFILE, &l);
        }
    }
}

#[test]
fn staging_startup_sweep_preserves_unique() {
    let dir = Path::new("/dev/shm").join(format!("swarmd-sweep-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let staging = dir.join(".git/swarmd");
    let new_dir = staging.join("new");
    fs::create_dir_all(&new_dir).unwrap();
    let in_tree = "line 1\nline 2\n";
    let unique_staging = "line 1\nONLY-IN-DISPLACED\n";
    let unique_new = "line 1\nONLY-IN-NEW-STAGING\n";
    fs::write(dir.join("a.txt"), in_tree).unwrap();
    // Both staging/ and staging/new/ have empty, duplicate, and colliding unique w3 files.
    fs::write(staging.join("w1"), "").unwrap();
    fs::write(staging.join("w2"), in_tree).unwrap();
    fs::write(staging.join("w3"), unique_staging).unwrap();
    fs::write(new_dir.join("w1"), "").unwrap();
    fs::write(new_dir.join("w2"), in_tree).unwrap();
    fs::write(new_dir.join("w3"), unique_new).unwrap();
    fs::write(staging.join("conflict-1"), "keep").unwrap();
    fs::write(staging.join("wfoo"), "keep").unwrap();

    let tree = open_tree(&dir, &staging).unwrap();
    // open_tree must NOT blindly delete leftover w* in staging/new.
    assert!(new_dir.join("w3").exists());
    let sfd = tree.staging_fd.as_raw_fd();
    let log = openat_file(sfd, "log", libc::O_WRONLY | libc::O_CREAT | libc::O_APPEND, 0o644).unwrap();
    let mut core = Core::new(dir.clone(), staging.clone(), tree, log, None, Arc::new(AtomicI32::new(-1)), -1, Default::default(), Default::default());
    core.found(&dir.join("a.txt"));
    core.sweep_staging();

    // Empty and byte-for-byte duplicate staging files are removed from both folders;
    // both unique w3 files are preserved without colliding as left-*/w3 and left-*/new-w3.
    for p in [staging.join("w1"), staging.join("w2"), staging.join("w3"), new_dir.join("w1"), new_dir.join("w2"), new_dir.join("w3")] {
        assert!(!p.exists(), "expected {} removed or moved", p.display());
    }
    assert!(staging.join("conflict-1").exists());
    assert!(staging.join("wfoo").exists());
    let left_dirs: Vec<_> = fs::read_dir(&staging).unwrap().flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("left-"))
        .map(|e| e.path()).collect();
    assert_eq!(left_dirs.len(), 1, "expected one left-<ts> dir, got {left_dirs:?}");
    assert_eq!(fs::read_to_string(left_dirs[0].join("w3")).unwrap(), unique_staging);
    assert_eq!(fs::read_to_string(left_dirs[0].join("new-w3")).unwrap(), unique_new);
    let log_text = fs::read_to_string(staging.join("log")).unwrap();
    let folder_name = left_dirs[0].file_name().unwrap().to_string_lossy();
    assert!(log_text.contains("LEFTOVER") && log_text.contains(folder_name.as_ref()) && log_text.contains("2 files"),
        "missing LEFTOVER log entry: {log_text}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn unreadable_head_never_deletes_leftover_or_skips_put() {
    let dir = Path::new("/dev/shm").join(format!("swarmd-unreadable-seam-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let staging = dir.join(".git/swarmd");
    let new_dir = staging.join("new");
    fs::create_dir_all(&new_dir).unwrap();
    let in_tree: String = (0..60).map(|i| format!("line {i} of a file that stays readable\n")).collect();
    let a = dir.join("a.txt");
    fs::write(&a, &in_tree).unwrap();
    // Identical bytes to `a.txt` in staging/ and staging/new/.
    fs::write(staging.join("w9"), &in_tree).unwrap();
    fs::write(new_dir.join("w9"), &in_tree).unwrap();

    let tree = open_tree(&dir, &staging).unwrap();
    let sfd = tree.staging_fd.as_raw_fd();
    let log = openat_file(sfd, "log", libc::O_WRONLY | libc::O_CREAT | libc::O_APPEND, 0o644).unwrap();
    let mut core = Core::new(dir.clone(), staging.clone(), tree, log, None, Arc::new(AtomicI32::new(-1)), -1, Default::default(), Default::default());
    core.found(&a);
    // Spoil `a.txt`'s head so `read_text` returns `None`.
    core.lose(&a, true);
    assert!(read_text(&core.files[&a], core.files[&a].len() - 1, &mut None).is_none());

    // 1. `sweep_staging` must NOT treat unreadable head as matching `w9`: both leftovers must be kept.
    core.sweep_staging();
    let left_dirs: Vec<_> = fs::read_dir(&staging).unwrap().flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("left-"))
        .map(|e| e.path()).collect();
    assert_eq!(left_dirs.len(), 1, "expected one left-<ts> dir, got {left_dirs:?}");
    assert_eq!(fs::read_to_string(left_dirs[0].join("w9")).unwrap(), in_tree);
    assert_eq!(fs::read_to_string(left_dirs[0].join("new-w9")).unwrap(), in_tree);

    // 2. `put_disk` flushing a deferred/retried version whose head became unreadable must still
    //    write `body` to disk (never skip it and never write empty bytes), and must not mark
    //    the unreadable version as published.
    let merged: Bytes = format!("{in_tree}merged edit\n").into();
    let none: Stamp = (0, 0, 0);
    core.push(&a, merged.clone(), none, Arc::new([]), 1, Why::Merged);
    let vid = core.files[&a].back().unwrap().id;
    core.lose(&a, true);
    assert!(read_text(&core.files[&a], core.files[&a].len() - 1, &mut None).is_none());
    core.pending_puts.insert(a.clone(), (merged.clone(), 1, Why::Merged, vid));
    core.flush_put(&a);
    assert_eq!(fs::read_to_string(&a).unwrap(), &*merged, "put_disk skipped or corrupted write when head was unreadable");
    assert!(!core.files[&a].back().unwrap().published, "unreadable version must not be marked published");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn weak_indexes_reclaim_deleted_and_settled_hists() {
    let dir = Path::new("/dev/shm").join(format!("swarmd-weak-reclaim-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let staging = dir.join(".git/swarmd");
    fs::create_dir_all(&staging).unwrap();
    let tree = open_tree(&dir, &staging).unwrap();
    let sfd = tree.staging_fd.as_raw_fd();
    let log = openat_file(sfd, "log", libc::O_WRONLY | libc::O_CREAT | libc::O_APPEND, 0o644).unwrap();
    let mut core = Core::new(dir.clone(), staging.clone(), tree, log, None, Arc::new(AtomicI32::new(-1)), -1, Default::default(), Default::default());

    let save_file = |core: &mut Core, p: &Path, text: &str, pid: i32| {
        let prev = fs::metadata(p).ok().map(|m| stamp_of(&m));
        let who: Line = Arc::new([pid]);
        if let Some(s) = prev {
            core.handle(Ev::Opened { who: who.clone(), stamp: s, path: Some(p.to_path_buf()), again: false });
        }
        let mut f = fs::OpenOptions::new().read(true).write(true).create(true).truncate(true).open(p).unwrap();
        use std::io::Write;
        f.write_all(text.as_bytes()).unwrap();
        let (st, body) = slurp(&f).unwrap();
        core.handle(Ev::Closed { path: p.to_path_buf(), tid: pid, who, opened: prev, since: core.now, stamp: st, body, pin: f, mode: CloseMode::Normal, reclosed: false, open: 0 });
    };

    // 1. 1,000 files with 3 saves each (4 versions, 3 retired), deleted, then swept + trimmed:
    //    both `stamp_ver` and `old` must become empty and a Weak to one Hist must have no owner.
    let mut paths = Vec::with_capacity(1000);
    for i in 0..1000 {
        let p = dir.join(format!("f{i}.txt"));
        fs::write(&p, format!("init {i}\n")).unwrap();
        core.found(&p);
        for k in 1..=3 {
            core.now += Duration::from_millis(1);
            core.at = core.now;
            save_file(&mut core, &p, &format!("init {i}\nsave {k}\n"), 100 + k);
        }
        paths.push(p);
    }
    let w_one = std::rc::Rc::downgrade(&core.files[&paths[0]].back().unwrap().late);
    assert!(w_one.upgrade().is_some());
    // Short histories (4 versions <= INDEX_AT) pay 0 entries in `stamp_ver` while still populating `old`.
    assert!(core.stamp_ver.is_empty() && core.old.len() >= 2000, "sv={} old={}", core.stamp_ver.len(), core.old.len());
    for p in &paths {
        fs::remove_file(p).unwrap();
        core.handle(Ev::Gone(p.clone()));
    }
    core.now += Duration::from_secs(15);
    core.at = core.now;
    core.sweep();
    core.now += Duration::from_secs(35);
    core.at = core.now;
    core.trim();
    assert!(core.files.is_empty());
    assert!(core.stamp_ver.is_empty(), "stamp_ver leaked {} entries", core.stamp_ver.len());
    assert!(core.old.is_empty(), "old leaked {} entries", core.old.len());
    assert!(w_one.upgrade().is_none(), "deleted Hist still alive");

    // 1b. Hot files promoted past `INDEX_AT` (so both `stamp_ver` and `by_pid` are populated):
    //     deleting them and trimming empties both maps and drops the Hist; cooling an active file
    //     down to <= UNINDEX_AT demotes it back to Lazy and clears `stamp_ver` + `by_pid`.
    let hot = dir.join("hot.txt");
    fs::write(&hot, "h0\n").unwrap();
    core.found(&hot);
    for k in 1..=(INDEX_AT + 4) {
        core.now += Duration::from_millis(1);
        core.at = core.now;
        save_file(&mut core, &hot, &format!("h0\nstep {k}\n"), 1000 + k as i32);
    }
    let w_hot = std::rc::Rc::downgrade(&core.files[&hot].back().unwrap().late);
    assert!(core.by_pid_active(&hot));
    assert!(core.stamp_ver.len() > INDEX_AT && core.old.len() >= INDEX_AT);
    // Demote via trim after KEEP expires: q shrinks to 1 <= UNINDEX_AT -> demotes to Lazy, 0 bytes.
    core.now += KEEP + Duration::from_secs(10);
    core.at = core.now;
    core.trim();
    assert!(!core.by_pid_active(&hot) && core.by_pid_enabled(&hot));
    assert!(core.stamp_ver.is_empty() && core.old.is_empty());
    // Promote again, then delete whole file and verify Weak reclamation.
    for k in 1..=(INDEX_AT + 4) {
        core.now += Duration::from_millis(1);
        core.at = core.now;
        save_file(&mut core, &hot, &format!("h0\nagain {k}\n"), 2000 + k as i32);
    }
    assert!(core.by_pid_active(&hot) && core.stamp_ver.len() > INDEX_AT);
    fs::remove_file(&hot).unwrap();
    core.handle(Ev::Gone(hot.clone()));
    core.now += Duration::from_secs(15);
    core.at = core.now;
    core.sweep();
    core.now += Duration::from_secs(35);
    core.at = core.now;
    core.trim();
    assert!(core.stamp_ver.is_empty() && core.old.is_empty() && w_hot.upgrade().is_none());

    // 2a. Single retired version (1 in old), deleted, then trimmed.
    let single = dir.join("single.txt");
    fs::write(&single, "v0\n").unwrap();
    core.found(&single);
    core.now += Duration::from_millis(10);
    core.at = core.now;
    save_file(&mut core, &single, "v0\nv1\n", 200);
    let w_single = std::rc::Rc::downgrade(&core.files[&single].back().unwrap().late);
    assert_eq!(core.old.len(), 1);
    assert!(core.stamp_ver.is_empty());
    fs::remove_file(&single).unwrap();
    core.handle(Ev::Gone(single.clone()));
    core.now += Duration::from_secs(15);
    core.sweep();
    core.now += Duration::from_secs(35);
    core.trim();
    assert!(core.stamp_ver.is_empty() && core.old.is_empty() && w_single.upgrade().is_none());

    // 2b. Rejoined file via `settle`: older half's Hist is freed immediately on trim even while
    //     the rejoined file lives, and deleting the rejoined file empties both maps.
    let a = dir.join("a.txt");
    let b = dir.join("b.txt");
    fs::write(&a, "l1\nl2\nl3\nl4\nl5\n").unwrap();
    core.found(&a);
    core.now += Duration::from_millis(10);
    core.at = core.now;
    save_file(&mut core, &a, "l1\nl2\nl3\nl4\nl5\nfrom-a\n", 301);
    let w_a_orig = std::rc::Rc::downgrade(&core.files[&a].back().unwrap().late);
    // Rename a -> b, create a distinct history at a (with a retired version too), then rename b
    // back onto a within `recent` so Ev::Moved takes the `rejoined` branch (`settle`).
    fs::rename(&a, &b).unwrap();
    core.handle(Ev::Moved { from: Some(a.clone()), to: Some(b.clone()), dir: false });
    save_file(&mut core, &a, "x1\nx2\nx3\nx4\nx5\n", 302);
    save_file(&mut core, &a, "x1\nx2\nx3\nx4\nx5\nx6\n", 302);
    let w_split_a = std::rc::Rc::downgrade(&core.files[&a].back().unwrap().late);
    assert!(!w_a_orig.ptr_eq(&w_split_a));
    fs::rename(&b, &a).unwrap();
    core.handle(Ev::Moved { from: Some(b.clone()), to: Some(a.clone()), dir: false });
    let w_joined = std::rc::Rc::downgrade(&core.files[&a].back().unwrap().late);
    // `settle` absorbs `w_split_a` into `w_a_orig`: `w_split_a` must have strong_count == 0 already.
    assert!(w_split_a.upgrade().is_none() && w_joined.ptr_eq(&w_a_orig));
    core.now += Duration::from_secs(35);
    core.trim();
    assert!(w_joined.upgrade().is_some());
    assert!(w_split_a.upgrade().is_none());
    // Now delete the rejoined file and verify everything reclaims to 0.
    fs::remove_file(&a).unwrap();
    core.handle(Ev::Gone(a.clone()));
    core.now += Duration::from_secs(15);
    core.sweep();
    core.now += Duration::from_secs(35);
    core.trim();
    assert!(core.stamp_ver.is_empty(), "stamp_ver leaked {} entries after settle+delete", core.stamp_ver.len());
    assert!(core.old.is_empty(), "old leaked {} entries after settle+delete", core.old.len());
    assert!(w_a_orig.upgrade().is_none() && w_split_a.upgrade().is_none() && w_joined.upgrade().is_none());

    // 3a. Deleted file returning within the `gone` grace window (< 10 s), even with a `trim()` in between:
    //     `files` still holds a strong `Rc<Hist>`, so `old`/`stamp_ver` stay live and a reader who read
    //     before deletion still merges its edit with a peer's pre-deletion edit.
    let ret = dir.join("return_soon.txt");
    let base = "line 1\nline 2\nline 3\nline 4\nline 5\nline 6\nline 7\nline 8\n";
    fs::write(&ret, base).unwrap();
    core.found(&ret);
    let s0 = stamp_of(&fs::metadata(&ret).unwrap());
    let who_a: Line = Arc::new([401]);
    core.handle(Ev::Opened { who: who_a.clone(), stamp: s0, path: Some(ret.clone()), again: false });
    // Peer 402 saves an edit before deletion.
    save_file(&mut core, &ret, &base.replacen("line 6\n", "line 6 peer\n", 1), 402);
    // Delete `ret`, then run `trim()` (forced via `weighed`) while still inside the 10 s grace window.
    fs::remove_file(&ret).unwrap();
    core.handle(Ev::Gone(ret.clone()));
    core.now += Duration::from_secs(5);
    core.at = core.now;
    core.weighed = core.now - Duration::from_secs(60);
    core.trim();
    assert!(!core.old.is_empty(), "live gone file must keep old index during grace window");
    // Reader 401 recreates `ret` from `base` with its own edit -> must merge with peer 402's edit.
    let mut f = fs::OpenOptions::new().read(true).write(true).create_new(true).open(&ret).unwrap();
    use std::io::Write;
    let edit_a = base.replacen("line 2\n", "line 2 mine\n", 1);
    f.write_all(edit_a.as_bytes()).unwrap();
    let (sa, ba) = slurp(&f).unwrap();
    core.handle(Ev::Closed { path: ret.clone(), tid: 401, who: who_a, opened: None, since: core.now, stamp: sa, body: ba, pin: f, mode: CloseMode::Normal, reclosed: false, open: 0 });
    let on_disk = fs::read_to_string(&ret).unwrap();
    assert!(on_disk.contains("line 2 mine\n") && on_disk.contains("line 6 peer\n"),
        "returning file within grace window lost edit:\n{on_disk}");

    // 3b. Deleted file dropped after > 10 s and recreated within 10 minutes (+60 s):
    //     indexes reclaim cleanly, and once recreated colliding edits merge with 0 lost.
    fs::remove_file(&ret).unwrap();
    core.handle(Ev::Gone(ret.clone()));
    core.now += Duration::from_secs(15);
    core.at = core.now;
    core.sweep();
    core.now += Duration::from_secs(45);
    core.at = core.now;
    core.trim();
    assert!(core.files.is_empty() && core.stamp_ver.is_empty() && core.old.is_empty());
    // Recreate at +60 s (< 10 min) and run two colliding saves.
    save_file(&mut core, &ret, base, 500);
    let s_new = stamp_of(&fs::metadata(&ret).unwrap());
    let who1: Line = Arc::new([501]);
    let who2: Line = Arc::new([502]);
    core.handle(Ev::Opened { who: who1.clone(), stamp: s_new, path: Some(ret.clone()), again: false });
    core.handle(Ev::Opened { who: who2.clone(), stamp: s_new, path: Some(ret.clone()), again: false });
    let mut f1 = fs::OpenOptions::new().read(true).write(true).truncate(true).open(&ret).unwrap();
    f1.write_all(base.replacen("line 2\n", "line 2 recreated-1\n", 1).as_bytes()).unwrap();
    let (st1, b1) = slurp(&f1).unwrap();
    core.handle(Ev::Closed { path: ret.clone(), tid: 501, who: who1, opened: Some(s_new), since: core.now, stamp: st1, body: b1, pin: f1, mode: CloseMode::Normal, reclosed: false, open: 0 });
    let mut f2 = fs::OpenOptions::new().read(true).write(true).truncate(true).open(&ret).unwrap();
    f2.write_all(base.replacen("line 7\n", "line 7 recreated-2\n", 1).as_bytes()).unwrap();
    let (st2, b2) = slurp(&f2).unwrap();
    core.handle(Ev::Closed { path: ret.clone(), tid: 502, who: who2, opened: Some(s_new), since: core.now, stamp: st2, body: b2, pin: f2, mode: CloseMode::Normal, reclosed: false, open: 0 });
    let final_text = fs::read_to_string(&ret).unwrap();
    assert!(final_text.contains("line 2 recreated-1\n") && final_text.contains("line 7 recreated-2\n"),
        "recreated file within 10 min lost edit:\n{final_text}");
    assert!(core.by_pid_enabled(&ret));

    let _ = fs::remove_dir_all(&dir);
}

/// A program brings back an old text while 200,000 other files were read lately. Only who read this file matters.
#[test]
fn an_undo_does_not_look_at_every_read() {
    let dir = Path::new("/dev/shm").join(format!("swarmd-undo-cost-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let staging = dir.join(".git/swarmd");
    fs::create_dir_all(&staging).unwrap();
    let tree = open_tree(&dir, &staging).unwrap();
    let log = openat_file(tree.staging_fd.as_raw_fd(), "log", libc::O_WRONLY | libc::O_CREAT | libc::O_APPEND, 0o644).unwrap();
    let mut core = Core::new(dir.clone(), staging.clone(), tree, log, None, Arc::new(AtomicI32::new(-1)), -1, Default::default(), Default::default());
    let p = dir.join("f.txt");
    fs::write(&p, "one\n").unwrap();
    core.found(&p);
    let (t0, who): (Instant, Line) = (core.now, Arc::new([7000]));
    let first = core.files[&p][0].stamps.last().copied().unwrap();
    let second: Stamp = (first.0 + 1, first.1 + 1, 4);
    (core.now, core.at, core.began) = (t0 + Duration::from_millis(100), t0 + Duration::from_millis(100), t0 + Duration::from_millis(50));
    core.merge(p.clone(), "two\n".into(), second, Arc::new([7001]), true);
    (core.now, core.at) = (t0 + Duration::from_millis(200), t0 + Duration::from_millis(200));
    core.handle(Ev::Opened { who: who.clone(), stamp: second, path: Some(p.clone()), again: false });
    for i in 0..200_000 {
        core.handle(Ev::Opened { who: Arc::new([10_000 + i]), stamp: (1 << 40 | i as u64, 1, 1), path: None, again: false });
    }
    (core.now, core.at, core.began) = (t0 + Duration::from_millis(300), t0 + Duration::from_millis(300), t0 + Duration::from_millis(250));
    // The long way looks at them all, which is what this is about.
    UNCHECKED_HERE.set(true);
    let t = Instant::now();
    for _ in 0..300 { core.infer(&p, "one\n", &who, true); }
    let took = t.elapsed();
    let _ = fs::remove_dir_all(&dir);
    assert!(took < Duration::from_millis(300), "300 saves took {took:?}");
}

/// One program that reads 40 versions of a file, such as many agents in one process. Finding out which one
/// its save was made from must not keep the line hashes of all of them.
#[test]
fn hashes_of_old_versions_have_a_limit() {
    let dir = Path::new("/dev/shm").join(format!("swarmd-hash-room-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let staging = dir.join(".git/swarmd");
    fs::create_dir_all(&staging).unwrap();
    let tree = open_tree(&dir, &staging).unwrap();
    let log = openat_file(tree.staging_fd.as_raw_fd(), "log", libc::O_WRONLY | libc::O_CREAT | libc::O_APPEND, 0o644).unwrap();
    let mut core = Core::new(dir.clone(), staging.clone(), tree, log, None, Arc::new(AtomicI32::new(-1)), -1, Default::default(), Default::default());
    let p = dir.join("f.txt");
    let text = |v: usize| (0..150).map(|l| format!("line {l} of version {v}\n")).collect::<String>();
    fs::write(&p, text(0)).unwrap();
    core.found(&p);
    let (t0, who): (Instant, Line) = (core.now, Arc::new([7000]));
    let ms = |n: usize| t0 + Duration::from_millis(n as u64);
    let mut stamp = core.files[&p][0].stamps.last().copied().unwrap();
    // Checking each shortcut the long way takes minutes here.
    UNCHECKED_HERE.set(true);
    for v in 1..=40 {
        (core.now, core.at) = (ms(v * 10), ms(v * 10));
        core.handle(Ev::Opened { who: who.clone(), stamp, path: Some(p.clone()), again: false });
        (core.now, core.at, core.began) = (ms(v * 10 + 5), ms(v * 10 + 5), ms(v * 10 + 4));
        stamp = (stamp.0 + 1, stamp.1 + 1, 1);
        core.merge(p.clone(), text(v).into(), stamp, Arc::new([8000 + v as i32]), true);
    }
    let kept = |core: &Core| core.files[&p].iter().filter_map(|v| v.hash.get()).map(|h| h.len() * 8).sum::<usize>();
    core.files.get_mut(&p).unwrap().iter_mut().for_each(|v| v.hash = OnceCell::new());
    core.hash_room.set(12_000); // ten of them
    core.infer(&p, &text(50).replace("line 7 ", "my line 7 "), &who, true);
    let kept = kept(&core);
    let _ = fs::remove_dir_all(&dir);
    assert!((1..=13_200).contains(&kept), "keeps {kept} bytes");
}

/// Two threads of one program. A writes in place, and hears late that it was closed. Before that B saves,
/// and the program reads that. A's text is closer to B's save than to what A read, but it can't be made from it.
#[test]
fn a_save_is_not_made_from_what_was_read_after_it() {
    let dir = Path::new("/dev/shm").join(format!("swarmd-read-after-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let staging = dir.join(".git/swarmd");
    fs::create_dir_all(&staging).unwrap();
    let tree = open_tree(&dir, &staging).unwrap();
    let log = openat_file(tree.staging_fd.as_raw_fd(), "log", libc::O_WRONLY | libc::O_CREAT | libc::O_APPEND, 0o644).unwrap();
    let mut core = Core::new(dir.clone(), staging.clone(), tree, log, None, Arc::new(AtomicI32::new(-1)), -1, Default::default(), Default::default());
    let p = dir.join("f.txt");
    let start = "one\ntwo\nthree\nfour\nfive\nsix\nseven\neight\n";
    fs::write(&p, start).unwrap();
    core.found(&p);
    let (t0, who): (Instant, Line) = (core.now, Arc::new([7000]));
    let ms = |n: u64| t0 + Duration::from_millis(n);
    let first = core.files[&p][0].stamps.last().copied().unwrap();
    let time = |core: &mut Core, n: u64| (core.now, core.at) = (ms(n), ms(n));
    time(&mut core, 100);
    core.handle(Ev::Opened { who: who.clone(), stamp: first, path: Some(p.clone()), again: false });
    // B takes out two lines and changes a third.
    time(&mut core, 300);
    (core.began, core.tid, core.wrote) = (ms(250), 7002, Some(ms(290)));
    let b: Stamp = (first.0 + 1, first.1 + 1, 1);
    core.merge(p.clone(), "one\ntwo\nthree by B\nfour\nfive\nsix\n".into(), b, who.clone(), true);
    time(&mut core, 400);
    core.handle(Ev::Opened { who: who.clone(), stamp: b, path: Some(p.clone()), again: false });
    // A takes out the same two lines. It had written that at 280.
    time(&mut core, 500);
    (core.began, core.tid, core.wrote) = (ms(200), 7001, Some(ms(280)));
    core.merge(p.clone(), "one\ntwo\nthree\nfour\nfive\nsix\n".into(), (first.0 + 2, first.1, 2), who.clone(), true);
    let q = &core.files[&p];
    assert_eq!(&*body(q, q.len() - 1), "one\ntwo\nthree by B\nfour\nfive\nsix\n");
    let _ = fs::remove_dir_all(&dir);
}

/// Exit code that tells systemd not to start us again.
const NO_PROJECT: i32 = 3;

pub fn run(root: &Path) {
    let off = |e: std::io::Error| -> ! { eprintln!("swarmd: {e}"); std::process::exit(NO_PROJECT) };
    let die = |what: &str, e: std::io::Error| -> ! { eprintln!("swarmd: {what}: {e}"); std::process::exit(1) };
    let root = project::root(root).unwrap_or_else(|e| off(e));
    let staging = project::state(&root).unwrap_or_else(|e| off(e));
    let stop = Arc::new(Stop::default());
    stop.listen();
    // Before the first fanotify group. When we are killed, the kernel closes the newest first, and
    // closing this one waits for every program that waits on a group. Those have to go first.
    let ino = unsafe { libc::inotify_init1(libc::IN_CLOEXEC) };
    assert!(ino >= 0, "inotify_init1: {}", std::io::Error::last_os_error());
    let fd = group();
    if fd < 0 {
        let why = std::io::Error::last_os_error();
        eprintln!("swarmd: fanotify_init failed: {why}");
        if why.kind() == std::io::ErrorKind::PermissionDenied {
            eprintln!("swarmd: fanotify permission events need CAP_SYS_ADMIN. Run with sudo or add --cap-add SYS_ADMIN to the daemon container. If already set, check seccomp.");
        }
        std::process::exit(1);
    }
    let fan = Arc::new(AtomicI32::new(fd));
    let shards = Arc::new(init_shards());
    let tree = open_tree(&root, &staging).unwrap_or_else(|e| die(&staging.display().to_string(), e));
    let sfd = tree.staging_fd.as_raw_fd();
    let _on = alert::on(sfd, tree.owner).unwrap_or_else(|e| die("cannot start", e));
    let log = openat_file(sfd, "log", libc::O_WRONLY | libc::O_CREAT | libc::O_APPEND, 0o644)
        .unwrap_or_else(|e| die(&staging.join("log").display().to_string(), e));
    chown_owner(&log, tree.owner);
    let trace = std::env::var_os("SWARM_TRACE").map(|_| {
        let f = openat_file(sfd, "trace.jsonl", libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC, 0o644)
            .unwrap_or_else(|e| die(&staging.join("trace.jsonl").display().to_string(), e));
        chown_owner(&f, tree.owner);
        f
    });
    // Every waiting program costs a file descriptor.
    allow_many_files();
    let (tx, rx) = channel();
    let load = Arc::new(Load::new());
    let (held, watches): (Held, Arc<Mutex<HashMap<i32, PathBuf>>>) = Default::default();
    let staging_fd = tree.staging_fd.clone();
    let mut core = Core::new(root.clone(), staging.clone(), tree, log, trace, fan.clone(), ino, watches.clone(), held.clone());
    // Merging comes before the programs whose saves it merges, or a busy machine falls ever
    // further behind. The threads started below inherit this.
    unsafe { libc::setpriority(libc::PRIO_PROCESS, 0, -20) };
    let swapped: Arc<Swapped> = Default::default();
    core.shards = shards.clone();
    core.swapped = swapped.clone();
    let watches_ready: Arc<std::sync::OnceLock<std::time::SystemTime>> = Arc::new(std::sync::OnceLock::new());
    {
        let (utx, urx) = sync_channel::<Vec<String>>(64);
        let sfd_file = staging_fd.clone();
        std::thread::Builder::new().name("unlink".into()).spawn(move || {
            let sfd = sfd_file.as_raw_fd();
            while let Ok(names) = urx.recv() {
                for name in names {
                    if let Ok(c) = CString::new(name) {
                        unsafe { libc::unlinkat(sfd, c.as_ptr(), 0) };
                    }
                }
            }
        }).unwrap();
        core.unlinker = Some(utx);
    }
    { let (f, sh, w, r, st, h, sw, sp, ld, wr, t) = (fan.clone(), shards, watches.clone(), root.clone(), staging_fd.clone(), held, swapped, stop.clone(), load.clone(), watches_ready.clone(), tx.clone()); std::thread::Builder::new().name("gate".into()).spawn(move || gate(f, sh, w, r, st, h, sw, sp, ld, wr, t)).unwrap(); }
    { let (h, r) = (core.held.clone(), root.clone()); std::thread::Builder::new().name("names".into()).spawn(move || names(ino, watches, h, r, tx)).unwrap(); }
    core.adopt(&root);
    core.sweep_staging();
    watch_fd(fan.load(Ordering::SeqCst), staging_fd.as_raw_fd());
    let _ = watches_ready.set(std::time::SystemTime::now() + Duration::from_millis(20));
    core.stats = stats::Stats::start(&root)
        .inspect_err(|e| eprintln!("swarmd: status unavailable: {e}")).ok();
    alive("READY=1");
    if !may_look() { eprintln!("swarmd: without CAP_SYS_PTRACE a save can be lost when another program holds a copy of the open file"); }
    println!("swarmd: watching {} ({} files)", root.display(), core.files.len());
    // The sweep looks at everything we remember. With much to remember it runs less often, so
    // that it never takes more than a fiftieth of this thread. After `QUIET` without news only old
    // versions are left to forget, so an idle daemon sweeps once a minute (and on the next event).
    const QUIET: Duration = Duration::from_secs(90);
    let (mut swept, mut tidied, mut heard) = (Instant::now(), Instant::now(), Instant::now());
    let mut pace = Duration::from_secs(1);
    let batch_max = std::env::var("SWARM_BATCH").ok().and_then(|v| v.parse::<usize>().ok()).unwrap_or(8192).max(1);
    let mut last_news = Instant::now();
    // When we last said that we are behind.
    let mut complained = None::<Instant>;
    loop {
        if let Some(since) = stop.asked() {
            // The news of a rename comes by another way than that of a close, so listen a little longer.
            let all = stop.quiet.load(Ordering::SeqCst) && last_news.elapsed() > Duration::from_millis(150);
            if all || since > LAST_MERGES {
                core.flush_all_puts();
                core.now = Instant::now();
                core.sweep();
                if let Some(stats) = &mut core.stats { stats.publish().ok(); }
                let all = all && core.retry_puts.is_empty() && !stop.cut_short.load(Ordering::SeqCst);
                std::io::Write::flush(&mut core.log).ok();
                alert::stopped(sfd, core.owner, all);
                println!("swarmd: stopped, {}", if all { "and everything saved is merged" } else { "but not everything saved is merged" });
                std::process::exit(0);
            }
        }
        let next = rx.try_recv().or_else(|_| {
            use std::io::Write;
            core.log.flush().ok();
            let next = rx.recv_timeout(Duration::from_millis(if stop.asked().is_some() { 20 } else { 500 }));
            load.idle();
            next
        });
        // How old the news is that we work on now.
        let lag = next.as_ref().map_or(Duration::ZERO, |x| x.0.elapsed());
        match next {
            Ok(first) => {
                last_news = Instant::now();
                if heard.elapsed() > QUIET {
                    core.now = core.now.max(first.0);
                    core.sweep();
                    tidied = Instant::now();
                }
                heard = Instant::now();
                match rx.try_recv() {
                    Err(_) => core.handle_one(first, Some(&load)),
                    Ok(second) => {
                        let mut batch = Vec::with_capacity(64);
                        batch.push(first);
                        batch.push(second);
                        // No more than fits in a second, or `status` takes us for dead when we are behind.
                        let most = batch_max.min((1_000_000 / load.each.load(Ordering::Relaxed).max(1)) as usize).max(2);
                        while batch.len() < most {
                            match rx.try_recv() {
                                Ok(ev) => batch.push(ev),
                                Err(_) => break,
                            }
                        }
                        core.handle_batch(batch, Some(&load));
                    }
                }
            }
            Err(RecvTimeoutError::Timeout) => core.now = Instant::now(),
            Err(RecvTimeoutError::Disconnected) => return,
        }
        if swept.elapsed() > Duration::from_secs(1) {
            let wait = if heard.elapsed() >= QUIET { pace.max(Duration::from_secs(60)) } else { pace };
            if tidied.elapsed() + Duration::from_millis(10) > wait {
                let t = Instant::now();
                core.sweep();
                (tidied, pace) = (Instant::now(), (t.elapsed() * 50).max(Duration::from_secs(1)));
                if let Some(pr) = &mut core.prof {
                    let ns = t.elapsed().as_nanos() as u64;
                    pr.sweep = (pr.sweep.0 + 1, pr.sweep.1 + ns, pr.sweep.2.max(ns));
                }
            }
            if !staging.exists() {
                eprintln!("swarmd: {} is gone, stopping", staging.display());
                std::process::exit(NO_PROJECT);
            }
            if let Some(pr) = &core.prof {
                #[cfg(target_env = "gnu")]
                let (malloc, unused) = { let m = unsafe { libc::mallinfo2() }; ((m.uordblks + m.hblkhd) >> 20, m.fordblks >> 20) };
                #[cfg(not(target_env = "gnu"))]
                let (malloc, unused) = (0, 0);
                let [used, texts, hashed, readers] = core.parts.map(|x| x >> 20);
                let line = format!("{} {} weighed_mb={used} texts_mb={texts} hashes_mb={hashed} reads_mb={readers} malloc_mb={malloc} unused_mb={unused} files={} versions={} reads={}\n", pr.line(), load.line(), core.files.len(), core.files.values().map(VecDeque::len).sum::<usize>(), core.reads.values().map(Reads::len).sum::<usize>());
                if let Ok(mut f) = openat_file(sfd, "metrics", libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC, 0o644) {
                    use std::io::Write;
                    f.write_all(line.as_bytes()).ok();
                }
            }
            if let Some(line) = behind(lag, load.to_merge(), &mut complained) {
                eprintln!("swarmd: {line}");
                core.note("BEHIND", staging.parent().and_then(Path::parent).unwrap_or(&staging), &line);
            }
            if let Some(stats) = &mut core.stats {
                stats.behind(if lag > BEHIND { lag.as_secs() } else { 0 }, load.to_merge());
                if let Err(e) = stats.publish() {
                    eprintln!("swarmd: cannot update status: {e}");
                }
            }
            swept = Instant::now();
        }
    }
}
