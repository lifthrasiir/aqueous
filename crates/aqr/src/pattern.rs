//! Patterns of paths in an archive (`-x`, and the `PATH`s of `-d`, `-t`, `-K` and `--delete`):
//! names between `/`, each as it is or a wildcard of `*` (any characters), `?` (one) and
//! `[...]` (one of those: ranges `a-z`, `!` or `^` first for any but those; `]` first is
//! itself), and `**` as a whole name for any number of names, none too. A character of those
//! is itself in brackets (`[*]`), and a `[` without its `]` is itself; there is no escape by
//! `\`, which is `/` on Windows. Names are matched composed ([`key`]: as typed, macOS's
//! terminal composes them, where HFS+ kept them decomposed), case as it is, a character a code
//! point of that; `*` and `?` match a `.` at the start too.
//!
//! A path is matched name by name from the root ([`Pattern::step`]), so that a tree is matched
//! as it is walked, each entry from the state of its parent.

use std::ffi::{OsStr, OsString};

use aqr_archive::{name_bytes, name_from};

use crate::meta::os_bytes;
use crate::names;

/// A pattern of a path in an archive ([module](self)).
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct Pattern {
    parts: Vec<Part>,
    /// As given, for people.
    shown: String,
}

#[derive(Clone, PartialEq, Debug)]
enum Part {
    /// A name as it is (encoded as the tree's), and what it is matched by ([`key`]).
    Name(Vec<u8>, Vec<u8>),
    Glob(Vec<Tok>),
    /// `**`.
    Any,
}

#[derive(Clone, PartialEq, Debug)]
enum Tok {
    Char(u32),
    /// `?`.
    One,
    /// `*`.
    Star,
    /// `[...]`: whether negated, and the ranges.
    Class(bool, Vec<(u32, u32)>),
}

/// Where matching is, of a pattern: the parts matched so far, each way (sorted). None: no
/// path under it matches.
pub(crate) type State = Vec<u32>;

impl Pattern {
    /// The pattern of `names` (each a name, as given), shown as `shown`.
    pub(crate) fn new(names: &[&[u8]], shown: String) -> Pattern {
        let parts = names
            .iter()
            .map(|n| match *n {
                b"**" => Part::Any,
                n => {
                    let n = name_from(n);
                    let k = key(&n).unwrap_or_else(|| n.clone());
                    match glob(name_bytes(&k).0) {
                        Some(g) => Part::Glob(g),
                        None => Part::Name(n, k),
                    }
                }
            })
            .collect();
        Pattern { parts, shown }
    }

    /// Whether it has no wildcard: a path as it is.
    pub(crate) fn is_path(&self) -> bool {
        self.parts.iter().all(|p| matches!(p, Part::Name(..)))
    }

    /// Its names before the first wildcard (encoded as the tree's): what is matched is at or
    /// under that path.
    pub(crate) fn prefix(&self) -> Vec<Vec<u8>> {
        self.parts.iter().map_while(|p| if let Part::Name(n, _) = p { Some(n.clone()) } else { None }).collect()
    }

    /// Of a path as it is, what its names are matched by ([`key`]): two paths of the same keys
    /// match the same entries.
    pub(crate) fn keys(&self) -> Option<Vec<Vec<u8>>> {
        let keys = self.parts.iter().map_while(|p| if let Part::Name(_, k) = p { Some(k.clone()) } else { None });
        self.is_path().then(|| keys.collect())
    }

    /// Of a path as it is ([`Pattern::is_path`]), its names (encoded as the tree's).
    pub(crate) fn names(&self) -> Option<Vec<Vec<u8>>> {
        self.is_path().then(|| self.prefix())
    }

    pub(crate) fn shown(&self) -> &str {
        &self.shown
    }

    /// The state at the root (no name matched yet).
    pub(crate) fn start(&self) -> State {
        self.closed(vec![0])
    }

