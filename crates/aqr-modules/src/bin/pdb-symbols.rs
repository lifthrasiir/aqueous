//! `pdb-symbols` (aqr-pdb).

#![no_main]

// (its memory laid out as a stack: what it takes is its plan, `aqr_pdb::module::symbols_plan`)
aqr_modules::whole!(inputs [in0: 0, in1: 1, in2: 2, in3: 3, in4: 4, in5: 5], |p, _, i, len| aqr_pdb::module::symbols(p, i, len));
