//! Archives located in files (other bytes before or after them), stopped as they are written,
//! and appended to (`-a`; spec, "Appending to an archive").

mod common;
use common::{files, stderr, text};

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

fn scratch(name: &str) -> PathBuf {
    common::scratch("append", name)
}

fn aqr(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_aqr")).current_dir(dir).args(args).stdin(Stdio::null()).output().unwrap()
}

fn ok(dir: &Path, args: &[&str]) -> Output {
    let o = aqr(dir, args);
    assert!(o.status.success(), "aqr {args:?}: {}", stderr(&o));
    o
}

/// A directory `src` of `n` text files under `d`.
fn source(d: &Path, n: u64) -> Vec<(String, Vec<u8>)> {
    let src = d.join("src");
    fs::create_dir_all(src.join("sub")).unwrap();
    for i in 0..n {
        let at = if i % 3 == 0 { format!("sub/t{i}.txt") } else { format!("t{i}.txt") };
        fs::write(src.join(at), text(10 + i, 3000 + 700 * i as usize)).unwrap();
    }
    files(&src)
}

/// An archive after a stub and before bytes added to it is extracted, those bytes told.
#[test]
fn located_among_other_bytes() {
    let d = scratch("located");
    let want = source(&d, 4);
    ok(&d, &["-q", "-o", "a.aqr", "src"]);
    let a = fs::read(d.join("a.aqr")).unwrap();
    fs::write(d.join("lead.aqr"), [b"#!stub\n".as_slice(), &a].concat()).unwrap();
    fs::write(d.join("trail.aqr"), [&a, b"added".as_slice()].concat()).unwrap();
    for (name, told) in
        [("lead.aqr", "7 bytes before the archive left out"), ("trail.aqr", "5 bytes after the archive left out")]
    {
        let o = ok(&d, &["-d", "-o", &format!("out-{name}"), name]);
        assert!(stderr(&o).contains(told), "{}", stderr(&o));
        assert_eq!(files(&d.join(format!("out-{name}"))), want);
    }
    fs::remove_dir_all(&d).unwrap();
}

/// `aqr` given `args` in `dir`, sent `signals` (one after another) once `when` holds (or 5
/// seconds have gone by): its outcome, and whether it was still running when they were sent.
#[cfg(unix)]
fn signalled(dir: &Path, args: &[&str], when: &dyn Fn() -> bool, signals: &[&str]) -> (Output, bool) {
    let c = Command::new(env!("CARGO_BIN_EXE_aqr"))
        .current_dir(dir)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let start = std::time::Instant::now();
    while !when() && start.elapsed() < std::time::Duration::from_secs(5) {
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    let pid = c.id().to_string();
    let mut running = true;
    for s in signals {
        running &=
            Command::new("kill").args([&format!("-{s}"), &pid]).stderr(Stdio::null()).status().unwrap().success();
    }
    (c.wait_with_output().unwrap(), running)
}

/// Many small files, archived a segment a batch, slowly enough to be stopped.
#[cfg(unix)]
fn many(d: &Path) -> Vec<(String, Vec<u8>)> {
    let src = d.join("src");
    fs::create_dir_all(&src).unwrap();
    for i in 0..300 {
        fs::write(src.join(format!("f{i:03}.txt")), text(i, 40_000)).unwrap();
    }
    files(&src)
}

#[cfg(unix)]
const SLOW: [&str; 8] = ["-T", "1", "-B", "100K", "-S", "1", "-o", "b.aqr"];

/// An archive stopped (a signal, as Ctrl-C is) once a segment of it is committed: ended as it
/// is, of the files written, telling what it left out; the run failing as a shell tells
/// Ctrl-C. Stopped twice, at once: the archive of its last commit.
#[cfg(unix)]
#[test]
fn stopped() {
    let d = scratch("stopped");
    let all = many(&d);
    let out = d.join("b.aqr");
    for signals in [&["TERM"][..], &["TERM", "TERM"]] {
        let _ = fs::remove_file(&out);
        let args: Vec<&str> = SLOW.iter().copied().chain(["src"]).collect();
        let (o, running) = signalled(&d, &args, &|| out.exists(), signals);
        assert!(running, "done before it was stopped");
        if signals.len() == 1 {
            assert_eq!(o.status.code(), Some(130), "{}", stderr(&o));
            assert!(stderr(&o).contains("aqr: stopped: b.aqr holds"), "{}", stderr(&o));
        }
        let t = ok(&d, &["-K", "b.aqr"]);
        assert!(stderr(&t).contains("incomplete, its writing stopped"), "{}", stderr(&t));
        ok(&d, &["-d", "-f", "-o", "x", "b.aqr"]);
        let got = files(&d.join("x"));
        fs::remove_dir_all(d.join("x")).unwrap();
        assert!(!got.is_empty() && got.len() < all.len(), "{}", got.len());
        assert!(got.iter().all(|f| all.contains(f)));
        let parts =
            fs::read_dir(&d).unwrap().filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().ends_with(".part"));
        assert_eq!(parts.count(), 0);
    }
    // with --atomic, nothing
    let _ = fs::remove_file(&out);
    let args: Vec<&str> = ["--atomic"].into_iter().chain(SLOW).chain(["src"]).collect();
    let start = std::time::Instant::now();
    let (o, running) = signalled(&d, &args, &|| start.elapsed() > std::time::Duration::from_millis(500), &["TERM"]);
    assert!(running && !o.status.success());
    assert!(fs::read_dir(&d).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().starts_with("b.aqr")));
    fs::remove_dir_all(&d).unwrap();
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

