//! How far apart two versions of a file are.

/// (changed lines, changed characters). A line that only gained text removes nothing,
/// so it counts as one addition: appending to a line a peer just added must not look
/// further away than adding that whole line. Characters alone would be wrong: one
/// peer's line and another's can differ by a digit.
pub fn cost(a: &str, b: &str) -> (usize, usize) {
    if a == b { return (0, 0) }
    if insertion(a, b).or_else(|| insertion(b, a)).is_some() {
        return (1, a.len().abs_diff(b.len()));
    }
    if let Some(c) = fast_patch_cost(a, b) {
        return c;
    }
    patch_cost(a, b)
}

/// Can this runner-up beat an edit costing one changed line?
/// With complete lines that requires a single insertion/deletion (apart
/// must be 1) or one "grew" hunk, replacing a newline with a space or tab.
pub fn contender(a: &str, b: &str, distance: usize, best: (usize, usize)) -> bool {
    if best.0 != 1 || !a.ends_with('\n') || !b.ends_with('\n') || a == b { return true }
    if a.len().abs_diff(b.len()) >= best.1 { return false }
    let at = prefix(a.as_bytes(), b.as_bytes());
    distance == 1 || matches!((a.as_bytes().get(at), b.as_bytes().get(at)), (Some(b'\n'), Some(b' ' | b'\t')))
}

/// How many bytes two texts begin with alike.
pub fn prefix(a: &[u8], b: &[u8]) -> usize {
    let n = a.len().min(b.len());
    let mut i = 0;
    while i + 32 <= n && a[i..i + 32] == b[i..i + 32] { i += 32 }
    i + a[i..n].iter().zip(&b[i..n]).take_while(|(x, y)| x == y).count()
}

fn suffix(a: &[u8], b: &[u8]) -> usize {
    let n = a.len().min(b.len());
    let (a, b) = (&a[a.len() - n..], &b[b.len() - n..]);
    let mut i = n;
    while i >= 32 && a[i - 32..i] == b[i - 32..i] { i -= 32 }
    n - i + a[..i].iter().rev().zip(b[..i].iter().rev()).take_while(|(x, y)| x == y).count()
}

/// The whole lines all texts begin with alike, and those the rest of each ends with alike,
/// in bytes. `diffy` sets the same lines aside, in this order, before it compares anything.
pub fn shared(a: &str, rest: &[&str]) -> (usize, usize) {
    let a = a.as_bytes();
    let same = rest.iter().map(|b| prefix(a, b.as_bytes())).min().unwrap_or(0);
    let head = a[..same].iter().rposition(|&c| c == b'\n').map_or(0, |i| i + 1);
    let a = &a[head..];
    let same = rest.iter().map(|b| suffix(a, &b.as_bytes()[head..])).min().unwrap_or(0);
    // A shared end that begins inside a line of any of them begins after that line.
    let whole = |t: &[u8]| t.len() == same || t[t.len() - same - 1] == b'\n';
    if whole(a) && rest.iter().all(|b| whole(&b.as_bytes()[head..])) { return (head, same) }
    (head, a[a.len() - same..].iter().position(|&c| c == b'\n').map_or(0, |i| same - i - 1))
}

/// Where the texts differ, if leaving the rest out cannot change what `diffy` makes of them.
/// It moves a change over a neighbouring line that reads the same as the first or last line
/// of the change, so the lines next to the cut must not be found between the cuts.
pub fn between(a: &str, rest: &[&str]) -> Option<(usize, usize)> {
    let (mut head, mut tail) = shared(a, rest);
    // `}` after `}`: leave such a neighbour in, and look at the next one.
    for _ in 0..8 {
        if head + tail == 0 { break }
        let before = a[..head].split_inclusive('\n').next_back();
        let after = a[a.len() - tail..].split_inclusive('\n').next();
        let found = |l: Option<&str>| l.is_some() && std::iter::once(&a).chain(rest).any(|t| t[head..t.len() - tail].split_inclusive('\n').any(|x| Some(x) == l));
        match (found(before), found(after)) {
            (false, false) => return Some((head, tail)),
            (up, down) => {
                if up { head -= before.map_or(0, str::len) }
                if down { tail -= after.map_or(0, str::len) }
            }
        }
    }
    None
}

fn patch_cost(a: &str, b: &str) -> (usize, usize) {
    match between(a, &[b]) {
        Some((head, tail)) => whole_patch_cost(&a[head..a.len() - tail], &b[head..b.len() - tail]),
        None => whole_patch_cost(a, b),
    }
}

#[inline]
fn hunk_cost(x: &str, y: &str) -> (usize, usize) {
    // The old line whole, then a space and more: not `1-2` inside `11-2`.
    let grew = !x.is_empty() && y.strip_prefix(x.trim_end_matches('\n')).is_some_and(|r| r.starts_with([' ', '\t']));
    let (xb, yb) = (x.as_bytes(), y.as_bytes());
    let head = prefix(xb, yb);
    let tail = suffix(&xb[head..], &yb[head..]);
    let n = |t: &[u8]| t.iter().filter(|c| **c == b'\n').count();
    let lines = if grew { n(yb).saturating_sub(n(xb)).max(1) } else { n(xb) + n(yb) };
    (lines, xb.len() + yb.len() - 2 * (head + tail))
}

/// Fast exact `whole_patch_cost(a, b)` without `diffy::create_patch`.
///
/// Soundness proof (alignment-independence vs Myers `diffy::create_patch`):
/// 1. Pure insertion or deletion (`ra` or `rb` empty after `shared`, with `\n`-terminated
///    non-empty sides): `a` is a subsequence of `b` (or vice versa), so every hunk in
///    `diffy::create_patch(a, b)` is one-sided (`grew == false`, `head == tail == 0`) and
///    their combined multiset equals `rb` (or `ra`), giving exact cost `(newlines, bytes)`.
/// 2. General multi-hunk case: `sync_walk` partitions `(a, b)` into alternating matched
///    stretches `E_0, E_1, ..., E_m` (every internal `E_k` non-empty) and hunks
///    `(X_1, Y_1), ..., (X_m, Y_m)`, with `CA = ⋃ X_k`, `CB = ⋃ Y_k`, and `B` collecting
///    every boundary line immediately before or after a hunk. We verify:
///      (i)  `CA ∩ CB = ∅` (`slack == 0`), so `|M| = Σ_v min(a(v), b(v))` attains the global
///           multiset upper bound and EVERY optimal LCS matches the exact multiset `M`.
///      (ii) `B ∩ (CA ∪ CB) = ∅`, so for every boundary line `v ∈ B`, `a(v) == b(v) == M(v)`
///           and every copy of `v` matches in exact copy-index order across `a` and `b`.
///    Hence no hunk can slide across a boundary, no two hunks can merge across a non-empty
///    `E_k`, no hunk can split (`X_k ∩ Y_k = ∅`), and no line inside any `E_k` can become
///    unmatched, so `diffy::create_patch` emits the exact same hunks `(X_k, Y_k)`.
fn fast_patch_cost(a: &str, b: &str) -> Option<(usize, usize)> {
    if a == b { return Some((0, 0)) }
    if (!a.is_empty() && !a.ends_with('\n')) || (!b.is_empty() && !b.ends_with('\n')) {
        return None;
    }
    let (h, t) = shared(a, &[b]);
    let ra = &a[h..a.len() - t];
    let rb = &b[h..b.len() - t];
    if ra.is_empty() {
        return Some((rb.bytes().filter(|&c| c == b'\n').count(), rb.len()));
    }
    if rb.is_empty() {
        return Some((ra.bytes().filter(|&c| c == b'\n').count(), ra.len()));
    }
    let mut total = (0usize, 0usize);
    walk_hunks(a, h, t, ra, rb, |x, y| {
        let c = hunk_cost(x, y);
        total = (total.0 + c.0, total.1 + c.1);
    })?;
    Some(total)
}

/// Every hunk that `diffy::create_patch(a, b)` finds, or None if we cannot be sure: see
/// `fast_patch_cost`. `ra` and `rb` are what is left of `a` and `b` without the first `h` and the
/// last `t` bytes, which they share.
fn walk_hunks<'a>(a: &'a str, h: usize, t: usize, ra: &'a str, rb: &'a str, each: impl FnMut(&str, &str)) -> Option<()> {
    let mut bounds: Vec<&str> = Vec::new();
    if h > 0 {
        if let Some(l) = a[..h].split_inclusive('\n').next_back() { bounds.push(l); }
    }
    if t > 0 {
        if let Some(l) = a[a.len() - t..].split_inclusive('\n').next() { bounds.push(l); }
    }
    let (ca, cb) = sync_walk(
        ra,
        rb,
        |eq| {
            let mut it = eq.split_inclusive('\n');
            if let Some(first) = it.next() {
                bounds.push(first);
                if let Some(last) = it.next_back() {
                    bounds.push(last);
                }
            }
        },
        each,
    )?;
    if !disjoint(&[&ca], &[&cb]) { return None }
    if !disjoint(&[&bounds], &[&ca, &cb]) { return None }
    Some(())
}

/// Fast exact `whole_hunk_count(a, b)`.
fn fast_hunk_count(a: &str, b: &str) -> Option<usize> {
    if a == b { return Some(0) }
    if (!a.is_empty() && !a.ends_with('\n')) || (!b.is_empty() && !b.ends_with('\n')) { return None }
    let (h, t) = shared(a, &[b]);
    let (ra, rb) = (&a[h..a.len() - t], &b[h..b.len() - t]);
    if ra.is_empty() || rb.is_empty() {
        // Lines only came, or only went. In one place, unless a neighbour is among them: then it
        // may as well be said to have moved.
        let next = [a[..h].split_inclusive('\n').next_back(), a[a.len() - t..].split_inclusive('\n').next()];
        return (!ra.split_inclusive('\n').chain(rb.split_inclusive('\n')).any(|l| next.contains(&Some(l)))).then_some(1);
    }
    let mut n = 0;
    walk_hunks(a, h, t, ra, rb, |_, _| n += 1)?;
    Some(n)
}

#[cfg_attr(any(test, feature = "checked"), allow(dead_code))]
pub(crate) fn whole_patch_cost(a: &str, b: &str) -> (usize, usize) {
    let mut o = diffy::DiffOptions::new();
    o.set_context_len(0);
    o.create_patch(a, b).hunks().iter().map(|h| {
        let side = |del: bool| h.lines().iter().filter_map(|l| match l {
            diffy::Line::Delete(t) if del => Some(*t),
            diffy::Line::Insert(t) if !del => Some(*t),
            _ => None,
        }).collect::<String>();
        let (x, y) = (side(true), side(false));
        hunk_cost(&x, &y)
    }).fold((0, 0), |p, q| (p.0 + q.0, p.1 + q.1))
}

#[test]
fn appending_to_a_peers_line() {
    let (without, with) = ("a\n * one plugin\n\nz\n", "a\n * one plugin\n * two plugin\n\nz\n");
    let new = "a\n * one plugin\n * two plugin * three plugin\n\nz\n";
    assert!(cost(with, new) < cost(without, new));
    // A peer's line in the same place is not the start of ours.
    assert!(cost("a\nz\n", "a\n// TAG-1-3-\nz\n") < cost("a\n// TAG-1-2-\nz\n", "a\n// TAG-1-3-\nz\n"));
    assert!(cost("a\nz\n", "a\n// TAG-11-2-\nz\n") < cost("a\n// TAG-1-2-\nz\n", "a\n// TAG-11-2-\nz\n"));
}

