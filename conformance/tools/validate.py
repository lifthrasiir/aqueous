"""An independent reader and validator of Aqueous archives, written from the specification alone.

    python validate.py ARCHIVE [--passphrase TEXT] [--value] [--compressor [--archival]]
    python validate.py --cases [CASE.edn...] [-j N]

Both take `--dictionary-registry DIR` and `--module-registry DIR`, as aqr does: the dictionaries and
modules that shorthand blocks name, known by the SHA-512/256 hashes of DIR's files (--cases knows
those of cases/data/dictionaries and cases/data/modules).

The first form reads the archive file (an archive standing alone, encrypted or not, or one found in
other bytes as "Locating an archive" tells) and prints a verdict:

    valid                         the archive is interpreted to an archive value
    valid (unchecked: modules)    the same, but what is told depends on what a module computes:
                                  the validator doesn't execute WebAssembly
    invalid: REASON (#S12)        an invalid archive failure, and the requirement broken
    unsupported: REASON           an unsupported failure (a critical type not defined, a shorthand
                                  block naming what is not known)
    decryption: REASON            a decryption failure
    base: REASON                  a base failure (an overlay archive is given no base)
    resource: REASON              a resource failure, where the specification allows one

`--value` also prints the archive value in the notation of conformance/case.cddl, as `aqr -Z
interpret` does. What an Apply instruction would compute is not known: it is `UNKNOWN` below
(`Tag(80100, length)`, the tag of the length of the bytes), in the contents of files and forks.

`--compressor` also judges what a compressor wrote (what no decompressor fails on): the requirements
binding writers, each a MUST or a SHOULD of the specification, reported as

    violates: #C4 REASON; #A35 (SHOULD) REASON

in place of `valid`. Checked: zero padding and spacers (C4, C25), blocks reserved for development
(C7), Window_Size past 2^27 (C18), no checksum on a leaf block or an output of a formula block
(#checksums), formula work (F58), the guaranteed limits (G10), the entry extras a compressor shapes
(A29, A37, A42, #xattrs, #zip-extras), link groups (#link-groups), the segment status and the journal
(A35), the mirrored headers of an encrypted archive (E9), mirror blocks (R8 to R17, R94 to R96, R99,
#mirror-block: the distance to the target) and recovery blocks (R24 to R32, R36 to R39, R91, R97, R98,
the parity shards computed here by Lagrange interpolation, #recovery-sets). `--archival` adds the
archival profile (#profiles) and being a mirrored archive (#mirrored-archives). Not checkable from the
bytes alone: that a segment-status completes a writing (A35 beyond the last segment), that an archive
isn't encrypted twice with one nonce, that a shorthand block's reader knows it, that link groups join
the files that were the same file (A37), what a source's timestamps or forks were (A30, the resource
fork under AFP_Resource), that a journal point was asked for, a footer left in the middle by an
interrupted append, the minimal bound of an application and the well-formedness of what a module
writes (Wasm is not run), and the distance of 4 MiB "when possible" (R-SHOULDs of placement).
conformance/tools/compress.py runs aqr and checks what it wrote this way.

`--cases` checks the cases of conformance/cases: each one is assembled (assemble.py), validated and
compared with what `interpreted` (or `partial`) says, and where it has `violates` (the `writes-*` cases:
archives of a compressor, `archival` asking for the archival profile too) the requirements on a
compressor that `--compressor` reports are exactly those listed (the set of their numbers, `#R29`): `ok` where it is the same failure or the same
archive value (check.lines(), a content not computed matching anything), `undetectable` where the
failure depends on what a module does or on what the validator doesn't know (a dictionary or module
by its hash), `resource` where a resource failure stands for any result, `fail` and `error` else.

What is evaluated: the container (header, blocks, padding, footer, segments through
previous_metadata_offset, locating, the encrypted envelope and its chunks), every block type of
the specification (spacer, size hint, metadata, data, data pointer, dictionary, import, module and
resource blocks, formula blocks and their instructions but Apply), Zstandard (by libzstd, the blocks
by this code), extensible metadata as the core specification defines it and the simple members of
optional-metadata.bs, merging segments and overlays. Not evaluated: executing and validating
WebAssembly modules, mirror and recovery blocks (never a reason to fail: `--compressor` reads them), repair and salvage,
the time members of optional-metadata.bs beyond their shape.

Python 3.14 (compression.zstd), no other package.
"""

import argparse
import concurrent.futures
import difflib
import glob
import hashlib
import math
import os
import re
import struct
import sys
import tempfile
from compression import zstd

import age
import assemble
import check
import edn
import wasmsplit
from edn import UNDEFINED, Map, Simple, Tag
from xxh64 import xxh64

# The dictionaries and modules known by their hashes (spec/shorthand.bs, "Shorthand blocks"):
# `--dictionary-registry` and `--module-registry`, as aqr takes them.
REGISTRY = {"dictionaries": {}, "modules": {}}
DICT_MAGIC = (0xEC30A437).to_bytes(4, "little")


def load_registry(dictionaries, modules):
    """Knows the files of directories `dictionaries` and `modules` (not of their subdirectories) by
    the SHA-512/256 hashes of their bytes: a dictionary file a raw content dictionary's decoded
    data, and one starting with the Zstandard dictionary magic also a dictionary with entropy
    tables of the bytes after its magic and ID; a module file a wasm_module."""
    def files(d):
        for name in sorted(os.listdir(d)):
            p = os.path.join(d, name)
            if os.path.isfile(p):
                with open(p, "rb") as f:
                    yield f.read()

    sha = lambda b: hashlib.new("sha512_256", b).digest()
    for d in dictionaries:
        for b in files(d):
            if b.startswith(DICT_MAGIC) and len(b) >= 8:
                REGISTRY["dictionaries"][sha(b[8:])] = (True, b[8:])
            REGISTRY["dictionaries"][sha(b)] = (False, b)
    for d in modules:
        for b in files(d):
            REGISTRY["modules"][sha(b)] = b

# --- Failures


class Failure(Exception):
    kind = "invalid"

    def __init__(self, msg, req=None):
        super().__init__(f"{msg} (#{req})" if req else msg)


class Invalid(Failure):
    kind = "invalid"


class Unsupported(Failure):
    kind = "unsupported"


class Decryption(Failure):
    kind = "decryption"


class BaseFailure(Failure):
    kind = "base"


class Resource(Failure):
    kind = "resource"


def need(cond, msg, req=None):
    if not cond:
        raise Invalid(msg, req)


# --- Constants (spec, "Constants" and "Mirror block")

HEADER_MAGIC = bytes.fromhex("F804036AD6BE")
OVERLAY_HEADER_MAGIC = bytes.fromhex("690D15AFF6B2")
FOOTER_MAGIC = bytes.fromhex("FDAAAEDE8512")
OVERLAY_FOOTER_MAGIC = bytes.fromhex("FC0F6E7B4BAC")
ENCRYPTED_HEADER_MAGIC = bytes.fromhex("F9CAF2A6D02A0100")
ENCRYPTED_MIRRORED_HEADER_MAGIC = bytes.fromhex("F9CAF2A6D02A0200")
ENCRYPTED_MIRROR_MAGIC = bytes.fromhex("78D73F690AFF4483")
FOOTER_FOR = {HEADER_MAGIC: FOOTER_MAGIC, OVERLAY_HEADER_MAGIC: OVERLAY_FOOTER_MAGIC}
HEADER_FOR = {v: k for k, v in FOOTER_FOR.items()}
FOOTER_TYPE, OVERLAY_FOOTER_TYPE = 0x905BCB957D, 0x7FC
BLOCK_LIKE = {0x278: "the header", 0x69: "the overlay header", 0x155_04DCA579: "the encrypted header",
              FOOTER_TYPE: "the footer", OVERLAY_FOOTER_TYPE: "the overlay footer"}

UNKNOWN_TAG = 80100  # `Tag(UNKNOWN_TAG, length)`: bytes a module would compute, of this length
MAX_STORED = 1 << 27  # S79, D39
MAX_BLOCK = 1 << 28  # S80
MAX_LG_WORK = 22  # G9: the most a decompressor must support (S43)


def unknown(n):
    return Tag(UNKNOWN_TAG, n)


def is_unknown(v):
    return isinstance(v, Tag) and v.tag == UNKNOWN_TAG


# --- Bytes


class Cur:
    """A position in bytes, with the fields of the specification."""

    def __init__(self, b, pos=0, end=None):
        self.b, self.pos = b, pos
        self.end = len(b) if end is None else end

    def left(self):
        return self.end - self.pos

    def take(self, n, what="bytes"):
        if n > self.left():
            raise Invalid(f"{what}: {n} bytes wanted, {self.left()} left")
        out = self.b[self.pos : self.pos + n]
        self.pos += n
        return bytes(out)

    def skip(self, n, what="bytes"):
        if n > self.left():
            raise Invalid(f"{what}: {n} bytes wanted, {self.left()} left")
        self.pos += n

    def leb(self, what="a leb128"):
        v, shift, start = 0, 0, self.pos
        while True:
            if self.pos >= self.end:
                raise Invalid(f"{what}: leb128 past the end")
            x = self.b[self.pos]
            self.pos += 1
            v |= (x & 0x7F) << shift
            shift += 7
            if not x & 0x80:
                break
            if self.pos - start >= 10:
                raise Invalid(f"{what}: leb128 of more than 10 bytes", "K2")
        if v >= 1 << 64:
            raise Invalid(f"{what}: leb128 of 2^64 or more", "K3")
        return v

    def u(self, width, what="a number"):
        return int.from_bytes(self.take(width, what), "little")


def u_width(n):
    """The byte length of u(n) (K1)."""
    return 0 if n == 0 else 1 if n < 1 << 8 else 2 if n < 1 << 16 else 4 if n < 1 << 32 else 8


def leb_encode(n):
    out = bytearray()
    while True:
        b = n & 0x7F
        n >>= 7
        out.append(b | 0x80 if n else b)
        if not n:
            return bytes(out)


# --- Text: WTF-8 and the names of the archive value

SURROGATE_PAIR = re.compile("[\ud800-\udbff][\udc00-\udfff]")


def is_utf8(b):
    try:
        bytes(b).decode("utf-8")
        return True
    except UnicodeDecodeError:
        return False


def is_wtf8(b):
    try:
        s = bytes(b).decode("utf-8", "surrogatepass")
    except UnicodeDecodeError:
        return False
    return not SURROGATE_PAIR.search(s)


def decode_text(field, what, req_encoding="S8", req_empty="S9"):
    """(encoding, bytes) of a name or a link target (S6 to S9, S10)."""
    field = bytes(field)
    if field[:1] == b"\xc1":
        enc, body = "raw", field[1:]
    elif is_wtf8(field):
        enc, body = "wtf-8", field
    else:
        raise Invalid(f"{what} is neither raw nor WTF-8", req_encoding)
    need(body, f"{what} is empty", req_empty)
    need(0 not in body, f"{what} holds a zero byte", "S4")
    return enc, body


def decode_name(field, what="an entry name"):
    enc, body = decode_text(field, what)
    need(b"/" not in body, f"{what} holds a slash", "S4")
    need(body not in (b".", b".."), f"{what} is . or ..", "S5")
    return enc, body


def text_value(t):
    """The `aqr-text` of the archive value of a (encoding, bytes)."""
    enc, body = t
    if enc == "raw":
        return body
    return body.decode("utf-8") if is_utf8(body) else Tag(273, body)


def aqr_text_ok(v):
    """Whether a CBOR item is an `aqr-text` (A31 to A34)."""
    if isinstance(v, str) or isinstance(v, bytes):
        return True
    return isinstance(v, Tag) and v.tag == 273 and isinstance(v.value, bytes) and is_wtf8(v.value) and not is_utf8(v.value)


def aqr_name_ok(v):
    if not aqr_text_ok(v):
        return False
    return bool(v.value if isinstance(v, Tag) else v)


# --- CBOR (RFC 8949): well-formed items, duplicates of map keys refused (A2, A3, A4)


def cbor_item(c, depth=0):
    if c.pos >= c.end:
        raise Invalid("CBOR item truncated", "A2")
    ib = c.b[c.pos]
    c.pos += 1
    major, info = ib >> 5, ib & 31
    if info < 24:
        arg = info
    elif info < 28:
        arg = int.from_bytes(c.take(1 << (info - 24), "CBOR argument"), "big")
    elif info == 31:
        arg = None
    else:
        raise Invalid(f"CBOR reserved additional information {info}", "A2")
    if major == 7:
        if info == 31:
            raise Invalid("CBOR break outside an indefinite item", "A2")
        if info in (25, 26, 27):
            return cbor_float(info, arg)
        need(info < 24 or arg >= 32, "CBOR simple value below 32 in two bytes", "A2")
        return {20: False, 21: True, 22: None, 23: UNDEFINED}.get(arg, None) if arg in (20, 21, 22, 23) else Simple(arg)
    if major == 0:
        need(arg is not None, "CBOR indefinite length on an integer", "A2")
        return arg
    if major == 1:
        need(arg is not None, "CBOR indefinite length on an integer", "A2")
        return -1 - arg
    if major in (2, 3):
        if arg is None:
            out = bytearray()
            while True:
                need(c.pos < c.end, "CBOR indefinite string truncated", "A2")
                if c.b[c.pos] == 0xFF:
                    c.pos += 1
                    break
                cb = c.b[c.pos]
                need(cb >> 5 == major and cb & 31 not in (28, 29, 30, 31), "CBOR chunk of another kind", "A2")
                chunk = cbor_item(c, depth + 1)
                out += chunk if major == 2 else chunk.encode()
            data = bytes(out)
        else:
            data = c.take(arg, "CBOR string")
        if major == 2:
            return data
        try:
            return data.decode("utf-8")
        except UnicodeDecodeError:
            raise Invalid("CBOR text string is not UTF-8", "A2")
    if major == 4:
        out = []
        if arg is None:
            while True:
                need(c.pos < c.end, "CBOR indefinite array truncated", "A2")
                if c.b[c.pos] == 0xFF:
                    c.pos += 1
                    return out
                out.append(cbor_item(c, depth + 1))
        need(arg <= c.left(), "CBOR array longer than the data", "A2")
        return [cbor_item(c, depth + 1) for _ in range(arg)]
    if major == 5:
        items, seen = [], set()

        def pair():
            k = cbor_item(c, depth + 1)
            v = cbor_item(c, depth + 1)
            fk = edn.freeze(k)
            need(fk not in seen, "a map with duplicate keys", "A4")
            seen.add(fk)
            items.append((k, v))

        if arg is None:
            while True:
                need(c.pos < c.end, "CBOR indefinite map truncated", "A2")
                if c.b[c.pos] == 0xFF:
                    c.pos += 1
                    break
                pair()
        else:
            need(arg <= c.left(), "CBOR map longer than the data", "A2")
            for _ in range(arg):
                pair()
        return Map(items)
    if major == 6:
        need(arg is not None, "CBOR indefinite length on a tag", "A2")
        return Tag(arg, cbor_item(c, depth + 1))


