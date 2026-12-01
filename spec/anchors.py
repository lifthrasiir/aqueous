"""Writes a Bikeshed anchors block of every definition of a built specification.

    python anchors.py BUILT.html URL_PREFIX OUT.include

The documents extending the Aqueous archive format (recovery.bs and others) link to the terms of
the core specification (index.bs) through such a block, made from the core's index.html after it
is built: Bikeshed knows no definition of a local document otherwise.
"""

import html
import re
import sys

DFN = re.compile(r"<dfn\b([^>]*)>(.*?)</dfn>", re.S)
ATTR = re.compile(r'([\w-]+)(?:="([^"]*)")?')


def main(argv):
    built, prefix, out = argv
    text = open(built, encoding="utf-8").read()
    lines = []
    for m in DFN.finditer(text):
        attrs = {k: html.unescape(v or "") for k, v in ATTR.findall(m.group(1))}
        if "id" not in attrs or "data-dfn-type" not in attrs:
            continue
        if "data-lt" in attrs:
            texts = attrs["data-lt"].split("|")
        else:
            texts = [re.sub(r"\s+", " ", html.unescape(re.sub(r"<[^>]*>", "", m.group(2)))).strip()]
        fors = attrs.get("data-dfn-for", "").split() or [None]
        for t in texts:
            if not t or ";" in t:
                continue
            for f in fors:
                entry = f"    type: {attrs['data-dfn-type']}; "
                entry += f"for: {f}; " if f else ""
                lines.append(entry + f"text: {t}; url: #{attrs['id']}")
    with open(out, "w", encoding="utf-8", newline="\n") as f:
        f.write("<pre class=anchors>\n")
        f.write(f"urlPrefix: {prefix}; spec: AQUEOUS\n")
        f.write("\n".join(lines) + "\n</pre>\n")


if __name__ == "__main__":
    main(sys.argv[1:])
