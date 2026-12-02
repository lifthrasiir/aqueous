//! Picking a recompressor by the magic bytes at the start of the data, and what data is by
//! the name of its file ([`kind_by_name`]).

use std::cell::Cell;
use std::fmt;
use std::sync::LazyLock;

use aqr_formula::Kind;

pub use crate::formats::Format;

impl Format {
    /// Whether it only bundles files: an archive of aqr-bundle's or aqr-asar's, or an image of
    /// aqr-disk's.
    pub fn is_bundle(self) -> bool {
        self.spec().bundle
    }

    /// The format of [`Format::name`] `name`, as [`Kind::Format`] names it.
    pub fn from_name(name: &str) -> Option<Format> {
        Format::ALL.into_iter().find(|f| f.name() == name)
    }
}

/// What the data of a file named `name` (a path, of `/` or `\` separators) is by its
/// extension, case aside: a file of a format recompressed ([`Kind::Format`]), already
/// compressed (audio, video, images and archives that no recompressor takes), uncompressed
/// images (pixels after a header), text or fonts. Anything else is [`Kind::Unknown`],
/// executables too (an installer has an archive after its image), WOFF fonts (of zlib
/// streams), and GIF files, whose LZW compresses poorly (some writers' animations come to a
/// sixth at zstd -3): aqr-gif takes them by their magic bytes, and those it turns down are
/// compressed as they are.
pub fn kind_by_name(name: &[u8]) -> Kind {
    let base = name.rsplit(|&b| b == b'/' || b == b'\\').next().unwrap_or(name);
    let Some(dot) = base.iter().rposition(|&b| b == b'.').filter(|&p| p > 0) else { return Kind::Unknown };
    let ext = base[dot + 1..].to_ascii_lowercase();
    crate::formats::BY_EXT.get(&ext[..]).copied().unwrap_or(Kind::Unknown)
}

impl fmt::Display for Format {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// The format `d` starts like, if any. Only the first bytes are looked at (and the PE
/// header, Mach-O load commands and universal headers, the end of an ID3v2 tag), except for a
/// LevelDB table, known by its footer: the recompressor may still turn the data down.
pub fn detect(d: &[u8]) -> Option<Format> {
    detect_at(d, true)
}

aqr_common::zopt! {
    /// A format recognised by its bytes, each turned off with `-Z format:no-NAME` (not recognised:
    /// its files are taken as of no format, or as another's that tells them).
    static FORMAT: Family<bool> = Family::flags(
        "format:NAME",
        || Format::ALL.iter().map(|f| f.name()).collect(),
        "on",
        "recognise files of the format by their bytes, or not with no-NAME",
    );
    /// The pages of a SQLite database that its blobs are sampled in, to tell one of zstd blobs
    /// ([`sqlite_zstd`]).
    static SQLITE_ZSTD_PAGES: Opt<usize> =
        Opt::value("sqlite:zstd-pages", 1024, "pages of a SQLite database sampled for blobs of zstd frames");
}

/// The formats turned off ([`FORMAT`]), by their index, as detection first needs them.
static OFF: LazyLock<[bool; Format::ALL.len()]> =
    LazyLock::new(|| Format::ALL.map(|f| FORMAT.get(f.name()) == Some(false)));

/// [`detect`], of data at its start (`start`) or in the middle of other data: the format of
/// the first row of [`ROWS`] that tells it (of those looked for there).
fn detect_at(d: &[u8], start: bool) -> Option<Format> {
    let off = &*OFF;
    let not = NOT.with(Cell::get);
    ROWS.iter()
        .find(|r| {
            (start || r.anywhere.is_some())
                && !off[r.format as usize]
                && (not == 0 || not >> r.format as usize & 1 == 0)
                && r.test.holds(d)
        })
        .map(|r| r.format)
}

const _: () = assert!(Format::ALL.len() <= 128, "formats of a mask of 128 bits");

thread_local! {
    /// The formats not recognised on this thread ([`without`]), a bit for each.
    static NOT: Cell<u128> = const { Cell::new(0) };
}

/// What `f` gives, `formats` not recognised by their bytes meanwhile on this thread (a hint's
/// `aqr-not`, [`crate::hints`]): data of them is taken as of no format, or of another that tells it.
pub(crate) fn without<T>(formats: &[Format], f: impl FnOnce() -> T) -> T {
    let mask = formats.iter().fold(0u128, |m, &f| m | 1 << f as usize);
    if mask == 0 {
        return f();
    }
    under(Not(NOT.with(Cell::get) | mask), f)
}

/// The formats not recognised on this thread ([`without`]), for another thread to take on
/// ([`under`]).
#[derive(Clone, Copy)]
pub(crate) struct Not(u128);

/// The formats not recognised on this thread, for work handed to others ([`under`]).
pub(crate) fn not() -> Not {
    Not(NOT.with(Cell::get))
}

/// What `f` gives, the formats of `not` (those of the thread that handed it the work) not
/// recognised meanwhile on this thread, and only them.
pub(crate) fn under<T>(not: Not, f: impl FnOnce() -> T) -> T {
    let outer = NOT.with(|n| n.replace(not.0));
    struct Back(u128);
    impl Drop for Back {
        fn drop(&mut self) {
            NOT.with(|n| n.set(self.0));
        }
    }
    let _back = Back(outer);
    f()
}

/// How a row of [`ROWS`] tells a file of its format.
enum Test {
    /// These bytes at these offsets, all of them.
    Magic(&'static [(usize, &'static [u8])]),
    /// A function of the data.
    Fn(fn(&[u8]) -> bool),
}