def cbor_float(info, bits):
    if info == 25:
        return struct.unpack(">e", bits.to_bytes(2, "big"))[0]
    if info == 26:
        return struct.unpack(">f", bits.to_bytes(4, "big"))[0]
    return struct.unpack(">d", bits.to_bytes(8, "big"))[0]


def cbor_loads(b):
    """The one CBOR data item that is all of `b` (A2, A3)."""
    c = Cur(b)
    try:
        v = cbor_item(c)
    except RecursionError:
        raise Resource("CBOR nested too deep")
    need(c.left() == 0, "bytes after the CBOR item", "A3")
    return v


# --- Zstandard (RFC 8878): the blocks are walked here, decoded by libzstd inside a frame made of them

ZSTD_MAGIC = bytes.fromhex("28B52FFD")
DICT_MAGIC = bytes.fromhex("37A430EC")
BLOCK_TYPES = ("Raw_Block", "RLE_Block", "Compressed_Block", "Reserved")


# Entropy tables made by libzstd (ZDICT_finalizeDictionary) of some text, for a dictionary of raw content
SCAFFOLD_TABLES = bytes.fromhex(
    "1310e80ad30100000080b14c49a694000c7238094320703081b212d24792241d34c02e2819866118866118866118866118866118638c31"
    "c618638c31c698999999d9b601d4e0e081e2606161a160e16021e160a100a3812241426365e4656d6766b66d")


def window_size(wd):
    """Window_Size of a Window_Descriptor (RFC 8878, 3.1.1.1.2)."""
    exp, mant = (wd >> 3) + 10, wd & 7
    base = 1 << exp
    return base + (base >> 3) * mant


def zstd_walk(data, wd, req_prefix="C"):
    """Checks `data` is Zstandard blocks, one or more, the last one marked and no byte after
    (C20 to C23), none longer than Block_Maximum_Size (C17)."""
    maxb = min(window_size(wd), 128 * 1024)
    c = Cur(data)
    need(c.left() > 0, "Zstandard data without a block", "C21")
    while True:
        need(c.left() >= 3, "Zstandard block header truncated", "C22")
        h = c.u(3)
        last, typ, size = h & 1, (h >> 1) & 3, h >> 3
        need(typ != 3, "Zstandard reserved block type", "C20")
        need(size <= maxb, f"Zstandard block of {size} bytes, more than Block_Maximum_Size {maxb}", "C17")
        c.skip(1 if typ == 1 else size, "Zstandard block content")
        if last:
            need(c.left() == 0, "bytes after the last Zstandard block", "C22")
            return
        need(c.left() > 0, "Zstandard data without the last block", "C23")


def zstd_decompress(frame, dictionary, limit):
    """Decompresses a frame to at most `limit` + 1 bytes."""
    options = {zstd.DecompressionParameter.window_log_max: 31}
    d = zstd.ZstdDecompressor(zstd_dict=dictionary, options=options)
    try:
        out = d.decompress(frame, max_length=limit + 1)
    except zstd.ZstdError as e:
        raise Invalid(f"Zstandard: {e}", "C20")
    return out, d.eof


def zstd_frame(blocks, wd, dict_id=0):
    return ZSTD_MAGIC + bytes([1 if dict_id else 0, wd]) + (bytes([dict_id]) if dict_id else b"") + blocks


class Dictionary:
    """A dictionary block's decoded data (D7 to D12), to use as a Zstandard dictionary."""

    def __init__(self, decoded, has_tables):
        self.has_tables = has_tables
        if has_tables:
            end = parse_entropy_tables(decoded)
            c = Cur(decoded, end)
            self.repeat = [c.u(4, "repeat offsets") for _ in range(3)]
            self.content = bytes(decoded[c.pos :])
            need(len(self.content) >= 8, "a dictionary content shorter than 8 bytes", "D12")
            for r in self.repeat:
                need(1 <= r <= len(self.content), f"repeat offset {r} out of [1, {len(self.content)}]", "D9")
            blob = DICT_MAGIC + (1).to_bytes(4, "little") + bytes(decoded[:end]) + bytes(decoded[end : end + 12])
            self.zdict = zstd.ZstdDict(blob + self.content)
            self.dict_id = 1
        else:
            self.content = bytes(decoded)
            need(len(self.content) >= 8, "a dictionary content shorter than 8 bytes", "D12")
            if self.content.startswith(DICT_MAGIC):
                # libzstd takes this content for a dictionary with tables: make it one, with tables of
                # no use of their own (a stream relying on the tables it doesn't have is not caught)
                self.zdict = zstd.ZstdDict(DICT_MAGIC + (1).to_bytes(4, "little") + SCAFFOLD_TABLES
                                           + struct.pack("<3I", 1, 4, 8) + self.content)
                self.dict_id = 1
            else:
                self.zdict = zstd.ZstdDict(self.content, is_raw=True)
                self.dict_id = 0
        # libzstd loads the tables when the dictionary is first used: do it now
        try:
            zstd_decompress(zstd_frame(b"\x01\x00\x00", 0, self.dict_id), self.zdict, 0)
        except Invalid as e:
            raise Invalid(f"the entropy tables don't load: {e}", "D7")


class Bits:
    """Little-endian bits from a position of bytes."""

    def __init__(self, b, pos):
        self.b, self.start, self.bit = b, pos, 0

    def read(self, n):
        v = 0
        for i in range(n):
            byte = self.start + ((self.bit + i) >> 3)
            need(byte < len(self.b), "entropy tables truncated", "D7")
            v |= ((self.b[byte] >> ((self.bit + i) & 7)) & 1) << i
        self.bit += n
        return v

    def end(self):
        return self.start + (self.bit + 7) // 8


def parse_fse_table(b, pos, max_symbol, max_log):
    """The end of an FSE_Table_Header (RFC 8878, 4.1.1) at `pos`."""
    r = Bits(b, pos)
    log = r.read(4) + 5
    need(log <= max_log, f"FSE accuracy log {log} over {max_log}", "D7")
    remaining, threshold, nbits = (1 << log) + 1, 1 << log, log + 1
    sym, prev0 = 0, False
    while remaining > 1 and sym <= max_symbol:
        if prev0:
            n0 = sym
            while True:
                v = r.read(2)
                n0 += v
                if v != 3:
                    break
            need(n0 <= max_symbol + 1, "FSE zero run past the symbols", "D7")
            sym = n0
            prev0 = False
            if sym > max_symbol:
                break
        mx = (2 * threshold - 1) - remaining
        v = r.read(nbits - 1)
        if v >= mx:
            v |= r.read(1) << (nbits - 1)
            if v >= threshold:
                v -= mx
        count = v - 1
        remaining -= abs(count)
        need(remaining >= 1, "FSE counts over the table", "D7")
        sym += 1
        prev0 = count == 0
        while remaining < threshold and threshold > 1:
            nbits -= 1
            threshold >>= 1
    need(remaining == 1, "FSE counts don't fill the table", "D7")
    return r.end()


