# aqr-mkv

Matroska and WebM files (`.mkv`, `.webm`, `.mka`, `.mk3d`, `.mks`) taken apart by their frames,
the frames seen before held once, and the frames of FLAC, AC-3 and MP3 tracks rebuilt by those
codecs' recompressors. There is no module of its own: the file is slices of two streams, the
keyframes of its video tracks and the rest of its bytes, a frame seen before is a slice of where
it was first, and the frames of a track taken are outputs of its recompressor's formula (aqr-flac,
aqr-ac3, aqr-mp3), the track's frames one after the other, split. `FORMAT.md` specifies the
streams, and how it works.

What it is for is the video of a still picture, as music is often uploaded to YouTube: the
encoder codes the same picture again at each keyframe, byte for byte the same, and those keyframes
are most of the video's bytes. The frames are not decoded (VP9 and AV1 alike).

```sh
cargo run -r -p aqr-mkv --example aqr-mkv-check -- FILE...   # frames, repeated, streams
```

## What is taken

Matroska and WebM files (`.mkv`, `.webm`, `.mka`, `.mk3d`, `.mks`) whose frames seen before (of 256
bytes or more) come to a hundredth of the file or 64 KiB, whichever is more, and to more than the
formula's description takes, or whose tracks of `A_FLAC`, `A_AC3` and `A_MPEG/L3` (without
ContentEncodings, laced or not) come to a hundredth of the file less by their recompressors; else
the file is stored as it is. Not taken: MP4.

## Results

Apple M4, all threads, 2026-10-31, `cargo aqr -c` on 11 WebM files from YouTube of 2025 (VP9 or
AV1 with Opus; 9 still pictures with music, 2 moving), 738.08 MB:

| | before (stored) | after |
|---|---|---|
| archived | 738.08 MB | 392.26 MB (0.531; `zstd -3 --long=27` 0.532) |
| compressed in | 0.65 s | 1.81 s |
| tested (`aqr -K`, then `-t`) | | 0.28 s |
| peak resident | 1.47 GB | 1.94 GB |

A still picture's file comes to 0.32 to 0.67 of itself; most of what is left is its Opus audio.
The two moving videos are not taken.

Tracks' frames to their recompressors, 16 threads on Windows (busy with other work), 2026-12-09,
`cargo aqr` (before: stored):

| files | before | after | compressed in | tested (`-K`) |
|---|---|---|---|---|
| 20 MP3 files of FMA remuxed into `.mka` by ffmpeg (`-c copy`) | 18.18 MB | 15.86 MB (0.872) | 0.1 -> 1.2 s | 0.0 -> 0.07 s |
| aqr-div3's `mari.avi` remuxed into `.mka` (its 5.1 AC-3 at 384 kbps) and `.mkv` (with its DivX 3 video) | 885.88 MB | 831.93 MB (0.939) | 6.4 -> 53 s | 0.3 -> 29 s |
| 5 BD rips of H.264 and FLAC (mkvmerge, the FLAC laced) | 1241.57 MB | the same: not taken | the same | |
| H.264 with AC-3 of 512 kbps (mkvmerge), VP8 with Vorbis | 68.37 MB | the same | 0.46 -> 0.6 s | |

The AC-3 audio comes to 0.876 of itself, as aqr-div3's; its decoding is aqr-ac3's (its 206 MB in 22
s on one thread), and the files' heap peak in `-K` went 0.89 -> 2.78 GB (the track's stream is made
whole before it is split). The FLAC of the BD rips came to 0.986 of itself, 0.16% of the files for
2.5 times the time, so tracks are taken only where they save a hundredth of the file. An AC-3 track
whose first 2 MiB do not come to 0.97 by aqr-ac3 is not coded (512 kbps stereo came to 0.985).

## Tests

- `tests/edge.rs`: lacing, blocks in groups, unknown sizes, tracks numbered by 2 or more bytes,
  several Segments, bytes after the last, damaged files.
- `tests/tracks.rs`: FLAC, MP3 and AC-3 tracks (files made in the test of aqr-flac's,
  aqr-mp3's and aqr-div3's test files cut into blocks, laced each way in turn, with a video track
  of repeated keyframes), tracks not taken (ContentEncodings, no CodecPrivate, other codecs),
  damaged files.
- Unit tests of the walk and the formula (`cargo rt -p aqr-mkv`); aqr-compress's
  `mkv_keyframes_once` archives a WebM file of a still picture.

## Left

- **Opus audio.** It is most of what remains of a still picture's file (68.6 MB of the 75.6 MB of
  the longest); there is no recompressor (aqr-ogg leaves Opus as it is too).
- **Keyframes alike but not the same.** Near-duplicate pictures beyond what zstd finds need the
  codec decoded.
- **Unweighed formula.** Taking the formula without weighing it by compressing both halves the
  compression instructions but archives 1 MB more on the 11 files; why is not known.
- **Other tracks.** Vorbis (`A_VORBIS`: aqr-vorbis's packets each after a 16-bit length, which
  are not in the file; common in older WebM), PCM (`A_PCM/*`, aqr-raw), E-AC-3, ProRes and
  DivX 3 in Matroska (none found here); attached fonts and subtitles as streams of their own.
- **MP4.** `.mp4`, `.m4v`, `.mov`: the same idea over `stsz`/`stco`, its samples by track.