/// A file's modification time moved, as an edit would.
fn touched(path: &Path, seconds: u64) {
    let f = fs::OpenOptions::new().write(true).open(path).unwrap();
    f.set_modified(std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000 + seconds))
        .unwrap();
}

/// Inputs appended to an archive (`-a`): what is new or changed added, what is the same not
/// written again, what is gone kept (but synchronizing, `-s`); nothing to append, nothing written.
#[test]
fn appended() {
    let d = scratch("appended");
    source(&d, 6);
    let src = d.join("src");
    ok(&d, &["-q", "-o", "b.aqr", "src"]);
    let before = fs::read(d.join("b.aqr")).unwrap();
    // nothing changed: nothing written
    let o = ok(&d, &["-a", "b.aqr", "src"]);
    assert!(stderr(&o).contains("nothing to append"), "{}", stderr(&o));
    assert_eq!(fs::read(d.join("b.aqr")).unwrap(), before);
    // a file changed, one added, in a new directory too
    fs::write(src.join("t1.txt"), text(77, 5000)).unwrap();
    touched(&src.join("t1.txt"), 5);
    fs::create_dir_all(src.join("new")).unwrap();
    fs::write(src.join("new/n.txt"), text(78, 9000)).unwrap();
    ok(&d, &["-q", "-a", "b.aqr", "src"]);
    let after = fs::read(d.join("b.aqr")).unwrap();
    assert!(after.len() > before.len() && after.len() < before.len() * 2, "{} {}", before.len(), after.len());
    assert_eq!(extracted(&d, "b.aqr"), files(&src));
    let t = ok(&d, &["-K", "b.aqr"]);
    assert!(!stderr(&t).contains("incomplete"), "{}", stderr(&t));
    // (each file's segment listed: of those appended the second)
    let t = ok(&d, &["-t", "-v", "b.aqr"]);
    let listed = String::from_utf8_lossy(&t.stdout).into_owned();
    let seg = |name: &str| {
        let line = listed.lines().find(|l| l.ends_with(&format!(" {name}"))).unwrap_or_else(|| panic!("{listed}"));
        line.split_whitespace().nth(4).unwrap().to_owned()
    };
    assert_eq!([seg("t2.txt"), seg("t1.txt"), seg("new/n.txt")], ["1", "2", "2"], "{listed}");
    // (only appended to: the archive before, but for its footer made a spacer block)
    let differ = (0..before.len()).filter(|&k| before[k] != after[k]).count();
    assert!(differ > 0 && differ < 30, "{differ}");
    // the commit written whole but its footer before not made a spacer: read as the archive
    // before, and cut off by the next append, which appends it again (not made: what a reader
    // was given would change under it)
    fs::write(d.join("b.aqr"), [&before[..], &after[before.len()..]].concat()).unwrap();
    assert_eq!(extracted(&d, "b.aqr").len(), 6);
    let o = ok(&d, &["-a", "b.aqr", "src"]);
    let e = stderr(&o);
    assert!(e.contains("an append not committed cut off") && !e.contains("nothing to append"), "{e}");
    assert_eq!(extracted(&d, "b.aqr"), files(&src));
    // a file taken away: kept in the archive, but synchronizing
    fs::remove_file(src.join("t2.txt")).unwrap();
    fs::remove_dir_all(src.join("new")).unwrap();
    fs::write(src.join("t4.txt"), b"short").unwrap();
    ok(&d, &["-q", "-a", "b.aqr", "src"]);
    let got = extracted(&d, "b.aqr");
    assert!(got.iter().any(|f| f.0 == "t2.txt") && got.iter().any(|f| f.0 == "new/n.txt"));
    assert!(got.contains(&("t4.txt".into(), b"short".to_vec())));
    ok(&d, &["-q", "-s", "b.aqr", "src"]);
    assert_eq!(extracted(&d, "b.aqr"), files(&src));
    // not an encrypted archive, nor -P
    assert!(!aqr(&d, &["-a", "-P", "b.aqr", "src"]).status.success());
    fs::remove_dir_all(&d).unwrap();
}

