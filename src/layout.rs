//! Second try when a line merge conflicts: compare code, not layout.
//!
//! A formatter restyles a whole file while a peer edits one line of it. As lines
//! both changed everything; as tokens only one of them changed anything. So take
//! the restyled text and re-apply the other side's real changes to it. Changes
//! by both sides that touch the same original line stay a conflict.
use std::path::Path;

#[derive(Clone, Copy, PartialEq)]
struct Lang {
    /// `;` at a line end, trailing `,` and quote style are only style (JavaScript).
    loose: bool,
}

fn lang(p: &Path) -> Option<Lang> {
    // Only where spacing between tokens means nothing. Not Python, YAML, Markdown.
    match p.extension()?.to_str()? {
        "js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" | "mts" | "cts" => Some(Lang { loose: true }),
        "rs" | "go" | "c" | "h" | "cc" | "cpp" | "hpp" | "java" | "kt" | "cs" | "json" => Some(Lang { loose: false }),
        _ => None,
    }
}

struct Tok {
    /// What it means, for comparing.
    key: String,
    start: usize,
    end: usize,
    line: usize,
}

fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$' || b >= 128
}

fn tokens(s: &str, l: Lang) -> Vec<Tok> {
    let b = s.as_bytes();
    let (mut out, mut i, mut line): (Vec<Tok>, usize, usize) = (vec![], 0, 0);
    while i < b.len() {
        let (from, at) = (i, line);
        match b[i] {
            b'\n' => {
                line += 1;
                i += 1;
                continue;
            }
            c if c.is_ascii_whitespace() => {
                i += 1;
                continue;
            }
            b'/' if b.get(i + 1) == Some(&b'/') => {
                // `// a // b` is two notes, added one after the other.
                let end = s[i..].find('\n').unwrap_or(s.len() - i);
                i += s[i + 2..i + end].find(" //").map_or(end, |n| n + 2);
            }
            b'/' if b.get(i + 1) == Some(&b'*') => i += s[i..].find("*/").map_or(s.len() - i, |n| n + 2),
            q @ (b'"' | b'\'' | b'`') => {
                let mut j = i + 1;
                while j < b.len() && b[j] != q && (q == b'`' || b[j] != b'\n') {
                    j += if b[j] == b'\\' { 2 } else { 1 };
                }
                // No closing quote on this line (a Rust lifetime, a regex): plain mark.
                i = if j < b.len() && b[j] == q { j + 1 } else { i + 1 };
            }
            c if is_word(c) => while i < b.len() && is_word(b[i]) { i += 1 },
            _ => i += 1,
        }
        let text = &s[from..i];
        line += text.matches('\n').count();
        let rest = s[i..].trim_start();
        if l.loose && (text == ";" && (rest.is_empty() || s[i..].trim_start_matches([' ', '\t']).starts_with(['\n', '/']))
            || text == "," && rest.starts_with([')', ']', '}'])) {
            continue; // style, not code
        }
        let key = if text.starts_with("/*") {
            text.split_whitespace().collect::<Vec<_>>().join(" ") // re-indented
        } else if l.loose && text.len() > 1 && text.starts_with(['"', '\'']) {
            format!("'{}'", text[1..text.len() - 1].replace("\\\"", "\"").replace("\\'", "'"))
        } else {
            text.trim_end().to_string()
        };
        out.push(Tok { key, start: from, end: i, line: at });
    }
    if l.loose { unwrap(s, out) } else { out }
}

/// Formatters wrap long values in parentheses: `return (a + b)`. That is style too.
fn unwrap(s: &str, mut t: Vec<Tok>) -> Vec<Tok> {
    let mut drop = vec![false; t.len()];
    for i in 1..t.len() {
        if t[i].key != "(" || !["return", "=", ">", ":", "?"].contains(&t[i - 1].key.as_str()) || t.get(i + 1).is_none_or(|x| x.key == "{" || x.key == ")") {
            continue;
        }
        let (mut deep, mut comma, mut j) = (0, false, i);
        while j < t.len() {
            match t[j].key.as_str() {
                "(" | "[" | "{" => deep += 1,
                ")" | "]" | "}" => deep -= 1,
                "," if deep == 1 => comma = true,
                _ => {}
            }
            if deep == 0 { break }
            j += 1;
        }
        let after = s.get(t.get(j).map_or(s.len(), |x| x.end)..).unwrap_or("").trim_start_matches([' ', '\t']);
        if deep == 0 && !comma && (after.is_empty() || after.starts_with([';', '\n', ',', ')', ']', '}'])) {
            (drop[i], drop[j]) = (true, true);
        }
    }
    let mut d = drop.iter();
    t.retain(|_| !d.next().unwrap());
    t
}

