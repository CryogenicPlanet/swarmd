//! Old versions of a file, kept small. A daemon with thousands of agents holds many times the
//! project in versions somebody may still save from, and next to nobody does.
//!
//! A version that has not been current for a moment is kept as what differs from the one after it,
//! mostly a few bytes. Whatever is still big, such as the current version of a quiet file, goes
//! to a file without a name on the project's disk. Every byte comes back as it was.
use super::*;
use std::fs::File;
use std::os::unix::fs::FileExt;
use std::sync::mpsc::{Receiver, Sender, channel};

#[derive(Clone)]
pub enum Text {
    Plain(Bytes),
    /// All of it. The number is its `sum`.
    Whole(u32, Raw),
    /// How to make it from the next version of the same file.
    Delta(u32, Raw),
}

#[derive(Clone)]
pub enum Raw { Ram(Box<[u8]>), Disk(Arc<Slot>) }

/// Up to this much is not worth a trip to the disk.
const SMALL: usize = 512;

impl Raw {
    fn with<T>(&self, f: impl FnOnce(&[u8]) -> T) -> T {
        match self { Raw::Ram(b) => f(b), Raw::Disk(s) => s.with(f) }
    }

    fn ram(&self) -> usize {
        match self { Raw::Ram(b) => b.len(), Raw::Disk(s) => s.ram.lock().unwrap().as_ref().map_or(0, |b| b.len()) }
    }
}

impl Text {
    /// What it takes in memory.
    pub fn ram(&self) -> usize {
        match self { Text::Plain(b) => b.len(), Text::Whole(_, r) | Text::Delta(_, r) => r.ram() }
    }

    /// Packed, given the version after it if that may be used. None: no room on the disk.
    pub fn pack(body: &Bytes, next: Option<&str>, spill: Option<&Arc<Spill>>) -> Option<Text> {
        if let Some(d) = next.map(|n| delta(body, n)).filter(|d| d.len() <= body.len() / 2) {
            // Better a big delta in memory than the whole text.
            let slot = spill.filter(|_| d.len() > SMALL).and_then(|s| Spill::put(s, d.as_slice().into()));
            return Some(Text::Delta(sum(body), slot.map_or_else(|| Raw::Ram(d.into()), Raw::Disk)));
        }
        let raw = if body.len() <= SMALL { Raw::Ram(body.as_bytes().into()) } else { Raw::Disk(Spill::put(spill?, body.clone().into())?) };
        Some(Text::Whole(sum(body), raw))
    }

    /// The text back. `next` is asked for the version after it, if that is needed.
    pub fn unpack(&self, len: usize, next: impl FnOnce() -> Bytes) -> Bytes {
        let text = |b: Vec<u8>| -> Bytes { String::from_utf8(b).expect("a packed version is text").into() };
        match self {
            Text::Plain(b) => b.clone(),
            Text::Whole(_, r) => r.with(|b| text(b.to_vec())),
            Text::Delta(_, r) => r.with(|d| text(apply(d, next().as_bytes(), len))),
        }
    }
}

/// Tells two texts apart without looking at them. The same number does not mean the same text.
pub fn sum(b: &str) -> u32 { (lines::sum(b) >> 32) as u32 }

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

/// A file without a name, for texts nobody has asked for lately.
pub struct Spill { file: File, room: Mutex<Room>, todo: Sender<Arc<Slot>> }

/// Where it ends, the holes in it by size, and when a write last failed.
#[derive(Default)]
struct Room { end: u64, holes: HashMap<u64, Vec<u64>>, full: Option<Instant> }

/// `ram` has the bytes until they are written.
pub struct Slot { spill: Arc<Spill>, at: u64, len: u32, ram: Mutex<Option<Arc<[u8]>>> }

impl Spill {
    pub fn new(dir: &File) -> Option<Arc<Spill>> {
        use std::os::fd::AsRawFd;
        let name = format!("old-{}", std::process::id());
        let file = daemon::openat_file(dir.as_raw_fd(), &name, libc::O_RDWR | libc::O_CREAT | libc::O_EXCL, 0o600).ok()?;
        let c = CString::new(name).ok()?;
        unsafe { libc::unlinkat(dir.as_raw_fd(), c.as_ptr(), 0) };
        let (spill, todo) = Spill::with(file);
        std::thread::Builder::new().name("old".into()).spawn(move || write(todo)).ok()?;
        Some(spill)
    }

    fn with(file: File) -> (Arc<Spill>, Receiver<Arc<Slot>>) {
        let (todo, rest) = channel();
        (Arc::new(Spill { file, room: Default::default(), todo }), rest)
    }

    /// Few sizes, so that a hole fits the next text of about that length.
    fn size(len: usize) -> u64 {
        let p = (len as u64).next_power_of_two();
        if len as u64 <= p / 4 * 3 { p / 4 * 3 } else { p }
    }

