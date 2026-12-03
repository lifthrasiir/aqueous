"""Runs the suite of compressors (conformance/compress/*.edn) on aqr.

    python compress.py [CASE[:VARIANT[:STRATEGY]]...] [--aqr "cargo aqr"] [--work DIR] [-j N]

The cases are free of any implementation (README.md, "The suite of compressors"): an input tree (or
successive states of one), the archive value expected, and the features asked of the archive. This
script is bound to aqr. For each case it

1. builds the input tree in a sandbox (a platform that can't make it, e.g. a resource fork elsewhere
   than on macOS, skips the case), and for successive states updates the tree in place;
2. has aqr write the archive: the features become aqr's options (`-P` with the passphrase on its
   standard input, `--recovery`, `-A`, `-p` for the times a file system sets), the successive states
   aqr's operations (STRATEGIES below), and each VARIANT adds what aqr offers beyond the case: levels,
   segments, dictionaries, steps on the result (`--compact`, `--convert`);
3. reads the archive by validate.py (independent of aqr) with `--compressor`: it must be valid
   (`valid (unchecked: modules)` where a module computes contents) and violate no requirement on a
   compressor;
4. matches the archive value with the expected value, the features with the archive (encrypted,
   recovery sets over every block, the archival profile and a mirrored archive, the metadata asked of
   the file system's), and the contents a module computes (which validate.py can't) with the bytes of
   `aqr -d -Z wasm`.

What is of aqr alone (its options, what it keeps by default, what it recompresses) is marked `aqr:`.
All variants run on the cases of FULL, the default alone on the rest. Not on Windows.
"""

import argparse
import concurrent.futures
import ctypes
import ctypes.util
import glob
import hashlib
import math
import os
import pwd
import shutil
import stat
import subprocess
import sys
import tempfile
import time
import zlib

import check
import edn
import validate
from edn import Map, Tag

HERE = os.path.dirname(os.path.abspath(__file__))
CASES = os.path.normpath(os.path.join(HERE, "..", "compress"))
TIMEOUT = 300
UNKNOWN = validate.UNKNOWN_TAG
METADATA_KEYS = {"crtime": -1, "ctime": -2, "mtime": -3, "atime": -4, "arctime": -5, "comment": -6, "xattrs": -10,
                 "win-link-type": -60, "win-attrs": -61, "unix-mode": -70, "unix-uid": -71, "unix-gid": -72,
                 "unix-uname": -73, "unix-gname": -74, "mac-flags": -80, "zip-extras": -100}
BASE_TIME = 1_500_000_000_000_000_000  # the time of what a case gives no mtime for, plus a day a state


class Skip(Exception):
    pass


# --- Contents (README.md, "Generators")

WORDS = ["alpha", "beta", "gamma", "delta", "epsilon", "zeta", "eta", "theta", "iota", "kappa", "lambda", "mu",
         "nu", "xi", "omicron", "pi"]
SEPS = [" ", " ", ", ", ".\n"]


