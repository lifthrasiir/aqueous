# Conformance suite (draft)

Cases of interpreting an archive (`spec/index.bs`, "Interpreting an archive"): the bytes of an
archive written field by field in EDN, and the archive value or failure they interpret to.

- `case.cddl` — the case format and its notation (labels, differences, inference).
- `cases/*.edn` — the cases.
- `compress/*.edn` — the cases of compressors ("The suite of compressors" below), with `compress/data/`.
- `cases/data/` — contents too long to write in a case (`80003(path)`), and the modules of the
  cases: each `NAME.wat` with its `NAME.wasm`, made by `cargo run -r -p aqr-decompress --example
  aqr-decompress-wat2wasm -- cases/data/*.wat` (committed, so that the tools need no Rust).
- `cases/real-*.edn` — real modules: files of the repository as aqr archives them (`-Z
  no-smaller`), each module aqr applies run on the inputs, parameters and limits aqr gave it, the
  modules in `cases/data/modules/` (`NAME@VERSION.wasm`, the stored form, as they were when the case
  was made) and the rest in `cases/data/real/NAME/`. A decompressor not knowing a module runs it as
  WebAssembly: `check.py --aqr "cargo aqr -Z wasm"` has aqr do so with every module.
- `cases/data/dictionaries/`, `cases/data/modules/` — the known dictionaries and modules that
  the cases' shorthand blocks name (`requires`; spec/shorthand.bs, "Shorthand blocks"): which ones a
  decompressor knows is its own matter, and a runner gives it these. aqr and `validate.py` take
  them as directories (`--dictionary-registry`, `--module-registry`), each file known by the
  SHA-512/256 of its bytes: a dictionary file is the decoded data of a raw content dictionary,
  and one starting with the Zstandard dictionary magic is also known as one with entropy tables,
  of the bytes after its magic and ID (as `zstd --train` writes it). `check.py`, `extract.py`,
  `partial.py` and `compress.py` give aqr both.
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
  archive given a base is skipped, unless `--bases` says the command takes the base as the value
  of a standalone archive by `-Z base=FILE` (daqr does): the base is then made an archive of it
  (skipped where no archive has it, a single file with an extra). The cases are checked `-j N` at a time (all processors by
  default). Python 3.14: under 3.12, `limits-depth-path-cbor` passes the fixed limit of C
  recursion. A case with `repaired` or `salvaged` is interpreted so too (`-Z interpret=repaired`,
  `-Z interpret=salvaged`). CI (`.github/workflows/test.yml`) checks the suite natively and with
  `-Z wasm` wherever aqr is tested, and a change here selects aqr.