impl Test {
    fn holds(&self, d: &[u8]) -> bool {
        match self {
            Test::Magic(parts) => parts.iter().all(|&(p, m)| d.get(p..p + m.len()) == Some(m)),
            Test::Fn(f) => f(d),
        }
    }
}

/// The first two bytes of the files a row of [`ROWS`] looked for in other data tells: every
/// file it tells starts with one of them ([`starts`] looks at no other row there).
enum Pairs {
    /// Those of its [`Test::Magic`], whose first bytes are at the start.
    Magic,
    Of(&'static [&'static [u8; 2]]),
    Fn(fn(u8, u8) -> bool),
}

/// A way of telling a file of a format by its bytes.
struct Row {
    format: Format,
    test: Test,
    /// Where it is looked for in other data too, the first bytes of the files it tells; else at
    /// the start of data only.
    anywhere: Option<Pairs>,
}

const fn magic(format: Format, parts: &'static [(usize, &'static [u8])]) -> Row {
    Row { format, test: Test::Magic(parts), anywhere: Some(Pairs::Magic) }
}

const fn anywhere(format: Format, pairs: Pairs, f: fn(&[u8]) -> bool) -> Row {
    Row { format, test: Test::Fn(f), anywhere: Some(pairs) }
}

const fn start(format: Format, f: fn(&[u8]) -> bool) -> Row {
    Row { format, test: Test::Fn(f), anywhere: None }
}

