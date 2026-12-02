//! `.lzma` files (LZMA-alone): `coding`, the stream made again by [`aqr_lzma::canonical`], whose
//! record by aqr-lzma is a few percent of XZ Utils' streams'. The 13 bytes of header (properties,
//! dictionary size, size of the data) are kept as they are; so is the end marker, where the stream
//! had one (a known size may have one too). A file with anything after the stream is kept as it is.

use aqr_lzma::{alone, canonical, lzma};

use crate::Options;

pub(super) fn coding(d: &[u8], _: &Options) -> Result<Option<Vec<u8>>, String> {
    let h = alone::parse(d).ok_or("not an LZMA-alone header")?;
    let body = &d[alone::HEADER..];
    let max = super::MAX_DATA.get();
    let dec = lzma::decode(body, h.props, h.size, max).map_err(|_| "a stream not decoded, or over lossy:max-data")?;
    if dec.data.len() >= max {
        return Err("over lossy:max-data of data".into());
    }
    if dec.used != body.len() {
        return Err("data after the stream".into());
    }
    let mut r = d[..alone::HEADER].to_vec();
    aqr_common::allowance::check();
    r.extend(canonical::lzma(&dec.data, h.props, h.dict, dec.marker));
    aqr_common::allowance::check();
    Ok((r[..] != d[..]).then_some(r))
}