/// Do all brackets close? None if this is not a language we read.
pub fn balanced(p: &Path, s: &str) -> Option<bool> {
    lang(p)?;
    let mut open = vec![];
    for t in tokens(s, Lang { loose: false }) {
        match t.key.as_str() {
            "(" => open.push(")"),
            "[" => open.push("]"),
            "{" => open.push("}"),
            k @ (")" | "]" | "}") => if open.pop() != Some(k) { return Some(false) },
            _ => {}
        }
    }
    Some(open.is_empty())
}

/// Original tokens [from, to) became side tokens [a, b).
struct Change { from: usize, to: usize, a: usize, b: usize }

fn changes(orig: &[Tok], side: &[Tok], src: &str) -> Vec<Change> {
    let text = |t: &[Tok]| t.iter().map(|t| t.key.replace('\n', "\u{1}") + "\n").collect::<String>();
    let (o, s) = (text(orig), text(side));
    let mut d = diffy::DiffOptions::new();
    d.set_context_len(0);
    d.create_patch(&o, &s).hunks().iter().flat_map(|h| {
        // With an empty range the header names the line before it.
        let at = |r: diffy::HunkRange| if r.len() == 0 { r.start() } else { r.start() - 1 };
        let (x, y) = (h.old_range(), h.new_range());
        let c = Change { from: at(x), to: at(x) + x.len(), a: at(y), b: at(y) + y.len() };
        // "Added lines, then changed the next one" arrives as one change: split it.
        let cut = c.b - (c.to - c.from).min(c.b - c.a);
        let fresh = |k: usize| src[if k == 0 { 0 } else { side[k - 1].end }..side[k].start].contains('\n');
        if c.from < c.to && cut > c.a && fresh(c.a) && fresh(cut) {
            return vec![Change { from: c.from, to: c.from, a: c.a, b: cut }, Change { a: cut, ..c }];
        }
        vec![c]
    }).collect()
}

