use super::*;

/// The bytes of a metadata block are within those [`entry_len`] tells of its entries: of
/// entries of each kind, extras and forks, at the widest offsets.
#[test]
fn entry_len_bounds() {
    let t = Time::new(1_700_000_000, 123_456_789);
    let rich = Extra {
        crtime: Some(t),
        ctime: Some(t),
        mtime: Some(t),
        atime: Some(t),
        comment: Some(b"a comment"[..].into()),
        link_group: Some(-(1 << 40)),
        remaining_size: Some(u64::MAX),
        xattrs: vec![(b"user.a"[..].into(), vec![1; 300].into())],
        win_attrs: Some(0x20),
        mode: Some(0o100644),
        uid: Some(u64::MAX),
        gid: Some(501),
        uname: Some(b"someone"[..].into()),
        gname: Some(b"staff"[..].into()),
        mac_flags: Some(0x40),
        zip_extras: vec![(0x5455, vec![3; 9].into())],
        ..Extra::default()
    };
    let mut entries = vec![Entry { parent: None, name: b"d".to_vec(), node: EntryNode::Dir, extra: rich.clone() }];
    let file = |c, extra: Extra| Entry {
        parent: Some(0),
        name: format!("f{c}").into_bytes(),
        node: EntryNode::File(c),
        extra,
    };
    entries.push(file(0, Extra { forks: vec![(b"fork".to_vec(), 1)], ..rich.clone() }));
    entries.push(file(2, Extra::default()));
    entries.push(Entry { parent: None, name: b"l".to_vec(), node: EntryNode::Link(b"d/f0".to_vec()), extra: rich });
    let dev = EntryNode::Device { block: false, major: u64::MAX, minor: u64::MAX };
    entries.push(Entry { parent: Some(0), name: b"dev".to_vec(), node: dev, extra: Extra::default() });
    let tree = Tree { root: Extra::default(), entries };
    let far = 1usize << 40;
    let p = FileParam { leaf: 0, output: u64::MAX >> 1, size: u64::MAX >> 1, dictionary: Some(0) };
    let m = metadata(&tree, far, 0, Status::None, &[], &ArchiveExtra::default(), &[], &[], &[far - 1], &[p; 3]);
    let bound: usize = tree.entries.iter().map(entry_len).sum();
    // (the counts and the rest within what is told of the entries at their widest)
    assert!(m.len() <= bound, "{} > {bound}", m.len());
}

/// Items gone over by their heads ([`skip`]) end where those read do, and are bad where
/// their heads are.
#[test]
fn nested_keys_read_once() {
    // (maps whose keys are maps and chains of tags, nested: fuzz/sfx found its reading take
    // minutes, each level reading again all that is under it, as keys are compared)
    let d = include_bytes!("../../testdata/cbor-nested-keys.bin");
    let r = aqr_testkit::within(std::time::Duration::from_secs(10), || whole_item(d).map(drop));
    assert!(r.is_ok(), "{r:?}");
}

#[test]
fn skipped_as_read() {
    let good: [&[u8]; 9] = [
        &[0xa2, 0x00, 0x01, 0x05, 0xf6],
        &[0xbf, 0x01, 0x9f, 0x02, 0x03, 0xff, 0xff],
        &[0x7f, 0x61, b'a', 0x62, b'b', b'c', 0xff],
        &[0x5f, 0x41, 0x00, 0xff],
        &[0xc1, 0x1a, 0, 0, 0, 1],
        &[0xfa, 0, 0, 0, 0],
        &[0x83, 0x18, 0xff, 0x38, 0x00, 0xf8, 0x20],
        &[0x82, 0xa1, 0x00, 0x80, 0xf5],
        &[0x3b, 0, 0, 0, 0, 0, 0, 0, 1],
    ];
    for d in good {
        let (mut a, mut b) = ([d, &[0xf6]].concat(), 0);
        let mut c = 0;
        item(&a, &mut b, 1).unwrap();
        skip(&a, &mut c, 1).unwrap();
        assert_eq!((b, c), (d.len(), d.len()), "{d:x?}");
        a.truncate(d.len() - 1);
        assert!(skip(&a, &mut 0, 1).is_err(), "{d:x?} cut short");
    }
    // (a pair of an indefinite map cut by a break, chunks of another type, a simple value of
    // two bytes below 32, a reserved head)
    for d in [&[0xbf, 0x00, 0xff][..], &[0x7f, 0x41, 0x00, 0xff], &[0xf8, 0x10], &[0x1c]] {
        assert!(skip(d, &mut 0, 1).is_err() && item(d, &mut 0, 1).is_err(), "{d:x?}");
    }
}

