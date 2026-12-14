//! Volumes (`-S SIZE!`): an archive made of a standalone archive and overlay archives each of
//! `SIZE` bytes at most, a file cut where a volume is full and continued in the next ones, each
//! applied to the result of those before it to make the inputs again.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn scratch(name: &str) -> PathBuf {
    common::scratch("volume", name)
}

fn aqr_in(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_aqr")).current_dir(dir).arg("-q").args(args).output().unwrap()
}

fn ok(dir: &Path, args: &[&str]) {
    let o = aqr_in(dir, args);
    assert!(o.status.success(), "{args:?}: {}", common::stderr(&o));
}

/// Pseudo-random bytes of `n`, of `seed` (not to be compressed).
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

/// The volumes of `name` in `d`, in order.
fn volumes(d: &Path, name: &str) -> Vec<PathBuf> {
    (0..)
        .map(|n| d.join(format!("{name}.{n:03}.{}", if n == 0 { "aqr" } else { "aqo" })))
        .take_while(|p| p.exists())
        .collect()
}

#[test]
fn made_and_applied() {
    let d = scratch("made");
    let input = d.join("in");
    fs::create_dir_all(input.join("d/e")).unwrap();
    fs::create_dir_all(input.join("empty")).unwrap();
    fs::write(input.join("big"), noise(1, 300_000)).unwrap();
    fs::write(input.join("d/mid"), noise(2, 100_000)).unwrap();
    fs::write(input.join("d/e/text"), common::text(3, 600_000)).unwrap();
    fs::write(input.join("d/e/s"), b"small").unwrap();
    fs::write(input.join("zero"), b"").unwrap();
    let limit = 128 << 10;
    ok(&d, &["-S", "128K!", "-o", "v.aqr", "in"]);
    let vs = volumes(&d, "v");
    assert!(vs.len() >= 3, "{vs:?}");
    for v in &vs {
        let n = fs::metadata(v).unwrap().len();
        assert!(n <= limit, "{}: {n} bytes", v.display());
    }
    // (each applied to the result of those before it; big cut, not whole after the first)
    fs::create_dir_all(d.join("one")).unwrap();
    for v in &vs {
        fs::copy(v, d.join("one").join(v.file_name().unwrap())).unwrap();
    }
    fs::rename(d.join("one/v.000.aqr"), d.join("one/v.aqr")).unwrap();
    // (alone, not of a volume's name: what is continued later told incomplete, but extracted)
    let o = aqr_in(&d, &["-d", "-C", "one", "-o", "out", "one/v.aqr"]);
    assert_eq!(o.status.code(), Some(7), "{}", common::stderr(&o));
    assert!(common::stderr(&o).contains("big: incomplete"), "{}", common::stderr(&o));
    assert!(fs::metadata(d.join("one/out/big")).unwrap().len() < 300_000);
    let o = Command::new(env!("CARGO_BIN_EXE_aqr")).current_dir(&d).args(["-t", "one/v.aqr"]).output().unwrap();
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(out.lines().any(|l| l.ends_with(" big") && l.contains("+ ")), "{out}");
    let o = aqr_in(&d, &["-t", "--json", "one/v.aqr"]);
    assert!(String::from_utf8_lossy(&o.stdout).contains(r#""remaining":"#));
    for v in &vs[1..] {
        ok(&d, &["-d", "-C", "one", "--base", "out", "-o", "out", v.to_str().unwrap()]);
    }
    // (the first volume extracted, those after it applied in turn)
    ok(&d, &["-d", vs[0].to_str().unwrap()]);
    // (from a volume after the first, given its base: those after it too)
    let o = aqr_in(&d, &["-d", "-C", "one", "-o", "first", "one/v.aqr"]);
    assert_eq!(o.status.code(), Some(7), "{}", common::stderr(&o));
    ok(&d, &["-d", "-C", "one", "--base", "first", "-o", "again", vs[1].to_str().unwrap()]);
    for out in [d.join("one/out"), d.join("v"), d.join("one/again")] {
        assert!(common::files(&out) == common::files(&input), "{}: not the inputs", out.display());
        assert!(out.join("empty").is_dir());
    }
    // (written again: not over volumes there, but with -f)
    let o = aqr_in(&d, &["-S", "128K!", "-o", "v.aqr", "in"]);
    assert_eq!(o.status.code(), Some(1), "{}", common::stderr(&o));
    ok(&d, &["-f", "-S", "128K!", "-o", "v.012.aqr", "in"]);
    assert!(d.join("v.012.aqr").exists() && d.join("v.013.aqo").exists());
}

#[test]
fn refused() {
    let d = scratch("refused");
    let input = d.join("in");
    fs::create_dir_all(&input).unwrap();
    fs::write(input.join("a"), noise(1, 200_000)).unwrap();
    // (a file of hard links is not cut: more than a volume alone)
    fs::hard_link(input.join("a"), input.join("b")).unwrap();
    let o = aqr_in(&d, &["-S", "64K!", "-o", "v.aqr", "in"]);
    assert_eq!(o.status.code(), Some(1), "{}", common::stderr(&o));
    assert!(common::stderr(&o).contains("more than a volume"), "{}", common::stderr(&o));
    assert!(volumes(&d, "v").is_empty());
    let left: Vec<_> = fs::read_dir(&d).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert!(!left.iter().any(|n| n.to_string_lossy().contains("aqr-volume")), "{left:?}");
    for args in [
        &["-S", "0!", "in"][..],
        &["-a", "-S", "1M!", "x.aqr", "in"],
        &["-S", "1M!", "--base", "in", "in"],
        &["-S", "1M!", "-P", "in"],
        &["-d", "-S", "1M!", "x.aqr"],
    ] {
        let o = aqr_in(&d, args);
        assert_eq!(o.status.code(), Some(2), "{args:?}: {}", common::stderr(&o));
    }
}
