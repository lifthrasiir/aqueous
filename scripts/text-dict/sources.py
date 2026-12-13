"""Inputs of the counting tool (count/): documents as records of a u32 LE length and the bytes,
each standing for an independent source, so that a document frequency counts sources. Groups of
text that may only be counted, one input each:

- CORPUS/count/web.bin: Common Crawl pages as text (cc/*.wet.gz) whose main language is English
  or a related one, at most one per host, 250,000 at most (an equal share of each WET file);
- CORPUS/count/html.bin: Common Crawl pages as HTML (cc/*.warc.gz, which WET strips) whose main
  language is one of those (as cc/lang/, the WET of the same segments, tells), at most one per
  host, and Stack v2 HTML files of any
  license (pd/raw/), at most one per repository, 25,000 at most;
- CORPUS/count/code.bin: Stack-Edu files of any license (pd/raw/), Markdown among them, at most
  one per repository and language, 25,000 per shard at most.

And CORPUS/count/pd.bin, text whose bytes may be taken (pd/*.jsonl): Stack-Edu and Stack v2 HTML
of free licenses (every file: pd_filter.py keeps no repository), the PEPs, 40,000 USGPO documents.
Its frequencies tell what is common, not what may be taken.

Each document is its first 64 KiB. CORPUS is F:/Data/aqr-corpus/text-dict unless set.
Usage: .venv/Scripts/python scripts/text-dict/sources.py
"""

import gzip
import json
import os
import random
import re
import struct
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from wet import LANGS, languages, records, warc_html  # noqa: E402

CORPUS = Path(os.environ.get("CORPUS", "F:/Data/aqr-corpus/text-dict"))
MAX = 65536


class Out:
    def __init__(self, path):
        self.f = open(path, "wb")
        self.n = self.bytes = 0

    def put(self, text):
        b = text.encode("utf-8", "replace")[:MAX] if isinstance(text, str) else text[:MAX]
        if b:
            self.f.write(struct.pack("<I", len(b)) + b)
            self.n += 1
            self.bytes += len(b)


def web(out, cap=250_000):
    hosts = set()
    files = sorted((CORPUS / "cc").glob("*.wet.gz"))
    for p in files:  # (an equal share of each, so that every crawl is in)
        n = 0
        for url, langs, text in records(p):
            host = re.sub(r"^https?://([^/:]+).*", r"\1", url).lower().removeprefix("www.")
            if langs[:1] and langs[0] in LANGS and host not in hosts:
                hosts.add(host)
                out.put(text)
                n += 1
                if n >= cap // len(files):
                    break


def stack(out, paths, cap=None, keep=lambda r: True):
    """One file per repository and language of Dolma shards; every file of pd/*.jsonl."""
    for p in paths:
        seen, n = set(), 0
        opener = gzip.open if p.suffix == ".gz" else open
        with opener(p, "rt", encoding="utf-8") as f:
            for line in f:
                r = json.loads(line)
                if not keep(r):
                    continue
                md = r.get("metadata") or {}
                # (pd/*.jsonl has no repository: each file is kept)
                key = (md.get("repo_name") or r["id"], md.get("language") or r.get("lang"))
                if key in seen:
                    continue
                seen.add(key)
                out.put(r["text"])
                n += 1
                if cap and n >= cap:
                    break


def html(out):
    hosts = set()
    lang = languages(CORPUS / "cc")
    for p in sorted((CORPUS / "cc").glob("*.warc.gz")):
        for url, body in warc_html(p):
            host = re.sub(r"^https?://([^/:]+).*", r"\1", url).lower().removeprefix("www.")
            if host in hosts or lang.get(url) not in LANGS:
                continue
            body = body[:MAX]
            hosts.add(host)
            out.put(body)
    stack(out, sorted((CORPUS / "pd/raw").glob("stackv2_html_filtered-*.json.gz")), cap=25_000)


def code(out):
    stack(out, sorted((CORPUS / "pd/raw").glob("stackv2_edu_filtered-*.json.gz")), cap=25_000)


def main():
    d = CORPUS / "count"
    d.mkdir(exist_ok=True)
    for name, fill in [("web", web), ("html", html), ("code", code)]:
        out = Out(d / f"{name}.bin")
        fill(out)
        print(f"{name}.bin: {out.n} documents, {out.bytes:,} B", file=sys.stderr)
        out.f.close()

    if (d / "pd.bin").exists():
        return
    out = Out(d / "pd.bin")
    stack(out, [CORPUS / "pd/stack-edu.jsonl", CORPUS / "pd/stack-html.jsonl"])
    with open(CORPUS / "pd/peps.jsonl", encoding="utf-8") as f:
        for line in f:
            out.put(json.loads(line)["text"])
    rng = random.Random(20261213)
    with open(CORPUS / "pd/usgpo.jsonl", encoding="utf-8") as f:
        for line in f:
            if rng.random() < 40_000 / 326_617:
                out.put(json.loads(line)["text"])
    print(f"pd.bin: {out.n} documents, {out.bytes:,} B", file=sys.stderr)
    out.f.close()


if __name__ == "__main__":
    main()