#[test]
fn wtf8_names() {
    assert!(wtf8("añ日🦀".as_bytes()));
    // a lone surrogate, but not a pair of them
    assert!(wtf8(&[0xed, 0xa0, 0x80]));
    assert!(!wtf8(&[0xed, 0xa0, 0x80, 0xed, 0xb0, 0x80]));
    assert!(!wtf8(&[0xc0, 0x80]) && !wtf8(&[0xff]) && !wtf8(&[0xe2, 0x82]));
    assert_eq!(name_from(b"a\xffb"), b"\xc1a\xffb");
    assert_eq!(name_bytes(b"\xc1a\xffb"), (&b"a\xffb"[..], true));
    assert!(
        !valid_name(b"..")
            && !valid_name(b"a/b")
            && !valid_name(b"")
            && !valid_name(b"\xc1..")
            && valid_name(b"\xc1\xff")
    );
}

#[test]
fn times_of_zones_and_units() {
    let read = |d: &[u8]| -> Option<Time> {
        let mut at = 0;
        let c = item(d, &mut at, 0).unwrap();
        assert_eq!(at, d.len());
        time(&c)
    };
    let day = Time { unit: DAY, ..Time::new(86400 * 3, 0) };
    let cases: [(&[u8], Option<Time>); 7] = [
        // 100(3): a date
        (&[0xd8, 100, 0x03], Some(day)),
        // [100(3)]: a local date
        (&[0x81, 0xd8, 100, 0x03], Some(Time { zone: Zone::Local, ..day })),
        // [121(5), 36]: a point in time recorded at UTC+9, of 2 seconds
        (
            &[0x82, 0xd8, 121, 0x05, 0x18, 36],
            Some(Time { zone: Zone::Offset(36), unit: 2_000_000_000, ..Time::new(10, 0) }),
        ),
        // [7, -48]: of seconds, at UTC-12
        (&[0x82, 0x07, 0x38, 47], Some(Time { zone: Zone::Offset(-48), unit: 1_000_000_000, ..Time::new(7, 0) })),
        // [100(3), 4]: a date has no offset; nor is 57 one
        (&[0x82, 0xd8, 100, 0x03, 0x04], None),
        (&[0x82, 0x07, 0x18, 57], None),
        // 18446744073709551615(5): a tag of no time, not the seconds of an untagged one
        (&[0xdb, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x05], None),
    ];
    for (d, want) in cases {
        assert_eq!(read(d), want, "{d:02x?}");
        if let Some(t) = want {
            let mut out = Vec::new();
            time_of(&mut out, t);
            assert_eq!(out, d, "{t:?}");
        }
    }
    assert_eq!(Time::new(0, 0).civil(), (1970, 1, 1, 0, 0, 0));
    assert_eq!(Time::new(951_825_599, 0).civil(), (2000, 2, 29, 11, 59, 59));
    assert_eq!(Time { zone: Zone::Offset(-4), ..Time::new(0, 0) }.civil(), (1969, 12, 31, 23, 0, 0));
    assert_eq!(Time::new(-62_135_596_801, 0).civil(), (0, 12, 31, 23, 59, 59));
    // (the extremes neither panic nor wrap)
    for secs in [i64::MIN, i64::MIN + 1, i64::MAX - 1, i64::MAX] {
        for zone in [Zone::Utc, Zone::Offset(127), Zone::Offset(-128), Zone::Local] {
            let (y, ..) = Time { zone, ..Time::new(secs, 0) }.civil();
            assert_eq!(y.signum(), secs.signum(), "{secs} {zone:?}");
        }
    }
    let x = Extra { mtime: Some(Time { zone: Zone::Local, ..day }), atime: Some(day), ..Extra::default() };
    assert_eq!(*x.instants(), Extra { atime: Some(day), ..Extra::default() });
}

/// Times beyond what `SystemTime` holds saturate to its ends, and the ones within it are
/// kept (nanoseconds forward in time; on Windows, of 100 ns intervals, what is finer goes
/// toward the past, whatever the sign of the seconds).
#[test]
fn to_system_time_saturates() {
    use std::time::{Duration, UNIX_EPOCH};
    let (lo, hi) = (Time::new(i64::MIN, 0).to_system_time(), Time::new(i64::MAX, 999_999_999).to_system_time());
    assert!(lo < UNIX_EPOCH && hi > UNIX_EPOCH);
    assert!(Time::new(i64::MIN, 999_999_999).to_system_time() >= lo);
    assert!(Time::new(i64::MIN + 1, 0).to_system_time() >= lo);
    assert!(Time::new(i64::MAX - 1, 0).to_system_time() <= hi);
    assert_eq!(Time::new(0, 0).to_system_time(), UNIX_EPOCH);
    assert_eq!(Time::new(5, 7).to_system_time(), UNIX_EPOCH + Duration::new(5, 7));
    // (not `UNIX_EPOCH - Duration::new(4, 999_999_993)`, which Windows takes toward the epoch)
    assert_eq!(Time::new(-5, 7).to_system_time(), UNIX_EPOCH - Duration::from_secs(5) + Duration::from_nanos(7));
    assert_eq!(Time::new(1_700_000_000, 0).to_system_time(), UNIX_EPOCH + Duration::from_secs(1_700_000_000));
}

