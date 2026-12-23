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

fn whole_patch_cost(a: &str, b: &str) -> (usize, usize) {
    let mut o = diffy::DiffOptions::new();
    o.set_context_len(0);
    o.create_patch(a, b).hunks().iter().map(|h| {
        let side = |del: bool| h.lines().iter().filter_map(|l| match l {
            diffy::Line::Delete(t) if del => Some(*t),
            diffy::Line::Insert(t) if !del => Some(*t),
            _ => None,
        }).collect::<String>();
        let (x, y) = (side(true), side(false));
        // The old line whole, then a space and more: not `1-2` inside `11-2`.
        let grew = !x.is_empty() && y.strip_prefix(x.trim_end_matches('\n')).is_some_and(|r| r.starts_with([' ', '\t']));
        let (x, y) = (x.as_bytes(), y.as_bytes());
        let head = x.iter().zip(y).take_while(|(p, q)| p == q).count();
        let tail = x[head..].iter().rev().zip(y[head..].iter().rev()).take_while(|(p, q)| p == q).count();
        let n = |t: &[u8]| t.iter().filter(|c| **c == b'\n').count();
        let lines = if grew { n(y).saturating_sub(n(x)).max(1) } else { n(x) + n(y) };
        (lines, x.len() + y.len() - 2 * (head + tail))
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

/// As `lines(s).len()`.
pub fn count(s: &str) -> usize {
    s.bytes().filter(|&b| b == b'\n').count() + (!s.is_empty() && !s.ends_with('\n')) as usize
}

/// As `apart(&lines(a), &lines(b))`, looking only at where they differ. None if that is much.
pub fn apart_by_text(a: &str, b: &str) -> Option<usize> {
    let (head, tail) = shared(a, &[b]);
    let (a, b) = (&a[head..a.len() - tail], &b[head..b.len() - tail]);
    if a.is_empty() || b.is_empty() {
        return Some(count(a) + count(b));
    }
    (a.len() + b.len() <= 2048).then(|| apart(&lines(a), &lines(b)))
}

/// Lines present in one side only.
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

/// If head only added lines too, find the gap between the earliest possible
/// prefix and the latest possible suffix. Repeated lines can make it ambiguous.
pub fn add_line(base: &str, head: &str, new: &str) -> Option<String> {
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
            if &x[..x.len()-1] == l { break }
        }
    }
    if lo != hi {
        // If either neighbour could land inside the gap, let diffy choose.
        let gap = &head[lo..hi];
        if left.split_inclusive('\n').next_back().is_some_and(|l| gap.contains(l))
            || right.split_inclusive('\n').next().is_some_and(|l| gap.contains(l))
            || ["<<<<<<<", "=======", "|||||||", ">>>>>>>"].iter().any(|m| head.contains(m) || line.contains(m)) { return None }
    }
    Some([&head[..hi], line, &head[hi..]].concat())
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
                    if let Some(fast) = add_line(base, head, &new) {
                        let slow = diffy::merge(base, head, &new).unwrap_or_else(|s| crate::daemon::union(&s).0);
                        assert_eq!(fast, slow, "{base:?} {head:?} {new:?}");
                    }
                }
            }
        }
    }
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
            assert_eq!(apart_by_text(a, b), Some(d), "{a:?} {b:?}");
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
            assert_eq!(apart_by_text(a, b), Some(apart(&lines(a), &lines(b))), "{a:?} {b:?}");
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
fn ranked_order_and_apart_by_text_match_closest_on_random_histories() {
    // Pure large insertion/deletion (> 2048 B)
    let mut base = String::new();
    for i in 0..80 { base.push_str(&format!("line {i:03} padding text here\n")); }
    let mut big_ins = base.clone();
    for i in 0..120 { big_ins.push_str(&format!("added {i:03} more padding text here\n")); }
    assert!(big_ins.len() - base.len() > 2048);
    assert_eq!(apart_by_text(&base, &big_ins), Some(120));
    assert_eq!(apart_by_text(&big_ins, &base), Some(120));
    assert_eq!(apart(&lines(&base), &lines(&big_ins)), 120);

    // Random histories comparing ordered early-break top-3 ranking against naive closest().
    let mut st = 0x517c_c1b7_2722_0a95u64;
    let mut next = || { st ^= st << 13; st ^= st >> 7; st ^= st << 17; st };
    let vocab = ["a\n", "b\n", "c\n", "a b\n", "\n", "a\r\n", "d\n"];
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
        let n_hash = std::cell::OnceCell::new();
        let mut order: Vec<(usize, std::cmp::Reverse<usize>)> = (0..refs.len())
            .map(|i| (count(refs[i]).abs_diff(n_cnt), std::cmp::Reverse(i)))
            .collect();
        order.sort_unstable();
        let mut c = [(usize::MAX, std::cmp::Reverse(0)); 3];
        for (lb, rev) in order {
            if (lb, rev) >= c[2] { break }
            let i = rev.0;
            let d = apart_by_text(refs[i], &new)
                .unwrap_or_else(|| apart(&lines(refs[i]), n_hash.get_or_init(|| lines(&new))));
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
    let mut hit = None;
    for (i, _) in hay.match_indices(needle) {
        if i == 0 || hay.as_bytes()[i - 1] == b'\n' {
            if hit.is_some() { return None }
            hit = Some(i);
        }
    }
    hit
}

/// Walk `a` and `b` line-by-line with bounded resync and 32-byte common-prefix skipping,
/// collecting the lines changed in each. Returns `None` if any hunk exceeds 3 lines or total
/// changed lines exceed 256.
fn sync_changed<'a>(a: &'a str, b: &'a str) -> Option<(Vec<&'a str>, Vec<&'a str>)> {
    if a == b { return Some((vec![], vec![])) }
    let (h, t) = shared(a, &[b]);
    let mut ra = &a[h..a.len() - t];
    let mut rb = &b[h..b.len() - t];
    let (mut ca, mut cb) = (Vec::new(), Vec::new());
    let next_line = |s: &'a str| -> Option<(&'a str, &'a str)> {
        if s.is_empty() { return None }
        match s.find('\n') {
            Some(i) => Some((&s[..i + 1], &s[i + 1..])),
            None => Some((s, "")),
        }
    };
    while !ra.is_empty() || !rb.is_empty() {
        let p = prefix(ra.as_bytes(), rb.as_bytes());
        if p > 0 {
            if p == ra.len() && p == rb.len() { break }
            let cut = if p == ra.len() && ra.as_bytes()[p - 1] == b'\n'
                || p == rb.len() && rb.as_bytes()[p - 1] == b'\n'
            {
                p
            } else {
                ra.as_bytes()[..p].iter().rposition(|&c| c == b'\n').map_or(0, |i| i + 1)
            };
            if cut > 0 {
                ra = &ra[cut..];
                rb = &rb[cut..];
                continue;
            }
        }
        // Fast path: 1-to-1 line replacement whose following lines match (or both end).
        if let (Some((la, a1)), Some((lb, b1))) = (next_line(ra), next_line(rb)) {
            if next_line(a1).map(|x| x.0) == next_line(b1).map(|x| x.0) {
                if ca.len() >= 256 || cb.len() >= 256 { return None }
                ca.push(la);
                cb.push(lb);
                ra = a1;
                rb = b1;
                continue;
            }
        }
        // General bounded resync up to 3 lines on each side (stack-only).
        let take4 = |mut s: &'a str| -> ([&'a str; 4], [&'a str; 5], usize) {
            let mut ls = [""; 4];
            let mut rem = [""; 5];
            rem[0] = s;
            let mut n = 0;
            while n < 4 {
                let Some((l, rest)) = next_line(s) else { break };
                ls[n] = l;
                s = rest;
                n += 1;
                rem[n] = s;
            }
            (ls, rem, n)
        };
        let (al, arem, an) = take4(ra);
        let (bl, brem, bn) = take4(rb);
        let mut found = None;
        'search: for d in 1..=6usize {
            for da in 0..=d.min(3) {
                let db = d - da;
                if db > 3 || da > an || db > bn { continue }
                let ok = if da == an && db == bn {
                    arem[da].is_empty() && brem[db].is_empty()
                } else if da < an && db < bn {
                    al[da] == bl[db]
                } else {
                    false
                };
                if ok {
                    found = Some((da, db));
                    break 'search;
                }
            }
        }
        let (da, db) = found?;
        if ca.len() + da > 256 || cb.len() + db > 256 { return None }
        ca.extend_from_slice(&al[..da]);
        cb.extend_from_slice(&bl[..db]);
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

