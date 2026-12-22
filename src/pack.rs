//! Old versions of a file, kept small. A daemon with thousands of agents holds many times the
//! project in versions somebody may still save from, and next to nobody does.
//!
//! A version that has not been current for a moment is kept as what differs from the one after it,
//! mostly a few bytes. Whatever is still big, such as the current version of a quiet file, goes
//! to a file without a name on the project's disk. Every byte comes back as it was. Only a thread
//! of its own waits for that disk, and what was read or saved in the last minute is in memory too.
use super::*;
use std::fs::File;
use std::os::unix::fs::FileExt;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};

#[derive(Clone)]
pub enum Text {
    Plain(Bytes),
    /// All of it. The number is its `sum`.
    Whole(u32, Raw),
    /// How to make it from the next version of the same file.
    Delta(u32, Raw),
}

#[derive(Clone)]
pub enum Raw { Ram(Box<[u8]>), Lz4(Box<[u8]>), Mem(Arc<Head>), Pending(Arc<DeltaCell>), Disk(Arc<Slot>) }

/// Up to this much is not worth a trip to the disk.
const SMALL: usize = 512;

impl Raw {
    fn ram(&self) -> usize {
        match self {
            Raw::Ram(b) | Raw::Lz4(b) => b.len(),
            Raw::Mem(h) => h.ram(),
            Raw::Pending(c) => c.ram(),
            Raw::Disk(s) => s.ram.lock().unwrap().piece.as_ref().map_or(0, |b| b.bytes().len()),
        }
    }
}

/// A whole text, or what differs.
#[derive(Clone)]
enum Piece { Text(Bytes), Data(Arc<[u8]>) }

impl Piece {
    fn bytes(&self) -> &[u8] { match self { Piece::Text(b) => b.as_bytes(), Piece::Data(b) => b } }
}

impl Text {
    /// What it takes in memory.
    pub fn ram(&self) -> usize {
        match self { Text::Plain(b) => b.len(), Text::Whole(_, r) | Text::Delta(_, r) => r.ram() }
    }

    /// Packed, given the version after it if that may be used. None: no room on the disk.
    /// `soon`: somebody may ask for it in a moment, so it stays in memory for a while.
    pub fn pack(body: &Bytes, next: Option<&str>, soon: bool, spill: Option<&Arc<Spill>>) -> Option<Text> {
        let whole = sum(body.as_bytes());
        if let Some(d) = next.map(|n| delta(body, n)).filter(|d| d.len() <= body.len() / 2) {
            // Better a big delta in memory than the whole text.
            let slot = spill.filter(|_| d.len() > SMALL).and_then(|s| Spill::put(s, Piece::Data(d.as_slice().into()), sum(&d), soon));
            return Some(Text::Delta(whole, slot.map_or_else(|| Raw::Ram(d.into()), Raw::Disk)));
        }
        let raw = if body.len() <= SMALL { Raw::Ram(body.as_bytes().into()) } else { Raw::Disk(Spill::put(spill?, Piece::Text(body.clone()), whole, soon)?) };
        Some(Text::Whole(whole, raw))
    }

    /// Pack the current version in memory (never on the spill disk, so a disk error cannot drop it).
    /// `soon`: somebody may save again soon, so keep it plain while hot and let the background
    /// thread LZ4-pack it once it goes quiet or the hot budget fills (deferring `sum` until then).
    /// If the background thread has died, pack synchronously right here so memory stays bounded.
    pub fn pack_head(body: &Bytes, soon: bool, spill: Option<&Arc<Spill>>) -> Text {
        Self::pack_head_batched(body, soon, spill, None)
    }

    pub fn pack_head_batched(body: &Bytes, soon: bool, spill: Option<&Arc<Spill>>, batch: Option<&mut Batch>) -> Text {
        if soon {
            if let Some(s) = spill {
                if !s.is_dead() {
                    let h = Arc::new(Head { len: body.len() as u32, state: Mutex::new(HeadState::Plain(body.clone())) });
                    if s.enqueue(Job::Mem(h.clone()), batch).is_ok() {
                        return Text::Whole(0, Raw::Mem(h));
                    }
                }
            }
        }
        let whole = sum(body.as_bytes());
        let (packed, compressed) = lz4::pack(body.as_bytes());
        Text::Whole(whole, if compressed { Raw::Lz4(packed) } else { Raw::Ram(packed) })
    }

    /// Offload computing a reverse delta of `prev` against `next` to the `"old"` thread.
    /// Returns `Err(prev)` immediately (never blocking, never dropping) if the pending-bytes
    /// bound is reached or the `"old"` thread has died, so the caller computes it synchronously.
    #[cfg(test)]
    pub fn pack_delta_async(prev: Text, old_len: usize, sum_old: u32, next: Text, next_len: usize, spill: &Arc<Spill>) -> Result<Text, Text> {
        Self::pack_delta_batched(prev, old_len, sum_old, next, next_len, spill, None)
    }

    pub fn pack_delta_batched(prev: Text, old_len: usize, sum_old: u32, next: Text, next_len: usize, spill: &Arc<Spill>, batch: Option<&mut Batch>) -> Result<Text, Text> {
        if spill.is_dead() { return Err(prev); }
        let cost = old_len.saturating_add(next_len);
        if !spill.reserve_pending(cost) { return Err(prev); }
        let cell = Arc::new(DeltaCell { len: old_len as u32, state: Mutex::new(DeltaState::Before(prev)) });
        let job = DeltaJob { cell: cell.clone(), next, next_len: next_len as u32, spill: spill.clone(), cost };
        if let Err(err) = spill.enqueue(Job::Delta(job), batch) {
            drop(err);
            let mut g = cell.state.lock().unwrap();
            let prev = match std::mem::replace(&mut *g, DeltaState::Done(Text::Plain(Bytes::from("")))) {
                DeltaState::Before(t) => t,
                DeltaState::Done(t) => t,
            };
            return Err(prev);
        }
        Ok(Text::Delta(sum_old, Raw::Pending(cell)))
    }

    /// If a pending async delta or a cooled background-compressed head has finished on the `"old"`
    /// thread, unwrap it inline so the `Arc<DeltaCell>` / `Arc<Head>` and its `Mutex` are dropped.
    /// Also recovers abandoned jobs if `"old"` died mid-batch (`Arc::strong_count == 1` while still
    /// unpacked): pending deltas restore their prior `Text` for synchronous packing, and abandoned
    /// `Raw::Mem` heads LZ4-compress inline.
    pub fn settle(&mut self) -> bool {
        match self {
            Text::Delta(_, Raw::Pending(c)) => {
                let only = Arc::strong_count(c) == 1;
                let next = {
                    let mut g = c.state.lock().unwrap();
                    match &mut *g {
                        DeltaState::Before(prev) if only => Some(std::mem::replace(prev, Text::Plain(Bytes::from("")))),
                        DeltaState::Before(_) => None,
                        DeltaState::Done(t) => Some(if only { std::mem::replace(t, Text::Plain(Bytes::from(""))) } else { t.clone() }),
                    }
                };
                if let Some(t) = next {
                    *self = t;
                    return true;
                }
            }
            Text::Whole(_, Raw::Mem(h)) if Arc::strong_count(h) == 1 => {
                let next = {
                    let mut g = h.state.lock().unwrap();
                    match &mut *g {
                        HeadState::Plain(b) => Some(Text::pack_head(b, false, None)),
                        HeadState::Lz4(p, c, s) => {
                            let bytes = std::mem::take(p);
                            let raw = if *c { Raw::Lz4(bytes) } else { Raw::Ram(bytes) };
                            Some(Text::Whole(*s, raw))
                        }
                    }
                };
                if let Some(t) = next {
                    *self = t;
                    return true;
                }
            }
            _ => {}
        }
        false
    }

