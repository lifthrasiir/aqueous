//! `lznt1-recons` (aqr-lznt1).

#![no_main]

// (its memory laid out as a stack: what it takes is its plan, `aqr_lznt1::plan::decode`)
aqr_modules::whole!(inputs [in0: 0, in1: 1, in2: 2, in3: 3], |p, _, i, len| aqr_lznt1::module::decode(p, i, len, 1));
