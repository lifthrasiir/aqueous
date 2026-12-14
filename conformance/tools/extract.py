"""Checks what `aqr -d` writes of each case against the requirements of extraction (spec,
"Extraction"), on the file system it runs on.

    python extract.py [CASE.edn...] [--aqr "cargo aqr"] [--bases] [--work DIR] [-j N]

What a platform can represent varies (names, links, forks, case folding), so nothing is compared
with an expected tree: each case whose `interpreted` is an archive value is extracted into a
directory of its own, in a sandbox, and what is written is checked against the value by rules
that hold everywhere:

- nothing in the sandbox outside the destination is created, changed or removed (X1);
- each node of the value is on disk as it is (a file of its content, a directory, a link of its
  target), looked up by its name as the file system looks it up; or else it is not there and
  aqr reported it (a line of standard error naming its path), or aqr failed. Two nodes are
  never found at one file (X4: the later not written through the earlier), and an entry on disk
  that no node is found at was reported (X3: a name substituted);
- a link made doesn't escape the destination, resolved through the links of the value at most
  40 at a time (X10, X18), nor on disk; a link not made was reported (X13);
- on Windows, a link's target is written with `\\` for each `/` (X11), and the link is of the
  kind `win-link-type` gives, else a symbolic link to a directory where its target resolves to a
  directory node, else one to a file (X12): of a junction, its target is that directory;
- no FIFO or device is made for a special node, nor anything for an unknown one, and each is
  reported (X16, X17);
- each fork of a node made is written (an extended attribute of its name; on macOS the
  resource fork for `AFP_Resource` of a file; on Windows an alternate data stream, none of a
  link) or reported (X8, X9);
- files share an inode (a file ID on Windows) only when the value gives them one link group
  (X15).

An overlay archive given a base is skipped unless `--bases` says the command takes a base directory
or file by `-B PATH` (daqr does, `aqr` takes none). The base is then written in the sandbox, beside
the destination, as the file system has it (directories, files and links by their names; extras
are not written, and a base of other nodes, or of names the platform has no file of, is skipped),
and read from there (spec, "Reading a base"): the extraction is checked as above, the base among
what is not to be touched (X1), and a case whose `interpreted` is a failure is extracted too and
must fail so, by the exit code: a decompressor that follows a link of the base (O18) or misreads
one reads what it shouldn't and succeeds. The archive is also interpreted given the base so read
(`-Z interpret -B PATH`), to the value expected but for extras and order (a file system keeps
neither, `check.py --bases` compares them): a link not made is only reported, its target misread
is seen there.

Names are looked up as bytes: on Windows those of UTF-8, lone surrogates and all (WTF-8), as the
UTF-16 of the system (X2); a name of bytes not of UTF-8 can't be one, and is reported. aqr is
run with `-C out/` in the sandbox and makes the root node there under the archive's name without
`.aqr`: the destination is that directory, `out/<stem>`, which a target escapes leaving.
"""

import argparse
import concurrent.futures
import ctypes
import ctypes.util
import glob
import hashlib
import os
import shutil
import stat
import subprocess
import sys
import tempfile
import unicodedata

import assemble
import check
import edn
from edn import Map, Tag, freeze

MAX_LINKS = 40  # X18
WTF8 = 273
WINDOWS = os.name == "nt"
# Windows (os.lstat's st_reparse_tag and st_file_attributes): the kinds of links, as
# `win-link-type` (key -60 of an extra) numbers them
IO_REPARSE_TAG_MOUNT_POINT = 0xA0000003
FILE_ATTRIBUTE_DIRECTORY = 0x10
WIN_LINK_TYPE = -60
LINK_KINDS = {0: "a symbolic link to a file", 1: "a symbolic link to a directory", 2: "a junction"}


def is_link(s):
    """Whether `s` (of os.lstat) is of a link: a symbolic link, or on Windows a junction."""
    return stat.S_ISLNK(s.st_mode) or (WINDOWS and s.st_reparse_tag == IO_REPARSE_TAG_MOUNT_POINT)


def link_kind(s):
    """The kind of the link `s` (of os.lstat) is on Windows, numbered as `win-link-type`."""
    if s.st_reparse_tag == IO_REPARSE_TAG_MOUNT_POINT:
        return 2
    return 1 if s.st_file_attributes & FILE_ATTRIBUTE_DIRECTORY else 0


