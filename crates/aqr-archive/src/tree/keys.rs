pub(super) const ARCHIVE_COMMENT: i128 = -1;
pub(super) const ENTRY_EXTRAS: i128 = -2;
pub(crate) const SEGMENT_STATUS: i128 = -3;
pub(crate) const JOURNAL: i128 = -4;
pub(super) const ARCHIVE_LABEL: i128 = -5;
pub(super) const INCOMPLETE_FILES: i128 = 0;
pub(super) const INCOMPLETE_BYTES: i128 = 1;
pub(super) const CRTIME: i128 = -1;
pub(super) const CTIME: i128 = -2;
pub(super) const MTIME: i128 = -3;
pub(super) const ATIME: i128 = -4;
pub(super) const ARCTIME: i128 = -5;
pub(super) const COMMENT: i128 = -6;
pub(super) const LINK_GROUP: i128 = -7;
pub(super) const REMAINING_SIZE: i128 = -9;
pub(super) const XATTRS: i128 = -10;
pub(crate) const FORKS: i128 = -50;
pub(super) const WIN_LINK_TYPE: i128 = -60;
pub(super) const WIN_ATTRS: i128 = -61;
pub(super) const UNIX_MODE: i128 = -70;
pub(super) const UNIX_UID: i128 = -71;
pub(super) const UNIX_GID: i128 = -72;
pub(super) const UNIX_UNAME: i128 = -73;
pub(super) const UNIX_GNAME: i128 = -74;
pub(super) const MAC_FLAGS: i128 = -80;
pub(super) const ZIP_EXTRAS: i128 = -100;
/// The keys of `zip-extras`: header IDs of the local header, and -1 less those of the central.
pub(super) const ZIP_EXTRA_KEYS: std::ops::RangeInclusive<i32> = -65536..=65535;
/// The most bytes of an extra field's data in `zip-extras`.
pub(super) const ZIP_EXTRA_MAX: usize = 65531;
pub(super) const NULL: u8 = 0xf6;
pub(super) const TRUE: u8 = 0xf5;
pub(super) const TAG_WTF8: u64 = 273;
/// The tags of `$aqr-instant` and `#6.100`, by their scale in nanoseconds.
pub(super) const TAG_NS: u64 = 126;
/// A day, in nanoseconds: the scale of tag 100.
pub(super) const DAY: u64 = 86400 * 1_000_000_000;
pub(super) const TAG_SCALES: [(u64, i128); 8] = [
    (100, DAY as i128),
    (121, 2_000_000_000),
    // (untagged)
    (u64::MAX, 1_000_000_000),
    (122, 10_000_000),
    (123, 1_000_000),
    (124, 1_000),
    (125, 100),
    (126, 1),
];
