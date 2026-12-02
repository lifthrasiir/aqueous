//! `rar3-recons` (aqr-rar).

#![no_main]

// (its memory laid out as a stack: what it takes is its plan, `aqr_rar::plan::decode3`)
aqr_modules::whole!(inputs [in0: 0, in1: 1, in2: 2], |p, _, i, len| aqr_rar::module::decode3(p, i, len, 1));
