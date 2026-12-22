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
pub fn settled<'a>(new: &str, h: &str, mut others: impl Iterator<Item = &'a str>) -> bool {
    one_change(new, h).is_some_and(|(head, tail, ours)| others.all(|j| elsewhere(j, h, head, tail, &ours)))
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
pub fn sum(s: &str) -> u64 {
    let mix = |h: u64, w: u64| (h.rotate_left(5) ^ w).wrapping_mul(0x517c_c1b7_2722_0a95);
    let word = |b: &[u8]| u64::from_le_bytes(b.try_into().unwrap());
    // Four at a time, each on its own: the processor does them side by side.
    let mut wide = s.as_bytes().chunks_exact(32);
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