    /// The state after `name` (encoded as the tree's), from `s`.
    pub(crate) fn step(&self, s: &State, name: &[u8]) -> State {
        let mut out = Vec::new();
        let k = key(name);
        let k = k.as_deref().unwrap_or(name);
        for &j in s {
            match self.parts.get(j as usize) {
                Some(Part::Any) => out.push(j),
                Some(Part::Name(_, n)) if n[..] == *k => out.push(j + 1),
                Some(Part::Glob(g)) if glob_matches(g, &chars(name_bytes(k).0)) => out.push(j + 1),
                _ => {}
            }
        }
        out.sort_unstable();
        out.dedup();
        self.closed(out)
    }

    /// Whether the path of state `s` matches.
    pub(crate) fn matched(&self, s: &State) -> bool {
        s.last() == Some(&(self.parts.len() as u32))
    }

    /// Whether a path under that of state `s` may match.
    pub(crate) fn deeper(&self, s: &State) -> bool {
        s.first().is_some_and(|&j| (j as usize) < self.parts.len())
    }

    /// Whether `names` (encoded as the tree's) match.
    pub(crate) fn matches<N: AsRef<[u8]>>(&self, names: &[N]) -> bool {
        let s = names.iter().fold(self.start(), |s, n| if s.is_empty() { s } else { self.step(&s, n.as_ref()) });
        self.matched(&s)
    }

    /// `s` with the `**` passed over (matching no name).
    fn closed(&self, mut s: State) -> State {
        let mut k = 0;
        while k < s.len() {
            let j = s[k];
            if self.parts.get(j as usize) == Some(&Part::Any) && !s.contains(&(j + 1)) {
                s.push(j + 1);
            }
            k += 1;
        }
        s.sort_unstable();
        s
    }
}

/// What name `name` (encoded as the tree's) is matched by, where other names may be too: of
/// Unicode, it composed ([`names::compose`], as `--normalize auto` composes names: names
/// canonically equivalent match, but of CJK compatibility ideographs and the like, which keep
/// their own). `None` where it is matched by itself alone (ASCII, or bytes of no declared
/// encoding), as [`aqr_archive::NameKey`] has it.
pub(crate) fn key(name: &[u8]) -> Option<Vec<u8>> {
    (!name.is_ascii() && !name_bytes(name).1).then(|| names::composed(name))
}

/// The code points of `b` (WTF-8 as it may be), a byte not of it as one of its own (above
/// those of characters).
fn chars(b: &[u8]) -> Vec<u32> {
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let (n, lead) = match b[i] {
            c @ 0..0x80 => (1, c as u32),
            c @ 0xc2..0xe0 => (2, (c & 0x1f) as u32),
            c @ 0xe0..0xf0 => (3, (c & 0x0f) as u32),
            c @ 0xf0..0xf5 => (4, (c & 0x07) as u32),
            _ => (0, 0),
        };
        match b.get(i + 1..i + n).filter(|c| n > 0 && c.iter().all(|&c| c & 0xc0 == 0x80)) {
            Some(cont) => {
                out.push(cont.iter().fold(lead, |c, &b| c << 6 | (b & 0x3f) as u32));
                i += n;
            }
            None => {
                out.push(0x11_0000 + b[i] as u32);
                i += 1;
            }
        }
    }
    out
}

/// The wildcard of name `n`, where it is one.
fn glob(n: &[u8]) -> Option<Vec<Tok>> {
    let c = chars(n);
    let (mut out, mut wild, mut i) = (Vec::new(), false, 0);
    while i < c.len() {
        let t = match char::from_u32(c[i]) {
            Some('*') => Tok::Star,
            Some('?') => Tok::One,
            Some('[') => match class(&c[i + 1..]) {
                Some((t, n)) => {
                    i += n;
                    t
                }
                None => Tok::Char(c[i]),
            },
            _ => Tok::Char(c[i]),
        };
        i += 1;
        wild |= !matches!(t, Tok::Char(_));
        if !(t == Tok::Star && out.last() == Some(&Tok::Star)) {
            out.push(t);
        }
    }
    wild.then_some(out)
}

