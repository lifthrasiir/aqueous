"""Backtest of a dictionary for module blocks given in full (docs/shorthand-dictionaries.md).

Takes the Wasm modules of crates/aqr-modules/wasm (aqr-modules/wasm before it moved) at
snapshots of the history, trains zstd dictionaries on a snapshot's modules, and codes the
modules of each later snapshot that the earlier one does not have (those a shorthand block
could not name) at level 22, as aqr_archive::module_block_data does: the plain module and
its split form (aqr-common's example split-form), the block being the smaller.

Dictionaries: trained on the plain modules (P), on their split forms (S) or on both (M), with
entropy tables; "raw" is the end of M (its content, less the tables) as raw content.

Results are cached in crates/aqr-modules/cache/dict-backtest/ (blobs, dictionaries, sizes).
Usage: .venv/Scripts/python scripts/module_dict_backtest.py
"""

import json
import os
import subprocess
import sys
from multiprocessing import Pool
from pathlib import Path

import zstandard as zs

ROOT = Path(__file__).resolve().parent.parent
CACHE = ROOT / "crates/aqr-modules/cache/dict-backtest"
PATHS = ["crates/aqr-modules/wasm", "aqr-modules/wasm"]
# the last module change on or before each day (v0.0.20261028, v0.0.20261031, v0.0.20261105,
# v0.0.20261110 among them)
DAYS = ["2026-10-28", "2026-10-31", "2026-11-05", "2026-11-10", "2026-11-17", "2026-11-26", "2026-12-09"]
LEVEL = 22
DICTS = {"P64": ("plain", 65536), "S64": ("split", 65536), "M64": ("both", 65536), "M128": ("both", 131072)}
RAW_OF = {"M64raw": ("M64", 60000)}


def git(*args, **kw):
    return subprocess.run(["git", "-C", str(ROOT), *args], check=True, capture_output=True, **kw).stdout


def snapshot(day):
    rev = git("rev-list", "-1", f"--before={day} 23:59:59", "HEAD", "--", *PATHS, text=True).strip()
    mods = {}
    for line in git("ls-tree", "-r", rev, "--", *PATHS, text=True).splitlines():
        meta, path = line.split("\t")
        if path.endswith(".wasm"):
            mods[Path(path).stem] = meta.split()[2]
    return rev, mods


def blobs(shas):
    """Writes each blob as BLOB.wasm and its split form as BLOB.split where it splits."""
    d = CACHE / "blobs"
    d.mkdir(parents=True, exist_ok=True)
    new = [s for s in shas if not (d / f"{s}.wasm").exists()]
    for s in new:
        (d / f"{s}.wasm").write_bytes(git("cat-file", "blob", s))
    if new:
        exe = ROOT / "target/release/examples/split-form.exe"
        if not exe.exists():
            exe = exe.with_suffix("")
        for i in range(0, len(new), 100):
            subprocess.run([str(exe), *(str(d / f"{s}.wasm") for s in new[i : i + 100])], check=True)


def form(sha, f):
    p = CACHE / "blobs" / f"{sha}.{'wasm' if f == 'plain' else 'split'}"
    return p.read_bytes() if p.exists() else None


def train(day, mods, name):
    p = CACHE / "dicts" / f"{day}-{name}.dict"
    if name in RAW_OF:
        base, n = RAW_OF[name]
        return (train(day, mods, base)[-n:], False)
    if not p.exists():
        kind, size = DICTS[name]
        samples = []
        for sha in sorted(set(mods.values())):
            for f in ["plain", "split"] if kind == "both" else [kind]:
                b = form(sha, f)
                if b is not None:
                    samples.append(b)
        d = zs.train_dictionary(size, samples, level=LEVEL, threads=-1)
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_bytes(d.as_bytes())
    return p.read_bytes()


_dicts = {}


