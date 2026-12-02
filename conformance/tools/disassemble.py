"""Disassembles an unencrypted archive into the `archive` of a case (conformance/case.cddl).

    python disassemble.py ARCHIVE --data DIR [--prefix NAME] [--inline N] [--known KNOWN.rs]

Prints the `archive` as EDN. What is too long to write in the case goes into files under DIR,
named after NAME: each module (in the stored form, `MODULE@VERSION.wasm` where KNOWN.rs, the table
of crates/aqr-modules, names its hash, else by the hash), each data and resource block's decoded
data, and literals longer than N bytes (128 by default). The paths in the case are relative to
DIR's parent, as a case in cases/ refers to cases/data/. real-cases.py makes the cases of the
real modules with it.

A prototype for the cases of real modules: of an archive of a single file, spacer, size hint,
data, module, resource, dictionary and formula blocks. Every structure is written out (the
decoded data in raw Zstandard blocks but of a long data block compressing well, a module in the
stored form), so the case assembles to an
archive interpreted to the same value as ARCHIVE, not to the same bytes; what assemble.py infers
(sizes, counts, checksums of what it knows) is left to it, and the rest given.
Needs Python 3.14 (compression.zstd).
"""

import argparse
import hashlib
import os
import re
import sys
from compression import zstd

import wasmsplit

HEADER_MAGIC = bytes.fromhex("F804036AD6BE")
FOOTER_MAGIC = bytes.fromhex("FDAAAEDE8512")

OPCODES = {
    0x00: "Nop", 0x01: "Literal", 0x02: "ModuleBytes", 0x03: "ResourceBytes", 0x0E: "Drop", 0x0F: "Swap",
    0x10: "Slice", 0x12: "Concatenate", 0x13: "Pack", 0x14: "Split", 0x15: "Patch", 0x16: "Apply", 0x20: "Checksum",
}


class DisasmError(Exception):
    pass


class Reader:
    def __init__(self, b, at=0, end=None):
        self.b, self.at, self.end = b, at, len(b) if end is None else end

    def left(self):
        return self.end - self.at

    def take(self, n):
        if n > self.left():
            raise DisasmError(f"{n} bytes past the end at {self.at}")
        out = self.b[self.at : self.at + n]
        self.at += n
        return bytes(out)

    def leb(self):
        v, shift = 0, 0
        while True:
            x = self.take(1)[0]
            v |= (x & 0x7F) << shift
            shift += 7
            if not x & 0x80:
                return v

    def ule(self, n):
        return int.from_bytes(self.take(n), "little")


# --- EDN

class Ext:
    """`80003(path)`, the contents of a file."""

    def __init__(self, path):
        self.path = path


class Hex:
    """A number written in hexadecimal."""

    def __init__(self, n):
        self.n = n


def edn(v, depth=0, width=100, lead=0):
    """EDN of `v` at `depth`, on one line where it fits in `width` after `lead` columns,
    else a map or list an item a line."""
    one = edn_line(v)
    if one is not None and 2 * depth + lead + len(one) <= width:
        return one
    pad, end = "  " * (depth + 1), "  " * depth
    if isinstance(v, dict):
        items = []
        for k, x in v.items():
            key = edn_line(k) + ": "
            items.append(f"{pad}{key}{edn(x, depth + 1, width, len(key))},")
        return "{\n" + "\n".join(items) + "\n" + end + "}"
    if isinstance(v, list):
        items = [f"{pad}{edn(x, depth + 1, width)}," for x in v]
        return "[\n" + "\n".join(items) + "\n" + end + "]"
    if one is None:
        raise DisasmError(f"no EDN for {v!r}")
    return one