/// Extension keys (spec, "Extension keys") read as they are encoded, an indefinite text key
/// and a value of nested and indefinite items among them, and written again as read; a value
/// not one data item, a key twice or not UTF-8, not written.
#[test]
fn extension_keys() {
    // {-3: 5, "org.example.a": [_ 1, {2: h'00'}], (_ "x", "y"): "z"}
    let d = [
        &[0xa1, 0x21, 0x81, 0xa3, 0x22, 0x05, 0x6d][..],
        b"org.example.a",
        &[0x9f, 0x01, 0xa1, 0x02, 0x41, 0x00, 0xff, 0x7f, 0x61, b'x', 0x61, b'y', 0xff, 0x61, b'z'],
    ]
    .concat();
    let (got, _) = extras(&d, 1).unwrap();
    let want: Vec<Extension> = vec![
        (b"org.example.a"[..].into(), [0x9f, 0x01, 0xa1, 0x02, 0x41, 0x00, 0xff][..].into()),
        (b"xy"[..].into(), [0x61, b'z'][..].into()),
    ];
    assert_eq!((got[0].mtime, &got[0].extensions), (Some(Time { unit: 1_000_000_000, ..Time::new(5, 0) }), &want));
    let mut t = Tree { root: got[0].clone(), ..Tree::default() };
    t.entries.push(Entry { parent: None, name: b"a".to_vec(), node: EntryNode::Dir, extra: got[0].clone() });
    assert!(check(&t, 0).is_ok());
    let c = optional(&t, &[0], &|_| unreachable!(), Status::None, &[], &ArchiveExtra::default());
    assert_eq!(extras(&c, 1).unwrap().0, [got[0].clone(), got[0].clone()]);
    // (the indefinite key written as a definite one, the value as it was)
    assert!(c.windows(4).any(|w| w == [0x62, b'x', b'y', 0x61]));
    for bad in [
        vec![(b"k"[..].into(), [0x01, 0x02][..].into())],
        vec![(b"k"[..].into(), [0x82, 0x01][..].into())],
        vec![(b"k"[..].into(), [0x01][..].into()), (b"k"[..].into(), [0x02][..].into())],
        vec![(b"\xff"[..].into(), [0x01][..].into())],
    ] {
        t.entries[0].extra.extensions = bad;
        assert!(check(&t, 0).is_err());
    }
}

/// Comments (archive-wide and of entries) and ZIP extra fields read and written again;
/// archive-wide members merged by key; bad ZIP extra fields not read nor written.
#[test]
fn comments_and_zip_extras() {
    let x = Extra {
        comment: Some(b"\xffnot UTF-8"[..].into()),
        zip_extras: vec![(65535, vec![0; ZIP_EXTRA_MAX][..].into()), (-65536, b"c"[..].into())],
        ..Extra::default()
    };
    let mut t = Tree::default();
    t.entries.push(Entry { parent: None, name: b"a".to_vec(), node: EntryNode::Dir, extra: x.clone() });
    assert!(check(&t, 0).is_ok());
    let archive = ArchiveExtra {
        comment: Some("주석".as_bytes().into()),
        label: Some(b"\xffvol"[..].into()),
        extensions: vec![(b"org.example.k"[..].into(), [0x01][..].into())],
    };
    let c = optional(&t, &[0], &|_| unreachable!(), Status::Complete, &[], &archive);
    let got = extras_given(&c, 1, None).unwrap();
    assert_eq!((&got.0[1], got.3, &got.5), (&x, Status::Complete, &archive));
    // (the archive's comment a text string, the entry's a byte string; the label, not UTF-8, a
    // byte string after segment-status)
    assert_eq!(&c[..3], [0xa5, 0x20, 0x66]);
    let at = c.windows(2).position(|w| w == [0x24, 0x44]).expect("-5: h'ff766f6c'");
    assert_eq!(&c[at + 2..at + 6], b"\xffvol");
    for bad in [(65536, &b""[..]), (-65537, b""), (0, &[0; ZIP_EXTRA_MAX + 1][..])] {
        t.entries[0].extra.zip_extras = vec![(bad.0, bad.1.into())];
        assert!(check(&t, 0).is_err());
    }
    t.entries[0].extra.zip_extras = vec![(1, b""[..].into()), (1, b"x"[..].into())];
    assert!(check(&t, 0).is_err());
    // {-2: [null, {-100: {65536: h''}}]}, {-2: [null, {-100: {1: ""}}]} (a text where bytes
    // are), and {-2: [null, {-100: {1: h''}}]}
    assert!(extras(&[0xa1, 0x21, 0x82, 0xf6, 0xa1, 0x38, 0x63, 0xa1, 0x1a, 0, 1, 0, 0, 0x40], 1).is_err());
    assert!(extras(&[0xa1, 0x21, 0x82, 0xf6, 0xa1, 0x38, 0x63, 0xa1, 0x01, 0x60], 1).is_err());
    assert!(extras(&[0xa1, 0x21, 0x82, 0xf6, 0xa1, 0x38, 0x63, 0xa1, 0x01, 0x40], 1).is_ok());
    let mut a = ArchiveExtra {
        comment: Some(b"a"[..].into()),
        extensions: vec![(b"k"[..].into(), [1][..].into())],
        ..ArchiveExtra::default()
    };
    a.merge(ArchiveExtra {
        comment: None,
        label: Some(b"v"[..].into()),
        extensions: vec![(b"j"[..].into(), [2][..].into()), (b"k"[..].into(), [3][..].into())],
    });
    let want: Vec<Extension> = vec![(b"k"[..].into(), [3][..].into()), (b"j"[..].into(), [2][..].into())];
    assert_eq!((a.comment.as_deref(), a.label.as_deref(), &a.extensions), (Some(&b"a"[..]), Some(&b"v"[..]), &want));
}

