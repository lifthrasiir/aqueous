//! Standard input and output (`-`): compressing standard input (as an archive of a single file,
//! to standard output by default) and into standard output (an archive of several files
//! written as it is made); decompressing standard input, and into standard output the file of
//! an archive of a single file or one path given; what they are not taken with; no
//! temporaries left.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn scratch(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("aqr-stdio-{name}-{}", std::process::id()));
    _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

/// aqr run in `d` on `args`, `input` its standard input (the temporary directory under `tmp`):
/// whether it succeeded, its standard output and error.
fn aqr(d: &Path, tmp: &Path, args: &[&str], input: &[u8]) -> (bool, Vec<u8>, String) {
    let mut c = Command::new(env!("CARGO_BIN_EXE_aqr"))
        .current_dir(d)
        .env("TMPDIR", tmp)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut i = c.stdin.take().unwrap();
    let input = input.to_vec();
    let feed = std::thread::spawn(move || _ = i.write_all(&input));
    let o = c.wait_with_output().unwrap();
    feed.join().unwrap();
    (o.status.success(), o.stdout, String::from_utf8_lossy(&o.stderr).into_owned())
}

#[test]
fn through_stdio() {
    let d = scratch("through");
    let tmp = d.join("tmp");
    fs::create_dir(&tmp).unwrap();
    let text: Vec<u8> = (0..20000).flat_map(|n| format!("line {n}\n").into_bytes()).collect();
    fs::create_dir_all(d.join("t/sub")).unwrap();
    fs::write(d.join("t/a.txt"), &text).unwrap();
    fs::write(d.join("t/sub/b.txt"), &text[..5000]).unwrap();

    // standard input, to standard output by default, and back
    let (ok, archive, err) = aqr(&d, &tmp, &["-q", "-"], &text);
    assert!(ok, "{err}");
    assert!(archive.len() < text.len() / 2);
    let (ok, out, err) = aqr(&d, &tmp, &["-dq", "-"], &archive);
    assert!(ok && out == text, "{err}");
    // (no input given: standard input, as it is not a terminal)
    let (ok, out, err) = aqr(&d, &tmp, &["-dq"], &archive);
    assert!(ok && out == text, "{err}");
    // into a file named
    let (ok, _, err) = aqr(&d, &tmp, &["-dq", "-", "-o", "x.txt"], &archive);
    assert!(ok && fs::read(d.join("x.txt")).unwrap() == text, "{err}");

    // a tree into standard output; its paths out of standard input
    let (ok, archive, err) = aqr(&d, &tmp, &["-q", "-o", "-", "t"], b"");
    assert!(ok, "{err}");
    fs::write(d.join("t.aqr"), &archive).unwrap();
    let (ok, _, err) = aqr(&d, &tmp, &["-Kq", "t.aqr"], b"");
    assert!(ok, "{err}");
    let (ok, out, err) = aqr(&d, &tmp, &["-dq", "-", "sub/b.txt"], &archive);
    assert!(ok && out == text[..5000], "{err}");
    let (ok, out, err) = aqr(&d, &tmp, &["-dq", "-o", "-", "t.aqr", "a.txt"], b"");
    assert!(ok && out == text, "{err}");
    let (ok, _, err) = aqr(&d, &tmp, &["-dq", "-", "-o", "out"], &archive);
    assert!(ok, "{err}");
    assert_eq!(fs::read(d.join("out/sub/b.txt")).unwrap(), &text[..5000]);
    // (with mirror blocks too)
    let (ok, archive, err) = aqr(&d, &tmp, &["-qA", "-o", "-", "t"], b"");
    assert!(ok, "{err}");
    let (ok, out, err) = aqr(&d, &tmp, &["-dq", "-", "a.txt"], &archive);
    assert!(ok && out == text, "{err}");

    for (args, told) in [
        (&["-q", "-", "t"][..], "the only input"),
        (&["-dq", "-o", "-", "t.aqr"], "-o - (standard output) of a PATH"),
        (&["-dq", "-o", "-", "t.aqr", "sub", "a.txt"], "2 files given"),
        (&["-q", "--rm", "-"], "--rm with -"),
        (&["-q", "-a", "-o", "-", "t"], "-a with -o -"),
    ] {
        let (ok, _, err) = aqr(&d, &tmp, args, b"");
        assert!(!ok && err.contains(told), "aqr {args:?}: {err}");
    }
    assert!(fs::read_dir(&tmp).unwrap().next().is_none(), "left in TMPDIR");
    fs::remove_dir_all(&d).unwrap();
}

