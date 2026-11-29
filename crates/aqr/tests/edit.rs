//! Archives edited in place: paths taken out (`--delete`) and moved (`--move`), the archive
//! written again of what it holds (`--compact`).

mod common;
use common::{files, stderr, text};

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

fn scratch(name: &str) -> PathBuf {
    common::scratch("edit", name)
}

fn aqr(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_aqr")).current_dir(dir).args(args).stdin(Stdio::null()).output().unwrap()
}

fn ok(dir: &Path, args: &[&str]) -> Output {
    let o = aqr(dir, args);
    assert!(o.status.success(), "aqr {args:?}: {}", stderr(&o));
    o
}

/// A directory `src` under `d`: text files at the top and in `sub/` and `sub/deep/`.
fn source(d: &Path) -> Vec<(String, Vec<u8>)> {
    let src = d.join("src");
    fs::create_dir_all(src.join("sub/deep")).unwrap();
    for i in 0..9u64 {
        let at = ["", "sub/", "sub/deep/"][i as usize % 3];
        fs::write(src.join(format!("{at}t{i}.txt")), text(10 + i, 3000 + 700 * i as usize)).unwrap();
    }
    files(&src)
}

/// The files of archive `name` in `d`, extracted.
fn extracted(d: &Path, name: &str) -> Vec<(String, Vec<u8>)> {
    let to = d.join("x");
    let _ = fs::remove_dir_all(&to);
    ok(d, &["-d", "-o", "x", name]);
    let got = files(&to);
    fs::remove_dir_all(&to).unwrap();
    got
}

/// `want` but for the files at or under the paths `gone`.
fn without(want: &[(String, Vec<u8>)], gone: &[&str]) -> Vec<(String, Vec<u8>)> {
    let under = |p: &str| gone.iter().any(|g| p == *g || p.starts_with(&format!("{g}/")));
    want.iter().filter(|(p, _)| !under(p)).cloned().collect()
}

/// Paths taken out of an archive, one after another: what is left extracted, the archive grown
/// by a little each time, and with appending after. An archive after a stub before it is not
/// edited (nor appended to), left as it is: what reads it there may not read what is written
/// (docs/sfx-config-design.md, 7).
#[test]
fn deleted() {
    let d = scratch("deleted");
    let want = source(&d);
    ok(&d, &["-q", "-o", "a.aqr", "src"]);
    let a = fs::read(d.join("a.aqr")).unwrap();
    let lead = [b"#!stub\n".as_slice(), &a].concat();
    fs::write(d.join("lead.aqr"), &lead).unwrap();
    for args in [&["--delete", "lead.aqr", "t0.txt"][..], &["--compact", "lead.aqr"], &["-a", "lead.aqr", "src"]] {
        let o = aqr(&d, args);
        assert!(!o.status.success() && stderr(&o).contains("after 7 bytes of other data"), "{args:?}: {}", stderr(&o));
        assert_eq!(fs::read(d.join("lead.aqr")).unwrap(), lead, "{args:?}");
    }
    let name = "a.aqr";
    let len = || fs::metadata(d.join(name)).unwrap().len();
    let before = len();
    ok(&d, &["-q", "--delete", name, "sub/deep", "t0.txt"]);
    assert!(len() > before && len() < before + 200, "{} -> {}", before, len());
    assert_eq!(extracted(&d, name), without(&want, &["sub/deep", "t0.txt"]));
    ok(&d, &["-q", "--delete", name, "sub/t1.txt"]);
    assert_eq!(extracted(&d, name), without(&want, &["sub/deep", "t0.txt", "sub/t1.txt"]));
    ok(&d, &["-K", name]);
    // what was taken out appended again
    ok(&d, &["-q", "-a", "a.aqr", "src"]);
    assert_eq!(extracted(&d, "a.aqr"), want);
    fs::remove_dir_all(&d).unwrap();
}

