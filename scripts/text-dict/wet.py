"""Reads the conversion records of Common Crawl WET files, (url, languages, text), and the HTML
responses of WARC files, (url, body).
`languages` is WARC-Identified-Content-Language split at commas (ISO 639-3, by share), the
first being the page's main language. As a script: counts of main languages over cc/*.wet.gz.
Usage: .venv/Scripts/python scripts/text-dict/wet.py (CORPUS as fetch.sh)"""

import gzip
import os
from pathlib import Path


# The languages the dictionary "text-latin" is for, as the main language of a page (ISO 639-3,
# as Common Crawl's language detection tells them): those written in the Latin script.
LANGS = set("""
eng deu fra spa ita por nld pol tur ces ind vie swe ron hun dan slk fin nor nno nob hrv slv lit
lav est cat glg eus msa zlm tgl fil swa afr isl gle gla cym bre mlt ltz fao fry roh oci cos
sqi aze uzb tuk hau yor ibo som zul xho sot tsn nya kin run lug mlg sna wol jav sun ceb war ilo
hat mri smo ton haw fij epo lat ina vol ido bos kur kmr que aym grn nds lim wln sco
""".split())


def languages(directory):
    """URL -> main language of the pages of the WET files in DIRECTORY/lang/, those fetch.sh takes
    beside a WARC (of the same segment), which tell the languages of its pages."""
    out = {}
    for p in sorted((Path(directory) / "lang").glob("*.wet.gz")):
        for url, langs, _ in records(p):
            if langs:
                out[url] = langs[0]
    return out


def records(path):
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
                langs = [l for l in headers.get("warc-identified-content-language", "").split(",") if l]
                yield headers.get("warc-target-uri", ""), langs, body.decode("utf-8", "replace")


def warc_html(path):
    """(url, body) of the HTML responses of a WARC file (Common Crawl stores payloads decoded,
    the original encoding as X-Crawler-Content-Encoding; one still encoded is left out)."""
    with gzip.open(path, "rb") as f:
        while line := f.readline():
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
            if b"content-type: text/html" in h and b"\r\ncontent-encoding:" not in h:
                yield headers.get("warc-target-uri", ""), payload


if __name__ == "__main__":
    from collections import Counter

    here = Path(os.environ.get("CORPUS", "F:/Data/aqr-corpus/text-dict"))
    pages, size = Counter(), Counter()
    for p in sorted(here.glob("cc/*.wet.gz")):
        for _, langs, text in records(p):
            main = langs[0] if langs else "?"
            pages[main] += 1
            size[main] += len(text.encode())
    total = sum(size.values())
    for lang, n in pages.most_common(30):
        print(f"{lang}\t{n}\t{size[lang]:,}\t{size[lang] / total:.1%}")