/// The ways of telling files by their bytes, in the order they are tried: the first that tells
/// the data gives its format.
#[rustfmt::skip]
static ROWS: &[Row] = {
    use Format::*;
    use Pairs::Of;
    &[
        magic(Png, &[(0, b"\x89PNG\r\n\x1a\n")]),
        anywhere(Gif, Of(&[b"GI"]), aqr_gif::formula::starts),
        start(Aqr, crate::aqueous::starts),
        // (before the others: a hybrid image starts with a boot sector, or anything)
        start(Disk, |d| aqr_disk::starts(d, crate::bundle::FILE_SYSTEMS)),
        // (a compressed container, whose file systems are in its compressed chunks: `chunked`)
        start(Disk, |d| aqr_disk::chunked::container(d).is_some()),
        start(Dmg, crate::chunked::starts),
        start(Wim, aqr_wim::wim::starts),
        start(Asar, aqr_asar::starts),
        start(GodotPck, aqr_bundle::packs::godot::starts),
        start(UnityBundle, aqr_bundle::packs::unity::starts),
        start(SourceVpk, aqr_bundle::packs::vpk::starts),
        start(XnaXnb, aqr_bundle::packs::xna_xnb::starts),
        start(GmodGma, aqr_bundle::packs::gmod_gma::starts),
        start(HlWad, aqr_bundle::packs::hl_wad::starts),
        start(QuakeWad, aqr_bundle::packs::quake_wad::starts),
        start(DoomWad, aqr_bundle::packs::doom_wad::starts),
        start(GamemakerWin, aqr_bundle::packs::gamemaker_win::starts),
        start(UnityResource, aqr_bundle::packs::unity_resource::starts),
        start(SonyPsarc, aqr_bundle::packs::sony_psarc::starts),
        start(MtfArc, aqr_bundle::packs::mtf_arc::starts),
        start(KirikiriXp3, aqr_bundle::packs::kirikiri_xp3::starts),
        start(RenpyRpa, aqr_bundle::packs::renpy_rpa::starts),
        start(EaBig, aqr_bundle::packs::ea_big::starts),
        start(BethesdaBa2, aqr_bundle::packs::bethesda_ba2::starts),
        start(BethesdaBsa, aqr_bundle::packs::bethesda_bsa::starts),
        start(CriAfs, aqr_bundle::packs::cri_afs::starts),
        start(CriCpk, aqr_bundle::packs::cri_cpk::starts),
        start(CriAcb, aqr_bundle::packs::cri_acb::starts),
        start(CriAwb, aqr_bundle::packs::cri_awb::starts),
        start(XactXwb, aqr_bundle::packs::xact_xwb::starts),
        start(WwisePck, aqr_bundle::packs::wwise_pck::starts),
        start(WwiseBnk, aqr_bundle::packs::wwise_bnk::starts),
        start(FmodBank, aqr_bundle::packs::fmod_bank::starts),
        start(UnrealUpk, aqr_bundle::packs::unreal_upk::starts),
        start(Chm, aqr_mszip::formula::starts_chm),
        // (a whole file, not in other data)
        start(SqliteZstd, sqlite_zstd),
        start(Sqlite, sqlite_header),
        magic(Pdf, &[(0, b"%PDF-")]),
        magic(Psd, &[(0, b"8BPS")]),
        magic(Clip, &[(0, b"CSFCHUNK")]),
        start(Fsb5, aqr_fsb::fsb5::starts),
        anywhere(Ogg, Of(&[b"Og"]), aqr_ogg::formula::starts),
        magic(Flac, &[(0, b"fLaC")]),
        // (Wwise's Vorbis, format FFFF: before the WAVs of aqr-raw)
        start(Wem, aqr_wwise::wem::starts),
        magic(Raw, &[(0, b"RIFF"), (8, b"WAVE")]),
        magic(Raw, &[(0, b"FORM"), (8, b"AIFF")]),
        magic(Raw, &[(0, b"FORM"), (8, b"AIFC")]),
        // ID3v2 is found before either; what follows the tag tells them apart.
        anywhere(Flac, Of(&[b"ID"]), |d| id3_len(d).is_some_and(|p| d.get(p..p + 4) == Some(b"fLaC"))),
        anywhere(Mp3, Of(&[b"ID"]), |d| id3_len(d).is_some()),
        magic(Jpeg, &[(0, &[0xff, 0xd8, 0xff])]),
        anywhere(Mp3, Pairs::Fn(|a, b| a == 0xff && b & 0xe0 == 0xe0), mp3_header),
        anywhere(Dds, Of(&[b"DD"]), aqr_tex::dds::starts),
        anywhere(Ktx, Of(&[&[0xab, b'K'], b"PV", &[0x13, 0xab]]), aqr_tex::container::starts),
        anywhere(Pe, Of(&[b"MZ"]), pe),
        // little-endian (32- or 64-bit), and universal
        anywhere(MachO, Of(&[&[0xce, 0xfa], &[0xcf, 0xfa], &[0xca, 0xfe]]), aqr_exe::format::macho::starts),
        anywhere(Elf, Of(&[&[0x7f, b'E']]), aqr_exe::format::elf::starts),
        anywhere(Lz4, Of(&[b"mo", &[0x04, 0x22]]), aqr_lz4::formula::starts),
        anywhere(Lzo, Of(&[&[0x89, b'L']]), aqr_lzo::formula::starts),
        anywhere(Bvx, Of(&[b"bv"]), aqr_bvx::formula::starts),
        anywhere(Bzip2, Of(&[b"BZ"]), aqr_bz2::formula::starts),
        anywhere(Xz, Of(&[&[0xfd, b'7']]), aqr_lzma::formula::starts_xz),
        // (a ZIP archive of `torch.save`'s, of its pickle first)
        start(Pth, aqr_tensors::pth::starts),
        magic(Zip, &[(0, b"PK\x03\x04")]),
        anywhere(SevenZip, Of(&[b"7z"]), aqr_7z::formula::starts),
        anywhere(Cab, Of(&[b"MS"]), aqr_mszip::formula::starts),
        anywhere(Alz, Of(&[b"AL"]), aqr_alz::formula::starts),
        anywhere(Egg, Of(&[b"EG"]), aqr_egg::formula::starts),
        anywhere(Rar, Of(&[b"Ra"]), aqr_rar::formula::starts),
        start(GitPack, aqr_git::pack::starts),
        // (of no magic: its locations checked against the file)
        start(Mca, aqr_minecraft::region::starts),
        // (after git's packs, which start `PACK` as Quake's do)
        start(QuakePak, aqr_bundle::packs::quake_pak::starts),
        magic(Gzip, &[(0, &[0x1f, 0x8b, 8])]),
        // (a fixed block first only at the start: see `zlib_header`)
        anywhere(Zlib, Pairs::Fn(zlib_pair), |d| zlib_header(d, false)),
        start(Zlib, |d| zlib_header(d, true)),
        // (known by its footer: its end would be that of the data)
        start(LevelDb, aqr_snappy::leveldb::is_table),
        start(UnrealPak, aqr_bundle::packs::unreal::starts),
        // (before raw: that takes TIFF files of uncompressed samples, and no CR2 or DNG of lossless ones)
        start(JpegLossless, aqr_jpeg::lformula::starts),
        // Two bytes (or DICOM's group 8) are too weak a signature to look for in other data.
        start(Raw, |d| {
            let at = |p: usize, m: &[u8]| d.get(p..p + m.len()) == Some(m);
            ([&b"BM"[..], b"P5", b"P6", b"P7", b"II*\0", b"MM\0*", &[8, 0]].iter().any(|m| at(0, m)) || at(128, b"DICM"))
                && aqr_raw::container::detect(d).is_some()
        }),
        anywhere(Wasm, Of(&[&[0, b'a']]), aqr_wasm::formula::starts),
        start(GnuGettext, aqr_gnu_gettext::formula::starts),
        anywhere(Fits, Of(&[b"SI"]), aqr_fits::formula::starts),
        anywhere(Hdf5, Of(&[&[0x89, b'H']]), aqr_hdf5::formula::starts),
        start(Hdf5, aqr_hdf5::formula::after_user_block),
        start(Dex, aqr_dex::formula::starts),
        start(Pdb, aqr_pdb::formula::starts),
        start(Arsc, aqr_arsc::formula::starts),
        start(Fasta, aqr_fasta::formula::starts),
        start(Gguf, aqr_tensors::gguf::starts),
        start(Safetensors, aqr_tensors::safetensors::starts),
        start(Obj, aqr_obj::formula::starts),
        anywhere(Ar, Of(&[b"!<"]), aqr_bundle::ar::starts),
        // (of the binary forms, only at the start)
        anywhere(Cpio, Of(&[b"07"]), |d| d.starts_with(b"07070") && aqr_bundle::cpio::starts(d)),
        start(Cpio, aqr_bundle::cpio::starts),
        start(Tar, aqr_bundle::tar::starts),
        start(Lzma, aqr_lzma::formula::starts),
        // (four bytes are too weak a signature to look for in other data)
        start(Ppmd, aqr_ppmd::starts),
        start(Mkv, aqr_mkv::starts),
        start(Div3, aqr_div3::formula::starts),
        start(ProRes, aqr_prores::formula::starts),
        // (a header starts with its size and checksum: too weak to look for in other data)
        start(Lha, aqr_lha::formula::starts),
        start(Isc, aqr_isc::formula::starts),
        // (before tables: JSON lines may cut into the same number of fields)
        start(Jsonl, aqr_jsonl::formula::starts),
        // (XML not HTML; before the text path, as the tables)
        start(Xml, |d| aqr_xml::formula::starts(d) && aqr_wrt::formula::mostly_text(d)),
        start(Xsv, aqr_xsv::formula::starts),
        start(Text, aqr_wrt::formula::starts),
        // (of no magic, its header checked against the length: after every other; Chromium's
        // resource packs, of no magic either, are not looked for: archived apart, their small
        // gzip, text and PNG members coded worse than the pack scanned, 10.78 -> 11.17 MB of 60)
        start(UnityAssets, aqr_bundle::packs::unity_assets::starts),
    ]
};

