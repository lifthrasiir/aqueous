//! Writes the split form of a module block (spec, "Split modules") of each Wasm module given,
//! `NAME.wasm` to `NAME.split`, where it splits ([`aqr_common::wasm::to_split_form`]).
//! For `scripts/module_dict_backtest.py`.

fn main() -> std::io::Result<()> {
    for path in std::env::args().skip(1) {
        let wasm = std::fs::read(&path)?;
        if let Some(split) = aqr_common::wasm::to_split_form(&wasm) {
            let stem = path.strip_suffix(".wasm").unwrap_or(&path);
            std::fs::write(format!("{stem}.split"), split)?;
        }
    }
    Ok(())
}