def parse_entropy_tables(b):
    """The end of the Entropy_Tables (RFC 8878, 5) at the start of `b`: the Huffman table of the
    literals, then the FSE tables of the offsets, match lengths and literal lengths."""
    need(len(b) > 0, "entropy tables missing", "D7")
    hb = b[0]
    pos = 1 + (hb if hb < 128 else (hb - 127 + 1) // 2)
    need(hb != 0 and pos <= len(b), "the Huffman table of the entropy tables is truncated", "D7")
    for max_symbol, max_log in ((31, 8), (52, 9), (35, 9)):
        pos = parse_fse_table(b, pos, max_symbol, max_log)
    return pos


# --- Locating an archive (spec, "Locating an archive")


def u16(b, pos):
    return int.from_bytes(b[pos : pos + 2], "little")


def footer_at_end(a):
    """The offset of the footer at the end of `a` and its [size_hint, metadata_backward_offset], or
    None (C38 for the footer, as trimming needs it)."""
    if len(a) < 12:
        return None
    n = u16(a, len(a) - 2)
    f = len(a) - n - 10
    if f < 0 or a[f : f + 6] not in HEADER_FOR or u16(a, f + 6) != n:
        return None
    try:
        c = Cur(a, f + 8, f + 8 + n)
        return f, c.leb(), c.leb()
    except Invalid:
        return None


def has_pe_certificate_table(file):
    """The offset of the certificate table (C43), or None."""
    u32 = lambda p: int.from_bytes(file[p : p + 4], "little") if p + 4 <= len(file) else None
    if file[:2] != b"MZ" or len(file) < 64:
        return None
    p = u32(60)
    if p is None or file[p : p + 4] != b"PE\0\0":
        return None
    o = p + 24
    magic = u16(file, o) if o + 2 <= len(file) else None
    if magic == 0x10B:
        d, n = o + 96, u32(o + 92)
    elif magic == 0x20B:
        d, n = o + 112, u32(o + 108)
    else:
        return None
    if n is None or n < 5:
        return None
    c, s = u32(d + 32), u32(d + 36)
    if c is None or s is None or s == 0 or c + s != len(file):
        return None
    return c


def read_blocks_forward(a, pos):
    """The offset of the footer magic reached by reading blocks from `pos` (C40), or None."""
    while True:
        if a[pos : pos + 6] in HEADER_FOR:
            return pos
        try:
            b = read_block(a, pos)
        except Invalid:
            return None
        pos = b.end


def decoded_previous_offset(a, b):
    """previous_metadata_offset of the metadata block `b`, or None where it can't be parsed."""
    try:
        if b.type & ~3 in (0x10, 0x14):
            data = metadata_decoded(a, b, strict=False)
            return Cur(data).leb()
    except Failure:
        return None
    return None


def trim_located(a):
    """C46: the archive that `a` (a header to a footer) holds, cut where an uncommitted footer ends it."""
    ft = footer_at_end(a)
    if ft is None:
        return a
    f, _, mbo = ft
    if mbo == 0:
        return a
    fstart = f + 8
    if fstart - mbo < 6:
        return a
    try:
        last = read_block(a, fstart - mbo)
    except Invalid:
        return a
    if not is_metadata_type(last.type):
        return a
    chain = [last]
    m = last
    while True:
        prev = decoded_previous_offset(a, m)
        if prev is None or prev > m.start:
            break
        try:
            pb = read_block(a, m.start - prev)
        except Invalid:
            break
        if not is_metadata_type(pb.type):
            break
        chain.insert(0, pb)
        m = pb
    magic = a[f : f + 6]
    for m in chain:
        e = m.end
        while True:
            try:
                sp = read_block(a, e)
            except Invalid:
                break
            if sp.type > 3:
                break
            e = sp.end
        if e != f and a[e : e + 6] == magic and e + 8 <= len(a):
            n = u16(a, e + 6)
            if e + n + 10 <= f:
                return a[: e + n + 10]
    return a


def locate_archive(file, _inner=False):
    """The archive in `file` (spec, "Locating an archive"), or a failure."""
    if not _inner and (file.startswith(ENCRYPTED_HEADER_MAGIC) or file.startswith(ENCRYPTED_MIRRORED_HEADER_MAGIC)):
        return file  # C37
    back = None
    ft = footer_at_end(file)
    if ft is not None:
        f, s, _ = ft
        h = f - s - 6
        if h >= 0 and HEADER_FOR[file[f : f + 6]] == file[h : h + 6]:
            back = h  # C38
    if file[:6] in FOOTER_FOR:
        if back == 0:
            return trim_located(file)  # C39
        e = read_blocks_forward(file, 6)  # C40
        need(e is not None, "no footer found by reading the blocks", "C40")
        need(FOOTER_FOR[file[:6]] == file[e : e + 6], "the footer doesn't match the header", "C40")
        need(e + 8 <= len(file), "the archive's footer is truncated", "C41")
        n = u16(file, e + 6)
        need(len(file) >= e + n + 10, "the archive's footer is truncated", "C41")
        return file[: e + n + 10]
    if back is not None:
        return trim_located(file[back:])  # C42
    if not _inner:
        c = has_pe_certificate_table(file)  # C43, C44
        if c is not None:
            z = 0
            while z < 7 and z < c and file[c - 1 - z] == 0:
                z += 1
            for k in range(z + 1):
                part = file[: c - k]
                ft = footer_at_end(part)
                if ft is None:
                    continue
                f, s, _ = ft
                h = f - s - 6
                if h >= 0 and HEADER_FOR[part[f : f + 6]] == part[h : h + 6]:
                    # step 2 found it; step 4: trimming what starts there
                    return trim_located(part[h:])
    raise Invalid("no archive found in the file", "C45")


# --- Blocks (spec, "Block"): the generic structure, the types of the specification


class Block:
    """A block as read from the generic structure: its bytes, not yet its data."""

    __slots__ = ("type", "start", "dstart", "dend", "end", "size", "kind", "seg", "info", "decoded", "index", "ordinal",
                 "dict_index", "outputs", "nout", "state", "work", "basis", "checksummed")

    def __repr__(self):
        return f"Block({self.type:#x} @{self.start} {self.kind})"


def read_block(a, pos):
    """The block at `pos` by the generic structure (C1 to C3, C8 to C12)."""
    c = Cur(a, pos)
    t = c.leb("a block type")
    need(c.pos - pos == len(leb_encode(t)), "a block type not in its shortest encoding", "C3")
    need(t not in BLOCK_LIKE, f"a block of the type of {BLOCK_LIKE.get(t)}", "C8")
    width = 1 << (t % 4)
    size = c.u(width, "a block size")
    b = Block()
    b.type, b.start, b.dstart, b.size = t, pos, c.pos, size
    need(size <= c.left(), f"a block of {size} bytes, {c.left()} left", "C1")
    c.pos += size
    b.dend = c.pos
    if (c.pos - pos) % 2:
        need(c.left() >= 1, "the padding of a block is missing", "C2")
        c.pos += 1
    b.end = c.pos
    b.seg = b.decoded = b.index = b.ordinal = b.dict_index = b.outputs = b.nout = b.state = None
    b.kind, b.info = classify(t)
    return b


def is_metadata_type(t):
    return t in (0x10, 0x11, 0x12, 0x14, 0x15, 0x16)


def classify(t):
    """(kind, parameters) of a block type: the kinds of "Block kinds", `ignored` for a non-critical
    type, `reserved` for a critical type not defined (S47)."""
    if t <= 3:
        return "spacer", None
    if t == 4:
        return "sizehint", None
    if t in (0x10, 0x11, 0x12, 0x14, 0x15, 0x16):
        return "metadata", {"zstd": t >= 0x14}
    if 0x20 <= t <= 0x37:
        kk, c = (t - 0x20) >> 3, (t >> 2) & 1
        return "leaf", {"zstd": kk >= 1, "dict": kk == 2, "checksum": bool(c)}
    if t in (0x40, 0x41, 0x42, 0x44, 0x45, 0x46, 0x48, 0x49, 0x4A):
        kk = (t - 0x40) >> 2
        return "nonleaf", {"zstd": kk >= 1, "dict": kk == 2}
    if t == 0x68:
        return "pointer", None
    if t in (0x51, 0x52, 0x54, 0x55, 0x56):
        return "dictionary", {"tables": t >= 0x54}
    if t == 0x50:
        return "shorthand-dictionary", None
    if t in (0x58, 0x59, 0x5A, 0x5C, 0x5D, 0x5E):
        return "import", {"external": t >= 0x5C}
    if t in (0x61, 0x62):
        return "module", None
    if t == 0x60:
        return "shorthand-module", None
    if t in (0x64, 0x65, 0x66):
        return "resource", None
    if t in (0x70, 0x71, 0x72, 0x74, 0x75, 0x76):
        return "formula", {"dict": t >= 0x74}
    # the leading digit of the type's hexadecimal digits, at least two
    lead = int(f"{t:02X}"[0], 16)
    return ("reserved" if lead <= 9 else "ignored"), None


MIRROR_RANGE = range(0xC00, 0xCA0)


class Footer:
    __slots__ = ("pos", "size_hint", "backward")


def parse_container(a, encrypted=False):
    """The blocks and the footer of the unencrypted archive `a` as a whole (S47: the data of the
    blocks not parsed): (overlay, blocks, footer)."""
    need(len(a) >= 6 and a[:6] in FOOTER_FOR, "the header magic is neither the archive's nor the overlay's", "C29")
    overlay = a[:6] == OVERLAY_HEADER_MAGIC
    pos, blocks = 6, []
    while True:
        magic = a[pos : pos + 6]
        if magic in HEADER_FOR:
            break
        need(pos < len(a), "no footer", "C30")
        b = read_block(a, pos)
        blocks.append(b)
        pos = b.end
    need(magic == FOOTER_FOR[a[:6]], "the footer magic doesn't match the header magic", "C33")
    ft = Footer()
    ft.pos = pos
    need(len(a) >= pos + 10, "the footer is truncated", "C30")
    fsize = u16(a, pos + 6)
    c = Cur(a, pos + 8, len(a))
    need(fsize <= c.left(), "the footer is truncated", "C30")
    c.end = pos + 8 + fsize
    ft.size_hint = c.leb("size_hint")
    ft.backward = c.leb("metadata_backward_offset")
    need(c.left() == 0, "the footer size isn't that of its fields", "C30")
    need(len(a) == c.pos + 2, "bytes after the footer, or its copy of the size is missing", "C32")
    need(u16(a, c.pos) == fsize, "footer_size_copy differs from footer_size", "C32")
    need(ft.size_hint == pos - 6, f"size_hint {ft.size_hint} isn't the archive's size {pos - 6}", "C31")
    for i, b in enumerate(blocks):
        if b.type == 4:
            need(i == 0, "a size hint block that is not the first block", "C27")
            need(b.size > 0, "an empty size hint block", "C26")
            d = Cur(a, b.dstart, b.dend)
            v = d.leb("size_hint")
            need(v != 0, "a size hint of 0", "C26")
            need(d.left() == 0, "bytes after the size hint of a size hint block", "C26")
            need(v == ft.size_hint, "the size hint block differs from the footer's", "C28")
    if encrypted:
        need(blocks and blocks[0].type == 4, "an encrypted archive without a size hint block", "E12")
    return overlay, blocks, ft


# --- The shared external structure (spec, "Shared external structure"), decoded


def decode_shared(a, start, end, zst, checksum, dictionary, what, limit=None, strict=True):
    """The decoded data of the shared external structure a[start:end] (compressed if `zst`, with a
    checksum if `checksum`, decoded with `dictionary`, a Dictionary or None), at most `limit`
    bytes long (S79, D39)."""
    csum = 8 if checksum else 0
    if not zst:
        need(end - start >= csum, f"{what}: no room for the checksum", "C16")
        data = bytes(a[start : end - csum])
        original = len(data)
        if limit is not None:
            need(original <= limit, f"{what}: {original} bytes of data, more than {limit}", "S79")
    else:
        c = Cur(a, start, end)
        delta = c.leb(f"{what}: original_size_delta")
        shrink = c.leb(f"{what}: original_size_shrink") if delta == 0 else 0
        wd = c.u(1, f"{what}: compression_params")
        dstart, dend = c.pos, end - csum
        need(dend >= dstart, f"{what}: no room for the checksum", "C16")
        csize = dend - dstart
        if delta:
            original = csize + delta
        else:
            need(shrink <= csize, f"{what}: original_size_shrink {shrink} over the compressed size {csize}", "C15")
            original = csize - shrink
        if limit is not None:
            need(original <= limit, f"{what}: {original} bytes of data, more than {limit}", "S79")
        data = decode_zstd(bytes(a[dstart:dend]), wd, dictionary, original, what)
    if checksum:
        need(xxh64(data) == int.from_bytes(a[end - 8 : end], "little") or not strict, f"{what}: checksum differs", "D16")
    return data


WINDOWS = None  # a list collecting (what, Window_Size) of every Zstandard structure decoded, for a compressor's checks


def decode_zstd(blocks, wd, dictionary, original, what):
    if WINDOWS is not None:
        WINDOWS.append((what, window_size(wd)))
    zstd_walk(blocks, wd)
    if window_size(wd) > 1 << 31:
        raise Resource(f"{what}: a Zstandard window of {window_size(wd)} bytes", "C18")
    frame = zstd_frame(blocks, wd, dictionary.dict_id if dictionary else 0)
    out, eof = zstd_decompress(frame, dictionary.zdict if dictionary else None, original)
    need(eof and len(out) == original, f"{what}: Zstandard data of {len(out)} bytes, not the {original} stated", "D15")
    return out


def metadata_decoded(a, b, strict=True):
    """The decoded data of the metadata block `b`."""
    zst = b.type >= 0x14
    return decode_shared(a, b.dstart, b.dend, zst, True, None, "a metadata block", MAX_STORED, strict)


# --- Extensible metadata (spec, "Extensible metadata"; optional-metadata.bs for the keys it registers)

EXT_KEYS = {-1: "archive-comment", -5: "archive-label"}  # registered for aqr-ext-metadata
CORE_EXT_KEYS = (-2, -3, -4)
ENTRY_KEYS = {-1, -2, -3, -4, -5, -6, -10, -60, -61, -70, -71, -72, -73, -74, -80, -100}  # registered
WIN_ATTR_BITS = 0x1 | 0x2 | 0x4 | 0x20 | 0x100 | 0x2000
MAC_FLAG_BITS = 0x1 | 0x2 | 0x4 | 0x8 | 0x8000 | 0x10000 | 0x20000 | 0x40000 | 0x100000
TIME_TAGS = (100, 121, 122, 123, 124, 125, 126)


def is_uint(v):
    return type(v) is int and v >= 0


def is_int(v):
    return type(v) is int


def aqr_time_ok(v):
    """The shape of an `aqr-time` (A22 to A28)."""

    def base(x, local_ok=True):
        if is_int(x):
            return True
        return isinstance(x, Tag) and x.tag in TIME_TAGS and is_int(x.value)

    def instant(x):
        return is_int(x) or (isinstance(x, Tag) and x.tag in TIME_TAGS[1:] and is_int(x.value))

    def etime(x):
        return isinstance(x, Tag) and x.tag == 1001 and isinstance(x.value, Map)

    if base(v) or etime(v):
        return True
    if isinstance(v, list) and len(v) == 1:
        x = v[0]
        if base(x):
            return True
        if etime(x):
            m = x.value
            return not any(k in m for k in (-10, 10)) and all(m.get(k, 0) == 0 for k in (-1, -13, 13))
        return False
    if isinstance(v, list) and len(v) == 2:
        return instant(v[0]) and is_int(v[1]) and -48 <= v[1] <= 56
    return False


def check_entry_extra(e, what):
    """A map matching `aqr-entry-extra` (A6 to A19, A39, A42 to A46, A54), or an Invalid."""
    need(isinstance(e, Map), f"{what} is not a map", "A6")
    for k, v in e.items:
        if isinstance(k, str):
            continue
        need(is_int(k) and (k in (-7, -9, -50) or k in ENTRY_KEYS), f"{what}: the key {k!r} is not a key of an entry extra", "A1")
        if k == -7:
            need(is_int(v), "link-group is not an integer", "A10")
        elif k == -9:
            need(is_uint(v), "remaining-size is not an unsigned integer", "A54")
        elif k == -50:
            need(isinstance(v, Map), "forks is not a map", "A12")
            for name, f in v.items:
                need(aqr_name_ok(name), "a fork name that isn't a non-empty aqr-text", "S1")
                need(isinstance(f, list) and len(f) == 3 and all(is_uint(x) for x in f),
                     "a fork that isn't [offset, output, size] of unsigned integers", "A12")
        elif k in (-1, -2, -3, -4, -5):
            need(aqr_time_ok(v), f"the time {k} is not an aqr-time", "A9")
        elif k in (-6, -73, -74):
            need(aqr_text_ok(v), f"the member {k} is not an aqr-text", "A5" if k == -6 else "A17")
        elif k == -10:
            need(isinstance(v, Map), "xattrs is not a map", "A11")
            for name, x in v.items:
                need(aqr_name_ok(name) and isinstance(x, bytes), "xattrs maps non-empty names to byte strings",
                     "A39" if aqr_text_ok(name) else "A11")
        elif k == -60:
            need(is_int(v) and v in (0, 1, 2), "win-link-type is not 0, 1 or 2", "A13")
        elif k == -61:
            need(is_uint(v), "win-attrs is not an unsigned integer", "A14")
            need(not v & ~WIN_ATTR_BITS, "win-attrs has a bit not allowed", "A43")
        elif k == -70:
            need(is_uint(v) and v <= 4095, "unix-mode is not an unsigned integer up to 4095", "A15")
        elif k in (-71, -72):
            need(is_uint(v), "unix-uid and unix-gid are unsigned integers", "A16")
        elif k == -80:
            need(is_uint(v), "mac-flags is not an unsigned integer", "A18")
            need(not v & ~MAC_FLAG_BITS, "mac-flags has a bit not allowed", "A46")
        elif k == -100:
            need(isinstance(v, Map), "zip-extras is not a map", "A19")
            for zk, zv in v.items:
                need(is_int(zk) and -65536 <= zk <= 65535 and isinstance(zv, bytes) and len(zv) <= 65531,
                     "zip-extras maps header IDs to byte strings of at most 65531 bytes", "A19")


def check_ext_metadata(m, nentries):
    """The extensible metadata `m` matched against `aqr-ext-metadata`; the entry extras, the
    members for the archive's extra."""
    need(isinstance(m, Map), "the extensible metadata is not a map", "A1")
    extras, top = [], []
    for k, v in m.items:
        if isinstance(k, str):
            top.append((k, v))
            continue
        need(is_int(k) and (k in CORE_EXT_KEYS or k in EXT_KEYS), f"the key {k!r} is not a key of the extensible metadata", "A1")
        if k == -2:
            need(isinstance(v, list), "entry-extras is not an array", "A6")
            need(len(v) <= nentries + 1, "entry-extras has more elements than the entries", "S69")
            for i, e in enumerate(v):
                if e is not None:
                    check_entry_extra(e, f"entry-extras[{i}]")
            extras = v
        elif k == -3:
            if v is not True:
                need(isinstance(v, Map) and all(is_int(x) and x in (0, 1) for x in v.keys()) and
                     all(is_uint(x) for _, x in v.items), "segment-status is neither true nor a count of files and bytes", "A7")
        elif k == -4:
            need(isinstance(v, Map), "journal is not a map", "A8")
            for jk, jv in v.items:
                need(is_uint(jk) and aqr_text_ok(jv), "journal maps a time to an aqr-text", "A8")
        elif k in (-1, -5):
            need(aqr_text_ok(v), "an archive comment or label is not an aqr-text", "A5")
            top.append((k, v))
    return extras, top


# --- Formulas (spec, "Formula data")

OPS = {0x00: "Nop", 0x01: "Literal", 0x02: "ModuleBytes", 0x03: "ResourceBytes", 0x0E: "Drop", 0x0F: "Swap",
       0x10: "Slice", 0x12: "Concatenate", 0x13: "Pack", 0x14: "Split", 0x15: "Patch", 0x16: "Apply", 0x20: "Checksum"}


class Formula:
    def __init__(self, data):
        c = Cur(data)
        n = c.leb("num_blocks")
        need(n <= c.left(), "num_blocks over the data", "F9")
        self.deltas = [c.leb("block_ordinal_deltas") for _ in range(n)]
        n = c.leb("num_resources")
        need(n <= c.left(), "num_resources over the data", "F9")
        self.resources = [c.leb("resource_indices") for _ in range(n)]
        n = c.leb("num_modules")
        need(n <= c.left(), "num_modules over the data", "F9")
        self.modules = [c.leb("module_indices") for _ in range(n)]
        self.insns = []
        while c.left():
            self.insns.append(self.read_insn(c))
        self.ordinals = []
        o = None
        for d in self.deltas:
            o = d if o is None else o + d + 1
            self.ordinals.append(o)

    @staticmethod
    def read_insn(c):
        op = c.take(1)[0]
        if op == 0x11:
            raise Invalid("a formula with the reserved opcode 11", "F14")
        need(op in OPS, f"the opcode {op:02X} is not defined", "F13")
        name = OPS[op]
        if name == "Literal":
            n = c.leb("literal_size")
            return (name, c.take(n, "literal_data"))
        if name in ("ModuleBytes", "ResourceBytes"):
            return (name, c.leb(), c.leb())
        if name in ("Swap", "Concatenate", "Pack", "Patch"):
            return (name, c.leb())
        if name == "Slice":
            return (name, c.leb(), c.leb(), c.leb())
        if name == "Split":
            n = c.leb("split_count")
            need(n <= c.left(), "split_count over the data", "F37")
            return (name, [c.leb("split_sizes") for _ in range(n)])
        if name == "Checksum":
            return (name, c.u(8, "checksum_value"))
        if name == "Apply":
            module = c.leb()
            n = c.leb()
            need(n <= c.left(), "apply_num_resources over the data", "F31")
            res = [c.leb() for _ in range(n)]
            n = c.leb()
            params = c.take(n, "apply_params")
            memory = c.leb()
            n = c.leb()
            need(n <= c.left(), "apply_num_task_limits over the data", "F33")
            limits = [c.leb() for _ in range(n)]
            ninputs = c.leb()
            n = c.leb()
            need(n <= c.left(), "apply_num_outputs over the data", "F32")
            sizes = [c.leb() for _ in range(n)]
            return (name, module, res, params, memory, limits, ninputs, sizes)
        return (name,)  # Nop, Drop


class Item:
    """A byte sequence: its length, and its bytes (None where a module computes them)."""

    __slots__ = ("n", "data", "src")

    def __init__(self, n, data=None, src=None):
        self.n, self.data, self.src = n, data, src

    @classmethod
    def of(cls, data, src=None):
        return cls(len(data), bytes(data), src)

    def value(self):
        return self.data if self.data is not None else unknown(self.n)


def patch_apply(source, patch, size):
    """The Patch instruction (F40 to F46): `patch` decompressed with `source` as a raw content dictionary."""
    zstd_walk(patch, 7 << 3)
    total = len(source.data if source is not None and source.data is not None else b"") + size
    wd = max(17 - 10, total.bit_length() - 10) << 3
    if wd >> 3 > 21:
        raise Resource("a patch needing a window past 2 GiB")
    if source is None or source.data is None:
        return None
    src = source.data
    if not src:
        zd = None
    else:
        # libzstd takes no raw content dictionary of less than 8 bytes: zeros before it only lose the
        # check of a match reaching before the source (F45)
        zd = zstd.ZstdDict(src.rjust(8, b"\0"), is_raw=True)
    out, eof = zstd_decompress(zstd_frame(patch, wd), zd, size)
    need(eof and len(out) == size, f"the patch makes {len(out)} bytes, not the {size} stated", "F46")
    return out


# --- The archive value: nodes (spec, "Archive values")


class Node:
    """A node of the archive value: kind `dir`, `file`, `link`, `special`, `unknown`, or `tomb`."""

    __slots__ = ("kind", "children", "content", "target", "extra", "forks", "group", "skind", "device", "data")

    def __init__(self, kind):
        self.kind = kind
        self.children = {} if kind == "dir" else None
        self.content = self.target = self.extra = self.group = self.skind = self.device = self.data = None
        self.forks = Map()


def name_key(t):
    return t  # (encoding, bytes)


def to_value(node):
    """The node as the notation of case.cddl has it."""
    items = []
    if node.kind == "dir":
        # (an explicit stack: a tree is up to 1024 directories deep, with the paths of entries deeper still)
        items.append(("children", Map((text_value(n), to_value(c)) for n, c in node.children.items())))
    elif node.kind == "file":
        items.append(("content", node.content))
        if node.group is not None:
            items.append(("link_group", node.group))
    elif node.kind == "link":
        items.append(("target", text_value(node.target)))
    elif node.kind == "special":
        items.append(("kind", node.skind))
        items.append(("device", list(node.device) if node.device is not None else None))
    else:
        items.append(("kind", node.skind))
        items.append(("data", node.data))
    if node.extra is not None:
        items.append(("extra", node.extra))
    if len(node.forks):
        items.append(("forks", node.forks))
    return Map(items)


def from_value(v):
    """A node of an archive value `v` given as a base, in the notation of case.cddl."""
    if "children" in v:
        n = Node("dir")
        for k, c in v["children"].items:
            n.children[name_of(k)] = from_value(c)
    elif "content" in v:
        n = Node("file")
        n.content = v["content"]
        n.group = v.get("link_group")
    elif "target" in v:
        n = Node("link")
        n.target = name_of(v["target"])
    elif isinstance(v.get("kind"), str):
        n = Node("special")
        n.skind = v["kind"]
        dev = v.get("device")
        n.device = tuple(dev) if dev is not None else None
    else:
        n = Node("unknown")
        n.skind, n.data = v.get("kind"), v.get("data")
    n.extra = v.get("extra")
    if n.extra is not None and not isinstance(n.extra, Map):
        n.extra = Map(n.extra.items()) if hasattr(n.extra, "items") else n.extra
    n.forks = Map(v.get("forks", Map()).items)
    return n


def name_of(k):
    """(encoding, bytes) of a name of an archive value."""
    if isinstance(k, str):
        return ("wtf-8", k.encode("utf-8"))
    if isinstance(k, Tag):
        return ("wtf-8", k.value)
    return ("raw", k)


class Seg:
    def __init__(self, index, blocks, meta):
        self.index, self.blocks, self.meta = index, blocks, meta
        self.items = []
        self.item_before = {}
        self.dicts, self.mods, self.ress = [], [], []
        self.by_start = {b.start: b for b in blocks}
        self.imports = set()
        self.pointers = set()
        self.nodes_done = False


def merge_dirs(earlier, later):
    """Merges the directory `later` into `earlier` (S73 to S76)."""
    stack = [(earlier, later)]
    while stack:
        e, l = stack.pop()
        for name, node in l.children.items():
            existing = e.children.get(name)
            if node.kind == "tomb":
                e.children.pop(name, None)
            elif node.kind == "dir":
                if existing is None or existing.kind != "dir":
                    existing = Node("dir")
                    e.children[name] = existing
                if node.extra is not None:
                    existing.extra, existing.forks = node.extra, node.forks
                stack.append((existing, node))
            else:
                e.children[name] = node
        # (the extra of the directories merged is set by the caller where the node is a child)
    return earlier


# --- Interpreting an archive (spec, "Interpreting an archive")


class Interp:
    def __init__(self, a, overlay, blocks, footer, base, encrypted):
        self.a, self.overlay, self.blocks, self.footer = a, overlay, blocks, footer
        self.given_base = base
        self.encrypted = encrypted
        self.unchecked = set()
        self.compressor = False
        self.nobase = overlay and base is None
        self.segs = []

    # -- the blocks

    def unsupported_scan(self):
        for b in self.blocks:
            if b.kind == "reserved":
                raise Unsupported(f"the critical block type {b.type:#x} is not defined", "S47")
            if b.kind in ("shorthand-dictionary", "shorthand-module") and b.size == 32 and self.known(b) is None:
                raise Unsupported(f"a shorthand block (type {b.type:#x}) naming what is not known", "S22")

    def known(self, b):
        """What shorthand block `b` names (S78): a dictionary (whether it has entropy tables, its
        decoded data) or a wasm_module, of the registry of its kind (S24); None if not known."""
        kind = "dictionaries" if b.kind == "shorthand-dictionary" else "modules"
        return REGISTRY[kind].get(bytes(self.a[b.dstart : b.dend]))

    def segments(self):
        """The segments of the blocks (S11, S12), and the footer's backward offset (S57)."""
        cur, segs, last = [], [], None
        for b in self.blocks:
            if b.kind in ("spacer", "sizehint", "ignored"):
                continue
            if b.kind == "metadata":
                segs.append(Seg(len(segs), cur, b))
                cur = []
            else:
                need(b.kind not in ("shorthand-dictionary", "shorthand-module") or b.size == 32,
                     "a shorthand block whose size is not 32", "S20")
                cur.append(b)
        if segs:
            need(not cur, "a content block after the last metadata block", "S11")
            last = segs[-1].meta
            need(self.footer.backward == self.footer.pos + 8 - last.start,
                 "metadata_backward_offset doesn't point to the last metadata block", "S57")
        else:
            need(self.footer.backward == 0, "metadata_backward_offset is not 0 where there is no metadata block", "C35")
            segs = [Seg(0, cur, None)]
        self.segs = segs
        for s in segs:
            for i, b in enumerate(s.blocks):
                b.seg, b.index = s, i

    def block_at(self, seg, rel, what, req):
        """The content block of `seg` that starts `rel` bytes before its metadata block (S28, S29)."""
        need(rel != 0, f"{what}: a relative offset of 0", "S28")
        need(rel % 2 == 0, f"{what}: an odd relative offset {rel}", "S29")
        pos = seg.meta.start - rel
        b = seg.by_start.get(pos)
        need(b is not None, f"{what}: no content block of the segment {rel} bytes before the metadata block", req)
        return b

    # -- decoding blocks

    def dictionary_of(self, b):
        if b.decoded is None and b.kind == "shorthand-dictionary":
            tables, d = self.known(b)
            b.decoded = Dictionary(d, tables)
        if b.decoded is None:
            d = decode_shared(self.a, b.dstart, b.dend, True, True, None, "a dictionary block", MAX_STORED)
            b.decoded = Dictionary(d, b.info["tables"])
        return b.decoded

    def use_dictionary(self, seg, idx, user, what):
        need(idx < len(seg.dicts), f"{what}: dictionary_index {idx} of {len(seg.dicts)} dictionary blocks", "D19")
        d = seg.dicts[idx]
        need(d.start < user.start, f"{what}: the dictionary block comes after the block using it", "S15")
        return self.dictionary_of(d)

    def data_content(self, seg, b):
        """The stored content of the leaf or non-leaf data block `b`."""
        if b.decoded is None:
            p, leaf = b.info, b.kind == "leaf"
            c = Cur(self.a, b.dstart, b.dend)
            dictionary = None
            if p["dict"]:
                b.dict_index = c.leb("dictionary_index")
                dictionary = self.use_dictionary(seg, b.dict_index, b, "a data block")
            b.decoded = decode_shared(self.a, c.pos, b.dend, p["zstd"], p["checksum"] if leaf else True, dictionary,
                                      "a data block", None if leaf else MAX_STORED)
        return b.decoded

    def module_form(self, b):
        """The wasm_module of a module block (M2 to M4, M9 to M11), or the one a shorthand block names."""
        if b.decoded is None and b.kind == "shorthand-module":
            b.decoded = self.known(b)
        if b.decoded is None:
            d = decode_shared(self.a, b.dstart, b.dend, True, True, None, "a module block", MAX_STORED)
            need(d[:1] in (b"\x00", b"\x0d"), "a module block that is neither the stored nor the split form", "M4")
            if d[0] == 0:
                b.decoded = d
            else:
                c = Cur(d, 1)
                lengths = [c.leb("lengths") for _ in range(13)]
                payload = d[c.pos :]
                need(sum(lengths) <= len(payload), "the lengths of a split module exceed its payload", "M11")
                streams, at = [], 0
                for n in lengths:
                    streams.append(payload[at : at + n])
                    at += n
                streams.append(payload[at:])
                try:
                    b.decoded = wasmsplit.join(streams)
                except (wasmsplit.SplitError, IndexError, ValueError) as e:
                    raise Invalid(f"a split module doesn't join: {e}", "M19")
        return b.decoded

    def resource_content(self, b):
        if b.decoded is None:
            b.decoded = decode_shared(self.a, b.dstart, b.dend, True, True, None, "a resource block", MAX_STORED)
        return b.decoded

    # -- imports

    def read_imports(self, seg, b):
        d = decode_shared(self.a, b.dstart, b.dend, True, True, None, "an import block", MAX_STORED)
        c = Cur(d)
        n = c.leb("num_imports")
        need(n != 0, "an import block of no imports", "O3")
        need(n <= c.left(), "num_imports over the data", "O24")
        out = []
        for _ in range(n):
            i = d.find(0, c.pos)
            need(i >= 0, "an import path without its sentinel", "O24")
            path = d[c.pos : i]
            c.pos = i + 1
            off, size = c.leb("import_offset"), c.leb("import_size")
            out.append((path, off, size, c.take(32, "import_checksum")))
        need(c.left() == 0, "bytes after the imports of an import block", "O24")
        return out

    def given(self, names):
        """Whether the path `names` is given by a segment before the one being processed: one whose
        result has a node there, or a node other than a directory at an ancestor."""
        for top in self.given_tops:
            node = top
            for k, name in enumerate(names):
                node = node.children.get(name)
                if node is None:
                    break
                if k + 1 < len(names) and node.kind != "dir":
                    return True
            else:
                return True
        return False

    def resolve_import(self, external, path, off, size, checksum):
        """The imported content of an import (O9 to O14, O26 to O29) as an Item."""
        names = [decode_name(comp, "an import path component") for comp in path.split(b"/")] if path else []
        given = self.given(names)
        if not external:
            need(given, f"the internal import {path!r} of a path no preceding segment gave", "O26")
        else:
            need(not given, f"the external import {path!r} of a path a preceding segment gave", "O27")
        # (O28, O29: only an external import of a path no segment gave depends on the base)
        fail = BaseFailure if external else Invalid
        if self.nobase:
            return Item(size, None)
        node = self.base_root if external else self.preceding
        for name in names:
            if node.kind != "dir" or name not in node.children:
                raise fail(f"the import path {path!r} has no node there", "O10")
            node = node.children[name]
        if node.kind != "file":
            raise fail(f"the import path {path!r} is not a file", "O12")
        content = node.content
        total = content.value if False else (content.value if is_unknown(content) else len(content))
        if off + size > total:
            raise fail(f"the import range {off}+{size} is past the end of the file ({total})", "O13")
        if is_unknown(content):
            self.unchecked.add("modules")
            return Item(size, None)
        part = content[off : off + size]
        if hashlib.new("sha512_256", part).digest() != checksum:
            raise fail(f"the import {path!r} differs from its checksum", "O14")
        return Item.of(part)

    # -- a segment

    def process(self, seg):
        """Decodes and checks the blocks of a segment and returns its root directory (or the single file)."""
        a, m = self.a, seg.meta
        for b in seg.blocks:
            k = b.kind
            if k in ("dictionary", "shorthand-dictionary"):
                seg.dicts.append(b)
            elif k in ("module", "shorthand-module"):
                seg.mods.append(b)
            elif k == "resource":
                seg.ress.append(b)
        meta = self.read_metadata(seg) if m is not None else None
        seg.metaobj = meta
        seg.top = meta.top if meta is not None else []
        for b in seg.dicts:
            self.dictionary_of(b)
        for b in seg.mods:
            self.module_form(b)
        for b in seg.ress:
            self.resource_content(b)
        self.read_items(seg)
        for b in seg.blocks:
            if b.kind == "formula":
                self.read_formula(seg, b)
        if meta is None:
            return self.single_file(seg)
        return self.build(seg, meta)

    def read_items(self, seg):
        for b in seg.blocks:
            seg.item_before[b.index] = len(seg.items)
            if b.kind == "nonleaf":
                b.ordinal = len(seg.items)
                seg.items.append(Item.of(self.data_content(seg, b), b))
            elif b.kind == "pointer":
                b.ordinal = len(seg.items)
                seg.items.append(self.resolve_pointer(seg, b))
            elif b.kind == "import":
                b.ordinal = len(seg.items)
                p = b.info
                need(not (p["external"] and not self.overlay), "an external import block in an archive that isn't an overlay", "O2")
                for path, off, size, ck in self.read_imports(seg, b):
                    key = (p["external"], path, off, size)
                    need(key not in seg.imports, f"the import of {path!r} at {off}+{size} is repeated", "O25")
                    seg.imports.add(key)
                    item = self.resolve_import(p["external"], path, off, size, ck)
                    item.src = b
                    seg.items.append(item)
            else:
                continue

    def resolve_pointer(self, seg, b):
        c = Cur(self.a, b.dstart, b.dend)
        pseg, ordinal, size = c.leb("pointer_segment"), c.leb("pointer_ordinal"), c.leb("pointer_size")
        checksum = c.u(8, "pointer_checksum")
        need(c.left() == 0, "bytes after the fields of a data pointer block", "D24")
        need(pseg < seg.index, f"pointer_segment {pseg} but {seg.index} segments before", "D27")
        target = self.segs[seg.index - 1 - pseg]
        need((pseg, ordinal) not in seg.pointers, "two data pointer blocks pointing to the same item", "D37")
        seg.pointers.add((pseg, ordinal))
        need(ordinal < len(target.items), f"pointer_ordinal {ordinal} but {len(target.items)} items there", "D28")
        item = target.items[ordinal]
        need(item.src is not None and item.src.kind == "nonleaf", "a data pointer block pointing to a block that isn't a data block", "D29")
        need(item.n == size, f"pointer_size {size} but the content has {item.n} bytes", "D38")
        need(xxh64(item.data) == checksum, "the checksum of a data pointer block differs from its content's", "D32")
        return Item(item.n, item.data, b)

    # -- the metadata block

    def read_metadata(self, seg):
        m, a = seg.meta, self.a
        data = metadata_decoded(a, m)
        c = Cur(data)
        meta = Meta()
        prev = c.leb("previous_metadata_offset")
        want = m.start - self.segs[seg.index - 1].meta.start if seg.index else m.start - 6 + 1
        need(prev == want, f"previous_metadata_offset is {prev}, not {want}", "S30" if not seg.index else "S57")
        nmod, nres, ndict = c.leb("num_modules"), c.leb("num_resources"), c.leb("num_dictionaries")
        ndir, nfile, nspec = c.leb("num_directories"), c.leb("num_files"), c.leb("num_specials")
        esize, xsize = c.leb("entries_size"), c.leb("extensible_metadata_size")
        n = ndir + nfile + nspec
        meta.ndir, meta.nfile, meta.nspec, meta.n = ndir, nfile, nspec, n
        w = u_width(prev)

        def ulist(count, width, what):
            need(count * width <= c.left(), f"{what}: {count} fields of {width} bytes, {c.left()} bytes left", "S31")
            return [c.u(width, what) for _ in range(count)]

        for name, count, blocks, req in (("module", nmod, seg.mods, "S31"), ("resource", nres, seg.ress, "S32"),
                                         ("dictionary", ndict, seg.dicts, "S33")):
            offsets = ulist(count, w, f"{name}_offsets")
            want = [m.start - x.start for x in blocks]
            need(offsets == want, f"{name}_offsets don't list the {len(blocks)} {name} blocks of the segment in order", req)
        if not seg.index:
            need(n >= 1, "no entry in the first metadata block", "S34")
        need(n <= esize, "more entries than bytes of entries", "S26")
        pw = u_width(ndir)
        meta.parents = ulist(max(n - 1, 0), pw, "entry_parents")
        dw = u_width(ndict)
        meta.params = []
        for _ in range(nfile):
            fd = c.u(dw, "file_dictionary")
            fo = c.u(w, "file_offset")
            fout = c.leb("file_output") if fo & 1 else None
            meta.params.append((fd, fo, fout))
        ew = u_width(esize)
        offsets = ulist(max(n - 1, 0), ew, "entry_offsets")
        estart = c.pos
        eend = estart + esize
        need(eend <= len(data), "entries_size over the data", "S26")
        meta.entries = []
        ec = Cur(data, estart, eend)
        for k in range(1, n + 1):
            need(ec.pos == estart + (offsets[k - 2] if k > 1 else 0),
                 f"entry_offsets[{k - 2}] doesn't agree with the entries", "S40")
            e = [None] * 7  # name, original_size, special_kind, target, major, minor, data
            i = data.find(0, ec.pos, eend)
            need(i >= 0, "an entry name without its sentinel", "S26")
            e[0] = data[ec.pos : i]
            ec.pos = i + 1
            if ndir < k <= ndir + nfile:
                e[1] = ec.leb("original_size")
            elif k > ndir + nfile:
                e[2] = kind = ec.leb("special_kind")
                if kind == 1:
                    i = data.find(0, ec.pos, eend)
                    need(i >= 0, "a link target without its sentinel", "S26")
                    e[3] = data[ec.pos : i]
                    ec.pos = i + 1
                elif kind in (3, 4):
                    e[4], e[5] = ec.leb("device_major"), ec.leb("device_minor")
                elif kind > 4:
                    nxt = estart + offsets[k - 1] if k < n else eend
                    need(ec.pos <= nxt <= eend, "special_data past the entry_offsets", "S39")
                    e[6] = data[ec.pos : nxt]
                    ec.pos = nxt
            meta.entries.append(e)
        need(ec.pos == eend, "entries_size isn't the size of the entries", "S26")
        c.pos = eend
        need(c.left() == xsize, f"extensible_metadata_size is {xsize}, {c.left()} bytes left", "S27")
        ext = cbor_loads(data[c.pos :]) if xsize else Map()
        meta.extras, meta.top = check_ext_metadata(ext, n)
        meta.ext = ext
        return meta

    def entry_extra(self, meta, k):
        return meta.extras[k] if k < len(meta.extras) else None

    def leaf_output(self, seg, blk, out, what):
        """The Item of output `out` of the leaf block `blk` (D20 to D23)."""
        if blk.kind == "leaf":
            need(out == 0, f"{what}: output {out} of a data block", "D21")
            if blk.outputs is None:
                blk.outputs = [Item.of(self.data_content(seg, blk))]
            return blk.outputs[0]
        need(out < blk.nout, f"{what}: output {out} of a formula block of {blk.nout}", "D23")
        return blk.outputs[out]

    def set_extra(self, seg, node, e, used):
        """Sets the extra and forks of `node` from the entry extra `e` (S70 to S72)."""
        if e is None:
            node.extra, node.forks = None, Map()
            return
        node.extra = Map((k, v) for k, v in e.items if not (type(k) is int and k == -50))
        forks = e.get(-50)
        out = []
        if forks is not None:
            for name, (off, output, size) in forks.items:
                blk = self.block_at(seg, off, "a fork", "S71")
                need(blk.kind in ("leaf", "formula"), "a fork referring to a block that isn't a leaf block", "S71")
                used.add(blk.start)
                item = self.leaf_output(seg, blk, output, "a fork")
                need(item.n == size, f"a fork of {item.n} bytes, not the {size} stated", "S72")
                out.append((name, item.value()))
        node.forks = Map(out)

    def build(self, seg, meta):
        d, f, n = meta.ndir, meta.ndir + meta.nfile, meta.n
        seg.filemap = {}
        used = set()
        nodes = [Node("dir")]
        self.set_extra(seg, nodes[0], self.entry_extra(meta, 0), used)
        for k in range(1, n + 1):
            name_f, osize, skind, target, major, minor, sdata = meta.entries[k - 1]
            name = decode_name(name_f)
            parent = 0 if k == 1 else meta.parents[k - 2]
            need(parent <= min(k - 1, d), f"the parent of entry {k} is {parent}", "S36")
            e = self.entry_extra(meta, k)
            if k <= d:
                node = Node("dir")
            elif k <= f:
                fd, fo, fout = meta.params[k - d - 1]
                blk = self.block_at(seg, fo - fo % 2, f"the file_offset of entry {k}", "S58")
                need(blk.kind in ("leaf", "formula"), f"the file_offset of entry {k} doesn't refer to a leaf block", "S58")
                used.add(blk.start)
                if fd == 0:
                    need(not blk.info["dict"], "a file_dictionary of 0 for a block using a dictionary", "S59")
                else:
                    need(fd <= len(seg.dicts), f"file_dictionary {fd} of {len(seg.dicts)} dictionaries", "S60")
                item = self.leaf_output(seg, blk, 0 if fout is None else fout + 1, f"entry {k}")
                seg.filemap[k] = (blk.start, fout)
                if fd:
                    need(blk.info["dict"] and blk.dict_index == fd - 1, "file_dictionary isn't the dictionary of the block", "S60")
                need(item.n == osize, f"entry {k} has original_size {osize} but {item.n} bytes of content", "S61")
                node = Node("file")
                node.content = item.value()
                if e is not None:
                    g = e.get(-7)
                    if g is not None:
                        node.group = [seg.index, g] if g >= 0 else g
            elif skind == 0:
                node = Node("tomb")
                need(e is None, "a tombstone with an entry extra", "S63")
            elif skind == 1:
                node = Node("link")
                node.target = decode_text(target, "a link target")
            elif skind == 2:
                node = Node("special")
                node.skind = "fifo"
            elif skind in (3, 4):
                node = Node("special")
                node.skind = "char-device" if skind == 3 else "block-device"
                node.device = (major, minor)
            else:
                node = Node("unknown")
                node.skind, node.data = skind, sdata
            if node.kind != "tomb":
                self.set_extra(seg, node, e, used)
            children = nodes[parent].children
            need(name not in children, f"the name {name[1]!r} twice in a directory", "S68")
            children[name] = node
            nodes.append(node)
        for b in seg.blocks:
            if b.kind in ("leaf", "formula"):
                need(b.start in used, "a leaf block no file or fork refers to", "S12")
        return nodes[0]

    def single_file(self, seg):
        items = []
        for b in seg.blocks:
            if b.kind == "leaf":
                items.append(self.leaf_output(seg, b, 0, ""))
            elif b.kind == "formula":
                items += b.outputs
        node = Node("file")
        if any(it.data is None for it in items):
            node.content = unknown(sum(it.n for it in items))
        else:
            node.content = b"".join(it.data for it in items)
        return node


class Meta:
    pass


def interp_formula(self, seg, b):
    """Reads and evaluates the formula block `b`: its outputs (F1 to F58)."""
    a = self.a
    c = Cur(a, b.dstart, b.dend)
    dictionary = None
    if b.info["dict"]:
        b.dict_index = c.leb("dictionary_index")
        dictionary = self.use_dictionary(seg, b.dict_index, b, "a formula block")
    num_outputs = c.leb("num_outputs")
    need(num_outputs >= 1, "a formula block of no outputs", "F2")
    data = decode_shared(a, c.pos, b.dend, True, True, dictionary, "formula_data", MAX_STORED)
    F = Formula(data)
    # F3 to F8
    base = seg.item_before[b.index]
    nitems = len(seg.items) - base
    glob_items = []
    for o in F.ordinals:
        need(o < nitems, f"the ordinal {o} of {nitems} non-leaf items after the formula block", "F4")
        glob_items.append(base + o)
    for idx in F.modules:
        need(idx < len(seg.mods), f"module index {idx} of {len(seg.mods)} module blocks", "F5")
        need(seg.mods[idx].start < b.start, "a module block after the formula block", "F7")
    for idx in F.resources:
        need(idx < len(seg.ress), f"resource index {idx} of {len(seg.ress)} resource blocks", "F6")
        need(seg.ress[idx].start < b.start, "a resource block after the formula block", "F8")
    used_items, used_res, used_mod = set(), set(), set()
    covered = set()  # the items an output checksum covers
    stack = []
    work = basis = 0
    slices = {}

    def pop(n):
        need(len(stack) >= n, f"popping {n} items of a stack of {len(stack)}", "F15")
        if n == 0:
            return []
        out = stack[-n:]
        del stack[-n:]
        return out

    for insn in F.insns:
        op = insn[0]
        if op == "Nop":
            pass
        elif op == "Literal":
            stack.append(Item.of(insn[1]))
            work += len(insn[1])
            basis += len(insn[1])
        elif op in ("ModuleBytes", "ResourceBytes"):
            mod = op == "ModuleBytes"
            i, size = insn[1], insn[2]
            lst = F.modules if mod else F.resources
            need(i < len(lst), f"{op} refers to the {'module' if mod else 'resource'} {i} of {len(lst)}", "F18" if mod else "F22")
            blk = (seg.mods if mod else seg.ress)[lst[i]]
            if mod:
                need(blk.kind == "module", "ModuleBytes of a block that stores no module", "F19")
            need(blk.size == size, f"{op} of {size} bytes, the block's data is {blk.size}", "F20" if mod else "F23")
            (used_mod if mod else used_res).add(i)
            stack.append(Item.of(a[blk.dstart : blk.dend]))
            work += size
            basis += size
        elif op == "Drop":
            pop(1)
        elif op == "Swap":
            need(len(stack) > insn[1], f"Swap of depth {insn[1]} on a stack of {len(stack)}", "F25")
            j = len(stack) - 1 - insn[1]
            stack[-1], stack[j] = stack[j], stack[-1]
        elif op == "Slice":
            _, i, start, length = insn
            need(i < len(glob_items), f"Slice of the block {i} of {len(glob_items)}", "F27")
            item = seg.items[glob_items[i]]
            need(start + length <= item.n, f"Slice of [{start}, {start + length}) of {item.n} bytes", "F28")
            used_items.add(i)
            slices.setdefault(glob_items[i], []).append((start, start + length))
            stack.append(Item(length, item.data[start : start + length] if item.data is not None else None))
            work += length
        elif op in ("Concatenate", "Pack"):
            items = pop(insn[1])
            total = sum(x.n for x in items)
            known = all(x.data is not None for x in items)
            if op == "Concatenate":
                data = b"".join(x.data for x in items) if known else None
                n = total
            else:
                n = 8 + 8 * len(items) + total
                data = None
                if known:
                    ends, acc = [], 0
                    for x in items:
                        acc += x.n
                        ends.append(acc)
                    data = struct.pack(f"<{1 + len(items)}Q", len(items), *ends) + b"".join(x.data for x in items)
            stack.append(Item(n, data))
            work += n
        elif op == "Split":
            sizes = insn[1]
            need(len(sizes) >= 1, "a Split of no parts", "F37")
            x = pop(1)[0]
            need(sum(sizes) == x.n, f"the Split sizes add up to {sum(sizes)}, not {x.n}", "F38")
            at = 0
            for sz in sizes:
                stack.append(Item(sz, x.data[at : at + sz] if x.data is not None else None))
                at += sz
            work += x.n
        elif op == "Patch":
            source, patch = pop(2)
            size = insn[1]
            out = None
            if patch.data is not None:
                out = patch_apply(source, patch.data, size)
            else:
                self.unchecked.add("modules")
            stack.append(Item(size, out))
            work += source.n + patch.n + size
        elif op == "Apply":
            _, module, res, params, memory, limits, ninputs, sizes = insn
            need(module < len(F.modules), f"Apply of the module {module} of {len(F.modules)}", "F30")
            need(all(r < len(F.resources) for r in res), "Apply of a resource that the formula doesn't list", "F31")
            need(len(sizes) >= 1, "an Apply with no outputs", "F32")
            inputs = pop(ninputs)
            used_mod.add(module)
            used_res.update(res)
            self.unchecked.add("modules")
            for sz in sizes:
                stack.append(Item(sz, None))
            work += sum(x.n for x in inputs) + sum(sizes)
        elif op == "Checksum":
            need(stack, "a Checksum with an empty stack", "F47")
            top = stack[-1]
            covered.add(id(top))
            if top.data is not None:
                need(xxh64(top.data) == insn[1], "an output checksum differs", "F48")
            else:
                self.unchecked.add("modules")
            work += top.n
    need(len(stack) == num_outputs, f"the formula leaves {len(stack)} outputs, not the {num_outputs} stated", "F49")
    need(len(used_items) == len(glob_items), "a non-leaf item listed in the formula that no Slice takes", "F10")
    need(len(used_res) == len(F.resources), "a resource listed in the formula that no instruction uses", "F11")
    need(len(used_mod) == len(F.modules), "a module listed in the formula that no instruction uses", "F12")
    seg.used.update(glob_items)
    basis += sum(x.n for x in stack)
    for ivs in slices.values():
        ivs.sort()
        end = -1
        for s0, e0 in ivs:
            s0 = max(s0, end)
            if e0 > s0:
                basis += e0 - s0
                end = e0
    limit = 32 * basis + 65536
    if work > limit:
        self.work_failure = Resource(f"the formula work {work} is over 32 times its basis {basis} plus 65536", "F57")
    b.nout = num_outputs
    b.outputs = stack
    b.work, b.basis = work, basis
    b.checksummed = [id(x) in covered for x in stack]


Interp.read_formula = interp_formula


def interp_run(self):
    """The archive value of the archive (S47 to S56): (root node, extra items)."""
    self.unsupported_scan()
    self.segments()
    given = self.given_base
    self.work_failure = None
    if self.overlay and given is not None:
        self.base_root = from_value(given["root"])
        self.root = from_value(given["root"])
        if self.root.kind != "dir":
            self.root = Node("dir")
        extra = {edn.freeze(k): [k, v] for k, v in given.get("extra", Map()).items}
    else:
        self.base_root = Node("dir")
        self.root = Node("dir")
        extra = {}
    for seg in self.segs:
        seg.used = set()
    self.given_tops = []
    if self.segs[0].meta is None:
        self.preceding = self.base_root
        seg = self.segs[0]
        node = self.process(seg)
        self.check_used(seg)
        self.finish()
        return node, []
    for seg in self.segs:
        self.preceding = self.root
        top = self.process(seg)
        self.check_used(seg)
        self.given_tops.append(top)
        merge_dirs(self.root, top)
        if top.extra is not None:
            self.root.extra, self.root.forks = top.extra, top.forks
        for k, v in seg.top:
            extra[edn.freeze(k)] = [k, v]
    self.finish()
    return self.root, list(extra.values())


def interp_check_used(self, seg):
    for i in range(len(seg.items)):
        need(i in seg.used, f"the non-leaf item {i} is referenced by no formula block", "S17")


def interp_finish(self):
    if self.work_failure and not self.compressor:
        raise self.work_failure
    if self.nobase:
        raise BaseFailure("an overlay archive is given no base", "S50")


Interp.run = interp_run
Interp.check_used = interp_check_used
Interp.finish = interp_finish


# --- The encrypted archive (spec, "Encrypted archives")

HEADER_FIELDS = 97
MIRRORED_HEADER = 117
CHUNK = 64 * 1024 + 16


def mirrored_before(m):
    """Whether a mirrored header precedes the encrypted chunk `m` (E8)."""
    k = m + 1
    return k in (2, 4, 8, 16, 32) or (k > 0 and k % 64 == 0)


class Notes:
    """What reading an archive found for the checks on a compressor: the violations, and the facts of the
    encrypted envelope."""

    def __init__(self):
        self.violations = []  # (requirement, strength, reason)
        self.mirrored_headers = []
        self.unchecked = set()
        self.envelope_mirrored = False
        self.sets = {}  # (range_start, range_length, lg_slice_size, parity_count) -> the recovery blocks of the set
        self.encrypted = False
        self.blocks = []  # (start, end, type) of every block

    def violate(self, req, strength, msg):
        self.violations.append((req, strength, msg))


def decrypt_envelope(file, passphrase, notes=None):
    """The payload of an encrypted archive (S41 to S46)."""
    mirrored = file.startswith(ENCRYPTED_MIRRORED_HEADER_MAGIC)
    if notes is not None:
        notes.envelope_mirrored = mirrored
    head = 8 + HEADER_FIELDS + (8 if mirrored else 0)
    need(len(file) >= head, "the encrypted header is truncated", "S41")
    lg = file[8]
    need(0x0C <= lg < 0x3F, f"lg_work_factor {lg} out of [12, 63)", "E2")
    secret, wrapped, mac, nonce = file[9:25], file[25:57], file[57:89], file[89:105]
    # the encrypted chunks, with the mirrored headers between them (E6 to E8)
    chunks, pos, m = [], head, 0
    while pos < len(file):
        if mirrored and mirrored_before(m):
            need(pos + MIRRORED_HEADER < len(file), "a mirrored header without a chunk after it", "E8")
            if notes is not None:
                mh, k = file[pos : pos + MIRRORED_HEADER], len(notes.mirrored_headers) + 1
                notes.mirrored_headers.append(pos)
                if mh[:8] != ENCRYPTED_MIRROR_MAGIC:
                    notes.violate("E9", "MUST", f"the mirrored header {k} has the wrong magic")
                elif int.from_bytes(mh[8:12], "little") != k:
                    notes.violate("E9", "MUST", f"the mirrored header {k} has mirror_index {int.from_bytes(mh[8:12], 'little')}")
                elif mh[12:109] != file[8:105]:
                    notes.violate("E9", "MUST", f"the mirrored header {k} doesn't hold the fields of the header")
                elif xxh64(mh[:109]) != int.from_bytes(mh[109:], "little"):
                    notes.violate("E9", "MUST", f"the mirrored header {k} has a wrong mirror_checksum")
            pos += MIRRORED_HEADER
        take = min(CHUNK, len(file) - pos)
        need(take >= 16, "an encrypted chunk shorter than its tag", "E6")
        chunks.append(file[pos : pos + take])
        pos += take
        m += 1
    need(chunks, "an encrypted archive without a chunk", "E5")
    if mirrored:
        need(xxh64(file[:105]) == int.from_bytes(file[105:113], "little"), "header_checksum differs", "S42")
    if lg > MAX_LG_WORK:
        raise Resource(f"lg_work_factor {lg} is over the limit of this validator ({MAX_LG_WORK})", "S43")
    if passphrase is None:
        raise Decryption("no passphrase given", "S44")
    if isinstance(passphrase, str):
        passphrase = passphrase.encode("utf-8")
    try:
        key = age.scrypt(passphrase, b"age-encryption.org/v1/scrypt" + secret, lg)
    except Exception as e:
        raise Resource(f"scrypt of lg_work_factor {lg} is not available here: {e}", "S43")
    file_key = age.open_(key, bytes(12), wrapped)
    if file_key is None:
        raise Decryption("the file key doesn't unwrap with this passphrase", "S44")
    expect = age.header_mac(file_key, secret, lg, wrapped)
    need(expect == mac, "age_header_mac differs", "S45")
    pkey = age.hkdf(file_key, nonce, b"payload")
    out = []
    for i, ch in enumerate(chunks):
        last = i == len(chunks) - 1
        need(not (last and len(ch) == 16 and i > 0), "an empty last chunk after others", "S45")
        pt = age.open_(pkey, age.chunk_nonce(i, last), ch)
        need(pt is not None, f"the encrypted chunk {i} doesn't authenticate", "S45")
        out.append(pt)
    return b"".join(out)


# --- The result and the top level


class Result:
    kind = "value"
    msg = ""
    value = None
    unchecked = ()
    violations = ()
    notes = None

    def verdict(self):
        if self.kind == "value" and self.violations:
            rank = sorted(self.violations, key=lambda x: x[1] != "MUST")
            return "violates: " + "; ".join(f"#{i} ({s}) {m}" if s != "MUST" else f"#{i} {m}" for i, s, m in rank[:8]) + \
                (f"; and {len(rank) - 8} more" if len(rank) > 8 else "")
        if self.kind == "value":
            return "valid" + (f" (unchecked: {', '.join(sorted(self.unchecked))})" if self.unchecked else "")
        return f"{self.kind}: {self.msg}"


def validate_bytes(file, passphrase=None, base=None, compressor=False, archival=False):
    """Interprets the bytes of a file: a Result (with `compressor`, also the violations of the requirements
    on a compressor that the archive can be checked against)."""
    global WINDOWS
    r = Result()
    notes = Notes()
    WINDOWS = [] if compressor else None
    try:
        a = locate_archive(file)
        encrypted = a.startswith(ENCRYPTED_HEADER_MAGIC) or a.startswith(ENCRYPTED_MIRRORED_HEADER_MAGIC)
        if encrypted:
            a = decrypt_envelope(a, passphrase, notes)
        overlay, blocks, footer = parse_container(a, encrypted)
        ip = Interp(a, overlay, blocks, footer, base, encrypted)
        ip.compressor = compressor
        root, extra = ip.run()
        r.value = Map([("root", to_value(root)), ("extra", Map(extra))])
        r.unchecked = tuple(ip.unchecked)
        notes.encrypted = encrypted
        notes.blocks = [(b.start, b.end, b.type) for b in blocks]
        if compressor:
            ip.root = root
            compressor_checks(ip, notes, WINDOWS, archival)
        r.violations = notes.violations
        r.notes = notes
    except Failure as f:
        r.kind, r.msg = f.kind, str(f)
    except RecursionError:
        r.kind, r.msg = "resource", "nested too deeply"
    finally:
        WINDOWS = None
    return r


def edn_text(v):
    """`v` in EDN."""
    if v is True:
        return "true"
    if v is False:
        return "false"
    if v is None:
        return "null"
    if v is UNDEFINED:
        return "undefined"
    if isinstance(v, int):
        return str(v)
    if isinstance(v, float):
        return "NaN" if math.isnan(v) else "Infinity" if v == math.inf else "-Infinity" if v == -math.inf else repr(v)
    if isinstance(v, str):
        return '"' + "".join(c if c.isprintable() and c not in '"\\' else f"\\u{ord(c):04x}" if ord(c) < 0x10000
                              else f"\\u{{{ord(c):x}}}" for c in v) + '"'
    if isinstance(v, (bytes, bytearray)):
        return "h'" + bytes(v).hex() + "'"
    if isinstance(v, Simple):
        return f"simple({v.value})"
    if isinstance(v, Tag):
        return f"{v.tag}({edn_text(v.value)})"
    if isinstance(v, list):
        return "[" + ", ".join(edn_text(x) for x in v) + "]"
    if isinstance(v, Map):
        return "{" + ", ".join(f"{edn_text(k)}: {edn_text(x)}" for k, x in v.items) + "}"
    raise TypeError(v)


# --- The requirements on a compressor (what a decompressor never fails on: `--compressor`)

MIRROR_MAGIC = bytes.fromhex("02AAF5FEBA2BAE23")
OVERLAY_MIRROR_MAGIC = bytes.fromhex("010534FABD11AF53")
RECOVERY_MAGIC = bytes.fromhex("690AD179CD157AB6")
OVERLAY_RECOVERY_MAGIC = bytes.fromhex("45E73455EAF2E10D")
MIRROR_TARGETS = set(range(0x10, 0x13)) | set(range(0x14, 0x17)) | set(range(0x50, 0x53)) | set(range(0x54, 0x57)) | \
    set(range(0x58, 0x5B)) | set(range(0x5C, 0x5F)) | set(range(0x60, 0x63)) | set(range(0x64, 0x67)) | \
    set(range(0x70, 0x73)) | set(range(0x74, 0x77))
SEPARATION = 4096
CHUNK_PLAIN = 64 * 1024
LIMIT_ENTRIES, LIMIT_DEPTH, LIMIT_PATH, LIMIT_NEST, LIMIT_MODULE, LIMIT_WINDOW = 1 << 20, 1024, 32768, 64, 1 << 24, 1 << 27
ZIP_NOT_PRESERVED = {0x0001, 0x0007, 0x000A, 0x000D, 0x0014, 0x0015, 0x0016, 0x0017, 0x0019, 0x0021, 0x0022, 0x0023,
                     0x10C5, 0x1986, 0x5455, 0x554E, 0x5855, 0x5A4C, 0x5A4D, 0x6375, 0x6C78, 0x7075, 0x7855,
                     0x9901, 0x9903, 0xA11E, 0xA220, 0xCAFE, 0xCDCD, 0xD935, 0xE57A}
FORBIDDEN_XATTRS = (b"com.apple.ResourceFork", b"com.apple.decmpfs")
TIME_SCALES = (86400, 2, 1, 0.01, 0.001, 1e-6, 1e-7, 1e-9)


def ceil_div(a, b):
    return -(-a // b)


def chunk_checksums(data):
    return b"".join(xxh64(data[i : i + 256], i // 256).to_bytes(8, "little") for i in range(0, len(data), 256))


def nesting(v):
    """The nesting of arrays, maps and tags of `v`."""
    best, stack = 0, [(v, 0)]
    while stack:
        x, d = stack.pop()
        if isinstance(x, list):
            kids = x
        elif isinstance(x, Map):
            kids = [y for kv in x.items for y in kv]
        elif isinstance(x, Tag):
            kids = [x.value]
        else:
            continue
        best = max(best, d + 1)
        stack.extend((y, d + 1) for y in kids)
    return best


def etime_redundant(t):
    """Whether the extended time `t` (a Tag 1001) is of what another alternative of `aqr-time` says (A29)."""
    if not (isinstance(t, Tag) and t.tag == 1001 and isinstance(t.value, Map)):
        return False
    m = {k: v for k, v in t.value.items}
    if set(m) - {1, -14} or type(m.get(1)) is not int:
        return False
    q = m.get(-14)
    if q is None or type(q) is bool or not isinstance(q, (int, float)):
        return False
    return any(q == s for s in TIME_SCALES) and (m[1] % s == 0 if (s := next(s for s in TIME_SCALES if q == s)) >= 1 else True)


def block_width(t):
    return 1 << (t % 4)


def check_mirror_blocks(ip, notes, archival):
    a, v = ip.a, notes.violate
    by_start = {b.start: b for b in ip.blocks}
    magic_ok = OVERLAY_MIRROR_MAGIC if ip.overlay else MIRROR_MAGIC
    intact = {}  # target start -> [(mirror, separated)]
    for b in ip.blocks:
        if b.type not in range(0xC00, 0xCA0):
            continue
        where = f"the mirror block at {b.start}"
        data = bytes(a[b.dstart : b.dend])
        if b.type % 4 == 3:
            v("R99", "MUST", f"{where} has a type % 4 of 3")
            continue
        try:
            c = Cur(data)
            magic = c.take(8)
            ao, to = c.leb("archive_offset"), c.leb("target_offset")
            hend = c.pos
            hc = c.u(8)
        except Failure as e:
            v("R94", "MUST", f"{where} is too short for its header ({e})")
            continue
        ok = True
        if magic != magic_ok:
            v("R12", "MUST", f"{where} has the wrong magic for {'an overlay archive' if ip.overlay else 'an archive'}")
            ok = False
        if xxh64(a[b.start : b.dstart + hend]) != hc:
            v("R94", "MUST", f"{where} has a wrong header_checksum")
            ok = False
        L = len(data) - c.pos
        n = L - 8 * ceil_div(L, 264)
        if n < 0 or n + 8 * ceil_div(n, 256) != L:
            v("R95", "MUST", f"{where} has {L} bytes after header_checksum, not those of any target_data")
            continue
        tdata = data[c.pos : c.pos + n]
        if data[c.pos + n :] != chunk_checksums(tdata):
            v("R96", "MUST", f"{where} has wrong chunk_checksums")
            ok = False
        widened = ao & 1
        if ao - widened != b.start - 6:
            v("R13", "MUST", f"{where} has archive_offset {ao}, not {b.start - 6 + widened}")
            ok = False
        tt = b.type - 0xC00 - widened
        if widened and b.type % 4 == 0:
            v("R10", "MUST", f"{where} is widened but its type % 4 is 0")
            ok = False
        if tt not in MIRROR_TARGETS:
            v("R11", "MUST", f"{where} is of a type whose target type {tt:#x} no mirror block has")
            continue
        if widened and len(data) < 1 << (8 * block_width(tt)):
            v("mirror-block", "SHOULD", f"{where} is widened where its data fits the size field of its target type (R9)")
        if to < 2:
            v("R14", "MUST", f"{where} has target_offset {to}")
            continue
        tstart = b.start + (to - 1) if to & 1 else b.start - to
        t = by_start.get(tstart)
        if t is None:
            v("R14", "MUST", f"{where} has target_offset {to}, to where no block starts")
            continue
        if t.start < b.end and b.start < t.end:
            v("R15", "MUST", f"{where} overlaps its target block")
            continue
        want = leb_encode(tt) + n.to_bytes(block_width(tt), "little") if n < 1 << (8 * block_width(tt)) else None
        if t.type != tt or want is None or bytes(a[t.start : t.start + len(want) + n]) != want + tdata:
            v("R16", "MUST", f"{where} is not a copy of its target block at {tstart} ({t.type:#x}, {t.size} bytes)")
            continue
        if not ok:
            continue
        first, second = (t, b) if t.start < b.start else (b, t)
        if ip.encrypted:
            sep = any(k * CHUNK_PLAIN >= first.end and (k + 1) * CHUNK_PLAIN <= second.start
                      for k in range(first.end // CHUNK_PLAIN, second.start // CHUNK_PLAIN + 1))
        else:
            sep = second.start - first.end >= SEPARATION
        intact.setdefault(tstart, []).append((b, sep))
    for tstart, ms in intact.items():
        if not any(sep for _, sep in ms):
            t = by_start[tstart]
            where = "an entire encrypted chunk" if ip.encrypted else f"{SEPARATION} bytes"
            v("mirror-block", "SHOULD", f"the block at {tstart} ({t.type:#x}) has no mirror block {where} apart")
    return intact


def check_archival(ip, notes, intact):
    v = notes.violate
    if ip.overlay:
        v("profiles", "SHOULD", "the archive is an overlay archive, not a standalone one")
    for b in ip.blocks:
        if b.kind in ("shorthand-dictionary", "shorthand-module"):
            v("profiles", "SHOULD", f"a shorthand block at {b.start}")
        if b.kind == "leaf" and not b.info["checksum"]:
            v("profiles", "SHOULD", f"the leaf block at {b.start} has no checksum")
        if b.kind == "formula" and b.checksummed is not None and not all(b.checksummed):
            v("profiles", "SHOULD", f"the formula block at {b.start} leaves an output no checksum covers")
    for b in ip.blocks:
        if b.type in MIRROR_TARGETS and b.start not in intact:
            v("mirrored-archives", "SHOULD", f"the block at {b.start} ({b.type:#x}) has no intact mirror block")
    if ip.encrypted and not notes.envelope_mirrored:
        v("mirrored-archives", "SHOULD", "the encrypted archive is not mirrored (its header has no mirrored headers)")


# The Reed-Solomon code of the recovery sets (recovery.bs, "Parity shards"), by Lagrange interpolation

BETA = (0x0001, 0xACCA, 0x3C0E, 0x163E, 0xC582, 0xED2E, 0x914C, 0x4012,
        0x6C98, 0x10D8, 0x6A72, 0xB900, 0xFDB8, 0xFB34, 0xFF38, 0x991E)
FIELD_POLY = 0x1002D  # x^16 + x^5 + x^3 + x^2 + 1
PARITY_BUDGET = 40_000_000  # symbol multiplications a check of R37 may take


class GF16:
    """GF(2^16) over FIELD_POLY, symbols as the Cantor basis of BETA denotes them."""

    def __init__(self):
        exp = [0] * 131070
        x = 1
        for i in range(65535):
            exp[i] = x
            x <<= 1
            if x & 0x10000:
                x ^= FIELD_POLY
        assert x == 1, "x is not primitive"
        for i in range(65535, 131070):
            exp[i] = exp[i - 65535]
        self.exp = exp
        self.log = [0] * 65536
        for i in range(65535):
            self.log[exp[i]] = i
        elem = [0] * 65536
        for v in range(1, 65536):
            low = v & -v
            elem[v] = elem[v ^ low] ^ BETA[low.bit_length() - 1]
        self.elem = elem
        self.symbol = [0] * 65536
        for v in range(65536):
            self.symbol[elem[v]] = v

    def mul(self, a, b):
        return self.exp[self.log[a] + self.log[b]] if a and b else 0

    def inv(self, a):
        return self.exp[65535 - self.log[a]]


_GF = None


def gf16():
    global _GF
    if _GF is None:
        _GF = GF16()
    return _GF


def shard_symbols(shard):
    """The symbols of a shard of S bytes (R40)."""
    out = []
    for base in range(0, len(shard), 64):
        out += [shard[base + i] | shard[base + 32 + i] << 8 for i in range(32)]
    return out


def symbols_shard(symbols):
    out = bytearray(len(symbols) * 2)
    for c, s in enumerate(symbols):
        base = 64 * (c // 32) + c % 32
        out[base], out[base + 32] = s & 255, s >> 8
    return bytes(out)


def parity_shards(shards, js, m, size):
    """The parity shards of the indices `js` of the data `shards` (of `size` bytes each), with m the power of two (R42): a dict."""
    gf = gf16()
    elem, mul, log, exp = gf.elem, gf.mul, gf.log, gf.exp
    n = len(shards)
    sym = [[elem[s] for s in shard_symbols(d)] for d in shards]
    acc = {j: [0] * (size // 2) for j in js}
    for i in range(n):
        g, r = divmod(i, m)
        pts = [elem[(g + 1) * m + q] for q in range(m)]
        for j in js:
            wj = elem[j]
            num = den = 1
            for q in range(m):
                if q != r:
                    num = mul(num, wj ^ pts[q])
                    den = mul(den, pts[r] ^ pts[q])
            coef = mul(num, gf.inv(den))
            if coef == 0:
                continue
            lc = log[coef]
            a_, d_ = acc[j], sym[i]
            for c, x in enumerate(d_):
                if x:
                    a_[c] ^= exp[log[x] + lc]
    return {j: symbols_shard([gf.symbol[x] for x in a_]) for j, a_ in acc.items()}


def check_recovery_blocks(ip, notes):
    a, v = ip.a, notes.violate
    magic_ok = OVERLAY_RECOVERY_MAGIC if ip.overlay else RECOVERY_MAGIC
    end = ip.footer.pos
    sets = {}  # (range_start, length, lg, parity_count) -> {"parity": {index: [blocks]}, "index": [(block, hashes)]}
    for b in ip.blocks:
        if b.type in (0xC0, 0xC3, 0xC7):
            v("R24", "MUST", f"the block at {b.start} is of the reserved type {b.type:#x}")
            continue
        if b.type not in (0xC1, 0xC2, 0xC4, 0xC5, 0xC6):
            continue
        where = f"the recovery block at {b.start}"
        parity = b.type in (0xC1, 0xC2)
        data = bytes(a[b.dstart : b.dend])
        try:
            c = Cur(data)
            magic = c.take(8)
            ao, ro, rl = c.leb("archive_offset"), c.leb("range_offset"), c.leb("range_length")
            lg, pc = c.u(1), c.leb("parity_count")
            si = c.leb("shard_index") if parity else None
            hend = c.pos
            hc = c.u(8)
        except Failure as e:
            v("R97", "MUST", f"{where} is too short for its header ({e})")
            continue
        if magic != magic_ok:
            v("R28", "MUST", f"{where} has the wrong magic for {'an overlay archive' if ip.overlay else 'an archive'}")
        if xxh64(a[b.start : b.dstart + hend]) != hc:
            v("R97", "MUST", f"{where} has a wrong header_checksum")
        if ao != b.start - 6:
            v("R29", "MUST", f"{where} has archive_offset {ao}, not {b.start - 6}")
        if rl < 1:
            v("R25", "MUST", f"{where} has a range_length of 0")
            continue
        if not 12 <= lg <= 27:
            v("R26", "MUST", f"{where} has lg_slice_size {lg}")
            continue
        if parity and si >= pc:
            v("R27", "MUST", f"{where} has shard_index {si} of {pc} parity shards")
        if parity and pc == 0:
            v("R38", "MUST", f"{where} is a parity block of a set without a parity shard")
            continue
        rs = b.start - ro
        if rs < 6 or rs + rl > end:
            v("R30", "MUST", f"{where} has a range [{rs}, {rs + rl}) outside the archive [6, {end})")
            continue
        if ro < rl:
            v("R31", "MUST", f"{where} has range_offset {ro} below range_length {rl}")
        S = 1 << lg
        first, last = rs // S, ceil_div(rs + rl, S)
        nshards = last - first
        rest = data[c.pos :]
        L = len(rest)
        m_len = L - 8 * ceil_div(L, 264)
        if m_len < 0 or m_len + 8 * ceil_div(m_len, 256) != L:
            v("R98", "MUST", f"{where} has {L} bytes after header_checksum, not those of any shard")
            continue
        body = rest[:m_len]
        if rest[m_len:] != chunk_checksums(body):
            v("R98", "MUST", f"{where} has wrong chunk_checksums")
        if parity and m_len != S:
            v("R37", "MUST", f"{where} has a shard of {m_len} bytes, not the slice size {S}")
            continue
        if not parity and m_len != 8 * nshards:
            v("R39", "MUST", f"{where} has {m_len // 8} slice_hashes, not the {nshards} data shards of its range")
            continue
        st = sets.setdefault((rs, rl, lg, pc), {"parity": {}, "index": []})
        notes.sets[(rs, rl, lg, pc)] = st
        if parity:
            st["parity"].setdefault(si, []).append((b, body))
        else:
            st["index"].append((b, body))
    ranges = sorted(sets)
    for (rs0, rl0, *_), (rs1, rl1, *_) in zip(ranges, ranges[1:]):
        if rs1 < rs0 + rl0:
            v("R91", "MUST", f"the ranges [{rs0}, {rs0 + rl0}) and [{rs1}, {rs1 + rl1}) of two recovery sets overlap")
    for (rs, rl, lg, pc), st in sets.items():
        S = 1 << lg
        first, last = rs // S, ceil_div(rs + rl, S)
        n = last - first
        mm = 1
        while mm < pc:
            mm *= 2
        label = f"the recovery set of [{rs}, {rs + rl}) with {pc} parity shards"
        if pc >= 1 and n + mm > 65536:
            v("R36", "MUST", f"{label} has {n} data shards and m = {mm}, over 65,536 together")
            continue
        shards = []
        for k in range(first, last):
            lo, hi = max(k * S, rs), min((k + 1) * S, rs + rl)
            shards.append(bytes(a[lo:hi]))
        hashes = [xxh64(s) for s in shards]
        for b, body in st["index"]:
            got = [int.from_bytes(body[i : i + 8], "little") for i in range(0, len(body), 8)]
            if got != hashes:
                bad = next(i for i, (x, y) in enumerate(zip(got, hashes)) if x != y)
                v("R39", "MUST", f"the index block at {b.start} of {label} has a wrong hash of data shard {bad}")
        if pc >= 1 and len(st["index"]) < 2:
            v("recovery-sets", "SHOULD", f"{label} has {len(st['index'])} index blocks, not at least two")
        if ip.encrypted and lg < 16:
            v("recovery-sets", "SHOULD", f"{label} has slices of {S} bytes in an encrypted archive, under 64 KiB")
        if pc >= 1 and st["parity"]:
            if n * len(st["parity"]) * (S // 2 + mm) > PARITY_BUDGET:
                notes.unchecked.add(f"R37 of {label}: too long to compute here")
                continue
            padded = []
            for k, s in zip(range(first, last), shards):
                lo = max(k * S, rs)
                padded.append(b"\0" * (lo - k * S) + s + b"\0" * (S - (lo - k * S) - len(s)))
            parity = parity_shards(padded, sorted(st["parity"]), mm, S)
            for si, lst in st["parity"].items():
                for b, body in lst:
                    if body != parity[si]:
                        v("R37", "MUST", f"the parity block at {b.start} of {label} isn't parity shard {si}")


def entry_kind(meta, k):
    """The kind of the entry k (0 the root) of a metadata block: dir, file, link, tomb, fifo, device, unknown."""
    if k <= meta.ndir:
        return "dir"
    if k <= meta.ndir + meta.nfile:
        return "file"
    kind = meta.entries[k - 1][2]
    return {0: "tomb", 1: "link", 2: "fifo", 3: "device", 4: "device"}.get(kind, "unknown")


def check_entry_extras(ip, seg, notes):
    v = notes.violate
    meta = seg.metaobj
    for k, e in enumerate(meta.extras):
        if e is None:
            continue
        kind = entry_kind(meta, k)
        name = "the root" if k == 0 else f"entry {k} of segment {seg.index}"
        if -7 in e and kind != "file":
            v("A37", "SHOULD", f"{name} ({kind}) has a link-group")
        if -9 in e and kind != "file":
            v("A55", "SHOULD", f"{name} ({kind}) has a remaining-size")
        if -60 in e and kind != "link":
            v("A42", "SHOULD", f"{name} ({kind}) has a win-link-type")
        xa = e.get(-10)
        if isinstance(xa, Map):
            for key, _ in xa.items:
                kb = key.encode("utf-8") if isinstance(key, str) else bytes(key.value) if isinstance(key, Tag) else bytes(key)
                if kb in FORBIDDEN_XATTRS:
                    v("xattrs", "MUST", f"{name} has the attribute {kb.decode()} in xattrs")
        zx = e.get(-100)
        if isinstance(zx, Map):
            if k == 0:
                v("zip-extras", "SHOULD", "the root directory has zip-extras")
            keys = {key for key, _ in zx.items}
            for key, val in zx.items:
                hid = key if key >= 0 else -1 - key
                if hid in ZIP_NOT_PRESERVED:
                    v("zip-extras", "MUST", f"{name} has the extra field {hid:#06x}, which isn't preserved")
                if key < 0 and (-1 - key) in keys and zx.get(-1 - key) == val:
                    v("zip-extras", "MUST", f"{name} has the central header version of the extra field {hid:#06x}, identical to its local one")
        for tk in (-1, -2, -3, -4, -5):
            if tk in e and etime_redundant(e[tk]):
                v("A29", "MUST", f"{name} has an extended time (key {tk}) that another alternative of aqr-time says")
            if tk in e and isinstance(e[tk], list) and len(e[tk]) == 1 and etime_redundant(e[tk][0]):
                v("A29", "MUST", f"{name} has a local extended time (key {tk}) that another alternative says")


def check_link_groups(ip, notes):
    v = notes.violate
    groups = {}
    for seg in ip.segs:
        meta = seg.metaobj
        if meta is None:
            continue
        for k, e in enumerate(meta.extras):
            if e is None or -7 not in e or entry_kind(meta, k) != "file":
                continue
            g = e[-7]
            gid = (seg.index, g) if g >= 0 else g
            same = {key: val for key, val in e.items if key not in (-7, -6)}
            groups.setdefault(gid, []).append((seg.index, k, seg.filemap.get(k), edn.freeze(Map(same.items()) if False else Map(list(same.items())))))
    for gid, members in groups.items():
        label = f"the link group {gid}"
        if len(members) == 1:
            v("link-groups", "SHOULD", f"{label} has no other file node")
            continue
        if len({m[2] for m in members}) > 1:
            v("link-groups", "SHOULD", f"{label} has file nodes of different leaf blocks")
        if len({m[3] for m in members}) > 1:
            v("link-groups", "SHOULD", f"{label} has file nodes of different entry extras")


def check_segments(ip, notes):
    v = notes.violate
    segs = [s for s in ip.segs if s.metaobj is not None]
    for i, seg in enumerate(segs):
        ext = seg.metaobj.ext
        status = ext.get(-3) if isinstance(ext, Map) else None
        if i == len(segs) - 1 and status is None:
            v("A35", "SHOULD", "the last segment has no segment-status")
        if isinstance(ext, Map) and ext.get(-4) is not None and status is not True:
            v("A35", "SHOULD", f"segment {seg.index} has a journal point but no segment-status true")


def check_limits(ip, notes, windows):
    v = notes.violate
    for what, w in windows:
        if w > LIMIT_WINDOW:
            v("C18", "SHOULD", f"{what}: a Window_Size of {w} bytes, over 2^27")
    for seg in ip.segs:
        meta = seg.metaobj
        if meta is not None:
            if meta.n > LIMIT_ENTRIES:
                v("G10", "SHOULD", f"a metadata block of {meta.n} entries, over 2^20")
            if nesting(meta.ext) > LIMIT_NEST:
                v("G10", "SHOULD", f"extensible metadata nested {nesting(meta.ext)} deep, over 64")
        for b in seg.mods:
            if b.decoded is not None and len(b.decoded) > LIMIT_MODULE:
                v("G10", "SHOULD", f"a module of {len(b.decoded)} bytes, over 2^24")
    stack = [(ip.root, 0, 0)]
    while stack:
        node, depth, plen = stack.pop()
        if depth > LIMIT_DEPTH:
            v("G10", "SHOULD", f"a node {depth} deep, over 1024")
            break
        if node.kind == "link" and len(node.target[1]) > LIMIT_PATH:
            v("G10", "SHOULD", f"a link target of {len(node.target[1])} bytes, over 32768")
        if node.kind == "dir":
            for name, c in node.children.items():
                pl = plen + len(name[1]) + (1 if depth else 0)
                if pl > LIMIT_PATH:
                    v("G10", "SHOULD", f"a path of {pl} bytes, over 32768")
                    return
                stack.append((c, depth + 1, pl))


def compressor_checks(ip, notes, windows, archival=False):
    """The requirements on a compressor that the archive `ip` interpreted can be checked against (notes.violations)."""
    v = notes.violate
    a = ip.a
    for b in ip.blocks:
        if b.kind in ("ignored", "reserved") and int(f"{b.type:02X}"[0], 16) == 0xD:
            v("C7", "MUST", f"the block at {b.start} is of the type {b.type:#x}, reserved for development environments")
        if (b.dend - b.start) % 2 and a[b.dend] != 0:
            v("C4", "MUST", f"the block at {b.start} has a padding byte that isn't zero")
        if b.kind == "spacer" and any(a[b.dstart : b.dend]):
            v("C25", "MUST", f"the spacer block at {b.start} is not filled with zeros")
        if b.kind == "leaf" and not b.info["checksum"]:
            v("checksums", "SHOULD", f"the leaf block at {b.start} has no checksum")
        if b.kind == "formula" and b.checksummed is not None and not all(b.checksummed):
            v("checksums", "SHOULD", f"the formula block at {b.start} has an output no checksum covers")
        if b.kind in ("shorthand-dictionary", "shorthand-module"):
            v("shorthand-block", "SHOULD", f"the shorthand block at {b.start}, unless every reader is known to know it")
    if ip.work_failure is not None:
        v("F58", "MUST", str(ip.work_failure))
    for seg in ip.segs:
        if seg.metaobj is not None:
            check_entry_extras(ip, seg, notes)
    check_link_groups(ip, notes)
    check_segments(ip, notes)
    check_limits(ip, notes, windows)
    intact = check_mirror_blocks(ip, notes, archival)
    check_recovery_blocks(ip, notes)
    if archival:
        check_archival(ip, notes, intact)


# --- The cases


def mask(want, got):
    """`want` (a node of an expected archive value) with the contents `got` doesn't know, a marker, in place."""
    if not isinstance(want, Map) or not isinstance(got, Map):
        return want
    out = []
    for k, w in want.items:
        g = got.get(k)
        if k == "content" and is_unknown(g):
            w = g
        elif k == "forks" and isinstance(g, Map) and isinstance(w, Map):
            w = Map([(fk, got_fork if is_unknown(got_fork := g.get(fk)) else fv) for fk, fv in w.items])
        elif k == "children" and isinstance(g, Map) and isinstance(w, Map):
            w = Map([(name, mask(child, g.get(name))) for name, child in w.items])
        elif k == "root":
            w = mask(w, g)
        out.append((k, w))
    return Map(out)


def compare_value(want, res, here):
    want = check.external(want, here)
    want = mask(want, res.value)
    have, expect = check.lines(res.value), check.lines(want)
    if have == expect:
        return "ok", res.verdict()
    diff = difflib.unified_diff(expect, have, "expected", "validated", lineterm="", n=0)
    sep = "\n      "
    return "fail", sep + sep.join(list(diff)[2:12])


def matches(case, want, res, here):
    if res.kind == "unsupported" and "requires" in case and want != "unsupported":
        return "undetectable", f"{res.verdict()} (the case needs what a decompressor knows: requires)"
    if isinstance(want, str):
        if res.kind == want:
            return "ok", res.verdict()
        if want == "resource" and res.kind == "value":
            return "ok", res.verdict()
        if res.kind == "value" and res.unchecked:
            return "undetectable", res.verdict()
        if res.kind == "resource":
            return "resource", res.verdict()
        return "fail", f"{res.verdict()}, not {want}"
    if res.kind == "value":
        return compare_value(want, res, here)
    if res.kind == "resource":
        return "resource", res.verdict()
    return "fail", res.verdict()


def violations_match(case, res):
    """`violates` (the requirements on a compressor the archive breaks, `--compressor`) against what `res` reports, exactly."""
    want = sorted(set(case["violates"]))
    if res.kind != "value":
        return "undetectable", f"{res.verdict()} (the requirements on a compressor are checked of an archive that interprets)"
    got = sorted({"#" + req for req, _, _ in res.violations})
    if got == want:
        return "ok", f"violates {', '.join(got) or 'nothing'}"
    return "fail", f"violates {', '.join(got) or 'nothing'}, not {', '.join(want) or 'nothing'}"


RANK = {"ok": 0, "resource": 1, "undetectable": 2, "fail": 3}


def run_case(path):
    case, data = assemble.assemble(path)
    here = os.path.dirname(os.path.abspath(path))
    base = check.external(case["base"], here) if "base" in case else None
    writes = "violates" in case
    res = validate_bytes(data, case.get("passphrase"), base, compressor=writes, archival=bool(case.get("archival")))
    outcomes = [matches(case, case["interpreted"], res, here)]
    if "partial" in case:
        outcomes.append(matches(case, case["partial"], res, here))
    status, msg = min(outcomes, key=lambda o: RANK[o[0]])
    if writes:  # both hold: the worse of the two
        v_status, v_msg = violations_match(case, res)
        if RANK[v_status] > RANK[status]:
            return v_status, v_msg
        if v_status == "ok":
            msg = f"{msg}; {v_msg}" if status == "ok" else msg
    return status, msg


def run_case_safely(path):
    try:
        return run_case(path)
    except (assemble.CaseError, edn.EdnError) as e:
        return "error", str(e)
    except Exception as e:
        import traceback

        tb = traceback.extract_tb(e.__traceback__)[-1]
        return "error", f"{type(e).__name__}: {str(e)[:300]} ({os.path.basename(tb.filename)}:{tb.lineno})"


def run_cases(paths, jobs):
    counts = {}
    registry = (list(REGISTRY_DIRS[0]), list(REGISTRY_DIRS[1]))
    with concurrent.futures.ProcessPoolExecutor(max(jobs, 1), initializer=load_registry, initargs=registry) as pool:
        for path, (status, msg) in zip(paths, pool.map(run_case_safely, paths)):
            counts[status] = counts.get(status, 0) + 1
            print(f"{status:12} {os.path.basename(path)}: {msg}", flush=True)
    print(", ".join(f"{k} {counts.get(k, 0)}" for k in ("ok", "resource", "undetectable", "fail", "error")), f"of {len(paths)}")
    return 1 if counts.get("fail") or counts.get("error") else 0


# (the directories of `--dictionary-registry` and `--module-registry`, loaded where they are used)
REGISTRY_DIRS = ([], [])


def main(argv):
    p = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    p.add_argument("archive", nargs="*", help="the archive, or with --cases the cases")
    p.add_argument("--passphrase")
    p.add_argument("--value", action="store_true", help="also print the archive value")
    p.add_argument("--compressor", action="store_true", help="also check the requirements on a compressor (violates: ...)")
    p.add_argument("--archival", action="store_true", help="with --compressor, also the archival profile and a mirrored archive")
    p.add_argument("--cases", action="store_true", help="check the cases (all of conformance/cases by default)")
    p.add_argument("--dictionary-registry", action="append", default=[], metavar="DIR",
                   help="know the dictionaries of DIR's files by their hashes (--cases: those of cases/data/ too)")
    p.add_argument("--module-registry", action="append", default=[], metavar="DIR",
                   help="know the modules of DIR's files by their hashes (--cases: those of cases/data/ too)")
    p.add_argument("-j", "--jobs", type=int, default=os.cpu_count() or 1)
    a = p.parse_args(argv)
    sys.stdout.reconfigure(errors="backslashreplace")
    REGISTRY_DIRS[0].extend(a.dictionary_registry)
    REGISTRY_DIRS[1].extend(a.module_registry)
    if a.cases:
        here = os.path.dirname(os.path.abspath(__file__))
        dictionaries, modules = check.registry(here)
        REGISTRY_DIRS[0].append(dictionaries)
        REGISTRY_DIRS[1].append(modules)
        paths = a.archive or sorted(glob.glob(os.path.join(here, "..", "cases", "*.edn")))
        return run_cases(paths, a.jobs)
    if len(a.archive) != 1:
        p.error("one archive file is wanted")
    load_registry(*REGISTRY_DIRS)
    with open(a.archive[0], "rb") as f:
        res = validate_bytes(f.read(), a.passphrase, compressor=a.compressor or a.archival, archival=a.archival)
    print(res.verdict())
    if a.value and res.kind == "value":
        print(edn_text(res.value))
    return 0 if res.kind == "value" else 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