#[inline]
fn line_hash(s: &str) -> u64 {
    let b = s.as_bytes();
    let mut h = (b.len() as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    let mut chunks = b.chunks_exact(8);
    for c in chunks.by_ref() {
        let w = u64::from_le_bytes(c.try_into().unwrap());
        h = (h.rotate_left(5) ^ w).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    let rem = chunks.remainder();
    if !rem.is_empty() {
        let mut tail = 0u64;
        for (i, &byte) in rem.iter().enumerate() {
            tail |= (byte as u64) << (i * 8);
        }
        h = (h.rotate_left(5) ^ tail).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    h ^= h >> 30;
    h = h.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    h ^= h >> 27;
    h = h.wrapping_mul(0x94d0_49bb_1331_11eb);
    h ^ (h >> 31)
}

/// Sorted line hashes: lets us rank hundreds of versions without diffing them.
///
/// Ranking / similarity only: uses a non-cryptographic 64-bit hash, so equal hashes
/// must NEVER decide that a line may be dropped or that two texts are equal.
#[cfg(test)]
pub fn lines(s: &str) -> Vec<u64> {
    let mut v: Vec<u64> = s.lines().map(line_hash).collect();
    v.sort_unstable();
    v
}

/// Is the newest candidate, `h`, where `new` was made from, whatever the others hold?
/// Yes if `new` is `h` with one run of lines replaced, where the lines taken out and the lines
/// put in have none in common and none of them is anywhere else in `h`, and if every other
/// candidate differs from `h` only in one stretch at least a line away from there that holds
/// none of them either. Then no comparison can pair these lines with anything but each other, so
/// comparing such a candidate with `new` finds this change again, and at least one more.
/// The line between the two stretches that is next to the candidate's must not be in it, or
/// `diffy` could move the lines in between. Texts that do not end in a newline are left to it.
pub fn settled<T: AsRef<str>>(new: &str, h: &str, mut others: impl Iterator<Item = T>) -> bool {
    one_change(new, h).is_some_and(|(head, tail, ours)| others.all(|j| elsewhere(j.as_ref(), h, head, tail, &ours)))
}

/// The first half of `settled`: where `h` and `new` differ, and the lines on either side of it.
fn one_change<'a>(new: &'a str, h: &'a str) -> Option<(usize, usize, Vec<&'a str>)> {
    // lines() takes a line that ends in \r\n for the same as one that ends in \n.
    if !new.ends_with('\n') || !h.ends_with('\n') || new.contains('\r') || h.contains('\r') { return None }
    let (head, tail) = shared(h, &[new]);
    let (out, put) = (&h[head..h.len() - tail], &new[head..new.len() - tail]);
    if out.len() + put.len() > 1024 { return None }
    if out.split_inclusive('\n').any(|l| put.split_inclusive('\n').any(|x| x == l)) { return None }
    let ours: Vec<&str> = out.split_inclusive('\n').chain(put.split_inclusive('\n')).collect();
    // Looked for as text after a newline, which is quicker than going line by line.
    let apart = |t: &str| ours.iter().any(|l| t.starts_with(l) || if l.len() < 32 {
        let mut b = [b'\n'; 32];
        b[1..=l.len()].copy_from_slice(l.as_bytes());
        std::str::from_utf8(&b[..=l.len()]).map_or(true, |x| t.contains(x))
    } else {
        t.match_indices(l).any(|(i, _)| i > 0 && t.as_bytes()[i - 1] == b'\n')
    });
    if apart(&h[..head]) || apart(&h[h.len() - tail..]) { return None }
    Some((head, tail, ours))
}

/// The second half: does `j` differ from `h` only away from that change, in lines that are not of it?
fn elsewhere(j: &str, h: &str, head: usize, tail: usize, ours: &[&str]) -> bool {
    if !j.ends_with('\n') || j.contains('\r') { return false }
    let (before, after) = shared(j, &[h]);
    let (theirs, here) = (&j[before..j.len() - after], &h[before..h.len() - after]);
    // The same text, and older: it comes second.
    if theirs.is_empty() && here.is_empty() { return true }
    let next = if h.len() - after < head {
        h[h.len() - after..head].split_inclusive('\n').next()
    } else if h.len() - tail < before {
        h[h.len() - tail..before].split_inclusive('\n').next_back()
    } else { return false };
    theirs.split_inclusive('\n').all(|l| !ours.contains(&l) && Some(l) != next) && here.split_inclusive('\n').all(|l| Some(l) != next)
}

/// The lines two different texts have in common, in order.
pub fn common(a: &str, b: &str) -> String {
    let mut o = diffy::DiffOptions::new();
    o.set_context_len(a.len().max(b.len()));
    o.create_patch(a, b).hunks().iter().flat_map(|h| h.lines()).filter_map(|l| match l { diffy::Line::Context(x) => Some(*x), _ => None }).collect()
}

/// Number of distinct edit hunks (changed regions separated by unchanged lines) between `a` and `b`.
/// Used to distinguish a same-spot edit (1 hunk) from a save whose diff against a newer version
/// deletes a peer's addition in a different part of the file (2+ hunks).
pub fn hunk_count(a: &str, b: &str) -> usize {
    fast_hunk_count(a, b).unwrap_or_else(|| whole_hunk_count(a, b))
}

fn whole_hunk_count(a: &str, b: &str) -> usize {
    let mut hunks = 0usize;
    let mut in_hunk = false;
    for d in diffy::create_patch(a, b).hunks().iter().flat_map(|h| h.lines()) {
        match d {
            diffy::Line::Context(_) => in_hunk = false,
            diffy::Line::Insert(_) | diffy::Line::Delete(_) => {
                if !in_hunk {
                    hunks += 1;
                    in_hunk = true;
                }
            }
        }
    }
    hunks
}

/// Few different lines, so that they are often next to themselves and to each other.
#[test]
fn fast_hunk_count_agrees_with_the_whole_patch() {
    let mut x = 88172645463325252u64;
    let mut r = |n: usize| { x ^= x << 13; x ^= x >> 7; x ^= x << 17; (x % n as u64) as usize };
    let (mut fast, runs) = (0, 200_000);
    for case in 0..runs {
        let kinds = [3, 6, 12, 40][case % 4];
        let line = |k: usize| format!("{}{}\n", ["a", "é", "日", "  x"][k % 4], k);
        let a: Vec<String> = (0..r(24)).map(|_| line(r(kinds))).collect();
        let mut b = a.clone();
        for _ in 0..r(5) {
            let at = r(b.len() + 1);
            match r(3) {
                0 => for k in 0..1 + r(4) { b.insert(at.min(b.len()), line(r(kinds) + k % 2 * r(100))) },
                1 => for _ in 0..1 + r(4) { if at < b.len() { b.remove(at); } },
                _ => if at < b.len() { b[at] = line(r(kinds)) },
            }
        }
        let (a, mut b) = (a.concat(), b.concat());
        if r(20) == 0 { b.pop(); }
        if let Some(n) = fast_hunk_count(&a, &b) {
            fast += 1;
            assert_eq!(n, whole_hunk_count(&a, &b), "{a:?} {b:?}");
        }
    }
    assert!(fast > runs / 3, "the fast way was sure only {fast} times of {runs}");
}

/// As `lines(s).len()`.
pub fn count(s: &str) -> usize {
    s.bytes().filter(|&b| b == b'\n').count() + (!s.is_empty() && !s.ends_with('\n')) as usize
}

/// As `apart(&lines(a), &lines(b))` for one `a` and many `b`. Each `b` is compared with the one before it,
/// and only the lines they don't share are counted. Hundreds of versions of a file that differ in a line
/// or two cost little more than looking at their texts, and nothing has to be kept for the next time.
pub struct Apart<T> {
    at: T,
    /// How many more of a line `at` has than `a`. Those with none are left out.
    more: crate::daemon::FastMap<u64, i32>,
    lines: usize,
    #[cfg(test)]
    counted: usize,
}

impl<T: AsRef<str>> Apart<T> {
    pub fn of(a: T) -> Self {
        Self { at: a, more: Default::default(), lines: 0, #[cfg(test)] counted: 0 }
    }

    pub fn to(&mut self, b: T) -> usize {
        let was = std::mem::replace(&mut self.at, b);
        let (a, b) = (was.as_ref(), self.at.as_ref());
        let (head, tail) = shared(a, &[b]);
        let (mut old, mut new) = (a[head..a.len() - tail].lines(), b[head..b.len() - tail].lines());
        let mut count = |l: Option<&str>, n: i32| {
            let Some(l) = l else { return };
            #[cfg(test)]
            { self.counted += 1 }
            let mut e = match self.more.entry(line_hash(l)) {
                std::collections::hash_map::Entry::Occupied(e) => e,
                std::collections::hash_map::Entry::Vacant(e) => { e.insert(n); self.lines += 1; return }
            };
            let v = *e.get();
            self.lines = self.lines - v.unsigned_abs() as usize + (v + n).unsigned_abs() as usize;
            if v + n == 0 { e.remove(); } else { *e.get_mut() = v + n }
        };
        loop {
            let (x, y) = (old.next(), new.next());
            if x.is_none() && y.is_none() { return self.lines }
            if x != y { count(x, -1); count(y, 1) }
        }
    }
}

#[test]
fn apart_step_by_step() {
    let mut r = crate::load::Rng(0x5eed);
    for _ in 0..3000 {
        let mut text = |_| -> String {
            let n = r.below(9);
            let mut t: String = (0..n).map(|_| ["a\n", "b\n", "c\n", "\n", "a\r\n", "a b\n"][r.below(6)]).collect();
            if r.below(3) == 0 { t.pop(); }
            t
        };
        let a = text(0);
        let mut far = Apart::of(a.clone());
        for b in (0..6).map(&mut text).collect::<Vec<_>>() {
            assert_eq!(far.to(b.clone()), apart(&lines(&a), &lines(&b)), "{a:?} {b:?}");
        }
    }
}

/// Many agents in one process read hundreds of versions of a file, and each of their saves is compared with all.
#[test]
fn many_versions_cost_only_what_differs() {
    let mut l: Vec<String> = (0..300).map(|i| format!("line {i}\n")).collect();
    let mut far = Apart::of(l.concat());
    for v in 0..400 {
        l[v * 37 % 300] = format!("line {} of version {v}\n", v * 37 % 300);
        far.to(l.concat());
    }
    assert!(far.counted <= 800, "counted {} lines", far.counted);
}

/// Lines present in one side only.
#[cfg(test)]
pub fn apart(a: &[u64], b: &[u64]) -> usize {
    let (mut i, mut j, mut same) = (0, 0, 0);
    while i < a.len() && j < b.len() {
        match a[i].cmp(&b[j]) {
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
            std::cmp::Ordering::Equal => (i, j, same) = (i + 1, j + 1, same + 1),
        }
    }
    a.len() + b.len() - 2 * same
}


/// b is exactly a with one complete line inserted at a line boundary.
pub fn insertion<'a>(a: &str, b: &'a str) -> Option<(usize, &'a str)> {
    if b.len() <= a.len() || !b.ends_with('\n') { return None }
    let same = prefix(a.as_bytes(), b.as_bytes());
    let start = a.as_bytes()[..same].iter().rposition(|&c| c == b'\n').map_or(0, |i| i + 1);
    let end = start + b.len() - a.len();
    let line = b.get(start..end)?;
    (line.find('\n') == Some(line.len()-1) && a[start..] == b[end..]).then_some((start, line))
}

/// Equivalent to `["<<<<<<<", "=======", "|||||||", ">>>>>>>"].iter().any(|m| s.contains(m))`,
/// inspecting every 7th byte in a single pass.
fn has_conflict_marker(s: &str) -> bool {
    let b = s.as_bytes();
    let mut i = 6;
    while i < b.len() {
        let c = b[i];
        if matches!(c, b'<' | b'=' | b'|' | b'>') {
            let mut lo = i;
            while lo > 0 && b[lo - 1] == c { lo -= 1; }
            let mut hi = i + 1;
            while hi < b.len() && b[hi] == c { hi += 1; }
            if hi - lo >= 7 { return true }
            i = hi + 6;
            continue;
        }
        i += 7;
    }
    false
}

/// Fast exact substring check (Horspool) for needles of 4..=255 bytes.
fn contains_fast(hay: &str, needle: &str) -> bool {
    let (h, n) = (hay.as_bytes(), needle.as_bytes());
    let m = n.len();
    if m == 0 { return true }
    if m > h.len() { return false }
    if m < 4 || m > 255 { return hay.contains(needle) }
    let mut skip = [m as u8; 256];
    for (i, &b) in n[..m - 1].iter().enumerate() {
        skip[b as usize] = (m - 1 - i) as u8;
    }
    let last = n[m - 1];
    let mut i = 0;
    while i + m <= h.len() {
        let c = h[i + m - 1];
        if c == last && h[i..i + m - 1] == n[..m - 1] {
            return true;
        }
        i += skip[c as usize] as usize;
    }
    false
}

/// If head only added lines too, find the gap between the earliest possible
/// prefix and the latest possible suffix. Repeated lines can make it ambiguous.
/// Returns `(merged, splice_at, inserted_line)`.
pub fn add_line<'a>(base: &str, head: &str, new: &'a str) -> Option<(String, usize, &'a str)> {
    let (at, line) = insertion(base, new)?;
    if head.len() < base.len() || !head.ends_with('\n') || contains_fast(head, line) { return None }
    let (left, right) = base.split_at(at);
    // Match `left` forward as a line-wise subsequence of `head`, skipping identical
    // stretches via `prefix()` and jumping over inserted blocks via `find()`.
    let (mut rem_l, mut rem_h) = (left, head);
    let mut lo = 0usize;
    while !rem_l.is_empty() {
        let p = prefix(rem_l.as_bytes(), rem_h.as_bytes());
        let cut = if p == rem_l.len() {
            p
        } else if p > 0 {
            rem_l.as_bytes()[..p].iter().rposition(|&c| c == b'\n').map_or(0, |i| i + 1)
        } else {
            0
        };
        if cut > 0 {
            lo += cut;
            rem_l = &rem_l[cut..];
            rem_h = &rem_h[cut..];
            continue;
        }
        let l_end = rem_l.as_bytes().iter().position(|&b| b == b'\n')? + 1;
        let l = &rem_l[..l_end];
        let mut scan = rem_h.as_bytes().iter().position(|&b| b == b'\n')? + 1;
        let pos = loop {
            let rel = rem_h[scan..].find(l)?;
            let abs = scan + rel;
            if rem_h.as_bytes()[abs - 1] == b'\n' { break abs }
            // `abs` is mid-line; skip to the start of the next line (always a UTF-8 boundary).
            scan = abs + rem_h.as_bytes()[abs..].iter().position(|&b| b == b'\n')? + 1;
        };
        let adv = pos + l_end;
        lo += adv;
        rem_l = &rem_l[l_end..];
        rem_h = &rem_h[adv..];
    }
    // Match `right` backward inside `head[lo..]`, skipping identical stretches via `suffix()`.
    let mut rem_r = right;
    let mut hi = head.len();
    while !rem_r.is_empty() {
        let s = suffix(rem_r.as_bytes(), rem_h.as_bytes());
        let cut = if s > 0 {
            let rb = rem_r.as_bytes();
            let hb = rem_h.as_bytes();
            let r_bound = s == rb.len() || rb[rb.len() - s - 1] == b'\n';
            let h_bound = s == hb.len() || hb[hb.len() - s - 1] == b'\n';
            if r_bound && h_bound {
                s
            } else {
                rb[rb.len() - s..].iter().position(|&c| c == b'\n').map_or(0, |i| s - i - 1)
            }
        } else {
            0
        };
        if cut > 0 {
            hi -= cut;
            rem_r = &rem_r[..rem_r.len() - cut];
            rem_h = &rem_h[..rem_h.len() - cut];
            continue;
        }
        if rem_h.is_empty() { return None }
        let l_start = rem_r.as_bytes()[..rem_r.len() - 1].iter().rposition(|&c| c == b'\n').map_or(0, |i| i + 1);
        let l = &rem_r[l_start..];
        let h_trim = rem_h.as_bytes()[..rem_h.len() - 1].iter().rposition(|&c| c == b'\n').map_or(0, |i| i + 1);
        let mut scan = h_trim;
        let pos = loop {
            let p = rem_h[..scan].rfind(l)?;
            if p == 0 || rem_h.as_bytes()[p - 1] == b'\n' { break p }
            // `p` is mid-line; jump to the start of that line (always a UTF-8 boundary and < p).
            scan = rem_h.as_bytes()[..p].iter().rposition(|&c| c == b'\n').map_or(0, |i| i + 1);
        };
        hi = lo + pos;
        rem_r = &rem_r[..l_start];
        rem_h = &rem_h[..pos];
    }
    if lo != hi {
        // If either neighbour could land inside the gap, let diffy choose.
        let gap = &head[lo..hi];
        if left.split_inclusive('\n').next_back().is_some_and(|l| contains_fast(gap, l))
            || right.split_inclusive('\n').next().is_some_and(|l| contains_fast(gap, l))
            || has_conflict_marker(head) || has_conflict_marker(line) { return None }
    }
    let mut out = String::with_capacity(head.len() + line.len());
    out.push_str(&head[..hi]);
    out.push_str(line);
    out.push_str(&head[hi..]);
    Some((out, hi, line))
}

#[test]
fn additions_match_diffy() {
    let texts: Vec<_> = (1..64u32).map(|n| (0..n.ilog2()).map(|i| if n & (1 << i) == 0 { "a\n" } else { "b\n" }).collect::<String>()).collect();
    for base in &texts {
        for at in (0..=base.len()).step_by(2) {
            for line in ["a\n", "x\n"] {
                let mut new = base.clone();
                new.insert_str(at, line);
                assert_eq!(cost(base, &new), whole_patch_cost(base, &new));
                assert_eq!(cost(&new, base), whole_patch_cost(&new, base));
                for head in &texts {
                    if let Some((fast, splice_at, ins)) = add_line(base, head, &new) {
                        assert_eq!(ins, line);
                        assert_eq!(&fast[splice_at..splice_at + ins.len()], ins);
                        let slow = diffy::merge(base, head, &new).unwrap_or_else(|s| crate::daemon::union(&s).0);
                        assert_eq!(fast, slow, "{base:?} {head:?} {new:?}");
                    }
                }
            }
        }
    }
}

#[test]
fn fast_add_line_matches_naive_and_diffy_on_random_inputs() {
    fn naive_add_line<'a>(base: &str, head: &str, new: &'a str) -> Option<(String, usize, &'a str)> {
        let (at, line) = insertion(base, new)?;
        if head.len() < base.len() || !head.ends_with('\n') || head.contains(line) { return None }
        let (left, right) = base.split_at(at);
        let mut rest = head.split_inclusive('\n');
        let (mut lo, mut hi) = (0, head.len());
        for l in left.split_inclusive('\n') {
            loop {
                let x = rest.next()?;
                lo += x.len();
                if x == l { break }
            }
        }
        for l in right.rsplit_terminator('\n') {
            loop {
                let x = rest.next_back()?;
                hi -= x.len();
                if &x[..x.len() - 1] == l { break }
            }
        }
        if lo != hi {
            let gap = &head[lo..hi];
            if left.split_inclusive('\n').next_back().is_some_and(|l| gap.contains(l))
                || right.split_inclusive('\n').next().is_some_and(|l| gap.contains(l))
                || ["<<<<<<<", "=======", "|||||||", ">>>>>>>"].iter().any(|m| head.contains(m) || line.contains(m)) { return None }
        }
        Some(([&head[..hi], line, &head[hi..]].concat(), hi, line))
    }

    // Targeted boundary checks for `has_conflict_marker` and `contains_fast`.
    for pad in 0..16 {
        let pfx = "x".repeat(pad);
        for m in ["<<<<<<<", "=======", "|||||||", ">>>>>>>"] {
            let s6 = format!("{pfx}{}y", &m[..6]);
            let s7 = format!("{pfx}{m}y");
            assert!(!has_conflict_marker(&s6), "false positive: {s6:?}");
            assert!(has_conflict_marker(&s7), "false negative: {s7:?}");
            assert!(contains_fast(&s7, m));
            assert!(!contains_fast(&s6, m));
        }
        let adj = format!("{pfx}<<<<<<=======y");
        assert!(has_conflict_marker(&adj));
        let adj6 = format!("{pfx}<<<<<<======y");
        assert!(!has_conflict_marker(&adj6));
    }

    // Reproducer where `suffix()` and `scan = abs + 1` sliced mid-UTF-8 character.
    {
        let base = "aé\né\nxé\nx→ b\n// © a\nxé\n©\n// é a\n";
        let head = "aé\né\nxé\n👍\n©\nx→ b\n// © a\n本\nxé\n©\n// é a\n";
        let new = "né24\naé\né\nxé\nx→ b\n// © a\nxé\n©\n// é a\n";
        assert_eq!(add_line(base, head, new), naive_add_line(base, head, new));
        if let Some((merged, _, _)) = add_line(base, head, new) {
            let slow = diffy::merge(base, head, new).unwrap_or_else(|s| crate::daemon::union(&s).0);
            assert_eq!(merged, slow);
        }
    }

    let mut st = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = || { st ^= st << 13; st ^= st >> 7; st ^= st << 17; st };
    let vocab = [
        "a\n", "b\n", "c\n", "\n", "a\r\n", "b\r\n", "\r\n", "xa\n", "a b\n",
        "    // body 0\n", "    let x = 1;\n", "    let y = f(1);\n",
        "'/\\(/g\\\n", "<<<<<<< ours\n", "=======\n", ">>>>>>> theirs\n",
        // Multi-byte UTF-8: shared first bytes (é/ü, ©/¡, 日/本, →/←, 👍/👎)
        // and shared last bytes (é/©, 本/€, 🚀/😀).
        "é\n", "ü\n", "©\n", "¡\n", "日本\n", "本\n", "€\n", "→\n", "←\n", "👍\n", "👎\n",
        "🚀\n", "😀\n", "aé\n", "xé\n", "x©\n", "x→ b\n", "// © a\n", "// é a\n",
    ];
    let mut hits = 0usize;
    let p = std::path::Path::new("a.rs");
    for case in 0..100_000 {
        let n_base = (next() % 16) as usize;
        let mut base_lines: Vec<String> = (0..n_base).map(|k| {
            if next() % 3 == 0 { format!("u{k}\n") } else { vocab[(next() as usize) % vocab.len()].to_string() }
        }).collect();
        let no_eol_base = next() % 12 == 0;
        if no_eol_base && !base_lines.is_empty() {
            if let Some(last) = base_lines.last_mut() { *last = last.trim_end_matches('\n').to_string(); }
        }
        let base: String = base_lines.concat();

        let mut head_lines = base_lines.clone();
        let nh = (next() % 6) as usize;
        for e in 0..nh {
            let pos = (next() as usize) % (head_lines.len() + 1);
            match next() % 5 {
                0..=3 => {
                    let l = if next() % 2 == 0 { format!("h_{case}_{e}\n") } else { vocab[(next() as usize) % vocab.len()].to_string() };
                    head_lines.insert(pos, l);
                }
                _ if !head_lines.is_empty() => {
                    head_lines.remove(pos.min(head_lines.len() - 1));
                }
                _ => {}
            }
        }
        let mut head: String = head_lines.concat();
        if next() % 16 == 0 { head.push_str("tail"); }

        let mut new_lines = base_lines.clone();
        let pos = (next() as usize) % (new_lines.len() + 1);
        let ins = match next() % 6 {
            0 => format!("    // TAG-{case}\n"),
            1 => format!("né{case}\n"),
            2 => format!("    // ©-{case}→👍\n"),
            3 => format!("    // TAG-{case}\r\n"),
            4 => vocab[(next() as usize) % vocab.len()].to_string(),
            _ => "no_newline".to_string(),
        };
        new_lines.insert(pos, ins);
        let new: String = new_lines.concat();

        let fast = add_line(&base, &head, &new);
        let want = naive_add_line(&base, &head, &new);
        assert_eq!(fast, want, "case={case} base={base:?} head={head:?} new={new:?}");
        if let Some((merged, splice_at, line)) = fast {
            hits += 1;
            let slow = match crate::daemon::line_merge(&base, &head, &new) {
                Ok(m) => crate::daemon::unhide(&m).into_owned(),
                Err(m) => {
                    let (t, left) = crate::daemon::union(&m);
                    assert_eq!(left, 0, "case={case} base={base:?} head={head:?} new={new:?}");
                    crate::daemon::unhide(&t).into_owned()
                }
            };
            assert_eq!(merged, slow, "diffy mismatch case={case} base={base:?} head={head:?} new={new:?}");
            if crate::layout::neutral_splice(&merged, splice_at, "", line) {
                let sound = |m: &str| crate::layout::balanced(p, m) != Some(false)
                    || [base.as_str(), head.as_str(), new.as_str()].iter().any(|x| crate::layout::balanced(p, x) == Some(false));
                assert!(sound(&merged), "neutral_splice soundness mismatch case={case} base={base:?} head={head:?} new={new:?}");
            }
        }
    }
    assert!(hits > 10_000, "too few hits: {hits}");
}