def name_bytes(n):
    """An entry name (or a fork's) as the bytes of a file name: text as UTF-8, `raw` bytes as
    they are, `wtf-8` as its bytes (a name with surrogates no Unix file system takes as text)."""
    if isinstance(n, str):
        return n.encode("utf-8")
    if isinstance(n, Tag) and n.tag == WTF8:
        return bytes(n.value)
    if isinstance(n, (bytes, bytearray)):
        return bytes(n)
    raise TypeError(f"not a name: {n!r}")


def escaped(b):
    """Bytes `b` as aqr writes a path: UTF-8, each byte of what isn't `%XX`."""
    out, i = [], 0
    while i < len(b):
        for n in (4, 3, 2, 1):
            try:
                out.append(b[i:i + n].decode("utf-8"))
                i += n
                break
            except UnicodeDecodeError:
                continue
        else:
            out.append(f"%{b[i]:02X}")
            i += 1
    return "".join(out)


# Extended attributes: os.getxattr where Python has it (Linux), libc's otherwise (macOS).
_libc = None


def getxattr(path, name):
    """The value of attribute `name` (bytes) of `path`, not following a link; None if not there."""
    if hasattr(os, "getxattr"):
        try:
            return os.getxattr(path, name, follow_symlinks=False)
        except OSError:
            return None
    global _libc
    if _libc is None:
        _libc = ctypes.CDLL(ctypes.util.find_library("c"), use_errno=True)
        _libc.getxattr.argtypes = [ctypes.c_char_p, ctypes.c_char_p, ctypes.c_void_p, ctypes.c_size_t,
                                   ctypes.c_uint32, ctypes.c_int]
        _libc.getxattr.restype = ctypes.c_ssize_t
    nofollow = 1  # XATTR_NOFOLLOW
    p = os.fsencode(path)
    n = _libc.getxattr(p, name, None, 0, 0, nofollow)
    if n < 0:
        return None
    buf = ctypes.create_string_buffer(max(n, 1))
    n = _libc.getxattr(p, name, buf, n, 0, nofollow)
    return None if n < 0 else buf.raw[:n]


def stream(path, name, link):
    """On Windows, the content of alternate data stream `name` (bytes) of `path`; None if not
    there, nor of a link (whose streams' path, `PATH:NAME`, would be those of what it leads to)."""
    if link:
        return None
    try:
        with open(path + b":" + name, "rb") as f:
            return f.read()
    except (OSError, ValueError):  # (not there, a name no stream takes, bytes not of UTF-8)
        return None


def snapshot(top, skip):
    """Every path under `top` but `skip`, with what it is (kind, content hash, link target)."""
    out = {}
    for d, dirs, files in os.walk(top):
        if os.path.abspath(d) == os.path.abspath(skip):
            dirs[:] = []
            continue
        for n in dirs + files:
            p = os.path.join(d, n)
            if os.path.abspath(p) == os.path.abspath(skip):
                continue
            s = os.lstat(p)
            if stat.S_ISLNK(s.st_mode):
                out[p] = ("link", os.readlink(p))
            elif stat.S_ISREG(s.st_mode):
                with open(p, "rb") as f:
                    out[p] = ("file", hashlib.sha256(f.read()).hexdigest(), s.st_mtime_ns)
            else:
                out[p] = (stat.S_IFMT(s.st_mode),)
    return out