/// zlib's CMF and FLG: DEFLATE with a window of at most 32K, no preset dictionary.
fn zlib_pair(cmf: u8, flg: u8) -> bool {
    cmf & 15 == 8 && cmf >> 4 <= 7 && flg & 0x20 == 0 && (cmf as u16 * 256 + flg as u16).is_multiple_of(31)
}

/// What [`starts`] looks at, made of the rows of [`ROWS`] looked for in other data: the first
/// two bytes of their files, a bit each, and the rows by the first byte.
struct Starts {
    pairs: [u64; 1024],
    rows: [u128; 256],
}

impl Starts {
    fn pair(&self, a: u8, b: u8) -> bool {
        let i = (a as usize) << 8 | b as usize;
        self.pairs[i >> 6] >> (i & 63) & 1 != 0
    }
}

static STARTS: LazyLock<Starts> = LazyLock::new(|| {
    assert!(ROWS.len() <= 128, "rows of a u128");
    let mut t = Starts { pairs: [0; 1024], rows: [0; 256] };
    let mut put = |r: usize, a: u8, b: u8| {
        let i = (a as usize) << 8 | b as usize;
        t.pairs[i >> 6] |= 1 << (i & 63);
        t.rows[a as usize] |= 1 << r;
    };
    for (r, row) in ROWS.iter().enumerate() {
        if OFF[row.format as usize] {
            continue;
        }
        match (&row.anywhere, &row.test) {
            (None, _) => {}
            (Some(Pairs::Magic), Test::Magic([(0, m), ..])) if m.len() >= 2 => put(r, m[0], m[1]),
            (Some(Pairs::Magic), _) => panic!("row {r} ({}): no first bytes of its magic", row.format),
            (Some(Pairs::Of(pairs)), _) => pairs.iter().for_each(|&&[a, b]| put(r, a, b)),
            (Some(Pairs::Fn(f)), _) => {
                for i in 0..=u16::MAX {
                    let [a, b] = i.to_be_bytes();
                    if f(a, b) {
                        put(r, a, b);
                    }
                }
            }
        }
    }
    t
});

/// Where in `d` from `p` on a file of a format [`starts`] finds may start (by its first two
/// bytes), or its end.
pub(crate) fn next_start(d: &[u8], p: usize) -> usize {
    let t = &*STARTS;
    d.get(p..).and_then(|r| r.windows(2).position(|w| t.pair(w[0], w[1]))).map_or(d.len(), |q| p + q)
}

/// [`detect`] for a file found anywhere in data: by the rows of [`ROWS`] looked for there,
/// only those whose files may start with the first byte (two first bytes no file starts with
/// turned down at once), none of those not looked for ([`without`]). A zlib stream starting with a fixed block is not taken
/// ([`zlib_header`]).
pub(crate) fn starts(d: &[u8]) -> Option<Format> {
    let t = &*STARTS;
    let (a, b) = (*d.first()?, *d.get(1)?);
    if !t.pair(a, b) {
        return None;
    }
    let not = NOT.with(Cell::get);
    let mut rows = t.rows[a as usize];
    while rows != 0 {
        let row = &ROWS[rows.trailing_zeros() as usize];
        if (not == 0 || not >> row.format as usize & 1 == 0) && row.test.holds(d) {
            return Some(row.format);
        }
        rows &= rows - 1;
    }
    None
}

/// A SQLite database header: the magic string, a page size, and the fields that must have one
/// value (the file format's versions 1 or 2, payload fractions 64, 32 and 32). SQLite's code
/// holds the magic string too.
/// The format of a file taken as `format` by its name, of its bytes `d`: a database named as
/// SQLite's whose blobs are Zstandard frames is [`Format::SqliteZstd`] (which has no names of its
/// own); any other `format` as it is.
pub(crate) fn named(format: Format, d: &[u8]) -> Format {
    match format {
        Format::Sqlite if sqlite_zstd(d) => Format::SqliteZstd,
        f => f,
    }
}

/// A SQLite database (of [`sqlite_header`]) whose blobs are a quarter of the pages that the first
/// 1024 pages walked of its b-trees are, at least, in Zstandard frames.
fn sqlite_zstd(d: &[u8]) -> bool {
    sqlite_header(d)
        && aqr_sqlite::blobs::sample(d, 64, &|h| h.starts_with(&aqr_zstd::MAGIC), SQLITE_ZSTD_PAGES.get()).is_some_and(
            |(b, pages)| {
                let psize = match u16::from_be_bytes([d[16], d[17]]) {
                    1 => 65536,
                    p => p as usize,
                };
                pages > 0 && 4 * b.iter().map(|b| b.len()).sum::<usize>() >= pages * psize
            },
        )
}

fn sqlite_header(d: &[u8]) -> bool {
    let Some(h) = d.first_chunk::<24>().filter(|h| h.starts_with(b"SQLite format 3\0")) else { return false };
    let size = u16::from_be_bytes([h[16], h[17]]);
    (size == 1 || size.is_power_of_two() && (512..=32768).contains(&size))
        && (1..=2).contains(&h[18])
        && (1..=2).contains(&h[19])
        && h[21..24] == [64, 32, 32]
}

/// Bytes of the ID3v2 tag at the start of `d`, if any.
pub(crate) fn id3_len(d: &[u8]) -> Option<usize> {
    let h = d.first_chunk::<10>().filter(|h| h.starts_with(b"ID3") && h[6..].iter().all(|&b| b < 0x80))?;
    let size = h[6..].iter().fold(0usize, |a, &b| a << 7 | b as usize);
    Some(10 + size + if h[5] & 0x10 != 0 { 10 } else { 0 })
}

