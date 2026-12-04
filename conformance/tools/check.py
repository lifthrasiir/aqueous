"""Checks the cases against `aqr -Z interpret`, which prints the archive value of an archive.

    python check.py [CASE.edn...] [--aqr "cargo aqr"] [--work DIR] [-j N]

Each case is assembled and interpreted: it must fail as `interpreted` says (by the exit code), or
give the archive value it gives, compared in full (extras, forks and the order of every map; link
groups up to a renaming), or else as `partial` gives where the case has it. A resource failure
not expected is told apart (`resource`): any case allows it. An overlay archive given a base is
skipped: `aqr` takes no base (a standalone archive's base changes nothing). The cases are checked
`-j` at a time (by default, as many as there are processors), told in their order.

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
from edn import Map, Tag, freeze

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


def check(path, aqr, work):
    case, data = assemble.assemble(path)
    name = os.path.splitext(os.path.basename(path))[0]
    a = case["archive"]
    if "base" in case and isinstance(a, Map) and a.get("header_magic") == "OVERLAY_HEADER_MAGIC":
        return "skip", "an overlay archive given a base"
    f = os.path.join(work, name + ".aqr")
    with open(f, "wb") as o:
        o.write(data)
    here = os.path.dirname(os.path.abspath(path))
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


def checked(c, aqr, work):
    """`check`, a case found wrong an error, as is any other exception (of the tools: told of this
    case, the others checked all the same)."""
    try:
        return deep(check, c, aqr, work)
    except (assemble.CaseError, edn.EdnError) as e:
        return "error", str(e)
    except Exception as e:
        return "error", f"{type(e).__name__}: {str(e)[:500]}"


def main(argv):
    p = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    p.add_argument("cases", nargs="*")
    p.add_argument("--aqr", default="cargo aqr")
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
        for c, (status, msg) in zip(cases, pool.map(checked, cases, [aqr] * len(cases), [work] * len(cases))):
            failed += status in ("fail", "error")
            print(f"{status:8} {os.path.basename(c)}: {msg}", flush=True)
    if not a.work:
        shutil.rmtree(work, ignore_errors=True)
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
