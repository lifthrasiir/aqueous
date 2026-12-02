//! What aqr-win, its shell extension (aqr-win-shell) and aqr-mount agree on: the classes the
//! one registers and the other serves ([`clsid`]), the verbs taking many paths and the classes
//! that take them as a drop, the archives' extensions, times as Windows tells them
//! ([`filetime`]) and the mounts' controls ([`mount_pipe`]). Of no Windows API: any platform
//! builds it.

/// The CLSIDs (as numbers) of the classes that aqr-win registers and aqr-win-shell (or aqr-win
/// itself) serves. Never change one: those registered would go to nothing.
pub mod clsid {
    /// The archives browsed, a COM local server of aqr-win's (`aqr-win --serve`), which
    /// aqr-win-shell's folders ask.
    pub const SERVER: u128 = 0xc6b7e992_0338_4d02_8f5f_1bbd5a9fbab9;
    /// The folders of archives (aqr-win-shell's `folder`).
    pub const FOLDER: u128 = 0xf76e4146_e32e_4811_a0de_465ae547da1d;
    /// The Versions tab of an archive file's Properties (aqr-win-shell's `history`).
    pub const VERSIONS_PAGE: u128 = 0x54394c15_6f9d_4015_9d6c_5805da234236;
    /// The archive files' drop handler (aqr-win-shell's `drop`).
    pub const DROP_HANDLER: u128 = 0x6a3e2f84_1c5d_4b7a_9e08_d2f4c6b1a937;
    /// The menu "Aqueous" (aqr-win-shell's `more`).
    pub const MENU: u128 = 0x5b17e3a9_d64c_4f20_8e71_a92c0b6d4f38;
    /// "Eject", of the drives mounted (aqr-win-shell's `mount`).
    pub const EJECT_COMMAND: u128 = 0x2e94c7a6_5f1b_4d38_a0c2_b7d6e18f4b93;
}

/// The verbs taking many paths, each a class of aqr-win's of its own (`aqr-win --drop VERB`, a
/// COM local server: its `drop`), on which the paths chosen are dropped at once: its CLSID is
/// [`DROP_BASE`] with its index in the last byte. Never reorder (the CLSIDs registered would go
/// to other verbs); add at the end.
pub const DROP_VERBS: [&str; 8] = [
    "compress",
    "compress-passphrase",
    "compress-zip",
    "compress-7z",
    "compress-options",
    "extract",
    "test",
    "extract-to",
];

/// The CLSID of the verbs' classes, the last byte the verb's index.
pub const DROP_BASE: u128 = 0x88c8460e_ca88_454d_b38c_3b192ee4e700;

/// The CLSID of `verb`'s class (as a number), where it is one of [`DROP_VERBS`].
pub fn drop_class(verb: &str) -> Option<u128> {
    DROP_VERBS.iter().position(|&v| v == verb).map(|i| DROP_BASE | i as u128)
}

/// The extensions of the archives Aqueous opens (its own first), as Explorer tells a file's type
/// by its last: aqr-win registers a class of each.
pub const ARCHIVES: [&str; 15] =
    ["aqr", "zip", "7z", "rar", "alz", "egg", "tar", "tgz", "tbz2", "txz", "gz", "bz2", "xz", "lzma", "zst"];

/// Whether `path` is of an archive by its extension ([`ARCHIVES`], in any case).
pub fn is_archive(path: &std::path::Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| ARCHIVES.iter().any(|a| a.eq_ignore_ascii_case(e)))
}

/// Whether `path` is of an Aqueous archive (`.aqr`, in any case): of journal points.
pub fn is_aqueous(path: &std::path::Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("aqr"))
}

/// 1970-01-01 as a `FILETIME` (100 ns since 1601).
pub const UNIX_EPOCH: i64 = 11_644_473_600 * 10_000_000;

/// The time `ns` nanoseconds after 1970-01-01 as a `FILETIME` (100 ns since 1601): 0 where it is
/// before 1601, the last there is after.
pub fn filetime_ns(ns: i128) -> i64 {
    (UNIX_EPOCH as i128 + ns.div_euclid(100)).clamp(0, i64::MAX as i128) as i64
}

/// A time as `aqr --ipc` tells it (`[seconds, nanoseconds]` since 1970-01-01) as a `FILETIME`
/// ([`filetime_ns`]); `None` where it is not one.
pub fn filetime(v: &serde_json::Value) -> Option<i64> {
    let (s, n) = (v[0].as_i64()?, v[1].as_u64()?);
    Some(filetime_ns(s as i128 * 1_000_000_000 + n as i128))
}

/// The pipe of the control of the mount at `mount_point` (aqr-mount's): `Q:` (any case) of
/// `\\.\pipe\Aqueous.Mount.Q`, a directory of `Aqueous.Mount.dir-` and an FNV-1a hash of its
/// path lowercased.
pub fn mount_pipe(mount_point: &str) -> String {
    let b = mount_point.as_bytes();
    if b.len() == 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        return format!(r"\\.\pipe\Aqueous.Mount.{}", (b[0] as char).to_ascii_uppercase());
    }
    let h = mount_point
        .to_lowercase()
        .bytes()
        .fold(0xcbf29ce484222325u64, |h, c| (h ^ c as u64).wrapping_mul(0x100000001b3));
    format!(r"\\.\pipe\Aqueous.Mount.dir-{h:016x}")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn filetimes() {
        assert_eq!(filetime(&json!([0, 0])), Some(UNIX_EPOCH));
        // (2001-09-09T01:46:40.0000001Z)
        assert_eq!(filetime(&json!([1_000_000_000, 199])), Some(UNIX_EPOCH + 10_000_000_000_000_001));
        // (before 1970: the nanoseconds still after the seconds)
        assert_eq!(filetime(&json!([-1, 500_000_000])), Some(UNIX_EPOCH - 5_000_000));
        assert_eq!(filetime_ns(-1), UNIX_EPOCH - 1);
        assert_eq!(filetime(&json!([-11_644_473_601i64, 0])), Some(0));
        assert_eq!(filetime(&json!([i64::MAX, 0])), Some(i64::MAX));
        assert_eq!(filetime(&json!([1])), None);
        assert_eq!(filetime(&json!(null)), None);
    }

    #[test]
    fn mount_pipes() {
        assert_eq!(mount_pipe("q:"), r"\\.\pipe\Aqueous.Mount.Q");
        assert_eq!(mount_pipe(r"C:\M"), mount_pipe(r"c:\m"));
        assert_eq!(mount_pipe(""), r"\\.\pipe\Aqueous.Mount.dir-cbf29ce484222325");
    }
}
