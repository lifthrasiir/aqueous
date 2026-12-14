//! Overlay archives (`.aqo`) and volumes: the names extracted into (a volume's number taken off
//! as its extension is), an overlay archive refused without a base before it is read, the
//! options of a base, and overlay archives applied (`tests/data/overlay`, of cases of the
//! conformance suite: `make.py`). What an overlay archive is interpreted to given a base is the
//! conformance suite's (`conformance/tools/check.py`, `--base-archive`).

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn scratch(name: &str) -> PathBuf {
    common::scratch("overlay", name)
}

fn aqr_in(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_aqr")).current_dir(dir).arg("-q").args(args).output().unwrap()
}

fn ok(dir: &Path, args: &[&str]) {
    let o = aqr_in(dir, args);
    assert!(o.status.success(), "{args:?}: {}", common::stderr(&o));
}

#[test]
fn volume_names() {
    let d = scratch("names");
    fs::write(d.join("f"), b"x").unwrap();
    ok(&d, &["-l", "0", "-o", "a.aqr", "f"]);
    // (`\.(?:[0-9]{3}|[1-9][0-9]{3,})\.aq[ro]$` a volume's: the number taken off too)
    for (name, into) in [
        ("v.000.aqr", "v"),
        ("w.012.aqr", "w"),
        ("x.1000.aqr", "x"),
        ("y.0100.aqr", "y.0100"),
        ("z.12.aqr", "z.12"),
        ("u.12a.aqr", "u.12a"),
        (".000.aqr", ".000"),
    ] {
        fs::copy(d.join("a.aqr"), d.join(name)).unwrap();
        ok(&d, &["-d", name]);
        // (a single file: extracted as the file of that name)
        assert_eq!(fs::read(d.join(into)).unwrap(), b"x", "{name}");
    }
}

#[test]
fn overlay_without_base() {
    let d = scratch("no-base");
    // (refused by its name before it is read: no file there to read)
    for args in [&["-d", "x.aqo"][..], &["-K", "x.aqo"], &["-d", "v.001.aqo"]] {
        let o = aqr_in(&d, args);
        let err = common::stderr(&o);
        assert_eq!(o.status.code(), Some(2), "{args:?}: {err}");
        assert!(err.contains("--base"), "{args:?}: {err}");
    }
}

#[test]
fn base_options() {
    let d = scratch("base-options");
    fs::write(d.join("f"), b"x").unwrap();
    ok(&d, &["-l", "0", "-o", "a.aqr", "f"]);
    for args in [
        &["-t", "--base", "b", "x.aqo"][..],
        &["-P", "--base", "b", "-o", "y.aqo", "f"],
        &["--format", "zip", "--base", "b", "f"],
        &["-A", "--base", "b", "-o", "y.aqo", "f"],
        &["-d", "--base", "b", "--base-archive", "c", "x.aqo"],
        &["-d", "--base", "b", "x.aqo", "p"],
        &["-d", "--each", "--base", "b", "x.aqo", "y.aqo"],
    ] {
        let o = aqr_in(&d, args);
        assert_eq!(o.status.code(), Some(2), "{args:?}: {}", common::stderr(&o));
    }
    // (a standalone archive's value whatever its base: but the base read, and a base not read a
    // base failure)
    let own = aqr_in(&d, &["-Z", "interpret", "a.aqr"]);
    let based = aqr_in(&d, &["-Z", "interpret", "--base-archive", "a.aqr", "a.aqr"]);
    assert!(based.status.success(), "{}", common::stderr(&based));
    assert_eq!(own.stdout, based.stdout);
    let o = aqr_in(&d, &["-Z", "interpret", "--base-archive", "none.aqr", "a.aqr"]);
    assert_eq!(o.status.code(), Some(8), "{}", common::stderr(&o));
}

/// The overlay archives of `tests/data/overlay` (and their bases as archives) copied into `d`.
fn fixtures(d: &Path) {
    let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/overlay");
    for e in fs::read_dir(from).unwrap() {
        let p = e.unwrap().path();
        if p.extension().is_some_and(|x| x == "aqo" || x == "aqr") {
            fs::copy(&p, d.join(p.file_name().unwrap())).unwrap();
        }
    }
}

/// What each overlay archive of `tests/data/overlay` makes of its base, as [`common::files`] tells.
fn expected(name: &str) -> Vec<(String, Vec<u8>)> {
    let files: &[(&str, &[u8])] = match name {
        "overlay" => &[("d/new", b"n"), ("d/old", b"o"), ("keep", b"k")],
        "imports" => &[("a", b"new"), ("b", b"knew"), ("keep", b"k")],
        "tombstones" => &[("d/y", b"y")],
        _ => unreachable!(),
    };
    files.iter().map(|(p, c)| (p.to_string(), c.to_vec())).collect()
}

fn code(dir: &Path, args: &[&str]) -> Option<i32> {
    aqr_in(dir, args).status.code()
}