#[test]
fn pruning_never_skips_a_winner() {
    let mut texts = vec![String::new()];
    for _ in 0..3 {
        texts = texts.iter().flat_map(|s| ["", "\n", "a\n", "a b\n", " b\n", "a\r\n"].map(|l| s.clone() + l)).collect();
    }
    texts.extend(["a".to_string(), "a\n\nb".to_string()]);
    for a in &texts {
        for b in &texts {
            let d = apart(&lines(a), &lines(b));
            let score = whole_patch_cost(a, b);
            assert_eq!(cost(a, b), score, "{a:?} {b:?}");
            assert_eq!(patch_cost(a, b), score, "{a:?} {b:?}");
            assert_eq!(count(a), lines(a).len());
            assert_eq!(Apart::of(a).to(b), d, "{a:?} {b:?}");
            for best in [(1, 1), (1, 3), (1, 100)] {
                assert!(score >= best || contender(a, b, d, best), "{a:?} {b:?} {score:?} {best:?}");
            }
        }
    }
}

/// Texts of a few short lines, some of them repeated, with and without a last newline.
#[cfg(test)]
pub fn small(longest: u32) -> Vec<String> {
    let mut texts = vec![String::new()];
    let mut last = texts.clone();
    for _ in 0..longest {
        last = last.iter().flat_map(|s| ["a\n", "b\n", "c\n"].map(|l| s.clone() + l)).collect();
        texts.extend(last.iter().cloned());
    }
    let open: Vec<String> = texts.iter().filter(|t| t.len() <= 6).map(|t| t.clone() + "a").collect();
    texts.extend(open);
    texts
}

