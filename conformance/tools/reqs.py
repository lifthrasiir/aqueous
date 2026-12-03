"""Checks the numbered requirements of the specification against what the cases cite.

    python reqs.py [--list] [--strict]

A requirement of the specification (spec/*.bs: index.bs and the documents extending it) is numbered by `<a class=req id=F12 href=#F12>F12</a>` before the
sentence or step stating it (`title="…"` telling it apart from others of the same sentence): a letter for its part of the specification (PARTS, sections of any level) and a number. A
number is never given again once taken away, and a requirement added takes the next number of
its part, wherever it is. A case cites what it tests in "spec": requirement numbers ("#F12")
where its part is numbered, or else section anchors ("#module-execution"). The cases of the suite of compressors
(compress/*.edn, named `compress/NAME`) cite the same way.

Errors (exit 1): a malformed or repeated number, a number outside its part, a case citing an
anchor the specification hasn't or a section of a numbered part, a waiver of a number not there
or of one cited. A requirement no case cites is uncovered, unless conformance/waived.txt gives
it (a line `F12 why` or `F12-F15 why`, `#` comments) — told, and an error with --strict. --list prints every
requirement with the cases citing it.
"""

import argparse
import collections
import glob
import os
import re
import sys

import edn

# The letter of each part of the specification that has, or will have, numbers, and the sections
# (of any level) making it up. A section belongs to the part of the innermost of itself and the
# sections around it listed here, so that a part can be a chapter or sections of one.
PARTS = {
    "K": ("conventions",),
    "C": ("container",),
    "S": ("segments", "interpretation", "metadata-block-types", "registered-blocks"),
    "D": ("stored-data", "block-contents", "data-block-types", "data-pointer-block", "dictionary-block-types"),
    "F": ("formulas", "formula-block-types"),
    "M": ("modules", "module-block-types", "resource-block-types"),
    "O": ("overlays", "import-block-types"),
    "E": ("encrypted-archive",),
    "R": ("integrity", "shorthand-checksums", "mirror-block", "mirrored-archives", "recovery-sets", "repair", "salvage"),  # recovery.bs
    "A": ("extensible-metadata",  # and optional-metadata.bs:
          "members", "timestamps", "comments", "xattrs", "windows-extras", "unix-extras", "macos-extras", "zip-extras"),
    "X": ("extraction", "metadata-extraction"),
    "G": ("conformance",),
}
PART_OF = {section: letter for letter, sections in PARTS.items() for section in sections}

REQ = re.compile(r'<a class=req id=([A-Z])(\d+) href=#([A-Z]\d+)(?: title="([^"]*)")?>([A-Z]\d+)</a>')


def plain(s):
    s = re.sub(r"\[=(?:[^=\]]*/)?([^=\]|]*)(?:\|([^=\]]*))?=\]", lambda m: m.group(2) or m.group(1), s)
    s = re.sub(r"\[\[#[^\]|]*\|([^\]]*)\]\]", r"\1", s)
    s = re.sub(r"\[\[!?#?([^\]]*)\]\]", r"\1", s)
    s = re.sub(r"<[^>]*>", "", s)
    s = s.replace("|", "").replace("**", "")
    return re.sub(r"\s+", " ", s).strip()


def read_spec(paths, errors):
    ids = set()
    sections = {}  # section id -> the letter of its part, or None
    reqs = {}  # number -> (file:line, text)
    for path in paths:
        read_document(path, ids, sections, reqs, errors)
    return ids, sections, reqs


