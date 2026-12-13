#!/bin/bash
# Makes the registered dictionary "text-latin" (docs/shorthand-dictionaries.md) from nothing but
# the inputs of inputs.tsv, every step deterministic:
#   fetch.sh inputs, pd   the corpora, checked by their SHA-256
#   sources.py            the inputs of counting, count/{web,html,code,pd}.bin
#   text-dict-count       count/counted.tsv, strings in at least 50 sources
#   select.py             the dictionary, 64 KiB of raw content, and its provenance
# Writes DIR/text-latin.bin and DIR/text-latin.tsv (each string taken: the number of its sources, the
# group taking it, its score) and prints the dictionary's SHA-512/256, its registered hash. The
# registered dictionary is spec/dictionaries/: `build.sh DIR` gives the same bytes. Takes about
# 40 minutes and 7 GB beside the corpora.
#
# Usage: scripts/text-dict/build.sh DIR (CORPUS as fetch.sh)
set -eu
mkdir -p "$1"
out=$(realpath "$1")/text-latin.bin
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
py=$root/.venv/Scripts/python
[ -x "$py" ] || [ -x "$py.exe" ] || py=$root/.venv/bin/python
export CORPUS=${CORPUS:-F:/Data/aqr-corpus/text-dict}

PYTHON=$py bash "$here/fetch.sh" inputs
PYTHON=$py bash "$here/fetch.sh" pd
"$py" "$here/sources.py"
cargo build -q --release --manifest-path "$here/count/Cargo.toml" --target-dir "$root/target/text-dict-count"
(cd "$CORPUS/count" &&
    "$root/target/text-dict-count/release/text-dict-count" web.bin,html.bin,code.bin,pd.bin counted.tsv \
        --min 50 --max-atoms 24 --max-len 96)
"$py" "$here/select.py" "$out" --size 65536 --gain 1 --cost 1 --min-len 4 \
    --counted counted --groups web,html,code,pd --weights 0.25,0.25,0.5,0
mv "$out.tsv" "${out%.bin}.tsv"
"$py" -c 'import hashlib, sys; print(hashlib.new("sha512_256", open(sys.argv[1], "rb").read()).hexdigest(), sys.argv[1])' "$out"
