//! The conformance suite (`conformance/`) as aqr has to take it: check.py checks the cases
//! against aqr in CI, where a resource failure is allowed of any case, so what the cases require
//! of a decoder is checked here instead.

use sha2::{Digest, Sha512_256};

/// The text of each case (`conformance/cases/*.edn`), with its file name.
fn cases() -> Vec<(String, String)> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/cases");
    let mut out: Vec<(String, String)> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "edn"))
        .map(|p| (p.file_name().unwrap().to_string_lossy().into_owned(), std::fs::read_to_string(&p).unwrap()))
        .collect();
    out.sort();
    out
}

/// The strings of `text` between each `open` and the next `close` after it.
fn between<'a>(text: &'a str, open: &str, close: &str) -> Vec<&'a str> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find(open) {
        rest = &rest[at + open.len()..];
        let end = rest.find(close).expect("closed");
        out.push(&rest[..end]);
        rest = &rest[end..];
    }
    out
}

/// Every registered module or dictionary a case requires (`"requires"`, by its hash) is one that
/// aqr knows (a dictionary of `cases/data/dictionaries`), and every module file such a case gives
/// in full is one of them: a module rebuilt into other bytes (a new hash) leaves the cases naming
/// the old one passing as resource failures, which test nothing (bcj-delta@1 after 8517e676).
#[test]
fn required_modules_known() {
    let mut known: Vec<String> = aqr_modules::KNOWN.iter().map(|k| hex(&k.sha512_256)).collect();
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/cases");
    // (and the dictionaries of cases/data/dictionaries, as --dictionary-registry knows them: one
    // starting with the Zstandard dictionary magic both ways)
    for e in std::fs::read_dir(dir.join("data/dictionaries")).unwrap() {
        let d = std::fs::read(e.unwrap().path()).unwrap();
        if d.starts_with(&0xEC30A437u32.to_le_bytes()) {
            known.push(hex(&Sha512_256::digest(&d[8..])));
        }
        known.push(hex(&Sha512_256::digest(&d)));
    }
    let mut wrong = Vec::new();
    let mut seen = 0;
    for (name, text) in cases() {
        let Some(list) = between(&text, "\"requires\": [", "]").into_iter().next() else { continue };
        let required: Vec<&str> = between(list, "h'", "'");
        for h in &required {
            seen += 1;
            if !known.iter().any(|k| k == h) {
                wrong.push(format!("{name}: {h} not known"));
            }
        }
        for path in between(&text, "80003(\"", "\")").into_iter().filter(|p| p.ends_with(".wasm")) {
            let h = hex(&Sha512_256::digest(std::fs::read(dir.join(path)).unwrap()));
            if !required.contains(&h.as_str()) {
                wrong.push(format!("{name}: {path} is {h}, not a module it requires"));
            }
        }
    }
    assert!(seen > 0, "no case requires a module");
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}
