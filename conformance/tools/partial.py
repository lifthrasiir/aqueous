"""Checks the partial results of aqr (spec, "Partial access") against the full result.

    python partial.py [CASE.edn...] [--aqr "cargo aqr"] [--work DIR] [-j N]

A decompressor may compute a part of the result alone: some entries, a byte range of a file, the
names without the contents. aqr does so through `aqr --ipc` (aqripc(7): `list`, `stat`, `read` of
an archive opened by its metadata), `aqr -t --json` and `aqr -d ARCHIVE PATH -o -`. For each case:

- whose `interpreted` is an archive value (G5): `-t --json` lists every entry of the value, by the
  bytes of its path, its kind, a file's size and a link's target (where it is text); IPC lists each
  directory as the value has it, every entry of its kind, size and target, and `stat` agrees,
  where every name of the directory is clean (`clean`: IPC serves names as `aqr -d` writes them,
  substituted where a file system doesn't take them, and lossily where they aren't of UTF-8);
  each file of such a path is read whole and at byte ranges (the first byte, the middle on, the
  last byte, past the end), giving those bytes of its content; the first is extracted alone
  (`-d ARCHIVE PATH -o -`). Files are read of 64 at most a case;
- with `reads` (case.cddl), mostly of an archive that fails in full: each read gives `result`, or
  `or` where it says what else conforms. A part depending on nothing at fault may be computed
  though the whole fails (G6), and a checksum covering only what was computed is verified (G7).
  A read of a whole file is also made by `-d ARCHIVE PATH -o -`.

A failure is told by the message of the error (`invalid archive: ...`), or by the exit code of
`aqr -d`; a resource failure is allowed of any read. An overlay archive given a base is skipped,
as by check.py.
"""

import argparse
import concurrent.futures
import glob
import json
import os
import shutil
import subprocess
import sys
import tempfile

import assemble
import check
import edn
from edn import Map
from extract import escaped, name_bytes

VERSION = 3  # of the protocol (aqripc(7))
READS = 64  # files read of a case, at most (limits-entries has 2^20)
FAILURES = {
    "invalid archive": "invalid",
    "resource failure": "resource",
    "unsupported failure": "unsupported",
    "decryption failure": "decryption",
    "base failure": "base",
}


class IpcError(Exception):
    def __init__(self, kind, message):
        super().__init__(f"{kind}: {message}")
        self.kind, self.message = kind, message

    def failure(self):
        """The failure of the spec the message tells, or None."""
        for k, v in FAILURES.items():
            if k in self.message:
                return v
        return None


class Ipc:
    """`aqr --ipc`, one request at a time."""

    def __init__(self, aqr):
        self.p = subprocess.Popen(aqr + ["--ipc"], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                  stderr=subprocess.DEVNULL)
        self.q = 0
        self.send({"hello": VERSION, "answers": [], "chunk": 4 << 20})
        hello = self.recv()
        if hello.get("hello") != VERSION:
            raise RuntimeError(f"hello: {hello}")

    def send(self, m):
        self.p.stdin.write(json.dumps(m).encode() + b"\n")
        self.p.stdin.flush()

    def recv(self):
        line = self.p.stdout.readline()
        if not line:
            raise RuntimeError("aqr --ipc ended")
        m = json.loads(line)
        if "blob" in m:
            m["bytes"] = self.p.stdout.read(m["blob"])
        return m

    def __call__(self, op, **args):
        self.q += 1
        self.send({"q": self.q, "op": op, **args})
        out = []
        while True:
            m = self.recv()
            if m.get("r") != self.q:
                raise RuntimeError(f"a reply out of turn: {m}")
            if "error" in m:
                raise IpcError(m["error"]["kind"], m["error"]["message"])
            out.append(m)
            if not m.get("more"):
                return out

    def read(self, archive, path, offset, length):
        return b"".join(m.get("bytes", b"") for m in self("read", archive=archive, path=path, offset=offset, len=length))

    def close(self):
        try:
            self.p.stdin.close()
        except OSError:
            pass
        self.p.wait()


def ipc_name(n):
    """A name as IPC gives it (a string, or `{"raw": HEX}` where it isn't text: of Windows its
    units of UTF-16, else its bytes), as `escaped` writes one."""
    if isinstance(n, str):
        return n
    b = bytes.fromhex(n["raw"])
    if os.name == "nt":
        b = b.decode("utf-16-le", "surrogatepass").encode("utf-8", "surrogatepass")
    return escaped(b)


