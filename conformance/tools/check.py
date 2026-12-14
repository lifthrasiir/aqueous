"""Checks the cases against `aqr -Z interpret`, which prints the archive value of an archive.

    python check.py [CASE.edn...] [--aqr "cargo aqr"] [--bases] [--work DIR] [-j N]

Each case is assembled and interpreted: it must fail as `interpreted` says (by the exit code), or
give the archive value it gives, compared in full (extras, forks and the order of every map; link
groups up to a renaming), or else as `partial` gives where the case has it. A resource failure
not expected is told apart (`resource`): any case allows it. An overlay archive given a base is
skipped unless `--bases` says that the decoder takes a base as the value of an archive by `-Z
base=FILE` (daqr does, `aqr` takes no base; a standalone archive's base changes nothing): the base
is then made a standalone archive of the same value, skipped where none has it (a single file with
an archive extra). The cases are checked `-j` at a time (by default, as many as there are
processors), told in their order.

A case with `repaired` is also interpreted repaired (`aqr -Z interpret=repaired`) against it, and
one with `salvaged` salvaged (`aqr -Z interpret=salvaged`), its file damaged as `damage` says for
all.
"""

import argparse
import concurrent.futures
import difflib
import glob
import os
import shlex
import shutil
import subprocess
import sys
import tempfile
import threading

import assemble
import edn
from edn import UNDEFINED, Map, Tag, freeze

# aqr's exit codes (crates/aqr/src/exit.rs)
EXIT = {0: "value", 3: "invalid", 4: "decryption", 5: "resource", 6: "unsupported", 8: "base"}


def lines(v):
    """An archive value as lines of text, one for each node by its path, in their order: link
    groups renamed in the order they first appear, defaults filled in."""
    out = []
    groups = {}

    def show(x):
        return repr(x) if len(repr(x)) <= 200 else repr(x)[:200] + f"... ({len(x)} in all)"

    def walk(node, path):
        d = []
        if "children" in node:
            names = [n for n, _ in node["children"].items]
            d.append(f"directory {names!r}")
        elif "content" in node:
            d.append(f"file {show(node['content'])}")
            g = node.get("link_group")
            if g is not None:
                d.append(f"link group #{groups.setdefault(freeze(g), len(groups))}")
        elif "target" in node:
            d.append(f"link to {node['target']!r}")
        elif isinstance(node.get("kind"), str):
            d.append(f"{node['kind']} {node.get('device')!r}")
        else:
            d.append(f"unknown node of kind {node.get('kind')!r}, data {show(node.get('data'))}")
        d.append(f"extra {node.get('extra')!r}")
        forks = node.get("forks", Map())
        if forks:
            d.append(f"forks {[(k, show(x)) for k, x in forks.items]!r}")
        out.append(f"{path or '(root)'}: " + "; ".join(d))
        for n, child in node.get("children", Map()).items:
            walk(child, f"{path}/{n!r}")

    walk(v["root"], "")
    out.append(f"archive extra {v.get('extra', Map())!r}")
    return out


def external(v, here):
    """`v` with each `#6.80003(path)` replaced by the contents of the file at `path`."""
    if isinstance(v, Tag) and v.tag == assemble.EXT and isinstance(v.value, str):
        with open(os.path.join(here, v.value), "rb") as f:
            return f.read()
    if isinstance(v, Tag):
        return Tag(v.tag, external(v.value, here))
    if isinstance(v, list):
        return [external(x, here) for x in v]
    if isinstance(v, Map):
        return Map((external(k, here), external(x, here)) for k, x in v.items)
    return v


class NoArchive(Exception):
    """A base that no standalone archive has as its value."""


def data_block(t, data):
    return Map([("type", t), ("data", Map([("uncompressed_data", Map([("data", data)]))]))])