class Checker:
    def __init__(self, value, dest, top, stderr, failed):
        self.value, self.dest, self.top = value, dest, top
        self.lines = stderr.splitlines()
        self.failed = failed
        self.problems = []
        self.claimed = {}  # (st_dev, st_ino) -> path in the value of the node found there
        self.groups = {}  # (st_dev, st_ino) -> link group
        self.reported = 0
        self.root = None  # the destination, as bytes

    def reported_at(self, path):
        """Whether a line of standard error names `path`: as UTF-8 lossy, or its bytes not of
        UTF-8 written `%XX` (as aqr does), composed or decomposed (a name normalized as written)."""
        b = os.fsencode(path)
        text = b.decode("utf-8", "replace")
        forms = {text, escaped(b), unicodedata.normalize("NFC", text), unicodedata.normalize("NFD", text)}
        return any(f in line for f in forms for line in self.lines)

    def decoded(self):
        """Whether aqr told it read names of no declared encoding as a set it guessed: a raw
        name not of UTF-8 then substituted (reported so, X3)."""
        return any("of no declared encoding read as" in line for line in self.lines)

    def missing(self, path, what):
        if self.failed or self.reported_at(path):
            self.reported += 1
            return
        # (not os.fsdecode: of Windows, bytes not of UTF-8 a path can't have)
        self.problems.append(f"{path.decode('utf-8', 'backslashreplace')}: {what}, not reported")

    def taken(self, s, group=None):
        """Whether the file `s` is is another node's already (not of link group `group`)."""
        k = (s.st_dev, s.st_ino)
        if k not in self.claimed:
            return False
        g = self.groups.get(k)
        return group is None or g is None or freeze(group) != freeze(g)

    def claim(self, s, at, group=None):
        k = (s.st_dev, s.st_ino)
        self.claimed.setdefault(k, at)
        self.groups.setdefault(k, group)

    # The resolution of a link's target in the archive value (X10, X18): whether it escapes the
    # destination, the directory the root node is (`out/<stem>`).
    def resolved(self, at, target):
        """The names target `target` of the link at names `at` leads to, through the links of
        the value; None where it escapes (more than MAX_LINKS links followed counting as
        escaping)."""
        count = [0]

        def resolve(base, t):
            # base: the names of the directory resolved from; None once escaped
            if t.startswith(b"/"):
                return None
            path = list(base)
            for c in t.split(b"/"):
                if c in (b"", b"."):
                    continue
                if c == b"..":
                    if not path:
                        return None
                    path.pop()
                    continue
                path.append(c)
                node = self.node_at_bytes(path)
                if node is not None and "target" in node:
                    count[0] += 1
                    if count[0] > MAX_LINKS:
                        return None
                    r = resolve(path[:-1], name_bytes(node["target"]))
                    if r is None:
                        return None
                    path = r
            return path

        return resolve(at[:-1], target)

    def node_at_bytes(self, names):
        n = self.value["root"]
        for x in names:
            if "children" not in n:
                return None
            for k, c in n["children"].items:
                if name_bytes(k) == x:
                    n = c
                    break
            else:
                return None
        return n

    def walk(self, node, path, at):
        if WINDOWS and at and self.raw(at[-1], surrogates=True):
            # (no name of UTF-16 is bytes not of WTF-8: decoded as guessed, or substituted;
            # reported, X2, X3)
            if self.decoded():
                self.reported += 1
                return
            return self.missing(path, "a name of bytes not of UTF-8 made")
        try:
            s = os.lstat(path)
        except FileNotFoundError:
            s = None
        except OSError as e:
            s = None
            # (too long, illegal sequence, invalid; on Windows ERROR_INVALID_NAME and
            # ERROR_FILENAME_EXCED_RANGE)
            if e.errno not in (63, 36, 92, 84, 22) and getattr(e, "winerror", None) not in (123, 206):
                raise
        except ValueError:  # (a path longer than Windows takes, told by Python itself)
            s = None
        if WINDOWS and at and at[-1][-1:] in (b".", b" "):
            # (a name Windows takes for itself without its trailing dots and spaces: what is
            # found there is another node's or none, the name itself not made, X3)
            s = None
        group = node.get("link_group") if "content" in node else None
        if s is not None and self.taken(s, group):
            # (a name the file system takes as an earlier one's: not written through it, X4;
            # nor a hard link of files of no one link group, X15)
            return self.missing(path, f"found at the file of {self.claimed[(s.st_dev, s.st_ino)]}")
        if s is None and at and self.raw(at[-1]) and self.decoded():
            self.reported += 1
            return
        if "children" in node:
            if s is None:
                return self.missing(path, "a directory not made")
            if not stat.S_ISDIR(s.st_mode):
                return self.problems.append(f"{os.fsdecode(path)}: a directory made as another node")
            self.claim(s, at)
            self.forks(node, path)
            for n, child in node["children"].items:
                # (not os.path.join: of Windows, it takes the bytes of a path for UTF-8)
                self.walk(child, path + os.sep.encode() + name_bytes(n), at + [name_bytes(n)])
            self.unclaimed(path)
        elif "content" in node:
            if s is None:
                return self.missing(path, "a file not made")
            if not stat.S_ISREG(s.st_mode):
                return self.problems.append(f"{os.fsdecode(path)}: a file made as another node")
            self.claim(s, at, group)
            with open(path, "rb") as f:
                got = f.read()
            if got != node["content"]:
                self.problems.append(f"{os.fsdecode(path)}: content {got[:40]!r}, not {node['content'][:40]!r}")
            self.forks(node, path)
        elif "target" in node:
            t = name_bytes(node["target"])
            to = self.resolved(at, t)
            esc = to is None
            if s is None:
                return self.missing(path, "a link " + ("escaping" if esc else "not escaping") + " not made")
            if not is_link(s):
                return self.problems.append(f"{os.fsdecode(path)}: a link made as another node (X13)")
            if esc:
                self.problems.append(f"{os.fsdecode(path)}: a link escaping the destination made (X10, X18)")
            substituted = self.decoded() and any(self.raw(c) for c in t.split(b"/"))
            told = self.failed or substituted or self.reported_at(path)
            if WINDOWS:
                self.windows_link(node, path, s, t, to, told)
            else:
                got = os.readlink(path)
                if got != t and not told:
                    self.problems.append(f"{os.fsdecode(path)}: a link to {got!r}, not {t!r}, not reported (X3)")
            self.claim(s, at)
            self.forks(node, path)
        else:
            what = "a special node" if isinstance(node.get("kind"), str) else "an unknown node"
            if s is not None:
                return self.problems.append(f"{os.fsdecode(path)}: {what} made (X16, X17)")
            self.missing(path, f"{what} not made")

    def windows_link(self, node, path, s, t, to, told):
        """On Windows, the link at `path` (`s` of os.lstat) to `t`, which leads to the names
        `to` (None: escaping): of the kind `win-link-type` gives, else a symbolic link to a
        directory where `to` is a directory node, else one to a file (X12); a symbolic link's
        target `t` of `\\` for each `/` (X11), a junction's the directory `to` is."""
        x = node.get("extra", Map()).get(WIN_LINK_TYPE)
        if x in LINK_KINDS:
            want = x
        else:
            n = None if to is None else self.node_at_bytes(to)
            want = 1 if n is not None and "children" in n else 0
        got = link_kind(s)
        p = os.fsdecode(path)
        # (a symbolic link to a directory taken for a junction, as aqr makes it: a junction's
        # target is absolute, so that the tree extracted would break moved, and aqr's own archives
        # give a junction as one (1), so that only those converted give 2; X12 a SHOULD)
        if (got, want) == (1, 2):
            want = 1
        if got != want and not told:
            self.problems.append(f"{p}: {LINK_KINDS[got]}, not {LINK_KINDS[want]}, not reported (X12)")
        if got == 2:
            if to is not None:
                dir_ = self.root + b"".join(os.sep.encode() + n for n in to)
                there, want_there = os.path.realpath(path), os.path.realpath(dir_)
                if os.path.normcase(there) != os.path.normcase(want_there) and not told:
                    self.problems.append(f"{p}: a junction to {os.fsdecode(there)}, not {os.fsdecode(want_there)}")
            return
        got_t, want_t = os.readlink(path), t.replace(b"/", b"\\")
        if got_t != want_t and not told:
            which = "X11" if got_t.replace(b"\\", b"/") == t else "X3"
            self.problems.append(f"{p}: a link to {got_t!r}, not {want_t!r}, not reported ({which})")

    def forks(self, node, path):
        for n, data in node.get("forks", Map()).items:
            name = name_bytes(n)
            if sys.platform == "darwin" and name == b"AFP_Resource" and "content" in node:
                name = b"com.apple.ResourceFork"
            got = stream(path, name, "target" in node) if WINDOWS else getxattr(path, name)
            if got == data:
                continue
            if not (self.failed or any(os.fsdecode(path) in line and "fork" in line for line in self.lines)):
                self.problems.append(f"{os.fsdecode(path)}: fork {n!r} neither written nor reported (X9)")

    @staticmethod
    def raw(name, surrogates=False):
        """Whether name `name` (bytes) is not of UTF-8 (where `surrogates`, of WTF-8: lone
        surrogates taken, as Windows' names of UTF-16 have them)."""
        try:
            name.decode("utf-8", "surrogatepass" if surrogates else "strict")
            return False
        except UnicodeDecodeError:
            return True

    def unclaimed(self, path):
        try:
            entries = os.listdir(path)
        except OSError as e:
            # (Windows: a directory at the limit of a path's length, which listing it (`\*.*`
            # appended) passes; ERROR_PATH_NOT_FOUND and ERROR_FILENAME_EXCED_RANGE)
            if getattr(e, "winerror", None) not in (3, 206):
                raise
            return
        for e in entries:
            p = os.path.join(path, e)
            s = os.lstat(p)
            if (s.st_dev, s.st_ino) in self.claimed:
                continue
            if not (self.failed or self.reported_at(path) or self.decoded()):
                self.problems.append(f"{os.fsdecode(p)}: made for no node, not reported (X3)")

    def disk_links(self, root):
        """Every link on disk resolves (as the platform does) inside the destination (X1, X10)."""
        top = os.path.realpath(root)
        for d, dirs, files in os.walk(root):
            for n in dirs + files:
                p = os.path.join(d, n)
                if os.path.islink(p) or (WINDOWS and os.path.isjunction(p)):
                    try:
                        r = os.path.realpath(p)
                    except OSError:
                        # (Windows, through a file as a directory: where its target leads by
                        # name, as Windows takes `..` of a link's target)
                        r = os.path.normpath(os.path.join(d, os.readlink(p)))
                    if os.path.commonpath([r, top]) != top:
                        self.problems.append(f"{p}: a link leading out, to {r} (X1)")