- `tools/validate.py ARCHIVE [--passphrase P] [--value]` — an independent reader of archives,
  written from the specification alone (no code of aqr's read): the failure interpreting an
  archive gives, or its archive value, without aqr. It runs no module: what an Apply computes is
  unknown (`80100(length)` in the value), and a verdict that could depend on it says
  `unchecked: modules`. Formula work past the floor F57 sets is a resource failure, and a shorthand
  block is unsupported unless it names a dictionary or module of `--dictionary-registry DIR` or
  `--module-registry DIR` (with `--cases`, those of `cases/data/`). `--cases [CASE.edn...] [-j N]`
  checks it against the cases (on an M4, about 3 minutes at `-j 10`): of 809, 732 agree (one a
  resource failure, as the case allows), 76 depend on modules it doesn't run, and
  `fail-dictionary-reach-tables` it doesn't detect (D11: libzstd takes a match before a
  dictionary's content). `encrypted-work-factor-22` (scrypt of 4 GiB) is best left out. It is to
  judge what compressors write: `--compressor [--archival]` also reports the requirements on a
  writer that no decompressor fails on (`violates: #R29 ...`; padding, spacers, window sizes,
  checksums, formula work, the limits, entry extras, segment status, link groups, mirror blocks, and
  recovery sets with their parity shards computed; `--archival` the archival profile and a
  mirrored archive; the docstring lists what the bytes can't tell). For the `writes-*` cases it
  runs `--compressor` and compares what it reports with `violates`.
- `tools/compress.py [CASE[:VARIANT[:STRATEGY]]...] [--aqr "cargo aqr"] [--work DIR] [-j N]` — the
  runner of `compress/*.edn` for aqr (below): builds each input tree, has aqr write (and update) the
  archive under the options its features ask for and each of a list of variants of its own, and checks
  the archive by `validate.py --compressor`, the pattern, the features and, for the contents a module
  computes, `aqr -d -Z wasm`. Not on Windows.
- `tools/extract.py [CASE.edn...]` — checks what `aqr -d` writes of each case whose `interpreted`
  is an archive value, on the file system it runs on (spec, "Extraction"; options as
  `check.py`'s). What a platform takes of names, links and forks varies, so nothing is compared
  with a tree expected: each case is extracted into a sandbox of its own, and what is written
  checked against the archive value by rules that hold on any file system. Each node is there as
  it is, or not there and reported (a line of standard error naming its path), or `aqr` failed;
  nothing outside the destination changes (X1); no two nodes are found at one file (X4, X15); an
  entry no node is found at was reported (X3); no link made escapes, resolved through the
  archive's links 40 at most (X10, X18); no special or unknown node is made (X16, X17); a fork is
  written or reported (X8, X9). On Windows names are looked up as UTF-16 (WTF-8's lone
  surrogates and all; a name of bytes not of UTF-8 is reported), forks are alternate data
  streams (none of a link), a link's target has `\` for each `/` (X11), and a link is of the
  kind `win-link-type` gives, else one to a directory where its target resolves to a directory
  node, else one to a file (X12). A junction (2) may be made a link to a directory, as aqr makes
  it, and only so: a junction's target is absolute, so that the tree extracted would break moved,
  and aqr's own archives give a junction as a link to a directory (1), so that only archives
  converted give 2. The cases citing an `X` requirement are those it checks it on, the
  `extract-*` cases made for it. CI runs it on Linux, Windows, and macOS where that runs.
  With `--bases` (the command takes a base by `-B PATH`, as daqr does) an overlay archive given a
  base is checked too: the base is written beside the destination (directories, files, links;
  skipped where the platform can't have it) and read from there (spec, "Reading a base"), an
  expected failure must happen by its exit code (a link of the base followed, O18, succeeds), and
  the value interpreted so (`-Z interpret -B PATH`) must be the one expected but for extras and
  order, which shows a link's target misread where extraction only reports the link.
- `tools/partial.py [CASE.edn...]` — checks the partial results of aqr (spec, "Partial access"):
  what `aqr --ipc` lists and reads (aqripc(7): an archive opened by its metadata, `list`, `stat`,
  `read` of a byte range), `aqr -t --json` lists and `aqr -d ARCHIVE PATH -o -` writes (options as
  `check.py`'s). Of each case whose `interpreted` is an archive value, the names (by their bytes),
  kinds, sizes and link targets listed are the value's, and each file read whole, at byte ranges
  and alone is its content (G5; IPC serves names as `aqr -d` writes them, and lossily where they
  aren't of UTF-8: what it lists is compared where every name of a directory is one any file
  system takes as it is). Of a case with `reads` (case.cddl), each read gives what it says: the
  `partial-*` cases, archives failing in full of which a part depends on nothing at fault (G6),
  and of checksums covering what a read computes (G7). On an M4, 100 s at `-j 4`.

The cases are named by what they test, `writes-*` those of what a compressor writes (below), `fail-*` and `unsupported-*` those of a failure, `extract-*`
those made for what extracting does (`extract.py`), `partial-*` those of parts read alone (`reads`, `partial.py`), `repair-*` and `salvage-*` those of an archive
damaged (`damage`, edits to the bytes assembled) and what it is repaired into (`repaired`, checked
with `aqr -Z interpret=repaired`) or salvaged into (`salvaged`, its files lost `null`; `aqr -Z
interpret=salvaged`). Where nothing of the archive value depends on what is at fault (a block no
file refers to, a module block never applied), a decompressor needn't read it, and `partial` gives
the result of one that doesn't: either conforms. A case that `aqr` doesn't pass is not wrong for
that: `check.py` lists where `aqr` differs from the specification as well as where a case is wrong.

### Cases of what a compressor writes: `writes-*`

An archive that decodes (`interpreted` is its archive value, which also tests decompressors on
it) but that a compressor shouldn't have written: each case of 85 breaks one requirement that
binds a compressor, or meets all of them (`"violates": []`, the edges among them: a mirror block
exactly 4096 bytes from its target with a spacer filling the gap, a Window_Size of exactly 2^27, a
path of exactly 32,768 bytes, 63 arrays in a member of the extensible metadata, a module of exactly
2^24 bytes, a link target of exactly 32,768 bytes). The new fields (`case.cddl`):

- `"violates"`: the requirements (as `"#R29"`; the section anchor, `"#mirror-block"`, of a SHOULD that
  is not numbered) which `tools/validate.py --compressor` reports of the archive, as a set, exactly.
  `validate.py --cases` compares them; `check.py` and `extract.py` take the case as any other and
  leave `violates` out. Those tools needn't know what a compressor does.
- `"archival"`: also those of the archival profile and of a mirrored archive (`--archival`).

The cases cover the padding and spacers (C4, C25), a type for development (C7), the Window_Size
(C18), checksums on leaf blocks and formula outputs, formula work (F58), the limits (G10: depth,
path, link target, CBOR nesting, module size), entry extras (A29, A37, A42, xattrs, zip-extras), link
groups, segment status (A35), every field of a mirror block (R9 to R16, R94 to R99, the least
distance), recovery blocks (R24 to R31, R36 to R39, R91, R97, R98, one index block), the archival
profile and a mirrored archive, and encrypted archives (E9, mirrored headers, slices of 64 KiB).
Not made: R15 (no archive that parses has a mirror block overlapping its target), R36 at the
edge (a set of 65,535 shards, whose hashes validate.py would compute: minutes), more than 2^20
entries in a metadata block (G10, a second 850 KB file of `tools/many-entries.py`), a shorthand block
(`#shorthand-block`: what the readers meant to read an archive know is not in its bytes).

`writes-recovery-too-many` is 256 MiB assembled (a spacer; its hashes are a data file of zeros) and
`writes-module-*` 16 MiB: they take seconds, and aqr a bit more.

## The suite of compressors

`compress/NAME.edn` are cases for what a compressor writes, free of any implementation: a case says
what to archive, what the archive is to be, and what it is asked to have; how a compressor is run, with
which options, is the script's of each implementation (`tools/compress.py` is aqr's). A runner builds
the input, has the compressor write an archive of it, and judges the archive with `tools/validate.py
--compressor` (the requirements on a compressor that no decompressor fails on), by the value and by
the features of the case. The cases are EDN as the others (`tools/edn.py`).

A case is a map of:

- `"title"`, `"spec"`: as the cases of a decompressor (`reqs.py` counts the numbers cited in `spec`);
  documentation, not tested.
- `"input"`: a tree, or a list of trees, the successive states of one: the archive of the first, then
  made to hold each next one. How a compressor does it (appending, deleting, moving, writing again) is
  its business; what a runner can do is the runner's choice.
- `"value"` (optional): the archive value expected of the archive at the end, as a pattern (below).
  Without it the value expected is the last input, every entry of it and no other.
- `"features"` (optional): what the archive is asked to be, from a closed vocabulary (below).

**A tree** is a node of the archive value (`case.cddl`, `archive-value`): `{"children": {NAME: NODE,
...}}` a directory (the root is one), `{"content": CONTENT}` a file, `{"target": TEXT}` a symbolic
link; names and targets are text (UTF-8, no `/` in a name). A file may have `"link_group": LABEL`: the
files of one tree with the same label are hard links of one file (labels are the case's, any text).
A node may have `"extra"`, a map of the keys of the entry extra of `spec/optional-metadata.bs` (the
numbers it gives them: `-3` `mtime`, `-70` `unix-mode`, `-10` `xattrs`) to values as the archive
holds them, and a file `"forks"`, a map of names to contents (`AFP_Resource`: the resource fork of macOS).
In an input they are what the runner sets on the tree it builds, where its platform can: `-3` and `-4`
times (an integer, or a tag 121 to 126 as `aqr-time`; `126(ns)` is nanoseconds since 1970-01-01T00:00:00Z
exactly), `-70` the permission bits of a file or directory (a number), `-10` extended attributes (a map
of name to bytes; a name of `user.` takes on Linux and on macOS), the forks. A runner that can't
(a file system rounding a time or dropping a bit, no resource fork) skips the case, says so, and does
not count it. A directory's `extra` is set after what is in it; a time not given is the runner's,
distinct for each state, so that a later state is told from an earlier by size and time as a file
system does. Keys of an extra that this runner doesn't set (uid, gid, ctime, ...) are not given in
inputs; the runner takes them from the file system.

**Contents** are bytes, or a generator any implementation reproduces exactly:

- a byte string (`'text'`, `h'00ff'`), or a text string, taken as UTF-8;
- `{"zeros": N}`: N bytes of 0;
- `{"random": N, "seed": S}`: the first N bytes of the concatenation of SHA-256(S as 8 bytes big-endian
  followed by i as 8 bytes big-endian) for i = 0, 1, 2, ...;
- `{"text": N, "seed": S}`: the first N bytes of text made so: R is the random stream of the seed S above;
  from i = 0, 2, 4, ... take the word WORDS[R[i] mod 16] followed by SEPS[R[i+1] mod 4], in UTF-8,
  until there are N bytes, where WORDS is `alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu
  nu xi omicron pi` and SEPS is `" "`, `" "`, `", "`, `".\n"` (a space, a space, a comma and a space,
  a full stop and a line feed);
- `{"repeat": CONTENT, "times": N}`, `{"concat": [CONTENT, ...]}`: the bytes of CONTENT N times, and of
  each one after another;
- `{"file": "data/NAME"}`: the file of that path under `compress/`: `compress/data/` has files of
  formats a compressor may recompress (gzip, zlib, PNG, ZIP, tar, bzip2, xz, SQLite, WAV, PDF), made once
  by `make-data.py` from Python's standard library (no file of a codec of the repository, whose
  licences are not checked) and committed, since encoders vary by version.

**A pattern** is a tree whose nodes list only what is required, matched with the archive value
(`tools/validate.py --value`'s notation, which is `interpreted`'s):

- A directory node with `"children"`: each child listed is in the archive and matches; no other entry is
  there only if `"exact": true`. A node with `"content"`: a file, those bytes (a content left out: any); with
  `"target"`: a link of that target; with neither `content`, `target` nor `children`: any node.
- `"link_group"`: labels are matched up to renaming: files of one label are in one link group of the
  archive, files of two labels in two. A file without `link_group` in a pattern is not asked anything.
- `"extra"` and `"forks"`: each key listed is in the archive and agrees: equal, but for a time, which agrees
  where the archive's quantization interval holds the instant of the pattern's time, no coarser than its own
  (`126(ns)` is held by an archive time of an interval of 1 ns alone; spec "Timestamps", #A30).
  Extras not listed may be there or not.
- Where `value` is left out, the pattern is the last input: every file with its content, link group
  and forks, every link with its target, and every directory `exact`; its extras are not part of it, but what
  `features.metadata` asks (below).

**Features** (closed; the case names a spec section each, a runner maps them to what it has):

| Feature | Meaning | Spec |
|---|---|---|
| `"encrypted": {"passphrase": TEXT}` | an encrypted archive that opens by that passphrase | index.bs, "Encrypted archives" |
| `"recovery": R` (0 < R <= 0.25) | recovery sets covering the archive (#R100), each with at least max(1, ceil(R n)) of the n parity shards of its range stored | recovery.bs, "Recovery sets" |
| `"archival": true` | the archival profile and a mirrored archive | index.bs, "Archival profile"; recovery.bs, "Mirrored archives" |
| `"metadata": [KEY, ...]` | keep these keys of `optional-metadata.bs` (`crtime ctime mtime atime arctime comment xattrs win-link-type win-attrs unix-mode unix-uid unix-gid unix-uname unix-gname mac-flags zip-extras`): every node of the final tree that has one has it in the archive, equal to the file system's (what the case's input gives is what the file system then has) | optional-metadata.bs, the key of each |

What no case says: block layout, segments, levels, threads, dictionaries, whether and how a later state
is added to the archive of an earlier. A runner also judges what holds of any archive a compressor
writes (`validate.py --compressor`) and the extras it did record against the file system's.

Cases: `empty-file`, `empty-dirs`, `nested`, `names`, `big-file`, `many-files`, `links`, `hardlinks`,
`modes`, `times`, `times-extreme`, `xattrs`, `resource-fork` (trees of one kind of thing);
`recompress-deflate`, `-containers`, `-misc`, `-copies` (files of `data/`); `mixed`, `files-medium`;
`encrypted`, `recovery-5`, `recovery-20`, `archival`, `archival-recovery`, `encrypted-archival`,
`encrypted-recovery`, `metadata-all` (features); `update-add`, `-delete`, `-move`, `-sync`, `-states`,
`-encrypted`, `-recovery`, `-archival`, `-hardlinks` (successive states). What the vocabulary needed that
the specification leaves to a compressor: a ratio of recovery (it gives the sets, their covering the
archive, and a note on choosing their slice sizes by a ratio); and that a compressor keeps metadata
when asked (it gives the keys).

`tools/compress.py` (aqr): the features become `-P` (the passphrase on its standard input),
`--recovery PCT`, `-A`, and `-p` where `atime` or `ctime` is asked; a case of successive states is made by
`aqr -c` of the first and then, as STRATEGY, `sync` (`-s` of the tree changed), `explicit` (`--move`
of what moved, `--delete` of what went, `-a` of the rest) or `rewrite` (`-c` of the last state);
aqr adds to no archive with `-P`, `-A` or `--recovery`, so those are written again. The VARIANTS of aqr's
(`-l 0`, `-l 1`, `-l 2`, `-l 9`, `-S 0`, `-S 100000 -b 50000`, `-D`, `--lossy all`, `--no-check`, `-j`, and
the steps `--compact`, `--convert -A`, `--convert -P`, `--convert --no-passphrase` on the result) are run
on the cases of `FULL` (`mixed`, `recompress-deflate`, `update-states`), the default alone on the rest, and
the other strategies on the default. What is aqr's alone is marked `aqr:` in the output: that it recompresses
`recompress-*` (a module computes something) except at `-l 0` and `-l 1`, and that `-p` keeps mtime, mode
and owners.
