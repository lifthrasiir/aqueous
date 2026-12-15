//! `--json`: of `-t`, a line of JSON for each archive, its entries with their metadata; of
//! `-c`, `-d` and `-K`, a line for each archive and one of how the run ended; of `--history`
//! and `--diff`. Each line is checked against the schema its `$schema` names, of
//! `site/schema/` ([`checked`]).

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use serde_json::Value;

fn scratch(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("aqr-json-{name}-{}", std::process::id()));
    _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

/// The lines aqr writes, each checked against its schema ([`checked`]), and its exit status.
fn run(d: &std::path::Path, args: &[&str]) -> (String, i32) {
    let o = Command::new(env!("CARGO_BIN_EXE_aqr")).current_dir(d).args(args).output().unwrap();
    let out = String::from_utf8(o.stdout).unwrap();
    if args.contains(&"--json") {
        out.lines().for_each(|l| checked(&serde_json::from_str(l).unwrap()));
    }
    (out, o.status.code().unwrap())
}

fn aqr(d: &std::path::Path, args: &[&str]) -> String {
    let (out, code) = run(d, args);
    assert_eq!(code, 0, "aqr {args:?}");
    out
}

/// The lines of `aqr --json ARGS`, of exit status `code`.
fn lines(d: &std::path::Path, args: &[&str], code: i32) -> Vec<Value> {
    let mut args = args.to_vec();
    args.push("--json");
    let (out, c) = run(d, &args);
    assert_eq!(c, code, "aqr {args:?}: {out}");
    out.lines().map(|l| serde_json::from_str(l).unwrap()).collect()
}

/// Checks line `v` against the schema its `$schema` names, of the site's `schema/NAME/` (the
/// schema's `$id`): of the part of JSON Schema the schemas use, but `pattern`; and more strictly,
/// an object of `properties` holding no others (which the schemas allow, for the fields a
/// later aqr adds).
fn checked(v: &Value) {
    const BASE: &str = "https://lifthrasiir.github.io/aqueous/schema/";
    let url = v["$schema"].as_str().unwrap_or_else(|| panic!("no $schema: {v}"));
    let name = url.strip_prefix(BASE).and_then(|n| n.strip_suffix('/')).expect(url);
    let path = format!("{}/../../site/schema/{name}/index.json", env!("CARGO_MANIFEST_DIR"));
    let schema: Value = serde_json::from_str(&fs::read_to_string(&path).expect(&path)).unwrap();
    assert_eq!(schema["$id"], url);
    if let Err(e) = valid(v, &schema, &schema, "") {
        panic!("{name}: {e}\n{v}");
    }
}

fn valid(v: &Value, s: &Value, root: &Value, at: &str) -> Result<(), String> {
    let fail = |what: &str| Err(format!("{at}: {what}"));
    if let Some(r) = s["$ref"].as_str() {
        let def = r.strip_prefix("#/$defs/").expect(r);
        valid(v, &root["$defs"][def], root, at)?;
    }
    if let Some(one) = s["oneOf"].as_array() {
        let each: Vec<_> = one.iter().map(|s| valid(v, s, root, at)).collect();
        if each.iter().filter(|r| r.is_ok()).count() != 1 {
            return fail(&format!("not one of oneOf: {each:?}"));
        }
    }
    if let Some(c) = s.get("const")
        && v != c
    {
        return fail(&format!("not {c}"));
    }
    if let Some(e) = s["enum"].as_array()
        && !e.contains(v)
    {
        return fail(&format!("{v} not of {e:?}"));
    }
    if !s["type"].is_null() {
        let types: Vec<&str> = match &s["type"] {
            Value::String(t) => vec![t],
            t => t.as_array().unwrap().iter().map(|t| t.as_str().unwrap()).collect(),
        };
        let is = |t: &str| match t {
            "object" => v.is_object(),
            "array" => v.is_array(),
            "string" => v.is_string(),
            "boolean" => v.is_boolean(),
            "null" => v.is_null(),
            "number" => v.is_number(),
            "integer" => v.is_i64() || v.is_u64(),
            t => panic!("type {t}"),
        };
        if !types.iter().any(|t| is(t)) {
            return fail(&format!("{v} not of {types:?}"));
        }
    }
    if let (Some(m), Some(x)) = (s["minimum"].as_f64(), v.as_f64())
        && x < m
    {
        return fail(&format!("{x} under {m}"));
    }
    if let Some(o) = v.as_object() {
        for r in s["required"].as_array().into_iter().flatten() {
            if !o.contains_key(r.as_str().unwrap()) {
                return fail(&format!("no {r}"));
            }
        }
        for (k, x) in o {
            match s["properties"].get(k) {
                Some(p) => valid(x, p, root, &format!("{at}.{k}"))?,
                None if s.get("properties").is_some() => return fail(&format!("{k} not in the schema")),
                None => {}
            }
        }
    }
    if let (Some(a), Some(items)) = (v.as_array(), s.get("items")) {
        for (i, x) in a.iter().enumerate() {
            valid(x, items, root, &format!("{at}[{i}]"))?;
        }
    }
    Ok(())
}