#[test]
fn applied() {
    let d = scratch("applied");
    fixtures(&d);
    let archive = |name: &str| d.join(format!("{name}.aqo")).to_str().unwrap().to_owned();
    for name in ["overlay", "imports", "tombstones"] {
        let base_archive = format!("{name}.base.aqr");
        ok(&d, &["-d", "-o", &format!("{name}.base"), &base_archive]);
        let base = common::files(&d.join(format!("{name}.base")));
        // (the base an archive's value, made new: into the archive's name without .aqo)
        ok(&d, &["-d", "--base-archive", &base_archive, &archive(name)]);
        assert_eq!(common::files(&d.join(name)), expected(name), "{name}, --base-archive");
        // (the base on disk, copied; in -C's directory, as -o and --base are)
        let sub = d.join("sub");
        fs::create_dir_all(&sub).unwrap();
        let base_dir = format!("../{name}.base");
        ok(&d, &["-d", "-C", "sub", "--base", &base_dir, "-o", "out", &archive(name)]);
        assert_eq!(common::files(&sub.join("out")), expected(name), "{name}, --base");
        assert_eq!(common::files(&d.join(format!("{name}.base"))), base, "{name}: its base changed");
        // (in place, where -o is the base; written over, never in place where it isn't)
        let o = aqr_in(&d, &["-d", "--base", &format!("{name}.base"), "-o", name, &archive(name)]);
        assert_ne!(o.status.code(), Some(0), "{name}: over what is there");
        ok(&d, &["-d", "--base", &format!("{name}.base"), "-o", &format!("{name}.base"), &archive(name)]);
        assert_eq!(common::files(&d.join(format!("{name}.base"))), expected(name), "{name}, in place");
        fs::remove_dir_all(&sub).unwrap();
    }
    // (not in place where -o does not name the base, though the output is it)
    fs::remove_dir_all(d.join("overlay")).unwrap();
    fs::rename(d.join("overlay.base"), d.join("overlay")).unwrap();
    let o = aqr_in(&d, &["-d", "--base", "overlay", &archive("overlay")]);
    assert_ne!(o.status.code(), Some(0));
    assert!(common::stderr(&o).contains("in place"), "{}", common::stderr(&o));
    // (taken away with what was in it)
    assert!(!d.join("tombstones.base/e").exists());
    // (nothing left beside what was applied)
    let left: Vec<_> = fs::read_dir(&d).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert!(!left.iter().any(|n| n.to_string_lossy().contains("aqr-apply")), "{left:?}");
}

#[test]
fn applied_single_file() {
    let d = scratch("single");
    fixtures(&d);
    let archive = d.join("single.aqo").to_str().unwrap().to_owned();
    ok(&d, &["-d", "-o", "base", "single.base.aqr"]);
    // (a file in the place of a directory: not in place)
    let o = aqr_in(&d, &["-d", "--base", "base", "-o", "base", &archive]);
    assert_ne!(o.status.code(), Some(0));
    assert!(common::stderr(&o).contains("in place"), "{}", common::stderr(&o));
    assert_eq!(fs::read(d.join("base/x")).unwrap(), b"from the base");
    ok(&d, &["-d", "--base", "base", &archive]);
    assert_eq!(fs::read(d.join("single")).unwrap(), b"patched");
}

#[test]
fn applied_or_not_at_all() {
    let d = scratch("not-at-all");
    fixtures(&d);
    let archive = |name: &str| d.join(format!("{name}.aqo")).to_str().unwrap().to_owned();
    // (an external import of a file not in the base: a base failure, nothing written)
    fs::create_dir_all(d.join("base")).unwrap();
    fs::write(d.join("base/a"), b"base content").unwrap();
    assert_eq!(code(&d, &["-d", "--base", "base", "-o", "base", &archive("imports")]), Some(8));
    assert_eq!(common::files(&d.join("base")), [("a".to_string(), b"base content".to_vec())]);
    assert_eq!(code(&d, &["-d", "--base", "base", &archive("imports")]), Some(8));
    assert!(!d.join("imports").exists());
    assert_eq!(code(&d, &["-K", "--base", "base", &archive("imports")]), Some(8));
    let left: Vec<_> = fs::read_dir(&d).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert!(!left.iter().any(|n| n.to_string_lossy().contains("aqr-apply")), "{left:?}");
    // (tested with a base that has it)
    fs::write(d.join("base/keep"), b"k").unwrap();
    ok(&d, &["-K", "--base", "base", &archive("imports")]);
    // (a base given a standalone archive: refused once read)
    ok(&d, &["-l", "0", "-o", "s.aqr", "base"]);
    let o = aqr_in(&d, &["-d", "--base", "base", "-o", "s", "s.aqr"]);
    assert_ne!(o.status.code(), Some(0));
    assert!(common::stderr(&o).contains("standalone"), "{}", common::stderr(&o));
    assert!(!d.join("s").exists());
}