/// Bytes that do not compress, of `seed`.
fn noise(seed: u64, n: usize) -> Vec<u8> {
    let mut x = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 32) as u8
        })
        .collect()
}

/// Files appended that the archive holds already (moved, of another modification time alone,
/// copied) imported from it rather than archived again (spec, "Import block"): the archive grows
/// by little, and reads back whole and file by file; a file changed is archived again. Written
/// again (`--compact`), the files imported are those they import.
#[test]
fn reused() {
    let d = scratch("reused");
    let src = d.join("src");
    fs::create_dir_all(src.join("sub")).unwrap();
    fs::write(src.join("a.bin"), noise(1, 300_000)).unwrap();
    fs::write(src.join("b.bin"), noise(2, 200_000)).unwrap();
    fs::write(src.join("c.bin"), noise(3, 100_000)).unwrap();
    fs::write(src.join("small.txt"), b"too small to import").unwrap();
    ok(&d, &["-q", "-o", "r.aqr", "src"]);
    let before = fs::metadata(d.join("r.aqr")).unwrap().len();
    // moved, touched, copied (and the small file moved: archived again); one changed
    fs::rename(src.join("a.bin"), src.join("sub/moved.bin")).unwrap();
    touched(&src.join("b.bin"), 77);
    fs::copy(src.join("b.bin"), src.join("sub/copy.bin")).unwrap();
    fs::rename(src.join("small.txt"), src.join("sub/small.txt")).unwrap();
    fs::write(src.join("c.bin"), noise(4, 100_000)).unwrap();
    touched(&src.join("c.bin"), 78);
    ok(&d, &["-q", "-s", "r.aqr", "src"]);
    let after = fs::metadata(d.join("r.aqr")).unwrap().len();
    // (c.bin's 100 KB again, and little but for it)
    assert!(after > before + 100_000 && after < before + 104_000, "{before} -> {after}");
    assert_eq!(extracted(&d, "r.aqr"), files(&src));
    for p in ["sub/moved.bin", "sub/copy.bin", "b.bin"] {
        let _ = fs::remove_dir_all(d.join("y"));
        ok(&d, &["-q", "-d", "-o", "y", "r.aqr", p]);
        assert_eq!(fs::read(d.join("y").join(p)).unwrap(), fs::read(src.join(p)).unwrap(), "{p}");
    }
    ok(&d, &["-q", "-t", "r.aqr"]);
    // moved again, of a file itself imported: an import of an import
    fs::rename(src.join("sub/moved.bin"), src.join("moved-again.bin")).unwrap();
    ok(&d, &["-q", "-s", "r.aqr", "src"]);
    assert!(fs::metadata(d.join("r.aqr")).unwrap().len() < after + 2_000);
    assert_eq!(extracted(&d, "r.aqr"), files(&src));
    let _ = fs::remove_dir_all(d.join("y"));
    ok(&d, &["-q", "-d", "-o", "y", "r.aqr", "moved-again.bin"]);
    assert_eq!(fs::read(d.join("y/moved-again.bin")).unwrap(), noise(1, 300_000));
    // written again: the files imported as those they import, c.bin as it was left out
    let grown = fs::metadata(d.join("r.aqr")).unwrap().len();
    ok(&d, &["-q", "--compact", "r.aqr"]);
    let compacted = fs::metadata(d.join("r.aqr")).unwrap().len();
    assert!(compacted < grown - 95_000, "{grown} -> {compacted}");
    assert_eq!(extracted(&d, "r.aqr"), files(&src));
    fs::remove_dir_all(&d).unwrap();
}

