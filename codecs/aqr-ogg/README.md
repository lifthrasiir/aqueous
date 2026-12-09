# aqr-ogg

Ogg files rebuilt bit for bit from their logical streams' packets and the layout of their
pages. The module `ogg-recons` derives each page's lacing values from its stream's packets and
its CRC from the page; the layout holds only each page's stream, lacing values' count and the
flags and numbers that differ from a muxer's prediction. A Vorbis stream's audio packets go
to aqr-vorbis's `vorbis-recons`, a FLAC stream's metadata blocks and frames to aqr-flac's
`flac-recons`. [FORMAT.md](FORMAT.md) specifies the module and
[its design notes](FORMAT.md#design-notes) say how it works.

```sh
cargo run -r -p aqr-ogg --example aqr-ogg-check -- FILE...   # encoded, decoded; streams by class
```

## What is taken

Ogg files of Vorbis or FLAC (`.oga`, FLAC's Ogg mapping). Of other streams (Opus, Theora) the
layout and the packets framed are no smaller than the pages once compressed, so files of only
those are kept as they are. Pages are
taken from the start of a file up to the first that is not whole or of a wrong CRC; what
follows is kept as it is.

## Results

12 Ogg Vorbis files (libvorbisenc with libogg, and ffmpeg's muxer; 49.14 MB): 0.932 through
`aqr` (`zstd -3`: 0.999). The layout is about 5 bytes a page before compression.

8 Ogg FLAC files made of 4 of aqr-flac's corpus (3 of 16 bits, 1 of 24), each by `flac --ogg
-5` (libFLAC 1.5.0, from the decoded samples) and by ffmpeg 4.2's muxer (`-c:a copy`), 181.24
MB: 1.000 -> 0.972 through `aqr` (16 threads, Ryzen 7 9700X). Those muxed by ffmpeg archive to
within 0.1% of the FLAC files they were muxed from (the framing's lengths and the layout),
compressing at 22-36 MB/s (the FLAC files 50-78 MB/s: the verify of the split application) and
testing as fast (`-K`, 118 MB/s against 120 MB/s).

## Tests

- `tests/ogg.rs` (`tests/data`): files rebuilt from their formulas: libvorbisenc and libogg,
  ffmpeg's muxer (Vorbis and Opus), FLAC's (through aqr-flac), chained and grouped streams,
  data after the pages; FLAC streams with packets of every length among their frames.
- `tests/edge.rs`: Vorbis streams over the size of a piece and with packets of a chunk and
  more, Opus packets of every TOC code, a decoder given lengths and counts the data cannot hold.

## Left

- **Opus.** No recompressor; the pages are kept as they are. Its packets' lengths in a stream
  of their own would save about 2 bytes of 300 a packet (a new version of `ogg-recons`); there
  are no Ogg Opus files to measure on here.
- **FLAC's granule positions.** A FLAC stream has no predictor (§5.2), so the layout holds
  every page's granule position (a few bytes a page of 4 to 16 KB); a predictor from the frames'
  block sizes would need a new version of `ogg-recons`.
