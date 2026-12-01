"""The metadata block of 2^20 entries of `cases/limits-entries.edn`: its Zstandard blocks, written
to `cases/data/entries-2-20.bin`, and the fields of its Compressed_Data printed.

The block is the first of its archive (right after the header magic): a directory `d`, 1024
directories in it and 1,047,551 in those (1023 in each but the last), named by number in two
characters, numbered breadth first.

Its 840 KB are nearly all of `entry_offsets` (2^20 offsets of u32, which S40 has be where the
entries are: no two alike): the parents and names take some KB. Records of one step of 2, 3 or
64 bytes compress no better. Python 3.14 (`compression.zstd`).
"""

import os
import sys

from compression import zstd

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from assemble import Assembler  # noqa: E402
from edn import loads  # noqa: E402
from xxh64 import xxh64  # noqa: E402

TOP = 1024
ALL = 1 << 20
DIGITS = "0123456789abcdefghijklmnopqrstuv"


def name(i):
    """Two characters of 32: names alike in length."""
    return DIGITS[i >> 5] + DIGITS[i & 31]


def case_text():
    names = ["d"] + [name(i) for i in range(TOP)]
    parents = [1] * TOP
    left = ALL - 1 - TOP
    for i in range(TOP):
        n = min(TOP - 1, left)
        names += [name(j) for j in range(n)]
        parents += [2 + i] * n
        left -= n
    assert left == 0 and len(names) == ALL
    entries = ", ".join(f'{{"entry_name": "{n}"}}' for n in names)
    meta = f'{{"entry_parents": [{", ".join(map(str, parents))}], "file_params": [], "entries": [{entries}]}}'
    return (
        '{"title": "", "spec": [], "archive": {"header_magic": "HEADER_MAGIC", "blocks": ['
        f'{{"type": 0x12, "data": {{"uncompressed_data": {{"data": {meta}}}}}}}'
        '], "footer_magic": "FOOTER_MAGIC"}, "interpreted": "invalid"}'
    )


def main():
    here = os.path.dirname(os.path.abspath(__file__))
    cases = os.path.join(here, "..", "cases")
    out = Assembler(cases).run(loads(case_text()))
    # the header magic, the type, a u32 size, the data and its checksum
    assert out[6] == 0x12
    size = int.from_bytes(out[7:11], "little")
    d = out[11 : 11 + size - 8]
    opts = {
        zstd.CompressionParameter.compression_level: 22,
        zstd.CompressionParameter.window_log: 24,
        zstd.CompressionParameter.content_size_flag: 0,
        zstd.CompressionParameter.checksum_flag: 0,
        zstd.CompressionParameter.dict_id_flag: 0,
    }
    c = zstd.ZstdCompressor(options=opts)
    frame = c.compress(d, mode=zstd.ZstdCompressor.FLUSH_FRAME)
    # (a frame header of no content size, no single segment, no dictionary: the magic, the frame
    # header descriptor and the window descriptor)
    assert frame[:4] == b"\x28\xb5\x2f\xfd" and frame[4] == 0
    blocks = frame[6:]
    with open(os.path.join(cases, "data", "entries-2-20.bin"), "wb") as f:
        f.write(blocks)
    print(f"decoded {len(d)} bytes, {len(blocks)} of blocks")
    print(f'"original_size_delta": {len(d) - len(blocks)},')
    print(f'"compression_params": {{"window_descriptor": {frame[5]:#x}}},')
    print(f"\"checksum\": h'{xxh64(d).to_bytes(8, 'little').hex()}',")


if __name__ == "__main__":
    main()
