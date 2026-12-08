//! Files read and written at offsets, whole or as an error, on every platform.

use std::fs::File;
use std::io;
use std::path::Path;

/// `d` written to `f` at offset `at`.
pub fn write_all_at(f: &File, d: &[u8], at: u64) -> io::Result<()> {
    #[cfg(unix)]
    return std::os::unix::fs::FileExt::write_all_at(f, d, at);
    #[cfg(windows)]
    {
        let (mut at, mut d) = (at, d);
        while !d.is_empty() {
            match std::os::windows::fs::FileExt::seek_write(f, d, at)? {
                0 => return Err(io::ErrorKind::WriteZero.into()),
                n => (at, d) = (at + n as u64, &d[n..]),
            }
        }
        Ok(())
    }
}

/// `d` filled from `f` at offset `at`; `UnexpectedEof` if the file ends first.
pub fn read_exact_at(f: &File, d: &mut [u8], at: u64) -> io::Result<()> {
    #[cfg(unix)]
    return std::os::unix::fs::FileExt::read_exact_at(f, d, at);
    #[cfg(windows)]
    {
        let (mut at, mut d) = (at, d);
        while !d.is_empty() {
            match std::os::windows::fs::FileExt::seek_read(f, d, at)? {
                0 => return Err(io::ErrorKind::UnexpectedEof.into()),
                n => (at, d) = (at + n as u64, &mut d[n..]),
            }
        }
        Ok(())
    }
}

/// A file of its own in the system's temporary directory, made as `{prefix}-{pid}-{n}` and
/// nameless at once ([`nameless`]), gone once closed. On Unix it is of the owner alone while it
/// has a name: the directory is shared, and what is put there may be an encrypted archive's
/// payload decrypted.
pub fn temp_file(prefix: &str) -> io::Result<File> {
    use std::sync::atomic::{AtomicU64, Ordering};
    let o = temp_options();
    loop {
        static MADE: AtomicU64 = AtomicU64::new(0);
        let n = MADE.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("{prefix}-{}-{n}", std::process::id()));
        match o.open(&path) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            r => {
                let f = r?;
                nameless(&f, &path)?;
                return Ok(f);
            }
        }
    }
}

/// How a temporary file is made, to be made [`nameless`] then: new, to read and write; on Windows
/// deleted on close, shared to read, write and delete, hidden (from Explorer) and not indexed
/// (Windows Search would read it) where it keeps its name; on Unix of the owner alone.
pub fn temp_options() -> std::fs::OpenOptions {
    let mut o = std::fs::OpenOptions::new();
    o.read(true).write(true).create_new(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // GENERIC_READ | GENERIC_WRITE | DELETE (to be deleted by its handle);
        // FILE_FLAG_DELETE_ON_CLOSE; FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_NOT_CONTENT_INDEXED
        o.access_mode(0x8000_0000 | 0x4000_0000 | 0x0001_0000)
            .custom_flags(0x0400_0000)
            .share_mode(7)
            .attributes(0x2 | 0x2000);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    o
}

/// File `f`, just made at `path` by [`temp_options`], made nameless, gone once closed however the
/// process ends: unlinked on Unix; on Windows deleted at once with POSIX semantics (its name
/// free, the file there while its handles are). Where the file system or the system does not
/// do that (FAT, Windows before 10 1709, some shares), it keeps its name, hidden, until it is
/// closed, and is deleted then. Whether it is nameless.
pub fn nameless(f: &File, path: &Path) -> io::Result<bool> {
    #[cfg(unix)]
    {
        _ = f;
        std::fs::remove_file(path).map(|()| true)
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
        _ = path;
        // (of Vista; the class FileDispositionInfoEx is of 10 1709, refused before as a parameter
        // not valid, as it is by file systems that do not delete so)
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn ReOpenFile(h: *mut std::ffi::c_void, access: u32, share: u32, flags: u32) -> *mut std::ffi::c_void;
            fn SetFileInformationByHandle(h: *mut std::ffi::c_void, class: i32, info: *const u32, size: u32) -> i32;
        }
        const FILE_DISPOSITION_INFO_EX: i32 = 21;
        // the file deleted with POSIX semantics as the handle setting it is closed (whatever
        // others are open): a handle of its own for that, `f`'s left open (of the file, not of its
        // path: nothing else put in its place meanwhile is deleted)
        // SAFETY: a handle of `f`'s; DELETE, shared to read, write and delete
        let h = unsafe { ReOpenFile(f.as_raw_handle(), 0x0001_0000, 7, 0) };
        if h.is_null() || h as isize == -1 {
            return Ok(false);
        }
        // SAFETY: a handle just opened, of this alone
        let h = unsafe { OwnedHandle::from_raw_handle(h) };
        // FILE_DISPOSITION_FLAG_DELETE | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS
        let flags: u32 = 0x1 | 0x2;
        // SAFETY: a handle open, and the structure (a u32 of flags) as long as told
        let set = unsafe { SetFileInformationByHandle(h.as_raw_handle(), FILE_DISPOSITION_INFO_EX, &flags, 4) };
        drop(h);
        Ok(set != 0)
    }
    #[cfg(not(any(unix, windows)))]
    {
        _ = (f, path);
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn written_and_read_at_offsets() {
        let path = std::env::temp_dir().join(format!("aqr-common-fsio-{}", std::process::id()));
        let f = File::options().read(true).write(true).create(true).truncate(true).open(&path).unwrap();
        write_all_at(&f, b"world", 6).unwrap();
        write_all_at(&f, b"hello", 0).unwrap();
        let mut d = [0u8; 11];
        read_exact_at(&f, &mut d, 0).unwrap();
        assert_eq!(&d[..5], b"hello");
        assert_eq!(&d[6..], b"world");
        let mut d = [0u8; 5];
        read_exact_at(&f, &mut d, 6).unwrap();
        assert_eq!(&d, b"world");
        let e = read_exact_at(&f, &mut [0u8; 4], 9).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::UnexpectedEof);
        drop(f);
        std::fs::remove_file(&path).unwrap();
    }

    /// A temporary file has no name while it is open (Windows: from 10 1709, on NTFS; before,
    /// hidden until it is closed), is read and written all the same, and is gone once closed.
    #[test]
    fn temp_file_nameless() {
        let prefix = format!("aqr-common-nameless-{}", std::process::id());
        let mut f = temp_file(&prefix).unwrap();
        let named = || {
            std::fs::read_dir(std::env::temp_dir())
                .unwrap()
                .filter_map(|e| e.ok())
                .any(|e| e.file_name().to_string_lossy().starts_with(&prefix))
        };
        // (where the system makes files so: as a probe is)
        let probe = std::env::temp_dir().join(format!("{prefix}-probe"));
        let p = temp_options().open(&probe).unwrap();
        let gone = nameless(&p, &probe).unwrap();
        drop(p);
        assert_eq!(named(), !gone);
        io::Write::write_all(&mut f, b"hello").unwrap();
        let mut d = [0u8; 5];
        read_exact_at(&f, &mut d, 0).unwrap();
        assert_eq!(&d, b"hello");
        f.set_len(1 << 20).unwrap();
        assert_eq!(f.metadata().unwrap().len(), 1 << 20);
        drop(f);
        assert!(!named());
    }
}
