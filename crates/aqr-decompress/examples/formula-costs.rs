//! Prints what each formula block of archives (`aqr -c`) costs to evaluate, by the terms of the
//! cost model under study (`aqr_archive::FormulaCost`), a line each, tab-separated, after a
//! header: for measuring the model's weights on a corpus. Last, the path of the first file of
//! the block's outputs and its formula, summarized (`aqr -I`'s). Encrypted archives are not read.

use aqr_archive::EntryNode;

fn main() {
    println!(
        "archive\tleaf\tstored\tdata\tinsns\toutputs\titems\titem_bytes\tsliced\tdistinct\tliteral\tmoved\tpatched\tapplies\tapplied_in\tapplied_out\tchecked\tdropped\tpeak\tpath\tformula"
    );
    let native = aqr_decompress::Native::default();
    for path in std::env::args().skip(1) {
        let c = std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
        let a = aqr_archive::open(&c, &native).unwrap_or_else(|e| panic!("{path}: {e}"));
        // (of each leaf, the first file of it and its content)
        let mut first: Vec<Option<(String, usize)>> = vec![None; a.leaves_len()];
        if let Some(t) = a.tree() {
            let name = |mut k: usize| {
                let mut parts = Vec::new();
                loop {
                    let e = &t.entries[k];
                    parts.push(String::from_utf8_lossy(&e.name).into_owned());
                    match e.parent {
                        Some(p) => k = p,
                        None => break,
                    }
                }
                parts.reverse();
                parts.join("/")
            };
            for (k, e) in t.entries.iter().enumerate() {
                if let EntryNode::File(c) = e.node
                    && let Some(l) = a.leaf_of(c)
                    && first[l].is_none()
                {
                    first[l] = Some((name(k), c));
                }
            }
        }
        let listed = a.listing(&|_| None).unwrap_or_default();
        for f in a.formula_costs().unwrap_or_else(|e| panic!("{path}: {e}")) {
            let v = [
                f.stored,
                f.data,
                f.insns,
                f.outputs,
                f.items,
                f.item_bytes,
                f.sliced,
                f.distinct,
                f.literal,
                f.moved,
                f.patched,
                f.applies,
                f.applied_in,
                f.applied_out,
                f.checked,
                f.dropped,
                f.peak,
            ];
            let cols: Vec<String> = v.iter().map(u64::to_string).collect();
            let (file, formula) = match &first[f.leaf] {
                Some((n, c)) => (n.as_str(), listed.get(*c).map_or("", |l| l.formula.as_str())),
                None => ("", ""),
            };
            println!("{path}\t{}\t{}\t{file}\t{formula}", f.leaf, cols.join("\t"));
        }
    }
}