/// Files changed since the archive held them, appended, are patched against the blocks of their
/// earlier version (data pointer blocks; spec, "Data pointer block"): the archive grows by
/// little, far less than with `-Z delta=off`, and reads back whole and file by file. A version
/// after is patched against the same blocks (no patch of a patch). A file that was a leaf data
/// block (incompressible, alone in its stream), which no pointer points to, is archived whole
/// once more, then patched against that.
#[test]
fn patched() {
    let d = scratch("patched");
    let src = d.join("src");
    fs::create_dir_all(&src).unwrap();
    let v1 = text(5, 400_000);
    let edit = |v: &[u8], at: usize, with: &[u8]| [&v[..at], with, &v[at..]].concat();
    fs::write(src.join("log.txt"), &v1).unwrap();
    fs::write(src.join("blob.bin"), noise(7, 300_000)).unwrap();
    ok(&d, &["-q", "-o", "p.aqr", "src"]);
    let len = |name: &str| fs::metadata(d.join(name)).unwrap().len();
    let (start, whole) = (len("p.aqr"), len("p.aqr") as f64);
    // a few words put in, a few appended (of words the file has: new words would change the
    // dictionary of its text's transform, and much of its stream with it)
    let v2 = [edit(&v1, 123_456, b"alpha 12 beta 7 "), b"gamma 3 eta 99".to_vec()].concat();
    fs::write(src.join("log.txt"), &v2).unwrap();
    touched(&src.join("log.txt"), 1);
    fs::copy(d.join("p.aqr"), d.join("q.aqr")).unwrap();
    ok(&d, &["-q", "-a", "p.aqr", "src"]);
    ok(&d, &["-q", "-a", "-Z", "delta=off", "q.aqr", "src"]);
    let (patched, whole_again) = (len("p.aqr") - start, len("q.aqr") - start);
    assert!(patched * 10 < whole_again, "{patched} against {whole_again} (of {whole})");
    assert_eq!(extracted(&d, "p.aqr"), files(&src));
    let _ = fs::remove_dir_all(d.join("y"));
    ok(&d, &["-q", "-d", "-o", "y", "p.aqr", "log.txt"]);
    assert_eq!(fs::read(d.join("y/log.txt")).unwrap(), v2);
    // a version after: patched against the first's blocks, of a patch about as small
    let v3 = edit(&v2, 300_000, b"theta 5 zeta 55 ");
    fs::write(src.join("log.txt"), &v3).unwrap();
    touched(&src.join("log.txt"), 2);
    let before = len("p.aqr");
    ok(&d, &["-q", "-a", "p.aqr", "src"]);
    assert!(len("p.aqr") - before < patched * 2, "{} after {patched}", len("p.aqr") - before);
    assert_eq!(extracted(&d, "p.aqr"), files(&src));
    // the leaf data block: archived whole again, then patched
    let mut blob = noise(7, 300_000);
    blob[1000..1100].fill(0);
    for (k, whole) in [(3, true), (4, false)] {
        blob[2000 + k] ^= 1;
        fs::write(src.join("blob.bin"), &blob).unwrap();
        touched(&src.join("blob.bin"), k as u64);
        let before = len("p.aqr");
        ok(&d, &["-q", "-a", "p.aqr", "src"]);
        let grown = len("p.aqr") - before;
        assert_eq!(grown > 250_000, whole, "{grown}");
        assert_eq!(extracted(&d, "p.aqr"), files(&src));
    }
    ok(&d, &["-K", "p.aqr"]);
    // written again: what the pointers point to made blocks of the segments of the patches, as
    // the files of the blocks pointed to are left out
    ok(&d, &["-q", "--compact", "p.aqr"]);
    assert_eq!(extracted(&d, "p.aqr"), files(&src));
    ok(&d, &["-K", "p.aqr"]);
    fs::remove_dir_all(&d).unwrap();
}

