# aqr-fsb

FMOD's FSB5 sound banks. FSB5 keeps a Vorbis stream without its setup header, only the CRC-32 of
the header it was encoded with, which aqr-vorbis's setup database finds. The bank is split into a
stream per sample: Vorbis samples are rebuilt by aqr-vorbis's module from the records of their
packets' values with their setups from the database, IMA ADPCM samples by aqr-ima's from the
records of their blocks. [FORMAT.md](FORMAT.md) specifies the split (§2), the Vorbis samples
(§3) and the IMA ADPCM samples (§4); the database is aqr-vorbis's FORMAT.md §8.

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

## Tests

- `tests/fsb5.rs`: banks made here: layout, recognition by the start, non-banks, the formula of
  their head and samples giving them back (Vorbis through the module, IMA ADPCM, version 0).

## Left

- Nothing known.
