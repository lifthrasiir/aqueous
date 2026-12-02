"""Makes the cases of real modules, `cases/real-*.edn`: archives of aqr applying its own modules.

    python real-cases.py [--aqr CMD] [NAME...]

Each case is a file of the repository archived alone by aqr (`-Z no-smaller`, so that the
modules are applied however small the file is), disassembled (disassemble.py) and interpreted to
the file: the modules aqr applied to it run on the inputs, parameters and limits aqr gave them.
The modules go to `cases/data/modules/` in the stored form, named by the table of
crates/aqr-modules (`NAME@VERSION.wasm`): they stay as they were when the case was made, run as
WebAssembly by a decompressor that doesn't know them (aqr included, once they are rebuilt).
The rest of a case goes to `cases/data/real/NAME/`, the file as `content.EXT`: a file made for
the case (not of a fixture) is kept there alone, its SOURCES entry naming it.

NAME (without `real-`) makes that case again; none, all of SOURCES. A module that aqr no longer
applies to its file is an error. Needs Python 3.14 and aqr (`cargo aqr` by default).
"""

import argparse
import datetime
import os
import shlex
import shutil
import subprocess
import sys
import tempfile

import disassemble

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.normpath(os.path.join(HERE, "../.."))
CASES = os.path.join(HERE, "../cases")

# name -> (the file, from the root of the repository; the modules it is the case of)
SOURCES = {
    "ac3-div3": ("codecs/aqr-div3/tests/data/divx3-ac3.avi", ["ac3-recons", "div3-recons"]),
    "azo": ("codecs/aqr-egg/tests/data/azonumbers.egg", ["azo-recons", "log-recons"]),
    "b2t-quopri": ("codecs/aqr-b2t/tests/data/perl.eml", ["b2t-recons-quopri"]),
    "bcj-arm": ("codecs/aqr-lzma/tests/data/filter-arm.xz", ["bcj-arm", "lzma2-recons"]),
    "bcj-arm64": ("codecs/aqr-7z/tests/data/filter-arm64.7z", ["bcj-arm64"]),
    "bcj-armthumb": ("codecs/aqr-lzma/tests/data/filter-armthumb.xz", ["bcj-armthumb"]),
    "bcj-delta": ("codecs/aqr-lzma/tests/data/filter-delta.xz", ["bcj-delta"]),
    "bcj-ia64": ("codecs/aqr-lzma/tests/data/filter-ia64.xz", ["bcj-ia64"]),
    "bcj-powerpc": ("codecs/aqr-lzma/tests/data/filter-powerpc.xz", ["bcj-powerpc"]),
    "bcj-riscv": ("codecs/aqr-lzma/tests/data/filter-riscv.xz", ["bcj-riscv"]),
    "bcj-sparc": ("codecs/aqr-lzma/tests/data/filter-sparc.xz", ["bcj-sparc"]),
    "bcj-swap2": ("codecs/aqr-7z/tests/data/filter-swap2.7z", ["bcj-swap2"]),
    "bcj-x86": ("codecs/aqr-lzma/tests/data/filter-x86.xz", ["bcj-x86"]),
    "bcj2": ("codecs/aqr-7z/tests/data/filter-bcj2.7z", ["bcj2", "exe-recons/x86", "lzma-recons"]),
    "bundle": ("crates/aqr-unpack/tests/data/tree.tar.lzma", ["bundle-recons"]),
    "bz2": ("codecs/aqr-bz2/tests/data/three-9.bz2", ["bz2-recons"]),
    "bz2-alz": ("codecs/aqr-alz/tests/data/bzip2_dlz.alz", ["bz2-alz-recons"]),
    "exe-arm64": ("codecs/aqr-bundle/tests/data/macos.a", ["exe-recons/arm64"]),
    "fits-image": ("codecs/aqr-fits/tests/data/f32.fits", ["fits-recons-image"]),
    "fits-rice": ("codecs/aqr-fits/tests/data/u8.fits.fz", ["fits-recons-rice"]),
    "flac": ("codecs/aqr-flac/tests/data/u8_mono.flac", ["flac-recons"]),
    "flate": ("codecs/aqr-egg/tests/data/directories.egg", ["flate-set"]),
    "gif": ("codecs/aqr-gif/tests/data/dup-box2.gif", ["gif-recons"]),
    "git-pack": ("codecs/aqr-git/tests/data/small.pack", ["git-pack-recons"]),
    "hdf5-float": ("codecs/aqr-hdf5/tests/data/sb3-dense.h5", ["hdf5-recons-float"]),
    "ima": ("codecs/aqr-raw/tests/ima/sox_mono.wav", ["ima-recons"]),
    "jpeg": ("codecs/aqr-jpeg/tests/data/gradient.jpg", ["jpeg-recons"]),
    "jsonl": ("codecs/aqr-lz4/tests/data/small-a1.mozlz4", ["jsonl-recons", "lz4-recons"]),
    "leveldb": ("codecs/aqr-snappy/tests/data/table-crc.ldb", ["leveldb-recons"]),
    "lha": ("codecs/aqr-lha/tests/data/unix_h2_lh7.lzh", ["lha-recons"]),
    "lz4": ("codecs/aqr-lz4/tests/data/tiny0-a1.mozlz4", ["lz4-recons"]),
    "lzma": ("codecs/aqr-lzma/tests/data/empty-p6.lzma", ["lzma-recons"]),
    "lzma2": ("crates/aqr-unpack/tests/data/one.txt.xz", ["lzma2-recons", "log-recons"]),
    "lzo": ("codecs/aqr-lzo/tests/data/mixed.9.lzo", ["lzo-recons", "recs-fields"]),
    "lzx": ("codecs/aqr-wim/tests/data/lzx.wim", ["lzx-recons"]),
    "mp3": ("codecs/aqr-mp3/tests/data/lsf8.mp3", ["mp3-recons"]),
    "msadpcm": ("codecs/aqr-raw/tests/msadpcm/ffmpeg_mono.wav", ["msadpcm-recons"]),
    "mszip": ("codecs/aqr-mszip/tests/data/small.cab", ["mszip-recons"]),
    "ogg": ("codecs/aqr-ogg/tests/data/grouped.ogg", ["ogg-recons", "vorbis-recons"]),
    "pcm": ("codecs/aqr-raw/tests/data/u8_mono.wav", ["pcm-recons"]),
    "pdf": ("codecs/aqr-pdf/tests/data/enc-rc4-40.pdf", ["pdf-recons"]),
    "prores": ("codecs/aqr-prores/tests/data/ks-interlaced.mov", ["prores-recons"]),
    "rar3": ("codecs/aqr-rar/tests/data/r4_rgb.rar", ["rar3-recons", "raster-recons"]),
    "rar5": ("crates/aqr-unpack/tests/data/tree-rar5.rar", ["rar5-recons"]),
    "wrt": ("codecs/aqr-bz2/tests/data/text-1.bz2", ["wrt-recons"]),
    "zip": ("crates/aqr-unpack/tests/data/skip.zip", ["zip-recons"]),
}