fn contains_line(hay: &str, line: &str) -> bool {
    hay.match_indices(line).any(|(i, _)| i == 0 || hay.as_bytes()[i - 1] == b'\n')
}

/// True if any line in `needles` appears as a whole line in `hay`.
/// Uses a 1024-bit stack Bloom filter when there are > 2 needles so the check stays O(N).
fn any_line_in(hay: &str, needles: &[&str]) -> bool {
    if needles.is_empty() || hay.is_empty() { return false }
    if needles.len() <= 2 {
        return needles.iter().any(|&l| contains_line(hay, l));
    }
    let mut bits = [0u64; 16];
    let mark = |bits: &mut [u64; 16], h: u64| {
        for shift in [0, 10, 20] {
            let b = ((h >> shift) & 1023) as usize;
            bits[b >> 6] |= 1u64 << (b & 63);
        }
    };
    let maybe = |bits: &[u64; 16], h: u64| -> bool {
        [0, 10, 20].iter().all(|&shift| {
            let b = ((h >> shift) & 1023) as usize;
            bits[b >> 6] & (1u64 << (b & 63)) != 0
        })
    };
    for l in hay.split_inclusive('\n') {
        mark(&mut bits, line_sig(l));
    }
    needles.iter().any(|&l| maybe(&bits, line_sig(l)) && contains_line(hay, l))
}