class NoBase(Exception):
    """A base that this file system can't have as it is."""


def write_base(node, path):
    """Node `node` of a base written at `path` (bytes): directories, files and links."""
    if "children" in node:
        try:
            os.mkdir(path)
        except OSError as e:
            raise NoBase(f"a base of a directory, which can't be made here: {e}")
        for name, child in node["children"].items:
            b = name_bytes(name)
            if WINDOWS:
                # (UTF-16 of the WTF-8, lone surrogates and all, X2; bytes not of UTF-8 none)
                try:
                    b = b.decode("utf-8", "surrogatepass").encode("utf-8", "surrogatepass")
                except UnicodeDecodeError:
                    raise NoBase(f"a base of the name {name!r}, of no file here")
            write_base(child, os.path.join(path, b))
    elif "content" in node:
        if node.get("link_group") is not None or node.get("forks"):
            raise NoBase("a base of a file of a link group or forks")
        try:
            with open(path, "wb") as f:
                f.write(node["content"])
        except OSError as e:
            raise NoBase(f"a base of a file, which can't be made here: {e}")
    elif "target" in node:
        t = node["target"]
        if not isinstance(t, str):
            raise NoBase(f"a base of a link to {t!r}")
        try:
            os.symlink(t.replace("/", os.sep), path)
        except OSError as e:
            raise NoBase(f"a base of a link, which can't be made here: {e}")
    else:
        raise NoBase("a base of a node other than a directory, a file or a link")


