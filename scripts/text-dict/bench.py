"""Baselines for the registered dictionary "text-latin" (docs/shorthand-dictionaries.md).

Codes each file of the evaluation set's dev part (CORPUS/eval/dev/CATEGORY/, made by
build_eval.py) alone with zstd at level 3 (or --level), without a dictionary and with each of:

- brotli: RFC 7932's dictionary as raw content (fetched into the cache: measurement only);
- web, web+code, pd: 64 KiB dictionaries trained by zstd on samples of 1-64 KiB from the
  corpus. web: Common Crawl pages (CORPUS/cc/) in English and related languages; web+code: the
  same and Stack-Edu files of any license (CORPUS/pd/raw/); pd: only text whose bytes may be
  taken (CORPUS/pd/*.jsonl: USGPO, PEPs, Stack-Edu and Stack v2 HTML of CC0, Unlicense, 0BSD,
  MIT-0). Trained dictionaries carry entropy tables; NAME-raw is the end of one (its content
  less the tables, approximately) as raw content.

web+code against pd tells what text that may only be counted would be worth; trained
dictionaries are bounds, not candidates (their content is copied from the samples).
Each cand-NAME.bin in the cache (select.py's output) is measured too, as raw content.
CORPUS is F:/Data/aqr-corpus/text-dict unless given. Results are cached in
crates/aqr-compress/cache/text-dict/.
Usage: .venv/Scripts/python scripts/text-dict/bench.py [CORPUS] [--level=3] [--part=dev]
"""

import gzip
import json
import random
import sys
import urllib.request
from pathlib import Path

import zstandard as zs

ROOT = Path(__file__).resolve().parents[2]
CACHE = ROOT / "crates/aqr-compress/cache/text-dict"
ARGS = [a for a in sys.argv[1:] if not a.startswith("--")]
CORPUS = Path(ARGS[0] if ARGS else "F:/Data/aqr-corpus/text-dict")
# the level files are coded at (--level=N); dictionaries are trained at 3 whatever it is
LEVEL = next((int(a.split("=")[1]) for a in sys.argv[1:] if a.startswith("--level=")), 3)
TRAIN_LEVEL = 3
# the part of the evaluation set (--part=held: the final check, once)
PART = "eval/" + next((a.split("=")[1] for a in sys.argv[1:] if a.startswith("--part=")), "dev")
SIZE = 65536
SAMPLE_BYTES = 48 << 20  # of each training set
sys.path.insert(0, str(Path(__file__).resolve().parent))
from wet import LANGS  # noqa: E402  (the main languages of pages taken)
BROTLI = "https://raw.githubusercontent.com/google/brotli/master/c/common/dictionary.bin"


def wet_pages(path):
    with gzip.open(path, "rb") as f:
        while line := f.readline():
            if not line.startswith(b"WARC/"):
                continue
            headers = {}
            while (line := f.readline()) not in (b"\r\n", b""):
                k, _, v = line.decode("latin-1").partition(":")
                headers[k.strip().lower()] = v.strip()
            body = f.read(int(headers.get("content-length", 0)))
            if headers.get("warc-type") == "conversion":
                langs = headers.get("warc-identified-content-language", "").split(",")
                if langs[0] in LANGS:
                    yield body


def dolma(paths, keep=lambda r: True):
    for p in paths:
        opener = gzip.open if p.suffix == ".gz" else open
        with opener(p, "rt", encoding="utf-8") as f:
            for line in f:
                r = json.loads(line)
                if keep(r):
                    yield r["text"].encode()


def pieces(docs, budget, rng):
    """Samples of 1-64 KiB from `docs` (a longer one gives a random piece), `budget` bytes in all."""
    out, n = [], 0
    for d in docs:
        if len(d) < 1024:
            continue
        if len(d) > 65536:
            at = rng.randrange(len(d) - 65536)
            d = d[at : at + rng.randrange(1024, 65536)]
        out.append(d)
        n += len(d)
        if n >= budget:
            break
    return out


def mix(sources, budget, rng):
    """Samples from each of `sources` (an iterator of documents, a share of `budget`)."""
    out = []
    for docs, share in sources:
        out += pieces(docs, int(budget * share), rng)
    rng.shuffle(out)
    return out