/// A path not in the archive, or none given, is an error, the archive left as it is; so is an
/// encrypted archive.
#[test]
fn delete_refused() {
    let d = scratch("refused");
    source(&d);
    ok(&d, &["-q", "-o", "a.aqr", "src"]);
    let a = fs::read(d.join("a.aqr")).unwrap();
    for args in [
        &["--delete", "a.aqr", "t0.txt", "nope"][..],
        &["--delete", "a.aqr"],
        &["--delete", "-o", "b", "a.aqr", "t0.txt"],
    ] {
        let o = aqr(&d, args);
        assert!(!o.status.success(), "{args:?}");
        assert_eq!(fs::read(d.join("a.aqr")).unwrap(), a, "{args:?}");
    }
    let o = aqr(&d, &["--delete", "a.aqr", "t0.txt", "nope"]);
    assert!(stderr(&o).contains("no nope in it"), "{}", stderr(&o));
    fs::write(d.join("pass"), "secret\n").unwrap();
    ok(&d, &["-q", "--passphrase-from", "pass", "-o", "e.aqr", "src"]);
    let o = aqr(&d, &["--delete", "e.aqr", "t0.txt"]);
    assert!(stderr(&o).contains("encrypted"), "{}", stderr(&o));
    fs::remove_dir_all(&d).unwrap();
}

/// An archive appended to, synchronized and taken from, written again: what it holds the same,
/// the file smaller than it was and about as one made of it anew; a link to it left a link.
/// Written again once more, the same bytes.
#[test]
fn compacted() {
    let d = scratch("compacted");
    let want = source(&d);
    ok(&d, &["-q", "-o", "a.aqr", "src"]);
    // (a file changed, one gone, one taken out: three segments)
    fs::write(d.join("src/t2.txt"), text(99, 9000)).unwrap();
    fs::remove_file(d.join("src/sub/t4.txt")).unwrap();
    ok(&d, &["-q", "-s", "a.aqr", "src"]);
    ok(&d, &["-q", "--delete", "a.aqr", "sub/deep/t5.txt"]);
    let held = extracted(&d, "a.aqr");
    let mut now = files(&d.join("src"));
    now.retain(|(p, _)| p != "sub/deep/t5.txt");
    assert_eq!(held, now);
    assert_ne!(held, want);
    let a = fs::read(d.join("a.aqr")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("a.aqr", d.join("link.aqr")).unwrap();
    let len = |n: &str| fs::metadata(d.join(n)).unwrap().len();
    ok(&d, &["-q", "--compact", "a.aqr"]);
    ok(&d, &["-K", "a.aqr"]);
    assert_eq!(extracted(&d, "a.aqr"), held);
    assert!(len("a.aqr") < a.len() as u64, "{} -> {}", a.len(), len("a.aqr"));
    let compacted = fs::read(d.join("a.aqr")).unwrap();
    ok(&d, &["-q", "--compact", "a.aqr"]);
    assert_eq!(fs::read(d.join("a.aqr")).unwrap(), compacted);
    #[cfg(unix)]
    {
        ok(&d, &["-q", "--compact", "link.aqr"]);
        assert!(fs::symlink_metadata(d.join("link.aqr")).unwrap().file_type().is_symlink());
        assert_eq!(fs::read(d.join("a.aqr")).unwrap(), compacted);
    }
    // taken out and written again at once: no tombstone, nothing of it left
    ok(&d, &["-q", "--delete", "--compact", "a.aqr", "sub"]);
    let mut left = held.clone();
    left.retain(|(p, _)| !p.starts_with("sub/"));
    assert_eq!(extracted(&d, "a.aqr"), left);
    let o = ok(&d, &["-I", "a.aqr"]);
    let info = String::from_utf8_lossy(&o.stdout);
    assert!(info.contains("segments: 1") || info.contains("segments: 2"), "{info}");
    assert!(!info.contains("tombstone"), "{info}");
    assert!(d.read_dir().unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().ends_with(".part")));
    fs::remove_dir_all(&d).unwrap();
}

/// Written again, an archive of nothing left, an encrypted one, one of mirror blocks and one of
/// a single file are refused, each left as it is; so is --compact given paths.
#[test]
fn compact_refused() {
    let d = scratch("compact-refused");
    source(&d);
    ok(&d, &["-q", "-o", "a.aqr", "src"]);
    fs::write(d.join("pass"), "secret\n").unwrap();
    ok(&d, &["-q", "--passphrase-from", "pass", "-o", "e.aqr", "src"]);
    ok(&d, &["-q", "-A", "-o", "m.aqr", "src"]);
    ok(&d, &["-q", "-o", "one.aqr", "src/t0.txt"]);
    for (args, told) in [
        (&["--delete", "--compact", "a.aqr", "t0.txt", "t3.txt", "t6.txt", "sub"][..], "nothing left"),
        (&["--compact", "e.aqr"], "encrypted"),
        (&["--compact", "m.aqr"], "mirror"),
        (&["--compact", "one.aqr"], "single file"),
        (&["--compact", "a.aqr", "t0.txt"], "an archive alone"),
    ] {
        let name = args.iter().find(|a| a.ends_with(".aqr")).unwrap();
        let before = fs::read(d.join(name)).unwrap();
        let o = aqr(&d, args);
        assert!(!o.status.success() && stderr(&o).contains(told), "{args:?}: {}", stderr(&o));
        assert_eq!(fs::read(d.join(name)).unwrap(), before, "{args:?}");
    }
    assert!(d.read_dir().unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().ends_with(".part")));
    fs::remove_dir_all(&d).unwrap();
}