#[test]
fn listing() {
    let d = scratch("listing");
    fs::create_dir_all(d.join("t/sub")).unwrap();
    fs::write(d.join("t/a.txt"), "some text\n".repeat(100)).unwrap();
    fs::write(d.join("t/sub/b.txt"), "other text\n".repeat(10)).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("a.txt", d.join("t/l")).unwrap();
    aqr(&d, &["-q", "-o", "t.aqr", "t"]);
    aqr(&d, &["-q", "-o", "a.aqr", "t/a.txt"]);
    let out = aqr(&d, &["-t", "--json", "--each", "t.aqr", "a.aqr"]);
    let lines: Vec<Value> = out.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(lines.len(), 2);
    let t = &lines[0];
    assert_eq!(t["archive"], "t.aqr");
    assert_eq!((t["files"].as_u64(), t["directories"].as_u64(), t["size"].as_u64()), (Some(2), Some(1), Some(1110)));
    let e: Vec<&Value> = t["entries"].as_array().unwrap().iter().collect();
    let paths: Vec<&str> = e.iter().map(|e| e["path"].as_str().unwrap()).collect();
    let mut want = vec!["a.txt", "l", "sub", "sub/b.txt"];
    if cfg!(not(unix)) {
        want.remove(1);
    }
    assert_eq!(paths, want);
    assert_eq!((e[0]["type"].as_str(), e[0]["size"].as_u64()), (Some("file"), Some(1000)));
    assert!(e[0]["mtime"].as_str().is_some_and(|t| t.contains('T')) && e[0]["formula"].is_string());
    #[cfg(unix)]
    assert_eq!((e[1]["type"].as_str(), e[1]["target"].as_str()), (Some("link"), Some("a.txt")));
    assert_eq!(e[want.len() - 2]["type"], "dir");
    let a = &lines[1];
    assert_eq!((a["archive"].as_str(), a["entries"][0]["path"].is_null()), (Some("a.aqr"), true));
    // (-q: the paths alone, no sizes)
    let q: Value = serde_json::from_str(&aqr(&d, &["-tq", "--json", "t.aqr", "sub"])).unwrap();
    assert_eq!(q["entries"].as_array().unwrap().len(), 2);
    assert!(q["entries"][1]["size"].is_null() && q["size"].is_null());
    fs::remove_dir_all(&d).unwrap();
}

/// The entries of a tree of Unix metadata: a FIFO, a hard link (a link group), extended
/// attributes, owner and mode; with `-v` each entry's size breakdown too.
#[cfg(target_os = "macos")]
#[test]
fn unix_entries() {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let d = scratch("unix");
    let t = d.join("t");
    fs::create_dir_all(&t).unwrap();
    fs::write(t.join("a"), "some text\n".repeat(50)).unwrap();
    fs::hard_link(t.join("a"), t.join("h")).unwrap();
    let fifo = CString::new(t.join("fifo").as_os_str().as_bytes()).unwrap();
    // SAFETY: a valid path
    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o640) }, 0);
    let (path, name, value) = (CString::new(t.join("a").as_os_str().as_bytes()).unwrap(), c"user.aqr", b"value");
    // SAFETY: the value is of its length
    assert_eq!(unsafe { libc::setxattr(path.as_ptr(), name.as_ptr(), value.as_ptr().cast(), value.len(), 0, 0) }, 0);
    aqr(&d, &["-q", "-p", "-o", "t.aqr", "t"]);
    let v: Value = serde_json::from_str(&aqr(&d, &["-t", "--json", "-v", "t.aqr"])).unwrap();
    let by = |p: &str| v["entries"].as_array().unwrap().iter().find(|e| e["path"] == p).cloned().expect(p);
    let (fifo, a, h) = (by("fifo"), by("a"), by("h"));
    assert_eq!(fifo["type"], "fifo");
    assert_eq!(fifo["mode"].as_u64().unwrap() & 0o777, 0o640 & !current_umask());
    assert!(a["xattrs"].as_array().unwrap().contains(&"user.aqr".into()), "{a}");
    assert!(a["link_group"].is_number() && a["link_group"] == h["link_group"], "{a} {h}");
    assert!(a["uid"].is_number() && a["gid"].is_number() && a["user"].is_string());
    assert!(a["data"].is_number() && a["segment"] == 1 && a["formula"].is_string());
    assert_eq!(v["others"], 1);
    fs::remove_dir_all(&d).unwrap();
}

#[cfg(target_os = "macos")]
fn current_umask() -> u64 {
    // SAFETY: umask only swaps the mask
    let m = unsafe { libc::umask(0o22) };
    unsafe { libc::umask(m) };
    m as u64
}

