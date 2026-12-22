//! How far apart two versions of a file are.

/// (changed lines, changed characters). A line that only gained text removes nothing,
/// so it counts as one addition: appending to a line a peer just added must not look
/// further away than adding that whole line. Characters alone would be wrong: one
/// peer's line and another's can differ by a digit.
pub fn cost(a: &str, b: &str) -> (usize, usize) {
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