def code_shards():
    return sorted((CORPUS / "pd/raw").glob("stackv2_edu_filtered-*.json.gz"))


def training_sets():
    rng = random.Random(20261213)
    wet = sorted((CORPUS / "cc").glob("*.wet.gz"))
    shards = code_shards()
    # each WET file and each shard (one language of code) an equal share
    web = lambda share: [(wet_pages(w), share / len(wet)) for w in wet]
    code_any = lambda share: [(dolma([s]), share / len(shards)) for s in shards]
    pd = CORPUS / "pd"
    return {
        "web": lambda: mix(web(1.0), SAMPLE_BYTES, rng),
        "web+code": lambda: mix(web(0.6) + code_any(0.4), SAMPLE_BYTES, rng),
        "pd": lambda: mix(
            [
                (dolma([pd / "usgpo.jsonl"]), 0.35),
                (dolma([pd / "peps.jsonl"]), 0.05),
                (dolma([pd / "stack-edu.jsonl"], lambda r: r["lang"] == "Markdown"), 0.2),
                (dolma([pd / "stack-edu.jsonl"], lambda r: r["lang"] != "Markdown"), 0.3),
                (dolma([pd / "stack-html.jsonl"]), 0.1),
            ],
            SAMPLE_BYTES,
            rng,
        ),
    }


def dictionaries():
    CACHE.mkdir(parents=True, exist_ok=True)
    out = {}
    b = CACHE / "brotli.bin"
    if not b.exists():
        b.write_bytes(urllib.request.urlopen(BROTLI).read())
    out["brotli"] = zs.ZstdCompressionDict(b.read_bytes(), dict_type=zs.DICT_TYPE_RAWCONTENT)
    for name, samples in training_sets().items():
        p = CACHE / f"{name}.dict"
        if not p.exists():
            s = samples()
            print(f"training {name}: {len(s)} samples, {sum(map(len, s)):,} B", file=sys.stderr)
            p.write_bytes(zs.train_dictionary(SIZE, s, level=TRAIN_LEVEL, threads=-1).as_bytes())
        d = p.read_bytes()
        out[name] = zs.ZstdCompressionDict(d)
        out[f"{name}-raw"] = zs.ZstdCompressionDict(d[-(SIZE - 4096) :], dict_type=zs.DICT_TYPE_RAWCONTENT)
    for p in sorted(CACHE.glob("cand-*.bin")):  # candidates of select.py, raw content
        out[p.stem] = zs.ZstdCompressionDict(p.read_bytes(), dict_type=zs.DICT_TYPE_RAWCONTENT)
    return out


def main():
    dicts = {"none": None, **dictionaries()}
    cats = sorted(p.name for p in (CORPUS / PART).iterdir())
    files, gone = {}, 0
    for c in cats:
        files[c] = []
        for p in sorted((CORPUS / PART / c).iterdir()):
            try:
                files[c].append(p.read_bytes())
            except OSError:  # (Defender takes some web pages away as they are written)
                gone += 1
    if gone:
        print(f"{gone} files of {PART} not readable, skipped", file=sys.stderr)
    rows = {}
    for name, d in dicts.items():
        c = zs.ZstdCompressor(level=LEVEL, dict_data=d, write_checksum=False, write_dict_id=False, write_content_size=False)
        rows[name] = {cat: sum(len(c.compress(x)) for x in xs) for cat, xs in files.items()}
    print(f"{PART}, each file alone, zstd -{LEVEL}: bytes without a dictionary, then the change with each.")
    print()
    print("| dictionary | " + " | ".join(f"{c} ({len(files[c])})" for c in cats) + " | all |")
    print("|---|" + "--:|" * (len(cats) + 1))
    base = rows["none"]
    total = sum(base.values())
    print("| none | " + " | ".join(f"{base[c]:,}" for c in cats) + f" | {total:,} |")
    for name, r in rows.items():
        if name != "none":
            cells = [f"{(r[c] / base[c] - 1) * 100:+.1f}%" for c in cats]
            print(f"| {name} | " + " | ".join(cells) + f" | {(sum(r.values()) / total - 1) * 100:+.1f}% |")


if __name__ == "__main__":
    main()