/// [`aqr`] of `input` given in pieces of `piece` bytes, a pause after each, as a pipe brings it.
fn aqr_paced(d: &Path, tmp: &Path, args: &[&str], input: &[u8], piece: usize) -> (bool, Vec<u8>, String) {
    let mut c = Command::new(env!("CARGO_BIN_EXE_aqr"))
        .current_dir(d)
        .env("TMPDIR", tmp)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut i = c.stdin.take().unwrap();
    let input = input.to_vec();
    let feed = std::thread::spawn(move || {
        for p in input.chunks(piece) {
            if i.write_all(p).and_then(|()| i.flush()).is_err() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    });
    let o = c.wait_with_output().unwrap();
    feed.join().unwrap();
    (o.status.success(), o.stdout, String::from_utf8_lossy(&o.stderr).into_owned())
}

/// How many files (or leaves) aqr told were of the leaves evaluated ahead (`-Z test:ahead`).
fn ahead(err: &str) -> usize {
    err.lines().filter_map(|l| l.strip_prefix("aqr: ahead: ")).map(|n| n.parse::<usize>().unwrap()).sum()
}

/// Standard input coming slowly: the leaves evaluated as their blocks come, before the
/// metadata block (or the footer) tells what they are of; the files of the first segment, the
/// single file into a file and to standard output, of those.
#[test]
fn leaves_ahead() {
    let d = scratch("ahead");
    let tmp = d.join("tmp");
    fs::create_dir(&tmp).unwrap();
    // (a part all share, and one of each's own: formula blocks first, then the streams)
    let mut x = 7u32;
    let mut noise = |n: usize| -> Vec<u8> {
        (0..n)
            .map(|_| {
                x = x.wrapping_mul(1103515245).wrapping_add(12345);
                b"abcdefgh "[(x >> 16) as usize % 9]
            })
            .collect()
    };
    let shared = noise(200_000);
    fs::create_dir(d.join("t")).unwrap();
    for k in 0..12 {
        fs::write(d.join(format!("t/f{k:02}")), [&shared[..], &noise(40_000)].concat()).unwrap();
    }
    let (ok, _, err) = aqr(&d, &tmp, &["-q", "-o", "t.aqr", "t"], b"");
    assert!(ok, "{err}");
    let archive = fs::read(d.join("t.aqr")).unwrap();
    let (ok, _, err) = aqr_paced(&d, &tmp, &["-dq", "-Z", "test:ahead", "-", "-o", "out"], &archive, 16 << 10);
    assert!(ok, "{err}");
    assert_eq!(files_of(&d.join("out")), files_of(&d.join("t")));
    assert!(ahead(&err) > 0, "none ahead: {err}");

    // a single file: into a file, and to standard output
    let (ok, single, err) = aqr(&d, &tmp, &["-q", "-"], &shared);
    assert!(ok, "{err}");
    let (ok, _, err) = aqr_paced(&d, &tmp, &["-dq", "-Z", "test:ahead", "-", "-o", "one"], &single, 4 << 10);
    assert!(ok && fs::read(d.join("one")).unwrap() == shared, "{err}");
    assert_eq!(ahead(&err), 1, "{err}");
    let (ok, out, err) = aqr_paced(&d, &tmp, &["-dq", "-Z", "test:ahead", "-"], &single, 4 << 10);
    assert!(ok && out == shared, "{err}");
    assert_eq!(ahead(&err), 1, "{err}");
    // (a tree to standard output, no path given: told once its metadata block comes)
    let (ok, _, err) = aqr_paced(&d, &tmp, &["-dq", "-"], &archive, 64 << 10);
    assert!(!ok && err.contains("-o - (standard output) of a PATH"), "{err}");
    assert!(fs::read_dir(&tmp).unwrap().next().is_none(), "left in TMPDIR");
    fs::remove_dir_all(&d).unwrap();
}

/// The file of an archive of a single file to standard output as its block comes: written
/// before the rest of the archive came; the same as the file whole.
#[test]
fn single_file_as_it_comes() {
    use std::io::Read;
    let d = scratch("single");
    let tmp = d.join("tmp");
    fs::create_dir(&tmp).unwrap();
    let mut x = 11u32;
    let text: Vec<u8> = (0..6_000_000)
        .map(|_| {
            x = x.wrapping_mul(1103515245).wrapping_add(12345);
            b"abcdefgh \n"[(x >> 16) as usize % 10]
        })
        .collect();
    let (ok, archive, err) = aqr(&d, &tmp, &["-q", "-"], &text);
    assert!(ok, "{err}");
    let mut c = Command::new(env!("CARGO_BIN_EXE_aqr"))
        .current_dir(&d)
        .env("TMPDIR", &tmp)
        .args(["-dq", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut i = c.stdin.take().unwrap();
    let mut o = c.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        let mut out = vec![0; 1 << 16];
        let n = o.read(&mut out).unwrap();
        tx.send(n).unwrap();
        out.truncate(n);
        o.read_to_end(&mut out).unwrap();
        out
    });
    let part = archive.len() * 6 / 10;
    i.write_all(&archive[..part]).unwrap();
    i.flush().unwrap();
    let first = rx.recv_timeout(std::time::Duration::from_secs(30)).expect("nothing written before the rest came");
    assert!(first > 0);
    i.write_all(&archive[part..]).unwrap();
    drop(i);
    let out = reader.join().unwrap();
    let status = c.wait().unwrap();
    assert!(status.success());
    assert!(out == text, "{} of {} bytes", out.len(), text.len());
    // (cut short: failing, after what came was written)
    let (ok, out, err) = aqr(&d, &tmp, &["-dq", "-"], &archive[..part]);
    assert!(!ok && err.contains("cut short") && !out.is_empty() && text.starts_with(&out), "{err}");
    assert!(fs::read_dir(&tmp).unwrap().next().is_none(), "left in TMPDIR");
    fs::remove_dir_all(&d).unwrap();
}

/// `--passphrase-from`: of an environment variable, a file, standard input and a file
/// descriptor (Unix); what does not open an archive fails it, nothing asked for.
#[test]
fn passphrase_from() {
    let d = scratch("pass");
    let tmp = d.join("tmp");
    fs::create_dir(&tmp).unwrap();
    let text: Vec<u8> = (0..2000).flat_map(|n| format!("line {n}\n").into_bytes()).collect();
    fs::write(d.join("a.txt"), &text).unwrap();
    fs::write(d.join("pass"), "sesame\r\nnot this line\n").unwrap();
    fs::write(d.join("wrong"), "open\n").unwrap();
    let run = |args: &[&str], input: &[u8]| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_aqr"));
        c.current_dir(&d).env("TMPDIR", &tmp).env("AQR_PASS", "sesame").args(args);
        c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut c = c.spawn().unwrap();
        let mut i = c.stdin.take().unwrap();
        let input = input.to_vec();
        let feed = std::thread::spawn(move || _ = i.write_all(&input));
        let o = c.wait_with_output().unwrap();
        feed.join().unwrap();
        (o.status.success(), o.stdout, String::from_utf8_lossy(&o.stderr).into_owned())
    };
    let (ok, _, err) = run(&["-q", "--passphrase-from=env:AQR_PASS", "-o", "a.aqr", "a.txt"], b"");
    assert!(ok, "{err}");
    for (args, input) in [
        (&["-dq", "--passphrase-from=pass", "-o", "-", "a.aqr"][..], &b""[..]),
        (&["-dq", "--passphrase-from", "stdin", "-o", "-", "a.aqr"], b"sesame\n"),
        (&["-dq", "--passphrase-from=env:AQR_PASS", "-"], &fs::read(d.join("a.aqr")).unwrap()),
    ] {
        let (ok, out, err) = run(args, input);
        assert!(ok && out == text, "aqr {args:?}: {err}");
    }
    #[cfg(unix)]
    {
        // (the descriptor of a file opened by the shell)
        let o = Command::new("sh")
            .current_dir(&d)
            .env("TMPDIR", &tmp)
            .arg("-c")
            .arg(format!("'{}' -dq --passphrase-from=fd:3 -o - a.aqr 3<pass", env!("CARGO_BIN_EXE_aqr")))
            .output()
            .unwrap();
        assert!(o.status.success() && o.stdout == text, "fd:3: {}", String::from_utf8_lossy(&o.stderr));
    }
    for (args, told) in [
        (&["-dq", "--passphrase-from=wrong", "-o", "-", "a.aqr"][..], "does not open"),
        (&["-dq", "--passphrase-from=env:AQR_NONE", "a.aqr"], "not set"),
        (&["-dq", "--passphrase-from=stdin", "-"], "the passphrase is read from it"),
        (&["-dq", "--passphrase-from=fd:x", "a.aqr"], "fd:N takes"),
    ] {
        let (ok, _, err) = run(args, b"");
        assert!(!ok && err.contains(told), "aqr {args:?}: {err}");
    }
    fs::remove_dir_all(&d).unwrap();
}