    /// If this is a pending delta whose original text is still plain in memory, return it
    /// without walking the rest of the delta chain.
    pub fn try_pending_plain(&self) -> Option<Bytes> {
        let Text::Delta(_, Raw::Pending(c)) = self else { return None };
        let g = c.state.lock().unwrap();
        let DeltaState::Before(t) = &*g else { return None };
        match t {
            Text::Plain(b) => Some(b.clone()),
            Text::Whole(_, Raw::Mem(h)) => h.try_plain(),
            _ => None,
        }
    }

    /// The text back. `next` is the version after it, if that is needed. None: the disk failed.
    pub fn unpack(&self, len: usize, next: Option<Bytes>) -> Option<Bytes> {
        let text = |b: Vec<u8>| String::from_utf8(b).ok().map(Bytes::from);
        match self {
            Text::Plain(b) => Some(b.clone()),
            Text::Whole(_, Raw::Ram(b)) => text(lz4::unpack(b, len, false).ok()?),
            Text::Whole(_, Raw::Lz4(b)) => text(lz4::unpack(b, len, true).ok()?),
            Text::Whole(_, Raw::Mem(h)) => h.unpack(),
            Text::Whole(_, Raw::Pending(c)) => c.unpack(None),
            Text::Whole(_, Raw::Disk(s)) => match s.get()? { Piece::Text(b) => Some(b), Piece::Data(b) => text(b.to_vec()) },
            Text::Delta(_, Raw::Ram(d)) => text(apply(d, next?.as_bytes(), len)),
            Text::Delta(_, Raw::Lz4(d)) => text(apply(d, next?.as_bytes(), len)),
            Text::Delta(_, Raw::Mem(h)) => text(apply(h.unpack()?.as_bytes(), next?.as_bytes(), len)),
            Text::Delta(_, Raw::Pending(c)) => c.unpack(next),
            Text::Delta(_, Raw::Disk(s)) => text(apply(s.get()?.bytes(), next?.as_bytes(), len)),
        }
    }

    /// Checksum of a packed whole text, if this version is one and its sum is computed.
    pub fn whole_sum(&self) -> Option<u32> {
        match self { Text::Whole(s, _) if *s != 0 => Some(*s), _ => None }
    }

    /// Where it lies on the disk, if it is there whole.
    #[cfg(test)]
    pub fn slot(&self) -> Option<&Arc<Slot>> { match self { Text::Whole(_, Raw::Disk(s)) => Some(s), _ => None } }

    /// The in-memory head handle, if this version is a hot/cooling current head.
    #[cfg(test)]
    pub fn head(&self) -> Option<&Arc<Head>> { match self { Text::Whole(_, Raw::Mem(h)) => Some(h), _ => None } }

    /// The pending delta cell, if this version is awaiting a background delta.
    #[cfg(test)]
    pub fn pending(&self) -> Option<&Arc<DeltaCell>> { match self { Text::Delta(_, Raw::Pending(c)) => Some(c), _ => None } }

    /// Wrap `prev` in a `Raw::Pending` cell without queuing it, so a test can drive `finish_with_pause`.
    #[cfg(test)]
    pub fn make_pending_for_test(prev: Text, old_len: usize, sum_old: u32) -> (Text, Arc<DeltaCell>) {
        let cell = Arc::new(DeltaCell { len: old_len as u32, state: Mutex::new(DeltaState::Before(prev)) });
        (Text::Delta(sum_old, Raw::Pending(cell.clone())), cell)
    }
}

/// Tells two texts apart without looking at them. Never returns 0 (0 marks a deferred sum).
pub fn sum(b: &[u8]) -> u32 { ((lines::sum(b) >> 32) as u32) | 1 }

/// How much of both is the same from the start, or from the end.
fn shared(a: &[u8], b: &[u8]) -> usize {
    let n = a.chunks_exact(32).zip(b.chunks_exact(32)).take_while(|(x, y)| x == y).count() * 32;
    n + a[n..].iter().zip(&b[n..]).take_while(|(x, y)| x == y).count()
}

fn shared_end(a: &[u8], b: &[u8]) -> usize {
    let n = a.rchunks_exact(32).zip(b.rchunks_exact(32)).take_while(|(x, y)| x == y).count() * 32;
    n + a[..a.len() - n].iter().rev().zip(b[..b.len() - n].iter().rev()).take_while(|(x, y)| x == y).count()
}

fn number(out: &mut Vec<u8>, mut n: usize) {
    while n > 127 { out.push(n as u8 | 128); n >>= 7 }
    out.push(n as u8);
}

fn take(d: &mut &[u8]) -> usize {
    let (mut n, mut by) = (0, 0);
    loop {
        let b = d[0];
        *d = &d[1..];
        n |= (b as usize & 127) << by;
        by += 7;
        if b < 128 { return n }
    }
}

/// How to make `text` from `other`: a list of pieces, each a length and whether it is in `other`
/// (then where) or new (then the bytes).
fn delta(text: &str, other: &str) -> Vec<u8> {
    let (a, b) = (other.as_bytes(), text.as_bytes());
    let head = shared(a, b);
    let tail = shared_end(&a[head..], &b[head..]);
    let mut pieces: Vec<(bool, usize, usize)> = vec![];
    let mut add = |old: bool, at: usize, n: usize| match pieces.last_mut() {
        _ if n == 0 => {}
        Some(p) if p.0 == old && p.1 + p.2 == at => p.2 += n,
        _ => pieces.push((old, at, n)),
    };
    add(true, 0, head);
    // Mostly one line changed. If not, look for the lines between in the other text.
    let (mid, theirs) = (&b[head..b.len() - tail], &a[head..a.len() - tail]);
    let line = |at: usize| theirs[at - head..].iter().position(|&c| c == b'\n').map_or(head + theirs.len(), |n| at + n + 1);
    // Only looked up in full when guessing fails: it costs more than all the rest.
    let mut lines: Option<HashMap<&[u8], usize>> = None;
    // Where the next line should be if this one was new, and if it stands for one of theirs.
    let (mut at, mut new, mut next, mut missed) = (head, head, head, false);
    for l in mid.split_inclusive(|&c| c == b'\n') {
        let from = [next, new].into_iter().find(|&x| a[x..].starts_with(l)).or_else(|| if !missed { None } else {
            lines.get_or_insert_with(|| {
                let mut all = HashMap::new();
                let mut at = head;
                for l in theirs.split_inclusive(|&c| c == b'\n') { all.entry(l).or_insert(at); at += l.len(); }
                all
            }).get(l).copied()
        });
        match from {
            Some(x) => {
                add(true, x, l.len());
                (next, new, missed) = (x + l.len(), x + l.len(), false);
            }
            None => {
                add(false, at, l.len());
                if next < head + theirs.len() { next = line(next) }
                missed = true;
            }
        }
        at += l.len();
    }
    add(true, a.len() - tail, tail);
    let mut out = vec![];
    for (old, at, n) in pieces {
        number(&mut out, n << 1 | old as usize);
        if old { number(&mut out, at) } else { out.extend(&b[at..at + n]) }
    }
    out
}

