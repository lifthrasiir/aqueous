//! Prints what each formula block of archives (`aqr -c`) costs to evaluate, by the terms of the
//! cost model under study (`aqr_archive::FormulaCost`), a line each, tab-separated, after a
//! header: for measuring the model's weights on a corpus. Encrypted archives are not read.

fn main() {
    println!(
        "archive\tstored\tdata\tinsns\toutputs\titems\titem_bytes\tsliced\tliteral\tmoved\tpatched\tapplies\tapplied_in\tapplied_out\tchecked\tdropped\tpeak"
    );
    let native = aqr_decompress::Native::default();
    for path in std::env::args().skip(1) {
        let c = std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
        let a = aqr_archive::open(&c, &native).unwrap_or_else(|e| panic!("{path}: {e}"));
        for f in a.formula_costs().unwrap_or_else(|e| panic!("{path}: {e}")) {
            let v = [
                f.stored,
                f.data,
                f.insns,
                f.outputs,
                f.items,
                f.item_bytes,
                f.sliced,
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
            println!("{path}\t{}", cols.join("\t"));
        }
    }
}
