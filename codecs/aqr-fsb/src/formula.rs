//! aqr-fsb as formulas (see aqr-formula): an FSB5 bank as its head and its samples' data, each a
//! stream of its own (FORMAT.md §2), so that the samples banks share are stored once and the
//! samples of a codec are compressed together. Vorbis samples whose setup the database has are
//! rebuilt by aqr-vorbis's module from the record of their packets' values (§3), IMA ADPCM
//! samples by aqr-ima's from the record of their blocks (§4), 16-bit PCM samples by aqr-raw's
//! `pcm-recons` (§5), MPEG samples by aqr-mp3's `mp3-recons` (§6).

use aqr_formula::{Formula, Node};
use aqr_vorbis::setup::Ident;

use crate::fsb5::{CHUNK_VORBIS, Codec, Header, Layout};

pub use crate::fsb5::{extent, sample_sums, starts};

/// FMOD's Vorbis block sizes.
const BLOCKSIZES: [usize; 2] = [256, 2048];
/// Bytes of an Xbox ADPCM block per channel.
const XBOX_ADPCM: usize = 36;

/// The class of the streams of samples of `codec`.
fn class(codec: Codec) -> &'static str {
    match codec {
        Codec::Pcm16 => "fsb5/pcm16",
        Codec::ImaAdpcm => "fsb5/ima-adpcm",
        Codec::Mpeg => "fsb5/mpeg",
        Codec::Vorbis => "fsb5/vorbis",
        Codec::Other(_) => "fsb5/data",
    }
}

/// A Vorbis sample's packets as aqr-vorbis's node and the bytes it takes, with the setup the
/// database gives its CRC-32 (a row, else each candidate of the search in turn).
fn vorbis(f: &mut Formula, d: &[u8], h: &Header, data: &[u8]) -> Option<(Node, usize)> {
    let crc = u32::from_le_bytes(h.chunk(d, CHUNK_VORBIS)?.get(..4)?.try_into().ok()?);
    let db = aqr_vorbis::setups::database().ok()?;
    let ident = Ident { channels: h.channels, blocksizes: BLOCKSIZES, stripped: false };
    db.lookup(crc).into_iter().find_map(|c| {
        let setup = db.assemble(c.skeleton, &c.ends).ok()?;
        aqr_vorbis::formula::packets(f, &setup, ident, data)
    })
}

/// A 16-bit PCM sample's whole sample frames (little-endian, its header's channels
/// interleaved) as aqr-raw's `pcm-recons`, and the bytes they take.
fn pcm16(f: &mut Formula, h: &Header, data: &[u8], threads: usize) -> Option<(Node, usize)> {
    let fmt = aqr_raw::audio::pcm::Format { channels: h.channels, bytes: 2, big_endian: false, unsigned: false };
    if !fmt.valid() {
        return None;
    }
    let used = data.len() / (2 * h.channels) * (2 * h.channels);
    Some((aqr_raw::formula::pcm::apply(f, &data[..used], fmt, threads)?, used))
}

/// The class of the stream of what follows the part of a sample of `codec` that its module
/// takes.
fn end_class(codec: Codec) -> &'static str {
    match codec {
        Codec::Vorbis => "fsb5/vorbis-end",
        Codec::Pcm16 => "fsb5/pcm16-end",
        _ => "fsb5/ima-end",
    }
}

/// The formula of the FSB5 bank `input`, or None where it does not start with one. What
/// follows the bank is kept as it is. The same whatever `threads` is.
pub fn encode(input: &[u8], threads: usize) -> Option<Formula> {
    let l = Layout::of(input)?;
    // each sample's formula, made apart (its root, and its streams)
    let samples = aqr_common::pool::par_map(l.samples.len(), threads, |i| {
        let data = &input[l.samples[i].clone()];
        let mut f = Formula::default();
        let made = match l.codec {
            Codec::Vorbis => vorbis(&mut f, input, &l.headers[i], data),
            Codec::ImaAdpcm => aqr_ima::codec::Layout::new(l.headers[i].channels, XBOX_ADPCM)
                .and_then(|layout| aqr_ima::formula::blocks(&mut f, layout, data)),
            Codec::Pcm16 => pcm16(&mut f, &l.headers[i], data, threads),
            Codec::Mpeg => aqr_mp3::formula::encode(data, threads).map(|m| (f.embed(m), data.len())),
            _ => None,
        };
        f.root = match made {
            Some((node, used)) if used < data.len() => {
                Node::concat([node, f.push(end_class(l.codec), data[used..].to_vec())])
            }
            Some((node, _)) => node,
            None => f.push(class(l.codec), data.to_vec()),
        };
        f
    });
    let mut f = Formula::default();
    let mut parts = vec![f.push("fsb5/head", input[..l.head].to_vec())];
    for s in samples {
        parts.push(f.embed(s));
    }
    if l.len() < input.len() {
        parts.push(f.push("fsb5/tail", input[l.len()..].to_vec()));
    }
    f.root = Node::concat(parts);
    Some(f)
}