/// `want` with the files at or under each path `from` moved to `to`, in order.
fn renamed(want: &[(String, Vec<u8>)], moves: &[(&str, &str)]) -> Vec<(String, Vec<u8>)> {
    let mut out = want.to_vec();
    for (from, to) in moves {
        for (p, _) in &mut out {
            if p == from {
                *p = to.to_string();
            } else if let Some(rest) = p.strip_prefix(&format!("{from}/")) {
                *p = format!("{to}/{rest}");
            }
        }
    }
    out.sort();
    out
}

/// Paths moved, a file and a directory, into a directory not there yet and out of a directory
/// into the top; the metadata kept (a file's mode): by a segment appended, its files imported
/// from where they were (the archive growing by little), and moved again so; with `--compact`,
/// the archive written again; and written again where a segment cannot tell the move (a path
/// moved where another was moved from).
#[test]
fn moved() {
    let d = scratch("moved");
    let want = source(&d);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(d.join("src/sub/t1.txt"), fs::Permissions::from_mode(0o600)).unwrap();
    }
    ok(&d, &["-q", "-o", "a.aqr", "src"]);
    ok(&d, &["-q", "--delete", "a.aqr", "t3.txt"]);
    fs::copy(d.join("a.aqr"), d.join("c.aqr")).unwrap();
    let moves = [("sub/deep", "new/place/deep"), ("sub/t1.txt", "t1-moved.txt"), ("t0.txt", "sub/t0.txt")];
    let args = |archive: &'static str, moves: &[(&'static str, &'static str)]| {
        let mut args = vec!["--move", archive];
        for (from, to) in moves {
            args.extend([*from, "--rename", *to]);
        }
        args
    };
    let before = fs::metadata(d.join("a.aqr")).unwrap().len();
    let o = ok(&d, &args("a.aqr", &moves));
    assert!(stderr(&o).contains("3 paths moved (+"), "{}", stderr(&o));
    let after = fs::metadata(d.join("a.aqr")).unwrap().len();
    assert!(after > before && after < before + 2_000, "{before} -> {after}");
    ok(&d, &["-K", "a.aqr"]);
    let moved = renamed(&without(&want, &["t3.txt"]), &moves);
    assert_eq!(extracted(&d, "a.aqr"), moved);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        ok(&d, &["-q", "-d", "-o", "x", "a.aqr"]);
        assert_eq!(fs::metadata(d.join("x/t1-moved.txt")).unwrap().permissions().mode() & 0o777, 0o600);
    }
    let o = ok(&d, &["-I", "a.aqr"]);
    assert!(String::from_utf8_lossy(&o.stdout).contains("tombstone"));
    // moved again: of files imported, imported in turn
    let again = [("new", "newer")];
    ok(&d, &["-q", "--move", "a.aqr", "new", "--rename", "newer"]);
    assert_eq!(extracted(&d, "a.aqr"), renamed(&moved, &again));
    // written again (--compact): no tombstone
    let mut compacted = args("c.aqr", &moves);
    compacted.push("--compact");
    ok(&d, &compacted);
    assert_eq!(extracted(&d, "c.aqr"), moved);
    let o = ok(&d, &["-I", "c.aqr"]);
    assert!(!String::from_utf8_lossy(&o.stdout).contains("tombstone"));
    // a path moved where another was moved from: written again
    let over = [("t6.txt", "t6-moved.txt"), ("sub/t0.txt", "t6.txt")];
    let o = ok(&d, &args("a.aqr", &over));
    assert!(stderr(&o).contains("written again: paths moved over others moved"), "{}", stderr(&o));
    assert_eq!(extracted(&d, "a.aqr"), renamed(&renamed(&moved, &again), &over));
    fs::remove_dir_all(&d).unwrap();
}

