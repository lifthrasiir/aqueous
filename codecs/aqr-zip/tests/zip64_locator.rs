use aqr_zip::zip::{END, LOCATOR, find_end};

/// A zip64 locator whose offset of the end record is near `u64::MAX` is not a place to look.
#[test]
fn locator_offset_out_of_range() {
    for at in [u64::MAX, u64::MAX - 3, u64::MAX - 55, u64::MAX - 56] {
        let mut d = vec![0u8; 60];
        d.extend_from_slice(&LOCATOR);
        d.extend_from_slice(&[0; 4]);
        d.extend_from_slice(&at.to_le_bytes());
        d.extend_from_slice(&[0; 4]);
        d.extend_from_slice(&END);
        d.extend_from_slice(&[0; 18]);
        assert_eq!(find_end(&d), Some((80, 80..80, 102..102)), "{at}");
    }
}

/// The archive's comment is where the chosen end record says, as far as the bytes go.
#[test]
fn end_comment_range() {
    let record = |len: u16, comment: &[u8]| {
        let mut d = END.to_vec();
        d.extend_from_slice(&[0; 16]);
        d.extend_from_slice(&len.to_le_bytes());
        d.extend_from_slice(comment);
        d
    };
    for (len, comment, want) in [(2, &b"hi"[..], 22..24), (2, b"hi+more", 22..24), (9, b"hi", 22..24), (0, b"", 22..22)]
    {
        let d = record(len, comment);
        assert_eq!(find_end(&d).map(|e| e.2), Some(want), "{len} {comment:?}");
    }
}