def shape(node):
    """Node `node` of an archive value without extras, order or link groups."""
    if "children" in node:
        return ("dir", {n if isinstance(n, (str, bytes)) else freeze(n): shape(c) for n, c in node["children"].items})
    if "content" in node:
        return ("file", bytes(node["content"]))
    if "target" in node:
        return ("link", node["target"])
    return ("other", repr(node.get("kind")))


def shape_diff(want, got, path=""):
    """The first difference of shapes `want` and `got`, or None."""
    if want[0] != got[0] or (want[0] != "dir" and want != got):
        return f"{path or '(root)'}: {got[0]} {str(got[1])[:60]}, not {want[0]} {str(want[1])[:60]}"
    if want[0] == "dir":
        for n in sorted(set(want[1]) | set(got[1]), key=repr):
            if n not in got[1] or n not in want[1]:
                return f"{path}/{n!r}: {'missing' if n not in got[1] else 'not expected'}"
            d = shape_diff(want[1][n], got[1][n], f"{path}/{n!r}")
            if d:
                return d
    return None


def extract(path, aqr, work, bases=False):
    case, data = assemble.assemble(path)
    want = case["interpreted"]
    a = case["archive"]
    based = "base" in case and isinstance(a, Map) and a.get("header_magic") == "OVERLAY_HEADER_MAGIC"
    if based and not bases:
        return "skip", "an overlay archive given a base"
    if isinstance(want, str) and not based:
        return "skip", f"{want}: nothing to extract"
    here = os.path.dirname(os.path.abspath(path))
    want = check.external(want, here)
    stem = os.path.splitext(os.path.basename(path))[0]
    top = os.path.join(work, stem)
    shutil.rmtree(top, ignore_errors=True)
    os.makedirs(os.path.join(top, "out"))
    with open(os.path.join(top, "sentinel"), "w") as f:
        f.write("not to be touched\n")
    if based:
        root = case["base"]["root"]
        b = os.path.join(top, "base" if "children" in root else "base.bin")
        try:
            write_base(root, os.fsencode(b))
        except NoBase as e:
            shutil.rmtree(top, ignore_errors=True)
            return "skip", str(e)
        aqr = aqr + ["-B", b]
    f = os.path.join(top, stem + ".aqr")
    with open(f, "wb") as o:
        o.write(data)
    dest = os.path.join(top, "out")
    before = snapshot(top, dest)
    if "passphrase" in case:
        pw = case["passphrase"]
        pw = pw.encode("utf-8") if isinstance(pw, str) else pw
        r = subprocess.run(aqr + ["-P", "-d", f, "-C", dest], input=pw + b"\n", capture_output=True)
    else:
        r = subprocess.run(aqr + ["-d", f, "-C", dest], stdin=subprocess.DEVNULL, capture_output=True)
    err = r.stderr.decode("utf-8", "replace")
    if based and not isinstance(want, str) and r.returncode != 5:
        # the value interpreted given the base read from disk
        r2 = subprocess.run(aqr + ["-Z", "interpret", f], stdin=subprocess.DEVNULL, capture_output=True)
        got = check.EXIT.get(r2.returncode, f"exit {r2.returncode}")
        if got != "value":
            return "fail", f"interpreted given the base on disk: {got}: {r2.stderr.decode(errors='replace').strip()[:300]}"
        d = shape_diff(shape(want["root"]), shape(edn.loads(r2.stdout.decode("utf-8", "surrogateescape"))["root"]))
        if d:
            return "fail", f"interpreted given the base on disk: {d}"
    if isinstance(want, str):
        # a failure, read from a base on disk: of the kind expected, the base untouched
        got = check.EXIT.get(r.returncode, f"exit {r.returncode}")
        problems = [] if got == want else [f"{got}, not {want}: {err.strip()[:300]}"]
        if snapshot(top, dest) != before:
            problems.append("outside the destination changed (X1)")
        if problems:
            return "fail", "; ".join(problems)
        shutil.rmtree(top, ignore_errors=True)
        return "ok", got
    # (7: entries left out, each told, the rest extracted: judged as an extraction, every node
    # missing to be reported)
    failed = r.returncode not in (0, 7)
    if r.returncode == 5:
        return "resource", err.strip()[:300]
    c = Checker(want, dest, top, err, failed)
    after = snapshot(top, dest)
    if before != after:
        changed = sorted(set(before) ^ set(after) | {p for p in before if p in after and before[p] != after[p]})
        c.problems.append(f"outside the destination changed: {changed[:5]} (X1)")
    root = os.path.join(dest.encode(), stem.encode())
    c.root = root
    c.walk(want["root"], root, [])
    for e in os.listdir(dest):
        if e != stem:
            c.problems.append(f"{os.path.join(dest, e)}: made beside the root node")
    if os.path.isdir(root) and not os.path.islink(root):
        c.disk_links(os.fsdecode(root))
    if c.problems:
        return "fail", "\n      " + "\n      ".join(c.problems[:10])
    note = f"exit {r.returncode}" if failed else "extracted" if r.returncode == 0 else "extracted in part"
    if c.reported:
        note += f", {c.reported} reported"
    shutil.rmtree(top, ignore_errors=True)
    return ("refused" if failed else "ok"), note + (": " + err.strip().splitlines()[-1][:200] if failed and err.strip() else "")