/// `onto` with the changes `from` made since `base`. None: they truly clash.
fn apply(base: &str, onto: &str, from: &str, l: Lang) -> Option<String> {
    let (o, t, f) = (tokens(base, l), tokens(onto, l), tokens(from, l));
    let (mine, theirs) = (changes(&o, &t, onto), changes(&o, &f, from));
    // The original lines a change touches. An insertion belongs to the line it follows.
    let lines = |c: &Change| {
        let first = if c.from == c.to { c.from.saturating_sub(1) } else { c.from };
        let last = c.to.max(first + 1).min(o.len()) - 1;
        (o[first.min(last)].line, o[last].line)
    };
    if o.is_empty() {
        return None;
    }
    // Lines added between others touch none of them.
    let whole = |c: &Change, side: &[Tok], text: &str| c.from == c.to && c.a < c.b
        && text[if c.a == 0 { 0 } else { side[c.a - 1].end }..side[c.a].start].contains('\n')
        && text[side[c.b - 1].end..].trim_start_matches([' ', '\t', ';', ',']).starts_with(['\n']);
    // Where an untouched original token sits in `onto`.
    let place = |k: usize| -> Option<usize> {
        let mut shift = 0isize;
        for c in &mine {
            if c.from <= k && k < c.to {
                return None;
            }
            if c.to <= k {
                shift += (c.b - c.a) as isize - (c.to - c.from) as isize;
            }
        }
        Some((k as isize + shift) as usize)
    };
    let note = |c: &Change, side: &[Tok]| c.from == c.to && c.b == c.a + 1 && side[c.a].key.starts_with("//");
    // Both adding members to one `{ a, b }` or `[a, b]`. Not `(a, b)`: arguments have places.
    let member = |c: &Change, side: &[Tok]| c.from == c.to && c.b > c.a + 1 && side[c.a].key == "," && {
        let mut deep = 0;
        o[..c.from].iter().rev().find_map(|x| match x.key.as_str() {
            ")" | "]" | "}" => { deep += 1; None }
            k @ ("(" | "[" | "{") => { deep -= 1; (deep < 0).then_some(k != "(") }
            _ => None,
        }).unwrap_or(false)
    };
    let notes = |m: &Change, c: &Change| m.from == c.from && !whole(m, &t, onto) && !whole(c, &f, from)
        && (note(m, &t) && note(c, &f) || member(m, &t) && member(c, &f));
    let (mut out, mut done, mut applied) = (String::new(), 0, vec![]);
    for c in &theirs {
        let (p, q) = lines(c);
        // The very same change on both sides is no clash, and is already there.
        let same = |m: &&Change| m.from == c.from && m.to == c.to && t[m.a..m.b].iter().map(|x| &x.key).eq(f[c.a..c.b].iter().map(|x| &x.key));
        if mine.iter().any(|m| same(&m)) {
            continue;
        }
        let added = whole(c, &f, from);
        // Both added lines at the same spot: keep both, ours first.
        let beside = mine.iter().find(|m| added && m.from == c.from && whole(m, &t, onto) || notes(m, c));
        if mine.iter().any(|m| {
            let (x, y) = lines(m);
            // Removing something right where the other side worked may be a writer
            // that never saw it. Only a person can tell, so do not decide quietly.
            let shrinks = |c: &Change| c.b - c.a < c.to - c.from
                || o[c.from..c.to].iter().any(|t| t.key.starts_with("//") || t.key.starts_with("/*"));
            // Different parts of one line, with untouched code between them, are
            // two edits. Both appending a comment to it is two additions.
            let apart = m.to < c.from || c.to < m.from;
            if apart || notes(m, c) { return false }
            (shrinks(m) || shrinks(c)) && m.from <= c.to && c.from <= m.to || !added && !whole(m, &t, onto) && x <= q && p <= y || m.from < c.to && c.from < m.to
                || c.from == c.to && m.from < c.from && c.from < m.to || m.from == m.to && c.from < m.from && m.from < c.to
        }) {
            return None;
        }
        let new = if c.a == c.b { "" } else { &from[if c.a == 0 { 0 } else { f[c.a - 1].end }..f[c.b - 1].end + (l.loose && c.from == c.to && from[f[c.b - 1].end..].starts_with(';')) as usize] };
        let (start, end) = if c.from == c.to {
            // Insert after the token before it, and after style marks on that line.
            let mut at = match beside {
                Some(m) => t[m.b - 1].end,
                None if c.from == 0 => 0,
                None => t[place(c.from - 1)?].end,
            };
            if at > 0 {
                at += onto[at..].bytes().take_while(|b| matches!(b, b';' | b',')).count();
            }
            (at, at)
        } else {
            let (x, y) = (place(c.from)?, place(c.to - 1)?);
            (if new.is_empty() && x > 0 { t[x - 1].end } else { t[x].start }, t[y].end)
        };
        if start < done {
            return None;
        }
        out += &onto[done..start];
        // The style mark we stepped over may lead the new text too.
        let new = if c.from == c.to && f.get(c.a).is_some_and(|x| x.key == ",") { new } else if c.from == c.to { new.trim_start_matches([';', ',']) } else if c.a < c.b { &from[f[c.a].start..f[c.b - 1].end] } else { "" };
        out += new;
        done = end;
        applied.push(c);
        // A line comment must still end its line.
        let ends_open = c.b > c.a && f[c.b - 1].key.starts_with("//");
        if ends_open && !onto[done..].trim_start_matches([' ', '\t']).starts_with('\n') {
            out.push('\n');
        }
    }
    out += &onto[done..];
    // Trust nothing: the result must hold exactly both sides' changes.
    let got = tokens(&out, l);
    let mut count: std::collections::HashMap<&str, isize> = Default::default();
    got.iter().for_each(|x| *count.entry(&x.key).or_default() += 1);
    t.iter().for_each(|x| *count.entry(&x.key).or_default() -= 1);
    applied.iter().for_each(|c| {
        o[c.from..c.to].iter().for_each(|x| *count.entry(&x.key).or_default() += 1);
        f[c.a..c.b].iter().for_each(|x| *count.entry(&x.key).or_default() -= 1);
    });
    let ok = count.values().all(|n| *n == 0);
    ok.then_some(out)
}

