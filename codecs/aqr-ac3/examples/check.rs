//! Codes the audio of an AVI (the `01wb` chunks as one byte stream), or an `.ac3` file, and rebuilds it by the
//! module's code, natively: `aqr-ac3-check FILE.avi|FILE.ac3 [CHUNKS [THREADS]]` (CHUNKS of an AVI's audio, or
//! megabytes of an `.ac3`; THREADS 4 by default).
use std::time::Instant;

fn chunks(data: &[u8], limit: usize) -> Vec<u8> {
    let mi = data.windows(4).position(|w| w == b"movi").expect("movi") + 4;
    let mut pos = mi;
    let mut out = Vec::new();
    let mut n = 0;
    while pos + 8 <= data.len() && n < limit {
        let id = &data[pos..pos + 4];
        let sz = u32::from_le_bytes(data[pos + 4..pos + 8].try_into().unwrap()) as usize;
        if id == b"LIST" {
            pos += 12;
            continue;
        }
        if pos + 8 + sz > data.len() {
            break;
        }
        if id == b"01wb" {
            out.extend_from_slice(&data[pos + 8..pos + 8 + sz]);
            n += 1;
        }
        pos += 8 + sz + (sz & 1);
    }
    out
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let data = std::fs::read(&args[1]).unwrap();
    let limit: usize = args.get(2).map_or(usize::MAX, |s| s.parse().unwrap());
    let threads: usize = args.get(3).map_or(4, |s| s.parse().unwrap());
    let stream = match data.starts_with(b"RIFF") {
        true => chunks(&data, limit),
        false => data[..data.len().min(limit.saturating_mul(1 << 20))].to_vec(),
    };
    let t = Instant::now();
    let coded = aqr_ac3::formula::encode_with(&stream, threads).expect("compressible");
    let te = t.elapsed();
    let t = Instant::now();
    let back = aqr_ac3::formula::decode(&[], &[&coded], stream.len() as u64, threads).unwrap();
    let td = t.elapsed();
    let serial = aqr_ac3::module::decode_serial(&[], &[&coded], stream.len() as u64, 1).unwrap();
    assert!(serial == stream, "serial decode differs");
    println!(
        "{} -> {} bytes ({:.2}%), {}; encode {:.1}s decode {:.1}s",
        stream.len(),
        coded.len(),
        100.0 * coded.len() as f64 / stream.len() as f64,
        if back == stream { "identical" } else { "DIFFERENT" },
        te.as_secs_f64(),
        td.as_secs_f64()
    );
}