/// Fast three-way merge when `new`'s change is a single contiguous stretch separated from
/// `head`'s changes by untouched boundary lines. Returns `(merged, old_mid, new_mid, splice_at)`
/// only when `diffy::merge` is guaranteed to produce the exact same clean `Ok(merged)`.
pub fn splice_merge<'a>(base: &'a str, head: &'a str, new: &'a str) -> Option<(String, &'a str, &'a str, usize)> {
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
    // Case B: `head` changed lines on both sides of `new`'s single small hunk.
    if old_mid.len() + new_mid.len() > 512 { return None }
    let prev_start = if nh > 0 {
        base[..nh - 1].rfind('\n').map_or(0, |i| i + 1)
    } else {
        0
    };
    let next_end = if new_end < base.len() {
        new_end + base[new_end..].find('\n').map_or(base.len() - new_end, |i| i + 1)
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
    let pos = find_unique_line_block(head, anchor)?;
    if prev.is_empty() && pos != 0 { return None }
    if next.is_empty() && pos + anchor.len() != head.len() { return None }
    let (bl, hl) = (&base[..prev_start], &head[..pos]);
    let (br, hr) = (&base[next_end..], &head[pos + anchor.len()..]);
    let (cl_a, cl_b) = sync_changed(bl, hl)?;
    let (cr_a, cr_b) = sync_changed(br, hr)?;
    // Neither side's edits may touch anchor lines (no slide) or match across anchor (no LCS crossing).
    let touches_anchor = |l: &str| (!prev.is_empty() && l == prev) || (!next.is_empty() && l == next)
        || old_mid.split_inclusive('\n').any(|x| x == l);
    if cl_a.iter().chain(&cl_b).chain(&cr_a).chain(&cr_b).any(|&l| touches_anchor(l)) { return None }
    if any_line_in(hr, &cl_a) || any_line_in(br, &cl_b) { return None }
    if any_line_in(hl, &cr_a) || any_line_in(bl, &cr_b) { return None }
    let splice_at = pos + prev.len();
    let mut out = String::with_capacity(head.len() - old_mid.len() + new_mid.len());
    out.push_str(&head[..splice_at]);
    out.push_str(new_mid);
    out.push_str(&head[splice_at + old_mid.len()..]);
    Some((out, old_mid, new_mid, splice_at))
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
                    let slow = crate::daemon::line_merge(base, head, new).map(|s| crate::daemon::unhide(&s).into_owned());
                    assert_eq!(Ok(fast), slow, "base={base:?} head={head:?} new={new:?} old={old_mid:?} new_m={new_mid:?}");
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
        let slow = crate::daemon::line_merge(&base, &head, &new).unwrap();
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
    let vocab = [
        "a\n", "b\n", "c\n", "\n", "    // TAG-1\n", "    // TAG-2\n",
        "    let x = 1;\n", "fn f() {\n", "}\n",
        "<<<<<<< ours\n", "=======\n", "||||||| original\n", ">>>>>>> theirs\n",
        "a\r\n", "b\r\n",
        // Multi-byte UTF-8: shared first bytes (é/ü, ©/¡, 日/本, →/←, 👍/👎)
        // and shared last bytes (é/©, 本/€, 🚀/😀).
        "é\n", "ü\n", "©\n", "¡\n", "日本\n", "本\n", "€\n", "→\n", "←\n", "👍\n", "👎\n",
        "🚀\n", "😀\n", "aé\n", "x©\n", "// é a\n", "x→ b\n",
    ];
    let mut hits = 0usize;
    for case in 0..50_000 {
        let n_base = 2 + (next() % 14) as usize;
        let base_lines: Vec<String> = (0..n_base).map(|k| {
            if next() % 3 == 0 { format!("u{k}\n") } else { vocab[(next() as usize) % vocab.len()].to_string() }
        }).collect();
        let base: String = base_lines.concat();
        let nh_edits = 1 + (next() % 4) as usize;
        let nn_edits = 1 + (next() % 2) as usize;
        let mut mutate = |mut v: Vec<String>, edits: usize| -> String {
            for e in 0..edits {
                match next() % 3 {
                    0 => {
                        let pos = (next() as usize) % (v.len() + 1);
                        let l = if next() % 2 == 0 { format!("ins_{case}_{e}\n") } else { vocab[(next() as usize) % vocab.len()].to_string() };
                        v.insert(pos, l);
                    }
                    1 if !v.is_empty() => {
                        let pos = (next() as usize) % v.len();
                        v[pos] = if next() % 2 == 0 { format!("rep_{case}_{e}\n") } else { vocab[(next() as usize) % vocab.len()].to_string() };
                    }
                    2 if !v.is_empty() => {
                        let pos = (next() as usize) % v.len();
                        v.remove(pos);
                    }
                    _ => {}
                }
            }
            v.concat()
        };
        let head = mutate(base_lines.clone(), nh_edits);
        let new = mutate(base_lines.clone(), nn_edits);
        if let Some((fast, old_mid, new_mid, _)) = splice_merge(&base, &head, &new) {
            hits += 1;
            let slow = crate::daemon::line_merge(&base, &head, &new).map(|s| crate::daemon::unhide(&s).into_owned());
            assert_eq!(Ok(fast.as_str()), slow.as_deref(), "case={case} base={base:?} head={head:?} new={new:?} old={old_mid:?} new_m={new_mid:?}");
        }
    }
    assert!(hits > 5_000, "too few hits: {hits}");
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