fn apply(mut d: &[u8], other: &[u8], len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(len);
    while !d.is_empty() {
        let n = take(&mut d);
        if n & 1 == 1 {
            let at = take(&mut d);
            out.extend(&other[at..at + (n >> 1)]);
        } else {
            out.extend(&d[..n >> 1]);
            d = &d[n >> 1..];
        }
    }
    out
}

/// This much of what was read or saved lately stays unpacked in memory, and for this many seconds.
const NEAR: usize = 16 << 20;
const SOON: u32 = 30;
/// Cap on total `old + next` bytes queued for background reverse-delta computation.
/// Past this bound, the merge thread computes the delta synchronously (never drops, never waits).
const PENDING_CAP: usize = 16 << 20;

/// A current text kept plain while hot, then LZ4-packed in memory by the `"old"` thread.
pub struct Head {
    len: u32,
    state: Mutex<HeadState>,
}

enum HeadState {
    Plain(Bytes),
    Lz4(Box<[u8]>, bool, u32),
}

impl Head {
    fn try_plain(&self) -> Option<Bytes> {
        match &*self.state.lock().unwrap() {
            HeadState::Plain(b) => Some(b.clone()),
            HeadState::Lz4(..) => None,
        }
    }

    fn unpack(&self) -> Option<Bytes> {
        match &*self.state.lock().unwrap() {
            HeadState::Plain(b) => Some(b.clone()),
            HeadState::Lz4(p, c, _) => String::from_utf8(lz4::unpack(p, self.len as usize, *c).ok()?).ok().map(Bytes::from),
        }
    }

    fn ram(&self) -> usize {
        match &*self.state.lock().unwrap() {
            HeadState::Plain(b) => b.len(),
            HeadState::Lz4(p, _, _) => p.len(),
        }
    }

    fn pack(&self) {
        let b = match &*self.state.lock().unwrap() {
            HeadState::Plain(b) => b.clone(),
            HeadState::Lz4(..) => return,
        };
        let whole = sum(b.as_bytes());
        let (packed, compressed) = lz4::pack(b.as_bytes());
        *self.state.lock().unwrap() = HeadState::Lz4(packed, compressed, whole);
    }

    /// Test helper: run `pack()` but pause after compressing and before swapping the state,
    /// so tests can read (`infer`/`undo`) or `SIGKILL` the process while the head is half-packed.
    #[cfg(test)]
    pub fn pack_with_pause(&self, entered: &std::sync::Barrier, resume: &std::sync::Barrier) {
        let b = match &*self.state.lock().unwrap() {
            HeadState::Plain(b) => b.clone(),
            HeadState::Lz4(..) => return,
        };
        let whole = sum(b.as_bytes());
        let (packed, compressed) = lz4::pack(b.as_bytes());
        entered.wait();
        resume.wait();
        *self.state.lock().unwrap() = HeadState::Lz4(packed, compressed, whole);
    }

    #[cfg(test)]
    pub fn pack_now(&self) { self.pack() }

    #[cfg(test)]
    pub fn ram_bytes(&self) -> usize { self.ram() }
}

/// A retired version whose reverse delta is being computed on the `"old"` thread.
pub struct DeltaCell {
    len: u32,
    state: Mutex<DeltaState>,
}

enum DeltaState {
    Before(Text),
    Done(Text),
}

impl DeltaCell {
    fn unpack(&self, next: Option<Bytes>) -> Option<Bytes> {
        // Clone out under lock so apply / LZ4 / disk load never hold the mutex.
        let (before, snap) = match &*self.state.lock().unwrap() {
            DeltaState::Before(t) => (true, t.clone()),
            DeltaState::Done(t) => (false, t.clone()),
        };
        if before { snap.unpack(self.len as usize, None) } else { snap.unpack(self.len as usize, next) }
    }

    fn ram(&self) -> usize {
        match &*self.state.lock().unwrap() {
            DeltaState::Before(t) | DeltaState::Done(t) => t.ram(),
        }
    }

    #[cfg(test)]
    pub fn ram_bytes(&self) -> usize { self.ram() }

    #[cfg(test)]
    pub fn is_done(&self) -> bool { matches!(&*self.state.lock().unwrap(), DeltaState::Done(_)) }

    /// Test helper: compute the delta for a pending cell, pausing after computing it and
    /// before swapping `Before -> Done`, so tests can read (`infer`/`undo`) or `SIGKILL` mid-way.
    #[cfg(test)]
    pub fn finish_with_pause(&self, next: &Bytes, entered: &std::sync::Barrier, resume: &std::sync::Barrier) {
        let prev = match &*self.state.lock().unwrap() {
            DeltaState::Before(t) => t.clone(),
            DeltaState::Done(_) => return,
        };
        let Some(old) = prev.unpack(self.len as usize, None) else { return };
        let done = compute_delta(prev, &old, next, None);
        entered.wait();
        resume.wait();
        *self.state.lock().unwrap() = DeltaState::Done(done);
    }
}

fn compute_delta(prev: Text, old: &Bytes, next: &Bytes, spill: Option<&Arc<Spill>>) -> Text {
    let was_plain = matches!(prev, Text::Plain(_));
    match Text::pack(old, Some(next.as_ref()), false, spill) {
        Some(t) if was_plain || matches!(t, Text::Delta(..)) => t,
        _ if !was_plain => prev,
        None => Text::pack_head(old, false, None),
        Some(_) => prev,
    }
}

struct DeltaJob {
    cell: Arc<DeltaCell>,
    next: Text,
    next_len: u32,
    spill: Arc<Spill>,
    cost: usize,
}

impl DeltaJob {
    fn run(self) {
        if Arc::strong_count(&self.cell) <= 1 { return }
        let prev = match &*self.cell.state.lock().unwrap() {
            DeltaState::Before(t) => t.clone(),
            DeltaState::Done(_) => return,
        };
        let Some(old) = prev.unpack(self.cell.len as usize, None) else { return };
        let Some(next) = self.next.unpack(self.next_len as usize, None) else { return };
        let done = compute_delta(prev, &old, &next, Some(&self.spill));
        *self.cell.state.lock().unwrap() = DeltaState::Done(done);
    }
}

impl Drop for DeltaJob {
    fn drop(&mut self) {
        self.spill.pending.fetch_sub(self.cost, Relaxed);
    }
}

enum Job {
    Disk(Arc<Slot>),
    Mem(Arc<Head>),
    Delta(DeltaJob),
    Batch(Vec<Job>),
}

/// Merge-thread local batch of background jobs, flushed in chunks of 64 or on `sweep()`
/// to avoid per-save channel allocation and cross-core cache-line bouncing.
#[derive(Default)]
pub struct Batch(Vec<Job>);