#[test]
fn extensible_metadata() {
    let mut t = Tree::default();
    let x = Extra { mtime: Some(Time::new(-5, 7)), mode: Some(0o755), ..Extra::default() };
    let y = Extra { mtime: Some(Time::new(1 << 40, 0)), forks: vec![(b"f".to_vec(), 2)], ..x.clone() };
    for (i, extra) in [Extra::default(), x, y].into_iter().enumerate() {
        let node = EntryNode::File(i);
        t.entries.push(Entry { parent: None, name: vec![b'a' + i as u8], node, extra });
    }
    let order: Vec<usize> = (0..3).collect();
    let c = optional(&t, &order, &|c| [c as u64 * 2, 0, 9], Status::None, &[], &ArchiveExtra::default());
    let (got, forks) = extras(&c, 3).unwrap();
    assert_eq!(got[1..3], [t.entries[0].extra.clone(), t.entries[1].extra.clone()]);
    // (a time beyond 64 bits of nanoseconds of seconds)
    let seconds = Some(Time { unit: 1_000_000_000, ..Time::new(1 << 40, 0) });
    assert_eq!(got[3], Extra { forks: Vec::new(), mtime: seconds, ..t.entries[2].extra.clone() });
    assert_eq!(forks[3], [(b"f".to_vec(), (4, 0, 9))]);
    // (times of nanoseconds as they are)
    assert!(c.windows(2).any(|w| w == [0xd8, 126]));
    let none = Tree { entries: t.entries[..1].to_vec(), ..Tree::default() };
    assert_eq!(optional(&none, &[0], &|_| unreachable!(), Status::None, &[], &ArchiveExtra::default()), b"");
    // segment-status, alone and after entry-extras: true, or a map of what was left out
    assert_eq!(
        optional(&none, &[0], &|_| unreachable!(), Status::Complete, &[], &ArchiveExtra::default()),
        [0xa1, 0x22, 0xf5]
    );
    assert_eq!(extras_given(&[0xa1, 0x22, 0xf5], 1, None).unwrap().3, Status::Complete);
    let both = optional(&t, &order, &|c| [c as u64 * 2, 0, 9], Status::Complete, &[], &ArchiveExtra::default());
    let (again, _, _, status, ..) = extras_given(&both, 3, None).unwrap();
    assert!(status == Status::Complete && again == extras(&c, 3).unwrap().0);
    assert_eq!(extras_given(&c, 3, None).unwrap().3, Status::None);
    assert!(extras_given(&[0xa1, 0x22, 0xf4], 1, None).is_err());
    let left = Status::Incomplete { files: Some(3), bytes: Some(300) };
    let m = optional(&none, &[0], &|_| unreachable!(), left, &[], &ArchiveExtra::default());
    assert_eq!(m, [0xa1, 0x22, 0xa2, 0x00, 0x03, 0x01, 0x19, 0x01, 0x2c]);
    assert_eq!(extras_given(&m, 1, None).unwrap().3, left);
    let bare = Status::Incomplete { files: None, bytes: None };
    assert_eq!(optional(&none, &[0], &|_| unreachable!(), bare, &[], &ArchiveExtra::default()), [0xa1, 0x22, 0xa0]);
    assert_eq!(extras_given(&[0xa1, 0x22, 0xa0], 1, None).unwrap().3, bare);
    // (no other key, nor a count of another kind: A7)
    assert!(extras_given(&[0xa1, 0x22, 0xa2, 0x00, 0x01, 0x05, 0xf6], 1, None).is_err());
    assert!(extras_given(&[0xa1, 0x22, 0xa1, 0x00, 0x20], 1, None).is_err());
    // journal: times to labels, written in the order of the times
    let points = vec![(1_700_000_000_000, "daily".to_string()), (5, String::new())];
    let j = optional(&none, &[0], &|_| unreachable!(), Status::Complete, &points, &ArchiveExtra::default());
    assert_eq!(&j[..5], [0xa2, 0x22, 0xf5, 0x23, 0xa2]);
    let got = extras_given(&j, 1, None).unwrap();
    assert_eq!(
        (got.3, &got.4[..]),
        (Status::Complete, &[(5, String::new()), (1_700_000_000_000, "daily".to_string())][..])
    );
    assert!(extras_given(&[0xa1, 0x23, 0xa2, 0x05, 0x60, 0x05, 0x60], 1, None).is_err());
    assert!(extras_given(&[0xa1, 0x23, 0xa1, 0x20, 0x60], 1, None).is_err());
    assert!(extras_given(&[0xa1, 0x23, 0x80], 1, None).is_err());
    assert!(extras_given(&[0xa1, 0x22, 0xa2, 0x00, 0x01, 0x00, 0x02], 1, None).is_err());
    // other keys, tags and indefinite lengths read
    let other = [0xbf, 0x21, 0x9f, 0xa1, 0x22, 0xd8, 0x79, 0x0a, 0xf6, 0xff, 0x01, 0x5f, 0x41, 0x00, 0xff, 0xff];
    let (got, _) = extras(&other, 2).unwrap();
    assert_eq!(got[0].mtime, Some(Time { unit: 2_000_000_000, ..Time::new(20, 0) }));
    // texts of each kind, and bad ones
    let names = [0xa1, 0x21, 0x81, 0xa1, 0x29, 0xa3, 0x61, b'a', 0x40, 0x41, 0xff, 0x40, 0xd9, 0x01, 0x11];
    let (got, _) = extras(&[&names[..], &[0x43, 0xed, 0xa0, 0x80, 0x40]].concat(), 1).unwrap();
    let want: [Xattr; 3] = [
        (b"a"[..].into(), b""[..].into()),
        (b"\xff"[..].into(), b""[..].into()),
        (b"\xed\xa0\x80"[..].into(), b""[..].into()),
    ];
    assert_eq!(got[0].xattrs, want);
    assert!(extras(&[&names[..], &[0x41, b'a', 0x40]].concat(), 1).is_err());
    assert!(extras(&[0xa1, 0x21, 0x81, 0xa1, 0x38, 0x4f, 0x18, 0x20], 1).is_err());
    assert!(extras(&[0xa2, 0x01, 0x00, 0x01, 0x00], 1).is_err());
    // keys of other contents not duplicates
    assert!(extras(&[0xa2, 0x61, b'a', 0x00, 0x61, b'b', 0x00], 1).is_ok());
    assert!(extras(&[0xa2, 0xf9, 0x3c, 0x00, 0x00, 0xf9, 0x40, 0x00, 0x00], 1).is_ok());
    assert!(extras(&[0xa1, 0x21, 0x83, 0xf6, 0xf6, 0xf6], 1).is_err());
}

