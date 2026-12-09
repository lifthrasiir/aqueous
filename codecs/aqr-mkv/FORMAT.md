# The formula of a Matroska file

aqr-mkv has no module: the formula of a Matroska or WebM file is slices of two streams and outputs
of its tracks' recompressors, the root a concatenation of them. This document tells what the streams hold, for whoever reads or
recompresses the formula.

## What it reads

The EBML header (DocType `webm` or `matroska`), then the Segment's elements: the Tracks' entries
for the video tracks (TrackType 1), and the Clusters (of known or unknown size) for their
SimpleBlocks and the Blocks of BlockGroups. A block's frame is all of it after the track
number, timecode and flags (its lacing, if any, as it is); a SimpleBlock with the keyframe
flag of a video track is a keyframe. The walk stops at the first element that does not read or
passes the end of the data; the bytes from there are kept as they are.

The Tracks' entries tell each track's CodecID, CodecPrivate and whether it has ContentEncodings.
A block's lacing (Xiph's, fixed or EBML's) is read for the length of its header: the frames laced
follow it one after the other, the block's *payload*.

A file is taken where its frames seen before (of 256 bytes or more) come to a hundredth of it or
64 KiB, whichever is more, and to more than the formula's description takes, or where its tracks
taken (*Tracks*) save a hundredth of it.

## Streams

| stream | class | content | what |
|---|---|---|---|
| 0 | `mkv/data` | no | the file's bytes in order, but for the keyframes of its video tracks and the frames seen before |
| 1 | `mkv/keys` | no | the keyframes of its video tracks, each the first time it is seen, in order |

A frame is a block's bytes after its track number, timecode and flags (*What it reads*).
Of the frames of 256 bytes or more, in the file's order:

- one with the same bytes as one before is a slice of where that one is, in either stream;
- else a keyframe of a video track is put at the end of stream 1, and the root slices it there;
- else it stays in stream 0 with the bytes around it.

The root is the concatenation of those slices, the outputs of the tracks taken (*Tracks*) and the
slices of stream 0 between them, adjacent slices of stream 0 merged. Stream 1 may be empty.

## Tracks

A track of CodecID `A_FLAC`, `A_AC3` or `A_MPEG/L3` without ContentEncodings, of a number no
other track has, whose blocks' lacing all reads, has an *elementary stream*: its blocks' payloads
one after the other, after its CodecPrivate for FLAC (`fLaC` and the metadata blocks, which must
be there). The stream is the recompressor's input:

| CodecID | recompressor | the stream's node |
|---|---|---|
| `A_FLAC` | aqr-flac | its formula (`flac-recons`), embedded |
| `A_AC3` | aqr-ac3 | `ac3-recons` of the coded stream (`ac3/frames`) |
| `A_MPEG/L3` | aqr-mp3 | its formula (`mp3-recons`), embedded |

The node is split (a Split instruction) into the CodecPrivate and the payloads, each an output in
the root where it is in the file; the track's frames stay out of the frames seen before. A track
is taken where its recompressor's streams come to less than the stream (aqr-ac3 at most 0.97 of
it, its first 2 MiB tried first where it is longer than 4 MiB; aqr-mp3 by its own measure).

## Design notes

- A track's frames go to the recompressors' own modules as one stream, its node split, rather than
  to a module of Matroska: the codecs' streams are self-delimiting (FLAC's and AC-3's frames,
  MP3's headers), so the block's header and lacing stay in stream 0 and nothing is derived. The
  cost is an output for each block and a slice of stream 0 between in the description, and the
  whole stream made before it is split.
- Rejected: a track cut into pieces of 16 MiB of payloads (4 MiB alike), each an application and
  a split of its own, to bound the decoder's memory. `aqr -K`'s heap peak did not follow the
  pieces: `mari.mka` (207 MB, its AC-3 to 0.876) 710 -> 704 MB, `mari.mkv` 1.20 -> 1.19 GB, both
  in one archive 2.78 -> 2.51 GB (over the 2 GB budget either way; the decoder counted 0 B of the
  budget taken, 505 MB of the peak by work, whatever the pieces). The archive grew 1 KB (0.5 MB
  in pieces of 4 MiB) and took longer, `mari.mka` 28.5 / 32.4 -> 51.3 / 36.8 s, the pieces'
  applications run one after another where aqr-ac3 runs its chunks of one at once. What the peak
  is made of (the stream made whole for its split, the outputs and the file) is the decoder's.
- Vorbis is not taken this way: aqr-vorbis rebuilds packets each after a 16-bit length, which a
  Matroska file does not hold (the block's size does); the lengths would be outputs to drop.
- Tracks saving less than a hundredth of the file are not taken: the FLAC of 5 BD rips (1.24 GB,
  16% of it the audio) came to 0.986 of itself, the files 0.16% less, archived in 2.5 times the
  time (the whole file weighed against the formula by aqr-compress).
- Rejected: the video tracks' keyframes kept in stream 0 where nothing is seen before (a file
  taken for its tracks alone): `mari.mka` and `.mkv` archived 2.0 MB larger (831.9 -> 833.9 MB),
  the BD rips 40 KB smaller; stream 0 of such a file also marked compressed (not compressed
  again): 3.5 MB larger, about 10% faster.

- The keyframes are a stream of their own so that those alike but not the same (another picture now
  and then, the same one coded again at another quality) are next to each other for zstd; the frames
  between keyframes (a few dozen bytes each) and the audio stay in stream 0, as a slice for each
  would cost more than they compress to.
- Rejected: a stream each for the frames between keyframes, the audio and the Matroska elements: a
  slice for each made the formula about 3 bytes a frame (2.1 MB for an hour), the result the same
  as with the keyframes apart alone.
- aqr-compress weighs the formula against the file by compressing both; most of the compression
  instructions are zstd's. Unweighed (as aqr-ppmd's is) they halve but 1 MB more is archived, as
  the streams then compress less (a 21.6 MB file alone 12.43 -> 13.42 MB); why is not known.