impl Job {
    fn len(&self) -> usize { match self { Job::Disk(s) => s.len as usize, Job::Mem(h) => h.len as usize, Job::Delta(_) | Job::Batch(_) => 0 } }
    fn dead(&self) -> bool { match self { Job::Disk(s) => Arc::strong_count(s) <= 1, Job::Mem(h) => Arc::strong_count(h) <= 1, Job::Delta(_) | Job::Batch(_) => true } }
}

/// A file without a name, for texts nobody has asked for lately.
pub struct Spill {
    file: File, room: Mutex<Room>, todo: Sender<Job>, t0: Instant,
    /// Set once `todo` disconnects so subsequent calls fall back synchronously at once.
    dead: AtomicBool,
    /// Bytes (`old + next`) currently queued for background reverse-delta computation.
    pending: AtomicUsize,
    #[cfg(test)]
    pub pending_cap: AtomicUsize,
    /// How often a text was not in memory when the merge thread needed it, how often not even in
    /// the page cache, so that it had to wait for the disk, and how often it did not come back.
    pub missed: AtomicU32, pub waited: AtomicU32, pub lost: AtomicU32,
}

/// Where it ends, the holes in it by size, and when a write last failed.
#[derive(Default)]
struct Room { end: u64, holes: HashMap<u64, Vec<u64>>, full: Option<Instant> }

pub struct Slot { spill: Arc<Spill>, at: u64, len: u32, sum: u32, ram: Mutex<Ram> }

/// `piece` is there until it is written, and longer if somebody may ask for it soon: until a while
/// after `used`, in seconds since the start. 0: nobody will.
struct Ram { piece: Option<Piece>, used: u32, written: bool, text: bool, near: bool }

impl Spill {
    pub fn new(dir: &File) -> Option<Arc<Spill>> {
        use std::os::fd::AsRawFd;
        let name = format!("old-{}", std::process::id());
        let file = daemon::openat_file(dir.as_raw_fd(), &name, libc::O_RDWR | libc::O_CREAT | libc::O_EXCL, 0o600).ok()?;
        let c = CString::new(name).ok()?;
        unsafe { libc::unlinkat(dir.as_raw_fd(), c.as_ptr(), 0) };
        let (spill, todo) = Spill::with(file);
        let t0 = spill.t0;
        std::thread::Builder::new().name("old".into()).spawn(move || write(todo, t0)).ok()?;
        Some(spill)
    }

    fn with(file: File) -> (Arc<Spill>, Receiver<Job>) {
        let (todo, rest) = channel();
        (Arc::new(Spill {
            file, room: Default::default(), todo, t0: Instant::now(),
            dead: AtomicBool::new(false),
            pending: 0.into(),
            #[cfg(test)]
            pending_cap: PENDING_CAP.into(),
            missed: 0.into(), waited: 0.into(), lost: 0.into(),
        }), rest)
    }

    pub fn is_dead(&self) -> bool { self.dead.load(Relaxed) }

    fn enqueue(&self, job: Job, batch: Option<&mut Batch>) -> Result<(), Job> {
        if self.is_dead() { return Err(job); }
        if let Some(b) = batch {
            b.0.push(job);
            if b.0.len() >= 64 { self.flush(b); }
            return Ok(());
        }
        if let Err(err) = self.todo.send(job) {
            self.dead.store(true, Relaxed);
            return Err(err.0);
        }
        Ok(())
    }

    /// Send any buffered jobs to the `"old"` thread; if the thread died, execute them synchronously.
    pub fn flush(&self, batch: &mut Batch) {
        if batch.0.is_empty() { return; }
        let jobs = std::mem::replace(&mut batch.0, Vec::with_capacity(64));
        if let Err(err) = self.todo.send(Job::Batch(jobs)) {
            self.dead.store(true, Relaxed);
            if let Job::Batch(left) = err.0 {
                for j in left {
                    match j {
                        Job::Delta(d) => d.run(),
                        Job::Mem(h) => h.pack(),
                        Job::Disk(_) | Job::Batch(_) => {}
                    }
                }
            }
        }
    }

    /// Create a `Spill` whose `"old"` thread is already gone (for testing dead-thread fallback).
    #[cfg(test)]
    pub fn dead_for_test(dir: &File) -> Option<Arc<Spill>> {
        use std::os::fd::AsRawFd;
        let name = format!("dead-{}", std::process::id());
        let file = daemon::openat_file(dir.as_raw_fd(), &name, libc::O_RDWR | libc::O_CREAT | libc::O_EXCL, 0o600).ok()?;
        let c = CString::new(name).ok()?;
        unsafe { libc::unlinkat(dir.as_raw_fd(), c.as_ptr(), 0) };
        let (spill, todo) = Spill::with(file);
        drop(todo);
        spill.dead.store(true, Relaxed);
        Some(spill)
    }

    #[cfg(test)]
    pub fn pending_bytes(&self) -> usize { self.pending.load(Relaxed) }

    fn reserve_pending(&self, cost: usize) -> bool {
        #[cfg(test)]
        let cap = self.pending_cap.load(Relaxed);
        #[cfg(not(test))]
        let cap = PENDING_CAP;
        let mut cur = self.pending.load(Relaxed);
        loop {
            if cur.saturating_add(cost) > cap { return false }
            match self.pending.compare_exchange_weak(cur, cur + cost, Relaxed, Relaxed) {
                Ok(_) => return true,
                Err(v) => cur = v,
            }
        }
    }

    fn now(&self) -> u32 { self.t0.elapsed().as_secs() as u32 + 1 }

    /// Few sizes, so that a hole fits the next text of about that length.
    fn size(len: usize) -> u64 {
        let p = (len as u64).next_power_of_two();
        if len as u64 <= p / 4 * 3 { p / 4 * 3 } else { p }
    }

    fn put(this: &Arc<Spill>, piece: Piece, sum: u32, soon: bool) -> Option<Arc<Slot>> {
        // Never allow a deferred (0) checksum to reach the spill disk.
        let sum = if sum != 0 { sum } else { self::sum(piece.bytes()) };
        let len = piece.bytes().len();
        let size = Spill::size(len);
        let at = {
            let mut r = this.room.lock().unwrap();
            // A full disk: do not ask again for every version, every second.
            if r.full.is_some_and(|t| t.elapsed() < Duration::from_secs(10)) { return None }
            r.holes.get_mut(&size).and_then(Vec::pop).unwrap_or_else(|| { r.end += size; r.end - size })
        };
        let text = matches!(piece, Piece::Text(_));
        let ram = Ram { piece: Some(piece), used: if soon { this.now() } else { 0 }, written: false, text, near: false };
        let slot = Arc::new(Slot { spill: this.clone(), at, len: len as u32, sum, ram: Mutex::new(ram) });
        if this.todo.send(Job::Disk(slot.clone())).is_err() { return None }
        Some(slot)
    }

    /// Never waits for the disk. None: it would have to, or the read failed.
    fn at_once(&self, b: &mut [u8], at: u64) -> Option<()> {
        use std::os::fd::AsRawFd;
        let v = libc::iovec { iov_base: b.as_mut_ptr().cast(), iov_len: b.len() };
        (unsafe { libc::preadv2(self.file.as_raw_fd(), &v, 1, at as i64, libc::RWF_NOWAIT) } == b.len() as isize).then_some(())
    }
}