/// An archive synchronized (`-s`) holds what `-c` of the inputs would: what is not among them
/// taken away at the top too, a file made a directory and a directory a file, a single
/// directory given archived as what it holds; the file grows all the same. `--delete` is no more.
#[test]
fn synchronized() {
    let d = scratch("synchronized");
    source(&d, 6);
    fs::create_dir_all(d.join("other/deep")).unwrap();
    fs::write(d.join("other/deep/o.txt"), text(90, 4000)).unwrap();
    fs::write(d.join("lone.txt"), text(91, 2000)).unwrap();
    ok(&d, &["-q", "-o", "b.aqr", "src", "other", "lone.txt"]);
    let before = fs::metadata(d.join("b.aqr")).unwrap().len();
    let src = d.join("src");
    fs::remove_dir_all(src.join("sub")).unwrap();
    fs::write(src.join("sub"), b"a file now").unwrap();
    fs::remove_file(src.join("t1.txt")).unwrap();
    fs::create_dir_all(src.join("t1.txt")).unwrap();
    fs::write(src.join("t1.txt/in.txt"), text(92, 1000)).unwrap();
    ok(&d, &["-q", "-s", "b.aqr", "src", "lone.txt"]);
    let mut want: Vec<_> = files(&src).into_iter().map(|(p, b)| (format!("src/{p}"), b)).collect();
    want.push(("lone.txt".into(), text(91, 2000)));
    want.sort();
    assert_eq!(extracted(&d, "b.aqr"), want);
    assert!(fs::metadata(d.join("b.aqr")).unwrap().len() > before);
    // as -c would: the same again, nothing written
    let o = ok(&d, &["-s", "b.aqr", "src", "lone.txt"]);
    assert!(stderr(&o).contains("nothing to append"), "{}", stderr(&o));
    let t = ok(&d, &["-t", "-q", "b.aqr"]);
    let listed = String::from_utf8_lossy(&t.stdout).into_owned();
    assert!(!listed.contains("other"), "{listed}");
    // a single directory, archived as what it holds: at the top, as -c has it
    ok(&d, &["-q", "-s", "b.aqr", "src"]);
    assert_eq!(extracted(&d, "b.aqr"), files(&src));
    assert!(!aqr(&d, &["-a", "--delete", "b.aqr", "src"]).status.success());
    fs::remove_dir_all(&d).unwrap();
}

/// An archive not to be appended to (not there, not an archive) told before the inputs are read:
/// with an input that is not there either, the error is of the archive.
#[test]
fn append_archive_checked_first() {
    let d = scratch("checked-first");
    fs::write(d.join("not.aqr"), b"not an archive").unwrap();
    for archive in ["missing.aqr", "not.aqr"] {
        let o = aqr(&d, &["-a", archive, "no-such-input"]);
        assert!(!o.status.success());
        let e = stderr(&o);
        assert!(e.contains(archive) && !e.contains("no-such-input"), "{e}");
    }
    assert!(!d.join("missing.aqr").exists());
    fs::remove_dir_all(&d).unwrap();
}

/// An archive appended to whose append was not committed (bytes after it, as a process killed
/// leaves): the bytes cut off; other bytes after it not taken away.
#[test]
fn appended_after_append_not_committed() {
    let d = scratch("tail");
    source(&d, 4);
    ok(&d, &["-q", "-o", "b.aqr", "src"]);
    let a = fs::read(d.join("b.aqr")).unwrap();
    // (a block begun: a spacer block's head)
    let pad = if a.len() % 2 == 1 { &[0u8][..] } else { &[] };
    fs::write(d.join("b.aqr"), [&a, pad, &[0x03, 0xff, 0xff]].concat()).unwrap();
    fs::write(d.join("src/t9.txt"), text(9, 4000)).unwrap();
    let o = ok(&d, &["-a", "b.aqr", "src"]);
    assert!(stderr(&o).contains("an append not committed cut off"), "{}", stderr(&o));
    assert_eq!(extracted(&d, "b.aqr"), files(&d.join("src")));
    // bytes not of an append
    let a = fs::read(d.join("b.aqr")).unwrap();
    fs::write(d.join("b.aqr"), [&a, &[0xffu8; 40][..]].concat()).unwrap();
    fs::write(d.join("src/t10.txt"), text(10, 4000)).unwrap();
    let o = aqr(&d, &["-a", "b.aqr", "src"]);
    assert!(!o.status.success() && stderr(&o).contains("not of an append"), "{}", stderr(&o));
    fs::remove_dir_all(&d).unwrap();
}

