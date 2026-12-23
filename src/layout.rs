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

/// End of one token. A bracket check needs no keys, line numbers or layout.
fn token_end(s: &str, mut i: usize) -> usize {
    let b = s.as_bytes();
    match b[i] {
        b'/' if b.get(i + 1) == Some(&b'/') => {
            // `// a // b` is two notes, added one after the other.
            let end = s[i..].find('\n').unwrap_or(s.len() - i);
            i += s[i + 2..i + end].find(" //").map_or(end, |n| n + 2);
        }
        b'/' if b.get(i + 1) == Some(&b'*') => i += s[i + 2..].find("*/").map_or(s.len() - i, |n| n + 4),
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
    i
}

fn tokens(s: &str, l: Lang) -> Vec<Tok> {
    let b = s.as_bytes();
    let (mut out, mut i, mut line): (Vec<Tok>, usize, usize) = (vec![], 0, 0);
    let mut open: Vec<u8> = vec![];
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
            _ => i = token_end(s, i),
        }
        let text = &s[from..i];
        line += text.matches('\n').count();
        let rest = s[i..].trim_start();
        match b[from] {
            c @ (b'(' | b'[' | b'{') => open.push(c),
            b')' | b']' | b'}' => drop(open.pop()),
            _ => {}
        }
        // `;` ends a line, or begins one in styles without them. In `for (a; b; c)` it is code.
        let begins = || s[..from].trim_end_matches([' ', '\t']).ends_with('\n');
        if l.loose && (text == ";" && open.last() != Some(&b'(') && (rest.is_empty() || begins() || s[i..].trim_start_matches([' ', '\t']).starts_with(['\n', '/']))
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
    let mut i = 0;
    while i < s.len() {
        match s.as_bytes()[i] {
            b'(' => open.push(b')'),
            b'[' => open.push(b']'),
            b'{' => open.push(b'}'),
            k @ (b')' | b']' | b'}') => if open.pop() != Some(k) { return Some(false) },
            b'/' | b'"' | b'\'' | b'`' => { i = token_end(s, i); continue }
            _ => {}
        }
        i += 1;
    }
    Some(open.is_empty())
}

/// Can replacing `old` with `new` at a line boundary change `balanced(p, text)`?
/// False whenever every line in `s` contains no bracket/quote/escape/star and any `/`
/// only appears in a pure `//` comment line.
pub fn neutral_lines(s: &str) -> bool {
    if s.is_empty() { return true }
    if !s.ends_with('\n') { return false }
    for l in s.split_inclusive('\n') {
        let mut has_slash = false;
        for &b in l.as_bytes() {
            match b {
                b'(' | b')' | b'[' | b']' | b'{' | b'}' | b'"' | b'\'' | b'`' | b'\\' | b'*' => return false,
                b'/' => has_slash = true,
                _ => {}
            }
        }
        if has_slash && !l.trim_start_matches([' ', '\t']).starts_with("//") {
            return false;
        }
    }
    true
}

/// True if replacing `old_mid` with `new_mid` at `splice_at` in `merged` cannot change
/// `balanced(p, _)`. Rejects a trailing backslash before the preceding newline, where an
/// unclosed quote on that line can jump across `\n` into the spliced text in `token_end`.
pub fn neutral_splice(merged: &str, splice_at: usize, old_mid: &str, new_mid: &str) -> bool {
    if old_mid.is_empty() && new_mid.is_empty() { return true }
    if splice_at >= 2 && merged.as_bytes()[splice_at - 2] == b'\\' { return false }
    neutral_lines(old_mid) && neutral_lines(new_mid)
}

#[test]
fn neutral_lines_never_change_balance() {
    let p = Path::new("a.rs");
    let contexts = [
        ("fn f() {\n", "}\n"),
        ("fn f() {\n/* comment\n", "end */\n}\n"),
        ("const s = `hello\n", "world`;\n"),
        ("fn broken( {\n", "}\n"),
    ];
    let lines = ["", "let x = 1;\n", "    // E12_0-000001\n", "    // a // b\n", "\n"];
    for &(pre, post) in &contexts {
        for &old in &lines {
            for &new in &lines {
                assert!(neutral_splice(&format!("{pre}{new}{post}"), pre.len(), old, new));
                assert_eq!(balanced(p, &format!("{pre}{old}{post}")), balanced(p, &format!("{pre}{new}{post}")));
            }
        }
    }
    for bad in ["let x = a / b;\n", "let x = foo();\n", "/* x */\n", "// */ \n", "// ` \n", "// \\\n", "no_newline"] {
        assert!(!neutral_lines(bad), "should not be neutral: {bad:?}");
    }
    // Regression: a trailing backslash before `\n` lets an unclosed quote jump into the splice.
    let pre = "'/\\(/g\\\n";
    let post = "/*/{'\n";
    let ins = "a = 1;\nb = 2;\n";
    let after = format!("{pre}{ins}{post}");
    assert!(!neutral_splice(&after, pre.len(), "", ins));
    assert_ne!(balanced(Path::new("a.c"), &format!("{pre}{post}")), balanced(Path::new("a.c"), &after));
}

#[test]
fn neutral_splice_across_languages_and_random_contexts() {
    let mut st = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = || { st ^= st << 13; st ^= st >> 7; st ^= st << 17; st };
    let exts = ["a.rs", "a.js", "a.ts", "a.py", "a.go", "a.c", "a.json"];
    let pieces = [
        "(", ")", "[", "]", "{", "}", "\"", "'", "`", "\\", "//", "/*", "*/",
        "/abc/", "/\\(/g", "/[/]/", "${x}", "'a", "/*/", "let x = 1;", " // ", " ",
        "é", "ü", "©", "¡", "日本", "本", "€", "→", "←", "👍", "👎", "🚀", "😀",
    ];
    let neutral_pool = [
        "", "let z = 1;\n", "    // note\n", "    // a // b\n", "\n", "a = 1;\nb = 2;\n",
        "    // é © 日本 → 👍\n", "let café = 1;\n", "    // ü ¡ 本 € ← 👎 🚀 😀\n",
    ];
    let mut fast_hits = 0usize;
    for _ in 0..50_000 {
        let p = Path::new(exts[(next() as usize) % exts.len()]);
        let make_side = |next: &mut dyn FnMut() -> u64| -> String {
            let n_lines = 1 + (next() % 5) as usize;
            let mut s = String::new();
            for _ in 0..n_lines {
                for _ in 0..(next() % 5) { s.push_str(pieces[(next() as usize) % pieces.len()]); }
                s.push('\n');
            }
            s
        };
        let pre = make_side(&mut next);
        let post = make_side(&mut next);
        let old = neutral_pool[(next() as usize) % neutral_pool.len()];
        let new = neutral_pool[(next() as usize) % neutral_pool.len()];
        let before = format!("{pre}{old}{post}");
        let after = format!("{pre}{new}{post}");
        if neutral_splice(&after, pre.len(), old, new) {
            fast_hits += 1;
            assert_eq!(balanced(p, &before), balanced(p, &after), "file={p:?} pre={pre:?} old={old:?} new={new:?} post={post:?}");
        }
    }
    assert!(fast_hits > 40_000, "too few fast hits: {fast_hits}");
}

/// Original tokens [from, to) became side tokens [a, b).
struct Change { from: usize, to: usize, a: usize, b: usize }

/// One token per line, for line tools.
fn keys(t: &[Tok]) -> String {
    t.iter().map(|t| t.key.replace('\n', "\u{1}") + "\n").collect()
}

fn changes(orig: &[Tok], side: &[Tok], src: &str) -> Vec<Change> {
    let (o, s) = (keys(orig), keys(side));
    let mut d = diffy::DiffOptions::new();
    d.set_context_len(0);
    d.create_patch(&o, &s).hunks().iter().map(|h| {
        // With an empty range the header names the line before it.
        let at = |r: diffy::HunkRange| if r.is_empty() { r.start() } else { r.start() - 1 };
        let (x, y) = (h.old_range(), h.new_range());
        let c = Change { from: at(x), to: at(x) + x.len(), a: at(y), b: at(y) + y.len() };
        slide(c, side, src)
    }).collect()
}

/// `x; [x2; ]x3;` and `x[; x2]; x3;` say the same. Prefer the reading that adds whole lines.
fn slide(c: Change, side: &[Tok], src: &str) -> Change {
    if c.from != c.to || c.a == c.b { return c }
    let line = |a: usize, b: usize| (a == 0 || src[side[a - 1].end..side[a].start].contains('\n'))
        && src[side[b - 1].end..].trim_start_matches([' ', '\t', ';', ',']).starts_with('\n');
    let n = c.b - c.a;
    // diffy names the last of several equal places, so only look before it.
    let up = (0..=c.a.min(c.from)).take_while(|&k| k == 0 || side[c.a - k].key == side[c.a - k + n].key).find(|&k| line(c.a - k, c.b - k));
    let k = up.unwrap_or(0);
    Change { from: c.from - k, to: c.to - k, a: c.a - k, b: c.b - k }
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
    let (mut out, mut done) = (String::new(), 0);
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
            let k = match beside {
                Some(m) => m.b,
                None if c.from == 0 => 0,
                None => place(c.from - 1)? + 1,
            };
            let mut at = if k == 0 { 0 } else { t[k - 1].end };
            if at > 0 {
                // Up to the next token: a comma that is code comes after what we add.
                let marks = &onto[at..t.get(k).map_or(onto.len(), |x| x.start)];
                at += marks.bytes().take_while(|b| matches!(b, b';' | b',')).count();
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
        // A line comment must still end its line.
        let ends_open = c.b > c.a && f[c.b - 1].key.starts_with("//");
        if ends_open && !onto[done..].trim_start_matches([' ', '\t']).starts_with('\n') {
            out.push('\n');
        }
    }
    out += &onto[done..];
    // Trust nothing: a merge of the bare tokens, which knows nothing of all this, must say the
    // same, in the same order. As with lines, what both added at one spot stays, ours first.
    let (Ok(want) | Err(want)) = crate::daemon::line_merge(&keys(&o), &keys(&t), &keys(&f));
    let (want, left) = crate::daemon::union(&want);
    (left == 0 && keys(&tokens(&out, l)) == want).then_some(out)
}

/// A row of a Markdown table without its padding.
fn row(l: &str) -> Option<String> {
    let l = l.trim().strip_prefix('|')?;
    let cell = |c: &str| if c.contains('-') && c.chars().all(|c| "-: ".contains(c)) { c.replace([' ', '-'], "") + "-" } else { c.trim().into() };
    Some(l.split('|').map(cell).collect::<Vec<_>>().join("|"))
}

/// Formatters re-align a whole table when one cell grows. Merge what the cells say, then
/// give each row the padding of whoever changed it.
fn tables(base: &str, head: &str, new: &str) -> Option<String> {
    let mut look: std::collections::HashMap<String, &str> = Default::default();
    for (i, text) in [base, head, new].into_iter().enumerate() {
        for l in text.split_inclusive('\n') {
            let Some(k) = row(l) else { continue };
            if i == 0 || !base.contains(l) { look.insert(k, l); } else { look.entry(k).or_insert(l); }
        }
    }
    let bare = |t: &str| t.split_inclusive('\n').map(|l| row(l).map_or(l.to_string(), |k| format!("|{k}\n"))).collect::<String>();
    let merged = match crate::daemon::line_merge(&bare(base), &bare(head), &bare(new)) {
        Ok(m) => m,
        Err(m) => Some(crate::daemon::union(&m)).filter(|x| x.1 == 0)?.0,
    };
    let merged = crate::daemon::unhide(&merged);
    merged.split_inclusive('\n').map(|l| row(l).map_or(Some(l), |k| look.get(&k).copied())).collect()
}

pub fn merge(p: &Path, base: &str, head: &str, new: &str) -> Option<String> {
    let md = p.extension().is_some_and(|e| e == "md");
    if md || lang(p).is_some() {
        if base == head { return Some(new.to_owned()) }
        if base == new { return Some(head.to_owned()) }
    }
    if md { return tables(base, head, new) }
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
    const JS: Lang = Lang { loose: true };
    fn m(b: &str, h: &str, n: &str) -> Option<String> {
        merge(Path::new("a.js"), b, h, n)
    }
    const B: &str = "function f(a, b) {\n  var x = \"one\";\n  var y = 2;\n  return go(a, b);\n}\n";
    const PRETTY: &str = "function f(a, b) {\n    var x = 'one'\n    var y = 2\n    return go(\n        a,\n        b,\n    )\n}\n";

    #[test]
    fn unchanged_side() {
        let (base, new) = ("a0();\n", "added();\na0();\n");
        assert_eq!(m(base, base, new).as_deref(), Some(new));
        assert_eq!(m(base, new, base).as_deref(), Some(new));
        let (base, new) = ("| x |\n|  x  |\n", "| x |\n|  x  |\nend\n");
        assert_eq!(merge(Path::new("a.md"), base, base, new).as_deref(), Some(new));
        assert_eq!(merge(Path::new("a.py"), base, base, new), None);
    }

    #[test]
    fn lines_that_begin_alike() {
        let b = "function f() {\n  log('one');\n  go();\n}\n";
        let head = "function f() {\n    log('two')\n    log('one')\n    go()\n}\n";
        let new = "function f() {\n  log('three');\n  log('one');\n  go();\n}\n";
        let out = m(b, head, new).unwrap();
        for x in ["log('one')", "log('two')", "log('three')"] { assert_eq!(out.matches(x).count(), 1, "{out}") }
    }
    #[test]
    fn semicolons() {
        let b = "go();\n[a, b].forEach(run);\nfor (let i = 0; i < 9; i++) {\n  hop(i);\n}\n";
        let bare = "go()\n;[a, b].forEach(run)\nfor (\n  let i = 0;\n  i < 9;\n  i++\n) {\n  hop(i)\n}\n";
        assert_eq!(m(b, &b.replace("i < 9", "i < 8"), bare).unwrap(), bare.replace("i < 9", "i < 8"));
        // Moving a `;` inside `for (...)` is a change of code.
        assert!(!changes(&tokens("for (a; b; ) {}\n", JS), &tokens("for (a; ; b) {}\n", JS), "for (a; ; b) {}\n").is_empty());
    }
    #[test]
    fn a_realigned_table_takes_new_rows() {
        let t = |rows: &str| format!("# API\n\n{rows}\nEnd\n");
        let base = t("| a | b |\n| --- | --- |\n| x | one |\n");
        let head = t("| a | b |\n| --- | --- |\n| x | one |\n| y | two |\n");
        let new = t("| a      | b   |\n| ------ | --- |\n| x      | one |\n| longer | new |\n");
        let want = t("| a      | b   |\n| ------ | --- |\n| x      | one |\n| y | two |\n| longer | new |\n");
        let md = |b: &str, h: &str, n: &str| merge(Path::new("a.md"), b, h, n);
        assert_eq!(md(&base, &head, &new).unwrap(), want);
        assert!(md(&base, &new, &head).unwrap().contains("| longer | new |\n| y | two |\n"));
        // Two different answers in one cell stay a conflict.
        assert_eq!(md(&base, &base.replace("one", "1"), &new.replace("one", "I")), None);
    }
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
        let (b, h, n) = ("f() {\n  let x = 1;\n}\n", "f() {\n  trace('a');\n  let x = 1;\n}\n", "f() {\n  trace('b');\n  let x = 1;\n}\n");
        assert_eq!(m(b, h, n).unwrap(), "f() {\n  trace('a');\n  trace('b');\n  let x = 1;\n}\n");
        // Both changed the next line as well, if in the same way: too much for one spot.
        assert_eq!(m(&b.replace("let", "var"), h, n), None);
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
        assert_eq!(two("[1]", "[f(1), 2]", "[f(1), 3]"), None);
        let b = b.replace("[1]", "[f(1)]");
        assert_eq!(m(&b, &b.replace("f(1)", "f(1), 2"), &b.replace("f(1)", "f(1), 3")).unwrap(), b.replace("f(1)", "f(1), 2, 3"));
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
    /// rustfmt over a file with a lifetime and a division, and a peer who changes what comes after them.
    #[test]
    fn rustfmt_and_an_edit() {
        let rs = |b: &str, h: &str, n: &str| merge(Path::new("a.rs"), b, h, n);
        let b = "fn f<'a>(x: &'a str, n: usize) -> usize { let k = n / 2;\nk + x.len() }\nfn g() { h(1); }\n";
        let pretty = "fn f<'a>(x: &'a str, n: usize) -> usize {\n    let k = n / 2;\n    k + x.len()\n}\nfn g() {\n    h(1);\n}\n";
        let edit = |t: &str| t.replace("k + x", "k * 3 + x").replace("h(1)", "h(2)");
        assert_eq!(rs(b, &edit(b), pretty).unwrap(), edit(pretty));
        assert_eq!(rs(b, pretty, &edit(b)).unwrap(), edit(pretty));
    }
    /// One makes an early part of a line longer, the other changes later parts of it.
    #[test]
    fn a_line_that_grew_before_the_edit() {
        let b = "call(a, b, c);\nlast(1);\n";
        let head = b.replace("(a,", "(a + x.y,");
        let new = b.replace("b, c", "b, d").replace("last(1)", "last(2)");
        let want = "call(a + x.y, b, d);\nlast(2);\n";
        assert_eq!(m(b, &head, &new).unwrap(), want);
        assert_eq!(m(b, &new, &head).unwrap(), want);
        // And shorter: what is left of it has moved the other way.
        let head = b.replace("call(a, b", "call(b");
        assert_eq!(m(b, &head, &b.replace("last(1)", "last(2)")).unwrap(), "call(b, c);\nlast(2);\n");
    }
    /// Each side replaces any part of `a , b ; c` with up to two words of its own, over any line breaks.
    /// No word is there twice, so without any diff we know: of what the other side left alone, the
    /// result has all, in the order this side has it.
    #[test]
    fn both_sides_keep_their_order() {
        let (mut merged, mut refused) = (0, 0);
        for (file, base) in [("a.rs", ["a", ",", "b", ";", "c"]), ("a.js", ["a", ",", "b", "+", "c"])] {
            let edits = |own: [&'static str; 2]| -> Vec<Vec<&'static str>> {
                (0..=5).flat_map(|i| (i..=5).flat_map(move |j| (0..=2).map(move |n| [&base[..i], &own[..n], &base[j..]].concat()))).collect()
            };
            let (heads, news) = (edits(["X", "Y"]), edits(["P", "Q"]));
            for breaks in 0..32 {
                // As people write it: `a, b`.
                let text = |t: &[&str]| t.iter().enumerate().map(|(k, w)| {
                    let at = base.iter().position(|b| b == w);
                    let end = if at.is_some_and(|i| breaks >> i & 1 == 1) { "\n" } else if matches!(t.get(k + 1), Some(&"," | &";")) { "" } else { " " };
                    format!("{w}{end}")
                }).collect::<String>();
                for (h, n) in heads.iter().flat_map(|h| news.iter().map(move |n| (h, n))) {
                    let (hs, ns) = (text(h), text(n));
                    let Some(out) = merge(Path::new(file), &text(&base), &hs, &ns) else { refused += 1; continue };
                    merged += 1;
                    let got = out.replace(',', " , ").replace(';', " ; ");
                    let got: Vec<&str> = got.split_whitespace().collect();
                    for (side, other) in [(h, n), (n, h)] {
                        let kept = |w: &&&str| side.contains(w) && (other.contains(w) || !base.contains(w));
                        assert!(got.iter().filter(kept).eq(side.iter().filter(kept)), "{:?} + {hs:?} + {ns:?} = {out:?}", text(&base));
                    }
                    assert!(got.iter().all(|w| h.contains(w) && (n.contains(w) || !base.contains(w)) || n.contains(w) && !base.contains(w)), "{out:?}");
                }
            }
        }
        println!("merged {merged}, refused {refused}");
    }
    #[test]
    fn slash_star_slash_comment() {
        assert_eq!(balanced(Path::new("a.js"), "/*/\n(\n*/\nconst x = 1;\n"), Some(true));
        let b = "/*/\n(\n*/\nlet a = 1;\nlet b = 2;\n";
        let out = m(b, &b.replace("a = 1", "a = 9"), &b.replace("b = 2", "b = 8")).unwrap();
        assert!(out.contains("a = 9") && out.contains("b = 8"), "{out}");
    }

    /// Look at one real case: CASE=<dir with base.js, head.js, new.js> cargo test case -- --nocapture
    #[test]
    fn case() {
        let Ok(d) = std::env::var("CASE") else { return };
        let [b, h, n] = ["base", "head", "new"].map(|x| std::fs::read_to_string(format!("{d}/{x}.js")).unwrap());
        let l = Lang { loose: true };
        for (name, side) in [("head", &h), ("new", &n)] {
            let (o, t) = (tokens(&b, l), tokens(side, l));
            for c in changes(&o, &t, side) {
                let show = |t: &[Tok]| t.iter().map(|x| x.key.as_str()).collect::<Vec<_>>().join(" ");
                println!("{name}: line {} [{}] -> [{}]", o[c.from.min(o.len() - 1)].line + 1, show(&o[c.from..c.to]), show(&t[c.a..c.b]));
            }
        }
        println!("merged: {}, balanced {:?}", m(&b, &h, &n).is_some(), [&b, &h, &n].map(|x| balanced(Path::new("a.js"), x)));
    }
}