#[test]
fn comparing_only_where_they_differ_changes_nothing() {
    let texts = small(5);
    for a in &texts {
        for b in &texts {
            assert_eq!(patch_cost(a, b), whole_patch_cost(a, b), "{a:?} {b:?}");
            assert_eq!(Apart::of(a).to(b), apart(&lines(a), &lines(b)), "{a:?} {b:?}");
            let (head, tail) = shared(a, &[b]);
            let whole = |t: &str, at: usize| at == 0 || at == t.len() || t.as_bytes()[at - 1] == b'\n';
            assert!(a[..head] == b[..head] && a[a.len() - tail..] == b[b.len() - tail..] && head + tail <= a.len().min(b.len()));
            assert!(whole(a, head) && whole(a, a.len() - tail) && whole(b, b.len() - tail), "{a:?} {b:?}");
        }
    }
}

/// The candidate the save was made from, the long way: as `Core::infer` ends.
#[cfg(test)]
pub fn closest(new: &str, from: &[&str]) -> usize {
    let n = lines(new);
    let mut all: Vec<_> = from.iter().enumerate().map(|(i, t)| (apart(&lines(t), &n), std::cmp::Reverse(i))).collect();
    all.sort();
    let mut best = all[0].1.0;
    let mut score = cost(from[best], new);
    for &(d, std::cmp::Reverse(i)) in all.iter().take(3).skip(1) {
        if !contender(from[i], new, d, score) { continue }
        let c = cost(from[i], new);
        if c < score { (best, score) = (i, c) }
    }
    best
}

#[test]
fn the_newest_wins_only_when_it_would_anyway() {
    let mut texts = vec![String::new()];
    let mut last = texts.clone();
    // Four lines take a minute and a half: for the long runs.
    let longest = if std::env::var("RUNS").is_ok_and(|r| r.parse::<u64>().is_ok_and(|r| r >= 2000)) { 4 } else { 3 };
    for _ in 0..longest {
        last = last.iter().flat_map(|s| ["a\n", "a b\n", "\n", " b\n", "c\n", "d\n"].map(|l| s.clone() + l)).collect();
        texts.extend(last.iter().cloned());
    }
    texts.extend(["a".to_string(), "a\nd".to_string()]);
    let (mut sure, mut pairs) = (0u64, 0u64);
    for h in &texts {
        for new in &texts {
            let Some((head, tail, ours)) = one_change(new, h).filter(|_| h != new) else { continue };
            pairs += 1;
            for j in &texts {
                if elsewhere(j, h, head, tail, &ours) {
                    sure += 1;
                    assert_eq!(closest(new, &[j, h]), 1, "{j:?} {h:?} {new:?}");
                }
            }
        }
    }
    // Not a test of nothing.
    assert!(pairs > 1_000 && sure > 2_000, "{pairs} {sure}");
}

/// A quick hash of a whole text, to find the versions that might be the same.
pub fn sum(s: &[u8]) -> u64 {
    let mix = |h: u64, w: u64| (h.rotate_left(5) ^ w).wrapping_mul(0x517c_c1b7_2722_0a95);
    let word = |b: &[u8]| u64::from_le_bytes(b.try_into().unwrap());
    // Four at a time, each on its own: the processor does them side by side.
    let mut wide = s.chunks_exact(32);
    let mut h = [s.len() as u64, 1, 2, 3];
    for c in wide.by_ref() {
        for k in 0..4 { h[k] = mix(h[k], word(&c[k * 8..k * 8 + 8])) }
    }
    let mut words = wide.remainder().chunks_exact(8);
    let h = words.by_ref().fold(h.into_iter().fold(0, mix), |h, w| mix(h, word(w)));
    words.remainder().iter().fold(h, |h, &b| mix(h, b as u64))
}

#[test]
fn settled_agrees_with_closest_on_crlf() {
    let j = "b\r\nsep\n";
    let h = "sep\n";
    let new = "sep\nb\n";
    let from = [j, j, j, h];
    assert!(!settled(new, h, from[..3].iter().copied()) || closest(new, &from) == 3);
}

#[test]
fn ranked_order_and_apart_match_closest_on_random_histories() {
    // Pure large insertion/deletion (> 2048 B)
    let mut base = String::new();
    for i in 0..80 { base.push_str(&format!("line {i:03} padding text here\n")); }
    let mut big_ins = base.clone();
    for i in 0..120 { big_ins.push_str(&format!("added {i:03} more padding text here\n")); }
    assert!(big_ins.len() - base.len() > 2048);
    assert_eq!(Apart::of(&base).to(&big_ins), 120);
    assert_eq!(Apart::of(&big_ins).to(&base), 120);
    assert_eq!(apart(&lines(&base), &lines(&big_ins)), 120);

    // Random histories comparing ordered early-break top-3 ranking against naive closest().
    let mut st = 0x517c_c1b7_2722_0a95u64;
    let mut next = || { st ^= st << 13; st ^= st >> 7; st ^= st << 17; st };
    let vocab = [
        "a\n", "b\n", "c\n", "a b\n", "\n", "a\r\n", "d\n",
        "é\n", "ü\n", "©\n", "¡\n", "日本\n", "本\n", "€\n", "→\n", "←\n", "👍\n", "👎\n", "🚀\n", "😀\n",
    ];
    for _ in 0..5_000 {
        let mut hist: Vec<String> = Vec::new();
        let n_hist = 2 + (next() % 16) as usize;
        let mut cur: Vec<String> = (0..4 + (next() % 8) as usize).map(|k| format!("L{k}\n")).collect();
        for step in 0..n_hist {
            let pos = (next() as usize) % (cur.len() + 1);
            if next() % 4 == 0 && !cur.is_empty() {
                cur.remove(pos.min(cur.len() - 1));
            } else {
                let l = if next() % 2 == 0 { format!("v{step}\n") } else { vocab[(next() as usize) % vocab.len()].to_string() };
                cur.insert(pos, l);
            }
            hist.push(cur.concat());
        }
        let pick = (next() as usize) % hist.len();
        let mut new = hist[pick].clone();
        if next() % 3 == 0 { new.push_str("new_line\n"); } else { new.insert_str(0, "head_ins\n"); }
        let refs: Vec<&str> = hist.iter().map(String::as_str).collect();
        let want = closest(&new, &refs);

        let n_cnt = count(&new);
        let mut far = Apart::of(&*new);
        let mut order: Vec<(usize, std::cmp::Reverse<usize>)> = (0..refs.len())
            .map(|i| (count(refs[i]).abs_diff(n_cnt), std::cmp::Reverse(i)))
            .collect();
        order.sort_unstable();
        let mut c = [(usize::MAX, std::cmp::Reverse(0)); 3];
        for (lb, rev) in order {
            if (lb, rev) >= c[2] { break }
            let i = rev.0;
            let d = far.to(refs[i]);
            if (d, rev) < c[2] { c[2] = (d, rev); c.sort_unstable(); }
        }
        let mut best = c[0].1.0;
        let mut score = cost(refs[best], &new);
        for (d, std::cmp::Reverse(i)) in c.into_iter().skip(1) {
            if d == usize::MAX || !contender(refs[i], &new, d, score) { continue }
            let sc = cost(refs[i], &new);
            if sc < score { (best, score) = (i, sc) }
        }
        assert_eq!(best, want, "new={new:?} hist={refs:?}");
    }
}

fn find_unique_line_block(hay: &str, needle: &str) -> Option<usize> {
    let (hb, nb) = (hay.as_bytes(), needle.as_bytes());
    let nlen = nb.len();
    if nlen == 0 || nlen > hb.len() { return None }
    // Pick the longest single line inside `needle` as the Horspool key so long multi-line
    // anchors jump ~20-60 bytes per step instead of falling back to byte-wise Two-Way.
    let mut key_off = 0usize;
    let mut key_len = 0usize;
    let mut pos = 0usize;
    for l in needle.split_inclusive('\n') {
        if l.len() > key_len {
            key_off = pos;
            key_len = l.len();
        }
        pos += l.len();
    }
    let m = key_len.min(255);
    if m < 4 {
        let mut hit = None;
        let mut start = 0usize;
        while start + nlen <= hb.len() {
            let Some(rel) = hay[start..].find(needle) else { break };
            let i = start + rel;
            if i == 0 || hb[i - 1] == b'\n' {
                if hit.is_some() { return None }
                hit = Some(i);
            }
            // Advance to next line start (always a UTF-8 boundary) so overlapping blocks are caught.
            match hb[i..].iter().position(|&b| b == b'\n') {
                Some(nl) => start = i + nl + 1,
                None => break,
            }
        }
        return hit;
    }
    let key = &nb[key_off..key_off + m];
    let mut skip = [m as u8; 256];
    for (j, &b) in key[..m - 1].iter().enumerate() {
        skip[b as usize] = (m - 1 - j) as u8;
    }
    let last = key[m - 1];
    let max_p = hb.len() - (nlen - key_off);
    let mut p = key_off;
    let mut hit = None;
    while p <= max_p {
        let c = hb[p + m - 1];
        if c == last && hb[p..p + m - 1] == key[..m - 1] {
            let i = p - key_off;
            if (i == 0 || hb[i - 1] == b'\n') && hb[i..i + nlen] == *nb {
                if hit.is_some() { return None }
                hit = Some(i);
            }
            p += 1;
            continue;
        }
        p += skip[c as usize] as usize;
    }
    hit
}

/// Walk `a` and `b` line-by-line with bounded resync and 32-byte common-prefix skipping,
/// collecting the lines unmatched in each. Returns `None` if any hunk exceeds 64 lines or total
/// unmatched lines exceed 2,048.
///
/// Alignment-safety note: a greedy/windowed resync can pick a different alignment than Myers
/// (calling a line matched that Myers deletes and re-inserts). Callers MUST NOT treat
/// `(ca, cb)` as exact unless they verify `slack == 0` (`ca` and `cb` disjoint across the
/// whole file, see `splice_merge` and `fast_patch_cost`).
fn sync_changed<'a>(a: &'a str, b: &'a str) -> Option<(Vec<&'a str>, Vec<&'a str>)> {
    if a == b { return Some((vec![], vec![])) }
    let (h, t) = shared(a, &[b]);
    sync_walk(&a[h..a.len() - t], &b[h..b.len() - t], |_| {}, |_, _| {})
}