/// The class of `c`, what follows a `[`, and how many code points it takes (its `]` too);
/// none where it is not closed.
fn class(c: &[u32]) -> Option<(Tok, usize)> {
    let neg = c.first().is_some_and(|&x| x == '!' as u32 || x == '^' as u32);
    let mut i = neg as usize;
    let first = i;
    let mut ranges = Vec::new();
    loop {
        let &x = c.get(i)?;
        if x == ']' as u32 && i > first {
            return Some((Tok::Class(neg, ranges), i + 1));
        }
        match (c.get(i + 1), c.get(i + 2)) {
            (Some(&d), Some(&y)) if d == '-' as u32 && y != ']' as u32 => {
                ranges.push((x, y));
                i += 3;
            }
            _ => {
                ranges.push((x, x));
                i += 1;
            }
        }
    }
}

/// Whether name `c` (as [`chars`]) matches `g`: of the stars, the last one taken as far as it
/// must be.
fn glob_matches(g: &[Tok], c: &[u32]) -> bool {
    let one = |t: &Tok, x: u32| match t {
        Tok::Char(y) => x == *y,
        Tok::One => true,
        Tok::Class(neg, r) => r.iter().any(|&(a, b)| (a..=b).contains(&x)) != *neg,
        Tok::Star => unreachable!(),
    };
    let (mut gi, mut ci) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while ci < c.len() {
        match g.get(gi) {
            Some(Tok::Star) => {
                star = Some((gi, ci));
                gi += 1;
            }
            Some(t) if one(t, c[ci]) => (gi, ci) = (gi + 1, ci + 1),
            _ => match star {
                Some((sg, sc)) => {
                    star = Some((sg, sc + 1));
                    (gi, ci) = (sg + 1, sc + 1);
                }
                None => return false,
            },
        }
    }
    g[gi..].iter().all(|t| *t == Tok::Star)
}

/// The names of `p` (`/` between them; `.`, and `/` at its start or end, left out).
pub(crate) fn split(p: &[u8]) -> Vec<&[u8]> {
    p.split(|&c| c == b'/').filter(|n| !n.is_empty() && *n != b".").collect()
}

/// What `-x` (`--exclude`) leaves out, with what is under it: compressing, of the inputs;
/// extracting, testing or listing, of the archive. Each pattern ([module](self)) of a name (no
/// `/` but at its end) matches the entries of that name wherever they are, one with `/`
/// between names a path from the root of the archive (one at its start left out).
#[derive(Default, Clone, PartialEq, Debug)]
pub(crate) struct Exclude {
    patterns: Vec<Pattern>,
    /// Whether one is of a path, not of a name alone.
    by_path: bool,
}

/// The states of the patterns of an [`Exclude`], in turn.
pub(crate) type States = Vec<State>;

impl Exclude {
    pub(crate) fn add(&mut self, p: &OsStr) -> Result<(), String> {
        let b = os_bytes(p);
        let b = b.strip_suffix(b"/").unwrap_or(&b);
        let names = split(b);
        let shown = p.to_string_lossy().into_owned();
        match names.len() {
            0 => return Err(format!("-x {}: no name", p.display())),
            1 if !b.contains(&b'/') => self.patterns.push(Pattern::new(&[&b"**"[..], names[0]], shown)),
            _ => {
                self.patterns.push(Pattern::new(&names, shown));
                self.by_path = true;
            }
        }
        Ok(())
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.patterns.is_empty()
    }

    /// Whether one is of a path, so that the whole path of an entry matters, not its name alone.
    pub(crate) fn by_path(&self) -> bool {
        self.by_path
    }

    /// Whether the entry at path `names` in the archive is left out (what holds it not). Where
    /// none is [`Exclude::by_path`], its last name alone matters.
    pub(crate) fn excludes(&self, names: &[OsString]) -> bool {
        if self.patterns.is_empty() {
            return false;
        }
        // (of names alone, the last one alone read)
        let from = if self.by_path { 0 } else { names.len().saturating_sub(1) };
        let names: Vec<Vec<u8>> = names[from..].iter().map(|n| name_from(&os_bytes(n))).collect();
        self.patterns.iter().any(|p| p.matches(&names))
    }

    /// The states at the root.
    pub(crate) fn start(&self) -> States {
        self.patterns.iter().map(Pattern::start).collect()
    }