#[test]
fn members_as_encoded() {
    // {-1: "c", 5: h'00ff', -2: [null, {-3: 10, -999: [_ 1, 2.5]}]}
    let d = [
        0xa3, 0x20, 0x61, b'c', 0x05, 0x42, 0x00, 0xff, 0x21, 0x82, 0xf6, 0xa2, 0x22, 0x0a, 0x39, 0x03, 0xe6, 0x9f,
        0x01, 0xf9, 0x41, 0x00, 0xff,
    ];
    let (got, _) = extras(&d, 1).unwrap();
    assert_eq!(got[1].mtime, Some(Time { unit: 1_000_000_000, ..Time::new(10, 0) }));
    let (top, entries) = members(&d, 1, None).unwrap();
    let shown = |m: &[Member]| m.iter().map(|m| (m.key, m.value.clone())).collect::<Vec<_>>();
    assert_eq!(shown(&top), [(Some(-1), "\"c\"".into()), (Some(5), "h'00ff'".into())]);
    assert_eq!(top[0].text.as_deref(), Some(&b"c"[..]));
    assert_eq!(entries[0], None);
    let e = entries[1].as_ref().unwrap();
    assert_eq!(shown(e), [(Some(-3), "10".into()), (Some(-999), "[_ 1, 2.5_1]".into())]);
    assert_eq!(
        (entry_key_name(-3), entry_key_name(-999), archive_key_name(-1)),
        (Some("mtime"), None, Some("archive-comment"))
    );
    // strings cut, chunks and other items
    assert_eq!(diagnostic(&[0x45, 1, 2, 3, 4, 5], Some(2)), "h'0102'...<5 bytes>");
    assert_eq!(diagnostic(&[0x7f, 0x61, b'a', 0x61, b'b', 0xff], None), "(_ \"a\", \"b\")");
    assert_eq!(diagnostic(&[0xbf, 0xf4, 0xf5, 0xff], None), "{_ false: true}");
    assert_eq!(diagnostic(&[0xfa, 0x7f, 0xc0, 0, 0], None), "NaN_2");
}