/// An append stopped (as Ctrl-C does) ends what it wrote as a commit; appending again adds the
/// rest.
#[cfg(unix)]
#[test]
fn append_stopped_and_resumed() {
    let d = scratch("resumed");
    many(&d);
    let src = d.join("src");
    // (half of it first)
    let half = d.join("half");
    fs::create_dir_all(&half).unwrap();
    for e in fs::read_dir(&src).unwrap().take(100) {
        let e = e.unwrap();
        fs::copy(e.path(), half.join(e.file_name())).unwrap();
        let m = fs::metadata(e.path()).unwrap();
        fs::OpenOptions::new()
            .write(true)
            .open(half.join(e.file_name()))
            .unwrap()
            .set_modified(m.modified().unwrap())
            .unwrap();
    }
    ok(&d, &["-q", "-o", "b.aqr", "half"]);
    let out = d.join("b.aqr");
    let len = fs::metadata(&out).unwrap().len();
    let args: Vec<&str> = ["-a"].into_iter().chain(SLOW).chain(["src"]).collect();
    let (o, running) = signalled(&d, &args, &|| fs::metadata(&out).unwrap().len() > len + 200_000, &["TERM"]);
    assert!(running, "done before it was stopped");
    assert_eq!(o.status.code(), Some(130), "{}", stderr(&o));
    assert!(stderr(&o).contains(") appended to b.aqr"), "{}", stderr(&o));
    let t = ok(&d, &["-K", "b.aqr"]);
    assert!(stderr(&t).contains("incomplete"), "{}", stderr(&t));
    let got = extracted(&d, "b.aqr");
    assert!(got.len() > 100 && got.len() < 300, "{}", got.len());
    ok(&d, &["-q", "-a", "b.aqr", "src"]);
    assert_eq!(extracted(&d, "b.aqr"), files(&src));
    let t = ok(&d, &["-K", "b.aqr"]);
    assert!(!stderr(&t).contains("incomplete"), "{}", stderr(&t));
    fs::remove_dir_all(&d).unwrap();
}

/// An extraction stopped (as a signal would, once so many files are written): the files
/// written whole kept with their metadata, the others (made empty as they were told) removed.
#[test]
fn extraction_stopped() {
    let d = scratch("extraction");
    let all = many_files(&d);
    ok(&d, &["-q", "-B", "100K", "-o", "b.aqr", "src"]);
    let o = Command::new(env!("CARGO_BIN_EXE_aqr"))
        .current_dir(&d)
        .args(["-Z", "test:stop-after=20", "-T", "1", "-d", "-o", "x", "b.aqr"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(130), "{}", stderr(&o));
    assert!(stderr(&o).contains("not written whole removed"), "{}", stderr(&o));
    let got = files(&d.join("x"));
    assert!(got.len() >= 20 && got.len() < all.len(), "{}", got.len());
    // (each whole, of its time)
    for (name, data) in &got {
        assert!(all.contains(&(name.clone(), data.clone())), "{name}");
        let (src, out) =
            (fs::metadata(d.join("src").join(name)).unwrap(), fs::metadata(d.join("x").join(name)).unwrap());
        assert_eq!(src.modified().unwrap(), out.modified().unwrap(), "{name}");
    }
    fs::remove_dir_all(&d).unwrap();
}

/// Files of a size each, many of them.
fn many_files(d: &Path) -> Vec<(String, Vec<u8>)> {
    let src = d.join("src");
    fs::create_dir_all(&src).unwrap();
    for i in 0..120 {
        fs::write(src.join(format!("f{i:03}.txt")), text(i, 20_000)).unwrap();
    }
    files(&src)
}