def base_archive(base, ordered=True):
    """A standalone archive, as a case gives one, whose archive value is `base`: a block of data for
    each file, entries with their extras in a metadata block; a single file is the archive of no
    metadata block, an empty directory that of a directory removed by a later segment. Directories,
    files and links only, without link groups or forks, each directory listing its directories
    first (as the entries are numbered) where `ordered` (where the base's order may show in a value
    expected; otherwise they are put first)."""
    root, extra = base["root"], base.get("extra", Map())
    plain = ("content", "extra")
    if "content" in root:
        if extra.items or any(k not in ("content",) for k, _ in root.items):
            raise NoArchive("a base of a single file with an extra")
        blocks = [data_block(0x20, root["content"])]
        return Map([("header_magic", "HEADER_MAGIC"), ("blocks", blocks), ("footer_magic", "FOOTER_MAGIC")])
    # the directories first (their entries numbered 1 to d, the parents of the rest), in preorder
    dirs, rest = [], []

    def walk(node, index):
        seen = False
        for name, child in node["children"].items:
            if "children" in child and seen and ordered:
                raise NoArchive("a base of a directory listing a directory after another node")
            seen = seen or "children" not in child
            if "children" in child:
                if any(k not in ("children", "extra") for k, _ in child.items):
                    raise NoArchive("a base of a directory of other values")
                dirs.append((index, name, child))
                walk(child, len(dirs))
            else:
                rest.append((index, name, child))

    walk(root, 0)
    blocks, params, entries = [], [], []
    for _, name, child in dirs:
        entries.append(Map([("entry_name", name)]))
    for _, name, child in rest:
        if "content" in child:
            if any(k not in ("content", "extra") for k, _ in child.items):
                raise NoArchive("a base of a file of a link group or forks")
            label = f"@f{len(blocks)}"
            blocks.append(Tag(assemble.LABEL_START, [label, data_block(0x20, child["content"])]))
            params.append(Map([("file_offset", [label, "@meta"])]))
            entries.append(Map([("entry_name", name), ("original_size", UNDEFINED)]))
        elif "target" in child:
            if any(k not in ("target", "extra") for k, _ in child.items):
                raise NoArchive("a base of a link of other values")
            entries.append(Map([("entry_name", name), ("special_kind", 1), ("link_target", child["target"])]))
        else:
            raise NoArchive("a base of a node other than a directory, a file or a link")
    parents = [p for p, _, _ in dirs + rest][1:]
    extras = [root.get("extra")] + [c.get("extra") for _, _, c in dirs + rest]
    meta = [("entry_parents", parents), ("file_params", params), ("entries", entries)]
    if not entries:
        # an empty root: a directory, then its removal (no first metadata block is empty)
        first = [("entry_parents", []), ("file_params", []), ("entries", [Map([("entry_name", "x")])])]
        blocks.append(Tag(assemble.LABEL_START, ["@m0", data_block(0x10, Map(first))]))
        meta = [("previous_metadata_offset", ["@m0", "@meta"]), ("entry_parents", []), ("file_params", []),
                ("entries", [Map([("entry_name", "x"), ("special_kind", 0)])])]
        extras.append(None)
    ext = list(extra.items)
    if any(x is not None for x in extras):
        ext.append((-2, extras))
    if ext:
        meta.append(("extensible_metadata", Map(ext)))
    blocks.append(Tag(assemble.LABEL_START, ["@meta", data_block(0x10, Map(meta))]))
    return Map([("header_magic", "HEADER_MAGIC"), ("blocks", blocks), ("footer_magic", "FOOTER_MAGIC")])


def check(path, aqr, work, bases=False):
    case, data = assemble.assemble(path)
    name = os.path.splitext(os.path.basename(path))[0]
    here = os.path.dirname(os.path.abspath(path))
    a = case["archive"]
    if "base" in case and isinstance(a, Map) and a.get("header_magic") == "OVERLAY_HEADER_MAGIC":
        if not bases:
            return "skip", "an overlay archive given a base"
        try:
            ordered = any(not isinstance(case.get(k), (str, type(None))) for k in ("interpreted", "partial", "repaired", "salvaged"))
            b = assemble.Assembler(here).run(Map([("archive", base_archive(case["base"], ordered))]))
        except NoArchive as e:
            return "skip", str(e)
        fb = os.path.join(work, name + ".base.aqr")
        with open(fb, "wb") as o:
            o.write(b)
        aqr = aqr + ["-Z", f"base={fb}"]
    f = os.path.join(work, name + ".aqr")
    with open(f, "wb") as o:
        o.write(data)
    status, msg = interpreted(case, aqr, f, "interpret", case["interpreted"], case.get("partial"), here)
    for key in ("repaired", "salvaged"):
        if status == "ok" and key in case:
            r_status, r_msg = interpreted(case, aqr, f, f"interpret={key}", case[key], None, here)
            status, msg = r_status, (f"{msg}; {key}: {r_msg}" if r_status == "ok" else f"{key}: {r_msg}")
    return status, msg


def interpreted(case, aqr, f, how, want, partial, here):
    """The archive of file `f` interpreted by `aqr -Z HOW`, against `want` (or `partial`)."""
    if "passphrase" in case:
        pw = case["passphrase"]
        pw = pw.encode("utf-8") if isinstance(pw, str) else pw
        r = subprocess.run(aqr + ["-P", "-Z", how, f], input=pw + b"\n", capture_output=True)
    else:
        r = subprocess.run(aqr + ["-Z", how, f], stdin=subprocess.DEVNULL, capture_output=True)
    got = EXIT.get(r.returncode, f"exit {r.returncode}")
    err = r.stderr.decode(errors="replace").strip()
    status, msg = compare(want, got, err, r.stdout, here)
    if status == "fail" and partial is not None:
        # also conforming: not detecting a failure where nothing of the value depends on it
        p_status, p_msg = compare(partial, got, err, r.stdout, here)
        if p_status == "ok":
            return "ok", f"{p_msg} (partial; in full: {want if isinstance(want, str) else 'value'})"
    if status == "fail" and got == "resource":
        return "resource", err
    return status, msg


