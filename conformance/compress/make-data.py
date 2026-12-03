"""Makes the files of data/: inputs of the suite of compressors that are recompressible (gzip, zlib,
PNG, ZIP, tar, bzip2, xz, SQLite, WAV, PDF), from Python's standard library alone and the generators of
README.md ("The suite of compressors"). The bytes are committed, as the encoders vary by version of
Python and zlib; nothing here is read by the suite.

    python make-data.py

Python 3.14.
"""

import bz2
import gzip
import hashlib
import io
import lzma
import os
import sqlite3
import struct
import tarfile
import tempfile
import wave
import zipfile
import zlib

HERE = os.path.dirname(os.path.abspath(__file__))
WORDS = ["alpha", "beta", "gamma", "delta", "epsilon", "zeta", "eta", "theta", "iota", "kappa", "lambda", "mu",
         "nu", "xi", "omicron", "pi"]
SEPS = [" ", " ", ", ", ".\n"]


def random_bytes(n, seed):
    out = b"".join(hashlib.sha256(seed.to_bytes(8, "big") + i.to_bytes(8, "big")).digest() for i in range(-(-n // 32)))
    return out[:n]


def text(n, seed):
    r = random_bytes(n * 2 + 64, seed)  # (every word takes two bytes and at least 2 characters)
    out, i = bytearray(), 0
    while len(out) < n:
        out += (WORDS[r[i] % 16] + SEPS[r[i + 1] % 4]).encode()
        i += 2
    return bytes(out[:n])


def png(w, h, seed):
    r = random_bytes(w * h, seed)
    raw = b"".join(b"\0" + bytes((x * 4 + y + r[y * w + x // 3] % 3) & 255 for x in range(w * 3)) for y in range(h))

    def chunk(t, data):
        return struct.pack(">I", len(data)) + t + data + struct.pack(">I", zlib.crc32(t + data))

    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0)) + \
        chunk(b"IDAT", zlib.compress(raw, 6)) + chunk(b"IEND", b"")


def make_zip(compression, level):
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w", compression, compresslevel=level) as z:
        def info(name):
            i = zipfile.ZipInfo(name, (2020, 1, 2, 3, 4, 6))
            i.compress_type = compression
            return i

        for i in range(5):
            z.writestr(info(f"member{i}.txt"), text(4000 + i, 100 + i))
        z.writestr(info("dir/"), b"")
        z.writestr(info("dir/nested.bin"), random_bytes(1500, 7))
    return buf.getvalue()


def make_tar(mode):
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode=mode, format=tarfile.USTAR_FORMAT) as t:
        for i in range(4):
            data = text(3000 + i, 200 + i)
            info = tarfile.TarInfo(f"file{i}.txt")
            info.size, info.mtime, info.mode = len(data), 1_600_000_000, 0o644
            t.addfile(info, io.BytesIO(data))
    return buf.getvalue()


def make_sqlite():
    path = tempfile.mktemp(suffix=".db")
    try:
        db = sqlite3.connect(path)
        db.execute("create table t (id integer primary key, name text, body text)")
        db.executemany("insert into t values (?, ?, ?)", [(i, f"name{i}", text(100, 300 + i).decode()) for i in range(120)])
        db.commit()
        db.close()
        return open(path, "rb").read()
    finally:
        os.remove(path)


def make_wav():
    buf = io.BytesIO()
    r = random_bytes(8000, 9)
    with wave.open(buf, "wb") as w:
        w.setnchannels(1)
        w.setsampwidth(2)
        w.setframerate(8000)
        w.writeframes(b"".join(struct.pack("<h", int(8000 * __import__("math").sin(i / 9) + r[i] % 64 - 32)) for i in range(8000)))
    return buf.getvalue()


def make_pdf():
    content = zlib.compress(b"BT /F1 12 Tf 72 720 Td (" + text(300, 11).replace(b"\n", b" ") + b") Tj ET", 9)
    objs = [b"<< /Type /Catalog /Pages 2 0 R >>", b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>",
            b"<< /Length %d /Filter /FlateDecode >>\nstream\n" % len(content) + content + b"\nendstream",
            b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>"]
    out, offsets = bytearray(b"%PDF-1.4\n"), []
    for i, o in enumerate(objs, 1):
        offsets.append(len(out))
        out += b"%d 0 obj\n" % i + o + b"\nendobj\n"
    xref = len(out)
    out += b"xref\n0 %d\n0000000000 65535 f \n" % (len(objs) + 1)
    for o in offsets:
        out += b"%010d 00000 n \n" % o
    out += b"trailer\n<< /Size %d /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n" % (len(objs) + 1, xref)
    return bytes(out)


FILES = {
    "gzip-6.gz": lambda: gzip.compress(text(60_000, 1), 6, mtime=0),
    "gzip-1.gz": lambda: gzip.compress(text(30_000, 2), 1, mtime=0),
    "zlib-9.zlib": lambda: zlib.compress(text(30_000, 3), 9),
    "image-gradient.png": lambda: png(96, 64, 4),
    "image-small.png": lambda: png(40, 40, 5),
    "deflate.zip": lambda: make_zip(zipfile.ZIP_DEFLATED, 6),
    "stored.zip": lambda: make_zip(zipfile.ZIP_STORED, None),
    "plain.tar": lambda: make_tar("w"),
    "text.tar.gz": lambda: make_tar("w:gz"),
    "text.tar.bz2": lambda: make_tar("w:bz2"),
    "text.bz2": lambda: bz2.compress(text(40_000, 6), 9),
    "text.xz": lambda: lzma.compress(text(40_000, 7)),
    "table.sqlite": make_sqlite,
    "tone.wav": make_wav,
    "page.pdf": make_pdf,
}

if __name__ == "__main__":
    os.makedirs(os.path.join(HERE, "data"), exist_ok=True)
    for name, make in FILES.items():
        data = make()
        with open(os.path.join(HERE, "data", name), "wb") as f:
            f.write(data)
        print(f"{name}: {len(data)} bytes")
