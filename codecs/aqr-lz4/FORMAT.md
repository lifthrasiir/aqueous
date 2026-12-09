# The `lz4-recons` module

This document specifies the module `lz4-recons` of aqr-formula entry formulas. The module
rebuilds an LZ4 block or LZ4 frame from the data it holds: its output is what liblz4 1.10.0
gives for that data at a fast level. The document is meant to be complete: an implementation
of the module can be written from it alone. Sections marked *(encoder)* describe the choices
this implementation makes when it builds formulas; the module does not depend on them.

The module is a compressor, so the algorithm itself is normative. The output must match
liblz4 to the byte. The algorithm below is liblz4's `LZ4_compress_generic` for a block without
a dictionary, as built for a 64-bit little-endian target with the default `LZ4_MEMORY_USAGE`
of 14, and `LZ4F_compressFrame` around it.

Contents:

1. [Conventions](#1-conventions)
2. [The module](#2-the-module)
3. [Blocks](#3-blocks)
4. [Frames](#4-frames)
5. [Encoding](#5-encoding-encoder) *(encoder)*
6. [Validation](#6-validation)
7. [Version 2: a part module](#7-version-2-a-part-module)
8. [The module `lz4hc-recons`](#8-the-module-lz4hc-recons)

## 1. Conventions

- Integers are unsigned. `le16`, `le32` and `le64` are little-endian integers.
  `rd32(p)` and `rd64(p)` read 4 and 8 bytes of the data at position `p` as `le32` and `le64`.
- **varint**: unsigned LEB128, least significant group first. A writer always uses the
  shortest form.
- **xxh32(d)**: XXH32 of `d` with seed 0.
- Arithmetic on 32-bit values (`u32`) and 64-bit values (`u64`) wraps where it is marked
  "wrapping". Everywhere else it is exact.
- The LZ4 block and frame formats are those of the LZ4 documentation
  (`lz4_Block_format.md`, `lz4_Frame_format.md`). This document only says which of the valid
  encodings is produced.

## 2. The module

- **Module**: name `lz4-recons`, version 1.
- **Params**:

  ```text
  u8      kind          0: a block, 1: a frame
  varint  A             acceleration, 1..65537
  if kind = 1:
    u8    FLG           the frame's FLG byte (§4)
    u8    BD            the frame's BD byte (§4)
  ```

  Nothing else may follow. Trailing bytes are an error.
- **Resources**: none.
- **Inputs**: exactly one, the data `D`.
- **Output**: for kind 0, the block `block(D, A)` of §3.3. For kind 1, the frame
  `frame(D, A, FLG, BD)` of §4. Its length must be the `len` the application declares.

## 3. Blocks

### 3.1 State

A compressor keeps its state across the blocks of a frame:

- `table`: 8192 entries of 32 bits, all zero at first. Each entry holds a position.
  Depending on the mode, either the first 4096 entries are used (the *wide* table) or all
  8192 are (the *narrow* table).
- `mode`: `cleared`, `narrow` or `wide`. Initially `cleared`.
- `offset`: a `u32`, initially 0. Positions in `table` are counted from the start of the
  first block compressed since the last reset, with a gap that §3.2 adds.

### 3.2 Preparing for a block

To compress a block of `n` bytes, the compressor picks its mode. The mode is `narrow` if
`n < 65547`, else `wide`. Then:

1. If `mode ≠ cleared`, and any of the following holds, the compressor clears `table` to
   zeros, sets `offset = 0` and sets `mode = cleared`:
   - the mode picked differs from `mode`;
   - the mode picked is `narrow` and `offset + n ≥ 65535`;
   - the mode picked is `wide` and `offset > 2^30`;
   - `n ≥ 4096`.
2. If `offset ≠ 0` and the mode picked is `wide`, then `offset += 65536`. The gap puts every
   position kept in the table more than 65535 bytes back, so none of them is matched.
3. `small` is set if the mode picked is `narrow` and `offset ≠ 0`. Positions below the block
   are then never matched.

A fresh state (§3.3) passes through these steps unchanged.

If `n = 0`, the block is the single byte `00`, or nothing fits if the limit is 0 (§3.4).
The state is otherwise unchanged. Below, `n ≥ 1`.

### 3.3 Compressing a block

`block(D, A)` is the block that a fresh state (§3.1) gives for `D` with no limit on its
size (§3.4). For `n = |D|` bytes, with `start = offset` (after §3.2) and the mode picked:

- `offset += n` and `mode` becomes the mode picked.
- `hash(p)`:
  - narrow: `(rd32(p) × 2654435761 wrapping in u32) >> 19`;
  - wide: `((rd64(p) << 24) × 889523592379 wrapping in u64) >> 52`.
- `idx(p) = start + p`. A table entry `e` is the position `e - start` of `D`.
- A table entry `e` is a *candidate* for position `p` if all of these hold:
  - not `small` or `e ≥ start`;
  - the mode is narrow, or `e + 65535 ≥ idx(p)`;
  - `rd32(e - start) = rd32(p)`.
- The acceleration is `A`, clamped to 1..65537.

The block is a list of sequences, each a run of literals and then a match, followed by the
final literals. They are written as the LZ4 block format defines them: a token, the literal
length continued (a field of 15 is continued by bytes of 255 and a final byte below 255),
the literals, the offset (`le16`), the match length minus 4 continued the same way. The final
literals are a token, its length continued, and the bytes. If `n < 13`, the block is the
final literals alone, all of `D`. The rest of this section is for `n ≥ 13`.

**Bounds.** `B = n − 11` bounds the probes of a search and the start of a sequence after
a match; no match covers a byte at or beyond `E = n − 5`.

**Recording and probing.** To *record* `p` is to set `table[hash(p)] = idx(p)`. To *probe*
`p` is to read `e = table[hash(p)]` and then record `p`; the probe *hits* if `e` is a
candidate for `p`, and its match source is then `e - start`.

**Literal start.** The bytes not yet covered by a sequence start at the literal start `P`,
which is 0 at first and moves to the end of each match.

**Searching.** A search from `s` probes the positions `s`, `s + 1`, and from there on goes
forward from `s + 1` by `A` for 64 probes, by `A + 1` for the next 64, and so on: the probe
after the `j`-th one (`j ≥ 1`, counting `s + 1` as the first) lies `A + ⌊(j − 1) / 64⌋` bytes further.
A position is probed only if the next position of that sequence is at most `B`; where it is
not, the search fails and the block ends. The search ends at the first hit.

**A sequence from a hit.** A hit at `p` with source `m` becomes a sequence as follows.
While `p > P`, `m > 0` and `D[p − 1] = D[m − 1]`, both move back by one. The literals are
`D[P .. p)`, the offset `p − m`, and the match covers `D[p .. q)`, where `q − p − 4` is the
largest `k` such that `p + 4 + k ≤ E` and `D[p + 4 + i] = D[m + 4 + i]` for all `i < k`. Then
`P = q`.

**The block.** Record 0, then search from 1. Each hit gives a sequence, which ends at `q`.
After it:

1. If `q ≥ B`, the block ends.
2. Record `q − 2`, then probe `q`. If that hits, it gives the next sequence (with no
   literals, since `P = q`), and this step repeats after it.
3. Otherwise search from `q + 1`.

When the block ends, the final literals are `D[P .. n)`.

Neither an offset nor a match length is ever zero or out of range, so every block is valid.

### 3.4 Limited output

In a frame (§4), a block of `n` bytes must fit in `cap = n - 1` bytes. If `cap` is at least
`n + n / 255 + 16`, there is no limit. Otherwise compression stops, and nothing fits, as soon
as one of these checks fails. In each check, `w` is the number of bytes written so far.

- for a sequence found by a search, once its token is written and before its literals:
  `w + L + 8 + L / 255 ≤ cap`, where `L` is the literal length (a sequence from step 2 of
  §3.3 is not checked here);
- after the offset of a match is written: `w + 6 + (k + 240) / 255 ≤ cap`, where `k` is the
  match length minus 4;
- before the last literals: `w + R + 1 + (R + 240) / 255 ≤ cap`, where `R = n − P`.

The checks overestimate. A block may be refused even though it would have fitted. The table
and offset keep what was done before the stop.

## 4. Frames

`frame(D, A, FLG, BD)` is `LZ4F_compressFrame` with independent blocks at a fast level, using
the acceleration `A`. Level `l` uses acceleration `1 - l` if `l < 0`, else 1.

- `FLG` must have version `01` (bits 7-6). Bit 5 (independent blocks) must be set, bit 1
  (reserved) clear and bit 0 (dictionary ID) clear. Bit 4 enables block checksums, bit 3
  the content size and bit 2 the content checksum.
- `BD` must have bits 7 and 3-0 clear, and a block size ID `b = BD >> 4` of 4..7. Blocks
  hold at most `S = 2^(8 + 2b)` bytes.

The frame is:

1. `04 22 4D 18`, `FLG`, `BD`, then `le64 |D|` if bit 3 of `FLG` is set, then the header
   checksum: `(xxh32(FLG .. last byte before it) >> 8) & 255`.
2. With one state (§3.1), fresh at the start, for each piece `P` of `D` cut into `S` bytes
   from the start (the last piece is shorter; there is none if `D` is empty):
   - compress `P` with the limit `|P| - 1` (§3.2-§3.4). If it fits in `c` bytes, write
     `le32 c` and the block. Otherwise write `le32 (|P| | 2^31)` and `P` itself.
   - if bit 4 of `FLG` is set, `le32 xxh32(the block or P as written)`.
3. `le32 0`, then `le32 xxh32(D)` if bit 2 of `FLG` is set.

The state is kept across pieces. A piece usually clears it (§3.2), but a last piece of under
4 KiB after a wide one does not. Its table then holds the previous piece's positions, all too
far back to match. That is not the same as a fresh table, whose zeros are position 0 of the
piece.

*Notes.* `LZ4F_compressFrame` lowers the block size ID it is asked for to the smallest one
whose blocks hold all of the data. It also sets bit 5 when the data fits in one block. Both
show in the `FLG` and `BD` it writes, which are taken as they are. The `lz4` command line
writes the same frames with its default independent blocks.

## 5. Encoding *(encoder)*

`aqr_lz4::formula::encode` takes two containers at the start of a file:

- **mozlz4** (Firefox): `mozLz40\0`, `le32 n`, then a block of `n` bytes of data. The block
  ends where its data does (`block::end`). The formula is the 12-byte header, an application
  of kind 0 and what follows the block, sliced as it is.
- **LZ4 frame**: a frame without a dictionary whose header checksum holds. The formula is an
  application of kind 1 and what follows the frame, sliced as it is. Frames with linked
  blocks or written at an HC level (3 and above) are not reproduced.

The data is decoded, then compressed with accelerations 1, 2, ..., 10, 12, 16, 17, 32 and
65537, in that order. The first one whose output is the original stream is taken. If none
is, there is no formula. A block is compared sequence by sequence and a frame block by block,
so a wrong acceleration costs little. The container bytes go in a stream of class `lz4`, the
data in one of class `raw`, which aqr-compress recompresses in turn.

## 6. Validation

The module fails if:

- the params are malformed: an unknown kind, an acceleration outside 1..65537, `FLG` or `BD`
  outside §4, a missing byte or trailing bytes;
- there is not exactly one input;
- `|D|` exceeds `0x7E000000` (liblz4's `LZ4_MAX_INPUT_SIZE`), or the output is not `len`
  bytes long.

## 7. Version 2: a part module

Version 2 takes the same params and input and gives the same output as version 1, byte for
byte, as a part module (windows of four pages): the input is taken and the output put in
order, and the memory it takes does not depend on their lengths.

- **A frame** is compressed a piece (block) at a time: the piece, and the block made of it
  (at most one byte shorter), are held.
- **A block of less than 65547 bytes** (the narrow table) is held with its block.
- **A larger block** (the wide table) is compressed from a sliding view of the data. A match
  reaches back 65535 bytes at most, and a sequence's literals are held until its match is found
  (its token holds the match's length, and comes before them), so the view keeps the bytes from
  65536 before the literal start on. A sequence has `LIT_MAX = 4194304` literals at most, and a
  search probing a position more than `LIT_MAX` past the literal start fails (it never does at
  acceleration 1 on data that LZ4 compresses; a high acceleration skips far, 65537 over
  8 MB of text does). The module fails there, and the formula's encoder does not use it for
  such a stream, which is then stored as it is. The match that follows is measured and its
  sequence written once the literals have been copied out of the view.

## 8. The module `lz4hc-recons`

A module of its own: the blocks that liblz4's HC compressor gives at its optimal levels (10 to 12,
`LZ4HC_compress_optimal`), each compressed alone (`LZ4_compress_HC` with room for any output). The
output matches liblz4 1.9.x and 1.10.0 to the byte. Unity's bundles are made of such blocks.

- **Module**: name `lz4hc-recons`, version 1, a part module (windows of four pages).
- **Params**: `u8 L`, the level (10, 11 or 12), then `varint S`, the size of the pieces,
  `1 ≤ S ≤ 0x7E000000`. Nothing else may follow.
- **Inputs**: exactly one, the data `D`.
- **Output**: `D` cut into pieces of `S` bytes from the start (the last shorter; none if `D` is
  empty), each made a block by §8.2 at level `L`, the blocks one after another with nothing
  between them (the container tells their lengths). Its length must be the `len` declared.
- **Memory**: the tables (128 KiB and 128 KiB), the parser's array (16 bytes × 4099), a piece and a
  block of `bound(min(S, |D|))` (`n + n/255 + 16`), whatever `|D|`.

### 8.1 Match finder

The level gives `N` searches, the length `T` taken at once, and whether every position is
searched (*full*): level 10 is `N = 96, T = 64`, 11 is `N = 512, T = 128`, 12 is `N = 16384,
T = 4095`, full.

Positions of a piece `P` of `n` bytes are *indexes* `i = 65536 + p`. The state, fresh for each
piece: `head`, 2^15 `u32` all 0; `delta`, 2^16 `u16` all 65535, indexed by the low 16 bits of an
index; `next = 65536`. `hash(i) = (rd32(p) × 2654435761 wrapping in u32) >> 17`. To *insert up to*
`t`: for each `i` from `next` to `t − 1`, `delta[i] = min(i − head[hash(i)], 65535)` and
`head[hash(i)] = i`; then `next = t`.

`longer(p, m₀)` finds a match at `p` longer than `m₀`, reaching up to `H = n − 5`. With `i = 65536 +
p`, `low = 65536` if `i < 131072`, else `i − 65535`; `pat = rd32(p)`; `best = m₀`; `cp = 0`; no
repeat tested; `A = N`. Insert up to `i`, then `j = head[hash(i)]`, and while `j ≥ low` and `A > 0`:

1. `A −= 1`, `ml = 0`, `q = j − 65536`. If `rd16(p + best − 1) = rd16(q + best − 1)` and `rd32(q) =
   pat`, `ml = 4 +` the bytes equal from `p + 4` and `q + 4`, `p + 4 + k ≤ H`. If `ml > best`, then
   `best = ml` at `q`.
2. **Chain swap.** If `ml = best` and `j + best ≤ i`: with `d = 1`, `step`, `acc = 16`, for `k` from 0
   while `k < best − 3`, by `step`: `c = delta[j + k]`, `step = acc >> 4`, `acc += 1`; if `c > d`,
   `d = c`, `cp = k`, `acc = 16`. If then `d > 1`: stop if `d > j`, else `j −= d` and go on at 1.
3. **Patterns.** If `delta[j] = 1` and `cp = 0`, with `c = j − 1`: the first time, `pat` is tested
   a repeat if its bytes 0 and 1 equal bytes 2 and 3 and byte 0 equals byte 3; if it is, `R = 4 +
   count(p + 4)`, where `count(x)` is the bytes from `x` (up to `H`) that continue `pat` from its byte
   0 (`pat` read as 8 bytes `pat | pat << 32`, then byte by byte). If `pat` is a repeat, `c ≥ low` and
   `rd32(c − 65536) = pat`:
   - `f = 4 + count(c − 65536 + 4)`; `b` the bytes before `c − 65536` (down to 0) continuing the
     pattern backwards (by 4 bytes while `rd32` is `pat`, then byte by byte against bytes 3, 2, 1, 0
     of `pat`), at most `c − low`; `s = b + f`.
   - if `s ≥ R` and `f ≤ R`: `j = c + f − R`;
   - else `j = c − b`; if `best < min(s, R)`: stop if `i − j > 65535`, else `best = min(s, R)` at
     `j − 65536`; then stop if `delta[j] > j`, else `j −= delta[j]`.
   - go on at 1.
4. `j −= delta[j + cp]`.

The result is `best` and its offset `p − q` where `best > m₀`, else none.

### 8.2 The block

Prices count bytes: `lit(l) = l`, plus `1 + (l − 15)/255` if `l ≥ 15`; `seq(l, m) = 3 + lit(l)`, plus
`1 + (m − 19)/255` if `m ≥ 19`. A parser's array `opt` holds 4099 entries `(price, mlen, off, ll)`.
With `ip = anchor = 0` and, if `n ≥ 12`, `E = n − 12`, while `ip ≤ E`:

1. `(m, o) = longer(ip, 3)`; none: `ip += 1`, again. `ll = ip − anchor`. If `m > T`: a sequence of the
   literals `[anchor, ip)` and the match `(m, o)`; `ip += m`, `anchor = ip`; again.
2. `opt[r] = (lit(ll + r), 1, 0, ll + r)` for `r < 4`; `opt[k] = (seq(ll, k), k, o, ll)` for `4 ≤ k ≤ m`;
   `last = m`; then *trail*: `opt[last + a] = (opt[last].price + lit(a), 1, 0, a)` for `a = 1..3`.
3. For `c = 1, 2, …` while `c < last` (which may grow) and `ip + c ≤ E`:
   - skip `c` if `opt[c+1].price ≤ opt[c].price`, and (full only) `opt[c+4].price < opt[c].price + 3`;
   - `(m, o) = longer(ip + c, full ? 3 : last − c)`; none: next `c`;
   - if `m > T` or `m + c ≥ 4096`: the end is that match at `c`, `last = c + 1`; go to 4;
   - for `l = 1..3`: `x = opt[c].price − lit(opt[c].ll) + lit(opt[c].ll + l)`; if `x < opt[c+l].price`,
     `opt[c + l] = (x, 1, 0, opt[c].ll + l)`;
   - for `k = 4..m`: if `opt[c].mlen = 1`, `l = opt[c].ll` and `x = (c > l ? opt[c − l].price : 0) +
     seq(l, k)`, else `l = 0` and `x = opt[c].price + seq(0, k)`; if `c + k > last + 3` or `x ≤
     opt[c+k].price`: if `k = m` and `last < c + k`, `last = c + k`; `opt[c+k] = (x, k, o, l)`;
   - trail.

   Without an end found, the end is the match `(opt[last].mlen, opt[last].off)` at `c = last −
   opt[last].mlen`.
4. From the end back: with `(m, o)` the end's match at `c`, repeatedly swap `(m, o)` with
   `(opt[c].mlen, opt[c].off)`, stopping once the value taken out exceeds `c`, else `c −=` it.
5. For `r` from 0 while `r < last`: `opt[r].mlen = 1` is a literal (`ip += 1`, `r += 1`); else a
   sequence of `[anchor, ip)` and the match `(opt[r].mlen, opt[r].off)`, `ip += mlen`, `anchor = ip`,
   `r += mlen`.

The last literals `[anchor, n)` close the block.

*(encoder)* `formula::hc_params` finds the level whose blocks are those of a container; the
container gives the cut. aqr-bundle's Unity bundles try it on each block of LZ4 (FORMAT.md of
aqr-bundle).