    fn put(this: &Arc<Spill>, b: Arc<[u8]>) -> Option<Arc<Slot>> {
        let size = Spill::size(b.len());
        let at = {
            let mut r = this.room.lock().unwrap();
            // A full disk: do not ask again for every version, every second.
            if r.full.is_some_and(|t| t.elapsed() < Duration::from_secs(10)) { return None }
            r.holes.get_mut(&size).and_then(Vec::pop).unwrap_or_else(|| { r.end += size; r.end - size })
        };
        let slot = Arc::new(Slot { spill: this.clone(), at, len: b.len() as u32, ram: Mutex::new(Some(b)) });
        this.todo.send(slot.clone()).ok();
        Some(slot)
    }
}

/// Writes to the disk can stand still for seconds, and the merge thread must not. So a thread of
/// its own does them, and what it has not written yet is still in memory.
fn write(todo: Receiver<Arc<Slot>>) {
    while let Ok(first) = todo.recv() {
        for s in std::iter::once(first).chain(todo.try_iter()) {
            // Nobody else has it any more: not worth writing.
            while Arc::strong_count(&s) > 1 {
                let b = s.ram.lock().unwrap().clone();
                if b.is_none_or(|b| s.spill.file.write_all_at(&b, s.at).is_ok()) {
                    *s.ram.lock().unwrap() = None;
                    break;
                }
                s.spill.room.lock().unwrap().full = Some(Instant::now());
                std::thread::sleep(Duration::from_secs(9));
            }
        }
        // Then nobody has to wake us for every single text.
        std::thread::sleep(Duration::from_millis(10));
    }
}

impl Slot {
    fn with<T>(&self, f: impl FnOnce(&[u8]) -> T) -> T {
        let ram = self.ram.lock().unwrap().clone();
        if let Some(b) = ram { return f(&b) }
        let mut b = vec![0; self.len as usize];
        // Going on without it could lose an edit. Stopping lets everybody in, and we start afresh.
        self.spill.file.read_exact_at(&mut b, self.at).expect("reading back an old version");
        f(&b)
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
    let lines = ["\n", "\r\n", "a\r", "}\n", "é\n", "è\n", "中🚀\n", "x", "same line\n", "\u{1}=======\n", &"long ".repeat(300)];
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
        let packed: Vec<Text> = (0..texts.len()).map(|i| Text::pack(&texts[i].as_str().into(), texts.get(i + 1).filter(|_| i % 8 != 7).map(String::as_str), [None, Some(&spill)][(i % 5 != 0) as usize])
            .unwrap_or_else(|| Text::Plain(texts[i].as_str().into()))).collect();
        fn back(packed: &[Text], texts: &[String], i: usize) -> Bytes { packed[i].unpack(texts[i].len(), || back(packed, texts, i + 1)) }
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
    std::thread::spawn(move || write(todo));
    let (a, b): (Bytes, Bytes) = ("a line\n".repeat(200).into(), "another\n".repeat(200).into());
    let first = Text::pack(&a, Some(&b), Some(&spill)).unwrap();
    for _ in 0..1000 { if spill.room.lock().unwrap().full.is_some() { break } else { std::thread::sleep(Duration::from_millis(5)) } }
    assert!(Text::pack(&a, Some(&b), Some(&spill)).is_none(), "asked again at once");
    assert_eq!(*first.unpack(a.len(), || unreachable!()), *a);
    assert!(matches!(Text::pack(&a, Some(&(a.to_string() + "x\n")), Some(&spill)), Some(Text::Delta(..))));
}

/// The disk can stand still for seconds. Packing and unpacking go on meanwhile.
#[test]
fn a_disk_that_stands_still_holds_up_nobody() {
    let p = std::env::temp_dir().join(format!("swarmd-still-{}", std::process::id()));
    let (spill, todo) = Spill::with(File::options().read(true).write(true).create(true).truncate(true).open(&p).unwrap());
    let texts: Vec<Bytes> = (0..50).map(|i| format!("text {i}\n").repeat(200).into()).collect();
    let packed: Vec<Text> = texts.iter().map(|t| Text::pack(t, None, Some(&spill)).unwrap()).collect();
    let right = || packed.iter().zip(&texts).all(|(p, t)| p.unpack(t.len(), || unreachable!()) == *t);
    assert!(right() && spill.file.metadata().unwrap().len() == 0);
    let t = std::thread::spawn(move || write(todo));
    for _ in 0..1000 { if packed.iter().all(|p| p.ram() == 0) { break } else { std::thread::sleep(Duration::from_millis(5)) } }
    assert!(right() && packed.iter().all(|p| p.ram() == 0));
    drop((packed, spill));
    t.join().unwrap();
    fs::remove_file(&p).ok();
}
