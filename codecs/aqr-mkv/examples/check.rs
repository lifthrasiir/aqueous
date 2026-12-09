//! Matroska and WebM files encoded and given back: per file the bytes, the frames and those
//! seen before, the stream, the slices of the formula, and the time.
//!
//! cargo run -r -p aqr-mkv --example aqr-mkv-check -- FILE...

use std::time::Instant;

use aqr_archive::Evaluate;
use aqr_formula::Node;

/// The modules of the formulas aqr-mkv embeds, natively.
fn modules(a: &aqr_formula::Apply, i: &[&[u8]]) -> aqr_formula::Result<Vec<u8>> {
    let err = |e: &dyn std::fmt::Display| aqr_formula::Error(e.to_string());
    let r: Vec<&[u8]> = a.resources.iter().map(|r| &r[..]).collect();
    match a.module.name {
        "ac3-recons" => aqr_ac3::formula::decode(&a.params, i, a.len, 1).map_err(|e| err(&e)),
        "mp3-recons" => aqr_mp3::formula::decode(&a.params, &r, i, a.len, 1).map_err(|e| err(&e)),
        "flac-recons" => aqr_flac::formula::decode(&a.params, &r, i, a.len, 1).map_err(|e| err(&e.0)),
        m => panic!("{m}"),
    }
}

fn main() {
    let (mut all, mut stored) = (0usize, 0usize);
    for path in std::env::args().skip(1) {
        let d = std::fs::read(&path).unwrap();
        let w = aqr_mkv::walk(&d);
        for t in &w.tracks {
            let n = w.frames.iter().filter(|f| f.track == t.number);
            let laced = n.clone().filter(|f| f.laced != Some(0)).count();
            println!(
                "  track {} type {} {} private {:?} encoded {}: {} blocks, {laced} laced",
                t.number,
                t.kind,
                String::from_utf8_lossy(&t.codec),
                t.private.as_ref().map(|r| r.len()),
                t.encoded,
                n.count()
            );
        }
        if let Ok(dir) = std::env::var("AQR_MKV_TRACKS") {
            // (each track's payloads, one after the other, for experiments)
            let name = std::path::Path::new(&path).file_name().unwrap().to_string_lossy().into_owned();
            for t in &w.tracks {
                let mut s = t.private.clone().map_or(Vec::new(), |r| d[r].to_vec());
                for f in w.frames.iter().filter(|f| f.track == t.number) {
                    s.extend_from_slice(&d[f.payload().unwrap_or(f.span.clone())]);
                }
                std::fs::write(std::path::Path::new(&dir).join(format!("{name}.{}", t.number)), s).unwrap();
            }
        }
        let frames = w.frames;
        let framed: usize = frames.iter().map(|f| f.span.len()).sum();
        if let Ok(dir) = std::env::var("AQR_WEBM_DUMP") {
            // (the frames as lines of start, end, track and flags, for experiments)
            let name = std::path::Path::new(&path).file_name().unwrap().to_string_lossy().into_owned();
            let lines: String = frames
                .iter()
                .map(|f| format!("{}\t{}\t{}\t{}\n", f.span.start, f.span.end, f.track, f.flags))
                .collect();
            std::fs::write(std::path::Path::new(&dir).join(name + ".tsv"), lines).unwrap();
        }
        let t = Instant::now();
        let f = aqr_mkv::formula::encode(&d, 1);
        let e = t.elapsed().as_secs_f64();
        let Some(f) = f else {
            println!("{path}: {} B, {} frames of {framed} B: not taken", d.len(), frames.len());
            (all, stored) = (all + d.len(), stored + d.len());
            continue;
        };
        let t = Instant::now();
        assert!(f.eval(&modules).unwrap() == d, "{path}");
        let de = t.elapsed().as_secs_f64();
        let slices = match &f.root {
            Node::Concat(ns) => ns.len(),
            _ => 1,
        };
        let (rest, keys) = (f.streams[0].data.len(), f.streams[1].data.len());
        let s: usize = f.streams.iter().map(|s| s.data.len()).sum();
        println!(
            "{path}: {} B, {} frames of {framed} B -> {s} B ({:.2}%; data {rest} B, keyframes {keys} B, {} shared), {slices} slices; {:.1} s, decoded {:.1} s",
            d.len(),
            frames.len(),
            100.0 * s as f64 / d.len() as f64,
            f.shared.len(),
            e,
            de
        );
        (all, stored) = (all + d.len(), stored + s);
    }
    println!("all: {all} -> {stored} B ({:.2}%)", 100.0 * stored as f64 / all.max(1) as f64);
}