/// The files under `d`, by their paths from it (`/` between names; a directory as its path
/// and a `/`), with their bytes.
fn files_of(d: &Path) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    let mut walk = vec![d.to_owned()];
    while let Some(p) = walk.pop() {
        for e in fs::read_dir(&p).unwrap() {
            let e = e.unwrap().path();
            let rel = e.strip_prefix(d).unwrap().to_string_lossy().replace('\\', "/");
            match e.is_dir() {
                true => {
                    out.push((rel + "/", Vec::new()));
                    walk.push(e);
                }
                false => out.push((rel, fs::read(&e).unwrap())),
            }
        }
    }
    out.sort();
    out
}

/// An archive of several segments from standard input is extracted as it comes, segment by
/// segment: the files of its first segment are there before the rest of it is given. Its later
/// segments (of an append taking files away, and putting a directory in the place of a file)
/// change what the earlier ones made, as the archive extracted from a file has it.
#[test]
fn segments_as_they_come() {
    use aqr_archive::incoming::{Arrived, Incoming};
    let d = scratch("segments");
    let tmp = d.join("tmp");
    fs::create_dir(&tmp).unwrap();
    // (bytes that do not compress: a segment of about two files)
    let bytes = |seed: u64, n: usize| -> Vec<u8> {
        let mut x = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
        (0..n)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                x as u8
            })
            .collect()
    };
    fs::create_dir_all(d.join("t/sub")).unwrap();
    for k in 0..12 {
        fs::write(d.join(format!("t/f{k:02}")), bytes(k, 40_000)).unwrap();
    }
    fs::write(d.join("t/sub/g"), bytes(99, 1000)).unwrap();
    let (ok, _, err) = aqr(&d, &tmp, &["-q", "-S", "64K", "-B", "64K", "-o", "seg.aqr", "t"], b"");
    assert!(ok, "{err}");
    // (changed, taken away, a file made a directory, added)
    fs::write(d.join("t/f01"), bytes(101, 30_000)).unwrap();
    fs::remove_file(d.join("t/f02")).unwrap();
    fs::remove_dir_all(d.join("t/sub")).unwrap();
    fs::remove_file(d.join("t/f03")).unwrap();
    fs::create_dir(d.join("t/f03")).unwrap();
    fs::write(d.join("t/f03/in"), bytes(103, 5000)).unwrap();
    fs::write(d.join("t/new"), bytes(104, 5000)).unwrap();
    // (moved: imported from the segment before)
    fs::rename(d.join("t/f04"), d.join("t/f04-moved")).unwrap();
    let (ok, _, err) = aqr(&d, &tmp, &["-qs", "-S", "64K", "-B", "64K", "-o", "seg.aqr", "t"], b"");
    assert!(ok, "{err}");
    let archive = fs::read(d.join("seg.aqr")).unwrap();
    let mut i = Incoming::new();
    let arrived = i.take(&archive).unwrap();
    let metas: Vec<usize> = (arrived.iter())
        .filter_map(|a| match a {
            Arrived::Metadata { end, .. } => Some(*end),
            _ => None,
        })
        .collect();
    assert!(metas.len() >= 4, "{metas:?}");
    let (ok, _, err) = aqr(&d, &tmp, &["-dq", "seg.aqr", "-o", "want"], b"");
    assert!(ok, "{err}");
    let want = files_of(&d.join("want"));
    let names: Vec<&str> = want.iter().map(|f| &f.0[..]).collect();
    assert!(names.contains(&"f03/in") && !names.iter().any(|n| n.starts_with("sub")), "{names:?}");

    // the first segment given, its files written before the rest is given
    let mut c = Command::new(env!("CARGO_BIN_EXE_aqr"))
        .current_dir(&d)
        .env("TMPDIR", &tmp)
        .args(["-dq", "-", "-o", "got"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = c.stdin.take().unwrap();
    input.write_all(&archive[..metas[0]]).unwrap();
    input.flush().unwrap();
    let first = d.join("got/f00");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while fs::read(&first).ok().as_deref() != Some(&bytes(0, 40_000)[..]) {
        assert!(std::time::Instant::now() < deadline, "the first segment not extracted as it came");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    input.write_all(&archive[metas[0]..]).unwrap();
    drop(input);
    let o = c.wait_with_output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(files_of(&d.join("got")) == want, "extracted as it came: not as from a file");

    // cut short after a segment: what came before kept, an error
    let (ok, _, err) = aqr(&d, &tmp, &["-dq", "-", "-o", "cut"], &archive[..metas[1] + 3]);
    assert!(!ok && err.contains("cut short"), "{err}");
    assert!(d.join("cut/f00").exists());
    assert!(fs::read_dir(&tmp).unwrap().next().is_none(), "left in TMPDIR");
    fs::remove_dir_all(&d).unwrap();
}