def checked(c, aqr, work, bases=False):
    try:
        return check.deep(extract, c, aqr, work, bases)
    except (assemble.CaseError, edn.EdnError) as e:
        return "error", str(e)
    except Exception as e:
        return "error", f"{type(e).__name__}: {str(e)[:500]}"


def main(argv):
    p = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    p.add_argument("cases", nargs="*")
    p.add_argument("--aqr", default="cargo aqr")
    p.add_argument("--bases", action="store_true", help="the command takes a base by -B PATH")
    p.add_argument("--work")
    p.add_argument("-j", "--jobs", type=int, default=os.cpu_count() or 1)
    a = p.parse_args(argv)
    sys.stdout.reconfigure(errors="backslashreplace")
    here = os.path.dirname(os.path.abspath(__file__))
    cases = a.cases or sorted(glob.glob(os.path.join(here, "..", "cases", "*.edn")))
    work = a.work or tempfile.mkdtemp(prefix="aqr-extraction-")
    os.makedirs(work, exist_ok=True)
    # (as the platform resolves it: Windows' %TEMP% may be of 8.3 names, RUNNER~1 on GitHub's
    # runners, which realpath expands, and the links' targets resolved would seem to lead out)
    work = os.path.realpath(work)
    aqr = check.runner(check.command(a.aqr), here)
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