def random_bytes(n, seed):
    out = b"".join(hashlib.sha256(seed.to_bytes(8, "big") + i.to_bytes(8, "big")).digest() for i in range(-(-n // 32)))
    return out[:n]


def text_bytes(n, seed):
    r = random_bytes(n * 2 + 64, seed)
    out, i = bytearray(), 0
    while len(out) < n:
        out += (WORDS[r[i] % 16] + SEPS[r[i + 1] % 4]).encode()
        i += 2
    return bytes(out[:n])


_cache = {}


def expand(c):
    """The bytes a content of a case stands for."""
    if isinstance(c, (bytes, bytearray)):
        return bytes(c)
    if isinstance(c, str):
        return c.encode("utf-8")
    key = repr(c)
    if key not in _cache:
        m = {k: v for k, v in c.items}
        if "zeros" in m:
            out = bytes(m["zeros"])
        elif "random" in m:
            out = random_bytes(m["random"], m["seed"])
        elif "text" in m:
            out = text_bytes(m["text"], m["seed"])
        elif "repeat" in m:
            out = expand(m["repeat"]) * m["times"]
        elif "concat" in m:
            out = b"".join(expand(x) for x in m["concat"])
        elif "file" in m:
            with open(os.path.join(CASES, m["file"]), "rb") as f:
                out = f.read()
        else:
            raise ValueError(f"no such content: {key}")
        if len(_cache) < 64:
            _cache[key] = out
        return out
    return _cache[key]


# --- Trees: nodes are dicts {"kind", "children", "content", "target", "group", "extra", "forks"}


def norm(v):
    m = {k: x for k, x in v.items} if isinstance(v, Map) else {}
    extra = {k: x for k, x in m["extra"].items} if "extra" in m else {}
    forks = {k: x for k, x in m["forks"].items} if "forks" in m else {}
    if "children" in m:
        return {"kind": "dir", "children": {k: norm(x) for k, x in m["children"].items}, "extra": extra, "forks": forks}
    if "target" in m:
        return {"kind": "link", "target": m["target"], "extra": extra, "forks": forks}
    return {"kind": "file", "content": m["content"], "group": m.get("link_group"), "extra": extra, "forks": forks}


def same(a, b):
    """Whether two normalized nodes (and what is under them) are the same input."""
    if a["kind"] != b["kind"] or repr(a["extra"]) != repr(b["extra"]) or repr(a["forks"]) != repr(b["forks"]):
        return False
    if a["kind"] == "dir":
        return a["children"].keys() == b["children"].keys() and all(same(a["children"][k], b["children"][k]) for k in a["children"])
    if a["kind"] == "link":
        return a["target"] == b["target"]
    return repr(a["content"]) == repr(b["content"]) and a["group"] == b["group"]


def walk(node, path=""):
    yield path, node
    if node["kind"] == "dir":
        for k, c in node["children"].items():
            yield from walk(c, f"{path}/{k}" if path else k)


# --- Extended attributes, by the platform's calls (Python has them on Linux alone)

_libc = ctypes.CDLL(ctypes.util.find_library("c") or None, use_errno=True)
XATTR_NOFOLLOW = 1 if sys.platform == "darwin" else 0


def xattr_dict(path):
    if sys.platform == "linux":
        try:
            names = os.listxattr(path, follow_symlinks=False)
            return {n: os.getxattr(path, n, follow_symlinks=False) for n in names}
        except OSError:
            return {}
    size = _libc.listxattr(os.fsencode(path), None, 0, XATTR_NOFOLLOW)
    if size <= 0:
        return {}
    buf = ctypes.create_string_buffer(size)
    size = _libc.listxattr(os.fsencode(path), buf, size, XATTR_NOFOLLOW)
    out = {}
    for n in buf.raw[:size].split(b"\0"):
        if not n:
            continue
        sz = _libc.getxattr(os.fsencode(path), n, None, 0, 0, XATTR_NOFOLLOW)
        if sz < 0:
            continue
        b = ctypes.create_string_buffer(max(sz, 1))
        sz = _libc.getxattr(os.fsencode(path), n, b, sz, 0, XATTR_NOFOLLOW)
        out[n.decode("utf-8", "surrogateescape")] = b.raw[:sz]
    return out


def xattr_set(path, name, value):
    if sys.platform == "linux":
        os.setxattr(path, name, value, follow_symlinks=False)
        return
    if _libc.setxattr(os.fsencode(path), name.encode(), value, len(value), 0, XATTR_NOFOLLOW) != 0:
        raise OSError(ctypes.get_errno(), "setxattr")


# --- Building a tree on disk


def time_ns(t):
    """The instant, in ns, of an aqr-time of a case (an integer, a tag 121 to 126)."""
    w = time_window(t)
    if w is None:
        raise Skip(f"a time of a form this runner doesn't set: {t!r}")
    return w[0]


def default_time(state, path):
    return BASE_TIME + state * 86_400_000_000_000 + (zlib.crc32(path.encode()) % 1_000_000) * 1000


def finish(path, node, state, rel):
    """The metadata of a node: attributes, mode, time (last: the others change it)."""
    ex = node["extra"]
    if -10 in ex:
        try:
            for k, v in ex[-10].items:
                xattr_set(path, k, bytes(v))
        except OSError as e:
            raise Skip(f"this file system takes no such extended attribute ({e})")
    if -70 in ex and node["kind"] != "link":
        os.chmod(path, ex[-70])
    t = time_ns(ex[-3]) if -3 in ex else default_time(state, rel)
    try:
        os.utime(path, ns=(t, t), follow_symlinks=False)
    except (OSError, OverflowError) as e:
        raise Skip(f"this file system takes no such time ({e})")


def create(path, node, state, rel, groups):
    kind = node["kind"]
    if kind == "dir":
        os.makedirs(path, exist_ok=True)
        for name, c in node["children"].items():
            create(os.path.join(path, name), c, state, f"{rel}/{name}" if rel else name, groups)
    elif kind == "link":
        os.symlink(node["target"], path)
    else:
        g = node["group"]
        if g is not None and g in groups:
            os.link(groups[g], path)
            return
        with open(path, "wb") as f:
            f.write(expand(node["content"]))
        if g is not None:
            groups[g] = path
        for name, c in node["forks"].items():
            if sys.platform != "darwin" or name != "AFP_Resource":
                raise Skip(f"the fork {name} is not one this platform has")
            try:
                with open(f"{path}/..namedfork/rsrc", "wb") as f:
                    f.write(expand(c))
            except OSError as e:
                raise Skip(f"no resource fork here ({e})")
    if kind != "file" or node["group"] is None or groups.get(node["group"]) == path:
        finish(path, node, state, rel)
    # (the other links of a group are one file: its metadata is set with its first)


def remove(path):
    if os.path.isdir(path) and not os.path.islink(path):
        for d, dirs, files in os.walk(path):
            os.chmod(d, 0o755)
        shutil.rmtree(path)
    else:
        os.remove(path)


def dirty_groups(old, new):
    """The hard-link groups that differ between two trees: all their files are made again."""
    def members(tree):
        out = {}
        for rel, n in walk(tree):
            if n["kind"] == "file" and n["group"] is not None:
                out.setdefault(n["group"], []).append((rel, repr(n["content"]), repr(n["extra"])))
        return {g: sorted(v) for g, v in out.items()}
    a, b = members(old), members(new)
    return {g for g in set(a) | set(b) if a.get(g) != b.get(g)}


def apply_moves(path, old, new):
    """Renames on disk what `new` has elsewhere than `old` (the same entry: a move keeps what a file system
    keeps of a file) and returns `old` with them made."""
    import copy
    old = copy.deepcopy(old)
    _, moved, _ = diff_states(old, new)
    for src, dst in moved:
        os.makedirs(os.path.dirname(os.path.join(path, dst)) or path, exist_ok=True)
        os.rename(os.path.join(path, src), os.path.join(path, dst))
        sp, sn = (src.rsplit("/", 1) + [None])[0:2] if "/" in src else (None, src)
        parent = old
        if sp:
            for part in sp.split("/"):
                parent = parent["children"][part]
        node = parent["children"].pop(sn)
        dparent = old
        parts = dst.split("/")
        for i, part in enumerate(parts[:-1]):
            nxt = dparent["children"].get(part)
            if nxt is None:
                tpl = new
                for q in parts[: i + 1]:
                    tpl = tpl["children"][q]
                nxt = {"kind": "dir", "children": {}, "extra": tpl["extra"], "forks": {}}
                dparent["children"][part] = nxt
            dparent = nxt
        dparent["children"][parts[-1]] = node
    return old


def update(path, old, new, state, rel, groups, dirty):
    """Makes the tree at `path`, of `old`, the tree `new`."""
    def differs(a, b):
        if a is None or a["kind"] != b["kind"]:
            return True
        if a["kind"] == "dir":
            return repr(a["extra"]) != repr(b["extra"])
        if a["kind"] == "file" and (a["group"] in dirty or b["group"] in dirty):
            return True
        return not same(a, b)

    touched = differs(old, new)
    for name in old["children"]:
        if name not in new["children"]:
            remove(os.path.join(path, name))
            touched = True
    for name, c in new["children"].items():
        p, r = os.path.join(path, name), f"{rel}/{name}" if rel else name
        o = old["children"].get(name)
        if o is not None and o["kind"] == "dir" and c["kind"] == "dir":
            touched |= update(p, o, c, state, r, groups, dirty)
        elif differs(o, c):
            if o is not None:
                remove(p)
            create(p, c, state, r, groups)
            touched = True
    if touched:
        finish(path, new, state, rel)  # (the time of a directory moves with what is in it)
    return touched


# --- Matching a value with a pattern (README.md, "Patterns")


def time_window(t):
    """(from, quantum) in ns of an aqr-time, or None where it can't be compared (a local time, an extended time)."""
    units = {None: 1_000_000_000, 121: 2_000_000_000, 122: 10_000_000, 123: 1_000_000, 124: 1_000, 125: 100, 126: 1}
    if isinstance(t, list):
        if len(t) == 2 and not isinstance(t[0], list):
            t = t[0]
        else:
            return None
    if isinstance(t, Tag):
        if t.tag not in units or type(t.value) is not int:
            return None
        return t.value * units[t.tag], units[t.tag]
    if type(t) is int:
        return t * units[None], units[None]
    return None


def time_agrees(want, got):
    """Whether the archive's time `got` holds the instant of `want` in its quantization interval, no coarser (#A30)."""
    w, g = time_window(want), time_window(got)
    if w is None or g is None:
        return want == got
    return g[1] <= w[1] and g[0] <= w[0] < g[0] + g[1]


def extra_agrees(key, want, got):
    if key in (-1, -2, -3, -4, -5):
        return time_agrees(want, got)
    return edn.same(want, got) if hasattr(edn, "same") else want == got


def nb(k):
    """The bytes of a name or a text of an archive value."""
    if isinstance(k, str):
        return k.encode("utf-8")
    if isinstance(k, Tag):
        return bytes(k.value)
    return bytes(k)


class Matcher:
    """A pattern against a value; the problems, and the files whose contents only a module computes."""

    def __init__(self):
        self.problems = []
        self.nodes = self.files = self.computed = 0
        self.deferred = []  # (path, the bytes expected or None)
        self.groups, self.groups_back = {}, {}

    def bad(self, msg):
        self.problems.append(msg)

    def match(self, pat, node, path):
        self.nodes += 1
        label = path or "(root)"
        p = {k: x for k, x in pat.items} if isinstance(pat, Map) else {}
        if not isinstance(node, Map):
            self.bad(f"{label}: no node")
            return
        n = {k: x for k, x in node.items}
        if "children" in p:
            if "children" not in n:
                self.bad(f"{label}: not a directory")
                return
            have = {nb(k): c for k, c in n["children"].items}
            want = {nb(k): (k, c) for k, c in p["children"].items}
            for k in want:
                if k not in have:
                    self.bad(f"{path}/{k.decode('utf-8', 'replace')}: not in the archive")
            if p.get("exact"):
                for k in have:
                    if k not in want:
                        self.bad(f"{path}/{k.decode('utf-8', 'replace')}: in the archive, not in the input")
            for k, (name, c) in want.items():
                if k in have:
                    self.match(c, have[k], f"{path}/{name}" if path else name)
        elif "target" in p:
            if "target" not in n:
                self.bad(f"{label}: not a link")
            elif nb(n["target"]) != nb(p["target"]):
                self.bad(f"{label}: link target {nb(n['target'])!r}, not {nb(p['target'])!r}")
        elif "content" in p or "link_group" in p:
            if "content" not in n:
                self.bad(f"{label}: not a file")
                return
            self.files += 1
            c = n["content"]
            want = expand(p["content"]) if "content" in p else None
            if isinstance(c, Tag) and c.tag == UNKNOWN:
                if want is not None and c.value != len(want):
                    self.bad(f"{label}: {c.value} bytes, not {len(want)}")
                self.deferred.append((path, want))
            else:
                self.computed += 1
                if want is not None and bytes(c) != want:
                    self.bad(f"{label}: the content differs")
            g = p.get("link_group")
            if g is not None:
                got = tuple(n["link_group"]) if isinstance(n.get("link_group"), list) else n.get("link_group")
                if got is None:
                    self.bad(f"{label}: not in a link group")
                elif self.groups.setdefault(g, got) != got or self.groups_back.setdefault(got, g) != g:
                    self.bad(f"{label}: link group {got!r} doesn't go with the others of {g!r}")
            elif "content" in n and n.get("link_group") is not None and "link_group" not in p:
                pass
        elif p and any(k not in ("extra", "forks", "exact") for k in p):
            self.bad(f"{label}: a pattern this runner doesn't know: {list(p)}")
        extra = n.get("extra")
        for k, w in (p["extra"].items if "extra" in p else []):
            got = extra.get(k) if isinstance(extra, Map) else None
            if got is None:
                self.bad(f"{label}: no extra {k}")
            elif not extra_agrees(k, w, got):
                self.bad(f"{label}: extra {k} is {got!r}, not {w!r}")
        for k, w in (p["forks"].items if "forks" in p else []):
            forks = n.get("forks")
            got = forks.get(k) if isinstance(forks, Map) else None
            if got is None:
                self.bad(f"{label}: no fork {k!r}")
            elif not (isinstance(got, Tag) and got.tag == UNKNOWN) and bytes(got) != expand(w):
                self.bad(f"{label}: the fork {k!r} differs")


def pattern_of(node, keys):
    """The pattern of the last input where a case gives no value: every entry, no other, what the
    features ask of the extras (`keys`: the numbers of the keys asked) the file system's (checked apart)."""
    if node["kind"] == "dir":
        return Map([("children", Map([(k, pattern_of(c, keys)) for k, c in node["children"].items()])), ("exact", True)])
    if node["kind"] == "link":
        return Map([("target", node["target"])])
    items = [("content", node["content"])]
    if node["group"] is not None:
        items.append(("link_group", node["group"]))
    if node["forks"]:
        items.append(("forks", Map(list(node["forks"].items()))))
    return Map(items)


# --- The file system against the archive: the extras (what the case asks, and what an archive says must be right)


def check_fs_extras(rep, rel, st, path, extra, asked, loose, input_extra):
    """The extra of the archive's node against the file at `path` (lstat `st`)."""
    e = extra if isinstance(extra, Map) else Map()
    have = {k: v for k, v in e.items}
    is_dir = stat.S_ISDIR(st.st_mode)
    birth = getattr(st, "st_birthtime_ns", None)
    if birth is None and hasattr(st, "st_birthtime"):
        birth = int(st.st_birthtime * 1e9)
    for key, ns, name in ((-3, st.st_mtime_ns, "mtime"), (-4, st.st_atime_ns, "atime"), (-2, st.st_ctime_ns, "ctime"), (-1, birth, "crtime")):
        if key not in have:
            if key in asked and ns is not None:
                rep.bad(f"{rel}: asked to keep {name}, not archived")
            continue
        w = time_window(have[key])
        if ns is None or w is None:
            continue
        lo, q = w
        if name in ("atime", "ctime"):
            if lo > ns + 5_000_000_000:
                rep.bad(f"{rel}: {name} is after the file's")
            continue
        if name == "mtime" and loose and is_dir:
            continue
        slack = 2_000 if name == "crtime" and not hasattr(st, "st_birthtime_ns") else 0
        if not lo - slack <= ns < lo + q + slack:
            rep.bad(f"{rel}: {name} {lo}+{q} ns doesn't hold the file's {ns}")
        elif name == "mtime" and -3 in input_extra and not time_agrees(input_extra[-3], have[key]):
            rep.bad(f"{rel}: {name} {have[key]!r} doesn't keep the input's {input_extra[-3]!r} (#A30)")
    for key, val, name in ((-70, stat.S_IMODE(st.st_mode), "unix-mode"), (-71, st.st_uid, "unix-uid"), (-72, st.st_gid, "unix-gid")):
        if key in have:
            if have[key] != val:
                rep.bad(f"{rel}: {name} {have[key]}, the file's {val}")
        elif key in asked:
            rep.bad(f"{rel}: asked to keep {name}, not archived")
    for key, fn, name in ((-73, lambda: pwd.getpwuid(st.st_uid).pw_name, "unix-uname"),):
        if key in have:
            try:
                if have[key] != fn():
                    rep.bad(f"{rel}: {name} {have[key]!r}, the file's {fn()!r}")
            except KeyError:
                pass
    if -80 in have and hasattr(st, "st_flags") and have[-80] != st.st_flags & 0x1F8800F:
        rep.bad(f"{rel}: mac-flags {have[-80]:#x}, the file's {st.st_flags & 0x1F8800F:#x}")
    fs = xattr_dict(path)
    archived = {nb(k).decode("utf-8", "surrogateescape"): v for k, v in (have[-10].items if isinstance(have.get(-10), Map) else [])}
    for n, v in archived.items():
        if n not in fs:
            rep.bad(f"{rel}: xattr {n!r} is not on the file")
        elif bytes(v) != fs[n]:
            rep.bad(f"{rel}: xattr {n!r} differs from the file's")
    if -10 in asked:
        wanted = {k: v for k, v in (input_extra[-10].items if -10 in input_extra else [])}
        for n in wanted:
            if n not in archived:
                rep.bad(f"{rel}: xattr {n!r} of the input is not archived")


# --- aqr: options, variants, strategies

PASSPHRASE_DEFAULT = "conformance passphrase"


class Variant:
    def __init__(self, name, args=(), post=(), applies=None, recompresses=True):
        self.name, self.args, self.post, self.applies, self.recompresses = name, list(args), list(post), applies, recompresses


def not_encrypted_or_recovery(case):
    return "encrypted" not in case.features and "recovery" not in case.features


VARIANTS = [
    Variant("default"),
    Variant("level0", ["-l", "0"], recompresses=False),
    Variant("level1", ["-l", "1"], recompresses=False),
    Variant("level2", ["-l", "2"]),
    Variant("level9", ["-l", "9"]),
    Variant("one-segment", ["-S", "0"]),
    Variant("segments", ["-S", "100000", "-b", "50000"]),
    Variant("dictionaries", ["-D"]),
    Variant("lossy", ["--lossy", "all"]),
    Variant("no-check", ["--no-check"]),
    Variant("journal", ["-j", "label one"]),
    Variant("compact", post=[["--compact", "-q", "{out}"]]),
    Variant("convert-mirror", post=[["--convert", "-q", "-A", "-o", "conv.aqr", "{out}"]], applies=not_encrypted_or_recovery),
    Variant("convert-encrypt", post=[["--convert", "-q", "-P", "-o", "conv.aqr", "{out}"]], applies=not_encrypted_or_recovery),
    Variant("convert-decrypt", post=[["--convert", "-q", "--no-passphrase", "-o", "conv.aqr", "{out}"]],
            applies=lambda c: "encrypted" in c.features and "recovery" not in c.features),
]
FULL = {"mixed", "recompress-deflate", "update-states"}  # run under every variant (the rest: the default alone)
STRATEGIES = ["sync", "explicit", "rewrite"]  # how a later state is made of the archive of the earlier


class Case:
    def __init__(self, path):
        self.path = path
        self.name = os.path.splitext(os.path.basename(path))[0]
        with open(path, encoding="utf-8") as f:
            c = edn.loads(f.read())
        c = {k: v for k, v in c.items}
        inp = c["input"]
        self.states = [norm(x) for x in (inp if isinstance(inp, list) else [inp])]
        self.value = c.get("value")
        feats = c.get("features")
        self.features = {k: v for k, v in feats.items} if feats is not None else {}
        for k in self.features:
            if k not in ("encrypted", "recovery", "archival", "metadata"):
                raise ValueError(f"{self.name}: no feature {k}")
        self.passphrase = None
        if "encrypted" in self.features:
            self.passphrase = {k: v for k, v in self.features["encrypted"].items}["passphrase"]
        self.asked = {METADATA_KEYS[n] for n in self.features.get("metadata", [])}

    @property
    def updates(self):
        return len(self.states) > 1


def feature_args(case):
    """aqr: the options for the features."""
    args = []
    if "encrypted" in case.features:
        args.append("-P")
    if "recovery" in case.features:
        args += ["--recovery", f"{case.features['recovery'] * 100:g}"]
    if "archival" in case.features:
        args.append("-A")
    if case.asked & {-2, -4}:  # aqr: the times of access and of change are kept with -p alone
        args.append("-p")
    return args


def run_aqr(aqr, args, cwd, stdin=None):
    for attempt in range(4):
        try:
            r = subprocess.run(aqr + args, cwd=cwd, input=stdin, capture_output=True, timeout=TIMEOUT)
        except subprocess.TimeoutExpired:
            raise RuntimeError(f"aqr {' '.join(args)}: timed out after {TIMEOUT} s")
        if r.returncode == 0 or b"waiting for another cargo aqr" not in r.stderr:  # (modules rebuilt by another run: again)
            break
        time.sleep(10)
    if r.returncode != 0:
        raise RuntimeError(f"aqr {' '.join(args)}: exit {r.returncode}: {r.stderr.decode(errors='replace').strip()[-400:]}")
    return r


def diff_states(old, new):
    """(removed, moved, changed): the paths of `old` that are gone, the pairs (from, to) that are the same
    entry elsewhere, and the paths of `new` to archive (new or changed)."""
    olds = {p: n for p, n in walk(old)}
    news = {p: n for p, n in walk(new)}
    removed = [p for p in olds if p and (p not in news or olds[p]["kind"] != news[p]["kind"]) and
               (p.rsplit("/", 1)[0] not in olds or p.rsplit("/", 1)[0] in news or "/" not in p)]
    removed = [p for p in removed if "/" not in p or p.rsplit("/", 1)[0] not in set(removed)]
    added = [p for p in news if p and (p not in olds or not same(olds[p], news[p]))]
    top_added = [p for p in added if "/" not in p or p.rsplit("/", 1)[0] not in set(added)]
    moved = []
    for r in removed:
        for a in top_added:
            if olds[r]["kind"] != "dir" or True:
                if same(olds[r], news[a]) and not any(a == m[1] for m in moved):
                    moved.append((r, a))
                    break
    gone = {m[0] for m in moved}
    return [r for r in removed if r not in gone], moved, added


def archive_state(case, variant, strategy, aqr, root, work_state, pw):
    """Makes (or changes) out.aqr to hold the tree at in/ as state `i` ("work_state": the index of the state)."""
    feats = feature_args(case)
    vargs = variant.args
    if work_state == 0:
        run_aqr(aqr, ["-c", "-f", "-q", "-o", "out.aqr", *vargs, *feats, "in"], root, stdin=pw if "-P" in feats else None)
    elif strategy == "rewrite":
        run_aqr(aqr, ["-c", "-f", "-q", "-o", "out.aqr", *vargs, *feats, "in"], root, stdin=pw if "-P" in feats else None)
    elif strategy == "sync":
        run_aqr(aqr, ["-s", "-q", "-o", "out.aqr", *vargs, *feats, "in"], root)
    else:
        removed, moved, added = diff_states(case.states[work_state - 1], case.states[work_state])
        if moved:
            args = ["--move", "-q", "out.aqr"]
            for a, b in moved:
                args += [a, "--rename", b]
            run_aqr(aqr, args, root)
        if removed:
            run_aqr(aqr, ["--delete", "-q", "out.aqr", *removed], root)
        run_aqr(aqr, ["-a", "-q", "-o", "out.aqr", *vargs, *feats, "in"], root)


def run_job(case_name, variant_name, strategy, aqr, work):
    case = Case(os.path.join(CASES, case_name + ".edn"))
    variant = next(v for v in VARIANTS if v.name == variant_name)
    root = os.path.join(work, f"{case_name}.{variant_name}" + (f".{strategy}" if strategy else ""))
    if os.path.exists(root):
        remove(root)
    os.makedirs(f"{root}/in")
    pw = ((case.passphrase or PASSPHRASE_DEFAULT) + "\n").encode()
    groups = {}
    create(f"{root}/in", case.states[0], 0, "", groups)
    verify_tree(f"{root}/in", case.states[0])
    archive_state(case, variant, strategy, aqr, root, 0, pw)
    for i in range(1, len(case.states)):
        old, new = case.states[i - 1], case.states[i]
        update(f"{root}/in", apply_moves(f"{root}/in", old, new), new, i, "", {}, dirty_groups(old, new))
        verify_tree(f"{root}/in", new)
        archive_state(case, variant, strategy, aqr, root, i, pw)
    final, passphrase = "out.aqr", case.passphrase
    for step in variant.post:
        args = [x.format(out=final) for x in step]
        r = run_aqr(aqr, args, root, stdin=pw)
        if "-o" in args:
            if not os.path.exists(os.path.join(root, "conv.aqr")):
                raise Skip("aqr: nothing to change by this step")
            final = "conv.aqr"
        if "-P" in args:
            passphrase = case.passphrase or PASSPHRASE_DEFAULT
        if "--no-passphrase" in args:
            passphrase = None
    return judge(case, variant, root, final, passphrase, aqr, pw)


def verify_tree(path, tree):
    """The tree on disk is what the case gives (a file system that rounds a time or drops a mode skips the case)."""
    for rel, n in walk(tree):
        if rel == "":
            continue
        st = os.lstat(os.path.join(path, rel))
        if -3 in n["extra"] and st.st_mtime_ns != time_ns(n["extra"][-3]):
            raise Skip(f"this file system keeps {rel}'s time as {st.st_mtime_ns}, not {time_ns(n['extra'][-3])}")
        if -70 in n["extra"] and n["kind"] != "link" and stat.S_IMODE(st.st_mode) != n["extra"][-70]:
            raise Skip(f"this file system keeps {rel}'s mode as {stat.S_IMODE(st.st_mode):o}")


def judge(case, variant, root, final, passphrase, aqr, pw):
    archival = "archival" in case.features
    with open(os.path.join(root, final), "rb") as f:
        data = f.read()
    res = validate.validate_bytes(data, passphrase, None, compressor=True, archival=archival)
    if res.kind != "value":
        return "fail", f"validate.py: {res.verdict()}"
    if res.violations:
        return "fail", f"validate.py: {res.verdict()}"
    problems = []
    # the value
    last = case.states[-1]
    m = Matcher()
    pattern = case.value if case.value is not None else pattern_of(last, case.asked)
    m.match(pattern, res.value.get("root"), "")
    problems += m.problems
    # the features
    notes = res.notes
    if "encrypted" in case.features and not notes.encrypted:
        problems.append("feature encrypted: the archive is not encrypted")
    if "recovery" in case.features:
        problems += recovery_problems(case.features["recovery"], notes)
    # the metadata: what the file system has, where the archive says it
    rep = Matcher()
    loose = case.updates or bool(variant.post)
    walk_extras(case, root, res.value.get("root"), rep, loose)
    problems += rep.problems
    # aqr: what it recompresses, and keeps with -p
    if case.name.startswith("recompress-") and variant.recompresses and "modules" not in res.unchecked:
        problems.append("aqr: no module computes any content (validate.py found none): nothing was recompressed")
    if "-p" in feature_args(case):
        problems += aqr_p_promises(root, res.value.get("root"))
    # contents a module computes
    if m.deferred and not problems:
        problems += extract_problems(case, root, final, passphrase, aqr, pw, m.deferred)
    if problems:
        more = f" (and {len(problems) - 6} more)" if len(problems) > 6 else ""
        return "fail", "\n      ".join([""] + problems[:6]) + more
    unchecked = f", unchecked: {', '.join(sorted(res.unchecked))}" if res.unchecked else ""
    return "ok", f"{m.nodes} nodes, {m.files} files, contents: {m.computed} computed by validate.py, {len(m.deferred)} by aqr -Z wasm, " \
                 f"{os.path.getsize(os.path.join(root, final))} B{unchecked}"


def recovery_problems(ratio, notes):
    """#R100, #R37: the recovery sets cover the archive (their ranges hold every block but the recovery blocks
    and the size hint block), and each set has at least `ratio` of its data shards as parity shards stored."""
    out = []
    if not notes.sets:
        return ["feature recovery: the archive has no recovery set"]
    ranges = sorted((rs, rs + rl) for rs, rl, *_ in notes.sets)
    for start, end, t in notes.blocks:
        if t in (0xC1, 0xC2, 0xC4, 0xC5, 0xC6, 4):  # (a recovery block, or the size hint block)
            continue
        if not any(a <= start and end <= b for a, b in ranges) and not covered(start, end, ranges):
            out.append(f"feature recovery: the block at {start} of {end - start} bytes is in no recovery set's range")
            break
    for (rs, rl, lg, pc), st in notes.sets.items():
        S = 1 << lg
        n = -(-(rs + rl) // S) - rs // S
        need = max(1, math.ceil(ratio * n - 1e-9))
        if len(st["parity"]) < need:
            out.append(f"feature recovery: the set of [{rs}, {rs + rl}) has {len(st['parity'])} parity shards stored, {need} wanted of {n} data shards")
    return out


def covered(start, end, ranges):
    pos = start
    for a, b in ranges:
        if a <= pos < b:
            pos = b
    return pos >= end


def walk_extras(case, root, value, rep, loose):
    last = case.states[-1]
    stack = [("", f"{root}/in", value, last)]
    while stack:
        rel, path, node, tree = stack.pop()
        if not isinstance(node, Map):
            continue
        st = os.lstat(path)
        extra = node.get("extra")
        check_fs_extras(rep, rel or "(root)", st, path, extra, case.asked, loose, tree["extra"])
        if tree["kind"] == "dir" and "children" in {k for k, _ in node.items}:
            have = {nb(k): c for k, c in node["children"].items}
            for name, c in tree["children"].items():
                if os.fsencode(name) in have:
                    stack.append((f"{rel}/{name}" if rel else name, os.path.join(path, name), have[os.fsencode(name)], c))


def aqr_p_promises(root, value):
    """aqr: with -p, mtime, mode and owners of every node are kept."""
    out = []
    stack = [("(root)", value)]
    while stack and len(out) < 4:
        rel, node = stack.pop()
        if not isinstance(node, Map):
            continue
        e = node.get("extra")
        for key, name in ((-3, "mtime"), (-70, "unix-mode"), (-71, "unix-uid"), (-72, "unix-gid")):
            if not isinstance(e, Map) or e.get(key) is None:
                out.append(f"aqr: {rel}: no {name} though -p keeps it")
        if "children" in {k for k, _ in node.items}:
            for k, c in node["children"].items:
                stack.append((f"{rel}/{k}" if rel != "(root)" else str(k), c))
    return out


def extract_problems(case, root, final, passphrase, aqr, pw, deferred):
    out_dir = os.path.join(root, "ex")
    os.makedirs(out_dir, exist_ok=True)
    run_aqr(aqr, ["-d", "-f", "-q", "-Z", "wasm", "-C", "ex"] + (["-P"] if passphrase else []) + [final], root,
            stdin=pw if passphrase else None)
    stem = os.path.splitext(final)[0]
    problems = []
    for rel, want in deferred:
        p = os.path.join(out_dir, stem, rel)
        try:
            with open(p, "rb") as f:
                got = f.read()
        except OSError as e:
            problems.append(f"{rel}: not extracted by aqr -d -Z wasm ({e})")
            continue
        if want is None:
            with open(f"{root}/in/{rel}", "rb") as f:
                want = f.read()
        if got != want:
            problems.append(f"{rel}: aqr -d -Z wasm extracted other bytes than the input's")
    return problems


def checked(job, aqr, work):
    name = ":".join(x for x in job if x)
    try:
        return name, check.deep(run_job, *job, aqr, work)
    except Skip as e:
        return name, ("skip", str(e))
    except Exception as e:
        return name, ("error", f"{type(e).__name__}: {str(e)[:700]}")


def jobs_for(name):
    """The jobs of a case: (case, variant, strategy). The default variant under every strategy of how a later
    state is made; the other variants (all of them for the cases of FULL) under the first."""
    case = Case(os.path.join(CASES, name + ".edn"))
    strategies = [None]
    if case.updates:
        # aqr: it adds to no archive with -P (the spec: an encrypted archive isn't changed), -A or --recovery
        strategies = ["rewrite"] if case.features.keys() & {"encrypted", "archival", "recovery"} else STRATEGIES
    out = [(name, "default", s) for s in strategies]
    if name in FULL:
        for v in VARIANTS[1:]:
            if v.applies is None or v.applies(case):
                out.append((name, v.name, strategies[0] if strategies[0] is None else "sync"))
    return out


def main(argv):
    p = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    p.add_argument("jobs", nargs="*", help="CASE, or CASE:VARIANT[:STRATEGY] (variants: " + ", ".join(v.name for v in VARIANTS) + ")")
    p.add_argument("--aqr", default="cargo aqr")
    p.add_argument("--work")
    p.add_argument("-j", "--jobs", type=int, default=os.cpu_count() or 1, dest="threads")
    a = p.parse_args(argv)
    if os.name == "nt":
        print("compress.py: trees, links and extended attributes are built as on Unix alone; not on Windows", file=sys.stderr)
        return 2
    sys.stdout.reconfigure(errors="backslashreplace")
    all_names = sorted(os.path.splitext(os.path.basename(f))[0] for f in glob.glob(os.path.join(CASES, "*.edn")))
    jobs = []
    for token in a.jobs or all_names:
        name, *rest = token.split(":")
        if name not in all_names:
            p.error(f"no case {name}")
        if rest:
            case = Case(os.path.join(CASES, name + ".edn"))
            jobs.append((name, rest[0], rest[1] if len(rest) > 1 else (None if not case.updates else STRATEGIES[0])))
        else:
            jobs += jobs_for(name)
    work = a.work or tempfile.mkdtemp(prefix="aqr-compress-")
    os.makedirs(work, exist_ok=True)
    aqr = check.runner(check.command(a.aqr), HERE)
    counts = {}
    with concurrent.futures.ProcessPoolExecutor(max(a.threads, 1)) as pool:
        for name, (status, msg) in pool.map(checked, jobs, [aqr] * len(jobs), [work] * len(jobs)):
            counts[status] = counts.get(status, 0) + 1
            print(f"{status:8} {name}: {msg}", flush=True)
    print(", ".join(f"{k} {counts.get(k, 0)}" for k in ("ok", "skip", "fail", "error")), f"of {len(jobs)}")
    if not a.work:
        shutil.rmtree(work, ignore_errors=True) if not os.path.exists(work) else remove(work)
    return 1 if counts.get("fail") or counts.get("error") else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
