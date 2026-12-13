"""Assembles a candidate of the dictionary "text" from the strings the counting tool found frequent
(CORPUS/count/counted.tsv: in at least 50 independent sources, at most 48 bytes; its groups
web, html, code as sources.py writes them).

A string of L bytes in a share p of a group's documents is scored, for that group,
p * (GAIN * L - COST): what a match into the dictionary saves against literals, once per file.
Each group fills its share of the dictionary (WEIGHTS) by its own scores per byte, skipping strings
the dictionary holds already; then all are placed by score per byte, the best the nearest to the
data (zstd codes offsets from the end of the dictionary), each overlapping those after it where it
can. Writes the dictionary (raw content) to OUT, and beside it OUT.tsv, the strings taken with
their document frequencies and groups: the dictionary's provenance.

Usage: .venv/Scripts/python scripts/text-dict/select.py OUT [--size 65536] [--gain 1] [--cost 1]
    [--weights 0.25,0.25,0.5] [--min-len 4]
"""

import argparse
import os
import pickle
import re
import sys
from pathlib import Path

CORPUS = Path(os.environ.get("CORPUS", "F:/Data/aqr-corpus/text-dict"))
GROUPS = ["web", "html", "code"]


def unescape(s):
    def sub(m):
        t = m.group(1)
        return {"\\": b"\\", "t": b"\t", "n": b"\n", "r": b"\r"}.get(t) or bytes([int(t[1:], 16)])

    out, at = b"", 0
    for m in re.finditer(r"\\(\\|t|n|r|x[0-9a-f]{2})", s):
        out += s[at : m.start()].encode() + sub(m)
        at = m.end()
    return out + s[at:].encode()


def documents(path):
    """The number of documents of a counting input."""
    n, at, size = 0, 0, os.path.getsize(path)
    with open(path, "rb") as f:
        while at < size:
            f.seek(at)
            at += 4 + int.from_bytes(f.read(4), "little")
            n += 1
    return n


def candidates(min_len):
    """(string, df, its shares of each group's documents) of counted.tsv, cached beside it."""
    tsv, cache = CORPUS / "count/counted.tsv", CORPUS / f"count/counted-{min_len}.pickle"
    if cache.exists() and cache.stat().st_mtime > tsv.stat().st_mtime:
        return pickle.loads(cache.read_bytes())
    n_docs = [documents(CORPUS / f"count/{g}.bin") for g in GROUPS]
    out = []
    with open(tsv, encoding="utf-8") as f:
        for line in f:
            df, _, dfs, s = line.rstrip("\n").split("\t", 3)
            b = unescape(s)
            if len(b) >= min_len:
                out.append((b, int(df), tuple(int(n) / t for n, t in zip(dfs.split(","), n_docs))))
    cache.write_bytes(pickle.dumps(out))
    return out


def main():
    a = argparse.ArgumentParser()
    a.add_argument("out")
    a.add_argument("--size", type=int, default=65536)
    # (cost / gain from 0.5 to 2 alike at level 3, 0.5 to 1 the best at 22; 4.3 and above worse)
    a.add_argument("--gain", type=float, default=1.0)
    a.add_argument("--cost", type=float, default=1.0)
    a.add_argument("--min-len", type=int, default=4)
    a.add_argument("--weights", default="0.25,0.25,0.5", help="shares of the dictionary of the groups " + ",".join(GROUPS))
    args = a.parse_args()
    weights = [float(w) for w in args.weights.split(",")]
    cands = candidates(args.min_len)
    print(f"{len(cands)} candidates", file=sys.stderr)

    ranked = []  # each group's candidates by its scores per byte
    for g in range(len(GROUPS)):
        scored = []
        for b, df, shares in cands:
            score = shares[g] * (args.gain * len(b) - args.cost)
            if score > 0:
                scored.append((score / len(b), score, df, b))
        scored.sort(key=lambda c: (-c[0], c[3]))
        ranked.append(scored)

    def assemble(scale):
        # Each group fills its share by its own scores, skipping what the dictionary holds already.
        picks, pool = [], b""
        for g, w in sorted(enumerate(weights), key=lambda x: -x[1]):
            budget = scale * args.size * w / sum(weights)
            for per_byte, score, df, b in ranked[g]:
                if budget <= 0:
                    break
                if b in pool:
                    continue
                pool += b"\0" + b
                budget -= len(b)
                picks.append((per_byte, score, df, GROUPS[g], b))
        # Placed by score per byte, the best the nearest to the data: built from the far end, each
        # string before the ones placed so far, overlapping them where it can.
        picks.sort(key=lambda c: (c[0], c[4]))
        text = b""
        for _, _, _, _, b in picks:
            if b in text:
                continue
            k = next((k for k in range(min(len(b), len(text)) - 1, 0, -1) if b.endswith(text[:k])), 0)
            text = b[: len(b) - k] + text
        return picks, text

    # (shares count strings in full, overlaps make the dictionary shorter: scaled until it fills)
    scale = 1.0
    for _ in range(6):
        picks, text = assemble(scale)
        if len(text) >= args.size:
            break
        scale *= args.size / len(text) * 1.02
    text = text[len(text) - args.size :] if len(text) > args.size else text
    Path(args.out).write_bytes(text)
    with open(args.out + ".tsv", "w", encoding="utf-8") as f:
        f.write("df\tgroup\tscore\tstring\n")
        for _, score, df, g, b in reversed(picks):
            f.write(f"{df}\t{g}\t{score:.6f}\t{b.decode('utf-8', 'backslashreplace').encode('unicode_escape').decode()}\n")
    print(f"{len(picks)} strings, {len(text):,} B", file=sys.stderr)


if __name__ == "__main__":
    main()