/// `-c`, `-d` and `-K` with `--json`: a line each archive, then the end; one failing told in the
/// last line, and of a file continued in a volume not given, in its archive's line.
#[test]
fn running() {
    let d = scratch("running");
    fs::create_dir_all(d.join("t/sub")).unwrap();
    fs::write(d.join("t/a.txt"), "some text\n".repeat(100)).unwrap();
    fs::write(d.join("t/sub/b.txt"), "other text\n".repeat(10)).unwrap();
    let c = lines(&d, &["-q", "-j", "one", "-o", "t.aqr", "t"], 0);
    assert_eq!(c.len(), 2);
    assert_eq!(
        (c[0]["type"].as_str(), c[0]["mode"].as_str(), c[0]["done"].as_bool()),
        (Some("archive"), Some("compress"), Some(true))
    );
    assert_eq!(
        (c[0]["output"].as_str(), c[0]["files"].as_u64(), c[0]["read"].as_u64()),
        (Some("t.aqr"), Some(2), Some(1110))
    );
    assert_eq!(c[0]["written"].as_u64(), Some(fs::metadata(d.join("t.aqr")).unwrap().len()));
    assert_eq!(c[0]["contents"].as_array().unwrap().len(), 2);
    assert_eq!((c[1]["type"].as_str(), c[1]["exit"].as_i64(), c[1].get("error")), (Some("end"), Some(0), None));
    // (of a single file, its content alone)
    let s = lines(&d, &["-q", "-o", "a.aqr", "t/a.txt"], 0);
    assert_eq!((s[0]["contents"][0]["len"].as_u64(), s[0]["files"].as_u64()), (Some(1000), Some(1)));
    // (appended to; then the archives extracted, and tested)
    fs::write(d.join("t/c.txt"), "more\n").unwrap();
    let p = lines(&d, &["-a", "-q", "-j", "two", "t.aqr", "t"], 0);
    assert_eq!((p[0]["mode"].as_str(), p[0]["inputs"][0].as_str()), (Some("append"), Some("t")));
    let x = lines(&d, &["-d", "-q", "-o", "out", "t.aqr"], 0);
    assert_eq!(x.len(), 2);
    assert_eq!(
        (x[0]["mode"].as_str(), x[0]["output"].as_str(), x[0]["files"].as_u64()),
        (Some("decompress"), Some("out"), Some(3))
    );
    let x = lines(&d, &["-d", "-q", "-o", "a.out", "a.aqr"], 0);
    assert_eq!((x[0]["inputs"][0].as_str(), x[0]["written"].as_u64()), (Some("a.aqr"), Some(1000)));
    let k = lines(&d, &["-K", "-q", "t.aqr"], 0);
    assert_eq!((k[0]["mode"].as_str(), k[0]["output"].is_null()), (Some("test"), true));
    // (the journal's, and what differs between its points)
    let h = lines(&d, &["--history", "t.aqr"], 0);
    assert_eq!(h[0]["points"].as_array().unwrap().len(), 2);
    let f = lines(&d, &["--diff", "--from", "#1", "--at", "#2", "t.aqr"], 0);
    assert_eq!(f[0]["added"], 1);
    // (failing: the archives before it, and the end with the error)
    let e = lines(&d, &["-K", "-q", "--each", "t.aqr", "none.aqr"], 1);
    assert_eq!((e.len(), e[0]["done"].as_bool(), e[1]["exit"].as_i64()), (2, Some(true), Some(1)));
    assert!(e[1]["error"].as_str().is_some_and(|m| m.contains("none.aqr")), "{}", e[1]);
    // (volumes, the last not given: its file incomplete, in the line of the archive)
    let mut x = 1u32;
    let noise: Vec<u8> = (0..300_000)
        .map(|_| {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (x >> 24) as u8
        })
        .collect();
    fs::create_dir_all(d.join("n")).unwrap();
    fs::write(d.join("n/noise"), &noise).unwrap();
    let v = lines(&d, &["-q", "-S", "128K!", "-o", "v.aqr", "n"], 0);
    let made = v[0]["volumes"].as_array().unwrap();
    assert!(made.len() >= 3, "{}", v[0]);
    fs::remove_file(d.join(made.last().unwrap()["path"].as_str().unwrap())).unwrap();
    let i = lines(&d, &["-d", "-q", "-o", "vout", made[0]["path"].as_str().unwrap()], 7);
    // (a line each volume applied, the last telling the file incomplete)
    assert_eq!(i.len(), made.len(), "{i:?}");
    let last = &i[made.len() - 2];
    assert_eq!(last["inputs"][0], made[made.len() - 2]["path"]);
    assert_eq!(last["incomplete"][0]["path"].as_str(), Some("noise"), "{last}");
    assert!(last["incomplete"][0]["remaining"].as_u64().is_some_and(|n| n > 0));
    assert_eq!(i[made.len() - 1]["exit"], 7);
    // (not with standard output, which the archive would be written to)
    let (_, code) = run(&d, &["-q", "--json", "-o", "-", "t"]);
    assert_eq!(code, 2);
    fs::remove_dir_all(&d).unwrap();
}