def make(name, src, wanted, aqr, today):
    with open(os.path.join(ROOT, src), "rb") as f:
        source = f.read()  # (before its directory is made again, for a file made for the case)
    with tempfile.TemporaryDirectory() as tmp:
        path = os.path.join(tmp, os.path.basename(src))
        with open(path, "wb") as f:
            f.write(source)
        out = os.path.join(tmp, "a.aqr")
        subprocess.run([*aqr, "-f", "-q", "-Z", "no-smaller", "-o", out, path], check=True, cwd=ROOT)
        with open(out, "rb") as f:
            b = f.read()
    data = os.path.join(CASES, "data/real", name)
    shutil.rmtree(data, ignore_errors=True)
    d = disassemble.Disassembler(
        data, f"data/real/{name}", "", 128, disassemble.read_known(disassemble.KNOWN_RS),
        os.path.join(CASES, "data/modules"), "data/modules",
    )
    archive = d.archive(b)
    applied = sorted(set(d.modules))
    missing = [m for m in wanted if not any(a.split("@")[0] == m.replace("/", "-") for a in applied)]
    if missing:
        raise disassemble.DisasmError(f"{src}: aqr applies {', '.join(applied)}, not {', '.join(missing)}")
    # (named as the file, which aqr may recognize by its extension)
    content = d.put_file("content" + os.path.splitext(src)[1], source)
    d.write_files()
    case = {
        "title": f"Real modules: {', '.join(applied)}",
        "spec": ["#F34", "#M50", "#G3"],
        "level": 2,
        "archive": archive,
        "interpreted": {"root": {"content": content}},
    }
    with open(os.path.join(CASES, f"real-{name}.edn"), "w", encoding="utf-8") as f:
        f.write(f"# {src} as aqr archived it alone on {today}, -Z no-smaller: the modules it applied\n")
        f.write(f"# run as they were then. Made by tools/real-cases.py; make it again rather than edit it.\n")
        f.write(disassemble.edn(case) + "\n")
    print(f"real-{name}: {', '.join(applied)}")


def main(argv):
    p = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    p.add_argument("--aqr", default="cargo aqr", help="the command of aqr (default: cargo aqr)")
    p.add_argument("names", nargs="*")
    a = p.parse_args(argv)
    for n in a.names:
        if n not in SOURCES:
            p.error(f"no case {n!r}")
    today = datetime.date.today().isoformat()
    failed = 0
    for name in a.names or SOURCES:
        src, wanted = SOURCES[name]
        try:
            make(name, src, wanted, shlex.split(a.aqr), today)
        except (disassemble.DisasmError, subprocess.CalledProcessError) as e:
            print(f"real-{name}: {e}", file=sys.stderr)
            failed += 1
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
