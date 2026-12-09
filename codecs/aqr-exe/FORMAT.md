# The `exe-recons/x86` module

This document specifies the module `exe-recons/x86` of aqr-formula entry formulas, and
[`exe-recons/x86-remap`](#the-exe-reconsx86-remap-module),
[`exe-recons/arm64`](#the-exe-reconsarm64-module),
[`exe-recons/arm64-remap`](#the-exe-reconsarm64-remap-module),
[`exe-recons/arm64-delta`](#the-exe-reconsarm64-delta-module),
[`exe-recons/macho-codesign`](#the-exe-reconsmacho-codesign-module),
[`exe-recons/cil`](#the-exe-reconscil-module),
[`exe-recons/pe-reloc`](#the-exe-reconspe-reloc-module) and
[`exe-recons/macho-symtab`](#the-exe-reconsmacho-symtab-module) after it. The x86 module rebuilds a section
of x86 or x86-64 machine code from streams that a disfilter split it into:
instructions are parsed, and their fields (opcodes, ModR/M and SIB bytes, prefixes,
displacements, immediates, jump and call targets, addresses) go to streams by what they are,
which compress better apart than interleaved; fields that the opcodes around them tell best
(REX bits, 8-bit immediates) or that are rare stay with the opcodes. Relative targets become absolute, so that repeated
calls and references to one place look alike; calls to recent targets become indices into a
move-to-front cache; jumps to nearby instructions become the numbers of instructions between,
which do not change with the lengths of those instructions; padding between functions and jump
tables are recognised. The document is
meant to be complete: an implementation of the module can be written from it alone. Sections
marked *(encoder)* describe the choices this implementation makes when it builds formulas; the
module does not depend on them.

The filter descends from Fabian Giesen's disfilter (kkrunchy). Any byte sequence can be
encoded: what is not parsed as an instruction is escaped byte by byte, so the module only
fixes how the streams are read, not which code is valid.

Contents:

1. [Conventions](#1-conventions)
2. [The module](#2-the-module)
3. [Streams](#3-streams)
4. [Opcode classes](#4-opcode-classes)
5. [Decoding](#5-decoding)
6. [Encoding](#6-encoding-encoder) *(encoder)*
7. [Validation](#7-validation)

## 1. Conventions

- Integers are unsigned. `le16`, `le32` and `le64` are little-endian integers. Arithmetic on
  addresses is in `u64`, wrapping; a value is truncated to `u32` by keeping its low 32 bits.
- `out` is the output so far, and `|out|` its length. The **address** of the next output byte
  is `origin + |out|` (wrapping).
- "Read `n` bytes from S" takes the next `n` bytes of stream S in order and fails if fewer
  are left. "Copy `n` bytes from S" reads them and appends them to `out`.
- Byte values are hexadecimal. An opcode is named `m:op`, its opcode map `m` and its byte
  `op` (`0:E8` is `CALL rel32`, `1:B8` is `0F B8`).
- The x86 encoding is that of the Intel SDM (with APX's REX2 and EVEX map 4) and of
  sandpile.org. This document only says how its bytes are split and joined.

## 2. The module

- **Module**: name `exe-recons/x86`, version 7.
- **Params**: exactly 10 bytes, or 26 for a side output of absolute fields (§5.7).

  ```text
  le64    origin        the virtual address of the section's first byte
  u8      sentinel      bytes dropped from the end of the output, 0..15 (§5.1)
  u8      mode          0: x86-32, otherwise x86-64
  le64    base          (26 bytes only) the base of the fields' values and places
  le32    lo, hi        (26 bytes only) the range of the fields' values less base
  ```

- **Resources**: exactly one, the opcode classes of §4: 1280 bytes, five tables of 256 class
  codes (§4), one byte for each opcode `00`–`FF` in order: map 0 in x86-32, maps 1, 4 and 7,
  and map 0 in x86-64.
- **Inputs**: exactly 14, the streams of §3 in order. Each is of class `x86/NAME` (`x86/OP`,
  `x86/SIB`, ...).
- **Outputs**: exactly 2: the code of §5, and the side output of §5.7 (empty with params of 10
  bytes). Their lengths must be those the application declares.

The module is a part module (windows of a page for each input and for each output): the streams
are read in order in pieces, and the output is put out as it is built but for its last 16 bytes
(the sentinel, which is 15 at most, is cut off them; a larger one is refused) and for those from
the field of the first jump still waiting for its target (§5.6), so that nothing depends on the
lengths.

Version 7 reads the targets of RIP-relative operands in x86-64 through a cache of their own
(§5.4), its indices in `CALL_IDX`; its output is version 6's. Version 6 adds the side output, for `exe-recons/pe-reloc` to predict base relocations of; its
code is version 5's. Version 5 writes jumps of relative offsets other than calls as counts of
steps (§5.6), in
`JUMP8` and the stream `JUMPN` it adds. Version 4 was the same part module of 13 streams, its
`JUMP8` the offsets as they are and `JUMP` the targets of every `J4` that is not a call; its
output is version 3's byte for byte (version 3 was a whole module that held its inputs twice and
its output).

## 3. Streams

| # | name | contents |
|---|---|---|
| 0 | `OP` | the instruction stream: prefixes, map bytes, opcodes, ModR/M bytes, markers (§5.2), escaped bytes and jump table counts; the bytes of VEX and EVEX prefixes and REX bits (§5.2); 8-, 16- and 64-bit immediates; 16-bit displacements, addresses and jumps; padding records (§5.5) |
| 1 | `SIB` | SIB bytes |
| 2 | `CALL_IDX` | call cache indices and, in x86-64, address cache indices (§5.4), in the order read |
| 3 | `DISP8_SP` | 8-bit displacements from `rsp` (`esp`), with an index or not |
| 4 | `DISP8_BP` | 8-bit displacements from `rbp` (`ebp`) |
| 5 | `DISP8` | other 8-bit displacements without an index |
| 6 | `DISP8_IDX` | other 8-bit displacements with an index |
| 7 | `DISP32` | 32-bit displacements |
| 8 | `JUMP8` | 8-bit relative jumps: a count (§5.6), or `80` and the offset as it is |
| 9 | `JUMP` | 32-bit jump targets not written as counts, absolute: `le32` in x86-32, `le64` in x86-64; absolute far jump offsets (`le32`); entries of x86-64 jump tables, as they are (`le64`) |
| 10 | `IMM32` | 32-bit immediates |
| 11 | `ADDR` | 32- and 64-bit absolute addresses; in x86-64, the targets of RIP-relative operands missing from the address cache (`le64`) |
| 12 | `CALL` | call targets missing from the cache: `le32` in x86-32, `le64` in x86-64 |
| 13 | `JUMPN` | 32-bit relative jumps other than calls: a count (§5.6), or `80` for a target in `JUMP` |

All 14 are always present, possibly empty. Bytes left in any stream when decoding ends are
ignored. A field is read from the next bytes of its stream, whatever fields came before them:
`OP` holds its fields in the order §5 reads them.

## 4. Opcode classes

Each opcode has a class, which says what follows it:

| class | code | what follows |
|---|---|---|
| `N_` | 0 | nothing |
| `N1` | 1 | an 8-bit immediate |
| `N2` | 2 | a 16-bit immediate |
| `N4` | 3 | a 32-bit immediate, 16-bit with `66` |
| `NZ` | 4 | a 32-bit immediate, 64-bit with REX.W |
| `J1` | 5 | an 8-bit relative jump |
| `J4` | 6 | a 32-bit relative jump, 16-bit with `66` in x86-32 |
| `JA` | 7 | a 32-bit absolute jump offset, 16-bit with `66` in x86-32 |
| `A_` | 8 | an absolute address (§5.3) |
| `R1` | 9 | ModR/M, then an 8-bit immediate |
| `XX` | 10 | invalid: never decoded |
| `R4` | 11 | ModR/M, then as `N4` |
| `R_` | 12 | ModR/M, then nothing |
| `BP` | 13 | none: a 1-byte prefix |
| `M2` | 14 | ModR/M, then as `N2` (`0F 38`, which an encoder writes as map 2) |
| `M3` | 15 | ModR/M, then as `N4` (`0F 3A`, which an encoder writes as map 3) |

A class has ModR/M when its code is 9 or more (`XX` and `BP` are dealt with before); the
operand after ModR/M is then of the class whose code is the low two bits of the code (`R1` →
`N1`, `R4` and `M3` → `N4`, `R_` → `N_`, `M2` → `N2`).

`class(m, op)`, in mode x86-32 or x86-64, with `R` the resource:

- map 0: `R[op]` in x86-32, `R[1024 + op]` in x86-64, but `XX` for `F1` and `F4` (the markers
  of §5.2) whatever the resource holds;
- map 1: `R[256 + op]`;
- maps 2, 5 and 6: `R_`;
- map 3: `R1`;
- map 4: `R[512 + op]`;
- map 7: `R[768 + op]`;
- maps 8 to 15: `XX`.

The resource is what an encoder parsed by, so opcodes are added to it without a new version of
the module: a decoder takes whatever valid resource it is given (§7), never tables of its own.

*Informative, up to the prefixes below:* the tables that follow are this
implementation's resource (`aqr_exe::arch::x86::Opcodes::BUILTIN`), to show what one looks
like. They may change, as opcodes are added, and an archive holds the ones it was made with:
table 0 for map 0 in x86-32; the same in x86-64 but `XX` for
`06 07 0E 0F 16 17 1E 27 2F 37 3F 40`–`4F` `60 61 62 82 9A C4 C5 CE D4 D5 D6 EA`; tables 1 and
4 for maps 1 and 4; and for map 7, `R4` for `F8` and `XX` otherwise. Its `F1` and `F4` of map 0
are `XX`.

Table 0 (legacy map 0, one-byte opcodes):

| | x0 | x1 | x2 | x3 | x4 | x5 | x6 | x7 | x8 | x9 | xA | xB | xC | xD | xE | xF |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 0x | R_ | R_ | R_ | R_ | N1 | N4 | N_ | N_ | R_ | R_ | R_ | R_ | N1 | N4 | N_ | XX |
| 1x | R_ | R_ | R_ | R_ | N1 | N4 | N_ | N_ | R_ | R_ | R_ | R_ | N1 | N4 | N_ | N_ |
| 2x | R_ | R_ | R_ | R_ | N1 | N4 | BP | N_ | R_ | R_ | R_ | R_ | N1 | N4 | BP | N_ |
| 3x | R_ | R_ | R_ | R_ | N1 | N4 | BP | N_ | R_ | R_ | R_ | R_ | N1 | N4 | BP | N_ |
| 4x | N_ | N_ | N_ | N_ | N_ | N_ | N_ | N_ | N_ | N_ | N_ | N_ | N_ | N_ | N_ | N_ |
| 5x | N_ | N_ | N_ | N_ | N_ | N_ | N_ | N_ | N_ | N_ | N_ | N_ | N_ | N_ | N_ | N_ |
| 6x | N_ | N_ | R_ | R_ | BP | BP | BP | BP | N4 | R4 | N1 | R1 | N_ | N_ | N_ | N_ |
| 7x | J1 | J1 | J1 | J1 | J1 | J1 | J1 | J1 | J1 | J1 | J1 | J1 | J1 | J1 | J1 | J1 |
| 8x | R1 | R4 | R1 | R1 | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ |
| 9x | N_ | N_ | N_ | N_ | N_ | N_ | N_ | N_ | N_ | N_ | JA | N_ | N_ | N_ | N_ | N_ |
| Ax | A_ | A_ | A_ | A_ | N_ | N_ | N_ | N_ | N1 | N4 | N_ | N_ | N_ | N_ | N_ | N_ |
| Bx | N1 | N1 | N1 | N1 | N1 | N1 | N1 | N1 | NZ | NZ | NZ | NZ | NZ | NZ | NZ | NZ |
| Cx | R1 | R1 | N2 | N_ | R_ | R_ | R1 | R4 | N2 | N_ | N2 | N_ | N_ | N1 | N_ | N_ |
| Dx | R_ | R_ | R_ | R_ | N1 | N1 | N_ | N_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ |
| Ex | J1 | J1 | J1 | J1 | N1 | N1 | N1 | N1 | J4 | J4 | A_ | J1 | N_ | N_ | N_ | N_ |
| Fx | BP | N_ | BP | BP | N_ | N_ | R1 | R4 | N_ | N_ | N_ | N_ | N_ | N_ | R_ | R_ |

Table 1 (legacy map 1, `0F xx`):

| | x0 | x1 | x2 | x3 | x4 | x5 | x6 | x7 | x8 | x9 | xA | xB | xC | xD | xE | xF |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 0x | R_ | R_ | N_ | N_ | XX | N_ | N_ | N_ | N_ | N_ | XX | XX | XX | R_ | N_ | R1 |
| 1x | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | XX | R_ | R_ |
| 2x | R_ | R_ | R_ | R_ | XX | XX | XX | XX | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ |
| 3x | N_ | N_ | N_ | N_ | N_ | N_ | XX | N_ | M2 | XX | M3 | XX | XX | XX | XX | XX |
| 4x | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ |
| 5x | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ |
| 6x | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ |
| 7x | R1 | R1 | R1 | R1 | R_ | R_ | R_ | N_ | N_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ |
| 8x | J4 | J4 | J4 | J4 | J4 | J4 | J4 | J4 | J4 | J4 | J4 | J4 | J4 | J4 | J4 | J4 |
| 9x | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ |
| Ax | N_ | N_ | N_ | R_ | R1 | R_ | R_ | R_ | N_ | N_ | N_ | R_ | R1 | R_ | R_ | R_ |
| Bx | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | N_ | R_ | R1 | R_ | R_ | R_ | R_ | R_ |
| Cx | R_ | R_ | R1 | R_ | R1 | R1 | R1 | R_ | N_ | N_ | N_ | N_ | N_ | N_ | N_ | N_ |
| Dx | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ |
| Ex | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ |
| Fx | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | XX |

Table 4 (EVEX map 4, APX):

| | x0 | x1 | x2 | x3 | x4 | x5 | x6 | x7 | x8 | x9 | xA | xB | xC | xD | xE | xF |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 0x | R_ | R_ | R_ | R_ | XX | XX | XX | XX | R_ | R_ | R_ | R_ | XX | XX | XX | XX |
| 1x | R_ | R_ | R_ | R_ | XX | XX | XX | XX | R_ | R_ | R_ | R_ | XX | XX | XX | XX |
| 2x | R_ | R_ | R_ | R_ | R1 | XX | XX | XX | R_ | R_ | R_ | R_ | R1 | XX | XX | XX |
| 3x | R_ | R_ | R_ | R_ | XX | XX | XX | XX | R_ | R_ | R_ | R_ | XX | XX | XX | XX |
| 4x | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ | R_ |
| 5x | XX | XX | XX | XX | XX | XX | XX | XX | XX | XX | XX | XX | XX | XX | XX | XX |
| 6x | R_ | R_ | XX | XX | XX | R_ | R_ | XX | XX | R4 | XX | R1 | XX | XX | XX | XX |
| 7x | XX | XX | XX | XX | XX | XX | XX | XX | XX | XX | XX | XX | XX | XX | XX | XX |
| 8x | R1 | R4 | XX | R1 | N_ | N_ | XX | XX | R_ | XX | XX | XX | XX | XX | XX | R_ |
| 9x | XX | XX | XX | XX | XX | XX | XX | XX | XX | XX | XX | XX | XX | XX | XX | XX |
| Ax | XX | XX | XX | XX | XX | R_ | XX | XX | XX | XX | XX | XX | XX | R_ | XX | R_ |
| Bx | XX | XX | XX | XX | XX | XX | XX | XX | XX | XX | XX | XX | XX | XX | XX | XX |
| Cx | R1 | R1 | XX | XX | XX | XX | XX | XX | XX | XX | XX | XX | XX | XX | XX | XX |
| Dx | R_ | R_ | R_ | R_ | XX | XX | XX | XX | XX | XX | XX | XX | XX | XX | XX | XX |
| Ex | XX | XX | XX | XX | XX | XX | XX | XX | XX | XX | XX | XX | XX | XX | XX | XX |
| Fx | R_ | R_ | R_ | XX | R_ | R_ | R1 | R4 | R_ | R_ | XX | XX | XX | XX | R_ | R_ |

*(End of the informative tables.)*

The **prefixes** are `26 2E 36 3E 64 65 66 67 F0 F2 F3`, the only opcodes that the resource
may give the class `BP`, in map 0 only. The set `P` of prefixes seen since the last instruction
is what "with `66`" and the like refer to.

## 5. Decoding

### 5.1 The loop

State: `out` empty, the set `P` empty, the flag `pad` clear, the call cache of §5.4 and the
steps of §5.6. Then, as long as `pad` is set or `OP` has bytes left:

1. If `pad` is set: read a padding record (§5.5), clear `pad`, and repeat.
2. Otherwise a step begins (§5.6); read a byte `b` from `OP` and decode an item (§5.2).

At the end, it is an error if a jump still waits (§5.6). Drop the last `sentinel` bytes of `out`
(an error if it is shorter). `out` is the output.

### 5.2 Items

By `b`:

- `F4` (escape): read a byte from `OP` and append it. Empty `P`.
- `F1` (jump table): read `c` from `OP`; `c + 1` entries follow. In x86-64, copy 8 bytes from
  `JUMP` per entry. In x86-32, read a call target per entry (§5.4) and append it as
  `le32`. `P` is kept.
- `C4`, `C5`, `62` (VEX3, VEX2, EVEX): read from `OP` the EVEX byte (EVEX only), then the
  VEX byte, then the REX byte, then the next byte `b`; continue below with this prefix.
- `0F` (REX) and `D5` (REX2), in x86-64 only (an error in x86-32): read the REX byte from
  `OP`, then the next byte `b`; continue below with this prefix.
- Anything else: an instruction without such a prefix, continued below.

Then the opcode: if `b` is `40`–`4F`, the map is `m = b − 40` and the opcode the next byte
`op` from `OP`; otherwise `m = 0` and `op = b`. With its class `k = class(m, op)`:

- `XX`: an error.
- `BP` (only in map 0): add `op` to `P`, append `op`, and go on to the next item. (Encoders
  never put a prefix marker before it; this implementation then appends `op` alone.)
- Anything else: the instruction of §5.3.

### 5.3 Instructions

1. **Prefix and opcode bytes.** By the prefix:
   - VEX3: with `v` the VEX byte and `r` the REX byte, an error unless `v ≥ 80`,
     `r < 10` and `m < 16`. Append `C4`, `((~r & 7) << 5) | m`, `((r & 8) << 4) | (v & 7F)`,
     `op`.
   - VEX2: an error unless `v ≥ 80`, `r & FB = 0` and `m = 1`. Append `C5`,
     `((~r & 4) << 5) | (v & 7F)`, `op`.
   - EVEX: with `e` the EVEX byte, an error unless `e & 28 = 0`, `r < 80` and `m < 8`.
     Append `62`, then
     `x = ((~r & 7) << 5) | ((~r >> 2) & 10) | ((~r >> 1) & 08) | m`,
     `y = ((r & 8) << 4) | (v & 7B) | ((~r >> 3) & 04)`,
     `z = e | ((v & 04) << 3) | ((v >> 4) & 08)`, then `op` (all in `u8`).
   - REX: an error unless `r < 10`; append `40 | r`, then the opcode bytes below.
   - REX2: append `D5`, `r`, then the opcode bytes below.
   - none: the opcode bytes below.

   The opcode bytes, by `m`: `op` for 0, `0F op` for 1, `0F 38 op` for 2, `0F 3A op` for 3;
   any other map is an error here (they come with VEX or EVEX only).
2. **State.** Take `P` as the instruction's prefixes and empty it. With `r` the REX byte of
   the instruction (0 if none), **REX.W** is `r & 8 ≠ 0`, **REX.X** `r & 2 ≠ 0` and **REX.B**
   `r & 1 ≠ 0`. The opcode `m:op` adjusts:
   - `0:9A`, `0:EA`, `0:C8`: copy 2 bytes from `OP` first (the segment of a far pointer,
     or `ENTER`'s 16-bit operand).
   - `0:F6`, `0:F7`, `4:F6`, `4:F7`: if the `reg` field (bits 5–3) of the next byte of `OP`,
     its ModR/M, is 2 or more, the class is `R_` (an error if `OP` is empty).
   - `1:B8` with `F2` or `F3` in `P` (`POPCNT`): the class is `R_`.
   - `7:F8`: `66` is taken out of `P`.
3. **Padding.** `pad` is set if `m:op` is one of `0:9A 0:C2 0:C3 0:CA 0:CB 0:CC 0:CF 0:E8
   0:E9 0:EA 0:EB` (calls, jumps, returns and `INT3`), and cleared otherwise.
4. **ModR/M**, if the class has it (§4): read the ModR/M byte `M` from `OP` and append it;
   the class becomes that of its low two bits. With `mod = M >> 6`, `rm = M & 7`, and
   **addr16** meaning x86-32 with `67` in `P`:
   - if not addr16, `mod < 3` and `rm = 4`: read the SIB byte `S` from `SIB` and append it;
     otherwise `S = 0`.
   - The displacement:

     | condition | what is appended |
     |---|---|
     | `mod = 0`, addr16, `rm = 6` | 2 bytes copied from `OP` |
     | `mod = 0`, addr16, other `rm` | nothing |
     | `mod = 0`, `rm = 5`, x86-64 | `le32` of `A − (address + 4 + d)`, truncated, for `A` an address target (§5.4) |
     | `mod = 0`, `rm = 5`, x86-32 | 4 bytes copied from `ADDR` |
     | `mod = 0`, `S & 7 = 5` | 4 bytes copied from `DISP32` |
     | `mod = 1` | 1 byte copied from the stream of the table below |
     | `mod = 2`, addr16 | 2 bytes copied from `OP` |
     | `mod = 2` | 4 bytes copied from `DISP32` |
     | otherwise | nothing |

     The rows are tried in order. `address` is that of the displacement's first byte, and `d`
     the size of the immediate still to come: 1 for `N1`, 2 for `N4` with `66` in `P`, 4 for
     `N4` without, and 0 for any other class (`N2` too). The result is the RIP-relative
     displacement whose target is `A`.

     The stream of an 8-bit displacement, by the first row that holds:

     | condition | stream | (as in) |
     |---|---|---|
     | addr16 | `DISP8` | `[bp+si+d8]` |
     | `rm = 4`, `S & 7 = 4`, not REX.B | `DISP8_SP` | `[rsp+d8]`, `[rsp+rcx*2+d8]` |
     | `rm = 4`, `(S >> 3) & 7 ≠ 4` or REX.X | `DISP8_IDX` | `[rcx+rdx*4+d8]`, `[rcx+r12+d8]` |
     | `rm = 5`, not REX.B | `DISP8_BP` | `[rbp+d8]` |
     | otherwise | `DISP8` | `[rcx+d8]`, `[r12+d8]`, `[r13+d8]` |

     (The bits that REX2 and EVEX add for registers 16 to 31 are not looked at.)
5. **The operand**, by the class:
   - `J4`, in x86-32 with `66` in `P`: copy 2 bytes from `OP`.
   - `J4` of `0:E8` (`CALL`): the target `T` is a call target (§5.4). Append the `le32` of
     `T − (address + 4)`, truncated, `address` being that of its first byte.
   - `J4` otherwise: read a byte `c` from `JUMPN`. If `c ≠ 80`, the field is of 4 bytes and
     count `c` (§5.6). If `c = 80`, the target `T` is a `le64` from `JUMP` in x86-64 or a
     `le32` from `JUMP` in x86-32, appended as for a call.
   - `A_`: `n` bytes copied from `OP` for `n` = 2, or from `ADDR` for `n` = 4 or 8. For
     `0:EA`, `n` is 2 with `66` in `P` and 4 without; for the others, `n` is 4 in x86-32 and
     8 in x86-64, halved with `67` in `P`.
   - `JA`: in x86-32 with `66` in `P`, 2 bytes copied from `OP`; otherwise 4 bytes copied
     from `JUMP`.
   - `J1`: read a byte `c` from `JUMP8`. If `c ≠ 80`, the field is of 1 byte and count `c`
     (§5.6); if `c = 80`, 1 byte copied from `JUMP8`.
   - `N_`: nothing.
   - `N1`, `N2`, `N4`, `NZ`: `NZ` without REX.W is `N4`; then `N4` with `66` in `P` is `N2`.
     Copy 1, 2, 4 or 8 bytes (`N1`, `N2`, `N4`, `NZ`), from `IMM32` for 4 and from `OP`
     otherwise.

The REX byte of a VEX or EVEX prefix carries its W, X and B bits as bits 3, 1 and 0, as that
of a REX or REX2 prefix does, so REX.W, REX.X and REX.B read them.

### 5.4 The call cache

The cache holds 256 `u64` entries, all 0 at the start. A **call target** is read thus: read
an index `i` from `CALL_IDX`. If `i < FF`, the target is entry `i`. If `i = FF`, it is a
`le64` from `CALL` in x86-64, or a `le32` from `CALL` in x86-32 (zero-extended). Then the
target moves to the front: entries `0 … i−1` move to `1 … i` (for `FF`, entries `0 … FE` move
to `1 … FF` and the last one is dropped), and entry 0 becomes the target.

Calls and the entries of x86-32 jump tables share the cache.

The **address cache** is another of the same kind, for x86-64 alone: an **address target** is
read as a call target is, its index from `CALL_IDX` too, but from this cache, and with `FF` a
`le64` from `ADDR`; it then moves to the front of this cache alike.

### 5.5 Padding records

A record is read from `OP`, `a` being the address of the next output byte. By its first byte:

- `00`: nothing.
- `01`: `16 − (a & F)` bytes `CC` are appended (16 where `a` is a multiple of 16).
- `02`: one byte `CC` is appended.
- `03`: read a length `n` and copy `n` bytes, from `OP`; repeat while `n = FF`.
- anything else: an error.

A record follows every instruction that sets `pad`, even the last one of the section.

### 5.6 Jump counts

A **step** begins at each item (§5.2: an escaped byte, a jump table, a prefix, an
instruction), at the address of the next output byte then; padding records are no steps. Steps
are numbered from 0 in order. The decoder remembers the addresses of the last 128 steps begun.

A jump's field of `s` bytes (1 or 4) of **count** `c` (a byte other than `80`, taken as a
signed `i8`, −127 to 127) has its **target**, the step numbered `n + c`, `n` being the number
of steps begun (so the step after the jump's own is `n`, and `c = −1` is the jump's own step).
With `end` the address after its field, its value is the `le` of `s` bytes of
`target's address − end`, truncated:

- `c < 0`: the target's step has begun. It is an error if `n + c < 0`. Append the value; with
  `s = 1` it is an error if it is below −128.
- `c ≥ 0`: append `s` bytes 0, and the jump **waits**. When the step numbered `n + c` begins,
  each jump waiting for it is written: its field takes the value. It is an error if the value
  is above 4096, or above 127 with `s = 1`.

So a jump waits for at most 127 steps and 4096 bytes after its field; the decoder may put out the
output before the field of the first jump waiting. Where its target is not a step (an
instruction's bytes, a padding record, the end of the section), or too far, a jump is written
as `80` and its target (§5.3).

### 5.7 The side output

With params of 26 bytes, the decoder tells of the **absolute fields** as it appends them: in
x86-32 the fields of 4 bytes, in x86-64 those of 8, of these alone:

- the addresses of `mod = 0`, `rm = 5` in x86-32 (`[disp32]`, from `ADDR`);
- the displacements of 32 bits (from `DISP32`);
- the addresses of `A_` (from `ADDR`), and the offsets of `JA` (from `JUMP`);
- the immediates of `N4` and `NZ` (from `IMM32` and `OP`);
- the entries of x86-32 jump tables (§5.2).

(Not the RIP-relative targets of x86-64, nor jumps and calls, which are relative in the code.)
A field at `address` holding `v` (its bytes as `le32` or `le64`) is put to the side output, as
`le32 (address − base)` truncated, where `(v − base) mod 2^64` is from `lo` to `hi` and all
its bytes are within the code (before the sentinel dropped: `address + size ≤ origin + len₀`,
`len₀` the code's declared length). The side output is these in order. With params of 10
bytes, it is empty.

These are where the image's base relocations are likely to be: `exe-recons/pe-reloc` takes
them as its predictions (§R).

## 6. Encoding *(encoder)*

`aqr_exe::arch::x86::encode` takes the code, its origin and the mode, and never fails. The code
is extended with 15 zero bytes, the **sentinel**, so that an instruction can be parsed whole
near the end; while some of the original bytes are left, an item is encoded at the current
position:

1. **Padding**, after an instruction that set `pad`: the bytes up to the sentinel are scanned
   for zero bytes at the start, then for any number of `CC`, `90`, `66 90`, `0F 1F 00`,
   `0F 1F 40 xx`, `0F 1F 44 00 xx`, `66 0F 1F 44 00 xx`, `0F 1F 80 xx xx xx xx`,
   `0F 1F 84 00 xx xx xx xx`, and the latter with one to three `66` before it. What matched
   (possibly nothing) is written as `00` if nothing, `01` if all `CC` up to the next
   multiple of 16, `02` if a single `CC`, and otherwise as `03`, then the bytes in chunks of
   255, each after `FF`, then the rest after its length.
2. **Jump tables**, of at least 3 entries, up to the sentinel. In x86-32, at any position: a
   run of `le32` values within the section's addresses, `[origin, origin + length − 1]`. In
   x86-64, at addresses that are multiples of 8: a run of `le64` values within
   `±(length − 1)` as signed integers. The run is cut into tables of at most 256 entries,
   each written as `F1`, its count less one in `OP`, and the entries.
3. **An instruction**, parsed as §5.3 reads it:
   - VEX3 (unless bit 4 of its first payload byte is set), VEX2 and EVEX prefixes are taken
     in x86-64, and in x86-32 when the byte after `C4`, `C5` or `62` has `mod = 3` (otherwise
     they are `LES`, `LDS`, `BOUND`). Their bits are rearranged as the inverses of §5.3.
   - Otherwise, in x86-64, a REX byte (`40`–`4F`) is taken as `0F` in `OP` and its low
     nibble in `REX`, and `D5` with the next byte as REX2. Then `0F` starts map 1.
   - `0F 38` and `0F 3A` become maps 2 and 3 (with a VEX or EVEX prefix, they are invalid).
   - The map byte `40 + m` is written before the opcode when `m > 0`, and also when `op` is
     itself `40`–`4F`, so that it cannot be read as one.
   - Escaped instead (`F4` and the instruction's first byte, after which parsing resumes at
     the next byte, with the prefixes dropped): an opcode of class `XX`, a 1-byte prefix
     after a REX, REX2 or VEX prefix, and, without such prefix, `C4`, `C5`, `62` and `D5` in
     map 0 (which would read as markers).
   - A 1-byte prefix is written alone and added to `P`.
   - The remaining fields go to the streams of §5.3. Relative targets are made absolute:
     `JUMP` and `ADDR` hold the 64-bit address in x86-64, `JUMP` the 32-bit one in x86-32. A call target
     already in the cache is written as its index; otherwise `FF` and the target, and the
     cache is updated as in §5.4 either way.
   - A jump other than a call (`J1`, and `J4` but in x86-32 with `66`) is written as a count
     where its target is the address of a step within 127 steps either way, and no more than
     4096 bytes after its field when ahead (a jump of 8 bits always is); otherwise escaped
     (§5.6). The steps ahead are those that the encoding goes on to make: a jump ahead waits
     in the encoder too, the bytes of the escaped ones put into `JUMP8` and `JUMP` at their
     places once the streams are made.
4. When the original bytes are used up, an instruction may have run into the sentinel: the
   number of sentinel bytes left unread is subtracted from 15 to give `sentinel`. A record of
   padding is written if `pad` is still set.

`aqr_exe::format::pe::locate_code` lists the sections of a PE32 or PE32+ image with
`IMAGE_SCN_CNT_CODE` (`0x20`), at `ImageBase + VirtualAddress`, stored at `PointerToRawData`
for `SizeOfRawData` bytes. The machine type is not checked. aqr-compress (`src/exe/mod.rs`) applies
the module to each such section that lies within the file and after the previous one, cut to
the file, with `mode` from the image's magic and `Opcodes::BUILTIN` as the resource. The rest
of the image is one stream of class `pe`, sliced around the sections. aqr-compress keeps the
image raw if the formula would not archive smaller.

## 7. Validation

The module fails if:

- the params are not 10 or 26 bytes long, there is not exactly one resource, or not exactly 14
  inputs;
- the resource is not 1280 bytes long, holds a byte above `0F` (no class), or gives the class
  `BP` to an opcode other than a prefix of map 0 (§4);
- a stream runs out where a byte is to be read or copied, or a padding record starts with a
  byte above `03`;
- a jump's count is of a step before the first, gives a value out of bounds, or waits at the end
  (§5.6);
- an opcode is of class `XX`, a map is above 3 without a VEX or EVEX prefix, a REX or REX2
  marker appears in x86-32, or the bits of a prefix fail the checks of §5.3;
- `out` is shorter than `sentinel` at the end, or either output is not of its declared length.

# The `exe-recons/x86-remap` module

This part specifies the module `exe-recons/x86-remap`, which rebuilds a section of x86 code
as `exe-recons/x86` does (§2–§7), from the streams of that module and four more, as
`exe-recons/arm64-remap` does for ARM64 (§M): the targets of some calls and jumps, and some
RIP-relative addresses, are those of another image (another version of the program), so that
the streams of code that moved match the other's; a flag per reference tells which, and a map
of each value so written to the reference's own rebuilds them. The map is over the values that
the flagged references hold, so the other image is not an input. The conventions of §1 hold.

## N1. The module
- **Module**: name `exe-recons/x86-remap`, version 3 (version 2 decoded as version 6 of
  `exe-recons/x86`).
- **Params** and **Resources**: as for `exe-recons/x86` (§2).
- **Inputs**: exactly 18, the streams of §3 (0–13, each of class `x86/NAME`), then those of §N2.
- **Output**: the code, `len` bytes long.

## N2. Streams

| # | name | contents |
|---|---|---|
| 0–13 | | as in §3 |
| 14 | `CALLF` | a flag per target of `0:E8` (`CALL`), in order, a bit each, the most significant of each byte first |
| 15 | `JUMPF` | a flag per target of another `J4` read from `JUMP` (not one of a count, nor with `66` in x86-32) |
| 16 | `ADDRF` | a flag per operand of `mod = 0`, `rm = 5` read from `ADDR` (`[rip+disp32]` in x86-64, `[disp32]` in x86-32) |
| 17 | `MAP` | the map of the values flagged (§N3) |

Version 1 was of 17 inputs, those of version 4 of `exe-recons/x86` (no `JUMPN`, every jump's
target in `JUMP`) and these four. A jump written as a count (§5.6) is no reference: it does not
change as the code moves.

## N3. Decoding

`W` is `2^64 − 1` in x86-64 and `2^32 − 1` in x86-32. The **references** are the call targets
and jump targets `T` of §5.3 step 5 (`J4`, as read from `CALL_IDX`, `CALL` or `JUMP`), and the
addresses `A` of §5.3 step 4 (`mod = 0`, `rm = 5`, read from `ADDR`); a reference's **field**
is the 4 bytes it is appended as.

1. **Code.** Decode as §5. As each reference is appended, read the next bit of the flag stream
   of its kind (`CALLF`, `JUMPF` or `ADDRF`); where it is 1, note its value `v = T & W` (or
   `A & W`) and where its field is in `out`. Each flag stream must then be read to its last
   byte, the bits left in it 0.
2. **Map.** The distinct values noted in ascending order, `v₁ < … < vₘ`: read `m` unsigned
   LEB128s from `MAP`, of 10 bytes at most (the tenth below 2); with `zᵢ` the `i`-th,
   `dᵢ = (zᵢ >> 1) XOR −(zᵢ & 1)` (of 64 bits), in x86-32 a value of 32 bits sign-extended,
   `s₀ = 0` and `sᵢ = (sᵢ₋₁ + dᵢ) & W`. `MAP` must then be read to its end.
3. **Fields.** To each field noted, of value `vᵢ`, add `sᵢ` modulo `2^32` (as `le32`). The
   field must be within the output (after the sentinel is dropped).

So a flagged reference's own value is `(vᵢ + sᵢ) & W`, its field the one §5.3 makes of that.

## N4. Validation

The module fails if `exe-recons/x86` would (§7), of streams 0–13, or if there are not exactly
18 inputs; a flag stream runs out, or is longer than its flags, or its bits after them are not
0; a LEB128 of `MAP` runs out, is longer than 10 bytes, or is not of 32 bits sign-extended in
x86-32; `MAP` has bytes left; or a field noted is not within the output.

## N5. Encoding *(encoder)*

`aqr_exe::arch::x86::remap::Remap::new` matches the functions of two images as §M5 does, by
byte: the code with the fields of the references cleared (of every jump of 32 bits, as a count
or not), cut where calls go (and at the sections' starts), the references all of one space
(addresses). `remap::encode` flags the
references the map has whose fields are within the section (not those of the zeros the encoder
reads past the end, §6) and writes them as the reference's values, the call cache (§5.4) going
by the values so written. aqr-compress plans the x86 images of Mach-O files with the ARM64 ones
(§M5), each architecture and mode apart.

# The `exe-recons/arm64` module

This part specifies the module `exe-recons/arm64`, which rebuilds a section of ARM64 (A64)
machine code. The instructions stay in one stream, as big-endian words, so that their opcode
bits come first and repeated instructions match as a whole; the targets of `BL` and `ADRP`
are made absolute, so that calls to one function and references to one page look alike; and
the offsets of local branches are taken out of their words, which then repeat, to streams of
their own, zigzag coded, a byte of each in each. Any byte sequence can be encoded. The
conventions of §1 hold.

## A1. The module

- **Module**: name `exe-recons/arm64`, version 2.
- **Params**: exactly 8 bytes, `le64 origin`, the virtual address of the section's first byte.
- **Resources**: none.
- **Inputs**: exactly 11, the streams of §A2 in order, each of class `arm64/NAME`.
- **Output**: the section of §A3, `len` bytes long (the `len` the application declares).

Version 2 is a part module (windows of a page for each input and for the output) of the same
params, inputs and output: the streams are read in order in pieces and the section is put out
64 KiB at a time, so that nothing depends on the lengths. The output is version 1's byte for
byte. Every stream must be read to its end, as in version 1.

## A2. Streams

| # | name | contents |
|---|---|---|
| 0 | `CODE` | one `be32` word per instruction, transformed (§A3) |
| 1–4 | `B3` … `B0` | offsets of `B`: bytes 3 (most significant) to 0 of their zigzag values |
| 5–7 | `BCOND2` … `BCOND0` | offsets of `B.cond`, `BC.cond`, `CBZ` and `CBNZ`: bytes 2 to 0 |
| 8–9 | `TBZ1`, `TBZ0` | offsets of `TBZ` and `TBNZ`: bytes 1 and 0 |
| 10 | `TAIL` | the last `len mod 4` bytes of the section, as they are |

## A3. Decoding

For `k` from 0 to `floor(len / 4) − 1`, with `pc = origin + 4k`: read `w` as a `be32` from
`CODE`, rebuild it by the first row of the table that its bits match, and append it to `out`
as a `le32`. `x[h:l]` are bits `h` down to `l` of `x`; `m(n) = 2^n − 1`.

| instruction | match | rebuilt |
|---|---|---|
| `BL` | `w & FC000000 = 94000000` | `w[25:0] ← (w[25:0] − (pc >> 2)) & m(26)` |
| `ADRP` | `w & 9F000000 = 90000000` | with `a = w[23:5] · 4 + w[30:29]`, `r = (a − (pc >> 12)) & m(21)`: `w[30:29] ← r & 3`, `w[23:5] ← r >> 2` |
| `B` | `w & FC000000 = 14000000` | local branch: field `w[25:0]` (26 bits), streams `B3`… |
| `B.cond`, `BC.cond` | `w & FF000000 = 54000000` | local branch: field `w[23:5]` (19 bits), streams `BCOND2`… |
| `CBZ`, `CBNZ` | `w & 7E000000 = 34000000` | as `B.cond` |
| `TBZ`, `TBNZ` | `w & 7E000000 = 36000000` | local branch: field `w[18:5]` (14 bits), streams `TBZ1`… |
| anything else | | `w` as it is |

A **local branch** of a field of `n` bits: the field of `w` must be 0. Read one byte from each
of its `ceil(n / 8)` streams, most significant first, into `z`, which must be below `2^n`.
The offset is `v = (z >> 1) XOR −(z & 1)` (unsigned wrapping), and the field becomes
`v & m(n)`.

Then copy `len mod 4` bytes from `TAIL`. The matches only look at bits outside the fields
that are transformed, so a word is rebuilt by the same row it was encoded by.

## A4. Encoding *(encoder)*

`aqr_exe::arch::arm64::encode` takes the code and its origin, and never fails. Each whole
word, read as a `le32`, is matched against the table of §A3 in order and transformed the
other way: for `BL` and `ADRP` the target is added to `pc >> 2` or `pc >> 12` instead of
subtracted; for a local branch, the field is cleared and its value `v`, sign-extended from
its `n` bits to `s`, is written as `z = (s << 1) XOR (s >> 31)` (arithmetic shift), a byte to
each stream. The word goes to `CODE` big-endian, and the bytes after the last whole word to
`TAIL`.

aqr-compress filters the sections with instructions of Mach-O images of `CPU_TYPE_ARM64`
(`S_ATTR_PURE_INSTRUCTIONS` or `S_ATTR_SOME_INSTRUCTIONS`, not zero-filled) and the
executable sections of PE images whose machine is `AA64`.

Why this layout (measured on 298 MB of code from Mach-O files: Rust, Go, C and C++, LLVM;
zstd -9, each stream on its own): the code alone, 114.6 MB; with xz's ARM64 BCJ filter (`BL`
and `ADRP` absolute), 100.7 MB (−12.1%); with this filter, 94.5 MB (−17.6%). Splitting every
instruction into its fields by encoding class (registers by role, immediates by kind) archived
larger than the code alone: words repeat as a whole and lose their matches once apart. Taking
`BL` or `ADRP` targets or immediates out of the words, or making local branches absolute, is
larger too; zigzag coding and byte planes together take 2.6 points off the offsets' bytes
as they are.

## A5. Validation

The module fails if:

- the params are not 8 bytes long, or there are resources, or not exactly 11 inputs;
- a stream runs out where a byte is to be read;
- a local branch's field in `CODE` is not 0, or its zigzag value is not below `2^n`;
- any stream has bytes left once the output is `len` bytes long.

# The `exe-recons/arm64-remap` module

This part specifies the module `exe-recons/arm64-remap`, which rebuilds a section of ARM64
code as `exe-recons/arm64` does (§A1–§A5), from the streams of that module and four more: the
targets of some `BL` and pages of some `ADRP` are written in `CODE` as those of another image
(another version of the program), so that the words of code that moved between the versions
match the other's; a flag per `BL` and per `ADRP` tells which, and a map of each value so
written to the instruction's own target rebuilds them. The other image is not an input: the
map is over the values that the flagged instructions hold. The conventions of §1 hold.

## M1. The module
- **Module**: name `exe-recons/arm64-remap`, version 1.
- **Params**: exactly 8 bytes, `le64 origin`, as for `exe-recons/arm64`.
- **Resources**: none.
- **Inputs**: exactly 15, the streams of §A2 (0–10, each of class `arm64/NAME`), then those of
  §M2.
- **Output**: the section, `len` bytes long.

## M2. Streams

| # | name | contents |
|---|---|---|
| 0–10 | | as in §A2 |
| 11 | `BLF` | a flag per `BL` of `CODE`, in order, a bit each, the most significant of each byte first |
| 12 | `ADRPF` | a flag per `ADRP` of `CODE`, as `BLF` |
| 13 | `BLMAP` | the map of the `BL` fields flagged (§M3) |
| 14 | `ADRPMAP` | the map of the `ADRP` fields flagged |

## M3. Decoding

The **field** of a word of `CODE` matching the row `BL` of §A3 is `w[25:0]` (`n` = 26 bits),
and that of one matching `ADRP` is `a = w[23:5] · 4 + w[30:29]` (`n` = 21 bits); writing a
field back sets those bits.

1. **Flags.** For each of the first `floor(len / 4)` words of `CODE` (which must be there)
   that matches `BL` or `ADRP`, read the next bit of `BLF` or `ADRPF`; where it is 1, note the
   word's field among the values of `BL` or `ADRP`. Each flag stream must then be read to its
   last byte, the bits left in it 0.
2. **Maps.** For `BL`, the distinct values noted in ascending order, `v₁ < … < vₘ`: read `m`
   unsigned LEB128s from `BLMAP`, of 5 bytes at most and each below `2^n`; with `zᵢ` the
   `i`-th, `dᵢ = (zᵢ >> 1) XOR −(zᵢ & 1)`, `s₀ = 0` and `sᵢ = (sᵢ₋₁ + dᵢ) & m(n)`, the value `vᵢ`
   maps to `T(vᵢ) = (vᵢ + sᵢ) & m(n)`. `BLMAP` must then be read to its end. The same for
   `ADRP`, from `ADRPMAP`.
3. **Code.** Decode as §A3, but that a word matching `BL` or `ADRP` takes its next flag
   (in order, as in step 1): where it is 1, its field is first written back as `T(field)`.

So `T(v) − v` is the shift of each value flagged, which the map gives as differences of
shifts from one value to the next.

## M4. Validation

The module fails if:

- the params are not 8 bytes long, or there are resources, or not exactly 15 inputs;
- `CODE` is shorter than `floor(len / 4)` words;
- a flag stream runs out, or is longer than its flags, or its bits after them are not 0;
- a map's LEB128 runs out or is longer than 5 bytes, its value is not below `2^n`, or the map
  has bytes left;
- any of §A5's conditions, of streams 0–10.

## M5. Encoding *(encoder)*

`aqr_exe::arch::arm64::remap::Remap::new` maps an image (its code sections) to a reference
image, after Courgette:

- **Functions**: the words from each target of a `BL` within the code to the next (and from
  each section's start), hashed with their `BL` and `ADRP` fields cleared. Those whose hash
  is the only one of its kind in both images, of one length, are matched; the `BL` targets and
  `ADRP` pages at the same places in them, and their starts, vote for the reference's value
  each of the image's goes to.
- **Rounds** (16 at most, while any are matched): a function of the reference not matched yet
  is matched to the image's whose start its own maps to by the votes so far, or else to the
  one its matched neighbours' shift tells where the last matched before it and the first after
  it moved alike. Their words alike from the start, and from the end, as far as they go, vote.
  Asking those to be some share of the words, or aligning the words between them (Myers'
  diff), maps fewer.
- **The map**: the image's value most voted for each of the reference's; then each of the
  image's values that one value of the reference maps to. Values mapped to themselves are
  kept: unflagged, they cost more flags (of an image remapped by aqr-compress below, `BLF`
  556 KB in place of 172 KB) than their entries in the map.

`remap::encode` writes each `BL` and `ADRP` whose field the map has as the reference's, its
flag 1. aqr-compress (`exe::plan`) remaps the ARM64 images (and the x86 ones, §N5) of the
Mach-O files of a batch
whose code is over half the bound of a solid block (so that their code streams are cut into
pieces, which go with those alike of other streams; shorter streams go one after another as
their files do, rarely by their parents'): a maximum spanning forest of how alike they are (the share of their
functions' hashes, a sixteenth of them sampled, in both; 0.1 at least), each image mapped to
its parent and that composed with its parent's own map, so that a tree is written in the
address space of its root. Values that two would map to after composing are left unmapped.

# The `exe-recons/arm64-delta` module

This part specifies the module `exe-recons/arm64-delta`, which rebuilds a `CODE` stream of
`exe-recons/arm64` or `exe-recons/arm64-remap` (§A2; an input of theirs, not a section), or any
other stream of 4-byte words (aqr-compress gives it Mach-O tables of pointers), from another
version's (the **reference**), after bsdiff (Colin Percival, "Naive differences of
executable code"): copies of the reference's words at some offset, each word coded as its
difference from a prediction, and bytes of the stream's own between them. The conventions of
§1 hold; words are big-endian, as in `CODE`.

## D1. The module
- **Module**: name `exe-recons/arm64-delta`, version 1.
- **Params**: none (0 bytes).
- **Resources**: none.
- **Inputs**: exactly 5: the reference, then the streams of §D2.
- **Output**: the stream, `len` bytes long.

## D2. Streams

| # | name | contents |
|---|---|---|
| 1 | `CTRL` | per copy: the bytes of its own before it, the change of its offset, the words copied; then the bytes of its own after the last copy (unsigned LEB128s, §D3) |
| 2 | `GAPS` | per difference that is not 0: the differences of 0 before it (unsigned LEB128s) |
| 3 | `VALUES` | the differences that are not 0, `be32` each |
| 4 | `EXTRA` | the bytes of its own, in order |

## D3. Decoding

The LEB128s are of 10 bytes at most, their value below `2^64`. The **prediction table** has
`2^16` entries, each a pair of `u32`s `(k, v)`, all `(0, 0)` at first; the slot of a word `x`
is `(x · 9E3779B1₁₆ mod 2^32) >> 16`. The prediction of `x` is `v` where its slot's `k = x`,
else `x`. After a word `x` of the reference is copied as `y`, its slot becomes `(x, y)` where
`x ≠ y` or its `k` is `x` already (otherwise it is left as it is).

`off`, a signed integer, is 0 at first; `zeros` is the first LEB128 of `GAPS`, or `∞` where
`GAPS` is empty.

1. Read a LEB128 `n` from `CTRL`; copy `n` bytes from `EXTRA`. If `CTRL` is then empty, stop.
2. Read a LEB128 `z` from `CTRL`; `off += (z >> 1) XOR −(z & 1)`. Read a LEB128 `w`, the
   number of words copied; `4w` must be at most `len − |out|`.
3. `w` times: `x` is the `be32` of the reference at `|out| + off` (which must be within it,
   all 4 bytes). If `zeros` is 0, read `d` as a `be32` from `VALUES` and set `zeros` to the
   next LEB128 of `GAPS`, or `∞` where it is empty; else `d = 0`, and `zeros` is decreased by
   1 unless it is `∞`. Append `y = d + prediction(x) mod 2^32` (`be32`) and update `x`'s slot.
4. Go to 1.

## D4. Validation

The module fails if:

- there are params or resources, or not exactly 5 inputs;
- a LEB128 runs out or is longer than 10 bytes, or `EXTRA` or `VALUES` runs out;
- a copy is past `len`, or reads past either end of the reference;
- at the end, the output is not `len` bytes long, or `EXTRA` or `VALUES` has bytes left, or
  `zeros` is not `∞` (a difference was told of and not read).

## D5. Encoding *(encoder)*

`aqr_exe::arch::arm64::delta::encode` finds exact matches of whole words, at word offsets:
the reference's positions hashed by their 4 words (the last 4 of each of a table's buckets),
the stream scanned from its start for the longest match from the last match's offset or one
the table has (extended backwards too), of 6 words at least, taken greedily. Each is then
extended backwards to the end of the one before and forwards to the next, as far as words
alike outnumber the others the most, and copies of one offset at most 16 words apart are
merged (the words between them coded as differences).

aqr-compress (`exe::plan`) codes the `CODE` stream of the largest section of each ARM64 image
that has a parent in the forest of §M5 against that of its tree's root, in pieces of a fourth
of a solid block's bound (4 MiB of 16), each an application of this module against the piece
of the root's stream (in pieces of the bound, each a stream of its own, a block each) that
the longest of its matches fall in, so that a piece decodes from no more than the bound of the
root's stream (`delta::references`: the matches looked for at an eighth of the words, by
their content). Pieces copying little, or matching nothing, are kept as they are. The formula
of the image holds a copy of the root's stream, which aqr-compress makes the root's own once
the formulas of a batch are put together (`exe::resolve`).

Of the Mach-O images of such a tree (of either architecture), aqr-compress codes the sections
`__DATA_CONST,__const`, `__DATA,__const` and `__AUTH_CONST,__const` alike against the root's of
the same name: tables of pointers, which move with what they point to.

# The `exe-recons/macho-codesign` module

This part specifies the module `exe-recons/macho-codesign`, which rebuilds a Mach-O file from
the file without its code signatures (the **body**) and the signatures, each of whose
CodeDirectories may have its code slots zeroed: those are the hashes of the pages of its image,
which the module computes again. The conventions of §1 hold; the signatures' fields are
big-endian, as Apple's code signing writes them.

## G1. The module
- **Module**: name `exe-recons/macho-codesign`, version 2.
- **Params**: unsigned LEB128s (10 bytes at most each): `n`, the number of signatures, then of
  each `image`, `at`, `size` and `mask`; nothing after them.
- **Resources**: none.
- **Inputs**: exactly 2: the body, then the signatures one after another (`size` bytes each).
- **Output**: the file, `len` bytes long: `len` must be the body's length and the signatures'.

Version 2 is a part module (windows of a page for each input and for the output): the body is
copied through while the pages are hashed, and each signature is put out, its slots filled,
after the code it hashes, so that what it holds is a signature and a piece of the body, not
the file. The output is version 1's byte for byte for the files it accepted, but for two
conditions of G2 (an image starts at or after the end of the signature before it; the slots of
the blobs of a mask lie apart), which version 1 did not require and the encoder now keeps.

## G2. Decoding

1. **The file.** The signatures in order go at `at` each: the output is the body with each
   signature put in at `at` (each `at` at least where the one before ends, and each `image` at least there too and at
   most its own `at`; the body's bytes before it are those before `at` not of an earlier
   signature).
2. **Code slots.** For each signature in order, and each bit `k` (0 to 63) set in its `mask`:
   the signature (`sig`, its `size` bytes at `at`) is a SuperBlob, `be32` magic `fade0cc0` and a
   count of blobs above `k`, whose `k`-th index entry (`be32 type`, `be32 offset`, at
   `12 + 8k`) is of a CodeDirectory: at `offset` in `sig`, `be32` magic `fade0c02` and length
   `L` (at least 40, within `sig`). Of its fields (offsets in it): `hashOffset` (16, `be32`),
   `nCodeSlots` (28), `codeLimit` (32), `hashSize` (36, a byte), `hashType` (37) and
   `pageSize` (39, `log2`, 0 to 31; 0 is one page to the code limit). The pages are the bytes
   `image + i · page` to `image + min((i + 1) · page, codeLimit)` of the output, of which there
   must be `nCodeSlots` (one where `pageSize` is 0 and `codeLimit` is not, none where it is),
   and `image + codeLimit` must be at most `at`. The `hashSize` bytes at `hashOffset + i ·
   hashSize` of the CodeDirectory (within `L`) become the hash of page `i`: SHA-1 for
   `hashType` 1 (`hashSize` 20), SHA-256 for 2 (32), SHA-256 cut to its first 20 bytes for 3
   (20), SHA-384 for 4 (48). The bytes of two blobs' slots do not overlap, and the blobs are
   read from the signature as it is in the input (the slots zeroed).

## G3. Validation

The module fails if:

- the params do not read as G1 says, or there are resources, or not exactly 2 inputs;
- the signatures overlap or go past the output, or an image starts before the end of the
  signature before it, or the inputs are not of `len` bytes in all;
- a bit of a mask is not of a CodeDirectory as G2 says, or its slots are not as it says, or
  its hash type and size are none of G2's.

## G4. Encoding *(encoder)*

`aqr_exe::codesign::encode` takes the signatures of the images of a Mach-O file
(`LC_CODE_SIGNATURE`, thin or in a universal file): of each, the CodeDirectories whose code
slots are the hashes G2 computes (of the file as it is) are zeroed and their bits set; a
signature with none is left in the file. aqr-compress makes the formula of a Mach-O file
without the signatures so taken (out of the rest of the file, `exe::macho`), and puts it
under an application of this module. The special slots, the requirements, the entitlements and
the CMS signature are kept as they are.

# The `exe-recons/cil` module

This part specifies the module `exe-recons/cil`, which rebuilds the section of a .NET image
(ECMA-335 §II.24 and §II.25) that holds its metadata. The metadata root and the headers in it
are kept as they are; the heaps go to streams of their own; the metadata tables go column by
column, a byte plane of each column at a time, columns in ascending order as deltas, and the
RVAs of method bodies as indices into the bodies; the IL of the method bodies is split by
operand, its tokens through a move-to-front cache of each table, and the row numbers that miss
it as deltas. Everything else in the section (the CLR header, resources, the strong name
signature, native code, padding) is kept as it is in a stream of its own. Any metadata the
module reads is rebuilt bit for bit; what it does not take is kept. The conventions of §1
hold.

## C1. The module

- **Module**: name `exe-recons/cil`, version 1.
- **Params**: exactly 8 bytes.

  ```text
  le32    origin        the RVA of the section's first byte
  le32    meta          the offset of the metadata root in the section
  ```

- **Resources**: none.
- **Inputs**: exactly 26, the streams of §C2 in order, each of class `cil/NAME`.
- **Output**: the section of §C3, `len` bytes long (the `len` the application declares).

## C2. Streams

| # | name | contents |
|---|---|---|
| 0 | `REST` | the bytes of the section not otherwise taken (§C3.5), in order |
| 1 | `META` | the metadata root through its stream headers, then the header of the tables stream |
| 2–5 | `STRINGS`, `US`, `BLOB`, `GUID` | the heaps `#Strings`, `#US`, `#Blob` and `#GUID` |
| 6 | `TABLES` | the rows of the tables, by column and byte plane (§C3.4) |
| 7 | `COLFLAGS` | a byte for each column but MethodDef's RVAs: 1 where the column is in deltas |
| 8 | `RVAX` | MethodDef RVAs that are not of a body taken, `le32` |
| 9 | `BODYPOS` | for each body taken, its distance from the end of the last (`varint`) |
| 10 | `HDR` | the headers of the bodies, tiny (1 byte) or fat (12 bytes), as they are |
| 11 | `EH` | after the code of fat bodies with more sections: the padding and the data sections |
| 12 | `OP` | opcodes: their bytes, `FE` and the byte after it for two-byte opcodes |
| 13–16 | `I1`, `I2`, `I4`, `I8` | operands of 1, 2, 4 and 8 bytes (`float32` among the 8-byte ones) |
| 17 | `BR1` | 8-bit branch offsets |
| 18 | `BR4` | 32-bit branch offsets, and the operands of `switch` (count and offsets) |
| 19 | `TOKT` | the table byte (bits 31..24) of each token |
| 20 | `TOKI` | for each token: 0 where it misses the cache, else its index in it plus 1 |
| 21–25 | `TOKR_STR`, `TOKR_METHOD`, `TOKR_FIELD`, `TOKR_TYPE`, `TOKR_OTHER` | the row numbers of tokens that miss the cache, as deltas (§C3.3), by table: `70`; `06 0A 2B`; `04`; `01 02 1B`; any other |

A `varint` is an unsigned LEB128 integer of at most 5 bytes, below 2^32: 7 bits a byte, the
least significant first, bit 7 set on every byte but the last. `zigzag(v) = (v << 1) XOR
(v >> 31)` of a 32-bit `v` (arithmetic shift), and `unzigzag(z) = (z >> 1) XOR −(z & 1)`.

## C3. Decoding

`out` is `len` zero bytes, written at offsets; each part written is **taken**, as a range of
`out`. Read the metadata root (§C3.1), the method bodies (§C3.2, §C3.3), the tables (§C3.4),
then the rest (§C3.5).

### C3.1 The metadata root

Read from `META` the metadata root (§II.24.2.1): 16 bytes, of which `le32` at 12 is the length
`n` of the version string, then `n` bytes, then 4 bytes, of which `le16` at 2 is the count of
streams; then each stream header, `le32 offset`, `le32 size` and a name ending at its first
zero byte, padded with the bytes after it to a multiple of 4. Write it all at `meta`, taken.

Then, for each stream header in order, with `start = meta + offset`:

- the first named `#Strings`, `#US`, `#Blob` or `#GUID` of each name: copy `size` bytes from
  its stream to `start`, taken;
- the first named `#~` or `#-`: read the tables' header (below) from `META` and write it at
  `start`. With `rows` the bytes of the rows of every table (§C3.4), `start + |header| +
  rows` must not exceed `start + size`; `start` to `start + |header| + rows` is taken, and the
  tables start at `start + |header|`;
- any other: nothing.

The tables' header (§II.24.2.6): 24 bytes, of which byte 6 is `HeapSizes` and `le64` at 8 the
mask `Valid`, then a `le32` row count for each bit of `Valid` set, from bit 0 up, then 4 more
bytes where `HeapSizes` has bit `40`. `Valid` must have no bit above `2C` set.

### C3.2 The method bodies

With `at = 0`, while `BODYPOS` has bytes left: read a `varint` `g`; the body is at `b = at + g`.
Read its header from `HDR`, at `b`:

- tiny (byte `h` with `h & 3 = 2`): 1 byte; the code is `h >> 2` bytes;
- fat (`h & 3 = 3`): 12 bytes, whose `le16` at 0 must be `3` in its bits 15..12; the code is
  `le32` at 4 bytes;
- else the module fails.

The code follows the header (§C3.3). For a fat header with bit `08` (`CorILMethod_MoreSects`)
of its byte 0, the data sections follow it, each: as many bytes copied from `EH` as align
its offset in the section to 4, then a section whose first byte `k` tells its size `n` (with `k & 40`, `le24`
of the 3 bytes after `k`; else the byte after it), `n` at least 4, copied from `EH` (`k`
included); another follows while `k & 80`. `b` to the end of the last part is taken, and is
body `i` (counting from 0) at `b`; `at` becomes its end.

### C3.3 IL

The code of `c` bytes is instructions (§III), written one after the other until `c` bytes are
written; an instruction that would end past them makes the module fail. Each: a byte from
`OP`; if it is `FE`, another byte from `OP` after it. Then its operand, by the opcode:

| opcode | operand |
|---|---|
| `0E`–`13`, `1F`; `FE 12`, `FE 19` | 1 byte from `I1` |
| `FE 09`–`FE 0E` | 2 bytes from `I2` |
| `20` | 4 bytes from `I4` |
| `22` | 4 bytes from `I8` |
| `21`, `23` | 8 bytes from `I8` |
| `2B`–`37`, `DE` | 1 byte from `BR1` |
| `38`–`44`, `DD` | 4 bytes from `BR4` |
| `45` | 4 bytes from `BR4`, the count `m` (`le32`), then `4m` bytes from `BR4` |
| `27`–`29`, `6F`–`75`, `79`, `7B`–`81`, `8C`, `8D`, `8F`, `A3`–`A5`, `C2`, `C6`, `D0`; `FE 06`, `FE 07`, `FE 15`, `FE 16`, `FE 1C` | a token (below) |
| any other | none |

A **token**: read its table `t` from `TOKT` and `k` from `TOKI`. Each table has a cache, a
list of row numbers, the most recent first, empty at the start of the section, and a last row
number, 0 at the start. With `k > 0`, the row number is entry `k − 1` of the cache of `t`,
which must exist, and moves to the front. With `k = 0`, read a `varint` `z` from the
`TOKR_*` stream of `t`; the row number is `r = last + unzigzag(z)` (wrapping), which must be
below 2^24, becomes the last, and goes to the front of the cache, which keeps its first 255
entries. Write `le32 (t << 24 | r)`.

### C3.4 The tables

Each table present in `Valid`, from table `00` up to `2C`, is its row count of rows, of the
columns of ECMA-335 §II.22, in the order listed there, without padding. A column is 2 or 4
bytes wide:

- a constant of 2 or 4 bytes (`Constant`'s `Type` and its padding byte as one of 2);
- an index into `#Strings`, `#GUID` or `#Blob`: 4 bytes where `HeapSizes` has bit `01`, `02`
  or `04`, else 2;
- an index into table `x`: 2 bytes where `x` has fewer than 2^16 rows, else 4;
- a coded index of `n` tag bits (§II.24.2.6): 2 bytes where every table it may index has
  fewer than `2^(16 − n)` rows, else 4. The unused tags of `CustomAttributeType` count none.

The tables follow one another from where §C3.1 says they start. For each table in order, for
each of its columns in order, with `R` rows: read the values `v[0..R]` of width `w`, a byte
plane at a time (`R` bytes from `TABLES` for byte 0 of each value, then for byte 1, ...), and
then:

- MethodDef's RVA column (table `06`, column 0) is read as 4 bytes wide whatever its width,
  and each value is mapped, with `p` the index of the last body so mapped (−1 at first): 0 is
  0; 1 is a `le32` read from `RVAX`; any `z ≥ 2` is `origin + b` (wrapping) for the body `i = p +
  1 + unzigzag(z − 2)` at `b` (§C3.2), which must exist, and `p` becomes `i`;
- any other column: read a byte from `COLFLAGS`; 1: each `v[r]` for `r ≥ 1` becomes `v[r] +
  v[r − 1]` modulo `2^(8w)`; 0: as it is; else the module fails.

The value of row `r` is written at its place in the row, `w` bytes little-endian.

### C3.5 The rest

The ranges taken, in order of their start, must not overlap and must lie within `out`. Copy
from `REST` the bytes between them, before the first and after the last, in order.

## C4. Encoding *(encoder)*

`aqr_exe::arch::cil::encode` takes the section, its RVA and the offset of its metadata root,
and fails where there is no `BSJB` signature at that offset, the root or the tables' header
is cut short, the tables have bits above `2C` or rows past their stream, or the parts of
§C3.1 overlap or are not within the section. The bodies it takes are those at the RVAs of
the MethodDef table within the section, in ascending order, each where it is whole within the
section (a fat header of 12 bytes, its data sections each at least 4 bytes), starts at or
after the end of the last taken, overlaps no part of the metadata, and its code is whole
instructions by §C3.3. It writes `0` to `COLFLAGS` but for columns of more than one row in
ascending order (each value at least the one before), which go as deltas, and maps an RVA to a
body only where it is the RVA of one taken.

`aqr_exe::format::pe::locate_code` finds the metadata through the CLR header (data directory
14) of images of IL alone (`COMIMAGE_FLAGS_ILONLY`) and of ReadyToRun images (a
ManagedNativeHeader with the `RTR` signature), of any machine. aqr-compress applies the
module to the section holding the metadata, in place of the x86 or ARM64 filter there; the
native code of a ReadyToRun image of x86-64 (the extents of its runtime functions, those
closer than 64 bytes in one) is filtered by `exe-recons/x86` within `REST`, where whole within
one of its ranges.

Why this layout (measured on the 84 .NET assemblies of IL alone in aqr-exe's sample, 66.1 MB;
zstd -9, each stream on its own): the files, 19.54 MB; their parts each in a stream of its
own, 20.24 MB, of which the tables 6.07 MB and the IL 3.88 MB. The tables by column 4.62 MB,
with deltas 4.36 MB; the IL split by operand alone 3.87 MB, its tokens 2.17 MB of it, which
the cache and deltas bring to 1.12 MB (1.14 MB with 64 entries). In all 17.06 MB, −12.7%.
Grouping the columns into streams by kind or by table makes no difference worth its streams
(17.06 to 17.13 MB).

## C5. Validation

The module fails if:

- the params are not 8 bytes long, or there are resources, or not exactly 26 inputs;
- a stream runs out where bytes are to be read, or a `varint` is longer than 5 bytes or not
  below 2^32;
- a method header is neither tiny nor fat of 12 bytes, a data section is shorter than 4
  bytes, an instruction ends past its code, a cache index is past the cache, a row number is
  not below 2^24, an RVA's body does not exist, or a `COLFLAGS` byte is above 1;
- `Valid` has a bit above `2C`, or the tables' rows run past their stream;
- the ranges taken overlap or are not within `out`;
- any stream has bytes left once the output is `len` bytes long.

# The `exe-recons/pe-reloc` module

This part specifies the module `exe-recons/pe-reloc`, which rebuilds the base relocations of a
PE image (data directory 5, the `.reloc` section; the PE/COFF specification's "The .reloc
Section"). They are blocks, one for each 4 KiB page that has relocations: the page's RVA and
the block's size (`le32` each), then entries of `le16`, a type in the high 4 bits and an offset
in the page in the low 12, padded with zero entries to a multiple of 4 bytes. The module keeps
only the entries, as the RVAs they point at, each the difference from the one before; the
headers and the padding follow from them. Entries may be predicted: RVAs that are an input (the
side outputs of `exe-recons/x86`, §5.7, where the code's absolute addresses are), and the places
of the words of sections of data that point into the image (those sections an input, put out
after the relocations as they are), so that only the wrong predictions and the entries not
predicted are kept. The conventions of §1 hold.

## R1. The module

- **Module**: name `exe-recons/pe-reloc`, version 3.
- **Params**: 2 bytes, or 18 and more for predictions of data:

  ```text
  u8      a             2..12: the blocks' sizes are multiples of 2^a
  u8      t             below 16: the type of the entries predicted
  le64    base          (data) the image base
  le32    lo, hi        (data) the range of the words' values less base
  (le32 rva, le32 n)*   (data) the pieces of DATA: their RVAs and lengths
  ```

- **Resources**: none.
- **Inputs**: exactly 5, those of §R2 in order, the first three of classes `pe-reloc/RVAS`,
  `pe-reloc/TYPES` and `pe-reloc/WRONG`.
- **Output**: the relocations of §R3, then `DATA` as it is, `len` bytes in all.

Version 2 was of 2 bytes of params and 4 inputs (no `DATA`); version 1 of 1 byte (`a`) and 2
inputs (`RVAS`, `TYPES`): version 3 with `WRONG`, `PRED` and `DATA` empty.

## R2. Streams

| # | name | contents |
|---|---|---|
| 0 | `RVAS` | for each entry **listed** (not predicted), a `varint` (unsigned LEB128, at most 5 bytes, below 2^32): its RVA less the RVA of the entry listed before (of 0 before the first), wrapping in 32 bits |
| 1 | `TYPES` | for each entry listed, its type, one byte below 16 |
| 2 | `WRONG` | the indices of the predictions that are not entries: `varint`s, each the index less the one after the index before (less 0 for the first) |
| 3 | `PRED` | the predictions of the code: `le32` RVAs |
| 4 | `DATA` | the pieces of the params' table one after another |

## R3. Decoding

The **listed** entries are, for each byte `y` of `TYPES` in order: with `r = 0` at first, read
a `varint` `v` from `RVAS` and `r ← (r + v) mod 2^32`; the entry is of RVA `r` and type `y`.
The **predictions** are those of `PRED`, `le32` each, and those of `DATA`, merged: while
either has some left, the next of the two that is the lower (two of one RVA are an error). Those
of `DATA` are, of each piece in order (RVA `r`, `n` bytes), with `s` the size of a word (4 for
`t` = 3, 8 for `t` = 10; data with another `t` is an error): the RVAs `r + o` that are multiples
of `s`, `o + s ≤ n`, where the piece's `le` word of `s` bytes at `o`, less `base` (modulo 2^64), is
from `lo` to `hi`. The **predicted** entries are the predictions but those at the indices of
`WRONG` (counted from 0), each of type `t`. The entries are both merged: while either has
entries left, the next is the next listed one if the predicted ones are used up or its RVA is
below the next predicted one's; the next predicted one if the listed ones are used up or its RVA
is below the next listed one's (two of one RVA are an error). (With `PRED` empty, the entries are
the listed ones in order.)

For each entry of RVA `r` and type `y`, in order: with `p = r & FFFFF000`, if there is no block
yet or the open one is of another page than `p`, close the open one (below) and open one of
page `p`: append `le32 p` and 4 bytes for its size. Append the entry, `le16 (y << 12) | (r & FFF)`.

Once the entries are used up, close the open block, if any. To close a block: append zero bytes
until the length of `out` is a multiple of `2^a`, then write the block's size (from its page's
`le32` to the end of `out`) as its `le32` after the page. Then append `DATA`.

## R4. Validation

The module fails if:

- the params are not 2 bytes, nor 18 and a multiple of 8 more, `a` from 2 to 12 and `t` below
  16 (3 or 10 with more than 2), or there are resources, or not exactly 5 inputs;
- the pieces' lengths are not `DATA`'s;
- `RVAS` or `WRONG` runs out, a `varint` is longer than 5 bytes or not below 2^32, or a type is
  16 or more;
- `RVAS` has bytes left once the types are used up, `WRONG` has an index of no prediction, or
  `PRED`'s length is not a multiple of 4;
- a listed and a predicted entry, or a prediction of `PRED` and one of `DATA`, are of one RVA;
- the output is not `len` bytes long.

## R5. Encoding *(encoder)*

`aqr_exe::reloc::encode` takes the relocations and `a`. It reads each block's entries but the
padding (the fewest entries that a block of its size holds by §R3, the rest zero), writes them
as above, and fails where decoding does not give the relocations back: blocks of one page in a
row, an empty block, a page not at a multiple of 4 KiB, or bytes after the last block. A
nonzero entry in the padding, or more padding than `a` asks, is kept as entries of type 0.

`aqr_exe::reloc::encode_predicted` takes the predictions too (ascending), and fails where the
entries are not in ascending order of their RVAs: a prediction that is not an entry of type `t`
is wrong, and the entries that are not predicted are listed.

aqr-compress takes the relocations where `aqr_exe::format::pe::tables` finds them in the stored
data of a section and outside the code, trying `a` = 3, then 2 (blocks padded to 8 bytes are
also valid padded to 4, with more entries). Of an image of x86 code (with no CIL section, its sections not
overlapping), it predicts them: the code sections go through `exe-recons/x86` with a side
output (§5.7) of `base` the image base, `lo` = `1000` and `hi` as below, and `PRED`
is those side outputs one after another, by the sections' addresses, `t` 3 (`HIGHLOW`) in x86-32
and 10 (`DIR64`) in x86-64. Where that fails or predicts nothing, there are no predictions (`t`
0), and the code sections have params of 10 bytes, each empty side output after its code.
`hi` is `SizeOfImage` less 4 (x86-32) or 8 (x86-64). The data predicting is that of the sections
that relocations point into, other than code and the relocations' own, those of the most relocations first
while they come to 48 MiB at most (the module holds them four times, under the application bound
of 256 MiB), by RVA: their parts in the formula (slices of the rest, the tables taken out of
them) the input `DATA`, and the outputs after the relocations in their places; where that
does not predict the relocations, the code's alone. It also takes the image's other tables there by
`recs-fields` (aqr-infer-recs' FORMAT.md), each number a field of delta coding: the export
address table, the name pointers and the ordinals; the import lookup and address tables (those
that touch in the file as one); the runtime functions of x86-64 (12 bytes, 3 fields) and ARM64
(8 bytes, 2 fields).

Why this layout (measured on the relocations of the 1,842 distinct PE images of the 10 GB
corpus, 18.2 MB; zstd -3, all in one): as they are, 8.56 MB; as `recs-fields` of 16-bit deltas
with the headers apart, 3.93 MB; this module, 3.36 MB. Of the 1,842, 4 do not fit, all with
an empty block (one of them with bytes after its last block too).

# The `exe-recons/macho-symtab` module

This part specifies the module `exe-recons/macho-symtab`, which rebuilds the symbol table of a
64-bit Mach-O image (the `nlist_64` entries of `LC_SYMTAB`) and its string table. The entries
go column by column; their values are predicted from the entries before, chiefly from the
stabs of the debug map, whose functions follow one another; their names are references to
the strings, most of them the next string or the name of the entry of the same value before;
and the strings are each written once, front coded, in the order of the string table, which
is that of their first use when the external entries are taken first. The conventions of §1
hold.

## S1. The module

- **Module**: name `exe-recons/macho-symtab`, version 1.
- **Params**: at least 8 bytes.

  ```text
  le32    n         the number of entries
  le32    e         the first external entry, at most n: entries are taken from e to n − 1, then from 0 to e − 1
  u8[]    head      the rest: the head of the string table, at most 252 bytes
  ```

- **Resources**: none.
- **Inputs**: exactly 9, the streams of §S2 in order, each of class `macho-sym/NAME`.
- **Output**: the symbol table, `16n` bytes, then the string table, of `len − 16n` bytes
  (§S3); `len` is the length the application declares. aqr-compress splits it into the two
  (a Split instruction) and places each where it is in the image.

## S2. Streams

The streams hold one item for each entry in the order the entries are taken (§S1), but
`VALUE`, `SIZE`, `BACK` and the strings, which hold items only for some.

| # | name | contents |
|---|---|---|
| 0 | `TYPE` | `n_type`, a byte each |
| 1 | `SECT` | `n_sect`, a byte each |
| 2 | `DESC` | `n_desc`, a `le16` each |
| 3 | `VALUE` | for each entry that is not the size of a function, its `n_value` less the prediction (§S3), zigzag coded, as a `varint` |
| 4 | `SIZE` | the same for the sizes of functions |
| 5 | `NAME` | a code for `n_strx`, a byte each: 0, the next string; 1, the string of the last entry of the same value; 2, a back reference; `3 + x`, the offset `x` into the head |
| 6 | `BACK` | for each back reference, the number of strings from the one referenced to the last one so far, less one, as a `varint` |
| 7 | `PREFIX` | for each string, the bytes it shares at the start with the string before (of none before the first), a byte each, at most 255 |
| 8 | `SUFFIX` | for each string, the rest of it and a zero byte |

A `varint` is unsigned LEB128 below 2^64, of at most 10 bytes; a zigzag value `z` is the
difference `(z >> 1) XOR −(z & 1)`, wrapping in 64 bits.

## S3. Decoding

`out` starts as `16n` zero bytes followed by `head`; the offset of a string is its position in
`out` less `16n`. The state is: `last[t]` for each `t` of 0 to 255 (0 at first), `begin` and
`size` (0), the set `A` of addresses (empty), the map `V` of values to strings (empty), and
the strings so far, numbered from 0.

For `k` from 0 to `n − 1`, the entry `i = (e + k) mod n`: read `t` from `TYPE`, `s` from
`SECT` and `d` from `DESC`. With the key `c = 0E` if `t & E0 = 0` and `t & 0E = 0E` (a
symbol defined in a section), otherwise `c = t`, predict its value `p`:

| `t` | | prediction | stream |
|---|---|---|---|
| `2E` (`N_BNSYM`) | | `begin + size` | `VALUE` |
| `24` (`N_FUN`) | `s = 0` | the size: `a − begin` for the least `a` of `A` above `begin`, 0 if none | `SIZE` |
| `24` | `s ≠ 0` | `begin` | `VALUE` |
| `4E` (`N_ENSYM`) | | `begin` | `VALUE` |
| any other | | `last[c]` | `VALUE` |

Read the difference from that stream; the value is `v = p + difference`. Then read the code
of its name from `NAME`:

- 0: read a byte `l` from `PREFIX`, which must be at most the length of the last string
  (0 before the first). Append the first `l` bytes of the last string to `out`, then the
  bytes of `SUFFIX` up to and including its next zero byte. That is the next string, without
  its zero byte; `n_strx` is its offset.
- 1: `n_strx` is the offset of string `V[v]`, which must exist.
- 2: read `b` from `BACK`; `n_strx` is the offset of the string `b + 1` before the last one,
  which must exist.
- `3 + x`: `x` must be below the length of `head`; `n_strx = x`.

For codes 0 to 2, set `V[v]` to that string. Write the entry at `16i` of `out`: `le32 n_strx`,
`t`, `s`, `le16 d`, `le64 v`. Then: if `t = 2E`, `begin ← v`; if `t = 24` and `s = 0`,
`size ← v`; if `c = 0E`, add `v` to `A`; and `last[c] ← v`.

Once all are taken, append zero bytes to `out` up to `len` bytes.

## S4. Validation

The module fails if:

- the params are shorter than 8 bytes, `e` is above `n`, or the head is longer than 252
  bytes, or there are resources, or not exactly 9 inputs;
- `TYPE`, `SECT` or `NAME` is not `n` bytes long, or `DESC` not `2n`;
- a stream runs out, or a `varint` is longer than 10 bytes or not below 2^64, or a string
  has no zero byte left in `SUFFIX`;
- a code of `NAME` or a prefix's length is not as §S3 asks, or the string it names does not
  exist;
- `out` is ever longer than `len` bytes, or the end of a string is at an offset of 2^32 or
  more;
- any of `VALUE`, `SIZE`, `BACK`, `PREFIX` and `SUFFIX` has items left at the end.

## S5. Encoding *(encoder)*

`aqr_exe::symtab::encode` takes the symbol table, the string table and `e`. The head is the
string table up to the first nonempty string that an entry names (all of it if none does).
It takes the entries in order and writes them as above, a name as code 1 where the string of
its value is the same, code 2 for a string named before, and otherwise as the next string,
which must start where the one before ended; it fails where decoding does not give both
tables back: a string that no entry names, a name within a string or past the head, a string
table in another order, or bytes other than zeros after the last string.

aqr-compress takes the symbol table and the string table of each 64-bit image of a Mach-O
file, with `e` as `iextdefsym` of `LC_DYSYMTAB` (0 without one), where the two are 16 KiB at
least together, and neither overlaps the other or a section filtered. `ld64` writes the string
table so: a space and a zero byte, the names of the external entries (defined, then undefined)
and those of the local ones (with the stabs) in order, each once, then zeros up to a multiple
of 8 bytes.

Why this layout (measured on the arm64 image of an app's main binary of 56.0 MB, not
stripped: 443,530 entries, 7.10 MB, of which 210k are the four stabs of a function each, and a
string table of 14.91 MB, 195,742 strings): through aqr-compress at level `mid`, the two came
to 2.08 MB of the image's 11.42 MB as they are, and to 1.39 MB with this module (the image to
10.73 MB, −6.0%). Apart, at zstd -7 (by a prototype of these streams): the symbol table
1.35 MB as it is, about 0.37 MB as these streams (the stabs' values all but free, the sizes
3 KB by the addresses after; the values of the external symbols, in the order of their names,
are a third of it); the strings 1.37 MB as they are, 1.13 MB front coded (xz -9 on the
suffixes, 0.84 MB). Of the names, 36% are empty (in the head), 44% the next string, 14% that
of the same value and 6% back references.

# Design notes (informative)

## x86 versions

- Version 7 (2026-12-09): the targets of RIP-relative operands through a cache of 256 as the call
  targets are, its indices with theirs in `CALL_IDX`. 174 x64 files of the sample and `large` but
  chrome, xul, tensorflow and Qt5WebEngineCore (454 MB of code), each stream of each file at zstd
  -9: all streams 128,936,853 -> 128,551,113 B (-0.30%; `ADDR` 5.17 -> 3.12 MB, `CALL_IDX` 3.12
  -> 4.79 MB). Speed the same (interleaved runs on 60 files, best of 2: encoding 164 -> 167,
  decoding 266 -> 274 MB/s, under noise of ±10%). Not kept: the indices in a stream of their own,
  -0.41% (`ADDR_IDX` 1.52 MB), but a 15th stream changes aqr-native's, aqr-sfx's and
  aqr-win-install's frames; x86-32's `[disp32]` through the cache, -0.12% with a stream of their
  own, +0.04% in `CALL_IDX`; the targets as `le32` from the origin (`ADDR` +1.6%) or as zigzag
  varints (+9.8%), calls' misses so (+0.6%, -0.2%) and jumps' (+23%, +22%): zstd takes the
  constant high bytes; caches of 16 and 64 entries save 44% and 17% less than 256.
- Version 2 took 13 streams' worth of fields (`REX` and others that the opcodes tell, or rare ones,
  within `OP`; 8-bit displacements by their base register; padding records): sample 0.3215 -> 0.3160
  (-1.7%; 150 x86 files -2.1%), `large` 0.2901 -> 0.2832 (-2.4%), 3 files larger by 0.3-1.3% (x86-32)
  (Ryzen 7 9700X, 2026-10-28).
- Version 3 takes the opcode classes as a resource (1280 bytes), so opcodes can be added without a
  new version: 582 B more for an archive of one file, 248 B of them the resource block.
- Version 5 writes the jumps of 8 and 32 bits other than calls as numbers of steps (items:
  instructions, prefixes, escaped bytes, jump tables) from the one after the jump, within 127
  either way and 4096 bytes ahead (`JUMP8`; `JUMPN` for 32 bits), which stay where the instructions
  between change their lengths. 2026-11-17: `large` 421,541,787 -> 414,201,191 B (-1.74%, each file
  -0.7 to -3.8%), compressing 17.2 -> 17.7-18.4 s and testing 1.51 -> 1.64 s (16 threads);
  AcroRd32.dll 7,677,763 -> 7,620,425 B. The block grew 6453 -> 7384 B, which an archive of little
  code pays for (the code is then kept raw where it no longer pays).
- Version 6 makes a side output of the code's absolute fields within the image (addresses,
  displacements, immediates of 32 bits in x86-32, 64 in x86-64, jump tables' entries) where the
  params ask, which `pe-reloc` 2 takes as predictions of the base relocations, keeping the wrong
  and the unpredicted. `-Z exe:reloc-predict=false` turns it off: AcroRd32.dll 7,621,685 ->
  7,522,921 B (-1.30%); `large` 414,203,853 -> 412,297,469 B (-0.46%; x86-32 -2.46%, -0.84%,
  x86-64 0 to -0.18%), compressing 17.9 -> 18.6 s, testing 1.70 -> 1.76 s. Blocks +1187 B (x86
  7384 -> 8008, pe-reloc 2581 -> 3144).
- `pe-reloc` 3 predicts of the data sections too (words that point into the image, at multiples of
  their size; its input, put out after the relocations): AcroRd32.dll -23 KB (129 KB at zstd -3 as
  version 1 kept its relocations, 3 KB now), chrome.dll -84 KB (its 2 MB of relocations all
  predicted), libcef32 -89 KB, comgr32 -30 KB, ffmpeg -17 KB, amd_comgr +1 KB; block 3144 -> 4334 B.
  Sections of more than 48 MiB in all are not taken (a whole module holds them four times).
- Files not coded (kept raw, their formulas archiving no smaller): 27 .NET assemblies (24 satellite
  assemblies of resources alone, `System.Text.Encoding.CodePages.dll`, `Microsoft.SqlServer.Types.dll`
  whose IL is in another section than its metadata, a Silverlight NGen image) and 12 native files
  (resource-only DLLs, DirectX SDK samples, an ARM DLL, coded since by `arm64`, 0.346). What
  `cil` keeps and the rest of an image are scanned in turn: 10 PNG files and an installer within
  `oalinst.exe` are coded (-74 KB), at about 9% of the compression speed.
- The filter is not what sets the speed: archive coding at `mid` and the check are.

## Memory

- Every module lays its memory out as a stack (`aqr_api::stack`) and declares its plan as its limit
  (`module::plan`; `exe_x86_plans_hold`, `exe_arm64_plans_hold`, `exe_macho_codesign_plans_hold` in
  aqr-decompress's `tests/wasm.rs` check the part modules' to the page).
- `x86` (version 5), `arm64` (2) and `macho-codesign` (2) are part modules: their streams are read
  in pieces and the output put out as it goes, so the plan does not depend on the lengths (a PE of
  357 MB needed 1241 MiB as a whole module, over the encoder's bound of 256 MiB per application; a
  196.7 MB Mach-O 753 MiB). The remaps, `arm64-delta`, `cil`, `pe-reloc` and `macho-symtab` are whole
  modules.
- Memory of the 2026-10-24 sample: 14 MB + 4.7x the input on the Ryzen run, 17 MB + 5.3x with
  macOS's cache of large blocks off; with it on, two files kept raw take over twice the fit
  (`System.ni.dll`, 106 MB for 0.7 MB; `HPFIGLHN.DLL`, 136 MB for 5.3 MB).

## Remaps and differences

- ARM64 remap: the functions of the two images are matched (by the hashes of their words with the
  `BL` and `ADRP` fields cleared, then by the targets matched so far and their neighbours' shifts),
  and the targets and pages of the matched vote for a map of the image's targets to the other's. The
  `BL` and `ADRP` the map takes are written with the other's targets, with a flag for each and the
  shifts of the values so written; the module needs nothing of the other image. x86 does the same
  for the targets of `CALL rel32`, other jumps of 32-bit offsets and RIP-relative addresses, by
  byte; the decoder notes where the flagged ones are as it decodes and adds their shifts once the
  map is read.
- Chrome Framework 156.0.8078.47 -> .49 arm64, B's `CODE` stream alone / against A / remapped:
  64.13 / 33.73 / 8.18 MB; .49 -> .76 64.15 / 45.88 / 20.35 MB; Electron 42 -> 43 44.01 / 36.72 /
  29.48 MB; aqr built 10-27 -> 10-28 3.57 / 2.05 / 1.38 MB. The map takes 1-2 s for Chrome's pair.
- x86-64 the same, each of 13 streams against A's: Chrome .47 -> .49 78.19 / 9.20 / 1.25 MB; .49 ->
  .76 78.36 / 21.98 / 15.46 MB; Electron 53.85 / 32.20 / 31.53 MB (whose code changed more than it
  moved). The gains are in `JUMP`, `ADDR` and `CALL`. Instructions of the three images +17.4%, peak
  3.58 -> 3.69 GB (the images parsed once for the plan and held through it).
- By differences (`arm64::delta`, B in pieces of 4 MiB each against one of 16 MiB of A), B's remapped
  `CODE` stream of the arm64 images, zstd -19: LZ (`--patch-from`) / bsdiff 4.3 / Zucchini / delta
  whole / in pieces: Chrome .47 -> .49 8.10 / 1.01 / 0.93 / 0.87 / 0.86 MB; .49 -> .76 19.99 / 4.97 /
  4.41 / 4.88 / 5.07 MB; Electron 43 -> 44 28.96 / 16.01 / 12.79 / 14.14 / 16.01 MB.
- Most of what LZ leaves is where the words differ (1.4% of those copied), not what they are: the
  differences of the words alike are 0, the others go sparse. A word of A that became another in B
  mostly becomes it again (data moved within a page changes the low bits of every `ADD` and `LDR`
  after an `ADRP` alike): predicted so, the differences not 0 drop from 726,440 to 262,549 for
  Chrome's first pair.
- Pieces of B against three of 4 MiB of A make Electron 14.96 MB, against two of 8 MiB 14.97 MB,
  against one of 8 MiB 23.50 MB; A's stream in pieces is larger (at zstd -9 by 6.1%, 2.9%, 1.9% in
  pieces of 4, 8, 16 MiB), and through `aqr -c` one of 16 MiB archives smallest but for Electron.
  Differences decode at 0.9-3.1 GB/s; the streams are made at 80-210 MB/s a thread, picking A's
  pieces 0.2-0.4 s.
- Taking the signatures out made the rest of Deskflow's two programs, in one stream, 8.3 MB rather
  than 9.5 MB, below the 8 MiB from which aqr-formula matched from afar, and the application 2.1%
  larger: the threshold is 1 MiB since (`aqr::LONG`).
- Tables of pointers (`__DATA_CONST,__const`, `__DATA,__const`, `__AUTH_CONST,__const`) archive
  smaller on their own than amid the rest: Electron Framework 43 and 44, zeroing them made the two
  95.18 -> 90.69 MB, though they are 1.02 and 1.03 MB apart at zstd -19. Coded against the root's
  too (`arm64-delta`): Chrome .47 + .49 83.38 -> 82.04 MB, .49 + .76 91.60 -> 90.56 MB, Electron
  95.18 -> 90.37 MB. Of Chrome's `__DATA_CONST,__const` of .49: 0.44 MB by `arm64-delta` (LZ 0.92 MB,
  bsdiff 0.25 MB: bsdiff copies at any byte, where words inserted 2 bytes apart are new to whole
  words).

## ELF and others, tried

- Taking `.eh_frame_hdr`'s table and the relocations (`.rela.dyn`) by `recs-fields` was left out:
  the relocations (as deltas, or the offsets alone as deltas) archive larger than in the rest, and
  the table's effect is that of cutting the rest elsewhere (+2.2% to -2.8% a file, not by the
  table's size).
- Code against another version of ELF images: `librustc_driver` 1.96.1 and 1.99.1 are too little
  alike (0.06) to be remapped.
- Mach-O symbol tables: Windows App.app 109.33 -> 107.20 MB (-1.9%), Blender.app -2.0%,
  Secretive.app -9.0%; instructions +1.3% for Windows App, fewer for the others (the module takes
  what the scan and inference spent).