def edn_line(v):
    if isinstance(v, bool):
        return "true" if v else "false"
    if isinstance(v, int):
        return str(v)
    if isinstance(v, Hex):
        return f"0x{v.n:X}"
    if isinstance(v, str):
        return '"' + v.replace("\\", "\\\\").replace('"', '\\"') + '"'
    if isinstance(v, bytes):
        if v and all(0x20 <= c < 0x7F and c not in b"'\\" for c in v):
            return "'" + v.decode() + "'"
        return f"h'{v.hex()}'"
    if isinstance(v, Ext):
        return f'80003("{v.path}")'
    if isinstance(v, dict):
        parts = [edn_line(k) + ": " + (edn_line(x) or "") for k, x in v.items()]
        if any(p.endswith(": ") for p in parts):
            return None
        return "{" + ", ".join(parts) + "}"
    if isinstance(v, list):
        parts = [edn_line(x) for x in v]
        if None in parts:
            return None
        return "[" + ", ".join(parts) + "]"
    return None


# --- The archive

def zstd_blocks(r):
    """The Zstandard blocks at `r` (up to the last), as bytes."""
    start = r.at
    while True:
        h = r.ule(3)
        last, bt, size = h & 1, (h >> 1) & 3, h >> 3
        if bt == 3:
            raise DisasmError("a reserved Zstandard block")
        r.take(1 if bt == 1 else size)
        if last:
            return r.b[start : r.at]


def unzstd(wd, blocks, size):
    """What Zstandard blocks decode to, in a frame of window descriptor `wd`."""
    frame = bytes.fromhex("28B52FFD") + bytes([0x00, wd]) + blocks
    out = zstd.decompress(frame)
    if len(out) != size:
        raise DisasmError(f"Zstandard data of {len(out)} bytes, not the {size} declared")
    return out


def compressed(r, checksum, raw=None):
    """A compressed external structure: (window descriptor, decoded data). `raw`, a dict, gets the
    fields as they are stored."""
    delta = r.leb()
    shrink = r.leb() if delta == 0 else 0
    wd = r.ule(1)
    blocks = zstd_blocks(r)
    cs = r.take(8) if checksum else None
    if raw is not None:
        raw.update(delta=delta, shrink=shrink, blocks=blocks, checksum=cs)
    return wd, unzstd(wd, blocks, len(blocks) + delta - shrink)


def zdata(wd, decoded):
    return {"compression_params": {"window_descriptor": Hex(wd)}, "data": {"decoded": decoded}}


# A data block's decoded data longer than this, and twice as long as its Zstandard blocks, is kept
# as those blocks (a file of them) rather than decoded.
KEEP_ZSTD = 64 * 1024


