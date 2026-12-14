//! Overlay archives (`.aqo`) and volumes: the names extracted into (a volume's number taken off
//! as its extension is), an overlay archive refused without a base before it is read, and the
//! options of a base. What an overlay archive is interpreted to given a base is the conformance
//! suite's (`conformance/tools/check.py`, `--base-archive`).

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
        &["--base", "b", "-o", "y.aqo", "f"],
        &["-d", "--base", "b", "--base-archive", "c", "x.aqo"],
        &["-d", "--base", "b", "x.aqo", "p"],
        &["-d", "--each", "--base", "b", "x.aqo", "y.aqo"],
        &["-Z", "interpret", "--base", "b", "x.aqo"],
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
