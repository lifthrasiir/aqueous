#!/bin/bash
# Corpora for the registered dictionary "text-latin" (docs/shorthand-dictionaries.md), into CORPUS
# (F:/Data/aqr-corpus/text-dict unless set).
# Measurement only: nothing here goes into the repository but counts and the strings that pass
# the document-frequency threshold (and bytes from pd/, whose sources are public domain or CC0).
#
#   cc/     Common Crawl WET (plain text of pages) and a WARC of each crawl (raw HTML): counting
#           only, any license.
#   pd/     public domain / CC0 text whose bytes may be taken.
#   eval/   small text files as aqr meets them, for measuring; eval/held/ is the final check only.
#
# Usage: scripts/text-dict/fetch.sh cc|ccwarc|pd|evalset (PYTHON: the venv's, for pd)
set -eu
here=$(cd "$(dirname "$0")" && pwd)
mkdir -p "${CORPUS:=F:/Data/aqr-corpus/text-dict}"
cd "$CORPUS"

cc() {
    mkdir -p cc
    for crawl in CC-MAIN-2024-46 CC-MAIN-2025-47 CC-MAIN-2026-47; do
        [ -f cc/$crawl.wet.paths.gz ] ||
            curl -sSf -o cc/$crawl.wet.paths.gz https://data.commoncrawl.org/crawl-data/$crawl/wet.paths.gz
        # 10 segments picked by a fixed seed
        zcat cc/$crawl.wet.paths.gz | awk 'BEGIN { srand(20261213) } { print rand() "\t" $0 }' |
            sort -k1,1 | head -10 | cut -f2 | while read -r p; do
                f=cc/$crawl-$(basename "$p")
                if [ ! -f "$f" ]; then
                    curl -sSf --retry 20 --retry-delay 10 --retry-all-errors -o "$f.part" "https://data.commoncrawl.org/$p"
                    mv "$f.part" "$f"
                fi
            done
    done
}

get() {  # PATH FILE: a file of Common Crawl, retried as it throttles
    if [ ! -f "$2" ]; then
        curl -sSf --retry 20 --retry-delay 10 --retry-all-errors -o "$2.part" "https://data.commoncrawl.org/$1"
        mv "$2.part" "$2"
    fi
}

warc() {  # CRAWL DIR: one WARC of CRAWL picked by a fixed seed into DIR, and the WET of the same
    # segment into DIR/lang/ (the languages of its pages, which a WARC does not tell)
    local crawl=$1 dir=$2
    mkdir -p "$dir/lang"
    [ -f "$dir/$crawl.warc.paths.gz" ] ||
        curl -sSf -o "$dir/$crawl.warc.paths.gz" https://data.commoncrawl.org/crawl-data/$crawl/warc.paths.gz
    local p=$(zcat "$dir/$crawl.warc.paths.gz" | awk 'BEGIN { srand(20261213) } { print rand() "\t" $0 }' | sort -k1,1 | head -1 | cut -f2)
    get "$p" "$dir/$crawl-$(basename "$p")"
    local w=${p/\/warc\//\/wet\/}
    get "${w%.warc.gz}.warc.wet.gz" "$dir/lang/$crawl-$(basename "${p%.warc.gz}").warc.wet.gz"
}

ccwarc() {  # one WARC (raw HTML) of each crawl of cc/, for counting markup, which WET lacks
    for crawl in CC-MAIN-2024-46 CC-MAIN-2025-47 CC-MAIN-2026-47; do
        warc $crawl cc
    done
}

hf() {  # DATASET FILE...: files of a Common Pile dataset into pd/raw/
    local d=$1; shift
    mkdir -p pd/raw
    for f in "$@"; do
        local out=pd/raw/$d-$f
        if [ ! -f "$out" ]; then
            curl -sSfL --retry 3 -o "$out.part" "https://huggingface.co/datasets/common-pile/$d/resolve/main/$f"
            mv "$out.part" "$out"
        fi
    done
}

pd() {
    hf python_enhancement_proposals_filtered peps-dolma-0000.json.gz
    hf usgpo_filtered usgpo-0000.json.gz usgpo-0001.json.gz
    # the shards are by language: Markdown 0-17, C 18, C++ 20, C# 28, Go 34, Java 38, JavaScript 50,
    # PHP 65, Python 73, Ruby 85, Rust 86, Shell 87, Swift 89, TypeScript 91; one or more of each
    hf stackv2_edu_filtered $(for i in 00 01 02 18 20 28 34 38 50 65 73 85 86 87 89 91; do echo stack-edu-00$i.json.gz; done)
    hf stackv2_html_filtered stackv2_html-0000.json.gz
    local py=${PYTHON:-python}
    for s in peps:python_enhancement_proposals_filtered usgpo:usgpo_filtered stack-edu:stackv2_edu_filtered stack-html:stackv2_html_filtered; do
        [ -f pd/${s%%:*}.jsonl ] || "$py" -I "$here/pd_filter.py" pd/${s%%:*}.jsonl pd/raw/${s#*:}-*
    done
}

evalset() {  # shallow clones of eval-repos.txt, one WARC of a crawl cc/ does not use
    mkdir -p eval/raw/repos eval/raw/warc
    grep -v '^#' "$here/eval-repos.txt" | while read -r repo _; do
        local d=eval/raw/repos/${repo/\//_}
        [ -d "$d" ] || git clone -q --depth 1 --single-branch "https://github.com/$repo" "$d"
    done
    warc CC-MAIN-2026-43 eval/raw/warc
}

"$@"