class Disassembler:
    """Writes the files of a case into `data_dir`, named `prefix…` (the modules by their names,
    shared by the cases), `rel` the path of `data_dir` from the case."""

    def __init__(self, data_dir, rel, prefix, inline, known, modules_dir=None, modules_rel=None):
        self.data_dir = data_dir
        self.rel = rel
        self.modules_dir = modules_dir or data_dir
        self.modules_rel = modules_rel or rel
        self.prefix = prefix
        self.inline = inline
        self.known = known
        self.files = {}  # path -> bytes to write
        self.modules = []  # names of the modules, in order

    def put_file(self, name, data, module=False):
        path = os.path.join(self.modules_dir if module else self.data_dir, name)
        if path in self.files and self.files[path] != data:
            raise DisasmError(f"two files named {name}")
        self.files[path] = data
        return Ext(f"{self.modules_rel if module else self.rel}/{name}")

    def named(self, name):
        return f"{self.prefix}.{name}" if self.prefix else name

    def write_files(self):
        for path, data in self.files.items():
            os.makedirs(os.path.dirname(path), exist_ok=True)
            with open(path, "wb") as f:
                f.write(data)

    def bytes_value(self, data, name):
        return data if len(data) <= self.inline else self.put_file(name, data)

    def archive(self, b):
        if not b.startswith(HEADER_MAGIC):
            raise DisasmError("not an unencrypted standalone archive (header magic)")
        fs = int.from_bytes(b[-2:], "little")
        footer_start = len(b) - 2 - fs - 2 - 6
        if b[footer_start : footer_start + 6] != FOOTER_MAGIC:
            raise DisasmError("the footer is not where footer_size_copy tells")
        t = Reader(b, footer_start + 8, len(b) - 2)
        t.leb()
        if t.leb() != 0:
            raise DisasmError("an archive of a metadata block: only those of a single file are taken for now")
        r = Reader(b, len(HEADER_MAGIC), footer_start)
        blocks = []
        n_data = 0
        while r.left():
            start = r.at
            ty = r.leb()
            width = [1, 2, 4, 8][ty % 4]
            size = r.ule(width)
            body = Reader(b, r.at, r.at + size)
            r.take(size)
            if (r.at - start) % 2:
                if r.take(1) != b"\0":
                    raise DisasmError(f"padding not 0 at {r.at - 1}")
            # of a size field of 32 bits: what the case writes out may be longer than in ARCHIVE
            wide = ty if ty < 0x10 else ty & ~3 | 2
            block = {"type": Hex(wide), "data": self.block_data(ty, body, len(blocks), n_data)}
            if body.left():
                raise DisasmError(f"block at {start}: {body.left()} bytes left over")
            if (0x20 <= ty <= 0x4B) and ty not in (0x43, 0x47):
                n_data += 1
            blocks.append(block)
        return {"header_magic": "HEADER_MAGIC", "blocks": blocks, "footer_magic": "FOOTER_MAGIC"}

    def block_data(self, ty, r, index, n_data):
        if ty <= 3:
            return {"space": r.take(r.left())}
        if ty == 4:
            return {"size_hint": r.leb()}
        if 0x20 <= ty <= 0x37 or 0x40 <= ty <= 0x4B:
            leaf = ty < 0x40
            kk = (ty >> 3) & 3 if leaf else (ty >> 2) & 3
            checksum = bool(ty & 4) if leaf else True
            out = {}
            if kk == 2:
                out["dictionary_index"] = r.leb()
            name = self.named(f"data{n_data}.bin")
            if kk == 0:
                d = r.take(r.left() - (8 if checksum else 0))
                if checksum:
                    r.take(8)
                out["uncompressed_data"] = {"data": self.bytes_value(d, name)}
            elif kk == 2:
                raise DisasmError("a data block of a dictionary: not taken yet")
            else:
                raw = {}
                wd, d = compressed(r, checksum, raw)
                if len(d) > KEEP_ZSTD and 2 * len(raw["blocks"]) < len(d):
                    # long and compressing well: the Zstandard blocks as they are
                    c = {"original_size_delta": raw["delta"]}
                    if raw["delta"] == 0:
                        c["original_size_shrink"] = raw["shrink"]
                    c["compression_params"] = {"window_descriptor": Hex(wd)}
                    c["data"] = self.put_file(self.named(f"data{n_data}.zst"), raw["blocks"])
                    if checksum:
                        c["checksum"] = raw["checksum"]
                    out["compressed_data"] = c
                else:
                    out["compressed_data"] = zdata(wd, self.bytes_value(d, name))
            return out
        if 0x61 <= ty <= 0x63:
            wd, d = compressed(r, True)
            if d[:1] == b"\x0d":
                rr = Reader(d, 1)
                lengths = [rr.leb() for _ in range(13)]
                streams, at = [], rr.at
                for n in lengths:
                    streams.append(d[at : at + n])
                    at += n
                streams.append(d[at:])
                m = wasmsplit.join(streams)
            elif d[:1] == b"\x00":
                m = d
            else:
                raise DisasmError("a module block of neither form")
            h = hashlib.new("sha512_256", m).hexdigest()
            name = self.known.get(h, h)
            self.modules.append(name)
            return {"compressed_data": zdata(wd, self.put_file(f"{name}.wasm", m, module=True))}
        if 0x64 <= ty <= 0x67:
            wd, d = compressed(r, True)
            return {"compressed_data": zdata(wd, self.bytes_value(d, self.named(f"resource{index}.bin")))}
        if 0x70 <= ty <= 0x77:
            out = {}
            if ty & 4:
                raise DisasmError("a formula block of a dictionary: not taken yet")
            r.leb()  # num_outputs, inferred
            wd, d = compressed(r, True)
            out["formula_data"] = zdata(wd, self.formula(Reader(d), index))
            return out
        raise DisasmError(f"block type {ty:#x}: not taken yet")

    def formula(self, r, index):
        f = {}
        for key in ("block_ordinal_deltas", "resource_indices", "module_indices"):
            f[key] = [r.leb() for _ in range(r.leb())]
        insns = []
        n_lit = 0
        while r.left():
            op = r.take(1)[0]
            if op not in OPCODES:
                raise DisasmError(f"opcode {op:#x}")
            name = OPCODES[op]
            i = {"opcode": name}
            if name == "Literal":
                d = r.take(r.leb())
                i["literal_data"] = self.bytes_value(d, self.named(f"f{index}.lit{n_lit}.bin"))
                n_lit += 1
            elif name in ("ModuleBytes", "ResourceBytes"):
                k = "module" if name == "ModuleBytes" else "resource"
                i[f"{k}_bytes_{k}"] = r.leb()
                i[f"{k}_bytes_size"] = r.leb()
            elif name == "Swap":
                i["swap_depth"] = r.leb()
            elif name == "Slice":
                i["slice_block"], i["slice_start"], i["slice_length"] = r.leb(), r.leb(), r.leb()
            elif name == "Concatenate":
                i["concat_count"] = r.leb()
            elif name == "Pack":
                i["pack_count"] = r.leb()
            elif name == "Split":
                i["split_sizes"] = [r.leb() for _ in range(r.leb())]
            elif name == "Patch":
                i["patch_size"] = r.leb()
            elif name == "Apply":
                i["apply_module"] = r.leb()
                i["apply_resources"] = [r.leb() for _ in range(r.leb())]
                i["apply_params"] = r.take(r.leb())
                i["apply_memory_limit"] = r.leb()
                i["apply_task_limits"] = [r.leb() for _ in range(r.leb())]
                i["apply_num_inputs"] = r.leb()
                i["apply_output_sizes"] = [r.leb() for _ in range(r.leb())]
            elif name == "Checksum":
                i["checksum_value"] = r.take(8)
            insns.append(i)
        f["instructions"] = insns
        return f


