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
    distance == 1 || matches!(a.bytes().zip(b.bytes()).find(|(x, y)| x != y), Some((b'\n', b' ' | b'\t')))
}

fn patch_cost(a: &str, b: &str) -> (usize, usize) {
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

/// Sorted line hashes: lets us rank hundreds of versions without diffing them.
pub fn lines(s: &str) -> Vec<u64> {
    use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
    let h = BuildHasherDefault::<DefaultHasher>::default();
    let mut v: Vec<u64> = s.lines().map(|l| h.hash_one(l)).collect();
    v.sort_unstable();
    v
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
    let same = a.bytes().zip(b.bytes()).take_while(|(x, y)| x == y).count();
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
                assert_eq!(cost(base, &new), patch_cost(base, &new));
                assert_eq!(cost(&new, base), patch_cost(&new, base));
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
            let score = patch_cost(a, b);
            assert_eq!(cost(a, b), score, "{a:?} {b:?}");
            for best in [(1, 1), (1, 3), (1, 100)] {
                assert!(score >= best || contender(a, b, d, best), "{a:?} {b:?} {score:?} {best:?}");
            }
        }
    }
}
