# Conformance suite (draft)

Cases of interpreting an archive (`spec/index.bs`, "Interpreting an archive"): the bytes of an
archive written field by field in EDN, and the archive value or failure they interpret to.

- `case.cddl` — the case format and its notation (labels, differences, inference).
- `cases/*.edn` — the cases.
- `cases/data/` — contents too long to write in a case (`80003(path)`), and the modules of the
  cases: each `NAME.wat` with its `NAME.wasm`, made by `cargo run -r -p aqr-decompress --example
  aqr-decompress-wat2wasm -- cases/data/*.wat` (committed, so that the tools need no Rust).
- `cases/real-*.edn` — real modules: files of the repository as aqr archives them (`-Z
  no-smaller`), each module aqr applies run on the inputs, parameters and limits aqr gave it, the
  modules in `cases/data/modules/` (`NAME@VERSION.wasm`, the stored form, as they were when the case
  was made) and the rest in `cases/data/real/NAME/`. A decompressor not knowing a module runs it as
  WebAssembly: `check.py --aqr "cargo aqr -Z wasm"` has aqr do so with every module.
- `tools/real-cases.py [NAME...]` — makes the cases of real modules again (all, or those NAMEs),
  from its table of files; `tools/disassemble.py ARCHIVE --data DIR` — what it takes them apart
  with: an archive of a single file as the `archive` of a case (Python 3.14).
- `tools/wasmsplit.py` — the split form of a module: a splitter, and the join as the spec has it.
- `tools/age.py` — what an encrypted archive takes of age v1. ChaCha20-Poly1305 is the
  package `cryptography`'s where it is installed (`.venv/Scripts/python tools/check.py`, the
  root's venv), else Python's alone, which takes minutes for the cases of several MiB. scrypt of
  a work factor over 20 (4 GiB at 22) is pycryptodome's (`Cryptodome`) or OpenSSL's command's:
  Python's takes less than 2 GiB.
- `tools/many-entries.py` — makes `cases/data/entries-2-20.bin`, the metadata block of 2^20
  entries of `limits-entries.edn` (Python 3.14, for `compression.zstd`).
- `tools/assemble.py CASE.edn [-o OUT]` — makes the bytes of a case (Python 3, no packages).
  Encrypted and unencrypted archives of every block (module blocks of the stored form; the parity
  shards of recovery blocks by `tools/rs.py`, as the specification gives them, slow but enough for
  a few shards), damaged as `damage` says. What it infers of a formula block (num_outputs, sizes, checksums) it takes from
  running the formula on what it knows; a Compressed_Block tells what it decodes to (`decoded`).
- `tools/reqs.py [--list] [--strict]` — the numbered requirements of the specification
  (`<a class=req id=F12 …>` before the sentence or step stating one) against what the cases cite
  in `"spec"`: malformed or repeated numbers, anchors the specification hasn't, sections cited of a
  part whose requirements are numbered (cite the numbers instead), and the requirements no case
  cites, unless `waived.txt` says why (`F12 why`, `F12-F15 why`). The letter of each part is in
  `PARTS`, and `reqs.py` tells the parts numbered so far. A number is never given again once taken
  away; a requirement added takes the next number of its part wherever it stands, and one rewritten
  to mean something else takes a new number. Run by the spec's workflow.
- `tools/check.py [CASE.edn...]` — checks the cases against `aqr -Z interpret` (through
  `cargo aqr`; `--aqr` for another command), which prints the archive value an archive is
  interpreted to in the notation of `case.cddl`: the failure by its exit code, an archive value
  in full (extras, forks, the order of every map; link groups up to a renaming). An overlay
  archive given a base is skipped. The cases are checked `-j N` at a time (all processors by
  default). Python 3.14: under 3.12, `limits-depth-path-cbor` passes the fixed limit of C
  recursion. A case with `repaired` or `salvaged` is interpreted so too (`-Z interpret=repaired`,
  `-Z interpret=salvaged`). CI (`.github/workflows/test.yml`) checks the suite natively and with
  `-Z wasm` wherever aqr is tested, and a change here selects aqr.
- `tools/validate.py ARCHIVE [--passphrase P] [--value]` — an independent reader of archives,
  written from the specification alone (no code of aqr's read): the failure interpreting an
  archive gives, or its archive value, without aqr. It runs no module: what an Apply computes is
  unknown (`80100(length)` in the value), and a verdict that could depend on it says
  `unchecked: modules`. Formula work past the floor F57 sets is a resource failure, and shorthand
  blocks are unsupported (it knows no registry). `--cases [CASE.edn...] [-j N]` checks it against
  the cases (on an M4, 82 s at `-j 10`): of 713, 632 agree, 80 depend on modules it doesn't run,
  and `fail-dictionary-reach-tables` it doesn't detect (D11: libzstd takes a match before a
  dictionary's content). `encrypted-work-factor-22` (scrypt of 4 GiB) is best left out. It is to
  judge what compressors write (the suite of compressors).
- `tools/extract.py [CASE.edn...]` — checks what `aqr -d` writes of each case whose `interpreted`
  is an archive value, on the file system it runs on (spec, "Extraction"; options as
  `check.py`'s). What a platform takes of names, links and forks varies, so nothing is compared
  with a tree expected: each case is extracted into a sandbox of its own, and what is written
  checked against the archive value by rules that hold on any file system. Each node is there as
  it is, or not there and reported (a line of standard error naming its path), or `aqr` failed;
  nothing outside the destination changes (X1); no two nodes are found at one file (X4, X15); an
  entry no node is found at was reported (X3); no link made escapes, resolved through the
  archive's links 40 at most (X10, X18); no special or unknown node is made (X16, X17); a fork is
  written or reported (X8, X9). The cases citing an `X` requirement are those it checks it on,
  the `extract-*` cases made for it. CI runs it on Linux, and on macOS where that runs; not on
  Windows yet.

The cases are named by what they test, `fail-*` and `unsupported-*` those of a failure, `extract-*`
those made for what extracting does (`extract.py`), `repair-*` and `salvage-*` those of an archive
damaged (`damage`, edits to the bytes assembled) and what it is repaired into (`repaired`, checked
with `aqr -Z interpret=repaired`) or salvaged into (`salvaged`, its files lost `null`; `aqr -Z
interpret=salvaged`). Where nothing of the archive value depends on what is at fault (a block no
file refers to, a module block never applied), a decompressor needn't read it, and `partial` gives
the result of one that doesn't: either conforms. A case that `aqr` doesn't pass is not wrong for
that: `check.py` lists where `aqr` differs from the specification as well as where a case is wrong.

Left: registered dictionaries, partial access, extraction on Windows and the suite of
compressors; `waived.txt` names the numbers each would cite.