/// A move to a path there already, under what is not a directory or under itself, from a path
/// not there, or without --rename, is an error, the archive left as it is.
#[test]
fn move_refused() {
    let d = scratch("move-refused");
    source(&d);
    ok(&d, &["-q", "-o", "a.aqr", "src"]);
    let a = fs::read(d.join("a.aqr")).unwrap();
    for (args, told) in [
        (&["--move", "a.aqr", "t0.txt", "--rename", "t3.txt"][..], "there already"),
        (&["--move", "a.aqr", "t0.txt", "--rename", "t3.txt/x"], "not a directory"),
        (&["--move", "a.aqr", "sub", "--rename", "sub/deep/sub"], "under itself"),
        (&["--move", "a.aqr", "nope", "--rename", "x"], "no nope in it"),
        (&["--move", "a.aqr", "t0.txt"], "without --rename"),
        (&["--delete", "a.aqr", "t0.txt", "--rename", "x"], "--rename"),
    ] {
        let o = aqr(&d, args);
        assert!(!o.status.success() && stderr(&o).contains(told), "{args:?}: {}", stderr(&o));
        assert_eq!(fs::read(d.join("a.aqr")).unwrap(), a, "{args:?}");
    }
    fs::remove_dir_all(&d).unwrap();
}

/// Files solid with others taken out and the archive written again: their bytes leave the
/// blocks they shared, the archive about as small as one made anew of what is left.
#[test]
fn solid_compacted() {
    let d = scratch("solid");
    let want = source(&d);
    ok(&d, &["-q", "-o", "a.aqr", "src"]);
    let gone = ["t0.txt", "t3.txt", "t6.txt", "sub/t1.txt", "sub/deep/t2.txt"];
    let before = fs::metadata(d.join("a.aqr")).unwrap().len();
    let mut args = vec!["-q", "--delete", "--compact", "a.aqr"];
    args.extend(gone);
    ok(&d, &args);
    let left = without(&want, &gone);
    assert_eq!(extracted(&d, "a.aqr"), left);
    for g in gone {
        fs::remove_file(d.join("src").join(g)).unwrap();
    }
    ok(&d, &["-q", "-o", "fresh.aqr", "src"]);
    let (after, fresh) =
        (fs::metadata(d.join("a.aqr")).unwrap().len(), fs::metadata(d.join("fresh.aqr")).unwrap().len());
    assert!(after * 10 < fresh * 11, "{before} -> {after}, anew {fresh}");
    fs::remove_dir_all(&d).unwrap();
}

/// Written again, the archive keeps what the file system holds of it besides its bytes (on
/// Windows, replaced by ReplaceFileW): the creation time, the attributes and its named streams.
#[cfg(windows)]
#[test]
fn compact_keeps_file_attributes() {
    use std::os::windows::fs::{FileTimesExt, MetadataExt};
    let d = scratch("attributes");
    source(&d);
    ok(&d, &["-q", "-o", "a.aqr", "src"]);
    ok(&d, &["-q", "--delete", "a.aqr", "sub/deep/t5.txt"]);
    let path = d.join("a.aqr");
    let created = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
    let f = fs::OpenOptions::new().write(true).open(&path).unwrap();
    f.set_times(fs::FileTimes::new().set_created(created)).unwrap();
    drop(f);
    // (hidden and archive: the attributes a new file would not have)
    let hidden = 0x2;
    let before = fs::metadata(&path).unwrap().file_attributes();
    let set = std::process::Command::new("attrib").arg("+H").arg(&path).status().unwrap();
    assert!(set.success());
    // (a named stream: the file system's tunnelling gives back the creation time of a file
    // replaced within 15 seconds, but not this)
    let stream = d.join("a.aqr:note");
    fs::write(&stream, b"kept").unwrap();
    ok(&d, &["-q", "--compact", "a.aqr"]);
    assert_eq!(fs::read(&stream).unwrap(), b"kept");
    let m = fs::metadata(&path).unwrap();
    assert_eq!(m.created().unwrap(), created);
    assert_eq!(m.file_attributes() & hidden, hidden, "before {before:#x}");
    assert!(d.read_dir().unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().ends_with(".part")));
    fs::remove_dir_all(&d).unwrap();
}
