"""Picks the evaluation set from eval/raw (fetch.sh evalset): text files of 1 KiB to 64 KiB, as
aqr meets them alone or in small archives, by category, into eval/dev/CAT/ and eval/held/CAT/
(the final check only: the repositories of HELD_REPOS, and about a fifth of the logs and hosts
by a hash), with eval/manifest.tsv.

Not taken: binaries (a NUL byte, or invalid UTF-8), minified or generated files, text where
bytes of 3- and 4-byte UTF-8 sequences (CJK and the like) are over 5%, duplicates.
Usage: .venv/Scripts/python scripts/text-dict/build_eval.py (CORPUS as fetch.sh)"""

import gzip
import hashlib
import os
import random
import re
import shutil
from collections import defaultdict
from pathlib import Path

HERE = Path(os.environ.get("CORPUS", "F:/Data/aqr-corpus/text-dict"))
RAW = HERE / "eval/raw"
MIN, MAX = 1024, 65536
PER_REPO = 60  # most files of a category taken from one repository
PER_CAT = 800
# the repositories held out, chosen so that every category has some (C++, Python, Rust, prose,
# Java with XML and HTML templates, YAML, JavaScript)
HELD_REPOS = {"fmtlib_fmt", "psf_requests", "BurntSushi_ripgrep", "rust-lang_book", "spring-projects_spring-petclinic",
              "kubernetes_examples", "expressjs_express"}

CODE = {".c", ".h", ".cc", ".cpp", ".hpp", ".go", ".java", ".kt", ".cs", ".js", ".mjs", ".ts", ".tsx", ".vue",
        ".py", ".rs", ".rb", ".php", ".swift", ".sh", ".zsh", ".bash", ".pl", ".lua", ".scala", ".css", ".scss"}
PROSE = {".md", ".rst", ".txt", ".adoc", ".markdown"}
CONFIG = {".json", ".yaml", ".yml", ".toml", ".xml", ".ini", ".cfg", ".gradle", ".properties", ".csproj", ".sln",
          ".editorconfig", ".plist"}
CONFIG_NAMES = {"makefile", "dockerfile", "cmakelists.txt", "gemfile", "rakefile", ".gitignore", ".gitattributes"}
SKIP = re.compile(r"(\.min\.|[-.]lock\b|package-lock\.json|/node_modules/|/vendor/|/third_party/|/\.git/)", re.I)


def category(rel):
    name = rel.name.lower()
    if name.startswith(("license", "licence", "copying", "notice", "unlicense")):
        return "license"
    if name in CONFIG_NAMES:
        return "config"
    ext = rel.suffix.lower()
    if "loghub" in rel.parts[0] and (ext == ".log" or name.endswith("_2k.log")):
        return "log"
    if ext in {".html", ".htm"}:
        return "html"
    if ext in CODE:
        return "code"
    if ext in PROSE:
        return "prose"
    if ext in CONFIG:
        return "config"
    return None


def acceptable(b):
    if not MIN <= len(b) <= MAX or b"\0" in b:
        return False
    try:
        b.decode("utf-8")
    except UnicodeDecodeError:
        return False
    leads = sum(1 for x in b if x >= 0xE0)  # lead bytes of 3- and 4-byte sequences
    return leads * 3 <= len(b) * 0.05


def repo_files():
    for repo in sorted((RAW / "repos").iterdir()):
        for dp, dns, fns in os.walk(repo):
            dns[:] = [d for d in dns if d != ".git"]
            for fn in fns:
                p = Path(dp) / fn
                rel = p.relative_to(RAW / "repos")
                if SKIP.search("/" + rel.as_posix()):
                    continue
                cat = category(rel)
                if cat == "log":
                    # loghub's samples are of 2,000 lines, mostly over 64 KiB: up to 8 pieces of
                    # 4 to 32 KiB each, cut at line ends
                    b, rng, at = p.read_bytes(), random.Random(rel.as_posix()), 0
                    for k in range(8):
                        end = b.find(b"\n", at + rng.randrange(4096, 32768))
                        if end < 0:
                            break
                        yield cat, rel.as_posix(), f"{rel.as_posix()}#{k}", b[at : end + 1]
                        at = end + 1
                elif cat:
                    yield cat, repo.name, rel.as_posix(), p


def warc_pages():
    """(url, body) of the HTML responses of the WARCs in eval/raw/warc."""
    for w in sorted((RAW / "warc").glob("*.warc.gz")):
        with gzip.open(w, "rb") as f:
            while True:
                line = f.readline()
                if not line:
                    break
                if not line.startswith(b"WARC/"):
                    continue
                headers = {}
                while (line := f.readline()) not in (b"\r\n", b""):
                    k, _, v = line.decode("latin-1").partition(":")
                    headers[k.strip().lower()] = v.strip()
                body = f.read(int(headers.get("content-length", 0)))
                if headers.get("warc-type") != "response":
                    continue
                http, _, payload = body.partition(b"\r\n\r\n")
                h = http.lower()
                if b"content-type: text/html" not in h or b"\r\ncontent-encoding:" in h:
                    continue
                yield headers.get("warc-target-uri", ""), payload


def main():
    rng = random.Random(20261213)
    cands = defaultdict(lambda: defaultdict(list))
    for cat, repo, rel, p in repo_files():
        cands[cat][repo].append((rel, p))
    for url, body in warc_pages():
        host = re.sub(r"^https?://([^/]+).*", r"\1", url)
        cands["web"][host].append((url, body))

    seen = set()
    out = HERE / "eval"
    for d in ("dev", "held"):
        shutil.rmtree(out / d, ignore_errors=True)
    rows = []
    for cat in sorted(cands):
        picked = []
        for src in sorted(cands[cat]):
            items = cands[cat][src][:]
            rng.shuffle(items)
            n = 0
            for name, x in items:
                if n == (1 if cat == "web" else PER_REPO):
                    break
                b = x if isinstance(x, bytes) else x.read_bytes()
                h = hashlib.sha256(b).digest()
                if h in seen or not acceptable(b):
                    continue
                seen.add(h)
                picked.append((src, name, b))
                n += 1
        rng.shuffle(picked)
        for i, (src, name, b) in enumerate(picked[:PER_CAT]):
            if cat in ("web", "log"):
                part = "held" if hashlib.sha256(src.encode()).digest()[0] % 5 == 0 else "dev"
            else:
                part = "held" if src in HELD_REPOS else "dev"
            base = re.sub(r"[^A-Za-z0-9._-]", "_", name.rstrip("/").rsplit("/", 1)[-1])[-60:].strip(".") or "page"
            dst = out / part / cat / f"{i:04}-{base}"
            dst.parent.mkdir(parents=True, exist_ok=True)
            dst.write_bytes(b)
            rows.append((part, cat, dst.name, src, name, len(b)))
    with open(out / "manifest.tsv", "w", encoding="utf-8") as f:
        f.write("part\tcategory\tfile\tsource\tpath\tbytes\n")
        for r in rows:
            f.write("\t".join(map(str, r)) + "\n")
    tally = defaultdict(lambda: [0, 0])
    for part, cat, *_, n in rows:
        tally[(part, cat)][0] += 1
        tally[(part, cat)][1] += n
    for k in sorted(tally):
        print(*k, *tally[k])


main()