/// Core bounded-resync walker over already-trimmed `(ra, rb)`.
/// Calls `on_eq(eq)` for every non-empty matched line stretch and `on_hunk(x, y)` for every
/// resynced hunk `(x, y)` (strictly separated by non-empty matched stretches).
fn sync_walk<'a>(
    mut ra: &'a str,
    mut rb: &'a str,
    mut on_eq: impl FnMut(&'a str),
    mut on_hunk: impl FnMut(&'a str, &'a str),
) -> Option<(Vec<&'a str>, Vec<&'a str>)> {
    const MAX_HUNK: usize = 64;
    const MAX_TOTAL: usize = 2048;
    let (mut ca, mut cb) = (Vec::new(), Vec::new());
    let next_line = |s: &'a str| -> Option<(&'a str, &'a str)> {
        if s.is_empty() { return None }
        match s.as_bytes().iter().position(|&c| c == b'\n') {
            Some(i) => Some((&s[..i + 1], &s[i + 1..])),
            None => Some((s, "")),
        }
    };
    while !ra.is_empty() || !rb.is_empty() {
        let p = prefix(ra.as_bytes(), rb.as_bytes());
        if p > 0 {
            if p == ra.len() && p == rb.len() {
                on_eq(ra);
                break;
            }
            let cut = if p == ra.len() && ra.as_bytes()[p - 1] == b'\n'
                || p == rb.len() && rb.as_bytes()[p - 1] == b'\n'
            {
                p
            } else {
                ra.as_bytes()[..p].iter().rposition(|&c| c == b'\n').map_or(0, |i| i + 1)
            };
            if cut > 0 {
                on_eq(&ra[..cut]);
                ra = &ra[cut..];
                rb = &rb[cut..];
                continue;
            }
        }
        // Fast path for 1-line insert, delete, or replace without touching the hash tables.
        if let (Some((la, a1)), Some((lb, b1))) = (next_line(ra), next_line(rb)) {
            let a1_first = next_line(a1).map(|x| x.0);
            let b1_first = next_line(b1).map(|x| x.0);
            if b1_first == Some(la) {
                if cb.len() >= MAX_TOTAL { return None }
                cb.push(lb);
                on_hunk("", lb);
                rb = b1;
                continue;
            }
            if a1_first == Some(lb) {
                if ca.len() >= MAX_TOTAL { return None }
                ca.push(la);
                on_hunk(la, "");
                ra = a1;
                continue;
            }
            if a1_first == b1_first {
                if ca.len() >= MAX_TOTAL || cb.len() >= MAX_TOTAL { return None }
                ca.push(la);
                cb.push(lb);
                on_hunk(la, lb);
                ra = a1;
                rb = b1;
                continue;
            }
        }
        // Lockstep progressive expansion up to MAX_HUNK lines per side using two 256-byte
        // open-addressed index tables (load factor <= 65/256 = 25%). Stops as soon as
        // `k >= best_d`, reading O(d) lines instead of eagerly scanning 65 lines per side.
        let mut al = [""; MAX_HUNK + 1];
        let mut arem = [""; MAX_HUNK + 2];
        let mut asig = [0u64; MAX_HUNK + 1];
        let mut bl = [""; MAX_HUNK + 1];
        let mut brem = [""; MAX_HUNK + 2];
        let mut bsig = [0u64; MAX_HUNK + 1];
        let mut a_tab = [0u8; 256];
        let mut b_tab = [0u8; 256];
        arem[0] = ra;
        brem[0] = rb;
        let (mut sa, mut sb) = (ra, rb);
        let (mut an, mut bn) = (0usize, 0usize);
        let mut best: Option<(usize, usize)> = None;
        let mut best_d = usize::MAX;
        for k in 0..=MAX_HUNK {
            if k >= best_d { break }
            if let Some((l, rest)) = next_line(sa) {
                let sig = line_sig(l);
                let idx = an;
                al[idx] = l;
                asig[idx] = sig;
                sa = rest;
                an += 1;
                arem[an] = sa;
                // Probe `b_tab` for earliest matching line in `b`.
                let mut h = (sig as usize) & 255;
                while b_tab[h] != 0 {
                    let db = (b_tab[h] - 1) as usize;
                    if bsig[db] == sig && bl[db] == l {
                        if idx + db < best_d {
                            best = Some((idx, db));
                            best_d = idx + db;
                        }
                        break;
                    }
                    h = (h + 1) & 255;
                }
                // Insert earliest index of `l` into `a_tab`.
                let mut ha = (sig as usize) & 255;
                while a_tab[ha] != 0 {
                    let i = (a_tab[ha] - 1) as usize;
                    if asig[i] == sig && al[i] == l { break }
                    ha = (ha + 1) & 255;
                }
                if a_tab[ha] == 0 { a_tab[ha] = (idx + 1) as u8; }
            }
            if let Some((l, rest)) = next_line(sb) {
                let sig = line_sig(l);
                let idx = bn;
                bl[idx] = l;
                bsig[idx] = sig;
                sb = rest;
                bn += 1;
                brem[bn] = sb;
                // Probe `a_tab` for earliest matching line in `a`.
                let mut h = (sig as usize) & 255;
                while a_tab[h] != 0 {
                    let da = (a_tab[h] - 1) as usize;
                    if asig[da] == sig && al[da] == l {
                        if da + idx < best_d {
                            best = Some((da, idx));
                            best_d = da + idx;
                        }
                        break;
                    }
                    h = (h + 1) & 255;
                }
                // Insert earliest index of `l` into `b_tab`.
                let mut hb = (sig as usize) & 255;
                while b_tab[hb] != 0 {
                    let i = (b_tab[hb] - 1) as usize;
                    if bsig[i] == sig && bl[i] == l { break }
                    hb = (hb + 1) & 255;
                }
                if b_tab[hb] == 0 { b_tab[hb] = (idx + 1) as u8; }
            }
            if sa.is_empty() && sb.is_empty() {
                if an <= MAX_HUNK && bn <= MAX_HUNK && an + bn < best_d {
                    best = Some((an, bn));
                }
                break;
            }
        }
        let (da, db) = best?;
        if ca.len() + da > MAX_TOTAL || cb.len() + db > MAX_TOTAL { return None }
        ca.extend_from_slice(&al[..da]);
        cb.extend_from_slice(&bl[..db]);
        on_hunk(&ra[..ra.len() - arem[da].len()], &rb[..rb.len() - brem[db].len()]);
        ra = arem[da];
        rb = brem[db];
    }
    Some((ca, cb))
}

