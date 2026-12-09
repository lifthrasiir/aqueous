# aqr-tensors format

This document specifies the module `tensors-recons` of aqr-formula entry formulas, which rebuilds
a segment of the tensor data of a file of tensors, and how the encoder takes such a file apart
around it: GGUF, PyTorch's of `torch.save` and safetensors. It is meant to be complete: an
implementation of the module can be written from it alone.
Sections marked *(encoder)* describe the choices this implementation makes when it builds
formulas; the module does not depend on them.

GGUF itself is llama.cpp's (ggml's `docs/gguf.md`), versions 2 and 3; the layouts of the
quantised blocks are ggml's (`ggml-common.h`), named here by their ggml types. The files of
`torch.save` are those of its ZIP format (PyTorch 1.6 on; `torch/serialization.py`), safetensors
Hugging Face's (`safetensors`' README), of its dtypes as of 0.6.

Contents:

1. [Conventions](#1-conventions)
2. [The formula](#2-the-formula-encoder) *(encoder)*
3. [The symbols' coder](#3-the-symbols-coder)
4. [Runs](#4-runs)
5. [`tensors-recons`](#5-tensors-recons)

## 1. Conventions

- Integers are unsigned unless they are marked signed; numbers in streams are little-endian.
- **varint**: unsigned LEB128, least significant group first, at most 10 bytes. A writer
  always uses the shortest form.
- A *symbol* is a number from 0 to 15. A *group* is 1 to 32 symbols coded with one table
  (§3); a *full group* has 32.

## 2. The formula *(encoder)*

A file is taken where its container's structure holds as below, and at least one tensor is of a
type coded. A tensor is coded where all of it is within the file and it does not overlap the one
before it (by their places); the bytes before the first one coded are the file's *header*. Its
*row* is the elements of its last dimension (GGUF's first), where the container tells it and it
divides the tensor's elements (0 otherwise): of floats, its tiles' rows (§4.5). Its *slice* is
the elements of a slice of its first dimension (GGUF's last), where the container tells it (not
`torch.save`'s) and it divides them: of floats, the rows of their classes (§4.2).

- **GGUF**: a file starting with `GGUF` and a version of 2 or 3, its header (the metadata, of
  which only `general.alignment` is read, and the tensors' infos) within the file. Its tensors
  of F32, F16, BF16 and F64 (§4.2), I8, I16, I32 and I64 (lanes, §4.4), or of one of the
  quantised types of §4.3 of a whole number of blocks, are coded; the header is up to the tensor
  data (padded to the alignment), a slice of the stream `gguf/header`.
- **`torch.save`**: a ZIP archive whose first entry, stored, is named `data.pkl` or ends with
  `/data.pkl` (its prefix `P`), its central directory (ZIP64's too) within the file. Of the
  pickle `P/data.pkl`, only the persistent ids are read: tuples `('storage', torch.T, KEY,
  LOCATION, NUMEL)`, a storage's data the entry `P/data/KEY`. The pickle is run by a machine of
  the opcodes of protocols 2 to 5 that keeps strings, integers, globals and tuples (and the memo,
  of which the ids' parts are got again); an opcode of protocol 0 or 1 (text), or one that does
  not hold, and the file is not taken. Storages whose entry is stored and of NUMEL elements'
  bytes are coded, each once: of `FloatStorage`, `HalfStorage`, `BFloat16Storage`,
  `DoubleStorage`, `Float8_e4m3fnStorage` (and `…fnuz…`), `Float8_e5m2Storage` (and `…fnuz…`)
  as floats (`ComplexFloatStorage` and `ComplexDoubleStorage` as two F32 or F64 each), of
  `LongStorage`, `IntStorage`, `ShortStorage`, `CharStorage`, `ByteStorage`, `BoolStorage` and
  `UInt16/32/64Storage` as lanes. Where an entry `P/byteorder` is there and is not `little`,
  the file is not taken. The header (the pickle and the entries' headers before the first
  storage coded) is a slice of `pth/header`.
- **safetensors**: a file of a u64 `N` (little-endian, from 2 to 10^8), then `N` bytes of a JSON
  object (its first byte `{`, its last not a space `}`) within the file, then the data. A
  member of the object (other than `__metadata__`) of `data_offsets` `[a, b]` of a whole number
  of elements of its `dtype` is coded, from byte `8 + N + a`: `F64`, `F32`, `F16`, `BF16`,
  `F8_E4M3`, `F8_E5M2` (and their `…FNUZ`) as floats (`C64`, `C128` as two F32 or F64 each),
  `I64`, `U64`, `I32`, `U32`, `I16`, `U16`, `I8`, `U8`, `BOOL`, `F8_E8M0` as lanes of their
  width, and the packed `F4`, `F6_E2M3`, `F6_E3M2` as lanes of a byte (of no row). The header
  (`8 + N` bytes) is a slice of `safetensors/header`.

The formula is the concatenation of the header, then the tensor data to the end of the file:

- the bytes not coded between the tensors coded, where 1 MiB or more, as they are (each a
  stream `tensors/data`, the input's bytes shared);
- the rest in *segments* of about 16 MiB, each an application of `tensors-recons` whose runs
  (§4) are the tensors' parts and the bytes between them in turn: a tensor is cut between
  segments at its chunks (§4.2 to §4.5). The streams of each application are `tensors/syms` and
  `tensors/raw` (compressed already) and `tensors/side`, each kept apart (a block of its own).
- a tensor of 16 MiB or more (or of a segment's bytes, where the segments are shorter) starts a
  segment and ends its last one, so that the same tensor makes the same applications (their
  parameters and streams) wherever it is: in another file, the archive's streams of the same
  bytes are stored once;
- a tensor of 64 KiB or more of the same bytes as one before it in the file (of the same type)
  is that one's applications again, not coded again; that one is then segments of its own as
  above, whatever its size. Of a model's embeddings tied to its output's weights and stored as
  both (`lm_head.weight` of `model.embed_tokens.weight`), the second costs nothing.

A tensor's part of fewer than 4096 bytes is a run of bytes as they are (§4.1), and so is one
whose coded form is estimated (by the tables' costs) at 98.5% of its bytes or more: noise, or
tensors already near their entropy. A segment of nothing coded is its bytes as they are.

How a tensor of floats is coded is decided once, on a sample of it (8 windows of 1024 floats,
spread over it):

- **A grid** (§4.5) is looked for only where the sample shows the structure of one: blocks of 16
  or 128 floats along the rows, or of 16 down the columns, of fewer distinct magnitudes than
  0.85 times as many as blocks of the sample's floats drawn at random would have; or mantissas
  of an entropy below their bits (but those always zero; at most the bits a sample of its
  size can tell, less 2), less 1; or mantissas of 3 bits or fewer. Then each grid (§4.5's table) on
  each shape of tiles (1 row by 16, 32, 64, 128, 256 or a row; 16, 32, 64 or 128 rows by 1; 128
  by 128) is fitted to about 2048 floats of the sample, the three of the fewest bits (the
  indices' entropy, the scales', the escaped tiles' floats) again to about 32768, and the best
  taken where it comes to less than 0.95 times the floats' coding of the sample. Weights
  converted from a lower precision (NVFP4's, MXFP4's, FP8's of blocks, NF4's, GPTQ's and AWQ's,
  INT8's of rows, to BF16, F16 or F32) are such grids; a run of a grid of which more than a fifth
  of the elements are escaped is coded as floats.
- Otherwise, the **mantissa's top bits** (§4.2) are symbols where, on the sample, their entropy
  given the classes of the exponents (as the coder would make them) is 1.5% of a float's bits
  less than as they are: of a lower precision converted, or of FP8. Of weights trained, they are
  near uniform (BF16's top 4 bits 3.93 given the exponent), and raw.

## 3. The symbols' coder

The coded symbols of an application are one stream of static rANS of 32 interleaved states.
The probabilities are of `PROB_BITS = 15` bits: a table is 16 frequencies `freq[s]` adding up
to `2^15`, and `cum[s]` is the sum of those before `s` (`cum[16] = 2^15`). States are 32-bit,
at least `L = 2^16` between symbols.

The stream is the 32 initial states `x[0..32]` (4 bytes each), then 16-bit words, read in
order. A group of `n` symbols with table `t` is decoded state by state, `j` from 0 to `n − 1`:

```text
slot = x[j] mod 2^15
s    = the s for which cum[s] ≤ slot < cum[s + 1]      (the symbol, of a frequency not 0)
x[j] = freq[s] × (x[j] >> 15) + slot − cum[s]
if x[j] < 2^16:  x[j] = x[j] << 16 | the next word
```

so that the words are read in the order of the groups, and within a group of its states.
An initial state below `2^16` is an error. At the end of the application, every state must be
`2^16` and every word read, not one past the end of the stream (where words past it are read as
zeros, an error). A stream of no group is empty (no states).

*(encoder)* The encoder codes the groups from the last, each from its last state: with `x` from
`2^16`, a symbol `s` of table `t` puts out `x mod 2^16` as a word and takes `x >> 16` where
`x ≥ freq[s] × 2^17`, then `x = floor(x / freq[s]) × 2^15 + x mod freq[s] + cum[s]`; the words
are put in the stream in the reverse order of their making. A table is the counts of the
symbols it codes scaled to `2^15`, each counted one at least 1, the difference taken from or
given to the most frequent.

## 4. Runs

The parameters of an application are its runs, one after another to their end; its output is
their outputs one after another. A run is a byte `tag`, then:

| tag | run | then |
|---|---|---|
| 0 | bytes as they are (§4.1) | `varint n` |
| 1 to 6 | floats: BF16, F16, F32, F64, FP8 E4M3, FP8 E5M2 (§4.2) | `u8 shift`, `varint n`, `u8 m` (and the flags `whole`, `fine`, `rows`), `m` varints `map`, a table `exp`, where `rows` `varint row`, `varint col`, `u8 k` and `k − 1` tables, then `u8 t`, and where `t > 0` classes and their tables |
| 8 | lanes (§4.4) | `u8 w`, `varint n`, `u8 nib`, two tables for each lane of nibbles |
| 9 | a grid (§4.5) | `u8 type`, `varint n`, `start`, `row`, `br`, `bc`, `u8 mode`, `varint k` and `k` values, tables |
| 0x10 + `q` | blocks of type `q` (§4.3) | `varint blocks`, a table for each part of symbols |

A table is 16 varints, its frequencies (§3), which must add up to `2^15`; a table of symbols
each below `a` must have the frequencies from `a` on 0. *Classes* of the 16 symbols of a
table `T` are a byte `c` (1 to 4), then where `c > 1` 8 bytes, symbol `2i`'s class the low
nibble of byte `i`, `2i + 1`'s its high nibble (each below `c`; all 0 where `c = 1`), then `c`
tables, class `j`'s the `j`-th: of each symbol `x` of `T`, the symbol that goes with it is of the
table of `x`'s class. Any other tag is an error. The runs' outputs must add up to the declared
length.

In a chunk, the symbols of a table `T` and those of its classes go: the groups of `T`'s, then of
each class `j` in turn the symbols that go with `T`'s symbols of class `j`, in the order of
those, in groups of 32 (the last perhaps fewer) of class `j`'s table.

### 4.1 Bytes as they are

`n` bytes of `side`.

### 4.2 Floats

A float of `W` bytes has a sign bit, `E` bits of exponent and `M` bits of mantissa, highest
first:

| tag | float | `W` | `E` | `M` |
|---|---|---|---|---|
| 1 | BF16 | 2 | 8 | 7 |
| 2 | F16 | 2 | 5 | 10 |
| 3 | F32 | 4 | 8 | 23 |
| 4 | F64 | 8 | 11 | 52 |
| 5 | FP8 E4M3 | 1 | 4 | 3 |
| 6 | FP8 E5M2 | 1 | 5 | 2 |

A float's *code* is its exponent, but in a run of `fine` codes: there, of a float of exponent
0, it is 0 where its mantissa is 0 (a zero, of either sign), else `2^E + p`, `p` the top bit
set of its mantissa (a subnormal); of other exponents, the exponent. Codes are below `2^E + M`.

Of a float, the bits *kept* are its sign then its mantissa's bits above the lowest `shift`
(`shift ≤ M`), `k = 1 + M − shift` bits; in a run of `fine` codes, of a float of code 0 its sign
alone (`k = 1`), and of a subnormal of top bit `p` its sign then its mantissa's bits below `p`
and above the lowest `shift` (`k = 1 + p − shift`; a code of `p < shift` is an error). Their top
`t` bits (`t ≤ 4`, `t ≤ 1 + M − shift`) are a symbol, of the table of the class of the float's
exponent symbol (§4); the `k − t` below them are *raw bits*. Where `k < t`, the symbol is the
`k` bits shifted up by `t − k` (an error where its `t − k` low bits are not 0), and the float
has no raw bits.

The byte `m` is `m' | rows << 5 | fine << 6 | whole << 7`, `1 ≤ m' ≤ 16` (`fine` and `whole` not
both). Where `rows`, the floats are of rows of `row` elements (`row ≥ 16`), the first float at
column `col` (`col < row`), and each row is of a *class* from 0 to `k − 1` (`2 ≤ k ≤ 8`), class
0's table of the exponents' symbols `exp`, class `j`'s the `j`-th of the `k − 1` tables after it.

The `n` floats are in *chunks* of 2048 (the last perhaps shorter). Of a chunk of `e` floats:

- the groups of the exponents' symbols, the `i`-th symbol of the chunk the `i`-th float's (of
  table `exp`); where `rows`, of each class in turn the symbols of the chunk's floats of rows of
  that class, in their order, in groups of that class's table; and where `t > 0` the top symbols
  that go with them by their classes (§4);
- in `raw`, the floats' raw bits one after another, float `i`'s from bit `i (k − t)` of the
  chunk's bytes (but in a run of `fine` codes, from the sum of the raw bits of those before it;
  bit `j` of byte `k` bit `8k + j`, the lowest of a float's first), in as many bytes as they
  take, the bits past the last float 0;
- in `side`, where `rows`, a byte for the run's first float and for each float at column 0, in
  turn: the class of its row (below `k`); then for each float whose exponent symbol `s` is `m'`
  or more (an *escape*), in turn: where `whole`, the float's `W` bytes; else its code,
  `ceil(E / 8)` bytes, or where `fine` `ceil((E + 1) / 8)` (an error where it is not a code).

`map` gives the codes of the symbols below `m'` (each a code, below `2^E` where not `fine`). A
float of code `c` (`map[s]` for `s < m'`, else the escape's) is

```text
kept  = top << (k − t) | its raw bits          (top >> (t − k) where k < t)
b     = k − 1                                  (the mantissa's bits kept)
float = (kept >> b) << (E + M) | c << M | (kept mod 2^b) << shift           (c < 2^E, c > 0 or not fine)
float = (kept >> b) << (E + M)                                              (c = 0, fine)
float = (kept >> b) << (E + M) | 2^p | (kept mod 2^b) << shift              (c = 2^E + p)
```

put as `W` bytes, or where it is an escape and `whole`, its `W` bytes of `side` instead.

*(encoder)* Of the counts of the trailing zero bits of the mantissas, `shift` is either that of
all floats (the escapes their exponents) or the one saving most bits with the floats of fewer
zeros whole (`whole`), whichever comes to less; codes (`fine`, `shift` that of all floats) where
they come to 1% less than that: of weights of a small range converted to F16, or pruned, their
zeros (whose signs are what they were) and subnormals many. `map` is the 16 commonest exponents
(or codes) of the run, or where it has more than 16, the 15 commonest, the rest escapes, the
commonest first (the smaller first on a tie). `t` is 0 but where the tensor's sample says the
top bits pay (§2); then of 1 to 4, the one of the fewest bits, the classes of the exponent
symbols merged greedily from one for each (the pair costing least more merged, at most 4 kept,
a table counted 300 bits), where it saves 1% of the run's bits. The rows are the tensor's
slices (§2: an output channel's weights, of their own scale where a normalisation is folded
into them), where of 64 elements or more and the run of 4 rows or more: in 2, 4 or 8
classes, the rows first in order of their mean magnitude, then each to the class whose table
codes it in fewest bits, the tables counted again, 8 rounds at most; the number of classes
coming to fewest bits (a table counted 300 bits, a row `1 + log2 k`), where it saves 2% of the
run's bits.

### 4.3 Blocks

A block of a type is parts, in the order of its bytes, each:

- **side** of `n` bytes: as they are, in `side`;
- **raw** of `n` bytes: as they are, in `raw`;
- **nibbles** of `n` bytes (a multiple of 16, or 4 or 8): of each 16 bytes (or of all `n` where
  fewer), the symbols the low nibbles of the bytes, then their high nibbles;
- **crumbs** of `n` bytes (a multiple of 8): each 8 bytes a group, its symbols `8i + j` the bits
  `2i` and `2i + 1` of byte `j` (each symbol below 4; the table's frequencies from 4 on must be
  0);
- **high nibbles** of `n` bytes (a multiple of 32): each 32 bytes a group of their high nibbles,
  and 16 bytes in `raw`, of which byte `i` is the low nibble of byte `i` (its low bits) and of
  byte `16 + i` (its high bits);
- **fives of 32** (20 bytes): 32 quants of 5 bits, Q5_0's and Q5_1's: 4 bytes of their fifth
  bits (bit `j` of the 32-bit number, quant `j`'s), then 16 bytes of their low 4 bits (quant
  `j < 16` the low nibble of byte `j`, quant `16 + j` its high nibble). A group of the quants'
  high 4 bits (`quant >> 1`, quant `j` symbol `j`), and 4 bytes in `raw` of their lowest bits
  (bit `j` of the 32-bit number, quant `j`'s);
- **fives of 256** (160 bytes): 256 quants of 5 bits, Q5_K's: 32 bytes `qh`, then 128 bytes
  `qs`; of quarter `k` (0 to 3) and `l` (0 to 31), quant `64k + l` is the low nibble of
  `qs[32k + l]` and bit `2k` of `qh[l]` (its fifth bit), quant `64k + 32 + l` the high nibble
  and bit `2k + 1`. 8 groups of the quants' high 4 bits, quant `j` symbol `j mod 32` of group
  `floor(j / 32)`, and 32 bytes in `raw` of their lowest bits (bit `j mod 8` of byte
  `floor(j / 8)`, quant `j`'s).
- **sixes of 256** (192 bytes): 256 quants of 6 bits, Q6_K's: 128 bytes `ql`, then 64 bytes
  `qh`; of half `h` (0 or 1), `i` (0 to 3) and `l` (0 to 31), quant `128h + 32i + l` is
  nibble `i >> 1` (the low, the high) of `ql[64h + 32 (i & 1) + l]` and bits `2i` and `2i + 1`
  of `qh[32h + l]` (its high bits). Two parts of symbols: 8 groups of the quants' high 4 bits
  (`quant >> 2`, quant `j` symbol `j mod 32` of group `floor(j / 32)`), then 8 groups of their
  low 2 bits (`quant mod 4`, alike; each below 4);
- **threes of 256** (96 bytes): 256 quants of 3 bits, Q3_K's: 32 bytes `hmask`, then 64 bytes
  `qs`; of half `h` (0 or 1), `m` (0 to 3) and `l` (0 to 31), quant `128h + 32m + l` is bits
  `2m` and `2m + 1` of `qs[32h + l]` and bit `4h + m` of `hmask[l]` (its high bit). The symbols
  the quants, quant `j` symbol `j` (each below 8);
- **IQ1_S high** (16 bytes): 8 numbers of 16 bits `qh[i]`. The symbols their bits 12–14
  (`qh[i]` symbol `i`, each below 8), and 13 bytes in `raw`: their low 12 bits as a
  little-endian number of 96 bits (`qh[i]`'s bits `12i` to `12i + 11`), then a byte of their
  top bits (bit `i` that of `qh[i]`);
- **IQ1_M scales** (8 bytes): 4 numbers of 16 bits `sc[i]`. The symbols their fields of 3 bits
  (field `k` of `sc[i]`, bits `3k` to `3k + 2`, `k` from 0 to 3, symbol `4i + k`, each below 8),
  and 2 bytes in `raw` of their top nibbles (byte `j` of `sc[2j] >> 12` and
  `(sc[2j + 1] >> 12) << 4`);
- **top nibbles** of `n` bytes (a multiple of 8): `n / 4` numbers of 32 bits `w[i]`. The
  symbols their top nibbles (`w[i] >> 28` symbol `i`), and of each two `w[2j]`, `w[2j + 1]`,
  7 bytes in `raw`: their low 28 bits as a little-endian number of 56 bits, `w[2j]`'s the low;
- **IQ2_XXS words** (64 bytes): 16 numbers of 32 bits `w[i]`. The symbols the top nibbles of
  the odd ones (`w[2i + 1] >> 28` symbol `i`), and 60 bytes in `raw`: the 8 even ones as they
  are (4 bytes each, in order), then the odd ones' low 28 bits as a part of top nibbles has
  them (28 bytes).

Numbers in a block are little-endian. Where a part's symbols are each below 4 or 8, its
table's frequencies from 4 or 8 on must be 0.

| `q` | ggml type | bytes | parts | weights |
|---|---|---|---|---|
| 0 | Q4_0 | 18 | side 2, nibbles 16 | 32 |
| 1 | Q4_1 | 20 | side 4, nibbles 16 | 32 |
| 2 | Q8_0 | 34 | side 2, high nibbles 32 | 32 |
| 3 | Q4_K | 144 | side 16, nibbles 128 | 256 |
| 4 | Q6_K (written until 2026-12) | 210 | nibbles 128, crumbs 64, side 18 | 256 |
| 5 | IQ4_NL | 18 | side 2, nibbles 16 | 32 |
| 6 | IQ4_XS | 136 | side 8, nibbles 128 | 256 |
| 7 | MXFP4 | 17 | side 1, nibbles 16 | 32 |
| 8 | Q5_0 | 22 | side 2, fives of 32 | 32 |
| 9 | Q5_1 | 24 | side 4, fives of 32 | 32 |
| 10 | Q5_K | 176 | side 16, fives of 256 | 256 |
| 11 | Q2_K | 84 | nibbles 16, crumbs 64, side 4 | 256 |
| 12 | Q3_K | 110 | threes of 256, side 14 | 256 |
| 13 | IQ2_XXS | 66 | side 2, IQ2_XXS words | 256 |
| 14 | IQ2_XS | 74 | side 2, raw 64, nibbles 8 | 256 |
| 15 | IQ3_XXS | 98 | side 2, raw 64, top nibbles 32 | 256 |
| 16 | IQ1_S | 50 | side 2, raw 32, IQ1_S high | 256 |
| 17 | IQ3_S | 110 | side 2, raw 104, nibbles 4 | 256 |
| 18 | IQ2_S | 82 | side 2, raw 72, nibbles 8 | 256 |
| 19 | IQ1_M | 56 | raw 48, IQ1_M scales | 256 |
| 20 | Q6_K | 210 | sixes of 256, side 18 | 256 |

*(encoder)* Of the types of codebooks (IQ1 to IQ3), the grids' indices and the signs are raw:
they are near their entropy order 0 (an index of 8 to 11 bits within 0.15–0.37 bits of it, the
signs at it), and their alphabets are past the coder's 16 symbols. Their scales are the
symbols, and so are Q2_K's and Q3_K's quants.

The parts with symbols are the *parts of symbols* (sixes of 256 two of them), each with its
table, in order. The blocks are in *chunks* of 8192 weights (32 blocks of 256 weights, 256 of
32; the last chunk perhaps fewer). Of a chunk, for each part of symbols in turn, the symbols of
that part of every block of the chunk, the blocks in order, in groups of 32 (the last perhaps
fewer; a block of the types 0–10 and 20 has a multiple of 32 of each part, so its groups are its
own); for each part with raw bytes in turn, its raw bytes of every block, the blocks in order;
and for each side part in turn, its bytes of every block, the blocks in order.

### 4.4 Lanes

`n` elements of `w` bytes (1, 2, 4 or 8): integers, bytes of packed FP4 or FP6, scales of E8M0,
and the like. Byte `j` of each element is its *lane* `j`; a lane of `nib`'s bit `j` set
(`nib >> w` must be 0) is of nibbles, its bytes' low and high nibbles symbols, each of a table
of its own: the tables are, of each lane of nibbles in turn, that of its low nibbles then that of
its high ones.

The elements are in chunks of `8192 / w` (the last perhaps shorter). Of a chunk of `e`:

- of each lane of nibbles in turn, the groups of its `e` low nibbles, then of its `e` high ones
  (the `i`-th symbol the `i`-th element's);
- in `raw`, of each element in turn, its bytes of the other lanes in order.

*(encoder)* A lane is of nibbles where its two tables come to less than 97% of its bytes. Of
packed FP4 (NVFP4's and MXFP4's quants) or INT4 (GPTQ's in I32), the nibbles are the values;
of E8M0's scales, the high nibble is all but constant.

### 4.5 Grids

`n` elements of a float of `type` (1, 2 or 3: BF16, F16 or F32, §4.2), each the value of its
*index* `q` in a *grid* of `k` values (`1 ≤ k ≤ 256`, each an F32, little-endian), times the
*scale* of its tile, less the tile's *zero point* first where `mode` is 1 (`mode` 0 or 1):

```text
x = (g[q] − z) × s     where mode is 1
x = g[q] × s           where mode is 0
```

each operation of F32, rounded to nearest even (IEEE 754's, no fused multiply-add), then `x`
rounded to `type`, to nearest even (of F16, subnormals made and beyond its range infinity); a
NaN is the quiet NaN of `type`, positive (`7FC0`, `7E00`, `7FC00000`), whatever its bits.

The elements are those from element `start` of a tensor of rows of `row` elements (`row ≥ 1`):
element `i` of the run is at row `(start + i) / row` and column `(start + i) mod row`. A
*tile* is `br` rows by `bc` columns (`br ≥ 1`, `1 ≤ bc ≤ row`, `ceil(row / bc) ≤ 16384`): the
element of row `y` and column `x` is of the tile of row `y / br` and column `x / bc`. `k` 0
takes the grid of the run of a grid before it in the application (an error where there is
none).

Where `k ≤ 16`, the index is a symbol, of the one table (its frequencies from `k` on 0); else
its high nibble is a symbol of the first table (from `ceil(k / 16)` on 0) and its low nibble
the symbol that goes with it, by classes (§4), the index `hi × 16 + lo` (an error where it is
`k` or more).

The elements are in chunks of 2048 (the last perhaps shorter). Of a chunk, the groups of its
symbols, then of each element in turn, in `side`:

- where it is the first of its tile in the run (the first element of the run, of each tile it
  is over, at whichever row and column it starts): the tile's scale, 4 bytes of the bits of an
  F32, then where `mode` is 1 and the scale is not `FFFFFFFF`, its zero point (an F32);
- where its tile's scale is `FFFFFFFF` (the tile *escaped*), the element's own bytes.

*(encoder)* The grids are these (index `2c + sign` that of code `c` of a minifloat's magnitude):

| name | values | `k` | mode |
|---|---|---|---|
| e2m1 | FP4 E2M1 by its codes (`-0` as code 8) | 16 | 0 |
| nf4 | bitsandbytes' NF4 | 16 | 0 |
| int4 | −8 to 7 by their nibbles | 16 | 0 |
| uint4 | 0 to 15 | 16 | 1 |
| e4m3 | FP8 E4M3 but its NaN, `2c + sign` | 254 | 0 |
| e5m2 | FP8 E5M2 but its infinities and NaNs | 248 | 0 |
| e2m3, e3m2 | FP6's | 64 | 0 |
| int8 | −128 to 127, zigzag (`2v`, `−2v − 1`) | 256 | 0 |

A tile is fitted whole (all of its elements, of the tensor: the run's own and not), the same
however it is cut between runs. The scales tried first are those of the tile above it and of
the one left of it; then of each of the grid's 8 largest magnitudes, the scale the tile's
largest element would be at, the indices nearest the elements at it (each within 3 ulps), and
of the range of scales that give every element by its index exactly (those of the elements of
an index as near another's as an ulp or two, of a grid finer there than the type, left out
where any are not), the F32 of the fewest bits of mantissa in it, then two further in. A grid of
a zero point (uint4) takes the tile's least and most as its ends (`z` an integer, tried also
1 off). The scale taken is the first giving every element exactly; a tile with none is escaped.
Of the indices of more than 16 values, the classes of the high nibbles are made as a float's
(§4.2).

## 5. `tensors-recons`

- **Module**: name `tensors-recons`, version 3 (2 had no codes nor rows of floats, §4.2). A part module: its inputs are read and its output
  written in order, through windows of 16 pages each.
- **Params**: the runs (§4), at most 2^20 bytes.
- **Resources**: none.
- **Inputs**: `syms` (the coded symbols, §3), `raw` and `side`, each read in order, used up
  exactly by the runs.
- **Output**: the runs' outputs, of the declared length.

*(encoder)* The memory plan is constant beyond the params: the params, a buffer of 128 KiB of
the coded symbols, pieces of 64 KiB of `raw`, `side` and the output, a chunk's symbols, raw
and side bytes (16 KiB each, the side bytes 129 more), and of a grid, of each column of tiles its scale, zero point and
row of tiles (16384 × 16 bytes), and its values (1 KiB).


## Design notes

Not normative.

**Order-0 is enough.** Weights are close to noise: what is left to take is the order-0 entropy
of the exponents (BF16's 8 bits come to about 2.6) and of the quants (a Q4_K nibble 3.86 bits,
Q8_0's high nibble 3.6-3.7, Q6_K's 6 bits 5.86 as nibble and crumb). Contexts were measured and
give little: the exponent before (2.594 -> 2.592 bits), the low nibble of Q8_0 given its high
one (3.92 of 4), the top 4 bits of BF16's mantissa given the exponent (3.93 of 4; F32's alike).
So the model is order-0 by table, and the work is in the speed. Weights of a lower precision
converted are not noise but a grid's values: of NVFP4's to BF16 the mantissa has 13 or 14 values
(3.7 bits of 7) and a block of 16 has 7 distinct magnitudes; as a grid, 4.2 bits a weight.
(Until 2026-11-12 the crate was aqr-gguf and the module `gguf-recons`.)

**Q6_K's quants.** Until 2026-12 they were their low nibbles and their high 2 bits apart (type
4): 5.86 bits of 6 on the Q6_K tensors of three models (Qwen3-0.6B's, Llama-3.2-3B's and
Qwen3.5-2B's Q4_K_M), where the six bits together come to 5.77 (the two halves depend on each
other: 1.2-1.3% of the blocks' bytes). Cut at bit 2 instead (type 20, the high 4 bits and the
low 2) they come to 5.81, at the same speed (the split and the join 0.03 ns a quant). On
Llama-3.2-3B's Q6_K tensors alone (648.3 MB), `aqr-tensors-bench`: symbols 578.79 -> 574.33
MB, the file with the side bytes at zstd -3 0.9718 -> 0.9649; whole Q4_K_M files Qwen3.5-2B
0.9584 -> 0.9554, Qwen2.5-7B 0.9621 -> 0.9598. The six bits together, as the low nibbles by
the classes of the crumbs (as a float's top bits by its exponent, §4.2, four classes), were
tried: 570.51 MB (-1.43% against -0.77%), but the nibbles put back one at a time from their
classes take 0.82 ns a quant (two cursors' chains, scalar), and decoding fell from about 600
to 180-260 MB/s a thread (encoding 300 -> 217).

**Other contexts tried (2026-12), not kept.**
- Q4_K's quants by the zero point of their sub-block (`dmin × m / (d × sc)`, rounded, 0 to 15):
  3.86 -> 3.80 bits a quant at 8 classes (3.79 at 16, 3.80 at 4; Qwen3-0.6B's and Qwen3.5-2B's
  Q4_K_M). A sub-block is a group of 32, so its class picks the table of a whole group (the
  groups of a chunk by class, no symbol moved alone): Llama-3.2-3B's Q4_K tensors (1362 MB)
  1170.59 -> 1152.38 MB of symbols (-1.56%), the file 0.9613 -> 0.9480; encoding was as fast
  (the tables of a sample of 64 chunks), but decoding took 11-15% more cycles of a thread (the
  zero points of each block, 8 divisions of F32, and the groups of each class apart).
- Q8_0's quants zigzagged (`2x`, `-2x - 1`) before their high nibble is taken: 7.753 -> 7.739
  bits a weight (Qwen3-0.6B Q8_0; the byte's own entropy 7.668), 0.16% of the blocks: not worth
  a type of its own.
- The sign apart from the top bits of a float's mantissa: of FP8 E4M3 (Qwen3-0.6B's and
  Llama-3.2-1B's FP8), the exponent and the sign with the 3 mantissa bits by 4 classes are
  already within 0.001 bits of the byte's entropy order 0 (6.627 and 6.534); of BF16
  (Qwen3-0.6B) the sign raw and 4 mantissa bits by exponent saves 0.0008 bits a float over the
  sign with 3. FP8's top bits are left out at the 1.5% gain of `tensors:man-gain`; at 0.5%
  Llama-3.2-1B's FP8 file would be 0.37% smaller.

**The coder** (§3). A static rANS of 32 interleaved 32-bit states, 16-bit words, probabilities
of 15 bits, over 16 symbols, in groups of 32 symbols of one table. As all the states of a group
have the same table, a symbol is found by comparing the slot with the 15 cumulative
frequencies, and its frequency and start are looked up by a permutation (AVX2) or a byte
shuffle (NEON, SIMD128): no gather. The renormalisation reads the words of the states that need
one by a table of the mask of those states. Natively the AVX2 kernels are taken where the
processor has them, the NEON ones on AArch64 (else one state at a time); the Wasm module runs
SIMD128. NEON compares the slots as 16 bits, 8 at a time, and divides by the 64-bit magic
numbers of the scalar encoder (`umull`, `umlal`), not by doubles. Speed, one thread, 64M symbols
of a table of 3.67 bits (`timing::speed`), Msym/s:

| | Ryzen 7 9700X | Apple M4 |
|---|---|---|
| encode, scalar (u32 division) | 374 | |
| encode, scalar, branchless renormalisation, Lemire's division | 726 | 1044 |
| encode, AVX2 (division by doubles, exact below 2^32) / NEON | 1555 | 1386 |
| decode, scalar | | 216 |
| decode, AVX2 / NEON | 1900 | 1210 |

**Grids' decoding.** The values are made by AVX2 where a tile's span is 32 or more, or of F16
(GPTQ's to F16 1.2 GB/s, 0.6 one at a time); by NEON for F16, BF16 of spans of 16 or more, and
F32 of spans of 64 or more of a grid of 16 values at most (M4, `gridval::timing::speed`: spans
of 16 of BF16 1.63 -> 2.15 G elements/s, of F16 0.67 -> 2.33, spans of 128 of F32 2.98 -> 4.57).
A tile is fitted by a few passes over its elements (gathered, its indices at a first scale, the
range of scales, the check); each scale is the F32 of the fewest bits that gives all its tile's
elements exactly (`src/grid.rs`).

**Zeros and rows.** The F16 weights of PP-OCR's networks are of a normalisation folded into each
output channel: rows of their own scale, the detector's largest tensors 97-99% zeros (most rows
all of them, of either sign) and the rest many subnormals. Coded as other floats, a zero was its
exponent symbol and its 11 bits of sign and mantissa, and every row's exponents of one table;
xz -6 came to 5% and 2.5% less. The codes of §4.2 (`fine`) and the classes of rows (`rows`)
fix that. Float codes are put together one at a time, so decoding is 400-600 MB/s on 16
threads (580 and 1320 before). Row classes on Llama-3.2-1B's BF16 at a threshold of 0.5% would
have saved 0.18% for 16% of the decoding speed, hence the 2% threshold of a run.

**Tied tensors.** `lm_head.weight` the same bytes as `model.embed_tokens.weight` (Qwen3-0.6B:
311 MB of 1.50 GB; Qwen3-1.7B: 622 MB of 4.06 GB, in its second shard): a tensor of a segment's
bytes or more makes segments of its own, the same wherever it is, so that the archive stores
their streams once.

**`.pth` and safetensors.** A `.pth` is a ZIP archive of stored entries: its pickle `data.pkl`
first, then each storage an entry `data/KEY`. The storages are found by the central directory
and the persistent ids of the pickle (`('storage', torch.FloatStorage, KEY, ..., NUMEL)`), read
by a machine of the opcodes that keeps only strings, integers, globals and tuples: no Python
object is made, nothing else of the pickle is run. A safetensors file's JSON header is read for
each tensor's `dtype` and `data_offsets` alone.

**Writing directly.** A file of 1 GiB or more archived alone to a file has each segment's
formula sealed into the archive's sink as it is made, its blocks written as they fill, and the
formula block put into a room left before them (its bound, `formula::formula_bound`, or
`formula_bound_layout` for data of no header), the rest a spacer. A shard of 49.9 GB that grew
to 80 GB of memory (the spill's regions mapped, and the input) and was stopped now has a
resident peak of 1.22 GB and a spill peak of 18.7 KB: 72 s to write the archive, then 116 s
verifying it on 1.8 threads. A 5.3 GB Q4_K_M: 18.65 -> 13.1-13.5 s, resident peak 15.89 ->
1.26 GB, spill peak 5.66 GB -> 15.8 MB, the archive +0.006% (the room's spacer, and the blocks
in the order they filled).

**Archive-side costs.** The file is read once for its checksum and its content hash together
(the hash on all the threads) and verifying compares with those; the archive's blocks stored as
they are are hashed in place on all the threads; each segment's `tensors/side` is a block of its
own, encoded on the segment's worker (as one stream of the archive its 128 MiB blocks were
compressed one at a time on the thread that seals: 0.3 s each for a Q4_K_M, 1.25 s for Gemma's
Q4_0 scales). On the 11 files of tenz's README `aqr -c` 109.6 -> 71.7 s, `aqr -K` 22.4 -> 18.4
s, the archives -0.06% to +0.02%.