def compare(want, got, err, stdout, here):
    if isinstance(want, str):
        if got != want:
            return "fail", f"{got}, not {want}: {err}"
        return "ok", got
    if got != "value":
        return "fail", f"{got}: {err}"
    want = external(want, here)
    have, expect = lines(edn.loads(stdout.decode("utf-8", "surrogateescape"))), lines(want)
    if have != expect:
        diff = difflib.unified_diff(expect, have, "expected", "interpreted", lineterm="", n=0)
        sep = "\n      "
        return "fail", sep + sep.join(list(diff)[2:12])
    return "ok", "value"


def command(s):
    """Command line `s` (as `--aqr` gives it) split into words: on Windows by spaces and double
    quotes alone, `\\` the separator of paths there rather than an escape."""
    if os.name == "nt":
        return [w[1:-1] if len(w) > 1 and w[0] == w[-1] == '"' else w for w in shlex.split(s, posix=False)]
    return shlex.split(s)


def registry(here):
    """The directories of the dictionaries and modules the cases name by their hashes
    (cases/data/dictionaries, cases/data/modules), for `validate.py` and as `aqr` takes them."""
    data = os.path.join(here, "..", "cases", "data")
    return os.path.join(data, "dictionaries"), os.path.join(data, "modules")


def runner(aqr, here):
    """The command to run aqr by, of `aqr` given: run once alone first (at once, `cargo aqr` would
    build its binaries over one another), then for `cargo aqr` its runner, aqr-bincache, itself
    (`cargo run` links it again in place under the others); knowing the cases' registry."""
    subprocess.run(aqr + ["--version"], stdout=subprocess.DEVNULL, check=True)
    if aqr[:2] == ["cargo", "aqr"]:
        root = os.path.join(here, "..", "..")
        target = os.environ.get("CARGO_TARGET_DIR", os.path.join(root, "target"))
        aqr = [os.path.join(target, "debug", "aqr-bincache"), "aqr"] + aqr[2:]
    dictionaries, modules = registry(here)
    return aqr + ["--dictionary-registry", dictionaries, "--module-registry", modules]


def deep(fn, *args):
    """`fn(*args)` on a thread of a stack of 128 MiB (Windows takes less than 256): the tools
    recurse as deep as a case nests (limits-depth-path-cbor), past the C stack Python 3.14 has
    on Windows' main thread."""
    out = []

    def run():
        try:
            out.append((True, fn(*args)))
        except BaseException as e:
            out.append((False, e))

    old = threading.stack_size(128 << 20)
    try:
        t = threading.Thread(target=run)
        t.start()
        t.join()
    finally:
        threading.stack_size(old)
    ok, v = out[0]
    if not ok:
        raise v
    return v


def checked(c, aqr, work, bases=False):
    """`check`, a case found wrong an error, as is any other exception (of the tools: told of this
    case, the others checked all the same)."""
    try:
        return deep(check, c, aqr, work, bases)
    except (assemble.CaseError, edn.EdnError) as e:
        return "error", str(e)
    except Exception as e:
        return "error", f"{type(e).__name__}: {str(e)[:500]}"


def main(argv):
    p = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    p.add_argument("cases", nargs="*")
    p.add_argument("--aqr", default="cargo aqr")
    p.add_argument("--bases", action="store_true", help="the decoder takes a base archive by -Z base=FILE")
    p.add_argument("--work")
    p.add_argument("-j", "--jobs", type=int, default=os.cpu_count() or 1)
    a = p.parse_args(argv)
    sys.stdout.reconfigure(errors="backslashreplace")
    here = os.path.dirname(os.path.abspath(__file__))
    cases = a.cases or sorted(glob.glob(os.path.join(here, "..", "cases", "*.edn")))
    work = a.work or tempfile.mkdtemp(prefix="aqr-conformance-")
    os.makedirs(work, exist_ok=True)
    aqr = runner(command(a.aqr), here)
    failed = 0
    with concurrent.futures.ProcessPoolExecutor(max(a.jobs, 1)) as pool:
        for c, (status, msg) in zip(cases, pool.map(checked, cases, [aqr] * len(cases), [work] * len(cases), [a.bases] * len(cases))):
            failed += status in ("fail", "error")
            print(f"{status:8} {os.path.basename(c)}: {msg}", flush=True)
    if not a.work:
        shutil.rmtree(work, ignore_errors=True)
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
