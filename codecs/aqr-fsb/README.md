# aqr-fsb

FMOD's FSB5 sound banks. FSB5 keeps a Vorbis stream without its setup header, only the CRC-32 of
the header it was encoded with, which aqr-vorbis's setup database finds. The bank is split into a
stream per sample: Vorbis samples are rebuilt by aqr-vorbis's module from the records of their
packets' values with their setups from the database, IMA ADPCM samples by aqr-ima's from the
records of their blocks, 16-bit PCM samples by aqr-raw's `pcm-recons`, MPEG samples by
aqr-mp3's `mp3-recons`. [FORMAT.md](FORMAT.md) specifies the split (§2), the Vorbis samples
(§3), the IMA ADPCM samples (§4), the PCM ones (§5) and the MPEG ones (§6); the database is
aqr-vorbis's FORMAT.md §8.

```sh
aqr-fsb vorbis FILE... | -    # Vorbis samples parsed, written back, recoded; bits by field
aqr-fsb ima FILE... | -       # IMA ADPCM samples recoded and back; size and speed
```

## Results

See aqr-vorbis (The Crew's banks: 90.7-93.2% of the framed packets) and aqr-ima (57.8% of the
blocks).

Banks of Unity's audio clips (in `.resource` and `.resS` files) pad their samples' headers with
3 to 28 zeros, which were not taken before: of the Steam games installed here, 18,600 Vorbis
banks of 7.2 GB, 2,200 PCM ones of 2.5 GB and 1,000 IMA ADPCM ones of 32 MB, against 4,150
Vorbis banks of 7.0 GB unpadded (FMOD's own `.bank` files among them). Taking them, `aqr -c`
(16 threads, Ryzen 7 9700X) of banks cut from the games' files:

| Set | Before | After |
|---|---|---|
| Vorbis, 895 banks of 17 games, 301.99 MB (75.5 MB unpadded) | 291.11 MB, 2.7 s | 275.00 MB (-5.5%), 4.4 s |
| IMA ADPCM, 1,027 banks of 8 games, 32.63 MB (all padded) | 19.61 MB, 0.27 s | 16.59 MB (-15.4%), 1.5 s |

The heap peak of the Vorbis set went 0.92 -> 1.89 GB (of the budget of 2 GB), as many more
samples are recoded at once.

16-bit PCM samples (Unity's audio clips of "PCM" compression), through aqr-raw's
`pcm-recons`: 772 banks of 25 games, 400.22 MB, `aqr -c` 289.47 MB (72.3%: not taken before,
aqr-compress's model of records) -> 131.67 MB (32.9%), 2.9 -> 3.2 s (one bank of 90 MB, one
sample, 2.2 s of it), heap peak 0.56 -> 0.89 GB; `aqr -K` 0.24-0.42 -> 0.73-0.75 s (540 MB/s),
heap peak 0.17 -> 0.35 GB.

MPEG samples (codec 11), through aqr-mp3: the only game installed here with them (ibb & obb,
FMOD's `.bank` files, 29 banks of 503 MB), 13 of its banks, 168.78 MB, `aqr -c` 160.96 MB
(95.4%) -> 156.66 MB (92.8%), 1.25 -> 1.5-1.65 s, heap peak 174 -> 202 MB; `aqr -K` 0.03-0.11
-> 0.53-0.57 s (300 MB/s). The frames, of 256 kbit/s, leave aqr-mp3 less than music files
do (its streams 91.5% of the samples).

## Tests

- `tests/fsb5.rs`: banks made here: layout, recognition by the start, non-banks, the formula of
  their head and samples giving them back (Vorbis through the module, IMA ADPCM, 16-bit PCM,
  MPEG of aqr-mp3's test data, version 0, samples' headers padded).

## Left

- **FADPCM (codec 16), PCM of 8, 24 or 32 bits or of floats**: none in the banks of the games
  installed here (of 26,000 banks: Vorbis, 16-bit PCM, IMA ADPCM and MPEG only).