fn handle_job(job: Job, near: &mut VecDeque<(u32, Job)>, bytes: &mut usize, now: u32) {
    match job {
        Job::Disk(s) => {
            let (used, gone) = { let r = s.ram.lock().unwrap(); (r.used, r.piece.is_none()) };
            if used == 0 { s.out(); return }
            let b = if gone { s.load(false) } else { None };
            let mut r = s.ram.lock().unwrap();
            if r.piece.is_none() { r.piece = b }
            if !std::mem::replace(&mut r.near, true) {
                drop(r);
                *bytes += s.len as usize;
                near.push_back((used, Job::Disk(s)));
            }
        }
        Job::Mem(h) => {
            if Arc::strong_count(&h) <= 1 { return }
            *bytes += h.len as usize;
            near.push_back((now, Job::Mem(h)));
        }
        Job::Delta(d) => d.run(),
        Job::Batch(jobs) => {
            for j in jobs { handle_job(j, near, bytes, now); }
        }
    }
}

/// Reads and writes can stand still for seconds, and the merge thread must not. So a thread of its
/// own does them, computes reverse deltas for retired versions, and LZ4-packs quiet current heads
/// in memory once they cool. What may be asked for soon stays plain while within `NEAR` and `SOON`;
/// retired heads are dropped without packing.
fn write(todo: Receiver<Job>, t0: Instant) {
    let now = || t0.elapsed().as_secs() as u32 + 1;
    let (mut near, mut bytes, mut pruned) = (VecDeque::<(u32, Job)>::new(), 0usize, Instant::now());
    loop {
        let first = if near.is_empty() { todo.recv().map_err(|_| RecvTimeoutError::Disconnected) } else { todo.recv_timeout(Duration::from_secs(1)) };
        if matches!(first, Err(RecvTimeoutError::Disconnected)) { return }
        let cur_in = now();
        for job in first.ok().into_iter().chain(todo.try_iter()) {
            handle_job(job, &mut near, &mut bytes, cur_in);
        }
        // Let go of retired heads and trimmed versions before evicting live ones.
        if bytes > NEAR || pruned.elapsed() >= Duration::from_secs(1) {
            near.retain(|(_, j)| !j.dead() || { bytes -= j.len(); false });
            pruned = Instant::now();
        }
        let cur = now();
        while let Some((t, job)) = near.pop_front() {
            if bytes <= NEAR && cur < t + SOON { near.push_front((t, job)); break }
            if job.dead() { bytes -= job.len(); continue }
            match job {
                Job::Disk(s) => {
                    let used = s.ram.lock().unwrap().used;
                    if used > t { near.push_back((used, Job::Disk(s))); continue }
                    bytes -= s.len as usize;
                    { let mut r = s.ram.lock().unwrap(); (r.used, r.near) = (0, false); }
                    s.out();
                }
                Job::Mem(h) => {
                    bytes -= h.len as usize;
                    h.pack();
                }
                Job::Delta(_) | Job::Batch(_) => {}
            }
        }
        // Then nobody has to wake us for every single text.
        std::thread::sleep(Duration::from_millis(1));
    }
}

impl Slot {
    /// Out of memory, once it is on the disk. For the thread that writes.
    fn out(self: &Arc<Slot>) {
        // Nobody else has it any more: not worth writing.
        while Arc::strong_count(self) > 1 {
            let b = { let r = self.ram.lock().unwrap(); if r.written { None } else { r.piece.clone() } };
            let done = b.is_none_or(|b| self.spill.file.write_all_at(b.bytes(), self.at).is_ok());
            if done {
                let mut r = self.ram.lock().unwrap();
                r.written = true;
                // Asked for again in the meantime: `touch` has sent it to us once more.
                if r.used == 0 { r.piece = None }
                return;
            }
            self.spill.room.lock().unwrap().full = Some(Instant::now());
            std::thread::sleep(Duration::from_secs(9));
        }
    }

    /// Somebody was let in to this text and may save soon: have it in memory by then.
    pub fn touch(self: &Arc<Slot>) {
        let mut r = self.ram.lock().unwrap();
        r.used = self.spill.now();
        if !r.near { self.spill.todo.send(Job::Disk(self.clone())).ok(); }
    }

    fn get(self: &Arc<Slot>) -> Option<Piece> {
        if let Some(b) = self.ram.lock().unwrap().piece.clone() { return Some(b) }
        self.spill.missed.fetch_add(1, Relaxed);
        let Some(b) = self.load(true) else { self.spill.lost.fetch_add(1, Relaxed); return None };
        self.ram.lock().unwrap().piece = Some(b.clone());
        self.touch();
        Some(b)
    }

    /// As a bad disk would: something else comes back.
    #[cfg(test)]
    pub fn spoil(&self) {
        while !self.ram.lock().unwrap().written { std::thread::sleep(Duration::from_millis(1)) }
        self.spill.file.write_all_at(b"?", self.at).unwrap();
        self.ram.lock().unwrap().piece = None;
    }

    /// Flush to disk (even if still `near`), corrupt the bytes on disk, and drop the RAM copy.
    #[cfg(test)]
    pub fn spoil_now(self: &Arc<Slot>) {
        { self.ram.lock().unwrap().used = 0; }
        self.out();
        self.spill.file.write_all_at(b"?", self.at).unwrap();
        self.ram.lock().unwrap().piece = None;
    }

    /// From the disk. None: it failed, or what comes back is not what went there.
    fn load(&self, count: bool) -> Option<Piece> {
        let mut b = vec![0; self.len as usize];
        if self.spill.at_once(&mut b, self.at).is_none() {
            if count { self.spill.waited.fetch_add(1, Relaxed); }
            self.spill.file.read_exact_at(&mut b, self.at).ok()?;
        }
        if self.sum == 0 || sum(&b) != self.sum { return None }
        if !self.ram.lock().unwrap().text { return Some(Piece::Data(b.into())) }
        Some(Piece::Text(String::from_utf8(b).ok()?.into()))
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.spill.room.lock().unwrap().holes.entry(Spill::size(self.len as usize)).or_default().push(self.at);
    }
}