def read_document(path, ids, sections, reqs, errors):
    name = os.path.basename(path)
    lines = open(path, encoding="utf-8").read().split("\n")
    stack = []  # (level, part) of the sections the line is in
    part = None
    for n, line in enumerate(lines, 1):
        at = f"{name}:{n}"
        h = re.match(r"<h([2-6]) id=([\w-]+)", line)
        if h:
            level = int(h.group(1))
            while stack and stack[-1][0] >= level:
                stack.pop()
            part = PART_OF.get(h.group(2), stack[-1][1] if stack else None)
            stack.append((level, part))
            sections[h.group(2)] = part
        ids.update(re.findall(r"\bid=\"?([\w-]+)", line))
        for m in REQ.finditer(line):
            num = m.group(1) + m.group(2)
            if m.group(3) != num or m.group(5) != num or m.group(2).startswith("0"):
                errors.append(f"{at}: malformed number {m.group(0)}")
            if m.group(1) != part:
                errors.append(f"{at}: {num} is in the part {part}, not {m.group(1)}")
            if num in reqs:
                errors.append(f"{at}: {num} given again (first at {reqs[num][0]})")
            text = REQ.sub("", line[m.end() :])
            for more in lines[n : n + 3]:
                if re.search(r"[.:]\s*$", text) or not more.strip() or re.match(r"\s*(<|\*|:|\d+\.)", more):
                    break
                text += " " + more
            reqs[num] = (at, (m.group(4) + ": " if m.group(4) else "") + plain(text))
        if "class=req" in line and len(REQ.findall(line)) != line.count("class=req"):
            errors.append(f"{at}: malformed number")


def key(num):
    return (num[0], int(num[1:]))


def main(argv):
    p = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    p.add_argument("--list", action="store_true", help="every requirement with the cases citing it")
    p.add_argument("--strict", action="store_true", help="an uncovered requirement is an error")
    a = p.parse_args(argv)
    sys.stdout.reconfigure(errors="backslashreplace")
    root = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..")
    errors = []
    ids, sections, reqs = read_spec(sorted(glob.glob(os.path.join(root, "..", "spec", "*.bs"))), errors)
    numbered = {num[0] for num in reqs}

    cited = collections.defaultdict(list)
    paths = [(p, "") for p in sorted(glob.glob(os.path.join(root, "cases", "*.edn")))]
    paths += [(p, "compress/") for p in sorted(glob.glob(os.path.join(root, "compress", "*.edn")))]  # the suite of compressors
    for path, prefix in paths:
        name = prefix + os.path.splitext(os.path.basename(path))[0]
        case = edn.loads(open(path, encoding="utf-8").read())
        for anchor in case.get("spec", []):
            target = anchor.removeprefix("#")
            if not anchor.startswith("#") or target not in ids:
                errors.append(f"{name}: {anchor} is no anchor of the specification")
            elif target in reqs:
                cited[target].append(name)
            elif sections.get(target) in numbered:
                errors.append(f"{name}: {anchor} is a section of {sections[target]}, whose requirements are numbered")

    waived = {}
    wpath = os.path.join(root, "waived.txt")
    if os.path.exists(wpath):
        for n, line in enumerate(open(wpath, encoding="utf-8"), 1):
            line = line.split("#", 1)[0].strip()
            if not line:
                continue
            nums, _, why = line.partition(" ")
            r = re.fullmatch(r"([A-Z])(\d+)-\1(\d+)", nums)
            for num in [f"{r[1]}{i}" for i in range(int(r[2]), int(r[3]) + 1)] if r else [nums]:
                if num not in reqs:
                    errors.append(f"waived.txt:{n}: {num} is no requirement")
                elif num in cited:
                    errors.append(f"waived.txt:{n}: {num} is cited by {', '.join(cited[num])}")
                waived[num] = why.strip()

    uncovered = [num for num in reqs if num not in cited and num not in waived]
    if a.list:
        for num in sorted(reqs, key=key):
            line, text = reqs[num]
            by = ", ".join(cited.get(num, [])) or (f"waived: {waived[num]}" if num in waived else "UNCOVERED")
            print(f"{num:5} {line:<16} {text[:100]}\n      {by}")
    else:
        for num in sorted(uncovered, key=key):
            line, text = reqs[num]
            print(f"uncovered {num:5} {line:<16} {text[:100]}")
    for letter in sorted({num[0] for num in reqs}):
        mine = [num for num in reqs if num[0] == letter]
        n_cited = sum(num in cited for num in mine)
        n_waived = sum(num in waived for num in mine)
        print(f"{letter} ({", ".join(PARTS[letter])}): {len(mine)} requirements, {n_cited} cited, {n_waived} waived, "
              f"{len(mine) - n_cited - n_waived} uncovered")
    for e in errors:
        print(f"error: {e}")
    return 1 if errors or (a.strict and uncovered) else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