#[test]
fn listed_without_base() {
    let d = scratch("listed");
    fixtures(&d);
    for args in [&["-t", "imports.aqo"][..], &["-t", "-v", "imports.aqo"]] {
        let o = aqr_in(&d, args);
        assert!(o.status.success(), "{args:?}: {}", common::stderr(&o));
        let out = String::from_utf8_lossy(&o.stdout);
        assert!(out.split_whitespace().any(|w| w == "b") && !out.contains("keep"), "{args:?}: {out}");
    }
    // (what it takes away told, but with -q)
    let loud = |args: &[&str]| Command::new(env!("CARGO_BIN_EXE_aqr")).current_dir(&d).args(args).output().unwrap();
    let o = loud(&["-t", "-v", "tombstones.aqo"]);
    let out = String::from_utf8_lossy(&o.stdout);
    let gone: Vec<&str> =
        out.lines().filter(|l| l.contains("<GONE>")).filter_map(|l| l.split_whitespace().last()).collect();
    assert_eq!(gone, ["d/x", "e"], "{out}");
    let o = loud(&["-t", "--json", "tombstones.aqo"]);
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(out.contains(r#"{"path":"e","type":"tombstone"}"#) && out.contains(r#""tombstones":2"#), "{out}");
    let o = aqr_in(&d, &["-t", "-q", "tombstones.aqo"]);
    assert_eq!(String::from_utf8_lossy(&o.stdout).lines().collect::<Vec<_>>(), ["d/"]);
}

/// Pseudo-random bytes of `n`, of `seed` (not to be compressed, so that an import tells in the
/// archive's size).
fn noise(seed: u64, n: usize) -> Vec<u8> {
    let mut x = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as u8
        })
        .collect()
}

#[test]
fn made() {
    let d = scratch("made");
    let (old, new) = (d.join("old"), d.join("new"));
    for dir in [old.join("d"), old.join("gone")] {
        fs::create_dir_all(dir).unwrap();
    }
    fs::write(old.join("a"), b"one").unwrap();
    fs::write(old.join("d/x"), b"x").unwrap();
    fs::write(old.join("gone/g"), b"g").unwrap();
    fs::write(old.join("touched"), noise(1, 40000)).unwrap();
    fs::write(old.join("d/moved"), noise(2, 30000)).unwrap();
    fs::write(old.join("kept"), noise(3, 20000)).unwrap();
    ok(&d, &["-l", "0", "-o", "old.aqr", "old"]);
    // (new: a changed, d/x and gone/ taken away, touched of another time alone, d/moved moved)
    fs::create_dir_all(new.join("d")).unwrap();
    fs::write(new.join("a"), b"two, changed").unwrap();
    fs::write(new.join("d/n"), b"n").unwrap();
    fs::write(new.join("touched"), noise(1, 40000)).unwrap();
    fs::write(new.join("moved"), noise(2, 30000)).unwrap();
    fs::copy(old.join("kept"), new.join("kept")).unwrap();
    let kept = fs::metadata(old.join("kept")).unwrap().modified().unwrap();
    fs::OpenOptions::new().write(true).open(new.join("kept")).unwrap().set_modified(kept).unwrap();
    let same = |a: &Path, b: &Path| assert!(common::files(a) == common::files(b), "{} differs", a.display());
    for (base, of) in [("--base", "old"), ("--base-archive", "old.aqr")] {
        // (-c: what is not there kept; -s: taken away; the files of the base's bytes imported)
        ok(&d, &["-f", base, of, "new"]);
        ok(&d, &["-s", base, of, "-o", "sync.aqo", "new"]);
        let size = fs::metadata(d.join("sync.aqo")).unwrap().len();
        assert!(size < 2000, "{base}: {size} bytes, not imported");
        let (made, synced) = (d.join("new.aqo"), d.join("sync.aqo"));
        for (archive, out) in [(&made, "made"), (&synced, "synced")] {
            let _ = fs::remove_dir_all(d.join(out));
            ok(&d, &["-d", base, of, "-o", out, archive.to_str().unwrap()]);
        }
        same(&d.join("synced"), &new);
        let mut kept = common::files(&new);
        kept.extend(
            [("d/x", b"x".to_vec()), ("gone/g", b"g".to_vec()), ("d/moved", noise(2, 30000))]
                .map(|(p, c)| (p.to_string(), c)),
        );
        kept.sort();
        assert!(common::files(&d.join("made")) == kept, "{base}: not what is not there kept");
        fs::remove_file(&synced).unwrap();
    }
    // (nothing differing: no archive; an overlay archive named .aqo, and nothing else)
    let o = aqr_in(&d, &["--base", "new", "-o", "none.aqo", "new"]);
    assert_eq!(o.status.code(), Some(1), "{}", common::stderr(&o));
    assert!(!d.join("none.aqo").exists());
    for args in [&["--base", "old", "-o", "x.aqr", "new"][..], &["-o", "x.aqo", "new"]] {
        let o = aqr_in(&d, args);
        assert!(common::stderr(&o).contains(".aqo"), "{args:?}: {}", common::stderr(&o));
        assert!(!d.join("x.aqr").exists() && !d.join("x.aqo").exists());
    }
    // (an overlay archive not appended to yet)
    let o = aqr_in(&d, &["-a", "--base", "old", "new.aqo", "new"]);
    assert_eq!(o.status.code(), Some(1), "{}", common::stderr(&o));
}
