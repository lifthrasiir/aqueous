//! The emulation's channels are reclaimed as the application ends (own process: it counts the
//! channels of the whole process).
#![cfg(feature = "alloc")]

use aqr_api::emu::{apply, test_channels_held};
use aqr_api::{chan, task};

aqr_api::entry! {
    // two channels made and given to a gang, one of them used
    whole fn made(params_len, in0_len, size) {
        let (tx, rx) = chan::channel(1);
        let _other = chan::channel(1);
        let f = |_: usize, _: &mut Vec<u8>| {
            tx.send(b"a");
            tx.close();
        };
        let _t = unsafe { task::spawn_gang(0, 1, &f) };
        rx.recv();
    }
}

aqr_api::entry! {
    // a channel made and never given to a gang: the application fails
    whole fn never_given(params_len, in0_len, size) {
        let _c = chan::channel(1);
    }
}

#[test]
fn channels_are_reclaimed() {
    for _ in 0..3 {
        apply(&made::ENTRY, &[b""], &[], b"", &[0]).unwrap();
        assert_eq!(test_channels_held(), 0);
    }
    assert!(apply(&never_given::ENTRY, &[b""], &[], b"", &[0]).is_err());
    assert_eq!(test_channels_held(), 0);
}
