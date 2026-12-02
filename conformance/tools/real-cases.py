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

# name -> (the file, from the root of the repository; the modules it is the case of; options of
# aqr besides -Z no-smaller, if any). A file made for its case (`conformance/cases/data/real/NAME/content.EXT`) tells how it was made.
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
    # made for the cases
    "astc": ("conformance/cases/data/real/astc/content.astc", ["astc-recons"]),  # an .astc of 4x4 blocks, 32x32, random blocks
    "bc6h": ("conformance/cases/data/real/bc6h/content.dds", ["bc6h-recons"]),  # a DDS (DX10, BC6H_UF16), random blocks
    "bc7": ("conformance/cases/data/real/bc7/content.dds", ["bc7-recons"]),  # a DDS (DX10, BC7_UNORM), random blocks
    "bcn": ("conformance/cases/data/real/bcn/content.dds", ["bcn-recons"]),  # a DDS of DXT1, 32x32, random BC1 blocks
    "etc": ("conformance/cases/data/real/etc/content.pvr", ["etc-recons"]),  # a PVR v3 of ETC1, random blocks
    "pvrtc": ("conformance/cases/data/real/pvrtc/content.pvr", ["pvrtc-recons"]),  # a PVR v3 of PVRTC 4bpp RGBA, random blocks
    "png": ("conformance/cases/data/real/png/content.png", ["png-recons"]),  # a 64x64 RGB gradient, filter 1, zlib level 6
    "png-set": ("conformance/cases/data/real/png-set/content.zip", ["png-set"]),  # a stored ZIP of 4 PNGs of one picture, each with a rectangle inverted
    "psd": ("conformance/cases/data/real/psd/content.psd", ["psd-recons"]),  # a 32x24 RGB PSD without layers, its composite PackBits
    "raster-16": ("conformance/cases/data/real/raster-16/content.pgm", ["raster-recons-16"]),  # a 40x32 16-bit P5 PGM, a gradient with noise
    "jpeg-lossless": ("conformance/cases/data/real/jpeg-lossless/content.dng", ["jpeg-lossless-recons"]),  # a TIFF of a lossless JPEG (SOF3, 12-bit, 2 components)
    "clip": ("conformance/cases/data/real/clip/content.clip", ["clip-recons"]),  # a CSFCHUNK file of two one-plane 256x256 tiles, zlib level 1
    "mca": ("conformance/cases/data/real/mca/content.mca", ["mca-recons"]),  # a region of 2 chunks of NBT sections (not real game data), zlib level 6
    "dh-lods": ("conformance/cases/data/real/dh-lods/content.sqlite", ["dh-lods"]),  # 2 levels of FullData by codecs/aqr-minecraft/tests/common/dh.rs, database(2)
    "tensors": ("conformance/cases/data/real/tensors/content.safetensors", ["tensors-recons"]),  # one BF16 tensor of 8192 gaussian values
    "recs-floats": ("conformance/cases/data/real/recs-floats/content.bin", ["recs-floats"]),  # 1100 records of 16 bytes: a u32 counter, three smooth floats
    "fasta": ("conformance/cases/data/real/fasta/content.fa", ["fasta-recons"]),  # 3 random ACGT records with a run of N, 60 columns
    "xsv": ("conformance/cases/data/real/xsv/content.tsv", ["xsv-recons"]),  # a numeric TSV of 8 columns, 300 rows
    "xml": ("conformance/cases/data/real/xml/content.xml", ["xml-recons"]),  # 570 records of <item>: aqr takes XML from 64 KiB
    "b2t": ("conformance/cases/data/real/b2t/content.eml", ["b2t-recons"]),  # a MIME mail of 3000 random bytes in base64
    "wrt-hangul": ("conformance/cases/data/real/wrt-hangul/content.txt", ["wrt-recons-hangul"]),  # 256 KiB of Korean sentences from word lists
    "gettext": ("conformance/cases/data/real/gettext/content.mo", ["gnu-gettext-recons"]),  # a .mo as msgfmt lays it out, a plural entry
    "sqlite": ("conformance/cases/data/real/sqlite/content.db", ["sqlite-recons"]),  # 300 rows by Python"s sqlite3, pages of 1 KiB, an index
    "asar": ("conformance/cases/data/real/asar/content.asar", ["asar-recons"]),  # an Electron asar with SHA-256 integrity
    "fits-table": ("conformance/cases/data/real/fits-table/content.fits", ["fits-recons-table"]),  # a BINTABLE of 100 rows (J, E, D, 8A)
    "git-pack-index": ("conformance/cases/data/real/git-pack-index/content.tar", ["git-pack-index-recons"]),  # a tar of a pack, its .idx and .rev by git repack -ad
    "zstd-frames": ("conformance/cases/data/real/zstd-frames/content.db", ["zstd-frames"]),  # SQLite of 16 blobs, zstd frames of level 3
    "bvx": ("conformance/cases/data/real/bvx/content.dmg", ["bvx-recons"]),  # a ULFO DMG of HFS+ by hdiutil, one text file
    "ntfs": ("conformance/cases/data/real/ntfs/content.img", ["lznt1-recons", "xpress-recons"]),  # an NTFS volume of an LZNT1 file and 3 WOF files (XPRESS 4K, 8K, 16K)
    "macho": ("conformance/cases/data/real/macho/content.bin", ["exe-recons/macho-symtab", "exe-recons/macho-codesign"]),  # an arm64 Mach-O of 400 long-named C functions, signed ad hoc
    "dwarf": ("conformance/cases/data/real/dwarf/content.bin", ["dwarf-info", "dwarf-apple"]),  # the DWARF of a dSYM of an arm64 C program (dsymutil --accelerator=Apple)
    "arm64-remap": ("conformance/cases/data/real/arm64-remap/content.tar", ["exe-recons/arm64-remap", "exe-recons/arm64-delta"], ["-b", "16K"]),  # two arm64 builds of a program, the second with 4 functions more
    "x86-remap": ("conformance/cases/data/real/x86-remap/content.tar", ["exe-recons/x86-remap"], ["-b", "16K"]),  # the same of x86-64, 600 small functions
    "pe-reloc": ("conformance/cases/data/real/pe-reloc/content.exe", ["exe-recons/pe-reloc"]),  # a PE of x86-64 with tables of pointers, by clang and rust-lld
    "cil": ("conformance/cases/data/real/cil/content.dll", ["exe-recons/cil"]),  # an IL-only ECMA-335 assembly of 41 methods, written by a script
    "pdb": ("conformance/cases/data/real/pdb/content.pdb", ["pdb-msf", "pdb-types"]),  # an MSF 7.00 PDB of 400 structures, written by a script
    "obj": ("conformance/cases/data/real/obj/content.obj", ["obj-recons"]),  # random v, vt, vn and f lines
    "wasm": ("conformance/cases/data/real/wasm/content.wasm", ["wasm-recons"]),  # a no_std cdylib of wasm32 by rustc
    "bcj-swap4": ("conformance/cases/data/real/bcj-swap4/content.7z", ["bcj-swap4"]),  # 4 KiB of big-endian words, 7zz -m0=Swap4 -m1=LZMA
    "dex": ("conformance/cases/data/real/dex/content.dex", ["dex-recons"]),  # classes.dex of an APK of one smali class by apktool
    "arsc": ("conformance/cases/data/real/arsc/content.arsc", ["arsc-recons"]),  # resources.arsc of an APK of a strings.xml by apktool
}


def make(name, src, wanted, options, aqr, today):
    with open(os.path.join(ROOT, src), "rb") as f:
        source = f.read()  # (before its directory is made again, for a file made for the case)
    with tempfile.TemporaryDirectory() as tmp:
        path = os.path.join(tmp, os.path.basename(src))
        with open(path, "wb") as f:
            f.write(source)
        out = os.path.join(tmp, "a.aqr")
        subprocess.run([*aqr, "-f", "-q", "-Z", "no-smaller", *options, "-o", out, path], check=True, cwd=ROOT)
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
        f.write(f"# {src} as aqr archived it alone on {today}, {' '.join(['-Z no-smaller', *options])}: the modules it applied\n")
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
        src, wanted, *options = SOURCES[name]
        try:
            make(name, src, wanted, options[0] if options else [], shlex.split(a.aqr), today)
        except (disassemble.DisasmError, subprocess.CalledProcessError) as e:
            print(f"real-{name}: {e}", file=sys.stderr)
            failed += 1
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