#[test]
fn extensible_metadata_keys() {
    // keys of maps and arrays, and tagged ones, the same as items (of either length)
    let map = |pairs: &[&[u8]]| [&[0xa1u8, 0x01, 0xa0 + pairs.len() as u8 / 2][..], &pairs.concat()].concat();
    let (one, two, two_) = (&[0x82, 0x01, 0x02][..], &[0x82, 0x01, 0x03][..], &[0x9f, 0x01, 0x03, 0xff][..]);
    assert!(extras(&map(&[one, &[0], two, &[0]]), 0).is_ok());
    assert!(extras(&map(&[two, &[0], two_, &[0]]), 0).is_err());
    assert!(extras(&map(&[&[0xc1, 0x01], &[0], &[0xc1, 0x18, 0x01], &[0]]), 0).is_err());
    assert!(extras(&map(&[&[0xc1, 0x01], &[0], &[0xc2, 0x01], &[0]]), 0).is_ok());
    assert!(extras(&map(&[&[0xa1, 0x01, 0x02], &[0], &[0xbf, 0x01, 0x02, 0xff], &[0]]), 0).is_err());
    // of a map of more keys than are kept at once, the last the same as the first
    let mut many = vec![0xa1, 0x01, 0xb8, 20];
    (0..20u8).for_each(|k| many.extend([k, 0]));
    assert!(extras(&many, 0).is_ok());
    *many.iter_mut().rev().nth(1).unwrap() = 0;
    assert!(extras(&many, 0).is_err());
}

/// The keys of a map of more than are compared at once are sorted, by kind and then by value:
/// keys of every kind, nested ones and floats among them, all told apart, and each of them
/// found where given twice.
#[test]
fn extensible_metadata_keys_of_all_kinds() {
    // (-10 rather than -1, `archive-comment`, whose value is read)
    let keys: Vec<&[u8]> = vec![
        &[0x01],
        &[0x29],
        &[0x41, 0x00],
        &[0x42, 0x00, 0x01],
        &[0x61, b'a'],
        &[0x61, b'b'],
        &[0x80],
        &[0x81, 0x01],
        &[0x82, 0x01, 0x02],
        &[0x82, 0x01, 0x03],
        &[0xa1, 0x01, 0x02],
        &[0xa1, 0x01, 0x03],
        &[0xc1, 0x01],
        &[0xc1, 0x02],
        &[0xc2, 0x01],
        &[0xf4],
        &[0xf5],
        &[0xf6],
        &[0xf9, 0x3c, 0x00],
        &[0xf9, 0x40, 0x00],
        &[0xfb, 0x3f, 0xf0, 0, 0, 0, 0, 0, 0],
    ];
    assert!(keys.len() > FEW_KEYS);
    let map = |keys: &[&[u8]]| {
        let mut m = vec![0xb8, keys.len() as u8];
        keys.iter().for_each(|k| m.extend(k.iter().chain(&[0])));
        m
    };
    assert!(extras(&map(&keys), 0).is_ok());
    let mut rev = keys.clone();
    rev.reverse();
    assert!(extras(&map(&rev), 0).is_ok());
    // each key given twice (at the end), including a nested array of another length coding
    for (i, k) in keys.iter().enumerate() {
        let twice: Vec<&[u8]> = keys.iter().copied().chain([*k]).collect();
        assert!(extras(&map(&twice), 0).is_err(), "key {i} twice");
    }
    // an array of an indefinite length is the same key as the definite one
    let twice: Vec<&[u8]> = keys.iter().copied().chain([&[0x9f, 0x01, 0x02, 0xff][..]]).collect();
    assert!(extras(&map(&twice), 0).is_err());
}