def read_known(path):
    """The names of the modules in crates/aqr-modules/src/known.rs, by their hashes."""
    if not path or not os.path.exists(path):
        return {}
    text = open(path, encoding="utf-8").read()
    out = {}
    for m in re.finditer(r'name: "([^"]+)",\s*version: (\d+),\s*sha512_256: hex\("([0-9a-f]{64})"\)', text):
        out[m.group(3)] = f"{m.group(1).replace('/', '-')}@{m.group(2)}"
    return out


def main(argv):
    p = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    p.add_argument("archive")
    p.add_argument("--data", required=True, help="the directory of the files of the case")
    p.add_argument("--prefix", help="the name the files of the case start with (default: the archive's)")
    p.add_argument("--inline", type=int, default=128, help="the longest literal or data written in the case")
    p.add_argument("--known", default=KNOWN_RS)
    a = p.parse_args(argv)
    with open(a.archive, "rb") as f:
        b = f.read()
    prefix = a.prefix or os.path.splitext(os.path.basename(a.archive))[0]
    rel = os.path.basename(os.path.normpath(a.data))
    d = Disassembler(a.data, rel, prefix, a.inline, read_known(a.known))
    try:
        archive = d.archive(b)
    except (DisasmError, wasmsplit.SplitError, zstd.ZstdError) as e:
        print(f"{a.archive}: {e}", file=sys.stderr)
        return 1
    d.write_files()
    print(edn(archive))
    return 0


KNOWN_RS = os.path.join(os.path.dirname(os.path.abspath(__file__)), "../../crates/aqr-modules/src/known.rs")

if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