/// An MPEG audio layer III frame header.
pub(crate) fn mp3_header(d: &[u8]) -> bool {
    let &[0xff, b1, b2, ..] = d else { return false };
    let (sync, version, layer) = (b1 >> 5, b1 >> 3 & 3, b1 >> 1 & 3);
    let (bitrate, rate) = (b2 >> 4, b2 >> 2 & 3);
    sync == 7 && version != 1 && layer == 1 && bitrate != 15 && rate != 3
}

/// "MZ" with `e_lfanew` pointing at "PE\0\0".
fn pe(d: &[u8]) -> bool {
    let Some(&[b'M', b'Z']) = d.first_chunk() else { return false };
    let Some(&lfanew) = d.get(0x3c..0x40).and_then(|s| s.first_chunk::<4>()) else { return false };
    let p = u32::from_le_bytes(lfanew) as usize;
    p >= 0x40 && d.get(p..p.saturating_add(4)) == Some(b"PE\0\0")
}

/// A zlib header (RFC 1950) for DEFLATE without a preset dictionary, followed by what starts
/// like a DEFLATE stream ([`aqr_flate::inflate::plausible_start`]), with a fixed block only at
/// the `start` of data.
pub(crate) fn zlib_header(d: &[u8], start: bool) -> bool {
    let Some(&[cmf, flg]) = d.first_chunk() else { return false };
    if !zlib_pair(cmf, flg) {
        return false;
    }
    // Two bytes pass by chance in one of about 250 places, and more often in code (`48 89`,
    // x86-64's `mov`): the stream must start like one too.
    aqr_flate::inflate::plausible_start(&d[2..], start)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The first two bytes of anything `starts` takes are a pair; noise has few.
    #[test]
    fn pairs_of_starts() {
        let n = (0..65536).filter(|&i| STARTS.pair((i >> 8) as u8, i as u8)).count();
        assert!(n < 400, "{n}");
        for (d, _) in [
            (&b"\x89PNG"[..], 0),
            (b"%PDF", 0),
            (b"8BPS", 0),
            (b"fLaC", 0),
            (b"RIFF", 0),
            (b"Rar!", 0),
            (b"FORM", 0),
            (b"ID3\x04", 0),
            (b"\xff\xd8", 0),
            (b"\xff\xfb", 0),
            (b"MZ", 0),
            (b"\xcf\xfa", 0),
            (b"\xce\xfa", 0),
            (b"\xca\xfe", 0),
            (b"\x7fELF", 0),
            (b"\x1f\x8b", 0),
            (b"mozLz4", 0),
            (b"\x04\x22", 0),
            (b"\x89LZO", 0),
            (b"PK", 0),
            (b"\x78\x9c", 0),
            (b"\x78\xda", 0),
            (b"!<", 0),
            (b"07", 0),
            (b"SI", 0),
            (b"\x48\x89", 0),
            (b"bvx2", 0),
            (b"BZh9", 0),
            (b"OggS", 0),
        ] {
            assert!(STARTS.pair(d[0], d[1]), "{d:x?}");
        }
    }

    /// A format not looked for ([`without`], a hint's `aqr-not`) is not found in the middle of
    /// data either.
    #[test]
    fn starts_without() {
        let d = b"\x1f\x8b\x08\x00\x00\x00\x00\x00\x00\x03";
        assert_eq!(starts(d), Some(Format::Gzip));
        assert_eq!(without(&[Format::Gzip], || starts(d)), None);
        assert_eq!(without(&[Format::Zip], || starts(d)), Some(Format::Gzip));
    }

    /// `starts` turns down at once only what `detect_at` would turn down in the middle of data
    /// (or take as a whole file alone), at every position of data of every kind.
    #[test]
    fn starts_as_detect() {
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
        let mut data = aqr_common::rng::noise(20000);
        for f in [
            "codecs/aqr-jpeg/tests/data/gradient.jpg",
            "codecs/aqr-flac/tests/data/s16_f5.flac",
            "codecs/aqr-mp3/tests/data/tags.mp3",
            "codecs/aqr-zip/tests/data/py-deflate.zip",
            "codecs/aqr-zip/tests/data/infozip-stream.zip",
            "codecs/aqr-snappy/tests/data/table-mul.ldb",
            "codecs/aqr-ogg/tests/data/chained.ogg",
            "codecs/aqr-rar/tests/data/r4_m3.rar",
            "codecs/aqr-7z/tests/data/copy.7z",
            "codecs/aqr-mszip/tests/data/fixed.cab",
            "codecs/aqr-alz/tests/data/normal.alz",
            "codecs/aqr-egg/tests/data/small_kor.egg",
            "codecs/aqr-lzma/tests/data/blocks.xz",
        ] {
            data.extend(std::fs::read(format!("{root}/{f}")).unwrap());
        }
        // every signature, and every byte before a header-like pair
        for b in 0..=255u8 {
            data.extend([b, 0x9c, 0x03, 0x00, b, 0x89, 0xe5, 0x41, b, 0xfb, 0x90, 0]);
        }
        for m in
            [&b"\x89PNG\r\n\x1a\n"[..], b"%PDF-1.7", b"8BPS\0\x01", b"RIFF\0\0\0\0WAVE", b"ID3\x04\0\0\0\0\0\x02xx"]
        {
            data.extend_from_slice(m);
        }
        for p in 0..data.len() {
            let d = &data[p..];
            assert_eq!(starts(d), detect_at(d, false), "at {p}");
        }
    }

    /// Kinds by the extension of the file's name, case aside, whatever its directories.
    #[test]
    fn kinds_by_name() {
        for (name, kind) in [
            (&b"photo.JPG"[..], Kind::Format("jpeg")),
            (b"dir.d/sub\\song.flac", Kind::Format("flac")),
            (b"song.OGG", Kind::Format("ogg")),
            (b"song.opus", Kind::Compressed),
            (b"a/b/places.sqlite", Kind::Format("sqlite")),
            (b"art/page0001.CLIP", Kind::Format("clip")),
            (b"lib.tar.gz", Kind::Format("gzip")),
            (b"src.tar.bz2", Kind::Format("bzip2")),
            (b"movie.mp4", Kind::Compressed),
            (b"clip.webm", Kind::Format("mkv")),
            (b"movie.MKV", Kind::Format("mkv")),
            (b"notes.txt", Kind::Text),
            (b"var/log/access.log", Kind::Text),
            (b"scan.BMP", Kind::Format("raw")),
            (b"take.wav", Kind::Format("raw")),
            (b"sam_vit_h.pth", Kind::Format("pth")),
            (b"model-00001-of-00002.safetensors", Kind::Format("safetensors")),
            (b"sky.tga", Kind::Pixels),
            (b"fonts/a.otf", Kind::Font),
            (b"fonts/a.woff", Kind::Unknown),
            (b"setup.exe", Kind::Unknown),
            // a Wavefront OBJ file or an object file
            (b"mesh.obj", Kind::Unknown),
            (b".png", Kind::Unknown),
            (b"dir.png/file", Kind::Unknown),
            (b"README", Kind::Unknown),
            (b"", Kind::Unknown),
        ] {
            assert_eq!(kind_by_name(name), kind, "{}", String::from_utf8_lossy(name));
        }
        // every format named is one known
        for f in Format::ALL {
            assert_eq!(Format::from_name(f.name()), Some(f));
        }
        assert_eq!(Format::from_name("tgz"), None);
    }

    #[test]
    fn magics() {
        let mut pe = vec![0u8; 0x84];
        pe[..2].copy_from_slice(b"MZ");
        pe[0x3c] = 0x80;
        pe[0x80..].copy_from_slice(b"PE\0\0");
        // a 64-bit Mach-O header with one load command, and a universal header of it
        let mut macho = vec![0u8; 40];
        macho[..4].copy_from_slice(&[0xcf, 0xfa, 0xed, 0xfe]);
        macho[16] = 1;
        macho[20] = 8;
        let mut fat = vec![0u8; 0x1000];
        fat[..8].copy_from_slice(&[0xca, 0xfe, 0xba, 0xbe, 0, 0, 0, 1]);
        fat[8..28].copy_from_slice(&[1, 0, 0, 7, 0, 0, 0, 3, 0, 0, 0x10, 0, 0, 0, 0, 40, 0, 0, 0, 12]);
        fat.extend_from_slice(&macho);
        // a 64-bit ELF header of no program or section headers, and a 32-bit one of that
        let mut elf = vec![0u8; 64];
        elf[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
        elf[16] = 3; // ET_DYN
        elf[18] = 62;
        elf[20] = 1;
        elf[52] = 64;
        let mut elf32 = elf.clone();
        elf32[4] = 1;
        let mut id3_flac = b"ID3\x04\0\0\0\0\0\x02xx".to_vec();
        id3_flac.extend_from_slice(b"fLaC");
        let cases: &[(&[u8], Option<Format>)] = &[
            (b"\x89PNG\r\n\x1a\n....", Some(Format::Png)),
            (b"%PDF-1.7\n", Some(Format::Pdf)),
            (b"8BPS\0\x01", Some(Format::Psd)),
            (b"8BPS\0\x02", Some(Format::Psd)),
            (b"CSFCHUNK\0\0\0\0", Some(Format::Clip)),
            (b"fLaC\0\0\0\x22", Some(Format::Flac)),
            (b"RIFF\0\0\0\0WAVEfmt ", Some(Format::Raw)),
            (b"RIFF\0\0\0\0WAVEfmt \x42\0\0\0\xff\xff\x02\0", Some(Format::Wem)),
            (b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x02\0", Some(Format::Raw)),
            (b"FORM\0\0\0\0AIFCFVER", Some(Format::Raw)),
            (&id3_flac, Some(Format::Flac)),
            (b"P5 2 1 255 \x00\x01", Some(Format::Raw)),
            (b"P5 2 1 255 \x00", None),
            (b"BM\0\0", None),
            (b"ID3\x04\0\0\0\0\0\x02xx\xff\xfb\x90\x00", Some(Format::Mp3)),
            (b"\xff\xfb\x90\x00", Some(Format::Mp3)),
            (b"\xff\xf3\x48\xc4", Some(Format::Mp3)),
            (b"\xff\xfd\x90\x00", None), // layer II
            (b"\xff\xd8\xff\xe0", Some(Format::Jpeg)),
            (&pe, Some(Format::Pe)),
            (b"MZ\x90\0", None),
            (&macho, Some(Format::MachO)),
            (&macho[..36], None),
            (&fat, Some(Format::MachO)),
            (&elf, Some(Format::Elf)),
            (&elf[..63], None),
            (&elf32, None), // its header's size that of a 64-bit one
            // a Java class file
            (b"\xca\xfe\xba\xbe\0\0\0\x34\0\x1d", None),
            (b"\x1f\x8b\x08\0", Some(Format::Gzip)),
            // a header, then the first block's: fixed, stored, dynamic
            (b"\x78\x9c\x03\x00", Some(Format::Zlib)),
            (b"\x78\xda\x01\x05\x00\xfa\xff", Some(Format::Zlib)),
            (b"\x78\x9d\x03\x00", None),
            (b"\x78\xbb\x03\x00", None), // preset dictionary
            // a header alone, a reserved block type, stored lengths that do not match, more
            // length or distance codes than there are
            (b"\x78\x9c", None),
            (b"\x78\x9c\x07\x00", None),
            (b"\x78\x9c\x01\x05\x00\xfb\xff", None),
            (b"\x78\x9c\xf5\x1c", None),
            (b"\x78\x9c\xed\x1e", None),
            (b"mozLz40\0\x10\0\0\0", Some(Format::Lz4)),
            (b"\x04\x22\x4d\x18\x64\x40", Some(Format::Lz4)),
            (b"mozLz4", None),
            (b"BZh91AY&SY", Some(Format::Bzip2)),
            (b"BZh9\x17\x72\x45\x38\x50\x90", Some(Format::Bzip2)),
            (b"BZh0\x17\x72\x45\x38\x50\x90", None),
            (b"PK\x03\x04\x14\0", Some(Format::Zip)),
            (b"PK\x05\x06", None),
            (b"hello", None),
            (b"", None),
        ];
        for &(d, f) in cases {
            assert_eq!(detect(d), f, "{d:x?}");
        }
        // files of tensors: of `torch.save` (a ZIP archive, its pickle first), safetensors
        let pth = aqr_tensors::synth::pth(1, 1);
        assert_eq!(detect(&pth), Some(Format::Pth));
        let mut zip = pth.clone();
        zip[30 + b"archive/data.".len()..][..3].copy_from_slice(b"txt");
        assert_eq!(detect(&zip), Some(Format::Zip));
        assert_eq!(detect(&aqr_tensors::synth::safetensors(1, 1)), Some(Format::Safetensors));
        assert_eq!(detect(b"\x02\0\0\0\0\0\0\0{}"), Some(Format::Safetensors));
        assert_eq!(detect(b"\x02\0\0\0\0\0\0\0[]"), None);
        assert_eq!(detect(b"\x03\0\0\0\0\0\0\0{}"), None);
        // a stream of dynamic blocks
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::new(9));
        std::io::Write::write_all(
            &mut z,
            &std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/src/detect.rs")).unwrap(),
        )
        .unwrap();
        let z = z.finish().unwrap();
        assert_eq!(z[2] >> 1 & 3, 2);
        assert_eq!(detect(&z), Some(Format::Zlib));
        // A database header, and the magic string in SQLite's code: a page size by chance,
        // the rest not what a header must have.
        let mut db = b"SQLite format 3\0".to_vec();
        db.extend_from_slice(&[0x10, 0, 1, 1, 0, 64, 32, 32, 0, 0, 0, 1, 0, 0, 0, 2]);
        assert_eq!(detect(&db), Some(Format::Sqlite));
        let mut code = b"SQLite format 3\0".to_vec();
        code.extend_from_slice(&[0x40, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(detect(&code), None);
        for (at, v) in [(18, 0), (19, 3), (21, 63), (22, 0), (23, 33)] {
            let mut d = db.clone();
            d[at] = v;
            assert_eq!(detect(&d), None, "byte {at}");
        }
    }

    /// A cpio archive of one member and the trailer, in each form.
    fn cpio(form: &str) -> Vec<u8> {
        let mut out = Vec::new();
        for (name, body) in [("a.txt", &b"hello"[..]), ("TRAILER!!!", &b""[..])] {
            let nul = name.len() + 1;
            match form {
                "newc" | "crc" => {
                    out.extend(if form == "newc" { b"070701" } else { b"070702" });
                    for v in [1u32, 0o100644, 0, 0, 1, 0, body.len() as u32, 0, 0, 0, 0, nul as u32, 0] {
                        out.extend(format!("{v:08x}").bytes());
                    }
                    out.extend(name.bytes());
                    out.push(0);
                    out.resize(out.len().next_multiple_of(4), 0);
                    out.extend(body);
                    out.resize(out.len().next_multiple_of(4), 0);
                }
                "odc" => {
                    out.extend(b"070707");
                    for (w, v) in [(6, 1u64), (6, 1), (6, 0o100644), (6, 0), (6, 0), (6, 1), (6, 0), (11, 0)] {
                        out.extend(format!("{v:0w$o}").bytes());
                    }
                    out.extend(format!("{nul:06o}{:011o}", body.len()).bytes());
                    out.extend(name.bytes());
                    out.push(0);
                    out.extend(body);
                }
                _ => {
                    let le = form == "le";
                    let w = |out: &mut Vec<u8>, v: u16| out.extend(if le { v.to_le_bytes() } else { v.to_be_bytes() });
                    w(&mut out, 0o070707);
                    for v in [1u16, 1, 0o100644, 0, 0, 1, 0, 0, 0, nul as u16, 0, body.len() as u16] {
                        w(&mut out, v);
                    }
                    out.extend(name.bytes());
                    out.push(0);
                    out.resize(out.len() + out.len() % 2, 0);
                    out.extend(body);
                    out.resize(out.len() + out.len() % 2, 0);
                }
            }
        }
        out
    }

    /// The forms of cpio: each is the format at the start; those of ASCII are found in other
    /// data (their magic is of 6 bytes), the binary ones not.
    #[test]
    fn cpio_magics() {
        for (form, anywhere) in [("newc", true), ("crc", true), ("odc", true), ("le", false), ("be", false)] {
            let d = cpio(form);
            assert_eq!(detect(&d), Some(Format::Cpio), "{form}");
            assert_eq!(starts(&d), anywhere.then_some(Format::Cpio), "{form} in other data");
            // a magic with a header cut short, or a name that does not end in a NUL
            let name = d.windows(5).position(|w| w == b"a.txt").unwrap();
            for cut in [3, 6, 20, 25, name, name + 5] {
                assert_eq!(detect(&d[..cut]), None, "{form} cut at {cut}");
            }
            assert_eq!(detect(&d[..name + 6]), Some(Format::Cpio), "{form} cut after the name");
        }
        // (the 7-digit "07070" of another thing)
        assert_eq!(detect(b"0707070707070707070707070707"), None);
        let mut d = cpio("newc");
        d[6 + 8 * 11..6 + 8 * 12].copy_from_slice(b"00000000");
        assert_eq!(detect(&d), None, "a name of no length");
    }

    /// A git pack and a Quake pak both start with `PACK`: the pack by its trailer, the other by
    /// a directory that fits the file; neither takes the other's.
    #[test]
    fn git_pack_or_quake_pak() {
        let fixture =
            std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../../codecs/aqr-git/tests/data/small.pack")).unwrap();
        assert_eq!(detect(&fixture), Some(Format::GitPack));
        // a Quake pak of one file: its directory at 12, one entry of 56 bytes of name, offset, size
        let body = b"quake data";
        let mut pak = b"PACK".to_vec();
        pak.extend(((12 + body.len()) as u32).to_le_bytes());
        pak.extend(64u32.to_le_bytes());
        pak.extend(body);
        let mut name = b"maps/e1m1.bsp".to_vec();
        name.resize(56, 0);
        pak.extend(name);
        pak.extend(12u32.to_le_bytes());
        pak.extend((body.len() as u32).to_le_bytes());
        assert_eq!(detect(&pak), Some(Format::QuakePak));
        // (cut, so that its directory is past the end, it is neither)
        assert_eq!(detect(&pak[..pak.len() - 1]), None);
        assert_eq!(detect(&pak[..11]), None);
        // (a git pack is told by its header and its object count, not by its trailer, which the
        // recompressor checks)
        let mut bad = fixture.clone();
        *bad.last_mut().unwrap() ^= 1;
        assert_eq!(detect(&bad), Some(Format::GitPack));
    }

    /// Lines of text are JSON lines where they are, a table where fields are separated alike on
    /// each line, else text; text too short is nothing.
    #[test]
    fn jsonl_xsv_text() {
        let jsonl: String =
            (0..600).map(|i| format!("{{\"id\":{i},\"name\":\"item {}\",\"ok\":true}}\n", i * 7)).collect();
        assert_eq!(detect(jsonl.as_bytes()), Some(Format::Jsonl));
        let csv: String = (0..1500).map(|i| format!("{i},item {},{}.5\n", i * 7, i % 11)).collect();
        assert_eq!(detect(csv.as_bytes()), Some(Format::Xsv));
        let prose: String = (0..6000)
            .map(|i| {
                format!(
                    "This is line {i} of some prose {}which is no table but words.
",
                    "and so on ".repeat(i % 5)
                )
            })
            .collect();
        let min = aqr_wrt::formula::MIN_LEN;
        assert!(prose.len() > min);
        assert_eq!(detect(prose.as_bytes()), Some(Format::Text));
        assert_eq!(detect(&prose.as_bytes()[..min]), Some(Format::Text));
        assert_eq!(detect(&prose.as_bytes()[..min - 1]), None);
        // (JSON lines cut into fields at its commas would be a table too: the lines first)
        assert!(aqr_xsv::formula::starts(jsonl.as_bytes()) || detect(jsonl.as_bytes()) == Some(Format::Jsonl));
        // the least length of each: 16 KiB
        let lines = jsonl.as_bytes();
        assert_ne!(detect(&lines[..aqr_jsonl::formula::MIN_LEN - 1]), Some(Format::Jsonl));
        assert_eq!(detect(&lines[..aqr_jsonl::formula::MIN_LEN]), Some(Format::Jsonl));
        // told from the start: a line broken further on is the recompressor's to turn down
        let mut broken = jsonl.clone().into_bytes();
        broken[jsonl.len() / 2] = b'#';
        assert_eq!(detect(&broken), Some(Format::Jsonl));
        // (too short, none; binary, none)
        assert_eq!(detect(b"{\"a\":1}\n"), None);
        assert_eq!(detect(&aqr_common::rng::noise(5000)), None);
    }

    /// XML (not HTML) of at least the least length is [`Format::Xml`], else text.
    #[test]
    fn xml_not_html() {
        let body: String = (0..12000).map(|i| format!("<item id=\"{i}\"><name>n{}</name></item>\n", i * 7)).collect();
        let xml = format!("<?xml version=\"1.0\"?>\n<items>\n{body}</items>\n");
        assert!(xml.len() > aqr_xml::formula::MIN_LEN);
        assert_eq!(detect(xml.as_bytes()), Some(Format::Xml));
        let bom = [&b"\xef\xbb\xbf"[..], xml.as_bytes()].concat();
        assert_eq!(detect(&bom), Some(Format::Xml));
        assert_ne!(detect(&xml.as_bytes()[..aqr_xml::formula::MIN_LEN - 1]), Some(Format::Xml));
        // (HTML's void elements are never closed: the contexts would drift)
        let html = format!("<!DOCTYPE html>\n<html><body>\n{body}</body></html>\n");
        assert_eq!(detect(html.as_bytes()), Some(Format::Text));
        let html = format!("<HTML>\n{body}</HTML>\n");
        assert_eq!(detect(html.as_bytes()), Some(Format::Text));
        // (binary data after the tag is not text)
        let mut bin = xml.clone().into_bytes();
        (0..bin.len() / 50).for_each(|i| bin[i * 50 + 3] = 0);
        assert_ne!(detect(&bin), Some(Format::Xml));
    }
}