#[test]
fn extensible_metadata_big_maps() {
    // maps of many keys (a map's value, the top map, an entry extra) read in time, their
    // duplicates found
    const N: u32 = 100_000;
    let map = |n: u32, f: &dyn Fn(u32) -> u32| {
        let mut m = vec![0xba];
        m.extend(n.to_be_bytes());
        (0..n).for_each(|k| {
            m.push(0x3a);
            m.extend((f(k) + 100).to_be_bytes());
            m.push(0);
        });
        m
    };
    // (in a map's value, as the top map, as an entry extra)
    let case = |c: usize, f: &dyn Fn(u32) -> u32| match c {
        0 => [&[0xa1, 0x01][..], &map(N, f)].concat(),
        1 => map(N, f),
        _ => [&[0xa1, 0x21, 0x81][..], &map(N, f)].concat(),
    };
    for c in 0..3 {
        let start = std::time::Instant::now();
        assert!(extras(&case(c, &|k| k), 0).is_ok());
        assert!(extras(&case(c, &|k| if k == N - 1 { 0 } else { k }), 0).is_err());
        assert!(start.elapsed().as_secs_f64() < 2.0, "{:?}", start.elapsed());
    }
}

#[test]
fn extensible_metadata_shared() {
    // the same texts of several entries taken once
    let mut t = Tree::default();
    let x = Extra {
        uname: Some(b"me"[..].into()),
        xattrs: vec![(b"user.a"[..].into(), b"1"[..].into())],
        ..Extra::default()
    };
    for i in 0..3 {
        let extra = Extra { gname: Some(vec![b'g', i % 2].into()), ..x.clone() };
        t.entries.push(Entry { parent: None, name: vec![b'a' + i], node: EntryNode::Dir, extra });
    }
    let c = optional(&t, &[0, 1, 2], &|_| unreachable!(), Status::None, &[], &ArchiveExtra::default());
    let (got, _) = extras(&c, 3).unwrap();
    assert_eq!(got[1..], t.entries.iter().map(|e| e.extra.clone()).collect::<Vec<_>>()[..]);
    let same = |f: &dyn Fn(&Extra) -> &Arc<[u8]>| got[1..].windows(2).all(|w| Arc::ptr_eq(f(&w[0]), f(&w[1])));
    assert!(same(&|x| x.uname.as_ref().unwrap()) && same(&|x| &x.xattrs[0].0) && same(&|x| &x.xattrs[0].1));
    assert!(Arc::ptr_eq(got[1].gname.as_ref().unwrap(), got[3].gname.as_ref().unwrap()));
}

/// Trees of segments merged: tombstones taking away a file and a directory with all under it
/// (and nothing where nothing has the name, even under a directory new), a directory replaced
/// by a link and then made again (empty), the root's extra kept where a segment has none, and
/// the contents of the files left alone kept.
#[test]
fn merged() {
    let e = |parent, name: &str, node| Entry { parent, name: name.as_bytes().to_vec(), node, extra: Extra::default() };
    let seg = |entries: Vec<Entry>, root: Option<u32>, refs: usize, tombstones: Vec<(Option<usize>, &str)>| {
        let given = std::iter::once(root.is_some()).chain(entries.iter().map(|_| false)).collect();
        SegmentTree {
            tree: Tree { root: Extra { mode: root, ..Extra::default() }, entries },
            refs: (0..refs).map(|r| (r, 0, r as u64)).collect(),
            given,
            tombstones: tombstones.into_iter().map(|(p, n)| (p, n.as_bytes().to_vec())).collect(),
        }
    };
    let (t, refs) = merge(vec![
        seg(
            vec![
                e(None, "d", EntryNode::Dir),
                e(Some(0), "a", EntryNode::File(0)),
                e(Some(0), "s", EntryNode::Dir),
                e(Some(2), "b", EntryNode::File(1)),
                e(None, "l", EntryNode::Dir),
                e(Some(4), "c", EntryNode::File(2)),
                e(None, "f", EntryNode::File(3)),
            ],
            Some(0o700),
            4,
            vec![],
        ),
        seg(
            vec![
                e(None, "d", EntryNode::Dir),
                e(None, "l", EntryNode::Link(b"x".to_vec())),
                e(None, "n", EntryNode::Dir),
            ],
            None,
            0,
            vec![(Some(0), "s"), (None, "f"), (None, "none"), (Some(2), "none")],
        ),
        seg(vec![e(None, "l", EntryNode::Dir), e(Some(0), "g", EntryNode::File(0))], None, 1, vec![]),
    ]);
    let paths: Vec<(String, &EntryNode)> = (t.entries.iter())
        .map(|x| {
            let mut p = String::from_utf8(x.name.clone()).unwrap();
            let mut up = x.parent;
            while let Some(u) = up {
                p = format!("{}/{p}", String::from_utf8(t.entries[u].name.clone()).unwrap());
                up = t.entries[u].parent;
            }
            (p, &x.node)
        })
        .collect();
    let want: [(&str, EntryNode); 5] = [
        ("d", EntryNode::Dir),
        ("d/a", EntryNode::File(0)),
        // (in the place of the directory it replaced, by way of a link)
        ("l", EntryNode::Dir),
        ("n", EntryNode::Dir),
        ("l/g", EntryNode::File(1)),
    ];
    assert_eq!(paths, want.iter().map(|(p, n)| (p.to_string(), n)).collect::<Vec<_>>());
    assert_eq!(t.root.mode, Some(0o700));
    // (of the first segment's first content, and the third's)
    assert_eq!(refs, [(0, 0, 0), (0, 0, 0)]);
}