#[inline]
fn line_sig(l: &str) -> u64 {
    let mut h = (l.len() as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    let mut chunks = l.as_bytes().chunks_exact(8);
    for c in chunks.by_ref() {
        h = (h.rotate_left(5) ^ u64::from_le_bytes(c.try_into().unwrap())).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    for &b in chunks.remainder() {
        h = (h.rotate_left(5) ^ b as u64).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    h ^ (h >> 33)
}

/// True if no line in any slice of `a` equals any line in any slice of `b`.
/// Uses a 4096-bit stack Bloom filter over the smaller side when <= 512 lines, verifying every
/// Bloom hit with exact `&str` equality (lazily allocating a `HashSet` only if needed).
fn disjoint(a: &[&[&str]], b: &[&[&str]]) -> bool {
    let na: usize = a.iter().map(|s| s.len()).sum();
    let nb: usize = b.iter().map(|s| s.len()).sum();
    if na == 0 || nb == 0 { return true }
    if na * nb <= 64 {
        for sa in a {
            for &x in *sa {
                for sb in b {
                    if sb.contains(&x) { return false }
                }
            }
        }
        return true;
    }
    let (small, big, ns) = if na <= nb { (a, b, na) } else { (b, a, nb) };
    if ns <= 512 {
        let mut bits = [0u64; 64];
        for s in small {
            for &x in *s {
                let h = line_sig(x);
                for shift in [0, 12, 24] {
                    let bit = ((h >> shift) & 4095) as usize;
                    bits[bit >> 6] |= 1u64 << (bit & 63);
                }
            }
        }
        let mut exact: Option<std::collections::HashSet<&str>> = None;
        for s in big {
            for &x in *s {
                let h = line_sig(x);
                let hit = [0, 12, 24].iter().all(|&shift| {
                    let bit = ((h >> shift) & 4095) as usize;
                    bits[bit >> 6] & (1u64 << (bit & 63)) != 0
                });
                if !hit { continue }
                if ns <= 24 {
                    if small.iter().any(|ss| ss.contains(&x)) { return false }
                } else {
                    let set = exact.get_or_insert_with(|| {
                        let mut m = std::collections::HashSet::with_capacity(ns);
                        for ss in small { m.extend(ss.iter().copied()); }
                        m
                    });
                    if set.contains(x) { return false }
                }
            }
        }
        return true;
    }
    let mut set = std::collections::HashSet::with_capacity(ns);
    for s in small {
        set.extend(s.iter().copied());
    }
    for s in big {
        if s.iter().any(|x| set.contains(x)) { return false }
    }
    true
}

/// Fast three-way merge when `new`'s change is a single contiguous stretch separated from
/// `head`'s changes by untouched boundary lines (or a pure multi-line insertion into a gap
/// between unique boundary lines). Returns `(merged, old_mid, new_mid, splice_at)` only when
/// `line_merge` (+ `union` for pure gap insertions) is guaranteed to produce the exact same text.
///
/// Soundness proof for Case B (alignment-independence vs Myers `diffy::merge`):
/// Let `M_L` and `M_R` be the line multisets matched by `sync_changed(bl, hl)` and
/// `sync_changed(br, hr)`, `A` be the anchor lines (`prev + old_mid + next`, or `{prev, next}`
/// in the gap-insert case), `CA = cl_a ⊎ cr_a` be the lines unmatched in `base`, and
/// `CB = cl_b ⊎ cr_b` (`⊎ gap` in the gap-insert case) be the lines unmatched in `head`.
/// Because `sync_changed` matches identical lines 1-to-1 and puts every remaining line into
/// `(ca, cb)`, we have exact multiset identities:
///   `base = M_L ⊎ A ⊎ M_R ⊎ CA`   and   `head = M_L ⊎ A ⊎ M_R ⊎ CB`.
/// We verify:
///   1. `CA ∩ CB = ∅` (`slack == 0`),
///   2. `A ∩ (CA ∪ CB) = ∅` (no anchor line is deleted or inserted anywhere in `base` vs `head`).
/// From (1), for every line value `v`, `min(base(v), head(v)) == M_L(v) + A(v) + M_R(v)`, so
/// `|M_L| + |A| + |M_R|` attains the global multiset upper bound `Σ_v min(base(v), head(v))` on
/// ANY common subsequence of `(base, head)`. Therefore EVERY optimal LCS of `(base, head)`
/// (including Myers in `diffy`) must match the exact same multiset `M_L ⊎ A ⊎ M_R`:
///   - Myers cannot delete and re-insert a line that `sync_changed` called matched (doing so
///     would drop below the optimal LCS length, since no line in `CA` can match any line in `CB`).
///   - From (2), for every `v ∈ A`, `base(v) == head(v) == M_L(v) + A(v) + M_R(v)`, so every
///     optimal LCS matches ALL copies of `v` in `base` and `head`. Since matches are strictly
///     order-preserving and `bl` and `hl` contain the exact same count `M_L(v)` of `v`, every
///     line of `base`'s `anchor` must match the exact corresponding line of `head`'s `anchor`
///     (no edit can touch, slide across, or match across `anchor`).
///   - For `diff(base, new)`, `!slide(old_mid/new_mid, prev/next)` ensures `prev` and `next`
///     are matched 1-to-1 in every optimal LCS of `(base, new)` (any alignment skipping `prev`
///     or `next` loses at least 1 match relative to `|L| + LCS(old_mid, new_mid) + |R|`), so
///     `diff(base, new)` is `Equal` everywhere outside `old_mid -> new_mid`.
///   - Hence `diffy::merge` emits `hl` and `hr` verbatim regardless of which optimal alignment
///     Myers picks within `(bl, hl)` or `(br, hr)`, and splices `new_mid` at `anchor` (or
///     `gap + new_mid` via `union` in Subcase B2 when `gap ∩ new_mid = ∅`).
pub fn splice_merge<'a>(base: &'a str, head: &'a str, new: &'a str) -> Option<(String, &'a str, &'a str, usize)> {
    const MAX_MID_BYTES: usize = 8192;
    if !base.ends_with('\n') || !head.ends_with('\n') || !new.ends_with('\n') { return None }
    let (nh, nt) = shared(base, &[new]);
    let new_end = base.len() - nt;
    let old_mid = &base[nh..new_end];
    let new_mid = &new[nh..new.len() - nt];
    if old_mid == new_mid {
        return Some((head.to_string(), "", "", 0));
    }
    let (hh, ht) = shared(base, &[head]);
    let head_end = base.len() - ht;
    let head_old = &base[hh..head_end];
    let head_new = &head[hh..head.len() - ht];
    if head_old == head_new {
        return Some((new.to_string(), "", "", 0));
    }
    // Case A: `new` and `head` each differ from `base` in strictly separated stretches.
    if new_end < hh {
        let mid = &base[new_end..hh];
        let mid_first = mid.split_inclusive('\n').next()?;
        let mid_last = mid.split_inclusive('\n').next_back()?;
        let slide = |s: &str, l: &str| s.split_inclusive('\n').any(|x| x == l);
        if !slide(old_mid, mid_first) && !slide(new_mid, mid_first)
            && !slide(head_old, mid_last) && !slide(head_new, mid_last)
        {
            let mut out = String::with_capacity(nh + new_mid.len() + mid.len() + head_new.len() + ht);
            out.push_str(&base[..nh]);
            out.push_str(new_mid);
            out.push_str(mid);
            out.push_str(head_new);
            out.push_str(&base[head_end..]);
            return Some((out, old_mid, new_mid, nh));
        }
    } else if head_end < nh {
        let mid = &base[head_end..nh];
        let mid_first = mid.split_inclusive('\n').next()?;
        let mid_last = mid.split_inclusive('\n').next_back()?;
        let slide = |s: &str, l: &str| s.split_inclusive('\n').any(|x| x == l);
        if !slide(head_old, mid_first) && !slide(head_new, mid_first)
            && !slide(old_mid, mid_last) && !slide(new_mid, mid_last)
        {
            let splice_at = hh + head_new.len() + mid.len();
            let mut out = String::with_capacity(splice_at + new_mid.len() + nt);
            out.push_str(&base[..hh]);
            out.push_str(head_new);
            out.push_str(mid);
            out.push_str(new_mid);
            out.push_str(&base[new_end..]);
            return Some((out, old_mid, new_mid, splice_at));
        }
    }
    // Case B: `head` changed lines on both sides of `new`'s single contiguous hunk.
    if old_mid.len() + new_mid.len() > MAX_MID_BYTES { return None }
    let prev_start = if nh > 0 {
        base.as_bytes()[..nh - 1].iter().rposition(|&c| c == b'\n').map_or(0, |i| i + 1)
    } else {
        0
    };
    let next_end = if new_end < base.len() {
        new_end + base.as_bytes()[new_end..].iter().position(|&c| c == b'\n').map_or(base.len() - new_end, |i| i + 1)
    } else {
        base.len()
    };
    let prev = &base[prev_start..nh];
    let next = &base[new_end..next_end];
    if old_mid.is_empty() && (prev.is_empty() || next.is_empty()) { return None }
    let slide = |s: &str, l: &str| !l.is_empty() && s.split_inclusive('\n').any(|x| x == l);
    if slide(old_mid, prev) || slide(new_mid, prev) || slide(old_mid, next) || slide(new_mid, next) {
        return None;
    }
    let anchor = &base[prev_start..next_end];
    if anchor.is_empty() { return None }
    if find_unique_line_block(base, anchor) != Some(prev_start) { return None }

    // Subcase B1: `anchor` appears intact and uniquely in `head`.
    if let Some(pos) = find_unique_line_block(head, anchor) {
        if prev.is_empty() && pos != 0 { return None }
        if next.is_empty() && pos + anchor.len() != head.len() { return None }
        let (bl, hl) = (&base[..prev_start], &head[..pos]);
        let (br, hr) = (&base[next_end..], &head[pos + anchor.len()..]);
        let (cl_a, cl_b) = sync_changed(bl, hl)?;
        let (cr_a, cr_b) = sync_changed(br, hr)?;
        // Check (1): CA ∩ CB = ∅ (optimality & alignment-independence certificate).
        if !disjoint(&[&cl_a, &cr_a], &[&cl_b, &cr_b]) { return None }
        // Check (2): no changed line equals any anchor line (`prev`, `next`, or `old_mid`).
        let anchor_lines: Vec<&str> = anchor.split_inclusive('\n').collect();
        if !disjoint(&[&anchor_lines], &[&cl_a, &cr_a, &cl_b, &cr_b]) { return None }
        let splice_at = pos + prev.len();
        let mut out = String::with_capacity(head.len() - old_mid.len() + new_mid.len());
        out.push_str(&head[..splice_at]);
        out.push_str(new_mid);
        out.push_str(&head[splice_at + old_mid.len()..]);
        return Some((out, old_mid, new_mid, splice_at));
    }

    // Subcase B2: pure multi-line insertion (`old_mid` empty) where `head` also inserted `gap`
    // between unique `prev` and unique `next` (resolved cleanly by `union` as `gap + new_mid`).
    if !old_mid.is_empty() || prev.is_empty() || next.is_empty() { return None }
    if has_conflict_marker(base) || has_conflict_marker(head) || has_conflict_marker(new) { return None }
    if find_unique_line_block(base, prev) != Some(prev_start)
        || find_unique_line_block(base, next) != Some(new_end)
    {
        return None;
    }
    let pos_prev = find_unique_line_block(head, prev)?;
    let pos_next = find_unique_line_block(head, next)?;
    let gap_start = pos_prev + prev.len();
    if pos_next <= gap_start { return None }
    let gap = &head[gap_start..pos_next];
    let gap_lines: Vec<&str> = gap.split_inclusive('\n').collect();
    if gap_lines.is_empty() || gap_lines.len() > 2048 { return None }
    let new_mid_lines: Vec<&str> = new_mid.split_inclusive('\n').collect();
    // `gap` and `new_mid` share no line so `diffy::merge` + `union` emits `gap + new_mid` verbatim.
    if !disjoint(&[&gap_lines], &[&new_mid_lines]) { return None }
    let (bl, hl) = (&base[..prev_start], &head[..pos_prev]);
    let (br, hr) = (&base[next_end..], &head[pos_next + next.len()..]);
    let (cl_a, cl_b) = sync_changed(bl, hl)?;
    let (cr_a, cr_b) = sync_changed(br, hr)?;
    // Check (1): CA ∩ CB = ∅ where CB = cl_b ∪ cr_b ∪ gap.
    if !disjoint(&[&cl_a, &cr_a], &[&cl_b, &cr_b, &gap_lines]) { return None }
    // Check (2): {prev, next} ∩ (CA ∪ CB) = ∅.
    let anchor_lines = [prev, next];
    if !disjoint(&[&anchor_lines], &[&cl_a, &cr_a, &cl_b, &cr_b, &gap_lines]) { return None }
    let mut out = String::with_capacity(head.len() + new_mid.len());
    out.push_str(&head[..pos_next]);
    out.push_str(new_mid);
    out.push_str(&head[pos_next..]);
    Some((out, "", new_mid, pos_next))
}

#[cfg(test)]
fn expected_merge(base: &str, head: &str, new: &str) -> Option<String> {
    match crate::daemon::line_merge(base, head, new) {
        Ok(m) => Some(crate::daemon::unhide(&m).into_owned()),
        Err(m) => {
            let (t, left) = crate::daemon::union(&m);
            (left == 0).then(|| crate::daemon::unhide(&t).into_owned())
        }
    }
}

#[test]
fn splice_merge_matches_diffy() {
    let texts = small(3);
    let mut hits = 0usize;
    for base in &texts {
        for head in &texts {
            for new in &texts {
                if let Some((fast, old_mid, new_mid, _)) = splice_merge(base, head, new) {
                    hits += 1;
                    let slow = expected_merge(base, head, new);
                    assert_eq!(Some(fast), slow, "base={base:?} head={head:?} new={new:?} old={old_mid:?} new_m={new_mid:?}");
                }
            }
        }
    }
    assert!(hits > 1000, "too few hits: {hits}");
    // Multi-edit Rust files exercising Case B (edits in head on both sides of new's edit).
    let mut base = String::from("// file 0\n");
    for s in 0..80 { base.push_str(&format!("// s{s}\n// E{s}_0-000000\nlet _ = {s};\n")); }
    let mut case_b_hits = 0usize;
    for slot in [0usize, 1, 39, 40, 78, 79] {
        let new = base.replace(&format!("// E{slot}_0-000000\n"), &format!("// E{slot}_0-000001\n"));
        let head = base
            .replace("// E2_0-000000\n", "// E2_0-000005\n")
            .replace("// E77_0-000000\n", "// E77_0-000009\n");
        let (fast, old_m, new_m, _) = splice_merge(&base, &head, &new).expect("must hit splice_merge");
        let slow = expected_merge(&base, &head, &new).unwrap();
        assert_eq!(fast, slow);
        assert_eq!(old_m, format!("// E{slot}_0-000000\n"));
        assert_eq!(new_m, format!("// E{slot}_0-000001\n"));
        case_b_hits += 1;
    }
    assert_eq!(case_b_hits, 6);
}

#[test]
fn splice_merge_matches_full_merge_on_random_inputs() {
    let mut st = 0x517c_c1b7_2722_0a95u64;
    let mut next = || { st ^= st << 13; st ^= st >> 7; st ^= st << 17; st };
    // Heavily weighted with repeated source lines ("}", "", "    }", "    return x;")
    // plus conflict markers, CRLF, and multi-byte UTF-8 pairs sharing first/last bytes.
    let vocab = [
        "}\n", "}\n", "}\n", "\n", "\n", "    }\n", "    }\n", "    return x;\n", "    return x;\n",
        "    break;\n", "a\n", "b\n", "c\n", "    // TAG-1\n", "    // TAG-2\n",
        "    let x = 1;\n", "fn f() {\n",
        "<<<<<<< ours\n", "=======\n", "||||||| original\n", ">>>>>>> theirs\n",
        "a\r\n", "b\r\n",
        // Multi-byte UTF-8: shared first bytes (é/ü, ©/¡, 日/本, →/←, 👍/👎)
        // and shared last bytes (é/©, 本/€, 🚀/😀).
        "é\n", "ü\n", "©\n", "¡\n", "日本\n", "本\n", "€\n", "→\n", "←\n", "👍\n", "👎\n",
        "🚀\n", "😀\n", "aé\n", "x©\n", "// é a\n", "x→ b\n",
    ];
    let p = std::path::Path::new("t.rs");
    let mut hits = 0usize;
    let mut multi_hits = 0usize;
    for case in 0..100_000 {
        // Mix small (4..18 lines) and medium (20..90 lines) files with 1..25 line hunks.
        let n_base = if case % 4 == 0 {
            20 + (next() % 70) as usize
        } else {
            4 + (next() % 16) as usize
        };
        let base_lines: Vec<String> = (0..n_base).map(|k| {
            if next() % 3 == 0 { format!("u{k}\n") } else { vocab[(next() as usize) % vocab.len()].to_string() }
        }).collect();
        let base: String = base_lines.concat();
        let nh_edits = 1 + (next() % 4) as usize;
        let nn_edits = if next() % 5 == 0 { 2 } else { 1 };
        let mut mutate = |mut v: Vec<String>, edits: usize, big: bool, hard: bool| -> String {
            for e in 0..edits {
                let span = if big { 1 + (next() % 26) as usize } else { 1 + (next() % 4) as usize };
                let mk_line = |k: usize, n: &mut dyn FnMut() -> u64| -> String {
                    if n() % 2 == 0 { format!("ins_{case}_{e}_{k}\n") } else { vocab[(n() as usize) % vocab.len()].to_string() }
                };
                match next() % if hard { 6 } else { 3 } {
                    0 => {
                        let pos = (next() as usize) % (v.len() + 1);
                        let add: Vec<String> = (0..span).map(|k| mk_line(k, &mut next)).collect();
                        v.splice(pos..pos, add);
                    }
                    1 if !v.is_empty() => {
                        let pos = (next() as usize) % v.len();
                        let del = span.min(v.len() - pos);
                        let ins = if big { 1 + (next() % 26) as usize } else { 1 + (next() % 4) as usize };
                        let add: Vec<String> = (0..ins).map(|k| mk_line(k, &mut next)).collect();
                        v.splice(pos..pos + del, add);
                    }
                    2 if !v.is_empty() => {
                        let pos = (next() as usize) % v.len();
                        let del = span.min(v.len() - pos);
                        v.drain(pos..pos + del);
                    }
                    3 if !v.is_empty() => {
                        // Move a contiguous block elsewhere.
                        let pos = (next() as usize) % v.len();
                        let len = span.min(v.len() - pos);
                        let blk: Vec<String> = v.drain(pos..pos + len).collect();
                        let to = (next() as usize) % (v.len() + 1);
                        v.splice(to..to, blk);
                    }
                    4 if !v.is_empty() => {
                        // Copy a contiguous block elsewhere.
                        let pos = (next() as usize) % v.len();
                        let len = span.min(v.len() - pos);
                        let blk: Vec<String> = v[pos..pos + len].to_vec();
                        let to = (next() as usize) % (v.len() + 1);
                        v.splice(to..to, blk);
                    }
                    5 if v.len() > 1 => {
                        // Swap two lines.
                        let i = (next() as usize) % v.len();
                        let j = (next() as usize) % v.len();
                        v.swap(i, j);
                    }
                    _ => {}
                }
            }
            v.concat()
        };
        let big = case % 4 == 0;
        let head = mutate(base_lines.clone(), nh_edits, big, true);
        let mut new = mutate(base_lines.clone(), nn_edits, big, false);
        // Occasionally have `new` insert a block copied from `head` (both sides inserting peer text).
        if next() % 6 == 0 && !head.is_empty() {
            let hl: Vec<&str> = head.split_inclusive('\n').collect();
            let i = (next() as usize) % hl.len();
            let k = 1 + (next() % 4) as usize;
            let blk: Vec<String> = hl[i..(i + k).min(hl.len())].iter().map(|s| s.to_string()).collect();
            let mut w = base_lines.clone();
            let at = (next() as usize) % (w.len() + 1);
            w.splice(at..at, blk);
            new = w.concat();
        }
        let mut base = base;
        let mut head = head;
        if next() % 20 == 0 {
            base.pop();
            head.pop();
            new.pop();
        }
        if let Some((fast, old_mid, new_mid, splice_at)) = splice_merge(&base, &head, &new) {
            hits += 1;
            if old_mid.matches('\n').count() + new_mid.matches('\n').count() >= 4 {
                multi_hits += 1;
            }
            assert_eq!(fast.get(splice_at..splice_at + new_mid.len()), Some(new_mid),
                "splice_at mismatch case={case}");
            let slow = expected_merge(&base, &head, &new);
            assert_eq!(Some(fast.as_str()), slow.as_deref(),
                "case={case} base={base:?} head={head:?} new={new:?} old={old_mid:?} new_m={new_mid:?}");
            if crate::layout::neutral_splice(&fast, splice_at, old_mid, new_mid) {
                let sound = |m: &str| crate::layout::balanced(p, m) != Some(false)
                    || [base.as_str(), head.as_str(), new.as_str()].iter().any(|x| crate::layout::balanced(p, x) == Some(false));
                assert!(sound(&fast), "neutral_splice soundness mismatch case={case}");
            }
        }
    }
    assert!(hits > 10_000 && multi_hits > 1_000, "too few hits: hits={hits} multi_hits={multi_hits}");
}

#[test]
fn splice_merge_exhaustive_repeated_lines() {
    // Explicit alignment-sensitivity counterexamples where CA ∩ CB != ∅ must force fallback
    // (sync_changed would match a line that Myers can delete & re-insert differently).
    let cases = [
        ("}\nP\nQ\n}\nnext\n", "P\nQ\n}\n}\nnext\n", "}\nP\nQ\n}\nINS\nnext\n"),
        ("A\nB\nC\nZ\nA\nD\nE\n", "B\nC\nA\nZ\nD\nE\nA\n", "A\nB\nC\nZ\nINS\nA\nD\nE\n"),
        ("}\n\n    }\nreturn x\n}\n", "\n    }\n}\nreturn x\n}\n", "}\n\n    }\nreturn x\nNEW\n}\n"),
    ];
    for (base, head, new) in cases {
        if let Some((fast, _, _, _)) = splice_merge(base, head, new) {
            assert_eq!(Some(fast), expected_merge(base, head, new), "counterexample {base:?} {head:?} {new:?}");
        }
    }

    // Small exhaustive over repeated source lines + multi-byte UTF-8: all 85 texts of 0..=3 lines
    // over ["}\n", "\n", "return x\n", "é\n"] => 85^3 = 614,125 (base, head, new) triples.
    let alpha = ["}\n", "\n", "return x\n", "é\n"];
    let mut texts = vec![String::new()];
    let mut layer = texts.clone();
    for _ in 0..3 {
        let mut next = Vec::with_capacity(layer.len() * alpha.len());
        for s in &layer {
            for l in alpha { next.push(format!("{s}{l}")); }
        }
        texts.extend(next.iter().cloned());
        layer = next;
    }
    assert_eq!(texts.len(), 85);
    let mut hits = 0usize;
    for base in &texts {
        for head in &texts {
            for new in &texts {
                if let Some((fast, old_mid, new_mid, _)) = splice_merge(base, head, new) {
                    hits += 1;
                    let slow = expected_merge(base, head, new);
                    assert_eq!(Some(fast), slow, "base={base:?} head={head:?} new={new:?} old={old_mid:?} new_m={new_mid:?}");
                }
            }
        }
    }
    assert!(hits > 10_000, "too few exhaustive hits: {hits}");

    // Part 2: Exhaustive Case B with repeated lines on BOTH sides of a unique anchor.
    // All 0..=2 line texts over ["}\n", "\n", "return x\n", "é\n"] (21 texts) for
    // (bl, hl, br, hr) => 21^4 = 194,481 Case B configurations (plus Subcase B2 gap inserts).
    let texts2: Vec<&str> = texts.iter().take(1 + 4 + 16).map(String::as_str).collect();
    assert_eq!(texts2.len(), 21);
    let mut b_hits = 0usize;
    let mut b2_hits = 0usize;
    for &bl in &texts2 {
        for &hl in &texts2 {
            if bl == hl { continue }
            for &br in &texts2 {
                for &hr in &texts2 {
                    if br == hr { continue }
                    // Subcase B1: anchor = "P\n}\nQ\n" (includes repeated "}\n" inside anchor!)
                    let base = format!("{bl}P\n}}\nQ\n{br}");
                    let head = format!("{hl}P\n}}\nQ\n{hr}");
                    let new = format!("{bl}P\nNEW\n}}\nQ\n{br}");
                    if let Some((fast, _, _, _)) = splice_merge(&base, &head, &new) {
                        b_hits += 1;
                        assert_eq!(Some(fast), expected_merge(&base, &head, &new),
                            "Case B1 mismatch: bl={bl:?} hl={hl:?} br={br:?} hr={hr:?}");
                    }
                    // Subcase B2: gap insertion between unique P and Q.
                    if bl.len() <= 2 && br.len() <= 2 {
                        let base2 = format!("{bl}P\nQ\n{br}");
                        let head2 = format!("{hl}P\ngap1\ngap2\nQ\n{hr}");
                        let new2 = format!("{bl}P\nins1\nins2\nQ\n{br}");
                        if let Some((fast, _, _, _)) = splice_merge(&base2, &head2, &new2) {
                            b2_hits += 1;
                            assert_eq!(Some(fast), expected_merge(&base2, &head2, &new2),
                                "Case B2 mismatch: bl={bl:?} hl={hl:?} br={br:?} hr={hr:?}");
                        }
                    }
                }
            }
        }
    }
    assert!(b_hits > 10_000 && b2_hits > 500, "too few Case B exhaustive hits: b1={b_hits} b2={b2_hits}");
}

#[test]
fn splice_merge_matches_line_merge_on_real_git_files() {
    let mut pairs: Vec<(String, String, String)> = Vec::new();
    // 1. Load exported pairs from SWARM_REAL_PAIRS (each subdir/prefix has *_a and *_b).
    if let Ok(dir) = std::env::var("SWARM_REAL_PAIRS") {
        let mut entries: Vec<std::path::PathBuf> = std::fs::read_dir(&dir)
            .into_iter().flatten().flatten().map(|e| e.path()).collect();
        entries.sort();
        for p in entries {
            let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
            if let Some(stem) = name.strip_suffix("_a") {
                let pb = p.with_file_name(format!("{stem}_b"));
                if let (Ok(a), Ok(b)) = (std::fs::read_to_string(&p), std::fs::read_to_string(&pb)) {
                    if a != b && a.ends_with('\n') && b.ends_with('\n') {
                        pairs.push((stem.to_string(), a, b));
                    }
                }
            }
        }
    }
    // 2. Also pull real version pairs directly from git history of this repo when available.
    if pairs.is_empty() {
        let out = std::process::Command::new("git")
            .args(["log", "-n", "25", "--pretty=format:%H", "--", "src/lines.rs", "src/daemon.rs", "src/layout.rs"])
            .output();
        if let Ok(out) = out {
            if out.status.success() {
                let commits: Vec<String> = String::from_utf8_lossy(&out.stdout)
                    .lines().map(str::to_string).collect();
                for path in ["src/lines.rs", "src/layout.rs"] {
                    for win in commits.windows(2).take(10) {
                        let show = |rev: &str| {
                            std::process::Command::new("git")
                                .args(["show", &format!("{rev}:{path}")])
                                .output().ok()
                                .filter(|o| o.status.success())
                                .and_then(|o| String::from_utf8(o.stdout).ok())
                        };
                        if let (Some(a), Some(b)) = (show(&win[1]), show(&win[0])) {
                            if a != b && a.ends_with('\n') && b.ends_with('\n') {
                                pairs.push((format!("{path}@{}..{}", &win[1][..7], &win[0][..7]), a, b));
                            }
                        }
                    }
                }
            }
        }
    }
    if pairs.is_empty() { return }

    let mut st = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = || { st ^= st << 13; st ^= st >> 7; st ^= st << 17; st };
    let mut total = 0usize;
    let mut hits = 0usize;
    let mut case_b_hits = 0usize;
    let apply_edit = |lines: &[&str], tag: usize, n: &mut dyn FnMut() -> u64| -> String {
        let mut v: Vec<String> = lines.iter().map(|s| s.to_string()).collect();
        let span = 1 + (n() % 25) as usize;
        let mk = |k: usize, n: &mut dyn FnMut() -> u64| -> String {
            match n() % 5 {
                0 => "}\n".to_string(),
                1 => "\n".to_string(),
                2 => "    }\n".to_string(),
                3 if !lines.is_empty() => lines[(n() as usize) % lines.len()].to_string(),
                _ => format!("    // edit_{tag}_{k}\n"),
            }
        };
        match n() % 3 {
            0 => {
                let pos = (n() as usize) % (v.len() + 1);
                let add: Vec<String> = (0..span).map(|k| mk(k, n)).collect();
                v.splice(pos..pos, add);
            }
            1 if !v.is_empty() => {
                let pos = (n() as usize) % v.len();
                let del = span.min(v.len() - pos);
                let ins = 1 + (n() % 25) as usize;
                let add: Vec<String> = (0..ins).map(|k| mk(k, n)).collect();
                v.splice(pos..pos + del, add);
            }
            2 if !v.is_empty() => {
                let pos = (n() as usize) % v.len();
                let del = span.min(v.len() - pos);
                v.drain(pos..pos + del);
            }
            _ => {}
        }
        v.concat()
    };

    for (idx, (label, a, b)) in pairs.iter().enumerate() {
        let a_lines: Vec<&str> = a.split_inclusive('\n').collect();
        let b_lines: Vec<&str> = b.split_inclusive('\n').collect();
        for trial in 0..16 {
            let (base, bl, head_base, hl) = if trial % 2 == 0 {
                (a.as_str(), &a_lines, b.as_str(), &b_lines)
            } else {
                (b.as_str(), &b_lines, a.as_str(), &a_lines)
            };
            // Half the trials keep the real historical `head` verbatim; half apply an extra
            // random 1..25-line edit to `head` as well so both sides have synthetic + real hunks.
            let head_owned;
            let head = if trial < 8 {
                head_base
            } else {
                head_owned = apply_edit(hl, idx * 100 + trial * 2, &mut next);
                head_owned.as_str()
            };
            let new = apply_edit(bl, idx * 100 + trial * 2 + 1, &mut next);
            total += 1;
            if let Some((fast, old_mid, new_mid, _)) = splice_merge(base, head, &new) {
                hits += 1;
                let (nh, nt) = shared(base, &[&new]);
                let (hh, ht) = shared(base, &[head]);
                if !(base.len() - nt < hh || base.len() - ht < nh) {
                    case_b_hits += 1;
                }
                let slow = expected_merge(base, head, &new);
                assert_eq!(Some(fast), slow,
                    "real git mismatch label={label} trial={trial} old_len={} new_len={}", old_mid.len(), new_mid.len());
            }
        }
    }
    eprintln!("real_git_files: pairs={} total={} hits={} ({:.1}%) case_b_hits={}",
        pairs.len(), total, hits, 100.0 * hits as f64 / total.max(1) as f64, case_b_hits);
    assert!(hits > 0, "expected real git hits, pairs={} total={total}", pairs.len());
}

#[test]
fn splice_merge_handles_multibyte_utf8() {
    // Reproducer where `prefix()` in `sync_changed` ended mid-UTF-8 character.
    let base = "b\n日本\n本\n👍\n👍\né\nx©\n";
    let head = "b\n// é a\n日本\n日本\n本\n👍\n本\n👍\né\nx©\n";
    let new = "b\n日本\n本\n👍\n👍\né\nné588\nx©\n";
    if let Some((fast, _, _, _)) = splice_merge(base, head, new) {
        let slow = crate::daemon::line_merge(base, head, new).map(|s| crate::daemon::unhide(&s).into_owned());
        assert_eq!(Ok(fast.as_str()), slow.as_deref());
    }
    // Pair sharing first byte (é [C3 A9] vs ü [C3 BC]) right at `sync_changed` prefix.
    let b2 = "top\né\na\nb\nend\n";
    let h2 = "top\nü\na\nb\nend\n";
    let n2 = "top\né\na\nb\nmid\nend\n";
    if let Some((fast, _, _, _)) = splice_merge(b2, h2, n2) {
        let slow = crate::daemon::line_merge(b2, h2, n2).map(|s| crate::daemon::unhide(&s).into_owned());
        assert_eq!(Ok(fast.as_str()), slow.as_deref());
    }
}

#[test]
fn fast_patch_cost_exhaustive_small() {
    // All 781 texts of 0..=4 lines over ["a\n", "b\n", "a b\n", "\n", "é\n"]
    // (includes blank lines, `grew` lines "a b\n", and multi-byte UTF-8 "é\n").
    // 781 x 781 = 609,961 pairs.
    let alpha = ["a\n", "b\n", "a b\n", "\n", "é\n"];
    let mut texts = vec![String::new()];
    let mut layer = texts.clone();
    for _ in 0..4 {
        let mut next = Vec::with_capacity(layer.len() * alpha.len());
        for s in &layer {
            for l in alpha { next.push(format!("{s}{l}")); }
        }
        texts.extend(next.iter().cloned());
        layer = next;
    }
    assert_eq!(texts.len(), 781);
    let mut hits = 0usize;
    for a in &texts {
        for b in &texts {
            if let Some(fast) = fast_patch_cost(a, b) {
                hits += 1;
                let slow = whole_patch_cost(a, b);
                assert_eq!(fast, slow, "a={a:?} b={b:?}");
            }
        }
    }
    assert!(hits > 100_000, "too few fast_patch_cost exhaustive hits: {hits}");

    // Also test CRLF and missing trailing newline combinations exhaustively.
    let crlf_alpha = ["a\n", "a\r\n", "a b\n", "a b\r\n", "\n", "é\n"];
    let mut crlf = vec![String::new()];
    let mut l = crlf.clone();
    for _ in 0..2 {
        let mut next = Vec::new();
        for s in &l {
            for x in crlf_alpha { next.push(format!("{s}{x}")); }
        }
        crlf.extend(next.iter().cloned());
        l = next;
    }
    crlf.extend(["a".into(), "a\nb".into(), "a\r\nb".into(), "é".into()]);
    for a in &crlf {
        for b in &crlf {
            assert_eq!(cost(a, b), whole_patch_cost(a, b), "crlf a={a:?} b={b:?}");
        }
    }
}

#[test]
fn fast_patch_cost_matches_whole_on_random_and_real_files() {
    let mut st = 0x243f_6a88_85a3_08d3u64;
    let mut next = || { st ^= st << 13; st ^= st >> 7; st ^= st << 17; st };
    let vocab = [
        "}\n", "}\n", "\n", "\n", "    }\n", "    return x;\n", "a\n", "a b\n", "a\tb\n",
        "    let x = 1;\n", "a\r\n", "a b\r\n",
        "é\n", "ü\n", "©\n", "¡\n", "日本\n", "本\n", "€\n", "→\n", "←\n", "👍\n", "👎\n",
        "🚀\n", "😀\n", "aé\n", "x©\n", "// é a\n",
    ];
    let mut hits = 0usize;
    let mut multi_hunk_hits = 0usize;
    for case in 0..100_000 {
        let big = case % 5 == 0;
        let n_base = if big { 20 + (next() % 70) as usize } else { 2 + (next() % 16) as usize };
        let base_lines: Vec<String> = (0..n_base).map(|k| {
            if next() % 3 == 0 { format!("u{k}\n") } else { vocab[(next() as usize) % vocab.len()].to_string() }
        }).collect();
        let a: String = base_lines.concat();
        let mut v = base_lines;
        let nh = 1 + (next() % 4) as usize;
        for e in 0..nh {
            let span = if big { 1 + (next() % 25) as usize } else { 1 + (next() % 4) as usize };
            let mk = |k: usize, n: &mut dyn FnMut() -> u64| -> String {
                match n() % 4 {
                    0 => format!("new_{case}_{e}_{k}\n"),
                    1 => vocab[(n() as usize) % vocab.len()].to_string(),
                    2 => format!("u{k} grew\n"),
                    _ => format!("né_{case}_{k}→👍\n"),
                }
            };
            match next() % 7 {
                0 => {
                    let pos = (next() as usize) % (v.len() + 1);
                    let add: Vec<String> = (0..span).map(|k| mk(k, &mut next)).collect();
                    v.splice(pos..pos, add);
                }
                1 if !v.is_empty() => {
                    let pos = (next() as usize) % v.len();
                    let del = span.min(v.len() - pos);
                    let ins = if big { 1 + (next() % 26) as usize } else { 1 + (next() % 4) as usize };
                    let add: Vec<String> = (0..ins).map(|k| mk(k, &mut next)).collect();
                    v.splice(pos..pos + del, add);
                }
                2 if !v.is_empty() => {
                    let pos = (next() as usize) % v.len();
                    let del = span.min(v.len() - pos);
                    v.drain(pos..pos + del);
                }
                3 if !v.is_empty() => {
                    // Explicit `grew` append to an existing line.
                    let pos = (next() as usize) % v.len();
                    if let Some(stem) = v[pos].strip_suffix('\n') {
                        v[pos] = format!("{stem} extra\n");
                    }
                }
                4 if !v.is_empty() => {
                    // Move a contiguous block elsewhere.
                    let pos = (next() as usize) % v.len();
                    let len = span.min(v.len() - pos);
                    let blk: Vec<String> = v.drain(pos..pos + len).collect();
                    let to = (next() as usize) % (v.len() + 1);
                    v.splice(to..to, blk);
                }
                5 if !v.is_empty() => {
                    // Copy a contiguous block elsewhere.
                    let pos = (next() as usize) % v.len();
                    let len = span.min(v.len() - pos);
                    let blk: Vec<String> = v[pos..pos + len].to_vec();
                    let to = (next() as usize) % (v.len() + 1);
                    v.splice(to..to, blk);
                }
                6 if v.len() > 1 => {
                    // Swap two lines.
                    let i = (next() as usize) % v.len();
                    let j = (next() as usize) % v.len();
                    v.swap(i, j);
                }
                _ => {}
            }
        }
        let mut b: String = v.concat();
        if next() % 30 == 0 && b.ends_with('\n') { b.pop(); }
        if let Some(fast) = fast_patch_cost(&a, &b) {
            hits += 1;
            if nh >= 2 { multi_hunk_hits += 1; }
            let slow = whole_patch_cost(&a, &b);
            assert_eq!(fast, slow, "case={case} a={a:?} b={b:?}");
        }
        assert_eq!(cost(&a, &b), whole_patch_cost(&a, &b), "cost mismatch case={case}");
    }
    assert!(hits > 30_000 && multi_hunk_hits > 15_000, "too few hits: {hits} multi={multi_hunk_hits}");

    // Real git pairs (if SWARM_REAL_PAIRS is provided).
    if let Ok(dir) = std::env::var("SWARM_REAL_PAIRS") {
        let mut entries: Vec<std::path::PathBuf> = std::fs::read_dir(&dir)
            .into_iter().flatten().flatten().map(|e| e.path()).collect();
        entries.sort();
        let (mut r_tot, mut r_hit) = (0usize, 0usize);
        for p in entries {
            let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
            if let Some(stem) = name.strip_suffix("_a") {
                let pb = p.with_file_name(format!("{stem}_b"));
                if let (Ok(a), Ok(b)) = (std::fs::read_to_string(&p), std::fs::read_to_string(&pb)) {
                    for (x, y) in [(&a, &b), (&b, &a)] {
                        r_tot += 1;
                        if let Some(fast) = fast_patch_cost(x, y) {
                            r_hit += 1;
                            assert_eq!(fast, whole_patch_cost(x, y), "real git cost mismatch {stem}");
                        }
                    }
                }
            }
        }
        eprintln!("real_git_cost: total={r_tot} hits={r_hit} ({:.1}%)", 100.0 * r_hit as f64 / r_tot.max(1) as f64);
    }
}

#[test]
fn find_unique_and_disjoint_match_naive() {
    fn naive_unique(hay: &str, needle: &str) -> Option<usize> {
        if needle.is_empty() || needle.len() > hay.len() { return None }
        let (hb, nb) = (hay.as_bytes(), needle.as_bytes());
        let mut hit = None;
        for i in 0..=hb.len() - nb.len() {
            if (i == 0 || hb[i - 1] == b'\n') && &hb[i..i + nb.len()] == nb {
                if hit.is_some() { return None }
                hit = Some(i);
            }
        }
        hit
    }
    // Explicit overlapping cases (both short m < 4 and longer m >= 4).
    assert_eq!(find_unique_line_block("a\na\na\n", "a\na\n"), None);
    assert_eq!(find_unique_line_block("}\n}\n}\n", "}\n}\n"), None);
    assert_eq!(find_unique_line_block("aaaa\naaaa\naaaa\n", "aaaa\naaaa\n"), None);
    assert_eq!(find_unique_line_block("ééé\nééé\nééé\n", "ééé\nééé\n"), None);
    assert_eq!(find_unique_line_block("x\naaaa\naaaa\ny\n", "aaaa\naaaa\n"), Some(2));

    let mut st = 0x1337_cafe_babe_d00du64;
    let mut next = || { st ^= st << 13; st ^= st >> 7; st ^= st << 17; st };
    let pool = [
        "}\n", "\n", "a\n", "é\n", "ü\n", "©\n", "日本👍\n", "    return x;\n",
        "    let long_identifier_value = compute(12345);\n",
        &format!("{}\n", "x".repeat(300)),
    ];
    for _ in 0..20_000 {
        let n = 1 + (next() % 18) as usize;
        let ls: Vec<&str> = (0..n).map(|_| pool[(next() as usize) % pool.len()]).collect();
        let hay: String = ls.concat();
        let i0 = (next() as usize) % n;
        let len = 1 + (next() as usize) % (n - i0).min(5);
        let needle: String = ls[i0..i0 + len].concat();
        assert_eq!(find_unique_line_block(&hay, &needle), naive_unique(&hay, &needle),
            "hay={hay:?} needle={needle:?}");
        // Also test a needle absent from hay.
        let miss = format!("{needle}MISSING\n");
        assert_eq!(find_unique_line_block(&hay, &miss), None);
    }

    // `disjoint` across all size regimes (small, Bloom<=24, Bloom 25..=512, >512).
    let lines_pool: Vec<String> = (0..800).map(|i| format!("line_{i}_é\n")).collect();
    for case in 0..5_000 {
        let na = match case % 4 { 0 => (next() % 10) as usize, 1 => (next() % 30) as usize, 2 => 30 + (next() % 200) as usize, _ => 520 + (next() % 40) as usize };
        let nb = match case % 4 { 0 => (next() % 10) as usize, 1 => (next() % 30) as usize, 2 => 30 + (next() % 200) as usize, _ => 30 + (next() % 80) as usize };
        let a: Vec<&str> = (0..na).map(|_| lines_pool[(next() as usize) % 400].as_str()).collect();
        let off = if case % 2 == 0 { 400 } else { 0 };
        let mut b: Vec<&str> = (0..nb).map(|_| lines_pool[off + (next() as usize) % 400].as_str()).collect();
        if case % 6 == 0 && !a.is_empty() && !b.is_empty() {
            let idx = (next() as usize) % b.len();
            b[idx] = a[(next() as usize) % a.len()];
        }
        let s: std::collections::HashSet<&str> = a.iter().copied().collect();
        let want = !b.iter().any(|x| s.contains(x));
        let (a1, a2) = a.split_at(a.len() / 2);
        let (b1, b2) = b.split_at(b.len() / 2);
        assert_eq!(disjoint(&[a1, a2], &[b1, b2]), want, "case={case} na={na} nb={nb}");
    }
}