#[test]
fn every_text_comes_back() {
    use crate::load::Rng;
    let dir = Path::new("/dev/shm").join(format!("swarmd-pack-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let spill = Spill::new(&File::open(&dir).unwrap()).unwrap();
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
    let mut r = Rng(7);
    let lines = ["\n", "\r\n", "a\r", "}\n", "é ©\n", "è ©\n", "日 本\n", "→ 👍\n", "→ 👌\n", "中🚀\n", "x", "same line\n", "\u{1}=======\n", &"long ".repeat(300)];
    // Explicitly test multi-byte UTF-8 pairs that share leading/trailing bytes so `shared` / `shared_end`
    // stop mid-codepoint (must remain exact at byte level and roundtrip to valid UTF-8).
    for (a, b) in [
        ("prefix é © suffix\n", "prefix è © suffix\n"),
        ("prefix 日 本 suffix\n", "prefix 日 語 suffix\n"),
        ("prefix → 👍 suffix\n", "prefix → 👌 suffix\n"),
        ("é © 日 本 → 👍", "é © 日 本 → 👌"),
    ] {
        let d = delta(a, b);
        assert_eq!(String::from_utf8(apply(&d, b.as_bytes(), a.len())).unwrap(), a);
        let packed = Text::pack(&Bytes::from(a), Some(b), false, Some(&spill)).unwrap();
        assert_eq!(packed.unpack(a.len(), Some(Bytes::from(b))).as_deref(), Some(a));
    }
    for _ in 0..300 {
        let mut now: Vec<String> = (0..r.below(200)).map(|i| if r.below(3) == 0 { lines[r.below(lines.len())].to_string() } else { format!("line {i}\n") }).collect();
        let mut texts: Vec<String> = vec![now.concat()];
        for _ in 0..30 {
            for _ in 0..r.below(4) {
                let at = r.below(now.len() + 1);
                match r.below(6) {
                    0 if at < now.len() => { now.remove(at); }
                    1 => now.truncate(at),
                    2 => now.rotate_left(at),
                    3 => { let old = texts[r.below(texts.len())].clone(); now = old.split_inclusive('\n').map(str::to_string).collect() }
                    _ => now.insert(at, lines[r.below(lines.len())].to_string()),
                }
            }
            texts.push(now.concat());
        }
        // As a history is packed: each against the next, and the last by itself.
        let packed: Vec<Text> = (0..texts.len()).map(|i| Text::pack(&texts[i].as_str().into(), texts.get(i + 1).filter(|_| i % 8 != 7).map(String::as_str), i % 3 == 0, [None, Some(&spill)][(i % 5 != 0) as usize])
            .unwrap_or_else(|| Text::Plain(texts[i].as_str().into()))).collect();
        fn back(packed: &[Text], texts: &[String], i: usize) -> Bytes {
            packed[i].unpack(texts[i].len(), matches!(packed[i], Text::Delta(..)).then(|| back(packed, texts, i + 1))).unwrap()
        }
        for i in 0..texts.len() { assert_eq!(*back(&packed, &texts, i), *texts[i]) }
    }
    let taken = || { let r = spill.room.lock().unwrap(); r.end - r.holes.iter().map(|(size, at)| size * at.len() as u64).sum::<u64>() };
    for _ in 0..1000 { if taken() == 0 { break } else { std::thread::sleep(Duration::from_millis(5)) } }
    assert_eq!(taken(), 0, "holes are used again");
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_small_edit_packs_small() {
    let text: String = (0..500).map(|i| format!("    let x{i} = {i};\n")).collect();
    assert!(delta(&text, &text.replace("x7 =", "y =")).len() < 40);
    // Two edits far apart, and a block that moved.
    assert!(delta(&text, &text.replace("x7 =", "y =").replace("x400 =", "z =")).len() < 80);
    let (a, b) = text.split_at(text.find("    let x100").unwrap());
    assert!(delta(&text, &format!("{b}{a}")).len() < 100);
}

#[test]
fn a_full_disk_keeps_it_in_memory() {
    // Not open for writing: every write fails.
    let (spill, todo) = Spill::with(File::open("/dev/null").unwrap());
    let t0 = spill.t0;
    std::thread::spawn(move || write(todo, t0));
    let (a, b): (Bytes, Bytes) = ("a line\n".repeat(200).into(), "another\n".repeat(200).into());
    let first = Text::pack(&a, Some(&b), false, Some(&spill)).unwrap();
    for _ in 0..1000 { if spill.room.lock().unwrap().full.is_some() { break } else { std::thread::sleep(Duration::from_millis(5)) } }
    assert!(Text::pack(&a, Some(&b), false, Some(&spill)).is_none(), "asked again at once");
    assert_eq!(*first.unpack(a.len(), None).unwrap(), *a);
    assert!(matches!(Text::pack(&a, Some(&(a.to_string() + "x\n")), false, Some(&spill)), Some(Text::Delta(..))));
}

/// The disk can stand still for seconds. Packing and unpacking go on meanwhile.
#[test]
fn a_disk_that_stands_still_holds_up_nobody() {
    let p = std::env::temp_dir().join(format!("swarmd-still-{}", std::process::id()));
    let (spill, todo) = Spill::with(File::options().read(true).write(true).create(true).truncate(true).open(&p).unwrap());
    let texts: Vec<Bytes> = (0..50).map(|i| format!("text {i}\n").repeat(200).into()).collect();
    let packed: Vec<Text> = texts.iter().map(|t| Text::pack(t, None, false, Some(&spill)).unwrap()).collect();
    let right = || packed.iter().zip(&texts).all(|(p, t)| p.unpack(t.len(), None).as_ref() == Some(t));
    assert!(right() && spill.file.metadata().unwrap().len() == 0);
    let t0 = spill.t0;
    let t = std::thread::spawn(move || write(todo, t0));
    for _ in 0..1000 { if packed.iter().all(|p| p.ram() == 0) { break } else { std::thread::sleep(Duration::from_millis(5)) } }
    assert!(packed.iter().all(|p| p.ram() == 0) && right());
    drop((packed, spill));
    t.join().unwrap();
    fs::remove_file(&p).ok();
}

#[test]
fn only_what_has_gone_quiet_is_written() {
    let p = std::env::temp_dir().join(format!("swarm-quiet-{}", std::process::id()));
    let (spill, todo) = Spill::with(File::options().read(true).write(true).create(true).truncate(true).open(&p).unwrap());
    std::fs::remove_file(&p).unwrap();
    let t0 = spill.t0;
    std::thread::spawn(move || write(todo, t0));
    let text = |i: usize| -> Bytes { format!("{i} ").repeat(1000).into() };
    let packed: Vec<Text> = (0..20).map(|i| Text::pack(&text(i), None, i >= 10, Some(&spill)).unwrap()).collect();
    let written = |p: &Text| p.slot().unwrap().ram.lock().unwrap().written;
    let end = Instant::now() + Duration::from_secs(20);
    while !packed[..10].iter().all(written) && Instant::now() < end { std::thread::sleep(Duration::from_millis(5)) }
    std::thread::sleep(Duration::from_millis(50));
    // Saved a moment ago: still in memory, and the disk was left alone.
    assert!(packed[..10].iter().all(|p| written(p) && p.ram() == 0) && packed[10..].iter().all(|p| !written(p) && p.ram() > 0));
    // Read again, so back in memory before anybody needs it.
    packed[0].slot().unwrap().touch();
    while packed[0].ram() == 0 && Instant::now() < end { std::thread::sleep(Duration::from_millis(5)) }
    assert!(packed[0].ram() > 0 && packed.iter().enumerate().all(|(i, p)| p.unpack(text(i).len(), None) == Some(text(i))));
    assert_eq!(spill.missed.load(Relaxed), 9);
}

#[test]
fn hot_heads_compress_in_memory_without_touching_disk() {
    let p = std::env::temp_dir().join(format!("swarm-head-{}", std::process::id()));
    let (spill, todo) = Spill::with(File::options().read(true).write(true).create(true).truncate(true).open(&p).unwrap());
    let t0 = spill.t0;
    let t = std::thread::spawn(move || write(todo, t0));
    // Push enough live heads (> NEAR) to force the oldest ones to LZ4-pack in RAM.
    let chunk: Bytes = (0..400).map(|i| format!("    let v{i} = {i}; // repeated comment\n")).collect::<String>().into();
    let count = NEAR / chunk.len() + 64;
    let packed: Vec<Text> = (0..count).map(|_| Text::pack_head(&chunk, true, Some(&spill))).collect();
    let deadline = Instant::now() + Duration::from_secs(10);
    while packed[0].ram() >= chunk.len() && Instant::now() < deadline { std::thread::sleep(Duration::from_millis(5)) }
    assert!(packed[0].ram() < chunk.len() / 2, "oldest head should LZ4-pack in RAM: {} vs {}", packed[0].ram(), chunk.len());
    assert_eq!(spill.file.metadata().unwrap().len(), 0, "heads must never write to the spill disk");
    assert_eq!(packed[0].unpack(chunk.len(), None).as_ref(), Some(&chunk));
    // Once `"old"` has compressed and dropped its Arc<Head>, `settle()` unwraps Raw::Mem inline.
    let mut settled = packed;
    let deadline2 = Instant::now() + Duration::from_secs(5);
    while !settled[0].settle() && Instant::now() < deadline2 { std::thread::sleep(Duration::from_millis(2)) }
    assert!(settled[0].head().is_none(), "cooled head should unwrap from Raw::Mem to Raw::Lz4");
    assert_eq!(settled[0].whole_sum(), Some(sum(chunk.as_bytes())));
    assert!(settled[0].ram() < chunk.len() / 2);
    assert_eq!(settled[0].unpack(chunk.len(), None).as_ref(), Some(&chunk));
    drop((settled, spill));
    t.join().unwrap();
    fs::remove_file(&p).ok();
}

/// When the `"old"` thread falls behind and the pending-delta byte bound is reached, new jobs
/// return `Err(prev)` immediately (never blocking, never dropping) so the caller computes the
/// delta synchronously, and draining the queue returns pending bytes to zero.
#[test]
fn pending_delta_bound_falls_back_synchronously() {
    let p = std::env::temp_dir().join(format!("swarm-bound-{}", std::process::id()));
    let (spill, todo) = Spill::with(File::options().read(true).write(true).create(true).truncate(true).open(&p).unwrap());
    let a: Bytes = (0..120).map(|i| format!("line {i} before\n")).collect::<String>().into();
    let b: Bytes = a.replacen("line 50 before", "line 50 after", 1).into();
    let cost = a.len() + b.len();
    // Room for exactly two pending jobs while `todo` is intentionally not drained.
    spill.pending_cap.store(2 * cost, Relaxed);

    let mut queued = Vec::new();
    for k in 0..5 {
        let prev = Text::Plain(a.clone());
        let res = Text::pack_delta_async(prev, a.len(), sum(a.as_bytes()), Text::Plain(b.clone()), b.len(), &spill);
        if k < 2 {
            let t = res.ok().expect("under bound should queue");
            assert!(t.pending().is_some());
            queued.push(t);
        } else {
            let back = res.err().expect("at bound must fall back immediately");
            assert_eq!(back.unpack(a.len(), None).as_ref(), Some(&a));
            let sync = Text::pack(&a, Some(&b), false, Some(&spill)).unwrap();
            assert_eq!(sync.unpack(a.len(), Some(b.clone())).as_ref(), Some(&a));
        }
    }
    assert_eq!(spill.pending_bytes(), 2 * cost);
    // Drain the two queued jobs as `"old"` would, and confirm budget returns to 0.
    for job in todo.try_iter() {
        if let Job::Delta(d) = job { d.run(); }
    }
    assert_eq!(spill.pending_bytes(), 0);
    for t in &mut queued {
        assert!(t.settle());
        assert!(t.pending().is_none());
        assert_eq!(t.unpack(a.len(), Some(b.clone())).as_ref(), Some(&a));
    }
    drop((queued, todo, spill));
    fs::remove_file(&p).ok();
}

/// If the `"old"` thread dies (`todo` receiver dropped), both `pack_head` and `pack_delta_async`
/// fall back synchronously without panicking, losing data, or leaking pending-byte budget.
#[test]
fn dead_old_thread_falls_back_synchronously_for_heads_and_deltas() {
    let p = std::env::temp_dir().join(format!("swarm-dead-{}", std::process::id()));
    let (spill, todo) = Spill::with(File::options().read(true).write(true).create(true).truncate(true).open(&p).unwrap());
    drop(todo); // `"old"` thread is dead.

    let a: Bytes = (0..120).map(|i| format!("line {i} of a compressible file\n")).collect::<String>().into();
    let b: Bytes = a.replacen("line 50 ", "edited 50 ", 1).into();

    // `pack_head` must LZ4-compress synchronously rather than leaving an orphaned `Raw::Mem`.
    let head = Text::pack_head(&a, true, Some(&spill));
    assert!(head.head().is_none(), "dead old thread must not leave Raw::Mem");
    assert!(head.ram() < a.len() / 2, "head should be LZ4-compressed synchronously");
    assert_eq!(head.unpack(a.len(), None).as_ref(), Some(&a));

    // `pack_delta_async` must return `Err(prev)` and leave `pending_bytes() == 0`.
    let prev = Text::Plain(a.clone());
    let back = Text::pack_delta_async(prev, a.len(), sum(a.as_bytes()), Text::Plain(b.clone()), b.len(), &spill)
        .err().expect("dead old thread must return Err(prev)");
    assert_eq!(spill.pending_bytes(), 0);
    assert_eq!(back.unpack(a.len(), None).as_ref(), Some(&a));

    drop(spill);
    fs::remove_file(&p).ok();
}

/// A deferred (0) checksum must never reach the spill disk: `Spill::put` computes it first,
/// `Slot::load` rejects 0 unconditionally as unreadable, and a deferred-sum head retired into
/// a large spilled delta detects disk corruption instead of returning bad bytes.
#[test]
fn zero_sum_cannot_reach_disk_and_is_unreadable() {
    let p = std::env::temp_dir().join(format!("swarm-zsum-{}", std::process::id()));
    let (spill, todo) = Spill::with(File::options().read(true).write(true).create(true).truncate(true).open(&p).unwrap());
    let t0 = spill.t0;
    let t = std::thread::spawn(move || write(todo, t0));

    // 1. Passing sum=0 to Spill::put computes a real non-zero sum before disk write; corrupting it fails load.
    let body: Bytes = (0..120).map(|i| format!("line {i} of a file on disk\n")).collect::<String>().into();
    let slot = Spill::put(&spill, Piece::Text(body.clone()), 0, false).unwrap();
    assert_ne!(slot.sum, 0, "Spill::put must compute non-zero sum before writing to disk");
    slot.spoil_now();
    assert!(slot.load(false).is_none(), "corrupted slot must be rejected as unreadable");

    // 2. A Slot with sum == 0 is unconditionally rejected by Slot::load even with intact bytes on disk.
    let zero_slot = Slot {
        spill: spill.clone(),
        at: slot.at,
        len: body.len() as u32,
        sum: 0,
        ram: Mutex::new(Ram { piece: None, used: 0, written: true, text: true, near: false }),
    };
    spill.file.write_all_at(body.as_bytes(), zero_slot.at).unwrap();
    assert!(zero_slot.load(false).is_none(), "sum == 0 on disk must always be treated as unreadable");

    // 3. End-to-end: a head with deferred sum=0 retired into a >512 B delta that spills to Raw::Disk
    //    must get a real non-zero sum and reject disk corruption on unpack.
    let old: Bytes = (0..200).map(|i| format!("old line {i:03} padding text here\n")).collect::<String>().into();
    let next: Bytes = (0..200).map(|i| if i % 3 != 0 { format!("old line {i:03} padding text here\n") } else { format!("new line {i:03} changed text here\n") }).collect::<String>().into();
    let head_zero = Text::pack_head(&old, true, Some(&spill));
    assert!(head_zero.whole_sum().is_none(), "hot head starts with deferred sum=0");
    let mut pending = Text::pack_delta_async(head_zero, old.len(), 0, Text::Plain(next.clone()), next.len(), &spill)
        .ok().expect("should queue delta");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !pending.settle() && Instant::now() < deadline { std::thread::sleep(Duration::from_millis(2)) }
    match &pending {
        Text::Delta(s, Raw::Disk(disk_slot)) => {
            assert_ne!(*s, 0, "settled delta must have non-zero whole sum");
            assert_ne!(disk_slot.sum, 0, "spilled delta slot must have non-zero sum");
            disk_slot.spoil_now();
            assert!(pending.unpack(old.len(), Some(next.clone())).is_none(), "corrupted spilled delta must return None");
        }
        _ => panic!("expected large retired delta to spill to Raw::Disk"),
    }

    drop((pending, zero_slot, slot, spill));
    t.join().unwrap();
    fs::remove_file(&p).ok();
}

/// Jobs buffered inside `Batch` (< 64, not yet sent) when the `"old"` thread dies must all be
/// executed synchronously on `flush()`, leaving `pending_bytes() == 0` and heads compressed.
#[test]
fn dead_thread_flushes_buffered_batch() {
    let p = std::env::temp_dir().join(format!("swarm-deadbatch-{}", std::process::id()));
    let (spill, todo) = Spill::with(File::options().read(true).write(true).create(true).truncate(true).open(&p).unwrap());
    let a: Bytes = (0..120).map(|i| format!("line {i} of a compressible file\n")).collect::<String>().into();
    let b: Bytes = a.replacen("line 50 ", "edited 50 ", 1).into();
    let mut batch = Batch::default();

    let mut heads = Vec::new();
    let mut deltas = Vec::new();
    for _ in 0..5 {
        heads.push(Text::pack_head_batched(&a, true, Some(&spill), Some(&mut batch)));
        deltas.push(Text::pack_delta_batched(Text::Plain(a.clone()), a.len(), 0, Text::Plain(b.clone()), b.len(), &spill, Some(&mut batch))
            .ok().expect("should buffer delta"));
    }
    assert_eq!(spill.pending_bytes(), 5 * (a.len() + b.len()));

    // `"old"` dies while all 10 jobs are still buffered in `batch`.
    drop(todo);
    spill.flush(&mut batch);

    assert!(spill.is_dead());
    assert_eq!(spill.pending_bytes(), 0, "buffered pending deltas must release budget on dead flush");
    for h in &mut heads {
        assert!(h.settle(), "flushed head should settle to inline Lz4");
        assert!(h.head().is_none() && h.ram() < a.len() / 2);
        assert_eq!(h.unpack(a.len(), None).as_ref(), Some(&a));
    }
    for d in &mut deltas {
        assert!(d.settle(), "flushed delta should settle to inline Delta");
        assert!(d.pending().is_none() && d.ram() < 200);
        assert_eq!(d.unpack(a.len(), Some(b.clone())).as_ref(), Some(&a));
    }
    drop((heads, deltas, spill));
    fs::remove_file(&p).ok();
}

/// If the `"old"` thread had already pulled a `Job::Batch` off the channel and died partway
/// through it, the abandoned jobs must not leak pending-byte budget, must stay readable, and
/// must recover cleanly when `settle()` runs.
#[test]
fn dead_thread_mid_batch_recovers_unfinished_jobs() {
    let p = std::env::temp_dir().join(format!("swarm-midbatch-{}", std::process::id()));
    let (spill, todo) = Spill::with(File::options().read(true).write(true).create(true).truncate(true).open(&p).unwrap());
    let a: Bytes = (0..120).map(|i| format!("line {i} of a compressible file\n")).collect::<String>().into();
    let b: Bytes = a.replacen("line 50 ", "edited 50 ", 1).into();
    let mut batch = Batch::default();

    let mut heads = Vec::new();
    let mut deltas = Vec::new();
    for _ in 0..3 {
        heads.push(Text::pack_head_batched(&a, true, Some(&spill), Some(&mut batch)));
        deltas.push(Text::pack_delta_batched(Text::Plain(a.clone()), a.len(), 0, Text::Plain(b.clone()), b.len(), &spill, Some(&mut batch))
            .ok().expect("should buffer delta"));
    }
    spill.flush(&mut batch);

    // Simulate `"old"` taking the batch, executing only the first 2 jobs (1 head + 1 delta), then dying.
    let Job::Batch(mut taken) = todo.recv().unwrap() else { panic!("expected Job::Batch") };
    let mut iter = taken.drain(..);
    match iter.next().unwrap() { Job::Mem(h) => h.pack(), _ => panic!("expected Mem") }
    match iter.next().unwrap() { Job::Delta(d) => d.run(), _ => panic!("expected Delta") }
    drop(iter);
    drop(taken);
    drop(todo);

    // Dropping the unfinished jobs released all pending-byte budget.
    assert_eq!(spill.pending_bytes(), 0);

    // Every text (finished AND abandoned) unpacks cleanly before settle().
    for h in &heads { assert_eq!(h.unpack(a.len(), None).as_ref(), Some(&a)); }
    for d in &deltas { assert_eq!(d.unpack(a.len(), Some(b.clone())).as_ref(), Some(&a)); }

    // Calling settle() unwraps finished jobs and recovers abandoned ones (inline LZ4 for heads,
    // prior Text restored for abandoned deltas so sync packing can pack them).
    for h in &mut heads {
        assert!(h.settle());
        assert!(h.head().is_none() && h.ram() < a.len() / 2);
        assert_eq!(h.unpack(a.len(), None).as_ref(), Some(&a));
    }
    for (i, d) in deltas.iter_mut().enumerate() {
        assert!(d.settle());
        assert!(d.pending().is_none(), "delta {i} must not stay Pending forever after mid-batch death");
        if i == 0 {
            assert!(d.ram() < 200);
            assert_eq!(d.unpack(a.len(), Some(b.clone())).as_ref(), Some(&a));
        } else {
            // Restored to Plain so the next pack pass packs it synchronously.
            assert_eq!(d.unpack(a.len(), None).as_ref(), Some(&a));
        }
    }
    drop((heads, deltas, spill));
    fs::remove_file(&p).ok();
}