def size(job):
    day, name, sha, f = job
    b = form(sha, f)
    if b is None:
        return job, None
    if name == "none":
        c = zs.ZstdCompressor(level=LEVEL, write_checksum=False, write_dict_id=False)
    else:
        key = (day, name)
        if key not in _dicts:
            raw = name in RAW_OF
            data = train(day, None, name)[0] if raw else (CACHE / "dicts" / f"{day}-{name}.dict").read_bytes()
            _dicts[key] = zs.ZstdCompressionDict(data, dict_type=zs.DICT_TYPE_RAWCONTENT if raw else zs.DICT_TYPE_AUTO)
        c = zs.ZstdCompressor(level=LEVEL, dict_data=_dicts[key], write_checksum=False, write_dict_id=False)
    return job, len(c.compress(b))


def main():
    CACHE.mkdir(parents=True, exist_ok=True)
    snaps = {day: snapshot(day) for day in DAYS}
    blobs(sorted({s for _, mods in snaps.values() for s in mods.values()}))
    for day in DAYS[:-1]:
        for name in DICTS:
            train(day, snaps[day][1], name)
    names = ["none", *DICTS, *RAW_OF]

    cache_file = CACHE / "sizes.json"
    sizes = json.loads(cache_file.read_text()) if cache_file.exists() else {}
    jobs = set()
    pairs = []
    for i, t in enumerate(DAYS[:-1]):
        tset = set(snaps[t][1].values())
        for u in DAYS[i + 1 :]:
            new = sorted({s for s in snaps[u][1].values() if s not in tset})
            pairs.append((t, u, new))
            for sha in new:
                for f in ["plain", "split"]:
                    jobs.add(("-", "none", sha, f))
                    for n in names[1:]:
                        jobs.add((t, n, sha, f))
    todo = [j for j in sorted(jobs) if "|".join(j) not in sizes]
    print(f"{len(todo)} of {len(jobs)} sizes to code", file=sys.stderr)
    with Pool(os.cpu_count()) as pool:
        for k, (job, n) in enumerate(pool.imap_unordered(size, todo, chunksize=4)):
            sizes["|".join(job)] = n
            if k % 200 == 199:
                cache_file.write_text(json.dumps(sizes))
    cache_file.write_text(json.dumps(sizes))

    def get(t, n, sha, f):
        return sizes["|".join(("-" if n == "none" else t, n, sha, f))]

    print(f"Snapshots: " + ", ".join(f"{d} {snaps[d][0][:8]} ({len(snaps[d][1])} modules)" for d in DAYS))
    print()
    print("Modules of U not in T, zstd -22; block = the smaller of plain and split form, as written.")
    print("Each cell: total block bytes with T's dictionary vs. none.")
    print()
    print("| T | U | new | plain, none | split, none | block, none | " + " | ".join(f"block, {n}" for n in names[1:]) + " |")
    print("|---|---|--:|--:|--:|--:|" + "--:|" * (len(names) - 1))
    for t, u, new in pairs:
        if not new:
            continue

        def total(n, fs, pick=min):
            s = 0
            for sha in new:
                v = [get(t, n, sha, f) for f in fs]
                s += pick([x for x in v if x is not None])
            return s

        plain = total("none", ["plain"])
        split = total("none", ["split", "plain"], pick=lambda v: v[0])  # (plain where it doesn't split)
        block = total("none", ["plain", "split"])
        cells = [f"{(total(n, ['plain', 'split']) / block - 1) * 100:+.1f}%" for n in names[1:]]
        print(f"| {t} | {u} | {len(new)} | {plain:,} | {split:,} | {block:,} | " + " | ".join(cells) + " |")

    print()
    print("Forms crossed, T = each, U = the last snapshot: total bytes of the form vs. none of that form.")
    print()
    print("| T | form | " + " | ".join(names[1:]) + " |")
    print("|---|---|" + "--:|" * (len(names) - 1))
    for t, u, new in pairs:
        if u != DAYS[-1]:
            continue
        both = [s for s in new if form(s, "split") is not None]
        for f in ["plain", "split"]:
            base = sum(get(t, "none", s, f) for s in both)
            cells = [f"{(sum(get(t, n, s, f) for s in both) / base - 1) * 100:+.1f}%" for n in names[1:]]
            print(f"| {t} | {f} ({len(both)}) | " + " | ".join(cells) + " |")


if __name__ == "__main__":
    main()