pub fn merge(p: &Path, base: &str, head: &str, new: &str) -> Option<String> {
    let l = lang(p)?;
    let o = tokens(base, l);
    // Keep the layout of whoever only restyled; otherwise the current one.
    if changes(&o, &tokens(new, l), new).is_empty() {
        return apply(base, new, head, l);
    }
    apply(base, head, new, l)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn m(b: &str, h: &str, n: &str) -> Option<String> {
        merge(Path::new("a.js"), b, h, n)
    }
    const B: &str = "function f(a, b) {\n  var x = \"one\";\n  var y = 2;\n  return go(a, b);\n}\n";
    const PRETTY: &str = "function f(a, b) {\n    var x = 'one'\n    var y = 2\n    return go(\n        a,\n        b,\n    )\n}\n";

    #[test]
    fn restyle_lands_on_edit() {
        let h = B.replace("y = 2;", "y = 3;");
        assert_eq!(m(B, &h, PRETTY).unwrap(), PRETTY.replace("y = 2", "y = 3"));
    }
    #[test]
    fn edit_lands_on_restyle() {
        let n = B.replace("y = 2;", "y = 3; // why");
        assert_eq!(m(B, PRETTY, &n).unwrap(), PRETTY.replace("y = 2", "y = 3; // why"));
    }
    #[test]
    fn neighbouring_lines() {
        let out = m(B, &B.replace("\"one\"", "\"two\""), &B.replace("y = 2", "y = 9")).unwrap();
        assert_eq!(out, B.replace("\"one\"", "\"two\"").replace("y = 2", "y = 9"));
    }
    #[test]
    fn same_line_still_clashes() {
        assert_eq!(m(B, &B.replace("y = 2", "y = 4"), &B.replace("y = 2", "y = 3")), None);
    }
    #[test]
    fn two_parts_of_one_line() {
        assert_eq!(m(B, &B.replace("var y = 2", "var z = 2"), &B.replace("y = 2", "y = 3")).unwrap(), B.replace("var y = 2", "var z = 3"));
        assert_eq!(m(B, &B.replace("go(a, b)", "go(c, b)"), &B.replace("go(a, b)", "go(a, d)")).unwrap(), B.replace("go(a, b)", "go(c, d)"));
        // Touching each other: not ours to decide.
        assert_eq!(m(B, &B.replace("= 2", "= 2 + n"), &B.replace("= 2", "= 7")), None);
    }
    #[test]
    fn two_notes_on_one_line() {
        let out = m(B, &B.replace("= 2;", "= 2; // why"), &B.replace("= 2;", "= 2; // how")).unwrap();
        assert_eq!(out, B.replace("= 2;", "= 2; // why // how"));
    }
    #[test]
    fn a_comment_never_swallows_code() {
        let b = "if (a) {\n  b();\n}\nc();\n";
        let out = m(b, "if (a) { b() }\nc()\n", "if (a) {\n  b(); // note\n}\nc();\n").unwrap();
        assert!(out.contains("// note\n") && out.contains('}'), "{out}");
    }
    #[test]
    fn deleting_and_adding_lines() {
        let n = B.replace("  var x = \"one\";\n", "").replace("  return", "  log(y);\n  return");
        let out = m(B, PRETTY, &n).unwrap();
        assert!(!out.contains("one") && out.contains("log(y)") && out.contains("    return go(\n"), "{out}");
    }
    #[test]
    fn two_lines_added_at_one_spot() {
        let (h, n) = ("f() {\n  trace('a');\n  let x = 1;\n}\n", "f() {\n  trace('b');\n  let x = 1;\n}\n");
        assert_eq!(m("f() {\n  var x = 1;\n}\n", h, n).unwrap(), "f() {\n  trace('a');\n  trace('b');\n  let x = 1;\n}\n");
    }
    #[test]
    fn wrapped_return_is_style() {
        let b = "f() {\n  return a + b;\n}\n";
        let wrapped = "f() {\n  return (\n    a +\n    b\n  );\n}\n";
        assert_eq!(m(b, "f() {\n  return a + c;\n}\n", wrapped).unwrap(), wrapped.replace("    b", "    c"));
        assert_eq!(balanced(Path::new("a.js"), wrapped), Some(true));
        assert_eq!(balanced(Path::new("a.js"), "f( '(' "), Some(false));
    }
    #[test]
    fn a_deletion_beside_an_addition_is_not_decided_quietly() {
        let b = "f() {\n  // one\n  // two\n  x();\n}\n";
        let head = b.replace("  // two\n", "  // two\n  // three\n");
        let new = b.replace("  // two\n", "");
        assert_eq!(m(b, &head, &new), None);
        assert_eq!(m(b, &new, &head), None);
        assert_eq!(m(b, &head, &b.replace("two", "2")), None);
    }
    #[test]
    fn both_add_to_one_list() {
        let b = "import { a, b } from 'x';\nconst l = [1];\ngo(1);\n";
        let two = |x: &str, y: &str, z: &str| m(b, &b.replace(x, y), &b.replace(x, z));
        assert_eq!(two("a, b", "a, b, c", "a, b, d").unwrap(), b.replace("a, b", "a, b, c, d"));
        assert_eq!(two("[1]", "[1, 2]", "[1, 3]").unwrap(), b.replace("[1]", "[1, 2, 3]"));
        assert_eq!(two("go(1)", "go(1, 2)", "go(1, 3)"), None);
    }
    #[test]
    fn python_is_left_alone() {
        assert_eq!(merge(Path::new("a.py"), "a\n", "  a\n", "b\n"), None);
    }
    #[test]
    fn rust_semicolons_are_code() {
        assert_eq!(merge(Path::new("a.rs"), "{\n x\n}\n", "{\n y\n}\n", "{\n x;\n}\n"), None);
    }
}
