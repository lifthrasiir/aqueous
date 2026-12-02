//! `lzo-recons` (aqr-lzo).

#![no_main]

// (its memory laid out as a stack: what it takes is its plan, `aqr_lzo::module::plan`)
aqr_modules::whole!(inputs [in0: 0, in1: 1, in2: 2], |p, _, i, len| aqr_lzo::module::decode(p, i, len, 1));