    /// The states after `name` (encoded as the tree's), from `s`, and whether the entry of that
    /// name is left out.
    pub(crate) fn step(&self, s: &States, name: &[u8]) -> (States, bool) {
        let s: States = self.patterns.iter().zip(s).map(|(p, s)| p.step(s, name)).collect();
        let out = self.patterns.iter().zip(&s).any(|(p, s)| p.matched(s));
        (s, out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pat(p: &str) -> Pattern {
        Pattern::new(&split(p.as_bytes()), p.into())
    }

    fn m(p: &str, path: &str) -> bool {
        let names: Vec<Vec<u8>> = split(path.as_bytes()).into_iter().map(name_from).collect();
        pat(p).matches(&names)
    }

    #[test]
    fn globs() {
        assert!(m("*.txt", "a.txt") && m("*.txt", ".txt") && !m("*.txt", "a.txt.gz"));
        assert!(m("a?c", "abc") && m("a?c", "a한c") && !m("a?c", "ac") && !m("a?c", "abbc"));
        assert!(m("[ab]x", "bx") && !m("[ab]x", "cx") && m("[!ab]x", "cx") && m("[^ab]x", "cx"));
        assert!(m("[a-c]", "b") && !m("[a-c]", "d") && m("[]]", "]") && m("[a-]", "-"));
        assert!(m("[*]", "*") && !m("[*]", "x") && m("a[b", "a[b") && !m("a[b", "ab"));
        assert!(m("*a*b*", "xxaxxbxx") && m("*a*b", "aab") && !m("*a*b", "aba"));
        assert!(m("**", "") && m("**", "a/b") && m("*", "anything"));
        assert!(pat("a/b").is_path() && !pat("a/*").is_path() && !pat("a[b]").is_path() && pat("a[b").is_path());
    }

    #[test]
    fn paths() {
        assert!(m("a/b", "a/b") && !m("a/b", "a") && !m("a/b", "a/b/c"));
        assert!(m("**/x", "x") && m("**/x", "a/b/x") && !m("**/x", "a/x/b"));
        assert!(m("a/**/x", "a/x") && m("a/**/x", "a/b/c/x") && !m("a/**/x", "b/x"));
        assert!(m("a/**", "a") && m("a/**", "a/b/c") && m("*/b", "a/b") && !m("*/b", "a/c/b"));
        assert_eq!(pat("a/b/*.c/d").prefix(), [b"a".to_vec(), b"b".to_vec()]);
        let p = pat("a/*/c");
        let s = p.step(&p.start(), b"a");
        assert!(p.deeper(&s) && !p.matched(&s));
        assert!(p.step(&s, b"..").len() == 1 && p.step(&p.start(), b"b").is_empty());
    }

    #[test]
    fn normalized() {
        // (composed and decomposed alike, `?` a character composed; not a compatibility ideograph)
        assert!(m("한글/파일", "\u{1112}\u{1161}\u{11ab}\u{1100}\u{1173}\u{11af}/파일"));
        assert!(m("e\u{301}", "\u{e9}") && m("\u{e9}", "e\u{301}") && m("?", "e\u{301}") && m("[\u{e9}]", "e\u{301}"));
        assert!(m("*\u{e9}", "xe\u{301}") && !m("\u{f900}", "\u{8c48}") && !m("e", "e\u{301}"));
        assert_eq!(key(b"abc"), None);
        assert_eq!(key(&name_from(b"\xe9")), None);
        assert_eq!(pat("e\u{301}").keys(), pat("\u{e9}").keys());
        assert_eq!(pat("e\u{301}").names().unwrap(), ["e\u{301}".as_bytes()]);
    }

    #[test]
    fn exclude() {
        let mut x = Exclude::default();
        x.add(OsStr::new("*.o")).unwrap();
        x.add(OsStr::new("/t/b*/")).unwrap();
        let names = |p: &str| -> Vec<OsString> { p.split('/').map(OsString::from).collect() };
        assert!(x.excludes(&names("t/x/y.o")) && x.excludes(&names("t/bin")) && !x.excludes(&names("u/bin")));
        assert!(!x.excludes(&names("t/c")) && !x.excludes(&names("t/c/y.oo")));
        let (s, out) = x.step(&x.start(), b"t");
        assert!(!out && x.step(&s, b"bb").1 && !x.step(&s, b"c").1);
        assert!(Exclude::default().add(OsStr::new("/./")).is_err());
    }
}
