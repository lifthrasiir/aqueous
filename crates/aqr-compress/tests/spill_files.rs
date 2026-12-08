//! The files of a spill ([`aqr_compress::spill::Spill`]). (A test binary of its own: it counts
//! the files the process has open.)

use aqr_compress::spill::Spill;
use aqr_formula::store::Store;

/// How many files of segments are open: the unlinked files the process has open (Unix); the
/// handles the process has open (Windows, where they are nameless, or hidden until closed: the
/// test is the process's alone, and its other handles stay as they are).
#[cfg(unix)]
fn open_files() -> usize {
    use std::os::unix::fs::MetadataExt;
    let fds = std::fs::read_dir("/dev/fd").unwrap();
    let paths: Vec<_> = fds.filter_map(|e| e.ok()).map(|e| e.path()).collect();
    paths.iter().filter_map(|p| std::fs::metadata(p).ok()).filter(|m| m.nlink() == 0).count()
}

#[cfg(windows)]
fn open_files() -> usize {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut std::ffi::c_void;
        fn GetProcessHandleCount(p: *mut std::ffi::c_void, n: *mut u32) -> i32;
    }
    let mut n = 0;
    // SAFETY: the process's pseudo handle, and a count to fill
    assert!(unsafe { GetProcessHandleCount(GetCurrentProcess(), &mut n) } != 0);
    n as usize
}

/// The files of a spill are closed once its regions are dropped, the spill still kept.
#[test]
fn dropped_regions_freed() {
    const SEGMENT: usize = 256 << 20;
    let dir = std::env::temp_dir().join(format!("aqr-spill-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let before = open_files();
    let spill = Spill::create(&dir.join(".out")).unwrap();
    let regions: Vec<_> = (0..3)
        .map(|_| {
            let mut w = spill.writer(SEGMENT).unwrap();
            assert!(w.write(&[1]));
            w.finish()
        })
        .collect();
    let made = open_files();
    assert!(made >= before + 3, "{before} -> {made}");
    drop(regions);
    let after = open_files();
    assert!(after <= before, "{before} -> {made} -> {after}: still open");
    drop(spill);
    assert!(std::fs::read_dir(&dir).unwrap().next().is_none());
    std::fs::remove_dir(&dir).unwrap();
}