/// An entry replaced keeps the place of the one it replaces among its siblings, through
/// replacements one after another and by another kind (children an ordered map, spec
/// "Merging segments"); one taken away and made again goes last.
#[test]
fn replaced_in_place() {
    let e = |parent, name: &str, node| Entry { parent, name: name.as_bytes().to_vec(), node, extra: Extra::default() };
    let seg = |entries: Vec<Entry>, tombstones: Vec<(Option<usize>, &str)>| SegmentTree {
        given: std::iter::once(false).chain(entries.iter().map(|_| false)).collect(),
        refs: entries.iter().filter(|e| matches!(e.node, EntryNode::File(_))).map(|_| (0, 0, 0)).collect(),
        tree: Tree { root: Extra::default(), entries },
        tombstones: tombstones.into_iter().map(|(p, n)| (p, n.as_bytes().to_vec())).collect(),
    };
    let (t, _) = merge(vec![
        seg(
            vec![e(None, "a", EntryNode::File(0)), e(None, "b", EntryNode::File(1)), e(None, "c", EntryNode::File(2))],
            vec![],
        ),
        seg(
            vec![
                e(None, "c", EntryNode::Dir),
                e(Some(0), "x", EntryNode::File(0)),
                e(None, "d", EntryNode::File(1)),
                e(None, "b", EntryNode::File(2)),
            ],
            vec![(None, "a")],
        ),
        seg(vec![e(None, "a", EntryNode::File(0)), e(None, "b", EntryNode::Link(b"t".to_vec()))], vec![]),
    ]);
    let names: Vec<(Option<usize>, &str)> =
        t.entries.iter().map(|x| (x.parent, std::str::from_utf8(&x.name).unwrap())).collect();
    assert_eq!(names, [(None, "b"), (None, "c"), (Some(1), "x"), (None, "d"), (None, "a")]);
    assert_eq!(t.entries[0].node, EntryNode::Link(b"t".to_vec()));
}

/// The segments of [`merged`] resolved: what became of each entry not left, and where the
/// entries left (and the extras of the directories) are of.
#[test]
fn resolved() {
    let sh = |parent, name: &'static str, kind| Shape { parent, name: name.as_bytes(), kind, given: false };
    let (dir, other, gone) = (Kind::Dir, Kind::Other, Kind::Tombstone);
    let segments = vec![
        vec![
            sh(None, "d", dir),
            sh(Some(0), "a", other),
            sh(Some(0), "s", dir),
            sh(Some(2), "b", other),
            sh(None, "l", dir),
            sh(Some(4), "c", other),
            sh(None, "f", other),
        ],
        vec![
            sh(None, "d", dir),
            sh(None, "l", other),
            sh(None, "n", dir),
            sh(Some(0), "s", gone),
            sh(None, "f", gone),
            sh(None, "none", gone),
            sh(Some(2), "none", gone),
        ],
        vec![sh(None, "l", dir), sh(Some(0), "g", other)],
    ];
    let o = |segment, entry| Origin { segment, entry };
    let mut fates = HashMap::new();
    let r = resolve(&[true, false, false], &segments, &mut |x, f| assert!(fates.insert(x, f).is_none()));
    let want = [
        (o(0, 0), Fate::Merged(o(1, 0))),
        (o(0, 2), Fate::Removed(o(1, 3))),
        (o(0, 3), Fate::WithAncestor(o(0, 2))),
        (o(0, 4), Fate::Replaced(o(1, 1))),
        (o(0, 5), Fate::WithAncestor(o(0, 4))),
        (o(0, 6), Fate::Removed(o(1, 4))),
        (o(1, 1), Fate::Replaced(o(2, 0))),
    ];
    assert_eq!(fates, HashMap::from(want));
    assert_eq!(r.root, Some(0));
    let got: Vec<_> = r.entries.iter().map(|e| (e.parent, e.node, e.extra)).collect();
    assert_eq!(
        got,
        [
            (None, o(1, 0), o(0, 0)),
            (Some(0), o(0, 1), o(0, 1)),
            // (in the place of the directory it replaced, by way of a link)
            (None, o(2, 0), o(2, 0)),
            (None, o(1, 2), o(1, 2)),
            (Some(2), o(2, 1), o(2, 1)),
        ]
    );
}