def kind(node):
    if "children" in node:
        return "dir"
    if "content" in node:
        return "file"
    if "target" in node:
        return "link"
    return "other"


def ranges(n):
    """Byte ranges (offset, length) read of a file of `n` bytes, and the bytes they give."""
    r = [(0, n + 1), (n, 1), (n + 7, 3)]
    if n > 0:
        r += [(0, 1), (n - 1, 5)]
    if n > 2:
        r += [(1, n - 2), (n // 2, n)]
    return r


def clean(n):
    """Whether escaped name `n` is a name every file system takes as it is, which aqr serves
    unchanged: the others it serves as it extracts them (substituted, X3), and of the names not of
    UTF-8, lossily (the protocol has text alone for names)."""
    return (n.isprintable() and "%" not in n and n not in (".", "..") and len(n.encode()) <= 255
            and not any(c in n for c in '/\\:*?"<>|') and n == n.strip(" ."))


class Walk:
    """What `aqr --ipc` lists and reads of the value: the directories all of whose names are
    clean listed, the files of a clean path read."""

    def __init__(self, ipc, h):
        self.ipc, self.h, self.problems, self.files, self.reads = ipc, h, [], [], 0

    def node(self, node, path, entry):
        """Node `node` of the value at `path` (a list of names as IPC has them) against `entry` listed."""
        where = "/".join(path) or "(root)"
        if entry["kind"] != kind(node):
            self.problems.append(f"{where}: listed a {entry['kind']}, not a {kind(node)}")
            return
        if path:
            st = self.ipc("stat", archive=self.h, path="/".join(path))[-1]["entry"]
            if st.get("kind") != entry["kind"] or st.get("size") != entry.get("size"):
                self.problems.append(f"{where}: stat {st}, listed {entry}")
        if "children" in node:
            self.dir(node, path)
        elif "content" in node:
            content = node["content"]
            if entry.get("size") != len(content):
                self.problems.append(f"{where}: listed of size {entry.get('size')}, not {len(content)}")
            self.files.append(("/".join(path), content))
        elif "target" in node:
            target = escaped(name_bytes(node["target"]))
            if clean(target.replace("/", "x")) and ipc_name(entry.get("target", "")) != target:
                self.problems.append(f"{where}: listed of target {entry.get('target')!r}, not {target!r}")

    def dir(self, node, path):
        want = {escaped(name_bytes(n)): x for n, x in node["children"].items}
        if len(want) != len(node["children"].items) or not all(map(clean, want)):
            return
        listed = {}
        for m in self.ipc("list", archive=self.h, dir="/".join(path)):
            for e in m.get("entries", []):
                n = ipc_name(e["name"])
                if n in listed:
                    self.problems.append(f"{'/'.join(path + [n])}: listed twice")
                listed[n] = e
        for n in sorted(set(listed) - set(want)):
            self.problems.append(f"{'/'.join(path + [n])}: listed, not in the value")
        for n in sorted(set(want) - set(listed)):
            self.problems.append(f"{'/'.join(path + [n])}: in the value, not listed")
        for n in sorted(set(want) & set(listed)):
            self.node(want[n], path + [n], listed[n])

    def contents(self):
        for p, content in self.files[:READS]:
            for off, ln in ranges(len(content)):
                got = self.ipc.read(self.h, p, off, ln)
                self.reads += 1
                if got != content[off:off + ln]:
                    self.problems.append(f"{p}: read [{off}, +{ln}] gave {len(got)} bytes, not those of its content")


TYPES = {"fifo": "fifo", "char-device": "chr", "block-device": "blk"}


def listed_value(root):
    """The entries of value `root` as `aqr -t --json` lists them: (path bytes, type, size, target
    where it is text), sorted."""
    out = []

    def walk(node, path):
        if "children" in node:
            t, size, target = "dir", None, None
        elif "content" in node:
            t, size, target = "file", len(node["content"]), None
        elif "target" in node:
            b = name_bytes(node["target"])
            t, size, target = "link", None, (b.decode() if escaped(b) == b.decode("utf-8", "replace") else None)
        else:
            t, size, target = TYPES.get(node.get("kind"), "special"), None, None
        if path:
            out.append((path, t, size, target))
        for n, x in node.get("children", Map()).items:
            walk(x, (path + b"/" if path else b"") + name_bytes(n))

    walk(root, b"")
    return sorted(out, key=repr)


def listed_aqr(entries):
    out = []
    for e in entries:
        path = bytes.fromhex(e["path_hex"]) if "path_hex" in e else e["path"].encode()
        target = e.get("target") if e["type"] == "link" and "\ufffd" not in e.get("target", "") else None
        out.append((path, e["type"], e.get("size"), target))
    return sorted(out, key=repr)


def run(aqr, case, args):
    """aqr of `args` (the passphrase of the case given): its exit code, standard output and error."""
    if "passphrase" in case:
        pw = case["passphrase"]
        pw = pw.encode("utf-8") if isinstance(pw, str) else pw
        r = subprocess.run(aqr + ["-P"] + args, input=pw + b"\n", capture_output=True)
    else:
        r = subprocess.run(aqr + args, stdin=subprocess.DEVNULL, capture_output=True)
    # (less what cargo aqr's runner tells of itself)
    err = "\n".join(x for x in r.stderr.decode(errors="replace").splitlines() if not x.startswith("aqr-bincache:"))
    return r.returncode, r.stdout, err.strip()


def aqr_d(aqr, f, case, path):
    """`aqr -d F PATH -o -` (of a single file's archive, no PATH): the bytes written, or the
    failure (by the exit code), and the error."""
    code, out, err = run(aqr, case, ["-d", f] + ([path] if path is not None else []) + ["-o", "-"])
    if code == 0:
        return out, ""
    return check.EXIT.get(code, f"exit {code}"), err


def opened(ipc, f, case):
    args = {"path": f}
    if "passphrase" in case:
        pw = case["passphrase"]
        if not isinstance(pw, str):
            raise IpcError("skip", "a passphrase not of text, which IPC doesn't take")
        args["passphrase"] = pw
    return ipc("open", **args)[-1]


def full(case, f, aqr, here):
    """G5: what is listed and read of an archive value is the value's."""
    want = check.external(case["interpreted"], here)
    root = want["root"]
    problems = []
    # the names without the contents: every entry, by its bytes
    code, out, err = run(aqr, case, ["-t", "--json", f])
    if code != 0:
        got = check.EXIT.get(code, f"exit {code}")
        return ("resource" if got == "resource" else "fail"), f"-t --json: {got}: {err[:300]}"
    entries = json.loads(out)["entries"]
    if "children" in root:
        have, expect = listed_aqr(entries), listed_value(root)
        if have != expect:
            problems += [f"-t --json lists {x}, not in the value" for x in have if x not in expect][:5]
            problems += [f"-t --json doesn't list {x}" for x in expect if x not in have][:5]
    elif len(entries) != 1 or entries[0].get("size") != len(root["content"]):
        problems.append(f"-t --json of a single file's archive: {entries}")
    ipc = Ipc(aqr)
    try:
        try:
            o = opened(ipc, f, case)
        except IpcError as e:
            if e.kind == "skip":
                return "skip", e.message
            return ("resource" if e.failure() == "resource" else "fail"), f"open: {e}"
        w = Walk(ipc, o["archive"])
        try:
            if "children" in root:
                w.dir(root, [])
            else:
                # a single file's archive: its one entry the file
                es = [e for m in ipc("list", archive=o["archive"], dir="") for e in m.get("entries", [])]
                if not o.get("single") or len(es) != 1:
                    w.problems.append(f"a single file's archive opened single={o.get('single')}, of {len(es)} entries")
                else:
                    w.node(root, [ipc_name(es[0]["name"])], es[0])
            w.contents()
        except IpcError as e:
            if e.failure() == "resource":
                return "resource", str(e)
            w.problems.append(str(e))
    finally:
        ipc.close()
    problems += w.problems
    # one file extracted alone
    alone = None
    if "children" not in root:
        alone = (None, root["content"])
    elif w.files:
        alone = w.files[0]
    if alone and not problems:
        got, err = aqr_d(aqr, f, case, alone[0])
        if got == "resource":
            return "resource", err
        if got != alone[1]:
            problems.append(f"-d {alone[0] or ''} -o -: {got if isinstance(got, str) else f'{len(got)} bytes'}, not its content: {err[:200]}")
    if problems:
        return "fail", "\n      " + "\n      ".join(problems[:10])
    return "ok", f"{len(entries)} listed, {len(w.files)} files, {w.reads} reads"


def shown(x):
    """A result as told: a failure, bytes (the first 32), names."""
    if isinstance(x, (bytes, bytearray)):
        return repr(bytes(x[:32])) + ("..." if len(x) > 32 else "")
    return x if isinstance(x, str) else repr(x)


def judged(what, got, read):
    """`got` (bytes or a failure) against the `result` of read `read` (or its `or`)."""
    if got == "resource":
        return None
    for key in ("result", "or"):
        if key in read and got == read[key]:
            return None
    return f"{what}: {shown(got)}, not {shown(read['result'])}" + (f" nor {shown(read['or'])}" if "or" in read else "")


def listing(read):
    """The names a `list` read expects, as IPC has them."""
    r = dict(read.items) if isinstance(read, Map) else dict(read)
    for key in ("result", "or"):
        if key in read and isinstance(read[key], list):
            r[key] = sorted(escaped(name_bytes(n)) for n in read[key])
    return r


def reads(case, f, aqr, here):
    """The `reads` of a case: G6 and G7."""
    problems, n = [], 0
    ipc = Ipc(aqr)
    try:
        try:
            h = opened(ipc, f, case)["archive"]
        except IpcError as e:
            if e.kind == "skip":
                return "skip", e.message
            h, opening = None, e
        for read in case["reads"]:
            read = check.external(read, here)
            n += 1
            if "list" in read:
                what = f"list {read['list']!r}"
                if h is None:
                    got = opening.failure() or str(opening)
                else:
                    try:
                        got = sorted(ipc_name(e["name"]) for m in ipc("list", archive=h, dir=read["list"]) for e in m.get("entries", []))
                    except IpcError as e:
                        got = e.failure() or str(e)
                if (p := judged(what, got, listing(read))):
                    problems.append(p)
                continue
            path = read["path"]
            off, ln = read.get("range", [0, None])
            what = f"read {path}" + (f" [{off}, +{ln}]" if "range" in read else "")
            if h is None:
                got = opening.failure() or str(opening)
            else:
                try:
                    if ln is None:
                        ln = ipc("stat", archive=h, path=path)[-1]["entry"].get("size", 0) + 1
                    got = ipc.read(h, path, off, ln)
                except IpcError as e:
                    got = e.failure() or str(e)
            if (p := judged(what, got, read)):
                problems.append(p)
            if "range" not in read:
                n += 1
                got, err = aqr_d(aqr, f, case, path)
                if (p := judged(f"-d {path} -o -", got, read)):
                    problems.append(p + (f": {err[:200]}" if err else ""))
    finally:
        ipc.close()
    if problems:
        return "fail", "\n      " + "\n      ".join(problems[:10])
    return "ok", f"{n} reads"


def partial(path, aqr, work):
    case, data = assemble.assemble(path)
    a = case["archive"]
    if "base" in case and isinstance(a, Map) and a.get("header_magic") == "OVERLAY_HEADER_MAGIC":
        return "skip", "an overlay archive given a base"
    if isinstance(case["interpreted"], str) and "reads" not in case:
        return "skip", f"{case['interpreted']}, no reads"
    name = os.path.splitext(os.path.basename(path))[0]
    f = os.path.join(work, name + ".aqr")
    with open(f, "wb") as o:
        o.write(data)
    here = os.path.dirname(os.path.abspath(path))
    results = []
    if not isinstance(case["interpreted"], str):
        results.append(full(case, f, aqr, here))
    if "reads" in case:
        results.append(reads(case, f, aqr, here))
    os.remove(f)
    for status in ("fail", "resource", "skip"):
        for s, msg in results:
            if s == status:
                return s, msg
    return "ok", "; ".join(m for _, m in results)


def checked(c, aqr, work):
    try:
        return check.deep(partial, c, aqr, work)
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
    work = a.work or tempfile.mkdtemp(prefix="aqr-partial-")
    os.makedirs(work, exist_ok=True)
    aqr = check.runner(check.command(a.aqr), here)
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
