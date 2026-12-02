# aqr-pe

The shared reader of PE images (PE32 and PE32+): `PeImage` over a slice of a file (the MZ and PE
headers, the optional header, the data directories, the section table, the end of the data of
the headers and sections, where the overlay starts) and `MappedImage` over the bytes of a mapped image
(RVAs: its import descriptors and thunks). Nothing depends on it but the readers: no
dependencies, `no_std`, no allocation; every read is bounds-checked and answers `None` or an
error, since it parses untrusted files (the encoder's inputs, the archive locator, the
self-extracting stub). Code that writes images (aqr-ld's `pemerge`, aqr-sfx's `pe`) keeps its
own edits on top of what it reads here.

## Status

- Used by aqr-archive (`locate`), aqr-compress (`extent`), aqr-sfx (`pe`), aqr-sfx-shim, aqr-blob (`load`, `take_crt`) and aqr-ld (`pemerge`, `unwind`;
  `pemerge::imports` and the exports read through the file's own RVA mapping, which `MappedImage`
  does not have).
- Left: `codecs/aqr-exe/src/format/pe.rs` (a module's own parsing; its bytes would change).
