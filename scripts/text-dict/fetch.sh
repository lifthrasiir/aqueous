#!/bin/bash
# Corpora for the registered dictionary "text-latin" (docs/shorthand-dictionaries.md), into CORPUS
# (F:/Data/aqr-corpus/text-dict unless set).
# Measurement only: nothing here goes into the repository but counts and the strings that pass
# the document-frequency threshold (and bytes from pd/, whose sources are public domain or CC0).
#
#   cc/     Common Crawl WET (plain text of pages) and a WARC of each crawl (raw HTML), with the
#           WET of the WARC's segment in cc/lang/ (its pages' languages): counting only, any
#           license.
#   pd/     public domain / CC0 text whose bytes may be taken (pd/raw/: Common Pile files as
#           published; pd/*.jsonl: the records of those licenses, by pd_filter.py).
#   eval/   small text files as aqr meets them, for measuring; eval/held/ is the final check only.
#
# Every file downloaded is listed in inputs.tsv (path under CORPUS, URL, SHA-256) and checked
# against it; Hugging Face files are pinned to a revision, the repositories of eval-repos.txt to a
# commit. The list was made on 2026-12-13: 10 WET files of each of CC-MAIN-2024-46, 2025-47 and
# 2026-47 and one WARC of each (and of CC-MAIN-2026-43 for eval/), picked by gawk's rand() after
# srand(20261213) from each crawl's paths; one or more Stack-Edu shards of each language
# (Markdown 0-17, C 18, C++ 20, C# 28, Go 34, Java 38, JavaScript 50, PHP 65, Python 73, Ruby 85,
# Rust 86, Shell 87, Swift 89, TypeScript 91).
#
# Usage: scripts/text-dict/fetch.sh inputs|pd|repos|all (PYTHON: the venv's, for pd)
set -eu
here=$(cd "$(dirname "$0")" && pwd)
mkdir -p "${CORPUS:=F:/Data/aqr-corpus/text-dict}"
cd "$CORPUS"

inputs() {  # every file of inputs.tsv, downloaded where missing, then all checked
    while IFS=$'\t' read -r path url _; do
        [ -f "$path" ] && continue
        mkdir -p "$(dirname "$path")"
        # (Common Crawl throttles with 503s)
        curl -sSfL --retry 20 --retry-delay 10 --retry-all-errors -o "$path.part" "$url"
        mv "$path.part" "$path"
    done < "$here/inputs.tsv"
    awk -F'\t' '{ print $3 "  " $1 }' "$here/inputs.tsv" | sha256sum --quiet -c -
}

pd() {  # the records of public domain and CC0 licenses of pd/raw/
    local py=${PYTHON:-python}
    for s in peps:python_enhancement_proposals_filtered usgpo:usgpo_filtered stack-edu:stackv2_edu_filtered stack-html:stackv2_html_filtered; do
        [ -f pd/${s%%:*}.jsonl ] || "$py" -I "$here/pd_filter.py" pd/${s%%:*}.jsonl pd/raw/${s#*:}-*
    done
}

repos() {  # the repositories of eval-repos.txt at their commits, into eval/raw/repos/
    mkdir -p eval/raw/repos
    grep -v '^#' "$here/eval-repos.txt" | while read -r repo commit _; do
        local d=eval/raw/repos/${repo/\//_}
        if [ ! -d "$d" ]; then
            git init -q "$d"
            git -C "$d" fetch -q --depth 1 "https://github.com/$repo" "$commit"
            git -C "$d" checkout -q FETCH_HEAD
        fi
        [ "$(git -C "$d" rev-parse HEAD)" = "$commit" ] || { echo "$d is not at $commit" >&2; exit 1; }
    done
}

all() {
    inputs
    pd
    repos
}

"$@"
