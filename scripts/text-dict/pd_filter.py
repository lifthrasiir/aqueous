"""Keeps the records of Common Pile shards (Dolma JSON lines, gzip) whose license allows taking
their bytes into a public-domain work: public domain, CC0-1.0, Unlicense, 0BSD, MIT-0. For Stack
v2 that is every license detected in the repository. Writes them as JSON lines
{"id", "source", "license", "path", "lang", "text"} to OUT.jsonl.
Usage: python -I pd_filter.py OUT.jsonl SHARD.json.gz..."""

import gzip
import json
import sys

FREE = {"public domain", "cc0-1.0", "unlicense", "0bsd", "mit-0"}


def licenses(md):
    if "detected_licenses" in md:  # Stack v2: the repository's, as detected
        return [l.lower() for l in md.get("detected_licenses") or []]
    return [str(md.get("license", "")).lower()]


def main():
    kept = seen = 0
    with open(sys.argv[1], "w", encoding="utf-8") as out:
        for shard in sys.argv[2:]:
            with gzip.open(shard, "rt", encoding="utf-8") as f:
                for line in f:
                    r = json.loads(line)
                    md = r.get("metadata") or {}
                    ls = licenses(md)
                    seen += 1
                    if ls and all(l in FREE for l in ls):
                        kept += 1
                        rec = {
                            "id": r["id"],
                            "source": r.get("source"),
                            "license": ls,
                            "path": md.get("path") or md.get("url"),
                            "lang": md.get("language"),
                            "text": r["text"],
                        }
                        out.write(json.dumps(rec, ensure_ascii=False) + "\n")
    print(f"{sys.argv[1]}: kept {kept} of {seen}", file=sys.stderr)


main()
