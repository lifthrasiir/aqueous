"""Makes the overlay archives of tests/overlay.rs from cases of the conformance suite: each case's
archive as NAME.aqo, and its base as a standalone archive of the same value, NAME.base.aqr (as
check.py makes it).

    python make.py
"""

import os
import sys

here = os.path.dirname(os.path.abspath(__file__))
cases = os.path.join(here, "../../../../../conformance/cases")
sys.path.insert(0, os.path.join(cases, "../tools"))

import assemble  # noqa: E402
import check  # noqa: E402
from edn import Map  # noqa: E402

CASES = {
    "overlay": "overlay.edn",
    "imports": "overlay-imports.edn",
    "tombstones": "overlay-tombstones.edn",
    "single": "overlay-single-file.edn",
}

for name, case in CASES.items():
    path = os.path.join(cases, case)
    c, data = assemble.assemble(path)
    base = assemble.Assembler(os.path.dirname(path)).run(Map([("archive", check.base_archive(c["base"]))]))
    for ext, d in ((".aqo", data), (".base.aqr", base)):
        with open(os.path.join(here, name + ext), "wb") as o:
            o.write(d)
