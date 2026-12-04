//! The dictionaries and modules known from directories (`--dictionary-registry`,
//! `--module-registry`), beside the modules this program carries: each file of such a directory
//! known by the SHA-512/256 hash of its bytes, as a shorthand block names it (spec/shorthand.bs,
//! "Shorthand blocks").
//!
//! A dictionary file is a dictionary's decoded data, a raw content dictionary; one starting with
//! the Zstandard dictionary `Magic_Number` is also known as a dictionary with entropy tables, of
//! the bytes after its `Magic_Number` and `Dictionary_ID` (as `zstd --train` makes it).

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use sha2::Digest;

/// The Zstandard dictionary `Magic_Number` (RFC 8878, section 5), as its bytes.
const DICT_MAGIC: [u8; 4] = 0xEC30A437u32.to_le_bytes();

#[derive(Default)]
struct Registry {
    /// By hash, whether it has entropy tables and its decoded data.
    dictionaries: HashMap<[u8; 32], (bool, Vec<u8>)>,
    modules: HashMap<[u8; 32], Vec<u8>>,
}

static REGISTRY: OnceLock<Registry> = OnceLock::new();

fn hash(d: &[u8]) -> [u8; 32] {
    sha2::Sha512_256::digest(d).into()
}

/// The files of directory `dir` (not those of its subdirectories), by name.
fn files(dir: &Path, option: &str) -> Result<Vec<Vec<u8>>, String> {
    let fail = |e: std::io::Error| format!("{option} {}: {e}", dir.display());
    let mut paths: Vec<PathBuf> = Vec::new();
    for e in fs::read_dir(dir).map_err(fail)? {
        let p = e.map_err(fail)?.path();
        if p.is_file() {
            paths.push(p);
        }
    }
    paths.sort();
    paths.iter().map(|p| fs::read(p).map_err(|e| format!("{option} {}: {e}", p.display()))).collect()
}

/// Known from now on: the dictionaries of directories `dictionaries` and the modules of
/// `modules`. Once only.
pub(crate) fn set(dictionaries: &[PathBuf], modules: &[PathBuf]) -> Result<(), String> {
    let mut r = Registry::default();
    for dir in dictionaries {
        for d in files(dir, "--dictionary-registry")? {
            if let Some(tables) = d.strip_prefix(&DICT_MAGIC).and_then(|t| t.get(4..)) {
                r.dictionaries.insert(hash(tables), (true, tables.to_vec()));
            }
            r.dictionaries.insert(hash(&d), (false, d));
        }
    }
    for dir in modules {
        for m in files(dir, "--module-registry")? {
            r.modules.insert(hash(&m), m);
        }
    }
    _ = REGISTRY.set(r);
    Ok(())
}

/// The known dictionary of `hash`: whether it has entropy tables, and its decoded data.
pub(crate) fn dictionary(hash: &[u8; 32]) -> Option<(bool, Vec<u8>)> {
    REGISTRY.get()?.dictionaries.get(hash).cloned()
}

/// The module of `hash` known from a directory: its Wasm module.
pub(crate) fn module(hash: &[u8; 32]) -> Option<Vec<u8>> {
    REGISTRY.get()?.modules.get(hash).cloned()
}

/// Runs no module, as [`aqr_archive::NoModules`], but knows the dictionaries and modules of the
/// registry: for an archive's blocks read without decoding (listing, the journal).
pub(crate) struct NoModules;

impl aqr_archive::Runner for NoModules {
    fn load(&self, wasm: &[u8]) -> aqr_archive::Decoded<Box<dyn aqr_archive::Loaded + '_>> {
        aqr_archive::NoModules.load(wasm)
    }

    fn registered(&self, hash: &[u8; 32]) -> aqr_archive::Decoded<Vec<u8>> {
        module(hash).map_or_else(|| aqr_archive::NoModules.registered(hash), Ok)
    }

    fn dictionary(&self, hash: &[u8; 32]) -> aqr_archive::Decoded<(bool, Vec<u8>)> {
        dictionary(hash).map_or_else(|| aqr_archive::NoModules.dictionary(hash), Ok)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_ways_of_a_zstd_dictionary() {
        let d = std::env::temp_dir().join(format!("aqr-registry-{}", std::process::id()));
        _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("sub")).unwrap();
        let zdict = [&DICT_MAGIC[..], &[1, 2, 3, 4], b"tables and content"].concat();
        fs::write(d.join("z"), &zdict).unwrap();
        fs::write(d.join("raw"), b"raw content").unwrap();
        fs::write(d.join("sub/no"), b"not read").unwrap();
        set(std::slice::from_ref(&d), &[]).unwrap();
        assert_eq!(dictionary(&hash(b"tables and content")), Some((true, b"tables and content".to_vec())));
        assert_eq!(dictionary(&hash(&zdict)), Some((false, zdict.clone())));
        assert_eq!(dictionary(&hash(b"raw content")), Some((false, b"raw content".to_vec())));
        assert_eq!(dictionary(&hash(b"not read")), None);
        assert_eq!(module(&hash(b"raw content")), None);
        fs::remove_dir_all(&d).unwrap();
    }
}
